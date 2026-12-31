//! T-MCH-01 through T-MCH-09 through the world stub and normal input routing.

use super::*;
use cs_client::session::{
    m13::{ClientMessage as M, MallOffer, StallOwnPlace, StallPlace, StallState},
    messages::{DespawnReason, ShopEntry, ShopGrant, state_bits},
    stub::WorldRequest,
};
use cs_formats::texture::{
    self, ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
    WriteTexture,
};
use cs_platform::input::{NamedKey, TextEvent};
use cs_profile::{MemorySource, ProfileSource};
use cs_ui::{BoxAnswer, controls::ControlState};

const SETUP: &str = "stall_setup";
const BUY: &str = "stall_buy";
const MALL: &str = "mall";
const SERVICE_BACKGROUND: &str = "ui/merchant/opaque.ktx2";

const HUD: &str = r#"
coords.z_sign = -1
taskbar.buttons = [
    { control='btn_00', action='server', arg='stall' },
    { control='btn_01', action='server', arg='mall', confirm='merchant.button' },
    { control='btn_02', action='server', arg='trade' },
    { control='btn_03', action='server', arg='trade_block' },
    { control='btn_04', action='server', arg='trade_allow' },
    { control='btn_05', action='window', arg='status' },
]
cmd.list = [
    { word='merchant.stall', action='server', arg='stall' },
    { word='merchant.mall', action='server', arg='mall' },
    { word='merchant.trade', action='server', arg='trade' },
    { word='merchant.block', action='server', arg='trade_block' },
    { word='merchant.allow', action='server', arg='trade_allow' },
]

[windows.task_bar]
search = ['root', 'base_task00', 'base_task01', 'base_right']

[windows.hp_bar]
search = ['root', 'group_minimap']
ids = { group_minimap = 'nearby' }
"#;

const STRINGS: &str = r#"
"merchant.stall" = "stall"
"merchant.mall" = "mall"
"merchant.trade" = "trade"
"merchant.block" = "block"
"merchant.allow" = "allow"
"merchant.button" = "Button question?"
"merchant.mall_confirm" = "Mall question?"
"merchant.blocked" = "Blocked by status"
"merchant.refused" = "Window refused"
"merchant.unavailable" = "Mall unavailable"
"merchant.no_space" = "Mall has no space"
"merchant.browse_refused" = "Browse refused"
"merchant.silent" = ""
"merchant.item_refused" = "This listing is refused"
"merchant.item_box" = "This listing is boxed"
"merchant.grant" = "Timed"
"merchant.item" = "Fixture wares"
"merchant.level_1" = "Next"
"merchant.level_2" = "Further"
"merchant.level_3" = "Back"
"items.fixture" = "Fixture wares"
"items.stall.cannot" = "Cannot open a stall"
"items.stall.full" = "Stall full"
"items.stall.count_prompt" = "How many?"
"items.stall.price_prompt" = "Unit price?"
"items.stall.confirm_price" = "List {count} {item} at {price} for {total}?"
"items.stall.confirm_buy" = "Buy {count} {item} at {price} for {total}?"
"items.stall.quit_confirm" = "Close your stall?"
"items.stall.advert_location" = " ({x}, {z})"
"items.stall.opened" = "Stall opened at {hour}:{minute}"
"items.stall.closed" = "Stall closed at {hour}:{minute}"
"items.stall.bought" = "Bought {count} {item} for {total}"
"items.stall.sold" = "{buyer} bought {count} {item} at {price}, paid {received}"
"items.mall.confirm" = "Buy {count} {item} for {price} of {balance}?"
"items.mall.balance" = "Balance {balance:int:grouped}"
"items.mall.bought" = "Mall bought {item}"
"items.mall.limit" = "Limit reached"
"items.mall.no_points" = "Too few points"
"items.shop.page" = "Page {page} of {pages}"
"items.code.no_space" = "No space"
"items.code.not_enough_money" = "Too little money"
"items.code.price_changed" = "Price changed"
"items.code.failed" = "Request refused"
"items.code.too_far" = "Too far"
"items.trade.cannot" = "Cannot trade"
"items.trade.block.on" = "Refusing trade"
"items.trade.block.off" = "Allowing trade"
"#;

const PROFILE: &str = r#"
[mch.stall]
price_digits = 3
silent_codes = ['busy']
advert_interval = 0.5
browse_idle = 1.5
board_when = '!gm'
blocked_by = [{window='status',text='merchant.blocked'}]
refused_windows = [
    {window='status',text='merchant.refused'},
    {action='server',arg='mall',text='merchant.refused'},
]
refusals = [
    {when='number = 400',text='merchant.item_refused'},
    {when='number = 300',text='merchant.item_box',box=true},
]
browse_failures = [{code='too_far',text='merchant.browse_refused',box=true}]
styles = [
    {style=0, board='board_zero', board_gap=10, board_cells=2},
    {style=1, board='board_one', board_gap=20, board_cells=1},
]
plate = {show=true,style={colour=0xffaabbcc}}

[mch.mall]
confirm = 'merchant.mall_confirm'
blocked_by = [{window='status',text='merchant.blocked'}]
box_codes = { unavailable='merchant.unavailable', no_space='merchant.no_space' }

[mch.windows.stall_setup]
ids = {btn_ok='finish'}

[mch.cells.stall_setup]
stall = ['stall0', 'missing', 'stall2']
stall_counts = ['sc0', 'sc1', 'sc2']
copy = ['bag0', 'bag1', 'bag2', 'bag3']
copy_counts = ['bc0', 'bc1', 'bc2', 'bc3']

[mch.cells.stall_buy]
copy = ['bag0', 'bag1', 'bag2', 'bag3']

[mch.cells.board_zero]
board = ['board0', 'board1']

[mch.cells.board_one]
board = ['board0']
"#;

const ITEMS: &str = r#"
[iwn]
area_kinds = [
    {kind='stall_slot',role='stall',count_offset=10},
    {kind='mall_slot',role='mall',count_offset=10},
    {kind='items_bag',role='inv',area='bag'},
    {kind='items_shop',role='shop'},
]
[iwn.menu]
detail_box = true
[tooltip]
fixed_lines = true
lines = [
    {text='{name}',style='title'},
    {when='ctx = shop_buy',text='Grant {state} ({expires_in})'},
    {when='ctx = mall',text='Offer {mall_price} x{mall_count} left [{mall_left:int:grouped}] expires [{expires_in:int}]'},
    {when='ctx = stall_board',text='Board price [{stall_price:int}]'},
    {when='ctx = stall',text='Stall price [{stall_price:int}]'},
]
"#;

fn register(
    source: &mut MemorySource,
    registry: &mut String,
    name: &str,
    styles: &str,
    bounds: &str,
    controls: &[(&str, &str, &str)],
) {
    let asset = format!("ui/merchant/{name}.cslayout");
    registry.push_str(&format!(
        "[{name}]\nlayout='{asset}'\nplace='centre'\nstyles={styles}\n"
    ));
    let children: String = controls
        .iter()
        .map(|&(id, rect, kind)| node("root.children", id, rect, kind))
        .collect();
    source.insert(asset, layout::write(&layout_source(bounds, &children)).unwrap());
}

fn source(fallbacks: bool) -> MemorySource {
    source_with(fallbacks, false)
}

/// The fixture source; `totals` gives the setup window the optional `text_total` and `text_money` (MCH-001, Q-2472).
fn source_with(fallbacks: bool, totals: bool) -> MemorySource {
    let (item_lines, other_lines): (Vec<_>, Vec<_>) =
        STRINGS.lines().partition(|line| line.starts_with("\"items."));
    let mut source = cs_testdata::hud::source(HUD, false).unwrap();
    source.insert("strings/en/merchant.toml", other_lines.join("\n"));
    source.insert("strings/en/items.toml", format!(
        "\"items.cannot_equip\" = \"Cannot equip\"\n\"items.destroy_confirm\" = \"Destroy?\"\n\"items.count.quantity\" = \"Quantity\"\n{}",
        item_lines.join("\n")
    ));
    source.insert(cs_profile::MANIFEST_ID,
        "name='merchant-tests'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','items','stalls','stalls_ui']\n");
    source.insert("profile/ui/stalls.toml", PROFILE);
    source.insert("profile/ui/items.toml", ITEMS);
    source.insert("profile/items.toml", "");
    source.insert(
        "profile/stalls.toml",
        "[stall]\nenabled=true\nplaces=2\ntitle_max=12\nprice_max=99\n[mall]\nenabled=true",
    );
    let bindings = cs_profile::engine::controls::BINDINGS_FILE;
    let mut config = String::from_utf8(source.read(bindings, 32768).unwrap()).unwrap();
    config += "\n[[bind]]\naction='move_forward'\nkeys=['KeyW']\n";
    source.insert(bindings, config);
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    let text = "kind='text'\nfont={role='default',size=12}";
    let edit = "kind='entry'\nfont={role='default',size=12}";
    let button = "kind='button'";
    let area = "kind='area'\narea_kind='0'";
    let bag = "kind='area'\narea_kind='items_bag'";
    let stall = "kind='area'\narea_kind='stall_slot'";
    let offer = "kind='area'\narea_kind='mall_slot'";
    let mut setup = vec![
        ("edit_title", "[5,4,105,22]", edit),
        ("finish", "[108,4,134,22]", button),
        ("btn_cancel", "[145,4,175,22]", button),
        ("stall0", "[5,36,25,56]", stall),
        ("stall2", "[65,36,85,56]", stall),
        ("sc0", "[5,36,25,56]", text),
    ];
    if totals {
        setup.extend([
            ("text_total", "[5,100,85,118]", text),
            ("text_money", "[90,100,175,118]", text),
        ]);
    }
    let mut buy = vec![
        ("text_money", "[5,4,105,22]", text),
        ("btn_ok", "[108,4,134,22]", button),
        ("btn_close", "[145,4,175,22]", button),
        ("text_title", "[5,23,105,35]", text),
        ("stall0", "[5,36,25,56]", stall),
        ("stall1", "[35,36,55,56]", stall),
        ("10", "[5,36,25,56]", text),
        ("11", "[35,36,55,56]", text),
    ];
    let mut mall = vec![
        ("string_page", "[5,4,90,22]", text),
        ("btn_page_up", "[92,4,112,22]", button),
        ("btn_page_down", "[116,4,136,22]", button),
        ("btn_close", "[145,4,175,22]", button),
        ("text_balance", "[5,23,105,35]", text),
        ("string_item_name", "[90,23,175,35]", text),
        ("mall0", "[5,36,25,56]", offer),
        ("10", "[5,36,25,56]", text),
        ("text_weight", "[5,103,105,121]", text),
    ];
    for cells in [&mut setup, &mut buy, &mut mall] {
        cells.extend([
            ("bag0", "[5,76,25,96]", bag),
            ("bag1", "[35,76,55,96]", bag),
            ("bag2", "[65,76,85,96]", bag),
            ("bag3", "[95,76,115,96]", bag),
            ("bc0", "[5,76,25,96]", text),
        ]);
    }
    for (name, cells) in [(SETUP, setup), (BUY, buy), (MALL, mall)] {
        register(
            &mut source,
            &mut registry,
            name,
            "['hide_on_move']",
            "[0,0,180,125]",
            &cells,
        );
    }
    for (name, field) in [
        ("stall_price", "edit_price"),
        ("stall_count", "edit_count"),
        ("stall_advert", "edit_advert"),
        ("stall_confirm", "text_message"),
        ("count_dialog", "edit_trade"),
    ] {
        if fallbacks && matches!(name, "stall_price" | "stall_count" | "stall_confirm") {
            continue;
        }
        register(
            &mut source,
            &mut registry,
            name,
            "[]",
            "[0,0,175,75]",
            &[
                (
                    field,
                    "[5,5,170,25]",
                    if field == "text_message" { text } else { edit },
                ),
                ("btn_ok", "[5,45,72,70]", button),
                ("btn_cancel", "[87,45,166,70]", button),
                ("text_prompt", "[5,26,165,44]", text),
                ("String_PersonTradeEdit_Msg", "[5,26,165,44]", text),
            ],
        );
    }
    for name in ["board_zero", "board_one"] {
        register(
            &mut source,
            &mut registry,
            name,
            "['never_focus']",
            "[0,0,54,25]",
            &[("board0", "[2,2,22,22]", area), ("board1", "[27,2,47,22]", area)],
        );
    }
    register(
        &mut source,
        &mut registry,
        "showcase",
        "[]",
        "[0,0,175,75]",
        &[(
            "background",
            "[0,0,175,75]",
            &format!("kind='image'\ntexture='{SERVICE_BACKGROUND}'\nuv=[0,0,1,1]"),
        )],
    );
    source.insert(
        SERVICE_BACKGROUND,
        texture::write(&WriteTexture {
            info: TextureInfo {
                width: 1,
                height: 1,
                shape: TextureShape::D2,
                payload: Payload::Native(PixelFormat::Rgba8),
                color_space: ColorSpace::Srgb,
                color_primaries: 1,
                premultiplied_alpha: false,
                metadata: Metadata::default(),
            },
            supercompression: Supercompression::None,
            levels: &[&[18, 32, 46, 255]],
            global_data: &[],
        })
        .unwrap(),
    );
    for name in ["npc_menu", "merchant_menu_two", "merchant_menu_three"] {
        register(
            &mut source,
            &mut registry,
            name,
            "[]",
            "[0,0,175,75]",
            &[
                ("choose", "[5,5,70,28]", button),
                ("choice_label", "[75,5,170,28]", text),
                ("btn_close", "[95,35,170,60]", button),
            ],
        );
    }
    register(
        &mut source,
        &mut registry,
        "shop",
        "[]",
        "[0,0,175,75]",
        &[
            ("shop0", "[5,30,25,50]", "kind='area'\narea_kind='items_shop'"),
            ("btn_close", "[105,5,170,25]", button),
        ],
    );
    let tooltip_ids: Vec<_> = (0..5).map(|index| format!("string_{index}")).collect();
    let mut tooltip_controls: Vec<_> = tooltip_ids
        .iter()
        .map(|name| (name.as_str(), "[5,5,160,27]", text))
        .collect();
    tooltip_controls.push(("mins", "[0,0,175,100]", "kind='image'"));
    register(
        &mut source,
        &mut registry,
        "item_info",
        "['never_focus']",
        "[0,0,175,100]",
        &tooltip_controls,
    );
    source.insert(layout::registry::ASSET_ID, registry);
    companion_table(
        &mut source,
        "npc_menus",
        r#"
[[row]]
id=1
choices=[{control='choose',label_control='choice_label',label='merchant.level_1',action='menu',arg=2}]
[[row]]
id=2
window='merchant_menu_two'
choices=[{control='choose',label_control='choice_label',label='merchant.level_2',action='menu',arg=3}]
[[row]]
id=3
window='merchant_menu_three'
choices=[{control='choose',label_control='choice_label',label='merchant.level_3',action='menu',arg=1}]
[[row]]
id=4
choices=[{control='choose',label_control='choice_label',label='merchant.mall',action='mall'}]
"#,
    );
    source
}

