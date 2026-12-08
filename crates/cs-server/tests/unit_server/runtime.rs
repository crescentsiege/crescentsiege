//! The running server: zone tasks (SRV-010, ARCH-080), saves (SRV-011) and the status numbers
//! (SRV-031).

use std::time::Duration;

use cs_bot::LeaveAnswer;
use cs_bot::proto::{MoveInput, MoveMode, Role, ServerMessage};
use cs_storage::GmLevel;

use super::{Content, PASSWORD, Seed, Timed, WORLD, World, hello, session_barrier, zone_barrier};

fn step(seq: u16, position: [f32; 3]) -> MoveInput {
    MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: None,
    }
}

/// The tick and tick rate a character entering `zone` is told.
async fn entry_tick(world: &World, name: &str, zone: u16) -> (u32, u16) {
    let mut seed = Seed::new(name).at(12.0, 12.0);
    seed.zone = zone;
    let id = world.player(seed).await;
    let (mut session, _) = world.world_session(name).await;
    let entered = session.select_character(id.0).await.unwrap();
    assert_eq!(entered.zone, zone);
    (entered.tick, entered.tick_rate)
}

/// SRV-010, ARCH-080: each zone runs its own simulation at the configured tick rate, and a
/// zone's tick never waits for a connection: a client that reads nothing does not hold it up.
#[tokio::test]
async fn srv_010_arch_080_each_zone_ticks_on_its_own_and_never_waits_for_a_connection() {
    let _timed = Timed::start("srv_010");
    let world = World::start_with(Content::new(), |config| {
        config.worlds[0].tick_rate_hz = 25;
        // A small outbound queue: the silent client's fills long before the test ends.
        config.worlds[0].outbound_capacity = 64;
    })
    .await;
    let silent = world.player(Seed::new("Silent")).await;
    let mover = world.player(Seed::new("Mover").at(7.0, 4.0)).await;
    let (mut silent_session, _) = world.world_session("Silent").await;
    let entered = silent_session.select_character(silent.0).await.unwrap();
    // The rate a client is told is the configured one.
    assert_eq!(entered.tick_rate, 25);
    silent_session.zone_ready(entered.zone).await.unwrap();
    let (mut bot, entity, _) = world.join("Mover", mover).await;
    let first = entry_tick(&world, "First", 1).await.0;
    let other = entry_tick(&world, "Other", 2).await.0;

    // Zone 1 runs 400 ticks with a neighbour moving on each; the silent client reads none of
    // what it is sent. Every tick completes.
    for tick in 1..=400u16 {
        bot.move_input(step(tick, [7.0 + f32::from(tick % 20) * 0.05, 0.0, 4.0]))
            .unwrap();
        zone_barrier(&mut bot, entity).await;
        world.tick_zone(WORLD, 1, 1).await.unwrap();
    }
    // Zone 2 did not move with it: each zone has its own task and its own tick count, and a
    // newcomer is told the tick of the zone it joins and the configured rate.
    assert_eq!(entry_tick(&world, "Late", 1).await, (first + 400, 25));
    assert_eq!(entry_tick(&world, "Still", 2).await, (other, 25));
    world.tick_zone(WORLD, 2, 3).await.unwrap();
    assert_eq!(entry_tick(&world, "Later", 2).await, (other + 3, 25));
    assert_eq!(entry_tick(&world, "Same", 1).await, (first + 400, 25));
    // The mover is still served after all of it.
    session_barrier(&mut bot).await;
    world.end().await;
}

