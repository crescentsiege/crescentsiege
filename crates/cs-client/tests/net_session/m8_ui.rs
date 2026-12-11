use std::fmt::Write as _;

use cs_client::{front::FrontRuntime, items::core::Core};
use cs_engine::assets::ReleaseProfile;
use cs_formats::layout::{self, registry};
use cs_platform::input::{
    ButtonState::{Pressed, Released},
    CursorPosition, InputEvent, KeyCode, LogicalKey, MouseButton, TextEvent,
};
use cs_profile::{MAX_FILE_BYTES, MemorySource, ProfileSource, engine::controls::BINDINGS_FILE};
use cs_server::server::Server;
use cs_ui::{draw::UiDrawList, tree::UiNode, windows::UiWindow};

use crate::{
    fixture::WAIT,
    harness::{LiveSession, client_source},
};
use std::time::Duration;
use tokio::time::{Instant, sleep};

const ICON: &str = "icons/m8-fixture.ktx2";
const STRINGS: &str = r#"
"items.cannot_equip" = "Cannot equip"
"items.destroy_confirm" = "Destroy this item?"
"items.count.quantity" = "Quantity"
"items.count.amount" = "Amount"
"items.shop.page" = "Page {page} of {pages}"
"items.trade.waiting" = "{self} asked {other}"
"items.trade.asked" = "{other} asked {self}"
"items.trade.confirm" = "Confirm trade?"
"#;

