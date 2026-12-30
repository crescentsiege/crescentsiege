//! CSC-052 (Q-2447): the alliance in a window of its own.

use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};
use cs_ui::{
    BoxAnswer,
    controls::ControlState,
    input::{CursorPosition, InputEvent},
    tree::ButtonVisual,
};

use super::{CONFIG, DECISION, WINDOW, click, corner, info, record, shown, status_tab, window_fixture_with};
use crate::front::social_test::Fixture;

const ALLY: &str = "alliance_window";

/// Four clan entries of two officers each, a tab, the clan tab, the count, the notice and its editor, and the
/// remove confirm.
const ALLIANCE: &str = r#"
[alliances.window]
tabs = {btn_state = "btn_status"}
clan_tab = "btn_clan"
count = "text_union_count"
count_text = "clans_window.union_count"
notice_text = "text_notice"
notice = {button = "btn_knights_notice", group = "group_notice", entry = "group_notice/edit_notice", count = "group_notice/text_byte", ok = "group_notice/btn_notice_ok", cancel = "group_notice/btn_notice_cancel"}
remove_confirm = {group = "group_purge", text = "group_purge/str_purge", message = "clans_window.purge", ok = "group_purge/btn_purge_ok", cancel = "group_purge/btn_purge_cancel"}
[[alliances.window.clans]]
group = "group_clan_0"
select = "group_clan_0/btn_selected"
name = "group_clan_0/text_knights_name"
officers = [{group = "group_clan_0/group_member_0", duty = "group_clan_0/group_member_0/text_duty", name = "group_clan_0/group_member_0/text_character"}, {group = "group_clan_0/group_member_1", duty = "group_clan_0/group_member_1/text_duty", name = "group_clan_0/group_member_1/text_character"}]
[[alliances.window.clans]]
group = "group_clan_1"
select = "group_clan_1/btn_selected"
name = "group_clan_1/text_knights_name"
officers = [{group = "group_clan_1/group_member_0", duty = "group_clan_1/group_member_0/text_duty", name = "group_clan_1/group_member_0/text_character"}, {group = "group_clan_1/group_member_1", duty = "group_clan_1/group_member_1/text_duty", name = "group_clan_1/group_member_1/text_character"}]
[[alliances.window.clans]]
group = "group_clan_2"
select = "group_clan_2/btn_selected"
name = "group_clan_2/text_knights_name"
officers = [{group = "group_clan_2/group_member_0", duty = "group_clan_2/group_member_0/text_duty", name = "group_clan_2/group_member_0/text_character"}, {group = "group_clan_2/group_member_1", duty = "group_clan_2/group_member_1/text_duty", name = "group_clan_2/group_member_1/text_character"}]
[[alliances.window.clans]]
group = "group_clan_3"
select = "group_clan_3/btn_selected"
name = "group_clan_3/text_knights_name"
officers = [{group = "group_clan_3/group_member_0", duty = "group_clan_3/group_member_0/text_duty", name = "group_clan_3/group_member_0/text_character"}, {group = "group_clan_3/group_member_1", duty = "group_clan_3/group_member_1/text_duty", name = "group_clan_3/group_member_1/text_character"}]
"#;

fn ally_paths() -> Vec<String> {
    let mut paths: Vec<String> = [
        "text_knightsname",
        "text_knights_duty",
        "text_knightsgrade",
        "img_symbol",
        "btn_refresh",
        "btn_knights",
        "btn_remove",
        "btn_knights_leave",
        "btn_close",
        "btn_state",
        "btn_clan",
        "text_union_count",
        "text_notice",
        "scrollbar_notice",
        "btn_knights_notice",
        "group_notice",
        "group_notice/edit_notice",
        "group_notice/text_byte",
        "group_notice/btn_notice_ok",
        "group_notice/btn_notice_cancel",
        "group_purge",
        "group_purge/str_purge",
        "group_purge/btn_purge_ok",
        "group_purge/btn_purge_cancel",
    ]
    .map(str::to_owned)
    .to_vec();
    for clan in 0..4 {
        let group = format!("group_clan_{clan}");
        paths.push(group.clone());
        paths.push(format!("{group}/btn_selected"));
        paths.push(format!("{group}/text_knights_name"));
        for officer in 0..2 {
            let row = format!("{group}/group_member_{officer}");
            paths.push(row.clone());
            paths.push(format!("{row}/text_duty"));
            paths.push(format!("{row}/text_character"));
        }
    }
    paths
}

