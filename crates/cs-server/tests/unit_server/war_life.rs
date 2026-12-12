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

/// WAR-112: `ServerClock`, sent after `EnterWorld`, is sent again to the players in the world
/// when the war tick passes into a new hour, and not by a later tick in the same hour.
#[tokio::test]
async fn war_112_the_server_clock_is_sent_again_each_hour() {
    let _timed = Timed::start("war_112_clock");
    let world = World::start(war_content(WARS)).await;
    let player = world.player(in_zone("Watcher", 1, 6.0, 4.0)).await;
    let (mut bot, entity, _) = world.join("Watcher", player).await;
    let now = world.storage_now();
    let hour = (now.div_euclid(3_600) + 1) * 3_600;
    world
        .advance(Duration::from_secs((hour - now).try_into().unwrap()))
        .await
        .unwrap();
    world.war_tick().await.unwrap();
    let hour = u64::try_from(hour).unwrap();
    next(
        &mut bot,
        |m| matches!(m, S::ServerClock(clock) if clock.utc >= hour),
    )
    .await;
    // A second later, still in the same hour, the tick sends no clock.
    world.advance(Duration::from_secs(1)).await.unwrap();
    world.war_tick().await.unwrap();
    let quiet = zone_barrier(&mut bot, entity).await;
    assert!(!quiet.iter().any(|m| matches!(m, S::ServerClock(_))), "{quiet:?}");
    drop(bot);
    world.end().await;
}

/// WAR-112: a player entering the world gets `NoticeLines` with the lines of `notices_file`
/// after `EnterWorld`, empty lines kept.
#[tokio::test]
async fn war_112_entry_notices_follow_enter_world() {
    let _timed = Timed::start("war_112_entry_notices");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("entry.txt");
    std::fs::write(&path, "Market hours\n\nMeet at the gate\n").unwrap();
    let content = Content::new().part("war", &format!("notices_file = '{}'\n", path.display()));
    let world = World::start(content).await;
    let player = world.player(in_zone("Reader", 1, 6.0, 4.0)).await;
    let (mut bot, _) = world.world_session("Reader").await;
    bot.select_character(player.0).await.unwrap();
    let lines = next(&mut bot, |m| matches!(m, S::NoticeLines(_))).await;
    assert_eq!(
        lines,
        S::NoticeLines(p::NoticeLines {
            lines: vec!["Market hours".into(), String::new(), "Meet at the gate".into()],
        })
    );
    drop(bot);
    world.end().await;
}

/// WAR-113: a server started inside a schedule window opens the war at once when its last
/// instance is from before the window, but not when it already ran in this window.
#[tokio::test]
async fn war_113_a_start_inside_the_window_opens_only_a_war_not_yet_run_in_it() {
    let _timed = Timed::start("war_113_restart");
    // A window every day from 00:00 to the next 00:00: the server is always inside one.
    let world = World::start_restartable(war_content(WARS), |config| {
        config.war.schedule =
            vec![cs_server::config::WarSchedule::new(7, (0..7).collect(), "00:00", "00:00", vec![]).unwrap()];
    })
    .await;
    let now = world.storage_now();
    commit(&world, instance(WarPhase::Closed, now - 2 * 86_400, None)).await;
    let world = world.restart().await;
    assert_eq!(stored(&world, 7).await.state, WarPhase::Open);
    commit(&world, instance(WarPhase::Closed, now, None)).await;
    let world = world.restart().await;
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closed);
    world.end().await;
}

/// WAR-011, WAR-120: the `open_war` rule opens a closed war; it gets the realm time, the war
/// clock moved by `utc_offset_minutes`.
#[tokio::test]
async fn war_011_120_the_open_war_rule_reads_realm_time() {
    let _timed = Timed::start("war_011_open_rule");
    // 1970-01-08 00:00 UTC is 09:00 realm time at UTC+9.
    const THURSDAY: i64 = 7 * 86_400;
    let rule = "return { open_war = function(war, realm)\n  return war.id == 7 and realm.day == 8 and realm.hour == 9 and realm.minute == 0\nend }\n";
    let world = World::start_with(
        war_content(WARS).file("profile/rules/open_war.luau", rule),
        |config| {
            config.war.set_clock_for_test(THURSDAY);
            config.war.utc_offset_minutes = 540;
        },
    )
    .await;
    world.war_tick().await.unwrap();
    let opened = stored(&world, 7).await;
    assert_eq!((opened.state, opened.opened), (WarPhase::Open, THURSDAY));
    world.end().await;
}

