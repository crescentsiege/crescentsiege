//! A war's life on the running server (specs/4A §2, §3 and WAR-055, WAR-056): opening, overlap,
//! head counts, the closing sequence, banish, the stored result, placement at entry and a
//! restart. The war clock is the harness's storage clock, and the war tick runs only when a test
//! calls it, so each closing step runs at the second the test moves the clock to.

use std::collections::BTreeMap;

use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};
use cs_storage::{WarCommit, WarInstance, WarPhase};

use super::*;

/// War 7 on zone 2 for nation 1, with a timer, the counts shown and the default closing
/// sequence; war 8 on the same zone; war 9 on zone 1.
pub(super) const WARS: &str = r#"
[[war]]
id = 7
name = "war.example"
kind = "event"
zones = [2]
nations = [1]
max_minutes = 5
clear_on_open = [1]
timer = { kind = 1, slot = 3, zones = [1, 2] }
notices = { opened = "war.test.opened", no_winner = "war.test.draw", banish = "war.test.banish" }
show_counts = true
count_interval = 1.0

[[war]]
id = 8
name = "war.overlap"
zones = [2]

[[war]]
id = 9
name = "war.elsewhere"
zones = [1]
"#;

/// Zone 1 is nation 1's home, with its one nation home at (20, 4); a monument of war 7 worth
/// 4 points stands in zone 2, owned by nation 1 when the war opens.
pub(super) fn war_content(wars: &str) -> Content {
    let zones = String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
    .replacen("id = 1\n", "id = 1\nhome_nation = 1\n", 1);
    Content::new()
        .part("war", wars)
        .file("tables/zones.toml", &zones)
        .file(
            "tables/nation_homes.toml",
            "[[row]]\nid = 1\nnation = 1\nzone = 1\narea = [20.0, 4.0, 20.0, 4.0]\nheading = 0.0\n",
        )
        .file(
            "tables/war_objectives.csv",
            "id,war,index,kind,zone,nation,points\n1,7,3,monument,2,1,4\n",
        )
}

pub(super) fn in_zone(name: &str, zone: u16, x: f32, z: f32) -> Seed<'_> {
    Seed {
        zone,
        ..Seed::new(name).at(x, z)
    }
}

pub(super) fn admin(name: &str) -> Seed<'_> {
    Seed::new(name).gm(GmLevel::Administrator).at(5.0, 5.0)
}

/// The next message `bot` receives that `matches`, skipping the rest; a failure names the caller
/// and what was skipped.
#[track_caller]
pub(super) fn next<'a>(
    bot: &'a mut Bot,
    matches: impl Fn(&S) -> bool + 'a,
) -> impl std::future::Future<Output = S> + 'a {
    let caller = std::panic::Location::caller();
    async move {
        let mut skipped = Vec::new();
        let found = timeout(WATCHDOG, async {
            loop {
                let message = bot.recv().await.unwrap();
                if matches(&message) {
                    return message;
                }
                skipped.push(message);
            }
        })
        .await;
        match found {
            Ok(message) => message,
            Err(_) => panic!("no matching message at {caller}; skipped {skipped:?}"),
        }
    }
}

/// A GM command's reply and every message the GM was sent before it and up to a zone barrier
/// after it.
pub(super) async fn gm_seen(
    bot: &mut Bot,
    entity: EntityId,
    line: &str,
) -> (cs_bot::proto::GmResult, Vec<S>) {
    bot.gm_command(line).unwrap();
    let mut seen = until(bot, |m| matches!(m, S::GmResult(_))).await;
    let Some(S::GmResult(result)) = seen.pop() else {
        unreachable!()
    };
    seen.extend(zone_barrier(bot, entity).await);
    (result, seen)
}

pub(super) fn war_state(seen: &[S], war: u16, state: p::WarPhase) -> bool {
    seen.iter()
        .any(|m| matches!(m, S::WarState(s) if s.war == war && s.state == state))
}

pub(super) fn is_notice(message: &S, text: &str) -> bool {
    matches!(message, S::Notice(notice) if notice.text.as_deref() == Some(text))
}

/// Move the war clock by `seconds` and run one war tick.
pub(super) async fn war_seconds(world: &World, seconds: u64) {
    world.advance(Duration::from_secs(seconds)).await.unwrap();
    world.war_tick().await.unwrap();
}

