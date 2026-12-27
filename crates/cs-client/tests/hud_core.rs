//! Headless HUD acceptance through the scripted world session and M4 UI.

#![allow(clippy::panic, clippy::unwrap_used)]

use std::time::Duration;

use cs_client::{
    front::{
        FrontOptions, FrontRuntime, Screen, ScreenAction, StartupChecks, messages::Credential,
        roles::FrontContent, stub::StubConfig,
    },
    hud::{self, Event, Line, rules::Subject},
    session::{
        messages::{
            AttackOutcome, ClientMessage, EntityKind, LevelExperience, ServerMessage, SocialTag, SpawnPlayer,
        },
        stub::{WorldRecording, WorldScript},
    },
};
use cs_engine::{
    clock::{FrameClock, FrameTime},
    frame::{FrameHost, FrameLoop, FrameStep},
};
use cs_formats::layout::{LayoutNode, Rect};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
    PhysicalKey,
};
use cs_profile::{
    MemorySource, Profile,
    engine::{
        self,
        hud::{ColourRuleUse, HudString, Relation, RelationUse},
    },
};
use cs_testdata::{front::login, hud as fixture};
use cs_ui::{
    BoxAnswer, CursorShape, UiEvent, UiPlatform,
    controls::ControlState,
    input::ImePurpose,
    placement::UiScale,
    tree::{ButtonVisual, UiNode},
};
use cs_world::effects::{
    motion::Motion,
    request::{Destination, EntityJoint},
};

const OWN: u32 = 17;
const OTHER: u32 = 21;
const CHARACTER: &str = r#"
[[characters]]
slot = 0
id = 42
name = "Test Player"
nation = 1
race = 1
class = 9
level = 7
zone = 14
"#;

#[derive(Default)]
struct Platform {
    background: bool,
    attention: usize,
}

impl UiPlatform for Platform {
    fn request_attention(&mut self) {
        self.attention += 1;
    }
    fn window_focused(&self) -> bool {
        !self.background
    }
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_purpose(&mut self, _: ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _: Rect) {}
    fn clipboard_text(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&mut self, _: &str) {}
    fn set_cursor_shape(&mut self, _: CursorShape) {}
}

struct Host {
    front: FrontRuntime,
    platform: Platform,
    sounds: Vec<String>,
    arrival_area: Option<(u16, cs_formats::zone::Zone)>,
}

impl FrameHost for Host {
    fn step(&mut self, step: FrameStep, time: FrameTime) {
        if step == FrameStep::Ui {
            if self.front.screen() == Screen::World
                && let Some((zone, asset)) = &self.arrival_area
                && let Some(player) = self.front.world_player().filter(|player| player.zone == *zone)
            {
                self.front.update_hud_zone(*zone, asset, player.position);
            }
            let frame = self.front.run_ui(&mut self.platform);
            self.sounds.extend(frame.events.into_iter().filter_map(|event| {
                if let UiEvent::PlaySound { asset } = event {
                    Some(asset)
                } else {
                    None
                }
            }));
        } else {
            self.front.step(step, time);
        }
    }
}

struct Session {
    host: Host,
    frames: FrameLoop,
    recording: WorldRecording,
}

impl Session {
    fn new(source: &MemorySource, script: WorldScript) -> Self {
        Self::localized(source, script, "en")
    }

    fn localized(source: &MemorySource, script: WorldScript, language: &str) -> Self {
        Self::with_schema(source, script, language, engine::profile_schema().unwrap())
    }

    fn with_schema(
        source: &MemorySource,
        script: WorldScript,
        language: &str,
        schema: cs_profile::ProfileSchema,
    ) -> Self {
        let mut session = Self::at_world(source, script, language, schema);
        session.advance(1);
        session
    }

    fn at_world(
        source: &MemorySource,
        script: WorldScript,
        language: &str,
        schema: cs_profile::ProfileSchema,
    ) -> Self {
        Self::at_world_with_character(source, script, language, schema, CHARACTER)
    }

    fn at_world_with_character(
        source: &MemorySource,
        script: WorldScript,
        language: &str,
        schema: cs_profile::ProfileSchema,
        character: &str,
    ) -> Self {
        Self::at_world_sized(source, script, language, schema, character, [1024, 768])
    }

    /// Enters the world with the UI already at `viewport`, so the HUD is first placed at that size.
    fn at_world_sized(
        source: &MemorySource,
        script: WorldScript,
        language: &str,
        schema: cs_profile::ProfileSchema,
        character: &str,
        viewport: [u32; 2],
    ) -> Self {
        let stub = StubConfig::parse(login::stub(character, "").as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(script);
        let recording = stub.world_recording();
        let tables = engine::engine_tables().unwrap();
        // A package with rule scripts loads them in the client's sandbox, as a release does.
        let (profile, rules) = cs_engine::assets::load_item_profile(source, &schema, &tables).unwrap();
        let mut content = FrontContent::load(profile.profile().clone(), source).unwrap();
        content.set_skill_rule_host(rules.map(|host| std::sync::Arc::new(std::sync::Mutex::new(host))));
        let options = FrontOptions {
            language: language.into(),
            loading_wait: Duration::ZERO,
            startup: StartupChecks {
                developer: true,
                ..FrontOptions::default().startup
            },
            ..FrontOptions::default()
        };
        let front = FrontRuntime::new(
            options,
            Profile::defaults(&schema, &tables),
            Ok(content),
            Box::new(stub),
        )
        .unwrap();
        let mut session = Self {
            host: Host {
                front,
                platform: Platform::default(),
                sounds: Vec::new(),
                arrival_area: None,
            },
            frames: FrameLoop::new(
                FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
                true,
            ),
            recording,
        };
        session.front().resize_ui(viewport, UiScale::default());
        session.until(|front| front.screen() == Screen::Login);
        session.front().queue_action(ScreenAction::LoginSubmit {
            account: Credential(login::ACCOUNT.into()),
            password: Credential(login::PASSWORD.into()),
        });
        session.until(|front| !front.worlds().is_empty());
        session
            .front()
            .queue_action(ScreenAction::WorldListConnect { world: 1 });
        session.until(|front| front.screen() == Screen::CharacterSelect);
        session.front().queue_action(ScreenAction::SelectStart);
        session.until(|front| front.screen() == Screen::World);
        session
    }

    fn front(&mut self) -> &mut FrontRuntime {
        &mut self.host.front
    }

    fn until(&mut self, condition: impl Fn(&FrontRuntime) -> bool) {
        for _ in 0..160 {
            if condition(&self.host.front) {
                return;
            }
            self.advance(1);
        }
        panic!("script did not advance from {:?}", self.host.front.screen());
    }

    fn advance(&mut self, frames: usize) {
        for _ in 0..frames {
            self.frames.run(&mut self.host);
        }
    }

    fn trigger(&mut self, action: u16) {
        self.front().send_world(ClientMessage::Emote { action }).unwrap();
        self.advance(1);
    }

    fn window(&self, role: &str) -> &cs_ui::windows::UiWindow {
        let ui = &self.host.front.ui.windows;
        ui.window(ui.named_window(role).unwrap()).unwrap()
    }

    fn node(&self, role: &str, path: &[&str]) -> &UiNode {
        let tree = &self.window(role).tree;
        tree.node(tree.find(path).unwrap()).unwrap()
    }

    fn value(&self, role: &str, path: &[&str]) -> f64 {
        let ControlState::Progress(progress) = &self.node(role, path).control else {
            panic!("expected a progress bar at {path:?}");
        };
        progress.value()
    }

    fn button(&mut self, role: &str, path: &[&str]) {
        let [l, t, r, b] = self.node(role, path).rect;
        let point = [(l + r) / 2, (t + b) / 2];
        self.mouse(point, ButtonState::Pressed);
        self.mouse(point, ButtonState::Released);
    }

    fn mouse(&mut self, point: [i32; 2], state: ButtonState) {
        let [x, y] = point.map(f64::from);
        self.front().queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position: CursorPosition { x, y },
            synthetic: false,
        });
        self.advance(1);
    }

    fn key(&mut self, code: KeyCode) {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            let logical = match code {
                KeyCode::Enter => LogicalKey::Named(NamedKey::Enter),
                KeyCode::Escape => LogicalKey::Named(NamedKey::Escape),
                _ => LogicalKey::Character("fixture".into()),
            };
            self.front().queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(code),
                logical,
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            }));
            self.advance(1);
        }
    }

    fn drag(&mut self, from: [i32; 2], to: [i32; 2]) {
        self.mouse(from, ButtonState::Pressed);
        let [x, y] = to.map(f64::from);
        self.front()
            .queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
        self.advance(1);
        self.mouse(to, ButtonState::Released);
    }

    fn lines(&self) -> Vec<&Line> {
        self.host.front.hud().unwrap().lines().iter().collect()
    }
}

