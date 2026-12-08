//! Viewer configuration schema and typed settings (ARCH-060, ARCH-061, ARCH-062, PKG-073).

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use cs_pack_core::Limits;
use cs_platform::clock::FrameRateCap;
use cs_platform::config::{self, Config, Key, Kind, Registry, Value};
use cs_platform::log::LogSettings;
use cs_platform::paths::Paths;
use cs_platform::window::{MonitorChoice, PixelSize, VideoModeRequest, WindowMode};

/// Default configuration file name in the settings folder.
pub const CONFIG_FILE_NAME: &str = "viewer.toml";

const WINDOW_MODES: &[&str] = &["windowed", "borderless", "exclusive"];

/// The range of `engine.max_step`, in seconds, as the client's: 1/60 to 1 (Q-1569).
///
/// Values are parsed and compared as f64, so the floor is the f64 nearest 1/60 (0.016666666666666666), just below
/// the exact 1/60: `0.016666667`, the nearest f32 to 1/60 written out, is above it and accepted.
const MAX_STEP_RANGE: std::ops::RangeInclusive<f64> = 1.0 / 60.0..=1.0;

/// Declares every `cs-viewer` configuration key once with its type, default, range and description.
pub fn registry() -> Result<Registry, config::Error> {
    Registry::new([
        Key::new(
            "log",
            "level",
            Kind::String,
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
            "max_files",
            Kind::Integer(1..=100),
            "5",
            "Maximum number of rotated log files to retain.",
        ),
        Key::new(
            "log",
            "max_file_mib",
            Kind::Integer(1..=1024),
            "10",
            "Maximum size of each log file in MiB before rotation.",
        ),
        Key::new(
            "window",
            "width",
            Kind::Integer(1..=i64::from(PixelSize::MAX_DIMENSION)),
            "1280",
            "Initial window width in physical pixels.",
        ),
        Key::new(
            "window",
            "height",
            Kind::Integer(1..=i64::from(PixelSize::MAX_DIMENSION)),
            "720",
            "Initial window height in physical pixels.",
        ),
        Key::new(
            "window",
            "mode",
            Kind::Enum(WINDOW_MODES),
            "windowed",
            "Initial window display mode (windowed, borderless, exclusive).",
        ),
        Key::new(
            "engine",
            "max_step",
            Kind::Float(MAX_STEP_RANGE),
            "0.1",
            "Maximum clamped simulation step per frame in seconds (as the client's, ENG-021).",
        ),
        Key::new(
            "frame",
            "vsync",
            Kind::Bool,
            "true",
            "Enable vertical synchronization.",
        ),
        Key::new(
            "frame",
            "fps_cap",
            Kind::Integer(0..=1_000),
            "0",
            "Maximum frame rate in frames per second (0 for unlimited).",
        ),
        Key::new(
            "pack",
            "max_asset_size",
            Kind::Integer(1..=i64::MAX),
            "268435456",
            "Maximum uncompressed asset size in bytes (PKG-073).",
        ),
        Key::new(
            "pack",
            "max_manifest_size",
            Kind::Integer(1..=i64::MAX),
            "67108864",
            "Maximum uncompressed manifest size in bytes (PKG-073).",
        ),
        Key::new(
            "pack",
            "max_assets_per_package",
            Kind::Integer(1..=100_000_000),
            "1000000",
            "Maximum asset entries per package manifest (PKG-073).",
        ),
        Key::new(
            "pack",
            "max_packages_per_release",
            Kind::Integer(1..=10_000),
            "64",
            "Maximum packages per release manifest (PKG-073).",
        ),
        Key::new(
            "viewer",
            "grid_half_extent",
            Kind::Integer(1..=250),
            "20",
            "Ground grid half-extent in metres along X and Z.",
        ),
        Key::new(
            "viewer",
            "fly_speed",
            Kind::Float(0.1..=500.0),
            "5.0",
            "Base free-fly camera speed in metres per second.",
        ),
    ])
}

/// Returns `paths.settings().join("viewer.toml")` unless the file does not exist.
pub fn existing_config_file(paths: &Paths) -> Option<PathBuf> {
    let path = paths.settings().join(CONFIG_FILE_NAME);
    match std::fs::metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        _ => Some(path),
    }
}

/// Parsed `window.mode` enum value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowModeSetting {
    Windowed,
    Borderless,
    Exclusive,
}

/// Typed effective settings extracted from a validated [`Config`].
#[derive(Debug, Clone, PartialEq)]
pub struct ViewerSettings {
    pub log_level: String,
    pub log_filter: Option<String>,
    pub log_max_files: usize,
    pub log_max_file_mib: u64,
    pub window_width: u32,
    pub window_height: u32,
    pub window_mode: WindowModeSetting,
    /// The dt clamp, `engine.max_step`, to whole nanoseconds.
    pub max_step: Duration,
    pub frame_vsync: bool,
    pub frame_fps_cap: u32,
    pub pack_limits: Limits,
    pub grid_half_extent: i32,
    pub fly_speed: f32,
}

