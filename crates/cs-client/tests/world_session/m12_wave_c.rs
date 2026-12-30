//! T-WKC-01 and T-WKC-08 exercise ruler and castle controls against the world stub.

use std::fmt::Write;

use cs_client::front::{FrontRuntime, ScreenAction};
use cs_client::session::stub::WorldRecording;
use cs_engine::frame::FrameLoop;
use cs_formats::texture::{
    self, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
    PhysicalKey, TextEvent,
};
use cs_profile::{MemorySource, ProfileSource};
use cs_ui::{
    BoxAnswer,
    controls::ControlState,
    draw::{UiDrawList, UiQuad},
};

use super::super::movement_session_from;
use super::{
    C, OWN, S, World, WorldRequest, WorldScript,
    wave_a::{fixture, node, table, window},
};
use cs_client::session::war::*;

const NPC: u32 = 44;

fn layout(controls: &str) -> String {
    let mut layout = String::new();
    for (index, name) in controls.split_whitespace().enumerate() {
        let x = (index % 4) * 59;
        let y = (index / 4) * 22;
        let rect = [x, y, x + 57, y + 20];
        let kind = if name.starts_with("btn") && !name.starts_with("btnstr") {
            "kind='button'"
        } else if name.starts_with("edit_") {
            "kind='entry'\nfont={role='ui',size=12}"
        } else if name.starts_with("list_") {
            "kind='list'\nfont={role='ui',size=12}"
        } else if name.starts_with("area_") {
            "kind='area'\narea_kind='group'"
        } else if name.starts_with("img_") {
            "kind='image'"
        } else if name.starts_with("scroll") {
            "kind='scrollbar'"
        } else {
            "kind='text'\nfont={role='ui',size=12}"
        };
        writeln!(
            &mut layout,
            "[[root.children]]\nid='{name}'\nrect={rect:?}\n{kind}"
        )
        .unwrap();
        if name == "img_palette" {
            layout.push_str("texture='texture/picker.ktx2'\nuv=[0,0,2,1]\n");
        }
        if name.starts_with("scroll") {
            layout.push_str(
                "[[root.children.children]]\nid='slider'\nkind='slider'\nrole=0\nrect=[0,0,50,20]\n",
            );
            layout.push_str(
                "[[root.children.children.children]]\nid='thumb'\nkind='image'\nrole=1\nrect=[0,0,10,20]\n",
            );
            layout.push_str("[[root.children.children]]\nid='left'\nkind='button'\nrole=0\nrect=[0,0,1,1]\n");
            layout.push_str(
                "[[root.children.children]]\nid='right'\nkind='button'\nrole=1\nrect=[56,0,57,1]\n",
            );
        }
    }
    layout
}

fn source(extra: &str, omit: Option<(&str, &str)>, grid: bool) -> MemorySource {
    let election = format!(
        "textmain_full textmain_half textmain_half_up textmain_half_down textsub_full textsub_ext textsub_half01 textsub_half02 {}",
        (0..5)
            .map(|n| format!("btn{n:02} btnstr{n:02}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let nominees = format!(
        "btn_agree btn_close {}",
        (0..10)
            .map(|n| format!("strid{n:02} strclan{n:02} btn{n:02}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let mut layouts = vec![
        ("ruler_box", "text_msg btn_ok"),
        (
            "ruler_choice",
            "text_msg btn_ok text_ok btn_against text_against btn_cancel",
        ),
        ("election", &election),
        ("election_nominate", "text_main edit_id btn_ok btn_cancel"),
        ("election_list", &nominees),
        ("election_board", "list_board str_board btn_ok btn_close"),
        ("election_plan", "edit_board btn_ok btn_close"),
        (
            "treasury",
            "str_notice str_notice2 btn_checktax btn_taxchange btn_taxcollection btn_tribute btn_introduce btn_close str_checktax str_taxchange str_taxcollection str_tribute str_in str_close",
        ),
        ("tax_rate", "text_money btn_up btn_down btn_ok btn_cancel"),
        ("introduction", "edit_nation btn_ok btn_modify btn_cancel"),
        ("castle_guard", "btn_request btn_schedule btn_sudden btn_close"),
        (
            "siege_applicants",
            "list_nation list_number list_knights scrollbar text_applicationcount text_challengercount text_money text_date btn_application btn_application_cancel btn_castlekeep btn_close",
        ),
        (
            "siege_defenders",
            "list_nation list_number list_knights scrollbar btn_refresh btn_application btn_close",
        ),
        (
            "siege_schedule",
            "list_warfare list_day list_time scrollbar btn_ok btn_refresh btn_close",
        ),
        (
            "castle_admin",
            "btn_taxchange btn_taxcollection btn_administration btn_close",
        ),
        ("castle_tariff", "btn_town btn_fee btn_close"),
        ("castle_collect", "text_tax btn_levy btn_cancel"),
        ("castle_rate_message", "text_warfareTax btn_ok btn_alteration"),
        (
            "castle_rate",
            "text_message text_money btn_up btn_down btn_ok btn_cancel",
        ),
        ("confirm_box", "text_msg btn_ok btn_cancel"),
        ("cloak_list", "btn_mantle btn_application btn_close"),
        ("cloak_palette", "img_palette"),
        ("catapult", "scroll_bar"),
    ];
    layouts.push(("cloak_shop", if grid {
        "btn_base_prev btn_base_next text_base_page img_current img_current_back area_current area_char btn_turn_left btn_turn_right text_price text_grade btn_buy btn_close area_base0 img_base0 area_pattern0 img_pattern0 img_pattern_back0 btn_colour0 btn_colour1 area_base1 img_base1 area_base2 img_base2 area_pattern1 img_pattern1 img_pattern_back1 area_pattern2 img_pattern2 img_pattern_back2"
    } else {
        "btn_prev btn_next text_page text_grade btn_buy btn_close btn_cloak0 img_cloak0 text_name0 text_price0 btn_colour0 btn_colour1"
    }));
    let layouts: Vec<_> = layouts
        .into_iter()
        .map(|(name, paths)| {
            let controls = paths
                .split_whitespace()
                .filter(|path| omit != Some((name, *path)))
                .collect::<Vec<_>>()
                .join(" ");
            (
                name,
                if name == "cloak_palette" {
                    [0, 0, 61, 22]
                } else {
                    [200, 100, 438, 296]
                },
                layout(&controls),
            )
        })
        .collect();
    let layouts: Vec<_> = layouts
        .iter()
        .map(|(name, rect, nodes)| (*name, *rect, nodes.as_str()))
        .collect();
    let profile = format!(
        r#"
[wkc]
wait_timeout=0.5
no_reply='war_test.timeout'
[wkc.number]
group='.'
[wkc.election]
nominate_text='war_test.nomination'
no_schedule='war_test.missing'
enter_name='war_test.enter'
bad_name='war_test.bad_name'
no_clan='war_test.no_clan'
start_page=0
lost_page=2
schedule_page=1
name_max=8
war=2
[[wkc.election.pages]]
page=0
texts={{textmain_full='war_test.menu'}}
buttons=[
    {{control='btn00',label='war_test.go',action='request:schedule',for_nomination=true}},
    {{control='btn01',label='war_test.go',action='request:nominees'}},
    {{control='btn02',label='war_test.go',action='request:plans'}},
    {{control='btn03',label='war_test.go',action='window:election_plan'}},
    {{control='btn04',label='war_test.go',action='request:status'}},
]
[[wkc.election.pages]]
page=1
texts={{textsub_full='war_test.schedule'}}
buttons=[{{control='btn00',label='war_test.go',action='back'}}]
[[wkc.election.pages]]
page=2
texts={{textsub_full='war_test.lost'}}
buttons=[{{control='btn00',label='war_test.go',action='page:0'}}]
[wkc.ruler_choice]
ok='war_test.ok'
in_favour='war_test.for'
against_label='war_test.against'
nominate={{text='war_test.nominate',ok='request:nominate'}}
vote={{text='war_test.vote',ok='request:vote'}}
collect={{text='war_test.collect',ok='request:collect'}}
senate={{text='war_test.other_senate',ok='request:senate_vote'}}
{senate_vote}
[wkc.treasury]
amount='war_test.amount'
ruler={{1='war_test.ruler'}}
citizen={{1='war_test.citizen'}}
[wkc.introduction]
default='war_test.default'
saved='war_test.saved'
failed='war_test.failed'
too_long='war_test.long'
[wkc.siege]
fee_button='request:set_fee'
{fee_prompt}
fee_changed='war_test.fee_changed'
info_colour=0xff123456
dates='war_test.dates'
dates_none='war_test.missing'
cancel_confirm='war_test.fee'
collect_text='war_test.collect'
no_tax='war_test.no_tax'
day={{1='war_test.sunday',2='war_test.monday'}}
kind={{siege='war_test.siege'}}
towns=[{{control='btn_town',town=0,message='war_test.rate',prompt='war_test.prompt',changed='war_test.changed'}}]
[wkc.cloak]
mode='{}'
none='war_test.no_cloak'
current='war_test.current'
confirm='war_test.buy'
confirm_tinted='war_test.dye'
confirm_repaint='war_test.repaint'
tint_refused='war_test.tint_refused'
price={{money='war_test.money',points='war_test.points'}}
grade='war_test.grade_line'
[wkc.catapult]
forms=[5]
[wkc.codes.ElectionReply.nominate]
ok={{show='none'}}
[wkc.codes.ElectionReply.vote]
ok={{show='none'}}
[wkc.codes.ImpeachReply.status]
ok={{text='war_test.status',show='ruler_box'}}
[wkc.codes.TreasuryReply.collect]
money_limit={{text='war_test.money_limit',show='ruler_box'}}
[wkc.codes.SiegeReply.set_fee]
invalid={{text='war_test.fee_invalid',show='info'}}
[wkc.codes.CloakResult]
not_leader={{text='war_test.leader',show='info'}}
ok={{text='war_test.bought',show='info'}}
{extra}
"#,
        if grid { "grid" } else { "rows" },
        senate_vote = if omit == Some(("wkc.ruler_choice", "senate_vote")) {
            ""
        } else {
            "senate_vote={text='war_test.senate',against='request:senate_vote'}"
        },
        fee_prompt = if omit == Some(("wkc.siege", "fee_prompt")) {
            ""
        } else {
            "fee_prompt='war_test.fee_prompt'"
        },
    );
    fixture(
        &profile,
        &layouts,
        r#"
"war_test.timeout"="Waiting timed out"
"war_test.nomination"="At {hour:int}, after {hour_before:int}"
"war_test.missing"="No schedule"
"war_test.enter"="Enter a name"
"war_test.bad_name"="Name too long"
"war_test.menu"="Ruler {ruler}"
"war_test.schedule"="{month}/{day} {hour}:{minute} to {end_hour}:{end_minute}"
"war_test.lost"="Lost page"
"war_test.go"="Continue"
"war_test.ok"="Approve"
"war_test.for"="For"
"war_test.against"="Against"
"war_test.nominate"="Nominate {name}"
"war_test.vote"="Vote for {name}"
"war_test.no_clan"="Independent"
"war_test.collect"="Collect {amount}"
"war_test.senate"="Vote on impeachment"
"war_test.other_senate"="NPC impeachment vote"
"war_test.status"="Impeachment status {code}"
"war_test.amount"="Balance {amount} ({amount:int})"
"war_test.money_limit"="Refused {amount}/{amount:int}: {code}"
"war_test.ruler"="Ruler"
"war_test.citizen"="Citizen"
"war_test.default"="Greeting"
"war_test.saved"="Saved"
"war_test.failed"="Save failed"
"war_test.long"="Too long"
"war_test.dates"="{from_day} {from_time} to {until_day} {until_time}"
"war_test.sunday"="Sunday"
"war_test.monday"="Monday"
"war_test.siege"="Siege"
"war_test.fee"="Withdraw for {fee} ({fee:int})"
"war_test.fee_prompt"="Set the entry fee"
"war_test.fee_changed"="Entry fee changed to {fee}"
"war_test.fee_invalid"="Invalid entry fee"
"war_test.no_tax"="No tax"
"war_test.rate"="Rate {rate}%"
"war_test.prompt"="Set rate"
"war_test.changed"="Changed to {rate}%"
"war_test.no_cloak"="No cloak selected"
"war_test.current"="Current cloak"
"war_test.money"="{money} coins"
"war_test.points"="{points:int} points"
"war_test.buy"="Buy {name} for {price}"
"war_test.dye"="Buy {name} for {price} and {points:int} points"
"war_test.repaint"="Repaint for {points} points"
"war_test.tint_refused"="Tint refused"
"war_test.leader"="Chief only"
"war_test.bought"="Cloak purchased"
"war_test.design"="Scout"
"war_test.grade"="Grade {grade}"
"war_test.grade_line"="[{grade}]"
"war_test.order"="order"
"war_test.prize"="prize"
"war_test.clear"="clear"
"war_test.weather"="Clearing first"
"war_test.exp"="exp-event"
"war_test.rates"="Choose an experience rate"
"#,
    )
}

fn open(message: S, script: WorldScript) -> WorldScript {
    script.on_send(World::Emote { action: 77 }, [(0, message)])
}

fn push(front: &mut FrontRuntime, clock: &mut FrameLoop, action: u16) {
    front.send_world(World::Emote { action }).unwrap();
    clock.run(front);
}

fn click(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, control: &str) {
    let [l, t, r, b] = node(window(front, name), control).rect;
    click_at(
        front,
        clock,
        CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        },
    );
}

fn click_at(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition) {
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
    clock.run(front);
}

fn named(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode, key: NamedKey) {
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

fn type_text(front: &mut FrontRuntime, clock: &mut FrameLoop, text: &str) {
    front.queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
    clock.run(front);
}

fn shown(front: &FrontRuntime, name: &str) -> bool {
    window(front, name).visible()
}

fn text<'a>(front: &'a FrontRuntime, name: &str, control: &str) -> &'a str {
    node(window(front, name), control)
        .text
        .as_deref()
        .unwrap_or_default()
}

fn requests(recording: &WorldRecording) -> Vec<C> {
    recording
        .requests()
        .into_iter()
        .filter_map(|row| match row.request {
            WorldRequest::M12(request) => Some(request),
            _ => None,
        })
        .collect()
}

fn election(op: ElectionOp, name: Option<&str>, text: Option<&str>) -> C {
    C::ElectionRequest {
        npc: NPC,
        op,
        name: name.map(str::to_owned),
        text: text.map(str::to_owned),
    }
}

fn election_reply(op: ElectionOp, nominees: Vec<ElectionNominee>, text: Option<&str>) -> S {
    S::ElectionReply {
        op,
        code: WkcCode::Ok,
        phase: None,
        starts: None,
        ends: None,
        nominees,
        text: text.map(str::to_owned),
    }
}

fn ruler(window: RulerWindow, is_ruler: bool) -> S {
    S::RulerOpen {
        npc: NPC,
        window,
        ruler: Some("Scout".into()),
        treasury: Some(54_321),
        fund: is_ruler.then_some(1_234_567),
        is_ruler,
    }
}

#[test]
fn t_wkc_08_election_nomination_uses_realm_midnight_and_validates_name() {
    let request = election(ElectionOp::Schedule, None, None);
    let schedule = S::ElectionReply {
        op: ElectionOp::Schedule,
        code: WkcCode::Ok,
        phase: Some(ElectionPhase::Election),
        starts: Some(82_800),
        ends: Some(169_200),
        nominees: vec![],
        text: None,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            World::Emote { action: 77 },
            [
                (
                    0,
                    S::ServerClock {
                        utc: 1,
                        offset_minutes: 60,
                    },
                ),
                (
                    0,
                    S::WarState {
                        war: 2,
                        state: WarPhase::Closed,
                        zones: vec![],
                        seconds: None,
                        winner: None,
                        last_winner: Some(2),
                    },
                ),
                (0, ruler(RulerWindow::Election, false)),
            ],
        )
        .on_send(request.clone(), [(2, schedule)])
        .on_send(
            election(ElectionOp::Nominate, Some("Raven"), None),
            [(0, election_reply(ElectionOp::Nominate, vec![], None))],
        );
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    assert_eq!(text(&front, "election", "textsub_full"), "Lost page");
    click(&mut front, &mut clock, "election", "btn00");
    assert_eq!(text(&front, "election", "textsub_full"), "");
    assert_eq!(text(&front, "election", "textmain_full"), "Ruler Scout");
    click(&mut front, &mut clock, "election", "btn00");
    assert!(shown(&front, "election_nominate"));
    assert_eq!(text(&front, "election_nominate", "text_main"), "At 0, after 23");
    click(&mut front, &mut clock, "election_nominate", "btn_ok");
    assert_eq!(text(&front, "ruler_box", "text_msg"), "Enter a name");
    click(&mut front, &mut clock, "ruler_box", "btn_ok");
    type_text(&mut front, &mut clock, "Raven");
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(text(&front, "ruler_choice", "text_msg"), "Nominate Raven");
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(requests(&record).as_slice(), std::slice::from_ref(&request));
    click(&mut front, &mut clock, "ruler_choice", "btn_ok");
    assert_eq!(
        requests(&record),
        [request, election(ElectionOp::Nominate, Some("Raven"), None)]
    );
}

#[test]
fn t_wkc_08_votes_plans_and_impeachment_use_selected_wire_operands() {
    let nominees = vec![
        ElectionNominee {
            name: "Aster".into(),
            clan: None,
        },
        ElectionNominee {
            name: "Rowan".into(),
            clan: None,
        },
    ];
    let request = election(ElectionOp::Nominees, None, None);
    let vote = election(ElectionOp::Vote, Some("Rowan"), None);
    let plans = election(ElectionOp::Plans, None, None);
    let plan = election(ElectionOp::Plan, Some("Rowan"), None);
    let post = election(ElectionOp::PostPlan, None, Some("Plan here"));
    let script = open(ruler(RulerWindow::Election, false), WorldScript::new(OWN))
        .on_send(
            request.clone(),
            [(0, election_reply(ElectionOp::Nominees, nominees.clone(), None))],
        )
        .on_send(
            vote.clone(),
            [(0, election_reply(ElectionOp::Vote, vec![], None))],
        )
        .on_send(
            plans.clone(),
            [(0, election_reply(ElectionOp::Plans, nominees, None))],
        )
        .on_send(
            plan.clone(),
            [(0, election_reply(ElectionOp::Plan, vec![], Some("Their plan")))],
        )
        .on_send(
            post.clone(),
            [(0, election_reply(ElectionOp::PostPlan, vec![], None))],
        )
        .on_send(
            World::Emote { action: 78 },
            [(
                0,
                S::ImpeachReply {
                    op: ImpeachReplyOp::Prompt,
                    code: WkcCode::Ok,
                    phase: Some(ImpeachPhase::Senate),
                    ends: None,
                    names: vec![],
                },
            )],
        );
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "election", "btn01");
    assert_eq!(text(&front, "election_list", "strclan00"), "Independent");
    click(&mut front, &mut clock, "election_list", "btn01");
    click(&mut front, &mut clock, "election_list", "btn01");
    click(&mut front, &mut clock, "election_list", "btn_agree");
    assert_eq!(requests(&record).as_slice(), std::slice::from_ref(&request));
    click(&mut front, &mut clock, "election_list", "btn01");
    click(&mut front, &mut clock, "election_list", "btn_agree");
    assert_eq!(text(&front, "ruler_choice", "text_msg"), "Vote for Rowan");
    click(&mut front, &mut clock, "ruler_choice", "btn_ok");
    // Reopening the NPC window gives it a fresh page and wait state.
    assert_eq!(requests(&record), [request, vote]);
    push(&mut front, &mut clock, 78);
    assert_eq!(text(&front, "ruler_choice", "text_ok"), "For");
    assert_eq!(text(&front, "ruler_choice", "text_against"), "Against");
    click(&mut front, &mut clock, "ruler_choice", "btn_against");
    assert!(requests(&record).contains(&C::ImpeachRequest {
        npc: None,
        op: ImpeachRequestOp::SenateVote,
        in_favour: Some(false)
    }));

    let script = open(ruler(RulerWindow::Election, false), WorldScript::new(OWN))
        .on_send(
            plans.clone(),
            [(
                0,
                election_reply(
                    ElectionOp::Plans,
                    vec![
                        ElectionNominee {
                            name: "Aster".into(),
                            clan: None,
                        },
                        ElectionNominee {
                            name: "Rowan".into(),
                            clan: None,
                        },
                    ],
                    None,
                ),
            )],
        )
        .on_send(
            plan.clone(),
            [(0, election_reply(ElectionOp::Plan, vec![], Some("Their plan")))],
        )
        .on_send(
            post.clone(),
            [(0, election_reply(ElectionOp::PostPlan, vec![], None))],
        )
        .on_send(
            World::Emote { action: 79 },
            [(0, ruler(RulerWindow::Election, false))],
        );
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "election", "btn02");
    named(&mut front, &mut clock, KeyCode::ArrowUp, NamedKey::ArrowUp);
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(text(&front, "election_board", "str_board"), "Their plan");
    click(&mut front, &mut clock, "election_board", "btn_ok");
    assert!(node(window(&front, "election_board"), "str_board").hidden);
    click(&mut front, &mut clock, "election_board", "btn_close");
    push(&mut front, &mut clock, 79);
    click(&mut front, &mut clock, "election", "btn03");
    type_text(&mut front, &mut clock, "Plan here");
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(requests(&record), [plans.clone(), plan.clone()]);
    click(&mut front, &mut clock, "election_plan", "btn_ok");
    assert_eq!(requests(&record), [plans, plan, post]);
    assert_eq!(text(&front, "election_plan", "edit_board"), "");
}