fn start_with_source(script: WorldScript, source: &MemorySource) -> (FrontRuntime, FrameLoop, Recording) {
    let (mut front, mut clock, recording) = movement_session_from(script, source, |content| {
        fixture_tables(content);
        let states = fixture_entity_table(
            "[[column]]\nname='id'\ntype='u32'\nkey=true\n[[column]]\nname='tint'\ntype='u32'\n[[column]]\nname='label'\ntype='text'",
            vec![
                RowInput::new(())
                    .with("id", 1_u32)
                    .with("tint", 0x80445566_u32)
                    .with("label", "merchant.grant"),
            ],
        );
        content.tables.insert("item_states".into(), states);
    });
    frames(&mut front, &mut clock, 4);
    (front, clock, recording)
}

pub(in super::super) fn start(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording) {
    start_with_source(script, &source(false))
}

fn frames(front: &mut FrontRuntime, clock: &mut FrameLoop, count: u32) {
    for _ in 0..count {
        clock.run(front);
    }
}

fn ack(seq: u16, code: ItemCode) -> ServerMessage {
    ServerMessage::ItemResult {
        seq,
        code,
        detail: None,
    }
}

fn on(script: WorldScript, request: impl Into<WorldRequest>, replies: Vec<ServerMessage>) -> WorldScript {
    script.on_send(request, replies.into_iter().map(|message| (1, message)))
}

fn send_signal(front: &mut FrontRuntime, clock: &mut FrameLoop, action: u16) {
    front.send_world(ClientMessage::Emote { action }).unwrap();
    frames(front, clock, 3);
}

fn own_places(state: StallState, places: Vec<StallOwnPlace>) -> ServerMessage {
    ServerMessage::StallPlaces { state, places }
}

fn stall_opened(seq: u16) -> Vec<ServerMessage> {
    vec![own_places(StallState::SettingUp, vec![]), ack(seq, ItemCode::Ok)]
}

fn sign(owner: u32, open: bool, style: u8) -> ServerMessage {
    ServerMessage::StallSign {
        owner,
        open,
        style,
        title: "Fresh wares".into(),
        board: vec![100, 0],
    }
}

fn shown(front: &FrontRuntime, name: &str) -> bool {
    front
        .ui
        .windows
        .named_window(name)
        .and_then(|id| front.ui.windows.window(id))
        .is_some_and(|window| window.visible())
}

fn value(front: &FrontRuntime, name: &str, control_id: &str) -> String {
    window_tree(front, name)
        .node(control(front, name, control_id))
        .unwrap()
        .text
        .clone()
        .unwrap_or_default()
}

fn click_at(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition, button: MouseButton) {
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(front);
    mouse(front, clock, button, ButtonState::Pressed, position);
    mouse(front, clock, button, ButtonState::Released, position);
    frames(front, clock, 3);
}

fn ui_click(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, id: &str) {
    click_at(front, clock, point(front, name, id), MouseButton::Left);
}

fn task(front: &mut FrontRuntime, clock: &mut FrameLoop, id: &str) {
    let tree = window_tree(front, "task_bar");
    let node = ["base_task00", "base_task01"]
        .into_iter()
        .filter_map(|base| tree.find([base, "base_right", id]))
        .find(|&id| tree.is_visible(id))
        .unwrap();
    let [l, t, r, b] = tree.node(node).unwrap().rect;
    click_at(
        front,
        clock,
        CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        },
        MouseButton::Left,
    );
}

fn drag(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, from: &str, to: &str) {
    let a = point(front, name, from);
    let b = point(front, name, to);
    front.queue_input(InputEvent::CursorMoved(a));
    clock.run(front);
    mouse(front, clock, MouseButton::Left, ButtonState::Pressed, a);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, b);
    frames(front, clock, 2);
}

fn enter(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, field: &str, text: &str) {
    let entry = control(front, window, field);
    let id = front.ui.windows.named_window(window).unwrap();
    front.ui.windows.focus(id);
    let tree = &mut front.ui.windows.window_mut(id).unwrap().tree;
    tree.focus_entry(Some(entry));
    let node = tree.node_mut(entry).unwrap();
    assert!(matches!(node.control, ControlState::Entry(_)));
    if let ControlState::Entry(state) = &mut node.control {
        state.select_all(node.text.as_deref().unwrap_or(""));
    }
    front.queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
    clock.run(front);
    named_key(front, clock, KeyCode::Enter, NamedKey::Enter);
    frames(front, clock, 3);
}

fn command(front: &mut FrontRuntime, clock: &mut FrameLoop, command: &str) {
    named_key(front, clock, KeyCode::Enter, NamedKey::Enter);
    front.queue_input(InputEvent::Text(TextEvent::Chars(format!("/{command}"))));
    clock.run(front);
    named_key(front, clock, KeyCode::Enter, NamedKey::Enter);
    frames(front, clock, 3);
}

fn notices(front: &FrontRuntime, expected: &str) -> usize {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .filter(|line| line.text.contains(expected))
        .count()
}

fn sent(recording: &Recording) -> Vec<M> {
    recording
        .requests()
        .into_iter()
        .filter_map(|row| match row.request {
            WorldRequest::M13(message) => Some(message),
            _ => None,
        })
        .collect()
}

fn hover(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, id: &str) {
    let position = point(front, name, id);
    front.queue_input(InputEvent::CursorMoved(position));
    frames(front, clock, 3);
}

fn box_text(front: &FrontRuntime) -> &str {
    &front.ui.messages.focused().unwrap().request().text
}

fn answer(front: &mut FrontRuntime, clock: &mut FrameLoop, answer: BoxAnswer) {
    let role = front.ui.messages.focused().unwrap().request().role.clone();
    front.queue_action(ScreenAction::BoxAnswer {
        role,
        answer,
        text: None,
    });
    frames(front, clock, 4);
}

fn asset_count(front: &mut FrontRuntime) -> usize {
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    draw.quads
        .iter()
        .filter(|quad| matches!(&quad.texture, UiTexture::MappedAsset { id, .. } if id == ICON))
        .count()
}

#[test]
fn t_mch_01_bindings_missing_cells_and_fallback_dialogs() {
    let script = on(
        WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![(at(BAG, 0), stack(100, 2))])),
        M::StallOpen { seq: 0 },
        stall_opened(0),
    );
    let (mut front, mut clock, _) = start_with_source(script, &source(true));
    assert_eq!(
        front.hud().unwrap().m13_control(SETUP, "btn_ok"),
        Some(control(&front, SETUP, "finish"))
    );
    assert!(
        front
            .hud()
            .unwrap()
            .missing_bindings()
            .any(|pair| pair == ("ui/merchant/stall_setup.cslayout", "missing"))
    );
    task(&mut front, &mut clock, "btn_00");
    assert!(shown(&front, SETUP));
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    assert_eq!(value(&front, "count_dialog", "edit_trade"), "2");
    assert_eq!(
        value(&front, "count_dialog", "String_PersonTradeEdit_Msg"),
        "How many?"
    );
    enter(&mut front, &mut clock, "count_dialog", "edit_trade", "1");
    assert_eq!(
        value(&front, "count_dialog", "String_PersonTradeEdit_Msg"),
        "Unit price?"
    );
    enter(&mut front, &mut clock, "count_dialog", "edit_trade", "9");
    assert!(box_text(&front).contains("List 1 Fixture wares at 9"));
    answer(&mut front, &mut clock, BoxAnswer::No);
    assert_eq!(value(&front, SETUP, "bc0"), "2");
}

#[test]
fn t_mch_02_t_hud_23_trade_commands_and_taskbar_switches() {
    let script = on(
        WorldScript::new(OWN).at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0)),
        ClientMessage::Emote { action: 10 },
        vec![sign(OTHER, true, 0)],
    );
    let (mut front, mut clock, recording) = start(script);
    let directory = tempfile::tempdir().unwrap();
    let mut store =
        cs_client::settings::store::SettingsStore::open(directory.path(), &front.content.profile, true)
            .unwrap();
    store.login_ok(42).unwrap();
    store.wait_for_worker().unwrap();
    front.install_settings_store(store);
    for via_button in [false, true] {
        for (word, button, expected) in [("block", "btn_03", true), ("allow", "btn_04", false)] {
            if via_button {
                task(&mut front, &mut clock, button);
            } else {
                command(&mut front, &mut clock, word);
            }
            assert_eq!(
                front
                    .current_setting("social.refuse_trade")
                    .and_then(toml::Value::as_bool),
                Some(expected)
            );
        }
    }
    assert_eq!(notices(&front, "Refusing trade"), 2);
    assert_eq!(notices(&front, "Allowing trade"), 2);
    front
        .send_world(ClientMessage::Target { target: Some(OTHER) })
        .unwrap();
    command(&mut front, &mut clock, "trade");
    task(&mut front, &mut clock, "btn_02");
    let asks = || {
        recording
            .messages()
            .iter()
            .filter(|row| matches!(row.message, ClientMessage::TradeAsk { .. }))
            .count()
    };
    assert_eq!(asks(), 2);
    send_signal(&mut front, &mut clock, 10);
    task(&mut front, &mut clock, "btn_02");
    assert_eq!(asks(), 2);
    assert_eq!(notices(&front, "Cannot trade"), 1);
}

