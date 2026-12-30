//! IWN-063A (Q-2413, Q-2418): the shop basket's modes, filling, checks over the whole basket, commit, refreshes and
//! emptying.

use super::*;

/// The basket of `basket_shop`'s layout: three cells, the buy and sell groups with their tabs, commits, clears and
/// texts.
const BASKET: &str = r#"
[iwn.shop]
sell_confirm = 'false'
[iwn.shop.basket]
cells = ['cart0', 'cart1', 'cart2']
buy = { group = 'base_buy', tab = 'base_sell/btn_to_buy', commit = 'base_buy/btn_buy', clear = 'base_buy/btn_clear', total = 'base_buy/text_total', label = 'base_buy/text_label', info = 'base_buy/text_info' }
sell = { group = 'base_sell', tab = 'base_buy/btn_to_sell', commit = 'base_sell/btn_sell', clear = 'base_sell/btn_clear', total = 'base_sell/text_total' }
"#;

/// A shop layout with two merchant cells, four bag cells, three basket cells and the two mode groups, each with its
/// own money and weight texts. A group's controls are placed from the group's corner.
fn basket_shop(content: &mut FrontContent) {
    shaped_shop(content, false);
}

/// [basket_shop], or with `gold_in_groups` the same with no `btn_gold` at the root and one in each mode group, beside
/// a narrower `text_weight`, and an `img_currency_1` in each beside a narrower `string_item_name`.
fn shaped_shop(content: &mut FrontContent, gold_in_groups: bool) {
    let text = "kind='text'\nfont={role='default',size=12}";
    let button = "kind='button'";
    let shop = "kind='area'\narea_kind='items_shop'";
    let bag = "kind='area'\narea_kind='items_bag'";
    let cart = "kind='area'\narea_kind='basket_test'";
    let mut children = String::new();
    for (id, rect, kind) in [
        ("shop0", "[5,40,25,60]", shop),
        ("shop1", "[35,40,55,60]", shop),
        ("bag0", "[5,68,25,88]", bag),
        ("bag1", "[35,68,55,88]", bag),
        ("bag2", "[65,68,85,88]", bag),
        ("bag3", "[95,68,115,88]", bag),
        ("cart0", "[5,120,25,140]", cart),
        ("cart1", "[35,120,55,140]", cart),
        ("cart2", "[65,120,85,140]", cart),
        ("btn_close", "[220,2,244,20]", button),
        ("btn_page_up", "[85,5,105,23]", button),
        ("btn_page_down", "[110,5,130,23]", button),
        ("string_page", "[5,5,80,23]", text),
        ("btn_gold", "[95,95,115,115]", button),
    ] {
        if !(gold_in_groups && id == "btn_gold") {
            children += &node("root.children", id, rect, kind);
        }
    }
    let (money, weight) = if gold_in_groups {
        ("[2,2,98,15]", "[2,16,98,29]")
    } else {
        ("[2,2,122,15]", "[2,16,122,29]")
    };
    for (group, rect, controls) in [
        (
            "base_buy",
            "[120,25,244,100]",
            vec![
                ("string_item_name", money, text),
                ("text_weight", weight, text),
                ("btn_buy", "[2,31,40,45]", button),
                ("btn_clear", "[42,31,80,45]", button),
                ("btn_to_sell", "[82,31,122,45]", button),
                ("text_total", "[2,47,60,60]", text),
                ("text_label", "[62,47,122,60]", text),
                ("text_info", "[2,61,122,74]", text),
            ],
        ),
        (
            "base_sell",
            "[120,104,244,178]",
            vec![
                ("string_item_name", money, text),
                ("text_weight", weight, text),
                ("btn_sell", "[2,31,40,45]", button),
                ("btn_clear", "[42,31,80,45]", button),
                ("btn_to_buy", "[82,31,122,45]", button),
                ("text_total", "[2,47,122,60]", text),
            ],
        ),
    ] {
        children += &node("root.children", group, rect, "kind='window'");
        let gold = [
            ("btn_gold", "[100,16,122,29]", button),
            ("img_currency_1", "[100,2,122,15]", "kind='image'"),
        ];
        let gold = gold.into_iter().filter(|_| gold_in_groups);
        for (id, rect, kind) in controls.into_iter().chain(gold) {
            children += &node("root.children.children", id, rect, kind);
        }
    }
    content.layouts.insert(
        "ui/shop-test.cslayout".into(),
        layout_source("[0,0,246,180]", &children),
    );
    // Item weights, so the weight check has something to count.
    let engine = engine_tables().unwrap();
    let mut builder = cs_formats::table::TableBuilder::new(engine.get("items").unwrap());
    for (id, slots, max, weight) in [
        (100_u32, Vec::<u32>::new(), 50_u32, 2_u32),
        (200, vec![0, 1], 1, 30),
        (300, Vec::new(), 1, 1),
    ] {
        assert!(
            builder.push_row(
                RowInput::new(())
                    .with("id", id)
                    .with("name", "items.fixture")
                    .with("category", "other")
                    .with("slots", slots)
                    .with("blocks", Vec::<u32>::new())
                    .with("stack_max", max)
                    .with("durability_max", 10_u32)
                    .with("price", 80_u32)
                    .with("weight", weight)
                    .with("flags", Vec::<&str>::new())
                    .with("icon", ICON)
            )
        );
    }
    content.tables.insert(
        "items".into(),
        cs_formats::table::Table::from_bytes(builder.finish(&cs_formats::table::NoResolver).unwrap().bytes())
            .unwrap(),
    );
}

