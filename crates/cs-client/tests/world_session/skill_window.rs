//! T-SKC-01 to T-SKC-03 through the HUD, UI router and world stub.

use super::*;
use cs_client::session::messages::{
    AreaSize, CooldownEntry, CooldownKey, ItemInst, ItemProp, ItemSlot, Pos, SkillPagePoints,
    SkillPointsReason, SkillResetCode,
};
use cs_formats::{
    layout,
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
    PhysicalKey, WheelSource, WheelSteps,
};
use cs_profile::{MemorySource, ProfileSource, engine::skills_ui::Window};
use cs_ui::{
    NodeId,
    draw::{UiDrawList, UiTexture},
    message_box::BoxStyle,
    tree::{ButtonVisual, UiTree},
};

#[path = "class_window.rs"]
mod class_window;

const NPC: u32 = 65;
const ICON: &str = "icons/skill-fixture.ktx2";
const UNKNOWN: &str = "icons/skill-unknown.ktx2";
const ERROR: u32 = 0xff11_2233;
const CONFIRM: &str = "skills.reset.confirm";

fn points(reason: SkillPointsReason, free: u16, held: &[(u8, u16)]) -> ServerMessage {
    ServerMessage::SkillPoints {
        reason,
        free,
        pages: held
            .iter()
            .map(|&(page, points)| SkillPagePoints { page, points })
            .collect(),
    }
}

fn form(id: u32) -> ServerMessage {
    ServerMessage::EntityLooks {
        id: OWN,
        appearance: vec![],
        equipment: vec![],
        form: id,
        wear: None,
    }
}

fn table(content: &mut FrontContent, name: &str, rows: impl IntoIterator<Item = RowInput<()>>) {
    let engine = engine_tables().unwrap();
    let schema = engine.get(name).unwrap();
    let mut builder = TableBuilder::new(schema);
    for row in rows {
        assert!(builder.push_row(row));
    }
    let bytes = builder.finish(&NoResolver).unwrap();
    content.tables.insert(
        name.into(),
        cs_formats::table::Table::from_bytes(bytes.bytes()).unwrap(),
    );
}

fn skill(id: u32, tree: u32, name: &str) -> RowInput<()> {
    RowInput::new(())
        .with("id", id)
        .with("tree", tree)
        .with("name", format!("skills.fixture.{name}"))
        .with("icon", ICON)
}

fn skill_tables(content: &mut FrontContent, npc_action: &str) {
    let tree = |id: u32, button: u32, classes: Vec<u32>, forms: Vec<u32>| {
        RowInput::new(())
            .with("id", id)
            .with("button", button)
            .with("classes", classes)
            .with("forms", forms)
            .with("label", "skills.fixture.tab")
            .with("description", "skills.fixture.tab_tip")
    };
    table(
        content,
        "skill_trees",
        [
            tree(10, 2, vec![], vec![]),
            tree(11, 0, vec![1], vec![]),
            tree(12, 1, vec![2], vec![]),
            tree(13, 3, vec![2], vec![81]),
            tree(14, 0, vec![3], vec![]),
        ],
    );
    table(
        content,
        "skills",
        [
            skill(20, 11, "paid")
                .with("order", 1_u32)
                .with("page", 1_u32)
                .with("required", 2_u32),
            skill(21, 11, "level")
                .with("order", 1_u32)
                .with("required", 8_u32)
                .with("cooldown_group", 4_u32),
            skill(22, 11, "full")
                .with("mp_cost", 3_u32)
                .with("hp_cost", 1_u32)
                .with("description", "skills.fixture.description")
                .with("weapon", vec![3_u32])
                .with("item", 110_u32)
                .with("require_item", 111_u32)
                .with("cast_time", 2.0)
                .with("cooldown", 5.0)
                .with("range", 9.0)
                .with("required", 1_u32),
            skill(23, 11, "empty")
                .with("order", 2_u32)
                .with("page", 1_u32)
                .with("range_mode", "reach"),
            skill(24, 11, "empty").with("flags", vec!["hidden"]),
            skill(25, 11, "empty").with("caster", "familiar"),
            skill(26, 11, "empty").with("forms", vec![81_u32]),
            skill(27, 12, "other").with("weapon_any", true),
            skill(28, 13, "form").with("forms", vec![81_u32]),
            skill(29, 10, "quest").with("quest", 99_u32),
            skill(30, 14, "archery")
                .with("forms", vec![81_u32])
                .with("no_form", true),
            skill(31, 14, "form").with("forms", vec![81_u32]),
        ],
    );
    let page = |id, classes: Vec<u32>| {
        RowInput::new(())
            .with("id", id)
            .with("key", format!("page_{id}"))
            .with("classes", classes)
    };
    table(
        content,
        "skill_pages",
        [
            page(1_u32, vec![1, 2]).with("cap_level", false),
            page(3, vec![2]),
            page(4, vec![1]),
            page(5, vec![1]).with("cap_level", false).with("max", 2_u32),
        ],
    );
    table(
        content,
        "forms",
        [RowInput::new(()).with("id", 81_u32).with("skill_mode", "listed")],
    );
    table(
        content,
        "items",
        [
            RowInput::new(())
                .with("id", 110_u32)
                .with("name", "skills.fixture.reagent")
                .with("category", "other"),
            RowInput::new(())
                .with("id", 111_u32)
                .with("name", "skills.fixture.focus")
                .with("category", "other"),
        ],
    );

    table(
        content,
        "equipment_slots",
        [RowInput::new(())
            .with("id", 0_u32)
            .with("key", "fixture_hand")
            .with("role", "right_hand")],
    );
    content.tables.insert(
        "item_props".into(),
        fixture_entity_table(
            "column = [{name='id',type='u32',key=true},{name='key',type='string',max_len=32}]",
            vec![RowInput::new(()).with("id", 1_u32).with("key", "fixture_quality")],
        ),
    );

    let fields = [
        ("control", "choice"),
        ("action", npc_action),
        ("label", "skills.fixture.tab"),
    ];
    table(
        content,
        "npc_menus",
        [RowInput::new(())
            .with("id", 1_u32)
            .with("title", "skills.fixture.tab")
            .with(
                "choices",
                vec![cs_formats::table::InputValue::record(
                    fields
                        .into_iter()
                        .map(|(name, value)| (name.into(), value.into()))
                        .collect(),
                )],
            )],
    );
}

