use super::*;

const SKILL_ICON: &str = "icons/skill-fixture.ktx2";
const MOUSE_A: &str = "icons/mouse-a.ktx2";
const MOUSE_B: &str = "icons/mouse-b.ktx2";
const SOURCE_WINDOW: &str = "skills";
const BAR: &str = "hotkeys";
const TREE: u32 = 1;
const SKILL: u32 = 30;
const SECOND: u32 = 31;
const FIXED: u32 = 32;
const CLASS_ONLY: u32 = 33;
const POINTS: u32 = 34;
const FAMILIAR: u32 = 35;
const NO_QUEUE: u32 = 36;
const REPLACEMENT: u32 = 37;
const COOLDOWN: u32 = 38;
const TEXT: &str = "kind='text'\nfont={role='default',size=12}";

fn hotbar_source() -> cs_profile::MemorySource {
    use cs_profile::ProfileSource;

    let mut source = fixture::source(false, false).unwrap();
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    for (name, place, controls) in [
        (SOURCE_WINDOW, "right", skill_window()),
        (BAR, "top-left", bar_layout()),
        ("inventory", "centre", layout_source("[0,0,175,140]", "")),
        ("exit_menu", "centre", layout_source("[0,0,140,55]", "")),
    ] {
        let asset = format!("ui/{name}.cslayout");
        let place = if place == "centre" {
            "'centre'".into()
        } else {
            format!("{{anchor={{edge='{place}'}}}}")
        };
        registry += &format!("[{name}]\nlayout='{asset}'\nplace={place}\n");
        source.insert(asset, layout::write(&controls).unwrap());
    }
    source.insert(layout::registry::ASSET_ID, registry);
    source.insert(
        cs_profile::MANIFEST_ID,
        r#"
name='skill-hotbar-test'
version='1.0.0'
profile_api='3.0'
[parts]
values=['skills']
rules=['skill_known']
"#,
    );
    source.insert(
        "profile/rules/hotbar.luau",
        r#"
return { skill_known = function(character, skill)
    if skill.id == 30 then return character.class == 1 or character.class == 2 end
    if skill.id == 33 then return character.class == 1 end
    if skill.id == 34 then return (character.skill_pages['1'] or 0) >= 2 end
    return skill.id ~= 31 or character.level >= 7
end }
"#,
    );
    source.insert(
        "strings/en/skills.toml",
        r#"
"skills.class.offer" = "Change class?"
"skills.fixture" = "Fixture Skill"
"skills.fixture.description" = "Uses a reagent"
"skills.tooltip.drag" = "{name}: {description}"
"#,
    );
    source.insert("profile/skills.toml", format!(r#"
queue_classes = [1]

[window]
slots = 9
slot_area_kind = 'skills'

[hotkeys]
mouse_frames = ['{MOUSE_A}', '{MOUSE_B}']
mouse_frame_time = 0.19
mouse_alpha = 0.5
count_effect = 'none'

[hotkeys.window]
start_layout = 1
layout_button = 'cycle'
page_up = 'prev'
page_down = 'next'
ids = {{cycle='change'}}
layouts = [
    {{group='layout_a', slots=['slot_0','slot_1','slot_2','slot_3'], icons=[], names=['slot_0'], counts=['count'], page='page'}},
    {{group='layout_b', slots=['slot_0','slot_1','slot_2','slot_3'], icons=[], names=['slot_0'], counts=['count'], page='page'}}
]
"#));
    source.insert(cs_profile::engine::controls::CONTROLS_FILE, "[hotkeys]\npages=3");
    source.insert(
        cs_profile::engine::controls::BINDINGS_FILE,
        r#"
[[bind]]
action='window:skills'
keys=['KeyK']
[[bind]]
action='window:inventory'
keys=['KeyI']
[[bind]]
action='hotkey:1'
keys=['Digit1']
[[bind]]
action='hotkey:2'
keys=['Digit2']
[[bind]]
action='hotkey:3'
keys=['Digit3']
[[bind]]
action='hotkey:4'
keys=['Digit4']
[[bind]]
action='target_nearest_enemy'
keys=['KeyZ']
[[bind]]
action='auto_attack'
keys=['KeyR']
"#,
    );
    source.insert(
        cs_profile::engine::items_ui::FILE,
        "[iwn]\narea_kinds=[{kind='items_bag',role='inv',area='bag',count_offset=20}]",
    );
    source.insert(
        "strings/en/items.toml",
        r#"
"items.cannot_equip" = "Cannot equip"
"items.destroy_confirm" = "Destroy this item?"
"items.count.quantity" = "Quantity"
"items.fixture" = "Fixture item"
"#,
    );
    for asset in [SKILL_ICON, MOUSE_A, MOUSE_B] {
        source.insert(asset, Vec::new());
    }
    source
}

/// [`hotbar_source`] with `settings` added to its skills file.
fn hotbar_source_with(settings: &str) -> cs_profile::MemorySource {
    use cs_profile::ProfileSource;

    let mut source = hotbar_source();
    let skills = String::from_utf8(source.read("profile/skills.toml", 32768).unwrap()).unwrap();
    source.insert(
        "profile/skills.toml",
        skills.replace(
            "queue_classes = [1]\n",
            &format!("queue_classes = [1]\n{settings}\n"),
        ),
    );
    source
}

fn skill_window() -> layout::Layout {
    let mut children = node("root.children", "tab_0", "[5,27,55,47]", "kind='button'");
    for i in 0..9 {
        let x = 5 + i * 24;
        children += &node(
            "root.children",
            &format!("slot_{i}"),
            &format!("[{x},5,{},25]", x + if i == 1 { 17 } else { 20 }),
            "kind='area'\narea_kind='skills'",
        );
    }
    layout_source("[0,0,230,50]", &children)
}

fn bar_layout() -> layout::Layout {
    let mut children = String::new();
    for group in ["layout_a", "layout_b"] {
        children += &node("root.children", group, "[0,0,220,50]", "kind=\'window\'");
        for i in 0..4 {
            let x = 5 + i * 24;
            children += &node(
                "root.children.children",
                &format!("slot_{i}"),
                &format!("[{x},5,{},25]", x + if i == 1 { 17 } else { 20 }),
                "kind='area'\narea_kind='hotkey'",
            );
        }
        for (id, rect, kind) in [
            ("slot_0", "[5,29,90,45]", TEXT),
            ("count", "[5,5,25,25]", TEXT),
            ("page", "[186,5,209,25]", TEXT),
            ("prev", "[110,5,129,25]", "kind='button'"),
            ("next", "[138,5,157,25]", "kind='button'"),
            ("change", "[163,5,182,25]", "kind='button'"),
        ] {
            children += &node("root.children.children", id, rect, kind);
        }
    }
    layout_source("[0,0,220,50]", &children)
}

fn hotbar_tables(content: &mut FrontContent) {
    fixture_tables(content);
    fixture_layouts(content);
    let inventory = content.layouts.remove("ui/item-test.cslayout").unwrap();
    content.layouts.insert("ui/inventory.cslayout".into(), inventory);
    npc_templates(content);

    let engine = engine_tables().unwrap();
    let mut trees = cs_formats::table::TableBuilder::new(engine.get("skill_trees").unwrap());
    let tree = RowInput::<()>::new(())
        .with("id", TREE)
        .with("label", "skills.fixture");
    assert!(trees.push_row(tree));
    content.tables.insert(
        "skill_trees".into(),
        cs_formats::table::Table::from_bytes(trees.finish(&cs_formats::table::NoResolver).unwrap().bytes())
            .unwrap(),
    );

    let mut table = cs_formats::table::TableBuilder::new(engine.get("skills").unwrap());
    for id in SKILL..=COOLDOWN {
        let mut row = RowInput::new(())
            .with("id", id)
            .with("tree", TREE)
            .with("order", id - SKILL)
            .with("name", "skills.fixture")
            .with("description", "skills.fixture.description")
            .with("icon", SKILL_ICON)
            .with("aim", "self")
            .with("affects", "self");
        row = match id {
            SKILL => row
                .with("item", 100_u32)
                .with("item_count", 5_u16)
                .with("classes", vec![77_u16]),
            FIXED => row.with("flags", vec!["fixed"]),
            CLASS_ONLY => row.with("classes", vec![1_u16]),
            POINTS => row.with("page", 1_u8).with("required", 2_u16),
            FAMILIAR => row.with("caster", "familiar"),
            NO_QUEUE => row.with("flags", vec!["no_queue"]),
            COOLDOWN => row.with("cooldown_group", 4_u16),
            _ => row,
        };
        assert!(table.push_row(row));
    }
    content.tables.insert(
        "skills".into(),
        cs_formats::table::Table::from_bytes(table.finish(&cs_formats::table::NoResolver).unwrap().bytes())
            .unwrap(),
    );
}

fn start_bar(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording, tempfile::TempDir) {
    start_bar_from(script, &hotbar_source())
}

fn start_bar_from(
    script: WorldScript,
    source: &cs_profile::MemorySource,
) -> (FrontRuntime, FrameLoop, Recording, tempfile::TempDir) {
    start_bar_with_store(script, source, |_| {})
}

fn start_bar_with_store(
    script: WorldScript,
    source: &cs_profile::MemorySource,
    prepare: impl FnOnce(&mut cs_client::settings::store::SettingsStore),
) -> (FrontRuntime, FrameLoop, Recording, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (front, clock, log) = start_bar_in(script, source, dir.path(), prepare);
    (front, clock, log, dir)
}

/// A client started on the settings folder `dir`, in the world.
fn start_bar_in(
    script: WorldScript,
    source: &cs_profile::MemorySource,
    dir: &std::path::Path,
    prepare: impl FnOnce(&mut cs_client::settings::store::SettingsStore),
) -> (FrontRuntime, FrameLoop, Recording) {
    start_bar_with_tables(script, source, dir, prepare, |_| {})
}

/// [`start_bar_in`] with `tables` run on the content after the bar's own tables.
fn start_bar_with_tables(
    script: WorldScript,
    source: &cs_profile::MemorySource,
    dir: &std::path::Path,
    prepare: impl FnOnce(&mut cs_client::settings::store::SettingsStore),
    tables_hook: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let (items, _) = cs_engine::assets::load_item_profile(source, &schema, &tables).unwrap();
    let profile = items.profile().clone();
    let mut content = FrontContent::load(profile.clone(), source).unwrap();
    hotbar_tables(&mut content);
    tables_hook(&mut content);
    let port = stub(script, "");
    let log = port.world_recording();
    let mut front = FrontRuntime::new(
        FrontOptions {
            loading_wait: Duration::ZERO,
            startup: StartupChecks {
                developer: true,
                ..FrontOptions::default().startup
            },
            ..FrontOptions::default()
        },
        Profile::defaults(&schema, &tables),
        Ok(content),
        Box::new(port),
    )
    .unwrap();
    let mut store = cs_client::settings::store::SettingsStore::open(dir, &profile, true).unwrap();
    prepare(&mut store);
    front.install_settings_store(store);
    let mut clock = FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
        true,
    );
    enter_stub_world(&mut front, &mut clock);
    front.settings_store().wait_for_worker().unwrap();
    clock.run(&mut front);
    (front, clock, log)
}

fn open_skills(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    key(front, KeyCode::KeyK, true);
    clock.run(front);
    key(front, KeyCode::KeyK, false);
    clock.run(front);
}

fn group_node(front: &FrontRuntime, group: &str, id: &str) -> cs_ui::NodeId {
    let tree = window_tree(front, BAR);
    let group = tree.node(tree.find([group]).unwrap()).unwrap();
    group
        .children()
        .iter()
        .copied()
        .find(|&node| {
            let node = tree.node(node).unwrap();
            node.control_id == id
                && (!id.starts_with("slot_") || matches!(node.kind, layout::NodeKind::Area { .. }))
        })
        .unwrap()
}

fn group_point(front: &FrontRuntime, group: &str, id: &str) -> CursorPosition {
    let [l, t, r, b] = window_tree(front, BAR)
        .node(group_node(front, group, id))
        .unwrap()
        .rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

fn bar_text<'a>(front: &'a FrontRuntime, group: &str, id: &str) -> &'a str {
    window_tree(front, BAR)
        .node(group_node(front, group, id))
        .unwrap()
        .text
        .as_deref()
        .unwrap()
}

