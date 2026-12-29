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

/// Gives `window` the styles MAP-210 gives it (Q-2281), as its layout would.
pub(super) fn style_window(front: &mut FrontRuntime, window: &str, styles: &[layout::WindowStyle]) {
    let ui = &mut front.ui.windows;
    let id = ui.named_window(window).unwrap();
    for style in styles {
        ui.add_layout_style(id, *style);
    }
}

pub(super) const MENU_STYLES: [layout::WindowStyle; 2] =
    [layout::WindowStyle::HidesOthers, layout::WindowStyle::HideOnMove];

// MAP-210 (Q-2281), UIS-023, IWN-061, IWN-062, IWN-070: with the menu `hides_others` and `hide_on_move`, a
// sub-menu choice still replaces the menu, and a shop or storage choice still opens its window, which hides the menu:
// the choice ended the menu, so no `NpcWindowClose { menu }` goes out, and the window stays open.
#[test]
fn map_210_q2281_shop_and_storage_open_from_a_hiding_menu() {
    let select = |menu| ClientMessage::NpcMenuChoice {
        npc: NPC,
        menu,
        choice: 2,
    };
    let menu = |menu| {
        [(
            0,
            ServerMessage::NpcMenu {
                npc: NPC,
                menu,
                mall_shown: None,
            },
        )]
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(200, 0, 100, vec![]))
        .on_send(ClientMessage::Emote { action: 0 }, menu(1))
        .on_send(select(1), menu(2))
        .on_send(select(2), [(0, shop(13))])
        .on_send(ClientMessage::Emote { action: 1 }, menu(3))
        .on_send(select(3), [(0, warehouse(50, vec![]))]);
    let (mut front, mut clock, log) = start(script, false);
    style_window(&mut front, "npc_menu", &MENU_STYLES);
    fired(&mut front, &mut clock, 0);
    assert!(shown(&front, "npc_menu"));
    ui_click(&mut front, &mut clock, "npc_menu", "choose", MouseButton::Left);
    assert!(shown(&front, "npc_menu"), "the sub-menu replaces the menu");
    ui_click(&mut front, &mut clock, "npc_menu", "choose", MouseButton::Left);
    assert_eq!(logged(&log, &select(2)), 1);
    assert!(shown(&front, "shop"), "the shop opens");
    assert!(!shown(&front, "npc_menu"));
    frames(&mut front, &mut clock, 4);
    assert!(shown(&front, "shop"), "the shop stays open");
    assert_eq!(logged(&log, &close(NpcWindow::Menu)), 0);
    assert_eq!(logged(&log, &close(NpcWindow::Shop)), 0);
    ui_click(&mut front, &mut clock, "shop", "btn_close", MouseButton::Left);
    assert_eq!(logged(&log, &close(NpcWindow::Shop)), 1);

    fired(&mut front, &mut clock, 1);
    assert!(shown(&front, "npc_menu"));
    ui_click(&mut front, &mut clock, "npc_menu", "choose", MouseButton::Left);
    assert_eq!(logged(&log, &select(3)), 1);
    assert!(shown(&front, "storage"), "storage opens");
    assert!(!shown(&front, "npc_menu"));
    frames(&mut front, &mut clock, 4);
    assert!(shown(&front, "storage"), "storage stays open");
    assert_eq!(logged(&log, &close(NpcWindow::Menu)), 0);
    assert_eq!(logged(&log, &close(NpcWindow::Storage)), 0);
}

