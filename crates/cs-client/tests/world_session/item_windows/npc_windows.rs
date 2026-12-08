use super::*;
use cs_client::session::messages::{LootCloseReason, LootEntry, MoneyPlace, ShopEntry};
use cs_platform::input::NamedKey;

const NPC: u32 = 55;
const STORE: u8 = 2;
const BUNDLE: u32 = 75;
const CORPSE: u32 = 76;

#[test]
fn t_iwn_061_menu_ignores_escape_but_close_button_sends_close() {
    let script = WorldScript::new(OWN).on_send(
        ClientMessage::Emote { action: 0 },
        [(
            0,
            ServerMessage::NpcMenu {
                npc: NPC,
                menu: 1,
                mall_shown: None,
            },
        )],
    );
    let (mut front, mut clock, log) = start(script, false);
    fired(&mut front, &mut clock, 0);
    assert!(shown(&front, "npc_menu"));
    ignore_window_escape(&mut front, "npc_menu");
    let close = close(NpcWindow::Menu);
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(shown(&front, "npc_menu"));
    assert_eq!(logged(&log, &close), 0);

    ui_click(&mut front, &mut clock, "npc_menu", "btn_close", MouseButton::Left);
    assert!(!shown(&front, "npc_menu"));
    assert_eq!(logged(&log, &close), 1);
}

#[test]
fn t_iwn_095_loot_ignores_escape_but_close_button_clears_selection() {
    let open = ClientMessage::LootOpen { bundle: BUNDLE };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(BUNDLE, EntityKind::Item, 0.0, 2.0, 0, 0))
        .at(
            0,
            ServerMessage::LootAvailable {
                bundle: BUNDLE,
                corpse: None,
            },
        )
        .on_send(open.clone(), [(0, loot_contents(12, &[0]))]);
    let (mut front, mut clock, log) = start(script, false);
    let mut picks = PickFixture::default();
    picks.body(BUNDLE, true, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    frames(&mut front, &mut clock, 2);
    assert_eq!(logged(&log, &open), 1);
    assert!(shown(&front, "loot"));
    ignore_window_escape(&mut front, "loot");

    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(shown(&front, "loot"));
    assert!(item_core(&front).copy.loot.is_some());
    ui_click(&mut front, &mut clock, "loot", "btn_close", MouseButton::Left);
    assert!(!shown(&front, "loot"));
    assert!(item_core(&front).copy.loot.is_none());
}

pub(super) fn register(source: &mut cs_profile::MemorySource, registry: &mut String) {
    for window in ["npc_menu", "shop", "storage", "confirm_box"] {
        let asset = format!("ui/{window}-test.cslayout");
        *registry += &format!("[{window}]\nlayout='{asset}'\nplace='centre'\n");
        source.insert(asset, layout::write(&layout_source("[0,0,180,140]", "")).unwrap());
    }
    companion_table(
        source,
        "npc_menus",
        r#"
[[row]]
id = 1
title = "items.test.menu"
choices = [
    { control = "disabled", action = "repair", label = "items.test.choice", enabled = false },
    { control = "hidden", action = "storage", label = "items.test.choice", shown = false },
    { control = "choose", action = "menu", arg = 2, label = "items.test.choice", label_control = "choice_label" },
]

[[row]]
id = 2
title = "items.test.menu"
choices = [
    { control = "disabled", action = "repair", label = "items.test.choice", enabled = false },
    { control = "hidden", action = "storage", label = "items.test.choice", shown = false },
    { control = "choose", action = "shop", label = "items.test.choice", label_control = "choice_label" },
]
"#,
    );
}

