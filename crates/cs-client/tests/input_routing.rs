#![allow(clippy::unwrap_used)]

use std::{fs, time::Duration};

use cs_client::{
    front::{FrontCommand, FrontOptions, FrontRuntime, Screen, roles::FrontContent, stub::StubConfig},
    input::{keys::KeyStates, routing::CursorConfinement},
    settings::store::SettingsStore,
};
use cs_engine::{clock::FrameClock, frame::FrameLoop};
use cs_formats::layout;
use cs_platform::{
    input::{
        ButtonState::{self, Pressed, Released},
        CursorPosition, InputEvent,
        KeyCode::{self, *},
        KeyEvent, LogicalKey, MouseButton, NamedKey, PhysicalKey, WheelSource, WheelSteps,
    },
    window::{CursorGrab, WindowEvent},
};
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile,
    engine::{controls::parse_bindings, engine_tables, profile_schema},
};
use cs_ui::{
    KeyRoute, UiFrame,
    input::{KeyboardEvent, UiInput},
    message_box::{BoxControls, BoxRequest, BoxStyle},
};
use toml::{Table, Value};

const PANEL: &str = r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
id = "panel"
rect = [10, 10, 150, 100]
[[root.children]]
kind = "entry"
id = "edit"
rect = [10, 35, 120, 80]
font = { role = "ui", size = 10 }
"#;

fn profile(files: &[(&str, &str)]) -> Profile {
    let mut source = MemorySource::new().with(
        MANIFEST_ID,
        "name = 'input-test'\nversion = '1.0.0'\nprofile_api = '3.0'",
    );
    for &(path, body) in files {
        source.insert(path, body);
    }
    Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
}

fn runtime(profile: &Profile, screen: Screen) -> (FrontRuntime, FrameLoop) {
    let stub = StubConfig::default().into_port(3, "").unwrap();
    let mut front = FrontRuntime::new(
        FrontOptions::default(),
        profile.clone(),
        Ok(FrontContent::empty(profile.clone()).unwrap()),
        Box::new(stub),
    )
    .unwrap();
    let mut frames = FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some("0.016666667".parse().unwrap())),
        true,
    );
    front.request_screen(screen);
    frames.run(&mut front);
    (front, frames)
}

fn event(key: KeyCode, state: ButtonState) -> KeyEvent {
    KeyEvent {
        physical: PhysicalKey::Code(key),
        logical: match key {
            Escape => LogicalKey::Named(NamedKey::Escape),
            Enter => LogicalKey::Named(NamedKey::Enter),
            F9 => LogicalKey::Named(NamedKey::F9),
            Home => LogicalKey::Named(NamedKey::Home),
            _ => LogicalKey::Character("unrelated".into()),
        },
        location: Default::default(),
        state,
        repeat: false,
        synthetic: false,
    }
}

fn keys(front: &mut FrontRuntime, frames: &mut FrameLoop, events: &[(KeyCode, ButtonState)]) {
    for &(key, state) in events {
        front.queue_input(InputEvent::Key(event(key, state)));
    }
    frames.run(front);
}

fn click_window(front: &mut FrontRuntime, frames: &mut FrameLoop, id: cs_ui::windows::WindowId) {
    front.ui.windows.set_capturing(id, true);
    for state in [Pressed, Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position: CursorPosition { x: 0.0, y: 0.0 },
            synthetic: false,
        });
        frames.run(front);
    }
    front.ui.windows.set_capturing(id, false);
}

fn actions(front: &FrontRuntime, expected: &[&str]) {
    assert_eq!(front.input.frame.actions, expected);
}

fn post_box(front: &mut FrontRuntime) {
    front.ui.messages.post(
        &front.ui.windows,
        0,
        BoxRequest {
            role: "fixture".into(),
            title: None,
            text: "Input test".into(),
            style: BoxStyle::Ok,
            prompt: false,
            ignore_keys: false,
        },
        BoxControls::default(),
    );
}

#[test]
fn t_inp_02_physical_press_held_repeat_and_most_modifiers() {
    let (mut front, mut frames) = runtime(&profile(&[]), Screen::World);
    keys(&mut front, &mut frames, &[(KeyW, Pressed), (ArrowUp, Pressed)]);
    actions(&front, &["move_forward"]);
    assert!(front.input.keys.code(KeyW).pressed);
    keys(&mut front, &mut frames, &[(KeyC, Pressed)]);
    assert!(front.input.frame.actions.iter().any(|action| action == "sit"));

    let mut repeat = event(KeyC, Pressed);
    repeat.repeat = true;
    front.queue_input(InputEvent::Key(repeat));
    frames.run(&mut front);
    actions(&front, &["move_forward"]);
    assert!(front.input.keys.code(KeyC).down);
    assert!(!front.input.keys.code(KeyC).pressed);

    keys(
        &mut front,
        &mut frames,
        &[(KeyW, Released), (ArrowUp, Released), (KeyC, Released)],
    );
    assert!(front.input.keys.code(KeyW).released);
    keys(&mut front, &mut frames, &[(ShiftLeft, Pressed), (KeyC, Pressed)]);
    actions(&front, &["hide_all"]);
    assert!(front.input.hud_hidden());

    keys(
        &mut front,
        &mut frames,
        &[(ShiftLeft, Released), (KeyC, Released), (ShiftRight, Pressed)],
    );
    keys(&mut front, &mut frames, &[(KeyC, Pressed)]);
    actions(&front, &["sit"]);
    keys(&mut front, &mut frames, &[(AltRight, Pressed), (F1, Pressed)]);
    actions(&front, &[]);
    keys(&mut front, &mut frames, &[(AltRight, Released), (F1, Released)]);
    keys(&mut front, &mut frames, &[(F1, Pressed)]);
    actions(&front, &["hotkey_page:1"]);
}

