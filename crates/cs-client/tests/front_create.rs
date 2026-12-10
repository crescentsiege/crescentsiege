//! GST-110 to GST-123 with synthetic profile data and the in-process stub.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use cs_client::front::{
    FrontOptions, FrontRuntime, Screen, ScreenAction, SessionPort,
    messages::{ClientMessage, Credential, SessionRole, StatPoints},
    roles::FrontContent,
    session::{SessionError, SessionEvent},
    stub::{StubConfig, StubPort},
};
use cs_engine::{clock::FrameClock, frame::FrameLoop};
use cs_formats::{
    layout::{self, ButtonMode, Entry, Font, Layout, LayoutNode, NodeKind, Rect, Text},
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, KeyLocation, LogicalKey, MouseButton,
    NamedKey, PhysicalKey, TextEvent,
};
use cs_profile::{
    MemorySource, Profile,
    engine::{engine_tables, profile_schema},
};
use cs_ui::{
    BoxAnswer, NodeId,
    controls::ControlState,
    tree::{UiNode, UiTree},
};

const CREATE: &str = "character_create";
const SELECT: &str = "character_select";
const BASIC: u16 = 10;
const SPECIAL: u16 = 20;
const FOREIGN: u16 = 30;
const GUARD: u16 = 90;
const FOCUS: u16 = 11;
const CRAFT: u16 = 21;

fn fixture(settings: &str) -> MemorySource {
    let mut source = cs_testdata::front::login::source(true, false).unwrap();
    source.insert(
        cs_profile::MANIFEST_ID,
        "name = 'test-create'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['strings']",
    );
    source.insert(
        "profile/front/front.toml",
        format!("nation_select = 'never'\n{settings}"),
    );
    source.insert(
        "profile/ui/windows.toml",
        "
        [character_create]
        layout = 'ui/create.cslayout'
        place = 'full_viewport'
        [message_box]
        layout = 'ui/message.cslayout'
    ",
    );
    source.insert(
        "profile/ui/screens.toml",
        "
        [character_create]
        'race_button.{race}' = 'races/species_{race}'
    ",
    );
    source.insert("profile/strings.toml", "[name]\nmax_bytes = 12\nforbidden = '!'");
    source.insert(
        "strings/en/ui.toml",
        r#"
        "ui.nation" = "Welcome"
        "ui.race" = "Choose a race"
        "ui.basic" = "Basic class"
        "ui.special" = "Special class"
        "ui.guard" = "Guard class"
        "ui.focus" = "Focus help"
    "#,
    );
    source.insert("ui/create.cslayout", layout::write(&create_layout()).unwrap());

    let schema = engine_tables().unwrap();
    let mut table = |name, rows: Vec<RowInput<()>>| {
        let mut builder = TableBuilder::new(schema.get(name).unwrap());
        for row in rows {
            assert!(builder.push_row(row));
        }
        source.insert(
            format!("tables/{name}.cstbl"),
            builder.finish(&NoResolver).unwrap().bytes(),
        );
    };
    table(
        "nations",
        vec![
            RowInput::new(())
                .with("id", 1_u8)
                .with("name", "ui.nation")
                .with("create_text", "ui.nation"),
            RowInput::new(()).with("id", 2_u8).with("name", "ui.nation"),
        ],
    );
    table(
        "looks",
        (1_u32..=2)
            .map(|id| {
                RowInput::new(())
                    .with("id", id)
                    .with("character", format!("looks/{id}.cschr"))
            })
            .collect(),
    );
    table(
        "races",
        [7_u16, 8, 9]
            .into_iter()
            .map(|id| {
                RowInput::new(())
                    .with("id", id)
                    .with("nation", if id == 9 { 2_u8 } else { 1 })
                    .with("name", "ui.race")
                    .with("help", "ui.race")
                    .with("default_class", BASIC)
                    .with("looks", 1_u32)
                    .with("face_count", if id == 8 { 1_u8 } else { 3 })
                    .with("hair_count", if id == 8 { 0_u8 } else { 2 })
            })
            .collect(),
    );
    let class = |id, slot, help| {
        RowInput::new(())
            .with("id", id)
            .with("create_slot", slot)
            .with("name", help)
            .with("help", help)
    };
    table(
        "classes",
        vec![
            class(BASIC, 1_u8, "ui.basic").with("favoured", vec![FOCUS]),
            class(SPECIAL, 1_u8, "ui.special")
                .with("nation", 1_u8)
                .with("favoured", vec![GUARD]),
            class(FOREIGN, 2_u8, "ui.special").with("nation", 2_u8),
            class(GUARD, 3_u8, "ui.guard").with("favoured", vec![CRAFT]),
        ],
    );
    table(
        "creation_stats",
        [(FOCUS, 2_u8, "focus"), (GUARD, 0, "guard"), (CRAFT, 1, "craft")]
            .into_iter()
            .map(|(id, order, key)| {
                RowInput::new(())
                    .with("id", id)
                    .with("order", order)
                    .with("ui_key", key)
                    .with("name", "ui.focus")
                    .with("help", "ui.focus")
            })
            .collect(),
    );
    table(
        "creation",
        [
            (1_u32, 7_u16, BASIC, [30, 40, 50]),
            (2, 7, SPECIAL, [10, 20, 30]),
            (3, 8, BASIC, [10, 20, 30]),
            (4, 8, GUARD, [11, 21, 31]),
            (5, 9, BASIC, [10, 20, 30]),
        ]
        .into_iter()
        .map(|(id, race, class, base): (_, _, _, [i32; 3])| {
            let row = RowInput::new(())
                .with("id", id)
                .with("race", race)
                .with("class", class)
                .with("base", base.to_vec())
                .with("points", 2_u16)
                .with("right_hand", if id == 1 { 1001_u32 } else { 0 })
                .with("left_hand", 0_u32)
                .with("parts", if id == 1 { vec![9001_u32, 9002] } else { Vec::new() });
            if class == SPECIAL {
                row.with("looks", 2_u32)
            } else {
                row
            }
        })
        .collect(),
    );
    source
}

