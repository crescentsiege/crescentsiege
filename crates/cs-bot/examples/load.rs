//! Load check (SRV-010, TST-004): scripted bots log in to one zone of a running `cs-server`, walk
//! to random points of a bounded area and strike the nearest monster, reviving when they die. With
//! `--server-pid` and `--server-log` it also samples the server's memory and CPU and summarises the
//! per-tick event (`cs_server::zone::tick` at `debug`) over the measured span. With `--cycle` the
//! bots soak the server instead: they keep logging out or dropping their connection and logging in
//! again, and can chat, trade and walk through gates to other zones. See docs/hosting.md, "Load
//! check" and "Soak".
//!
//! `cargo run --release -p cs-bot --example load -- --help`

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::pending;
use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cs_bot::load::{
    self, Area, Command, LoadArgs, PasswordSource, ProcessSample, Rng, SessionEnd, Summary, Usage,
};
use cs_bot::proto::{
    ChatChannel, ChatSend, ClientMessage, CreateAccountReason, CreateCharacter, CreateCharacterReason,
    CreationStat, DisconnectReason, EnterWorld, EntityId, EntityKind, EntitySpawn, LoginFailReason, Logout,
    MoveInput, MoveMode, Platform, Role, ServerMessage, SkillCast, TradePhase, entity_state_bits,
};
use cs_bot::{Bot, BotError, BotTls, ZoneEntry};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, sleep_until, timeout, timeout_at};

/// The client's report interval while moving (INP-095).
const REPORT: Duration = Duration::from_millis(100);
/// The limit on each step of logging in and entering the world.
const STEP: Duration = Duration::from_secs(30);
const RESPAWN_RETRY: Duration = Duration::from_secs(3);
/// A bot gives up a target it has not killed in this time.
const HUNT_LIMIT: Duration = Duration::from_secs(30);
/// A bot that has not reached a gate in this time walks on.
const TRAVEL_LIMIT: Duration = Duration::from_secs(60);
/// The farthest player a bot asks to trade.
const TRADE_REACH: f32 = 6.0;

fn main() -> ExitCode {
    match load::parse_args(std::env::args().skip(1)) {
        Err(error) => {
            eprintln!("load: {error}\n\n{}", load::USAGE);
            ExitCode::from(2)
        }
        Ok(Command::Help) => {
            println!("{}", load::USAGE);
            ExitCode::SUCCESS
        }
        Ok(Command::Ticks(path)) => match fs::read_to_string(&path) {
            Ok(log) => {
                print_ticks("ticks", &log);
                print_warnings(&log);
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("load: {}: {error}", path.display());
                ExitCode::FAILURE
            }
        },
        Ok(Command::Run(args)) => {
            let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("load: could not start the runtime: {error}");
                    return ExitCode::FAILURE;
                }
            };
            match runtime.block_on(run(*args)) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::FAILURE,
                Err(error) => {
                    eprintln!("load: {error}");
                    ExitCode::from(2)
                }
            }
        }
    }
}

/// Counts shared by every bot.
#[derive(Default)]
struct Counters {
    in_world: AtomicUsize,
    failed: AtomicUsize,
    disconnected: AtomicUsize,
    /// Soak: logins that failed after a bot's first session.
    relogin_failures: AtomicUsize,
    moves: AtomicU64,
    corrections: AtomicU64,
    attacks: AtomicU64,
    strikes: AtomicU64,
    kills: AtomicU64,
    deaths: AtomicU64,
    respawns: AtomicU64,
    casts: AtomicU64,
    cast_failures: AtomicU64,
    /// Soak: sessions entered, and how they ended.
    sessions: AtomicU64,
    logouts: AtomicU64,
    drops: AtomicU64,
    travels: AtomicU64,
    chats: AtomicU64,
    trade_asks: AtomicU64,
    errors: Mutex<BTreeMap<String, u64>>,
    /// The round trip of each accepted `Login`, in microseconds: mostly the server's password
    /// hash check (Argon2id), plus its hashing queue.
    logins: Mutex<Vec<u64>>,
    /// How trades ended, by `TradeState` reason.
    trades: Mutex<BTreeMap<String, u64>>,
}

impl Counters {
    fn error(&self, kind: impl Into<String>) {
        Self::count(&self.errors, kind);
    }

    fn count(map: &Mutex<BTreeMap<String, u64>>, kind: impl Into<String>) {
        *map.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(kind.into())
            .or_default() += 1;
    }

    fn login(&self, took: Duration) {
        self.logins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(u64::try_from(took.as_micros()).unwrap_or(u64::MAX));
    }

