//! Event wars, reports and questions on the running server (specs/4A WAR-080, WAR-086,
//! WAR-087). The war clock is the harness's storage clock; the war tick runs when a test calls it.

use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};
use cs_storage::WarPhase;

use super::war_life::{gm_seen, is_notice, next, stored, war_seconds};
use super::*;

/// A character of `nation` at (4, 4) of `zone` with `level` and `hp`.
async fn person(
    world: &World,
    name: &str,
    nation: u8,
    zone: u16,
    level: u16,
    hp: u32,
    gm: GmLevel,
) -> CharId {
    let id = world
        .player(Seed {
            nation,
            zone,
            hp,
            gm,
            ..Seed::new(name).at(4.0, 4.0)
        })
        .await;
    let mut state = world.saved(id).await;
    state.level = level;
    world
        .storage()
        .save_character_state(id, state)
        .unwrap()
        .await
        .unwrap();
    id
}

async fn join(bot: &mut Bot, war: u16, join: bool, code: p::WkcCode, joined: bool) {
    bot.send(C::EventJoin(p::EventJoin { war, join })).unwrap();
    let S::EventJoinResult(result) = next(bot, |m| matches!(m, S::EventJoinResult(_))).await else {
        unreachable!()
    };
    assert_eq!(
        (result.war, result.code, result.joined),
        (war, code, joined),
        "{war} {join}"
    );
}

/// WAR-080: `EventJoin` on a `joinable` event war: refused before it opens, for an unknown or
/// unjoinable war, past `cap` × nations, below `min_level`, for another nation and for the dead;
/// leaving always answers. The `gather` step moves the joined players into the war's zone, and
/// `event marks` sends the rule's marks to the caller and the joined players.
#[tokio::test]
async fn war_080_event_join_refusals_gather_and_marks() {
    use p::WkcCode::*;
    let _timed = Timed::start("war_080_join");
    let wars = r#"
[[war]]
id = 7
name = "war.event"
kind = "event"
zones = [2]
nations = [1]
min_level = 2
cap = 2
joinable = true
steps = [{at = 3, action = "gather"}]

[[war]]
id = 8
name = "war.battle"
zones = [2]
"#;
    let marks = "return {\n  event_marks = function(war)\n    return { npcs = {war.id + 40}, player = war.id + 50 }\n  end\n}\n";
    let content = Content::new()
        .part("war", wars)
        .file("profile/rules/marks.luau", marks);
    let world = World::start(content).await;
    let admin = person(&world, "Admin", 1, 2, 2, 100, GmLevel::Administrator).await;
    let mut ids = Vec::new();
    for (name, nation, level, hp) in [
        ("First", 1, 2, 100),
        ("Second", 1, 2, 100),
        ("Third", 1, 2, 100),
        ("Low", 1, 1, 100),
        ("Enemy", 2, 2, 100),
        ("Ghost", 1, 2, 0),
    ] {
        ids.push(person(&world, name, nation, 1, level, hp, GmLevel::Player).await);
    }
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let mut bots = Vec::new();
    for (name, id) in ["First", "Second", "Third", "Low", "Enemy", "Ghost"]
        .into_iter()
        .zip(&ids)
    {
        bots.push(world.join(name, *id).await);
    }
    let [
        (a, _, _),
        (b, b_entity, _),
        (c, _, _),
        (low, _, _),
        (enemy, _, _),
        (ghost, _, _),
    ] = &mut bots[..]
    else {
        unreachable!()
    };
    join(a, 7, true, NotOpen, false).await;
    join(a, 9, true, NotFound, false).await;
    join(a, 8, true, NotAllowed, false).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    join(a, 7, true, Ok, true).await;
    join(a, 7, true, Already, true).await;
    join(b, 7, true, Ok, true).await;
    join(c, 7, true, Full, false).await;
    join(b, 7, false, Ok, false).await;
    join(low, 7, true, Level, false).await;
    join(enemy, 7, true, NotAllowed, false).await;
    join(ghost, 7, true, Dead, false).await;
    join(ghost, 7, false, Ok, false).await;
    let (marked, _) = gm_seen(&mut gm, gm_entity, "event marks 7").await;
    assert!(marked.ok, "{marked:?}");

    // At 3 s the gather step brings First (joined) into zone 2; Second left and stays.
    war_seconds(&world, 3).await;
    let S::ZoneChange(change) = next(a, |m| matches!(m, S::ZoneChange(_))).await else {
        unreachable!()
    };
    assert_eq!(change.zone, 2);
    a.zone_ready(2).await.unwrap();
    let stayed = zone_barrier(b, *b_entity).await;
    assert!(
        !stayed.iter().any(|m| matches!(m, S::ZoneChange(_))),
        "{stayed:?}"
    );
    gm.gm_command("event marks 7").unwrap();
    for bot in [&mut gm, a] {
        let S::EventMarks(marks) = next(bot, |m| matches!(m, S::EventMarks(_))).await else {
            unreachable!()
        };
        assert_eq!(
            (marks.war, marks.npcs.as_slice(), marks.player),
            (7, &[47][..], Some(57))
        );
    }
    drop((gm, bots));
    world.end().await;
}

