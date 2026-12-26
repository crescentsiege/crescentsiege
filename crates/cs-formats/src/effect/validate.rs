use std::{fmt::Display, ops::RangeInclusive};

use crate::{csb, shape, table::ids::is_valid_asset_id};

use super::{
    BillboardPart, Effect, EffectPart, EmitKind, GroundPart, HEAD, MAX_FRAMES, MAX_KEYS, MAX_PARTS,
    MAX_RECORD_BYTES, MIN_RECORD_BYTES, MeshPart, PART, PartKind, ParticlePart, read,
};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Container(#[from] csb::Error),
    #[error("unsupported effect version {0}")]
    Version(u16),
    #[error("effect sections must list HEAD before PART")]
    SectionOrder,
    #[error("part[{index}]: {source}")]
    Part { index: usize, source: csb::Error },
    #[error(transparent)]
    Reference(#[from] ReferenceError),
}

/// The kind and, where needed, bytes of a referenced asset from the package or release.
#[derive(Debug, Clone, Copy)]
pub enum Asset<'a> {
    Texture,
    Mesh(&'a [u8]),
    /// An asset of kind effect with the bundle extension.
    Bundle(&'a [u8]),
    Other(&'a str),
}

/// Which asset set a reference resolver is looking at (FXF-013, TBL-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceScope {
    /// Check the local targets and defer absent targets.
    Package,
    /// Require every target in the resolved release.
    Release,
}

#[derive(Debug, thiserror::Error)]
#[error("{key}: {id:?} {reason}")]
pub struct ReferenceError {
    pub key: String,
    pub id: String,
    pub reason: String,
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Texture,
    Shape,
    Bundle,
}

impl Target {
    pub(super) fn check<'a>(
        self,
        scope: ReferenceScope,
        key: impl Display,
        id: &str,
        asset: Option<Asset<'a>>,
    ) -> Result<Option<&'a [u8]>, ReferenceError> {
        let error = |reason| ReferenceError {
            key: key.to_string(),
            id: id.to_owned(),
            reason,
        };
        match (self, asset) {
            (_, None) if scope == ReferenceScope::Package => Ok(None),
            (_, None) => Err(error("is missing from the release".into())),
            (Self::Texture, Some(Asset::Texture)) => Ok(None),
            (Self::Bundle, Some(Asset::Bundle(bytes))) => Ok(Some(bytes)),
            (Self::Shape, Some(Asset::Mesh(bytes))) => {
                shape::validate(bytes).map_err(|cause| error(format!("must hold a shape ({cause})")))?;
                Ok(None)
            }
            (expected, Some(found)) => {
                let expected = match expected {
                    Self::Texture => "a texture",
                    Self::Shape => "a mesh holding a shape",
                    Self::Bundle => "a .cseffect bundle",
                };
                let found = match found {
                    Asset::Texture => "texture",
                    Asset::Bundle(_) => ".cseffect bundle",
                    Asset::Mesh(_) => "mesh",
                    Asset::Other(kind) => kind,
                };
                Err(error(format!("must be {expected}, found {found}")))
            }
        }
    }
}

/// Validates the bundle's container, records and asset ID syntax.
pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    read(bytes).map(|_| ())
}

/// Validates the bundle and checks its frame textures and shapes against the supplied asset set.
/// The resolver receives PKG-010 asset IDs. The scope controls when an absent target is an error.
pub fn validate_with_refs<'a>(
    bytes: &[u8],
    scope: ReferenceScope,
    mut resolve: impl FnMut(&str) -> Option<Asset<'a>>,
) -> Result<(), Error> {
    for (index, part) in read(bytes)?.parts.iter().enumerate() {
        for (frame, id) in part.common.frames.iter().enumerate() {
            if let Some(id) = id {
                Target::Texture.check(
                    scope,
                    format_args!("part[{index}].frames[{frame}]"),
                    id,
                    resolve(id),
                )?;
            }
        }
        let shape = match &part.kind {
            PartKind::Particle(p) => p.emitter_shape.as_deref().map(|id| ("emitter_shape", id)),
            PartKind::Mesh(m) => Some(("shape", m.shape.as_str())),
            _ => None,
        };
        if let Some((key, id)) = shape {
            Target::Shape.check(scope, format_args!("part[{index}].{key}"), id, resolve(id))?;
        }
    }
    Ok(())
}

