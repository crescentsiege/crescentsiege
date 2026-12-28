//! CSC-090A (Q-2432): the ranking board.

use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};
use cs_ui::{
    UiEvent, UiFrame,
    input::{CursorPosition, UiInput},
};

use crate::front::social_test::Fixture;

const BOARD: &str = "ranking_board";

/// Two titles, a character ranking and a clan ranking, three rows and the gate at 2 s.
const CONFIG: &str = r#"[rankings]
request_interval = 2
[rankings.board]
window = "ranking_board"
top = ["str_top_1", "str_top_2", "str_top_3"]
places = ["str_place_0", "str_place_1", "str_place_2"]
rows = ["str_name_0", "str_name_1", "str_name_2"]
own = {control = "str_own", text = "board.own"}
own_none = "board.none"
change = "str_change"
arrows = ["base_arrows/img_up", "base_arrows/img_same", "base_arrows/img_down"]
scroll = "scroll_rank"
chooser = {button = "btn_title", group = "base_titles", list = "base_titles/list_titles", current = "str_title"}
[[rankings.board.titles]]
ranking = 1
title = "board.level"
info = ["board.info_a", "board.info_b"]
[[rankings.board.titles]]
ranking = 4
title = "board.clans"
"#;

const PATHS: &[&str] = &[
    "str_top_1",
    "str_top_2",
    "str_top_3",
    "str_place_0",
    "str_place_1",
    "str_place_2",
    "str_name_0",
    "str_name_1",
    "str_name_2",
    "str_own",
    "str_change",
    "base_arrows",
    "base_arrows/img_up",
    "base_arrows/img_same",
    "base_arrows/img_down",
    "scroll_rank",
    "btn_title",
    "base_titles",
    "base_titles/list_titles",
    "str_title",
    "information_0",
    "information_1",
    "information_2",
    "btn_close",
];

const NAMES: [&str; 3] = ["str_name_0", "str_name_1", "str_name_2"];
const ARROWS: [&str; 3] = [
    "base_arrows/img_up",
    "base_arrows/img_same",
    "base_arrows/img_down",
];

fn fixture(social: &str) -> Fixture {
    Fixture::new(social, &[(BOARD, PATHS)], |source| {
        source.insert(
            "strings/en/board.toml",
            r#"
"board.level" = "Level"
"board.clans" = "Clans"
"board.info_a" = "First line"
"board.info_b" = "Second line"
"board.own" = "Place {place}"
"board.none" = "No place"
"#,
        );
    })
}

fn entry(place: u32, name: &str, clan: Option<&str>) -> p::RankEntry {
    p::RankEntry {
        place,
        nation: 1,
        name: name.into(),
        clan: clan.map(|clan| p::RankClan {
            id: 9,
            name: clan.into(),
            symbol: 0,
        }),
        score: 100 - i64::from(place),
        change: 0,
    }
}

/// A page of `ranking` with the own place and its change (specs/32 `RankingPage.own`, with `change`, Q-2432).
fn page(ranking: u8, page: u16, pages: u16, entries: Vec<p::RankEntry>, own: Option<(u32, i32)>) -> Reply {
    Reply::RankingPage(p::RankingPage {
        ranking,
        page,
        pages,
        computed: 25,
        entries,
        own: own.map(|(place, change)| p::OwnRank {
            place,
            score: 1,
            change,
        }),
    })
}

/// The board asks with the own nation, 1.
fn ask(ranking: u8, page: u16) -> Request {
    Request::RankingRequest(p::RankingRequest {
        ranking,
        nation: 1,
        page,
    })
}

fn texts<'f>(f: &'f Fixture, paths: &[&str]) -> Vec<&'f str> {
    paths.iter().map(|path| f.text(BOARD, path)).collect()
}

fn shown(f: &Fixture, path: &str) -> bool {
    !f.node(BOARD, path).hidden
}

fn input(f: &mut Fixture, events: Vec<UiEvent>) {
    f.front.clan_input(&UiFrame {
        events,
        ..UiFrame::default()
    });
}

