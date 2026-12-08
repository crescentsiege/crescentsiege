//! Strict TOML effect plug descriptors (FXF-020, FXF-021).

use crate::character::plug::{DescError, toml_util::Tbl};

use super::{
    Asset, DescriptorError, EffectPlug, EffectPlugEntry, PlugShow, ReferenceScope, descriptor,
    validate::Target,
};

/// Loads an effect plug, applying the defaults and keeping the entries in source order.
pub fn parse(file: &str, bytes: &[u8]) -> Result<EffectPlug, DescriptorError> {
    descriptor::parse(file, bytes, |t| {
        t.allow(&["entry"])?;
        let entries = descriptor::tables(t, "entry", 16)?.ok_or_else(|| t.err("entry", "is required"))?;
        let entry = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| parse_entry(&descriptor::table_item(entry, format!("entry[{index}]"))?))
            .collect::<Result<_, _>>()?;
        Ok(EffectPlug { entry })
    })
}

/// Validates the descriptor and its target ID syntax.
pub fn validate(file: &str, bytes: &[u8]) -> Result<(), DescriptorError> {
    parse(file, bytes).map(|_| ())
}

/// Validates the descriptor and checks its referenced bundles against the supplied asset set.
pub fn validate_with_refs<'a>(
    file: &str,
    bytes: &[u8],
    scope: ReferenceScope,
    mut resolve: impl FnMut(&str) -> Option<Asset<'a>>,
) -> Result<(), DescriptorError> {
    for (index, entry) in parse(file, bytes)?.entry.iter().enumerate() {
        Target::Bundle
            .check(
                scope,
                format_args!("entry[{index}].effect"),
                &entry.effect,
                resolve(&entry.effect),
            )
            .map_err(|e| DescriptorError::reference(file, e))?;
    }
    Ok(())
}

fn parse_entry(t: &Tbl<'_>) -> Result<EffectPlugEntry, DescError> {
    t.allow(&[
        "effect",
        "joint",
        "offset",
        "direction",
        "scale",
        "show",
        "period",
    ])?;
    let show = match t.choice("show", &["always", "moving", "periodic"])? {
        Some("moving") => PlugShow::Moving,
        Some("periodic") => PlugShow::Periodic,
        _ => PlugShow::Always,
    };
    let direction = descriptor::vector(t, "direction", [0.0, 0.0, 1.0], -1000.0..=1000.0)?;
    if direction == [0.0; 3] {
        return Err(t.err("direction", "must have a nonzero component"));
    }
    Ok(EffectPlugEntry {
        effect: descriptor::required_bundle(t, "effect")?,
        joint: t.req_u32("joint", 0, 1023)? as u16,
        offset: descriptor::vector(t, "offset", [0.0; 3], -1000.0..=1000.0)?,
        direction,
        scale: descriptor::float(t, "scale", 1.0, 0.001..=100.0)?,
        show,
        period: descriptor::float(t, "period", 6.0, 0.1..=3600.0)?,
    })
}