fn load(source: &MemorySource) -> Profile {
    Profile::load(
        source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
    .unwrap()
}

fn stats(
    hp: u32,
    hp_max: u32,
    mp: u32,
    mp_max: u32,
    experience: u64,
    hp_source: Option<u32>,
) -> ServerMessage {
    ServerMessage::SelfStats {
        hp,
        hp_max,
        mp,
        mp_max,
        stats: Vec::new(),
        experience,
        hp_source,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
    }
}

fn level(id: u32, level: u16, own: Option<(u64, u64)>) -> ServerMessage {
    ServerMessage::LevelChange {
        id,
        level,
        own: own.map(|(experience, experience_next)| LevelExperience {
            experience,
            experience_next,
        }),
    }
}

fn spawn() -> ServerMessage {
    ServerMessage::EntitySpawn {
        id: OTHER,
        kind: EntityKind::Player,
        template: 0,
        name: "<b>Fixture</b>".into(),
        position: [3.0, 0.0, 1.0],
        heading: 0.0,
        nation: 2,
        level: 7,
        hp_pct: 100,
        state: 0,
        appearance: Vec::new(),
        equipment: Vec::new(),
        zone_object: None,
        form: None,
        player: Some(SpawnPlayer { race: 1, class: 9 }),
        wear: None,
        social: Some(SocialTag {
            clan: None,
            mark: 0,
            room: None,
        }),
        standing: None,
        companion: None,
        reach_radius: None,
        arrival: None,
        npc_type: None,
    }
}

fn reply(script: WorldScript, action: u16, messages: Vec<ServerMessage>) -> WorldScript {
    script.on_send(
        ClientMessage::Emote { action },
        messages.into_iter().map(|message| (0, message)),
    )
}

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 0.01,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn t_hud_01_profile_layouts_remaps_and_missing_features() {
    let source = fixture::source(fixture::HUD, false).unwrap();
    let profile = load(&source);
    let content = FrontContent::load(profile, &source).unwrap();
    for role in cs_profile::engine::hud::WindowRole::ALL {
        assert!(
            content
                .layouts
                .contains_key(&format!("ui/hud/{}.cslayout", role.name()))
        );
    }
    let mut full = Session::new(&source, WorldScript::new(OWN));
    assert_eq!(
        full.node("hp_bar", &["health_value"]).text.as_deref(),
        Some("1/1")
    );
    assert_eq!(
        full.node("hp_bar", &["text_id"]).text.as_deref(),
        Some("Test Player")
    );
    assert!(full.window("hp_bar").visible() && full.window("task_bar").visible());
    assert!(full.window("info_box").visible() && full.window("chat").visible());
    assert!(!full.window("target_bar").visible() && !full.window("minimap").visible());
    assert!(
        !full.node("hp_bar", &["img_mail_normal"]).hidden,
        "Q-344 authored visibility"
    );
    assert!(full.node("hp_bar", &["img_mail_on"]).hidden);
    full.key(KeyCode::Enter);
    assert!(full.window("chat").tree.focused_entry().is_some());

    let absent = fixture::source(fixture::HUD, true).unwrap();
    let content = FrontContent::load(load(&absent), &absent).unwrap();
    assert!(
        HudString::CommandUnavailable
            .resolve(&content.profile, &content.strings, "en")
            .is_none()
    );
    let script = reply(WorldScript::new(OWN), 10, vec![stats(2, 3, 0, 0, 0, None)]);
    let mut absent = Session::new(&absent, script);
    assert_eq!(
        absent
            .node("hp_bar", &["nearby", "text_position"])
            .text
            .as_deref(),
        Some("[hud.coords.text]")
    );
    let missing: Vec<_> = absent.host.front.hud().unwrap().missing_bindings().collect();
    assert!(missing.contains(&("info_box", "")));
    assert!(missing.contains(&("ui/hud/hp_bar.cslayout", "Text_HP")));
    absent.trigger(10);
    let ControlState::List(chat) = &absent.node("chat", &["text0"]).control else {
        panic!("expected chat output")
    };
    assert_eq!(chat.rows()[0].text, "+1 HP");

    let schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let unknown = source.clone().with("profile/hud.toml", "exp.mystery = 1");
    assert!(Profile::load(&unknown, &schema, &tables).is_err());
    let oversize = source.with(
        "profile/hud.toml",
        format!(
            "taskbar.buttons = [{}]",
            "{ control = 'button', action = 'none' },".repeat(33)
        ),
    );
    assert!(Profile::load(&oversize, &schema, &tables).is_err());
}

#[test]
fn hud_002_resolves_controls_for_the_playing_nation() {
    use cs_formats::layout;
    use cs_profile::{ProfileSource, engine::ui_bindings::WindowTable};
    use std::collections::BTreeMap;

    let values = fixture::HUD.replace(
        "text_hp = \"health_value\"",
        "text_hp = { 1 = \"health_value\", 2 = \"fixture_health\" }",
    );
    let mut source = fixture::source(&values, false).unwrap();
    let asset = "ui/hud/hp_bar.cslayout";
    let mut layout = layout::read(&source.read(asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let label = layout
        .root
        .children
        .iter()
        .find(|node| node.id == "health_value")
        .unwrap()
        .clone();
    for id in ["fixture_health", "Text_HP"] {
        let mut label = label.clone();
        label.id = id.into();
        layout.root.children.push(label);
    }
    source.insert(asset, layout::write(&layout).unwrap());

    let profile = load(&source);
    let tables = BTreeMap::new();
    let windows = WindowTable::new(&profile, &tables);
    let candidates = ["health_value", "fixture_health", "Text_HP"];
    for (nation, expected) in (1..=3).zip(candidates) {
        let result = windows.expand_for_class("hp_bar", nation, Some(9), &layout.root);
        let path = result
            .bindings
            .iter()
            .find(|entry| entry.path == "Text_HP")
            .and_then(|entry| entry.node.as_deref());
        let Some([index]) = path else {
            panic!("expected a root child");
        };
        assert_eq!(layout.root.children.get(*index).unwrap().id, expected);

        if nation == 3 {
            continue;
        }
        let character = CHARACTER.replace("nation = 1", &format!("nation = {nation}"));
        let mut session = Session::at_world_with_character(
            &source,
            WorldScript::new(OWN),
            "en",
            engine::profile_schema().unwrap(),
            &character,
        );
        session.advance(1);
        for candidate in candidates {
            assert_eq!(
                session.node("hp_bar", &[candidate]).text.as_deref(),
                (candidate == expected).then_some("1/1"),
                "nation {nation}, control {candidate}"
            );
        }
        assert!(
            !session
                .host
                .front
                .hud()
                .unwrap()
                .missing_bindings()
                .any(|entry| entry == (asset, "Text_HP"))
        );
    }
}

#[test]
fn t_hud_02_vitals_experience_and_hidden_progress() {
    let mut script = WorldScript::new(OWN).at(0, spawn());
    script = reply(
        script,
        10,
        vec![
            level(OWN, 8, Some((100, 1000))),
            stats(70, 100, 60, 80, 100, None),
        ],
    );
    script = reply(script, 11, vec![stats(40, 100, 30, 80, 200, Some(OTHER))]);
    script = reply(script, 12, vec![stats(90, 100, 60, 80, 160, None)]);
    script = reply(script, 13, vec![stats(90, 0, 60, 0, 160, None)]);
    let mut session = Session::new(&fixture::source(fixture::HUD, false).unwrap(), script);
    let hp = &["progress_hp"];
    let mp = &["Progress_MSP"];
    let xp = &["base_task01", "xp_fill"];
    near(session.value("hp_bar", hp), 100.0);
    near(session.value("task_bar", xp), 0.0);
    session.trigger(10);
    near(session.value("task_bar", xp), 1000.0);
    session.front().refresh_hud_vitals();
    // HUD-010 (Q-1093): refreshing with the same target preserves the delay and motion.
    near(session.value("hp_bar", hp), 100.0);
    near(session.value("hp_bar", mp), 0.0);
    session.advance(1);
    near(session.value("hp_bar", hp), 100.0);
    session.advance(1);
    near(session.value("hp_bar", hp), 95.0);
    near(session.value("hp_bar", mp), 5.0);
    session.advance(14);
    near(session.value("hp_bar", hp), 70.0);
    near(session.value("hp_bar", mp), 75.0);
    session.trigger(11);
    near(session.value("hp_bar", hp), 70.0);
    near(session.value("task_bar", xp), 1000.0);
    session.advance(2);
    near(session.value("hp_bar", hp), 65.0);
    near(session.value("hp_bar", mp), 70.0);
    near(session.value("task_bar", xp), 1010.0);
    near(session.value("task_bar", &["base_task00", "xp_fill"]), 1000.0);
    session.trigger(12);
    near(session.value("hp_bar", hp), 65.0);
    session.advance(1);
    near(session.value("hp_bar", hp), 65.0);
    let ui = &mut session.front().ui.windows;
    let id = ui.named_window("hp_bar").unwrap();
    ui.hide_immediately(id);
    session.advance(6);
    near(session.value("hp_bar", hp), 65.0);
    session.front().ui.windows.show(id, true);
    session.advance(1);
    near(session.value("hp_bar", hp), 70.0);
    session.advance(8);
    near(session.value("hp_bar", hp), 90.0);
    near(session.value("hp_bar", mp), 75.0);
    session.trigger(13);
    near(session.value("hp_bar", hp), 90.0);
    near(session.value("hp_bar", mp), 75.0);
    assert_eq!(
        session.node("hp_bar", &["health_value"]).text.as_deref(),
        Some("90/100")
    );
    assert_eq!(
        session
            .node("task_bar", &["base_task01", "str_exp"])
            .text
            .as_deref(),
        Some("16.00%")
    );
    let lines = session.lines();
    for (text, colour) in [
        ("<b>Fixture</b>: -30 HP", 0xffff3b3b),
        ("-30 energy", 0xffff3b3b),
        ("+50 HP", 0xff6565ff),
        ("+30 energy", 0xff6565ff),
    ] {
        assert!(
            lines.iter().any(|line| **line
                == Line {
                    text: text.into(),
                    colour
                }),
            "{lines:?}"
        );
    }
}

#[test]
fn t_hud_04_relations_marks_zone_rules_and_level_override() {
    let source = fixture::source(fixture::HUD, false).unwrap();
    let profile = load(&source);
    let mut session = Session::new(&source, WorldScript::new(OWN).at(0, spawn()));
    let player = session.host.front.world_player().unwrap();
    let (nation, zone) = (player.character.summary.nation, player.zone);
    let opponent = std::iter::from_fn(|| session.front().poll_world())
        .find_map(|message| match message {
            ServerMessage::EntitySpawn {
                id: OTHER,
                kind,
                nation,
                ..
            } => Some(Subject {
                local: false,
                kind,
                nation,
                npc_type: 0,
            }),
            _ => None,
        })
        .unwrap();
    let nations = cs_profile::engine::hud::neutral_nations(&profile);
    let types = cs_profile::engine::hud::neutral_types(&profile);
    assert_eq!(
        hud::rules::relation(opponent, nation, zone, RelationUse::Target, &nations, &types),
        Some(Relation::PlayerEnemy),
    );
    let bands = cs_profile::engine::hud::target_level_colours(&profile);
    let eligible = cs_profile::engine::hud::target_level_colour_for(&profile);
    let rules = ColourRuleUse::Target.colours(&profile);
    let kind = EntityKind::Monster;
    for (subject, zone, usage, expected) in [
        (
            Subject {
                local: true,
                kind: EntityKind::Player,
                nation: 1,
                npc_type: 0,
            },
            14,
            RelationUse::Target,
            Relation::SelfPlayer,
        ),
        (
            Subject {
                local: false,
                kind: EntityKind::Player,
                nation: 1,
                npc_type: 0,
            },
            14,
            RelationUse::Name,
            Relation::PlayerAlly,
        ),
        (
            Subject {
                local: false,
                kind: EntityKind::Player,
                nation: 2,
                npc_type: 0,
            },
            14,
            RelationUse::Name,
            Relation::PlayerEnemy,
        ),
        (
            Subject {
                local: false,
                kind,
                nation: 1,
                npc_type: 5,
            },
            14,
            RelationUse::Name,
            Relation::NpcAlly,
        ),
        (
            Subject {
                local: false,
                kind,
                nation: 2,
                npc_type: 5,
            },
            14,
            RelationUse::Name,
            Relation::NpcNeutral,
        ),
        (
            Subject {
                local: false,
                kind,
                nation: 2,
                npc_type: 4,
            },
            14,
            RelationUse::Name,
            Relation::NpcEnemy,
        ),
        (
            Subject {
                local: false,
                kind,
                nation: 2,
                npc_type: 5,
            },
            15,
            RelationUse::Name,
            Relation::NpcEnemy,
        ),
        (
            Subject {
                local: false,
                kind,
                nation: 2,
                npc_type: 5,
            },
            14,
            RelationUse::Target,
            Relation::NpcEnemy,
        ),
        (
            Subject {
                local: false,
                kind,
                nation: 0,
                npc_type: 0,
            },
            15,
            RelationUse::Target,
            Relation::NpcNeutral,
        ),
    ] {
        assert_eq!(
            hud::rules::relation(subject, 1, zone, usage, &nations, &types),
            Some(expected)
        );
    }
    let choose = |kind, relation, party| {
        hud::rules::appearance(&rules, relation, kind, 1, |mark| party && mark == "party").colour
    };
    assert_eq!(choose(EntityKind::Npc, Relation::NpcEnemy, true), 0xff333333);
    assert_eq!(choose(kind, Relation::NpcEnemy, false), 0xff222222);
    assert_eq!(choose(kind, Relation::NpcEnemy, true), 0xff111111);
    assert_eq!(choose(kind, Relation::NpcAlly, true), 0xff444444);
    assert_eq!(
        hud::rules::level_colour(Relation::NpcEnemy, &eligible, &bands, 7, 8),
        Some(0xff040404)
    );
    assert_eq!(
        hud::rules::level_colour(Relation::NpcAlly, &eligible, &bands, 7, 8),
        None
    );
    let minimap = ColourRuleUse::Minimap.colours(&profile);
    assert!(hud::rules::appearance(&minimap, Relation::NpcEnemy, kind, 1, |mark| mark == "party").on_top);
    let plates = ColourRuleUse::PlayerPlate.colours(&profile);
    assert_eq!(
        hud::rules::appearance(&plates, Relation::PlayerAlly, EntityKind::Player, 1, |mark| mark
            == "party"
            || mark == "title:1")
        .colour,
        0xffffff00
    );
}

#[test]
fn t_hud_17_level_changes_exp_notifications_and_effects() {
    let mut script = WorldScript::new(OWN).at(0, spawn());
    script = reply(script, 20, vec![level(OWN, 8, Some((50, 1000)))]);
    script = reply(
        script,
        21,
        vec![stats(1, 1, 0, 0, 60, None), stats(1, 1, 0, 0, 75, None)],
    );
    script = reply(
        script,
        22,
        vec![
            level(OTHER, 8, None),
            level(OTHER, 8, None),
            level(OTHER, 7, None),
        ],
    );
    script = reply(
        script,
        23,
        vec![level(OWN, 7, Some((450, 500))), level(OWN, 7, Some((0, 0)))],
    );
    script = reply(
        script,
        24,
        vec![
            ServerMessage::ExperienceBonus { id: OWN, times: 2 },
            ServerMessage::ExperienceBonus { id: OTHER, times: 2 },
            ServerMessage::ExperienceBonus { id: OTHER, times: 3 },
            ServerMessage::ExperienceBonus { id: 999, times: 2 },
        ],
    );
    // Per-level experience, as the level steps below are written (HUD-181, Q-1921).
    let mut session = Session::new(&level_source("per_level", &[]), script);
    session.trigger(20);
    near(session.value("task_bar", &["base_task01", "xp_fill"]), 500.0);
    assert_eq!(session.node("hp_bar", &["text_level"]).text.as_deref(), Some("8"));
    let events = session.front().take_hud_events();
    // FXR-098 plays level_up on the entity with fixed motion.
    assert!(
        matches!(events.as_slice(), [Event::RefreshStatusAndSkills, Event::HelperLevelUp, Event::Effect(effect)]
        if effect.destination.entity() == Some(OWN) && effect.effect_id == 70 && effect.motion == Motion::Fixed)
    );
    assert_eq!(
        session
            .node("task_bar", &["base_task01", "base_right", "btn_00"])
            .button_visual,
        ButtonVisual::Blinking
    );
    session.trigger(21);
    session.trigger(22);
    let events = session.front().take_hud_events();
    assert!(
        matches!(events.as_slice(), [Event::Effect(effect)]
        if effect.destination.entity() == Some(OTHER) && effect.effect_id == 71 && effect.motion == Motion::Fixed),
        "{events:?}"
    );
    session.trigger(23);
    near(session.value("task_bar", &["base_task01", "xp_fill"]), 9000.0);
    assert_eq!(session.node("hp_bar", &["text_level"]).text.as_deref(), Some("7"));
    assert!(matches!(
        session.front().take_hud_events().as_slice(),
        [Event::RefreshStatusAndSkills]
    ));
    session.trigger(24);
    let events = session.front().take_hud_events();
    assert!(
        matches!(events.as_slice(), [Event::Effect(own), Event::Effect(other)]
        if own.effect_id == 72 && other.effect_id == 72
        && own.destination.entity() == Some(OWN) && other.destination.entity() == Some(OTHER))
    );
    assert_eq!(
        session
            .lines()
            .iter()
            .map(|line| (line.text.as_str(), line.colour))
            .collect::<Vec<_>>(),
        [
            ("+50 XP", 0xffffff00),
            ("+15 XP", 0xffffff00),
            ("-125 XP", 0xffffff00),
            ("Bonus 2", 0xffffff00)
        ]
    );
    session.button("task_bar", &["base_task01", "base_right", "btn_00"]);
    assert_ne!(
        session
            .node("task_bar", &["base_task01", "base_right", "btn_00"])
            .button_visual,
        ButtonVisual::Blinking
    );
}

/// Replaces the root of the fixture layout of HUD window `window` with `edit` applied to it.
fn edit_layout(source: &mut MemorySource, window: &str, edit: impl FnOnce(&mut LayoutNode)) {
    let id = format!("ui/hud/{window}.cslayout");
    let bytes = cs_profile::ProfileSource::read(&*source, &id, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut layout = cs_formats::layout::read(&bytes).unwrap();
    edit(&mut layout.root);
    source.insert(id, cs_formats::layout::write(&layout).unwrap());
}

/// HUD-032 (Q-1961): the HUD fixture with a status bar that holds the experience roles under its own IDs, which the
/// profile maps: a level bar, a tenth bar and a percent text. With `task_bar_exp` false the task bar has no
/// experience controls and the profile leaves its roles unused.
fn status_bar_exp_source(task_bar_exp: bool) -> MemorySource {
    let hp_ids = r#"ids = { text_hp = "health_value", group_minimap = "nearby" }"#;
    let task_ids = r#"ids = { progress_exp = "xp_fill" }"#;
    assert!(fixture::HUD.contains(hp_ids) && fixture::HUD.contains(task_ids));
    let mut hud = fixture::HUD.replace(
        hp_ids,
        r#"ids = { text_hp = "health_value", group_minimap = "nearby", progress_exp = "Bar_LevelP",
  progress_exp_tenth = "Bar_LevelC", str_exp = "Label_LevelP" }"#,
    );
    if !task_bar_exp {
        hud = hud.replace(task_ids, r#"ids = { progress_exp = "", str_exp = "" }"#);
    }
    let mut source = fixture::source(&hud, false).unwrap();
    edit_layout(&mut source, "hp_bar", |root| {
        let copy = |id: &str, from: &str, rect: Rect| {
            let mut node = root.children.iter().find(|node| node.id == from).unwrap().clone();
            node.id = id.into();
            node.rect = rect;
            node
        };
        let added = [
            copy("Bar_LevelP", "Progress_MSP", [5, 86, 150, 92]),
            copy("Bar_LevelC", "Progress_MSP", [5, 93, 150, 96]),
            copy("Label_LevelP", "Text_MSP", [40, 86, 110, 98]),
        ];
        root.children.extend(added);
    });
    if !task_bar_exp {
        fn strip(node: &mut LayoutNode) {
            node.children
                .retain(|child| !matches!(child.id.as_str(), "xp_fill" | "str_exp"));
            node.children.iter_mut().for_each(strip);
        }
        edit_layout(&mut source, "task_bar", strip);
    }
    source
}

fn text(session: &Session, role: &str, path: &[&str]) -> Option<String> {
    session.node(role, path).text.clone()
}

// TST-044 regression for HUD-032 (Q-1961): a converted status bar holds the level bar, the tenth bar and the
// percent text under its own IDs and the task bar holds none of them. Entry, level changes and experience changes
// show in the status bar: the level bar moves smoothly, the tenth bar is set at once.
#[test]
fn hud_032_q_1961_status_bar_shows_experience_without_task_bar_controls() {
    let mut script = WorldScript::new(OWN).at(0, spawn());
    script = reply(script, 30, vec![level(OWN, 8, Some((450, 2000)))]);
    script = reply(script, 31, vec![stats(1, 1, 0, 0, 630, None)]);
    script = reply(script, 32, vec![stats(1, 1, 0, 0, 810, None)]);
    script = reply(script, 33, vec![level(OWN, 9, Some((5, 0)))]);
    let mut session = Session::new(&status_bar_exp_source(false), script);
    let (bar, tenth, label) = (&["Bar_LevelP"], &["Bar_LevelC"], &["Label_LevelP"]);
    let task_bar = &session.window("task_bar").tree;
    for variant in ["base_task00", "base_task01"] {
        assert!(
            task_bar.find([variant, "xp_fill"]).is_none() && task_bar.find([variant, "str_exp"]).is_none()
        );
    }
    // EnterWorld: the scripted entry has no experience.
    near(session.value("hp_bar", bar), 0.0);
    near(session.value("hp_bar", tenth), 0.0);
    assert_eq!(text(&session, "hp_bar", label).as_deref(), Some("0.00%"));
    // A level change sets every bar at once: t = 200, 450 mod 200 = 50.
    session.trigger(30);
    near(session.value("hp_bar", bar), 2250.0);
    near(session.value("hp_bar", tenth), 25.0);
    assert_eq!(text(&session, "hp_bar", label).as_deref(), Some("22.50%"));
    // An experience gain: 630 mod 200 = 30.
    session.trigger(31);
    near(session.value("hp_bar", bar), 2250.0);
    near(session.value("hp_bar", tenth), 15.0);
    assert_eq!(text(&session, "hp_bar", label).as_deref(), Some("31.50%"));
    session.advance(2);
    near(session.value("hp_bar", bar), 2260.0);
    session.advance(100);
    near(session.value("hp_bar", bar), 3150.0);
    // Into the next tenth: 810 mod 200 = 10; the tenth bar does not run back through the whole bar.
    session.trigger(32);
    near(session.value("hp_bar", tenth), 5.0);
    assert_eq!(text(&session, "hp_bar", label).as_deref(), Some("40.50%"));
    session.advance(100);
    near(session.value("hp_bar", bar), 4050.0);
    // With no experience_next both bars and the percent are empty.
    session.trigger(33);
    near(session.value("hp_bar", bar), 0.0);
    near(session.value("hp_bar", tenth), 0.0);
    assert_eq!(text(&session, "hp_bar", label).as_deref(), Some("0.00%"));
}

// HUD-032 (Q-1961): with the experience roles in both windows, the task bar and the status bar show the same values
// and move together, frame by frame. Set at once, both task-bar variants agree too; moving, only the shown variant
// is compared, since a hidden bar does not advance (HUD-010).
#[test]
fn hud_032_q_1961_experience_in_both_windows_moves_together() {
    let mut script = WorldScript::new(OWN).at(0, spawn());
    script = reply(script, 40, vec![level(OWN, 8, Some((100, 1000)))]);
    script = reply(script, 41, vec![stats(1, 1, 0, 0, 360, None)]);
    let mut session = Session::new(&status_bar_exp_source(true), script);
    let variants = ["base_task00", "base_task01"];
    let check = |session: &Session, expected: Option<f64>, shown_only: bool, percent: &str| {
        let value = session.value("hp_bar", &["Bar_LevelP"]);
        if let Some(expected) = expected {
            near(value, expected);
        }
        for variant in if shown_only { &variants[1..] } else { &variants[..] } {
            near(session.value("task_bar", &[variant, "xp_fill"]), value);
        }
        assert_eq!(
            text(session, "hp_bar", &["Label_LevelP"]).as_deref(),
            Some(percent)
        );
        for variant in variants {
            assert_eq!(
                text(session, "task_bar", &[variant, "str_exp"]).as_deref(),
                Some(percent)
            );
        }
    };
    let task_bar = &session.window("task_bar").tree;
    assert!(task_bar.is_visible(task_bar.find(["base_task01"]).unwrap()));
    check(&session, Some(0.0), false, "0.00%");
    session.trigger(40);
    check(&session, Some(1000.0), false, "10.00%");
    near(session.value("hp_bar", &["Bar_LevelC"]), 0.0);
    session.trigger(41);
    near(session.value("hp_bar", &["Bar_LevelC"]), 60.0);
    for _ in 0..140 {
        check(&session, None, true, "36.00%");
        session.advance(1);
    }
    let moving = session.value("hp_bar", &["Bar_LevelP"]);
    assert!(
        moving > 1000.0 && moving < 3600.0,
        "compared while moving: {moving}"
    );
    session.advance(130);
    check(&session, Some(3600.0), true, "36.00%");
}

/// The HUD fixture with WLD-094's `level.experience_mode` and the `levels` rows `rows` (level, experience).
fn level_source(mode: &str, rows: &[(u32, u64)]) -> MemorySource {
    let tables = engine::engine_tables().unwrap();
    let mut levels = cs_formats::table::TableBuilder::new(tables.get("levels").unwrap());
    for &(level, experience) in rows {
        levels.push_row(
            cs_formats::table::RowInput::new(())
                .with("level", level)
                .with("experience", experience),
        );
    }
    fixture::source(fixture::HUD, false)
        .unwrap()
        .with(
            cs_profile::MANIFEST_ID,
            "name = 'test-hud'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud', 'effects', 'level']\n",
        )
        .with("profile/level.toml", format!("experience_mode = '{mode}'\n"))
        .with(
            "tables/levels.cstbl",
            levels.finish(&cs_formats::table::NoResolver).unwrap().bytes(),
        )
}

/// The lines printed by own level changes from level 7, each step as (level, experience, experience_next). The
/// first step only sets the starting experience; its line is left out.
fn level_lines(source: &MemorySource, steps: &[(u16, u64, u64)]) -> Vec<String> {
    let mut script = WorldScript::new(OWN).at(0, spawn());
    for (action, &(to, experience, next)) in (60..).zip(steps) {
        script = reply(script, action, vec![level(OWN, to, Some((experience, next)))]);
    }
    let mut session = Session::new(source, script);
    for action in (60..).take(steps.len()) {
        session.trigger(action);
    }
    let lines: Vec<_> = session.lines().iter().map(|line| line.text.clone()).collect();
    assert_eq!(lines.len(), steps.len(), "{lines:?}");
    lines.into_iter().skip(1).collect()
}

#[test]
fn hud_181_cumulative_level_change_prints_the_difference_of_the_totals() {
    let source = level_source("cumulative", &[(6, 36), (7, 100)]);
    // 0 → 36 across one level is 36, not the per-level 36 + 36; down, 36 → 20 is 16.
    assert_eq!(
        level_lines(&source, &[(6, 0, 36), (7, 36, 100), (6, 20, 36)]),
        ["+36 XP", "-16 XP"]
    );
}

#[test]
fn hud_181_per_level_one_level_change_counts_the_old_and_new_levels() {
    let source = level_source("per_level", &[(6, 36), (7, 50)]);
    // Up: (36 − 0) + 5. Down: 5 + (36 − 30).
    assert_eq!(
        level_lines(&source, &[(6, 0, 36), (7, 5, 50), (6, 30, 36)]),
        ["+41 XP", "-11 XP"]
    );
}

#[test]
fn hud_181_per_level_two_level_change_adds_the_middle_row() {
    let source = level_source("per_level", &[(5, 20), (6, 36), (7, 50), (8, 80)]);
    // Up 6 → 8: (36 − 10) + 5 + row 7 (50). Down 8 → 6: 5 + (36 − 30) + row 7 (50).
    assert_eq!(
        level_lines(&source, &[(6, 10, 36), (8, 5, 80), (6, 30, 36)]),
        ["+81 XP", "-61 XP"]
    );
}

#[test]
fn hud_181_per_level_level_without_a_row_counts_zero() {
    let source = level_source("per_level", &[(6, 36), (8, 80)]);
    // Up 5 → 8: (25 − 10) + 5 + row 6 (36) + row 7 (none, 0). Down 8 → 5: 5 + (25 − 20) + 36 + 0.
    assert_eq!(
        level_lines(&source, &[(5, 10, 25), (8, 5, 80), (5, 20, 25)]),
        ["+56 XP", "-46 XP"]
    );
}

#[test]
fn fxr_098_nation_zero_and_out_of_range_use_the_first_effect() {
    let mut script = WorldScript::new(OWN);
    for (id, nation) in [(OTHER, 0), (OTHER + 1, 3)] {
        let mut message = spawn();
        if let ServerMessage::EntitySpawn {
            id: entity,
            nation: nation_id,
            ..
        } = &mut message
        {
            *entity = id;
            *nation_id = nation;
        }
        script = script.at(0, message);
    }
    let script = reply(script, 47, vec![level(OTHER, 8, None), level(OTHER + 1, 8, None)]);
    let mut session = Session::new(&fixture::source(fixture::HUD, false).unwrap(), script);
    session.trigger(47);
    let effects: Vec<_> = session
        .front()
        .take_hud_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Effect(effect) => Some((effect.destination.entity(), effect.effect_id)),
            _ => None,
        })
        .collect();
    assert_eq!(effects, [(Some(OTHER), 70), (Some(OTHER + 1), 70)]);
}

fn npc_spawn(id: u32) -> ServerMessage {
    let mut message = spawn();
    if let ServerMessage::EntitySpawn {
        id: entity,
        kind,
        nation,
        player,
        social,
        name,
        ..
    } = &mut message
    {
        *entity = id;
        *kind = EntityKind::Npc;
        *nation = 0;
        *player = None;
        *social = None;
        name.clear();
    }
    message
}

/// A HUD effect request as (source entity, source joint, destination entity, effect ID, motion).
type EffectSummary = (Option<u32>, Option<i16>, Option<u32>, u32, Motion);

/// The HUD effect requests taken from the session.
fn service_effects(session: &mut Session) -> Vec<EffectSummary> {
    session
        .front()
        .take_hud_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Effect(effect) => Some((
                effect.source.map(|source| source.entity),
                effect.source.map(|source| source.joint),
                effect.destination.entity(),
                effect.effect_id,
                effect.motion,
            )),
            _ => None,
        })
        .collect()
}

