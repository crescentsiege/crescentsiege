use cs_bot::proto::{
    AllianceAnswer, AllianceInvite, AllianceRemove, ClanDonate, ClanMethod, ClanMethodSet, ClanWarAnswer,
    ClanWarDeclare, ClanWarKind, ClanWarPhase, ClanWarResult, EntityId, RankingRequest, SymbolRequest,
    SymbolUpload,
};
use cs_server::clans::api::{ClanRelation, ConflictResult, ConflictScores, RankingSubject};
use cs_storage::{GmLevel, StatValue};

use super::*;
use crate::network_support::with_paused_time;

async fn points(bot: &mut Bot) -> cs_bot::proto::ClanPoints {
    receive(bot, |message| match message {
        ServerMessage::ClanPoints(points) => Some(points),
        _ => None,
    })
    .await
}

async fn donate_with_paused_time(
    bot: &mut Bot,
    server: &Server,
    character: CharId,
    entity: EntityId,
    amount: u64,
) -> cs_bot::proto::ClanPoints {
    bot.clan_donate(ClanDonate { amount }).unwrap();
    // TargetHp passes through the same zone mailbox after ClanDonate.
    bot.target_hp(entity).unwrap();
    let mut receipt = None;
    let mut advanced = false;
    let mut confirmed = false;
    while !advanced || !confirmed {
        match bot.recv().await.unwrap() {
            ServerMessage::TargetHp(reply) if reply.id == entity => {
                // This read queues behind the character's donation write. The
                // following tick can publish the receipt inside the cooldown.
                let _ = server.storage().load_character(character).unwrap().await.unwrap();
                tokio::time::advance(Duration::from_millis(100)).await;
                advanced = true;
            }
            ServerMessage::ClanPoints(points) => receipt = Some(points),
            ServerMessage::SocialResult(reply) if reply.action == SocialAction::ClanDonate => {
                assert_eq!((reply.code, reply.amount), (SocialCode::Ok, Some(amount)));
                assert!(receipt.is_some(), "donation result arrived before ClanPoints");
                confirmed = true;
            }
            _ => {}
        }
    }
    receipt.unwrap()
}

#[tokio::test]
async fn t_css_07_points_windows_donation_method_and_grade() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "social",
            "[clans]\npoints_counter='clan_credit'\ndonate_max=100\ndonate_min_counter=25\n             donate_interval=0.2\ngrades=[{points=25,grade=1}]",
        )),
        extra_files: BTreeMap::from([
            ("tables/stats.toml", "[[row]]\nid=31\nkey='clan_credit'"),
            (
                "profile/rules/clan_points.luau",
                "return {clan_auto_share = function(character, clan, gain) return math.floor(gain / 3) end}",
            ),
        ]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids, _| {
            seed_clan(db, &ids[..2], "Blue");
            let mut state = db.load_character(ids[1]).unwrap().unwrap().state;
            state.stats.push(StatValue { id: 31, value: 60 });
            db.save_character_state(ids[1], &state).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, bob) = f.enter("Bobby", 1).await;
    let (mut c, _) = f.enter("Carol", 2).await;
    c.clan_points_request().unwrap();
    assert!(!points(&mut c).await.ok);
    b.clan_points_request().unwrap();
    let before = points(&mut b).await;
    assert_eq!(
        (before.counter, before.points, before.method),
        (60, 0, ClanMethod::Free)
    );
    with_paused_time(async {
        let donated = donate_with_paused_time(&mut b, &f.server, f.ids[1], bob.entity, 26).await;
        assert_eq!((donated.counter, donated.points), (34, 26));

        // The helper advanced 100 ms. Try again at 199 ms.
        tokio::time::advance(Duration::from_millis(99)).await;
        b.clan_donate(ClanDonate { amount: 1 }).unwrap();
        result(&mut b, SocialAction::ClanDonate, SocialCode::TooSoon).await;
        b.clan_donations_request().unwrap();
        let donations = receive(&mut b, |message| match message {
            ServerMessage::ClanDonations(list) => Some(list.entries),
            _ => None,
        })
        .await;
        assert_eq!((donations[0].name.as_str(), donations[0].donated), ("Bobby", 26));

        tokio::time::advance(Duration::from_millis(1)).await;
        let donated = donate_with_paused_time(&mut b, &f.server, f.ids[1], bob.entity, 1).await;
        assert_eq!((donated.counter, donated.points), (33, 27));
    })
    .await;
    a.clan_method_set(ClanMethodSet {
        method: ClanMethod::Auto,
    })
    .unwrap();
    let after = points(&mut a).await;
    assert_eq!((after.points, after.method), (27, ClanMethod::Auto));
    result(&mut a, SocialAction::ClanMethod, SocialCode::Ok).await;
    let api = f.server.clans(WORLD).unwrap();
    assert_eq!(api.membership(f.ids[1]).unwrap().grade, 1);
    use cs_script::{Value, View};
    let character = Value::View(View::new([
        ("race", Value::Int(1)),
        ("class", Value::Int(1)),
        ("level", Value::Int(3)),
        ("zone", Value::Int(1)),
        ("stats", Value::map::<&str>([])),
        ("equipment", Value::map::<&str>([])),
    ]));
    assert_eq!(
        api.report_counter_gain(f.ids[1], "clan_credit", 9, &character)
            .await
            .unwrap(),
        6
    );
    let saved = f
        .sql()
        .query_row("SELECT points FROM clans WHERE name = 'Blue'", [], |row| {
            row.get::<_, [u8; 8]>(0)
        })
        .unwrap();
    assert_eq!(u64::from_be_bytes(saved), 30);
    f.server.shutdown().await.unwrap();
}

async fn national_point_stats(bot: &mut Bot, expected: (i32, i32)) {
    let stats = receive(bot, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats.stats),
        _ => None,
    })
    .await;
    assert_eq!(national_point_values(&stats), expected);
}

fn national_point_values(stats: &[cs_proto::StatValue]) -> (i32, i32) {
    let stat = |id| stats.iter().find(|stat| stat.id == id).unwrap().value;
    (stat(31), stat(32))
}

fn national_points_release(rules: &str) -> BuiltRelease {
    national_points_release_with(rules, "")
}

/// The national-points release with extra `[clans]` keys.
fn national_points_release_with(rules: &str, clans: &str) -> BuiltRelease {
    let social = format!("[clans]\npoints_counter='war_credit'\ndonate_interval=0\n{clans}");
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','social','war']",
            ),
            ("profile/social.toml", social.as_str()),
            (
                "profile/war.toml",
                r#"
[points]
stat = "war_credit"
min = 10
max = 65
month_reset = false
"#,
            ),
            (
                "tables/stats.toml",
                "[[row]]
id=31
key='war_credit'
[[row]]
id=32
key='national_points_month'",
            ),
            ("profile/rules/clan_points.luau", rules),
        ]),
        ..Default::default()
    })
}

// T-CSS-07 and WAR-074 exercise the same counter for clan requests and WAR-042 awards.
#[tokio::test]
async fn t_css_07_national_points_donate_share_and_refund() {
    let release = national_points_release(
        r#"
return {
    clan_donation = function(character, clan, amount)
        if character.points == 60 and character.counters.war_credit == 60 then
            return { take = amount, add = amount }
        end
        return { take = 0, add = 0 }
    end,
    clan_auto_share = function(character, clan, gain)
        return math.floor(gain / 3)
    end,
    clan_leave_refund = function(character, clan, donated)
        return donated
    end
}
"#,
    );
    let f = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids, _| {
            seed_clan(db, ids, "Blue");
            let chief = db.get_account_by_name("Alice").unwrap().unwrap();
            db.set_gm_level(chief.id, GmLevel::Administrator).unwrap();
            for (id, points, month) in [(ids[1], 60, 37), (ids[2], 61, 13)] {
                let mut state = db.load_character(id).unwrap().unwrap().state;
                state.standing.points = points;
                state.standing.points_month = month;
                state.stats.push(StatValue { id: 31, value: 999 });
                db.save_character_state(id, &state).unwrap();
            }
        },
        |_| {},
        None,
    )
    .await;
    let (mut chief, _) = f.enter("Alice", 0).await;
    let (mut donor, _) = f.enter("Bobby", 1).await;
    let stored = |index: usize| {
        SqliteStorage::open_default(&f.database)
            .unwrap()
            .load_character(f.ids[index])
            .unwrap()
            .unwrap()
            .state
    };
    let clan_points = || {
        let value: [u8; 8] = f
            .sql()
            .query_row("SELECT points FROM clans WHERE name = 'Blue'", [], |row| {
                row.get(0)
            })
            .unwrap();
        u64::from_be_bytes(value)
    };

    for amount in [61, 51] {
        donor.clan_donate(ClanDonate { amount }).unwrap();
        result(&mut donor, SocialAction::ClanDonate, SocialCode::PointsTooLow).await;
    }
    donor.clan_donate(ClanDonate { amount: 26 }).unwrap();
    national_point_stats(&mut donor, (34, 37)).await;
    let donated = points(&mut donor).await;
    assert_eq!((donated.counter, donated.points), (34, 26));
    result(&mut donor, SocialAction::ClanDonate, SocialCode::Ok).await;
    let state = stored(1);
    assert_eq!((state.standing.points, state.standing.points_month), (34, 37));
    assert!(state.stats.contains(&StatValue { id: 31, value: 999 }));
    assert_eq!(clan_points(), 26);

    chief
        .clan_method_set(ClanMethodSet {
            method: ClanMethod::Auto,
        })
        .unwrap();
    result(&mut chief, SocialAction::ClanMethod, SocialCode::Ok).await;
    for (command, index, expected, clan_expected) in [
        ("points Bobby 9", 1, (40, 46), 29),
        ("points Carol 9", 2, (64, 22), 30),
    ] {
        chief.gm_command(command).unwrap();
        let reply = receive(&mut chief, |message| match message {
            ServerMessage::GmResult(reply) => Some(reply),
            _ => None,
        })
        .await;
        assert!(reply.ok, "{reply:?}");
        if index == 1 {
            national_point_stats(&mut donor, (40, 46)).await;
        }
        let standing = stored(index).standing;
        assert_eq!((standing.points, standing.points_month), expected);
        assert_eq!(clan_points(), clan_expected);
    }

    donor.clan_leave().unwrap();
    national_point_stats(&mut donor, (65, 46)).await;
    result(&mut donor, SocialAction::ClanLeave, SocialCode::Ok).await;
    let standing = stored(1).standing;
    assert_eq!((standing.points, standing.points_month), (65, 46));
    assert_eq!(clan_points(), 1);

    chief.clan_remove(ClanRemove { name: "Carol".into() }).unwrap();
    result(&mut chief, SocialAction::ClanRemove, SocialCode::Ok).await;
    let standing = stored(2).standing;
    assert_eq!((standing.points, standing.points_month), (65, 22));
    assert_eq!(clan_points(), 0);
    f.server.shutdown().await.unwrap();
}

