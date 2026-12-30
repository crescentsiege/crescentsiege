use cs_formats::{
    layout::NodeKind,
    table::{KeyRef, Lookup, source},
};
use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};
use cs_ui::{
    BoxAnswer, UiEvent, UiFrame,
    controls::{ControlState, list::List},
    input::{ButtonState, CursorPosition, InputEvent, MouseButton},
    tree::ButtonVisual,
};

use super::{DECISION, DONATION, INVITE, POINT_ERROR};
use crate::{front::social_test::Fixture, m11::clan};

const LAYOUTS: &[(&str, &[&str])] = &[
    ("message_box", &["message", "title", "yes", "no", "ok", "cancel"]),
    ("status", &["btn_clan", "btn_knights", "btn_close"]),
    ("clan", clan::PAGE),
    ("clan_alt", clan::PAGE),
    ("alliance_leader", clan::ALLIANCE),
    ("alliance_member", clan::ALLIANCE),
    ("clan_name", &["Text_Message", "Edit_Clan", "btn_yes", "btn_no"]),
    (
        "clan_points",
        &["text_realm", "edit_point", "btn_save", "btn_close"],
    ),
    ("clan_points_menu", &["btn_method", "btn_list", "btn_cancel"]),
    (
        "clan_points_method",
        &["btn_autosave", "btn_freesave", "btn_confirm", "btn_close"],
    ),
    (
        "clan_donations",
        &[
            "List_clan_ID",
            "List_clan_Point",
            "scrollbar_list",
            "btn_confirm",
            "btn_close",
        ],
    ),
    (
        "clan_transfer",
        &[
            "text_info",
            "btn_0",
            "text_0",
            "btn_1",
            "text_1",
            "btn_2",
            "text_2",
            "btn_confirm",
            "btn_close",
        ],
    ),
];

fn fixture(extra: &str) -> Fixture {
    fixture_with(extra, LAYOUTS, |_| {})
}

fn fixture_with(
    extra: &str,
    layouts: &[(&str, &[&str])],
    edit: impl FnOnce(&mut cs_profile::MemorySource),
) -> Fixture {
    // CSC-025's tests set their own list length.
    let list_rows = if extra.contains("clans.list_rows") {
        ""
    } else {
        "clans.list_rows = 2"
    };
    let config = format!(
        r#"
clans.create_tier = 2
clans.create_cost = 75
clans.create_level = 12
{list_rows}
clans.offline_duty = "clans.offline"
clans.invite.box_timeout = 0.5
clans.donate_min_counter = 5
clans.donate_max = 100
clans.points.divisor = 10
clans.points.fields = [{{control="text_realm", text="clans.balance"}}]
{extra}
"#
    );
    Fixture::new(&config, layouts, |source| {
        source.insert(
            "strings/en/clans.toml",
            r#"
"clans.no_clan" = "Waiting for roster"
"clans.member_count" = "{count}/{max}"
"clans.offline" = "Offline"
"clans.grade" = "Grade {grade}"
"clans.chief" = "Chief"
"clans.field" = "Coordinator"
"clans.remove_confirm" = "Remove {name}?"
"clans.create.prompt" = "Choose a name"
"clans.create.confirm" = "Create for {cost}?"
"clans.create.taken" = "Pick another"
"clans.create.in_clan" = "Already joined"
"clans.create.cost_line" = "Paid [{amount:int}]"
"clans.invite.question" = "{name} invites you to {clan}"
"clans.leave.confirm" = "Leave?"
"clans.leave.chief_confirm" = "Leave as chief?"
"clans.disband.confirm" = "Disband?"
"clans.event.joined" = "{name} joined {other} [{value:int}]"
"clans.event.removed_self" = "Removed from clan"
"clans.balance" = "{counter}/{points}/{points_div}"
"clans.points.too_low_text" = "Counter too low"
"clans.points.too_high_text" = "Amount too high"
"clans.points.method_text.free" = "Manual contributions"
"clans.first" = "Donate {amount}?"
"clans.second" = "Confirm {amount}?"
"clans.transfer.info" = "{name} leads {clan}"
"clans.transfer.none" = "No candidates"
"clans.result" = "{name} [{amount:int}] [{cost:int}] {clan} [{max:int}]"
"clans.detail" = "Server detail {count}"
"clans.check" = "Requires level {level} and {cost}"
"#,
        );
        source.insert(
            "strings/en/alliances.toml",
            r#"
"alliances.count_text" = "Leading {count}"
"alliances.count_text_member" = "Allied with {count}"
"alliances.invite.question" = "{name} of {clan} asks you to join"
"alliances.leave_confirm" = "Leave alliance?"
"#,
        );
        source.insert(
            "strings/en/social.toml",
            "\"social.code.offline\"='Unavailable {name}'",
        );
        insert_tables(source);
        edit(source);
    })
}

/// Synthetic duty, tier and cloak rows compiled through the engine's table schema.
fn insert_tables(source: &mut cs_profile::MemorySource) {
    let tables = cs_profile::engine::engine_tables().unwrap();
    for (name, rows) in [
        (
            "clan_duties",
            r#"
[[row]]
id=1
label="clans.chief"
field_label="clans.field"
permissions=["invite","remove","appoint","notice","disband","transfer","alliance","points_method"]
[[row]]
id=2
permissions=["alliance"]
"#,
        ),
        (
            "clan_tiers",
            r#"
[[row]]
id=2
grade_text="clans.grade"
display_grade=6
features=["alliance","donate"]
[[row]]
id=3
grade_text="clans.grade"
features=["symbol"]
cloak_emblem_max_grade=3
"#,
        ),
        (
            "clan_cloaks",
            r#"
[[row]]
id=4
plug_model=410
tier=3
grade=5
[[row]]
id=5
plug_model=520
[[row]]
id=6
plug_model=630
tier=2
grade=1
"#,
        ),
    ] {
        let compiled = source::compile_with_schema(
            tables.get(name).unwrap(),
            &format!("{name}.toml"),
            rows.as_bytes(),
            &|_: &str, _: KeyRef<'_>| Lookup::Unknown,
            &Default::default(),
        )
        .unwrap();
        source.insert(cs_profile::compiled_table_id(name), compiled.bytes);
    }
}

fn record(alliance: u32, leader: bool) -> p::ClanRecord {
    p::ClanRecord {
        id: 9,
        name: "Paper Lanterns".into(),
        nation: 1,
        tier: 2,
        grade: 2,
        ranking: 0,
        points: 0,
        members: 1,
        member_max: 20,
        alliance,
        alliance_leader: leader,
        symbol: 0,
        notice: "Meet at dusk".into(),
        method: p::ClanMethod::Free,
        cloak: 0,
        cloak_colour: 0,
        wins: 0,
        losses: 0,
    }
}

fn info(f: &mut Fixture, duty: u8, clan: Option<p::ClanRecord>) {
    f.reply(Reply::ClanInfo(p::ClanInfo { duty, clan }));
}

fn roster(f: &mut Fixture) {
    let member = |name: &str, online| p::ClanMember {
        name: name.into(),
        duty: 1,
        level: 12,
        class: 1,
        online,
        last_online: None,
        note: String::new(),
    };
    f.reply(Reply::ClanMembers(p::ClanMembers {
        max: 20,
        members: vec![member("Mica", true), member("Aster", false), member("Elm", true)],
    }));
}

fn click(f: &mut Fixture, window: &str, button: &str) {
    f.front.clan_input(&f.click(window, button));
}

fn box_text(f: &Fixture) -> String {
    f.front.state().boxes.last().unwrap().text.clone()
}

fn list<'a>(f: &'a Fixture, window: &str, path: &str) -> &'a List {
    let ControlState::List(list) = &f.node(window, path).control else {
        panic!("expected a list")
    };
    list
}

fn select(f: &mut Fixture, window: &str, path: &str, index: usize) {
    let node = f.control(window, path);
    f.front.clan_input(&UiFrame {
        events: vec![UiEvent::SelectionChanged {
            node,
            selected: Some(index),
        }],
        ..Default::default()
    });
}

fn result(
    f: &mut Fixture,
    action: p::SocialAction,
    code: p::SocialCode,
    amount: Option<u64>,
    detail: p::Detail,
) {
    f.reply(Reply::SocialResult(p::SocialResult {
        action,
        code,
        name: Some("Mica".into()),
        amount,
        ids: vec![],
        detail,
    }));
}

#[test]
fn t_csc_002_results_use_first_match_detail_and_empty_arguments() {
    let mut f = fixture(
        r#"
social.results = [
  {action="*", code="name_invalid", text="clans.result", colour=0xff123456, close="clan_name"},
  {action="clan_create", code="*", text="clans.create.cost_line"},
]
"#,
    );
    info(&mut f, 1, Some(record(0, false)));
    f.front.clan_name_open("clans.create.prompt");
    result(
        &mut f,
        p::SocialAction::ClanCreate,
        p::SocialCode::NameInvalid,
        None,
        None,
    );
    let line = f.front.hud().unwrap().lines().back().unwrap();
    assert_eq!(
        (line.text.as_str(), line.colour),
        ("Mica [] [75] Paper Lanterns [24]", 0xff123456)
    );
    assert!(!f.visible("clan_name"));
    result(
        &mut f,
        p::SocialAction::ClanCreate,
        p::SocialCode::NameInvalid,
        Some(0),
        None,
    );
    assert_eq!(
        f.front.hud().unwrap().lines().back().unwrap().text,
        "Mica [0] [75] Paper Lanterns [24]"
    );
    result(
        &mut f,
        p::SocialAction::ClanCreate,
        p::SocialCode::NameInvalid,
        None,
        Some(p::ItemDetail {
            text: "clans.detail".into(),
            args: vec!["7".into()],
        }),
    );
    assert_eq!(
        f.front.hud().unwrap().lines().back().unwrap().text,
        "Server detail 7"
    );
    result(
        &mut f,
        p::SocialAction::ClanInvite,
        p::SocialCode::Offline,
        None,
        None,
    );
    let line = f.front.hud().unwrap().lines().back().unwrap();
    assert_eq!(
        (line.text.as_str(), line.colour),
        ("Unavailable Mica", 0xffff3b3b)
    );
    let before = f.front.hud().unwrap().lines().len();
    result(&mut f, p::SocialAction::ClanInvite, p::SocialCode::Ok, None, None);
    assert_eq!(f.front.hud().unwrap().lines().len(), before);
}

