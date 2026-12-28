//! CSC-025 (Q-2425): the clan in a window of its own.

use cs_formats::layout::NodeKind;
use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};
use cs_ui::{
    UiEvent, UiFrame,
    controls::ControlState,
    input::{CursorPosition, UiInput},
};

use super::{DECISION, LAYOUTS, box_text, click, fixture_with, info, record, show_status};
use crate::front::social_test::Fixture;

const WINDOW: &str = "clan_window";
/// The server's clock when the member list comes.
const NOW: u64 = 1_000_000;

/// Three rows of the window, its tabs, two editors and the page's controls by the same names.
const CONFIG: &str = r#"clans.list_rows = 10
[clans.window]
tabs = {btn_state = "btn_status", btn_more = "btn_extra"}
online_text = "clans_window.online"
last_text = {online = "clans_window.online_now", hours = "clans_window.hours", days = "clans_window.days", unknown = "clans_window.unknown"}
class_pictures = [{classes = [1], nations = [1], suffix = "0"}, {classes = [1, 2], suffix = "5"}]
notice = {button = "btn_clan_notice", group = "group_notice", entry = "group_notice/edit_notice", count = "group_notice/text_byte", ok = "group_notice/btn_ok", cancel = "group_notice/btn_cancel"}
note = {button = "btn_clan_memo", group = "group_memo", entry = "group_memo/edit_memo", count = "group_memo/text_byte", ok = "group_memo/btn_ok", cancel = "group_memo/btn_cancel"}
[[clans.window.rows]]
group = "group_row0"
select = "group_row0/btn_select"
duty = "group_row0/text_duty"
name = "group_row0/text_character"
level = "group_row0/text_level"
note = "group_row0/text_memo"
last = "group_row0/text_last_access"
picture = "group_row0/img_class_"
[[clans.window.rows]]
group = "group_row1"
select = "group_row1/btn_select"
duty = "group_row1/text_duty"
name = "group_row1/text_character"
level = "group_row1/text_level"
note = "group_row1/text_memo"
last = "group_row1/text_last_access"
picture = "group_row1/img_class_"
[[clans.window.rows]]
group = "group_row2"
select = "group_row2/btn_select"
duty = "group_row2/text_duty"
name = "group_row2/text_character"
level = "group_row2/text_level"
note = "group_row2/text_memo"
last = "group_row2/text_last_access"
picture = "group_row2/img_class_"
"#;

fn window_paths() -> Vec<String> {
    let mut paths: Vec<String> = [
        "btn_close",
        "btn_state",
        "btn_more",
        "btn_union",
        "Text_ClansName",
        "Text_clan_online",
        "btn_clan_refresh",
        "Btn_clan_Remove",
        "scrollbar_list",
        "btn_clan_notice",
        "group_notice",
        "group_notice/edit_notice",
        "group_notice/text_byte",
        "group_notice/btn_ok",
        "group_notice/btn_cancel",
        "btn_clan_memo",
        "group_memo",
        "group_memo/edit_memo",
        "group_memo/text_byte",
        "group_memo/btn_ok",
        "group_memo/btn_cancel",
    ]
    .map(str::to_owned)
    .to_vec();
    for row in 0..3 {
        for child in [
            "",
            "/btn_select",
            "/text_duty",
            "/text_character",
            "/text_level",
            "/text_memo",
            "/text_last_access",
            "/img_class_0",
            "/img_class_5",
        ] {
            paths.push(format!("group_row{row}{child}"));
        }
    }
    paths
}

/// The clan fixture with the window's layout, two `status` tabs and the window's strings; `extra` is the profile.
fn window_fixture(extra: &str) -> Fixture {
    window_fixture_with(extra, &[])
}

