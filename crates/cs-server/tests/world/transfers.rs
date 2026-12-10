use super::*;
use crate::network_support::{item_storage_barrier, zone_barrier};
use cs_bot::proto::{
    DisconnectReason, MoneyMove, MoneyPlace, NpcWindow, NpcWindowClose, StorageOpen, TradeOffer, TradeOffers,
    TradePhase, TradeReason, TradeSide, TradeState,
};
use cs_server::login::ExistingSession;
use cs_server::server::{CombatTestCommand, CombatTestReply};
use cs_storage::{AccountId, GmLevel, ItemHoldings, ItemTransfer, StorageOwner};
use std::path::{Path, PathBuf};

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

fn release_for_transfer(
    values: &str,
    rule: Option<&str>,
    zone_exception: bool,
) -> super::super::super::BuiltRelease {
    let mut files = BTreeMap::from([
        ("tables/inventory_areas.toml", AREAS),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", ITEMS),
        ("tables/npc_templates.toml", "[[row]]\nid = 1\nkind = 'npc'"),
        ("tables/npc_combat.toml", "[[row]]\nid = 1"),
        ("zones/synthetic.cszsrv", KEEP),
        ("profile/rules/regen.luau", super::super::super::NO_REGEN),
        ("profile/items.toml", values),
        (
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'items']",
        ),
    ]);
    if let Some(rule) = rule {
        files.insert("profile/rules/transfers.luau", rule);
    }
    build_synthetic_release(ReleaseOverrides {
        extra_files: files,
        zone_rows: zone_exception.then(|| ZONES.replacen("id = 1", "id = 1\ntrade_other_nations = true", 1)),
        ..Default::default()
    })
}