fn session(script: WorldScript, settings: &str) -> (FrontRuntime, FrameLoop, Recording) {
    start_shaped(script, false, settings, "0.05", basket_shop)
}

/// `shop` at the NPC, two pages: item 100 (stackable) at place 0 for `price` with `stock` left, and `second` =
/// (item, price, stock) at place 1.
fn listing(shop: u32, price: u64, stock: u32, (item, second, left): (u32, u64, u32)) -> ServerMessage {
    ServerMessage::ShopOpen {
        npc: NPC,
        shop,
        currency: 0,
        tax_percent: 0,
        grant: None,
        pages: 2,
        page_size: 2,
        entries: vec![
            ShopEntry {
                item: 100,
                page: 0,
                place: 0,
                price,
                stock: Some(stock),
            },
            ShopEntry {
                item,
                page: 0,
                place: 1,
                price: second,
                stock: Some(left),
            },
        ],
    }
}

/// Shop 3: item 100 at `price` with `stock` left, item 200 (single) at 30 with 5 left.
fn wares(price: u64, stock: u32) -> ServerMessage {
    listing(3, price, stock, (200, 30, 5))
}

/// A bag stack at full durability, as the sale price expects.
fn ware(item: u32, count: u32) -> ItemInst {
    let mut ware = stack(item, count);
    ware.durability = 10;
    ware
}

fn buy(seq: u16, item: u32, count: u32, to: u16, price: u64, place: u8) -> ClientMessage {
    ClientMessage::ShopBuy {
        seq,
        npc: NPC,
        shop: 3,
        item,
        count,
        to: Some(at(BAG, to)),
        price,
        page: 0,
        place,
    }
}

fn sale(seq: u16, index: u16, serial: u64, count: u32) -> ClientMessage {
    ClientMessage::ShopSell {
        seq,
        npc: NPC,
        at: at(BAG, index),
        serial,
        count,
        price: 20,
    }
}

fn shop_node(front: &FrontRuntime, path: &str) -> cs_ui::NodeId {
    let node = window_tree(front, "shop").find(path.split('/'));
    assert!(node.is_some(), "shop is missing {path}");
    node.unwrap()
}

fn visible(front: &FrontRuntime, path: &str) -> bool {
    window_tree(front, "shop").is_visible(shop_node(front, path))
}

fn disabled(front: &FrontRuntime, path: &str) -> bool {
    window_tree(front, "shop")
        .node(shop_node(front, path))
        .unwrap()
        .disabled
}

fn shop_text(front: &FrontRuntime, path: &str) -> String {
    window_tree(front, "shop")
        .node(shop_node(front, path))
        .unwrap()
        .text
        .clone()
        .unwrap_or_default()
}

fn press_path(front: &mut FrontRuntime, clock: &mut FrameLoop, path: &str) {
    let [l, t, r, b] = window_tree(front, "shop")
        .node(shop_node(front, path))
        .unwrap()
        .rect;
    let at = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    mouse(front, clock, MouseButton::Left, ButtonState::Pressed, at);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, at);
    frames(front, clock, 8);
}

/// The item and count basket cell `index` shows.
fn cell(front: &FrontRuntime, index: u8) -> Option<(u32, u32)> {
    item_core(front)
        .item(Source::Basket(index))
        .map(|item| (item.item, item.count))
}

fn lines(front: &FrontRuntime, expected: &str) -> usize {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .filter(|line| line.text == expected)
        .count()
}

fn sent(log: &Recording, sale: bool) -> usize {
    log.messages()
        .iter()
        .filter(|entry| {
            if sale {
                matches!(entry.message, ClientMessage::ShopSell { .. })
            } else {
                matches!(entry.message, ClientMessage::ShopBuy { .. })
            }
        })
        .count()
}