fn node(id: &str, rect: Rect, kind: NodeKind) -> LayoutNode {
    LayoutNode {
        id: id.to_owned(),
        rect,
        kind,
        drag: None,
        role: 0,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: Vec::new(),
    }
}

fn group(id: &str, rect: Rect, children: Vec<LayoutNode>) -> LayoutNode {
    LayoutNode {
        children,
        ..node(id, rect, NodeKind::Window { styles: vec![] })
    }
}

fn button(id: &str, rect: Rect) -> LayoutNode {
    let [l, t, r, b] = rect;
    node(
        id,
        rect,
        NodeKind::Button {
            mode: Default::default(),
            hit: Some([l + 1, t + 1, r - 1, b - 1]),
        },
    )
}

fn radio_button(id: &str, rect: Rect) -> LayoutNode {
    let mut node = button(id, rect);
    if let NodeKind::Button { mode, .. } = &mut node.kind {
        *mode = ButtonMode::Toggle;
    }
    node
}

fn text() -> Text {
    Text {
        font: Font {
            role: "ui".into(),
            size: 10.0,
            bold: false,
            italic: false,
        },
        colour: 0xff_c0d0e0,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    }
}

fn create_layout() -> Layout {
    let mut classes = Vec::new();
    for slot in 1..=3 {
        let rect = [20, 20 * slot, 100, 20 * slot + 15];
        classes.push(radio_button(&format!("class_{slot}"), rect));
        classes.push(node(
            &format!("class_{slot}_off"),
            rect,
            NodeKind::Image {
                texture: None,
                uv: [0.0, 0.0, 1.0, 1.0],
                animated: false,
                fps: 0.0,
            },
        ));
    }
    for (index, key) in ["guard", "craft", "focus"].into_iter().enumerate() {
        let top = 95 + index as i32 * 30;
        classes.extend([
            node(
                &format!("stat_{key}"),
                [100, top, 140, top + 20],
                NodeKind::Text(text()),
            ),
            node(
                &format!("stat_{key}_plain"),
                [50, top, 100, top + 20],
                NodeKind::Static,
            ),
            node(
                &format!("stat_{key}_favoured"),
                [50, top, 100, top + 20],
                NodeKind::Static,
            ),
            node(
                &format!("stat_{key}_area"),
                [50, top, 100, top + 20],
                NodeKind::Area {
                    area_kind: layout::AreaKind::Number(0),
                },
            ),
            button(&format!("stat_{key}_up"), [140, top, 160, top + 20]),
            button(&format!("stat_{key}_down"), [160, top, 180, top + 20]),
        ]);
    }
    classes.push(node("points", [90, 185, 130, 205], NodeKind::Text(text())));
    for (index, name) in ["face_prev", "face_next", "hair_prev", "hair_next"]
        .into_iter()
        .enumerate()
    {
        let left = 30 + index as i32 * 25;
        classes.push(button(name, [left, 210, left + 24, 230]));
    }
    Layout {
        format: layout::FORMAT_VERSION,
        design_size: [1024, 768],
        root: group(
            "root",
            [0, 0, 1024, 768],
            vec![
                group(
                    "races",
                    [20, 20, 260, 265],
                    vec![
                        radio_button("species_7", [22, 20, 80, 40]),
                        radio_button("species_8", [22, 50, 80, 70]),
                        radio_button("species_9", [22, 80, 80, 100]),
                        node("description", [20, 110, 210, 150], NodeKind::Text(text())),
                        button("create", [20, 160, 110, 190]),
                        button("cancel", [120, 160, 210, 190]),
                    ],
                ),
                group("classes", [790, 25, 1010, 285], classes),
                group(
                    "name",
                    [390, 660, 625, 730],
                    vec![node(
                        "name",
                        [15, 15, 215, 55],
                        NodeKind::Entry(Entry {
                            text: text(),
                            password: false,
                            digits: false,
                            multi_line: false,
                            auto_scroll: false,
                            replace_on_first_key: false,
                            max_bytes: 200,
                        }),
                    )],
                ),
            ],
        ),
    }
}

#[derive(Clone, Default)]
struct Requests(Arc<Mutex<Vec<ClientMessage>>>);

struct RecordingPort {
    stub: StubPort,
    requests: Requests,
}

impl SessionPort for RecordingPort {
    fn advance(&mut self, now: f64) {
        self.stub.advance(now);
    }

    fn connect(&mut self, role: SessionRole, host: &str, port: u16) -> Result<(), SessionError> {
        self.stub.connect(role, host, port)
    }

    fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError> {
        if matches!(message, ClientMessage::CreateCharacter { .. }) {
            assert_eq!(role, SessionRole::World);
            self.requests.0.lock().unwrap().push(message.clone());
        }
        self.stub.send(role, message)
    }

    fn close(&mut self, role: SessionRole) {
        self.stub.close(role);
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.stub.poll()
    }
}

struct Driver {
    front: FrontRuntime,
    clock: FrameLoop,
    requests: Requests,
}

impl Driver {
    fn new(settings: &str, answer: &str, rate: f64) -> Self {
        let stub = cs_testdata::front::login::stub(
            "",
            &format!("[answers.create]\nresult = '{answer}'\ndelay = 0.1",),
        );
        Self::with_source(&fixture(settings), &stub, rate)
    }