// UIS-023 (Q-2473), IWN-015, IWN-062: the count dialog is a child dialog of the window it counts for. Over a
// `hides_others` shop it opens in front with focus while the shop stays open, and the purchase goes out; hiding the
// shop while the dialog shows hides the dialog too, and it answers nothing (no second purchase).
#[test]
fn uis_023_q2473_the_count_dialog_keeps_its_hiding_shop_and_hides_with_it() {
    let buy = ClientMessage::ShopBuy {
        seq: 0,
        npc: NPC,
        shop: 3,
        item: 100,
        count: 2,
        to: Some(at(BAG, 0)),
        price: 13,
        page: 1,
        place: 0,
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(200, 0, 100, vec![]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, shop(13))])
        .on_send(buy.clone(), [(0, outcome(0, ItemCode::Failed))]);
    let (mut front, mut clock, log) = start(script, false);
    fired(&mut front, &mut clock, 0);
    assert!(shown(&front, "shop"));
    style_window(&mut front, "shop", &[layout::WindowStyle::HidesOthers]);
    ui_click(&mut front, &mut clock, "shop", "btn_page_down", MouseButton::Left);
    let over_shop = |front: &FrontRuntime| {
        let windows = &front.ui.windows;
        let [shop, count] = ["shop", "count_dialog"].map(|name| windows.named_window(name).unwrap());
        let order: Vec<_> = windows.visible().map(|(id, _)| id).collect();
        let at = |id| order.iter().position(|&shown| shown == id);
        assert!(at(shop).is_some(), "the shop stays under its count dialog");
        assert!(at(count).is_some() && at(count) < at(shop));
        assert_eq!(windows.focused(), Some(count));
    };
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    over_shop(&front);
    enter(&mut front, &mut clock, "2");
    assert!(!shown(&front, "count_dialog"));
    assert!(shown(&front, "shop"));
    assert_eq!(logged(&log, &buy), 1);
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    over_shop(&front);
    let shop = front.ui.windows.named_window("shop").unwrap();
    front.ui.windows.hide(shop);
    frames(&mut front, &mut clock, 8);
    assert!(!shown(&front, "count_dialog"));
    let purchases = log
        .messages()
        .iter()
        .filter(|entry| matches!(entry.message, ClientMessage::ShopBuy { .. }))
        .count();
    assert_eq!(purchases, 1);
}

// T-UIS-07 (UIS-023, Q-2484), IWN-015: the count dialog over a `hides_others` shop is the shop's attached popup:
// three clicks on the shop leave it in front with focus and buy nothing, typed digits go into its entry and no key
// binding runs, its Cancel closes it, and the shop's close button works afterwards.
#[test]
fn t_uis_07_q2484_the_count_dialog_takes_the_shops_clicks_and_keys() {
    let script = WorldScript::new(OWN)
        .at(0, snapshot(200, 0, 100, vec![]))
        .on_send(ClientMessage::Emote { action: 0 }, [(0, shop(13))]);
    let (mut front, mut clock, log) = start(script, false);
    fired(&mut front, &mut clock, 0);
    style_window(&mut front, "shop", &[layout::WindowStyle::HidesOthers]);
    ui_click(&mut front, &mut clock, "shop", "btn_page_down", MouseButton::Left);
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    assert!(shown(&front, "count_dialog"));
    let child = crate::child_dialogs::ChildDialog {
        dialog: "count_dialog",
        owner: "shop",
        entry: Some((control(&front, "count_dialog", "edit_trade"), "7")),
        cancel: control(&front, "count_dialog", "btn_cancel"),
        close: Some(control(&front, "shop", "btn_close")),
    };
    crate::child_dialogs::check(&mut front, &mut clock, &child);
    assert!(
        !log.messages()
            .iter()
            .any(|entry| matches!(entry.message, ClientMessage::ShopBuy { .. }))
    );
    assert_eq!(logged(&log, &close(NpcWindow::Shop)), 1);
}