// IWN-063A (Q-2413, Q-2418), buy mode: the shop opens in buy mode with money and weight in both groups; a right click
// or a drag onto a basket or bag cell fills the first free cell without sending anything, the same stackable good
// joins its cell; the money and weight checks count the whole basket; clear empties it; commit asks, then buys cell by
// cell, each after the reply to the last, and a refresh during the commit that changes only stock keeps the rest.
#[test]
fn iwn_063a_q2413_shop_basket_fills_checks_clears_and_buys_cell_by_cell() {
    let script = WorldScript::new(OWN)
        .at(0, snapshot(120, 0, 60, vec![]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, wares(10, 20))])
        .on_send(
            buy(0, 100, 2, 0, 10, 0),
            [
                (
                    0,
                    update(InventoryReason::Buy, 100, vec![(at(BAG, 0), Some(stack(100, 2)))]),
                ),
                // ISV-062's refresh before the success reply; another player's purchase lowered item 200's stock too.
                (0, listing(3, 10, 18, (200, 30, 4))),
                (0, outcome(0, ItemCode::Ok)),
            ],
        )
        .on_send(
            buy(1, 200, 1, 1, 30, 1),
            [
                (
                    0,
                    update(InventoryReason::Buy, 70, vec![(at(BAG, 1), Some(stack(200, 1)))]),
                ),
                (0, outcome(1, ItemCode::Ok)),
            ],
        );
    let (mut front, mut clock, log) = session(script, BASKET);
    fired(&mut front, &mut clock, 0);
    assert!(shown(&front, "shop"));
    assert!(visible(&front, "base_buy") && !visible(&front, "base_sell"));
    assert!(
        disabled(&front, "base_buy/btn_buy"),
        "commit is disabled while empty"
    );
    assert_eq!(shop_text(&front, "base_buy/text_total"), "0");
    assert_eq!(shop_text(&front, "base_buy/text_label"), "Total cost");
    assert_eq!(shop_text(&front, "base_buy/text_info"), "Drop goods to buy");
    for control in ["string_item_name", "text_weight"] {
        let buying = shop_text(&front, &format!("base_buy/{control}"));
        assert!(!buying.is_empty(), "{control}");
        assert_eq!(
            shop_text(&front, &format!("base_sell/{control}")),
            buying,
            "{control}"
        );
    }

    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    enter(&mut front, &mut clock, "3");
    assert_eq!(cell(&front, 0), Some((100, 3)));
    drag(&mut front, &mut clock, "shop", "shop0", "cart1");
    enter(&mut front, &mut clock, "2");
    assert_eq!((cell(&front, 0), cell(&front, 1)), (Some((100, 5)), None));
    drag(&mut front, &mut clock, "shop", "shop1", "bag2");
    assert_eq!(cell(&front, 1), Some((200, 1)));
    assert_eq!(shop_text(&front, "base_buy/text_total"), "80");
    assert!(!disabled(&front, "base_buy/btn_buy"));
    assert_eq!(sent(&log, false), 0, "filling sends nothing");

    // Weight: 10 + 30 in the basket, 30 more is over 60, though 30 alone is not.
    ui_click(&mut front, &mut clock, "shop", "shop1", MouseButton::Right);
    assert_eq!(lines(&front, "Too heavy"), 1);
    assert_eq!(cell(&front, 2), None);
    // Money: 80 in the basket, 50 more is over 120, though 50 alone is not.
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    enter(&mut front, &mut clock, "5");
    assert_eq!(lines(&front, "Insufficient balance"), 1);
    assert!(
        shown(&front, "count_dialog"),
        "a refused count leaves the dialog open"
    );
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert_eq!(cell(&front, 0), Some((100, 5)));

    press_path(&mut front, &mut clock, "base_buy/btn_clear");
    assert_eq!(
        (0..3).map(|index| cell(&front, index)).collect::<Vec<_>>(),
        vec![None; 3]
    );
    assert_eq!(shop_text(&front, "base_buy/text_total"), "0");
    assert!(disabled(&front, "base_buy/btn_buy"));

    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    enter(&mut front, &mut clock, "2");
    ui_click(&mut front, &mut clock, "shop", "shop1", MouseButton::Right);
    assert_eq!(shop_text(&front, "base_buy/text_total"), "50");
    press_path(&mut front, &mut clock, "base_buy/btn_buy");
    assert_eq!(text(&front, "confirm_box", "text_msg"), "Buy everything?");
    assert_eq!(sent(&log, false), 0, "nothing goes out before the answer");
    ui_click(&mut front, &mut clock, "confirm_box", "btn_ok", MouseButton::Left);
    frames(&mut front, &mut clock, 8);
    assert_eq!(logged(&log, &buy(0, 100, 2, 0, 10, 0)), 1);
    assert_eq!(
        logged(&log, &buy(1, 200, 1, 1, 30, 1)),
        1,
        "the refresh during the commit kept the second line"
    );
    assert_eq!(sent(&log, false), 2);
    assert_eq!(
        (0..3).map(|index| cell(&front, index)).collect::<Vec<_>>(),
        vec![None; 3]
    );
    assert_eq!(shop_text(&front, "base_buy/text_total"), "0");
    assert_eq!(lines(&front, "Bought 2 fixture items for 20"), 1);
    assert_eq!(lines(&front, "Bought 1 fixture items for 30"), 1);
}

