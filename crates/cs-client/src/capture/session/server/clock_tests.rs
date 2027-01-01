//! Q-2023 (REF-030): the capture replay's embedded server keeps the replay's virtual clock, not real time.

use std::{
    io,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use cs_proto::{AttackStart, ClientMessage, ServerMessage};

use super::{
    Embedded,
    clock::{Outside, ServerRuntime},
    setup_tests::{login_own, release, replay_release},
    zone_spawn,
};

/// The replay's step in these tests (20 frames a second).
const STEP: Duration = Duration::from_millis(50);

/// How many reads a storage load ([`replay_of`]) keeps waiting in the server's storage queue: far below the queue's
/// capacity (1024), so the server's own requests wait behind them but are never refused.
const LOAD_DEPTH: usize = 128;

/// Zone 1 with a spawn walking a loop near the start point (template 1) and one wandering at random (template 2); the
/// corpse goes half a second after a death and the walker respawns a second after it.
const WALKERS: [(&str, &str); 4] = [
    (
        "zones/synthetic.cszsrv",
        "format = 1\nstart = { position = [7.0, 0.25, 7.0], heading = 0.0 }\n\
         [[spawn]]\ntemplate = 1\nposition = [9.0, 0.0, 9.0]\nmove = 'path_loop'\n\
         path = [[9.0, 9.0], [15.0, 9.0], [15.0, 15.0], [9.0, 15.0]]\nrespawn = 1.0\n\
         [[spawn]]\ntemplate = 2\narea = { circle = [11.0, 11.0, 4.0] }\nmove = 'wander'\n",
    ),
    (
        "tables/npc_templates.toml",
        "[[row]]\nid = 1\nkind = 'npc'\nname = 'npc.walker'\n[[row]]\nid = 2\nkind = 'npc'\nname = 'npc.wanderer'\n",
    ),
    (
        "tables/npc_combat.toml",
        "[[row]]\nid = 1\nhp_max = 100\naggression = 'passive'\nidle_time = 0.3\n\
         [[row]]\nid = 2\nhp_max = 100\naggression = 'passive'\nidle_time = 0.3\n",
    ),
    ("profile/npc.toml", "corpse_time = 0.5\n"),
];

const START: &str = "[session.start.character]
race = 1
class = 1
level = 2
zone = 1
position = [7, 0, 7]
heading = 0
";

/// Zone 1 with a monster (template 3) standing near the start point that sets on the character within 6 m and strikes
/// every 0.4 s, weakly enough that the character lives through the fight, back a second after its corpse goes, and the
/// wanderer of [`WALKERS`] (template 2).
const FIGHT: [(&str, &str); 4] = [
    (
        "zones/synthetic.cszsrv",
        "format = 1\nstart = { position = [7.0, 0.25, 7.0], heading = 0.0 }\n\
         [[spawn]]\ntemplate = 3\nposition = [8.5, 0.0, 8.5]\nmove = 'stand'\nrespawn = 1.0\n\
         [[spawn]]\ntemplate = 2\narea = { circle = [11.0, 11.0, 4.0] }\nmove = 'wander'\n",
    ),
    (
        "tables/npc_templates.toml",
        "[[row]]\nid = 2\nkind = 'npc'\nname = 'npc.wanderer'\n[[row]]\nid = 3\nkind = 'monster'\nname = 'npc.biter'\n",
    ),
    (
        "tables/npc_combat.toml",
        "[[row]]\nid = 2\nhp_max = 100\naggression = 'passive'\nidle_time = 0.3\n\
         [[row]]\nid = 3\nhp_max = 60\nexperience = 20\naggression = 'aggressive'\nsearch_range = 6.0\n\
         attack_interval = 0.4\nattack = 1\n",
    ),
    ("profile/npc.toml", "corpse_time = 0.5\n"),
];

/// A replay of the walkers' zone whose character a client bot plays: before each step (`before` runs first, as the
/// harness's own work between steps does), the server is run to the step's time as the replay's client runs it, and
/// the step takes what the server sent by then. Returns, per step, what the character received.
fn replay(root: &Path, steps: u32, before: impl FnMut(u32, &Embedded)) -> Vec<Vec<String>> {
    replay_of(root, &WALKERS, steps, None, |_, _| {}, before)
}

/// As [`replay`], of the zone and tables `files`, with `entered` run once the bot's character is in the world, before
/// the first step. With `storage_load`, a thread keeps up to [`LOAD_DEPTH`] reads waiting in the server's storage
/// queue for that long in real time while the character logs in and enters, so every storage answer of the entry comes
/// late in real time; the queue never fills, so the server's own requests are never refused.
fn replay_of(
    root: &Path,
    files: &[(&str, &str)],
    steps: u32,
    storage_load: Option<Duration>,
    entered: impl FnOnce(&Embedded, &cs_bot::Bot),
    mut before: impl FnMut(u32, &Embedded),
) -> Vec<Vec<String>> {
    let release = release(&root.join("content"), None, "per_level", files, &[]);
    let local = replay_release(root, START, &release).unwrap();
    let load = storage_load.map(|length| {
        let storage = local.server.storage().clone();
        std::thread::spawn(move || {
            let end = Instant::now() + length;
            while Instant::now() < end {
                // The reads are answered to no one.
                if storage.queue_len() >= LOAD_DEPTH || storage.kv_get("capture.test.load").is_err() {
                    std::thread::yield_now();
                }
            }
        })
    });
    let (mut bot, _, _) = local.runtime.block_on(login_own(&local));
    if let Some(load) = load {
        load.join().unwrap();
    }
    entered(&local, &bot);
    let pump = local.pump();
    let mut log = Vec::new();
    for step in 1..=steps {
        before(step, &local);
        log.push(match &pump {
            Some(pump) => {
                pump.settle().unwrap();
                pump.advance_to(STEP * step).unwrap();
                let mark = pump.mark().expect("the replay's character is in the world");
                local.runtime.block_on_held(receive_to(&mut bot, &mark))
            }
            // A server on real time: the step's time passes in real time.
            None => {
                std::thread::sleep(STEP);
                local.runtime.block_on(received(&mut bot))
            }
        });
    }
    drop(pump);
    drop(bot);
    local.shutdown().unwrap();
    log
}

/// What the bot receives before the clock's marker `mark`.
async fn receive_to(bot: &mut cs_bot::Bot, mark: &str) -> Vec<String> {
    let mut messages = Vec::new();
    loop {
        match bot.recv().await.unwrap() {
            ServerMessage::NoticeLines(notice) if notice.lines == [mark] => return messages,
            message => messages.extend(described(&message)),
        }
    }
}

/// What the bot has received so far.
async fn received(bot: &mut cs_bot::Bot) -> Vec<String> {
    let mut messages = Vec::new();
    while let Ok(message) = tokio::time::timeout(Duration::from_millis(5), bot.recv()).await {
        messages.extend(described(&message.unwrap()));
    }
    messages
}

/// A received message as the comparison sees it; the wall-clock time the server sends is real time by design.
fn described(message: &ServerMessage) -> Option<String> {
    (!matches!(message, ServerMessage::ServerClock(_))).then(|| format!("{message:?}"))
}

/// The steps at which a message whose description starts with `name` arrived.
fn steps_with(log: &[Vec<String>], name: &str) -> Vec<usize> {
    log.iter()
        .enumerate()
        .filter(|(_, messages)| messages.iter().any(|message| message.starts_with(name)))
        .map(|(step, _)| step + 1)
        .collect()
}

/// Q-2023: two replays of the same capture send the client the same NPC moves by every step, however differently
/// the harness is paced: the walker's loop and the wanderer's random walk run on the replay's clock.
#[test]
fn ref_q2023_npc_moves_by_each_step_repeat_run_to_run() {
    let temp = tempfile::tempdir().unwrap();
    let steps = 120;
    let brisk = replay(&temp.path().join("brisk"), steps, |_, _| {});
    // The second run's harness is slow and uneven, as a replay drawing frames is.
    let slow = replay(&temp.path().join("slow"), steps, |step, _| {
        std::thread::sleep(Duration::from_millis(u64::from(step * 7 % 23)));
    });
    let moves = steps_with(&brisk, "EntityMove");
    assert!(
        moves.len() >= 4,
        "the walkers moved at only {moves:?} of {steps} steps: {brisk:#?}"
    );
    for (step, (brisk, slow)) in brisk.iter().zip(&slow).enumerate() {
        assert_eq!(
            brisk,
            slow,
            "step {}: what the server sent by it differs",
            step + 1
        );
    }
}

/// #255 (Q-2023, Q-1802, WLD-024): two replays of the same fight send the client the same messages by every step,
/// however differently the harness is paced. The character sets its auto-attack on a monster that sets on it in turn:
/// hit chances and damage rolls on both sides, the monster's chase, its death, corpse and respawn all come from the
/// zone's seeded random source and the replay's clock, compared step by step as a replay's client takes them.
#[test]
fn ref_q2023_a_fight_by_each_step_repeats_run_to_run() {
    let temp = tempfile::tempdir().unwrap();
    let steps = 160;
    let fight = |name: &str, pace: fn(u32) -> Duration| {
        replay_of(
            &temp.path().join(name),
            &FIGHT,
            steps,
            None,
            |local, bot| {
                let (world, zone) = (local.world, local.replay.unwrap().1);
                let (biter, _) = local
                    .runtime
                    .block_on_held(zone_spawn(&local.server, world, zone, 3))
                    .unwrap();
                bot.send(ClientMessage::AttackStart(AttackStart { target: biter }))
                    .unwrap();
            },
            |step, _| std::thread::sleep(pace(step)),
        )
    };
    let brisk = fight("brisk", |_| Duration::ZERO);
    // The second run's harness is slow and uneven, as a replay drawing frames is.
    let slow = fight("slow", |step| Duration::from_millis(u64::from(step * 7 % 23)));
    let strikes = steps_with(&brisk, "AttackResult");
    assert!(
        strikes.len() >= 5,
        "the fight struck at only {strikes:?} of {steps} steps: {brisk:#?}"
    );
    for (step, (brisk, slow)) in brisk.iter().zip(&slow).enumerate() {
        assert_eq!(
            brisk,
            slow,
            "step {}: what the server sent by it differs",
            step + 1
        );
    }
}

/// The zone trace's lines (`cs_server::zone::replay_trace` at debug) as a test collects them, without time stamps.
#[derive(Clone, Default)]
struct TraceLines(Arc<Mutex<Vec<u8>>>);

impl io::Write for TraceLines {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl TraceLines {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
            .into_owned()
    }
}

/// Runs `run` with the zone trace of every server it starts collected, and returns the trace with `run`'s result.
///
/// A second registered dispatcher is kept alive meanwhile: with a single one registered, `tracing` works out the
/// interest of a callsite first reached from then on from the default of the thread that reaches it, so a zone task of
/// another test on its own thread could turn the trace's callsites off for this one too.
fn traced<T>(run: impl FnOnce() -> T) -> (String, T) {
    let other = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let lines = TraceLines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "cs_server::zone::replay_trace=debug",
        ))
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .with_writer(move || writer.clone())
        .finish();
    let result = tracing::subscriber::with_default(subscriber, run);
    drop(other);
    (lines.text(), result)
}