/// The clan window's fixture with more windows (CSC-052's).
fn window_fixture_with(extra: &str, more: &[(&str, &[&str])]) -> Fixture {
    let paths = window_paths();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let status = ["btn_clan", "btn_knights", "btn_close", "btn_status", "btn_extra"];
    let mut layouts: Vec<(&str, &[&str])> = LAYOUTS
        .iter()
        .map(|&(name, controls)| (name, if name == "status" { &status[..] } else { controls }))
        .collect();
    layouts.push((WINDOW, &paths[..]));
    layouts.extend_from_slice(more);
    let mut f = fixture_with(extra, &layouts, |source| {
        source.insert(
            "strings/en/clans_window.toml",
            r#"
"clans_window.online" = "{count} online"
"clans_window.online_now" = "Here"
"clans_window.hours" = "{count} h ago"
"clans_window.days" = "{count} d ago"
"clans_window.unknown" = "Never"
"clans_window.refused" = "Refused: {name}"
"clans_window.union_count" = "{count} clans"
"clans_window.purge" = "Remove {clan}?"
"#,
        );
        // The status tabs come with the item windows, whose English strings are required.
        source.insert(
            "strings/en/items.toml",
            "'items.cannot_equip'='-'\n'items.destroy_confirm'='-'\n'items.count.quantity'='-'",
        );
        source.insert(
            "profile/ui/items.toml",
            "[iwn.status]\ntabs = [{control='btn_status',window='status_page'},{control='btn_extra',window='extra_page'}]",
        );
    });
    f.reply(Reply::ServerClock(p::ServerClock {
        utc: NOW,
        offset_minutes: 0,
    }));
    f
}

/// A member row as the protocol carries it (specs/32 `ClanMembers`, with `last_online` and `note`, Q-2425).
fn member(
    name: &str,
    duty: u8,
    class: u16,
    online: bool,
    last_online: Option<u64>,
    note: &str,
) -> p::ClanMember {
    p::ClanMember {
        name: name.into(),
        duty,
        level: 10 + u16::from(duty) * 10 + class,
        class,
        online,
        last_online,
        note: note.into(),
    }
}

fn roster(f: &mut Fixture) {
    f.reply(Reply::ClanMembers(p::ClanMembers {
        max: 20,
        members: vec![
            member("Aster", 1, 1, true, None, "Back at dusk"),
            member("Mica", 2, 2, false, Some(NOW - 2 * 3_600 - 59), ""),
            member("Elm", 2, 3, false, None, "Gone fishing"),
            member("Rowan", 1, 1, false, Some(NOW - 3 * 86_400 - 1), ""),
            member("Moss", 2, 2, true, Some(NOW - 10), ""),
        ],
    }));
}

fn shown(f: &Fixture, window: &str) -> bool {
    f.front
        .ui
        .windows
        .window(f.window(window))
        .unwrap()
        .accepts_input()
}

fn corner(f: &Fixture, window: &str) -> [i32; 2] {
    let [x, y, _, _] = f.front.ui.windows.window(f.window(window)).unwrap().rect();
    [x, y]
}

fn visible(f: &Fixture, path: &str) -> bool {
    let tree = &f.front.ui.windows.window(f.window(WINDOW)).unwrap().tree;
    tree.is_visible(f.control(WINDOW, path))
}

fn colour(f: &Fixture, path: &str) -> u32 {
    let NodeKind::Text(text) = &f.node(WINDOW, path).kind else {
        panic!("{path} is not a text")
    };
    text.colour
}

/// Row `row`'s duty, name, level, note and last login, and which class picture shows.
fn row_cells(f: &Fixture, row: usize) -> (Vec<&str>, [bool; 2]) {
    let cells = [
        "text_duty",
        "text_character",
        "text_level",
        "text_memo",
        "text_last_access",
    ]
    .map(|cell| f.text(WINDOW, &format!("group_row{row}/{cell}")))
    .to_vec();
    let pictures = ["0", "5"].map(|suffix| {
        !f.node(WINDOW, &format!("group_row{row}/img_class_{suffix}"))
            .hidden
    });
    (cells, pictures)
}

fn checked(f: &Fixture, path: &str) -> bool {
    let ControlState::Button(button) = &f.node(WINDOW, path).control else {
        panic!("{path} is not a button")
    };
    button.checked()
}

