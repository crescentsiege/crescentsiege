use super::*;
use cs_client::session::messages::{CooldownEntry, CooldownKey, EntityStatus, StatusEntry, state_bits};
use cs_engine::{
    clock::FrameTime,
    frame::{FrameHost, FrameStep},
};
use cs_profile::ProfileSource;
use cs_ui::{CursorShape, ImePurpose, UiEvent, UiPlatform};

const STATUS_ICON: &str = "icons/status-fixture.ktx2";
const ITEM_SKILL_ICON: &str = "icons/status-item.ktx2";
const READY: &str = "audio/ui-ready.ogg";
const BUFF_BAR: &str = "buff_bar";

fn source(square: bool) -> cs_profile::MemorySource {
    let mut source = hotbar_source();
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    registry += "[buff_bar]\nlayout='ui/buff_bar.cslayout'\nplace={anchor={edge='top-right'}}\n";
    source.insert(layout::registry::ASSET_ID, registry);
    source.insert(
        "ui/buff_bar.cslayout",
        layout::write(&layout_source(
            "[0,0,10,32]",
            &node("root.children", "img_bar", "[0,0,10,32]", "kind='image'"),
        ))
        .unwrap(),
    );
    let profile = String::from_utf8(source.read("profile/skills.toml", 32768).unwrap()).unwrap();
    source.insert("profile/skills.toml", format!("{profile}\n[hotkeys.cooldown]\nshape='{}'\nclockwise={}\nready_sound=63\nflash_frames=['{MOUSE_A}','{MOUSE_B}']\n",
        if square { "square" } else { "fan" }, !square));
    let bindings_id = cs_profile::engine::controls::BINDINGS_FILE;
    let mut bindings = String::from_utf8(source.read(bindings_id, 32768).unwrap()).unwrap();
    bindings += "\n[[bind]]\naction='move_forward'\nkeys=['KeyW']\n";
    source.insert(bindings_id, bindings);
    let skills = String::from_utf8(source.read("strings/en/skills.toml", 32768).unwrap()).unwrap();
    source.insert(
        "strings/en/skills.toml",
        format!("{skills}\n'skills.messages.using'='Using {{name}}'\n"),
    );
    source.insert(
        "strings/en/hud.toml",
        r#"
"hud.buffs.no_continuance" = "Cannot extend"
"hud.buffs.has_continuance" = "Already extended"
"hud.buffs.extended" = "Extended {name}"
"hud.buffs.seconds" = "{name} {seconds}s"
"hud.buffs.minutes" = "{name} {minutes}m"
"#,
    );
    for asset in [READY, ITEM_SKILL_ICON, STATUS_ICON] {
        source.insert(asset, Vec::new());
    }
    source
}

fn table(content: &mut FrontContent, name: &str, rows: impl IntoIterator<Item = RowInput<()>>) {
    let engine = engine_tables().unwrap();
    let mut builder = cs_formats::table::TableBuilder::new(engine.get(name).unwrap());
    for row in rows {
        assert!(builder.push_row(row));
    }
    content.tables.insert(
        name.into(),
        cs_formats::table::Table::from_bytes(builder.finish(&cs_formats::table::NoResolver).unwrap().bytes())
            .unwrap(),
    );
}

