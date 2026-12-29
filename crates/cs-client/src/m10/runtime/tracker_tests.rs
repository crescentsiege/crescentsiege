//! NQP-049A (Q-2545): the tracker's two fold templates, title button, pages, row gap, start state and background.

use super::*;

use QuestStatus::{Active, Ready};

const QUESTS: &str = "[[row]]\nid=1\ntitle='fx.one'\n[[row]]\nid=2\ntitle='fx.two'\n[[row]]\nid=3\ntitle='fx.three'\n\
                      [[row]]\nid=4\ntitle='fx.four'\n[[row]]\nid=5\ntitle='fx.five'\n[[row]]\nid=6\ntitle='fx.six'\n\
                      [[row]]\nid=7\ntitle='fx.seven'\n[[row]]\nid=8\ntitle='fx.eight'\n[[row]]\nid=9\ntitle='fx.nine'\n\
                      [[row]]\nid=10\ntitle='fx.ten'";

const STRINGS: &str = "'fx.one'='One'\n'fx.two'='Two'\n'fx.three'='Three'\n'fx.four'='Four'\n'fx.five'='Five'\n\
                       'fx.six'='Six'\n'fx.seven'='Seven'\n'fx.eight'='Eight'\n'fx.nine'='Nine'\n'fx.ten'='Ten'\n";

/// Step 1 of each quest, which the viewer shows.
const STEPS: &str = "[[row]]\nquest=1\nstep=1\nvariant=0\n[[row]]\nquest=2\nstep=1\nvariant=0\n\
                     [[row]]\nquest=3\nstep=1\nvariant=0";

/// A tracker layout (NQP-049): a 219 × 49 root, a title group, and a list group at y 21 whose text template sits at
/// x 24 and is 14 px high; `list` adds list children and `root` root children after the list.
fn layout(list: &str, root: &str) -> String {
    format!(
        "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,219,49]\n\
         [[root.children]]\nid='bar_title'\nkind='window'\nrect=[0,0,219,21]\n\
         [[root.children.children]]\nid='str_title'\nkind='text'\nfont={{role='ui',size=12}}\nrect=[20,4,120,17]\n\
         [[root.children.children]]\nid='btn_mini'\nkind='button'\nrect=[180,4,193,17]\n\
         [[root.children.children]]\nid='btn_max'\nkind='button'\nrect=[180,4,193,17]\n\
         [[root.children.children]]\nid='btn_close'\nkind='button'\nrect=[200,4,213,17]\n\
         [[root.children]]\nid='bar_list'\nkind='window'\nrect=[0,21,219,49]\n\
         [[root.children.children]]\nid='txt_line'\nkind='text'\nfont={{role='ui',size=12}}\nrect=[24,0,214,14]\n\
         {list}{root}"
    )
}

/// The one fold template of NQP-049, at x 8 and 13 px wide.
const TITLE_BUTTON: &str =
    "[[root.children.children]]\nid='btn_line_title'\nkind='button'\nrect=[8,1,21,14]\n";

/// `bar_page` below the list, holding the page turns and the page number.
const BAR_PAGE: &str = "[[root.children]]\nid='bar_page'\nkind='window'\nrect=[0,49,219,63]\n\
    [[root.children.children]]\nid='btn_page_prev'\nkind='button'\nrect=[60,1,73,14]\n\
    [[root.children.children]]\nid='text_page'\nkind='text'\nfont={role='ui',size=12}\nrect=[80,1,140,14]\n\
    [[root.children.children]]\nid='btn_page_next'\nkind='button'\nrect=[146,1,159,14]\n";

/// `img_back` over the list, and `btn_back` in the title.
const BACK: &str = "[[root.children]]\nid='img_back'\nkind='image'\ntexture='ui/back.ktx2'\nrect=[0,21,219,49]\n\
    [[root.children]]\nid='btn_back'\nkind='button'\nrect=[160,4,173,17]\n";