/// The lines of `trace` on the zone clock up to `end` (`at` at most `end` seconds): a replay's, before the harness
/// shuts the server down on a freely running clock.
fn trace_until(trace: &str, end: Duration) -> Vec<&str> {
    trace
        .lines()
        .filter(|line| {
            line.split_whitespace()
                .find_map(|field| field.strip_prefix("at="))
                .and_then(|at| at.parse::<f64>().ok())
                .is_some_and(|at| at <= end.as_secs_f64())
        })
        .collect()
}

/// #255 (Q-2023, REF-030): the commands a client step sends reach the zone at the same time on the replay's clock
/// whatever the real time the server's work around them takes. The character's entry (its character load, the
/// entry's reads, `ZoneReady`) and the step that follows (an `AttackStart` and a repeat of it) go through the server's
/// storage between one command and the next; in the second run a thread keeps reads waiting in the storage queue
/// while the character enters, so each storage answer comes late in real time, and the harness is slow and uneven.
/// The zone's trace up to the last step (each command's arrival `at` and `offset_us` on the zone clock, each tick's
/// draws and digests) and what the client received by each step are the same in both runs.
#[test]
fn ref_q2023_a_steps_commands_reach_the_zone_at_the_same_time_however_slow_the_storage() {
    let temp = tempfile::tempdir().unwrap();
    let steps = 40;
    let run = |name: &str, storage_load: Option<Duration>, pace: fn(u32) -> Duration| {
        traced(|| {
            replay_of(
                &temp.path().join(name),
                &FIGHT,
                steps,
                storage_load,
                |local, bot| {
                    let (world, zone) = (local.world, local.replay.unwrap().1);
                    let (biter, _) = local
                        .runtime
                        .block_on_held(zone_spawn(&local.server, world, zone, 3))
                        .unwrap();
                    for _ in 0..2 {
                        bot.send(ClientMessage::AttackStart(AttackStart { target: biter }))
                            .unwrap();
                    }
                },
                |step, _| std::thread::sleep(pace(step)),
            )
        })
    };
    let (brisk_trace, brisk) = run("brisk", None, |_| Duration::ZERO);
    let (slow_trace, slow) = run("slow", Some(Duration::from_millis(400)), |step| {
        Duration::from_millis(u64::from(step * 7 % 23))
    });
    // The server's shutdown runs on a freely running clock; the replay ends with its last step.
    let end = STEP * steps;
    let (brisk_trace, slow_trace) = (trace_until(&brisk_trace, end), trace_until(&slow_trace, end));
    let commands = |trace: &[&str]| -> Vec<String> {
        trace
            .iter()
            .filter(|line| line.contains("zone command"))
            .map(|line| (*line).to_owned())
            .collect()
    };
    let arrivals = commands(&brisk_trace);
    assert!(
        arrivals.len() >= 3,
        "the entry and the step's commands reached the zone only {} times: {brisk_trace:#?}",
        arrivals.len()
    );
    assert_eq!(
        arrivals,
        commands(&slow_trace),
        "the commands' arrivals on the zone clock"
    );
    let first_difference = brisk_trace
        .iter()
        .zip(&slow_trace)
        .position(|(brisk, slow)| brisk != slow);
    assert_eq!(
        first_difference, None,
        "the zone traces differ from line {first_difference:?}"
    );
    assert_eq!(brisk_trace.len(), slow_trace.len());
    for (step, (brisk, slow)) in brisk.iter().zip(&slow).enumerate() {
        assert_eq!(
            brisk,
            slow,
            "step {}: what the server sent by it differs",
            step + 1
        );
    }
}