fn treasury(op: TreasuryOp, rate: Option<u8>, text: Option<&str>) -> C {
    C::TreasuryRequest {
        npc: NPC,
        op,
        rate,
        text: text.map(str::to_owned),
    }
}

fn treasury_reply(
    op: TreasuryOp,
    code: WkcCode,
    amount: Option<u64>,
    rate: Option<u8>,
    text: Option<&str>,
) -> S {
    S::TreasuryReply {
        op,
        code,
        amount,
        rate,
        text: text.map(str::to_owned),
    }
}

#[test]
fn t_wkc_08_treasury_distinguishes_fund_from_balance_and_edits_are_guarded() {
    let rate = treasury(TreasuryOp::Rate, None, None);
    let change = treasury(TreasuryOp::SetRate, Some(10), None);
    let intro = treasury(TreasuryOp::Introduction, None, None);
    let write = treasury(TreasuryOp::WriteIntroduction, None, Some("Greeting"));
    let collect = treasury(TreasuryOp::Collect, None, None);
    // The tax rate and the introduction hide the treasury (WKC-098, WKC-099), so the NPC opens it again after each.
    let script = (0..3)
        .fold(WorldScript::new(OWN), |script, _| {
            open(ruler(RulerWindow::Treasury, true), script)
        })
        .on_send(
            rate.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::Rate, WkcCode::Ok, None, Some(9), None),
            )],
        )
        .on_send(
            change.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::SetRate, WkcCode::Ok, None, Some(10), None),
            )],
        )
        .on_send(
            intro.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::Introduction, WkcCode::Ok, None, None, Some("")),
            )],
        )
        .on_send(
            write.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::WriteIntroduction, WkcCode::Ok, None, None, None),
            )],
        )
        .on_send(
            collect.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::Collect, WkcCode::MoneyLimit, Some(7_653), None, None),
            )],
        )
        .on_send(
            World::Emote { action: 78 },
            [(0, ruler(RulerWindow::Treasury, false))],
        );
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    assert_eq!(text(&front, "treasury", "str_notice"), "Ruler");
    assert_eq!(text(&front, "treasury", "str_notice2"), "");
    click(&mut front, &mut clock, "treasury", "btn_taxchange");
    assert_eq!(text(&front, "tax_rate", "text_money"), "9");
    click(&mut front, &mut clock, "tax_rate", "btn_up");
    click(&mut front, &mut clock, "tax_rate", "btn_up");
    assert_eq!(text(&front, "tax_rate", "text_money"), "10");
    click(&mut front, &mut clock, "tax_rate", "btn_ok");
    clock.run(&mut front);
    assert!(!shown(&front, "tax_rate"));
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "treasury", "btn_introduce");
    assert_eq!(text(&front, "introduction", "edit_nation"), "Greeting");
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(requests(&record), [rate.clone(), change.clone(), intro.clone()]);
    click(&mut front, &mut clock, "introduction", "btn_modify");
    assert!(shown(&front, "introduction"));
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Saved")
    );
    click(&mut front, &mut clock, "introduction", "btn_cancel");
    assert!(!shown(&front, "introduction"));
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "treasury", "btn_taxcollection");
    assert_eq!(text(&front, "ruler_choice", "text_msg"), "Collect 1.234.567");
    click(&mut front, &mut clock, "ruler_choice", "btn_ok");
    assert_eq!(
        text(&front, "ruler_box", "text_msg"),
        "Refused 7.653/7653: money_limit"
    );
    named(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    push(&mut front, &mut clock, 78);
    assert_eq!(text(&front, "treasury", "str_notice2"), "Balance 54.321 (54321)");
    assert!(node(window(&front, "treasury"), "btn_taxcollection").hidden);
    assert!(node(window(&front, "treasury"), "str_taxcollection").hidden);
    assert_eq!(requests(&record), [rate, change, intro, write, collect]);
}

fn siege(op: SiegeOp, town: Option<u8>, rate: Option<u8>) -> C {
    C::SiegeRequest {
        npc: NPC,
        castle: 3,
        op,
        town,
        rate,
        fee: None,
    }
}

fn siege_reply(op: SiegeOp) -> S {
    S::SiegeReply {
        op,
        code: WkcCode::Ok,
        castle: 3,
        clans: vec![],
        applicants: 0,
        chosen: 0,
        fee: None,
        schedule: vec![],
        rates: vec![],
        collected: None,
        own_listed: false,
    }
}

fn siege_open(window: SiegeWindow, tax: Option<u64>) -> S {
    S::SiegeOpen {
        npc: NPC,
        window,
        castle: 3,
        tax,
    }
}

/// The `NpcWindowClose { npc, war }` requests sent for the test's NPC (WKC-002).
fn npc_closes(record: &WorldRecording) -> usize {
    record
        .requests()
        .iter()
        .filter(|row| {
            matches!(
                row.request,
                WorldRequest::World(World::NpcWindowClose {
                    npc: NPC,
                    window: cs_client::session::messages::NpcWindow::War,
                    ..
                })
            )
        })
        .count()
}

/// Opens the ruler's treasury with another window, `election`, shown behind it without an opening, so the test can
/// see what the next opening hides.
fn treasury_with_another_window(script: WorldScript) -> (FrontRuntime, FrameLoop, WorldRecording) {
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    let other = front.ui.windows.named_window("election").unwrap();
    assert!(front.ui.windows.show_without_opening(other, true));
    clock.run(&mut front);
    assert!(shown(&front, "treasury") && shown(&front, "election"));
    (front, clock, record)
}

// WKC-098, UIS-023 (Q-2584): the tax rate opens as an ordinary `hides_others` window, not as the treasury's child:
// it hides the treasury and every other window, and takes focus. The conversation goes on: no `NpcWindowClose` goes out
// while the treasury is hidden, the rate the tax rate sends still names the NPC, and closing the tax rate sends one
// `NpcWindowClose` for the NPC.
#[test]
fn wkc_098_q2584_the_tax_rate_hides_the_treasury_and_every_other_window_and_keeps_the_npc() {
    let rate = treasury(TreasuryOp::Rate, None, None);
    let change = treasury(TreasuryOp::SetRate, Some(10), None);
    let script = open(ruler(RulerWindow::Treasury, true), WorldScript::new(OWN))
        .on_send(
            rate.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::Rate, WkcCode::Ok, None, Some(9), None),
            )],
        )
        .on_send(
            change.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::SetRate, WkcCode::Ok, None, Some(10), None),
            )],
        );
    let (mut front, mut clock, record) = treasury_with_another_window(script);
    click(&mut front, &mut clock, "treasury", "btn_taxchange");
    assert!(shown(&front, "tax_rate"));
    assert_eq!(text(&front, "tax_rate", "text_money"), "9");
    assert!(!shown(&front, "treasury"), "the tax rate hides the treasury");
    assert!(
        !shown(&front, "election"),
        "the tax rate hides every other window"
    );
    let ui = &front.ui.windows;
    let tax = ui.named_window("tax_rate").unwrap();
    assert!(
        ui.window(tax)
            .unwrap()
            .has_style(cs_formats::layout::WindowStyle::HidesOthers)
    );
    assert_eq!(ui.focused(), Some(tax));
    for _ in 0..3 {
        clock.run(&mut front);
    }
    assert_eq!(npc_closes(&record), 0, "the conversation goes on");
    click(&mut front, &mut clock, "tax_rate", "btn_up");
    click(&mut front, &mut clock, "tax_rate", "btn_ok");
    assert_eq!(requests(&record), [rate, change]);
    clock.run(&mut front);
    assert!(!shown(&front, "tax_rate"));
    assert!(!shown(&front, "treasury"));
    assert_eq!(
        npc_closes(&record),
        1,
        "closing the tax rate ends the conversation"
    );
}

// WKC-099, UIS-023 (Q-2584): the introduction opens as an ordinary window too: the treasury, a `hides_others`
// window, hides, while a window without that style stays. The introduction takes focus with `edit_nation` focused,
// Enter sends nothing, and the NPC stays its owner: OK sends the text for the NPC and closing it sends one
// `NpcWindowClose`.
#[test]
fn wkc_099_q2584_the_introduction_hides_the_treasury_and_keeps_the_npc() {
    let intro = treasury(TreasuryOp::Introduction, None, None);
    let write = treasury(TreasuryOp::WriteIntroduction, None, Some("Greeting"));
    let script = open(ruler(RulerWindow::Treasury, true), WorldScript::new(OWN))
        .on_send(
            intro.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::Introduction, WkcCode::Ok, None, None, Some("")),
            )],
        )
        .on_send(
            write.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::WriteIntroduction, WkcCode::Ok, None, None, None),
            )],
        );
    let (mut front, mut clock, record) = treasury_with_another_window(script);
    click(&mut front, &mut clock, "treasury", "btn_introduce");
    assert!(shown(&front, "introduction"));
    assert_eq!(text(&front, "introduction", "edit_nation"), "Greeting");
    assert!(!shown(&front, "treasury"), "the introduction hides the treasury");
    assert!(shown(&front, "election"), "a window without hides_others stays");
    let introduction = front.ui.windows.named_window("introduction").unwrap();
    assert_eq!(front.ui.windows.focused(), Some(introduction));
    let entry = window(&front, "introduction").tree.find(["edit_nation"]).unwrap();
    assert_eq!(window(&front, "introduction").tree.focused_entry(), Some(entry));
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert!(shown(&front, "introduction"));
    assert_eq!(requests(&record), std::slice::from_ref(&intro));
    assert_eq!(npc_closes(&record), 0, "the conversation goes on");
    click(&mut front, &mut clock, "introduction", "btn_ok");
    clock.run(&mut front);
    assert!(!shown(&front, "introduction"));
    assert_eq!(requests(&record), [intro, write]);
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Saved")
    );
    assert_eq!(
        npc_closes(&record),
        1,
        "closing the introduction ends the conversation"
    );
}