fn input(f: &mut Fixture, events: Vec<UiEvent>) {
    f.front.clan_input(&UiFrame {
        events,
        ..UiFrame::default()
    });
}

fn status_tab(f: &Fixture) -> Option<String> {
    f.front
        .hud()
        .and_then(|hud| hud.item_info.status.tab())
        .map(str::to_owned)
}

/// CSC-025 (Q-2425): the clan tab of `status` and `window:clan` hide `status` and show the clan window where it was,
/// asking for the member list; the window's tabs hide it and show `status` where it was on their status tab. One of
/// the two is open at a time: `status` opened otherwise takes the window's place. `btn_close` and Escape close it.
#[test]
fn csc_025_q2425_tabs_switch_between_status_and_the_clan_window_one_at_a_time() {
    let mut f = window_fixture(CONFIG);
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    f.requests();
    let status = f.window("status");
    f.front.ui.windows.offset_window(status, [40, 30]);
    show_status(&mut f);
    click(&mut f, "status", "btn_clan");
    assert!(shown(&f, WINDOW) && !shown(&f, "status"));
    assert!(!f.visible("clan") && !f.visible("clan_alt"));
    assert_eq!(corner(&f, WINDOW), corner(&f, "status"));
    assert_eq!(f.text(WINDOW, "Text_ClansName"), "Paper Lanterns");
    assert_eq!(
        f.requests(),
        [Request::ClanMembersRequest(p::ClanMembersRequest {})]
    );
    // The window's tab shows `status` where the window was, on that status tab.
    let window = f.window(WINDOW);
    f.front.ui.windows.offset_window(window, [7, 5]);
    click(&mut f, WINDOW, "btn_more");
    assert!(shown(&f, "status") && !shown(&f, WINDOW));
    assert_eq!(corner(&f, "status"), corner(&f, WINDOW));
    assert_eq!(status_tab(&f).as_deref(), Some("extra_page"));
    // `window:clan` opens the window again; the other tab goes back to the first status tab.
    f.front.open_clan_page();
    assert!(shown(&f, WINDOW) && !shown(&f, "status"));
    click(&mut f, WINDOW, "btn_state");
    assert!(shown(&f, "status") && !shown(&f, WINDOW));
    assert_eq!(status_tab(&f).as_deref(), Some("status_page"));
    // `status` shown by other means while the window is open takes its place.
    f.front.open_clan_page();
    f.front.ui.windows.offset_window(window, [3, 3]);
    show_status(&mut f);
    f.front.advance_clan();
    assert!(shown(&f, "status") && !shown(&f, WINDOW));
    assert_eq!(corner(&f, "status"), corner(&f, WINDOW));
    // `btn_close` and Escape close the window.
    f.front.open_clan_page();
    click(&mut f, WINDOW, "btn_close");
    assert!(!shown(&f, WINDOW) && !shown(&f, "status"));
    f.front.open_clan_page();
    assert!(f.front.clan.escape(&mut f.front.ui.windows));
    assert!(!shown(&f, WINDOW));
}