const TEXT: &str = "kind='text'\nfont={role='default',size=12}";
const BUTTON: &str = "kind='button'";

fn layout_bytes(controls: impl IntoIterator<Item = (String, [i32; 4], &'static str)>) -> String {
    let mut source =
        "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,490,450]\n".to_owned();
    for (id, rect, kind) in controls {
        source += &format!("[[root.children]]\nid='{id}'\nrect={rect:?}\n{kind}\n");
    }
    layout::write(&layout::read(source.as_bytes()).unwrap()).unwrap()
}

fn source(window: &str, tips: &[&str], scripted: bool, bill: bool, confirm: bool) -> MemorySource {
    let mut source = fixture::source(false, false).unwrap();
    source.insert(
        cs_profile::MANIFEST_ID,
        format!(
            "name='skill-tests'\nversion='1.0.0'\nprofile_api='1.7'\n[parts]\nvalues=['skills']\n{}",
            if scripted {
                "rules=['skill_tooltip','skill_cost','skill_timing','skill_known','quest_done']"
            } else {
                ""
            },
        ),
    );
    source.insert(UNKNOWN, Vec::new());
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    registry += "[skills]\nlayout='ui/skills.cslayout'\nplace='centre'\n[npc_menu]\nlayout='ui/npc-reset.cslayout'\nplace='centre'\n";
    registry += "[blocked_fixture]\nlayout='ui/block-skill.cslayout'\nplace='centre'\n[closing_fixture]\nlayout='ui/block-skill.cslayout'\nplace='centre'\n";
    source.insert("ui/block-skill.cslayout", layout_bytes([]));
    if bill {
        registry += "[reset_bill]\nlayout='ui/reset-bill.cslayout'\nplace='centre'\n";
        source.insert(
            "ui/reset-bill.cslayout",
            layout_bytes([
                ("string_gold".into(), [5, 5, 100, 25], TEXT),
                ("btn_ok".into(), [5, 35, 55, 58], BUTTON),
                ("btn_cancel".into(), [65, 35, 115, 58], BUTTON),
            ]),
        );
    }
    source.insert(layout::registry::ASSET_ID, registry);
    source.insert(
        "ui/npc-reset.cslayout",
        layout_bytes([("choice".into(), [5, 5, 100, 25], BUTTON)]),
    );
    source.insert(
        cs_profile::engine::controls::BINDINGS_FILE,
        r#"
[[bind]]
action='window:skills'
keys=['KeyK']
[[bind]]
action='hotkey_page_prev'
keys=['PageUp']
[[bind]]
action='hotkey_page_next'
keys=['PageDown']
"#,
    );
    let mut controls = vec![
        ("free".into(), [5, 5, 50, 20], TEXT),
        ("page_number".into(), [55, 5, 100, 20], TEXT),
        ("prev".into(), [105, 5, 150, 20], BUTTON),
        ("next".into(), [155, 5, 200, 20], BUTTON),
        ("close".into(), [205, 5, 250, 20], BUTTON),
        ("banner_a".into(), [255, 5, 300, 20], TEXT),
        ("banner_b".into(), [305, 5, 350, 20], TEXT),
    ];
    for i in 0..4 {
        controls.push((format!("tab_{i}"), [5 + 50 * i, 24, 50 + 50 * i, 44], BUTTON));
    }
    for i in 1..=5 {
        controls.push((
            format!("page_points_{i}"),
            [5 + 50 * i, 49, 50 + 50 * i, 68],
            TEXT,
        ));
        controls.push((format!("spend_{i}"), [5 + 50 * i, 74, 50 + 50 * i, 94], BUTTON));
    }
    for i in 0..2 {
        controls.push((
            format!("slot_{i}"),
            [10 + 60 * i, 100, 50 + 60 * i, 140],
            "kind='area'\narea_kind='skill_cell'",
        ));
        controls.push((
            format!("slot_name_{i}"),
            [10 + 60 * i, 145, 60 + 60 * i, 165],
            TEXT,
        ));
    }
    // A later area with the same ID has an unrelated kind.
    controls.push((
        "slot_0".into(),
        [210, 100, 250, 140],
        "kind='area'\narea_kind='different_cell'",
    ));
    for i in 0..8 {
        controls.push((format!("tip_{i}"), [5, 170 + 22 * i, 300, 190 + 22 * i], TEXT));
    }
    controls.push(("script_line".into(), [5, 370, 300, 400], TEXT));
    source.insert("ui/skills.cslayout", layout_bytes(controls));
    let mut config = format!(
        r#"
[window]
slots=2
slot_area_kind='skill_cell'
ids={{points_free='free'}}
unknown_icon='{UNKNOWN}'
show=[{{classes=[1],controls=['banner_a']}},{{classes=[2],controls=['banner_b']}}]
{window}
[messages]
colour_error=0xff112233
[tooltip]
weapon_texts=[{{kinds=[3],any=false,string='skills.fixture.sword'}},{{kinds=[],any=true,string='skills.fixture.any'}}]
lines=[
"#
    );
    for (i, tip) in tips.iter().enumerate() {
        config += &format!(
            "{{control='tip_{i}',source='{tip}',string='skills.fixture.{tip}',zero_string='skills.fixture.zero'}},\n"
        );
    }
    config += "]\n";
    source.insert("profile/skills.toml", config);
    let mut strings = r#"
"skills.class.offer"="Class offer"
"skills.fixture.tab"="Fixture tab"
"skills.fixture.tab_tip"="Tab description"
"skills.fixture.full"="Full"
"skills.fixture.paid"="Paid"
"skills.fixture.level"="Level {value}"
"skills.fixture.empty"="Empty"
"skills.fixture.other"="Other"
"skills.fixture.form"="Form"
"skills.fixture.archery"="Archery"
"skills.fixture.quest"="Quest"
"skills.fixture.description"="Fixture description"
"skills.fixture.mp_cost"="MP cost {value}"
"skills.fixture.hp_cost"="HP cost {value}"
"skills.fixture.mp_need"="MP need {value}"
"skills.fixture.hp_need"="HP need {value}"
"skills.fixture.points"="Points {value}"
"skills.fixture.weapon"="Weapon {text}"
"skills.fixture.item"="Item {name}"
"skills.fixture.require_item"="Require {name}"
"skills.fixture.reagent"="Reagent"
"skills.fixture.focus"="Focus"
"skills.fixture.cast_time"="Cast {seconds}"
"skills.fixture.cooldown"="Cooldown {seconds}"
"skills.fixture.range"="Range {metres}"
"skills.fixture.sword"="Sword"
"skills.fixture.any"="Any"
"skills.fixture.zero"="Zero"
"skills.fixture.script"="{count} {plain} {localized}"
"skills.fixture.literal"="Literal {placeholder}"
"skills.tooltip.drag"="{name} | {description}"
"skills.points.none"="No free points"
"skills.points.not_available"="No such page"
"skills.points.no_class"="Wrong class"
"skills.points.level_cap"="Level cap"
"skills.points.max"="Maximum"
"skills.reset.done"="Reset done {price}"
"skills.reset.money"="Need {price}"
"skills.reset.nothing"="Nothing to reset"
"skills.reset.not_allowed"="Reset refused"
"skills.reset.price_changed"="New price {price}"
"#
    .to_owned();
    if confirm {
        strings += "\"skills.reset.confirm\"=\"Reset for {price}?\"\n";
    }
    source.insert("strings/en/skills.toml", strings);
    if scripted {
        source.insert(
            "profile/rules/skills.luau",
            r#"
return {
    skill_tooltip = function(character, skill)
        assert(character.class == 1 and character.selected_buddy == nil and character.form == nil)
        local item = character.equipment.fixture_hand
        assert(item.id == 110 and item.count == 1 and item.durability == 40 and item.state == 2)
        assert(item.props.fixture_quality == 7 and character.carried_counts['110'] == 1)
        return {{control='script_line', string='skills.fixture.script',
                 args={count=skill.id, plain='plain', localized={string='skills.fixture.literal'}}}}
    end,
    skill_cost = function(character, skill)
        return {mp=0, hp=0, item_count=1}
    end,
    skill_timing = function(character, skill)
        return {cast_time=1, cooldown=2}
    end,
    skill_known = function(character, skill)
        return skill.id == 22 or rules.quest_done(character, 99)
    end,
    quest_done = function(character, quest)
        return quest == 99
    end,
}
"#,
        );
    }
    source
}

fn start(script: WorldScript, source: &MemorySource) -> (FrontRuntime, FrameLoop, Recording) {
    movement_session_from(script, source, |content| skill_tables(content, "skill_reset"))
}

fn id(front: &FrontRuntime, window: &str) -> cs_ui::windows::WindowId {
    front.ui.windows.named_window(window).unwrap()
}

fn tree<'a>(front: &'a FrontRuntime, window: &str) -> &'a UiTree {
    &front.ui.windows.window(id(front, window)).unwrap().tree
}