/// WAR-080: an open `event` war without `joinable` takes no `EventJoin`: `not_allowed`.
#[tokio::test]
async fn war_080_an_event_war_without_joinable_refuses_to_join() {
    let _timed = Timed::start("war_080_not_joinable");
    let wars = "[[war]]\nid = 7\nname = \"war.event\"\nkind = \"event\"\nzones = [2]\nnations = [1]\n";
    let world = World::start(Content::new().part("war", wars)).await;
    let admin = person(&world, "Admin", 1, 2, 2, 100, GmLevel::Administrator).await;
    let player = person(&world, "Player", 1, 1, 2, 100, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    assert_eq!(stored(&world, 7).await.state, WarPhase::Open);
    let (mut bot, _, _) = world.join("Player", player).await;
    join(&mut bot, 7, true, p::WkcCode::NotAllowed, false).await;
    drop((gm, bot));
    world.end().await;
}

/// WAR-080: `steps` run timed from the opening with the `closing` actions; `end` in a step closes
/// the war early: the remaining closing steps run at once without their announcements, and the
/// rewards of both the step and the closing reach the online player.
#[tokio::test]
async fn war_080_event_steps_reward_and_end_early_without_announcements() {
    let _timed = Timed::start("war_080_steps");
    let wars = r#"
[[war]]
id = 7
name = "war.event"
kind = "event"
zones = [2]
nations = [1]
close_on_victory = false
reward_online = true
steps = [
    {at = 1, action = "announce", text = "war.test.opened"},
    {at = 1, action = "rewards"},
    {at = 2, action = "end"},
]
closing = [
    {at = 10, action = "announce", text = "war.test.draw"},
    {at = 20, action = "despawn"},
    {at = 20, action = "rewards"},
    {at = 30, action = "end"},
]
"#;
    let content = Content::new().part("war", wars).file(
        "profile/rules/event_reward.luau",
        "return {\n  war_reward = function() return {points = 0, money = 7, items = {}} end,\n}\n",
    );
    let world = World::start(content).await;
    let admin = person(&world, "Admin", 1, 2, 1, 100, GmLevel::Administrator).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    war_seconds(&world, 1).await;
    next(&mut gm, |m| is_notice(m, "war.test.opened")).await;
    war_seconds(&world, 1).await;
    let seen = zone_barrier(&mut gm, gm_entity).await;
    assert!(
        seen.iter()
            .any(|m| matches!(m, S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Closed)),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|m| is_notice(m, "war.test.draw")), "{seen:?}");
    let row = stored(&world, 7).await;
    assert_eq!((row.state, row.next_step), (WarPhase::Closed, 4));
    assert!(row.progress.early_end);
    assert_eq!(world.saved(admin).await.money, 14);
    // `war end` on an open war closes it too.
    let (reopened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(reopened.ok, "{reopened:?}");
    let (ended, _) = gm_seen(&mut gm, gm_entity, "war end 7").await;
    assert!(ended.ok, "{ended:?}");
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closed);
    drop(gm);
    world.end().await;
}

async fn report(bot: &mut Bot, name: &str, charge: &str, code: p::WkcCode) {
    bot.send(C::Report(p::Report {
        name: name.into(),
        charge: charge.into(),
    }))
    .unwrap();
    let S::ReportResult(reply) = next(bot, |m| matches!(m, S::ReportResult(_))).await else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{name} {charge:?}");
}

async fn reports(bot: &mut Bot, page: u16, code: p::WkcCode) -> Vec<p::ReportRow> {
    bot.send(C::ReportListRequest(p::ReportListRequest { page }))
        .unwrap();
    let S::ReportList(list) = next(bot, |m| matches!(m, S::ReportList(_))).await else {
        unreachable!()
    };
    assert_eq!((list.page, list.code), (page, code));
    list.rows
}

async fn vote(bot: &mut Bot, report: u32, vote: p::ReportVoteKind, code: p::WkcCode) {
    bot.send(C::ReportVote(p::ReportVote { report, vote })).unwrap();
    let S::ReportVoteResult(reply) = next(bot, |m| matches!(m, S::ReportVoteResult(_))).await else {
        unreachable!()
    };
    assert_eq!((reply.report, reply.code), (report, code), "{vote:?}");
}

fn flagged(id: EntityId, on: bool) -> impl Fn(&S) -> bool {
    move |m| {
        matches!(m, S::EntityStanding(standing)
            if standing.id == id && (standing.standing.flags & 1 != 0) == on)
    }
}