fn left(front: &mut FrontRuntime, clock: &mut FrameLoop, from: CursorPosition, to: CursorPosition) {
    mouse(front, clock, MouseButton::Left, ButtonState::Pressed, from);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, to);
}

fn right(front: &mut FrontRuntime, clock: &mut FrameLoop, point: CursorPosition) {
    mouse(front, clock, MouseButton::Right, ButtonState::Pressed, point);
    mouse(front, clock, MouseButton::Right, ButtonState::Released, point);
}

fn place_by_right_click(front: &mut FrontRuntime, clock: &mut FrameLoop, index: u32) {
    let from = point(front, SOURCE_WINDOW, &format!("slot_{index}"));
    right(front, clock, from);
}

fn saved(front: &mut FrontRuntime) -> Vec<String> {
    front
        .settings_store()
        .effective("state.hotkeys")
        .unwrap()
        .value
        .as_array()
        .unwrap()
        .iter()
        .map(|slot| slot["ref"].as_str().unwrap().to_owned())
        .collect()
}

fn set_frames(front: &mut FrontRuntime) -> Vec<(String, u32)> {
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    draw.quads
        .into_iter()
        .filter_map(|quad| {
            let asset = quad.texture.asset_id()?;
            ([MOUSE_A, MOUSE_B, SKILL_ICON].contains(&asset)).then(|| (asset.to_owned(), quad.colour))
        })
        .collect()
}

fn cast(seq: u16, skill: u32) -> ClientMessage {
    ClientMessage::SkillCast {
        seq,
        skill,
        target: None,
        point: None,
        power: None,
        status: None,
        familiar: None,
    }
}

fn skill_requests(log: &Recording) -> Vec<ClientMessage> {
    log.messages()
        .into_iter()
        .map(|message| message.message)
        .filter(|message| matches!(message, ClientMessage::SkillCast { .. }))
        .collect()
}

#[test]
fn t_skc_030_places_and_drags_skills_at_first_slot_size() {
    let (mut front, mut clock, _, _dir) = start_bar(WorldScript::new(OWN));
    let assert_icon = |front: &mut FrontRuntime, slot| {
        let node = group_node(front, "layout_b", slot);
        let rect = window_tree(front, BAR).node(node).unwrap().rect;
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        assert!(draw.quads.iter().any(|quad| {
            quad.texture.asset_id() == Some(SKILL_ICON) && quad.rect == rect.map(|coord| coord as f32)
        }));
    };

    open_skills(&mut front, &mut clock);
    assert!(saved(&mut front).is_empty());
    place_by_right_click(&mut front, &mut clock, 0);
    assert_eq!(saved(&mut front), ["skill:30"]);
    assert_icon(&mut front, "slot_0");

    let source = point(&front, SOURCE_WINDOW, "slot_1");
    let destination = group_point(&front, "layout_b", "slot_1");
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        source,
    );
    front.queue_input(InputEvent::CursorMoved(destination));
    clock.run(&mut front);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let icon = draw
        .quads
        .iter()
        .rfind(|quad| quad.texture.asset_id() == Some(SKILL_ICON))
        .unwrap();
    let (x, y) = (destination.x as f32, destination.y as f32);
    assert_eq!(icon.rect, [x - 10.0, y - 10.0, x + 10.0, y + 10.0]);
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        destination,
    );
    assert_eq!(saved(&mut front), ["skill:30", "skill:31"]);
    assert_icon(&mut front, "slot_1");
}