/// The stored instance of war `id`.
pub(super) async fn stored(world: &World, id: u16) -> WarInstance {
    world
        .storage()
        .stored_wars(WORLD)
        .unwrap()
        .await
        .unwrap()
        .instances
        .into_iter()
        .find(|row| row.war == id)
        .unwrap()
}

/// WAR-010 to WAR-015, WAR-022, WAR-055 and WAR-056 on one war: a GM opens it; it sends
/// `WarState` to every player in the world, the `opened` notice and the timer, sends the players
/// of its `clear_on_open` zone home and stores the instance; a war on the same zone is refused
/// `busy` while one on another zone opens. A character stored in the war zone before the war
/// opened entered at home; one entering it now gets the objectives, score and timer unasked, and
/// the head counts of the zone each `count_interval`. `WarInfoRequest` is answered, and another
/// one within 2 s of the war clock is not; one 2 s later is. `war close` makes the war `closing` (the timer slot cleared) and the default sequence
/// runs: no winner at 18 s, the `banish` notice and the banish at 48 s (the player in the war zone
/// goes home), and the end at 120 s, which stores the result with no winner and sends `WarState`.
#[tokio::test]
async fn war_010_to_015_open_overlap_counts_closing_sequence_banish_and_result() {
    let _timed = Timed::start("war_010_to_015");
    let world = World::start(war_content(WARS)).await;
    let admin_id = world.player(admin("Admin")).await;
    let homebound = world.player(in_zone("Homebound", 1, 19.0, 4.0)).await;
    let early = world.player(in_zone("Early", 2, 24.0, 24.0)).await;
    let fighter = world.player(in_zone("Fighter", 2, 24.0, 24.0)).await;

    // WAR-022: stored in the war zone with no war open, the character enters at its home.
    let (early_bot, _, entry) = world.join("Early", early).await;
    assert_eq!(entry.entered.zone, 1);
    drop(early_bot);

    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let (mut home, _, _) = world.join("Homebound", homebound).await;
    let (opened, gm_saw) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    assert!(war_state(&gm_saw, 7, p::WarPhase::Open), "{gm_saw:?}");
    // WAR-011: `clear_on_open` sends the player in zone 1 home, then the state, notice and timer.
    let teleport = next(&mut home, |m| matches!(m, S::Teleport(_))).await;
    assert!(matches!(teleport, S::Teleport(t) if t.position[0] == 20.0 && t.position[2] == 4.0));
    let state = next(&mut home, |m| matches!(m, S::WarState(_))).await;
    assert!(
        matches!(&state, S::WarState(s) if s.war == 7 && s.state == p::WarPhase::Open
        && s.zones == [2] && s.seconds.is_some()),
        "{state:?}"
    );
    next(&mut home, |m| is_notice(m, "war.test.opened")).await;
    let timer = next(&mut home, |m| matches!(m, S::Timer(_))).await;
    assert!(matches!(timer, S::Timer(t) if t.slot == 3 && t.kind == 1 && t.seconds.is_some()));
    let row = stored(&world, 7).await;
    assert_eq!((row.state, row.owners.get(&3)), (WarPhase::Open, Some(&1)));

    // WAR-010: an overlapping war is refused, one on other zones opens beside it.
    assert_eq!(gm_reply(&mut gm, "war open 8").await.text, "busy");
    let (other, gm_saw) = gm_seen(&mut gm, gm_entity, "war open 9").await;
    assert!(
        other.ok && war_state(&gm_saw, 9, p::WarPhase::Open),
        "{other:?} {gm_saw:?}"
    );
    let (ended, gm_saw) = gm_seen(&mut gm, gm_entity, "war end 9").await;
    assert!(
        ended.ok && war_state(&gm_saw, 9, p::WarPhase::Closed),
        "{ended:?} {gm_saw:?}"
    );

    // WAR-056, WAR-011: arriving in the open war's zone brings the owners, the score and the timer.
    let (mut bot, entity, entry) = world.join("Fighter", fighter).await;
    assert_eq!(entry.entered.zone, 2);
    let mut arrival = entry.war_events.clone();
    arrival.extend(zone_barrier(&mut bot, entity).await);
    assert!(
        arrival
            .iter()
            .any(|m| matches!(m, S::WarObjectives(o) if o.war == 7
        && o.owners == [p::ObjectiveOwner { index: 3, owner: 1 }])),
        "{arrival:?}"
    );
    assert!(
        arrival
            .iter()
            .any(|m| matches!(m, S::Timer(t) if t.slot == 3 && t.kind == 1)),
        "{arrival:?}"
    );

    // WAR-012: the head count of the war zone, sent to its players because `show_counts`.
    world.war_tick().await.unwrap();
    let counts = next(&mut bot, |m| matches!(m, S::WarCounts(_))).await;
    assert!(
        matches!(&counts, S::WarCounts(c) if c.war == 7 && c.zone == 2
        && c.counts.iter().any(|n| n.nation == 1 && n.players == 1)),
        "{counts:?}"
    );

    // WAR-056, WAR-055: the information request and its 2 s interval.
    bot.send(C::WarInfoRequest(p::WarInfoRequest { war: 7 })).unwrap();
    let objectives = next(&mut bot, |m| matches!(m, S::WarObjectives(_))).await;
    assert!(
        matches!(objectives, S::WarObjectives(o) if o.owners == [p::ObjectiveOwner { index: 3, owner: 1 }])
    );
    let score = next(&mut bot, |m| matches!(m, S::WarScore(_))).await;
    assert!(matches!(score, S::WarScore(s) if s.scores == [p::NationScore { nation: 1, score: 4 }]));
    // The interval is on the war clock: still closed 1 s later, open again at 2 s.
    for step in [0, 1] {
        world.advance(Duration::from_secs(step)).await.unwrap();
        bot.send(C::WarInfoRequest(p::WarInfoRequest { war: 7 })).unwrap();
        let quiet = zone_barrier(&mut bot, entity).await;
        assert!(
            !quiet
                .iter()
                .any(|m| matches!(m, S::WarObjectives(_) | S::WarScore(_))),
            "{quiet:?}"
        );
    }
    world.advance(Duration::from_secs(1)).await.unwrap();
    bot.send(C::WarInfoRequest(p::WarInfoRequest { war: 7 })).unwrap();
    next(&mut bot, |m| matches!(m, S::WarObjectives(o) if o.war == 7)).await;
    next(&mut bot, |m| matches!(m, S::WarScore(s) if s.war == 7)).await;

    // WAR-013: closing at once, the timer slot cleared for the timer's zones.
    assert!(gm_reply(&mut gm, "war close 7").await.ok);
    next(
        &mut bot,
        |m| matches!(m, S::WarState(s) if s.war == 7 && s.state == p::WarPhase::Closing),
    )
    .await;
    let cleared = next(&mut bot, |m| matches!(m, S::Timer(_))).await;
    assert!(matches!(cleared, S::Timer(t) if t.slot == 3 && t.kind == 0));
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closing);
    // Nothing of the sequence runs before its second.
    war_seconds(&world, 17).await;
    let early_steps = zone_barrier(&mut bot, entity).await;
    assert!(
        !early_steps.iter().any(|m| is_notice(m, "war.test.draw")),
        "{early_steps:?}"
    );
    // 18 s: `announce_result` with no winner.
    war_seconds(&world, 1).await;
    next(&mut bot, |m| is_notice(m, "war.test.draw")).await;
    // 48 s: `announce banish`, and WAR-014's banish at 60 s sends the war zone's player home.
    war_seconds(&world, 30).await;
    next(&mut bot, |m| is_notice(m, "war.test.banish")).await;
    war_seconds(&world, 12).await;
    let home_change = next(&mut bot, |m| matches!(m, S::ZoneChange(_))).await;
    assert!(matches!(home_change, S::ZoneChange(c) if c.zone == 1 && c.position[0] == 20.0));
    bot.zone_ready(1).await.unwrap();
    // The player in zone 1 (not a war zone, its own home) is not moved.
    let stayed = zone_barrier(&mut gm, gm_entity).await;
    assert!(
        !stayed
            .iter()
            .any(|m| matches!(m, S::ZoneChange(_) | S::Teleport(_))),
        "{stayed:?}"
    );
    // 120 s: the end. WAR-015: the stored result, no winner.
    war_seconds(&world, 59).await;
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closing);
    war_seconds(&world, 1).await;
    let ended = zone_barrier(&mut gm, gm_entity).await;
    assert!(war_state(&ended, 7, p::WarPhase::Closed), "{ended:?}");
    let wars = world.storage().stored_wars(WORLD).unwrap().await.unwrap();
    let closed = wars.instances.iter().find(|row| row.war == 7).unwrap();
    assert_eq!((closed.state, closed.winner), (WarPhase::Closed, None));
    assert_eq!(wars.last_winners.get(&7), Some(&None));
    drop((gm, home, bot));
    world.end().await;
}