// WKC-002, WKC-098 (Q-2584): Escape is the tax rate's negative button. Like `btn_cancel` it closes the tax rate
// after a changed rate and sends no rate; closing it ends the conversation with one `NpcWindowClose` for the NPC.
#[test]
fn wkc_002_q2584_escape_is_the_tax_rates_negative_button() {
    let rate = treasury(TreasuryOp::Rate, None, None);
    for negative in ["escape", "btn_cancel"] {
        let script = open(ruler(RulerWindow::Treasury, true), WorldScript::new(OWN)).on_send(
            rate.clone(),
            [(
                0,
                treasury_reply(TreasuryOp::Rate, WkcCode::Ok, None, Some(9), None),
            )],
        );
        let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
        push(&mut front, &mut clock, 77);
        click(&mut front, &mut clock, "treasury", "btn_taxchange");
        click(&mut front, &mut clock, "tax_rate", "btn_down");
        assert_eq!(text(&front, "tax_rate", "text_money"), "8", "{negative}");
        if negative == "escape" {
            named(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
        } else {
            click(&mut front, &mut clock, "tax_rate", negative);
        }
        clock.run(&mut front);
        assert!(!shown(&front, "tax_rate"), "{negative}");
        assert!(!shown(&front, "treasury"), "{negative}");
        assert_eq!(requests(&record), std::slice::from_ref(&rate), "{negative}");
        assert_eq!(npc_closes(&record), 1, "{negative}");
    }
}

#[test]
fn t_wkc_08_senate_prompt_votes_without_an_npc_and_requires_its_named_purpose() {
    for omit in [None, Some(("wkc.ruler_choice", "senate_vote"))] {
        let prompt = S::ImpeachReply {
            op: ImpeachReplyOp::Prompt,
            code: WkcCode::Ok,
            phase: Some(ImpeachPhase::Senate),
            ends: None,
            names: vec![],
        };
        let script = (0..4).fold(WorldScript::new(OWN), |script, _| open(prompt.clone(), script));
        let (mut front, mut clock, record) = movement_session_from(script, &source("", omit, false), |_| {});
        for button in ["btn_cancel", "escape", "btn_ok", "btn_against"] {
            push(&mut front, &mut clock, 77);
            if omit.is_some() {
                assert!(!shown(&front, "ruler_choice"));
                break;
            }
            assert!(shown(&front, "ruler_choice"));
            assert_eq!(text(&front, "ruler_choice", "text_msg"), "Vote on impeachment");
            if button == "escape" {
                named(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
            } else {
                click(&mut front, &mut clock, "ruler_choice", button);
            }
            assert!(!shown(&front, "ruler_choice"));
        }
        let votes = if omit.is_some() {
            vec![]
        } else {
            [true, false]
                .map(|in_favour| C::ImpeachRequest {
                    npc: None,
                    op: ImpeachRequestOp::SenateVote,
                    in_favour: Some(in_favour),
                })
                .to_vec()
        };
        assert_eq!(requests(&record), votes);
    }
}

#[test]
fn t_wkc_08_siege_fee_entry_validates_and_routes_replies() {
    let tariff = siege(SiegeOp::Tariff, None, None);
    let set_fee = |fee| C::SiegeRequest {
        npc: NPC,
        castle: 3,
        op: SiegeOp::SetFee,
        town: None,
        rate: None,
        fee: Some(fee),
    };
    let max = set_fee(i64::MAX as u64);
    let mut success = siege_reply(SiegeOp::SetFee);
    let S::SiegeReply { fee, .. } = &mut success else {
        unreachable!()
    };
    *fee = Some(i64::MAX as u64);
    let another = set_fee(123);
    let mut failure = siege_reply(SiegeOp::SetFee);
    let S::SiegeReply { code, .. } = &mut failure else {
        unreachable!()
    };
    *code = WkcCode::Invalid;
    let script = open(
        siege_open(SiegeWindow::Administration, None),
        WorldScript::new(OWN),
    )
    .on_send(tariff.clone(), [(0, siege_reply(SiegeOp::Tariff))])
    .on_send(max.clone(), [(0, success)])
    .on_send(another.clone(), [(0, failure)]);
    let message_layout = r#"
format=1
design_size=[800,600]
[root]
id='root'
kind='window'
rect=[0,0,240,100]
[[root.children]]
id='message'
kind='text'
rect=[5,5,235,25]
font={role='ui',size=12}
[[root.children]]
id='entry'
kind='entry'
rect=[5,30,235,50]
font={role='ui',size=12}
[[root.children]]
id='ok'
kind='button'
rect=[15,60,100,85]
[[root.children]]
id='cancel'
kind='button'
rect=[125,60,210,85]
"#;
    for omit in [None, Some(("wkc.siege", "fee_prompt"))] {
        let source = source("", omit, false).with("ui/message.cslayout", message_layout);
        let (mut front, mut clock, record) = movement_session_from(script.clone(), &source, |_| {});
        push(&mut front, &mut clock, 77);
        click(&mut front, &mut clock, "castle_admin", "btn_taxchange");
        click(&mut front, &mut clock, "castle_tariff", "btn_fee");
        if omit.is_some() {
            assert!(node(window(&front, "castle_tariff"), "btn_fee").disabled);
            assert!(front.ui.messages.focused().is_none());
            assert_eq!(requests(&record).as_slice(), std::slice::from_ref(&tariff));
            continue;
        }
        let message = front.ui.messages.focused().unwrap();
        assert_eq!(message.request().text, "Set the entry fee");
        assert!(message.has_answer(BoxAnswer::Ok));
        assert!(message.has_answer(BoxAnswer::Cancel));
        assert_eq!(message.prompt_text(), Some(""));
        named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
        for (input, code, key) in [
            ("9223372036854775808", KeyCode::Enter, NamedKey::Enter),
            ("123", KeyCode::Escape, NamedKey::Escape),
        ] {
            click(&mut front, &mut clock, "castle_tariff", "btn_fee");
            type_text(&mut front, &mut clock, input);
            named(&mut front, &mut clock, code, key);
            assert!(front.ui.messages.focused().is_none());
        }
        assert_eq!(requests(&record).as_slice(), std::slice::from_ref(&tariff));
        click(&mut front, &mut clock, "castle_tariff", "btn_fee");
        type_text(&mut front, &mut clock, "+9a22337203685477580709");
        let message = front.ui.messages.focused().unwrap();
        assert_eq!(message.prompt_text(), Some("9223372036854775807"));
        let ok = message.tree.find(["ok"]).unwrap();
        let [l, t, r, b] = message.tree.node(ok).unwrap().rect;
        click_at(
            &mut front,
            &mut clock,
            CursorPosition {
                x: f64::from(l + r) / 2.0,
                y: f64::from(t + b) / 2.0,
            },
        );
        assert!(front.hud().unwrap().chat_lines(true).any(|line| {
            line.text == "Entry fee changed to 9.223.372.036.854.775.807" && line.colour == 0xff123456
        }));
        click(&mut front, &mut clock, "castle_tariff", "btn_fee");
        type_text(&mut front, &mut clock, "123");
        named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
        assert_eq!(requests(&record), [tariff.clone(), max.clone(), another.clone()]);
        assert!(
            front
                .hud()
                .unwrap()
                .chat_lines(true)
                .any(|line| line.text == "Invalid entry fee")
        );
    }
}

#[test]
fn t_wkc_01_siege_missing_approval_wait_timeout_and_sparse_replies() {
    let challengers = siege(SiegeOp::Challengers, None, None);
    let cancel = siege(SiegeOp::Cancel, None, None);
    let populated = S::SiegeReply {
        op: SiegeOp::Challengers,
        code: WkcCode::Ok,
        castle: 3,
        applicants: 3,
        chosen: 1,
        clans: vec![SiegeClan {
            clan: ClanTag {
                clan: 4,
                name: "Scouts".into(),
                symbol: 0,
            },
            nation: 99,
            members: 7,
        }],
        fee: Some(12_345),
        schedule: vec![
            SiegeSchedule {
                kind: SiegeScheduleKind::RegisterFrom,
                weekday: 0,
                minute: 3,
            },
            SiegeSchedule {
                kind: SiegeScheduleKind::RegisterUntil,
                weekday: 1,
                minute: 1_439,
            },
        ],
        rates: vec![],
        collected: None,
        own_listed: true,
    };
    let assault = siege(SiegeOp::Assault, None, None);
    let script = open(siege_open(SiegeWindow::Guard, None), WorldScript::new(OWN))
        .on_send(assault.clone(), [])
        .on_send(challengers.clone(), [(0, populated.clone())])
        .on_send(cancel.clone(), [(0, siege_reply(SiegeOp::Cancel))])
        .on_send(challengers.clone(), [(0, siege_reply(SiegeOp::Challengers))]);
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "castle_guard", "btn_sudden");
    click(&mut front, &mut clock, "castle_guard", "btn_request");
    assert_eq!(requests(&record).as_slice(), std::slice::from_ref(&assault));
    for _ in 0..14 {
        clock.run(&mut front);
    }
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Waiting timed out")
    );
    click(&mut front, &mut clock, "castle_guard", "btn_request");
    assert_eq!(text(&front, "siege_applicants", "text_money"), "12.345");
    assert_eq!(
        text(&front, "siege_applicants", "text_date"),
        "Sunday 00:03 to Monday 23:59"
    );
    click(
        &mut front,
        &mut clock,
        "siege_applicants",
        "btn_application_cancel",
    );
    assert_eq!(
        text(&front, "confirm_box", "text_msg"),
        "Withdraw for 12.345 (12345)"
    );
    named(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(!shown(&front, "confirm_box"));
    assert_eq!(requests(&record), [assault.clone(), challengers.clone()]);
    click(
        &mut front,
        &mut clock,
        "siege_applicants",
        "btn_application_cancel",
    );
    click(&mut front, &mut clock, "confirm_box", "btn_ok");
    // The cancel's reply asks for the list again, sent at F8 of that frame (ENG-094); the list arrives next frame.
    clock.run(&mut front);
    assert_eq!(text(&front, "siege_applicants", "text_money"), "");
    assert_eq!(text(&front, "siege_applicants", "text_date"), "No schedule");
    let ControlState::List(list) = &node(window(&front, "siege_applicants"), "list_knights").control else {
        panic!("list binding")
    };
    assert!(list.rows().is_empty());
    assert_eq!(list.first_row(), 0);
    assert_eq!(
        requests(&record),
        [assault, challengers.clone(), cancel, challengers.clone()]
    );

    let script = open(siege_open(SiegeWindow::Guard, None), WorldScript::new(OWN))
        .on_send(challengers.clone(), [(0, populated)]);
    let (mut front, mut clock, record) = movement_session_from(
        script,
        &source("", Some(("confirm_box", "text_msg")), false),
        |_| {},
    );
    assert!(
        front
            .hud()
            .unwrap()
            .missing_bindings()
            .any(|(asset, control)| asset.ends_with("/confirm_box.cslayout") && control == "text_msg")
    );
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "castle_guard", "btn_request");
    click(
        &mut front,
        &mut clock,
        "siege_applicants",
        "btn_application_cancel",
    );
    assert!(!shown(&front, "confirm_box"));
    assert_eq!(requests(&record), [challengers]);
}

#[test]
fn t_wkc_08_castle_administration_uses_acknowledged_rate_and_collection() {
    let tariff = siege(SiegeOp::Tariff, None, None);
    let rate = siege(SiegeOp::SetRate, Some(0), Some(6));
    let collect = siege(SiegeOp::Collect, None, None);
    let rates = |op, rates| S::SiegeReply {
        op,
        code: WkcCode::Ok,
        castle: 3,
        clans: vec![],
        applicants: 0,
        chosen: 0,
        fee: None,
        schedule: vec![],
        rates,
        collected: None,
        own_listed: false,
    };
    let script = open(
        siege_open(SiegeWindow::Administration, Some(50_060)),
        WorldScript::new(OWN),
    )
    .on_send(
        tariff.clone(),
        [(0, rates(SiegeOp::Tariff, vec![SiegeRate { town: 0, rate: 5 }]))],
    )
    .on_send(
        rate.clone(),
        [(0, rates(SiegeOp::SetRate, vec![SiegeRate { town: 0, rate: 4 }]))],
    )
    .on_send(collect.clone(), [(0, siege_reply(SiegeOp::Collect))]);
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "castle_admin", "btn_taxchange");
    click(&mut front, &mut clock, "castle_tariff", "btn_town");
    assert_eq!(text(&front, "castle_rate_message", "text_warfareTax"), "Rate 5%");
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(text(&front, "castle_rate", "text_message"), "Set rate");
    named(&mut front, &mut clock, KeyCode::NumpadEnter, NamedKey::Enter);
    assert_eq!(requests(&record).as_slice(), std::slice::from_ref(&tariff));
    click(&mut front, &mut clock, "castle_tariff", "btn_town");
    click(&mut front, &mut clock, "castle_rate_message", "btn_alteration");
    named(&mut front, &mut clock, KeyCode::PageUp, NamedKey::PageUp);
    assert_eq!(text(&front, "castle_rate", "text_money"), "6%");
    click(&mut front, &mut clock, "castle_rate", "btn_ok");
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Changed to 4%")
    );
    click(&mut front, &mut clock, "castle_tariff", "btn_town");
    assert_eq!(text(&front, "castle_rate_message", "text_warfareTax"), "Rate 4%");
    click(&mut front, &mut clock, "castle_rate_message", "btn_ok");
    click(&mut front, &mut clock, "castle_tariff", "btn_close");
    click(&mut front, &mut clock, "castle_admin", "btn_taxcollection");
    assert_eq!(text(&front, "castle_collect", "text_tax"), "Collect 50.060");
    click(&mut front, &mut clock, "castle_collect", "btn_cancel");
    assert_eq!(requests(&record), [tariff.clone(), rate.clone()]);
    click(&mut front, &mut clock, "castle_admin", "btn_taxcollection");
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(requests(&record), [tariff, rate, collect]);
}

