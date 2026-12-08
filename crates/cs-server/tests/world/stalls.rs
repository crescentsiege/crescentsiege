//! Wired stall acceptance tests (T-MCS-01 through T-MCS-05).

use std::path::Path;

use super::*;
use crate::network_support::{session_barrier, zone_barrier};
use cs_bot::proto::{
    ChatChannel, ChatReceive, GmResult, ItemResult, StallAdd, StallBrowse, StallBuy, StallContents,
    StallOpen, StallPlaces, StallRemove, StallSign, StallStart, StallState, TradePhase, TradeReason,
};
use cs_server::server::{CombatTestCommand, CombatTestReply};
use cs_storage::{GmLevel, ItemProperty};

const SELLER: &str = "Seller";
const BUYER: &str = "Buyer";
const PEER: &str = "Peer";
const HELPER: &str = "Helper";
const BLOCKED: &str = "Blocked";
const DEAD: &str = "Dead";
const DISTANT: &str = "Distant";

const STALL_PROFILE: &str = "
[stall]
places = 4
title_max = 8
price_max = 100
range = 8.0
";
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

const STALL_AREAS: &str = "
[[row]]
id = 5
key = 'no_trade'
kind = 'extra'
trade = false
";

fn stall_release(profile: &str, world: &str) -> super::super::super::BuiltRelease {
    let areas = format!("{AREAS}{STALL_AREAS}");
    let items = format!(
        "{ITEMS}
[[row]]
id=2010
name='items.propped'
stack_max=8
durability_max=10
"
    );
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("tables/inventory_areas.toml", areas.as_str()),
            ("tables/equipment_slots.toml", SLOTS),
            ("tables/items.toml", items.as_str()),
            (
                "tables/item_states.toml",
                "[[row]]
id=1
key='bound'
flags=['no_trade']",
            ),
            (
                "tables/item_props.toml",
                "[[row]]
id=1
key='quality'",
            ),
            (
                "tables/npc_templates.toml",
                "[[row]]
id=1
kind='npc'",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]
id=1
menu=1
service=1",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]
id=1",
            ),
            (
                "tables/item_services.toml",
                "[[row]]
id=1
key='test_service'",
            ),
            (
                "zones/synthetic.cszsrv",
                r#"
format=1
start={position=[6.0,0.0,4.0],heading=0.0}
[[spawn]]
template=1
position=[6.0,0.0,5.0]
"#,
            ),
            (
                "profile/items.toml",
                "[inventory]
money_max=1000
capacity=8
[trade]
ask_interval=0.0",
            ),
            (
                "profile/interest.toml",
                "region_size=8.0
radius=1",
            ),
            ("profile/stalls.toml", profile),
            ("profile/world/stalls.toml", world),
            (
                "profile/profile.toml",
                r#"
name='synthetic'
version='1.0.0'
profile_api='1.0'
[parts]
values=['looks','items','interest','stalls','stalls_world']
"#,
            ),
            ("profile/rules/regen.luau", super::super::super::NO_REGEN),
            ("profile/rules/stalls.luau", STALL_RULES),
        ]),
        asset_roles: BTreeMap::from([("profile/world/stalls.toml", cs_pack_core::Role::Server)]),
        ..Default::default()
    })
}

struct Market {
    _work: tempfile::TempDir,
    config: cs_server::config::ServerConfig,
    server: Server,
    tls: BotTls,
    ids: BTreeMap<&'static str, CharId>,
}

struct Player {
    bot: Bot,
    entity: EntityId,
    seq: u16,
}

impl Market {
    async fn launch(release: &super::super::super::BuiltRelease, players: &[SeedPlayer]) -> Self {
        Self::start(release, players, false).await
    }