#[test]
fn t_inp_02_focus_latch_and_gates() {
    let profile = profile(&[("profile/ui/windows.toml", "[panel]\nlayout = 'ui/panel.cslayout'")]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.ui.windows.insert_layout(
        "ui/panel.cslayout".into(),
        layout::read(PANEL.as_bytes()).unwrap(),
    );
    let panel = front.open_window("panel", false, false).unwrap();
    let tree = &mut front.ui.windows.window_mut(panel).unwrap().tree;
    tree.focus_entry(tree.find(["edit"]));
    keys(
        &mut front,
        &mut frames,
        &[(KeyW, Pressed), (Home, Pressed), (F9, Pressed)],
    );
    actions(&front, &["next_view"]);
    front.ui.windows.window_mut(panel).unwrap().tree.focus_entry(None);
    post_box(&mut front);
    keys(&mut front, &mut frames, &[(Enter, Pressed)]);
    assert!(front.input.keys.ui_took_key());
    actions(&front, &["pitch_down"]);
    keys(&mut front, &mut frames, &[(Enter, Released)]);
    assert!(!front.input.keys.ui_took_key());
    actions(&front, &["move_forward", "pitch_down"]);
}

#[test]
fn t_inp_02_latch_waits_for_a_release_the_window_declines() {
    let mut keys = KeyStates::default();
    let mut sample = |key, state, route| {
        keys.sample(&UiFrame {
            input: UiInput {
                keyboard: vec![KeyboardEvent::Key(event(key, state))],
                ..UiInput::default()
            },
            key_routes: vec![route],
            ..UiFrame::default()
        });
        keys.ui_took_key()
    };
    assert!(sample(KeyC, Pressed, KeyRoute::Ui));
    assert!(sample(KeyC, Released, KeyRoute::Ui));
    assert!(sample(KeyW, Pressed, KeyRoute::Unhandled));
    assert!(!sample(KeyW, Released, KeyRoute::Unhandled));
    assert!(!sample(Escape, Pressed, KeyRoute::Host));
}

#[test]
fn t_inp_02_escape_and_close_follow_the_ui_order() {
    let profile = profile(&[("profile/ui/windows.toml", "[exit_menu]")]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.open_window("panel", false, false).unwrap();
    keys(&mut front, &mut frames, &[(ShiftLeft, Pressed), (KeyC, Pressed)]);
    assert!(front.input.hud_hidden());
    front.window_event(&WindowEvent::CloseRequested, false);
    assert_eq!(front.state().visible_windows, ["exit_menu"]);
    assert!(front.state().exit_code.is_none());

    front.input.world.ground_aiming = true;
    post_box(&mut front);
    keys(&mut front, &mut frames, &[(Escape, Pressed)]);
    assert!(front.ui.messages.focused().is_none());
    assert!(front.input.keys.ui_took_key());
    assert!(front.input.world.ground_aiming);
    assert!(front.input.hud_hidden());

    for (aiming, hidden, window) in [(false, true, "exit_menu"), (false, false, "panel")] {
        keys(&mut front, &mut frames, &[(Escape, Released)]);
        keys(&mut front, &mut frames, &[(Escape, Pressed)]);
        assert_eq!(front.input.world.ground_aiming, aiming);
        assert_eq!(front.input.hud_hidden(), hidden);
        assert!(front.state().visible_windows.iter().any(|name| name == window));
        assert!(!front.input.keys.ui_took_key());
    }

    let exit_menu = front.ui.windows.named_window("exit_menu").unwrap();
    front.ui.windows.focus(exit_menu);
    keys(&mut front, &mut frames, &[(Escape, Released)]);
    keys(&mut front, &mut frames, &[(Escape, Pressed)]);
    assert_eq!(front.state().visible_windows, ["panel"]);
    assert!(front.input.keys.ui_took_key());
}

#[test]
fn t_inp_025_passes_escape_reopens_the_frontmost_eligible_window() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[behind]\n[panel]\n[overlay]\nstyles = ['always_on_top', 'never_focus']\n[bar]\nstyles = ['passes_escape', 'keep_on_hide_all']",
    )]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.open_window("behind", false, false).unwrap();
    front.open_window("panel", false, false).unwrap();
    front.open_window("overlay", false, false).unwrap();
    let bar = front.open_window("bar", false, false).unwrap();
    click_window(&mut front, &mut frames, bar);
    assert_eq!(front.ui.windows.focused(), Some(bar));

    keys(&mut front, &mut frames, &[(Escape, Pressed)]);

    assert_eq!(front.state().visible_windows, ["overlay", "behind", "bar"]);
    assert_eq!(
        front.ui.windows.focused(),
        front.ui.windows.named_window("behind")
    );
}

