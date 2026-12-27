//! HUD-031A (Q-2400) and LAY-040's `to`: a task bar made of parts, placed by rules, with states, a toggled
//! control, experience controls in several parts and a mouse rectangle per part.

use super::*;

use cs_formats::layout::{self, registry};
use cs_profile::ProfileSource;

/// A bar of parts, 1200 × 108. `base_menu` and the root's `str_exp` sit at the left; `base_state00` holds the
/// experience bar between its ends; `base_TaskBar` holds the buttons; `base_Exp` is a small bar above the middle and
/// `base_uimenu` a panel above the buttons; `btn_spare` is a button `hit` leaves out. Rectangles are relative to the
/// parent.
const BAR: &str = r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
rect = [0, 0, 1200, 108]
[[root.children]]
id = "base_menu"
kind = "window"
rect = [0, 60, 100, 108]
[[root.children.children]]
id = "btn_menu"
kind = "button"
rect = [10, 10, 40, 40]
[[root.children]]
id = "str_exp"
kind = "text"
rect = [100, 60, 180, 80]
font = { role = "ui", size = 10 }
[[root.children]]
id = "base_state00"
kind = "window"
rect = [180, 60, 1100, 108]
[[root.children.children]]
id = "img_left"
kind = "static"
rect = [0, 0, 20, 48]
[[root.children.children]]
id = "img_center"
kind = "static"
rect = [20, 0, 880, 48]
[[root.children.children]]
id = "img_right"
kind = "static"
rect = [880, 0, 920, 48]
[[root.children.children]]
id = "progress_exp"
kind = "progress"
rect = [30, 10, 890, 30]
[[root.children.children]]
id = "str_usernotice"
kind = "text"
rect = [20, 30, 880, 48]
font = { role = "ui", size = 10 }
[[root.children]]
id = "base_TaskBar"
kind = "window"
rect = [1100, 60, 1200, 108]
[[root.children.children]]
id = "btn_fold"
kind = "button"
rect = [0, 0, 30, 48]
[[root.children.children]]
id = "btn_uimenu"
kind = "button"
rect = [30, 0, 60, 48]
[[root.children.children]]
id = "btn_00"
kind = "button"
rect = [60, 0, 100, 48]
[[root.children]]
id = "base_Exp"
kind = "window"
rect = [500, 0, 700, 40]
[[root.children.children]]
id = "progress_mini"
kind = "progress"
rect = [10, 10, 190, 20]
[[root.children.children]]
id = "str_mini"
kind = "text"
rect = [50, 0, 150, 10]
font = { role = "ui", size = 10 }
[[root.children.children]]
id = "btn_unfold"
kind = "button"
rect = [0, 20, 40, 40]
[[root.children.children]]
id = "str_notice"
kind = "text"
rect = [40, 20, 200, 40]
font = { role = "ui", size = 10 }
[[root.children]]
id = "base_uimenu"
kind = "window"
rect = [1000, 0, 1200, 50]
[[root.children]]
id = "btn_spare"
kind = "button"
rect = [300, 0, 340, 20]
"#;

/// The bar's settings. The last rule names a control the bar lacks and is skipped.
const PARTS: &str = r#"
taskbar.buttons = [
  { control = "btn_fold", action = "taskbar_state", arg = "folded" },
  { control = "btn_unfold", action = "taskbar_state", arg = "folded" },
  { control = "btn_uimenu", action = "taskbar_control", arg = "base_uimenu" },
  { control = "btn_00", action = "window", arg = "inventory" },
]
taskbar.states = [
  { name = "open", show = ["base_menu", "str_exp", "base_state00"] },
  { name = "folded", show = ["base_Exp"], inert = ["base_TaskBar/btn_00"] },
]
taskbar.rules = [
  { control = "base_TaskBar", right = { to = "viewport", edge = "right" } },
  { control = "str_exp", left = { to = "base_menu", edge = "right" } },
  { control = "base_state00/img_right", right = { to = "base_TaskBar", edge = "left" } },
  { control = "base_state00/img_center", left = { to = "base_state00/img_left", edge = "right" }, right = { to = "base_state00/img_right", edge = "left" } },
  { control = "base_state00/str_usernotice", left = { to = "base_state00/img_left", edge = "right" }, right = { to = "base_state00/img_right", edge = "left" } },
  { control = "base_state00/progress_exp", left = { to = "base_state00/img_left", edge = "left", offset = 30 }, right = { to = "base_state00/img_right", edge = "right", offset = -30 } },
  { control = "base_state00", left = { to = "base_state00/img_left", edge = "left" }, right = { to = "base_state00/img_right", edge = "right" } },
  { control = "base_Exp", centre = { to = "viewport", edge = "centre" } },
  { control = "base_uimenu", right = { to = "base_TaskBar", edge = "right" }, bottom = { to = "base_TaskBar", edge = "top" } },
  { control = "base_menu/btn_gone", left = { to = "viewport", edge = "left" } },
]
taskbar.exp_bars = ["base_state00/progress_exp", "base_Exp/progress_mini"]
taskbar.exp_texts = ["str_exp", "base_Exp/str_mini"]
taskbar.hit = ["base_menu", "base_state00", "base_TaskBar", "base_Exp", "base_uimenu"]
"#;