// MAP-210 (Q-2281), INP-078, IWN-095: walking closes a `hide_on_move` loot window and leaves nothing behind: no
// loot state, and the bundle's loot opens again.
#[test]
fn map_210_q2281_walking_closes_loot_and_it_opens_again() {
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
        .on_send(open.clone(), [(0, loot_contents(12, &[0]))])
        .on_send(open.clone(), [(0, loot_contents(12, &[0]))]);
    let (mut front, mut clock, log) = start(script, false);
    style_window(&mut front, "loot", &[layout::WindowStyle::HideOnMove]);
    let mut picks = PickFixture::default();
    picks.body(BUNDLE, true, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    frames(&mut front, &mut clock, 2);
    assert!(shown(&front, "loot"));
    let position = front.world_player().unwrap().position;
    key(&mut front, KeyCode::KeyW, true);
    step_player(&mut front, &mut clock);
    key(&mut front, KeyCode::KeyW, false);
    step_player(&mut front, &mut clock);
    frames(&mut front, &mut clock, 2);
    assert_ne!(
        front.world_player().unwrap().position,
        position,
        "the player walked"
    );
    assert!(!shown(&front, "loot"), "walking closes the loot window");
    assert!(item_core(&front).copy.loot.is_none());
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    frames(&mut front, &mut clock, 2);
    assert_eq!(logged(&log, &open), 2);
    assert!(shown(&front, "loot"), "the loot opens again");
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

[[row]]
id = 3
title = "items.test.menu"
choices = [
    { control = "disabled", action = "repair", label = "items.test.choice", enabled = false },
    { control = "hidden", action = "shop", label = "items.test.choice", shown = false },
    { control = "choose", action = "storage", label = "items.test.choice", label_control = "choice_label" },
]

[[row]]
id = 4
title = "items.test.menu"
choices = [
    { control = "disabled", action = "repair", label = "items.test.choice", enabled = false },
    { control = "hidden", action = "shop", label = "items.test.choice", shown = false },
    { control = "choose", action = "repair", label = "items.test.choice", label_control = "choice_label" },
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

/// A shop window laid out as a converted package's: the merchant grid (area kind 3) and the bag grid (area kind 11)
/// reuse the area IDs `0`, `1`, … in one group, the bag's count strings are the texts `0`, `1`, … and the merchant's
/// are `100`, `101`, … (`count_offset` 100). Root children: bag areas 0 – 3, merchant areas 4 – 5, bag counts 6 – 9,
/// merchant counts 10 – 11.
fn shared_id_shop(content: &mut FrontContent) {
    let text = "kind='text'\nfont={role='default',size=12}";
    let button = "kind='button'";
    let mut controls = Vec::new();
    for (index, x) in [5, 35, 65, 95].into_iter().enumerate() {
        controls.push((
            index.to_string(),
            format!("[{x},68,{},88]", x + 20),
            "kind='area'\narea_kind=11",
        ));
    }
    for (index, x) in [5, 35].into_iter().enumerate() {
        controls.push((
            index.to_string(),
            format!("[{x},40,{},60]", x + 20),
            "kind='area'\narea_kind=3",
        ));
    }
    for (index, x) in [5, 35, 65, 95].into_iter().enumerate() {
        controls.push((index.to_string(), format!("[{x},78,{},88]", x + 20), text));
    }
    for (index, x) in [5, 35].into_iter().enumerate() {
        controls.push(((index + 100).to_string(), format!("[{x},50,{},60]", x + 20), text));
    }
    for (id, rect, kind) in [
        ("btn_close", "[150,5,178,23]", button),
        ("btn_page_up", "[85,5,105,23]", button),
        ("btn_page_down", "[110,5,130,23]", button),
        ("string_page", "[5,5,80,23]", text),
        ("string_item_name", "[5,95,145,115]", text),
        ("text_weight", "[5,116,130,138]", text),
        ("btn_gold", "[140,95,160,115]", button),
    ] {
        controls.push((id.to_owned(), rect.to_owned(), kind));
    }
    let children: String = controls
        .iter()
        .map(|(id, rect, kind)| node("root.children", id, rect, kind))
        .collect();
    content.layouts.insert(
        "ui/shop-test.cslayout".into(),
        layout_source("[0,0,180,140]", &children),
    );
}

// T-IWN-08, IWN-062 (Q-2284): with three `iwn.shop.titles` rows (a range, an empty `shops`, none), a shop in the
// range shows only the first control and any other shop only the third; the empty row's control stays hidden.
#[test]
fn t_iwn_08_q2284_the_shop_shows_one_title_picture() {
    let opening = |shop| ServerMessage::ShopOpen {
        npc: NPC,
        shop,
        currency: 0,
        tax_percent: 0,
        grant: None,
        pages: 1,
        page_size: 2,
        entries: vec![],
    };
    let script = WorldScript::new(OWN)
        .on_send(ClientMessage::Emote { action: 0 }, [(0, opening(122_005))])
        .on_send(ClientMessage::Emote { action: 1 }, [(0, opening(3))]);
    let shape = |content: &mut FrontContent| {
        let image = "kind='image'";
        let children: String = [
            ("btn_close", "[150,5,178,23]", "kind='button'"),
            ("title_smith", "[5,5,80,23]", image),
            ("title_inn", "[5,5,80,23]", image),
            ("title_store", "[5,5,80,23]", image),
        ]
        .iter()
        .map(|&(id, rect, kind)| node("root.children", id, rect, kind))
        .collect();
        content.layouts.insert(
            "ui/shop-test.cslayout".into(),
            layout_source("[0,0,180,140]", &children),
        );
    };
    let (mut front, mut clock, _log) = start_shaped(
        script,
        false,
        r#"
[iwn.shop]
titles = [
    { control = 'title_smith', shops = [[122000, 122999], [222000, 222999]] },
    { control = 'title_inn', shops = [] },
    { control = 'title_store' },
]
"#,
        "0.05",
        shape,
    );
    let titles = |front: &FrontRuntime| {
        let tree = window_tree(front, "shop");
        ["title_smith", "title_inn", "title_store"]
            .map(|id| !tree.node(tree.find([id]).unwrap()).unwrap().hidden)
    };
    fired(&mut front, &mut clock, 0);
    assert!(shown(&front, "shop"));
    assert_eq!(
        titles(&front),
        [true, false, false],
        "shop 122005 is in the first row's range"
    );
    fired(&mut front, &mut clock, 1);
    assert!(shown(&front, "shop"));
    assert_eq!(
        titles(&front),
        [false, false, true],
        "shop 3 takes the row without shops"
    );
}

fn root_child(front: &FrontRuntime, window: &str, index: usize) -> cs_ui::NodeId {
    let tree = window_tree(front, window);
    *tree
        .node(tree.root().unwrap())
        .unwrap()
        .children()
        .get(index)
        .unwrap()
}

fn centre(front: &FrontRuntime, window: &str, node: cs_ui::NodeId) -> CursorPosition {
    let [l, t, r, b] = window_tree(front, window).node(node).unwrap().rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

// IWN-002, IWN-006, IWN-062, IWN-063: in a shop whose merchant and bag grids share area IDs, each cell's count
// string is its own row's (`count_offset`): the merchant rule `roles = ["shop"], show = "none"` clears only the
// merchant counts, the bag cells (role `inv`) show their stacks, a 1 included, and dragging the 7-stack onto the
// merchant grid opens the count dialog at 7.
#[test]
fn iwn_006_shop_bag_counts_survive_the_merchant_no_count_rule() {
    let item = |serial: u64, count: u32| ItemInst {
        serial,
        ..stack(100, count)
    };
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                20,
                0,
                100,
                vec![
                    (at(BAG, 0), item(1, 7)),
                    (at(BAG, 1), item(2, 45)),
                    (at(BAG, 2), item(3, 1)),
                ],
            ),
        )
        .on_send(
            ClientMessage::Emote { action: 0 },
            [(
                0,
                ServerMessage::ShopOpen {
                    npc: NPC,
                    shop: 3,
                    currency: 0,
                    tax_percent: 0,
                    grant: None,
                    pages: 1,
                    page_size: 2,
                    entries: vec![ShopEntry {
                        item: 100,
                        page: 0,
                        place: 0,
                        price: 13,
                        stock: None,
                    }],
                },
            )],
        );
    let (mut front, mut clock, log) = start_shaped(
        script,
        false,
        r#"
[iwn]
count_hide_at_most = 0
area_kinds = [
    {kind=3, role='shop', window='shop', count_offset=100},
    {kind=11, role='inv', area=1, window='shop'},
    {kind='items_bag',role='inv',area='bag',count_offset=20},
    {kind='items_worn',role='inv',area='worn'},
    {kind='items_extra',role='inv',area='extra_a'},
    {kind='items_loot',role='loot'},
    {kind='items_storage',role='storage'},
]
count_rules = [
    {when='', show='none', roles=['shop']},
    {when='', show='count', windows=['item_service'], hide_at_most=1},
    {when='stack_max > 1', show='count'},
]
[iwn.shop]
sell_confirm = 'false'
"#,
        "0.05",
        shared_id_shop,
    );
    fired(&mut front, &mut clock, 0);
    assert!(shown(&front, "shop"));
    let counts: Vec<_> = (6..12)
        .map(|index| {
            window_tree(&front, "shop")
                .node(root_child(&front, "shop", index))
                .unwrap()
                .text
                .clone()
        })
        .collect();
    let some = |text: &str| Some(text.to_owned());
    assert_eq!(
        counts,
        [some("7"), some("45"), some("1"), some(""), some(""), some("")],
        "bag counts 0 – 3, then merchant counts 100 – 101"
    );
    let from = centre(&front, "shop", root_child(&front, "shop", 0));
    let to = centre(&front, "shop", root_child(&front, "shop", 4));
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        from,
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        to,
    );
    frames(&mut front, &mut clock, 8);
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "7");
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 8);
    assert!(log.messages().iter().any(|entry| matches!(
        entry.message,
        ClientMessage::ShopSell {
            npc: NPC,
            at: Pos { area: BAG, index: 0 },
            serial: 1,
            count: 7,
            ..
        }
    )));
}