fn seed_player(
    db: &SqliteStorage,
    account: &str,
    name: &str,
    (slot, nation, money): (u8, u8, u64),
    items: Vec<InventorySlot>,
) -> CharId {
    db.create_character(&NewCharacter {
        account_id: db.get_account_by_name(account).unwrap().unwrap().id,
        world: WORLD,
        slot,
        name: name.into(),
        nation,
        race: 1,
        class: 1,
        appearance: vec![],
        state: CharacterState {
            zone: 1,
            hp: 100,
            money,
            position: [6.0, 0.0, 4.0],
            inventory: items.into(),
            ..Default::default()
        },
    })
    .unwrap()
    .id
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

async fn storage_transfer(bot: &mut Bot, seq: u16, carried: u64, stored: u64) {
    let changes = result(bot, seq, ItemCode::Ok).await;
    assert_eq!(changes.inventory[0].reason, InventoryReason::Storage);
    assert_eq!(changes.inventory[0].money, Some(carried));
    assert_eq!(changes.storage.unwrap().money, stored);
}

async fn storage_npc(server: &Server) -> EntityId {
    timeout(
        WAIT,
        server.test_combat(WORLD, 1, CombatTestCommand::SpawnedNpc(1)),
    )
    .await
    .expect("zone did not answer the storage NPC query")
    .and_then(|reply| match reply {
        CombatTestReply::NpcSpawn { id, .. } => Some(id),
        _ => None,
    })
    .expect("storage NPC did not spawn")
}

#[tokio::test]
async fn t_isv_09_storage_scope_fees_balances_resync_and_item_rules() {
    use MoneyPlace::{Carried, Storage as Stored, Trade};
    for scope in ["account", "character"] {
        let values =
            format!("[inventory]\ncapacity=1\nmoney_max=100\n[storage]\nscope='{scope}'\nopen_fee=7");
        let release = release_for_transfer(&values, None, false);
        let (_work, _, config, tls) = fixture(&release);
        let path = config.storage.path.clone();
        seed(&config, &["keeper"]);
        let db = SqliteStorage::open_default(&path).unwrap();
        let slots = vec![
            instance(1, 0, 51, 1001, 1),
            instance(1, 1, 52, 2006, 1),
            instance(1, 2, 53, 2007, 4),
            instance(1, 3, 54, 2007, 3),
        ];
        let a = seed_player(&db, "keeper", "Keeper", (0, 1, 100), slots.clone());
        let b = seed_player(&db, "keeper", "Another", (1, 1, 7), vec![]);
        let owner = if scope == "account" {
            StorageOwner::Account(WORLD, db.get_account_by_name("keeper").unwrap().unwrap().id)
        } else {
            StorageOwner::Character(a)
        };
        db.commit_item_transfer(&ItemTransfer {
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
        .unwrap();
        let server = Server::start(config).await.unwrap();
        let npc = storage_npc(&server).await;
        let (mut bot, _) = join(&server, tls, "keeper", a).await;
        money(&bot, 1, Carried, Stored, 1);
        result(&mut bot, 1, ItemCode::WrongState).await;
        assert!(server.open_storage_for_test(WORLD, 1, a, npc));
        let opening = message(&mut bot, |message| match message {
            ServerMessage::InventoryUpdate(value) => Some(value),
            _ => None,
        })
        .await;
        assert_eq!(opening.money, Some(93));
        assert_eq!(storage_open(&mut bot).await.money, 95);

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
        assert_eq!(db.load_character(a).unwrap().unwrap().state.money, 100);
        assert_eq!(db.load_item_storage(owner, 2).unwrap().money, 88);

        move_item(&bot, 8, 52, (1, 1), (2, 1), 0);
        result(&mut bot, 8, ItemCode::NotAllowed).await;
        move_item(&bot, 9, 53, (1, 2), (2, 1), 0);
        assert_eq!(
            result(&mut bot, 9, ItemCode::Ok).await.storage.unwrap().slots[0]
                .inst
                .serial,
            53
        );
        move_item(&bot, 10, 54, (1, 3), (2, 1), 1);
        result(&mut bot, 10, ItemCode::NotAllowed).await;
        move_item(&bot, 11, 54, (1, 3), (2, 1), 0);
        assert_eq!(result(&mut bot, 11, ItemCode::TooHeavy).await.storage, None);
        // Move the heavy item out, then the no-merge pair can swap as whole stacks.
        move_item(&bot, 12, 51, (1, 0), (2, 0), 0);
        result(&mut bot, 12, ItemCode::Ok).await;
        move_item(&bot, 13, 54, (1, 3), (2, 1), 0);
        let swap = result(&mut bot, 13, ItemCode::Ok).await;
        assert_eq!(swap.storage.unwrap().slots[1].inst.serial, 54);
        move_item(&bot, 14, 51, (2, 0), (1, 0), 0);
        result(&mut bot, 14, ItemCode::TooHeavy).await;

        bot.request_inventory().unwrap();
        let carried = message(&mut bot, |message| match message {
            ServerMessage::Inventory(value) => Some(value),
            _ => None,
        })
        .await;
        let stored = storage_open(&mut bot).await;
        assert_eq!((carried.money, stored.money, stored.slots.len()), (100, 88, 2));
        bot.send(ClientMessage::NpcWindowClose(NpcWindowClose {
            npc: npc + 1,
            window: NpcWindow::Storage,
            code: None,
            detail: None,
        }))
        .unwrap();
        money(&bot, 15, Carried, Stored, 1);
        storage_transfer(&mut bot, 15, 99, 89).await;
        bot.send(ClientMessage::NpcWindowClose(NpcWindowClose {
            npc,
            window: NpcWindow::Storage,
            code: None,
            detail: None,
        }))
        .unwrap();
        money(&bot, 16, Carried, Stored, 1);
        result(&mut bot, 16, ItemCode::WrongState).await;
        assert!(matches!(
            timeout(WAIT, bot.return_to_character_select())
                .await
                .unwrap()
                .unwrap(),
            LeaveAnswer::CharacterList(_)
        ));
        let start = timeout(WAIT, bot.select_character(b.0)).await.unwrap().unwrap();
        timeout(WAIT, bot.zone_ready(start.zone)).await.unwrap().unwrap();
        assert!(server.open_storage_for_test(WORLD, 1, b, npc));
        let balance = message(&mut bot, |message| match message {
            ServerMessage::InventoryUpdate(value) => value.money,
            _ => None,
        })
        .await;
        assert_eq!(balance, 0);
        let opened = storage_open(&mut bot).await;
        let shared = scope == "account";
        assert_eq!(
            (opened.money, opened.slots.len()),
            if shared { (89, 2) } else { (0, 0) }
        );
        bot.send(ClientMessage::NpcWindowClose(NpcWindowClose {
            npc,
            window: NpcWindow::Storage,
            code: None,
            detail: None,
        }))
        .unwrap();
        // The close comes over the network while the next open is queued directly on the zone.
        zone_barrier(&mut bot, npc, |_| false).await;
        assert!(server.open_storage_for_test(WORLD, 1, b, npc));
        storage_close(&mut bot, ItemCode::NotEnoughMoney).await;
        item_storage_barrier(&server).await;
        let sql = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(
            sql.query_row(
                "SELECT count(*) FROM item_log WHERE kind='fee' AND money=7",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
        server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_isv_09_storage_rule_detail_and_range() {
    let rule = "return { storage_open = function(c) return { code='not_allowed', fee=1, detail={text='items.code.not_allowed', args={}} } end }";
    let release = release_for_transfer("[storage]\nopen_fee=7", Some(rule), false);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["visitor"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let character = seed_player(&db, "visitor", "Visitor", (0, 1, 20), vec![]);
    let server = Server::start(config).await.unwrap();
    let npc = storage_npc(&server).await;
    let (mut bot, _) = join(&server, tls, "visitor", character).await;
    assert!(server.open_storage_for_test(WORLD, 1, character, npc));
    let refused = storage_close(&mut bot, ItemCode::NotAllowed).await;
    assert_eq!(refused.detail.unwrap().text, "items.code.not_allowed");
    assert!(server.open_storage_for_test(WORLD, 1, character, npc + 100));
    storage_close(&mut bot, ItemCode::TooFar).await;
    assert_eq!(db.load_character(character).unwrap().unwrap().state.money, 20);
    server.shutdown().await.unwrap();
}

struct Pair {
    server: Server,
    _work: tempfile::TempDir,
    path: PathBuf,
    tls: BotTls,
    a: Bot,
    a_entity: EntityId,
    a_id: CharId,
    b: Bot,
    b_account: AccountId,
    b_entity: EntityId,
    b_id: CharId,
}

impl Pair {
    async fn start(values: &str, rule: Option<&str>, nation: u8, manual: bool, zone_exception: bool) -> Self {
        let release = release_for_transfer(values, rule, zone_exception);
        let (work, _, mut config, tls) = fixture(&release);
        config.manual_zone_ticks_for_test = manual;
        config.storage.busy_timeout = WAIT;
        config.limits.rate_gm_burst = 32;
        config.limits.rate_items_burst = 64;
        let path = config.storage.path.clone();
        seed(&config, &["sender", "receiver"]);
        let db = SqliteStorage::open_default(&path).unwrap();
        let b_account = db.get_account_by_name("receiver").unwrap().unwrap().id;
        db.set_gm_level(b_account, GmLevel::GameMaster).unwrap();
        let a_id = seed_player(
            &db,
            "sender",
            "Sender",
            (0, 1, 80),
            vec![
                instance(1, 0, 101, 2001, 5),
                instance(1, 1, 102, 2002, 1),
                instance(1, 2, 103, 2007, 2),
            ],
        );
        let b_id = seed_player(
            &db,
            "receiver",
            "Receiver",
            (0, nation, 95),
            vec![instance(1, 0, 201, 2001, 7)],
        );
        drop(db);
        let server = Server::start(config).await.unwrap();
        let (a, a_entity) = join(&server, tls.clone(), "sender", a_id).await;
        let (b, b_entity) = join(&server, tls.clone(), "receiver", b_id).await;
        Self {
            server,
            _work: work,
            path,
            tls,
            a,
            a_entity,
            a_id,
            b,
            b_account,
            b_entity,
            b_id,
        }
    }

    async fn invitation(&mut self) {
        self.a.ask_trade(self.b_entity).unwrap();
        let waiting = state(&mut self.a, TradePhase::Waiting, None).await;
        assert_eq!(waiting.partner.unwrap().id, self.b_entity);
        // specs/32: the target's asked state comes before `TradeAsked` (IWN-082 attaches the invitation to it).
        // Reading the state first pins the order: had `TradeAsked` come first, `state` would skip it and the
        // wait below would time out.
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
        self.accept().await;
    }

    async fn accept(&mut self) {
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

    async fn receiver_session(&self) -> ExistingSession {
        timeout(WAIT, self.server.sessions().unwrap().claim(self.b_account))
            .await
            .expect("could not inspect the receiver's session")
            .expect_err("receiver should have an active session")
    }
}

async fn state(bot: &mut Bot, phase: TradePhase, reason: Option<TradeReason>) -> TradeState {
    message(bot, |message| match message {
        ServerMessage::TradeState(value) => {
            assert_eq!((value.state, value.reason), (phase, reason));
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

async fn advance(server: &Server, ticks: u64) {
    assert!(
        timeout(
            WAIT,
            server.test_combat(WORLD, 1, CombatTestCommand::AdvanceTicks(ticks))
        )
        .await
        .expect("zone did not advance its manual clock")
        .is_some()
    );
}

async fn gm(bot: &mut Bot, line: &str) {
    bot.gm_command(line).unwrap();
    let result = message(bot, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(result.ok, "{result:?}");
}

#[tokio::test]
async fn t_isv_10_trade_invitations_refusals_and_departures() {
    let values = TRADE.replace("ask_interval = 0.0", "ask_interval = 1.0");
    let mut pair = Pair::start(&values, None, 1, true, false).await;
    pair.a.ask_trade(pair.a_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::NotAllowed)).await;
    pair.a.answer_trade(true).unwrap();
    pair.a.decide_trade().unwrap();
    pair.a.cancel_trade().unwrap();
    item(&pair.a, 1, 0, 101, 1);
    result(&mut pair.a, 1, ItemCode::WrongState).await;

    pair.invitation().await;
    pair.a.answer_trade(true).unwrap();
    pair.b.ask_trade(pair.a_entity).unwrap();
    state(&mut pair.b, TradePhase::Asked, None).await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::Waiting, None).await;
    pair.b.answer_trade(false).unwrap();
    pair.end(TradeReason::Declined).await;

    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Busy)).await;
    advance(&pair.server, 21).await;
    pair.invitation().await;
    advance(&pair.server, 101).await;
    pair.end(TradeReason::Cancelled).await;
    pair.invitation().await;
    pair.b.cancel_trade().unwrap();
    pair.end(TradeReason::Cancelled).await;
    advance(&pair.server, 21).await;
    pair.invitation().await;
    pair.a.cancel_trade().unwrap();
    pair.end(TradeReason::Cancelled).await;

    advance(&pair.server, 21).await;
    gm(&mut pair.b, "goto 1 25 4").await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::TooFar)).await;
    gm(&mut pair.b, "goto 1 6 4").await;
    let npc = storage_npc(&pair.server).await;
    assert!(pair.server.open_storage_for_test(WORLD, 1, pair.b_id, npc));
    storage_open(&mut pair.b).await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Busy)).await;
    pair.b
        .send(ClientMessage::NpcWindowClose(NpcWindowClose {
            npc,
            window: NpcWindow::Storage,
            code: None,
            detail: None,
        }))
        .unwrap();
    money(&pair.b, 2, MoneyPlace::Storage, MoneyPlace::Carried, 1);
    result(&mut pair.b, 2, ItemCode::WrongState).await;
    pair.open().await;
    assert!(pair.server.open_storage_for_test(WORLD, 1, pair.b_id, npc));
    storage_close(&mut pair.b, ItemCode::Trading).await;
    gm(&mut pair.b, "goto 1 14 4").await;
    advance(&pair.server, 1).await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::Open, None).await;
    gm(&mut pair.b, "goto 1 25 4").await;
    advance(&pair.server, 1).await;
    pair.end(TradeReason::Left).await;

    gm(&mut pair.b, "goto 1 6 4").await;
    advance(&pair.server, 21).await;
    pair.open().await;
    pair.b.cancel_trade().unwrap();
    pair.end(TradeReason::Cancelled).await;
    advance(&pair.server, 21).await;
    pair.open().await;
    gm(&mut pair.b, "zone 2").await;
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Left)).await;
    let warp = message(&mut pair.b, |message| match message {
        ServerMessage::ZoneChange(value) => Some(value),
        _ => None,
    })
    .await;
    timeout(WAIT, pair.b.zone_ready(warp.zone))
        .await
        .unwrap()
        .unwrap();
    advance(&pair.server, 21).await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::TooFar)).await;
    gm(&mut pair.b, "goto 1 6 4").await;
    let warp = message(&mut pair.b, |message| match message {
        ServerMessage::ZoneChange(value) => Some(value),
        _ => None,
    })
    .await;
    timeout(WAIT, pair.b.zone_ready(warp.zone))
        .await
        .unwrap()
        .unwrap();
    pair.open().await;
    // A real logout reaches world departure, including the character-save path.
    let session = pair.receiver_session().await;
    assert!(matches!(
        timeout(WAIT, pair.b.logout()).await.unwrap().unwrap(),
        LeaveAnswer::Disconnected(DisconnectReason::Other)
    ));
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Left)).await;
    timeout(WAIT, session.wait_finished()).await.unwrap();
    let (bot, entity) = join(&pair.server, pair.tls.clone(), "receiver", pair.b_id).await;
    pair.b = bot;
    pair.b_entity = entity;
    advance(&pair.server, 21).await;
    pair.open().await;
    pair.server
        .test_combat(WORLD, 1, CombatTestCommand::Kill(pair.b_entity))
        .await
        .unwrap();
    pair.end(TradeReason::Left).await;
    advance(&pair.server, 21).await;
    pair.a.ask_trade(pair.b_entity).unwrap();
    state(&mut pair.a, TradePhase::None, Some(TradeReason::NotAllowed)).await;
    pair.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_10_trade_cross_nation_and_rule_override() {
    let values = format!("{TRADE}\ncross_nation = false");
    for (zone_exception, rule, allowed) in [
        (false, None, false),
        (true, None, true),
        (
            false,
            Some("return { trade_allowed = function(a, b) return a.nation ~= b.nation end }"),
            true,
        ),
        (
            true,
            Some("return { trade_allowed = function() return false end }"),
            false,
        ),
    ] {
        let mut pair = Pair::start(&values, rule, 2, true, zone_exception).await;
        if allowed {
            pair.open().await;
            pair.b.cancel_trade().unwrap();
            pair.end(TradeReason::Cancelled).await;
        } else {
            pair.a.ask_trade(pair.b_entity).unwrap();
            state(&mut pair.a, TradePhase::None, Some(TradeReason::NotAllowed)).await;
        }
        pair.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_isv_10_trade_offers_locks_decisions_and_failed_money_recheck() {
    use MoneyPlace::{Carried, Trade};
    let mut pair = Pair::start(TRADE, None, 1, false, false).await;
    pair.open().await;
    item(&pair.a, 1, 2, 103, 1);
    result(&mut pair.a, 1, ItemCode::NotAllowed).await;
    item(&pair.a, 2, 0, 999, 1);
    result(&mut pair.a, 2, ItemCode::Stale).await;
    item(&pair.a, 3, 0, 101, 2);
    offers(&mut pair.a, TradeSide::Own, 0, Some(2)).await;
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

    pair.first_decision().await;
    money(&pair.a, 11, Carried, Trade, 1);
    result(&mut pair.a, 11, ItemCode::WrongState).await;
    money(&pair.b, 12, Carried, Trade, 1);
    offers(&mut pair.b, TradeSide::Own, 1, None).await;
    let cleared = state(&mut pair.b, TradePhase::Open, None).await;
    assert!(!cleared.decided_self && !cleared.decided_partner);
    result(&mut pair.b, 12, ItemCode::Ok).await;
    offers(&mut pair.a, TradeSide::Partner, 1, None).await;
    let cleared = state(&mut pair.a, TradePhase::Open, None).await;
    assert!(!cleared.decided_self && !cleared.decided_partner);
    pair.first_decision().await;
    pair.b.decide_trade().unwrap();
    let failure = pair.end(TradeReason::Failed).await;
    assert_eq!(failure.detail.unwrap().args, ["Receiver (money_limit)"]);
    let db = SqliteStorage::open_default(&pair.path).unwrap();
    assert_holdings(&db, (pair.a_id, pair.b_id), (80, 95), (5, 7));
    move_item(&pair.a, 13, 101, (1, 0), (1, 4), 0);
    result(&mut pair.a, 13, ItemCode::Ok).await;
    pair.server.shutdown().await.unwrap();
}

fn assert_holdings(
    db: &SqliteStorage,
    (a_id, b_id): (CharId, CharId),
    (a_money, b_money): (u64, u64),
    (a_count, b_count): (u32, u32),
) {
    for (id, money, (serial, count)) in [(a_id, a_money, (101, a_count)), (b_id, b_money, (201, b_count))] {
        let saved = db.load_character(id).unwrap().unwrap().state;
        assert_eq!(saved.money, money);
        assert_eq!(
            saved
                .inventory
                .iter()
                .find(|slot| slot.item.serial == serial)
                .unwrap()
                .item
                .count,
            count
        );
    }
}

async fn endpoints(db: &SqliteStorage, pair: &mut Pair) {
    use MoneyPlace::{Carried, Trade};
    pair.open().await;
    item(&pair.a, 20, 0, 101, 3);
    offers(&mut pair.a, TradeSide::Own, 0, Some(3)).await;
    result(&mut pair.a, 20, ItemCode::Ok).await;
    offers(&mut pair.b, TradeSide::Partner, 0, Some(3)).await;
    money(&pair.b, 21, Carried, Trade, 10);
    offers(&mut pair.b, TradeSide::Own, 10, None).await;
    result(&mut pair.b, 21, ItemCode::Ok).await;
    offers(&mut pair.a, TradeSide::Partner, 10, None).await;
    assert_holdings(db, (pair.a_id, pair.b_id), (80, 95), (5, 7));
    pair.first_decision().await;
}

fn audit(path: &Path) -> Vec<(String, i64, i64, i64)> {
    let sql = rusqlite::Connection::open(path).unwrap();
    let mut query = sql.prepare("SELECT kind, money, from_character, to_character FROM item_log WHERE kind IN ('trade_out', 'trade_in') ORDER BY id").unwrap();
    query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

async fn wait_transfer(server: &Server, id: CharId, frozen: bool) {
    timeout(WAIT, async {
        loop {
            if server.test_item_transfers(WORLD, 1, id, None).await == Some((true, frozen)) {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn t_isv_10_t_isv_13_trade_rolls_back_then_commits_while_zone_keeps_ticking() {
    let mut pair = Pair::start(TRADE, None, 1, false, false).await;
    let db = SqliteStorage::open_default(&pair.path).unwrap();
    let sql = rusqlite::Connection::open(&pair.path).unwrap();
    sql.execute_batch("CREATE TRIGGER fail_trade_audit BEFORE INSERT ON item_log WHEN new.kind='trade_in' BEGIN SELECT RAISE(ABORT,'test trade rollback'); END;").unwrap();
    endpoints(&db, &mut pair).await;
    pair.b.decide_trade().unwrap();
    pair.end(TradeReason::Failed).await;
    assert_holdings(&db, (pair.a_id, pair.b_id), (80, 95), (5, 7));
    assert!(audit(&pair.path).is_empty());

    sql.execute_batch("DROP TRIGGER fail_trade_audit").unwrap();
    endpoints(&db, &mut pair).await;
    sql.execute_batch("BEGIN IMMEDIATE").unwrap();
    pair.b.decide_trade().unwrap();
    wait_transfer(&pair.server, pair.b_id, false).await;
    crate::zone_network::wait_for_ticks(&pair.server, 1, 5).await;
    assert_holdings(&db, (pair.a_id, pair.b_id), (80, 95), (5, 7));

    pair.b.close(DisconnectReason::Other);
    wait_transfer(&pair.server, pair.b_id, true).await;
    sql.execute_batch("COMMIT").unwrap();
    let update = message(&mut pair.a, |message| match message {
        ServerMessage::InventoryUpdate(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!((update.reason, update.money), (InventoryReason::Trade, Some(90)));
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Done)).await;
    assert_holdings(&db, (pair.a_id, pair.b_id), (90, 85), (2, 8));
    let saved = db.load_character(pair.b_id).unwrap().unwrap().state;
    let split = saved
        .inventory
        .iter()
        .find(|slot| slot.item.serial != 201)
        .unwrap();
    assert_eq!((split.item.item, split.item.count), (2001, 2));
    assert_ne!(split.item.serial, 101);
    assert_eq!(
        audit(&pair.path),
        [
            ("trade_out".into(), 0, pair.a_id.0 as i64, pair.b_id.0 as i64),
            ("trade_in".into(), 0, pair.a_id.0 as i64, pair.b_id.0 as i64),
            ("trade_out".into(), 10, pair.b_id.0 as i64, pair.a_id.0 as i64),
            ("trade_in".into(), 10, pair.b_id.0 as i64, pair.a_id.0 as i64),
        ]
    );
    pair.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_10_trade_disconnect_before_commit_and_crash_after_commit() {
    let mut pair = Pair::start(TRADE, None, 1, false, false).await;
    let db = SqliteStorage::open_default(&pair.path).unwrap();
    endpoints(&db, &mut pair).await;
    let session = pair.receiver_session().await;
    pair.b.close(DisconnectReason::Other);
    state(&mut pair.a, TradePhase::None, Some(TradeReason::Left)).await;
    timeout(WAIT, session.wait_finished()).await.unwrap();
    let (bot, entity) = join(&pair.server, pair.tls.clone(), "receiver", pair.b_id).await;
    pair.b = bot;
    pair.b_entity = entity;
    assert_holdings(&db, (pair.a_id, pair.b_id), (80, 95), (5, 7));
    assert!(audit(&pair.path).is_empty());
    endpoints(&db, &mut pair).await;
    assert_eq!(
        pair.server
            .test_item_transfers(WORLD, 1, pair.b_id, Some(true))
            .await,
        Some((false, false))
    );
    pair.b.decide_trade().unwrap();
    wait_transfer(&pair.server, pair.b_id, false).await;
    timeout(WAIT, async {
        loop {
            if db.load_character(pair.b_id).unwrap().unwrap().state.item_revision == 1 {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(pair.server.panic_zone(WORLD, 1).await);
    let ids = (pair.a_id, pair.b_id);
    pair.server.shutdown().await.unwrap();

    assert_holdings(&db, ids, (90, 85), (2, 8));
    // ISV-110 (Q-1700): the committed trade's two transfers, each a `trade_out` and a `trade_in`.
    let kinds: Vec<String> = audit(&pair.path).into_iter().map(|row| row.0).collect();
    assert_eq!(kinds, ["trade_out", "trade_in", "trade_out", "trade_in"]);
}

#[tokio::test]
async fn t_isv_10_trade_rechecks_capacity_and_places_before_commit() {
    for (capacity, expected) in [(8, "too_heavy"), (100, "no_space")] {
        let values = TRADE.replace(
            "money_max = 100",
            &format!("money_max = 100\ncapacity = {capacity}"),
        );
        let mut pair = Pair::start(&values, None, 1, false, false).await;
        if capacity == 100 {
            assert_eq!(
                pair.server
                    .put_items_for_test(WORLD, 1, pair.b_id, 1003, 11, false)
                    .await,
                ItemCode::Ok
            );
            let _ = message(&mut pair.b, |message| match message {
                ServerMessage::InventoryUpdate(value) => Some(value),
                _ => None,
            })
            .await;
        }
        let db = SqliteStorage::open_default(&pair.path).unwrap();
        endpoints(&db, &mut pair).await;
        pair.b.decide_trade().unwrap();
        let failure = pair.end(TradeReason::Failed).await.detail.unwrap();
        assert_eq!(failure.args, [format!("Receiver ({expected})")]);
        assert_holdings(&db, (pair.a_id, pair.b_id), (80, 95), (5, 7));
        assert!(audit(&pair.path).is_empty());
        pair.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_isv_10_trade_keeps_decisions_when_configured() {
    let values = format!("{TRADE}\nchange_clears_decision = false");
    let mut pair = Pair::start(&values, None, 1, false, false).await;
    pair.open().await;
    pair.first_decision().await;
    money(&pair.b, 1, MoneyPlace::Carried, MoneyPlace::Trade, 2);
    offers(&mut pair.b, TradeSide::Own, 2, None).await;
    result(&mut pair.b, 1, ItemCode::Ok).await;
    offers(&mut pair.a, TradeSide::Partner, 2, None).await;
    pair.b.decide_trade().unwrap();
    pair.end(TradeReason::Done).await;
    let db = SqliteStorage::open_default(&pair.path).unwrap();
    assert_holdings(&db, (pair.a_id, pair.b_id), (82, 93), (5, 7));
    pair.server.shutdown().await.unwrap();
}
