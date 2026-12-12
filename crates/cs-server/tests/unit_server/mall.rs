//! The mall, NPC menu chains and shop grants (specs/4D-merchants-mall-server.md §5, §6 and §8:
//! MCS-060 to MCS-064, MCS-080, MCS-081, MCS-095, and the mall and menu rules of MCS-100) on the
//! running server: the ports of `tests/world/mall.rs`'s socket tests, with the storage task in
//! place of the database file and stepped ticks in place of the tick timer.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use cs_bot::proto::{
    ClientMessage, InventoryReason, ItemCode, ItemDetail, MallBuy, MallOpen, MallRequest, NpcMenuChoice,
    NpcWindow, Pos, ShopBuy, ShopOpen, StallAdd, StallBrowse, StallOpen, StallStart, StallState, TradeAnswer,
    TradeAsk, TradeCancel, TradePhase,
};
use cs_storage::mall::{Adjustment, Change, Request, Response};

use super::market::replace_content;
use super::*;

const NO_REGEN: &str = "return { regen = function() return {hp = 0, mp = 0} end }";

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
size = 8
[[row]]
id = 3
key = 'restricted'
kind = 'extra'
size = 1
sell = false
repair = false
accept = 'number = 2004'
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
id = 1001
name = 'items.repairable'
category = 'weapon'
slots = [0]
durability_max = 100
price = 51
weight = 5
[[row]]
id = 2001
name = 'items.stack'
stack_max = 8
price = 20
weight = 2
[[row]]
id = 2004
name = 'items.refund'
price = 400
stack_max = 2
[[row]]
id = 2005
name = 'items.luxury'
price = 1000
";

const MENUS: &str = "
[[row]]
id = 1
choices = [
  {control='hidden', action='shop', shown=false},
  {control='buy', action='shop'},
  {control='repair', action='repair'},
  {control='store', action='storage'},
  {control='service', action='service', arg=2},
  {control='nested', action='menu', arg=2},
  {control='closed', action='repair', enabled=false},
  {control='done', action='close'},
]
[[row]]
id = 2
choices = [{control='override', action='shop', arg=2}, {control='mall', action='mall'}]
";

const SHOPS: &str = "
[[row]]
id = 1
pages = 3
page_size = 4
grant_state = 1
grant_lifetime = 30
[[row]]
id = 2
buys = false
";

const LISTINGS: &str = "
[[row]]
shop = 1
item = 2001
page = 0
place = 0
price = 12
stock = 1
restock = 1
[[row]]
shop = 1
item = 2001
page = 0
place = 1
price = 7
stock = 8
[[row]]
shop = 2
item = 2001
page = 0
place = 0
price = 9
";

const NPCS: &str = "[[row]]\nid = 1\n[[row]]\nid = 2\n";

const COMBAT: &str = "
[[row]]
id = 1
aggression = 'peaceful'
menu = 1
shop = 1
service = 1
[[row]]
id = 2
aggression = 'peaceful'
shop = 1
";

const SPAWNS: &str = "
format = 1
start = {position = [6.0, 0.0, 4.0], heading = 0.0}
[[spawn]]
template = 1
position = [6.0, 0.0, 5.0]
heading = 0.0
[[spawn]]
template = 2
position = [7.0, 0.0, 4.0]
heading = 0.0
";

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

/// The shop release of `tests/world/shops.rs` with the stall profile parts: `market` is
/// `profile/stalls.toml`, `settings` `profile/world/stalls.toml`; `rules` an extra rule script.
fn shop_content(rules: Option<&str>, menus: &str, market: &str, settings: &str, offers: &str) -> Content {
    let mut content = Content::new()
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n\
             [parts]\nvalues=['looks','npc','items','stalls','stalls_world']\n",
        )
        .file("profile/npc.toml", "talk_action = 19\n")
        .file(
            "profile/items.toml",
            "durability_look_bands = [40]\n[inventory]\ncapacity = 9\nmoney_max = 100\n\
             [npc]\nwindow_range = 3\n",
        )
        .file("profile/stalls.toml", market)
        .file("profile/world/stalls.toml", settings)
        .file("profile/rules/regen.luau", NO_REGEN)
        .file("tables/inventory_areas.toml", AREAS)
        .file("tables/equipment_slots.toml", SLOTS)
        .file("tables/items.toml", ITEMS)
        .file(
            "tables/item_states.toml",
            "[[row]]\nid=1\nkey='bought'\nflags=['no_sell']\n",
        )
        .templates(NPCS)
        .combat(COMBAT)
        .file("tables/npc_menus.toml", menus)
        .file(
            "tables/item_services.toml",
            "[[row]]\nid = 1\nkey = 'service_base'\n[[row]]\nid = 2\nkey = 'service_other'\n",
        )
        .file("tables/shops.toml", SHOPS)
        .file("tables/shop_items.toml", LISTINGS)
        .file("tables/mall_offers.toml", offers)
        .file("zones/synthetic.cszsrv", SPAWNS)
        .file("zones/synthetic-second.cszsrv", SPAWNS);
    if let Some(rules) = rules {
        content = content.rules(rules);
    }
    content
}

fn mall_content(rules: Option<&str>, menus: &str, settings: &str, offers: &str) -> Content {
    shop_content(rules, menus, "[mall]\nenabled = true", settings, offers)
}

/// A character `name` of the account `account`, at (6, 0, 4) in zone 1.
async fn customer(world: &World, account: &str, name: &str, money: u64, items: Vec<InventorySlot>) -> CharId {
    let id = world.account(account, GmLevel::Player).await;
    world
        .character(id, Seed::new(name).money(money).items(items))
        .await
}

async fn account_id(world: &World, account: &str) -> AccountId {
    world
        .storage()
        .get_account_by_name(account)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .id
}

