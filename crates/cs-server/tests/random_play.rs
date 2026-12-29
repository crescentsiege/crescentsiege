//! TST-053: random play with delay against the in-process server (`cs_server::server::Harness`).
//!
//! A headless client (`cs_bot::random_play`) plays seeded random sequences of attack on and off,
//! skill casts (instant, with a cast time, with and without `cancel_on_move`, needing a weapon),
//! `SkillCancel`, moves in each mode, target changes, sitting and standing and weapon changes,
//! while the test's hooks stun the player and kill its targets at random. It plays through
//! `cs_net`'s link delay (`LinkDelay`) at 0, 100 and 250 ms of round trip with jitter, and checks
//! the rules of `cs_bot::random_play` on what it saw and on the server's end state.
//!
//! **Time.** After the world entry the test pauses Tokio's clock: the link delay, the test's
//! steps and the zone's ticks (stepped by the test every 50 ms) all run on it, so a run takes
//! virtual seconds and little real time. Only the test's own sleeps let the clock jump: a tick or
//! test command is awaited with the clock held (TST-007), so a wait on work off the runtime never
//! moves it. A failing sequence is cut down by delta debugging, each candidate replayed
//! [`REPLAYS`] times, and printed as a [`Step`] literal to keep as a named test below.
//!
//! The normal target runs [`SEEDS`] at each delay. `CS_RANDOM_PLAY_SEEDS=<n>` with
//! `cargo test -p cs-server --features test-hooks --test random_play -- --ignored` runs `n`
//! seeds more at each delay (default 200), from `CS_RANDOM_PLAY_FROM` (default 1000).
//! `CS_RANDOM_PLAY_LOG=1` prints each run's log, end state and the server's debug log.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::time::Duration;

use cs_bot::proto::{
    ClientMessage, Hello, Platform, Pos, Role, ServerMessage, SkillInterruptedReason, entity_state_bits,
};
use cs_bot::random_play::{
    Action, Check, Draw, EndState, Entry, Event, Finding, Gait, Key, Link, Player, Setup, SkillSpec, Step,
    Weapon, check, generate, literal, shrink,
};
use cs_bot::{Bot, LinkDelay};
use cs_net::ConnectionConfig;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply, Harness};
use cs_storage::{CharId, CharacterState, GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter};
use tokio::time::{Instant, sleep_until, timeout};

#[allow(dead_code, reason = "the helpers other targets use")]
#[path = "unit_world/release.rs"]
mod release;
use release::{Content, REALM, Release};

// TST-007: the harness's replies are awaited with the paused clock held.
#[allow(dead_code, reason = "the helpers other targets use")]
#[path = "support/held_clock.rs"]
mod held_clock;

const WORLD: u16 = 1;
const ZONE: u16 = 1;
const PASSWORD: &str = "test account password";
const TICK: Duration = Duration::from_millis(50);
/// A watchdog for a reply that never comes, in real time: before the clock pauses, and while it
/// is held.
const WATCHDOG: Duration = Duration::from_secs(20);
/// Steps in a run of the normal target.
const STEPS: usize = 60;
/// The seeds the normal target runs at each delay.
const SEEDS: std::ops::Range<u64> = 1..17;
/// How often a shrinking candidate is replayed; it fails when any replay does.
const REPLAYS: usize = 3;

const SKILLS: &str = "
[[row]]
id = 201
name = 'test.rp_jab'
aim = 'target'
affects = 'enemies'
range_mode = 'unlimited'
cooldown = 1.0
mp_cost = 3
[[row]]
id = 202
name = 'test.rp_guard'
aim = 'self'
affects = 'self'
cooldown = 2.5
cooldown_group = 7
mp_cost = 2
[[row]]
id = 203
name = 'test.rp_bolt'
aim = 'target'
affects = 'enemies'
range_mode = 'unlimited'
cast_time = 1.0
cooldown = 2.0
mp_cost = 5
[[row]]
id = 204
name = 'test.rp_channel'
aim = 'target'
affects = 'enemies'
range_mode = 'unlimited'
cast_time = 0.6
cancel_on_move = false
cooldown = 1.5
cooldown_group = 7
mp_cost = 4
weapon = [77]
[[row]]
id = 205
name = 'test.rp_blade'
aim = 'target'
affects = 'enemies'
range_mode = 'unlimited'
cooldown = 0.5
mp_cost = 1
weapon = [77]
";

