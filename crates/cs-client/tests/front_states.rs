//! In-process front-end screen tests on the stub session port (docs/testing.md section 6).

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::time::Duration;

use cs_client::front::{
    FrontCommand, FrontOptions, FrontRuntime, LoadingOverride, Screen, ScreenAction, StartupChecks,
    roles::{ContentError, FrontContent, LoadingDisplay},
    stub::StubConfig,
};
use cs_engine::{
    clock::{FrameClock, FrameTime},
    frame::{FrameHost, FrameLoop, FrameStep},
    loading::LoadingPhase,
};
use cs_ui::BoxAnswer;

#[path = "front_runtime/support.rs"]
mod support;
use support::*;

#[test]
fn t_gst_01_stub_screen_transitions_reset_ui_at_next_f1() {
    let source = fixture(&[
        ("profile/front/front.toml", "nation_select = 'always'"),
        // HUD-118: without an exit_menu window, the exit action logs out instead of opening a menu.
        ("profile/ui/windows.toml", "[exit_menu]\n"),
        (
            "profile/front/splash.toml",
            "groups = [{ id = 'logo', fade_in = 1, hold = 1, fade_out = 1 }]",
        ),
    ]);
    let mut front = stub_runtime(&source);
    let mut frames = frames(true);
    assert_eq!(front.screen(), Screen::Startup);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::Startup);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::Splash);
    front.post_box("connection.lost", &[]);
    front.set_ui_input_enabled(false);
    front.request_screen(Screen::Login);
    assert_eq!(front.state().boxes.len(), 1);
    assert_eq!(front.screen(), Screen::Splash);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::Login);
    assert!(front.state().boxes.is_empty());
    assert!(front.state().ui_input_enabled);
    assert_eq!(front.state().visible_windows, ["login"]);
    assert_eq!(front.ui.windows.focused(), front.ui.windows.named_window("login"));

    login(&mut front, &mut frames, Screen::NationSelect);
    front.queue_action(ScreenAction::NationChoose { nation: 1 });
    frames.run(&mut front);
    assert_eq!(front.state().boxes[0].role, "nation.confirm");
    front.queue_action(ScreenAction::BoxAnswer {
        role: "nation.confirm".into(),
        answer: BoxAnswer::Yes,
        text: None,
    });
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::NationSelect);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::CharacterSelect);
    assert!(front.state().boxes.is_empty());
    assert_eq!(front.state().cursor_nation, 1);
    create(&mut front, &mut frames);

    front.queue_action(ScreenAction::SelectStart);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::CharacterSelect);
    assert!(!front.state().ui_input_enabled);
    walk_to(&mut front, &mut frames, Screen::Loading);
    let mut visited = Vec::new();
    while front.screen() == Screen::Loading {
        let phase = front.state().loading.unwrap().phase;
        if visited.last() != Some(&phase) {
            visited.push(phase);
        }
        assert!(visited.len() <= LoadingPhase::ALL.len());
        assert!(front.front_time().number < 100);
        frames.run(&mut front);
    }
    assert_eq!(visited, LoadingPhase::ALL);
    assert_eq!(front.screen(), Screen::World);
    assert!(front.state().visible_windows.is_empty());
    assert!(front.state().ui_input_enabled);
    front.queue_action(ScreenAction::ExitMenuOpen);
    front.queue_action(ScreenAction::ExitMenuReturnToCharacterSelect);
    walk_to(&mut front, &mut frames, Screen::CharacterSelect);
    front.queue_action(ScreenAction::SelectBack);
    walk_to(&mut front, &mut frames, Screen::Login);
    assert!(
        front
            .state()
            .boxes
            .iter()
            .all(|posted| posted.role == "login.connecting")
    );
    front.quit();
    assert_eq!(
        front.take_commands(),
        [
            FrontCommand::SaveWorldGroup(0),
            FrontCommand::SaveSettings,
            FrontCommand::Exit(0)
        ]
    );
}