pub(super) fn configure(content: &mut FrontContent) {
    let text = "kind='text'\nfont={role='default',size=12}";
    let button = "kind='button'";
    let shop = "kind='area'\narea_kind='items_shop'";
    let bag = "kind='area'\narea_kind='items_bag'";
    let storage = "kind='area'\narea_kind='items_storage'";
    for (name, controls) in [
        (
            "npc_menu",
            vec![
                ("Text_Title", "[5,4,150,24]", text),
                ("disabled", "[5,25,75,43]", button),
                ("hidden", "[85,25,155,43]", button),
                ("choose", "[5,49,75,68]", button),
                ("choice_label", "[85,49,155,68]", text),
                ("btn_close", "[150,5,178,23]", button),
            ],
        ),
        (
            "shop",
            vec![
                ("shop0", "[5,40,25,60]", shop),
                ("shop1", "[35,40,55,60]", shop),
                ("bag0", "[5,68,25,88]", bag),
                ("bag1", "[35,68,55,88]", bag),
                ("bag2", "[65,68,85,88]", bag),
                ("bag3", "[95,68,115,88]", bag),
                ("btn_close", "[150,5,178,23]", button),
                ("btn_page_up", "[85,5,105,23]", button),
                ("btn_page_down", "[110,5,130,23]", button),
                ("string_page", "[5,5,80,23]", text),
                ("string_item_name", "[5,95,145,115]", text),
                ("text_weight", "[5,116,130,138]", text),
                ("btn_gold", "[140,95,160,115]", button),
            ],
        ),
        (
            "storage",
            vec![
                ("store0", "[5,40,25,60]", storage),
                ("store1", "[35,40,55,60]", storage),
                ("bag0", "[5,68,25,88]", bag),
                ("bag1", "[35,68,55,88]", bag),
                ("bag2", "[65,68,85,88]", bag),
                ("bag3", "[95,68,115,88]", bag),
                ("btn_close", "[150,5,178,23]", button),
                ("btn_page_up", "[85,5,105,23]", button),
                ("btn_page_down", "[110,5,130,23]", button),
                ("string_page", "[5,5,80,23]", text),
                ("string_item_name", "[5,95,60,115]", text),
                ("string_wareitem_name", "[5,116,60,138]", text),
                ("btn_gold", "[140,95,160,115]", button),
                ("btn_gold_warehouse", "[140,116,160,137]", button),
            ],
        ),
        (
            "confirm_box",
            vec![
                ("text_msg", "[5,5,175,45]", text),
                ("btn_ok", "[5,55,75,80]", button),
                ("btn_cancel", "[90,55,170,80]", button),
            ],
        ),
        (
            "loot",
            vec![
                ("loot0", "[0,0,20,20]", "kind='area'\narea_kind='items_loot'"),
                ("loot2", "[25,0,45,20]", "kind='area'\narea_kind='items_loot'"),
                ("text_money", "[5,32,65,50]", text),
                ("btn_take_all", "[5,56,65,74]", button),
                ("btn_close", "[150,0,179,20]", button),
            ],
        ),
    ] {
        let children: String = controls
            .iter()
            .map(|(id, rect, kind)| node("root.children", id, rect, kind))
            .collect();
        content.layouts.insert(
            format!("ui/{name}-test.cslayout"),
            layout_source("[0,0,180,140]", &children),
        );
    }
    npc_templates(content);
}

fn shown(front: &FrontRuntime, name: &str) -> bool {
    front
        .ui
        .windows
        .named_window(name)
        .and_then(|id| front.ui.windows.window(id))
        .is_some_and(|window| window.accepts_input())
}

fn text(front: &FrontRuntime, window: &str, name: &str) -> String {
    let node = window_tree(front, window)
        .node(control(front, window, name))
        .unwrap();
    assert!(
        node.text.is_some(),
        "{window}.{name} has no live text; {:?}",
        front.state()
    );
    node.text.clone().unwrap()
}

fn frames(front: &mut FrontRuntime, clock: &mut FrameLoop, count: u8) {
    for _ in 0..count {
        clock.run(front);
    }
}

fn ui_click(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    window: &str,
    control: &str,
    button: MouseButton,
) {
    let at = point(front, window, control);
    mouse(front, clock, button, ButtonState::Pressed, at);
    mouse(front, clock, button, ButtonState::Released, at);
    frames(front, clock, 8);
}

fn drag(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, from: &str, to: &str) {
    let start = point(front, window, from);
    let end = point(front, window, to);
    mouse(front, clock, MouseButton::Left, ButtonState::Pressed, start);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, end);
    frames(front, clock, 8);
}

fn enter(front: &mut FrontRuntime, clock: &mut FrameLoop, value: &str) {
    assert!(shown(front, "count_dialog"));
    front.queue_input(InputEvent::Text(cs_platform::input::TextEvent::Chars(
        value.into(),
    )));
    clock.run(front);
    named_key(front, clock, KeyCode::Enter, NamedKey::Enter);
    frames(front, clock, 8);
}

fn fired(front: &mut FrontRuntime, clock: &mut FrameLoop, action: u16) {
    front.send_world(ClientMessage::Emote { action }).unwrap();
    frames(front, clock, 8);
}

fn outcome(seq: u16, code: ItemCode) -> ServerMessage {
    ServerMessage::ItemResult {
        seq,
        code,
        detail: None,
    }
}

fn update(reason: InventoryReason, money: u64, changes: Vec<(Pos, Option<ItemInst>)>) -> ServerMessage {
    ServerMessage::InventoryUpdate {
        reason,
        changes: changes
            .into_iter()
            .map(|(pos, inst)| SlotChange { pos, inst })
            .collect(),
        money: Some(money),
        weight: None,
        areas: None,
        notice: None,
    }
}

fn shop(price: u64) -> ServerMessage {
    ServerMessage::ShopOpen {
        npc: NPC,
        shop: 3,
        currency: 0,
        tax_percent: 37,
        grant: None,
        pages: 3,
        page_size: 2,
        entries: vec![ShopEntry {
            item: 100,
            page: 1,
            place: 0,
            price,
            stock: Some(20),
        }],
    }
}

fn warehouse(money: u64, slots: Vec<(u16, ItemInst)>) -> ServerMessage {
    ServerMessage::StorageOpen {
        npc: NPC,
        area: STORE,
        size: 4,
        pages: 2,
        money,
        slots: slots
            .into_iter()
            .map(|(index, inst)| ItemSlot {
                pos: at(STORE, index),
                inst,
            })
            .collect(),
    }
}

fn close(window: NpcWindow) -> ClientMessage {
    ClientMessage::NpcWindowClose {
        npc: NPC,
        window,
        code: None,
        detail: None,
    }
}

fn server_close(window: NpcWindow) -> ServerMessage {
    ServerMessage::NpcWindowClose {
        npc: NPC,
        window,
        code: Some(ItemCode::TooFar),
        detail: None,
    }
}