#[test]
fn inp_025_two_passing_windows_only_transfer_focus_once() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[first]\nstyles = ['passes_escape']\n[second]\nstyles = ['passes_escape', 'keep_on_hide_all']",
    )]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    let first = front.open_window("first", false, false).unwrap();
    let second = front.open_window("second", false, false).unwrap();
    click_window(&mut front, &mut frames, second);
    assert_eq!(front.ui.windows.focused(), Some(second));

    keys(&mut front, &mut frames, &[(Escape, Pressed)]);

    assert_eq!(front.state().visible_windows, ["first", "second"]);
    assert_eq!(front.ui.windows.focused(), Some(first));
}

#[test]
fn inp_025_escape_still_closes_an_ordinary_focused_window() {
    let (mut front, mut frames) = runtime(&profile(&[]), Screen::World);
    let panel = front.open_window("panel", false, false).unwrap();
    assert_eq!(front.ui.windows.focused(), Some(panel));

    keys(&mut front, &mut frames, &[(Escape, Pressed)]);

    assert!(front.state().visible_windows.is_empty());
    assert_eq!(front.ui.windows.focused(), None);
}

#[test]
fn inp_025_passed_escape_runs_the_receiving_windows_handler() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[bar]\nstyles = ['passes_escape', 'keep_on_hide_all']",
    )]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    let notice = front.open_window("notice", false, false).unwrap();
    front.ui.windows.set_locked(notice, true);
    let bar = front.open_window("bar", false, false).unwrap();
    click_window(&mut front, &mut frames, bar);

    keys(&mut front, &mut frames, &[(Escape, Pressed)]);

    // The notice's own handler consumes Escape while the window is locked.
    assert_eq!(front.state().visible_windows, ["notice", "bar"]);
    assert_eq!(front.ui.windows.focused(), Some(notice));
}

#[test]
fn inp_025_hiding_the_focus_selects_the_frontmost_focusable_window() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[back]\n[front]\n[passive]\nstyles = ['always_on_top']\n[overlay]\nstyles = ['always_on_top', 'never_focus']",
    )]);
    let (mut front, _) = runtime(&profile, Screen::World);
    front.open_window("back", false, false).unwrap();
    let next = front.open_window("front", false, false).unwrap();
    let passive = front.open_window("passive", false, false).unwrap();
    front.ui.windows.set_passive(passive);
    front.open_window("overlay", false, false).unwrap();
    let panel = front.open_window("panel", false, false).unwrap();
    assert_eq!(front.ui.windows.focused(), Some(panel));

    assert!(front.ui.windows.hide(panel));

    assert_eq!(front.ui.windows.focused(), Some(next));
}

#[test]
fn t_inp_02_blocking_windows_camera_flight_loading_and_mouse_use() {
    let profile = profile(&[
        ("profile/ui/windows.toml", "[blocker]\n[map]\n"),
        (
            "profile/controls/controls.toml",
            "blocking_windows = ['blocker']\nhide_all_blocked_by = ['map']",
        ),
    ]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.open_window("blocker", false, false);
    keys(
        &mut front,
        &mut frames,
        &[(KeyW, Pressed), (NumpadSubtract, Pressed)],
    );
    actions(&front, &["screenshot"]);
    assert!(!front.input.frame.world_handlers);
    front.close_window("blocker");
    front.input.world.zone_camera_flight = true;
    keys(&mut front, &mut frames, &[]);
    actions(&front, &[]);
    front.input.world.zone_camera_flight = false;
    front.open_window("map", false, false);
    keys(&mut front, &mut frames, &[(ShiftLeft, Pressed), (KeyC, Pressed)]);
    assert!(!front.input.hud_hidden());

    front.open_window("capturing", false, true);
    let position = CursorPosition { x: 0.0, y: 0.0 };
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: Pressed,
        position,
        synthetic: false,
    });
    front.queue_input(InputEvent::RawMotion { dx: 2.0, dy: -1.0 });
    frames.run(&mut front);
    let mouse = &front.input.frame.mouse;
    assert!(!mouse.left.press && !mouse.left.held);
    assert!(mouse.turn_at_edge && mouse.pause_half_turn);
    assert_eq!(mouse.drag_delta, [0.0; 2]);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: Released,
        position,
        synthetic: false,
    });
    frames.run(&mut front);
    assert!(front.input.frame.mouse.left.release);

    front.request_screen(Screen::Loading);
    keys(&mut front, &mut frames, &[(NumpadSubtract, Released)]);
    keys(&mut front, &mut frames, &[(NumpadSubtract, Pressed)]);
    assert!(!front.input.frame.world_handlers);
    actions(&front, &["screenshot"]);
}

#[test]
fn t_inp_02_focus_loss_releases_physical_keys_and_fullscreen_exit_saves_first() {
    let lost = WindowEvent::FocusChanged { focused: false };
    for (options, fullscreen, exits) in [
        ("", true, false),
        ("focus_loss_exit = 'fullscreen'", false, false),
        ("focus_loss_exit = 'fullscreen'", true, true),
    ] {
        let profile = profile(&[("profile/controls/controls.toml", options)]);
        let (mut front, mut frames) = runtime(&profile, Screen::World);
        keys(&mut front, &mut frames, &[(KeyW, Pressed)]);
        actions(&front, &["move_forward"]);
        let mut release = event(KeyW, Released);
        release.synthetic = true;
        front.queue_input(InputEvent::Key(release));
        front.window_event(&lost, fullscreen);
        frames.run(&mut front);
        actions(&front, &[]);
        assert!(front.input.keys.code(KeyW).released);
        assert_eq!(front.state().exit_code, exits.then_some(0));
        if exits {
            assert_eq!(
                front.take_commands(),
                [
                    FrontCommand::SaveHotkeys,
                    FrontCommand::SaveSettings,
                    FrontCommand::Exit(0)
                ]
            );
        } else {
            assert!(front.take_commands().is_empty());
        }
    }
    let profile = profile(&[("profile/controls/controls.toml", "close_opens_exit_menu = false")]);
    let (mut front, _) = runtime(&profile, Screen::World);
    front.window_event(&WindowEvent::CloseRequested, true);
    assert_eq!(front.state().exit_code, Some(0));
}