    fn with_source(source: &dyn cs_profile::ProfileSource, stub: &str, rate: f64) -> Self {
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(source, &schema, &tables).unwrap();
        let mut options = FrontOptions::default();
        options.startup.developer = true;
        let requests = Requests::default();
        let port = RecordingPort {
            stub: StubConfig::parse(stub.as_bytes())
                .unwrap()
                .into_port(3, "|")
                .unwrap(),
            requests: requests.clone(),
        };
        let mut driver = Self {
            front: FrontRuntime::new(
                options,
                Profile::defaults(&schema, &tables),
                FrontContent::load(profile, source),
                Box::new(port),
            )
            .unwrap(),
            clock: FrameLoop::new(
                FrameClock::new(
                    Duration::from_millis(100),
                    Some(rate.recip().to_string().parse().unwrap()),
                ),
                true,
            ),
            requests,
        };
        driver.until(|front| front.screen() == Screen::Login);
        driver.act(ScreenAction::LoginSubmit {
            account: Credential(cs_testdata::front::login::ACCOUNT.into()),
            password: Credential(cs_testdata::front::login::PASSWORD.into()),
        });
        driver.until(|front| !front.worlds().is_empty());
        driver.act(ScreenAction::WorldListConnect { world: 1 });
        driver.until(|front| front.screen() == Screen::CharacterSelect && front.state().ui_input_enabled);
        driver
    }

    fn frame(&mut self) {
        self.clock.run(&mut self.front);
    }

    fn until(&mut self, done: impl Fn(&FrontRuntime) -> bool) {
        for _ in 0..200 {
            if done(&self.front) {
                return;
            }
            self.frame();
        }
        assert!(done(&self.front), "{:?}", self.front.state());
    }

    fn act(&mut self, action: ScreenAction) {
        self.front.queue_action(action);
        self.frame();
    }

    fn tree(&self) -> &UiTree {
        let windows = &self.front.ui.windows;
        &windows
            .window(windows.named_window(CREATE).unwrap())
            .unwrap()
            .tree
    }

    fn id(&self, path: &str) -> NodeId {
        self.tree().find(path.split('/')).unwrap()
    }

    fn node(&self, path: &str) -> &UiNode {
        self.tree().node(self.id(path)).unwrap()
    }

    fn visible(&self, path: &str) -> bool {
        self.tree().is_visible(self.id(path))
    }

    fn checked(&self, path: &str) -> bool {
        let ControlState::Button(button) = &self.node(path).control else {
            panic!("missing button")
        };
        button.checked()
    }

    fn text(&self, path: &str) -> &str {
        self.node(path).text.as_deref().unwrap()
    }

    fn centre(&self, path: &str) -> CursorPosition {
        let [l, t, r, b] = self.node(path).rect;
        CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        }
    }

    fn hover(&mut self, path: &str) {
        self.point(self.centre(path));
    }

    fn point(&mut self, cursor: CursorPosition) {
        self.front.queue_input(InputEvent::CursorMoved(cursor));
        self.frame();
    }

    fn click(&mut self, path: &str) {
        let position = self.centre(path);
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::MouseButton {
                button: MouseButton::Left,
                state,
                position,
                synthetic: false,
            });
            self.frame();
        }
    }

    fn key(&mut self, logical: NamedKey, physical: KeyCode) {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(physical),
                logical: LogicalKey::Named(logical),
                location: KeyLocation::Standard,
                state,
                repeat: false,
                synthetic: false,
            }));
        }
        self.frame();
    }

    fn window_shown(&self, name: &str) -> bool {
        self.front
            .state()
            .visible_windows
            .iter()
            .any(|window| window == name)
    }

    fn role(&self) -> String {
        self.front.state().boxes.last().unwrap().role.clone()
    }

    fn message_colour(&self) -> u32 {
        let NodeKind::Text(text) = &self.node("races/description").kind else {
            panic!("missing description")
        };
        text.colour
    }
}

#[test]
fn t_gst_11_slide_matches_each_frame_at_30_and_144_fps() {
    for rate in [30.0, 144.0] {
        let mut driver = Driver::new(
            r#"
[create.slide]
groups = [
    { group = 'race_group', from = 'left', margin = 24, pace = 'own' },
    { group = 'class_group', from = 'right', margin = 46, pace = 'own' },
    { group = 'name_group', from = 'bottom', margin = 32, pace = 'with:class_group' },
]
"#,
            "ok",
            rate,
        );
        assert!(driver.front.dispatch(ScreenAction::SelectCreate));
        assert_eq!(driver.node("races").rect[0], -240);
        assert_eq!(driver.node("races").rect[1], 493);
        assert_eq!(driver.node("classes").rect[0], 1024);
        assert_eq!(driver.node("classes").rect[1], 478);
        assert_eq!(driver.node("name").rect[0], 394);
        assert_eq!(driver.node("name").rect[1], 768);
        let name = driver.id("name/name");
        assert_eq!(driver.tree().focused_entry(), Some(name));
        assert!(!driver.window_shown(SELECT));

        let mut c = 0.0_f32;
        let mut stopped_at = None;
        for frame in 1..=215 {
            driver.frame();
            if stopped_at.is_none() {
                c += 2.0_f32.max(((240.0 - c) / 240.0) * (driver.front.front_time().dt * 1300.0));
                if c.floor() >= 264.0 {
                    stopped_at = Some(frame);
                }
            }
            for (path, axis, expected) in [
                ("races", 0, c.floor().min(264.0) as i32 - 240),
                ("classes", 0, 1024 - c.floor().min(266.0) as i32),
                ("name", 1, 768 - (102.0 * c / 266.0).floor().min(102.0) as i32),
            ] {
                assert_eq!(
                    driver.node(path).rect[axis],
                    expected,
                    "{path} at {rate} Hz, frame {frame}"
                );
            }
            assert_eq!(driver.tree().focused_entry(), Some(name));
            assert_eq!(driver.node("races").rect[1], 493);
            assert_eq!(driver.node("classes").rect[1], 478);
            assert_eq!(driver.node("name").rect[0], 394);
            let outside = CursorPosition { x: 512.0, y: 395.0 };
            assert!(driver.tree().hit_root(outside));
        }
        assert!(stopped_at.is_some_and(|frame| frame < 215));
        assert!(matches!(driver.node("classes").rect[0], 759 | 760));
        assert_eq!(driver.node("name").rect[1], 667);
    }
}