const SERVICE_NPC: u32 = 40;

#[test]
fn isv_083_service_effect_plays_on_the_npc_in_view() {
    let script = reply(
        WorldScript::new(OWN).at(0, npc_spawn(SERVICE_NPC)),
        30,
        vec![ServerMessage::ServiceEffect {
            npc: SERVICE_NPC,
            effect: 4242,
        }],
    );
    let mut session = Session::new(&fixture::source(fixture::HUD, false).unwrap(), script);
    session.trigger(30);
    // FXR-090: a request on the entity, source and destination the NPC at joint −1, its own motion.
    assert_eq!(
        service_effects(&mut session),
        [(
            Some(SERVICE_NPC),
            Some(-1),
            Some(SERVICE_NPC),
            4242,
            Motion::Unspecified
        )]
    );
}

#[test]
fn isv_083_service_effect_skips_npcs_out_of_view_and_while_the_zone_loads() {
    use cs_client::session::messages::DespawnReason;
    let gone = SERVICE_NPC + 1;
    let script = WorldScript::new(OWN)
        .at(0, npc_spawn(SERVICE_NPC))
        .at(0, npc_spawn(gone));
    let effect = |npc, effect| ServerMessage::ServiceEffect { npc, effect };
    let script = reply(
        script,
        31,
        vec![
            ServerMessage::EntityDespawn {
                id: gone,
                reason: DespawnReason::OutOfRange,
            },
            effect(gone, 4242),
            effect(999, 4242),
            effect(SERVICE_NPC, 4243),
        ],
    );
    let arrived = SERVICE_NPC + 2;
    let script = reply(
        script,
        32,
        vec![
            ServerMessage::ZoneChange {
                zone: 15,
                position: [6.0, 0.0, 1.0],
                heading: 0.0,
            },
            npc_spawn(arrived),
            effect(arrived, 4244),
        ],
    );
    let script = reply(script, 33, vec![effect(arrived, 4245)]);
    let mut session = Session::new(&fixture::source(fixture::HUD, false).unwrap(), script);
    session.trigger(31);
    assert!(
        session
            .front()
            .world_entities()
            .unwrap()
            .get(gone)
            .is_none_or(|entity| entity.despawned())
    );
    // An unknown NPC and a despawned one play nothing; the NPC in view still does.
    let ids: Vec<_> = service_effects(&mut session)
        .into_iter()
        .map(|(_, _, npc, id, _)| (npc, id))
        .collect();
    assert_eq!(ids, [(Some(SERVICE_NPC), 4243)]);
    session.trigger(32);
    assert!(session.front().world_entities().unwrap().get(arrived).is_some());
    // Spec reading: during zone_loading (before ZoneEntered) the effect is dropped, not queued.
    session.until(|front| {
        front.screen() == Screen::World && front.world_entities().is_some_and(|store| !store.loading())
    });
    assert!(service_effects(&mut session).is_empty());
    session.trigger(33);
    let ids: Vec<_> = service_effects(&mut session)
        .into_iter()
        .map(|(_, _, npc, id, _)| (npc, id))
        .collect();
    assert_eq!(ids, [(Some(arrived), 4245)]);
}