/// The clan window's fixture with the alliance window; `extra` is the profile beyond `alliances.window`.
fn ally_fixture(extra: &str, window: bool) -> Fixture {
    let paths = ally_paths();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let alliance = if window { ALLIANCE } else { "" };
    window_fixture_with(&format!("{extra}\n{alliance}"), &[(ALLY, &paths[..])])
}

/// An allied clan as the protocol carries it (specs/32 `AllianceList`, with `officers`, Q-2447).
fn ally(clan: u32, name: &str, officers: &[(&str, u8)]) -> p::AllianceClan {
    p::AllianceClan {
        clan,
        name: name.into(),
        members: 5,
        symbol: 0,
        officers: officers
            .iter()
            .map(|&(name, duty)| p::AllianceOfficer {
                name: name.into(),
                duty,
            })
            .collect(),
    }
}

/// An `AllianceList` with the alliance's notice (Q-2447).
fn list(f: &mut Fixture, leader: u32, clans: Vec<p::AllianceClan>, notice: &str) {
    f.reply(Reply::AllianceList(p::AllianceList {
        leader,
        clans,
        notice: notice.into(),
    }));
}

fn ally_visible(f: &Fixture, path: &str) -> bool {
    let tree = &f.front.ui.windows.window(f.window(ALLY)).unwrap().tree;
    tree.is_visible(f.control(ALLY, path))
}

fn enabled(f: &Fixture, path: &str) -> bool {
    !f.node(ALLY, path).disabled
}

fn selected(f: &Fixture, entry: usize) -> bool {
    let ControlState::Button(button) = &f.node(ALLY, &format!("group_clan_{entry}/btn_selected")).control
    else {
        panic!("not a button")
    };
    button.checked()
}

fn names(f: &Fixture) -> Vec<(bool, &str)> {
    (0..4)
        .map(|entry| {
            (
                ally_visible(f, &format!("group_clan_{entry}")),
                f.text(ALLY, &format!("group_clan_{entry}/text_knights_name")),
            )
        })
        .collect()
}

/// The two buttons that only some members see, and the notice's.
fn buttons(f: &Fixture) -> [bool; 3] {
    ["btn_remove", "btn_knights_leave", "btn_knights_notice"].map(|path| ally_visible(f, path))
}

/// CSC-052 (Q-2447): `btn_union` shows the alliance window where `clan_window` was and asks for the list. The leading
/// clan's member with `alliance` sees `btn_remove`, enabled only while another clan is selected, and the notice's
/// button; a member with `alliance` of another clan sees `btn_knights_leave`, which asks first; a member without the
/// permission sees none of them. `btn_knights` returns to the clan window and a tab to `status`, each in the alliance
/// window's place.
#[test]
fn csc_052_q2447_a_leader_and_a_member_of_another_clan_see_their_buttons() {
    let mut f = ally_fixture(CONFIG, true);
    info(&mut f, 1, Some(record(5, true)));
    f.front.open_clan_page();
    assert!(shown(&f, WINDOW));
    f.requests();
    click(&mut f, WINDOW, "btn_union");
    assert!(shown(&f, ALLY) && !shown(&f, WINDOW));
    assert_eq!(corner(&f, ALLY), corner(&f, WINDOW));
    assert_eq!(
        f.requests(),
        [Request::AllianceListRequest(p::AllianceListRequest {})]
    );
    list(
        &mut f,
        9,
        vec![ally(9, "Paper Lanterns", &[]), ally(11, "Glass Kites", &[])],
        "",
    );
    assert_eq!(buttons(&f), [true, false, true]);
    assert!(!enabled(&f, "btn_remove"));
    click(&mut f, ALLY, "group_clan_1/btn_selected");
    assert!(selected(&f, 1) && enabled(&f, "btn_remove"));
    click(&mut f, ALLY, "group_clan_0/btn_selected");
    assert!(selected(&f, 0) && !selected(&f, 1));
    assert!(!enabled(&f, "btn_remove"), "the own clan is not removed");

    // A member with `alliance` of another clan: its leader comes first, and leaving asks.
    info(&mut f, 2, Some(record(5, false)));
    list(
        &mut f,
        11,
        vec![ally(9, "Paper Lanterns", &[]), ally(11, "Glass Kites", &[])],
        "",
    );
    assert_eq!(names(&f)[..2], [(true, "Glass Kites"), (true, "Paper Lanterns")]);
    assert_eq!(buttons(&f), [false, true, false]);
    f.requests();
    click(&mut f, ALLY, "btn_knights_leave");
    assert!(f.front.clan.decisions.contains_key(DECISION));
    f.answer(DECISION, BoxAnswer::No);
    assert!(f.requests().is_empty());
    // Without the permission none of the three shows.
    info(&mut f, 3, Some(record(5, false)));
    f.front.advance_clan();
    assert_eq!(buttons(&f), [false, false, false]);

    // `btn_knights` returns to the clan window, a tab to `status`, each where the alliance window was.
    let window = f.window(ALLY);
    f.front.ui.windows.offset_window(window, [7, 5]);
    let at = corner(&f, ALLY);
    click(&mut f, ALLY, "btn_knights");
    assert!(shown(&f, WINDOW) && !shown(&f, ALLY));
    assert_eq!(corner(&f, WINDOW), at);
    click(&mut f, WINDOW, "btn_union");
    assert!(shown(&f, ALLY) && !shown(&f, WINDOW));
    click(&mut f, ALLY, "btn_state");
    assert!(shown(&f, "status") && !shown(&f, ALLY));
    assert_eq!(corner(&f, "status"), at);
    assert_eq!(status_tab(&f).as_deref(), Some("status_page"));
}

