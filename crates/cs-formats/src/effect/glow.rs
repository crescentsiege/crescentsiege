//! Strict TOML weapon glow descriptors (FXF-030, FXF-031).

use std::f32::consts::PI;

use crate::character::plug::{
    DescError,
    toml_util::{self, Tbl},
};

use super::{
    Asset, DescriptorError, Effect, Glow, GlowLayer, GlowPulse, GlowTail, MAX_PARTS, PartKind,
    ReferenceScope, descriptor, read, validate::Target,
};

/// Loads a glow descriptor and applies its defaults. Use [validate_with_refs] to check its skin part.
pub fn parse(file: &str, bytes: &[u8]) -> Result<Glow, DescriptorError> {
    descriptor::parse(file, bytes, parse_glow)
}

/// Writes a glow descriptor after checking its field values and asset ID syntax (FXF-030).
pub fn write(glow: &Glow) -> Result<String, DescriptorError> {
    let file = super::GLOW_SUFFIX;
    let text = toml::to_string(glow)
        .map_err(|error| DescriptorError::new(file, toml_util::field("glow", error.to_string())))?;
    validate(file, text.as_bytes())?;
    Ok(text)
}

/// Validates the descriptor and its target ID syntax.
pub fn validate(file: &str, bytes: &[u8]) -> Result<(), DescriptorError> {
    parse(file, bytes).map(|_| ())
}

/// Validates the descriptor and references. A resolved skin must name an existing billboard part.
pub fn validate_with_refs<'a>(
    file: &str,
    bytes: &[u8],
    scope: ReferenceScope,
    mut resolve: impl FnMut(&str) -> Option<Asset<'a>>,
) -> Result<(), DescriptorError> {
    let glow = parse(file, bytes)?;
    let mut bundle = |key, id| {
        Target::Bundle
            .check(scope, key, id, resolve(id))
            .map_err(|e| DescriptorError::reference(file, e))
    };
    if let Some(skin) = bundle("effect", &glow.effect)? {
        let effect = read(skin).map_err(|e| {
            DescriptorError::new(
                file,
                toml_util::field("effect", format!("{:?}: {e}", glow.effect)),
            )
        })?;
        check_skin(file, &glow, &effect)?;
    }
    if let Some(tail) = &glow.tail.effect {
        bundle("tail.effect", tail)?;
    }
    Ok(())
}

/// Checks the part index and kind when the skin effect has already been loaded.
pub fn check_skin(file: &str, glow: &Glow, skin: &Effect) -> Result<(), DescriptorError> {
    if skin
        .parts
        .get(usize::from(glow.skin_part))
        .is_some_and(|part| matches!(part.kind, PartKind::Billboard(_)))
    {
        Ok(())
    } else {
        Err(DescriptorError::new(
            file,
            toml_util::field(
                "skin_part",
                format!("part {} of {:?} must be a billboard", glow.skin_part, glow.effect),
            ),
        ))
    }
}

fn parse_glow(t: &Tbl<'_>) -> Result<Glow, DescError> {
    t.allow(&[
        "effect",
        "skin_part",
        "jitter_steps",
        "jitter_step",
        "pulse",
        "layer",
        "tail",
        "trail_colour",
    ])?;
    // An empty table lets absent sections and partial sections use exactly the same defaults.
    let empty = toml::Table::new();
    let pulse = t
        .table("pulse")?
        .unwrap_or_else(|| Tbl::at(&empty, "pulse".into()));
    let tail = t.table("tail")?.unwrap_or_else(|| Tbl::at(&empty, "tail".into()));
    let layer = match descriptor::tables(t, "layer", 8)? {
        Some(layers) => layers
            .iter()
            .enumerate()
            .map(|(index, layer)| parse_layer(&descriptor::table_item(layer, format!("layer[{index}]"))?))
            .collect::<Result<_, _>>()?,
        None => vec![parse_layer(&Tbl::root(&empty))?],
    };
    let trail_colour = t
        .get("trail_colour")
        .map(|_| {
            t.req_ints::<4>("trail_colour", 255)
                .map(|c| c.map(|byte| byte as u8))
        })
        .transpose()?;
    Ok(Glow {
        effect: descriptor::required_bundle(t, "effect")?,
        skin_part: descriptor::integer(t, "skin_part", 0, 0, MAX_PARTS as u32 - 1)? as u8,
        jitter_steps: descriptor::integer(t, "jitter_steps", 1000, 1, 100_000)?,
        jitter_step: descriptor::float(t, "jitter_step", 0.01, 0.0..=10.0)?,
        pulse: parse_pulse(&pulse)?,
        layer,
        tail: parse_tail(&tail)?,
        trail_colour,
    })
}

fn parse_pulse(t: &Tbl<'_>) -> Result<GlowPulse, DescError> {
    t.allow(&["amplitude", "offset", "rate"])?;
    Ok(GlowPulse {
        amplitude: descriptor::float(t, "amplitude", 0.07, 0.0..=10.0)?,
        offset: descriptor::float(t, "offset", 0.035, -10.0..=10.0)?,
        rate: descriptor::float(t, "rate", 1.2, 0.0..=100.0)?,
    })
}

fn parse_layer(t: &Tbl<'_>) -> Result<GlowLayer, DescError> {
    t.allow(&["yaw", "push", "frame_offset"])?;
    let push = match t.get("push") {
        None => 0,
        Some(toml::Value::Integer(value @ -1..=1)) => *value as i8,
        Some(_) => return Err(t.err("push", "must be an integer from -1 to 1")),
    };
    Ok(GlowLayer {
        yaw: descriptor::float(t, "yaw", 0.0, -PI..=PI)?,
        push,
        frame_offset: descriptor::integer(t, "frame_offset", 0, 0, 255)? as u8,
    })
}

fn parse_tail(t: &Tbl<'_>) -> Result<GlowTail, DescError> {
    t.allow(&[
        "effect",
        "count",
        "scale",
        "region_start",
        "region_steps",
        "region_step",
    ])?;
    Ok(GlowTail {
        effect: descriptor::bundle(t, "effect")?,
        count: descriptor::integer(t, "count", 2, 0, 8)? as u8,
        scale: descriptor::float(t, "scale", 0.7, 0.0..=100.0)?,
        region_start: descriptor::vector(t, "region_start", [0.25; 3], 0.0..=1.0)?,
        region_steps: descriptor::integer(t, "region_steps", 50, 1, 100_000)?,
        region_step: descriptor::vector(t, "region_step", [0.01; 3], -1.0..=1.0)?,
    })
}