fn node(front: &FrontRuntime, window: &str, control: &str) -> NodeId {
    if window == "skills" {
        front
            .hud()
            .unwrap()
            .skill_control(&front.ui.windows, Window::Skills, control)
            .unwrap()
    } else {
        tree(front, window).find([control]).unwrap()
    }
}

fn text<'a>(front: &'a FrontRuntime, window: &str, control: &str) -> &'a str {
    tree(front, window)
        .node(node(front, window, control))
        .unwrap()
        .text
        .as_deref()
        .unwrap()
}

fn shown(front: &FrontRuntime, window: &str) -> bool {
    front
        .ui
        .windows
        .named_window(window)
        .and_then(|id| front.ui.windows.window(id))
        .is_some_and(|window| window.accepts_input())
}

fn visible(front: &FrontRuntime, control: &str) -> bool {
    tree(front, "skills").is_visible(node(front, "skills", control))
}

fn visual(front: &FrontRuntime, control: &str) -> ButtonVisual {
    tree(front, "skills")
        .node(node(front, "skills", control))
        .unwrap()
        .button_visual
}

fn position(front: &FrontRuntime, window: &str, control: &str) -> CursorPosition {
    let [l, t, r, b] = tree(front, window)
        .node(node(front, window, control))
        .unwrap()
        .rect;
    CursorPosition {
        x: f64::from((l + r) / 2),
        y: f64::from((t + b) / 2),
    }
}