fn configure(content: &mut FrontContent) {
    hotbar_tables(content);
    table(
        content,
        "skills",
        [
            RowInput::new(())
                .with("id", SKILL)
                .with("tree", TREE)
                .with("name", "skills.fixture")
                .with("icon", SKILL_ICON)
                .with("flags", vec!["extendable"])
                .with("cooldown_group", 4_u32),
            RowInput::new(())
                .with("id", SECOND)
                .with("tree", TREE)
                .with("name", "skills.fixture")
                .with("icon", SKILL_ICON)
                .with("cooldown_group", 4_u32),
            RowInput::new(())
                .with("id", COOLDOWN)
                .with("name", "skills.fixture")
                .with("aim", "own_status")
                .with("icon", ITEM_SKILL_ICON),
        ],
    );
    table(
        content,
        "items",
        [RowInput::new(())
            .with("id", 100_u32)
            .with("name", "items.fixture")
            .with("category", "other")
            .with("icon", ICON)
            .with("stack_max", 50_u32)
            .with("use_skill", COOLDOWN)],
    );
    table(
        content,
        "statuses",
        [
            RowInput::new(())
                .with("id", 1_u32)
                .with("key", "fixture_benefit")
                .with("icon", STATUS_ICON),
            RowInput::new(())
                .with("id", 2_u32)
                .with("key", "fixture_lock")
                .with("shown", false)
                .with("states", vec!["stunned", "rooted", "blind", "silenced"])
                .with("tint", 0x8077_6655_u32)
                .with("tint_fade", 128.0)
                .with("hide_others", true)
                .with("layer", 1_u32),
            RowInput::new(())
                .with("id", 3_u32)
                .with("key", "fixture_visual")
                .with("scale", 2.0)
                .with("scale_rate", 1.0)
                .with("flicker", 0.4)
                .with("effect", 32_u32)
                .with("effect_joint", 2_i32)
                .with("hide_hands", true),
            RowInput::new(())
                .with("id", 4_u32)
                .with("key", "fixture_item_buff"),
        ],
    );
    table(
        content,
        "forms",
        [RowInput::new(())
            .with("id", 24_u32)
            .with("scale", 2.0)
            .with("grow_from", 0.5)
            .with("grow_rate", 0.5)
            .with("keep_animations", true)],
    );
    table(
        content,
        "stats",
        [
            RowInput::new(()).with("id", 17_u32).with("key", "move_speed"),
            RowInput::new(()).with("id", 18_u32).with("key", "attack_speed"),
        ],
    );
    content.tables.insert(
        "sound".into(),
        fixture_entity_table(
            "column=[{name='id',type='u32',key=true},{name='asset',type='asset'}]",
            vec![RowInput::new(()).with("id", 63_u32).with("asset", READY)],
        ),
    );
}

fn update(full: bool, set: Vec<StatusEntry>, removed: Vec<u32>) -> ServerMessage {
    ServerMessage::StatusUpdate { full, set, removed }
}

fn entry(instance: u32, remaining: Option<f32>) -> StatusEntry {
    StatusEntry {
        instance,
        status: 1,
        skill: Some(SKILL),
        item: None,
        beneficial: true,
        remaining,
        total: remaining,
        cancellable: true,
        form: None,
        extended: false,
    }
}

fn buff_point(front: &FrontRuntime, slot: i32) -> CursorPosition {
    let id = front.ui.windows.named_window(BUFF_BAR).unwrap();
    let [_, top, right, _] = front.ui.windows.window(id).unwrap().rect();
    CursorPosition {
        x: f64::from(right - 16 - slot * 32),
        y: f64::from(top + 16),
    }
}

fn draw(front: &mut FrontRuntime) -> UiDrawList {
    let mut list = UiDrawList::default();
    front.draw_ui(&mut list);
    list
}

fn loops(front: &mut FrontRuntime, clock: &mut FrameLoop, count: usize) {
    for _ in 0..count {
        clock.run(front);
    }
}

