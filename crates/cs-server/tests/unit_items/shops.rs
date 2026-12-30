//! ISV-023, ISV-030, ISV-041 (Q-2590), ISV-061, ISV-063, ISV-064, ISV-090: shops, currencies,
//! selling, repair, the durability a shop or repair session opens with and the common checks of
//! item requests.

use std::collections::BTreeMap;

use cs_bot::proto::{
    ClientMessage, Interact, InventoryReason, MoneyMove, MoneyPlace, NpcMenuChoice, NpcWindow,
    NpcWindowClose, Repair, ShopBuy, ShopOpen, ShopSell, TradeAnswer, TradeAsk, TradeCancel, TradeOffer,
    TradePhase, TradeReason,
};
use cs_storage::{ItemHoldings, ItemServiceEffects, ItemTransfer};

use super::inventory::SLOTS;
use super::*;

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
  {control='done', action='close'},
]
"#;

const SHOPS: &str = r#"
[[row]]
id = 1
pages = 3
page_size = 4
grant_state = 1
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
[[row]]
shop = 3
item = 2001
page = 0
place = 0
price = 3
"#;

const NPCS: &str = "[[row]]\nid = 1\n[[row]]\nid = 2\n[[row]]\nid = 5\n";

const COMBAT: &str = r#"
[[row]]
id = 1
aggression = 'peaceful'
menu = 1
shop = 1
repair_percent = 150
[[row]]
id = 2
aggression = 'peaceful'
shop = 1
[[row]]
id = 5
aggression = 'peaceful'
shop = 3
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
template = 5
position = [6.0, 0.0, 6.0]
heading = 0.0
"#;

const VALUES: &str = r#"
durability_look_bands = [40]
[inventory]
capacity = 9
money_max = 100
[npc]
window_range = 3
[repair]
cannot_when = 'number = 2003'
"#;

async fn shop_world(rules: Option<&str>) -> World {
    shop_world_with(rules, &[]).await
}

/// [`shop_world`] with more source files, added or replacing its own.
async fn shop_world_with(rules: Option<&str>, more: &[(&str, &str)]) -> World {
    let manifest = manifest(&["looks", "items"]);
    let mut files = vec![
        ("profile/profile.toml", manifest.as_str()),
        ("profile/items.toml", VALUES),
        ("profile/rules/regen.luau", NO_REGEN),
        ("tables/inventory_areas.toml", AREAS),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", ITEMS),
        (
            "tables/item_states.toml",
            "[[row]]\nid=1\nkey='bought'\nflags=['no_sell']",
        ),
        (
            "tables/currencies.toml",
            "[[row]]\nid=1\nkey='tokens'\nlabel='items.tokens'\nstat=45\n",
        ),
        ("tables/stats.toml", "[[row]]\nid=45\nkey='tokens'\n"),
        ("tables/npc_templates.toml", NPCS),
        ("tables/npc_combat.toml", COMBAT),
        ("tables/npc_menus.toml", MENUS),
        ("tables/shops.toml", SHOPS),
        ("tables/shop_items.toml", LISTINGS),
        ("zones/synthetic.cszsrv", SPAWNS),
    ];
    if let Some(rules) = rules {
        files.push(("profile/rules/shop.luau", rules));
    }
    files.extend_from_slice(more);
    World::start(&files).await
}

async fn arrive(world: &World, name: &str, id: CharId) -> (Bot, EntityId, BTreeMap<u32, EntityId>) {
    let (bot, entity, entry) = world.join(name, id).await;
    world.storage_barrier().await;
    (
        bot,
        entity,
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

async fn menu(bot: &mut Bot, npc: EntityId) {
    let menu = message(bot, |msg| match msg {
        ServerMessage::NpcMenu(menu) => Some(menu),
        _ => None,
    })
    .await;
    assert_eq!((menu.npc, menu.menu), (npc, 1));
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
    with_durability(
        instance(area, index, serial, item, 1),
        if item == 1001 { 0 } else { 60 },
    )
}

const BUY_RULES: &str = r#"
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
"#;

/// ISV-061 and ISV-090: `ShopOpen` lists the shop's rows as `shop_entries` changes them, with
/// the `buy_price` quote for each (called with the untaxed listing and the `shop_tax` rate),
/// the shop's pages and page size, and the remaining stock; a rule output with a repeated
/// (page, place) refuses to open the shop. A purchase is checked in ISV-062's order, each
/// refusal with its code, and the selected entry alone is priced and charged: its stock falls,
/// the bought instance carries the shop's grant state, and the buyer gets the refreshed
/// `ShopOpen` before its `ok`.
#[tokio::test]
async fn isv_061_shop_lists_rule_entries_with_quotes_and_charges_the_selected_entry() {
    let _timed = Timed::start("shop_buy");
    let world = shop_world(Some(BUY_RULES)).await;
    let id = world
        .player(Seed::new("Buyer", vec![instance(1, 0, 101, 2004, 1)]).money(50))
        .await;
    let invalid = world.player(Seed::new("Invalid", vec![]).money(50)).await;
    let (mut bot, _, npcs) = arrive(&world, "Buyer", id).await;
    let (mut invalid, _, _) = arrive(&world, "Invalid", invalid).await;
    let npc = npcs[&2];
    interact(&invalid, npc);
    window_closed(&mut invalid, npc, NpcWindow::Shop, Some(ItemCode::Unavailable)).await;

    let base = order(npc);
    // A destination that does not exist is `stale` before the session check (ISV-030).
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
            ..base.clone()
        },
    );
    result(&mut bot, 2, ItemCode::WrongState).await;

    interact(&bot, npc);
    let shop = quote(&mut bot).await;
    assert_eq!((shop.npc, shop.shop), (npc, 1));
    assert_eq!((shop.pages, shop.page_size, shop.tax_percent), (3, 4, 20));
    assert_eq!(shop.grant.as_ref().map(|g| (g.state, g.lifetime)), Some((1, 0)));
    let listed: Vec<_> = shop
        .entries
        .iter()
        .map(|e| (e.page, e.place, e.item, e.price, e.stock))
        .collect();
    assert_eq!(
        listed,
        [
            (0, 0, 2001, 14, Some(1)),
            (0, 1, 2001, 8, Some(8)),
            (0, 2, 1001, 61, None),
            (1, 0, 2004, 480, None),
            // The rule's failure for its added row falls back to the default price, with the tax.
            (1, 1, 2005, 1200, None),
        ],
        "rows in (page, place) order, the hidden row gone, the added row present"
    );

    for (request, code) in [
        // The entry at that place holds another item.
        (
            ShopBuy {
                seq: 3,
                item: 2004,
                ..base.clone()
            },
            ItemCode::NotAllowed,
        ),
        // No entry on that page, and an entry the rule hid.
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
        // A count above stack_max, then above the limited stock.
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
        // The untaxed price is not the quote.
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
    assert_eq!(
        quote(&mut bot).await,
        shop,
        "price_changed sends a fresh ShopOpen"
    );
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
        ServerMessage::ItemResult(result) => panic!("the result came before the inventory: {result:?}"),
        _ => None,
    })
    .await;
    assert_eq!(
        (update.reason, update.money, update.weight.unwrap().weight),
        (InventoryReason::Buy, Some(34), 4)
    );
    let bought = update.changes[0].inst.as_ref().unwrap();
    assert_eq!((bought.item, bought.count, bought.state), (2001, 2, 1));
    // MCS-080: the shop's grant lifetime is 0, so the bought instance does not expire.
    assert_eq!(bought.expires, None);
    let refreshed = quote(&mut bot).await;
    assert_eq!(
        refreshed.entries[0].stock,
        Some(1),
        "only the selected entry is charged"
    );
    assert_eq!(refreshed.entries[1].stock, Some(6));
    result(&mut bot, 12, ItemCode::Ok).await;
    world.end().await;
}

