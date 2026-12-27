//! ISV-070 to ISV-077 and ISV-121: storage, trade, and when a transfer between owners is
//! written.

use cs_bot::proto::{
    ClientMessage, DisconnectReason, InventoryReason, MoneyMove, MoneyPlace, NpcWindow, NpcWindowClose,
    TradeOffer, TradeOffers, TradePhase, TradeReason, TradeSide, TradeState,
};
use cs_bot::{BotError, LeaveAnswer};
use cs_storage::{ItemHoldings, ItemTransfer, StorageOwner};

use super::inventory::{AREAS, ITEMS, SLOTS};
use super::*;

const KEEP: &str = r#"
format = 1
start = { position = [6.0, 0.0, 4.0], heading = 0.0 }
[[spawn]]
template = 1
position = [6.0, 0.0, 5.0]
"#;
const TRADE: &str = r#"
[inventory]
money_max = 100
[trade]
ask_interval = 0.0
answer_timeout = 5.0
max_items = 1
"#;
const ZONES: &str = include_str!("../../../cs-testdata/fixtures/world/zones.toml");

async fn transfer_world(values: &str, rule: Option<&str>, zone_exception: bool) -> World {
    transfer_world_with(values, rule, zone_exception, AREAS, ITEMS).await
}

/// As [`transfer_world`], with the inventory areas and items tables given.
async fn transfer_world_with(
    values: &str,
    rule: Option<&str>,
    zone_exception: bool,
    areas: &str,
    items: &str,
) -> World {
    let manifest = manifest(&["looks", "items"]);
    let zones = ZONES.replacen("id = 1", "id = 1\ntrade_other_nations = true", 1);
    let mut files = vec![
        ("profile/profile.toml", manifest.as_str()),
        ("profile/items.toml", values),
        ("profile/rules/regen.luau", NO_REGEN),
        ("tables/inventory_areas.toml", areas),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", items),
        ("tables/npc_templates.toml", "[[row]]\nid = 1\nkind = 'npc'"),
        ("tables/npc_combat.toml", "[[row]]\nid = 1"),
        ("zones/synthetic.cszsrv", KEEP),
    ];
    if let Some(rule) = rule {
        files.push(("profile/rules/transfers.luau", rule));
    }
    if zone_exception {
        files.push(("tables/zones.toml", &zones));
    }
    World::start(&files).await
}

fn money(bot: &Bot, seq: u16, from: MoneyPlace, to: MoneyPlace, amount: u64) {
    bot.move_money(MoneyMove {
        seq,
        from,
        to,
        amount,
    })
    .unwrap();
}

async fn storage_open(bot: &mut Bot) -> StorageOpen {
    message(bot, |message| match message {
        ServerMessage::StorageOpen(value) => Some(value),
        _ => None,
    })
    .await
}

async fn storage_close(bot: &mut Bot, code: ItemCode) -> NpcWindowClose {
    message(bot, |message| match message {
        ServerMessage::NpcWindowClose(value) => {
            assert_eq!((value.window, value.code), (NpcWindow::Storage, Some(code)));
            Some(value)
        }
        _ => None,
    })
    .await
}

