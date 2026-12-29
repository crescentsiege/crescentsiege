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
    crowd_with(names, place, |_| {}).await
}

/// As [`crowd`], with `edit` applied to the server's configuration.
async fn crowd_with(
    names: &[String],
    place: impl Fn(usize) -> (f32, f32),
    edit: impl FnOnce(&mut ServerConfig),
) -> Arena {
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
        edit(config);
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
/// crowd work of SRV-010A (recorded on main at 84101920c plus the tick timing alone), recorded
/// again when a first basic strike came to fall while its `AttackStart` is handled (WLD-080,
/// Q-2553): each auto-attack's strikes one tick earlier, nothing else changed.
const RECORDED: [(usize, u64); RECORDED_PLAYERS] = [
    (154, 17251972434269472861),
    (154, 10835484842089359486),
    (154, 8006267365382810171),
    (154, 8512832831287813568),
    (133, 5299018587550373484),
    (133, 13769515018853349788),
    (133, 11592251689956977861),
    (137, 10539095846428461992),
    (133, 5067193411883956696),
    (133, 7820533106892367219),
    (72, 13870203186560409715),
    (154, 17954151779467085749),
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
            // One player at a time, each move taken in before the next is sent, so that the
            // timed tick has every player's move (a burst from every bot at once would wait on
            // the zone's shared command queue instead).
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

/// The emotes `of` made that `messages` show.
fn emotes_of(messages: &[ServerMessage], of: EntityId) -> usize {
    messages
        .iter()
        .filter(|message| matches!(message, ServerMessage::EntityAction(action) if action.id == of))
        .count()
}

/// SRV-010A: a zone that falls behind holds its players' requests back rather than closing
/// their connections. Four players send 60 emotes each while their zone's actor is held, more
/// than the zone's queue (128 commands) holds with their WLD-098 counts; a client whose own
/// queue fills waits and sends again, as the stream backs up. Once the zone catches up it
/// handles every emote, and the players are all still in the world.
#[tokio::test]
async fn srv_010a_a_zone_behind_holds_requests_back_without_closing() {
    const EMOTERS: usize = 4;
    const EMOTES: usize = 60;
    let names: Vec<String> = (0..=EMOTERS).map(|index| format!("crowd{index}")).collect();
    let mut arena = crowd_with(
        &names,
        |index| (20.0 + index as f32, 20.0),
        |config| {
            config.limits.rate_other_burst = 4096;
        },
    )
    .await;
    for index in 0..=EMOTERS {
        arena.messages(index).await;
    }
    let flood = async {
        for _ in 0..EMOTES {
            for bot in &arena.bots[..EMOTERS] {
                let emote = cs_bot::proto::ClientMessage::Emote(cs_bot::proto::Emote { action: 1 });
                while let Err(error) = bot.send(emote.clone()) {
                    assert!(matches!(error, cs_bot::BotError::QueueFull), "{error:?}");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    };
    let (held, ()) = tokio::join!(arena.command(Command::Block(Duration::from_millis(500))), flood);
    assert!(matches!(held, Some(Reply::Applied)), "{held:?}");
    let watcher = arena.messages(EMOTERS).await;
    for index in 0..EMOTERS {
        let sent = arena.messages(index).await;
        assert!(
            !sent
                .iter()
                .any(|message| matches!(message, ServerMessage::Disconnect(_))),
            "player {index} was closed: {sent:?}"
        );
        let emoter = arena.ids[index];
        assert_eq!(emotes_of(&sent, emoter), EMOTES, "player {index}");
        assert_eq!(
            emotes_of(&watcher, emoter),
            EMOTES,
            "player {index}, seen by the watcher"
        );
    }
    arena.stop().await;
}

/// The move reports zone 1 has dropped for its per-tick cap so far.
fn dropped_inputs(arena: &Arena) -> u64 {
    arena
        .harness
        .server()
        .zone_tick_stats()
        .iter()
        .find(|stats| stats.zone == 1)
        .map_or(0, |stats| stats.dropped_inputs)
}

/// ARCH-082, SRV-010A (Q-2456): the input cap counts tick periods, not runs. Eight reports (the
/// cap is 4) taken by a run that covers two periods, because the zone lagged, all apply; the
/// same eight before a one-period run still lose four, dropped and counted.
#[tokio::test]
async fn arch_082_q_2456_a_run_covering_several_periods_allows_the_cap_for_each() {
    let names = vec![String::from("lagged")];
    let mut arena = crowd(&names, |_| (20.0, 20.0)).await;
    arena.messages(0).await;
    let at = [20.0, 0.0, 20.0];
    let mut seq = 0;
    let mut burst = |arena: &Arena| {
        for _ in 0..8 {
            seq += 1;
            arena.bots[0].move_input(input(at, seq, MoveMode::Stop)).unwrap();
        }
    };
    let before = dropped_inputs(&arena);
    burst(&arena);
    arena.messages(0).await;
    arena.apply(Command::TickCovering(2)).await;
    assert_eq!(
        dropped_inputs(&arena),
        before,
        "a two-period run drops none of eight"
    );

    burst(&arena);
    arena.messages(0).await;
    arena.tick(1).await;
    assert_eq!(
        dropped_inputs(&arena),
        before + 4,
        "a one-period run keeps the cap"
    );
    arena.stop().await;
}

/// Sends eight Stop reports and then a `Posture` (a request that applies the waiting reports
/// first, Q-2329) that the zone takes as arriving `offset` after its tick was due, after a tick.
async fn reports_before_a_request(arena: &Arena, seq: &mut u16, offset: Duration, sitting: bool) {
    arena.tick(1).await;
    arena.apply(Command::RequestOffset(offset)).await;
    for _ in 0..8 {
        *seq += 1;
        arena.bots[0]
            .move_input(input([20.0, 0.0, 20.0], *seq, MoveMode::Stop))
            .unwrap();
    }
    arena.bots[0]
        .send(cs_bot::proto::ClientMessage::Posture(cs_bot::proto::Posture {
            sitting,
        }))
        .unwrap();
}

/// ARCH-082, SRV-010A (Q-2456): a request's waiting reports count against the period it arrived
/// in. Eight reports (the cap is 4) before a request that arrived 120 ms (two periods at 20 Hz)
/// after its tick was due all apply; the same eight before a request 10 ms after it, within the
/// next tick's period, lose four, dropped and counted.
#[tokio::test]
async fn arch_082_q_2456_a_late_request_allows_the_cap_for_each_period_behind() {
    let names = vec![String::from("tardy")];
    let mut arena = crowd(&names, |_| (20.0, 20.0)).await;
    arena.messages(0).await;
    let mut seq = 0;
    let before = dropped_inputs(&arena);
    reports_before_a_request(&arena, &mut seq, Duration::from_millis(120), true).await;
    arena.messages(0).await;
    assert_eq!(
        dropped_inputs(&arena),
        before,
        "a request two periods late drops none of eight"
    );

    reports_before_a_request(&arena, &mut seq, Duration::from_millis(10), false).await;
    arena.messages(0).await;
    assert_eq!(
        dropped_inputs(&arena),
        before + 4,
        "a request within the period keeps the cap"
    );
    arena.stop().await;
}

/// SRV-010A: a tick's moves go to each viewer as one batch, one wake of its connection's writer
/// however many players moved, in the order each would have been sent alone (the recorder
/// above pins that order). Eight players walk one step each in a viewer's area; the viewer's
/// connection is woken once by the tick, and the viewer is sent all eight moves.
#[tokio::test]
async fn srv_010a_a_ticks_moves_reach_each_viewer_in_one_wake() {
    const MOVERS: usize = 8;
    let names: Vec<String> = (0..=MOVERS).map(|index| format!("batch{index}")).collect();
    let place = |index: usize| (6.0 + index as f32, 8.0);
    let mut arena = crowd(&names, place).await;
    for index in 0..=MOVERS {
        arena.messages(index).await;
    }
    for index in 0..MOVERS {
        let (x, z) = place(index);
        arena.bots[index]
            .move_input(input([x + 0.2, 0.0, z], 1, MoveMode::Run))
            .unwrap();
        arena.messages(index).await;
    }
    let server = arena.harness.server();
    let viewer = arena.chars[MOVERS];
    let wakes = || {
        server
            .connection_stats_for_test(WORLD, viewer)
            .unwrap()
            .outbound_wakes
    };
    let before = wakes();
    arena.tick(1).await;
    let after = wakes();
    let movers: Vec<EntityId> = arena.ids[..MOVERS].to_vec();
    let moves = arena
        .messages(MOVERS)
        .await
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::EntityMove(update) => Some(update.id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(moves, movers, "each mover's step, in the due order");
    assert_eq!(after - before, 1, "one wake for the tick's moves");
    arena.stop().await;
}

/// SRV-010A: a tick with 400 players in one interest area never exhausts a viewer's reliable
/// reserve (NET-032), so it neither loses a reliable message nor closes a connection, even on
/// this one-thread runtime, where no connection's writer drains its queue while the tick runs.
/// Every player steps each tick and a quarter of them fight; the moves are unreliable and may
/// be dropped above half a queue.
#[tokio::test]
async fn srv_010a_a_400_viewer_tick_never_exhausts_the_reliable_reserve() {
    const PLAYERS: usize = 400;
    let names: Vec<String> = (0..PLAYERS).map(|index| format!("reserve{index}")).collect();
    let place = |index: usize| (10.0 + 0.6 * (index % 20) as f32, 10.0 + 0.6 * (index / 20) as f32);
    let mut arena = crowd(&names, place).await;
    let target = arena.npc(2).await;
    for index in 0..PLAYERS {
        if index.is_multiple_of(4) {
            arena.bots[index].attack_start(target).unwrap();
        }
        arena.messages(index).await;
    }
    // The most messages any viewer had waiting after a tick: the tick's moves to it pile up.
    let mut deepest = 0;
    for tick in 0..3u16 {
        for index in 0..PLAYERS {
            let (x, z) = place(index);
            let step = 0.2 * f32::from(tick + 1);
            arena.bots[index]
                .move_input(input([x + step, 0.0, z], tick + 1, MoveMode::Run))
                .unwrap();
            arena.messages(index).await;
        }
        arena.tick(1).await;
        let server = arena.harness.server();
        for (index, &character) in arena.chars.iter().enumerate() {
            let stats = server.connection_stats_for_test(WORLD, character).unwrap();
            assert!(
                !stats.overflowed,
                "player {index}'s reserve ran out at tick {tick}: {stats:?}"
            );
            deepest = deepest.max(stats.outbound_queued);
        }
        for index in 0..PLAYERS {
            let sent = arena.messages(index).await;
            assert!(
                !sent
                    .iter()
                    .any(|message| matches!(message, ServerMessage::Disconnect(_))),
                "player {index} was closed at tick {tick}"
            );
        }
    }
    assert!(
        deepest >= PLAYERS - 1,
        "no viewer's queue held a tick's moves: {deepest}"
    );
    arena.stop().await;
}

/// How a session waiting on its zone is ended from outside.
#[derive(Clone, Copy, Debug)]
enum Ending {
    /// A second login to the account (SES-006): the lease asks the session to end.
    NewerLogin,
    /// A ban of the account (GM-010).
    Ban,
}

/// SRV-010A: a session waiting for room in its zone's queue still acts on a newer login or a
/// ban at once, not once the zone catches up. Zone 1's actor is held for 3 s while its player
/// floods emotes, so the session waits; the ending must close it within a second.
async fn a_waiting_session_is_ended_promptly(ending: Ending) {
    let names = vec![String::from("waiting")];
    let mut arena = crowd_with(
        &names,
        |_| (20.0, 20.0),
        |config| {
            config.limits.rate_other_burst = 4096;
        },
    )
    .await;
    arena.messages(0).await;
    let account = arena
        .harness
        .storage()
        .get_account_by_name(&names[0])
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .id;
    let server = arena.harness.server();
    let harness = &arena.harness;
    let bot = &mut arena.bots[0];
    let hold = server.test_combat(WORLD, 1, Command::Block(Duration::from_secs(3)));
    let end = async {
        for _ in 0..200 {
            let emote = cs_bot::proto::ClientMessage::Emote(cs_bot::proto::Emote { action: 1 });
            if bot.send(emote).is_err() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let started = Instant::now();
        let closed = async {
            let reason = timeout(Duration::from_secs(1), async {
                loop {
                    match bot.recv().await {
                        Ok(_) => {}
                        Err(cs_bot::BotError::Disconnected(reason)) => return reason,
                        Err(error) => panic!("{error}"),
                    }
                }
            })
            .await;
            (reason, started.elapsed())
        };
        let act = async {
            match ending {
                Ending::NewerLogin => {
                    let mut login = harness.connect_from(address(7)).unwrap();
                    let hello = Bot::hello_request("0.1.0", Platform::Linux, REALM, Role::Login);
                    login.hello(hello).await.unwrap().unwrap();
                    let _ = login.login(&names[0], PASSWORD).await;
                }
                Ending::Ban => server.ban_account(account, None, None).await.unwrap(),
            }
        };
        tokio::join!(closed, act).0
    };
    let (held, (reason, after)) = tokio::join!(hold, end);
    assert!(matches!(held, Some(Reply::Applied)), "{held:?}");
    let expected = match ending {
        Ending::NewerLogin => cs_bot::proto::DisconnectReason::DuplicateLogin,
        Ending::Ban => cs_bot::proto::DisconnectReason::Banned,
    };
    assert_eq!(
        reason.ok(),
        Some(expected),
        "{ending:?}: the waiting session was not closed within a second ({after:?})"
    );
    arena.stop().await;
}

#[tokio::test]
async fn srv_010a_ses_006_a_session_waiting_on_its_zone_yields_to_a_newer_login_at_once() {
    a_waiting_session_is_ended_promptly(Ending::NewerLogin).await;
}

#[tokio::test]
async fn srv_010a_gm_010_a_session_waiting_on_its_zone_is_banned_at_once() {
    a_waiting_session_is_ended_promptly(Ending::Ban).await;
}

/// SRV-010A, GM-010: a ban of another account does not end a session's wait for room in its
/// zone's queue. Zone 1's actor is held for 2 s while one player floods emotes, so its session
/// waits; another player's account is banned meanwhile. Once the zone catches up it handles
/// every emote the waiting player sent, the one its session was waiting with included, and that
/// player is still in the world.
#[tokio::test]
async fn srv_010a_gm_010_a_ban_of_another_account_leaves_a_waiting_session_waiting() {
    let names = vec![String::from("patient"), String::from("bystander")];
    let mut arena = crowd_with(
        &names,
        |index| (20.0 + index as f32, 20.0),
        |config| {
            config.limits.rate_other_burst = 4096;
        },
    )
    .await;
    for index in 0..names.len() {
        arena.messages(index).await;
    }
    let other = arena
        .harness
        .storage()
        .get_account_by_name(&names[1])
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .id;
    let server = arena.harness.server();
    let bot = &arena.bots[0];
    let hold = server.test_combat(WORLD, 1, Command::Block(Duration::from_secs(2)));
    let flood = async {
        let mut sent = 0;
        for _ in 0..200 {
            let emote = cs_bot::proto::ClientMessage::Emote(cs_bot::proto::Emote { action: 1 });
            if bot.send(emote).is_err() {
                break;
            }
            sent += 1;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        server.ban_account(other, None, None).await.unwrap();
        sent
    };
    let (held, sent) = tokio::join!(hold, flood);
    assert!(matches!(held, Some(Reply::Applied)), "{held:?}");
    let messages = arena.messages(0).await;
    assert!(
        !messages
            .iter()
            .any(|message| matches!(message, ServerMessage::Disconnect(_))),
        "the waiting player was closed: {messages:?}"
    );
    assert_eq!(emotes_of(&messages, arena.ids[0]), sent);
    arena.stop().await;
}