#[test]
fn t_skc_04_place_count_mouse_and_validate_mixed_slots() {
    use cs_client::session::messages::{SkillPagePoints, SkillPointsReason, SkillResetCode};

    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                0,
                0,
                20,
                vec![(at(BAG, 0), stack(100, 3)), (at(WORN, 0), stack(100, 5))],
            ),
        )
        .at(
            0,
            ServerMessage::SkillPoints {
                reason: SkillPointsReason::Enter,
                free: 0,
                pages: vec![SkillPagePoints { page: 1, points: 2 }],
            },
        )
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(0, ServerMessage::ClassChanged { id: OTHER, class: 2 })],
        )
        .on_send(
            ClientMessage::Emote { action: 2 },
            [(0, ServerMessage::ClassChanged { id: OWN, class: 2 })],
        )
        .on_send(
            ClientMessage::Emote { action: 3 },
            [(
                0,
                ServerMessage::SkillResetResult {
                    query: true,
                    code: SkillResetCode::Ok,
                    price: 10,
                    free: 0,
                },
            )],
        )
        .on_send(
            ClientMessage::Emote { action: 4 },
            [(
                0,
                ServerMessage::SkillResetResult {
                    query: false,
                    code: SkillResetCode::Ok,
                    price: 10,
                    free: 2,
                },
            )],
        )
        .on_send(
            cast(1, SKILL),
            [(
                0,
                ServerMessage::SkillFire {
                    caster: OWN,
                    cast: 1,
                    skill: SKILL,
                    target: None,
                    point: None,
                    item: None,
                    landing: 0.,
                    seq: Some(1),
                    cooldown: None,
                },
            )],
        );
    let (mut front, mut clock, log, _dir) = start_bar(script);
    open_skills(&mut front, &mut clock);
    let slot = group_point(&front, "layout_b", "slot_0");
    let source = point(&front, SOURCE_WINDOW, "slot_0");
    let outside = CursorPosition { x: 500.0, y: 500.0 };
    left(&mut front, &mut clock, source, outside);
    assert!(saved(&mut front).is_empty());
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        source,
    );
    assert!(set_frames(&mut front).contains(&(SKILL_ICON.into(), u32::MAX)));
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        slot,
    );
    assert_eq!(saved(&mut front), ["skill:30"]);
    // SKC-032, IWN-091 (Q-1756): the default `total` counts the non-worn places: the bag's 3, not the worn 5.
    assert_eq!(bar_text(&front, "layout_b", "count"), "3");
    let area = group_node(&front, "layout_b", "slot_0");
    let name_text = |front: &FrontRuntime| {
        let tree = window_tree(front, BAR);
        let node = tree.find(["layout_b", "slot_0"]).unwrap();
        tree.node(node).unwrap().text.clone().unwrap_or_default()
    };
    assert_eq!(window_tree(&front, BAR).node(area).unwrap().tooltip, None);
    assert_eq!(name_text(&front), "Fixture Skill");
    front.queue_input(InputEvent::CursorMoved(outside));
    clock.run(&mut front);
    assert_eq!(name_text(&front), "");

    left(&mut front, &mut clock, slot, slot);
    assert_eq!(skill_requests(&log), [cast(1, SKILL)]);
    right(&mut front, &mut clock, slot);
    assert!(set_frames(&mut front).contains(&(MOUSE_A.into(), 0x80ff_ffff)));
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert!(set_frames(&mut front).contains(&(MOUSE_B.into(), 0x80ff_ffff)));

    right(&mut front, &mut clock, outside);
    right(&mut front, &mut clock, outside);
    assert_eq!(skill_requests(&log), [cast(1, SKILL), cast(2, SKILL)]);

    let fixed = point(&front, SOURCE_WINDOW, "slot_2");
    left(&mut front, &mut clock, fixed, slot);
    // The fixed skill occupies slot 2. The familiar skill is filtered out, leaving slot 8 empty.
    for index in [2, 8] {
        place_by_right_click(&mut front, &mut clock, index);
    }
    assert_eq!(saved(&mut front), ["skill:30"]);
    place_by_right_click(&mut front, &mut clock, 3);
    place_by_right_click(&mut front, &mut clock, 4);

    open(&mut front, &mut clock);
    let bag = point(&front, "inventory", "bag0");
    let bar = group_point(&front, "layout_b", "slot_3");
    left(&mut front, &mut clock, bag, bar);
    assert_eq!(
        saved(&mut front),
        ["skill:30", "skill:33", "skill:34", "item:100"]
    );

    for (action, expected) in [
        (1, &["skill:30", "skill:33", "skill:34", "item:100"][..]),
        (2, &["skill:30", "skill:34", "item:100"]),
        (3, &["skill:30", "skill:34", "item:100"]),
        (4, &["skill:30", "item:100"]),
    ] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        clock.run(&mut front);
        assert_eq!(saved(&mut front), expected);
    }
}

/// T-SKC-04 (SKC-035; Q-2385): with the bow's `skills.auto_attack` row matching (kind 7 in the left hand), skills
/// pressed during the second skill's cast are queued one at a time, the latest eligible one replacing the last: the
/// second skill itself is not queued again, the `no_queue` skill and the one cooling down are refused, and the latest
/// is triggered when the cast ends.
#[test]
fn t_skc_04_keeps_only_the_latest_eligible_queued_main_skill() {
    use cs_client::session::messages::{CooldownEntry, CooldownKey};
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 2.0, 2, 0))
        .at(0, target_equipment(&[(9, 500)]))
        .at(
            0,
            ServerMessage::Cooldowns {
                full: true,
                entries: vec![CooldownEntry {
                    key: CooldownKey::Group,
                    id: 4,
                    remaining: 15.,
                    total: 15.,
                }],
            },
        )
        .on_send(
            cast(1, SECOND),
            [
                (
                    0,
                    ServerMessage::SkillCastStart {
                        caster: OWN,
                        cast: 1,
                        skill: SECOND,
                        target: None,
                        point: None,
                        cast_time: 2.,
                        seq: Some(1),
                    },
                ),
                (
                    60,
                    ServerMessage::SkillFire {
                        caster: OWN,
                        cast: 1,
                        seq: Some(1),
                        skill: SECOND,
                        target: None,
                        point: None,
                        item: None,
                        landing: 0.,
                        cooldown: None,
                    },
                ),
            ],
        );
    let source = hotbar_source_with("auto_attack = [{classes=[1], weapon_kinds=[7], hand='left', skill=17}]");
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, log) =
        start_bar_with_tables(script, &source, dir.path(), |_| {}, targeting_items);
    open_skills(&mut front, &mut clock);
    // Familiar skills are omitted, so the entries after POINTS start at slot 5.
    for index in [1, 6, 5, 7] {
        place_by_right_click(&mut front, &mut clock, index);
    }
    assert_eq!(
        saved(&mut front),
        ["skill:31", "skill:37", "skill:36", "skill:38"]
    );
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    for key in [
        KeyCode::Digit1,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
    ] {
        press_target(&mut front, &mut clock, &mut picks, key);
    }
    assert_eq!(skill_requests(&log), [cast(1, SECOND)]);
    for _ in 0..48 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    assert_eq!(skill_requests(&log), [cast(1, SECOND), cast(2, REPLACEMENT)]);
}