/// A press on the chooser's button and the choice of title `index` in its list.
fn choose(f: &mut Fixture, index: usize) {
    let button = f.control(BOARD, "btn_title");
    let list = f.control(BOARD, "base_titles/list_titles");
    input(
        f,
        vec![
            UiEvent::Click { node: button },
            UiEvent::SelectionChanged {
                node: list,
                selected: Some(index),
            },
        ],
    );
}

fn wheel(f: &mut Fixture, steps: f32) {
    let [l, t, r, b] = f.front.ui.windows.window(f.window(BOARD)).unwrap().rect();
    f.front.clan_input(&UiFrame {
        input: UiInput {
            cursor: Some(CursorPosition {
                x: f64::from(l + r) / 2.0,
                y: f64::from(t + b) / 2.0,
            }),
            ..UiInput::default()
        },
        camera_wheel: [0.0, steps],
        ..UiFrame::default()
    });
}

/// CSC-090A, CSC-091 (Q-2432): the action `window` opens the board on the first title and asks for its ranking with
/// the own nation from page 0. Choosing a title closes the chooser, writes `current` and the information texts and
/// asks for that ranking when the gate opens; what is shown stays until the answer. A ranking answered within 60 s
/// shows again without a request, and the last title used stays for the next opening.
#[test]
fn csc_090a_q2432_choosing_a_title_asks_for_its_ranking_within_the_gate() {
    let mut f = fixture(CONFIG);
    f.front.hud_window(BOARD, true);
    assert!(f.visible(BOARD));
    assert!(!shown(&f, "base_titles"));
    assert_eq!(f.requests(), [ask(1, 0)]);
    assert_eq!(
        texts(
            &f,
            &["str_title", "information_0", "information_1", "information_2"]
        ),
        ["Level", "First line", "Second line", ""]
    );
    f.reply(page(
        1,
        0,
        1,
        vec![entry(1, "Aster", None), entry(2, "Birch", None)],
        None,
    ));
    assert_eq!(texts(&f, &NAMES), ["Aster", "Birch", ""]);

    // The chooser's button shows its list; a choice closes it.
    let button = f.control(BOARD, "btn_title");
    input(&mut f, vec![UiEvent::Click { node: button }]);
    assert!(shown(&f, "base_titles"));
    input(&mut f, vec![UiEvent::Click { node: button }]);
    assert!(!shown(&f, "base_titles"));
    f.at(1.0);
    choose(&mut f, 1);
    assert!(!shown(&f, "base_titles"));
    assert_eq!(
        texts(
            &f,
            &["str_title", "information_0", "information_1", "information_2"]
        ),
        ["Clans", "", "", ""]
    );
    // The gate holds the request back until 2 s after the last; the first ranking stays shown.
    assert!(f.requests().is_empty());
    f.at(1.9);
    f.front.ranking_input(false);
    assert!(f.requests().is_empty());
    assert_eq!(texts(&f, &NAMES), ["Aster", "Birch", ""]);
    f.at(2.0);
    f.front.ranking_input(false);
    assert_eq!(f.requests(), [ask(4, 0)]);
    f.front.ranking_input(false);
    assert!(f.requests().is_empty(), "asked once");
    f.reply(page(
        4,
        0,
        1,
        vec![entry(1, "Quiet Reeds", Some("Quiet Reeds"))],
        None,
    ));
    assert_eq!(texts(&f, &NAMES), ["Quiet Reeds", "", ""]);

    // Within 60 s of their answers both rankings show again without a request.
    f.at(3.0);
    choose(&mut f, 0);
    assert_eq!(texts(&f, &NAMES), ["Aster", "Birch", ""]);
    choose(&mut f, 1);
    f.at(5.0);
    f.front.ranking_input(false);
    assert!(f.requests().is_empty());
    assert_eq!(texts(&f, &NAMES), ["Quiet Reeds", "", ""]);

    // The action closes the shown board; opened later it asks again for the last title used.
    f.front.hud_window(BOARD, true);
    assert!(!f.visible(BOARD));
    f.at(70.0);
    f.front.hud_window(BOARD, true);
    assert!(f.visible(BOARD));
    assert_eq!(f.requests(), [ask(4, 0)]);
    assert_eq!(f.text(BOARD, "str_title"), "Clans");
}

