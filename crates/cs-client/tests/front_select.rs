//! T-GST-10 select bar and T-GST-13 delete and rename acceptance.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::{fmt::Write, time::Duration};

use cs_client::front::{
    FrontOptions, FrontRuntime, Screen, ScreenAction, StartupChecks,
    messages::{Credential, RenameResult},
    roles::FrontContent,
    screens::rename::StubRename,
    stub::StubConfig,
};
use cs_engine::{clock::FrameClock, frame::FrameLoop};
use cs_formats::{
    layout,
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, KeyLocation, LogicalKey, MouseButton,
    NamedKey, PhysicalKey, TextEvent,
};
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile, ProfileSource,
    engine::{engine_tables, front::FRONT_FILE, profile_schema},
};
use cs_testdata::front::login as data;
use cs_ui::{BoxAnswer, tree::UiNode, windows::UiWindow};

const BAR: &str = "character_select";
const CREATE: &str = "character_create";
const RENAME: &str = "rename";
const OPENING: &str = "profile/front/camera/fixture-opening.toml";
const MOVE: &str = "profile/front/camera/fixture-move.toml";

const REGISTRY: &str = r#"
[character_select]
layout = { "1" = "ui/select.cslayout" }
[character_create]
[rename]
layout = { "1" = "ui/rename.cslayout" }
[message_box]
layout = "ui/message.cslayout"
[exit_menu]
"#;

const STRINGS: &str = r#"
"front.fixture.class" = "Artisan"
"front.select.level" = "Rank {level}"
"front.select.delete_prompt" = "Remove {name}?"
"front.select.delete_failed.name_mismatch" = "Mismatch {code}"
"front.select.delete_failed.not_found" = "Missing {code}"
"front.select.delete_failed.level_too_high" = "Rank limit {code}"
"front.select.delete_failed.not_allowed" = "Forbidden {code}"
"front.rename.required" = "{name} needs a new name."
"front.rename.invalid" = "Invalid name"
"front.rename.too_long" = "Name too long"
"front.rename.taken" = "Name in use"
"front.rename.done" = "Now known as {name}."
"front.rename.failed" = "Rename failed"
"#;

const RENAME_LAYOUT: &str = r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
rect = [0, 0, 250, 120]
[[root.children]]
kind = "window"
id = "message"
rect = [0, 0, 250, 120]
[[root.children.children]]
kind = "text"
id = "text"
rect = [10, 10, 240, 35]
font = { role = "ui", size = 11 }
[[root.children.children]]
kind = "button"
mode = "push"
id = "ok"
rect = [10, 75, 70, 100]
[[root.children]]
kind = "window"
id = "entry"
rect = [0, 0, 250, 120]
[[root.children.children]]
kind = "text"
id = "text"
rect = [10, 10, 240, 35]
font = { role = "ui", size = 11 }
[[root.children.children]]
kind = "entry"
id = "name"
rect = [10, 40, 240, 70]
font = { role = "ui", size = 11 }
max_bytes = 64
[[root.children.children]]
kind = "button"
mode = "push"
id = "ok"
rect = [10, 75, 70, 100]
[[root.children.children]]
kind = "button"
mode = "push"
id = "cancel"
rect = [160, 75, 240, 100]
"#;

fn source(delete: &str) -> MemorySource {
    front_source(&format!("[select]\ndelete = '{delete}'"))
}

/// [`source`] with `select` keys turning on GST-104A's `select_or_create`.
fn select_or_create_source() -> MemorySource {
    front_source("[select]\ndelete = 'confirm_name'\nselect_or_create = true")
}

/// The select fixture with `front` as `profile/front/front.toml`.
fn front_source(front: &str) -> MemorySource {
    let mut fixture = data::source(true, false).unwrap();
    let mut scene = format!(
        "opening = '{OPENING}'\nfirst_slot = 0\nslot_order = [2, 0, 1]\ncreate_order = [1, 2, 0]\n\
         moves = [{{ from = 0, to = 1, path = '{MOVE}' }}]\nstart_region = [0.20, 0.25, 0.75, 0.75]\nspot = {{}}\n"
    );
    for index in 0..3 {
        let x = index * 2;
        writeln!(
            scene,
            "[[slots]]\nindex = {index}\nposition = [{x}, 0, 0]\nheading = 0\ncreate_heading = 0\nspot_from = [0, 1, 0]"
        )
        .unwrap();
    }
    for (id, rate) in [(OPENING, 2), (MOVE, 4)] {
        fixture.insert(
            id,
            format!(
                "format = 1\nkeys_per_second = {rate}\neye = [[0, 1, 3], [2, 1, 3]]\nlook_at = [[0, 1, 0], [2, 1, 0]]"
            ),
        );
    }

    let mut bar = String::from(
        "format = 1\ndesign_size = [1024, 768]\n[root]\nkind = 'window'\nrect = [0, 660, 700, 768]\n",
    );
    for (index, id) in ["left", "right", "start", "create", "delete", "back", "exit"]
        .into_iter()
        .enumerate()
    {
        let x = index * 100;
        writeln!(
            bar,
            "[[root.children]]\nkind = 'button'\nmode = 'push'\nid = '{id}'\nrect = [{x}, 0, {}, 36]",
            x + 80
        )
        .unwrap();
    }
    for (index, id) in ["info_name", "info_level", "info_class"].into_iter().enumerate() {
        let x = index * 160;
        writeln!(
            bar,
            "[[root.children]]\nkind = 'text'\nid = '{id}'\nrect = [{x}, 42, {}, 90]\nfont = {{ role = 'ui', size = 11 }}",
            x + 150
        )
        .unwrap();
    }
    let mut message = layout::read(&fixture.read("ui/message.cslayout", 4096).unwrap()).unwrap();
    let rename = layout::read(RENAME_LAYOUT.as_bytes()).unwrap();
    let mut prompt = rename.root.find_path(["entry", "name"]).unwrap().clone();
    prompt.id = "entry".into();
    prompt.rect = [5, 25, 195, 45];
    message.root.children.push(prompt);
    fixture.insert("ui/message.cslayout", layout::write(&message).unwrap());

    let declarations = engine_tables().unwrap();
    let mut classes = TableBuilder::new(declarations.get("classes").unwrap());
    classes.push_row(
        RowInput::new(())
            .with("id", 1u32)
            .with("name", "front.fixture.class"),
    );
    fixture
        .insert(
            MANIFEST_ID,
            "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['strings']",
        )
        .insert(FRONT_FILE, front)
        .insert("profile/strings.toml", "[name]\nforbidden = 'X'")
        .insert("profile/front/scenes/fixture.toml", scene)
        .insert("profile/ui/windows.toml", REGISTRY)
        .insert("ui/select.cslayout", bar)
        .insert("ui/rename.cslayout", RENAME_LAYOUT)
        .insert("strings/en/front.toml", format!("{}\n{STRINGS}", data::STRINGS))
        .insert(
            "tables/classes.cstbl",
            classes.finish(&NoResolver).unwrap().bytes().to_vec(),
        );
    fixture
}