/// A world runtime at a 1024 × 768 viewport and UI scale 1 with the given tracker layout and tracker profile
/// lines, quest N + 1 in `statuses[N]`, the character's settings ready, and the tracker and viewer created.
fn front(layout: &str, tracker: &str, statuses: &[QuestStatus]) -> FrontRuntime {
    let (mut front, _) = super::super::super::helper_tests::front_with(
        "",
        &format!("[nqp.tracker]\n{tracker}"),
        &[("quests", QUESTS), ("quest_steps", STEPS)],
        &[(TRACKER, ""), (VIEWER, "")],
        STRINGS,
    );
    front.ui.windows.insert_layout(
        format!("ui/{TRACKER}.cslayout"),
        cs_formats::layout::read(layout.as_bytes()).unwrap(),
    );
    front
        .ui
        .windows
        .resize([1024, 768], cs_ui::placement::UiScale::resolve(Some(1.0), 1.0));
    front.settings.store.login_ok(1).unwrap();
    front.settings.store.select_character(1, 1).unwrap();
    let records: Vec<_> = (1..)
        .zip(statuses)
        .map(|(quest, &status)| QuestRecord {
            quest,
            status,
            step: 1,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        })
        .collect();
    assert!(front.nqp.quests.records.list(0, 1, &records));
    front.ui.windows.create(TRACKER, 1).unwrap();
    front.ui.windows.create(VIEWER, 1).unwrap();
    front
}

/// Quest 1's two progress rows, "Pelt" and "Fang".
fn progress(front: &mut FrontRuntime) {
    let row = |name: &str| Requirement {
        name: name.into(),
        source: None,
        asset: None,
        display_item: None,
        count: 5,
        done: 2,
        kill_name: None,
        money: false,
    };
    front
        .nqp
        .quests
        .progress
        .insert(1, vec![row("Pelt"), row("Fang")]);
}

/// A live tracker copy.
#[derive(Debug)]
struct Row {
    node: NodeId,
    text: Option<String>,
    /// Placed, relative to the window's left and top.
    rect: [i32; 4],
    fold: bool,
    title: bool,
}

/// The tracker's live copies in order.
fn rows(front: &FrontRuntime) -> Vec<Row> {
    let window = tracker(front);
    let [left, top, ..] = window.rect();
    front
        .nqp
        .quests
        .tracker_rows
        .iter()
        .map(|&node| {
            let [l, t, r, b] = window.tree.node(node).unwrap().rect;
            Row {
                node,
                text: window.tree.node(node).unwrap().text.clone(),
                rect: [l - left, t - top, r - left, b - top],
                fold: front.nqp.quests.tracker_buttons.contains_key(&node),
                title: front.nqp.quests.tracker_titles.contains_key(&node),
            }
        })
        .collect()
}

/// The first word of each text row: the quests' titles while none is unfolded.
fn words(front: &FrontRuntime) -> Vec<String> {
    rows(front)
        .into_iter()
        .filter_map(|row| Some(row.text?.split_whitespace().next()?.to_owned()))
        .collect()
}

fn tracker(front: &FrontRuntime) -> &cs_ui::windows::UiWindow {
    front
        .ui
        .windows
        .window(front.nqp_window(TRACKER).unwrap())
        .unwrap()
}

/// A control's placed rectangle relative to the window's left and top, and whether it is hidden.
fn control(front: &FrontRuntime, role: &str) -> ([i32; 4], bool) {
    let window = tracker(front);
    let [left, top, ..] = window.rect();
    let node = window
        .tree
        .node(front.nqp_control(TRACKER, role).unwrap())
        .unwrap();
    let [l, t, r, b] = node.rect;
    ([l - left, t - top, r - left, b - top], node.hidden)
}

fn text(front: &FrontRuntime, role: &str) -> Option<String> {
    let node = front.nqp_control(TRACKER, role)?;
    tracker(front).tree.node(node)?.text.clone()
}

fn click(front: &mut FrontRuntime, node: NodeId) {
    let mut frame = UiFrame::default();
    frame.events.push(UiEvent::Click { node });
    front.nqp_tracker_input(&frame);
}

fn click_role(front: &mut FrontRuntime, role: &str) {
    let node = front.nqp_control(TRACKER, role).unwrap();
    click(front, node);
}

/// NQP-049A: a layout without any fold button still draws the titles and lines, and its quests are always
/// unfolded, though a newly tracked quest is folded by default.
#[test]
fn nqp_049a_q2545_rows_are_drawn_without_a_fold_button() {
    let mut front = front(&layout("", ""), "", &[Active]);
    progress(&mut front);
    front.toggle_nqp_track(1);
    assert_eq!(front.nqp.quests.folded, [1].into());
    assert!(tracker(&front).visible());
    assert_eq!(text(&front, "str_title").as_deref(), Some("1"));
    let rows = rows(&front);
    assert_eq!(rows.len(), 3, "the title and both lines: {rows:?}");
    assert!(rows.iter().all(|row| !row.fold && !row.title));
    assert!(
        rows[0]
            .text
            .as_deref()
            .is_some_and(|text| text.starts_with("One  "))
    );
    for (row, name) in rows[1..].iter().zip(["Pelt", "Fang"]) {
        assert!(
            row.text.as_deref().is_some_and(|text| text.contains(name)),
            "{row:?}"
        );
        assert_eq!(row.rect[0], 24, "the text template's x");
    }
}