async fn arrive(world: &World, account: &str, id: CharId) -> (Bot, EntityId, BTreeMap<u32, EntityId>) {
    let (bot, entity, entry) = world.join(account, id).await;
    // The login's item serials settle before the test goes on.
    world.storage().list_accounts().unwrap().await.unwrap();
    (
        bot,
        entity,
        entry.npcs().map(|npc| (npc.template, npc.id)).collect(),
    )
}

/// Set an account's balance through the storage task, as an operator's `mall set` does.
async fn set_points(world: &World, account: &str, points: u64) {
    let account = account_id(world, account).await;
    let reply = world
        .storage()
        .mall_request(Request::Change(Change {
            account,
            character: None,
            adjustment: Adjustment::Set(points),
            maximum: 1000,
            by: "operator".into(),
            reason: "fixture".into(),
        }))
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(reply, Response::Changed(_)), "{reply:?}");
}

async fn balance(world: &World, account: AccountId) -> u64 {
    match world
        .storage()
        .mall_request(Request::Snapshot(account))
        .unwrap()
        .await
        .unwrap()
    {
        Response::Snapshot(snapshot) => snapshot.balance.points,
        other => panic!("unexpected {other:?}"),
    }
}

fn interact(bot: &Bot, npc: EntityId) {
    bot.interact(npc).unwrap();
}

fn choose(bot: &Bot, npc: EntityId, menu: u16, choice: u8) {
    bot.send(ClientMessage::NpcMenuChoice(NpcMenuChoice { npc, menu, choice }))
        .unwrap();
}

async fn menu(bot: &mut Bot, npc: EntityId, expected: u16) -> cs_bot::proto::NpcMenu {
    let menu = message(bot, |msg| match msg {
        ServerMessage::NpcMenu(menu) => Some(menu),
        _ => None,
    })
    .await;
    assert_eq!((menu.npc, menu.menu), (npc, expected));
    menu
}

async fn quote(bot: &mut Bot) -> ShopOpen {
    message(bot, |msg| match msg {
        ServerMessage::ShopOpen(open) => Some(open),
        _ => None,
    })
    .await
}

