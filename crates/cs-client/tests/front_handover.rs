//! Stub-driven acceptance for the hand-over, loading, placeholder world and exit menu.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Duration};

use cs_client::front::{
    FrontCommand, FrontOptions, FrontRuntime, LoadingOverride, Screen, ScreenAction,
    messages::{ClientMessage, Credential, DisconnectReason, ServerMessage, SessionRole, SystemMessageStyle},
    roles::FrontContent,
    session::{SessionError, SessionEvent, SessionPort},
    stub::{StubConfig, StubPort},
};
use cs_engine::{
    clock::FrameClock,
    frame::FrameLoop,
    loading::{LoadState, LoadingPhase},
    sets::LoadClass,
};
use cs_platform::{
    input::{
        ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
        PhysicalKey,
    },
    window::WindowEvent,
};
use cs_profile::{
    MemorySource, Profile,
    engine::{engine_tables, profile_schema},
};
use cs_render::shading::LightKind;
use cs_testdata::front::login as fixture;
use cs_ui::{BoxAnswer, draw::UiDrawList};

const CHARACTERS: &str = r#"
last_winner = 1
[[characters]]
slot = 0
name = "Fixture"
nation = 1
race = 1
class = 1
level = 7
zone = 14
"#;

const LOADING: &str = r#"
[[variants]]
window = "loading_area"
zones = [14]
winner = 1
[[variants]]
window = "loading_winner"
winner = 1
[[phases]]
phase = "start"
text = "front.start"
bar = 30
[[phases]]
phase = "effects"
text = "front.effects"
bar = [10, 90]
[[phases]]
phase = "world_data"
text = "front.data"
bar = "count"
"#;

const WINDOWS: &str = r#"
[loading_area]
layout = "ui/load-fixture.cslayout"
[loading_winner]
layout = "ui/load-fixture.cslayout"
[exit_menu]
layout = "ui/exit-fixture.cslayout"
[preferences]
[character_select]
layout = "ui/load-fixture.cslayout"
[cursor]
layout = "ui/cursor-a.cslayout"
[message_box]
layout = "ui/message.cslayout"
"#;

const LOAD_LAYOUT: &str = r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
rect = [0, 0, 400, 200]
[[root.children]]
id = "version"
kind = "text"
rect = [4, 5, 84, 25]
font = { role = "ui", size = 10 }
[[root.children]]
id = "info"
kind = "text"
rect = [30, 70, 190, 90]
font = { role = "ui", size = 10 }
"#;

const MENU_LAYOUT: &str = r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
rect = [0, 0, 200, 180]
[[root.children]]
id = "remapped_return"
kind = "button"
rect = [10, 10, 100, 40]
[[root.children]]
id = "btn_exit"
kind = "button"
rect = [10, 45, 100, 75]
[[root.children]]
id = "configure"
kind = "button"
rect = [10, 80, 100, 110]
[[root.children]]
id = "btn_cancel"
kind = "button"
rect = [10, 115, 100, 145]
"#;

#[derive(Default)]
struct Traffic {
    incoming: VecDeque<SessionEvent>,
    sent: Vec<ClientMessage>,
}

struct Port(StubPort, Rc<RefCell<Traffic>>);

impl SessionPort for Port {
    fn advance(&mut self, now: f64) {
        self.0.advance(now);
    }

    fn connect(&mut self, role: SessionRole, host: &str, port: u16) -> Result<(), SessionError> {
        self.0.connect(role, host, port)
    }

    fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError> {
        self.1.borrow_mut().sent.push(message.clone());
        self.0.send(role, message)
    }

    fn close(&mut self, role: SessionRole) {
        self.0.close(role);
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.1.borrow_mut().incoming.pop_front().or_else(|| self.0.poll())
    }
}

struct Driver {
    front: FrontRuntime,
    clock: FrameLoop,
    traffic: Rc<RefCell<Traffic>>,
}

impl Driver {
    fn new(mode: &str, answers: &str, version_source: &str) -> Self {
        Self::with_loading_wait(mode, answers, version_source, Duration::ZERO)
    }

    /// [`Self::new`] with F3's wait in loading contexts, `engine.loading_wait_ms` (ENG-070).
    fn with_loading_wait(mode: &str, answers: &str, version_source: &str, loading_wait: Duration) -> Self {
        Self::with_extra(mode, answers, version_source, loading_wait, |_| {})
    }

    /// [`Self::with_loading_wait`] with `extra` applied to the source last.
    fn with_extra(
        mode: &str,
        answers: &str,
        version_source: &str,
        loading_wait: Duration,
        extra: impl FnOnce(&mut MemorySource),
    ) -> Self {
        let mut source = fixture::source(false, false).unwrap();
        let scene =
            cs_profile::ProfileSource::read(&source, "profile/front/scenes/fixture.toml", 4096).unwrap();
        source.insert(
            "profile/front/scenes/fixture.toml",
            format!(
                "opening = 'profile/front/camera/test-entry.toml'\nfade_per_second = 2\nspot = {{ inner_max = 0.5, open_rate = 0.01 }}\n{}",
                str::from_utf8(&scene).unwrap()
            ),
        );
        source.insert(
            "profile/front/camera/test-entry.toml",
            "format = 1\nkeys_per_second = 5\neye = [[0, 2, -4], [0, 2, -4]]\nlook_at = [[0, 1, 0], [0, 1, 0]]",
        );
        source.insert("profile/front/front.toml", format!(
            "{}\n[select]\nhandover = '{mode}'\n[loading]\nversion_source = '{version_source}'\nversion_value = 'fixture'\nversion_position = [17, 21]",
            fixture::FRONT,
        ));
        Self::build_with(source, answers, true, loading_wait, extra)
    }

    fn from_source_with_exit_menu(source: MemorySource, answers: &str, exit_menu: bool) -> Self {
        Self::build(source, answers, exit_menu, Duration::ZERO)
    }

    fn build(source: MemorySource, answers: &str, exit_menu: bool, loading_wait: Duration) -> Self {
        Self::build_with(source, answers, exit_menu, loading_wait, |_| {})
    }

