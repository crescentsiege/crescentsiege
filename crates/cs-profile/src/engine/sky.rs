//! Sky drawing settings (WRN-061–063).

use crate::{Entry, ProfileSchema, RegisterError, ValueType};

pub const PANEL_AXIS_QUIRK: &str = "sky.panel_axis_quirk";
pub const SUN_CULL_SQUARE: &str = "sky.sun_cull_square";
pub const CLOUD_CHANGES: &str = "sky.cloud_changes";
pub const STAR_SIZE: &str = "sky.star_size";

pub const DEFAULT_STAR_SIZE: f32 = 1.0;

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    for (name, description) in [
        (
            PANEL_AXIS_QUIRK,
            "Face the horizon panels toward −Z when the view's X direction is zero.",
        ),
        (
            SUN_CULL_SQUARE,
            "Use viewport width as the height limit for culling sky squares.",
        ),
    ] {
        schema.register(Entry::switch(name, ValueType::Bool, false, description))?;
    }
    schema.register(Entry::switch(
        CLOUD_CHANGES,
        ValueType::enumeration(&["by_layer", "by_set"]),
        "by_layer",
        "Select cloud cross-fades by layer or by texture membership.",
    ))?;
    schema.register(Entry::constant(
        STAR_SIZE,
        ValueType::float(0.0, f64::from(f32::MAX)),
        DEFAULT_STAR_SIZE,
        "Star point size in physical pixels.",
    ))
}
