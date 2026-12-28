use super::*;

pub(super) const DUTIES: &str = r#"
[[row]]
id=1
chief=true
permissions=["transfer","clan_war"]
[[row]]
id=2
[[row]]
id=3
external=true
permissions=["transfer"]
"#;

fn admin(db: &SqliteStorage, name: &str) {
    db.set_gm_level(
        db.get_account_by_name(name).unwrap().unwrap().id,
        GmLevel::Administrator,
    )
    .unwrap();
}

fn commander_release(audience: &str) -> BuiltRelease {
    let profile = format!(
        r#"
commander_duty=3
command_audience="{audience}"
[[war]]
id=7
name="war.example"
zones=[1]
nations=[1]
commanders=2
closing=[{{at=0,action="demote"}},{{at=0,action="end"}}]
notices={{commanders="war.appointed",no_commanders="war.no_commanders",commander_killed="war.commander_killed"}}
"#
    );
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", &profile)),
        extra_files: BTreeMap::from([
            ("tables/clan_duties.toml", DUTIES),
            ("tables/nations.toml", "[[row]]\nid=1\nname='nation.one'"),
            ("strings/en/nation.toml", "'nation.one' = 'One'"),
        ]),
        ..Default::default()
    })
}

fn seed_rank(db: &SqliteStorage, path: &std::path::Path, id: CharId, name: &str, rank: u16) {
    let clan = super::super::clans::seed_clan(db, &[id], name);
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE clans SET ranking = ? WHERE id = ?",
            rusqlite::params![rank, clan],
        )
        .unwrap();
}

fn command_line(bot: &Bot, text: &str) {
    bot.send_chat(p::ChatSend {
        channel: p::ChatChannel::Command,
        to: None,
        text: text.into(),
    })
    .unwrap();
}