/// CSC-025 (Q-2425), CSC-022, UIS-035A: the members fill the rows in the order received, each with its duty, name,
/// level, note and last login, in the online or offline colour, an offline member keeping duty, level and picture;
/// the first matching class picture shows. The wheel over the rows and `scrollbar_list` scroll them, keeping the
/// selection; a press on a row's `select` selects its member, whom the page buttons act on.
#[test]
fn csc_025_q2425_member_rows_show_columns_and_follow_the_wheel_and_selection() {
    let mut f = window_fixture(CONFIG);
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    roster(&mut f);
    assert_eq!(f.text(WINDOW, "Text_clan_online"), "2 online");
    assert_eq!(
        row_cells(&f, 0),
        (
            vec!["Chief", "Aster", "21", "Back at dusk", "Here"],
            [true, false]
        )
    );
    // Two hours and 59 seconds are 2 full hours; a member offline keeps level and picture.
    assert_eq!(
        row_cells(&f, 1),
        (vec!["", "Mica", "32", "", "2 h ago"], [false, true])
    );
    // Without a time the last login is unknown; a class no row names shows no picture.
    assert_eq!(
        row_cells(&f, 2),
        (vec!["", "Elm", "33", "Gone fishing", "Never"], [false, false])
    );
    assert_eq!(colour(&f, "group_row0/text_character"), 0xff00ff00);
    assert_eq!(colour(&f, "group_row0/text_duty"), 0xff00ff00);
    assert_eq!(colour(&f, "group_row1/text_character"), 0xff808080);
    assert_eq!(colour(&f, "group_row1/text_last_access"), 0xff808080);
    assert!(checked(&f, "group_row0/btn_select"));
    // The wheel over the rows scrolls one line and keeps the selection.
    let [l, t, r, b] = f.node(WINDOW, "group_row1").rect;
    let wheel = UiFrame {
        input: UiInput {
            cursor: Some(CursorPosition {
                x: f64::from(l + r) / 2.0,
                y: f64::from(t + b) / 2.0,
            }),
            ..UiInput::default()
        },
        camera_wheel: [0.0, -1.0],
        ..UiFrame::default()
    };
    f.front.clan_input(&wheel);
    assert_eq!(row_cells(&f, 0).0[1], "Mica");
    // An offline chief keeps the duty; three days and a second are 3 full days.
    assert_eq!(
        row_cells(&f, 2),
        (vec!["Chief", "Rowan", "21", "", "3 d ago"], [true, false])
    );
    assert_eq!(f.front.clan.selected, Some(0));
    assert!(!checked(&f, "group_row0/btn_select"));
    // `scrollbar_list` scrolls to the last line, no further than rows − visible rows.
    let bar = f.control(WINDOW, "scrollbar_list");
    input(&mut f, vec![UiEvent::ValueChanged { node: bar, value: 9 }]);
    assert_eq!(
        (0..3).map(|row| row_cells(&f, row).0[1]).collect::<Vec<_>>(),
        ["Elm", "Rowan", "Moss"]
    );
    // A press on the second row's `select` selects Rowan, whom Remove asks about.
    let select = f.control(WINDOW, "group_row1/btn_select");
    input(&mut f, vec![UiEvent::Down { node: select }]);
    assert_eq!(f.front.clan.selected, Some(3));
    assert!(checked(&f, "group_row1/btn_select"));
    click(&mut f, WINDOW, "Btn_clan_Remove");
    assert_eq!(box_text(&f), "Remove Rowan?");
    assert!(f.front.clan.decisions.contains_key(DECISION));
    // A new list goes back to the first row, selected.
    roster(&mut f);
    assert_eq!(row_cells(&f, 0).0[1], "Aster");
    assert_eq!(f.front.clan.selected, Some(0));
}