/// [`source`] for a package with no select scenes (GST-110 `select_scene` null, MAP-191): neither nation names one,
/// and no scene file is present.
fn source_without_scenes() -> MemorySource {
    let mut fixture = source("confirm_name");
    let declarations = engine_tables().unwrap();
    let mut nations = TableBuilder::new(declarations.get("nations").unwrap());
    for id in [1_u32, 2] {
        nations.push_row(
            RowInput::new(())
                .with("id", id)
                .with("name", "front.fixture.first")
                .with("history", "front.fixture.first")
                .with("king_label", "front.fixture.king"),
        );
    }
    fixture.insert(
        "tables/nations.cstbl",
        nations.finish(&NoResolver).unwrap().bytes().to_vec(),
    );
    fixture.remove("profile/front/scenes/fixture.toml");
    fixture
}

fn character(slot: u8) -> String {
    format!(
        "[[characters]]\nslot = {slot}\nname = 'Fixture{slot}'\nnation = 1\nrace = 1\nclass = 1\nlevel = 7\nzone = 1"
    )
}

struct Driver {
    front: FrontRuntime,
    clock: FrameLoop,
}

impl Driver {
    fn new(slots: &[u8], delete: &str, answer: &str, rename: Option<StubRename>) -> Self {
        Self::with_fixture(&source(delete), slots, answer, rename)
    }

    fn with_fixture(fixture: &MemorySource, slots: &[u8], answer: &str, rename: Option<StubRename>) -> Self {
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(fixture, &schema, &tables).unwrap();
        let characters = slots
            .iter()
            .copied()
            .map(character)
            .collect::<Vec<_>>()
            .join("\n");
        let stub = data::stub(&characters, answer);
        let mut port = StubConfig::parse(stub.as_bytes())
            .unwrap()
            .into_port(3, "")
            .unwrap();
        if let Some(rename) = rename {
            port = port.with_rename(rename);
        }
        let front = FrontRuntime::new(
            FrontOptions {
                startup: StartupChecks {
                    developer: true,
                    manifests_match: true,
                    launch_token_valid: false,
                },
                ..FrontOptions::default()
            },
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, fixture),
            Box::new(port),
        )
        .unwrap();
        let mut driver = Self {
            front,
            clock: FrameLoop::new(
                FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
                true,
            ),
        };
        driver.until(|front| front.screen() == Screen::Login);
        driver.action(ScreenAction::LoginSubmit {
            account: Credential(data::ACCOUNT.into()),
            password: Credential(data::PASSWORD.into()),
        });
        driver.until(|front| !front.worlds().is_empty());
        driver.action(ScreenAction::WorldListConnect { world: 1 });
        driver.until(|front| front.screen() == Screen::CharacterSelect);
        driver
    }

    fn frame(&mut self) {
        self.clock.run(&mut self.front);
    }

    fn until(&mut self, predicate: impl Fn(&FrontRuntime) -> bool) {
        for _ in 0..40 {
            if predicate(&self.front) {
                return;
            }
            self.frame();
        }
        assert!(predicate(&self.front), "{:?}", self.front.state());
    }

    fn action(&mut self, action: ScreenAction) {
        self.front.queue_action(action);
        self.frame();
    }

    fn key(&mut self, named: NamedKey, code: KeyCode) {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(code),
                logical: LogicalKey::Named(named),
                location: KeyLocation::Standard,
                state,
                repeat: false,
                synthetic: false,
            }));
        }
        self.frame();
    }

    fn mouse(&mut self, x: i32, y: i32, state: ButtonState) {
        self.front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            synthetic: false,
            state,
            position: CursorPosition {
                x: f64::from(x),
                y: f64::from(y),
            },
        });
        self.frame();
    }

    fn click_at(&mut self, x: i32, y: i32) {
        self.mouse(x, y, ButtonState::Pressed);
        self.mouse(x, y, ButtonState::Released);
    }

    fn click(&mut self, window: &str, path: &str) {
        let [l, t, r, b] = self.node(window, path).rect;
        self.click_at((l + r) / 2, (t + b) / 2);
    }

    fn window(&self, name: &str) -> &UiWindow {
        self.front
            .ui
            .windows
            .window(self.front.ui.windows.named_window(name).unwrap())
            .unwrap()
    }

    fn node(&self, window: &str, path: &str) -> &UiNode {
        let tree = &self.window(window).tree;
        tree.node(tree.find(path.split('/')).unwrap()).unwrap()
    }

    fn text(&self, window: &str, path: &str) -> &str {
        self.node(window, path).text.as_deref().unwrap()
    }

    fn answer(&mut self, role: &str, answer: BoxAnswer, text: Option<&str>) {
        self.action(ScreenAction::BoxAnswer {
            role: role.into(),
            answer,
            text: text.map(str::to_owned),
        });
    }

    fn skip(&mut self) {
        self.key(NamedKey::Escape, KeyCode::Escape);
    }
}

#[test]
fn t_gst_10_bar_waits_for_camera_and_slot_keys_stop_at_ends() {
    let mut driver = Driver::new(&[0], "confirm_name", "", None);
    assert_eq!(driver.front.state().camera_path.as_deref(), Some(OPENING));
    assert_eq!(driver.front.state().camera_time, 0.0);
    assert!(!driver.front.state().visible_windows.contains(&BAR.to_owned()));
    driver.click_at(256, 192);
    driver.key(NamedKey::ArrowRight, KeyCode::ArrowRight);
    driver.key(NamedKey::Enter, KeyCode::Enter);
    assert_eq!(driver.front.active_slot(), 0);
    assert!(driver.front.select_camera().unwrap().playing());
    driver.skip();
    assert_eq!(driver.front.state().camera_time, 1.0);
    assert!(driver.window(BAR).visible());
    let select = driver.front.ui.windows.named_window(BAR).unwrap();
    assert_eq!(driver.front.ui.windows.focused(), Some(select));
    assert!(
        driver
            .window(BAR)
            .tree
            .hit_root(CursorPosition { x: 0.0, y: 0.0 })
    );
    for label in ["info_name", "info_level", "info_class"] {
        assert_eq!(driver.text(BAR, label), "");
    }
    driver.frame();
    assert_eq!(driver.text(BAR, "info_name"), "Fixture0");
    assert_eq!(driver.text(BAR, "info_level"), "Rank 7");
    assert_eq!(driver.text(BAR, "info_class"), "Artisan");

    driver.click(BAR, "left");
    driver.key(NamedKey::ArrowLeft, KeyCode::ArrowLeft);
    assert_eq!(driver.front.active_slot(), 2);
    for label in ["info_name", "info_level", "info_class"] {
        assert_eq!(driver.text(BAR, label), "");
    }
    let scale = driver.front.ui.windows.scale();
    driver.front.ui.resize([1000, 768], scale);
    driver.click_at(199, 192);
    assert!(driver.window(BAR).visible());
    driver.mouse(200, 192, ButtonState::Pressed);
    assert!(driver.window(CREATE).visible());
    assert!(!driver.window(BAR).visible());
    driver.mouse(200, 192, ButtonState::Released);
    driver.action(ScreenAction::SelectMoveRight);
    driver.action(ScreenAction::SelectExit);
    assert_eq!(driver.front.active_slot(), 2);
    assert!(driver.front.state().boxes.is_empty());
    driver.action(ScreenAction::CreateCancel);

    driver.key(NamedKey::ArrowRight, KeyCode::ArrowRight);
    assert_eq!(driver.front.active_slot(), 0);
    driver.click(BAR, "right");
    assert_eq!(driver.front.active_slot(), 1);
    assert!(!driver.window(BAR).visible());
    driver.skip();
    assert!(driver.window(BAR).visible());
    driver.key(NamedKey::ArrowRight, KeyCode::ArrowRight);
    assert_eq!(driver.front.active_slot(), 1);
    driver.click(BAR, "exit");
    let state = driver.front.state();
    let exit = state.boxes.last().unwrap();
    assert_eq!(exit.role, "select.exit");
    assert_eq!(exit.style, cs_profile::engine::front::MessageStyle::YesNo);
    assert_eq!(exit.behaviour, cs_profile::engine::front::MessageBehaviour::Quit);
}

