//! Server zone data (`.cszsrv`, ZON-101 and SVD-010). Positions are in world metres.

use std::collections::BTreeMap;

use serde::Deserialize;

mod check;
mod read;

pub const SUFFIX: &str = ".cszsrv";
pub const FORMAT_VERSION: u32 = 1;
const MAX_SWITCHES: usize = 256;
/// SVD-010, ROM-042: the highest event room a spawn may name.
pub const MAX_ROOM: u16 = 250;
/// ZON-105: the most `[[surface]]` entries, triangles in one, and bytes in a name.
pub const MAX_SURFACES: usize = 64;
pub const MAX_SURFACE_TRIANGLES: usize = 4_096;
pub const MAX_SURFACE_NAME: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    #[error("{field}: {message}")]
    Field { field: String, message: String },
}

pub type Position = [f32; 3];
pub type Rect = [f32; 4];
pub type Circle = [f32; 3];

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZoneServer {
    pub format: u32,
    pub start: Start,
    pub events: Option<String>,
    pub walk_grid: Option<String>,
    #[serde(default, rename = "bind")]
    pub binds: Vec<Bind>,
    #[serde(default, rename = "warp")]
    pub warps: Vec<Warp>,
    #[serde(default, rename = "spawn")]
    pub spawns: Vec<Spawn>,
    #[serde(default, rename = "object")]
    pub objects: Vec<Object>,
    #[serde(default, rename = "area_event")]
    pub area_events: Vec<AreaEvent>,
    /// ZON-101 server-only areas (Q-1604): ZON-062 on the server returns them after the client zone's `AREA` codes.
    #[serde(default, rename = "area")]
    pub areas: Vec<ServerArea>,
    #[serde(default, rename = "switch", deserialize_with = "read::switches")]
    pub switches: Vec<Switch>,
    pub weather: Option<Weather>,
    /// ZON-105: surfaces that players walk on while a copy of a spawn naming one is present.
    #[serde(default, rename = "surface")]
    pub surfaces: Vec<Surface>,
}

/// ZON-105 `[[surface]]`: triangles in the model's own space (as a `walk_on` look's collision part), placed by each
/// copy's position, heading and scale.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Surface {
    pub name: String,
    /// Each triangle as nine numbers: three corners of x, y, z.
    #[serde(deserialize_with = "read::arrays")]
    pub triangles: Vec<[f32; 9]>,
}

impl ZoneServer {
    /// Read UTF-8 TOML and validate its contents. Asset and table lookups require package context.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, Error> {
        let data: Self = toml::from_slice(bytes)?;
        data.check()?;
        Ok(data)
    }
}

pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    ZoneServer::from_slice(bytes).map(|_| ())
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    #[serde(deserialize_with = "read::array")]
    pub position: Position,
    pub heading: f32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bind {
    pub id: u16,
    pub nation: u8,
    #[serde(deserialize_with = "read::array")]
    pub position: Position,
    pub heading: f32,
    pub radius: f32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Warp {
    pub id: u32,
    #[serde(default)]
    pub group: u32,
    pub trigger: Option<WarpTrigger>,
    pub name: Option<String>,
    pub notice: Option<String>,
    #[serde(default)]
    pub price: u32,
    pub to_zone: u16,
    #[serde(deserialize_with = "read::array")]
    pub to_position: Position,
    pub to_heading: Option<f32>,
    #[serde(default)]
    pub spread: f32,
    #[serde(default)]
    pub nations: Vec<u8>,
    #[serde(default)]
    pub min_level: u16,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum WarpTrigger {
    Rects {
        #[serde(deserialize_with = "read::arrays")]
        rects: Vec<Rect>,
    },
    Circle {
        #[serde(deserialize_with = "read::array")]
        circle: Circle,
    },
    Object {
        object: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spawn {
    pub template: u32,
    #[serde(default, deserialize_with = "read::optional_array")]
    pub position: Option<Position>,
    pub area: Option<SpawnArea>,
    #[serde(default = "default_count")]
    pub count: u16,
    #[serde(default)]
    pub heading: SpawnHeading,
    #[serde(default = "default_respawn")]
    pub respawn: f32,
    #[serde(default, rename = "move", deserialize_with = "read::symbol")]
    pub movement: SpawnMove,
    #[serde(default, deserialize_with = "read::arrays")]
    pub path: Vec<[f32; 2]>,
    #[serde(default, deserialize_with = "read::symbol")]
    pub respawn_mode: RespawnMode,
    #[serde(default, deserialize_with = "read::symbol")]
    pub placement: SpawnPlacement,
    #[serde(default, deserialize_with = "read::optional_array")]
    pub confine: Option<Rect>,
    pub zone_object: Option<u32>,
    /// SVD-010: overrides the template's NPC type for these copies; absent keeps the template's (Q-1749).
    #[serde(rename = "type")]
    pub npc_type: Option<u8>,
    /// SVD-010, ROM-002: the event room the copies belong to, 0 to [`MAX_ROOM`]: 0 = every room and the ordinary
    /// zone, n = only room n.
    #[serde(default)]
    pub room: u16,
    #[serde(default)]
    pub marks: BTreeMap<String, i32>,
    pub objective: Option<u32>,
    pub war: Option<u16>,
    /// SVD-010, SVD-012: the running index of this spawn's first copy; its copies take `id_index`, `id_index` + 1, …
    /// in copy order. Absent: the copies take indexes above every index the release gives (Q-2014).
    pub id_index: Option<u32>,
    /// NQS-002 (Q-2192): replaces the template's `talk_arg` (npc_combat) for these copies' talk; 0: their talk runs
    /// nothing. Absent keeps the template's.
    pub talk_arg: Option<u32>,
    /// ZON-105: the `[[surface]]` players walk on while a copy is present.
    pub surface: Option<String>,
}

const fn default_count() -> u16 {
    1
}

const fn default_respawn() -> f32 {
    60.0
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum SpawnArea {
    Rect {
        #[serde(deserialize_with = "read::array")]
        rect: Rect,
    },
    Circle {
        #[serde(deserialize_with = "read::array")]
        circle: Circle,
    },
}

impl SpawnArea {
    /// Corners of the rectangle or the circle's bounding square, in x/z.
    #[must_use]
    pub fn corners(self) -> [[f32; 2]; 4] {
        let [x1, z1, x2, z2] = match self {
            Self::Rect { rect } => rect,
            Self::Circle { circle: [x, z, r] } => [x - r, z - r, x + r, z + r],
        };
        [[x1, z1], [x1, z2], [x2, z1], [x2, z2]]
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(try_from = "HeadingValue")]
pub enum SpawnHeading {
    #[default]
    Random,
    Radians(f32),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum HeadingValue {
    Radians(f32),
    Word(String),
}

impl TryFrom<HeadingValue> for SpawnHeading {
    type Error = &'static str;

    fn try_from(value: HeadingValue) -> Result<Self, Self::Error> {
        match value {
            HeadingValue::Radians(radians) => Ok(Self::Radians(radians)),
            HeadingValue::Word(word) if word == "random" => Ok(Self::Random),
            HeadingValue::Word(_) => Err("expected heading in radians or random"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpawnMove {
    #[default]
    Stand,
    Wander,
    PathLoop,
    PathOnce,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RespawnMode {
    #[default]
    Always,
    Once,
    Never,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpawnPlacement {
    #[default]
    Random,
    First,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub event_id: u32,
    #[serde(deserialize_with = "read::array")]
    pub position: Position,
    #[serde(deserialize_with = "read::symbol")]
    pub service: ObjectService,
    pub nation: u8,
    pub range: Option<f32>,
    pub bind: Option<u16>,
    pub event: Option<u32>,
    pub item_service: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectService {
    Bind,
    Warp,
    Event,
    Service,
    None,
}

/// ZON-101 `[[area]]`: a server-only area code over a rectangle (containment as for tile events, specs/17 §3.5).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerArea {
    pub code: u16,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaEvent {
    pub code: u16,
    pub event: u32,
    #[serde(deserialize_with = "read::symbol")]
    pub on: AreaTransition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AreaTransition {
    Enter,
    Leave,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Switch {
    pub object: u32,
    pub gate: Option<u32>,
    #[serde(deserialize_with = "read::symbol")]
    pub kind: SwitchKind,
    pub nation: u8,
    #[serde(default, deserialize_with = "read::optional_array")]
    pub block: Option<Rect>,
    #[serde(default)]
    pub open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchKind {
    Lever,
    Flag,
}

/// Byte limit for the standalone world weather profile document (NQS-112).
pub const MAX_WORLD_WEATHER_BYTES: usize = 1024 * 1024;

/// Parse a standalone ZON-101 weather configuration for the world clock (NQS-112).
pub fn parse_world_weather(bytes: &[u8]) -> Result<Weather, Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Document {
        format: Option<u32>,
        weather: Weather,
    }

    if bytes.len() > MAX_WORLD_WEATHER_BYTES {
        return Err(Error::Field {
            field: "weather".into(),
            message: format!("document exceeds {MAX_WORLD_WEATHER_BYTES} bytes"),
        });
    }
    let document: Document = toml::from_slice(bytes)?;
    if document.format.is_some_and(|format| format != FORMAT_VERSION) {
        return Err(Error::Field {
            field: "format".into(),
            message: format!("format must be {FORMAT_VERSION}"),
        });
    }
    document.weather.check()?;
    Ok(document.weather)
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Weather {
    #[serde(deserialize_with = "read::weather_presets")]
    pub presets: Vec<WeatherPreset>,
    /// `[min_s, max_s]`. Required in a zone server file (ZON-101); optional in the world weather file, whose
    /// `weather.timing = game_hour` ignores it (NQS-112, Q-1530). Checked whenever present.
    #[serde(default, deserialize_with = "read::optional_array")]
    pub interval: Option<[f32; 2]>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeatherPreset {
    pub id: u8,
    pub weight: f32,
    #[serde(deserialize_with = "read::array")]
    pub intensity: [f32; 2],
}

#[cfg(test)]
mod tests;