fn pointer(front: &mut FrontRuntime, clock: &mut FrameLoop, control: &str) {
    front.queue_input(InputEvent::CursorMoved(position(front, "skills", control)));
    clock.run(front);
}

fn click(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, control: &str) {
    let position = position(front, window, control);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            position,
            state,
            synthetic: false,
        });
        clock.run(front);
    }
}

fn tap(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode, named: Option<NamedKey>) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            location: Default::default(),
            logical: named.map_or_else(|| LogicalKey::Character("fixture".into()), LogicalKey::Named),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
    }
}

fn open(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    tap(front, clock, KeyCode::KeyK, None);
    assert!(shown(front, "skills"));
}

fn icon(front: &mut FrontRuntime, slot: &str) -> Option<(String, u32)> {
    let rect = tree(front, "skills")
        .node(node(front, "skills", slot))
        .unwrap()
        .rect
        .map(|v| v as f32);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    draw.quads.iter().find_map(|quad| {
        (quad.rect == rect).then_some(())?;
        let asset = quad.texture.asset_id()?;
        [ICON, UNKNOWN]
            .contains(&asset)
            .then(|| (asset.to_owned(), quad.colour))
    })
}

fn inject(code: u32) -> ClientMessage {
    ClientMessage::TargetHpRequest { target: code }
}

fn deliver(front: &mut FrontRuntime, clock: &mut FrameLoop, code: u32) {
    front.send_world(inject(code)).unwrap();
    clock.run(front);
}

#[test]
fn t_skc_07_window_pie_follows_visible_skills() {
    for enabled in [false, true] {
        let source = source(&format!("cooldown_pie={enabled}"), &[], false, false, true);
        let script = WorldScript::new(OWN)
            .at(0, points(SkillPointsReason::Enter, 0, &[(1, 2)]))
            .on_send(
                inject(100),
                [(
                    0,
                    ServerMessage::SkillFire {
                        caster: OWN,
                        cast: 1,
                        skill: 20,
                        target: None,
                        point: None,
                        item: None,
                        landing: 0.0,
                        seq: None,
                        cooldown: Some(10.0),
                    },
                )],
            )
            .on_send(
                inject(101),
                [(
                    0,
                    ServerMessage::Cooldowns {
                        full: false,
                        entries: vec![CooldownEntry {
                            key: CooldownKey::Group,
                            id: 4,
                            remaining: 4.0,
                            total: 32.0,
                        }],
                    },
                )],
            )
            .on_send(
                inject(102),
                [(0, ServerMessage::ClassChanged { id: OWN, class: 2 })],
            );
        let (mut front, mut clock, _) = start(script, &source);
        let assert_pie = |front: &mut FrontRuntime, slot: Option<&str>| {
            let mut list = UiDrawList::default();
            front.draw_ui(&mut list);
            let mut triangles = list
                .quads
                .iter()
                .filter(|quad| quad.texture == UiTexture::SolidTriangle);
            if let Some(slot) = slot.filter(|_| enabled) {
                let centre = position(front, "skills", slot);
                let centre = [centre.x as f32, centre.y as f32];
                assert_eq!(triangles.next().unwrap().rect[..2], centre);
                assert!(triangles.all(|quad| quad.rect[..2] == centre));
            } else {
                assert!(triangles.next().is_none());
            }
        };

        open(&mut front, &mut clock);
        assert_pie(&mut front, None);
        deliver(&mut front, &mut clock, 100);
        assert_pie(&mut front, Some("slot_1"));
        click(&mut front, &mut clock, "skills", "next");
        assert_eq!(text(&front, "skills", "page_number"), "2");
        assert_pie(&mut front, None);
        deliver(&mut front, &mut clock, 101);
        assert_pie(&mut front, Some("slot_0"));
        click(&mut front, &mut clock, "skills", "prev");
        assert_pie(&mut front, Some("slot_1"));
        deliver(&mut front, &mut clock, 102);
        assert_eq!(text(&front, "skills", "slot_name_0"), "Other");
        assert_pie(&mut front, None);
    }
}

