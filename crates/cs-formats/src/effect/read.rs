use crate::{
    csb::{self, Csb, Reader},
    mesh::BlendFactor,
};

use super::{
    BillboardMode, BillboardPart, Effect, EffectPart, EmitKind, Error, FORMAT_VERSION, FaceCamera,
    GroundPart, HEAD, MAGIC, MAX_FRAMES, MAX_KEYS, MIN_RECORD_BYTES, MeshPart, PART, PartCommon, PartKind,
    ParticlePart, validate,
};

/// Reads a version 1 CSBE bundle. Use [super::validate_with_refs] when the asset set is available.
pub fn read(bytes: &[u8]) -> Result<Effect, Error> {
    let csb = Csb::parse(bytes, MAGIC)?;
    if csb.version() != FORMAT_VERSION {
        return Err(Error::Version(csb.version()));
    }
    let mut head = csb.require(HEAD)?;
    let mut records = csb.require(PART)?;
    if csb
        .sections()
        .find(|(tag, _)| matches!(*tag, HEAD | PART))
        .is_some_and(|(tag, _)| tag == PART)
    {
        return Err(Error::SectionOrder);
    }
    let mut effect = Effect {
        life: head.f32()?,
        speed: head.f32()?,
        shake_delay: head.f32()?,
        forward: head.i8()?,
        flags: head.u8()?,
        parts: Vec::new(),
    };
    let count = usize::from(head.u16()?);
    head.finish()?;
    validate::header(&effect, count)?;
    check_count(&records, "part_count", count, MIN_RECORD_BYTES + size_of::<u32>())?;
    effect.parts.reserve_exact(count);
    for index in 0..count {
        effect
            .parts
            .push(read_part(&mut records).map_err(|source| Error::Part { index, source })?);
    }
    records.finish()?;
    Ok(effect)
}

fn read_part(records: &mut Reader<'_>) -> Result<EffectPart, csb::Error> {
    let length = records.u32()? as usize;
    validate::record_bytes(length)?;
    let mut r = Reader::new(PART, records.bytes(length)?);
    let kind = r.u8()?;
    if !(1..=4).contains(&kind) {
        return Err(r.error(format!("unknown part kind {kind}")));
    }
    let common = common(&mut r, kind == 3)?;
    let kind = match kind {
        1 => PartKind::Particle(particle(&mut r)?),
        2 => PartKind::Billboard(billboard(&mut r)?),
        3 => PartKind::Mesh(mesh(&mut r)?),
        _ => PartKind::Ground(ground(&mut r)?),
    };
    r.finish()?;
    let part = EffectPart { common, kind };
    validate::part(&part)?;
    Ok(part)
}

fn common(r: &mut Reader<'_>, is_mesh: bool) -> Result<PartCommon, csb::Error> {
    let mut c = PartCommon {
        state: r.u8()?,
        src_factor: blend_factor(r, "src_factor")?,
        dst_factor: blend_factor(r, "dst_factor")?,
        start_time: r.f32()?,
        life: r.f32()?,
        fade_in: r.f32()?,
        fade_out: r.f32()?,
        hide_time: r.f32()?,
        show_time: r.f32()?,
        offset: r.f32s()?,
        velocity: r.f32s()?,
        acceleration: r.f32s()?,
        spin: r.f32s()?,
        frame_rate: r.f32()?,
        frame_flags: r.u8()?,
        frames: Vec::new(),
    };
    r.zeros(3)?;
    let max = if is_mesh { 0 } else { MAX_FRAMES };
    let count = read_count(r, "frame_count", max, size_of::<u16>())?;
    c.frames.reserve_exact(count);
    for index in 0..count {
        let id = r.str()?;
        let frame = if id.is_empty() {
            None
        } else {
            validate::asset_id(format_args!("frames[{index}]"), id)?;
            Some(id.to_owned())
        };
        c.frames.push(frame);
    }
    Ok(c)
}

fn blend_factor(r: &mut Reader<'_>, field: &str) -> Result<BlendFactor, csb::Error> {
    use BlendFactor::*;

    match r.u8()? {
        1 => Ok(Zero),
        2 => Ok(One),
        3 => Ok(SrcColour),
        4 => Ok(InvSrcColour),
        5 => Ok(SrcAlpha),
        6 => Ok(InvSrcAlpha),
        7 => Ok(DstColour),
        8 => Ok(InvDstColour),
        9 => Ok(DstAlpha),
        10 => Ok(InvDstAlpha),
        code => Err(r.error(format!("unknown {field} blend factor {code}"))),
    }
}

