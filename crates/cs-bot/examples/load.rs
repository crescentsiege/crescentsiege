//! Load check (SRV-010, TST-004): scripted bots log in to one zone of a running `cs-server`, walk
//! to random points of a bounded area at the ground height of the server's release (`--release`)
//! and strike the nearest monster or enemy player (`--targets`), reviving when they die; with
//! `--revive` a bot revived outside its area walks back and strikes again, and with `--party` the
//! bots form parties (`cs_bot::walk`, `cs_bot::party`), which the bots of other processes join
//! with `--party-join`. Bots take roles (engine #93,
//! `cs_bot::skills`): they cast `--skill`s in turn at their target, heal the party with `--heal`
//! and spend free skill points by `--skill-tabs`; a GM summon moves a bot's area to where it was
//! put.
//! With
//! `--server-pid` and `--server-log` it also samples the server's memory and CPU and summarises the
//! per-tick event (`cs_server::zone::tick` at `debug`) over the measured span. With `--cycle` the
//! bots soak the server instead: they keep logging out or dropping their connection and logging in
//! again, and can chat, trade and walk through gates to other zones. With `--event` the bots sign up
//! for an event room, play it and come back (`cs_bot::event`, engine #261), and the tool sums up the
//! rooms. See docs/hosting.md, "Load check" and "Soak".
//!
//! `cargo run --release -p cs-bot --example load -- --help`

use std::collections::BTreeMap;
use std::fs;
use std::future::pending;
use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cs_bot::event::{Cue, EventFlow, EventInfo, EventPlan, EventSummary, Goals, RoomRecord, Style};
use cs_bot::ground::{Ground, ReleaseGround};
use cs_bot::load::{self, Command, LoadArgs, PasswordSource, ProcessSample, Rng, SessionEnd, Summary, Usage};
use cs_bot::party::{Party, Roster};
use cs_bot::proto::{
    CharId, ClientMessage, CreateAccountReason, CreateCharacter, CreateCharacterReason, CreationStat,
    DisconnectReason, EnterWorld, LoginFailReason, Logout, Platform, Role, ServerMessage,
};
use cs_bot::skills::SkillCount;
use cs_bot::walk::{self, Entered, Tally, Walker};
use cs_bot::{Bot, BotError, BotTls, ZoneEntry};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, sleep_until, timeout, timeout_at};

/// The limit on each step of logging in and entering the world.
const STEP: Duration = Duration::from_secs(30);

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
    player_strikes: AtomicU64,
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
    /// Placements the bots did not walk into: GM moves such as `summon`.
    summons: AtomicU64,
    chats: AtomicU64,
    trade_asks: AtomicU64,
    /// Repairs answered `ok` (`--repair`).
    repairs: AtomicU64,
    /// Corrections within a walkable NPC's circle (ZON-105).
    surface_corrections: AtomicU64,
    /// `--event`: bots whose event is over (back, refused or left out).
    event_over: AtomicUsize,
    errors: Mutex<BTreeMap<String, u64>>,
    /// Logins (and registrations) refused `RateLimited` and tried again after a wait, and the bots
    /// that got in after at least one such retry (engine#176). Not failures.
    login_retries: AtomicU64,
    retried_bots: AtomicU64,
    /// The round trip of each accepted `Login`, in microseconds: mostly the server's password
    /// hash check (Argon2id), plus its hashing queue.
    logins: Mutex<Vec<u64>>,
    /// How trades ended, by `TradeState` reason.
    trades: Mutex<BTreeMap<String, u64>>,
    /// Casts, fires and refusals by skill.
    skills: Mutex<BTreeMap<u32, SkillCount>>,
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

    /// Adds a walker's tally.
    fn absorb(&self, tally: Tally) {
        for (counter, value) in [
            (&self.moves, tally.moves),
            (&self.corrections, tally.corrections),
            (&self.surface_corrections, tally.surface_corrections),
            (&self.attacks, tally.attacks),
            (&self.strikes, tally.strikes),
            (&self.player_strikes, tally.player_strikes),
            (&self.kills, tally.kills),
            (&self.deaths, tally.deaths),
            (&self.respawns, tally.respawns),
            (&self.casts, tally.casts),
            (&self.cast_failures, tally.cast_failures),
            (&self.travels, tally.travels),
            (&self.summons, tally.summons),
            (&self.chats, tally.chats),
            (&self.trade_asks, tally.trade_asks),
            (&self.repairs, tally.repairs),
        ] {
            if value > 0 {
                counter.fetch_add(value, Ordering::Relaxed);
            }
        }
        for reason in tally.trades {
            Self::count(&self.trades, reason);
        }
        if !tally.skills.is_empty() {
            let mut skills = self.skills.lock().unwrap_or_else(PoisonError::into_inner);
            for (skill, count) in &tally.skills {
                skills.entry(*skill).or_default().add(count);
            }
        }
        for error in tally.errors {
            self.error(error);
        }
    }
}

