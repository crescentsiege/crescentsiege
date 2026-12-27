#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::time::{Duration, Instant};

use cs_client::front::{
    FrontOptions, FrontRuntime, Screen, ScreenAction, roles::FrontContent, stub::StubConfig,
};
use cs_engine::{clock::FrameClock, frame::FrameLoop};
use cs_formats::layout::NodeKind;
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, KeyLocation, LogicalKey, MouseButton,
    NamedKey, PhysicalKey, TextEvent, WheelSource, WheelSteps,
};
use cs_profile::{
    MemorySource, Profile,
    engine::{engine_tables, profile_schema},
};
use cs_ui::{
    BoxAnswer,
    controls::ControlState,
    tree::{UiNode, UiTree},
};
use toml::Value;

struct Driver {
    front: FrontRuntime,
    clock: FrameLoop,
}

impl Driver {
    fn new(rows: usize, rebinding: bool, confirm: bool, screen: Screen) -> Self {
        let source = cs_testdata::front::settings::source(rows, rebinding, confirm).unwrap();
        Self::from_source(&source, screen)
    }

    fn from_source(source: &MemorySource, screen: Screen) -> Self {
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(source, &schema, &tables).unwrap();
        let mut options = FrontOptions {
            language: "en".into(),
            ..FrontOptions::default()
        };
        options.startup.developer = true;
        let stub = StubConfig::default().into_port(3, "").unwrap();
        let mut front = FrontRuntime::new(
            options,
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, source),
            Box::new(stub),
        )
        .unwrap();
        let mut clock = FrameLoop::new(
            FrameClock::new(Duration::from_millis(100), Some("0.033333333".parse().unwrap())),
            true,
        );
        front.request_screen(screen);
        clock.run(&mut front);
        Self { front, clock }
    }

    fn frame(&mut self) {
        self.clock.run(&mut self.front);
    }

    fn window_visible(&self, name: &str) -> bool {
        self.front
            .state()
            .visible_windows
            .iter()
            .any(|window| window == name)
    }

    fn tree(&self, window: &str) -> &UiTree {
        let id = self.front.ui.windows.named_window(window).unwrap();
        &self.front.ui.windows.window(id).unwrap().tree
    }

    fn node(&self, window: &str, path: &str) -> &UiNode {
        let tree = self.tree(window);
        tree.node(tree.find(path.split('/')).unwrap()).unwrap()
    }

    fn click(&mut self, window: &str, path: &str) {
        let [left, top, right, bottom] = self.node(window, path).rect;
        self.click_at(
            f64::from(left + right) / 2.0,
            f64::from(top + bottom) / 2.0,
            MouseButton::Left,
        );
    }

    fn click_at(&mut self, x: f64, y: f64, button: MouseButton) {
        let position = CursorPosition { x, y };
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::MouseButton {
                button,
                state,
                position,
                synthetic: false,
            });
            self.frame();
        }
    }

    fn key(&mut self, key: KeyCode, state: ButtonState) {
        self.front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(key),
            logical: NamedKey::from_name(key.name()).map_or(LogicalKey::Unidentified, LogicalKey::Named),
            location: KeyLocation::Standard,
            state,
            repeat: false,
            synthetic: false,
        }));
        self.frame();
    }

    fn tap(&mut self, key: KeyCode) {
        self.key(key, ButtonState::Pressed);
        self.key(key, ButtonState::Released);
    }

    fn action(&mut self, action: ScreenAction) {
        self.front.queue_action(action);
        self.frame();
    }

    fn value(&mut self, key: &str) -> Value {
        self.front.settings_store().effective(key).unwrap().value.clone()
    }

    fn prefs(&mut self) {
        assert!(self.front.open_settings_window("preferences"));
    }

    fn answer(&mut self, role: &str, answer: BoxAnswer) {
        assert_eq!(self.front.state().boxes.last().unwrap().role, role);
        self.action(ScreenAction::BoxAnswer {
            role: role.into(),
            answer,
            text: None,
        });
    }

    fn label(&self, slot: &str) -> &str {
        self.node("preferences", &format!("primary/{slot}/key"))
            .text
            .as_deref()
            .unwrap()
    }
}

const TEMPLATE_SETTINGS: &str = r#"
[[window]]
name = 'field_panel'
tab = 'tab'
root = 'options'
hide = ['menu']
pages = [
    { id = 'primary', group = 'primary', title = 'settings.first',
      selector = { template = 'menu/sample', origin = [3, 4], step = [2, 25], entry = 0, MARK } },
    { id = 'more', group = 'more', title = 'settings.second',
      selector = { template = 'MENU/Sample', origin = [3, 4], step = [2, 25], entry = 1, MARK } },
]
controls = [
    { control = 'primary/buffs', setting = 'interface.buffs_per_row', kind = 'slider', immediate = true },
]
commands = [{ control = 'next', command = 'page:more' }]
"#;

