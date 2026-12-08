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
            "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['strings']",
        )
        .insert(FRONT_FILE, format!("[select]\ndelete = '{delete}'"))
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
        let fixture = source(delete);
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&fixture, &schema, &tables).unwrap();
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
            FrontContent::load(profile, &fixture),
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