const TOKEN_RULES: &str = "return { buy_price = function(c, item, row, tax)
    assert(row.currency == 1 and row.shop == 3)
    return row.price
end }";

/// A buyer holding 40 money and `tokens` of the currency's stat, at the token shop's NPC with
/// the shop open.
async fn token_buyer(world: &World, tokens: i32) -> (Bot, CharId, EntityId) {
    let id = world
        .player(Seed {
            stats: vec![StatValue {
                id: 45,
                value: tokens,
            }],
            ..Seed::new("Collector", vec![]).money(40)
        })
        .await;
    let (mut bot, _, npcs) = arrive(world, "Collector", id).await;
    let npc = npcs[&5];
    interact(&bot, npc);
    let shop = quote(&mut bot).await;
    assert_eq!((shop.shop, shop.currency, shop.entries[0].price), (3, 1, 3));
    // MCS-080: a shop with neither a grant state nor a grant lifetime sends no grant.
    assert_eq!(shop.grant, None);
    (bot, id, npc)
}

fn token_order(npc: EntityId, seq: u16) -> ShopBuy {
    ShopBuy {
        seq,
        shop: 3,
        price: 3,
        place: 0,
        ..order(npc)
    }
}

/// ISV-023, ISV-061 and ISV-121: a shop priced in a currency opens with that currency and
/// passes its id to `buy_price`. Buying pays price × count from the currency's stat, not from
/// the money, and sends `SelfStats`; the stat is stored with the bought items before the
/// reply. A stat below the price answers `not_enough_money` and changes nothing.
#[tokio::test]
async fn isv_023_061_121_currency_shop_takes_the_stat_with_the_items_and_sends_self_stats() {
    let _timed = Timed::start("shop_currency");
    let world = shop_world(Some(TOKEN_RULES)).await;
    let (mut bot, id, npc) = token_buyer(&world, 5).await;
    buy(&bot, token_order(npc, 1));
    let paid = result(&mut bot, 1, ItemCode::Ok).await;
    let stats = paid.stats.expect("paying in a currency sends SelfStats");
    assert_eq!(stats.stats.iter().find(|stat| stat.id == 45).unwrap().value, 2);
    assert_eq!(paid.inventory.len(), 1);
    assert_eq!(paid.inventory[0].reason, InventoryReason::Buy);
    assert!(
        paid.inventory[0].money.is_none_or(|money| money == 40),
        "money is untouched"
    );
    // Read back through storage: the lowered stat and the item were written together.
    let stored = |state: &CharacterState| {
        (
            state.stats.clone(),
            state.money,
            state
                .inventory
                .iter()
                .map(|slot| (slot.item.item, slot.item.count))
                .collect::<Vec<_>>(),
        )
    };
    let after = (vec![StatValue { id: 45, value: 2 }], 40, vec![(2001, 1)]);
    assert_eq!(stored(&world.saved(id).await), after);

    // Two tokens left: fewer than the price. Nothing is sent, held or stored.
    buy(&bot, token_order(npc, 2));
    let refused = result(&mut bot, 2, ItemCode::NotEnoughMoney).await;
    assert!(refused.stats.is_none() && refused.inventory.is_empty());
    assert_eq!(stored(&world.saved(id).await), after);
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |msg| match msg {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    assert_eq!((snapshot.money, snapshot.slots.len()), (40, 1));
    assert_eq!(snapshot.slots[0].inst.count, 1);
    world.end().await;
}

/// Nation 1's stored treasury and fund (WAR-130), read behind every write queued before it.
async fn treasury(world: &World) -> (u64, u64) {
    let reply = world
        .storage()
        .world_request(cs_storage::world::WorldRequest::Rulers(
            cs_storage::rulers::Request::Load(WORLD),
        ))
        .unwrap()
        .await
        .unwrap();
    let cs_storage::world::WorldResponse::Rulers(snapshot) = reply else {
        panic!("{reply:?}")
    };
    snapshot
        .nations
        .get(&1)
        .map_or((0, 0), |rows| (rows.nation.treasury, rows.nation.fund))
}

/// The item-log rows of zone 1's shop purchases since the last call: (kind, item, money).
async fn shop_log(world: &World) -> Vec<(cs_storage::ItemLogKind, Option<u32>, u64)> {
    let CombatTestReply::ItemLog(rows) = world.zone(CombatTestCommand::TakeShopLog).await else {
        panic!("no item log")
    };
    rows.into_iter()
        .map(|row| (row.kind, row.item.map(|item| item.item), row.money))
        .collect()
}

/// ISV-023 (Q-1552) with ISV-061 tax: zone 1 is taxed by nation 1 at 20 %. A purchase priced
/// in a currency other than money pays no treasury share and its item-log row records money 0;
/// a money purchase in the same zone pays the share (10 % of it to the fund) and logs its price.
#[tokio::test]
async fn isv_023_currency_purchase_pays_no_tax_share_and_logs_money_0_while_money_pays_it() {
    let _timed = Timed::start("shop_currency_tax");
    let zones = String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
    .replacen("id = 1\n", "id = 1\ntax_nation = 1\n", 1);
    let manifest = manifest(&["looks", "items", "war"]);
    // The token listing costs 10: 12 with the tax, so a share would be 2 tokens' worth.
    let listings = LISTINGS.replace("price = 3\n", "price = 10\n");
    let world = shop_world_with(
        None,
        &[
            ("profile/profile.toml", &manifest),
            ("profile/war.toml", "[ruler]\ntax_max = 20\ntax_default = 20\n"),
            // The names of the creation tables below (GST-110).
            ("strings/en/nation.toml", "'nation.one' = 'One'\n"),
            ("tables/nations.toml", "[[row]]\nid = 1\nname = 'nation.one'\n"),
            ("tables/zones.toml", &zones),
            ("tables/shop_items.toml", &listings),
        ],
    )
    .await;
    let id = world
        .player(Seed {
            stats: vec![StatValue { id: 45, value: 20 }],
            ..Seed::new("Taxpayer", vec![]).money(80)
        })
        .await;
    let (mut bot, _, npcs) = arrive(&world, "Taxpayer", id).await;

    // The currency shop: quoted with the tax, paid in tokens, no share.
    interact(&bot, npcs[&5]);
    let tokens = quote(&mut bot).await;
    assert_eq!(
        (tokens.currency, tokens.tax_percent, tokens.entries[0].price),
        (1, 20, 12)
    );
    buy(
        &bot,
        ShopBuy {
            price: 12,
            ..token_order(npcs[&5], 1)
        },
    );
    let paid = result(&mut bot, 1, ItemCode::Ok).await;
    assert_eq!(
        paid.stats
            .unwrap()
            .stats
            .iter()
            .find(|stat| stat.id == 45)
            .unwrap()
            .value,
        8
    );
    assert_eq!(
        shop_log(&world).await,
        [(cs_storage::ItemLogKind::Buy, Some(2001), 0)]
    );
    assert_eq!(treasury(&world).await, (0, 0));
    assert_eq!(world.saved(id).await.money, 80);

    // A money shop in the same zone: 51 is quoted 61, and the 10 above the untaxed price is
    // the share: 1 to the fund, 9 to the treasury.
    interact(&bot, npcs[&2]);
    let money = quote(&mut bot).await;
    assert_eq!(
        (money.currency, money.tax_percent, money.entries[2].price),
        (0, 20, 61)
    );
    buy(
        &bot,
        ShopBuy {
            seq: 2,
            item: 1001,
            place: 2,
            price: 61,
            ..order(npcs[&2])
        },
    );
    result(&mut bot, 2, ItemCode::Ok).await;
    assert_eq!(
        shop_log(&world).await,
        [(cs_storage::ItemLogKind::Buy, Some(1001), 61)]
    );
    assert_eq!(treasury(&world).await, (9, 1));
    assert_eq!(world.saved(id).await.money, 19);

    // A second buyer takes two of a stack at 8 (7 untaxed): the row logs 2 x 8 and the share
    // is 2 x 1.
    let second = world.player(Seed::new("Second", vec![]).money(20)).await;
    let (mut second_bot, _, _) = arrive(&world, "Second", second).await;
    interact(&second_bot, npcs[&2]);
    quote(&mut second_bot).await;
    buy(
        &second_bot,
        ShopBuy {
            seq: 3,
            count: 2,
            price: 8,
            ..order(npcs[&2])
        },
    );
    result(&mut second_bot, 3, ItemCode::Ok).await;
    assert_eq!(
        shop_log(&world).await,
        [(cs_storage::ItemLogKind::Buy, Some(2001), 16)]
    );
    let (treasury_share, fund_share) = treasury(&world).await;
    assert_eq!(treasury_share + fund_share, 12);
    assert_eq!(world.saved(second).await.money, 4);
    world.end().await;
}

/// ISV-121: a currency purchase is one write. The buyer's stored revision is moved on behind
/// the zone's back, so the write is refused: the answer is `other`, no item or `SelfStats` is
/// sent, the buyer holds nothing, and the stored character keeps its stat and has no item.
#[tokio::test]
async fn isv_121_a_failed_currency_purchase_write_leaves_items_and_stat_unchanged() {
    let _timed = Timed::start("shop_currency_rollback");
    let world = shop_world(Some(TOKEN_RULES)).await;
    let (mut bot, id, npc) = token_buyer(&world, 5).await;
    let before = world.saved(id).await;
    world
        .storage()
        .commit_item_service(
            ItemTransfer {
                quests: Default::default(),
                characters: vec![(
                    id,
                    ItemHoldings {
                        slots: before.inventory.to_vec(),
                        money: before.money,
                        revision: before.item_revision,
                    },
                )],
                storage: None,
                log: vec![],
            },
            ItemServiceEffects::default(),
        )
        .unwrap()
        .await
        .unwrap();
    buy(&bot, token_order(npc, 1));
    let failed = result(&mut bot, 1, ItemCode::Other).await;
    assert!(failed.stats.is_none(), "a failed payment sends no SelfStats");
    assert!(failed.inventory.is_empty(), "a failed purchase changes no place");
    let after = world.saved(id).await;
    assert_eq!(after.stats, [StatValue { id: 45, value: 5 }]);
    assert_eq!((after.money, after.inventory.len()), (40, 0));
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |msg| match msg {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    assert_eq!((snapshot.money, snapshot.slots.len()), (40, 0));
    world.end().await;
}

const SALE_RULES: &str = r#"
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
"#;

/// ISV-063, ISV-064 and ISV-016: selling needs the shop session, the area's `sell` and no
/// `no_sell` on the item or its state, the `sell_price` quote, and money within `money_max`;
/// it removes the count and credits price × count. Repair needs its own session, the area's
/// `repair`, a durability maximum, no `no_repair`, `repair.cannot_when` not holding, durability
/// below the maximum and the `repair_price` quote (given the NPC's `repair_percent`); it
/// restores the maximum, takes the price, and derives stats for a worn item that was at 0.
#[tokio::test]
async fn isv_063_064_selling_and_repair_check_flags_quotes_and_money() {
    let _timed = Timed::start("sell_and_repair");
    let world = shop_world(Some(SALE_RULES)).await;
    let id = world
        .player(
            Seed::new(
                "Customer",
                vec![
                    damaged(0, 0, 101, 1001),
                    damaged(1, 0, 102, 2002),
                    with_state(instance(1, 1, 103, 2004, 1), 1),
                    damaged(1, 2, 104, 2003),
                    instance(1, 3, 105, 2004, 2),
                    instance(3, 0, 106, 2004, 1),
                    instance(1, 4, 107, 2004, 1),
                    instance(1, 5, 108, 2001, 4),
                ],
            )
            .money(82),
        )
        .await;
    let (mut bot, _, npcs) = arrive(&world, "Customer", id).await;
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
    sell(&bot, 20, (1, 3), 105, 2, 9);
    result(&mut bot, 20, ItemCode::WrongState).await;
    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 1);
    quote(&mut bot).await;
    for (seq, at, serial, count, price, code) in [
        (1, (1, 0), 999, 1, 0, ItemCode::Stale),
        // `no_sell` on the item, then on the state (ISV-016).
        (2, (1, 0), 102, 1, 0, ItemCode::NotAllowed),
        (3, (1, 1), 103, 1, 0, ItemCode::NotAllowed),
        // An area whose `sell` is false.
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
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 2);
    let open = message(&mut bot, |msg| match msg {
        ServerMessage::RepairOpen(open) => Some(open),
        _ => None,
    })
    .await;
    assert_eq!((open.npc, open.price_percent), (npc, 150));
    for (seq, at, serial, price, code) in [
        (11, (0, 0), 999, 100, ItemCode::Stale),
        // `no_repair`, `repair.cannot_when`, and an item with no durability maximum.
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
    assert_eq!(
        fixed.stats.unwrap().hp_max,
        200,
        "derive_stats ran for the worn item"
    );
    assert_eq!(fixed.inventory[0].money, Some(0));
    assert_eq!(fixed.inventory[0].reason, InventoryReason::Repair);
    assert_eq!(
        fixed.inventory[0].changes[0].inst.as_ref().unwrap().durability,
        100
    );
    // At the maximum there is nothing to repair.
    repair(&bot, 17, (0, 0), 101, 100);
    result(&mut bot, 17, ItemCode::NotAllowed).await;
    world.end().await;
}

/// ISV-064: without a `repair_price` rule the default price is used, and too little money
/// answers `not_enough_money` and repairs nothing.
#[tokio::test]
async fn isv_064_repair_without_the_money_is_refused() {
    let _timed = Timed::start("repair_money");
    let world = shop_world(None).await;
    let id = world
        .player(Seed::new("Customer", vec![damaged(0, 0, 101, 1001)]).money(38))
        .await;
    let (mut bot, _, npcs) = arrive(&world, "Customer", id).await;
    let npc = npcs[&1];
    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 2);
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::RepairOpen(_)).then_some(())
    })
    .await;
    // The default price for 51 at 150 percent with all durability lost.
    bot.send(ClientMessage::Repair(Repair {
        seq: 1,
        npc,
        at: pos((0, 0)),
        serial: 101,
        price: 39,
    }))
    .unwrap();
    result(&mut bot, 1, ItemCode::NotEnoughMoney).await;
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |msg| match msg {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    assert_eq!((snapshot.money, snapshot.slots[0].inst.durability), (38, 0));
    world.end().await;
}