#[tokio::test]
async fn t_war_05_ranked_chiefs_and_both_command_chat_audiences() {
    use super::super::clans::Fixture;
    for audience in ["commanders", "nation_zone"] {
        let release = commander_release(audience);
        let fixture = Fixture::launch_release(
            &release,
            &[
                ("Admin", 1, 2),
                ("Sleeping", 1, 1),
                ("Abroad", 1, 2),
                ("First", 1, 1),
                ("Second", 1, 1),
                ("Third", 1, 1),
                ("Enemy", 2, 1),
            ],
            |db, ids, path| {
                admin(db, "Admin");
                for (index, clan) in ["Dormant", "Voyagers", "Amber", "Birch", "Cedar"]
                    .into_iter()
                    .enumerate()
                {
                    seed_rank(db, path, ids[index + 1], clan, (index + 1) as u16);
                }
            },
            |_| {},
            None,
        )
        .await;
        let (mut gm, _) = fixture.enter("Admin", 0).await;
        assert!(command(&mut gm, "war open 7").await.0);
        gm.gm_command("war commanders 7").unwrap();
        next(&mut gm, |msg| {
            matches!(msg, S::Notice(notice)
            if notice.text.as_deref() == Some("war.no_commanders"))
        })
        .await;
        next(&mut gm, |msg| matches!(msg, S::GmResult(result) if result.ok)).await;
        let (mut abroad, _) = fixture.enter("Abroad", 2).await;
        let (mut first, entry) = fixture.enter("First", 3).await;
        let (mut second, _) = fixture.enter("Second", 4).await;
        let (mut third, _) = fixture.enter("Third", 5).await;
        let (mut enemy, _) = fixture.enter("Enemy", 6).await;
        assert!(command(&mut gm, "war commanders 7").await.0);
        let clans = fixture.server.clans(WORLD).unwrap();
        for (index, duty) in [(1, 1), (2, 1), (3, 3), (4, 3), (5, 1)] {
            assert_eq!(clans.membership(fixture.ids[index]).unwrap().duty, duty);
        }
        next(&mut third, |msg| {
            matches!(msg, S::EntitySocial(tag)
            if tag.id == entry.entity && tag.social.clan.as_ref().is_some_and(|clan| clan.duty == 3))
        })
        .await;
        let S::Notice(notice) = next(&mut first, |msg| {
            matches!(msg, S::Notice(notice)
            if notice.text.as_deref() == Some("war.appointed"))
        })
        .await
        else {
            unreachable!()
        };
        assert_eq!(
            notice.args,
            ["@war.example", "@nation.one", "Amber First, Birch Second"]
        );
        command_line(&third, "refused");
        next(
            &mut third,
            |msg| matches!(msg, S::ChatFail(fail) if fail.reason == p::ChatFailReason::NoChannel),
        )
        .await;

        command_line(&first, "rally");
        let rally = |msg: &S| {
            matches!(msg, S::ChatReceive(line)
            if line.channel == p::ChatChannel::Command && line.text == "rally")
        };
        next(&mut second, rally).await;
        if audience == "nation_zone" {
            next(&mut third, rally).await;
        } else {
            assert!(
                timeout(Duration::from_millis(150), next(&mut third, rally))
                    .await
                    .is_err()
            );
        }
        assert!(
            timeout(Duration::from_millis(150), next(&mut enemy, rally))
                .await
                .is_err()
        );
        assert!(
            timeout(Duration::from_millis(150), next(&mut abroad, rally))
                .await
                .is_err()
        );

        assert!(command(&mut gm, "war close 7").await.0);
        war_row(&fixture.server, |row| row.state == WarPhase::Closed).await;
        assert_eq!(clans.membership(fixture.ids[3]).unwrap().duty, 1);
        assert_eq!(clans.membership(fixture.ids[4]).unwrap().duty, 1);
        fixture.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_war_05_timed_appointment_death_transfer_and_restart() {
    let profile = r#"
commander_duty=3
[[war]]
id=7
name="war.example"
zones=[1]
nations=[1]
commanders=3
commanders_after=3
closing=[{at=900,action="end"}]
notices={commanders="war.appointed",commander_killed="war.commander_killed"}
"#;
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", profile)),
        extra_files: BTreeMap::from([
            ("tables/clan_duties.toml", DUTIES),
            ("tables/nations.toml", "[[row]]\nid=1\nname='nation.one'"),
            ("strings/en/nation.toml", "'nation.one' = 'One'"),
        ]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Admin", "First", "Second", "Third", "Heir"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    admin(&db, "Admin");
    let gm = setup(&db, "Admin", "Admin", 1, [4.0, 0.0, 4.0]);
    let first = setup(&db, "First", "@First", 1, [4.0, 0.0, 4.0]);
    let second = setup(&db, "Second", "Second", 1, [4.0, 0.0, 4.0]);
    let third = setup(&db, "Third", "Third", 1, [4.0, 0.0, 4.0]);
    let heir = setup(&db, "Heir", "Heir", 1, [4.0, 0.0, 4.0]);
    let transferred = super::super::clans::seed_clan(&db, &[second, heir], "Birch");
    seed_rank(&db, &config.storage.path, first, "Amber", 1);
    seed_rank(&db, &config.storage.path, third, "Cedar", 3);
    rusqlite::Connection::open(&config.storage.path)
        .unwrap()
        .execute("UPDATE clans SET ranking = 2 WHERE id = ?", [transferred])
        .unwrap();
    drop(db);

    let server = Server::start(config.clone()).await.unwrap();
    let (mut admin, _) = enter(&server, tls.clone(), "Admin", gm).await;
    assert!(command(&mut admin, "war open 7").await.0);
    let (mut dead, _) = enter(&server, tls.clone(), "First", first).await;
    let (mut chief, _) = enter(&server, tls.clone(), "Second", second).await;
    let (_third, _) = enter(&server, tls.clone(), "Third", third).await;
    let (_heir, _) = enter(&server, tls.clone(), "Heir", heir).await;
    // Appointment is also idempotent when manually topping up a scheduled selection.
    next(
        &mut dead,
        |msg| matches!(msg, S::Notice(notice) if notice.text.as_deref() == Some("war.appointed")),
    )
    .await;
    assert!(command(&mut admin, "war commanders 7").await.0);
    assert_eq!(
        war_row(&server, |row| row.progress.commanders.len() == 3)
            .await
            .progress
            .commanders
            .len(),
        3
    );
    assert!(command(&mut admin, "kill @First").await.0);
    let S::Notice(notice) = next(&mut chief, |msg| {
        matches!(msg, S::Notice(notice)
        if notice.text.as_deref() == Some("war.commander_killed"))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(notice.args, ["@war.example", "@nation.one", "Amber", "@@First"]);
    let clans = server.clans(WORLD).unwrap();
    assert_eq!(clans.membership(first).unwrap().duty, 1);

    chief
        .clan_transfer(p::ClanTransfer { name: "Heir".into() })
        .unwrap();
    let S::SocialResult(result) = next(&mut chief, |msg| {
        matches!(msg, S::SocialResult(result)
        if result.action == p::SocialAction::ClanTransfer)
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(result.code, p::SocialCode::Ok);
    assert_eq!(clans.membership(second).unwrap().duty, 2);
    assert!(command(&mut admin, "war close 7").await.0);
    war_row(&server, |row| row.state == WarPhase::Closing).await;
    server.shutdown().await.unwrap();

    let server = Server::start(config).await.unwrap();
    let clans = server.clans(WORLD).unwrap();
    assert_eq!(clans.membership(second).unwrap().duty, 2);
    assert_eq!(clans.membership(heir).unwrap().duty, 1);
    assert_eq!(clans.membership(third).unwrap().duty, 1);
    assert!(
        war_row(&server, |row| row.state == WarPhase::Closed)
            .await
            .progress
            .commanders
            .is_empty()
    );
    server.shutdown().await.unwrap();
}

const RANKINGS: &str = r#"
[[row]]
id=1
subject="character"
score="war.7.kills"
partition="nation"
every=0
[[row]]
id=2
subject="character"
score="stat.national_points_month"
partition="nation"
every=0
[[row]]
id=3
subject="character"
score="war.7.points"
partition="nation"
every=0
"#;

async fn read_board(bot: &mut Bot, npc: u32) -> p::Board {
    bot.interact(npc).unwrap();
    let S::Board(board) = next(bot, |msg| matches!(msg, S::Board(board) if board.npc == npc)).await else {
        unreachable!()
    };
    board
}

#[tokio::test]
async fn t_war_09_finished_tallies_rank_and_refresh_the_npc_board() {
    use super::super::clans::Fixture;
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            r#"
[board]
sections = [
    {section=1,source="ruler",rows=1},
    {section=2,source="ranking:1",rows=2},
    {section=3,source="war_heroes:7",rows=9},
    {section=4,source="war_kills:7",rows=9},
]
[[war]]
id=7
name="war.example"
zones=[1]
nations=[1]
closing=[{at=0,action="end"}]
"#,
        )),
        extra_files: BTreeMap::from([
            ("tables/rankings.toml", RANKINGS),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=7\nkind='npc'\n[[row]]\nid=8\nkind='npc'\n",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='board',action='board'}]",
            ),
            (
                "tables/npc_combat.csv",
                "id,hp_max,feature,menu\n7,20,board,\n8,20,,1\n",
            ),
            (
                "zones/synthetic-second.cszsrv",
                "format=1\nstart={position=[4,0,4],heading=0}\n[[spawn]]\ntemplate=7\nposition=[4,0,5]\n[[spawn]]\ntemplate=8\nposition=[4,0,6]\n",
            ),
        ]),
        ..Default::default()
    });
    let fixture = Fixture::launch_release(
        &release,
        &[("Admin", 1, 2), ("Alice", 1, 2), ("Bobby", 1, 2)],
        |db, ids, _| {
            admin(db, "Admin");
            for (index, monthly) in [(1, 5), (2, 10)] {
                let mut saved = db.load_character(ids[index]).unwrap().unwrap().state;
                saved.standing.points_month = monthly;
                db.save_character_state(ids[index], &saved).unwrap();
            }
            for opened in [1, 3] {
                let mut instance = reward_instance(WarPhase::Open, opened);
                instance.tallies = BTreeMap::from([
                    (
                        ids[1],
                        cs_storage::WarTally {
                            nation: 1,
                            kills: 4,
                            points: 1,
                            ..Default::default()
                        },
                    ),
                    (
                        ids[2],
                        cs_storage::WarTally {
                            nation: 1,
                            kills: 1,
                            points: 10,
                            ..Default::default()
                        },
                    ),
                ]);
                let mut commit = store_instance(db, instance);
                commit.instance.state = WarPhase::Closed;
                commit.result = Some(cs_storage::WarResult {
                    closed: opened + 1,
                    cleared: false,
                    scores: Default::default(),
                    top_three: Default::default(),
                });
                db.commit_war(&commit).unwrap();
            }
        },
        |_| {},
        None,
    )
    .await;
    let (mut gm, _) = fixture.enter("Admin", 0).await;
    let mut player = world(&fixture.server, fixture.tls.clone(), "Alice").await;
    let entry = player.select_character(fixture.ids[1].0).await.unwrap();
    let zone = player.zone_ready(entry.zone).await.unwrap();
    let npc = zone.entities.iter().find(|entity| entity.template == 7).unwrap();

    let initial = read_board(&mut player, npc.id).await;
    let menu_npc = zone
        .entities
        .iter()
        .find(|entity| entity.template == 8)
        .unwrap()
        .id;
    player.interact(menu_npc).unwrap();
    next(
        &mut player,
        |msg| matches!(msg, S::NpcMenu(menu) if menu.npc == menu_npc),
    )
    .await;
    player.npc_menu_choice(menu_npc, 1, 0).unwrap();
    let S::Board(from_menu) = next(
        &mut player,
        |msg| matches!(msg, S::Board(board) if board.npc == menu_npc),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(from_menu.sections, initial.sections);
    assert_eq!(initial.sections.len(), 4);
    assert!(initial.sections[0].rows.is_empty());
    assert!(initial.sections[1].rows.is_empty());
    assert_eq!(
        (
            initial.sections[2].rows[0].name.as_str(),
            initial.sections[2].rows[0].value
        ),
        ("Bobby", Some(10))
    );
    assert_eq!(
        (
            initial.sections[3].rows[0].name.as_str(),
            initial.sections[3].rows[0].value
        ),
        ("Alice", Some(4))
    );
    for (id, winner) in [(1, "Alice"), (2, "Bobby"), (3, "Bobby")] {
        assert!(command(&mut gm, &format!("ranking compute {id}")).await.0);
        player
            .ranking_request(p::RankingRequest {
                ranking: id,
                nation: 1,
                page: 0,
            })
            .unwrap();
        let S::RankingPage(page) = next(
            &mut player,
            |msg| matches!(msg, S::RankingPage(page) if page.ranking == id),
        )
        .await
        else {
            unreachable!()
        };
        assert_eq!(page.entries[0].name, winner);
        sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(
        read_board(&mut player, npc.id).await.sections[1].rows[0].name,
        "Alice"
    );

    assert!(command(&mut gm, "war open 7").await.0);
    assert!(command(&mut gm, "war close 7").await.0);
    next(
        &mut player,
        |msg| matches!(msg, S::WarState(state) if state.state == p::WarPhase::Closed),
    )
    .await;
    let updated = read_board(&mut player, npc.id).await;
    // The new result has no tallies. Older results retain their three-row slots.
    assert_eq!(
        updated.sections[3]
            .rows
            .iter()
            .map(|row| row.row)
            .collect::<Vec<_>>(),
        [3, 4, 6, 7]
    );
    assert!(command(&mut gm, "ranking compute 1").await.0);
    assert!(read_board(&mut player, npc.id).await.sections[1].rows.is_empty());
    fixture.server.shutdown().await.unwrap();
}

async fn challenge(from: &Bot, to: &mut Bot, name: &str, kind: p::ClanWarKind) -> u32 {
    from.clan_war_declare(p::ClanWarDeclare {
        target: None,
        name: Some(name.into()),
        kind,
    })
    .unwrap();
    let S::ClanWarChallenged(view) = next(to, |msg| matches!(msg, S::ClanWarChallenged(_))).await else {
        unreachable!()
    };
    view.challenge
}

async fn change_zone(bot: &mut Bot, zone: u16) {
    next(
        bot,
        |msg| matches!(msg, S::ZoneChange(change) if change.zone == zone),
    )
    .await;
    timeout(WAIT, bot.zone_ready(zone)).await.unwrap().unwrap();
}

fn battle_release() -> BuiltRelease {
    use cs_formats::zone::{Area, AreaAction, AreaShape};
    let mut zone = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    zone.header.sub_cell_size = 32.0;
    zone.areas = [(7, [6.0, 4.0]), (8, [8.0, 4.0]), (9, [10.0, 4.0])]
        .map(|(code, center)| Area {
            code,
            shape: AreaShape::Circle { center, radius: 0.5 },
            action: AreaAction::None,
            colour: 0,
            timing: [0.0; 3],
            keep_effect: false,
            text: String::new(),
        })
        .into();
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            "[clan_battle]\nzones=[2]\nareas=[7,8]\nstands=9\nmax_seconds=60",
        )),
        replace_assets: BTreeMap::from([("zones/synthetic.cszone", zone.to_bytes().unwrap())]),
        ..Default::default()
    })
}