/// T-SKC-06 (SKC-057, SKC-050, SKS-039, SKS-041; Q-2384): under `busy_through_action`, an item's cast is cancelled
/// like any other, also while its request is unanswered. In the `behind` view with auto-attack on against the monster,
/// the first slot's item 101 names skill 39, which has a 1 s cast time; its `ItemUse` is answered only 15 ticks later.
/// R switching auto-attack off before any answer releases the cast lock on that frame and sends one `SkillCancel`.
/// The late `SkillCastStart` and the server's `SkillInterrupted { cancelled }` present nothing and lock nothing again,
/// and a further main trigger is accepted.
#[test]
fn skc_057_q_2384_r_off_cancels_an_item_cast_still_in_its_request() {
    use cs_client::{session::skills::SkillInterruptedReason, skills::cast::CastVisual};
    const USE_ITEM: u32 = 101;
    const TIMED: u32 = 39;
    let use_item = ClientMessage::ItemUse {
        seq: 0,
        at: at(BAG, 0),
        serial: u64::from(USE_ITEM),
        target: None,
        point: None,
        status: None,
    };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 2.0, 2, 0))
        .at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(USE_ITEM, 2))]))
        .on_send(
            use_item.clone(),
            [
                (
                    15,
                    ServerMessage::SkillCastStart {
                        caster: OWN,
                        cast: 60,
                        skill: TIMED,
                        target: None,
                        point: None,
                        cast_time: 1.0,
                        seq: None,
                    },
                ),
                (
                    15,
                    ServerMessage::ItemResult {
                        seq: 0,
                        code: ItemCode::Ok,
                        detail: None,
                    },
                ),
            ],
        )
        .on_send(
            ClientMessage::SkillCancel,
            [(
                15,
                ServerMessage::SkillInterrupted {
                    caster: OWN,
                    cast: 60,
                    reason: SkillInterruptedReason::Cancelled,
                },
            )],
        );
    let mut source = hotbar_source_with("busy_through_action = true");
    source.insert(
        cs_profile::engine::controls::CONTROLS_FILE,
        "[camera]\nstart_view='behind'\n[hotkeys]\npages=3",
    );
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, log) = start_bar_with_tables(
        script,
        &source,
        dir.path(),
        |store| {
            store.login_ok(1).unwrap();
            store.select_character(1, 42).unwrap();
            store.wait_for_worker().unwrap();
            let mut values: toml::Table =
                format!("slots = [{{ layout=1, page=0, slot=0, ref=\"item:{USE_ITEM}\" }}]")
                    .parse()
                    .unwrap();
            store
                .commit("state.hotkeys", values.remove("slots").unwrap())
                .unwrap();
        },
        |content| {
            let engine = engine_tables().unwrap();
            let mut items = cs_formats::table::TableBuilder::new(engine.get("items").unwrap());
            assert!(
                items.push_row(
                    RowInput::new(())
                        .with("id", USE_ITEM)
                        .with("name", "items.fixture")
                        .with("category", "other")
                        .with("stack_max", 50_u32)
                        .with("icon", ICON)
                        .with("use_skill", TIMED)
                )
            );
            content.tables.insert(
                "items".into(),
                cs_formats::table::Table::from_bytes(
                    items.finish(&cs_formats::table::NoResolver).unwrap().bytes(),
                )
                .unwrap(),
            );
            let mut skills = cs_formats::table::TableBuilder::new(engine.get("skills").unwrap());
            for (id, cast_time) in [(REPLACEMENT, 0.0), (TIMED, 1.0)] {
                assert!(
                    skills.push_row(
                        RowInput::new(())
                            .with("id", id)
                            .with("name", "skills.fixture")
                            .with("icon", SKILL_ICON)
                            .with("aim", "self")
                            .with("affects", "self")
                            .with("cast_time", cast_time)
                    )
                );
            }
            content.tables.insert(
                "skills".into(),
                cs_formats::table::Table::from_bytes(
                    skills.finish(&cs_formats::table::NoResolver).unwrap().bytes(),
                )
                .unwrap(),
            );
        },
    );
    let locked = |front: &FrontRuntime| front.world_controls().unwrap().mover.locks.casting;
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    press_target(&mut front, &mut clock, &mut picks, KeyCode::Digit1);
    let item_uses: Vec<_> = log
        .messages()
        .into_iter()
        .filter(|entry| matches!(entry.message, ClientMessage::ItemUse { .. }))
        .map(|entry| entry.message)
        .collect();
    assert_eq!(item_uses, [use_item]);
    assert!(locked(&front), "the item's request holds the cast lock");
    front.take_skill_visuals();
    let sent = log.messages().len();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(!front.world_auto_attack());
    assert!(!locked(&front), "going off failed the item's cast in its request");
    let cancels = log
        .messages()
        .into_iter()
        .skip(sent)
        .filter(|entry| entry.message == ClientMessage::SkillCancel)
        .count();
    assert_eq!(cancels, 1);
    let mut visuals = Vec::new();
    for frame in 0..30 {
        target_step(&mut front, &mut clock, &mut picks);
        visuals.extend(front.take_skill_visuals());
        assert!(!locked(&front), "frame {frame}: the late answer locks nothing");
    }
    assert!(
        !visuals
            .iter()
            .any(|visual| matches!(visual, CastVisual::Fire(_) | CastVisual::Prepare { .. })),
        "the cancelled cast presents nothing: {visuals:?}"
    );
    assert!(skill_requests(&log).is_empty());
    front.request_cast(REPLACEMENT, None);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(
        skill_requests(&log),
        [cast(1, REPLACEMENT)],
        "a further trigger is accepted"
    );
}

#[test]
fn t_skc_09_class_hotkey_policies_across_layouts_and_pages() {
    use cs_profile::ProfileSource;

    for (policy, expected) in [
        ("keep", &["skill:33", "skill:30", "skill:33", "item:100"][..]),
        ("validate", &["skill:30", "item:100"]),
        ("clear", &["item:100"]),
    ] {
        let mut source = hotbar_source();
        let config = String::from_utf8(source.read("profile/skills.toml", 32768).unwrap()).unwrap();
        // Use the built-in policy in the validate case.
        if policy != "validate" {
            source.insert(
                "profile/skills.toml",
                format!("class_change_hotkeys='{policy}'\n{config}"),
            );
        }
        let changed = ClientMessage::Emote { action: 1 };
        let script = WorldScript::new(OWN)
            .at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(100, 3))]))
            .on_send(
                changed.clone(),
                [(0, ServerMessage::ClassChanged { id: OWN, class: 2 })],
            );
        let (mut front, mut clock, _, _dir) = start_bar_from(script, &source);
        open_skills(&mut front, &mut clock);
        place_by_right_click(&mut front, &mut clock, 0);
        place_by_right_click(&mut front, &mut clock, 3);
        open(&mut front, &mut clock);
        let bag = point(&front, "inventory", "bag0");
        let bar = group_point(&front, "layout_b", "slot_2");
        left(&mut front, &mut clock, bag, bar);
        let change = group_point(&front, "layout_b", "change");
        left(&mut front, &mut clock, change, change);
        let next = group_point(&front, "layout_a", "next");
        left(&mut front, &mut clock, next, next);
        assert_eq!(bar_text(&front, "layout_a", "page"), "2");
        place_by_right_click(&mut front, &mut clock, 3);
        assert_eq!(
            saved(&mut front),
            ["skill:33", "skill:30", "skill:33", "item:100"]
        );

        front.send_world(changed).unwrap();
        clock.run(&mut front);
        assert_eq!(saved(&mut front), expected, "{policy}");
    }
}