    fn build_with(
        mut source: MemorySource,
        answers: &str,
        exit_menu: bool,
        loading_wait: Duration,
        extra: impl FnOnce(&mut MemorySource),
    ) -> Self {
        source.insert(
            cs_profile::MANIFEST_ID,
            "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud']",
        );
        source.insert("profile/front/loading.toml", LOADING);
        source.insert("ui/load-fixture.cslayout", LOAD_LAYOUT);
        if exit_menu {
            source.insert("profile/ui/windows.toml", WINDOWS);
            source.insert("ui/exit-fixture.cslayout", MENU_LAYOUT);
            source.insert(
                "profile/hud.toml",
                "[windows.exit_menu.ids]\nbtn_chr = 'remapped_return'",
            );
            source.insert(
                "profile/ui/settings.toml",
                "exit_menu_options = 'configure'\n[[window]]\nname = 'preferences'\nopen_on = ['exit_menu']",
            );
            source.insert(
                "profile/controls/bindings.toml",
                "[[bind]]\naction = 'window:exit_menu'\nkeys = ['KeyX']",
            );
        } else {
            source.insert("profile/hud.toml", "");
            source.insert(
                "profile/ui/windows.toml",
                WINDOWS.replace("[exit_menu]\nlayout = \"ui/exit-fixture.cslayout\"\n", ""),
            );
        }
        // The compiled namespace replaces the login fixture's loose one, so it keeps those strings too (STR-003).
        let front_strings = format!(
            "{}{}",
            fixture::STRINGS,
            r#"
"front.loading.version" = "Version {version}"
"front.start" = "Starting"
"front.effects" = "Effects {percent}"
"front.data" = "Page {page} / {count}"
"front.logout.countdown" = "Leaving in {seconds}"
"front.test_message" = "Message for {name}, again {name}"
"front.detail" = "Fixture detail"
"#
        );
        let strings = cs_formats::strings::parse_source("en", "front", front_strings.as_bytes()).unwrap();
        source.insert(
            "strings/en/front.csstr",
            cs_formats::strings::write(&strings).unwrap(),
        );
        let report = cs_formats::strings::parse_source(
            "en",
            "report",
            br#""report.new" = "{reporter} reported {name}.""#,
        )
        .unwrap();
        source.insert(
            "strings/en/report.csstr",
            cs_formats::strings::write(&report).unwrap(),
        );
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let mut zones = cs_formats::table::TableBuilder::new(tables.get("zones").unwrap());
        zones.push_row(
            cs_formats::table::RowInput::new(())
                .with("id", 14u32)
                .with("name", "zone.fixture.name")
                .with("label", "zone.fixture.label")
                .with("zone", "zones/synthetic.cszone")
                .with("environment", "environment/synthetic.csenv"),
        );
        source.insert(
            "tables/zones.cstbl",
            zones
                .finish(&cs_formats::table::NoResolver)
                .unwrap()
                .bytes()
                .to_vec(),
        );
        extra(&mut source);
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let stub = fixture::stub(CHARACTERS, answers);
        let port = StubConfig::parse(stub.as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap();
        let traffic = Rc::new(RefCell::new(Traffic::default()));
        let front = FrontRuntime::new(
            FrontOptions {
                startup: cs_client::front::StartupChecks {
                    developer: true,
                    manifests_match: true,
                    launch_token_valid: false,
                },
                loading_wait,
                build: "fixture-build".into(),
                content_release: 0,
                ..FrontOptions::default()
            },
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, &source),
            Box::new(Port(port, Rc::clone(&traffic))),
        )
        .unwrap();
        let clock = FrameLoop::new(
            FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
            true,
        );
        let mut driver = Self {
            front,
            clock,
            traffic,
        };
        driver.until(|front| front.screen() == Screen::Login);
        driver
    }

    fn frame(&mut self) {
        self.clock.run(&mut self.front);
    }

    fn until(&mut self, predicate: impl Fn(&FrontRuntime) -> bool) {
        for _ in 0..200 {
            if predicate(&self.front) {
                return;
            }
            self.frame();
        }
        panic!("condition not reached: {:?}", self.front.state());
    }

    fn action(&mut self, action: ScreenAction) {
        self.front.queue_action(action);
        self.frame();
    }

    fn login(&mut self) {
        self.action(ScreenAction::LoginSubmit {
            account: Credential(fixture::ACCOUNT.into()),
            password: Credential(fixture::PASSWORD.into()),
        });
        self.until(|front| !front.worlds().is_empty());
        self.action(ScreenAction::WorldListConnect { world: 1 });
        self.until(|front| {
            front.screen() == Screen::CharacterSelect
                && front.state().ui_input_enabled
                && !front.select_camera().unwrap().playing()
        });
    }

    fn world(&mut self) {
        self.login();
        self.action(ScreenAction::SelectStart);
        self.until(|front| front.screen() == Screen::World);
    }

    fn key(&mut self, physical: KeyCode, named: Option<NamedKey>) {
        let logical = named.map_or_else(|| LogicalKey::Character("x".into()), LogicalKey::Named);
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(physical),
                logical: logical.clone(),
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            }));
            self.frame();
        }
    }

    fn click(&mut self, x: f64, y: f64) {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::MouseButton {
                button: MouseButton::Left,
                position: CursorPosition { x, y },
                state,
                synthetic: false,
            });
            self.frame();
        }
    }

    fn inject(&mut self, role: SessionRole, message: ServerMessage) {
        self.traffic
            .borrow_mut()
            .incoming
            .push_back(SessionEvent::Message { role, message });
    }

    fn sent(&self, message: ClientMessage) -> usize {
        self.traffic
            .borrow()
            .sent
            .iter()
            .filter(|sent| **sent == message)
            .count()
    }
}