/// The `ItemResult` of `seq`, which must carry `code`.
async fn result(bot: &mut Bot, seq: u16, code: ItemCode) -> cs_bot::proto::ItemResult {
    let result = message(bot, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(result.code, code, "{result:?}");
    result
}

async fn result_detail(bot: &mut Bot, seq: u16, code: ItemCode, text: &str) {
    let result = result(bot, seq, code).await;
    assert_eq!(
        result.detail,
        Some(ItemDetail {
            text: text.into(),
            args: vec![]
        })
    );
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

async fn balance_reply(bot: &mut Bot, points: u64) {
    let balance = message(bot, |msg| match msg {
        ServerMessage::MallBalance(balance) => Some(balance),
        _ => None,
    })
    .await;
    assert_eq!(balance.balance, points);
}

async fn mall_closed(bot: &mut Bot, code: ItemCode) {
    let closed = message(bot, |msg| match msg {
        ServerMessage::MallClosed(closed) => Some(closed),
        _ => None,
    })
    .await;
    assert_eq!(closed.code, code);
}

async fn test(world: &World, command: CombatTestCommand) {
    world.zone(command).await;
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

/// MCS-080: an item bought from a shop with `grant_state` and `grant_lifetime` gets that state
/// and expires that long after the purchase, and `ShopOpen` carries the grant; MCS-081: a
/// `menu` choice answers the named menu for the same NPC, three levels deep, choices numbered
/// in declared order with hidden ones counted; `menu_allowed` (MCS-100) runs before a menu opens
/// (choice nil) and before a choice acts, sees the read-only menu row (its `label_control`), and
/// its refusal answers `NpcWindowClose { menu, code, detail }` with nothing opened.
#[tokio::test]
async fn mcs_080_081_grant_and_three_menu_levels_with_rule_refusals() {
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
    let _timed = Timed::start("mcs_080_081");
    let world = World::start(mall_content(Some(RULES), MENUS, "[mall]", OFFERS)).await;
    let ids = [
        customer(&world, "good", "Good", 20, vec![]).await,
        customer(&world, "refused", "Refused", 20, vec![]).await,
        customer(&world, "blocked", "Blocked", 20, vec![]).await,
    ];
    let (mut good, _, npcs) = arrive(&world, "good", ids[0]).await;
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
    let before = now();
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
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Buy => {
            update.changes.into_iter().find_map(|change| change.inst)
        }
        _ => None,
    })
    .await;
    assert_eq!(item.state, 1);
    let expires = item.expires.unwrap();
    assert!(
        (before + 30..=now() + 30).contains(&expires),
        "{expires} not 30 s after the purchase at {before}"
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
        let (mut bot, entity, _) = arrive(&world, account, id).await;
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
        let seen = zone_barrier(&mut bot, entity).await;
        assert!(
            !seen
                .iter()
                .any(|msg| matches!(msg, ServerMessage::NpcMenu(_) | ServerMessage::ShopOpen(_))),
            "{seen:?}"
        );
    }
    world.end().await;
}

/// MCS-081: a menu row with a `mall` choice carries `mall_shown` = `mall.enabled`, and the
/// ordinary choice beside it keeps its authored index.
#[tokio::test]
async fn mcs_081_mall_choice_visibility_follows_profile() {
    let _timed = Timed::start("mcs_081");
    for (market, expected) in [("", false), ("[mall]\nenabled = true", true)] {
        let world = World::start(shop_content(None, MENUS, market, "", OFFERS)).await;
        let id = customer(&world, "customer", "Customer", 0, vec![]).await;
        let (mut bot, _, npcs) = arrive(&world, "customer", id).await;
        let npc = npcs[&1];
        interact(&bot, npc);
        menu(&mut bot, npc, 1).await;
        choose(&bot, npc, 1, 5);
        let submenu = menu(&mut bot, npc, 2).await;
        assert_eq!(submenu.mall_shown, Some(expected));
        choose(&bot, npc, 2, 0);
        assert_eq!(quote(&mut bot).await.shop, 2);
        world.end().await;
    }
}

/// MCS-062: with `mall.deliver = storage` the whole count goes to the character's storage by
/// `storage.scope` (account or character), with no weight check and no `InventoryUpdate`, and
/// the result carries `items.mall.to_storage`; `MallBalance` precedes the result.
#[tokio::test]
async fn mcs_062_storage_delivery_uses_scope_and_ignores_weight() {
    let _timed = Timed::start("mcs_062");
    for scope in ["account", "character"] {
        let items = format!("[inventory]\ncapacity = 9\n[storage]\nscope = '{scope}'\n");
        let content = mall_content(None, MENUS, "[mall]\ndeliver = 'storage'", OFFERS)
            .file("profile/items.toml", &items);
        let world = World::start(content).await;
        let id = customer(&world, "customer", "Customer", 0, vec![]).await;
        let account = account_id(&world, "customer").await;
        set_points(&world, "customer", 20).await;
        let (mut bot, entity, _) = arrive(&world, "customer", id).await;
        assert_eq!(open(&mut bot, 1).await.balance, 20);
        buy(&bot, 2, 2, 6);
        message(&mut bot, |msg| match msg {
            ServerMessage::MallBalance(balance) => {
                assert_eq!(balance.balance, 14);
                Some(())
            }
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Mall => {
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
        let saved = world
            .storage()
            .load_item_storage(owner, 2)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(saved.slots.len(), 1);
        assert_eq!((saved.slots[0].item.item, saved.slots[0].item.count), (2001, 5));
        assert!(world.saved(id).await.inventory.is_empty());
        let seen = zone_barrier(&mut bot, entity).await;
        assert!(
            !seen
                .iter()
                .any(|msg| matches!(msg, ServerMessage::InventoryUpdate(update)
                if update.reason == InventoryReason::Mall)),
            "{seen:?}"
        );
        world.end().await;
    }
}

/// MCS-060: the opening checks (disabled, a stall, a trade) and its effect (the browse closes
/// before `MallOpen`); MCS-061 through MSG-086: an offer outside its dates is not offered or
/// sold, a changed price refreshes first, no points, too heavy, a purchase to the bag with the
/// offer's state and expiry, the account limit; MCS-064: the session ends silently by
/// `MallClose`, with `busy` on an NPC menu, a trade, a stall or a browse, with `unavailable`
/// when a reload turns the mall off, silently at logout and with `dead` at death.
#[tokio::test]
async fn mcs_060_064_order_quote_limits_dates_and_session_end() {
    let _timed = Timed::start("mcs_060_064");
    let settings = "[stall]\nbrowsers_max = 1";
    let enabled = mall_content(None, MENUS, settings, OFFERS).build();
    let disabled = shop_content(
        None,
        MENUS,
        "[mall]\nenabled = false\n[stall]\nenabled = false",
        settings,
        OFFERS,
    )
    .build();
    let world = World::start(mall_content(None, MENUS, settings, OFFERS)).await;
    let id = customer(&world, "customer", "Customer", 0, vec![]).await;
    let friend = customer(&world, "friend", "Friend", 0, vec![instance(1, 0, 101, 2001, 2)]).await;
    let (mut bot, _, npcs) = arrive(&world, "customer", id).await;
    let (mut peer, other, _) = arrive(&world, "friend", friend).await;
    let npc = npcs[&1];
    let ask = |bot: &Bot, seq| bot.mall_request(MallRequest { seq }).unwrap();
    let reload = async |release: &super::release::Release| {
        replace_content(&world._release, release);
        world.server().reload_profile().await.unwrap();
    };

    reload(&disabled).await;
    ask(&bot, 1);
    result(&mut bot, 1, ItemCode::Unavailable).await;
    buy(&bot, 2, 999, 0);
    result(&mut bot, 2, ItemCode::Unavailable).await;
    bot.stall_open(StallOpen { seq: 100 }).unwrap();
    result(&mut bot, 100, ItemCode::Unavailable).await;
    reload(&enabled).await;
    buy(&bot, 3, 999, 0);
    result(&mut bot, 3, ItemCode::WrongState).await;

    bot.stall_open(StallOpen { seq: 101 }).unwrap();
    result(&mut bot, 101, ItemCode::Ok).await;
    ask(&bot, 4);
    result(&mut bot, 4, ItemCode::Busy).await;
    bot.stall_close().unwrap();

    // A real stall. Its single browse slot must be released when the mall opens.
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
    let browsing = async |bot: &mut Bot| {
        message(bot, |msg| {
            matches!(msg, ServerMessage::StallContents(window)
                if window.owner == other && window.open && window.code == ItemCode::Ok)
            .then_some(())
        })
        .await;
    };
    list(&mut peer, 110).await;
    bot.stall_browse(StallBrowse {
        seq: 102,
        owner: other,
    })
    .unwrap();
    browsing(&mut bot).await;
    result(&mut bot, 102, ItemCode::Ok).await;
    test(&world, CombatTestCommand::MallTime(99)).await;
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
    // Before `from` and the hidden offer: not offered.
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
    // At `from` the offer is in the list, but it was not shown in this session.
    test(&world, CombatTestCommand::MallTime(100)).await;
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

    set_points(&world, "customer", 20).await;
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
    // At `until` the open list no longer sells it.
    test(&world, CombatTestCommand::MallTime(120)).await;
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
        matches!(msg, ServerMessage::StallPlaces(places) if places.state == StallState::None).then_some(())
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
    browsing(&mut bot).await;
    result(&mut bot, 105, ItemCode::Ok).await;
    buy(&bot, 106, 3, 1);
    result(&mut bot, 106, ItemCode::WrongState).await;
    open(&mut bot, 20).await;

    reload(&disabled).await;
    mall_closed(&mut bot, ItemCode::Unavailable).await;
    message(&mut peer, |msg| {
        matches!(msg, ServerMessage::StallPlaces(places) if places.state == StallState::None).then_some(())
    })
    .await;
    peer.stall_open(StallOpen { seq: 116 }).unwrap();
    result(&mut peer, 116, ItemCode::Unavailable).await;

    reload(&enabled).await;
    peer.stall_open(StallOpen { seq: 117 }).unwrap();
    result(&mut peer, 117, ItemCode::Ok).await;
    peer.stall_close().unwrap();
    open(&mut bot, 21).await;
    bot.logout().await.unwrap();
    // The `Disconnect` comes before the server drops the account (SES-003).
    world.released("customer").await;
    let (mut bot, entity, _) = arrive(&world, "customer", id).await;
    buy(&bot, 22, 3, 1);
    result(&mut bot, 22, ItemCode::WrongState).await;
    open(&mut bot, 23).await;
    test(&world, CombatTestCommand::Kill(entity)).await;
    mall_closed(&mut bot, ItemCode::Dead).await;
    buy(&bot, 24, 3, 1);
    result(&mut bot, 24, ItemCode::Dead).await;
    reload(&disabled).await;
    ask(&bot, 25);
    result(&mut bot, 25, ItemCode::Unavailable).await;
    drop((bot, peer));
    world.end().await;
}

/// MCS-063 and MCS-095: `mallpoints [name]` (level 1) shows the balance; `mallpoints
/// <+n|-n|n>` and `mallgive` need level 3 and are refused below it; the grants, takes and sets
/// change the balance, which an open mall hears as `MallBalance`; `mallgive` delivers an offer
/// without charging.
#[tokio::test]
async fn mcs_063_095_gm_mall_points_by_level_publish_and_deliver() {
    let _timed = Timed::start("mcs_063_095");
    let world = World::start(mall_content(None, MENUS, "[mall]\nbalance_max = 100", OFFERS)).await;
    let player_id = customer(&world, "customer", "Customer", 0, vec![]).await;
    let helper = world.account("helper", GmLevel::Helper).await;
    let helper_id = world.character(helper, Seed::new("Helper")).await;
    let manager = world.account("manager", GmLevel::Administrator).await;
    let manager_id = world.character(manager, Seed::new("Manager")).await;
    let account = account_id(&world, "customer").await;
    set_points(&world, "customer", 14).await;
    let (mut player, _, _) = arrive(&world, "customer", player_id).await;
    let (mut helper, _, _) = arrive(&world, "helper", helper_id).await;
    let (mut manager, _, _) = arrive(&world, "manager", manager_id).await;
    assert_eq!(open(&mut player, 1).await.balance, 14);

    let shown = gm(&mut helper, "mallpoints Customer").await;
    assert!(shown.contains("14"), "{shown}");
    for line in ["mallpoints +1 Customer", "mallgive 3 Customer"] {
        assert!(!gm_reply(&mut helper, line).await.ok, "{line}");
    }
    assert!(!gm_reply(&mut player, "mallpoints").await.ok);
    for (change, expected) in [
        ("+6 Customer", 20),
        ("-2 Customer", 18),
        ("11 Customer", 11),
        ("+500 Customer", 100),
        ("-999 Customer", 0),
        ("11 Customer", 11),
    ] {
        gm(&mut manager, &format!("mallpoints {change}")).await;
        balance_reply(&mut player, expected).await;
    }
    gm(&mut manager, "mallgive 3 Customer").await;
    let delivered = message(&mut player, |msg| match msg {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Mall => {
            Some(update.changes[0].inst.clone().unwrap())
        }
        _ => None,
    })
    .await;
    assert_eq!(delivered.item, 2005);
    assert_eq!(balance(&world, account).await, 11);
    drop((player, helper, manager));
    world.end().await;
}

/// MCS-063: play time grants `mall.play_points` every `mall.play_minutes` minutes in the world,
/// at most `mall.play_daily_max` a UTC day; a character keeps its unfinished minutes across a
/// relog, and the cap starts again at UTC midnight. An open mall hears each grant.
#[tokio::test]
async fn mcs_063_play_cap_across_midnight_and_relogin() {
    let _timed = Timed::start("mcs_063_play");
    let world = World::start(mall_content(
        None,
        MENUS,
        "[mall]\nplay_points = 7\nplay_minutes = 2\nplay_daily_max = 10",
        OFFERS,
    ))
    .await;
    let minute_ticks = u64::from(world.server().config().worlds[0].tick_rate_hz) * 60;
    let id = customer(&world, "customer", "Customer", 0, vec![]).await;
    let account = account_id(&world, "customer").await;
    let (mut bot, _, _) = arrive(&world, "customer", id).await;
    open(&mut bot, 1).await;
    let advance_minute = async || {
        world.tick_zone(WORLD, 1, minute_ticks + 1).await.unwrap();
        world.storage().list_accounts().unwrap().await.unwrap();
        world.tick_zone(WORLD, 1, 1).await.unwrap();
        world.storage().list_accounts().unwrap().await.unwrap();
    };
    test(&world, CombatTestCommand::MallTime(86_399)).await;
    advance_minute().await;
    assert_eq!(balance(&world, account).await, 0);
    bot.logout().await.unwrap();
    world.released("customer").await;
    // The unfinished minute is kept: one more minute after the relog completes the interval.
    let (mut bot, _, _) = arrive(&world, "customer", id).await;
    open(&mut bot, 2).await;
    advance_minute().await;
    balance_reply(&mut bot, 7).await;
    advance_minute().await;
    advance_minute().await;
    balance_reply(&mut bot, 10).await;
    advance_minute().await;
    advance_minute().await;
    assert_eq!(balance(&world, account).await, 10);

    test(&world, CombatTestCommand::MallTime(86_400)).await;
    advance_minute().await;
    advance_minute().await;
    balance_reply(&mut bot, 17).await;
    assert_eq!(balance(&world, account).await, 17);
    drop(bot);
    world.end().await;
}

/// MCS-060: `mall_open_allowed` (MCS-100) refuses with its code and detail, closing the NPC
/// menu the request came from; MCS-100's `mall_offers` gives the character's list and its price
/// at purchase time (a changed price refreshes first, MCS-061); MCS-062: a full bag is
/// `no_space`.
#[tokio::test]
async fn mcs_060_062_rule_refusal_price_change_and_full_bag() {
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
    let _timed = Timed::start("mcs_060_062");
    let world = World::start(mall_content(Some(RULES), MENUS, "[mall]", OFFERS)).await;
    let items = (0..7)
        .map(|index| {
            instance(
                1,
                index,
                (u64::from(WORLD) << 48) + 200 + u64::from(index),
                2005,
                1,
            )
        })
        .collect();
    let id = customer(&world, "customer", "Customer", 0, items).await;
    let refused = customer(&world, "refused", "Refused", 0, vec![]).await;
    set_points(&world, "customer", 33).await;
    let (mut bot, _, _) = arrive(&world, "customer", id).await;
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

    let (mut refused, _, npcs) = arrive(&world, "refused", refused).await;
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
    drop((bot, refused));
    world.end().await;
}

/// MCS-064: a zone change and a disconnection end the mall session without a message; a
/// purchase afterwards is `wrong_state`.
#[tokio::test]
async fn mcs_064_zone_transfer_and_disconnect_end_sessions_silently() {
    let _timed = Timed::start("mcs_064");
    let world = World::start(mall_content(None, MENUS, "[mall]", OFFERS)).await;
    let account = world.account("customer", GmLevel::GameMaster).await;
    let id = world.character(account, Seed::new("Customer")).await;
    let (mut bot, _, _) = arrive(&world, "customer", id).await;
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
    timeout(WATCHDOG, async {
        while world.server().zone_identity_for_test(WORLD, "Customer").is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // The account is online until the dropped session's final save; each try follows the
    // storage queue.
    let mut tries = 0;
    let mut bot = loop {
        world.storage().list_accounts().unwrap().await.unwrap();
        let mut login = world.connect().unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        match login.login("customer", PASSWORD).await.unwrap() {
            Ok(_) => {
                let ticket = login.select_server(WORLD).await.unwrap();
                let mut bot = world.connect_world(WORLD).unwrap();
                bot.hello(hello(Role::World)).await.unwrap().unwrap();
                bot.ticket(&ticket.ticket).await.unwrap();
                let entered = bot.select_character(id.0).await.unwrap();
                bot.zone_ready(entered.zone).await.unwrap();
                break bot;
            }
            Err(refused) => {
                tries += 1;
                assert!(tries < 100, "{refused:?}");
            }
        }
    };
    buy(&bot, 4, 3, 1);
    result(&mut bot, 4, ItemCode::WrongState).await;
    drop(bot);
    world.end().await;
}

/// T-MSG-70 (MSG-084): a dead character's `StallOpen`, `StallAdd`, `StallRemove`, `StallStart`,
/// `StallBrowse`, `StallBuy`, `MallRequest` and `MallBuy` are each answered once by
/// `ItemResult { dead }` with their seq, in arrival order, and nothing else; `StallClose`,
/// `StallLeave` and `MallClose` are handled as usual (no reply and no protocol error: the stall
/// closed at the death, and the `StallLeave` ends the browse the character died in, so the next
/// session check sends no closing `StallContents`); its `ChatSend { stall }` is handled as chat
/// and refused by MCS-040, so it is not echoed but counted: nothing is dropped silently.
#[tokio::test]
async fn t_msg_70_a_dead_characters_stall_and_mall_requests_are_answered_dead() {
    use cs_bot::proto::{ChatChannel, ChatSend, StallBuy, StallRemove};
    let _timed = Timed::start("t_msg_70");
    let world = World::start(mall_content(None, MENUS, "", OFFERS)).await;
    let id = customer(
        &world,
        "customer",
        "Customer",
        0,
        vec![instance(1, 0, 101, 2001, 2)],
    )
    .await;
    let friend = customer(&world, "friend", "Friend", 0, vec![instance(1, 0, 102, 2001, 2)]).await;
    let (mut bot, entity, _) = arrive(&world, "customer", id).await;
    let (mut peer, other, _) = arrive(&world, "friend", friend).await;
    let list = async |bot: &mut Bot, seq: u16, serial: u64| {
        bot.stall_open(StallOpen { seq }).unwrap();
        result(bot, seq, ItemCode::Ok).await;
        bot.stall_add(StallAdd {
            seq: seq + 1,
            place: 0,
            at: Pos { area: 1, index: 0 },
            serial,
            count: 1,
            price: 10,
        })
        .unwrap();
        result(bot, seq + 1, ItemCode::Ok).await;
        bot.stall_start(StallStart {
            seq: seq + 2,
            title: "Market".into(),
        })
        .unwrap();
        result(bot, seq + 2, ItemCode::Ok).await;
    };
    // Both have an open stall; the customer dies and its stall closes.
    list(&mut peer, 1, 102).await;
    list(&mut bot, 1, 101).await;
    test(&world, CombatTestCommand::Kill(entity)).await;
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::StallPlaces(places) if places.state == StallState::None).then_some(())
    })
    .await;
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::StallSign(sign) if sign.owner == entity && !sign.open).then_some(())
    })
    .await;
    // Alive again, it browses the peer's stall and dies browsing: the browse lasts until the next
    // session check (MCS-021).
    bot.respawn_request().unwrap();
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::Respawn(_)).then_some(())
    })
    .await;
    bot.stall_browse(StallBrowse { seq: 4, owner: other }).unwrap();
    result(&mut bot, 4, ItemCode::Ok).await;
    test(&world, CombatTestCommand::Kill(entity)).await;

    // A dead character's own zone round trips (`TargetHpRequest`) are dropped (WLD-032), so the
    // last request's reply marks the end: the zone handles the requests in arrival order.
    let requests = [
        ClientMessage::StallOpen(StallOpen { seq: 10 }),
        ClientMessage::StallAdd(StallAdd {
            seq: 11,
            place: 0,
            at: Pos { area: 1, index: 0 },
            serial: 101,
            count: 1,
            price: 10,
        }),
        ClientMessage::StallClose(cs_bot::proto::StallClose {}),
        ClientMessage::StallRemove(StallRemove { seq: 12, place: 0 }),
        ClientMessage::StallStart(StallStart {
            seq: 13,
            title: "Market".into(),
        }),
        ClientMessage::StallBrowse(StallBrowse {
            seq: 14,
            owner: other,
        }),
        ClientMessage::StallLeave(cs_bot::proto::StallLeave {}),
        ClientMessage::StallBuy(StallBuy {
            seq: 15,
            owner: other,
            place: 0,
            serial: 102,
            count: 1,
            price: 10,
            to: None,
        }),
        ClientMessage::ChatSend(ChatSend {
            channel: ChatChannel::Stall,
            to: None,
            text: "for sale".into(),
        }),
        ClientMessage::MallRequest(MallRequest { seq: 16 }),
        ClientMessage::MallClose(cs_bot::proto::MallClose {}),
        ClientMessage::MallBuy(MallBuy {
            seq: 17,
            offer: 2,
            price: 6,
        }),
    ];
    let counted = world.server().stale_world_requests();
    for request in requests {
        bot.send(request).unwrap();
    }
    let mut seen = until(
        &mut bot,
        |msg| matches!(msg, ServerMessage::ItemResult(result) if result.seq == 17),
    )
    .await;
    seen.extend(session_barrier(&mut bot).await);
    // The stall line is dropped and counted (MCS-040): the only request of the batch counted.
    assert_eq!(world.server().stale_world_requests(), counted + 1);
    let results: Vec<_> = seen
        .iter()
        .filter_map(|msg| match msg {
            ServerMessage::ItemResult(result) => Some((result.seq, result.code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        (10..=17).map(|seq| (seq, ItemCode::Dead)).collect::<Vec<_>>()
    );
    assert!(
        !seen.iter().any(|msg| matches!(
            msg,
            ServerMessage::StallPlaces(_)
                | ServerMessage::StallContents(_)
                | ServerMessage::StallSign(_)
                | ServerMessage::MallOpen(_)
                | ServerMessage::MallClosed(_)
                | ServerMessage::MallBalance(_)
                | ServerMessage::InventoryUpdate(_)
                | ServerMessage::ChatReceive(_)
                | ServerMessage::ChatFail(_)
        )),
        "{seen:?}"
    );
    // The browse ended at `StallLeave`: a second of session checks sends no closing contents,
    // and the connection is still open.
    let hz = u64::from(world.server().config().worlds[0].tick_rate_hz);
    world.tick_zone(WORLD, 1, hz + 1).await.unwrap();
    let checked = session_barrier(&mut bot).await;
    assert!(
        !checked
            .iter()
            .any(|msg| matches!(msg, ServerMessage::StallContents(_))),
        "{checked:?}"
    );
    // Nothing changed hands: the peer saw only the customer's stall close at the death.
    message(&mut peer, |msg| {
        matches!(msg, ServerMessage::StallSign(sign) if sign.owner == entity && !sign.open).then_some(())
    })
    .await;
    assert!(!zone_barrier(&mut peer, other).await.iter().any(|msg| matches!(
        msg,
        ServerMessage::InventoryUpdate(_) | ServerMessage::StallPlaces(_)
    )),);
    drop((bot, peer));
    world.end().await;
}

/// MSG-082 (T-MSG-69's order): item, stall and mall requests share one `seq` space, which wraps,
/// and one arrival order: each request carrying a `seq` gets exactly one `ItemResult` with it, in
/// the order sent, whatever its range (the mall's storage reads included); `StallClose` and
/// `MallClose` get none.
#[tokio::test]
async fn msg_082_item_stall_and_mall_requests_share_one_seq_space_and_arrival_order() {
    use cs_bot::proto::{ItemMove, MallClose, StallClose, StallRemove};
    let _timed = Timed::start("msg_082");
    let world = World::start(mall_content(None, MENUS, "[stall]", OFFERS)).await;
    let id = customer(
        &world,
        "customer",
        "Customer",
        0,
        vec![instance(1, 0, 101, 2001, 3), instance(1, 1, 102, 2004, 1)],
    )
    .await;
    set_points(&world, "customer", 20).await;
    let (mut bot, _, _) = arrive(&world, "customer", id).await;
    let at = |index| Pos { area: 1, index };
    let shift = |seq, serial, to| {
        ClientMessage::ItemMove(ItemMove {
            seq,
            from: at(0),
            to: at(to),
            serial,
            count: 1,
        })
    };
    let mall_buy = |seq, offer, price| ClientMessage::MallBuy(MallBuy { seq, offer, price });
    let requests = [
        shift(65530, 101, 5),
        ClientMessage::StallOpen(StallOpen { seq: 65531 }),
        ClientMessage::StallAdd(StallAdd {
            seq: 65532,
            place: 0,
            at: at(0),
            serial: 101,
            count: 2,
            price: 5,
        }),
        ClientMessage::MallRequest(MallRequest { seq: 65533 }),
        shift(65534, 101, 6),
        ClientMessage::StallRemove(StallRemove { seq: 65535, place: 0 }),
        ClientMessage::StallClose(StallClose {}),
        ClientMessage::MallRequest(MallRequest { seq: 0 }),
        mall_buy(1, 3, 1),
        mall_buy(2, 2, 6),
        ClientMessage::MallClose(MallClose {}),
        mall_buy(3, 3, 1),
        shift(4, 999, 7),
    ];
    for request in requests {
        bot.send(request).unwrap();
    }
    let mut seen = until(
        &mut bot,
        |msg| matches!(msg, ServerMessage::ItemResult(result) if result.seq == 4),
    )
    .await;
    seen.extend(session_barrier(&mut bot).await);
    let results: Vec<_> = seen
        .iter()
        .filter_map(|msg| match msg {
            ServerMessage::ItemResult(result) => Some((result.seq, result.code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        [
            (65530, ItemCode::Ok),
            (65531, ItemCode::Ok),
            (65532, ItemCode::Ok),
            // The stall is setting up: no mall, and its listed item stays put.
            (65533, ItemCode::Busy),
            (65534, ItemCode::Busy),
            (65535, ItemCode::Ok),
            (0, ItemCode::Ok),
            (1, ItemCode::Ok),
            (2, ItemCode::TooHeavy),
            (3, ItemCode::WrongState),
            (4, ItemCode::Stale),
        ]
    );
    // The mall opened after the stall closed, and its purchase was paid before the next result.
    let opened = seen
        .iter()
        .position(|msg| matches!(msg, ServerMessage::MallOpen(_)))
        .unwrap();
    let ok = |seq| {
        seen.iter()
            .position(|msg| matches!(msg, ServerMessage::ItemResult(result) if result.seq == seq))
            .unwrap()
    };
    assert!(ok(65535) < opened && opened < ok(0), "{seen:#?}");
    drop(bot);
    world.end().await;
}

/// Every message in `seen`, in order: the stall and mall messages and results with what MSG-086
/// orders them by, anything else by its name, so that nothing slips between them unseen.
fn market_kinds(seen: &[ServerMessage]) -> Vec<String> {
    seen.iter()
        .map(|msg| match msg {
            ServerMessage::StallPlaces(places) => {
                format!("places {:?} {}", places.state, places.places.len())
            }
            ServerMessage::StallSign(sign) => format!("sign {} {:?}", sign.open, sign.board),
            ServerMessage::StallContents(contents) => format!(
                "contents {} {:?} {}",
                contents.open,
                contents.code,
                contents.places.len()
            ),
            ServerMessage::StallSold(sold) => format!("sold {} {}", sold.item, sold.count),
            ServerMessage::InventoryUpdate(update) => format!("inventory {:?}", update.reason),
            ServerMessage::MallOpen(_) => "mall open".to_owned(),
            ServerMessage::MallBalance(balance) => format!("balance {}", balance.balance),
            ServerMessage::MallClosed(closed) => format!("mall closed {:?}", closed.code),
            ServerMessage::ItemResult(result) => format!("result {} {:?}", result.seq, result.code),
            other => {
                let text = format!("{other:?}");
                text.split('(').next().unwrap_or_default().to_owned()
            }
        })
        .collect()
}

/// The messages `bot` was sent up to the `ItemResult` of `seq`, and through a zone round trip
/// after it.
async fn through(bot: &mut Bot, entity: EntityId, seq: u16) -> Vec<String> {
    let mut seen = until(
        bot,
        |msg| matches!(msg, ServerMessage::ItemResult(result) if result.seq == seq),
    )
    .await;
    seen.extend(zone_barrier(bot, entity).await);
    market_kinds(&seen)
}

/// The messages `bot` was sent up to a zone round trip.
async fn quiet(bot: &mut Bot, entity: EntityId) -> Vec<String> {
    market_kinds(&zone_barrier(bot, entity).await)
}

/// T-MSG-72 (MSG-086): the whole message order of each request, as MSG-086 words it, for every
/// player concerned. `StallOpen`, `StallAdd`: `StallPlaces` then the result; `StallStart`:
/// `StallPlaces`, `StallSign`, the result, the sign to the players near by. `StallBrowse`: the
/// contents then `ok`; refused, only the result. `StallBuy`: the buyer `InventoryUpdate { stall
/// }` and its result, the owner `InventoryUpdate { stall }`, `StallPlaces` and `StallSold`, then
/// fresh contents to each browser (the buyer included) and the changed sign to everyone near by.
/// A `price_changed` and a stale buy: fresh contents to the buyer, then its result, and nothing to
/// anyone else. `MallRequest`: `MallOpen` then `ok`; `MallBuy`: `InventoryUpdate { mall }`,
/// `MallBalance`, the result; a mall `price_changed`: the current `MallOpen` then the result.
#[tokio::test]
async fn t_msg_72_stall_and_mall_replies_match_the_message_orders() {
    use cs_bot::proto::StallBuy;
    let _timed = Timed::start("t_msg_72");
    let world = World::start(mall_content(None, MENUS, "", OFFERS)).await;
    let seller = customer(&world, "seller", "Seller", 0, vec![instance(1, 0, 101, 2001, 5)]).await;
    let buyer = customer(&world, "buyer", "Buyer", 60, vec![]).await;
    let second = customer(&world, "second", "Second", 60, vec![]).await;
    let shopper = customer(&world, "shopper", "Shopper", 0, vec![]).await;
    set_points(&world, "shopper", 20).await;
    let (mut owner, owner_id, _) = arrive(&world, "seller", seller).await;
    let (mut buying, buyer_id, _) = arrive(&world, "buyer", buyer).await;
    let (mut browsing, second_id, _) = arrive(&world, "second", second).await;
    let (mut mall, shopper_id, _) = arrive(&world, "shopper", shopper).await;
    // The arrivals' spawns, before the orders are captured.
    for (bot, entity) in [
        (&mut owner, owner_id),
        (&mut buying, buyer_id),
        (&mut browsing, second_id),
        (&mut mall, shopper_id),
    ] {
        zone_barrier(bot, entity).await;
    }
    let add = |seq, place, count| StallAdd {
        seq,
        place,
        at: Pos { area: 1, index: 0 },
        serial: 101,
        count,
        price: 10,
    };

    // Open and two adds: the owner's places, then the result; nobody else hears of them.
    owner.stall_open(StallOpen { seq: 1 }).unwrap();
    assert_eq!(
        through(&mut owner, owner_id, 1).await,
        ["places SettingUp 0", "result 1 Ok"]
    );
    owner.stall_add(add(2, 0, 1)).unwrap();
    assert_eq!(
        through(&mut owner, owner_id, 2).await,
        ["places SettingUp 1", "result 2 Ok"]
    );
    owner.stall_add(add(3, 1, 2)).unwrap();
    assert_eq!(
        through(&mut owner, owner_id, 3).await,
        ["places SettingUp 2", "result 3 Ok"]
    );
    assert_eq!(quiet(&mut buying, buyer_id).await, Vec::<String>::new());
    // Start: places, the sign, the result; the sign to the others near by.
    owner
        .stall_start(StallStart {
            seq: 4,
            title: "Orders".into(),
        })
        .unwrap();
    let open_sign = "sign true [2001, 2001, 0, 0]";
    assert_eq!(
        through(&mut owner, owner_id, 4).await,
        ["places Open 2", open_sign, "result 4 Ok"]
    );
    for (bot, entity) in [
        (&mut buying, buyer_id),
        (&mut browsing, second_id),
        (&mut mall, shopper_id),
    ] {
        assert_eq!(quiet(bot, entity).await, [open_sign]);
    }

    // Browse: the contents, then the result; a refused browse only its result.
    browsing
        .stall_browse(StallBrowse {
            seq: 1,
            owner: shopper_id,
        })
        .unwrap();
    assert_eq!(
        through(&mut browsing, second_id, 1).await,
        ["result 1 WrongState"]
    );
    for (seq, bot, entity) in [(2, &mut browsing, second_id), (1, &mut buying, buyer_id)] {
        bot.stall_browse(StallBrowse { seq, owner: owner_id }).unwrap();
        assert_eq!(
            through(bot, entity, seq).await,
            ["contents true Ok 2", &format!("result {seq} Ok")]
        );
    }

    // A buy emptying place 0: the buyer's update and result, then the contents and the changed
    // sign; the owner's update, places and sale, then the sign; the second browser's contents,
    // then the sign; the shopper only the sign.
    let listing = |seq, place, price| StallBuy {
        seq,
        owner: owner_id,
        place,
        serial: 101,
        count: 1,
        price,
        to: None,
    };
    buying.stall_buy(listing(2, 0, 10)).unwrap();
    let sold_sign = "sign true [0, 2001, 0, 0]";
    assert_eq!(
        through(&mut buying, buyer_id, 2).await,
        ["inventory Stall", "result 2 Ok", "contents true Ok 1", sold_sign]
    );
    assert_eq!(
        quiet(&mut owner, owner_id).await,
        ["inventory Stall", "places Open 1", "sold 2001 1", sold_sign]
    );
    assert_eq!(
        quiet(&mut browsing, second_id).await,
        ["contents true Ok 1", sold_sign]
    );
    assert_eq!(quiet(&mut mall, shopper_id).await, [sold_sign]);

    // A changed unit price and a stale listing: fresh contents to the buyer, then its result;
    // nothing to anyone else.
    buying.stall_buy(listing(3, 1, 11)).unwrap();
    assert_eq!(
        through(&mut buying, buyer_id, 3).await,
        ["contents true Ok 1", "result 3 PriceChanged"]
    );
    buying.stall_buy(listing(4, 0, 10)).unwrap();
    assert_eq!(
        through(&mut buying, buyer_id, 4).await,
        ["contents true Ok 1", "result 4 Stale"]
    );
    assert_eq!(quiet(&mut owner, owner_id).await, Vec::<String>::new());
    assert_eq!(quiet(&mut browsing, second_id).await, Vec::<String>::new());

    // The mall: the open, then the result; a purchase's update, balance, then the result; a
    // stale price the current open, then the result.
    mall.mall_request(MallRequest { seq: 1 }).unwrap();
    assert_eq!(
        through(&mut mall, shopper_id, 1).await,
        ["mall open", "result 1 Ok"]
    );
    buy(&mall, 2, 3, 1);
    assert_eq!(
        through(&mut mall, shopper_id, 2).await,
        ["inventory Mall", "balance 19", "result 2 Ok"]
    );
    buy(&mall, 3, 3, 2);
    assert_eq!(
        through(&mut mall, shopper_id, 3).await,
        ["mall open", "result 3 PriceChanged"]
    );
    drop((owner, buying, browsing, mall));
    world.end().await;
}