impl ViewerSettings {
    /// Extracts typed viewer settings from a validated platform [`Config`].
    pub fn from_config(cfg: &Config) -> Result<Self, String> {
        let log_level = get_string(cfg, "log.level")?;
        let raw_filter = get_string(cfg, "log.filter")?;
        let log_filter = (!raw_filter.trim().is_empty()).then_some(raw_filter);

        let log_max_files = usize::try_from(get_integer(cfg, "log.max_files")?)
            .map_err(|_| "log.max_files out of range".to_owned())?;
        let log_max_file_mib = u64::try_from(get_integer(cfg, "log.max_file_mib")?)
            .map_err(|_| "log.max_file_mib out of range".to_owned())?;

        let window_width = u32::try_from(get_integer(cfg, "window.width")?)
            .map_err(|_| "window.width out of range".to_owned())?;
        let window_height = u32::try_from(get_integer(cfg, "window.height")?)
            .map_err(|_| "window.height out of range".to_owned())?;
        let window_mode = match get_enum(cfg, "window.mode")? {
            "windowed" => WindowModeSetting::Windowed,
            "borderless" => WindowModeSetting::Borderless,
            "exclusive" => WindowModeSetting::Exclusive,
            other => return Err(format!("unexpected window.mode value: {other}")),
        };

        // In the registry's range (1/60 to 1 s), seconds × 10⁹ rounds to whole nanoseconds and fits a u64.
        let max_step = Duration::from_nanos((get_float(cfg, "engine.max_step")? * 1e9).round() as u64);
        let frame_vsync = get_bool(cfg, "frame.vsync")?;
        let frame_fps_cap = u32::try_from(get_integer(cfg, "frame.fps_cap")?)
            .map_err(|_| "frame.fps_cap out of range".to_owned())?;

        let pack_limits = Limits {
            max_asset_size: u64::try_from(get_integer(cfg, "pack.max_asset_size")?)
                .map_err(|_| "pack.max_asset_size out of range".to_owned())?,
            max_manifest_size: u64::try_from(get_integer(cfg, "pack.max_manifest_size")?)
                .map_err(|_| "pack.max_manifest_size out of range".to_owned())?,
            max_assets_per_package: usize::try_from(get_integer(cfg, "pack.max_assets_per_package")?)
                .map_err(|_| "pack.max_assets_per_package out of range".to_owned())?,
            max_packages_per_release: usize::try_from(get_integer(cfg, "pack.max_packages_per_release")?)
                .map_err(|_| "pack.max_packages_per_release out of range".to_owned())?,
        };

        let grid_half_extent = i32::try_from(get_integer(cfg, "viewer.grid_half_extent")?)
            .map_err(|_| "viewer.grid_half_extent out of range".to_owned())?;
        let fly_speed = get_float(cfg, "viewer.fly_speed")? as f32;

        Ok(Self {
            log_level,
            log_filter,
            log_max_files,
            log_max_file_mib,
            window_width,
            window_height,
            window_mode,
            max_step,
            frame_vsync,
            frame_fps_cap,
            pack_limits,
            grid_half_extent,
            fly_speed,
        })
    }

    /// Builds platform [`LogSettings`] writing rotated logs into `logs_dir`.
    pub fn log_settings(&self, logs_dir: PathBuf) -> LogSettings {
        LogSettings {
            level: self.log_level.clone(),
            filter: self.log_filter.clone(),
            console: true,
            file_dir: Some(logs_dir),
            file_prefix: "cs-viewer".to_owned(),
            max_file_bytes: self.log_max_file_mib.saturating_mul(1024 * 1024),
            max_files: self.log_max_files,
            ..LogSettings::default()
        }
    }

    /// Converts window settings into a [`WindowMode`].
    pub fn window_mode(&self) -> WindowMode {
        let size = PixelSize::new(self.window_width, self.window_height);
        match self.window_mode {
            WindowModeSetting::Windowed => WindowMode::Windowed { size: Some(size) },
            WindowModeSetting::Borderless => WindowMode::Borderless {
                monitor: MonitorChoice::Current,
            },
            WindowModeSetting::Exclusive => WindowMode::Exclusive {
                monitor: MonitorChoice::Current,
                video_mode: VideoModeRequest {
                    size,
                    refresh_millihertz: None,
                },
            },
        }
    }

    pub fn render_settings(&self) -> cs_render::RenderSettings {
        cs_render::RenderSettings {
            resolution: PixelSize::new(self.window_width, self.window_height),
            window_mode: self.window_mode(),
            vsync: self.frame_vsync,
            fps_cap: self.fps_cap(),
            texture_quality: cs_render::settings::Quality::High,
            view_distance: 2000,
            effect_detail: cs_render::settings::Quality::High,
            multisampling: None,
            brightness: cs_render::Brightness::default(),
            upload_budget: cs_render::settings::DEFAULT_UPLOAD_BUDGET,
        }
    }