const TEMPLATE_LAYOUT: &str = r#"
format = 1
design_size = [1024, 768]
[root]
kind = 'window'
rect = [10, 20, 410, 420]
[[root.children]]
id = 'menu'
kind = 'window'
rect = [20, 30, 120, 130]
[[root.children.children]]
id = 'topics'
kind = 'tree'
rect = [0, 0, 80, 90]
[[root.children.children.children]]
id = 'topic'
kind = 'tree_node'
rect = [0, 0, 80, 10]
[[root.children.children]]
id = 'sample'
kind = 'button'
mode = 'toggle'
rect = [40, 60, 80, 80]
[[root.children.children.children]]
id = 'caption'
kind = 'text'
rect = [1, 1, 13, 11]
font = { role = 'ui', size = 10 }
single_line = true
[[root.children.children.children]]
id = 'background'
kind = 'static'
rect = [0, 0, 30, 10]
[[root.children.children.children.children]]
id = 'shadow'
kind = 'text'
rect = [2, 2, 14, 12]
font = { role = 'ui', size = 10 }
[[root.children.children]]
id = 'after'
kind = 'static'
rect = [0, 0, 1, 1]
[[root.children]]
id = 'tab'
kind = 'button'
rect = [105, 0, 140, 20]
[[root.children]]
id = 'options'
kind = 'window'
rect = [150, 25, 300, 250]
[[root.children.children]]
id = 'primary'
kind = 'window'
rect = [0, 0, 150, 120]
[[root.children.children.children]]
id = 'buffs'
kind = 'slider'
rect = [0, 20, 100, 35]
[[root.children.children.children.children]]
id = 'thumb'
kind = 'image'
role = 1
rect = [0, 0, 4, 15]
[[root.children.children]]
id = 'more'
kind = 'window'
rect = [0, 0, 150, 120]
[[root.children.children]]
id = 'next'
kind = 'button'
rect = [0, 130, 50, 150]
"#;

fn template_source(settings: &str) -> MemorySource {
    cs_testdata::front::settings::source(8, true, false)
        .unwrap()
        .with(cs_profile::engine::settings::FILE, settings)
        .with("ui/field-panel.cslayout", TEMPLATE_LAYOUT)
        .with("profile/hud.toml", "buffs.per_row = 12")
        .with(
            cs_profile::MANIFEST_ID,
            "name = 'template-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud']",
        )
}

#[test] // T-SET-07, T-HLP-02 (SET-050, SET-052, HLP-014).
fn t_set_07_template_pages_reopen_and_clear_a_shared_topic_tree() {
    const WINDOW: &str = "field_panel";
    for (reopen, mark, on_open, on_reopen) in [
        (
            "reopen = 'first'",
            "mark = 'chosen'",
            [false, false],
            [false, false],
        ),
        ("", "", [true, false], [false, true]),
    ] {
        let settings = TEMPLATE_SETTINGS
            .replace("root = 'options'", &format!("root = 'options'\n{reopen}"))
            .replace("MARK", mark);
        let mut d = Driver::from_source(&template_source(&settings), Screen::World);
        let id = d.front.ui.windows.create(WINDOW, 1).unwrap();
        d.front.ui.windows.show(id, true);
        let tree = &mut d.front.ui.windows.window_mut(id).unwrap().tree;
        let menu = tree.find(["menu"]).unwrap();
        let template = tree.find(["menu", "sample"]).unwrap();
        let topics = tree.find(["menu", "topics"]).unwrap();
        let topic = tree.find(["menu", "topics", "topic"]).unwrap();
        let after = tree.find(["menu", "after"]).unwrap();
        let root = tree.find(["options"]).unwrap();
        let ControlState::Tree(state) = &mut tree.node_mut(topics).unwrap().control else {
            unreachable!()
        };
        state.selected = Some(topic);
        state.scroll = 8;
        tree.set_hidden(root, true);
        d.click(WINDOW, "tab");
        let tree = d.tree(WINDOW);
        let [a, b] = tree.node(menu).unwrap().children()[2..4] else {
            unreachable!()
        };
        assert_eq!(
            tree.node(menu).unwrap().children(),
            [topics, template, a, b, after]
        );
        assert!(tree.node(template).unwrap().hidden);
        let topic_tree = tree.node(topics).unwrap();
        assert!(topic_tree.children().is_empty());
        let ControlState::Tree(state) = &topic_tree.control else {
            unreachable!()
        };
        assert_eq!((state.selected, state.scroll), (None, 0));
        for (copy, [x, y], title) in [(a, [33, 54], "Primary"), (b, [35, 79], "More controls")] {
            let button = tree.node(copy).unwrap();
            assert_eq!(button.rect, [x, y, x + 40, y + 20]);
            assert_eq!(button.parent(), Some(menu));
            for (path, dx) in [("caption", 1), ("background/shadow", 2)] {
                let label = tree.node(tree.find_from(copy, path.split('/')).unwrap()).unwrap();
                assert_eq!(label.text.as_deref(), Some(title));
                assert_eq!(label.rect, [x + dx, y + dx, x + dx + 12, y + dx + 10]);
                assert!(matches!(&label.kind, NodeKind::Text(spec) if spec.single_line));
            }
        }
        let marked = |tree: &UiTree, ids: [cs_ui::NodeId; 2]| ids.map(|id| checked(tree.node(id).unwrap()));
        assert_eq!(marked(tree, [a, b]), on_open);
        assert!(!d.node(WINDOW, "options/primary").hidden);
        d.click(WINDOW, "tab");
        assert!(d.tree(WINDOW).is_visible(a));
        assert_eq!(marked(d.tree(WINDOW), [a, b]), on_open);
        d.click(WINDOW, "options/next");
        assert_eq!(marked(d.tree(WINDOW), [a, b]), [false, mark.is_empty()]);
        d.click_at(38.0, 81.0, MouseButton::Left);
        assert_eq!(marked(d.tree(WINDOW), [a, b]), [false, true]);
        assert!(!d.node(WINDOW, "options/more").hidden);
        d.click_at(36.0, 56.0, MouseButton::Left);
        d.click(WINDOW, "options/next");
        assert_eq!(
            marked(d.tree(WINDOW), [a, b]),
            [!mark.is_empty(), mark.is_empty()]
        );

        d.front
            .ui
            .windows
            .window_mut(id)
            .unwrap()
            .tree
            .set_hidden(root, true);
        d.frame();
        let tree = d.tree(WINDOW);
        assert_eq!(tree.node(menu).unwrap().children(), [topics, template, after]);
        assert!(tree.node(a).is_none() && tree.node(b).is_none());
        d.click(WINDOW, "tab");
        let tree = d.tree(WINDOW);
        let [a2, b2] = tree.node(menu).unwrap().children()[2..4] else {
            unreachable!()
        };
        assert_ne!([a, b], [a2, b2]);
        assert_eq!(marked(tree, [a2, b2]), on_reopen);
        assert_eq!(d.node(WINDOW, "options/primary").hidden, reopen.is_empty());
        d.front.ui.windows.hide(id);
        d.frame();
        assert!(d.tree(WINDOW).node(a2).is_none() && d.tree(WINDOW).node(b2).is_none());
    }
}

