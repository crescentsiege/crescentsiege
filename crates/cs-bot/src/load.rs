//! The load check's pure parts (`examples/load.rs`, SRV-010): its arguments, the bots' steering,
//! and the readings it takes from the server's tick log and `/proc`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

/// The log target of the server's opt-in per-tick event (`cs_server::zone::tick`, `debug`).
pub const TICK_TARGET: &str = "cs_server::zone::tick";
/// The per-tick event's message. The server's own log names an event's module rather than its
/// target (SET-073), so its tick lines are found by the message.
const TICK_MESSAGE: &str = " zone tick ";

/// Where the bots' password comes from. Never a literal on the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordSource {
    /// The value of this environment variable.
    Env(String),
    /// The first line of this file.
    File(PathBuf),
}

/// A rectangle on x and z in world metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl Area {
    /// The rectangle with these corners, in any order.
    pub fn new(a: [f32; 2], b: [f32; 2]) -> Self {
        Self {
            min: [a[0].min(b[0]), a[1].min(b[1])],
            max: [a[0].max(b[0]), a[1].max(b[1])],
        }
    }

    /// The square of half side `radius` around `centre` (x, y, z).
    pub fn around(centre: [f32; 3], radius: f32) -> Self {
        Self::new(
            [centre[0] - radius, centre[2] - radius],
            [centre[0] + radius, centre[2] + radius],
        )
    }

    pub fn contains(&self, point: [f32; 3]) -> bool {
        (self.min[0]..=self.max[0]).contains(&point[0]) && (self.min[1]..=self.max[1]).contains(&point[2])
    }

    /// The middle of the area at height `y`.
    pub fn centre(&self, y: f32) -> [f32; 3] {
        [
            (self.min[0] + self.max[0]) / 2.0,
            y,
            (self.min[1] + self.max[1]) / 2.0,
        ]
    }

    /// A uniformly random point of the area at height `y`.
    pub fn random_point(&self, rng: &mut Rng, y: f32) -> [f32; 3] {
        let x = self.min[0] + (self.max[0] - self.min[0]) * rng.unit();
        let z = self.min[1] + (self.max[1] - self.min[1]) * rng.unit();
        [x, y, z]
    }
}

/// Small deterministic generator for waypoints (xorshift64*), seeded per bot.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        // Zero is xorshift's fixed point.
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value in [0, 1).
    pub fn unit(&mut self) -> f32 {
        // 24 bits fill an f32 mantissa exactly.
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Horizontal distance on x and z.
pub fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// Heading from `from` towards `to`, in radians about the vertical axis (0 faces +z).
pub fn heading(from: [f32; 3], to: [f32; 3]) -> f32 {
    (to[0] - from[0]).atan2(to[2] - from[2])
}

/// One step of at most `max` metres from `from` towards `to` on x and z, keeping `from`'s height.
/// Returns the new point and whether it reached `to`.
pub fn step_toward(from: [f32; 3], to: [f32; 3], max: f32) -> ([f32; 3], bool) {
    let left = distance(from, to);
    if left <= max {
        return ([to[0], from[1], to[2]], true);
    }
    let scale = max / left;
    (
        [
            from[0] + (to[0] - from[0]) * scale,
            from[1],
            from[2] + (to[2] - from[2]) * scale,
        ],
        false,
    )
}

/// The candidate nearest to `from`, with its distance.
pub fn nearest<K: Copy>(
    from: [f32; 3],
    candidates: impl IntoIterator<Item = (K, [f32; 3])>,
) -> Option<(K, f32)> {
    candidates
        .into_iter()
        .map(|(key, at)| (key, distance(from, at)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// `mean` scaled by a uniform factor in [0.5, 1.5), so bots that share a setting drift out of
/// step with each other.
pub fn jitter(rng: &mut Rng, mean: Duration) -> Duration {
    mean.mul_f64(0.5 + f64::from(rng.unit()))
}

/// How a soak session ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// `Logout`, then wait for the server to close the connection.
    Logout,
    /// Close the connection with no `Logout`, as a client that loses its link or is killed.
    Drop,
}

/// One session of a soak bot: its time in the world, how it leaves and the pause before it logs in
/// again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionPlan {
    pub length: Duration,
    pub end: SessionEnd,
    pub pause: Duration,
}

/// The soak cycle (`--cycle`): bots log in, play, leave and come back until the run ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cycle {
    /// Mean time in the world per session.
    pub session: Duration,
    /// Mean time logged out between sessions.
    pub pause: Duration,
    /// Share of sessions that end by dropping the connection instead of logging out.
    pub drop_chance: f32,
}

impl Cycle {
    /// The next session, each time jittered around its mean.
    pub fn plan(&self, rng: &mut Rng) -> SessionPlan {
        let length = jitter(rng, self.session);
        let end = if rng.unit() < self.drop_chance {
            SessionEnd::Drop
        } else {
            SessionEnd::Logout
        };
        SessionPlan {
            length,
            end,
            pause: jitter(rng, self.pause),
        }
    }
}

/// One reading of the per-tick event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickSample {
    pub zone: u16,
    pub micros: u64,
    pub budget_micros: Option<u64>,
}

/// The value of `name=value` in a formatted log line.
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|token| {
        let (key, value) = token.split_once('=')?;
        (key == name).then_some(value.trim_matches(|c| c == '"' || c == ','))
    })
}