/// The rows above as the player knows them.
fn skills() -> Vec<SkillSpec> {
    let spec = |id, cast_ms, cooldown_ms, group, mp_cost, cancel_on_move, weapons: &[u16], aimed| SkillSpec {
        id,
        cast_time: Duration::from_millis(cast_ms),
        cooldown: Duration::from_millis(cooldown_ms),
        group,
        mp_cost,
        cancel_on_move,
        weapons: weapons.to_vec(),
        aimed,
    };
    vec![
        spec(201, 0, 1_000, 0, 3, true, &[], true),
        spec(202, 0, 2_500, 7, 2, true, &[], false),
        spec(203, 1_000, 2_000, 0, 5, true, &[], true),
        spec(204, 600, 1_500, 7, 4, false, &[77], true),
        spec(205, 0, 500, 0, 1, true, &[77], true),
    ]
}

const RULES: &str = r#"
return {
    derive_stats = function(c)
        return { hp_max = 100, mp_max = 40, attack_interval = 1, attack_reach = 3, values = {} }
    end,
    damage = function(attacker)
        if attacker.kind == "player" then
            return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
        end
        return {hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 1}
    end,
    hit_chance = function() return "normal" end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;

const ITEMS: &str = "
[[row]]
id = 9101
name = 'test.rp_sword'
category = 'weapon'
kind = 77
slots = [0]
[[row]]
id = 9102
name = 'test.rp_mace'
category = 'weapon'
kind = 78
slots = [0]
";

const SPAWNS: &str = "
[[spawn]]
template = 1
position = [5.0, 0.0, 5.5]
respawn = 60.0
[[spawn]]
template = 2
position = [5.5, 0.0, 5.0]
respawn = 1.5
";

/// The zone's start (`release.rs`), where the harness places the character.
const START: [f32; 3] = [4.0, 0.0, 4.0];
const SWORD: u64 = 21;
const MACE: u64 = 22;

fn content() -> Content {
    Content::new()
        .part("interest", "region_size = 16.0\nradius = 1\n")
        .part("npc", "corpse_time = 1.0\n")
        .part("skills", "stun_status = 'stun'\n")
        .rules(RULES)
        .templates(
            "[[row]]\nid = 1\nnation = 2\nbody_radius = 0.5\n[[row]]\nid = 2\nnation = 2\nbody_radius = 0.5\n",
        )
        .combat(
            "[[row]]\nid = 1\nhp_max = 1000000\naggression = 'peaceful'\nflags = ['object']\n\
             [[row]]\nid = 2\nhp_max = 40\naggression = 'peaceful'\nflags = ['object']\n",
        )
        .file("tables/skills.toml", SKILLS)
        .file(
            "tables/statuses.toml",
            "[[row]]\nid = 7\nkey = 'stun'\nstates = ['stunned']\nvisible = true\n",
        )
        .file("tables/items.toml", ITEMS)
        .zone(SPAWNS)
}

fn slot(item: u32, serial: u64, area: u8, index: u16) -> InventorySlot {
    InventorySlot {
        place: ItemPlace { area, index },
        item: ItemInstance {
            item,
            serial,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    }
}

fn hello(role: Role) -> Hello {
    Bot::hello_request("0.1.0", Platform::Linux, REALM, role)
}

/// A started server with the player in the world behind `delay`, the clock still running.
struct Arena {
    harness: Harness,
    _release: Release,
    bot: Bot,
    setup: Setup,
}

impl Arena {
    async fn start(delay: LinkDelay) -> Self {
        let release = content().build();
        let mut config = Harness::config(&release.root, REALM).unwrap();
        config.worlds[0].simulation_seed = Some(5_301);
        // The run's manual ticks fall on the paused clock at the tick period, and a request
        // arrives as far into its tick as that clock says: a first strike falls at its
        // `AttackStart`'s arrival (WLD-080, Q-2553).
        config.clocked_manual_zone_ticks_for_test = true;
        // The harness's limits clock never refills a bucket.
        config.limits.rate_movement_burst = 10_000;
        config.limits.rate_combat_burst = 10_000;
        config.limits.rate_items_burst = 10_000;
        config.limits.rate_other_burst = 10_000;
        let harness = Harness::start(config).await.unwrap();
        let store = harness.storage();
        let hash =
            cs_storage::password::hash(PASSWORD, &harness.server().config().login.password_hash).unwrap();
        let account = store.create_account("Runner", hash).unwrap().await.unwrap();
        store
            .set_gm_level(account.id, GmLevel::Player)
            .unwrap()
            .await
            .unwrap();
        let character: CharId = store
            .create_character(NewCharacter {
                account_id: account.id,
                world: WORLD,
                slot: 0,
                name: "Runner".to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    zone: ZONE,
                    position: START,
                    hp: 100,
                    mp: 40,
                    inventory: vec![slot(9101, SWORD, 0, 0), slot(9102, MACE, 1, 0)].into(),
                    ..CharacterState::default()
                },
            })
            .unwrap()
            .await
            .unwrap()
            .id;
        let mut login = harness.connect().unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        login.login("Runner", PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let server = SocketAddr::from(([127, 0, 0, 1], 7_000));
        let stream = harness
            .raw_connection(Some(WORLD), SocketAddr::from(([127, 0, 0, 1], 40_100)))
            .unwrap();
        let config = ConnectionConfig {
            link_delay: Some(delay),
            ..ConnectionConfig::default()
        };
        let mut bot = Bot::from_connection(cs_net::testing::client_over(stream, config, server).unwrap());
        bot.hello(hello(Role::World)).await.unwrap().unwrap();
        bot.ticket(&ticket.ticket).await.unwrap();
        let entered = bot.select_character(character.0).await.unwrap();
        let entry = bot.zone_ready(entered.zone).await.unwrap();
        assert_eq!(entered.position, START);
        let npc = |template| entry.npcs().find(|npc| npc.template == template).unwrap().id;
        let setup = Setup {
            me: entered.entity,
            start: START,
            target_templates: vec![1, 2],
            targets: vec![npc(1), npc(2)],
            skills: skills(),
            attack_interval: Duration::from_secs(1),
            weapons: [
                Weapon {
                    serial: SWORD,
                    kind: 77,
                    bag: Pos { area: 1, index: 0 },
                },
                Weapon {
                    serial: MACE,
                    kind: 78,
                    bag: Pos { area: 1, index: 0 },
                },
            ],
            hand: Pos { area: 0, index: 0 },
            mp: 40,
            area: [[4.0, 6.0], [4.0, 6.0]],
            speeds: [1.5, 4.5, 1.5],
            stun: Duration::from_secs(1),
            link: Link {
                one_way: delay.one_way,
                jitter: delay.jitter,
            },
            tick: TICK,
        };
        Self {
            harness,
            _release: release,
            bot,
            setup,
        }
    }

    /// A zone test command, its reply awaited with the paused clock held: only the run's own
    /// sleeps move the clock, never a wait on work off the runtime ([`held_clock::held`]).
    async fn command(&self, command: Command) -> Option<Reply> {
        held_clock::held(WATCHDOG, self.harness.server().test_combat(WORLD, ZONE, command)).await
    }

    /// One zone tick, awaited with the paused clock held, as [`Self::command`].
    async fn tick(&self) {
        held_clock::held(WATCHDOG, self.harness.tick_zone(WORLD, ZONE, 1))
            .await
            .unwrap();
    }

    /// The server's state for rule 4.
    async fn end_state(&self, at: Duration) -> EndState {
        let me = self.setup.me;
        let Some(Reply::PlayerVitals { mp, state, .. }) = self.command(Command::PlayerVitals(me)).await
        else {
            panic!("no vitals")
        };
        let Some(Reply::Cooldowns(cooldowns)) = self.command(Command::PlayerCooldowns(me)).await else {
            panic!("no cooldowns")
        };
        let Some(Reply::Player {
            selected, attacking, ..
        }) = self.command(Command::Inspect(me)).await
        else {
            panic!("no targeting")
        };
        EndState {
            at,
            mp,
            state,
            cooldowns: cooldowns
                .entries
                .iter()
                .map(|entry| {
                    (
                        Key::new(entry.key, entry.id),
                        Duration::from_secs_f32(entry.remaining),
                    )
                })
                .collect(),
            selected,
            attacking,
        }
    }
}

/// The link of each delay the runs use: 0, 100 and 250 ms round trip, each with jitter.
fn link(round_trip_ms: u64, seed: u64) -> LinkDelay {
    let jitter = match round_trip_ms {
        0 => 10,
        100 => 20,
        _ => 40,
    };
    LinkDelay::round_trip(
        Duration::from_millis(round_trip_ms),
        Duration::from_millis(jitter),
        seed,
    )
}

/// What one run found.
struct Run {
    findings: Vec<Finding>,
    log_len: usize,
    log: Vec<Entry>,
    end: EndState,
}

/// Play `steps` once at `round_trip_ms`, with the link's jitter drawn from `seed`.
async fn play(steps: &[Step], round_trip_ms: u64, seed: u64) -> Run {
    // `CS_RANDOM_PLAY_LOG=1` also prints the server's debug log (its tasks share this thread).
    let _log = std::env::var_os("CS_RANDOM_PLAY_LOG").map(|_| {
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::DEBUG)
                .with_test_writer()
                .finish(),
        )
    });
    let delay = link(round_trip_ms, seed);
    let mut arena = timeout(WATCHDOG, Arena::start(delay)).await.unwrap();
    let mut player = Player::new(arena.setup.clone());
    tokio::time::pause();
    let begin = Instant::now();
    let mut next_tick = TICK;
    let mut at = Duration::ZERO;
    let times: Vec<Duration> = steps
        .iter()
        .map(|step| {
            at += Duration::from_millis(u64::from(step.wait_ms));
            at
        })
        .collect();
    let last = times.last().copied().unwrap_or_default();
    let settle = (delay.one_way + delay.jitter) * 2 + TICK * 3;
    let mut index = 0;
    loop {
        let before = begin.elapsed();
        let mut wake = next_tick;
        if let Some(&due) = times.get(index) {
            wake = wake.min(due);
        }
        if let Some(due) = player.report_due() {
            wake = wake.min(due);
        }
        tokio::select! {
            biased;
            message = arena.bot.recv() => {
                let message = message.unwrap();
                player.saw(&message, begin.elapsed());
                continue;
            }
            () = sleep_until(begin + wake.max(before)) => {}
        }
        let now = begin.elapsed();
        assert!(
            now <= wake.max(before) + Duration::from_millis(5),
            "the paused clock jumped to {now:?}, past {wake:?}"
        );
        if now >= next_tick {
            arena.tick().await;
            next_tick += TICK;
        }
        while let Some(&due) = times.get(index)
            && due <= now
        {
            let action = steps[index].action;
            index += 1;
            match action {
                Action::Stun => {
                    if let Some(attacker) = player.target(0).or_else(|| player.target(1)) {
                        arena
                            .command(Command::Strike {
                                attacker,
                                target: arena.setup.me,
                            })
                            .await;
                        player.hooked(action, Some(attacker), now);
                    }
                }
                Action::Kill(slot) => {
                    if let Some(target) = player.target(slot) {
                        arena.command(Command::Kill(target)).await;
                        player.hooked(action, Some(target), now);
                    }
                }
                _ => {
                    for message in player.act(action, now) {
                        arena.bot.send(message).unwrap();
                    }
                }
            }
        }
        if let Some(message) = player.report(now) {
            arena.bot.send(message).unwrap();
        }
        if index == steps.len() && now >= last + settle && !player.waiting() {
            break;
        }
        assert!(
            now < last + Duration::from_secs(30),
            "the run did not settle: {:?}",
            player.log().last()
        );
    }
    let end = begin.elapsed();
    let state = arena.end_state(end).await;
    // What the server sent before the read still crosses the link: take it in, with no tick.
    let drained = begin + end + delay.one_way + delay.jitter + Duration::from_millis(2);
    loop {
        tokio::select! {
            biased;
            message = arena.bot.recv() => player.saw(&message.unwrap(), begin.elapsed()),
            () = sleep_until(drained) => break,
        }
    }
    let findings = check(&arena.setup, player.log(), &state);
    // `CS_RANDOM_PLAY_LOG=1` prints each run's log and end state, to read a finding by.
    if std::env::var_os("CS_RANDOM_PLAY_LOG").is_some() {
        for entry in player.log() {
            eprintln!("{:>6} {:?}", entry.at.as_millis(), entry.event);
        }
        eprintln!("end {state:?}");
    }
    let log_len = player.log().len();
    let log = player.log().to_vec();
    tokio::time::resume();
    arena.harness.shutdown().await.unwrap();
    Run {
        findings,
        log_len,
        log,
        end: state,
    }
}