#[test]
fn t_skc_08_buff_icons_cancel_locks_tint_and_character_visuals() {
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 2.0, 2, 0))
        .at(
            0,
            update(
                true,
                vec![
                    entry(1, Some(10.0)),
                    StatusEntry {
                        status: 4,
                        item: Some(100),
                        ..entry(2, None)
                    },
                ],
                vec![],
            ),
        )
        .on_send(
            ClientMessage::StatusCancel { instance: 1 },
            [(0, update(false, vec![], vec![1]))],
        )
        .on_send(
            ClientMessage::Emote { action: 1 },
            [
                (
                    0,
                    update(
                        false,
                        vec![StatusEntry {
                            status: 2,
                            beneficial: false,
                            ..entry(3, None)
                        }],
                        vec![],
                    ),
                ),
                (
                    0,
                    ServerMessage::EntityStatuses {
                        id: OTHER,
                        statuses: vec![EntityStatus {
                            status: 3,
                            skill: None,
                        }],
                    },
                ),
                (
                    0,
                    ServerMessage::EntityLooks {
                        id: OTHER,
                        appearance: vec![],
                        equipment: vec![],
                        form: 24,
                        wear: None,
                    },
                ),
                (
                    0,
                    ServerMessage::EntityState {
                        id: OTHER,
                        hp_pct: 100,
                        state: state_bits::HIDDEN,
                    },
                ),
            ],
        )
        .on_send(
            ClientMessage::Emote { action: 2 },
            [(0, update(false, vec![], vec![3]))],
        )
        .on_send(
            ClientMessage::Emote { action: 3 },
            [(
                0,
                ServerMessage::SelfStats {
                    hp: 50,
                    hp_max: 50,
                    mp: 10,
                    mp_max: 10,
                    stats: vec![
                        cs_client::session::messages::StatValue { id: 17, value: 50 },
                        cs_client::session::messages::StatValue { id: 18, value: 80 },
                    ],
                    experience: 0,
                    hp_source: None,
                    attack_interval: None,
                },
            )],
        );
    let (mut front, mut clock, log) = movement_session_from(script, &source(false), configure);
    clock.run(&mut front);
    let list = draw(&mut front);
    let icons: Vec<_> = list
        .quads
        .iter()
        .filter_map(|quad| quad.texture.asset_id())
        .filter(|id| matches!(*id, STATUS_ICON | ITEM_SKILL_ICON))
        .collect();
    assert_eq!(icons, [STATUS_ICON, ITEM_SKILL_ICON]);
    let status = buff_point(&front, 0);
    for _ in 0..2 {
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Pressed,
            status,
        );
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Released,
            status,
        );
    }
    assert!(
        log.messages()
            .iter()
            .any(|entry| entry.message == ClientMessage::StatusCancel { instance: 1 })
    );
    clock.run(&mut front);
    assert!(
        !draw(&mut front)
            .quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some(STATUS_ICON))
    );
    front
        .send_world(ClientMessage::Target { target: Some(OTHER) })
        .unwrap();
    assert!(front.world_target().is_some());
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    clock.run(&mut front);
    assert!(front.world_target().is_none());
    assert_eq!(front.hud().unwrap().status_layers(), [1]);
    let controls = front.world_controls().unwrap();
    assert!(
        controls.mover.locks.stunned && controls.mover.locks.rooted && controls.blinded && controls.silenced
    );
    let now = front.front_time().now;
    let entity = front.world_entities().unwrap().get(OTHER).unwrap();
    assert!(entity.hidden_enemy());
    assert!((entity.form_scale(now) - 0.5).abs() < 0.04);
    assert!((entity.draw_scale(now + 1.0) - 2.0).abs() < 0.12);
    assert_eq!(entity.status_visuals.flicker, 0.4);
    assert!(entity.status_visuals.hide_hands);
    assert_eq!(entity.status_visuals.effects[0].joint, Some(2));
    assert_eq!(draw(&mut front).quads[0].colour, 0x8077_6655);
    front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
    loops(&mut front, &mut clock, 8);
    let controls = front.world_controls().unwrap();
    assert!(
        !controls.mover.locks.stunned
            && !controls.mover.locks.rooted
            && !controls.blinded
            && !controls.silenced
    );
    let faded = draw(&mut front).quads[0].colour;
    assert_eq!(faded & 0x00ff_ffff, 0x0077_6655);
    assert!(faded < 0x8077_6655);
    loops(&mut front, &mut clock, 20);
    assert!(
        !draw(&mut front)
            .quads
            .iter()
            .any(|quad| quad.colour & 0x00ff_ffff == 0x0077_6655)
    );
    assert!(front.hud().unwrap().status_layers().is_empty());
    front.send_world(ClientMessage::Emote { action: 3 }).unwrap();
    key(&mut front, KeyCode::KeyW, true);
    step_player(&mut front, &mut clock);
    assert_eq!(front.world_controls().unwrap().animation().2, 0.5);
    assert_eq!(
        front
            .world_entities()
            .unwrap()
            .own_entity()
            .unwrap()
            .attack_rate(),
        0.8
    );
}

// SKC-072: a status's `start_message` and `end_message` print in `skills.messages.colour_state`.
#[test]
fn skc_072_status_start_and_end_messages_use_the_state_colour() {
    let mut source = source(false);
    let skills = String::from_utf8(source.read("strings/en/skills.toml", 32768).unwrap()).unwrap();
    source.insert(
        "strings/en/skills.toml",
        format!("{skills}\n'skills.fixture_start'='Shielded'\n'skills.fixture_end'='Shield faded'\n"),
    );
    let script = WorldScript::new(OWN)
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(0, update(false, vec![entry(5, Some(10.0))], vec![]))],
        )
        .on_send(
            ClientMessage::Emote { action: 2 },
            [(0, update(false, vec![], vec![5]))],
        );
    let (mut front, mut clock, _log) = movement_session_from(script, &source, |content| {
        configure(content);
        table(
            content,
            "statuses",
            [RowInput::new(())
                .with("id", 1_u32)
                .with("key", "fixture_benefit")
                .with("icon", STATUS_ICON)
                .with("start_message", "skills.fixture_start")
                .with("end_message", "skills.fixture_end")],
        );
    });
    clock.run(&mut front);
    let last = |front: &FrontRuntime| {
        front
            .hud()
            .unwrap()
            .lines()
            .back()
            .map(|line| (line.text.clone(), line.colour))
    };
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    clock.run(&mut front);
    assert_eq!(last(&front), Some(("Shielded".into(), 0xffff_ff00)));
    front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
    clock.run(&mut front);
    assert_eq!(last(&front), Some(("Shield faded".into(), 0xffff_ff00)));
}

