//! T-ROM-07 (ROM-003): 60 event rooms of one zone with 4 bots each, opened in one run while the zones tick on
//! Tokio's clock, and no tick of any other zone (room 0 of zones 1 and 2, each with 4 bots of its own) over its
//! budget (1 / tick rate); and no tick above 15 ms in zone 1, which the 240 room bots leave (Q-2669: the move-in's
//! return-place write never holds the tick).
//!
//! Heavy: 240 room bots and 8 others, 62 zone tasks ticking in real time. It is ignored in the normal run; a heavy
//! run takes it, also pinned to a few cores (`taskset -c 0-3`), since a box with many cores hides contention:
//!
//! `cargo test -p cs-server --features test-hooks --test rooms_load -- --ignored --nocapture`
//!
//! `CS_ROOMS_LOAD_SECONDS` sets how long the bots play after the last room opened (default 20).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use cs_bot::Bot;
use cs_bot::proto::{EntityId, MoveInput, MoveMode, Platform, Role, ServerMessage};
use cs_server::server::Harness;
use cs_storage::{CharId, CharacterState, NewCharacter};
use tokio::time::timeout;

#[allow(dead_code, reason = "the helpers other targets use")]
#[path = "unit_world/release.rs"]
mod release;
use release::{Content, REALM};

const WORLD: u16 = 1;
const PASSWORD: &str = "test account password";
const HZ: u16 = 20;
const ROOMS: u16 = 60;
const PER_ROOM: usize = 4;
const WATCHDOG: Duration = Duration::from_secs(120);

/// A monster in every room and in room 0; the row of room 60 makes the file offer 60 room numbers (ROM-002).
const ZONE: &str = "
[[spawn]]
template = 1
heading = 0.0
count = 4
area = { rect = [6.0, 6.0, 14.0, 14.0] }
respawn = 1.0

[[spawn]]
template = 1
position = [12.0, 0.0, 12.0]
heading = 0.0
room = 60
";

fn content() -> Content {
    Content::new()
        .templates("[[row]]\nid = 1\nnation = 2\n")
        .combat("[[row]]\nid = 1\naggression = 'peaceful'\n")
        .zone(ZONE)
}