/// The HUD fixture with the profile's own events `parade` (by nation, joint 3) and `lantern` (at `highest`) beside
/// the engine event `level_up`.
fn event_effect_source() -> MemorySource {
    fixture::source(fixture::HUD, false).unwrap().with(
        "profile/effects.toml",
        "[events.level_up]\nids = [70, 71]\nchoice = 'nation'\n\
         [events.parade]\nids = [70, 71]\nchoice = 'nation'\njoint = 3\n\
         [events.lantern]\nids = [72]\njoint = 'highest'\n",
    )
}

/// The HUD effect requests taken from the session, as (source, destination, effect ID, motion).
fn event_effects(session: &mut Session) -> Vec<(Option<EntityJoint>, Destination, u32, Motion)> {
    session
        .front()
        .take_hud_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Effect(effect) => {
                Some((effect.source, effect.destination, effect.effect_id, effect.motion))
            }
            _ => None,
        })
        .collect()
}

fn event_effect(id: u32, event: &str) -> ServerMessage {
    ServerMessage::EventEffect {
        id,
        event: event.to_owned(),
    }
}

#[test]
fn fxr_098_q_1718_event_effect_starts_a_bound_profile_event_on_the_entity() {
    // OTHER is of nation 2, the own player of nation 1.
    let script = reply(
        WorldScript::new(OWN).at(0, spawn()),
        34,
        vec![
            event_effect(OTHER, "parade"),
            event_effect(OWN, "parade"),
            event_effect(OTHER, "lantern"),
        ],
    );
    let mut session = Session::new(&event_effect_source(), script);
    session.trigger(34);
    let at = |entity| EntityJoint { entity, joint: 3 };
    assert_eq!(
        event_effects(&mut session),
        [
            // The nation choice (nation − 1) and the event's joint, the entity as source and destination.
            (
                Some(at(OTHER)),
                Destination::Entity(at(OTHER)),
                71,
                Motion::Unspecified
            ),
            (
                Some(at(OWN)),
                Destination::Entity(at(OWN)),
                70,
                Motion::Unspecified
            ),
            // `highest` is left for the effect runtime to resolve once the pose is loaded.
            (None, Destination::HighestJoint(OTHER), 72, Motion::Unspecified),
        ]
    );
}

#[test]
fn fxr_098_q_1718_event_effect_engine_unbound_unknown_and_loading_start_nothing() {
    let script = reply(
        WorldScript::new(OWN).at(0, spawn()),
        35,
        vec![
            event_effect(OTHER, "level_up"),
            event_effect(OTHER, "missing"),
            event_effect(OTHER, "Parade"),
            event_effect(999, "parade"),
        ],
    );
    let arrived = OTHER + 1;
    let mut arrival = spawn();
    if let ServerMessage::EntitySpawn { id, .. } = &mut arrival {
        *id = arrived;
    }
    let script = reply(
        script,
        36,
        vec![
            ServerMessage::ZoneChange {
                zone: 15,
                position: [6.0, 0.0, 1.0],
                heading: 0.0,
            },
            arrival,
            event_effect(arrived, "parade"),
        ],
    );
    let script = reply(script, 37, vec![event_effect(arrived, "parade")]);
    let mut session = Session::new(&event_effect_source(), script);
    session.trigger(35);
    // An engine event's name, an unbound name and an entity the client does not know start nothing.
    assert!(event_effects(&mut session).is_empty());
    session.trigger(36);
    assert!(session.front().world_entities().unwrap().get(arrived).is_some());
    // While the zone loads the event is dropped, not queued.
    session.until(|front| {
        front.screen() == Screen::World && front.world_entities().is_some_and(|store| !store.loading())
    });
    assert!(event_effects(&mut session).is_empty());
    session.trigger(37);
    let at = EntityJoint {
        entity: arrived,
        joint: 3,
    };
    assert_eq!(
        event_effects(&mut session),
        [(Some(at), Destination::Entity(at), 71, Motion::Unspecified)]
    );
}

#[test]
fn t_hud_18_background_alerts_interval_and_coordinate_signs() {
    let attack = ServerMessage::AttackResult {
        attacker: OTHER,
        target: OWN,
        result: AttackOutcome::Hit,
        damage: 1,
        target_hp_pct: 50,
        kind: None,
    };
    for (sign, enabled, expected) in [(1, true, "3, -8"), (-1, false, "3, 8")] {
        let data = fixture::HUD
            .replace("coords.z_sign = 1", &format!("coords.z_sign = {sign}"))
            .replace(
                "alerts.attacked_interval",
                &format!("alerts.enabled = {enabled}\nalerts.attacked_interval"),
            );
        let script = reply(
            WorldScript::new(OWN),
            30,
            vec![
                attack.clone(),
                ServerMessage::Teleport {
                    position: [3.6, 0.0, -8.9],
                    heading: 0.0,
                },
            ],
        );
        let script = reply(script, 31, vec![attack.clone(), attack.clone()]);
        let script = reply(
            script,
            32,
            vec![
                attack.clone(),
                ServerMessage::Death {
                    id: OWN,
                    killer: Some(OTHER),
                },
            ],
        );
        let mut session = Session::new(&fixture::source(&data, false).unwrap(), script);
        session.trigger(30);
        assert_eq!(session.host.platform.attention, 0);
        assert_eq!(
            session
                .node("hp_bar", &["nearby", "text_position"])
                .text
                .as_deref(),
            Some(expected)
        );
        session.host.platform.background = true;
        session.trigger(31);
        assert_eq!(session.host.platform.attention, usize::from(enabled));
        session.advance(6);
        session.trigger(32);
        assert_eq!(session.host.platform.attention, if enabled { 3 } else { 0 });
        let alerts = session
            .host
            .sounds
            .iter()
            .filter(|asset| asset.starts_with("audio/alert"))
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(
            alerts,
            if enabled {
                vec!["audio/alert-a.flac", "audio/alert-a.flac", "audio/alert-b.flac"]
            } else {
                vec![]
            }
        );
    }
}

#[test]
fn t_hud_21_placement_drag_toggles_and_task_actions() {
    let script = reply(
        WorldScript::new(OWN),
        40,
        vec![ServerMessage::ZoneChange {
            zone: 15,
            position: [6.0, 0.0, 1.0],
            heading: 0.0,
        }],
    );
    let script = reply(script, 48, vec![literal_notice("placement", "READY")]);
    let source = fixture::source(&format!(
        "top_notice.fade = 0.1\ntop_notice.hold = 0.5\nnotices.placement = {{ show = 'top', queue = 0 }}\n{}",
        fixture::HUD,
    ), false).unwrap();
    let mut session = Session::new(&source, script);
    session.trigger(48);
    let before_actions = session.recording.messages().len();
    let target = {
        let ui = &mut session.front().ui.windows;
        let target = ui.named_window("target_bar").unwrap();
        ui.show(target, true);
        target
    };
    for width in [1024, 1920, 2560] {
        session.front().resize_ui([width, 768], UiScale::default());
        session.advance(1);
        let width = width as i32;
        let notice_left = ((width - 850) / 2).max(170);
        assert_eq!(
            session.window("top_notice").rect(),
            [notice_left, 0, notice_left + 850, 22]
        );
        assert_eq!(
            session.window("target_bar").rect(),
            [(width - 120) / 2, 22, (width + 120) / 2, 62]
        );
        assert_eq!(session.window("task_bar").rect(), [0, 724, width, 768]);
        for (variant, left, right_width) in [("base_task00", 8, 100), ("base_task01", 12, 120)] {
            let right = width - right_width;
            let middle = left + (right - left) / 2;
            assert_eq!(session.node("task_bar", &[variant]).rect, [0, 724, width, 768]);
            assert_eq!(
                session.node("task_bar", &[variant, "base_right"]).rect,
                [right, 724, width, 768]
            );
            assert_eq!(
                session.node("task_bar", &[variant, "img_bg"]).rect,
                [left, 724, right, 742]
            );
            assert_eq!(
                session.node("task_bar", &[variant, "str_exp"]).rect,
                [middle - 16, 731, middle + 16, 745]
            );
            assert_eq!(
                session.node("task_bar", &[variant, "xp_fill"]).rect[2],
                right + 44
            );
            assert_eq!(
                session.node("task_bar", &[variant, "str_usernotice"]).rect[2],
                right + 44
            );
        }
    }

    session.advance(15);
    assert!(!session.window("top_notice").visible());
    assert_eq!(session.window("target_bar").rect()[1], 0);
    session.front().ui.windows.hide_immediately(target);
    assert_eq!(session.window("hp_bar").rect(), [15, 12, 215, 112]);
    assert_eq!(
        session.node("hp_bar", &["nearby", "text_zoneid"]).text.as_deref(),
        Some("Practice Field")
    );
    session.drag([25, 21], [11, 11]);
    assert_eq!(session.window("hp_bar").rect(), [0, 0, 200, 100]);

    assert_eq!(session.node("hp_bar", &["area_HPBar"]).rect, [0, 0, 160, 60]);
    session.button("hp_bar", &["nearby", "btn_maximize"]);
    assert!(session.window("minimap").visible());
    assert_eq!(session.window("hp_bar").rect(), [0, 0, 160, 60]);
    assert_eq!(session.window("minimap").rect(), [0, 60, 160, 190]);
    assert!(session.node("hp_bar", &["nearby"]).hidden);
    session.drag([8, 6], [2406, 687]);
    assert_eq!(session.window("hp_bar").rect(), [2400, 678, 2560, 738]);
    assert_eq!(session.window("minimap").rect(), [2400, 738, 2560, 868]);
    session.key(KeyCode::KeyM);
    assert!(!session.window("minimap").visible());
    assert_eq!(session.window("hp_bar").rect(), [2400, 678, 2560, 768]);
    assert!(!session.node("hp_bar", &["nearby"]).hidden);
    session.key(KeyCode::KeyF);
    assert!(session.window("world_map").visible());
    session.key(KeyCode::KeyN);
    assert!(!session.host.front.hud().unwrap().names_visible());
    assert!(!session.window("task_bar").visible());
    session.key(KeyCode::KeyF);
    assert!(session.window("task_bar").visible());

    session.key(KeyCode::KeyV);
    session.key(KeyCode::KeyV);
    assert!(session.node("chat", &["edit0"]).hidden);
    assert!(!session.node("chat", &["text0"]).hidden);
    session.key(KeyCode::KeyV);
    assert!(!session.window("chat").visible());
    session.key(KeyCode::KeyV);
    assert!(session.window("chat").visible());
    assert!(!session.node("chat", &["edit0"]).hidden);
    assert!(session.node("task_bar", &["base_task00"]).hidden);
    session.button("task_bar", &["btn_change"]);
    assert!(session.node("task_bar", &["base_task01"]).hidden);
    let button =
        |session: &mut Session, id: &str| session.button("task_bar", &["base_task00", "base_right", id]);
    button(&mut session, "btn_01");
    assert!(
        session
            .node("task_bar", &["base_task00", "base_right", "btn_01"])
            .hidden
    );
    button(&mut session, "btn_02");
    assert!(
        session
            .node("task_bar", &["base_task00", "base_right", "btn_02"])
            .hidden
    );
    button(&mut session, "btn_03");
    assert_eq!(session.recording.messages().len(), before_actions + 2);
    session.advance(2);
    assert_eq!(session.recording.messages().len(), before_actions + 2);
    session.advance(1);
    assert_eq!(
        session.recording.messages()[before_actions + 2].message,
        ClientMessage::Emote { action: 7 }
    );
    button(&mut session, "btn_05");
    assert_eq!(session.recording.messages().len(), before_actions + 3);

    button(&mut session, "btn_04");
    assert_eq!(session.host.front.state().boxes.last().unwrap().text, "Continue?");
    session.front().queue_action(ScreenAction::BoxAnswer {
        role: "hud.taskbar.confirm".into(),
        answer: BoxAnswer::No,
        text: None,
    });
    session.advance(1);
    assert!(!session.window("status").visible());
    button(&mut session, "btn_04");
    session.front().queue_action(ScreenAction::BoxAnswer {
        role: "hud.taskbar.confirm".into(),
        answer: BoxAnswer::Yes,
        text: None,
    });
    session.advance(1);
    assert!(session.window("status").visible());
    button(&mut session, "btn_06");
    assert_eq!(session.host.front.state().boxes.last().unwrap().text, "Continue?");
    session.front().queue_action(ScreenAction::BoxAnswer {
        role: "hud.taskbar.confirm".into(),
        answer: BoxAnswer::Yes,
        text: None,
    });
    session.advance(1);
    assert!(session.host.front.state().boxes.is_empty());
    assert_eq!(session.recording.messages().len(), before_actions + 3);
    assert!(session.lines().is_empty(), "the unavailable string is optional");
    session.trigger(40);
    session.until(|front| {
        front.screen() == Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
    });
    session.key(KeyCode::KeyM);
    assert!(!session.window("minimap").visible());
}

