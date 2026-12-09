//! Client configuration schema and typed settings (ARCH-060, ARCH-061, ARCH-062, PLAT-010, PLAT-041, PLAT-060,
//! ENG-031, ENG-140).

use std::path::PathBuf;
use std::time::Duration;

use cs_client::front::FrameLimits;
use cs_client::net::{MIB, NetConfig};
use cs_engine::assets::manager::{AssetConfig, Budget};
use cs_platform::config::{self, Config, Key, Kind, Registry, Source, Value};
use cs_platform::log::LogSettings;
use cs_platform::paths::Paths;
use cs_render::RenderSettings;

/// Name of the client configuration file in the settings folder (PLAT-033).
pub const CONFIG_FILE_NAME: &str = "client.toml";

/// The range of `engine.max_step`, in seconds (ENG-140): 1/60 to 1 (Q-1569).
///
/// Values are parsed and compared as f64, so the floor is the f64 nearest 1/60 (0.016666666666666666), just below
/// the exact 1/60. `0.016666667`, the nearest f32 to 1/60 written out, is above it and accepted; anything accepted
/// rounds to at least 16,666,667 ns, so `hidden_hz` 60 passes ENG-031. An f32 floor (0.01666666753…) would refuse
/// `0.016666667`.
const MAX_STEP_RANGE: std::ops::RangeInclusive<f64> = 1.0 / 60.0..=1.0;

/// Declares all `cs-client` configuration keys with their types, defaults, ranges and descriptions.
pub fn registry() -> Result<Registry, config::Error> {
    let client_keys = [
        Key::new(
            "log",
            "level",
            Kind::Enum(&["error", "warn", "info", "debug", "trace"]),
            "info",
            "Base log level (error, warn, info, debug, trace).",
        ),
        Key::new(
            "log",
            "filter",
            Kind::String,
            "",
            "Optional per-module tracing filter directives (EnvFilter syntax).",
        ),
        Key::new(
            "log",
            "files",
            Kind::Integer(1..=100),
            "5",
            "Maximum number of log files to retain across sessions (SET-073).",
        ),
        Key::new(
            "log",
            "file_mib",
            Kind::Integer(1..=1024),
            "10",
            "Maximum size of each log file in MiB before rotation (SET-073).",
        ),
        Key::new(
            "log",
            "max_files",
            Kind::Integer(1..=100),
            "5",
            "Legacy spelling of log.files.",
        ),
        Key::new(
            "log",
            "max_file_mib",
            Kind::Integer(1..=1024),
            "10",
            "Legacy spelling of log.file_mib.",
        ),
        Key::new(
            "crash",
            "keep",
            Kind::Integer(1..=100),
            "10",
            "Number of recent crash reports to retain (SET-075).",
        ),
        Key::new(
            "engine",
            "max_step",
            Kind::Float(MAX_STEP_RANGE),
            "0.1",
            "Maximum clamped simulation step per frame in seconds (ENG-021).",
        ),
        Key::new(
            "engine",
            "hidden_hz",
            Kind::Integer(10..=60),
            "20",
            "Updates per second while the window is minimised or hidden; 1 / value must not exceed \
             engine.max_step (ENG-031).",
        ),
        Key::new(
            "engine",
            "headless_hz",
            Kind::Integer(1..=1_000),
            "30",
            "Updates per second with no window, unless --fixed-dt runs a virtual clock (ENG-030).",
        ),
        Key::new(
            "engine",
            "long_frame_ms",
            Kind::Integer(20..=10_000),
            "100",
            "A frame in play whose F1 to F9 take longer than this many milliseconds logs a warning (at most \
             once per 10 s) and is counted (ENG-033).",
        ),
        Key::new(
            "engine",
            "workers",
            Kind::Integer(0..=64),
            "0",
            "Worker threads for tasks; 0 is automatic: logical processors - 2, clamped to 2 to 8 (ENG-042).",
        ),
        Key::new(
            "engine",
            "task_queue_max",
            Kind::Integer(1_024..=1_048_576),
            "65536",
            "Tasks that may wait at once; a submission over it is refused (ENG-047).",
        ),
        Key::new(
            "engine",
            "inflight_mib",
            Kind::Integer(64..=8_192),
            "512",
            "MiB of decoded data that may wait between task stages or for the frame; above it no new read \
             starts (ENG-047).",
        ),
        Key::new(
            "engine",
            "log_queue",
            Kind::Integer(256..=1_048_576),
            "8192",
            "Log lines the cs-log thread's queue holds; when it is full new lines are dropped and counted (ENG-041).",
        ),
        Key::new(
            "dev",
            "reload_debounce_ms",
            Kind::Integer(50..=5_000),
            "250",
            "Developer mode: milliseconds without a further change to a folder package's file before it is reloaded; \
             each file waits on its own (ENG-085).",
        ),
        Key::new(
            "effects",
            "seed",
            Kind::Integer(0..=i64::MAX),
            "0",
            "Seed of the presentation random source; 0 takes one from the clock at start-up. Outside developer \
             mode another value is ignored with a warning (FXR-120, ENG-100, ENG-081).",
        ),
    ];
    Registry::new(
        client_keys
            .into_iter()
            .chain(frame_keys())
            .chain(net_keys())
            .chain(asset_keys())
            .chain(cs_render::settings::config_keys()),
    )
}

// ENG-048, ENG-068, ENG-070, ENG-092, ENG-094: the frame thread's F3, F4 and F8 limits and its late-sound limit
// (ENG-140), read by `frame_limits` and `ClientSettings::from_config`.
fn frame_keys() -> [Key; 9] {
    [
        Key::new(
            "engine",
            "apply_ms",
            Kind::Float(0.1..=50.0),
            "2.0",
            "Milliseconds F3 may spend applying finished tasks in play; the first result is always applied \
             (ENG-048).",
        ),
        Key::new(
            "engine",
            "apply_loading_ms",
            Kind::Float(1.0..=100.0),
            "25.0",
            "Milliseconds F3 may spend applying finished tasks in a loading context (ENG-048).",
        ),
        Key::new(
            "engine",
            "upload_loading_mib",
            Kind::Integer(8..=4_096),
            "256",
            "MiB a frame may upload to the GPU in a loading context; in play render.upload_budget_mib applies \
             (ENG-048).",
        ),
        Key::new(
            "engine",
            "loading_wait_ms",
            Kind::Float(1.0..=100.0),
            "30.0",
            "Milliseconds F3 may wait in a loading context for blocking requests (ENG-070).",
        ),
        Key::new(
            "engine",
            "dispatch_max",
            Kind::Integer(1..=65_536),
            "2000",
            "Received messages F4 dispatches at most in one frame (ENG-092).",
        ),
        Key::new(
            "engine",
            "dispatch_ms",
            Kind::Float(0.1..=50.0),
            "2.0",
            "Milliseconds after which F4 stops dispatching in play, checked after each message (ENG-092).",
        ),
        Key::new(
            "engine",
            "dispatch_loading_ms",
            Kind::Float(0.1..=100.0),
            "8.0",
            "Milliseconds after which F4 stops dispatching in a loading context (ENG-092).",
        ),
        Key::new(
            "engine",
            "sound_late_max",
            Kind::Float(0.0..=5.0),
            "0.5",
            "Seconds after its request within which a sound whose asset was not ready still starts; later, it is \
             dropped and counted (ENG-068).",
        ),
        Key::new(
            "engine",
            "send_batch_max",
            Kind::Integer(16..=4_096),
            "256",
            "Messages a frame's outbox holds for F8's batch; one beyond is refused to its sender (ENG-094).",
        ),
    ]
}