/// CSC-002 (Q-2457): as a `code`, `*` stands for every failure. A saved notice (`ok`) prints nothing from a `*` row; a
/// refusal still takes it; and a row whose code is `ok` answers the success.
#[test]
fn t_csc_002_q2457_a_wildcard_code_row_never_answers_ok() {
    let mut f = fixture(
        r#"
social.results = [
  {action="clan_notice", code="*", text="clans.result", colour=0xff123456},
  {action="clan_invite", code="ok", text="clans.result", colour=0xff654321},
]
"#,
    );
    info(&mut f, 1, Some(record(0, false)));
    let before = f.front.hud().unwrap().lines().len();
    result(&mut f, p::SocialAction::ClanNotice, p::SocialCode::Ok, None, None);
    assert_eq!(f.front.hud().unwrap().lines().len(), before);
    result(
        &mut f,
        p::SocialAction::ClanNotice,
        p::SocialCode::TooLong,
        None,
        None,
    );
    assert_eq!(f.front.hud().unwrap().lines().len(), before + 1);
    assert_eq!(f.front.hud().unwrap().lines().back().unwrap().colour, 0xff123456);
    result(&mut f, p::SocialAction::ClanInvite, p::SocialCode::Ok, None, None);
    assert_eq!(f.front.hud().unwrap().lines().len(), before + 2);
    assert_eq!(f.front.hud().unwrap().lines().back().unwrap().colour, 0xff654321);
}

/// #178: the texts of the result rows below.
const RESULT_TEXTS: &str = r#"
"results.refused" = "Refused here"
"results.done" = "Done here"
"#;

/// The information lines (text and colour) and the posted boxes' texts.
type Shown = (Vec<(String, u32)>, Vec<String>);

fn shown(f: &Fixture) -> Shown {
    (
        f.front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .map(|line| (line.text.clone(), line.colour))
            .collect(),
        f.front
            .state()
            .boxes
            .iter()
            .map(|posted| posted.text.clone())
            .collect(),
    )
}

/// One more line `text` in `colour` and no new box for `show = "line"`; a box `text` and no new line for `box`.
fn printed(f: &Fixture, before: &Shown, show: &str, text: &str, colour: u32, context: &str) {
    let (lines, boxes) = shown(f);
    if show == "line" {
        assert_eq!(lines.len(), before.0.len() + 1, "{context}");
        assert_eq!(lines.last(), Some(&(text.to_owned(), colour)), "{context}");
        assert_eq!(boxes, before.1, "{context}");
    } else {
        assert_eq!(lines, before.0, "{context}");
        assert_eq!(boxes.last().map(String::as_str), Some(text), "{context}");
    }
}

/// #178 (CSC-002, Q-2457): `action`'s results, sent by `answer`, under a `*` row with a failure text and no `ok` row,
/// shown as a line and as a box: `ok` prints nothing, and a code with no row of its own (`offline`) prints the `*`
/// row. With an `ok` row added after the `*` row, `ok` prints that row when `ok_answers` (the path shows `ok` by
/// CSC-002), else still nothing.
fn wildcard_code_rows(action: &str, ok_answers: bool, answer: impl Fn(&mut Fixture, p::SocialCode)) {
    for show in ["line", "box"] {
        for ok_row in [false, true] {
            let context = format!("{action}, show {show}, ok row {ok_row}");
            let ok = if ok_row {
                format!(
                    r#"{{action="{action}", code="ok", text="results.done", colour=0xff654321, show="{show}"}},"#
                )
            } else {
                String::new()
            };
            let config = format!(
                r#"
social.results = [
  {{action="{action}", code="*", text="results.refused", colour=0xff123456, show="{show}"}},
  {ok}
]
"#
            );
            let mut f = fixture_with(&config, LAYOUTS, |source| {
                source.insert("strings/en/results.toml", RESULT_TEXTS);
            });
            info(&mut f, 1, Some(record(0, false)));
            let before = shown(&f);
            answer(&mut f, p::SocialCode::Ok);
            if ok_row && ok_answers {
                printed(&f, &before, show, "Done here", 0xff654321, &context);
            } else {
                assert_eq!(shown(&f), before, "{context}: ok");
            }
            let before = shown(&f);
            answer(&mut f, p::SocialCode::Offline);
            printed(&f, &before, show, "Refused here", 0xff123456, &context);
        }
    }
}

/// #178 (CSC-002, Q-2457): a saved clan notice prints nothing from a `*` row.
#[test]
fn t_csc_002_q2457_clan_notice_ok_takes_only_an_ok_row() {
    wildcard_code_rows("clan_notice", true, |f, code| {
        result(f, p::SocialAction::ClanNotice, code, None, None)
    });
}

/// #178 (CSC-002, Q-2457): a war declared prints nothing from a `*` row.
#[test]
fn t_csc_002_q2457_clan_war_ok_takes_only_an_ok_row() {
    wildcard_code_rows("clan_war", true, |f, code| {
        result(f, p::SocialAction::ClanWar, code, None, None)
    });
}

/// #178 (CSC-002, Q-2457): a battle asked for prints nothing from a `*` row.
#[test]
fn t_csc_002_q2457_clan_battle_ok_takes_only_an_ok_row() {
    wildcard_code_rows("clan_battle", true, |f, code| {
        result(f, p::SocialAction::ClanBattle, code, None, None)
    });
}

/// #178 (CSC-002, Q-2457): a symbol check prints nothing from a `*` row on `ok`, as a `SocialResult` and as
/// `SymbolAllowed`; `SymbolAllowed { ok }` leads to the upload instead (CSC-084), so an `ok` row prints nothing there.
#[test]
fn t_csc_002_q2457_symbol_check_ok_takes_only_an_ok_row() {
    wildcard_code_rows("symbol_check", true, |f, code| {
        result(f, p::SocialAction::SymbolCheck, code, None, None)
    });
    wildcard_code_rows("symbol_check", false, |f, code| {
        f.reply(Reply::SymbolAllowed(p::SymbolAllowed {
            code,
            cost: 0,
            version: 0,
        }))
    });
}

/// CSC-002 (Q-2515): on the clan results' path, `ok` with a `detail` and no row prints nothing; a refusal with a
/// `detail` and no row prints the detail as before, in `social.fail_colour`.
#[test]
fn t_csc_002_q2515_ok_with_a_detail_and_no_row_prints_nothing() {
    let mut f = fixture("");
    info(&mut f, 1, Some(record(0, false)));
    let detail = || {
        Some(p::ItemDetail {
            text: "clans.detail".into(),
            args: vec!["7".into()],
        })
    };
    let before = shown(&f);
    result(
        &mut f,
        p::SocialAction::ClanNotice,
        p::SocialCode::Ok,
        None,
        detail(),
    );
    assert_eq!(shown(&f), before);
    result(
        &mut f,
        p::SocialAction::ClanNotice,
        p::SocialCode::NotFound,
        None,
        detail(),
    );
    printed(&f, &before, "line", "Server detail 7", 0xffff3b3b, "refusal");
}

#[test]
fn t_csc_003_conditions_combine_real_local_and_target_marks() {
    let mut f = fixture("");
    info(&mut f, 1, Some(record(0, false)));
    assert!(
        f.front
            .clan_condition("me:in_clan & me:clan_duty:1 & me:clan_grade:2-3 & !me:unknown")
    );
    assert!(
        f.front
            .clan_condition("me:clan_tier:1-2 & me:clan_perm:invite | me:unknown")
    );
    assert!(
        f.front
            .clan_condition("me:unknown | me:clan_feature:donate & !me:in_alliance")
    );
    assert!(!f.front.clan_condition("me:unknown | me:in_clan & in_clan"));
    assert!(!f.front.clan_condition("me:clan_grade:3-8 | me:clan_duty:2"));
}

#[test]
fn t_csc_021_clan_fields_follow_roster_and_clear_on_leave() {
    let mut f = fixture("");
    f.front.open_clan_page();
    assert_eq!(f.text("clan", "Text_clan_MemberCount"), "");
    assert!(f.node("clan", "btn_clan_admit").hidden);
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    assert_eq!(f.text("clan", "Text_ClansName"), "Paper Lanterns");
    assert_eq!(f.text("clan", "Text_clan_Duty"), "Coordinator");
    assert_eq!(f.text("clan", "Text_ClansGrade"), "Grade 6");
    assert_eq!(f.text("clan", "text_notice"), "Meet at dusk");
    assert_eq!(f.text("clan", "Text_clan_MemberCount"), "Waiting for roster");
    assert!(f.node("clan", "image_grade00").hidden);
    assert!(!f.node("clan", "image_grade01").hidden);
    roster(&mut f);
    f.front.advance_clan();
    assert_eq!(f.text("clan", "Text_clan_MemberCount"), "3/20");
    info(&mut f, 0, None);
    f.front.advance_clan();
    for path in [
        "Text_ClansName",
        "Text_clan_Duty",
        "Text_ClansGrade",
        "Text_clan_MemberCount",
        "text_notice",
    ] {
        assert_eq!(f.text("clan", path), "");
    }
    assert!(list(&f, "clan", "List_clan_ChrID").rows().is_empty());
    assert!(!f.node("clan", "btn_clan_refresh").hidden);
    assert!(f.node("clan", "Btn_clan_Remove").hidden);
}

#[test]
fn t_csc_022_member_rows_keep_wire_order_colours_and_selection() {
    let mut f = fixture("");
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    roster(&mut f);
    let names = list(&f, "clan", "List_clan_ChrID").rows();
    assert_eq!(
        names
            .iter()
            .map(|row| (row.text.as_str(), row.colour))
            .collect::<Vec<_>>(),
        [("Mica", 0xff00ff00), ("Aster", 0xff808080)]
    );
    assert_eq!(list(&f, "clan", "List_clan_Grade").rows()[0].text, "Chief");
    assert_eq!(list(&f, "clan", "List_clan_Grade").rows()[1].text, "Offline");
    assert_eq!(list(&f, "clan", "List_clan_Level").rows()[0].text, "12");
    assert_eq!(list(&f, "clan", "List_clan_Level").rows()[1].text, "");
    assert_eq!(list(&f, "clan", "List_clan_Job").rows()[1].text, "");
    select(&mut f, "clan", "List_clan_Level", 1);
    for column in [
        "List_clan_Grade",
        "List_clan_ChrID",
        "List_clan_Level",
        "List_clan_Job",
    ] {
        assert_eq!(list(&f, "clan", column).selected(), Some(1));
    }
}

const MEMBER_COLUMNS: [&str; 4] = [
    "List_clan_Grade",
    "List_clan_ChrID",
    "List_clan_Level",
    "List_clan_Job",
];

fn selections(f: &Fixture) -> Vec<Option<usize>> {
    MEMBER_COLUMNS
        .iter()
        .map(|column| list(f, "clan", column).selected())
        .collect()
}

fn members(f: &mut Fixture, names: &[&str]) {
    let members = names
        .iter()
        .map(|name| p::ClanMember {
            name: (*name).into(),
            duty: 1,
            level: 12,
            class: 1,
            online: true,
            last_online: None,
            note: String::new(),
        })
        .collect();
    f.reply(Reply::ClanMembers(p::ClanMembers { max: 20, members }));
}