#[test] // T-SET-07: ordinary selectors resolve outside the settings content root.
fn t_set_07_button_and_tree_selectors_resolve_from_the_layout_root() {
    let settings = TEMPLATE_SETTINGS
        .replace(
            "{ template = 'menu/sample', origin = [3, 4], step = [2, 25], entry = 0, MARK }",
            "{ button = 'menu/sample' }",
        )
        .replace(
            "{ template = 'MENU/Sample', origin = [3, 4], step = [2, 25], entry = 1, MARK }",
            "{ tree = 'menu/topics', entry = 0 }",
        )
        .replace("hide = ['menu']", "hide = []");
    let mut d = Driver::from_source(&template_source(&settings), Screen::World);
    assert!(d.front.open_settings_window("field_panel"));
    assert!(checked(d.node("field_panel", "menu/sample")));
    d.click_at(32.0, 50.0, MouseButton::Left);
    assert!(!d.node("field_panel", "options/more").hidden);
    d.click("field_panel", "menu/sample");
    assert!(!d.node("field_panel", "options/primary").hidden);
}

#[test] // T-SET-07: a two-value binding keeps its effective draft value when either choice is missing.
fn t_set_07_cursor_toggle_is_checked_and_disabled_without_a_cursor_layout() {
    let settings = TEMPLATE_SETTINGS
        .replace("MARK", "")
        .replace("control = 'primary/buffs', setting = 'interface.buffs_per_row', kind = 'slider', immediate = true",
            "control = 'primary/cursor', setting = 'interface.cursor', kind = 'toggle', on = 'system', off = 'image'");
    let layout = TEMPLATE_LAYOUT.replace(
        "id = 'buffs'
kind = 'slider'",
        "id = 'cursor'
kind = 'button'
mode = 'toggle'",
    );
    let source = template_source(&settings).with("ui/field-panel.cslayout", layout);
    let mut d = Driver::from_source(&source, Screen::World);
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("settings.toml"),
        "format = 1\n[interface]\ncursor = 'image'",
    )
    .unwrap();
    let mut store =
        cs_client::settings::store::SettingsStore::open(directory.path(), &d.front.content.profile, true)
            .unwrap();
    store.install_profile(&d.front.content.profile);
    d.front.install_settings_store(store);
    assert!(d.front.open_settings_window("field_panel"));
    for _ in 0..2 {
        let cursor = d.node("field_panel", "options/primary/cursor");
        assert!(cursor.disabled);
        assert!(checked(cursor));
        assert_eq!(cursor.button_visual, cs_ui::tree::ButtonVisual::Disabled);
        d.click("field_panel", "options/primary/cursor");
    }
    assert_eq!(
        d.front.current_setting("interface.cursor"),
        Some(&Value::String("system".into()))
    );
}