/// CSC-052 (Q-2447): `window:alliance` opens the window; the i-th clan of the list fills the i-th entry, the leading
/// clan first, each officer its row with the duty's label, and an entry or officer without data hides its group.
/// `count` shows `count_text` and `notice_text` the notice; outside an alliance the count is 0 and the rest empty.
#[test]
fn csc_052_q2447_an_alliance_of_one_to_four_clans() {
    let mut f = ally_fixture("", true);
    info(&mut f, 1, Some(record(5, true)));
    f.requests();
    f.front.hud_window("alliance", true);
    assert!(shown(&f, ALLY));
    assert_eq!(
        f.requests(),
        [Request::AllianceListRequest(p::AllianceListRequest {})]
    );
    let others = [(11, "Glass Kites"), (12, "Salt Wind"), (13, "Iron Reeds")];
    for count in 1..=4 {
        // The leading clan comes last in the list and first in the window.
        let mut clans: Vec<_> = others[..count - 1]
            .iter()
            .map(|&(id, name)| ally(id, name, &[("Rook", 1)]))
            .collect();
        clans.push(ally(9, "Paper Lanterns", &[("Mica", 1), ("Aster", 2)]));
        list(&mut f, 9, clans, "Hold the bridge");
        let expected: Vec<(bool, &str)> = ["Paper Lanterns", "Glass Kites", "Salt Wind", "Iron Reeds"]
            .iter()
            .enumerate()
            .map(|(entry, name)| if entry < count { (true, *name) } else { (false, "") })
            .collect();
        assert_eq!(names(&f), expected, "{count} clans");
        assert_eq!(f.text(ALLY, "text_union_count"), format!("{count} clans"));
    }
    assert_eq!(f.text(ALLY, "text_notice"), "Hold the bridge");
    let officer = |f: &Fixture, entry: usize, row: usize| {
        let group = format!("group_clan_{entry}/group_member_{row}");
        (
            ally_visible(f, &group),
            f.text(ALLY, &format!("{group}/text_duty")).to_owned(),
            f.text(ALLY, &format!("{group}/text_character")).to_owned(),
        )
    };
    assert_eq!(officer(&f, 0, 0), (true, "Chief".to_owned(), "Mica".to_owned()));
    assert_eq!(officer(&f, 0, 1), (true, String::new(), "Aster".to_owned()));
    assert_eq!(officer(&f, 1, 0), (true, "Chief".to_owned(), "Rook".to_owned()));
    assert!(!officer(&f, 1, 1).0, "an officer without data hides its group");
    assert_eq!(f.text(ALLY, "text_knightsname"), "Paper Lanterns");

    // Out of the alliance: the count is 0 and the rest is empty.
    info(&mut f, 1, Some(record(0, false)));
    list(&mut f, 0, vec![], "");
    assert_eq!(names(&f), [(false, ""); 4]);
    assert_eq!(f.text(ALLY, "text_union_count"), "0 clans");
    assert_eq!(f.text(ALLY, "text_notice"), "");
    assert_eq!(buttons(&f), [false, false, false]);
}

