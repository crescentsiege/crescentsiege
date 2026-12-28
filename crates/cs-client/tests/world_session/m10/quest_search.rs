//! NQP-048 (Q-2501): the quest guide's search modes, its list of matches and its page entry, through clicks and typed
//! keys. The player is level 7; three quests are of that level (two under the heading "Practice field", one under
//! "Reset points") and one is not; the guide shows one quest a page.

use super::*;

use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
    PhysicalKey, TextEvent,
};

type Front = cs_client::front::FrontRuntime;
type Clock = crate::FrameLoop;

/// The guide group's controls without the search controls.
const GUIDE: &str = "
[[root.children]]
kind='button'
id='btn_tab_guide'
rect=[0,0,60,18]
[[root.children]]
kind='button'
id='btn_tab_quests'
rect=[65,0,125,18]
[[root.children]]
kind='window'
id='quests'
rect=[0,20,390,290]
[[root.children]]
kind='window'
id='group_questguide'
rect=[0,20,390,290]
[[root.children.children]]
kind='entry'
id='edit_level'
rect=[0,0,100,20]
digits=true
font={role='ui',size=12}
[[root.children.children]]
kind='button'
id='btn_check'
rect=[105,0,150,20]
[[root.children.children]]
kind='button'
id='btn_title0'
rect=[0,130,150,150]
[[root.children.children]]
kind='text'
id='text_guide0'
rect=[0,155,200,175]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='text_lvexp_0'
rect=[0,180,200,200]
font={role='ui',size=12}
[[root.children.children]]
kind='button'
id='btn_select_0'
rect=[205,130,245,150]
[[root.children.children]]
kind='button'
id='btn_down'
rect=[0,205,40,225]
[[root.children.children]]
kind='button'
id='btn_up'
rect=[45,205,85,225]
[[root.children.children]]
kind='text'
id='text_page'
rect=[135,205,200,225]
font={role='ui',size=12}
";

/// The search controls, in the guide group.
const SEARCH: &str = "
[[root.children.children]]
kind='button'
id='btn_modes_open'
rect=[155,0,200,20]
[[root.children.children]]
kind='button'
id='btn_modes_close'
rect=[205,0,250,20]
[[root.children.children]]
kind='window'
id='group_modes'
rect=[255,0,385,80]
[[root.children.children.children]]
kind='button'
id='btn_mode_level'
rect=[0,0,120,20]
[[root.children.children.children]]
kind='button'
id='btn_mode_place'
rect=[0,25,120,45]
[[root.children.children.children]]
kind='button'
id='btn_mode_name'
rect=[0,50,120,70]
[[root.children.children]]
kind='window'
id='group_matches'
rect=[0,25,200,125]
[[root.children.children.children]]
kind='list'
id='list_matches'
rect=[0,0,200,100]
font={role='ui',size=12}
[[root.children.children]]
kind='entry'
id='edit_page'
rect=[90,205,130,225]
font={role='ui',size=12}
";

/// The entry's hint (Q-2525), over the entry, with a layout text of its own.
const HINT: &str = "
[[root.children.children]]
kind='text'
id='text_hint'
rect=[0,0,100,20]
font={role='ui',size=12}
text={literal='Layout hint'}
";

/// The three hint strings, each its mode's.
const HINT_STRINGS: &str = r#"
"quests.guide.hint.level" = "Enter a level"
"quests.guide.hint.place" = "Enter a place"
"quests.guide.hint.name" = "Enter a title"
"#;

/// "Field work" and "Supplies" under "Practice field", "Bring supplies" under "Reset points", all of levels 5 to 9;
/// "Practice target" (levels 20 to 30) under "Practice field".
fn session(search: bool) -> (Front, Clock) {
    let layout = if search {
        format!("{GUIDE}{SEARCH}")
    } else {
        GUIDE.to_owned()
    };
    session_from(&layout, None)
}

