//! Version 1 TOML environment assets (ENV-010 through ENV-012).

use serde::{Deserialize, Serialize};

mod parse;

pub use parse::{Error, parse, validate};

pub const ASSET_KIND: &str = "environment";
pub const FORMAT_VERSION: u32 = 1;
pub const DEFAULT_DAY_LENGTH: u32 = 86_400;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Colour(pub [u8; 4]);

impl Colour {
    pub const WHITE: Self = Self([255; 4]);
    pub const BLACK: Self = Self([0, 0, 0, 255]);
    pub const TRANSPARENT: Self = Self([0; 4]);
}

impl Serialize for Colour {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let [r, g, b, a] = self.0;
        serializer.collect_str(&format_args!("#{r:02X}{g:02X}{b:02X}{a:02X}"))
    }
}

impl<'de> Deserialize<'de> for Colour {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let invalid = || serde::de::Error::custom("expected a #RRGGBBAA colour");
        let [b'#', r, rr, g, gg, b, bb, a, aa] = *text.as_bytes() else {
            return Err(invalid());
        };
        let mut channels = [0; 4];
        for (channel, [high, low]) in channels.iter_mut().zip([[r, rr], [g, gg], [b, bb], [a, aa]]) {
            let high = char::from(high).to_digit(16).ok_or_else(invalid)?;
            let low = char::from(low).to_digit(16).ok_or_else(invalid)?;
            *channel = (high * 16 + low) as u8;
        }
        Ok(Self(channels))
    }
}

/// A version 1 asset, with all defaults resolved.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Environment {
    pub format: u32,
    pub sky: Sky,
    pub initial: Initial,
    #[serde(rename = "change")]
    pub changes: Vec<Change>,
    pub lights: Lights,
    pub fog: Fog,
    pub weather: Weather,
}