/// NQP-049A: `btn_line_open` stands on a folded quest's title row and `btn_line_close` on an unfolded one's, each
/// at its own template's x; a click on either swaps them.
#[test]
fn nqp_049a_q2545_open_and_close_templates_swap_on_a_click() {
    let list = "[[root.children.children]]\nid='btn_line_open'\nkind='button'\nrect=[8,1,21,14]\n\
                [[root.children.children]]\nid='btn_line_close'\nkind='button'\nrect=[4,1,17,14]\n";
    let mut front = front(&layout(list, ""), "", &[Active]);
    progress(&mut front);
    front.toggle_nqp_track(1);
    let folded = rows(&front);
    assert_eq!(folded.len(), 2, "{folded:?}");
    assert!(folded[1].fold);
    assert_eq!(
        folded[1].rect,
        control(&front, "btn_line_open").0,
        "the open template's place"
    );
    assert_eq!(folded[1].rect[0], 8);

    click(&mut front, folded[1].node);
    let unfolded = rows(&front);
    assert_eq!(
        unfolded.len(),
        4,
        "the title, the close button and both lines: {unfolded:?}"
    );
    assert!(unfolded[1].fold);
    assert_eq!(
        unfolded[1].rect,
        control(&front, "btn_line_close").0,
        "the close template's place"
    );
    assert_eq!(unfolded[1].rect[0], 4);

    click(&mut front, unfolded[1].node);
    let folded = rows(&front);
    assert_eq!(folded.len(), 2);
    assert_eq!(folded[1].rect[0], 8, "the open template again");
    for role in ["btn_line_open", "btn_line_close", "txt_line"] {
        assert!(control(&front, role).1, "the {role} template stays hidden");
    }
}

/// NQP-049A: with `per_page` 4, five quests make two pages and tracking the fifth goes to page 2; the turns do
/// nothing at either end; untracking the fifth, the last quest of the last page, goes back to page 1. `max` may then
/// be above 16. Tracking a quest when the pages up to the current one are full goes one page on, not to the last one
/// (Q-2548): from page 1 of 3, to page 2; on a last page that is not full, the page stays.
#[test]
fn nqp_049a_q2545_five_quests_make_two_pages_and_untracking_the_fifth_goes_back() {
    let mut front = front(
        &layout("", BAR_PAGE),
        "per_page=4\nmax=20",
        &[Active, Active, Active, Active, Active],
    );
    assert_eq!(front.nqp_tracker_max(), 20);
    for quest in 1..=4 {
        front.toggle_nqp_track(quest);
    }
    assert_eq!(words(&front), ["One", "Two", "Three", "Four"]);
    assert_eq!(text(&front, "text_page").as_deref(), Some("1"));
    front.toggle_nqp_track(5);
    assert_eq!(words(&front), ["Five"], "the next page");
    assert_eq!(text(&front, "text_page").as_deref(), Some("2"));
    assert_eq!(text(&front, "str_title").as_deref(), Some("5"));
    click_role(&mut front, "btn_page_next");
    assert_eq!(words(&front), ["Five"], "the last page");
    assert_eq!(text(&front, "text_page").as_deref(), Some("2"));
    click_role(&mut front, "btn_page_prev");
    assert_eq!(words(&front), ["One", "Two", "Three", "Four"]);
    assert_eq!(text(&front, "text_page").as_deref(), Some("1"));
    click_role(&mut front, "btn_page_prev");
    assert_eq!(text(&front, "text_page").as_deref(), Some("1"), "the first page");
    click_role(&mut front, "btn_page_next");
    assert_eq!(words(&front), ["Five"]);

    front.toggle_nqp_track(5);
    assert_eq!(words(&front), ["One", "Two", "Three", "Four"], "back one page");
    assert_eq!(text(&front, "text_page").as_deref(), Some("1"));
    assert_eq!(text(&front, "str_title").as_deref(), Some("4"));

    // Q-2548: one page on from the current page, not to the last one.
    let mut front = self::front(&layout("", BAR_PAGE), "per_page=4\nmax=20", &[Active; 10]);
    for quest in 1..=6 {
        front.toggle_nqp_track(quest);
    }
    assert_eq!(text(&front, "text_page").as_deref(), Some("2"));
    front.toggle_nqp_track(7);
    assert_eq!(
        words(&front),
        ["Five", "Six", "Seven"],
        "the last page is not full: it stays"
    );
    front.toggle_nqp_track(8);
    front.toggle_nqp_track(9);
    assert_eq!(words(&front), ["Nine"], "page 3");
    assert_eq!(text(&front, "text_page").as_deref(), Some("3"));
    click_role(&mut front, "btn_page_prev");
    click_role(&mut front, "btn_page_prev");
    assert_eq!(text(&front, "text_page").as_deref(), Some("1"));
    front.toggle_nqp_track(10);
    assert_eq!(
        text(&front, "text_page").as_deref(),
        Some("2"),
        "page 1 of 3 goes to 2, not 3"
    );
    assert_eq!(words(&front), ["Five", "Six", "Seven", "Eight"]);
}