/// Reads a per-tick event from a server log line; `None` for any other line.
pub fn parse_tick_line(line: &str) -> Option<TickSample> {
    if !line.contains(TICK_TARGET) && !line.contains(TICK_MESSAGE) {
        return None;
    }
    Some(TickSample {
        zone: field(line, "zone")?.parse().ok()?,
        micros: field(line, "micros")?.parse().ok()?,
        budget_micros: field(line, "budget_micros").and_then(|value| value.parse().ok()),
    })
}

/// Distribution of a set of readings, by the nearest-rank method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub count: usize,
    pub mean: u64,
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
    pub max: u64,
}

/// The nearest-rank `percent` percentile of sorted `values`.
fn rank(sorted: &[u64], percent: u64) -> u64 {
    let count = sorted.len() as u64;
    let index = (percent * count).div_ceil(100).saturating_sub(1);
    usize::try_from(index)
        .ok()
        .and_then(|index| sorted.get(index))
        .copied()
        .unwrap_or_default()
}

/// Summarises `values` (sorting them); `None` when there are none.
pub fn summarize(values: &mut [u64]) -> Option<Summary> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let total: u128 = values.iter().map(|&value| u128::from(value)).sum();
    let mean = u64::try_from(total / values.len() as u128).unwrap_or(u64::MAX);
    Some(Summary {
        count: values.len(),
        mean,
        p50: rank(values, 50),
        p95: rank(values, 95),
        p99: rank(values, 99),
        max: values.last().copied().unwrap_or_default(),
    })
}

/// The report line for a set of latencies in microseconds: how many there are and their nearest-rank
/// percentiles in milliseconds, as `<label>: <count> timed, p50 … ms p95 … ms p99 … ms max … ms
/// mean … ms`, or `<label>: none timed`.
pub fn latency_line(label: &str, micros: &mut [u64]) -> String {
    let ms = |micros: u64| micros as f64 / 1000.0;
    match summarize(micros) {
        None => format!("{label}: none timed"),
        Some(summary) => format!(
            "{label}: {} timed, p50 {:.1} ms p95 {:.1} ms p99 {:.1} ms max {:.1} ms mean {:.1} ms",
            summary.count,
            ms(summary.p50),
            ms(summary.p95),
            ms(summary.p99),
            ms(summary.max),
            ms(summary.mean)
        ),
    }
}

/// Per-zone tick summaries of the tick lines in `log`, with each zone's budget as logged.
pub fn tick_summaries(log: &str) -> BTreeMap<u16, (Summary, Option<u64>)> {
    let mut zones: BTreeMap<u16, (Vec<u64>, Option<u64>)> = BTreeMap::new();
    for sample in log.lines().filter_map(parse_tick_line) {
        let entry = zones.entry(sample.zone).or_default();
        entry.0.push(sample.micros);
        entry.1 = sample.budget_micros.or(entry.1);
    }
    zones
        .into_iter()
        .filter_map(|(zone, (mut values, budget))| Some((zone, (summarize(&mut values)?, budget))))
        .collect()
}

/// Groups the `WARN` and `ERROR` lines of `log` by level, target and message (fields dropped), with
/// their counts.
pub fn warnings(log: &str) -> BTreeMap<String, u64> {
    let mut groups = BTreeMap::new();
    for line in log.lines() {
        let mut tokens = line.split_whitespace();
        let Some(level) = tokens.find(|&token| token == "WARN" || token == "ERROR") else {
            continue;
        };
        let message: Vec<&str> = tokens.filter(|token| !token.contains('=')).collect();
        *groups
            .entry(format!("{level} {}", message.join(" ")))
            .or_default() += 1;
    }
    groups
}

/// `VmRSS` and `VmHWM` of a process, from `/proc/<pid>/status`, in KiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    pub rss_kib: u64,
    pub hwm_kib: u64,
}

pub fn parse_status(status: &str) -> Option<Memory> {
    let value = |name: &str| {
        status.lines().find_map(|line| {
            let rest = line.strip_prefix(name)?.strip_prefix(':')?;
            rest.split_whitespace().next()?.parse::<u64>().ok()
        })
    };
    Some(Memory {
        rss_kib: value("VmRSS")?,
        hwm_kib: value("VmHWM")?,
    })
}

/// User plus system CPU time of a process in clock ticks, from `/proc/<pid>/stat`.
pub fn parse_cpu_ticks(stat: &str) -> Option<u64> {
    // The command name may hold spaces and parentheses; the fields after it start at the third.
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    Some(user + system)
}

/// One reading of the server process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessSample {
    /// Time since the first sample of the run.
    pub at: Duration,
    pub memory: Memory,
    pub cpu_ticks: u64,
}

/// Resource use over a span of samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    /// Mean `VmRSS` over the span.
    pub rss_mean_kib: u64,
    /// Largest `VmRSS` seen in the span.
    pub rss_max_kib: u64,
    /// `VmHWM` at the end of the span: the process's peak so far.
    pub hwm_kib: u64,
    /// CPU time over wall time, in percent of one core.
    pub cpu_percent: f64,
}