/// #255 (Q-2023): work on the server's blocking pool takes no time on the clock however many runs follow one another:
/// a server task that wakes on a timer and then waits for three blocking runs, each started once the one before has
/// answered, finishes at the timer's time, whether each run takes no real time or a tenth of a second.
#[test]
fn ref_q2023_chained_blocking_work_ends_at_the_time_it_began() {
    const DUE: Duration = Duration::from_millis(3);
    let finish = |work: Duration| {
        let runtime = ServerRuntime::virtual_clock().unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        runtime.block_on_held(async move {
            let origin = tokio::time::Instant::now();
            drop(tokio::spawn(async move {
                tokio::time::sleep_until(origin + DUE).await;
                for _ in 0..3 {
                    tokio::task::spawn_blocking(move || std::thread::sleep(work))
                        .await
                        .unwrap();
                }
                done.send(origin.elapsed()).unwrap();
            }));
        });
        runtime.advance_to(Duration::from_millis(20)).unwrap();
        finished
            .try_recv()
            .expect("the chain had finished by the step's time")
    };
    assert_eq!(
        finish(Duration::ZERO),
        DUE,
        "blocking runs that take no real time"
    );
    assert_eq!(
        finish(Duration::from_millis(100)),
        DUE,
        "blocking runs of a tenth of a second each"
    );
}