#[test] // T-HLP-02: help and settings share the same template but own different live copies.
fn t_hlp_02_help_tab_rebuilds_unchecked_copies_and_opens_topics() {
    use cs_formats::table::{NoResolver, RowInput, TableBuilder};
    let settings = TEMPLATE_SETTINGS
        .replace("field_panel", "helper")
        .replace("hide = ['menu']", "hide = ['help_rows']")
        .replace("MARK", "mark = 'chosen'");
    let layout = format!(
        r#"{TEMPLATE_LAYOUT}
[[root.children]]
id = 'help_tab'
kind = 'button'
rect = [50, 0, 85, 20]
[[root.children]]
id = 'help_rows'
kind = 'window'
rect = [300, 25, 400, 250]
[[root.children.children]]
id = 'topics'
kind = 'tree'
rect = [0, 0, 95, 150]
[[root.children.children]]
id = 'search'
kind = 'entry'
rect = [0, 160, 95, 180]
font = {{ role = 'ui', size = 10 }}
[[root.children.children]]
id = 'back'
kind = 'text'
rect = [0, 190, 40, 210]
font = {{ role = 'ui', size = 10 }}
"#
    );
    let mut source = template_source(&settings)
        .with(cs_profile::MANIFEST_ID, "name='helper-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','quests_party_ui']")
        .with(
            "profile/ui/windows.toml",
            "[helper]
layout = 'ui/field-panel.cslayout'",
        )
        .with("ui/field-panel.cslayout", layout)
        .with(
            "profile/controls/bindings.toml",
            "bind = [{ action = 'window:helper', keys = ['F10'] }]",
        )
        .with(
            "profile/ui/quests_party.toml",
            r#"
[nqp.helper]
help_menu = { template = 'menu/sample', origin = [3, 4], step = [2, 25] }
tabs = [
  { tab = 'help', button = 'help_tab', groups = ['menu', 'help_rows'] },
  { tab = 'options', button = 'tab', groups = ['menu', 'options'] },
]
"#,
        )
        .with(
            "profile/ui/screens.toml",
            "[helper]
tree_help = 'help_rows/topics'
edit_find = 'help_rows/search'
txt_back = 'help_rows/back'",
        );
    let tables = engine_tables().unwrap();
    let mut builder = TableBuilder::new(tables.get("help_topics").unwrap());
    for (id, parent, order, kind, title) in [
        (1_u32, None, 8_u16, "faq", "settings.second"),
        (2, None, 4, "menu", "settings.first"),
        (3, Some(2_u32), 0, "menu", "settings.first"),
        (4, Some(1), 0, "page", "settings.second"),
        (5, Some(3), 0, "menu", "settings.second"),
    ] {
        let mut row = RowInput::new(())
            .with("id", id)
            .with("order", order)
            .with("kind", kind)
            .with("title", title);
        if let Some(parent) = parent {
            row = row.with("parent", parent);
        }
        assert!(builder.push_row(row));
    }
    source.insert(
        "tables/help_topics.cstbl",
        builder.finish(&NoResolver).unwrap().bytes(),
    );
    let mut d = Driver::from_source(&source, Screen::World);
    d.key(KeyCode::F10, ButtonState::Pressed);
    d.key(KeyCode::F10, ButtonState::Released);
    let tree = d.tree("helper");
    let menu = tree.find(["menu"]).unwrap();
    let template = tree.find(["menu", "sample"]).unwrap();
    let [a, b] = tree.node(menu).unwrap().children()[2..4] else {
        unreachable!()
    };
    assert!(tree.is_visible(b));
    assert!(tree.node(template).unwrap().hidden);
    assert_eq!(tree.node(a).unwrap().rect, [33, 54, 73, 74]);
    assert_eq!(tree.node(b).unwrap().rect, [35, 79, 75, 99]);
    for (copy, expected) in [(a, "Primary"), (b, "More controls")] {
        assert!(!checked(tree.node(copy).unwrap()));
        for path in ["caption", "background/shadow"] {
            let label = tree.node(tree.find_from(copy, path.split('/')).unwrap()).unwrap();
            assert_eq!(label.text.as_deref(), Some(expected));
            assert_eq!(label.rect[2] - label.rect[0], 12);
            assert!(matches!(&label.kind, NodeKind::Text(spec) if spec.single_line));
        }
    }
    let visible_row = |d: &Driver| {
        let tree = d.tree("helper");
        let row = d
            .node("helper", "help_rows/topics")
            .children()
            .first()
            .copied()
            .unwrap();
        tree.node(row).unwrap().text.clone().unwrap()
    };
    assert_eq!(visible_row(&d), "Primary");
    d.click_at(316.0, 45.0, MouseButton::Left);
    assert_eq!(visible_row(&d), "More controls");
    d.click("helper", "help_rows/back");
    assert_eq!(visible_row(&d), "Primary");
    assert!(d.tree("helper").is_visible(b));
    d.click_at(38.0, 81.0, MouseButton::Left);
    assert!(!checked(d.tree("helper").node(a).unwrap()));
    assert!(checked(d.tree("helper").node(b).unwrap()));
    assert!(!d.node("helper", "help_rows/search").hidden);
    assert_eq!(visible_row(&d), "More controls");
    d.click("helper", "help_rows/back");
    assert!(!d.node("helper", "help_rows/search").hidden);
    d.click("helper", "tab");
    assert!(d.tree("helper").node(a).is_none() && d.tree("helper").node(b).is_none());
    assert!(d.node("helper", "help_rows/topics").children().is_empty());
    d.click("helper", "help_tab");
    let tree = d.tree("helper");
    let [a2, b2] = tree.node(menu).unwrap().children()[2..4] else {
        unreachable!()
    };
    assert_ne!([a2, b2], [a, b]);
    assert!(!checked(tree.node(a2).unwrap()) && !checked(tree.node(b2).unwrap()));
    assert_eq!(visible_row(&d), "Primary");
}