#[test]
fn t_mch_03_staging_limits_refusals_and_start_recovery() {
    let listed = StallOwnPlace {
        place: 0,
        at: at(BAG, 0),
        serial: 100,
        count: 2,
        price: 99,
    };
    let mut script = WorldScript::new(OWN).at(
        1,
        snapshot(
            100,
            0,
            100,
            vec![
                (at(BAG, 0), stack(100, 2)),
                (at(BAG, 1), stack(200, 1)),
                (at(BAG, 2), stack(300, 1)),
                (at(BAG, 3), stack(400, 1)),
            ],
        ),
    );
    script = on(script, M::StallOpen { seq: 0 }, vec![ack(0, ItemCode::Busy)]);
    script = on(script, M::StallOpen { seq: 1 }, vec![ack(1, ItemCode::Failed)]);
    script = on(script, M::StallOpen { seq: 2 }, stall_opened(2));
    script = on(
        script,
        M::StallAdd {
            seq: 3,
            place: 0,
            at: listed.at,
            serial: 100,
            count: 2,
            price: 99,
        },
        vec![
            own_places(StallState::SettingUp, vec![listed]),
            ack(3, ItemCode::Ok),
        ],
    );
    script = on(
        script,
        M::StallStart {
            seq: 4,
            title: "Fresh wares".into(),
        },
        vec![ack(4, ItemCode::Failed)],
    );
    script = on(
        script,
        M::StallRemove { seq: 5, place: 0 },
        vec![own_places(StallState::SettingUp, vec![]), ack(5, ItemCode::Ok)],
    );
    let (mut front, mut clock, recording) = start(script);
    front.open_window("status", false, false).unwrap();
    task(&mut front, &mut clock, "btn_00");
    assert!(sent(&recording).is_empty());
    assert_eq!(notices(&front, "Blocked by status"), 1);
    front.close_window("status");
    task(&mut front, &mut clock, "btn_00");
    assert!(!shown(&front, SETUP));
    assert_eq!(notices(&front, "Request refused"), 0);
    task(&mut front, &mut clock, "btn_00");
    assert_eq!(notices(&front, "Request refused"), 1);
    command(&mut front, &mut clock, "stall");
    assert!(shown(&front, SETUP));
    drag(&mut front, &mut clock, SETUP, "bag3", "stall0");
    assert_eq!(notices(&front, "This listing is refused"), 1);
    drag(&mut front, &mut clock, SETUP, "bag2", "stall0");
    assert_eq!(box_text(&front), "This listing is boxed");
    answer(&mut front, &mut clock, BoxAnswer::Ok);
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    for count in ["0", "3"] {
        enter(&mut front, &mut clock, "stall_count", "edit_count", count);
        assert!(shown(&front, "stall_count"));
    }
    enter(&mut front, &mut clock, "stall_count", "edit_count", "2");
    enter(&mut front, &mut clock, "stall_price", "edit_price", "0");
    assert!(!shown(&front, "stall_price"));
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    enter(&mut front, &mut clock, "stall_count", "edit_count", "2");
    for price in ["100", "1000"] {
        enter(&mut front, &mut clock, "stall_price", "edit_price", price);
        assert!(shown(&front, "stall_price"));
    }
    enter(&mut front, &mut clock, "stall_price", "edit_price", "99");
    assert_eq!(
        value(&front, "stall_confirm", "text_message"),
        "List 2 Fixture wares at 99 for 198?"
    );
    ui_click(&mut front, &mut clock, "stall_confirm", "btn_ok");
    assert_eq!(value(&front, SETUP, "bc0"), "");
    assert_eq!(value(&front, SETUP, "sc0"), "2");
    hover(&mut front, &mut clock, SETUP, "stall0");
    assert_eq!(value(&front, "item_info", "string_1"), "Stall price [99]");
    assert_eq!(
        sent(&recording)
            .iter()
            .filter(|message| matches!(message, M::StallAdd { .. }))
            .count(),
        1
    );
    enter(&mut front, &mut clock, SETUP, "edit_title", "Fresh wares");
    assert!(shown(&front, SETUP));
    ui_click(&mut front, &mut clock, SETUP, "finish");
    assert!(shown(&front, SETUP));
    assert_eq!(value(&front, SETUP, "edit_title"), "Fresh wares");
    let at = point(&front, SETUP, "stall0");
    click_at(&mut front, &mut clock, at, MouseButton::Right);
    assert_eq!(value(&front, SETUP, "bc0"), "2");
    ui_click(&mut front, &mut clock, SETUP, "finish");
    assert_eq!(sent(&recording).last(), Some(&M::StallClose));
}

#[test]
fn t_mch_04_merchant_movement_advert_and_refused_windows() {
    let script = on(
        WorldScript::new(OWN)
            .at(1, sign(OWN, true, 0))
            .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
            .at(1, sign(OTHER, true, 0)),
        M::StallClose,
        vec![own_places(StallState::None, vec![]), sign(OWN, false, 0)],
    );
    let (mut front, mut clock, recording) = start(script);
    task(&mut front, &mut clock, "btn_05");
    assert!(!shown(&front, "status"));
    task(&mut front, &mut clock, "btn_01");
    assert!(front.ui.messages.focused().is_none());
    assert_eq!(notices(&front, "Window refused"), 2);
    browse(&mut front, &mut clock);
    assert!(sent(&recording).is_empty());
    task(&mut front, &mut clock, "btn_00");
    enter(
        &mut front,
        &mut clock,
        "stall_advert",
        "edit_advert",
        "New advert",
    );
    frames(&mut front, &mut clock, 13);
    let adverts: Vec<_> = recording
        .messages()
        .into_iter()
        .filter_map(|row| match row.message {
            ClientMessage::ChatSend {
                channel: ChatChannel::Stall,
                text,
                ..
            } => Some(text),
            _ => None,
        })
        .collect();
    assert!(adverts.first().unwrap().starts_with("Fresh wares ("));
    assert!(
        adverts
            .iter()
            .filter(|text| text.starts_with("New advert ("))
            .count()
            >= 2
    );
    let before = front.world_player().unwrap().position;
    key(&mut front, KeyCode::KeyW, true);
    step_player(&mut front, &mut clock);
    assert_eq!(box_text(&front), "Close your stall?");
    step_player(&mut front, &mut clock);
    assert_eq!(front.world_player().unwrap().position, before);
    key(&mut front, KeyCode::KeyW, false);
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(notices(&front, "Stall closed at"), 1);
    assert_eq!(sent(&recording), vec![M::StallClose]);
}

#[test]
fn t_mch_05_in_range_non_gm_board_and_own_priority() {
    use cs_render::{hud::world_text::View, shading::Camera};

    let mut script = WorldScript::new(OWN).at(1, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(100, 2))]));
    for (id, distance, bits, style) in [(21, 5.0, state_bits::GM, 0), (22, 9.0, 0, 1), (23, 11.0, 0, 0)] {
        script = script
            .at(1, target_spawn(id, EntityKind::Player, 0.0, distance, 1, bits))
            .at(1, sign(id, true, style));
    }
    let script = on(
        script,
        ClientMessage::Emote { action: 7 },
        vec![
            sign(OWN, true, 0),
            own_places(
                StallState::Open,
                vec![StallOwnPlace {
                    place: 0,
                    at: at(BAG, 0),
                    serial: 100,
                    count: 1,
                    price: 37,
                }],
            ),
        ],
    );
    let (mut front, mut clock, _) = start(script);
    let size = cs_platform::window::PixelSize {
        width: 1024,
        height: 768,
    };
    let camera = |fov| {
        Camera::perspective(
            Vec3::new(0.0, 5.0, -14.0),
            Vec3::new(0.0, 0.0, 6.0),
            Vec3::Y,
            fov,
            4.0 / 3.0,
            0.1,
            100.0,
        )
        .unwrap()
    };
    let _ = front.world_labels(View::new(camera(0.9), size), |_| None);
    assert!(shown(&front, "board_one"));
    assert!(!shown(&front, "board_zero"));
    hover(&mut front, &mut clock, "board_one", "board0");
    assert_eq!(value(&front, "item_info", "string_1"), "Board price []");
    let previous = window_tree(&front, "board_one")
        .node(control(&front, "board_one", "board0"))
        .unwrap()
        .rect;
    let _ = front.world_labels(View::new(camera(0.6), size), |_| None);
    assert_ne!(
        window_tree(&front, "board_one")
            .node(control(&front, "board_one", "board0"))
            .unwrap()
            .rect,
        previous
    );
    send_signal(&mut front, &mut clock, 7);
    let labels = front.world_labels(View::new(camera(0.9), size), |_| None);
    assert!(shown(&front, "board_zero"));
    assert!(!shown(&front, "board_one"));
    assert!(labels.iter().any(|label| {
        label.entity == OWN
            && label
                .lines
                .iter()
                .any(|line| line.text == "Fresh wares" && line.colour == 0xffaabbcc)
    }));
    hover(&mut front, &mut clock, "board_zero", "board0");
    assert_eq!(value(&front, "item_info", "string_1"), "Board price [37]");
    let wide = cs_platform::window::PixelSize {
        width: 1920,
        height: 1080,
    };
    let scale = front.ui.windows.scale();
    front.resize_ui([wide.width, wide.height], scale);
    let view = View::new(camera(0.9), wide);
    front.world_labels(view, |_| None);
    let own = front.world_entities().unwrap().own_entity().unwrap();
    let [x, y] = view
        .project(own.motion.displayed.position + Vec3::Y * (own.traits.height * 1.1))
        .unwrap();
    let board = front.ui.windows.named_window("board_zero").unwrap();
    let [l, t, r, b] = front.ui.windows.window(board).unwrap().rect();
    assert_eq!(
        [l, t],
        [x as i32 - (r - l) / 2, y as i32 - (b - t) - scale.pixels(10)]
    );
}

#[test]
fn t_mch_05_stall_board_draws_below_opaque_dialog_without_taking_focus() {
    use cs_render::{hud::world_text::View, shading::Camera};

    let script = WorldScript::new(OWN)
        .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 6.0, 1, 0))
        .at(1, sign(OTHER, true, 0));
    let (mut front, mut clock, _) = start(script);
    let service = front.open_window("showcase", true, false).unwrap();
    assert_eq!(front.ui.windows.focused(), Some(service));

    let camera = Camera::perspective(
        Vec3::new(0.0, 5.0, -14.0),
        Vec3::new(0.0, 0.0, 6.0),
        Vec3::Y,
        0.9,
        4.0 / 3.0,
        0.1,
        100.0,
    )
    .unwrap();
    let view = View::new(camera, cs_platform::window::PixelSize::new(1024, 768));
    front.world_labels(view, |_| None);
    let board = front.ui.windows.named_window("board_zero").unwrap();
    let [left, top, _, _] = front.ui.windows.window(board).unwrap().rect();
    front.ui.windows.move_to(service, [left, top]);

    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let icon = draw
        .quads
        .iter()
        .position(|quad| quad.texture.asset_id() == Some(ICON))
        .unwrap();
    let background = draw
        .quads
        .iter()
        .position(|quad| quad.texture.asset_id() == Some(SERVICE_BACKGROUND))
        .unwrap();
    let [l, t, r, b] = draw.quads[background].rect;
    let [il, it, ir, ib] = draw.quads[icon].rect;
    assert!(
        l <= il && t <= it && r >= ir && b >= ib,
        "dialog must cover the icon"
    );
    assert!(icon < background, "draw the stall icon before the opaque dialog");

    front.ui.windows.move_to(service, [30, 60]);
    let icon = point(&front, "board_zero", "board0");
    click_at(&mut front, &mut clock, icon, MouseButton::Left);
    assert_eq!(front.ui.windows.focused(), Some(service));
}

fn browse(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    front
        .send_world(ClientMessage::Target { target: Some(OTHER) })
        .unwrap();
    let mut picks = PickFixture::default();
    picks.body(OTHER, true, false);
    front.queue_input(InputEvent::CursorMoved(CursorPosition { x: 780.0, y: 400.0 }));
    target_step(front, clock, &mut picks);
    click_target(front, clock, &mut picks, MouseButton::Right, 780.0);
    frames(front, clock, 3);
}

fn contents(price: u64) -> ServerMessage {
    ServerMessage::StallContents {
        owner: OTHER,
        open: true,
        code: ItemCode::Ok,
        title: "Fixture seller".into(),
        places: vec![StallPlace {
            place: 0,
            inst: stack(100, 4),
            price,
        }],
    }
}