fn close_storage(bot: &Bot, npc: EntityId) {
    bot.send(ClientMessage::NpcWindowClose(NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
}

async fn storage_transfer(bot: &mut Bot, seq: u16, carried: u64, stored: u64) {
    let changes = result(bot, seq, ItemCode::Ok).await;
    assert_eq!(changes.inventory[0].reason, InventoryReason::Storage);
    assert_eq!(changes.inventory[0].money, Some(carried));
    assert_eq!(changes.storage.unwrap().money, stored);
}

async fn storage_npc(world: &World) -> EntityId {
    match world.zone(CombatTestCommand::SpawnedNpc(1)).await {
        CombatTestReply::NpcSpawn { id, .. } => id,
        other => panic!("the storage NPC did not spawn: {other:?}"),
    }
}

async fn stored(world: &World, owner: StorageOwner) -> ItemHoldings {
    world
        .storage()
        .load_item_storage(owner, 2)
        .unwrap()
        .await
        .unwrap()
}

/// ISV-070 to ISV-073 and ISV-121 for one `storage.scope`: opening charges the fee and lists
/// the storage places and money; `MoneyMove` needs the session and keeps both ends within
/// 0 – `money_max`; other money pairs are `not_allowed`; item moves follow ISV-031 step 6
/// (`no_store`, the weight check on withdrawal) and `no_store_merge` stacks never merge; each
/// accepted transfer is in storage before its reply. A second character of the account sees
/// the same storage only when the scope is `account`.
async fn storage_scope(scope: &str) {
    use MoneyPlace::{Carried, Storage as Stored, Trade};
    let values = format!("[inventory]\ncapacity=1\nmoney_max=100\n[storage]\nscope='{scope}'\nopen_fee=7");
    let world = transfer_world(&values, None, false).await;
    let slots = vec![
        instance(1, 0, 51, 1001, 1),
        instance(1, 1, 52, 2006, 1),
        instance(1, 2, 53, 2007, 4),
        instance(1, 3, 54, 2007, 3),
    ];
    let account = world.account("keeper", GmLevel::Player).await;
    let a = world
        .character(account, Seed::new("Keeper", slots.clone()).money(100))
        .await;
    let b = world
        .character(
            account,
            Seed {
                slot: 1,
                ..Seed::new("Another", vec![]).money(7)
            },
        )
        .await;
    let owner = if scope == "account" {
        StorageOwner::Account(WORLD, account)
    } else {
        StorageOwner::Character(a)
    };
    world
        .storage()
        .commit_item_transfer(ItemTransfer {
            quests: Default::default(),
            characters: vec![(
                a,
                ItemHoldings {
                    slots,
                    money: 100,
                    revision: 0,
                },
            )],
            storage: Some((
                owner,
                ItemHoldings {
                    slots: vec![],
                    money: 95,
                    revision: 0,
                },
            )),
            log: vec![],
        })
        .unwrap()
        .await
        .unwrap();
    let npc = storage_npc(&world).await;
    let (mut bot, _, _) = world.join("keeper", a).await;
    money(&bot, 1, Carried, Stored, 1);
    result(&mut bot, 1, ItemCode::WrongState).await;
    assert!(world.server().open_storage_for_test(WORLD, 1, a, npc));
    let opening = message(&mut bot, inventory_update).await;
    assert_eq!(opening.money, Some(93), "the opening fee is charged");
    let opened = storage_open(&mut bot).await;
    assert_eq!((opened.npc, opened.area, opened.money), (npc, 2, 95));
    assert!(opened.slots.is_empty());

    money(&bot, 2, Carried, Stored, 6);
    result(&mut bot, 2, ItemCode::MoneyLimit).await;
    money(&bot, 3, Carried, Stored, 5);
    storage_transfer(&mut bot, 3, 88, 100).await;
    money(&bot, 4, Stored, Carried, 13);
    result(&mut bot, 4, ItemCode::MoneyLimit).await;
    money(&bot, 5, Stored, Carried, 101);
    result(&mut bot, 5, ItemCode::NotEnoughMoney).await;
    money(&bot, 6, Stored, Trade, 1);
    result(&mut bot, 6, ItemCode::NotAllowed).await;
    money(&bot, 7, Stored, Carried, 12);
    storage_transfer(&mut bot, 7, 100, 88).await;
    // ISV-121: both ends are written before the reply.
    assert_eq!(world.saved(a).await.money, 100);
    assert_eq!(stored(&world, owner).await.money, 88);

    move_item(&bot, 8, 52, (1, 1), (2, 1), 0);
    result(&mut bot, 8, ItemCode::NotAllowed).await;
    move_item(&bot, 9, 53, (1, 2), (2, 1), 0);
    assert_eq!(
        result(&mut bot, 9, ItemCode::Ok).await.storage.unwrap().slots[0]
            .inst
            .serial,
        53
    );
    assert_eq!(stored(&world, owner).await.slots[0].item.serial, 53);
    assert!(
        world
            .saved(a)
            .await
            .inventory
            .iter()
            .all(|slot| slot.item.serial != 53),
        "the stored item left the character in the same write"
    );
    // `no_store_merge`: the same item never merges in storage, and a partial count cannot swap.
    move_item(&bot, 10, 54, (1, 3), (2, 1), 1);
    result(&mut bot, 10, ItemCode::NotAllowed).await;
    // The whole-place swap would withdraw 4 while the heavy item is carried.
    move_item(&bot, 11, 54, (1, 3), (2, 1), 0);
    assert!(result(&mut bot, 11, ItemCode::TooHeavy).await.storage.is_none());
    move_item(&bot, 12, 51, (1, 0), (2, 0), 0);
    result(&mut bot, 12, ItemCode::Ok).await;
    move_item(&bot, 13, 54, (1, 3), (2, 1), 0);
    let swap = result(&mut bot, 13, ItemCode::Ok).await;
    assert_eq!(swap.storage.unwrap().slots[1].inst.serial, 54);
    move_item(&bot, 14, 51, (2, 0), (1, 0), 0);
    result(&mut bot, 14, ItemCode::TooHeavy).await;

    // A close naming another NPC leaves the session; the real close ends it.
    close_storage(&bot, npc + 1);
    money(&bot, 15, Carried, Stored, 1);
    storage_transfer(&mut bot, 15, 99, 89).await;
    close_storage(&bot, npc);
    money(&bot, 16, Carried, Stored, 1);
    result(&mut bot, 16, ItemCode::WrongState).await;

    assert!(matches!(
        bot.return_to_character_select().await.unwrap(),
        LeaveAnswer::CharacterList(_)
    ));
    let start = bot.select_character(b.0).await.unwrap();
    bot.zone_ready(start.zone).await.unwrap();
    assert!(world.server().open_storage_for_test(WORLD, 1, b, npc));
    let balance = message(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(value) => value.money,
        _ => None,
    })
    .await;
    assert_eq!(balance, 0);
    let opened = storage_open(&mut bot).await;
    assert_eq!(
        (opened.money, opened.slots.len()),
        if scope == "account" { (89, 2) } else { (0, 0) }
    );
    // With no money left the fee refuses the next opening.
    close_storage(&bot, npc);
    zone_barrier(&mut bot, npc, |_| false).await;
    assert!(world.server().open_storage_for_test(WORLD, 1, b, npc));
    storage_close(&mut bot, ItemCode::NotEnoughMoney).await;
    world.end().await;
}

#[tokio::test]
async fn isv_070_071_072_073_account_storage_fee_money_bounds_and_item_rules() {
    let _timed = Timed::start("storage_account");
    storage_scope("account").await;
}

#[tokio::test]
async fn isv_070_071_072_073_character_storage_fee_money_bounds_and_item_rules() {
    let _timed = Timed::start("storage_character");
    storage_scope("character").await;
}

/// REF-020A (Q-1726): a start's `storage` and `storage_gold`, seeded before the server loads
/// through `Storage::seed_item_storage` at the place `ContentBundle::item_storage` names for each
/// `storage.scope`, are what the character's storage NPC opens.
#[tokio::test]
async fn ref_020a_a_seeded_inn_storage_opens_with_its_items_and_gold() {
    use std::sync::mpsc;

    use cs_storage::Storage;

    let _timed = Timed::start("storage_seed");
    for scope in ["account", "character"] {
        let manifest = manifest(&["looks", "items"]);
        let values = format!("[inventory]\nmoney_max=1000\n[storage]\nscope='{scope}'\nopen_fee=0");
        let files = [
            ("profile/profile.toml", manifest.as_str()),
            ("profile/items.toml", values.as_str()),
            ("profile/rules/regen.luau", NO_REGEN),
            ("tables/inventory_areas.toml", AREAS),
            ("tables/equipment_slots.toml", SLOTS),
            ("tables/items.toml", ITEMS),
            ("tables/npc_templates.toml", "[[row]]\nid = 1\nkind = 'npc'"),
            ("tables/npc_combat.toml", "[[row]]\nid = 1"),
            ("zones/synthetic.cszsrv", KEEP),
        ];
        let account_scope = scope == "account";
        let (sent, seeded) = mpsc::channel();
        let world = World::start_seeded(&files, move |db| {
            let hash = cs_storage::password::hash(
                PASSWORD,
                &cs_storage::PasswordHashConfig {
                    memory_kib: 64,
                    iterations: 1,
                    ..cs_storage::PasswordHashConfig::default()
                },
            )
            .unwrap();
            let account = db.create_account("keeper", &hash)?.id;
            let character = db
                .create_character(&NewCharacter {
                    account_id: account,
                    world: WORLD,
                    slot: 0,
                    name: "Keeper".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    appearance: vec![],
                    state: CharacterState {
                        zone: 1,
                        position: [6.0, 0.0, 4.0],
                        hp: 100,
                        mp: 50,
                        ..CharacterState::default()
                    },
                })?
                .id;
            let owner = if account_scope {
                StorageOwner::Account(WORLD, account)
            } else {
                StorageOwner::Character(character)
            };
            db.seed_item_storage(
                owner,
                &[instance(2, 0, 61, 1001, 1), instance(2, 3, 62, 2007, 4)],
                250,
            )?;
            sent.send((account, character, owner)).unwrap();
            Ok(())
        })
        .await;
        let (account, character, owner) = seeded.recv().unwrap();
        assert_eq!(
            world
                .server()
                .content()
                .item_storage(WORLD, Some(account), character),
            Some(cs_server::content::ItemStorage {
                owner,
                area: 2,
                size: 4,
            }),
            "{scope}"
        );
        // An account scope needs the character's account.
        assert_eq!(
            world
                .server()
                .content()
                .item_storage(WORLD, None, character)
                .is_some(),
            !account_scope
        );

        let npc = storage_npc(&world).await;
        let (mut bot, _, _) = world.join("keeper", character).await;
        assert!(world.server().open_storage_for_test(WORLD, 1, character, npc));
        let opened = storage_open(&mut bot).await;
        assert_eq!((opened.area, opened.size, opened.money), (2, 4, 250), "{scope}");
        assert_eq!(
            opened
                .slots
                .iter()
                .map(|slot| (slot.pos.index, slot.inst.serial, slot.inst.item, slot.inst.count))
                .collect::<Vec<_>>(),
            [(0, 61, 1001, 1), (3, 62, 2007, 4)],
            "{scope}"
        );
        world.end().await;
    }
}

/// ISV-071: the rule `storage_open` may refuse with a code and detail, and then no fee is
/// charged; an NPC out of range answers `too_far`; a dead character and one in a trade cannot
/// open storage.
#[tokio::test]
async fn isv_071_storage_open_rule_refuses_with_its_code_and_detail() {
    let _timed = Timed::start("storage_rule");
    let rule = "return { storage_open = function(c)
        if c.name == 'Visitor' then
            return { code='not_allowed', fee=1, detail={text='items.code.not_allowed', args={}} }
        end
        return { code='ok', fee=3 }
    end }";
    let world = transfer_world("[storage]\nopen_fee=7", Some(rule), false).await;
    let visitor = world.player(Seed::new("Visitor", vec![]).money(20)).await;
    let member = world.player(Seed::new("Member", vec![]).money(20)).await;
    let fallen = world
        .player(Seed {
            hp: 0,
            ..Seed::new("Fallen", vec![]).money(20)
        })
        .await;
    let npc = storage_npc(&world).await;
    let (mut bot, _, _) = world.join("Visitor", visitor).await;
    assert!(world.server().open_storage_for_test(WORLD, 1, visitor, npc));
    let refused = storage_close(&mut bot, ItemCode::NotAllowed).await;
    assert_eq!(refused.detail.unwrap().text, "items.code.not_allowed");
    assert!(world.server().open_storage_for_test(WORLD, 1, visitor, npc + 100));
    storage_close(&mut bot, ItemCode::TooFar).await;
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |message| match message {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    assert_eq!(snapshot.money, 20, "a refused opening charges nothing");

    // The rule names the fee.
    let (mut member_bot, _, _) = world.join("Member", member).await;
    assert!(world.server().open_storage_for_test(WORLD, 1, member, npc));
    assert_eq!(message(&mut member_bot, inventory_update).await.money, Some(17));
    storage_open(&mut member_bot).await;

    let (mut dead, _, _) = world.join("Fallen", fallen).await;
    assert!(world.server().open_storage_for_test(WORLD, 1, fallen, npc));
    storage_close(&mut dead, ItemCode::Dead).await;
    world.end().await;
}

struct Pair {
    world: World,
    a: Bot,
    a_entity: EntityId,
    a_id: CharId,
    b: Bot,
    b_entity: EntityId,
    b_id: CharId,
    hz: u64,
}

impl Pair {
    async fn start(values: &str, rule: Option<&str>, nation: u8, zone_exception: bool) -> Self {
        Self::start_holding(values, rule, nation, zone_exception, |_| {
            vec![
                instance(1, 0, 101, 2001, 5),
                instance(1, 1, 102, 2002, 1),
                instance(1, 2, 103, 2007, 2),
            ]
        })
        .await
    }

    /// As [`Pair::start`], with the Sender's items from `sender`, called before either joins.
    async fn start_holding(
        values: &str,
        rule: Option<&str>,
        nation: u8,
        zone_exception: bool,
        sender: impl FnOnce(&World) -> Vec<InventorySlot>,
    ) -> Self {
        let world = transfer_world(values, rule, zone_exception).await;
        Self::start_on(world, nation, sender).await
    }

    /// As [`Pair::start_holding`], on `world`.
    async fn start_on(world: World, nation: u8, sender: impl FnOnce(&World) -> Vec<InventorySlot>) -> Self {
        let a_id = world.player(Seed::new("Sender", sender(&world)).money(80)).await;
        let b_id = world
            .player(Seed {
                nation,
                ..Seed::new("Receiver", vec![instance(1, 0, 201, 2001, 7)])
                    .money(95)
                    .gm(GmLevel::GameMaster)
            })
            .await;
        let (a, a_entity, _) = world.join("Sender", a_id).await;
        let (b, b_entity, _) = world.join("Receiver", b_id).await;
        world.storage_barrier().await;
        let hz = u64::from(world.server().config().worlds[0].tick_rate_hz);
        Self {
            world,
            a,
            a_entity,
            a_id,
            b,
            b_entity,
            b_id,
            hz,
        }
    }

    async fn invitation(&mut self) {
        self.a.ask_trade(self.b_entity).unwrap();
        let waiting = state(&mut self.a, TradePhase::Waiting, None).await;
        assert_eq!(waiting.partner.unwrap().id, self.b_entity);
        let pending = state(&mut self.b, TradePhase::Asked, None).await;
        assert_eq!(pending.partner.unwrap().id, self.a_entity);
        let asked = message(&mut self.b, |message| match message {
            ServerMessage::TradeAsked(asked) => Some(asked),
            _ => None,
        })
        .await;
        assert_eq!((asked.from, asked.name.as_str()), (self.a_entity, "Sender"));
    }

    async fn open(&mut self) {
        self.invitation().await;
        self.b.answer_trade(true).unwrap();
        state(&mut self.a, TradePhase::Open, None).await;
        state(&mut self.b, TradePhase::Open, None).await;
    }

    async fn end(&mut self, reason: TradeReason) -> TradeState {
        let result = state(&mut self.a, TradePhase::None, Some(reason)).await;
        state(&mut self.b, TradePhase::None, Some(reason)).await;
        result
    }

    async fn first_decision(&mut self) {
        self.a.decide_trade().unwrap();
        let first = state(&mut self.a, TradePhase::Open, None).await;
        let second = state(&mut self.b, TradePhase::Open, None).await;
        assert!(first.decided_self && !first.decided_partner);
        assert!(!second.decided_self && second.decided_partner);
    }

    /// Past `trade.ask_interval` (1 s where a test sets it).
    async fn wait_interval(&self) {
        self.world.tick_zone(WORLD, 1, self.hz + 1).await.unwrap();
    }

    /// Sender offers 3 of its stack, Receiver 10 money, and Sender decides.
    async fn endpoints(&mut self) {
        use MoneyPlace::{Carried, Trade};
        self.open().await;
        item(&self.a, 20, 0, 101, 3);
        offers(&mut self.a, TradeSide::Own, 0, Some(3)).await;
        result(&mut self.a, 20, ItemCode::Ok).await;
        offers(&mut self.b, TradeSide::Partner, 0, Some(3)).await;
        money(&self.b, 21, Carried, Trade, 10);
        offers(&mut self.b, TradeSide::Own, 10, None).await;
        result(&mut self.b, 21, ItemCode::Ok).await;
        offers(&mut self.a, TradeSide::Partner, 10, None).await;
        self.first_decision().await;
    }

    /// (money, count of the seeded stack) of both characters as saved.
    async fn holdings(&self) -> [(u64, u32); 2] {
        let mut out = [(0, 0); 2];
        for (entry, (id, serial)) in out.iter_mut().zip([(self.a_id, 101), (self.b_id, 201)]) {
            let saved = self.world.saved(id).await;
            let stack = saved
                .inventory
                .iter()
                .find(|slot| slot.item.serial == serial)
                .unwrap();
            *entry = (saved.money, stack.item.count);
        }
        out
    }
}

async fn state(bot: &mut Bot, phase: TradePhase, reason: Option<TradeReason>) -> TradeState {
    message(bot, |message| match message {
        ServerMessage::TradeState(value) => {
            assert_eq!((value.state, value.reason), (phase, reason), "{value:?}");
            Some(value)
        }
        _ => None,
    })
    .await
}

async fn offers(bot: &mut Bot, side: TradeSide, money: u64, count: Option<u32>) -> TradeOffers {
    message(bot, |message| match message {
        ServerMessage::TradeOffers(value) => {
            assert_eq!((value.side, value.money), (side, money));
            assert_eq!(
                value.items.first().map(|item| (item.index, item.inst.count)),
                count.map(|count| (0, count))
            );
            Some(value)
        }
        _ => None,
    })
    .await
}

fn item(bot: &Bot, seq: u16, index: u16, serial: u64, count: u32) {
    bot.offer_trade(TradeOffer {
        seq,
        at: pos((1, index)),
        serial,
        count,
    })
    .unwrap();
}

/// A session round trip that fails if a trade message was queued before it.
async fn no_trade_message(bot: &mut Bot) {
    session_barrier(bot, |message| {
        matches!(
            message,
            ServerMessage::TradeState(_) | ServerMessage::TradeAsked(_) | ServerMessage::TradeOffers(_)
        )
    })
    .await;
}

/// ISV-074: `TradeAsk` is checked in order (self or dead target `not_allowed`, the ask
/// interval `busy`, range `too_far`, a partner in an NPC session `busy`); the target gets the
/// asked state and `TradeAsked`, the asker waiting; only the asked character's `TradeAnswer`
/// opens or declines it; out-of-state answers, decisions and cancels are ignored; an ask from a
/// character already in a state returns that state; no answer within `trade.answer_timeout`
/// returns both to none (`cancelled`).
#[tokio::test]
async fn isv_074_trade_ask_checks_states_answers_and_timeout() {
    let _timed = Timed::start("trade_ask");
    let values = TRADE.replace("ask_interval = 0.0", "ask_interval = 1.0");
    let mut pair = Pair::start(&values, None, 1, false).await;
    pair.a.ask_trade(pair.a_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::NotAllowed)).await;
    // Out of state: ignored, and an offer answers `wrong_state`.
    pair.a.answer_trade(true).unwrap();
    pair.a.decide_trade().unwrap();
    pair.a.cancel_trade().unwrap();
    item(&pair.a, 1, 0, 101, 1);
    result(&mut pair.a, 1, ItemCode::WrongState).await;
    no_trade_message(&mut pair.a).await;

    pair.invitation().await;
    // ISV-076: a decision before the trade is open is ignored on either side.
    pair.a.decide_trade().unwrap();
    pair.b.decide_trade().unwrap();
    no_trade_message(&mut pair.a).await;
    no_trade_message(&mut pair.b).await;
    // The asker cannot accept its own invitation, and asks from either side return their state.
    pair.a.answer_trade(true).unwrap();
    pair.b.ask_trade(pair.a_entity).unwrap();
    state(&mut pair.b, TradePhase::Asked, None).await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::Waiting, None).await;
    pair.b.answer_trade(false).unwrap();
    pair.end(TradeReason::Declined).await;

    // Within `ask_interval` of the last ask: busy. After it: asked again, then left to time out.
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Busy)).await;
    pair.wait_interval().await;
    pair.invitation().await;
    pair.world.tick_zone(WORLD, 1, pair.hz * 5 + 1).await.unwrap();
    pair.end(TradeReason::Cancelled).await;

    // Range, then a partner with an NPC session.
    pair.wait_interval().await;
    gm(&mut pair.b, "goto 1 25 4").await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::TooFar)).await;
    gm(&mut pair.b, "goto 1 6 4").await;
    let npc = storage_npc(&pair.world).await;
    assert!(
        pair.world
            .server()
            .open_storage_for_test(WORLD, 1, pair.b_id, npc)
    );
    storage_open(&mut pair.b).await;
    pair.wait_interval().await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Busy)).await;
    close_storage(&pair.b, npc);
    money(&pair.b, 2, MoneyPlace::Storage, MoneyPlace::Carried, 1);
    result(&mut pair.b, 2, ItemCode::WrongState).await;

    // Open: an ask returns the open state, and storage cannot be opened while trading (ISV-071).
    pair.wait_interval().await;
    pair.open().await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::Open, None).await;
    assert!(
        pair.world
            .server()
            .open_storage_for_test(WORLD, 1, pair.b_id, npc)
    );
    storage_close(&mut pair.b, ItemCode::Trading).await;
    pair.b.cancel_trade().unwrap();
    pair.end(TradeReason::Cancelled).await;

    // A dead target.
    pair.wait_interval().await;
    pair.world.applied(CombatTestCommand::Kill(pair.b_entity)).await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::NotAllowed)).await;
    pair.world.end().await;
}

