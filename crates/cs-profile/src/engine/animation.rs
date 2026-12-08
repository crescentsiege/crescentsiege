//! Animation profile declarations (ANI-040 to ANI-042).

use cs_formats::character::skeleton;

use crate::{Entry, ProfileSchema, ProfileValue, RegisterError, ValueType};

pub const SPEED_MIN: &str = "anim.speed_min";
pub const SPEED_MAX: &str = "anim.speed_max";
pub const DEFAULT_SPEED_MIN: f64 = 0.01;
pub const DEFAULT_SPEED_MAX: f64 = 10.0;
pub const BINDINGS: &str = "anim.bindings";
pub const FALLBACK: &str = "anim.fallback_action";
pub const LOWER: &str = "anim.lower_range";
pub const UPPER: &str = "anim.upper_range";

/// Registers the animation profile entries with `cs-profile`.
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let speed = ValueType::float(f64::from(f32::MIN_POSITIVE), f64::from(f32::MAX));
    schema.register(Entry::constant(
        SPEED_MIN,
        speed.clone(),
        DEFAULT_SPEED_MIN,
        "Minimum animation speed factor.",
    ))?;
    schema.register(Entry::constant(
        SPEED_MAX,
        speed,
        DEFAULT_SPEED_MAX,
        "Maximum animation speed factor.",
    ))?;
    for (key, description) in [
        (
            LOWER,
            "Default inclusive player lower-body joint range, by index.",
        ),
        (
            UPPER,
            "Default inclusive player upper-body joint range, by index.",
        ),
    ] {
        schema.register(Entry::constant(
            key,
            ValueType::list(ValueType::int(0, skeleton::MAX_JOINTS as i64 - 1), 0, 2),
            ProfileValue::List(Vec::new()),
            description,
        ))?;
    }
    schema.register(Entry::binding(
        BINDINGS,
        ValueType::list(ValueType::string(256), 0, 4096),
        ProfileValue::List(Vec::new()),
        "Action bindings as strings: kind action weapon variant name:<clip> or index:<index>.",
    ))?;
    schema.register(Entry::binding(
        FALLBACK,
        ValueType::string(64),
        "",
        "Action to use when a main action has no matching binding. Uses its unarmed variant 0.",
    ))
}