// CSC-022 (Q-1837): each `ClanMembers` selects the first row in all four lists, so the chief listed first sees
// Transfer, not Appoint (CSC-023). A scroll keeps the selection, a refill goes back to the first row whoever it
// is, and an empty list selects nothing (`me:selected_self` false).
#[test]
fn t_csc_022_each_member_list_selects_its_first_row() {
    let mut f = fixture("");
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    members(&mut f, &["Aster", "Mica", "Elm"]);
    f.front.clan_input(&UiFrame::default());
    assert_eq!(selections(&f), [Some(0); 4]);
    assert!(f.node("clan", "Btn_clan_Appoint").hidden);
    assert!(!f.node("clan", "Btn_clan_transfer").hidden);
    // A scroll keeps the selection on the chief: the scroll bar, and the wheel over a list (which moves the list's
    // own selection a row).
    let scrollbar = f.control("clan", "scrollbar_list");
    f.front.clan_input(&UiFrame {
        events: vec![UiEvent::ValueChanged {
            node: scrollbar,
            value: 1,
        }],
        ..Default::default()
    });
    assert_eq!(selections(&f), [Some(0); 4]);
    let mut wheel = UiFrame {
        events: vec![UiEvent::SelectionChanged {
            node: f.control("clan", "List_clan_ChrID"),
            selected: Some(1),
        }],
        ..Default::default()
    };
    wheel.input.wheel[1] = -1.0;
    f.front.clan_input(&wheel);
    assert_eq!(selections(&f), [Some(0); 4]);
    assert!(!f.node("clan", "Btn_clan_transfer").hidden);
    // A refill selects its first row again, not the name selected before.
    select(&mut f, "clan", "List_clan_ChrID", 1);
    assert_eq!(selections(&f), [Some(1); 4]);
    members(&mut f, &["Elm", "Mica", "Aster"]);
    f.front.clan_input(&UiFrame::default());
    assert_eq!(list(&f, "clan", "List_clan_ChrID").first_row(), 0);
    assert_eq!(selections(&f), [Some(0); 4]);
    assert!(!f.node("clan", "Btn_clan_Appoint").hidden);
    assert!(f.node("clan", "Btn_clan_transfer").hidden);
    members(&mut f, &["Aster"]);
    f.front.clan_input(&UiFrame::default());
    assert_eq!(selections(&f), [Some(0); 4]);
    assert!(!f.node("clan", "Btn_clan_transfer").hidden);
    // No rows, no selection.
    members(&mut f, &[]);
    f.front.clan_input(&UiFrame::default());
    assert_eq!(selections(&f), [None; 4]);
    assert!(f.node("clan", "Btn_clan_transfer").hidden);
}

#[test]
fn t_csc_023_member_actions_recheck_selection_confirmation_and_gate() {
    let mut f = fixture("");
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    f.requests();
    roster(&mut f);
    select(&mut f, "clan", "List_clan_ChrID", 1);
    assert!(f.node("clan", "Btn_clan_Appoint").hidden);
    assert!(!f.node("clan", "Btn_clan_transfer").hidden);
    select(&mut f, "clan", "List_clan_ChrID", 0);
    assert!(!f.node("clan", "Btn_clan_Appoint").hidden);
    assert!(f.node("clan", "Btn_clan_transfer").hidden);
    click(&mut f, "clan", "Btn_clan_Appoint");
    click(&mut f, "clan", "Btn_clan_Appoint");
    assert_eq!(
        f.requests(),
        [Request::ClanSetDuty(p::ClanSetDuty {
            name: "Mica".into(),
            duty: 2
        })]
    );
    click(&mut f, "clan", "Btn_clan_Remove");
    assert_eq!(box_text(&f), "Remove Mica?");
    assert!(f.requests().is_empty());
    f.answer(DECISION, BoxAnswer::Yes);
    assert_eq!(
        f.requests(),
        [Request::ClanRemove(p::ClanRemove { name: "Mica".into() })]
    );
    info(&mut f, 2, Some(record(0, false)));
    f.front.advance_clan();
    assert!(f.node("clan", "Btn_clan_Remove").hidden);
}

#[test]
fn t_csc_024_visible_clan_page_refreshes_only_for_gated_events() {
    let mut f = fixture("clans.list_interval = 8");
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    assert_eq!(
        f.requests(),
        [Request::ClanMembersRequest(p::ClanMembersRequest {})]
    );
    let event = |kind| {
        Reply::ClanEvent(p::ClanEvent {
            kind,
            name: None,
            other: None,
            value: None,
        })
    };
    f.at(7.9);
    f.reply(event(p::ClanEventKind::Duty));
    f.front.advance_clan();
    assert!(f.requests().is_empty());
    f.at(8.0);
    f.reply(event(p::ClanEventKind::Online));
    f.front.advance_clan();
    assert!(f.requests().is_empty());
    f.reply(event(p::ClanEventKind::Tier));
    f.reply(event(p::ClanEventKind::Chief));
    f.front.advance_clan();
    assert_eq!(
        f.requests(),
        [Request::ClanMembersRequest(p::ClanMembersRequest {})]
    );
    f.front.clan_hide("status");
    f.at(16.0);
    f.reply(event(p::ClanEventKind::Joined));
    f.front.advance_clan();
    assert!(f.requests().is_empty());
}

const EMPTY_ACTIVE: &str =
    "clans.tab = {control='btn_clan', alt_control='btn_knights', active='', alt_active=''}";

/// `LAYOUTS` with another status window.
fn with_status<'a>(status: &'a [&'a str]) -> Vec<(&'a str, &'a [&'a str])> {
    LAYOUTS
        .iter()
        .map(|&(name, paths)| (name, if name == "status" { status } else { paths }))
        .collect()
}

/// Status window controls reported as unresolved.
fn missing_tabs(f: &Fixture) -> Vec<String> {
    f.front
        .hud
        .as_ref()
        .unwrap()
        .windows
        .missing()
        .filter(|(layout, _)| *layout == "ui/status.cslayout")
        .map(|(_, control)| control.to_owned())
        .collect()
}

fn show_status(f: &mut Fixture) {
    let status = f.window("status");
    f.front.ui.windows.show(status, true);
}

fn pressed(f: &Fixture, path: &str) -> bool {
    f.node("status", path).button_visual == ButtonVisual::Pressed
}

#[test]
fn t_csc_020_tabs_without_active_images_switch_pages() {
    // Q-1839: empty active names with no active images in the layout.
    let mut f = fixture(EMPTY_ACTIVE);
    assert_eq!(missing_tabs(&f), Vec::<String>::new());
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    show_status(&mut f);
    click(&mut f, "status", "btn_clan");
    assert!(f.visible("clan") && !f.visible("clan_alt"));
    assert!(!f.node("status", "btn_clan").hidden && pressed(&f, "btn_clan"));
    assert!(f.node("status", "btn_knights").hidden);
    info(&mut f, 1, Some(record(10, false)));
    f.front.advance_clan();
    click(&mut f, "status", "btn_knights");
    assert!(f.visible("clan_alt") && !f.visible("clan"));
    assert!(!f.node("status", "btn_knights").hidden && pressed(&f, "btn_knights"));
    assert!(f.node("status", "btn_clan").hidden);
}

#[test]
fn t_csc_020_empty_active_names_use_no_status_control() {
    // The layout keeps its active images and an unnamed image; an empty active name uses neither.
    let status = r#"format=1
design_size=[640,480]
[root]
id='root'
kind='window'
rect=[0,0,160,120]
[[root.children]]
id='btn_clan'
kind='button'
rect=[0,0,48,19]
[[root.children]]
id='btn_clan_active'
kind='image'
rect=[50,0,98,19]
[[root.children]]
id='btn_knights'
kind='button'
rect=[100,0,148,19]
[[root.children]]
id='btn_knights_active'
kind='image'
rect=[0,20,48,39]
[[root.children]]
id='btn_close'
kind='button'
rect=[50,20,98,39]
[[root.children]]
id=''
kind='image'
rect=[100,20,148,39]
"#;
    let mut f = fixture_with(EMPTY_ACTIVE, LAYOUTS, |source| {
        let layout = cs_formats::layout::read(status.as_bytes()).unwrap();
        source.insert("ui/status.cslayout", cs_formats::layout::write(&layout).unwrap());
    });
    assert_eq!(missing_tabs(&f), Vec::<String>::new());
    let images = ["btn_clan_active", "btn_knights_active", ""];
    let shown = |f: &Fixture| images.map(|path| f.node("status", path).hidden);
    let before = shown(&f);
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    show_status(&mut f);
    click(&mut f, "status", "btn_clan_active");
    assert!(!f.visible("clan"));
    assert!(f.requests().is_empty());
    click(&mut f, "status", "btn_clan");
    assert!(f.visible("clan"));
    assert!(!f.node("status", "btn_clan").hidden && pressed(&f, "btn_clan"));
    assert_eq!(shown(&f), before);
    info(&mut f, 1, Some(record(10, false)));
    f.front.advance_clan();
    click(&mut f, "status", "btn_knights");
    assert!(f.visible("clan_alt"));
    assert!(!f.node("status", "btn_knights").hidden && pressed(&f, "btn_knights"));
    assert_eq!(shown(&f), before);
}

#[test]
fn t_csc_020_absent_tab_keys_keep_the_default_active_images() {
    let status = [
        "btn_clan",
        "btn_clan_active",
        "btn_knights",
        "btn_knights_active",
        "btn_close",
    ];
    let mut f = fixture_with("", &with_status(&status), |_| {});
    assert_eq!(missing_tabs(&f), Vec::<String>::new());
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    show_status(&mut f);
    click(&mut f, "status", "btn_clan");
    assert!(f.visible("clan"));
    assert!(f.node("status", "btn_clan").hidden && !pressed(&f, "btn_clan"));
    assert!(!f.node("status", "btn_clan_active").hidden);
    assert!(f.node("status", "btn_knights").hidden && f.node("status", "btn_knights_active").hidden);
    click(&mut f, "status", "btn_clan_active");
    assert!(f.visible("clan"));
    // The defaults stay required: a layout without them reports both.
    let f = fixture("");
    assert_eq!(missing_tabs(&f), ["btn_clan_active", "btn_knights_active"]);
}

const TOGGLE_TABS: &str =
    "clans.tab = {control='btn_clan', alt_control='btn_clan_alt', active='btn_clan_active', alt_active=''}";

/// A `status` layout whose tabs are toggles (UIS-030): the clan tab with its second button in its place, the
/// alternate clan tab without one and a status tab, all right of the pages, which share the window's corner and are
/// 160 px wide.
const TOGGLE_STATUS: &str = r#"format=1
design_size=[640,480]
[root]
id='root'
kind='window'
rect=[0,0,400,60]
[[root.children]]
id='btn_clan'
kind='button'
mode='toggle'
rect=[200,0,248,19]
[[root.children]]
id='btn_clan_active'
kind='button'
mode='toggle'
rect=[200,0,248,19]
[[root.children]]
id='btn_clan_alt'
kind='button'
mode='toggle'
rect=[250,0,298,19]
[[root.children]]
id='btn_status'
kind='button'
mode='toggle'
rect=[300,0,348,19]
[[root.children]]
id='btn_close'
kind='button'
rect=[350,0,398,19]
"#;