#[test]
fn t_gst_02_inert_layout_and_default_profile_run_to_world() {
    let source = fixture(&[(
        "profile/ui/screens.toml",
        "[login]\naccount = 'missing/account'\nregister = ''\n",
    )]);
    let mut front = stub_runtime(&source);
    let mut frames = frames(true);
    walk_to(&mut front, &mut frames, Screen::Login);
    let login_window = front.ui.windows.named_window("login").unwrap();
    assert!(
        front
            .ui
            .windows
            .window(login_window)
            .unwrap()
            .tree
            .root()
            .is_none()
    );
    for role in ["account", "register", "quit"] {
        assert_eq!(front.control(login_window, role), None);
    }
    assert!(!front.post_box("unknown.role", &[]));
    assert!(front.post_box("login.options", &[]));
    assert_eq!(front.state().boxes[0].text_id, "front.login.options");
    assert!(!front.dispatch(ScreenAction::BoxAnswer {
        role: "login.options".into(),
        answer: BoxAnswer::Ok,
        text: None
    }));
    assert!(front.dispatch(ScreenAction::BoxAnswer {
        role: "login.options".into(),
        answer: BoxAnswer::Yes,
        text: None
    }));
    assert_eq!(front.take_commands(), [FrontCommand::OpenOptions]);
    login(&mut front, &mut frames, Screen::CharacterSelect);
    create(&mut front, &mut frames);
    front.queue_action(ScreenAction::SelectStart);
    walk_to(&mut front, &mut frames, Screen::World);
}

#[test]
fn t_gst_03_startup_checks_in_order_and_quit_with_zero() {
    let source = fixture(&[]).with("tables/nations.cstbl", "not a compiled table");
    let broken = profile(&source).unwrap_err();
    assert!(broken.to_string().contains("nations"));
    for (matches, token, role) in [
        (false, false, "startup.outdated"),
        (true, false, "startup.use_launcher"),
        (true, true, "startup.invalid_data"),
    ] {
        let mut front = FrontRuntime::new(
            FrontOptions {
                startup: StartupChecks {
                    developer: false,
                    manifests_match: matches,
                    launch_token_valid: token,
                },
                ..FrontOptions::default()
            },
            defaults(),
            Err(ContentError::Data(profile(&source).unwrap_err().into())),
            Box::new(StubConfig::default().into_port(3, "").unwrap()),
        )
        .unwrap();
        let mut frames = frames(true);
        frames.run(&mut front);
        let state = front.state();
        assert_eq!(state.screen, Screen::Startup);
        assert!(state.visible_windows.is_empty());
        assert_eq!(state.boxes[0].role, role);
        front.queue_action(ScreenAction::BoxAnswer {
            role: role.into(),
            answer: BoxAnswer::Ok,
            text: None,
        });
        frames.run(&mut front);
        assert_eq!(front.state().exit_code, Some(0));
        assert_eq!(
            front.take_commands(),
            [FrontCommand::SaveSettings, FrontCommand::Exit(0)]
        );
    }

    let source = fixture(&[("strings/en/front.toml", "broken = [")]);
    let content = FrontContent::load(profile(&source).unwrap(), &source);
    let diagnostic = match &content {
        Err(ContentError::Strings(error)) => error.to_string(),
        _ => panic!("expected a string source failure"),
    };
    let mut front = FrontRuntime::new(
        FrontOptions {
            startup: StartupChecks {
                developer: false,
                manifests_match: true,
                launch_token_valid: true,
            },
            ..FrontOptions::default()
        },
        defaults(),
        content,
        Box::new(StubConfig::default().into_port(3, "").unwrap()),
    )
    .unwrap();
    frames(true).run(&mut front);
    assert_eq!(front.backdrop(), 0xff00_0000);
    let state = front.state();
    assert_eq!(
        state.boxes[0].text,
        format!("front.startup.invalid_data\n{diagnostic}")
    );
    assert_eq!(
        state.boxes[0].behaviour,
        cs_profile::engine::front::MessageBehaviour::Quit
    );
}