// MAP-210 (Q-2281), INP-078, WKC-10x: walking with `castle_tariff` and its rate box `castle_rate` open (both
// `hide_on_move`) closes both and leaves nothing stuck: the administration window keeps the NPC, so no
// `NpcWindowClose` goes out, and the tariff and its rate box open again, the tariff asked for again.
#[test]
fn map_210_q2281_walking_closes_the_tariff_and_its_rate_box_and_both_open_again() {
    let tariff = siege(SiegeOp::Tariff, None, None);
    let rates = || S::SiegeReply {
        op: SiegeOp::Tariff,
        code: WkcCode::Ok,
        castle: 3,
        clans: vec![],
        applicants: 0,
        chosen: 0,
        fee: None,
        schedule: vec![],
        rates: vec![SiegeRate { town: 0, rate: 5 }],
        collected: None,
        own_listed: false,
    };
    let script = open(
        siege_open(SiegeWindow::Administration, Some(50_060)),
        WorldScript::new(OWN),
    )
    .on_send(tariff.clone(), [(0, rates())])
    .on_send(tariff.clone(), [(0, rates())]);
    let mut source = source("", None, false);
    let mut bindings = source
        .read(cs_profile::engine::controls::BINDINGS_FILE, 32768)
        .unwrap_or_default();
    bindings.extend_from_slice(b"\n[[bind]]\naction='move_forward'\nkeys=['KeyW']\n");
    source.insert(cs_profile::engine::controls::BINDINGS_FILE, bindings);
    let (mut front, mut clock, record) = movement_session_from(script, &source, |_| {});
    for name in ["castle_tariff", "castle_rate"] {
        let ui = &mut front.ui.windows;
        let id = ui.named_window(name).unwrap();
        ui.add_layout_style(id, cs_formats::layout::WindowStyle::HideOnMove);
    }
    let open_both = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        click(front, clock, "castle_admin", "btn_taxchange");
        assert!(shown(front, "castle_tariff"));
        click(front, clock, "castle_tariff", "btn_town");
        assert_eq!(text(front, "castle_rate_message", "text_warfareTax"), "Rate 5%");
        click(front, clock, "castle_rate_message", "btn_alteration");
        assert!(shown(front, "castle_rate"));
        assert!(shown(front, "castle_tariff"));
    };
    push(&mut front, &mut clock, 77);
    open_both(&mut front, &mut clock);
    let position = front.world_player().unwrap().position;
    for down in [true, false] {
        crate::key(&mut front, KeyCode::KeyW, down);
        crate::step_player(&mut front, &mut clock);
    }
    clock.run(&mut front);
    assert_ne!(
        front.world_player().unwrap().position,
        position,
        "the player walked"
    );
    assert!(!shown(&front, "castle_tariff"));
    assert!(!shown(&front, "castle_rate"));
    assert!(shown(&front, "castle_admin"));
    let closes = |record: &WorldRecording| {
        record
            .requests()
            .into_iter()
            .filter(|row| {
                matches!(
                    row.request,
                    WorldRequest::World(cs_client::session::messages::ClientMessage::NpcWindowClose { .. })
                )
            })
            .count()
    };
    assert_eq!(closes(&record), 0);
    open_both(&mut front, &mut clock);
    assert_eq!(requests(&record), [tariff.clone(), tariff]);
    assert_eq!(closes(&record), 0);
}

#[test]
fn t_wkc_08_localized_ruler_commands_accept_valid_operands_and_keep_invalid_local() {
    let extra = r#"
[wkc.ruler]
order_max=12
exp_rates=[10,20]
exp_rates_text='war_test.rates'
clear_only='war_test.weather'
weather_exclusive=[[2,3]]
commands=[
    {word='war_test.order',command='royal_order',args=['text']},
    {word='war_test.prize',command='prize',args=['name','amount']},
    {word='war_test.exp',command='exp_event',args=['rate']},
    {word='war_test.clear',command='weather',weather=3},
]
"#;
    let source = source(extra, None, false)
        .with(
            cs_profile::MANIFEST_ID,
            "name='ruler-commands'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','wkc','war']",
        )
        .with("profile/war.toml", "[ruler]\nweathers=[2,3]")
        .with(
            "profile/hud.toml",
            r#"
cmd.list=[
    {word='war_test.order',action='wkc.ruler'},
    {word='war_test.prize',action='wkc.ruler'},
    {word='war_test.exp',action='wkc.ruler'},
    {word='war_test.clear',action='wkc.ruler'},
]
"#,
        );
    let script = open(
        S::TimeOfDay {
            time: 0,
            year: 2026,
            month: 1,
            day: 1,
            weather: 2,
            intensity: 100,
        },
        WorldScript::new(OWN),
    );
    let (mut front, mut clock, record) = movement_session_from(script, &source, |_| {});
    push(&mut front, &mut clock, 77);
    let chat = |front: &mut FrontRuntime, clock: &mut FrameLoop, line| {
        named(front, clock, KeyCode::Enter, NamedKey::Enter);
        type_text(front, clock, line);
        named(front, clock, KeyCode::Enter, NamedKey::Enter);
    };
    for invalid in [
        "/order",
        "/order This order is too long",
        "/prize Aster 2000000001",
    ] {
        chat(&mut front, &mut clock, invalid);
    }
    assert!(requests(&record).is_empty());
    chat(&mut front, &mut clock, "/exp-event 30");
    assert_eq!(text(&front, "ruler_box", "text_msg"), "Choose an experience rate");
    click(&mut front, &mut clock, "ruler_box", "btn_ok");
    chat(&mut front, &mut clock, "/clear");
    assert_eq!(text(&front, "ruler_box", "text_msg"), "Clearing first");
    click(&mut front, &mut clock, "ruler_box", "btn_ok");
    assert!(requests(&record).is_empty());
    for line in ["/order Hold  ranks", "/prize Aster 25", "/exp-event 20"] {
        chat(&mut front, &mut clock, line);
    }
    assert_eq!(
        requests(&record),
        [
            C::RulerCommand {
                command: RulerCommand::RoyalOrder,
                rate: None,
                name: None,
                amount: None,
                weather: None,
                text: Some("Hold  ranks".into())
            },
            C::RulerCommand {
                command: RulerCommand::Prize,
                rate: None,
                name: Some("Aster".into()),
                amount: Some(25),
                weather: None,
                text: None
            },
            C::RulerCommand {
                command: RulerCommand::ExpEvent,
                rate: Some(20),
                name: None,
                amount: None,
                weather: None,
                text: None
            },
        ]
    );
}

fn picker() -> Vec<u8> {
    texture::write(&WriteTexture {
        info: TextureInfo {
            width: 2,
            height: 1,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: Default::default(),
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Default::default(),
        },
        supercompression: Supercompression::None,
        levels: &[&[0x91, 0x82, 0x73, 255, 0x12, 0x34, 0x56, 255]],
        global_data: &[],
    })
    .unwrap()
}

fn cloak_list(tint_points: Option<u64>) -> S {
    S::CloakList {
        npc: NPC,
        tint_points,
        cloaks: vec![
            CloakOffer {
                cloak: 5,
                price: 77_000,
                clan_points: 0,
            },
            CloakOffer {
                cloak: 4,
                price: 0,
                clan_points: 30,
            },
            CloakOffer {
                cloak: 99,
                price: 1,
                clan_points: 0,
            },
        ],
    }
}

fn clan_duty(duty: u8) -> S {
    use cs_client::session::messages::{SocialClan, SocialTag};
    S::EntitySocial {
        id: OWN,
        social: SocialTag {
            clan: Some(SocialClan {
                id: 2,
                name: "Scouts".into(),
                duty,
                tier: 0,
                grade: 0,
                alliance: 0,
                symbol: 0,
                cloak: 5,
                cloak_colour: 0x1999bb,
                place: None,
            }),
            mark: 0,
            room: None,
        },
    }
}

fn box_answer(front: &mut FrontRuntime, clock: &mut FrameLoop, answer: BoxAnswer) {
    let role = front.ui.messages.focused().unwrap().request().role.clone();
    front.queue_action(ScreenAction::BoxAnswer {
        role,
        answer,
        text: None,
    });
    clock.run(front);
    clock.run(front);
}

fn add_designs(content: &mut crate::FrontContent) {
    table(
        content,
        "clan_cloaks",
        r#"
[[row]]
id=4
label='war_test.design'
plug_model=1
texture='texture/base.ktx2'
[[row]]
id=5
label='war_test.design'
plug_model=2
tier=1
grade=5
texture='texture/base.ktx2'
"#,
    );
    table(
        content,
        "clan_tiers",
        "[[row]]\nid=1\ngrade_text='war_test.grade'",
    );
}

#[test]
fn t_wkc_08_cloak_grid_samples_the_picker_and_collapses_duplicate_designs() {
    let fixture = source("", None, true).with("texture/picker.ktx2", picker());
    let buy = C::CloakBuy {
        npc: NPC,
        cloak: 4,
        colour: 0x123456,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            World::Emote { action: 77 },
            [(0, clan_duty(1)), (0, cloak_list(Some(15)))],
        )
        .on_send(
            buy.clone(),
            [(
                0,
                S::CloakResult {
                    cloak: 4,
                    code: WkcCode::Ok,
                },
            )],
        );
    let (mut front, mut clock, record) = movement_session_from(script, &fixture, add_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(shown(&front, "cloak_palette"));
    assert_eq!(text(&front, "cloak_shop", "text_price"), "Current cloak");
    click(&mut front, &mut clock, "cloak_shop", "area_base0");
    // WKC-110 (Q-2159): the base press keeps the opening pattern 0, so the selection is row 4 at once.
    assert_eq!(text(&front, "cloak_shop", "text_price"), "30 points");
    click(&mut front, &mut clock, "cloak_shop", "area_pattern0");
    assert_eq!(text(&front, "cloak_shop", "text_price"), "30 points");
    let [l, t, r, b] = node(window(&front, "cloak_palette"), "img_palette").rect;
    click_at(
        &mut front,
        &mut clock,
        CursorPosition {
            x: f64::from(r) * 0.75 + f64::from(l) * 0.25,
            y: f64::from(t + b) * 0.5,
        },
    );
    click(&mut front, &mut clock, "cloak_shop", "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 30 points and 15 points"
    );
    assert!(requests(&record).is_empty());
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&record), [buy]);
    assert!(!shown(&front, "cloak_shop"));
    assert!(!shown(&front, "cloak_palette"));
}

const CLOAK_SHOP: &str = "cloak_shop";
const CLOAK_PALETTE: &str = "cloak_palette";
const BASES: [&str; 3] = [
    "texture/base-z.ktx2",
    "texture/base-a.ktx2",
    "texture/base-m.ktx2",
];
const PATTERNS: [Option<&str>; 3] = [Some("texture/blend-z.ktx2"), None, Some("texture/blend-a.ktx2")];
const CLOAK_GRID: [(u16, usize, usize); 8] = [
    (10, 0, 0),
    (11, 1, 1),
    (12, 2, 2),
    (13, 0, 1),
    (14, 0, 2),
    (15, 1, 0),
    (16, 2, 0),
    (17, 2, 1),
];

fn add_grid_designs(content: &mut crate::FrontContent) {
    let mut rows = String::new();
    for (id, base, pattern) in CLOAK_GRID.into_iter().rev() {
        writeln!(
            rows,
            "[[row]]\nid={id}\nlabel='war_test.design'\nplug_model={id}\ntier=1\ngrade={}\ntexture='{}'",
            id - 9,
            BASES.get(base).unwrap()
        )
        .unwrap();
        if let Some(pattern) = PATTERNS.get(pattern).unwrap() {
            writeln!(rows, "blend_texture='{pattern}'").unwrap();
        }
    }
    table(content, "clan_cloaks", &rows);
    table(
        content,
        "clan_tiers",
        "[[row]]\nid=1\ngrade_text='war_test.grade'",
    );
}

fn grid_offers(tint_points: Option<u64>) -> S {
    S::CloakList {
        npc: NPC,
        tint_points,
        cloaks: CLOAK_GRID
            .into_iter()
            .rev()
            .map(|(cloak, _, _)| CloakOffer {
                cloak,
                price: if cloak == 11 { 0 } else { u64::from(cloak) * 1000 },
                clan_points: u64::from(cloak) * 5,
            })
            .collect(),
    }
}

fn grid_clan(duty: u8) -> S {
    let mut event = clan_duty(duty);
    if let S::EntitySocial { social, .. } = &mut event {
        social.clan.as_mut().unwrap().cloak = 12;
    }
    event
}

fn grid_picture(front: &mut FrontRuntime, path: &str) -> Option<UiQuad> {
    let [left, top, right, bottom] = node(window(front, CLOAK_SHOP), path)
        .rect
        .map(|value| value as f32);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    draw.quads.into_iter().find(|quad| {
        let [l, t, r, b] = quad.rect;
        t == top
            && b == bottom
            && (l + r - left - right).abs() < 0.01
            && quad
                .texture
                .asset_id()
                .is_some_and(|id| id.starts_with("texture/"))
    })
}

#[test]
fn t_blc_07_cloak_grid_orders_pairs_and_flips_each_cell_before_accepting_input() {
    let mut fixture = source("", None, true).with("texture/picker.ktx2", picker());
    let profile = "profile/wkc.toml";
    let config = String::from_utf8(fixture.read(profile, 32768).unwrap()).unwrap();
    fixture.insert(profile, config.replace("mode='grid'", "mode='grid'\nflip=1.0"));
    let script = WorldScript::new(OWN).on_send(
        World::Emote { action: 77 },
        [(0, grid_clan(1)), (0, grid_offers(Some(15)))],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_grid_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "Current cloak");
    assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "[Grade 3]");
    assert_eq!(
        grid_picture(&mut front, "img_current_back")
            .unwrap()
            .texture
            .asset_id(),
        Some(BASES[2])
    );
    assert_eq!(
        grid_picture(&mut front, "img_current")
            .unwrap()
            .texture
            .asset_id(),
        PATTERNS[2]
    );
    for (index, texture) in BASES.into_iter().enumerate() {
        assert_eq!(
            grid_picture(&mut front, &format!("img_base{index}"))
                .unwrap()
                .texture
                .asset_id(),
            Some(texture)
        );
    }
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    // Q-2159: the selected base pressed while the current cloak is selected flips the cells too, and keeps the
    // opening pattern 0, selecting row 10.
    let [left, _, right, _] = node(window(&front, CLOAK_SHOP), "img_pattern_back0").rect;
    let flipping = grid_picture(&mut front, "img_pattern_back0").unwrap();
    assert!(flipping.rect[2] - flipping.rect[0] < (right - left) as f32);
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "10.000 coins");
    for _ in 0..61 {
        clock.run(&mut front);
    }
    for (index, pattern) in PATTERNS.into_iter().enumerate() {
        assert_eq!(
            grid_picture(&mut front, &format!("img_pattern{index}"))
                .as_ref()
                .and_then(|quad| quad.texture.asset_id()),
            pattern
        );
        assert_eq!(
            grid_picture(&mut front, &format!("img_pattern_back{index}"))
                .unwrap()
                .texture
                .asset_id(),
            Some(BASES[0])
        );
    }
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern2");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "14.000 coins");
    assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "[Grade 5]");

    let width = |quad: &UiQuad| quad.rect[2] - quad.rect[0];
    let back =
        |front: &mut FrontRuntime, index| grid_picture(front, &format!("img_pattern_back{index}")).unwrap();
    let full = width(&back(&mut front, 0));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base1");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "No cloak selected");
    assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "");
    let first = back(&mut front, 0);
    assert_eq!(first.texture.asset_id(), Some(BASES[0]));
    assert!(width(&first) < full);
    assert_eq!(width(&back(&mut front, 1)), full);
    assert_eq!(back(&mut front, 2).texture.asset_id(), Some(BASES[0]));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern0");
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base2");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "No cloak selected");
    for _ in 0..6 {
        clock.run(&mut front);
    }
    let first = back(&mut front, 0);
    assert_eq!(first.texture.asset_id(), Some(BASES[1]));
    assert!(width(&first) < full);
    assert_eq!(back(&mut front, 1).texture.asset_id(), Some(BASES[0]));
    for _ in 0..18 {
        clock.run(&mut front);
    }
    assert_eq!(width(&back(&mut front, 0)), full);
    assert!(width(&back(&mut front, 1)) < full);
    assert_eq!(back(&mut front, 1).texture.asset_id(), Some(BASES[1]));
    assert_eq!(back(&mut front, 2).texture.asset_id(), Some(BASES[0]));
    for _ in 0..30 {
        clock.run(&mut front);
    }
    assert!(grid_picture(&mut front, "img_pattern2").is_none());
    assert!(grid_picture(&mut front, "img_pattern_back2").is_none());
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern2");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert!(front.ui.messages.focused().is_none());
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern1");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "55 points");
    assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "[Grade 2]");
    click(&mut front, &mut clock, CLOAK_SHOP, "area_current");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "Current cloak");
    assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "[Grade 3]");
    assert!(requests(&recording).is_empty());
}