#[test]
fn t_iwn_08_menu_shop_and_repair() {
    let select = |menu| ClientMessage::NpcMenuChoice {
        npc: NPC,
        menu,
        choice: 2,
    };
    let buy = |seq, price| ClientMessage::ShopBuy {
        seq,
        npc: NPC,
        shop: 3,
        item: 100,
        count: 2,
        to: Some(at(BAG, 0)),
        price,
        page: 1,
        place: 0,
    };
    let sell = ClientMessage::ShopSell {
        seq: 2,
        npc: NPC,
        at: at(BAG, 0),
        serial: 100,
        count: 3,
        price: 20,
    };
    let repair = ClientMessage::Repair {
        seq: 3,
        npc: NPC,
        at: at(WORN, 0),
        serial: 200,
        price: 20,
    };
    let open_repair = ServerMessage::RepairOpen {
        npc: NPC,
        price_percent: 100,
    };
    let mut worn = stack(200, 1);
    worn.durability = 5;
    let mut wares = stack(100, 4);
    wares.durability = 10;
    let mut bought = wares.clone();
    bought.count = 6;
    let mut remaining = wares.clone();
    remaining.count = 3;
    let mut fixed = worn.clone();
    fixed.durability = 10;
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(200, 0, 100, vec![(at(BAG, 0), wares), (at(WORN, 0), worn)]),
        )
        .on_send(
            ClientMessage::Emote { action: 0 },
            [(
                0,
                ServerMessage::NpcMenu {
                    npc: NPC,
                    menu: 1,
                    mall_shown: None,
                },
            )],
        )
        .on_send(
            select(1),
            [(
                3,
                ServerMessage::NpcMenu {
                    npc: NPC,
                    menu: 2,
                    mall_shown: None,
                },
            )],
        )
        .on_send(select(2), [(0, shop(13))])
        .on_send(
            buy(0, 13),
            [(0, outcome(0, ItemCode::PriceChanged)), (0, shop(17))],
        )
        .on_send(
            buy(1, 17),
            [
                (
                    0,
                    update(InventoryReason::Buy, 166, vec![(at(BAG, 0), Some(bought))]),
                ),
                (0, shop(17)),
                (0, outcome(1, ItemCode::Ok)),
            ],
        )
        .on_send(
            sell.clone(),
            [
                (
                    0,
                    update(InventoryReason::Sell, 226, vec![(at(BAG, 0), Some(remaining))]),
                ),
                (0, outcome(2, ItemCode::Ok)),
            ],
        )
        .on_send(ClientMessage::Emote { action: 1 }, [(0, open_repair.clone())])
        .on_send(
            repair.clone(),
            [
                (
                    0,
                    update(InventoryReason::Repair, 206, vec![(at(WORN, 0), Some(fixed))]),
                ),
                (0, outcome(3, ItemCode::Ok)),
            ],
        )
        .on_send(
            ClientMessage::Emote { action: 2 },
            [(
                0,
                ServerMessage::NpcMenu {
                    npc: NPC,
                    menu: 2,
                    mall_shown: None,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 3 },
            [
                (
                    0,
                    ServerMessage::NpcMenu {
                        npc: NPC,
                        menu: 2,
                        mall_shown: None,
                    },
                ),
                (2, server_close(NpcWindow::Menu)),
            ],
        )
        .on_send(
            ClientMessage::Emote { action: 4 },
            [(0, shop(21)), (2, server_close(NpcWindow::Shop))],
        )
        .on_send(
            ClientMessage::Emote { action: 5 },
            [(0, open_repair), (2, server_close(NpcWindow::Repair))],
        );
    let (mut front, mut clock, log) = start(script, false);
    fired(&mut front, &mut clock, 0);
    assert_eq!(text(&front, "npc_menu", "Text_Title"), "Choose a service");
    assert_eq!(text(&front, "npc_menu", "choice_label"), "Browse wares");
    let menu = window_tree(&front, "npc_menu");
    assert!(
        menu.node(control(&front, "npc_menu", "disabled"))
            .unwrap()
            .disabled
    );
    assert!(!menu.is_visible(control(&front, "npc_menu", "hidden")));
    ui_click(&mut front, &mut clock, "npc_menu", "disabled", MouseButton::Left);
    assert_eq!(
        logged(
            &log,
            &ClientMessage::NpcMenuChoice {
                npc: NPC,
                menu: 1,
                choice: 0
            }
        ),
        0
    );
    ui_click(&mut front, &mut clock, "npc_menu", "choose", MouseButton::Left);
    assert!(shown(&front, "npc_menu"));
    ui_click(&mut front, &mut clock, "npc_menu", "choose", MouseButton::Left);
    assert!(!shown(&front, "npc_menu"));
    assert_eq!(logged(&log, &select(1)), 1);
    assert_eq!(logged(&log, &select(2)), 1);
    assert_eq!(text(&front, "shop", "string_page"), "Page 1 of 3");
    // The item tooltip carries the quote, so stock and sale cells have no plain label drawn over it (assets#3).
    for cell in ["shop0", "bag0"] {
        let node = window_tree(&front, "shop")
            .node(control(&front, "shop", cell))
            .unwrap();
        assert_eq!(
            (node.tooltip.as_ref(), node.tooltip_colour),
            (None, None),
            "{cell}"
        );
    }
    for page in [2, 3, 3] {
        ui_click(&mut front, &mut clock, "shop", "btn_page_down", MouseButton::Left);
        assert_eq!(text(&front, "shop", "string_page"), format!("Page {page} of 3"));
    }
    ui_click(&mut front, &mut clock, "shop", "btn_page_up", MouseButton::Left);
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "1");
    enter(&mut front, &mut clock, "2");
    assert_eq!(logged(&log, &buy(0, 13)), 1);
    assert_eq!(text(&front, "shop", "string_page"), "Page 2 of 3");
    drag(&mut front, &mut clock, "shop", "shop0", "bag2");
    enter(&mut front, &mut clock, "2");
    assert_eq!(logged(&log, &buy(1, 17)), 1);
    drag(&mut front, &mut clock, "shop", "bag0", "shop0");
    assert!(!shown(&front, "count_dialog"));
    assert_eq!(text(&front, "confirm_box", "text_msg"), "Sell fixture items?");
    ui_click(&mut front, &mut clock, "confirm_box", "btn_ok", MouseButton::Left);
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "6");
    enter(&mut front, &mut clock, "3");
    assert_eq!(logged(&log, &sell), 1);
    ui_click(&mut front, &mut clock, "shop", "btn_close", MouseButton::Left);
    fired(&mut front, &mut clock, 1);
    click(&mut front, &mut clock, "worn0");
    assert_eq!(logged(&log, &repair), 1);
    assert_eq!(
        item_core(&front).copy.slots.get(&(WORN, 0)).unwrap().durability,
        10
    );
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    fired(&mut front, &mut clock, 2);
    ui_click(&mut front, &mut clock, "npc_menu", "btn_close", MouseButton::Left);
    for (action, name, window) in [
        (3, "npc_menu", NpcWindow::Menu),
        (4, "shop", NpcWindow::Shop),
        (5, "inventory", NpcWindow::Repair),
    ] {
        assert_eq!(logged(&log, &close(window)), 1);
        fired(&mut front, &mut clock, action);
        assert!(!shown(&front, name));
        assert_eq!(logged(&log, &close(window)), 1);
    }
    let lines = front.hud().unwrap().lines();
    assert_eq!(lines.iter().filter(|line| line.text == "Out of range").count(), 3);
    assert!(lines.iter().any(|line| line.text == "Quote replaced"));
    assert!(
        lines
            .iter()
            .any(|line| line.text == "Bought 2 fixture items for 34" && line.colour == 0xff224466)
    );
    assert!(
        lines
            .iter()
            .any(|line| line.text == "Sold 3 fixture items for 60" && line.colour == 0xff224466)
    );
}