#[path = "hud_core/chat_acceptance.rs"]
mod chat_acceptance;

#[path = "world_text/acceptance.rs"]
mod world_text;

fn notice_source(extra: &str) -> MemorySource {
    fixture::source(&format!("{extra}\n{}", fixture::HUD), false)
        .unwrap()
        .with(
            cs_profile::MANIFEST_ID,
            "name = 'test-hud'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud', 'effects', 'zone']\n",
        )
        .with("profile/zone.toml", "arrival_notice_colour = 0xff235ca1\n")
        .with(
            "fonts/hud-fixture.ttf",
            include_bytes!("../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
        )
}

fn literal_notice(kind: &str, value: &str) -> ServerMessage {
    ServerMessage::Notice {
        kind: kind.into(),
        text: None,
        args: vec![],
        literal: Some(value.into()),
        from: None,
    }
}

fn draw(session: &mut Session) -> cs_ui::draw::UiDrawList {
    let mut list = cs_ui::draw::UiDrawList::default();
    session.front().draw_ui(&mut list);
    list
}

fn inks(list: &cs_ui::draw::UiDrawList, rgb: u32) -> impl Iterator<Item = &cs_ui::draw::UiQuad> {
    list.quads.iter().filter(move |quad| {
        matches!(quad.texture, cs_ui::draw::UiTexture::GlyphAtlas(_)) && quad.colour & 0x00ffffff == rgb
    })
}

#[test]
fn t_hud_13_top_notice_from_script_fades_then_paints_text_before_the_caps() {
    let source = notice_source(
        r#"
banner.arrival_on_enter = false
notices.first = { show = "top", queue = 0, colour = 0xff127395 }
notices.replacement = { show = "top", queue = 0, colour = 0xffea5388 }
chat.channels = [{ name = "announcement", receive = ["gm"], route = "top_notice", colour = 0xff2468ac }]
top_notice.fade = 0.2
top_notice.hold = 0.2
"#,
    );
    let script = reply(WorldScript::new(OWN), 40, vec![literal_notice("first", "ALPHA")]);
    let script = reply(script, 41, vec![literal_notice("replacement", "BRAVO")]);
    let script = reply(
        script,
        42,
        vec![ServerMessage::ChatReceive {
            channel: cs_client::session::messages::ChatChannel::Gm,
            from_id: None,
            from: String::new(),
            text: "CHARLIE".into(),
            sender: None,
            to: None,
        }],
    );
    let mut session = Session::new(&source, script);
    assert!(!session.window("top_notice").visible());
    session.trigger(40);
    assert!(session.window("top_notice").visible());
    session.advance(2);
    let fading_in = draw(&mut session);
    let cap = fading_in
        .quads
        .iter()
        .find(|quad| quad.texture.asset_id() == Some("ui/hud/notice-left.ktx2"))
        .unwrap();
    assert!((126..=128).contains(&(cap.colour >> 24)));
    assert_eq!(inks(&fading_in, 0x127395).count(), 0);
    session.advance(3);
    let opaque = draw(&mut session);
    let ink = inks(&opaque, 0x127395).next().unwrap();
    let cap = opaque
        .quads
        .iter()
        .find(|quad| quad.texture.asset_id() == Some("ui/hud/notice-left.ktx2"))
        .unwrap();
    assert_eq!(ink.colour >> 24, 255);
    assert!(ink.rect[0] >= cap.rect[0] + 15.0);
    assert!(
        opaque
            .quads
            .iter()
            .position(|quad| std::ptr::eq(quad, ink))
            .unwrap()
            < opaque
                .quads
                .iter()
                .position(|quad| std::ptr::eq(quad, cap))
                .unwrap()
    );
    session.trigger(41);
    let replaced = draw(&mut session);
    assert_eq!(inks(&replaced, 0x127395).count(), 0);
    assert!(inks(&replaced, 0xea5388).count() > 0);
    session.advance(6);
    let fading_out = draw(&mut session);
    assert_eq!(inks(&fading_out, 0xea5388).count(), 0);
    let cap = fading_out
        .quads
        .iter()
        .find(|quad| quad.texture.asset_id() == Some("ui/hud/notice-left.ktx2"))
        .unwrap();
    assert!((126..=128).contains(&(cap.colour >> 24)));
    session.advance(3);
    assert!(!session.window("top_notice").visible());
    session.trigger(42);
    session.advance(5);
    assert!(inks(&draw(&mut session), 0x2468ac).next().is_some());
}

/// The colour of `text_notice`'s design-time text in [designed_notice_source].
const LAYOUT_INK: u32 = 0x13579b;
const NOTICE_INK: u32 = 0x2468ac;

/// A notice profile whose `text_notice` carries design-time text in [LAYOUT_INK].
fn designed_notice_source(extra: &str) -> MemorySource {
    let source = notice_source(&format!(
        "notices.placement = {{ show = 'top', queue = 0, colour = 0xff{NOTICE_INK:06x} }}\ntop_notice.fade = 0.0\n{extra}"
    ));
    let asset = "ui/hud/top_notice.cslayout";
    let bytes = cs_profile::ProfileSource::read(&source, asset, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut layout = cs_formats::layout::read(&bytes).unwrap();
    let label = layout
        .root
        .children
        .iter_mut()
        .find(|node| node.id == "text_notice")
        .unwrap();
    let cs_formats::layout::NodeKind::Text(spec) = &mut label.kind else {
        panic!("text_notice is a text control");
    };
    spec.text = Some(cs_formats::layout::TextValue::Literal("Design caption".into()));
    spec.colour = 0xff00_0000 | LAYOUT_INK;
    source.with(asset, cs_formats::layout::write(&layout).unwrap())
}

#[test]
fn hud_136_top_notice_strip_stays_hidden_and_blank_without_a_notice() {
    let source = designed_notice_source("");
    let script = reply(
        WorldScript::new(OWN),
        40,
        vec![
            ServerMessage::GmResult {
                ok: true,
                text: "time set to 19 hours".into(),
            },
            ServerMessage::TimeOfDay {
                time: 1000,
                year: 1,
                month: 1,
                day: 1,
                weather: 0,
                intensity: 0,
            },
        ],
    );
    let script = reply(script, 41, vec![literal_notice("placement", "READY")]);
    let mut session = Session::new(&source, script);
    // A GM result and a time change carry no notice.
    session.trigger(40);
    session.advance(2);
    assert!(!session.window("top_notice").visible());

    // Shown by anything but a notice, the strip draws none of its layout text and hides again.
    let strip = session.front().ui.windows.named_window("top_notice").unwrap();
    session.front().ui.windows.show(strip, true);
    assert_eq!(inks(&draw(&mut session), LAYOUT_INK).count(), 0);
    session.advance(1);
    assert!(!session.window("top_notice").visible());

    // A notice opens it with that notice's text alone.
    session.trigger(41);
    session.advance(1);
    assert!(session.window("top_notice").visible());
    let list = draw(&mut session);
    assert!(inks(&list, NOTICE_INK).count() > 0);
    assert_eq!(inks(&list, LAYOUT_INK).count(), 0);
}

#[test]
fn uis_023_hide_all_restore_keeps_the_empty_top_notice_strip_hidden() {
    let source = designed_notice_source("")
        .with(
            cs_profile::MANIFEST_ID,
            "name = 'test-hud'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud', 'effects', 'zone', 'ui']\n",
        )
        .with(
            "profile/ui.toml",
            "hide_all.restore = [{ window = 'top_notice' }, { window = 'hp_bar' }]\n",
        )
        .with(
            cs_profile::engine::controls::BINDINGS_FILE,
            "[[bind]]\naction = 'hide_all'\nkeys = ['ShiftLeft+KeyC']\n",
        );
    let mut session = Session::new(&source, WorldScript::new(OWN));
    let chord = |session: &mut Session, state| {
        for code in [KeyCode::ShiftLeft, KeyCode::KeyC] {
            session.front().queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(code),
                logical: if code == KeyCode::KeyC {
                    LogicalKey::Character("C".into())
                } else {
                    LogicalKey::Named(NamedKey::Shift)
                },
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            }));
        }
        session.advance(1);
    };
    assert!(!session.window("top_notice").visible());
    chord(&mut session, ButtonState::Pressed);
    assert!(session.front().input.hud_hidden());
    assert!(!session.window("hp_bar").visible());
    chord(&mut session, ButtonState::Released);
    chord(&mut session, ButtonState::Pressed);
    // The restore shows the listed `hp_bar`, but the strip's behaviour keeps it hidden with no notice.
    assert!(!session.front().input.hud_hidden());
    assert!(session.window("hp_bar").visible());
    assert!(!session.window("top_notice").visible());
    assert_eq!(inks(&draw(&mut session), LAYOUT_INK).count(), 0);
    chord(&mut session, ButtonState::Released);
    assert!(!session.window("top_notice").visible());
}

/// Design-time text colours of [runtime_text_source]'s `notice` window.
const TIP_INK: u32 = 0x1a2b3c;
const HEADING_INK: u32 = 0x2b3c4d;
const CAPTION_INK: u32 = 0x3c4d5e;
const EVENT_INK: u32 = 0x4d5e6f;

/// A `notice` window (HLP-050) whose bound `txt_tip` and `txt_event`, the heading `txt_event_heading` and an unbound
/// label `str_caption` all carry design-time text, each in its own colour.
fn runtime_text_source() -> MemorySource {
    use cs_formats::layout::{NodeKind, TextValue};
    let mut layout = cs_formats::layout::read(
        b"format = 1\ndesign_size = [800, 600]\n[root]\nkind = 'window'\nrect = [100, 100, 500, 300]\n\
          [[root.children]]\nkind = 'text'\nid = 'txt_tip'\nrect = [0, 0, 400, 30]\nfont = { role = 'ui', size = 12 }\n\
          [[root.children]]\nkind = 'text'\nid = 'txt_event_heading'\nrect = [0, 40, 400, 70]\nfont = { role = 'ui', size = 12 }\n\
          [[root.children]]\nkind = 'text'\nid = 'str_caption'\nrect = [0, 80, 400, 110]\nfont = { role = 'ui', size = 12 }\n\
          [[root.children]]\nkind = 'text'\nid = 'txt_event'\nrect = [0, 120, 400, 150]\nfont = { role = 'ui', size = 12 }\n",
    )
    .unwrap();
    for (node, (caption, ink)) in layout.root.children.iter_mut().zip([
        ("Design tip", TIP_INK),
        ("Design heading", HEADING_INK),
        ("Design caption", CAPTION_INK),
        ("Design event", EVENT_INK),
    ]) {
        let NodeKind::Text(spec) = &mut node.kind else {
            panic!("{} is a text control", node.id);
        };
        spec.text = Some(TextValue::Literal(caption.into()));
        spec.colour = 0xff00_0000 | ink;
    }
    notice_source("").with(
        "ui/hud/notice.cslayout",
        cs_formats::layout::write(&layout).unwrap(),
    )
}

#[test]
fn uis_023_bound_text_starts_blank_and_static_labels_keep_their_layout_text() {
    let script = reply(
        WorldScript::new(OWN),
        40,
        vec![ServerMessage::NoticeLines {
            lines: vec!["Opening line".into(), "#Event line".into()],
        }],
    );
    let mut session = Session::new(&runtime_text_source(), script);
    let notice = session.front().ui.windows.named_window("notice").unwrap();
    session.front().ui.windows.show(notice, true);
    let shown = draw(&mut session);
    // `txt_tip` and `txt_event` are filled at run time: blank until their behaviour sets text.
    assert_eq!(inks(&shown, TIP_INK).count(), 0);
    assert_eq!(inks(&shown, EVENT_INK).count(), 0);
    // HLP-052 keeps the heading's layout text; the unbound label is the layout's own.
    assert!(inks(&shown, HEADING_INK).count() > 0);
    assert!(inks(&shown, CAPTION_INK).count() > 0);

    // With event lines, the behaviour fills `txt_event` and the heading still shows its layout text.
    session.trigger(40);
    session.advance(2);
    assert!(session.window("notice").visible());
    assert_eq!(
        session.node("notice", &["txt_event"]).text.as_deref(),
        Some(" Event line")
    );
    let filled = draw(&mut session);
    assert!(inks(&filled, EVENT_INK).count() > 0);
    assert!(inks(&filled, HEADING_INK).count() > 0);
    assert!(inks(&filled, CAPTION_INK).count() > 0);
}

fn hide_all_chord(session: &mut Session) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        for code in [KeyCode::ShiftLeft, KeyCode::KeyC] {
            session.front().queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(code),
                logical: if code == KeyCode::KeyC {
                    LogicalKey::Character("C".into())
                } else {
                    LogicalKey::Named(NamedKey::Shift)
                },
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            }));
        }
        session.advance(1);
    }
}