#[tokio::test]
async fn war_082_battle_rechecks_reservation_and_returns_living_and_dead_rosters() {
    use super::super::clans::{Fixture, seed_clan};
    let release = battle_release();
    let fixture = Fixture::launch_release(
        &release,
        &[
            ("Admin", 1, 2),
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Darryl", 1, 1),
            ("Reserve", 1, 1),
        ],
        |db, ids, _| {
            admin(db, "Admin");
            seed_clan(db, &[ids[1]], "Amber");
            seed_clan(db, &[ids[2], ids[5]], "Birch");
            seed_clan(db, &[ids[3]], "Cedar");
            seed_clan(db, &[ids[4]], "Dogwood");
        },
        |_| {},
        None,
    )
    .await;
    let (mut gm, _) = fixture.enter("Admin", 0).await;
    let (mut a, _) = fixture.enter("Alice", 1).await;
    let (mut b, be) = fixture.enter("Bobby", 2).await;
    let (c, _) = fixture.enter("Carol", 3).await;
    let (mut d, _) = fixture.enter("Darryl", 4).await;
    let (mut reserve, _) = fixture.enter("Reserve", 5).await;
    let ab = challenge(&a, &mut b, "Bobby", p::ClanWarKind::Battle).await;
    let cd = challenge(&c, &mut d, "Darryl", p::ClanWarKind::Battle).await;
    b.clan_war_answer(p::ClanWarAnswer {
        challenge: ab,
        accept: true,
    })
    .unwrap();
    next(
        &mut a,
        |msg| matches!(msg, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
    )
    .await;
    d.clan_war_answer(p::ClanWarAnswer {
        challenge: cd,
        accept: true,
    })
    .unwrap();
    next(&mut d, |msg| {
        matches!(msg, S::SocialResult(result)
        if result.action == p::SocialAction::ClanBattle && result.code == p::SocialCode::Unavailable)
    })
    .await;
    change_zone(&mut a, 2).await;
    change_zone(&mut b, 2).await;
    change_zone(&mut reserve, 2).await;

    assert!(command(&mut gm, "kill Bobby").await.0);
    next(
        &mut b,
        |msg| matches!(msg, S::Death(death) if death.id == be.entity),
    )
    .await;
    next(
        &mut b,
        |msg| matches!(msg, S::Teleport(point) if point.position[0] == 10.0),
    )
    .await;
    b.respawn_request().unwrap();
    assert!(
        timeout(
            Duration::from_millis(250),
            next(&mut b, |msg| matches!(msg, S::Respawn(_)))
        )
        .await
        .is_err()
    );
    assert!(command(&mut gm, "kill Reserve").await.0);
    next(&mut a, |msg| {
        matches!(msg, S::ClanWarState(state)
        if state.state == p::ClanWarPhase::Ended && state.result == Some(p::ClanWarResult::Won))
    })
    .await;
    change_zone(&mut a, 1).await;
    change_zone(&mut b, 1).await;
    change_zone(&mut reserve, 1).await;

    let available_again = challenge(&c, &mut d, "Darryl", p::ClanWarKind::Battle).await;
    assert_ne!(available_again, cd);
    fixture.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn war_082_interrupted_battle_draw_returns_online_and_offline_members() {
    use super::super::clans::seed_clan;
    use cs_storage::{
        clans as store,
        world::{WorldRequest, WorldResponse},
    };

    let release = battle_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["First", "Second", "Reserve"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let first = setup(&db, "First", "First", 1, [4.0, 0.0, 4.0]);
    let second = setup(&db, "Second", "Second", 1, [5.0, 0.0, 4.0]);
    let reserve = setup(&db, "Reserve", "Reserve", 1, [4.0, 0.0, 5.0]);
    db.move_character(first, 1, [4.0, 0.0, 4.0], 0.5).unwrap();
    db.move_character(reserve, 1, [4.0, 0.0, 5.0], 1.25).unwrap();
    seed_clan(&db, &[first, reserve], "Amber");
    seed_clan(&db, &[second], "Birch");
    let server = Server::start(config.clone()).await.unwrap();
    let (mut a, a_origin) = enter(&server, tls.clone(), "First", first).await;
    let (mut b, b_origin) = enter(&server, tls.clone(), "Second", second).await;
    let (mut c, c_origin) = enter(&server, tls.clone(), "Reserve", reserve).await;
    let challenge = challenge(&a, &mut b, "Second", p::ClanWarKind::Battle).await;
    b.clan_war_answer(p::ClanWarAnswer {
        challenge,
        accept: true,
    })
    .unwrap();
    change_zone(&mut a, 2).await;
    change_zone(&mut b, 2).await;
    change_zone(&mut c, 2).await;
    let rows = db.load_battle_returns(WORLD).unwrap();
    assert_eq!(rows.len(), 3);
    let conflict = rows[0].conflict;
    for (row, (id, origin)) in
        rows.iter()
            .zip([(first, &a_origin), (second, &b_origin), (reserve, &c_origin)])
    {
        assert_eq!((row.character, row.conflict, row.arena_zone), (id, conflict, 2));
        assert_eq!(
            (row.origin_zone, row.position, row.heading),
            (origin.zone, origin.position, origin.heading)
        );
    }
    assert!(matches!(
        timeout(WAIT, c.logout()).await.unwrap().unwrap(),
        cs_bot::LeaveAnswer::Disconnected(p::DisconnectReason::Other)
    ));
    server.shutdown().await.unwrap();
    for id in [first, second, reserve] {
        assert_eq!(db.load_character(id).unwrap().unwrap().state.zone, 2);
    }

    // Delay the first end-hook attempt long enough for one member to reconnect in the arena.
    let sql = rusqlite::Connection::open(&config.storage.path).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER delay_draw BEFORE UPDATE OF ended ON clan_wars
                       BEGIN SELECT RAISE(ABORT, 'delay draw'); END;",
    )
    .unwrap();
    let server = Server::start(config.clone()).await.unwrap();
    let (mut a, entry) = enter(&server, tls.clone(), "First", first).await;
    assert_eq!(entry.zone, 2);
    sql.execute_batch("DROP TRIGGER delay_draw").unwrap();
    next(&mut a, |msg| {
        matches!(msg, S::ClanWarState(state)
        if state.state == p::ClanWarPhase::Ended && state.result == Some(p::ClanWarResult::Draw))
    })
    .await;
    let S::ZoneChange(returned) = next(&mut a, |msg| matches!(msg, S::ZoneChange(_))).await else {
        unreachable!();
    };
    assert_eq!(
        (returned.zone, returned.position, returned.heading),
        (a_origin.zone, a_origin.position, a_origin.heading)
    );
    timeout(WAIT, a.zone_ready(returned.zone)).await.unwrap().unwrap();
    let WorldResponse::Clan(store::Response::Snapshot {
        active_wars,
        finished_wars,
        ..
    }) = db
        .world_request(&WorldRequest::Clan(Box::new(store::Request::Load(WORLD))))
        .unwrap()
    else {
        unreachable!();
    };
    assert!(active_wars.is_empty());
    let end = finished_wars[0].end.as_ref().unwrap();
    assert_eq!(
        (end.id, end.outcome, end.by_surrender),
        (conflict, store::Outcome::Draw, false)
    );
    timeout(WAIT, async {
        while db.load_battle_returns(WORLD).unwrap().len() == 3 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(db.load_battle_returns(WORLD).unwrap(), rows[1..]);
    assert_eq!(db.load_character(reserve).unwrap().unwrap().state.zone, 2);

    let (_b, b_entry) = enter(&server, tls.clone(), "Second", second).await;
    assert_eq!(
        (b_entry.zone, b_entry.position, b_entry.heading),
        (b_origin.zone, b_origin.position, b_origin.heading)
    );

    sql.execute_batch(
        "CREATE TRIGGER delay_ack BEFORE DELETE ON battle_returns
                       BEGIN SELECT RAISE(ABORT, 'delay acknowledgement'); END;",
    )
    .unwrap();
    let (mut c, c_entry) = enter(&server, tls, "Reserve", reserve).await;
    assert_eq!(
        (c_entry.zone, c_entry.position, c_entry.heading),
        (c_origin.zone, c_origin.position, c_origin.heading)
    );
    let saved = db.load_character(reserve).unwrap().unwrap().state;
    assert_eq!(
        (saved.zone, saved.position, saved.heading),
        (c_origin.zone, c_origin.position, c_origin.heading)
    );
    assert_eq!(db.load_battle_returns(WORLD).unwrap(), rows[2..]);
    assert!(matches!(
        timeout(WAIT, c.logout()).await.unwrap().unwrap(),
        cs_bot::LeaveAnswer::Disconnected(p::DisconnectReason::Other)
    ));
    sql.execute_batch("DROP TRIGGER delay_ack").unwrap();
    timeout(WAIT, async {
        while !db.load_battle_returns(WORLD).unwrap().is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn war_083_clan_war_makes_same_nation_enemies_and_supplies_kill_scores() {
    use super::super::clans::{Fixture, seed_clan};
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", "[clans.war]\nduration=3")),
        extra_files: BTreeMap::from([(
            "profile/rules/conflict.luau",
            r#"
return {
    clan_war_result = function(kind, a, b, kills, scores)
        if kind == "war" and kills[tostring(a.id)] == 1 and kills[tostring(b.id)] == 0 then
            return "win_a"
        end
        return "draw"
    end,
}
"#,
        )]),
        ..Default::default()
    });
    let fixture = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids, _| {
            seed_clan(db, &[ids[0]], "Amber");
            seed_clan(db, &[ids[1]], "Birch");
            let mut target = db.load_character(ids[1]).unwrap().unwrap().state;
            target.hp = 1;
            db.save_character_state(ids[1], &target).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, _) = fixture.enter("Alice", 0).await;
    let (mut b, be) = fixture.enter("Bobby", 1).await;
    let id = challenge(&a, &mut b, "Bobby", p::ClanWarKind::War).await;
    b.clan_war_answer(p::ClanWarAnswer {
        challenge: id,
        accept: true,
    })
    .unwrap();
    next(
        &mut a,
        |msg| matches!(msg, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
    )
    .await;
    a.attack_start(be.entity).unwrap();
    next(
        &mut b,
        |msg| matches!(msg, S::Death(death) if death.id == be.entity),
    )
    .await;
    let S::ClanWarState(ended) = next(&mut a, |msg| {
        matches!(msg, S::ClanWarState(state)
        if state.state == p::ClanWarPhase::Ended)
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(ended.result, Some(p::ClanWarResult::Won));
    fixture.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn spec_61_king_updates_standing_for_the_owner_and_viewers() {
    use super::super::clans::Fixture;
    let fixture = Fixture::launch_release(
        &commander_release("commanders"),
        &[("Alice", 1, 2), ("Bobby", 1, 2)],
        |_, _, _| {},
        |_| {},
        None,
    )
    .await;
    let (mut king, entry) = fixture.enter("Alice", 0).await;
    let (mut viewer, _) = fixture.enter("Bobby", 1).await;
    fixture
        .server
        .set_king_for_test(WORLD, fixture.ids[0], true)
        .await
        .unwrap();
    for bot in [&mut king, &mut viewer] {
        next(bot, |msg| {
            matches!(msg, S::EntityStanding(view) if view.id == entry.entity
            && view.standing == (p::Standing { title: 1, flags: 1 }))
        })
        .await;
    }
    fixture.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn spec_61_command_rank_uses_the_open_wars_external_duty() {
    use super::super::clans::{Fixture, seed_clan};
    let fixture = Fixture::launch_release(
        &commander_release("commanders"),
        &[("Admin", 1, 2), ("Alice", 1, 2)],
        |db, ids, _| {
            admin(db, "Admin");
            seed_clan(db, &[ids[1]], "Amber");
        },
        |_| {},
        None,
    )
    .await;
    let (mut gm, _) = fixture.enter("Admin", 0).await;
    let (_chief, _) = fixture.enter("Alice", 1).await;
    assert!(
        fixture
            .server
            .set_command_rank_for_test(WORLD, fixture.ids[1])
            .await
            .is_err()
    );
    assert!(command(&mut gm, "war open 7").await.0);
    fixture
        .server
        .set_command_rank_for_test(WORLD, fixture.ids[1])
        .await
        .unwrap();
    let clans = fixture.server.clans(WORLD).unwrap();
    assert_eq!(clans.membership(fixture.ids[1]).unwrap().duty, 3);
    assert!(command(&mut gm, "war close 7").await.0);
    war_row(&fixture.server, |row| row.state == WarPhase::Closed).await;
    assert_eq!(clans.membership(fixture.ids[1]).unwrap().duty, 1);
    fixture.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn war_082_zones_without_areas_gather_clans_at_start_points() {
    use super::super::clans::{Fixture, seed_clan};
    // Q-1010: `areas` and `stands` are optional as a pair. Without them the battle still starts, and both
    // clans arrive at the zone's start points (here the synthetic zone's single start, for both sides).
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", "[clan_battle]\nzones=[2]\nmax_seconds=60")),
        ..Default::default()
    });
    let fixture = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids, _| {
            seed_clan(db, &[ids[0]], "Amber");
            seed_clan(db, &[ids[1]], "Birch");
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, _) = fixture.enter("Alice", 0).await;
    let (mut b, _) = fixture.enter("Bobby", 1).await;
    let ab = challenge(&a, &mut b, "Bobby", p::ClanWarKind::Battle).await;
    b.clan_war_answer(p::ClanWarAnswer {
        challenge: ab,
        accept: true,
    })
    .unwrap();
    next(
        &mut a,
        |msg| matches!(msg, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
    )
    .await;
    change_zone(&mut a, 2).await;
    change_zone(&mut b, 2).await;
    fixture.server.shutdown().await.unwrap();
}

/// Duels and clan battles that only move (Q-2490) in zone 2. Its middle (area 11, a circle of 3 m
/// about (16, 16)) is safe; its ring (area 12, 2 m about (24, 16)) lets everyone strike everyone.
/// The duel areas are points in the middle, 1 m apart; a clan battle's challenger goes to the point
/// (6, 4), the accepting member to (8, 4) and the idle members to (10, 4), `clan_battle.places` and
/// `.members_place` rectangles of size 0 that no area names (Q-2508).
#[cfg(feature = "test-hooks")]
fn moving_release() -> BuiltRelease {
    use cs_formats::zone::{Area, AreaAction, AreaShape};
    let mut zone = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    zone.header.sub_cell_size = 32.0;
    zone.areas = [(11, [16.0, 16.0], 3.0), (12, [24.0, 16.0], 2.0)]
        .map(|(code, center, radius)| Area {
            code,
            shape: AreaShape::Circle { center, radius },
            action: AreaAction::None,
            colour: 0,
            timing: [0.0; 3],
            keep_effect: false,
            text: String::new(),
        })
        .into();
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            "[duel]\nmode = 'move'\nzones = [1, 2]\narenas = [2]\nsame_zone = true\n\
             areas = [[15.5,16,15.5,16],[16.5,16,16.5,16]]\n\
             [clan_battle]\nmode = 'move'\nzones = [2]\nplaces = [[6,4,6,4],[8,4,8,4]]\n\
             members_place = [10,4,10,4]\n",
        )),
        extra_files: BTreeMap::from([
            (
                "tables/hostility_areas.toml",
                "[[row]]\ncode=11\nplayers='never'\nnpcs='never'\n[[row]]\ncode=12\nplayers='all'\nnpcs='never'",
            ),
            (
                "profile/rules/duel.luau",
                r#"return {
                hit_chance = function() return "normal" end,
                damage = function() return {hp = 1000, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
                party_level_ok = function() return true end,
            }"#,
            ),
        ]),
        replace_assets: BTreeMap::from([("zones/synthetic.cszone", zone.to_bytes().unwrap())]),
        ..Default::default()
    })
}

/// T-WAR-10 (WAR-081, WAR-082, Q-2490, Q-2508): with `duel.mode` and `clan_battle.mode` = `move`, two duel
/// pairs accept at once and all four arrive at their points with `DuelState { none, ok }`; a strike
/// there follows the zone's row and areas alone (refused in the safe middle, landing in the ring);
/// one dies as anywhere, and nobody is moved back after 300 s. A clan challenge brings the two chiefs
/// to their places and the idle members to the members place, three points no area names (Q-2508),
/// and leaves out one in a party, one trading and one in another zone.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_war_10_duels_and_clan_battles_that_only_move() {
    use super::super::clans::{Fixture, seed_clan};
    use cs_server::server::{CombatTestCommand, CombatTestReply};
    use p::{DuelPhase as Phase, WkcCode as Code};
    const START: i64 = 1_000_000;
    let release = moving_release();
    let mut clock = None;
    let fixture = Fixture::launch_release(
        &release,
        &[
            ("Admin", 1, 1),
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Cecil", 1, 1),
            ("Doris", 1, 1),
            ("Carol", 1, 1),
            ("Cyril", 1, 1),
            ("Clara", 1, 1),
            ("Ollie", 1, 1),
            ("Darryl", 1, 1),
            ("Dina", 1, 1),
            ("Dave", 1, 2),
            ("Tess", 1, 1),
        ],
        |db, ids, _| {
            admin(db, "Admin");
            seed_clan(db, &[ids[5], ids[6], ids[7]], "Cedar");
            seed_clan(db, &[ids[9], ids[10], ids[11]], "Dogwood");
        },
        |config| clock = Some(config.war.set_clock_for_test(START)),
        None,
    )
    .await;
    let clock = clock.unwrap();
    let mut bots = Vec::new();
    for (index, name) in [
        "Admin", "Alice", "Bobby", "Cecil", "Doris", "Carol", "Cyril", "Clara", "Ollie", "Darryl", "Dina",
        "Dave", "Tess",
    ]
    .into_iter()
    .enumerate()
    {
        bots.push(fixture.enter(name, index).await);
    }
    let [
        (mut gm, _),
        (mut alice, _),
        (mut bobby, bobby_entered),
        (mut cecil, _),
        (mut doris, _),
        (mut carol, _),
        (mut cyril, _),
        (mut clara, _),
        (mut ollie, _),
        (mut darryl, _),
        (mut dina, _),
        (mut dave, _),
        (mut tess, tess_entered),
    ]: [(Bot, _); 13] = bots.try_into().unwrap_or_else(|_| unreachable!());
    let duel_reply = async |bot: &mut Bot, phase: Phase, code: Code| {
        let S::DuelState(reply) = next(bot, |m| matches!(m, S::DuelState(_))).await else {
            unreachable!()
        };
        assert_eq!((reply.state, reply.code, reply.result), (phase, code, None));
    };
    let arrival = async |bot: &mut Bot, zone: u16, [x, z]: [f32; 2]| {
        let S::ZoneChange(change) = next(bot, |m| matches!(m, S::ZoneChange(_))).await else {
            unreachable!()
        };
        assert_eq!(
            (change.zone, change.position[0], change.position[2]),
            (zone, x, z)
        );
        timeout(WAIT, bot.zone_ready(zone)).await.unwrap().unwrap();
    };

    // Two duels accepted at once: each of the four gets `none, ok` and arrives at its point.
    for (from, to, name) in [(&alice, &mut bobby, "Bobby"), (&cecil, &mut doris, "Doris")] {
        from.send(C::DuelChallenge(p::DuelChallenge { target: name.into() }))
            .unwrap();
        duel_reply(to, Phase::Challenged, Code::Ok).await;
    }
    duel_reply(&mut alice, Phase::Waiting, Code::Ok).await;
    duel_reply(&mut cecil, Phase::Waiting, Code::Ok).await;
    for bot in [&bobby, &doris] {
        bot.send(C::DuelAnswer(p::DuelAnswer { accept: true })).unwrap();
    }
    for (bot, point) in [
        (&mut alice, [15.5, 16.0]),
        (&mut bobby, [16.5, 16.0]),
        (&mut cecil, [15.5, 16.0]),
        (&mut doris, [16.5, 16.0]),
    ] {
        // The move and the reply can arrive in either order.
        let (mut told, mut changed) = (false, false);
        while !(told && changed) {
            match next(bot, |m| matches!(m, S::DuelState(_) | S::ZoneChange(_))).await {
                S::DuelState(reply) => {
                    assert_eq!(
                        (reply.state, reply.code, reply.result),
                        (Phase::None, Code::Ok, None)
                    );
                    told = true;
                }
                S::ZoneChange(change) => {
                    assert_eq!(
                        (change.zone, change.position[0], change.position[2]),
                        (2, point[0], point[1])
                    );
                    changed = true;
                }
                _ => unreachable!(),
            }
        }
        timeout(WAIT, bot.zone_ready(2)).await.unwrap().unwrap();
    }
    let vitals = async |entity| match fixture
        .server
        .test_combat(WORLD, 2, CombatTestCommand::PlayerVitals(entity))
        .await
    {
        Some(CombatTestReply::PlayerVitals { hp, .. }) => hp,
        other => panic!("{other:?}"),
    };
    // The middle is safe.
    let before = vitals(bobby_entered.entity).await;
    alice.attack_start(bobby_entered.entity).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        vitals(bobby_entered.entity).await,
        before,
        "a strike landed in the safe middle"
    );
    alice.attack_stop().unwrap();
    // The ring is not: Bobby dies there, a death like any other.
    gm.gm_command("goto 2 24 16").unwrap();
    next(
        &mut gm,
        |m| matches!(m, S::ZoneChange(change) if change.zone == 2),
    )
    .await;
    timeout(WAIT, gm.zone_ready(2)).await.unwrap().unwrap();
    for (bot, name) in [(&mut alice, "Alice"), (&mut bobby, "Bobby")] {
        assert!(command(&mut gm, &format!("summon {name}")).await.0);
        next(
            bot,
            |m| matches!(m, S::Teleport(point) if point.position[0] == 24.0),
        )
        .await;
    }
    alice.attack_start(bobby_entered.entity).unwrap();
    next(
        &mut bobby,
        |m| matches!(m, S::Death(death) if death.id == bobby_entered.entity),
    )
    .await;
    clock.set(START + 301);
    for bot in [&mut alice, &mut bobby] {
        assert!(
            timeout(
                Duration::from_millis(300),
                next(bot, |m| matches!(m, S::DuelState(_) | S::ZoneChange(_)))
            )
            .await
            .is_err()
        );
    }
    assert_eq!(vitals(bobby_entered.entity).await, 0);

    // Clara is in a party, Dina trades, Dave is in zone 2.
    clara
        .party_invite(p::PartyInvite { name: "Ollie".into() })
        .unwrap();
    let S::PartyInvited(invitation) = next(&mut ollie, |m| matches!(m, S::PartyInvited(_))).await else {
        unreachable!()
    };
    ollie
        .party_answer(p::PartyAnswer {
            from: invitation.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    next(
        &mut clara,
        |m| matches!(m, S::PartyMember(member) if member.member.name == "Ollie"),
    )
    .await;
    dina.ask_trade(tess_entered.entity).unwrap();
    next(&mut tess, |m| matches!(m, S::TradeAsked(_))).await;
    tess.answer_trade(true).unwrap();
    next(
        &mut dina,
        |m| matches!(m, S::TradeState(state) if state.state == p::TradePhase::Open),
    )
    .await;
    let cd = challenge(&carol, &mut darryl, "Darryl", p::ClanWarKind::Battle).await;
    darryl
        .clan_war_answer(p::ClanWarAnswer {
            challenge: cd,
            accept: true,
        })
        .unwrap();
    for bot in [&mut carol, &mut darryl] {
        next(
            bot,
            |m| matches!(m, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
        )
        .await;
    }
    arrival(&mut carol, 2, [6.0, 4.0]).await;
    arrival(&mut darryl, 2, [8.0, 4.0]).await;
    arrival(&mut cyril, 2, [10.0, 4.0]).await;
    for bot in [&mut clara, &mut dina, &mut dave] {
        assert!(
            timeout(
                Duration::from_millis(300),
                next(bot, |m| matches!(m, S::ZoneChange(_) | S::Teleport(_)))
            )
            .await
            .is_err()
        );
    }
    fixture.server.shutdown().await.unwrap();
}