/// ISV-064 (Q-2024, Q-2025): an item whose `server_durability` put it above `durability_max` is refused
/// `not_allowed` at or above the maximum, whatever price the request carries, before its price (negative there)
/// is looked at, so no money moves. Below the maximum it repairs at the default price, to the maximum.
#[tokio::test]
async fn isv_064_q2025_repair_at_or_above_the_maximum_is_refused_before_the_price() {
    let _timed = Timed::start("repair_above_maximum");
    let items = format!(
        "{ITEMS}\n[[row]]\nid = 1006\nname = 'items.lantern'\ndurability_max = 100\n\
         server_durability = 140\nprice = 51\n"
    );
    let world = shop_world_with(None, &[("tables/items.toml", &items)]).await;
    let id = world
        .player(
            Seed::new(
                "Customer",
                vec![
                    with_durability(instance(1, 0, 101, 1006, 1), 140),
                    with_durability(instance(1, 1, 102, 1006, 1), 100),
                    with_durability(instance(1, 2, 103, 1006, 1), 60),
                ],
            )
            .money(20),
        )
        .await;
    let (mut bot, _, npcs) = arrive(&world, "Customer", id).await;
    let npc = npcs[&1];
    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 2);
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::RepairOpen(_)).then_some(())
    })
    .await;
    let repair = |seq, at, serial, price| {
        ClientMessage::Repair(Repair {
            seq,
            npc,
            at: pos(at),
            serial,
            price,
        })
    };
    for (seq, at, serial, price) in [
        (1, (1, 0), 101, 0),
        (2, (1, 0), 101, 1),
        (3, (1, 0), 101, u64::MAX),
        (4, (1, 1), 102, 0),
    ] {
        bot.send(repair(seq, at, serial, price)).unwrap();
        result(&mut bot, seq, ItemCode::NotAllowed).await;
    }
    // ⌈51 × (100 − 60) ÷ 100 × 150 ÷ 100 ÷ 2⌉ = ⌈15.3⌉.
    bot.send(repair(5, (1, 2), 103, 16)).unwrap();
    let fixed = result(&mut bot, 5, ItemCode::Ok).await;
    assert_eq!(fixed.inventory[0].money, Some(4));
    assert_eq!(
        fixed.inventory[0].changes[0].inst.as_ref().unwrap().durability,
        100
    );
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |msg| match msg {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    let durability: Vec<_> = snapshot.slots.iter().map(|slot| slot.inst.durability).collect();
    assert_eq!((snapshot.money, durability), (4, vec![140, 100, 100]));
    world.end().await;
}