/// F3's apply and upload budgets and F4's dispatch limits from the keys of `frame_keys` and REN-003's
/// `render.upload_budget_mib` (ENG-048, ENG-140).
fn frame_limits(cfg: &Config) -> Result<FrameLimits, String> {
    let millis = |key: &str| get_float(cfg, key).map(millis_to_duration);
    let mib = |key: &str| {
        usize::try_from(get_integer(cfg, key)?)
            .map(|count| count.saturating_mul(MIB))
            .map_err(|_| format!("{key} out of range"))
    };
    Ok(FrameLimits {
        apply: millis("engine.apply_ms")?,
        apply_loading: millis("engine.apply_loading_ms")?,
        dispatch_max: u32::try_from(get_integer(cfg, "engine.dispatch_max")?)
            .map_err(|_| "engine.dispatch_max out of range".to_owned())?,
        dispatch: millis("engine.dispatch_ms")?,
        dispatch_loading: millis("engine.dispatch_loading_ms")?,
        sound_late_max: seconds_to_duration(get_float(cfg, "engine.sound_late_max")?),
        upload: mib("render.upload_budget_mib")?,
        upload_loading: mib("engine.upload_loading_mib")?,
        send_batch_max: u32::try_from(get_integer(cfg, "engine.send_batch_max")?)
            .map_err(|_| "engine.send_batch_max out of range".to_owned())?,
    })
}

// ENG-090, ENG-091, ENG-093, ENG-095: the network thread's keys (ENG-140), read by `net_config`.
fn net_keys() -> [Key; 6] {
    [
        Key::new(
            "engine",
            "rtt_interval",
            Kind::Float(1.0..=10.0),
            "5.0",
            "Longest gap in seconds between round-trip Pings while connected (ENG-090).",
        ),
        Key::new(
            "engine",
            "recv_queue_max",
            Kind::Integer(256..=65_536),
            "4096",
            "Messages the network thread may queue for the frame thread; past it, reading pauses (ENG-091).",
        ),
        Key::new(
            "engine",
            "recv_queue_mib",
            Kind::Integer(1..=256),
            "16",
            "Frame MiB the network thread may queue for the frame thread; past it, reading pauses (ENG-091).",
        ),
        Key::new(
            "engine",
            "backlog_warn_s",
            Kind::Float(0.1..=60.0),
            "2.0",
            "Wait in seconds of the oldest queued message that logs a backlog warning (ENG-093).",
        ),
        Key::new(
            "engine",
            "send_queue_mib",
            Kind::Integer(1..=64),
            "1",
            "Frame MiB the network thread's outbound queue holds (ENG-095).",
        ),
        Key::new(
            "engine",
            "send_stall_s",
            Kind::Float(1.0..=60.0),
            "5.0",
            "Seconds the outbound queue may stay full before the connection is closed as lost (ENG-095).",
        ),
    ]
}

/// The network thread's settings from the keys of `net_keys` (ENG-140).
fn net_config(cfg: &Config) -> Result<NetConfig, String> {
    let count =
        |key: &str| usize::try_from(get_integer(cfg, key)?).map_err(|_| format!("{key} out of range"));
    Ok(NetConfig {
        rtt_interval: seconds_to_duration(get_float(cfg, "engine.rtt_interval")?),
        recv_queue_max: count("engine.recv_queue_max")?,
        recv_queue_bytes: count("engine.recv_queue_mib")?.saturating_mul(MIB),
        backlog_warn: seconds_to_duration(get_float(cfg, "engine.backlog_warn_s")?),
        send_queue_bytes: count("engine.send_queue_mib")?.saturating_mul(MIB),
        send_stall: seconds_to_duration(get_float(cfg, "engine.send_stall_s")?),
    })
}

// ENG-061, ENG-062, ENG-065: the asset manager's keep time, entry limit and memory budgets (ENG-140), and PKG-073's
// largest asset (Q-1657), read by `asset_config`.
fn asset_keys() -> impl Iterator<Item = Key> {
    [
        Key::new(
            "assets",
            "keep_s",
            Kind::Float(0.0..=600.0),
            "10.0",
            "Seconds an unreferenced asset stays loaded, unless its holder asked for longer (ENG-062).",
        ),
        Key::new(
            "assets",
            "max_entries",
            Kind::Integer(4_096..=1_048_576),
            "131072",
            "Asset entries the asset manager holds at most; a request for a new one beyond it fails with `limit` \
             (ENG-065).",
        ),
        Key::new(
            "assets",
            "max_asset_mib",
            Kind::Integer(1..=256),
            "256",
            "MiB the largest asset of any kind may hold uncompressed; a larger one fails with `limit` before it is \
             read (PKG-073, ENG-055). At most the release's own limit, 256 MiB.",
        ),
    ]
    .into_iter()
    .chain(MEMORY_KEYS.map(|(name, default, description, _)| {
        Key::new("memory", name, Kind::Integer(16..=65_536), default, description)
    }))
}

/// The `memory.*_mib` keys (ENG-061): name, default, description and the budget each sizes.
const MEMORY_KEYS: [(&str, &str, &str, Budget); 11] = [
    (
        "texture_mib",
        "1536",
        "MiB budget of textures (ENG-061).",
        Budget::Texture,
    ),
    (
        "mesh_mib",
        "512",
        "MiB budget of meshes and parts (ENG-061).",
        Budget::Mesh,
    ),
    (
        "character_mib",
        "256",
        "MiB budget of skeletons, animations, characters and plugs (ENG-061).",
        Budget::Character,
    ),
    (
        "terrain_mib",
        "256",
        "MiB budget of terrain (ENG-061).",
        Budget::Terrain,
    ),
    ("zone_mib", "128", "MiB budget of zones (ENG-061).", Budget::Zone),
    (
        "effect_mib",
        "128",
        "MiB budget of effects (ENG-061).",
        Budget::Effect,
    ),
    (
        "sound_mib",
        "256",
        "MiB budget of decoded sounds (ENG-061).",
        Budget::Sound,
    ),
    (
        "stream_mib",
        "32",
        "MiB budget of music and streamed ambience: demuxing state and stream buffers (ENG-061).",
        Budget::Stream,
    ),
    (
        "ui_mib",
        "128",
        "MiB budget of layouts and fonts (ENG-061).",
        Budget::Ui,
    ),
    (
        "data_mib",
        "256",
        "MiB budget of tables, strings, the profile, scripts, environments and raw data (ENG-061).",
        Budget::Data,
    ),
    (
        "renderer_mib",
        "512",
        "MiB budget of the renderer's own targets, buffers, placeholders and pipelines (ENG-061).",
        Budget::Renderer,
    ),
];

