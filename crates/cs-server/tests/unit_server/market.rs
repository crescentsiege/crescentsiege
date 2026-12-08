//! Player stalls (specs/4D-merchants-mall-server.md §1 to §4, MCS-001 to MCS-040, and the stall
//! rules of MCS-100) on the running server: the ports of `tests/world/stalls.rs`'s socket tests,
//! with stepped ticks in place of the tick timer and the zone's transfer hold in place of a
//! locked database file.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use cs_bot::proto::{
    ChatChannel, ChatReceive, ClientMessage, GmResult, InventoryReason, InventoryUpdate, ItemCode, ItemMove,
    ItemResult, ItemUse, Logout, MoveInput, MoveMode, Pos, StallAdd, StallBrowse, StallBuy, StallContents,
    StallOpen, StallPlaces, StallRemove, StallSign, StallStart, StallState, TradePhase, TradeReason,
    ZoneReady,
};
use cs_storage::{ItemProperty, StatValue};

use super::release::Release;
use super::*;

const SELLER: &str = "Seller";
const BUYER: &str = "Buyer";
const PEER: &str = "Peer";
const HELPER: &str = "Helper";
const BLOCKED: &str = "Blocked";
const DEAD: &str = "Dead";
const DISTANT: &str = "Distant";

const NO_REGEN: &str = "return { regen = function() return {hp = 0, mp = 0} end }";

const STALL_PROFILE: &str = "
[stall]
places = 4
title_max = 8
price_max = 100
range = 8.0
";

/// Every stall rule of MCS-100, each overridden so a test sees its effect: `Blocked` may not set
/// up or buy, item 2003 is declined, `Peer` asks for an unknown style (0 is used), the board
/// shows the first place's item and count, and the fee is one unit of money per item sold.
const STALL_RULES: &str = r#"
return {
    stall_allowed = function(c)
        if c.name == 'Blocked' then
            return {code='requirements', detail={text='items.stall.cannot',args={'blocked'}}}
        end
        return {code='ok'}
    end,
    stall_item_allowed = function(c, item, inst)
        assert(item.id == inst.item and inst.count >= 1)
        if item.id == 2003 then return 'declined' end
        return 'ok'
    end,
    stall_style = function(c)
        if c.name == 'Peer' then return 99 end
        return 7
    end,
    stall_board = function(c, places)
        local entry = places[1]
        if entry then
            assert(entry.inst.count == entry.count)
            assert(entry.price >= 1)
            return {entry.inst.item, entry.count}
        end
        return {0,0}
    end,
    stall_buy_allowed = function(buyer, owner)
        return buyer.name ~= 'Blocked'
    end,
    stall_fee = function(owner, item, unit_price, count)
        return count
    end,
}
"#;

const AREAS: &str = "
[[row]]
id = 0
key = 'worn'
kind = 'worn'
[[row]]
id = 1
key = 'bag'
kind = 'bag'
size = 8
[[row]]
id = 2
key = 'storage'
kind = 'storage'
size = 4
[[row]]
id = 3
key = 'extra'
kind = 'extra'
size = 3
[[row]]
id = 4
key = 'locked'
kind = 'extra'
size = 1
locked_out = true
use = false
destroy = false
[[row]]
id = 5
key = 'no_trade'
kind = 'extra'
trade = false
";

const SLOTS: &str = "
[[row]]
id = 0
key = 'right_hand'
role = 'right_hand'
[[row]]
id = 1
key = 'left_hand'
role = 'left_hand'
";

const ITEMS: &str = "
[[row]]
id = 2001
name = 'items.ration'
stack_max = 8
use_cooldown = 60
cooldown_group = 3
weight = 1
[[row]]
id = 2002
name = 'items.other'
stack_max = 8
use_cooldown = 60
cooldown_group = 3
use_dead = true
[[row]]
id = 2003
name = 'items.sealed'
flags = ['no_destroy']
[[row]]
id = 2007
name = 'items.separate'
stack_max = 8
flags = ['no_store_merge', 'no_trade']
[[row]]
id = 2010
name = 'items.propped'
stack_max = 8
durability_max = 10
";

const USE_RULES: &str = "
return {
    use_item = function(c, item, target)
        return {code='ok', consume=1}
    end,
}
";

/// The stall release of `tests/world/stalls.rs`: `profile/stalls.toml` = `profile`,
/// `profile/world/stalls.toml` = `world`, an NPC (template 1, a menu and a service) at
/// (6, 0, 5), interest regions of 8 m, bags of 8 places and a carried weight of 8.
fn stall_content(profile: &str, world: &str) -> Content {
    Content::new()
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n\
             [parts]\nvalues=['looks','items','interest','stalls','stalls_world']\n",
        )
        .file(
            "profile/items.toml",
            "[inventory]\nmoney_max=1000\ncapacity=8\n[trade]\nask_interval=0.0\n",
        )
        .file("profile/interest.toml", "region_size=8.0\nradius=1\n")
        .file("profile/stalls.toml", profile)
        .file("profile/world/stalls.toml", world)
        .file("profile/rules/regen.luau", NO_REGEN)
        .file("profile/rules/use.luau", USE_RULES)
        .rules(STALL_RULES)
        .file("tables/inventory_areas.toml", AREAS)
        .file("tables/equipment_slots.toml", SLOTS)
        .file("tables/items.toml", ITEMS)
        .file(
            "tables/item_states.toml",
            "[[row]]\nid=1\nkey='bound'\nflags=['no_trade']\n",
        )
        .file("tables/item_props.toml", "[[row]]\nid=1\nkey='quality'\n")
        .templates("[[row]]\nid=1\nkind='npc'\n")
        .combat("[[row]]\nid=1\nmenu=1\nservice=1\n")
        .file("tables/npc_menus.toml", "[[row]]\nid=1\n")
        .file("tables/item_services.toml", "[[row]]\nid=1\nkey='test_service'\n")
        .zone("[[spawn]]\ntemplate=1\nposition=[6.0,0.0,5.0]\nheading=0.0\n")
}

/// Copy a built release's channel and blobs over the one a server runs on, as an operator
/// deploys a new release before a reload.
pub(super) fn replace_content(target: &Release, replacement: &Release) {
    fn copy_tree(source: &Path, target: &Path) {
        if source.is_dir() {
            fs::create_dir_all(target).unwrap();
            for entry in fs::read_dir(source).unwrap() {
                let entry = entry.unwrap();
                copy_tree(&entry.path(), &target.join(entry.file_name()));
            }
        } else {
            fs::copy(source, target).unwrap();
        }
    }
    for directory in ["channels", "blobs"] {
        copy_tree(&replacement.root.join(directory), &target.root.join(directory));
    }
}