/// A shop window whose merchant grid has 24 cells, four rows of six (`shop0` – `shop23`), above four bag cells.
fn grid_shop(content: &mut FrontContent) {
    grid_shop_listed(content, &(0..24).collect::<Vec<_>>());
}

/// The 24-cell shop window with its merchant cells listed in the layout in `order`.
fn grid_shop_listed(content: &mut FrontContent, order: &[usize]) {
    let text = "kind='text'\nfont={role='default',size=12}";
    let button = "kind='button'";
    let mut controls = Vec::new();
    for &index in order {
        let (x, y) = (5 + 30 * (index % 6), 30 + 25 * (index / 6));
        controls.push((
            format!("shop{index}"),
            format!("[{x},{y},{},{}]", x + 20, y + 20),
            "kind='area'\narea_kind='items_shop'",
        ));
    }
    for index in 0..4 {
        let x = 5 + 30 * index;
        controls.push((
            format!("bag{index}"),
            format!("[{x},135,{},155]", x + 20),
            "kind='area'\narea_kind='items_bag'",
        ));
    }
    for (id, rect, kind) in [
        ("btn_close", "[150,5,178,23]", button),
        ("btn_page_up", "[85,5,105,23]", button),
        ("btn_page_down", "[110,5,130,23]", button),
        ("string_page", "[5,5,80,23]", text),
        ("string_item_name", "[5,160,145,175]", text),
        ("text_weight", "[5,176,130,188]", text),
        ("btn_gold", "[150,160,170,180]", button),
    ] {
        controls.push((id.to_owned(), rect.to_owned(), kind));
    }
    let children: String = controls
        .iter()
        .map(|(id, rect, kind)| node("root.children", id, rect, kind))
        .collect();
    content.layouts.insert(
        "ui/shop-test.cslayout".into(),
        layout_source("[0,0,200,190]", &children),
    );
}