#[test]
fn t_blc_07_cloak_confirmations_use_selection_colour_and_clan_authority() {
    let fixture = source("", None, true).with("texture/picker.ktx2", picker());
    for (duty, current, dye, tint_points, question, approved) in [
        (1, false, false, Some(15), "Buy Scout for 10.000 coins", true),
        (
            1,
            false,
            true,
            Some(15),
            "Buy Scout for 10.000 coins and 15 points",
            true,
        ),
        (1, true, true, Some(15), "Repaint for 15 points", true),
        (
            2,
            false,
            true,
            Some(15),
            "Buy Scout for 10.000 coins and 15 points",
            false,
        ),
        (1, false, false, None, "Buy Scout for 10.000 coins", true),
    ] {
        let buy = C::CloakBuy {
            npc: NPC,
            cloak: if current { 12 } else { 10 },
            colour: if dye { 0x123456 } else { 0 },
        };
        let script = WorldScript::new(OWN)
            .on_send(
                World::Emote { action: 77 },
                [(0, grid_clan(duty)), (0, grid_offers(tint_points))],
            )
            .on_send(
                buy.clone(),
                [(
                    0,
                    S::CloakResult {
                        cloak: if current { 12 } else { 10 },
                        code: WkcCode::Ok,
                    },
                )],
            );
        let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_grid_designs);
        push(&mut front, &mut clock, 77);
        click(&mut front, &mut clock, "cloak_list", "btn_mantle");
        // WKC-108 (Q-2149): in grid mode the palette opens with the shop, `tint_points` or not.
        assert!(shown(&front, CLOAK_PALETTE));
        if !current {
            click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
            click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern0");
        }
        if dye {
            let [l, t, r, b] = node(window(&front, CLOAK_PALETTE), "img_palette").rect;
            click_at(
                &mut front,
                &mut clock,
                CursorPosition {
                    x: f64::from(l) * 0.25 + f64::from(r) * 0.75,
                    y: f64::from(t + b) * 0.5,
                },
            );
        }
        click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
        assert_eq!(front.ui.messages.focused().unwrap().request().text, question);
        box_answer(&mut front, &mut clock, BoxAnswer::No);
        assert!(requests(&recording).is_empty());
        assert!(shown(&front, CLOAK_SHOP));
        click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
        assert_eq!(front.ui.messages.focused().unwrap().request().text, question);
        box_answer(&mut front, &mut clock, BoxAnswer::Yes);
        if approved {
            assert_eq!(requests(&recording), [buy]);
            assert!(!shown(&front, CLOAK_SHOP));
            assert!(!shown(&front, CLOAK_PALETTE));
            assert!(
                front
                    .hud()
                    .unwrap()
                    .lines()
                    .iter()
                    .any(|line| line.text == "Cloak purchased")
            );
        } else {
            assert!(requests(&recording).is_empty());
            assert!(shown(&front, CLOAK_SHOP));
            assert!(shown(&front, CLOAK_PALETTE));
            assert!(
                front
                    .hud()
                    .unwrap()
                    .lines()
                    .iter()
                    .any(|line| line.text == "Chief only")
            );
        }
    }
}

fn grid_clan_cloak(cloak: u16) -> S {
    let mut event = grid_clan(1);
    if let S::EntitySocial { social, .. } = &mut event {
        social.clan.as_mut().unwrap().cloak = cloak;
    }
    event
}

/// Whether the control's rect carries WKC-110's selection outline (`wkc.cloak.select_colour`, default 0xff00ff00).
fn outlined(front: &mut FrontRuntime, path: &str) -> bool {
    let [left, top, right, _] = node(window(front, CLOAK_SHOP), path)
        .rect
        .map(|value| value as f32);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    draw.quads.iter().any(|quad| {
        matches!(quad.texture, cs_ui::draw::UiTexture::Solid)
            && quad.colour == 0xff00ff00
            && quad.rect == [left, top, right, top + 1.0]
    })
}

/// The cloak the shop's model wears: (model, base, blend, colour).
fn worn(front: &FrontRuntime) -> Option<(u32, Option<String>, Option<String>, u32)> {
    let cloak = front.cloak_character_preview().unwrap().dressing.cloak?;
    Some((
        cloak.model,
        cloak.material.base,
        cloak.material.blend,
        cloak.material.colour,
    ))
}

fn pick_colour(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    let [l, t, r, b] = node(window(front, CLOAK_PALETTE), "img_palette").rect;
    click_at(
        front,
        clock,
        CursorPosition {
            x: f64::from(l) * 0.25 + f64::from(r) * 0.75,
            y: f64::from(t + b) * 0.5,
        },
    );
}

fn grid_cloak(id: u16) -> (u32, Option<String>, Option<String>) {
    let (_, base, pattern) = CLOAK_GRID.into_iter().find(|(cloak, _, _)| *cloak == id).unwrap();
    (
        u32::from(id),
        BASES.get(base).map(|base| (*base).to_owned()),
        PATTERNS.get(pattern).unwrap().map(str::to_owned),
    )
}

// WKC-110 (Q-2147, Q-2148): when the shop shows, the first base backs the pattern cells, the first pattern is
// selected and outlined, and the current cell is the selection and outlined, with no base cell outlined. Without a
// current cloak the cell is still the selection, empty: its pictures and area hide, `text_price` shows
// `wkc.cloak.none`, and Buy shows the repaint box whose Yes sends nothing.
#[test]
fn t_wkc_110_cloak_shop_opens_on_the_current_cell_the_first_base_and_the_first_pattern() {
    let fixture = source("", None, true).with("texture/picker.ktx2", picker());
    for current in [true, false] {
        let script = WorldScript::new(OWN).on_send(
            World::Emote { action: 77 },
            [
                (0, grid_clan_cloak(if current { 12 } else { 0 })),
                (0, grid_offers(Some(15))),
            ],
        );
        let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_grid_designs);
        push(&mut front, &mut clock, 77);
        click(&mut front, &mut clock, "cloak_list", "btn_mantle");
        assert!(shown(&front, CLOAK_SHOP));
        // Base 0 has a row for every pattern (10, 13 and 14), so every pattern cell shows over its back.
        for (index, pattern) in PATTERNS.into_iter().enumerate() {
            assert_eq!(
                grid_picture(&mut front, &format!("img_pattern_back{index}"))
                    .unwrap()
                    .texture
                    .asset_id(),
                Some(BASES[0])
            );
            assert_eq!(
                grid_picture(&mut front, &format!("img_pattern{index}"))
                    .as_ref()
                    .and_then(|quad| quad.texture.asset_id()),
                pattern
            );
            assert_eq!(outlined(&mut front, &format!("img_pattern{index}")), index == 0);
        }
        for index in 0..BASES.len() {
            assert!(!outlined(&mut front, &format!("img_base{index}")), "base {index}");
        }
        assert!(outlined(&mut front, "img_current"));
        for path in ["img_current", "img_current_back", "area_current"] {
            assert_eq!(node(window(&front, CLOAK_SHOP), path).hidden, !current, "{path}");
        }
        if current {
            assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "Current cloak");
            assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "[Grade 3]");
            let (model, base, blend) = grid_cloak(12);
            assert_eq!(worn(&front), Some((model, base, blend, 0x1999bb)));
        } else {
            assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "No cloak selected");
            assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "");
            assert_eq!(worn(&front), None);
            click(&mut front, &mut clock, CLOAK_SHOP, "area_current");
            assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "No cloak selected");
            assert!(outlined(&mut front, "img_current"));
            click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
            assert_eq!(
                front.ui.messages.focused().unwrap().request().text,
                "Repaint for 15 points"
            );
            box_answer(&mut front, &mut clock, BoxAnswer::Yes);
            assert!(front.ui.messages.focused().is_none());
            assert!(requests(&recording).is_empty());
            assert!(shown(&front, CLOAK_SHOP));
        }
    }
}

// WKC-110 (Q-2147): a pattern pressed while the current cloak is selected is previewed with the selected base and
// outlined, but the current cloak stays selected, so Buy still repaints it. The texts show the previewed row, and a
// press on `area_current` ends the preview, keeping the selected pattern (Q-2159).
#[test]
fn t_wkc_110_cloak_pattern_previews_while_the_current_cloak_stays_selected() {
    let fixture = source("", None, true).with("texture/picker.ktx2", picker());
    let repaint = C::CloakBuy {
        npc: NPC,
        cloak: 12,
        colour: 0,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            World::Emote { action: 77 },
            [(0, grid_clan(1)), (0, grid_offers(Some(15)))],
        )
        .on_send(
            repaint.clone(),
            [(
                0,
                S::CloakResult {
                    cloak: 12,
                    code: WkcCode::Ok,
                },
            )],
        );
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_grid_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern2");
    let (model, base, blend) = grid_cloak(14);
    assert_eq!(worn(&front), Some((model, base, blend, 0)));
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "14.000 coins");
    assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "[Grade 5]");
    assert!(outlined(&mut front, "img_pattern2"));
    assert!(!outlined(&mut front, "img_pattern0"));
    assert!(outlined(&mut front, "img_current"));
    assert!(!outlined(&mut front, "img_base0"));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_current");
    let (model, base, blend) = grid_cloak(12);
    assert_eq!(worn(&front), Some((model, base, blend, 0x1999bb)));
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "Current cloak");
    assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "[Grade 3]");
    assert!(outlined(&mut front, "img_pattern2"));
    assert!(outlined(&mut front, "img_current"));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern1");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "13.000 coins");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Repaint for 15 points"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&recording), [repaint]);
}

// WKC-110 (Q-2147, Q-2159): choosing a base, the selected one included, takes the selection off the current cloak,
// moves the outline from the current cell to the base and resets the colour to none; the selected pattern is kept,
// so the selection is the row of (new base, that pattern), or nothing when there is none.
#[test]
fn t_wkc_110_cloak_base_takes_the_selection_off_the_current_cloak_and_resets_the_colour() {
    let fixture = source("", None, true).with("texture/picker.ktx2", picker());
    let script = WorldScript::new(OWN).on_send(
        World::Emote { action: 77 },
        [(0, grid_clan(1)), (0, grid_offers(Some(15)))],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_grid_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    pick_colour(&mut front, &mut clock);
    assert_eq!(worn(&front).map(|(.., colour)| colour), Some(0x123456));
    // The selected base with the opening pattern 0: row 10.
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "10.000 coins");
    let (model, base, blend) = grid_cloak(10);
    assert_eq!(worn(&front), Some((model, base, blend, 0)));
    assert!(!outlined(&mut front, "img_current"));
    assert!(outlined(&mut front, "img_base0"));
    assert!(outlined(&mut front, "img_pattern0"));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern2");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "14.000 coins");
    // Base 1 has no row with pattern 2: nothing is selected.
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base1");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "No cloak selected");
    assert_eq!(text(&front, CLOAK_SHOP, "text_grade"), "");
    assert_eq!(worn(&front), None);
    assert!(outlined(&mut front, "img_base1"));
    assert!(!outlined(&mut front, "img_base0"));
    // Pattern 2 is still the selected one: base 2 with it is row 12.
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base2");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "12.000 coins");
    let (model, base, blend) = grid_cloak(12);
    assert_eq!(worn(&front), Some((model, base, blend, 0)));
    pick_colour(&mut front, &mut clock);
    assert_eq!(worn(&front).map(|(.., colour)| colour), Some(0x123456));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    let (model, base, blend) = grid_cloak(14);
    assert_eq!(worn(&front), Some((model, base, blend, 0)));
    assert!(outlined(&mut front, "img_base0"));
    assert!(outlined(&mut front, "img_pattern2"));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 14.000 coins"
    );
    assert!(requests(&recording).is_empty());
}

// WKC-108, WKC-110 (Q-2149): in grid mode the palette opens with the shop without `tint_points`; a colour can be
// picked and tints the preview, but Yes refuses it with `wkc.cloak.tint_refused`, sends nothing and resets it.
#[test]
fn t_wkc_110_cloak_grid_palette_opens_without_tint_points_and_yes_refuses_the_colour() {
    let fixture = source("", None, true).with("texture/picker.ktx2", picker());
    let buy = C::CloakBuy {
        npc: NPC,
        cloak: 10,
        colour: 0,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            World::Emote { action: 77 },
            [(0, grid_clan(1)), (0, grid_offers(None))],
        )
        .on_send(
            buy.clone(),
            [(
                0,
                S::CloakResult {
                    cloak: 10,
                    code: WkcCode::Ok,
                },
            )],
        );
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_grid_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(shown(&front, CLOAK_PALETTE));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern0");
    pick_colour(&mut front, &mut clock);
    assert_eq!(worn(&front).map(|(.., colour)| colour), Some(0x123456));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 10.000 coins and  points"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Tint refused"
    );
    assert!(requests(&recording).is_empty());
    assert_eq!(worn(&front).map(|(.., colour)| colour), Some(0));
    box_answer(&mut front, &mut clock, BoxAnswer::Ok);
    // The refusal keeps the shop, its palette and the selection: only `CloakResult` closes them.
    assert!(shown(&front, CLOAK_SHOP));
    assert!(shown(&front, CLOAK_PALETTE));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 10.000 coins"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&recording), [buy]);
}

/// A left press as a capture replays it (REF-018): the cursor moves and the button goes down in one frame, and the
/// button comes up in the next.
fn replay_click(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition) {
    let button = |state| InputEvent::MouseButton {
        button: MouseButton::Left,
        state,
        position,
        synthetic: false,
    };
    front.queue_input(InputEvent::CursorMoved(position));
    front.queue_input(button(ButtonState::Pressed));
    clock.run(front);
    front.queue_input(button(ButtonState::Released));
    clock.run(front);
    clock.run(front);
}

/// [`replay_click`] at the centre of a control.
fn replay_control(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, control: &str) {
    let [l, t, r, b] = node(window(front, name), control).rect;
    replay_click(
        front,
        clock,
        CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        },
    );
}

/// A press at `from` held while the cursor moves by `by`, then released, each step a frame.
fn replay_drag(front: &mut FrontRuntime, clock: &mut FrameLoop, from: CursorPosition, [dx, dy]: [f64; 2]) {
    let to = CursorPosition {
        x: from.x + dx,
        y: from.y + dy,
    };
    let button = |state, position| InputEvent::MouseButton {
        button: MouseButton::Left,
        state,
        position,
        synthetic: false,
    };
    front.queue_input(InputEvent::CursorMoved(from));
    front.queue_input(button(ButtonState::Pressed, from));
    clock.run(front);
    front.queue_input(InputEvent::CursorMoved(to));
    clock.run(front);
    front.queue_input(button(ButtonState::Released, to));
    clock.run(front);
    clock.run(front);
}

/// A capture's `move` step (REF-018) to the centre of a control: one frame with the cursor's move alone.
fn replay_move(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, control: &str) {
    let [l, t, r, b] = node(window(front, name), control).rect;
    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }));
    clock.run(front);
}