pub fn usage(samples: &[ProcessSample], ticks_per_second: u64) -> Option<Usage> {
    let (first, last) = (samples.first()?, samples.last()?);
    let count = samples.len() as u64;
    let rss_mean_kib = samples.iter().map(|sample| sample.memory.rss_kib).sum::<u64>() / count;
    let rss_max_kib = samples.iter().map(|sample| sample.memory.rss_kib).max()?;
    let wall = last.at.saturating_sub(first.at).as_secs_f64();
    let cpu = last.cpu_ticks.saturating_sub(first.cpu_ticks) as f64 / ticks_per_second.max(1) as f64;
    Some(Usage {
        rss_mean_kib,
        rss_max_kib,
        hwm_kib: last.memory.hwm_kib,
        cpu_percent: if wall > 0.0 { cpu / wall * 100.0 } else { 0.0 },
    })
}

/// A duration such as `300`, `300s`, `5m`, `1h` or `250ms`.
pub fn parse_duration(text: &str) -> Option<Duration> {
    let (number, unit) = match text.find(|c: char| !c.is_ascii_digit() && c != '.') {
        Some(split) => text.split_at(split),
        None => (text, "s"),
    };
    let value: f64 = number.parse().ok()?;
    let seconds = match unit {
        "ms" => value / 1000.0,
        "s" => value,
        "m" => value * 60.0,
        "h" => value * 3600.0,
        _ => return None,
    };
    Duration::try_from_secs_f64(seconds).ok()
}

/// The load check's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadArgs {
    /// The login listener. Required: there is no default address.
    pub addr: SocketAddr,
    /// The world listener's port, instead of the one in the world ticket. The world is always
    /// reached at `addr`'s IP address.
    pub world_port: Option<u16>,
    /// TLS server name.
    pub host: String,
    /// The realm's base64 SHA-256 SPKI pins.
    pub pins: Vec<String>,
    /// Realm ID sent in `Hello`.
    pub realm: String,
    pub world: u16,
    pub bots: usize,
    /// The measured span, from when every bot has entered the world or failed.
    pub duration: Duration,
    /// The zone the bots must be in. `None` takes whatever zone they enter.
    pub zone: Option<u16>,
    /// Where bots walk. `None` is the square of `radius` around each bot's entry point.
    pub area: Option<Area>,
    pub radius: f32,
    pub prefix: String,
    pub password: PasswordSource,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub appearance: Vec<u16>,
    pub stats: Vec<(u16, u16)>,
    /// Metres per second the bots run at (`move.run_speed` is 4.5 by default, INP-071).
    pub speed: f32,
    /// Distance from a target at which bots stop and strike.
    pub reach: f32,
    pub skill: Option<u32>,
    pub skill_interval: Duration,
    /// Delay between bot starts.
    pub ramp: Duration,
    /// Spread bots over loopback source addresses (127.1.x.y), one per bot, so per-address limits
    /// count each bot alone. Only for a loopback IPv4 `addr`.
    pub spread_sources: bool,
    pub server_pid: Option<u32>,
    pub server_log: Option<PathBuf>,
    /// How long to sample the idle server before the bots start.
    pub idle: Duration,
    pub sample_interval: Duration,
    /// Bots that may fail or disconnect before the tool exits non-zero.
    pub max_failures: usize,
    /// The soak cycle; `None` keeps every bot in the world for the whole run.
    pub cycle: Option<Cycle>,
    /// Mean time between a bot's chat lines (`Say`); `None` sends none.
    pub chat: Option<Duration>,
    /// Mean time between a bot's trade requests to the nearest player; `None` asks for none.
    pub trade: Option<Duration>,
    /// Mean time a bot stays in a zone before it walks into that zone's gate; `None` never.
    pub travel: Option<Duration>,
    /// Per zone, the rectangle a bot walks into to change zone (a warp trigger of the realm).
    pub gates: BTreeMap<u16, Area>,
    /// Per zone, where bots walk, instead of `area`.
    pub zone_areas: BTreeMap<u16, Area>,
    /// After the run, log in one more bot and count what its zone holds.
    pub census: bool,
}

impl LoadArgs {
    /// Where a bot walks in `zone`, entered at `entry`.
    pub fn area_in(&self, zone: u16, entry: [f32; 3]) -> Area {
        self.zone_areas
            .get(&zone)
            .copied()
            .or(self.area)
            .unwrap_or_else(|| Area::around(entry, self.radius))
    }
}

/// What the tool was asked to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Run(Box<LoadArgs>),
    /// Summarise the tick lines and warnings of an existing server log.
    Ticks(PathBuf),
    Help,
}

pub const USAGE: &str = "\
usage: load --addr <ip:port> --realm <id> --pin <base64> [options]
       load ticks <server log>

  --addr <ip:port>        login listener (required, no default)
  --realm <id>            realm ID sent in Hello (required)
  --pin <base64>          SPKI pin of the realm certificate (required, repeatable)
  --host <name>           TLS server name [localhost]
  --world <id>            world ID [1]
  --world-port <port>     world port instead of the ticket's
  --bots <n>              bot count [50]
  --duration <time>       measured span once all bots are in [5m]
  --zone <id>             zone the bots must enter (others count as errors)
  --area <x1,z1,x2,z2>    walk area [square of --radius around the entry point]
  --radius <m>            half side of the default walk area [20]
  --prefix <name>         account and character name prefix [load]
  --password-env <var>    environment variable holding the password [CS_LOAD_PASSWORD]
  --password-file <path>  file whose first line is the password
  --nation <n> --race <n> --class <n>   character creation [1, 1, 1]
  --appearance <a,b,..>   creation appearance [0,0]
  --stats <id:pts,..>     creation stat points [none]
  --speed <m/s>           running speed [4.5]
  --reach <m>             strike distance [2.5]
  --skill <id>            also cast this skill at the target
  --skill-interval <time> time between casts [5s]
  --ramp <time>           delay between bot starts [100ms]
  --no-spread             connect every bot from the default source address
  --server-pid <pid>      sample this process's memory and CPU
  --server-log <path>     the server's log, read for tick lines and warnings
  --idle <time>           idle sampling before the bots start [20s]
  --sample-interval <t>   process sampling interval [2s]
  --max-failures <n>      bots that may fail before exiting non-zero [0]