#[cfg(feature = "dev")]
const CAPTURE_SLIDE: &str = r#"
[create.slide]
groups = [
    { group = 'race_group', from = 'left', margin = 24, pace = 'own' },
    { group = 'class_group', from = 'right', margin = 46, pace = 'own' },
    { group = 'name_group', from = 'bottom', margin = 32, pace = 'with:class_group' },
]
"#;

#[cfg(all(feature = "dev", feature = "gpu"))]
#[test]
fn t_ref_01_t_gst_16_create_screenshot_replays_actions_and_sequence_holds_state() {
    use std::{ffi::OsString, fs, process::ExitCode};

    use cs_engine::capture::images;
    use cs_profile::ProfileSource;
    use cs_testdata::front::{captures, login};

    let temp = tempfile::tempdir().unwrap();
    let content = temp.path().join("content");
    captures::write_content(&content).unwrap();
    fs::remove_file(content.join("profile/front/splash.toml")).unwrap();
    let mut source = fixture(CAPTURE_SLIDE);
    let mut layout = create_layout();
    let marker = |asset: &str, role| LayoutNode {
        role,
        ..node(
            asset,
            [0, 0, 4, 4],
            NodeKind::Image {
                texture: Some(format!("textures/{asset}.ktx2")),
                uv: [0.0, 0.0, 1.0, 1.0],
                animated: false,
                fps: 0.0,
            },
        )
    };
    for group in &mut layout.root.children {
        for child in &mut group.children {
            if matches!(child.id.as_str(), "species_7" | "class_1") {
                child.children = vec![marker("login", 0), marker("logo", 1)];
            }
        }
        group.children.push(marker("login", 0));
    }
    source.insert("ui/create.cslayout", layout::write(&layout).unwrap());
    for id in source.list("").unwrap() {
        let path = content.join(&id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, source.read(&id, usize::MAX).unwrap()).unwrap();
    }

    let actions = format!(
        r#"
[front.stub]
{}
[[front.actions]]
wait = 0.3
action = 'login.submit'
args = {{ account = '{}', password = '{}' }}
[[front.actions]]
wait = 1
action = 'world_list.connect'
args = {{ world = 0 }}
[[front.actions]]
wait = 1
action = 'select.create'
[[front.actions]]
wait = 3
action = 'create.choose_race'
args = {{ race = 7 }}
[[front.actions]]
wait = 0.1
action = 'create.choose_class'
args = {{ class = {SPECIAL} }}
input = 'click 780,502'
[[front.actions]]
wait = 0.1
action = 'create.spend_point'
args = {{ stat = {GUARD} }}
"#,
        login::stub("", ""),
        login::ACCOUNT,
        login::PASSWORD,
    );
    // The class click reaches its leftmost hit pixel only with the live counter set to 265.
    for (recording, file, button_color) in [
        (
            "kind = 'screenshot'\nviewport = { width = 1024, height = 768 }\n[front]\n\
             at = { event = 'window:character_create', dt = 4 }\n\
             state = { create_slide = { lead_x = 24, counter = 265 } }",
            "image.png",
            captures::LOGO,
        ),
        (
            "kind = 'sequence'\nviewport = { width = 1024, height = 768 }\n\
             [[frames]]\nfile = 'held.png'\nt = 40\n\
             state = { create_slide = { lead_x = 24, counter = 265 } }\n[front]",
            "held.png",
            captures::LOGIN,
        ),
    ] {
        let manifest = temp.path().join("capture.toml");
        fs::write(&manifest, format!("{recording}\n{actions}")).unwrap();
        let out = temp.path().join(file).with_extension("report");
        let args = [
            OsString::from("--capture"),
            manifest.into_os_string(),
            OsString::from("--content"),
            content.clone().into_os_string(),
            OsString::from("--report"),
            out.clone().into_os_string(),
            OsString::from("--dev"),
        ];
        assert_eq!(cs_client::capture::command(&args), Some(ExitCode::SUCCESS));
        let (image, _) = images::read_png(&out.join(file)).unwrap();
        for (x, y, color) in [
            (24, 493, captures::LOGIN),
            (759, 478, captures::LOGIN),
            (394, 667, captures::LOGIN),
            (47, 514, button_color),
            (780, 500, button_color),
        ] {
            let pixel = (1024 * y + x) * 4;
            assert_eq!(image.rgba[pixel..pixel + 4], color, "{file} at ({x}, {y})");
        }
    }
}

#[cfg(feature = "dev")]
#[test]
fn t_ref_01_create_slide_counter_holds_the_draw_and_restores_live_geometry() {
    use cs_engine::capture::front::State;
    use cs_ui::draw::{UiDrawList, UiTexture};

    let mut driver = Driver::new(CAPTURE_SLIDE, "ok", 30.0);
    assert!(driver.front.dispatch(ScreenAction::SelectCreate));
    let originals = ["races", "classes", "name"].map(|path| driver.node(path).rect);
    let window = driver.front.ui.windows.named_window(CREATE).unwrap();
    for group in ["races", "classes", "name"] {
        let asset = format!("ui/marker-{group}.ktx2");
        let parent = driver.id(group);
        driver
            .front
            .ui
            .windows
            .window_mut(window)
            .unwrap()
            .tree
            .append_layout(
                parent,
                &node(
                    "marker",
                    [0, 0, 4, 4],
                    NodeKind::Image {
                        texture: Some(asset),
                        uv: [0.0, 0.0, 4.0, 4.0],
                        animated: false,
                        fps: 0.0,
                    },
                ),
            )
            .unwrap();
    }

    for (state, expected) in [
        (
            "create_slide = { lead_x = 24, counter = 265 }",
            [24.0, 759.0, 667.0],
        ),
        ("create_slide = { lead_x = 24 }", [24.0, 760.0, 667.0]),
        ("create_slide = { lead_x = -140 }", [-140.0, 924.0, 730.0]),
    ] {
        let State::CreateSlide { lead_x, counter } = toml::from_str(state).unwrap() else {
            unreachable!()
        };
        let mut list = UiDrawList::default();
        driver
            .front
            .draw_held_create_slide(lead_x, counter, &mut list)
            .unwrap();
        for (group, axis, coordinate) in [
            ("races", 0, expected[0]),
            ("classes", 0, expected[1]),
            ("name", 1, expected[2]),
        ] {
            let asset = UiTexture::Asset(format!("ui/marker-{group}.ktx2"));
            let quad = list.quads.iter().find(|quad| quad.texture == asset).unwrap();
            assert_eq!(quad.rect[axis], coordinate);
        }
        assert_eq!(
            ["races", "classes", "name"].map(|path| driver.node(path).rect),
            originals
        );
    }
}

