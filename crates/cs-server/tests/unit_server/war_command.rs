//! War commanders on the running server (specs/4A §4, WAR-030 to WAR-034): appointment by clan
//! ranking, command chat and its audiences, a commander's death and the demotion at the end. Clans
//! are written through the storage task and loaded by a restart, as a server loads them.

use cs_bot::proto::{self as p, ServerMessage as S};
use cs_storage::WarPhase;
use cs_storage::clans as db_clans;
use cs_storage::world::{WorldRequest, WorldResponse};

use super::war_life::{gm_seen, is_notice, next, stored, war_seconds};
use super::*;

const DUTIES: &str = "[[row]]\nid = 1\nchief = true\npermissions = ['transfer', 'clan_war']\n\
                      [[row]]\nid = 2\n\
                      [[row]]\nid = 3\nexternal = true\npermissions = ['transfer']\n";

fn commander_content(wars: &str) -> Content {
    Content::new()
        .part("war", wars)
        .file("tables/clan_duties.toml", DUTIES)
        // The names of the creation tables below (GST-110).
        .file("strings/en/nation.toml", "'nation.one' = 'One'\n")
        .file("tables/nations.toml", "[[row]]\nid = 1\nname = 'nation.one'\n")
}

/// A clan of nation 1 named `name` led by `members[0]` (duty 1, the others duty 2) at ranking
/// place `place`.
pub(super) async fn seed_clan(world: &World, members: &[CharId], name: &str, place: u16) -> u32 {
    let member = |character: CharId, duty: u8| db_clans::Member {
        character,
        clan: 0,
        name: String::new(),
        level: 3,
        class: 1,
        duty,
        joined: 1,
        donated: 0,
        last_online: 1,
        note: String::new(),
    };
    let mut clan = db_clans::Clan::new(1, name.into(), members[0], 1, 5, 1);
    clan.ranking = place;
    let reply = world
        .storage()
        .world_request(WorldRequest::Clan(Box::new(db_clans::Request::Create {
            world: WORLD,
            clan: clan.clone(),
            chief: member(members[0], 1),
            payment: None,
        })))
        .unwrap()
        .await
        .unwrap();
    let WorldResponse::Clan(db_clans::Response::Created(id)) = reply else {
        panic!("{reply:?}")
    };
    clan.id = id;
    let upsert = members[1..]
        .iter()
        .map(|&character| db_clans::Member {
            clan: id,
            ..member(character, 2)
        })
        .collect();
    world
        .storage()
        .world_request(WorldRequest::Clan(Box::new(db_clans::Request::Change {
            actor: None,
            change: db_clans::Change {
                clan,
                upsert,
                remove: vec![],
                pending: vec![],
                disband: None,
                conflict_end: None,
                alliances: Vec::new(),
            },
        })))
        .unwrap()
        .await
        .unwrap();
    id
}

fn command_line(bot: &Bot, text: &str) {
    bot.send_chat(p::ChatSend {
        channel: p::ChatChannel::Command,
        to: None,
        text: text.into(),
    })
    .unwrap();
}

fn rally(m: &S) -> bool {
    matches!(m, S::ChatReceive(line) if line.channel == p::ChatChannel::Command && line.text == "rally")
}