pub(super) fn source(server: &Server) -> MemorySource {
    let mut source = client_source("", "");
    let release = ReleaseProfile(&server.content().resolver);
    for table in [
        "equipment_slots",
        "inventory_areas",
        "items",
        "item_services",
        "npc_menus",
        "npc_templates",
    ] {
        let id = cs_profile::compiled_table_id(table);
        source.insert(&id, release.read(&id, MAX_FILE_BYTES).unwrap());
    }
    source.insert(
        cs_profile::MANIFEST_ID,
        "name='test-hud'\nversion='1.0.0'\nprofile_api='1.4'\n[parts]\nvalues=['hud','effects','items']",
    );
    source.insert(
        "profile/items.toml",
        release.read("profile/items.toml", MAX_FILE_BYTES).unwrap(),
    );
    source.insert("strings/en/items.toml", STRINGS);
    source.insert(ICON, Vec::new());
    source.insert(
        "profile/ui/items.toml",
        format!(
            r#"
[iwn]
icon_missing = '{ICON}'
[iwn.services.refine]
cells = [{{role=0,controls=['target']}}, {{role=1,controls=['powder']}}]
"#
        ),
    );
    source.insert(
        BINDINGS_FILE,
        r#"
[[bind]]
action = 'window:inventory'
keys = ['KeyI']
[[bind]]
action = 'trade'
keys = ['KeyT']
[[bind]]
action = 'auto_attack'
keys = ['KeyR']
"#,
    );

    let mut registry = String::from_utf8(source.read(registry::ASSET_ID, MAX_FILE_BYTES).unwrap()).unwrap();
    let bag = [
        ("inv_bag_0", [10, 60, 30, 80], "area"),
        ("inv_bag_1", [40, 60, 60, 80], "area"),
        ("inv_bag_2", [70, 60, 90, 80], "area"),
        ("inv_bag_3", [100, 60, 120, 80], "area"),
        ("inv_bag_4", [130, 60, 150, 80], "area"),
        ("inv_bag_5", [160, 60, 180, 80], "area"),
        ("count3", [100, 78, 120, 92], "text"),
    ];
    let money = ("string_item_name", [10, 110, 110, 130], "text");
    let close = ("btn_close", [207, 5, 230, 25], "button");

    // The HUD fixture already registers inventory at this asset ID.
    layout(
        &mut source,
        "ui/hud/inventory.cslayout",
        bag.into_iter().chain([
            ("inv_worn_0", [10, 30, 30, 50], "area"),
            ("text_gold", [10, 110, 110, 130], "text"),
            close,
        ]),
    );
    for (window, controls) in [
        (
            "shop",
            bag.into_iter()
                .chain([
                    ("shop_0", [10, 30, 30, 50], "area"),
                    ("shop_1", [40, 30, 60, 50], "area"),
                    ("string_page", [10, 5, 145, 25], "text"),
                    money,
                    close,
                ])
                .collect::<Vec<_>>(),
        ),
        (
            "npc_menu",
            vec![
                ("repair", [10, 30, 90, 50], "button"),
                ("store", [10, 60, 90, 80], "button"),
                close,
            ],
        ),
        (
            "storage",
            bag.into_iter()
                .chain([
                    ("storage_0", [10, 30, 30, 50], "area"),
                    ("string_wareitem_name", [110, 110, 205, 130], "text"),
                    money,
                    close,
                ])
                .collect(),
        ),
        (
            "trade",
            bag.into_iter()
                .chain([
                    ("trade_own_0", [10, 30, 30, 50], "area"),
                    ("trade_partner_0", [70, 30, 90, 50], "area"),
                    ("string_money_my", [10, 8, 60, 27], "text"),
                    ("string_money_other", [70, 8, 130, 27], "text"),
                    ("string_money_inv", [10, 105, 75, 130], "text"),
                    ("btn_gold", [85, 105, 113, 130], "button"),
                    ("btn_trade_my", [120, 105, 166, 130], "button"),
                    ("btn_trade_other", [175, 105, 220, 130], "button"),
                    close,
                ])
                .collect(),
        ),
        (
            "item_service",
            vec![
                ("a_slot_0", [10, 60, 30, 80], "area"),
                ("a_slot_1", [40, 60, 60, 80], "area"),
                ("a_slot_2", [70, 60, 90, 80], "area"),
                ("a_slot_3", [100, 60, 120, 80], "area"),
                ("target", [10, 30, 30, 50], "area"),
                ("powder", [40, 30, 60, 50], "area"),
                ("a_result", [70, 30, 90, 50], "area"),
                ("text_gold", [10, 105, 75, 130], "text"),
                ("btn_ok", [90, 105, 135, 130], "button"),
                ("btn_cancel", [145, 105, 190, 130], "button"),
                close,
            ],
        ),
        (
            "loot",
            vec![
                ("loot_0", [10, 30, 30, 50], "area"),
                ("loot_1", [40, 30, 60, 50], "area"),
                ("loot_2", [70, 30, 90, 50], "area"),
                ("text_money", [10, 105, 75, 130], "text"),
                ("btn_take_all", [90, 105, 135, 130], "button"),
                close,
            ],
        ),
        (
            "count_dialog",
            vec![
                ("edit_trade", [10, 5, 145, 27], "entry"),
                ("String_PersonTradeEdit_Msg", [10, 30, 145, 50], "text"),
                ("btn_ok", [10, 65, 50, 85], "button"),
            ],
        ),
    ] {
        let id = format!("ui/m8/{window}.cslayout");
        writeln!(registry, "[{window}]\nlayout='{id}'\nplace='centre'").unwrap();
        layout(&mut source, &id, controls);
    }
    source.insert(registry::ASSET_ID, registry);
    source
}

fn layout<'a>(
    source: &mut MemorySource,
    asset: &str,
    controls: impl IntoIterator<Item = (&'a str, [i32; 4], &'a str)>,
) {
    let mut text =
        String::from("format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,240,140]\n");
    for (name, rect, kind) in controls {
        writeln!(
            text,
            "[[root.children]]\nid='{name}'\nrect={rect:?}\nkind='{kind}'"
        )
        .unwrap();
        if matches!(kind, "text" | "entry") {
            text.push_str("font={role='default',size=12}\n");
        } else if kind == "area" {
            text.push_str("area_kind='item_cell'\n");
        }
    }
    source.insert(
        asset,
        layout::write(&layout::read(text.as_bytes()).unwrap()).unwrap(),
    );
}

