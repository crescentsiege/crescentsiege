use super::*;

#[cfg(feature = "test-hooks")]
async fn join(bot: &mut Bot, war: u16, join: bool, code: p::WkcCode, joined: bool) {
    bot.send(C::EventJoin(p::EventJoin { war, join })).unwrap();
    assert!(matches!(
        next(bot, |message| matches!(message, S::EventJoinResult(_))).await,
        S::EventJoinResult(result) if (result.war, result.code, result.joined) == (war, code, joined)
    ));
}

async fn changed_zone(bot: &mut Bot, zone: u16) {
    assert!(
        matches!(next(bot, |message| matches!(message, S::ZoneChange(_))).await,
        S::ZoneChange(change) if change.zone == zone)
    );
    timeout(WAIT, bot.zone_ready(zone)).await.unwrap().unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_war_10_event_join_gather_and_marks() {
    use p::WkcCode::*;
    let profile = r#"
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
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", profile)),
        extra_files: BTreeMap::from([(
            "profile/rules/marks.luau",
            r#"return {
                event_marks = function(war)
                    return { npcs = {war.id + 40}, player = war.id + 50 }
                end
            }"#,
        )]),
        ..Default::default()
    });
    let (_directory, _, mut config, tls) = fixture(&release);
    let clock = config.war.set_clock_for_test(10_000);
    seed(
        &config,
        &["Admin", "First", "Second", "Third", "Low", "Enemy", "Ghost"],
    );
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = war_admin(&db);
    let mut chars = Vec::new();
    for (name, nation, level, hp) in [
        ("First", 1, 2, 100),
        ("Second", 1, 2, 100),
        ("Third", 1, 2, 100),
        ("Low", 1, 1, 100),
        ("Enemy", 2, 2, 100),
        ("Ghost", 1, 2, 0),
    ] {
        let id = prepare_fighter(&db, name, nation, 1, 0);
        let mut state = db.load_character(id).unwrap().unwrap().state;
        state.level = level;
        state.hp = hp;
        db.save_character_state(id, &state).unwrap();
        chars.push(id);
    }
    drop(db);
    let [a, b, c, low, enemy, ghost]: [CharId; 6] = chars.try_into().unwrap();
    let server = Server::start(config).await.unwrap();
    let (mut admin, _) = enter(&server, tls.clone(), "Admin", admin).await;
    let (mut a, _) = enter(&server, tls.clone(), "First", a).await;
    let (mut b, _) = enter(&server, tls.clone(), "Second", b).await;
    let (mut c, _) = enter(&server, tls.clone(), "Third", c).await;
    let (mut low, _) = enter(&server, tls.clone(), "Low", low).await;
    let (mut enemy, _) = enter(&server, tls.clone(), "Enemy", enemy).await;
    let (mut ghost, _) = enter(&server, tls, "Ghost", ghost).await;
    join(&mut a, 7, true, NotOpen, false).await;
    join(&mut a, 9, true, NotFound, false).await;
    join(&mut a, 8, true, NotAllowed, false).await;
    assert!(command(&mut admin, "war open 7").await.0);
    join(&mut a, 7, true, Ok, true).await;
    join(&mut a, 7, true, Already, true).await;
    join(&mut b, 7, true, Ok, true).await;
    join(&mut c, 7, true, Full, false).await;
    join(&mut b, 7, false, Ok, false).await;
    join(&mut low, 7, true, Level, false).await;
    join(&mut enemy, 7, true, NotAllowed, false).await;
    join(&mut ghost, 7, true, Dead, false).await;
    join(&mut ghost, 7, false, Ok, false).await;
    assert!(command(&mut admin, "event marks 7").await.0);
    clock.set(10_003);
    changed_zone(&mut a, 2).await;
    let refreshed = async {
        admin.gm_command("event marks 7").unwrap();
        assert!(
            matches!(next(&mut admin, |message| matches!(message, S::EventMarks(_))).await,
            S::EventMarks(marks) if marks.war == 7 && marks.npcs == [47] && marks.player == Some(57))
        );
        assert!(
            matches!(next(&mut a, |message| matches!(message, S::EventMarks(_))).await,
            S::EventMarks(marks) if marks.war == 7 && marks.npcs == [47] && marks.player == Some(57))
        );
    };
    refreshed.await;
    assert!(
        timeout(Duration::from_millis(300), async {
            loop {
                if matches!(b.recv().await.unwrap(), S::ZoneChange(_)) {
                    break;
                }
            }
        })
        .await
        .is_err()
    );
    server.shutdown().await.unwrap();
}