/// Opens a one-page shop with `page_size` 12 on the 24-cell grid, listing `places`, with a 7-stack (serial 1) in
/// bag place 0.
fn grid_shop_session(places: &[u8]) -> (FrontRuntime, FrameLoop, Recording) {
    grid_shop_session_shaped(places, grid_shop)
}

fn grid_shop_session_shaped(
    places: &[u8],
    shape: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                200,
                0,
                100,
                vec![(
                    at(BAG, 0),
                    ItemInst {
                        serial: 1,
                        ..stack(100, 7)
                    },
                )],
            ),
        )
        .on_send(
            ClientMessage::Emote { action: 0 },
            [(
                0,
                ServerMessage::ShopOpen {
                    npc: NPC,
                    shop: 3,
                    currency: 0,
                    tax_percent: 0,
                    grant: None,
                    pages: 1,
                    page_size: 12,
                    entries: places
                        .iter()
                        .map(|&place| ShopEntry {
                            item: 100,
                            page: 0,
                            place,
                            price: 13,
                            stock: None,
                        })
                        .collect(),
                },
            )],
        );
    let (mut front, mut clock, log) =
        start_shaped(script, false, "[iwn.shop]\nsell_confirm = 'false'", "0.05", shape);
    fired(&mut front, &mut clock, 0);
    assert!(shown(&front, "shop"));
    (front, clock, log)
}