#[test]
fn t_gst_14_chosen_handover_modes_and_enter_skip() {
    for (mode, steps) in [("clip_end", 4), ("fade_end", 11), ("both", 11)] {
        let mut driver = Driver::new(mode, "", "build");
        driver.login();
        driver.front.set_front_cursor_mode(true);
        driver
            .front
            .queue_input(InputEvent::CursorMoved(CursorPosition { x: 150.0, y: 180.0 }));
        driver.frame();
        driver.front.follow_chosen_clip(true);
        driver.action(ScreenAction::SelectStart);
        assert!(!driver.front.state().ui_input_enabled);
        assert_eq!(driver.front.handover_alpha(), None);
        driver.until(|front| front.handover_alpha().is_some());
        assert_eq!(driver.front.handover_alpha(), Some(0.0));
        assert!(driver.front.front_music_playing());
        let camera = driver.front.select_camera().unwrap();
        assert_eq!(camera.chosen(), Some(0));
        assert!(matches!(
            camera.spot().unwrap().kind,
            LightKind::Spot { inner: 0.5, .. }
        ));
        let began = driver.front.front_time().number;
        for _ in 0..3 {
            driver.frame();
        }
        // Mark the select bar and message box with images so the draw still verifies order headlessly.
        let image = |asset: &str| cs_formats::layout::LayoutNode {
            id: "draw_marker".into(),
            rect: [1, 1, 2, 2],
            kind: cs_formats::layout::NodeKind::Image {
                texture: Some(asset.into()),
                uv: [0.0, 0.0, 1.0, 1.0],
                animated: false,
                fps: 0.0,
            },
            drag: None,
            role: 0,
            tooltip: None,
            sounds: Default::default(),
            resident: Default::default(),
            hidden: false,
            children: vec![],
        };
        let windows = &mut driver.front.ui.windows;
        let id = windows.named_window("character_select").unwrap();
        let tree = &mut windows.window_mut(id).unwrap().tree;
        tree.append_layout(tree.root().unwrap(), &image("ui/bar-test.ktx2"))
            .unwrap();
        assert!(driver.front.post_box("nation.confirm", &[]));
        let message = driver.front.ui.messages.focused_mut().unwrap();
        message
            .tree
            .append_layout(message.tree.root().unwrap(), &image("ui/box-test.ktx2"))
            .unwrap();
        let mut list = UiDrawList::default();
        driver.front.draw_ui(&mut list);
        let assets = list
            .quads
            .iter()
            .filter_map(|quad| match &quad.texture {
                cs_ui::draw::UiTexture::Asset(asset) => Some(asset.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(
            assets.ends_with(&["ui/bar-test.ktx2", "ui/box-test.ktx2", "ui/cursor-a.ktx2"]),
            "{assets:?}"
        );
        let fade = list.quads.last().unwrap();
        assert_eq!(fade.rect, [0.0, 0.0, 1024.0, 768.0]);
        assert_eq!(fade.colour, 77 << 24);
        driver.front.report_chosen_clip(true);
        driver.until(|front| front.screen() == Screen::Loading);
        assert_eq!(driver.front.front_time().number - began, steps);
        assert_eq!(driver.front.handover_alpha(), None);
        assert!(!driver.front.front_music_playing());
    }

    let mut late_clip = Driver::new("both", "", "build");
    late_clip.login();
    late_clip.front.follow_chosen_clip(true);
    late_clip.action(ScreenAction::SelectStart);
    late_clip.until(|front| front.handover_alpha() == Some(1.0));
    late_clip.frame();
    assert_eq!(late_clip.front.screen(), Screen::CharacterSelect);
    late_clip.front.report_chosen_clip(true);
    late_clip.frame();
    assert_eq!(late_clip.front.screen(), Screen::Loading);

    let mut skip = Driver::new("both", "[answers.select]\ndelay = 0.2", "build");
    skip.login();
    skip.front.follow_chosen_clip(true);
    skip.action(ScreenAction::SelectStart);
    assert!(!skip.front.dispatch(ScreenAction::HandoverSkip));
    skip.until(|front| front.handover_alpha().is_some());
    skip.key(KeyCode::Enter, Some(NamedKey::Enter));
    assert_eq!(skip.front.screen(), Screen::Loading);
}

#[test]
fn t_gst_14_loading_phase_order_version_variant_and_zone_ready() {
    for (source, version) in [("build", "fixture-build"), ("content", "0"), ("fixed", "fixture")] {
        let mut driver = Driver::new("clip_end", "[answers.zone_ready]\ndelay = 8", source);
        driver.login();
        driver.action(ScreenAction::SelectStart);
        driver.until(|front| front.screen() == Screen::Loading);
        assert_eq!(driver.front.state().visible_windows, ["loading_area"]);
        assert_eq!(driver.front.state().loading.unwrap().bar, 30.0);
        let ui = &driver.front.ui.windows;
        let window = ui.window(ui.named_window("loading_area").unwrap()).unwrap();
        assert_eq!(window.rect(), [312, 284, 712, 484]);
        let label = window.tree.node(window.tree.find(["version"]).unwrap()).unwrap();
        assert_eq!(label.rect, [17, 21, 97, 41]);
        assert_eq!(label.text.as_deref().unwrap(), format!("Version {version}"));
        assert!(ui.focused().is_none());
        driver.front.set_loading_override(Some(LoadingOverride::Progress {
            phase: LoadingPhase::Effects,
            percent: 75,
        }));
        driver.frame();
        let held = driver.front.state().loading.unwrap();
        assert_eq!(held.text, "Effects 75");
        assert_eq!(held.bar, 70.0);
        driver.front.set_loading_override(None);

        let blocking = LoadClass::Blocking(LoadingPhase::Effects);
        assert!(driver.front.loading.request(1, blocking, 1));
        assert!(driver.front.loading.request(2, blocking, 3));
        let completion = driver.front.completion_sender();
        completion.send((1, LoadState::Ready)).unwrap();
        driver.frame();
        let display = driver.front.state().loading.unwrap();
        assert_eq!(display.phase, LoadingPhase::Effects);
        assert_eq!(display.bar, 30.0);
        assert_eq!(display.text, "Effects 25");
        assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 0);
        driver.inject(SessionRole::World, ServerMessage::ZoneEntered { zone: 14 });
        completion.send((2, LoadState::Ready)).unwrap();

        let mut phases = vec![LoadingPhase::Start];
        while driver.front.loading_phase() != Some(LoadingPhase::WorldData) {
            let phase = driver.front.loading_phase().unwrap();
            if phases.last() != Some(&phase) {
                phases.push(phase);
            }
            assert!(driver.front.front_time().number < 100);
            driver.frame();
        }
        phases.push(LoadingPhase::WorldData);
        assert_eq!(phases, LoadingPhase::ALL);
        assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 1);

        driver.inject(SessionRole::World, ServerMessage::ZoneEntered { zone: 5 });
        for _ in 0..103 {
            driver.inject(
                SessionRole::World,
                ServerMessage::WarState {
                    last_winner: 0,
                    open: false,
                },
            );
        }
        driver.frame();
        let counted = driver.front.state().loading.unwrap();
        assert_eq!((counted.page, counted.count, counted.bar), (2, 4, 4.0));
        assert_eq!(counted.text, "Page 2 / 4");
        assert_eq!(counted.window.name, "loading_area");
        assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 1);
        driver.inject(SessionRole::World, ServerMessage::ZoneEntered { zone: 14 });
        driver.until(|front| front.screen() == Screen::World);
        let player = driver.front.world_player().unwrap();
        assert_eq!(player.zone, 14);
        assert_eq!(player.character.summary.name, "Fixture");
        assert_eq!(player.position, [0.0; 3]);
        assert!(driver.front.state().slots.iter().all(Option::is_none));
        assert!(driver.front.hud().is_some());
        assert!(driver.front.world_controls().is_some());
        assert!(driver.front.select_camera().is_none());
        driver.inject(
            SessionRole::World,
            ServerMessage::Teleport {
                position: [3.0, 4.0, 5.0],
                heading: 0.7,
            },
        );
        driver.frame();
        assert_eq!(driver.front.screen(), Screen::World);
        assert_eq!(driver.front.world_player().unwrap().position, [3.0, 4.0, 5.0]);
        driver.inject(
            SessionRole::World,
            ServerMessage::WarState {
                last_winner: 1,
                open: false,
            },
        );
        driver.inject(
            SessionRole::World,
            ServerMessage::ZoneChange {
                zone: 15,
                position: [6.0, 7.0, 8.0],
                heading: 0.3,
            },
        );
        driver.until(|front| front.screen() == Screen::Loading);
        assert_eq!(driver.front.state().visible_windows, ["loading_winner"]);
        let player = driver.front.world_player().unwrap();
        assert_eq!(
            (player.zone, player.position, player.heading),
            (15, [6.0, 7.0, 8.0], 0.3)
        );
    }
}