#[test]
fn t_skc_09_class_change_before_hotkey_restore_clears_saved_skills() {
    use cs_profile::ProfileSource;

    let mut source = hotbar_source();
    let config = String::from_utf8(source.read("profile/skills.toml", 32768).unwrap()).unwrap();
    source.insert(
        "profile/skills.toml",
        format!("class_change_hotkeys='clear'\n{config}"),
    );
    let script = WorldScript::new(OWN).at(0, ServerMessage::ClassChanged { id: OWN, class: 2 });
    let (mut front, _, _, _dir) = start_bar_with_store(script, &source, |store| {
        store.login_ok(1).unwrap();
        store.select_character(1, 42).unwrap();
        store.wait_for_worker().unwrap();
        let mut values: toml::Table = r#"
slots = [
  { layout=0, page=1, slot=0, ref="skill:30" },
  { layout=1, page=0, slot=1, ref="item:100" },
]
"#
        .parse()
        .unwrap();
        store
            .commit("state.hotkeys", values.remove("slots").unwrap())
            .unwrap();
    });
    assert_eq!(saved(&mut front), ["item:100"]);
}

#[test]
fn t_skc_11_layout_cycles_pages_stop_and_relog_restores_choice() {
    let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(100, 8))]));
    let (mut front, mut clock, _, _dir) = start_bar(script);
    let click = |front: &mut FrontRuntime, clock: &mut FrameLoop, group, id| {
        let point = group_point(front, group, id);
        left(front, clock, point, point);
    };
    let shown = |front: &FrontRuntime, (visible, hidden)| {
        let tree = window_tree(front, BAR);
        assert!(
            tree.is_visible(tree.find([visible]).unwrap()),
            "expected {visible} to be the active layout"
        );
        assert!(!tree.is_visible(tree.find([hidden]).unwrap()));
    };
    shown(&front, ("layout_b", "layout_a"));
    click(&mut front, &mut clock, "layout_b", "prev");
    assert_eq!(bar_text(&front, "layout_b", "page"), "1");
    click(&mut front, &mut clock, "layout_b", "change");
    shown(&front, ("layout_a", "layout_b"));
    for expected in ["2", "3", "3"] {
        click(&mut front, &mut clock, "layout_a", "next");
        assert_eq!(bar_text(&front, "layout_a", "page"), expected);
    }
    click(&mut front, &mut clock, "layout_a", "change");
    shown(&front, ("layout_b", "layout_a"));
    for expected in ["2", "1", "1"] {
        click(&mut front, &mut clock, "layout_b", "prev");
        assert_eq!(bar_text(&front, "layout_b", "page"), expected);
    }
    click(&mut front, &mut clock, "layout_b", "change");
    shown(&front, ("layout_a", "layout_b"));
    assert_eq!(
        front
            .settings_store()
            .effective("state.hotkeys_layout")
            .unwrap()
            .value
            .as_integer(),
        Some(0)
    );
    open_skills(&mut front, &mut clock);
    place_by_right_click(&mut front, &mut clock, 1);
    open(&mut front, &mut clock);
    let bag = point(&front, "inventory", "bag0");
    let slot = group_point(&front, "layout_a", "slot_1");
    left(&mut front, &mut clock, bag, slot);
    let stored = front
        .settings_store()
        .effective("state.hotkeys")
        .unwrap()
        .value
        .clone();
    let mut records = stored.as_array().unwrap().clone();
    for (slot, value) in [(2, "skill:35"), (3, "skill:999")] {
        records.push(toml::Value::Table(toml::Table::from_iter([
            ("layout".into(), toml::Value::Integer(0)),
            ("page".into(), toml::Value::Integer(0)),
            ("slot".into(), toml::Value::Integer(slot)),
            ("ref".into(), toml::Value::String(value.into())),
        ])));
    }
    front
        .settings_store()
        .commit("state.hotkeys", toml::Value::Array(records))
        .unwrap();
    front.queue_action(ScreenAction::ExitMenuOpen);
    clock.run(&mut front);
    front.queue_action(ScreenAction::ExitMenuReturnToCharacterSelect);
    run_until(&mut front, &mut clock, |front| {
        front.screen() == Screen::CharacterSelect
    });
    front.queue_action(ScreenAction::SelectStart);
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
    front.settings_store().wait_for_worker().unwrap();
    clock.run(&mut front);
    shown(&front, ("layout_a", "layout_b"));
    assert_eq!(bar_text(&front, "layout_a", "page"), "1");
    assert_eq!(saved(&mut front), ["skill:31", "item:100"]);
}

/// SKC-032 (Q-2022): with `hotkeys.slot_tooltip = "name_description"` every filled slot carries the UIS-040 tooltip
/// `[name] description` (the skill's, for an item's use-skill too) in `hotkeys.slot_tooltip_colour`: a skill and an
/// item's use-skill restored at login, a skill dropped on the slot with the name text, which still shows the name,
/// and an item's use-skill dropped from the bag. Resting over a slot makes it the hover tooltip; an emptied slot loses
/// it again.
#[test]
fn skc_032_q2022_restored_and_dropped_slots_carry_name_and_description() {
    use cs_profile::ProfileSource;

    const USE_ITEM: u32 = 101;
    const COLOUR: u32 = 0xff11_aa33;
    const TOOLTIP: &str = "[Fixture Skill] Uses a reagent";
    let mut source = hotbar_source();
    let skills = String::from_utf8(source.read("profile/skills.toml", 32768).unwrap()).unwrap();
    source.insert(
        "profile/skills.toml",
        skills.replace(
            "count_effect = 'none'",
            &format!(
                "count_effect = 'none'\nslot_tooltip = 'name_description'\nslot_tooltip_colour = {COLOUR}"
            ),
        ),
    );
    let items_file = cs_profile::engine::items_ui::FILE;
    let items = String::from_utf8(source.read(items_file, 32768).unwrap()).unwrap();
    source.insert(items_file, format!("{items}\n[hotkeys]\nitem_mode='use_skill'\n"));
    let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(USE_ITEM, 2))]));
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, _) = start_bar_with_tables(
        script,
        &source,
        dir.path(),
        |store| {
            store.login_ok(1).unwrap();
            store.select_character(1, 42).unwrap();
            store.wait_for_worker().unwrap();
            let mut values: toml::Table = format!(
                "slots = [{{ layout=1, page=0, slot=1, ref=\"skill:{SKILL}\" }}, \
                 {{ layout=1, page=0, slot=2, ref=\"item:{USE_ITEM}\" }}]"
            )
            .parse()
            .unwrap();
            store
                .commit("state.hotkeys", values.remove("slots").unwrap())
                .unwrap();
        },
        |content| {
            // Item 101's use-skill is the second skill; item 100 stays as the shared fixture has it.
            let engine = engine_tables().unwrap();
            let mut builder = cs_formats::table::TableBuilder::new(engine.get("items").unwrap());
            for (id, skill) in [(100_u32, None), (USE_ITEM, Some(SECOND))] {
                let mut row = RowInput::new(())
                    .with("id", id)
                    .with("name", "items.fixture")
                    .with("category", "other")
                    .with("stack_max", 50_u32)
                    .with("durability_max", 10_u32)
                    .with("price", 80_u32)
                    .with("icon", ICON);
                if let Some(skill) = skill {
                    row = row.with("use_skill", skill);
                }
                assert!(builder.push_row(row));
            }
            content.tables.insert(
                "items".into(),
                cs_formats::table::Table::from_bytes(
                    builder.finish(&cs_formats::table::NoResolver).unwrap().bytes(),
                )
                .unwrap(),
            );
        },
    );
    let area = |front: &FrontRuntime, slot: &str| {
        let node = window_tree(front, BAR)
            .node(group_node(front, "layout_b", slot))
            .unwrap();
        (node.tooltip.clone(), node.tooltip_colour)
    };
    let expected = (Some(layout::TextValue::Literal(TOOLTIP.into())), Some(COLOUR));
    assert_eq!(
        saved(&mut front),
        [format!("skill:{SKILL}"), format!("item:{USE_ITEM}")]
    );
    for slot in ["slot_1", "slot_2"] {
        assert_eq!(area(&front, slot), expected, "restored {slot}");
    }
    assert_eq!(area(&front, "slot_0"), (None, None), "empty slot_0");

    open_skills(&mut front, &mut clock);
    let source_slot = point(&front, SOURCE_WINDOW, "slot_0");
    let slot = group_point(&front, "layout_b", "slot_0");
    left(&mut front, &mut clock, source_slot, slot);
    open(&mut front, &mut clock);
    let bag = point(&front, "inventory", "bag0");
    let bar = group_point(&front, "layout_b", "slot_3");
    left(&mut front, &mut clock, bag, bar);
    assert_eq!(
        saved(&mut front),
        [
            format!("skill:{SKILL}"),
            format!("skill:{SKILL}"),
            format!("item:{USE_ITEM}"),
            format!("item:{USE_ITEM}")
        ]
    );
    for slot in ["slot_0", "slot_3"] {
        assert_eq!(area(&front, slot), expected, "dropped {slot}");
    }

    // Resting on the slot with the name text: the name text and the hover tooltip in the colour.
    front.queue_input(InputEvent::CursorMoved(slot));
    for _ in 0..4 {
        clock.run(&mut front);
    }
    let tree = window_tree(&front, BAR);
    let name = tree.node(tree.find(["layout_b", "slot_0"]).unwrap()).unwrap();
    assert_eq!(name.text.as_deref(), Some("Fixture Skill"));
    let tooltip = front.ui.windows.tooltip().unwrap();
    assert_eq!(
        (tooltip.node, &tooltip.text, tooltip.colour),
        (
            group_node(&front, "layout_b", "slot_0"),
            &layout::TextValue::Literal(TOOLTIP.into()),
            Some(COLOUR)
        )
    );

    // A drag from the restored skill slot to outside the bar empties it.
    let restored = group_point(&front, "layout_b", "slot_1");
    left(
        &mut front,
        &mut clock,
        restored,
        CursorPosition { x: 500.0, y: 500.0 },
    );
    assert_eq!(area(&front, "slot_1"), (None, None), "emptied slot_1");
    assert_eq!(area(&front, "slot_2"), expected);
}