fn sold_seven(log: &Recording) -> bool {
    log.messages().iter().any(|entry| {
        matches!(
            entry.message,
            ClientMessage::ShopSell {
                npc: NPC,
                at: Pos { area: BAG, index: 0 },
                serial: 1,
                count: 7,
                ..
            }
        )
    })
}

// IWN-063: dragging a bag icon onto the shop grid sells, and the grid is every merchant cell: with `page_size` 12
// on a 24-cell grid, an empty cell of the third row (index 14) takes the drop like the listed ones, opening the
// count dialog at the whole stack.
#[test]
fn iwn_063_bag_drop_on_a_merchant_cell_past_page_size_sells() {
    let (mut front, mut clock, log) = grid_shop_session(&[0]);
    drag(&mut front, &mut clock, "shop", "bag0", "shop14");
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "7");
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 8);
    assert!(sold_seven(&log), "{:?}", log.messages());
}

// IWN-063: an empty merchant cell below `page_size` is part of the grid too, so a bag icon dropped there sells.
#[test]
fn iwn_063_bag_drop_on_an_empty_merchant_cell_inside_page_size_sells() {
    let (mut front, mut clock, log) = grid_shop_session(&[0]);
    drag(&mut front, &mut clock, "shop", "bag0", "shop5");
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "7");
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 8);
    assert!(sold_seven(&log), "{:?}", log.messages());
}

// IWN-063: only selling reaches past `page_size`. A listing at place 14 (past `page_size` 12) holds no entry, and a
// right click or a drag from that cell buys nothing, while the listing at place 0 still buys.
#[test]
fn iwn_063_merchant_cell_past_page_size_shows_no_entry_and_buys_nothing() {
    let (mut front, mut clock, log) = grid_shop_session(&[0, 14]);
    assert!(item_core(&front).item(Source::Shop(0, 0)).is_some());
    assert_eq!(item_core(&front).item(Source::Shop(0, 14)), None);
    ui_click(&mut front, &mut clock, "shop", "shop14", MouseButton::Right);
    assert!(!shown(&front, "count_dialog"));
    drag(&mut front, &mut clock, "shop", "shop14", "bag2");
    assert!(!shown(&front, "count_dialog"));
    assert!(
        !log.messages()
            .iter()
            .any(|entry| matches!(entry.message, ClientMessage::ShopBuy { .. })),
        "{:?}",
        log.messages()
    );
    ui_click(&mut front, &mut clock, "shop", "shop0", MouseButton::Right);
    assert!(shown(&front, "count_dialog"));
}