/// SRV-011: a character is saved when it leaves the world, when it changes zone, and every
/// `save_interval` (60 s by default) while it is online.
#[tokio::test]
async fn srv_011_characters_are_saved_on_logout_on_zone_change_and_every_save_interval() {
    let _timed = Timed::start("srv_011");
    let world = World::start(Content::new()).await;
    assert_eq!(
        world.server().config().worlds[0].save_interval,
        Duration::from_secs(60)
    );
    let walker = world.player(Seed::new("Walker").money(77)).await;
    let keeper = world
        .player(Seed::new("Keeper").at(8.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let (mut bot, entity, _) = world.join("Walker", walker).await;
    let (mut gm_bot, gm_entity, _) = world.join("Keeper", keeper).await;

    let walk = |seq: u16, position: [f32; 3]| step(seq, position);
    bot.move_input(walk(1, [6.2, 0.0, 4.2])).unwrap();
    zone_barrier(&mut bot, entity).await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    zone_barrier(&mut bot, entity).await;
    // Nothing is written between saves.
    assert_eq!(world.saved(walker).await.position, [6.0, 0.0, 4.0]);

    // The interval runs on Tokio's clock, paused here and stepped five seconds at a time, each
    // step with traffic so that no idle timer fires. The paused clock also jumps to the next
    // timer whenever the runtime waits on the database, so each read is judged by the clock
    // around it: a save seen by a read that ended before the interval is early; a read that
    // starts past the interval may still miss a save that just fell due (the session can answer
    // the barrier first), but the next step's barrier is answered only after that save.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let interval = 60.0;
    let (mut late, mut saved_at) = (false, None);
    for _ in 0..20 {
        tokio::time::advance(Duration::from_secs(5)).await;
        session_barrier(&mut bot).await;
        session_barrier(&mut gm_bot).await;
        let before = started.elapsed().as_secs_f32();
        let unsaved = world.saved(walker).await.position == [6.0, 0.0, 4.0];
        let after = started.elapsed().as_secs_f32();
        if !unsaved {
            // The character joined just before the clock was paused.
            assert!(after >= interval - 1.0, "saved by {after} s, before the interval");
            saved_at = Some(after);
            break;
        }
        assert!(!late, "not saved at {before} s, a step after the interval");
        late = before >= interval;
    }
    tokio::time::resume();
    saved_at.expect("no periodic save in 100 s");
    let saved = world.saved(walker).await;
    assert_eq!(
        (saved.zone, saved.position, saved.money),
        (1, [6.2, 0.0, 4.2], 77)
    );

    // A zone change: the destination is saved by the time the character has entered it.
    gm_bot.gm_command("zone 2").unwrap();
    let change = super::message(&mut gm_bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    gm_bot.zone_ready(2).await.unwrap();
    let saved = world.saved(keeper).await;
    assert_eq!((saved.zone, saved.position), (2, change.position));
    let _ = gm_entity;

    // Leaving the world: the position at that moment is saved before the answer.
    bot.move_input(walk(2, [6.4, 0.0, 4.4])).unwrap();
    zone_barrier(&mut bot, entity).await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    zone_barrier(&mut bot, entity).await;
    let answer = bot.logout().await.unwrap();
    assert!(
        !matches!(answer, LeaveAnswer::Countdown(_)),
        "an idle character leaves at once: {answer:?}"
    );
    let saved = world.saved(walker).await;
    assert_eq!((saved.zone, saved.position), (1, [6.4, 0.0, 4.4]));
    world.end().await;
}

/// SRV-031: the numbers `cs-server status` prints are the running server's: its connections
/// by protocol state, each world's characters and capacity, each zone's characters, tick times
/// and queue, the outbound queues and the storage queue.
#[tokio::test]
async fn srv_031_status_reports_the_running_servers_connections_worlds_zones_and_queues() {
    let _timed = Timed::start("srv_031");
    let world = World::start(Content::new()).await;
    let empty = world.server().status().unwrap();
    assert_eq!(empty.connections, 0);
    assert!(!empty.shutting_down);
    let capacity = world.server().config().worlds[0].capacity;
    assert_eq!(
        (
            empty.worlds.len(),
            empty.worlds[0].id,
            empty.worlds[0].characters,
            empty.worlds[0].capacity
        ),
        (1, WORLD, 0, capacity)
    );
    let zones: Vec<_> = empty.worlds[0]
        .zones
        .iter()
        .map(|zone| (zone.id, zone.available, zone.characters))
        .collect();
    assert_eq!(zones, [(1, true, Some(0)), (2, true, Some(0))]);
    assert_eq!(empty.tick.mean_ms, None, "no tick has run");

    let one = world.player(Seed::new("One")).await;
    let two = world.player(Seed::new("Two").at(8.0, 4.0)).await;
    world.account("Waiting", GmLevel::Player).await;
    let (mut first, entity, _) = world.join("One", one).await;
    let (_second, _, _) = world.join("Two", two).await;
    let mut waiting = world.connect().unwrap();
    waiting.hello(hello(Role::Login)).await.unwrap().unwrap();
    waiting.login("Waiting", PASSWORD).await.unwrap().unwrap();
    world.tick_zone(WORLD, 1, 5).await.unwrap();
    zone_barrier(&mut first, entity).await;

    let status = world.server().status().unwrap();
    assert_eq!(status.connections, 3);
    let states: Vec<_> = status
        .by_state
        .iter()
        .filter(|state| state.count > 0)
        .map(|state| (state.state.as_str(), state.count))
        .collect();
    assert_eq!(states, [("server_select", 1), ("in_world", 2)]);
    assert_eq!(status.worlds[0].characters, 2);
    let zone = &status.worlds[0].zones[0];
    assert_eq!(
        (zone.id, zone.characters, zone.dropped_inputs),
        (1, Some(2), Some(0))
    );
    assert!(zone.queue_depth.is_some() && zone.input_overflow == Some(0));
    assert_eq!(status.worlds[0].zones[1].characters, Some(0));
    assert_eq!(
        status.storage.capacity,
        world.server().config().storage.task.queue_capacity
    );
    assert_eq!(status.storage.retries, 0);
    // The line the command prints carries them.
    let line = status.to_string();
    assert!(
        line.contains("connections 3 (") && line.contains("characters 2/"),
        "{line}"
    );
    world.end().await;
}