#[test]
fn t_gst_10_slot_info_updates_one_tick_after_the_opening_and_rotation_paths_end() {
    let mut driver = Driver::new(&[0], "confirm_name", "", None);
    let info = |driver: &Driver| {
        ["info_name", "info_level", "info_class"].map(|label| driver.text(BAR, label).to_owned())
    };
    driver.until(|front| !front.select_camera().unwrap().playing());
    assert_eq!(driver.front.state().camera_time, 1.0);
    assert!(driver.window(BAR).visible());
    assert_eq!(info(&driver), ["", "", ""]);
    driver.frame();
    assert_eq!(info(&driver), ["Fixture0", "Rank 7", "Artisan"]);

    driver.action(ScreenAction::SelectMove { slot: 1 });
    assert!(driver.front.select_camera().unwrap().playing());
    assert!(!driver.window(BAR).visible());
    driver.until(|front| !front.select_camera().unwrap().playing());
    assert_eq!(driver.front.state().camera_time, 0.5);
    assert!(driver.window(BAR).visible());
    assert_eq!(info(&driver), ["Fixture0", "Rank 7", "Artisan"]);
    driver.frame();
    assert_eq!(info(&driver), ["", "", ""]);
}

#[test]
fn t_gst_10_create_moves_to_first_free_slot_before_opening() {
    let mut driver = Driver::new(&[0], "confirm_name", "", None);
    driver.skip();
    driver.click(BAR, "create");
    assert_eq!(driver.front.active_slot(), 1);
    assert_eq!(driver.front.state().camera_path.as_deref(), Some(MOVE));
    assert!(!driver.window(BAR).visible());
    assert!(driver.front.ui.windows.named_window(CREATE).is_none());
    driver.until(|front| front.ui.windows.named_window(CREATE).is_some());
    assert!(!driver.front.select_camera().unwrap().playing());
    assert!(driver.window(CREATE).visible());
    assert!(!driver.window(BAR).visible());
    let camera = driver.front.select_camera().unwrap();
    let pose = camera.pose();
    assert_eq!(camera.in_view(), Some(1));
    assert_eq!(driver.front.screen(), Screen::CharacterSelect);
    driver.action(ScreenAction::SelectMoveLeft);
    let camera = driver.front.select_camera().unwrap();
    assert_eq!(camera.pose(), pose);
    let cs_render::shading::LightKind::Spot { position, .. } = camera.spot().unwrap().kind else {
        panic!("missing slot spotlight");
    };
    assert_eq!(position.to_array(), [2.0, 1.0, 0.0]);
    driver.action(ScreenAction::CreateCancel);
    assert!(driver.window(BAR).visible());

    let mut full = Driver::new(&[0, 1, 2], "confirm_name", "", None);
    full.skip();
    full.click(BAR, "create");
    assert_eq!(full.front.state().boxes[0].role, "select.no_free_slot");
    assert_eq!(full.front.active_slot(), 0);
}

#[test]
fn t_gst_102_floored_start_region_excludes_right_and_bottom() {
    let mut driver = Driver::new(&[0], "confirm_name", "[answers.select]\ndelay = 0.2", None);
    driver.skip();
    for (x, y) in [(768, 575), (767, 576), (203, 192)] {
        driver.mouse(x, y, ButtonState::Pressed);
        assert!(driver.front.state().ui_input_enabled);
        driver.mouse(x, y, ButtonState::Released);
    }
    driver.mouse(204, 192, ButtonState::Pressed);
    assert!(!driver.front.state().ui_input_enabled);
    assert_eq!(driver.front.select_camera().unwrap().chosen(), None);
    driver.mouse(204, 192, ButtonState::Released);
    driver.until(|front| front.select_camera().unwrap().chosen().is_some());
    assert_eq!(driver.front.select_camera().unwrap().chosen(), Some(0));
}

/// The three starts of GST-104A: Enter, the bar's `start` and a press inside `start_region` (GST-102).
const STARTS: [&str; 3] = ["enter", "start", "region"];

impl Driver {
    fn start(&mut self, how: &str) {
        match how {
            "enter" => self.key(NamedKey::Enter, KeyCode::Enter),
            "start" => self.click(BAR, "start"),
            _ => self.click_at(400, 400),
        }
    }
}

/// GST-104A (Q-2132): with `front.select.select_or_create` each start on an empty slot opens create on that slot,
/// with no camera move and no search for a free slot; a start on an occupied slot still starts its character.
#[test]
fn gst_104a_q2132_select_or_create_opens_create_on_an_empty_slot_and_starts_an_occupied_one() {
    let mut driver = Driver::with_fixture(
        &select_or_create_source(),
        &[0, 2],
        "[answers.select]\ndelay = 0.2",
        None,
    );
    driver.skip();
    driver.action(ScreenAction::SelectMove { slot: 1 });
    driver.skip();
    assert!(driver.window(BAR).visible());
    for how in STARTS {
        driver.start(how);
        assert!(
            driver
                .front
                .ui
                .windows
                .named_window(CREATE)
                .is_some_and(|_| driver.window(CREATE).visible()),
            "{how}"
        );
        assert!(!driver.window(BAR).visible(), "{how}");
        assert_eq!(driver.front.active_slot(), 1, "{how}");
        let camera = driver.front.select_camera().unwrap();
        assert_eq!(camera.in_view(), Some(1), "{how}");
        assert!(!camera.playing(), "{how}");
        assert!(driver.front.state().boxes.is_empty(), "{how}");
        driver.action(ScreenAction::CreateCancel);
        assert!(driver.window(BAR).visible(), "{how}");
    }

    driver.action(ScreenAction::SelectMove { slot: 2 });
    driver.skip();
    driver.start("region");
    assert!(!driver.front.state().ui_input_enabled);
    assert!(
        driver
            .front
            .ui
            .windows
            .named_window(CREATE)
            .is_none_or(|_| !driver.window(CREATE).visible())
    );
    driver.until(|front| front.select_camera().unwrap().chosen().is_some());
    assert_eq!(driver.front.select_camera().unwrap().chosen(), Some(2));
}

/// GST-101, GST-102, GST-104A (Q-2132): without `select_or_create` (false by default) a start on an empty slot
/// still opens create on that slot, as GST-101's table and GST-102's region say.
#[test]
fn gst_104a_q2132_without_select_or_create_a_start_on_an_empty_slot_opens_create_as_gst_101() {
    let mut driver = Driver::new(&[0], "confirm_name", "", None);
    driver.skip();
    driver.action(ScreenAction::SelectMove { slot: 1 });
    driver.skip();
    for how in STARTS {
        driver.start(how);
        assert!(
            driver
                .front
                .ui
                .windows
                .named_window(CREATE)
                .is_some_and(|_| driver.window(CREATE).visible()),
            "{how}"
        );
        assert!(!driver.window(BAR).visible(), "{how}");
        let camera = driver.front.select_camera().unwrap();
        assert_eq!(camera.in_view(), Some(1), "{how}");
        assert!(!camera.playing(), "{how}");
        assert!(driver.front.state().boxes.is_empty(), "{how}");
        driver.action(ScreenAction::CreateCancel);
        assert!(driver.window(BAR).visible(), "{how}");
    }
}