#[test]
fn t_mch_06_browse_purchase_fresh_quote_and_leave_once() {
    let mut script = WorldScript::new(OWN)
        .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
        .at(1, sign(OTHER, true, 0))
        .at(1, snapshot(55, 0, 100, vec![(at(BAG, 2), stack(100, 3))]));
    script = on(
        script,
        M::StallBrowse { seq: 0, owner: OTHER },
        vec![ack(0, ItemCode::TooFar)],
    );
    script = on(
        script,
        M::StallBrowse { seq: 1, owner: OTHER },
        vec![contents(20), ack(1, ItemCode::Ok)],
    );
    script = on(
        script,
        M::StallBuy {
            seq: 2,
            owner: OTHER,
            place: 0,
            serial: 100,
            count: 2,
            price: 20,
            to: Some(at(BAG, 2)),
        },
        vec![contents(15), ack(2, ItemCode::PriceChanged)],
    );
    script = on(
        script,
        M::StallBuy {
            seq: 3,
            owner: OTHER,
            place: 0,
            serial: 100,
            count: 1,
            price: 15,
            to: Some(at(BAG, 2)),
        },
        vec![ack(3, ItemCode::Ok)],
    );
    script = on(
        script,
        ClientMessage::Emote { action: 12 },
        vec![
            sign(OTHER, false, 0),
            ServerMessage::StallSold {
                buyer: "Shopper".into(),
                item: 100,
                count: 1,
                price: 15,
                received: 12,
            },
        ],
    );
    let (mut front, mut clock, recording) = start(script);
    browse(&mut front, &mut clock);
    assert_eq!(box_text(&front), "Browse refused");
    answer(&mut front, &mut clock, BoxAnswer::Ok);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY));
    assert_eq!(value(&front, BUY, "text_title"), "Fixture seller");
    assert_eq!(value(&front, BUY, "10"), "4");
    drag(&mut front, &mut clock, BUY, "stall0", "bag0");
    enter(&mut front, &mut clock, "stall_count", "edit_count", "4");
    assert_eq!(notices(&front, "Too little money"), 1);
    for (count, notice) in [("2", "Price changed"), ("1", "Bought 1 Fixture wares for 15")] {
        drag(&mut front, &mut clock, BUY, "stall0", "bag0");
        enter(&mut front, &mut clock, "stall_count", "edit_count", count);
        ui_click(&mut front, &mut clock, "stall_confirm", "btn_ok");
        assert_eq!(notices(&front, notice), 1);
    }
    send_signal(&mut front, &mut clock, 12);
    assert!(!shown(&front, BUY));
    assert_eq!(
        notices(&front, "Shopper bought 1 Fixture wares at 15, paid 12"),
        1
    );
    assert_eq!(
        sent(&recording)
            .iter()
            .filter(|message| **message == M::StallLeave)
            .count(),
        1
    );
}

fn offer(page: u8, left: Option<u32>) -> MallOffer {
    MallOffer {
        offer: 90,
        item: 100,
        count: 2,
        price: 50,
        page,
        place: 0,
        state: 1,
        lifetime: 0,
        left,
    }
}

fn requests(recording: &Recording) -> usize {
    recording
        .messages()
        .iter()
        .filter(|row| matches!(row.message, ClientMessage::MallRequest { .. }))
        .count()
}

#[test]
fn t_mch_07_mall_entry_paths_balance_limit_and_server_close() {
    let mut script = WorldScript::new(OWN);
    script = on(
        script,
        ClientMessage::MallRequest { seq: 0 },
        vec![ack(0, ItemCode::Unavailable)],
    );
    script = on(
        script,
        ClientMessage::MallRequest { seq: 1 },
        vec![ack(1, ItemCode::NoSpace)],
    );
    script = on(
        script,
        ClientMessage::MallRequest { seq: 2 },
        vec![
            ServerMessage::MallOpen {
                balance: 100,
                offers: vec![offer(1, Some(1))],
            },
            ack(2, ItemCode::Ok),
        ],
    );
    script = on(
        script,
        ClientMessage::Emote { action: 15 },
        vec![ServerMessage::NpcMenu {
            npc: 51,
            menu: 4,
            mall_shown: None,
        }],
    );
    script = on(
        script,
        M::MallBuy {
            seq: 3,
            offer: 90,
            price: 50,
        },
        vec![ServerMessage::MallBalance { balance: 70 }, ack(3, ItemCode::Ok)],
    );
    script = on(
        script,
        ClientMessage::Emote { action: 16 },
        vec![ServerMessage::MallClosed {
            code: ItemCode::TooFar,
            detail: None,
        }],
    );
    script = script.at(1, snapshot(100, 0, 100, vec![]));
    let (mut front, mut clock, recording) = start(script);
    front.open_window("status", false, false).unwrap();
    task(&mut front, &mut clock, "btn_01");
    assert!(front.ui.messages.focused().is_none());
    assert_eq!(requests(&recording), 0);
    front.close_window("status");
    for expected in ["Mall unavailable", "Mall has no space"] {
        task(&mut front, &mut clock, "btn_01");
        assert_eq!(box_text(&front), "Button question?");
        answer(&mut front, &mut clock, BoxAnswer::Yes);
        assert_eq!(box_text(&front), expected);
        answer(&mut front, &mut clock, BoxAnswer::Ok);
    }
    send_signal(&mut front, &mut clock, 15);
    ui_click(&mut front, &mut clock, "npc_menu", "choose");
    assert!(shown(&front, MALL));
    assert!(!shown(&front, "npc_menu"));
    assert!(front.ui.messages.focused().is_none());
    assert_eq!(value(&front, MALL, "string_page"), "Page 1 of 2");
    ui_click(&mut front, &mut clock, MALL, "btn_page_down");
    let cell = point(&front, MALL, "mall0");
    click_at(&mut front, &mut clock, cell, MouseButton::Right);
    assert_eq!(box_text(&front), "Buy 2 Fixture wares for 50 of 100?");
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(value(&front, MALL, "text_balance"), "Balance 70");
    frames(&mut front, &mut clock, 11);
    click_at(&mut front, &mut clock, cell, MouseButton::Right);
    assert_eq!(notices(&front, "Limit reached"), 1);
    send_signal(&mut front, &mut clock, 16);
    assert!(!shown(&front, MALL));
    assert_eq!(notices(&front, "Too far"), 1);
    assert_eq!(
        sent(&recording),
        vec![M::MallBuy {
            seq: 3,
            offer: 90,
            price: 50
        }]
    );
}

#[test]
fn t_mch_08_submenus_back_refusal_and_granted_shop() {
    let mut script = on(
        WorldScript::new(OWN),
        ClientMessage::Emote { action: 15 },
        vec![ServerMessage::NpcMenu {
            npc: 51,
            menu: 1,
            mall_shown: None,
        }],
    );
    for (id, replacement) in [(1, 2), (2, 3), (3, 1)] {
        script = on(
            script,
            ClientMessage::NpcMenuChoice {
                npc: 51,
                menu: id,
                choice: 0,
            },
            vec![ServerMessage::NpcMenu {
                npc: 51,
                menu: replacement,
                mall_shown: None,
            }],
        );
    }
    script = on(
        script,
        ClientMessage::Emote { action: 17 },
        vec![
            ServerMessage::NpcWindowClose {
                npc: 51,
                window: NpcWindow::Menu,
                code: Some(ItemCode::TooFar),
                detail: None,
            },
            ServerMessage::ShopOpen {
                npc: 51,
                shop: 2,
                currency: 0,
                tax_percent: 0,
                entries: vec![ShopEntry {
                    item: 100,
                    page: 0,
                    place: 0,
                    price: 25,
                    stock: None,
                }],
                grant: Some(ShopGrant {
                    state: 1,
                    lifetime: 121,
                }),
                pages: 1,
                page_size: 1,
            },
        ],
    );
    let (mut front, mut clock, _) = start(script);
    send_signal(&mut front, &mut clock, 15);
    for (window, label) in [
        ("npc_menu", "Next"),
        ("merchant_menu_two", "Further"),
        ("merchant_menu_three", "Back"),
    ] {
        assert_eq!(value(&front, window, "choice_label"), label);
        ui_click(&mut front, &mut clock, window, "choose");
    }
    assert!(shown(&front, "npc_menu"));
    send_signal(&mut front, &mut clock, 17);
    assert_eq!(box_text(&front), "Too far");
    answer(&mut front, &mut clock, BoxAnswer::Ok);
    assert!(shown(&front, "shop"));
    let item = item_core(&front).item(Source::Shop(0, 0)).unwrap();
    assert_eq!(item.state, 1);
    hover(&mut front, &mut clock, "shop", "shop0");
    assert_eq!(value(&front, "item_info", "string_1"), "Grant Timed (2)");
}

// IWN-051 (Q-2624): a shop's goods are no instances yet: with or without the shop's grant, the tooltip's `{durability}`
// is the item's combined `durability_max` (10). The grant row names the state, which a good without a grant lacks, so
// there it adds no line rather than a placeholder's name; no line holds a `{`.
#[test]
fn iwn_051_q2624_shop_goods_show_their_maximum_as_current_durability() {
    for (grant, expected) in [
        (None, ["Fixture wares", "Current Durability : 10", ""]),
        (
            Some(ShopGrant {
                state: 1,
                lifetime: 121,
            }),
            ["Fixture wares", "Current Durability : 10", "Grant Timed (2)"],
        ),
    ] {
        let script = on(
            WorldScript::new(OWN),
            ClientMessage::Emote { action: 17 },
            vec![ServerMessage::ShopOpen {
                npc: 51,
                shop: 2,
                currency: 0,
                tax_percent: 0,
                // The entry as the wire gives it, with no limit on the goods.
                entries: vec![
                    toml::from_str::<ShopEntry>("item = 100\npage = 0\nplace = 0\nprice = 25").unwrap(),
                ],
                grant,
                pages: 1,
                page_size: 1,
            }],
        );
        let mut source = source(false);
        let grant_row = "{when='ctx = shop_buy',text='Grant";
        assert!(ITEMS.contains(grant_row));
        source.insert(
            "profile/ui/items.toml",
            ITEMS.replace(
                grant_row,
                &format!(
                    "{{when='ctx = shop_buy',text='Current Durability : {{durability}}'}},\n    {grant_row}"
                ),
            ),
        );
        let (mut front, mut clock, _recording) = start_with_source(script, &source);
        send_signal(&mut front, &mut clock, 17);
        let case = format!("grant {}", grant.is_some());
        assert!(shown(&front, "shop"), "{case}");
        hover(&mut front, &mut clock, "shop", "shop0");
        assert!(shown(&front, "item_info"), "{case}");
        let lines: Vec<String> = (0..5)
            .map(|index| value(&front, "item_info", &format!("string_{index}")))
            .collect();
        assert_eq!(lines[..3], expected, "{case}");
        assert!(lines.iter().all(|line| !line.contains('{')), "{case}: {lines:?}");
    }
}

// T-IWN-08, IWN-062 (Q-2284): the mall shows the shop layout without a shop ID, so of three `iwn.shop.titles` rows (a
// range, an empty `shops`, none) only the third's control shows.
#[test]
fn t_iwn_08_q2284_the_mall_shows_only_the_title_row_without_shops() {
    let script = on(
        WorldScript::new(OWN),
        ClientMessage::MallRequest { seq: 0 },
        vec![
            ServerMessage::MallOpen {
                balance: 4_000,
                offers: vec![],
            },
            ack(0, ItemCode::Ok),
        ],
    );
    let mut source = source(false);
    let asset = format!("ui/merchant/{MALL}.cslayout");
    let mut mall = layout::read(&source.read(&asset, 1 << 20).unwrap()).unwrap();
    let close = mall
        .root
        .children
        .iter()
        .find(|node| node.id == "btn_close")
        .unwrap()
        .clone();
    for id in ["title_smith", "title_inn", "title_store"] {
        let mut title = close.clone();
        title.id = id.into();
        mall.root.children.push(title);
    }
    source.insert(asset, layout::write(&mall).unwrap());
    source.insert(
        "profile/ui/items.toml",
        format!(
            "{ITEMS}\n[iwn.shop]\ntitles = [{{ control = 'title_smith', shops = [[122000, 122999]] }}, \
             {{ control = 'title_inn', shops = [] }}, {{ control = 'title_store' }}]\n"
        ),
    );
    let (mut front, mut clock, _recording) = start_with_source(script, &source);
    task(&mut front, &mut clock, "btn_01");
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert!(shown(&front, MALL));
    let tree = window_tree(&front, MALL);
    let titles = ["title_smith", "title_inn", "title_store"]
        .map(|id| !tree.node(tree.find([id]).unwrap()).unwrap().hidden);
    assert_eq!(titles, [false, false, true]);
}