/// ISV-077: an explicit cancel from waiting, asked or open ends the trade `cancelled` for
/// both; leaving the range `trade.range` × 2, leaving the zone, logging out or dying ends it
/// `left`; nothing moves.
#[tokio::test]
async fn isv_077_trade_ends_cancelled_or_left_with_nothing_moved() {
    let _timed = Timed::start("trade_end");
    let mut pair = Pair::start(TRADE, None, 1, false).await;
    pair.invitation().await;
    pair.b.cancel_trade().unwrap();
    pair.end(TradeReason::Cancelled).await;
    pair.invitation().await;
    pair.a.cancel_trade().unwrap();
    pair.end(TradeReason::Cancelled).await;
    pair.endpoints().await;
    pair.b.cancel_trade().unwrap();
    pair.end(TradeReason::Cancelled).await;

    // Range: inside twice the range the trade stays open (10 m apart, within 2 x 6 m); beyond it
    // both are told `left`.
    pair.open().await;
    gm(&mut pair.b, "goto 1 16 4").await;
    pair.world.tick_zone(WORLD, 1, 1).await.unwrap();
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::Open, None).await;
    gm(&mut pair.b, "goto 1 25 4").await;
    pair.world.tick_zone(WORLD, 1, 1).await.unwrap();
    pair.end(TradeReason::Left).await;
    gm(&mut pair.b, "goto 1 6 4").await;

    // Death.
    pair.endpoints().await;
    pair.world.applied(CombatTestCommand::Kill(pair.a_entity)).await;
    pair.end(TradeReason::Left).await;

    // Zone change.
    gm(&mut pair.b, "zone 2").await;
    let warp = message(&mut pair.b, |message| match message {
        ServerMessage::ZoneChange(value) => Some(value),
        _ => None,
    })
    .await;
    pair.b.zone_ready(warp.zone).await.unwrap();
    assert_eq!(
        pair.holdings().await,
        [(80, 5), (95, 7)],
        "no ended trade moved anything"
    );
    pair.world.end().await;
}