/// Play `seed`'s sequence at `round_trip_ms`; on a finding, cut the sequence down and fail with
/// it.
async fn run_seed(seed: u64, round_trip_ms: u64) {
    let draw = Draw {
        skills: 5,
        targets: 2,
        server_inputs: true,
    };
    let steps = generate(seed, STEPS, draw);
    let run = play(&steps, round_trip_ms, seed).await;
    assert!(
        run.log_len > STEPS / 2,
        "seed {seed}: the run logged {} events",
        run.log_len
    );
    if run.findings.is_empty() {
        return;
    }
    let first = kind(&run.findings[0]);
    let mut candidates = Vec::new();
    let shrunk = cut_down(&steps, round_trip_ms, seed, &first, &mut candidates);
    let shrunk_run = play(&shrunk, round_trip_ms, seed).await;
    panic!(
        "seed {seed} at {round_trip_ms} ms: {} finding(s):\n{}\nshrunk ({} candidates) to:\n{}\nwhich finds:\n{}",
        run.findings.len(),
        lines(&run.findings),
        candidates.len(),
        literal(&shrunk),
        lines(&shrunk_run.findings),
    );
}

fn lines(findings: &[Finding]) -> String {
    findings.iter().map(|finding| format!("  {finding}\n")).collect()
}