#[path = "skill_effects.rs"]
mod skill_effects;

/// T-INP-04 (INP-034 to INP-036): pages by key, with the bar's page limits; a slot used by its key and by a click,
/// only on its own page; the mouse slot used by a right double-click in the world; a drag moving a slot's content and
/// a drop outside the bar removing it; and the bar restored after the client restarts on the same settings.
#[test]
fn t_inp_04_pages_slot_use_mouse_slot_drag_removal_and_restart() {
    let fire = |seq: u16| ServerMessage::SkillFire {
        caster: OWN,
        cast: u32::from(seq),
        skill: SECOND,
        target: None,
        point: None,
        item: None,
        landing: 0.,
        seq: Some(seq),
        cooldown: None,
    };
    let script = || {
        (1..=8).fold(WorldScript::new(OWN), |script, seq| {
            script.on_send(cast(seq, SECOND), [(0, fire(seq))])
        })
    };
    let press = |front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode| {
        key(front, code, true);
        clock.run(front);
        key(front, code, false);
        clock.run(front);
    };
    let page = |front: &FrontRuntime| bar_text(front, "layout_b", "page").to_owned();
    let mut source = hotbar_source();
    let bindings_id = cs_profile::engine::controls::BINDINGS_FILE;
    let mut bindings = {
        use cs_profile::ProfileSource;
        String::from_utf8(source.read(bindings_id, 32768).unwrap()).unwrap()
    };
    for (action, key) in [
        ("hotkey_page:1", "F1"),
        ("hotkey_page:2", "F2"),
        ("hotkey_page:3", "F3"),
        ("hotkey_page:4", "F4"),
        ("hotkey_page_prev", "KeyO"),
        ("hotkey_page_next", "KeyP"),
    ] {
        bindings += &format!("\n[[bind]]\naction='{action}'\nkeys=['{key}']\n");
    }
    source.insert(bindings_id, bindings);
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, log) = start_bar_in(script(), &source, dir.path(), |_| {});
    open_skills(&mut front, &mut clock);
    place_by_right_click(&mut front, &mut clock, 1);
    assert_eq!(saved(&mut front), ["skill:31"]);
    assert_eq!(page(&front), "1");

    // Use by key and by click, on the current page.
    press(&mut front, &mut clock, KeyCode::Digit1);
    assert_eq!(skill_requests(&log), [cast(1, SECOND)]);
    let slot_0 = group_point(&front, "layout_b", "slot_0");
    left(&mut front, &mut clock, slot_0, slot_0);
    assert_eq!(skill_requests(&log), [cast(1, SECOND), cast(2, SECOND)]);

    // Pages by key: page 2's first slot is empty, so its key uses nothing; a page beyond the bar's 3 is ignored,
    // and the previous and next keys stop at the first and last page. The skill window closes first, so that no
    // focused window takes the keys.
    open_skills(&mut front, &mut clock);
    press(&mut front, &mut clock, KeyCode::F2);
    assert_eq!(page(&front), "2");
    press(&mut front, &mut clock, KeyCode::Digit1);
    assert_eq!(skill_requests(&log).len(), 2, "page 2's slot is empty");
    press(&mut front, &mut clock, KeyCode::F4);
    assert_eq!(page(&front), "2", "the bar has 3 pages");
    for expected in ["3", "3"] {
        press(&mut front, &mut clock, KeyCode::KeyP);
        assert_eq!(page(&front), expected);
    }
    press(&mut front, &mut clock, KeyCode::F1);
    assert_eq!(page(&front), "1");
    press(&mut front, &mut clock, KeyCode::KeyO);
    assert_eq!(page(&front), "1");

    // The mouse slot: a right click on the slot, then a right double-click in the world uses it.
    right(&mut front, &mut clock, slot_0);
    let world = CursorPosition { x: 500.0, y: 500.0 };
    right(&mut front, &mut clock, world);
    right(&mut front, &mut clock, world);
    assert_eq!(skill_requests(&log).last(), Some(&cast(3, SECOND)));

    // A drag moves the slot's content; a drop outside the bar removes it.
    let slot_2 = group_point(&front, "layout_b", "slot_2");
    left(&mut front, &mut clock, slot_0, slot_2);
    let slots = |front: &mut FrontRuntime| {
        front
            .settings_store()
            .effective("state.hotkeys")
            .unwrap()
            .value
            .as_array()
            .unwrap()
            .iter()
            .map(|record| {
                (
                    record["page"].as_integer().unwrap(),
                    record["slot"].as_integer().unwrap(),
                    record["ref"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(slots(&mut front), [(0, 2, "skill:31".to_owned())]);
    press(&mut front, &mut clock, KeyCode::Digit3);
    assert_eq!(
        skill_requests(&log).last(),
        Some(&cast(4, SECOND)),
        "used from its new slot"
    );
    left(&mut front, &mut clock, slot_2, world);
    assert!(saved(&mut front).is_empty(), "dropped outside the bar");

    // The bar survives a restart: a new client on the same settings folder restores it on entering the world.
    open_skills(&mut front, &mut clock);
    place_by_right_click(&mut front, &mut clock, 1);
    press(&mut front, &mut clock, KeyCode::F2);
    let page_2 = group_point(&front, "layout_b", "slot_1");
    let skills = point(&front, SOURCE_WINDOW, "slot_1");
    left(&mut front, &mut clock, skills, page_2);
    let before = slots(&mut front);
    assert_eq!(
        before,
        [(0, 0, "skill:31".to_owned()), (1, 1, "skill:31".to_owned())]
    );
    // The first client's final save is waited for to its end before the second one reads the folder: a quit waits
    // for it at most 2 s (ENG-131), which a slow disk can exceed, and a store dropped unsaved leaves the old file.
    assert!(
        front.settings_store().quit_and_wait(),
        "the final save was written"
    );
    drop(front);
    let (mut front, mut clock, log) = start_bar_in(script(), &source, dir.path(), |_| {});
    assert_eq!(slots(&mut front), before);
    assert_eq!(page(&front), "1");
    press(&mut front, &mut clock, KeyCode::Digit1);
    assert_eq!(skill_requests(&log), [cast(1, SECOND)]);
    press(&mut front, &mut clock, KeyCode::F2);
    press(&mut front, &mut clock, KeyCode::Digit2);
    assert_eq!(skill_requests(&log), [cast(1, SECOND), cast(2, SECOND)]);
}

#[test]
fn t_inp_034_rotation_uses_the_configured_slot_set() {
    for shared in [None, Some(false), Some(true)] {
        let mut source = hotbar_source();
        if let Some(shared) = shared {
            source.insert(
                cs_profile::engine::controls::CONTROLS_FILE,
                format!("[hotkeys]\npages=3\nshared_slots={shared}"),
            );
        }
        let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(100, 8))]));
        let (mut front, mut clock, _, _dir) = start_bar_with_store(script, &source, |store| {
            store.login_ok(1).unwrap();
            store.select_character(1, 42).unwrap();
            store.wait_for_worker().unwrap();
            let mut values: toml::Table = r#"
slots = [{ layout=1, page=1, slot=0, ref="skill:30" }]
"#
            .parse()
            .unwrap();
            store
                .commit("state.hotkeys", values.remove("slots").unwrap())
                .unwrap();
        });
        let click = |front: &mut FrontRuntime, clock: &mut FrameLoop, group, id| {
            let point = group_point(front, group, id);
            left(front, clock, point, point);
        };
        click(&mut front, &mut clock, "layout_b", "next");
        let slot = group_point(&front, "layout_b", "slot_0");
        right(&mut front, &mut clock, slot);
        assert_eq!(bar_text(&front, "layout_b", "count"), "8");
        assert_eq!(set_frames(&mut front).len(), 2);

        click(&mut front, &mut clock, "layout_b", "change");
        assert_eq!(bar_text(&front, "layout_a", "page"), "2");
        let shared = shared.unwrap_or_default();
        assert_eq!(
            bar_text(&front, "layout_a", "count"),
            if shared { "8" } else { "" }
        );
        assert_eq!(set_frames(&mut front).len(), if shared { 2 } else { 0 });

        let from = group_point(&front, "layout_a", "slot_0");
        let to = group_point(&front, "layout_a", "slot_1");
        left(&mut front, &mut clock, from, to);
        let records = front
            .settings_store()
            .effective("state.hotkeys")
            .unwrap()
            .value
            .as_array()
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["layout"].as_integer(), Some(i64::from(!shared)));
        assert_eq!(records[0]["slot"].as_integer(), Some(i64::from(shared)));
        click(&mut front, &mut clock, "layout_a", "change");
        assert_eq!(
            bar_text(&front, "layout_b", "count"),
            if shared { "" } else { "8" }
        );
        assert_eq!(set_frames(&mut front).len(), if shared { 1 } else { 2 });

        if shared {
            front.queue_action(ScreenAction::ExitMenuOpen);
            clock.run(&mut front);
            front.queue_action(ScreenAction::ExitMenuReturnToCharacterSelect);
            run_until(&mut front, &mut clock, |front| {
                front.screen() == Screen::CharacterSelect
            });
            front.queue_action(ScreenAction::SelectStart);
            run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
            front.settings_store().wait_for_worker().unwrap();
            clock.run(&mut front);
            assert_eq!(bar_text(&front, "layout_b", "page"), "1");
            click(&mut front, &mut clock, "layout_b", "next");
            assert_eq!(set_frames(&mut front).len(), 1);
        }
    }
}

