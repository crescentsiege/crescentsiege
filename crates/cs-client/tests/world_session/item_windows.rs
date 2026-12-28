#[path = "item_windows/death.rs"]
mod death;
#[path = "item_windows/equip_checks.rs"]
mod equip_checks;
#[path = "item_windows/merchants.rs"]
pub(super) mod merchants;
#[path = "item_windows/npc_windows.rs"]
mod npc_windows;
#[path = "item_windows/service_hotkey.rs"]
mod service_hotkey;
#[path = "item_windows/skill_hotbar.rs"]
mod skill_hotbar;

use super::*;
use cs_client::items::core::Source;
use cs_client::session::messages::{
    AreaSize, InventoryReason, ItemCode, ItemInst, ItemSlot, NpcWindow, Pos, SlotChange,
};
use cs_formats::{layout, table::RowInput};
use cs_platform::input::{ButtonState, CursorPosition, InputEvent, KeyCode, MouseButton};
use cs_ui::draw::{UiDrawList, UiTexture};

const BAG: u8 = 1;
const WORN: u8 = 0;
const ICON: &str = "icons/fixture.ktx2";
const NO_ICON: &str = "icons/unknown.ktx2";

fn at(area: u8, index: u16) -> Pos {
    Pos { area, index }
}

fn stack(item: u32, count: u32) -> ItemInst {
    ItemInst {
        serial: u64::from(item),
        item,
        count,
        durability: 0,
        state: 0,
        expires: None,
        props: vec![],
    }
}

fn snapshot(money: u64, weight: u32, capacity: u32, slots: Vec<(Pos, ItemInst)>) -> ServerMessage {
    ServerMessage::Inventory {
        money,
        weight,
        capacity,
        areas: vec![
            AreaSize { area: WORN, size: 2 },
            AreaSize { area: BAG, size: 4 },
            AreaSize { area: 3, size: 2 },
            AreaSize { area: 4, size: 0 },
        ],
        slots: slots
            .into_iter()
            .map(|(pos, inst)| ItemSlot { pos, inst })
            .collect(),
    }
}

fn node(path: &str, id: &str, rect: &str, kinds: &str) -> String {
    format!("[[{path}]]\nid='{id}'\nrect={rect}\n{kinds}\n")
}

fn layout_source(size: &str, children: &str) -> layout::Layout {
    layout::read(
        format!("format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect={size}\n{children}")
            .as_bytes(),
    )
    .unwrap()
}

fn fixture_layouts(content: &mut FrontContent) {
    let text = "kind='text'\nfont={role='default',size=12}";
    let root = "root.children";
    let mut inventory = String::new();
    for (id, rect, kind) in [
        ("bag0", "[15,35,38,54]", "kind='area'\narea_kind='items_bag'"),
        ("bag1", "[45,35,72,58]", "kind='area'\narea_kind='items_bag'"),
        ("bag2", "[75,35,95,55]", "kind='area'\narea_kind='items_bag'"),
        ("bag3", "[105,35,125,55]", "kind='area'\narea_kind='items_bag'"),
        ("worn0", "[15,65,35,85]", "kind='area'\narea_kind='items_worn'"),
        ("worn1", "[45,65,65,85]", "kind='area'\narea_kind='items_worn'"),
        ("area_char", "[75,65,125,115]", "kind='area'\narea_kind='preview'"),
        ("text_gold", "[10,105,70,120]", text),
        ("text_weight", "[10,120,150,135]", text),
        ("btn_close", "[145,5,165,25]", "kind='button'"),
        ("btn_open_cos", "[115,5,135,25]", "kind='button'"),
        ("btn_close_cos", "[115,5,135,25]", "kind='button'"),
        ("base_cos", "[166,20,230,95]", "kind='window'"),
    ] {
        inventory += &node(root, id, rect, kind);
    }
    for (id, rect, kind) in [
        (
            "extra0",
            "[172,38,192,58]",
            "kind='area'\narea_kind='items_extra'",
        ),
        ("btn_bag_a", "[168,20,188,36]", "kind='button'"),
        ("btn_bag_b", "[196,20,216,36]", "kind='button'"),
        ("img_hide", "[168,38,230,95]", "kind='static'"),
    ] {
        inventory += &node("root.children.children", id, rect, kind);
    }
    for (id, rect, kind) in [
        (
            "bag_frame",
            "[15,35,38,54]",
            "kind='image'\ntexture='tex/fixture-bag-frame.ktx2'\nuv=[0,0,1,1]",
        ),
        ("count20", "[15,35,35,55]", text),
        ("count21", "[45,35,65,55]", text),
        ("count22", "[75,35,95,55]", text),
        ("area_samma", "[132,65,170,105]", "kind='area'\narea_kind='trash'"),
    ] {
        inventory += &node(root, id, rect, kind);
    }
    for (id, rect, kind) in [
        ("string_Destroy", "[130,75,170,89]", text),
        ("btn_Destroy_ok", "[130,90,145,105]", "kind='button'"),
        ("btn_Destroy_cancel", "[150,90,170,105]", "kind='button'"),
    ] {
        inventory += &node("root.children.children", id, rect, kind);
    }
    content.layouts.insert(
        "ui/item-test.cslayout".into(),
        layout_source("[0,0,175,140]", &inventory),
    );
    let mut dialog = String::new();
    for (id, rect, kind) in [
        (
            "edit_trade",
            "[5,5,95,25]",
            "kind='entry'\nfont={role='default',size=12}",
        ),
        ("String_PersonTradeEdit_Msg", "[5,25,100,43]", text),
        ("btn_ok", "[5,45,45,63]", "kind='button'"),
        ("btn_cancel", "[55,45,95,63]", "kind='button'"),
    ] {
        dialog += &node(root, id, rect, kind);
    }
    content.layouts.insert(
        "ui/count-test.cslayout".into(),
        layout_source("[0,0,100,65]", &dialog),
    );
    let overlap = node(
        root,
        "loot0",
        "[0,0,32,32]",
        "kind='area'\narea_kind='items_loot'",
    );
    content.layouts.insert(
        "ui/loot-test.cslayout".into(),
        layout_source("[0,0,36,34]", &overlap),
    );
}