/// ISV-077: a participant that leaves the zone or logs out with offers on the table ends the
/// trade `left` for the other, and comes back with what it had.
#[tokio::test]
async fn isv_077_zone_change_and_logout_end_an_open_trade_as_left() {
    let _timed = Timed::start("trade_leave");
    let mut pair = Pair::start(TRADE, None, 1, false).await;
    pair.endpoints().await;
    gm(&mut pair.b, "zone 2").await;
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Left)).await;
    let warp = message(&mut pair.b, |message| match message {
        ServerMessage::ZoneChange(value) => Some(value),
        _ => None,
    })
    .await;
    pair.b.zone_ready(warp.zone).await.unwrap();
    // Another zone is out of reach for a new ask.
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::TooFar)).await;
    gm(&mut pair.b, "goto 1 6 4").await;
    let warp = message(&mut pair.b, |message| match message {
        ServerMessage::ZoneChange(value) => Some(value),
        _ => None,
    })
    .await;
    pair.b.zone_ready(warp.zone).await.unwrap();

    pair.endpoints().await;
    assert!(matches!(
        pair.b.logout().await.unwrap(),
        LeaveAnswer::Disconnected(DisconnectReason::Other)
    ));
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Left)).await;
    assert!(matches!(pair.b.recv().await, Err(BotError::Closed)));
    assert_eq!(pair.holdings().await, [(80, 5), (95, 7)]);
    // The sender's offered place is free again.
    move_item(&pair.a, 30, 101, (1, 0), (1, 4), 0);
    result(&mut pair.a, 30, ItemCode::Ok).await;
    pair.world.end().await;
}