#[test]
fn t_gst_11_create_slide_cross_margin_is_per_group() {
    let mut driver = Driver::new(
        r#"
[create.slide]
groups = [
    { group = 'race_group', from = 'left', margin = 50, cross_margin = -7, pace = 'own' },
    { group = 'class_group', from = 'right', margin = 50, cross_margin = 61, pace = 'own' },
    { group = 'name_group', from = 'bottom', margin = 30, cross_margin = 4096, pace = 'with:class_group' },
]
"#,
        "ok",
        60.0,
    );
    driver.front.resize_ui([1000, 701], Default::default());
    assert!(driver.front.dispatch(ScreenAction::SelectCreate));
    for _ in 0..150 {
        assert_eq!(driver.node("races").rect[1], 463);
        assert_eq!(driver.node("classes").rect[1], 380);
        assert_eq!(driver.node("name").rect[0], 382);
        driver.frame();
    }
    assert_eq!(driver.node("name").rect[1], 601);
}

#[test]
fn t_gst_11_creation_controls_follow_tables_and_the_pointer() {
    let assert_plain_stats = |driver: &Driver| {
        for key in ["guard", "craft", "focus"] {
            assert!(driver.visible(&format!("classes/stat_{key}_plain")));
            assert!(!driver.visible(&format!("classes/stat_{key}_favoured")));
        }
    };
    let mut driver = Driver::new("[create]\nhelp_colour = 0xff00aa22", "ok", 30.0);
    driver.act(ScreenAction::SelectCreate);
    for _ in 0..90 {
        driver.frame();
    }
    assert_eq!(driver.text("races/description"), "Welcome");
    assert_eq!(driver.text("classes/stat_focus"), "");
    assert_eq!(driver.text("classes/points"), "");
    assert_plain_stats(&driver);
    assert!(driver.visible("classes/class_2"));
    driver.click("classes/class_1");
    assert!(!driver.checked("classes/class_1"));
    assert!(!driver.visible("races/species_9"));
    assert!(!driver.front.dispatch(ScreenAction::CreateChooseRace { race: 9 }));
    driver.hover("races/species_7");
    assert_eq!(driver.text("races/description"), "Choose a race");
    assert_eq!(driver.message_colour(), 0xff00aa22);
    driver.click("races/species_7");
    assert!(driver.checked("races/species_7"));
    assert!(driver.visible("classes/class_1"));
    driver.hover("classes/class_3_off");
    assert_eq!(driver.text("races/description"), "Guard class");
    driver.point(CursorPosition { x: 500.0, y: 300.0 });
    assert_eq!(driver.text("races/description"), "Choose a race");
    assert_eq!(driver.message_colour(), 0xff00aa22);
    assert!(!driver.visible("classes/class_2"));
    assert!(driver.visible("classes/class_2_off"));
    assert!(driver.visible("classes/class_3_off"));
    assert_plain_stats(&driver);
    assert_eq!(driver.text("classes/stat_focus"), "50");
    driver.hover("classes/stat_guard_area");
    assert_eq!(driver.text("races/description"), "Focus help");
    assert_eq!(driver.message_colour(), 0xff00aa22);
    driver.click("classes/stat_guard_down");
    assert_eq!(driver.text("classes/stat_guard"), "30");
    for _ in 0..3 {
        driver.click("classes/stat_guard_up");
    }
    assert_eq!(driver.text("classes/stat_guard"), "32");
    assert_eq!(driver.text("classes/points"), "0");
    driver.click("classes/stat_guard_down");
    assert_eq!(driver.text("classes/points"), "1");
    driver.hover("classes/class_1");
    assert_eq!(driver.text("races/description"), "Special class");
    driver.click("classes/class_1");
    assert!(driver.checked("classes/class_1"));
    assert_eq!(driver.text("classes/stat_guard"), "10");
    assert_eq!(driver.text("classes/points"), "2");
    assert!(driver.visible("classes/stat_guard_favoured"));
    assert!(!driver.visible("classes/stat_guard_plain"));
    assert!(driver.visible("classes/stat_focus_plain"));
    driver.point(CursorPosition { x: 500.0, y: 300.0 });
    assert_eq!(driver.text("races/description"), "Special class");
    assert_eq!(driver.message_colour(), 0xff00aa22);

    driver.click("races/species_8");
    assert!(!driver.checked("races/species_7"));
    assert!(driver.checked("races/species_8"));
    assert!(!driver.visible("classes/class_1"));
    assert!(driver.visible("classes/class_3"));
    assert!(!driver.checked("classes/class_3"));
    assert_plain_stats(&driver);
    assert_eq!(driver.text("classes/stat_focus"), "30");
    assert_eq!(driver.text("classes/points"), "2");
    driver.click("classes/class_3");
    assert!(driver.checked("classes/class_3"));
    assert!(driver.visible("classes/stat_craft_favoured"));

    driver
        .front
        .queue_input(InputEvent::Text(TextEvent::Chars("Scribe".into())));
    driver.frame();
    assert_eq!(driver.text("name/name"), "Scribe");
    driver.key(NamedKey::Escape, KeyCode::Escape);
    assert!(driver.window_shown(SELECT));
    assert!(!driver.window_shown(CREATE));
    assert!(driver.front.dispatch(ScreenAction::SelectCreate));
    assert_eq!(driver.text("name/name"), "");
    assert_eq!(driver.text("races/description"), "Welcome");
    assert_eq!(driver.node("races").rect[0], -240);
}