/// The asset manager's limits from the keys of `asset_keys` (ENG-140).
fn asset_config(cfg: &Config) -> Result<AssetConfig, String> {
    let keep = seconds_to_duration(get_float(cfg, "assets.keep_s")?);
    let max_entries = usize::try_from(get_integer(cfg, "assets.max_entries")?)
        .map_err(|_| "assets.max_entries out of range".to_owned())?;
    let max_asset_mib = u64::try_from(get_integer(cfg, "assets.max_asset_mib")?)
        .map_err(|_| "assets.max_asset_mib out of range".to_owned())?;
    let mut config = AssetConfig::default()
        .with_keep(keep)
        .with_max_entries(max_entries)
        .with_max_asset_bytes(max_asset_mib.saturating_mul(cs_engine::assets::manager::MIB));
    for (name, _, _, budget) in MEMORY_KEYS {
        let key = format!("memory.{name}");
        let mib = u64::try_from(get_integer(cfg, &key)?).map_err(|_| format!("{key} out of range"))?;
        config = config.with_budget(budget, mib.saturating_mul(cs_engine::assets::manager::MIB));
    }
    Ok(config)
}

/// Returns `paths.settings().join("client.toml")` unless the file does not exist.
///
/// Missing files return `None` so startup falls back to defaults. Any other metadata error
/// (such as a permission error) still returns `Some(path)` so `cs_platform::config` reports it.
pub fn existing_config_file(paths: &Paths) -> Option<PathBuf> {
    let path = paths.settings().join(CONFIG_FILE_NAME);
    match std::fs::metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        _ => Some(path),
    }
}

/// Typed effective settings extracted from a validated [`Config`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClientSettings {
    pub log_level: String,
    pub log_filter: Option<String>,
    pub log_max_files: usize,
    pub log_max_file_mib: u64,
    /// The dt clamp, `engine.max_step` (ENG-021), to whole nanoseconds.
    pub max_step: Duration,
    /// The update interval while minimised or hidden: 1 / `engine.hidden_hz` (ENG-031).
    pub hidden_interval: Duration,
    /// The update interval with no window: 1 / `engine.headless_hz` (ENG-030).
    pub headless_interval: Duration,
    /// The long-frame threshold, `engine.long_frame_ms` (ENG-033).
    pub long_frame: Duration,
    /// Lines the `cs-log` queue holds, `engine.log_queue` (ENG-041).
    pub log_queue: usize,
    pub crash_keep: usize,
    pub render: RenderSettings,
    /// The network thread's queues and pings (ENG-090 to ENG-095).
    pub net: NetConfig,
    /// The worker pool: `engine.workers`, `engine.task_queue_max` and `engine.inflight_mib` (ENG-042, ENG-047).
    pub tasks: cs_engine::tasks::PoolConfig,
    /// F3's apply budgets and F4's dispatch limits (ENG-048, ENG-092).
    pub frame_limits: FrameLimits,
    /// How long F3 may wait in a loading context, `engine.loading_wait_ms` (ENG-070).
    pub loading_wait: Duration,
    /// The asset manager's keep time, entry limit, budgets and largest asset: `assets.*` and `memory.*_mib` (ENG-061
    /// to ENG-065, PKG-073).
    pub assets: AssetConfig,
    /// `effects.seed` as configured (FXR-120): 0 asks for a clock seed at start-up (ENG-100).
    pub effects_seed: u64,
    /// How long a folder package's file must be left alone before it is reloaded, `dev.reload_debounce_ms`
    /// (ENG-085). Used in developer mode only.
    pub reload_debounce: Duration,
}

impl ClientSettings {
    /// ENG-100, FXR-120 (Q-1688): the presentation random source's seed, resolved once at start-up; `effects.seed`
    /// 0 takes it from `clock`. `effects.seed` is available in developer mode only (ENG-081), and a release build
    /// never has it: outside developer mode a configured seed is ignored and the seed comes from the clock as for 0.
    /// The second value is true when a configured seed was ignored, for the caller's one warning.
    pub fn presentation_seed(&self, developer_mode: bool, clock: impl FnOnce() -> u64) -> (u64, bool) {
        let ignored = self.effects_seed != 0 && !developer_mode;
        let configured = if ignored { 0 } else { self.effects_seed };
        (
            cs_world::effects::random::resolve_seed(configured, clock),
            ignored,
        )
    }

