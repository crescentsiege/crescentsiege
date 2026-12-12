use super::*;
use cs_bot::proto::{ItemDetail, MallBuy, MallOpen, MallRequest};
use cs_storage::mall::{Adjustment, Change, Request, Response};

const OFFERS: &str = "
[[row]]
id = 1
item = 2001
count = 2
price = 10
page = 0
place = 0
state = 1
lifetime = 30
limit = 1
from = 100
until = 120
[[row]]
id = 2
item = 2001
count = 5
price = 6
page = 0
place = 1
[[row]]
id = 3
item = 2005
price = 1
page = 0
place = 2
[[row]]
id = 4
item = 2005
price = 1
page = 0
place = 3
shown = false
";

fn release(rules: Option<&str>, menus: &str, settings: &str, offers: &str) -> crate::BuiltRelease {
    release_with_market(rules, menus, "[mall]\nenabled = true", settings, offers)
}

fn release_with_market(
    rules: Option<&str>,
    menus: &str,
    market: &str,
    settings: &str,
    offers: &str,
) -> crate::BuiltRelease {
    release_shop_with_assets(
        rules,
        SHOPS,
        LISTINGS,
        SPAWNS,
        [
            ("stalls", "profile/stalls.toml", market),
            ("stalls_world", "profile/world/stalls.toml", settings),
        ],
        [
            ("tables/npc_menus.toml", menus),
            ("tables/mall_offers.toml", offers),
        ],
    )
}

fn set_points(db: &SqliteStorage, name: &str, points: u64) {
    let account = db.get_account_by_name(name).unwrap().unwrap().id;
    assert!(matches!(
        db.mall_request(&Request::Change(Change {
            account,
            character: None,
            adjustment: Adjustment::Set(points),
            maximum: 1000,
            by: "operator".into(),
            reason: "fixture".into(),
        }))
        .unwrap(),
        Response::Changed(_)
    ));
}

async fn open(bot: &mut Bot, seq: u16) -> MallOpen {
    bot.mall_request(MallRequest { seq }).unwrap();
    let open = message(bot, |msg| match msg {
        ServerMessage::MallOpen(open) => Some(Ok(open)),
        ServerMessage::ItemResult(result) if result.seq == seq => Some(Err(result)),
        _ => None,
    })
    .await
    .expect("MallOpen must precede the request result");
    result(bot, seq, ItemCode::Ok).await;
    open
}

fn buy(bot: &Bot, seq: u16, offer: u32, price: u64) {
    bot.mall_buy(MallBuy { seq, offer, price }).unwrap();
}

async fn result_detail(bot: &mut Bot, seq: u16, code: ItemCode, text: &str) {
    message(bot, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => {
            assert_eq!(result.code, code);
            assert_eq!(
                result.detail,
                Some(ItemDetail {
                    text: text.into(),
                    args: vec![]
                })
            );
            Some(())
        }
        _ => None,
    })
    .await;
}

