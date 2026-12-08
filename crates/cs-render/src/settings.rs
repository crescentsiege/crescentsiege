//! Config keys and profile registrations for the renderer (REN-004, ARCH-041/042).

use std::num::NonZeroU32;

use cs_platform::clock::FrameRateCap;
use cs_platform::config::{Config, Key, Kind, Value};
use cs_platform::window::{MonitorChoice, PixelSize, VideoModeRequest, WindowMode};
use cs_profile::Profile;
use cs_profile::engine::render::{
    COLOR_PIPELINE, DEFAULT_NORMALIZE_NORMALS, MULTISAMPLING, NORMALIZE_NORMALS, PIXEL_CENTER_OFFSET,
};

pub use cs_profile::engine::render::register_settings as register_profile;

use crate::ColourPipeline;

const QUALITY_LEVELS: &[&str] = &["low", "medium", "high"];

const MIN_BRIGHTNESS: f64 = 0.1;
const MAX_BRIGHTNESS: f64 = 4.0;
pub const DEFAULT_UPLOAD_BUDGET: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Multisampling {
    #[default]
    Off,
    X2,
    X4,
}

impl Multisampling {
    pub fn sample_count(self) -> u32 {
        match self {
            Self::Off => 1,
            Self::X2 => 2,
            Self::X4 => 4,
        }
    }

