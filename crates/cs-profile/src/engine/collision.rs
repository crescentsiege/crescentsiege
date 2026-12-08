// Collision and arrival profile declarations (ZON-042 through ZON-050).
use crate::{ProfileSchema, RegisterError};

/// Registers the `collision.*` and `arrival.*` entries (ZON-042 to ZON-050).
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    use crate::{Entry, ValueType};

    schema.register(Entry::constant(
        "collision.max_cells",
        ValueType::int(0, i64::from(u32::MAX)),
        128,
        "Maximum visited sub-cells per segment.",
    ))?;
    schema.register(Entry::constant(
        "collision.step_up",
        ValueType::string(64),
        "1.0",
        "Maximum metres above the reference height for a surface, as a decimal string or 'none'.",
    ))?;
    schema.register(Entry::switch(
        "arrival.check",
        ValueType::Bool,
        true,
        "Correct server arrival positions near collision faces.",
    ))?;
    schema.register(Entry::constant(
        "arrival.directions",
        ValueType::int(0, i64::from(u16::MAX)),
        12,
        "Number of directions to check at arrival.",
    ))?;

    let max = f64::from(f32::MAX);
    for (key, min, max, default, description) in [
        (
            "collision.probe_height",
            0.0,
            max,
            0.5,
            "Movement probe height in metres.",
        ),
        (
            "collision.move_min_search",
            0.0,
            max,
            4.0,
            "Minimum movement search length in metres.",
        ),
        (
            "collision.move_margin",
            0.0,
            max,
            0.3,
            "Clearance added to movement distance in metres.",
        ),
        (
            "collision.camera_gap",
            0.0,
            max,
            2.0,
            "Camera clearance in multiples of near-plane distance.",
        ),
        (
            "collision.pick_length",
            0.0,
            max,
            50.0,
            "Maximum ground face pick length in metres.",
        ),
        (
            "collision.pick_steep",
            0.0,
            1.0,
            0.643,
            "Maximum horizontal normal length for a two-sided ground pick.",
        ),
        (
            "arrival.angle_step",
            -max,
            max,
            std::f64::consts::FRAC_PI_6,
            "Signed angular step about +Y in radians.",
        ),
        (
            "arrival.lift",
            0.0,
            max,
            0.5,
            "Lift of the ordinary-face arrival probe in metres.",
        ),
        (
            "arrival.back",
            0.0,
            max,
            1.0,
            "Distance behind the lifted point to start its probe, in metres.",
        ),
        (
            "arrival.push",
            0.0,
            max,
            1.0,
            "Distance to move for an ordinary-face arrival hit, in metres.",
        ),
        (
            "arrival.first_length",
            0.0,
            max,
            1.2,
            "First arrival wall probe length in metres.",
        ),
        (
            "arrival.length",
            0.0,
            max,
            1.5,
            "Subsequent wall and ordinary-face arrival probe length in metres.",
        ),
    ] {
        schema.register(Entry::constant(
            key,
            ValueType::float(min, max),
            default,
            description,
        ))?;
    }
    Ok(())
}