/// The guide of [session] with the search controls, `text_hint` over the entry and `strings` as the package's
/// `quests` strings (Q-2525).
fn hint_session(strings: &str) -> (Front, Clock) {
    session_from(&format!("{GUIDE}{SEARCH}{HINT}"), Some(strings))
}

fn session_from(layout: &str, strings: Option<&str>) -> (Front, Clock) {
    let mut source = audit::audit_source(
        &[("helper", layout), ("quest_viewer", ""), ("quest_map", "")],
        "[nqp.helper]
tabs=[{tab='guide',groups=['group_questguide']},{tab='quests',groups=['quests']}]
[nqp.guide]
per_page=1",
    )
    .with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "bind=[{action='window:helper',keys=['F10']}]",
    );
    if let Some(strings) = strings {
        source.insert("strings/en/quests.toml", strings);
    }
    let (mut front, mut clock, _) = crate::movement_session_from(WorldScript::new(OWN), &source, |content| {
        add_quest_table(
            content,
            "quest_headings",
            "[[row]]\nid=1\ntitle='fixture.warp'\norder=1\n[[row]]\nid=2\ntitle='fixture.bill'\norder=2",
        );
        add_quest_table(
            content,
            "quests",
            "[[row]]
id=1
title='fixture.title'
heading=1
level_min=5
level_max=9
[[row]]
id=2
title='fixture.goal'
heading=2
level_min=5
level_max=9
[[row]]
id=3
title='fixture.item'
heading=1
level_min=5
level_max=9
[[row]]
id=4
title='fixture.kill'
heading=1
level_min=20
level_max=30",
        );
        add_quest_table(
            content,
            "quest_steps",
            "[[row]]\nquest=1\nstep=1\nvariant=0\n[[row]]\nquest=2\nstep=1\nvariant=0\n\
             [[row]]\nquest=3\nstep=1\nvariant=0\n[[row]]\nquest=4\nstep=1\nvariant=0",
        );
    });
    toggle(&mut front, &mut clock);
    assert!(visible(&front, "helper"));
    (front, clock)
}

/// F10 pressed and released: the journal opens or closes.
fn toggle(front: &mut Front, clock: &mut Clock) {
    crate::key(front, KeyCode::F10, true);
    clock.run(front);
    crate::key(front, KeyCode::F10, false);
    clock.run(front);
}

fn press(front: &mut Front, clock: &mut Clock, code: KeyCode, key: NamedKey) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical: LogicalKey::Named(key),
            location: Default::default(),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
    }
}

/// A click in `role`'s entry, its text erased with End and Backspace, then `text` typed.
fn type_in(front: &mut Front, clock: &mut Clock, role: &str, text: &str) {
    ui_click(front, clock, "helper", role);
    press(front, clock, KeyCode::End, NamedKey::End);
    for _ in 0..text_control(front, "helper", role).chars().count() {
        press(front, clock, KeyCode::Backspace, NamedKey::Backspace);
    }
    assert_eq!(text_control(front, "helper", role), "", "{role} is erased");
    front.queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
    clock.run(front);
}

/// A press on the helper's background, near its bottom-right corner, outside every control: no entry has the
/// keyboard after it.
fn blur(front: &mut Front, clock: &mut Clock) {
    let id = front.ui.windows.named_window("helper").unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    let [_, _, r, b] = tree.node(tree.root().unwrap()).unwrap().rect;
    let position = CursorPosition {
        x: f64::from(r - 4),
        y: f64::from(b - 4),
    };
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(front);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        clock.run(front);
    }
    assert!(
        front
            .ui
            .windows
            .window(id)
            .unwrap()
            .tree
            .focused_entry()
            .is_none()
    );
}

/// `text` typed in `edit_level`, then Enter.
fn search(front: &mut Front, clock: &mut Clock, text: &str) {
    type_in(front, clock, "edit_level", text);
    press(front, clock, KeyCode::Enter, NamedKey::Enter);
}