fn fixture_tables(content: &mut FrontContent) {
    let engine = engine_tables().unwrap();
    let mut builder = cs_formats::table::TableBuilder::new(engine.get("items").unwrap());
    for (id, slots, blocks, max, flags) in [
        (100_u32, vec![], vec![], 50_u32, vec![]),
        (200, vec![0_u32, 1], vec![], 1, vec![]),
        (300, vec![0_u32], vec![1_u32], 1, vec![]),
        (400, vec![], vec![], 1, vec!["no_destroy", "no_drop"]),
    ] {
        let mut row = RowInput::new(())
            .with("id", id)
            .with("name", "items.fixture")
            .with("category", "other")
            .with("slots", slots)
            .with("blocks", blocks)
            .with("stack_max", max)
            .with("durability_max", 10_u32)
            .with("price", 80_u32)
            .with("flags", flags);
        if id != 400 {
            row = row.with("icon", ICON);
        }
        assert!(builder.push_row(row));
    }
    content.tables.insert(
        "items".into(),
        cs_formats::table::Table::from_bytes(builder.finish(&cs_formats::table::NoResolver).unwrap().bytes())
            .unwrap(),
    );
    content.tables.insert(
        "statuses".into(),
        fixture_entity_table(
            "column=[{name='id',type='u32',key=true},{name='states',type='flags',values=['disarmed']}]",
            vec![
                RowInput::new(())
                    .with("id", 7_u32)
                    .with("states", vec!["disarmed"]),
            ],
        ),
    );
    content.tables.insert(
        "item_states".into(),
        fixture_entity_table(
            "[[column]]\nname='id'\ntype='u32'\nkey=true\n[[column]]\nname='tint'\ntype='u32'",
            vec![RowInput::new(()).with("id", 1_u32).with("tint", 0x80445566_u32)],
        ),
    );
}