#[test]
fn t_gst_10_reentry_waits_for_the_character_list() {
    let mut driver = Driver::new(
        &[0],
        "confirm_name",
        "[answers.return_to_character_select]\ndelay = 0.4",
        None,
    );
    driver.skip();
    driver.action(ScreenAction::SelectStart);
    driver.until(|front| front.screen() == Screen::World);
    assert!(driver.front.dispatch(ScreenAction::ExitMenuOpen));
    assert!(
        driver
            .front
            .dispatch(ScreenAction::ExitMenuReturnToCharacterSelect)
    );
    driver.front.request_screen(Screen::CharacterSelect);
    driver.frame();
    assert_eq!(driver.front.screen(), Screen::CharacterSelect);
    assert!(!driver.front.state().ui_input_enabled);
    driver.skip();
    driver.action(ScreenAction::SelectStart);
    assert_eq!(driver.front.state().camera_time, 0.0);
    assert!(driver.front.state().visible_windows.is_empty());
    driver.until(|front| front.state().ui_input_enabled);
    assert!(driver.front.select_camera().unwrap().playing());
    driver.skip();
    driver.frame();
    assert_eq!(driver.text(BAR, "info_name"), "Fixture0");
}

#[test]
fn t_gst_13_delete_disabled_refusals_and_last_slot() {
    let mut disabled = Driver::new(&[0], "disabled", "", None);
    disabled.skip();
    disabled.click(BAR, "delete");
    assert_eq!(disabled.front.state().boxes[0].role, "select.delete_disabled");
    assert!(disabled.front.state().slots[0].is_some());

    for (reason, message) in [
        ("name_mismatch", "Mismatch 1"),
        ("not_found", "Missing 2"),
        ("level_too_high", "Rank limit 3"),
        ("not_allowed", "Forbidden 4"),
    ] {
        let answer = format!("[answers.delete]\nresult = '{reason}'\ndelay = 0.1");
        let mut driver = Driver::new(&[0], "confirm_name", &answer, None);
        driver.skip();
        driver.click(BAR, "delete");
        let prompt = &driver.front.state().boxes[0];
        assert_eq!(prompt.role, "select.delete_prompt");
        assert_eq!(prompt.text, "Remove Fixture0?");
        assert_eq!(prompt.style, cs_profile::engine::front::MessageStyle::YesNoEntry);
        driver.answer("select.delete_prompt", BoxAnswer::No, None);
        assert!(driver.front.state().boxes.is_empty());
        driver.click(BAR, "delete");
        driver.answer("select.delete_prompt", BoxAnswer::Yes, Some("Fixture0"));
        driver.key(NamedKey::ArrowLeft, KeyCode::ArrowLeft);
        assert_eq!(driver.front.active_slot(), 0);
        driver.until(|front| !front.state().boxes.is_empty());
        assert_eq!(
            driver.front.state().boxes[0].role,
            format!("select.delete_failed.{reason}")
        );
        assert_eq!(driver.front.state().boxes[0].text, message);
        assert!(driver.front.state().slots[0].is_some());
    }

    let mut driver = Driver::new(&[0, 2], "confirm_name", "", None);
    driver.skip();
    driver.click(BAR, "delete");
    driver.answer("select.delete_prompt", BoxAnswer::Yes, Some("Wrong"));
    driver.until(|front| !front.state().boxes.is_empty());
    assert_eq!(
        driver.front.state().boxes[0].role,
        "select.delete_failed.name_mismatch"
    );
    driver.answer("select.delete_failed.name_mismatch", BoxAnswer::Ok, None);
    for (slot, name) in [(0, "Fixture0"), (2, "Fixture2")] {
        driver.action(ScreenAction::SelectMove { slot });
        driver.click(BAR, "delete");
        driver
            .front
            .queue_input(InputEvent::Text(TextEvent::Chars(name.into())));
        driver.frame();
        assert_eq!(
            driver.front.ui.messages.focused().unwrap().prompt_text(),
            Some(name)
        );
        driver.key(NamedKey::Enter, KeyCode::Enter);
        driver.frame();
        assert!(driver.front.state().slots[usize::from(slot)].is_none());
        assert_eq!(driver.text(BAR, "info_name"), "");
    }
    driver.until(|front| front.screen() == Screen::NationSelect);
}

#[test]
fn t_gst_13_rename_modes_validation_and_stub_replies() {
    let stub = StubRename::new(
        1,
        [
            RenameResult::Failed,
            RenameResult::NameTaken,
            RenameResult::Accepted,
        ],
    );
    let mut driver = Driver::new(&[0], "confirm_name", "", Some(stub));
    driver.skip();
    driver.click(BAR, "start");
    driver.until(|front| front.ui.windows.named_window(RENAME).is_some());
    assert_eq!(driver.window(RENAME).rect(), [387, 324, 637, 444]);
    assert_eq!(driver.text(RENAME, "entry/text"), "Fixture0 needs a new name.");
    assert!(driver.node(RENAME, "message").hidden);
    assert!(driver.window(RENAME).tree.focused_entry().is_some());
    driver.action(ScreenAction::SelectExit);
    assert!(driver.front.state().boxes.is_empty());

    driver.key(NamedKey::Enter, KeyCode::Enter);
    assert!(driver.front.ui.windows.named_window(RENAME).is_none());
    driver.click(BAR, "start");
    driver.until(|front| front.ui.windows.named_window(RENAME).is_some());
    driver.click(RENAME, "entry/cancel");
    assert!(driver.front.ui.windows.named_window(RENAME).is_none());
    driver.click(BAR, "start");
    driver.until(|front| front.ui.windows.named_window(RENAME).is_some());

    for (name, message) in [
        ("!longlonglonglonglonglong", "Invalid name"),
        ("Xname", "Invalid name"),
        ("longlonglonglonglonglong", "Name too long"),
    ] {
        driver
            .front
            .queue_input(InputEvent::Text(TextEvent::Chars(name.into())));
        driver.frame();
        assert_eq!(driver.text(RENAME, "entry/name"), name);
        driver.click(RENAME, "entry/ok");
        assert_eq!(driver.text(RENAME, "entry/text"), message);
        assert_eq!(driver.text(RENAME, "entry/name"), "");
        assert!(driver.window(RENAME).tree.focused_entry().is_some());
    }

    driver.action(ScreenAction::RenameSubmit {
        name: "NewName".into(),
    });
    assert!(!driver.front.state().ui_input_enabled);
    assert!(!driver.front.dispatch(ScreenAction::RenameCancel));
    driver.frame();
    assert!(driver.node(RENAME, "entry").hidden);
    assert_eq!(driver.text(RENAME, "message/text"), "Rename failed");
    driver.click(RENAME, "message/ok");
    driver.click(BAR, "start");
    driver.until(|front| front.ui.windows.named_window(RENAME).is_some());
    driver.action(ScreenAction::RenameSubmit {
        name: "NewName".into(),
    });
    driver.frame();
    assert_eq!(driver.text(RENAME, "entry/text"), "Name in use");
    assert_eq!(driver.text(RENAME, "entry/name"), "");
    driver.action(ScreenAction::RenameSubmit {
        name: "NewName".into(),
    });
    driver.frame();
    assert_eq!(driver.text(RENAME, "message/text"), "Now known as NewName.");
    assert_eq!(driver.text(BAR, "info_name"), "NewName");
    assert_eq!(driver.front.state().slots[0].as_ref().unwrap().name, "NewName");
    driver.click(RENAME, "message/ok");
    driver.click(BAR, "delete");
    driver.answer("select.delete_prompt", BoxAnswer::Yes, Some("NewName"));
    driver.until(|front| front.screen() == Screen::NationSelect);
}