#[test] // T-SET-01, T-SET-02, T-SET-06, T-SET-07 (HUD-041).
fn t_set_07_buff_slider_stores_zero_and_the_hud_uses_full_width() {
    let settings = TEMPLATE_SETTINGS.replace("MARK", "");
    let mut d = Driver::from_source(&template_source(&settings), Screen::World);
    let store = d.front.settings_store();
    store.login_ok(1).unwrap();
    store.select_character(1, 2).unwrap();
    store
        .commit("interface.buffs_per_row", Value::Integer(5))
        .unwrap();
    d.frame();
    assert_eq!(d.front.buffs_per_row(), 5);
    assert!(d.front.open_settings_window("field_panel"));
    for (state, x) in [(ButtonState::Pressed, 202.0), (ButtonState::Released, 162.0)] {
        d.front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position: CursorPosition { x, y: 72.0 },
            synthetic: false,
        });
        d.frame();
    }
    assert_eq!(d.value("interface.buffs_per_row"), Value::Integer(0));
    d.frame();
    assert_eq!(d.front.buffs_per_row(), 12);
    let row = d
        .front
        .settings_store()
        .schema()
        .get("interface.buffs_per_row")
        .unwrap();
    assert!(row.ty.accepts(&Value::Integer(0)));
    assert!(row.ty.accepts(&Value::Integer(12)));
    assert!(!row.ty.accepts(&Value::Integer(-1)));
    assert!(!row.ty.accepts(&Value::Integer(13)));
}

#[test] // T-SET-07: the window schema checks the shared template and placement fields.
fn t_set_07_template_selector_schema_rejects_different_templates_and_invalid_fields() {
    let valid = TEMPLATE_SETTINGS.replace("MARK", "mark = 'chosen'");
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    assert!(Profile::load(&template_source(&valid), &schema, &tables).is_ok());
    for (settings, field) in [
        (valid.replace("MENU/Sample", "menu/other"), "template"),
        (valid.replace("entry = 1", "entry = 16"), "entry"),
        (valid.replace("origin = [3, 4]", "origin = [3]"), "origin"),
        (valid.replace("step = [2, 25]", "step = [2.0, 25]"), "step"),
        (valid.replace("mark = 'chosen'", "mark = 'pressed'"), "mark"),
        (
            valid.replace("root = 'options'", "root = 'options'\nreopen = 'again'"),
            "reopen",
        ),
    ] {
        let err = Profile::load(&template_source(&settings), &schema, &tables).unwrap_err();
        assert!(err.to_string().contains(field), "{err}");
    }
}

// T-SET-07 exercises the real login box and physical exit-menu control routes.
#[test]
fn t_set_07_open_and_close_routes() {
    let mut d = Driver::new(8, true, true, Screen::Login);
    d.action(ScreenAction::LoginOptions);
    assert!(!d.window_visible("preferences"));
    d.answer("login.options", BoxAnswer::Yes);
    assert!(d.window_visible("preferences"));
    assert_eq!(d.front.screen(), Screen::Login);
    d.click("preferences", "primary/music");
    let applied = d.value("audio.music");
    assert_eq!(applied, Value::Boolean(true));
    d.click("preferences", "primary/digits");
    assert!(d.tree("preferences").focused_entry().is_some());
    d.tap(KeyCode::Escape);
    assert!(!d.window_visible("preferences"));
    d.answer("settings.unsaved", BoxAnswer::No);
    assert_eq!(d.value("audio.music"), Value::Boolean(true));

    d.front.request_screen(Screen::World);
    d.frame();
    d.action(ScreenAction::ExitMenuOpen);
    d.click("exit_menu", "preferences_button");
    assert!(d.window_visible("preferences"));
    d.click("preferences", "primary/music");
    d.tap(KeyCode::F6);
    assert!(!d.window_visible("preferences"));
    assert!(d.front.state().boxes.is_empty());
    assert_eq!(d.value("audio.music"), Value::Boolean(true));
    d.tap(KeyCode::F6);
    assert!(d.window_visible("preferences"));
    d.click("preferences", "primary/music");
    d.front.request_screen(Screen::Login);
    d.frame();
    assert!(!d.window_visible("preferences"));
    assert!(d.front.state().boxes.is_empty());
    assert_eq!(d.value("audio.music"), Value::Boolean(true));
}