impl Environment {
    /// Serializes in a stable field order, including all resolved defaults.
    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Sky {
    pub sun_disc: String,
    pub sun_glow: String,
    pub sun_flare: String,
    pub moon: String,
    pub moon_grid: [u8; 2],
    pub moon_size: f32,
    pub moon_offset: f32,
    pub moon_phase_per_month: u16,
    pub sun_offset: f32,
    pub clouds: Vec<String>,
    pub cloud_rotation: f32,
    pub cloud_scroll: [[f32; 2]; 2],
    pub cloud_scroll_step: f32,
    pub stars_max: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct SunPart {
    pub colour: Colour,
    pub size: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct LightColours {
    pub diffuse: Colour,
    pub ambient: Colour,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Initial {
    pub sky_colour: Colour,
    pub fog_colour: Colour,
    pub sun_disc: SunPart,
    pub sun_glow: SunPart,
    pub sun_flare: SunPart,
    pub cloud_colour_1: Colour,
    pub cloud_colour_2: Colour,
    pub cloud_textures: [u8; 2],
    pub light_sun: LightColours,
    pub light_support: LightColours,
    pub light_camera: LightColours,
    pub stars: u16,
    pub moon_phase: u16,
}

/// A civil clock time (seconds on a 24-hour dial), or literal game seconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScheduleTime {
    Clock(u32),
    Seconds(u32),
}

impl ScheduleTime {
    pub fn game_seconds(self, day_length: u32) -> f64 {
        match self {
            Self::Clock(civil) => f64::from(civil) * f64::from(day_length) / 86_400.0,
            Self::Seconds(seconds) => f64::from(seconds),
        }
    }
}

impl Serialize for ScheduleTime {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Clock(s) => {
                serializer.collect_str(&format_args!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60))
            }
            Self::Seconds(s) => serializer.serialize_u32(s),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    SkyColour,
    FogColour,
    Stars,
    MoonPhase,
    SunDisc,
    SunGlow,
    SunFlare,
    // ENV-030 spells these with an underscore before the digit, which `snake_case` would drop.
    #[serde(rename = "cloud_colour_1")]
    CloudColour1,
    #[serde(rename = "cloud_colour_2")]
    CloudColour2,
    CloudTextures,
    LightSun,
    LightSupport,
    LightCamera,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    SkyColour {
        colour: Colour,
    },
    FogColour {
        colour: Colour,
    },
    Stars {
        count: u16,
    },
    MoonPhase,
    SunDisc {
        colour: Colour,
        size: f32,
    },
    SunGlow {
        colour: Colour,
        size: f32,
    },
    SunFlare {
        colour: Colour,
        size: f32,
    },
    #[serde(rename = "cloud_colour_1")]
    CloudColour1 {
        colour: Colour,
    },
    #[serde(rename = "cloud_colour_2")]
    CloudColour2 {
        colour: Colour,
    },
    CloudTextures {
        textures: [u8; 2],
    },
    LightSun {
        colour: Colour,
        ambient: Colour,
    },
    LightSupport {
        colour: Colour,
        ambient: Colour,
    },
    LightCamera {
        colour: Colour,
        ambient: Colour,
    },
}

impl Target {
    pub fn kind(self) -> ChangeKind {
        use ChangeKind as K;
        match self {
            Self::SkyColour { .. } => K::SkyColour,
            Self::FogColour { .. } => K::FogColour,
            Self::Stars { .. } => K::Stars,
            Self::MoonPhase => K::MoonPhase,
            Self::SunDisc { .. } => K::SunDisc,
            Self::SunGlow { .. } => K::SunGlow,
            Self::SunFlare { .. } => K::SunFlare,
            Self::CloudColour1 { .. } => K::CloudColour1,
            Self::CloudColour2 { .. } => K::CloudColour2,
            Self::CloudTextures { .. } => K::CloudTextures,
            Self::LightSun { .. } => K::LightSun,
            Self::LightSupport { .. } => K::LightSupport,
            Self::LightCamera { .. } => K::LightCamera,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Change {
    pub at: ScheduleTime,
    pub duration: f32,
    pub label: Option<String>,
    #[serde(flatten)]
    pub target: Target,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Lights {
    pub sun_base: [f32; 3],
    pub support_direction: [f32; 3],
    pub camera_offset: [f32; 3],
    pub camera_range: f32,
    pub camera_attenuation: [f32; 3],
    pub ambient: Colour,
    pub lightning: Lightning,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Lightning {
    pub duration: f32,
    pub split: f32,
    pub gain: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Fog {
    pub mode: FogMode,
    pub start: f32,
    pub density: f32,
    pub measure: FogMeasure,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FogMode {
    Linear,
    Exp,
    Exp2,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FogMeasure {
    Range,
    Depth,
}

pub const DEFAULT_RESTORE: [ChangeKind; 10] = [
    ChangeKind::SkyColour,
    ChangeKind::FogColour,
    ChangeKind::SunDisc,
    ChangeKind::SunGlow,
    ChangeKind::SunFlare,
    ChangeKind::CloudColour1,
    ChangeKind::CloudColour2,
    ChangeKind::LightSun,
    ChangeKind::LightSupport,
    ChangeKind::LightCamera,
];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Weather {
    #[serde(rename = "box")]
    pub box_size: f32,
    pub fade_in: f32,
    pub fade_out: f32,
    pub max_particles: u32,
    pub visibility_min: f32,
    pub visibility_ease: f32,
    pub change_delay: f32,
    pub change_duration: f32,
    pub restore_duration: f32,
    pub restore: Vec<ChangeKind>,
    pub restore_size: f32,
    pub darken_sky: [f32; 2],
    pub darken_light: f32,
    pub darken_clouds: [f32; 2],
    pub rain_colours: [Colour; 2],
    pub snow_texture: String,
    pub snow_address: SnowAddress,
    pub snow_border: Colour,
    pub snow_circle: [f32; 2],
    pub petal_textures: Vec<String>,
    pub petal_spin: f32,
    pub petal_reshape: f32,
    pub petal_drift: PetalDrift,
    pub petal_gust: PetalGust,
    pub clouds: Vec<WeatherClouds>,
    #[serde(rename = "preset")]
    pub presets: Vec<Preset>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnowAddress {
    Wrap,
    Clamp,
    Border,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PetalDrift {
    pub interval: [f32; 2],
    pub step: f32,
    pub steps: u32,
    pub rise: f32,
    pub rise_steps: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PetalGust {
    pub interval: [f32; 2],
    pub duration: f32,
    pub strength: [f32; 2],
    pub strength_step: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct WeatherClouds {
    pub above: f32,
    pub textures: [u8; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Preset {
    pub id: u8,
    pub role: Role,
    pub intensity: [f32; 2],
    pub scale: f32,
    pub visibility: [f32; 2],
    pub rain: Option<Rain>,
    pub snow: Option<Snow>,
    pub petals: Option<Petals>,
    pub lightning: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Base,
    Clear,
    Wet,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Rain {
    pub density: [f32; 2],
    pub fall: [f32; 2],
    pub drift: [f32; 2],
    pub drift_random: [f32; 2],
    pub length: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Snow {
    pub density: [f32; 2],
    pub fall: [f32; 2],
    pub drift: [f32; 2],
    pub drift_random: [f32; 2],
    pub size: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Petals {
    pub density: [f32; 2],
    pub size: [f32; 2],
    pub fall: [f32; 2],
}