fn companion_table(source: &mut cs_profile::MemorySource, name: &str, rows: &str) {
    use cs_formats::table::{NoResolver, SourceOptions, compile_with_schema};

    let tables = engine_tables().unwrap();
    let compiled = compile_with_schema(
        tables.get(name).unwrap(),
        &format!("tables/{name}.toml"),
        rows.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap();
    source.insert(cs_profile::compiled_table_id(name), compiled.bytes);
}

fn start(script: WorldScript, allow_drop: bool) -> (FrontRuntime, FrameLoop, Recording) {
    start_with(script, allow_drop, "", "0.05")
}

fn start_with(
    script: WorldScript,
    allow_drop: bool,
    settings: &str,
    frame: &str,
) -> (FrontRuntime, FrameLoop, Recording) {
    start_shaped(script, allow_drop, settings, frame, |_| {})
}

/// [`start_with`], then `shape` edits the content (a window's layout, say) before the session starts.
fn start_shaped(
    script: WorldScript,
    allow_drop: bool,
    settings: &str,
    frame: &str,
    shape: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    use cs_profile::{Entry, ProfileSource, ValueType};
    let overrides: toml::Table = settings.parse().unwrap();
    let with_service_hotkeys = overrides.contains_key("hotkeys")
        || overrides.get("iwn").and_then(|iwn| iwn.get("services")).is_some();
    let mut source = fixture::source(false, false).unwrap();
    source.insert(NO_ICON, Vec::new());
    source.insert(
        cs_profile::engine::controls::BINDINGS_FILE,
        "[[bind]]\naction='window:inventory'\nkeys=['KeyI']\n[[bind]]\naction='turn_left'\nkeys=['KeyA']\n[[bind]]\naction='hotkey:1'\nkeys=['Digit1']\n[[bind]]\naction='move_forward'\nkeys=['KeyW']",
    );
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    registry += "[inventory]\nlayout='ui/item-test.cslayout'\nplace='centre'\n[loot]\nlayout='ui/loot-test.cslayout'\n[count_dialog]\nlayout='ui/count-test.cslayout'\n";
    companion_table(
        &mut source,
        "inventory_areas",
        r#"
[[row]]
id = 0
key = "worn"
kind = "worn"

[[row]]
id = 1
key = "bag"
kind = "bag"
size = 32

[[row]]
id = 2
key = "storage"
kind = "storage"
size = 96
pages = 4
weight = false

[[row]]
id = 3
key = "extra_a"
kind = "extra"

[[row]]
id = 4
key = "extra_b"
kind = "extra"
"#,
    );
    npc_windows::register(&mut source, &mut registry);
    if with_service_hotkeys {
        service_hotkey::register(&mut source, &mut registry);
    }
    source.insert(layout::registry::ASSET_ID, registry);
    source.insert(
        cs_profile::MANIFEST_ID,
        "name='item-tests'\nversion='1.0.0'\nprofile_api='3.0'",
    );
    source.insert(
        "strings/en/items.toml",
        r#"
"items.cannot_equip" = "Cannot equip"
"items.cannot_destroy" = "Cannot destroy"
"items.destroy_confirm" = "Destroy this item?"
"items.drop_confirm" = "Drop {count} {item}?"
"items.count.quantity" = "Quantity"
"items.count.amount" = "Amount"
"items.shop.page" = "Page {page} of {pages}"
"items.shop.bought" = "Bought {count} {item} for {price}"
"items.shop.sold" = "Sold {count} {item} for {price}"
"items.shop.sell_confirm" = "Sell {item}?"
"items.shop.too_many" = "Count exceeds stack capacity"
"items.shop.mode_buy" = "Buying"
"items.shop.mode_sell" = "Selling"
"items.shop.no_sell_mode" = "Points shops do not buy"
"items.shop.total_buy" = "Total cost"
"items.shop.total_sell" = "Total income"
"items.shop.basket_buy" = "Drop goods to buy"
"items.shop.basket_sell" = "Drop items to sell"
"items.shop.commit_buy" = "Buy everything?"
"items.shop.commit_sell" = "Sell everything?"
"items.code.too_heavy" = "Too heavy"
"items.code.not_enough_money" = "Insufficient balance"
"items.loot.self" = "Picked up {item}"
"items.code.price_changed" = "Quote replaced"
"items.code.too_far" = "Out of range"
"items.repair.no_money" = "Cannot afford repair"
"items.loot.notice" = "{taker} found {count} {item} for {receiver}"
"items.loot.notice_money" = "{taker} found {count} coins for {receiver}"
"items.test.menu" = "Choose a service"
"items.test.choice" = "Browse wares"
"items.code.failed" = "Move refused"
"items.code.dead" = "Dead"
"items.fixture" = "fixture items"
"items.low_level" = "Level too low"
"items.disarmed" = "Cannot equip while disarmed"
"items.second_check" = "Second check"
"items.worn_out" = "{item} wore out"
"items.service.idle" = "Choose materials"
"items.service.staged" = "Materials ready"
"items.service.rolling" = "Rolling"
"items.service.success" = "Service complete"
"items.service.seal_confirm" = "Seal the staged item?"
"#,
    );
    source.insert(
        "ui/item-test.cslayout",
        layout::write(&layout_source("[0,0,175,140]", "")).unwrap(),
    );
    source.insert(
        "ui/count-test.cslayout",
        layout::write(&layout_source("[0,0,100,65]", "")).unwrap(),
    );
    source.insert(
        "ui/loot-test.cslayout",
        layout::write(&layout_source("[0,0,36,34]", "")).unwrap(),
    );
    let item_settings = r#"
[iwn]
reply_timeout = 1
weight_divisor = 10
weight_decimals = 1
icon_uv = [0.25, 0, 0.75, 1]
icon_missing = 'icons/unknown.ktx2'
area_kinds = [
    {kind='items_bag',role='inv',area='bag',count_offset=20},
    {kind='items_worn',role='inv',area='worn'},
    {kind='items_extra',role='inv',area='extra_a'},
    {kind='items_loot',role='loot'},
    {kind='items_shop',role='shop'},
    {kind='items_storage',role='storage'},
    {kind='fixture_copy',role='copy',area='bag',count_offset=10,window='familiar_service'}
]
equip_checks = [
    {fail_when='player.mark.disarmed',text='items.disarmed'},
    {fail_when='player.level < 10 & number = 300',text='items.low_level',colour=0xff112233},
    {fail_when='number in [300,400] & slot = 0',text='items.second_check'}
]
[iwn.shop]
sell_confirm = 'number = 100'
notice_colour = 0xff224466
[iwn.loot]
notice_colour = 0xff335577
[iwn.inventory]
bag_buttons = [{control='btn_bag_a',area='extra_a'},{control='btn_bag_b',area='extra_b'}]
"#;
    let mut item_settings: toml::Table = item_settings.parse().unwrap();
    fn merge(base: &mut toml::Table, overrides: toml::Table) {
        for (key, value) in overrides {
            if let (Some(toml::Value::Table(base)), toml::Value::Table(overrides)) =
                (base.get_mut(&key), &value)
            {
                merge(base, overrides.clone());
            } else {
                base.insert(key, value);
            }
        }
    }
    merge(&mut item_settings, overrides);
    source.insert("profile/ui/items.toml", toml::to_string(&item_settings).unwrap());
    movement_session_at_step(script, &source, frame, |content| {
        fixture_tables(content);
        fixture_layouts(content);
        npc_windows::configure(content);
        if with_service_hotkeys {
            service_hotkey::configure(content);
        }
        // After the service fixture, so that `shape` can add to its layouts too (IWN-089A).
        shape(content);
        if allow_drop {
            // Register the pending engine #9 profile key only in this fixture.
            let mut schema = profile_schema().unwrap();
            if schema.entry("ground.player_drop").is_none() {
                schema
                    .register(Entry::switch(
                        "ground.player_drop",
                        ValueType::Bool,
                        false,
                        "Fixture ground dropping.",
                    ))
                    .unwrap();
            }
            let mut source = source.clone();
            source.insert(
                cs_profile::MANIFEST_ID,
                "name='item-tests'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['items']",
            );
            // ISV-150 groups `ground.*` in `profile/items.toml`.
            source.insert("profile/items.toml", "[ground]\nplayer_drop=true");
            content.profile = Profile::load(&source, &schema, &engine_tables().unwrap()).unwrap();
        }
    })
}

fn item_core(front: &FrontRuntime) -> &cs_client::items::core::Core {
    front.hud().unwrap().item_core()
}

fn open(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    key(front, KeyCode::KeyI, true);
    clock.run(front);
    key(front, KeyCode::KeyI, false);
    clock.run(front);
    let id = front.ui.windows.named_window("inventory").unwrap();
    assert!(front.ui.windows.window(id).unwrap().visible());
}

fn control(front: &FrontRuntime, window: &str, id: &str) -> cs_ui::NodeId {
    let tree = window_tree(front, window);
    let node = tree.find([id]).or_else(|| {
        ["base_cos", "area_samma"]
            .into_iter()
            .find_map(|group| tree.find([group, id]))
    });
    assert!(node.is_some(), "{window} is missing {id}");
    node.unwrap()
}

fn window_tree<'a>(front: &'a FrontRuntime, name: &str) -> &'a cs_ui::tree::UiTree {
    let id = front.ui.windows.named_window(name).unwrap();
    &front.ui.windows.window(id).unwrap().tree
}