async fn balance_reply(bot: &mut Bot, points: u64) {
    message(bot, |msg| match msg {
        ServerMessage::MallBalance(balance) => {
            assert_eq!(balance.balance, points);
            Some(())
        }
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn t_mcs_08_grant_and_three_menu_levels_with_rule_refusals() {
    const MENUS: &str = "
    [[row]]
    id = 1
    choices = [{ control = 'first', action = 'menu', arg = 2 }]
    [[row]]
    id = 2
    choices = [{ control = 'hidden', action = 'none', shown = false },
               { control = 'rental', label_control = 'caption', action = 'menu', arg = 3 }]
    [[row]]
    id = 3
    choices = [{ control = 'rent', action = 'shop', arg = 1 }]
    ";
    const RULES: &str = r#"
return {
    menu_allowed = function(character, npc, menu, choice)
        if character.name == "Refused" and choice == nil then
            return { code = "requirements", detail = { text = "items.menu.open", args = { "open" } } }
        end
        if character.name == "Blocked" and menu.id == 2 and choice == 1
           and menu.choices[2].label_control == "caption" then
            return { code = "not_allowed", detail = { text = "items.menu.choice", args = { "caption" } } }
        end
        return { code = "ok" }
    end,
}
"#;
    let release = release(Some(RULES), MENUS, "[mall]", OFFERS);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["good", "refused", "blocked"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let ids = [
        customer(&db, "good", "Good", 1, 20, vec![]),
        customer(&db, "refused", "Refused", 1, 20, vec![]),
        customer(&db, "blocked", "Blocked", 1, 20, vec![]),
    ];
    let server = Server::start(config).await.unwrap();
    let (mut good, _, npcs) = arrive(&server, tls.clone(), "good", ids[0]).await;
    let npc = npcs[&1];
    interact(&good, npc);
    menu(&mut good, npc, 1).await;
    choose(&good, npc, 1, 0);
    menu(&mut good, npc, 2).await;
    choose(&good, npc, 2, 1);
    menu(&mut good, npc, 3).await;
    choose(&good, npc, 3, 0);
    let shop = quote(&mut good).await;
    let grant = shop.grant.unwrap();
    assert_eq!((grant.state, grant.lifetime), (1, 30));
    let before = time::OffsetDateTime::now_utc().unix_timestamp() as u64;
    good.send(ClientMessage::ShopBuy(ShopBuy {
        seq: 1,
        npc,
        shop: 1,
        page: 0,
        place: 0,
        item: 2001,
        count: 1,
        price: 12,
        to: None,
    }))
    .unwrap();
    let item = message(&mut good, |msg| match msg {
        ServerMessage::InventoryUpdate(update) if update.reason == cs_bot::proto::InventoryReason::Buy => {
            update.changes.into_iter().find_map(|change| change.inst)
        }
        _ => None,
    })
    .await;
    assert_eq!(item.state, 1);
    assert!(
        (before + 30..=time::OffsetDateTime::now_utc().unix_timestamp() as u64 + 30)
            .contains(&item.expires.unwrap())
    );
    result(&mut good, 1, ItemCode::Ok).await;

    for (account, id, code, text, arg) in [
        (
            "refused",
            ids[1],
            ItemCode::Requirements,
            "items.menu.open",
            "open",
        ),
        (
            "blocked",
            ids[2],
            ItemCode::NotAllowed,
            "items.menu.choice",
            "caption",
        ),
    ] {
        let (mut bot, entity, _) = arrive(&server, tls.clone(), account, id).await;
        interact(&bot, npc);
        if account == "blocked" {
            menu(&mut bot, npc, 1).await;
            choose(&bot, npc, 1, 0);
            menu(&mut bot, npc, 2).await;
            choose(&bot, npc, 2, 1);
        }
        message(&mut bot, |msg| match msg {
            ServerMessage::NpcWindowClose(close) => {
                assert_eq!(
                    (close.npc, close.window, close.code),
                    (npc, NpcWindow::Menu, Some(code))
                );
                assert_eq!(
                    close.detail,
                    Some(ItemDetail {
                        text: text.into(),
                        args: vec![arg.into()]
                    })
                );
                Some(())
            }
            ServerMessage::NpcMenu(menu) => panic!("refused menu opened: {menu:?}"),
            _ => None,
        })
        .await;
        zone_barrier(&mut bot, entity, |msg| matches!(msg, ServerMessage::NpcMenu(_))).await;
    }
    server.shutdown().await.unwrap();
}

/// MCS-051: an offer for an item that does not exist is dropped at load and reported, and of two
/// offers on one page and place the later id is kept (whatever the row order) and the clash is
/// reported; the mall then shows only the kept offers.
#[tokio::test]
async fn mcs_051_unknown_item_dropped_and_later_id_wins_a_shared_place() {
    const CLASHING: &str = "
[[row]]
id = 11
item = 2005
price = 3
page = 1
place = 0
[[row]]
id = 10
item = 2001
price = 2
page = 1
place = 0
[[row]]
id = 12
item = 999999
price = 1
page = 1
place = 1
[[row]]
id = 13
item = 2001
price = 4
page = 1
place = 2
";
    let release = release(None, MENUS, "[mall]", CLASHING);
    let (_work, _, config, tls) = fixture(&release);
    let report = cs_server::content::check_content(&config.content).unwrap();
    // The shared shop fixture has unrelated looks problems; none concerns the offers.
    assert!(
        report
            .problems
            .iter()
            .all(|problem| problem.asset.as_deref() != Some("mall_offers")),
        "{report:?}"
    );
    let warnings: Vec<_> = report.warnings.iter().map(ToString::to_string).collect();
    let reported = |text: &str| warnings.iter().filter(|warning| warning.contains(text)).count();
    assert_eq!(
        reported("row key 12, column item: missing item 999999; dropped invalid mall offer"),
        1,
        "{warnings:#?}"
    );
    assert_eq!(
        reported("mall offers 10 and 11 use page 1 place 0; keeping the higher id")
            + reported("mall offers 11 and 10 use page 1 place 0; keeping the higher id"),
        1,
        "{warnings:#?}"
    );
    assert_eq!(reported("mall offer"), 2, "only those two: {warnings:#?}");

    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(&db, "customer", "Customer", 1, 0, vec![]);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = arrive(&server, tls, "customer", id).await;
    let shown: Vec<_> = open(&mut bot, 1)
        .await
        .offers
        .iter()
        .map(|offer| (offer.offer, offer.item, offer.page, offer.place))
        .collect();
    assert_eq!(shown, [(11, 2005, 1, 0), (13, 2001, 1, 2)]);
    server.shutdown().await.unwrap();
}

/// MCS-090: `mall_log` is kept `mall.log_days` days. The server's daily prune (first run on its
/// first one-minute audit tick) deletes the rows older than the cutoff and keeps the newer ones;
/// with 0 it keeps every row. An `item_log` row from 1970, which the same prune always removes
/// after the mall's, shows that the prune has run; the wait is a poll, bounded generously.
#[tokio::test]
async fn mcs_090_mall_log_is_pruned_at_the_log_days_cutoff() {
    const DAY: i64 = 86_400;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let times = [now - 30 * DAY - 600, now - 30 * DAY + 3_600, now - DAY];
    let mut fixtures = Vec::new();
    for days in [30, 0] {
        let release = release(None, MENUS, &format!("[mall]\nlog_days = {days}"), OFFERS);
        let (work, _, config, _) = fixture(&release);
        seed(&config, &["customer"]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let account = db.get_account_by_name("customer").unwrap().unwrap().id;
        drop(db);
        let conn = rusqlite::Connection::open(&config.storage.path).unwrap();
        for time in times {
            conn.execute(
                "INSERT INTO mall_log (time, account, kind, amount, balance, serials, \"by\", reason)
                 VALUES (?1, ?2, 'grant', 1, 1, '[]', 'operator', 'fixture')",
                rusqlite::params![time, i64::try_from(account.0).unwrap()],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO item_log (time, kind, zone, money) VALUES (1, 'fixture', 1, 0)",
            [],
        )
        .unwrap();
        let server = Server::start(config).await.unwrap();
        fixtures.push((days, work, release, conn, server));
    }

    let pruned = |conn: &rusqlite::Connection| {
        conn.query_row("SELECT count(*) FROM item_log", [], |row| row.get::<_, i64>(0))
            .unwrap()
            == 0
    };
    timeout(Duration::from_secs(300), async {
        while !fixtures.iter().all(|(_, _, _, conn, _)| pruned(conn)) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .expect("the first daily prune did not run");
    for (days, _work, _release, conn, server) in fixtures {
        let kept = conn
            .prepare("SELECT time FROM mall_log ORDER BY time")
            .unwrap()
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let expected = if days == 0 { &times[..] } else { &times[1..] };
        assert_eq!(kept, expected, "mall.log_days = {days}");
        server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_mcs_07_storage_delivery_uses_scope_and_ignores_weight() {
    for scope in ["account", "character"] {
        let settings = "[mall]\ndeliver = 'storage'";
        let items = format!("[inventory]\ncapacity = 9\n[storage]\nscope = '{scope}'");
        let release = release_shop_with_assets(
            None,
            SHOPS,
            LISTINGS,
            SPAWNS,
            [
                ("stalls", "profile/stalls.toml", "[mall]\nenabled = true"),
                ("stalls_world", "profile/world/stalls.toml", settings),
            ],
            [
                ("tables/mall_offers.toml", OFFERS),
                ("profile/items.toml", &items),
            ],
        );
        let (_work, _, config, tls) = fixture(&release);
        seed(&config, &["customer"]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let id = customer(&db, "customer", "Customer", 1, 0, vec![]);
        let account = db.get_account_by_name("customer").unwrap().unwrap().id;
        set_points(&db, "customer", 20);
        let path = config.storage.path.clone();
        let server = Server::start(config).await.unwrap();
        let (mut bot, entity, _) = arrive(&server, tls, "customer", id).await;
        assert_eq!(open(&mut bot, 1).await.balance, 20);
        buy(&bot, 2, 2, 6);
        message(&mut bot, |msg| match msg {
            ServerMessage::MallBalance(balance) => {
                assert_eq!(balance.balance, 14);
                Some(())
            }
            ServerMessage::InventoryUpdate(update)
                if update.reason == cs_bot::proto::InventoryReason::Mall =>
            {
                panic!("storage delivery modified inventory")
            }
            ServerMessage::ItemResult(result) if result.seq == 2 => {
                panic!("balance must precede result {result:?}")
            }
            _ => None,
        })
        .await;
        result_detail(&mut bot, 2, ItemCode::Ok, "items.mall.to_storage").await;
        let owner = if scope == "account" {
            cs_storage::StorageOwner::Account(WORLD, account)
        } else {
            cs_storage::StorageOwner::Character(id)
        };
        let saved = db.load_item_storage(owner, 2).unwrap();
        assert_eq!(saved.slots.len(), 1);
        assert_eq!((saved.slots[0].item.item, saved.slots[0].item.count), (2001, 5));
        assert!(db.load_character(id).unwrap().unwrap().state.inventory.is_empty());
        zone_barrier(&mut bot, entity, |msg| {
            matches!(msg, ServerMessage::InventoryUpdate(update)
            if update.reason == cs_bot::proto::InventoryReason::Mall)
        })
        .await;
        server.shutdown().await.unwrap();
        // ISV-110: the delivered stack is logged once as `mall`.
        let sql = rusqlite::Connection::open(&path).unwrap();
        let rows: Vec<(i64, i64)> = sql
            .prepare("SELECT item, count FROM item_log WHERE kind = 'mall'")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows, [(2001, 5)], "{scope}");
    }
}

#[cfg(feature = "test-hooks")]
async fn test(server: &Server, command: cs_server::server::CombatTestCommand) {
    timeout(WAIT, server.test_combat(WORLD, 1, command))
        .await
        .unwrap()
        .unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_mcs_07_order_quote_limits_dates_and_session_end() {
    use cs_bot::proto::{
        InventoryReason, Pos, StallAdd, StallBrowse, StallOpen, StallStart, StallState, TradeAnswer,
        TradeAsk, TradeCancel, TradePhase,
    };
    use cs_server::server::CombatTestCommand as Test;
    let market = "[stall]\nbrowsers_max = 1";
    let enabled = release(None, MENUS, market, OFFERS);
    let disabled = release_with_market(
        None,
        MENUS,
        "[mall]\nenabled = false\n[stall]\nenabled = false",
        market,
        OFFERS,
    );
    let release = release(None, MENUS, market, OFFERS);
    let (_work, _, mut config, tls) = fixture(&release);
    config.manual_zone_ticks_for_test = true;
    config.limits.rate_items_burst = 64;
    seed(&config, &["customer", "friend"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(&db, "customer", "Customer", 1, 0, vec![]);
    let friend = customer(&db, "friend", "Friend", 1, 0, vec![instance(1, 0, 101, 2001, 2)]);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, npcs) = arrive(&server, tls.clone(), "customer", id).await;
    let (mut peer, other, _) = arrive(&server, tls.clone(), "friend", friend).await;
    let npc = npcs[&1];
    let ask = |bot: &Bot, seq| bot.mall_request(MallRequest { seq }).unwrap();

    release.replace_content(&disabled);
    server.reload_profile().await.unwrap();
    ask(&bot, 1);
    result(&mut bot, 1, ItemCode::Unavailable).await;
    buy(&bot, 2, 999, 0);
    result(&mut bot, 2, ItemCode::Unavailable).await;
    bot.stall_open(StallOpen { seq: 100 }).unwrap();
    result(&mut bot, 100, ItemCode::Unavailable).await;
    release.replace_content(&enabled);
    server.reload_profile().await.unwrap();
    buy(&bot, 3, 999, 0);
    result(&mut bot, 3, ItemCode::WrongState).await;

    bot.stall_open(StallOpen { seq: 101 }).unwrap();
    result(&mut bot, 101, ItemCode::Ok).await;
    ask(&bot, 4);
    result(&mut bot, 4, ItemCode::Busy).await;
    bot.stall_close().unwrap();

    // Populate a real stall. Its single browse slot must be released when the mall opens.
    let list = async |peer: &mut Bot, seq| {
        peer.stall_open(StallOpen { seq }).unwrap();
        result(peer, seq, ItemCode::Ok).await;
        peer.stall_add(StallAdd {
            seq: seq + 1,
            place: 0,
            at: Pos { area: 1, index: 0 },
            serial: 101,
            count: 1,
            price: 10,
        })
        .unwrap();
        result(peer, seq + 1, ItemCode::Ok).await;
        peer.stall_start(StallStart {
            seq: seq + 2,
            title: "Market".into(),
        })
        .unwrap();
        result(peer, seq + 2, ItemCode::Ok).await;
    };
    list(&mut peer, 110).await;
    bot.stall_browse(StallBrowse {
        seq: 102,
        owner: other,
    })
    .unwrap();
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::StallContents(window)
        if window.owner == other && window.open && window.code == ItemCode::Ok)
        .then_some(())
    })
    .await;
    result(&mut bot, 102, ItemCode::Ok).await;
    test(&server, Test::MallTime(99)).await;
    ask(&bot, 5);
    message(&mut bot, |msg| match msg {
        ServerMessage::StallContents(window) if window.owner == other => {
            assert!(!window.open);
            assert_eq!(window.code, ItemCode::Busy);
            Some(())
        }
        ServerMessage::MallOpen(_) => panic!("browse closure must precede MallOpen"),
        _ => None,
    })
    .await;
    let quote = message(&mut bot, |msg| match msg {
        ServerMessage::MallOpen(quote) => Some(quote),
        _ => None,
    })
    .await;
    result(&mut bot, 5, ItemCode::Ok).await;
    assert!(
        quote
            .offers
            .iter()
            .all(|offer| offer.offer != 1 && offer.offer != 4)
    );
    bot.stall_browse(StallBrowse {
        seq: 107,
        owner: other,
    })
    .unwrap();
    mall_closed(&mut bot, ItemCode::Busy).await;
    result(&mut bot, 107, ItemCode::Ok).await;
    open(&mut bot, 108).await;
    test(&server, Test::MallTime(100)).await;
    buy(&bot, 6, 1, 10);
    result(&mut bot, 6, ItemCode::Unavailable).await;
    assert_eq!(open(&mut bot, 7).await.offers[0].left, Some(1));
    buy(&bot, 8, 1, 9);
    let refresh = message(&mut bot, |msg| match msg {
        ServerMessage::MallOpen(open) => Some(open),
        ServerMessage::ItemResult(result) if result.seq == 8 => panic!("refresh should be first"),
        _ => None,
    })
    .await;
    assert_eq!(refresh.offers[0].price, 10);
    result(&mut bot, 8, ItemCode::PriceChanged).await;
    buy(&bot, 9, 1, 10);
    result_detail(&mut bot, 9, ItemCode::NotEnoughMoney, "items.mall.no_points").await;

    set_points(&db, "customer", 20);
    buy(&bot, 10, 2, 6);
    result(&mut bot, 10, ItemCode::TooHeavy).await;
    buy(&bot, 11, 1, 10);
    let item = message(&mut bot, |msg| match msg {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Mall => {
            Some(update.changes[0].inst.clone().unwrap())
        }
        ServerMessage::MallBalance(_) => panic!("inventory update must precede balance"),
        _ => None,
    })
    .await;
    assert_eq!((item.count, item.state, item.expires), (2, 1, Some(130)));
    balance_reply(&mut bot, 10).await;
    result(&mut bot, 11, ItemCode::Ok).await;
    buy(&bot, 12, 1, 10);
    result_detail(&mut bot, 12, ItemCode::NotAllowed, "items.mall.limit").await;
    test(&server, Test::MallTime(120)).await;
    buy(&bot, 13, 1, 10);
    result(&mut bot, 13, ItemCode::Unavailable).await;

    bot.mall_close().unwrap();
    buy(&bot, 14, 3, 1);
    result(&mut bot, 14, ItemCode::WrongState).await;
    open(&mut bot, 15).await;
    interact(&bot, npc);
    mall_closed(&mut bot, ItemCode::Busy).await;
    menu(&mut bot, npc, 1).await;

    peer.stall_close().unwrap();
    message(&mut peer, |msg| {
        matches!(msg, ServerMessage::StallPlaces(places)
        if places.state == StallState::None)
        .then_some(())
    })
    .await;
    open(&mut bot, 16).await;
    bot.send(ClientMessage::TradeAsk(TradeAsk { target: other }))
        .unwrap();
    message(&mut peer, |msg| {
        matches!(msg, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    peer.send(ClientMessage::TradeAnswer(TradeAnswer { accept: true }))
        .unwrap();
    mall_closed(&mut bot, ItemCode::Busy).await;
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::TradeState(state) if state.state == TradePhase::Open).then_some(())
    })
    .await;
    ask(&bot, 17);
    result(&mut bot, 17, ItemCode::Trading).await;
    bot.send(ClientMessage::TradeCancel(TradeCancel {})).unwrap();
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::TradeState(state) if state.state == TradePhase::None).then_some(())
    })
    .await;
    open(&mut bot, 18).await;

    bot.stall_open(StallOpen { seq: 103 }).unwrap();
    mall_closed(&mut bot, ItemCode::Busy).await;
    result(&mut bot, 103, ItemCode::Ok).await;
    buy(&bot, 104, 3, 1);
    result(&mut bot, 104, ItemCode::WrongState).await;
    bot.stall_close().unwrap();
    open(&mut bot, 19).await;

    list(&mut peer, 113).await;
    bot.stall_browse(StallBrowse {
        seq: 105,
        owner: other,
    })
    .unwrap();
    mall_closed(&mut bot, ItemCode::Busy).await;
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::StallContents(window)
        if window.owner == other && window.open && window.code == ItemCode::Ok)
        .then_some(())
    })
    .await;
    result(&mut bot, 105, ItemCode::Ok).await;
    buy(&bot, 106, 3, 1);
    result(&mut bot, 106, ItemCode::WrongState).await;
    open(&mut bot, 20).await;

    release.replace_content(&disabled);
    server.reload_profile().await.unwrap();
    mall_closed(&mut bot, ItemCode::Unavailable).await;
    message(&mut peer, |msg| {
        matches!(msg, ServerMessage::StallPlaces(places)
        if places.state == StallState::None)
        .then_some(())
    })
    .await;
    peer.stall_open(StallOpen { seq: 116 }).unwrap();
    result(&mut peer, 116, ItemCode::Unavailable).await;

    release.replace_content(&enabled);
    server.reload_profile().await.unwrap();
    peer.stall_open(StallOpen { seq: 117 }).unwrap();
    result(&mut peer, 117, ItemCode::Ok).await;
    peer.stall_close().unwrap();
    open(&mut bot, 21).await;
    bot.logout().await.unwrap();
    // The `Disconnect` comes before the server drops the account (SES-003).
    crate::login_network::released(&server, "customer").await;
    let (mut bot, entity, _) = arrive(&server, tls, "customer", id).await;
    buy(&bot, 22, 3, 1);
    result(&mut bot, 22, ItemCode::WrongState).await;
    open(&mut bot, 23).await;
    test(&server, Test::Kill(entity)).await;
    mall_closed(&mut bot, ItemCode::Dead).await;
    buy(&bot, 24, 3, 1);
    result(&mut bot, 24, ItemCode::Dead).await;
    release.replace_content(&disabled);
    server.reload_profile().await.unwrap();
    ask(&bot, 25);
    result(&mut bot, 25, ItemCode::Unavailable).await;
    server.shutdown().await.unwrap();
}

/// T-MSG-69, MSG-082: item, stall and mall requests share one `seq` space (wrapping), one `items`
/// bucket and one arrival order. Of 25 requests on a frozen limiter clock the first 20 pass (the
/// burst); each passed request with a `seq` gets exactly one `ItemResult`, in arrival order.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_msg_69_item_stall_and_mall_burst_shares_one_order_and_bucket() {
    use std::collections::BTreeSet;

    use crate::network_support::{burst_replies, item_class_reply};
    use cs_bot::proto::{InventoryReason, Pos, StallAdd, StallOpen, StallRemove, StallState};
    use cs_net::limits::ManualClock;
    use cs_server::config::LimitsClockForTest;

    let release = release(None, MENUS, "[stall]", OFFERS);
    let (_work, _, mut config, tls) = fixture(&release);
    config.manual_zone_ticks_for_test = true;
    config.limits_clock_for_test = LimitsClockForTest(Some(ManualClock::new()));
    assert_eq!(config.limits.rate_items_burst, 20);
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(
        &db,
        "customer",
        "Customer",
        1,
        0,
        vec![instance(1, 0, 101, 2001, 3), instance(1, 1, 102, 2004, 1)],
    );
    set_points(&db, "customer", 20);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entity, _) = arrive(&server, tls, "customer", id).await;
    let at = |index| Pos { area: 1, index };

    // 25 items-class messages, the two closes included; seqs count up and wrap.
    move_item(&bot, 65530, 101, (1, 0), (1, 5), 1);
    bot.stall_open(StallOpen { seq: 65531 }).unwrap();
    bot.stall_add(StallAdd {
        seq: 65532,
        place: 0,
        at: at(0),
        serial: 101,
        count: 2,
        price: 5,
    })
    .unwrap();
    bot.mall_request(MallRequest { seq: 65533 }).unwrap();
    move_item(&bot, 65534, 101, (1, 0), (1, 6), 1);
    bot.stall_remove(StallRemove { seq: 65535, place: 0 }).unwrap();
    bot.stall_close().unwrap();
    bot.mall_request(MallRequest { seq: 0 }).unwrap();
    buy(&bot, 1, 3, 1);
    buy(&bot, 2, 2, 6);
    bot.mall_close().unwrap();
    buy(&bot, 3, 3, 1);
    for seq in 4..17 {
        move_item(&bot, seq, 999, (1, 0), (1, 7), 0);
    }

    let mut expected = vec![
        (65530, ItemCode::Ok),
        (65531, ItemCode::Ok),
        (65532, ItemCode::Ok),
        (65533, ItemCode::Busy),
        (65534, ItemCode::Busy),
        (65535, ItemCode::Ok),
        (0, ItemCode::Ok),
        (1, ItemCode::Ok),
        (2, ItemCode::TooHeavy),
        (3, ItemCode::WrongState),
    ];
    // The burst admits 20 messages: the 12 above and 8 of the stale moves.
    expected.extend((4..12).map(|seq| (seq, ItemCode::Stale)));
    let replies = burst_replies(&mut bot, &expected).await;
    let seqs = expected.iter().map(|(seq, _)| *seq).collect::<BTreeSet<_>>();
    assert_eq!(
        seqs.len(),
        expected.len(),
        "no two outstanding requests share a seq"
    );

    let places = |before: &[ServerMessage]| {
        before
            .iter()
            .filter_map(|message| match message {
                ServerMessage::StallPlaces(places) => Some((places.state, places.places.len())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let reasons = |before: &[ServerMessage]| {
        before
            .iter()
            .filter_map(|message| match message {
                ServerMessage::InventoryUpdate(update) => Some(update.reason),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(reasons(&replies[0]), [InventoryReason::Move]);
    assert_eq!(places(&replies[1]), [(StallState::SettingUp, 0)]);
    assert_eq!(places(&replies[2]), [(StallState::SettingUp, 1)]);
    assert_eq!(places(&replies[5]), [(StallState::SettingUp, 0)]);
    // The stall close has no reply; its StallPlaces precedes the mall's opening.
    assert_eq!(places(&replies[6]), [(StallState::None, 0)]);
    assert!(matches!(replies[6].last(), Some(ServerMessage::MallOpen(_))));
    assert_eq!(reasons(&replies[7]), [InventoryReason::Mall]);
    assert!(matches!(
        replies[7].last(),
        Some(ServerMessage::MallBalance(balance)) if balance.balance == 19
    ));
    for (index, before) in replies.iter().enumerate() {
        if ![0, 7].contains(&index) {
            assert!(reasons(before).is_empty(), "reply {index} after {before:?}");
        }
    }

    // The dropped requests get no reply. The barrier's class (combat) has its own bucket.
    zone_barrier(&mut bot, entity, |message| item_class_reply(message).is_some()).await;
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
async fn mall_closed(bot: &mut Bot, code: ItemCode) {
    message(bot, |msg| match msg {
        ServerMessage::MallClosed(closed) => {
            assert_eq!(closed.code, code);
            Some(())
        }
        _ => None,
    })
    .await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t_mcs_06_operator_and_gm_levels_publish_and_audit() {
    use cs_storage::GmLevel;
    let release = release(None, MENUS, "[mall]\nbalance_max = 100", OFFERS);
    let (_work, config_path, config, tls) = fixture(&release);
    seed(&config, &["customer", "helper", "manager"]);
    let cli = |args: &[&str], expected| {
        let output = std::process::Command::new(crate::BIN)
            .arg("--config")
            .arg(&config_path)
            .arg("mall")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            format!("customer has {expected} mall points")
        );
    };
    cli(&["grant", "customer", "17", "--reason", "offline grant"], 17);
    cli(&["take", "customer", "990", "--reason", "offline take"], 0);
    cli(&["set", "customer", "135", "--reason", "offline set"], 100);
    cli(&["show", "customer"], 100);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let db_path = config.storage.path.clone();
    let player_id = customer(&db, "customer", "Customer", 1, 0, vec![]);
    let helper_id = customer(&db, "helper", "Helper", 1, 0, vec![]);
    let manager_id = customer(&db, "manager", "Manager", 1, 0, vec![]);
    for (name, level) in [("helper", 1), ("manager", 3)] {
        let account = db.get_account_by_name(name).unwrap().unwrap().id;
        db.set_gm_level(account, GmLevel::try_from(level).unwrap())
            .unwrap();
    }
    let server = Server::start(config).await.unwrap();
    let (mut player, _, _) = arrive(&server, tls.clone(), "customer", player_id).await;
    let (mut helper, _, _) = arrive(&server, tls.clone(), "helper", helper_id).await;
    let (mut manager, _, _) = arrive(&server, tls, "manager", manager_id).await;
    assert_eq!(open(&mut player, 1).await.balance, 100);
    cli(&["take", "customer", "999", "--reason", "live take"], 0);
    balance_reply(&mut player, 0).await;
    cli(&["grant", "customer", "9", "--reason", "live grant"], 9);
    balance_reply(&mut player, 9).await;
    cli(&["set", "customer", "14", "--reason", "live set"], 14);
    balance_reply(&mut player, 14).await;
    cli(&["show", "customer"], 14);

    helper.mall_points("Customer").unwrap();
    assert!(gm_reply(&mut helper).await.ok);
    helper.mall_points("+1 Customer").unwrap();
    assert!(!gm_reply(&mut helper).await.ok);
    helper.mall_give(3, "Customer").unwrap();
    assert!(!gm_reply(&mut helper).await.ok);
    player.mall_points("").unwrap();
    assert!(!gm_reply(&mut player).await.ok);
    for (change, expected) in [("+6 Customer", 20), ("-2 Customer", 18), ("11 Customer", 11)] {
        manager.mall_points(change).unwrap();
        assert!(gm_reply(&mut manager).await.ok);
        balance_reply(&mut player, expected).await;
    }
    manager.mall_give(3, "Customer").unwrap();
    assert!(gm_reply(&mut manager).await.ok);
    message(&mut player, |msg| match msg {
        ServerMessage::InventoryUpdate(update) if update.reason == cs_bot::proto::InventoryReason::Mall => {
            assert_eq!(update.changes[0].inst.as_ref().unwrap().item, 2005);
            Some(())
        }
        _ => None,
    })
    .await;

    let sql = rusqlite::Connection::open(db_path).unwrap();
    let mut query = sql
        .prepare("SELECT kind, amount, balance, \"by\", reason FROM mall_log ORDER BY id")
        .unwrap();
    let audit = query
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let expected = [
        ("grant", 17, 17, "operator", "offline grant"),
        ("take", -17, 0, "operator", "offline take"),
        ("set", 100, 100, "operator", "offline set"),
        ("take", -100, 0, "operator", "live take"),
        ("grant", 9, 9, "operator", "live grant"),
        ("set", 5, 14, "operator", "live set"),
        ("grant", 6, 20, "Manager", ""),
        ("take", -2, 18, "Manager", ""),
        ("set", -7, 11, "Manager", ""),
        ("refund", 0, 11, "Manager", ""),
    ]
    .map(|(kind, amount, balance, by, reason)| {
        (kind.to_owned(), amount, balance, by.to_owned(), reason.to_owned())
    });
    assert_eq!(audit, expected);
    server.shutdown().await.unwrap();
}

#[cfg(unix)]
async fn gm_reply(bot: &mut Bot) -> cs_bot::proto::GmResult {
    message(bot, |msg| match msg {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_mcs_06_play_cap_across_midnight_and_relogin() {
    use cs_server::server::CombatTestCommand as Test;
    let release = release(
        None,
        MENUS,
        "[mall]\nplay_points = 7\nplay_minutes = 2\nplay_daily_max = 10",
        OFFERS,
    );
    let (_work, _, mut config, tls) = fixture(&release);
    config.manual_zone_ticks_for_test = true;
    let minute_ticks = u64::from(config.worlds[0].tick_rate_hz) * 60;
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let db_path = config.storage.path.clone();
    let id = customer(&db, "customer", "Customer", 1, 0, vec![]);
    let account = db.get_account_by_name("customer").unwrap().unwrap().id;
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = arrive(&server, tls.clone(), "customer", id).await;
    open(&mut bot, 1).await;
    let sql = rusqlite::Connection::open(db_path).unwrap();
    let minutes = || {
        sql.query_row("SELECT mall_play_minutes FROM characters", [], |row| {
            row.get::<_, u32>(0)
        })
        .unwrap()
    };
    let snapshot = || match db.mall_request(&Request::Snapshot(account)).unwrap() {
        Response::Snapshot(snapshot) => snapshot.balance.points,
        other => panic!("unexpected {other:?}"),
    };
    let advance_minute = async || {
        test(&server, Test::AdvanceTicks(minute_ticks + 1)).await;
        item_storage_barrier(&server).await;
        test(&server, Test::AdvanceTicks(1)).await;
    };
    test(&server, Test::MallTime(86_399)).await;
    advance_minute().await;
    assert_eq!((snapshot(), minutes()), (0, 1));
    bot.logout().await.unwrap();
    crate::login_network::released(&server, "customer").await;
    let (mut bot, _, _) = arrive(&server, tls, "customer", id).await;
    open(&mut bot, 2).await;
    advance_minute().await;
    balance_reply(&mut bot, 7).await;
    advance_minute().await;
    advance_minute().await;
    balance_reply(&mut bot, 10).await;
    advance_minute().await;
    advance_minute().await;
    assert_eq!((snapshot(), minutes()), (10, 0));

    test(&server, Test::MallTime(86_400)).await;
    advance_minute().await;
    advance_minute().await;
    balance_reply(&mut bot, 17).await;
    let mut query = sql
        .prepare("SELECT amount FROM mall_log WHERE kind = 'play' AND \"by\" = 'play' ORDER BY id")
        .unwrap();
    assert_eq!(
        query
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
        [7, 3, 7]
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_mcs_07_rule_refusal_price_change_and_full_bag() {
    const RULES: &str = r#"
return {
    mall_open_allowed = function(character)
        if character.name == "Refused" then
            return { code = "requirements", detail = { text = "items.mall.members", args = { "member" } } }
        end
        return { code = "ok" }
    end,
    mall_offers = function(character)
        return {
            { id = 30, item = 2005, count = 1, price = 9 - character.bag_free,
              page = 0, place = 0, state = 0, lifetime = 0, limit = 0, shown = true },
        }
    end,
}
"#;
    let release = release(Some(RULES), MENUS, "[mall]", OFFERS);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["customer", "refused"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let items = (0..7)
        .map(|index| InventorySlot {
            place: cs_storage::ItemPlace { area: 1, index },
            item: cs_storage::ItemInstance {
                serial: (u64::from(WORLD) << 48) + 200 + u64::from(index),
                item: 2005,
                count: 1,
                durability: 0,
                state: 0,
                expires: None,
                props: vec![],
            },
        })
        .collect();
    let id = customer(&db, "customer", "Customer", 1, 0, items);
    let refused = customer(&db, "refused", "Refused", 1, 0, vec![]);
    set_points(&db, "customer", 33);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = arrive(&server, tls.clone(), "customer", id).await;
    let quote = open(&mut bot, 1).await;
    let price = quote.offers[0].price;
    assert_eq!(quote.offers[0].offer, 30);
    buy(&bot, 2, 30, price);
    result(&mut bot, 2, ItemCode::Ok).await;
    buy(&bot, 3, 30, price);
    let quote = message(&mut bot, |msg| match msg {
        ServerMessage::MallOpen(quote) => Some(quote),
        ServerMessage::ItemResult(result) if result.seq == 3 => panic!("missing price refresh: {result:?}"),
        _ => None,
    })
    .await;
    assert_eq!(quote.offers[0].price, price + 1);
    result(&mut bot, 3, ItemCode::PriceChanged).await;
    buy(&bot, 4, 30, price + 1);
    result(&mut bot, 4, ItemCode::NoSpace).await;

    let (mut refused, _, npcs) = arrive(&server, tls, "refused", refused).await;
    interact(&refused, npcs[&1]);
    menu(&mut refused, npcs[&1], 1).await;
    refused.mall_request(MallRequest { seq: 1 }).unwrap();
    message(&mut refused, |msg| match msg {
        ServerMessage::NpcWindowClose(close) => {
            assert_eq!(
                (close.npc, close.window, close.code),
                (npcs[&1], NpcWindow::Menu, Some(ItemCode::Requirements))
            );
            assert_eq!(
                close.detail,
                Some(ItemDetail {
                    text: "items.mall.members".into(),
                    args: vec!["member".into()]
                })
            );
            Some(())
        }
        ServerMessage::MallOpen(quote) => panic!("refused mall opened: {quote:?}"),
        _ => None,
    })
    .await;
    result(&mut refused, 1, ItemCode::Requirements).await;
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_mcs_07_zone_transfer_and_disconnect_end_sessions_silently() {
    let release = release(None, MENUS, "[mall]", OFFERS);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(&db, "customer", "Customer", 1, 0, vec![]);
    let account = db.get_account_by_name("customer").unwrap().unwrap();
    db.set_gm_level(account.id, cs_storage::GmLevel::try_from(2).unwrap())
        .unwrap();
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = arrive(&server, tls.clone(), "customer", id).await;
    open(&mut bot, 1).await;
    bot.gm_command("zone 2").unwrap();
    let zone = message(&mut bot, |msg| match msg {
        ServerMessage::ZoneChange(change) => Some(change.zone),
        ServerMessage::MallClosed(closed) => panic!("zone transfer sent a close: {closed:?}"),
        _ => None,
    })
    .await;
    assert_eq!(zone, 2);
    bot.zone_ready(zone).await.unwrap();
    buy(&bot, 2, 3, 1);
    result(&mut bot, 2, ItemCode::WrongState).await;
    open(&mut bot, 3).await;
    drop(bot);
    timeout(WAIT, async {
        while server.zone_identity_for_test(WORLD, "Customer").is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (mut bot, _, _) = arrive(&server, tls, "customer", id).await;
    buy(&bot, 4, 3, 1);
    result(&mut bot, 4, ItemCode::WrongState).await;
    server.shutdown().await.unwrap();
}