#[test]
fn t_inp_03_invalid_profile_bindings_are_refused() {
    for (action, chord) in [("unknown", "KeyC"), ("sit", "Unknown"), ("sit", "Hyper+KeyC")] {
        let source = format!("[[bind]]\naction = '{action}'\nkeys = ['{chord}']");
        assert!(parse_bindings(source.as_bytes()).is_err(), "{source}");
    }
}

const BINDINGS: &str = r#"
[[bind]]
action = "sit"
keys = ["KeyT"]
gate = "edit_free"
unless = ["Alt"]
[[bind]]
action = "move_forward"
keys = ["KeyW"]
[[bind]]
action = "screenshot"
keys = ["NumpadSubtract"]
[[bind]]
action = "escape"
keys = ["KeyZ"]
"#;

#[test]
fn t_inp_03_rebinding_follows_store_conflicts_gates_and_reset() {
    let profile = profile(&[("profile/controls/bindings.toml", BINDINGS)]);
    let mut store = SettingsStore::in_memory(&profile, false);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    actions(&front, &[]);
    keys(&mut front, &mut frames, &[(KeyW, Pressed)]);
    actions(&front, &["move_forward"]);

    let draft: Table = "sit = ['KeyW']\nmove_forward = ['KeyW']\nscreenshot = []"
        .parse()
        .unwrap();
    store.commit("input.bindings", Value::Table(draft)).unwrap();
    store.poll();
    front.input.apply_settings(&store);
    keys(&mut front, &mut frames, &[(KeyW, Released)]);
    keys(
        &mut front,
        &mut frames,
        &[(KeyW, Pressed), (NumpadSubtract, Pressed)],
    );
    actions(&front, &["sit"]);
    keys(&mut front, &mut frames, &[(KeyW, Released), (AltLeft, Pressed)]);
    keys(&mut front, &mut frames, &[(KeyW, Pressed)]);
    actions(&front, &[]);
    keys(&mut front, &mut frames, &[(KeyW, Released), (AltLeft, Released)]);

    let escape_override: Table = "escape = ['KeyZ']".parse().unwrap();
    assert!(
        store
            .commit("input.bindings", Value::Table(escape_override))
            .is_err()
    );
    keys(&mut front, &mut frames, &[(Escape, Pressed), (KeyZ, Pressed)]);
    actions(&front, &["escape"]);
    store.reset("input.bindings").unwrap();
    store.poll();
    front.input.apply_settings(&store);
    keys(
        &mut front,
        &mut frames,
        &[(KeyT, Pressed), (NumpadSubtract, Released)],
    );
    actions(&front, &["sit"]);
    keys(&mut front, &mut frames, &[(NumpadSubtract, Pressed)]);
    actions(&front, &["screenshot"]);
}