fn point(front: &FrontRuntime, window: &str, id: &str) -> CursorPosition {
    let [l, t, r, b] = window_tree(front, window)
        .node(control(front, window, id))
        .unwrap()
        .rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

fn mouse(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    button: MouseButton,
    state: ButtonState,
    position: CursorPosition,
) {
    front.queue_input(InputEvent::MouseButton {
        button,
        state,
        position,
        synthetic: false,
    });
    clock.run(front);
}

fn press(front: &mut FrontRuntime, clock: &mut FrameLoop, id: &str) {
    mouse(
        front,
        clock,
        MouseButton::Left,
        ButtonState::Pressed,
        point(front, "inventory", id),
    );
}

fn release(front: &mut FrontRuntime, clock: &mut FrameLoop, id: &str) {
    mouse(
        front,
        clock,
        MouseButton::Left,
        ButtonState::Released,
        point(front, "inventory", id),
    );
    for _ in 0..7 {
        clock.run(front);
    }
}

fn click(front: &mut FrontRuntime, clock: &mut FrameLoop, id: &str) {
    press(front, clock, id);
    release(front, clock, id);
}

fn right(front: &mut FrontRuntime, clock: &mut FrameLoop, id: &str) {
    let position = point(front, "inventory", id);
    mouse(front, clock, MouseButton::Right, ButtonState::Pressed, position);
    mouse(front, clock, MouseButton::Right, ButtonState::Released, position);
    for _ in 0..7 {
        clock.run(front);
    }
}

fn named_key(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    code: KeyCode,
    name: cs_platform::input::NamedKey,
) {
    use cs_platform::input::{KeyEvent, LogicalKey, PhysicalKey};
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical: LogicalKey::Named(name),
            state,
            location: Default::default(),
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
    }
}

fn ignore_window_escape(front: &mut FrontRuntime, name: &str) {
    let ui = &mut front.ui.windows;
    let id = ui.named_window(name).unwrap();
    assert_eq!(ui.focused_target(), Some(id));
    ui.add_layout_style(id, layout::WindowStyle::IgnoresEscape);
}

fn logged(log: &Recording, expected: &ClientMessage) -> usize {
    log.messages()
        .iter()
        .filter(|entry| &entry.message == expected)
        .count()
}