/// GST-080, GST-110, MAP-191 (Q-2111): with no select scene for either nation, selection starts without a camera or
/// path at slot 0, its bar and labels at once; Left and Right step through the slots in index order and stop at the
/// ends, and Escape has no path to skip; `create` from a used slot opens create on the first free slot with no move;
/// the character in view starts and enters the world, and the return from the world enters selection the same way.
#[test]
fn gst_080_q2111_selection_without_a_scene_moves_creates_and_starts() {
    let mut driver = Driver::with_fixture(&source_without_scenes(), &[0, 2], "", None);
    assert!(driver.front.select_camera().is_none());
    assert_eq!(driver.front.state().camera_path, None);
    assert_eq!(driver.front.active_slot(), 0);
    driver.until(|front| front.state().ui_input_enabled);
    assert!(driver.window(BAR).visible());
    driver.frame();
    assert_eq!(driver.text(BAR, "info_name"), "Fixture0");

    driver.key(NamedKey::ArrowLeft, KeyCode::ArrowLeft);
    assert_eq!(driver.front.active_slot(), 0);
    let mut names = Vec::new();
    for _ in 0..3 {
        driver.key(NamedKey::ArrowRight, KeyCode::ArrowRight);
        names.push((
            driver.front.active_slot(),
            driver.text(BAR, "info_name").to_owned(),
        ));
        assert!(driver.window(BAR).visible());
    }
    assert_eq!(
        names,
        [(1, String::new()), (2, "Fixture2".into()), (2, "Fixture2".into())]
    );
    assert!(!driver.front.dispatch(ScreenAction::SelectSkipPath));
    driver.click(BAR, "left");
    assert_eq!(driver.front.active_slot(), 1);
    driver.action(ScreenAction::SelectMove { slot: 2 });

    driver.click(BAR, "create");
    assert_eq!(driver.front.active_slot(), 1);
    assert_eq!(driver.front.state().camera_path, None);
    assert!(driver.window(CREATE).visible());
    assert!(!driver.window(BAR).visible());
    driver.action(ScreenAction::CreateCancel);
    assert!(driver.window(BAR).visible());

    driver.action(ScreenAction::SelectMove { slot: 0 });
    driver.key(NamedKey::Enter, KeyCode::Enter);
    driver.until(|front| front.screen() == Screen::World);
    assert!(driver.front.select_camera().is_none());
    assert!(driver.front.dispatch(ScreenAction::ExitMenuOpen));
    assert!(
        driver
            .front
            .dispatch(ScreenAction::ExitMenuReturnToCharacterSelect)
    );
    driver.until(|front| front.screen() == Screen::CharacterSelect && front.state().ui_input_enabled);
    assert!(driver.front.select_camera().is_none());
    assert_eq!(driver.front.active_slot(), 0);
    assert!(driver.window(BAR).visible());
    driver.frame();
    assert_eq!(driver.text(BAR, "info_name"), "Fixture0");
    driver.key(NamedKey::ArrowRight, KeyCode::ArrowRight);
    assert_eq!(driver.front.active_slot(), 1);
}

/// GST-080A, GST-080B, GST-092A, GST-100A: [`front_source`] with `front` as the front-end values, `scene` prepended to
/// the select scene, a `text00` text bound as `info` at layout rectangle [`INFO`], `info` strings, and a sound table
/// whose row 7 is the fixture's tone.
fn older_source(front: &str, scene: &str) -> MemorySource {
    let mut fixture = front_source(front);
    let read =
        |fixture: &MemorySource, id: &str| String::from_utf8(fixture.read(id, 1 << 20).unwrap()).unwrap();
    let original = read(&fixture, SCENE);
    fixture.insert(SCENE, format!("{scene}\n{original}"));
    let [l, t, r, b] = INFO;
    let bar = read(&fixture, "ui/select.cslayout");
    fixture.insert(
        "ui/select.cslayout",
        format!(
            "{bar}[[root.children]]\nkind = 'text'\nid = 'text00'\nrect = [{l}, {t}, {r}, {b}]\nfont = {{ role = 'ui', size = 11 }}\n"
        ),
    );
    fixture.insert("profile/ui/screens.toml", "[character_select]\ninfo = 'text00'\n");
    let strings = read(&fixture, "strings/en/front.toml");
    fixture.insert(
        "strings/en/front.toml",
        format!("{strings}\n\"front.select.info\" = \"Lv {{level}} {{class}} {{name}}\"\n\"front.select.empty_hint\" = \"Empty seat\"\n"),
    );
    let declarations = engine_tables().unwrap();
    let mut sounds = TableBuilder::new(declarations.get("sound").unwrap());
    sounds.push_row(
        RowInput::new(())
            .with("id", 7u32)
            .with("asset", "audio/logo.flac")
            .with("kind", "positional")
            .with("max_instances", 0u8),
    );
    fixture.insert(
        "tables/sound.cstbl",
        sounds.finish(&NoResolver).unwrap().bytes().to_vec(),
    );
    fixture
}

const SCENE: &str = "profile/front/scenes/fixture.toml";
/// The layout rectangle of the GST-092A `info` text.
const INFO: [i32; 4] = [300, 100, 600, 130];
/// The `info` strings, at their default IDs: a profile value naming another ID must name a compiled string.
const INFO_STRINGS: &str = "info = 'front.select.info'\nempty_hint = 'front.select.empty_hint'";

impl Driver {
    fn point(&mut self, x: i32, y: i32) {
        self.front.queue_input(InputEvent::CursorMoved(CursorPosition {
            x: f64::from(x),
            y: f64::from(y),
        }));
        self.frame();
        self.frame();
    }

    fn resize(&mut self, viewport: [u32; 2]) {
        let scale = self.front.ui.windows.scale();
        self.front.ui.resize(viewport, scale);
        self.frame();
    }
}

// GST-100A: with `front.select.form = "corners"` the select window covers the viewport and its buttons are placed one
// by one, each as high as its layout draws it (36 px here): `delete` centred with its top at 20; `exit` centred 10 px
// above the bottom, `back` with its bottom 10 px above `exit`'s top (Q-2313: 56 px above the bottom here); `left`
// and `right` on `exit`'s row beside it: `left` ends W ÷ 40 px before `exit`'s left edge and `right` starts W ÷ 40 px
// after its right edge (26 px at 1024, 40 at 1600; Q-2276).
#[test]
fn gst_100a_the_older_select_window_covers_the_viewport_and_places_its_buttons() {
    let mut driver = Driver::with_fixture(&front_source("[select]\nform = 'corners'"), &[0], "", None);
    driver.skip();
    driver.frame();
    assert!(driver.window(BAR).visible());
    for ([width, height], margin) in [([1024, 768], 26), ([1600, 1200], 40)] {
        driver.resize([width as u32, height as u32]);
        assert_eq!(driver.window(BAR).rect(), [0, 0, width, height], "{width}");
        let centre = (width - 80) / 2;
        for (button, rect) in [
            ("delete", [centre, 20, centre + 80, 56]),
            ("exit", [centre, height - 46, centre + 80, height - 10]),
            ("back", [centre, height - 92, centre + 80, height - 56]),
            (
                "left",
                [centre - margin - 80, height - 46, centre - margin, height - 10],
            ),
            (
                "right",
                [
                    centre + 80 + margin,
                    height - 46,
                    centre + 80 + margin + 80,
                    height - 10,
                ],
            ),
        ] {
            assert_eq!(driver.node(BAR, button).rect, rect, "{button} at {width}");
        }
    }
    // The buttons work where they are placed.
    driver.click(BAR, "right");
    assert_eq!(driver.front.active_slot(), 1);

    // The select bar is placed by its layout as before.
    let mut bar = Driver::new(&[0], "confirm_name", "", None);
    bar.skip();
    bar.frame();
    assert_ne!(bar.window(BAR).rect(), [0, 0, 1024, 768]);
}