#[test]
fn t_gst_11_description_is_empty_for_a_null_nation_text_and_prioritizes_overlap() {
    let tables = engine_tables().unwrap();
    let mut nations = TableBuilder::new(tables.get("nations").unwrap());
    for id in 1_u8..=2 {
        assert!(nations.push_row(RowInput::new(()).with("id", id).with("name", "ui.nation")));
    }
    let source = fixture("").with(
        "tables/nations.cstbl",
        nations.finish(&NoResolver).unwrap().bytes(),
    );
    let mut driver = Driver::with_source(&source, &cs_testdata::front::login::stub("", ""), 60.0);
    driver.act(ScreenAction::SelectCreate);
    for _ in 0..160 {
        driver.frame();
    }
    assert_eq!(driver.text("races/description"), "");
    assert_eq!(driver.message_colour(), 0xffff_ff00);
    let [race, class, stat] =
        ["races/species_7", "classes/class_3", "classes/stat_guard_area"].map(|path| driver.id(path));
    let window = driver.front.ui.windows.named_window(CREATE).unwrap();
    let tree = &mut driver.front.ui.windows.window_mut(window).unwrap().tree;
    for id in [race, class, stat] {
        tree.node_mut(id).unwrap().hit = Some([300, 325, 325, 350]);
    }
    let overlap = CursorPosition { x: 310.0, y: 335.0 };
    driver.point(overlap);
    assert_eq!(driver.text("races/description"), "Choose a race");
    driver
        .front
        .ui
        .windows
        .window_mut(window)
        .unwrap()
        .tree
        .set_hidden(race, true);
    driver.frame();
    assert_eq!(driver.text("races/description"), "Guard class");
    driver
        .front
        .ui
        .windows
        .window_mut(window)
        .unwrap()
        .tree
        .set_hidden(class, true);
    driver.frame();
    assert_eq!(driver.text("races/description"), "Focus help");
}

#[test]
fn t_gst_12_first_failed_check_follows_the_profile_order() {
    let mut driver = Driver::new("", "ok", 30.0);
    driver.act(ScreenAction::SelectCreate);
    for (name, race, class, check) in [
        ("", 0, 0, "name_empty"),
        ("NameTooLong!23", 0, 0, "name_length"),
        ("Guest!", 0, 0, "name_charset"),
        ("Guest", 0, 0, "race_unset"),
        ("Guest", 7, 0, "class_unset"),
        ("Guest", 7, SPECIAL, "points_left"),
    ] {
        driver.act(ScreenAction::CreateSet {
            race,
            class,
            face: 0,
            hair: 0,
            points: Vec::new(),
            name: name.into(),
        });
        driver.act(ScreenAction::CreateSubmit);
        assert_eq!(driver.role(), format!("create.{check}"));
        assert_eq!(
            driver.front.state().boxes.last().unwrap().behaviour,
            cs_profile::engine::front::MessageBehaviour::None,
        );
        assert!(driver.front.state().ui_input_enabled);
        driver.act(ScreenAction::BoxAnswer {
            role: format!("create.{check}"),
            answer: BoxAnswer::Ok,
            text: None,
        });
        assert!(driver.front.state().boxes.is_empty());
    }
    assert!(driver.requests.0.lock().unwrap().is_empty());

    for (checks, name, expected) in [
        (
            "'name_forbidden','name_charset','name_length'",
            "NameTooLong!23",
            "name_forbidden",
        ),
        (
            "'name_charset','name_forbidden','name_length'",
            "NameTooLong!23",
            "name_charset",
        ),
        (
            "'name_length','name_charset','name_forbidden'",
            "NameTooLong!23",
            "name_length",
        ),
        ("'name_charset','name_empty'", "", "name_empty"),
        ("'points_left','class_unset'", "Guest", "points_left"),
    ] {
        let mut driver = Driver::new(&format!("[create]\nchecks = [{checks}]"), "ok", 30.0);
        driver.act(ScreenAction::SelectCreate);
        driver.act(ScreenAction::CreateChooseRace { race: 7 });
        driver.act(ScreenAction::CreateSetName { name: name.into() });
        driver.act(ScreenAction::CreateSubmit);
        assert_eq!(driver.role(), format!("create.{expected}"));
        assert!(driver.requests.0.lock().unwrap().is_empty());
    }
}