#[test]
fn t_iwn_02_scripted_inventory_draw_lists() {
    let mut pile = stack(100, 50);
    pile.state = 1;
    let late = ServerMessage::InventoryUpdate {
        reason: InventoryReason::Wear,
        changes: vec![SlotChange {
            pos: at(BAG, 0),
            inst: None,
        }],
        money: Some(0),
        weight: Some(cs_client::session::messages::InventoryWeight {
            weight: 0,
            capacity: 1,
        }),
        areas: None,
        notice: None,
    };
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                u64::MAX,
                345,
                999,
                vec![(at(BAG, 0), pile), (at(BAG, 1), stack(400, 1))],
            ),
        )
        .at(60, late);
    let (mut front, mut clock, _) = start(script, false);
    open(&mut front, &mut clock);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let index = |asset| {
        draw.quads
            .iter()
            .position(|quad| quad.texture.asset_id() == Some(asset))
            .unwrap()
    };
    assert!(index("tex/fixture-bag-frame.ktx2") < index(ICON));
    let painting: Vec<_> = draw
        .quads
        .iter()
        .filter(|quad| {
            matches!(quad.texture.asset_id(), Some(ICON | NO_ICON))
                || [0x64c81414, 0x80445566].contains(&quad.colour)
        })
        .map(|quad| (quad.texture.clone(), quad.uv, quad.colour))
        .collect();
    assert_eq!(
        painting,
        [
            (
                UiTexture::MappedAsset {
                    id: ICON.into(),
                    angle: 0.0
                },
                [0.25, 0.0, 0.75, 1.0],
                0xffffffff
            ),
            (UiTexture::Solid, [0.0; 4], 0x64c81414),
            (UiTexture::Solid, [0.0; 4], 0x80445566),
            (
                UiTexture::MappedAsset {
                    id: NO_ICON.into(),
                    angle: 0.0
                },
                [0.25, 0.0, 0.75, 1.0],
                0xffffffff
            ),
            (UiTexture::Solid, [0.0; 4], 0x64c81414),
        ]
    );
    let text = |front: &FrontRuntime, node: &str| {
        window_tree(front, "inventory")
            .node(control(front, "inventory", node))
            .unwrap()
            .text
            .clone()
            .unwrap()
    };
    assert_eq!(text(&front, "count20"), "50");
    let count = window_tree(&front, "inventory")
        .node(control(&front, "inventory", "count20"))
        .unwrap();
    assert!(
        matches!(&count.control, cs_ui::controls::ControlState::Text(state)
        if state.effect_offsets == Some(&[[1.0, 1.0], [2.0, 2.0]]))
    );
    assert_eq!(text(&front, "count21"), "");
    assert_eq!(text(&front, "text_gold"), "18,446,744,073,709,551,615");
    assert_eq!(text(&front, "text_weight"), "34.5 / 99.9");
    run_until(&mut front, &mut clock, |front| item_core(front).copy.money == 0);
    assert_eq!(text(&front, "count20"), "");
    assert_eq!(text(&front, "text_weight"), "0.0 / 0.1");
}

/// UIS-065 (Q-2487): no text of the inventory hides under an item icon: each cell's count draws again over its icon.
#[test]
fn uis_065_q2487_no_text_hides_under_an_inventory_icon() {
    let script = WorldScript::new(OWN).at(
        0,
        snapshot(
            0,
            0,
            10,
            vec![(at(BAG, 0), stack(100, 50)), (at(BAG, 1), stack(400, 1))],
        ),
    );
    // A font, so the texts draw glyphs.
    let (mut front, mut clock, _) = start_shaped(script, false, "", "0.05", |content| {
        let font = cs_profile::MemorySource::new().with(
            "fonts/fixture.ttf",
            include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
        );
        content.load_fonts(&font).unwrap();
    });
    open(&mut front, &mut clock);
    assert_eq!(
        window_tree(&front, "inventory")
            .node(control(&front, "inventory", "count20"))
            .unwrap()
            .text
            .as_deref(),
        Some("50")
    );
    let icon = |quad: &cs_ui::draw::UiQuad| matches!(quad.texture.asset_id(), Some(ICON | NO_ICON));
    assert_eq!(crate::texts_under_icons(&mut front, icon), Vec::<String>::new());
}