/// WAR-030, WAR-031, WAR-034: `war commanders` walks the nation's clans by ranking place and
/// appoints the chiefs who are online and in the war's zone, up to `commanders`: their duty
/// becomes `war.commander_duty` (`EntitySocial` tells the viewers) and the nation gets the
/// `commanders` notice listing them; with nobody to appoint the `no_commanders` notice goes to
/// the GMs. Command chat is refused to anyone but a commander and reaches the audience
/// `war.command_audience` names: the commanders, or every player of the nation in the war's
/// zones. The end restores each commander's previous duty.
#[tokio::test]
async fn war_030_031_034_ranked_chiefs_command_chat_audiences_and_demotion() {
    let _timed = Timed::start("war_030_031_034");
    for audience in ["commanders", "nation_zone"] {
        let wars = format!(
            "commander_duty = 3\ncommand_audience = \"{audience}\"\n\
             [[war]]\nid = 7\nname = \"war.example\"\nzones = [1]\nnations = [1]\ncommanders = 2\n\
             closing = [{{at = 0, action = \"demote\"}}, {{at = 0, action = \"end\"}}]\n\
             notices = {{commanders = \"war.appointed\", no_commanders = \"war.no_commanders\", \
             commander_killed = \"war.commander_killed\"}}\n"
        );
        let world = World::start_restartable(commander_content(&wars), |_| ()).await;
        let admin = world.player(Seed::new("Admin").gm(GmLevel::Administrator)).await;
        let mut ids = Vec::new();
        for (name, zone) in [
            ("Sleeping", 1),
            ("Abroad", 2),
            ("First", 1),
            ("Second", 1),
            ("Third", 1),
        ] {
            ids.push(
                world
                    .player(Seed {
                        zone,
                        ..Seed::new(name)
                    })
                    .await,
            );
        }
        let enemy = world
            .player(Seed {
                nation: 2,
                ..Seed::new("Enemy")
            })
            .await;
        for (index, clan) in ["Dormant", "Voyagers", "Amber", "Birch", "Cedar"]
            .into_iter()
            .enumerate()
        {
            seed_clan(&world, &[ids[index]], clan, index as u16 + 1).await;
        }
        let world = world.restart().await;

        let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
        let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
        assert!(opened.ok, "{opened:?}");
        // No chief is online yet.
        let (none, gm_saw) = gm_seen(&mut gm, gm_entity, "war commanders 7").await;
        assert!(none.ok, "{none:?}");
        assert!(
            gm_saw.iter().any(|m| is_notice(m, "war.no_commanders")),
            "{gm_saw:?}"
        );

        let (mut abroad, abroad_entity, _) = world.join("Abroad", ids[1]).await;
        let (mut first, first_entity, _) = world.join("First", ids[2]).await;
        let (mut second, _, _) = world.join("Second", ids[3]).await;
        let (mut third, third_entity, _) = world.join("Third", ids[4]).await;
        let (mut foe, foe_entity, _) = world.join("Enemy", enemy).await;
        let (appointed, _) = gm_seen(&mut gm, gm_entity, "war commanders 7").await;
        assert!(appointed.ok, "{appointed:?}");
        world.tick(1).await.unwrap();
        let clans = world.server().clans(WORLD).unwrap();
        // Sleeping is offline and Abroad outside the war's zone; Amber and Birch fill the two places.
        for (index, duty) in [(0, 1), (1, 1), (2, 3), (3, 3), (4, 1)] {
            assert_eq!(clans.membership(ids[index]).unwrap().duty, duty, "{index}");
        }
        next(&mut third, |m| {
            matches!(m, S::EntitySocial(tag) if tag.id == first_entity
                && tag.social.clan.as_ref().is_some_and(|clan| clan.duty == 3))
        })
        .await;
        let S::Notice(notice) = next(&mut first, |m| is_notice(m, "war.appointed")).await else {
            unreachable!()
        };
        // Q-1721: `commanders`' declared order (WAR-110).
        assert_eq!(
            notice.args,
            declared_args::args(
                declared_args::war("commanders"),
                &[
                    ("list", "Amber First, Birch Second"),
                    ("nation", "@nation.one"),
                    ("war", "@war.example"),
                ]
            )
        );

        // WAR-031: only commanders speak on the channel; the audience decides who hears.
        command_line(&third, "refused");
        next(
            &mut third,
            |m| matches!(m, S::ChatFail(fail) if fail.reason == p::ChatFailReason::NoChannel),
        )
        .await;
        command_line(&first, "rally");
        next(&mut second, rally).await;
        let heard = zone_barrier(&mut third, third_entity).await;
        assert_eq!(heard.iter().any(rally), audience == "nation_zone", "{heard:?}");
        assert!(!zone_barrier(&mut foe, foe_entity).await.iter().any(rally));
        assert!(!zone_barrier(&mut abroad, abroad_entity).await.iter().any(rally));

        // WAR-034: the end gives the chiefs their duty back.
        let (closed, _) = gm_seen(&mut gm, gm_entity, "war close 7").await;
        assert!(closed.ok, "{closed:?}");
        world.war_tick().await.unwrap();
        assert_eq!(stored(&world, 7).await.state, WarPhase::Closed);
        assert_eq!(clans.membership(ids[2]).unwrap().duty, 1);
        assert_eq!(clans.membership(ids[3]).unwrap().duty, 1);
        drop((gm, abroad, first, second, third, foe));
        world.end().await;
    }
}