struct Shared {
    args: LoadArgs,
    tls: BotTls,
    password: String,
    /// The ground heights bots walk at (`--release`).
    ground: Option<Arc<ReleaseGround>>,
    /// Who of the bots is in the world and leads a party (`--party`, `--party-join`).
    roster: Option<Arc<Roster>>,
    counters: Counters,
    /// `--event`: the plan, the release's definition of the event and its style.
    event: Option<EventSetup>,
    /// `--event`: each bot's record, pushed when it stops playing.
    records: Mutex<Vec<RoomRecord>>,
}

struct EventSetup {
    plan: EventPlan,
    info: Option<EventInfo>,
    style: Style,
}

/// One bot's event flow and its own strikes so far (the stuck watch's progress).
struct EventState {
    flow: EventFlow,
    strikes: u64,
    goals: Goals,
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
    let ground = match &args.release {
        Some(path) => {
            let ground =
                ReleaseGround::open(path, &args.channel).map_err(|error| format!("--release: {error}"))?;
            println!(
                "load: bots walk at the ground heights of {} ({} zones) and aim {} skills by its data",
                path.display(),
                ground.zones().count(),
                ground.skill_book().len()
            );
            if let Some(problem) = ground.skills_problem() {
                println!("load: --release: skills not read, bots cast without their data: {problem}");
            }
            if let Some(plan) = &args.repair {
                ground
                    .repair_book()
                    .map_err(|error| format!("--repair: the release's items could not be read: {error}"))?;
                println!(
                    "load: --repair: after every {} strikes a bot repairs at the nearest NPC of template {} \
                     (menu choice {})",
                    plan.strikes, plan.npc, plan.choice
                );
            }
            Some(Arc::new(ground))
        }
        None => {
            println!(
                "load: no --release: bots keep the height they were placed at, so the server corrects \
                 their moves wherever the ground is uneven"
            );
            None
        }
    };
    let log = args.server_log.clone();
    let log = log.as_deref();
    let bots = args.bots;
    if let Some(leader) = args.party.as_ref().and_then(|plan| plan.join.as_deref()) {
        println!(
            "load: --party-join: the bots form no party of their own; each accepts an invitation from \
             {leader} only"
        );
    } else if let Some(plan) = &args.party {
        let parties: Vec<String> = plan
            .parties()
            .iter()
            .map(|range| format!("bots {}-{}", range.start + 1, range.end))
            .collect();
        let alone = bots - plan.parties().iter().map(|range| range.len()).sum::<usize>();
        println!(
            "load: --party: {} parties of up to {} members ({}), each led by its first bot{}{}",
            parties.len(),
            plan.size,
            parties.join(", "),
            if plan.outside.is_empty() {
                String::new()
            } else {
                format!("; the first also invites {}", plan.outside.join(", "))
            },
            if alone > 0 {
                format!("; {alone} bot stays out of any party")
            } else {
                String::new()
            }
        );
    }
    let roster = args.party.as_ref().map(|_| Roster::new(bots));
    let event = args.event.clone().map(|plan| {
        let info = ground
            .as_ref()
            .and_then(|ground| ground.events().get(&plan.event).cloned());
        let style = info
            .as_ref()
            .map(|info| info.style)
            .or(plan.style)
            .unwrap_or(Style::Teams);
        match &info {
            Some(info) => println!(
                "load: --event {}: {:?} in zone {}, nations {:?}, decided by {:?}; bosses {:?}, score objects {:?}",
                info.id, info.style, info.zone, info.nations, info.decide, info.boss, info.score
            ),
            None => println!(
                "load: --event {}: not in the release's profile{}; {:?}, objectives only from --event-boss and \
                 --event-score",
                plan.event,
                if ground.is_none() { " (no --release)" } else { "" },
                style
            ),
        }
        println!(
            "load: --event {}: {}% of the bots go for an objective first, the others for the nearest enemy; \
             nation {}; waiting at most {:?} for every bot to come back",
            plan.event, plan.objective_percent, args.nation, args.duration
        );
        EventSetup { plan, info, style }
    });
    // Q-2699: the event zone's walkable surfaces must be told apart by template, or the bots would walk on the wrong
    // one: the tool says so and stops.
    if let (Some(ground), Some(zone)) = (
        &ground,
        event
            .as_ref()
            .and_then(|setup| setup.info.as_ref())
            .map(|info| info.zone),
    ) {
        ground
            .zone_surfaces(zone)
            .map_err(|error| format!("--event: zone {zone}'s walkable surfaces: {error}"))?;
    }
    let shared = Arc::new(Shared {
        args,
        tls,
        password,
        ground,
        roster,
        counters: Counters::default(),
        event,
        records: Mutex::new(Vec::new()),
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
    if shared.event.is_some() {
        // Until every bot's event is over (or it failed to enter), at the latest after --duration.
        let deadline = measured_at + args.duration;
        while Instant::now() < deadline
            && counters.event_over.load(Ordering::Relaxed)
                + counters.failed.load(Ordering::Relaxed)
                + counters.disconnected.load(Ordering::Relaxed)
                < bots
        {
            sleep(Duration::from_millis(500)).await;
        }
    } else {
        sleep(args.duration).await;
    }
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
    let mut passed = failures <= args.max_failures;
    if let Some(setup) = &shared.event {
        let records = std::mem::take(&mut *shared.records.lock().unwrap_or_else(PoisonError::into_inner));
        let summary = EventSummary::new(setup.plan.event, bots, &records);
        for line in summary.lines() {
            println!("{line}");
        }
        let event_passed = summary.passed(args.max_failures, setup.plan.max_left_out);
        println!(
            "event {}: {} ({} bots did not make it back, {} allowed; {} left out, at most {}% allowed; stuck {}; \
             corrections on walkable NPCs {})",
            setup.plan.event,
            if event_passed { "passed" } else { "FAILED" },
            summary.failures(),
            args.max_failures,
            summary.left_out_count(),
            setup.plan.max_left_out,
            summary.stuck,
            summary.surface_corrections
        );
        passed &= event_passed;
    }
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
    println!(
        "logins: {} retried after RateLimited, {} bots got in after retrying",
        count(&counters.login_retries),
        count(&counters.retried_bots)
    );
    println!("measured: {:.1} s", measured.as_secs_f64());
    println!(
        "traffic: moves {} corrections {} (on walkable NPCs {}) attack starts {} strikes {} (on players {}) kills {} deaths {} respawns {} casts {} cast failures {} summons {}",
        count(&counters.moves),
        count(&counters.corrections),
        count(&counters.surface_corrections),
        count(&counters.attacks),
        count(&counters.strikes),
        count(&counters.player_strikes),
        count(&counters.kills),
        count(&counters.deaths),
        count(&counters.respawns),
        count(&counters.casts),
        count(&counters.cast_failures),
        count(&counters.summons),
    );
    if args.repair.is_some() {
        println!(
            "repairs: {} ok (refusals are among the errors as \"repair refused: <code>\")",
            count(&counters.repairs)
        );
    }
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
    let skills = counters.skills.lock().unwrap_or_else(PoisonError::into_inner);
    if !skills.is_empty() {
        println!("skills: {}", skills.len());
    }
    for (skill, count) in skills.iter() {
        let refused: Vec<String> = count
            .refused
            .iter()
            .map(|(code, times)| format!("{code} {times}"))
            .collect();
        println!(
            "  skill {skill}: casts {} fired {} refused {}{}",
            count.casts,
            count.fired,
            count.refused.values().sum::<u64>(),
            if refused.is_empty() {
                String::new()
            } else {
                format!(" ({})", refused.join(", "))
            }
        );
    }
    drop(skills);
    let mut logins = counters.logins.lock().unwrap_or_else(PoisonError::into_inner);
    println!("{}", load::latency_line("logins", &mut logins));
    if let Some(ground) = &shared.ground {
        for (zone, problem) in ground.problems() {
            counters.error(format!("zone {zone} ground: {problem}"));
        }
    }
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
    /// `--event`: the event is over for the bot.
    EventOver,
}

async fn bot(index: usize, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) -> Outcome {
    let counters = &shared.counters;
    let entered = tokio::select! {
        entered = enter(index, &shared) => entered,
        () = stopped(&mut stop) => return Outcome::Finished,
    };
    let (mut bot, enter, entry, character) = match entered {
        Ok(entered) => entered,
        Err(error) => {
            counters.error(error);
            counters.failed.fetch_add(1, Ordering::Relaxed);
            return Outcome::Failed;
        }
    };
    counters.in_world.fetch_add(1, Ordering::Relaxed);
    let outcome = match play(
        index,
        &shared,
        &mut bot,
        (&enter, &entry, &character),
        &mut stop,
        None,
    )
    .await
    {
        Ok(Ended::EventOver) => {
            // Back from the event: it logs out, and the run ends once every bot is.
            leave(&mut bot, counters).await;
            counters.event_over.fetch_add(1, Ordering::Relaxed);
            return Outcome::Finished;
        }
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
            Ok((mut bot, enter, entry, character)) => {
                if first {
                    counters.in_world.fetch_add(1, Ordering::Relaxed);
                }
                Counters::add(&counters.sessions);
                let deadline = Instant::now() + plan.length;
                let played = play(
                    index,
                    &shared,
                    &mut bot,
                    (&enter, &entry, &character),
                    &mut stop,
                    Some(deadline),
                )
                .await;
                match played {
                    Ok(Ended::Stopped | Ended::EventOver) => {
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
        Ok((mut bot, enter, entry, _)) => {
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
        Bot::connect_from(
            addr,
            &shared.args.host,
            tls,
            load::spread_source(shared.args.spread_offset, index),
        )
        .await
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

/// What a bot plays as: the character's ID and name.
type Character = (CharId, String);

/// One login connection's attempt: logged in, or refused `RateLimited` (the refusal as an error,
/// and the server's `retry_after`).
enum Attempt {
    In(Bot),
    Limited(String, Option<u32>),
}

/// Connects to the login listener and logs in as `name`, registering the account if the server
/// allows it and does not know the name.
async fn log_in(index: usize, shared: &Shared, name: &str) -> Result<Attempt, String> {
    let args = &shared.args;
    let password = shared.password.as_str();
    let mut login = step("login connect", connect(shared, index, args.addr)).await?;
    let hello_ok = step("login hello", login.hello(hello(shared, Role::Login)))
        .await?
        .map_err(|reject| format!("login hello refused: {:?}", reject.reason))?;
    let limited = |login: Bot, refusal: &str, retry_after| {
        login.close(DisconnectReason::Other);
        Ok(Attempt::Limited(refusal.to_owned(), retry_after))
    };
    let asked = Instant::now();
    match step("login", login.login(name, password)).await? {
        Ok(_) => shared.counters.login(asked.elapsed()),
        Err(fail) if fail.reason == LoginFailReason::BadCredentials && hello_ok.registration => {
            let created = step("register", login.create_account(name, password)).await?;
            match created.result {
                CreateAccountReason::Ok => {}
                CreateAccountReason::RateLimited => {
                    return limited(login, "register refused: RateLimited", None);
                }
                result => return Err(format!("register refused: {result:?}")),
            }
            let asked = Instant::now();
            match step("login after register", login.login(name, password)).await? {
                Ok(_) => shared.counters.login(asked.elapsed()),
                Err(fail) if fail.reason == LoginFailReason::RateLimited => {
                    return limited(
                        login,
                        "login refused after register: RateLimited",
                        fail.retry_after,
                    );
                }
                Err(fail) => return Err(format!("login refused after register: {:?}", fail.reason)),
            }
        }
        Err(fail) if fail.reason == LoginFailReason::RateLimited => {
            return limited(login, "login refused: RateLimited", fail.retry_after);
        }
        Err(fail) => return Err(format!("login refused: {:?}", fail.reason)),
    }
    Ok(Attempt::In(login))
}

/// Logs in (registering the account if the server allows it), takes a world ticket, and enters the
/// world with the account's first character, creating one if there is none. A login refused
/// `RateLimited` is tried again on a new connection after [`load::LoginBackoff`]'s wait.
async fn enter(index: usize, shared: &Shared) -> Result<(Bot, EnterWorld, ZoneEntry, Character), String> {
    let args = &shared.args;
    let name = format!("{}{:03}", args.prefix, index + 1);
    let backoff = load::LoginBackoff::default();
    let mut retry = 0;
    let mut login = loop {
        match log_in(index, shared, &name).await? {
            Attempt::In(login) => break login,
            Attempt::Limited(refusal, retry_after) => {
                let Some(wait) = backoff.delay(retry, retry_after) else {
                    return Err(format!("{refusal} (gave up after {retry} retries)"));
                };
                retry += 1;
                Counters::add(&shared.counters.login_retries);
                sleep(wait).await;
            }
        }
    };
    if retry > 0 {
        Counters::add(&shared.counters.retried_bots);
    }
    let ticket = step("select server", login.select_server(args.world)).await?;
    let world_addr = SocketAddr::new(args.addr.ip(), args.world_port.unwrap_or(ticket.port));
    let mut bot = step("world connect", connect(shared, index, world_addr)).await?;
    step("world hello", bot.hello(hello(shared, Role::World)))
        .await?
        .map_err(|reject| format!("world hello refused: {:?}", reject.reason))?;
    let list = step("ticket", bot.ticket(&ticket.ticket)).await?;
    let character = match list.slots.iter().flatten().next() {
        Some(summary) => (summary.id, summary.name.clone()),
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
                (CreateCharacterReason::Ok, Some(summary)) => (summary.id, summary.name),
                (result, _) => return Err(format!("create character refused: {result:?}")),
            }
        }
    };
    let enter = step("select character", bot.select_character(character.0)).await?;
    let entry = step("zone ready", bot.zone_ready(enter.zone)).await?;
    // Bots that walk through gates may log in again in another zone.
    if let Some(zone) = args
        .zone
        .filter(|&zone| zone != enter.zone && args.gates.is_empty())
    {
        return Err(format!("entered zone {}, not zone {zone}", enter.zone));
    }
    Ok((bot, enter, entry, character))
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
    (enter, entry, character): (&EnterWorld, &ZoneEntry, &Character),
    stop: &mut watch::Receiver<bool>,
    deadline: Option<Instant>,
) -> Result<Ended, String> {
    let args = &shared.args;
    let counters = &shared.counters;
    let started = Instant::now();
    // Each session walks its own way.
    let seed = (index as u64 + 1) ^ counters.sessions.load(Ordering::Relaxed) << 20;
    let mut walker = Walker::new(
        index,
        args,
        (Entered::of(enter), &entry.entities),
        seed,
        started.elapsed(),
        shared.ground.clone().map(|ground| ground as Arc<dyn Ground>),
    );
    if let Some(ground) = &shared.ground {
        walker.set_skill_book(ground.skill_book());
        if let Ok(book) = ground.repair_book() {
            walker.set_repair_book(book);
        }
    }
    // The bot's copy of its items, for `--repair`'s prices.
    if let Some(inventory) = &entry.inventory {
        walker.apply(
            args,
            started.elapsed(),
            ServerMessage::Inventory(inventory.clone()),
        );
    }
    for update in &entry.inventory_updates {
        walker.apply(
            args,
            started.elapsed(),
            ServerMessage::InventoryUpdate(update.clone()),
        );
    }
    // The reach and attack interval the server tests strikes with (Q-1753), hp and mana.
    if let Some(stats) = &entry.stats {
        walker.self_stats(stats);
    }
    // Cooldowns and skill points on entering: `--skill-tabs` spends from here.
    for message in &entry.skill_state {
        walker.apply(args, started.elapsed(), message.clone());
    }
    // The bot's party: it enters the roster, and leaves it when the walker goes.
    if let (Some(plan), Some(roster)) = (&args.party, &shared.roster)
        && let Some(party) = Party::new(
            index,
            plan,
            roster.clone(),
            (character.0, &character.1),
            started.elapsed(),
        )
    {
        walker.join_party(party);
    }
    // Party messages that came while the zone loaded (an invitation, say).
    for message in &entry.party_events {
        walker.apply(args, started.elapsed(), message.clone());
    }
    // The other world messages that came while it loaded (a notice, a strike seen).
    for message in &entry.others {
        walker.apply(args, started.elapsed(), message.clone());
    }
    // `--event`: the bot's way through the event (engine #261).
    let mut event = shared.event.as_ref().map(|setup| {
        walker.set_event_run();
        EventState {
            flow: EventFlow::new(
                &setup.plan,
                setup.style,
                &character.1,
                walker.nation,
                started.elapsed(),
            ),
            strikes: 0,
            goals: Goals::new(index, walker.nation, &setup.plan, setup.info.as_ref()),
        }
    });
    let played = play_loop(
        shared,
        bot,
        &mut walker,
        event.as_mut(),
        (started, stop, deadline),
    )
    .await;
    if let Some(event) = event {
        shared
            .records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.flow.record);
    }
    played
}

/// The bot's play until the run stops, the session's time is up or, with `--event`, the event is over for it.
async fn play_loop(
    shared: &Shared,
    bot: &mut Bot,
    walker: &mut Walker,
    mut event: Option<&mut EventState>,
    (started, stop, deadline): (Instant, &mut watch::Receiver<bool>, Option<Instant>),
) -> Result<Ended, String> {
    let args = &shared.args;
    let counters = &shared.counters;
    flush(bot, walker, counters, event.as_deref_mut())?;
    // Start the bots' reports out of step with each other, as real clients are.
    sleep(walker.start_delay()).await;
    let mut timer = interval(walk::REPORT);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = stopped(stop) => return Ok(Ended::Stopped),
            () = until(deadline) => return Ok(Ended::Planned),
            _ = timer.tick() => {
                let now = started.elapsed();
                walker.act(args, now);
                if let Some(event) = event.as_deref_mut() {
                    event.flow.act(now);
                    if event.flow.watch(now, walker.position, event.strikes, walker.dead) {
                        walker.unstick(args, now);
                    }
                }
            }
            message = bot.recv() => {
                let message = message.map_err(|error| failure("in world", error))?;
                let now = started.elapsed();
                let cue = event.as_deref_mut().and_then(|event| {
                    let cue = match &message {
                        ServerMessage::ZoneChange(change) => event
                            .flow
                            .zone_change((walker.zone, walker.position), (change.zone, change.position)),
                        other => event.flow.apply(other, now),
                    };
                    match cue {
                        Some(Cue::EnterRoom | Cue::LeaveRoom) => walker.expect_event_move(),
                        Some(Cue::Hold) => walker.hold(now),
                        _ => {}
                    }
                    cue
                });
                if let Some(change) = walker.apply(args, now, message) {
                    flush(bot, walker, counters, event.as_deref_mut())?;
                    let entry = step("zone change", bot.zone_ready(change.0)).await?;
                    let now = started.elapsed();
                    walker.arrive(args, now, change, &entry.entities);
                    if let Some(event) = event.as_deref_mut() {
                        match cue {
                            Some(Cue::EnterRoom) => {
                                walker.enter_room(args, now, event.goals.clone(), event_area(shared));
                            }
                            Some(Cue::LeaveRoom) => walker.leave_room(args),
                            _ => {}
                        }
                        for spawn in &entry.entities {
                            event.flow.apply(&ServerMessage::EntitySpawn(spawn.clone()), now);
                        }
                        // What the event sent while the zone loaded: the start of play, or the end for the bot.
                        for message in &entry.war_events {
                            if event.flow.apply(message, now) == Some(Cue::Hold) {
                                walker.hold(now);
                            }
                        }
                    }
                    if let Some(stats) = &entry.stats {
                        walker.self_stats(stats);
                    }
                    for update in entry.inventory_updates {
                        walker.apply(args, started.elapsed(), ServerMessage::InventoryUpdate(update));
                    }
                    for message in entry.skill_state {
                        walker.apply(args, started.elapsed(), message);
                    }
                    for message in entry.party_events {
                        walker.apply(args, started.elapsed(), message);
                    }
                    // The other world messages that came while it loaded; a zone change is not among them, it ends
                    // the load.
                    for message in entry.others {
                        if let Some(event) = event.as_deref_mut()
                            && event.flow.apply(&message, now) == Some(Cue::Hold)
                        {
                            walker.hold(now);
                        }
                        walker.apply(args, started.elapsed(), message);
                    }
                }
            }
        }
        flush(bot, walker, counters, event.as_deref_mut())?;
        if event.as_deref().is_some_and(|event| event.flow.stage().over()) {
            return Ok(Ended::EventOver);
        }
    }
}

/// The half side of the walk area in an event room (`--event-area`).
fn event_area(shared: &Shared) -> f32 {
    shared.event.as_ref().map_or(80.0, |setup| setup.plan.area)
}

/// Sends what the walker (and the event flow) queued, logs their events and adds the walker's tally to the shared
/// counts, and to the event's record while in the room.
fn flush(
    bot: &Bot,
    walker: &mut Walker,
    counters: &Counters,
    event: Option<&mut EventState>,
) -> Result<(), String> {
    let mut tally = walker.take_tally();
    for line in std::mem::take(&mut tally.events) {
        println!("load: bot {}: {line}", walker.index + 1);
    }
    let mut queued = Vec::new();
    if let Some(event) = event {
        event.strikes += tally.strikes;
        event.flow.count(
            tally.kills,
            tally.deaths,
            tally.corrections,
            tally.surface_corrections,
        );
        for line in event.flow.take_log() {
            println!("load: bot {}: {line}", walker.index + 1);
        }
        queued = event.flow.take_messages();
    }
    counters.absorb(tally);
    for message in walker.take_messages().into_iter().chain(queued) {
        match bot.send(message) {
            Ok(()) => {}
            Err(BotError::QueueFull) => counters.error("outbound queue full"),
            Err(error) => return Err(failure("in world", error)),
        }
    }
    Ok(())
}