// T-CSS-07, CSS-060, WAR-074 and WAR-042 share one guarded national-points counter.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_css_07_national_points_donation_and_award_share_one_tick() {
    let release = national_points_release(
        "return {clan_auto_share = function(character, clan, gain) return math.floor(gain / 3) end}",
    );
    let f = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids, _| {
            seed_clan(db, ids, "Blue");
            let account = db.get_account_by_name("Bobby").unwrap().unwrap();
            db.set_gm_level(account.id, GmLevel::Administrator).unwrap();
            let mut state = db.load_character(ids[1]).unwrap().unwrap().state;
            state.standing.points = 60;
            state.standing.points_month = 37;
            db.save_character_state(ids[1], &state).unwrap();
        },
        |config| {
            config.manual_zone_ticks_for_test = true;
            config.storage.busy_timeout = WAIT;
            config.worlds[0].save_interval = Duration::from_secs(600);
        },
        None,
    )
    .await;
    let (mut chief, _) = f.enter("Alice", 0).await;
    let (mut donor, entry) = f.enter("Bobby", 1).await;
    chief
        .clan_method_set(ClanMethodSet {
            method: ClanMethod::Auto,
        })
        .unwrap();
    assert_eq!(points(&mut chief).await.method, ClanMethod::Auto);
    advance_ticks(&f.server, 1).await;
    result(&mut chief, SocialAction::ClanMethod, SocialCode::Ok).await;

    let sql = f.sql();
    let character = i64::try_from(f.ids[1].0).unwrap();
    let stored = || {
        sql.query_row(
            "SELECT c.points, c.points_month, c.item_revision, g.points, m.donated
             FROM characters c JOIN clan_members m ON m.character = c.id
             JOIN clans g ON g.id = m.clan WHERE c.id = ?1",
            [character],
            |row| {
                Ok((
                    row.get::<_, i32>(0)?,
                    row.get::<_, i32>(1)?,
                    row.get::<_, i64>(2)?,
                    u64::from_be_bytes(row.get(3)?),
                    u64::from_be_bytes(row.get(4)?),
                ))
            },
        )
        .unwrap()
    };
    let (start, month, revision, clan_balance, member_donations) = stored();
    assert_eq!((start, month, clan_balance, member_donations), (60, 37, 0, 0));

    // One session queues both requests in wire order while the zone tick is held.
    donor.gm_command("points Bobby 9").unwrap();
    donor.clan_donate(ClanDonate { amount: 26 }).unwrap();
    let award = (start + 9).clamp(10, 65);
    let share = (award - start) / 3;
    let month_after = (month + 9).clamp(10, 65);
    let after = (award - share - 26).clamp(10, 65);
    let mut awarded = false;
    let mut stats = Vec::new();
    receive(&mut donor, |message| {
        match message {
            ServerMessage::GmResult(reply) => {
                assert!(reply.ok, "{reply:?}");
                awarded = true;
            }
            ServerMessage::SelfStats(update) => stats.push(national_point_values(&update.stats)),
            _ => {}
        }
        (awarded && stats.len() >= 2).then_some(())
    })
    .await;
    assert_eq!(stats, [(award - share, month_after), (after, month_after)]);
    let donated = points(&mut donor).await;
    let clan_after = 26 + u64::try_from(share).unwrap();
    assert_eq!(
        (donated.counter, donated.points),
        (u64::try_from(after).unwrap(), clan_after)
    );
    assert_eq!(
        stored(),
        (after, month_after, revision + 2, clan_after, clan_after)
    );
    // The write already committed. Advance once to publish the deferred clan receipt.
    advance_ticks(&f.server, 1).await;
    assert_eq!(
        result(&mut donor, SocialAction::ClanDonate, SocialCode::Ok)
            .await
            .amount,
        Some(26)
    );

    let set_stored_points = |db: &rusqlite::Connection, value| {
        assert_eq!(
            db.execute(
                "UPDATE characters SET points = ?1 WHERE id = ?2",
                rusqlite::params![value, character],
            )
            .unwrap(),
            1
        );
    };
    // Queue the donation while a competing write holds the database. Change only stored
    // NP so the donation has to fail its before-value check with a matching revision.
    let winning_points = after + 10;
    let winning_write = sql.unchecked_transaction().unwrap();
    set_stored_points(&winning_write, winning_points);
    donor.clan_donate(ClanDonate { amount: 12 }).unwrap();
    zone_barrier(&mut donor, entry.entity, |message| {
        matches!(message, ServerMessage::SocialResult(reply) if reply.action == SocialAction::ClanDonate)
    })
    .await;
    winning_write.commit().unwrap();
    assert_eq!(
        result(&mut donor, SocialAction::ClanDonate, SocialCode::PointsTooLow)
            .await
            .amount,
        None
    );
    zone_barrier(&mut donor, entry.entity, |message| {
        matches!(
            message,
            ServerMessage::SelfStats(_) | ServerMessage::ClanPoints(_)
        )
    })
    .await;
    donor.clan_points_request().unwrap();
    let live = points(&mut donor).await;
    assert_eq!(
        (live.counter, live.points),
        (u64::try_from(after).unwrap(), clan_after)
    );
    assert_eq!(
        stored(),
        (winning_points, month_after, revision + 2, clan_after, clan_after)
    );
    // Undo the test's out-of-band update before shutdown saves the live character.
    set_stored_points(&sql, after);
    f.server.shutdown().await.unwrap();
}