/// WAR-080, WAR-034: a `demote` step of an event war gives the commanders their duty back and
/// leaves the stored instance with none.
#[tokio::test]
async fn war_034_080_a_demote_step_clears_the_stored_commanders() {
    let _timed = Timed::start("war_034_080");
    let wars = "commander_duty = 3\n\
                [[war]]\nid = 7\nname = \"war.example\"\nkind = \"event\"\nzones = [1]\nnations = [1]\n\
                commanders = 1\nsteps = [{at = 5, action = \"demote\"}]\n\
                closing = [{at = 0, action = \"end\"}]\n";
    let world = World::start_restartable(commander_content(wars), |_| ()).await;
    let admin = world.player(Seed::new("Admin").gm(GmLevel::Administrator)).await;
    let chief = world.player(Seed::new("Chief")).await;
    seed_clan(&world, &[chief], "Amber", 1).await;
    let world = world.restart().await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (_chief, _, _) = world.join("Chief", chief).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (appointed, _) = gm_seen(&mut gm, gm_entity, "war commanders 7").await;
    assert!(appointed.ok, "{appointed:?}");
    let clans = world.server().clans(WORLD).unwrap();
    assert_eq!(clans.membership(chief).unwrap().duty, 3);
    assert!(stored(&world, 7).await.progress.commanders.contains_key(&chief));
    war_seconds(&world, 5).await;
    let row = stored(&world, 7).await;
    assert_eq!((row.state, row.progress.opening_step), (WarPhase::Open, 1));
    assert!(
        row.progress.commanders.is_empty(),
        "{:?}",
        row.progress.commanders
    );
    assert_eq!(clans.membership(chief).unwrap().duty, 1);
    drop(gm);
    world.end().await;
}

/// WAR-013, WAR-034: a `demote` closing step gives the commanders their duty back when it runs,
/// before the end, and the closing's progress is stored after each step that is not the last.
#[tokio::test]
async fn war_013_034_a_closing_demote_step_runs_before_the_end() {
    let _timed = Timed::start("war_013_034");
    let wars = "commander_duty = 3\n\
                [[war]]\nid = 7\nname = \"war.example\"\nzones = [1]\nnations = [1]\ncommanders = 1\n\
                closing = [{at = 0, action = \"demote\"}, {at = 30, action = \"end\"}]\n";
    let world = World::start_restartable(commander_content(wars), |_| ()).await;
    let admin = world.player(Seed::new("Admin").gm(GmLevel::Administrator)).await;
    let chief = world.player(Seed::new("Chief")).await;
    seed_clan(&world, &[chief], "Amber", 1).await;
    let world = world.restart().await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (_chief, _, _) = world.join("Chief", chief).await;
    for line in ["war open 7", "war commanders 7", "war close 7"] {
        let (reply, _) = gm_seen(&mut gm, gm_entity, line).await;
        assert!(reply.ok, "{line}: {reply:?}");
    }
    let clans = world.server().clans(WORLD).unwrap();
    assert_eq!(clans.membership(chief).unwrap().duty, 3);
    world.war_tick().await.unwrap();
    let row = stored(&world, 7).await;
    assert_eq!((row.state, row.next_step), (WarPhase::Closing, 1));
    assert_eq!(clans.membership(chief).unwrap().duty, 1);
    drop(gm);
    world.end().await;
}