/// ISV-077, GM-010 (Q-1700): a participant banned in game with offers on the table is
/// disconnected `banned` at once, and the trade ends `left` for the other with nothing moved.
#[tokio::test]
async fn isv_077_gm_010_a_ban_ends_an_open_trade_as_left_with_nothing_moved() {
    let _timed = Timed::start("trade_ban");
    let mut pair = Pair::start(TRADE, None, 1, false).await;
    let judge = pair
        .world
        .player(Seed::new("Judge", Vec::new()).gm(GmLevel::Administrator))
        .await;
    let (mut judge, _, _) = pair.world.join("Judge", judge).await;
    pair.endpoints().await;
    let reply = gm(&mut judge, "ban Receiver 30m").await;
    assert!(reply.starts_with("banned Receiver until "), "{reply}");
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Left)).await;
    let ended = loop {
        match pair.b.recv().await {
            Ok(_) => {}
            Err(BotError::Disconnected(reason)) => break reason,
            Err(error) => panic!("{error}"),
        }
    };
    assert_eq!(ended, DisconnectReason::Banned);
    assert_eq!(pair.holdings().await, [(80, 5), (95, 7)]);
    drop(judge);
    pair.world.end().await;
}

async fn cross_nation(zone_exception: bool, rule: Option<&str>, allowed: bool) {
    let values = format!("{TRADE}\ncross_nation = false");
    let mut pair = Pair::start(&values, rule, 2, zone_exception).await;
    if allowed {
        pair.open().await;
        pair.b.cancel_trade().unwrap();
        pair.end(TradeReason::Cancelled).await;
    } else {
        pair.a.ask_trade(pair.b_entity).unwrap();
        state(&mut pair.a, TradePhase::None, Some(TradeReason::NotAllowed)).await;
    }
    pair.world.end().await;
}

/// ISV-074: the default `trade_allowed` refuses another nation when `trade.cross_nation` is
/// false, unless the zone has `trade_other_nations`.
#[tokio::test]
async fn isv_074_default_trade_allowed_follows_nation_and_the_zone_exception() {
    let _timed = Timed::start("trade_nations");
    cross_nation(false, None, false).await;
    cross_nation(true, None, true).await;
}

/// ISV-074: a profile's `trade_allowed` rule replaces the default both ways.
#[tokio::test]
async fn isv_074_trade_allowed_rule_overrides_the_default() {
    let _timed = Timed::start("trade_rule");
    cross_nation(
        false,
        Some("return { trade_allowed = function(a, b) return a.nation ~= b.nation end }"),
        true,
    )
    .await;
    cross_nation(
        true,
        Some("return { trade_allowed = function() return false end }"),
        false,
    )
    .await;
}