// IWN-063A (Q-2413, Q-2418), sell mode: the tab switches groups and prints its text; a shop item is not taken; bag
// items dropped on the basket or the shop grid fill it and stay in place, drawn as locked, and cannot be put in twice,
// picked or moved; a refresh keeps them; clear empties it; commit sells cell by cell, and a refusal in the middle stops
// the rest, which stay.
#[test]
fn iwn_063a_q2413_shop_basket_sells_and_stops_at_a_refusal() {
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                0,
                0,
                100,
                vec![
                    (at(BAG, 0), ware(100, 6)),
                    (at(BAG, 1), ware(200, 1)),
                    (at(BAG, 2), ware(300, 1)),
                ],
            ),
        )
        .on_send(ClientMessage::Emote { action: 0 }, [(0, wares(10, 20))])
        .on_send(
            sale(0, 0, 100, 4),
            [
                (
                    0,
                    update(InventoryReason::Sell, 80, vec![(at(BAG, 0), Some(ware(100, 2)))]),
                ),
                (0, outcome(0, ItemCode::Ok)),
            ],
        )
        .on_send(sale(1, 1, 200, 1), [(0, outcome(1, ItemCode::Failed))])
        .on_send(ClientMessage::Emote { action: 1 }, [(0, wares(11, 20))]);
    let (mut front, mut clock, log) = session(script, BASKET);
    fired(&mut front, &mut clock, 0);
    press_path(&mut front, &mut clock, "base_buy/btn_to_sell");
    assert!(visible(&front, "base_sell") && !visible(&front, "base_buy"));
    assert_eq!(lines(&front, "Selling"), 1);
    assert_eq!(shop_text(&front, "base_sell/text_total"), "0");
    assert!(disabled(&front, "base_sell/btn_sell"));

    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    assert!(!shown(&front, "count_dialog"), "sell mode takes no shop item");
    assert_eq!(cell(&front, 0), None);

    drag(&mut front, &mut clock, "shop", "bag0", "cart0");
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "6");
    enter(&mut front, &mut clock, "4");
    drag(&mut front, &mut clock, "shop", "bag1", "shop0");
    assert_eq!(
        (cell(&front, 0), cell(&front, 1)),
        (Some((100, 4)), Some((200, 1)))
    );
    assert!(
        item_core(&front).reserved(Source::Place((BAG, 0))),
        "drawn as locked"
    );
    assert_eq!(shop_text(&front, "base_sell/text_total"), "100");
    press_path(&mut front, &mut clock, "base_sell/btn_clear");
    assert_eq!((cell(&front, 0), cell(&front, 1)), (None, None));
    assert!(!item_core(&front).reserved(Source::Place((BAG, 0))));

    drag(&mut front, &mut clock, "shop", "bag0", "cart0");
    enter(&mut front, &mut clock, "4");
    drag(&mut front, &mut clock, "shop", "bag1", "shop1");
    // The held item is neither picked again (so not put in twice) nor moved.
    let held = point(&front, "shop", "bag0");
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        held,
    );
    assert!(item_core(&front).hand.is_none(), "a basket item is not picked");
    let free = point(&front, "shop", "cart2");
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        free,
    );
    frames(&mut front, &mut clock, 8);
    assert_eq!(cell(&front, 2), None);
    drag(&mut front, &mut clock, "shop", "bag0", "bag3");
    assert!(
        !log.messages()
            .iter()
            .any(|entry| matches!(entry.message, ClientMessage::ItemMove { .. })),
        "a basket item is not moved"
    );
    drag(&mut front, &mut clock, "shop", "bag2", "cart2");
    assert_eq!(cell(&front, 2), Some((300, 1)));
    assert_eq!(shop_text(&front, "base_sell/text_total"), "120");
    // Q-2418: lines to sell stay at a refresh, even one that changes the shop's prices.
    fired(&mut front, &mut clock, 1);
    assert_eq!(
        (0..3).map(|index| cell(&front, index)).collect::<Vec<_>>(),
        vec![Some((100, 4)), Some((200, 1)), Some((300, 1))]
    );

    press_path(&mut front, &mut clock, "base_sell/btn_sell");
    assert_eq!(text(&front, "confirm_box", "text_msg"), "Sell everything?");
    ui_click(&mut front, &mut clock, "confirm_box", "btn_ok", MouseButton::Left);
    frames(&mut front, &mut clock, 8);
    assert_eq!(logged(&log, &sale(0, 0, 100, 4)), 1);
    assert_eq!(logged(&log, &sale(1, 1, 200, 1)), 1);
    assert_eq!(sent(&log, true), 2, "the refusal stops the rest");
    assert_eq!(
        (0..3).map(|index| cell(&front, index)).collect::<Vec<_>>(),
        vec![None, Some((200, 1)), Some((300, 1))],
        "the items before the refusal are gone; it and the rest stay"
    );
    assert_eq!(shop_text(&front, "base_sell/text_total"), "40");
    assert_eq!(lines(&front, "Sold 4 fixture items for 80"), 1);
    assert_eq!(lines(&front, "Move refused"), 1);
    let core = item_core(&front);
    assert!(!core.reserved(Source::Place((BAG, 0))) && core.reserved(Source::Place((BAG, 1))));
}