/// WAR-030, WAR-032, WAR-034: `commanders_after` appoints by itself, and a later `war commanders`
/// only tops up; a commander who dies while the war is open loses the role at once (its previous
/// duty back) and the nation gets `commander_killed` with its clan and name; a commander who
/// handed its clan on keeps the duty the transfer gave it; a restart during closing demotes the
/// remaining commanders and ends the war.
#[tokio::test]
async fn war_030_032_034_timed_appointment_death_transfer_and_restart() {
    let _timed = Timed::start("war_030_032_034");
    let wars = "commander_duty = 3\n\
                [[war]]\nid = 7\nname = \"war.example\"\nzones = [1]\nnations = [1]\ncommanders = 3\n\
                commanders_after = 3\nclosing = [{at = 900, action = \"end\"}]\n\
                notices = {commanders = \"war.appointed\", commander_killed = \"war.commander_killed\"}\n";
    let world = World::start_restartable(commander_content(wars), |_| ()).await;
    let admin = world.player(Seed::new("Admin").gm(GmLevel::Administrator)).await;
    let first = world.player(Seed::new("First")).await;
    let second = world.player(Seed::new("Second")).await;
    let third = world.player(Seed::new("Third")).await;
    let heir = world.player(Seed::new("Heir")).await;
    seed_clan(&world, &[first], "Amber", 1).await;
    seed_clan(&world, &[second, heir], "Birch", 2).await;
    seed_clan(&world, &[third], "Cedar", 3).await;
    let world = world.restart().await;

    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut dead, dead_entity, _) = world.join("First", first).await;
    let (mut chief, _, _) = world.join("Second", second).await;
    let (_third, _, _) = world.join("Third", third).await;
    let (_heir, _, _) = world.join("Heir", heir).await;
    // Two seconds after opening nothing is appointed; at three the chiefs are.
    world.advance(Duration::from_secs(2)).await.unwrap();
    world.war_tick().await.unwrap();
    assert!(stored(&world, 7).await.progress.commanders.is_empty());
    world.advance(Duration::from_secs(1)).await.unwrap();
    world.war_tick().await.unwrap();
    next(&mut dead, |m| is_notice(m, "war.appointed")).await;
    let (topped, _) = gm_seen(&mut gm, gm_entity, "war commanders 7").await;
    assert!(topped.ok, "{topped:?}");
    assert_eq!(stored(&world, 7).await.progress.commanders.len(), 3);

    // WAR-032: a commander killed.
    let (killed, _) = gm_seen(&mut gm, gm_entity, "kill First").await;
    assert!(killed.ok, "{killed:?}");
    next(
        &mut dead,
        |m| matches!(m, S::Death(death) if death.id == dead_entity),
    )
    .await;
    world.war_tick().await.unwrap();
    let S::Notice(notice) = next(&mut chief, |m| is_notice(m, "war.commander_killed")).await else {
        unreachable!()
    };
    // Q-1721: `commander_killed`'s declared order (WAR-110).
    assert_eq!(
        notice.args,
        declared_args::args(
            declared_args::war("commander_killed"),
            &[
                ("name", "First"),
                ("clan", "Amber"),
                ("nation", "@nation.one"),
                ("war", "@war.example"),
            ]
        )
    );
    let clans = world.server().clans(WORLD).unwrap();
    assert_eq!(clans.membership(first).unwrap().duty, 1);

    // A commander who transfers its clan is left as the transfer made it.
    chief
        .clan_transfer(p::ClanTransfer { name: "Heir".into() })
        .unwrap();
    next(&mut chief, |m| {
        matches!(m, S::ClanEvent(event) if event.kind == p::ClanEventKind::Chief
            && event.other.as_deref() == Some("Heir"))
    })
    .await;
    assert_eq!(clans.membership(second).unwrap().duty, 2);
    let (closed, _) = gm_seen(&mut gm, gm_entity, "war close 7").await;
    assert!(closed.ok, "{closed:?}");
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closing);
    drop((gm, dead, chief));

    // WAR-034 through WAR-016: the restart ends the war and demotes the rest.
    let world = world.restart().await;
    let clans = world.server().clans(WORLD).unwrap();
    assert_eq!(clans.membership(second).unwrap().duty, 2);
    assert_eq!(clans.membership(heir).unwrap().duty, 1);
    assert_eq!(clans.membership(third).unwrap().duty, 1);
    let row = stored(&world, 7).await;
    assert_eq!(row.state, WarPhase::Closed);
    assert!(row.progress.commanders.is_empty());
    world.end().await;
}