pub(super) fn header(effect: &Effect, count: usize) -> Result<(), csb::Error> {
    let head = HEAD;
    floats(head, 0.0..=3600.0, &[("life", &[effect.life])])?;
    floats(head, 0.0..=1000.0, &[("speed", &[effect.speed])])?;
    floats(head, 0.0..=60.0, &[("shake_delay", &[effect.shake_delay])])?;
    if !matches!(effect.forward, -1 | 1) {
        return Err(problem(head, "forward must be -1 or +1"));
    }
    flags(head, "flags", effect.flags, 0b11)?;
    range(head, "part_count", count, 0..=MAX_PARTS)
}

pub(super) fn record_bytes(length: usize) -> Result<(), csb::Error> {
    range(PART, "record length", length, MIN_RECORD_BYTES..=MAX_RECORD_BYTES)
}

pub(super) fn part(part: &EffectPart) -> Result<(), csb::Error> {
    let c = &part.common;
    range(PART, "frame_count", c.frames.len(), 0..=MAX_FRAMES)?;
    if matches!(part.kind, PartKind::Mesh(_)) && !c.frames.is_empty() {
        return Err(problem(PART, "mesh frame_count must be 0"));
    }
    flags(PART, "frame_flags", c.frame_flags, 0b1)?;
    floats(
        PART,
        0.0..=3600.0,
        &[
            ("start_time", &[c.start_time]),
            ("life", &[c.life]),
            ("fade_in", &[c.fade_in]),
            ("fade_out", &[c.fade_out]),
            ("hide_time", &[c.hide_time]),
            ("show_time", &[c.show_time]),
        ],
    )?;
    floats(
        PART,
        -10000.0..=10000.0,
        &[
            ("offset", &c.offset),
            ("velocity", &c.velocity),
            ("acceleration", &c.acceleration),
        ],
    )?;
    floats(PART, -1000.0..=1000.0, &[("spin", &c.spin)])?;
    floats(PART, 0.0..=1000.0, &[("frame_rate", &[c.frame_rate])])?;
    for (index, id) in c.frames.iter().enumerate() {
        if let Some(id) = id {
            asset_id(format_args!("frames[{index}]"), id)?;
        }
    }
    match &part.kind {
        PartKind::Particle(p) => particle(p),
        PartKind::Billboard(b) => billboard(b),
        PartKind::Mesh(m) => mesh(m),
        PartKind::Ground(g) => ground(g),
    }
}

fn particle(p: &ParticlePart) -> Result<(), csb::Error> {
    range(PART, "max_particles", p.max_particles, 1..=1024)?;
    let min_burst = u16::from(p.emit_kind != EmitKind::None);
    range(PART, "burst", p.burst, min_burst..=1024)?;
    flags(PART, "particle flags", p.flags, 0b11)?;
    floats(
        PART,
        0.0..=1000.0,
        &[
            ("size_min", &[p.size_min]),
            ("size_max", &[p.size_max]),
            ("emitter_rate", &[p.emitter_rate]),
        ],
    )?;
    floats(
        PART,
        0.0..=3600.0,
        &[
            ("life_min", &[p.life_min]),
            ("life_max", &[p.life_max]),
            ("emit_interval", &[p.emit_interval]),
        ],
    )?;
    floats(PART, 0.0..=360.0, &[("spread", &[p.spread])])?;
    floats(
        PART,
        0.0..=10000.0,
        &[("thin_near", &[p.thin_near]), ("thin_far", &[p.thin_far])],
    )?;
    if p.thin_near != 0.0 && p.thin_far != 0.0 && p.thin_near >= p.thin_far {
        return Err(problem(
            PART,
            format!(
                "thin_near {} must be less than thin_far {} when both are set",
                p.thin_near, p.thin_far
            ),
        ));
    }
    floats(
        PART,
        -10000.0..=10000.0,
        &[
            ("box_min", &p.box_min),
            ("box_max", &p.box_max),
            ("gather_point", &p.gather_point),
            ("emit_direction", &p.emit_direction),
        ],
    )?;
    floats(
        PART,
        -1000.0..=1000.0,
        &[
            ("speed", &[p.speed]),
            ("particle_spin", &[p.particle_spin]),
            ("gravity", &[p.gravity]),
            ("texture_spin", &[p.texture_spin]),
            ("grow", &p.grow),
        ],
    )?;
    range(PART, "key_count", p.keys.len(), 0..=MAX_KEYS)?;
    if let Some(id) = &p.emitter_shape {
        asset_id("emitter_shape", id)?;
    }
    Ok(())
}