#[test]
fn uis_023_hide_all_keeps_an_active_notice_hidden_until_a_new_one_or_the_restore() {
    let source = designed_notice_source("top_notice.hold = 60.0\n").with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "[[bind]]\naction = 'hide_all'\nkeys = ['ShiftLeft+KeyC']\n",
    );
    let script = reply(
        WorldScript::new(OWN),
        40,
        vec![literal_notice("placement", "FIRST")],
    );
    let script = reply(script, 41, vec![literal_notice("placement", "SECOND")]);
    let mut session = Session::new(&source, script);
    session.trigger(40);
    session.advance(1);
    assert!(session.window("top_notice").visible());

    // The strip showed when the hide came: it stays hidden while the HUD is hidden, though its notice is active.
    hide_all_chord(&mut session);
    assert!(session.front().input.hud_hidden());
    session.advance(3);
    assert!(!session.window("top_notice").visible());
    assert_eq!(inks(&draw(&mut session), NOTICE_INK).count(), 0);

    // Restoring shows it again, its notice still active.
    hide_all_chord(&mut session);
    assert!(!session.front().input.hud_hidden());
    session.advance(1);
    assert!(session.window("top_notice").visible());
    assert!(inks(&draw(&mut session), NOTICE_INK).count() > 0);

    // A notice that arrives after the hide is a new reason: it shows the strip while the HUD is hidden.
    hide_all_chord(&mut session);
    assert!(session.front().input.hud_hidden());
    session.advance(1);
    assert!(!session.window("top_notice").visible());
    session.trigger(41);
    session.advance(1);
    assert!(session.front().input.hud_hidden());
    assert!(session.window("top_notice").visible());
    assert!(inks(&draw(&mut session), NOTICE_INK).count() > 0);
}

#[test]
fn uis_023_hide_all_a_new_target_shows_the_target_bar_and_the_same_target_does_not() {
    const SECOND: u32 = 22;
    let mut second = spawn();
    if let ServerMessage::EntitySpawn { id, name, .. } = &mut second {
        *id = SECOND;
        *name = "Second".into();
    }
    let source = fixture::source(fixture::HUD, false).unwrap().with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "[[bind]]\naction = 'hide_all'\nkeys = ['ShiftLeft+KeyC']\n",
    );
    // Each selection is answered with the target's name, a world message that refreshes the bar in this harness.
    let mut script = WorldScript::new(OWN).at(0, spawn()).at(0, second);
    for (target, name) in [(OTHER, "Fixture"), (OTHER, "Fixture"), (SECOND, "Second")] {
        script = script.on_send(
            ClientMessage::Target { target: Some(target) },
            [(
                0,
                ServerMessage::EntityName {
                    id: target,
                    name: name.into(),
                },
            )],
        );
    }
    let mut session = Session::new(&source, script);
    session.advance(1);
    let select = |session: &mut Session, target| {
        session
            .front()
            .send_world(ClientMessage::Target { target: Some(target) })
            .unwrap();
        session.advance(2);
    };
    select(&mut session, OTHER);
    assert_eq!(
        session.front().world_target(),
        Some(cs_client::front::pick::Selection::Entity(OTHER))
    );
    assert!(session.window("target_bar").visible());

    // The bar showed when the hide came: it stays hidden, and selecting the same target again is no new reason.
    hide_all_chord(&mut session);
    assert!(session.front().input.hud_hidden());
    assert!(!session.window("target_bar").visible());
    select(&mut session, OTHER);
    session.advance(2);
    assert!(!session.window("target_bar").visible());

    // Another target replacing the first is a new reason: the bar shows while the HUD stays hidden.
    select(&mut session, SECOND);
    assert!(session.front().input.hud_hidden());
    assert!(session.window("target_bar").visible());
    assert_eq!(
        session.node("target_bar", &["text_target"]).text.as_deref(),
        Some("Second")
    );
}

#[test]
fn t_hud_14_notice_routes_and_zone_banners_on_the_client_clock() {
    let extra = r#"
banner.line_gap = 50
notices.centre_test = { show = "centre", colour = 0xffaa11bb }
notices.ticker_test = { show = "ticker", colour = 0xffbb22cc }
notices.system = { show = "banner", colour = 0xffcd33dd }
centre.life = 2.0
centre.speed = 200.0
ticker.life = 2.0
ticker.speed = 100.0
"#;
    let change = ServerMessage::ZoneChange {
        zone: 15,
        position: [0.0; 3],
        heading: 0.0,
    };
    let begin = WorldScript::new(OWN);
    let script = reply(
        begin,
        42,
        vec![
            literal_notice("centre_test", "CENTRE"),
            literal_notice("ticker_test", "TICKER"),
            ServerMessage::SystemMessage {
                text: "banner_test.banner".parse().unwrap(),
                args: vec!["<br>".into()],
                style: cs_client::session::messages::SystemMessageStyle::Banner,
            },
        ],
    );
    let script = reply(script, 43, vec![change]);
    let source = notice_source(extra)
        .with("strings/en/place.toml", "'place.audit' = 'North<br>S/SE'")
        .with(
            "strings/en/banner_test.toml",
            "'banner_test.banner' = 'First<br>Second {text}'",
        );
    let mut session = Session::new(&source, script.clone());
    session.advance(4);
    assert!(inks(&draw(&mut session), 0xa15c23).any(|quad| (90.0..130.0).contains(&quad.rect[1])));
    session.trigger(42);
    session.advance(4);
    let first = draw(&mut session);
    let centre = inks(&first, 0xaa11bb).next().unwrap();
    let ticker = inks(&first, 0xbb22cc).next().unwrap();
    let area = session.node("task_bar", &["base_task01", "str_usernotice"]).rect;
    assert!(ticker.rect[0] >= area[0] as f32 && ticker.rect[2] <= area[2] as f32);
    let banner = inks(&first, 0xcd33dd).next().unwrap();
    assert!((32..=35).contains(&(banner.colour >> 24)));
    let glyph_rows: Vec<_> = inks(&first, 0xcd33dd).map(|quad| quad.rect[1]).collect();
    let first_y = glyph_rows.iter().copied().reduce(f32::min).unwrap();
    let last_y = glyph_rows.iter().copied().reduce(f32::max).unwrap();
    assert!((48.0..95.0).contains(&(last_y - first_y)));
    session.advance(2);
    let next = draw(&mut session);
    near(
        f64::from(centre.rect[0] - inks(&next, 0xaa11bb).next().unwrap().rect[0]),
        20.0,
    );
    near(
        f64::from(ticker.rect[0] - inks(&next, 0xbb22cc).next().unwrap().rect[0]),
        10.0,
    );

    let mut zone = test_zone();
    zone.areas.push(cs_formats::zone::Area {
        shape: cs_formats::zone::AreaShape::Rectangle(cs_formats::zone::Rect {
            min: [-1.0; 2],
            max: [1.0; 2],
        }),
        action: cs_formats::zone::AreaAction::Notice,
        code: 1,
        colour: u32::from_le_bytes([87, 211, 164, 255]),
        timing: [0.0, 0.5, 0.5],
        keep_effect: false,
        text: "place.audit".into(),
    });
    let mut entering = Session::at_world(
        &source,
        WorldScript::new(OWN),
        "en",
        engine::profile_schema().unwrap(),
    );
    entering.front().update_hud_zone(14, &zone, [0.0; 3]);
    entering.advance(1);
    let entry_banner = draw(&mut entering);
    assert!(inks(&entry_banner, 0x57d3a4).next().is_some());
    assert!(inks(&entry_banner, 0xa15c23).next().is_none());

    session.front().update_hud_zone(14, &zone, [0.0; 3]);
    let area_banner = draw(&mut session);
    let mut rows = [[f32::INFINITY, f32::INFINITY, 0.0]; 2];
    for quad in inks(&area_banner, 0x57d3a4) {
        let [left, top, right, _] = quad.rect;
        let row = &mut rows[usize::from(top >= 140.0)];
        row[0] = row[0].min(left);
        row[1] = row[1].min(top);
        row[2] = row[2].max(right);
    }
    assert!((90.0..130.0).contains(&rows[0][1]), "{rows:?}");
    near(f64::from(rows[1][1] - rows[0][1]), 50.0);
    let centre = session.front().ui.windows.viewport()[0] as f32 * 0.5;
    for [left, _, right] in rows {
        assert!(((left + right) * 0.5 - centre).abs() <= 5.0, "{rows:?}");
    }
    assert_eq!(inks(&area_banner, 0xcd33dd).count(), 0);
    session.advance(15);
    let fading = draw(&mut session);
    let alpha = inks(&fading, 0x57d3a4).next().unwrap().colour >> 24;
    assert!((126..=128).contains(&alpha));
    // Evaluate the same area code in the new row before the first HUD update.
    session.host.arrival_area = Some((15, zone));
    session.trigger(43);
    session.until(|front| {
        front.screen() == Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
    });
    session.advance(5);
    let arrival = draw(&mut session);
    assert!(inks(&arrival, 0x57d3a4).next().is_some());
    assert!(inks(&arrival, 0xa15c23).next().is_none());

    let mut skip_entry = Session::new(
        &notice_source(&format!("banner.arrival_on_enter = false\n{extra}")),
        script,
    );
    skip_entry.advance(5);
    assert!(!inks(&draw(&mut skip_entry), 0xa15c23).any(|quad| (90.0..130.0).contains(&quad.rect[1])));
    skip_entry.trigger(43);
    skip_entry.until(|front| {
        front.screen() == Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
    });
    skip_entry.advance(5);
    assert!(inks(&draw(&mut skip_entry), 0xa15c23).any(|quad| (90.0..130.0).contains(&quad.rect[1])));
}

fn test_zone() -> cs_formats::zone::Zone {
    use cs_formats::zone::{CellType, Grid, GridLists, Header, Zone};
    let cell_types = vec![CellType::Normal];
    let lists = GridLists::from_lists(&cell_types, 1, [[]]).unwrap();
    Zone {
        header: Header {
            grid_origin: [0.0; 2],
            sub_cell_size: 100.0,
            sub_cells_per_cell: 1,
            cells_x: 1,
            cells_z: 1,
            map_min: [0.0; 2],
            map_max: [100.0; 2],
            ray_top: 32.0,
            terrain: "terrain/fixture.csterrain".into(),
        },
        shapes: vec![],
        objects: vec![],
        object_effects: vec![],
        grid: Grid { cell_types, lists },
        faces: vec![],
        arrival: None,
        areas: vec![],
        sound_sets: vec![],
        sound_areas: vec![],
        lights: vec![],
        flags: vec![],
        birds: vec![],
    }
}

fn minimap_picture(list: &cs_ui::draw::UiDrawList) -> Option<&cs_ui::draw::UiQuad> {
    list.quads
        .iter()
        .find(|quad| quad.texture.asset_id() == Some("ui/hud/map.ktx2"))
}