#[test]
fn gst_156_loading_waits_without_a_client_deadline() {
    use cs_engine::{
        clock::FrameTime,
        frame::{FrameHost, FrameStep},
    };

    let mut driver = Driver::new("clip_end", "[answers.zone_ready]\ndelay = 8", "build");
    driver.login();
    driver.action(ScreenAction::SelectStart);
    driver.until(|front| front.screen() == Screen::Loading);
    let blocking = LoadClass::Blocking(LoadingPhase::Effects);
    assert!(driver.front.loading.request(1, blocking, 1));
    let future = FrameTime {
        now: driver.front.front_time().now + 86_400.0,
        ..driver.front.front_time()
    };
    driver.front.step(FrameStep::Begin, future);
    driver.front.step(FrameStep::Network, future);
    driver.front.step(FrameStep::Screen, future);
    driver.front.step(FrameStep::Screen, future);
    driver.front.step(FrameStep::Send, future);
    assert_eq!(driver.front.screen(), Screen::Loading);
    assert_eq!(driver.front.loading_phase(), Some(LoadingPhase::Effects));
    assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 0);
    assert!(driver.front.state().boxes.is_empty());
}

/// A 4 × 4 texture file.
#[cfg(feature = "gpu")]
fn zone_texture_bytes() -> Vec<u8> {
    use cs_formats::texture::{
        ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture, write,
    };
    let pixels = [90_u8, 120, 150, 255].repeat(16);
    write(&WriteTexture {
        info: TextureInfo {
            width: 4,
            height: 4,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Default::default(),
        },
        supercompression: Supercompression::None,
        levels: &[&pixels],
        global_data: &[],
    })
    .unwrap()
}

/// A headless texture cache for ENG-077: `zone/held.ktx2` waits for the returned gate, `zone/fails.ktx2` fails to
/// read, and any other ID is a 4 × 4 texture.
#[cfg(feature = "gpu")]
fn zone_texture_cache() -> (cs_render::TextureCache, std::sync::mpsc::Sender<()>) {
    let bytes = zone_texture_bytes();
    let (open, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let cache = cs_render::TextureCache::new(
        cs_render::GpuDevice::headless().unwrap(),
        cs_render::TextureCacheConfig::default(),
        move |id: &cs_render::resources::AssetId| match id.as_str() {
            "zone/fails.ktx2" => Err("unreadable"),
            "zone/held.ktx2" => gate
                .lock()
                .unwrap()
                .recv()
                .map(|()| bytes.clone())
                .map_err(|_| "gate closed"),
            _ => Ok(bytes.clone()),
        },
    )
    .unwrap();
    (cache, open)
}

/// Runs the cache until `texture` is no longer loading, as the scene's per-frame uploads do.
#[cfg(feature = "gpu")]
fn settle_texture(cache: &mut cs_render::TextureCache, texture: &cs_render::TextureAsset) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while texture.state() == cs_render::LoadState::Loading {
        assert!(
            std::time::Instant::now() < deadline,
            "{} never settled",
            texture.id()
        );
        cache.upload_frame().unwrap();
        if texture.state() == cs_render::LoadState::Loading {
            cache.wait_for_worker(Duration::from_millis(100)).ok();
        }
    }
}

/// The front's frame steps, with F3's time and whether a loading window is shown at the end of each frame.
#[cfg(feature = "gpu")]
struct Timed<'a> {
    front: &'a mut FrontRuntime,
    frames: Vec<(Duration, bool)>,
}

#[cfg(feature = "gpu")]
impl cs_engine::frame::FrameHost for Timed<'_> {
    fn step(&mut self, step: cs_engine::frame::FrameStep, time: cs_engine::clock::FrameTime) {
        use cs_engine::frame::FrameStep;

        let started = std::time::Instant::now();
        self.front.step(step, time);
        match step {
            FrameStep::Completions => self.frames.push((started.elapsed(), false)),
            FrameStep::End => {
                let shown = self
                    .front
                    .state()
                    .visible_windows
                    .iter()
                    .any(|window| window.starts_with("loading_"));
                if let Some(frame) = self.frames.last_mut() {
                    frame.1 = shown;
                }
            }
            _ => {}
        }
    }

    fn in_play(&self) -> bool {
        self.front.in_play()
    }
}

/// T-ENG-11 (ENG-070, ENG-077): with zone loads slowed to 1 s per asset the loading screen's frames go on: each
/// frame's F3 waits for the zone's `blocking` requests at most `engine.loading_wait_ms`, and the frame then runs to
/// its end with the loading window shown, so the window is drawn again at least every `loading_wait_ms` plus one
/// frame. Answering `Ping` meanwhile is the network thread's
/// (`t_eng_14_liveness_holds_through_60_s_minimised_and_a_60_s_loading_wait`).
#[cfg(feature = "gpu")]
#[test]
fn t_eng_11_loads_slowed_to_1_s_per_asset_keep_the_loading_screen_drawn() {
    const WAIT: Duration = Duration::from_millis(200);
    // Scheduling noise on a loaded 4-core machine, still below the 1 s loads; an F3 that waited three times
    // `WAIT` (600 ms) is over the bound.
    const SLACK: Duration = Duration::from_millis(200);
    let bytes = zone_texture_bytes();
    let mut cache = cs_render::TextureCache::new(
        cs_render::GpuDevice::headless().unwrap(),
        cs_render::TextureCacheConfig::default(),
        move |_: &cs_render::resources::AssetId| {
            std::thread::sleep(Duration::from_secs(1));
            Ok::<_, &str>(bytes.clone())
        },
    )
    .unwrap();
    let mut driver = Driver::with_loading_wait("clip_end", "[answers.zone_ready]\ndelay = 8", "build", WAIT);
    driver.login();
    driver.action(ScreenAction::SelectStart);
    driver.until(|front| front.screen() == Screen::Loading);
    let started = std::time::Instant::now();
    let textures: Vec<_> = ["zone/a.ktx2", "zone/b.ktx2", "zone/c.ktx2"]
        .into_iter()
        .map(|id| (cache.load_asset(id.parse().unwrap()), 16))
        .collect();
    driver.front.wait_for_zone_assets(textures.clone());

    let mut timed = Timed {
        front: &mut driver.front,
        frames: Vec::new(),
    };
    while timed.front.zone_assets_pending() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the loads never finished"
        );
        cache.upload_frame().unwrap();
        driver.clock.run(&mut timed);
    }
    let frames = timed.frames;
    for (n, &(f3, shown)) in frames.iter().enumerate() {
        assert!(f3 <= WAIT + SLACK, "frame {n}: F3 took {f3:?}");
        assert!(shown, "frame {n} ended without the loading window");
    }
    assert!(
        frames
            .iter()
            .any(|&(f3, _)| f3 >= WAIT - Duration::from_millis(1)),
        "F3 waits while the loads are pending"
    );
}