/// CSC-052 (Q-2447): `btn_remove` asks with `remove_confirm`, whose group takes every press until `ok` sends
/// `AllianceRemove` or `cancel` closes it. The new list without the clan drops its entry and the selection; a clan
/// still in the list stays selected, and a second press on its `select` clears the selection.
#[test]
fn csc_052_q2447_a_removed_clan_leaves_the_list_and_the_selection() {
    let mut f = ally_fixture("", true);
    info(&mut f, 1, Some(record(5, true)));
    f.front.hud_window("alliance", true);
    f.requests();
    let three = || {
        vec![
            ally(9, "Paper Lanterns", &[]),
            ally(11, "Glass Kites", &[]),
            ally(12, "Salt Wind", &[]),
        ]
    };
    list(&mut f, 9, three(), "");
    click(&mut f, ALLY, "group_clan_1/btn_selected");
    click(&mut f, ALLY, "btn_remove");
    assert!(ally_visible(&f, "group_purge"));
    assert_eq!(f.text(ALLY, "group_purge/str_purge"), "Remove Glass Kites?");
    // The confirm takes every press.
    click(&mut f, ALLY, "group_clan_2/btn_selected");
    click(&mut f, ALLY, "btn_close");
    assert!(shown(&f, ALLY) && selected(&f, 1) && !selected(&f, 2));
    assert!(f.requests().is_empty());
    click(&mut f, ALLY, "group_purge/btn_purge_ok");
    assert!(!ally_visible(&f, "group_purge"));
    assert_eq!(
        f.requests(),
        [Request::AllianceRemove(p::AllianceRemove { clan: 11 })]
    );
    list(
        &mut f,
        9,
        vec![ally(9, "Paper Lanterns", &[]), ally(12, "Salt Wind", &[])],
        "",
    );
    assert_eq!(
        names(&f),
        [
            (true, "Paper Lanterns"),
            (true, "Salt Wind"),
            (false, ""),
            (false, "")
        ]
    );
    assert!((0..4).all(|entry| !selected(&f, entry)));
    assert!(!enabled(&f, "btn_remove"));

    // A clan still in the list stays selected; cancel sends nothing; a second press clears the selection.
    click(&mut f, ALLY, "group_clan_1/btn_selected");
    list(
        &mut f,
        9,
        vec![ally(9, "Paper Lanterns", &[]), ally(12, "Salt Wind", &[])],
        "",
    );
    assert!(selected(&f, 1));
    click(&mut f, ALLY, "btn_remove");
    click(&mut f, ALLY, "group_purge/btn_purge_cancel");
    assert!(!ally_visible(&f, "group_purge"));
    assert!(f.requests().is_empty());
    click(&mut f, ALLY, "group_clan_1/btn_selected");
    assert!(!selected(&f, 1) && !enabled(&f, "btn_remove"));
}