async fn alliance_invite(from: &Bot, to: &mut Bot, target: u32) -> u32 {
    from.alliance_invite(AllianceInvite { target }).unwrap();
    receive(to, |message| match message {
        ServerMessage::AllianceInvited(q) => Some(q.invite),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_css_08_alliance_create_capacity_remove_and_dissolve() {
    let f = Fixture::launch(
        "[alliances]\nmax_clans=3",
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Darryl", 1, 1),
        ],
        |db, ids, _| {
            for (&id, name) in ids.iter().zip(["Blue", "Gold", "Green", "Grey"]) {
                seed_clan(db, &[id], name);
            }
        },
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, b_entry) = f.enter("Bobby", 1).await;
    let (mut c, c_entry) = f.enter("Carol", 2).await;
    let (_d, d_entry) = f.enter("Darryl", 3).await;
    let api = f.server.clans(WORLD).unwrap();
    let a_clan = api.membership(f.ids[0]).unwrap().clan;
    let b_clan = api.membership(f.ids[1]).unwrap().clan;
    api.set_cloak(a_clan, 7, 0x113355).await.unwrap();
    let invitation = alliance_invite(&a, &mut b, b_entry.entity).await;
    b.alliance_answer(AllianceAnswer {
        invite: invitation,
        accept: true,
    })
    .unwrap();
    let cloak = receive(&mut a, |message| match message {
        ServerMessage::EntitySocial(update) if update.id == b_entry.entity => {
            update.social.clan.filter(|tag| tag.alliance == a_clan)
        }
        _ => None,
    })
    .await;
    assert_eq!((cloak.cloak, cloak.cloak_colour), (7, 0x113355));
    result(&mut a, SocialAction::AllianceInvite, SocialCode::Ok).await;
    result(&mut b, SocialAction::AllianceJoin, SocialCode::Ok).await;
    assert_eq!(api.relation(b_clan, a_clan), ClanRelation::Allied);
    let invitation = alliance_invite(&a, &mut c, c_entry.entity).await;
    c.alliance_answer(AllianceAnswer {
        invite: invitation,
        accept: true,
    })
    .unwrap();
    result(&mut a, SocialAction::AllianceInvite, SocialCode::Ok).await;
    result(&mut c, SocialAction::AllianceJoin, SocialCode::Ok).await;
    a.alliance_invite(AllianceInvite {
        target: d_entry.entity,
    })
    .unwrap();
    result(&mut a, SocialAction::AllianceInvite, SocialCode::ClanFull).await;
    b.alliance_list_request().unwrap();
    let list = receive(&mut b, |message| match message {
        ServerMessage::AllianceList(list) => Some(list),
        _ => None,
    })
    .await;
    assert_eq!(list.leader, a_clan);
    assert_eq!(list.clans.len(), 3);
    a.alliance_remove(AllianceRemove { clan: b_clan }).unwrap();
    result(&mut a, SocialAction::AllianceRemove, SocialCode::Ok).await;
    assert_eq!(api.relation(a_clan, b_clan), ClanRelation::None);
    a.alliance_leave().unwrap();
    result(&mut a, SocialAction::AllianceLeave, SocialCode::Ok).await;
    assert!(api.membership(f.ids[2]).unwrap().alliance.is_none());
    let rows: i64 = f
        .sql()
        .query_row("SELECT count(*) FROM alliances", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0);
    f.server.shutdown().await.unwrap();
}

async fn war_phase(bot: &mut Bot, phase: ClanWarPhase) -> cs_bot::proto::ClanWarState {
    receive(bot, |message| match message {
        ServerMessage::ClanWarState(war) if war.state == phase => Some(war),
        _ => None,
    })
    .await
}

async fn war_offer(bot: &mut Bot) -> u32 {
    receive(bot, |message| match message {
        ServerMessage::ClanWarChallenged(request) => Some(request.challenge),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_css_09_war_challenge_surrender_and_hook_results() {
    let f = Fixture::launch(
        "[clans.war]\nanswer_timeout=1.5\nrecord_on_entry=true",
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids, _| {
            seed_clan(db, &ids[..1], "Blue");
            seed_clan(db, &ids[1..], "Gold");
        },
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, entry) = f.enter("Bobby", 1).await;
    let api = f.server.clans(WORLD).unwrap();
    let a_clan = api.membership(f.ids[0]).unwrap().clan;
    let b_clan = api.membership(f.ids[1]).unwrap().clan;
    let challenge = |kind| ClanWarDeclare {
        kind,
        target: Some(entry.entity),
        name: None,
    };
    a.clan_war_surrender().unwrap();
    result(&mut a, SocialAction::ClanWar, SocialCode::NotInProgress).await;
    a.clan_war_declare(challenge(ClanWarKind::Battle)).unwrap();
    result(&mut a, SocialAction::ClanBattle, SocialCode::Unavailable).await;

    a.clan_war_declare(challenge(ClanWarKind::War)).unwrap();
    war_phase(&mut a, ClanWarPhase::Pending).await;
    war_offer(&mut b).await;
    a.clan_war_withdraw().unwrap();
    war_phase(&mut a, ClanWarPhase::Withdrawn).await;
    war_phase(&mut b, ClanWarPhase::Withdrawn).await;

    a.clan_war_declare(challenge(ClanWarKind::War)).unwrap();
    war_phase(&mut a, ClanWarPhase::Pending).await;
    let declined = war_offer(&mut b).await;
    b.clan_war_answer(ClanWarAnswer {
        challenge: declined,
        accept: false,
    })
    .unwrap();
    war_phase(&mut a, ClanWarPhase::Declined).await;
    war_phase(&mut b, ClanWarPhase::Declined).await;

    a.clan_war_declare(challenge(ClanWarKind::War)).unwrap();
    war_phase(&mut a, ClanWarPhase::Pending).await;
    war_offer(&mut b).await;
    war_phase(&mut a, ClanWarPhase::Declined).await;
    war_phase(&mut b, ClanWarPhase::Declined).await;

    a.clan_war_declare(challenge(ClanWarKind::War)).unwrap();
    war_phase(&mut a, ClanWarPhase::Pending).await;
    let accepted = war_offer(&mut b).await;
    b.clan_war_answer(ClanWarAnswer {
        challenge: accepted,
        accept: true,
    })
    .unwrap();
    war_phase(&mut a, ClanWarPhase::Begun).await;
    war_phase(&mut b, ClanWarPhase::Begun).await;
    assert_eq!(api.relation(b_clan, a_clan), ClanRelation::War);
    a.clan_disband().unwrap();
    result(&mut a, SocialAction::ClanDisband, SocialCode::InProgress).await;
    a.clan_war_surrender().unwrap();
    let ended = war_phase(&mut b, ClanWarPhase::Ended).await;
    assert_eq!(
        (ended.result, ended.by_surrender, ended.wins),
        (Some(ClanWarResult::Won), true, 1)
    );
    let ended = war_phase(&mut a, ClanWarPhase::Ended).await;
    assert_eq!((ended.result, ended.losses), (Some(ClanWarResult::Lost), 1));
    let id = api
        .start_conflict(ClanWarKind::Battle, b_clan, a_clan)
        .await
        .unwrap();
    assert_eq!(api.relation(a_clan, b_clan), ClanRelation::Battle);
    api.end_conflict(
        id,
        ConflictResult::WinB,
        ConflictScores {
            kills_by_clan: [(a_clan, 3)].into(),
            scores: [("objective".to_owned(), -1)].into(),
        },
        false,
    )
    .await
    .unwrap();
    let ended = war_phase(&mut a, ClanWarPhase::Ended).await;
    assert_eq!(
        (ended.kind, ended.result, ended.by_surrender),
        (ClanWarKind::Battle, Some(ClanWarResult::Won), false)
    );
    assert_eq!(api.relation(a_clan, b_clan), ClanRelation::None);
    let records: i64 = f
        .sql()
        .query_row(
            "SELECT count(*) FROM clan_wars WHERE ended IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(records, 2);
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_11_symbol_normalization_payment_distribution_and_clear() {
    for (format, expected) in [("rgba8", [17, 47, 127, 128]), ("a1r5g5b5", [16, 41, 123, 255])] {
        let social =
            format!("[clans.symbol]\nsize=[8,8]\npixel_format='{format}'\ncost=9\ncooldown=60\nsend_rate=2");
        let f = Fixture::launch(&social, &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids, path| {
            let clan = seed_clan(db, ids, "Blue");
            let alice = db.get_account_by_name("Alice").unwrap().unwrap();
            db.set_gm_level(alice.id, GmLevel::GameMaster).unwrap();
            rusqlite::Connection::open(path)
                .unwrap()
                .execute("UPDATE clans SET symbol_version=65535 WHERE id=?", [clan])
                .unwrap();
        })
        .await;
        let (mut a, _) = f.enter("Alice", 0).await;
        let (mut b, _) = f.enter("Bobby", 1).await;
        let clan = f.server.clans(WORLD).unwrap().membership(f.ids[0]).unwrap().clan;
        b.symbol_check().unwrap();
        let refused = receive(&mut b, |message| match message {
            ServerMessage::SymbolAllowed(allowed) => Some(allowed.code),
            _ => None,
        })
        .await;
        assert_eq!(refused, SocialCode::NoPermission);
        a.symbol_upload(SymbolUpload {
            width: 16,
            height: 8,
            pixels: vec![0; 16 * 8 * 4],
        })
        .unwrap();
        result(&mut a, SocialAction::SymbolUpload, SocialCode::NotAllowed).await;
        a.symbol_upload(SymbolUpload {
            width: 8,
            height: 8,
            pixels: [17, 47, 127, 128].repeat(64),
        })
        .unwrap();
        let paid = receive(&mut a, |message| match message {
            ServerMessage::InventoryUpdate(update)
                if update.reason == cs_bot::proto::InventoryReason::Clan =>
            {
                Some(update.money)
            }
            _ => None,
        })
        .await;
        assert_eq!(paid, Some(91));
        result(&mut a, SocialAction::SymbolUpload, SocialCode::Ok).await;
        a.symbol_check().unwrap();
        let cooling = receive(&mut a, |message| match message {
            ServerMessage::SymbolAllowed(allowed) => Some(allowed.code),
            _ => None,
        })
        .await;
        assert_eq!(cooling, SocialCode::TooSoon);
        b.symbol_request(SymbolRequest { clans: vec![clan] }).unwrap();
        let symbol = receive(&mut b, |message| match message {
            ServerMessage::ClanSymbol(symbol) => Some(symbol),
            _ => None,
        })
        .await;
        assert_eq!(symbol.version, 1);
        assert_eq!(symbol.pixels, expected.repeat(64));
        b.symbol_request(SymbolRequest { clans: vec![clan] }).unwrap();
        let repeated = timeout(Duration::from_millis(100), async {
            loop {
                if matches!(b.recv().await.unwrap(), ServerMessage::ClanSymbol(_)) {
                    break;
                }
            }
        })
        .await;
        assert!(repeated.is_err());
        a.gm_command("clan symbol Blue clear").unwrap();
        receive(&mut a, |message| match message {
            ServerMessage::GmResult(reply) if reply.text.contains("clan symbol cleared") => Some(()),
            _ => None,
        })
        .await;
        let version = f
            .sql()
            .query_row("SELECT symbol_version FROM clans WHERE id=?", [clan], |row| {
                row.get::<_, u16>(0)
            })
            .unwrap();
        assert_eq!(version, 0);
        b.symbol_request(SymbolRequest { clans: vec![clan] }).unwrap();
        let symbol = receive(&mut b, |message| match message {
            ServerMessage::ClanSymbol(symbol) => Some(symbol),
            _ => None,
        })
        .await;
        assert_eq!((symbol.version, symbol.pixels), (0, vec![]));
        f.server.shutdown().await.unwrap();
    }
}

/// T-CSS-05 (CSS-040): a chief's `ClanDisband`, and its leave under `chief_leave = disband`, are
/// refused `in_progress` while the clan is in a clan war or a clan battle, and the leave disbands
/// the clan once the conflict has ended.
#[tokio::test]
async fn t_css_05_disband_refused_during_war_and_battle() {
    let f = Fixture::launch(
        "[clans]\nchief_leave='disband'\n",
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids, _| {
            seed_clan(db, &ids[..1], "Blue");
            seed_clan(db, &ids[1..], "Gold");
        },
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    let api = f.server.clans(WORLD).unwrap();
    let blue = api.membership(f.ids[0]).unwrap().clan;
    let gold = api.membership(f.ids[1]).unwrap().clan;
    for kind in [ClanWarKind::War, ClanWarKind::Battle] {
        let id = api.start_conflict(kind, gold, blue).await.unwrap();
        war_phase(&mut a, ClanWarPhase::Begun).await;
        a.clan_disband().unwrap();
        result(&mut a, SocialAction::ClanDisband, SocialCode::InProgress).await;
        a.clan_leave().unwrap();
        result(&mut a, SocialAction::ClanLeave, SocialCode::InProgress).await;
        assert_eq!(api.membership(f.ids[0]).unwrap().clan, blue);
        api.end_conflict(id, ConflictResult::Draw, ConflictScores::default(), false)
            .await
            .unwrap();
        war_phase(&mut b, ClanWarPhase::Ended).await;
    }
    a.clan_leave().unwrap();
    result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
    assert!(api.membership(f.ids[0]).is_none());
    f.server.shutdown().await.unwrap();
}

/// T-CSS-05 (CSS-042): disbanding a clan with donated points refunds the members (online and
/// offline, by `clan_leave_refund`) only under `clans.refund_on_disband`.
#[tokio::test]
async fn t_css_05_disband_refunds_only_under_refund_on_disband() {
    for refund in [false, true] {
        let release = national_points_release_with(
            "return { clan_leave_refund = function(character, clan, donated) return donated end }",
            &format!("refund_on_disband={refund}\n"),
        );
        let f = Fixture::launch_release(
            &release,
            &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
            |db, ids, path| {
                seed_clan(db, ids, "Blue");
                for (id, points) in [(ids[1], 60), (ids[2], 40)] {
                    let mut state = db.load_character(id).unwrap().unwrap().state;
                    state.standing.points = points;
                    db.save_character_state(id, &state).unwrap();
                }
                let conn = rusqlite::Connection::open(path).unwrap();
                conn.execute(
                    "UPDATE clan_members SET donated = ?1 WHERE character = ?2",
                    rusqlite::params![10u64.to_be_bytes(), i64::try_from(ids[2].0).unwrap()],
                )
                .unwrap();
                conn.execute(
                    "UPDATE clans SET points = ?1 WHERE name = 'Blue'",
                    [10u64.to_be_bytes()],
                )
                .unwrap();
            },
            |_| {},
            None,
        )
        .await;
        let (mut chief, _) = f.enter("Alice", 0).await;
        let (mut donor, _) = f.enter("Bobby", 1).await;
        donor.clan_donate(ClanDonate { amount: 26 }).unwrap();
        result(&mut donor, SocialAction::ClanDonate, SocialCode::Ok).await;
        chief.clan_disband().unwrap();
        result(&mut chief, SocialAction::ClanDisband, SocialCode::Ok).await;
        let stored = |index: usize| {
            SqliteStorage::open_default(&f.database)
                .unwrap()
                .load_character(f.ids[index])
                .unwrap()
                .unwrap()
                .state
                .standing
                .points
        };
        let expected = if refund { (60, 50) } else { (34, 40) };
        assert_eq!((stored(1), stored(2)), expected, "refund_on_disband={refund}");
        assert!(f.server.clans(WORLD).unwrap().membership(f.ids[1]).is_none());
        f.server.shutdown().await.unwrap();
    }
}

/// T-CSS-07 (CSS-065): a `clan_tier` script demotes a clan when a member leaves; the tier, grade
/// and features follow at once: its alliance (which it led) is dissolved and its points method
/// falls back to `free`, and the members and their viewers are told.
#[tokio::test]
async fn t_css_07_member_demotion_loses_alliance_and_auto_method() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "tables/clan_tiers.toml",
                "[[row]]\nid=1\nfeatures=['symbol','alliance','donate','points_method','clan_war','clan_battle']\n[[row]]\nid=2\nfeatures=['donate']",
            ),
            (
                "profile/rules/clan_tier.luau",
                "return { clan_tier = function(clan) if clan.members >= 2 then return 1 end return 2 end }",
            ),
        ]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids, path| {
            let blue = seed_clan(db, &ids[..2], "Blue");
            let gold = seed_clan(db, &ids[2..], "Gold");
            link_alliance(path, blue, gold);
            rusqlite::Connection::open(path)
                .unwrap()
                .execute("UPDATE clans SET method = 1 WHERE id = ?", [blue])
                .unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, alice) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    let (mut c, _) = f.enter("Carol", 2).await;
    let api = f.server.clans(WORLD).unwrap();
    let blue = api.membership(f.ids[0]).unwrap().clan;
    assert_eq!(api.membership(f.ids[0]).unwrap().alliance, Some(blue));
    b.clan_leave().unwrap();
    result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
    // The member's record is updated before the clan hears the tier event.
    let mut info = None;
    let tier = receive(&mut a, |message| match message {
        ServerMessage::ClanInfo(update) => {
            if let Some(clan) = update.clan.filter(|clan| clan.tier == 2) {
                info.get_or_insert(clan);
            }
            None
        }
        ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Tier => Some(event),
        _ => None,
    })
    .await;
    assert_eq!(tier.value, Some(2));
    let info = info.expect("the demoted clan record before the tier event");
    assert_eq!(
        (info.alliance, info.method, info.members),
        (0, ClanMethod::Free, 1)
    );
    // The former ally sees the demoted chief's tag and loses the alliance relation.
    let (mut tag, mut relations) = (None, None);
    receive(&mut c, |message| {
        match message {
            ServerMessage::EntitySocial(update) if update.id == alice.entity => {
                if let Some(clan) = update.social.clan.filter(|clan| clan.tier == 2) {
                    tag.get_or_insert(clan);
                }
            }
            ServerMessage::ClanRelations(update) => relations = Some(update.relations),
            _ => {}
        }
        (tag.is_some() && relations.as_ref().is_some_and(Vec::is_empty)).then_some(())
    })
    .await;
    assert_eq!(tag.unwrap().alliance, 0);
    let membership = api.membership(f.ids[0]).unwrap();
    assert_eq!((membership.tier, membership.alliance), (2, None));
    assert!(api.membership(f.ids[2]).unwrap().alliance.is_none());
    let conn = f.sql();
    let (method, alliances): (bool, i64) = conn
        .query_row(
            "SELECT method, (SELECT count(*) FROM alliances) FROM clans WHERE id = ?",
            [blue],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((method, alliances), (false, 0));
    f.server.shutdown().await.unwrap();
}

/// T-CSS-09 (CSS-077): with `clans.war.record_on_entry`, a member entering the world gets its
/// clan's last finished war as `ClanWarState { record }` while it ended within
/// `clans.war.record_days`; an older war, or the key off, sends none.
#[tokio::test]
async fn t_css_09_record_line_on_entry_within_record_days() {
    for record in [true, false] {
        let social =
            format!("[clans.war]\nrecord_on_entry={record}\nrecord_days=2\n[clans]\nlist_interval=0\n");
        let f = Fixture::launch(
            &social,
            &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
            |db, ids, path| {
                let clans: Vec<_> = ids
                    .iter()
                    .zip(["Blue", "Gold", "Green", "Grey"])
                    .map(|(&id, name)| seed_clan(db, &[id], name))
                    .collect();
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64;
                let conn = rusqlite::Connection::open(path).unwrap();
                for (a, b, ended) in [
                    (clans[0], clans[1], now - 86_400),
                    (clans[2], clans[3], now - 3 * 86_400),
                ] {
                    conn.execute(
                        "INSERT INTO clan_wars (kind, clan_a, clan_b, started, ended, result, by_surrender)
                         VALUES (0, ?1, ?2, ?3, ?4, 0, 1)",
                        rusqlite::params![a, b, ended - 600, ended],
                    )
                    .unwrap();
                }
            },
        )
        .await;
        for (index, name, expected) in [
            (0, "Alice", Some((ClanWarResult::Won, "Gold"))),
            (1, "Bobby", Some((ClanWarResult::Lost, "Blue"))),
            (2, "Carol", None),
        ] {
            let (_bot, entry) = f.enter_with_entry(name, index).await;
            let records: Vec<_> = entry
                .social_events
                .iter()
                .filter_map(|message| match message {
                    ServerMessage::ClanWarState(war) if war.state == ClanWarPhase::Record => Some(war),
                    _ => None,
                })
                .collect();
            let expected = expected.filter(|_| record);
            assert_eq!(
                records
                    .iter()
                    .map(|war| (war.result.unwrap(), war.opponent_name.as_str(), war.by_surrender))
                    .collect::<Vec<_>>(),
                expected
                    .map(|(result, opponent)| (result, opponent, true))
                    .into_iter()
                    .collect::<Vec<_>>(),
                "{name}, record_on_entry={record}"
            );
        }
        f.server.shutdown().await.unwrap();
    }
}

/// `ClanSymbol` answers received before the answer to a member-list request; both travel on the
/// member's ordered clan stream.
async fn symbols_before_members(bot: &mut Bot) -> Vec<cs_bot::proto::ClanSymbol> {
    bot.clan_members_request().unwrap();
    let mut symbols = Vec::new();
    receive(bot, |message| match message {
        ServerMessage::ClanSymbol(symbol) => {
            symbols.push(symbol);
            None
        }
        ServerMessage::ClanMembers(_) => Some(()),
        _ => None,
    })
    .await;
    symbols
}

/// T-CSS-11 (CSS-087): symbol answers are paced at `clans.symbol.send_rate` per second per
/// connection, at most 64 clans wait (the rest are dropped), unknown clans and clans without a
/// symbol get an empty version 0, and a clan sent in the last 60 s is not sent again.
#[tokio::test]
async fn t_css_11_symbol_queue_pacing_limit_and_suppression() {
    let f = Fixture::launch(
        "[clans]\nlist_interval=0\n[clans.symbol]\nsend_rate=8\n",
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids, path| {
            seed_clan(db, &ids[..1], "Blue");
            seed_clan(db, &ids[1..], "Gold");
            rusqlite::Connection::open(path)
                .unwrap()
                .execute(
                    "UPDATE clans SET symbol_version = 3, symbol_width = 8, symbol_height = 8,
                     symbol_pixels = zeroblob(256) WHERE name = 'Blue'",
                    [],
                )
                .unwrap();
        },
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let api = f.server.clans(WORLD).unwrap();
    let blue = api.membership(f.ids[0]).unwrap().clan;
    let gold = api.membership(f.ids[1]).unwrap().clan;
    let unknown = |range: std::ops::Range<u32>| range.map(|index| 1000 + index).collect::<Vec<_>>();
    let clans =
        |symbols: &[cs_bot::proto::ClanSymbol]| symbols.iter().map(|symbol| symbol.clan).collect::<Vec<_>>();
    with_paused_time(async {
        // Eight answers now; the other 24 wait (32 is the most one request lists).
        let mut first = vec![blue, gold];
        first.extend(unknown(0..30));
        a.symbol_request(SymbolRequest { clans: first }).unwrap();
        let sent = symbols_before_members(&mut a).await;
        let mut expected = vec![blue, gold];
        expected.extend(unknown(0..6));
        assert_eq!(clans(&sent), expected);
        let shape = |symbol: &cs_bot::proto::ClanSymbol| {
            (symbol.version, symbol.width, symbol.height, symbol.pixels.len())
        };
        assert_eq!(shape(&sent[0]), (3, 8, 8, 256));
        assert!(sent[1..].iter().all(|symbol| shape(symbol) == (0, 0, 0, 0)));

        // 24 + 32 + 8 fill the queue to 64 and the rest are dropped; a queued clan is not
        // queued twice and a clan just sent is not sent again.
        a.symbol_request(SymbolRequest {
            clans: unknown(30..62),
        })
        .unwrap();
        let mut third = unknown(62..72);
        third.extend([1000, 1010]);
        a.symbol_request(SymbolRequest { clans: third }).unwrap();
        assert!(symbols_before_members(&mut a).await.is_empty());

        let mut delivered = Vec::new();
        for _ in 0..8 {
            tokio::time::advance(Duration::from_secs(1)).await;
            let mut window = Vec::new();
            while window.len() < 8 {
                window.push(
                    receive(&mut a, |message| match message {
                        ServerMessage::ClanSymbol(symbol) => Some(symbol),
                        _ => None,
                    })
                    .await,
                );
            }
            // No ninth answer in the same second.
            window.extend(symbols_before_members(&mut a).await);
            assert_eq!(clans(&window).len(), 8, "{:?}", clans(&window));
            delivered.extend(clans(&window));
        }
        assert_eq!(delivered, unknown(6..70));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(symbols_before_members(&mut a).await.is_empty());

        // A dropped clan was never sent; clans sent within the last 60 s stay ignored.
        a.symbol_request(SymbolRequest {
            clans: vec![1070, 1069, blue],
        })
        .unwrap();
        let again = symbols_before_members(&mut a).await;
        assert_eq!(clans(&again), [1070]);
        // Short steps with traffic keep the connection inside its idle timeout. Blue was
        // sent at 0 s and 1069 at 8 s; at 51 s both are still within 60 s.
        for _ in 0..14 {
            tokio::time::advance(Duration::from_secs(3)).await;
            assert!(symbols_before_members(&mut a).await.is_empty());
        }
        a.symbol_request(SymbolRequest {
            clans: vec![blue, 1069, 1070],
        })
        .unwrap();
        assert!(symbols_before_members(&mut a).await.is_empty());
    })
    .await;
    f.server.shutdown().await.unwrap();
}

const RELATION_RULES: &str = r#"
return {
    party_level_ok = function(inviter, invitee, side)
        return invitee.clan ~= nil and inviter.clan ~= nil and inviter.clan.duty == 1
            and invitee.rank_mark == 0
    end,
    party_allowed = function(inviter, invitee, clan_only)
        local relation = rules.clan_relation(inviter.clan.id, invitee.clan.id)
        if relation == "war" or relation == "battle" then
            return "region"
        elseif relation == "none" then
            return "not_allowed"
        end
        return "ok"
    end,
}
"#;

fn party_invite(bot: &Bot, name: &str) {
    bot.party_invite(cs_bot::proto::PartyInvite { name: name.into() })
        .unwrap();
}

async fn party_refused(bot: &mut Bot, name: &str, code: cs_bot::proto::PartyCode) {
    let refusal = receive(bot, |message| match message {
        ServerMessage::PartyRefused(refusal) => Some(refusal),
        _ => None,
    })
    .await;
    assert_eq!((refusal.name.as_str(), refusal.code), (name, code));
}

async fn party_invited(bot: &mut Bot) -> u64 {
    receive(bot, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite.from),
        _ => None,
    })
    .await
}

/// T-CSS-09 (CSS-078): the party rules see the entity view's `clan` and `rank_mark` and call
/// `clan_relation`, which follows live alliances, wars and battles.
#[tokio::test]
async fn t_css_09_party_rules_see_clan_views_and_relations() {
    use cs_bot::proto::PartyCode;

    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','level','quests_party','social']",
            ),
            ("profile/level.toml", "max=20"),
            ("profile/social.toml", "[clans]\n"),
            ("profile/quests_party.toml", "[party]\nmax_size=8"),
            ("profile/world/quests_party.toml", "[party]\ninvite_interval=0.0"),
            ("profile/rules/relations.luau", RELATION_RULES),
        ]),
        ..Default::default()
    });
    let names = ["Alice", "Bobby", "Carol", "Erin", "Dave", "Fred", "Gail", "Hank"];
    let players: Vec<_> = names.iter().map(|&name| (name, 1, 1)).collect();
    let f = Fixture::launch_release(
        &release,
        &players,
        |db, ids, path| {
            let blue = seed_clan(db, &[ids[0], ids[1], ids[5], ids[6], ids[7]], "Blue");
            let gold = seed_clan(db, &ids[2..3], "Gold");
            seed_clan(db, &ids[3..4], "Grey");
            link_alliance(path, blue, gold);
        },
        |_| {},
        None,
    )
    .await;
    let mut bots = Vec::new();
    for (index, name) in names.iter().enumerate() {
        bots.push(f.enter(name, index).await.0);
    }
    let [a, b, c, e, ..] = bots.as_mut_slice() else {
        unreachable!()
    };
    let api = f.server.clans(WORLD).unwrap();
    let blue = api.membership(f.ids[0]).unwrap().clan;
    let grey = api.membership(f.ids[3]).unwrap().clan;

    // No clan in the invitee's view; an inviter without the chief duty.
    party_invite(a, "Dave");
    party_refused(a, "Dave", PartyCode::Level).await;
    party_invite(b, "Alice");
    party_refused(b, "Alice", PartyCode::Level).await;
    // same, allied and none.
    party_invite(a, "Bobby");
    assert_eq!(party_invited(b).await, f.ids[0].0);
    party_invite(a, "Carol");
    assert_eq!(party_invited(c).await, f.ids[0].0);
    party_invite(a, "Erin");
    party_refused(a, "Erin", PartyCode::NotAllowed).await;
    // war and battle, then none again. A repeated invitation of one name within 3 s is
    // ignored, so each step invites another member of Blue.
    for (kind, name) in [(ClanWarKind::War, "Fred"), (ClanWarKind::Battle, "Gail")] {
        let id = api.start_conflict(kind, blue, grey).await.unwrap();
        party_invite(e, name);
        party_refused(e, name, PartyCode::Region).await;
        api.end_conflict(id, ConflictResult::Draw, ConflictScores::default(), false)
            .await
            .unwrap();
    }
    party_invite(e, "Hank");
    party_refused(e, "Hank", PartyCode::NotAllowed).await;
    f.server.shutdown().await.unwrap();
}