#[test]
fn t_gst_12_request_and_each_stub_result() {
    for result in [
        "ok",
        "name_taken",
        "name_invalid",
        "slot_used",
        "not_allowed",
        "other",
    ] {
        let mut driver = Driver::new("", result, 30.0);
        driver.act(ScreenAction::SelectCreate);
        driver.act(ScreenAction::CreateChooseRace { race: 7 });
        driver.act(ScreenAction::CreateChooseClass { class: SPECIAL });
        driver.act(ScreenAction::CreatePreviousFace);
        driver.act(ScreenAction::CreatePreviousHair);
        for _ in 0..4 {
            driver.act(ScreenAction::CreateNextFace);
            driver.act(ScreenAction::CreateNextHair);
        }
        driver.act(ScreenAction::CreateChooseRace { race: 8 });
        driver.act(ScreenAction::CreateNextHair);
        driver.act(ScreenAction::CreateChooseRace { race: 7 });
        driver.act(ScreenAction::CreateChooseClass { class: SPECIAL });
        // The second race clamps face to zero; switching race or class resets hair.
        driver.act(ScreenAction::CreateNextFace);
        driver.act(ScreenAction::CreateNextHair);
        driver.act(ScreenAction::CreateChooseClass { class: SPECIAL });
        driver.act(ScreenAction::CreateNextHair);
        for _ in 0..4 {
            driver.act(ScreenAction::CreateNextFace);
            driver.act(ScreenAction::CreateNextHair);
        }
        assert!(
            !driver
                .front
                .dispatch(ScreenAction::CreateSpendPoint { stat: 200 })
        );
        driver.act(ScreenAction::CreateSpendPoint { stat: FOCUS });
        driver.act(ScreenAction::CreateSpendPoint { stat: GUARD });
        driver
            .front
            .queue_input(InputEvent::Text(TextEvent::Chars("Scribe".into())));
        driver.frame();
        driver.key(NamedKey::Enter, KeyCode::Enter);
        assert!(!driver.front.state().ui_input_enabled);
        assert!(!driver.front.dispatch(ScreenAction::CreateCancel));
        assert!(!driver.front.dispatch(ScreenAction::CreateSubmit));
        assert_eq!(
            *driver.requests.0.lock().unwrap(),
            [ClientMessage::CreateCharacter {
                slot: 0,
                name: "Scribe".into(),
                nation: 1,
                race: 7,
                class: SPECIAL,
                appearance: vec![2, 1],
                stats: vec![
                    StatPoints { id: GUARD, points: 1 },
                    StatPoints { id: CRAFT, points: 0 },
                    StatPoints { id: FOCUS, points: 1 },
                ],
            }]
        );

        driver.until(|front| front.state().ui_input_enabled);
        if result == "ok" {
            assert!(!driver.window_shown(CREATE));
            assert!(driver.window_shown(SELECT));
            let state = driver.front.state();
            let summary = state.slots[0].as_ref().unwrap();
            assert_eq!(&summary.name, "Scribe");
            assert_eq!(&summary.appearance, &[2, 1]);
        } else {
            let role = if result == "other" {
                "create.refused".into()
            } else {
                format!("create.{result}")
            };
            assert_eq!(driver.role(), role);
            assert!(driver.window_shown(CREATE));
            assert!(!driver.window_shown(SELECT));
            driver.act(ScreenAction::BoxAnswer {
                role,
                answer: BoxAnswer::Ok,
                text: None,
            });
            assert_eq!(driver.text("name/name"), "Scribe");
            assert_eq!(driver.tree().focused_entry(), Some(driver.id("name/name")));
            assert!(driver.front.state().slots[0].is_none());
        }
    }
}