// IWN-063A (Q-2413): a points shop (`currency` ≠ 0) stays in buy mode; its sell tab prints `no_sell_mode`.
#[test]
fn iwn_063a_q2413_a_points_shop_stays_in_buy_mode() {
    let points = ServerMessage::ShopOpen {
        npc: NPC,
        shop: 3,
        currency: 1,
        tax_percent: 0,
        grant: None,
        pages: 1,
        page_size: 2,
        entries: vec![],
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), ware(100, 6))]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, points)]);
    let (mut front, mut clock, _log) = session(script, BASKET);
    fired(&mut front, &mut clock, 0);
    press_path(&mut front, &mut clock, "base_buy/btn_to_sell");
    assert!(visible(&front, "base_buy") && !visible(&front, "base_sell"));
    assert_eq!(lines(&front, "Points shops do not buy"), 1);
    assert_eq!(lines(&front, "Selling"), 0);
    drag(&mut front, &mut clock, "shop", "bag0", "cart0");
    assert_eq!(cell(&front, 0), None, "buy mode takes no bag item");
}

// IWN-063A (Q-2418): a refresh while idle (another player's purchase) keeps the lines whose entry still offers the
// same item at the same price; one whose price or item changed is taken out and `total` counts again. Changing the
// page keeps the basket; a `ShopOpen` for another shop and closing empty it; nothing is sent for the basket itself.
#[test]
fn iwn_063a_q2418_shop_basket_over_refreshes_another_shop_and_close() {
    let script = WorldScript::new(OWN)
        .at(0, snapshot(120, 0, 60, vec![]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, wares(10, 20))])
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(0, listing(3, 10, 15, (200, 30, 4)))],
        )
        .on_send(
            ClientMessage::Emote { action: 2 },
            [(0, listing(3, 12, 15, (200, 30, 4)))],
        )
        .on_send(
            ClientMessage::Emote { action: 3 },
            [(0, listing(3, 12, 15, (300, 30, 4)))],
        )
        .on_send(
            ClientMessage::Emote { action: 4 },
            [(0, listing(4, 12, 15, (300, 30, 4)))],
        )
        .on_send(
            ClientMessage::Emote { action: 5 },
            [(0, listing(4, 12, 15, (300, 30, 4)))],
        );
    let (mut front, mut clock, log) = session(script, BASKET);
    let basket = |front: &FrontRuntime| (0..3).map(|index| cell(front, index)).collect::<Vec<_>>();
    fired(&mut front, &mut clock, 0);
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    enter(&mut front, &mut clock, "2");
    ui_click(&mut front, &mut clock, "shop", "shop1", MouseButton::Right);
    assert_eq!(basket(&front), vec![Some((100, 2)), Some((200, 1)), None]);
    assert_eq!(shop_text(&front, "base_buy/text_total"), "50");

    fired(&mut front, &mut clock, 1);
    assert_eq!(
        basket(&front),
        vec![Some((100, 2)), Some((200, 1)), None],
        "a stock change keeps the lines"
    );
    fired(&mut front, &mut clock, 2);
    assert_eq!(
        basket(&front),
        vec![None, Some((200, 1)), None],
        "a price change takes its line out"
    );
    assert_eq!(shop_text(&front, "base_buy/text_total"), "30");
    fired(&mut front, &mut clock, 3);
    assert_eq!(basket(&front), vec![None; 3], "an item change takes its line out");
    assert_eq!(shop_text(&front, "base_buy/text_total"), "0");
    assert!(disabled(&front, "base_buy/btn_buy"));

    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    enter(&mut front, &mut clock, "1");
    assert_eq!(shop_text(&front, "base_buy/text_total"), "12");
    ui_click(&mut front, &mut clock, "shop", "btn_page_down", MouseButton::Left);
    assert_eq!(text(&front, "shop", "string_page"), "Page 2 of 2");
    assert_eq!(
        cell(&front, 0),
        Some((100, 1)),
        "changing the page keeps the basket"
    );
    ui_click(&mut front, &mut clock, "shop", "btn_page_up", MouseButton::Left);
    fired(&mut front, &mut clock, 4);
    assert!(shown(&front, "shop"));
    assert_eq!(basket(&front), vec![None; 3], "another shop empties the basket");

    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    enter(&mut front, &mut clock, "1");
    assert_eq!(cell(&front, 0), Some((100, 1)));
    ui_click(&mut front, &mut clock, "shop", "btn_close", MouseButton::Left);
    assert_eq!(logged(&log, &close(NpcWindow::Shop)), 1);
    assert_eq!(cell(&front, 0), None, "closing empties the basket");
    fired(&mut front, &mut clock, 5);
    assert!(shown(&front, "shop"));
    assert_eq!(cell(&front, 0), None);
    assert_eq!(sent(&log, false), 0);
}