/// GST-100B: the `front.select.groups` of [`groups_source`]: `start` bottom-centred 10 px up; `exit` at the top-right
/// corner 8 px in (its `width` ignored, as it is no image); `left` centred on (5/16 W, 7/16 H); `banner`, an image, a
/// third of the width wide (0.33 W), centred at the top an eighth down; `panel` at the bottom-left corner, its child
/// `tick` with it; then `panel/mark`, placed after its parent, at (5, 300).
const GROUPS: &str = "groups = [
    { path = 'start', at = [0.5, 1], pivot = [0.5, 1], offset = [0, -10] },
    { path = 'exit', at = [1, 0], pivot = [1, 0], offset = [-8, 8], width = 0.9 },
    { path = 'left', at = [0.3125, 0.4375], pivot = [0.5, 0.5] },
    { path = 'banner', at = [0.5, 0.125], pivot = [0.5, 0], width = 0.33 },
    { path = 'panel', at = [0, 1], pivot = [0, 1] },
    { path = 'panel/mark', at = [0, 0], pivot = [0, 0], offset = [5, 300] },
]";

/// [`front_source`] with `front` as the front-end values and three more parts in the select window: an image `banner`
/// (300 × 20) and a window `panel` (100 × 30) holding `mark` (20 × 20) and `tick` (10 × 10).
fn groups_source(front: &str) -> MemorySource {
    let mut fixture = front_source(front);
    let bar = String::from_utf8(fixture.read("ui/select.cslayout", 1 << 16).unwrap()).unwrap();
    fixture.insert(
        "ui/select.cslayout",
        format!(
            "{bar}[[root.children]]\nkind = 'image'\nid = 'banner'\nuv = [0, 0, 1, 1]\nrect = [200, 50, 500, 70]\n\
             [[root.children]]\nkind = 'window'\nid = 'panel'\nrect = [600, 40, 700, 70]\n\
             [[root.children.children]]\nkind = 'button'\nmode = 'push'\nid = 'mark'\nrect = [10, 5, 30, 25]\n\
             [[root.children.children]]\nkind = 'button'\nmode = 'push'\nid = 'tick'\nrect = [50, 5, 60, 15]\n"
        ),
    );
    fixture
}

/// Every node rectangle of the select window, by path, with the window's own.
fn select_rects(driver: &Driver) -> Vec<(String, [i32; 4])> {
    let window = driver.window(BAR);
    let tree = &window.tree;
    let mut rects = vec![(String::new(), window.rect())];
    let mut pending = vec![(String::new(), tree.root().unwrap())];
    while let Some((path, id)) = pending.pop() {
        let node = tree.node(id).unwrap();
        rects.push((path.clone(), node.rect));
        for &child in node.children() {
            let id_text = &tree.node(child).unwrap().control_id;
            let child_path = if path.is_empty() {
                id_text.clone()
            } else {
                format!("{path}/{id_text}")
            };
            pending.push((child_path, child));
        }
    }
    rects.sort();
    rects
}

// GST-100B, T-GST-10: with `front.select.form = "groups"` the select window covers the viewport and each
// `front.select.groups` entry places its part, in list order, with its top-left at (⌊ax × W − px × w⌋ + offset x,
// ⌊ay × H − py × h⌋ + offset y), its children moving with it; an image's `width` first stretches it to ⌊width × W⌋.
// Every part's rectangle is checked at 1024 × 768, 1280 × 720 and 1920 × 1080; a part no entry names stays at the
// layout's coordinates. The placed buttons work, the window is hidden during a camera move, and a press between
// the parts reaches `start_region` (GST-102).
#[test]
fn gst_100b_a_select_window_in_groups_places_each_part_at_three_viewports() {
    let source = groups_source(&format!("[select]\nform = 'groups'\n{GROUPS}"));
    let mut driver = Driver::with_fixture(&source, &[0], "[answers.select]\ndelay = 0.2", None);
    driver.skip();
    driver.frame();
    assert!(driver.window(BAR).visible());
    for ([width, height], expected) in [
        (
            [1024, 768],
            [
                ("start", [472, 722, 552, 758]),
                ("exit", [936, 8, 1016, 44]),
                ("left", [280, 318, 360, 354]),
                ("banner", [343, 96, 680, 116]),
                ("panel", [0, 738, 100, 768]),
                ("panel/tick", [50, 743, 60, 753]),
            ],
        ),
        (
            [1280, 720],
            [
                ("start", [600, 674, 680, 710]),
                ("exit", [1192, 8, 1272, 44]),
                ("left", [360, 297, 440, 333]),
                ("banner", [429, 90, 851, 110]),
                ("panel", [0, 690, 100, 720]),
                ("panel/tick", [50, 695, 60, 705]),
            ],
        ),
        (
            [1920, 1080],
            [
                ("start", [920, 1034, 1000, 1070]),
                ("exit", [1832, 8, 1912, 44]),
                ("left", [560, 454, 640, 490]),
                ("banner", [643, 135, 1276, 155]),
                ("panel", [0, 1050, 100, 1080]),
                ("panel/tick", [50, 1055, 60, 1065]),
            ],
        ),
    ] {
        driver.resize([width as u32, height as u32]);
        assert_eq!(driver.window(BAR).rect(), [0, 0, width, height], "{width}");
        for (path, rect) in expected.into_iter().chain([
            ("panel/mark", [5, 300, 25, 320]),
            // Named by no entry: the layout's own coordinates.
            ("right", [100, 0, 180, 36]),
            ("create", [300, 0, 380, 36]),
            ("delete", [400, 0, 480, 36]),
            ("info_name", [0, 42, 150, 90]),
        ]) {
            assert_eq!(driver.node(BAR, path).rect, rect, "{path} at {width} × {height}");
        }
    }

    driver.resize([1024, 768]);
    driver.click(BAR, "exit");
    assert_eq!(driver.front.state().boxes.last().unwrap().role, "select.exit");
    driver.answer("select.exit", BoxAnswer::No, None);
    assert!(driver.front.state().boxes.is_empty());
    // Between the parts, inside the start region ([204, 192]–[768, 576]): the press starts the character in view.
    assert!(driver.front.state().ui_input_enabled);
    driver.click_at(600, 250);
    assert!(
        !driver.front.state().ui_input_enabled,
        "the press reached start_region"
    );

    // Hidden during a camera move, as the bar is; placed again when the move ends.
    let mut moving = Driver::with_fixture(&source, &[0], "", None);
    moving.skip();
    moving.frame();
    moving.action(ScreenAction::SelectMoveRight);
    assert!(moving.front.select_camera().unwrap().playing());
    assert!(!moving.window(BAR).visible());
    moving.skip();
    moving.frame();
    assert!(moving.window(BAR).visible());
    assert_eq!(moving.node(BAR, "start").rect, [472, 722, 552, 758]);
    moving.skip();
    assert!(moving.front.state().boxes.is_empty(), "Escape does not exit");
}