fn loading_driver() -> Driver {
    let mut driver = Driver::new("clip_end", "[answers.zone_ready]\ndelay = 8", "build");
    driver.login();
    driver.action(ScreenAction::SelectStart);
    driver.until(|front| front.screen() == Screen::Loading);
    driver
}

/// ENG-077 (ENG-053's complete readiness for the zone set): `ZoneReady` waits while a texture zone entry asked
/// for is still queued, and follows once it is resident.
#[cfg(feature = "gpu")]
#[test]
fn eng_077_zone_ready_waits_for_a_queued_zone_texture() {
    let (mut cache, open) = zone_texture_cache();
    let ready = cache.load_asset("zone/ready.ktx2".parse().unwrap());
    let held = cache.load_asset("zone/held.ktx2".parse().unwrap());
    settle_texture(&mut cache, &ready);
    let mut driver = loading_driver();
    driver
        .front
        .wait_for_zone_assets([(ready, 16), (held.clone(), 64)]);
    for _ in 0..40 {
        cache.upload_frame().unwrap();
        driver.frame();
    }
    assert_eq!(held.state(), cs_render::LoadState::Loading);
    // Registered while the phase `zone` was still ahead, the textures hold it, weighted by size (ENG-072).
    let display = driver.front.state().loading.unwrap();
    assert_eq!(display.phase, LoadingPhase::Zone);
    assert!((display.fraction - 0.2).abs() < 1e-9, "{}", display.fraction);
    assert!(driver.front.zone_assets_pending());
    assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 0);

    open.send(()).unwrap();
    settle_texture(&mut cache, &held);
    assert!(held.is_ready());
    driver.until(|front| front.loading_phase() == Some(LoadingPhase::WorldData));
    driver.frame();
    assert!(!driver.front.zone_assets_pending());
    assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 1);
}

/// ENG-077 with ENG-056: a zone texture that fails counts as done (it draws its stand-in), so it does not hold
/// the loading screen.
#[cfg(feature = "gpu")]
#[test]
fn eng_077_a_failed_zone_texture_does_not_hold_the_loading_screen() {
    let (mut cache, _open) = zone_texture_cache();
    let fails = cache.load_asset("zone/fails.ktx2".parse().unwrap());
    let mut driver = loading_driver();
    // As the scene does: the zone loads at phase `zone`, so its textures hold the step to `world_data`.
    driver.until(|front| front.loading_phase() == Some(LoadingPhase::Zone));
    driver.front.wait_for_zone_assets([(fails.clone(), 64)]);
    for _ in 0..40 {
        driver.frame();
    }
    assert_eq!(fails.state(), cs_render::LoadState::Loading);
    assert_eq!(driver.front.loading_phase(), Some(LoadingPhase::Characters));
    assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 0);

    settle_texture(&mut cache, &fails);
    assert_eq!(fails.state(), cs_render::LoadState::Failed);
    driver.until(|front| front.loading_phase() == Some(LoadingPhase::WorldData));
    driver.frame();
    assert!(!driver.front.zone_assets_pending());
    assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 1);
}

/// ENG-077 for meshes, with ENG-056: `ZoneReady` waits while a mesh zone entry asked for is still queued, and a
/// mesh that failed counts as done (it draws nothing). Both weigh by size in phase `zone` (ENG-072).
#[cfg(feature = "gpu")]
#[test]
fn eng_077_zone_ready_waits_for_a_queued_zone_mesh_but_not_a_failed_one() {
    use cs_render::{GpuDevice, MeshCache, MeshCacheConfig, MeshLoadState};

    let files = cs_testdata::build_files().unwrap();
    let bytes = files["meshes/attrs_pos_only.glb"].clone();
    let (open, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let mut cache = MeshCache::new(
        GpuDevice::headless().unwrap(),
        MeshCacheConfig::default(),
        move |id: &cs_render::resources::AssetId| match id.as_str() {
            "zone/fails.glb" => Err("unreadable"),
            "zone/held.glb" => gate
                .lock()
                .unwrap()
                .recv()
                .map(|()| bytes.clone())
                .map_err(|_| "gate closed"),
            _ => Ok(bytes.clone()),
        },
    )
    .unwrap();
    // The worker reads one mesh at a time: the failed one first, then the held one, which blocks it.
    let fails = cache.load("zone/fails.glb".parse().unwrap());
    cache.finish(&fails, Duration::from_secs(10)).unwrap();
    assert_eq!(fails.state(), MeshLoadState::Failed);
    let held = cache.load("zone/held.glb".parse().unwrap());
    let mut driver = loading_driver();
    driver
        .front
        .wait_for_zone_assets([(fails.clone(), 16), (held.clone(), 64)]);
    for _ in 0..40 {
        cache.upload_frame().unwrap();
        driver.frame();
    }
    assert_eq!(held.state(), MeshLoadState::Loading);
    let display = driver.front.state().loading.unwrap();
    assert_eq!(display.phase, LoadingPhase::Zone);
    assert!((display.fraction - 0.2).abs() < 1e-9, "{}", display.fraction);
    assert!(driver.front.zone_assets_pending());
    assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 0);

    open.send(()).unwrap();
    cache.finish(&held, Duration::from_secs(10)).unwrap();
    assert!(held.asset().is_some());
    driver.until(|front| front.loading_phase() == Some(LoadingPhase::WorldData));
    driver.frame();
    assert!(!driver.front.zone_assets_pending());
    assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 1);
}

/// A load whose state a test sets, standing in for the world set's effect preload.
#[derive(Clone, Default)]
struct HeldLoad(std::sync::Arc<std::sync::Mutex<Option<LoadState>>>);

impl cs_client::front::screens::loading::ZoneAsset for HeldLoad {
    fn load_state(&self) -> LoadState {
        self.0.lock().unwrap().unwrap_or(LoadState::Loading)
    }
}

