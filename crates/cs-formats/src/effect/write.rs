use crate::{
    csb::{SectionWriter, Writer},
    mesh::BlendFactor,
};

use super::{
    BillboardMode, BillboardPart, Effect, EffectPart, EmitKind, Error, FORMAT_VERSION, FaceCamera,
    GroundPart, HEAD, MAGIC, MeshPart, PART, PartKind, ParticlePart, validate,
};

/// Writes a validated effect as a deterministic version 1 CSBE bundle.
pub fn write(effect: &Effect) -> Result<Vec<u8>, Error> {
    let count = effect.parts.len();
    validate::header(effect, count)?;
    let mut head = Writer::section();
    head.f32(effect.life)
        .f32(effect.speed)
        .f32(effect.shake_delay)
        .i8(effect.forward)
        .u8(effect.flags)
        .u16(count as u16);
    let mut parts = Writer::section();
    for (index, part) in effect.parts.iter().enumerate() {
        write_part(&mut parts, part).map_err(|source| Error::Part { index, source })?;
    }
    Ok(Writer::new(MAGIC, FORMAT_VERSION)
        .push(HEAD, head.finish())
        .push(PART, parts.finish())
        .finish())
}

fn write_part(parts: &mut SectionWriter, part: &EffectPart) -> Result<(), crate::csb::Error> {
    validate::part(part)?;
    let code = match part.kind {
        PartKind::Particle(_) => 1,
        PartKind::Billboard(_) => 2,
        PartKind::Mesh(_) => 3,
        PartKind::Ground(_) => 4,
    };
    let c = &part.common;
    let mut out = Writer::section();
    out.u8(code)
        .u8(c.state)
        .u8(blend_code(c.src_factor))
        .u8(blend_code(c.dst_factor))
        .f32(c.start_time)
        .f32(c.life)
        .f32(c.fade_in)
        .f32(c.fade_out)
        .f32(c.hide_time)
        .f32(c.show_time)
        .f32s(&c.offset)
        .f32s(&c.velocity)
        .f32s(&c.acceleration)
        .f32s(&c.spin)
        .f32(c.frame_rate)
        .u8(c.frame_flags)
        .zeros(3)
        .u16(c.frames.len() as u16);
    for frame in &c.frames {
        out.str(frame.as_deref().unwrap_or_default());
    }
    match &part.kind {
        PartKind::Particle(p) => particle(&mut out, p),
        PartKind::Billboard(b) => billboard(&mut out, b),
        PartKind::Mesh(m) => mesh(&mut out, m),
        PartKind::Ground(g) => ground(&mut out, g),
    }
    validate::record_bytes(out.len())?;
    parts.u32(out.len() as u32).bytes(&out.finish());
    Ok(())
}

fn blend_code(factor: BlendFactor) -> u8 {
    use BlendFactor::*;

    match factor {
        Zero => 1,
        One => 2,
        SrcColour => 3,
        InvSrcColour => 4,
        SrcAlpha => 5,
        InvSrcAlpha => 6,
        DstColour => 7,
        InvDstColour => 8,
        DstAlpha => 9,
        InvDstAlpha => 10,
    }
}

fn particle(out: &mut SectionWriter, p: &ParticlePart) {
    let emit = match p.emit_kind {
        EmitKind::None => 0,
        EmitKind::Spread => 1,
        EmitKind::Gather => 2,
    };
    out.u16(p.max_particles)
        .u16(p.burst)
        .u8(emit)
        .u8(p.flags)
        .zeros(2)
        .f32(p.size_min)
        .f32(p.size_max)
        .f32(p.life_min)
        .f32(p.life_max)
        .f32s(&p.box_min)
        .f32s(&p.box_max)
        .f32(p.emit_interval)
        .f32(p.spread)
        .f32s(&p.gather_point)
        .f32s(&p.emit_direction)
        .f32(p.speed)
        .f32(p.particle_spin)
        .f32(p.gravity)
        .f32(p.texture_spin)
        .f32s(&p.grow)
        .u16(p.keys.len() as u16)
        .bytes(p.keys.as_flattened())
        .str(p.emitter_shape.as_deref().unwrap_or_default())
        .f32(p.emitter_rate);
}

fn billboard(out: &mut SectionWriter, b: &BillboardPart) {
    let mode = match b.mode {
        BillboardMode::Facing => 0,
        BillboardMode::Upright => 1,
        BillboardMode::Screen => 2,
    };
    out.u8(b.board_count)
        .u8(mode)
        .u8(b.flags)
        .zeros(1)
        .f32(b.width)
        .f32(b.height)
        .f32(b.camera_pull)
        .f32s(&b.grow)
        .f32s(&b.grow_acceleration)
        .f32s(&b.orientation)
        .f32(b.turn_rate)
        .f32s(&b.turn_axis);
}

fn mesh(out: &mut SectionWriter, m: &MeshPart) {
    let face_camera = match m.face_camera {
        FaceCamera::None => 0,
        FaceCamera::Front => 1,
        FaceCamera::Back => 2,
    };
    out.str(&m.shape)
        .f32(m.shape_rate)
        .u8(m.flags)
        .u8(face_camera)
        .zeros(2)
        .f32s(&m.uv_scroll)
        .f32s(&m.base_scale)
        .f32s(&m.grow)
        .f32s(&m.grow_acceleration);
}

fn ground(out: &mut SectionWriter, g: &GroundPart) {
    out.f32s(&g.size).f32s(&g.grow).f32(g.lift).u8(g.flags).zeros(3);
}