/// CSC-090A (Q-2432): the wheel and `scroll` move the rows by one entry over all pages; a page not loaded yet is
/// asked for when one of its entries comes into view, and its entries stay blank until it comes. The last page sets
/// how far the rows scroll.
#[test]
fn csc_090a_q2432_scrolling_past_a_pages_end_asks_for_the_next() {
    let mut f = fixture(CONFIG);
    f.front.hud_window(BOARD, true);
    assert_eq!(f.requests(), [ask(1, 0)]);
    let first: Vec<_> = (1..=4)
        .map(|place| entry(place, &format!("P{place}"), None))
        .collect();
    f.reply(page(1, 0, 3, first, None));
    assert_eq!(
        texts(&f, &["str_top_1", "str_top_2", "str_top_3"]),
        ["P1", "P2", "P3"]
    );
    assert_eq!(texts(&f, &NAMES), ["P1", "P2", "P3"]);
    assert_eq!(
        texts(&f, &["str_place_0", "str_place_1", "str_place_2"]),
        ["1", "2", "3"]
    );

    f.at(5.0);
    wheel(&mut f, -1.0);
    assert_eq!(texts(&f, &NAMES), ["P2", "P3", "P4"]);
    assert!(f.requests().is_empty(), "page 0 still holds every row");
    wheel(&mut f, -1.0);
    assert_eq!(f.requests(), [ask(1, 1)]);
    assert_eq!(texts(&f, &NAMES), ["P3", "P4", ""]);
    assert_eq!(
        texts(&f, &["str_place_0", "str_place_1", "str_place_2"]),
        ["3", "4", ""]
    );
    let second: Vec<_> = (5..=8)
        .map(|place| entry(place, &format!("P{place}"), None))
        .collect();
    f.reply(page(1, 1, 3, second, None));
    assert_eq!(texts(&f, &NAMES), ["P3", "P4", "P5"]);
    assert_eq!(
        texts(&f, &["str_top_1", "str_top_2", "str_top_3"]),
        ["P1", "P2", "P3"]
    );

    // `scroll` to the end of the three pages: the gate holds the third page back until 2 s after the second.
    let bar = f.control(BOARD, "scroll_rank");
    input(&mut f, vec![UiEvent::ValueChanged { node: bar, value: 9 }]);
    assert!(f.requests().is_empty());
    assert_eq!(texts(&f, &NAMES), ["", "", ""]);
    f.at(7.0);
    f.front.ranking_input(false);
    assert_eq!(f.requests(), [ask(1, 2)]);
    // The last page has two entries: ten in all, so the rows end at entries 8 to 10.
    let third: Vec<_> = (9..=10)
        .map(|place| entry(place, &format!("P{place}"), None))
        .collect();
    f.reply(page(1, 2, 3, third, None));
    assert_eq!(texts(&f, &NAMES), ["P8", "P9", "P10"]);
    wheel(&mut f, -3.0);
    assert_eq!(texts(&f, &NAMES), ["P8", "P9", "P10"]);
    wheel(&mut f, 7.0);
    assert_eq!(texts(&f, &NAMES), ["P1", "P2", "P3"]);
}

