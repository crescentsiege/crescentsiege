use super::*;

#[path = "mall.rs"]
mod mall;
use crate::network_support::{item_storage_barrier, zone_barrier};
use cs_bot::proto::{
    Interact, NpcMenuChoice, NpcWindow, NpcWindowClose, Repair, ShopBuy, ShopOpen, ShopSell,
};

const AREAS: &str = r#"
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
"#;

const ITEMS: &str = r#"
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
id = 2002
name = 'items.bound'
flags = ['no_sell', 'no_repair']
durability_max = 100
[[row]]
id = 2003
name = 'items.restricted'
durability_max = 100
[[row]]
id = 2004
name = 'items.refund'
price = 400
stack_max = 2
[[row]]
id = 2005
name = 'items.luxury'
price = 1000
"#;

const MENUS: &str = r#"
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
"#;

const SHOPS: &str = r#"
[[row]]
id = 1
pages = 3
page_size = 4
grant_state = 1
grant_lifetime = 30
[[row]]
id = 2
buys = false
[[row]]
id = 3
currency = 1
"#;

const LISTINGS: &str = r#"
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
shop = 1
item = 1001
page = 0
place = 2
[[row]]
shop = 1
item = 2005
page = 0
place = 3
[[row]]
shop = 1
item = 2004
page = 1
place = 0
"#;

const NPCS: &str = r#"
[[row]]
id = 1
[[row]]
id = 2
[[row]]
id = 3
[[row]]
id = 4
[[row]]
id = 5
[[row]]
id = 6
kind = 'monster'
nation = 2
"#;

const COMBAT: &str = r#"
[[row]]
id = 1
aggression = 'peaceful'
menu = 1
shop = 1
service = 1
repair_percent = 150
[[row]]
id = 2
aggression = 'peaceful'
shop = 1
[[row]]
id = 3
aggression = 'peaceful'
service = 1
[[row]]
id = 4
aggression = 'peaceful'
[[row]]
id = 5
aggression = 'peaceful'
shop = 3
[[row]]
id = 6
aggression = 'aggressive'
shop = 1
"#;

const SPAWNS: &str = r#"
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
[[spawn]]
template = 3
position = [6.0, 0.0, 4.0]
heading = 0.0
[[spawn]]
template = 4
position = [5.0, 0.0, 4.0]
heading = 0.0
[[spawn]]
template = 5
position = [6.0, 0.0, 6.0]
heading = 0.0
[[spawn]]
template = 6
position = [7.0, 0.0, 5.0]
heading = 0.0
"#;

fn release_shop(rules: Option<&str>, listings: &str) -> super::super::super::BuiltRelease {
    release_shop_with_tables(rules, SHOPS, listings, SPAWNS)
}

fn release_shop_with_tables(
    rules: Option<&str>,
    shops: &str,
    listings: &str,
    spawns: &str,
) -> super::super::super::BuiltRelease {
    release_shop_with_profiles(rules, shops, listings, spawns, [])
}