// GST-100B: a profile without `form = "groups"` keeps the bar: `front.select.groups` alone moves nothing, and every
// rectangle of the select window is the bar's at every viewport size.
#[test]
fn gst_100b_without_the_groups_form_the_select_window_is_placed_as_before() {
    let mut plain = Driver::with_fixture(&groups_source(""), &[0], "", None);
    let mut listed = Driver::with_fixture(&groups_source(&format!("[select]\n{GROUPS}")), &[0], "", None);
    for driver in [&mut plain, &mut listed] {
        driver.skip();
        driver.frame();
        assert!(driver.window(BAR).visible());
    }
    for viewport in [[1024, 768], [1280, 720], [1920, 1080]] {
        plain.resize(viewport);
        listed.resize(viewport);
        assert_eq!(select_rects(&listed), select_rects(&plain), "{viewport:?}");
        assert_ne!(
            plain.window(BAR).rect(),
            [0, 0, viewport[0] as i32, viewport[1] as i32]
        );
    }
}

#[cfg(feature = "gpu")]
/// The textures of GST-100's draw test: a half-transparent black texel and an opaque coloured one.
const SHADE_HALF: &str = "ui/fixture_shade_half.dxt";
#[cfg(feature = "gpu")]
const SHADE_OPAQUE: &str = "ui/fixture_shade_opaque.dxt";
#[cfg(feature = "gpu")]
const HALF: [u8; 4] = [0, 0, 0, 128];
#[cfg(feature = "gpu")]
const OPAQUE: [u8; 4] = [40, 180, 90, 255];
#[cfg(feature = "gpu")]
/// The scene behind the UI pass.
const BEHIND: [u8; 3] = [200, 160, 120];

#[cfg(feature = "gpu")]
/// The select fixture of `form` and `front.select.draws` = `draws`, whose window also shows one image of each shade.
fn shaded_source(form: &str, draws: u8) -> MemorySource {
    let mut fixture = front_source(&format!("[select]\nform = '{form}'\ndraws = {draws}"));
    let mut bar = String::from_utf8(fixture.read("ui/select.cslayout", 1 << 16).unwrap()).unwrap();
    for (index, (id, texture)) in [("shade_half", SHADE_HALF), ("shade_opaque", SHADE_OPAQUE)]
        .into_iter()
        .enumerate()
    {
        let x = 480 + index * 60;
        writeln!(
            bar,
            "[[root.children]]\nkind = 'image'\nid = '{id}'\ntexture = '{texture}'\nuv = [0, 0, 1, 1]\n\
             rect = [{x}, 40, {}, 100]",
            x + 40
        )
        .unwrap();
    }
    fixture.insert("ui/select.cslayout", bar);
    fixture
}

#[cfg(feature = "gpu")]
/// `front`'s UI drawn over a frame of [BEHIND], with the shade textures one texel each, as RGBA pixels at the
/// viewport's size; and the draw list.
fn drawn_over_scene(front: &mut FrontRuntime) -> (Vec<[u8; 4]>, [u32; 2], cs_ui::draw::UiDrawList) {
    use cs_render::{OffscreenTarget, RenderOptions, ui::UiRenderer, ui::UiTextureView, wgpu};

    let mut list = cs_ui::draw::UiDrawList::default();
    front.draw_ui(&mut list);
    let [width, height] = front.ui.windows.viewport();
    let size = cs_platform::window::PixelSize { width, height };
    let gpu = cs_render::GpuDevice::headless().unwrap();
    let options = RenderOptions::default();
    let texel = |rgba: [u8; 4]| {
        let extent = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("shade"),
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
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            extent,
        );
        texture.create_view(&Default::default())
    };
    let (half, opaque) = (texel(HALF), texel(OPAQUE));
    let mut ui = UiRenderer::new(&gpu, options).unwrap();
    let prepared = ui
        .prepare_with_textures(size, &list, |id| match id {
            SHADE_HALF => UiTextureView::View(half.clone()),
            SHADE_OPAQUE => UiTextureView::View(opaque.clone()),
            _ => UiTextureView::Pending,
        })
        .unwrap();
    let mut output = OffscreenTarget::with_device(&gpu, size, options).unwrap();
    let [r, g, b] = BEHIND.map(|channel| f64::from(channel) / 255.0);
    output
        .render_with_ui(
            options
                .color_pipeline
                .decode_clear(cs_render::Color { r, g, b, a: 1.0 }),
            |_| {},
            &prepared,
        )
        .unwrap();
    let pixels = output.read_back().unwrap().rgba.as_chunks::<4>().0.to_vec();
    (pixels, [width, height], list)
}

#[cfg(feature = "gpu")]
/// The pixel at the centre of the first quad drawing `texture`.
fn shade_pixel(
    pixels: &[[u8; 4]],
    [width, _]: [u32; 2],
    list: &cs_ui::draw::UiDrawList,
    texture: &str,
) -> [u8; 4] {
    let quad = list
        .quads
        .iter()
        .find(|quad| quad.texture.asset_id() == Some(texture))
        .unwrap();
    let [l, t, r, b] = quad.rect;
    let (x, y) = (((l + r) / 2.0) as u32, ((t + b) / 2.0) as u32);
    pixels[(y * width + x) as usize]
}

#[cfg(feature = "gpu")]
// GST-100 (Q-2275), T-GST-10: with `front.select.draws` 2 the select window is drawn twice a frame, once just before the
// UI pass and again in its place in it, both alike, in either form: a half-transparent black pixel of the window
// leaves a quarter of the scene behind it (half with one draw), and an opaque one is unchanged.
#[test]
fn gst_100_a_select_window_drawn_twice_leaves_a_quarter_of_the_scene_under_its_half_black() {
    for form in ["bar", "corners"] {
        let mut drawn = Vec::new();
        for draws in [1, 2] {
            let mut driver = Driver::with_fixture(&shaded_source(form, draws), &[0], "", None);
            driver.skip();
            driver.frame();
            assert!(driver.window(BAR).visible(), "{form}");
            drawn.push(drawn_over_scene(&mut driver.front));
        }
        let [(once, size, once_list), (twice, _, twice_list)] = <[_; 2]>::try_from(drawn).unwrap();
        // Once before the UI pass, under every window, then again in its place: the list as drawn once, after a
        // copy of the window's own draws.
        let extra = twice_list.quads.len() - once_list.quads.len();
        assert!(extra > 0, "{form}: the window draws twice");
        assert_eq!(twice_list.quads[extra..], once_list.quads[..], "{form}");
        let copy = &twice_list.quads[..extra];
        assert!(
            once_list.quads.windows(extra).any(|window| window == copy),
            "{form}: the first draw is the window's own"
        );
        for (shade, count) in [(SHADE_HALF, 2), (SHADE_OPAQUE, 2)] {
            let drawn = |list: &cs_ui::draw::UiDrawList| {
                list.quads
                    .iter()
                    .filter(|quad| quad.texture.asset_id() == Some(shade))
                    .count()
            };
            assert_eq!(drawn(&once_list), 1, "{form} {shade}");
            assert_eq!(drawn(&twice_list), count, "{form} {shade}");
        }

        let alpha = f32::from(HALF[3]) / 255.0;
        for (pixels, list, draws) in [(&once, &once_list, 1), (&twice, &twice_list, 2)] {
            let half = shade_pixel(pixels, size, list, SHADE_HALF);
            for channel in 0..3 {
                let expected = f32::from(BEHIND[channel]) * (1.0 - alpha).powi(draws);
                assert!(
                    (f32::from(half[channel]) - expected).abs() <= 2.0,
                    "{form}, {draws} draws: {half:?}, expected {expected} in channel {channel}"
                );
            }
            let opaque = shade_pixel(pixels, size, list, SHADE_OPAQUE);
            assert_eq!(opaque[..3], OPAQUE[..3], "{form}, {draws} draws");
        }
    }
}