#[cfg(all(feature = "dev", feature = "gpu"))]
#[test]
fn t_gst_11_preview_and_synthetic_dressing() {
    use std::fs;

    use cs_client::front::screens::create::CreatePreview;
    use cs_engine::{
        assets::{Assets, RuntimeProfile, supported_formats},
        front_scene::{SelectCamera, SelectDescriptor, SelectScene, SelectVideo},
        scene::Preview,
    };
    use cs_pack_core::Limits;
    use cs_platform::{
        config::{Player, Registry},
        window::PixelSize,
    };
    use cs_render::{GpuDevice, RenderSettings};

    const SCENE: &str = "profile/front/scenes/create-fixture.toml";
    let mut front_source = fixture("");
    front_source.insert(
        SCENE,
        "
        [[slots]]
        index = 0
        position = [1.5, 0.25, -3]
        heading = 0
        create_heading = 0.8
        spot_from = [0, 2, 0]
        [[slots]]
        index = 1
        position = [0, 0, 0]
        heading = 0
        create_heading = 0
        spot_from = [0, 2, 0]
        [[slots]]
        index = 2
        position = [0, 0, 0]
        heading = 0
        create_heading = 0
        spot_from = [0, 2, 0]
    ",
    );
    let stub = cs_testdata::front::login::stub("", "");
    let mut driver = Driver::with_source(&front_source, &stub, 30.0);
    driver.act(ScreenAction::SelectCreate);

    let folder = tempfile::tempdir().unwrap();
    cs_testdata::generate_with_looks(folder.path()).unwrap();
    let path = |name: &str| folder.path().join(name);
    let append = |name, value: &str| {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(path(name)).unwrap();
        file.write_all(value.as_bytes()).unwrap();
    };
    append(
        "tables/equipment_slots.toml",
        "
        [[row]]
        id = 3
        key = 'lower'
        role = 'body'
        part_slot = 'lower'
    ",
    );
    append(
        "tables/items.toml",
        "
        [[row]]
        id = 9001
        name = 'item.fixture_lower'
        category = 'armour'
        model = 4
        slots = [3]
    ",
    );
    append(
        "tables/item_looks.toml",
        "
        [[row]]
        id = 4
        model = 4
        part = 'looks/parts/whole.part.glb'
    ",
    );
    fs::write(
        path("profile/looks.toml"),
        "
        part_slots = ['lower', 'upper', 'face', 'hair']
    ",
    )
    .unwrap();
    let manifest = fs::read_to_string(path(cs_profile::MANIFEST_ID)).unwrap();
    fs::write(
        path(cs_profile::MANIFEST_ID),
        manifest.replace("\"looks\"", "\"looks\", \"anim\""),
    )
    .unwrap();
    fs::write(
        path("profile/anim.toml"),
        "bindings = ['player preview - 0 name:walk']",
    )
    .unwrap();
    for part in ["face", "hair"] {
        fs::copy(
            path(&format!("looks/parts/{part}07.part.glb")),
            path(&format!("looks/parts/{part}01.part.glb")),
        )
        .unwrap();
    }

    let resolver = Arc::new(
        cs_pack::load_folder(folder.path(), None, &Limits::default(), &supported_formats()).unwrap(),
    );
    let runtime_profile = RuntimeProfile::load(&resolver, &[]).unwrap();
    let gpu = GpuDevice::headless().unwrap();
    let config = Registry::<Player>::new(cs_render::settings::config_keys())
        .unwrap()
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let render = RenderSettings::from_config(&config).unwrap();
    let options = render.render_options(runtime_profile.render);
    let mut assets = Assets::new(gpu, resolver, runtime_profile, &render).unwrap();
    let profile = &driver.front.content.profile;
    let descriptor = SelectDescriptor::load(profile, SCENE).unwrap();
    let camera = SelectCamera::new(descriptor, profile).unwrap();
    let camera_pose = camera.pose();
    let video = SelectVideo::default();
    let size = PixelSize::new(320, 240);
    let mut scene = SelectScene::load(&mut assets, camera, &[], options, size, video).unwrap();
    let mut preview = CreatePreview::default();
    let mut tick = |driver: &Driver, scene: &mut SelectScene, assets: &mut Assets| {
        preview
            .update(&driver.front, scene, assets, Duration::from_millis(23), 0.0)
            .unwrap();
    };
    tick(&driver, &mut scene, &mut assets);
    assert!(scene.create_preview_mut().is_none());
    driver.act(ScreenAction::CreateChooseRace { race: 7 });
    tick(&driver, &mut scene, &mut assets);

    let parts = |scene: &mut SelectScene| {
        let object = scene.create_preview_mut().unwrap();
        assert_eq!(object.placement.position.to_array(), [1.5, 0.25, -3.0]);
        assert_eq!(object.placement.heading, 0.8);
        assert_eq!(object.placement.scale.to_array(), [1.0; 3]);
        let Preview::Character(character) = &object.preview else {
            panic!("expected a create actor")
        };
        let id = |slot| {
            character
                .part_slots()
                .find_map(|(name, id)| (slot == name).then_some(id?))
                .map(|asset| asset.as_str().to_owned())
        };
        let right = character
            .plug_slots()
            .find_map(|(slot, plug)| (slot == "right").then_some(plug?))
            .map(|(id, _)| id.to_owned());
        (
            id("face"),
            id("hair"),
            id("lower"),
            id("upper"),
            right,
            character.main(),
            character.frame(),
        )
    };
    let before = parts(&mut scene);
    assert_eq!(before.0.as_deref(), Some("looks/parts/face00.part.glb"));
    assert_eq!(before.1.as_deref(), Some("looks/parts/hair00.part.glb"));
    assert_eq!(before.2.as_deref(), Some("looks/parts/whole.part.glb"));
    assert_eq!(before.3.as_deref(), Some("characters/hero/upper.part.glb"));
    assert_eq!(before.4.as_deref(), Some("characters/hero/sword.csplug"));
    let Preview::Character(character) = &scene.create_preview_mut().unwrap().preview else {
        panic!("expected a create actor")
    };
    assert_eq!(Some(before.5), character.clips().index_of("walk"));
    drop(scene.prepare(size, &assets, Duration::ZERO, video).unwrap());

    driver.act(ScreenAction::CreateNextFace);
    tick(&driver, &mut scene, &mut assets);
    let face = parts(&mut scene);
    assert_eq!(face.0.as_deref(), Some("looks/parts/face01.part.glb"));
    assert_eq!(face.1, before.1);
    assert_eq!(face.2, before.2);
    assert!(face.6 > before.6);
    driver.act(ScreenAction::CreateNextHair);
    tick(&driver, &mut scene, &mut assets);
    let hair = parts(&mut scene);
    assert_eq!(hair.0, face.0);
    assert_eq!(hair.1.as_deref(), Some("looks/parts/hair01.part.glb"));
    assert_eq!(hair.4, face.4);
    assert!(hair.6 > face.6);
    driver.act(ScreenAction::CreateChooseClass { class: SPECIAL });
    tick(&driver, &mut scene, &mut assets);
    let changed_class = parts(&mut scene);
    assert_eq!(changed_class.0.as_deref(), Some("characters/hero/head.part.glb"));
    assert_eq!(changed_class.1, None);
    assert_eq!(changed_class.2.as_deref(), Some("characters/hero/lower.part.glb"));
    assert_eq!(scene.camera().pose().eye, camera_pose.eye);
    assert_eq!(scene.camera().pose().look_at, camera_pose.look_at);
    driver.act(ScreenAction::CreateCancel);
    tick(&driver, &mut scene, &mut assets);
    assert!(scene.create_preview_mut().is_none());
}

#[test]
fn t_str_09_create_posts_name_blocked_and_sends_no_request() {
    let mut source = fixture("");
    let tables = engine_tables().unwrap();
    let mut words = TableBuilder::new(tables.get("name_filter").unwrap());
    assert!(words.push_row(RowInput::new(()).with("word", "straße")));
    source.insert(
        "tables/name_filter.cstbl",
        words.finish(&NoResolver).unwrap().bytes(),
    );
    let stub = cs_testdata::front::login::stub("", "");
    let mut driver = Driver::with_source(&source, &stub, 30.0);
    driver.act(ScreenAction::SelectCreate);
    driver.act(ScreenAction::CreateSetName {
        name: "XSTRASSE".into(),
    });
    driver.act(ScreenAction::CreateSubmit);
    assert_eq!(driver.role(), "create.name_blocked");
    assert!(driver.requests.0.lock().unwrap().is_empty());

    source.insert(
        "profile/front/front.toml",
        "nation_select = 'never'\n[create]\nchecks = ['name_forbidden', 'race_unset']",
    );
    let mut driver = Driver::with_source(&source, &stub, 30.0);
    driver.act(ScreenAction::SelectCreate);
    driver.act(ScreenAction::CreateSetName {
        name: "XSTRASSE".into(),
    });
    driver.act(ScreenAction::CreateSubmit);
    assert_eq!(driver.role(), "create.race_unset");
}