const TASK_WINDOW: &str = "[windows.task_bar]\n\
    search = [\"root\", \"base_task00\", \"base_task01\", \"base_right\", \"base_menu\"]\n\
    ids = { progress_exp = \"xp_fill\" }\n";

const PARTS_WINDOW: &str = "[windows.task_bar]\n\
    search = [\"root\", \"base_state00\", \"base_TaskBar\", \"base_Exp\", \"base_uimenu\", \"base_menu\"]\n\
    ids = { base_task00 = \"\", base_task01 = \"\", btn_change = \"\", base_right = \"\", img_bg = \"\" }\n";

/// The HUD fixture with the bar of parts, and `chat` anchored on the bar's `base_TaskBar` (LAY-040's `to`).
fn parts_source() -> MemorySource {
    parts_source_with("")
}

/// [parts_source] with further HUD settings.
fn parts_source_with(extra: &str) -> MemorySource {
    let start = fixture::HUD.find("taskbar.buttons = [").unwrap();
    let end = fixture::HUD.find("cmd.list").unwrap();
    assert!(fixture::HUD.contains(TASK_WINDOW));
    let hud = format!("{}{PARTS}{}", &fixture::HUD[..start], &fixture::HUD[end..])
        .replace(TASK_WINDOW, PARTS_WINDOW);
    let mut source = fixture::source(&format!("{extra}\n{hud}"), false).unwrap();
    source.insert(
        "ui/hud/task_bar.cslayout",
        layout::write(&layout::read(BAR.as_bytes()).unwrap()).unwrap(),
    );
    let mut entries = String::from_utf8(source.read(registry::ASSET_ID, 128 * 1024).unwrap()).unwrap();
    let chat = "[chat]\nlayout = \"ui/hud/chat.cslayout\"\n";
    assert!(entries.contains(chat));
    entries = entries.replace(
        chat,
        &format!(
            "{chat}place = {{ anchor = {{ edge = 'top-right', after = 'task_bar', to = 'base_TaskBar' }} }}\n"
        ),
    );
    source.insert(registry::ASSET_ID, entries);
    source
}

fn parts_session(viewport: [u32; 2], script: WorldScript) -> Session {
    parts_session_from(&parts_source(), viewport, script)
}

fn parts_session_from(source: &MemorySource, viewport: [u32; 2], script: WorldScript) -> Session {
    let mut session = Session::at_world_sized(
        source,
        script,
        "en",
        engine::profile_schema().unwrap(),
        CHARACTER,
        viewport,
    );
    session.advance(1);
    session
}

fn rect(session: &Session, path: &[&str]) -> Rect {
    session.node("task_bar", path).rect
}

fn shown(session: &Session, path: &[&str]) -> bool {
    let tree = &session.window("task_bar").tree;
    tree.is_visible(tree.find(path).unwrap())
}

fn checked(session: &Session, path: &[&str]) -> bool {
    matches!(&session.node("task_bar", path).control, ControlState::Button(button) if button.checked())
}

fn inventory_open(session: &Session) -> bool {
    let ui = &session.host.front.ui.windows;
    ui.named_window("inventory")
        .and_then(|id| ui.window(id))
        .is_some_and(|window| window.visible())
}

/// Whether a press at `point` reaches the world, the cursor having come there first.
fn world_press(session: &mut Session, point: [i32; 2]) -> bool {
    let [x, y] = point.map(f64::from);
    session
        .front()
        .queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
    session.advance(1);
    session.mouse(point, ButtonState::Pressed);
    let press = session.front().input.frame.mouse.left.press;
    session.mouse(point, ButtonState::Released);
    press
}