#[test]
fn q1031_iwn_014_repair_refusal_text_uses_request_fallbacks() {
    use cs_client::session::messages::ItemDetail;
    use cs_formats::strings;

    const SCOPED: &str = "\"items.code.repair.failed\"='Repair failed'\n";
    const REQUEST: &str = "\"items.code.repair\"='Repair refused'\n";
    const CODE: &str = "\"items.code.failed\"='Request failed'\n";
    const DETAIL: &str = "\"items.test.detail\"='Server detail: {reason}'\n";
    for (entries, detail, expected) in [
        ([SCOPED, REQUEST, CODE, DETAIL], false, Some("Repair failed")),
        (["", REQUEST, CODE, DETAIL], false, Some("Repair refused")),
        (["", REQUEST, "", DETAIL], false, Some("Repair refused")),
        (["", "", CODE, DETAIL], false, Some("Request failed")),
        (["", "", "", DETAIL], false, None),
        (
            [SCOPED, REQUEST, CODE, DETAIL],
            true,
            Some("Server detail: tool unavailable"),
        ),
    ] {
        let mut worn = stack(200, 1);
        worn.durability = 5;
        let repair = ClientMessage::Repair {
            seq: 0,
            npc: NPC,
            at: at(WORN, 0),
            serial: worn.serial,
            price: 20,
        };
        let script = WorldScript::new(OWN)
            .at(0, snapshot(200, 0, 100, vec![(at(WORN, 0), worn)]))
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(
                    0,
                    ServerMessage::RepairOpen {
                        npc: NPC,
                        price_percent: 100,
                    },
                )],
            )
            .on_send(
                repair.clone(),
                [(
                    0,
                    ServerMessage::ItemResult {
                        seq: 0,
                        code: ItemCode::Failed,
                        detail: detail.then(|| ItemDetail {
                            text: "items.test.detail".parse().unwrap(),
                            args: vec!["tool unavailable".into()],
                        }),
                    },
                )],
            );
        let (mut front, mut clock, log) = start(script, false);
        let mut catalog = strings::Catalog::new("en").unwrap();
        let table = strings::parse_source("en", "items", entries.concat().as_bytes()).unwrap();
        catalog
            .insert("strings/en/items.csstr", strings::write(&table).unwrap())
            .unwrap();
        front.content.strings = std::sync::Arc::new(catalog);

        fired(&mut front, &mut clock, 1);
        let before = front.hud().unwrap().lines().len();
        click(&mut front, &mut clock, "worn0");
        assert_eq!(logged(&log, &repair), 1);
        let lines = front.hud().unwrap().lines();
        let new_lines: Vec<_> = lines
            .iter()
            .skip(before)
            .map(|line| (line.text.as_str(), line.colour))
            .collect();
        assert_eq!(new_lines, expected.map(|text| (text, 0xffff3b3b)).as_slice());
    }
}