/// A finding's kind: its check and its text without the numbers (ids and times), so shrinking
/// keeps the failure it started from rather than any other one.
fn kind(finding: &Finding) -> (Check, String) {
    (
        finding.check,
        finding.what.chars().filter(|c| !c.is_ascii_digit()).collect(),
    )
}

/// [`shrink`] the steps, each candidate played [`REPLAYS`] times (each on its own server and
/// runtime thread, with other jitter draws); it fails when a replay finds `wanted`'s kind.
fn cut_down(
    steps: &[Step],
    round_trip_ms: u64,
    seed: u64,
    wanted: &(Check, String),
    tried: &mut Vec<(Vec<Step>, bool)>,
) -> Vec<Step> {
    let fails = |candidate: &[Step]| {
        let candidate = candidate.to_vec();
        let failed = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    runtime.block_on(async {
                        for replay in 0..REPLAYS as u64 {
                            let run = play(&candidate, round_trip_ms, seed.wrapping_add(replay)).await;
                            if run.findings.iter().any(|finding| kind(finding) == *wanted) {
                                return true;
                            }
                        }
                        false
                    })
                })
                .join()
                .unwrap()
        });
        tried.push((candidate, failed));
        failed
    };
    shrink(steps, fails)
}

/// Replay a kept sequence [`REPLAYS`] times at each delay; any finding fails.
async fn replay(steps: &[Step]) {
    replay_and(steps, |_| {}).await;
}