#[test]
fn t_skc_11_t_hud_23_status_pick_refuses_untimed_and_extended_sends_instance_and_updates() {
    let timed = entry(3, Some(15.0));
    let script = WorldScript::new(OWN)
        .at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(100, 3))]))
        .at(
            0,
            update(
                true,
                vec![
                    entry(1, None),
                    StatusEntry {
                        extended: true,
                        ..entry(2, Some(20.0))
                    },
                    timed,
                ],
                vec![],
            ),
        )
        .on_send(
            ClientMessage::Emote { action: 7 },
            [(
                0,
                update(
                    false,
                    vec![StatusEntry {
                        remaining: Some(80.0),
                        extended: true,
                        ..timed
                    }],
                    vec![],
                ),
            )],
        );
    let (mut front, mut clock, log) = movement_session_from(script, &source(false), configure);
    open(&mut front, &mut clock);
    let item = point(&front, "inventory", "bag0");
    right(&mut front, &mut clock, item);
    assert!(front.input.world.skill_targeting);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        use cs_platform::input::{KeyEvent, LogicalKey, NamedKey, PhysicalKey};
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(KeyCode::Escape),
            logical: LogicalKey::Named(NamedKey::Escape),
            location: Default::default(),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(&mut front);
    }
    assert!(!front.input.world.skill_targeting);
    assert!(
        !log.messages()
            .iter()
            .any(|record| matches!(record.message, ClientMessage::ItemUse { .. }))
    );
    // Inventory ignores a second release at the same point within the double-click interval.
    loops(&mut front, &mut clock, 20);
    right(&mut front, &mut clock, item);
    assert!(front.input.world.skill_targeting);
    for index in 0..3 {
        let buff = buff_point(&front, index);
        right(&mut front, &mut clock, buff);
        assert_eq!(front.input.world.skill_targeting, index != 2);
    }
    assert_eq!(
        log.messages()
            .iter()
            .filter_map(|entry| match entry.message {
                ClientMessage::ItemUse { status, .. } => status,
                _ => None,
            })
            .collect::<Vec<_>>(),
        [3]
    );
    let before = front
        .hud()
        .unwrap()
        .status_remaining(3, front.front_time().now)
        .unwrap();
    assert!(before < 15.0);
    front.send_world(ClientMessage::Emote { action: 7 }).unwrap();
    clock.run(&mut front);
    let extended = front
        .hud()
        .unwrap()
        .status_remaining(3, front.front_time().now)
        .unwrap();
    assert!((79.9..=80.0).contains(&extended));
    let lines: Vec<_> = front
        .hud()
        .unwrap()
        .chat_lines(false)
        .map(|line| line.text.as_str())
        .collect();
    for expected in [
        "Using Fixture Skill",
        "Cannot extend",
        "Already extended",
        "Extended Fixture Skill",
    ] {
        assert!(lines.contains(&expected), "{lines:?}");
    }
    assert_eq!(
        lines
            .iter()
            .filter(|&&line| line == "Extended Fixture Skill")
            .count(),
        1
    );
}

fn cooldown(full: bool, key: CooldownKey, id: u32, remaining: f32, total: f32) -> ServerMessage {
    ServerMessage::Cooldowns {
        full,
        entries: vec![CooldownEntry {
            key,
            id,
            remaining,
            total,
        }],
    }
}

#[derive(Default)]
struct ProbeUi;

impl UiPlatform for ProbeUi {
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_purpose(&mut self, _: ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _: cs_formats::layout::Rect) {}
    fn clipboard_text(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&mut self, _: &str) {}
    fn set_cursor_shape(&mut self, _: CursorShape) {}
}

struct SoundProbe<'a> {
    front: &'a mut FrontRuntime,
    plays: usize,
}