Soak (bots keep leaving and coming back):
  --cycle                 log out or drop after each session and log in again
  --session <time>        mean time in the world per session [5m]
  --pause <time>          mean time logged out between sessions [20s]
  --drop-chance <0..1>    share of sessions that drop the connection [0.2]
  --chat <time>           mean time between chat lines [none]
  --trade <time>          mean time between trade requests [none]
  --travel <time>         mean time in a zone before walking into its gate [none]
  --gate <zone:x1,z1,x2,z2>       a zone's gate rectangle (repeatable)
  --zone-area <zone:x1,z1,x2,z2>  a zone's walk area (repeatable)
  --census                after the run, count the zone's players and monsters

Times take ms, s, m or h (default s); every soak time is jittered by up to half.";

fn number<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{name}: not a valid number: {value}"))
}

/// `x1,z1,x2,z2`.
fn area(name: &str, value: &str) -> Result<Area, String> {
    match list::<f32>(name, value)?.as_slice() {
        &[x1, z1, x2, z2] => Ok(Area::new([x1, z1], [x2, z2])),
        _ => Err(format!("{name}: expected x1,z1,x2,z2: {value}")),
    }
}

/// `zone:x1,z1,x2,z2`.
fn zone_area(name: &str, value: &str) -> Result<(u16, Area), String> {
    let (zone, rect) = value
        .split_once(':')
        .ok_or_else(|| format!("{name}: expected zone:x1,z1,x2,z2: {value}"))?;
    Ok((number(name, zone)?, area(name, rect)?))
}

fn list<T: std::str::FromStr>(name: &str, value: &str) -> Result<Vec<T>, String> {
    value
        .split(',')
        .filter(|part| !part.is_empty())
        .map(|part| number(name, part.trim()))
        .collect()
}