/// CSS-101 (Q-1241): a blocked character's duel challenge is declined at once, without asking the blocker.
#[tokio::test]
async fn css_101_blocked_duel_challenge_is_declined_without_asking() {
    use p::{DuelPhase as Phase, WkcCode as Code};
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            "[duel]\nzones = [1]\narenas = [2]\nsame_zone = true\nareas = [[4,4,4,4],[5,4,5,4]]\n",
        )),
        extra_files: BTreeMap::from([(
            "tables/hostility.toml",
            "[[row]]\nid=7\nplayers='all'\nnpcs='never'",
        )]),
        ..Default::default()
    });
    let (_directory, _, config, tls) = fixture(&release);
    seed(&config, &["Alice", "Bobby", "Cecil"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let a = prepare_fighter(&db, "Alice", 1, 1, 80);
    let b = prepare_fighter(&db, "Bobby", 1, 1, 80);
    let c = prepare_fighter(&db, "Cecil", 1, 1, 80);
    drop(db);
    // Bobby blocks Alice.
    rusqlite::Connection::open(&config.storage.path)
        .unwrap()
        .execute(
            "INSERT INTO blocks (character, other, added) VALUES (?1, ?2, 1)",
            [b.0 as i64, a.0 as i64],
        )
        .unwrap();
    let server = Server::start(config).await.unwrap();
    let (mut alice, _) = enter(&server, tls.clone(), "Alice", a).await;
    let (mut bobby, _) = enter(&server, tls.clone(), "Bobby", b).await;
    let (mut cecil, _) = enter(&server, tls.clone(), "Cecil", c).await;
    challenge(&alice, "Bobby");
    duel_reply(&mut alice, Phase::None, Code::Declined, None).await;
    // Bobby was never asked: the next duel message he gets is an ordinary challenge from Cecil.
    challenge(&cecil, "Bobby");
    duel_reply(&mut cecil, Phase::Waiting, Code::Ok, None).await;
    assert!(matches!(
        next(&mut bobby, |message| matches!(message, S::DuelState(_))).await,
        S::DuelState(reply) if reply.state == Phase::Challenged && reply.other.as_deref() == Some("Cecil")
    ));
    server.shutdown().await.unwrap();
}

async fn duel_reply(bot: &mut Bot, phase: p::DuelPhase, code: p::WkcCode, result: Option<p::DuelResult>) {
    assert!(
        matches!(next(bot, |message| matches!(message, S::DuelState(_))).await,
        S::DuelState(reply) if (reply.state, reply.code, reply.result) == (phase, code, result))
    );
}

fn challenge(bot: &Bot, target: &str) {
    bot.send(C::DuelChallenge(p::DuelChallenge {
        target: target.into(),
    }))
    .unwrap();
}

fn answer(bot: &Bot, accept: bool) {
    bot.send(C::DuelAnswer(p::DuelAnswer { accept })).unwrap();
}

async fn duel_load(bot: &mut Bot) {
    let (mut fighting, mut changed) = (false, false);
    while !(fighting && changed) {
        match next(bot, |msg| matches!(msg, S::DuelState(_) | S::ZoneChange(_))).await {
            S::DuelState(reply) => {
                assert_eq!(
                    (reply.state, reply.code),
                    (p::DuelPhase::Fighting, p::WkcCode::Ok)
                );
                fighting = true;
            }
            S::ZoneChange(change) => {
                assert_eq!(change.zone, 2);
                changed = true;
            }
            _ => unreachable!(),
        }
    }
    let entered = timeout(WAIT, bot.zone_ready(2)).await.unwrap().unwrap();
    assert_eq!(entered.rules.and_then(|rules| rules.hostility), Some(7));
}

#[tokio::test]
async fn t_war_10_duel_refusals_fight_and_timeouts() {
    use p::{DuelPhase as Phase, DuelResult as Result, WkcCode as Code};
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            r#"
[duel]
zones = [1]
arenas = [2]
same_zone = true
areas = [[4,4,4,4],[5,4,5,4]]
answer_time = 2
max_seconds = 4
"#,
        )),
        extra_files: BTreeMap::from([
            (
                "tables/hostility.toml",
                "[[row]]\nid=7\nplayers='all'\nnpcs='never'",
            ),
            (
                "profile/rules/duel.luau",
                r#"return {
                hit_chance = function() return "normal" end,
                damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
                death_penalty = function() return 3 end,
                kill_points = function(c) return {{player = c.killer.character_id, amount = 25}} end,
            }"#,
            ),
        ]),
        ..Default::default()
    });
    let (_directory, _, config, tls) = fixture(&release);
    seed(&config, &["Alice", "Bobby", "Cecil", "Doris", "Ghost"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let a = prepare_fighter(&db, "Alice", 1, 1, 80);
    let b = prepare_fighter(&db, "Bobby", 1, 1, 80);
    let c = prepare_fighter(&db, "Cecil", 1, 1, 80);
    let d = prepare_fighter(&db, "Doris", 1, 1, 80);
    let ghost = prepare_fighter(&db, "Ghost", 1, 1, 0);
    for (id, hp) in [(b, 1), (ghost, 0)] {
        let mut state = db.load_character(id).unwrap().unwrap().state;
        state.hp = hp;
        state.experience = 3;
        db.save_character_state(id, &state).unwrap();
    }
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut alice, _) = enter(&server, tls.clone(), "Alice", a).await;
    let (mut bobby, target) = enter(&server, tls.clone(), "Bobby", b).await;
    let (mut cecil, _) = enter(&server, tls.clone(), "Cecil", c).await;
    let (mut doris, _) = enter(&server, tls.clone(), "Doris", d).await;
    let (mut ghost, _) = enter(&server, tls.clone(), "Ghost", ghost).await;
    challenge(&ghost, "Alice");
    duel_reply(&mut ghost, Phase::None, Code::Dead, None).await;
    answer(&ghost, true);
    duel_reply(&mut ghost, Phase::None, Code::Dead, None).await;
    challenge(&alice, "Ghost");
    duel_reply(&mut alice, Phase::None, Code::Dead, None).await;
    challenge(&alice, "Missing");
    duel_reply(&mut alice, Phase::None, Code::NotFound, None).await;
    answer(&alice, true);
    duel_reply(&mut alice, Phase::None, Code::Nothing, None).await;
    alice
        .party_invite(p::PartyInvite { name: "Cecil".into() })
        .unwrap();
    let S::PartyInvited(invitation) = next(&mut cecil, |msg| matches!(msg, S::PartyInvited(_))).await else {
        unreachable!()
    };
    cecil
        .party_answer(p::PartyAnswer {
            from: invitation.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    next(
        &mut alice,
        |msg| matches!(msg, S::PartyMember(member) if member.member.name == "Cecil"),
    )
    .await;
    challenge(&alice, "Bobby");
    duel_reply(&mut alice, Phase::None, Code::InParty, None).await;
    cecil.party_leave().unwrap();
    next(&mut alice, |msg| matches!(msg, S::PartyDisbanded(_))).await;
    challenge(&alice, "Bobby");
    duel_reply(&mut alice, Phase::Waiting, Code::Ok, None).await;
    duel_reply(&mut bobby, Phase::Challenged, Code::Ok, None).await;
    challenge(&cecil, "Bobby");
    duel_reply(&mut cecil, Phase::None, Code::Busy, None).await;
    answer(&bobby, false);
    duel_reply(&mut alice, Phase::None, Code::Declined, None).await;
    duel_reply(&mut bobby, Phase::None, Code::Cancelled, None).await;
    challenge(&alice, "Bobby");
    duel_reply(&mut alice, Phase::Waiting, Code::Ok, None).await;
    duel_reply(&mut bobby, Phase::Challenged, Code::Ok, None).await;
    duel_reply(&mut alice, Phase::None, Code::Cancelled, None).await;
    duel_reply(&mut bobby, Phase::None, Code::Cancelled, None).await;
    challenge(&alice, "Bobby");
    duel_reply(&mut alice, Phase::Waiting, Code::Ok, None).await;
    duel_reply(&mut bobby, Phase::Challenged, Code::Ok, None).await;
    answer(&bobby, true);
    tokio::join!(duel_load(&mut alice), duel_load(&mut bobby));
    challenge(&cecil, "Bobby");
    duel_reply(&mut cecil, Phase::None, Code::WrongZone, None).await;
    challenge(&cecil, "Doris");
    duel_reply(&mut cecil, Phase::Waiting, Code::Ok, None).await;
    duel_reply(&mut doris, Phase::Challenged, Code::Ok, None).await;
    answer(&doris, true);
    duel_reply(&mut cecil, Phase::None, Code::Busy, None).await;
    duel_reply(&mut doris, Phase::None, Code::Busy, None).await;
    alice.attack_start(target.entity).unwrap();
    next(
        &mut bobby,
        |message| matches!(message, S::Death(death) if death.id == target.entity),
    )
    .await;
    duel_reply(&mut alice, Phase::None, Code::Ok, Some(Result::Won)).await;
    duel_reply(&mut bobby, Phase::None, Code::Ok, Some(Result::Lost)).await;
    tokio::join!(changed_zone(&mut alice, 1), changed_zone(&mut bobby, 1));
    let state = server
        .storage()
        .load_character(b)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state;
    assert_eq!((state.experience, state.standing.points), (3, 4));
    assert!(state.hp > 1);
    challenge(&alice, "Bobby");
    duel_reply(&mut alice, Phase::Waiting, Code::Ok, None).await;
    duel_reply(&mut bobby, Phase::Challenged, Code::Ok, None).await;
    answer(&bobby, true);
    tokio::join!(duel_load(&mut alice), duel_load(&mut bobby));
    duel_reply(&mut alice, Phase::None, Code::Ok, Some(Result::Draw)).await;
    duel_reply(&mut bobby, Phase::None, Code::Ok, Some(Result::Draw)).await;
    tokio::join!(changed_zone(&mut alice, 1), changed_zone(&mut bobby, 1));
    challenge(&alice, "Bobby");
    duel_reply(&mut alice, Phase::Waiting, Code::Ok, None).await;
    duel_reply(&mut bobby, Phase::Challenged, Code::Ok, None).await;
    answer(&bobby, true);
    tokio::join!(duel_load(&mut alice), duel_load(&mut bobby));
    drop(bobby);
    duel_reply(&mut alice, Phase::None, Code::Ok, Some(Result::Won)).await;
    changed_zone(&mut alice, 1).await;
    let (_bobby, entry) = enter(&server, tls, "Bobby", b).await;
    assert_eq!(entry.zone, 1);
    assert_eq!(entry.self_state.hp, entry.self_state.hp_max);
    server.shutdown().await.unwrap();
}

async fn report(bot: &mut Bot, name: &str, charge: &str, code: p::WkcCode) {
    bot.send(C::Report(p::Report {
        name: name.into(),
        charge: charge.into(),
    }))
    .unwrap();
    assert!(
        matches!(next(bot, |message| matches!(message, S::ReportResult(_))).await,
        S::ReportResult(reply) if reply.code == code)
    );
}

async fn reports(bot: &mut Bot, page: u16, code: p::WkcCode) -> Vec<p::ReportRow> {
    bot.send(C::ReportListRequest(p::ReportListRequest { page }))
        .unwrap();
    let S::ReportList(list) = next(bot, |message| matches!(message, S::ReportList(_))).await else {
        unreachable!();
    };
    assert_eq!((list.page, list.code), (page, code));
    list.rows
}

async fn vote(bot: &mut Bot, report: u32, vote: p::ReportVoteKind, code: p::WkcCode) {
    bot.send(C::ReportVote(p::ReportVote { report, vote })).unwrap();
    assert!(
        matches!(next(bot, |message| matches!(message, S::ReportVoteResult(_))).await,
        S::ReportVoteResult(reply) if (reply.report, reply.code) == (report, code))
    );
}

#[tokio::test]
async fn t_war_10_report_votes_set_durable_standing() {
    use p::{ReportVoteKind as Vote, WkcCode as Code};
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", "[report]\nconsents = 2\nflag_days = 1\nkeep_days = 2")),
        extra_files: BTreeMap::from([
            ("tables/chat_filter.toml", "[[row]]\nword='forbidden'"),
            (
                "profile/rules/report_authority.luau",
                r#"return {
                    report_authority = function(character)
                        if character.name == "FirstGm" then return "invalid" end
                        return character.name == "SecondGm" or character.name == "Enemy"
                    end
                }"#,
            ),
        ]),
        ..Default::default()
    });
    let (_directory, _, mut config, tls) = fixture(&release);
    config.limits.rate_chat_burst = 16;
    #[cfg(feature = "test-hooks")]
    let clock = config.war.set_clock_for_test(10_000);
    seed(&config, &["Alice", "Bobby", "Enemy", "FirstGm", "SecondGm"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    for name in ["FirstGm", "SecondGm"] {
        let account = db.get_account_by_name(name).unwrap().unwrap();
        db.set_gm_level(account.id, GmLevel::GameMaster).unwrap();
    }
    let a = prepare_fighter(&db, "Alice", 1, 1, 0);
    let b = prepare_fighter(&db, "Bobby", 1, 1, 0);
    let enemy = prepare_fighter(&db, "Enemy", 2, 1, 0);
    let c = prepare_fighter(&db, "FirstGm", 1, 1, 0);
    let d = prepare_fighter(&db, "SecondGm", 1, 1, 0);
    drop(db);
    #[cfg(feature = "test-hooks")]
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    #[cfg(feature = "test-hooks")]
    let server = Server::start_with_write_delay(config.clone(), delay.clone())
        .await
        .unwrap();
    #[cfg(not(feature = "test-hooks"))]
    let server = Server::start(config.clone()).await.unwrap();
    let (mut alice, _) = enter(&server, tls.clone(), "Alice", a).await;
    let (mut bobby, target) = enter(&server, tls.clone(), "Bobby", b).await;
    let (mut first, _) = enter(&server, tls.clone(), "FirstGm", c).await;
    let (mut second, _) = enter(&server, tls.clone(), "SecondGm", d).await;
    let (mut enemy, _) = enter(&server, tls.clone(), "Enemy", enemy).await;
    report(&mut alice, "Missing", "missing", Code::NotFound).await;
    report(&mut alice, "Enemy", "foreign", Code::OtherNation).await;
    report(&mut alice, "Bobby", " ", Code::Invalid).await;
    report(&mut alice, "Bobby", &"x".repeat(31), Code::TooLong).await;
    report(&mut alice, "Bobby", "FOR BIDDEN", Code::Invalid).await;
    report(&mut alice, "Bobby", "  repeated disruption  ", Code::Ok).await;
    assert!(
        matches!(next(&mut bobby, |msg| matches!(msg, S::Reported(_))).await,
        S::Reported(reported) if reported.charge == "repeated disruption" && reported.reporter == "Alice")
    );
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
    let objection = vote(&mut enemy, id, Vote::Object, Code::Ok);
    #[cfg(feature = "test-hooks")]
    slowed_war_write(&delay, objection).await;
    #[cfg(not(feature = "test-hooks"))]
    objection.await;
    vote(&mut second, id, Vote::Consent, Code::Ok).await;
    for bot in [&mut alice, &mut bobby] {
        next(bot, |msg| matches!(msg, S::EntityStanding(standing) if standing.id == target.entity && standing.standing.flags & 1 != 0)).await;
    }
    let cancel = vote(&mut alice, id, Vote::Cancel, Code::Ok);
    #[cfg(feature = "test-hooks")]
    slowed_war_write(&delay, cancel).await;
    #[cfg(not(feature = "test-hooks"))]
    cancel.await;
    assert!(reports(&mut first, 1, Code::Ok).await.is_empty());
    report(&mut alice, "Bobby", "after cancellation", Code::Already).await;
    drop((alice, bobby, first, second, enemy));
    server.shutdown().await.unwrap();
    let server = Server::start(config).await.unwrap();
    let saved = server
        .storage()
        .load_character(b)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.state.standing.standing_flags & 1, 1);
    #[cfg(feature = "test-hooks")]
    {
        let (mut bobby, entry) = enter(&server, tls, "Bobby", b).await;
        clock.set(10_000 + 86_400);
        next(&mut bobby, |msg| matches!(msg, S::EntityStanding(standing) if standing.id == entry.entity && standing.standing.flags & 1 == 0)).await;
        let saved = server
            .storage()
            .load_character(b)
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.state.standing.standing_flags & 1, 0);
    }
    server.shutdown().await.unwrap();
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
    let S::Question(question) = next(bot, |msg| matches!(msg, S::Question(_))).await else {
        unreachable!()
    };
    assert_eq!(question.op, op);
    question
}