#[test]
fn t_skc_01_tabs_pages_and_rebuilds() {
    let source = source(
        "blocked_by=['blocked_fixture']\ncloses=['closing_fixture']",
        &[],
        false,
        false,
        true,
    );
    let script = WorldScript::new(OWN)
        .at(0, points(SkillPointsReason::Enter, 3, &[(1, 1)]))
        .on_send(inject(100), [(0, points(SkillPointsReason::Gm, 2, &[(1, 2)]))])
        .on_send(
            inject(101),
            [(
                0,
                ServerMessage::LevelChange {
                    id: OWN,
                    level: 8,
                    own: None,
                },
            )],
        )
        .on_send(
            inject(102),
            [(0, ServerMessage::ClassChanged { id: OWN, class: 2 })],
        )
        .on_send(inject(103), [(0, form(81))])
        .on_send(inject(104), [(0, form(0))]);
    let (mut front, mut clock, _) = start(script, &source);

    front.open_window("blocked_fixture", false, false).unwrap();
    tap(&mut front, &mut clock, KeyCode::KeyK, None);
    assert!(!shown(&front, "skills"));
    front.close_window("blocked_fixture");
    front.open_window("closing_fixture", false, false).unwrap();
    open(&mut front, &mut clock);
    assert!(!shown(&front, "closing_fixture"));
    assert_eq!(visual(&front, "tab_0"), ButtonVisual::Pressed);
    assert_eq!(visual(&front, "spend_1"), ButtonVisual::Blinking);
    assert!(visible(&front, "tab_2") && visible(&front, "banner_a"));
    assert!(!visible(&front, "tab_1") && !visible(&front, "banner_b"));
    assert_eq!(text(&front, "skills", "points_free"), "3");
    assert_eq!(text(&front, "skills", "page_points_1"), "1");
    assert_eq!(text(&front, "skills", "slot_name_0"), "Full");
    assert_eq!(text(&front, "skills", "slot_name_1"), "Paid");
    assert_eq!(icon(&mut front, "slot_0"), Some((ICON.into(), 0xff80_8080)));
    assert_eq!(icon(&mut front, "slot_1"), Some((UNKNOWN.into(), u32::MAX)));
    pointer(&mut front, &mut clock, "tab_0");
    assert_eq!(text(&front, "skills", "tip_0"), "Tab description");

    deliver(&mut front, &mut clock, 100);
    assert_eq!(icon(&mut front, "slot_1"), Some((ICON.into(), u32::MAX)));
    click(&mut front, &mut clock, "skills", "next");
    click(&mut front, &mut clock, "skills", "next");
    assert_eq!(text(&front, "skills", "page_number"), "2");
    assert_eq!(icon(&mut front, "slot_0"), Some((UNKNOWN.into(), u32::MAX)));
    deliver(&mut front, &mut clock, 101);
    assert_eq!(icon(&mut front, "slot_0"), Some((ICON.into(), u32::MAX)));
    assert_eq!(text(&front, "skills", "page_number"), "2");

    tap(&mut front, &mut clock, KeyCode::Escape, Some(NamedKey::Escape));
    assert!(!shown(&front, "skills"));
    open(&mut front, &mut clock);
    assert_eq!(text(&front, "skills", "page_number"), "2");
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: 1.0,
        source: WheelSource::Lines,
    }));
    clock.run(&mut front);
    assert_eq!(text(&front, "skills", "page_number"), "1");
    tap(&mut front, &mut clock, KeyCode::PageDown, None);
    assert_eq!(text(&front, "skills", "page_number"), "2");
    click(&mut front, &mut clock, "skills", "tab_2");
    assert_eq!(icon(&mut front, "slot_0"), Some((UNKNOWN.into(), u32::MAX)));
    assert!(!visible(&front, "slot_name_1"));
    front.set_completed_skill_quests([99]);
    clock.run(&mut front);
    assert_eq!(icon(&mut front, "slot_0"), Some((ICON.into(), u32::MAX)));

    deliver(&mut front, &mut clock, 102);
    assert!(visible(&front, "tab_1") && visible(&front, "banner_b"));
    assert!(!visible(&front, "tab_0") && !visible(&front, "banner_a"));
    deliver(&mut front, &mut clock, 103);
    assert_eq!(visual(&front, "tab_3"), ButtonVisual::Pressed);
    assert!(!visible(&front, "tab_1") && !visible(&front, "tab_2"));
    assert_eq!(text(&front, "skills", "slot_name_0"), "Form");
    deliver(&mut front, &mut clock, 104);
    assert_eq!(visual(&front, "tab_1"), ButtonVisual::Pressed);
}