#[test]
fn gst_021_startup_chooses_splash_only_when_configured() {
    for splash in [false, true] {
        let mut source = fixture(&[]);
        if splash {
            source.insert(
                "profile/front/splash.toml",
                "groups = [{ id = 'logo', fade_in = 1, hold = 1, fade_out = 1 }]",
            );
        }
        let mut front = stub_runtime(&source);
        let mut frames = frames(true);
        frames.run(&mut front);
        assert_eq!(front.screen(), Screen::Startup);
        frames.run(&mut front);
        assert_eq!(
            front.screen(),
            if splash { Screen::Splash } else { Screen::Login }
        );
    }
}

#[test]
fn t_eng_01_front_frame_steps_and_headless_audio() {
    struct Trace {
        front: FrontRuntime,
        steps: Vec<(FrameStep, Screen, FrameTime)>,
        paced: usize,
    }
    impl FrameHost for Trace {
        fn step(&mut self, step: FrameStep, time: FrameTime) {
            self.front.step(step, time);
            self.steps.push((step, self.front.screen(), time));
        }
        fn pace(&mut self, _time: FrameTime) {
            self.paced += 1;
        }
    }
    use FrameStep::{Audio, Begin, Completions, End, Network, Platform, Render, Send, Ui};
    let mut trace = Trace {
        front: stub_runtime(&fixture(&[(
            "profile/front/splash.toml",
            "groups = [{ id = 'logo', fade_in = 1, hold = 1, fade_out = 1 }]",
        )])),
        steps: Vec::new(),
        paced: 0,
    };
    let mut frames = frames(false);
    for active in [
        Screen::Startup,
        Screen::Splash,
        Screen::Login,
        Screen::NationSelect,
        Screen::CharacterSelect,
        Screen::Loading,
        Screen::World,
    ] {
        trace.front.request_screen(active);
        trace.steps.clear();
        let frame = frames.run(&mut trace);
        assert_eq!(
            trace.steps.iter().map(|(step, _, _)| *step).collect::<Vec<_>>(),
            [
                Begin,
                Platform,
                Completions,
                Network,
                Ui,
                FrameStep::Screen,
                Audio,
                Send,
                Render,
                End
            ]
        );
        assert!(
            trace
                .steps
                .iter()
                .all(|(_, screen, time)| *screen == active && *time == frame)
        );
    }
    assert_eq!(trace.paced, 0);
    let mut headless = FrameLoop::new(
        FrameClock::new(Duration::from_secs(1), Some("0.05".parse().unwrap())),
        true,
    );
    let samples = trace.front.audio_sample_frame();
    trace.steps.clear();
    headless.run(&mut trace);
    assert_eq!(
        trace.steps.iter().map(|(step, _, _)| *step).collect::<Vec<_>>(),
        [
            Begin,
            Completions,
            Network,
            Ui,
            FrameStep::Screen,
            Audio,
            Send,
            End
        ]
    );
    assert_eq!(trace.front.audio_sample_frame() - samples, 2_400);
}

#[test]
fn gst_150_153_loading_winner_bar_count_and_sparse_phases() {
    let mut source = fixture(&[
        ("profile/ui/windows.toml", "[loading_win]\nplace='centre'\n"),
        (
            "profile/front/loading.toml",
            r#"
[[variants]]
window = "loading_win"
winner = 1
[[phases]]
phase = "start"
text = "front.phase"
bar = [10, 90]
[[phases]]
phase = "world_data"
text = "front.data"
bar = "count"
"#,
        ),
    ]);
    let table = cs_formats::strings::parse_source(
        "en",
        "front",
        br#"
"front.phase" = "Start {percent}"
"front.data" = "Page {page}, count {count}"
"#,
    )
    .unwrap();
    source.insert(
        "strings/en/front.csstr",
        cs_formats::strings::write(&table).unwrap(),
    );
    let mut front = stub_runtime(&source);
    let mut frames = frames(true);
    walk_to(&mut front, &mut frames, Screen::Login);
    login(&mut front, &mut frames, Screen::CharacterSelect);
    create(&mut front, &mut frames);
    front.queue_action(ScreenAction::SelectStart);
    front.set_loading_override(Some(LoadingOverride::Progress {
        phase: LoadingPhase::Start,
        percent: 50,
    }));
    walk_to(&mut front, &mut frames, Screen::Loading);
    assert_eq!(front.state().visible_windows, ["loading_win"]);
    let LoadingDisplay { text, bar, .. } = front.state().loading.unwrap();
    assert_eq!(text, "Start 50");
    assert_eq!(bar, 50.0);
    front.set_loading_override(Some(LoadingOverride::Progress {
        phase: LoadingPhase::Objects,
        percent: 57,
    }));
    frames.run(&mut front);
    assert_eq!(front.state().loading.unwrap().text, "Start 50");
    front.set_loading_override(Some(LoadingOverride::WorldData { page: 2, count: 21 }));
    frames.run(&mut front);
    assert_eq!(front.state().loading.unwrap().text, "Page 2, count 21");
    assert_eq!(front.state().loading.unwrap().bar, 21.0);
}