/// CSC-025 (Q-2425): the notice button shows only with `me:clan_perm:notice` and opens its editor with the present
/// notice; `count` shows the bytes used and `ok` sends `ClanNoticeSet` and closes. The note button always shows and
/// opens its editor with the player's own note; `ok` sends `ClanMemberNoteSet` and the new member list closes the
/// editor (Q-2443), `cancel` closes without sending.
#[test]
fn csc_025_q2425_the_notice_needs_the_permission_and_the_editors_send_and_close() {
    let mut f = window_fixture(CONFIG);
    info(&mut f, 2, Some(record(0, false)));
    f.front.open_clan_page();
    roster(&mut f);
    f.requests();
    assert!(!visible(&f, "btn_clan_notice"));
    assert!(visible(&f, "btn_clan_memo"));
    assert!(!visible(&f, "group_notice") && !visible(&f, "group_memo"));
    click(&mut f, WINDOW, "btn_clan_notice");
    assert!(!visible(&f, "group_notice"));
    // With the permission the notice button shows and opens the notice.
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    assert!(visible(&f, "btn_clan_notice"));
    click(&mut f, WINDOW, "btn_clan_notice");
    assert!(visible(&f, "group_notice"));
    assert_eq!(f.text(WINDOW, "group_notice/edit_notice"), "Meet at dusk");
    assert_eq!(f.text(WINDOW, "group_notice/text_byte"), "12");
    f.set_entry(WINDOW, "group_notice/edit_notice", "Gather at noon");
    input(&mut f, vec![]);
    assert_eq!(f.text(WINDOW, "group_notice/text_byte"), "14");
    click(&mut f, WINDOW, "group_notice/btn_ok");
    assert!(!visible(&f, "group_notice"));
    assert_eq!(
        f.requests(),
        [Request::ClanNoticeSet(p::ClanNoticeSet {
            text: "Gather at noon".into()
        })]
    );
    // The note editor starts with the own note; cancel sends nothing.
    click(&mut f, WINDOW, "btn_clan_memo");
    assert!(visible(&f, "group_memo"));
    assert_eq!(f.text(WINDOW, "group_memo/edit_memo"), "Back at dusk");
    click(&mut f, WINDOW, "group_memo/btn_cancel");
    assert!(!visible(&f, "group_memo"));
    assert!(f.requests().is_empty());
    click(&mut f, WINDOW, "btn_clan_memo");
    f.set_entry(WINDOW, "group_memo/edit_memo", "Hold the gate");
    click(&mut f, WINDOW, "group_memo/btn_ok");
    assert!(visible(&f, "group_memo"));
    assert_eq!(
        f.requests(),
        [Request::ClanMemberNoteSet(p::ClanMemberNoteSet {
            text: "Hold the gate".into()
        })]
    );
    roster(&mut f);
    assert!(!visible(&f, "group_memo"));
    // Without a clan neither editor button shows.
    info(&mut f, 0, None);
    f.front.advance_clan();
    assert!(!visible(&f, "btn_clan_notice") && !visible(&f, "btn_clan_memo"));
}

/// A refused clan notice or note (specs/32 `SocialResult`, CSS-050A).
fn refused(f: &mut Fixture, code: p::SocialCode) {
    f.reply(Reply::SocialResult(p::SocialResult {
        action: p::SocialAction::ClanNotice,
        code,
        name: Some("Aster".into()),
        amount: None,
        ids: vec![],
        detail: None,
    }));
}

fn last_line(f: &Fixture) -> String {
    f.front
        .hud()
        .unwrap()
        .lines()
        .back()
        .map(|line| line.text.clone())
        .unwrap_or_default()
}

/// CSC-025, CSS-050A (Q-2443): a sent note keeps its editor open with its text. A `clan_notice` refusal then is the
/// note's: its line prints and the editor stays with the text; the next member list after a send closes it. The
/// notice editor's own refusal still prints its line, with its editor closed at `ok` and the note editor untouched,
/// and so does a refusal after the note editor was cancelled.
#[test]
fn csc_025_q2443_a_refused_note_keeps_its_editor_and_the_member_list_closes_it() {
    let mut f = window_fixture(&format!(
        "social.results = [{{action = \"clan_notice\", code = \"*\", text = \"clans_window.refused\"}}]\n{CONFIG}"
    ));
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    roster(&mut f);
    f.requests();
    let note = |text: &str| Request::ClanMemberNoteSet(p::ClanMemberNoteSet { text: text.into() });

    click(&mut f, WINDOW, "btn_clan_memo");
    f.set_entry(WINDOW, "group_memo/edit_memo", "Hold the gate at dusk");
    click(&mut f, WINDOW, "group_memo/btn_ok");
    assert_eq!(f.requests(), [note("Hold the gate at dusk")]);
    assert!(visible(&f, "group_memo"));
    refused(&mut f, p::SocialCode::TooLong);
    assert_eq!(last_line(&f), "Refused: Aster");
    assert!(visible(&f, "group_memo"));
    assert_eq!(f.text(WINDOW, "group_memo/edit_memo"), "Hold the gate at dusk");
    // The editor takes presses again: a shorter note is sent and the member list closes the editor.
    f.set_entry(WINDOW, "group_memo/edit_memo", "Hold the gate");
    click(&mut f, WINDOW, "group_memo/btn_ok");
    assert_eq!(f.requests(), [note("Hold the gate")]);
    roster(&mut f);
    assert!(!visible(&f, "group_memo"));

    // The notice's own refusal: the line, and neither editor opens.
    click(&mut f, WINDOW, "btn_clan_notice");
    f.set_entry(WINDOW, "group_notice/edit_notice", "Gather at noon");
    click(&mut f, WINDOW, "group_notice/btn_ok");
    assert!(!visible(&f, "group_notice"));
    f.requests();
    let lines = f.front.hud().unwrap().lines().len();
    refused(&mut f, p::SocialCode::NotAllowed);
    assert_eq!(f.front.hud().unwrap().lines().len(), lines + 1);
    assert_eq!(last_line(&f), "Refused: Aster");
    assert!(!visible(&f, "group_notice") && !visible(&f, "group_memo"));

    // A note sent and then cancelled: a refusal after it prints its line and reopens nothing.
    click(&mut f, WINDOW, "btn_clan_memo");
    click(&mut f, WINDOW, "group_memo/btn_ok");
    assert_eq!(f.requests(), [note("Back at dusk")]);
    click(&mut f, WINDOW, "group_memo/btn_cancel");
    refused(&mut f, p::SocialCode::Busy);
    assert!(!visible(&f, "group_memo") && !visible(&f, "group_notice"));
    // A member list without a sent note leaves an open note editor alone.
    click(&mut f, WINDOW, "btn_clan_memo");
    roster(&mut f);
    assert!(visible(&f, "group_memo"));
}