/// Zone combat (`strike_allowed`, `damage`) and targeting (`relation`) rules that follow
/// `clan_relation` of the two players' clans (CSS-078).
const ZONE_RELATION_RULES: &str = r#"
local function clans(a, b)
    return rules.clan_relation(a.clan and a.clan.id or 0, b.clan and b.clan.id or 0)
end
return {
    strike_allowed = function(attacker, target)
        local relation = clans(attacker, target)
        return relation ~= "same" and relation ~= "allied"
    end,
    hit_chance = function() return "normal" end,
    damage = function(attacker, target, action, rng)
        local hp = ({ none = 2, war = 5, battle = 7 })[clans(attacker, target)] or 1
        return { hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 }
    end,
    relation = function(a, b)
        if a.id == b.id then return "self" end
        if a.kind ~= "player" or b.kind ~= "player" then return "enemy" end
        local relation = clans(a, b)
        if relation == "same" or relation == "allied" then return "friend" end
        return "enemy"
    end,
}
"#;

/// A beneficial and a harmful targeted skill, both without range limit or cooldown.
const RELATION_SKILLS: &str = r#"
[[row]]
id = 1
name = "test.heal"
aim = "target"
affects = "friends"
range_mode = "unlimited"

[[row]]
id = 2
name = "test.miss"
aim = "target"
affects = "enemies"
range_mode = "unlimited"
"#;