#[test]
fn t_iwn_023_inventory_model_keeps_its_area_and_place_in_the_drawing_order() {
    use cs_client::items::preview::TEXTURE;
    let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 10, vec![(at(BAG, 0), stack(100, 1))]));
    let (mut front, mut clock, _) = start(script, false);
    open(&mut front, &mut clock);
    let area = window_tree(&front, "inventory")
        .node(control(&front, "inventory", "area_char"))
        .unwrap()
        .rect;
    // The model renders into a target of the area's size (IWN-023)...
    assert_eq!(front.inventory_preview().map(|(rect, _)| rect), Some(area));
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let models: Vec<_> = (0..draw.quads.len())
        .filter(|&index| draw.quads[index].texture.asset_id() == Some(TEXTURE))
        .collect();
    let [model] = models[..] else {
        panic!("one model quad, not {models:?}");
    };
    // ...shown whole over that area and nowhere else.
    assert_eq!(draw.quads[model].rect, area.map(|n| n as f32));
    assert_eq!(draw.quads[model].uv, [0.0, 0.0, 1.0, 1.0]);
    let index = |asset| {
        draw.quads
            .iter()
            .position(|quad| quad.texture.asset_id() == Some(asset))
            .unwrap()
    };
    // LAY-002: `bag_frame` follows `area_char` in the layout, so it draws over the model; run-time icons
    // still draw after every layout control (UIS-065).
    assert!(model < index("tex/fixture-bag-frame.ktx2"));
    assert!(index("tex/fixture-bag-frame.ktx2") < index(ICON));
}

#[test]
fn t_iwn_03_drag_reverts_and_resynchronises() {
    use cs_platform::input::NamedKey;
    let from = at(BAG, 0);
    let to = at(BAG, 1);
    let moving = |seq| ClientMessage::ItemMove {
        seq,
        from,
        to,
        serial: 100,
        count: 0,
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(0, 0, 10, vec![(from, stack(100, 1))]))
        .at(
            145,
            ServerMessage::InventoryUpdate {
                reason: InventoryReason::Wear,
                changes: vec![SlotChange {
                    pos: from,
                    inst: Some(stack(100, 2)),
                }],
                money: None,
                weight: None,
                areas: None,
                notice: None,
            },
        )
        .on_send(
            moving(0),
            [(
                9,
                ServerMessage::ItemResult {
                    seq: 0,
                    code: ItemCode::Failed,
                    detail: None,
                },
            )],
        )
        .on_send(
            ClientMessage::InventoryRequest,
            [(0, snapshot(0, 0, 10, vec![(from, stack(100, 1))]))],
        );
    let (mut front, mut clock, recording) = start(script, false);
    open(&mut front, &mut clock);
    let destination = point(&front, "inventory", "bag1");
    press(&mut front, &mut clock, "bag0");
    assert!(item_core(&front).hand.is_some());
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        destination,
    );
    assert!(item_core(&front).hand.is_none());
    let loot = front.open_window("loot", true, false).unwrap();
    front
        .ui
        .windows
        .move_to(loot, [destination.x as i32 - 10, destination.y as i32 - 10]);
    for _ in 0..7 {
        clock.run(&mut front);
    }
    press(&mut front, &mut clock, "bag0");
    // Explicitly bring loot to front after the bag press focused inventory.
    front.ui.windows.focus(loot);
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        destination,
    );
    assert!(recording.messages().is_empty());
    front.ui.windows.hide(loot);
    for seq in [0, 1] {
        for _ in 0..7 {
            clock.run(&mut front);
        }
        press(&mut front, &mut clock, "bag0");
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Released,
            destination,
        );
        let core = item_core(&front);
        assert!(core.item(Source::Place((BAG, 0))).is_none());
        assert_eq!(core.item(Source::Place((BAG, 1))).unwrap().serial, 100);
        assert_eq!(recording.messages().last().unwrap().message, moving(seq));
        if seq == 0 {
            named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
            assert!(
                front
                    .ui
                    .windows
                    .window(front.ui.windows.named_window("inventory").unwrap())
                    .unwrap()
                    .visible()
            );
            run_until(&mut front, &mut clock, |front| {
                item_core(front).item(Source::Place((BAG, 0))).is_some()
            });
            assert!(
                front
                    .hud()
                    .unwrap()
                    .lines()
                    .iter()
                    .any(|line| line.text == "Move refused")
            );
        }
    }
    run_until(&mut front, &mut clock, |_| {
        recording
            .messages()
            .iter()
            .any(|record| record.message == ClientMessage::InventoryRequest)
    });
    assert!(item_core(&front).item(Source::Place((BAG, 0))).is_some());
    press(&mut front, &mut clock, "bag0");
    assert!(item_core(&front).hand.is_some());
    run_until(&mut front, &mut clock, |front| item_core(front).hand.is_none());
    assert_eq!(item_core(&front).item(Source::Place((BAG, 0))).unwrap().count, 2);
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        destination,
    );
    assert_eq!(recording.messages().len(), 3);
}

