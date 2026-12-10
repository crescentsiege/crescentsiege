use super::{
    super::clans::{Fixture, seed_clan},
    *,
};

#[tokio::test]
async fn t_war_15_all_war_commands_at_and_below_their_levels() {
    let event = PROFILE.replace("max_minutes = 5", "max_minutes = 5\nclose_on_victory = false");
    let profile = format!(
        r#"{event}
[[war]]
id = 9
name = "war.siege"
kind = "siege"
zones = [2]
max_minutes = 5

[[castle.definitions]]
id = 1
name = "castle.test"
war = 9
challengers = 1
towns = [[1], [2]]
"#
    );
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", &profile)),
        extra_files: BTreeMap::from([
            (
                "tables/war_objectives.csv",
                "id,war,index,kind,zone,nation,points\n1,7,3,monument,2,0,4\n",
            ),
            ("tables/nations.toml", "[[row]]\nid=1\nname='nation.one'"),
        ]),
        ..Default::default()
    });
    let players = [
        ("Player", GmLevel::Player),
        ("Helper", GmLevel::Helper),
        ("Master", GmLevel::GameMaster),
        ("Admin", GmLevel::Administrator),
    ];
    let fixture = Fixture::launch_release(
        &release,
        &players.map(|(name, _)| (name, 1, 1)),
        |db, ids, _| {
            for (name, level) in players {
                db.set_gm_level(db.get_account_by_name(name).unwrap().unwrap().id, level)
                    .unwrap();
            }
            seed_clan(db, &[ids[0]], "Falcons");
            use cs_storage::{moderation as m, world::WorldRequest};
            db.world_request(&WorldRequest::Moderation(m::Request {
                world: WORLD,
                action: m::Action::Detain(
                    m::Detention {
                        character: ids[0],
                        zone: 1,
                        position: [4.0, 0.0, 4.0],
                        heading: 0.0,
                    },
                    m::Stamp {
                        since: 0,
                        author: "Warden".into(),
                    },
                ),
            }))
            .unwrap();
        },
        |config| config.limits.rate_gm_burst = 32,
        None,
    )
    .await;
    let mut bots = Vec::new();
    for (index, (name, _)) in players.into_iter().enumerate() {
        bots.push(fixture.enter(name, index).await.0);
    }
    let commands = [
        (1, "war list"),
        (3, "war open 7 10"),
        (2, "war waves 7"),
        (2, "war counts 7"),
        (3, "war objective 7 3 1"),
        (3, "war commanders 7"),
        (2, "event marks 7"),
        (3, "war winner 7 1"),
        (3, "war close 7"),
        (3, "war end 7"),
        (3, "points Player 12"),
        (3, "title Player 5"),
        (3, "ruler set 1 Player"),
        (3, "ruler clear 1"),
        (3, "election start 1"),
        (3, "election end 1"),
        (3, "castle owner 1 Falcons"),
        (2, "release Player"),
    ];
    for (level, line) in commands {
        let (below, authorized) = bots.split_at_mut(level);
        for bot in below {
            assert_eq!(
                command(bot, line).await,
                (false, "unknown command".into()),
                "{line}"
            );
        }
        let bot = &mut authorized[0];
        if line == "war counts 7" {
            bot.gm_command(line).unwrap();
            assert!(matches!(
                next(bot, |msg| matches!(msg, S::WarCounts(_) | S::GmResult(_))).await,
                S::WarCounts(counts) if counts.war == 7 && counts.zone == 2
                    && counts.counts == vec![p::NationCount { nation: 1, players: 0 }]
            ));
            assert!(
                matches!(next(bot, |msg| matches!(msg, S::GmResult(_))).await, S::GmResult(result) if result.ok)
            );
        } else {
            let (ok, detail) = command(bot, line).await;
            assert!(ok, "{line}: {detail}");
        }
        if line == "war objective 7 3 1" {
            let stored = fixture
                .server
                .storage()
                .stored_wars(WORLD)
                .unwrap()
                .await
                .unwrap();
            assert_eq!(stored.instances[0].owners.get(&3), Some(&1));
            assert_eq!(stored.instances[0].progress.scores.get(&1), Some(&4));
        }
    }
    fixture.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_war_13_slow_report_write_blocks_only_its_session_and_preserves_reply_order() {
    let release = war_release();
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let fixture = Fixture::launch_release(
        &release,
        &[("Admin", 1, 1), ("Witness", 1, 1), ("Citizen", 1, 1)],
        |db, _, _| {
            db.set_gm_level(
                db.get_account_by_name("Admin").unwrap().unwrap().id,
                GmLevel::Administrator,
            )
            .unwrap();
        },
        |_| {},
        Some(delay.clone()),
    )
    .await;
    let (mut admin, _) = fixture.enter("Admin", 0).await;
    let (mut witness, _) = fixture.enter("Witness", 1).await;
    let (_citizen, _) = fixture.enter("Citizen", 2).await;
    delay.set_delay(Duration::from_millis(500));
    let sql = fixture.sql();
    let report_count = || {
        sql.query_row("SELECT count(*) FROM reports", [], |row| row.get::<_, u32>(0))
            .unwrap()
    };
    let replies = |msg: &S| matches!(msg, S::ReportResult(_) | S::EventJoinResult(_));
    witness
        .send(C::Report(p::Report {
            name: "Citizen".into(),
            charge: "disturbance".into(),
        }))
        .unwrap();
    witness
        .send(C::EventJoin(p::EventJoin { war: 7, join: true }))
        .unwrap();
    assert!(
        timeout(Duration::from_millis(150), next(&mut witness, replies))
            .await
            .is_err()
    );
    assert_eq!(report_count(), 0);
    admin
        .send(C::EventJoin(p::EventJoin { war: 7, join: true }))
        .unwrap();
    assert!(
        matches!(next(&mut admin, replies).await, S::EventJoinResult(result) if result.code == p::WkcCode::NotOpen)
    );
    assert!(
        matches!(next(&mut witness, replies).await, S::ReportResult(result) if result.code == p::WkcCode::Ok)
    );
    assert_eq!(report_count(), 1);
    assert!(
        matches!(next(&mut witness, replies).await, S::EventJoinResult(result) if result.code == p::WkcCode::NotOpen)
    );

    let report = sql
        .query_row("SELECT id FROM reports", [], |row| row.get(0))
        .unwrap();
    admin
        .send(C::ReportVote(p::ReportVote {
            report,
            vote: p::ReportVoteKind::Consent,
        }))
        .unwrap();
    let vote_reply = |msg: &S| matches!(msg, S::ReportVoteResult(_));
    assert!(
        timeout(Duration::from_millis(150), next(&mut admin, vote_reply))
            .await
            .is_err()
    );
    assert!(
        matches!(next(&mut admin, vote_reply).await, S::ReportVoteResult(result) if result.code == p::WkcCode::Ok)
    );
    let voted: u32 = sql
        .query_row("SELECT count(*) FROM report_votes", [], |row| row.get(0))
        .unwrap();
    assert_eq!(voted, 1);

    delay.set_delay(Duration::ZERO);
    fixture.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_war_13_war_bucket_drops_flood_and_counts_drops() {
    use cs_net::limits::{LimitsConfig, MessageLimiter};
    use cs_proto::{MessageClass, client_message_info};
    let war = C::EventJoin(p::EventJoin { war: 7, join: true }).id();
    let mut limiter = MessageLimiter::new(&LimitsConfig::default());
    let info = client_message_info(war).unwrap();
    assert_eq!(info.class, MessageClass::War);
    for index in 0..15 {
        let expected = if index < 10 {
            cs_net::PreDecodeDecision::Accept
        } else {
            cs_net::PreDecodeDecision::Drop
        };
        assert_eq!(limiter.check(war, info), expected);
    }
    assert_eq!(limiter.counters().dropped(MessageClass::War), 5);

    let fixture =
        Fixture::launch_release(&war_release(), &[("Flooder", 1, 1)], |_, _, _| {}, |_| {}, None).await;
    let (mut bot, _) = fixture.enter("Flooder", 0).await;
    for id in 1..=15 {
        bot.send(C::EventJoin(p::EventJoin { war: id, join: true }))
            .unwrap();
    }
    for id in 1..=10 {
        assert!(
            matches!(next(&mut bot, |msg| matches!(msg, S::EventJoinResult(_))).await,
            S::EventJoinResult(reply) if reply.war == id)
        );
    }
    assert!(
        timeout(
            Duration::from_millis(250),
            next(&mut bot, |msg| matches!(msg, S::EventJoinResult(_)))
        )
        .await
        .is_err()
    );
    fixture.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn war_120_war_121_stat_derivation_and_flags_see_live_war_fields_and_range_fallback() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", PROFILE)),
        extra_files: BTreeMap::from([(
            "profile/rules/war_views.luau",
            r#"return {
                derive_stats = function(character)
                    local war = character.war
                    if war and war.id == 7 and war.state == "open"
                        and character.wars[7].state == "open"
                        and character.wars[65535] == nil and character.wars["7"] == nil and character.points == 37
                        and character.points_month == 11 and character.title == 4
                        and character.is_ruler == false and character.commander == false
                        and character.in_own_home == false and character.in_enemy_home == false
                        and character.nation_events.coin == nil then
                        return { hp_max = 777, mp_max = 20, attack_interval = 1,
                                 attack_reach = 2, values = {} }
                    end
                end,
                zone_flags = function(character, _)
                    if character.war and character.war.state == "open" then return 42 end
                    if character.war and character.war.state == "closing" then return 65536 end
                    return 1
                end,
            }"#,
        )]),
        ..Default::default()
    });
    let fixture = Fixture::launch_release(
        &release,
        &[("Admin", 1, 1), ("Visitor", 1, 2)],
        |db, ids, _| {
            db.set_gm_level(
                db.get_account_by_name("Admin").unwrap().unwrap().id,
                GmLevel::Administrator,
            )
            .unwrap();
            let mut state = db.load_character(ids[1]).unwrap().unwrap().state;
            state.standing.points = 37;
            state.standing.points_month = 11;
            state.standing.month_period = i32::MAX;
            state.standing.title = 4;
            db.save_character_state(ids[1], &state).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut gm, _) = fixture.enter("Admin", 0).await;
    assert!(command(&mut gm, "war open 7").await.0);

    let mut visitor = world(&fixture.server, fixture.tls.clone(), "Visitor").await;
    let entry = visitor.select_character(fixture.ids[1].0).await.unwrap();
    assert_eq!(entry.zone, 2);
    let ready = visitor.zone_ready(entry.zone).await.unwrap();
    assert_eq!(ready.rules.unwrap().flags, 42 << 16);
    assert_eq!(ready.stats.unwrap().hp_max, 777);

    assert!(command(&mut gm, "war close 7").await.0);
    assert!(matches!(
        next(&mut visitor, |msg| matches!(msg, S::ZoneRules(_))).await,
        S::ZoneRules(rules) if rules.flags == 0
    ));
    fixture.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn war_133_dead_join_returns_dead_and_leave_still_replies() {
    let fixture = Fixture::launch_release(
        &war_release(),
        &[("Admin", 1, 1), ("Ghost", 1, 1)],
        |db, ids, _| {
            db.set_gm_level(
                db.get_account_by_name("Admin").unwrap().unwrap().id,
                GmLevel::Administrator,
            )
            .unwrap();
            let mut state = db.load_character(ids[1]).unwrap().unwrap().state;
            state.hp = 0;
            db.save_character_state(ids[1], &state).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut admin, _) = fixture.enter("Admin", 0).await;
    let (mut ghost, _) = fixture.enter("Ghost", 1).await;
    assert!(command(&mut admin, "war open 7").await.0);
    for (join, expected) in [(true, p::WkcCode::Dead), (false, p::WkcCode::Ok)] {
        ghost.send(C::EventJoin(p::EventJoin { war: 7, join })).unwrap();
        assert!(matches!(
            next(&mut ghost, |msg| matches!(msg, S::EventJoinResult(_))).await,
            S::EventJoinResult(result) if result.code == expected && !result.joined
        ));
    }
    ghost
        .send(C::Report(p::Report {
            name: "Admin".into(),
            charge: "disturbance".into(),
        }))
        .unwrap();
    assert!(matches!(
        next(&mut ghost, |msg| matches!(msg, S::ReportResult(_))).await,
        S::ReportResult(result) if result.code == p::WkcCode::Ok
    ));
    fixture.server.shutdown().await.unwrap();
}