/// WAR-086: a report needs an online player of the same nation and a clean charge of 1 to 30
/// bytes, once per reporter and target; the target gets `Reported`. Only authorities (the rule
/// `report_authority`) list and vote; `consents` consents flag the target (`EntityStanding`
/// to the viewers, stored), the reporter may cancel, and the flag ends after `flag_days`.
#[tokio::test]
async fn war_086_reports_list_votes_flag_durably_and_expire() {
    use p::{ReportVoteKind as Vote, WkcCode as Code};
    let _timed = Timed::start("war_086");
    let authority = r#"return {
  report_authority = function(character)
    if character.name == "FirstGm" then return "invalid" end
    return character.name == "SecondGm" or character.name == "Enemy"
  end
}
"#;
    let content = Content::new()
        .part("war", "[report]\nconsents = 2\nflag_days = 1\nkeep_days = 2\n")
        .file("tables/chat_filter.toml", "[[row]]\nword = 'forbidden'\n")
        .file("profile/rules/report_authority.luau", authority);
    let world = World::start_restartable(content, |config| config.limits.rate_chat_burst = 64).await;
    let a = person(&world, "Alice", 1, 1, 1, 100, GmLevel::Player).await;
    let b = person(&world, "Bobby", 1, 1, 1, 100, GmLevel::Player).await;
    let e = person(&world, "Enemy", 2, 1, 1, 100, GmLevel::Player).await;
    let c = person(&world, "FirstGm", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let d = person(&world, "SecondGm", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let (mut alice, _, _) = world.join("Alice", a).await;
    let (mut bobby, target, _) = world.join("Bobby", b).await;
    let (mut first, _, _) = world.join("FirstGm", c).await;
    let (mut second, _, _) = world.join("SecondGm", d).await;
    let (mut enemy, _, _) = world.join("Enemy", e).await;
    report(&mut alice, "Missing", "missing", Code::NotFound).await;
    report(&mut alice, "Enemy", "foreign", Code::OtherNation).await;
    report(&mut alice, "Bobby", " ", Code::Invalid).await;
    report(&mut alice, "Bobby", &"x".repeat(31), Code::TooLong).await;
    report(&mut alice, "Bobby", "FOR BIDDEN", Code::Invalid).await;
    report(&mut alice, "Bobby", "  repeated disruption  ", Code::Ok).await;
    let S::Reported(reported) = next(&mut bobby, |m| matches!(m, S::Reported(_))).await else {
        unreachable!()
    };
    assert_eq!(reported.charge, "repeated disruption");
    report(&mut alice, "Bobby", "second filing", Code::Already).await;
    assert!(reports(&mut alice, 1, Code::NotAllowed).await.is_empty());
    assert_eq!(reports(&mut enemy, 1, Code::Ok).await.len(), 1);
    assert!(reports(&mut first, 0, Code::Invalid).await.is_empty());
    assert!(reports(&mut first, 1001, Code::Invalid).await.is_empty());
    let rows = reports(&mut first, 1, Code::Ok).await;
    let [row] = rows.as_slice() else {
        panic!("expected one report, found {rows:?}");
    };
    let id = row.report;
    assert_eq!(
        (&*row.name, &*row.reporter, row.consents, row.objections),
        ("Bobby", "Alice", 0, 0)
    );
    vote(&mut alice, id, Vote::Consent, Code::NotAllowed).await;
    vote(&mut bobby, id, Vote::Cancel, Code::NotAllowed).await;
    vote(&mut first, u32::MAX, Vote::Consent, Code::NotFound).await;
    vote(&mut first, id, Vote::Consent, Code::Ok).await;
    vote(&mut first, id, Vote::Object, Code::Already).await;
    vote(&mut enemy, id, Vote::Object, Code::Ok).await;
    vote(&mut second, id, Vote::Consent, Code::Ok).await;
    next(&mut alice, flagged(target, true)).await;
    next(&mut bobby, flagged(target, true)).await;
    vote(&mut alice, id, Vote::Cancel, Code::Ok).await;
    assert!(reports(&mut first, 1, Code::Ok).await.is_empty());
    report(&mut alice, "Bobby", "after cancellation", Code::Already).await;
    drop((alice, bobby, first, second, enemy));

    let world = world.restart().await;
    assert_eq!(world.saved(b).await.standing.standing_flags & 1, 1);
    let (mut bobby, entity, _) = world.join("Bobby", b).await;
    war_seconds(&world, 86_400).await;
    next(&mut bobby, flagged(entity, false)).await;
    assert_eq!(world.saved(b).await.standing.standing_flags & 1, 0);
    drop(bobby);
    world.end().await;
}

/// WAR-086 (Q-2533): the target's `Reported` names the reporter and carries the stored report's
/// date, the one `ReportList` shows for that report: the second it was filed, since 1970, on the
/// war clock. A test world's war clock stands at the wall clock's second when the world started,
/// so the window opens before the start.
#[tokio::test]
async fn war_086_reported_names_the_reporter_and_the_stored_date() {
    let unix_seconds = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs())
    };
    let _timed = Timed::start("war_086_reported");
    let before = unix_seconds();
    let world = World::start(Content::new()).await;
    let a = person(&world, "Alice", 1, 1, 1, 100, GmLevel::Player).await;
    let b = person(&world, "Bobby", 1, 1, 1, 100, GmLevel::Player).await;
    let g = person(&world, "Warden", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let (mut alice, _, _) = world.join("Alice", a).await;
    let (mut bobby, _, _) = world.join("Bobby", b).await;
    let (mut warden, _, _) = world.join("Warden", g).await;
    report(&mut alice, "Bobby", "spams the market", p::WkcCode::Ok).await;
    let filed = before..=unix_seconds();
    let S::Reported(reported) = next(&mut bobby, |m| matches!(m, S::Reported(_))).await else {
        unreachable!()
    };
    let rows = reports(&mut warden, 1, p::WkcCode::Ok).await;
    let [row] = rows.as_slice() else {
        panic!("expected one report, found {rows:?}");
    };
    assert_eq!(
        reported,
        p::Reported {
            reporter: "Alice".into(),
            charge: "spams the market".into(),
            date: row.date,
        }
    );
    assert!(
        filed.contains(&reported.date),
        "filed at {filed:?}, dated {}",
        reported.date
    );
    drop((alice, bobby, warden));
    world.end().await;
}