/// The national and monthly point values (stats 31 and 32) of `message`, a SelfStats that
/// carries stat 31.
fn point_values(message: &S) -> Option<(Option<i32>, Option<i32>)> {
    let S::SelfStats(view) = message else {
        return None;
    };
    let stat = |id| {
        view.stats
            .iter()
            .find(|stat| stat.id == id)
            .map(|stat| stat.value)
    };
    stat(31).is_some().then(|| (stat(31), stat(32)))
}

/// Zone ticks until `bot` gets a SelfStats with the national and monthly point values (stats 31
/// and 32) `expected`; every message read on the way.
async fn point_stats(world: &World, bot: &mut Bot, entity: EntityId, expected: (i32, i32)) -> Vec<S> {
    let seen = ticked(world, bot, entity, |m| point_values(m).is_some()).await;
    let last = seen.iter().rev().find_map(point_values);
    assert_eq!(last, Some((Some(expected.0), Some(expected.1))));
    seen
}

/// The `action` result among `seen`, or else among what `bot` gets over the zone ticks that
/// follow, has `code`.
async fn result_after(
    world: &World,
    mut seen: Vec<S>,
    bot: &mut Bot,
    entity: EntityId,
    action: p::SocialAction,
    code: p::SocialCode,
) {
    let is_result = |m: &S| matches!(m, S::SocialResult(result) if result.action == action);
    if !seen.iter().any(is_result) {
        seen = ticked(world, bot, entity, is_result).await;
    }
    let Some(S::SocialResult(result)) = seen.into_iter().find(is_result) else {
        unreachable!()
    };
    assert_eq!(result.code, code, "{action:?}");
}