impl FrameHost for SoundProbe<'_> {
    fn step(&mut self, step: FrameStep, time: FrameTime) {
        if step == FrameStep::Ui {
            self.plays += self
                .front
                .run_ui(&mut ProbeUi)
                .events
                .iter()
                .filter(|event| matches!(event, UiEvent::PlaySound { asset } if asset == READY))
                .count();
        } else {
            self.front.step(step, time);
        }
    }
}

#[test]
fn t_skc_07_shared_pie_ready_flash_early_free_and_zone_snapshot() {
    for square in [false, true] {
        let script = WorldScript::new(OWN)
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(0, cooldown(true, CooldownKey::Group, 4, 0.5, 2.0))],
            )
            .on_send(
                ClientMessage::Emote { action: 2 },
                [
                    (0, cooldown(false, CooldownKey::Skill, SKILL, 0.5, 0.5)),
                    (3, cooldown(false, CooldownKey::Skill, SKILL, 0.0, 0.5)),
                ],
            )
            .on_send(
                ClientMessage::Emote { action: 3 },
                [
                    (
                        0,
                        ServerMessage::ZoneChange {
                            zone: 15,
                            position: [0.0; 3],
                            heading: 0.0,
                        },
                    ),
                    (5, cooldown(true, CooldownKey::Group, 4, 10.0, 20.0)),
                ],
            );
        let (mut front, mut clock, _) = movement_session_from(script, &source(square), configure);
        open_skills(&mut front, &mut clock);
        place_by_right_click(&mut front, &mut clock, 0);
        place_by_right_click(&mut front, &mut clock, 1);
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        let mut probe = SoundProbe {
            front: &mut front,
            plays: 0,
        };
        clock.run(&mut probe);
        let list = draw(probe.front);
        let triangles: Vec<_> = list
            .quads
            .iter()
            .filter(|quad| quad.texture == UiTexture::SolidTriangle)
            .collect();
        assert_eq!(triangles.len(), 4);
        assert_eq!(triangles[0].rect[2] < triangles[0].rect[0], !square);
        for _ in 0..12 {
            if probe.plays > 0 {
                break;
            }
            clock.run(&mut probe);
        }
        assert_eq!(probe.plays, 1);
        for frame in [MOUSE_A, MOUSE_B] {
            let list = draw(probe.front);
            assert_eq!(
                list.quads
                    .iter()
                    .filter(|quad| quad.texture.asset_id() == Some(frame))
                    .count(),
                2
            );
        }
        probe
            .front
            .send_world(ClientMessage::Emote { action: 2 })
            .unwrap();
        for _ in 0..14 {
            clock.run(&mut probe);
        }
        assert_eq!(probe.plays, 1);
        assert!(
            !draw(probe.front)
                .quads
                .iter()
                .any(|quad| quad.texture == UiTexture::SolidTriangle)
        );
        probe
            .front
            .send_world(ClientMessage::Emote { action: 3 })
            .unwrap();
        for _ in 0..26 {
            clock.run(&mut probe);
        }
        assert_eq!(probe.front.world_player().unwrap().zone, 15);
        assert!(
            draw(probe.front)
                .quads
                .iter()
                .any(|quad| quad.texture == UiTexture::SolidTriangle)
        );
    }
}

#[test]
fn t_skc_07_cooldown_cover_draws_after_the_count_and_before_the_mouse_slot() {
    let fixture = source(false).with(
        "fonts/hotkey-fixture.ttf",
        include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
    );
    let script = WorldScript::new(OWN)
        .at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(100, 3))]))
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(0, cooldown(false, CooldownKey::Skill, SKILL, 1.0, 1.0))],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, |content| {
        configure(content);
        table(
            content,
            "skills",
            [RowInput::new(())
                .with("id", SKILL)
                .with("tree", TREE)
                .with("name", "skills.fixture")
                .with("icon", SKILL_ICON)
                .with("item", 100u32)],
        );
    });
    open_skills(&mut front, &mut clock);
    place_by_right_click(&mut front, &mut clock, 0);
    let slot = group_point(&front, "layout_b", "slot_0");
    right(&mut front, &mut clock, slot);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    loops(&mut front, &mut clock, 3);
    assert_eq!(bar_text(&front, "layout_b", "count"), "3");
    let count_node = group_node(&front, "layout_b", "count");
    let bar = front.ui.windows.named_window(BAR).unwrap();
    let tree = &mut front.ui.windows.window_mut(bar).unwrap().tree;
    let layout::NodeKind::Text(style) = &mut tree.node_mut(count_node).unwrap().kind else {
        panic!("expected the hotkey count text control");
    };
    style.colour = 0xff34_12a6;
    let list = draw(&mut front);
    let count = list
        .quads
        .iter()
        .position(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)) && quad.colour == 0xff34_12a6)
        .unwrap();
    let pie = list
        .quads
        .iter()
        .position(|quad| quad.texture == UiTexture::SolidTriangle)
        .unwrap();
    let mouse = list
        .quads
        .iter()
        .position(|quad| matches!(quad.texture.asset_id(), Some(MOUSE_A | MOUSE_B)))
        .unwrap();
    assert_eq!(list.quads[pie].colour, 0x8cf4_6161);
    assert!(count < pie && pie < mouse);
}