// IWN-063A (Q-2413): without `iwn.shop.basket` the shop buys at once (IWN-063) and leaves the groups as authored.
#[test]
fn iwn_063a_q2413_a_shop_without_a_basket_buys_at_once() {
    let script = WorldScript::new(OWN)
        .at(0, snapshot(120, 0, 60, vec![]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, wares(10, 20))]);
    let (mut front, mut clock, log) = session(script, "");
    fired(&mut front, &mut clock, 0);
    assert!(visible(&front, "base_buy") && visible(&front, "base_sell"));
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    enter(&mut front, &mut clock, "2");
    assert_eq!(logged(&log, &buy(0, 100, 2, 0, 10, 0)), 1);
    assert_eq!(cell(&front, 0), None);
    assert!(!disabled(&front, "base_buy/btn_buy"));
}

// IWN-063A (Q-2413), IWN-062: with no root `btn_gold` and a copy in each mode group (the window's search naming the
// root and both groups), every group's copy shows while the shop's `currency` is 0 and hides otherwise, every group's
// `img_currency_1` shows only while it is 1, its money and weight texts are written, and a press on the sell group's copy acts as one on the buy group's: the shop gives
// `btn_gold` no press of its own, so neither sends, prints, opens or switches anything.
#[test]
fn iwn_063a_q2413_every_mode_groups_btn_gold_follows_the_currency() {
    let points = ServerMessage::ShopOpen {
        npc: NPC,
        shop: 4,
        currency: 1,
        tax_percent: 0,
        grant: None,
        pages: 1,
        page_size: 2,
        entries: vec![],
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(120, 0, 60, vec![]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, wares(10, 20))])
        .on_send(ClientMessage::Emote { action: 1 }, [(0, points)]);
    let settings = format!("{BASKET}[iwn.windows.shop]\nsearch = ['root', 'base_buy', 'base_sell']\n");
    let (mut front, mut clock, log) = start_shaped(script, false, &settings, "0.05", |content| {
        shaped_shop(content, true)
    });
    let hidden = |front: &FrontRuntime, path: &str| {
        window_tree(front, "shop")
            .node(shop_node(front, path))
            .unwrap()
            .hidden
    };
    fired(&mut front, &mut clock, 0);
    assert!(visible(&front, "base_buy/btn_gold"));
    assert!(!hidden(&front, "base_sell/btn_gold"));
    assert!(hidden(&front, "base_buy/img_currency_1"));
    assert!(hidden(&front, "base_sell/img_currency_1"));
    assert_eq!(shop_text(&front, "base_sell/string_item_name"), "120");
    for control in ["string_item_name", "text_weight"] {
        let buying = shop_text(&front, &format!("base_buy/{control}"));
        assert!(!buying.is_empty(), "{control}");
        assert_eq!(
            shop_text(&front, &format!("base_sell/{control}")),
            buying,
            "{control}"
        );
    }

    // What a press on `path` does: the messages sent, the lines printed, whether the count dialog or the yes/no box
    // opened, whether the shop is still shown and in the same mode.
    let press = |front: &mut FrontRuntime, clock: &mut FrameLoop, path: &str| {
        let sent = log.messages().len();
        let printed = front.hud().unwrap().lines().len();
        let mode = visible(front, "base_sell");
        press_path(front, clock, path);
        (
            log.messages()
                .into_iter()
                .skip(sent)
                .map(|entry| entry.message)
                .collect::<Vec<_>>(),
            front.hud().unwrap().lines().len() - printed,
            shown(front, "count_dialog"),
            shown(front, "confirm_box"),
            shown(front, "shop"),
            visible(front, "base_sell") == mode,
        )
    };
    let buying = press(&mut front, &mut clock, "base_buy/btn_gold");
    assert_eq!(buying, (Vec::new(), 0, false, false, true, true));
    press_path(&mut front, &mut clock, "base_buy/btn_to_sell");
    assert!(visible(&front, "base_sell") && !visible(&front, "base_buy"));
    assert!(
        visible(&front, "base_sell/btn_gold"),
        "the sell group's money button shows"
    );
    let selling = press(&mut front, &mut clock, "base_sell/btn_gold");
    assert_eq!(selling, buying);

    // A points shop shows its currency instead of either copy.
    fired(&mut front, &mut clock, 1);
    assert!(shown(&front, "shop"));
    assert!(hidden(&front, "base_buy/btn_gold"));
    assert!(hidden(&front, "base_sell/btn_gold"));
    assert!(visible(&front, "base_buy/img_currency_1"));
    assert!(!hidden(&front, "base_sell/img_currency_1"));
    assert_eq!(
        shop_text(&front, "base_sell/string_item_name"),
        shop_text(&front, "base_buy/string_item_name")
    );
}