/// The palette layout as a package brings it: a root window holding frame images and `img_palette`, then an unnamed
/// area over the picture, drawn after it, and an unnamed text below it; the strip at the bottom is the drag area.
fn packaged_palette() -> String {
    let mut layout = String::from(
        "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,278,309]\n\
         drag=[0,270,278,309]\n",
    );
    for (name, rect, extra) in [
        ("", "[0,0,278,309]", "kind='image'"),
        (
            "img_palette",
            "[11,11,266,266]",
            "kind='image'\ntexture='texture/picker.ktx2'\nuv=[0,0,2,1]",
        ),
        ("", "[0,0,278,11]", "kind='image'"),
        ("", "[11,11,267,267]", "kind='area'\narea_kind='group'"),
        ("", "[11,280,267,294]", "kind='text'\nfont={role='ui',size=12}"),
    ] {
        writeln!(
            &mut layout,
            "[[root.children]]\nid='{name}'\nrect={rect}\n{extra}"
        )
        .unwrap();
    }
    layout
}

// WKC-108 (Q-2149, Q-2497): the shop's own opening shows `cloak_palette` beside it, and a press on `img_palette`
// takes the texel under the pointer, although the package's layout draws an unnamed area over the picture after it.
// The presses come as a capture replays them, the cursor moving in the press's own frame, after presses on the
// shop's base and pattern cells. A second press takes the texel under it, and the palette's drag strip still moves
// the palette and takes no colour. Without `tint_points`, Buy and Yes then show `wkc.cloak.tint_refused`, send
// nothing, reset the colour and keep the shop and its palette.
#[test]
fn wkc_108_a_press_on_the_packaged_picker_takes_its_texel_and_yes_refuses_it() {
    let case = "an unnamed area over the picture";
    let fixture = source("", None, true)
        .with("texture/picker.ktx2", picker())
        .with("ui/war_test/cloak_palette.cslayout", packaged_palette());
    let script = WorldScript::new(OWN).on_send(
        World::Emote { action: 77 },
        [(0, grid_clan(1)), (0, grid_offers(None))],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_grid_designs);
    let colour = |front: &FrontRuntime| worn(front).map(|(.., colour)| colour);
    push(&mut front, &mut clock, 77);
    replay_control(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(shown(&front, CLOAK_SHOP), "{case}");
    assert!(shown(&front, CLOAK_PALETTE), "{case}");
    let [_, shop_top, shop_right, _] = window(&front, CLOAK_SHOP).rect();
    let [left, top, right, bottom] = window(&front, CLOAK_PALETTE).rect();
    assert_eq!(
        [left, top],
        [shop_right, shop_top],
        "{case}: the palette opens beside the shop"
    );
    replay_control(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    replay_control(&mut front, &mut clock, CLOAK_SHOP, "area_pattern0");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "10.000 coins", "{case}");
    assert_eq!(colour(&front), Some(0), "{case}");
    let [l, t, r, b] = node(window(&front, CLOAK_PALETTE), "img_palette").rect;
    let at = |fraction: f64| CursorPosition {
        x: f64::from(l) + f64::from(r - l) * fraction,
        y: f64::from(t + b) / 2.0,
    };
    replay_click(&mut front, &mut clock, at(0.75));
    assert_eq!(
        colour(&front),
        Some(0x12_34_56),
        "{case}: the press takes the texel"
    );
    replay_click(&mut front, &mut clock, at(0.25));
    assert_eq!(
        colour(&front),
        Some(0x91_82_73),
        "{case}: a second press takes its own"
    );
    replay_click(&mut front, &mut clock, at(0.75));
    assert_eq!(colour(&front), Some(0x12_34_56), "{case}");
    let strip = CursorPosition {
        x: f64::from(left + right) / 2.0,
        y: f64::from(bottom) - 5.0,
    };
    replay_drag(&mut front, &mut clock, strip, [12.0, 7.0]);
    assert_eq!(
        window(&front, CLOAK_PALETTE).rect(),
        [left + 12, top + 7, right + 12, bottom + 7],
        "{case}: the drag strip moves the palette"
    );
    assert_eq!(
        colour(&front),
        Some(0x12_34_56),
        "{case}: the drag takes no colour"
    );
    // UIS-020: the window the cursor held last frame uses the mouse, so the cursor reaches the shop first.
    replay_move(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    replay_control(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 10.000 coins and  points",
        "{case}"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Tint refused",
        "{case}"
    );
    assert!(requests(&recording).is_empty(), "{case}");
    assert_eq!(colour(&front), Some(0), "{case}: the refusal resets the colour");
    box_answer(&mut front, &mut clock, BoxAnswer::Ok);
    assert!(requests(&recording).is_empty(), "{case}");
    assert!(shown(&front, CLOAK_SHOP), "{case}");
    assert!(shown(&front, CLOAK_PALETTE), "{case}");
}

/// WKC-108A (Q-2422): with `edit_r`, `edit_g`, `edit_b` and `apply`, the entries take digits only, at most three;
/// `apply` takes them as the colour (more than 255 as 255, empty as 0), and a click on `img_palette` fills them.
#[test]
fn wkc_108a_q2422_palette_entries_take_a_colour_by_numbers() {
    let palette = format!(
        "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,240,44]\n{}[[root.children]]\nid='apply'\nrect=[0,22,57,42]\nkind='button'\n",
        layout("img_palette edit_r edit_g edit_b")
    );
    let fixture = source("", None, true)
        .with("texture/picker.ktx2", picker())
        .with("ui/war_test/cloak_palette.cslayout", palette);
    let script = WorldScript::new(OWN).on_send(
        World::Emote { action: 77 },
        [(0, grid_clan(1)), (0, grid_offers(None))],
    );
    let (mut front, mut clock, _recording) = movement_session_from(script, &fixture, add_grid_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(shown(&front, CLOAK_PALETTE));
    assert!(front.hud().unwrap().m12_control(CLOAK_PALETTE, "apply").is_some());
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern0");
    let entries = |front: &FrontRuntime| {
        ["edit_r", "edit_g", "edit_b"].map(|entry| text(front, CLOAK_PALETTE, entry).to_owned())
    };
    let colour = |front: &FrontRuntime| worn(front).map(|(.., colour)| colour);
    assert_eq!(entries(&front), ["", "", ""]);
    for (entry, typed) in [("edit_r", "1a2b9"), ("edit_g", "300")] {
        click(&mut front, &mut clock, CLOAK_PALETTE, entry);
        type_text(&mut front, &mut clock, typed);
    }
    assert_eq!(entries(&front), ["129", "300", ""]);
    assert_eq!(colour(&front), Some(0));
    click(&mut front, &mut clock, CLOAK_PALETTE, "apply");
    assert_eq!(colour(&front), Some(0x81_ff_00));
    // Q-2497: the entries then show the numbers used.
    assert_eq!(entries(&front), ["129", "255", "0"]);
    pick_colour(&mut front, &mut clock);
    assert_eq!(entries(&front), ["18", "52", "86"]);
    assert_eq!(colour(&front), Some(0x12_34_56));
    click(&mut front, &mut clock, CLOAK_PALETTE, "apply");
    assert_eq!(colour(&front), Some(0x12_34_56));
}

/// The palette layout of WKC-108A: the picker, the three entries and `apply`.
fn number_palette() -> String {
    format!(
        "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,240,44]\n{}[[root.children]]\nid='apply'\nrect=[0,22,57,42]\nkind='button'\n",
        layout("img_palette edit_r edit_g edit_b")
    )
}

/// Empties an entry of the palette with End and Backspace and types `typed` into it.
fn retype(front: &mut FrontRuntime, clock: &mut FrameLoop, entry: &str, typed: &str) {
    click(front, clock, CLOAK_PALETTE, entry);
    named(front, clock, KeyCode::End, NamedKey::End);
    for _ in 0..3 {
        named(front, clock, KeyCode::Backspace, NamedKey::Backspace);
    }
    if !typed.is_empty() {
        type_text(front, clock, typed);
    }
    assert_eq!(text(front, CLOAK_PALETTE, entry), typed);
}

/// WKC-108A (Q-2497): `apply` with all three entries 0 takes no colour (0 means "no colour"): it shows
/// `wkc.cloak.black_refused` in an `ok` box (no box while unset) and the colour chosen before stays. Three empty
/// entries are 0, 0, 0; 0, 0, 1 is taken. After `apply` the entries show the numbers used: 255 for more, 0 for empty.
#[test]
fn wkc_108a_q2497_apply_refuses_black_and_shows_the_numbers_used() {
    for refusal in [true, false] {
        let mut fixture = source("", None, true)
            .with("texture/picker.ktx2", picker())
            .with("ui/war_test/cloak_palette.cslayout", number_palette());
        if refusal {
            let profile = "profile/wkc.toml";
            let config = String::from_utf8(fixture.read(profile, 32768).unwrap()).unwrap();
            fixture.insert(
                profile,
                config.replace("mode='grid'", "mode='grid'\nblack_refused='war_test.black'"),
            );
            let strings = "strings/en/war_test.toml";
            let text = String::from_utf8(fixture.read(strings, 32768).unwrap()).unwrap();
            fixture.insert(
                strings,
                format!("{text}\n\"war_test.black\"=\"Black is no colour\"\n"),
            );
        }
        let script = WorldScript::new(OWN).on_send(
            World::Emote { action: 77 },
            [(0, grid_clan(1)), (0, grid_offers(None))],
        );
        let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_grid_designs);
        push(&mut front, &mut clock, 77);
        click(&mut front, &mut clock, "cloak_list", "btn_mantle");
        click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
        click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern0");
        let entries = |front: &FrontRuntime| {
            ["edit_r", "edit_g", "edit_b"].map(|entry| text(front, CLOAK_PALETTE, entry).to_owned())
        };
        let colour = |front: &FrontRuntime| worn(front).map(|(.., colour)| colour);
        let refused = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
            if refusal {
                assert_eq!(
                    front.ui.messages.focused().unwrap().request().text,
                    "Black is no colour"
                );
                box_answer(front, clock, BoxAnswer::Ok);
            }
            assert!(front.ui.messages.focused().is_none(), "refusal {refusal}");
        };
        assert_eq!(entries(&front), ["", "", ""]);
        click(&mut front, &mut clock, CLOAK_PALETTE, "apply");
        refused(&mut front, &mut clock);
        assert_eq!(entries(&front), ["0", "0", "0"]);
        assert_eq!(colour(&front), Some(0));
        retype(&mut front, &mut clock, "edit_b", "1");
        click(&mut front, &mut clock, CLOAK_PALETTE, "apply");
        assert!(front.ui.messages.focused().is_none());
        assert_eq!(colour(&front), Some(0x00_00_01));
        assert_eq!(entries(&front), ["0", "0", "1"]);
        retype(&mut front, &mut clock, "edit_r", "300");
        assert_eq!(entries(&front), ["300", "0", "1"]);
        click(&mut front, &mut clock, CLOAK_PALETTE, "apply");
        assert_eq!(colour(&front), Some(0xff_00_01));
        assert_eq!(entries(&front), ["255", "0", "1"]);
        retype(&mut front, &mut clock, "edit_r", "0");
        retype(&mut front, &mut clock, "edit_b", "");
        click(&mut front, &mut clock, CLOAK_PALETTE, "apply");
        refused(&mut front, &mut clock);
        assert_eq!(entries(&front), ["0", "0", "0"]);
        assert_eq!(colour(&front), Some(0xff_00_01), "refusal {refusal}");
        assert!(requests(&recording).is_empty());
    }
}

/// WKC-110 (Q-2499): the bases of the paged shop and its patterns' blend textures.
const PAGED_BASES: [&str; 2] = ["texture/base-p.ktx2", "texture/base-q.ktx2"];
const PAGED_CELLS: usize = 6;

fn paged_pattern(pattern: usize) -> String {
    format!("texture/blend-{pattern:02}.ktx2")
}

/// 17 patterns on the first base (rows 10 to 26) and the first six of them on the second (rows 40 to 45).
fn paged_rows() -> impl Iterator<Item = (u16, usize, usize)> {
    (0..17_u16)
        .map(|pattern| (10 + pattern, 0, usize::from(pattern)))
        .chain((0..6_u16).map(|pattern| (40 + pattern, 1, usize::from(pattern))))
}

fn add_paged_designs(content: &mut crate::FrontContent) {
    let mut rows = String::new();
    for (id, base, pattern) in paged_rows() {
        writeln!(
            rows,
            "[[row]]\nid={id}\nlabel='war_test.design'\nplug_model={id}\ntexture='{}'\nblend_texture='{}'",
            PAGED_BASES.get(base).unwrap(),
            paged_pattern(pattern)
        )
        .unwrap();
    }
    table(content, "clan_cloaks", &rows);
}

fn paged_offers() -> S {
    S::CloakList {
        npc: NPC,
        tint_points: Some(15),
        cloaks: paged_rows()
            .map(|(cloak, _, _)| CloakOffer {
                cloak,
                price: u64::from(cloak) * 1000,
                clan_points: 0,
            })
            .collect(),
    }
}

/// A grid cloak shop with two base cells and six pattern cells, and `text_pattern_page`; with `buttons`, also
/// `btn_pattern_prev` and `btn_pattern_next`.
fn paged_shop(buttons: bool) -> String {
    let mut controls = String::from(
        "btn_base_prev btn_base_next text_base_page img_current img_current_back area_current area_char btn_turn_left btn_turn_right text_price text_grade btn_buy btn_close area_base0 img_base0 area_base1 img_base1 text_pattern_page",
    );
    if buttons {
        controls.push_str(" btn_pattern_prev btn_pattern_next");
    }
    for n in 0..PAGED_CELLS {
        write!(controls, " area_pattern{n} img_pattern{n} img_pattern_back{n}").unwrap();
    }
    format!(
        "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[100,40,338,300]\n{}",
        layout(&controls)
    )
}

fn paged_session(buttons: bool) -> (FrontRuntime, FrameLoop, WorldRecording) {
    let fixture = source("", None, true)
        .with("texture/picker.ktx2", picker())
        .with("ui/war_test/cloak_shop.cslayout", paged_shop(buttons));
    let script = WorldScript::new(OWN).on_send(
        World::Emote { action: 77 },
        [(0, grid_clan_cloak(0)), (0, paged_offers())],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, add_paged_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(shown(&front, CLOAK_SHOP));
    (front, clock, recording)
}

/// The blend textures the six pattern cells show, none for a hidden cell.
fn shown_patterns(front: &mut FrontRuntime) -> Vec<Option<String>> {
    (0..PAGED_CELLS)
        .map(|cell| {
            grid_picture(front, &format!("img_pattern{cell}"))
                .and_then(|quad| quad.texture.asset_id().map(str::to_owned))
        })
        .collect()
}

/// The pattern cells' textures for the patterns `from` onwards, the cells past the last pattern empty.
fn patterns_from(from: usize, last: usize) -> Vec<Option<String>> {
    (from..from + PAGED_CELLS)
        .map(|pattern| (pattern <= last).then(|| paged_pattern(pattern)))
        .collect()
}

/// WKC-110 (Q-2499): with `btn_pattern_prev` and `btn_pattern_next`, the patterns page by the number of cells, without
/// wrapping, up to the page of the last pattern with a row for the selected base: 17 patterns over six cells are three
/// pages, a base with six patterns one. `text_pattern_page` shows the page + 1. Choosing a base shows the first page;
/// the selected pattern stays selected on another page, without an outline, and buying sends its row.
#[test]
fn wkc_110_q2499_pattern_pages_turn_by_the_cells_and_keep_the_selected_pattern() {
    let buy = C::CloakBuy {
        npc: NPC,
        cloak: 23,
        colour: 0,
    };
    let (mut front, mut clock, recording) = paged_session(true);
    let page = |front: &FrontRuntime| text(front, CLOAK_SHOP, "text_pattern_page").to_owned();
    assert_eq!(page(&front), "1");
    assert_eq!(shown_patterns(&mut front), patterns_from(0, 16));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(page(&front), "2");
    assert_eq!(shown_patterns(&mut front), patterns_from(6, 16));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(page(&front), "3");
    assert_eq!(shown_patterns(&mut front), patterns_from(12, 16));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(page(&front), "3", "no wrapping past the last page");
    // The second base has six patterns: one page, shown from the first.
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base1");
    assert_eq!(page(&front), "1");
    assert_eq!(shown_patterns(&mut front), patterns_from(0, 5));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(page(&front), "1");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "40.000 coins");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_prev");
    assert_eq!(page(&front), "1", "no wrapping before the first page");
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    assert_eq!(page(&front), "1");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(page(&front), "3");
    // Pattern 13 in the second cell of the third page: row 23.
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern1");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "23.000 coins");
    assert!(outlined(&mut front, "img_pattern1"));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_prev");
    assert_eq!(page(&front), "2");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "23.000 coins");
    for cell in 0..PAGED_CELLS {
        assert!(
            !outlined(&mut front, &format!("img_pattern{cell}")),
            "cell {cell}"
        );
    }
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_prev");
    assert_eq!(page(&front), "1");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 23.000 coins"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&recording), [buy]);
}