// REF-033, IWN-010, IWN-063: a replayed `drag` step without `duration` (one tick) plays, through the replay's own
// gesture scheduling, the cursor to the bag cell and a press, one tick later the cursor at the empty merchant cell of
// the third row, and the release there the tick after. The press puts the stack in the hand at once, and the release
// drops it on the grid: the count dialog opens at the whole stack, as a mouse drag does.
#[cfg(feature = "dev")]
#[test]
fn ref_033_replayed_drag_from_a_bag_cell_onto_a_merchant_cell_sells() {
    let (mut front, mut clock, log) = grid_shop_session(&[0]);
    let [x1, y1, x2, y2] = {
        let (from, to) = (point(&front, "shop", "bag0"), point(&front, "shop", "shop14"));
        [from.x, from.y, to.x, to.y].map(|value| value as i32)
    };
    // The session frame lasts 0.05 s, so each replay tick is one client frame.
    let ticks = cs_client::capture::step_input(
        &format!("t = 0\naction = 'drag'\nx1 = {x1}\ny1 = {y1}\nx2 = {x2}\ny2 = {y2}"),
        20.0,
    )
    .unwrap();
    assert_eq!(ticks.len(), 3, "press, one move, release: {ticks:?}");
    for (tick, events) in ticks.into_iter().enumerate() {
        for event in events {
            front.queue_input(event);
        }
        clock.run(&mut front);
        // The press picks the icon up; the move carries it. The release opens the count dialog at once.
        assert_eq!(
            item_core(&front).hand.as_ref().map(|hand| hand.cell.source),
            Some(Source::Place((BAG, 0))),
            "the hand after tick {tick}"
        );
        assert_eq!(
            shown(&front, "count_dialog"),
            tick == 2,
            "the dialog after tick {tick}"
        );
    }
    frames(&mut front, &mut clock, 8);
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "7");
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 8);
    assert!(sold_seven(&log), "{:?}", log.messages());
}

/// The placed rectangle of a control.
fn rect_of(front: &FrontRuntime, window: &str, id: &str) -> [i32; 4] {
    window_tree(front, window)
        .node(control(front, window, id))
        .unwrap()
        .rect
}

fn at_point(x: i32, y: i32) -> CursorPosition {
    CursorPosition {
        x: f64::from(x),
        y: f64::from(y),
    }
}

/// Presses on `from` and releases at `to`.
fn drag_to(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, from: &str, to: CursorPosition) {
    let start = point(front, window, from);
    mouse(front, clock, MouseButton::Left, ButtonState::Pressed, start);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, to);
    frames(front, clock, 8);
}

fn sold_any(log: &Recording) -> bool {
    log.messages()
        .iter()
        .any(|entry| matches!(entry.message, ClientMessage::ShopSell { .. }))
}

// IWN-063 (Q-1844): the shop grid is the rectangle from the first merchant cell's top-left corner to the last one's
// bottom-right, gaps between cells included: a bag icon dropped in the gap between two merchant cells sells as a drop
// on a cell does, opening the count dialog at the whole stack.
#[test]
fn iwn_063_bag_drop_in_the_gap_between_merchant_cells_sells() {
    let (mut front, mut clock, log) = grid_shop_session(&[0]);
    let [_, top, left_end, bottom] = rect_of(&front, "shop", "shop0");
    let [right_start, ..] = rect_of(&front, "shop", "shop1");
    assert!(
        right_start - left_end >= 4,
        "the fixture leaves a gap between cells"
    );
    let gap = at_point((left_end + right_start) / 2, (top + bottom) / 2);
    drag_to(&mut front, &mut clock, "shop", "bag0", gap);
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "7");
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 8);
    assert!(sold_seven(&log), "{:?}", log.messages());
}

// IWN-063 (Q-1844): the grid rectangle's edges are included: a drop on the last merchant cell's bottom-right corner,
// which no cell's own click rectangle holds, sells.
#[test]
fn iwn_063_bag_drop_on_the_merchant_grid_far_corner_sells() {
    let (mut front, mut clock, log) = grid_shop_session(&[0]);
    let [.., right, bottom] = rect_of(&front, "shop", "shop23");
    drag_to(&mut front, &mut clock, "shop", "bag0", at_point(right, bottom));
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "7");
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 8);
    assert!(sold_seven(&log), "{:?}", log.messages());
}