#[test]
fn t_mch_09_question_override_sparse_pages_and_truncated_location() {
    let script = on(
        WorldScript::new(OWN),
        ClientMessage::MallRequest { seq: 0 },
        vec![
            ServerMessage::MallOpen {
                balance: 4_000,
                offers: vec![],
            },
            ack(0, ItemCode::Ok),
        ],
    );
    let script = on(
        script,
        ClientMessage::Emote { action: 20 },
        vec![
            ServerMessage::Teleport {
                position: [-1.9, 0.0, 2.9],
                heading: 0.0,
            },
            ServerMessage::MallOpen {
                balance: 4_000,
                offers: vec![offer(2, None)],
            },
            sign(OWN, true, 0),
        ],
    );
    let (mut front, mut clock, recording) = start(script);
    task(&mut front, &mut clock, "btn_01");
    assert_eq!(box_text(&front), "Button question?");
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&recording), 1);
    assert!(front.ui.messages.focused().is_none());
    assert_eq!(value(&front, MALL, "string_page"), "Page 1 of 1");
    command(&mut front, &mut clock, "mall");
    assert_eq!(box_text(&front), "Mall question?");
    answer(&mut front, &mut clock, BoxAnswer::No);
    assert_eq!(requests(&recording), 1);
    send_signal(&mut front, &mut clock, 20);
    // MCH-051 (Q-2462): `btn_page_up` on the first page stays there; `btn_page_down` is the page after.
    ui_click(&mut front, &mut clock, MALL, "btn_page_up");
    assert_eq!(value(&front, MALL, "string_page"), "Page 1 of 3");
    ui_click(&mut front, &mut clock, MALL, "btn_page_down");
    assert_eq!(value(&front, MALL, "string_page"), "Page 2 of 3");
    assert_eq!(asset_count(&mut front), 0);
    ui_click(&mut front, &mut clock, MALL, "btn_page_down");
    assert_eq!(value(&front, MALL, "string_page"), "Page 3 of 3");
    assert_eq!(asset_count(&mut front), 1);
    ui_click(&mut front, &mut clock, MALL, "btn_page_down");
    assert_eq!(value(&front, MALL, "string_page"), "Page 3 of 3");
    ui_click(&mut front, &mut clock, MALL, "btn_page_up");
    assert_eq!(value(&front, MALL, "string_page"), "Page 2 of 3");
    ui_click(&mut front, &mut clock, MALL, "btn_page_down");
    assert_eq!(value(&front, MALL, "string_page"), "Page 3 of 3");
    hover(&mut front, &mut clock, MALL, "mall0");
    assert_eq!(
        value(&front, "item_info", "string_1"),
        "Offer 50 x2 left [] expires []"
    );
    step_player(&mut front, &mut clock);
    let hp = window_tree(&front, "hp_bar");
    let pos = hp.find(["nearby", "text_position"]).unwrap();
    assert_eq!(hp.node(pos).unwrap().text.as_deref(), Some("-1, -2"));
    assert!(
        recording.messages().iter().any(|row| matches!(&row.message,
        ClientMessage::ChatSend { channel: ChatChannel::Stall, text, .. } if text == "Fresh wares (-1, -2)"))
    );
}

#[test]
fn t_mch_03_single_item_full_stall_cancel_and_movement_close() {
    let mut source = source(false);
    source.insert(
        "profile/stalls.toml",
        "[stall]\nenabled=true\nplaces=1\nprice_max=99",
    );
    let item = stack(200, 1);
    let placed = StallOwnPlace {
        place: 0,
        at: at(BAG, 0),
        serial: item.serial,
        count: 1,
        price: 1,
    };
    let mut script = WorldScript::new(OWN).at(
        1,
        snapshot(0, 0, 100, vec![(placed.at, item), (at(BAG, 1), stack(100, 2))]),
    );
    script = on(script, M::StallOpen { seq: 0 }, stall_opened(0));
    script = on(
        script,
        M::StallAdd {
            seq: 1,
            place: 0,
            at: placed.at,
            serial: placed.serial,
            count: 1,
            price: 1,
        },
        vec![
            own_places(StallState::SettingUp, vec![placed]),
            ack(1, ItemCode::Ok),
        ],
    );
    script = on(script, M::StallOpen { seq: 2 }, stall_opened(2));
    let (mut front, mut clock, recording) = start_with_source(script, &source);
    task(&mut front, &mut clock, "btn_00");
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    assert!(shown(&front, "stall_price"));
    assert!(!shown(&front, "stall_count"));
    enter(&mut front, &mut clock, "stall_price", "edit_price", "1");
    ui_click(&mut front, &mut clock, "stall_confirm", "btn_ok");
    drag(&mut front, &mut clock, SETUP, "bag1", "stall0");
    assert_eq!(notices(&front, "Stall full"), 1);
    ui_click(&mut front, &mut clock, SETUP, "btn_cancel");
    assert!(!shown(&front, SETUP));
    task(&mut front, &mut clock, "btn_00");
    assert!(shown(&front, SETUP));
    front
        .ui
        .windows
        .focus(front.ui.windows.named_window("task_bar").unwrap());
    // Editing owns movement keys until the player leaves the title field.
    let setup = front.ui.windows.named_window(SETUP).unwrap();
    front.ui.windows.window_mut(setup).unwrap().tree.focus_entry(None);
    key(&mut front, KeyCode::KeyW, true);
    step_player(&mut front, &mut clock);
    key(&mut front, KeyCode::KeyW, false);
    step_player(&mut front, &mut clock);
    assert!(!shown(&front, SETUP));
    assert_eq!(
        sent(&recording)
            .iter()
            .filter(|message| **message == M::StallClose)
            .count(),
        2
    );
}

#[test]
fn t_mch_06_full_bag_full_place_idle_and_explicit_leave() {
    let listing = ServerMessage::StallContents {
        owner: OTHER,
        open: true,
        code: ItemCode::Ok,
        title: "Fixture seller".into(),
        places: vec![
            StallPlace {
                place: 0,
                inst: stack(200, 1),
                price: 30,
            },
            StallPlace {
                place: 1,
                inst: stack(100, 4),
                price: 5,
            },
        ],
    };
    let full = (0..4).map(|index| (at(BAG, index), stack(100, 50))).collect();
    let script = WorldScript::new(OWN)
        .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
        .at(1, sign(OTHER, true, 0))
        .at(1, snapshot(55, 0, 100, full));
    let script = on(
        script,
        M::StallBrowse { seq: 0, owner: OTHER },
        vec![listing.clone(), ack(0, ItemCode::Ok)],
    );
    let script = on(
        script,
        M::StallBrowse { seq: 1, owner: OTHER },
        vec![listing.clone(), ack(1, ItemCode::Ok)],
    );
    let script = on(
        script,
        M::StallBrowse { seq: 3, owner: OTHER },
        vec![listing, ack(3, ItemCode::Ok)],
    );
    let script = on(
        script,
        ClientMessage::Emote { action: 8 },
        vec![snapshot(55, 0, 100, vec![])],
    );
    let script = on(
        script,
        M::StallBuy {
            seq: 2,
            owner: OTHER,
            place: 0,
            serial: 200,
            count: 1,
            price: 30,
            to: Some(at(BAG, 0)),
        },
        vec![ack(2, ItemCode::Ok)],
    );
    let (mut front, mut clock, recording) = start(script);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY));
    drag(&mut front, &mut clock, BUY, "stall0", "bag0");
    assert!(!shown(&front, "stall_confirm"));
    drag(&mut front, &mut clock, BUY, "stall1", "bag0");
    assert!(!shown(&front, "stall_count"));
    frames(&mut front, &mut clock, 32);
    assert!(!shown(&front, BUY));
    send_signal(&mut front, &mut clock, 8);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY), "{:?}", front.state());
    drag(&mut front, &mut clock, BUY, "stall0", "bag0");
    assert!(shown(&front, "stall_confirm"), "{:?}", front.state());
    ui_click(&mut front, &mut clock, "stall_confirm", "btn_ok");
    assert_eq!(notices(&front, "Bought 1 Fixture wares for 30"), 1);
    ui_click(&mut front, &mut clock, BUY, "btn_close");
    assert!(!shown(&front, BUY));
    browse(&mut front, &mut clock);
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(!shown(&front, BUY));
    assert_eq!(
        sent(&recording)
            .iter()
            .filter(|message| **message == M::StallLeave)
            .count(),
        3
    );
}

// MCH-040 and 2J (Q-1620): a `browse_failures` row whose `text` is `""`, or a string ID whose string is
// empty, refuses silently, with no line and no box even when `box` is true; IWN-014 does not print either.
#[test]
fn q1620_mch_040_empty_browse_failure_text_is_silent() {
    let mut source = source(false);
    source.insert(
        "profile/ui/stalls.toml",
        PROFILE.replace(
            "browse_failures = [{code='too_far',text='merchant.browse_refused',box=true}]",
            "browse_failures = [{code='too_far',text='',box=true},{code='failed',text='merchant.silent',box=true}]",
        ),
    );
    let mut script = WorldScript::new(OWN)
        .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
        .at(1, sign(OTHER, true, 0))
        .at(1, snapshot(55, 0, 100, vec![]));
    for (seq, code) in [(0, ItemCode::TooFar), (1, ItemCode::Failed)] {
        script = on(script, M::StallBrowse { seq, owner: OTHER }, vec![ack(seq, code)]);
    }
    let (mut front, mut clock, recording) = start_with_source(script, &source);
    for seq in 0..2 {
        let lines = front.hud().unwrap().lines().len();
        browse(&mut front, &mut clock);
        assert_eq!(
            sent(&recording).last(),
            Some(&M::StallBrowse { seq, owner: OTHER })
        );
        assert!(front.ui.messages.focused().is_none(), "browse {seq} opened a box");
        assert_eq!(
            front.hud().unwrap().lines().len(),
            lines,
            "browse {seq} printed a line"
        );
        assert!(!shown(&front, BUY));
    }
    assert_eq!(notices(&front, "Too far") + notices(&front, "Request refused"), 0);
}

fn leaves(recording: &Recording) -> usize {
    sent(recording)
        .iter()
        .filter(|message| **message == M::StallLeave)
        .count()
}

// MCH-041, MCH-043 and MCH-070: a closed listing ends browsing without `StallLeave`; Enter,
// `btn_ok` and the owner despawning each close with one; stall places carry their unit price.
#[test]
fn t_mch_06_closed_contents_enter_ok_and_despawn() {
    let mut script = WorldScript::new(OWN)
        .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
        .at(1, sign(OTHER, true, 0))
        .at(1, snapshot(55, 0, 100, vec![]));
    for seq in 0..4 {
        script = on(
            script,
            M::StallBrowse { seq, owner: OTHER },
            vec![contents(20), ack(seq, ItemCode::Ok)],
        );
    }
    script = on(
        script,
        ClientMessage::Emote { action: 21 },
        vec![ServerMessage::StallContents {
            owner: OTHER,
            open: false,
            code: ItemCode::TooFar,
            title: String::new(),
            places: vec![],
        }],
    );
    script = on(
        script,
        ClientMessage::Emote { action: 22 },
        vec![ServerMessage::EntityDespawn {
            id: OTHER,
            reason: DespawnReason::Left,
        }],
    );
    let (mut front, mut clock, recording) = start(script);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY));
    hover(&mut front, &mut clock, BUY, "stall0");
    assert_eq!(value(&front, "item_info", "string_1"), "Stall price [20]");
    send_signal(&mut front, &mut clock, 21);
    assert!(!shown(&front, BUY));
    assert_eq!(notices(&front, "Too far"), 1);
    assert_eq!(leaves(&recording), 0);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY));
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert!(!shown(&front, BUY));
    assert_eq!(leaves(&recording), 1);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY));
    ui_click(&mut front, &mut clock, BUY, "btn_ok");
    assert!(!shown(&front, BUY));
    assert_eq!(leaves(&recording), 2);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY));
    send_signal(&mut front, &mut clock, 22);
    assert!(!shown(&front, BUY));
    assert_eq!(leaves(&recording), 3);
}