/// WKC-110 (Q-2499): without the pattern page buttons the patterns use one page, as before: patterns past the cells
/// are not offered and `text_pattern_page` is not written.
#[test]
fn wkc_110_q2499_without_the_page_buttons_the_patterns_use_one_page() {
    let buy = C::CloakBuy {
        npc: NPC,
        cloak: 15,
        colour: 0,
    };
    let (mut front, mut clock, recording) = paged_session(false);
    assert_eq!(shown_patterns(&mut front), patterns_from(0, 16));
    assert_eq!(text(&front, CLOAK_SHOP, "text_pattern_page"), "");
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    assert_eq!(shown_patterns(&mut front), patterns_from(0, 16));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern5");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "15.000 coins");
    assert!(outlined(&mut front, "img_pattern5"));
    assert_eq!(text(&front, CLOAK_SHOP, "text_pattern_page"), "");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 15.000 coins"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&recording), [buy]);
}

/// WAR-106 (Q-2524): a full list of 498 designs over 30 bases and 17 patterns. Row `pattern × 30 + base` (cloak id
/// 100 more) is that base with that pattern; the 17th pattern (16) has rows for the first 18 bases only, rows 480 to
/// 497. Every base's patterns from the ninth on lie past row 256.
const FULL_BASES: u16 = 30;
const FULL_ROWS: usize = 498;

fn full_base(base: u16) -> String {
    format!("texture/base-{base:02}.ktx2")
}

/// The full list's (cloak id, base, pattern), in row order.
fn full_rows() -> Vec<(u16, u16, u16)> {
    let rows: Vec<_> = (0..17_u16)
        .flat_map(|pattern| (0..FULL_BASES).map(move |base| (pattern, base)))
        .filter(|&(pattern, base)| pattern < 16 || base < 18)
        .map(|(pattern, base)| (100 + pattern * FULL_BASES + base, base, pattern))
        .collect();
    assert_eq!(rows.len(), FULL_ROWS);
    rows
}

fn add_full_designs(content: &mut crate::FrontContent) {
    let mut rows = String::new();
    for (id, base, pattern) in full_rows() {
        writeln!(
            rows,
            "[[row]]\nid={id}\nlabel='war_test.design'\nplug_model={id}\ntexture='{}'\nblend_texture='{}'",
            full_base(base),
            paged_pattern(usize::from(pattern))
        )
        .unwrap();
    }
    table(content, "clan_cloaks", &rows);
}

/// The full list as a TOML fixture, priced at the cloak id × 1,000: the `CloakList` answers an interaction with the
/// NPC. Emote 77 makes the player the chief of a clan without a cloak.
fn full_list_script() -> WorldScript {
    let mut cloaks = String::new();
    for (cloak, _, _) in full_rows() {
        write!(
            cloaks,
            "{{cloak={cloak},price={},clan_points=0}},",
            u64::from(cloak) * 1000
        )
        .unwrap();
    }
    WorldScript::parse(&format!(
        "entity={OWN}\n[[replies]]\nrequest={{type='interact',target={NPC}}}\nmessages=[{{tick=0,message={{type='cloak_list',npc={NPC},tint_points=15,cloaks=[{cloaks}]}}}}]"
    ))
    .unwrap()
    .on_send(World::Emote { action: 77 }, [(0, grid_clan_cloak(0))])
}

/// The paged grid shop (two base cells, six pattern cells, the pattern page buttons) opened on the full list.
fn full_list_session() -> (FrontRuntime, FrameLoop, WorldRecording) {
    let fixture = source("", None, true)
        .with("texture/picker.ktx2", picker())
        .with("ui/war_test/cloak_shop.cslayout", paged_shop(true));
    let (mut front, mut clock, recording) =
        movement_session_from(full_list_script(), &fixture, add_full_designs);
    push(&mut front, &mut clock, 77);
    front.send_world(World::Interact { target: NPC }).unwrap();
    clock.run(&mut front);
    assert!(shown(&front, "cloak_list"));
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(shown(&front, CLOAK_SHOP));
    (front, clock, recording)
}

/// WKC-110, WAR-106 (Q-2524, Q-2499): in the full list of 498 designs, the first base has 17 patterns, most of them
/// past row 256. Over six cells they are three pattern pages, each of which can be turned to, and the 17th pattern
/// (the fifth cell of the third page, row 480) is bought.
#[test]
fn wkc_110_q2524_a_base_with_17_patterns_in_a_full_list_pages_and_buys_its_last() {
    let buy = C::CloakBuy {
        npc: NPC,
        cloak: 580,
        colour: 0,
    };
    let (mut front, mut clock, recording) = full_list_session();
    let page = |front: &FrontRuntime| text(front, CLOAK_SHOP, "text_pattern_page").to_owned();
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base0");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "100.000 coins");
    assert_eq!(page(&front), "1");
    assert_eq!(shown_patterns(&mut front), patterns_from(0, 16));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(page(&front), "2");
    assert_eq!(shown_patterns(&mut front), patterns_from(6, 16));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(page(&front), "3");
    assert_eq!(shown_patterns(&mut front), patterns_from(12, 16));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(page(&front), "3", "no page past the 17th pattern");
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern4");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "580.000 coins");
    assert!(outlined(&mut front, "img_pattern4"));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 580.000 coins"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&recording), [buy]);
}

/// WAR-106 (Q-2524): every base of the full list can be reached: the 30 bases page two at a time up to page 15, the
/// last base (first used by row 29) shows its 16 patterns, and the list's last row (497, the 18th base with the 17th
/// pattern) is bought.
#[test]
fn wkc_110_q2524_designs_past_row_256_can_be_reached_and_bought() {
    let buy = C::CloakBuy {
        npc: NPC,
        cloak: 597,
        colour: 0,
    };
    let (mut front, mut clock, recording) = full_list_session();
    let base_page = |front: &FrontRuntime| text(front, CLOAK_SHOP, "text_base_page").to_owned();
    let base_picture = |front: &mut FrontRuntime, cell: &str| {
        grid_picture(front, cell).and_then(|quad| quad.texture.asset_id().map(str::to_owned))
    };
    assert_eq!(base_page(&front), "1");
    for _ in 0..14 {
        click(&mut front, &mut clock, CLOAK_SHOP, "btn_base_next");
    }
    assert_eq!(base_page(&front), "15");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_base_next");
    assert_eq!(base_page(&front), "15", "no page past the 30th base");
    assert_eq!(base_picture(&mut front, "img_base0"), Some(full_base(28)));
    assert_eq!(base_picture(&mut front, "img_base1"), Some(full_base(29)));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base1");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(text(&front, CLOAK_SHOP, "text_pattern_page"), "3");
    assert_eq!(shown_patterns(&mut front), patterns_from(12, 15));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern3");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "579.000 coins");
    for _ in 0..6 {
        click(&mut front, &mut clock, CLOAK_SHOP, "btn_base_prev");
    }
    assert_eq!(base_page(&front), "9");
    assert_eq!(base_picture(&mut front, "img_base1"), Some(full_base(17)));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_base1");
    assert_eq!(text(&front, CLOAK_SHOP, "text_pattern_page"), "1");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_pattern_next");
    assert_eq!(shown_patterns(&mut front), patterns_from(12, 16));
    click(&mut front, &mut clock, CLOAK_SHOP, "area_pattern4");
    assert_eq!(text(&front, CLOAK_SHOP, "text_price"), "597.000 coins");
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 597.000 coins"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&recording), [buy]);
}

#[test]
fn t_wkc_08_cloak_row_swatches_toggle_and_absent_tint_sends_zero() {
    let fixture = source("", None, false)
        .with(
            cs_profile::MANIFEST_ID,
            "name='cloak-tints'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','wkc','social']",
        )
        .with(
            "profile/social.toml",
            "[clans]\ncloak_palette=[0x123456,0x654321]",
        );
    let buy = C::CloakBuy {
        npc: NPC,
        cloak: 5,
        colour: 0,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            World::Emote { action: 77 },
            [(0, clan_duty(2)), (0, cloak_list(Some(15)))],
        )
        .on_send(
            World::Emote { action: 78 },
            [(0, clan_duty(1)), (0, cloak_list(None))],
        )
        .on_send(
            buy.clone(),
            [(
                0,
                S::CloakResult {
                    cloak: 5,
                    code: WkcCode::Ok,
                },
            )],
        );
    let (mut front, mut clock, record) = movement_session_from(script, &fixture, add_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(!shown(&front, "cloak_palette"));
    for pressed in [true, false, true] {
        click(&mut front, &mut clock, "cloak_shop", "btn_colour0");
        let ControlState::Button(button) = &node(window(&front, "cloak_shop"), "btn_colour0").control else {
            panic!("palette button")
        };
        assert_eq!(button.checked(), pressed);
    }
    click(&mut front, &mut clock, "cloak_shop", "btn_next");
    assert_eq!(text(&front, "cloak_shop", "text_page"), "2");
    click(&mut front, &mut clock, "cloak_shop", "btn_prev");
    click(&mut front, &mut clock, "cloak_shop", "btn_cloak0");
    // WKC-109 list mode (Q-1550): `wkc.cloak.grade` wraps CSC-014's grade line.
    assert_eq!(text(&front, "cloak_shop", "text_grade"), "[Grade 5]");
    click(&mut front, &mut clock, "cloak_shop", "btn_buy");
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Buy Scout for 77.000 coins"
    );
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Chief only")
    );
    assert!(requests(&record).is_empty());

    push(&mut front, &mut clock, 78);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(node(window(&front, "cloak_shop"), "btn_colour0").hidden);
    assert!(!shown(&front, "cloak_palette"));
    click(&mut front, &mut clock, "cloak_shop", "btn_colour0");
    click(&mut front, &mut clock, "cloak_shop", "btn_cloak0");
    click(&mut front, &mut clock, "cloak_shop", "btn_buy");
    box_answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_eq!(requests(&record), [buy]);
}

#[test]
fn t_wkc_08_catapult_power_starts_full_and_follows_form_lifecycle() {
    let form = |form| S::EntityLooks {
        id: OWN,
        appearance: vec![],
        equipment: vec![],
        form,
        wear: None,
    };
    let script = open(form(5), WorldScript::new(OWN))
        .on_send(World::Emote { action: 78 }, [(0, form(0))])
        .on_send(World::Emote { action: 79 }, [(0, form(5))])
        .on_send(
            World::Emote { action: 80 },
            [(
                0,
                S::Death {
                    id: OWN,
                    killer: None,
                },
            )],
        );
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |content| {
        table(
            content,
            "skills",
            "[[row]]\nid=24\nname='war_test.design'\nforms=[5]\naim='self'\naffects='self'\nrange_mode='unlimited'\n",
        );
    });
    push(&mut front, &mut clock, 77);
    let window_rect = window(&front, "catapult").rect();
    assert_eq!(window_rect[1], 80);
    assert!(node(window(&front, "catapult"), "scroll_bar/right").hidden);
    let read_slider = |front: &FrontRuntime| {
        let ControlState::Slider(slider) = &node(window(front, "catapult"), "scroll_bar/slider").control
        else {
            panic!("catapult slider")
        };
        slider.value()
    };
    assert_eq!(read_slider(&front), 100);
    let id = front.ui.windows.named_window("catapult").unwrap();
    front.ui.windows.focus(id);
    named(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(shown(&front, "catapult"));
    let [l, t, _, b] = node(window(&front, "catapult"), "scroll_bar/slider").rect;
    click_at(
        &mut front,
        &mut clock,
        CursorPosition {
            x: f64::from(l) + 20.0,
            y: f64::from(t + b) / 2.0,
        },
    );
    let power = read_slider(&front);
    assert!(power < 100);
    front.request_cast(24, None);
    clock.run(&mut front);
    assert!(record.requests().iter().any(|row| matches!(row.request, WorldRequest::World(World::SkillCast { skill: 24, power: Some(value), .. }) if i32::from(value) == power)));
    push(&mut front, &mut clock, 78);
    assert!(!shown(&front, "catapult"));
    push(&mut front, &mut clock, 79);
    assert_eq!(read_slider(&front), 100);
    push(&mut front, &mut clock, 80);
    assert!(!shown(&front, "catapult"));
}

#[test]
fn t_wkc_08_schedule_and_defender_lists_use_wire_order_and_clear_on_refresh() {
    let schedule = siege(SiegeOp::Schedule, None, None);
    let defenders = siege(SiegeOp::Defenders, None, None);
    let challengers = siege(SiegeOp::Challengers, None, None);
    let schedule_rows = S::SiegeReply {
        op: SiegeOp::Schedule,
        code: WkcCode::Ok,
        castle: 3,
        clans: vec![],
        applicants: 0,
        chosen: 0,
        fee: None,
        schedule: vec![
            SiegeSchedule {
                kind: SiegeScheduleKind::Siege,
                weekday: 1,
                minute: 600,
            },
            SiegeSchedule {
                kind: SiegeScheduleKind::RegisterFrom,
                weekday: 0,
                minute: 1,
            },
        ],
        rates: vec![],
        collected: None,
        own_listed: false,
    };
    let script = open(siege_open(SiegeWindow::Guard, None), WorldScript::new(OWN))
        .on_send(schedule.clone(), [(0, schedule_rows)])
        .on_send(schedule.clone(), [(0, siege_reply(SiegeOp::Schedule))])
        .on_send(
            World::Emote { action: 78 },
            [(0, siege_open(SiegeWindow::Guard, None))],
        )
        .on_send(challengers.clone(), [(0, siege_reply(SiegeOp::Challengers))])
        .on_send(defenders.clone(), [(0, siege_reply(SiegeOp::Defenders))])
        .on_send(defenders.clone(), [(0, siege_reply(SiegeOp::Defenders))])
        .on_send(challengers.clone(), [(0, siege_reply(SiegeOp::Challengers))]);
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "castle_guard", "btn_schedule");
    fn rows(front: &FrontRuntime, control: &str) -> Vec<String> {
        let ControlState::List(list) = &node(window(front, "siege_schedule"), control).control else {
            panic!("schedule list")
        };
        list.rows().iter().map(|row| row.text.clone()).collect()
    }
    assert_eq!(rows(&front, "list_day"), ["Monday", "Sunday"]);
    assert_eq!(rows(&front, "list_time"), ["10:00", "00:01"]);
    click(&mut front, &mut clock, "siege_schedule", "btn_refresh");
    assert!(rows(&front, "list_time").is_empty());
    click(&mut front, &mut clock, "siege_schedule", "btn_ok");
    push(&mut front, &mut clock, 78);
    click(&mut front, &mut clock, "castle_guard", "btn_request");
    click(&mut front, &mut clock, "siege_applicants", "btn_castlekeep");
    assert!(shown(&front, "siege_defenders"));
    click(&mut front, &mut clock, "siege_defenders", "btn_refresh");
    click(&mut front, &mut clock, "siege_defenders", "btn_application");
    assert!(shown(&front, "siege_applicants"));
    click(&mut front, &mut clock, "siege_applicants", "btn_close");
    assert_eq!(
        requests(&record),
        [
            schedule.clone(),
            schedule,
            challengers.clone(),
            defenders.clone(),
            defenders,
            challengers
        ]
    );
}