/// CSC-025 (Q-2425): while an editor is open the rest of the window takes no press: tabs, rows, the other editor and
/// `btn_close`. Escape closes the editor first, then the window.
#[test]
fn csc_025_q2425_an_open_editor_blocks_the_rest_of_the_window() {
    let mut f = window_fixture(CONFIG);
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    roster(&mut f);
    click(&mut f, WINDOW, "btn_clan_notice");
    assert!(visible(&f, "group_notice"));
    f.requests();
    click(&mut f, WINDOW, "btn_state");
    assert!(shown(&f, WINDOW) && !shown(&f, "status"));
    let select = f.control(WINDOW, "group_row1/btn_select");
    input(&mut f, vec![UiEvent::Down { node: select }]);
    assert_eq!(f.front.clan.selected, Some(0));
    click(&mut f, WINDOW, "btn_clan_memo");
    assert!(!visible(&f, "group_memo"));
    click(&mut f, WINDOW, "Btn_clan_Remove");
    assert!(!f.front.clan.decisions.contains_key(DECISION));
    click(&mut f, WINDOW, "btn_close");
    assert!(shown(&f, WINDOW) && visible(&f, "group_notice"));
    assert!(f.requests().is_empty());
    // Escape closes the editor, and the window takes presses again.
    assert!(f.front.clan.escape(&mut f.front.ui.windows));
    assert!(shown(&f, WINDOW) && !visible(&f, "group_notice"));
    input(&mut f, vec![UiEvent::Down { node: select }]);
    assert_eq!(f.front.clan.selected, Some(1));
    assert!(f.front.clan.escape(&mut f.front.ui.windows));
    assert!(!shown(&f, WINDOW));
}

/// CSC-025: without `clans.window` the clan tab shows the clan page in `status` as before, and no clan window is
/// bound even when the package has its layout.
#[test]
fn csc_025_q2425_without_the_key_the_clan_pages_stay() {
    let mut f = window_fixture("");
    assert!(f.front.hud().unwrap().m11_window(WINDOW).is_none());
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    show_status(&mut f);
    click(&mut f, "status", "btn_clan");
    assert!(f.visible("status") && f.visible("clan"));
    assert!(
        f.front
            .ui
            .windows
            .named_window(WINDOW)
            .and_then(|id| f.front.ui.windows.window(id))
            .is_none_or(|window| !window.accepts_input())
    );
    f.front.open_clan_page();
    assert!(f.visible("status") && f.visible("clan"));
}

#[path = "alliance_window_tests.rs"]
mod alliance;