// SKC-013 (Q-1741): a `no_form` skill whose `forms` holds only a transformation form is listed in no form and in
// that form; the same skill without `no_form` only in the form.
#[test]
fn skc_013_no_form_skill_with_a_form_list_is_listed_outside_the_form() {
    let source = source("", &[], false, false, true);
    let script = WorldScript::new(OWN)
        .on_send(
            inject(100),
            [(0, ServerMessage::ClassChanged { id: OWN, class: 3 })],
        )
        .on_send(inject(101), [(0, form(81))])
        .on_send(inject(102), [(0, form(0))]);
    let (mut front, mut clock, _) = start(script, &source);
    let listed = |front: &FrontRuntime| {
        (0..2)
            .map(|slot| format!("slot_name_{slot}"))
            .filter(|control| visible(front, control))
            .map(|control| text(front, "skills", &control).to_owned())
            .collect::<Vec<_>>()
    };

    deliver(&mut front, &mut clock, 100);
    open(&mut front, &mut clock);
    assert_eq!(visual(&front, "tab_0"), ButtonVisual::Pressed);
    assert_eq!(listed(&front), ["Archery"], "no form: only the `no_form` skill");
    deliver(&mut front, &mut clock, 101);
    assert_eq!(visual(&front, "tab_0"), ButtonVisual::Pressed);
    assert_eq!(listed(&front), ["Archery", "Form"], "in the listed form: both");
    deliver(&mut front, &mut clock, 102);
    assert_eq!(listed(&front), ["Archery"], "back in no form");
}

#[test]
fn t_skc_02_default_tooltip_sources_and_drag() {
    for (sources, full) in [
        (
            vec![
                "description",
                "mp_cost",
                "hp_cost",
                "mp_need",
                "hp_need",
                "level",
                "points",
                "weapon",
            ],
            vec![
                Some("Fixture description"),
                Some("MP cost 3"),
                Some("HP cost 1"),
                Some("MP need 3"),
                Some("HP need 1"),
                Some("Level 1"),
                None,
                Some("Weapon Sword"),
            ],
        ),
        (
            vec!["item", "require_item", "cast_time", "cooldown", "range"],
            vec![
                Some("Item Reagent"),
                Some("Require Focus"),
                Some("Cast 2.0"),
                Some("Cooldown 5.0"),
                Some("Range 9.0"),
            ],
        ),
    ] {
        let source = source("", &sources, false, false, true);
        let script = WorldScript::new(OWN).on_send(
            inject(100),
            [(0, ServerMessage::ClassChanged { id: OWN, class: 2 })],
        );
        let (mut front, mut clock, _) = start(script, &source);
        open(&mut front, &mut clock);
        pointer(&mut front, &mut clock, "slot_0");
        for (i, expected) in full.into_iter().enumerate() {
            let control = format!("tip_{i}");
            assert_eq!(visible(&front, &control), expected.is_some());
            if let Some(expected) = expected {
                assert_eq!(text(&front, "skills", &control), expected, "{control}");
            }
        }
        assert_eq!(
            front.skill_drag_tooltip(22),
            Some(("Full | Fixture description".into(), 0xff80_80ff))
        );
        click(&mut front, &mut clock, "skills", "next");
        pointer(&mut front, &mut clock, "slot_1");
        for (i, source) in sources.iter().enumerate() {
            let control = format!("tip_{i}");
            if *source == "level" {
                assert!(!visible(&front, &control));
            } else {
                let expected = if *source == "points" { "Points 0" } else { "Zero" };
                assert_eq!(text(&front, "skills", &control), expected, "{control}");
            }
        }
        pointer(&mut front, &mut clock, "prev");
        assert!(!visible(&front, "tip_0"));
        if sources.contains(&"weapon") {
            deliver(&mut front, &mut clock, 100);
            pointer(&mut front, &mut clock, "slot_0");
            assert_eq!(text(&front, "skills", "tip_7"), "Weapon Any");
        }
    }
}

#[test]
fn t_skc_02_script_tooltip_replaces_the_defaults() {
    let source = source("", &["description"], true, false, true);
    let script = WorldScript::new(OWN).at(
        0,
        ServerMessage::Inventory {
            money: 0,
            weight: 0,
            capacity: 0,
            areas: vec![AreaSize { area: 0, size: 1 }],
            slots: vec![ItemSlot {
                pos: Pos { area: 0, index: 0 },
                inst: ItemInst {
                    serial: 1,
                    item: 110,
                    count: 1,
                    durability: 40,
                    state: 2,
                    expires: None,
                    props: vec![ItemProp { id: 1, value: 7 }],
                },
            }],
        },
    );
    let (mut front, mut clock, _) = start(script, &source);
    open(&mut front, &mut clock);
    pointer(&mut front, &mut clock, "slot_0");
    assert!(!visible(&front, "tip_0"));
    let tip = tree(&front, "skills").find(["script_line"]).unwrap();
    assert!(tree(&front, "skills").is_visible(tip));
    assert_eq!(
        tree(&front, "skills").node(tip).unwrap().text.as_deref(),
        Some("22 plain Literal {placeholder}")
    );
    pointer(&mut front, &mut clock, "next");
    assert!(!tree(&front, "skills").is_visible(tip));
}

fn notice(front: &FrontRuntime, expected: &str, colour: u32) {
    let line = front.hud().unwrap().lines().back().unwrap();
    assert_eq!((line.text.as_str(), line.colour), (expected, colour));
}