// IWN-063 (Q-1844): the grid's first and last cells are those of the lowest and highest index, not the layout's
// first and last: with the last merchant cell (23) listed between cells 6 and 7, a drop in the gap between two rows
// of the right-hand column still sells.
#[test]
fn iwn_063_grid_corners_follow_cell_index_not_layout_order() {
    let order: Vec<usize> = (0..7).chain([23]).chain(7..23).collect();
    let (mut front, mut clock, log) =
        grid_shop_session_shaped(&[0], |content| grid_shop_listed(content, &order));
    let [left, _, right, upper_bottom] = rect_of(&front, "shop", "shop5");
    let [_, lower_top, ..] = rect_of(&front, "shop", "shop11");
    let [.., listed_last_right, _] = rect_of(&front, "shop", "shop22");
    assert!(
        left > listed_last_right,
        "the right-hand column lies past cell 22"
    );
    assert!(lower_top > upper_bottom, "the fixture leaves a gap between rows");
    let gap = at_point((left + right) / 2, (upper_bottom + lower_top) / 2);
    drag_to(&mut front, &mut clock, "shop", "bag0", gap);
    assert!(shown(&front, "count_dialog"));
    assert_eq!(text(&front, "count_dialog", "edit_trade"), "7");
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 8);
    assert!(sold_seven(&log), "{:?}", log.messages());
}

// IWN-063 (Q-1844): a drop one pixel outside the grid rectangle, left of the first column, right of the last or
// below the last row (in the space above the bag panel), sells nothing.
#[test]
fn iwn_063_bag_drop_just_outside_the_merchant_grid_sells_nothing() {
    let (mut front, mut clock, log) = grid_shop_session(&[0]);
    let [left, top, _, bottom] = rect_of(&front, "shop", "shop0");
    let [.., right, _] = rect_of(&front, "shop", "shop5");
    let [.., grid_bottom] = rect_of(&front, "shop", "shop23");
    let [_, bag_top, ..] = rect_of(&front, "shop", "bag0");
    assert!(
        bag_top - grid_bottom >= 4,
        "the fixture leaves space between the grids"
    );
    let middle = (top + bottom) / 2;
    for outside in [
        at_point(left - 1, middle),
        at_point(right + 1, middle),
        at_point(left + 2, grid_bottom + 1),
    ] {
        drag_to(&mut front, &mut clock, "shop", "bag0", outside);
        assert!(!shown(&front, "count_dialog"), "{outside:?}");
        assert!(item_core(&front).hand.is_none(), "{outside:?}");
    }
    frames(&mut front, &mut clock, 8);
    assert!(!sold_any(&log), "{:?}", log.messages());
}

// IWN-063 (Q-1844): the shop's bag panel takes a drop anywhere in the rectangle from its first cell's top-left corner
// to its last one's bottom-right to the cell whose centre is nearest: a bag icon dropped in the gap between bag
// places 1 and 2, nearer place 2, moves there; one dropped just below the panel moves nothing.
#[test]
fn iwn_063_shop_bag_panel_takes_a_gap_drop_to_the_nearest_cell() {
    let (mut front, mut clock, log) = grid_shop_session(&[0]);
    let [_, top, first_end, bottom] = rect_of(&front, "shop", "bag1");
    let [second_start, ..] = rect_of(&front, "shop", "bag2");
    assert!(
        second_start - first_end >= 4,
        "the fixture leaves a gap between bag cells"
    );
    let moved = || {
        log.messages()
            .iter()
            .filter(|entry| matches!(entry.message, ClientMessage::ItemMove { .. }))
            .count()
    };
    drag_to(
        &mut front,
        &mut clock,
        "shop",
        "bag0",
        at_point(first_end + 2, bottom + 1),
    );
    assert!(item_core(&front).hand.is_none());
    assert_eq!(moved(), 0, "{:?}", log.messages());
    let nearer_second = first_end + 3 * (second_start - first_end) / 4;
    drag_to(
        &mut front,
        &mut clock,
        "shop",
        "bag0",
        at_point(nearer_second, (top + bottom) / 2),
    );
    assert!(
        log.messages().iter().any(|entry| matches!(
            entry.message,
            ClientMessage::ItemMove {
                from: Pos { area: BAG, index: 0 },
                to: Pos { area: BAG, index: 2 },
                serial: 1,
                ..
            }
        )),
        "{:?}",
        log.messages()
    );
    assert!(!sold_any(&log), "{:?}", log.messages());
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

#[path = "inventory_search.rs"]
mod inventory_search;
#[path = "shop_basket.rs"]
mod shop_basket;
#[path = "storage_search.rs"]
mod storage_search;