fn question(bot: &Bot, op: p::QuestionOp, name: Option<&str>, text: Option<&str>) {
    bot.send(C::Question(p::Question {
        op,
        name: name.map(str::to_owned),
        text: text.map(str::to_owned),
        count: None,
        code: None,
    }))
    .unwrap();
}

async fn question_reply(bot: &mut Bot, op: p::QuestionOp) -> p::Question {
    let S::Question(question) = next(bot, |m| matches!(m, S::Question(_))).await else {
        unreachable!()
    };
    assert_eq!(question.op, op);
    question
}

/// WAR-087: only a GM asks (`not_allowed`), an online player of that name (`not_found`,
/// `offline`) with a clean text; the player gets `asked` and its answer goes back as `answered`;
/// a GM detains only after an answer (`nothing` before), which moves the player to
/// `question.detain`, stores it and counts it in `status`, and a restart keeps the detention
/// until `release`. The `answer_seconds` timeout is
/// [`war_087_an_unanswered_question_times_out_on_the_war_clock`].
#[tokio::test]
async fn war_087_questions_answers_and_durable_detention() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let _timed = Timed::start("war_087");
    let content = Content::new().part(
        "war",
        "[question]\ndetain = {zone = 2, area = [4, 4, 4, 4], heading = 0.5}\n",
    );
    let world = World::start_restartable(content, |config| config.limits.rate_gm_burst = 64).await;
    let gm = person(&world, "Admin", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let a = person(&world, "Alice", 1, 1, 1, 100, GmLevel::Player).await;
    person(&world, "Offline", 1, 1, 1, 100, GmLevel::Player).await;
    let (mut admin, _, _) = world.join("Admin", gm).await;
    let (mut alice, _, _) = world.join("Alice", a).await;
    question(&alice, Op::Status, None, None);
    assert_eq!(
        question_reply(&mut alice, Op::Status).await.code,
        Some(Code::NotAllowed)
    );
    for (name, text, code) in [
        ("Missing", "where".to_owned(), Code::NotFound),
        ("Offline", "where".to_owned(), Code::Offline),
        ("Alice", "\u{344}".repeat(33), Code::Invalid),
    ] {
        question(&admin, Op::Ask, Some(name), Some(&text));
        assert_eq!(
            question_reply(&mut admin, Op::Status).await.code,
            Some(code),
            "{name}"
        );
    }
    question(&admin, Op::Detain, Some("Alice"), None);
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::Nothing)
    );
    question(&admin, Op::Ask, Some("Alice"), Some("@what happened"));
    let delivered = question_reply(&mut admin, Op::Status).await;
    assert_eq!((delivered.code, delivered.name), (Some(Code::Ok), None));
    assert_eq!(
        question_reply(&mut alice, Op::Asked).await.text.as_deref(),
        Some("@what happened")
    );
    // Asked but not answered yet: still `nothing`.
    question(&admin, Op::Detain, Some("Alice"), None);
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::Nothing)
    );
    question(&alice, Op::Answer, None, Some("@my answer"));
    assert_eq!(
        question_reply(&mut admin, Op::Answered).await.text.as_deref(),
        Some("@my answer")
    );
    question(&admin, Op::Detain, Some("Alice"), None);
    let detained = question_reply(&mut admin, Op::Status).await;
    assert_eq!(
        (detained.code, detained.name.as_deref()),
        (Some(Code::Ok), Some("Alice"))
    );
    let S::ZoneChange(change) = next(&mut alice, |m| matches!(m, S::ZoneChange(_))).await else {
        unreachable!()
    };
    // At the profile's place and heading.
    assert_eq!((change.zone, change.heading), (2, 0.5));
    alice.zone_ready(2).await.unwrap();
    question(&admin, Op::Status, None, None);
    assert_eq!(question_reply(&mut admin, Op::Status).await.count, Some(1));
    drop((alice, admin));

    let world = world.restart().await;
    let (mut admin, _, _) = world.join("Admin", gm).await;
    let (_alice, _, entry) = world.join("Alice", a).await;
    assert_eq!(entry.entered.zone, 2);
    question(&admin, Op::Status, None, None);
    assert_eq!(question_reply(&mut admin, Op::Status).await.count, Some(1));
    assert!(gm_reply(&mut admin, "release Alice").await.ok);
    question(&admin, Op::Status, None, None);
    assert_eq!(question_reply(&mut admin, Op::Status).await.count, Some(0));
    drop(admin);
    world.end().await;
}