#[test]
fn t_hud_15_scripted_minimap_visibility_controls_relations_and_draw_order() {
    use cs_client::session::messages::state_bits;
    use cs_ui::draw::UiTexture;

    let source = notice_source(
        r#"
minimap.zoom = 3.0
minimap.zoom_by_class = [{ classes = [9], zoom = 2.0 }, { classes = [9], zoom = 3.0 }]
minimap.zoom_step = 1.0
minimap.hide_hidden_zones = [14]
"#,
    );
    let mut script = WorldScript::new(OWN);
    for (i, kind, nation, state) in [
        (0, EntityKind::Player, 2, 0),
        (1, EntityKind::Player, 2, state_bits::SITTING),
        (2, EntityKind::Player, 2, state_bits::HIDDEN),
        (3, EntityKind::Player, 1, state_bits::GM),
        (4, EntityKind::Npc, 0, 0),
        (5, EntityKind::Npc, 2, 0),
        (6, EntityKind::Player, 1, 0),
    ] {
        let mut message = spawn();
        if let ServerMessage::EntitySpawn {
            id,
            kind: what,
            nation: n,
            state: bits,
            position,
            player,
            social,
            name,
            ..
        } = &mut message
        {
            *id = OTHER + i;
            *what = kind;
            *n = nation;
            *bits = state;
            *position = [5.0 + i as f32, 0.0, 5.0];
            if kind != EntityKind::Player {
                *player = None;
                *social = None;
                name.clear();
            }
        }
        script = script.at(0, message);
    }
    let script = reply(
        script,
        44,
        vec![ServerMessage::Teleport {
            position: [1.0, 0.0, 2.0],
            heading: 0.0,
        }],
    );
    let change = |zone| ServerMessage::ZoneChange {
        zone,
        position: [1.0, 0.0, 2.0],
        heading: 0.0,
    };
    let script = reply(reply(script, 45, vec![change(15)]), 46, vec![change(14)]);
    let mut session = Session::new(&source, script);
    session.trigger(44);
    session.front().set_world_party(vec![OWN, OTHER + 6]);
    session.front().update_hud_zone(14, &test_zone(), [0.0; 3]);
    assert!(!session.window("minimap").visible());
    assert!(minimap_picture(&draw(&mut session)).is_none());
    session.key(KeyCode::KeyM);
    assert!(session.window("minimap").visible());
    assert_eq!(
        session.node("minimap", &["str_zoneid"]).text.as_deref(),
        Some("Practice Grounds")
    );
    assert_eq!(
        session.node("hp_bar", &["nearby", "text_zoneid"]).text.as_deref(),
        Some("Practice Field")
    );
    assert_eq!(
        session.node("minimap", &["Text_Position"]).text.as_deref(),
        Some("1, 2")
    );
    let drawn = draw(&mut session);
    let picture = minimap_picture(&drawn).unwrap();
    assert_eq!(picture.uv, [0.0, 0.0, 0.5, 0.5]);
    let index =
        |predicate: &dyn Fn(&cs_ui::draw::UiQuad) -> bool| drawn.quads.iter().position(predicate).unwrap();
    let map = index(&|quad| quad.texture.asset_id() == Some("ui/hud/map.ktx2"));
    let background = index(&|quad| quad.texture.asset_id() == Some("ui/hud/map-frame.ktx2"));
    let enemy = index(&|quad| quad.colour == 0xffff4040);
    let arrow = index(&|quad| matches!(quad.texture, UiTexture::SolidTriangle));
    let party = index(&|quad| quad.colour == 0xffffff00 && matches!(quad.texture, UiTexture::Solid));
    assert!(map < background && background < enemy && enemy < arrow && arrow < party);
    assert!(
        drawn
            .quads
            .iter()
            .skip(party + 1)
            .any(|quad| quad.texture.asset_id() == Some("ui/hud/map-button.ktx2"))
    );
    assert_eq!(
        drawn
            .quads
            .iter()
            .filter(|quad| quad.colour == 0xffff4040)
            .count(),
        1
    );
    assert!(drawn.quads.iter().any(|quad| quad.colour == 0xff00a0ff));
    assert!(drawn.quads.iter().any(|quad| quad.colour == 0xff800000));

    let [l, t, _, _] = session.node("minimap", &["Btn_ZoomIn"]).rect;
    session.mouse([l + 5, t + 5], ButtonState::Pressed);
    near(
        f64::from(minimap_picture(&draw(&mut session)).unwrap().uv[2]),
        1.0 / 3.0,
    );
    session.advance(1);
    near(
        f64::from(minimap_picture(&draw(&mut session)).unwrap().uv[2]),
        1.0 / 3.0,
    );
    session.advance(1);
    near(
        f64::from(minimap_picture(&draw(&mut session)).unwrap().uv[2]),
        1.0 / 3.0,
    );
    session.advance(30);
    near(
        f64::from(minimap_picture(&draw(&mut session)).unwrap().uv[2]),
        1.0 / 6.0,
    );
    session.mouse([l + 5, t + 5], ButtonState::Released);
    let [l, t, _, _] = session.node("minimap", &["scroll_alpha"]).rect;
    session.mouse([l + 5, t + 5], ButtonState::Pressed);
    session.mouse([l + 5, t + 5], ButtonState::Released);
    let translucent = draw(&mut session);
    assert_eq!(minimap_picture(&translucent).unwrap().colour >> 24, 204);
    assert_eq!(
        translucent
            .quads
            .iter()
            .find(|quad| quad.texture.asset_id() == Some("ui/hud/map-frame.ktx2"))
            .unwrap()
            .colour
            >> 24,
        204
    );
    assert!(
        translucent
            .quads
            .iter()
            .filter(|quad| matches!(quad.texture, UiTexture::SolidTriangle))
            .all(|quad| quad.colour >> 24 == 255)
    );

    session.trigger(45);
    session.until(|front| {
        front.screen() == Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
    });
    session.key(KeyCode::KeyM);
    assert!(!session.window("minimap").visible());
    session.trigger(46);
    session.until(|front| {
        front.screen() == Screen::World && front.world_player().is_some_and(|player| player.zone == 14)
    });
    session.front().update_hud_zone(14, &test_zone(), [0.0; 3]);
    assert!(!session.window("minimap").visible());
    session.key(KeyCode::KeyM);
    assert_eq!(
        minimap_picture(&draw(&mut session)).unwrap().uv,
        [0.0, 0.0, 0.5, 0.5]
    );
}

#[test]
fn t_inp_027_fullscreen_focus_exit_counts_down_and_local_attacks_cancel_it() {
    use cs_client::front::FrontCommand;
    use cs_platform::window::WindowEvent;
    use cs_profile::engine::controls::CONTROLS_FILE;

    let source = fixture::source(fixture::HUD, false)
        .unwrap()
        .with(
        "strings/en/controls.toml",
        r#"
"controls.exit_in_battle" = "Battle exit pending"
"controls.exit_countdown" = "Exit in {seconds}"
"controls.exit_cancelled" = "Battle exit cancelled"
"#,
    )
    .with(
        cs_profile::MANIFEST_ID,
        "name='focus-exit'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','controls']",
    )
    .with(CONTROLS_FILE, "focus_loss_exit = 'fullscreen'\nbattle_time = 2.0");
    let strike = |attacker, target| ServerMessage::AttackResult {
        attacker,
        target,
        result: AttackOutcome::Hit,
        damage: 1,
        target_hp_pct: 50,
        kind: None,
    };
    for cancel in [false, true] {
        let script = reply(WorldScript::new(OWN), 61, vec![strike(OWN, OTHER)]);
        let script = reply(script, 62, vec![strike(OTHER, OTHER + 1)]);
        let script = reply(script, 63, vec![strike(OTHER, OWN)]);
        let mut session = Session::new(&source, script);
        session.front().take_commands();
        session.trigger(61);
        session.advance(1);
        session
            .front()
            .window_event(&WindowEvent::FocusChanged { focused: false }, true);
        assert_eq!(session.front().state().exit_code, None);
        assert_eq!(session.front().take_commands(), [FrontCommand::SaveHotkeys]);
        session.trigger(62);
        session.advance(20);
        let exit_lines = |session: &Session| {
            session
                .lines()
                .iter()
                .filter(|line| line.text.starts_with("Battle exit") || line.text.starts_with("Exit in"))
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            exit_lines(&session),
            ["Battle exit pending", "Exit in 2", "Exit in 1"]
        );
        if cancel {
            session.trigger(63);
            session.advance(1);
            assert_eq!(exit_lines(&session).last().unwrap(), "Battle exit cancelled");
            session.advance(20);
            assert_eq!(session.front().state().exit_code, None);
            assert_eq!(exit_lines(&session).last().unwrap(), "Battle exit cancelled");
            for focused in [true, false] {
                session
                    .front()
                    .window_event(&WindowEvent::FocusChanged { focused }, true);
            }
            assert_eq!(session.front().state().exit_code, None);
            assert_eq!(session.front().take_commands(), [FrontCommand::SaveHotkeys]);
            assert_eq!(exit_lines(&session).last().unwrap(), "Exit in 1");
            session.advance(20);
            assert_eq!(session.front().state().exit_code, Some(0));
            assert_eq!(exit_lines(&session).last().unwrap(), "Exit in 0");
        } else {
            session.advance(20);
            assert_eq!(session.front().state().exit_code, Some(0));
            assert_eq!(exit_lines(&session).last().unwrap(), "Exit in 0");
            assert_eq!(
                session.front().take_commands(),
                [FrontCommand::SaveSettings, FrontCommand::Exit(0)]
            );
        }
    }
}

#[test]
fn t_hud_15_event_dot_uses_profile_squares_and_stays_opaque() {
    use cs_ui::draw::UiTexture;
    for (config, expected) in [
        ("", [(5.0, 0xffffffff), (2.0, 0xffffffff)]),
        (
            "minimap.colours = [{when='event', colour=0xff227744, dot=3, border=7, border_colour=0xff884411}]",
            [(7.0, 0xff884411), (3.0, 0xff227744)],
        ),
    ] {
        let source = notice_source(config);
        let script = WorldScript::new(OWN).at(
            0,
            ServerMessage::EventMarks {
                war: 1,
                npcs: vec![],
                player: Some(OWN),
            },
        );
        let mut session = Session::new(&source, script);
        session.front().update_hud_zone(14, &test_zone(), [0.0; 3]);
        session.key(KeyCode::KeyM);
        let [left, top, _, _] = session.node("minimap", &["scroll_alpha"]).rect;
        session.mouse([left + 5, top + 5], ButtonState::Pressed);
        session.mouse([left + 5, top + 5], ButtonState::Released);
        let draw = draw(&mut session);
        assert_eq!(minimap_picture(&draw).unwrap().colour >> 24, 204);
        let arrow = draw
            .quads
            .iter()
            .rposition(|quad| quad.texture == UiTexture::SolidTriangle)
            .unwrap();
        let squares: Vec<_> = draw
            .quads
            .iter()
            .skip(arrow + 1)
            .filter(|quad| quad.texture == UiTexture::Solid)
            .take(2)
            .map(|quad| (quad.rect[2] - quad.rect[0], quad.colour))
            .collect();
        assert_eq!(squares, expected);
    }
}

fn prompt(session: &Session) -> Option<&cs_ui::message_box::MessageBox> {
    session
        .host
        .front
        .ui
        .messages
        .focused()
        .filter(|message| message.request().role == "hud.death.respawn_prompt")
}

#[test]
fn t_hud_16_death_prompt_ignores_keys_limits_sends_and_plays_respawn_effect() {
    let source = fixture::source(fixture::HUD, false).unwrap().with(
        "profile/effects.toml",
        "[events.level_up]\nids = [70, 71]\nchoice = 'nation'\n[events.respawn]\nids = [72, 71]\nchoice = 'nation'\n",
    );
    let tables = engine::engine_tables().unwrap();
    let mut templates = cs_formats::table::TableBuilder::new(tables.get("npc_templates").unwrap());
    templates.push_row(
        cs_formats::table::RowInput::new(())
            .with("id", 123u32)
            .with("name", "npc.fixture.beast"),
    );
    let source = source
        .with(
            "tables/npc_templates.cstbl",
            templates.finish(&cs_formats::table::NoResolver).unwrap().bytes(),
        )
        .with("strings/en/npc.toml", "'npc.fixture.beast' = 'Fixture Beast'");
    let mut monster = spawn();
    if let ServerMessage::EntitySpawn {
        kind,
        template,
        player,
        name,
        social,
        ..
    } = &mut monster
    {
        *kind = EntityKind::Monster;
        *template = 123;
        *player = None;
        *social = None;
        name.clear();
    }
    let death = ServerMessage::Death {
        id: OWN,
        killer: Some(OTHER),
    };
    let respawn = ServerMessage::Respawn {
        zone: 14,
        position: [8.0, 0.0, 4.0],
        heading: 1.0,
        hp: 47,
        mp: 23,
    };
    let command = |line: &str| ClientMessage::GmCommand { line: line.into() };
    let script = WorldScript::new(OWN)
        .at(0, monster)
        .on_send(command("first death"), [(0, death.clone())])
        .on_send(command("repeat death"), [(0, death.clone())])
        .on_send(command("later death"), [(0, death)])
        .on_send(ClientMessage::RespawnRequest, [(10, respawn)]);
    let mut session = Session::new(&source, script);
    session.host.platform.background = true;
    let inventory = session.front().ui.windows.create("inventory", 1).unwrap();
    session.front().ui.windows.show(inventory, true);
    session
        .front()
        .send_world(ClientMessage::Target { target: Some(OTHER) })
        .unwrap();
    session.front().send_world(command("first death")).unwrap();
    session.advance(1);
    assert!(prompt(&session).unwrap().request().ignore_keys);
    assert_eq!(
        session
            .lines()
            .iter()
            .filter(|line| line.colour == 0xffff8080)
            .count(),
        1
    );
    assert!(
        session
            .lines()
            .iter()
            .any(|line| line.text == "Fixture Beast 123")
    );
    assert_eq!(session.host.platform.attention, 1);
    assert!(!session.front().ui.windows.window(inventory).unwrap().visible());
    session.key(KeyCode::Enter);
    session.key(KeyCode::Escape);
    assert!(prompt(&session).is_some());
    for message in [
        ClientMessage::Emote { action: 1 },
        ClientMessage::Posture { sitting: true },
        ClientMessage::Target { target: None },
        ClientMessage::Interact { target: OTHER },
        ClientMessage::TargetHpRequest { target: OTHER },
        ClientMessage::AttackStart { target: OTHER },
        ClientMessage::AttackStop,
    ] {
        let count = session.recording.messages().len();
        session.front().send_world(message).unwrap();
        assert_eq!(session.recording.messages().len(), count);
    }
    let chat = ClientMessage::ChatSend {
        channel: cs_client::session::messages::ChatChannel::Say,
        to: None,
        text: "Hello".into(),
    };
    session.front().send_world(chat.clone()).unwrap();
    assert!(
        session
            .recording
            .messages()
            .iter()
            .any(|entry| entry.message == chat)
    );
    session.front().send_world(command("repeat death")).unwrap();
    session.advance(1);
    assert_eq!(
        session
            .lines()
            .iter()
            .filter(|line| line.colour == 0xffff8080)
            .count(),
        1
    );

    let box_ = prompt(&session).unwrap();
    let ok = box_.tree.find(["ok"]).unwrap();
    let [l, t, r, b] = box_.tree.node(ok).unwrap().rect;
    session.mouse([(l + r) / 2, (t + b) / 2], ButtonState::Pressed);
    session.mouse([(l + r) / 2, (t + b) / 2], ButtonState::Released);
    session.front().send_world(ClientMessage::RespawnRequest).unwrap();
    assert_eq!(
        session
            .recording
            .messages()
            .iter()
            .filter(|entry| entry.message == ClientMessage::RespawnRequest)
            .count(),
        1
    );
    session.advance(20);
    assert!(prompt(&session).is_none());
    assert!(!session.window("target_bar").visible());
    assert!(session.front().world_target().is_none());
    assert_eq!(session.front().world_player().unwrap().position, [8.0, 0.0, 4.0]);
    assert_eq!(session.front().world_player().unwrap().character.hp, 47);
    let events = session.front().take_hud_events();
    assert!(events.iter().any(|event| matches!(event, Event::HelperRespawn)));
    assert!(events.iter().any(|event| matches!(event, Event::Effect(effect)
        if effect.effect_id == 72 && effect.destination.entity() == Some(OWN))));
    session.advance(105);
    session.front().send_world(command("later death")).unwrap();
    session.advance(1);
    assert_eq!(
        session
            .lines()
            .iter()
            .filter(|line| line.colour == 0xffff8080)
            .count(),
        2
    );
    assert!(prompt(&session).is_some());
}