/// ISV-075, ISV-076, ISV-030 and ISV-090: offers need an open trade, the area's `trade` and
/// no `no_trade`, and fit `trade.max_items`; a repeated place tops up its entry at the limit;
/// zero offers the unoffered rest and an empty or oversized addition is `not_allowed`; an
/// offered place is locked for other requests (`trading` while the trade is open); money
/// offers are bounded by the carried money; a decided sender gets `wrong_state`; a later
/// change clears both decisions; and a trade that cannot execute changes nothing and ends
/// `failed` naming the side and cause.
#[tokio::test]
async fn isv_075_076_offers_lock_places_clear_decisions_and_a_failed_trade_moves_nothing() {
    use MoneyPlace::{Carried, Trade};
    let _timed = Timed::start("trade_offers");
    let mut pair = Pair::start(TRADE, None, 1, false).await;
    pair.open().await;
    item(&pair.a, 1, 2, 103, 1);
    result(&mut pair.a, 1, ItemCode::NotAllowed).await;
    item(&pair.a, 2, 0, 999, 1);
    result(&mut pair.a, 2, ItemCode::Stale).await;
    item(&pair.a, 3, 0, 101, 2);
    let own = offers(&mut pair.a, TradeSide::Own, 0, Some(2)).await;
    assert_eq!(own.items[0].inst.serial, 101);
    result(&mut pair.a, 3, ItemCode::Ok).await;
    offers(&mut pair.b, TradeSide::Partner, 0, Some(2)).await;
    item(&pair.a, 4, 1, 102, 1);
    result(&mut pair.a, 4, ItemCode::NoSpace).await;
    item(&pair.a, 5, 0, 101, 4);
    result(&mut pair.a, 5, ItemCode::NotAllowed).await;
    item(&pair.a, 6, 0, 101, 0);
    offers(&mut pair.a, TradeSide::Own, 0, Some(5)).await;
    result(&mut pair.a, 6, ItemCode::Ok).await;
    offers(&mut pair.b, TradeSide::Partner, 0, Some(5)).await;
    item(&pair.a, 7, 0, 101, 0);
    result(&mut pair.a, 7, ItemCode::NotAllowed).await;
    move_item(&pair.a, 8, 101, (1, 0), (1, 4), 0);
    result(&mut pair.a, 8, ItemCode::Trading).await;
    money(&pair.a, 9, Carried, Trade, 81);
    result(&mut pair.a, 9, ItemCode::NotEnoughMoney).await;
    money(&pair.a, 10, Carried, Trade, 7);
    offers(&mut pair.a, TradeSide::Own, 7, Some(5)).await;
    result(&mut pair.a, 10, ItemCode::Ok).await;
    offers(&mut pair.b, TradeSide::Partner, 7, Some(5)).await;
    // What is already offered is not available to offer again.
    money(&pair.a, 11, Carried, Trade, 74);
    result(&mut pair.a, 11, ItemCode::NotEnoughMoney).await;

    pair.first_decision().await;
    money(&pair.a, 12, Carried, Trade, 1);
    result(&mut pair.a, 12, ItemCode::WrongState).await;
    item(&pair.a, 13, 0, 101, 0);
    result(&mut pair.a, 13, ItemCode::WrongState).await;
    money(&pair.b, 14, Carried, Trade, 1);
    offers(&mut pair.b, TradeSide::Own, 1, None).await;
    let cleared = state(&mut pair.b, TradePhase::Open, None).await;
    assert!(!cleared.decided_self && !cleared.decided_partner);
    result(&mut pair.b, 14, ItemCode::Ok).await;
    offers(&mut pair.a, TradeSide::Partner, 1, None).await;
    let cleared = state(&mut pair.a, TradePhase::Open, None).await;
    assert!(!cleared.decided_self && !cleared.decided_partner);

    // Receiver would hold 95 − 1 + 7 = 101 > money_max.
    pair.first_decision().await;
    pair.b.decide_trade().unwrap();
    let failure = pair.end(TradeReason::Failed).await;
    assert_eq!(failure.detail.unwrap().args, ["Receiver (money_limit)"]);
    assert_eq!(pair.holdings().await, [(80, 5), (95, 7)]);
    for bot in [&mut pair.a, &mut pair.b] {
        session_barrier(bot, |message| {
            matches!(message, ServerMessage::InventoryUpdate(_))
        })
        .await;
    }
    // The lock ended with the trade.
    move_item(&pair.a, 15, 101, (1, 0), (1, 4), 0);
    result(&mut pair.a, 15, ItemCode::Ok).await;
    pair.world.end().await;
}