#[test]
fn q1536_loading_window_stays_black_while_textures_are_pending() {
    use cs_formats::texture::{
        self, ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
        WriteTexture,
    };

    let mut source = fixture(&[
        (
            "profile/ui/windows.toml",
            "[loading]\nlayout='ui/loading.cslayout'",
        ),
        (
            "ui/loading.cslayout",
            r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
rect = [0, 0, 1024, 768]
[[root.children]]
kind = "image"
id = "background"
rect = [0, 0, 1024, 768]
texture = "ui/loading-base.ktx2"
"#,
        ),
        (
            "profile/front/loading.toml",
            r#"
[[variants]]
window = "loading"
pictures = { background = "ui/loading-picture.ktx2" }
[[variants]]
window = "loading"
winner = 0
pictures = { background = "ui/loading-other.ktx2" }
"#,
        ),
    ]);
    let texture = texture::write(&WriteTexture {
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
        levels: &[&[72, 110, 150, 255]],
        global_data: &[],
    })
    .unwrap();
    for file in [
        "ui/loading-base.ktx2",
        "ui/loading-other.ktx2",
        "ui/loading-picture.ktx2",
    ] {
        source.insert(file, texture.clone());
    }
    let mut front = stub_runtime(&source);
    let mut frames = frames(true);
    walk_to(&mut front, &mut frames, Screen::Login);
    login(&mut front, &mut frames, Screen::CharacterSelect);
    create(&mut front, &mut frames);
    front.queue_action(ScreenAction::SelectStart);
    walk_to(&mut front, &mut frames, Screen::Loading);
    let mut draw = cs_ui::draw::UiDrawList::default();
    front.draw_ui(&mut draw);
    assert_eq!(front.backdrop(), 0xff00_0000);
    assert!(draw.quads.is_empty(), "{:?}", draw.quads);
    assert_eq!(
        front
            .content
            .loading_texture_requests()
            .into_iter()
            .collect::<Vec<_>>(),
        [
            "ui/loading-base.ktx2",
            "ui/loading-other.ktx2",
            "ui/loading-picture.ktx2"
        ]
    );

    front.draw_ui_with_loading_textures(&mut draw, |asset| asset == "ui/loading-base.ktx2");
    assert!(draw.quads.is_empty());
    front.draw_ui_with_loading_textures(&mut draw, |asset| asset != "ui/loading-other.ktx2");
    assert_eq!(draw.quads.len(), 1);
    assert_eq!(draw.quads[0].texture.asset_id(), Some("ui/loading-picture.ktx2"));
}

#[test]
fn gst_196_named_actions_deserialize_with_arguments() {
    assert_eq!(
        toml::from_str::<ScreenAction>("action = 'world_list.connect'\nargs = { world = 12 }").unwrap(),
        ScreenAction::WorldListConnect { world: 12 }
    );
    assert_eq!(
        toml::from_str::<ScreenAction>(
            "action = 'box.answer'\nargs = { role = 'login.options', answer = 'yes' }"
        )
        .unwrap(),
        ScreenAction::BoxAnswer {
            role: "login.options".into(),
            answer: BoxAnswer::Yes,
            text: None
        }
    );
    assert!(toml::from_str::<ScreenAction>("action = 'unknown'").is_err());
}