/// [`replay`], with `settled` asserting more of each run.
async fn replay_and(steps: &[Step], settled: impl Fn(&Run)) {
    for round_trip_ms in [0, 100, 250] {
        for replay in 0..REPLAYS as u64 {
            let run = play(steps, round_trip_ms, replay).await;
            assert!(
                run.findings.is_empty(),
                "at {round_trip_ms} ms, replay {replay}:\n{}",
                lines(&run.findings)
            );
            settled(&run);
        }
    }
}

/// When the client sent the `SkillCast` of `skill`, and the first move report after it.
fn cast_and_next_report(run: &Run, skill: u32) -> (Duration, Option<Duration>) {
    let cast = run
        .log
        .iter()
        .position(|entry| matches!(&entry.event, Event::Sent(ClientMessage::SkillCast(cast)) if cast.skill == skill))
        .expect("the cast was sent");
    let next = run.log[cast..]
        .iter()
        .find(|entry| matches!(entry.event, Event::Sent(ClientMessage::MoveInput(_))))
        .map(|entry| entry.at);
    (run.log[cast].at, next)
}

/// The arrival of the interruption of `skill`'s cast because the player moved, if any.
fn moved_interruption(run: &Run) -> Option<Duration> {
    run.log
        .iter()
        .find(|entry| {
            matches!(&entry.event, Event::Got(ServerMessage::SkillInterrupted(interrupted))
                if interrupted.reason == SkillInterruptedReason::Moved)
        })
        .map(|entry| entry.at)
}