/// CSC-090A (Q-2432): `own` shows the own place with `{place}`, `change` the places moved without a sign and the
/// arrow up, same or down; without an own place `own_none` shows and the change and arrows hide.
#[test]
fn csc_090a_q2432_without_an_own_place_own_none_shows_and_the_arrows_hide() {
    let mut f = fixture(CONFIG);
    f.front.hud_window(BOARD, true);
    assert_eq!(f.requests(), [ask(1, 0)]);
    f.reply(page(1, 0, 1, vec![entry(1, "Aster", None)], Some((5, 3))));
    assert_eq!(texts(&f, &["str_own", "str_change"]), ["Place 5", "3"]);
    assert!(shown(&f, "str_change"));
    assert_eq!(ARROWS.map(|arrow| shown(&f, arrow)), [true, false, false]);

    f.at(2.0);
    choose(&mut f, 1);
    assert_eq!(f.requests(), [ask(4, 0)]);
    f.reply(page(4, 0, 1, vec![], Some((9, -4))));
    assert_eq!(texts(&f, &["str_own", "str_change"]), ["Place 9", "4"]);
    assert_eq!(ARROWS.map(|arrow| shown(&f, arrow)), [false, false, true]);

    f.at(70.0);
    choose(&mut f, 0);
    assert_eq!(f.requests(), [ask(1, 0)]);
    f.reply(page(1, 0, 1, vec![entry(1, "Aster", None)], Some((4, 0))));
    assert_eq!(texts(&f, &["str_own", "str_change"]), ["Place 4", "0"]);
    assert_eq!(ARROWS.map(|arrow| shown(&f, arrow)), [false, true, false]);

    f.at(140.0);
    choose(&mut f, 0);
    assert_eq!(f.requests(), [ask(1, 0)]);
    f.reply(page(1, 0, 1, vec![entry(1, "Aster", None)], None));
    assert_eq!(f.text(BOARD, "str_own"), "No place");
    assert!(!shown(&f, "str_change"));
    assert_eq!(ARROWS.map(|arrow| shown(&f, arrow)), [false, false, false]);
}

/// CSC-090A (Q-2432): an entry's name is the character's, or for a clan ranking the clan's: the entry's name, never
/// its clan's.
#[test]
fn csc_090a_q2432_a_clan_ranking_shows_clan_names() {
    let mut f = fixture(CONFIG);
    f.front.hud_window(BOARD, true);
    assert_eq!(f.requests(), [ask(1, 0)]);
    f.reply(page(
        1,
        0,
        1,
        vec![entry(1, "Aster", Some("Paper Lanterns")), entry(2, "Birch", None)],
        None,
    ));
    assert_eq!(texts(&f, &NAMES), ["Aster", "Birch", ""]);
    assert_eq!(f.text(BOARD, "str_top_1"), "Aster");

    f.at(2.0);
    choose(&mut f, 1);
    assert_eq!(f.requests(), [ask(4, 0)]);
    f.reply(page(
        4,
        0,
        1,
        vec![
            entry(1, "Paper Lanterns", Some("Paper Lanterns")),
            entry(2, "Quiet Reeds", Some("Quiet Reeds")),
        ],
        None,
    ));
    assert_eq!(texts(&f, &NAMES), ["Paper Lanterns", "Quiet Reeds", ""]);
    assert_eq!(
        texts(&f, &["str_top_1", "str_top_2", "str_top_3"]),
        ["Paper Lanterns", "Quiet Reeds", ""]
    );
}

/// CSC-090A (Q-2432): without `rankings.board` there is no board: the action `window` with its name asks for nothing
/// and writes nothing, and a ranking window of CSC-090 still asks for every nation's first page.
#[test]
fn csc_090a_q2432_without_the_key_nothing_changes() {
    let social = r#"rankings.windows=[{window="test_ranks", ranking=1, open="hold", action="show_ranks", groups=[], rows=1, ids={place="p{n}",mark="m{n}",name="n{n}",clan="c{n}",score="s{n}"}}]"#;
    const NONE: &[&str] = &[];
    let mut f = Fixture::new(social, &[(BOARD, PATHS), ("test_ranks", NONE)], |_| {});
    assert!(!f.front.ranking_board_window(BOARD, true));
    f.front.hud_window(BOARD, true);
    f.front.ranking_input(false);
    assert!(f.requests().is_empty());
    assert!(f.front.hud().unwrap().m11_window(BOARD).is_none());
    f.front.input.frame.actions = vec!["show_ranks".into()];
    f.front.ranking_input(false);
    assert_eq!(
        f.requests(),
        [Request::RankingRequest(p::RankingRequest {
            ranking: 1,
            nation: 0,
            page: 0,
        })]
    );
}