fn billboard(b: &BillboardPart) -> Result<(), csb::Error> {
    range(PART, "board_count", b.board_count, 1..=16)?;
    flags(PART, "billboard flags", b.flags, 0b1)?;
    floats(
        PART,
        0.0..=1000.0,
        &[("width", &[b.width]), ("height", &[b.height])],
    )?;
    // Q-2314: a negative `camera_pull` moves the quad away from the camera.
    floats(
        PART,
        -1000.0..=1000.0,
        &[
            ("camera_pull", &[b.camera_pull]),
            ("grow", &b.grow),
            ("grow_acceleration", &b.grow_acceleration),
            ("turn_rate", &[b.turn_rate]),
        ],
    )?;
    floats(
        PART,
        -16.0..=16.0,
        &[("orientation", &b.orientation), ("turn_axis", &b.turn_axis)],
    )
}

fn mesh(m: &MeshPart) -> Result<(), csb::Error> {
    asset_id("shape", &m.shape)?;
    flags(PART, "mesh flags", m.flags, 0b11)?;
    floats(
        PART,
        0.0..=1000.0,
        &[("shape_rate", &[m.shape_rate]), ("base_scale", &m.base_scale)],
    )?;
    floats(
        PART,
        -1000.0..=1000.0,
        &[
            ("uv_scroll", &m.uv_scroll),
            ("grow", &m.grow),
            ("grow_acceleration", &m.grow_acceleration),
        ],
    )
}

fn ground(g: &GroundPart) -> Result<(), csb::Error> {
    flags(PART, "ground flags", g.flags, 0b1)?;
    floats(PART, 0.0..=1000.0, &[("size", &g.size)])?;
    floats(PART, -1000.0..=1000.0, &[("grow", &g.grow)])?;
    floats(PART, -100.0..=100.0, &[("lift", &[g.lift])])
}

pub(super) fn asset_id(field: impl Display, id: &str) -> Result<(), csb::Error> {
    if is_valid_asset_id(id) {
        Ok(())
    } else {
        Err(problem(PART, format!("{field} must be a valid PKG-010 asset ID")))
    }
}

fn flags(tag: csb::Tag, field: &str, value: u8, mask: u8) -> Result<(), csb::Error> {
    if value & !mask == 0 {
        Ok(())
    } else {
        Err(problem(tag, format!("{field} has undefined bits ({value:#04x})")))
    }
}

fn floats(tag: csb::Tag, bounds: RangeInclusive<f32>, fields: &[(&str, &[f32])]) -> Result<(), csb::Error> {
    for (key, values) in fields {
        for &value in *values {
            range(tag, key, value, bounds.clone())?;
        }
    }
    Ok(())
}

fn range<T: PartialOrd + Display>(
    tag: csb::Tag,
    field: &str,
    value: T,
    bounds: RangeInclusive<T>,
) -> Result<(), csb::Error> {
    if bounds.contains(&value) {
        Ok(())
    } else {
        Err(problem(
            tag,
            format!(
                "{field} value {value} is outside {}..={}",
                bounds.start(),
                bounds.end()
            ),
        ))
    }
}

fn problem(tag: csb::Tag, message: impl Into<String>) -> csb::Error {
    csb::Error::Section {
        tag: csb::TagName(tag),
        message: message.into(),
    }
}