/// WAR-011, WAR-120: the `open_war` rule opens a war again after an earlier instance closed: at
/// realm minute 1 the rule says open, and the war that a GM opened and ended at minute 0 opens.
#[tokio::test]
async fn war_011_120_the_open_war_rule_reopens_a_closed_war() {
    let _timed = Timed::start("war_011_rule_reopens");
    const THURSDAY: i64 = 7 * 86_400;
    let rule =
        "return { open_war = function(war, realm)\n  return war.id == 7 and realm.minute == 1\nend }\n";
    let mut clock = None;
    let world = World::start_with(
        war_content(WARS).file("profile/rules/open_war.luau", rule),
        |config| clock = Some(config.war.set_clock_for_test(THURSDAY)),
    )
    .await;
    let clock = clock.unwrap();
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    for line in ["war open 7", "war end 7"] {
        let (reply, _) = gm_seen(&mut gm, gm_entity, line).await;
        assert!(reply.ok, "{line}: {reply:?}");
    }
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closed);
    clock.set(THURSDAY + 60);
    world.war_tick().await.unwrap();
    let reopened = stored(&world, 7).await;
    assert_eq!((reopened.state, reopened.opened), (WarPhase::Open, THURSDAY + 60));
    drop(gm);
    world.end().await;
}

/// WAR-023, WAR-006: the players in a war's zones get `ZoneRules` again when the war's state
/// changes: the open war's hostility override (row 3) while it is open, the zone's own row
/// (none) once it starts closing.
#[tokio::test]
async fn war_023_a_closing_war_sends_its_zones_the_rules_again() {
    let _timed = Timed::start("war_023_rules_again");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\nnations = [1]\nhostility = 3\n";
    let content = war_content(wars).file("tables/hostility.toml", "[[row]]\nid = 3\nplayers = 'all'\n");
    let world = World::start(content).await;
    let admin_id = world.player(admin("Admin")).await;
    let inside = world.player(in_zone("Inside", 2, 24.0, 24.0)).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut bot, entity, entry) = world.join("Inside", inside).await;
    assert_eq!(entry.entered.zone, 2);
    assert_eq!(entry.rules.as_ref().and_then(|rules| rules.hostility), Some(3));
    zone_barrier(&mut bot, entity).await;
    let (closed, _) = gm_seen(&mut gm, gm_entity, "war close 7").await;
    assert!(closed.ok, "{closed:?}");
    let rules = next(&mut bot, |m| matches!(m, S::ZoneRules(_))).await;
    assert!(
        matches!(&rules, S::ZoneRules(rules) if rules.hostility.is_none()),
        "{rules:?}"
    );
    drop((gm, bot));
    world.end().await;
}