/// ENG-067, FXR-100: the effect preload started on the zone-entry loading screen is a `blocking` request of phase
/// `effects` (GST-153), so the screen stays in that phase and `ZoneReady` waits until it is loaded; with ENG-056 a
/// failed preload counts as done and does not fail zone entry.
#[test]
fn eng_067_the_zone_entry_loading_screen_waits_at_phase_effects_for_the_effect_preload() {
    for outcome in [LoadState::Ready, LoadState::Failed] {
        let preload = HeldLoad::default();
        let mut driver = loading_driver();
        driver.front.wait_for_effect_preload(preload.clone(), 32);
        for _ in 0..40 {
            driver.frame();
        }
        let display = driver.front.state().loading.unwrap();
        assert_eq!(display.phase, LoadingPhase::Effects);
        assert!(driver.front.zone_assets_pending());
        assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 0);

        *preload.0.lock().unwrap() = Some(outcome);
        driver.until(|front| front.loading_phase() == Some(LoadingPhase::WorldData));
        driver.frame();
        assert!(!driver.front.zone_assets_pending());
        assert_eq!(
            driver.sent(ClientMessage::ZoneReady { zone: 14 }),
            1,
            "{outcome:?}"
        );
    }
}

/// The texture of the world-entry window in [`hud_driver`]'s fixture.
const HUD_TEXTURE: &str = "ui/fixture_hud_frame.dxt";

/// [`loading_driver`] with an `hp_bar` window, one of those world entry shows, whose layout draws [`HUD_TEXTURE`].
fn hud_driver() -> Driver {
    let mut driver = Driver::with_extra(
        "clip_end",
        "[answers.zone_ready]\ndelay = 8",
        "build",
        Duration::ZERO,
        |source| {
            let windows = String::from_utf8(
                cs_profile::ProfileSource::read(source, "profile/ui/windows.toml", 1 << 16).unwrap(),
            )
            .unwrap();
            source.insert(
                "profile/ui/windows.toml",
                format!("{windows}\n[hp_bar]\nlayout = \"ui/hud-fixture.cslayout\"\n"),
            );
            source.insert(
                "ui/hud-fixture.cslayout",
                format!(
                    "format = 1\ndesign_size = [1024, 768]\n[root]\nkind = 'window'\nrect = [10, 10, 110, 60]\n\
                     [[root.children]]\nkind = 'image'\nid = 'frame'\ntexture = '{HUD_TEXTURE}'\nuv = [0, 0, 1, 1]\n\
                     rect = [0, 0, 100, 50]\n"
                ),
            );
        },
    );
    driver.login();
    driver.action(ScreenAction::SelectStart);
    driver.until(|front| front.screen() == Screen::Loading);
    driver
}

#[cfg(feature = "gpu")]
/// The draw list's UI pass over black, its textures one white texel each when `ready` holds for them and pending
/// (TEX-014's mid-grey placeholder) otherwise, as RGBA pixels.
fn ui_pass(list: &UiDrawList, size: [u32; 2], ready: impl Fn(&str) -> bool) -> Vec<[u8; 4]> {
    use cs_render::{OffscreenTarget, RenderOptions, ui::UiRenderer, ui::UiTextureView, wgpu};

    let gpu = cs_render::GpuDevice::headless().unwrap();
    let options = RenderOptions::default();
    let extent = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("white"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: options
            .color_pipeline
            .color_texture_format(wgpu::TextureFormat::Rgba8Unorm),
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    gpu.queue().write_texture(
        texture.as_image_copy(),
        &[255; 4],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        extent,
    );
    let white = texture.create_view(&Default::default());
    let size = cs_platform::window::PixelSize {
        width: size[0],
        height: size[1],
    };
    let mut ui = UiRenderer::new(&gpu, options).unwrap();
    let prepared = ui
        .prepare_with_textures(size, list, |id| {
            if ready(id) {
                UiTextureView::View(white.clone())
            } else {
                UiTextureView::Pending
            }
        })
        .unwrap();
    let mut output = OffscreenTarget::with_device(&gpu, size, options).unwrap();
    output
        .render_with_ui(cs_render::Color::BLACK, |_| {}, &prepared)
        .unwrap();
    output.read_back().unwrap().rgba.as_chunks::<4>().0.to_vec()
}

/// ENG-067 (Q-2279): on the first loading screen after `EnterWorld` the front hands the host, once, the textures the
/// windows open when the world first shows draw; held `blocking`, they keep the screen at phase `effects` and the
/// world from showing until each is ready, so the first world frame draws no texture placeholder (128, 128, 128) in
/// its UI pass.
#[test]
fn eng_067_q2279_the_first_world_frame_draws_the_hud_with_its_textures_loaded() {
    let mut driver = hud_driver();
    let textures = driver.front.take_world_window_textures();
    assert!(textures.iter().any(|id| id == HUD_TEXTURE), "{textures:?}");
    assert!(
        driver.front.take_world_window_textures().is_empty(),
        "handed over once"
    );
    let held: Vec<_> = textures.iter().map(|_| HeldLoad::default()).collect();
    driver
        .front
        .wait_for_world_windows(held.iter().map(|load| (load.clone(), 1)));
    for _ in 0..40 {
        driver.frame();
    }
    assert_eq!(
        driver.front.screen(),
        Screen::Loading,
        "the world waits for its windows' textures"
    );
    assert_eq!(driver.front.state().loading.unwrap().phase, LoadingPhase::Effects);
    assert_eq!(driver.sent(ClientMessage::ZoneReady { zone: 14 }), 0);

    for load in &held {
        *load.0.lock().unwrap() = Some(LoadState::Ready);
    }
    driver.until(|front| front.screen() == Screen::World);
    let mut list = UiDrawList::default();
    driver.front.draw_ui(&mut list);
    assert!(
        list.quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some(HUD_TEXTURE)),
        "the HUD window draws"
    );
    // The UI pass itself, with the textures held as the host holds them.
    #[cfg(feature = "gpu")]
    {
        let size = driver.front.ui.windows.viewport();
        let pixels = ui_pass(&list, size, |id| textures.iter().any(|ready| ready == id));
        assert!(pixels.contains(&[255, 255, 255, 255]), "the HUD texture shows");
        assert!(
            !pixels
                .iter()
                .any(|pixel| pixel[..3].iter().all(|&channel| channel.abs_diff(128) <= 1)),
            "a texture placeholder shows"
        );
    }
}