/// Sends one byte over `socket` on the server's runtime.
async fn send_byte(socket: &tokio::net::TcpStream) {
    loop {
        socket.writable().await.unwrap();
        match socket.try_write(&[1]) {
            Ok(1) => return,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("the loopback write failed: {error}"),
        }
    }
}

/// Takes one byte from `socket` on the server's runtime; false once the other end has closed.
async fn take_byte(socket: &tokio::net::TcpStream) -> bool {
    loop {
        if socket.readable().await.is_err() {
            return false;
        }
        match socket.try_read(&mut [0]) {
            Ok(read) => return read == 1,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return false,
        }
    }
}

/// Q-2643 (#255): messages going back and forth over a loopback socket between two tasks on the server's runtime, as
/// between the server and a placed player's connection, are all taken before the clock moves, however many times they
/// cross: each crossing needs a poll of the runtime's sockets, so a fixed number of quiet rounds would leave the rest
/// of the exchange to later times on the clock, while the settle runs on as long as the counted traffic moves.
#[test]
fn ref_q2643_loopback_traffic_on_the_servers_runtime_settles_before_the_clock_moves() {
    const DUE: Duration = Duration::from_millis(3);
    const EXCHANGES: usize = 12;
    let runtime = ServerRuntime::virtual_clock().unwrap();
    let traffic = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&traffic);
    runtime.set_barrier(
        Box::new(|| Ok(())),
        Box::new(move || Outside {
            placed: counted.load(Ordering::SeqCst),
            ..Outside::default()
        }),
    );
    let (done, finished) = std::sync::mpsc::channel();
    runtime.block_on_held(async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let origin = tokio::time::Instant::now();
        let echoed = Arc::clone(&traffic);
        // The server's side: answers every byte with one.
        drop(tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            while take_byte(&socket).await {
                echoed.fetch_add(1, Ordering::SeqCst);
                send_byte(&socket).await;
            }
        }));
        // The placed player's side: from the timer on, sends a byte and waits for the answer, again and again.
        drop(tokio::spawn(async move {
            let socket = tokio::net::TcpStream::connect(address).await.unwrap();
            tokio::time::sleep_until(origin + DUE).await;
            for _ in 0..EXCHANGES {
                send_byte(&socket).await;
                assert!(take_byte(&socket).await, "the loopback answer never came");
                traffic.fetch_add(1, Ordering::SeqCst);
            }
            done.send(origin.elapsed()).unwrap();
        }));
    });
    runtime.advance_to(Duration::from_millis(40)).unwrap();
    let finished = finished
        .try_recv()
        .expect("the exchange had finished by the step's time");
    assert_eq!(finished, DUE, "the exchange's end on the clock");
}