// MCH-053: `btn_close`, Escape and the player's own movement (`hide_on_move`) close the mall and
// each send one `MallClose`.
#[test]
fn t_mch_07_close_button_escape_and_movement_send_mall_close() {
    let mut script = WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![]));
    for seq in 0..3 {
        script = on(
            script,
            ClientMessage::MallRequest { seq },
            vec![
                ServerMessage::MallOpen {
                    balance: 100,
                    offers: vec![offer(0, None)],
                },
                ack(seq, ItemCode::Ok),
            ],
        );
    }
    let (mut front, mut clock, recording) = start(script);
    let closes = |recording: &Recording| {
        sent(recording)
            .iter()
            .filter(|message| **message == M::MallClose)
            .count()
    };
    let open = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        task(front, clock, "btn_01");
        answer(front, clock, BoxAnswer::Yes);
        assert!(shown(front, MALL));
    };
    open(&mut front, &mut clock);
    ui_click(&mut front, &mut clock, MALL, "btn_close");
    assert!(!shown(&front, MALL));
    assert_eq!(closes(&recording), 1);
    open(&mut front, &mut clock);
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(!shown(&front, MALL));
    assert_eq!(closes(&recording), 2);
    open(&mut front, &mut clock);
    key(&mut front, KeyCode::KeyW, true);
    step_player(&mut front, &mut clock);
    key(&mut front, KeyCode::KeyW, false);
    step_player(&mut front, &mut clock);
    assert!(!shown(&front, MALL));
    assert_eq!(closes(&recording), 3);
}

// MCH-011: trade fails locally while the player sets up a stall and while it is a merchant.
#[test]
fn t_mch_02_trade_refused_while_setting_up_or_merchant() {
    let mut script = on(
        WorldScript::new(OWN)
            .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
            .at(1, snapshot(100, 0, 100, vec![])),
        M::StallOpen { seq: 0 },
        stall_opened(0),
    );
    script = on(
        script,
        ClientMessage::Emote { action: 23 },
        vec![sign(OWN, true, 0)],
    );
    let (mut front, mut clock, recording) = start(script);
    let asks = || {
        recording
            .messages()
            .iter()
            .filter(|row| matches!(row.message, ClientMessage::TradeAsk { .. }))
            .count()
    };
    front
        .send_world(ClientMessage::Target { target: Some(OTHER) })
        .unwrap();
    task(&mut front, &mut clock, "btn_00");
    assert!(shown(&front, SETUP));
    task(&mut front, &mut clock, "btn_02");
    assert_eq!(notices(&front, "Cannot trade"), 1);
    send_signal(&mut front, &mut clock, 23);
    assert!(!shown(&front, SETUP));
    task(&mut front, &mut clock, "btn_02");
    assert_eq!(notices(&front, "Cannot trade"), 2);
    assert_eq!(asks(), 0);
}

// MCH-020: opening a stall stops the player's own movement before `StallOpen`; while trading or
// dead the action prints `items.stall.cannot` and sends nothing.
#[test]
fn t_mch_03_open_stops_movement_and_dead_or_trading_cannot_open() {
    use cs_client::session::messages::{TradePartner, TradePhase};

    let trade = |state| ServerMessage::TradeState {
        state,
        partner: Some(TradePartner {
            id: OTHER,
            name: "Partner".into(),
        }),
        decided_self: false,
        decided_partner: false,
        reason: None,
        detail: None,
    };
    let mut script = on(
        WorldScript::new(OWN)
            .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
            .at(1, snapshot(100, 0, 100, vec![])),
        M::StallOpen { seq: 0 },
        stall_opened(0),
    );
    script = on(
        script,
        ClientMessage::Emote { action: 31 },
        vec![trade(TradePhase::Open)],
    );
    script = on(
        script,
        ClientMessage::Emote { action: 32 },
        vec![
            trade(TradePhase::None),
            ServerMessage::Death {
                id: OWN,
                killer: None,
            },
        ],
    );
    let mut source = source(false);
    let bindings = cs_profile::engine::controls::BINDINGS_FILE;
    let config = String::from_utf8(source.read(bindings, 32768).unwrap()).unwrap();
    source.insert(
        bindings,
        config + "\n[[bind]]\naction='auto_run'\nkeys=['KeyE']\n",
    );
    let (mut front, mut clock, recording) = start_with_source(script, &source);
    key(&mut front, KeyCode::KeyE, true);
    step_player(&mut front, &mut clock);
    key(&mut front, KeyCode::KeyE, false);
    step_player(&mut front, &mut clock);
    assert!(front.world_controls().unwrap().mover.auto_run);
    task(&mut front, &mut clock, "btn_00");
    assert_eq!(sent(&recording), [M::StallOpen { seq: 0 }]);
    assert!(shown(&front, SETUP));
    assert!(!front.world_controls().unwrap().mover.auto_run);
    let before = front.world_player().unwrap().position;
    step_player(&mut front, &mut clock);
    assert_eq!(front.world_player().unwrap().position, before);
    ui_click(&mut front, &mut clock, SETUP, "btn_cancel");
    assert_eq!(sent(&recording), [M::StallOpen { seq: 0 }, M::StallClose]);

    for (count, signal) in [(1, 31), (2, 32)] {
        send_signal(&mut front, &mut clock, signal);
        // A trade restricts the pointer to its own windows; the chat command still reaches the action.
        command(&mut front, &mut clock, "stall");
        assert!(!shown(&front, SETUP));
        assert_eq!(notices(&front, "Cannot open a stall"), count, "signal {signal}");
    }
    assert!(front.world_controls().unwrap().mover.locks.dead);
    assert_eq!(sent(&recording).len(), 2);
}

// MCH-021: a partly staged stack shows the count left in its bag place and the staged count in
// its stall place; the rest can still be staged.
#[test]
fn t_mch_03_partly_staged_stack_shows_the_count_left() {
    let staged = StallOwnPlace {
        place: 0,
        at: at(BAG, 0),
        serial: 100,
        count: 2,
        price: 9,
    };
    let mut script = WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![(at(BAG, 0), stack(100, 5))]));
    script = on(script, M::StallOpen { seq: 0 }, stall_opened(0));
    script = on(
        script,
        M::StallAdd {
            seq: 1,
            place: 0,
            at: staged.at,
            serial: 100,
            count: 2,
            price: 9,
        },
        vec![
            own_places(StallState::SettingUp, vec![staged]),
            ack(1, ItemCode::Ok),
        ],
    );
    let (mut front, mut clock, recording) = start(script);
    task(&mut front, &mut clock, "btn_00");
    assert_eq!(value(&front, SETUP, "bc0"), "5");
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    assert_eq!(value(&front, "stall_count", "edit_count"), "5");
    enter(&mut front, &mut clock, "stall_count", "edit_count", "2");
    enter(&mut front, &mut clock, "stall_price", "edit_price", "9");
    ui_click(&mut front, &mut clock, "stall_confirm", "btn_ok");
    assert_eq!(sent(&recording).len(), 2);
    assert_eq!(value(&front, SETUP, "bc0"), "3");
    assert_eq!(value(&front, SETUP, "sc0"), "2");
    drag(&mut front, &mut clock, SETUP, "bag0", "stall2");
    assert_eq!(value(&front, "stall_count", "edit_count"), "3");
}

// MCH-022: the built-in last refusal row refuses an item whose state flags hold `no_trade` as a
// `not_allowed` answer would show (no `mch.stall.add_failures` row: `items.stall.cannot`).
#[test]
fn t_mch_03_no_trade_item_is_refused_by_the_built_in_row() {
    let mut barred = stack(100, 2);
    barred.state = 2;
    let script = on(
        WorldScript::new(OWN).at(
            1,
            snapshot(
                100,
                0,
                100,
                vec![(at(BAG, 0), barred), (at(BAG, 1), stack(200, 1))],
            ),
        ),
        M::StallOpen { seq: 0 },
        stall_opened(0),
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &source(false), |content| {
        fixture_tables(content);
        let states = fixture_entity_table(
            "column=[{name='id',type='u32',key=true},{name='flags',type='flags',values=['no_trade']}]",
            vec![
                RowInput::new(())
                    .with("id", 2_u32)
                    .with("flags", vec!["no_trade"]),
            ],
        );
        content.tables.insert("item_states".into(), states);
    });
    frames(&mut front, &mut clock, 4);
    task(&mut front, &mut clock, "btn_00");
    assert!(shown(&front, SETUP));
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    assert_eq!(notices(&front, "Cannot open a stall"), 1);
    assert!(!shown(&front, "stall_count"));
    assert!(!shown(&front, "stall_price"));
    drag(&mut front, &mut clock, SETUP, "bag1", "stall0");
    assert!(shown(&front, "stall_price"));
    assert_eq!(notices(&front, "Cannot open a stall"), 1);
    assert_eq!(sent(&recording), [M::StallOpen { seq: 0 }]);
}

// MCH-025: showing `exit_menu` while a merchant first sends `StallClose`.
#[test]
fn t_mch_04_exit_menu_sends_stall_close_first() {
    let script = on(
        WorldScript::new(OWN).at(1, sign(OWN, true, 0)),
        M::StallClose,
        vec![own_places(StallState::None, vec![]), sign(OWN, false, 0)],
    );
    let (mut front, mut clock, recording) = start(script);
    assert_eq!(notices(&front, "Stall opened at"), 1);
    assert!(sent(&recording).is_empty());
    front.queue_action(ScreenAction::ExitMenuOpen);
    frames(&mut front, &mut clock, 4);
    assert!(shown(&front, "exit_menu"));
    assert_eq!(sent(&recording), [M::StallClose]);
    assert_eq!(notices(&front, "Stall closed at"), 1);
}

// MCH-043: the player's own movement hides `stall_buy` (`hide_on_move`), which sends one
// `StallLeave`.
#[test]
fn t_mch_06_own_movement_closes_the_browse_window() {
    let script = on(
        WorldScript::new(OWN)
            .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
            .at(1, sign(OTHER, true, 0))
            .at(1, snapshot(55, 0, 100, vec![])),
        M::StallBrowse { seq: 0, owner: OTHER },
        vec![contents(20), ack(0, ItemCode::Ok)],
    );
    let (mut front, mut clock, recording) = start(script);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY));
    assert_eq!(leaves(&recording), 0);
    key(&mut front, KeyCode::KeyW, true);
    step_player(&mut front, &mut clock);
    key(&mut front, KeyCode::KeyW, false);
    step_player(&mut front, &mut clock);
    assert!(!shown(&front, BUY));
    assert_eq!(leaves(&recording), 1);
}

/// `source(false)` with a sub task bar holding the stall button (MCH-010) that the task bar's `btn_05` opens, and
/// `stall_setup` registered `hides_others` and `hide_on_move`.
fn subbar_source() -> MemorySource {
    let mut source = source(false);
    let hud = String::from_utf8(source.read("profile/hud.toml", 32768).unwrap()).unwrap();
    let menu = "{ control='btn_05', action='window', arg='task_bar_sub' }";
    source.insert(
        "profile/hud.toml",
        hud.replace("{ control='btn_05', action='window', arg='status' }", menu),
    );
    source.insert(cs_profile::MANIFEST_ID,
        "name='merchant-tests'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','items','stalls','stalls_ui','helper_ui']\n");
    source.insert(
        "profile/ui/helper.toml",
        "[hlp.subbar]\nbuttons = [{ control='btn_merchant', action='server', arg='stall' }]\n",
    );
    let bar = node("root.children", "btn_merchant", "[5,5,115,25]", "kind='button'");
    source.insert(
        "ui/merchant/task_bar_sub.cslayout",
        layout::write(&layout_source("[0,0,120,60]", &bar)).unwrap(),
    );
    let registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    let mut entries: toml::Table = registry.parse().unwrap();
    for (name, layout, styles) in [
        (
            "task_bar_sub",
            Some("ui/merchant/task_bar_sub.cslayout"),
            vec!["hide_on_move"],
        ),
        (SETUP, None, vec!["hides_others", "hide_on_move"]),
    ] {
        let entry = entries.get_mut(name).unwrap().as_table_mut().unwrap();
        if let Some(layout) = layout {
            entry.insert("layout".into(), layout.into());
            entry.insert("place".into(), "centre".into());
        }
        entry.insert("styles".into(), styles.into());
    }
    source.insert(layout::registry::ASSET_ID, toml::to_string(&entries).unwrap());
    source
}