/// The rules' result at a viewport W × H: the bar's bottom is the viewport's, so its top Y is H − 108.
fn assert_parts(session: &Session, [width, height]: [u32; 2]) {
    let [w, h] = [width, height].map(|value| value as i32);
    let y = h - 108;
    let at = format!("at {w}x{h}");
    assert_eq!(session.window("task_bar").rect(), [0, y, w, h], "window {at}");
    for (path, expected) in [
        (&["base_menu"][..], [0, y + 60, 100, y + 108]),
        (&["str_exp"], [100, y + 60, 180, y + 80]),
        // Moved to the right edge, its buttons with it.
        (&["base_TaskBar"], [w - 100, y + 60, w, y + 108]),
        (&["base_TaskBar", "btn_fold"], [w - 100, y + 60, w - 70, y + 108]),
        (&["base_TaskBar", "btn_00"], [w - 40, y + 60, w, y + 108]),
        (&["base_state00", "img_left"], [180, y + 60, 200, y + 108]),
        (
            &["base_state00", "img_right"],
            [w - 140, y + 60, w - 100, y + 108],
        ),
        (&["base_state00", "img_center"], [200, y + 60, w - 140, y + 108]),
        (
            &["base_state00", "str_usernotice"],
            [200, y + 90, w - 140, y + 108],
        ),
        (&["base_state00", "progress_exp"], [210, y + 70, w - 130, y + 90]),
        // Stretched between its ends.
        (&["base_state00"], [180, y + 60, w - 100, y + 108]),
        // Its middle on the viewport's, its children with it.
        (&["base_Exp"], [w / 2 - 100, y, w / 2 + 100, y + 40]),
        (
            &["base_Exp", "btn_unfold"],
            [w / 2 - 100, y + 20, w / 2 - 60, y + 40],
        ),
        (&["base_uimenu"], [w - 200, y + 10, w, y + 60]),
    ] {
        assert_eq!(rect(session, path), expected, "{path:?} {at}");
    }
    // LAY-040 (Q-2400): `chat` is anchored to `base_TaskBar`, so its bottom right is that control's top right, not the
    // window's.
    assert_eq!(
        session.window("chat").rect(),
        [w - 240, y - 50, w, y + 60],
        "chat {at}"
    );
}

// HUD-031A and LAY-040 (Q-2400): the rules place the bar's parts at 1024, 1280, 1920 and 2560 wide, on entering the
// world and again when the viewport changes; a window anchored to one of its controls follows that control. The
// bar binds with its variants' controls left out.
#[test]
fn hud_031a_q2400_rules_place_the_parts_at_every_width_and_an_anchor_follows_a_part() {
    let mut session = parts_session([1920, 1080], WorldScript::new(OWN));
    assert_parts(&session, [1920, 1080]);
    let missing: Vec<_> = session
        .host
        .front
        .hud()
        .unwrap()
        .missing_bindings()
        .filter(|(asset, _)| *asset == "ui/hud/task_bar.cslayout")
        .map(|(asset, path)| format!("{asset} {path}"))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
    for viewport in [[1024, 768], [1280, 720], [2560, 1440], [1920, 1080]] {
        session.front().resize_ui(viewport, UiScale::default());
        session.advance(1);
        assert_parts(&session, viewport);
    }
}