/// NQP-049A: `btn_line_quest` is copied over an active quest's title, not a ready one's, at the end of the fold
/// button's template; a click opens that quest in the viewer.
#[test]
fn nqp_049a_q2545_title_button_opens_its_quest_and_skips_ready_quests() {
    let list = format!(
        "{TITLE_BUTTON}[[root.children.children]]\nid='btn_line_quest'\nkind='button'\nrect=[0,1,150,14]\n"
    );
    let mut front = front(&layout(&list, ""), "", &[Active, Ready, Active]);
    for quest in 1..=3 {
        front.toggle_nqp_track(quest);
    }
    let quests: BTreeSet<_> = front.nqp.quests.tracker_titles.values().copied().collect();
    assert_eq!(quests, [1, 3].into(), "active quests only");
    let rows = rows(&front);
    let titles: Vec<_> = rows.iter().filter(|row| row.title).collect();
    assert_eq!(titles.len(), 2, "{rows:?}");
    let first = &rows[0];
    for title in &titles {
        assert_eq!(
            title.rect[0], 21,
            "the end of the fold button's template (8 + 13)"
        );
        assert_eq!(title.rect[2] - title.rect[0], 150, "the template's width");
    }
    assert_eq!(titles[0].rect[1], first.rect[1] + 1, "on the title's row");
    let three = front
        .nqp
        .quests
        .tracker_titles
        .iter()
        .find_map(|(&node, &quest)| (quest == 3).then_some(node))
        .unwrap();
    click(&mut front, three);
    assert_eq!(
        front.nqp.quests.viewer.as_ref().and_then(|viewer| viewer.quest),
        Some(3)
    );
    assert_eq!(front.nqp.quests.folded, [1, 2, 3].into(), "no fold changes");
}

/// NQP-049A: with `row_gap` the rows are the text template's height (14) + the gap apart.
#[test]
fn nqp_049a_q2545_row_gap_spaces_rows_by_the_template_height() {
    let mut front = front(&layout("", ""), "row_gap=16", &[Active]);
    progress(&mut front);
    front.toggle_nqp_track(1);
    let rows = rows(&front);
    assert_eq!(rows.len(), 3);
    for pair in rows.windows(2) {
        assert_eq!(pair[1].rect[1] - pair[0].rect[1], 30, "{rows:?}");
    }
}

/// NQP-049A: with `starts_folded` false a newly tracked quest, a restored one and a replay start's start unfolded;
/// their fold buttons still fold them.
#[test]
fn nqp_049a_q2545_starts_folded_false_starts_quests_unfolded() {
    let tracker = layout(TITLE_BUTTON, "");
    let mut front = front(&tracker, "starts_folded=false", &[Active]);
    progress(&mut front);
    front.toggle_nqp_track(1);
    assert!(front.nqp.quests.folded.is_empty());
    let rows = rows(&front);
    assert_eq!(
        rows.len(),
        4,
        "the title, its fold button and both lines: {rows:?}"
    );
    click(&mut front, rows[1].node);
    assert_eq!(self::rows(&front).len(), 2, "folded by its button");

    let mut front = self::front(&tracker, "starts_folded=false", &[Active]);
    front
        .settings
        .store
        .commit(
            "quests.tracked",
            toml::Value::Array(vec![toml::Value::Integer(1)]),
        )
        .unwrap();
    front.settings.store.poll();
    front.refresh_nqp_records(None, false);
    assert_eq!(front.nqp.quests.tracked, [1]);
    assert!(front.nqp.quests.folded.is_empty(), "restored unfolded");
    progress(&mut front);
    front.draw_nqp_tracker();
    assert_eq!(self::rows(&front).len(), 4);

    let mut front = self::front(&tracker, "starts_folded=false", &[Active]);
    front.restore_replay_tracker(&[1], false);
    assert!(front.nqp.quests.folded.is_empty(), "a replay start's unfolded");
}