/// ISV-030 and ISV-090: the common checks run in order before a request's own. A place that
/// does not exist is `stale` (check 1) even for a dead character; a dead character's request
/// is answered `dead` (check 2); while a trade is open other item requests answer `trading`
/// (check 3); a locked place answers `busy` (check 4). A session-bound request out of range
/// answers `too_far` and one without its session `wrong_state`.
#[tokio::test]
async fn isv_030_090_common_checks_answer_stale_dead_trading_and_busy_in_order() {
    let _timed = Timed::start("common_checks");
    let world = shop_world(None).await;
    let id = world
        .player(Seed::new("Customer", vec![damaged(0, 0, 101, 1001)]).money(38))
        .await;
    let partner = world.player(Seed::new("Partner", vec![]).money(20)).await;
    let (mut bot, entity, npcs) = arrive(&world, "Customer", id).await;
    let (partner_bot, _, _) = arrive(&world, "Partner", partner).await;
    let shop = npcs[&2];

    buy(&bot, order(shop));
    result(&mut bot, 1, ItemCode::WrongState).await;
    interact(&bot, shop);
    quote(&mut bot).await;
    world
        .applied(CombatTestCommand::MoveNpc(shop, [20.0, 0.0, 4.0]))
        .await;
    buy(
        &bot,
        ShopBuy {
            seq: 2,
            ..order(shop)
        },
    );
    window_closed(&mut bot, shop, NpcWindow::Shop, Some(ItemCode::TooFar)).await;
    result(&mut bot, 2, ItemCode::TooFar).await;
    world
        .applied(CombatTestCommand::MoveNpc(shop, [7.0, 0.0, 4.0]))
        .await;

    // Check 3: a trade opens while the shop window is open and closes it.
    partner_bot
        .send(ClientMessage::TradeAsk(TradeAsk { target: entity }))
        .unwrap();
    message(&mut bot, |msg| {
        matches!(msg, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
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
            ..order(shop)
        },
    );
    result(&mut bot, 6, ItemCode::Trading).await;
    move_item(&bot, 7, 101, (0, 0), (1, 0), 0);
    result(&mut bot, 7, ItemCode::Trading).await;
    // Check 1 precedes check 3.
    move_item(&bot, 8, 999, (0, 0), (1, 0), 0);
    result(&mut bot, 8, ItemCode::Stale).await;
    bot.send(ClientMessage::TradeCancel(TradeCancel {})).unwrap();
    message(&mut bot, |msg| match msg {
        ServerMessage::TradeState(state) => {
            assert_eq!(
                (state.state, state.reason),
                (TradePhase::None, Some(TradeReason::Cancelled))
            );
            Some(())
        }
        _ => None,
    })
    .await;

    // Check 4: a locked place, as a source and as a destination.
    interact(&bot, shop);
    quote(&mut bot).await;
    let lock = |locked| CombatTestCommand::ItemRestrictions { entity, locked };
    world.zone(lock(Some(ItemPlace { area: 1, index: 0 }))).await;
    buy(
        &bot,
        ShopBuy {
            seq: 9,
            to: Some(pos((1, 0))),
            ..order(shop)
        },
    );
    result(&mut bot, 9, ItemCode::Busy).await;
    // A purchase whose plan leaves the locked place as it is goes ahead.
    buy(
        &bot,
        ShopBuy {
            seq: 16,
            to: Some(pos((1, 2))),
            ..order(shop)
        },
    );
    result(&mut bot, 16, ItemCode::Ok).await;
    world.zone(lock(Some(ItemPlace { area: 0, index: 0 }))).await;
    move_item(&bot, 10, 101, (0, 0), (1, 1), 0);
    result(&mut bot, 10, ItemCode::Busy).await;
    world.zone(lock(None)).await;

    // Check 2: death closes the window, and every later request is answered, never dropped.
    world.applied(CombatTestCommand::Kill(entity)).await;
    window_closed(&mut bot, shop, NpcWindow::Shop, Some(ItemCode::Dead)).await;
    buy(
        &bot,
        ShopBuy {
            seq: 11,
            to: Some(pos((1, 8))),
            ..order(shop)
        },
    );
    result(&mut bot, 11, ItemCode::Stale).await;
    buy(
        &bot,
        ShopBuy {
            seq: 12,
            ..order(shop)
        },
    );
    result(&mut bot, 12, ItemCode::Dead).await;
    bot.send(ClientMessage::TradeOffer(TradeOffer {
        seq: 13,
        at: pos((0, 0)),
        serial: 101,
        count: 0,
    }))
    .unwrap();
    result(&mut bot, 13, ItemCode::Dead).await;
    bot.send(ClientMessage::MoneyMove(MoneyMove {
        seq: 14,
        from: MoneyPlace::Carried,
        to: MoneyPlace::Trade,
        amount: 1,
    }))
    .unwrap();
    result(&mut bot, 14, ItemCode::Dead).await;
    // Unequipping is not a move between bag areas, so the dead may not do it.
    move_item(&bot, 15, 101, (0, 0), (1, 0), 0);
    result(&mut bot, 15, ItemCode::Dead).await;
    session_barrier(&mut bot, |msg| matches!(msg, ServerMessage::ItemResult(_))).await;
    world.end().await;
}

/// ISV-062: a purchase from a limited listing refreshes every open view of that shop: another
/// viewer gets a fresh `ShopOpen` with the lowered stock at the zone's next tick, and while
/// the stock is unchanged no view is sent again.
#[tokio::test]
async fn isv_062_a_purchase_refreshes_other_views_and_an_unchanged_shop_is_not_sent_again() {
    let _timed = Timed::start("shop_viewers");
    let world = shop_world(None).await;
    let buyer = world.player(Seed::new("Buyer", vec![]).money(50)).await;
    let viewer = world.player(Seed::new("Viewer", vec![]).money(50)).await;
    let (mut bot, _, npcs) = arrive(&world, "Buyer", buyer).await;
    let (mut other, other_entity, _) = arrive(&world, "Viewer", viewer).await;
    let npc = npcs[&2];
    interact(&bot, npc);
    let shop = quote(&mut bot).await;
    interact(&other, npc);
    assert_eq!(quote(&mut other).await.entries[1].stock, Some(8));
    let shop_open = |message: &ServerMessage| matches!(message, ServerMessage::ShopOpen(_));
    world.tick_zone(WORLD, 1, 3).await.unwrap();
    zone_barrier(&mut other, other_entity, shop_open).await;

    buy(
        &bot,
        ShopBuy {
            price: shop.entries[1].price,
            ..order(npc)
        },
    );
    result(&mut bot, 1, ItemCode::Ok).await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    let refreshed = quote(&mut other).await;
    assert_eq!(refreshed.entries[1].stock, Some(7));
    world.tick_zone(WORLD, 1, 3).await.unwrap();
    zone_barrier(&mut other, other_entity, shop_open).await;
    world.end().await;
}

/// ISV-061: a shop whose `shop_entries` output has a repeated (page, place) is refused, and so
/// is the refresh after a purchase: the buyer's money falls below 30, the rule then repeats a
/// row, so the window closes (`NpcWindowClose { shop, unavailable }`) and its session ends: a
/// later purchase is `wrong_state`.
#[tokio::test]
async fn isv_061_a_refresh_the_rule_refuses_closes_the_shop_session() {
    let _timed = Timed::start("shop_refused_refresh");
    let rules = "return { shop_entries = function(s, c)
        if c.money < 30 then return {s.entries[1], s.entries[1]} end
        return s.entries
    end }";
    let world = shop_world(Some(rules)).await;
    let buyer = world.player(Seed::new("Buyer", vec![]).money(50)).await;
    let (mut bot, _, npcs) = arrive(&world, "Buyer", buyer).await;
    let npc = npcs[&2];
    interact(&bot, npc);
    let shop = quote(&mut bot).await;
    let price = shop.entries[1].price;
    let purchase = ShopBuy {
        count: 3,
        price,
        ..order(npc)
    };
    buy(&bot, purchase.clone());
    window_closed(&mut bot, npc, NpcWindow::Shop, Some(ItemCode::Unavailable)).await;
    result(&mut bot, 1, ItemCode::Ok).await;
    buy(
        &bot,
        ShopBuy {
            seq: 2,
            count: 1,
            ..purchase
        },
    );
    result(&mut bot, 2, ItemCode::WrongState).await;
    world.end().await;
}