#[test]
fn skc_001_lay_060_hud_registers_and_resolves_skill_windows() {
    use cs_formats::layout::{self, AreaKind, NodeKind};
    use cs_profile::{MANIFEST_ID, ProfileSource, engine::skills_ui::Window};

    const SKILLS: &str = "ui/hud/skills.cslayout";
    const CLASS: &str = "ui/hud/class_change.cslayout";

    let mut source = fixture::source(fixture::HUD, false).unwrap()
        .with(MANIFEST_ID, "name='skills-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','skills']")
        .with("strings/en/skills.toml", "skills.class.offer='Change class?'")
        .with("profile/skills.toml", r#"
            [window]
            slots = 2
            slot_area_kind = 3
            ids = { POINTS_FREE = "free_label", pane = "inner", slot_0 = "shared" }
            search = ["pane", "root"]
            [class_window]
            ids = { message = "offer_label" }
        "#);

    let read_layout = |id: &str| layout::read(&source.read(id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let hud = read_layout("ui/hud/hp_bar.cslayout");
    let mut skills = read_layout(SKILLS);
    let mut class = read_layout(CLASS);
    let rename = |mut node: layout::LayoutNode, id: &str| {
        node.id = id.into();
        node
    };
    let label = hud.root.find_child("Text_MSP").unwrap().clone();
    let mut pane = rename(skills.root.clone(), "inner");
    let mut area = rename(hud.root.find_child("area_HPBar").unwrap().clone(), "shared");
    area.kind = NodeKind::Area {
        area_kind: AreaKind::Number(3),
    };
    let mut wrong_area = area.clone();
    wrong_area.kind = NodeKind::Area {
        area_kind: AreaKind::Number(4),
    };
    let mut later_label = rename(label.clone(), "FREE_LABEL");
    later_label.role = 17;
    pane.children = vec![
        rename(label.clone(), "free_label"),
        later_label,
        area,
        wrong_area,
        rename(label.clone(), "shared"),
    ];
    skills.root.children = vec![rename(label.clone(), "free_label"), pane];
    class.root.children = vec![rename(label, "offer_label")];
    source.insert(SKILLS, layout::write(&skills).unwrap());
    source.insert(CLASS, layout::write(&class).unwrap());

    let session = Session::new(&source, WorldScript::new(OWN));
    let front = &session.host.front;
    let hud = front.hud().unwrap();
    let ui = &front.ui.windows;
    let node = |window: Window, id: &str| {
        let bound = hud.skill_control(ui, window, id)?;
        session.window(window.name()).tree.node(bound)
    };
    assert!(!session.window("skills").visible());
    assert!(!session.window("class_change").visible());
    assert_eq!(node(Window::Skills, "points_free").unwrap().role, 17);
    assert!(matches!(
        node(Window::Skills, "slot_0").unwrap().kind,
        NodeKind::Area {
            area_kind: AreaKind::Number(3)
        }
    ));
    assert!(node(Window::Skills, "slot_1").is_none());
    assert_eq!(
        node(Window::ClassChange, "message").unwrap().control_id,
        "offer_label"
    );
    let missing: Vec<_> = hud.missing_bindings().collect();
    assert!(missing.contains(&(SKILLS, "slot_1")));
    assert!(missing.contains(&(CLASS, "accept")));
    assert!(!missing.contains(&(SKILLS, "points_free")));
    assert!(!missing.contains(&(CLASS, "message")));
}

#[path = "hud_core/fidelity.rs"]
mod fidelity;
#[path = "hud_core/items_acceptance.rs"]
mod items_acceptance;
#[path = "hud_core/status_acceptance.rs"]
mod status_acceptance;
#[path = "hud_core/task_bar_parts.rs"]
mod task_bar_parts;

#[test]
fn t_hud_15_cached_party_position_reprojects_on_zoom_and_clears_on_removal() {
    use cs_client::session::npc::{PartyPosition, PartyRemovedReason};
    use cs_ui::draw::UiTexture;
    let script = reply(
        WorldScript::new(OWN),
        90,
        vec![ServerMessage::PartyPositions {
            positions: vec![PartyPosition {
                member: 500,
                zone: 14,
                x: 10.0,
                z: 10.0,
            }],
        }],
    );
    let script = reply(
        script,
        91,
        vec![ServerMessage::PartyRemoved {
            member: 500,
            reason: PartyRemovedReason::Left,
        }],
    );
    let mut session = Session::new(&notice_source("minimap.zoom = 2\nminimap.zoom_step = 1"), script);
    session.front().update_hud_zone(14, &test_zone(), [0.0; 3]);
    session.key(KeyCode::KeyM);
    let dots = |frame: &cs_ui::draw::UiDrawList| {
        frame
            .quads
            .iter()
            .filter(|quad| quad.colour == 0xffffff00 && matches!(quad.texture, UiTexture::Solid))
            .map(|quad| quad.rect)
            .collect::<Vec<_>>()
    };
    assert!(dots(&draw(&mut session)).is_empty());
    session.trigger(90);
    let before = dots(&draw(&mut session));
    assert_eq!(before.len(), 1);
    session.button("minimap", &["Btn_ZoomIn"]);
    session.button("minimap", &["Btn_ZoomIn"]);
    let after = dots(&draw(&mut session));
    assert_eq!(after.len(), 1);
    assert!(after[0][0] > before[0][0]);
    session.trigger(91);
    assert!(dots(&draw(&mut session)).is_empty());
}

impl Session {
    /// Presses Ctrl+Shift+`code` for one frame: the default chords of `stats_overlay` and `stats_page` (SET-070).
    fn ctrl_shift(&mut self, code: KeyCode) {
        let key = |code, state| {
            InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(code),
                logical: LogicalKey::Character("fixture".into()),
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            })
        };
        for code in [KeyCode::ControlLeft, KeyCode::ShiftLeft, code] {
            self.front().queue_input(key(code, ButtonState::Pressed));
        }
        self.advance(1);
        for code in [code, KeyCode::ShiftLeft, KeyCode::ControlLeft] {
            self.front().queue_input(key(code, ButtonState::Released));
        }
        self.advance(1);
    }

    fn stats_level(&self) -> Option<String> {
        self.host
            .front
            .current_setting("interface.stats_overlay")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
    }

    /// The UI as the window host draws it: the shared draw, then the overlay. Returns the list and the overlay's
    /// quads, which sit beneath the image cursor when there is one.
    fn draw_with_overlay(&mut self) -> (cs_ui::draw::UiDrawList, Vec<cs_ui::draw::UiQuad>) {
        let mut list = draw(self);
        let before = list.quads.len();
        self.front().draw_stats_overlay(&mut list).unwrap();
        let added = list.quads.len() - before;
        let end = match self.host.front.ui.cursor.drawn_image() {
            Some(cursor) => {
                assert_eq!(list.quads.last(), Some(cursor), "the image cursor stays on top");
                list.quads.len() - 1
            }
            None => list.quads.len(),
        };
        let overlay = list.quads.get(end - added..end).unwrap().to_vec();
        (list, overlay)
    }
}

/// The left, top, right and bottom of a set of quads.
fn bounds(quads: &[cs_ui::draw::UiQuad]) -> [f32; 4] {
    quads
        .iter()
        .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |[l, t, r, b], quad| {
            [
                l.min(quad.rect[0]),
                t.min(quad.rect[1]),
                r.max(quad.rect[2]),
                b.max(quad.rect[3]),
            ]
        })
}

/// T-SET-11 (SET-070, SET-071, ENG-120): the `stats_overlay` action steps off → fps → basic → full (this session is
/// in developer mode) → off and stores each level; each level shows the snapshot's values; `stats_page` turns the
/// `full` page; the overlay is drawn by the window host only, in its corner 4 px from the edges, white with an
/// eight-copy black outline, above the windows and beneath the image cursor.
#[test]
fn t_set_11_overlay_action_levels_storage_and_drawing() {
    use cs_ui::draw::UiTexture;
    // The fixture's bindings replace the defaults (INP-031); these are the defaults of the two actions.
    let source = notice_source("").with(
        engine::controls::BINDINGS_FILE,
        "[[bind]]\naction = 'stats_overlay'\nkeys = ['Ctrl+Shift+KeyF']\n\
         [[bind]]\naction = 'stats_page'\nkeys = ['Ctrl+Shift+KeyP']\n",
    );
    let script = reply(WorldScript::new(OWN), 40, vec![stats(10, 20, 5, 10, 0, None)]);
    let mut session = Session::new(&source, script);
    // ENG-121's network group counts what crosses the session port: the request out and its reply in.
    session.trigger(40);
    session.advance(1);
    let network = session.host.front.stats_snapshot().network;
    assert_eq!(network.connection, cs_client::stats::Connection::World);
    assert!(
        network.messages_out >= 1 && network.messages_in >= 1,
        "{network:?}"
    );
    assert_eq!(network.transport, None);
    assert_eq!(session.stats_level().as_deref(), Some("off"));
    assert!(session.host.front.stats_overlay_lines().is_empty());
    let (_, overlay) = session.draw_with_overlay();
    assert!(overlay.is_empty());

    session.ctrl_shift(KeyCode::KeyF);
    assert_eq!(session.stats_level().as_deref(), Some("fps"));
    // 0.05 s fixed frames: 20 frames in the last second.
    let snapshot = session.host.front.stats_snapshot().frame;
    assert_eq!(snapshot.short.frames, 20);
    assert_eq!(snapshot.long_frames, None);
    assert_eq!(session.host.front.stats_overlay_lines(), ["FPS   20.0   50.0 ms"]);
    // A host that owns the loop adds its measure: the long-frame count and per-step times (ENG-111).
    let measure = session.frames.measure();
    session.front().record_frame_loop(&measure);
    let snapshot = session.host.front.stats_snapshot().frame;
    // The count comes from real CPU times, so a loaded machine may see a long frame; it is the loop's own count.
    assert_eq!(snapshot.long_frames, Some(measure.long_frames));
    assert!(snapshot.steps_ms.iter().all(Option::is_some));

    // The shared UI draw, used headless and for captures, never contains the overlay.
    let shared = draw(&mut session).quads.len();
    let (list, overlay) = session.draw_with_overlay();
    assert_eq!(list.quads.len(), shared + overlay.len());
    let glyph = |quad: &&cs_ui::draw::UiQuad| matches!(quad.texture, UiTexture::GlyphAtlas(_));
    assert!(overlay.iter().all(|quad| glyph(&quad)));
    let white: Vec<_> = overlay
        .iter()
        .filter(|quad| quad.colour == 0xffff_ffff)
        .cloned()
        .collect();
    let black = overlay.iter().filter(|quad| quad.colour == 0xff00_0000).count();
    assert!(!white.is_empty());
    assert_eq!(black, 8 * white.len(), "HUD-004 outline");
    assert_eq!(white.len() + black, overlay.len());
    let [left, top, ..] = bounds(&white);
    assert!(
        (4.0..12.0).contains(&left) && (4.0..16.0).contains(&top),
        "{left} {top}"
    );

    // With the image cursor, the overlay goes beneath it (`draw_with_overlay` checks the cursor stays last).
    session
        .front()
        .settings_store()
        .commit("interface.cursor", toml::Value::String("image".into()))
        .unwrap();
    session
        .front()
        .queue_input(InputEvent::CursorMoved(CursorPosition { x: 500.0, y: 400.0 }));
    session.advance(1);
    assert!(session.host.front.ui.cursor.drawn_image().is_some());
    let (_, under_cursor) = session.draw_with_overlay();
    assert_eq!(under_cursor.len(), overlay.len());

    session
        .front()
        .settings_store()
        .commit(
            "interface.stats_corner",
            toml::Value::String("bottom_right".into()),
        )
        .unwrap();
    session.advance(1);
    let (_, overlay) = session.draw_with_overlay();
    let [.., right, bottom] = bounds(&overlay);
    assert!(right <= 1024.0 - 3.0 && right > 1024.0 - 16.0, "{right}");
    assert!(bottom <= 768.0 - 3.0 && bottom > 768.0 - 20.0, "{bottom}");

    session.ctrl_shift(KeyCode::KeyF);
    assert_eq!(session.stats_level().as_deref(), Some("basic"));
    let lines = session.host.front.stats_overlay_lines().to_vec();
    assert_eq!(lines.len(), 7, "{lines:?}");
    assert_eq!(lines[0], "FPS   20.0   50.0 ms");
    assert_eq!(lines[1], "10s p99   50.0 max   50.0 ms");
    // The scripted session has no transport: round-trip times are absent, not invented.
    assert_eq!(lines[2], "RTT    n/a mean    n/a ms");

    session.ctrl_shift(KeyCode::KeyF);
    assert_eq!(session.stats_level().as_deref(), Some("full"));
    assert_eq!(session.host.front.stats_overlay_lines()[0], "1/9 frame");
    session.ctrl_shift(KeyCode::KeyP);
    assert_eq!(session.host.front.stats_page(), 1);
    assert_eq!(session.host.front.stats_overlay_lines()[0], "2/9 render");

    session.ctrl_shift(KeyCode::KeyF);
    assert_eq!(session.stats_level().as_deref(), Some("off"));
    assert!(session.host.front.stats_overlay_lines().is_empty());
    let (_, overlay) = session.draw_with_overlay();
    assert!(overlay.is_empty());
    // Pages turn only while `full` shows.
    session.ctrl_shift(KeyCode::KeyP);
    assert_eq!(session.host.front.stats_page(), 1);
}
