//! Wire acceptance for T-BLS-01 through T-BLS-05.
use super::*;
use crate::network_support::{receive_matching, session_barrier, with_paused_time};
use cs_bot::proto::{
    MoneyMove, MoneyPlace, NpcWindow, NpcWindowClose, SaleBoardList, SaleBoardQuery, SaleBoardRegister,
    SaleBoardRemove, SaleBoardTrade, SaleKind, TradeOffer, TradePhase, TradeReason,
};
use cs_storage::GmLevel;

const SELL: SaleKind = SaleKind::Sell;
const BUY: SaleKind = SaleKind::Buy;
const NPC: &str =
    "format=1\nstart={position=[6.0,0.0,4.0],heading=0.0}\n[[spawn]]\ntemplate=1\nposition=[6.0,0.0,5.0]";
const ANYWHERE: &str = "enabled=true\nanywhere=true";

struct Realm {
    _work: tempfile::TempDir,
    _release: super::super::super::BuiltRelease,
    config: cs_server::config::ServerConfig,
    tls: BotTls,
    server: Server,
    ids: BTreeMap<&'static str, CharId>,
}

impl Realm {
    async fn start(settings: &str) -> Self {
        Self::start_with(settings, None, |_| {}).await
    }

    async fn start_with(
        settings: &str,
        delay: Option<cs_storage::WriteDelayHandle>,
        adjust: impl FnOnce(&mut cs_server::config::ServerConfig),
    ) -> Self {
        // BLS-050 (Q-1532): the server-marked keys live in profile/world/boards.toml.
        let (world, shared): (Vec<_>, Vec<_>) = settings.lines().partition(|line| {
            ["anywhere", "posts", "per_character", "lifetime", "sweep"]
                .iter()
                .any(|key| line.split('=').next() == Some(key))
        });
        let shared = format!("[sale_board]\n{}", shared.join("\n"));
        let world = format!("[sale_board]\n{}", world.join("\n"));
        let release = build_synthetic_release(ReleaseOverrides {
            extra_files: BTreeMap::from([
                (
                    "profile/profile.toml",
                    "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','items','boards']",
                ),
                ("profile/boards.toml", shared.as_str()),
                ("profile/world/boards.toml", world.as_str()),
                ("profile/items.toml", "[trade]\nask_interval=0.0"),
                ("profile/rules/regen.luau", super::super::super::NO_REGEN),
                (
                    "profile/rules/sale_board.luau",
                    "return { sale_board_allowed = function(c, request) return c.name ~= 'Limited' or request == 'query' end }",
                ),
                ("tables/inventory_areas.toml", AREAS),
                ("tables/equipment_slots.toml", SLOTS),
                ("tables/items.toml", ITEMS),
                ("tables/npc_templates.toml", "[[row]]\nid=1\nkind='npc'"),
                ("tables/npc_combat.toml", "[[row]]\nid=1\nmenu=1"),
                (
                    "tables/npc_menus.toml",
                    "[[row]]\nid=1\nchoices=[{control='sell',action='sale_board',arg=1},{control='buy',action='sale_board',arg=0}]",
                ),
                ("zones/synthetic.cszsrv", NPC),
                ("zones/synthetic-second.cszsrv", NPC),
            ]),
            ..Default::default()
        });
        let (work, _, mut config, tls) = fixture(&release);
        config.limits.rate_items_burst = 100;
        config.limits.rate_gm_burst = 20;
        adjust(&mut config);
        let players = [
            ("Owner", 1, 100, GmLevel::Player),
            ("Buyer", 2, 50, GmLevel::Player),
            ("Broke", 1, 0, GmLevel::Player),
            ("Helper", 1, 50, GmLevel::Helper),
            ("Master", 1, 50, GmLevel::GameMaster),
            ("Limited", 1, 50, GmLevel::Player),
        ];
        seed(&config, &players.map(|(name, ..)| name));
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let ids = players
            .into_iter()
            .map(|(name, zone, money, gm)| {
                let items = if name == "Owner" {
                    vec![instance(1, 0, 351, 2001, 3)]
                } else {
                    vec![]
                };
                let id = seed_items(&db, name, name, 100, items);
                let mut character = db.load_character(id).unwrap().unwrap();
                character.state.zone = zone;
                character.state.money = money;
                db.save_character_state(id, &character.state).unwrap();
                db.set_gm_level(character.account_id.unwrap(), gm).unwrap();
                (name, id)
            })
            .collect();
        drop(db);
        #[cfg(feature = "test-hooks")]
        let server = match delay {
            Some(delay) => Server::start_with_write_delay(config.clone(), delay)
                .await
                .unwrap(),
            None => Server::start(config.clone()).await.unwrap(),
        };
        #[cfg(not(feature = "test-hooks"))]
        let server = {
            assert!(delay.is_none());
            Server::start(config.clone()).await.unwrap()
        };
        Self {
            _work: work,
            _release: release,
            config,
            tls,
            server,
            ids,
        }
    }