#[test]
fn t_iwn_04_equip_checks_read_the_disarmed_status_mark() {
    use cs_client::session::skills::StatusEntry;

    let from = at(BAG, 0);
    let script = WorldScript::new(OWN)
        .at(0, snapshot(0, 0, 100, vec![(from, stack(200, 1))]))
        .at(
            1,
            ServerMessage::StatusUpdate {
                full: true,
                set: vec![StatusEntry {
                    instance: 17,
                    status: 7,
                    skill: None,
                    item: None,
                    beneficial: false,
                    remaining: None,
                    total: None,
                    cancellable: false,
                    form: None,
                    extended: false,
                }],
                removed: Vec::new(),
            },
        )
        .at(
            80,
            ServerMessage::StatusUpdate {
                full: false,
                set: Vec::new(),
                removed: vec![17],
            },
        );
    let (mut front, mut clock, recording) = start(script, false);
    open(&mut front, &mut clock);
    for _ in 0..5 {
        clock.run(&mut front);
    }
    right(&mut front, &mut clock, "bag0");
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Cannot equip while disarmed")
    );
    assert!(recording.messages().is_empty());

    for _ in 0..85 {
        clock.run(&mut front);
    }
    right(&mut front, &mut clock, "bag0");
    assert!(recording.messages().iter().any(|sent| {
        matches!(sent.message, ClientMessage::ItemMove { from: source, .. } if source == from)
    }));
}

#[test]
fn t_iwn_04_inventory_actions_and_ground_policy() {
    use cs_platform::input::NamedKey;
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                100,
                0,
                100,
                vec![
                    (at(BAG, 0), stack(200, 1)),
                    (at(BAG, 1), stack(300, 1)),
                    (at(BAG, 2), stack(100, 2)),
                    (at(BAG, 3), stack(400, 1)),
                    (at(WORN, 0), stack(200, 1)),
                ],
            ),
        )
        .on_send(
            ClientMessage::ItemMove {
                seq: 0,
                from: at(BAG, 0),
                to: at(WORN, 1),
                serial: 200,
                count: 0,
            },
            [(
                0,
                ServerMessage::ItemResult {
                    seq: 0,
                    code: ItemCode::Failed,
                    detail: None,
                },
            )],
        )
        .at(
            240,
            ServerMessage::RepairOpen {
                npc: OTHER,
                price_percent: 100,
            },
        );
    for allow in [false, true] {
        let (mut front, mut clock, recording) = start(script.clone(), allow);
        open(&mut front, &mut clock);
        right(&mut front, &mut clock, "bag1");
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == "Level too low" && line.colour == 0xff112233)
        );
        assert!(recording.messages().is_empty());
        press(&mut front, &mut clock, "bag3");
        release(&mut front, &mut clock, "worn0");
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == "Second check")
        );
        assert!(recording.messages().is_empty());
        right(&mut front, &mut clock, "bag0");
        assert!(
            matches!(recording.messages().last().unwrap().message, ClientMessage::ItemMove { to, .. } if to == at(WORN, 1))
        );
        click(&mut front, &mut clock, "btn_open_cos");
        assert!(window_tree(&front, "inventory").is_visible(control(&front, "inventory", "extra0")));
        click(&mut front, &mut clock, "btn_bag_b");
        assert!(window_tree(&front, "inventory").is_visible(control(&front, "inventory", "img_hide")));
        click(&mut front, &mut clock, "btn_close_cos");
        press(&mut front, &mut clock, "bag3");
        release(&mut front, &mut clock, "area_samma");
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == "Cannot destroy")
        );
        press(&mut front, &mut clock, "bag2");
        release(&mut front, &mut clock, "area_samma");
        assert!(window_tree(&front, "inventory").is_visible(control(&front, "inventory", "btn_Destroy_ok")));
        named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
        assert!(!window_tree(&front, "inventory").is_visible(control(&front, "inventory", "btn_Destroy_ok")));
        press(&mut front, &mut clock, "bag2");
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Released,
            CursorPosition { x: 10.0, y: 10.0 },
        );
        if allow {
            assert!(item_core(&front).count.is_some());
            front.queue_input(InputEvent::Text(cs_platform::input::TextEvent::Chars(
                "x0".into(),
            )));
            clock.run(&mut front);
            let entry = |front: &FrontRuntime| {
                window_tree(front, "count_dialog")
                    .node(control(front, "count_dialog", "edit_trade"))
                    .unwrap()
                    .text
                    .clone()
                    .unwrap()
            };
            assert_eq!(entry(&front), "0");
            named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
            assert!(item_core(&front).count.is_some());
            named_key(&mut front, &mut clock, KeyCode::Backspace, NamedKey::Backspace);
            front.queue_input(InputEvent::Text(cs_platform::input::TextEvent::Chars("2".into())));
            clock.run(&mut front);
            named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
            front.queue_action(ScreenAction::BoxAnswer {
                role: "items.drop_confirm".into(),
                answer: cs_ui::BoxAnswer::Yes,
                text: None,
            });
            clock.run(&mut front);
            assert!(
                recording
                    .messages()
                    .iter()
                    .any(|record| matches!(record.message, ClientMessage::ItemDrop { count: 2, .. }))
            );
        } else {
            assert!(item_core(&front).count.is_none());
            assert!(
                recording
                    .messages()
                    .iter()
                    .all(|record| !matches!(record.message, ClientMessage::ItemDrop { .. }))
            );
        }
        run_until(&mut front, &mut clock, |front| {
            front.world_cursor() == cs_formats::cursor::CursorState::Repair
        });
        assert!(item_core(&front).hand.is_none());
        click(&mut front, &mut clock, "btn_close");
        assert!(recording.messages().iter().any(|record| matches!(
            record.message,
            ClientMessage::NpcWindowClose {
                window: NpcWindow::Repair,
                ..
            }
        )));
    }
}