const RELATION_SKILL_EFFECTS: &str = r#"
[[row]]
skill = 1
order = 0
kind = "spell"
amount = 1

[[row]]
skill = 2
order = 0
kind = "spell"
hit_mode = "always"
amount = -1
"#;

/// One basic strike from `bot` on `target`: its damage, or `None` when the strike is refused
/// (WLD-035 refuses an ineligible `AttackStart` without a reply).
async fn strike(bot: &mut Bot, attacker: EntityId, target: EntityId) -> Option<u32> {
    bot.attack_start(target).unwrap();
    let hit = timeout(
        QUIET,
        receive(bot, |message| match message {
            ServerMessage::AttackResult(hit) if hit.attacker == attacker => Some(hit),
            _ => None,
        }),
    )
    .await
    .ok();
    bot.attack_stop().unwrap();
    // Swings queued before the stop arrive ahead of this reply.
    bot.target_hp(target).unwrap();
    receive(bot, |message| match message {
        ServerMessage::TargetHp(reply) if reply.id == target => Some(()),
        _ => None,
    })
    .await;
    hit.map(|hit| {
        assert_eq!(hit.target, target);
        hit.damage
    })
}

/// Casts `skill` on `target`: `Ok` when it lands on the target, else the refusal code.
async fn cast_on(bot: &mut Bot, skill: u32, target: EntityId) -> Result<(), cs_bot::proto::SkillCode> {
    let seq = u16::try_from(skill).unwrap();
    bot.skill_cast(cs_bot::proto::SkillCast {
        seq,
        skill,
        target: Some(target),
        point: None,
        power: None,
        status: None,
        familiar: None,
    })
    .unwrap();
    let cast = receive(bot, |message| match message {
        ServerMessage::SkillFailed(failed) if failed.seq == Some(seq) => Some(Err(failed.code)),
        ServerMessage::SkillFire(fire) if fire.skill == skill => Some(Ok(fire.cast)),
        _ => None,
    })
    .await?;
    let effect = receive(bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.cast == cast => Some(effect),
        _ => None,
    })
    .await;
    assert!(
        effect.entries.iter().any(|entry| entry.target == target),
        "{effect:?}"
    );
    Ok(())
}