    async fn start(
        release: &super::super::super::BuiltRelease,
        players: &[SeedPlayer],
        manual_ticks: bool,
    ) -> Self {
        let (work, _, mut config, tls) = fixture(release);
        config.manual_zone_ticks_for_test = manual_ticks;
        config.limits.rate_items_burst = 100;
        config.limits.max_connections_per_ip = 32;
        config.limits.new_connections_per_ip_per_minute = 120;
        seed(
            &config,
            &players.iter().map(|(name, ..)| *name).collect::<Vec<_>>(),
        );
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let mut ids = BTreeMap::new();
        for (name, nation, money, position, items) in players {
            let id = seed_items(
                &db,
                name,
                name,
                if *name == DEAD { 0 } else { 100 },
                items.clone(),
            );
            let mut character = db.load_character(id).unwrap().unwrap();
            assert_eq!(*nation, 1, "the default fixture creates nation-one characters");
            character.state.money = *money;
            character.state.position = *position;
            db.save_character_state(id, &character.state).unwrap();
            ids.insert(*name, id);
        }
        drop(db);
        let server = Server::start(config.clone()).await.unwrap();
        Self {
            _work: work,
            config,
            server,
            tls,
            ids,
        }
    }

    async fn join(&self, name: &'static str) -> Player {
        let (bot, entity) = join(&self.server, self.tls.clone(), name, self.ids[name]).await;
        Player { bot, entity, seq: 0 }
    }

    async fn gm(&self) -> Player {
        let helper = self.join(HELPER).await;
        assert!(
            self.server
                .set_character_gm_level_for_test(WORLD, 1, self.ids[HELPER], GmLevel::Administrator,)
                .await
        );
        helper
    }

    fn path(&self) -> &Path {
        &self.config.storage.path
    }

    fn tick_rate(&self) -> u64 {
        u64::from(self.config.worlds[0].tick_rate_hz)
    }

    async fn advance_ticks(&self, ticks: u64) {
        assert!(matches!(
            self.server
                .test_combat(WORLD, 1, CombatTestCommand::AdvanceTicks(ticks))
                .await,
            Some(CombatTestReply::TickTimes { .. })
        ));
    }

    async fn kill(&self, entity: EntityId) {
        assert!(matches!(
            self.server
                .test_combat(WORLD, 1, CombatTestCommand::Kill(entity))
                .await,
            Some(CombatTestReply::Applied)
        ));
    }