    fn add(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

struct Shared {
    args: LoadArgs,
    tls: BotTls,
    password: String,
    counters: Counters,
}

fn password(source: &PasswordSource) -> Result<String, String> {
    let value = match source {
        PasswordSource::Env(name) => std::env::var(name)
            .map_err(|_| format!("set {name} to the bots' password, or use --password-file"))?,
        PasswordSource::File(path) => fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
    };
    if value.is_empty() {
        return Err("the password is empty".to_owned());
    }
    Ok(value)
}

fn log_len(path: Option<&Path>) -> u64 {
    path.and_then(|path| fs::metadata(path).ok())
        .map_or(0, |meta| meta.len())
}

/// The part of the log written between two lengths.
fn log_span(path: Option<&Path>, from: u64, to: u64) -> Option<String> {
    let bytes = fs::read(path?).ok()?;
    let from = usize::try_from(from).ok()?;
    let to = usize::try_from(to).ok()?.min(bytes.len());
    Some(String::from_utf8_lossy(bytes.get(from..to)?).into_owned())
}

fn clock_ticks_per_second() -> u64 {
    std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(100)
}

fn sample_process(pid: u32, started: Instant) -> Option<ProcessSample> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(ProcessSample {
        at: started.elapsed(),
        memory: load::parse_status(&status)?,
        cpu_ticks: load::parse_cpu_ticks(&stat)?,
    })
}

fn uptime_load() -> String {
    fs::read_to_string("/proc/loadavg")
        .ok()
        .map(|text| text.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .unwrap_or_else(|| "unknown".to_owned())
}

async fn run(args: LoadArgs) -> Result<bool, String> {
    let pins: Vec<&str> = args.pins.iter().map(String::as_str).collect();
    let tls = BotTls::pinned(&pins).map_err(|error| format!("--pin: {error:?}"))?;
    let password = password(&args.password)?;
    let log = args.server_log.clone();
    let log = log.as_deref();
    let bots = args.bots;
    let shared = Arc::new(Shared {
        args,
        tls,
        password,
        counters: Counters::default(),
    });
    let args = &shared.args;
    println!("load: loadavg before {}", uptime_load());

    // Samples are tagged with their phase: 0 idle, 1 ramp, 2 measured.
    let phase = Arc::new(AtomicUsize::new(0));
    let samples: Arc<Mutex<Vec<(usize, ProcessSample)>>> = Arc::default();
    let sampling = Arc::new(AtomicBool::new(true));
    let started = Instant::now();
    let sampler = args.server_pid.map(|pid| {
        let (phase, samples, sampling) = (phase.clone(), samples.clone(), sampling.clone());
        let every = args.sample_interval;
        tokio::spawn(async move {
            let mut timer = interval(every);
            while sampling.load(Ordering::Relaxed) {
                timer.tick().await;
                if let Some(sample) = sample_process(pid, started) {
                    samples
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((phase.load(Ordering::Relaxed), sample));
                }
            }
        })
    });

    let idle_from = log_len(log);
    if args.server_pid.is_some() || log.is_some() {
        println!("load: sampling the idle server for {:?}", args.idle);
        sleep(args.idle).await;
    }
    let idle_to = log_len(log);

    phase.store(1, Ordering::Relaxed);
    let (stop, stopped) = watch::channel(false);
    let mut tasks = Vec::with_capacity(bots);
    for index in 0..bots {
        let task = if args.cycle.is_some() {
            tokio::spawn(cycle_bot(index, shared.clone(), stopped.clone()))
        } else {
            tokio::spawn(bot(index, shared.clone(), stopped.clone()))
        };
        tasks.push(task);
        sleep(args.ramp).await;
    }
    let counters = &shared.counters;
    let settled = |counters: &Counters| {
        counters.in_world.load(Ordering::Relaxed) + counters.failed.load(Ordering::Relaxed) >= bots
    };
    let ramp_limit = Instant::now() + STEP * 4;
    while !settled(counters) && Instant::now() < ramp_limit {
        sleep(Duration::from_millis(50)).await;
    }
    let entered = counters.in_world.load(Ordering::Relaxed);
    println!(
        "load: {entered}/{bots} bots in the world after {:.1} s; measuring for {:?}",
        started.elapsed().as_secs_f64(),
        args.duration
    );

    phase.store(2, Ordering::Relaxed);
    let measured_from = log_len(log);
    let measured_at = Instant::now();
    sleep(args.duration).await;
    let measured_to = log_len(log);
    let measured = measured_at.elapsed();
    phase.store(3, Ordering::Relaxed);
    sampling.store(false, Ordering::Relaxed);
    let _ = stop.send(true);
    for task in tasks {
        // A soak bot logs out before it stops, which takes up to a step.
        if timeout(STEP * 2, task).await.is_err() {
            counters.error("bot did not stop");
        }
    }
    if let Some(sampler) = sampler {
        sampler.abort();
    }
    println!("load: loadavg after {}", uptime_load());
    if args.census {
        census(&shared).await;
    }

    let samples = std::mem::take(&mut *samples.lock().unwrap_or_else(PoisonError::into_inner));
    let in_phase = |wanted: usize| -> Vec<ProcessSample> {
        samples
            .iter()
            .filter(|(phase, _)| *phase == wanted)
            .map(|&(_, sample)| sample)
            .collect()
    };
    let ticks_per_second = clock_ticks_per_second();
    let idle = load::usage(&in_phase(0), ticks_per_second);
    let load_samples = in_phase(2);
    // Steady state: the second half of the measured span.
    let steady = load::usage(
        load_samples.get(load_samples.len() / 2..).unwrap_or_default(),
        ticks_per_second,
    );
    let whole = load::usage(&load_samples, ticks_per_second);

    let failures = counters.failed.load(Ordering::Relaxed)
        + counters.disconnected.load(Ordering::Relaxed)
        + counters.relogin_failures.load(Ordering::Relaxed);
    report(&shared, measured, entered, idle, steady, whole);
    if let Some(text) = log_span(log, idle_from, idle_to).filter(|_| !args.idle.is_zero()) {
        print_ticks("idle ticks", &text);
    }
    if let Some(text) = log_span(log, measured_from, measured_to) {
        print_ticks("load ticks", &text);
        print_warnings(&text);
    }
    let passed = failures <= args.max_failures;
    println!(
        "load: {} ({failures} bots failed or disconnected, {} allowed)",
        if passed { "passed" } else { "FAILED" },
        args.max_failures
    );
    Ok(passed)
}

fn mib(kib: u64) -> f64 {
    kib as f64 / 1024.0
}

fn report(
    shared: &Shared,
    measured: Duration,
    entered: usize,
    idle: Option<Usage>,
    steady: Option<Usage>,
    whole: Option<Usage>,
) {
    let args = &shared.args;
    let counters = &shared.counters;
    let count = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
    println!("bots: {} requested, {entered} entered the world", args.bots);
    println!(
        "bots: {} failed before entering, {} disconnected early",
        counters.failed.load(Ordering::Relaxed),
        counters.disconnected.load(Ordering::Relaxed)
    );
    println!("measured: {:.1} s", measured.as_secs_f64());
    println!(
        "traffic: moves {} corrections {} attack starts {} strikes {} kills {} deaths {} respawns {} casts {} cast failures {}",
        count(&counters.moves),
        count(&counters.corrections),
        count(&counters.attacks),
        count(&counters.strikes),
        count(&counters.kills),
        count(&counters.deaths),
        count(&counters.respawns),
        count(&counters.casts),
        count(&counters.cast_failures),
    );
    if args.cycle.is_some() {
        println!(
            "soak: sessions {} logouts {} drops {} failed logins after the first {} gate trips {} chat lines {} trade requests {}",
            count(&counters.sessions),
            count(&counters.logouts),
            count(&counters.drops),
            counters.relogin_failures.load(Ordering::Relaxed),
            count(&counters.travels),
            count(&counters.chats),
            count(&counters.trade_asks),
        );
        let trades = counters.trades.lock().unwrap_or_else(PoisonError::into_inner);
        println!("trades: {}", trades.values().sum::<u64>());
        for (kind, count) in trades.iter() {
            println!("  {count:>6}  {kind}");
        }
    }
    let mut logins = counters.logins.lock().unwrap_or_else(PoisonError::into_inner);
    println!("{}", load::latency_line("logins", &mut logins));
    let errors = counters.errors.lock().unwrap_or_else(PoisonError::into_inner);
    println!("errors: {}", errors.values().sum::<u64>());
    for (kind, count) in errors.iter() {
        println!("  {count:>6}  {kind}");
    }
    if let Some(idle) = idle {
        println!(
            "server idle: RSS {:.1} MiB, CPU {:.1}% of one core",
            mib(idle.rss_mean_kib),
            idle.cpu_percent
        );
    }
    if let Some(steady) = steady {
        println!(
            "server load: steady RSS {:.1} MiB, CPU {:.1}% of one core (second half)",
            mib(steady.rss_mean_kib),
            steady.cpu_percent
        );
        if let Some(idle) = idle {
            let bots = entered.max(1) as f64;
            println!(
                "server load: {:.1} KiB RSS per bot over idle",
                (steady.rss_mean_kib as f64 - idle.rss_mean_kib as f64) / bots
            );
        }
    }
    if let Some(whole) = whole {
        println!(
            "server load: RSS max {:.1} MiB, peak VmHWM {:.1} MiB, CPU {:.1}% of one core (whole span)",
            mib(whole.rss_max_kib),
            mib(whole.hwm_kib),
            whole.cpu_percent
        );
    }
}

fn ms(micros: u64) -> f64 {
    micros as f64 / 1000.0
}

fn print_ticks(label: &str, log: &str) {
    let zones = load::tick_summaries(log);
    if zones.is_empty() {
        println!(
            "{label}: no tick lines (run the server with log filter {}=debug)",
            load::TICK_TARGET
        );
    }
    for (zone, (summary, budget)) in zones {
        let Summary {
            count,
            mean,
            p50,
            p95,
            p99,
            max,
        } = summary;
        let budget = budget.map_or_else(|| "unknown".to_owned(), |budget| format!("{:.2} ms", ms(budget)));
        println!(
            "{label}: zone {zone}: {count} ticks, budget {budget}, p50 {:.3} ms p95 {:.3} ms p99 {:.3} ms max {:.3} ms mean {:.3} ms",
            ms(p50),
            ms(p95),
            ms(p99),
            ms(max),
            ms(mean)
        );
    }
}

fn print_warnings(log: &str) {
    let groups = load::warnings(log);
    println!("server warnings and errors: {}", groups.values().sum::<u64>());
    for (group, count) in groups {
        println!("  {count:>6}  {group}");
    }
}

/// Resolves once the run is over (or its sender is gone).
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// How one bot's run ended.
enum Outcome {
    Finished,
    Failed,
    Disconnected,
}

/// Why `play` returned without an error.
enum Ended {
    /// The run is over.
    Stopped,
    /// The session's planned time is up.
    Planned,
}

async fn bot(index: usize, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) -> Outcome {
    let counters = &shared.counters;
    let entered = tokio::select! {
        entered = enter(index, &shared) => entered,
        () = stopped(&mut stop) => return Outcome::Finished,
    };
    let (mut bot, enter, entry) = match entered {
        Ok(entered) => entered,
        Err(error) => {
            counters.error(error);
            counters.failed.fetch_add(1, Ordering::Relaxed);
            return Outcome::Failed;
        }
    };
    counters.in_world.fetch_add(1, Ordering::Relaxed);
    let outcome = match play(index, &shared, &mut bot, (&enter, &entry), &mut stop, None).await {
        Ok(_) => Outcome::Finished,
        Err(error) => {
            counters.error(error);
            counters.disconnected.fetch_add(1, Ordering::Relaxed);
            Outcome::Disconnected
        }
    };
    bot.close(DisconnectReason::Other);
    outcome
}

/// A soak bot (`--cycle`): sessions of jittered length, each ended by a logout or a dropped
/// connection, with a jittered pause before the next login. A failed login or an unexpected
/// disconnect is counted and the bot carries on with its next session. When the run ends, a bot in
/// the world logs out.
async fn cycle_bot(index: usize, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) -> Outcome {
    let Some(cycle) = shared.args.cycle else {
        return bot(index, shared, stop).await;
    };
    let counters = &shared.counters;
    // Apart from the in-world generator, so the plans don't follow the walk.
    let mut rng = Rng::new(0x50a4_0000 + index as u64);
    let mut first = true;
    let mut outcome = Outcome::Finished;
    loop {
        let plan = cycle.plan(&mut rng);
        let entered = tokio::select! {
            entered = enter(index, &shared) => entered,
            () = stopped(&mut stop) => return outcome,
        };
        match entered {
            Err(error) => {
                counters.error(error);
                let counter = if first {
                    &counters.failed
                } else {
                    &counters.relogin_failures
                };
                counter.fetch_add(1, Ordering::Relaxed);
                outcome = Outcome::Failed;
            }
            Ok((mut bot, enter, entry)) => {
                if first {
                    counters.in_world.fetch_add(1, Ordering::Relaxed);
                }
                Counters::add(&counters.sessions);
                let deadline = Instant::now() + plan.length;
                let played = play(
                    index,
                    &shared,
                    &mut bot,
                    (&enter, &entry),
                    &mut stop,
                    Some(deadline),
                )
                .await;
                match played {
                    Ok(Ended::Stopped) => {
                        leave(&mut bot, counters).await;
                        return outcome;
                    }
                    Ok(Ended::Planned) => match plan.end {
                        SessionEnd::Logout => leave(&mut bot, counters).await,
                        SessionEnd::Drop => {
                            // No Logout: the connection just goes.
                            drop(bot);
                            Counters::add(&counters.drops);
                        }
                    },
                    Err(error) => {
                        counters.error(error);
                        counters.disconnected.fetch_add(1, Ordering::Relaxed);
                        outcome = Outcome::Disconnected;
                    }
                }
            }
        }
        first = false;
        tokio::select! {
            () = sleep(plan.pause) => {}
            () = stopped(&mut stop) => return outcome,
        }
    }
}

/// Sends `Logout` and waits for the server to close the connection.
async fn logout(bot: &mut Bot) -> Result<(), String> {
    bot.send(ClientMessage::Logout(Logout {}))
        .map_err(|error| failure("logout", error))?;
    let deadline = Instant::now() + STEP;
    loop {
        match timeout_at(deadline, bot.recv()).await {
            Err(_) => return Err("logout: timed out".to_owned()),
            Ok(Err(BotError::Disconnected(_) | BotError::Closed)) => return Ok(()),
            Ok(Err(error)) => return Err(failure("logout", error)),
            // A countdown, or the world's traffic until the server lets go.
            Ok(Ok(_)) => {}
        }
    }
}

async fn leave(bot: &mut Bot, counters: &Counters) {
    match logout(bot).await {
        Ok(()) => Counters::add(&counters.logouts),
        Err(error) => {
            counters.error(error);
            counters.disconnected.fetch_add(1, Ordering::Relaxed);
        }
    }
    bot.close(DisconnectReason::Other);
}

/// After the run: one more bot logs in and counts what its zone's snapshot holds, then logs out.
async fn census(shared: &Shared) {
    // Leave the server a moment to finish the last logouts and saves.
    sleep(Duration::from_secs(5)).await;
    match enter(shared.args.bots, shared).await {
        Err(error) => println!("census: could not enter: {error}"),
        Ok((mut bot, enter, entry)) => {
            let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
            for spawn in entry.entities.iter().filter(|spawn| spawn.id != enter.entity) {
                *kinds.entry(format!("{:?}", spawn.kind)).or_default() += 1;
            }
            let kinds: Vec<String> = kinds
                .iter()
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect();
            println!(
                "census: zone {} around the start point holds {}",
                enter.zone,
                if kinds.is_empty() {
                    "nothing".to_owned()
                } else {
                    kinds.join(", ")
                }
            );
            if let Err(error) = logout(&mut bot).await {
                println!("census: {error}");
            }
            bot.close(DisconnectReason::Other);
        }
    }
}

fn failure(stage: &str, error: BotError) -> String {
    match error {
        BotError::UnexpectedMessage(id) => format!("{stage}: unexpected message {id:#06x}"),
        BotError::Disconnected(reason) => format!("{stage}: disconnected ({reason:?})"),
        error => format!("{stage}: {error}"),
    }
}

async fn step<T>(stage: &str, future: impl Future<Output = Result<T, BotError>>) -> Result<T, String> {
    match timeout(STEP, future).await {
        Ok(result) => result.map_err(|error| failure(stage, error)),
        Err(_) => Err(format!("{stage}: timed out")),
    }
}

async fn connect(shared: &Shared, index: usize, addr: SocketAddr) -> Result<Bot, BotError> {
    let tls = shared.tls.clone();
    if shared.args.spread_sources {
        Bot::connect_from(addr, &shared.args.host, tls, load::spread_source(index)).await
    } else {
        Bot::connect(addr, &shared.args.host, tls).await
    }
}

fn hello(shared: &Shared, role: Role) -> cs_bot::proto::Hello {
    Bot::hello_request(
        env!("CARGO_PKG_VERSION"),
        Platform::Linux,
        &shared.args.realm,
        role,
    )
}

/// Logs in (registering the account if the server allows it), takes a world ticket, and enters the
/// world with the account's first character, creating one if there is none.
async fn enter(index: usize, shared: &Shared) -> Result<(Bot, EnterWorld, ZoneEntry), String> {
    let args = &shared.args;
    let name = format!("{}{:03}", args.prefix, index + 1);
    let password = shared.password.as_str();
    let mut login = step("login connect", connect(shared, index, args.addr)).await?;
    let hello_ok = step("login hello", login.hello(hello(shared, Role::Login)))
        .await?
        .map_err(|reject| format!("login hello refused: {:?}", reject.reason))?;
    let asked = Instant::now();
    match step("login", login.login(&name, password)).await? {
        Ok(_) => shared.counters.login(asked.elapsed()),
        Err(fail) if fail.reason == LoginFailReason::BadCredentials && hello_ok.registration => {
            let created = step("register", login.create_account(&name, password)).await?;
            if created.result != CreateAccountReason::Ok {
                return Err(format!("register refused: {:?}", created.result));
            }
            let asked = Instant::now();
            step("login after register", login.login(&name, password))
                .await?
                .map_err(|fail| format!("login refused after register: {:?}", fail.reason))?;
            shared.counters.login(asked.elapsed());
        }
        Err(fail) => return Err(format!("login refused: {:?}", fail.reason)),
    }
    let ticket = step("select server", login.select_server(args.world)).await?;
    let world_addr = SocketAddr::new(args.addr.ip(), args.world_port.unwrap_or(ticket.port));
    let mut bot = step("world connect", connect(shared, index, world_addr)).await?;
    step("world hello", bot.hello(hello(shared, Role::World)))
        .await?
        .map_err(|reject| format!("world hello refused: {:?}", reject.reason))?;
    let list = step("ticket", bot.ticket(&ticket.ticket)).await?;
    let id = match list.slots.iter().flatten().next() {
        Some(summary) => summary.id,
        None => {
            let created = step(
                "create character",
                bot.create_character(CreateCharacter {
                    slot: 0,
                    name: name.clone(),
                    nation: args.nation,
                    race: args.race,
                    class: args.class,
                    appearance: args.appearance.clone(),
                    stats: args
                        .stats
                        .iter()
                        .map(|&(id, points)| CreationStat { id, points })
                        .collect(),
                }),
            )
            .await?;
            match (created.result, created.summary) {
                (CreateCharacterReason::Ok, Some(summary)) => summary.id,
                (result, _) => return Err(format!("create character refused: {result:?}")),
            }
        }
    };
    let enter = step("select character", bot.select_character(id)).await?;
    let entry = step("zone ready", bot.zone_ready(enter.zone)).await?;
    // Bots that walk through gates may log in again in another zone.
    if let Some(zone) = args
        .zone
        .filter(|&zone| zone != enter.zone && args.gates.is_empty())
    {
        return Err(format!("entered zone {}, not zone {zone}", enter.zone));
    }
    Ok((bot, enter, entry))
}

enum Mode {
    Wander([f32; 3]),
    Hunt {
        target: EntityId,
        until: Instant,
    },
    /// Walking into the zone's gate.
    Travel {
        goal: [f32; 3],
        until: Instant,
    },
}

/// One bot's state in the world.
struct Player {
    index: usize,
    me: EntityId,
    zone: u16,
    position: [f32; 3],
    area: Area,
    rng: Rng,
    seq: u16,
    tick: (u32, u16, Instant),
    monsters: HashMap<EntityId, [f32; 3]>,
    players: HashMap<EntityId, [f32; 3]>,
    mode: Mode,
    dead: bool,
    moving: bool,
    attacking: Option<EntityId>,
    next_respawn: Instant,
    next_skill: Instant,
    next_chat: Option<Instant>,
    next_trade: Option<Instant>,
    next_travel: Option<Instant>,
    lines: u32,
}

impl Player {
    /// Takes the live monsters and the players of a zone's initial snapshot.
    fn seen(&mut self, entry: &ZoneEntry) {
        for spawn in &entry.entities {
            self.spawned(spawn);
        }
    }

    fn spawned(&mut self, spawn: &EntitySpawn) {
        if spawn.id == self.me {
            return;
        }
        if spawn.kind == EntityKind::Monster && spawn.state & entity_state_bits::DEAD == 0 {
            self.monsters.insert(spawn.id, spawn.position);
        } else if spawn.kind == EntityKind::Player {
            self.players.insert(spawn.id, spawn.position);
        }
    }

    fn wander(&mut self) -> Mode {
        Mode::Wander(self.area.random_point(&mut self.rng, self.position[1]))
    }

    /// The next time of a jittered recurring action, `None` when it is off.
    fn after(&mut self, mean: Option<Duration>) -> Option<Instant> {
        mean.map(|mean| Instant::now() + load::jitter(&mut self.rng, mean))
    }

    /// Starts over in `zone` at `position`: a new walk area and no remembered entities.
    fn arrive(&mut self, args: &LoadArgs, zone: u16, position: [f32; 3]) {
        self.zone = zone;
        self.position = position;
        self.area = args.area_in(zone, position);
        self.monsters.clear();
        self.players.clear();
        self.attacking = None;
        self.moving = false;
        self.mode = self.wander();
        self.next_travel = self.after(args.travel);
    }

    /// The server tick now, estimated from `EnterWorld` (INP-095).
    fn tick(&self) -> u32 {
        let (base, rate, at) = self.tick;
        let elapsed = (at.elapsed().as_secs_f64() * f64::from(rate)) as u32;
        base.wrapping_add(elapsed)
    }

    fn report(
        &mut self,
        bot: &Bot,
        counters: &Counters,
        mode: MoveMode,
        speed: f32,
        heading: f32,
    ) -> Result<(), BotError> {
        self.seq = self.seq.wrapping_add(1);
        Counters::add(&counters.moves);
        self.moving = mode != MoveMode::Stop;
        bot.move_input(MoveInput {
            seq: self.seq,
            tick: self.tick(),
            position: self.position,
            heading,
            mode,
            speed: (mode != MoveMode::Stop).then_some(speed),
        })
    }

    fn walk_to(
        &mut self,
        bot: &Bot,
        counters: &Counters,
        goal: [f32; 3],
        speed: f32,
    ) -> Result<bool, BotError> {
        let heading = load::heading(self.position, goal);
        let (next, arrived) = load::step_toward(self.position, goal, speed * REPORT.as_secs_f32());
        self.position = next;
        self.report(bot, counters, MoveMode::Run, speed, heading)?;
        Ok(arrived)
    }

    fn stop(&mut self, bot: &Bot, counters: &Counters) -> Result<(), BotError> {
        if self.moving {
            self.report(bot, counters, MoveMode::Stop, 0.0, 0.0)?;
        }
        Ok(())
    }

    fn stop_attack(&mut self, bot: &Bot) -> Result<(), BotError> {
        if self.attacking.take().is_some() {
            bot.attack_stop()?;
        }
        Ok(())
    }

    /// Chat, trade requests and gate trips, when their time has come.
    fn social(&mut self, shared: &Shared, bot: &Bot, now: Instant) -> Result<(), BotError> {
        let args = &shared.args;
        let counters = &shared.counters;
        if self.next_chat.is_some_and(|at| now >= at) {
            self.lines += 1;
            bot.send_chat(ChatSend {
                channel: ChatChannel::Say,
                to: None,
                text: format!("soak bot {} line {}", self.index + 1, self.lines),
            })?;
            Counters::add(&counters.chats);
            self.next_chat = self.after(args.chat);
        }
        if self.next_trade.is_some_and(|at| now >= at) {
            let near = self.players.iter().map(|(&id, &at)| (id, at));
            if let Some((partner, _)) =
                load::nearest(self.position, near).filter(|&(_, distance)| distance <= TRADE_REACH)
            {
                bot.ask_trade(partner)?;
                Counters::add(&counters.trade_asks);
            }
            self.next_trade = self.after(args.trade);
        }
        if self.next_travel.is_some_and(|at| now >= at)
            && let Some(gate) = args.gates.get(&self.zone)
        {
            self.stop_attack(bot)?;
            self.mode = Mode::Travel {
                goal: gate.centre(self.position[1]),
                until: now + TRAVEL_LIMIT,
            };
            self.next_travel = None;
        }
        Ok(())
    }

    /// One report interval of behaviour.
    fn act(&mut self, shared: &Shared, bot: &Bot) -> Result<(), BotError> {
        let args = &shared.args;
        let counters = &shared.counters;
        let now = Instant::now();
        if self.dead {
            if now >= self.next_respawn {
                bot.respawn_request()?;
                self.next_respawn = now + RESPAWN_RETRY;
            }
            return Ok(());
        }
        self.social(shared, bot, now)?;
        match self.mode {
            Mode::Travel { goal, until } => {
                if now >= until {
                    counters.error(format!("zone {} gate: no zone change", self.zone));
                    self.mode = self.wander();
                    self.next_travel = self.after(args.travel);
                } else if load::distance(self.position, goal) > 0.01 {
                    self.walk_to(bot, counters, goal, args.speed)?;
                } else {
                    self.stop(bot, counters)?;
                }
            }
            Mode::Wander(goal) => {
                if self.walk_to(bot, counters, goal, args.speed)? {
                    let near = self
                        .monsters
                        .iter()
                        .filter(|(_, at)| self.area.contains(**at))
                        .map(|(&id, &at)| (id, at));
                    self.mode = match load::nearest(self.position, near) {
                        Some((target, _)) => Mode::Hunt {
                            target,
                            until: now + HUNT_LIMIT,
                        },
                        None => self.wander(),
                    };
                }
            }
            Mode::Hunt { target, until } => {
                let Some(&at) = self.monsters.get(&target).filter(|_| now < until) else {
                    self.stop_attack(bot)?;
                    self.mode = self.wander();
                    return Ok(());
                };
                let distance = load::distance(self.position, at);
                if distance > args.reach {
                    let short = load::step_toward(at, self.position, args.reach * 0.8).0;
                    self.walk_to(bot, counters, [short[0], at[1], short[2]], args.speed)?;
                } else {
                    self.stop(bot, counters)?;
                    if self.attacking != Some(target) {
                        bot.attack_start(target)?;
                        self.attacking = Some(target);
                        Counters::add(&counters.attacks);
                    }
                    if let Some(skill) = args.skill.filter(|_| now >= self.next_skill) {
                        self.seq = self.seq.wrapping_add(1);
                        bot.skill_cast(SkillCast {
                            seq: self.seq,
                            skill,
                            target: Some(target),
                            point: None,
                            power: None,
                            status: None,
                            familiar: None,
                        })?;
                        Counters::add(&counters.casts);
                        self.next_skill = now + args.skill_interval;
                    }
                }
            }
        }
        Ok(())
    }

    /// Applies one server message, answering trades. Returns the zone and position the server
    /// moved the bot to, if it did.
    fn apply(
        &mut self,
        bot: &Bot,
        counters: &Counters,
        message: ServerMessage,
    ) -> Result<Option<(u16, [f32; 3])>, BotError> {
        match message {
            ServerMessage::EntitySpawn(spawn) => self.spawned(&spawn),
            ServerMessage::EntityMove(moved) => {
                if let Some(at) = self.monsters.get_mut(&moved.id) {
                    *at = moved.position;
                } else if let Some(at) = self.players.get_mut(&moved.id) {
                    *at = moved.position;
                }
            }
            ServerMessage::EntityDespawn(gone) => {
                self.monsters.remove(&gone.id);
                self.players.remove(&gone.id);
            }
            ServerMessage::Death(death) if death.id == self.me => {
                Counters::add(&counters.deaths);
                self.dead = true;
                self.moving = false;
                self.attacking = None;
                self.next_respawn = Instant::now() + Duration::from_secs(1);
            }
            ServerMessage::Death(death) => {
                self.monsters.remove(&death.id);
                if death.killer == Some(self.me) {
                    Counters::add(&counters.kills);
                }
                if self.attacking == Some(death.id) {
                    self.attacking = None;
                }
            }
            ServerMessage::Respawn(respawn) => {
                Counters::add(&counters.respawns);
                self.dead = false;
                self.position = respawn.position;
                self.mode = self.wander();
            }
            ServerMessage::MoveCorrection(correction) => {
                Counters::add(&counters.corrections);
                self.position = correction.position;
            }
            ServerMessage::Teleport(teleport) => self.position = teleport.position,
            ServerMessage::ZoneChange(change) => {
                self.position = change.position;
                self.monsters.clear();
                self.players.clear();
                self.attacking = None;
                return Ok(Some((change.zone, change.position)));
            }
            ServerMessage::AttackResult(result) if result.attacker == self.me => {
                Counters::add(&counters.strikes);
            }
            ServerMessage::SkillFailed(failed) if failed.caster.is_none() => {
                Counters::add(&counters.cast_failures);
            }
            // Soak bots take every trade they are offered and agree to it as soon as it opens.
            ServerMessage::TradeAsked(_) => bot.answer_trade(true)?,
            ServerMessage::TradeState(state) => {
                if state.state == TradePhase::Open && !state.decided_self {
                    bot.decide_trade()?;
                }
                if let Some(reason) = state.reason.filter(|_| state.state == TradePhase::None) {
                    Counters::count(&counters.trades, format!("{reason:?}"));
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

/// Resolves at `deadline`, or never without one.
async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => pending().await,
    }
}

async fn play(
    index: usize,
    shared: &Shared,
    bot: &mut Bot,
    (enter, entry): (&EnterWorld, &ZoneEntry),
    stop: &mut watch::Receiver<bool>,
    deadline: Option<Instant>,
) -> Result<Ended, String> {
    let args = &shared.args;
    let counters = &shared.counters;
    let mut player = Player {
        index,
        me: enter.entity,
        zone: enter.zone,
        position: enter.position,
        area: args.area_in(enter.zone, enter.position),
        // Each session walks its own way.
        rng: Rng::new((index as u64 + 1) ^ counters.sessions.load(Ordering::Relaxed) << 20),
        seq: 0,
        tick: (enter.tick, enter.tick_rate.max(1), Instant::now()),
        monsters: HashMap::new(),
        players: HashMap::new(),
        mode: Mode::Wander(enter.position),
        dead: enter.self_state.hp == 0,
        moving: false,
        attacking: None,
        next_respawn: Instant::now(),
        next_skill: Instant::now(),
        next_chat: None,
        next_trade: None,
        next_travel: None,
        lines: 0,
    };
    player.seen(entry);
    player.mode = player.wander();
    player.next_chat = player.after(args.chat);
    player.next_trade = player.after(args.trade);
    player.next_travel = player.after(args.travel);
    // Start the bots' reports out of step with each other, as real clients are.
    sleep(REPORT.mul_f64(f64::from(player.rng.unit()))).await;
    let mut timer = interval(REPORT);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = stopped(stop) => return Ok(Ended::Stopped),
            () = until(deadline) => return Ok(Ended::Planned),
            _ = timer.tick() => {
                if let Err(error) = player.act(shared, bot) {
                    if matches!(error, BotError::QueueFull) {
                        counters.error("outbound queue full");
                    } else {
                        return Err(failure("in world", error));
                    }
                }
            }
            message = bot.recv() => {
                let message = message.map_err(|error| failure("in world", error))?;
                let moved = match player.apply(bot, counters, message) {
                    Ok(moved) => moved,
                    Err(BotError::QueueFull) => {
                        counters.error("outbound queue full");
                        None
                    }
                    Err(error) => return Err(failure("in world", error)),
                };
                if let Some((zone, position)) = moved {
                    if args.gates.is_empty() {
                        counters.error(format!("moved to zone {zone}"));
                    } else {
                        Counters::add(&counters.travels);
                    }
                    let entry = step("zone change", bot.zone_ready(zone)).await?;
                    player.arrive(args, zone, position);
                    player.seen(&entry);
                }
            }
        }
    }
}
