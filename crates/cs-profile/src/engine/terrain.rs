//! Terrain query and water simulation profile entries (spec 16).

use crate::{Entry, Origin, Profile, ProfileSchema, RegisterError, ValueType};

const EDGE_FLAT: &str = "terrain.edge_flat";
const EDGE_MARGIN: &str = "terrain.edge_margin";
const PICK_BOX: &str = "terrain.pick_box";
const MAX_SLOPE: &str = "move.max_slope";
const RIVER_SCROLL: &str = "water.river_scroll";
const BOB_INTERVAL: &str = "water.bob_interval";
const BOB_STEP: &str = "water.bob_step";
const BOB_LIMIT: &str = "water.bob_limit";
const POND_DIAGONAL: &str = "water.pond_diagonal";
const POND_FORCE: &str = "water.pond_force";
const POND_RATE: &str = "water.pond_rate";
const POND_WARMUP: &str = "water.pond_warmup";
const POND_WARMUP_VISIBLE_ONLY: &str = "water.pond_warmup_visible_only";

const DEFAULT_CELL_METRES: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainSettings {
    pub edge_flat: f64,
    /// An unset margin is one cell of the active terrain.
    pub edge_margin: Option<f64>,
    pub pick_box: f64,
    pub max_slope: f64,
}

impl Default for TerrainSettings {
    fn default() -> Self {
        Self {
            edge_flat: 10.0,
            edge_margin: None,
            pick_box: 4000.0,
            max_slope: 0.6430,
        }
    }
}

impl TerrainSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            edge_flat: number(profile, EDGE_FLAT, defaults.edge_flat),
            edge_margin: match profile.origin(EDGE_MARGIN) {
                Some(Origin::File(_)) => profile.float(EDGE_MARGIN),
                _ => None,
            },
            pick_box: number(profile, PICK_BOX, defaults.pick_box),
            max_slope: number(profile, MAX_SLOPE, defaults.max_slope),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterSettings {
    pub river_scroll: f64,
    pub bob_interval: f64,
    pub bob_step: f64,
    pub bob_limit: f64,
    pub pond_diagonal: f64,
    pub pond_force: f64,
    pub pond_rate: f64,
    pub pond_warmup: u32,
    pub pond_warmup_visible_only: bool,
}

impl Default for WaterSettings {
    fn default() -> Self {
        Self {
            river_scroll: 0.01,
            bob_interval: 0.1,
            bob_step: 0.001,
            bob_limit: 0.02,
            pond_diagonal: 4.94974747,
            pond_force: 0.001,
            pond_rate: 36.0,
            pond_warmup: 2000,
            pond_warmup_visible_only: false,
        }
    }
}

impl WaterSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            river_scroll: number(profile, RIVER_SCROLL, defaults.river_scroll),
            bob_interval: profile.float(BOB_INTERVAL).unwrap_or(defaults.bob_interval),
            bob_step: number(profile, BOB_STEP, defaults.bob_step),
            bob_limit: number(profile, BOB_LIMIT, defaults.bob_limit),
            pond_diagonal: number(profile, POND_DIAGONAL, defaults.pond_diagonal),
            pond_force: number(profile, POND_FORCE, defaults.pond_force),
            pond_rate: profile.float(POND_RATE).unwrap_or(defaults.pond_rate),
            pond_warmup: profile
                .int(POND_WARMUP)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(defaults.pond_warmup),
            pond_warmup_visible_only: profile
                .bool(POND_WARMUP_VISIBLE_ONLY)
                .unwrap_or(defaults.pond_warmup_visible_only),
        }
    }
}

fn number(profile: &Profile, name: &str, default: f64) -> f64 {
    profile.float(name).unwrap_or(default)
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let terrain = TerrainSettings::default();
    let water = WaterSettings::default();
    let max = f64::from(f32::MAX);
    let positive = f64::from(f32::MIN_POSITIVE);
    for (name, min, max, value, description) in [
        (
            EDGE_FLAT,
            0.0,
            max,
            terrain.edge_flat,
            "Distance from the terrain edge that uses an up normal, in metres.",
        ),
        (
            EDGE_MARGIN,
            0.0,
            max,
            DEFAULT_CELL_METRES,
            "Minimum distance inside the terrain, in metres. An unset value uses one cell.",
        ),
        (
            PICK_BOX,
            positive,
            max,
            terrain.pick_box,
            "Side length of the camera-centred terrain picking fallback box, in metres.",
        ),
        (
            MAX_SLOPE,
            0.0,
            1.0,
            terrain.max_slope,
            "Maximum horizontal length of the unit normal for uphill terrain movement.",
        ),
        (
            RIVER_SCROLL,
            -max,
            max,
            water.river_scroll,
            "River texture V displacement per visible second.",
        ),
        (
            BOB_INTERVAL,
            positive,
            max,
            water.bob_interval,
            "Visible seconds required for a river bob update.",
        ),
        (
            BOB_STEP,
            0.0,
            max,
            water.bob_step,
            "Change in river vertex bob offset per bob update.",
        ),
        (
            BOB_LIMIT,
            0.0,
            max,
            water.bob_limit,
            "Absolute river bob offset threshold for reversing direction.",
        ),
        (
            POND_DIAGONAL,
            0.0,
            max,
            water.pond_diagonal,
            "Relative force passed between diagonal pond neighbours.",
        ),
        (
            POND_FORCE,
            0.0,
            max,
            water.pond_force,
            "Scale applied to the pond force before updating velocity.",
        ),
        (
            POND_RATE,
            0.0,
            max,
            water.pond_rate,
            "Pond ripple steps per visible second.",
        ),
    ] {
        schema.register(Entry::constant(
            name,
            ValueType::float(min, max),
            value,
            description,
        ))?;
    }
    schema.register(Entry::constant(
        POND_WARMUP,
        ValueType::int(0, i64::from(u32::MAX)),
        i64::from(water.pond_warmup),
        "Pond ripple steps run when the zone is loaded.",
    ))?;
    schema.register(Entry::switch(
        POND_WARMUP_VISIBLE_ONLY,
        ValueType::Bool,
        water.pond_warmup_visible_only,
        "Warm up only the ponds visible when the zone is loaded.",
    ))
}