fn shown(front: &Front, role: &str) -> bool {
    let id = front.ui.windows.named_window("helper").unwrap();
    let node = front.hud().unwrap().m10_control("helper", role).unwrap();
    front.ui.windows.window(id).unwrap().tree.is_visible(node)
}

fn entry(front: &Front) -> String {
    text_control(front, "helper", "edit_level")
}

/// The guide's page as `edit_page` and `text_page` show it, and the title on it.
fn page(front: &Front) -> (String, String, String) {
    (
        text_control(front, "helper", "edit_page"),
        text_control(front, "helper", "text_page"),
        text_control(front, "helper", "btn_title0"),
    )
}

/// Page `page` of `pages` showing `title`; all empty without results.
fn at(page: &str, pages: &str, title: &str) -> (String, String, String) {
    let pages = if pages.is_empty() {
        String::new()
    } else {
        format!("/{pages}")
    };
    (page.into(), pages, title.into())
}

fn matches(front: &Front) -> Vec<String> {
    let id = front.ui.windows.named_window("helper").unwrap();
    let node = front
        .hud()
        .unwrap()
        .m10_control("helper", "list_matches")
        .unwrap();
    let control = &front
        .ui
        .windows
        .window(id)
        .unwrap()
        .tree
        .node(node)
        .unwrap()
        .control;
    let rows = match control {
        cs_ui::controls::ControlState::List(list) => Some(list.rows()),
        _ => None,
    };
    rows.unwrap().iter().map(|row| row.text.clone()).collect()
}

fn choose(front: &mut Front, clock: &mut Clock, mode: &str) {
    ui_click(front, clock, "helper", "btn_modes_open");
    assert!(
        shown(front, "group_modes") && shown(front, "btn_modes_close") && !shown(front, "btn_modes_open")
    );
    ui_click(front, clock, "helper", &format!("btn_mode_{mode}"));
    assert!(!shown(front, "group_modes"), "choosing {mode} closes the group");
    assert!(shown(front, "btn_modes_open") && !shown(front, "btn_modes_close"));
}

/// A click on row `row` of `list_matches`, its rows 20 px high.
fn pick(front: &mut Front, clock: &mut Clock, row: i32) {
    let id = front.ui.windows.named_window("helper").unwrap();
    let node = front
        .hud()
        .unwrap()
        .m10_control("helper", "list_matches")
        .unwrap();
    let tree = &mut front.ui.windows.window_mut(id).unwrap().tree;
    let target = tree.node_mut(node).unwrap();
    let list = match &mut target.control {
        cs_ui::controls::ControlState::List(list) => Some(list),
        _ => None,
    };
    list.unwrap().set_row_height(20.0);
    let [l, t, r, _] = target.rect;
    let position = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + row * 20 + 10),
    };
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(front);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        clock.run(front);
    }
}

// `level` is the first mode and searches as before; choosing it again puts the player's level back and searches it.
#[test]
fn nqp_048_q2501_level_mode_searches_the_level_and_choosing_it_puts_the_players_level_back() {
    let (mut front, mut clock) = session(true);
    assert!(
        !shown(&front, "group_modes") && !shown(&front, "btn_modes_close") && shown(&front, "btn_modes_open")
    );
    assert!(!shown(&front, "group_matches"));
    assert_eq!(entry(&front), "7");
    assert_eq!(page(&front), at("1", "3", "Field work"));
    search(&mut front, &mut clock, "x6a");
    assert_eq!(entry(&front), "6", "the level entry keeps the layout's digits");
    assert_eq!(page(&front), at("1", "3", "Field work"));
    search(&mut front, &mut clock, "2");
    assert_eq!(page(&front), at("", "", ""), "no quest of level 2");
    assert_eq!(entry(&front), "2", "a level search keeps its entry");
    assert!(
        !shown(&front, "group_matches"),
        "no list of matches in level mode"
    );
    choose(&mut front, &mut clock, "level");
    assert_eq!(entry(&front), "7");
    assert_eq!(page(&front), at("1", "3", "Field work"));
}