/// T-CSS-09 (CSS-078): a zone combat rule (`strike_allowed`, `damage`) and a targeting rule
/// (`relation`) call `clan_relation` for two players in one zone, and basic strikes, their
/// damage and skill targets follow the same clan, an allied clan, a neutral clan, a war and a
/// battle.
#[tokio::test]
async fn t_css_09_zone_combat_and_targeting_rules_follow_clan_relation() {
    use cs_bot::proto::SkillCode;

    let zone_rows = crate::zone_rows().replace("id = 1", "id = 1\nhostility = 1");
    let release = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(zone_rows),
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','skills','social']",
            ),
            ("profile/social.toml", "[clans]\n"),
            ("profile/skills.toml", "global_cooldown = 0.0\n"),
            ("profile/rules/zone_relations.luau", ZONE_RELATION_RULES),
            ("profile/rules/regen.luau", NO_REGEN),
            // Every other player is Hostile (WAR-006), so only the rules refuse a strike.
            (
                "tables/hostility.toml",
                "[[row]]\nid=1\nplayers='all'\nopponent=false",
            ),
            ("tables/skills.toml", RELATION_SKILLS),
            ("tables/skill_effects.toml", RELATION_SKILL_EFFECTS),
        ]),
        ..Default::default()
    });
    let names = ["Alice", "Bobby", "Carol", "Erin"];
    let players: Vec<_> = names.iter().map(|&name| (name, 1, 1)).collect();
    let f = Fixture::launch_release(
        &release,
        &players,
        |db, ids, path| {
            let blue = seed_clan(db, &ids[0..2], "Blue");
            let gold = seed_clan(db, &ids[2..3], "Gold");
            seed_clan(db, &ids[3..4], "Grey");
            link_alliance(path, blue, gold);
        },
        |config| config.limits.rate_combat_burst = 100,
        None,
    )
    .await;
    let mut entered = Vec::new();
    for (index, name) in names.iter().enumerate() {
        entered.push(f.enter(name, index).await);
    }
    let ids: Vec<EntityId> = entered.iter().map(|(_, entry)| entry.entity).collect();
    let (alice, bobby, carol, erin) = (ids[0], ids[1], ids[2], ids[3]);
    let a = &mut entered[0].0;
    let api = f.server.clans(WORLD).unwrap();
    let blue = api.membership(f.ids[0]).unwrap().clan;
    let grey = api.membership(f.ids[3]).unwrap().clan;

    // same and allied: friends, never struck; neutral (`none`): an enemy struck for 2.
    for (target, relation, damage, friend) in [
        (bobby, "same", None, true),
        (carol, "allied", None, true),
        (erin, "none", Some(2), false),
    ] {
        assert_eq!(strike(a, alice, target).await, damage, "{relation} strike");
        let (heal, harm) = if friend {
            (Ok(()), Err(SkillCode::BadTarget))
        } else {
            (Err(SkillCode::BadTarget), Ok(()))
        };
        assert_eq!(cast_on(a, 1, target).await, heal, "{relation} beneficial skill");
        assert_eq!(cast_on(a, 2, target).await, harm, "{relation} harmful skill");
    }
    // war and battle: enemies, struck for 5 and 7; then neutral again.
    for (kind, relation, damage) in [
        (ClanWarKind::War, ClanRelation::War, 5),
        (ClanWarKind::Battle, ClanRelation::Battle, 7),
    ] {
        let id = api.start_conflict(kind, blue, grey).await.unwrap();
        assert_eq!(api.relation(blue, grey), relation);
        assert_eq!(strike(a, alice, erin).await, Some(damage), "{kind:?} strike");
        assert_eq!(
            cast_on(a, 1, erin).await,
            Err(SkillCode::BadTarget),
            "{kind:?} beneficial skill"
        );
        assert_eq!(cast_on(a, 2, erin).await, Ok(()), "{kind:?} harmful skill");
        api.end_conflict(id, ConflictResult::Draw, ConflictScores::default(), false)
            .await
            .unwrap();
    }
    assert_eq!(strike(a, alice, erin).await, Some(2), "none again");
    // A clan mate stays a friend throughout.
    assert_eq!(strike(a, alice, bobby).await, None);
    f.server.shutdown().await.unwrap();
}

/// T-CSS-18 (CSS-162): player-driven clan creation, chief transfer, chief change on departure,
/// symbol change and disband are logged with their actor and a timestamp.
#[tokio::test]
async fn t_css_18_player_clan_changes_are_logged_with_actor_and_time() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_css_18_player_clan_changes_are_logged_with_actor_and_time"
    )) {
        return;
    }
    let log = crate::network_support::Audit::default();
    let _subscriber = tracing::subscriber::set_default(log.subscriber("cs_server::clans::requests"));
    let f = Fixture::launch(
        "[clans]\ntransfer_interval=0\n[clans.symbol]\nsize=[8,8]\ncost=0\ncooldown=0\n",
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
        |db, ids, _| {
            seed_clan(db, &ids[..3], "Blue");
        },
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    let (mut d, _) = f.enter("Dave", 3).await;
    let [alice, bobby, _, dave] = [f.ids[0], f.ids[1], f.ids[2], f.ids[3]];
    let blue = f.server.clans(WORLD).unwrap().membership(alice).unwrap().clan;

    d.clan_create(ClanCreate { name: "Teal".into() }).unwrap();
    result(&mut d, SocialAction::ClanCreate, SocialCode::Ok).await;
    let teal = f.server.clans(WORLD).unwrap().membership(dave).unwrap().clan;
    a.clan_transfer(ClanTransfer { name: "Bobby".into() }).unwrap();
    result(&mut a, SocialAction::ClanTransfer, SocialCode::Ok).await;
    b.symbol_upload(SymbolUpload {
        width: 8,
        height: 8,
        pixels: [1, 2, 3, 255].repeat(64),
    })
    .unwrap();
    result(&mut b, SocialAction::SymbolUpload, SocialCode::Ok).await;
    b.clan_leave().unwrap();
    result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
    d.clan_disband().unwrap();
    result(&mut d, SocialAction::ClanDisband, SocialCode::Ok).await;

    let expected = [
        (
            "clan created",
            format!("character={dave}"),
            format!("Some({teal})"),
        ),
        (
            "clan chief transferred",
            format!("actor=Some({alice:?})"),
            format!("old={alice}"),
        ),
        (
            "clan symbol changed",
            format!("character=Some({bobby:?})"),
            format!("clan={blue}"),
        ),
        (
            "clan chief changed on departure",
            format!("actor=Some({bobby:?})"),
            format!("old={bobby}"),
        ),
        (
            "clan disbanded",
            format!("actor=Some({dave:?})"),
            format!("clan={teal}"),
        ),
    ];
    for (message, actor, detail) in &expected {
        log.wait_for(message).await;
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let line = text
            .lines()
            .find(|line| line.contains(message))
            .unwrap_or_else(|| panic!("no {message} line in {text}"));
        assert!(line.contains(actor.as_str()), "{actor} in {line}");
        assert!(line.contains(detail.as_str()), "{detail} in {line}");
        // The fmt layer stamps each record, e.g. 2026-12-06T10:00:00.000000Z.
        let stamp = line.split_whitespace().next().unwrap_or_default();
        assert!(
            stamp.len() >= 20 && stamp.as_bytes()[4] == b'-' && stamp.contains('T'),
            "timestamp in {line}"
        );
    }
    let symbol = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(
        symbol
            .lines()
            .any(|line| line.contains("clan symbol changed") && line.contains("time=Some(")),
        "{symbol}"
    );
    f.server.shutdown().await.unwrap();
}