#[test]
fn t_inp_035_hotkey_drag_keeps_grab_point_only_when_enabled() {
    for keep in [false, true] {
        let mut source = hotbar_source();
        if keep {
            source.insert(
                cs_profile::engine::controls::CONTROLS_FILE,
                "[hotkeys]\npages=3\ndrag_keep_offset=true",
            );
        }
        let (mut front, mut clock, _, _dir) = start_bar_from(WorldScript::new(OWN), &source);
        open_skills(&mut front, &mut clock);
        place_by_right_click(&mut front, &mut clock, 0);
        place_by_right_click(&mut front, &mut clock, 1);
        let slot = group_node(&front, "layout_b", "slot_1");
        let [left, top, _, _] = window_tree(&front, BAR).node(slot).unwrap().rect;
        let grab = CursorPosition {
            x: f64::from(left) + 2.0,
            y: f64::from(top) + 3.0,
        };
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Pressed,
            grab,
        );
        let cursor = CursorPosition { x: 410.0, y: 230.0 };
        front.queue_input(InputEvent::CursorMoved(cursor));
        clock.run(&mut front);
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        let dragged = draw
            .quads
            .iter()
            .rfind(|quad| quad.texture.asset_id() == Some(SKILL_ICON))
            .unwrap();
        assert_eq!(
            dragged.rect,
            if keep {
                [408.0, 227.0, 428.0, 247.0]
            } else {
                [400.0, 220.0, 420.0, 240.0]
            }
        );
    }
}

// Q-1842 (UIS-052, UIS-050): a focused OK box leaves the mouse outside it to the skill window and the hot-key bar:
// a right click on a learned skill places it in the first free slot, and a click on that slot uses it. The keys go
// to the box: a hot-key number key uses nothing while the box is open, and uses the slot once it has gone.
#[test]
fn uis_052_focused_box_leaves_skill_and_hotkey_mouse_but_keeps_number_keys() {
    let fire = |seq: u16| ServerMessage::SkillFire {
        caster: OWN,
        cast: u32::from(seq),
        skill: SECOND,
        target: None,
        point: None,
        item: None,
        landing: 0.,
        seq: Some(seq),
        cooldown: None,
    };
    let script = (1..=4).fold(WorldScript::new(OWN), |script, seq| {
        script.on_send(cast(seq, SECOND), [(0, fire(seq))])
    });
    let press = |front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode| {
        key(front, code, true);
        clock.run(front);
        key(front, code, false);
        clock.run(front);
    };
    let (mut front, mut clock, log, _dir) = start_bar(script);
    open_skills(&mut front, &mut clock);
    let rect = super::post_ok_box(&mut front);
    let skill = point(&front, SOURCE_WINDOW, "slot_1");
    let slot_0 = group_point(&front, "layout_b", "slot_0");
    assert!(!super::inside(rect, skill) && !super::inside(rect, slot_0));

    right(&mut front, &mut clock, skill);
    assert_eq!(
        saved(&mut front),
        ["skill:31"],
        "the right click reached the skill window"
    );
    press(&mut front, &mut clock, KeyCode::Digit1);
    assert!(skill_requests(&log).is_empty(), "the number key went to the box");
    assert!(front.ui.messages.focused().is_some());
    left(&mut front, &mut clock, slot_0, slot_0);
    assert_eq!(
        skill_requests(&log),
        [cast(1, SECOND)],
        "the click reached the bar"
    );

    front.ui.messages.clear();
    clock.run(&mut front);
    press(&mut front, &mut clock, KeyCode::Digit1);
    assert_eq!(
        skill_requests(&log),
        [cast(1, SECOND), cast(2, SECOND)],
        "without a box the key uses the slot"
    );
}

/// A bar made of parts (HUD-031A) over the key bar: `cover_bar`, 240 × 108 at the top left, so its rectangle holds the
/// whole key bar. `base` is its strip below the key bar, `part` lies over the key bar's `slot_3` and `glass` over its
/// `slot_2`; [covered] makes the three its `hits` and `glass` a control the pointer passes through.
fn covered_source() -> cs_profile::MemorySource {
    use cs_profile::ProfileSource;

    let mut source = hotbar_source();
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    registry += "[cover_bar]\nlayout='ui/cover_bar.cslayout'\nplace={anchor={edge='top-left'}}\n\
        styles=['never_focus','always_on_top']\n";
    source.insert(layout::registry::ASSET_ID, registry);
    source.insert("ui/cover_bar.cslayout", layout::write(&cover_layout()).unwrap());
    source
}