async fn character(harness: &Harness, name: &str, zone: u16, x: f32, z: f32) -> CharId {
    let store = harness.storage();
    let hash = cs_storage::password::hash(PASSWORD, &harness.server().config().login.password_hash).unwrap();
    let account = store.create_account(name, hash).unwrap().await.unwrap();
    store
        .create_character(NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: name.to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![],
            state: CharacterState {
                zone,
                position: [x, 0.0, z],
                hp: 100,
                mp: 50,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap()
        .id
}

async fn join(harness: &Harness, name: &str, id: CharId, index: usize) -> (Bot, EntityId) {
    let hello = |role| Bot::hello_request("0.1.0", Platform::Linux, REALM, role);
    let from = SocketAddr::from(([10, 1, (index / 250) as u8, (index % 250) as u8 + 1], 1000));
    let mut login = harness.connect_from(from).unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(name, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = harness.connect_world_from(WORLD, from).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entered = bot.select_character(id.0).await.unwrap();
    bot.zone_ready(entered.zone).await.unwrap();
    (bot, entered.entity)
}

/// Reads whatever the bot is sent, following a zone change, until `until`; walks a small square and keeps
/// attacking the first monster it sees.
async fn play(mut bot: Bot, start: [f32; 3], until: Instant) {
    let mut seq: u16 = 0;
    let mut corner = 0usize;
    let mut next_move = Instant::now();
    let mut target: Option<EntityId> = None;
    let corners = [[0.0, 0.0], [1.5, 0.0], [1.5, 1.5], [0.0, 1.5]];
    while Instant::now() < until {
        if Instant::now() >= next_move {
            corner = (corner + 1) % corners.len();
            seq = seq.wrapping_add(1);
            let [dx, dz] = corners[corner];
            let _ = bot.move_input(MoveInput {
                seq,
                tick: u32::MAX,
                position: [start[0] + dx, start[1], start[2] + dz],
                heading: 0.0,
                mode: MoveMode::Walk,
                speed: None,
            });
            next_move = Instant::now() + Duration::from_millis(500);
        }
        match tokio::time::timeout(Duration::from_millis(50), bot.recv()).await {
            Ok(Ok(ServerMessage::ZoneChange(change))) => {
                let _ = bot.zone_ready(change.zone).await;
            }
            Ok(Ok(ServerMessage::EntitySpawn(spawn)))
                if target.is_none() && spawn.kind != cs_bot::proto::EntityKind::Player =>
            {
                target = Some(spawn.id);
                let _ = bot.attack_start(spawn.id);
            }
            Ok(Ok(ServerMessage::EntityDespawn(gone))) if Some(gone.id) == target => target = None,
            Ok(Err(_)) => return,
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "heavy (T-ROM-07): run alone with --ignored"]
async fn t_rom_07_sixty_rooms_of_four_keep_every_other_zone_within_its_tick_budget() {
    let seconds = std::env::var("CS_ROOMS_LOAD_SECONDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20u64);
    let release = content().build();
    let mut config = Harness::config(&release.root, REALM).unwrap();
    config.worlds[0].tick_rate_hz = HZ;
    config.worlds[0].simulation_seed = Some(607);
    config.worlds[0].outbound_capacity = 8192;
    config.worlds[0].capacity = 1000;
    config.background_zone_ticks_for_test = true;
    config.limits.max_connections_per_ip = 64;
    config.limits.new_connections_per_ip_per_minute = 6000;
    config.limits.rate_combat_burst = 4096;
    config.limits.rate_other_burst = 4096;
    let harness = Harness::start(config).await.unwrap();
    let server = harness.server();

    // Four bots in room 0 of each zone: the zones whose ticks are measured.
    let mut others = Vec::new();
    for zone in [1u16, 2] {
        for n in 0..PER_ROOM {
            let name = format!("Other{zone}x{n}");
            let id = character(&harness, &name, zone, 8.0 + n as f32, 8.0).await;
            others.push((
                join(&harness, &name, id, others.len()).await.0,
                [8.0 + n as f32, 0.0, 8.0],
            ));
        }
    }
    // The room bots, in room 0 until their rooms open.
    let mut room_bots = Vec::new();
    for index in 0..usize::from(ROOMS) * PER_ROOM {
        let name = format!("Roomer{index}");
        let x = 6.0 + (index % PER_ROOM) as f32;
        let id = character(&harness, &name, 1, x, 6.0).await;
        let (bot, _) = join(&harness, &name, id, 100 + index).await;
        room_bots.push((name, bot));
    }

    // One run: every room opened, paced at room_events.open_per_second on the world clock, each filled once ready.
    let started = Instant::now();
    let mut players = Vec::new();
    let play_until = |extra: u64| Instant::now() + Duration::from_secs(extra);
    let until = play_until(seconds + 60);
    for (bot, start) in others {
        players.push(tokio::spawn(play(bot, start, until)));
    }
    let mut bots = room_bots.into_iter();
    for index in 0..ROOMS {
        // ROM-003: starts are paced at room_events.open_per_second (4) on the war clock, which the storage clock
        // steps; the zones tick on Tokio's clock meanwhile.
        // The test keeps that pace in real time as well: a second between batches, 15 s for the run.
        if index > 0 && index % 4 == 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            harness.advance_storage_clock(Duration::from_secs(1));
        }
        let room = timeout(WATCHDOG, server.open_room_for_test(WORLD, 1, None))
            .await
            .expect("a room did not open")
            .unwrap();
        for (name, bot) in bots.by_ref().take(PER_ROOM) {
            server
                .enter_room_for_test(WORLD, &name, 1, room, 1)
                .await
                .unwrap();
            players.push(tokio::spawn(play(bot, [4.0, 0.0, 4.0], until)));
        }
    }
    let opened = started.elapsed();
    tokio::time::sleep(Duration::from_secs(seconds)).await;

    let stats = server.zone_tick_stats();
    let budget = Duration::from_secs(1) / u32::from(HZ);
    let rooms: Vec<_> = stats.iter().filter(|stats| stats.room != 0).collect();
    let mut report = Vec::new();
    for stats in &stats {
        if stats.room == 0 {
            report.push(format!(
                "zone {} room 0: {} ticks, mean {:?}, worst {:?}",
                stats.zone, stats.ticks, stats.mean, stats.worst
            ));
        }
    }
    let room_worst = rooms.iter().map(|stats| stats.worst).max().unwrap_or_default();
    let room_mean =
        rooms.iter().map(|stats| stats.mean).sum::<Duration>() / u32::try_from(rooms.len().max(1)).unwrap();
    println!(
        "T-ROM-07: {} rooms opened in {opened:?}; rooms' mean tick {room_mean:?}, worst {room_worst:?}; budget {budget:?}",
        rooms.len()
    );
    for line in &report {
        println!("T-ROM-07: {line}");
    }
    assert_eq!(rooms.len(), usize::from(ROOMS));
    for stats in stats.iter().filter(|stats| stats.room == 0) {
        assert!(stats.ticks > 0, "zone {} did not tick", stats.zone);
        assert!(
            stats.worst <= budget,
            "zone {} room 0 went over its budget: worst {:?} > {budget:?}",
            stats.zone,
            stats.worst
        );
        // Q-2669: the zone the players leave never waits for their return-place writes.
        if stats.zone == 1 {
            assert!(
                stats.worst <= Duration::from_millis(15),
                "zone 1, which the room players leave, had a {:?} tick",
                stats.worst
            );
        }
    }
    for player in players {
        player.abort();
    }
    harness.shutdown().await.unwrap();
}