fn release_shop_with_profiles<const N: usize>(
    rules: Option<&str>,
    shops: &str,
    listings: &str,
    spawns: &str,
    profiles: [(&str, &'static str, &str); N],
) -> super::super::super::BuiltRelease {
    release_shop_with_assets(rules, shops, listings, spawns, profiles, [])
}

fn release_shop_with_assets<const N: usize, const M: usize>(
    rules: Option<&str>,
    shops: &str,
    listings: &str,
    spawns: &str,
    profiles: [(&str, &'static str, &str); N],
    assets: [(&'static str, &str); M],
) -> super::super::super::BuiltRelease {
    let mut groups = vec!["looks", "npc", "items"];
    groups.extend(profiles.iter().map(|(group, _, _)| *group));
    let manifest = format!(
        r#"
name = "synthetic"
version = "1.0.0"
profile_api = "1.0"
[parts]
values = {groups:?}
"#
    );
    let mut extra_files = BTreeMap::from([
        ("tables/inventory_areas.toml", AREAS),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", ITEMS),
        (
            "tables/item_states.toml",
            "[[row]]\nid=1\nkey='bought'\nflags=['no_sell']",
        ),
        ("tables/npc_templates.toml", NPCS),
        ("tables/npc_combat.toml", COMBAT),
        ("tables/npc_menus.toml", MENUS),
        (
            "tables/item_services.toml",
            "[[row]]\nid = 1\nkey = 'service_base'\n[[row]]\nid = 2\nkey = 'service_other'",
        ),
        ("tables/shops.toml", shops),
        ("tables/shop_items.toml", listings),
        ("zones/synthetic.cszsrv", spawns),
        ("zones/synthetic-second.cszsrv", SPAWNS),
        ("profile/rules/regen.luau", super::super::super::NO_REGEN),
        ("profile/profile.toml", manifest.as_str()),
        ("profile/npc.toml", "talk_action = 19"),
        (
            "profile/items.toml",
            r#"
durability_look_bands = [40]
[inventory]
capacity = 9
money_max = 100
[npc]
window_range = 3
[repair]
cannot_when = 'number = 2003'
"#,
        ),
    ]);
    extra_files.extend(profiles.into_iter().map(|(_, file, settings)| (file, settings)));
    extra_files.extend(assets);
    if let Some(script) = rules {
        extra_files.insert("profile/rules/shop.luau", script);
    }
    build_synthetic_release(ReleaseOverrides {
        extra_files,
        asset_roles: BTreeMap::from([
            ("tables/shops.cstbl", cs_pack_core::Role::Server),
            ("tables/mall_offers.cstbl", cs_pack_core::Role::Server),
            ("tables/shop_items.cstbl", cs_pack_core::Role::Server),
        ]),
        ..Default::default()
    })
}

fn customer(
    db: &SqliteStorage,
    account: &str,
    name: &str,
    zone: u16,
    money: u64,
    items: Vec<InventorySlot>,
) -> CharId {
    db.create_character(&NewCharacter {
        account_id: db.get_account_by_name(account).unwrap().unwrap().id,
        world: WORLD,
        slot: 0,
        name: name.to_owned(),
        nation: 1,
        race: 1,
        class: 1,
        appearance: vec![],
        state: CharacterState {
            zone,
            position: [6.0, 0.0, 4.0],
            hp: 100,
            money,
            inventory: items.into(),
            ..Default::default()
        },
    })
    .unwrap()
    .id
}

async fn arrive(
    server: &Server,
    tls: BotTls,
    account: &str,
    id: CharId,
) -> (Bot, EntityId, BTreeMap<u32, EntityId>) {
    let (bot, start, entry) = timeout(WAIT, async {
        let mut bot = world_session(server, tls, account).await;
        let start = bot.select_character(id.0).await.unwrap();
        let entry = bot.zone_ready(start.zone).await.unwrap();
        (bot, start, entry)
    })
    .await
    .expect("customer did not enter the shop test zone");
    item_storage_barrier(server).await;
    (
        bot,
        start.entity,
        entry.npcs().map(|npc| (npc.template, npc.id)).collect(),
    )
}

fn interact(bot: &Bot, npc: EntityId) {
    bot.send(ClientMessage::Interact(Interact { target: npc }))
        .unwrap();
}

fn choose(bot: &Bot, npc: EntityId, menu: u16, choice: u8) {
    bot.send(ClientMessage::NpcMenuChoice(NpcMenuChoice { npc, menu, choice }))
        .unwrap();
}

fn close(bot: &Bot, npc: EntityId, window: NpcWindow) {
    bot.send(ClientMessage::NpcWindowClose(NpcWindowClose {
        npc,
        window,
        code: None,
        detail: None,
    }))
    .unwrap();
}

async fn menu(bot: &mut Bot, npc: EntityId, expected: u16) {
    let menu = message(bot, |msg| match msg {
        ServerMessage::NpcMenu(menu) => Some(menu),
        _ => None,
    })
    .await;
    assert_eq!((menu.npc, menu.menu), (npc, expected));
}

async fn window_closed(bot: &mut Bot, npc: EntityId, window: NpcWindow, code: Option<ItemCode>) {
    let close = message(bot, |msg| match msg {
        ServerMessage::NpcWindowClose(close) => Some(close),
        _ => None,
    })
    .await;
    assert_eq!((close.npc, close.window, close.code), (npc, window, code));
}

async fn quote(bot: &mut Bot) -> ShopOpen {
    message(bot, |msg| match msg {
        ServerMessage::ShopOpen(open) => Some(open),
        _ => None,
    })
    .await
}

async fn menu_storage(bot: &mut Bot, npc: EntityId) -> cs_bot::proto::StorageOpen {
    interact(bot, npc);
    menu(bot, npc, 1).await;
    choose(bot, npc, 1, 3);
    let open = message(bot, |msg| match msg {
        ServerMessage::StorageOpen(open) => Some(Ok(open)),
        ServerMessage::NpcWindowClose(close) => Some(Err(close)),
        _ => None,
    })
    .await
    .unwrap();
    assert_eq!((open.npc, open.area, open.size), (npc, 2, 8));
    open
}

fn buy(bot: &Bot, order: ShopBuy) {
    bot.send(ClientMessage::ShopBuy(order)).unwrap();
}

fn order(npc: EntityId) -> ShopBuy {
    ShopBuy {
        seq: 1,
        npc,
        shop: 1,
        item: 2001,
        count: 1,
        to: None,
        price: 7,
        page: 0,
        place: 1,
    }
}

fn damaged(area: u8, index: u16, serial: u64, item: u32) -> InventorySlot {
    let mut slot = instance(area, index, serial, item, 1);
    slot.item.durability = if item == 1001 { 0 } else { 60 };
    slot
}

#[tokio::test]
async fn msg_003_interact_survives_zone_entered_and_transfer_loading() {
    let spawns = format!(
        "{SPAWNS}\n[[warp]]\nid = 1\ntrigger = {{ circle = [6.5, 4.0, 0.15] }}\n\
         to_zone = 2\nto_position = [6.0, 0.0, 4.0]\n"
    );
    let release = release_shop_with_tables(None, SHOPS, LISTINGS, &spawns);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["observer", "customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let observer = customer(&db, "observer", "Observer", 1, 50, Vec::new());
    let id = customer(&db, "customer", "Customer", 1, 50, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (_observer, _, npcs) = arrive(&server, tls.clone(), "observer", observer).await;
    let mut bot = world_session(&server, tls, "customer").await;
    let entry = bot.select_character(id.0).await.unwrap();
    let merchant = npcs[&2];
    let arrived = timeout(WAIT, bot.zone_ready(entry.zone)).await.unwrap().unwrap();
    assert_eq!(arrived.entered.zone, 1);

    let order_before_open = order(merchant);
    let seq = order_before_open.seq;
    buy(&bot, order_before_open);
    result(&mut bot, seq, ItemCode::WrongState).await;

    // An auto-talk merchant with a shop and no menu opens the shop directly from 1 m.
    interact(&bot, merchant);
    let shop = quote(&mut bot).await;
    assert_eq!((shop.npc, shop.shop), (merchant, 1));

    bot.move_input(MoveInput {
        seq: 1,
        tick: u32::MAX,
        position: [6.4, 0.0, 4.0],
        heading: entry.heading,
        mode: MoveMode::Walk,
        speed: None,
    })
    .unwrap();
    let change = message(&mut bot, |msg| match msg {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    let before = server.stale_world_requests();
    interact(&bot, merchant);
    buy(&bot, order(merchant));
    super::super::await_stale_count(&server, before + 2).await;
    assert_eq!(server.stale_world_requests(), before + 2);
    assert_eq!(change.zone, 2);
    let arrived = timeout(WAIT, bot.zone_ready(change.zone)).await.unwrap().unwrap();
    let next_merchant = arrived.npcs().find(|npc| npc.template == 2).unwrap();
    interact(&bot, next_merchant.id);
    assert_eq!(quote(&mut bot).await.npc, next_merchant.id);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_08_menu_dispatch_and_single_window() {
    let release = release_shop(None, LISTINGS);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(
        &db,
        "customer",
        "Customer",
        1,
        50,
        vec![instance(1, 0, 201, 2004, 1)],
    );
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entity, npcs) = arrive(&server, tls, "customer", id).await;
    let npc = npcs[&1];
    interact(&bot, npcs[&6]);
    zone_barrier(&mut bot, entity, |msg| matches!(msg, ServerMessage::ShopOpen(_))).await;
    interact(&bot, npcs[&4]);
    let action = message(&mut bot, |msg| match msg {
        ServerMessage::EntityAction(action) => Some(action),
        _ => None,
    })
    .await;
    assert_eq!((action.id, action.action, action.target), (npcs[&4], 19, None));
    interact(&bot, npc);
    menu(&mut bot, npc, 1).await;
    choose(&bot, npc, 2, 0);
    window_closed(&mut bot, npc, NpcWindow::Menu, Some(ItemCode::WrongState)).await;
    choose(&bot, npc, 1, 5);
    menu(&mut bot, npc, 2).await;
    choose(&bot, npc, 2, 0);
    assert_eq!(quote(&mut bot).await.shop, 2);
    bot.send(ClientMessage::ShopSell(ShopSell {
        seq: 21,
        npc,
        at: pos((1, 0)),
        serial: 201,
        count: 1,
        price: 100,
    }))
    .unwrap();
    result(&mut bot, 21, ItemCode::WrongState).await;

    interact(&bot, npc);
    window_closed(&mut bot, npc, NpcWindow::Shop, None).await;
    menu(&mut bot, npc, 1).await;
    close(&bot, npc, NpcWindow::Shop);
    choose(&bot, npc, 1, 2);
    let repair = message(&mut bot, |msg| match msg {
        ServerMessage::RepairOpen(open) => Some(open),
        _ => None,
    })
    .await;
    assert_eq!((repair.npc, repair.price_percent), (npc, 150));
    interact(&bot, npcs[&2]);
    window_closed(&mut bot, npc, NpcWindow::Repair, None).await;
    assert_eq!(quote(&mut bot).await.npc, npcs[&2]);
    close(&bot, npcs[&2], NpcWindow::Shop);
    buy(&bot, order(npcs[&2]));
    result(&mut bot, 1, ItemCode::WrongState).await;

    for index in [0, 6, 8] {
        interact(&bot, npc);
        menu(&mut bot, npc, 1).await;
        choose(&bot, npc, 1, index);
        window_closed(&mut bot, npc, NpcWindow::Menu, Some(ItemCode::NotAllowed)).await;
    }

    let storage = menu_storage(&mut bot, npc).await;
    assert!(storage.slots.is_empty());
    close(&bot, npc, NpcWindow::Menu);
    move_item(&bot, 2, 201, (1, 0), (storage.area, 4), 0);
    let deposit = result(&mut bot, 2, ItemCode::Ok).await;
    assert!(deposit.inventory[0].changes[0].inst.is_none());
    let stored = deposit.storage.unwrap();
    assert_eq!(
        (stored.slots[0].pos.clone(), stored.slots[0].inst.serial),
        (pos((storage.area, 4)), 201)
    );

    move_item(&bot, 3, 201, (storage.area, 4), (1, 1), 0);
    let withdrawal = result(&mut bot, 3, ItemCode::Ok).await;
    assert!(withdrawal.storage.unwrap().slots.is_empty());
    let returned = &withdrawal.inventory[0].changes[0];
    assert_eq!(returned.pos, pos((1, 1)));
    assert_eq!(returned.inst.as_ref().unwrap().serial, 201);

    interact(&bot, npcs[&2]);
    window_closed(&mut bot, npc, NpcWindow::Storage, None).await;
    assert_eq!(quote(&mut bot).await.npc, npcs[&2]);
    move_item(&bot, 4, 201, (1, 1), (storage.area, 4), 0);
    result(&mut bot, 4, ItemCode::WrongState).await;

    menu_service(&mut bot, npc).await;
    choose(&bot, npc, 1, 1);
    window_closed(&mut bot, npc, NpcWindow::Menu, Some(ItemCode::WrongState)).await;
    interact(&bot, npcs[&2]);
    window_closed(&mut bot, npc, NpcWindow::Service, None).await;
    assert_eq!(quote(&mut bot).await.npc, npcs[&2]);

    interact(&bot, npc);
    menu(&mut bot, npc, 1).await;
    choose(&bot, npc, 1, 7);
    window_closed(&mut bot, npc, NpcWindow::Menu, None).await;

    interact(&bot, npcs[&3]);
    service_open(&mut bot, npcs[&3], 1).await;
    interact(&bot, npcs[&5]);
    window_closed(&mut bot, npcs[&5], NpcWindow::Shop, Some(ItemCode::Unavailable)).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_08_buy_order_quotes_and_t_isv_04_limits() {
    // Both purchases must have identical instance metadata for the free-place merge.
    let permanent_grants = SHOPS.replace("grant_lifetime = 30", "grant_lifetime = 0");
    let release = release_shop_with_tables(
        Some(
            r#"
return {
    shop_tax = function(c, s)
        assert(s.id == 1)
        return 20
    end,
    shop_entries = function(s, c)
        if c.name == "Invalid" then return {s.entries[1], s.entries[1]} end
        local entries = {}
        for _, row in s.entries do
            if row.place ~= 3 then table.insert(entries, row) end
        end
        table.insert(entries, {shop=s.id, item=2005, page=1, place=1, restock=0})
        return entries
    end,
    buy_price = function(c, item, row, tax)
        assert(row.currency == 0 and row.item == item.id and tax == 20)
        if row.page == 1 and row.place == 1 then error("use the default price") end
        return math.floor((row.price or item.price) * (100 + tax) / 100)
    end,
}
"#,
        ),
        &permanent_grants,
        LISTINGS,
        SPAWNS,
    );
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["buyer", "invalid"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(&db, "buyer", "Buyer", 1, 50, vec![instance(1, 0, 101, 2004, 1)]);
    let invalid = customer(&db, "invalid", "Invalid", 1, 50, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, npcs) = arrive(&server, tls.clone(), "buyer", id).await;
    let (mut invalid, _, _) = arrive(&server, tls, "invalid", invalid).await;
    interact(&invalid, npcs[&2]);
    window_closed(
        &mut invalid,
        npcs[&2],
        NpcWindow::Shop,
        Some(ItemCode::Unavailable),
    )
    .await;
    let npc = npcs[&2];
    let base = order(npc);
    buy(
        &bot,
        ShopBuy {
            to: Some(pos((1, 8))),
            ..base.clone()
        },
    );
    result(&mut bot, 1, ItemCode::Stale).await;
    buy(
        &bot,
        ShopBuy {
            seq: 2,
            count: 0,
            ..base.clone()
        },
    );
    result(&mut bot, 2, ItemCode::WrongState).await;
    interact(&bot, npc);
    let shop = quote(&mut bot).await;
    assert_eq!((shop.pages, shop.page_size, shop.tax_percent), (3, 4, 20));
    assert_eq!(shop.grant.as_ref().map(|g| (g.state, g.lifetime)), Some((1, 0)));
    assert!(shop.entries.iter().all(|e| e.page < 2));
    assert_eq!(
        shop.entries
            .iter()
            .find(|e| e.page == 0 && e.place == 1)
            .unwrap()
            .price,
        8
    );

    for (request, code) in [
        (
            ShopBuy {
                seq: 3,
                count: 0,
                item: 2004,
                ..base.clone()
            },
            ItemCode::NotAllowed,
        ),
        (
            ShopBuy {
                seq: 4,
                page: 2,
                ..base.clone()
            },
            ItemCode::NotAllowed,
        ),
        (
            ShopBuy {
                seq: 5,
                place: 3,
                item: 2005,
                ..base.clone()
            },
            ItemCode::NotAllowed,
        ),
        (
            ShopBuy {
                seq: 6,
                place: 0,
                count: 9,
                ..base.clone()
            },
            ItemCode::NotAllowed,
        ),
        (
            ShopBuy {
                seq: 7,
                place: 0,
                count: 2,
                ..base.clone()
            },
            ItemCode::Unavailable,
        ),
        (
            ShopBuy {
                seq: 8,
                to: Some(pos((1, 0))),
                ..base.clone()
            },
            ItemCode::PriceChanged,
        ),
    ] {
        buy(&bot, request.clone());
        result(&mut bot, request.seq, code).await;
    }
    assert_eq!(quote(&mut bot).await, shop);
    for (request, code) in [
        (
            ShopBuy {
                seq: 9,
                to: Some(pos((1, 0))),
                count: 8,
                price: 8,
                ..base.clone()
            },
            ItemCode::NoSpace,
        ),
        (
            ShopBuy {
                seq: 10,
                count: 7,
                price: 8,
                ..base.clone()
            },
            ItemCode::TooHeavy,
        ),
        (
            ShopBuy {
                seq: 11,
                page: 1,
                item: 2005,
                price: 1200,
                ..base.clone()
            },
            ItemCode::NotEnoughMoney,
        ),
    ] {
        buy(&bot, request.clone());
        result(&mut bot, request.seq, code).await;
    }

    buy(
        &bot,
        ShopBuy {
            seq: 12,
            count: 2,
            price: 8,
            to: Some(pos((1, 1))),
            ..base.clone()
        },
    );
    let update = message(&mut bot, |msg| match msg {
        ServerMessage::InventoryUpdate(update) => Some(update),
        ServerMessage::ItemResult(result) => panic!("result preceded inventory: {result:?}"),
        _ => None,
    })
    .await;
    assert_eq!(
        (update.reason, update.money, update.weight.unwrap().weight),
        (InventoryReason::Buy, Some(34), 4)
    );
    let bought = update.changes[0].inst.as_ref().unwrap();
    assert_eq!((bought.count, bought.state), (2, 1));
    assert_eq!(bought.expires, None);
    let refreshed = quote(&mut bot).await;
    assert_eq!(refreshed.entries[0].stock, Some(1));
    assert_eq!(refreshed.entries[1].stock, Some(6));
    result(&mut bot, 12, ItemCode::Ok).await;

    buy(
        &bot,
        ShopBuy {
            seq: 13,
            count: 1,
            price: 8,
            ..base.clone()
        },
    );
    let change = result(&mut bot, 13, ItemCode::Ok).await;
    let mut purchases = change
        .inventory
        .iter()
        .filter(|update| update.reason == InventoryReason::Buy);
    let update = purchases
        .next()
        .expect("missing purchase update before ItemResult");
    assert!(purchases.next().is_none(), "duplicate purchase update");
    assert_eq!(update.money, Some(26));
    let [slot] = update.changes.as_slice() else {
        panic!("expected the merged stack, got {:?}", update.changes);
    };
    let merged = slot.inst.as_ref().unwrap();
    assert_eq!(slot.pos, pos((1, 1)));
    assert_eq!((merged.serial, merged.count), (bought.serial, 3));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_16_rules_see_character_id_and_live_carried_money() {
    let release = release_shop(
        Some(
            r#"
local function character_number(character)
    assert(type(character.character_id) == "string")
    return tonumber(character.character_id)
end

return {
    derive_stats = function(character)
        return {hp_max = 100 + character.money + character_number(character), mp_max = 50,
                attack_interval = 1.5, attack_reach = 2, values = {}}
    end,
    carry_capacity = function(character)
        return character.money + character_number(character)
    end,
    buy_price = function(character)
        return math.floor(character.money / 5) + character_number(character)
    end,
}
"#,
        ),
        LISTINGS,
    );
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["buyer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let starting_money = 50;
    let id = customer(&db, "buyer", "Buyer", 1, starting_money, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entry) = timeout(WAIT, async {
        let mut bot = world_session(&server, tls, "buyer").await;
        let start = bot.select_character(id.0).await.unwrap();
        assert_eq!(u64::from(start.self_state.hp_max), 100 + starting_money + id.0);
        let entry = bot.zone_ready(start.zone).await.unwrap();
        (bot, entry)
    })
    .await
    .unwrap();
    let npc = entry.npcs().find(|npc| npc.template == 2).unwrap().id;
    let inventory = entry.inventory.unwrap();
    assert_eq!(inventory.money, starting_money);
    assert_eq!(u64::from(inventory.capacity), starting_money + id.0);
    // Admission queued the world's initial serial reservation (ISV-013); the purchase needs a new serial and is
    // answered `busy` until it lands (engine #43, the #32 pattern).
    item_storage_barrier(&server).await;

    interact(&bot, npc);
    let price_of_stack = |shop: ShopOpen| {
        shop.entries
            .into_iter()
            .find(|entry| (entry.page, entry.place) == (0, 1))
            .unwrap()
            .price
    };
    let price = price_of_stack(quote(&mut bot).await);
    assert_eq!(price, starting_money / 5 + id.0);
    buy(&bot, ShopBuy { price, ..order(npc) });
    let update = message(&mut bot, |msg| match msg {
        ServerMessage::InventoryUpdate(update) => Some(update),
        ServerMessage::ItemResult(result) => panic!("result preceded inventory: {result:?}"),
        _ => None,
    })
    .await;
    let remaining = starting_money - price;
    assert_eq!(update.money, Some(remaining));
    assert_eq!(u64::from(update.weight.unwrap().capacity), remaining + id.0);
    assert_eq!(price_of_stack(quote(&mut bot).await), remaining / 5 + id.0);
    result(&mut bot, 1, ItemCode::Ok).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_08_shared_stock_race() {
    // The race proves exactly one buyer can take the last unit, even if either request is delayed.
    let listings = LISTINGS.replacen("restock = 1", "restock = 0", 1);
    let release = release_shop(None, &listings);
    let (_work, _, config, tls) = fixture(&release);
    let storage_path = config.storage.path.clone();
    seed(&config, &["first", "second"]);
    let db = SqliteStorage::open_default(&storage_path).unwrap();
    let first = customer(&db, "first", "First", 1, 50, Vec::new());
    let second = customer(&db, "second", "Second", 2, 50, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut a, _, npcs) = arrive(&server, tls.clone(), "first", first).await;
    let (mut b, _, other_zone) = arrive(&server, tls, "second", second).await;
    interact(&a, npcs[&2]);
    assert_eq!(quote(&mut a).await.entries[0].stock, Some(1));
    interact(&b, other_zone[&1]);
    menu(&mut b, other_zone[&1], 1).await;
    choose(&b, other_zone[&1], 1, 1);
    assert_eq!(quote(&mut b).await.entries[0].stock, Some(1));

    buy(
        &a,
        ShopBuy {
            place: 0,
            price: 12,
            ..order(npcs[&2])
        },
    );
    buy(
        &b,
        ShopBuy {
            place: 0,
            price: 12,
            ..order(other_zone[&1])
        },
    );
    async fn race_result(bot: &mut Bot) -> (ItemCode, Option<u64>, bool) {
        let mut money = None;
        let mut depleted = false;
        message(bot, |msg| {
            match msg {
                ServerMessage::InventoryUpdate(update) => money = update.money,
                ServerMessage::ShopOpen(shop) => depleted = shop.entries[0].stock == Some(0),
                ServerMessage::ItemResult(result) => {
                    assert_eq!(result.seq, 1);
                    return Some((result.code, money, depleted));
                }
                _ => {}
            }
            None
        })
        .await
    }
    let (a_result, b_result) = tokio::join!(race_result(&mut a), race_result(&mut b));
    assert!(matches!(
        (a_result, b_result),
        ((ItemCode::Ok, Some(38), true), (ItemCode::Unavailable, None, _))
            | ((ItemCode::Unavailable, None, _), (ItemCode::Ok, Some(38), true))
    ));
    for (bot, (_, _, depleted)) in [(&mut a, a_result), (&mut b, b_result)] {
        if !depleted {
            assert_eq!(quote(bot).await.entries[0].stock, Some(0));
        }
    }
    server.shutdown().await.unwrap();

    let db = SqliteStorage::open_default(&storage_path).unwrap();
    let first = db.load_character(first).unwrap().unwrap().state;
    let second = db.load_character(second).unwrap().unwrap().state;
    assert_eq!(first.money + second.money, 88);
    assert_eq!(first.inventory.len() + second.inventory.len(), 1);
    drop(db);
    let db = rusqlite::Connection::open(storage_path).unwrap();
    let logged: u32 = db
        .query_row(
            "SELECT count(*) FROM item_log WHERE kind='buy' AND money=12",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(logged, 1);
}

#[tokio::test]
async fn t_isv_08_refill_updates_open_shop_windows() {
    let release = release_shop(None, LISTINGS);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["first", "second"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let first = customer(&db, "first", "First", 1, 50, Vec::new());
    let second = customer(&db, "second", "Second", 2, 50, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut buyer, _, npcs) = arrive(&server, tls.clone(), "first", first).await;
    let (mut observer, _, remote_npcs) = arrive(&server, tls, "second", second).await;
    interact(&buyer, npcs[&2]);
    let initial = quote(&mut buyer).await;
    assert_eq!(initial.entries[0].stock, Some(1));
    assert_eq!(
        initial.grant.map(|grant| (grant.state, grant.lifetime)),
        Some((1, 30))
    );
    let remote = remote_npcs[&1];
    interact(&observer, remote);
    menu(&mut observer, remote, 1).await;
    choose(&observer, remote, 1, 1);
    assert_eq!(quote(&mut observer).await.entries[0].stock, Some(1));

    buy(
        &buyer,
        ShopBuy {
            place: 0,
            price: 12,
            ..order(npcs[&2])
        },
    );
    let bought = result(&mut buyer, 1, ItemCode::Ok).await;
    assert_eq!(bought.inventory[0].money, Some(38));
    let grant = bought.inventory[0].changes[0].inst.as_ref().unwrap();
    assert_eq!(grant.state, 1);
    assert!(grant.expires.is_some());
    for bot in [&mut buyer, &mut observer] {
        let refilled = message(bot, |msg| match msg {
            ServerMessage::ShopOpen(open) if open.entries[0].stock == Some(1) => Some(open),
            _ => None,
        })
        .await;
        assert_eq!(refilled.entries[1].stock, Some(8));
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_08_sale_repair_and_t_isv_04_money_bounds() {
    let release = release_shop(
        Some(
            r#"
return {
    derive_stats = function(c)
        local weapon = c.equipment.right_hand
        return {hp_max = weapon and 100 + weapon.durability or 100, mp_max=20,
            attack_interval=1, attack_reach=2, values={}}
    end,
    sell_price = function(c, item, instance)
        return item.id == 2004 and 9 or 0
    end,
    repair_price = function(c, item, instance, percent)
        assert(item.durability_max == 100 and instance.durability == 0 and percent == 150)
        return 100
    end,
}
"#,
        ),
        LISTINGS,
    );
    let (_work, _, config, tls) = fixture(&release);
    let storage_path = config.storage.path.clone();
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&storage_path).unwrap();
    let mut state_bound = instance(1, 1, 103, 2004, 1);
    state_bound.item.state = 1;
    let id = customer(
        &db,
        "customer",
        "Customer",
        1,
        82,
        vec![
            damaged(0, 0, 101, 1001),
            damaged(1, 0, 102, 2002),
            state_bound,
            damaged(1, 2, 104, 2003),
            instance(1, 3, 105, 2004, 2),
            instance(3, 0, 106, 2004, 1),
            instance(1, 4, 107, 2004, 1),
            instance(1, 5, 108, 2001, 4),
        ],
    );
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, npcs) = arrive(&server, tls, "customer", id).await;
    let npc = npcs[&1];
    let sell = |bot: &Bot, seq, at, serial, count, price| {
        bot.send(ClientMessage::ShopSell(ShopSell {
            seq,
            npc,
            at: pos(at),
            serial,
            count,
            price,
        }))
        .unwrap();
    };
    let repair = |bot: &Bot, seq, at, serial, price| {
        bot.send(ClientMessage::Repair(Repair {
            seq,
            npc,
            at: pos(at),
            serial,
            price,
        }))
        .unwrap();
    };
    interact(&bot, npc);
    menu(&mut bot, npc, 1).await;
    choose(&bot, npc, 1, 1);
    quote(&mut bot).await;
    for (seq, at, serial, count, price, code) in [
        (1, (1, 0), 999, 1, 0, ItemCode::Stale),
        (2, (1, 0), 102, 1, 0, ItemCode::NotAllowed),
        (3, (1, 1), 103, 1, 0, ItemCode::NotAllowed),
        (4, (3, 0), 106, 1, 9, ItemCode::NotAllowed),
        (5, (1, 3), 105, 3, 9, ItemCode::Stale),
        (6, (1, 3), 105, 0, 9, ItemCode::NotAllowed),
        (7, (1, 3), 105, 2, 8, ItemCode::PriceChanged),
    ] {
        sell(&bot, seq, at, serial, count, price);
        result(&mut bot, seq, code).await;
    }
    sell(&bot, 8, (1, 3), 105, 2, 9);
    let sold = result(&mut bot, 8, ItemCode::Ok).await;
    assert_eq!(sold.inventory[0].reason, InventoryReason::Sell);
    assert_eq!(sold.inventory[0].money, Some(100));
    assert!(sold.inventory[0].changes[0].inst.is_none());
    sell(&bot, 9, (1, 4), 107, 1, 9);
    result(&mut bot, 9, ItemCode::MoneyLimit).await;
    repair(&bot, 10, (0, 0), 101, 100);
    result(&mut bot, 10, ItemCode::WrongState).await;

    interact(&bot, npc);
    window_closed(&mut bot, npc, NpcWindow::Shop, None).await;
    menu(&mut bot, npc, 1).await;
    choose(&bot, npc, 1, 2);
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::RepairOpen(_)).then_some(())
    })
    .await;
    for (seq, at, serial, price, code) in [
        (11, (0, 0), 999, 100, ItemCode::Stale),
        (12, (1, 0), 102, 100, ItemCode::NotAllowed),
        (13, (1, 2), 104, 100, ItemCode::NotAllowed),
        (14, (1, 4), 107, 100, ItemCode::NotAllowed),
        (15, (0, 0), 101, 99, ItemCode::PriceChanged),
    ] {
        repair(&bot, seq, at, serial, price);
        result(&mut bot, seq, code).await;
    }
    repair(&bot, 16, (0, 0), 101, 100);
    let fixed = result(&mut bot, 16, ItemCode::Ok).await;
    assert_eq!(fixed.stats.unwrap().hp_max, 200);
    assert_eq!(fixed.inventory[0].money, Some(0));
    assert_eq!(fixed.inventory[0].reason, InventoryReason::Repair);
    assert_eq!(
        fixed.inventory[0].changes[0].inst.as_ref().unwrap().durability,
        100
    );
    assert!(fixed.looks.unwrap().wear.is_none());
    repair(&bot, 17, (0, 0), 101, 100);
    result(&mut bot, 17, ItemCode::NotAllowed).await;
    server.shutdown().await.unwrap();

    let db = rusqlite::Connection::open(storage_path).unwrap();
    for (kind, money) in [("sell", 18), ("repair", 100)] {
        let logged: i64 = db
            .query_row("SELECT money FROM item_log WHERE kind=?1", [kind], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(logged, money);
    }
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_isv_08_range_death_and_common_checks() {
    use crate::network_support::session_barrier;
    use cs_bot::proto::{
        MoneyMove, MoneyPlace, TradeAnswer, TradeAsk, TradeCancel, TradeOffer, TradePhase, TradeReason,
    };
    use cs_server::server::{CombatTestCommand, CombatTestReply};

    let release = release_shop(None, LISTINGS);
    let (_work, _, mut config, tls) = fixture(&release);
    config.manual_zone_ticks_for_test = true;
    seed(&config, &["customer", "partner"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(&db, "customer", "Customer", 1, 38, vec![damaged(0, 0, 101, 1001)]);
    let partner = customer(&db, "partner", "Partner", 1, 20, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entity, npcs) = arrive(&server, tls.clone(), "customer", id).await;
    let (mut partner_bot, _, _) = arrive(&server, tls, "partner", partner).await;
    let npc = npcs[&1];
    let test = async |command| {
        timeout(WAIT, server.test_combat(WORLD, 1, command))
            .await
            .expect("zone did not process the shop test command")
            .unwrap()
    };
    interact(&bot, npc);
    menu(&mut bot, npc, 1).await;
    choose(&bot, npc, 1, 2);
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::RepairOpen(_)).then_some(())
    })
    .await;
    // Price = ceil(51 * 150 / 100 / 2) = 39.
    bot.send(ClientMessage::Repair(Repair {
        seq: 1,
        npc,
        at: pos((0, 0)),
        serial: 101,
        price: 39,
    }))
    .unwrap();
    result(&mut bot, 1, ItemCode::NotEnoughMoney).await;
    assert!(matches!(
        test(CombatTestCommand::MoveNpc(npc, [20.0, 0.0, 4.0])).await,
        CombatTestReply::Applied
    ));
    test(CombatTestCommand::AdvanceTicks(25)).await;
    window_closed(&mut bot, npc, NpcWindow::Repair, Some(ItemCode::TooFar)).await;
    assert!(matches!(
        test(CombatTestCommand::MoveNpc(npc, [6.0, 0.0, 5.0])).await,
        CombatTestReply::Applied
    ));
    interact(&bot, npc);
    menu(&mut bot, npc, 1).await;
    assert!(matches!(
        test(CombatTestCommand::MoveNpc(npc, [20.0, 0.0, 4.0])).await,
        CombatTestReply::Applied
    ));
    choose(&bot, npc, 1, 1);
    window_closed(&mut bot, npc, NpcWindow::Menu, Some(ItemCode::TooFar)).await;
    let interaction_reply = |msg: &ServerMessage| {
        matches!(
            msg,
            ServerMessage::NpcMenu(_)
                | ServerMessage::ShopOpen(_)
                | ServerMessage::NpcWindowClose(_)
                | ServerMessage::EntityAction(_)
        )
    };
    interact(&bot, npc);
    zone_barrier(&mut bot, entity, interaction_reply).await;
    let no_window = npcs[&4];
    assert!(matches!(
        test(CombatTestCommand::DespawnNpc(no_window)).await,
        CombatTestReply::Applied
    ));
    interact(&bot, no_window);
    zone_barrier(&mut bot, entity, interaction_reply).await;

    let shop = npcs[&2];
    interact(&bot, shop);
    quote(&mut bot).await;
    assert!(matches!(
        test(CombatTestCommand::MoveNpc(shop, [20.0, 0.0, 4.0])).await,
        CombatTestReply::Applied
    ));
    buy(
        &bot,
        ShopBuy {
            seq: 2,
            count: 0,
            ..order(shop)
        },
    );
    window_closed(&mut bot, shop, NpcWindow::Shop, Some(ItemCode::TooFar)).await;
    result(&mut bot, 2, ItemCode::TooFar).await;
    assert!(matches!(
        test(CombatTestCommand::MoveNpc(shop, [7.0, 0.0, 4.0])).await,
        CombatTestReply::Applied
    ));
    interact(&bot, shop);
    quote(&mut bot).await;
    partner_bot
        .send(ClientMessage::TradeAsk(TradeAsk { target: entity }))
        .unwrap();
    message(&mut partner_bot, |msg| match msg {
        ServerMessage::TradeState(state) => {
            assert_eq!(
                (state.state, state.reason),
                (TradePhase::None, Some(TradeReason::Busy))
            );
            Some(())
        }
        _ => None,
    })
    .await;
    close(&bot, shop, NpcWindow::Shop);
    // A world request from this connection establishes that the preceding close was processed.
    buy(
        &bot,
        ShopBuy {
            seq: 5,
            ..order(shop)
        },
    );
    result(&mut bot, 5, ItemCode::WrongState).await;

    partner_bot
        .send(ClientMessage::TradeAsk(TradeAsk { target: entity }))
        .unwrap();
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    // An invitation can already be waiting when the player opens an NPC window.
    interact(&bot, shop);
    quote(&mut bot).await;
    bot.send(ClientMessage::TradeAnswer(TradeAnswer { accept: true }))
        .unwrap();
    window_closed(&mut bot, shop, NpcWindow::Shop, Some(ItemCode::Trading)).await;
    message(&mut bot, |msg| match msg {
        ServerMessage::TradeState(state) if state.state == TradePhase::Open => Some(()),
        _ => None,
    })
    .await;
    buy(
        &bot,
        ShopBuy {
            seq: 6,
            to: Some(pos((1, 0))),
            count: 0,
            ..order(shop)
        },
    );
    result(&mut bot, 6, ItemCode::Trading).await;
    bot.send(ClientMessage::TradeCancel(TradeCancel {})).unwrap();
    message(&mut bot, |msg| match msg {
        ServerMessage::TradeState(state) if state.state == TradePhase::None => Some(()),
        _ => None,
    })
    .await;

    interact(&bot, shop);
    quote(&mut bot).await;
    test(CombatTestCommand::ItemRestrictions {
        entity,
        locked: Some(ItemPlace { area: 1, index: 0 }),
    })
    .await;
    buy(
        &bot,
        ShopBuy {
            seq: 7,
            to: Some(pos((1, 0))),
            count: 0,
            ..order(shop)
        },
    );
    result(&mut bot, 7, ItemCode::Busy).await;
    test(CombatTestCommand::ItemRestrictions { entity, locked: None }).await;
    assert!(matches!(
        test(CombatTestCommand::Kill(entity)).await,
        CombatTestReply::Applied
    ));
    window_closed(&mut bot, shop, NpcWindow::Shop, Some(ItemCode::Dead)).await;
    interact(&bot, shop);
    session_barrier(&mut bot, interaction_reply).await;
    buy(
        &bot,
        ShopBuy {
            seq: 3,
            to: Some(pos((1, 8))),
            ..order(shop)
        },
    );
    result(&mut bot, 3, ItemCode::Stale).await;
    buy(
        &bot,
        ShopBuy {
            seq: 4,
            ..order(shop)
        },
    );
    result(&mut bot, 4, ItemCode::Dead).await;
    choose(&bot, npc, 1, 1);
    window_closed(&mut bot, npc, NpcWindow::Menu, Some(ItemCode::Dead)).await;
    bot.send(ClientMessage::TradeOffer(TradeOffer {
        seq: 8,
        at: pos((0, 0)),
        serial: 101,
        count: 0,
    }))
    .unwrap();
    result(&mut bot, 8, ItemCode::Dead).await;
    bot.send(ClientMessage::MoneyMove(MoneyMove {
        seq: 9,
        from: MoneyPlace::Carried,
        to: MoneyPlace::Trade,
        amount: 1,
    }))
    .unwrap();
    result(&mut bot, 9, ItemCode::Dead).await;
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_isv_08_storage_menu_range_and_death() {
    use cs_server::server::{CombatTestCommand, CombatTestReply};

    let release = release_shop(None, LISTINGS);
    let (_work, _, mut config, tls) = fixture(&release);
    config.manual_zone_ticks_for_test = true;
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(
        &db,
        "customer",
        "Customer",
        1,
        20,
        vec![instance(1, 0, 201, 2004, 1)],
    );
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entity, npcs) = arrive(&server, tls, "customer", id).await;
    let npc = npcs[&1];
    let test = async |command| {
        timeout(WAIT, server.test_combat(WORLD, 1, command))
            .await
            .expect("zone did not process the storage-menu test command")
            .unwrap()
    };

    let storage = menu_storage(&mut bot, npc).await;
    assert!(matches!(
        test(CombatTestCommand::MoveNpc(npc, [20.0, 0.0, 4.0])).await,
        CombatTestReply::Applied
    ));
    test(CombatTestCommand::AdvanceTicks(25)).await;
    window_closed(&mut bot, npc, NpcWindow::Storage, Some(ItemCode::TooFar)).await;
    move_item(&bot, 1, 201, (1, 0), (storage.area, 0), 0);
    result(&mut bot, 1, ItemCode::WrongState).await;

    assert!(matches!(
        test(CombatTestCommand::MoveNpc(npc, [6.0, 0.0, 5.0])).await,
        CombatTestReply::Applied
    ));
    menu_storage(&mut bot, npc).await;
    test(CombatTestCommand::Kill(entity)).await;
    window_closed(&mut bot, npc, NpcWindow::Storage, Some(ItemCode::Dead)).await;
    move_item(&bot, 2, 201, (1, 0), (storage.area, 0), 0);
    result(&mut bot, 2, ItemCode::Dead).await;
    server.shutdown().await.unwrap();
}

async fn service_open(bot: &mut Bot, npc: EntityId, service: u16) {
    message(bot, |msg| match msg {
        ServerMessage::ServiceOpen(open) => {
            assert_eq!((open.npc, open.service), (npc, service));
            Some(())
        }
        _ => None,
    })
    .await;
}

async fn menu_service(bot: &mut Bot, npc: EntityId) {
    interact(bot, npc);
    menu(bot, npc, 1).await;
    choose(bot, npc, 1, 4);
    service_open(bot, npc, 2).await;
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_isv_08_service_menu_range_and_death() {
    use cs_bot::proto::{ServiceAction, ServiceRequest};
    use cs_server::server::CombatTestCommand;

    let release = release_shop(None, LISTINGS);
    let (_work, _, mut config, tls) = fixture(&release);
    config.manual_zone_ticks_for_test = true;
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(&db, "customer", "Customer", 1, 20, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entity, npcs) = arrive(&server, tls, "customer", id).await;
    let npc = npcs[&1];
    let test = async |command| {
        timeout(WAIT, server.test_combat(WORLD, 1, command))
            .await
            .expect("zone did not process the service-menu test command")
            .unwrap()
    };

    menu_service(&mut bot, npc).await;
    test(CombatTestCommand::MoveNpc(npc, [20.0, 0.0, 4.0])).await;
    test(CombatTestCommand::AdvanceTicks(25)).await;
    window_closed(&mut bot, npc, NpcWindow::Service, Some(ItemCode::TooFar)).await;
    for (seq, code) in [(1, ItemCode::WrongState), (2, ItemCode::Dead)] {
        if code == ItemCode::Dead {
            test(CombatTestCommand::MoveNpc(npc, [6.0, 0.0, 5.0])).await;
            menu_service(&mut bot, npc).await;
            test(CombatTestCommand::Kill(entity)).await;
            window_closed(&mut bot, npc, NpcWindow::Service, Some(ItemCode::Dead)).await;
        }
        bot.send(ClientMessage::ServiceRequest(ServiceRequest {
            seq,
            npc,
            service: 2,
            action: ServiceAction::Perform,
            inputs: Vec::new(),
            text: None,
        }))
        .unwrap();
        message(&mut bot, |msg| match msg {
            ServerMessage::ServiceResult(reply) => {
                assert_eq!((reply.seq, reply.code, reply.outcome), (seq, code, 0));
                Some(())
            }
            _ => None,
        })
        .await;
    }
    server.shutdown().await.unwrap();
}

/// T-MSG-13, MSG-022: a storage move waits on its SQLite commit. The requests sent behind it are
/// handled after it, in arrival order, and each gets exactly one reply with its `seq`, after its
/// updates. A refused `LootTake` for a gone bundle gets `LootClosed` then `ItemResult`.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_msg_13_each_request_gets_one_reply_in_arrival_order_behind_a_pending_write() {
    use crate::network_support::{burst_replies, item_class_reply};
    use cs_bot::proto::{
        ItemDrop, LootCloseReason, MoneyMove, MoneyPlace, ServiceAction, ServiceRequest, TradeOffer,
    };

    let release = release_shop(None, LISTINGS);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(
        &db,
        "customer",
        "Customer",
        1,
        50,
        vec![
            instance(1, 0, 201, 2004, 1),
            instance(1, 1, 202, 2001, 3),
            instance(1, 3, 203, 2004, 1),
            instance(1, 4, 204, 2005, 1),
        ],
    );
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, npcs) = arrive(&server, tls, "customer", id).await;
    let npc = npcs[&1];
    menu_storage(&mut bot, npc).await;
    let transfers = async |hold| {
        timeout(WAIT, server.test_item_transfers(WORLD, 1, id, hold))
            .await
            .expect("zone did not answer the transfer probe")
    };
    assert_eq!(transfers(Some(true)).await, Some((false, false)));

    // The storage move's commit is held, so its reply cannot be sent yet.
    move_item(&bot, 1, 201, (1, 0), (2, 0), 0);
    timeout(WAIT, async {
        while transfers(None).await != Some((true, false)) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("storage move did not start its commit");

    // Every other request kind, accepted and refused, queued behind the pending write. Player
    // drops are off by default (`ground.player_drop`, ISV-035).
    move_item(&bot, 2, 202, (1, 1), (1, 2), 2);
    move_item(&bot, 3, 999, (1, 3), (1, 5), 0);
    bot.destroy_item(ItemDestroy {
        seq: 4,
        at: pos((1, 3)),
        serial: 203,
        count: 0,
    })
    .unwrap();
    use_item(&bot, 5, 204, (1, 4));
    bot.move_money(MoneyMove {
        seq: 6,
        from: MoneyPlace::Carried,
        to: MoneyPlace::Storage,
        amount: 5,
    })
    .unwrap();
    bot.take_loot(7, EntityId::MAX, None).unwrap();
    buy(&bot, ShopBuy { seq: 8, ..order(npc) });
    bot.send(ClientMessage::ShopSell(ShopSell {
        seq: 9,
        npc,
        at: pos((1, 1)),
        serial: 202,
        count: 1,
        price: 0,
    }))
    .unwrap();
    bot.send(ClientMessage::Repair(Repair {
        seq: 10,
        npc,
        at: pos((1, 4)),
        serial: 204,
        price: 0,
    }))
    .unwrap();
    bot.offer_trade(TradeOffer {
        seq: 11,
        at: pos((1, 4)),
        serial: 204,
        count: 0,
    })
    .unwrap();
    bot.spend_stat_point(SpendStatPoint {
        seq: 12,
        stat: 40,
        points: 1,
    })
    .unwrap();
    bot.send(ClientMessage::ServiceRequest(ServiceRequest {
        seq: 13,
        npc,
        service: 2,
        action: ServiceAction::Perform,
        inputs: Vec::new(),
        text: None,
    }))
    .unwrap();
    bot.drop_item(ItemDrop {
        seq: 14,
        at: pos((1, 4)),
        serial: 204,
        count: 0,
    })
    .unwrap();

    assert_eq!(transfers(Some(false)).await, Some((true, false)));
    let expected = [
        (1, ItemCode::Ok),
        (2, ItemCode::Ok),
        (3, ItemCode::Stale),
        (4, ItemCode::Ok),
        (5, ItemCode::Unavailable),
        (6, ItemCode::Ok),
        (7, ItemCode::Stale),
        (8, ItemCode::WrongState),
        (9, ItemCode::WrongState),
        (10, ItemCode::WrongState),
        (11, ItemCode::WrongState),
        (12, ItemCode::NotAllowed),
        (13, ItemCode::WrongState),
        (14, ItemCode::NotAllowed),
    ];
    let replies = burst_replies(&mut bot, &expected).await;
    for ((seq, code), before) in expected.iter().zip(&replies) {
        let updates = before
            .iter()
            .filter_map(|message| match message {
                ServerMessage::InventoryUpdate(update) => Some(update.reason),
                _ => None,
            })
            .collect::<Vec<_>>();
        if *code == ItemCode::Ok {
            assert!(!updates.is_empty(), "seq {seq} has no update before its reply");
        } else {
            assert!(updates.is_empty(), "refused seq {seq} changed places: {before:?}");
        }
        let expected_updates: &[InventoryReason] = match seq {
            1 | 6 => &[InventoryReason::Storage],
            2 => &[InventoryReason::Move],
            4 => &[InventoryReason::Destroy],
            _ => &[],
        };
        assert_eq!(updates, expected_updates, "seq {seq}");
    }
    // A storage write refreshes the storage window before its reply.
    for index in [0, 5] {
        assert!(matches!(
            replies[index].last(),
            Some(ServerMessage::StorageOpen(open)) if open.npc == npc
        ));
    }
    assert!(matches!(
        replies[6].as_slice(),
        [ServerMessage::LootClosed(closed)] if closed.bundle == EntityId::MAX
            && closed.reason == LootCloseReason::Gone
    ));

    // A later response is the barrier for duplicate sequenced replies.
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |message| {
        assert!(item_class_reply(&message).is_none(), "second reply {message:?}");
        match message {
            ServerMessage::Inventory(snapshot) => Some(snapshot),
            _ => None,
        }
    })
    .await;
    let mut held = snapshot
        .slots
        .iter()
        .map(|slot| (slot.pos.area, slot.pos.index, slot.inst.serial, slot.inst.count))
        .collect::<Vec<_>>();
    held.sort_unstable();
    let split = held[1].2;
    assert_ne!(split, 202);
    assert_eq!(held, [(1, 1, 202, 1), (1, 2, split, 2), (1, 4, 204, 1)]);
    assert_eq!(snapshot.money, 45);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcs_081_mall_choice_visibility_follows_profile() {
    for (settings, expected) in [("", false), ("[mall]\nenabled = true", true)] {
        let release = release_shop_with_profiles(
            None,
            SHOPS,
            LISTINGS,
            SPAWNS,
            [("stalls", "profile/stalls.toml", settings)],
        );
        let (_work, _, config, tls) = fixture(&release);
        seed(&config, &["customer"]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let id = customer(&db, "customer", "Customer", 1, 0, vec![]);
        drop(db);
        let server = Server::start(config).await.unwrap();
        let (mut bot, _, npcs) = arrive(&server, tls, "customer", id).await;
        let npc = npcs[&1];
        interact(&bot, npc);
        menu(&mut bot, npc, 1).await;
        choose(&bot, npc, 1, 5);
        let submenu = message(&mut bot, |msg| match msg {
            ServerMessage::NpcMenu(menu) => Some(menu),
            _ => None,
        })
        .await;
        assert_eq!(
            (submenu.npc, submenu.menu, submenu.mall_shown),
            (npc, 2, Some(expected))
        );
        // The ordinary choice remains at its authored index.
        choose(&bot, npc, 2, 0);
        assert_eq!(quote(&mut bot).await.shop, 2);
        server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn map_854_preview_npc_dispatch_is_independent_of_talk() {
    use cs_bot::proto::{FeatureOpen, FeatureWindow};

    let release = release_shop_with_profiles(
        None,
        SHOPS,
        LISTINGS,
        SPAWNS,
        [(
            "item_extras_world",
            "profile/world/item_extras.toml",
            "[preview]\nnpcs = [2]",
        )],
    );
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["customer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = customer(&db, "customer", "Customer", 1, 0, vec![]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entity, npcs) = arrive(&server, tls, "customer", id).await;

    interact(&bot, npcs[&4]);
    zone_barrier(&mut bot, entity, |msg| {
        matches!(msg, ServerMessage::FeatureOpen(_))
    })
    .await;

    let npc = npcs[&2];
    interact(&bot, npc);
    let open = message(&mut bot, |msg| match msg {
        ServerMessage::FeatureOpen(open) => Some(open),
        _ => None,
    })
    .await;
    assert_eq!(
        open,
        FeatureOpen {
            window: FeatureWindow::Preview,
            npc: Some(npc),
            arg: 0,
        }
    );
    assert_eq!(quote(&mut bot).await.npc, npc);
    zone_barrier(&mut bot, entity, |msg| {
        matches!(msg, ServerMessage::FeatureOpen(_))
    })
    .await;
    server.shutdown().await.unwrap();
}