    /// Maximum clamped frame step duration.
    pub fn max_step(&self) -> Duration {
        self.max_step
    }

    /// Frame rate cap.
    pub fn fps_cap(&self) -> FrameRateCap {
        NonZeroU32::new(self.frame_fps_cap).map_or(FrameRateCap::Unlimited, FrameRateCap::Hz)
    }
}

fn get_string(cfg: &Config, key: &str) -> Result<String, String> {
    match cfg.get(key).map(config::Entry::value) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(format!("missing or non-string config key {key:?}")),
    }
}

fn get_integer(cfg: &Config, key: &str) -> Result<i64, String> {
    match cfg.get(key).map(config::Entry::value) {
        Some(Value::Integer(n)) => Ok(*n),
        _ => Err(format!("missing or non-integer config key {key:?}")),
    }
}

fn get_float(cfg: &Config, key: &str) -> Result<f64, String> {
    match cfg.get(key).map(config::Entry::value) {
        Some(Value::Float(v)) => Ok(*v),
        _ => Err(format!("missing or non-float config key {key:?}")),
    }
}

fn get_bool(cfg: &Config, key: &str) -> Result<bool, String> {
    match cfg.get(key).map(config::Entry::value) {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(format!("missing or non-bool config key {key:?}")),
    }
}

fn get_enum(cfg: &Config, key: &str) -> Result<&'static str, String> {
    match cfg.get(key).map(config::Entry::value) {
        Some(Value::Enum(v)) => Ok(*v),
        _ => Err(format!("missing or non-enum config key {key:?}")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;

    use cs_platform::config::LoadOptions;

    use super::*;

    #[test]
    fn t_arch_06_registry_defaults_and_schema() {
        let reg = registry().unwrap();
        let cfg = reg
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &[])
            .unwrap();
        let settings = ViewerSettings::from_config(&cfg).unwrap();

        assert_eq!(settings.log_level, "info");
        assert_eq!(settings.window_width, 1280);
        assert_eq!(settings.window_height, 720);
        assert_eq!(settings.window_mode, WindowModeSetting::Windowed);
        assert_eq!(settings.grid_half_extent, 20);
        assert!((settings.fly_speed - 5.0).abs() < f32::EPSILON);
        assert_eq!(settings.pack_limits, Limits::default());
        assert_eq!(settings.max_step(), Duration::from_millis(100));

        let mut out = Vec::new();
        reg.write_schema(&mut out).unwrap();
        let schema = String::from_utf8(out).unwrap();
        for key in [
            "log.level",
            "window.width",
            "frame.vsync",
            "engine.max_step",
            "pack.max_asset_size",
            "viewer.grid_half_extent",
            "viewer.fly_speed",
        ] {
            assert!(schema.contains(key), "schema missing {key}:\n{schema}");
        }
    }

    #[test]
    fn t_arch_06_rejects_unknown_or_out_of_range_values() {
        let reg = registry().unwrap();
        assert!(
            reg.load_with_env(
                LoadOptions::default(),
                &BTreeMap::new(),
                &[OsStr::new("viewer.bogus=1")],
            )
            .is_err()
        );
        assert!(
            reg.load_with_env(
                LoadOptions::default(),
                &BTreeMap::new(),
                &[OsStr::new("viewer.grid_half_extent=0")],
            )
            .is_err()
        );
    }

    /// The viewer's step clamp shares the client's key: `engine.max_step` in seconds, 1/60 to 1 (Q-1569); the old
    /// `frame.max_step_ms` is an unknown key.
    #[test]
    fn eng_021_viewer_max_step_is_engine_max_step_in_seconds() {
        let reg = registry().unwrap();
        let load = |value: &str| {
            reg.load_with_env(LoadOptions::default(), &BTreeMap::new(), &[OsStr::new(value)])
                .map_err(|error| error.to_string())
                .and_then(|cfg| ViewerSettings::from_config(&cfg))
        };
        assert_eq!(
            load("engine.max_step=0.05").unwrap().max_step(),
            Duration::from_millis(50)
        );
        assert!(load("engine.max_step=1.5").is_err());
        assert!(load("engine.max_step=0.001").is_err());
        // Q-1569: the floor is 1/60 s. `0.016666667`, the nearest f32 to 1/60, is accepted; just below is refused
        // by the range.
        for value in ["engine.max_step=0.016666667", "engine.max_step=0.0166666667"] {
            assert_eq!(
                load(value).unwrap().max_step(),
                Duration::from_nanos(16_666_667),
                "{value}"
            );
        }
        for value in [
            "engine.max_step=0.016666666",
            "engine.max_step=0.016",
            "engine.max_step=0.01",
        ] {
            let error = load(value).unwrap_err();
            assert!(error.contains("engine.max_step"), "{value}: {error}");
            assert!(error.contains("expected float with range"), "{value}: {error}");
        }
        assert!(
            load("frame.max_step_ms=50")
                .unwrap_err()
                .contains("frame.max_step_ms")
        );
    }
}