#[test]
fn inp_026_world_close_logs_out_when_the_exit_menu_is_missing_or_shown() {
    for has_menu in [true, false] {
        let mut driver = Driver::from_source_with_exit_menu(
            fixture::source(false, false).unwrap(),
            "[answers.logout]\nresult = 'ok'",
            has_menu,
        );
        driver.world();
        assert!(
            !driver
                .front
                .state()
                .visible_windows
                .iter()
                .any(|name| name == "exit_menu")
        );
        driver.front.window_event(&WindowEvent::CloseRequested, false);
        if has_menu {
            driver.frame();
            assert!(
                driver
                    .front
                    .state()
                    .visible_windows
                    .iter()
                    .any(|name| name == "exit_menu")
            );
            assert_eq!(driver.sent(ClientMessage::Logout), 0);
            driver.front.window_event(&WindowEvent::CloseRequested, false);
        }
        assert_eq!(driver.front.state().exit_code, None);
        driver.frame();
        assert_eq!(driver.sent(ClientMessage::Logout), 1);
        driver.until(|front| front.state().exit_code == Some(0));
    }
}

#[test]
fn hud_118_exit_action_logs_out_without_an_exit_menu() {
    for has_menu in [true, false] {
        let mut driver = Driver::from_source_with_exit_menu(
            fixture::source(false, false).unwrap(),
            "[answers.logout]\nresult = 'ok'",
            has_menu,
        );
        driver.world();
        driver.action(ScreenAction::ExitMenuOpen);
        driver.frame();
        let shown = driver
            .front
            .state()
            .visible_windows
            .iter()
            .any(|name| name == "exit_menu");
        assert_eq!(shown, has_menu);
        assert_eq!(driver.sent(ClientMessage::Logout), usize::from(!has_menu));
    }
}

#[test]
fn inp_026_window_close_finishes_if_the_server_cancels_the_countdown() {
    let mut driver = Driver::new(
        "clip_end",
        "[answers.logout]\nresult = 'countdown'\nseconds = 5",
        "build",
    );
    driver.world();
    driver.front.window_event(&WindowEvent::CloseRequested, false);
    driver.front.window_event(&WindowEvent::CloseRequested, false);
    driver.frame();
    assert_eq!(driver.sent(ClientMessage::Logout), 1);
    driver.frame();
    assert_eq!(driver.front.state().exit_code, None);
    driver.inject(SessionRole::World, ServerMessage::LogoutCountdown { seconds: 0 });
    driver.frame();
    assert_eq!(driver.front.state().exit_code, Some(0));
}

#[test]
fn inp_026_close_outside_the_world_quits_without_logging_out() {
    let mut driver = Driver::new("clip_end", "", "build");
    assert_eq!(driver.front.screen(), Screen::Login);
    driver.front.window_event(&WindowEvent::CloseRequested, false);
    assert_eq!(driver.front.state().exit_code, Some(0));
    assert_eq!(driver.sent(ClientMessage::Logout), 0);
}

#[test]
fn t_gst_15_return_logout_countdown_and_server_closure() {
    let mut back = Driver::new(
        "clip_end",
        "[answers.return_to_character_select]\nseconds = 2",
        "build",
    );
    back.world();
    assert!(!back.front.front_music_playing());
    back.action(ScreenAction::ExitMenuOpen);
    back.action(ScreenAction::ExitMenuReturnToCharacterSelect);
    assert_eq!(back.sent(ClientMessage::ReturnToCharacterSelect), 1);
    assert_eq!(back.front.screen(), Screen::World);
    back.frame();
    assert_eq!(back.front.screen(), Screen::CharacterSelect);
    assert!(!back.front.state().ui_input_enabled);
    assert!(back.front.front_music_playing());
    assert_eq!(back.front.state().boxes[0].text, "Leaving in 2");
    back.until(|front| {
        front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.text == "Leaving in 1")
    });
    back.until(|front| front.state().ui_input_enabled);
    assert!(back.front.state().boxes.is_empty());
    assert!(back.front.state().slots[0].is_some());
    assert!(back.front.select_camera().unwrap().playing());
    assert_eq!(back.front.state().camera_time, 0.0);

    for (answer, countdown) in [
        ("result = 'ok'", false),
        ("result = 'countdown'\nseconds = 2", true),
    ] {
        let mut logout = Driver::new("clip_end", &format!("[answers.logout]\n{answer}"), "build");
        logout.world();
        logout.action(ScreenAction::ExitMenuOpen);
        logout.action(ScreenAction::ExitMenuLogout);
        assert_eq!(logout.sent(ClientMessage::Logout), 1);
        if countdown {
            logout.frame();
            assert_eq!(logout.front.state().boxes[0].text, "Leaving in 2");
            logout.until(|front| {
                front
                    .state()
                    .boxes
                    .iter()
                    .any(|posted| posted.text == "Leaving in 1")
            });
        }
        logout.until(|front| front.state().exit_code == Some(0));
        assert!(logout.front.state().boxes.is_empty());
        assert!(
            logout
                .front
                .take_commands()
                .ends_with(&[FrontCommand::SaveSettings, FrontCommand::Exit(0)])
        );
    }

    let mut cancel = Driver::new(
        "clip_end",
        "[answers.logout]\nresult = 'countdown'\nseconds = 5",
        "build",
    );
    cancel.world();
    cancel.action(ScreenAction::ExitMenuOpen);
    cancel.action(ScreenAction::ExitMenuLogout);
    cancel.frame();
    cancel.inject(SessionRole::World, ServerMessage::LogoutCountdown { seconds: 0 });
    cancel.frame();
    assert!(cancel.front.state().boxes.is_empty());
    // T-HUD-09: a cancelled server countdown produces a red chat line.
    let cancelled = cancel
        .front
        .content
        .strings
        .resolve("en", "hud.combat.logout_cancelled");
    assert!(
        cancel
            .front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| { line.colour == 0xffff0000 && line.text == cancelled.text })
    );
    cancel.action(ScreenAction::ExitMenuOpen);
    cancel.action(ScreenAction::ExitMenuLogout);
    assert_eq!(cancel.sent(ClientMessage::Logout), 2);
}