async fn ranking(bot: &mut Bot, id: u8, page: u16) -> cs_bot::proto::RankingPage {
    bot.ranking_request(RankingRequest {
        ranking: id,
        nation: 0,
        page,
    })
    .unwrap();
    receive(bot, |message| match message {
        ServerMessage::RankingPage(page) if page.ranking == id => Some(page),
        _ => None,
    })
    .await
}

async fn compute_ranking(gm: &mut Bot, id: u8) {
    gm.gm_command(&format!("ranking compute {id}")).unwrap();
    let reply = receive(gm, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert!(reply.ok, "{reply:?}");
    assert_eq!(reply.text, "ranking computed");
}

#[tokio::test]
async fn t_css_12_rankings_use_live_and_stored_war_standing() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", "[rankings]\nrequest_interval=0")),
        extra_files: BTreeMap::from([
            (
                "tables/stats.toml",
                "[[row]]\nid=31\nkey='national_points'\n[[row]]\nid=32\nkey='national_points_month'",
            ),
            (
                "tables/rankings.toml",
                r#"
[[row]]
id=1
subject='character'
score='counter.national_points'
tiebreak='stat.national_points_month'
min_score=10
every=0
[[row]]
id=2
subject='character'
score='stat.national_points_month'
tiebreak='stat.national_points'
min_score=10
every=0
[[row]]
id=3
subject='character'
score='counter.national_points_month'
tiebreak='stat.national_points'
min_score=10
every=0
"#,
            ),
        ]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Darryl", 1, 1),
            ("Emily", 1, 1),
        ],
        |db, ids, _| {
            let gm = db.get_account_by_name("Emily").unwrap().unwrap();
            db.set_gm_level(gm.id, GmLevel::GameMaster).unwrap();
            for (&id, (points, monthly)) in ids.iter().zip([(90, 40), (90, 50), (80, 99), (95, 40)]) {
                let mut state = db.load_character(id).unwrap().unwrap().state;
                state.standing.points = points;
                state.standing.points_month = monthly;
                state.stats = vec![StatValue { id: 31, value: 9 }, StatValue { id: 32, value: 9 }];
                db.save_character_state(id, &state).unwrap();
            }
        },
        |_| {},
        None,
    )
    .await;
    let (mut alice, _) = f.enter("Alice", 0).await;
    let (mut gm, _) = f.enter("Emily", 4).await;
    // Only Alice's live values qualify. Carol's saved monthly points belong to the previous month.
    let sql = f.sql();
    assert_eq!(
        sql.execute(
            "UPDATE characters SET points = 0, points_month = 0 WHERE name = 'Alice'",
            []
        )
        .unwrap(),
        1
    );
    assert_eq!(
        sql.execute(
            "UPDATE characters SET points_month_period = (SELECT period - 1 FROM war_months WHERE world = ?)
             WHERE name = 'Carol'",
            [WORLD],
        )
        .unwrap(),
        1
    );
    let monthly = [("Bobby", 50), ("Darryl", 40), ("Alice", 40)];
    for (id, expected) in [
        (
            1,
            &[("Darryl", 95), ("Bobby", 90), ("Alice", 90), ("Carol", 80)][..],
        ),
        (2, &monthly[..]),
        (3, &monthly[..]),
    ] {
        gm.gm_command(&format!("ranking compute {id}")).unwrap();
        let reply = receive(&mut gm, |message| match message {
            ServerMessage::GmResult(reply) => Some(reply),
            _ => None,
        })
        .await;
        assert!(reply.ok, "{reply:?}");
        let page = ranking(&mut alice, id, 0).await;
        let actual: Vec<_> = page
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.score))
            .collect();
        assert_eq!(actual, expected, "ranking {id}");
    }
    f.server.shutdown().await.unwrap();
}

async fn rank_mark_fixture(choice: &str, points: [i64; 3]) -> Fixture {
    let profile = format!(
        r#"
[rankings]
mark_choice = "{choice}"
marks = [
    {{ ranking = 3, nation = 0, from = 1, to = 1, mark = 20 }},
    {{ ranking = 3, nation = 0, from = 2, to = 4, mark = 21 }},
    {{ ranking = 3, nation = 0, from = 5, to = 10, mark = 22 }},
    {{ ranking = 3, nation = 0, from = 11, to = 40, mark = 23 }},
    {{ ranking = 3, nation = 0, from = 41, to = 50, mark = 24 }},
    {{ ranking = 2, nation = 0, from = 1, to = 1, mark = 30 }},
    {{ ranking = 2, nation = 0, from = 2, to = 4, mark = 31 }},
    {{ ranking = 2, nation = 0, from = 5, to = 10, mark = 32 }},
    {{ ranking = 2, nation = 0, from = 11, to = 40, mark = 33 }},
    {{ ranking = 2, nation = 0, from = 41, to = 50, mark = 34 }},
]
"#,
    );
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", &profile)),
        extra_files: BTreeMap::from([(
            "tables/rankings.toml",
            r#"
[[row]]
id = 2
subject = 'character'
score = 'stat.national_points_month'
tiebreak = 'stat.national_points'
partition = 'nation'
every = 0
[[row]]
id = 3
subject = 'clan_member'
score = 'stat.national_points'
partition = 'nation'
public = false
every = 0
"#,
        )]),
        ..Default::default()
    });
    Fixture::launch_release(
        &release,
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Darryl", 1, 1),
        ],
        |db, ids, _| {
            seed_clan(db, &ids[..3], "Blue");
            let gm = db.get_account_by_name("Darryl").unwrap().unwrap();
            db.set_gm_level(gm.id, GmLevel::GameMaster).unwrap();
            for ((&id, points), monthly) in ids.iter().zip(points).zip([30, 0, 20]) {
                let mut state = db.load_character(id).unwrap().unwrap().state;
                state.standing.points = points;
                state.standing.points_month = monthly;
                db.save_character_state(id, &state).unwrap();
            }
        },
        |_| {},
        None,
    )
    .await
}

async fn expect_rank_mark(bot: &mut Bot, entity: EntityId, expected: u16) {
    let mark = receive(bot, |message| match message {
        ServerMessage::EntitySocial(tag) if tag.id == entity && tag.social.mark != 0 => Some(tag.social.mark),
        _ => None,
    })
    .await;
    assert_eq!(mark, expected);
}