// MCH-010, MCH-020: the sub task bar's stall button, pressed after a task-bar button opens the bar, sends one
// `StallOpen`; the accepted reply shows `stall_setup` (registered `hides_others` and `hide_on_move`).
#[test]
fn t_mch_02_sub_task_bar_stall_button_opens_the_setup_window() {
    let script = on(
        WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![(at(BAG, 0), stack(100, 2))])),
        M::StallOpen { seq: 0 },
        stall_opened(0),
    );
    let (mut front, mut clock, recording) = start_with_source(script, &subbar_source());
    task(&mut front, &mut clock, "btn_05");
    assert!(shown(&front, "task_bar_sub"));
    frames(&mut front, &mut clock, 60);
    ui_click(&mut front, &mut clock, "task_bar_sub", "btn_merchant");
    frames(&mut front, &mut clock, 60);
    assert_eq!(sent(&recording), [M::StallOpen { seq: 0 }]);
    assert!(shown(&front, SETUP));
    assert!(!shown(&front, "task_bar_sub"));
    let entry = control(&front, SETUP, "edit_title");
    assert_eq!(window_tree(&front, SETUP).focused_entry(), Some(entry));
}

/// `source(false)` with `stall_setup` and `stall_buy` registered `hides_others` and `hide_on_move`, as MAP-781
/// registers them (T-MCH-03, Q-2473), and the target bar `never_focus` and `keep_on_hide_all`, as a converted
/// package's HUD windows are, so targeting the seller hides no window.
fn hiding_stalls_source() -> MemorySource {
    let mut source = source(false);
    let registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    let mut entries: toml::Table = registry.parse().unwrap();
    for (name, styles) in [
        (SETUP, ["hides_others", "hide_on_move"]),
        (BUY, ["hides_others", "hide_on_move"]),
        ("target_bar", ["never_focus", "keep_on_hide_all"]),
    ] {
        let entry = entries.get_mut(name).unwrap().as_table_mut().unwrap();
        entry.insert("styles".into(), styles.to_vec().into());
    }
    source.insert(layout::registry::ASSET_ID, toml::to_string(&entries).unwrap());
    source
}

/// UIS-023 (Q-2473): `dialog` is shown in front of `owner` with focus, and `owner`, registered `hides_others`, is
/// still shown under it.
fn child_over(front: &FrontRuntime, dialog: &str, owner: &str) {
    let windows = &front.ui.windows;
    let [dialog_id, owner_id] = [dialog, owner].map(|name| windows.named_window(name).unwrap());
    assert!(
        windows
            .window(owner_id)
            .unwrap()
            .has_style(layout::WindowStyle::HidesOthers)
    );
    let order: Vec<_> = windows.visible().map(|(_, window)| window.name()).collect();
    let at = |name| order.iter().position(|shown| *shown == name);
    assert!(
        at(owner).is_some(),
        "{owner} stays shown under {dialog}: {order:?}"
    );
    assert!(
        at(dialog).is_some() && at(dialog) < at(owner),
        "{dialog} over {owner}: {order:?}"
    );
    assert_eq!(
        windows.focused(),
        Some(dialog_id),
        "{dialog} has focus: {order:?}"
    );
}

// T-MCH-03 as Q-2473 has it (MCH-020 to MCH-024, UIS-023): with `stall_setup` registered `hides_others` (and
// `hide_on_move`), putting up a stack goes through the count, the price and the confirmation, each a child dialog of
// the setup window: in front of it with focus while it stays open, so the stall is never closed; the item goes up
// and the stall starts.
#[test]
fn t_mch_03_q2473_hiding_setup_window_stays_under_its_dialogs_and_the_stall_starts() {
    let listed = StallOwnPlace {
        place: 0,
        at: at(BAG, 0),
        serial: 100,
        count: 2,
        price: 99,
    };
    let add = M::StallAdd {
        seq: 1,
        place: 0,
        at: listed.at,
        serial: 100,
        count: 2,
        price: 99,
    };
    let start_stall = M::StallStart {
        seq: 2,
        title: "Fresh wares".into(),
    };
    let mut script = WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![(at(BAG, 0), stack(100, 2))]));
    script = on(script, M::StallOpen { seq: 0 }, stall_opened(0));
    script = on(
        script,
        add.clone(),
        vec![
            own_places(StallState::SettingUp, vec![listed.clone()]),
            ack(1, ItemCode::Ok),
        ],
    );
    script = on(
        script,
        start_stall.clone(),
        vec![
            own_places(StallState::Open, vec![listed]),
            sign(OWN, true, 0),
            ack(2, ItemCode::Ok),
        ],
    );
    let (mut front, mut clock, recording) = start_with_source(script, &hiding_stalls_source());
    command(&mut front, &mut clock, "stall");
    assert!(shown(&front, SETUP));
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    child_over(&front, "stall_count", SETUP);
    enter(&mut front, &mut clock, "stall_count", "edit_count", "2");
    assert!(!shown(&front, "stall_count"));
    child_over(&front, "stall_price", SETUP);
    enter(&mut front, &mut clock, "stall_price", "edit_price", "99");
    assert!(!shown(&front, "stall_price"));
    child_over(&front, "stall_confirm", SETUP);
    assert_eq!(
        value(&front, "stall_confirm", "text_message"),
        "List 2 Fixture wares at 99 for 198?"
    );
    ui_click(&mut front, &mut clock, "stall_confirm", "btn_ok");
    assert!(!shown(&front, "stall_confirm"));
    assert!(shown(&front, SETUP));
    assert_eq!(value(&front, SETUP, "sc0"), "2");
    enter(&mut front, &mut clock, SETUP, "edit_title", "Fresh wares");
    ui_click(&mut front, &mut clock, SETUP, "finish");
    frames(&mut front, &mut clock, 10);
    assert!(!shown(&front, SETUP));
    assert_eq!(sent(&recording), [M::StallOpen { seq: 0 }, add, start_stall]);
}

// T-MCH-03 (Q-2473), MCH-022, MCH-024, UIS-023: a `hides_others` setup window hidden while its price dialog shows
// hides the dialog with it; the dialog answers nothing (no `StallAdd`), and only the setup window's own close goes
// out.
#[test]
fn t_mch_03_q2473_hiding_the_setup_window_hides_its_dialog_and_adds_nothing() {
    let mut script = WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![(at(BAG, 0), stack(100, 2))]));
    script = on(script, M::StallOpen { seq: 0 }, stall_opened(0));
    let (mut front, mut clock, recording) = start_with_source(script, &hiding_stalls_source());
    command(&mut front, &mut clock, "stall");
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    enter(&mut front, &mut clock, "stall_count", "edit_count", "1");
    child_over(&front, "stall_price", SETUP);
    let setup = front.ui.windows.named_window(SETUP).unwrap();
    front.ui.windows.hide(setup);
    frames(&mut front, &mut clock, 4);
    assert!(!shown(&front, "stall_price"));
    assert!(!shown(&front, SETUP));
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 4);
    assert_eq!(sent(&recording), [M::StallOpen { seq: 0 }, M::StallClose]);
}

// T-MCH-03 and T-MCH-06 as Q-2473 has them (MCH-041, MCH-042, UIS-023): with `stall_buy` registered `hides_others`,
// buying part of a stack goes through the count and the confirmation, child dialogs of the buying window, which stays
// open under them; the purchase goes out and nothing leaves the stall. Hiding the buying window while its count
// dialog shows hides the dialog too: no purchase, one `StallLeave`.
#[test]
fn t_mch_06_q2473_hiding_buy_window_stays_under_its_dialogs_for_part_of_a_stack() {
    let buy = M::StallBuy {
        seq: 2,
        owner: OTHER,
        place: 0,
        serial: 100,
        count: 2,
        price: 20,
        to: Some(at(BAG, 2)),
    };
    let mut script = WorldScript::new(OWN)
        .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
        .at(1, sign(OTHER, true, 0))
        .at(1, snapshot(55, 0, 100, vec![(at(BAG, 2), stack(100, 3))]));
    script = on(
        script,
        M::StallBrowse { seq: 0, owner: OTHER },
        vec![ack(0, ItemCode::TooFar)],
    );
    script = on(
        script,
        M::StallBrowse { seq: 1, owner: OTHER },
        vec![contents(20), ack(1, ItemCode::Ok)],
    );
    script = on(script, buy.clone(), vec![ack(2, ItemCode::Ok)]);
    let (mut front, mut clock, recording) = start_with_source(script, &hiding_stalls_source());
    browse(&mut front, &mut clock);
    answer(&mut front, &mut clock, BoxAnswer::Ok);
    browse(&mut front, &mut clock);
    assert!(shown(&front, BUY));
    drag(&mut front, &mut clock, BUY, "stall0", "bag0");
    child_over(&front, "stall_count", BUY);
    enter(&mut front, &mut clock, "stall_count", "edit_count", "2");
    child_over(&front, "stall_confirm", BUY);
    assert_eq!(
        value(&front, "stall_confirm", "text_message"),
        "Buy 2 Fixture wares at 20 for 40?"
    );
    ui_click(&mut front, &mut clock, "stall_confirm", "btn_ok");
    assert!(shown(&front, BUY));
    assert_eq!(notices(&front, "Bought 2 Fixture wares for 40"), 1);
    let browses = [
        M::StallBrowse { seq: 0, owner: OTHER },
        M::StallBrowse { seq: 1, owner: OTHER },
    ];
    assert_eq!(
        sent(&recording),
        [browses[0].clone(), browses[1].clone(), buy.clone()]
    );

    drag(&mut front, &mut clock, BUY, "stall0", "bag0");
    child_over(&front, "stall_count", BUY);
    let window = front.ui.windows.named_window(BUY).unwrap();
    front.ui.windows.hide(window);
    frames(&mut front, &mut clock, 4);
    assert!(!shown(&front, "stall_count"));
    assert!(!shown(&front, BUY));
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 4);
    let [first, second] = browses;
    assert_eq!(sent(&recording), [first, second, buy, M::StallLeave]);
}

// T-UIS-07 (UIS-023, Q-2484), MCH-022, MCH-043: each of the stall's dialogs over the `hides_others` setup window
// is its attached popup: clicks on the setup window leave the dialog in front with focus, typed text goes into its
// entry and no key binding runs, its Cancel closes it and puts nothing up, and the setup window's own close works
// afterwards.
#[test]
fn t_uis_07_q2484_the_stall_dialogs_take_the_setup_windows_clicks_and_keys() {
    for stage in ["stall_count", "stall_price", "stall_confirm"] {
        let mut script =
            WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![(at(BAG, 0), stack(100, 2))]));
        script = on(script, M::StallOpen { seq: 0 }, stall_opened(0));
        let (mut front, mut clock, recording) = start_with_source(script, &hiding_stalls_source());
        command(&mut front, &mut clock, "stall");
        drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
        if stage != "stall_count" {
            enter(&mut front, &mut clock, "stall_count", "edit_count", "2");
        }
        if stage == "stall_confirm" {
            enter(&mut front, &mut clock, "stall_price", "edit_price", "99");
        }
        assert!(shown(&front, stage), "{stage}");
        let entry = match stage {
            "stall_count" => Some((control(&front, stage, "edit_count"), "7")),
            "stall_price" => Some((control(&front, stage, "edit_price"), "3")),
            _ => None,
        };
        let child = crate::child_dialogs::ChildDialog {
            dialog: stage,
            owner: SETUP,
            entry,
            cancel: control(&front, stage, "btn_cancel"),
            close: Some(control(&front, SETUP, "btn_cancel")),
        };
        crate::child_dialogs::check(&mut front, &mut clock, &child);
        frames(&mut front, &mut clock, 4);
        assert_eq!(
            sent(&recording),
            [M::StallOpen { seq: 0 }, M::StallClose],
            "{stage}"
        );
    }
}