/// CSC-052, CSS-072A (Q-2447): the notice editor opens with the alliance's notice; `ok` sends `AllianceNoticeSet`, an
/// empty text included, and keeps the editor until the new list, which closes it. A refusal (`too_long`) prints its
/// line and keeps the editor with its text; `cancel` closes it without sending.
#[test]
fn csc_052_q2447_an_empty_notice_and_one_too_long() {
    let mut f = ally_fixture(
        r#"social.results = [{action = "alliance_notice", code = "*", text = "clans_window.refused"}]"#,
        true,
    );
    info(&mut f, 1, Some(record(5, true)));
    f.front.hud_window("alliance", true);
    f.requests();
    let two = || vec![ally(9, "Paper Lanterns", &[]), ally(11, "Glass Kites", &[])];
    list(&mut f, 9, two(), "Hold the bridge");
    let notice = |text: &str| Request::AllianceNoticeSet(p::AllianceNoticeSet { text: text.into() });

    click(&mut f, ALLY, "btn_knights_notice");
    assert!(ally_visible(&f, "group_notice"));
    assert_eq!(f.text(ALLY, "group_notice/edit_notice"), "Hold the bridge");
    assert_eq!(f.text(ALLY, "group_notice/text_byte"), "15");
    // An empty notice clears it: sent, and the new list closes the editor.
    f.set_entry(ALLY, "group_notice/edit_notice", "");
    click(&mut f, ALLY, "group_notice/btn_notice_ok");
    assert_eq!(f.requests(), [notice("")]);
    assert!(ally_visible(&f, "group_notice"));
    list(&mut f, 9, two(), "");
    assert!(!ally_visible(&f, "group_notice"));
    assert_eq!(f.text(ALLY, "text_notice"), "");

    // One too long is refused: the line, and the editor keeps its text.
    let long = "Hold the bridge until the second bell. ".repeat(8);
    click(&mut f, ALLY, "btn_knights_notice");
    f.set_entry(ALLY, "group_notice/edit_notice", &long);
    click(&mut f, ALLY, "group_notice/btn_notice_ok");
    assert_eq!(f.requests(), [notice(&long)]);
    f.reply(Reply::SocialResult(p::SocialResult {
        action: p::SocialAction::AllianceNotice,
        code: p::SocialCode::TooLong,
        name: Some("Aster".into()),
        amount: None,
        ids: vec![],
        detail: None,
    }));
    assert_eq!(
        f.front
            .hud()
            .unwrap()
            .lines()
            .back()
            .map(|line| line.text.as_str()),
        Some("Refused: Aster")
    );
    assert!(ally_visible(&f, "group_notice"));
    assert_eq!(f.text(ALLY, "group_notice/edit_notice"), long);
    // While the editor is open the rest of the window takes no press.
    click(&mut f, ALLY, "group_clan_1/btn_selected");
    assert!(!selected(&f, 1));
    click(&mut f, ALLY, "group_notice/btn_notice_cancel");
    assert!(!ally_visible(&f, "group_notice"));
    assert!(f.requests().is_empty());
    assert_eq!(f.text(ALLY, "text_notice"), "");
}

/// A button's look and whether it is checked.
fn look(f: &Fixture, path: &str) -> (ButtonVisual, bool) {
    let node = f.node(ALLY, path);
    let ControlState::Button(button) = &node.control else {
        panic!("{path} is not a button")
    };
    (node.button_visual, button.checked())
}

/// One frame with the pointer moved over the middle of `path`, through the window manager's controls pass.
fn point_at(f: &mut Fixture, path: &str) {
    let [l, t, r, b] = f.node(ALLY, path).rect;
    f.front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }));
    f.front.run_ui(&mut crate::front::HeadlessPlatform);
}

/// CSC-052 (Q-2512): `clan_tab` drawn down and the tab not, through an `AllianceList` and the pointer's moves over
/// the tab, over `clan_tab` and away.
fn clan_tab_stays_down(f: &mut Fixture, how: &str) {
    let down = (ButtonVisual::Pressed, true);
    assert!(shown(f, ALLY), "{how}");
    assert_eq!(look(f, "btn_clan"), down, "{how}: shown");
    assert_ne!(
        look(f, "btn_state").0,
        ButtonVisual::Pressed,
        "{how}: the tab is not down"
    );
    list(
        f,
        9,
        vec![ally(9, "Paper Lanterns", &[]), ally(11, "Glass Kites", &[])],
        "",
    );
    assert_eq!(look(f, "btn_clan"), down, "{how}: after the list");
    // The pass reaches the window: the tab under the pointer shows its hover.
    point_at(f, "btn_state");
    assert_eq!(
        look(f, "btn_state"),
        (ButtonVisual::Hover, false),
        "{how}: the tab hovered"
    );
    assert_eq!(look(f, "btn_clan"), down, "{how}: the pointer on the tab");
    point_at(f, "btn_clan");
    assert_eq!(look(f, "btn_clan"), down, "{how}: the pointer on it");
    point_at(f, "text_notice");
    assert_eq!(look(f, "btn_clan"), down, "{how}: the pointer gone");
    assert_eq!(
        look(f, "btn_state"),
        (ButtonVisual::Normal, false),
        "{how}: the tab left"
    );
    assert!(shown(f, ALLY), "{how}: still open");
}