async fn check_rank_mark_choice(choice: &str, points: [i64; 3], steps: [(u8, u32, u16); 2]) {
    let f = rank_mark_fixture(choice, points).await;
    let (mut alice, entry) = f.enter("Alice", 0).await;
    let (mut viewer, _) = f.enter("Bobby", 1).await;
    let (mut gm, _) = f.enter("Darryl", 3).await;
    let api = f.server.clans(WORLD).unwrap();
    for (ranking, place, mark) in steps {
        compute_ranking(&mut gm, ranking).await;
        let own = api
            .ranking_place(ranking, RankingSubject::Character(f.ids[0]))
            .unwrap();
        assert_eq!(own.place, place, "ranking {ranking}");
        expect_rank_mark(&mut alice, entry.entity, mark).await;
        expect_rank_mark(&mut viewer, entry.entity, mark).await;
    }
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn q_1036_best_place_rank_mark_reaches_player_and_viewer() {
    check_rank_mark_choice("best_place", [10, 30, 20], [(3, 3, 21), (2, 1, 30)]).await;
}

#[tokio::test]
async fn q_1036_first_rank_mark_follows_profile_order() {
    check_rank_mark_choice("first", [10, 30, 20], [(2, 1, 30), (3, 3, 21)]).await;
}

#[tokio::test]
async fn q_1036_equal_places_use_earlier_mark_row() {
    check_rank_mark_choice("best_place", [30, 20, 10], [(2, 1, 30), (3, 1, 20)]).await;
}

#[tokio::test]
async fn q_1036_rank_mark_from_only_matching_list() {
    let f = rank_mark_fixture("best_place", [10, 30, 20]).await;
    let (mut bobby, entry) = f.enter("Bobby", 1).await;
    let (mut gm, _) = f.enter("Darryl", 3).await;
    let api = f.server.clans(WORLD).unwrap();
    let subject = RankingSubject::Character(f.ids[1]);

    compute_ranking(&mut gm, 2).await;
    assert!(api.ranking_place(2, subject).is_none());
    compute_ranking(&mut gm, 3).await;
    assert_eq!(api.ranking_place(3, subject).unwrap().place, 1);
    expect_rank_mark(&mut bobby, entry.entity, 20).await;
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn q_1163_clan_ranking_place_reaches_player_and_viewer() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([(
            "tables/rankings.toml",
            "[[row]]\nid=1\nsubject='clan'\nscore='points'\nevery=0\nsets_clan_ranking=true\nclan_places=5\n\
             [[row]]\nid=2\nsubject='clan'\nscore='points'\nevery=0\nsets_clan_ranking=true\nclan_places=1",
        )]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Darryl", 1, 1),
            ("Viewer", 1, 1),
        ],
        |db, ids, path| {
            let alice = seed_clan(db, &ids[..1], "Blue");
            let bobby = seed_clan(db, &ids[1..2], "Red");
            let sql = rusqlite::Connection::open(path).unwrap();
            sql.execute(
                "UPDATE clans SET points=? WHERE id=?",
                (10_u64.to_be_bytes().as_slice(), alice),
            )
            .unwrap();
            sql.execute(
                "UPDATE clans SET points=? WHERE id=?",
                (20_u64.to_be_bytes().as_slice(), bobby),
            )
            .unwrap();
            let gm = db.get_account_by_name("Darryl").unwrap().unwrap();
            db.set_gm_level(gm.id, GmLevel::GameMaster).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut alice, entry) = f.enter("Alice", 0).await;
    let (mut gm, _) = f.enter("Darryl", 2).await;
    let (mut viewer, _) = f.enter("Viewer", 3).await;
    assert_eq!(entry.self_state.social.unwrap().clan.unwrap().place, 0);
    for (ranking, place) in [(1, 2), (2, 0)] {
        compute_ranking(&mut gm, ranking).await;
        for bot in [&mut alice, &mut viewer] {
            let clan = receive(bot, |message| match message {
                ServerMessage::EntitySocial(tag) if tag.id == entry.entity => tag.social.clan,
                _ => None,
            })
            .await;
            assert_eq!(clan.place, place);
        }
        if ranking == 1 {
            let (_, bobby) = f.enter("Bobby", 1).await;
            assert_eq!(bobby.self_state.social.unwrap().clan.unwrap().place, 1);
            let clan = receive(&mut alice, |message| match message {
                ServerMessage::EntitySpawn(row) if row.id == bobby.entity => row.social?.clan,
                _ => None,
            })
            .await;
            assert_eq!(clan.place, 1);
        }
    }
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_12_ranking_pages_places_and_marks() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "social",
            "[rankings]\npage_size=1\nrequest_interval=0\nmarks=[{ranking=1,nation=0,from=1,to=1,mark=5}]",
        )),
        extra_files: BTreeMap::from([(
            "tables/rankings.toml",
            "
[[row]]
id=1
subject='character'
score='level'
tiebreak='experience'
min_score=3
partition='nation'
every=0
[[row]]
id=2
subject='clan'
score='points'
every=0
",
        )]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 2, 1),
            ("Darryl", 1, 1),
        ],
        |db, ids, _| {
            let gm = db.get_account_by_name("Darryl").unwrap().unwrap();
            db.set_gm_level(gm.id, GmLevel::GameMaster).unwrap();
            let mut saved = db.load_character(ids[1]).unwrap().unwrap().state;
            saved.experience = 5;
            db.save_character_state(ids[1], &saved).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, alice) = f.enter("Alice", 0).await;
    let (mut d, _) = f.enter("Darryl", 3).await;
    assert_eq!(ranking(&mut a, 1, 3).await.computed, 0);
    assert_eq!(ranking(&mut a, 2, 0).await.computed, 0);
    f.sql().execute_batch(
        "WITH RECURSIVE population(n) AS (
             VALUES (1) UNION ALL SELECT n + 1 FROM population WHERE n < 100000
         )
         INSERT INTO characters (world, slot, name, name_folded, nation, race, class, created_at, last_saved_at)
         SELECT 1, 0, 'Synthetic' || n, 'synthetic' || n, 1, 1, 1, 0, 0 FROM population",
    ).unwrap();
    let started = std::time::Instant::now();
    compute_ranking(&mut d, 1).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "100,000-character ranking took {elapsed:?}"
    );
    let first = ranking(&mut a, 1, 0).await;
    assert_eq!(
        first.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["Bobby", "Carol"]
    );
    let second = ranking(&mut a, 1, 1).await;
    assert_eq!((second.page, second.pages), (1, 2));
    assert_eq!(
        second.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["Alice"]
    );
    assert_eq!(second.own.unwrap().place, 2);
    let api = f.server.clans(WORLD).unwrap();
    assert_eq!(
        api.ranking_place(1, RankingSubject::Character(f.ids[1]))
            .unwrap()
            .place,
        1
    );
    assert!(
        api.ranking_place(1, RankingSubject::Character(f.ids[3]))
            .is_none()
    );
    f.sql()
        .execute("UPDATE characters SET experience = 0 WHERE name = 'Bobby'", [])
        .unwrap();
    compute_ranking(&mut d, 1).await;
    // The zone can push Alice's new mark as soon as the ranking is published.
    // Consume it before the page request, whose receive loop skips social tags.
    let mark = receive(&mut a, |message| match message {
        ServerMessage::EntitySocial(tag) if tag.id == alice.entity && tag.social.mark != 0 => {
            Some(tag.social.mark)
        }
        _ => None,
    })
    .await;
    assert_eq!(mark, 5);
    let changed = ranking(&mut a, 1, 0).await;
    assert_eq!(
        (changed.entries[0].name.as_str(), changed.entries[0].change),
        ("Alice", 1)
    );
    f.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn css_045_disconnect_during_slow_removal_delivers_once() {
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let f = Fixture::launch_with(
        "",
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids, _| {
            seed_clan(db, ids, "Blue");
        },
        |_| {},
        Some(delay.clone()),
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (b, _) = f.enter("Bobby", 1).await;
    delay.set_delay(Duration::from_millis(500));
    a.clan_remove(ClanRemove { name: "Bobby".into() }).unwrap();
    a.clan_notice_set(ClanNoticeSet {
        text: "busy probe".into(),
    })
    .unwrap();
    result(&mut a, SocialAction::ClanNotice, SocialCode::Busy).await;
    b.close(cs_bot::proto::DisconnectReason::Other);
    drop(b);
    clan_event(&mut a, ClanEventKind::Offline).await;
    result(&mut a, SocialAction::ClanRemove, SocialCode::Ok).await;
    delay.set_delay(Duration::ZERO);
    let account = f
        .sql()
        .query_row("SELECT id FROM accounts WHERE name = 'Bobby'", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();
    let registry = f.server.sessions().unwrap();
    match registry
        .claim(cs_storage::AccountId(u64::try_from(account).unwrap()))
        .await
    {
        Ok(lease) => drop(lease),
        Err(previous) => timeout(WAIT, previous.wait_finished()).await.unwrap(),
    }

    let (mut b, _) = f.enter("Bobby", 1).await;
    let removed = clan_event(&mut b, ClanEventKind::Removed).await;
    assert_eq!(removed.other.as_deref(), Some("Blue"));
    let duplicate = timeout(Duration::from_millis(200), async {
        loop {
            if matches!(b.recv().await.unwrap(), ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Removed) {
                break;
            }
        }
    }).await;
    assert!(duplicate.is_err());
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_12_ranking_pages_and_own_place_survive_server_restart() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", "[rankings]\npage_size=1\nrequest_interval=0")),
        extra_files: BTreeMap::from([(
            "tables/rankings.toml",
            "
[[row]]
id=1
subject='character'
score='level'
tiebreak='experience'
partition='nation'
every=0
[[row]]
id=2
subject='character'
score='level'
min_score=100
every=0
",
        )]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 2, 1),
            ("Darryl", 1, 1),
        ],
        |db, ids, _| {
            let gm = db.get_account_by_name("Darryl").unwrap().unwrap();
            db.set_gm_level(gm.id, GmLevel::GameMaster).unwrap();
            let mut saved = db.load_character(ids[1]).unwrap().unwrap().state;
            saved.experience = 5;
            db.save_character_state(ids[1], &saved).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut alice, _) = f.enter("Alice", 0).await;
    let (mut gm, _) = f.enter("Darryl", 3).await;
    for command in ["ranking compute 1", "ranking compute 2"] {
        gm.gm_command(command).unwrap();
        let reply = receive(&mut gm, |message| match message {
            ServerMessage::GmResult(reply) => Some(reply),
            _ => None,
        })
        .await;
        assert!(reply.ok, "{reply:?}");
    }
    let page_zero = ranking(&mut alice, 1, 0).await;
    let page_one = ranking(&mut alice, 1, 1).await;
    let empty = ranking(&mut alice, 2, 0).await;
    assert_eq!((page_zero.entries.len(), page_one.entries.len()), (2, 1));
    assert_eq!(page_one.own.as_ref().unwrap().place, 2);
    assert!(empty.computed > 0 && empty.entries.is_empty());

    f.server.shutdown().await.unwrap();
    let (_directory, _, mut config, tls) = fixture(&release);
    config.storage.path = f.database.clone();
    let server = Server::start(config).await.unwrap();
    let (mut alice, _) = enter(&server, tls, "Alice", f.ids[0]).await;
    assert_eq!(ranking(&mut alice, 1, 0).await, page_zero);
    assert_eq!(ranking(&mut alice, 1, 1).await, page_one);
    assert_eq!(ranking(&mut alice, 2, 0).await, empty);
    assert_eq!(
        server
            .clans(WORLD)
            .unwrap()
            .ranking_place(1, RankingSubject::Character(f.ids[0]))
            .unwrap()
            .place,
        2,
    );
    server.shutdown().await.unwrap();
}