/// ISV-061 (Q-1743): table rows priced at 2^53 or more are dropped at load, and a row that
/// `shop_entries` adds is held to the rule's typed `price` (at most 2^53 − 1): a rule that adds
/// a row at 2^53 is answered with its default (the table rows), so that row is never listed and
/// never reaches `buy_price`, while a row at 2^53 − 1 is listed at that price.
#[tokio::test]
async fn isv_061_q_1743_a_rule_added_listing_of_2_53_never_reaches_buy_price() {
    let _timed = Timed::start("shop_rule_price_bound");
    let rules = "return {
        shop_entries = function(s, c)
            local entries = table.clone(s.entries)
            local price = if c.name == 'Over' then 9007199254740992 else 9007199254740991
            table.insert(entries, {shop=s.id, item=2001, page=2, place=0, price=price, restock=0})
            return entries
        end,
        buy_price = function(c, item, row, tax)
            return row.price or item.price
        end,
    }";
    let world = shop_world(Some(rules)).await;
    let added = |shop: &ShopOpen| {
        shop.entries
            .iter()
            .find(|entry| (entry.page, entry.place) == (2, 0))
            .map(|entry| (entry.item, entry.price))
    };
    for (name, listed) in [("Exact", Some((2001, (1 << 53) - 1))), ("Over", None)] {
        let character = world.player(Seed::new(name, vec![]).money(50)).await;
        let (mut bot, _, npcs) = arrive(&world, name, character).await;
        interact(&bot, npcs[&2]);
        let shop = quote(&mut bot).await;
        assert_eq!(added(&shop), listed, "{name}");
        assert_eq!(shop.entries.len(), 5 + usize::from(listed.is_some()), "{name}");
    }
    world.end().await;
}