pub(super) fn window<'a>(front: &'a FrontRuntime, name: &str) -> &'a UiWindow {
    let windows = &front.ui.windows;
    windows.window(windows.named_window(name).unwrap()).unwrap()
}

pub(crate) fn visible(front: &FrontRuntime, name: &str) -> bool {
    window(front, name).accepts_input()
}

pub(super) fn node<'a>(front: &'a FrontRuntime, name: &str, control: &str) -> &'a UiNode {
    let tree = &window(front, name).tree;
    tree.node(tree.find(control.split('/')).unwrap()).unwrap()
}

pub(crate) fn text<'a>(front: &'a FrontRuntime, name: &str, control: &str) -> &'a str {
    node(front, name, control).text.as_deref().unwrap_or_default()
}

pub(crate) fn core(front: &FrontRuntime) -> &Core {
    front.hud().unwrap().item_core()
}

/// Waits (up to `WAIT`, stepping frames) until the control's item icon quad is drawn or absent as `present` says.
/// The icon's state and texture arrive over the live session and the asset pool, so a loaded machine may need a
/// few frames more than an idle one.
pub(super) async fn icon(client: &mut LiveSession<'_>, name: &str, control: &str, present: bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        let rect = node(&client.front, name, control).rect.map(|value| value as f32);
        let mut draw = UiDrawList::default();
        client.front.draw_ui(&mut draw);
        let drawn = draw
            .quads
            .iter()
            .any(|quad| quad.rect == rect && quad.texture.asset_id() == Some(ICON));
        if drawn == present {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{name}.{control} icon: drawn {drawn}, expected {present}"
        );
        client.step();
        sleep(Duration::from_millis(20)).await;
    }
}

fn centre([l, t, r, b]: [i32; 4]) -> CursorPosition {
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

pub(crate) fn click(client: &mut LiveSession<'_>, name: &str, control: &str) {
    let point = centre(node(&client.front, name, control).rect);
    mouse(client, point, point);
}

pub(crate) fn drag(client: &mut LiveSession<'_>, name: &str, from: &str, to: &str) {
    let start = centre(node(&client.front, name, from).rect);
    let end = centre(node(&client.front, name, to).rect);
    mouse(client, start, end);
}

fn mouse(client: &mut LiveSession<'_>, start: CursorPosition, end: CursorPosition) {
    for (state, position) in [(Pressed, start), (Released, end)] {
        client.front.queue_input(InputEvent::CursorMoved(position));
        client.front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        client.step();
    }
}

pub(crate) fn tap(client: &mut LiveSession<'_>, code: KeyCode) {
    for state in [Pressed, Released] {
        client.key(code, LogicalKey::Unidentified, state);
        client.step();
    }
}

pub(super) fn count(client: &mut LiveSession<'_>, label: &str, amount: u32) {
    assert!(visible(&client.front, "count_dialog"));
    assert_eq!(
        text(&client.front, "count_dialog", "String_PersonTradeEdit_Msg"),
        label
    );
    client
        .front
        .queue_input(InputEvent::Text(TextEvent::Chars(amount.to_string())));
    client.step();
    assert_eq!(
        text(&client.front, "count_dialog", "edit_trade"),
        amount.to_string()
    );
    click(client, "count_dialog", "btn_ok");
    assert!(!visible(&client.front, "count_dialog"));
}

pub(super) fn answer(client: &mut LiveSession<'_>, role: &str) {
    let dialog = client.front.ui.messages.focused().unwrap();
    assert_eq!(dialog.request().role, role);
    let path =
        cs_profile::engine::front::screen_path(&client.front.content.profile, "message_box", "yes").unwrap();
    let tree = &dialog.tree;
    let point = centre(tree.node(tree.find(path.split('/')).unwrap()).unwrap().rect);
    mouse(client, point, point);
}