// `place` lists the quests of the player's level under the entered heading, the text as it is; no such heading
// leaves the list. The entry is emptied after each search and takes any characters.
#[test]
fn nqp_048_q2501_place_lists_the_players_quests_under_the_entered_heading() {
    let (mut front, mut clock) = session(true);
    ui_click(&mut front, &mut clock, "helper", "btn_up");
    assert_eq!(page(&front), at("2", "3", "Bring supplies"));
    choose(&mut front, &mut clock, "place");
    assert_eq!(entry(&front), "", "choosing a mode empties the entry");
    assert_eq!(
        page(&front),
        at("2", "3", "Bring supplies"),
        "choosing place leaves the list"
    );

    search(&mut front, &mut clock, "Reset points");
    assert_eq!(page(&front), at("1", "1", "Bring supplies"));
    assert_eq!(entry(&front), "");
    type_in(&mut front, &mut clock, "edit_level", "Practice field");
    assert_eq!(entry(&front), "Practice field", "letters go in");
    ui_click(&mut front, &mut clock, "helper", "btn_check");
    assert_eq!(page(&front), at("1", "2", "Field work"));
    ui_click(&mut front, &mut clock, "helper", "btn_up");
    assert_eq!(
        page(&front),
        at("2", "2", "Supplies"),
        "the quest of another level is left out"
    );
    assert_eq!(entry(&front), "");

    for text in ["Nowhere", "practice FIELD", "Practice"] {
        search(&mut front, &mut clock, text);
        assert_eq!(page(&front), at("2", "2", "Supplies"), "{text} leaves the list");
        assert_eq!(entry(&front), "", "{text}");
    }
}

// `name` lists the quests of the player's level when chosen; the entered title turns to its page, the text as it is;
// none leaves the page.
#[test]
fn nqp_048_q2501_name_turns_to_the_page_of_the_entered_title() {
    let (mut front, mut clock) = session(true);
    choose(&mut front, &mut clock, "place");
    search(&mut front, &mut clock, "Reset points");
    assert_eq!(page(&front), at("1", "1", "Bring supplies"));
    choose(&mut front, &mut clock, "name");
    assert_eq!(entry(&front), "");
    assert_eq!(
        page(&front),
        at("1", "3", "Field work"),
        "choosing name lists the player's level"
    );

    search(&mut front, &mut clock, "Supplies");
    assert_eq!(page(&front), at("3", "3", "Supplies"));
    assert_eq!(entry(&front), "");
    for text in ["Practice target", "field work", "Field"] {
        search(&mut front, &mut clock, text);
        assert_eq!(page(&front), at("3", "3", "Supplies"), "{text} leaves the page");
        assert_eq!(entry(&front), "", "{text}");
    }
    type_in(&mut front, &mut clock, "edit_level", "Bring supplies");
    ui_click(&mut front, &mut clock, "helper", "btn_check");
    assert_eq!(page(&front), at("2", "3", "Bring supplies"));
}