    async fn join(&self, name: &str) -> (Bot, EntityId, EntityId) {
        timeout(WAIT, async {
            let mut bot = world_session(&self.server, self.tls.clone(), name).await;
            let start = bot.select_character(self.ids[name].0).await.unwrap();
            let entry = bot.zone_ready(start.zone).await.unwrap();
            let npc = entry.npcs().next().unwrap().id;
            (bot, start.entity, npc)
        })
        .await
        .unwrap()
    }

    fn balance(&self, name: &str) -> u64 {
        SqliteStorage::open_default(&self.config.storage.path)
            .unwrap()
            .load_character(self.ids[name])
            .unwrap()
            .unwrap()
            .state
            .money
    }

    fn fees(&self) -> Vec<(i64, String, i64)> {
        let db = rusqlite::Connection::open(&self.config.storage.path).unwrap();
        let mut query = db
            .prepare("SELECT from_character, to_context, money FROM item_log WHERE kind='fee' ORDER BY rowid")
            .unwrap();
        query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }
}

async fn list(bot: &mut Bot) -> SaleBoardList {
    message(bot, |message| match message {
        ServerMessage::SaleBoardList(value) => Some(value),
        ServerMessage::ItemResult(value) => unreachable!("result before board list: {value:?}"),
        _ => None,
    })
    .await
}

async fn fee(bot: &mut Bot, balance: u64) {
    let packet = receive_matching(bot, "board fee", |packet| {
        matches!(
            packet,
            ServerMessage::InventoryUpdate(_)
                | ServerMessage::SaleBoardList(_)
                | ServerMessage::TradeState(_)
                | ServerMessage::ItemResult(_)
        )
    })
    .await;
    let ServerMessage::InventoryUpdate(update) = packet else {
        unreachable!("fee update ordered after {packet:?}")
    };
    assert_eq!(
        (update.reason, update.money),
        (InventoryReason::Fee, Some(balance))
    );
}

async fn refused(bot: &mut Bot, seq: u16, code: ItemCode) {
    let packet = receive_matching(bot, "board refusal", |packet| {
        matches!(
            packet,
            ServerMessage::InventoryUpdate(_)
                | ServerMessage::SaleBoardList(_)
                | ServerMessage::TradeState(_)
                | ServerMessage::ItemResult(_)
        )
    })
    .await;
    let ServerMessage::ItemResult(value) = packet else {
        unreachable!("refusal sent {packet:?}")
    };
    assert_eq!((value.seq, value.code), (seq, code));
}

fn query(bot: &Bot, seq: u16, kind: SaleKind, page: u16, open: bool) {
    bot.sale_board_query(SaleBoardQuery {
        seq,
        kind,
        page,
        open,
    })
    .unwrap();
}

async fn page(bot: &mut Bot, seq: u16, kind: SaleKind, requested: u16, open: bool) -> SaleBoardList {
    query(bot, seq, kind, requested, open);
    let page = list(bot).await;
    result(bot, seq, ItemCode::Ok).await;
    assert_eq!((page.kind, page.open), (kind, open));
    page
}

fn register(bot: &Bot, seq: u16, kind: SaleKind, price: u64, title: &str) {
    bot.sale_board_register(SaleBoardRegister {
        seq,
        kind,
        title: title.into(),
        memo: "é".repeat(25),
        price,
    })
    .unwrap();
}

async fn posted(bot: &mut Bot, seq: u16, kind: SaleKind, balance: u64) -> SaleBoardList {
    fee(bot, balance).await;
    let page = list(bot).await;
    assert_eq!(page.kind, kind);
    assert!(!page.open);
    result(bot, seq, ItemCode::Ok).await;
    page
}