#[test]
fn t_inp_03_disabled_rebinding_uses_profile_and_keeps_saved_values() {
    let profile = profile(&[
        ("profile/controls/bindings.toml", BINDINGS),
        ("profile/controls/controls.toml", "rebinding = false"),
    ]);
    let root = tempfile::tempdir().unwrap();
    let original = "format = 1\n[input.bindings]\nsit = ['KeyW']\nretired = ['KeyG']\n";
    let path = root.path().join("settings.toml");
    fs::write(&path, original).unwrap();
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    store.install_profile(&profile);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.input.apply_settings(&store);
    keys(&mut front, &mut frames, &[(KeyT, Pressed)]);
    actions(&front, &["sit"]);
    assert!(store.reset("input.bindings").is_err());
    assert!(store.quit_and_wait());
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

/// T-INP-03, INP-031 (Q-2360, crescentsiege#160): a profile binding with `keys = []` loads and its action fires on
/// no key; a chord from the player's settings binds it, is saved and is read back by the next start; a reset leaves
/// it with no key again, and nothing of it stays in the file.
#[test]
fn t_inp_03_a_binding_without_keys_loads_never_fires_takes_a_player_chord_and_resets_to_none() {
    let profile = profile(&[(
        "profile/controls/bindings.toml",
        "[[bind]]\naction = 'hud.chat_view'\nkeys = []\n[[bind]]\naction = 'sit'\nkeys = ['KeyT']",
    )]);
    let bindings = profile.front_data().bindings.as_ref().unwrap();
    assert!(
        bindings
            .iter()
            .any(|binding| binding.action == "hud.chat_view" && binding.keys.is_empty())
    );
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    let mut fired = Vec::new();
    for &key in KeyCode::ALL.iter().filter(|&&key| key != Escape) {
        keys(&mut front, &mut frames, &[(key, Pressed)]);
        fired.extend(front.input.frame.actions.iter().cloned());
        keys(&mut front, &mut frames, &[(key, Released)]);
    }
    assert!(fired.iter().any(|action| action == "sit"), "{fired:?}");
    assert!(!fired.iter().any(|action| action == "hud.chat_view"), "{fired:?}");

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("settings.toml");
    let effective = |store: &SettingsStore| {
        store
            .effective("input.bindings")
            .unwrap()
            .value
            .as_table()
            .unwrap()
            .clone()
    };
    let saved = || -> Option<Value> {
        let file: Table = fs::read_to_string(&path).ok()?.parse().ok()?;
        file.get("input")?.get("bindings")?.get("hud.chat_view").cloned()
    };
    let none = Value::Array(Vec::new());
    let chord = Value::Array(vec![Value::String("KeyN".into())]);
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    store.install_profile(&profile);
    let mut table = effective(&store);
    assert_eq!(table.get("hud.chat_view"), Some(&none));
    table.insert("hud.chat_view".into(), chord.clone());
    store.commit("input.bindings", Value::Table(table)).unwrap();
    assert!(store.quit_and_wait());
    assert_eq!(saved(), Some(chord.clone()));

    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    store.install_profile(&profile);
    store.poll();
    assert_eq!(effective(&store).get("hud.chat_view"), Some(&chord));
    front.input.apply_settings(&store);
    keys(&mut front, &mut frames, &[(KeyN, Pressed)]);
    actions(&front, &["hud.chat_view"]);
    keys(&mut front, &mut frames, &[(KeyN, Released)]);

    store.reset("input.bindings").unwrap();
    store.poll();
    front.input.apply_settings(&store);
    assert_eq!(effective(&store).get("hud.chat_view"), Some(&none));
    keys(&mut front, &mut frames, &[(KeyN, Pressed)]);
    actions(&front, &[]);
    keys(&mut front, &mut frames, &[(KeyN, Released), (KeyT, Pressed)]);
    actions(&front, &["sit"]);
    assert!(store.quit_and_wait());
    assert_eq!(saved(), None);
}

#[test]
fn inp_150_reads_frame_applied_settings() {
    let profile = profile(&[]);
    let root = tempfile::tempdir().unwrap();
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    let defaults = front.input.settings;
    assert_eq!(defaults.confine_cursor.grab(false), CursorGrab::None);
    assert_eq!(defaults.confine_cursor.grab(true), CursorGrab::Confined);
    store.commit("input.edge_turn", Value::Boolean(false)).unwrap();
    front.input.apply_settings(&store);
    assert_eq!(front.input.settings, defaults);

    for (key, value) in [
        ("input.mouse_scale", Value::Float(2.0)),
        ("input.wheel_scale", Value::Float(0.5)),
        ("input.invert_pitch", Value::Boolean(true)),
        ("input.confine_cursor", Value::String("always".into())),
        ("screenshot.hide_ui", Value::Boolean(true)),
    ] {
        store.commit(key, value).unwrap();
    }
    store.poll();
    front.input.apply_settings(&store);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Right,
        state: Pressed,
        position: CursorPosition { x: 200.0, y: 200.0 },
        synthetic: false,
    });
    front.queue_input(InputEvent::RawMotion { dx: 2.0, dy: -3.0 });
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: 2.0,
        source: WheelSource::Lines,
    }));
    keys(&mut front, &mut frames, &[]);
    let settings = front.input.settings;
    assert_eq!(settings.mouse_scale, 2.0);
    assert_eq!(settings.wheel_scale, 0.5);
    assert!(settings.invert_pitch);
    assert!(!front.input.frame.mouse.turn_at_edge);
    assert_eq!(front.input.frame.mouse.drag_delta, [4.0, 6.0]);
    assert_eq!(front.input.frame.mouse.wheel, [0.0, 1.0]);
    assert_eq!(settings.confine_cursor, CursorConfinement::Always);
    assert_eq!(settings.confine_cursor.grab(false), CursorGrab::Confined);
    assert!(settings.screenshot_hide_ui);
}

#[test]
fn t_inp_12_free_camera_keypad_is_guarded() {
    let (mut front, mut frames) = runtime(&profile(&[]), Screen::World);
    let keys_down = [
        Numpad0,
        NumpadDecimal,
        Numpad1,
        Numpad2,
        Numpad3,
        Numpad4,
        Numpad5,
        Numpad6,
        Numpad7,
        Numpad8,
        Numpad9,
    ]
    .map(|key| (key, Pressed));
    let keys_up = keys_down.map(|(key, _)| (key, Released));
    keys(&mut front, &mut frames, &keys_down);
    actions(&front, &[]);
    keys(&mut front, &mut frames, &keys_up);

    front.input.world.free_camera = true;
    front.ui.chat_entry_focused = true;
    keys(&mut front, &mut frames, &keys_down);
    actions(&front, &[]);
    keys(&mut front, &mut frames, &keys_up);

    front.ui.chat_entry_focused = false;
    keys(&mut front, &mut frames, &keys_down);
    assert_eq!(front.input.frame.actions.len(), keys_down.len());
    assert!(
        front
            .input
            .frame
            .actions
            .iter()
            .all(|action| action.starts_with("free_"))
    );
}