/// Q-2023: a timer of the server's (a corpse's removal, then its respawn) ends at the same step of the replay's clock
/// whether the harness runs faster or far slower than real time.
#[test]
fn ref_q2023_server_timers_end_at_the_same_replay_step_however_slow_the_harness() {
    const KILL: u32 = 4;
    let temp = tempfile::tempdir().unwrap();
    let run = |name: &str, pause: Duration| {
        let log = replay(&temp.path().join(name), 50, |step, local| {
            if step == KILL {
                let (world, zone) = (local.world, local.replay.unwrap().1);
                let (walker, _) = local
                    .runtime
                    .block_on_held(zone_spawn(&local.server, world, zone, 1))
                    .unwrap();
                local
                    .runtime
                    .block_on_held(local.server.kill_npc_for_test(world, zone, walker, None))
                    .unwrap();
            }
            std::thread::sleep(pause);
        });
        let despawned = steps_with(&log, "EntityDespawn");
        let spawned: Vec<_> = steps_with(&log, "EntitySpawn")
            .into_iter()
            .filter(|&step| step > KILL as usize)
            .collect();
        (despawned, spawned)
    };
    // Each step of the slow run takes three times its 50 ms of replay time; the brisk run's far less.
    let brisk = run("brisk", Duration::ZERO);
    let slow = run("slow", STEP * 3);
    assert_eq!(
        brisk, slow,
        "(despawn steps, respawn steps) of the brisk and slow runs"
    );
    let (despawned, spawned) = brisk;
    // The kill comes after step 3's time (0.15 s): the corpse goes 0.5 s (10 steps) later and the walker is back 1 s
    // (20 steps) after the death, each on the zone's next tick.
    let first = |steps: &[usize]| steps.first().copied().unwrap_or_default();
    assert!(
        (13..=15).contains(&first(&despawned)),
        "the corpse went at step {despawned:?}"
    );
    assert!(
        (23..=25).contains(&first(&spawned)),
        "the walker respawned at step {spawned:?}"
    );
}

/// Q-2023: the server's work on its runtime's blocking pool (a rule run, as `derive_stats` is when a character enters
/// the world) is done once the clock settles, however long it takes in real time, and takes no time on the clock: a
/// server task that waits for two such runs, one after the other, has finished when the harness's settle returns.
#[test]
fn ref_q2023_settling_waits_for_the_servers_blocking_work() {
    let runtime = ServerRuntime::virtual_clock().unwrap();
    let before = runtime.now();
    let (done, finished) = std::sync::mpsc::channel();
    runtime.block_on_held(async move {
        drop(tokio::spawn(async move {
            for _ in 0..2 {
                tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(100)))
                    .await
                    .unwrap();
            }
            done.send(()).unwrap();
        }));
    });
    runtime.settle().unwrap();
    assert!(
        finished.try_recv().is_ok(),
        "the settled server had not finished its blocking work"
    );
    assert_eq!(runtime.now(), before, "settling moved the server's clock");
}