/// `cover_bar`'s layout.
fn cover_layout() -> layout::Layout {
    let mut children = String::new();
    for (id, rect) in [
        ("base", "[0,60,240,108]"),
        ("part", "[77,0,100,30]"),
        ("glass", "[53,0,76,30]"),
    ] {
        children += &node("root.children", id, rect, "kind='window'");
    }
    layout_source("[0,0,240,108]", &children)
}

/// A client on [covered_source] with `cover_bar` shown, given its parts as HUD-031A's `hud.taskbar.hit` does for the
/// task bar, and raised over the key bar by a click on its `base` (UIS-022). Also the points of the key bar's `slot_0`
/// (beside the parts), `slot_2` (under `glass`) and `slot_3` (under `part`), and the bag item 100 × 3.
struct Covered {
    front: FrontRuntime,
    clock: FrameLoop,
    _dir: tempfile::TempDir,
    cover: cs_ui::windows::WindowId,
    bar: cs_ui::windows::WindowId,
    beside: CursorPosition,
    under_glass: CursorPosition,
    on_part: CursorPosition,
}

fn covered() -> Covered {
    let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(100, 3))]));
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, _) = start_bar_with_tables(
        script,
        &covered_source(),
        dir.path(),
        |_| {},
        |content| {
            content
                .layouts
                .insert("ui/cover_bar.cslayout".into(), cover_layout());
        },
    );
    let cover = front.ui.windows.create("cover_bar", 0).unwrap();
    assert!(front.ui.windows.show(cover, true));
    let tree = window_tree(&front, "cover_bar");
    let [base, part, glass] = ["base", "part", "glass"].map(|id| tree.find([id]).unwrap());
    front.ui.windows.set_window_pointer(
        cover,
        cs_ui::windows::WindowPointer {
            hits: vec![base, part, glass],
            pass_through: vec![glass],
            ..cs_ui::windows::WindowPointer::default()
        },
    );
    let bar = front.ui.windows.named_window(BAR).unwrap();
    let base = point(&front, "cover_bar", "base");
    left(&mut front, &mut clock, base, base);
    let order: Vec<_> = front.ui.windows.visible().map(|(id, _)| id).collect();
    let at_order = |id| order.iter().position(|&shown| shown == id).unwrap();
    assert!(
        at_order(cover) < at_order(bar),
        "the click raised the bar of parts"
    );
    let [cl, ct, cr, cb] = front.ui.windows.window(cover).unwrap().rect();
    let [bl, bt, br, bb] = front.ui.windows.window(bar).unwrap().rect();
    assert!(
        cl <= bl && ct <= bt && cr >= br && cb >= bb,
        "its rectangle holds the key bar"
    );
    Covered {
        beside: group_point(&front, "layout_b", "slot_0"),
        under_glass: group_point(&front, "layout_b", "slot_2"),
        on_part: group_point(&front, "layout_b", "slot_3"),
        front,
        clock,
        _dir: dir,
        cover,
        bar,
    }
}

// UIS-020 (Q-2594), HUD-031A: a skill dropped beside the parts of a bar raised over the key bar reaches the key bar,
// whose window the drop finds with the mouse walk's own test, not by the bar's whole rectangle.
#[test]
fn uis_020_q2594_a_skill_drop_beside_the_parts_of_a_raised_bar_reaches_the_key_bar() {
    let Covered {
        mut front,
        mut clock,
        beside,
        bar,
        ..
    } = covered();
    assert_eq!(
        cs_client::items::core::window_at(&front.ui.windows, beside, |_| true),
        Some(bar)
    );
    open_skills(&mut front, &mut clock);
    let skill = point(&front, SOURCE_WINDOW, "slot_0");
    left(&mut front, &mut clock, skill, beside);
    assert_eq!(saved(&mut front), ["skill:30"]);
}

// UIS-020 (Q-2594), HUD-031A: an item dropped from the bag beside the parts reaches the key bar.
#[test]
fn uis_020_q2594_an_item_drop_beside_the_parts_of_a_raised_bar_reaches_the_key_bar() {
    let Covered {
        mut front,
        mut clock,
        beside,
        ..
    } = covered();
    open(&mut front, &mut clock);
    let bag = point(&front, "inventory", "bag0");
    left(&mut front, &mut clock, bag, beside);
    assert_eq!(saved(&mut front), ["item:100"]);
}

// UIS-020 (Q-2594), HUD-031A: a right press on a filled slot beside the parts makes it the mouse slot.
#[test]
fn uis_020_q2594_a_right_press_beside_the_parts_of_a_raised_bar_reaches_the_key_bar() {
    let Covered {
        mut front,
        mut clock,
        beside,
        ..
    } = covered();
    open_skills(&mut front, &mut clock);
    place_by_right_click(&mut front, &mut clock, 0);
    assert_eq!(saved(&mut front), ["skill:30"]);
    assert!(!set_frames(&mut front).iter().any(|(asset, _)| asset == MOUSE_A));
    right(&mut front, &mut clock, beside);
    assert!(set_frames(&mut front).contains(&(MOUSE_A.into(), 0x80ff_ffff)));
}

// UIS-020 (Q-2594), HUD-031A: resting on a filled slot beside the parts shows the slot's hover text (SKC-032).
#[test]
fn uis_020_q2594_a_slot_beside_the_parts_of_a_raised_bar_shows_its_hover_text() {
    let Covered {
        mut front,
        mut clock,
        beside,
        ..
    } = covered();
    open_skills(&mut front, &mut clock);
    place_by_right_click(&mut front, &mut clock, 0);
    let name_text = |front: &FrontRuntime| {
        let tree = window_tree(front, BAR);
        let node = tree.find(["layout_b", "slot_0"]).unwrap();
        tree.node(node).unwrap().text.clone().unwrap_or_default()
    };
    assert_eq!(name_text(&front), "");
    front.queue_input(InputEvent::CursorMoved(beside));
    for _ in 0..2 {
        clock.run(&mut front);
    }
    assert_eq!(name_text(&front), "Fixture Skill");
}

// UIS-020 (Q-2594), HUD-031A: a shown part of the raised bar keeps the cursor: the window there is the bar, and a
// skill dropped on the key bar's slot under it is not placed.
#[test]
fn uis_020_q2594_a_shown_part_of_a_raised_bar_keeps_the_drop() {
    let Covered {
        mut front,
        mut clock,
        on_part,
        cover,
        ..
    } = covered();
    assert_eq!(
        cs_client::items::core::window_at(&front.ui.windows, on_part, |_| true),
        Some(cover)
    );
    open_skills(&mut front, &mut clock);
    let skill = point(&front, SOURCE_WINDOW, "slot_0");
    left(&mut front, &mut clock, skill, on_part);
    assert!(saved(&mut front).is_empty(), "the part kept the drop");
}

// UIS-020 (Q-2594): a part of the raised bar the pointer passes through does not catch: a skill dropped on the key
// bar's slot under it is placed.
#[test]
fn uis_020_q2594_a_part_the_pointer_passes_through_does_not_catch_the_drop() {
    let Covered {
        mut front,
        mut clock,
        under_glass,
        bar,
        ..
    } = covered();
    assert_eq!(
        cs_client::items::core::window_at(&front.ui.windows, under_glass, |_| true),
        Some(bar)
    );
    open_skills(&mut front, &mut clock);
    let skill = point(&front, SOURCE_WINDOW, "slot_1");
    left(&mut front, &mut clock, skill, under_glass);
    assert_eq!(saved(&mut front), ["skill:31"]);
}