// While the text is not empty, `list_matches` shows the headings (`place`) or titles (`name`) of the player's level
// that contain it, case ignored; a click on one puts it in the entry and hides the group, which is also hidden with
// no match, an empty entry or in `level` mode.
#[test]
fn nqp_048_q2501_matches_while_typing_ignore_case_and_a_pick_fills_the_entry() {
    let (mut front, mut clock) = session(true);
    type_in(&mut front, &mut clock, "edit_level", "1");
    assert!(!shown(&front, "group_matches"), "level mode");

    choose(&mut front, &mut clock, "name");
    type_in(&mut front, &mut clock, "edit_level", "SUPP");
    assert!(shown(&front, "group_matches"));
    assert_eq!(matches(&front), ["Bring supplies", "Supplies"]);
    pick(&mut front, &mut clock, 1);
    assert_eq!(entry(&front), "Supplies");
    assert!(!shown(&front, "group_matches"), "a pick hides the group");
    ui_click(&mut front, &mut clock, "helper", "btn_check");
    assert_eq!(page(&front), at("3", "3", "Supplies"));

    type_in(&mut front, &mut clock, "edit_level", "target");
    assert!(
        !shown(&front, "group_matches"),
        "the title of another level is no match"
    );
    type_in(&mut front, &mut clock, "edit_level", "fiel");
    assert_eq!(matches(&front), ["Field work"]);
    assert!(shown(&front, "group_matches"));
    press(&mut front, &mut clock, KeyCode::Backspace, NamedKey::Backspace);
    assert_eq!(matches(&front), ["Field work"]);
    for _ in 0..3 {
        press(&mut front, &mut clock, KeyCode::Backspace, NamedKey::Backspace);
    }
    assert!(!shown(&front, "group_matches"), "an empty entry");

    choose(&mut front, &mut clock, "place");
    type_in(&mut front, &mut clock, "edit_level", "pRaCtIcE");
    assert_eq!(matches(&front), ["Practice field"], "headings once each");
    type_in(&mut front, &mut clock, "edit_level", "E");
    assert_eq!(
        matches(&front),
        ["Practice field", "Reset points"],
        "in the journal's order"
    );
    pick(&mut front, &mut clock, 0);
    assert_eq!(entry(&front), "Practice field");
    assert!(!shown(&front, "group_matches"));
    ui_click(&mut front, &mut clock, "helper", "edit_level");
    press(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(page(&front), at("1", "2", "Field work"));
}

// `edit_page` shows the page, takes digits only, and Enter, `btn_up` and `btn_down` count from the page entered in
// it, limited to the pages there are; `text_page` then shows `quests.guide.pages`.
#[test]
fn nqp_048_q2501_page_entry_counts_from_the_entered_page_up_to_the_last() {
    let (mut front, mut clock) = session(true);
    assert_eq!(page(&front), at("1", "3", "Field work"));
    type_in(&mut front, &mut clock, "edit_page", "x2y");
    assert_eq!(text_control(&front, "helper", "edit_page"), "2", "digits only");
    press(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(page(&front), at("2", "3", "Bring supplies"));

    type_in(&mut front, &mut clock, "edit_page", "99");
    press(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(
        page(&front),
        at("3", "3", "Supplies"),
        "past the last page is the last"
    );
    type_in(&mut front, &mut clock, "edit_page", "0");
    press(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(page(&front), at("1", "3", "Field work"));

    type_in(&mut front, &mut clock, "edit_page", "2");
    ui_click(&mut front, &mut clock, "helper", "btn_up");
    assert_eq!(
        page(&front),
        at("3", "3", "Supplies"),
        "btn_up counts from the page entered"
    );
    type_in(&mut front, &mut clock, "edit_page", "50");
    ui_click(&mut front, &mut clock, "helper", "btn_up");
    assert_eq!(page(&front), at("3", "3", "Supplies"));
    type_in(&mut front, &mut clock, "edit_page", "70");
    ui_click(&mut front, &mut clock, "helper", "btn_down");
    assert_eq!(
        page(&front),
        at("2", "3", "Bring supplies"),
        "btn_down from past the last"
    );
    ui_click(&mut front, &mut clock, "helper", "btn_down");
    assert_eq!(page(&front), at("1", "3", "Field work"));

    // Without the keyboard the entered page is not counted from.
    type_in(&mut front, &mut clock, "edit_page", "3");
    blur(&mut front, &mut clock);
    ui_click(&mut front, &mut clock, "helper", "btn_up");
    assert_eq!(
        page(&front),
        at("2", "3", "Bring supplies"),
        "from the page shown"
    );
}

// A shown tab starts with the modes closed, in the mode last used: after another tab and after closing the journal.
#[test]
fn nqp_048_q2501_a_shown_tab_starts_closed_in_the_mode_last_used() {
    let (mut front, mut clock) = session(true);
    choose(&mut front, &mut clock, "name");
    ui_click(&mut front, &mut clock, "helper", "btn_modes_open");
    type_in(&mut front, &mut clock, "edit_level", "supp");
    assert!(shown(&front, "group_modes") && shown(&front, "group_matches"));

    ui_click(&mut front, &mut clock, "helper", "btn_tab_quests");
    ui_click(&mut front, &mut clock, "helper", "btn_tab_guide");
    assert!(!shown(&front, "group_modes") && !shown(&front, "group_matches"));
    assert!(shown(&front, "btn_modes_open") && !shown(&front, "btn_modes_close"));
    search(&mut front, &mut clock, "Supplies");
    assert_eq!(page(&front), at("3", "3", "Supplies"), "still in name mode");

    ui_click(&mut front, &mut clock, "helper", "btn_modes_open");
    // The entry keeps the keyboard through button clicks; a press on the window's background takes it away.
    blur(&mut front, &mut clock);
    toggle(&mut front, &mut clock);
    assert!(!visible(&front, "helper"));
    toggle(&mut front, &mut clock);
    assert!(visible(&front, "helper"));
    assert!(!shown(&front, "group_modes") && shown(&front, "btn_modes_open"));
    assert_eq!(entry(&front), "", "not the level: the mode is name");
    assert_eq!(page(&front), at("1", "3", "Field work"));
    search(&mut front, &mut clock, "Bring supplies");
    assert_eq!(page(&front), at("2", "3", "Bring supplies"), "still in name mode");
}

// Without the search controls the guide searches by level as before: digits only, the entry kept, `quests.guide.page`.
#[test]
fn nqp_048_q2501_a_layout_without_the_search_controls_searches_by_level() {
    let (mut front, mut clock) = session(false);
    for role in [
        "btn_modes_open",
        "group_modes",
        "list_matches",
        "edit_page",
        "text_hint",
    ] {
        assert!(
            front.hud().unwrap().m10_control("helper", role).is_none(),
            "{role}"
        );
    }
    let page = |front: &Front| {
        (
            text_control(front, "helper", "text_page"),
            text_control(front, "helper", "btn_title0"),
        )
    };
    assert_eq!(entry(&front), "7");
    assert_eq!(page(&front), ("1 / 3".into(), "Field work".into()));
    ui_click(&mut front, &mut clock, "helper", "btn_up");
    assert_eq!(page(&front), ("2 / 3".into(), "Bring supplies".into()));
    search(&mut front, &mut clock, "Supplies");
    assert_eq!(entry(&front), "", "letters stay out");
    assert_eq!(page(&front), ("2 / 3".into(), "Bring supplies".into()));
    search(&mut front, &mut clock, "2");
    assert_eq!(entry(&front), "2");
    assert_eq!(page(&front), (String::new(), String::new()));
    search(&mut front, &mut clock, "6");
    assert_eq!(page(&front), ("1 / 3".into(), "Field work".into()));
}

/// What `text_hint` draws: `None` while it is hidden, its own text, or the layout's while it has none.
fn hint(front: &Front) -> Option<String> {
    use cs_formats::layout::{NodeKind, TextValue};
    if !shown(front, "text_hint") {
        return None;
    }
    let id = front.ui.windows.named_window("helper").unwrap();
    let node = front.hud().unwrap().m10_control("helper", "text_hint").unwrap();
    let node = front.ui.windows.window(id).unwrap().tree.node(node).unwrap();
    let layout = match &node.kind {
        NodeKind::Text(spec) => match &spec.text {
            Some(TextValue::Literal(text)) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    };
    let text = node.text.clone().or(layout);
    assert!(
        text.is_some(),
        "the hint has no text of its own and no layout text"
    );
    text
}

fn some(text: &str) -> Option<String> {
    Some(text.into())
}

/// Erases `edit_level` with End and Backspace, keeping the keyboard in it.
fn erase(front: &mut Front, clock: &mut Clock) {
    ui_click(front, clock, "helper", "edit_level");
    press(front, clock, KeyCode::End, NamedKey::End);
    for _ in 0..entry(front).chars().count() {
        press(front, clock, KeyCode::Backspace, NamedKey::Backspace);
    }
    assert_eq!(entry(front), "");
}

// Q-2525: `text_hint` shows while `edit_level` is empty, with or without the keyboard, and is hidden while it holds
// any text; it reads the mode's string. A search in `place` or `name` empties the entry, so the hint shows again.
#[test]
fn nqp_048_q2525_the_hint_shows_while_the_entry_is_empty_in_its_mode_s_string() {
    let (mut front, mut clock) = hint_session(HINT_STRINGS);
    assert_eq!(entry(&front), "7");
    assert_eq!(hint(&front), None, "the journal opens with the level filled in");
    erase(&mut front, &mut clock);
    assert_eq!(
        hint(&front),
        some("Enter a level"),
        "an empty entry, with the keyboard"
    );
    blur(&mut front, &mut clock);
    assert_eq!(hint(&front), some("Enter a level"), "and without it");
    type_in(&mut front, &mut clock, "edit_level", "5");
    assert_eq!(hint(&front), None, "a typed level hides it");
    ui_click(&mut front, &mut clock, "helper", "btn_check");
    assert_eq!(entry(&front), "5", "a level search keeps its entry");
    assert_eq!(hint(&front), None);

    choose(&mut front, &mut clock, "place");
    assert_eq!(
        hint(&front),
        some("Enter a place"),
        "choosing a mode empties the entry"
    );
    type_in(&mut front, &mut clock, "edit_level", "Reset");
    assert_eq!(hint(&front), None);
    type_in(&mut front, &mut clock, "edit_level", "Reset points");
    press(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(page(&front), at("1", "1", "Bring supplies"));
    assert_eq!(entry(&front), "");
    assert_eq!(
        hint(&front),
        some("Enter a place"),
        "a place search empties the entry"
    );

    choose(&mut front, &mut clock, "name");
    assert_eq!(hint(&front), some("Enter a title"));
    type_in(&mut front, &mut clock, "edit_level", "SUPP");
    assert_eq!(hint(&front), None);
    pick(&mut front, &mut clock, 1);
    assert_eq!(entry(&front), "Supplies");
    assert_eq!(hint(&front), None, "a pick fills the entry");
    ui_click(&mut front, &mut clock, "helper", "btn_check");
    assert_eq!(page(&front), at("3", "3", "Supplies"));
    assert_eq!(entry(&front), "");
    assert_eq!(
        hint(&front),
        some("Enter a title"),
        "a name search empties the entry"
    );

    // Another tab and back keeps the empty entry and its hint; reopening in name mode starts empty too.
    ui_click(&mut front, &mut clock, "helper", "btn_tab_quests");
    ui_click(&mut front, &mut clock, "helper", "btn_tab_guide");
    assert_eq!(hint(&front), some("Enter a title"));
    blur(&mut front, &mut clock);
    toggle(&mut front, &mut clock);
    assert!(!visible(&front, "helper"));
    toggle(&mut front, &mut clock);
    assert!(visible(&front, "helper"));
    assert_eq!(entry(&front), "");
    assert_eq!(hint(&front), some("Enter a title"));
    choose(&mut front, &mut clock, "level");
    assert_eq!(entry(&front), "7");
    assert_eq!(hint(&front), None, "level mode puts the player's level back");
}

// Q-2525: a mode without its string keeps the layout's text; one with it reads it.
#[test]
fn nqp_048_q2525_a_mode_without_its_string_keeps_the_layout_text() {
    let (mut front, mut clock) = hint_session("\"quests.guide.hint.place\" = \"Enter a place\"\n");
    erase(&mut front, &mut clock);
    assert_eq!(hint(&front), some("Layout hint"), "no level string");
    choose(&mut front, &mut clock, "place");
    assert_eq!(hint(&front), some("Enter a place"));
    choose(&mut front, &mut clock, "name");
    assert_eq!(hint(&front), some("Layout hint"), "no name string");
}
