//! Terrain and water rendering profile entries (WRN-010–043).

use crate::{Entry, Profile, ProfileSchema, RegisterError, ValueType};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TerrainDetail {
    #[default]
    Classic,
    Full,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MissingCaustics {
    #[default]
    Skip,
    SurfaceOnly,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerrainRenderSettings {
    pub detail: TerrainDetail,
    pub window: u32,
    pub fixed_detail: Option<u32>,
    pub lightmap_radius: Option<u32>,
    pub cull_radius_scale: f32,
}

impl Default for TerrainRenderSettings {
    fn default() -> Self {
        Self {
            detail: TerrainDetail::Classic,
            window: 33,
            fixed_detail: None,
            lightmap_radius: None,
            cull_radius_scale: 2.0,
        }
    }
}

fn count(profile: &Profile, key: &str) -> Option<u32> {
    u32::try_from(profile.int(key)?).ok()
}

impl TerrainRenderSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            detail: match profile.str("terrain.lod") {
                Some("full") => TerrainDetail::Full,
                _ => TerrainDetail::Classic,
            },
            window: count(profile, "terrain.window").unwrap_or(defaults.window),
            fixed_detail: count(profile, "terrain.fixed_detail"),
            lightmap_radius: count(profile, "terrain.lightmap_radius"),
            cull_radius_scale: profile
                .float("terrain.cull_radius_scale")
                .map_or(defaults.cull_radius_scale, |scale| scale as f32),
        }
    }
}

impl MissingCaustics {
    pub fn from_profile(profile: &Profile) -> Self {
        match profile.str("water.missing_caustics") {
            Some("surface_only") => Self::SurfaceOnly,
            _ => Self::Skip,
        }
    }
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let defaults = TerrainRenderSettings::default();
    schema.register(Entry::switch(
        "terrain.lod",
        ValueType::enumeration(&["classic", "full"]),
        "classic",
        "Default value of the terrain detail setting.",
    ))?;
    for (key, min, default, description) in [
        (
            "terrain.window",
            0,
            i64::from(defaults.window),
            "Terrain window radius in patches.",
        ),
        (
            "terrain.fixed_detail",
            -1,
            -1,
            "Fixed level-1 distance in patches. Use -1 for automatic detail.",
        ),
        (
            "terrain.lightmap_radius",
            -1,
            -1,
            "Light map radius in patches. Use -1 for all level-1 patches.",
        ),
    ] {
        schema.register(Entry::constant(
            key,
            ValueType::int(min, i64::from(u32::MAX)),
            default,
            description,
        ))?;
    }
    schema.register(Entry::constant(
        "terrain.cull_radius_scale",
        ValueType::float(0.0, f64::from(f32::MAX)),
        f64::from(defaults.cull_radius_scale),
        "Multiplier of the terrain patch bounding sphere radius.",
    ))?;
    schema.register(Entry::switch(
        "water.missing_caustics",
        ValueType::enumeration(&["skip", "surface_only"]),
        "skip",
        "River drawing mode when the current caustic frame is unavailable.",
    ))
}