// T-UIS-07 (UIS-023, Q-2484), MCH-041, MCH-042: the count and the confirmation over the `hides_others` buying
// window are its attached popups, as over the setup window; Cancel buys nothing and the buying window's close works
// afterwards.
#[test]
fn t_uis_07_q2484_the_buying_dialogs_take_the_buying_windows_clicks_and_keys() {
    for stage in ["stall_count", "stall_confirm"] {
        let mut script = WorldScript::new(OWN)
            .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
            .at(1, sign(OTHER, true, 0))
            .at(1, snapshot(55, 0, 100, vec![(at(BAG, 2), stack(100, 3))]));
        script = on(
            script,
            M::StallBrowse { seq: 0, owner: OTHER },
            vec![ack(0, ItemCode::TooFar)],
        );
        script = on(
            script,
            M::StallBrowse { seq: 1, owner: OTHER },
            vec![contents(20), ack(1, ItemCode::Ok)],
        );
        let (mut front, mut clock, recording) = start_with_source(script, &hiding_stalls_source());
        browse(&mut front, &mut clock);
        answer(&mut front, &mut clock, BoxAnswer::Ok);
        browse(&mut front, &mut clock);
        assert!(shown(&front, BUY));
        drag(&mut front, &mut clock, BUY, "stall0", "bag0");
        if stage == "stall_confirm" {
            enter(&mut front, &mut clock, "stall_count", "edit_count", "2");
        }
        assert!(shown(&front, stage), "{stage}");
        let entry = (stage == "stall_count").then(|| (control(&front, stage, "edit_count"), "7"));
        let child = crate::child_dialogs::ChildDialog {
            dialog: stage,
            owner: BUY,
            entry,
            cancel: control(&front, stage, "btn_cancel"),
            close: Some(control(&front, BUY, "btn_close")),
        };
        crate::child_dialogs::check(&mut front, &mut clock, &child);
        frames(&mut front, &mut clock, 4);
        assert!(
            !sent(&recording)
                .iter()
                .any(|message| matches!(message, M::StallBuy { .. })),
            "{stage}: {:?}",
            sent(&recording)
        );
    }
}

/// Ground 1.5 m above the height `EnterWorld` sends, so the placement grounds the player there (INP-097).
#[derive(Debug)]
struct RaisedWorld;

impl cs_world::movement::MovementWorld for RaisedWorld {
    fn inside(&self, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn terrain_height(&self, _: cs_world::movement::Vec2) -> Option<f32> {
        Some(1.5)
    }
    fn terrain_allows(&self, _: cs_world::movement::Vec2, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn surface(&self, _: cs_world::movement::Vec2, _: f32) -> Option<cs_world::collision::Hit> {
        None
    }
    fn probe(
        &self,
        _: cs_world::movement::Vec3,
        _: cs_world::movement::Vec3,
        _: f32,
        _: Option<f32>,
    ) -> Option<cs_world::collision::Hit> {
        None
    }
}

fn step_raised(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    clock.run(front);
    let _ = front.step_world(
        &RaisedWorld,
        cs_platform::window::PixelSize {
            width: 800,
            height: 600,
        },
    );
}

// MCH-020, INP-095, INP-097 (MCS-005): a player standing where the server placed it opens a stall with no movement
// report. The placement's grounded height is never reported, so a second stop report would carry it and the server
// would take it as a move away from the stall's anchor and close the stall. The button is held 0.2 s, as a player
// presses it; the accepted stall stays open and nothing more is sent.
#[test]
fn t_mch_02_standing_player_opens_a_stall_without_a_movement_report() {
    let script = on(
        WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![(at(BAG, 0), stack(100, 2))])),
        M::StallOpen { seq: 0 },
        stall_opened(0),
    );
    let (mut front, mut clock, recording) = start_with_source(script, &subbar_source());
    for _ in 0..10 {
        step_raised(&mut front, &mut clock);
    }
    assert_eq!(front.world_player().unwrap().position, [0.0, 1.5, 0.0]);
    task(&mut front, &mut clock, "btn_05");
    step_raised(&mut front, &mut clock);
    assert!(shown(&front, "task_bar_sub"));
    let before = recording.requests().len();
    let position = point(&front, "task_bar_sub", "btn_merchant");
    front.queue_input(InputEvent::CursorMoved(position));
    step_raised(&mut front, &mut clock);
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        position,
    );
    for _ in 0..3 {
        step_raised(&mut front, &mut clock);
    }
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        position,
    );
    for _ in 0..20 {
        step_raised(&mut front, &mut clock);
    }
    let after: Vec<_> = recording
        .requests()
        .iter()
        .skip(before)
        .map(|row| format!("{:?}", row.request))
        .collect();
    assert_eq!(
        after,
        [format!("{:?}", WorldRequest::M13(M::StallOpen { seq: 0 }))]
    );
    assert!(shown(&front, SETUP));
    assert_eq!(front.world_player().unwrap().position, [0.0, 1.5, 0.0]);
}

#[path = "extras.rs"]
mod extras;

// UIS-030 (Q-2502), through a real window: in a stall's price check, pressing `btn_ok`, dragging off and releasing
// elsewhere lists nothing; nor does coming back still held and releasing at once. Held inside past the repeat delay
// after coming back, the button is pressed again and a release there lists the item.
#[test]
fn uis_030_q2502_a_price_check_confirm_released_elsewhere_lists_nothing() {
    let listed = StallOwnPlace {
        place: 0,
        at: at(BAG, 0),
        serial: 100,
        count: 2,
        price: 99,
    };
    let mut script = WorldScript::new(OWN).at(1, snapshot(100, 0, 100, vec![(at(BAG, 0), stack(100, 2))]));
    script = on(script, M::StallOpen { seq: 0 }, stall_opened(0));
    script = on(
        script,
        M::StallAdd {
            seq: 1,
            place: 0,
            at: listed.at,
            serial: 100,
            count: 2,
            price: 99,
        },
        vec![
            own_places(StallState::SettingUp, vec![listed]),
            ack(1, ItemCode::Ok),
        ],
    );
    let (mut front, mut clock, recording) = start(script);
    command(&mut front, &mut clock, "stall");
    assert!(shown(&front, SETUP));
    drag(&mut front, &mut clock, SETUP, "bag0", "stall0");
    enter(&mut front, &mut clock, "stall_count", "edit_count", "2");
    enter(&mut front, &mut clock, "stall_price", "edit_price", "99");
    assert_eq!(
        value(&front, "stall_confirm", "text_message"),
        "List 2 Fixture wares at 99 for 198?"
    );
    let added = |recording: &Recording| {
        sent(recording)
            .iter()
            .filter(|message| matches!(message, M::StallAdd { .. }))
            .count()
    };
    let ok = point(&front, "stall_confirm", "btn_ok");
    let away = CursorPosition { x: 700.0, y: 500.0 };
    let move_to = |front: &mut FrontRuntime, clock: &mut FrameLoop, at: CursorPosition| {
        front.queue_input(InputEvent::CursorMoved(at));
        clock.run(front);
    };
    let left = |front: &mut FrontRuntime, clock: &mut FrameLoop, state: ButtonState, at: CursorPosition| {
        mouse(front, clock, MouseButton::Left, state, at);
    };

    // Pressed, dragged off and released elsewhere.
    move_to(&mut front, &mut clock, ok);
    left(&mut front, &mut clock, ButtonState::Pressed, ok);
    move_to(&mut front, &mut clock, away);
    left(&mut front, &mut clock, ButtonState::Released, away);
    frames(&mut front, &mut clock, 3);
    assert_eq!(added(&recording), 0, "released elsewhere");
    assert!(shown(&front, "stall_confirm"));

    // Pressed, dragged off, back and released at once.
    move_to(&mut front, &mut clock, ok);
    left(&mut front, &mut clock, ButtonState::Pressed, ok);
    move_to(&mut front, &mut clock, away);
    move_to(&mut front, &mut clock, ok);
    left(&mut front, &mut clock, ButtonState::Released, ok);
    frames(&mut front, &mut clock, 3);
    assert_eq!(added(&recording), 0, "back and released at once");
    assert!(shown(&front, "stall_confirm"));

    // Pressed, dragged off, back and held there past the repeat delay: the release inside lists it.
    left(&mut front, &mut clock, ButtonState::Pressed, ok);
    move_to(&mut front, &mut clock, away);
    move_to(&mut front, &mut clock, ok);
    frames(&mut front, &mut clock, 20);
    left(&mut front, &mut clock, ButtonState::Released, ok);
    frames(&mut front, &mut clock, 3);
    assert_eq!(added(&recording), 1, "held back inside past the delay");
    assert!(!shown(&front, "stall_confirm"));
}

/// A stall setup script with two priced stacks, then one of them taken off (signal 8) and a money change (signal 9).
fn setup_totals_script() -> WorldScript {
    let first = StallOwnPlace {
        place: 0,
        at: at(BAG, 0),
        serial: 100,
        count: 2,
        price: 50,
    };
    let second = StallOwnPlace {
        place: 1,
        at: at(BAG, 1),
        serial: 200,
        count: 3,
        price: 1_000,
    };
    let mut script = WorldScript::new(OWN).at(
        1,
        snapshot(
            1_234_567,
            0,
            100,
            vec![(first.at, stack(100, 2)), (second.at, stack(200, 3))],
        ),
    );
    script = on(script, M::StallOpen { seq: 0 }, stall_opened(0));
    script = on(
        script,
        ClientMessage::Emote { action: 7 },
        vec![own_places(StallState::SettingUp, vec![first, second.clone()])],
    );
    script = on(
        script,
        ClientMessage::Emote { action: 8 },
        vec![own_places(StallState::SettingUp, vec![second])],
    );
    on(
        script,
        ClientMessage::Emote { action: 9 },
        vec![ServerMessage::InventoryUpdate {
            reason: InventoryReason::Script,
            changes: vec![],
            money: Some(2_000_000),
            weight: None,
            areas: None,
            notice: None,
        }],
    )
}

// MCH-001 (Q-2472): the setup window's optional `text_total` is the sum of price × count over the filled places and
// `text_money` the player's money, both grouped, written on opening and after each change of a place or the money.
#[test]
fn q2472_mch_001_stall_setup_total_and_money_follow_places_and_money() {
    let (mut front, mut clock, _) = start_with_source(setup_totals_script(), &source_with(false, true));
    task(&mut front, &mut clock, "btn_00");
    assert!(shown(&front, SETUP));
    assert_eq!(value(&front, SETUP, "text_total"), "0");
    assert_eq!(value(&front, SETUP, "text_money"), "1,234,567");
    send_signal(&mut front, &mut clock, 7);
    // 2 × 50 + 3 × 1,000.
    assert_eq!(value(&front, SETUP, "text_total"), "3,100");
    send_signal(&mut front, &mut clock, 8);
    assert_eq!(value(&front, SETUP, "text_total"), "3,000");
    assert_eq!(value(&front, SETUP, "text_money"), "1,234,567");
    send_signal(&mut front, &mut clock, 9);
    assert_eq!(value(&front, SETUP, "text_money"), "2,000,000");
    assert_eq!(value(&front, SETUP, "text_total"), "3,000");
}

// MCH-001 (Q-2472): a setup layout without the two texts sets up as before, and nothing shows the total or money.
#[test]
fn q2472_mch_001_stall_setup_without_total_texts_is_unchanged() {
    let (mut front, mut clock, recording) = start_with_source(setup_totals_script(), &source(false));
    let reported: Vec<_> = front
        .hud()
        .unwrap()
        .missing_bindings()
        .filter(|&(layout, _)| layout == "ui/merchant/stall_setup.cslayout")
        .map(|(_, control)| control.to_owned())
        .collect();
    for id in ["text_total", "text_money"] {
        assert!(
            !reported.iter().any(|control| control == id),
            "{id} reported: {reported:?}"
        );
    }
    task(&mut front, &mut clock, "btn_00");
    assert!(shown(&front, SETUP));
    send_signal(&mut front, &mut clock, 7);
    send_signal(&mut front, &mut clock, 9);
    assert!(shown(&front, SETUP));
    let tree = window_tree(&front, SETUP);
    for id in ["text_total", "text_money"] {
        assert!(tree.find([id]).is_none(), "the fixture has {id}");
    }
    let texts: Vec<_> = tree
        .visible_nodes()
        .filter_map(|(_, node)| node.text.clone())
        .collect();
    for written in ["3,100", "2,000,000", "1,234,567"] {
        assert!(
            !texts.iter().any(|text| text == written),
            "{written} in {texts:?}"
        );
    }
    assert_eq!(sent(&recording), vec![M::StallOpen { seq: 0 }]);
}