/// [basket_shop] with text controls added at the root after every other control: each `(id, rect)` a text cloned from
/// `string_page`.
fn shop_with_texts(content: &mut FrontContent, texts: &[(&str, [i32; 4])]) {
    basket_shop(content);
    let root = &mut content.layouts.get_mut("ui/shop-test.cslayout").unwrap().root;
    let text = root
        .children
        .iter()
        .find(|node| node.id == "string_page")
        .unwrap()
        .clone();
    for &(id, rect) in texts {
        root.children.push(cs_formats::layout::LayoutNode {
            id: id.into(),
            rect,
            ..text.clone()
        });
    }
}

/// The shop root's child named `id` that is an area when `area`, else a text: two may share a name (IWN-002).
fn shop_child(front: &FrontRuntime, id: &str, area: bool) -> cs_ui::NodeId {
    use cs_formats::layout::NodeKind;
    let tree = window_tree(front, "shop");
    let root = tree.node(tree.root().unwrap()).unwrap();
    let found = root.children().iter().copied().find(|&child| {
        tree.node(child).is_some_and(|node| {
            node.control_id == id
                && if area {
                    matches!(node.kind, NodeKind::Area { .. })
                } else {
                    matches!(node.kind, NodeKind::Text(_))
                }
        })
    });
    assert!(found.is_some(), "shop is missing {id}");
    found.unwrap()
}

/// The text, drop effect, offsets and colour of the shop text `node`.
fn text_look(
    front: &FrontRuntime,
    node: cs_ui::NodeId,
) -> (Option<String>, bool, Option<&'static [[f32; 2]]>, u32) {
    let node = window_tree(front, "shop").node(node).unwrap();
    let (shadow, colour) = match &node.kind {
        cs_formats::layout::NodeKind::Text(spec) => (spec.shadow, spec.colour),
        _ => (false, 0),
    };
    let offsets = match &node.control {
        cs_ui::controls::ControlState::Text(state) => state.effect_offsets,
        _ => None,
    };
    (node.text.clone(), shadow, offsets, colour)
}

// IWN-063A (Q-2583): with `counts`, each basket cell's text shows its line's count by the rule of the shop's bag cells
// (`inv`; the only rule here is limited to that role, so a cell judged by its own role would show nothing), in their
// look: the drop effect and the text's own colour, as the bag cell's count text. A good the rule hides (a single item,
// stack_max 1) shows nothing, and a cell emptied again shows an empty text.
#[test]
fn iwn_063a_q2583_basket_counts_show_by_the_bag_cells_rule() {
    let script = WorldScript::new(OWN)
        .at(0, snapshot(120, 0, 60, vec![(at(BAG, 0), ware(100, 6))]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, wares(10, 20))]);
    let settings = format!(
        "[iwn]\ncount_rules = [{{ when = 'stack_max > 1', show = 'count', roles = ['inv'] }}]\n{BASKET}\
         counts = ['cart_count_a', 'cart_count_b', 'cart_count_c']\n"
    );
    let (mut front, mut clock, log) = start_shaped(script, false, &settings, "0.05", |content| {
        shop_with_texts(
            content,
            &[
                ("count20", [5, 82, 25, 88]),
                ("cart_count_a", [5, 134, 25, 140]),
                ("cart_count_b", [35, 134, 55, 140]),
                ("cart_count_c", [65, 134, 85, 140]),
            ],
        );
    });
    fired(&mut front, &mut clock, 0);
    let count =
        |front: &FrontRuntime, letter: char| shop_child(front, &format!("cart_count_{letter}"), false);
    let bag = text_look(&front, shop_child(&front, "count20", false));
    assert_eq!(bag.0.as_deref(), Some("6"), "the bag cell's count");

    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    enter(&mut front, &mut clock, "5");
    ui_click(&mut front, &mut clock, "shop", "shop1", MouseButton::Right);
    assert_eq!(
        (cell(&front, 0), cell(&front, 1)),
        (Some((100, 5)), Some((200, 1)))
    );
    let five = text_look(&front, count(&front, 'a'));
    assert_eq!(
        five,
        (Some("5".into()), bag.1, bag.2, bag.3),
        "the bag cells' rule and look"
    );
    assert!(five.1 && five.2.is_some(), "drawn with the drop effect");
    assert_eq!(
        text_look(&front, count(&front, 'b')).0.as_deref(),
        Some(""),
        "a single item's count is hidden by the rule"
    );
    assert_eq!(
        text_look(&front, count(&front, 'c')).0.as_deref(),
        Some(""),
        "a free cell"
    );

    ui_click(&mut front, &mut clock, "shop", "cart0", MouseButton::Right);
    assert_eq!(cell(&front, 0), None);
    assert_eq!(
        text_look(&front, count(&front, 'a')).0.as_deref(),
        Some(""),
        "a cell emptied again"
    );
    assert_eq!(sent(&log, false), 0);
}

