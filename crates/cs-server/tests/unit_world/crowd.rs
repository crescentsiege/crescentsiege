//! Crowds (SRV-010A, Q-2454): what each player of a crowd is sent, message for message, and a
//! bench that times the zone's tick phases with N players in one interest area.

use std::fmt::Write as _;

use cs_server::server::TickPhases;

use super::*;

/// Every strike hits for 1 hp, so nobody dies in the recorded ticks.
const RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
}
"#;

/// 16 m interest regions (so a 3×3 area is 48 m across), strikes on any nation, no
/// regeneration in a test's time; template 1 an aggressive monster that strikes the players
/// near it, template 2 a passive target the players swing at, both with hp to spare.
fn crowd_content() -> Content {
    Content::new()
        .part("interest", "region_size = 16.0\nradius = 1\n")
        .part("combat", "protect_own_nation = false\n")
        .part("regen", "interval = 600.0\n")
        .part("wander", "player_radius = 0.0\n")
        .rules(RULES)
        .templates(&rows(&[
            (1, "nation = 2\nrun_speed = 0.0\nwalk_speed = 0.0"),
            (2, "nation = 2\nrun_speed = 0.0\nwalk_speed = 0.0"),
        ]))
        .combat(&rows(&[
            (
                1,
                "hp_max = 1000000\naggression = 'aggressive'\nsearch_range = 6.0\nattack_range = 6.0\nattack_interval = 0.6\nflags = ['fight_in_range']",
            ),
            (2, "hp_max = 1000000\naggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 24.0, 20.0), (2, 24.0, 24.0)]))
}

/// A distinct client address for player `index` (the login throttles count per address).
fn address(index: usize) -> SocketAddr {
    SocketAddr::from(([10, 77, (index / 250) as u8, (index % 250) as u8 + 1], 1000))
}

/// An arena of `players` with no one in the world yet; `place` gives each one's start.
async fn crowd(names: &[String], place: impl Fn(usize) -> (f32, f32)) -> Arena {
    let players: Vec<Player<'_>> = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let (x, z) = place(index);
            player(name, x, z)
        })
        .collect();
    let mut arena = Arena::seeded(crowd_content(), &players, |config| {
        config.worlds[0].capacity = config.worlds[0].capacity.max(names.len() as u32 + 8);
    })
    .await;
    for (index, name) in names.iter().enumerate() {
        arena.enter_from(name, index, address(index)).await;
    }
    arena
}

/// FNV-1a over the text: a stable digest of a recorded stream.
fn digest(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// What player `index` does at recorded tick `tick`: the move it reports, if any. Players 0–3
/// stand by the passive target and swing at it; 4–9 walk back and forth across the square
/// they start in; 10 walks east out of the others' 3×3 area at tick 9 and back in at 39; 11
/// sits at tick 6, stands at 20 and emotes at 26 (in `script_requests`).
fn scripted_move(index: usize, tick: u16, start: (f32, f32)) -> Option<MoveInput> {
    let (x, z) = start;
    match index {
        4..=9 => {
            // 0.2 m a tick (4 m/s at 20 Hz): 10 ticks out, 10 back.
            let leg = f32::from(tick % 20);
            let offset = if leg < 10.0 { leg } else { 20.0 - leg };
            let along = 0.2 * (offset + 1.0);
            let to = if index.is_multiple_of(2) {
                [x + along, 0.0, z]
            } else {
                [x, 0.0, z + along]
            };
            Some(input(to, tick + 1, MoveMode::Run))
        }
        10 => {
            // From x = 46 (region 2) east at 0.2 m a tick past 48 (region 3), then back.
            let steps = if tick < 24 {
                f32::from(tick) + 1.0
            } else {
                48.0 - f32::from(tick)
            };
            Some(input([x + 0.2 * steps, 0.0, z], tick + 1, MoveMode::Run))
        }
        _ => None,
    }
}

/// The requests other than moves at recorded tick `tick` (fighting and postures).
fn script_requests(arena: &Arena, index: usize, tick: u16, target: EntityId) {
    let bot = &arena.bots[index];
    match (index, tick) {
        (0..=3, 0) => bot.attack_start(target).unwrap(),
        (11, 6) => bot
            .send(cs_bot::proto::ClientMessage::Posture(cs_bot::proto::Posture {
                sitting: true,
            }))
            .unwrap(),
        (11, 20) => bot
            .send(cs_bot::proto::ClientMessage::Posture(cs_bot::proto::Posture {
                sitting: false,
            }))
            .unwrap(),
        (11, 26) => bot
            .send(cs_bot::proto::ClientMessage::Emote(cs_bot::proto::Emote {
                action: 1,
            }))
            .unwrap(),
        _ => {}
    }
}

const RECORDED_PLAYERS: usize = 12;
const RECORDED_TICKS: u16 = 44;

/// Where each recorded player starts: 0–3 by the passive target at (24, 24), 4–9 spread over
/// the square (16..32, 16..32), 10 at x = 46 in the square east of it, 11 at (20, 30).
fn recorded_start(index: usize) -> (f32, f32) {
    match index {
        0..=3 => (22.5 + index as f32, 25.0),
        4..=9 => (17.0 + 2.0 * (index - 4) as f32, 17.5 + (index - 4) as f32),
        10 => (46.0, 28.0),
        _ => (20.0, 30.0),
    }
}

/// Runs the recorded crowd: each tick every scripted request and move is sent and taken in by
/// the zone (a `TargetHp` round trip per player), then one tick runs. Returns each player's
/// stream as text, one `Debug` line per message, `ServerClock` aside.
async fn record_crowd() -> Vec<String> {
    let names: Vec<String> = (0..RECORDED_PLAYERS)
        .map(|index| format!("Crowd{index:02}"))
        .collect();
    let mut arena = crowd(&names, recorded_start).await;
    let target = arena.npc(2).await;
    let mut streams = vec![String::new(); RECORDED_PLAYERS];
    // What entering sent stays out: it is the same before and after, and long.
    for index in 0..RECORDED_PLAYERS {
        arena.messages(index).await;
    }
    for tick in 0..RECORDED_TICKS {
        for index in 0..RECORDED_PLAYERS {
            script_requests(&arena, index, tick, target);
            if let Some(report) = scripted_move(index, tick, recorded_start(index)) {
                arena.bots[index].move_input(report).unwrap();
            }
            for message in arena.messages(index).await {
                writeln!(streams[index], "{tick} {message:?}").unwrap();
            }
        }
        arena.tick(1).await;
    }
    for (index, stream) in streams.iter_mut().enumerate() {
        for message in arena.messages(index).await {
            writeln!(stream, "end {message:?}").unwrap();
        }
    }
    arena.stop().await;
    streams
}

/// Each recorded player's stream as (messages, digest), as the zone sent them before the
/// crowd work of SRV-010A (recorded on main at 84101920c plus the tick timing alone).
const RECORDED: [(usize, u64); RECORDED_PLAYERS] = [
    (154, 13428679485081486269),
    (154, 13428679485081486269),
    (154, 13428679485081486269),
    (154, 13428679485081486269),
    (133, 11828554399748490285),
    (133, 2552940569358586925),
    (133, 4555917525004784358),
    (137, 3877762176565217383),
    (133, 15496617557917416065),
    (133, 12886057076215660714),
    (72, 14984425116369088742),
    (154, 2461439894805911392),
];

/// SRV-010A (Q-2454, cs-spec 16798): the crowd work changes nothing a player sees. Twelve players
/// in one interest area move, cross out of it and back, sit, stand, emote, swing at an NPC and
/// are struck by another, for 44 manual ticks; each one's whole stream of messages, in order,
/// matches the one recorded on the code before the change. With `CROWD_STREAMS_OUT=<dir>` the
/// streams are written there, one file per player, to diff against.
#[tokio::test]
async fn srv_010a_each_players_stream_in_a_crowd_is_unchanged() {
    let _timed = Timed::start("srv_010a_streams");
    let streams = record_crowd().await;
    if let Some(dir) = std::env::var_os("CROWD_STREAMS_OUT") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (index, stream) in streams.iter().enumerate() {
            std::fs::write(dir.join(format!("player{index:02}.txt")), stream).unwrap();
        }
    }
    let seen: Vec<(usize, u64)> = streams
        .iter()
        .map(|stream| (stream.lines().count(), digest(stream)))
        .collect();
    // The scenario does what it says: moves, a despawn and a respawn of the walker, strikes.
    let watcher = &streams[0];
    for kind in [
        "EntityMove(",
        "EntityDespawn(",
        "EntitySpawn(",
        "AttackResult(",
        "EntityState(",
        "EntityAction(",
    ] {
        assert!(
            watcher.contains(kind),
            "{kind} missing from player 0's stream:\n{watcher}"
        );
    }
    assert_eq!(seen, RECORDED, "a player's stream changed");
}

/// The bench of SRV-010A: `CROWD_BENCH` players (a comma list, default 50,100,200,300) in one
/// 16 m square, every one moving every tick and a quarter of them swinging at an NPC that
/// strikes back, as the load tool's bots do; prints each tick phase's median and worst over
/// 20 ticks. Run with `cargo test --release -p cs-server --features test-hooks --test
/// unit_world srv_010a_crowd_bench -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a bench, run by hand"]
async fn srv_010a_crowd_bench() {
    let sizes: Vec<usize> = std::env::var("CROWD_BENCH")
        .unwrap_or_else(|_| "50,100,200,300".to_owned())
        .split(',')
        .map(|size| size.trim().parse().unwrap())
        .collect();
    let mut report = String::new();
    for size in sizes {
        let names: Vec<String> = (0..size).map(|index| format!("Bench{index:03}")).collect();
        let side = (size as f32).sqrt().ceil() as usize;
        let place = |index: usize| {
            let step = 13.0 / side as f32;
            (
                17.0 + step * (index % side) as f32,
                17.0 + step * (index / side) as f32,
            )
        };
        let entering = Instant::now();
        let mut arena = crowd(&names, place).await;
        let entered = entering.elapsed();
        let target = arena.npc(2).await;
        for index in 0..size {
            if index.is_multiple_of(4) {
                arena.bots[index].attack_start(target).unwrap();
            }
            arena.messages(index).await;
        }
        let mut ticks: Vec<(Duration, TickPhases)> = Vec::new();
        let mut received = 0usize;
        for tick in 0..24u16 {
            // One player at a time: the zone's command queue is shared, and a request it cannot
            // take closes the connection (world/session.rs), so a burst from every bot at once
            // would test that instead.
            for index in 0..size {
                let (x, z) = place(index);
                let leg = f32::from(tick % 20);
                let along = 0.2 * (if leg < 10.0 { leg } else { 20.0 - leg } + 1.0);
                let to = if index.is_multiple_of(2) {
                    [x + along, 0.0, z]
                } else {
                    [x, 0.0, z + along]
                };
                arena.bots[index]
                    .move_input(input(to, tick + 1, MoveMode::Run))
                    .unwrap();
                received += arena.messages(index).await.len();
            }
            match arena.command(Command::AdvanceTicksTimed(1)).await {
                Some(Reply::Phases(mut timed)) if tick >= 4 => ticks.append(&mut timed),
                Some(Reply::Phases(_)) => {}
                other => panic!("{other:?}"),
            }
        }
        arena.stop().await;
        let column = |pick: &dyn Fn(&(Duration, TickPhases)) -> Duration| {
            let mut values: Vec<u128> = ticks.iter().map(|tick| pick(tick).as_micros()).collect();
            values.sort_unstable();
            format!("{:>7}/{:<7}", values[values.len() / 2], values[values.len() - 1])
        };
        let mut fanout: Vec<u64> = ticks.iter().map(|tick| tick.1.fanout).collect();
        fanout.sort_unstable();
        writeln!(
            report,
            "n={size:<4} tick {} before {} moves {} move_bc {} casts {} npcs {} after {} npc_bc {} fanout {}/{} received {received} entered {entered:?}",
            column(&|tick| tick.0),
            column(&|tick| tick.1.before_moves),
            column(&|tick| tick.1.moves),
            column(&|tick| tick.1.move_broadcast),
            column(&|tick| tick.1.casts),
            column(&|tick| tick.1.npcs),
            column(&|tick| tick.1.after_npcs),
            column(&|tick| tick.1.npc_move_broadcast),
            fanout[fanout.len() / 2],
            fanout[fanout.len() - 1],
        )
        .unwrap();
        eprint!("{report}");
    }
    eprintln!("srv_010a_crowd_bench (micros, median/worst over 20 ticks):\n{report}");
}