fn particle(r: &mut Reader<'_>) -> Result<ParticlePart, csb::Error> {
    let max_particles = r.u16()?;
    let burst = r.u16()?;
    let emit_kind = match r.u8()? {
        0 => EmitKind::None,
        1 => EmitKind::Spread,
        2 => EmitKind::Gather,
        code => return Err(r.error(format!("unknown emit_kind {code}"))),
    };
    let flags = r.u8()?;
    r.zeros(2)?;
    let mut p = ParticlePart {
        max_particles,
        burst,
        emit_kind,
        flags,
        size_min: r.f32()?,
        size_max: r.f32()?,
        life_min: r.f32()?,
        life_max: r.f32()?,
        box_min: r.f32s()?,
        box_max: r.f32s()?,
        emit_interval: r.f32()?,
        spread: r.f32()?,
        gather_point: r.f32s()?,
        emit_direction: r.f32s()?,
        speed: r.f32()?,
        particle_spin: r.f32()?,
        gravity: r.f32()?,
        texture_spin: r.f32()?,
        grow: r.f32s()?,
        keys: Vec::new(),
        emitter_shape: None,
        emitter_rate: 0.0,
    };
    let count = read_count(r, "key_count", MAX_KEYS, 4)?;
    let (keys, _) = r.bytes(count * 4)?.as_chunks::<4>();
    p.keys = keys.to_vec();
    let id = r.str()?;
    if !id.is_empty() {
        validate::asset_id("emitter_shape", id)?;
        p.emitter_shape = Some(id.to_owned());
    }
    p.emitter_rate = r.f32()?;
    Ok(p)
}

fn billboard(r: &mut Reader<'_>) -> Result<BillboardPart, csb::Error> {
    let board_count = r.u8()?;
    let mode = match r.u8()? {
        0 => BillboardMode::Facing,
        1 => BillboardMode::Upright,
        2 => BillboardMode::Screen,
        code => return Err(r.error(format!("unknown billboard mode {code}"))),
    };
    let flags = r.u8()?;
    r.zeros(1)?;
    Ok(BillboardPart {
        board_count,
        mode,
        flags,
        width: r.f32()?,
        height: r.f32()?,
        camera_pull: r.f32()?,
        grow: r.f32s()?,
        grow_acceleration: r.f32s()?,
        orientation: r.f32s()?,
        turn_rate: r.f32()?,
        turn_axis: r.f32s()?,
    })
}

fn mesh(r: &mut Reader<'_>) -> Result<MeshPart, csb::Error> {
    let id = r.str()?;
    validate::asset_id("shape", id)?;
    let shape_rate = r.f32()?;
    let flags = r.u8()?;
    let face_camera = match r.u8()? {
        0 => FaceCamera::None,
        1 => FaceCamera::Front,
        2 => FaceCamera::Back,
        code => return Err(r.error(format!("unknown face_camera {code}"))),
    };
    r.zeros(2)?;
    Ok(MeshPart {
        shape: id.to_owned(),
        shape_rate,
        flags,
        face_camera,
        uv_scroll: r.f32s()?,
        base_scale: r.f32s()?,
        grow: r.f32s()?,
        grow_acceleration: r.f32s()?,
    })
}

fn ground(r: &mut Reader<'_>) -> Result<GroundPart, csb::Error> {
    let part = GroundPart {
        size: r.f32s()?,
        grow: r.f32s()?,
        lift: r.f32()?,
        flags: r.u8()?,
    };
    r.zeros(3)?;
    Ok(part)
}

fn read_count(r: &mut Reader<'_>, field: &str, max: usize, min_bytes: usize) -> Result<usize, csb::Error> {
    let count = usize::from(r.u16()?);
    if count > max {
        return Err(r.error(format!("{field} {count} exceeds {max}")));
    }
    check_count(r, field, count, min_bytes)?;
    Ok(count)
}

fn check_count(r: &Reader<'_>, field: &str, count: usize, min_bytes: usize) -> Result<(), csb::Error> {
    let needed = count * min_bytes;
    if needed > r.remaining() {
        return Err(r.error(format!(
            "{field} {count} needs at least {needed} bytes, only {} remain",
            r.remaining()
        )));
    }
    Ok(())
}