#[test]
fn t_set_07_controls_draft_immediate_preview_and_apply() {
    let mut d = Driver::new(8, true, false, Screen::Login);
    d.action(ScreenAction::LoginOptions);
    assert!(d.node("preferences", "primary/inactive").disabled);
    d.click("preferences", "primary/reverb");
    assert_eq!(d.value("audio.effects"), Value::Boolean(false));
    assert!(d.node("preferences", "primary/bright").disabled);
    d.click("preferences", "primary/reverb");
    assert!(!d.node("preferences", "primary/bright").disabled);
    d.click("preferences", "primary/bright");
    assert_ne!(
        d.front.current_setting("video.brightness"),
        Some(&Value::Float(1.0))
    );
    assert_eq!(d.value("video.brightness"), Value::Float(1.0));
    d.click("preferences", "cancel");
    assert_eq!(
        d.front.current_setting("video.brightness"),
        Some(&Value::Float(1.0))
    );

    d.prefs();
    d.click("preferences", "primary/music");
    assert!(!checked(d.node("preferences", "primary/shadow")));
    d.click("preferences", "primary/shadow");
    assert!(checked(d.node("preferences", "primary/shadow")));
    d.click("preferences", "primary/next");
    assert_eq!(
        d.node("preferences", "primary/step_value").text.as_deref(),
        Some("full")
    );
    d.click("preferences", "primary/digits");
    d.front
        .queue_input(InputEvent::Text(TextEvent::Chars("25".into())));
    d.frame();
    d.click("preferences", "primary/commit");
    assert_eq!(
        d.node("preferences", "primary/current").text.as_deref(),
        Some("25")
    );
    d.front
        .queue_input(InputEvent::CursorMoved(CursorPosition { x: 220.0, y: 70.0 }));
    d.front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: -1.0,
        source: WheelSource::Lines,
    }));
    d.frame();
    d.click("preferences", "primary/resolution");
    d.click("preferences", "apply");
    assert_eq!(
        d.value("interface.stats_corner"),
        Value::String("top_right".into())
    );
    assert_eq!(d.value("audio.effect_distance"), Value::Integer(25));
    assert_eq!(d.value("video.terrain_detail"), Value::String("full".into()));
    assert_eq!(d.value("audio.music"), Value::Boolean(false));
    assert!(
        d.front
            .take_display_edits()
            .iter()
            .any(|edit| edit.setting == "video.resolution")
    );

    d.front
        .settings_store()
        .commit("audio.music", Value::Boolean(true))
        .unwrap();
    d.frame();
    assert!(checked(d.node("preferences", "primary/music")));
    d.click("preferences", "primary/music");
    d.click("preferences", "close");
    d.answer("settings.unsaved", BoxAnswer::Yes);
    assert_eq!(d.value("audio.music"), Value::Boolean(false));
}

fn checked(node: &UiNode) -> bool {
    matches!(&node.control, ControlState::Button(button) if button.checked())
}

#[test]
fn t_set_07_host_hidden_and_page_change_apply() {
    let mut d = Driver::new(8, true, false, Screen::World);
    assert!(d.front.open_settings_window("field_panel"));
    assert!(checked(d.node("field_panel", "tab")));
    d.click("field_panel", "settings_tab/colour_button");
    d.click("field_panel", "settings_tab/colour/shadows");
    assert_eq!(d.value("video.shadows"), Value::Boolean(true));
    d.click("field_panel", "settings_tab/another_button");
    assert_eq!(d.value("video.shadows"), Value::Boolean(false));
    d.click("field_panel", "settings_tab/colour_button");
    d.click("field_panel", "settings_tab/colour/shadows");
    let id = d.front.ui.windows.named_window("field_panel").unwrap();
    let tree = &mut d.front.ui.windows.window_mut(id).unwrap().tree;
    tree.set_hidden(tree.find(["settings_tab"]).unwrap(), true);
    d.frame();
    assert_eq!(d.value("video.shadows"), Value::Boolean(true));
}