/// ISV-062: a limited listing sells exactly its remaining count, and each purchase's
/// reservation ends with it: of a stock of 3, one is bought, then the last two, then none.
/// Each purchase's item-log row records its price × count (ISV-110).
#[tokio::test]
async fn isv_062_110_the_remaining_stock_is_sold_to_the_last_item() {
    let _timed = Timed::start("shop_last_stock");
    let listing = "[[row]]\nshop = 1\nitem = 2001\npage = 0\nplace = 0\nprice = 1\nstock = 3\n";
    let world = shop_world_with(None, &[("tables/shop_items.toml", listing)]).await;
    let id = world.player(Seed::new("Buyer", vec![]).money(50)).await;
    let (mut bot, _, npcs) = arrive(&world, "Buyer", id).await;
    let npc = npcs[&2];
    interact(&bot, npc);
    let shop = quote(&mut bot).await;
    assert_eq!((shop.entries[0].price, shop.entries[0].stock), (1, Some(3)));
    let purchase = |seq, count| ShopBuy {
        seq,
        count,
        price: 1,
        place: 0,
        to: Some(pos((1, seq))),
        ..order(npc)
    };
    for (seq, count, left) in [(1, 1, 2), (2, 2, 0)] {
        buy(&bot, purchase(seq, count));
        assert_eq!(quote(&mut bot).await.entries[0].stock, Some(left));
        result(&mut bot, seq, ItemCode::Ok).await;
        assert_eq!(
            shop_log(&world).await,
            [(cs_storage::ItemLogKind::Buy, Some(2001), u64::from(count))]
        );
    }
    buy(&bot, purchase(3, 1));
    result(&mut bot, 3, ItemCode::Unavailable).await;
    world.end().await;
}

/// ISV-060 and ISV-061: a shop that refuses to open (its `shop_entries` output repeats a place)
/// answers `NpcWindowClose { shop, unavailable }` and leaves the open window of another NPC's
/// shop as it was: a purchase there still succeeds.
#[tokio::test]
async fn isv_060_061_a_refused_shop_keeps_another_npcs_open_shop() {
    let _timed = Timed::start("shop_refused_other");
    let rules = "return { shop_entries = function(s, c)
        if s.id == 1 then return {s.entries[1], s.entries[1]} end
        return s.entries
    end }";
    let world = shop_world(Some(rules)).await;
    let id = world
        .player(Seed {
            stats: vec![StatValue { id: 45, value: 5 }],
            ..Seed::new("Collector", vec![])
        })
        .await;
    let (mut bot, _, npcs) = arrive(&world, "Collector", id).await;
    let npc = npcs[&5];
    interact(&bot, npc);
    assert_eq!(quote(&mut bot).await.shop, 3);
    let other = npcs[&2];
    interact(&bot, other);
    window_closed(&mut bot, other, NpcWindow::Shop, Some(ItemCode::Unavailable)).await;
    buy(&bot, token_order(npc, 1));
    result(&mut bot, 1, ItemCode::Ok).await;
    world.end().await;
}