// HUD-031A (Q-2400): the first state holds on entering the world; `taskbar_state` folds the bar and, while the state
// holds, back; its buttons are held down while it holds, and the state's `inert` button does nothing.
// `taskbar_control` shows and hides a panel that starts hidden. Every experience control is kept up to date, shown or
// not. The world gets a press between the parts and over a hidden one.
#[test]
fn hud_031a_q2400_states_fold_and_unfold_and_the_world_gets_a_press_between_parts() {
    let script = reply(WorldScript::new(OWN), 10, vec![level(OWN, 8, Some((100, 1000)))]);
    let mut session = parts_session([1024, 768], script);
    let open = [&["base_menu"][..], &["str_exp"], &["base_state00"]];
    let folded = ["base_Exp"];
    let bar_progress = &["base_state00", "progress_exp"];
    for path in open {
        assert!(shown(&session, path), "{path:?} shows at first");
    }
    assert!(!shown(&session, &folded) && !shown(&session, &["base_uimenu"]));
    assert!(!checked(&session, &["base_TaskBar", "btn_fold"]));

    session.trigger(10);
    for path in [bar_progress, &["base_Exp", "progress_mini"]] {
        near(session.value("task_bar", path), 1000.0);
    }
    for path in [&["str_exp"][..], &["base_Exp", "str_mini"]] {
        assert_eq!(
            text(&session, "task_bar", path).as_deref(),
            Some("10.00%"),
            "{path:?}"
        );
    }

    // Y = 660. Between the parts, over the hidden small bar, over the shown experience part, and over a shown button
    // `hit` leaves out, which takes no press then either.
    let between = [140, 690];
    let small = [512, 680];
    let part = [600, 760];
    let spare = [320, 670];
    assert!(world_press(&mut session, spare));
    assert!(world_press(&mut session, between));
    assert!(world_press(&mut session, small));
    assert!(!world_press(&mut session, part));

    session.button("task_bar", &["base_TaskBar", "btn_fold"]);
    for path in open {
        assert!(!shown(&session, path), "{path:?} hidden when folded");
    }
    assert!(shown(&session, &folded));
    assert!(
        checked(&session, &["base_TaskBar", "btn_fold"]) && checked(&session, &["base_Exp", "btn_unfold"])
    );
    assert!(world_press(&mut session, between));
    assert!(!world_press(&mut session, small));
    assert!(world_press(&mut session, part));
    session.button("task_bar", &["base_TaskBar", "btn_00"]);
    assert!(!inventory_open(&session), "btn_00 is inert when folded");

    session.button("task_bar", &["base_Exp", "btn_unfold"]);
    for path in open {
        assert!(shown(&session, path), "{path:?} shows again");
    }
    assert!(!shown(&session, &folded));
    assert!(!checked(&session, &["base_TaskBar", "btn_fold"]));
    session.button("task_bar", &["base_TaskBar", "btn_00"]);
    assert!(inventory_open(&session));

    session.button("task_bar", &["base_TaskBar", "btn_uimenu"]);
    assert!(shown(&session, &["base_uimenu"]));
    session.button("task_bar", &["base_TaskBar", "btn_fold"]);
    assert!(
        shown(&session, &["base_uimenu"]),
        "a toggled control keeps its state across states"
    );
    session.button("task_bar", &["base_TaskBar", "btn_uimenu"]);
    assert!(!shown(&session, &["base_uimenu"]));
}

// HUD-035 (Q-2407): with two ticker regions the ticker runs in the first one shown, goes on in the other when a
// state shows that one instead, and stands still while the bar shows neither.
#[test]
fn hud_035_q2407_the_ticker_runs_in_the_first_region_shown_and_pauses_while_none_is() {
    let extra = "notices.ticker_test = { show = \"ticker\", colour = 0xffbb22cc }\n\
        taskbar.notices = [\"base_state00/str_usernotice\", \"base_Exp/str_notice\"]\n\
        ticker.life = 30.0\nticker.speed = 100.0\n";
    let source = parts_source_with(extra).with(
        "fonts/hud-fixture.ttf",
        include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
    );
    let script = reply(
        WorldScript::new(OWN),
        42,
        vec![literal_notice("ticker_test", "TICKER")],
    );
    let mut session = parts_session_from(&source, [1024, 768], script);
    let ticker = |session: &mut Session| inks(&draw(session), 0xbb22cc).next().map(|quad| quad.rect);
    let inside = |rect: [f32; 4], area: Rect| rect[0] >= area[0] as f32 && rect[2] <= area[2] as f32;
    session.trigger(42);
    session.advance(3);
    let first = ticker(&mut session).unwrap();
    assert!(
        inside(first, rect(&session, &["base_state00", "str_usernotice"])),
        "{first:?}"
    );

    session.button("task_bar", &["base_TaskBar", "btn_fold"]);
    let folded = ticker(&mut session).expect("the ticker goes on in the shown region");
    assert!(
        inside(folded, rect(&session, &["base_Exp", "str_notice"])),
        "{folded:?}"
    );

    // Six frames (0.6 s, 60 px at 100 px/s) with the bar hidden move it by at most the frame it shows again in.
    let id = session.front().ui.windows.named_window("task_bar").unwrap();
    session.front().ui.windows.hide_immediately(id);
    session.advance(6);
    session.front().ui.windows.show(id, true);
    session.advance(1);
    let resumed = ticker(&mut session).unwrap();
    assert!(
        (0.0..=25.0).contains(&(folded[0] - resumed[0])),
        "{folded:?} then {resumed:?}"
    );
}