#[test]
fn q1032_iwn_065_server_close_uses_window_scoped_texts() {
    use cs_formats::strings;

    const SCOPED: &str = "\"items.code.repair.too_far\"='Repair: too far'\n";
    const WINDOW: &str = "\"items.code.repair\"='Repair closed'\n";
    const CODE: &str = "\"items.code.too_far\"='Too far away'\n";
    for (entries, expected) in [
        ([SCOPED, WINDOW, CODE], Some("Repair: too far")),
        (["", WINDOW, CODE], Some("Repair closed")),
        (["", "", CODE], Some("Too far away")),
        (["", "", ""], None),
    ] {
        let script = WorldScript::new(OWN)
            .at(0, snapshot(200, 0, 100, vec![]))
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(
                    0,
                    ServerMessage::RepairOpen {
                        npc: NPC,
                        price_percent: 100,
                    },
                )],
            )
            .on_send(
                ClientMessage::Emote { action: 2 },
                [(0, server_close(NpcWindow::Repair))],
            );
        let (mut front, mut clock, _log) = start(script, false);
        let mut catalog = strings::Catalog::new("en").unwrap();
        let table = strings::parse_source("en", "items", entries.concat().as_bytes()).unwrap();
        catalog
            .insert("strings/en/items.csstr", strings::write(&table).unwrap())
            .unwrap();
        front.content.strings = std::sync::Arc::new(catalog);

        fired(&mut front, &mut clock, 1);
        let before = front.hud().unwrap().lines().len();
        fired(&mut front, &mut clock, 2);
        let lines = front.hud().unwrap().lines();
        let new_lines: Vec<_> = lines.iter().skip(before).map(|line| line.text.as_str()).collect();
        assert_eq!(new_lines, expected.as_slice());
    }
}

#[test]
fn t_iwn_08_profiled_shop_paging_right_click_and_count_failures() {
    use cs_platform::input::{WheelSource, WheelSteps};
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                20,
                0,
                100,
                vec![(at(BAG, 0), stack(100, 1)), (at(BAG, 1), stack(200, 1))],
            ),
        )
        .on_send(ClientMessage::Emote { action: 0 }, [(0, shop(13))]);
    let (mut front, mut clock, log) = start_with(
        script,
        false,
        r#"
[iwn.shop]
right_click_buy = false
right_click_sell = true
[iwn.page_keys]
prev = ["PageUp"]
next = ["PageDown"]
[iwn]
page_wheel = true
"#,
        "0.05",
    );
    fired(&mut front, &mut clock, 0);
    named_key(&mut front, &mut clock, KeyCode::PageDown, NamedKey::PageDown);
    assert_eq!(text(&front, "shop", "string_page"), "Page 2 of 3");
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: 1.0,
        source: WheelSource::Lines,
    }));
    clock.run(&mut front);
    assert_eq!(text(&front, "shop", "string_page"), "Page 1 of 3");
    assert_eq!(front.input.frame.mouse.wheel, [0.0; 2]);
    named_key(&mut front, &mut clock, KeyCode::PageDown, NamedKey::PageDown);
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    assert!(!shown(&front, "count_dialog"));
    drag(&mut front, &mut clock, "shop", "shop0", "bag3");
    enter(&mut front, &mut clock, "51");
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "51");
    for _ in 0..2 {
        named_key(&mut front, &mut clock, KeyCode::Backspace, NamedKey::Backspace);
    }
    enter(&mut front, &mut clock, "2");
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "2");
    for expected in ["Count exceeds stack capacity", "Insufficient balance"] {
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == expected),
            "{expected}"
        );
    }
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    ui_click(&mut front, &mut clock, "shop", "bag0", MouseButton::Right);
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "1");
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    ui_click(&mut front, &mut clock, "shop", "bag1", MouseButton::Right);
    assert!(shown(&front, "confirm_box"));
    let region = |name| {
        let window = front.ui.windows.named_window(name).unwrap();
        front.ui.windows.window(window).unwrap().rect()
    };
    let [l, t, r, b] = region("shop");
    let [cl, ct, cr, cb] = region("confirm_box");
    assert_eq!((l + r) / 2, (cl + cr) / 2);
    assert_eq!((t + b) / 2 - front.ui.windows.scale().pixels(80), (ct + cb) / 2);
    assert!(!log.messages().iter().any(|entry| matches!(
        entry.message,
        ClientMessage::ShopBuy { .. } | ClientMessage::ShopSell { .. }
    )));
}