fn remove(bot: &Bot, seq: u16, kind: SaleKind, post: u32) {
    bot.sale_board_remove(SaleBoardRemove { seq, kind, post })
        .unwrap();
}

fn trade(bot: &Bot, seq: u16, kind: SaleKind, post: u32, fee: u64) {
    bot.sale_board_trade(SaleBoardTrade { seq, kind, post, fee })
        .unwrap();
}

async fn menu(bot: &mut Bot, npc: EntityId, choice: u8) {
    bot.interact(npc).unwrap();
    receive_matching(bot, "NPC menu", |packet| {
        matches!(packet,
            ServerMessage::NpcMenu(value) if value.npc == npc && value.menu == 1
        )
    })
    .await;
    bot.npc_menu_choice(npc, 1, choice).unwrap();
}

#[tokio::test]
async fn t_bls_01_enabled_session_pages_and_departure() {
    let disabled = Realm::start("enabled=false\nanywhere=true").await;
    let (mut player, _, npc) = disabled.join("Owner").await;
    query(&player, 1, SELL, 0, true);
    refused(&mut player, 1, ItemCode::Unavailable).await;
    register(&player, 2, SELL, 0, "");
    refused(&mut player, 2, ItemCode::Unavailable).await;
    remove(&player, 3, SELL, 1);
    refused(&mut player, 3, ItemCode::Unavailable).await;
    trade(&player, 4, SELL, 1, 0);
    refused(&mut player, 4, ItemCode::Unavailable).await;
    menu(&mut player, npc, 0).await;
    receive_matching(&mut player, "refused disabled menu choice", |packet| {
        matches!(packet,
            ServerMessage::NpcWindowClose(value) if value.window == NpcWindow::Menu
        )
    })
    .await;
    disabled.server.shutdown().await.unwrap();

    let realm = Realm::start("enabled=true").await;
    let (mut owner, _, npc) = realm.join("Owner").await;
    query(&owner, 1, SELL, 0, true);
    refused(&mut owner, 1, ItemCode::NotAllowed).await;
    menu(&mut owner, npc, 0).await;
    let opened = list(&mut owner).await;
    assert_eq!(
        (opened.kind, opened.open, opened.page, opened.npc),
        (SELL, true, 0, Some(npc))
    );
    session_barrier(&mut owner, |packet| {
        matches!(packet, ServerMessage::ItemResult(_))
    })
    .await;
    for count in 1..=45 {
        register(&owner, count + 1, SELL, 0, "");
        let page = posted(&mut owner, count + 1, SELL, 100).await;
        assert_eq!(
            (page.total, page.page, page.npc),
            (count, (count - 1) / 20, Some(npc))
        );
    }
    for (seq, requested, expected, length) in [(47, 0, 0, 20), (48, 1, 1, 20), (49, 7, 2, 5)] {
        let page = page(&mut owner, seq, SELL, requested, false).await;
        assert_eq!(
            (page.pages, page.page, page.total, page.posts.len()),
            (3, expected, 45, length)
        );
        assert_eq!(page.posts.first().unwrap().post, u32::from(expected) * 20 + 1);
    }
    let other = page(&mut owner, 50, BUY, 7, true).await;
    assert_eq!((other.page, other.pages, other.total), (0, 1, 0));
    owner
        .send(cs_bot::proto::ClientMessage::NpcWindowClose(NpcWindowClose {
            npc,
            window: NpcWindow::SaleBoard,
            code: None,
            detail: None,
        }))
        .unwrap();
    query(&owner, 51, SELL, 0, false);
    refused(&mut owner, 51, ItemCode::NotAllowed).await;
    menu(&mut owner, npc, 1).await;
    assert_eq!(list(&mut owner).await.kind, BUY);

    let (mut buyer, _, buyer_npc) = realm.join("Buyer").await;
    menu(&mut buyer, buyer_npc, 0).await;
    assert_eq!(list(&mut buyer).await.total, 45);
    owner.logout().await.unwrap();
    assert_eq!(page(&mut buyer, 1, SELL, 0, false).await.total, 0);
    realm.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_bls_02_register_refusal_order_and_fees() {
    let realm = Realm::start(&format!(
        "{ANYWHERE}\nposts=2\nper_character=1\nprice_max=50\nfees.buy=3\nfees.sell=7"
    ))
    .await;
    let (mut owner, _, _) = realm.join("Owner").await;
    let (mut buyer, _, _) = realm.join("Buyer").await;
    let (mut broke, _, _) = realm.join("Broke").await;
    let (mut limited, _, _) = realm.join("Limited").await;
    register(&limited, 1, BUY, 0, "");
    refused(&mut limited, 1, ItemCode::NotAllowed).await;
    register(&broke, 1, SELL, 0, "");
    refused(&mut broke, 1, ItemCode::NotEnoughMoney).await;
    let title = format!("{}é123456789", "a".repeat(19));
    assert_eq!(title.len(), 30);
    register(&owner, 1, SELL, 50, &title);
    let post = posted(&mut owner, 1, SELL, 93).await.posts.remove(0);
    assert_eq!((post.title, post.memo.len()), ("a".repeat(19), 40));
    register(&owner, 2, SELL, 0, "");
    refused(&mut owner, 2, ItemCode::NoSpace).await;
    register(&buyer, 1, SELL, 0, "");
    posted(&mut buyer, 1, SELL, 43).await;
    register(&broke, 2, SELL, 51, "");
    refused(&mut broke, 2, ItemCode::NotAllowed).await;
    register(&broke, 3, SELL, 0, "");
    refused(&mut broke, 3, ItemCode::NoSpace).await;
    register(&owner, 3, BUY, 0, "");
    let buy = posted(&mut owner, 3, BUY, 90).await;
    assert!(buy.posts[0].title.is_empty());
    assert!(buy.posts[0].post > post.post);
    assert_eq!(
        (
            realm.balance("Owner"),
            realm.balance("Buyer"),
            realm.balance("Broke")
        ),
        (90, 43, 0)
    );
    assert_eq!(
        realm.fees().iter().map(|row| row.2).collect::<Vec<_>>(),
        [7, 7, 3]
    );
    realm.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_bls_03_owner_and_gm_remove_without_refund() {
    let realm = Realm::start(&format!("{ANYWHERE}\nfees.sell=7\ngm_level=2")).await;
    let (mut owner, _, _) = realm.join("Owner").await;
    let (mut helper, _, _) = realm.join("Helper").await;
    let (mut master, _, _) = realm.join("Master").await;
    for (seq, balance) in [(1, 93), (2, 86)] {
        register(&owner, seq, SELL, 0, "");
        posted(&mut owner, seq, SELL, balance).await;
    }
    let posts = page(&mut owner, 3, SELL, 0, false).await.posts;
    remove(&helper, 1, SELL, posts[0].post);
    refused(&mut helper, 1, ItemCode::NotAllowed).await;
    remove(&owner, 4, BUY, posts[0].post);
    refused(&mut owner, 4, ItemCode::Stale).await;
    remove(&owner, 5, SELL, posts[0].post);
    assert_eq!(
        (
            list(&mut owner).await.page,
            result(&mut owner, 5, ItemCode::Ok).await.inventory.len()
        ),
        (0, 0)
    );
    remove(&master, 1, SELL, posts[1].post);
    let page = list(&mut master).await;
    assert_eq!((page.page, page.total), (0, 0));
    assert!(result(&mut master, 1, ItemCode::Ok).await.inventory.is_empty());
    remove(&master, 2, SELL, posts[1].post);
    refused(&mut master, 2, ItemCode::Stale).await;
    assert_eq!(realm.balance("Owner"), 86);
    assert_eq!(
        realm.fees()[3],
        (
            i64::try_from(realm.ids["Master"].0).unwrap(),
            format!("sale_post:{}", posts[1].post),
            0
        )
    );
    realm.server.shutdown().await.unwrap();
}

async fn zone_change(bot: &mut Bot) -> cs_bot::proto::ZoneChange {
    message(bot, |packet| match packet {
        ServerMessage::ZoneChange(change) => Some(change),
        ServerMessage::GmResult(result) => {
            assert!(result.ok, "GM zone change failed: {result:?}");
            None
        }
        _ => None,
    })
    .await
}

async fn trade_state(bot: &mut Bot, phase: TradePhase, reason: Option<TradeReason>) {
    receive_matching(bot, "trade state", |packet| {
        matches!(packet,
            ServerMessage::TradeState(value) if value.state == phase && value.reason == reason
        )
    })
    .await;
}

#[tokio::test]
async fn t_bls_04_remote_trade_refusals_zone_change_and_exchange() {
    let realm = Realm::start(&format!("{ANYWHERE}\ntrade_fee=9\nfees.sell=7")).await;
    let (mut owner, owner_entity, _) = realm.join("Owner").await;
    let (mut buyer, buyer_entity, buyer_npc) = realm.join("Buyer").await;
    let (mut broke, _, _) = realm.join("Broke").await;
    let (helper, _, _) = realm.join("Helper").await;
    let (mut master, _, _) = realm.join("Master").await;
    register(&owner, 1, SELL, 50, "");
    let post = posted(&mut owner, 1, SELL, 93).await.posts[0].post;
    assert_eq!(page(&mut buyer, 1, SELL, 0, true).await.posts[0].post, post);
    trade(&buyer, 2, SELL, post, 8);
    refused(&mut buyer, 2, ItemCode::PriceChanged).await;
    trade(&owner, 2, SELL, post, 8);
    refused(&mut owner, 2, ItemCode::NotAllowed).await;
    trade(&broke, 1, SELL, post, 9);
    refused(&mut broke, 1, ItemCode::NotEnoughMoney).await;
    trade(&buyer, 3, BUY, post, 8);
    refused(&mut buyer, 3, ItemCode::Stale).await;
    register(&owner, 3, BUY, 0, "");
    let removed = posted(&mut owner, 3, BUY, 93).await.posts[0].post;
    remove(&owner, 4, BUY, removed);
    list(&mut owner).await;
    result(&mut owner, 4, ItemCode::Ok).await;
    trade(&buyer, 4, BUY, removed, 9);
    refused(&mut buyer, 4, ItemCode::Stale).await;
    helper.ask_trade(owner_entity).unwrap();
    trade_state(&mut owner, TradePhase::Asked, None).await;
    receive_matching(&mut owner, "local invitation", |msg| {
        matches!(msg, ServerMessage::TradeAsked(_))
    })
    .await;
    trade(&buyer, 5, SELL, post, 9);
    refused(&mut buyer, 5, ItemCode::Busy).await;
    assert_eq!(realm.balance("Buyer"), 50);
    owner.cancel_trade().unwrap();
    trade_state(&mut owner, TradePhase::None, Some(TradeReason::Cancelled)).await;

    // Start this ask from an NPC board session and keep the actual exchange cross-zone.
    menu(&mut buyer, buyer_npc, 0).await;
    list(&mut buyer).await;
    trade(&buyer, 6, SELL, post, 9);
    fee(&mut buyer, 41).await;
    let packet = receive_matching(&mut buyer, "waiting before board result", |packet| {
        matches!(
            packet,
            ServerMessage::TradeState(_) | ServerMessage::ItemResult(_)
        )
    })
    .await;
    assert!(matches!(packet, ServerMessage::TradeState(state) if state.state == TradePhase::Waiting));
    result(&mut buyer, 6, ItemCode::Ok).await;
    receive_matching(&mut owner, "cross-zone ask", |packet| {
        matches!(packet,
            ServerMessage::TradeAsked(asked) if asked.from == buyer_entity && asked.name == "Buyer"
        )
    })
    .await;
    owner.answer_trade(true).unwrap();
    trade_state(&mut owner, TradePhase::Open, None).await;
    trade_state(&mut buyer, TradePhase::Open, None).await;

    master.gm_command("goto 1 40 40").unwrap();
    receive_matching(&mut master, "GM moved out of trade range", |packet| {
        matches!(packet, ServerMessage::Teleport(_))
    })
    .await;
    master.gm_command("summon Owner").unwrap();
    receive_matching(&mut owner, "owner moved out of trade range", |packet| {
        matches!(packet, ServerMessage::Teleport(_))
    })
    .await;
    master.gm_command("zone 2").unwrap();
    let change = zone_change(&mut master).await;
    master.zone_ready(change.zone).await.unwrap();
    master.gm_command("summon Owner").unwrap();
    let change = zone_change(&mut owner).await;
    owner.zone_ready(change.zone).await.unwrap();
    master.gm_command("zone 1").unwrap();
    let change = zone_change(&mut master).await;
    master.zone_ready(change.zone).await.unwrap();
    master.gm_command("summon Buyer").unwrap();
    let change = zone_change(&mut buyer).await;
    buyer.zone_ready(change.zone).await.unwrap();
    assert_eq!(page(&mut buyer, 7, SELL, 0, true).await.posts[0].post, post);

    owner
        .offer_trade(TradeOffer {
            seq: 5,
            at: pos((1, 0)),
            serial: 351,
            count: 2,
        })
        .unwrap();
    result(&mut owner, 5, ItemCode::Ok).await;
    buyer
        .move_money(MoneyMove {
            seq: 8,
            from: MoneyPlace::Carried,
            to: MoneyPlace::Trade,
            amount: 12,
        })
        .unwrap();
    result(&mut buyer, 8, ItemCode::Ok).await;
    owner.decide_trade().unwrap();
    buyer.decide_trade().unwrap();
    for (bot, balance) in [(&mut owner, 105), (&mut buyer, 29)] {
        let inventory = message(bot, |packet| match packet {
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Trade => Some(update),
            _ => None,
        })
        .await;
        assert_eq!(inventory.money, Some(balance));
        trade_state(bot, TradePhase::None, Some(TradeReason::Done)).await;
    }
    assert_eq!(
        realm.fees()[3],
        (
            i64::try_from(realm.ids["Buyer"].0).unwrap(),
            format!("sale_post:{post}"),
            9
        )
    );
    let db = SqliteStorage::open_default(&realm.config.storage.path).unwrap();
    let owner_items = db
        .load_character(realm.ids["Owner"])
        .unwrap()
        .unwrap()
        .state
        .inventory;
    let buyer_items = db
        .load_character(realm.ids["Buyer"])
        .unwrap()
        .unwrap()
        .state
        .inventory;
    assert_eq!((owner_items[0].item.serial, owner_items[0].item.count), (351, 1));
    assert_ne!(buyer_items[0].item.serial, 351);
    assert_eq!((buyer_items[0].item.item, buyer_items[0].item.count), (2001, 2));
    realm.server.shutdown().await.unwrap();
}

/// CSS-101 through BLS-006: a remote trade ask goes through the shared block policy. The owner blocks a player,
/// a level-1 helper and a level-2 game master: the first two are refused `not_allowed` and pay nothing; the
/// game master's ask reaches the owner.
#[tokio::test]
async fn css_101_remote_board_trade_declines_blocked_askers_but_not_game_masters() {
    let realm = Realm::start(&format!("{ANYWHERE}\ntrade_fee=9\nfees.sell=7")).await;
    let db = rusqlite::Connection::open(&realm.config.storage.path).unwrap();
    for (added, asker) in ["Buyer", "Helper", "Master"].into_iter().enumerate() {
        db.execute(
            "INSERT INTO blocks (character, other, added) VALUES (?1, ?2, ?3)",
            [
                realm.ids["Owner"].0 as i64,
                realm.ids[asker].0 as i64,
                added as i64,
            ],
        )
        .unwrap();
    }
    let (mut owner, _, _) = realm.join("Owner").await;
    let (mut buyer, _, _) = realm.join("Buyer").await;
    let (mut helper, _, _) = realm.join("Helper").await;
    let (mut master, master_entity, _) = realm.join("Master").await;
    register(&owner, 1, SELL, 50, "");
    let post = posted(&mut owner, 1, SELL, 93).await.posts[0].post;
    for (bot, name) in [(&mut buyer, "Buyer"), (&mut helper, "Helper")] {
        trade(bot, 2, SELL, post, 9);
        refused(bot, 2, ItemCode::NotAllowed).await;
        assert_eq!(realm.balance(name), 50);
    }
    trade(&master, 2, SELL, post, 9);
    fee(&mut master, 41).await;
    trade_state(&mut master, TradePhase::Waiting, None).await;
    result(&mut master, 2, ItemCode::Ok).await;
    receive_matching(&mut owner, "game master's remote ask", |packet| {
        matches!(packet,
            ServerMessage::TradeAsked(asked) if asked.from == master_entity && asked.name == "Master"
        )
    })
    .await;
    realm.server.shutdown().await.unwrap();
}

/// BLS-007: a character rename removes the character's posts at once (another player's next page is empty while
/// the renamed owner stays online), and so does a deletion.
#[tokio::test]
async fn bls_007_rename_and_deletion_remove_posts_at_once() {
    let realm = Realm::start(&format!("{ANYWHERE}\nfees.sell=7")).await;
    let (mut owner, _, _) = realm.join("Owner").await;
    let (mut buyer, _, _) = realm.join("Buyer").await;
    let (mut master, _, _) = realm.join("Master").await;
    register(&owner, 1, SELL, 50, "");
    posted(&mut owner, 1, SELL, 93).await;
    assert_eq!(page(&mut buyer, 1, SELL, 0, true).await.posts.len(), 1);
    master.gm_command("rename Owner Seller").unwrap();
    let renamed = receive_matching(&mut master, "rename reply", |packet| {
        matches!(packet, ServerMessage::GmResult(_))
    })
    .await;
    assert!(matches!(renamed, ServerMessage::GmResult(reply) if reply.ok));
    assert!(page(&mut buyer, 2, SELL, 0, true).await.posts.is_empty());

    register(&owner, 2, SELL, 50, "");
    posted(&mut owner, 2, SELL, 86).await;
    assert_eq!(page(&mut buyer, 3, SELL, 0, true).await.posts.len(), 1);
    assert!(matches!(
        owner.return_to_character_select().await.unwrap(),
        cs_bot::LeaveAnswer::CharacterList(_)
    ));
    let deleted = owner
        .delete_character(realm.ids["Owner"].0, "Seller")
        .await
        .unwrap();
    assert_eq!(deleted.result, cs_bot::proto::DeleteCharacterReason::Ok);
    assert!(page(&mut buyer, 4, SELL, 0, true).await.posts.is_empty());
    realm.server.shutdown().await.unwrap();
}

/// BLS-008: with the storage writer blocked by a pending fee write, another player's board page is answered
/// from memory before the fee write completes (no storage I/O on the list path).
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn bls_008_board_pages_answer_while_the_storage_writer_is_blocked() {
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let realm = Realm::start_with(&format!("{ANYWHERE}\nfees.sell=7"), Some(delay.clone()), |_| {}).await;
    let (mut owner, _, _) = realm.join("Owner").await;
    let (mut buyer, _, _) = realm.join("Buyer").await;
    register(&owner, 1, SELL, 50, "first");
    posted(&mut owner, 1, SELL, 93).await;
    delay.set_delay(Duration::from_secs(3));
    // This register's fee write holds the single storage writer for the delay.
    register(&owner, 2, SELL, 60, "second");
    query(&buyer, 1, SELL, 0, true);
    let first = tokio::select! {
        page = list(&mut buyer) => Ok(page),
        packet = receive_matching(&mut owner, "delayed fee", |packet| {
            matches!(packet, ServerMessage::InventoryUpdate(_) | ServerMessage::ItemResult(_))
        }) => Err(packet),
    };
    let page = first.unwrap_or_else(|packet| panic!("the board page waited for storage: {packet:?}"));
    assert_eq!(page.posts.len(), 1);
    result(&mut buyer, 1, ItemCode::Ok).await;
    delay.set_delay(Duration::ZERO);
    posted(&mut owner, 2, SELL, 86).await;
    realm.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_bls_05_sweep_exit_restart_and_durable_fees() {
    let realm = Realm::start(&format!("{ANYWHERE}\nlifetime=120\nsweep=10\nfees.sell=7")).await;
    let (mut owner, _, _) = realm.join("Owner").await;
    let (mut buyer, _, _) = realm.join("Buyer").await;
    register(&owner, 1, SELL, 0, "");
    posted(&mut owner, 1, SELL, 93).await;
    with_paused_time(async {
        for seq in 1..=11 {
            tokio::time::advance(Duration::from_secs(10)).await;
            assert_eq!(page(&mut buyer, seq, SELL, 0, false).await.total, 1);
        }
        tokio::time::advance(Duration::from_secs(9)).await;
        assert_eq!(page(&mut buyer, 12, SELL, 0, false).await.total, 1);
        tokio::time::advance(Duration::from_secs(11)).await;
        assert_eq!(page(&mut buyer, 13, SELL, 0, false).await.total, 0);
    })
    .await;
    register(&owner, 2, SELL, 0, "");
    posted(&mut owner, 2, SELL, 86).await;
    owner.return_to_character_select().await.unwrap();
    assert_eq!(page(&mut buyer, 3, SELL, 0, false).await.total, 0);
    let start = owner.select_character(realm.ids["Owner"].0).await.unwrap();
    owner.zone_ready(start.zone).await.unwrap();
    register(&owner, 3, SELL, 0, "");
    posted(&mut owner, 3, SELL, 79).await;
    assert_eq!(page(&mut buyer, 4, SELL, 0, false).await.total, 1);
    assert_eq!(realm.balance("Owner"), 79);

    realm.server.shutdown().await.unwrap();
    let server = Server::start(realm.config.clone()).await.unwrap();
    let (mut buyer, _) = join(&server, realm.tls.clone(), "Buyer", realm.ids["Buyer"]).await;
    assert_eq!(page(&mut buyer, 1, SELL, 0, false).await.total, 0);
    let db = SqliteStorage::open_default(&realm.config.storage.path).unwrap();
    assert_eq!(
        db.load_character(realm.ids["Owner"])
            .unwrap()
            .unwrap()
            .state
            .money,
        79
    );
    server.shutdown().await.unwrap();
}

/// T-MSG-78, MSG-162: board and item requests share one `seq` space (wrapping), one `items` bucket
/// and one arrival order. Of 25 requests on a frozen limiter clock the first 20 pass (the burst);
/// each passed request gets exactly one `ItemResult`, in arrival order, after its updates.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_msg_78_board_and_item_burst_shares_one_order_and_bucket() {
    use crate::network_support::{burst_replies, item_class_reply, zone_barrier};
    use cs_server::config::LimitsClockForTest;

    let realm = Realm::start_with(&format!("{ANYWHERE}\nfees.sell=7"), None, |config| {
        config.limits.rate_items_burst = 20;
        config.limits_clock_for_test = LimitsClockForTest(Some(cs_net::limits::ManualClock::new()));
    })
    .await;
    let (mut owner, entity, _) = realm.join("Owner").await;

    query(&owner, 65533, SELL, 0, false);
    move_item(&owner, 65534, 351, (1, 0), (1, 1), 1);
    register(&owner, 65535, SELL, 0, "");
    move_item(&owner, 0, 999, (1, 0), (1, 2), 0);
    remove(&owner, 1, SELL, 1);
    remove(&owner, 2, SELL, 1);
    trade(&owner, 3, SELL, 999, 0);
    query(&owner, 4, BUY, 7, false);
    move_item(&owner, 5, 351, (1, 0), (1, 3), 1);
    for seq in 6..22 {
        move_item(&owner, seq, 999, (1, 0), (1, 2), 0);
    }

    let mut expected = vec![
        (65533, ItemCode::Ok),
        (65534, ItemCode::Ok),
        (65535, ItemCode::Ok),
        (0, ItemCode::Stale),
        (1, ItemCode::Ok),
        (2, ItemCode::Stale),
        (3, ItemCode::Stale),
        (4, ItemCode::Ok),
        (5, ItemCode::Ok),
    ];
    // The burst admits 20 messages: the 9 above and 11 of the stale moves.
    expected.extend((6..17).map(|seq| (seq, ItemCode::Stale)));
    let replies = burst_replies(&mut owner, &expected).await;
    let seqs = expected
        .iter()
        .map(|(seq, _)| *seq)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        seqs.len(),
        expected.len(),
        "no two outstanding requests share a seq"
    );

    let summary = |before: &[ServerMessage]| {
        before
            .iter()
            .filter_map(|message| match message {
                ServerMessage::InventoryUpdate(update) => Some(format!("{:?}", update.reason)),
                ServerMessage::SaleBoardList(list) => Some(format!("list {:?} {}", list.kind, list.total)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let expected_before: [&[&str]; 9] = [
        &["list Sell 0"],
        &["Move"],
        &["Fee", "list Sell 1"],
        &[],
        &["list Sell 0"],
        &[],
        &[],
        &["list Buy 0"],
        &["Move"],
    ];
    for (index, wanted) in expected_before.iter().enumerate() {
        assert_eq!(summary(&replies[index]), *wanted, "reply {index}");
    }
    for (index, before) in replies.iter().enumerate().skip(expected_before.len()) {
        assert!(summary(before).is_empty(), "reply {index} after {before:?}");
    }
    assert_eq!(realm.balance("Owner"), 93);

    // The dropped requests get no reply. The barrier's class (combat) has its own bucket.
    zone_barrier(&mut owner, entity, |message| item_class_reply(message).is_some()).await;
    realm.server.shutdown().await.unwrap();
}