/// NQP-049A: `bar_page` moves to the end of the list each time the rows change and hides with the list;
/// `img_back` reaches from the list's top to the end of `bar_page`, or of the list without one.
#[test]
fn nqp_049a_q2545_bar_page_follows_the_rows_and_img_back_reaches_its_end() {
    let mut front = front(
        &layout("", &format!("{BAR_PAGE}{BACK}")),
        "per_page=4",
        &[Active, Active],
    );
    progress(&mut front);
    front.toggle_nqp_track(1);
    let rows = rows(&front);
    assert_eq!(rows.len(), 3, "{rows:?}");
    let pitch = rows[1].rect[1] - rows[0].rect[1];
    assert!(pitch > 0);
    let (list, _) = control(&front, "bar_list");
    let (bar, hidden) = control(&front, "bar_page");
    assert!(!hidden);
    assert_eq!(bar[1], list[1] + 3 * pitch, "the end of the list");
    assert_eq!(bar[3] - bar[1], 14, "its own height");
    assert_eq!(
        control(&front, "btn_page_prev").0[1],
        bar[1] + 1,
        "its children move with it"
    );
    let (back, hidden) = control(&front, "img_back");
    assert!(!hidden);
    assert_eq!([back[1], back[3]], [list[1], bar[3]]);
    assert!(
        tracker(&front).rect()[3] - tracker(&front).rect()[1] >= bar[3],
        "the window reaches it"
    );

    front.toggle_nqp_track(2);
    let (bar, _) = control(&front, "bar_page");
    assert_eq!(bar[1], list[1] + 4 * pitch, "moved with the rows");
    assert_eq!(control(&front, "img_back").0[3], bar[3]);

    click_role(&mut front, "btn_mini");
    assert!(control(&front, "bar_page").1, "hidden with the list");
    assert!(control(&front, "img_back").1);
    click_role(&mut front, "btn_max");
    assert!(!control(&front, "bar_page").1);
    assert!(!control(&front, "img_back").1);

    // Without `bar_page`, the end of the list.
    let mut front = self::front(&layout("", BACK), "", &[Active]);
    progress(&mut front);
    front.toggle_nqp_track(1);
    let (list, _) = control(&front, "bar_list");
    let (back, _) = control(&front, "img_back");
    assert_eq!([back[1], back[3]], [list[1], list[1] + 3 * pitch]);
}

/// NQP-049A: `btn_back` hides and shows `img_back`, which starts shown; the choice holds while the rows change.
#[test]
fn nqp_049a_q2545_btn_back_hides_and_shows_img_back() {
    let mut front = front(&layout("", BACK), "", &[Active, Active]);
    front.toggle_nqp_track(1);
    assert!(!control(&front, "img_back").1, "starts shown");
    click_role(&mut front, "btn_back");
    assert!(control(&front, "img_back").1, "hidden");
    front.toggle_nqp_track(2);
    assert!(
        control(&front, "img_back").1,
        "still hidden after the rows change"
    );
    click_role(&mut front, "btn_back");
    assert!(!control(&front, "img_back").1, "shown again");
}

/// NQP-049A (Q-2548): `btn_mini` hides `img_back` too, and `btn_max` brings it back unless `btn_back` had hidden it.
#[test]
fn nqp_049a_q2548_btn_max_brings_img_back_back_unless_btn_back_hid_it() {
    let mut front = front(&layout("", BACK), "", &[Active]);
    front.toggle_nqp_track(1);
    assert!(!control(&front, "img_back").1, "shown");
    click_role(&mut front, "btn_mini");
    assert!(control(&front, "img_back").1, "hidden by btn_mini");
    click_role(&mut front, "btn_max");
    assert!(!control(&front, "img_back").1, "brought back by btn_max");

    click_role(&mut front, "btn_back");
    assert!(control(&front, "img_back").1, "hidden by btn_back");
    click_role(&mut front, "btn_mini");
    assert!(control(&front, "img_back").1, "hidden while minimized");
    click_role(&mut front, "btn_max");
    assert!(
        control(&front, "img_back").1,
        "btn_back had hidden it: it stays hidden"
    );
    click_role(&mut front, "btn_back");
    assert!(!control(&front, "img_back").1);
}