/// CSC-052 (Q-2512): opened from the clan window's `btn_union` or by `window:alliance`, the alliance window draws
/// `clan_tab` down (pressed and checked), as a chosen tab is, and its `tabs` not. It stays down when the list comes
/// and while the pointer moves over it and away.
#[test]
fn csc_052_q2512_the_clan_tab_is_drawn_down_while_the_window_is_open() {
    let mut f = ally_fixture(CONFIG, true);
    info(&mut f, 1, Some(record(5, true)));
    f.front.open_clan_page();
    assert!(shown(&f, WINDOW));
    click(&mut f, WINDOW, "btn_union");
    clan_tab_stays_down(&mut f, "from the clan window");

    let mut f = ally_fixture("", true);
    info(&mut f, 1, Some(record(5, true)));
    f.front.hud_window("alliance", true);
    clan_tab_stays_down(&mut f, "by window:alliance");
}

/// CSC-052: without `alliances.window` no alliance window is bound: `btn_union` shows the leader page in `status` and
/// a member of another clan sees the member page, as CSC-050.
#[test]
fn csc_052_q2447_without_the_key_the_two_pages_open() {
    let mut f = ally_fixture("", false);
    assert!(f.front.hud().unwrap().m11_window(ALLY).is_none());
    info(&mut f, 1, Some(record(5, true)));
    f.front.open_clan_page();
    f.requests();
    click(&mut f, "clan_alt", "btn_union");
    assert!(f.visible("status") && f.visible("alliance_leader"));
    assert_eq!(
        f.requests(),
        [Request::AllianceListRequest(p::AllianceListRequest {})]
    );
    list(
        &mut f,
        9,
        vec![ally(9, "Paper Lanterns", &[]), ally(11, "Glass Kites", &[])],
        "",
    );
    info(&mut f, 2, Some(record(5, false)));
    f.front.advance_clan();
    assert!(f.visible("alliance_member") && !f.visible("alliance_leader"));
}

/// Makes the group `path` of the alliance window as large as the window, so the pointer's walk reaches what it holds
/// (UIS-021): the fixture gives every control, a group too, a cell of its own.
fn open_group(f: &mut Fixture, path: &str) {
    let id = f.window(ALLY);
    let group = f.control(ALLY, path);
    let tree = &mut f.front.ui.windows.window_mut(id).unwrap().tree;
    let rect = tree.node(tree.root().unwrap()).unwrap().rect;
    tree.node_mut(group).unwrap().rect = rect;
}

/// UIS-030A (#234), CSC-052: the selected clan's button is checked and drawn pressed and the others cleared; a cleared
/// one under the pointer draws hover, also when the list comes again with the pointer still on it; selecting it moves
/// the pressed look to it. The clan tab stays down throughout.
#[test]
fn uis_030a_234_alliance_selection_takes_its_look_from_the_checked_state() {
    let mut f = ally_fixture("", true);
    info(&mut f, 1, Some(record(5, true)));
    f.front.hud_window("alliance", true);
    f.requests();
    let clans = || vec![ally(9, "Paper Lanterns", &[]), ally(11, "Glass Kites", &[])];
    let [first, second] = ["group_clan_0/btn_selected", "group_clan_1/btn_selected"];
    list(&mut f, 9, clans(), "");
    click(&mut f, ALLY, second);
    assert_eq!(look(&f, second), (ButtonVisual::Pressed, true));
    assert_eq!(look(&f, first), (ButtonVisual::Normal, false));
    open_group(&mut f, "group_clan_0");
    point_at(&mut f, first);
    assert_eq!(look(&f, first), (ButtonVisual::Hover, false));
    assert_eq!(look(&f, second), (ButtonVisual::Pressed, true));
    list(&mut f, 9, clans(), "");
    assert_eq!(look(&f, first), (ButtonVisual::Hover, false), "the list again");
    assert_eq!(look(&f, second), (ButtonVisual::Pressed, true), "the list again");
    click(&mut f, ALLY, first);
    assert_eq!(look(&f, first), (ButtonVisual::Pressed, true), "selected");
    assert_eq!(look(&f, second), (ButtonVisual::Normal, false), "selected");
    point_at(&mut f, "text_notice");
    assert_eq!(look(&f, first), (ButtonVisual::Pressed, true), "the pointer gone");
    assert_eq!(look(&f, "btn_clan"), (ButtonVisual::Pressed, true));
}