/// ISV-030 step 4 and ISV-075: an open trade locks only the places it offers and the money it
/// offers. A server-side take from the offered place is `busy` while one from another place goes
/// ahead, and a GM money change may not leave less than the offered money.
#[tokio::test]
async fn isv_030_075_an_open_trade_locks_only_its_offered_places_and_money() {
    use MoneyPlace::{Carried, Trade};
    let _timed = Timed::start("trade_locks");
    let mut pair = Pair::start(TRADE, None, 1, false).await;
    pair.open().await;
    item(&pair.a, 1, 0, 101, 2);
    offers(&mut pair.a, TradeSide::Own, 0, Some(2)).await;
    result(&mut pair.a, 1, ItemCode::Ok).await;
    offers(&mut pair.b, TradeSide::Partner, 0, Some(2)).await;
    money(&pair.b, 2, Carried, Trade, 10);
    offers(&mut pair.b, TradeSide::Own, 10, None).await;
    result(&mut pair.b, 2, ItemCode::Ok).await;
    // All of the carried money may be offered (the sender carries 80), and not a coin more.
    offers(&mut pair.a, TradeSide::Partner, 10, None).await;
    money(&pair.a, 3, Carried, Trade, 80);
    offers(&mut pair.a, TradeSide::Own, 80, Some(2)).await;
    result(&mut pair.a, 3, ItemCode::Ok).await;
    money(&pair.a, 4, Carried, Trade, 1);
    result(&mut pair.a, 4, ItemCode::NotEnoughMoney).await;

    let server = pair.world.server();
    assert_eq!(
        server
            .take_items_for_test(WORLD, 1, pair.a_id, 101, 1, None)
            .await,
        ItemCode::Busy,
        "the offered place is locked"
    );
    assert_eq!(
        server
            .take_items_for_test(WORLD, 1, pair.a_id, 102, 1, None)
            .await,
        ItemCode::Ok,
        "a place not offered is not"
    );

    pair.b.gm_command("money 9").unwrap();
    let refused = message(&mut pair.b, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(!refused.ok, "{refused:?}");
    assert_eq!(gm(&mut pair.b, "money 10").await, "Receiver: money set to 10");
    pair.b.cancel_trade().unwrap();
    pair.end(TradeReason::Cancelled).await;
    let report = gm(&mut pair.b, "inventory").await;
    assert!(report.starts_with("Receiver inventory (money 10)"), "{report}");
    pair.world.end().await;
}

/// ISV-075: only an area with `trade` that is not `locked_out` offers: an item in a
/// `locked_out` area (whose `trade` is left at its default) is `not_allowed`.
#[tokio::test]
async fn isv_075_an_item_in_a_locked_out_area_is_not_offered() {
    let _timed = Timed::start("trade_locked_out");
    let mut pair = Pair::start_holding(TRADE, None, 1, false, |_| {
        vec![instance(1, 0, 101, 2001, 5), instance(4, 0, 104, 2001, 1)]
    })
    .await;
    pair.open().await;
    pair.a
        .offer_trade(TradeOffer {
            seq: 1,
            at: pos((4, 0)),
            serial: 104,
            count: 1,
        })
        .unwrap();
    result(&mut pair.a, 1, ItemCode::NotAllowed).await;
    item(&pair.a, 2, 0, 101, 1);
    offers(&mut pair.a, TradeSide::Own, 0, Some(1)).await;
    result(&mut pair.a, 2, ItemCode::Ok).await;
    pair.world.end().await;
}

/// ISV-011 and ISV-075: an item may not leave a place that enables a non-empty `extra` area, so
/// its whole stack (by count or by the zero sentinel) is `not_allowed`, while a part of it, which
/// leaves the place enabling, offers.
#[tokio::test]
async fn isv_011_075_an_enabling_stack_offers_only_a_part() {
    let _timed = Timed::start("trade_enabling");
    let areas = format!(
        "{AREAS}\n[[row]]\nid = 5\nkey = 'pouch'\nkind = 'extra'\nsize = 2\nenabled_by = {{area = 1, index = 1}}\n"
    );
    let items = format!("{ITEMS}\n[[row]]\nid = 2101\nname = 'items.pouch'\nstack_max = 8\ncapacity = 2\n");
    let world = transfer_world_with(TRADE, None, false, &areas, &items).await;
    let mut pair = Pair::start_on(world, 1, |_| {
        vec![instance(1, 1, 301, 2101, 3), instance(5, 0, 302, 2001, 1)]
    })
    .await;
    pair.open().await;
    for (seq, count) in [(1, 0), (2, 3)] {
        pair.a
            .offer_trade(TradeOffer {
                seq,
                at: pos((1, 1)),
                serial: 301,
                count,
            })
            .unwrap();
        result(&mut pair.a, seq, ItemCode::NotAllowed).await;
    }
    pair.a
        .offer_trade(TradeOffer {
            seq: 3,
            at: pos((1, 1)),
            serial: 301,
            count: 2,
        })
        .unwrap();
    offers(&mut pair.a, TradeSide::Own, 0, Some(2)).await;
    result(&mut pair.a, 3, ItemCode::Ok).await;
    pair.world.end().await;
}

/// ISV-018 and ISV-076: the execution rechecks each offered instance's expiry. An instance
/// still before its expiry trades; one whose expiry has passed by the time both decide fails the
/// trade `stale` and nothing moves. (The trade reads the system clock; the item-expiry clock of
/// the entry and 60 s checks is held back so both instances are still carried when offered.)
#[tokio::test]
async fn isv_018_076_an_offered_instance_past_its_expiry_fails_the_trade() {
    let _timed = Timed::start("trade_expiry");
    for (offset, reason) in [(3_600, TradeReason::Done), (-60, TradeReason::Failed)] {
        let mut pair = Pair::start_holding(TRADE, None, 1, false, |world| {
            let expires = u64::try_from(world.storage_now() + offset).unwrap();
            world.server().set_item_expiry_time_for_test(1);
            let mut stack = instance(1, 0, 101, 2001, 5);
            stack.item.expires = Some(expires);
            vec![stack]
        })
        .await;
        pair.open().await;
        item(&pair.a, 1, 0, 101, 1);
        offers(&mut pair.a, TradeSide::Own, 0, Some(1)).await;
        result(&mut pair.a, 1, ItemCode::Ok).await;
        offers(&mut pair.b, TradeSide::Partner, 0, Some(1)).await;
        pair.first_decision().await;
        pair.b.decide_trade().unwrap();
        let ended = pair.end(reason).await;
        if reason == TradeReason::Failed {
            assert_eq!(ended.detail.unwrap().args, ["Sender (stale)"], "offset {offset}");
            assert_eq!(pair.holdings().await, [(80, 5), (95, 7)]);
        } else {
            assert_eq!(pair.holdings().await, [(80, 4), (95, 7)]);
        }
        pair.world.end().await;
    }
}

/// ISV-076: with `trade.change_clears_decision` false a later offer keeps the first decision,
/// and when both have decided the trade executes: each gets `InventoryUpdate { reason: trade }`
/// and then `TradeState { none, done }`.
#[tokio::test]
async fn isv_076_trade_keeps_decisions_when_configured_and_executes_on_the_second() {
    let _timed = Timed::start("trade_keep_decision");
    let values = format!("{TRADE}\nchange_clears_decision = false");
    let mut pair = Pair::start(&values, None, 1, false).await;
    pair.open().await;
    pair.first_decision().await;
    money(&pair.b, 1, MoneyPlace::Carried, MoneyPlace::Trade, 2);
    offers(&mut pair.b, TradeSide::Own, 2, None).await;
    result(&mut pair.b, 1, ItemCode::Ok).await;
    offers(&mut pair.a, TradeSide::Partner, 2, None).await;
    pair.b.decide_trade().unwrap();
    for (bot, expected) in [(&mut pair.a, 82), (&mut pair.b, 93)] {
        let update = message(bot, |message| match message {
            ServerMessage::InventoryUpdate(update) => Some(update),
            ServerMessage::TradeState(state) if state.state == TradePhase::None => {
                panic!("the trade ended before its inventory update: {state:?}")
            }
            _ => None,
        })
        .await;
        assert_eq!(
            (update.reason, update.money),
            (InventoryReason::Trade, Some(expected))
        );
    }
    pair.end(TradeReason::Done).await;
    assert_eq!(pair.holdings().await, [(82, 5), (93, 7)]);
    pair.world.end().await;
}

/// ISV-076: the execution rechecks that each side's received items fit by the free-place
/// rule and its weight stays within capacity; either failure ends the trade `failed` with the
/// side and cause and changes nothing.
#[tokio::test]
async fn isv_076_trade_rechecks_weight_and_places_at_execution() {
    let _timed = Timed::start("trade_recheck");
    for (capacity, expected) in [(8, "too_heavy"), (100, "no_space")] {
        let values = TRADE.replace(
            "money_max = 100",
            &format!("money_max = 100\ncapacity = {capacity}"),
        );
        let mut pair = Pair::start(&values, None, 1, false).await;
        if capacity == 100 {
            // Fill every free place of the receiver with single items.
            assert_eq!(
                pair.world
                    .server()
                    .put_items_for_test(WORLD, 1, pair.b_id, 1003, 11, false)
                    .await,
                ItemCode::Ok
            );
            message(&mut pair.b, inventory_update).await;
        }
        pair.endpoints().await;
        pair.b.decide_trade().unwrap();
        let failure = pair.end(TradeReason::Failed).await.detail.unwrap();
        assert_eq!(failure.args, [format!("Receiver ({expected})")]);
        assert_eq!(pair.holdings().await, [(80, 5), (95, 7)]);
        pair.world.end().await;
    }
}

/// ISV-076, ISV-077 and ISV-121: when both have decided, both characters' changes are
/// committed in one storage write before either is told. While that write's outcome is
/// pending the places stay locked (`busy`) and the zone keeps ticking; the outcome is awaited
/// even after a participant disconnects, and the one still connected is told the result. The
/// part moved out of a stack gets a new serial (ISV-013), and the committed state is what a
/// reconnecting character loads.
#[tokio::test]
async fn isv_076_121_trade_is_committed_for_both_before_either_is_told() {
    let _timed = Timed::start("trade_commit");
    let mut pair = Pair::start(TRADE, None, 1, false).await;
    pair.endpoints().await;
    let hold = |hold| pair.world.server().test_item_transfers(WORLD, 1, pair.b_id, hold);
    assert_eq!(hold(Some(true)).await, Some((false, false)));
    pair.b.decide_trade().unwrap();
    // The decision has reached the zone when Receiver's round trip returns; nothing was told.
    zone_barrier(&mut pair.b, pair.a_entity, |message| {
        matches!(
            message,
            ServerMessage::InventoryUpdate(_)
                | ServerMessage::TradeState(TradeState {
                    state: TradePhase::None,
                    ..
                })
        )
    })
    .await;
    assert_eq!(hold(None).await, Some((true, false)), "the transfer is pending");
    // The write is already in storage, for both ends.
    assert_eq!(pair.holdings().await, [(90, 2), (85, 8)]);
    let received = pair.world.saved(pair.b_id).await;
    let split = received
        .inventory
        .iter()
        .find(|slot| slot.item.serial != 201)
        .unwrap();
    // Three arrive: one fills the receiver's stack of 7 to stack_max, two take a free place.
    assert_eq!((split.item.item, split.item.count), (2001, 2));
    assert_ne!(
        split.item.serial, 101,
        "the moved part of a stack has a new serial"
    );
    assert_eq!(received.item_revision, 1);

    // Pending: the trade and its lock on the sender's place stay until the outcome, and the
    // zone ticks.
    move_item(&pair.a, 40, 101, (1, 0), (1, 4), 0);
    result(&mut pair.a, 40, ItemCode::Trading).await;
    pair.world.tick_zone(WORLD, 1, 5).await.unwrap();
    assert_eq!(hold(None).await, Some((true, false)));

    // Receiver disconnects before the outcome is delivered: it is frozen, not removed.
    pair.b.close(DisconnectReason::Other);
    timeout(WATCHDOG, async {
        while hold(None).await != Some((true, true)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the disconnected participant was not held for the outcome");
    assert_eq!(hold(Some(false)).await, Some((true, true)));
    pair.world.tick_zone(WORLD, 1, 1).await.unwrap();
    let update = message(&mut pair.a, inventory_update).await;
    assert_eq!((update.reason, update.money), (InventoryReason::Trade, Some(90)));
    assert_eq!(update.changes[0].inst.as_ref().unwrap().count, 2);
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Done)).await;

    // Reconnecting loads the committed state.
    let world = pair.world;
    let entry = timeout(WATCHDOG, async {
        loop {
            let mut login = world.connect().unwrap();
            login.hello(hello(Role::Login)).await.unwrap().unwrap();
            if login.login("Receiver", PASSWORD).await.unwrap().is_ok()
                && let Ok(ticket) = login.select_server(WORLD).await
            {
                let mut bot = world.connect_world(WORLD).unwrap();
                bot.hello(hello(Role::World)).await.unwrap().unwrap();
                if bot.ticket(&ticket.ticket).await.is_ok()
                    && let Ok(entered) = bot.select_character(pair.b_id.0).await
                {
                    break bot.zone_ready(entered.zone).await.unwrap();
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the receiver could not enter again");
    let inventory = entry.inventory.unwrap();
    assert_eq!(inventory.money, 85);
    assert_eq!(inventory.slots.len(), 2);
    world.end().await;
}

/// ISV-121: a failed write undoes the change in memory. The stored revision of the sender is
/// moved on behind the zone's back, so the trade's write is refused: both are told `failed`
/// and hold what they held. A storage move whose write fails answers `other` and leaves both
/// ends as they were.
#[tokio::test]
async fn isv_121_a_failed_transfer_write_undoes_the_change_and_answers_other() {
    let _timed = Timed::start("transfer_rollback");
    let mut pair = Pair::start(TRADE, None, 1, false).await;
    let account = pair
        .world
        .storage()
        .get_account_by_name("Sender")
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .id;
    let owner = StorageOwner::Account(WORLD, account);
    let sender = pair.world.saved(pair.a_id).await;
    pair.world
        .storage()
        .commit_item_transfer(ItemTransfer {
            quests: Default::default(),
            characters: vec![(
                pair.a_id,
                ItemHoldings {
                    slots: sender.inventory.to_vec(),
                    money: sender.money,
                    revision: sender.item_revision,
                },
            )],
            storage: Some((
                owner,
                ItemHoldings {
                    slots: vec![],
                    money: 0,
                    revision: 0,
                },
            )),
            log: vec![],
        })
        .unwrap()
        .await
        .unwrap();
    pair.endpoints().await;
    pair.b.decide_trade().unwrap();
    pair.end(TradeReason::Failed).await;
    assert_eq!(pair.holdings().await, [(80, 5), (95, 7)]);
    // In memory too: the receiver's snapshot is what it held (the sender's is read at the end;
    // a session may ask for its snapshot once in 5 s).
    pair.b.request_inventory().unwrap();
    let snapshot = message(&mut pair.b, |message| match message {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        ServerMessage::InventoryUpdate(update) => panic!("a failed trade changed a place: {update:?}"),
        _ => None,
    })
    .await;
    assert_eq!((snapshot.money, snapshot.slots[0].inst.count), (95, 7));

    assert_eq!(
        pair.world
            .server()
            .install_storage_for_test(WORLD, 1, pair.a_id, pair.a_entity, owner, 2)
            .await,
        ItemCode::Ok
    );
    storage_open(&mut pair.a).await;
    move_item(&pair.a, 50, 101, (1, 0), (2, 0), 0);
    result(&mut pair.a, 50, ItemCode::Other).await;
    money(&pair.a, 51, MoneyPlace::Carried, MoneyPlace::Storage, 5);
    result(&mut pair.a, 51, ItemCode::Other).await;
    assert!(stored(&pair.world, owner).await.slots.is_empty());
    pair.a.request_inventory().unwrap();
    let snapshot = message(&mut pair.a, |message| match message {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    assert_eq!((snapshot.money, snapshot.slots.len()), (80, 3));
    assert_eq!(
        (snapshot.slots[0].pos.clone(), snapshot.slots[0].inst.count),
        (pos((1, 0)), 5)
    );
    pair.world.end().await;
}

/// ISV-018, ISV-121: an instance that expired while the character was away leaves at selection
/// in a write of its own, and the transfers after it still commit: the first storage transfer
/// of the session is accepted and written.
#[tokio::test]
async fn isv_018_121_transfers_commit_after_an_expiry_at_selection() {
    use MoneyPlace::{Carried, Storage as Stored};
    let _timed = Timed::start("isv_018_121_expiry_then_transfer");
    let values = "[inventory]\nmoney_max=100\n[storage]\nscope='character'\nopen_fee=0";
    let world = transfer_world(values, None, false).await;
    let now = world.storage_now();
    let mut gone = instance(1, 0, 61, 2006, 1);
    gone.item.expires = Some(u64::try_from(now - 10).unwrap());
    let account = world.account("expiring", GmLevel::Player).await;
    let id = world
        .character(
            account,
            Seed::new("Expiring", vec![gone, instance(1, 1, 62, 2006, 1)]).money(40),
        )
        .await;
    world.server().set_item_expiry_time_for_test(now);
    let npc = storage_npc(&world).await;
    let (mut bot, _, entry) = world.join("expiring", id).await;
    let serials: Vec<_> = entry
        .inventory
        .unwrap()
        .slots
        .iter()
        .map(|slot| slot.inst.serial)
        .collect();
    assert_eq!(serials, [62]);
    assert!(world.server().open_storage_for_test(WORLD, 1, id, npc));
    storage_open(&mut bot).await;
    money(&bot, 1, Carried, Stored, 5);
    storage_transfer(&mut bot, 1, 35, 5).await;
    assert_eq!(stored(&world, StorageOwner::Character(id)).await.money, 5);
    world.end().await;
}

#[path = "transfers/request_checks.rs"]
mod request_checks;

#[path = "transfers/storage_checks.rs"]
mod storage_checks;

#[path = "transfers/trade_log.rs"]
mod trade_log;