#[test]
fn t_inp_12_drag_motion_setting_uses_the_profile_default_and_accepts_an_override() {
    use cs_client::input::routing::DragMotion;
    let (default, _) = runtime(&profile(&[]), Screen::World);
    assert_eq!(default.input.settings.drag_motion, DragMotion::Raw);
    let profile = profile(&[("profile/controls/controls.toml", "drag_motion = 'cursor'")]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    assert_eq!(front.input.settings.drag_motion, DragMotion::Cursor);
    assert!(
        front
            .settings_store()
            .commit("input.drag_motion", Value::String("other".into()))
            .is_err()
    );
    front
        .settings_store()
        .commit("input.drag_motion", Value::String("raw".into()))
        .unwrap();
    assert_eq!(front.input.settings.drag_motion, DragMotion::Cursor);
    frames.run(&mut front);
    assert_eq!(front.input.settings.drag_motion, DragMotion::Raw);
}

#[test]
fn t_inp_14_and_t_set_14_screenshot_action_on_every_screen_and_blocked_window() {
    let profile = profile(&[
        ("profile/ui/windows.toml", "[blocker]"),
        (
            "profile/controls/controls.toml",
            "screenshot.blocked_windows = ['blocker']",
        ),
    ]);
    for screen in [
        Screen::Startup,
        Screen::Splash,
        Screen::Login,
        Screen::NationSelect,
        Screen::CharacterSelect,
        Screen::Loading,
        Screen::World,
    ] {
        let (mut front, mut frames) = runtime(&profile, screen);
        assert_eq!(front.screen(), screen);
        for hide_ui in [false, true] {
            front
                .settings_store()
                .commit("screenshot.hide_ui", Value::Boolean(hide_ui))
                .unwrap();
            front.request_screen(screen);
            keys(&mut front, &mut frames, &[(NumpadSubtract, Pressed)]);
            assert!(
                front
                    .input
                    .frame
                    .actions
                    .iter()
                    .any(|action| action == "screenshot"),
                "{screen:?}"
            );
            assert_eq!(front.input.settings.screenshot_hide_ui, hide_ui);
            keys(&mut front, &mut frames, &[(NumpadSubtract, Released)]);
        }
        // Enter the stable world screen to check the visible blocking rule independently of
        // the automatic screen changes in asset-free startup and splash.
        front.request_screen(Screen::World);
        keys(&mut front, &mut frames, &[]);
        assert!(front.open_window("blocker", false, false).is_some());
        keys(&mut front, &mut frames, &[(NumpadSubtract, Pressed)]);
        assert!(
            !front
                .input
                .frame
                .actions
                .iter()
                .any(|action| action == "screenshot")
        );
    }
}

#[test]
fn t_set_08_display_confirmation_handles_keyboard() {
    use cs_client::settings::display::DisplayNotice;
    let profile = profile(&[]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    for key in [Escape, Enter] {
        front.display_notice(DisplayNotice::Confirm(3));
        assert!(
            front
                .ui
                .messages
                .visible()
                .any(|message| message.request().role == "settings.display_confirm")
        );
        keys(&mut front, &mut frames, &[(key, Pressed)]);
        assert!(
            !front
                .ui
                .messages
                .visible()
                .any(|message| message.request().role == "settings.display_confirm")
        );
        keys(&mut front, &mut frames, &[(key, Released)]);
    }
}

#[test]
fn t_inp_025_ignores_escape_overrides_the_window_close_handler() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[notice]
styles = ['ignores_escape', 'passes_escape']",
    )]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.open_window("panel", false, false).unwrap();
    front.open_window("notice", false, false).unwrap();
    keys(&mut front, &mut frames, &[(Escape, Pressed)]);
    assert_eq!(front.state().visible_windows, ["notice", "panel"]);
    actions(&front, &[]);
}

#[test]
fn t_uis_050_untaken_box_keys_reach_bindings_and_skip_the_window() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[panel]
layout = 'ui/panel.cslayout'",
    )]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.ui.windows.insert_layout(
        "ui/panel.cslayout".into(),
        layout::read(PANEL.as_bytes()).unwrap(),
    );
    let panel = front.open_window("panel", false, false).unwrap();
    let tree = &mut front.ui.windows.window_mut(panel).unwrap().tree;
    let entry = tree.find(["edit"]).unwrap();
    tree.focus_entry(Some(entry));
    front.ui.messages.post(
        &front.ui.windows,
        0,
        BoxRequest {
            role: "fixture".into(),
            title: None,
            text: "Working".into(),
            style: BoxStyle::None,
            prompt: false,
            ignore_keys: false,
        },
        BoxControls::default(),
    );
    // UIS-050A (Q-2532): the panel's entry has the text focus, so the character key is the entry's and reaches no
    // binding. Escape, which the box does not take, reaches the bindings and not the window.
    keys(&mut front, &mut frames, &[(KeyC, Pressed), (Escape, Pressed)]);
    actions(&front, &["escape"]);
    assert_eq!(front.state().visible_windows, ["panel"]);
    assert!(front.ui.messages.focused().is_some());
    assert_eq!(
        front.ui.windows.window(panel).unwrap().tree.focused_entry(),
        Some(entry)
    );
    keys(&mut front, &mut frames, &[(KeyC, Released), (Escape, Released)]);
    // With no entry focused, the character key the box does not take reaches its binding too.
    front.ui.windows.window_mut(panel).unwrap().tree.focus_entry(None);
    keys(&mut front, &mut frames, &[(KeyC, Pressed)]);
    actions(&front, &["sit"]);
    assert!(front.ui.messages.focused().is_some());
}