// IWN-063A (Q-2583): a basket cell is the area its path names, though a text of the same name lies on its lowest strip
// after it (IWN-002 allows the pair): a good dropped on the cell's upper part, away from that text, is taken, and its
// icon fills the area's whole rectangle. Without `counts` the text is left as it was; with `counts` naming those texts,
// each shows its cell's count.
#[test]
fn iwn_063a_q2583_a_basket_cell_is_its_area_not_a_text_of_its_name() {
    for counts in ["", "counts = ['cart0', 'cart1', 'cart2']\n"] {
        let script = WorldScript::new(OWN)
            .at(0, snapshot(120, 0, 60, vec![]))
            .on_send(ClientMessage::Emote { action: 0 }, [(0, wares(10, 20))]);
        // The merchant cells have no count string here, so none of them takes a basket text for its own by number.
        let settings = format!(
            "[iwn]\narea_kinds = [\
             {{kind='items_bag',role='inv',area='bag',count_offset=20}},\
             {{kind='items_worn',role='inv',area='worn'}},\
             {{kind='items_extra',role='inv',area='extra_a'}},\
             {{kind='items_loot',role='loot'}},\
             {{kind='items_shop',role='shop',count_offset='none'}},\
             {{kind='items_storage',role='storage'}},\
             {{kind='fixture_copy',role='copy',area='bag',count_offset=10,window='familiar_service'}}]\n\
             {BASKET}{counts}"
        );
        let (mut front, mut clock, _log) = start_shaped(script, false, &settings, "0.05", |content| {
            shop_with_texts(
                content,
                &[
                    ("cart0", [5, 134, 25, 140]),
                    ("cart1", [35, 134, 55, 140]),
                    ("cart2", [65, 134, 85, 140]),
                ],
            );
        });
        fired(&mut front, &mut clock, 0);
        let area = shop_child(&front, "cart0", true);
        let text = shop_child(&front, "cart0", false);
        let rect = |front: &FrontRuntime, node| window_tree(front, "shop").node(node).unwrap().rect;
        let (cell_rect, strip) = (rect(&front, area), rect(&front, text));
        let ([left, top, right, _], [_, strip_top, ..]) = (cell_rect, strip);
        let before = text_look(&front, text);

        let upper = CursorPosition {
            x: f64::from(left + right) / 2.0,
            y: f64::from(top) + 3.0,
        };
        assert!(
            f64::from(strip_top) > upper.y,
            "{counts}: the drop is away from the text"
        );
        drag_to(&mut front, &mut clock, "shop", "shop0", upper);
        enter(&mut front, &mut clock, "2");
        assert_eq!(cell(&front, 0), Some((100, 2)), "{counts}: taken");

        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        let icons: Vec<_> = draw
            .quads
            .iter()
            .filter(|quad| quad.texture.asset_id() == Some(ICON))
            .map(|quad| quad.rect)
            .collect();
        assert!(
            icons.contains(&cell_rect.map(|n| n as f32)),
            "{counts}: the icon fills the cell: {icons:?}"
        );
        assert!(
            !icons.contains(&strip.map(|n| n as f32)),
            "{counts}: no icon in the text's strip"
        );
        let after = text_look(&front, text);
        if counts.is_empty() {
            assert_eq!(after, before, "without counts the text is left alone");
        } else {
            assert_eq!(after.0.as_deref(), Some("2"), "the count shows in the named text");
        }
    }
}