#[test]
fn t_iwn_08_storage_right_click_and_occupied_drop_policy() {
    let move_bag = ClientMessage::ItemMove {
        seq: 0,
        from: at(BAG, 0),
        to: at(BAG, 1),
        serial: 400,
        count: 0,
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(20, 0, 100, vec![(at(BAG, 0), stack(400, 1))]))
        .on_send(
            ClientMessage::Emote { action: 0 },
            [(0, warehouse(25, vec![(0, stack(200, 1)), (1, stack(300, 1))]))],
        )
        .on_send(
            move_bag.clone(),
            [
                (
                    0,
                    update(
                        InventoryReason::Move,
                        20,
                        vec![(at(BAG, 0), None), (at(BAG, 1), Some(stack(400, 1)))],
                    ),
                ),
                (0, outcome(0, ItemCode::Ok)),
            ],
        );
    let (mut front, mut clock, log) = start_with(
        script,
        false,
        r#"
[iwn.storage]
right_click_move=true
swap=false
[iwn.page_keys]
prev=["PageUp"]
next=["PageDown"]
[iwn]
tints=[{when="durability = 0",colour=0xff135789,windows=["storage"],roles=["inv"]}]
"#,
        "0.05",
    );
    fired(&mut front, &mut clock, 0);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let bag = window_tree(&front, "storage")
        .node(control(&front, "storage", "bag0"))
        .unwrap()
        .rect;
    assert_eq!(
        draw.quads
            .iter()
            .filter(|quad| quad.colour == 0xff135789)
            .map(|quad| quad.rect)
            .collect::<Vec<_>>(),
        [bag.map(|value| value as f32)]
    );
    drag(&mut front, &mut clock, "storage", "store0", "store1");
    assert!(
        !log.messages()
            .iter()
            .any(|entry| matches!(entry.message, ClientMessage::ItemMove { .. }))
    );
    drag(&mut front, &mut clock, "storage", "bag0", "bag1");
    assert_eq!(logged(&log, &move_bag), 1);
    named_key(&mut front, &mut clock, KeyCode::PageDown, NamedKey::PageDown);
    assert_eq!(text(&front, "storage", "string_page"), "Page 2 of 2");
    ui_click(&mut front, &mut clock, "storage", "bag1", MouseButton::Right);
    assert!(log.messages().iter().any(|entry| matches!(entry.message,
        ClientMessage::ItemMove { from, to, .. } if from == at(BAG, 1) && to == at(STORE, 2))));
}

#[test]
fn t_iwn_08_storage_moves_and_money() {
    let original = stack(100, 5);
    let stored = stack(100, 1);
    let movement = |seq, from, to, count| ClientMessage::ItemMove {
        seq,
        from,
        to,
        serial: 100,
        count,
    };
    let deposit = movement(0, at(BAG, 0), at(STORE, 0), 2);
    let shift = movement(1, at(STORE, 0), at(STORE, 1), 2);
    let withdraw = movement(2, at(STORE, 1), at(BAG, 0), 1);
    let cash_in = ClientMessage::MoneyMove {
        seq: 3,
        from: MoneyPlace::Carried,
        to: MoneyPlace::Storage,
        amount: 15,
    };
    let cash_out = ClientMessage::MoneyMove {
        seq: 4,
        from: MoneyPlace::Storage,
        to: MoneyPlace::Carried,
        amount: 10,
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(100, 0, 100, vec![(at(BAG, 0), original)]))
        .on_send(
            ClientMessage::Emote { action: 0 },
            [(0, warehouse(25, vec![(0, stored.clone())]))],
        )
        .on_send(
            deposit.clone(),
            [
                (
                    0,
                    update(
                        InventoryReason::Storage,
                        100,
                        vec![
                            (at(BAG, 0), Some(stack(100, 3))),
                            (at(STORE, 0), Some(stack(100, 3))),
                        ],
                    ),
                ),
                (0, outcome(0, ItemCode::Ok)),
            ],
        )
        .on_send(
            shift.clone(),
            [
                (
                    0,
                    update(
                        InventoryReason::Storage,
                        100,
                        vec![
                            (at(STORE, 0), Some(stored.clone())),
                            (at(STORE, 1), Some(stack(100, 2))),
                        ],
                    ),
                ),
                (0, outcome(1, ItemCode::Ok)),
            ],
        )
        .on_send(
            withdraw.clone(),
            [
                (
                    0,
                    update(
                        InventoryReason::Storage,
                        100,
                        vec![
                            (at(STORE, 1), Some(stored.clone())),
                            (at(BAG, 0), Some(stack(100, 4))),
                        ],
                    ),
                ),
                (0, outcome(2, ItemCode::Ok)),
            ],
        )
        .on_send(
            cash_in.clone(),
            [
                (0, update(InventoryReason::Storage, 85, vec![])),
                (0, warehouse(40, vec![(0, stored.clone()), (1, stored.clone())])),
                (0, outcome(3, ItemCode::Ok)),
            ],
        )
        .on_send(
            cash_out.clone(),
            [
                (0, update(InventoryReason::Storage, 95, vec![])),
                (0, warehouse(30, vec![(0, stored.clone()), (1, stored)])),
                (0, outcome(4, ItemCode::Ok)),
            ],
        )
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(0, warehouse(30, vec![])), (2, server_close(NpcWindow::Storage))],
        );
    let (mut front, mut clock, log) = start(script, false);
    fired(&mut front, &mut clock, 0);
    ui_click(
        &mut front,
        &mut clock,
        "storage",
        "btn_page_down",
        MouseButton::Left,
    );
    drag(&mut front, &mut clock, "storage", "bag0", "store1");
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "5");
    enter(&mut front, &mut clock, "2");
    assert_eq!(logged(&log, &deposit), 1);
    ui_click(
        &mut front,
        &mut clock,
        "storage",
        "btn_page_up",
        MouseButton::Left,
    );
    drag(&mut front, &mut clock, "storage", "store0", "store1");
    enter(&mut front, &mut clock, "2");
    assert_eq!(logged(&log, &shift), 1);
    drag(&mut front, &mut clock, "storage", "store1", "bag3");
    enter(&mut front, &mut clock, "1");
    assert_eq!(logged(&log, &withdraw), 1);
    ui_click(
        &mut front,
        &mut clock,
        "storage",
        "btn_page_down",
        MouseButton::Left,
    );
    ui_click(&mut front, &mut clock, "storage", "btn_gold", MouseButton::Left);
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "");
    enter(&mut front, &mut clock, "15");
    assert_eq!(logged(&log, &cash_in), 1);
    assert_eq!(text(&front, "storage", "string_page"), "Page 2 of 2");
    ui_click(
        &mut front,
        &mut clock,
        "storage",
        "btn_gold_warehouse",
        MouseButton::Left,
    );
    enter(&mut front, &mut clock, "10");
    assert_eq!(logged(&log, &cash_out), 1);
    assert_eq!(text(&front, "storage", "string_item_name"), "95");
    assert_eq!(text(&front, "storage", "string_wareitem_name"), "30");
    ui_click(&mut front, &mut clock, "storage", "btn_close", MouseButton::Left);
    assert_eq!(logged(&log, &close(NpcWindow::Storage)), 1);
    fired(&mut front, &mut clock, 1);
    assert!(!shown(&front, "storage"));
    assert!(item_core(&front).copy.storage.is_none());
    assert_eq!(logged(&log, &close(NpcWindow::Storage)), 1);
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Out of range")
    );
}