#[test]
fn t_gst_15_disconnect_reasons_and_system_messages() {
    for (reason, expected) in [
        (DisconnectReason::Shutdown, "disconnect.shutdown"),
        (DisconnectReason::Kicked, "disconnect.kicked"),
        (DisconnectReason::Banned, "disconnect.banned"),
        (DisconnectReason::DuplicateLogin, "disconnect.duplicate_login"),
        (DisconnectReason::ProtocolError, "disconnect.protocol_error"),
        (DisconnectReason::Timeout, "disconnect.timeout"),
        (DisconnectReason::Version, "disconnect.version"),
        (DisconnectReason::Maintenance, "disconnect.maintenance"),
        (DisconnectReason::Other, "disconnect.other"),
    ] {
        for in_world in [false, true] {
            let mut driver = Driver::new("clip_end", "", "build");
            let role = if in_world {
                driver.world();
                SessionRole::World
            } else {
                SessionRole::Login
            };
            driver.inject(
                role,
                ServerMessage::Disconnect {
                    reason,
                    detail: Some("front.detail".parse().unwrap()),
                },
            );
            driver.frame();
            let posted = driver.front.state().boxes.pop().unwrap();
            assert_eq!(posted.role, expected);
            assert_eq!(posted.style, cs_profile::engine::front::MessageStyle::Ok);
            driver.action(ScreenAction::BoxAnswer {
                role: posted.role,
                answer: BoxAnswer::Ok,
                text: None,
            });
            assert_eq!(driver.front.state().exit_code, in_world.then_some(0));
        }
    }

    for (answer, role) in [
        ("disconnect = 'banned'", "select.blocked"),
        ("drop = true", "connection.lost"),
    ] {
        let mut driver = Driver::new("clip_end", &format!("[answers.select]\n{answer}"), "build");
        driver.login();
        driver.action(ScreenAction::SelectStart);
        driver.until(|front| !front.state().boxes.is_empty());
        assert_eq!(driver.front.state().boxes[0].role, role);
        assert!(driver.front.state().ui_input_enabled);
    }

    let mut messages = Driver::new("clip_end", "", "build");
    let message = |style| ServerMessage::SystemMessage {
        text: "front.test_message".parse().unwrap(),
        args: vec!["Fixture".into()],
        style,
    };
    for style in [
        SystemMessageStyle::Chat,
        SystemMessageStyle::Banner,
        SystemMessageStyle::Box,
    ] {
        messages.inject(SessionRole::Login, message(style));
    }
    messages.frame();
    assert!(messages.front.take_world_messages().is_empty());
    assert_eq!(
        messages.front.state().boxes[0].text,
        "Message for Fixture, again Fixture"
    );
    messages.action(ScreenAction::BoxAnswer {
        role: "system.message".into(),
        answer: BoxAnswer::Ok,
        text: None,
    });
    messages.world();
    for style in [SystemMessageStyle::Chat, SystemMessageStyle::Banner] {
        messages.inject(SessionRole::World, message(style));
    }
    messages.frame();
    assert_eq!(
        messages.front.take_world_messages(),
        vec![
            (
                SystemMessageStyle::Chat,
                "Message for Fixture, again Fixture".into()
            ),
            (
                SystemMessageStyle::Banner,
                "Message for Fixture, again Fixture".into()
            ),
        ]
    );
    assert!(messages.front.state().boxes.is_empty());
}

// GM-011, STR-012, Q-1721: a `SystemMessage`'s values take the names its key declares, not the text's order.
#[test]
fn gm_011_q1721_system_message_values_take_declared_names() {
    let mut driver = Driver::new("clip_end", "", "build");
    driver.inject(
        SessionRole::Login,
        ServerMessage::SystemMessage {
            text: "report.new".parse().unwrap(),
            args: vec!["A".into(), "B".into()],
            style: SystemMessageStyle::Box,
        },
    );
    driver.frame();
    assert_eq!(driver.front.state().boxes[0].text, "B reported A.");
}

#[test]
fn gst_170_world_list_transport_loss_is_silent_and_reconnects() {
    let mut driver = Driver::new("clip_end", "", "build");
    driver.action(ScreenAction::LoginSubmit {
        account: Credential(fixture::ACCOUNT.into()),
        password: Credential(fixture::PASSWORD.into()),
    });
    driver.until(|front| !front.worlds().is_empty());
    driver
        .traffic
        .borrow_mut()
        .incoming
        .push_back(SessionEvent::Closed(SessionRole::Login));
    driver.frame();
    assert_eq!(driver.front.screen(), Screen::Login);
    assert!(driver.front.state().boxes.is_empty());
    assert_eq!(driver.front.worlds()[0].id, 1);
    driver.action(ScreenAction::WorldListConnect { world: 1 });
    driver.until(|front| front.screen() == Screen::CharacterSelect);
    assert_eq!(
        driver.sent(ClientMessage::Login {
            account: Credential(fixture::ACCOUNT.into()),
            password: Credential(fixture::PASSWORD.into()),
        }),
        2
    );
    assert_eq!(driver.sent(ClientMessage::ServerListRequest), 1);
}

#[test]
fn t_gst_18_exit_menu_inputs_buttons_remapping_and_missing_control() {
    let mut driver = Driver::new(
        "clip_end",
        "[answers.return_to_character_select]\ndelay = 1",
        "build",
    );
    for input in ["exit", "window:exit_menu"] {
        let action = toml::from_str(&format!("action = '{input}'")).unwrap();
        assert!(!driver.front.dispatch(action));
    }
    driver.world();
    driver.action(toml::from_str("action = 'exit'").unwrap());
    assert_eq!(driver.front.state().visible_windows, ["exit_menu"]);
    driver.key(KeyCode::Escape, Some(NamedKey::Escape));
    assert!(driver.front.state().visible_windows.is_empty());

    driver.front.window_event(&WindowEvent::CloseRequested, false);
    assert_eq!(driver.front.state().visible_windows, ["exit_menu"]);
    driver.click(30.0, 130.0);
    assert!(driver.front.state().visible_windows.is_empty());
    driver.key(KeyCode::KeyX, None);
    assert_eq!(driver.front.state().visible_windows, ["exit_menu"]);
    driver.click(30.0, 95.0);
    assert_eq!(driver.front.state().visible_windows, ["preferences"]);
    assert!(
        driver
            .front
            .take_commands()
            .contains(&FrontCommand::OpenExitMenuOptions)
    );
    assert!(driver.front.state().exit_code.is_none());

    driver.front.close_window("preferences");
    driver.action(ScreenAction::ExitMenuOpen);
    let id = driver.front.ui.windows.named_window("exit_menu").unwrap();
    let tree = &mut driver.front.ui.windows.window_mut(id).unwrap().tree;
    let control = tree.find(["btn_exit"]).unwrap();
    tree.node_mut(control).unwrap().control_id = "missing".into();
    driver.click(30.0, 60.0);
    assert_eq!(driver.sent(ClientMessage::Logout), 0);
    assert_eq!(driver.front.state().visible_windows, ["exit_menu"]);

    driver.click(30.0, 25.0);
    assert_eq!(driver.sent(ClientMessage::ReturnToCharacterSelect), 1);
    assert!(driver.front.state().visible_windows.is_empty());
    driver.until(|front| {
        front.screen() == Screen::CharacterSelect
            && front.state().ui_input_enabled
            && !front.select_camera().unwrap().playing()
    });
    driver.action(ScreenAction::SelectStart);
    driver.until(|front| front.screen() == Screen::World);
    driver.action(ScreenAction::ExitMenuOpen);
    driver.click(30.0, 60.0);
    assert_eq!(driver.sent(ClientMessage::Logout), 1);
    driver.until(|front| front.state().exit_code == Some(0));
}