async fn social_result(bot: &mut Bot, action: p::SocialAction, code: p::SocialCode) {
    let S::SocialResult(result) = next(
        bot,
        |m| matches!(m, S::SocialResult(result) if result.action == action),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(result.code, code, "{action:?}");
}

/// The stored points of clan `name`, read behind every write queued before it.
async fn clan_points(world: &World, name: &str) -> u64 {
    let reply = world
        .storage()
        .world_request(WorldRequest::Clan(Box::new(db_clans::Request::Load(WORLD))))
        .unwrap()
        .await
        .unwrap();
    let WorldResponse::Clan(db_clans::Response::Snapshot { clans, .. }) = reply else {
        panic!("{reply:?}")
    };
    clans.into_iter().find(|clan| clan.name == name).unwrap().points
}

/// WAR-074: national points are the counter `points.stat` that `clans.points_counter` names:
/// donations take from it (the rule sees it as `points` and as the counter) within WAR-042's
/// clamps and leave the monthly points alone, the automatic share takes part of each positive
/// award, a leaving or removed member's refund comes back to it (clamped at `points.max`), and
/// online characters get `SelfStats` each time; a stored stat of the same id is untouched.
#[tokio::test]
async fn war_074_national_points_are_the_clan_counter_for_donations_shares_and_refunds() {
    let _timed = Timed::start("war_074");
    let rules = r#"return {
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
"#;
    let content = Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'social', 'war']\n",
        )
        .file("profile/social.toml", "[clans]\npoints_counter = 'war_credit'\ndonate_interval = 0\n")
        .file(
            "profile/war.toml",
            "[points]\nstat = 'war_credit'\nmin = 10\nmax = 65\nmonth_reset = false\n",
        )
        .file(
            "tables/stats.toml",
            "[[row]]\nid = 31\nkey = 'war_credit'\n[[row]]\nid = 32\nkey = 'national_points_month'\n",
        )
        .file("profile/rules/clan_points.luau", rules);
    let world = World::start_restartable(content, |_| ()).await;
    let alice = world.player(Seed::new("Alice").gm(GmLevel::Administrator)).await;
    let bobby = world.player(Seed::new("Bobby")).await;
    let carol = world.player(Seed::new("Carol")).await;
    for (id, points, month) in [(bobby, 60, 37), (carol, 61, 13)] {
        let mut state = world.saved(id).await;
        state.standing.points = points;
        state.standing.points_month = month;
        state.stats.push(cs_storage::StatValue { id: 31, value: 999 });
        world
            .storage()
            .save_character_state(id, state)
            .unwrap()
            .await
            .unwrap();
    }
    seed_clan(&world, &[alice, bobby, carol], "Blue", 1).await;
    let world = world.restart().await;
    let (mut chief, _, _) = world.join("Alice", alice).await;
    let (mut donor, donor_entity, _) = world.join("Bobby", bobby).await;

    for amount in [61, 51] {
        donor.clan_donate(p::ClanDonate { amount }).unwrap();
        social_result(
            &mut donor,
            p::SocialAction::ClanDonate,
            p::SocialCode::PointsTooLow,
        )
        .await;
    }
    donor.clan_donate(p::ClanDonate { amount: 26 }).unwrap();
    let seen = point_stats(&world, &mut donor, donor_entity, (34, 37)).await;
    result_after(
        &world,
        seen,
        &mut donor,
        donor_entity,
        p::SocialAction::ClanDonate,
        p::SocialCode::Ok,
    )
    .await;
    let state = world.saved(bobby).await;
    assert_eq!((state.standing.points, state.standing.points_month), (34, 37));
    assert!(
        state
            .stats
            .contains(&cs_storage::StatValue { id: 31, value: 999 })
    );
    assert_eq!(clan_points(&world, "Blue").await, 26);

    chief
        .clan_method_set(p::ClanMethodSet {
            method: p::ClanMethod::Auto,
        })
        .unwrap();
    // The change is answered with the clan's points in the new method, or with its result.
    let changed = next(&mut chief, |m| {
        matches!(m, S::ClanPoints(points) if points.method == p::ClanMethod::Auto)
            || matches!(m, S::SocialResult(result) if result.action == p::SocialAction::ClanMethod)
    })
    .await;
    assert!(!matches!(changed, S::SocialResult(result) if result.code != p::SocialCode::Ok));
    // 9 awarded: 3 to the clan, 6 kept (monthly gets all 9); Carol's 61 + 6 stops at 65.
    for (line, id, expected, clan) in [
        ("points Bobby 9", bobby, (40, 46), 29),
        ("points Carol 9", carol, (64, 22), 30),
    ] {
        assert!(gm_reply(&mut chief, line).await.ok, "{line}");
        if id == bobby {
            point_stats(&world, &mut donor, donor_entity, expected).await;
        }
        let standing = world.saved(id).await.standing;
        assert_eq!(
            (standing.points, standing.points_month),
            (expected.0.into(), expected.1.into()),
            "{line}"
        );
        assert_eq!(clan_points(&world, "Blue").await, clan, "{line}");
    }

    donor.clan_leave().unwrap();
    let seen = point_stats(&world, &mut donor, donor_entity, (65, 46)).await;
    result_after(
        &world,
        seen,
        &mut donor,
        donor_entity,
        p::SocialAction::ClanLeave,
        p::SocialCode::Ok,
    )
    .await;
    let standing_now = world.saved(bobby).await.standing;
    assert_eq!((standing_now.points, standing_now.points_month), (65, 46));
    assert_eq!(clan_points(&world, "Blue").await, 1);
    chief.clan_remove(p::ClanRemove { name: "Carol".into() }).unwrap();
    next(&mut chief, |m| {
        matches!(m, S::ClanEvent(event) if event.kind == p::ClanEventKind::Removed
            && event.name.as_deref() == Some("Carol"))
    })
    .await;
    let standing_now = world.saved(carol).await.standing;
    assert_eq!((standing_now.points, standing_now.points_month), (65, 22));
    assert_eq!(clan_points(&world, "Blue").await, 0);
    drop((chief, donor));
    world.end().await;
}