fn skill_requests(recording: &Recording) -> Vec<ClientMessage> {
    recording
        .messages()
        .into_iter()
        .map(|event| event.message)
        .filter(|message| {
            matches!(
                message,
                ClientMessage::SkillPointSpend { .. }
                    | ClientMessage::SkillReset { .. }
                    | ClientMessage::NpcWindowClose { .. }
            )
        })
        .collect()
}

#[test]
fn t_skc_03_spend_refusals_and_prediction() {
    let source = source("pages=3\nrebuild_keeps_page=false", &[], false, false, true);
    let spend = ClientMessage::SkillPointSpend { page: 1, points: 1 };
    let script = WorldScript::new(OWN)
        .at(0, points(SkillPointsReason::Enter, 0, &[]))
        .on_send(
            inject(100),
            [(0, points(SkillPointsReason::Gm, 3, &[(1, 1), (4, 7), (5, 2)]))],
        )
        .on_send(
            spend.clone(),
            [(
                5,
                points(SkillPointsReason::Refused, 3, &[(1, 1), (4, 7), (5, 2)]),
            )],
        )
        .on_send(inject(101), [(0, form(81))])
        .on_send(
            inject(102),
            [
                (0, form(0)),
                (
                    0,
                    ServerMessage::Death {
                        id: OWN,
                        killer: None,
                    },
                ),
            ],
        );
    let (mut front, mut clock, recording) = start(script, &source);
    open(&mut front, &mut clock);
    click(&mut front, &mut clock, "skills", "spend_1");
    notice(&front, "No free points", ERROR);
    deliver(&mut front, &mut clock, 100);
    for (page, text) in [
        (2, "No such page"),
        (3, "Wrong class"),
        (4, "Level cap"),
        (5, "Maximum"),
    ] {
        click(&mut front, &mut clock, "skills", &format!("spend_{page}"));
        notice(&front, text, ERROR);
    }
    assert_eq!(skill_requests(&recording), []);
    click(&mut front, &mut clock, "skills", "next");
    click(&mut front, &mut clock, "skills", "next");
    assert_eq!(text(&front, "skills", "page_number"), "3");
    assert!(!visible(&front, "slot_name_0"));
    click(&mut front, &mut clock, "skills", "spend_1");
    assert_eq!(skill_requests(&recording), std::slice::from_ref(&spend));
    assert_eq!(text(&front, "skills", "points_free"), "2");
    assert_eq!(text(&front, "skills", "page_points_1"), "2");
    run_until(&mut front, &mut clock, |front| {
        text(front, "skills", "points_free") == "3"
    });
    assert_eq!(text(&front, "skills", "page_number"), "3");
    assert_eq!(text(&front, "skills", "page_points_1"), "1");
    deliver(&mut front, &mut clock, 101);
    click(&mut front, &mut clock, "skills", "spend_1");
    assert_eq!(skill_requests(&recording), std::slice::from_ref(&spend));
    deliver(&mut front, &mut clock, 102);
    front.queue_action(ScreenAction::BoxAnswer {
        role: "hud.death.respawn_prompt".into(),
        answer: cs_ui::BoxAnswer::Ok,
        text: None,
    });
    clock.run(&mut front);
    click(&mut front, &mut clock, "skills", "spend_1");
    assert_eq!(skill_requests(&recording), [spend.clone(), spend]);
}

fn reset(query: bool, price: u64) -> ClientMessage {
    ClientMessage::SkillReset {
        npc: NPC,
        query,
        price,
    }
}

fn result(query: bool, code: SkillResetCode, price: u64) -> ServerMessage {
    ServerMessage::SkillResetResult {
        query,
        code,
        price,
        free: 5,
    }
}

fn menu() -> ServerMessage {
    ServerMessage::NpcMenu {
        npc: NPC,
        menu: 1,
        mall_shown: None,
    }
}

#[test]
fn nqp_033_menu_actions_event_quests_and_warp_list_send_the_choice_and_stat_reset_a_query() {
    let source = source("", &[], false, false, true);
    for action in ["event", "quests", "warp_list", "stat_reset"] {
        let script = WorldScript::new(OWN).on_send(inject(100), [(0, menu())]);
        let (mut front, mut clock, recording) =
            movement_session_from(script, &source, |content| skill_tables(content, action));
        deliver(&mut front, &mut clock, 100);
        assert!(shown(&front, "npc_menu"), "{action}");
        click(&mut front, &mut clock, "npc_menu", "choice");
        clock.run(&mut front);
        let sent: Vec<_> = recording
            .messages()
            .into_iter()
            .map(|entry| entry.message)
            .filter(|message| {
                matches!(
                    message,
                    ClientMessage::NpcMenuChoice { .. } | ClientMessage::StatReset { .. }
                )
            })
            .collect();
        let expected = if action == "stat_reset" {
            // StatReset (NQP-031) asks for a quote and keeps the menu.
            assert!(shown(&front, "npc_menu"), "{action}");
            ClientMessage::StatReset {
                npc: NPC,
                query: true,
                price: 0,
            }
        } else {
            ClientMessage::NpcMenuChoice {
                npc: NPC,
                menu: 1,
                choice: 0,
            }
        };
        assert_eq!(sent, [expected], "{action}");
    }
}