    async fn pending(&self, name: &'static str) {
        timeout(WAIT, async {
            loop {
                if self
                    .server
                    .test_item_transfers(WORLD, 1, self.ids[name], None)
                    .await
                    == Some((true, false))
                {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("stall purchase did not reach the pending transfer state");
    }
}

type SeedPlayer = (&'static str, u8, u64, [f32; 3], Vec<InventorySlot>);

fn player(name: &'static str, x: f32, money: u64, items: Vec<InventorySlot>) -> SeedPlayer {
    (name, 1, money, [x, 0.0, 4.0], items)
}

fn stack(serial: u64, count: u32) -> InventorySlot {
    instance(1, 0, serial, 2001, count)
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
        assert_eq!((result.seq, result.code), (seq, code));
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
        let code = if let Ok(size) = expected {
            self.places(StallState::SettingUp, size).await;
            ItemCode::Ok
        } else {
            expected.unwrap_err()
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
        if let Ok(size) = expected {
            self.places(StallState::Open, size).await;
            let sign = self.sign(self.entity, true).await;
            self.item_result(seq, ItemCode::Ok).await;
            Some(sign)
        } else {
            self.item_result(seq, expected.unwrap_err()).await;
            None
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
        self.bot.gm_command(line).unwrap();
        message(&mut self.bot, |message| match message {
            ServerMessage::GmResult(value) => Some(value),
            _ => None,
        })
        .await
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
}

#[tokio::test]
async fn t_mcs_01_setup_refusal_order_and_place_locks() {
    use ItemCode::{Ok as ItemOk, *};
    let release = stall_release(
        STALL_PROFILE,
        "[stall]
spacing=2.0",
    );
    let mut bound = instance(1, 2, 103, 2002, 1);
    bound.item.state = 1;
    let market = Market::launch(
        &release,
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
    let mut helper = market.gm().await;

    dead.open(Dead).await;
    let refusal = blocked.open(Requirements).await.detail.unwrap();
    assert_eq!(
        (refusal.text.as_str(), refusal.args.as_slice()),
        ("items.stall.cannot", &["blocked".to_owned()][..])
    );
    seller.bot.ask_trade(buyer.entity).unwrap();
    seller.trade_state(TradePhase::Waiting, None).await;
    buyer.trade_state(TradePhase::Asked, None).await;
    buyer.bot.answer_trade(true).unwrap();
    seller.trade_state(TradePhase::Open, None).await;
    buyer.trade_state(TradePhase::Open, None).await;
    seller.open(Trading).await;
    seller.add((4, (1, 0), 999), 8, 101, Err(Stale)).await;
    seller.add((4, (1, 0), 101), 8, 101, Err(Trading)).await;
    seller.bot.cancel_trade().unwrap();
    seller
        .trade_state(TradePhase::None, Some(TradeReason::Cancelled))
        .await;
    buyer
        .trade_state(TradePhase::None, Some(TradeReason::Cancelled))
        .await;
    seller.add((4, (1, 0), 101), 8, 101, Err(WrongState)).await;
    seller.open(ItemOk).await;
    seller.open(WrongState).await;
    buyer.open(Busy).await;
    seller.start("too long for the stall", Err(WrongState)).await;
    seller.add((4, (1, 0), 101), 8, 101, Err(NotAllowed)).await;

    assert!(matches!(
        market
            .server
            .test_combat(
                WORLD,
                1,
                CombatTestCommand::ItemRestrictions {
                    entity: seller.entity,
                    locked: Some(ItemPlace { area: 1, index: 0 }),
                }
            )
            .await,
        Some(CombatTestReply::Applied)
    ));
    seller.add((0, (1, 0), 101), 1, 1, Err(Busy)).await;
    market
        .server
        .test_combat(
            WORLD,
            1,
            CombatTestCommand::ItemRestrictions {
                entity: seller.entity,
                locked: None,
            },
        )
        .await;
    for (at, serial) in [((1, 1), 102), ((1, 2), 103), ((5, 0), 104)] {
        seller.add((0, at, serial), 1, 1, Err(NotAllowed)).await;
    }
    seller.add((0, (1, 3), 105), 2, 101, Err(Declined)).await;
    seller.add((0, (1, 0), 101), 6, 101, Err(Stale)).await;
    seller.add((0, (1, 0), 101), 3, 101, Err(NotAllowed)).await;
    seller.add((0, (1, 0), 101), 3, 100, Result::Ok(1)).await;
    seller.add((0, (1, 1), 102), 1, 1, Err(Busy)).await;
    seller.add((3, (1, 0), 101), 3, 1, Err(Stale)).await;
    seller.add((3, (1, 0), 101), 2, 1, Result::Ok(2)).await;
    let seq = seller.seq();
    move_item(&seller.bot, seq, 101, (1, 0), (1, 5), 1);
    seller.item_result(seq, Busy).await;
    let seq = seller.seq();
    use_item(&seller.bot, seq, 101, (1, 0));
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
    buyer.open(Busy).await;
    market.server.shutdown().await.unwrap();

    let disabled = stall_release("[stall]\nenabled=false", "[stall]\nforbidden_zones=[1]");
    let market = Market::launch(&disabled, &[player(DEAD, 6.0, 0, vec![])]).await;
    market.join(DEAD).await.open(Unavailable).await;
    market.server.shutdown().await.unwrap();
    let forbidden = stall_release(STALL_PROFILE, "[stall]\nforbidden_zones=[1]");
    let market = Market::launch(&forbidden, &[player(BLOCKED, 6.0, 0, vec![])]).await;
    market.join(BLOCKED).await.open(NotAllowed).await;
    market.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_mcs_02_close_causes_release_locks_and_notify() {
    use ItemCode::{Ok as ItemOk, *};
    let release = stall_release(STALL_PROFILE, "[stall]\nsetup_timeout=2.5\nmove_tolerance=0.5");
    let market = Market::start(
        &release,
        &[
            player(SELLER, 6.0, 0, vec![stack(101, 5)]),
            player(BUYER, 6.5, 40, vec![]),
            player(HELPER, 6.0, 0, vec![]),
        ],
        true,
    )
    .await;
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    let mut helper = market.gm().await;

    let Some(CombatTestReply::NpcSpawn { id: npc, .. }) = market
        .server
        .test_combat(WORLD, 1, CombatTestCommand::SpawnedNpc(1))
        .await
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
    assert!(helper.gm("stalls").await.text.contains("places=1/4 browsers=1"));
    seller.bot.interact(npc).unwrap();
    zone_barrier(&mut seller.bot, npc, |message| {
        matches!(message, ServerMessage::NpcMenu(_))
    })
    .await;
    buyer.bot.ask_trade(seller.entity).unwrap();
    buyer.trade_state(TradePhase::None, Some(TradeReason::Busy)).await;
    seller.bot.stall_close().unwrap();
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;
    buyer.sign(seller.entity, false).await;
    buyer.contents(seller.entity, WrongState).await;
    seller.bot.stall_close().unwrap();
    session_barrier(&mut seller.bot, |message| {
        matches!(
            message,
            ServerMessage::StallPlaces(_) | ServerMessage::StallSign(_)
        )
    })
    .await;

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

    seller.open(ItemOk).await;
    seller.add((0, (1, 0), 101), 2, 10, Result::Ok(1)).await;
    let setup_ticks = market.tick_rate() * 5 / 2;
    market.advance_ticks(setup_ticks - 1).await;
    zone_barrier(&mut seller.bot, npc, |message| {
        matches!(message, ServerMessage::StallPlaces(_))
    })
    .await;
    market.advance_ticks(1).await;
    seller.places(StallState::None, 0).await;

    assert!(
        market
            .server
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
        zone_barrier(&mut seller.bot, npc, |_| false).await;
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
    market.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_mcs_02_zone_logout_and_reload() {
    let release = stall_release(STALL_PROFILE, "");
    let second_item = instance(1, 1, 102, 2002, 1);
    let market = Market::launch(
        &release,
        &[
            player(SELLER, 6.0, 0, vec![stack(101, 5), second_item]),
            player(BUYER, 6.5, 40, vec![]),
            player(HELPER, 6.0, 0, vec![]),
        ],
    )
    .await;
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    let mut gm = market.gm().await;

    seller.open(ItemCode::Ok).await;
    seller.add((0, (1, 1), 102), 1, 10, Result::Ok(1)).await;
    seller.add((1, (1, 0), 101), 1, 10, Result::Ok(2)).await;
    seller.start("Expires", Result::Ok(2)).await;
    buyer.sign(seller.entity, true).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;
    // GM mutation invalidates one listed place, not all listings on the stall.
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
    let disabled = stall_release("[stall]\nenabled=false", "");
    release.replace_content(&disabled);
    market.server.reload_profile().await.unwrap();
    seller.places(StallState::None, 0).await;
    seller.sign(seller.entity, false).await;
    buyer.sign(seller.entity, false).await;
    buyer.contents(seller.entity, ItemCode::WrongState).await;
    seller.open(ItemCode::Unavailable).await;

    let enabled = stall_release(STALL_PROFILE, "");
    release.replace_content(&enabled);
    market.server.reload_profile().await.unwrap();
    seller.list(1, 10).await;
    buyer.sign(seller.entity, true).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;
    assert!(gm.gm("summon Seller").await.ok);
    assert!(
        market
            .server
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
    market.server.shutdown().await.unwrap();
    let restarted = Server::start(market.config.clone()).await.unwrap();
    let (mut seller, _) = join(&restarted, market.tls.clone(), SELLER, market.ids[SELLER]).await;
    move_item(&seller, 1, 101, (1, 0), (1, 2), 0);
    result(&mut seller, 1, ItemCode::Ok).await;
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_mcs_03_browse_checks_limits_and_session_end() {
    use ItemCode::{Ok as ItemOk, *};
    let release = stall_release(STALL_PROFILE, "[stall]\nbrowsers_max=1");
    let market = Market::launch(
        &release,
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
    let mut help = market.gm().await;

    dead.browse(u32::MAX, Dead).await;
    buyer.bot.ask_trade(peer.entity).unwrap();
    buyer.trade_state(TradePhase::Waiting, None).await;
    peer.trade_state(TradePhase::Asked, None).await;
    peer.bot.answer_trade(true).unwrap();
    buyer.trade_state(TradePhase::Open, None).await;
    peer.trade_state(TradePhase::Open, None).await;
    buyer.browse(u32::MAX, Trading).await;
    buyer.bot.cancel_trade().unwrap();
    buyer
        .trade_state(TradePhase::None, Some(TradeReason::Cancelled))
        .await;
    peer.trade_state(TradePhase::None, Some(TradeReason::Cancelled))
        .await;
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
    buyer.browse(peer.entity, ItemOk).await;
    help.browse(seller.entity, ItemOk).await;
    help.warp(22.0).await;
    help.contents(seller.entity, TooFar).await;
    market.kill(buyer.entity).await;
    buyer.contents(peer.entity, Dead).await;
    help.warp(6.0).await;
    help.browse(seller.entity, ItemOk).await;
    seller.bot.stall_close().unwrap();
    help.contents(seller.entity, WrongState).await;
    help.browse(peer.entity, ItemOk).await;
    help.bot.stall_leave().unwrap();
    session_barrier(&mut help.bot, |message| {
        matches!(message, ServerMessage::StallContents(_))
    })
    .await;
    market.server.shutdown().await.unwrap();
}

fn holdings(path: &Path, id: CharId) -> CharacterState {
    SqliteStorage::open_default(path)
        .unwrap()
        .load_character(id)
        .unwrap()
        .unwrap()
        .state
}

fn audit(path: &Path) -> Vec<(i64, Option<u32>, Option<u32>)> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut query = db
        .prepare("SELECT money, item, count FROM item_log WHERE kind='stall' ORDER BY id")
        .unwrap();
    query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test]
async fn t_mcs_04_partial_stacks_and_buy_refusals() {
    use ItemCode::{Ok as ItemOk, *};
    for merge in [false, true] {
        let release = stall_release(STALL_PROFILE, "");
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
            &release,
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
        let mut helper = market.gm().await;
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
        buyer.bot.ask_trade(peer.entity).unwrap();
        buyer.trade_state(TradePhase::Waiting, None).await;
        peer.trade_state(TradePhase::Asked, None).await;
        peer.bot.answer_trade(true).unwrap();
        buyer.trade_state(TradePhase::Open, None).await;
        peer.trade_state(TradePhase::Open, None).await;
        let seq = buyer.buy(seller.entity, (0, 101, 1, 10), None);
        buyer.item_result(seq, Trading).await;
        buyer.bot.cancel_trade().unwrap();
        buyer
            .trade_state(TradePhase::None, Some(TradeReason::Cancelled))
            .await;
        peer.trade_state(TradePhase::None, Some(TradeReason::Cancelled))
            .await;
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
        let source = holdings(market.path(), market.ids[SELLER]);
        let destination = holdings(market.path(), market.ids[BUYER]);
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
        assert_eq!(
            audit(market.path()),
            [(0, Some(2010), Some(3)), (27, None, None), (3, None, None)]
        );

        seller.open(ItemOk).await;
        seller.add((0, (1, 1), 102), 3, 10, Result::Ok(1)).await;
        seller.start("Heavy", Result::Ok(1)).await;
        peer.browse(seller.entity, ItemOk).await;
        let seq = peer.buy(seller.entity, (0, 102, 3, 10), None);
        peer.item_result(seq, TooHeavy).await;
        market.server.shutdown().await.unwrap();
    }
}

async fn stall_update(player: &mut Player) -> InventoryUpdate {
    message(&mut player.bot, |message| match message {
        ServerMessage::InventoryUpdate(value) if value.reason == InventoryReason::Stall => Some(value),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_mcs_04_race_slow_storage_and_crash_after_commit() {
    let release = stall_release(STALL_PROFILE, "");
    let market = Market::launch(
        &release,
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

    let db = SqliteStorage::open_default(market.path()).unwrap();
    let sql = rusqlite::Connection::open(market.path()).unwrap();
    sql.execute_batch("BEGIN IMMEDIATE").unwrap();
    let first = buyer.buy(seller.entity, (0, 101, 1, 10), None);
    market.pending(BUYER).await;
    let second = peer.buy(seller.entity, (0, 101, 1, 10), None);
    let before = market.server.zone_tick_stats()[0].ticks;
    sleep(Duration::from_millis(500)).await;
    let stats = &market.server.zone_tick_stats()[0];
    assert!(
        stats.ticks >= before + 5 && stats.worst < Duration::from_millis(100),
        "{stats:?}"
    );
    assert_eq!(
        db.load_character(market.ids[SELLER])
            .unwrap()
            .unwrap()
            .state
            .inventory[0]
            .item
            .serial,
        101
    );
    sql.execute_batch("COMMIT").unwrap();
    assert_eq!(
        stall_update(&mut buyer).await.changes[0]
            .inst
            .as_ref()
            .unwrap()
            .serial,
        101
    );
    buyer.item_result(first, ItemCode::Ok).await;
    peer.contents(seller.entity, ItemCode::Ok).await;
    peer.contents(seller.entity, ItemCode::Ok).await;
    peer.item_result(second, ItemCode::Stale).await;
    peer.contents(seller.entity, ItemCode::WrongState).await;
    seller.places(StallState::Open, 0).await;
    seller.places(StallState::None, 0).await;

    seller.open(ItemCode::Ok).await;
    seller.add((0, (1, 1), 102), 1, 10, Result::Ok(1)).await;
    seller.start("Crash", Result::Ok(1)).await;
    // Drain the previous browse's closing contents before expecting a new session.
    buyer.contents(seller.entity, ItemCode::Ok).await;
    buyer.contents(seller.entity, ItemCode::WrongState).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;
    assert_eq!(
        market
            .server
            .test_item_transfers(WORLD, 1, market.ids[BUYER], Some(true))
            .await,
        Some((false, false))
    );
    buyer.buy(seller.entity, (0, 102, 1, 10), None);
    market.pending(BUYER).await;
    // Pending means the zone has queued the transfer. This read follows it on the storage worker.
    let buyer_after_commit = timeout(
        WAIT,
        market.server.storage().load_character(market.ids[BUYER]).unwrap(),
    )
    .await
    .expect("storage did not reach the read after the stall purchase")
    .unwrap()
    .unwrap();
    assert_eq!(buyer_after_commit.state.item_revision, 2);
    assert!(market.server.panic_zone(WORLD, 1).await);
    market.server.shutdown().await.unwrap();
    let path = &market.config.storage.path;
    let seller = holdings(path, market.ids[SELLER]);
    let buyer = holdings(path, market.ids[BUYER]);
    assert_eq!(
        (
            seller.money,
            seller.inventory.len(),
            buyer.money,
            buyer.inventory.len()
        ),
        (18, 0, 80, 2)
    );
    assert_eq!(audit(path).len(), 6);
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

#[tokio::test]
async fn t_mcs_05_signs_spawn_board_change_and_advert_scopes() {
    for scope in ["interest", "zone"] {
        let world =
            format!("[stall]\nadvert_scope='{scope}'\nstyles=[{{style=0,board=3}},{{style=7,board=2}}]");
        let release = stall_release(STALL_PROFILE, &world);
        let market = Market::launch(
            &release,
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
        let counted = market.server.stale_world_requests();
        advert(&buyer, "silent");
        session_barrier(&mut buyer.bot, |message| {
            matches!(
                message,
                ServerMessage::ChatReceive(_) | ServerMessage::ChatFail(_)
            )
        })
        .await;
        assert_eq!(market.server.stale_world_requests(), counted + 1);

        seller.open(ItemCode::Ok).await;
        seller.add((0, (1, 0), 101), 3, 10, Result::Ok(1)).await;
        zone_barrier(&mut buyer.bot, seller.entity, |message| {
            matches!(message, ServerMessage::StallSign(_))
        })
        .await;
        assert_eq!(
            seller.start("Signs", Result::Ok(1)).await.unwrap().board,
            [2001, 3]
        );
        assert_eq!(buyer.sign(seller.entity, true).await.style, 7);

        let mut entrant = world_session(&market.server, market.tls.clone(), PEER).await;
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
            session_barrier(&mut distant.bot, |message| {
                matches!(message, ServerMessage::ChatReceive(_))
            })
            .await;
        }

        assert!(
            market
                .server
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
        session_barrier(
            &mut peer.bot,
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
        market.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_mcs_02_expiry_removes_listing_updates_browser_and_closes() {
    const EXPIRES_AT: i64 = 1_000_004;
    let release = stall_release(STALL_PROFILE, "");
    let mut expiring = stack(101, 5);
    expiring.item.expires = Some(EXPIRES_AT as u64);
    let market = Market::start(
        &release,
        &[
            player(SELLER, 6.0, 0, vec![expiring]),
            player(BUYER, 6.5, 100, vec![]),
        ],
        true,
    )
    .await;
    market.server.set_item_expiry_time_for_test(EXPIRES_AT - 1);
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    seller.list(3, 10).await;
    buyer.sign(seller.entity, true).await;
    buyer.browse(seller.entity, ItemCode::Ok).await;

    // The first online check sees a live item. After its UTC expiry the next check removes it.
    let check_ticks = 60 * market.tick_rate();
    market.advance_ticks(check_ticks).await;
    market.server.set_item_expiry_time_for_test(EXPIRES_AT);
    market.advance_ticks(check_ticks - 1).await;
    let expiry = |message: &ServerMessage| matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Expire);
    zone_barrier(&mut seller.bot, buyer.entity, expiry).await;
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
    zone_barrier(&mut seller.bot, buyer.entity, expiry).await;
    market.server.shutdown().await.unwrap();
}

/// MCS-111: a zone holds at most 4,096 open stalls. With 4,095 counted (a test hook), one more
/// opens; the next `StallOpen` answers `busy`, and the place a close frees can be taken again.
#[tokio::test]
async fn mcs_111_stall_open_beyond_the_zone_cap_answers_busy() {
    let release = stall_release(STALL_PROFILE, "");
    let market = Market::launch(
        &release,
        &[player(SELLER, 6.0, 0, vec![]), player(BUYER, 20.0, 0, vec![])],
    )
    .await;
    let mut seller = market.join(SELLER).await;
    let mut buyer = market.join(BUYER).await;
    let fill = |total| {
        market
            .server
            .test_combat(WORLD, 1, CombatTestCommand::FillStalls(total))
    };
    assert!(matches!(fill(4_095).await, Some(CombatTestReply::Count(4_095))));
    seller.open(ItemCode::Ok).await;
    // Asking for more counts nothing: the zone is at its cap with the seller's stall.
    assert!(matches!(
        fill(usize::MAX).await,
        Some(CombatTestReply::Count(4_096))
    ));
    buyer.open(ItemCode::Busy).await;
    seller.bot.stall_close().unwrap();
    seller.places(StallState::None, 0).await;
    buyer.open(ItemCode::Ok).await;
    market.server.shutdown().await.unwrap();
}