#[tokio::test]
async fn tst_053_random_play_without_delay() {
    for seed in SEEDS {
        run_seed(seed, 0).await;
    }
}

#[tokio::test]
async fn tst_053_random_play_at_100_ms() {
    for seed in SEEDS {
        run_seed(seed, 100).await;
    }
}

#[tokio::test]
async fn tst_053_random_play_at_250_ms() {
    for seed in SEEDS {
        run_seed(seed, 250).await;
    }
}

/// The long mode: `CS_RANDOM_PLAY_SEEDS` more seeds (default 200, from `CS_RANDOM_PLAY_FROM`,
/// default 1000) at each delay.
#[tokio::test]
#[ignore = "the long random-play mode; run it with -- --ignored"]
async fn tst_053_random_play_many_seeds() {
    let count: u64 = std::env::var("CS_RANDOM_PLAY_SEEDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(200);
    let from: u64 = std::env::var("CS_RANDOM_PLAY_FROM")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1_000);
    for seed in from..from + count {
        for round_trip_ms in [0, 100, 250] {
            run_seed(seed, round_trip_ms).await;
        }
    }
}

/// A sequence of every input once, as a smoke test of the fixture: each input is answered as
/// the rules expect at every delay.
#[tokio::test]
async fn tst_053_every_input_once() {
    replay(&[
        Step::new(0, Action::Target(Some(0))),
        Step::new(0, Action::AttackOn),
        Step::new(300, Action::Cast(0)),
        Step::new(200, Action::Cast(2)),
        Step::new(300, Action::Move(Gait::Walk, 2)),
        Step::new(300, Action::Stop),
        Step::new(1_200, Action::Cast(3)),
        Step::new(200, Action::Move(Gait::Run, 5)),
        Step::new(400, Action::Move(Gait::Back, 1)),
        Step::new(200, Action::Stop),
        Step::new(900, Action::Cast(1)),
        Step::new(300, Action::Weapon),
        Step::new(300, Action::Cast(4)),
        Step::new(300, Action::Weapon),
        Step::new(300, Action::Cast(4)),
        Step::new(600, Action::Cast(2)),
        Step::new(300, Action::Cancel),
        Step::new(500, Action::AttackOff),
        Step::new(200, Action::Sit),
        Step::new(600, Action::Stand),
        Step::new(300, Action::Target(Some(1))),
        Step::new(0, Action::AttackOn),
        Step::new(1_500, Action::Cast(2)),
        Step::new(300, Action::Stun),
        Step::new(1_500, Action::Cast(2)),
        Step::new(400, Action::Kill(1)),
        Step::new(1_000, Action::Target(None)),
    ])
    .await;
}

/// Seed 1 at 0 and 100 ms, shrunk: a sit (and the stop before it) right after a back step.
/// The `Posture` first applies the stop report sent before it, so the player sits (ARCH-082,
/// Q-2329); before, the stop waited for the tick and the sit was refused as moving.
#[tokio::test]
async fn tst_053_sit_after_a_back_step() {
    let steps = [
        Step::new(18_547, Action::Move(Gait::Back, 6)),
        Step::new(216, Action::Sit),
    ];
    replay_and(&steps, |run| {
        assert_ne!(
            run.end.state & entity_state_bits::SITTING,
            0,
            "the player sits: {:?}",
            run.end
        );
    })
    .await;
}

/// Seed 1026 at 100 ms, shrunk: a stun struck before a sit arrives: the sit still sits.
#[tokio::test]
async fn tst_053_sit_arriving_after_a_stun() {
    replay(&[Step::new(1_558, Action::Sit), Step::new(39, Action::Stun)]).await;
}