    /// Extracts typed client settings from a validated platform [`Config`].
    pub fn from_config(cfg: &Config) -> Result<Self, String> {
        let Some(Value::Enum(level)) = cfg.get("log.level").map(config::Entry::value) else {
            return Err("missing or invalid log.level".into());
        };
        let log_level = (*level).to_owned();
        let raw_filter = get_string(cfg, "log.filter")?;
        if raw_filter.len() > 1024 {
            return Err("log.filter exceeds 1 KiB".into());
        }
        let log_filter = (!raw_filter.trim().is_empty()).then_some(raw_filter);

        let log_max_files = usize::try_from(log_limit(cfg, "log.files", "log.max_files")?)
            .map_err(|_| "log.files out of range".to_owned())?;
        let log_max_file_mib = u64::try_from(log_limit(cfg, "log.file_mib", "log.max_file_mib")?)
            .map_err(|_| "log.file_mib out of range".to_owned())?;

        // The registry has checked the range (MAX_STEP_RANGE).
        let max_step_s = get_float(cfg, "engine.max_step")?;
        let max_step = seconds_to_duration(max_step_s);
        // ENG-031: refused at start-up (ARCH-062) when 1 / hidden_hz exceeds the maximum step.
        let hidden_hz = u16::try_from(get_integer(cfg, "engine.hidden_hz")?)
            .map_err(|_| "engine.hidden_hz out of range".to_owned())?;
        let hidden_interval = cs_engine::clock::hidden_interval(hidden_hz, max_step)
            .map_err(|error| format!("{error} (engine.max_step {max_step_s})"))?;
        let headless_hz = u16::try_from(get_integer(cfg, "engine.headless_hz")?)
            .map_err(|_| "engine.headless_hz out of range".to_owned())?;
        let headless_interval =
            cs_engine::pacing::headless_interval(headless_hz).map_err(|e| e.to_string())?;
        let long_frame_ms = u32::try_from(get_integer(cfg, "engine.long_frame_ms")?)
            .map_err(|_| "engine.long_frame_ms out of range".to_owned())?;
        let long_frame = cs_engine::pacing::long_frame_threshold(long_frame_ms).map_err(|e| e.to_string())?;
        let tasks = cs_engine::tasks::PoolConfig::new(
            u8::try_from(get_integer(cfg, "engine.workers")?)
                .map_err(|_| "engine.workers out of range".to_owned())?,
            u32::try_from(get_integer(cfg, "engine.task_queue_max")?)
                .map_err(|_| "engine.task_queue_max out of range".to_owned())?,
            u32::try_from(get_integer(cfg, "engine.inflight_mib")?)
                .map_err(|_| "engine.inflight_mib out of range".to_owned())?,
        )
        .map_err(|e| e.to_string())?;
        let log_queue = usize::try_from(get_integer(cfg, "engine.log_queue")?)
            .map_err(|_| "engine.log_queue out of range".to_owned())?;
        Ok(Self {
            log_level,
            log_filter,
            log_max_files,
            log_max_file_mib,
            max_step,
            hidden_interval,
            headless_interval,
            long_frame,
            log_queue,
            crash_keep: usize::try_from(get_integer(cfg, "crash.keep")?)
                .map_err(|_| "crash.keep out of range".to_owned())?,
            render: RenderSettings::from_config(cfg).map_err(|error| error.to_string())?,
            net: net_config(cfg)?,
            tasks,
            frame_limits: frame_limits(cfg)?,
            loading_wait: millis_to_duration(get_float(cfg, "engine.loading_wait_ms")?),
            assets: asset_config(cfg)?,
            effects_seed: u64::try_from(get_integer(cfg, "effects.seed")?)
                .map_err(|_| "effects.seed out of range".to_owned())?,
            reload_debounce: Duration::from_millis(
                u64::try_from(get_integer(cfg, "dev.reload_debounce_ms")?)
                    .map_err(|_| "dev.reload_debounce_ms out of range".to_owned())?,
            ),
        })
    }

    /// Builds platform [`LogSettings`] writing rotated logs into `logs_dir`.
    pub fn log_settings(&self, logs_dir: PathBuf) -> LogSettings {
        LogSettings {
            level: self.log_level.clone(),
            filter: self.log_filter.clone(),
            console: true,
            file_dir: Some(logs_dir),
            file_prefix: "client".to_owned(),
            max_file_bytes: self.log_max_file_mib.saturating_mul(1024 * 1024),
            max_files: self.log_max_files,
            queue_lines: self.log_queue,
            ..LogSettings::default()
        }
    }

    /// Maximum clamped frame step duration (`engine.max_step`, ENG-021, PLAT-041).
    pub fn max_step(&self) -> Duration {
        self.max_step
    }

    /// The frame loop's pacing and long-frame configuration (ENG-030, ENG-031, ENG-033).
    pub fn pacing(&self) -> cs_engine::pacing::PacingConfig {
        cs_engine::pacing::PacingConfig {
            hidden: self.hidden_interval,
            headless: self.headless_interval,
            long_frame: self.long_frame,
        }
    }
}

// Give both spellings the same layer precedence and prefer the SET-073 key on ties.
fn log_limit(cfg: &Config, key: &str, legacy_key: &str) -> Result<i64, String> {
    let precedence = |key| match cfg.get(key).map(config::Entry::source) {
        Some(Source::Flag) => 3,
        Some(Source::Environment(_)) => 2,
        Some(Source::File(_)) => 1,
        _ => 0,
    };
    let winner = if precedence(legacy_key) > precedence(key) {
        legacy_key
    } else {
        key
    };
    get_integer(cfg, winner)
}

fn get_string(cfg: &Config, key: &str) -> Result<String, String> {
    match cfg.get(key).map(config::Entry::value) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(format!("missing or non-string config key {key:?}")),
    }
}

fn get_float(cfg: &Config, key: &str) -> Result<f64, String> {
    match cfg.get(key).map(config::Entry::value) {
        Some(Value::Float(n)) => Ok(*n),
        _ => Err(format!("missing or non-float config key {key:?}")),
    }
}

/// Seconds to a [`Duration`], rounded to whole nanoseconds so that 0.05 s is exactly 50 ms and the ENG-031
/// comparison (in nanoseconds) sees the value as written. `seconds` is finite and in a key's range: at most 600.
fn seconds_to_duration(seconds: f64) -> Duration {
    // In range, seconds × 10⁹ is at most 6 × 10¹¹, well inside u64 and exact to the nanosecond.
    Duration::from_nanos((seconds * 1e9).round() as u64)
}

/// Milliseconds to a [`Duration`], rounded to whole nanoseconds so that 0.1 ms is exactly 100 µs. `millis` is finite
/// and in a key's range: at most 100.
fn millis_to_duration(millis: f64) -> Duration {
    // In range, millis × 10⁶ is at most 10⁸, well inside u64 and exact to the nanosecond.
    Duration::from_nanos((millis * 1e6).round() as u64)
}