/// GM-003, WAR-087 (Q-1700): every question request a GM (or a player) makes is an audit line
/// as a GM command is: the caller, the request as the command line it stands for, any reason (a
/// detention's text, GM-010) and its reply code. GM-010, GM-002: a target of a higher GM level
/// answers exactly as a character that is offline, and only the audit line says why; a target
/// of the same level is asked.
#[tokio::test]
async fn gm_003_war_087_question_requests_and_detentions_are_audited() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let _timed = Timed::start("war_087_audit");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::gm_003_war_087_question_requests_and_detentions_are_audited"
    )) {
        return;
    }
    use tracing::instrument::WithSubscriber as _;
    let audit = super::gm_commands::Audit::default();
    let release = Content::new()
        .part("war", "[question]\ndetain = {zone = 2, area = [4, 4, 4, 4]}\n")
        .build();
    let config = World::config(&release, |config| config.limits.rate_gm_burst = 64);
    let harness = Harness::start(config)
        .with_subscriber(audit.subscriber("cs_server::war::questions"))
        .await
        .unwrap();
    let world = World {
        harness,
        _release: release,
    };
    let gm = person(&world, "Admin", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let a = person(&world, "Alice", 1, 1, 1, 100, GmLevel::Player).await;
    let chief = person(&world, "Chief", 1, 1, 1, 100, GmLevel::Administrator).await;
    let peer = person(&world, "Peer", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let (mut admin, _, _) = world.join("Admin", gm).await;
    let (mut alice, _, _) = world.join("Alice", a).await;
    let (_chief, _, _) = world.join("Chief", chief).await;
    let (mut peer_bot, _, _) = world.join("Peer", peer).await;
    // A higher level answers as an offline character; the same level is asked.
    question(&admin, Op::Ask, Some("Chief"), Some("are you there?"));
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::Offline)
    );
    question(&admin, Op::Detain, Some("Chief"), None);
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::Offline)
    );
    question(&admin, Op::Ask, Some("Peer"), Some("are you there?"));
    assert_eq!(question_reply(&mut admin, Op::Status).await.code, Some(Code::Ok));
    question_reply(&mut peer_bot, Op::Asked).await;

    question(&alice, Op::Status, None, None);
    question_reply(&mut alice, Op::Status).await;
    question(&admin, Op::Detain, Some("Alice"), None);
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::Nothing)
    );
    question(&admin, Op::Ask, Some("Alice"), Some("why the spam?"));
    assert_eq!(question_reply(&mut admin, Op::Status).await.code, Some(Code::Ok));
    question_reply(&mut alice, Op::Asked).await;
    question(&alice, Op::Answer, None, Some("sorry"));
    question_reply(&mut admin, Op::Answered).await;
    question(&admin, Op::Detain, Some("Alice"), Some(" spamming the market "));
    assert_eq!(question_reply(&mut admin, Op::Status).await.code, Some(Code::Ok));
    drop((admin, alice, _chief, peer_bot));
    world.end().await;

    let text = audit.text();
    let lines: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split_once("GM question ").map(|(_, fields)| fields))
        .collect();
    let (admin_id, alice_id) = (gm.0, a.0);
    let above = "audit_reason=\"target GM level 3 exceeds caller GM level 2\"";
    assert_eq!(
        lines,
        [
            format!(
                "event=\"gm_command\" character_id={admin_id} character=Admin command=\"question ask Chief are you there?\" ok=false result=offline {above}"
            ),
            format!(
                "event=\"gm_command\" character_id={admin_id} character=Admin command=\"question detain Chief\" ok=false result=offline {above}"
            ),
            format!(
                "event=\"gm_command\" character_id={admin_id} character=Admin command=\"question ask Peer are you there?\" ok=true result=ok"
            ),
            format!(
                "event=\"gm_command\" character_id={alice_id} character=Alice command=\"question status\" ok=false result=not_allowed"
            ),
            format!(
                "event=\"gm_command\" character_id={admin_id} character=Admin command=\"question detain Alice\" ok=false result=nothing"
            ),
            format!(
                "event=\"gm_command\" character_id={admin_id} character=Admin command=\"question ask Alice why the spam?\" ok=true result=ok"
            ),
            format!(
                "event=\"gm_command\" character_id={admin_id} character=Admin command=\"question detain Alice spamming the market\" ok=true result=ok reason=\"spamming the market\""
            ),
        ],
        "{text}"
    );
}