/// The clan fixture with [`TOGGLE_STATUS`] and a status tab for `status_page`, with the item windows' strings.
fn toggle_tab_fixture() -> Fixture {
    fixture_with(TOGGLE_TABS, LAYOUTS, |source| {
        let layout = cs_formats::layout::read(TOGGLE_STATUS.as_bytes()).unwrap();
        source.insert("ui/status.cslayout", cs_formats::layout::write(&layout).unwrap());
        source.insert(
            "strings/en/items.toml",
            "'items.cannot_equip'='-'\n'items.destroy_confirm'='-'\n'items.count.quantity'='-'",
        );
        source.insert(
            "profile/ui/items.toml",
            "[iwn.status]\ntabs = [{control='btn_status',window='status_page'}]",
        );
    })
}

/// The centre of `path` of `window`.
fn centre(f: &Fixture, window: &str, path: &str) -> [f64; 2] {
    let [l, t, r, b] = f.node(window, path).rect;
    [f64::from(l + r) / 2.0, f64::from(t + b) / 2.0]
}

/// One client frame (`FrontRuntime::run_ui`: the clan update, the UI's pass and the input of that pass) with the
/// pointer at `point` and, when `left` names a state, the left button pressed or released there.
fn frame_at(f: &mut Fixture, [x, y]: [f64; 2], left: Option<ButtonState>) {
    let position = CursorPosition { x, y };
    f.front.queue_input(InputEvent::CursorMoved(position));
    if let Some(state) = left {
        f.front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
    }
    f.front.run_ui(&mut crate::front::HeadlessPlatform);
}

/// A left click on `path` of `window` through two client frames, a second after the last click so that it is no
/// double click; returns the point clicked.
fn click_at(f: &mut Fixture, window: &str, path: &str) -> [f64; 2] {
    let now = f.front.time.now + 1.0;
    f.at(now);
    let point = centre(f, window, path);
    frame_at(f, point, Some(ButtonState::Pressed));
    frame_at(f, point, Some(ButtonState::Released));
    point
}

/// A button's hidden flag, checked state and look.
fn button_state(f: &Fixture, window: &str, path: &str) -> (bool, bool, ButtonVisual) {
    let node = f.node(window, path);
    let checked = matches!(&node.control, ControlState::Button(button) if button.checked());
    (node.hidden, checked, node.button_visual)
}

/// Whether `point` is inside `path` of `window`.
fn holds(f: &Fixture, window: &str, path: &str, [x, y]: [f64; 2]) -> bool {
    let [l, t, r, b] = f.node(window, path).rect.map(f64::from);
    (l..r).contains(&x) && (t..b).contains(&y)
}

/// UIS-030A (#234), CSC-020: clan tabs authored as toggles, the clan tab with a second button in its place and the
/// alternate one without, selected and left for a status tab in turn, back and forth and twice on one, the shown
/// second button included. After each click, one frame with the pointer still on the clicked spot and one with it
/// away: the shown tab without a second button is checked and drawn pressed while its page shows and cleared once
/// the status tab is chosen; of the pair, the shown button is the selection and neither is ever checked or drawn
/// pressed; a cleared button under the pointer draws hover.
#[test]
fn uis_030a_234_toggle_clan_tabs_show_only_the_selected_one_pressed() {
    let mut f = toggle_tab_fixture();
    assert_eq!(missing_tabs(&f), Vec::<String>::new());
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    show_status(&mut f);
    let away = [380.0, 50.0];
    let mut alliance = 0;
    for (step, (clan, clicked, page)) in [
        (0, "btn_clan", Some("clan")),
        (0, "btn_clan_active", Some("clan")),
        (0, "btn_clan_active", Some("clan")),
        (0, "btn_status", None),
        (0, "btn_clan", Some("clan")),
        (0, "btn_status", None),
        (10, "btn_clan_alt", Some("clan_alt")),
        (10, "btn_clan_alt", Some("clan_alt")),
        (10, "btn_status", None),
        (10, "btn_clan_alt", Some("clan_alt")),
        (10, "btn_status", None),
    ]
    .into_iter()
    .enumerate()
    {
        if clan != alliance {
            alliance = clan;
            info(&mut f, 1, Some(record(alliance, false)));
        }
        let alternate = alliance != 0;
        let point = click_at(&mut f, "status", clicked);
        for (frame, at) in [("on", point), ("away", away)] {
            frame_at(&mut f, at, None);
            let step = format!("click {step} on {clicked}, pointer {frame}");
            assert_eq!(f.visible("clan"), page == Some("clan"), "{step}: clan");
            assert_eq!(
                f.visible("clan_alt"),
                page == Some("clan_alt"),
                "{step}: clan_alt"
            );
            for path in ["btn_clan", "btn_clan_active", "btn_clan_alt", "btn_status"] {
                let shown = match path {
                    "btn_clan" => !alternate && page.is_none(),
                    "btn_clan_active" => page == Some("clan"),
                    "btn_clan_alt" => alternate,
                    _ => true,
                };
                // The second button and the tab it stands for are never checked.
                let checked = match path {
                    "btn_clan_alt" => page == Some("clan_alt"),
                    "btn_status" => page.is_none(),
                    _ => false,
                };
                let (hidden, is_checked, visual) = button_state(&f, "status", path);
                assert_eq!((hidden, is_checked), (!shown, checked), "{step}: {path}");
                if !shown {
                    continue;
                }
                if checked {
                    assert_eq!(visual, ButtonVisual::Pressed, "{step}: {path}");
                } else if frame == "on" && holds(&f, "status", path, point) {
                    assert_eq!(visual, ButtonVisual::Hover, "{step}: {path} under the pointer");
                } else {
                    assert_ne!(visual, ButtonVisual::Pressed, "{step}: {path}");
                }
            }
        }
    }
}