/// ISV-063 and ISV-064: selling an item whole is refused while an area it enables holds an
/// item, though part of its stack sells; an area whose `repair` is false refuses a repair; and
/// repairing a worn item that was not at 0 changes its durability without running
/// `derive_stats` (no `SelfStats`).
#[tokio::test]
async fn isv_063_064_enabling_items_repair_areas_and_unbroken_worn_repairs() {
    let _timed = Timed::start("sell_repair_areas");
    let rules = "return {
        sell_price = function(c, item, instance) return 9 end,
        repair_price = function(c, item, instance, percent) return 5 end,
    }";
    let areas = format!(
        "{AREAS}\n[[row]]\nid = 5\nkey = 'pouch'\nkind = 'extra'\nsize = 2\n\
         enabled_by = {{area = 1, index = 1}}\n[[row]]\nid = 6\nkey = 'cellar'\nkind = 'extra'\n\
         size = 1\nrepair = false\n"
    );
    let world = shop_world_with(Some(rules), &[("tables/inventory_areas.toml", &areas)]).await;
    let id = world
        .player(
            Seed::new(
                "Customer",
                vec![
                    with_durability(instance(0, 0, 101, 1001, 1), 60),
                    instance(1, 1, 102, 2004, 2),
                    instance(5, 0, 103, 2001, 1),
                    damaged(6, 0, 104, 1001),
                ],
            )
            .money(20),
        )
        .await;
    let (mut bot, _, npcs) = arrive(&world, "Customer", id).await;
    let npc = npcs[&1];
    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 1);
    quote(&mut bot).await;
    let sell = |seq, count| {
        ClientMessage::ShopSell(ShopSell {
            seq,
            npc,
            at: pos((1, 1)),
            serial: 102,
            count,
            price: 9,
        })
    };
    bot.send(sell(1, 2)).unwrap();
    result(&mut bot, 1, ItemCode::NotAllowed).await;
    bot.send(sell(2, 1)).unwrap();
    let sold = result(&mut bot, 2, ItemCode::Ok).await;
    assert_eq!(sold.inventory[0].money, Some(29));

    interact(&bot, npc);
    window_closed(&mut bot, npc, NpcWindow::Shop, None).await;
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 2);
    message(&mut bot, |msg| match msg {
        ServerMessage::RepairOpen(open) => Some(open),
        _ => None,
    })
    .await;
    let repair = |seq, at, serial| {
        ClientMessage::Repair(Repair {
            seq,
            npc,
            at: pos(at),
            serial,
            price: 5,
        })
    };
    bot.send(repair(3, (6, 0), 104)).unwrap();
    result(&mut bot, 3, ItemCode::NotAllowed).await;
    bot.send(repair(4, (0, 0), 101)).unwrap();
    let fixed = result(&mut bot, 4, ItemCode::Ok).await;
    assert!(
        fixed.stats.is_none(),
        "derive_stats runs only for an item repaired from 0"
    );
    assert_eq!(fixed.inventory[0].money, Some(24));
    assert_eq!(
        fixed.inventory[0].changes[0].inst.as_ref().unwrap().durability,
        100
    );
    world.end().await;
}

/// ISV-041 (Q-2590): strikes land on a dummy (template 6) and wear the weapon by 3; the shop rules
/// price from the instance's durability.
const EXACT_WEAR_RULES: &str = r#"
return {
    hit_chance = function() return 'normal' end,
    damage = function()
        return {hp=1, mp=0, attacker_hp=0, attacker_mp=0, stun=0}
    end,
    wear_amount = function(event, c, item, amount)
        assert(event == 'attack' and item.id == 1001)
        return 3
    end,
    repair_price = function(c, item, instance, percent)
        return item.durability_max - instance.durability
    end,
    sell_price = function(c, item, instance)
        return instance.durability
    end,
}
"#;

/// [`shop_world`] with a 30 percent notify step (p 90 – 100, 60 – 89, …: a loss of 3 from 89 or
/// from 100 stays in its step), [`EXACT_WEAR_RULES`] and a dummy to strike beside the start, in
/// both zones.
async fn exact_wear_world() -> World {
    let values = format!("durability_notify_step = 30\n{VALUES}");
    let npcs = format!("{NPCS}[[row]]\nid = 6\nnation = 2\n");
    let combat = format!("{COMBAT}[[row]]\nid = 6\naggression = 'peaceful'\nhp_max = 10000\n");
    let spawns = format!("{SPAWNS}[[spawn]]\ntemplate = 6\nposition = [7.0, 0.0, 5.0]\nheading = 0.0\n");
    shop_world_with(
        Some(EXACT_WEAR_RULES),
        &[
            ("profile/items.toml", &values),
            ("tables/npc_templates.toml", &npcs),
            ("tables/npc_combat.toml", &combat),
            ("zones/synthetic.cszsrv", &spawns),
            ("zones/synthetic-second.cszsrv", &spawns),
        ],
    )
    .await
}

/// The `InventoryUpdate`s sent before the message `pick` takes, and that message.
async fn opening<T>(
    bot: &mut Bot,
    mut pick: impl FnMut(ServerMessage) -> Option<T>,
) -> (Vec<InventoryUpdate>, T) {
    let mut updates = Vec::new();
    let opened = message(bot, |msg| match msg {
        ServerMessage::InventoryUpdate(update) => {
            updates.push(update);
            None
        }
        other => pick(other),
    })
    .await;
    (updates, opened)
}

fn repair_opened(msg: ServerMessage) -> Option<cs_bot::proto::RepairOpen> {
    match msg {
        ServerMessage::RepairOpen(open) => Some(open),
        _ => None,
    }
}

fn shop_opened(msg: ServerMessage) -> Option<ShopOpen> {
    match msg {
        ServerMessage::ShopOpen(open) => Some(open),
        _ => None,
    }
}

/// The reason and each place's durability that `updates` carry.
fn durabilities(updates: &[InventoryUpdate]) -> Vec<(InventoryReason, (u8, u16), u32)> {
    updates
        .iter()
        .flat_map(|update| {
            update.changes.iter().map(|change| {
                (
                    update.reason,
                    (change.pos.area, change.pos.index),
                    change.inst.as_ref().map_or(0, |item| item.durability),
                )
            })
        })
        .collect()
}

/// One strike of `player` on the dummy; then the wear `InventoryUpdate`s it sent its owner.
async fn strike_dummy(
    world: &World,
    bot: &mut Bot,
    player: EntityId,
    dummy: EntityId,
) -> Vec<InventoryUpdate> {
    world
        .applied(CombatTestCommand::Strike {
            attacker: player,
            target: dummy,
        })
        .await;
    let mut updates = Vec::new();
    bot.target_hp(player).unwrap();
    message(bot, |msg| match msg {
        ServerMessage::InventoryUpdate(update) => {
            updates.push(update);
            None
        }
        ServerMessage::TargetHp(reply) if reply.id == player => Some(()),
        _ => None,
    })
    .await;
    updates
}

fn repair_request(npc: EntityId, seq: u16, price: u64) -> ClientMessage {
    ClientMessage::Repair(Repair {
        seq,
        npc,
        at: pos((0, 0)),
        serial: 101,
        price,
    })
}