#[path = "trade.rs"]
mod trade;

#[test]
fn t_iwn_010_hand_uses_source_window_role_and_rounds_down() {
    for (settings, size) in [
        ("", [26.0, 22.0]),
        ("[iwn.hand_cell]\ninventory='inv'", [22.0, 18.0]),
    ] {
        let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 10, vec![(at(BAG, 1), stack(100, 1))]));
        let (mut front, mut clock, _) = start_with(script, false, settings, "0.05");
        open(&mut front, &mut clock);
        press(&mut front, &mut clock, "bag1");
        let cursor = CursorPosition { x: 407.0, y: 219.0 };
        front.queue_input(InputEvent::CursorMoved(cursor));
        clock.run(&mut front);
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        let icon = draw
            .quads
            .iter()
            .rfind(|quad| quad.texture.asset_id() == Some(ICON))
            .unwrap();
        let [w, h] = size;
        assert_eq!(
            icon.rect,
            [407.0 - w / 2.0, 219.0 - h / 2.0, 407.0 + w / 2.0, 219.0 + h / 2.0]
        );
        assert_eq!(icon.uv, [0.25, 0.0, 0.75, 1.0]);
    }
}

/// Posts a focused OK message box (UIS-051), as an IWN-033 status warning would, and returns its rectangle.
fn post_ok_box(front: &mut FrontRuntime) -> [i32; 4] {
    post_box(front, "fixture.box")
}

fn post_box(front: &mut FrontRuntime, role: &str) -> [i32; 4] {
    use cs_ui::message_box::{BoxControls, BoxRequest, BoxStyle};
    front.ui.messages.post(
        &front.ui.windows,
        0,
        BoxRequest {
            role: role.into(),
            title: None,
            text: "Fixture box".into(),
            style: BoxStyle::Ok,
            prompt: false,
            ignore_keys: false,
        },
        BoxControls::default(),
    );
    let tree = &front.ui.messages.focused().unwrap().tree;
    let rect = tree.node(tree.root().unwrap()).unwrap().rect;
    assert!(
        rect[0] < rect[2] && rect[1] < rect[3],
        "the fixture box has an area"
    );
    rect
}

fn inside([l, t, r, b]: [i32; 4], point: CursorPosition) -> bool {
    (f64::from(l)..f64::from(r)).contains(&point.x) && (f64::from(t)..f64::from(b)).contains(&point.y)
}

// Q-1842 (UIS-052): with `ui.message_box_modal` false, a focused OK box takes only the mouse over it. With an
// inventory cell moved beside the box, a press on it picks the item up; with the cell moved under the box's corner,
// a press there stays with the box and the inventory never sees it.
#[test]
fn uis_052_focused_box_passes_the_mouse_outside_it_to_the_inventory() {
    let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 10, vec![(at(BAG, 1), stack(100, 1))]));
    let (mut front, mut clock, _) = start(script, false);
    open(&mut front, &mut clock);
    let rect = post_ok_box(&mut front);
    let move_cell = |front: &mut FrontRuntime, clock: &mut FrameLoop, to: CursorPosition| {
        let cell = point(front, "inventory", "bag1");
        let id = front.ui.windows.named_window("inventory").unwrap();
        front
            .ui
            .windows
            .offset_window(id, [(to.x - cell.x) as i32, (to.y - cell.y) as i32]);
        clock.run(front);
    };
    let beside = CursorPosition {
        x: f64::from(rect[0]) - 30.0,
        y: f64::from(rect[1]) + 2.0,
    };
    assert!(beside.x > 0.0, "the box leaves room on its left");
    move_cell(&mut front, &mut clock, beside);
    assert!(
        !inside(rect, point(&front, "inventory", "bag1")),
        "the cell lies beside the box"
    );
    press(&mut front, &mut clock, "bag1");
    assert!(
        item_core(&front).hand.is_some(),
        "a press outside the box picks the item up"
    );
    release(&mut front, &mut clock, "bag1");
    assert!(item_core(&front).hand.is_none(), "the release puts it back");
    assert!(front.ui.messages.focused().is_some(), "the box stays open");

    let corner = CursorPosition {
        x: f64::from(rect[0]) + 2.0,
        y: f64::from(rect[1]) + 2.0,
    };
    move_cell(&mut front, &mut clock, corner);
    assert!(
        inside(rect, point(&front, "inventory", "bag1")),
        "the cell lies under the box"
    );
    press(&mut front, &mut clock, "bag1");
    assert!(
        item_core(&front).hand.is_none(),
        "a press on the box never reaches the inventory"
    );
    release(&mut front, &mut clock, "bag1");
    assert!(item_core(&front).hand.is_none());
}