#[tokio::test]
async fn t_war_10_questions_answers_timeout_and_durable_detention() {
    use p::{QuestionOp as Op, WkcCode as Code};
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            r#"
[question]
answer_seconds = 1
detain = {zone = 2, area = [4,4,4,4]}
"#,
        )),
        ..Default::default()
    });
    let (_directory, _, mut config, tls) = fixture(&release);
    config.limits.rate_gm_burst = 16;
    seed(&config, &["Admin", "Alice", "Offline"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let gm = db.get_account_by_name("Admin").unwrap().unwrap();
    db.set_gm_level(gm.id, GmLevel::GameMaster).unwrap();
    let gm = prepare_fighter(&db, "Admin", 1, 1, 0);
    let a = prepare_fighter(&db, "Alice", 1, 1, 0);
    prepare_fighter(&db, "Offline", 1, 1, 0);
    drop(db);
    #[cfg(feature = "test-hooks")]
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    #[cfg(feature = "test-hooks")]
    let server = Server::start_with_write_delay(config.clone(), delay.clone())
        .await
        .unwrap();
    #[cfg(not(feature = "test-hooks"))]
    let server = Server::start(config.clone()).await.unwrap();
    let (mut admin, _) = enter(&server, tls.clone(), "Admin", gm).await;
    let (mut alice, _) = enter(&server, tls.clone(), "Alice", a).await;
    question(&alice, Op::Status, None, None);
    assert_eq!(
        question_reply(&mut alice, Op::Status).await.code,
        Some(Code::NotAllowed)
    );
    question(&admin, Op::Ask, Some("Missing"), Some("where"));
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::NotFound)
    );
    question(&admin, Op::Ask, Some("Offline"), Some("where"));
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::Offline)
    );
    question(&admin, Op::Detain, Some("Alice"), None);
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::Nothing)
    );
    question(&admin, Op::Ask, Some("Alice"), Some(&"\u{344}".repeat(33)));
    assert_eq!(
        question_reply(&mut admin, Op::Status).await.code,
        Some(Code::Invalid)
    );
    question(&admin, Op::Ask, Some("Alice"), Some("@what happened"));
    let delivered = question_reply(&mut admin, Op::Status).await;
    assert_eq!((delivered.code, delivered.name), (Some(Code::Ok), None));
    assert_eq!(
        question_reply(&mut alice, Op::Asked).await.text.as_deref(),
        Some("@what happened")
    );
    question(&alice, Op::Answer, None, Some("@my answer"));
    assert_eq!(
        question_reply(&mut admin, Op::Answered).await.text.as_deref(),
        Some("@my answer")
    );
    question(&admin, Op::Ask, Some("Alice"), Some("are you there"));
    assert_eq!(question_reply(&mut admin, Op::Status).await.code, Some(Code::Ok));
    question_reply(&mut alice, Op::Asked).await;
    assert_eq!(question_reply(&mut admin, Op::Answered).await.text, None);
    let reply = async {
        question(&admin, Op::Detain, Some("Alice"), None);
        question_reply(&mut admin, Op::Status).await
    };
    #[cfg(feature = "test-hooks")]
    let detained = slowed_war_write(&delay, reply).await;
    #[cfg(not(feature = "test-hooks"))]
    let detained = reply.await;
    assert_eq!(
        (detained.code, detained.name.as_deref()),
        (Some(Code::Ok), Some("Alice"))
    );
    changed_zone(&mut alice, 2).await;
    question(&admin, Op::Status, None, None);
    assert_eq!(question_reply(&mut admin, Op::Status).await.count, Some(1));
    drop((alice, admin));
    server.shutdown().await.unwrap();

    let server = Server::start(config).await.unwrap();
    let (mut admin, _) = enter(&server, tls.clone(), "Admin", gm).await;
    let (_alice, entry) = enter(&server, tls, "Alice", a).await;
    assert_eq!(entry.zone, 2);
    question(&admin, Op::Status, None, None);
    assert_eq!(question_reply(&mut admin, Op::Status).await.count, Some(1));
    assert!(command(&mut admin, "release Alice").await.0);
    question(&admin, Op::Status, None, None);
    assert_eq!(question_reply(&mut admin, Op::Status).await.count, Some(0));
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_war_10_event_opening_actions_and_early_end() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            r#"
[[war]]
id=7
name="war.event"
kind="event"
zones=[2]
nations=[1]
close_on_victory=false
reward_online=true
steps=[
    {at=1,action="announce",text="war.test.opened"},
    {at=1,action="rewards"},
    {at=2,action="end"},
]
closing=[
    {at=10,action="announce",text="war.test.draw"},
    {at=20,action="despawn"},
    {at=20,action="rewards"},
    {at=30,action="end"},
]
"#,
        )),
        extra_files: BTreeMap::from([(
            "profile/rules/event_reward.luau",
            r#"return {
            war_reward = function() return {points = 0, money = 7, items = {}} end,
        }"#,
        )]),
        ..Default::default()
    });
    let (_directory, _, mut config, tls) = fixture(&release);
    let clock = config.war.set_clock_for_test(10_000);
    seed(&config, &["Admin"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let admin = war_admin(&db);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut gm, _) = enter(&server, tls, "Admin", admin).await;
    assert!(command(&mut gm, "war open 7").await.0);

    clock.set(10_001);
    next(
        &mut gm,
        |message| matches!(message, S::Notice(notice) if notice.text.as_deref() == Some("war.test.opened")),
    )
    .await;
    clock.set(10_002);
    assert!(matches!(
        next(&mut gm, |message| matches!(
            message, S::Notice(notice) if notice.text.as_deref() == Some("war.test.draw")
        ) || matches!(message, S::WarState(state) if state.state == p::WarPhase::Closed))
        .await,
        S::WarState(_)
    ));
    let stored = server.storage().stored_wars(WORLD).unwrap().await.unwrap();
    assert_eq!(stored.instances[0].state, WarPhase::Closed);
    assert_eq!(stored.instances[0].next_step, 4);
    assert!(stored.instances[0].progress.early_end);
    assert_eq!(
        server
            .storage()
            .load_character(admin)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .state
            .money,
        14
    );
    assert!(command(&mut gm, "war open 7").await.0);
    assert!(command(&mut gm, "war end 7").await.0);
    server.shutdown().await.unwrap();
}