#[test]
fn t_csc_030_create_checks_precede_focused_name_entry() {
    let mut f =
        fixture(r#"clans.create_checks = [{fail_when="level < 12 & !me:in_clan", text="clans.check"}]"#);
    f.reply(Reply::ClanCreateOpen(p::ClanCreateOpen {}));
    assert_eq!(box_text(&f), "Requires level 12 and 75");
    assert!(!f.visible("clan_name"));
    f.front.close_box("clans.create.check");
    info(&mut f, 1, Some(record(0, false)));
    f.front.clan_command("clan_create", "");
    assert!(f.visible("clan_name"));
    assert_eq!(f.text("clan_name", "Text_Message"), "Choose a name");
    assert_eq!(f.text("clan_name", "Edit_Clan"), "");
    let id = f.control("clan_name", "Edit_Clan");
    assert_eq!(
        f.front
            .ui
            .windows
            .window(f.window("clan_name"))
            .unwrap()
            .tree
            .focused_entry(),
        Some(id)
    );
    assert!(
        matches!(&f.node("clan_name", "Edit_Clan").kind, NodeKind::Entry(entry) if entry.max_bytes == 24)
    );
}

#[test]
fn t_csc_031_create_name_validation_requires_confirmation() {
    let mut f =
        fixture(r#"social.results = [{action="clan_create",code="name_invalid",text="clans.result"}]"#);
    f.reply(Reply::ClanCreateOpen(p::ClanCreateOpen {}));
    click(&mut f, "clan_name", "btn_yes");
    assert!(f.visible("clan_name"));
    assert!(f.requests().is_empty());
    f.set_entry("clan_name", "Edit_Clan", "Bad!");
    click(&mut f, "clan_name", "btn_yes");
    assert!(!f.visible("clan_name"));
    assert_eq!(
        f.front.hud().unwrap().lines().back().unwrap().text,
        "Bad! [] [75]  [24]"
    );
    f.reply(Reply::ClanCreateOpen(p::ClanCreateOpen {}));
    f.set_entry("clan_name", "Edit_Clan", "Lantern");
    click(&mut f, "clan_name", "btn_yes");
    assert_eq!(box_text(&f), "Create for 75?");
    assert!(f.requests().is_empty());
    f.answer(DECISION, BoxAnswer::Yes);
    assert_eq!(
        f.requests(),
        [Request::ClanCreate(p::ClanCreate {
            name: "Lantern".into()
        })]
    );
}

#[test]
fn t_csc_032_taken_reopens_entry_and_success_reports_amount() {
    let mut f = fixture("");
    result(
        &mut f,
        p::SocialAction::ClanCreate,
        p::SocialCode::NameTaken,
        None,
        None,
    );
    assert!(f.visible("clan_name"));
    assert_eq!(f.text("clan_name", "Text_Message"), "Pick another");
    assert_eq!(f.text("clan_name", "Edit_Clan"), "");
    info(&mut f, 1, Some(record(0, false)));
    result(
        &mut f,
        p::SocialAction::ClanCreate,
        p::SocialCode::Ok,
        Some(0),
        None,
    );
    let line = f.front.hud().unwrap().lines().back().unwrap();
    assert_eq!((line.text.as_str(), line.colour), ("Paid [0]", 0xffff3b3b));
    result(&mut f, p::SocialAction::ClanCreate, p::SocialCode::Ok, None, None);
    assert_eq!(f.front.hud().unwrap().lines().back().unwrap().text, "Paid []");
}

#[test]
fn t_csc_035_invite_replacement_answer_and_timeout() {
    let mut f = fixture("");
    let invite = |invite, inviter: &str| {
        Reply::ClanInvited(p::ClanInvited {
            invite,
            clan: "Paper Lanterns".into(),
            inviter: inviter.into(),
        })
    };
    f.reply(invite(1, "Mica"));
    assert_eq!(box_text(&f), "Mica invites you to Paper Lanterns");
    f.at(0.25);
    f.reply(invite(2, "Elm"));
    assert_eq!(f.front.state().boxes.len(), 1);
    assert_eq!(box_text(&f), "Elm invites you to Paper Lanterns");
    f.at(0.5);
    f.front.advance_clan();
    f.answer(INVITE, BoxAnswer::No);
    assert_eq!(
        f.requests(),
        [Request::ClanInviteAnswer(p::ClanInviteAnswer {
            invite: 2,
            accept: false
        })]
    );
    f.reply(invite(3, "Mica"));
    f.at(0.99);
    f.front.advance_clan();
    assert_eq!(f.front.state().boxes.len(), 1);
    f.at(1.0);
    f.front.advance_clan();
    assert!(f.front.state().boxes.is_empty());
    assert!(f.requests().is_empty());
}

#[test]
fn t_csc_036_leave_and_disband_use_role_specific_confirmation() {
    let mut f = fixture("");
    f.front.clan_command("clan_leave", "");
    assert!(f.front.state().boxes.is_empty());
    info(&mut f, 2, Some(record(0, false)));
    f.front.clan_command("clan_leave", "");
    assert_eq!(box_text(&f), "Leave?");
    f.answer(DECISION, BoxAnswer::No);
    assert!(f.requests().is_empty());
    info(&mut f, 1, Some(record(0, false)));
    f.front.clan_command("clan_leave", "");
    assert_eq!(box_text(&f), "Leave as chief?");
    f.answer(DECISION, BoxAnswer::Yes);
    f.front.clan_command("clan_disband", "");
    assert_eq!(box_text(&f), "Disband?");
    f.answer(DECISION, BoxAnswer::Yes);
    assert_eq!(
        f.requests(),
        [
            Request::ClanLeave(p::ClanLeave {}),
            Request::ClanDisband(p::ClanDisband {})
        ]
    );
}

#[test]
fn t_csc_037_events_format_arguments_and_defer_own_removal() {
    let mut f = fixture("");
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    f.reply(Reply::ClanEvent(p::ClanEvent {
        kind: p::ClanEventKind::Joined,
        name: Some("Mica".into()),
        other: Some("Lanterns".into()),
        value: Some(0),
    }));
    assert!(
        f.front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Mica joined Lanterns [0]" && line.colour == 0xff00ff00)
    );
    let removed = Reply::ClanEvent(p::ClanEvent {
        kind: p::ClanEventKind::Removed,
        name: Some("ASTER".into()),
        other: None,
        value: None,
    });
    f.reply(removed.clone());
    info(&mut f, 1, Some(record(0, false)));
    f.front.advance_clan();
    assert_eq!(f.text("clan", "Text_ClansName"), "Paper Lanterns");
    f.reply(removed);
    f.front.advance_clan();
    assert_eq!(f.text("clan", "Text_ClansName"), "");
    assert!(
        f.front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Removed from clan")
    );
}

#[test]
fn t_csc_038_notice_requires_permission_and_empty_text_clears() {
    let mut f = fixture("clans.notice_show='none'");
    info(&mut f, 2, Some(record(0, false)));
    f.front.open_clan_page();
    f.requests();
    f.front.clan_command("clan_notice", "New notice");
    assert!(f.requests().is_empty());
    assert_eq!(f.text("clan", "text_notice"), "Meet at dusk");
    info(&mut f, 1, Some(record(0, false)));
    f.front.clan_command("clan_notice", "New notice");
    f.front.clan_command("clan_notice", "");
    assert_eq!(
        f.requests(),
        [
            Request::ClanNoticeSet(p::ClanNoticeSet {
                text: "New notice".into()
            }),
            Request::ClanNoticeSet(p::ClanNoticeSet { text: "".into() }),
        ]
    );
    let mut clan = record(0, false);
    clan.notice.clear();
    info(&mut f, 1, Some(clan));
    f.front.advance_clan();
    assert_eq!(f.text("clan", "text_notice"), "");
}

fn points(f: &mut Fixture, ok: bool, counter: u64) {
    f.reply(Reply::ClanPoints(p::ClanPoints {
        ok,
        counter,
        points: 127,
        method: p::ClanMethod::Auto,
    }));
}

#[test]
fn t_csc_040_points_render_integer_quotient_and_clear_failed_reply() {
    let mut f = fixture("");
    f.front.clan_open_points(false);
    assert_eq!(
        f.requests(),
        [Request::ClanPointsRequest(p::ClanPointsRequest {})]
    );
    let entry = f.control("clan_points", "edit_point");
    assert_eq!(
        f.front
            .ui
            .windows
            .window(f.window("clan_points"))
            .unwrap()
            .tree
            .focused_entry(),
        Some(entry)
    );
    assert!(
        matches!(&f.node("clan_points", "edit_point").kind, NodeKind::Entry(entry) if entry.replace_on_first_key)
    );
    points(&mut f, true, 22);
    assert_eq!(f.text("clan_points", "text_realm"), "22/127/12");
    points(&mut f, false, 22);
    assert_eq!(f.text("clan_points", "text_realm"), "");
}

#[test]
fn t_csc_041_donation_validates_then_waits_for_two_answers_and_gate() {
    let mut f = fixture("clans.points.confirms=['clans.first','clans.second']");
    f.front.clan_open_points(false);
    f.requests();
    points(&mut f, true, 4);
    f.set_entry("clan_points", "edit_point", "50");
    click(&mut f, "clan_points", "btn_save");
    assert_eq!(box_text(&f), "Counter too low");
    f.answer(POINT_ERROR, BoxAnswer::Ok);
    assert_eq!(f.text("clan_points", "edit_point"), "");
    points(&mut f, true, 5);
    f.set_entry("clan_points", "edit_point", "101");
    click(&mut f, "clan_points", "btn_save");
    assert_eq!(box_text(&f), "Amount too high");
    f.answer(POINT_ERROR, BoxAnswer::Ok);
    for now in [0.0, 4.9, 5.0] {
        f.at(now);
        f.set_entry("clan_points", "edit_point", "100");
        click(&mut f, "clan_points", "btn_save");
        assert_eq!(box_text(&f), "Donate 100?");
        f.answer(DONATION, BoxAnswer::Yes);
        assert!(f.requests().is_empty());
        assert_eq!(box_text(&f), "Confirm 100?");
        f.answer(DONATION, BoxAnswer::Yes);
        let requests = f.requests();
        if now == 4.9 {
            assert!(requests.is_empty());
        } else {
            assert_eq!(requests, [Request::ClanDonate(p::ClanDonate { amount: 100 })]);
        }
    }
    result(
        &mut f,
        p::SocialAction::ClanDonate,
        p::SocialCode::NotEnoughMoney,
        None,
        None,
    );
    assert!(!f.visible("clan_points"));
}

#[test]
fn t_csc_042_method_waits_for_reply_and_donations_keep_reply_order() {
    let mut f = fixture("");
    f.front.clan_show("clan_points_menu", false);
    click(&mut f, "clan_points_menu", "btn_method");
    assert_eq!(
        f.requests(),
        [Request::ClanPointsRequest(p::ClanPointsRequest {})]
    );
    assert!(f.node("clan_points_method", "btn_confirm").disabled);
    click(&mut f, "clan_points_method", "btn_confirm");
    assert!(f.requests().is_empty());
    points(&mut f, true, 8);
    assert_eq!(
        f.node("clan_points_method", "btn_autosave").button_visual,
        ButtonVisual::Pressed
    );
    click(&mut f, "clan_points_method", "btn_freesave");
    click(&mut f, "clan_points_method", "btn_confirm");
    assert_eq!(
        f.requests(),
        [Request::ClanMethodSet(p::ClanMethodSet {
            method: p::ClanMethod::Free
        })]
    );
    result(&mut f, p::SocialAction::ClanMethod, p::SocialCode::Ok, None, None);
    assert_eq!(
        f.front.hud().unwrap().lines().back().unwrap().text,
        "Manual contributions"
    );
    assert!(!f.visible("clan_points_method"));
    f.front.clan_show("clan_points_menu", false);
    click(&mut f, "clan_points_menu", "btn_list");
    assert_eq!(
        f.requests(),
        [Request::ClanDonationsRequest(p::ClanDonationsRequest {})]
    );
    f.reply(Reply::ClanDonations(p::ClanDonations {
        entries: vec![
            p::ClanDonation {
                name: "Mica".into(),
                donated: 2,
            },
            p::ClanDonation {
                name: "Elm".into(),
                donated: 5,
            },
        ],
    }));
    assert!(f.visible("clan_donations"));
    assert_eq!(list(&f, "clan_donations", "List_clan_ID").rows()[0].text, "Mica");
    assert_eq!(list(&f, "clan_donations", "List_clan_Point").rows()[1].text, "5");
    assert_eq!(
        list(&f, "clan_donations", "List_clan_ID").rows()[0].colour,
        0xff00ff00
    );
    assert_eq!(list(&f, "clan_donations", "List_clan_ID").selected(), None);
}

/// A layout of `buttons` (ID and rectangle) in a 160 by 60 window, each with its four pictures
/// `ui/<ID>_<role>.ktx2` (UIS-030 roles: 0 normal, 1 pressed, 2 hover, 3 disabled).
fn pictured_buttons(buttons: &[(&str, [i32; 4])]) -> String {
    let mut layout = String::from(
        "format=1\ndesign_size=[640,480]\n[root]\nid='root'\nkind='window'\nrect=[0,0,160,60]\n",
    );
    for (id, [l, t, r, b]) in buttons {
        layout.push_str(&format!(
            "[[root.children]]\nid='{id}'\nkind='button'\nrect=[{l},{t},{r},{b}]\n"
        ));
        for role in 0..4 {
            layout.push_str(&format!(
                "[[root.children.children]]\nid='img_{role}'\nkind='image'\nrole={role}\nrect=[{l},{t},{r},{b}]\n\
                 texture='ui/{id}_{role}.ktx2'\nuv=[0,0,1,1]\n"
            ));
        }
    }
    layout
}

/// The pictures `path` of `window` draws, by role, out of [`pictured_buttons`]' textures.
fn drawn_roles(f: &Fixture, window: &str, path: &str) -> Vec<u32> {
    let mut controls = cs_ui::controls::Controls::new(
        cs_ui::text::TextEngine::new(Default::default(), |_| None).unwrap(),
        Default::default(),
    );
    let tree = &f.front.ui.windows.window(f.window(window)).unwrap().tree;
    let mut list = cs_ui::draw::UiDrawList::default();
    controls.draw_layout(tree, &mut list).unwrap();
    let prefix = format!("ui/{path}_");
    list.quads
        .iter()
        .filter_map(|quad| {
            quad.texture
                .asset_id()?
                .strip_prefix(prefix.as_str())?
                .strip_suffix(".ktx2")?
                .parse()
                .ok()
        })
        .collect()
}

/// UIS-030A (#234), CSC-042: the method buttons take their look from their state. Before the points reply all but
/// `btn_close` are disabled and draw their disabled picture, the pointer on one too. The reply's method is checked
/// and drawn pressed and the other cleared; a cleared one under the pointer draws hover, also when the buttons are
/// drawn again with the pointer still on it; a click moves the pressed look to the clicked one. Opened again, the
/// buttons are disabled until the reply, the hovered one too.
#[test]
fn uis_030a_234_clan_method_buttons_take_their_look_from_their_state() {
    const METHOD: &str = "clan_points_method";
    const WAITING: [&str; 3] = ["btn_autosave", "btn_freesave", "btn_confirm"];
    let layout = pictured_buttons(&[
        ("btn_autosave", [0, 0, 48, 19]),
        ("btn_freesave", [50, 0, 98, 19]),
        ("btn_confirm", [100, 0, 148, 19]),
        ("btn_close", [0, 20, 48, 39]),
    ]);
    let mut f = fixture_with("", LAYOUTS, |source| {
        let layout = cs_formats::layout::read(layout.as_bytes()).unwrap();
        source.insert(
            format!("ui/{METHOD}.cslayout"),
            cs_formats::layout::write(&layout).unwrap(),
        );
    });
    let look = |f: &Fixture, path: &str| {
        let (_, checked, visual) = button_state(f, METHOD, path);
        (checked, visual, drawn_roles(f, METHOD, path))
    };
    let waiting = |f: &Fixture, step: &str| {
        for path in WAITING {
            assert!(f.node(METHOD, path).disabled, "{step}: {path}");
            let (checked, _, drawn) = look(f, path);
            assert_eq!((checked, drawn), (false, vec![3]), "{step}: {path}");
        }
    };
    let [auto, free] = ["btn_autosave", "btn_freesave"].map(|path| centre(&f, METHOD, path));
    let away = [150.0, 50.0];
    f.front.clan_show("clan_points_menu", false);
    click(&mut f, "clan_points_menu", "btn_method");
    assert!(f.visible(METHOD));
    f.requests();
    frame_at(&mut f, free, None);
    waiting(&f, "before the reply");

    points(&mut f, true, 8);
    assert_eq!(look(&f, "btn_autosave"), (true, ButtonVisual::Pressed, vec![1]));
    assert!(!f.node(METHOD, "btn_freesave").disabled);
    frame_at(&mut f, free, None);
    assert_eq!(look(&f, "btn_freesave"), (false, ButtonVisual::Hover, vec![2]));
    // Drawn again by a click on the chosen one, the pointer still on the other: it keeps its hover.
    click(&mut f, METHOD, "btn_autosave");
    assert_eq!(look(&f, "btn_freesave"), (false, ButtonVisual::Hover, vec![2]));
    assert_eq!(look(&f, "btn_autosave"), (true, ButtonVisual::Pressed, vec![1]));

    click_at(&mut f, METHOD, "btn_freesave");
    assert_eq!(look(&f, "btn_freesave"), (true, ButtonVisual::Pressed, vec![1]));
    assert_eq!(look(&f, "btn_autosave"), (false, ButtonVisual::Normal, vec![0]));
    frame_at(&mut f, away, None);
    assert_eq!(look(&f, "btn_freesave"), (true, ButtonVisual::Pressed, vec![1]));
    frame_at(&mut f, auto, None);
    assert_eq!(look(&f, "btn_autosave"), (false, ButtonVisual::Hover, vec![2]));
    assert_eq!(look(&f, "btn_freesave"), (true, ButtonVisual::Pressed, vec![1]));

    f.front.clan_hide(METHOD);
    let now = f.front.time.now + 5.0;
    f.at(now);
    f.front.clan_open_points(true);
    assert!(
        f.requests()
            .contains(&Request::ClanPointsRequest(p::ClanPointsRequest {}))
    );
    waiting(&f, "opened again");
    frame_at(&mut f, auto, None);
    waiting(&f, "opened again, the pointer on one");
}

#[test]
fn t_csc_045_transfer_replaces_rows_and_uses_selected_candidate() {
    let mut f = fixture("");
    info(&mut f, 1, Some(record(0, false)));
    let candidates = |names: &[&str]| {
        Reply::ClanTransferCandidates(p::ClanTransferCandidates {
            names: names.iter().map(|name| (*name).into()).collect(),
        })
    };
    f.reply(candidates(&["Mica", "Elm"]));
    assert_eq!(f.text("clan_transfer", "text_info"), "Aster leads Paper Lanterns");
    assert_eq!(
        f.node("clan_transfer", "btn_0").button_visual,
        ButtonVisual::Pressed
    );
    assert!(f.node("clan_transfer", "btn_2").hidden);
    click(&mut f, "clan_transfer", "btn_1");
    click(&mut f, "clan_transfer", "btn_confirm");
    assert_eq!(
        f.requests(),
        [Request::ClanTransfer(p::ClanTransfer { name: "Elm".into() })]
    );
    assert!(!f.visible("clan_transfer"));
    f.reply(candidates(&[]));
    assert_eq!(f.text("clan_transfer", "text_info"), "No candidates");
    assert!(f.node("clan_transfer", "btn_confirm").disabled);
    assert!(f.node("clan_transfer", "btn_0").hidden);
    click(&mut f, "clan_transfer", "btn_confirm");
    assert!(f.requests().is_empty());
}

#[test]
fn t_csc_050_alliance_pages_show_role_specific_actions_and_counts() {
    let mut f = fixture("");
    info(&mut f, 1, Some(record(10, true)));
    f.front.open_clan_page();
    f.requests();
    click(&mut f, "clan_alt", "btn_union");
    assert_eq!(
        f.requests(),
        [Request::AllianceListRequest(p::AllianceListRequest {})]
    );
    assert_eq!(f.text("alliance_leader", "text_membercount"), "");
    f.reply(Reply::AllianceList(p::AllianceList {
        leader: 9,
        clans: vec![
            p::AllianceClan {
                clan: 9,
                name: "Paper Lanterns".into(),
                members: 12,
                symbol: 0,
                officers: vec![],
            },
            p::AllianceClan {
                clan: 11,
                name: "Glass Kites".into(),
                members: 8,
                symbol: 0,
                officers: vec![],
            },
        ],
        notice: String::new(),
    }));
    f.front.advance_clan();
    assert_eq!(f.text("alliance_leader", "text_membercount"), "Leading 2");
    assert_eq!(
        list(&f, "alliance_leader", "list_member").rows()[1].text,
        "Glass Kites"
    );
    assert_eq!(list(&f, "alliance_leader", "list_count").rows()[0].text, "12");
    select(&mut f, "alliance_leader", "list_member", 1);
    click(&mut f, "alliance_leader", "btn_remove");
    assert_eq!(
        f.requests(),
        [Request::AllianceRemove(p::AllianceRemove { clan: 11 })]
    );
    info(&mut f, 2, Some(record(10, false)));
    f.front.advance_clan();
    assert!(f.visible("alliance_member"));
    assert_eq!(f.text("alliance_member", "text_membercount"), "Allied with 2");
    assert!(f.node("alliance_member", "btn_knights_join").hidden);
    click(&mut f, "alliance_member", "btn_knights_leave");
    assert_eq!(box_text(&f), "Leave alliance?");
    f.answer(DECISION, BoxAnswer::Yes);
    assert_eq!(f.requests(), [Request::AllianceLeave(p::AllianceLeave {})]);
}

#[test]
fn t_csc_051_alliance_invitation_uses_chief_name_and_invite_id() {
    let mut f = fixture("");
    f.reply(Reply::AllianceInvited(p::AllianceInvited {
        invite: 65,
        clan: "Glass Kites".into(),
        chief: "Elm".into(),
    }));
    assert_eq!(box_text(&f), "Elm of Glass Kites asks you to join");
    f.answer("clans.alliance.invite", BoxAnswer::No);
    assert_eq!(
        f.requests(),
        [Request::AllianceAnswer(p::AllianceAnswer {
            invite: 65,
            accept: false
        })]
    );
}

// CSC-051 (Q-1806): a `ClanInfo` that changes the clan's alliance while an alliance page is shown asks
// for the list again (gate `alliance_list`); with no alliance page shown, or the same alliance, it does not.
#[test]
fn csc_051_alliance_change_requests_the_list_again_while_a_page_is_shown() {
    let list_request = [Request::AllianceListRequest(p::AllianceListRequest {})];
    let mut f = fixture("");
    info(&mut f, 1, Some(record(10, true)));
    f.front.open_clan_page();
    f.requests();
    f.at(10.0);
    info(&mut f, 1, Some(record(12, true)));
    f.front.advance_clan();
    assert!(f.requests().is_empty(), "the clan page is shown");
    click(&mut f, "clan_alt", "btn_union");
    assert_eq!(f.requests(), list_request);
    f.at(20.0);
    info(&mut f, 1, Some(record(12, true)));
    assert!(f.requests().is_empty(), "the same alliance");
    info(&mut f, 1, Some(record(14, true)));
    assert_eq!(f.requests(), list_request, "a new alliance");
    f.at(21.0);
    info(&mut f, 1, Some(record(16, true)));
    assert!(f.requests().is_empty(), "within the gate");
    f.at(30.0);
    info(&mut f, 1, Some(record(0, false)));
    assert_eq!(f.requests(), list_request, "the alliance ended");
}

fn tag(clan: u32, duty: u8, tier: u8, alliance: u32, symbol: u16, mark: u16) -> p::SocialTag {
    p::SocialTag {
        clan: (clan != 0).then(|| p::SocialClan {
            id: clan,
            name: format!("Kite {clan}"),
            duty,
            tier,
            grade: 2,
            alliance,
            symbol,
            cloak: 0,
            cloak_colour: 0,
            place: 0,
        }),
        mark,
        room: None,
    }
}

fn spawn_with(f: &mut Fixture, id: u32, nation: u8, state: u32, form: Option<u32>, social: p::SocialTag) {
    f.reply(Reply::EntitySpawn(p::EntitySpawn {
        id,
        kind: p::EntityKind::Player,
        template: 0,
        name: format!("Rider {id}"),
        position: [0.0; 3],
        heading: 0.0,
        nation,
        level: 10,
        hp_pct: 100,
        state,
        appearance: vec![],
        equipment: vec![],
        zone_object: None,
        form,
        player: Some(p::PlayerLooks { race: 1, class: 1 }),
        wear: None,
        social: Some(social),
        standing: None,
        companion: None,
        reach_radius: None,
        arrival: None,
        npc_type: None,
    }));
}

fn session(message: Reply) -> crate::session::messages::ServerMessage {
    match crate::net::test_wire::received(message) {
        Some(crate::front::session::SessionEvent::WorldMessage(message)) => message,
        other => panic!("not a world message: {other:?}"),
    }
}

fn marks_of(f: &Fixture, id: u32) -> Vec<&'static str> {
    let store = f.front.world_entities().unwrap();
    let (own, entity) = (store.own_entity().unwrap(), store.get(id).unwrap());
    [
        "own_clan",
        "allied_clan",
        "clan_duty:0",
        "clan_duty:1",
        "clan_duty:3",
    ]
    .into_iter()
    .filter(|name| crate::hud::plates::mark(entity, own, name))
    .collect()
}

#[test]
fn t_csc_010_marks_follow_own_record_tags_relations_and_lists() {
    let mut f = fixture("");
    f.reply(Reply::EntitySocial(p::EntitySocial {
        id: 1,
        social: tag(9, 1, 2, 40, 0, 0),
    }));
    f.spawn(2, "Mica", 1, [0.0; 3], Some(tag(9, 3, 2, 40, 0, 0)));
    f.spawn(3, "Elm", 1, [0.0; 3], Some(tag(11, 1, 2, 40, 0, 0)));
    f.spawn(4, "Briar", 1, [0.0; 3], Some(tag(12, 4, 2, 0, 0, 0)));
    f.spawn(5, "Ash", 1, [0.0; 3], Some(tag(0, 0, 0, 0, 0, 0)));
    // For the local player own_clan means "in a clan" and allied_clan "in an alliance".
    assert_eq!(marks_of(&f, 1), ["own_clan", "allied_clan", "clan_duty:1"]);
    assert_eq!(marks_of(&f, 2), ["own_clan", "clan_duty:3"]);
    assert_eq!(marks_of(&f, 3), ["allied_clan", "clan_duty:1"]);
    assert!(marks_of(&f, 4).is_empty());
    assert!(marks_of(&f, 5).is_empty());
    // A tag change recomputes the marks.
    f.reply(Reply::EntitySocial(p::EntitySocial {
        id: 2,
        social: tag(11, 3, 2, 40, 0, 0),
    }));
    assert_eq!(marks_of(&f, 2), ["allied_clan", "clan_duty:3"]);

    let store = f.front.world_entities().unwrap();
    let test = |lists: &clan::Marks, id, name| lists.test(store.get(id).unwrap(), name);
    let mut lists = clan::Marks::default();
    lists.observe(&session(Reply::ClanRelations(p::ClanRelations {
        relations: vec![
            p::ClanRelation {
                clan: 11,
                kind: p::ClanRelationKind::War,
            },
            p::ClanRelation {
                clan: 12,
                kind: p::ClanRelationKind::Battle,
            },
        ],
    })));
    assert!(test(&lists, 3, "clan_war") && !test(&lists, 3, "clan_battle_opponent"));
    assert!(test(&lists, 4, "clan_battle_opponent") && !test(&lists, 4, "clan_war"));
    assert!(!test(&lists, 5, "clan_war") && !test(&lists, 5, "clan_battle_opponent"));
    lists.observe(&session(Reply::ClanRelations(p::ClanRelations {
        relations: vec![],
    })));
    assert!(!test(&lists, 3, "clan_war"));
    lists.observe(&session(Reply::FriendList(p::FriendList {
        friends: vec![p::FriendEntry {
            name: "MICA".into(),
            online: true,
            party: false,
        }],
    })));
    lists.observe(&session(Reply::BlockList(p::BlockList {
        names: vec!["elm".into()],
    })));
    assert!(test(&lists, 2, "friend") && !test(&lists, 2, "blocked"));
    assert!(test(&lists, 3, "blocked") && !test(&lists, 3, "friend"));
    lists.observe(&session(Reply::FriendStatus(p::FriendStatus {
        name: "mica".into(),
        old_name: None,
        online: false,
        party: false,
        removed: true,
    })));
    assert!(!test(&lists, 2, "friend"));
}

fn plate_lines(f: &mut Fixture, id: u32) -> Vec<(String, u32)> {
    use cs_world::movement::Vec3;
    let camera = cs_render::shading::Camera::perspective(
        Vec3::new(0.0, 3.0, 8.0),
        Vec3::ZERO,
        Vec3::Y,
        1.0,
        4.0 / 3.0,
        0.1,
        100.0,
    )
    .unwrap();
    let view = cs_render::hud::world_text::View::new(camera, cs_platform::window::PixelSize::new(640, 480));
    f.front
        .world_labels(view, |_| None)
        .into_iter()
        .find(|label| label.entity == id)
        .map(|label| {
            label
                .lines
                .into_iter()
                .map(|line| (line.text, line.colour))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn t_csc_011_clan_line_needs_a_symbol_version_and_the_minimum_tier() {
    for needs_symbol in [true, false] {
        let mut f = fixture(&format!("clans.line_needs_symbol={needs_symbol}"));
        f.reply(Reply::EntitySocial(p::EntitySocial {
            id: 1,
            social: tag(9, 1, 2, 0, 0, 0),
        }));
        f.spawn(2, "Mica", 1, [1.0, 0.0, 0.0], Some(tag(9, 3, 2, 0, 1, 0)));
        f.spawn(3, "Elm", 1, [-1.0, 0.0, 0.0], Some(tag(11, 3, 2, 0, 0, 0)));
        // hud.plate.clan_min_grade defaults to 2: tier 1 never shows the line.
        f.spawn(4, "Briar", 1, [0.0, 0.0, 1.0], Some(tag(12, 3, 1, 0, 1, 0)));
        let line =
            |f: &mut Fixture, id, name: &str| plate_lines(f, id).into_iter().find(|(text, _)| text == name);
        assert_eq!(
            line(&mut f, 2, "Kite 9").map(|(_, colour)| colour),
            Some(0xff00ff00)
        );
        assert_eq!(line(&mut f, 3, "Kite 11").is_some(), !needs_symbol);
        assert_eq!(line(&mut f, 4, "Kite 12"), None);
    }
}

#[test]
fn t_csc_012_plate_symbols_take_size_placeholder_duty_rank_and_title_places() {
    let mut f = fixture(
        r#"
clans.symbol.size=[8,8]
clans.symbol.draw_size=[12,10]
clans.symbol.placeholder="ui/symbol_wait.ktx2"
clans.duty_symbols=[{duty=1,nation=1,texture="ui/duty_one.ktx2"}]
rankings.mark_textures=[{mark=5,texture="ui/mark_five.ktx2"},{mark=6,texture="ui/mark_six.ktx2"}]
rankings.mark_wide=[6]
clans.title_symbols=[{title=4,texture="ui/title_four.ktx2"}]
"#,
    );
    // Tier 3 has the feature `symbol`, tier 2 does not.
    f.spawn(2, "Mica", 1, [0.0; 3], Some(tag(9, 3, 3, 0, 2, 0)));
    f.spawn(3, "Elm", 1, [0.0; 3], Some(tag(9, 3, 3, 0, 2, 6)));
    f.spawn(4, "Briar", 1, [0.0; 3], Some(tag(9, 3, 3, 0, 2, 5)));
    f.spawn(5, "Ash", 1, [0.0; 3], Some(tag(11, 3, 2, 0, 2, 5)));
    f.spawn(6, "Reed", 1, [0.0; 3], Some(tag(9, 1, 3, 0, 2, 5)));
    f.spawn(7, "Fern", 1, [0.0; 3], Some(tag(12, 3, 3, 0, 0, 0)));
    f.reply(Reply::EntityStanding(p::EntityStanding {
        id: 7,
        standing: p::Standing { title: 4, flags: 0 },
    }));
    let symbols = |f: &Fixture, id| {
        let entity = f.front.world_entities().unwrap().get(id).unwrap();
        clan::plate_symbols(
            &f.front.content.profile,
            &f.front.content.tables,
            entity,
            1,
            10.0,
            false,
            |clan, version| f.front.plate_symbol(clan, version),
        )
        .into_iter()
        .map(|symbol| (symbol.asset, symbol.offset, symbol.size, symbol.line))
        .collect::<Vec<_>>()
    };
    let at = |asset: &str, offset| (asset.to_owned(), offset, Some([12.0, 10.0]), 1);
    // Not yet cached: the placeholder in the symbol's place.
    assert_eq!(symbols(&f, 2), [at("ui/symbol_wait.ktx2", 10.0)]);
    // A rank mark beside a qualifying symbol sits 26 px left of the name, 27 for wide marks.
    assert_eq!(
        symbols(&f, 3),
        [at("ui/symbol_wait.ktx2", 10.0), at("ui/mark_six.ktx2", 27.0)]
    );
    assert_eq!(
        symbols(&f, 4),
        [at("ui/symbol_wait.ktx2", 10.0), at("ui/mark_five.ktx2", 26.0)]
    );
    // Without the tier feature the mark takes the symbol's place.
    assert_eq!(symbols(&f, 5), [at("ui/mark_five.ktx2", 10.0)]);
    // A listed duty draws its texture instead, and the rank mark is not drawn.
    assert_eq!(symbols(&f, 6), [at("ui/duty_one.ktx2", 10.0)]);
    // Version 0 and no rank mark: the title texture where the mark would go.
    assert_eq!(symbols(&f, 7), [at("ui/title_four.ktx2", 10.0)]);
    f.reply(Reply::ClanSymbol(p::ClanSymbol {
        clan: 9,
        version: 2,
        width: 8,
        height: 8,
        pixels: vec![255; 256],
    }));
    assert_eq!(symbols(&f, 2), [at(&crate::m11::symbols::texture_id(9), 10.0)]);
}

/// HUD-078, CSC-012 (Q-1985): every symbol beside the name, in the clan symbol's place (`hud.plate.symbol_offset`,
/// 10 px) or the rank mark's (26 px, 27 for a wide mark), is placed from the name's left edge where it stands with no
/// symbol: that point minus the offset is the symbol's left edge, its top the name line's top. The name then moves
/// 8 px right per symbol drawn, and the symbols do not follow it.
#[test]
fn t_hud_078_plate_symbols_are_placed_from_the_unmoved_name() {
    let mut f = fixture(
        r#"
clans.symbol.size=[8,8]
clans.symbol.draw_size=[16,16]
clans.symbol.placeholder="ui/symbol_wait.ktx2"
rankings.mark_textures=[{mark=5,texture="ui/mark_five.ktx2"},{mark=6,texture="ui/mark_six.ktx2"}]
rankings.mark_wide=[6]
clans.title_symbols=[{title=4,texture="ui/title_four.ktx2"}]
"#,
    );
    // Tier 3 has the feature `symbol`, tier 2 does not; symbol version 0 has no clan symbol.
    f.spawn(2, "Mica", 1, [0.0; 3], Some(tag(9, 3, 3, 0, 2, 0)));
    f.spawn(3, "Elm", 1, [0.0; 3], Some(tag(9, 3, 3, 0, 2, 5)));
    f.spawn(4, "Briar", 1, [0.0; 3], Some(tag(9, 3, 3, 0, 2, 6)));
    f.spawn(5, "Ash", 1, [0.0; 3], Some(tag(11, 3, 2, 0, 2, 5)));
    f.spawn(6, "Fern", 1, [0.0; 3], Some(tag(12, 3, 3, 0, 0, 0)));
    f.reply(Reply::EntityStanding(p::EntityStanding {
        id: 6,
        standing: p::Standing { title: 4, flags: 0 },
    }));
    // The unmoved name row's top-left at (100, 50), a 12 px line.
    let place = |f: &Fixture, id| {
        let entity = f.front.world_entities().unwrap().get(id).unwrap();
        let symbols = clan::plate_symbols(
            &f.front.content.profile,
            &f.front.content.tables,
            entity,
            0,
            10.0,
            false,
            |clan, version| f.front.plate_symbol(clan, version),
        );
        let (name, rects) =
            cs_render::hud::world_text::place_name_symbols([100.0, 50.0], 12.0, &symbols, 1.0);
        let rects: Vec<_> = rects
            .into_iter()
            .map(|(symbol, rect)| (symbol.offset, rect))
            .collect();
        (rects, name)
    };
    let at = |offset: f32| (offset, [100.0 - offset, 50.0, 116.0 - offset, 66.0]);
    // One symbol in the clan symbol's place: its left edge 10 px left of the unmoved name, 18 px left of the name as
    // drawn, 8 px right.
    assert_eq!(place(&f, 2), (vec![at(10.0)], [108.0, 50.0]));
    // A clan symbol and a rank mark, 26 px or 27 for a wide mark, both from the unmoved name; the name moves 16 px.
    assert_eq!(place(&f, 3), (vec![at(10.0), at(26.0)], [116.0, 50.0]));
    assert_eq!(place(&f, 4), (vec![at(10.0), at(27.0)], [116.0, 50.0]));
    // Without a clan symbol the rank mark, or the title symbol where a rank mark would go, takes its place.
    assert_eq!(place(&f, 5), (vec![at(10.0)], [108.0, 50.0]));
    assert_eq!(place(&f, 6), (vec![at(10.0)], [108.0, 50.0]));
}

fn title_symbols(f: &Fixture, id: u32) -> Vec<String> {
    let entity = f.front.world_entities().unwrap().get(id).unwrap();
    clan::plate_symbols(
        &f.front.content.profile,
        &f.front.content.tables,
        entity,
        1,
        10.0,
        false,
        |clan, version| f.front.plate_symbol(clan, version),
    )
    .into_iter()
    .map(|symbol| symbol.asset)
    .collect()
}

fn set_state(f: &mut Fixture, id: u32, state: u32) {
    f.reply(Reply::EntityState(p::EntityState {
        id,
        hp_pct: 100,
        state,
    }));
}

// CSC-012 (Q-1667): a `state_bit` row draws for a character whose entity state has that MSG-010 bit, and the
// plate follows `EntityState` changes of the bit.
#[test]
fn t_csc_012_state_bit_title_symbol_follows_the_entity_state() {
    let mut f = fixture(r#"clans.title_symbols=[{state_bit=16,texture="ui/bit_sixteen.ktx2"}]"#);
    let none = tag(0, 0, 0, 0, 0, 0);
    spawn_with(&mut f, 2, 1, 1 << 16, None, none.clone());
    spawn_with(&mut f, 3, 1, 0, None, none.clone());
    // Another bit does not match the row.
    spawn_with(&mut f, 4, 1, 1 << 17, None, none);
    assert_eq!(title_symbols(&f, 2), ["ui/bit_sixteen.ktx2"]);
    assert!(title_symbols(&f, 3).is_empty());
    assert!(title_symbols(&f, 4).is_empty());
    set_state(&mut f, 3, 1 << 16 | 1 << 17);
    assert_eq!(title_symbols(&f, 3), ["ui/bit_sixteen.ktx2"]);
    set_state(&mut f, 3, 1 << 17);
    assert!(title_symbols(&f, 3).is_empty());
    set_state(&mut f, 2, 0);
    assert!(title_symbols(&f, 2).is_empty());
}

// CSC-012 (Q-1667): of the title and state-bit rows that match, the first in list order draws; a rank mark still
// takes the place first.
#[test]
fn t_csc_012_first_matching_title_symbol_row_draws() {
    let mut f = fixture(
        r#"
rankings.mark_textures=[{mark=5,texture="ui/mark_five.ktx2"}]
clans.title_symbols=[{state_bit=17,texture="ui/bit_seventeen.ktx2"},{title=4,texture="ui/title_four.ktx2"},{state_bit=16,texture="ui/bit_sixteen.ktx2"}]
"#,
    );
    let standing = |f: &mut Fixture, id| {
        f.reply(Reply::EntityStanding(p::EntityStanding {
            id,
            standing: p::Standing { title: 4, flags: 0 },
        }));
    };
    let none = tag(0, 0, 0, 0, 0, 0);
    // Title 4 and bit 16: the title row comes first.
    spawn_with(&mut f, 2, 1, 1 << 16, None, none.clone());
    standing(&mut f, 2);
    // Bits 16 and 17: the bit 17 row comes first.
    spawn_with(&mut f, 3, 1, 1 << 16 | 1 << 17, None, none.clone());
    // Title 4 and bit 17: the bit 17 row comes first.
    spawn_with(&mut f, 4, 1, 1 << 17, None, none.clone());
    standing(&mut f, 4);
    // Bit 16 only, without a standing.
    spawn_with(&mut f, 5, 1, 1 << 16, None, none);
    // A rank mark is drawn instead.
    spawn_with(&mut f, 6, 1, 1 << 17, None, tag(0, 0, 0, 0, 0, 5));
    assert_eq!(title_symbols(&f, 2), ["ui/title_four.ktx2"]);
    assert_eq!(title_symbols(&f, 3), ["ui/bit_seventeen.ktx2"]);
    assert_eq!(title_symbols(&f, 4), ["ui/bit_seventeen.ktx2"]);
    assert_eq!(title_symbols(&f, 5), ["ui/bit_sixteen.ktx2"]);
    assert_eq!(title_symbols(&f, 6), ["ui/mark_five.ktx2"]);
}

#[test]
fn t_csc_014_cloak_emblem_form_title_hidden_zone_and_grade_line() {
    use crate::{m11::clan::cloak, session::messages::state_bits};
    let mut f = fixture("clans.title_cloak={title=7,cloak=5}\nclans.cloak_hidden_zones=[7]");
    let worn = |clan, tier, grade, symbol, design, colour| p::SocialTag {
        clan: Some(p::SocialClan {
            id: clan,
            name: "Kite".into(),
            duty: 3,
            tier,
            grade,
            alliance: 0,
            symbol,
            cloak: design,
            cloak_colour: colour,
            place: 0,
        }),
        mark: 0,
        room: None,
    };
    // Tier 3 has `symbol` and cloak_emblem_max_grade 3.
    spawn_with(&mut f, 2, 1, 0, None, worn(9, 3, 3, 2, 4, 0x0012_3456));
    spawn_with(&mut f, 3, 1, 0, None, worn(9, 3, 4, 2, 4, 0));
    spawn_with(&mut f, 4, 1, 0, None, worn(11, 2, 1, 2, 4, 0));
    spawn_with(&mut f, 5, 1, 0, Some(1), worn(9, 3, 3, 2, 4, 0));
    spawn_with(&mut f, 6, 2, 0, None, worn(12, 3, 1, 0, 6, 0));
    spawn_with(&mut f, 7, 2, state_bits::GM, None, worn(12, 3, 1, 0, 6, 0));
    spawn_with(
        &mut f,
        8,
        1,
        0,
        None,
        p::SocialTag {
            clan: None,
            mark: 0,
            room: None,
        },
    );
    f.reply(Reply::EntityStanding(p::EntityStanding {
        id: 8,
        standing: p::Standing { title: 7, flags: 0 },
    }));
    let dress = |f: &Fixture, id, zone| {
        let store = f.front.world_entities().unwrap();
        cloak::outfit(
            &f.front.content,
            store.get(id).unwrap(),
            store.own_entity().unwrap(),
            zone,
        )
        .map(|dress| (dress.model, dress.material.colour, dress.material.emblem))
    };
    let emblem = Some(crate::m11::symbols::texture_id(9));
    assert_eq!(dress(&f, 2, 7), Some((410, 0x0012_3456, emblem.clone())));
    // Grade above the tier's emblem limit, or a tier without `symbol`: the cloak without an emblem.
    assert_eq!(dress(&f, 3, 7), Some((410, 0, None)));
    assert_eq!(dress(&f, 4, 7), Some((410, 0, None)));
    // A player in a form wears no clan cloak.
    assert_eq!(dress(&f, 5, 7), None);
    // Other nations wear none in a hidden zone, unless a GM bit is set; elsewhere they do.
    assert_eq!(dress(&f, 6, 7), None);
    assert_eq!(dress(&f, 6, 8), Some((630, 0, None)));
    assert_eq!(dress(&f, 7, 7), Some((630, 0, None)));
    // The title cloak with colour 0, with or without a clan.
    assert_eq!(dress(&f, 8, 7), Some((520, 0, None)));
    f.reply(Reply::EntityStanding(p::EntityStanding {
        id: 2,
        standing: p::Standing { title: 7, flags: 0 },
    }));
    assert_eq!(dress(&f, 2, 7), Some((520, 0, emblem)));
    // Grade line: the tier's grade_text with its display_grade, else the design's grade; empty without a tier.
    let text = crate::hud::Text {
        profile: &f.front.content.profile,
        catalog: &f.front.content.strings,
        language: "en",
    };
    let line = |design| cloak::grade_line(text, &f.front.content.tables, design).unwrap_or_default();
    assert_eq!(line(4), "Grade 5");
    assert_eq!(line(6), "Grade 6");
    assert_eq!(line(5), "");
}

#[test]
fn t_csc_180_required_strings_show_their_id_and_optional_ones_print_nothing() {
    // No clan strings at all: required IDs fall back to the bracketed ID (STR-004), optional ones print nothing.
    let mut f = Fixture::new("clans.create_tier = 2", LAYOUTS, insert_tables);
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    f.front.advance_clan();
    assert_eq!(f.text("clan", "Text_clan_MemberCount"), "[clans.no_clan]");
    roster(&mut f);
    f.front.advance_clan();
    assert_eq!(f.text("clan", "Text_clan_MemberCount"), "[clans.member_count]");
    let lines = f.front.hud().unwrap().lines().len();
    f.reply(Reply::ClanEvent(p::ClanEvent {
        kind: p::ClanEventKind::Joined,
        name: Some("Mica".into()),
        other: None,
        value: None,
    }));
    assert_eq!(f.front.hud().unwrap().lines().len(), lines);
    f.requests();
    f.reply(Reply::ClanInvited(p::ClanInvited {
        invite: 3,
        clan: "Glass Kites".into(),
        inviter: "Mica".into(),
    }));
    assert_eq!(box_text(&f), "[clans.invite.question]");
    f.answer(INVITE, BoxAnswer::Yes);
    assert_eq!(
        f.requests(),
        [Request::ClanInviteAnswer(p::ClanInviteAnswer {
            invite: 3,
            accept: true
        })]
    );
    info(&mut f, 0, None);
    f.front.clan_command("clan_create", "");
    assert_eq!(f.text("clan_name", "Text_Message"), "[clans.create.prompt]");
    f.set_entry("clan_name", "Edit_Clan", "Lantern");
    click(&mut f, "clan_name", "btn_yes");
    assert_eq!(box_text(&f), "[clans.create.confirm]");
    f.answer(DECISION, BoxAnswer::Yes);
    assert_eq!(
        f.requests(),
        [Request::ClanCreate(p::ClanCreate {
            name: "Lantern".into()
        })]
    );
}

/// CSC-180 with the profile's string bindings (specs/53 binds `clans.no_clan` to the release's own string): a text
/// key the profile binds formats that string instead of showing the key's bracketed ID.
#[test]
fn t_csc_180_a_text_key_the_profile_binds_formats_the_bound_string() {
    let mut f = Fixture::new(
        "clans.create_tier = 2\nclans.no_clan = 'test.waiting'",
        LAYOUTS,
        |source| {
            insert_tables(source);
            source.insert(
                "strings/en/test.toml",
                "\"test.waiting\" = \"Roster on its way\"\n",
            );
        },
    );
    info(&mut f, 1, Some(record(0, false)));
    f.front.open_clan_page();
    f.front.advance_clan();
    assert_eq!(f.text("clan", "Text_clan_MemberCount"), "Roster on its way");
}

#[path = "clan_window_tests.rs"]
mod window;