// GST-100A: the older select window stays shown during a camera move, and Escape acts as `exit` when no path plays
// (during a path it still ends the path, GST-085). The select bar is hidden during a move and Escape with no path does
// nothing, as before.
#[test]
fn gst_100a_the_older_window_stays_shown_during_moves_and_escape_exits() {
    let mut driver = Driver::with_fixture(&front_source("[select]\nform = 'corners'"), &[0, 1], "", None);
    assert!(driver.front.select_camera().unwrap().playing());
    driver.skip();
    assert!(
        driver.front.state().boxes.is_empty(),
        "Escape during the opening ends it"
    );
    driver.frame();
    driver.action(ScreenAction::SelectMoveRight);
    assert!(driver.front.select_camera().unwrap().playing());
    assert!(driver.window(BAR).visible(), "shown during the move");
    driver.skip();
    assert!(!driver.front.select_camera().unwrap().playing());
    assert!(driver.front.state().boxes.is_empty());
    driver.frame();
    driver.skip();
    assert_eq!(driver.front.state().boxes.last().unwrap().role, "select.exit");

    let mut bar = Driver::new(&[0, 1], "confirm_name", "", None);
    bar.skip();
    bar.frame();
    bar.action(ScreenAction::SelectMoveRight);
    assert!(!bar.window(BAR).visible(), "the bar is hidden during a move");
    bar.skip();
    bar.frame();
    bar.skip();
    assert!(
        bar.front.state().boxes.is_empty(),
        "Escape does nothing in the bar"
    );
}

// GST-092A: with `info` bound, one text shows `front.select.info` (level, class, name) for a used slot and
// `front.select.empty_hint` for an empty one, in place of GST-092's three texts; it stays at the layout's own
// coordinates at every viewport size, in either form.
#[test]
fn gst_092a_one_information_text_names_the_slot_and_stays_at_its_layout_place() {
    for form in ["bar", "corners"] {
        let source = older_source(&format!("[select]\nform = '{form}'\n{INFO_STRINGS}"), "");
        let mut driver = Driver::with_fixture(&source, &[0], "", None);
        driver.skip();
        driver.frame();
        assert_eq!(driver.text(BAR, "text00"), "Lv 7 Artisan Fixture0", "{form}");
        assert_eq!(
            driver.text(BAR, "info_name"),
            "",
            "GST-092's texts are not filled"
        );
        assert!(!driver.node(BAR, "text00").hidden);
        driver.key(NamedKey::ArrowLeft, KeyCode::ArrowLeft);
        driver.frame();
        assert_eq!(driver.front.active_slot(), 2);
        assert_eq!(driver.text(BAR, "text00"), "Empty seat", "{form}");
        for viewport in [[1600, 1200], [800, 600], [1024, 768]] {
            driver.resize(viewport);
            assert_eq!(driver.node(BAR, "text00").rect, INFO, "{form} {viewport:?}");
        }
    }
}

// GST-080B, GST-092A: with `light_on = "hover"` the slot in view is lit only while the cursor is inside `start_region`
// (pixels [204, 192]–[768, 576] at 1024 × 768), no path plays and nothing is chosen; the information text shows only
// while lit.
#[test]
fn gst_080b_the_slot_is_lit_and_its_information_shown_only_while_hovered() {
    let source = older_source(&format!("[select]\n{INFO_STRINGS}"), "light_on = 'hover'");
    let mut driver = Driver::with_fixture(&source, &[0, 1], "", None);
    driver.skip();
    driver.point(100, 100);
    let lit = |driver: &Driver| driver.front.select_camera().unwrap().lit();
    assert!(!lit(&driver));
    assert!(driver.node(BAR, "text00").hidden, "hidden while not lit");
    driver.point(204, 192);
    assert!(lit(&driver));
    assert!(!driver.node(BAR, "text00").hidden);
    assert_eq!(driver.text(BAR, "text00"), "Lv 7 Artisan Fixture0");
    driver.point(768, 400);
    assert!(!lit(&driver), "the right edge is outside");
    driver.point(500, 400);
    assert!(lit(&driver));
    driver.front.queue_action(ScreenAction::SelectMoveRight);
    driver.frame();
    assert!(driver.front.select_camera().unwrap().playing());
    assert!(!lit(&driver), "not lit during a path");
    assert!(driver.node(BAR, "text00").hidden);
    driver.skip();
    driver.frame();
    assert!(lit(&driver));
    assert!(!driver.node(BAR, "text00").hidden);

    // With `light_on = "slot"` the text shows wherever the cursor is.
    let source = older_source(&format!("[select]\n{INFO_STRINGS}"), "");
    let mut slot = Driver::with_fixture(&source, &[0], "", None);
    slot.skip();
    slot.point(100, 100);
    assert!(slot.front.select_camera().unwrap().lit());
    assert!(!slot.node(BAR, "text00").hidden);
}

// GST-080A: `move_sound` plays once each time a `moves` path starts, not for the opening path or a cut. A sound with no
// sound row is not played.
#[test]
fn gst_080a_the_move_sound_plays_when_a_moves_path_starts() {
    let source = older_source("", "move_sound = 7");
    let mut driver = Driver::with_fixture(&source, &[0, 1], "", None);
    assert!(driver.front.select_camera().unwrap().playing());
    driver.skip();
    driver.frame();
    assert_eq!(driver.front.select_move_sounds(), 0, "not for the opening path");
    driver.action(ScreenAction::SelectMoveRight);
    assert_eq!(driver.front.active_slot(), 1);
    assert!(driver.front.select_camera().unwrap().playing());
    assert_eq!(driver.front.select_move_sounds(), 1, "the 0 → 1 path starts");
    driver.skip();
    driver.frame();
    // 1 → 0 and 0 → 2 have no path: the camera cuts.
    driver.action(ScreenAction::SelectMoveLeft);
    driver.action(ScreenAction::SelectMoveLeft);
    assert_eq!(driver.front.active_slot(), 2);
    assert_eq!(driver.front.select_move_sounds(), 1, "not for a cut");
    driver.action(ScreenAction::SelectMoveRight);
    driver.action(ScreenAction::SelectMoveRight);
    assert_eq!(driver.front.active_slot(), 1);
    assert_eq!(driver.front.select_move_sounds(), 2);

    let source = older_source("", "move_sound = 9");
    let mut silent = Driver::with_fixture(&source, &[0, 1], "", None);
    silent.skip();
    silent.frame();
    silent.action(ScreenAction::SelectMoveRight);
    assert!(silent.front.select_camera().unwrap().playing());
    assert_eq!(silent.front.select_move_sounds(), 0, "no sound row");
}