#[test]
fn t_uis_023_hide_all_restores_the_profile_set_without_opening_it() {
    let profile = profile(&[
        (
            MANIFEST_ID,
            "name = 'input-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['ui']",
        ),
        (
            "profile/ui/windows.toml",
            "[panel]
styles = ['keep_on_hide_all']
[dialog]
[copy]
template = true
styles = ['hides_others']
[conditional]",
        ),
        (
            "profile/ui.toml",
            "hide_all.restore = [{ window = 'panel' }, { window = 'copy' }, { window = 'conditional', when = ['party_min:2'] }]",
        ),
    ]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.open_window("panel", false, false).unwrap();
    front.open_window("dialog", false, false).unwrap();
    let copy = front.ui.windows.instantiate_copy("copy", 0).unwrap();
    front.ui.windows.show_without_opening(copy, true);
    front.open_window("conditional", false, false).unwrap();
    post_box(&mut front);
    keys(&mut front, &mut frames, &[(ShiftLeft, Pressed), (KeyC, Pressed)]);
    assert!(front.input.hud_hidden());
    assert!(front.ui.boxes_hidden);
    assert!(front.state().visible_windows.is_empty());
    assert!(front.ui.windows.focused().is_none());

    keys(&mut front, &mut frames, &[(KeyC, Released), (Enter, Pressed)]);
    assert!(front.ui.messages.focused().is_none());
    keys(&mut front, &mut frames, &[(Enter, Released), (KeyC, Pressed)]);
    assert!(!front.input.hud_hidden());
    assert!(!front.ui.boxes_hidden);
    assert_eq!(front.state().visible_windows, ["panel", "copy"]);
    assert!(front.ui.windows.focused().is_none());
}

#[test]
fn t_uis_027_default_restore_only_shows_copies_still_in_use() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[copy]\ntemplate = true\nstyles = ['keep_on_hide_all']",
    )]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    let active = front.ui.windows.instantiate("copy", 0).unwrap();
    let dormant = front.ui.windows.instantiate("copy", 0).unwrap();
    let closed = front.ui.windows.instantiate("copy", 0).unwrap();
    for id in [active, dormant, closed] {
        assert!(front.ui.windows.show_without_opening(id, true));
    }

    keys(&mut front, &mut frames, &[(ShiftLeft, Pressed), (KeyC, Pressed)]);
    assert!(front.state().visible_windows.is_empty());
    front.ui.windows.set_restore_eligible(dormant, false);
    front.ui.windows.hide(closed);

    keys(&mut front, &mut frames, &[(Escape, Pressed)]);
    assert!(!front.input.hud_hidden());
    assert_eq!(
        front.ui.windows.visible().map(|(id, _)| id).collect::<Vec<_>>(),
        [active]
    );
}

#[test]
fn t_inp_023_blank_window_uses_the_mouse_for_two_frames() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[panel]\nlayout = 'ui/panel.cslayout'\nstyles = ['never_focus']",
    )]);
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.ui.windows.insert_layout(
        "ui/panel.cslayout".into(),
        layout::read(PANEL.as_bytes()).unwrap(),
    );
    front.open_window("panel", false, false).unwrap();
    let inside = CursorPosition { x: 140.0, y: 90.0 };
    let outside = CursorPosition { x: 190.0, y: 100.0 };
    front.queue_input(InputEvent::CursorMoved(inside));
    frames.run(&mut front);
    assert!(front.input.frame.mouse.pause_half_turn);
    assert!(front.ui.windows.focused().is_none());

    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: Pressed,
        position: outside,
        synthetic: false,
    });
    frames.run(&mut front);
    assert!(front.input.frame.mouse.pause_half_turn);
    assert!(!front.input.frame.mouse.left.press);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: Released,
        position: outside,
        synthetic: false,
    });
    frames.run(&mut front);
    assert!(!front.input.frame.mouse.pause_half_turn);
    assert!(front.input.frame.mouse.left.release);
}

/// Starts the world screen with `registry` (every window on the PANEL layout) and the character's saved `rows`,
/// creates `names` hidden and shows `startup` silently in order, then runs the frame that restores the rows. Returns
/// the visible windows front to back.
fn restore_stack(registry: &str, rows: &str, names: &[&str], startup: &[&str]) -> Vec<String> {
    let profile = profile(&[("profile/ui/windows.toml", registry)]);
    let directory = tempfile::tempdir().unwrap();
    let mut store = SettingsStore::open(directory.path(), &profile, true).unwrap();
    store.login_ok(1).unwrap();
    store.select_character(1, 42).unwrap();
    store.wait_for_worker().unwrap();
    store
        .commit("state.windows", Value::Table(rows.parse().unwrap()))
        .unwrap();
    let (mut front, mut frames) = runtime(&profile, Screen::World);
    front.install_settings_store(store);
    front.ui.windows.insert_layout(
        "ui/panel.cslayout".into(),
        layout::read(PANEL.as_bytes()).unwrap(),
    );
    for name in names {
        front.ui.windows.create(name, 0).unwrap();
    }
    for name in startup {
        let id = front.ui.windows.named_window(name).unwrap();
        assert!(front.ui.windows.show_silently(id));
    }
    frames.run(&mut front);
    front
        .ui
        .windows
        .visible()
        .map(|(_, window)| window.name().to_owned())
        .collect()
}