/// WAR-087: with no answer after `question.answer_seconds` (60) of the war clock, the GM gets
/// `answered` with no text at the war tick that sees the deadline (none a second before); the
/// player's late answer is then ignored, and the GM may `detain`.
#[tokio::test]
async fn war_087_an_unanswered_question_times_out_on_the_war_clock() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let _timed = Timed::start("war_087_timeout");
    let content = Content::new().part("war", "[question]\ndetain = {zone = 2, area = [4, 4, 4, 4]}\n");
    let world = World::start_with(content, |config| config.limits.rate_gm_burst = 64).await;
    let gm = person(&world, "Admin", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let a = person(&world, "Alice", 1, 1, 1, 100, GmLevel::Player).await;
    let (mut admin, admin_entity, _) = world.join("Admin", gm).await;
    let (mut alice, alice_entity, _) = world.join("Alice", a).await;
    question(&admin, Op::Ask, Some("Alice"), Some("@still there"));
    assert_eq!(question_reply(&mut admin, Op::Status).await.code, Some(Code::Ok));
    question_reply(&mut alice, Op::Asked).await;

    war_seconds(&world, 59).await;
    let quiet = zone_barrier(&mut admin, admin_entity).await;
    assert!(!quiet.iter().any(|m| matches!(m, S::Question(_))), "{quiet:?}");
    war_seconds(&world, 1).await;
    let timed_out = question_reply(&mut admin, Op::Answered).await;
    assert_eq!((timed_out.name.as_deref(), timed_out.text), (Some("Alice"), None));

    question(&alice, Op::Answer, None, Some("@too late"));
    zone_barrier(&mut alice, alice_entity).await;
    let quiet = zone_barrier(&mut admin, admin_entity).await;
    assert!(!quiet.iter().any(|m| matches!(m, S::Question(_))), "{quiet:?}");
    question(&admin, Op::Detain, Some("Alice"), None);
    let detained = question_reply(&mut admin, Op::Status).await;
    assert_eq!(
        (detained.code, detained.name.as_deref()),
        (Some(Code::Ok), Some("Alice"))
    );
    drop((admin, alice));
    world.end().await;
}

/// WAR-087: a pending question needs its GM: once the GM is no longer a GM (level below 2, while
/// still online), the war tick ends it and the player's answer goes nowhere; once the GM has left
/// the world, it ends too, also for the GM coming back.
#[tokio::test]
async fn war_087_a_question_ends_when_its_gm_is_demoted_or_leaves() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let _timed = Timed::start("war_087_gm_gone");
    let content = Content::new().part("war", "[question]\ndetain = {zone = 2, area = [4, 4, 4, 4]}\n");
    let world = World::start_with(content, |config| config.limits.rate_gm_burst = 64).await;
    let gm = person(&world, "Admin", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let a = person(&world, "Alice", 1, 1, 1, 100, GmLevel::Player).await;
    let (mut admin, admin_entity, _) = world.join("Admin", gm).await;
    let (mut alice, alice_entity, _) = world.join("Alice", a).await;
    let ask = async |admin: &mut Bot, alice: &mut Bot| {
        question(admin, Op::Ask, Some("Alice"), Some("@still there"));
        assert_eq!(question_reply(admin, Op::Status).await.code, Some(Code::Ok));
        question_reply(alice, Op::Asked).await;
    };
    let unanswered = async |admin: &mut Bot, admin_entity, alice: &mut Bot| {
        question(alice, Op::Answer, None, Some("@here"));
        zone_barrier(alice, alice_entity).await;
        let quiet = zone_barrier(admin, admin_entity).await;
        assert!(!quiet.iter().any(|m| matches!(m, S::Question(_))), "{quiet:?}");
    };

    ask(&mut admin, &mut alice).await;
    let server = world.server();
    assert!(
        server
            .set_character_gm_level_for_test(WORLD, 1, gm, GmLevel::Player)
            .await
    );
    war_seconds(&world, 1).await;
    unanswered(&mut admin, admin_entity, &mut alice).await;

    assert!(
        server
            .set_character_gm_level_for_test(WORLD, 1, gm, GmLevel::GameMaster)
            .await
    );
    ask(&mut admin, &mut alice).await;
    admin.return_to_character_select().await.unwrap();
    war_seconds(&world, 1).await;
    let entered = admin.select_character(gm.0).await.unwrap();
    admin.zone_ready(entered.zone).await.unwrap();
    unanswered(&mut admin, entered.entity, &mut alice).await;
    drop((admin, alice));
    world.end().await;
}

/// The `Question` replies among `messages`: each one's code and count.
fn question_codes(messages: &[S]) -> Vec<(Option<p::WkcCode>, Option<u16>)> {
    messages
        .iter()
        .filter_map(|message| match message {
            S::Question(reply) => Some((reply.code, reply.count)),
            _ => None,
        })
        .collect()
}

/// What a speaker's lines came to: the accepted texts and the refusals, in order.
fn chat_lines(messages: &[S]) -> Vec<Result<String, p::ChatFailReason>> {
    messages
        .iter()
        .filter_map(|message| match message {
            S::ChatReceive(line) => Some(Ok(line.text.clone())),
            S::ChatFail(fail) => Some(Err(fail.reason)),
            _ => None,
        })
        .collect()
}

fn say(bot: &Bot, text: &str) {
    bot.send_chat(p::ChatSend {
        channel: p::ChatChannel::Say,
        to: None,
        text: text.to_owned(),
    })
    .unwrap();
}

/// A world with questions on and the default chat bucket (2 a second, burst 5; LIM-011).
async fn question_world(gm_burst: u32) -> World {
    let content = Content::new().part("war", "[question]\ndetain = {zone = 2, area = [4, 4, 4, 4]}\n");
    World::start_with(content, |config| config.limits.rate_gm_burst = gm_burst).await
}