#[test]
fn t_tst_044_hotkey_sweep_matches_confirmed_reuse_ticks() {
    let script = WorldScript::new(OWN).on_send(
        ClientMessage::Emote { action: 1 },
        [
            (
                0,
                ServerMessage::SkillCastStart {
                    caster: OWN,
                    cast: 6,
                    skill: SKILL,
                    target: Some(OWN),
                    point: None,
                    cast_time: 0.2,
                    seq: None,
                },
            ),
            (
                8,
                ServerMessage::SkillFire {
                    caster: OWN,
                    cast: 6,
                    skill: SKILL,
                    target: Some(OWN),
                    point: None,
                    item: None,
                    landing: 0.0,
                    seq: None,
                    cooldown: Some(0.511),
                },
            ),
        ],
    );
    let (mut front, mut clock, _) = movement_session_at_step(script, &source(false), "0.01", configure);
    open_skills(&mut front, &mut clock);
    place_by_right_click(&mut front, &mut clock, 0);
    place_by_right_click(&mut front, &mut clock, 1);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    let triangles = |front: &mut FrontRuntime| {
        draw(front)
            .quads
            .into_iter()
            .filter(|quad| quad.texture == UiTexture::SolidTriangle)
            .collect::<Vec<_>>()
    };
    let fired = loop {
        step_player(&mut front, &mut clock);
        let confirmed = drain_world(&mut front)
            .iter()
            .any(|message| matches!(message, ServerMessage::SkillFire { cast: 6, .. }));
        if confirmed {
            break front.front_time().number;
        }
        assert!(
            triangles(&mut front).is_empty(),
            "sweep started before confirmation"
        );
        assert!(front.front_time().now < 3.0, "fixture did not confirm the cast");
    };
    // SKS-037 at the stub's advertised tick rate: ceil(0.511 × 30) = 16 ticks from fire.
    for frames in [10, 30, 53] {
        while front.front_time().number < fired + frames {
            step_player(&mut front, &mut clock);
        }
        let elapsed = frames as f32 * front.front_time().dt;
        let fraction = elapsed / (16.0 / 30.0);
        let share = 1.0 - fraction;
        let count = (6.0 * share).ceil() as usize;
        let wedges = triangles(&mut front);
        assert_eq!(wedges.len(), 2 * count, "two group slots at {elapsed}s");
        for fan in wedges.chunks_exact(count) {
            assert!(fan.iter().all(|quad| quad.colour == 0x8cf4_6161));
            let first = fan.first().unwrap();
            let last = fan.last().unwrap();
            let [x, y, start_x, start_y] = first.rect;
            let radius = y - last.uv[1];
            let (sin, cos) = (fraction * std::f32::consts::TAU).sin_cos();
            assert_close(start_x, x + radius * sin);
            assert_close(start_y, y - radius * cos);
            assert_close(last.uv[0], x);
        }
    }
    step_player(&mut front, &mut clock);
    assert!(triangles(&mut front).is_empty());
}