    fn parse(value: &str) -> Result<Self, SettingsError> {
        match value {
            "off" => Ok(Self::Off),
            "2x" => Ok(Self::X2),
            "4x" => Ok(Self::X4),
            _ => Err(SettingsError(MULTISAMPLING)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Brightness(f32);

impl Brightness {
    pub fn new(exponent: f64) -> Result<Self, SettingsError> {
        if (MIN_BRIGHTNESS..=MAX_BRIGHTNESS).contains(&exponent) {
            Ok(Self(exponent as f32))
        } else {
            Err(SettingsError("render.brightness"))
        }
    }

    pub fn exponent(self) -> f32 {
        self.0
    }
}

impl Default for Brightness {
    fn default() -> Self {
        Self(1.0)
    }
}

/// The profile's projection correction in physical pixels. Unregistered profiles use zero.
pub fn pixel_center_offset(profile: &Profile) -> f32 {
    profile.float(PIXEL_CENTER_OFFSET).unwrap_or_default() as f32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileSettings {
    pub color_pipeline: ColourPipeline,
    pub normalize_normals: bool,
    pub multisampling: Multisampling,
}

impl ProfileSettings {
    /// Extracts the renderer's options from a profile loaded with [`register_profile`].
    pub fn from_profile(profile: &Profile) -> Result<Self, SettingsError> {
        let color_pipeline = match profile.str(COLOR_PIPELINE) {
            Some("gamma") => ColourPipeline::Gamma,
            Some("linear") => ColourPipeline::Linear,
            _ => return Err(SettingsError(COLOR_PIPELINE)),
        };
        Ok(Self {
            color_pipeline,
            normalize_normals: profile
                .bool(NORMALIZE_NORMALS)
                .ok_or(SettingsError(NORMALIZE_NORMALS))?,
            multisampling: Multisampling::parse(
                profile.str(MULTISAMPLING).ok_or(SettingsError(MULTISAMPLING))?,
            )?,
        })
    }
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            color_pipeline: ColourPipeline::Gamma,
            normalize_normals: DEFAULT_NORMALIZE_NORMALS,
            multisampling: Multisampling::Off,
        }
    }
}

/// Settings that affect the render targets or the final pass.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RenderOptions {
    pub color_pipeline: ColourPipeline,
    pub multisampling: Multisampling,
    pub brightness: Brightness,
}

/// Texture quality, ordered from lowest to highest (TEX-012).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    Low,
    Medium,
    High,
}

impl Quality {
    fn parse(value: &str, key: &'static str) -> Result<Self, SettingsError> {
        match value {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            _ => Err(SettingsError(key)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("missing or invalid renderer setting {0}")]
pub struct SettingsError(&'static str);

/// Player settings shared by the window loop and renderer.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderSettings {
    pub resolution: PixelSize,
    pub window_mode: WindowMode,
    pub vsync: bool,
    pub fps_cap: FrameRateCap,
    pub texture_quality: Quality,
    pub view_distance: u32,
    pub effect_detail: Quality,
    pub multisampling: Option<Multisampling>,
    pub brightness: Brightness,
    pub upload_budget: usize,
}

/// Config keys to include in the program's [`cs_platform::config::Registry`].
pub fn config_keys() -> impl IntoIterator<Item = Key> {
    [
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
            Kind::Enum(&["windowed", "borderless", "exclusive"]),
            "windowed",
            "Initial window display mode (windowed, borderless, exclusive).",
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
            "render",
            "texture_quality",
            Kind::Enum(QUALITY_LEVELS),
            "high",
            "Texture quality.",
        ),
        Key::new(
            "render",
            "view_distance",
            Kind::Integer(1..=100_000),
            "500",
            "View distance in metres.",
        ),
        Key::new(
            "render",
            "effect_detail",
            Kind::Enum(QUALITY_LEVELS),
            "high",
            "Visual effect detail.",
        ),
        Key::new(
            "render",
            "multisampling",
            Kind::Enum(&["profile", "off", "2x", "4x"]),
            "profile",
            "Multisampling override (profile, off, 2x, 4x).",
        ),
        Key::new(
            "render",
            "brightness",
            Kind::Float(MIN_BRIGHTNESS..=MAX_BRIGHTNESS),
            "1.0",
            "Final display brightness exponent (1.0 for no adjustment).",
        ),
        Key::new(
            "render",
            "upload_budget_mib",
            Kind::Integer(1..=1024),
            "32",
            "Maximum data uploaded per frame in MiB.",
        ),
    ]
}

impl RenderSettings {
    pub fn from_config<S>(config: &Config<S>) -> Result<Self, SettingsError> {
        let value = |key| config.get(key).map(cs_platform::config::Entry::value);
        let integer = |key| match value(key) {
            Some(Value::Integer(n)) => u32::try_from(*n).map_err(|_| SettingsError(key)),
            _ => Err(SettingsError(key)),
        };
        let variant = |key| match value(key) {
            Some(Value::Enum(s)) => Ok(*s),
            _ => Err(SettingsError(key)),
        };
        let resolution = PixelSize::new(integer("window.width")?, integer("window.height")?);
        let window_mode = match variant("window.mode")? {
            "windowed" => WindowMode::Windowed {
                size: Some(resolution),
            },
            "borderless" => WindowMode::Borderless {
                monitor: MonitorChoice::Current,
            },
            "exclusive" => WindowMode::Exclusive {
                monitor: MonitorChoice::Current,
                video_mode: VideoModeRequest {
                    size: resolution,
                    refresh_millihertz: None,
                },
            },
            _ => return Err(SettingsError("window.mode")),
        };
        let vsync = match value("frame.vsync") {
            Some(Value::Bool(vsync)) => *vsync,
            _ => return Err(SettingsError("frame.vsync")),
        };
        let fps_cap =
            NonZeroU32::new(integer("frame.fps_cap")?).map_or(FrameRateCap::Unlimited, FrameRateCap::Hz);
        let multisampling = match variant(MULTISAMPLING)? {
            "profile" => None,
            samples => Some(Multisampling::parse(samples)?),
        };
        let brightness = match value("render.brightness") {
            Some(Value::Float(exponent)) => Brightness::new(*exponent)?,
            _ => return Err(SettingsError("render.brightness")),
        };
        Ok(Self {
            resolution,
            window_mode,
            vsync,
            fps_cap,
            texture_quality: Quality::parse(variant("render.texture_quality")?, "render.texture_quality")?,
            view_distance: integer("render.view_distance")?,
            effect_detail: Quality::parse(variant("render.effect_detail")?, "render.effect_detail")?,
            multisampling,
            brightness,
            upload_budget: integer("render.upload_budget_mib")? as usize * 1024 * 1024,
        })
    }

    pub fn render_options(&self, profile: ProfileSettings) -> RenderOptions {
        RenderOptions {
            color_pipeline: profile.color_pipeline,
            multisampling: self.multisampling.unwrap_or(profile.multisampling),
            brightness: self.brightness,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;

    use cs_platform::config::{LoadOptions, Registry};
    use cs_profile::{EngineTables, MemorySource};

    use super::*;

    #[test]
    fn arch_041_042_renderer_profile_registers_neutral_defaults_and_switches() {
        let schema = cs_profile::ProfileSchema::from_registrars(&[register_profile]).unwrap();
        let tables = EngineTables::new();
        let empty = Profile::defaults(&schema, &tables);
        assert_eq!(
            ProfileSettings::from_profile(&empty).unwrap(),
            ProfileSettings::default()
        );
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                r#"
                name = "test-render"
                version = "0.1.0"
                profile_api = "1.0"
                [parts]
                values = ["render"]
            "#,
            )
            .with(
                "profile/render.toml",
                r#"
                color_pipeline = "linear"
                normalize_normals = false
                multisampling = "4x"
            "#,
            );
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        assert_eq!(
            ProfileSettings::from_profile(&profile).unwrap(),
            ProfileSettings {
                color_pipeline: ColourPipeline::Linear,
                normalize_normals: false,
                multisampling: Multisampling::X4,
            },
        );
    }

    #[test]
    fn ren_003_004_player_defaults_and_multisampling_override() {
        let registry = Registry::<cs_platform::config::Player>::new(config_keys()).unwrap();
        let profile = ProfileSettings {
            multisampling: Multisampling::X4,
            ..Default::default()
        };
        let config = registry
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &[])
            .unwrap();
        let settings = RenderSettings::from_config(&config).unwrap();
        assert_eq!(settings.upload_budget, DEFAULT_UPLOAD_BUDGET);
        assert_eq!(settings.brightness, Brightness::default());
        assert_eq!(settings.render_options(profile).multisampling, Multisampling::X4);
        let config = registry
            .load_with_env(
                LoadOptions::default(),
                &BTreeMap::new(),
                &[
                    OsStr::new("render.multisampling=2x"),
                    OsStr::new("render.brightness=0.5"),
                ],
            )
            .unwrap();
        let settings = RenderSettings::from_config(&config).unwrap();
        assert_eq!(settings.render_options(profile).multisampling, Multisampling::X2);
        assert_eq!(settings.brightness.exponent(), 0.5);
        assert!(Brightness::new(f64::NAN).is_err());
        assert!(
            registry
                .load_with_env(
                    LoadOptions::default(),
                    &BTreeMap::new(),
                    &[OsStr::new("render.brightness=0")],
                )
                .is_err()
        );
    }
}