/// MSG-031, LIM-011, MSG-032 (Q-1705): a player's `Question` stays class chat. It spends the
/// chat bucket that `ChatSend` spends; past the bucket it is dropped with no reply, and a line
/// said then is answered `rate_limited`. Refilled on the limits clock, the bucket answers again.
#[tokio::test]
async fn msg_031_lim_011_q_1705_a_players_question_spends_the_chat_bucket_and_is_dropped_without_a_reply() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let _timed = Timed::start("msg_031_player");
    let world = question_world(400).await;
    let burst = world.server().config().limits.rate_chat_burst;
    assert_eq!(burst, 5);
    let a = person(&world, "Alice", 1, 1, 1, 100, GmLevel::Player).await;
    let (mut alice, entity, _) = world.join("Alice", a).await;
    // The chat reply interval runs on Tokio's clock, held (TST-007); the bucket on the limits clock.
    paused(async {
        for _ in 0..burst + 2 {
            question(&alice, Op::Status, None, None);
        }
        let answered = question_codes(&zone_barrier(&mut alice, entity).await);
        assert_eq!(
            answered,
            vec![(Some(Code::NotAllowed), None); burst as usize],
            "the two past the burst get no reply"
        );
        say(&alice, "after the questions");
        assert_eq!(
            chat_lines(&zone_barrier(&mut alice, entity).await),
            [Err(p::ChatFailReason::RateLimited)],
            "the questions spent the chat bucket"
        );
        world.advance(Duration::from_secs(1)).await.unwrap();
        question(&alice, Op::Status, None, None);
        assert_eq!(
            question_codes(&zone_barrier(&mut alice, entity).await),
            [(Some(Code::NotAllowed), None)]
        );
    })
    .await;
    drop(alice);
    world.end().await;
}

/// MSG-031, LIM-011 (Q-1705): a GM's `Question` counts as class gm. More questions than the chat
/// burst are all answered and leave the GM's chat tokens whole; with the chat bucket spent, its
/// questions are still answered.
#[tokio::test]
async fn msg_031_lim_011_q_1705_a_gms_question_spends_the_gm_bucket_not_the_chat_tokens() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let _timed = Timed::start("msg_031_gm");
    let world = question_world(400).await;
    let burst = world.server().config().limits.rate_chat_burst;
    let gm = person(&world, "Admin", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let (mut admin, entity, _) = world.join("Admin", gm).await;
    // The chat reply interval runs on Tokio's clock, held (TST-007).
    paused(async {
        for _ in 0..2 * burst {
            question(&admin, Op::Status, None, None);
        }
        assert_eq!(
            question_codes(&zone_barrier(&mut admin, entity).await),
            vec![(Some(Code::Ok), Some(0)); 2 * burst as usize]
        );
        // The chat bucket is whole: the burst of lines is said, and only the one past it refused.
        for line in 0..=burst {
            say(&admin, &format!("line {line}"));
        }
        let lines = chat_lines(&zone_barrier(&mut admin, entity).await);
        let said: Vec<_> = lines.iter().filter(|line| line.is_ok()).cloned().collect();
        let expected: Vec<_> = (0..burst).map(|line| Ok(format!("line {line}"))).collect();
        assert_eq!(said, expected, "{lines:?}");
        assert_eq!(lines.len(), expected.len() + 1, "{lines:?}");
        assert!(lines.contains(&Err(p::ChatFailReason::RateLimited)), "{lines:?}");
        // With the chat bucket spent, questions are still answered.
        question(&admin, Op::Status, None, None);
        assert_eq!(
            question_codes(&zone_barrier(&mut admin, entity).await),
            [(Some(Code::Ok), Some(0))]
        );
    })
    .await;
    drop(admin);
    world.end().await;
}