#[test]
fn t_set_09_capture_conflicts_reserved_latch_cancel_and_reset() {
    let mut d = Driver::new(8, true, false, Screen::World);
    d.prefs();
    assert_eq!(d.label("forward"), "KeyW");
    d.click("preferences", "primary/forward");
    assert_eq!(d.label("forward"), "Press a key");
    d.key(KeyCode::ShiftLeft, ButtonState::Pressed);
    d.key(KeyCode::KeyC, ButtonState::Pressed);
    assert!(d.front.input.keys.ui_took_key());
    assert!(
        !d.front
            .input
            .frame
            .actions
            .iter()
            .any(|action| action == "screenshot")
    );
    d.key(KeyCode::KeyC, ButtonState::Released);
    d.key(KeyCode::ShiftLeft, ButtonState::Released);
    d.answer("settings.binding_conflict", BoxAnswer::Ok);
    assert_eq!(d.label("forward"), "KeyW");

    for key in [KeyCode::F9, KeyCode::SuperLeft] {
        d.click("preferences", "primary/forward");
        d.tap(key);
        d.answer("settings.binding_reserved", BoxAnswer::Ok);
    }

    d.click("preferences", "primary/forward");
    d.tap(KeyCode::Escape);
    assert!(d.window_visible("preferences"));
    assert_eq!(d.label("forward"), "KeyW");

    d.click("preferences", "primary/forward");
    d.click_at(300.0, 140.0, MouseButton::Left);
    assert_eq!(d.label("forward"), "KeyW");
    d.click("preferences", "primary/forward");
    for _ in 0..302 {
        d.frame();
    }
    assert_eq!(d.label("forward"), "KeyW");

    d.click("preferences", "primary/forward");
    d.tap(KeyCode::AltLeft);
    assert_eq!(d.label("forward"), "AltLeft");
    d.click("preferences", "primary/backward");
    d.key(KeyCode::ControlLeft, ButtonState::Pressed);
    d.tap(KeyCode::KeyX);
    d.key(KeyCode::ControlLeft, ButtonState::Released);
    assert_eq!(d.label("backward"), "Ctrl+KeyX");
    d.click("preferences", "primary/forward");
    d.tap(KeyCode::KeyV);
    assert_eq!(d.label("forward"), "KeyV");
    d.click("preferences", "apply");
    assert_eq!(
        d.value("input.bindings")["move_forward"][0].as_str(),
        Some("KeyV")
    );
    d.click_at(120.0, 48.0, MouseButton::Right);
    assert_eq!(d.label("forward"), "");
    d.click("preferences", "reset");
    d.click("preferences", "apply");
    assert_eq!(d.label("forward"), "KeyW");
    assert_eq!(d.label("backward"), "KeyS");
}

/// The generated key-list row of `action` on the `more` page: whether it shows, the centre of its first key cell
/// and that cell's text.
fn binding_cell(d: &Driver, action: &str) -> Option<(bool, [f64; 2], String)> {
    let tree = d.tree("preferences");
    let area = tree.find(["more", "rows"])?;
    let row = tree.node(area)?.children().iter().copied().find(|&row| {
        tree.find_from(row, ["label"])
            .and_then(|label| tree.node(label)?.text.as_deref())
            == Some(action)
    })?;
    let cell = tree.find_from(row, ["binding_0"])?;
    let [left, top, right, bottom] = tree.node(cell)?.rect;
    let key = tree
        .node(tree.find_from(cell, ["key"])?)?
        .text
        .clone()
        .unwrap_or_default();
    Some((
        tree.is_visible(row),
        [f64::from(left + right) / 2.0, f64::from(top + bottom) / 2.0],
        key,
    ))
}

/// INP-031, SET-056, SET-061 (Q-2360, crescentsiege#160): an action whose profile binding has `keys = []` is
/// listed in the settings window with no key; the player can give it one, which applies and fires, and "Reset"
/// takes it back to no key.
#[test]
fn inp_031_settings_window_lists_an_action_without_keys_and_binds_it() {
    let source = cs_testdata::front::settings::source(8, true, false)
        .unwrap()
        .with(
            "profile/controls/bindings.toml",
            r#"
bind = [
    { action = 'hud.chat_view', keys = [] },
    { action = 'move_forward', keys = ['KeyW'] },
    { action = 'move_back', keys = ['KeyS'] },
    { action = 'screenshot', keys = ['ShiftLeft+KeyC'] },
    { action = 'window:preferences', keys = ['F6'] },
    { action = 'escape', keys = ['Escape'] },
]
"#,
        );
    let mut d = Driver::from_source(&source, Screen::World);
    let fires = |d: &mut Driver| {
        d.key(KeyCode::KeyN, ButtonState::Pressed);
        let fired = d
            .front
            .input
            .frame
            .actions
            .iter()
            .any(|action| action == "hud.chat_view");
        d.key(KeyCode::KeyN, ButtonState::Released);
        fired
    };
    assert!(!fires(&mut d));
    d.prefs();
    d.click_at(65.0, 0.0, MouseButton::Left);
    let (shown, centre, key) = binding_cell(&d, "hud.chat_view").unwrap();
    assert!(shown);
    assert_eq!(key, "");
    d.click_at(centre[0], centre[1], MouseButton::Left);
    assert_eq!(binding_cell(&d, "hud.chat_view").unwrap().2, "Press a key");
    d.tap(KeyCode::KeyN);
    assert_eq!(binding_cell(&d, "hud.chat_view").unwrap().2, "KeyN");
    d.click("preferences", "apply");
    assert_eq!(
        d.value("input.bindings")["hud.chat_view"],
        Value::Array(vec![Value::String("KeyN".into())])
    );
    d.click("preferences", "close");
    assert!(!d.window_visible("preferences"));
    assert!(fires(&mut d));

    d.prefs();
    d.click("preferences", "reset");
    d.click("preferences", "apply");
    assert_eq!(
        d.value("input.bindings")["hud.chat_view"],
        Value::Array(Vec::new())
    );
    d.click_at(65.0, 0.0, MouseButton::Left);
    assert_eq!(binding_cell(&d, "hud.chat_view").unwrap().2, "");
    d.click("preferences", "close");
    assert!(!fires(&mut d));
}