#[test]
fn t_wkc_08_castle_owner_uses_the_zone_emblem_slot_and_symbol_cache() {
    let owner = ClanTag {
        clan: 88,
        name: "Scouts".into(),
        symbol: 3,
    };
    let source = source("", None, false)
        .with(cs_profile::MANIFEST_ID, "name='castle-flags'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','wkc','war','social']")
        .with("profile/war.toml", "[[castle]]\nid=3\nname='war_test.siege'\nwar=2\nchallengers=3\ntowns=[[14]]")
        .with("profile/social.toml", "[clans.symbol]\nplaceholder='texture/emblem.ktx2'")
        .with("texture/emblem.ktx2", picker());
    let mut profile = String::from_utf8(
        cs_profile::ProfileSource::read(&source, "profile/wkc.toml", cs_profile::MAX_FILE_BYTES).unwrap(),
    )
    .unwrap();
    profile = profile.replace("[wkc.siege]\n", "[wkc.siege]\nflag_slot=7\n");
    let source = source.with("profile/wkc.toml", profile);
    let script = open(
        S::CastleOwner {
            castle: 3,
            owner: Some(owner),
        },
        WorldScript::new(OWN),
    )
    .on_send(
        World::Emote { action: 78 },
        [(
            0,
            S::CastleOwner {
                castle: 3,
                owner: None,
            },
        )],
    );
    let (mut front, mut clock, record) = movement_session_from(script, &source, |_| {});
    assert_eq!(front.world_player().unwrap().zone, 14);
    push(&mut front, &mut clock, 77);
    let emblems = front.world_flag_emblems();
    assert!(emblems.contains(&(
        7.try_into().unwrap(),
        cs_world::zone::Emblem::Texture("texture/emblem.ktx2".into())
    )));
    for _ in 0..30 {
        clock.run(&mut front);
    }
    assert!(record.requests().iter().any(|row| matches!(&row.request,
        WorldRequest::M11(cs_client::session::m11::ClientMessage::SymbolRequest { clans })
        if clans.contains(&88))));
    push(&mut front, &mut clock, 78);
    assert!(
        front
            .world_flag_emblems()
            .contains(&(7.try_into().unwrap(), cs_world::zone::Emblem::Hidden))
    );
}

#[test]
fn t_wkc_01_ruler_results_resolve_code_other_and_unknown() {
    let fixture = source(
        r#"
[wkc.codes.RulerCommandResult.prize]
ok={text='war_test.ok',show='info'}
other={text='war_test.status',show='ruler_box'}
"#,
        None,
        false,
    );
    let mut profile = String::from_utf8(
        cs_profile::ProfileSource::read(&fixture, "profile/wkc.toml", cs_profile::MAX_FILE_BYTES).unwrap(),
    )
    .unwrap();
    profile = profile.replace("[wkc]\n", "[wkc]\nunknown_result='war_test.status'\n");
    let fixture = fixture.with("profile/wkc.toml", profile);
    let result = |command, code| S::RulerCommandResult { command, code };
    let fallback_codes = [
        "not_allowed",
        "not_open",
        "wrong_zone",
        "not_found",
        "offline",
        "dead",
        "other_nation",
        "not_leader",
        "not_member",
        "busy",
        "already",
        "full",
        "level",
        "not_enough_money",
        "not_enough_treasury",
        "money_limit",
        "too_long",
        "invalid",
        "no_space",
        "limit",
        "declined",
        "cancelled",
        "not_nominee",
        "not_ruler",
        "not_senator",
        "too_soon",
        "no_ruler",
        "in_progress",
        "not_in_progress",
        "password",
        "not_ready",
        "in_party",
        "nothing",
        "unavailable",
        "not_enough_points",
        "failed",
    ];
    let actions = (100u16..).zip(fallback_codes);
    let script = actions.clone().fold(
        open(result(RulerCommand::Prize, WkcCode::Ok), WorldScript::new(OWN)).on_send(
            World::Emote { action: 79 },
            [(0, result(RulerCommand::CoinEvent, WkcCode::Unknown(250)))],
        ),
        |script, (action, name)| {
            let code = toml::Value::String(name.into()).try_into::<WkcCode>().unwrap();
            script.on_send(World::Emote { action }, [(0, result(RulerCommand::Prize, code))])
        },
    );
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, |_| {});
    push(&mut front, &mut clock, 77);
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Approve")
    );
    for (action, name) in actions {
        push(&mut front, &mut clock, action);
        assert_eq!(
            text(&front, "ruler_box", "text_msg"),
            format!("Impeachment status {name}")
        );
        click(&mut front, &mut clock, "ruler_box", "btn_ok");
    }
    push(&mut front, &mut clock, 79);
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "Impeachment status 250"
    );
}

#[test]
fn t_wkc_01_moving_closes_the_pending_guard_and_ignores_its_late_reply() {
    let request = siege(SiegeOp::Challengers, None, None);
    let script = open(siege_open(SiegeWindow::Guard, None), WorldScript::new(OWN))
        .on_send(request.clone(), [(12, siege_reply(SiegeOp::Challengers))]);
    let (mut front, mut clock, record) = movement_session_from(script, &source("", None, false), |_| {});
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "castle_guard", "btn_request");
    assert!(shown(&front, "castle_guard"));
    front.ui.windows.player_moved();
    for _ in 0..14 {
        clock.run(&mut front);
    }
    assert!(!shown(&front, "castle_guard"));
    assert!(!shown(&front, "siege_applicants"));
    assert_eq!(requests(&record), [request]);
    assert_eq!(
        record
            .requests()
            .iter()
            .filter(|row| matches!(
                row.request,
                WorldRequest::World(World::NpcWindowClose {
                    npc: NPC,
                    window: cs_client::session::messages::NpcWindow::War,
                    ..
                })
            ))
            .count(),
        1,
    );
}

#[test]
fn t_wkc_110_cloak_turn_controls_wrap_and_leave_inventory_turn_alone() {
    use cs_formats::layout::registry::ASSET_ID;
    use cs_platform::input::{WheelSource, WheelSteps};

    let mut fixture = source("", None, true).with("texture/picker.ktx2", picker());
    let config = String::from_utf8(fixture.read("profile/wkc.toml", 32768).unwrap()).unwrap();
    fixture.insert(
        "profile/wkc.toml",
        config.replace("mode='grid'", "mode='grid'\nturn_start=-175"),
    );
    let registry = String::from_utf8(fixture.read(ASSET_ID, 32768).unwrap()).unwrap();
    let mut registry: toml::Table = registry.parse().unwrap();
    registry.insert(
        "inventory".into(),
        toml::Value::Table(toml::Table::from_iter([(
            "layout".into(),
            "ui/war_test/inventory.cslayout".into(),
        )])),
    );
    fixture.insert(ASSET_ID, toml::to_string(&registry).unwrap());
    fixture.insert(
        "ui/war_test/inventory.cslayout",
        format!(
            "format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,70,70]\n{}",
            layout("area_char")
        ),
    );

    let script = WorldScript::new(OWN).on_send(
        World::Emote { action: 77 },
        [(0, grid_clan(1)), (0, grid_offers(Some(15)))],
    );
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, add_grid_designs);
    let inventory = front.ui.windows.named_window("inventory").unwrap();
    front.ui.windows.show(inventory, true);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    let assert_angles = |front: &FrontRuntime, cloak| {
        let angle = front.cloak_character_preview().unwrap().angle.to_degrees();
        assert!((angle - cloak as f32).abs() < 0.001, "{angle} != {cloak}");
        let inventory = front.inventory_character_preview().unwrap().angle.to_degrees();
        assert!((inventory + 20.0).abs() < 0.001);
    };
    assert_angles(&front, -175);
    assert!(shown(&front, "cloak_palette"));
    click(&mut front, &mut clock, CLOAK_SHOP, "btn_turn_left");
    assert_angles(&front, 175);
    assert_eq!(
        front.ui.windows.focused_target(),
        front.ui.windows.named_window(CLOAK_SHOP)
    );
    named(&mut front, &mut clock, KeyCode::ArrowRight, NamedKey::ArrowRight);
    assert_angles(&front, -175);
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: 1.0,
        source: WheelSource::Lines,
    }));
    clock.run(&mut front);
    assert_angles(&front, 175);
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: -1.0,
        source: WheelSource::Lines,
    }));
    clock.run(&mut front);
    assert_angles(&front, -175);
}

// WKC-110, LAY-002, Q-1646: the cloak window's character model shows exactly over `area_char`, at that area's place
// in the layout's drawing order: a layout control before the area draws under it, one after the area draws over it,
// and the cloak pictures (run-time icons, UIS-065) still draw after every layout control.
#[test]
fn t_wkc_110_cloak_model_keeps_its_area_and_place_in_the_drawing_order() {
    use cs_client::items::preview::CLOAK_TEXTURE;
    const BACK: &str = "texture/fixture-cloak-back.ktx2";
    const FRAME: &str = "texture/fixture-cloak-frame.ktx2";
    let controls = "btn_base_prev btn_base_next text_base_page img_current img_current_back area_current area_char btn_turn_left btn_turn_right text_price text_grade btn_buy btn_close area_base0 img_base0 area_pattern0 img_pattern0 img_pattern_back0 btn_colour0 btn_colour1 area_base1 img_base1 area_base2 img_base2 area_pattern1 img_pattern1 img_pattern_back1 area_pattern2 img_pattern2 img_pattern_back2";
    let image = |id: &str, rect: [i32; 4], texture: &str| {
        format!("[[root.children]]\nid='{id}'\nrect={rect:?}\nkind='image'\ntexture='{texture}'\n")
    };
    // The window's backing comes first; a frame placed over the model's area comes after the area.
    let nodes = layout(controls).replacen(
        "[[root.children]]\nid='area_char'",
        &format!(
            "{}[[root.children]]\nid='area_char'",
            image("img_back", [0, 0, 238, 196], BACK)
        ),
        1,
    ) + &image("img_frame", [110, 15, 180, 50], FRAME);
    let mut fixture = source("", None, true).with("texture/picker.ktx2", picker());
    fixture.insert(
        "ui/war_test/cloak_shop.cslayout",
        format!("format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[200,100,438,296]\n{nodes}"),
    );
    let script = WorldScript::new(OWN).on_send(
        World::Emote { action: 77 },
        [(0, grid_clan(1)), (0, grid_offers(Some(15)))],
    );
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, add_grid_designs);
    push(&mut front, &mut clock, 77);
    click(&mut front, &mut clock, "cloak_list", "btn_mantle");
    assert!(shown(&front, CLOAK_SHOP));
    let area = node(window(&front, CLOAK_SHOP), "area_char").rect;
    assert_eq!(
        front.cloak_character_preview().map(|request| request.rect),
        Some(area)
    );
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let models: Vec<_> = (0..draw.quads.len())
        .filter(|&index| draw.quads[index].texture.asset_id() == Some(CLOAK_TEXTURE))
        .collect();
    let [model] = models[..] else {
        panic!("one model quad, not {models:?}");
    };
    // The model is shown whole over its area and nowhere else.
    assert_eq!(draw.quads[model].rect, area.map(|n| n as f32));
    assert_eq!(draw.quads[model].uv, [0.0, 0.0, 1.0, 1.0]);
    let index = |asset: &str| {
        draw.quads
            .iter()
            .position(|quad| quad.texture.asset_id() == Some(asset))
            .unwrap_or_else(|| panic!("no {asset} quad"))
    };
    assert!(index(BACK) < model);
    assert!(model < index(FRAME));
    let picture = draw
        .quads
        .iter()
        .position(|quad| {
            quad.texture
                .asset_id()
                .is_some_and(|id| id.starts_with("texture/base-"))
        })
        .expect("a cloak picture");
    assert!(index(FRAME) < picture);
}

// WKC-140: a citizen's treasury keeps `btn_close` (and its label) while the ruler-only buttons hide, and the siege
// list's nation column shows each row's own nation rather than the first row's.
#[test]
fn t_wkc_140_citizen_treasury_keeps_close_and_siege_rows_show_their_own_nation() {
    let challengers = siege(SiegeOp::Challengers, None, None);
    let clan = |clan: u16, name: &str, nation| SiegeClan {
        clan: ClanTag {
            clan: u32::from(clan),
            name: name.into(),
            symbol: 0,
        },
        nation,
        members: clan,
    };
    let script = open(ruler(RulerWindow::Treasury, false), WorldScript::new(OWN))
        .on_send(
            World::Emote { action: 78 },
            [(0, siege_open(SiegeWindow::Guard, None))],
        )
        .on_send(
            challengers,
            [(
                0,
                S::SiegeReply {
                    op: SiegeOp::Challengers,
                    code: WkcCode::Ok,
                    castle: 3,
                    clans: vec![clan(4, "Scouts", 2), clan(5, "Riders", 1), clan(6, "Guides", 2)],
                    applicants: 3,
                    chosen: 0,
                    fee: None,
                    schedule: vec![],
                    rates: vec![],
                    collected: None,
                    own_listed: false,
                },
            )],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source("", None, false), |content| {
        table(
            content,
            "nations",
            "[[row]]\nid=1\nname='war_test.ruler'\nselect_scene='profile/front/scenes/one.toml'\n\
             [[row]]\nid=2\nname='war_test.citizen'\nselect_scene='profile/front/scenes/two.toml'",
        );
    });
    push(&mut front, &mut clock, 77);
    assert_eq!(text(&front, "treasury", "str_notice"), "Citizen");
    let treasury = window(&front, "treasury");
    for control in ["btn_close", "str_close"] {
        assert!(!node(treasury, control).hidden, "{control}");
    }
    for control in [
        "btn_checktax",
        "btn_taxchange",
        "btn_taxcollection",
        "btn_tribute",
        "btn_introduce",
    ] {
        assert!(node(treasury, control).hidden, "{control}");
    }
    click(&mut front, &mut clock, "treasury", "btn_close");
    assert!(!shown(&front, "treasury"));

    push(&mut front, &mut clock, 78);
    click(&mut front, &mut clock, "castle_guard", "btn_request");
    let rows = |control| {
        let ControlState::List(list) = &node(window(&front, "siege_applicants"), control).control else {
            panic!("{control} list")
        };
        list.rows().iter().map(|row| row.text.clone()).collect::<Vec<_>>()
    };
    assert_eq!(rows("list_nation"), ["Citizen", "Ruler", "Citizen"]);
    assert_eq!(rows("list_knights"), ["Scouts", "Riders", "Guides"]);
    assert_eq!(rows("list_number"), ["4", "5", "6"]);
}