/// GM-013, MSG-031, MSG-032 (Q-1705): a GM's `Question` over the GM bucket is not dropped
/// silently. It does not run; a request gets GM-013's audit line and the answer `Question {
/// status }` with `too_soon` (the code standing for `rate limited`), at most once a second, an
/// interval it shares with GM commands over the bucket. A GM's `answer` over it gets neither.
/// Refilled on the limits clock, the bucket lets a question run again.
#[tokio::test]
async fn gm_013_msg_031_q_1705_a_gms_question_over_the_gm_bucket_answers_rate_limited_and_is_audited() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let _timed = Timed::start("gm_013_question");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::gm_013_msg_031_q_1705_a_gms_question_over_the_gm_bucket_answers_rate_limited_and_is_audited"
    )) {
        return;
    }
    use tracing::instrument::WithSubscriber as _;
    let audit = super::gm_commands::Audit::default();
    let release = Content::new()
        .part("war", "[question]\ndetain = {zone = 2, area = [4, 4, 4, 4]}\n")
        .build();
    let config = World::config(&release, |config| {
        config.limits.rate_gm_per_sec = 1;
        config.limits.rate_gm_burst = 5;
    });
    let harness = Harness::start(config)
        .with_subscriber(audit.subscriber_under("cs_server"))
        .await
        .unwrap();
    let world = World {
        harness,
        _release: release,
    };
    let gm = person(&world, "Admin", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let (mut admin, entity, _) = world.join("Admin", gm).await;
    // The answer interval runs on Tokio's clock; the bucket on the limits clock. The clock is
    // held (TST-007): an `ask` looks its name up in storage, and a clock that jumped meanwhile
    // would end the wait at once or pass the second the steps below are judged by.
    paused(async {
        let limited = (Some(Code::TooSoon), None);
        for _ in 0..6 {
            question(&admin, Op::Status, None, None);
        }
        question(&admin, Op::Ask, Some("Nobody"), Some("where"));
        let mut expected = vec![(Some(Code::Ok), Some(0)); 5];
        expected.push(limited);
        assert_eq!(
            question_codes(&zone_barrier(&mut admin, entity).await),
            expected,
            "the burst runs, the first over it is answered, the next within the second is not"
        );
        // A GM command over the bucket within that second is audited but not answered either, and
        // a GM's `answer` over it gets no reply.
        admin.gm_command("where").unwrap();
        question(&admin, Op::Answer, None, Some("late"));
        let quiet = zone_barrier(&mut admin, entity).await;
        assert!(
            !quiet.iter().any(|m| matches!(m, S::Question(_) | S::GmResult(_))),
            "{quiet:?}"
        );
        // A second later the answer comes again; the bucket is still empty.
        tokio::time::advance(Duration::from_secs(1)).await;
        question(&admin, Op::Ask, Some("Nobody"), Some("where"));
        assert_eq!(question_codes(&zone_barrier(&mut admin, entity).await), [limited]);
        // Refilled by a second on the limits clock, the bucket lets one question run.
        world.advance(Duration::from_secs(1)).await.unwrap();
        question(&admin, Op::Ask, Some("Nobody"), Some("where"));
        assert_eq!(
            question_codes(&zone_barrier(&mut admin, entity).await),
            [(Some(Code::NotFound), None)]
        );
    })
    .await;
    drop(admin);
    world.end().await;

    let id = gm.0;
    let line = |command: &str, ok: bool, result: &str| {
        format!(
            "event=\"gm_command\" character_id={id} character=Admin command={command:?} ok={ok} result={result}"
        )
    };
    let mut expected = vec![line("question status", true, "ok"); 5];
    expected.push(line("question status", false, "rate limited"));
    expected.push(line("question ask Nobody where", false, "rate limited"));
    expected.push(line("question ask Nobody where", false, "rate limited"));
    expected.push(line("question ask Nobody where", false, "not_found"));
    assert_eq!(audit.lines("GM question"), expected, "{}", audit.text());
    let commands = audit.lines("GM command");
    assert!(
        commands.len() == 1 && commands[0].starts_with(&line("where", false, "rate limited")),
        "{commands:?}"
    );
}

/// WAR-087: a question's text of 128 bytes, the most the message carries, is asked; `release` of a character who is not
/// detained answers `nothing`; and a detention stored while its character was away (here written
/// to storage directly) moves the character to the detention zone when it enters the world.
#[tokio::test]
async fn war_087_question_text_bound_release_of_the_free_and_detention_at_entry() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let _timed = Timed::start("war_087_bounds");
    let content = Content::new().part("war", "[question]\ndetain = {zone = 2, area = [4, 4, 4, 4]}\n");
    let world = World::start_restartable(content, |config| config.limits.rate_gm_burst = 64).await;
    let gm = person(&world, "Admin", 1, 1, 1, 100, GmLevel::GameMaster).await;
    let a = person(&world, "Alice", 1, 1, 1, 100, GmLevel::Player).await;
    let jailed = person(&world, "Jailed", 1, 1, 1, 100, GmLevel::Player).await;
    let (mut admin, _, _) = world.join("Admin", gm).await;
    let (mut alice, _, _) = world.join("Alice", a).await;
    let longest = "a".repeat(128);
    question(&admin, Op::Ask, Some("Alice"), Some(&longest));
    assert_eq!(question_reply(&mut admin, Op::Status).await.code, Some(Code::Ok));
    assert_eq!(
        question_reply(&mut alice, Op::Asked).await.text.as_deref(),
        Some(longest.as_str())
    );
    let refused = gm_reply(&mut admin, "release Alice").await;
    assert_eq!((refused.ok, refused.text.as_str()), (false, "nothing"));

    // A detention stored for a character in zone 1, read back at the next start.
    world
        .storage()
        .world_request(cs_storage::world::WorldRequest::Moderation(
            cs_storage::moderation::Request {
                world: WORLD,
                action: cs_storage::moderation::Action::Detain(
                    cs_storage::moderation::Detention {
                        character: jailed,
                        zone: 2,
                        position: [4.0, 0.0, 4.0],
                        heading: 0.0,
                    },
                    cs_storage::moderation::Stamp {
                        since: 1_800_000_000,
                        author: "Admin".into(),
                    },
                ),
            },
        ))
        .unwrap()
        .await
        .unwrap();
    drop((admin, alice));
    let world = world.restart().await;
    let (_jailed, _, entry) = world.join("Jailed", jailed).await;
    assert_eq!(entry.entered.zone, 2);
    world.end().await;
}