/// WAR-115, WAR-011: `war open <war> <minutes>` on a `siege` war ends it after the given
/// minutes, and `0` there keeps the siege's own `max_minutes` (a siege always has an end).
#[tokio::test]
async fn war_115_a_siege_opens_for_the_given_minutes_or_its_maximum() {
    let _timed = Timed::start("war_115_siege_minutes");
    let wars = "[[war]]\nid = 7\nname = \"war.siege\"\nkind = \"siege\"\nzones = [2]\nnations = [1]\nmax_minutes = 3\n";
    let world = World::start(war_content(wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    for (minutes, seconds) in [(1, 60), (0, 180)] {
        let line = format!("war open 7 {minutes}");
        let (reply, _) = gm_seen(&mut gm, gm_entity, &line).await;
        assert!(reply.ok, "{line}: {reply:?}");
        let row = stored(&world, 7).await;
        assert_eq!(row.scheduled_end, Some(row.opened + seconds), "{line}");
        let (ended, _) = gm_seen(&mut gm, gm_entity, "war end 7").await;
        assert!(ended.ok, "{ended:?}");
    }
    drop(gm);
    world.end().await;
}

/// WAR-013: a closing sequence without an `end` step ends the war after its last step.
#[tokio::test]
async fn war_013_a_closing_without_end_closes_after_its_last_step() {
    let _timed = Timed::start("war_013_no_end");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\nnations = [1]\n\
                closing = [{at = 0, action = \"banish\"}]\n";
    let world = World::start(war_content(wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    for line in ["war open 7", "war close 7"] {
        let (reply, _) = gm_seen(&mut gm, gm_entity, line).await;
        assert!(reply.ok, "{line}: {reply:?}");
    }
    world.war_tick().await.unwrap();
    let row = stored(&world, 7).await;
    assert_eq!((row.state, row.next_step), (WarPhase::Closed, 1));
    drop(gm);
    world.end().await;
}

/// WAR-013: an `announce_zone` closing step sends its notice to the players in the war's zones.
#[tokio::test]
async fn war_013_announce_zone_reaches_the_players_in_the_war_zones() {
    let _timed = Timed::start("war_013_zone_notice");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\nnations = [1]\n\
                closing = [{at = 0, action = \"announce_zone\", text = \"war.test.zone\"}, {at = 0, action = \"end\"}]\n";
    let world = World::start(war_content(wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let inside = world.player(in_zone("Inside", 2, 24.0, 24.0)).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut bot, _, entry) = world.join("Inside", inside).await;
    assert_eq!(entry.entered.zone, 2);
    let (closed, _) = gm_seen(&mut gm, gm_entity, "war close 7").await;
    assert!(closed.ok, "{closed:?}");
    world.war_tick().await.unwrap();
    next(&mut bot, |m| is_notice(m, "war.test.zone")).await;
    drop((gm, bot));
    world.end().await;
}

/// WAR-115, WAR-013: `war end` runs an `announce_zone` step without its notice, even for the
/// players in the war's zones.
#[tokio::test]
async fn war_115_013_war_end_skips_announce_zone() {
    let _timed = Timed::start("war_115_quiet_zone_notice");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\nnations = [1]\n\
                closing = [{at = 0, action = \"announce_zone\", text = \"war.test.zone\"}, {at = 0, action = \"end\"}]\n";
    let world = World::start(war_content(wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let inside = world.player(in_zone("Inside", 2, 24.0, 24.0)).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut bot, entity, entry) = world.join("Inside", inside).await;
    assert_eq!(entry.entered.zone, 2);
    let (ended, _) = gm_seen(&mut gm, gm_entity, "war end 7").await;
    assert!(ended.ok, "{ended:?}");
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closed);
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(!seen.iter().any(|m| is_notice(m, "war.test.zone")), "{seen:?}");
    drop((gm, bot));
    world.end().await;
}

/// WAR-060, WAR-115: a winner is set once per instance: a second `war winner` is refused
/// `already` and the first winner stays.
#[tokio::test]
async fn war_060_115_a_second_winner_is_refused() {
    let _timed = Timed::start("war_060_second_winner");
    let wars =
        "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\nnations = [1, 2]\nclose_on_victory = false\n";
    let world = World::start(war_content(wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    for line in ["war open 7", "war winner 7 1"] {
        let (reply, _) = gm_seen(&mut gm, gm_entity, line).await;
        assert!(reply.ok, "{line}: {reply:?}");
    }
    let second = gm_reply(&mut gm, "war winner 7 2").await;
    assert_eq!((second.ok, second.text.as_str()), (false, "already"));
    let row = stored(&world, 7).await;
    assert_eq!((row.state, row.winner), (WarPhase::Open, Some(1)));
    drop(gm);
    world.end().await;
}

/// WAR-110: a missing notice entry sends nothing: war 9 has no `notices`, so its opening and
/// its timed `announce_result` (no winner, at 18 s of its closing) send no `Notice`.
#[tokio::test]
async fn war_110_a_missing_notice_entry_sends_nothing() {
    let _timed = Timed::start("war_110_missing_entry");
    let world = World::start(war_content(WARS)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let mut seen = Vec::new();
    for line in ["war open 9", "war close 9"] {
        let (reply, after) = gm_seen(&mut gm, gm_entity, line).await;
        assert!(reply.ok, "{line}: {reply:?}");
        seen.extend(after);
    }
    war_seconds(&world, 18).await;
    seen.extend(zone_barrier(&mut gm, gm_entity).await);
    assert!(war_state(&seen, 9, p::WarPhase::Open), "{seen:?}");
    assert!(!seen.iter().any(|m| matches!(m, S::Notice(_))), "{seen:?}");
    drop(gm);
    world.end().await;
}

/// WAR-003: a `war` spawn appears when its war opens only in that war's zones: a spawn of war 7
/// left in zone 1, outside war 7's zone, stays away while war 7 is open, and war 9's spawn in
/// zone 1 appears when war 9 opens.
#[tokio::test]
async fn war_003_a_war_spawn_appears_only_in_its_wars_zones() {
    let _timed = Timed::start("war_003_spawns");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\nnations = [1]\n\
                [[war]]\nid = 9\nname = \"war.elsewhere\"\nzones = [1]\nnations = [1]\n";
    let content = war_content(wars)
        .templates("[[row]]\nid = 11\nkind = 'npc'\n[[row]]\nid = 12\nkind = 'npc'\n")
        .combat("[[row]]\nid = 11\nhp_max = 20\n[[row]]\nid = 12\nhp_max = 20\n")
        .zone(
            "[[spawn]]\ntemplate = 11\nposition = [5.0, 0.0, 6.0]\nwar = 7\n\
             [[spawn]]\ntemplate = 12\nposition = [6.0, 0.0, 6.0]\nwar = 9\n",
        );
    let world = World::start(content).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let spawned =
        |template: u32| move |m: &S| matches!(m, S::EntitySpawn(spawn) if spawn.template == template);
    let (opened, mut seen) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    world.tick(1).await.unwrap();
    seen.extend(zone_barrier(&mut gm, gm_entity).await);
    let (opened, after) = gm_seen(&mut gm, gm_entity, "war open 9").await;
    assert!(opened.ok, "{opened:?}");
    seen.extend(after);
    if !seen.iter().any(spawned(12)) {
        seen.extend(ticked(&world, &mut gm, gm_entity, spawned(12)).await);
    }
    assert!(!seen.iter().any(spawned(11)), "{seen:?}");
    drop(gm);
    world.end().await;
}

/// WAR-055: a score change goes to a player outside the war's zones who sent `WarInfoRequest`
/// for the war in the last 60 s, across the war ticks in between.
#[tokio::test]
async fn war_055_a_recent_reader_outside_the_zones_gets_the_score_change() {
    let _timed = Timed::start("war_055_reader");
    let world = World::start(war_content(WARS)).await;
    let admin_id = world.player(admin("Admin")).await;
    let reader = world.player(in_zone("Reader", 1, 6.0, 4.0)).await;
    let (mut gm, _, _) = world.join("Admin", admin_id).await;
    assert!(gm_reply(&mut gm, "war open 7").await.ok);
    let (mut bot, _, _) = world.join("Reader", reader).await;
    bot.send(C::WarInfoRequest(p::WarInfoRequest { war: 7 })).unwrap();
    next(&mut bot, |m| matches!(m, S::WarScore(s) if s.war == 7)).await;
    world.war_tick().await.unwrap();
    assert!(gm_reply(&mut gm, "war objective 7 3 0").await.ok);
    world.war_tick().await.unwrap();
    next(
        &mut bot,
        |m| matches!(m, S::WarScore(s) if s.war == 7 && s.scores.contains(&p::NationScore { nation: 1, score: 0 })),
    )
    .await;
    drop((gm, bot));
    world.end().await;
}

/// WAR-055: the 60 s of a reader's `WarInfoRequest` are a window on the war clock: a score
/// change 59 s after the request still reaches the reader outside the war's zones, one at 60 s
/// no longer does.
#[tokio::test]
async fn war_055_a_reader_gets_score_changes_for_60_seconds_only() {
    let _timed = Timed::start("war_055_reader_window");
    let world = World::start(war_content(WARS)).await;
    let admin_id = world.player(admin("Admin")).await;
    let reader = world.player(in_zone("Reader", 1, 6.0, 4.0)).await;
    let (mut gm, _, _) = world.join("Admin", admin_id).await;
    assert!(gm_reply(&mut gm, "war open 7").await.ok);
    let (mut bot, entity, _) = world.join("Reader", reader).await;
    bot.send(C::WarInfoRequest(p::WarInfoRequest { war: 7 })).unwrap();
    next(&mut bot, |m| matches!(m, S::WarScore(s) if s.war == 7)).await;
    world.advance(Duration::from_secs(59)).await.unwrap();
    assert!(gm_reply(&mut gm, "war objective 7 3 0").await.ok);
    world.war_tick().await.unwrap();
    next(
        &mut bot,
        |m| matches!(m, S::WarScore(s) if s.war == 7 && s.scores.contains(&p::NationScore { nation: 1, score: 0 })),
    )
    .await;
    world.advance(Duration::from_secs(1)).await.unwrap();
    assert!(gm_reply(&mut gm, "war objective 7 3 1").await.ok);
    world.war_tick().await.unwrap();
    let late = zone_barrier(&mut bot, entity).await;
    assert!(!late.iter().any(|m| matches!(m, S::WarScore(_))), "{late:?}");
    drop((gm, bot));
    world.end().await;
}

/// WAR-055: `WarScore` goes out when the score changes, and not on a war tick that only adds a
/// player's time in the war zone.
#[tokio::test]
async fn war_055_a_tick_without_a_score_change_sends_no_score() {
    let _timed = Timed::start("war_055_no_change");
    let world = World::start(war_content(WARS)).await;
    let admin_id = world.player(admin("Admin")).await;
    let fighter = world.player(in_zone("Fighter", 2, 24.0, 24.0)).await;
    let (mut gm, _, _) = world.join("Admin", admin_id).await;
    assert!(gm_reply(&mut gm, "war open 7").await.ok);
    let (mut bot, entity, entry) = world.join("Fighter", fighter).await;
    assert_eq!(entry.entered.zone, 2);
    zone_barrier(&mut bot, entity).await;
    for _ in 0..3 {
        world.advance(Duration::from_secs(2)).await.unwrap();
        world.war_tick().await.unwrap();
    }
    let quiet = zone_barrier(&mut bot, entity).await;
    assert!(!quiet.iter().any(|m| matches!(m, S::WarScore(_))), "{quiet:?}");
    drop((gm, bot));
    world.end().await;
}

/// WAR-016, WAR-080: a server that starts with an open event war runs its `event_marks` rule
/// again, so a player entering the war zone gets the marks.
#[tokio::test]
async fn war_016_080_a_resumed_event_war_marks_again() {
    let _timed = Timed::start("war_016_080");
    let marks = "return {\n  event_marks = function(war)\n    return { npcs = {war.id + 40}, player = war.id + 50 }\n  end\n}\n";
    let content = war_content(WARS).file("profile/rules/marks.luau", marks);
    let world = World::start_restartable(content, |_| ()).await;
    let player = world.player(in_zone("Watcher", 2, 6.0, 4.0)).await;
    let now = world.storage_now();
    commit(&world, instance(WarPhase::Open, now - 10, Some(now + 290))).await;
    let world = world.restart().await;
    let (mut bot, entity, entry) = world.join("Watcher", player).await;
    let mut seen = entry.war_events.clone();
    seen.extend(zone_barrier(&mut bot, entity).await);
    assert!(
        seen.iter().any(|m| matches!(m, S::EventMarks(marks)
            if marks.war == 7 && marks.npcs == [47] && marks.player == Some(57))),
        "{seen:?}"
    );
    drop(bot);
    world.end().await;
}

/// WAR-080: opening an event war runs its `event_marks` rule, so a player entering the war zone
/// gets the marks with no GM `event marks` command.
#[tokio::test]
async fn war_080_an_event_war_marks_from_its_opening() {
    let _timed = Timed::start("war_080_open_marks");
    let marks = "return {\n  event_marks = function(war)\n    return { npcs = {war.id + 40}, player = war.id + 50 }\n  end\n}\n";
    let world = World::start(war_content(WARS).file("profile/rules/marks.luau", marks)).await;
    let admin_id = world.player(admin("Admin")).await;
    let player = world.player(in_zone("Watcher", 2, 24.0, 24.0)).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut bot, entity, entry) = world.join("Watcher", player).await;
    assert_eq!(entry.entered.zone, 2);
    let mut seen = entry.war_events.clone();
    seen.extend(zone_barrier(&mut bot, entity).await);
    assert!(
        seen.iter().any(|m| matches!(m, S::EventMarks(marks)
            if marks.war == 7 && marks.npcs == [47] && marks.player == Some(57))),
        "{seen:?}"
    );
    drop((gm, bot));
    world.end().await;
}

/// WAR-080, WAR-060: a `decide` step of an event war stores the winner it finds, and how: by
/// `score`, nation 1 holding the 4-point monument against nation 2's nothing.
#[tokio::test]
async fn war_080_060_an_event_decide_step_stores_its_winner() {
    let _timed = Timed::start("war_080_decide_step");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nkind = \"event\"\nzones = [2]\nnations = [1, 2]\n\
                victory = [\"score\"]\nclose_on_victory = false\nsteps = [{at = 1, action = \"decide\"}]\n";
    let world = World::start(war_content(wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    assert_eq!(stored(&world, 7).await.winner, None);
    war_seconds(&world, 1).await;
    let row = stored(&world, 7).await;
    assert_eq!(
        (row.state, row.winner, row.progress.decided_by.as_deref()),
        (WarPhase::Open, Some(1), Some("score"))
    );
    drop(gm);
    world.end().await;
}

/// WAR-115, WAR-013, WAR-011: `war end` on an open war starts its closing first: the closing
/// start is stored, `WarState { closing }` is sent and the timer's zones get the slot cleared,
/// before the steps run at once, without their announcements (no `no_winner` or `banish`
/// notice), and the war ends.
#[tokio::test]
async fn war_115_013_war_end_on_an_open_war_closes_it_first() {
    let _timed = Timed::start("war_115_end_open");
    let world = World::start(war_content(WARS)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (ended, seen) = gm_seen(&mut gm, gm_entity, "war end 7").await;
    assert!(ended.ok, "{ended:?}");
    assert!(war_state(&seen, 7, p::WarPhase::Closing), "{seen:?}");
    assert!(war_state(&seen, 7, p::WarPhase::Closed), "{seen:?}");
    assert!(
        seen.iter()
            .any(|m| matches!(m, S::Timer(t) if t.slot == 3 && t.kind == 0)),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|m| matches!(m, S::Notice(_))), "{seen:?}");
    let row = stored(&world, 7).await;
    assert_eq!(row.state, WarPhase::Closed);
    assert!(row.closing_started.is_some(), "{row:?}");
    drop(gm);
    world.end().await;
}

/// WAR-115, WAR-016: `war end` on a war already closing stores the instance as an early end
/// before it runs the remaining steps at once without announcements (a restart part-way would go
/// on the same way), and the war ends.
#[tokio::test]
async fn war_115_016_war_end_on_a_closing_war_is_stored_as_an_early_end() {
    let _timed = Timed::start("war_115_end_closing");
    let world = World::start(war_content(WARS)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin_id).await;
    for line in ["war open 7", "war close 7"] {
        let (reply, _) = gm_seen(&mut gm, gm_entity, line).await;
        assert!(reply.ok, "{line}: {reply:?}");
    }
    let row = stored(&world, 7).await;
    assert_eq!((row.state, row.progress.early_end), (WarPhase::Closing, false));
    let (ended, seen) = gm_seen(&mut gm, gm_entity, "war end 7").await;
    assert!(ended.ok, "{ended:?}");
    assert!(!seen.iter().any(|m| matches!(m, S::Notice(_))), "{seen:?}");
    let row = stored(&world, 7).await;
    assert_eq!((row.state, row.progress.early_end), (WarPhase::Closed, true));
    drop(gm);
    world.end().await;
}

/// WAR-016, WAR-060: a stored `closing` instance finished at start-up ends with no new winner,
/// even when its `decide` step would find one (`score`: nation 2 holds the 4-point monument).
#[tokio::test]
async fn war_016_060_a_recovered_closing_decides_no_winner() {
    let _timed = Timed::start("war_016_recovered_decide");
    let wars =
        "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\nnations = [1, 2]\nvictory = [\"score\"]\n";
    let world = World::start_restartable(war_content(wars), |_| ()).await;
    let now = world.storage_now();
    commit(&world, instance(WarPhase::Closing, now - 20, Some(now + 290))).await;
    let world = world.restart().await;
    let row = stored(&world, 7).await;
    assert_eq!(
        (row.state, row.winner, row.progress.decided_by.as_deref()),
        (WarPhase::Closed, None, None)
    );
    world.end().await;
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