#[test]
fn t_skc_03_reset_bill_and_confirmation() {
    for bill in [true, false] {
        let source = source("", &[], false, bill, true);
        let mut script = WorldScript::new(OWN);
        for (index, code) in [
            SkillResetCode::Money,
            SkillResetCode::Nothing,
            SkillResetCode::NotAllowed,
        ]
        .into_iter()
        .enumerate()
        {
            script = script
                .on_send(inject(100 + index as u32), [(0, menu())])
                .on_send(reset(true, 0), [(0, result(true, code, 20))]);
        }
        for code in [103, 104] {
            script = script
                .on_send(inject(code), [(0, menu())])
                .on_send(reset(true, 0), [(0, result(true, SkillResetCode::Ok, 20))]);
        }
        script = script
            .on_send(
                reset(false, 20),
                [(0, result(false, SkillResetCode::PriceChanged, 25))],
            )
            .on_send(
                reset(false, 25),
                [
                    (0, points(SkillPointsReason::Reset, 5, &[])),
                    (0, result(false, SkillResetCode::Ok, 25)),
                ],
            );
        for (index, code) in [
            SkillResetCode::Money,
            SkillResetCode::Nothing,
            SkillResetCode::NotAllowed,
        ]
        .into_iter()
        .enumerate()
        {
            let price = 30 + index as u64;
            script = script
                .on_send(reset(true, 0), [(0, result(true, SkillResetCode::Ok, price))])
                .on_send(reset(false, price), [(0, result(false, code, price))]);
        }
        let (mut front, mut clock, recording) = start(script, &source);
        for (code, expected) in [
            (100, "Need 20"),
            (101, "Nothing to reset"),
            (102, "Reset refused"),
        ] {
            deliver(&mut front, &mut clock, code);
            click(&mut front, &mut clock, "npc_menu", "choice");
            clock.run(&mut front);
            notice(&front, expected, ERROR);
        }
        deliver(&mut front, &mut clock, 103);
        click(&mut front, &mut clock, "npc_menu", "choice");
        clock.run(&mut front);
        assert_quote(&front, bill, 20);
        assert_eq!(skill_requests(&recording), vec![reset(true, 0); 4]);
        notice(&front, "Reset refused", ERROR);
        tap(&mut front, &mut clock, KeyCode::Escape, Some(NamedKey::Escape));
        assert_eq!(skill_requests(&recording), vec![reset(true, 0); 4]);

        deliver(&mut front, &mut clock, 104);
        click(&mut front, &mut clock, "npc_menu", "choice");
        clock.run(&mut front);
        accept_quote(&mut front, &mut clock, bill);
        assert_quote(&front, bill, 25);
        notice(&front, "New price 25", ERROR);
        tap(&mut front, &mut clock, KeyCode::Enter, Some(NamedKey::Enter));
        notice(&front, "Reset done 25", u32::MAX);
        assert_eq!(
            skill_requests(&recording)
                .iter()
                .rev()
                .take(2)
                .cloned()
                .collect::<Vec<_>>(),
            [reset(false, 25), reset(false, 20)]
        );

        for (price, expected) in [(30, "Need 30"), (31, "Nothing to reset"), (32, "Reset refused")] {
            front.send_world(reset(true, 0)).unwrap();
            clock.run(&mut front);
            assert_quote(&front, bill, price);
            accept_quote(&mut front, &mut clock, bill);
            notice(&front, expected, ERROR);
        }
    }
}

fn assert_quote(front: &FrontRuntime, bill: bool, price: u64) {
    if bill {
        assert!(shown(front, "reset_bill"));
        assert_eq!(text(front, "reset_bill", "string_gold"), price.to_string());
    } else {
        let box_ = front.ui.messages.focused().unwrap().request();
        assert_eq!(box_.role, CONFIRM);
        assert_eq!(box_.style, BoxStyle::YesNo);
        assert_eq!(box_.text, format!("Reset for {price}?"));
    }
}

fn accept_quote(front: &mut FrontRuntime, clock: &mut FrameLoop, bill: bool) {
    if bill {
        click(front, clock, "reset_bill", "btn_ok");
        clock.run(front);
    } else {
        tap(front, clock, KeyCode::Enter, Some(NamedKey::Enter));
    }
}

#[test]
fn t_skc_03_reset_without_a_confirmation_string_uses_the_quote() {
    let source = source("", &[], false, false, false);
    let script = WorldScript::new(OWN)
        .on_send(inject(100), [(0, menu())])
        .on_send(reset(true, 0), [(0, result(true, SkillResetCode::Ok, 20))])
        .on_send(reset(false, 20), [(0, result(false, SkillResetCode::Ok, 20))]);
    let (mut front, mut clock, recording) = start(script, &source);
    deliver(&mut front, &mut clock, 100);
    click(&mut front, &mut clock, "npc_menu", "choice");
    clock.run(&mut front);
    assert!(front.ui.messages.focused().is_none());
    assert_eq!(skill_requests(&recording), [reset(true, 0), reset(false, 20)]);
    // The reset is sent at F8 of the frame that read the quote (ENG-094); its result arrives in the next frame.
    clock.run(&mut front);
    notice(&front, "Reset done 20", u32::MAX);
}