/// Seed 1010 at 0 ms, shrunk: a cast (with `cancel_on_move`) while running. The report sent
/// just before the cast is applied before it and does not interrupt it; the next report, sent
/// after it, does (SKS-035, ARCH-082, Q-2329).
#[tokio::test]
async fn tst_053_cast_while_running() {
    let steps = [
        Step::new(2_360, Action::Target(Some(1))),
        Step::new(5_717, Action::Move(Gait::Run, 1)),
        Step::new(4_833, Action::Cast(2)),
    ];
    replay_and(&steps, |run| {
        let (cast, next) = cast_and_next_report(run, 203);
        let next = next.expect("the run goes on after the cast");
        let interrupted = moved_interruption(run).expect("the report after the cast interrupts it");
        assert!(
            interrupted > next,
            "cast sent at {cast:?}, interrupted at {interrupted:?}, the next report sent at {next:?}"
        );
    })
    .await;
}

/// Seed 1026 at 100 ms, shrunk: auto-attack, then a skill, on the low-hp target.
#[tokio::test]
async fn tst_053_attack_and_cast_on_a_target() {
    replay(&[
        Step::new(965, Action::Target(Some(1))),
        Step::new(11_915, Action::AttackOn),
        Step::new(3_757, Action::Cast(1)),
    ])
    .await;
}

/// Seed 1034 at 0 ms, shrunk: the same target selected again after auto-attack killed it.
#[tokio::test]
async fn tst_053_select_again_after_a_kill() {
    replay(&[
        Step::new(4_862, Action::Target(Some(1))),
        Step::new(6_844, Action::AttackOn),
        Step::new(9_738, Action::Target(Some(1))),
    ])
    .await;
}

/// Seed 1062 at 0 ms, shrunk: a cancel sent at once after a cast with a cast time.
#[tokio::test]
async fn tst_053_cancel_right_after_a_cast() {
    replay(&[
        Step::new(3_452, Action::Target(Some(1))),
        Step::new(9_786, Action::Cast(2)),
        Step::new(0, Action::Cancel),
    ])
    .await;
}

/// Seed 1086 at 0 ms, shrunk: an `AttackStart` sent while stunned.
#[tokio::test]
async fn tst_053_attack_while_stunned() {
    replay(&[
        Step::new(12_738, Action::Target(Some(1))),
        Step::new(2_105, Action::Stun),
        Step::new(311, Action::AttackOn),
    ])
    .await;
}

/// Seed 1102 at 0 ms, shrunk: auto-attack again after a deselect, and a weapon change.
#[tokio::test]
async fn tst_053_attack_again_then_change_weapon() {
    replay(&[
        Step::new(13_329, Action::Target(Some(1))),
        Step::new(4_379, Action::AttackOn),
        Step::new(1_544, Action::Target(None)),
        Step::new(317, Action::Target(Some(1))),
        Step::new(287, Action::AttackOn),
        Step::new(845, Action::Weapon),
    ])
    .await;
}

/// Seed 1226 at 0 ms, shrunk: a dead target selected, then auto-attack and a stun.
#[tokio::test]
async fn tst_053_select_a_dead_target_then_attack_and_stun() {
    replay(&[
        Step::new(14_581, Action::Kill(1)),
        Step::new(707, Action::Target(Some(1))),
        Step::new(7_296, Action::AttackOn),
        Step::new(0, Action::Stun),
    ])
    .await;
}

/// Seed 1270 at 0 ms, shrunk: a stop and then a cast at once after a back step. The stop is
/// applied before the cast, so the cast starts where the player stopped, is not interrupted and
/// fires (SKS-035, ARCH-082, Q-2329); before, the stop was applied after the start, away from it.
#[tokio::test]
async fn tst_053_stop_and_cast_together() {
    let steps = [
        Step::new(649, Action::Target(Some(1))),
        Step::new(17_292, Action::Move(Gait::Back, 6)),
        Step::new(200, Action::Stop),
        Step::new(0, Action::Cast(2)),
    ];
    replay_and(&steps, |run| {
        assert_eq!(moved_interruption(run), None, "no report after the cast");
        assert!(
            run.log.iter().any(|entry| matches!(&entry.event, Event::Got(ServerMessage::SkillFire(fire)) if fire.skill == 203)),
            "the cast fires"
        );
    })
    .await;
}