fn get_integer(cfg: &Config, key: &str) -> Result<i64, String> {
    match cfg.get(key).map(config::Entry::value) {
        Some(Value::Integer(n)) => Ok(*n),
        _ => Err(format!("missing or non-integer config key {key:?}")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;

    use std::num::NonZeroU32;

    use cs_platform::clock::FrameRateCap;
    use cs_platform::config::LoadOptions;
    use cs_platform::window::{MonitorChoice, PixelSize, VideoModeRequest, WindowMode};

    use super::*;

    #[test]
    fn arch_061_registry_defaults_load_into_client_settings() {
        let reg = registry().unwrap();
        let cfg = reg
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &[])
            .unwrap();
        let settings = ClientSettings::from_config(&cfg).unwrap();

        assert_eq!(settings.log_level, "info");
        assert_eq!(settings.log_filter, None);
        assert_eq!(settings.log_max_files, 5);
        assert_eq!(settings.log_max_file_mib, 10);
        assert_eq!(settings.render.resolution, PixelSize::new(1280, 720));
        assert_eq!(
            settings.render.window_mode,
            WindowMode::Windowed {
                size: Some(settings.render.resolution)
            }
        );
        assert_eq!(settings.max_step, Duration::from_millis(100));
        assert!(settings.render.vsync);
        assert_eq!(settings.render.fps_cap, FrameRateCap::Unlimited);
        assert_eq!(settings.max_step(), Duration::from_millis(100));
        assert_eq!(settings.hidden_interval, Duration::from_millis(50));
        assert_eq!(settings.headless_interval, Duration::from_secs(1) / 30);
        assert_eq!(settings.long_frame, Duration::from_millis(100));
        assert_eq!(settings.pacing(), cs_engine::pacing::PacingConfig::default());
    }

    fn load(overrides: &[&str]) -> Result<ClientSettings, String> {
        let overrides: Vec<&OsStr> = overrides.iter().map(OsStr::new).collect();
        let cfg = registry()
            .unwrap()
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &overrides)
            .map_err(|error| error.to_string())?;
        ClientSettings::from_config(&cfg)
    }

    /// FXR-120, ENG-100: `effects.seed` is configuration: 0 by default (a clock seed at start-up), any non-negative
    /// value otherwise; a negative one is refused at start-up (ARCH-062).
    #[test]
    fn fxr_120_effects_seed_is_configuration() {
        assert_eq!(load(&[]).unwrap().effects_seed, 0);
        assert_eq!(load(&["effects.seed=77"]).unwrap().effects_seed, 77);
        let error = load(&["effects.seed=-1"]).unwrap_err();
        assert!(error.contains("effects.seed"), "{error}");
    }

    /// ENG-100, FXR-120, ENG-081 (Q-1688): developer mode takes a configured `effects.seed` as it is; outside it (a
    /// release build always) a configured seed is ignored, reported once, and the clock seeds instead. Seed 0 reads
    /// the clock in both, and only then.
    #[test]
    fn eng_100_a_release_build_ignores_a_configured_seed() {
        let seeded = load(&["effects.seed=77"]).unwrap();
        let unseeded = load(&[]).unwrap();
        for (settings, developer_mode, expected, ignored, clock_reads) in [
            (&seeded, true, 77, false, 0),
            (&seeded, false, 9_001, true, 1),
            (&unseeded, true, 9_001, false, 1),
            (&unseeded, false, 9_001, false, 1),
        ] {
            let reads = std::cell::Cell::new(0);
            let clock = || {
                reads.set(reads.get() + 1);
                9_001
            };
            assert_eq!(
                settings.presentation_seed(developer_mode, clock),
                (expected, ignored),
                "seed {} in developer mode {developer_mode}",
                settings.effects_seed
            );
            assert_eq!(reads.get(), clock_reads, "seed {}", settings.effects_seed);
        }
    }

    /// T-ENG-04: `hidden_hz` 10 with a 0.05 s maximum step is refused at start-up; 20 is accepted, and the
    /// minimised update interval is 1 / `hidden_hz`.
    #[test]
    fn t_eng_04_hidden_hz_is_checked_against_the_maximum_step() {
        let error = load(&["engine.hidden_hz=10", "engine.max_step=0.05"]).unwrap_err();
        assert!(error.contains("engine.hidden_hz 10"), "{error}");
        assert!(error.contains("engine.max_step 0.05"), "{error}");

        let settings = load(&["engine.hidden_hz=20", "engine.max_step=0.05"]).unwrap();
        assert_eq!(settings.hidden_interval, Duration::from_millis(50));
        let settings = load(&["engine.hidden_hz=40"]).unwrap();
        assert_eq!(settings.hidden_interval, Duration::from_millis(25));

        for value in ["engine.hidden_hz=9", "engine.hidden_hz=61"] {
            let error = load(&[value]).unwrap_err();
            assert!(error.contains("engine.hidden_hz"), "{value}: {error}");
        }
    }

    /// ENG-030, ENG-033, ENG-140: `engine.headless_hz` is 1 to 1,000 and `engine.long_frame_ms` 20 to 10,000; out
    /// of range, each is refused at start-up (ARCH-062).
    #[test]
    fn eng_140_headless_hz_and_long_frame_ms_have_their_ranges() {
        let settings = load(&["engine.headless_hz=1", "engine.long_frame_ms=20"]).unwrap();
        assert_eq!(settings.headless_interval, Duration::from_secs(1));
        assert_eq!(settings.long_frame, Duration::from_millis(20));
        let settings = load(&["engine.headless_hz=1000", "engine.long_frame_ms=10000"]).unwrap();
        assert_eq!(settings.pacing().headless, Duration::from_millis(1));
        assert_eq!(settings.pacing().long_frame, Duration::from_secs(10));
        let settings = load(&["engine.headless_hz=60", "engine.hidden_hz=40"]).unwrap();
        assert_eq!(settings.pacing().headless, Duration::from_secs(1) / 60);
        assert_eq!(settings.pacing().hidden, Duration::from_millis(25));
        for value in [
            "engine.headless_hz=0",
            "engine.headless_hz=1001",
            "engine.long_frame_ms=19",
            "engine.long_frame_ms=10001",
            "engine.long_frame_ms=0.5",
        ] {
            let key = value.split('=').next().unwrap();
            let error = load(&[value]).unwrap_err();
            assert!(error.contains(key), "{value}: {error}");
        }
    }

    /// ENG-041, ENG-140: `engine.log_queue` is 256 to 1,048,576 lines, default 8,192, and sizes the `cs-log`
    /// queue; out of range it is refused at start-up (ARCH-062).
    #[test]
    fn eng_041_log_queue_has_its_default_and_range() {
        let settings = load(&[]).unwrap();
        assert_eq!(settings.log_queue, 8_192);
        let logs = PathBuf::from("logs");
        assert_eq!(settings.log_settings(logs.clone()).queue_lines, 8_192);
        for (value, lines) in [("256", 256), ("1048576", 1_048_576)] {
            let settings = load(&[&format!("engine.log_queue={value}")]).unwrap();
            assert_eq!(settings.log_settings(logs.clone()).queue_lines, lines, "{value}");
        }
        for value in ["255", "1048577", "0", "-1", "8192.5"] {
            let error = load(&[&format!("engine.log_queue={value}")]).unwrap_err();
            assert!(error.contains("engine.log_queue"), "{value}: {error}");
        }
    }

    /// ENG-021, ENG-140: `engine.max_step` is in seconds, 1/60 to 1 (Q-1569), default 0.1; the old millisecond
    /// key `frame.max_step_ms` is an unknown key and refused (ARCH-062).
    #[test]
    fn eng_021_max_step_is_engine_max_step_in_seconds_and_the_old_key_is_refused() {
        for (value, expected) in [
            ("0.02", Duration::from_millis(20)),
            ("0.25", Duration::from_millis(250)),
            ("1", Duration::from_secs(1)),
            ("1.0", Duration::from_secs(1)),
        ] {
            let settings = load(&[&format!("engine.max_step={value}"), "engine.hidden_hz=60"]).unwrap();
            assert_eq!(settings.max_step(), expected, "{value}");
        }
        // Below 1/60 s the range refuses the value itself, before the `hidden_hz` check (Q-1569).
        for value in ["0.01", "0.016"] {
            let error = load(&[&format!("engine.max_step={value}"), "engine.hidden_hz=60"]).unwrap_err();
            assert!(error.contains("engine.max_step"), "{value}: {error}");
            assert!(error.contains("expected float with range"), "{value}: {error}");
            assert!(!error.contains("hidden_hz"), "{value}: {error}");
        }
        for value in ["0.009", "1.001", "0", "-0.1", "nan", "inf", "fast"] {
            let error = load(&[&format!("engine.max_step={value}")]).unwrap_err();
            assert!(error.contains("engine.max_step"), "{value}: {error}");
        }
        for old in ["frame.max_step_ms=50", "frame.max_step_ms=100"] {
            let error = load(&[old]).unwrap_err();
            assert!(error.contains("frame.max_step_ms"), "{old}: {error}");
        }
        let reg = registry().unwrap();
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "[frame]\nmax_step_ms = 50\n").unwrap();
        let options = LoadOptions {
            file: Some(file.path()),
            ..LoadOptions::default()
        };
        let error = reg
            .load_with_env(options, &BTreeMap::new(), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("max_step_ms"), "{error}");
    }

    /// ENG-021, ENG-031, Q-1569: the floor of `engine.max_step` is 1/60 s. `0.016666667` (the nearest f32 to 1/60)
    /// is accepted with `hidden_hz` 60; a value just below 1/60 is refused by the range itself, not by the
    /// `hidden_hz` check.
    #[test]
    fn eng_021_max_step_floor_is_one_sixtieth_of_a_second() {
        for value in ["0.016666667", "0.0166666667"] {
            let settings = load(&[&format!("engine.max_step={value}"), "engine.hidden_hz=60"]).unwrap();
            assert_eq!(settings.max_step(), Duration::from_nanos(16_666_667), "{value}");
            assert_eq!(settings.hidden_interval, Duration::from_secs(1) / 60, "{value}");
        }
        for value in ["0.016666666", "0.0166666666"] {
            let error = load(&[&format!("engine.max_step={value}"), "engine.hidden_hz=60"]).unwrap_err();
            assert!(error.contains("engine.max_step"), "{value}: {error}");
            assert!(error.contains("expected float with range"), "{value}: {error}");
            assert!(!error.contains("hidden_hz"), "{value}: {error}");
        }
        let mut out = Vec::new();
        registry().unwrap().write_schema(&mut out).unwrap();
        let schema = String::from_utf8(out).unwrap();
        let line = schema
            .lines()
            .find(|line| line.starts_with("engine.max_step "))
            .unwrap();
        assert!(
            line.contains("range/allowed = 0.016666666666666666..=1.0"),
            "{line}"
        );
    }

    /// ENG-021: the frame clock built from the settings clamps dt to `engine.max_step`.
    #[test]
    fn eng_021_dt_clamp_uses_engine_max_step() {
        use cs_engine::clock::FrameClock;
        use cs_platform::clock::ManualClock;
        let settings = load(&["engine.max_step=0.05"]).unwrap();
        let source = ManualClock::at(Duration::from_secs(1));
        let mut clock = FrameClock::with_source(&source, settings.max_step(), None);
        clock.begin();
        source.advance(Duration::from_secs(2));
        let stalled = clock.begin();
        assert!(stalled.clamped);
        assert_eq!(stalled.dt, 0.05_f32);
        source.advance(Duration::from_millis(50));
        let exact = clock.begin();
        assert!(!exact.clamped);
        assert_eq!(exact.dt, 0.05_f32);
    }

    /// ENG-140: the network thread's keys load with their defaults, accept their range ends, and refuse values
    /// outside them at start-up (ENG-090, ENG-091, ENG-093, ENG-095).
    #[test]
    fn eng_140_network_keys_have_their_defaults_and_ranges() {
        assert_eq!(load(&[]).unwrap().net, NetConfig::default());
        for (overrides, expected) in [
            (
                [
                    "engine.rtt_interval=1",
                    "engine.recv_queue_max=256",
                    "engine.recv_queue_mib=1",
                    "engine.backlog_warn_s=0.1",
                    "engine.send_queue_mib=1",
                    "engine.send_stall_s=1",
                ],
                NetConfig {
                    rtt_interval: Duration::from_secs(1),
                    recv_queue_max: 256,
                    recv_queue_bytes: MIB,
                    backlog_warn: Duration::from_millis(100),
                    send_queue_bytes: MIB,
                    send_stall: Duration::from_secs(1),
                },
            ),
            (
                [
                    "engine.rtt_interval=10",
                    "engine.recv_queue_max=65536",
                    "engine.recv_queue_mib=256",
                    "engine.backlog_warn_s=60",
                    "engine.send_queue_mib=64",
                    "engine.send_stall_s=60",
                ],
                NetConfig {
                    rtt_interval: Duration::from_secs(10),
                    recv_queue_max: 65_536,
                    recv_queue_bytes: 256 * MIB,
                    backlog_warn: Duration::from_secs(60),
                    send_queue_bytes: 64 * MIB,
                    send_stall: Duration::from_secs(60),
                },
            ),
        ] {
            assert_eq!(load(&overrides).unwrap().net, expected, "{overrides:?}");
        }
        for value in [
            "engine.rtt_interval=0.9",
            "engine.rtt_interval=10.1",
            "engine.recv_queue_max=255",
            "engine.recv_queue_max=65537",
            "engine.recv_queue_mib=0",
            "engine.recv_queue_mib=257",
            "engine.backlog_warn_s=0.09",
            "engine.backlog_warn_s=60.5",
            "engine.send_queue_mib=0",
            "engine.send_queue_mib=65",
            "engine.send_stall_s=0.5",
            "engine.send_stall_s=61",
        ] {
            let error = load(&[value]).unwrap_err();
            let key = value.split('=').next().unwrap_or_default();
            assert!(error.contains(key), "{value}: {error}");
        }
    }

    /// ENG-048, ENG-070, ENG-092, ENG-094, ENG-140: F3's apply budgets, its upload budgets
    /// (`engine.upload_loading_mib`, and REN-003's `render.upload_budget_mib` in play) and loading wait, F4's dispatch
    /// limits and F8's outbox cap (`engine.send_batch_max`) load with their defaults, accept their range ends, and
    /// refuse values outside them at start-up.
    #[test]
    fn eng_140_frame_limit_keys_have_their_defaults_and_ranges() {
        let defaults = load(&[]).unwrap();
        let expected = FrameLimits {
            apply: Duration::from_millis(2),
            apply_loading: Duration::from_millis(25),
            dispatch_max: 2_000,
            dispatch: Duration::from_millis(2),
            dispatch_loading: Duration::from_millis(8),
            sound_late_max: Duration::from_millis(500),
            upload: 32 * MIB,
            upload_loading: 256 * MIB,
            send_batch_max: 256,
        };
        assert_eq!(defaults.frame_limits, expected);
        assert_eq!(defaults.frame_limits.upload, defaults.render.upload_budget);
        assert_eq!(FrameLimits::DEFAULT, expected);
        assert_eq!(defaults.loading_wait, Duration::from_millis(30));
        assert_eq!(cs_engine::loading::Loading::DEFAULT_WAIT, defaults.loading_wait);
        for (overrides, limits, wait) in [
            (
                [
                    "engine.apply_ms=0.1",
                    "engine.apply_loading_ms=1",
                    "engine.loading_wait_ms=1",
                    "engine.dispatch_max=1",
                    "engine.dispatch_ms=0.1",
                    "engine.dispatch_loading_ms=0.1",
                    "engine.upload_loading_mib=8",
                    "render.upload_budget_mib=1",
                    "engine.send_batch_max=16",
                ],
                FrameLimits {
                    apply: Duration::from_micros(100),
                    apply_loading: Duration::from_millis(1),
                    dispatch_max: 1,
                    dispatch: Duration::from_micros(100),
                    dispatch_loading: Duration::from_micros(100),
                    sound_late_max: Duration::from_millis(500),
                    upload: MIB,
                    upload_loading: 8 * MIB,
                    send_batch_max: 16,
                },
                Duration::from_millis(1),
            ),
            (
                [
                    "engine.apply_ms=50",
                    "engine.apply_loading_ms=100",
                    "engine.loading_wait_ms=100",
                    "engine.dispatch_max=65536",
                    "engine.dispatch_ms=50",
                    "engine.dispatch_loading_ms=100",
                    "engine.upload_loading_mib=4096",
                    "render.upload_budget_mib=1024",
                    "engine.send_batch_max=4096",
                ],
                FrameLimits {
                    apply: Duration::from_millis(50),
                    apply_loading: Duration::from_millis(100),
                    dispatch_max: 65_536,
                    dispatch: Duration::from_millis(50),
                    dispatch_loading: Duration::from_millis(100),
                    sound_late_max: Duration::from_millis(500),
                    upload: 1_024 * MIB,
                    upload_loading: 4_096 * MIB,
                    send_batch_max: 4_096,
                },
                Duration::from_millis(100),
            ),
        ] {
            let settings = load(&overrides).unwrap();
            assert_eq!(settings.frame_limits, limits, "{overrides:?}");
            assert_eq!(settings.loading_wait, wait, "{overrides:?}");
        }
        for value in [
            "engine.apply_ms=0.09",
            "engine.apply_ms=50.5",
            "engine.apply_loading_ms=0.9",
            "engine.apply_loading_ms=100.5",
            "engine.loading_wait_ms=0.9",
            "engine.loading_wait_ms=101",
            "engine.dispatch_max=0",
            "engine.dispatch_max=65537",
            "engine.dispatch_max=1.5",
            "engine.dispatch_ms=0.09",
            "engine.dispatch_ms=51",
            "engine.dispatch_loading_ms=0.09",
            "engine.dispatch_loading_ms=101",
            "engine.upload_loading_mib=7",
            "engine.upload_loading_mib=4097",
            "engine.upload_loading_mib=16.5",
            "engine.send_batch_max=15",
            "engine.send_batch_max=4097",
            "engine.send_batch_max=256.5",
        ] {
            let error = load(&[value]).unwrap_err();
            let key = value.split('=').next().unwrap_or_default();
            assert!(error.contains(key), "{value}: {error}");
        }
    }

    /// ENG-068, ENG-140: `engine.sound_late_max` loads as 0.5 s, accepts 0 and 5, and refuses values outside them
    /// at start-up.
    #[test]
    fn eng_068_140_sound_late_max_has_its_default_and_range() {
        assert_eq!(
            load(&[]).unwrap().frame_limits.sound_late_max,
            Duration::from_millis(500)
        );
        for (value, late_max) in [
            ("engine.sound_late_max=0", Duration::ZERO),
            ("engine.sound_late_max=0.3", Duration::from_millis(300)),
            ("engine.sound_late_max=5", Duration::from_secs(5)),
        ] {
            assert_eq!(
                load(&[value]).unwrap().frame_limits.sound_late_max,
                late_max,
                "{value}"
            );
        }
        for value in ["engine.sound_late_max=-0.1", "engine.sound_late_max=5.01"] {
            let error = load(&[value]).unwrap_err();
            assert!(error.contains("engine.sound_late_max"), "{value}: {error}");
        }
    }

    /// ENG-085, ENG-140: `dev.reload_debounce_ms` loads with its default, 250 ms, accepts its range ends, 50 and
    /// 5,000, and refuses values outside them at start-up.
    #[test]
    fn eng_085_140_reload_debounce_has_its_default_and_range() {
        assert_eq!(load(&[]).unwrap().reload_debounce, Duration::from_millis(250));
        assert_eq!(
            cs_engine::hot_reload::DEFAULT_DEBOUNCE,
            load(&[]).unwrap().reload_debounce
        );
        for (value, millis) in [
            ("dev.reload_debounce_ms=50", 50),
            ("dev.reload_debounce_ms=5000", 5_000),
        ] {
            assert_eq!(
                load(&[value]).unwrap().reload_debounce,
                Duration::from_millis(millis),
                "{value}"
            );
        }
        for value in [
            "dev.reload_debounce_ms=49",
            "dev.reload_debounce_ms=5001",
            "dev.reload_debounce_ms=1.5",
        ] {
            let error = load(&[value]).unwrap_err();
            assert!(error.contains("dev.reload_debounce_ms"), "{value}: {error}");
        }
    }

    /// ENG-042, ENG-047, ENG-140: the worker pool's keys load with their defaults, accept their range ends, and
    /// refuse values outside them at start-up.
    #[test]
    fn eng_140_task_pool_keys_have_their_defaults_and_ranges() {
        use cs_engine::tasks::PoolConfig;
        assert_eq!(load(&[]).unwrap().tasks, PoolConfig::default());
        let low = load(&[
            "engine.workers=0",
            "engine.task_queue_max=1024",
            "engine.inflight_mib=64",
        ])
        .unwrap()
        .tasks;
        assert_eq!(low, PoolConfig::new(0, 1_024, 64).unwrap());
        let high = load(&[
            "engine.workers=64",
            "engine.task_queue_max=1048576",
            "engine.inflight_mib=8192",
        ])
        .unwrap()
        .tasks;
        assert_eq!(
            (high.workers(), high.task_queue_max(), high.inflight_mib()),
            (64, 1_048_576, 8_192)
        );
        assert_eq!(load(&["engine.workers=3"]).unwrap().tasks.worker_threads(16), 3);
        for value in [
            "engine.workers=-1",
            "engine.workers=65",
            "engine.workers=1.5",
            "engine.task_queue_max=1023",
            "engine.task_queue_max=1048577",
            "engine.inflight_mib=63",
            "engine.inflight_mib=8193",
        ] {
            let error = load(&[value]).unwrap_err();
            let key = value.split('=').next().unwrap_or_default();
            assert!(error.contains(key), "{value}: {error}");
        }
    }

    /// ENG-061, ENG-062, ENG-065, ENG-140, PKG-073: `assets.keep_s`, `assets.max_entries`, `assets.max_asset_mib`
    /// and the eleven `memory.*_mib` keys load with their defaults into the asset manager's limits, accept their range
    /// ends, and refuse values outside them at start-up.
    #[test]
    fn eng_140_asset_and_memory_keys_have_their_defaults_and_ranges() {
        let defaults = load(&[]).unwrap().assets;
        assert_eq!(defaults, AssetConfig::default());
        assert_eq!(defaults.keep(), Duration::from_secs(10));
        assert_eq!(defaults.max_entries(), 131_072);
        assert_eq!(defaults.max_asset_bytes(), 256 << 20);
        for budget in Budget::ALL {
            assert_eq!(
                defaults.budget(budget),
                u64::from(budget.default_mib()) << 20,
                "{}",
                budget.name()
            );
        }
        let names: Vec<String> = MEMORY_KEYS
            .iter()
            .map(|(name, _, _, budget)| {
                assert_eq!(*name, format!("{}_mib", budget.name()));
                format!("memory.{name}")
            })
            .collect();
        assert_eq!(names.len(), Budget::ALL.len());

        let low: Vec<String> = [
            "assets.keep_s=0",
            "assets.max_entries=4096",
            "assets.max_asset_mib=1",
        ]
        .into_iter()
        .map(str::to_owned)
        .chain(names.iter().map(|key| format!("{key}=16")))
        .collect();
        let low = load(&low.iter().map(String::as_str).collect::<Vec<_>>())
            .unwrap()
            .assets;
        assert_eq!(low.keep(), Duration::ZERO);
        assert_eq!(low.max_entries(), 4_096);
        assert_eq!(low.max_asset_bytes(), 1 << 20);
        let high: Vec<String> = ["assets.keep_s=600", "assets.max_entries=1048576"]
            .into_iter()
            .map(str::to_owned)
            .chain(names.iter().map(|key| format!("{key}=65536")))
            .collect();
        let high = load(&high.iter().map(String::as_str).collect::<Vec<_>>())
            .unwrap()
            .assets;
        assert_eq!(high.keep(), Duration::from_secs(600));
        assert_eq!(high.max_entries(), 1_048_576);
        for budget in Budget::ALL {
            assert_eq!(low.budget(budget), 16 << 20, "{}", budget.name());
            assert_eq!(high.budget(budget), 65_536 << 20, "{}", budget.name());
        }
        // Each budget's key sizes its own budget.
        let sound = load(&["memory.sound_mib=100", "assets.keep_s=2.5"])
            .unwrap()
            .assets;
        assert_eq!(sound.budget(Budget::Sound), 100 << 20);
        assert_eq!(sound.budget(Budget::Stream), 32 << 20);
        assert_eq!(sound.keep(), Duration::from_millis(2_500));

        let mut refused = vec![
            "assets.keep_s=-0.1".to_owned(),
            "assets.keep_s=600.5".to_owned(),
            "assets.max_entries=4095".to_owned(),
            "assets.max_entries=1048577".to_owned(),
            "assets.max_entries=5000.5".to_owned(),
            "assets.max_asset_mib=0".to_owned(),
            "assets.max_asset_mib=257".to_owned(),
        ];
        for key in &names {
            refused.push(format!("{key}=15"));
            refused.push(format!("{key}=65537"));
        }
        for value in &refused {
            let error = load(&[value]).unwrap_err();
            let key = value.split('=').next().unwrap_or_default();
            assert!(error.contains(key), "{value}: {error}");
        }
    }

    #[test]
    fn arch_061_schema_lists_declared_keys() {
        let reg = registry().unwrap();
        let mut out = Vec::new();
        reg.write_schema(&mut out).unwrap();
        let schema = String::from_utf8(out).unwrap();

        for key in [
            "log.level",
            "log.filter",
            "log.files",
            "log.file_mib",
            "log.max_files",
            "log.max_file_mib",
            "window.width",
            "window.height",
            "window.mode",
            "engine.max_step",
            "engine.hidden_hz",
            "engine.headless_hz",
            "engine.long_frame_ms",
            "engine.rtt_interval",
            "engine.recv_queue_max",
            "engine.recv_queue_mib",
            "engine.backlog_warn_s",
            "engine.send_queue_mib",
            "engine.send_stall_s",
            "frame.vsync",
            "frame.fps_cap",
            "engine.workers",
            "engine.task_queue_max",
            "engine.inflight_mib",
            "engine.log_queue",
            "engine.apply_ms",
            "engine.apply_loading_ms",
            "engine.loading_wait_ms",
            "engine.dispatch_max",
            "engine.dispatch_ms",
            "engine.dispatch_loading_ms",
            "engine.send_batch_max",
            "dev.reload_debounce_ms",
            "assets.keep_s",
            "assets.max_entries",
            "assets.max_asset_mib",
            "memory.texture_mib",
            "memory.mesh_mib",
            "memory.character_mib",
            "memory.terrain_mib",
            "memory.zone_mib",
            "memory.effect_mib",
            "memory.sound_mib",
            "memory.stream_mib",
            "memory.ui_mib",
            "memory.data_mib",
            "memory.renderer_mib",
        ] {
            assert!(schema.contains(key), "schema missing {key}:\n{schema}");
        }
    }

    #[test]
    fn plat_041_window_mode_and_fps_cap_conversions() {
        let reg = registry().unwrap();
        let overrides = [
            OsStr::new("window.mode=exclusive"),
            OsStr::new("window.width=1920"),
            OsStr::new("window.height=1080"),
            OsStr::new("frame.fps_cap=60"),
            OsStr::new("engine.max_step=0.05"),
            OsStr::new("frame.vsync=false"),
        ];
        let cfg = reg
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &overrides)
            .unwrap();
        let settings = ClientSettings::from_config(&cfg).unwrap();

        assert_eq!(
            settings.render.window_mode,
            WindowMode::Exclusive {
                monitor: MonitorChoice::Current,
                video_mode: VideoModeRequest {
                    size: PixelSize::new(1920, 1080),
                    refresh_millihertz: None,
                },
            }
        );
        assert_eq!(settings.max_step(), Duration::from_millis(50));
        assert!(!settings.render.vsync);
        assert_eq!(
            settings.render.fps_cap,
            FrameRateCap::Hz(NonZeroU32::new(60).unwrap())
        );
    }
}

#[cfg(test)]
mod settings_schema_tests {
    #[test]
    fn t_set_01_configuration_and_player_setting_keys_are_distinct() {
        use cs_profile::{Profile, engine, settings_schema};
        let profile = Profile::defaults(
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        );
        let settings = settings_schema::schema(&profile);
        let mut config = Vec::new();
        super::registry().unwrap().write_schema(&mut config).unwrap();
        for key in std::str::from_utf8(&config)
            .unwrap()
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            assert!(!settings.contains_key(key), "{key} is also a player setting");
        }
    }
}