#[test] // UIS-026 (Q-1778): saved rows apply in registry (file) order, so each window the restore shows goes in front
// of those shown before it; the file order is neither name order nor its reverse.
fn uis_026_restore_shows_saved_rows_in_registry_file_order() {
    let names = ["mid", "zeta", "alpha", "omega", "beta", "kappa"];
    let mut registry = String::new();
    let mut rows = String::new();
    for name in names {
        registry.push_str(&format!(
            "[{name}]\nlayout = 'ui/panel.cslayout'\nsave_position = true\n"
        ));
        rows.push_str(&format!("[{name}]\nvisible = true\n"));
    }
    let shown = restore_stack(&registry, &rows, &names, &[]);
    assert_eq!(shown, ["kappa", "beta", "omega", "alpha", "zeta", "mid"]);
}

#[test] // UIS-024, UIS-026 (Q-1778): the restore puts in front only the windows it shows; a saved row for a window the
// start-up already showed keeps that window's place, even when the row comes later in the file.
fn uis_024_restore_keeps_the_start_up_order_of_windows_already_shown() {
    let registry = "[hotkeys]\nlayout = 'ui/panel.cslayout'\nsave_position = true\n\
                    [chat]\nlayout = 'ui/panel.cslayout'\nsave_position = true\n\
                    [later]\nlayout = 'ui/panel.cslayout'\nsave_position = true\n";
    let rows = "[hotkeys]\nx = 40\n[chat]\nvisible = true\n[later]\nvisible = true\n";
    let shown = restore_stack(
        registry,
        rows,
        &["hotkeys", "chat", "later"],
        &["chat", "hotkeys"],
    );
    assert_eq!(shown, ["later", "hotkeys", "chat"]);
}

#[test]
fn t_uis_026_registered_windows_restore_sparse_character_state_and_save_changes() {
    let profile = profile(&[(
        "profile/ui/windows.toml",
        "[panel]
layout = 'ui/panel.cslayout'
save_position = true
[other]
layout = 'ui/panel.cslayout'",
    )]);
    let directory = tempfile::tempdir().unwrap();
    let load_store = || {
        let mut store = SettingsStore::open(directory.path(), &profile, true).unwrap();
        store.login_ok(1).unwrap();
        store.select_character(1, 42).unwrap();
        store.wait_for_worker().unwrap();
        store
    };
    let start = |store| {
        let (mut front, frames) = runtime(&profile, Screen::World);
        front.install_settings_store(store);
        front.ui.windows.insert_layout(
            "ui/panel.cslayout".into(),
            layout::read(PANEL.as_bytes()).unwrap(),
        );
        let panel = front.ui.windows.create("panel", 0).unwrap();
        front.ui.windows.show_without_opening(panel, true);
        (front, frames, panel)
    };
    let mut store = load_store();
    store
        .commit(
            "state.windows",
            Value::Table(
                "[panel]\nx = 10000\nw = 75\nvisible = false\nlocked = true\n[other]\nx = 20"
                    .parse()
                    .unwrap(),
            ),
        )
        .unwrap();
    let (mut front, mut frames, panel) = start(store);
    let other = front.open_window("other", false, false).unwrap();
    frames.run(&mut front);
    let width = front.ui.windows.viewport()[0] as i32;
    let window = front.ui.windows.window(panel).unwrap();
    assert_eq!(window.rect(), [width - 75, 10, width, 100]);
    assert!(!window.visible());
    let (_, saved) = front.ui.windows.saved_windows().next().unwrap();
    assert!(saved.locked);
    assert_eq!(front.ui.windows.window(other).unwrap().rect(), [10, 10, 150, 100]);

    front.resize_ui([1280, 900], Default::default());
    assert_eq!(
        front.ui.windows.window(panel).unwrap().rect(),
        [width - 75, 10, width, 100]
    );
    assert_eq!(front.open_window("panel", false, false), Some(panel));
    front.ui.windows.set_locked(panel, false);
    front.ui.windows.move_to(panel, [40, 50]);
    frames.run(&mut front);
    frames.run(&mut front);
    let rows = front.current_setting("state.windows").unwrap();
    let panel_row = rows["panel"].as_table().unwrap();
    assert_eq!(panel_row["x"].as_integer(), Some(40));
    assert_eq!(panel_row["y"].as_integer(), Some(50));
    assert_eq!(panel_row["w"].as_integer(), Some(75));
    assert!(!panel_row.contains_key("h"));
    assert_eq!(panel_row["visible"].as_bool(), Some(true));
    assert_eq!(panel_row["locked"].as_bool(), Some(false));
    assert_eq!(rows["other"]["x"].as_integer(), Some(20));

    front.settings_store().flush().unwrap();
    front.settings_store().wait_for_worker().unwrap();
    drop(front);
    let (mut front, mut frames, panel) = start(load_store());
    frames.run(&mut front);
    let window = front.ui.windows.window(panel).unwrap();
    assert_eq!(window.rect(), [40, 50, 115, 140]);
    assert!(window.visible());

    front.close_window("panel");
    frames.run(&mut front);
    assert_eq!(
        front.current_setting("state.windows").unwrap()["panel"]["visible"].as_bool(),
        Some(false)
    );
    let reopened = front.open_window("panel", false, false).unwrap();
    assert_ne!(reopened, panel);
    let window = front.ui.windows.window(reopened).unwrap();
    assert_eq!(window.rect(), [40, 50, 115, 140]);
    assert!(window.visible());
}