/// ISV-041 (Q-2590), ISV-064: a weapon worn by less than one notify step (89 → 86) is not sent,
/// but the repair session opens with one `InventoryUpdate { reason: wear }` carrying the exact
/// durability before `RepairOpen`, so the repair at the price the client works out from its copy
/// is `ok`. While the session is open a loss within the step (100 → 97) is sent at once, and the
/// repair at the new price is `ok` too. `price_changed` stays for real price changes.
#[tokio::test]
async fn isv_041_q2590_a_repair_session_opens_with_the_exact_durability_and_sends_each_loss() {
    let _timed = Timed::start("exact_wear_repair");
    let world = exact_wear_world().await;
    let id = world
        .player(
            Seed::new(
                "Customer",
                vec![with_durability(instance(0, 0, 101, 1001, 1), 89)],
            )
            .money(100),
        )
        .await;
    let (mut bot, player, npcs) = arrive(&world, "Customer", id).await;
    let (npc, dummy) = (npcs[&1], npcs[&6]);
    // The client's copy stays at 89: the step (2) did not change.
    assert!(strike_dummy(&world, &mut bot, player, dummy).await.is_empty());

    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 2);
    let (before, open) = opening(&mut bot, repair_opened).await;
    assert_eq!((open.npc, open.price_percent), (npc, 150));
    assert_eq!(durabilities(&before), [(InventoryReason::Wear, (0, 0), 86)]);
    // A price that is not the server's is still `price_changed`; the copy's, 100 − 86, is `ok`.
    bot.send(repair_request(npc, 1, 13)).unwrap();
    result(&mut bot, 1, ItemCode::PriceChanged).await;
    bot.send(repair_request(npc, 2, 14)).unwrap();
    let fixed = result(&mut bot, 2, ItemCode::Ok).await;
    assert_eq!(fixed.inventory[0].money, Some(86));
    assert_eq!(
        durabilities(&fixed.inventory),
        [(InventoryReason::Repair, (0, 0), 100)]
    );

    // 100 → 97 stays in the top step, yet the open session hears it at once.
    let worn = strike_dummy(&world, &mut bot, player, dummy).await;
    assert_eq!(durabilities(&worn), [(InventoryReason::Wear, (0, 0), 97)]);
    bot.send(repair_request(npc, 3, 3)).unwrap();
    let fixed = result(&mut bot, 3, ItemCode::Ok).await;
    assert_eq!(fixed.inventory[0].money, Some(83));
    world.end().await;
}

/// ISV-041 (Q-2590), ISV-063: the same for a shop session whose `sell_price` reads
/// `instance.durability`: the exact durability comes before `ShopOpen`, a loss while the shop is
/// open is sent at once, and the sale at the price from the client's copy is `ok`.
#[tokio::test]
async fn isv_041_q2590_a_shop_session_opens_with_the_exact_durability_for_sell_prices() {
    let _timed = Timed::start("exact_wear_sell");
    let world = exact_wear_world().await;
    let id = world
        .player(Seed::new(
            "Customer",
            vec![with_durability(instance(0, 0, 101, 1001, 1), 89)],
        ))
        .await;
    let (mut bot, player, npcs) = arrive(&world, "Customer", id).await;
    let (npc, dummy) = (npcs[&1], npcs[&6]);
    assert!(strike_dummy(&world, &mut bot, player, dummy).await.is_empty());

    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 1);
    let (before, open) = opening(&mut bot, shop_opened).await;
    assert_eq!((open.npc, open.shop), (npc, 1));
    assert_eq!(durabilities(&before), [(InventoryReason::Wear, (0, 0), 86)]);
    let worn = strike_dummy(&world, &mut bot, player, dummy).await;
    assert_eq!(durabilities(&worn), [(InventoryReason::Wear, (0, 0), 83)]);
    bot.send(ClientMessage::ShopSell(ShopSell {
        seq: 1,
        npc,
        at: pos((0, 0)),
        serial: 101,
        count: 1,
        price: 83,
    }))
    .unwrap();
    let sold = result(&mut bot, 1, ItemCode::Ok).await;
    assert_eq!(sold.inventory[0].money, Some(83));
    world.end().await;
}

/// ISV-041 (Q-2590): when the client's copy is already exact the repair session opens with no
/// update before `RepairOpen`. Once the window is closed, losses follow the notify step again
/// (86 → 83 is not sent), and the next session opens with the exact durability.
#[tokio::test]
async fn isv_041_q2590_nothing_extra_when_exact_and_the_step_again_after_the_session() {
    let _timed = Timed::start("exact_wear_closed");
    let world = exact_wear_world().await;
    let id = world
        .player(
            Seed::new(
                "Customer",
                vec![with_durability(instance(0, 0, 101, 1001, 1), 89)],
            )
            .money(100),
        )
        .await;
    let (mut bot, player, npcs) = arrive(&world, "Customer", id).await;
    let (npc, dummy) = (npcs[&1], npcs[&6]);
    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 2);
    let (before, _) = opening(&mut bot, repair_opened).await;
    assert!(before.is_empty(), "{before:?}");
    let worn = strike_dummy(&world, &mut bot, player, dummy).await;
    assert_eq!(durabilities(&worn), [(InventoryReason::Wear, (0, 0), 86)]);

    bot.send(ClientMessage::NpcWindowClose(NpcWindowClose {
        npc,
        window: NpcWindow::Repair,
        code: None,
        detail: None,
    }))
    .unwrap();
    zone_barrier(&mut bot, player, |_| false).await;
    assert!(strike_dummy(&world, &mut bot, player, dummy).await.is_empty());

    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 2);
    let (before, _) = opening(&mut bot, repair_opened).await;
    assert_eq!(durabilities(&before), [(InventoryReason::Wear, (0, 0), 83)]);
    bot.send(repair_request(npc, 1, 17)).unwrap();
    result(&mut bot, 1, ItemCode::Ok).await;
    world.end().await;
}

/// ISV-041 (Q-2590): a zone change sends no places again, so what the owner was last told goes
/// with it: a loss withheld in zone 1 is sent when a repair session opens in zone 2.
#[tokio::test]
async fn isv_041_q2590_a_zone_change_keeps_what_the_owner_was_told() {
    let _timed = Timed::start("exact_wear_zone");
    let world = exact_wear_world().await;
    let id = world
        .player(
            Seed::new(
                "Traveller",
                vec![with_durability(instance(0, 0, 101, 1001, 1), 89)],
            )
            .money(100)
            .gm(GmLevel::GameMaster),
        )
        .await;
    let (mut bot, player, npcs) = arrive(&world, "Traveller", id).await;
    assert!(strike_dummy(&world, &mut bot, player, npcs[&6]).await.is_empty());

    gm(&mut bot, "zone 2").await;
    let warp = message(&mut bot, |msg| match msg {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    let arrival = bot.zone_ready(warp.zone).await.unwrap();
    assert!(
        durabilities(&arrival.inventory_updates).is_empty(),
        "{:?}",
        arrival.inventory_updates
    );
    let npc = arrival.npcs().find(|npc| npc.template == 1).unwrap().id;
    interact(&bot, npc);
    menu(&mut bot, npc).await;
    choose(&bot, npc, 1, 2);
    let (before, _) = opening(&mut bot, repair_opened).await;
    assert_eq!(durabilities(&before), [(InventoryReason::Wear, (0, 0), 86)]);
    bot.send(repair_request(npc, 1, 14)).unwrap();
    result(&mut bot, 1, ItemCode::Ok).await;
    world.end().await;
}