fn instance(state: WarPhase, opened: i64, scheduled_end: Option<i64>) -> WarInstance {
    WarInstance {
        war: 7,
        state,
        opened,
        scheduled_end,
        closing_started: (state == WarPhase::Closing).then_some(opened + 10),
        next_step: 0,
        winner: None,
        counts: BTreeMap::new(),
        owners: BTreeMap::from([(3, 2)]),
        captures: BTreeMap::new(),
        tallies: BTreeMap::new(),
        progress: Default::default(),
    }
}

async fn commit(world: &World, instance: WarInstance) {
    world
        .storage()
        .commit_war(WarCommit {
            world: WORLD,
            instance,
            result: None,
            results_kept: 100,
            payout: None,
        })
        .unwrap()
        .await
        .unwrap();
}

/// WAR-016 and WAR-015: a server that starts with a stored `open` instance whose end has not
/// passed resumes it with its owners (and sends it as open to an entering player); one whose end
/// has passed, or a stored `closing` one, runs the remaining steps at once without announcements
/// and ends with no new winner. The latest winner is loaded at start-up and sent as
/// `WarState.last_winner`.
#[tokio::test]
async fn war_015_016_restart_resumes_open_and_finishes_closing_silently() {
    let _timed = Timed::start("war_015_016");
    let world = World::start_restartable(war_content(WARS), |_| ()).await;
    let player = world.player(in_zone("Watcher", 1, 6.0, 4.0)).await;
    let now = world.storage_now();

    // An open instance within its time resumes as it was.
    commit(&world, instance(WarPhase::Open, now - 10, Some(now + 290))).await;
    let world = world.restart().await;
    let resumed = stored(&world, 7).await;
    assert_eq!(
        (resumed.state, resumed.owners.get(&3)),
        (WarPhase::Open, Some(&2))
    );
    let (mut bot, entity, entry) = world.join("Watcher", player).await;
    let mut seen = entry.war_events.clone();
    seen.extend(zone_barrier(&mut bot, entity).await);
    assert!(
        seen.iter()
            .any(|m| matches!(m, S::WarState(s) if s.war == 7 && s.state == p::WarPhase::Open)),
        "{seen:?}"
    );
    drop(bot);

    // A stored `closing` instance finishes at start-up without its announcements.
    commit(&world, instance(WarPhase::Closing, now - 20, Some(now + 290))).await;
    let world = world.restart().await;
    let finished = stored(&world, 7).await;
    assert_eq!((finished.state, finished.winner), (WarPhase::Closed, None));
    let (mut bot, entity, entry) = world.join("Watcher", player).await;
    let mut seen = entry.war_events.clone();
    seen.extend(zone_barrier(&mut bot, entity).await);
    assert!(!seen.iter().any(|m| matches!(m, S::Notice(_))), "{seen:?}");
    drop(bot);

    // An open instance past its end is finished the same way, and a stored winner is loaded.
    let mut expired = instance(WarPhase::Open, now - 400, Some(now - 100));
    expired.winner = None;
    commit(&world, expired).await;
    let world = world.restart().await;
    let wars = world.storage().stored_wars(WORLD).unwrap().await.unwrap();
    let row = wars.instances.iter().find(|row| row.war == 7).unwrap();
    assert_eq!((row.state, row.owners.get(&3)), (WarPhase::Closed, Some(&2)));
    assert_eq!(wars.last_winners.get(&7), Some(&None));

    // A won war: its winner is the last winner the next start-up sends.
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    assert!(gm_reply(&mut gm, "war open 7").await.ok);
    assert!(gm_reply(&mut gm, "war winner 7 1").await.ok);
    let (ended, gm_saw) = gm_seen(&mut gm, gm_entity, "war end 7").await;
    assert!(ended.ok, "{ended:?}");
    let wars = world.storage().stored_wars(WORLD).unwrap().await.unwrap();
    assert_eq!(wars.last_winners.get(&7), Some(&Some(1)), "{gm_saw:?}");
    drop(gm);
    let world = world.restart().await;
    let (mut bot, entity, entry) = world.join("Watcher", player).await;
    let mut seen = entry.war_events.clone();
    seen.extend(zone_barrier(&mut bot, entity).await);
    assert!(
        seen.iter().any(|m| matches!(m, S::WarState(s) if s.war == 7
        && s.state == p::WarPhase::Closed && s.last_winner == Some(1))),
        "{seen:?}"
    );
    drop(bot);
    world.end().await;
}