#[test]
fn t_set_09_rebinding_disabled() {
    let mut d = Driver::new(8, false, false, Screen::World);
    d.prefs();
    assert!(d.node("preferences", "primary/forward").disabled);
    d.click("preferences", "primary/forward");
    d.tap(KeyCode::KeyV);
    assert_eq!(d.label("forward"), "KeyW");
}

#[test]
fn t_set_10_generated_rows_reuse_and_scroll() {
    let mut d = Driver::new(256, true, false, Screen::Login);
    d.prefs();
    let start = Instant::now();
    d.click_at(65.0, 0.0, MouseButton::Left);
    let elapsed = start.elapsed();
    println!("T-SET-10: 256 rows and two input frames in {elapsed:?}");
    let tree = d.tree("preferences");
    let area = tree.find(["more", "rows"]).unwrap();
    let rows = tree.node(area).unwrap().children().to_vec();
    assert_eq!(rows.len(), 256);
    assert!(tree.is_visible(rows[0]));
    assert!(!tree.is_visible(rows[5]));
    let visible_labels: Vec<_> = rows
        .iter()
        .filter_map(|&row| {
            let node = tree.find_from(row, ["label"])?;
            tree.node(node)?.text.as_deref()
        })
        .collect();
    assert_eq!(visible_labels[1], "Music enabled");
    assert!(visible_labels.contains(&"Advance"));
    assert!(
        !visible_labels
            .iter()
            .any(|label| matches!(*label, "escape" | "gm_turbo" | "[settings.label.video.vsync]"))
    );
    assert_eq!(tree.node(rows[0]).unwrap().rect[1], 42);

    d.front
        .queue_input(InputEvent::CursorMoved(CursorPosition { x: 30.0, y: 66.0 }));
    d.front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: -1.0,
        source: WheelSource::Lines,
    }));
    d.frame();
    let tree = d.tree("preferences");
    assert!(!tree.is_visible(rows[0]));
    assert!(tree.is_visible(rows[5]));
    assert_eq!(tree.node(rows[1]).unwrap().rect[1], 42);
    d.click("preferences", "more/scroll");
    assert!(!d.tree("preferences").is_visible(rows[1]));

    d.click("preferences", "primary_button");
    d.click_at(65.0, 0.0, MouseButton::Left);
    assert_eq!(d.tree("preferences").node(area).unwrap().children(), rows);
}

#[test]
fn t_set_11_statistics_line_uses_version_and_fixed_frames() {
    let mut d = Driver::new(8, true, false, Screen::Login);
    d.prefs();
    d.frame();
    let initial = d.node("preferences", "stats").text.clone();
    assert!(initial.as_ref().unwrap().ends_with("Fixture v7"), "{initial:?}");
    for _ in 0..10 {
        d.frame();
    }
    assert_eq!(
        d.node("preferences", "stats").text.as_deref(),
        Some("30 fps | 33.3 ms | Fixture v7")
    );
}

#[cfg(all(feature = "dev", feature = "gpu"))]
#[test]
fn map_451_developer_options_capture_compares_zero_difference() {
    use cs_engine::capture::images;
    use cs_testdata::front::{captures, settings};
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let content = root.join("content");
    let capture = root.join("options-colour-harbor-a");
    fs::create_dir_all(&capture).unwrap();
    settings::capture_content(&content).unwrap();
    fs::write(capture.join("capture.toml"), settings::CAPTURE).unwrap();
    assert!(cs_client::capture::validate_manifest(&capture.join("capture.toml")).unwrap());
    images::write_png(
        &capture.join("image.png"),
        &cs_render::RgbaImage {
            width: 64,
            height: 48,
            rgba: captures::pixels(64, 48, captures::LOGIN),
        },
    )
    .unwrap();
    let report = root.join("report");
    assert!(
        cs_client::capture::run(&capture, &content, &report).unwrap(),
        "{}",
        fs::read_to_string(report.join("report.json")).unwrap()
    );
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(report.join("report.json")).unwrap()).unwrap();
    let entry = &report["captures"][0];
    assert_eq!(entry["route"]["kind"], "developer_options_page");
    assert_eq!(entry["route"]["race"], 31);
    assert_eq!(entry["route"]["class"], 44);
    assert_eq!(entry["frames"][0]["status"], "passed");
    assert_eq!(
        entry["frames"][0]["comparison"]["metrics"]["mean_absolute_difference"],
        serde_json::json!([0.0, 0.0, 0.0, 0.0])
    );
}