#[test]
fn t_skc_032_frame_over_slots_draws_between_pies_and_slot_text() {
    const BACKGROUND: &str = "icons/bar-slot-background.ktx2";
    const FRAME: &str = "icons/bar-frame.ktx2";
    const COUNT: u32 = 0xffaa_bb01;
    const NAME: u32 = 0xffaa_bb02;
    const PAGE: u32 = 0xffaa_bb03;

    for enabled in [true, false] {
        let mut source = hotbar_source();
        source.insert(
            "fonts/hotkey-fixture.ttf",
            include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
        );
        let path = "profile/skills.toml";
        let config = String::from_utf8(source.read(path, 32768).unwrap()).unwrap();
        source.insert(
            path,
            config.replace("icons=[]", "icons=['background']").replace(
                "[hotkeys.window]",
                &format!("[hotkeys.window]\nframe_over_slots={enabled}"),
            ),
        );
        let mut layout = bar_layout();
        let group = &mut layout.root.children[1];
        for child in &mut group.children {
            if let layout::NodeKind::Text(text) = &mut child.kind {
                text.font.role = "ui".into();
                text.colour = match child.id.as_str() {
                    "count" => COUNT,
                    "slot_0" => {
                        child.rect[3] = 50;
                        NAME
                    }
                    "page" => PAGE,
                    _ => unreachable!(),
                };
            }
        }
        for (id, asset) in [("background", BACKGROUND), ("frame", FRAME)] {
            let image = node(
                "root.children",
                id,
                "[5,5,25,25]",
                &format!("kind='image'\ntexture='{asset}'"),
            );
            group
                .children
                .extend(layout_source("[0,0,220,50]", &image).root.children);
            source.insert(asset, Vec::new());
        }
        source.insert("ui/hotkeys.cslayout", layout::write(&layout).unwrap());
        let script = WorldScript::new(OWN)
            .at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(100, 8))]))
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(0, cooldown(false, CooldownKey::Skill, SKILL, 5.0, 5.0))],
            );
        let (mut front, mut clock, _, _dir) = start_bar_from(script, &source);
        open_skills(&mut front, &mut clock);
        place_by_right_click(&mut front, &mut clock, 0);
        place_by_right_click(&mut front, &mut clock, 1);
        open_skills(&mut front, &mut clock);
        let slot = group_point(&front, "layout_b", "slot_0");
        right(&mut front, &mut clock, slot);
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        clock.run(&mut front);

        let bar = front.ui.windows.named_window(BAR).unwrap();
        let tree = &mut front.ui.windows.window_mut(bar).unwrap().tree;
        let name = tree.find(["layout_b", "slot_0"]).unwrap();
        tree.node_mut(name).unwrap().text = Some("Fixture Skill".into());
        let list = draw(&mut front);
        let mut layers = Vec::new();
        for quad in list.quads {
            let layer = match (quad.texture.asset_id(), &quad.texture, quad.colour) {
                (Some(BACKGROUND), _, _) => "background",
                (Some(FRAME), _, _) => "frame",
                (Some(SKILL_ICON), _, _) => "skill",
                (Some(MOUSE_A | MOUSE_B), _, _) => "mouse",
                (_, UiTexture::SolidTriangle, _) => "pie",
                (_, UiTexture::GlyphAtlas(_), COUNT) => "count",
                (_, UiTexture::GlyphAtlas(_), NAME) => "name",
                (_, UiTexture::GlyphAtlas(_), PAGE) => "page",
                _ => continue,
            };
            layers.push(layer);
        }
        layers.dedup_by(|next, previous| next == previous && *next != "skill");
        assert_eq!(
            layers.iter().filter(|&&layer| layer == "frame").count(),
            if enabled { 2 } else { 1 },
            "frame_over_slots={enabled} with layers {layers:?}"
        );
        let expected: &[_] = if enabled {
            &[
                "page",
                "background",
                "frame",
                "skill",
                "skill",
                "pie",
                "page",
                "frame",
                "mouse",
                "count",
                "name",
            ]
        } else {
            &[
                "name",
                "page",
                "background",
                "frame",
                "skill",
                "count",
                "skill",
                "pie",
                "mouse",
            ]
        };
        assert_eq!(layers, expected, "frame_over_slots={enabled}");
    }
}