/// Parses the tool's arguments (without the program name).
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut addr = None;
    let mut realm = None;
    let mut pins = Vec::new();
    let mut parsed = LoadArgs {
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        world_port: None,
        host: "localhost".to_owned(),
        pins: Vec::new(),
        realm: String::new(),
        world: 1,
        bots: 50,
        duration: Duration::from_secs(300),
        zone: None,
        area: None,
        radius: 20.0,
        prefix: "load".to_owned(),
        password: PasswordSource::Env("CS_LOAD_PASSWORD".to_owned()),
        nation: 1,
        race: 1,
        class: 1,
        appearance: vec![0, 0],
        stats: Vec::new(),
        speed: 4.5,
        reach: 2.5,
        skill: None,
        skill_interval: Duration::from_secs(5),
        ramp: Duration::from_millis(100),
        spread_sources: true,
        server_pid: None,
        server_log: None,
        idle: Duration::from_secs(20),
        sample_interval: Duration::from_secs(2),
        max_failures: 0,
        cycle: None,
        chat: None,
        trade: None,
        travel: None,
        gates: BTreeMap::new(),
        zone_areas: BTreeMap::new(),
        census: false,
    };
    let mut cycle = false;
    let mut soak = Cycle {
        session: Duration::from_secs(300),
        pause: Duration::from_secs(20),
        drop_chance: 0.2,
    };
    let mut first = true;
    while let Some(arg) = args.next() {
        if first && arg == "ticks" {
            let log = args.next().ok_or("ticks: missing the log path")?;
            return Ok(Command::Ticks(PathBuf::from(log)));
        }
        first = false;
        if matches!(arg.as_str(), "-h" | "--help") {
            return Ok(Command::Help);
        }
        match arg.as_str() {
            "--no-spread" => parsed.spread_sources = false,
            "--cycle" => cycle = true,
            "--census" => parsed.census = true,
            _ => {}
        }
        if matches!(arg.as_str(), "--no-spread" | "--cycle" | "--census") {
            continue;
        }
        let value = args.next().ok_or_else(|| format!("{arg}: missing value"))?;
        let time =
            |value: &str| parse_duration(value).ok_or_else(|| format!("{arg}: not a duration: {value}"));
        match arg.as_str() {
            "--addr" => {
                addr = Some(
                    value
                        .parse::<SocketAddr>()
                        .map_err(|_| format!("--addr: not ip:port: {value}"))?,
                )
            }
            "--realm" => realm = Some(value),
            "--pin" => pins.push(value),
            "--host" => parsed.host = value,
            "--world" => parsed.world = number(&arg, &value)?,
            "--world-port" => parsed.world_port = Some(number(&arg, &value)?),
            "--bots" => parsed.bots = number(&arg, &value)?,
            "--duration" => parsed.duration = time(&value)?,
            "--zone" => parsed.zone = Some(number(&arg, &value)?),
            "--area" => parsed.area = Some(area(&arg, &value)?),
            "--radius" => parsed.radius = number(&arg, &value)?,
            "--prefix" => parsed.prefix = value,
            "--password-env" => parsed.password = PasswordSource::Env(value),
            "--password-file" => parsed.password = PasswordSource::File(PathBuf::from(value)),
            "--nation" => parsed.nation = number(&arg, &value)?,
            "--race" => parsed.race = number(&arg, &value)?,
            "--class" => parsed.class = number(&arg, &value)?,
            "--appearance" => parsed.appearance = list(&arg, &value)?,
            "--stats" => {
                parsed.stats = value
                    .split(',')
                    .filter(|part| !part.is_empty())
                    .map(|part| {
                        let (id, points) = part
                            .split_once(':')
                            .ok_or_else(|| format!("--stats: expected id:points: {part}"))?;
                        Ok((number(&arg, id)?, number(&arg, points)?))
                    })
                    .collect::<Result<_, String>>()?;
            }
            "--speed" => parsed.speed = number(&arg, &value)?,
            "--reach" => parsed.reach = number(&arg, &value)?,
            "--skill" => parsed.skill = Some(number(&arg, &value)?),
            "--skill-interval" => parsed.skill_interval = time(&value)?,
            "--ramp" => parsed.ramp = time(&value)?,
            "--server-pid" => parsed.server_pid = Some(number(&arg, &value)?),
            "--server-log" => parsed.server_log = Some(PathBuf::from(value)),
            "--idle" => parsed.idle = time(&value)?,
            "--sample-interval" => parsed.sample_interval = time(&value)?,
            "--max-failures" => parsed.max_failures = number(&arg, &value)?,
            "--session" => soak.session = time(&value)?,
            "--pause" => soak.pause = time(&value)?,
            "--drop-chance" => soak.drop_chance = number(&arg, &value)?,
            "--chat" => parsed.chat = Some(time(&value)?),
            "--trade" => parsed.trade = Some(time(&value)?),
            "--travel" => parsed.travel = Some(time(&value)?),
            "--gate" => {
                let (zone, rect) = zone_area(&arg, &value)?;
                parsed.gates.insert(zone, rect);
            }
            "--zone-area" => {
                let (zone, rect) = zone_area(&arg, &value)?;
                parsed.zone_areas.insert(zone, rect);
            }
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    parsed.addr = addr.ok_or("--addr is required: there is no default address")?;
    parsed.realm = realm.ok_or("--realm is required")?;
    if pins.is_empty() {
        return Err("--pin is required".to_owned());
    }
    parsed.pins = pins;
    if parsed.bots == 0 {
        return Err("--bots must be at least 1".to_owned());
    }
    if !(parsed.speed > 0.0 && parsed.reach > 0.0 && parsed.radius > 0.0) {
        return Err("--speed, --reach and --radius must be positive".to_owned());
    }
    if !(0.0..=1.0).contains(&soak.drop_chance) {
        return Err("--drop-chance must be between 0 and 1".to_owned());
    }
    if soak.session.is_zero() {
        return Err("--session must be longer than zero".to_owned());
    }
    if parsed.travel.is_some() && parsed.gates.is_empty() {
        return Err("--travel needs at least one --gate".to_owned());
    }
    if [parsed.chat, parsed.trade, parsed.travel]
        .iter()
        .flatten()
        .any(Duration::is_zero)
    {
        return Err("--chat, --trade and --travel must be longer than zero".to_owned());
    }
    parsed.cycle = cycle.then_some(soak);
    parsed.spread_sources &= matches!(parsed.addr, SocketAddr::V4(v4) if v4.ip().is_loopback());
    Ok(Command::Run(Box::new(parsed)))
}

/// The loopback source address of bot `index` when spreading: 127.1.0.1 onwards, skipping the
/// .0 and .255 host bytes.
pub fn spread_source(index: usize) -> SocketAddr {
    let index = index % (254 * 256);
    let high = u8::try_from(index / 254).unwrap_or_default();
    let low = u8::try_from(index % 254 + 1).unwrap_or(1);
    SocketAddr::from(([127, 1, high, low], 0))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

    use super::*;

    fn args(line: &str) -> Result<Command, String> {
        parse_args(line.split_whitespace().map(str::to_owned))
    }

    fn run(line: &str) -> LoadArgs {
        match args(line).unwrap() {
            Command::Run(parsed) => *parsed,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn srv_010_load_args_require_an_explicit_address_and_default_to_fifty_bots_for_five_minutes() {
        let error = args("--realm synthetic --pin AAAA").unwrap_err();
        assert!(error.contains("--addr is required"), "{error}");
        assert!(args("--addr 127.0.0.1:15100 --pin AAAA").is_err());
        assert!(args("--addr 127.0.0.1:15100 --realm r").is_err());
        assert!(args("--addr localhost --realm r --pin AAAA").is_err());

        let parsed = run("--addr 127.0.0.1:15100 --realm synthetic --pin AAAA");
        assert_eq!(parsed.addr, SocketAddr::from(([127, 0, 0, 1], 15100)));
        assert_eq!((parsed.bots, parsed.duration), (50, Duration::from_secs(300)));
        assert_eq!(parsed.password, PasswordSource::Env("CS_LOAD_PASSWORD".into()));
        assert!(parsed.spread_sources);
        assert_eq!(parsed.zone, None);

        let parsed = run(
            "--addr 192.0.2.7:15100 --realm r --pin A --pin B --bots 200 --duration 2m --zone 3 \
             --area 10,40,30,20 --password-file pw.txt --stats 1:5,2:0 --appearance 3,4 --skill 9 \
             --ramp 50ms --server-pid 77 --idle 0 --max-failures 2",
        );
        assert_eq!(parsed.pins, ["A", "B"]);
        assert_eq!((parsed.bots, parsed.duration), (200, Duration::from_secs(120)));
        assert_eq!(parsed.zone, Some(3));
        assert_eq!(parsed.area, Some(Area::new([10.0, 20.0], [30.0, 40.0])));
        assert_eq!(parsed.password, PasswordSource::File("pw.txt".into()));
        assert_eq!(parsed.stats, [(1, 5), (2, 0)]);
        assert_eq!(parsed.appearance, [3, 4]);
        assert_eq!(parsed.skill, Some(9));
        assert_eq!(parsed.ramp, Duration::from_millis(50));
        assert_eq!(
            (parsed.server_pid, parsed.idle, parsed.max_failures),
            (Some(77), Duration::ZERO, 2)
        );
        // Spreading over loopback sources only applies to a loopback target.
        assert!(!parsed.spread_sources);
        assert!(!run("--addr 127.0.0.1:1 --realm r --pin A --no-spread").spread_sources);

        assert_eq!(
            args("ticks server.log").unwrap(),
            Command::Ticks("server.log".into())
        );
        assert_eq!(args("--help").unwrap(), Command::Help);
        assert!(args("--addr 127.0.0.1:1 --realm r --pin A --bots 0").is_err());
        assert!(args("--addr 127.0.0.1:1 --realm r --pin A --area 1,2,3").is_err());
        assert!(args("--addr 127.0.0.1:1 --realm r --pin A --bogus 1").is_err());
        assert!(args("--addr 127.0.0.1:1 --realm r --pin A --duration 5x").is_err());
    }

    #[test]
    fn srv_010_soak_args_set_the_cycle_gates_and_per_zone_areas() {
        let parsed = run("--addr 127.0.0.1:15100 --realm r --pin A");
        assert_eq!(parsed.cycle, None);
        assert_eq!((parsed.chat, parsed.trade, parsed.travel), (None, None, None));
        assert!(parsed.gates.is_empty() && !parsed.census);

        let parsed = run("--addr 127.0.0.1:15100 --realm r --pin A --cycle --census");
        assert_eq!(
            parsed.cycle,
            Some(Cycle {
                session: Duration::from_secs(300),
                pause: Duration::from_secs(20),
                drop_chance: 0.2
            })
        );
        assert!(parsed.census);

        let parsed = run(
            "--addr 127.0.0.1:15100 --realm r --pin A --cycle --session 90s --pause 5s --drop-chance 0.5 \
             --chat 30s --trade 2m --travel 1m --gate 1:80,50,76,46 --gate 2:2,2,5,5 \
             --zone-area 2:8,8,28,28 --area 24,24,72,72",
        );
        let cycle = parsed.cycle.unwrap();
        assert_eq!(
            (cycle.session, cycle.pause, cycle.drop_chance),
            (Duration::from_secs(90), Duration::from_secs(5), 0.5)
        );
        assert_eq!(
            (parsed.chat, parsed.trade, parsed.travel),
            (
                Some(Duration::from_secs(30)),
                Some(Duration::from_secs(120)),
                Some(Duration::from_secs(60))
            )
        );
        assert_eq!(parsed.gates[&1], Area::new([76.0, 46.0], [80.0, 50.0]));
        assert_eq!(parsed.gates[&1].centre(0.5), [78.0, 0.5, 48.0]);
        assert_eq!(parsed.gates[&2], Area::new([2.0, 2.0], [5.0, 5.0]));
        // Zone 2 walks its own area, zone 1 the general one, and a zone with neither the square
        // around its entry point.
        assert_eq!(parsed.area_in(2, [0.0; 3]), Area::new([8.0, 8.0], [28.0, 28.0]));
        assert_eq!(parsed.area_in(1, [0.0; 3]), Area::new([24.0, 24.0], [72.0, 72.0]));
        let plain = run("--addr 127.0.0.1:1 --realm r --pin A --radius 5");
        assert_eq!(
            plain.area_in(3, [10.0, 0.0, 10.0]),
            Area::new([5.0, 5.0], [15.0, 15.0])
        );

        for bad in [
            "--drop-chance 1.5",
            "--drop-chance NaN",
            "--session 0",
            "--travel 1m",
            "--chat 0",
            "--gate 1,2,3,4",
            "--gate x:1,2,3,4",
            "--zone-area 2:1,2,3",
        ] {
            assert!(
                args(&format!("--addr 127.0.0.1:1 --realm r --pin A --cycle {bad}")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn srv_010_soak_sessions_jitter_around_their_means_and_some_drop() {
        let mut rng = Rng::new(3);
        let mean = Duration::from_secs(60);
        let draws: Vec<Duration> = (0..1000).map(|_| jitter(&mut rng, mean)).collect();
        assert!(draws.iter().all(|&draw| draw >= mean / 2 && draw < mean * 3 / 2));
        // Spread over the range, so bots that share a setting drift apart.
        assert!(draws.iter().any(|&draw| draw < Duration::from_secs(40)));
        assert!(draws.iter().any(|&draw| draw > Duration::from_secs(80)));
        let average = draws.iter().sum::<Duration>() / 1000;
        assert!(average > Duration::from_secs(57) && average < Duration::from_secs(63));

        let cycle = Cycle {
            session: Duration::from_secs(300),
            pause: Duration::from_secs(20),
            drop_chance: 0.25,
        };
        let plans: Vec<SessionPlan> = (0..1000).map(|_| cycle.plan(&mut rng)).collect();
        let drops = plans.iter().filter(|plan| plan.end == SessionEnd::Drop).count();
        assert!((200..300).contains(&drops), "{drops}");
        assert!(plans.iter().all(|plan| {
            plan.length >= Duration::from_secs(150)
                && plan.length < Duration::from_secs(450)
                && plan.pause >= Duration::from_secs(10)
                && plan.pause < Duration::from_secs(30)
        }));
        let never = Cycle {
            drop_chance: 0.0,
            ..cycle
        };
        assert!((0..100).all(|_| never.plan(&mut rng).end == SessionEnd::Logout));
        let always = Cycle {
            drop_chance: 1.0,
            ..cycle
        };
        assert!((0..100).all(|_| always.plan(&mut rng).end == SessionEnd::Drop));
    }

    #[test]
    fn srv_010_durations_take_units() {
        assert_eq!(parse_duration("300"), Some(Duration::from_secs(300)));
        assert_eq!(parse_duration("2m"), Some(Duration::from_secs(120)));
        assert_eq!(parse_duration("1.5s"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_duration("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(parse_duration("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_duration("m"), None);
        assert_eq!(parse_duration("-1s"), None);
    }

    #[test]
    fn srv_010_bots_step_at_their_speed_inside_the_area_and_pick_the_nearest_target() {
        let (point, arrived) = step_toward([0.0, 1.0, 0.0], [3.0, 5.0, 4.0], 1.0);
        assert!(!arrived);
        assert!((point[0] - 0.6).abs() < 1e-6 && (point[2] - 0.8).abs() < 1e-6);
        assert_eq!(point[1], 1.0);
        assert_eq!(step_toward(point, [3.0, 5.0, 4.0], 10.0), ([3.0, 1.0, 4.0], true));
        assert!((heading([0.0; 3], [0.0, 0.0, 1.0])).abs() < 1e-6);
        assert!((heading([0.0; 3], [1.0, 0.0, 0.0]) - std::f32::consts::FRAC_PI_2).abs() < 1e-6);

        let area = Area::around([50.0, 0.0, 50.0], 10.0);
        assert_eq!(area, Area::new([60.0, 60.0], [40.0, 40.0]));
        let mut rng = Rng::new(7);
        let points: Vec<_> = (0..1000).map(|_| area.random_point(&mut rng, 2.0)).collect();
        assert!(
            points
                .iter()
                .all(|&point| area.contains(point) && point[1] == 2.0)
        );
        // The points cover the area, not one corner.
        assert!(points.iter().any(|point| point[0] < 45.0) && points.iter().any(|point| point[0] > 55.0));
        assert_ne!(Rng::new(1).next_u64(), Rng::new(2).next_u64());
        assert_ne!(Rng::new(0).next_u64(), 0);

        let monsters = [
            (1u32, [10.0, 0.0, 0.0]),
            (2, [3.0, 0.0, 4.0]),
            (3, [-6.0, 0.0, 0.0]),
        ];
        assert_eq!(nearest([0.0; 3], monsters), Some((2, 5.0)));
        assert_eq!(nearest::<u32>([0.0; 3], []), None);
    }

    const LOG: &str = "\
2026-12-09T08:00:00.000001Z  INFO cs_server::ops::status: status connections=3
2026-12-09T08:00:00.050000Z DEBUG cs_server::zone::tick: zone tick world=1 zone=1 tick=10 micros=1200 budget_micros=50000
2026-12-09T08:00:00.050100Z DEBUG cs_server::zone::tick: zone tick world=1 zone=2 tick=10 micros=90 budget_micros=50000
2026-12-09T08:00:00.100000Z DEBUG cs_server::zone::tick: zone tick world=1 zone=1 tick=11 micros=800 budget_micros=50000
2026-12-09T08:00:00.120000Z  WARN cs_server::world: character save retried character=5 attempt=2
2026-12-09T08:00:00.130000Z  WARN cs_server::world: character save retried character=6 attempt=1
2026-12-09T08:00:00.140000Z ERROR cs_server::net: listener failed error=\"boom\"
2026-12-09T08:00:00.150000Z DEBUG cs_server::zone::tick: zone tick world=1 zone=1 tick=12 micros=5000 budget_micros=50000
";

    #[test]
    fn srv_010_tick_lines_give_per_zone_percentiles_and_warnings_are_grouped() {
        assert_eq!(
            parse_tick_line(LOG.lines().nth(1).unwrap()),
            Some(TickSample {
                zone: 1,
                micros: 1200,
                budget_micros: Some(50_000)
            })
        );
        assert_eq!(parse_tick_line(LOG.lines().next().unwrap()), None);
        // The session file format puts fields after the message too.
        assert_eq!(
            parse_tick_line("08:00:00.1 DEBUG [cs-zone] cs_server::zone::tick: zone tick zone=4 micros=7"),
            Some(TickSample {
                zone: 4,
                micros: 7,
                budget_micros: None
            })
        );

        // The server's own log (SET-073) names the event's module, not its target.
        assert_eq!(
            parse_tick_line(
                "2026-12-09T20:07:21.844Z DEBUG cs_server::zone::simulation zone tick world=1 zone=2 \
                 tick=3912 micros=343 budget_micros=50000"
            ),
            Some(TickSample {
                zone: 2,
                micros: 343,
                budget_micros: Some(50_000)
            })
        );
        assert_eq!(
            parse_tick_line(
                "2026-12-09T20:07:21.848Z INFO cs_server::zone::ground npc drop: bundle zone=2 victim=47"
            ),
            None
        );

        let zones = tick_summaries(LOG);
        assert_eq!(zones.len(), 2);
        let (one, budget) = zones[&1];
        assert_eq!(budget, Some(50_000));
        assert_eq!(
            (one.count, one.p50, one.p99, one.max, one.mean),
            (3, 1200, 5000, 5000, 2333)
        );
        assert_eq!(zones[&2].0.max, 90);

        let groups = warnings(LOG);
        assert_eq!(groups.len(), 2, "{groups:?}");
        assert_eq!(groups["WARN cs_server::world: character save retried"], 2);
        assert_eq!(groups["ERROR cs_server::net: listener failed"], 1);
    }

    #[test]
    fn srv_010_percentiles_use_the_nearest_rank() {
        let mut values: Vec<u64> = (1..=100).rev().collect();
        let summary = summarize(&mut values).unwrap();
        assert_eq!(
            (
                summary.count,
                summary.p50,
                summary.p95,
                summary.p99,
                summary.max,
                summary.mean
            ),
            (100, 50, 95, 99, 100, 50)
        );
        assert_eq!(summarize(&mut [7]).unwrap().p99, 7);
        let mut two = [10, 20];
        let two = summarize(&mut two).unwrap();
        assert_eq!((two.p50, two.p95), (10, 20));
        assert_eq!(summarize(&mut []), None);
    }

    #[test]
    fn srv_010_login_latencies_report_count_and_percentiles_in_milliseconds() {
        let mut micros: Vec<u64> = (1..=100).map(|value| value * 1000).collect();
        assert_eq!(
            latency_line("logins", &mut micros),
            "logins: 100 timed, p50 50.0 ms p95 95.0 ms p99 99.0 ms max 100.0 ms mean 50.5 ms"
        );
        assert_eq!(
            latency_line("logins", &mut [1800, 200]),
            "logins: 2 timed, p50 0.2 ms p95 1.8 ms p99 1.8 ms max 1.8 ms mean 1.0 ms"
        );
        assert_eq!(latency_line("logins", &mut []), "logins: none timed");
    }

    #[test]
    fn srv_010_proc_readings_give_memory_and_cpu_use() {
        let status = "Name:\tcs-server\nVmPeak:\t  900000 kB\nVmHWM:\t   81234 kB\nVmRSS:\t   80000 kB\n";
        assert_eq!(
            parse_status(status),
            Some(Memory {
                rss_kib: 80_000,
                hwm_kib: 81_234
            })
        );
        assert_eq!(parse_status("Name:\tx\n"), None);
        let stat = "4242 (cs server) S 1 4242 4242 0 -1 4194560 100 0 0 0 1500 250 0 0 20 0 9 0 100 0 0";
        assert_eq!(parse_cpu_ticks(stat), Some(1750));
        assert_eq!(parse_cpu_ticks("4242 (x) S 1"), None);

        let sample = |secs, rss, hwm, cpu| ProcessSample {
            at: Duration::from_secs(secs),
            memory: Memory {
                rss_kib: rss,
                hwm_kib: hwm,
            },
            cpu_ticks: cpu,
        };
        let samples = [
            sample(0, 100, 100, 1000),
            sample(2, 300, 300, 1050),
            sample(4, 200, 300, 1100),
        ];
        let usage = usage(&samples, 100).unwrap();
        assert_eq!(
            (usage.rss_mean_kib, usage.rss_max_kib, usage.hwm_kib),
            (200, 300, 300)
        );
        assert!((usage.cpu_percent - 25.0).abs() < 1e-9);
        assert_eq!(super::usage(&[], 100), None);
    }

    #[test]
    fn srv_010_spread_sources_are_distinct_loopback_addresses() {
        let sources: std::collections::BTreeSet<_> = (0..1000).map(spread_source).collect();
        assert_eq!(sources.len(), 1000);
        assert!(sources.iter().all(|source| match source {
            SocketAddr::V4(v4) =>
                v4.ip().is_loopback() && v4.ip().octets()[3] != 0 && v4.ip().octets()[3] != 255,
            SocketAddr::V6(_) => false,
        }));
        assert_eq!(spread_source(0), SocketAddr::from(([127, 1, 0, 1], 0)));
        assert_eq!(spread_source(254), SocketAddr::from(([127, 1, 1, 1], 0)));
    }
}