fn loot_contents(money: u64, indices: &[u8]) -> ServerMessage {
    ServerMessage::LootContents {
        bundle: BUNDLE,
        money,
        entries: indices
            .iter()
            .map(|&index| LootEntry {
                index,
                item: 100,
                count: 2,
            })
            .collect(),
    }
}

#[test]
fn t_iwn_12_loot_from_corpse_and_bundle() {
    let open = ClientMessage::LootOpen { bundle: BUNDLE };
    let take = |seq, index| ClientMessage::LootTake {
        seq,
        bundle: BUNDLE,
        index,
    };
    let script = WorldScript::new(OWN)
        .at(
            0,
            ServerMessage::LootAvailable {
                bundle: BUNDLE,
                corpse: Some(CORPSE),
            },
        )
        .at(0, target_spawn(CORPSE, EntityKind::Monster, 0.0, 2.0, 2, 0))
        .at(0, target_spawn(BUNDLE, EntityKind::Item, 0.0, 2.0, 0, 0))
        .at(1, loot_contents(900, &[0]))
        .on_send(
            ClientMessage::Emote { action: 20 },
            [(
                0,
                ServerMessage::Death {
                    id: CORPSE,
                    killer: Some(OWN),
                },
            )],
        )
        .on_send(open.clone(), [(0, loot_contents(12, &[2, 0]))])
        .on_send(take(0, Some(0)), [(0, outcome(0, ItemCode::Failed))])
        .on_send(
            take(1, Some(0)),
            [
                (0, loot_contents(12, &[2])),
                (0, outcome(1, ItemCode::Ok)),
                (
                    0,
                    ServerMessage::LootNotice {
                        taker: "Test Player".into(),
                        receiver: "Test Player".into(),
                        item: 100,
                        count: 1,
                    },
                ),
            ],
        )
        .on_send(
            take(2, None),
            [(0, outcome(2, ItemCode::Ok)), (6, loot_contents(0, &[2]))],
        )
        .on_send(
            take(3, Some(2)),
            [
                (
                    0,
                    ServerMessage::LootClosed {
                        bundle: BUNDLE,
                        reason: LootCloseReason::Empty,
                    },
                ),
                (0, outcome(3, ItemCode::Ok)),
                (
                    0,
                    ServerMessage::LootNotice {
                        taker: "Picker".into(),
                        receiver: "Friend".into(),
                        item: 100,
                        count: 2,
                    },
                ),
                (
                    0,
                    ServerMessage::LootNotice {
                        taker: "Picker".into(),
                        receiver: "Test Player".into(),
                        item: 0,
                        count: 12,
                    },
                ),
                (
                    0,
                    ServerMessage::LootNotice {
                        taker: "Picker".into(),
                        receiver: "Friend".into(),
                        item: 0,
                        count: 47,
                    },
                ),
            ],
        )
        .on_send(
            open.clone(),
            [(0, loot_contents(1, &[0])), (12, loot_contents(3, &[0]))],
        )
        .on_send(open.clone(), [(0, loot_contents(1, &[0]))])
        .on_send(open.clone(), [(0, loot_contents(1, &[0]))])
        .on_send(open.clone(), [(0, loot_contents(1, &[0]))])
        .on_send(
            ClientMessage::Emote { action: 21 },
            [(
                0,
                ServerMessage::LootClosed {
                    bundle: BUNDLE,
                    reason: LootCloseReason::Gone,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 22 },
            [(
                0,
                ServerMessage::LootClosed {
                    bundle: BUNDLE,
                    reason: LootCloseReason::TooFar,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 23 },
            [(
                0,
                ServerMessage::LootClosed {
                    bundle: BUNDLE,
                    reason: LootCloseReason::NotAllowed,
                },
            )],
        )
        .on_send(open.clone(), [(0, loot_contents(1, &[0]))])
        .on_send(open.clone(), [(0, loot_contents(1, &[0]))])
        .on_send(open.clone(), [(0, loot_contents(1, &[0]))])
        .on_send(
            ClientMessage::Emote { action: 25 },
            [(
                0,
                ServerMessage::EntityDespawn {
                    id: CORPSE,
                    reason: cs_client::session::messages::DespawnReason::OutOfRange,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 26 },
            [(0, entity_spawn(BUNDLE, EntityKind::Item, [0.0, 0.0, 1.0]))],
        )
        .on_send(
            ClientMessage::Emote { action: 24 },
            [
                (
                    0,
                    ServerMessage::Death {
                        id: OWN,
                        killer: None,
                    },
                ),
                (0, loot_contents(99, &[0])),
            ],
        );
    let (mut front, mut clock, log) = start_with(script, false, "[iwn.loot]\noffset=[0,-12]", "0.05");
    let mut picks = PickFixture::default();
    picks.body(CORPSE, true, true);
    assert!(!shown(&front, "loot"));
    assert!(item_core(&front).copy.loot.is_none());
    assert_eq!(store(&front).get(BUNDLE).unwrap().bundle_corpse, Some(CORPSE));
    fired(&mut front, &mut clock, 20);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front)
            .get(CORPSE)
            .is_some_and(|corpse| corpse.life == cs_world::entities::Life::Corpse)
    });
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    frames(&mut front, &mut clock, 2);
    assert_eq!(logged(&log, &open), 1);
    assert!(picks.corpse_queried);
    assert!(shown(&front, "loot"));
    let id = front.ui.windows.named_window("loot").unwrap();
    let rect = front.ui.windows.window(id).unwrap().rect();
    let cursor = item_core(&front).cursor.unwrap();
    assert_eq!(
        rect[1],
        (cursor.y as i32 - front.ui.windows.scale().pixels(12)).max(0)
    );
    assert_eq!(text(&front, "loot", "text_money"), "12");
    ui_click(&mut front, &mut clock, "loot", "loot0", MouseButton::Left);
    assert_eq!(logged(&log, &take(0, Some(0))), 1);
    let window = front.ui.windows.named_window("loot").unwrap();
    assert!(!item_core(&front).locked(window));
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Move refused")
    );
    ui_click(&mut front, &mut clock, "loot", "loot0", MouseButton::Left);
    assert_eq!(logged(&log, &take(1, Some(0))), 1);
    frames(&mut front, &mut clock, 2);
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Picked up fixture items")
    );
    let all = point(&front, "loot", "btn_take_all");
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        all,
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        all,
    );
    frames(&mut front, &mut clock, 2);
    assert_eq!(logged(&log, &take(2, None)), 1);
    assert_eq!(logged(&log, &take(3, Some(2))), 0);
    frames(&mut front, &mut clock, 10);
    assert_eq!(logged(&log, &take(3, Some(2))), 1);
    assert!(!shown(&front, "loot"));
    let lines = front.hud().unwrap().lines();
    assert!(
        lines
            .iter()
            .any(|line| line.text == "Picker found 2 fixture items for Friend" && line.colour == 0xff335577)
    );
    assert!(
        lines
            .iter()
            .any(|line| line.text == "Picker found 12 coins for Test Player" && line.colour == 0xff335577)
    );
    assert!(
        !front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text.contains("47 coins"))
    );

    // A linked bundle leaves with its corpse. A new spawn can be opened on its own.
    fired(&mut front, &mut clock, 25);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(CORPSE).is_none()
    });
    picks.bodies.clear();
    picks.body(BUNDLE, true, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    frames(&mut front, &mut clock, 2);
    assert_eq!(logged(&log, &open), 1);
    assert!(!shown(&front, "loot"));
    fired(&mut front, &mut clock, 26);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    frames(&mut front, &mut clock, 2);
    assert_eq!(logged(&log, &open), 2);
    assert!(shown(&front, "loot"));
    let close = point(&front, "loot", "btn_close");
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        close,
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        close,
    );
    frames(&mut front, &mut clock, 12);
    assert!(!shown(&front, "loot"));
    assert!(item_core(&front).copy.loot.is_none());

    for (ordinal, action) in (3..=5).zip(21..=23) {
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
        frames(&mut front, &mut clock, 2);
        assert_eq!(logged(&log, &open), ordinal);
        assert!(shown(&front, "loot"));
        fired(&mut front, &mut clock, action);
        assert!(!shown(&front, "loot"));
    }
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    frames(&mut front, &mut clock, 2);
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(!shown(&front, "loot"));

    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    frames(&mut front, &mut clock, 2);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyA);
    assert!(!shown(&front, "loot"));

    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    frames(&mut front, &mut clock, 2);
    assert!(shown(&front, "loot"));
    fired(&mut front, &mut clock, 24);
    assert!(!shown(&front, "loot"));
    assert!(item_core(&front).copy.loot.is_none());
}