type SeedPlayer = (&'static str, f32, u64, Vec<InventorySlot>);

fn player(name: &'static str, x: f32, money: u64, items: Vec<InventorySlot>) -> SeedPlayer {
    (name, x, money, items)
}

fn stack(serial: u64, count: u32) -> InventorySlot {
    instance(1, 0, serial, 2001, count)
}

fn pos((area, index): (u8, u16)) -> Pos {
    Pos { area, index }
}

struct Market {
    world: World,
    ids: BTreeMap<&'static str, CharId>,
}

struct Player {
    bot: Bot,
    entity: EntityId,
    seq: u16,
}

impl Market {
    async fn launch(content: Content, players: &[SeedPlayer]) -> Self {
        Self::seeded(World::start(content).await, players).await
    }

    /// As [`Self::launch`], on a harness that can restart on the same data.
    async fn restartable(content: Content, players: &[SeedPlayer]) -> Self {
        Self::seeded(World::start_restartable(content, |_| ()).await, players).await
    }

    async fn seeded(world: World, players: &[SeedPlayer]) -> Self {
        let mut ids = BTreeMap::new();
        for (name, x, money, items) in players {
            let mut seed = Seed::new(name).at(*x, 4.0).money(*money).items(items.clone());
            if *name == DEAD {
                seed.hp = 0;
            }
            if *name == HELPER {
                seed = seed.gm(GmLevel::Administrator);
            }
            let id = world.player(seed).await;
            // The stall fixture's characters carry two base stats, as the socket tests seed them.
            let mut state = world.saved(id).await;
            state.stats = vec![StatValue { id: 40, value: 5 }, StatValue { id: 41, value: 4 }];
            world
                .storage()
                .save_character_state(id, state)
                .unwrap()
                .await
                .unwrap();
            ids.insert(*name, id);
        }
        Self { world, ids }
    }

    async fn join(&self, name: &'static str) -> Player {
        let (bot, entity, _) = self.world.join(name, self.ids[name]).await;
        Player { bot, entity, seq: 0 }
    }

    fn tick_rate(&self) -> u64 {
        u64::from(self.world.server().config().worlds[0].tick_rate_hz)
    }

    async fn advance_ticks(&self, ticks: u64) {
        self.world.tick_zone(WORLD, 1, ticks).await.unwrap();
    }

    /// One second of zone ticks: the browse sessions' checks run (MCS-021).
    async fn second(&self) {
        self.advance_ticks(self.tick_rate()).await;
    }

    async fn kill(&self, entity: EntityId) {
        assert!(matches!(
            self.world.zone(CombatTestCommand::Kill(entity)).await,
            CombatTestReply::Applied
        ));
    }

    async fn restrict(&self, entity: EntityId, locked: Option<ItemPlace>) {
        assert!(matches!(
            self.world
                .zone(CombatTestCommand::ItemRestrictions { entity, locked })
                .await,
            CombatTestReply::Applied
        ));
    }

    /// Hold (or release) the zone's storage replies for item transfers.
    async fn hold(&self, name: &'static str, hold: bool) -> Option<(bool, bool)> {
        self.world
            .server()
            .test_item_transfers(WORLD, 1, self.ids[name], Some(hold))
            .await
    }

    /// Until `name`'s purchase waits on its storage write. Each check is a round trip through
    /// the zone; nothing sleeps.
    async fn pending(&self, name: &'static str) {
        timeout(WATCHDOG, async {
            while self
                .world
                .server()
                .test_item_transfers(WORLD, 1, self.ids[name], None)
                .await
                != Some((true, false))
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("stall purchase did not reach the pending transfer state");
    }
}

impl Player {
    fn seq(&mut self) -> u16 {
        self.seq += 1;
        self.seq
    }

    async fn item_result(&mut self, seq: u16, code: ItemCode) -> ItemResult {
        let result = message(&mut self.bot, |message| match message {
            ServerMessage::ItemResult(value) => Some(value),
            _ => None,
        })
        .await;
        assert_eq!((result.seq, result.code), (seq, code), "{result:?}");
        result
    }

    async fn places(&mut self, state: StallState, size: usize) -> StallPlaces {
        let value = message(&mut self.bot, |message| match message {
            ServerMessage::StallPlaces(value) => Some(value),
            _ => None,
        })
        .await;
        assert_eq!((value.state, value.places.len()), (state, size));
        value
    }

    async fn sign(&mut self, id: EntityId, open: bool) -> StallSign {
        let sign = message(&mut self.bot, |message| match message {
            ServerMessage::StallSign(sign) if sign.owner == id => Some(sign),
            _ => None,
        })
        .await;
        assert_eq!(sign.open, open);
        sign
    }

    async fn contents(&mut self, owner: EntityId, code: ItemCode) -> StallContents {
        let value = message(&mut self.bot, |message| match message {
            ServerMessage::StallContents(value) => Some(value),
            _ => None,
        })
        .await;
        assert_eq!(
            (value.owner, value.open, value.code),
            (owner, code == ItemCode::Ok, code)
        );
        value
    }

    async fn open(&mut self, code: ItemCode) -> ItemResult {
        let seq = self.seq();
        self.bot.stall_open(StallOpen { seq }).unwrap();
        if code == ItemCode::Ok {
            self.places(StallState::SettingUp, 0).await;
        }
        self.item_result(seq, code).await
    }

    async fn add(
        &mut self,
        (place, at, serial): (u8, (u8, u16), u64),
        count: u32,
        price: u64,
        expected: Result<usize, ItemCode>,
    ) {
        let seq = self.seq();
        self.bot
            .stall_add(StallAdd {
                seq,
                place,
                at: pos(at),
                serial,
                count,
                price,
            })
            .unwrap();
        let code = match expected {
            Ok(size) => {
                self.places(StallState::SettingUp, size).await;
                ItemCode::Ok
            }
            Err(code) => code,
        };
        self.item_result(seq, code).await;
    }

    async fn start(&mut self, title: &str, expected: Result<usize, ItemCode>) -> Option<StallSign> {
        let seq = self.seq();
        self.bot
            .stall_start(StallStart {
                seq,
                title: title.to_owned(),
            })
            .unwrap();
        match expected {
            Ok(size) => {
                self.places(StallState::Open, size).await;
                let sign = self.sign(self.entity, true).await;
                self.item_result(seq, ItemCode::Ok).await;
                Some(sign)
            }
            Err(code) => {
                self.item_result(seq, code).await;
                None
            }
        }
    }

    async fn list(&mut self, count: u32, price: u64) {
        self.open(ItemCode::Ok).await;
        self.add((0, (1, 0), 101), count, price, Result::Ok(1)).await;
        self.start("Market", Result::Ok(1)).await;
    }

    async fn browse(&mut self, owner: EntityId, code: ItemCode) -> Option<StallContents> {
        let seq = self.seq();
        self.bot.stall_browse(StallBrowse { seq, owner }).unwrap();
        let contents = if code == ItemCode::Ok {
            Some(self.contents(owner, code).await)
        } else {
            None
        };
        self.item_result(seq, code).await;
        contents
    }

    fn buy(
        &mut self,
        owner: EntityId,
        (place, serial, count, price): (u8, u64, u32, u64),
        to: Option<(u8, u16)>,
    ) -> u16 {
        let seq = self.seq();
        self.bot
            .stall_buy(StallBuy {
                seq,
                owner,
                place,
                serial,
                count,
                price,
                to: to.map(pos),
            })
            .unwrap();
        seq
    }

    async fn gm(&mut self, line: &str) -> GmResult {
        gm_reply(&mut self.bot, line).await
    }

    async fn warp(&mut self, x: f32) {
        assert!(self.gm(&format!("goto 1 {x} 4")).await.ok);
    }

    async fn trade_state(&mut self, phase: TradePhase, reason: Option<TradeReason>) {
        let state = message(&mut self.bot, |message| match message {
            ServerMessage::TradeState(state) => Some(state),
            _ => None,
        })
        .await;
        assert_eq!((state.state, state.reason), (phase, reason));
    }

    /// A zone round trip that fails on an `unwanted` message queued before its reply.
    async fn zone_quiet(&mut self, entity: EntityId, unwanted: impl Fn(&ServerMessage) -> bool) {
        let seen = zone_barrier(&mut self.bot, entity).await;
        assert!(
            !seen.iter().any(unwanted),
            "unexpected message before the barrier: {seen:?}"
        );
    }

    /// A session round trip that fails on an `unwanted` message queued before its reply.
    async fn session_quiet(&mut self, unwanted: impl Fn(&ServerMessage) -> bool) {
        let seen = session_barrier(&mut self.bot).await;
        assert!(
            !seen.iter().any(unwanted),
            "unexpected message before the barrier: {seen:?}"
        );
    }
}

/// Trade `asker` with `asked` until both see the trade open.
async fn open_trade(asker: &mut Player, asked: &mut Player) {
    asker.bot.ask_trade(asked.entity).unwrap();
    asker.trade_state(TradePhase::Waiting, None).await;
    asked.trade_state(TradePhase::Asked, None).await;
    asked.bot.answer_trade(true).unwrap();
    asker.trade_state(TradePhase::Open, None).await;
    asked.trade_state(TradePhase::Open, None).await;
}

async fn cancel_trade(asker: &mut Player, asked: &mut Player) {
    asker.bot.cancel_trade().unwrap();
    asker
        .trade_state(TradePhase::None, Some(TradeReason::Cancelled))
        .await;
    asked
        .trade_state(TradePhase::None, Some(TradeReason::Cancelled))
        .await;
}

fn move_item(bot: &Bot, seq: u16, serial: u64, from: (u8, u16), to: (u8, u16), count: u32) {
    bot.move_item(ItemMove {
        seq,
        from: pos(from),
        to: pos(to),
        serial,
        count,
    })
    .unwrap();
}

/// MCS-001: `StallOpen`'s checks in order (a dead, a rule-refused, a trading, an already
/// set-up and a browsing character; a disabled feature and a forbidden zone); MCS-002: the add
/// checks (trading, state, place bound, a locked place, the area's and the item's and state's
/// `no_trade`, the item rule, the count across two stall places of one serial, the price bound,
/// a filled place); the place locks hold against moves, use, services and trade offers, and the
/// owner cannot trade (MCS-006); MCS-003: remove and a stale remove; MCS-004: start refusals
/// (empty, long title, a place changed meanwhile) and the cleaned title; MCS-100's
/// `stall_allowed`, `stall_item_allowed` with its code and detail.
#[tokio::test]
async fn mcs_001_to_004_setup_refusal_order_and_place_locks() {
    use ItemCode::{Ok as ItemOk, *};
    let _timed = Timed::start("mcs_001_004");
    let mut bound = instance(1, 2, 103, 2002, 1);
    bound.item.state = 1;
    let market = Market::launch(
        stall_content(STALL_PROFILE, "[stall]\nspacing=2.0"),
        &[
            player(
                SELLER,
                6.0,
                0,
                vec![
                    stack(101, 5),
                    instance(1, 1, 102, 2007, 1),
                    bound,
                    instance(5, 0, 104, 2002, 1),
                    instance(1, 3, 105, 2003, 1),
                ],
            ),
            player(BUYER, 6.5, 40, vec![]),
            player(BLOCKED, 11.0, 40, vec![]),
            player(DEAD, 12.0, 40, vec![]),
            player(HELPER, 6.0, 0, vec![]),
        ],
    )
    .await;
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    let mut blocked = market.join(BLOCKED).await;
    let mut dead = market.join(DEAD).await;
    let mut helper = market.join(HELPER).await;

    dead.open(Dead).await;
    let refusal = blocked.open(Requirements).await.detail.unwrap();
    assert_eq!(
        (refusal.text.as_str(), refusal.args.as_slice()),
        ("items.stall.cannot", &["blocked".to_owned()][..])
    );
    open_trade(&mut seller, &mut buyer).await;
    seller.open(Trading).await;
    seller.add((4, (1, 0), 999), 8, 101, Err(Stale)).await;
    seller.add((4, (1, 0), 101), 8, 101, Err(Trading)).await;
    cancel_trade(&mut seller, &mut buyer).await;
    seller.add((4, (1, 0), 101), 8, 101, Err(WrongState)).await;
    seller.open(ItemOk).await;
    seller.open(WrongState).await;
    // Another stall within `stall.spacing` of the buyer.
    buyer.open(Busy).await;
    seller.start("too long for the stall", Err(WrongState)).await;
    seller.add((4, (1, 0), 101), 8, 101, Err(NotAllowed)).await;

    market
        .restrict(seller.entity, Some(ItemPlace { area: 1, index: 0 }))
        .await;
    seller.add((0, (1, 0), 101), 1, 1, Err(Busy)).await;
    market.restrict(seller.entity, None).await;
    for (at, serial) in [((1, 1), 102), ((1, 2), 103), ((5, 0), 104)] {
        seller.add((0, at, serial), 1, 1, Err(NotAllowed)).await;
    }
    seller.add((0, (1, 3), 105), 2, 101, Err(Declined)).await;
    seller.add((0, (1, 0), 101), 6, 101, Err(Stale)).await;
    seller.add((0, (1, 0), 101), 3, 101, Err(NotAllowed)).await;
    seller.add((0, (1, 0), 101), 3, 100, Result::Ok(1)).await;
    seller.add((0, (1, 1), 102), 1, 1, Err(Busy)).await;
    // Two stall places of one serial share its count.
    seller.add((3, (1, 0), 101), 3, 1, Err(Stale)).await;
    seller.add((3, (1, 0), 101), 2, 1, Result::Ok(2)).await;
    let seq = seller.seq();
    move_item(&seller.bot, seq, 101, (1, 0), (1, 5), 1);
    seller.item_result(seq, Busy).await;
    let seq = seller.seq();
    seller
        .bot
        .use_item(ItemUse {
            seq,
            serial: 101,
            at: pos((1, 0)),
            target: None,
            point: None,
            status: None,
        })
        .unwrap();
    seller.item_result(seq, Busy).await;
    use cs_bot::proto::{ServiceAction, ServiceInput, ServiceRequest, TradeOffer};
    let seq = seller.seq();
    seller
        .bot
        .send(ClientMessage::ServiceRequest(ServiceRequest {
            seq,
            npc: buyer.entity,
            service: 1,
            action: ServiceAction::Perform,
            text: None,
            inputs: vec![ServiceInput {
                role: 0,
                pos: pos((1, 0)),
                serial: 101,
                count: 1,
            }],
        }))
        .unwrap();
    let service = message(&mut seller.bot, |message| match message {
        ServerMessage::ServiceResult(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!((service.seq, service.code), (seq, Busy));
    let seq = seller.seq();
    seller
        .bot
        .send(ClientMessage::TradeOffer(TradeOffer {
            seq,
            at: pos((1, 0)),
            serial: 101,
            count: 1,
        }))
        .unwrap();
    seller.item_result(seq, WrongState).await;
    seller.bot.ask_trade(buyer.entity).unwrap();
    seller
        .trade_state(TradePhase::None, Some(TradeReason::Busy))
        .await;
    let seq = seller.seq();
    seller.bot.stall_remove(StallRemove { seq, place: 3 }).unwrap();
    seller.places(StallState::SettingUp, 1).await;
    seller.item_result(seq, ItemOk).await;
    let seq = seller.seq();
    seller.bot.stall_remove(StallRemove { seq, place: 3 }).unwrap();
    seller.item_result(seq, Stale).await;
    seller.start("123456789", Err(NotAllowed)).await;
    assert!(helper.gm("take 2001 1 Seller").await.ok);
    seller.places(StallState::SettingUp, 0).await;
    seller.start("changed", Err(Stale)).await;
    seller.add((0, (1, 0), 101), 4, 1, Result::Ok(1)).await;
    let sign = seller.start("e\u{301}\nShop", Result::Ok(1)).await.unwrap();
    assert_eq!(sign.title, "éShop");
    buyer.browse(seller.entity, ItemOk).await;
    // A browsing character cannot set up a stall.
    buyer.open(Busy).await;
    drop((seller, buyer, blocked, dead, helper));
    market.world.end().await;

    let market = Market::launch(
        stall_content("[stall]\nenabled=false", "[stall]\nforbidden_zones=[1]"),
        &[player(DEAD, 6.0, 0, vec![])],
    )
    .await;
    market.join(DEAD).await.open(Unavailable).await;
    market.world.end().await;
    let market = Market::launch(
        stall_content(STALL_PROFILE, "[stall]\nforbidden_zones=[1]"),
        &[player(BLOCKED, 6.0, 0, vec![])],
    )
    .await;
    market.join(BLOCKED).await.open(NotAllowed).await;
    market.world.end().await;
}

/// MCS-001's effect closes the owner's NPC session; MCS-005's closing causes (the request, a
/// GM `stall close`, the setup timeout, a move above and not above `stall.move_tolerance`, a
/// warp, death) release the stall and send `StallPlaces { none }` and the closing sign; its
/// browser's session ends with `wrong_state`; MCS-006: the owner cannot open an NPC menu or be
/// asked to trade; MCS-095: `stalls` lists the zone's stalls.
#[tokio::test]
async fn mcs_005_006_close_causes_release_locks_and_notify() {
    use ItemCode::{Ok as ItemOk, *};
    let _timed = Timed::start("mcs_005_006");
    let market = Market::launch(
        stall_content(STALL_PROFILE, "[stall]\nsetup_timeout=2.5\nmove_tolerance=0.5"),
        &[
            player(SELLER, 6.0, 0, vec![stack(101, 5)]),
            player(BUYER, 6.5, 40, vec![]),
            player(HELPER, 6.0, 0, vec![]),
        ],
    )
    .await;
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    let mut helper = market.join(HELPER).await;

    let CombatTestReply::NpcSpawn { id: npc, .. } = market.world.zone(CombatTestCommand::SpawnedNpc(1)).await
    else {
        panic!("fixture NPC did not spawn");
    };
    seller.bot.interact(npc).unwrap();
    message(&mut seller.bot, |message| match message {
        ServerMessage::NpcMenu(value) => Some(value),
        _ => None,
    })
    .await;
    let seq = seller.seq();
    seller.bot.stall_open(StallOpen { seq }).unwrap();
    let closed = message(&mut seller.bot, |message| match message {
        ServerMessage::NpcWindowClose(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!((closed.npc, closed.code), (npc, Some(Busy)));
    seller.places(StallState::SettingUp, 0).await;
    seller.item_result(seq, ItemOk).await;
    seller.add((0, (1, 0), 101), 2, 10, Result::Ok(1)).await;
    seller.start("Market", Result::Ok(1)).await;
    buyer.sign(seller.entity, true).await;
    buyer.browse(seller.entity, ItemOk).await;
    let listed = helper.gm("stalls").await.text;
    assert!(listed.contains("places=1/4 browsers=1"), "{listed}");
    seller.bot.interact(npc).unwrap();
    seller
        .zone_quiet(npc, |message| matches!(message, ServerMessage::NpcMenu(_)))
        .await;
    buyer.bot.ask_trade(seller.entity).unwrap();
    buyer.trade_state(TradePhase::None, Some(TradeReason::Busy)).await;
    seller.bot.stall_close().unwrap();
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;
    buyer.sign(seller.entity, false).await;
    buyer.contents(seller.entity, WrongState).await;
    // A second close of no stall sends nothing.
    seller.bot.stall_close().unwrap();
    seller
        .session_quiet(|message| {
            matches!(
                message,
                ServerMessage::StallPlaces(_) | ServerMessage::StallSign(_)
            )
        })
        .await;

    // Every lock was released.
    let seq = seller.seq();
    move_item(&seller.bot, seq, 101, (1, 0), (1, 1), 0);
    seller.item_result(seq, ItemOk).await;
    let seq = seller.seq();
    move_item(&seller.bot, seq, 101, (1, 1), (1, 0), 0);
    seller.item_result(seq, ItemOk).await;
    seller.list(2, 10).await;
    let report = helper.gm("stall close Seller").await;
    assert!(report.ok, "{report:?}");
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;

    // `stall.setup_timeout` 2.5 s in setting_up.
    seller.open(ItemOk).await;
    seller.add((0, (1, 0), 101), 2, 10, Result::Ok(1)).await;
    let setup_ticks = market.tick_rate() * 5 / 2;
    market.advance_ticks(setup_ticks - 1).await;
    seller
        .zone_quiet(npc, |message| matches!(message, ServerMessage::StallPlaces(_)))
        .await;
    market.advance_ticks(1).await;
    seller.places(StallState::None, 0).await;

    assert!(
        market
            .world
            .server()
            .set_character_gm_level_for_test(WORLD, 1, market.ids[SELLER], GmLevel::GameMaster)
            .await
    );
    seller.list(2, 10).await;
    for (seq, x) in [(1, 6.25), (2, 7.0)] {
        seller
            .bot
            .move_input(MoveInput {
                seq,
                tick: 0,
                position: [x, 0.0, 4.0],
                heading: 0.0,
                mode: MoveMode::Walk,
                speed: None,
            })
            .unwrap();
        zone_barrier(&mut seller.bot, npc).await;
        market.advance_ticks(2).await;
        if seq == 1 {
            assert!(helper.gm("stalls").await.text.contains("Seller Open"));
        }
    }
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;
    seller.list(2, 10).await;
    seller.bot.gm_command("goto 1 9 4").unwrap();
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;

    seller.list(2, 10).await;
    market.kill(seller.entity).await;
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;
    seller.open(Dead).await;
    drop((seller, buyer, helper));
    market.world.end().await;
}

/// MCS-005: a GM `take` empties one listed place only (MCS-007: `StallPlaces` and fresh
/// contents to the browser); the stall closes on the request, on `stall.enabled` turning false
/// at a reload (opening is then `unavailable`), on a zone change and on logout; a restarted
/// server has no stall, so nothing stays locked.
#[tokio::test]
async fn mcs_005_007_zone_logout_reload_and_restart() {
    let _timed = Timed::start("mcs_005_reload");
    let market = Market::restartable(
        stall_content(STALL_PROFILE, ""),
        &[
            player(SELLER, 6.0, 0, vec![stack(101, 5), instance(1, 1, 102, 2002, 1)]),
            player(BUYER, 6.5, 40, vec![]),
            player(HELPER, 6.0, 0, vec![]),
        ],
    )
    .await;
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    let mut gm = market.join(HELPER).await;

    seller.open(ItemCode::Ok).await;
    seller.add((0, (1, 1), 102), 1, 10, Result::Ok(1)).await;
    seller.add((1, (1, 0), 101), 1, 10, Result::Ok(2)).await;
    seller.start("Expires", Result::Ok(2)).await;
    buyer.sign(seller.entity, true).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;
    assert!(gm.gm("take 2001 1 Seller").await.ok);
    seller.places(StallState::Open, 1).await;
    assert_eq!(
        buyer.contents(seller.entity, ItemCode::Ok).await.places[0]
            .inst
            .serial,
        102
    );

    seller.bot.stall_close().unwrap();
    seller.places(StallState::None, 0).await;
    buyer.sign(seller.entity, false).await;
    buyer.contents(seller.entity, ItemCode::WrongState).await;

    seller.list(1, 10).await;
    buyer.sign(seller.entity, true).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;
    let disabled = stall_content("[stall]\nenabled=false", "").build();
    replace_content(&market.world._release, &disabled);
    market.world.server().reload_profile().await.unwrap();
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;
    buyer.sign(seller.entity, false).await;
    buyer.contents(seller.entity, ItemCode::WrongState).await;
    seller.open(ItemCode::Unavailable).await;

    let enabled = stall_content(STALL_PROFILE, "").build();
    replace_content(&market.world._release, &enabled);
    market.world.server().reload_profile().await.unwrap();
    seller.list(1, 10).await;
    buyer.sign(seller.entity, true).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;
    assert!(
        market
            .world
            .server()
            .set_character_gm_level_for_test(WORLD, 1, market.ids[SELLER], GmLevel::GameMaster)
            .await
    );
    seller.bot.gm_command("zone 2").unwrap();
    seller.places(StallState::None, 0).await;
    buyer.sign(seller.entity, false).await;
    buyer.contents(seller.entity, ItemCode::WrongState).await;
    let changed = message(&mut seller.bot, |message| match message {
        ServerMessage::ZoneChange(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(changed.zone, 2);
    seller.bot.zone_ready(2).await.unwrap();
    seller.list(1, 10).await;
    seller.bot.send(ClientMessage::Logout(Logout {})).unwrap();
    seller.places(StallState::None, 0).await;
    drop((seller, buyer, gm));

    let ids = market.ids.clone();
    let world = market.world.restart().await;
    let (mut seller, _, _) = world.join(SELLER, ids[SELLER]).await;
    move_item(&seller, 1, 101, (1, 0), (1, 2), 0);
    let result = message(&mut seller, |message| match message {
        ServerMessage::ItemResult(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!((result.seq, result.code), (1, ItemCode::Ok));
    drop(seller);
    world.end().await;
}

/// MCS-020: the browse checks in order (dead, trading, an unknown owner, a stall not open, an
/// own stall, the owner itself, too far, `stall_buy_allowed`, `stall.browsers_max`) and a new
/// browse that moves to another stall; MCS-021: the 1 s checks end a session by range, by the
/// browser's death and by the close; `StallLeave` ends it silently; MCS-030: an unknown style
/// from `stall_style` is logged and 0 used.
#[tokio::test]
async fn mcs_020_021_browse_checks_limits_and_session_end() {
    use ItemCode::{Ok as ItemOk, *};
    let _timed = Timed::start("mcs_020_021");
    let market = Market::launch(
        stall_content(STALL_PROFILE, "[stall]\nbrowsers_max=1"),
        &[
            player(SELLER, 6.0, 0, vec![stack(101, 5)]),
            player(PEER, 7.0, 0, vec![stack(102, 2)]),
            player(BUYER, 6.5, 40, vec![]),
            player(DISTANT, 30.0, 40, vec![]),
            player(BLOCKED, 6.5, 40, vec![]),
            player(DEAD, 6.5, 40, vec![]),
            player(HELPER, 6.5, 40, vec![]),
        ],
    )
    .await;
    let mut seller = market.join(SELLER).await;
    let mut peer = market.join(PEER).await;
    let mut buyer = market.join(BUYER).await;
    let mut distant = market.join(DISTANT).await;
    let mut dead = market.join(DEAD).await;
    let mut blocked = market.join(BLOCKED).await;
    let mut help = market.join(HELPER).await;

    dead.browse(u32::MAX, Dead).await;
    open_trade(&mut buyer, &mut peer).await;
    buyer.browse(u32::MAX, Trading).await;
    cancel_trade(&mut buyer, &mut peer).await;
    buyer.browse(u32::MAX, Stale).await;
    buyer.browse(seller.entity, WrongState).await;
    seller.open(ItemOk).await;
    buyer.browse(seller.entity, WrongState).await;
    seller.browse(u32::MAX, Busy).await;
    seller.add((0, (1, 0), 101), 3, 10, Result::Ok(1)).await;
    seller.start("Seller", Result::Ok(1)).await;
    seller.browse(seller.entity, Busy).await;
    peer.open(ItemOk).await;
    peer.add((0, (1, 0), 102), 2, 10, Result::Ok(1)).await;
    assert_eq!(peer.start("Peer", Result::Ok(1)).await.unwrap().style, 0);

    distant.browse(seller.entity, TooFar).await;
    blocked.browse(seller.entity, NotAllowed).await;
    buyer.browse(seller.entity, ItemOk).await;
    help.browse(seller.entity, Busy).await;
    // A new browse ends the earlier one, freeing its place.
    buyer.browse(peer.entity, ItemOk).await;
    help.browse(seller.entity, ItemOk).await;
    help.warp(22.0).await;
    market.second().await;
    help.contents(seller.entity, TooFar).await;
    market.kill(buyer.entity).await;
    market.second().await;
    buyer.contents(peer.entity, Dead).await;
    help.warp(6.0).await;
    help.browse(seller.entity, ItemOk).await;
    seller.bot.stall_close().unwrap();
    help.contents(seller.entity, WrongState).await;
    help.browse(peer.entity, ItemOk).await;
    help.bot.stall_leave().unwrap();
    help.session_quiet(|message| matches!(message, ServerMessage::StallContents(_)))
        .await;
    market.second().await;
    help.session_quiet(|message| matches!(message, ServerMessage::StallContents(_)))
        .await;
    drop((seller, peer, buyer, distant, dead, blocked, help));
    market.world.end().await;
}

async fn stall_update(player: &mut Player) -> InventoryUpdate {
    message(&mut player.bot, |message| match message {
        ServerMessage::InventoryUpdate(value) if value.reason == InventoryReason::Stall => Some(value),
        _ => None,
    })
    .await
}

/// MCS-022: the buy checks (an own stall, a dead buyer, a missing target place, no browse
/// session, trading, a stale serial, a count beyond the place, a changed price with the
/// refreshed contents first, no space, money, the owner's money limit with its detail, weight);
/// a listing of 3 from a stack of 5 sold into an empty place (a new serial) and into a
/// compatible stack (the destination's serial), the owner keeping 2 under its serial, every
/// moved unit keeping durability and properties, the fee (MCS-100 `stall_fee`) leaving the
/// game, `StallSold`, the emptied stall closing.
#[tokio::test]
async fn mcs_022_partial_stacks_and_buy_refusals() {
    use ItemCode::{Ok as ItemOk, *};
    let _timed = Timed::start("mcs_022");
    for merge in [false, true] {
        let mut carried = instance(1, 0, 101, 2010, 5);
        carried.item.durability = 7;
        carried.item.props = vec![ItemProperty { id: 1, value: 10 }];
        let mut buyer_items = vec![instance(1, 1, 202, 2003, 1)];
        if merge {
            let mut destination = carried.clone();
            destination.item.serial = 201;
            destination.item.count = 2;
            buyer_items.push(destination);
        }
        let market = Market::launch(
            stall_content(STALL_PROFILE, ""),
            &[
                player(
                    SELLER,
                    6.0,
                    0,
                    vec![carried.clone(), instance(1, 1, 102, 2001, 3)],
                ),
                player(BUYER, 6.5, 100, buyer_items),
                player(PEER, 6.5, 100, vec![stack(301, 6)]),
                player(DEAD, 6.5, 100, vec![]),
                player(HELPER, 6.5, 0, vec![]),
            ],
        )
        .await;
        let mut seller = market.join(SELLER).await;
        let mut buyer = market.join(BUYER).await;
        let mut peer = market.join(PEER).await;
        let mut dead = market.join(DEAD).await;
        let mut helper = market.join(HELPER).await;
        seller.list(3, 10).await;
        let seq = seller.buy(seller.entity, (0, 101, 1, 10), None);
        seller.item_result(seq, WrongState).await;
        let seq = dead.buy(seller.entity, (0, 101, 1, 10), None);
        dead.item_result(seq, Dead).await;
        let seq = buyer.buy(seller.entity, (0, 101, 1, 10), Some((1, 8)));
        buyer.item_result(seq, Stale).await;
        let seq = buyer.buy(seller.entity, (0, 101, 1, 10), None);
        buyer.item_result(seq, WrongState).await;
        buyer.browse(seller.entity, ItemOk).await;
        open_trade(&mut buyer, &mut peer).await;
        let seq = buyer.buy(seller.entity, (0, 101, 1, 10), None);
        buyer.item_result(seq, Trading).await;
        cancel_trade(&mut buyer, &mut peer).await;
        for (request, code) in [
            ((0, 999, 1, 9), Stale),
            ((0, 101, 4, 9), Stale),
            ((0, 101, 1, 9), PriceChanged),
        ] {
            let seq = buyer.buy(seller.entity, request, Some((1, 1)));
            buyer.contents(seller.entity, ItemOk).await;
            buyer.item_result(seq, code).await;
        }
        let seq = buyer.buy(seller.entity, (0, 101, 1, 10), Some((1, 1)));
        buyer.item_result(seq, NoSpace).await;
        assert!(helper.gm("money 0 Buyer").await.ok);
        let seq = buyer.buy(seller.entity, (0, 101, 1, 10), Some((1, 0)));
        buyer.item_result(seq, NotEnoughMoney).await;
        assert!(helper.gm("money 100 Buyer").await.ok);
        assert!(helper.gm("money 1000 Seller").await.ok);
        let seq = buyer.buy(seller.entity, (0, 101, 1, 10), Some((1, 0)));
        let detail = buyer.item_result(seq, MoneyLimit).await.detail.unwrap();
        assert_eq!(detail.text, "items.stall.owner_limit");
        assert!(helper.gm("money 0 Seller").await.ok);

        let seq = buyer.buy(seller.entity, (0, 101, 3, 10), Some((1, 0)));
        let received = stall_update(&mut buyer).await;
        assert_eq!(received.money, Some(70));
        buyer.item_result(seq, ItemOk).await;
        assert!(buyer.contents(seller.entity, ItemOk).await.places.is_empty());
        buyer.contents(seller.entity, WrongState).await;
        let payout = stall_update(&mut seller).await;
        assert_eq!(payout.money, Some(27));
        seller.places(StallState::Open, 0).await;
        let sold = message(&mut seller.bot, |message| match message {
            ServerMessage::StallSold(value) => Some(value),
            _ => None,
        })
        .await;
        assert_eq!(
            (
                sold.buyer.as_str(),
                sold.item,
                sold.count,
                sold.price,
                sold.received
            ),
            (BUYER, 2010, 3, 10, 27)
        );
        seller.places(StallState::None, 0).await;
        let source = market.world.saved(market.ids[SELLER]).await;
        let destination = market.world.saved(market.ids[BUYER]).await;
        assert_eq!(
            (source.inventory[0].item.serial, source.inventory[0].item.count),
            (101, 2)
        );
        let moved = &destination.inventory[0].item;
        assert_eq!(
            (moved.count, moved.durability, moved.props.as_slice()),
            (if merge { 5 } else { 3 }, 7, carried.item.props.as_slice())
        );
        if merge {
            assert_eq!(moved.serial, 201);
        } else {
            assert_ne!(moved.serial, 101);
        }
        assert_eq!((source.money, destination.money), (27, 70));

        seller.open(ItemOk).await;
        seller.add((0, (1, 1), 102), 3, 10, Result::Ok(1)).await;
        seller.start("Heavy", Result::Ok(1)).await;
        peer.browse(seller.entity, ItemOk).await;
        let seq = peer.buy(seller.entity, (0, 102, 3, 10), None);
        peer.item_result(seq, TooHeavy).await;
        drop((seller, buyer, peer, dead, helper));
        market.world.end().await;
    }
}

/// MCS-023: while the first buyer's sale waits on its storage write, a second buyer of the same
/// last unit sees the place as the first sale left it (`stale`, with fresh contents); MCS-022:
/// the sale is committed before any reply, so a zone failure after the commit and before the
/// replies loses nothing, and a restarted server loads both characters as committed.
#[tokio::test]
async fn mcs_022_023_race_and_crash_after_commit() {
    let _timed = Timed::start("mcs_023");
    let market = Market::restartable(
        stall_content(STALL_PROFILE, ""),
        &[
            player(SELLER, 6.0, 0, vec![stack(101, 1), instance(1, 1, 102, 2002, 1)]),
            player(BUYER, 6.5, 100, vec![]),
            player(PEER, 6.5, 100, vec![]),
        ],
    )
    .await;
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    let mut peer = market.join(PEER).await;
    seller.list(1, 10).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;
    peer.browse(seller.entity, ItemCode::Ok).await;

    assert_eq!(market.hold(BUYER, true).await, Some((false, false)));
    let first = buyer.buy(seller.entity, (0, 101, 1, 10), None);
    market.pending(BUYER).await;
    let second = peer.buy(seller.entity, (0, 101, 1, 10), None);
    // The sale is committed before any reply: the store already has it while the zone holds
    // the write's answer and the second request.
    let stored = market.world.saved(market.ids[SELLER]).await;
    assert!(
        stored.inventory.iter().all(|slot| slot.item.serial != 101),
        "{stored:?}"
    );
    assert_eq!(market.hold(BUYER, false).await, Some((true, false)));
    assert_eq!(
        stall_update(&mut buyer).await.changes[0]
            .inst
            .as_ref()
            .unwrap()
            .serial,
        101
    );
    buyer.item_result(first, ItemCode::Ok).await;
    // The sale's refresh, the refusal's refresh, `stale`, then the emptied stall's close.
    peer.contents(seller.entity, ItemCode::Ok).await;
    peer.contents(seller.entity, ItemCode::Ok).await;
    peer.item_result(second, ItemCode::Stale).await;
    peer.contents(seller.entity, ItemCode::WrongState).await;
    seller.places(StallState::Open, 0).await;
    seller.places(StallState::None, 0).await;

    seller.open(ItemCode::Ok).await;
    seller.add((0, (1, 1), 102), 1, 10, Result::Ok(1)).await;
    seller.start("Crash", Result::Ok(1)).await;
    buyer.contents(seller.entity, ItemCode::Ok).await;
    buyer.contents(seller.entity, ItemCode::WrongState).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;
    assert_eq!(market.hold(BUYER, true).await, Some((false, false)));
    buyer.buy(seller.entity, (0, 102, 1, 10), None);
    market.pending(BUYER).await;
    // Pending means the zone has queued the transfer. This read follows it on the storage worker.
    assert_eq!(market.world.saved(market.ids[BUYER]).await.item_revision, 2);
    assert!(market.world.server().panic_zone(WORLD, 1).await);
    drop((seller, buyer, peer));
    let ids = market.ids.clone();
    let world = market.world.restart().await;
    let seller = world.saved(ids[SELLER]).await;
    let buyer = world.saved(ids[BUYER]).await;
    assert_eq!(
        (
            seller.money,
            seller.inventory.len(),
            buyer.money,
            buyer.inventory.len()
        ),
        (18, 0, 80, 2)
    );
    world.end().await;
}

fn advert(player: &Player, text: &str) {
    player
        .bot
        .send(ClientMessage::ChatSend(cs_bot::proto::ChatSend {
            channel: ChatChannel::Stall,
            to: None,
            text: text.to_owned(),
        }))
        .unwrap();
}

async fn chat(player: &mut Player) -> ChatReceive {
    message(&mut player.bot, |message| match message {
        ServerMessage::ChatReceive(value) if value.channel == ChatChannel::Stall => Some(value),
        _ => None,
    })
    .await
}

/// MCS-030: `stall_style` picks a row of `stall.styles` and its `board` length; MCS-031: the
/// board (MCS-100 `stall_board`) at start and after a sale; MCS-032: signs to the interest area
/// on open, board change and close, after the spawn for an entering player and again after a
/// range entry, none at an interest exit; MCS-040: a non-merchant's advert is dropped and
/// counted, a merchant's is cleaned and reaches the interest area or the zone by
/// `stall.advert_scope`, echoed to the sender.
#[tokio::test]
async fn mcs_030_to_040_signs_boards_and_advert_scopes() {
    let _timed = Timed::start("mcs_030_040");
    for scope in ["interest", "zone"] {
        let settings =
            format!("[stall]\nadvert_scope='{scope}'\nstyles=[{{style=0,board=3}},{{style=7,board=2}}]");
        let market = Market::launch(
            stall_content(STALL_PROFILE, &settings),
            &[
                player(SELLER, 6.0, 0, vec![stack(101, 5)]),
                player(BUYER, 6.5, 100, vec![]),
                player(DISTANT, 30.0, 100, vec![]),
                player(PEER, 6.5, 100, vec![]),
            ],
        )
        .await;
        let mut seller = market.join(SELLER).await;
        let mut buyer = market.join(BUYER).await;
        let mut distant = market.join(DISTANT).await;
        let counted = market.world.server().stale_world_requests();
        advert(&buyer, "silent");
        buyer
            .session_quiet(|message| {
                matches!(
                    message,
                    ServerMessage::ChatReceive(_) | ServerMessage::ChatFail(_)
                )
            })
            .await;
        assert_eq!(market.world.server().stale_world_requests(), counted + 1);

        seller.open(ItemCode::Ok).await;
        seller.add((0, (1, 0), 101), 3, 10, Result::Ok(1)).await;
        let seller_entity = seller.entity;
        buyer
            .zone_quiet(seller_entity, |message| {
                matches!(message, ServerMessage::StallSign(_))
            })
            .await;
        assert_eq!(
            seller.start("Signs", Result::Ok(1)).await.unwrap().board,
            [2001, 3]
        );
        assert_eq!(buyer.sign(seller.entity, true).await.style, 7);

        let (mut entrant, _) = market.world.world_session(PEER).await;
        let entry = entrant.select_character(market.ids[PEER].0).await.unwrap();
        entrant
            .send(ClientMessage::ZoneReady(ZoneReady { zone: entry.zone }))
            .unwrap();
        let mut peer = Player {
            bot: entrant,
            entity: entry.entity,
            seq: 0,
        };
        let subject = seller.entity;
        let spawn = message(&mut peer.bot, |message| match message {
            ServerMessage::EntitySpawn(value) if value.id == subject => Some(value),
            ServerMessage::StallSign(sign) if sign.owner == subject => panic!("sign preceded spawn"),
            _ => None,
        })
        .await;
        assert_eq!(spawn.id, subject);
        assert_eq!(peer.sign(subject, true).await.board, [2001, 3]);
        message(&mut peer.bot, |message| match message {
            ServerMessage::ZoneEntered(value) => Some(value),
            _ => None,
        })
        .await;

        advert(&seller, "Cafe\u{301}\n");
        for recipient in [&mut seller, &mut buyer, &mut peer] {
            let line = chat(recipient).await;
            assert_eq!(
                (line.from.as_str(), line.from_id, line.text.as_str()),
                (SELLER, Some(subject), "Café")
            );
        }
        if scope == "zone" {
            let line = chat(&mut distant).await;
            assert_eq!((line.from_id, line.text.as_str()), (None, "Café"));
        } else {
            distant
                .session_quiet(|message| matches!(message, ServerMessage::ChatReceive(_)))
                .await;
        }

        assert!(
            market
                .world
                .server()
                .set_character_gm_level_for_test(WORLD, 1, market.ids[PEER], GmLevel::GameMaster)
                .await
        );
        peer.bot.gm_command("goto 1 30 4").unwrap();
        message(&mut peer.bot, |message| match message {
            ServerMessage::EntityDespawn(value) if value.id == subject => Some(value),
            ServerMessage::StallSign(sign) if sign.owner == subject => panic!("sign at interest exit"),
            _ => None,
        })
        .await;
        let moved = message(&mut peer.bot, |message| match message {
            ServerMessage::GmResult(value) => Some(value),
            _ => None,
        })
        .await;
        assert!(moved.ok);
        peer.session_quiet(
            |message| matches!(message, ServerMessage::StallSign(sign) if sign.owner == subject),
        )
        .await;

        peer.bot.gm_command("goto 1 6 4").unwrap();
        message(&mut peer.bot, |message| match message {
            ServerMessage::EntitySpawn(value) if value.id == subject => Some(value),
            ServerMessage::StallSign(sign) if sign.owner == subject => {
                panic!("sign preceded range-entry spawn")
            }
            _ => None,
        })
        .await;
        assert_eq!(peer.sign(subject, true).await.board, [2001, 3]);

        buyer.browse(subject, ItemCode::Ok).await;
        let seq = buyer.buy(subject, (0, 101, 1, 10), None);
        stall_update(&mut buyer).await;
        buyer.item_result(seq, ItemCode::Ok).await;
        buyer.contents(subject, ItemCode::Ok).await;
        for recipient in [&mut seller, &mut buyer, &mut peer] {
            assert_eq!(recipient.sign(subject, true).await.board, [2001, 2]);
        }
        seller.bot.stall_close().unwrap();
        for recipient in [&mut seller, &mut buyer, &mut peer] {
            let sign = recipient.sign(subject, false).await;
            assert!(sign.title.is_empty());
            assert_eq!(sign.board, [0, 0]);
        }
        drop((seller, buyer, distant, peer));
        market.world.end().await;
    }
}

/// MCS-007 and MCS-005: an item on an open stall that expires empties its stall place
/// (`StallPlaces`, the changed sign, fresh contents to the browser), and the emptied stall then
/// closes (`stall.close_when_empty`), ending the browse.
#[tokio::test]
async fn mcs_007_expiry_removes_listing_updates_browser_and_closes() {
    const EXPIRES_AT: i64 = 1_000_004;
    let _timed = Timed::start("mcs_007");
    let mut expiring = stack(101, 5);
    expiring.item.expires = Some(EXPIRES_AT as u64);
    let market = Market::launch(
        stall_content(STALL_PROFILE, ""),
        &[
            player(SELLER, 6.0, 0, vec![expiring]),
            player(BUYER, 6.5, 100, vec![]),
        ],
    )
    .await;
    market
        .world
        .server()
        .set_item_expiry_time_for_test(EXPIRES_AT - 1);
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    seller.list(3, 10).await;
    buyer.sign(seller.entity, true).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;

    // The first online check sees a live item. After its UTC expiry the next check removes it.
    let check_ticks = 60 * market.tick_rate();
    market.advance_ticks(check_ticks).await;
    market.world.server().set_item_expiry_time_for_test(EXPIRES_AT);
    market.advance_ticks(check_ticks - 1).await;
    let expiry = |message: &ServerMessage| matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Expire);
    let buyer_entity = buyer.entity;
    seller.zone_quiet(buyer_entity, expiry).await;
    market.advance_ticks(1).await;
    let update = message(&mut seller.bot, |message| match message {
        ServerMessage::InventoryUpdate(value) if value.reason == InventoryReason::Expire => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(update.changes[0].inst, None);
    seller.places(StallState::Open, 0).await;
    seller.sign(seller.entity, true).await;
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;
    assert!(
        buyer
            .contents(seller.entity, ItemCode::Ok)
            .await
            .places
            .is_empty()
    );
    buyer.contents(seller.entity, ItemCode::WrongState).await;
    seller.zone_quiet(buyer_entity, expiry).await;
    drop((seller, buyer));
    market.world.end().await;
}