#[test]
fn t_skc_032_skill_icons_share_the_configured_uv() {
    let mut fixture = source(false);
    let path = "profile/skills.toml";
    let config = String::from_utf8(fixture.read(path, 32768).unwrap()).unwrap();
    fixture.insert(path, format!("icon_uv=[0.125,0.25,0.875,0.75]\n{config}"));
    let script = WorldScript::new(OWN)
        .at(0, snapshot(0, 0, 20, vec![(at(BAG, 0), stack(100, 3))]))
        .at(0, update(true, vec![entry(1, None)], vec![]));
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, configure);
    open_skills(&mut front, &mut clock);
    place_by_right_click(&mut front, &mut clock, 0);
    open(&mut front, &mut clock);
    let cursor = point(&front, "skills", "slot_1");
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        cursor,
    );
    let list = draw(&mut front);
    let quads = |asset| {
        list.quads
            .iter()
            .filter(move |quad| quad.texture.asset_id() == Some(asset))
    };
    let skill_icons: Vec<_> = quads(SKILL_ICON).collect();
    assert_eq!(skill_icons.len(), 4);
    let uv = [0.125, 0.25, 0.875, 0.75];
    assert!(
        skill_icons
            .into_iter()
            .chain(quads(STATUS_ICON))
            .all(|quad| quad.uv == uv)
    );
    assert_eq!(quads(STATUS_ICON).count(), 1);
    assert_eq!(quads(ICON).next().unwrap().uv, [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn t_skc_060_cast_pie_can_be_scoped_to_the_fired_skill() {
    for per_group in [true, false] {
        let mut fixture = source(false);
        let path = "profile/skills.toml";
        let config = String::from_utf8(fixture.read(path, 32768).unwrap()).unwrap();
        fixture.insert(path, format!("{config}per_group={per_group}\n"));
        let strings = "strings/en/skills.toml";
        let config = String::from_utf8(fixture.read(strings, 32768).unwrap()).unwrap();
        fixture.insert(
            strings,
            format!("{config}\n'skills.messages.cooldown_group'='Group is busy'\n"),
        );
        let script = WorldScript::new(OWN)
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(
                    0,
                    ServerMessage::SkillFire {
                        caster: OWN,
                        cast: 42,
                        skill: SKILL,
                        target: None,
                        point: None,
                        item: None,
                        landing: 0.0,
                        seq: None,
                        cooldown: Some(5.0),
                    },
                )],
            )
            .on_send(
                ClientMessage::Emote { action: 2 },
                [(0, cooldown(false, CooldownKey::Group, 4, 10.0, 20.0))],
            );
        let (mut front, mut clock, _) = movement_session_from(script, &fixture, configure);
        open_skills(&mut front, &mut clock);
        for index in [0, 1, 0] {
            place_by_right_click(&mut front, &mut clock, index);
        }
        let centres = |front: &mut FrontRuntime| {
            draw(front)
                .quads
                .into_iter()
                .filter(|quad| quad.texture == UiTexture::SolidTriangle)
                .map(|quad| quad.rect[0] as i32)
                .collect::<std::collections::BTreeSet<_>>()
        };
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        loops(&mut front, &mut clock, 3);
        assert_eq!(centres(&mut front).len(), if per_group { 3 } else { 2 });
        assert!(front.skill_light_check(SECOND));
        front.request_cast(SECOND, None);
        step_player(&mut front, &mut clock);
        assert_eq!(front.hud().unwrap().lines().back().unwrap().text, "Group is busy");
        front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
        loops(&mut front, &mut clock, 3);
        assert_eq!(centres(&mut front).len(), 3);
    }
}

#[test]
fn t_sks_057_move_override_and_attack_rate_follow_their_own_stats() {
    use cs_client::session::messages::StatValue;
    let stats = |movement: Option<i32>, attack: Option<i32>| ServerMessage::SelfStats {
        hp: 50,
        hp_max: 50,
        mp: 10,
        mp_max: 10,
        experience: 0,
        hp_source: None,
        attack_interval: None,
        stats: [
            movement.map(|value| StatValue { id: 17, value }),
            attack.map(|value| StatValue { id: 18, value }),
        ]
        .into_iter()
        .flatten()
        .collect(),
    };
    let mut slow = entry(2, None);
    slow.beneficial = false;
    let script = WorldScript::new(OWN)
        .on_send(
            ClientMessage::Emote { action: 1 },
            [
                (0, update(true, vec![entry(1, None)], vec![])),
                (0, stats(Some(150), Some(100))),
            ],
        )
        .on_send(
            ClientMessage::Emote { action: 2 },
            [(0, update(false, vec![slow], vec![])), (0, stats(Some(40), None))],
        )
        .on_send(
            ClientMessage::Emote { action: 3 },
            [
                (0, update(false, vec![], vec![2])),
                (0, stats(Some(150), Some(125))),
            ],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source(false), configure);
    key(&mut front, KeyCode::KeyW, true);
    step_player(&mut front, &mut clock);
    for (action, movement, attack) in [(1, 1.5, 1.0), (2, 0.4, 1.0), (3, 1.5, 1.25)] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        step_player(&mut front, &mut clock);
        assert_eq!(front.world_controls().unwrap().animation().2, movement);
        assert_eq!(store(&front).own_entity().unwrap().attack_rate(), attack);
    }
}
