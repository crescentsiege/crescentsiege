#![cfg(test)]

#[path = "../fuzz/fuzz_targets/shape_seed.rs"]
mod shape_seed;

use cs_formats::{
    csb::{self, Csb, Writer},
    effect::{
        self, Asset, BillboardMode, BillboardPart, Effect, EffectPart, EmitKind, FaceCamera, Glow, GlowLayer,
        GlowPulse, GlowTail, GroundPart, MeshPart, PartCommon, PartKind, ParticlePart, PlugShow,
        ReferenceScope, glow, plug, read, write,
    },
    mesh::BlendFactor,
    shape,
};

const TEXTURE: &str = "fx/frame.ktx2";
const SHAPE: &str = "fx/shape.glb";

fn bundle() -> Effect {
    let common = PartCommon {
        state: 0xff,
        src_factor: BlendFactor::SrcAlpha,
        dst_factor: BlendFactor::InvDstColour,
        start_time: 1.25,
        life: 2.0,
        fade_in: 0.3,
        fade_out: 0.4,
        hide_time: 0.5,
        show_time: 0.6,
        offset: [1.0, -2.0, 3.0],
        velocity: [-4.0, 5.0, 6.0],
        acceleration: [7.0, -8.0, 9.0],
        spin: [0.1, -0.2, 0.3],
        frame_rate: 14.0,
        frame_flags: 1,
        frames: vec![Some(TEXTURE.into()), None],
    };
    let particle = ParticlePart {
        max_particles: 15,
        burst: 3,
        emit_kind: EmitKind::Gather,
        flags: 3,
        size_min: 2.5,
        size_max: 1.25,
        life_min: 4.0,
        life_max: 2.0,
        box_min: [2.0, -3.0, 8.0],
        box_max: [1.0, 10.0, -3.0],
        emit_interval: 0.5,
        spread: 45.0,
        gather_point: [-3.0, -8.0, 2.0],
        emit_direction: [1.0, 2.0, -1.0],
        speed: -14.0,
        particle_spin: 2.0,
        gravity: -3.0,
        texture_spin: 4.0,
        grow: [0.75, -0.25],
        keys: vec![[255, 64, 128, 23], [30, 20, 10, 4]],
        emitter_shape: Some(SHAPE.into()),
        emitter_rate: 10.0,
        thin_near: 0.0,
        thin_far: 0.0,
    };
    let billboard = BillboardPart {
        board_count: 4,
        mode: BillboardMode::Screen,
        flags: 1,
        width: 3.25,
        height: 5.0,
        camera_pull: 1.25,
        grow: [-6.0, 7.0],
        grow_acceleration: [8.0, -9.0],
        orientation: [1.0, 0.2, 0.3, 0.4, 2.0, 0.5, 0.6, 0.7, 3.0],
        turn_rate: -12.0,
        turn_axis: [1.0, 0.25, -0.5],
    };
    let mesh = MeshPart {
        shape: SHAPE.into(),
        shape_rate: 10.0,
        flags: 3,
        face_camera: FaceCamera::Back,
        uv_scroll: [-0.125, 0.375],
        base_scale: [1.0, 3.0, 2.0],
        grow: [-2.0, 1.0, 3.0],
        grow_acceleration: [2.0, -1.0, 3.0],
    };
    let ground = GroundPart {
        size: [1.0, 2.0],
        grow: [-3.0, 4.0],
        lift: -0.25,
        flags: 1,
    };
    let parts = [
        PartKind::Particle(particle),
        PartKind::Billboard(billboard),
        PartKind::Mesh(mesh),
        PartKind::Ground(ground),
    ]
    .into_iter()
    .map(|kind| {
        let mut common = common.clone();
        if matches!(kind, PartKind::Mesh(_)) {
            common.frames.clear();
        }
        EffectPart { common, kind }
    })
    .collect();
    Effect {
        life: 18.0,
        speed: 12.0,
        shake_delay: 0.125,
        forward: -1,
        flags: 3,
        parts,
    }
}

#[test]
fn t_fxf_01_round_trips_all_kinds_and_wire_codes() {
    let mut asset = bundle();
    let bytes = write(&asset).unwrap();
    assert_eq!(read(&bytes).unwrap(), asset);
    assert_eq!(write(&read(&bytes).unwrap()).unwrap(), bytes);
    let csb = Csb::parse(&bytes, b'E').unwrap();
    assert_eq!(csb.version(), 1);
    assert_eq!(
        csb.sections().map(|(tag, _)| tag).collect::<Vec<_>>(),
        [*b"HEAD", *b"PART"]
    );
    assert_eq!(csb.require(*b"HEAD").unwrap().remaining(), 16);
    let starts = record_starts(&bytes);
    for (start, code) in starts.into_iter().zip(1..=4) {
        assert_eq!(&bytes[start..start + 4], &[code, 255, 5, 8]);
    }
    let factors = [
        BlendFactor::Zero,
        BlendFactor::One,
        BlendFactor::SrcColour,
        BlendFactor::InvSrcColour,
        BlendFactor::SrcAlpha,
        BlendFactor::InvSrcAlpha,
        BlendFactor::DstColour,
        BlendFactor::InvDstColour,
        BlendFactor::DstAlpha,
        BlendFactor::InvDstAlpha,
    ];
    let start = starts[0];
    for (index, factor) in factors.into_iter().enumerate() {
        asset.parts[0].common.src_factor = factor;
        let bytes = write(&asset).unwrap();
        assert_eq!(bytes[start + 2], (index + 1) as u8);
        assert_eq!(read(&bytes).unwrap().parts[0].common.src_factor, factor);
    }
    asset.parts.clear();
    assert_eq!(read(&write(&asset).unwrap()).unwrap(), asset);
    let seed = include_bytes!("../fuzz/corpus/effect_read/all-parts.cseffect");
    let all_parts = read(seed).unwrap();
    assert_eq!(all_parts.parts.len(), 4);
    assert_eq!(write(&all_parts).unwrap(), seed);
    let seed = include_bytes!("../fuzz/corpus/effect_read/empty.cseffect");
    assert!(read(seed).unwrap().parts.is_empty());
}

fn with_range(thin_near: f32, thin_far: f32) -> Effect {
    let mut asset = bundle();
    let PartKind::Particle(particle) = &mut asset.parts[0].kind else {
        panic!("expected the particle part first");
    };
    particle.thin_near = thin_near;
    particle.thin_far = thin_far;
    asset
}

// FXF-010 (Q-1879): format version 2 adds the particle block's `thin_near` and `thin_far` after `emitter_rate`, and
// round-trips a part setting both or only one of them.
#[test]
fn t_fxf_01_version_2_round_trips_a_particle_thinning_range() {
    let v1 = write(&bundle()).unwrap();
    let v1_starts = record_starts(&v1);
    for (thin_near, thin_far) in [(2.5, 40.0), (0.0, 7.5), (10000.0, 0.0)] {
        let asset = with_range(thin_near, thin_far);
        assert_eq!(asset.format_version(), 2);
        let bytes = write(&asset).unwrap();
        assert_eq!(Csb::parse(&bytes, b'E').unwrap().version(), 2);
        assert_eq!(read(&bytes).unwrap(), asset);
        assert_eq!(write(&read(&bytes).unwrap()).unwrap(), bytes);
        // The particle record is v1's plus the two floats at its end; the other records are unchanged.
        let starts = record_starts(&bytes);
        let end = starts[1] - 4;
        let v1_end = v1_starts[1] - 4;
        assert_eq!(end - starts[0], v1_end - v1_starts[0] + 8);
        assert_eq!(&bytes[starts[0]..end - 8], &v1[v1_starts[0]..v1_end]);
        assert_eq!(&bytes[end - 8..end - 4], &thin_near.to_le_bytes());
        assert_eq!(&bytes[end - 4..end], &thin_far.to_le_bytes());
        let records_end = |bytes: &[u8], starts: [usize; 4]| {
            starts[3] + u32::from_le_bytes(bytes[starts[3] - 4..starts[3]].try_into().unwrap()) as usize
        };
        assert_eq!(
            &bytes[starts[1]..records_end(&bytes, starts)],
            &v1[v1_starts[1]..records_end(&v1, v1_starts)]
        );
    }
}

// PKG-051 (Q-1879): a bundle whose particle parts leave both 0 is written at version 1, byte-identical to the writer
// before format 2 (the corpus seed was written by it); setting a range moves it to version 2.
#[test]
fn pkg_051_an_effect_is_written_at_the_lowest_version_that_expresses_it() {
    assert_eq!((effect::BASE_FORMAT_VERSION, effect::FORMAT_VERSION), (1, 2));
    let seed = include_bytes!("../fuzz/corpus/effect_read/all-parts.cseffect");
    assert_eq!(Csb::parse(seed, b'E').unwrap().version(), 1);
    let mut asset = read(seed).unwrap();
    assert_eq!(asset.format_version(), 1);
    assert_eq!(write(&asset).unwrap(), seed);
    assert_eq!(effect::bundle_version(&write(&bundle()).unwrap()).unwrap(), 1);
    assert_eq!(bundle().format_version(), 1);
    let particle = asset
        .parts
        .iter_mut()
        .find_map(|part| match &mut part.kind {
            PartKind::Particle(particle) => Some(particle),
            _ => None,
        })
        .unwrap();
    assert_eq!(particle.thinning_range(), None);
    particle.thin_far = 12.0;
    assert_eq!(particle.thinning_range(), Some([0.0, 12.0]));
    assert_eq!(asset.format_version(), 2);
    assert_eq!(effect::bundle_version(&write(&asset).unwrap()).unwrap(), 2);
    assert_eq!(with_range(3.0, 0.0).format_version(), 2);
    // Only particle parts count.
    asset
        .parts
        .retain(|part| !matches!(part.kind, PartKind::Particle(_)));
    assert_eq!(asset.format_version(), 1);
}

// FXF-010: the reader takes versions 1 (ranges 0) and 2, and refuses any other; a version 2 particle record read as
// version 1 has bytes left over.
#[test]
fn t_fxf_01_reads_versions_1_and_2_only() {
    let v1 = write(&bundle()).unwrap();
    let PartKind::Particle(particle) = &read(&v1).unwrap().parts[0].kind else {
        panic!("expected the particle part first");
    };
    assert_eq!((particle.thin_near, particle.thin_far), (0.0, 0.0));
    let v2 = write(&with_range(2.0, 6.0)).unwrap();
    for version in [0_u16, 3, 4, u16::MAX] {
        for bytes in [&v1, &v2] {
            let mut patched = bytes.clone();
            patched[4..6].copy_from_slice(&version.to_le_bytes());
            assert!(
                matches!(read(&patched), Err(effect::Error::Version(v)) if v == version),
                "accepted version {version}"
            );
        }
    }
    let mut as_v1 = v2.clone();
    as_v1[4..6].copy_from_slice(&1_u16.to_le_bytes());
    assert!(read(&as_v1).is_err());
}

// FXF-010, 19 §2.4: each of `thin_near` and `thin_far` is finite and in 0 – 10,000, checked by the reader and the
// writer.
#[test]
fn t_fxf_01_rejects_out_of_range_and_non_finite_thinning_ranges() {
    for (thin_near, thin_far) in [(0.0, 10000.0), (10000.0, 0.0), (1.0, 10000.0)] {
        assert!(write(&with_range(thin_near, thin_far)).is_ok());
    }
    for bad in [
        -1.0,
        -0.5,
        10000.5,
        20000.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        for asset in [with_range(bad, 1.0), with_range(1.0, bad)] {
            let error = write(&asset).unwrap_err().to_string();
            assert!(error.contains("thin_"), "{error}");
        }
    }
    let bytes = write(&with_range(2.0, 6.0)).unwrap();
    let end = record_starts(&bytes)[1] - 4;
    reject_floats(&bytes, end - 8, &[(0..8, 0.0, 10000.0)]);
}

// FXF-010, 19 §2.4 (Q-1881): when both `thin_near` and `thin_far` are non-zero, near < far; equal or reversed is a
// format error in the reader, the validator and the writer. With one side 0 the other may take any value.
#[test]
fn t_fxf_01_both_thinning_sides_set_must_be_ordered() {
    for (thin_near, thin_far) in [(2.0, 6.0), (0.5, 0.75), (9999.5, 10000.0)] {
        let asset = with_range(thin_near, thin_far);
        let bytes = write(&asset).unwrap();
        assert_eq!(read(&bytes).unwrap(), asset);
        effect::validate(&bytes).unwrap();
    }
    for value in [0.5, 6.0, 10000.0] {
        for asset in [with_range(value, 0.0), with_range(0.0, value)] {
            let bytes = write(&asset).unwrap();
            assert_eq!(read(&bytes).unwrap(), asset);
            effect::validate(&bytes).unwrap();
        }
    }
    let ordering = |error: String| {
        assert!(
            error.contains("part[0]") && error.contains("thin_near") && error.contains("less than thin_far"),
            "{error}"
        );
    };
    for (thin_near, thin_far) in [(5.0, 5.0), (6.0, 2.0), (10000.0, 10000.0), (10000.0, 0.5)] {
        ordering(write(&with_range(thin_near, thin_far)).unwrap_err().to_string());
    }
    // The same ranges patched into a valid version 2 record.
    let bytes = write(&with_range(2.0, 6.0)).unwrap();
    let end = record_starts(&bytes)[1] - 4;
    for (thin_near, thin_far) in [(6.0_f32, 6.0_f32), (7.0, 6.0), (2.0, 2.0), (2.0, 1.0)] {
        let mut patched = bytes.clone();
        patched[end - 8..end - 4].copy_from_slice(&thin_near.to_le_bytes());
        patched[end - 4..end].copy_from_slice(&thin_far.to_le_bytes());
        ordering(read(&patched).unwrap_err().to_string());
        ordering(effect::validate(&patched).unwrap_err().to_string());
    }
}

#[test]
fn t_fxf_01_refuses_invalid_csb_sections_and_records() {
    let bytes = write(&bundle()).unwrap();
    let csb = Csb::parse(&bytes, b'E').unwrap();
    let mut sections = csb.sections();
    let (head, head_bytes) = sections.next().unwrap();
    let (part, part_bytes) = sections.next().unwrap();
    let encode = |sections: &[(_, &[u8])]| {
        sections
            .iter()
            .fold(Writer::new(b'E', 1), |writer, (tag, data)| {
                writer.push(*tag, data.to_vec())
            })
            .finish()
    };
    assert_eq!(
        read(&encode(&[
            (head, head_bytes),
            (*b"FUTR", b"ignored"),
            (part, part_bytes)
        ]))
        .unwrap(),
        bundle()
    );
    for sections in [
        vec![(head, head_bytes)],
        vec![(part, part_bytes)],
        vec![(part, part_bytes), (head, head_bytes)],
    ] {
        assert!(read(&encode(&sections)).is_err());
    }
    let starts = record_starts(&bytes);
    let head = section_offset(&bytes, 0);
    let part = section_offset(&bytes, 1);
    for (offset, bad) in [
        (0, b"CSBT".to_vec()),
        (4, 3_u16.to_le_bytes().to_vec()),
        (12 + csb::ENTRY_LEN + 4, (head as u32).to_le_bytes().to_vec()),
        (12 + csb::ENTRY_LEN + 8, u32::MAX.to_le_bytes().to_vec()),
        (head + 14, 3_u16.to_le_bytes().to_vec()),
        (head + 14, 5_u16.to_le_bytes().to_vec()),
        (head + 14, 33_u16.to_le_bytes().to_vec()),
        (part, 7_u32.to_le_bytes().to_vec()),
        (part, 8_u32.to_le_bytes().to_vec()),
        (part, 65_537_u32.to_le_bytes().to_vec()),
        (part, ((starts[1] - starts[0] - 3) as u32).to_le_bytes().to_vec()),
        (part, ((starts[1] - starts[0] - 5) as u32).to_le_bytes().to_vec()),
    ] {
        reject_patch(&bytes, offset, &bad);
    }
    for size in [0, 12, head + 15, part + 4, bytes.len() - 8] {
        assert!(
            read(&bytes[..size]).is_err(),
            "accepted truncated prefix of {size} bytes"
        );
    }
}

#[test]
fn t_fxf_01_rejects_all_out_of_range_floats_and_non_finite_values() {
    let bytes = write(&bundle()).unwrap();
    let starts = record_starts(&bytes);
    let head = section_offset(&bytes, 0);
    reject_floats(
        &bytes,
        head,
        &[(0..4, 0.0, 3600.0), (4..8, 0.0, 1000.0), (8..12, 0.0, 60.0)],
    );
    for start in starts {
        reject_floats(
            &bytes,
            start,
            &[
                (4..28, 0.0, 3600.0),
                (28..64, -10000.0, 10000.0),
                (64..76, -1000.0, 1000.0),
                (76..80, 0.0, 1000.0),
            ],
        );
    }
    let with_frames = 86 + 4 + TEXTURE.len();
    let emitter_rate = 106 + 8 + 2 + SHAPE.len();
    reject_floats(
        &bytes,
        starts[0] + with_frames,
        &[
            (8..16, 0.0, 1000.0),
            (16..24, 0.0, 3600.0),
            (24..48, -10000.0, 10000.0),
            (48..52, 0.0, 3600.0),
            (52..56, 0.0, 360.0),
            (56..80, -10000.0, 10000.0),
            (80..104, -1000.0, 1000.0),
            (emitter_rate..emitter_rate + 4, 0.0, 1000.0),
        ],
    );
    reject_floats(
        &bytes,
        starts[1] + with_frames,
        &[
            (4..12, 0.0, 1000.0),
            // Q-2314: `camera_pull` may be negative.
            (12..32, -1000.0, 1000.0),
            (32..68, -16.0, 16.0),
            (68..72, -1000.0, 1000.0),
            (72..84, -16.0, 16.0),
        ],
    );
    reject_floats(
        &bytes,
        starts[2] + 86 + 2 + SHAPE.len(),
        &[
            (0..4, 0.0, 1000.0),
            (8..16, -1000.0, 1000.0),
            (16..28, 0.0, 1000.0),
            (28..52, -1000.0, 1000.0),
        ],
    );
    reject_floats(
        &bytes,
        starts[3] + with_frames,
        &[
            (0..8, 0.0, 1000.0),
            (8..16, -1000.0, 1000.0),
            (16..20, -100.0, 100.0),
        ],
    );
}

#[test]
fn t_fxf_01_rejects_bad_flags_codes_reserved_fields_and_counts() {
    let bytes = write(&bundle()).unwrap();
    let [particle, billboard, mesh, ground] = record_starts(&bytes);
    let head = section_offset(&bytes, 0);
    let with_frames = 86 + 4 + TEXTURE.len();
    let p = particle + with_frames;
    let b = billboard + with_frames;
    let m = mesh + 86 + 2 + SHAPE.len();
    let g = ground + with_frames;
    for (offset, value) in [
        (head + 12, 0),
        (head + 12, 2),
        (head + 13, 4),
        (particle, 0),
        (particle, 5),
        (particle + 2, 0),
        (particle + 3, 11),
        (particle + 80, 2),
        (particle + 81, 1),
        (particle + 82, 1),
        (particle + 83, 1),
        (particle + 88, b'A'),
        (particle + 88, 0xff),
        (p + 4, 3),
        (p + 5, 4),
        (p + 6, 1),
        (p + 7, 1),
        (b, 0),
        (b, 17),
        (b + 1, 3),
        (b + 2, 2),
        (b + 3, 1),
        (m + 4, 4),
        (m + 5, 3),
        (m + 6, 1),
        (m + 7, 1),
        (g + 20, 2),
        (g + 21, 1),
        (g + 22, 1),
        (g + 23, 1),
    ] {
        reject_patch(&bytes, offset, &[value]);
    }
    for (offset, value) in [
        (particle + 84, 257_u16),
        (particle + 84, 256),
        (particle + 86, 65_535),
        (p, 0),
        (p, 1025),
        (p + 2, 0),
        (p + 2, 1025),
        (p + 104, 257),
        (p + 104, 256),
        (mesh + 84, 1),
        (mesh + 86, 0),
    ] {
        reject_patch(&bytes, offset, &value.to_le_bytes());
    }
    let mut no_emission = bytes;
    no_emission[p + 2..p + 4].fill(0);
    no_emission[p + 4] = 0;
    let effect = read(&no_emission).unwrap();
    assert_eq!(write(&effect).unwrap(), no_emission);
}

#[test]
fn t_fxf_01_burst_bounds_depend_on_emission_kind() {
    for kind in [EmitKind::None, EmitKind::Spread, EmitKind::Gather] {
        for burst in [0, 1, 1024, 1025] {
            let mut effect = bundle();
            let PartKind::Particle(particle) = &mut effect.parts[0].kind else {
                panic!("expected a particle part");
            };
            particle.emit_kind = kind;
            particle.burst = burst;
            if burst <= 1024 && (burst > 0 || kind == EmitKind::None) {
                assert_eq!(read(&write(&effect).unwrap()).unwrap(), effect);
            } else {
                assert!(write(&effect).unwrap_err().to_string().contains("burst"));
            }
        }
    }
}

#[test]
fn t_fxf_01_writer_enforces_count_and_record_limits() {
    let mut effect = bundle();
    let mut part = effect.parts[3].clone();
    part.common.frames = vec![Some("a".repeat(255)); 256];
    part.common.frames[0] = Some("a".repeat(72));
    part.common.frames[1] = Some("a".repeat(72));
    effect.parts = vec![part; 32];
    let bytes = write(&effect).unwrap();
    let mut records = Csb::parse(&bytes, b'E').unwrap().require(*b"PART").unwrap();
    assert_eq!(records.u32().unwrap(), 65_536);
    assert_eq!(read(&bytes).unwrap(), effect);
    effect.parts.push(effect.parts[0].clone());
    assert!(write(&effect).is_err());
    effect.parts.pop();
    effect.parts[0].common.frames[0].as_mut().unwrap().push('a');
    assert!(write(&effect).is_err());
    effect.parts[0].common.frames.push(None);
    assert!(write(&effect).is_err());

    let mut effect = bundle();
    let PartKind::Particle(part) = &mut effect.parts[0].kind else {
        unreachable!()
    };
    part.keys.resize(256, [0; 4]);
    assert_eq!(read(&write(&effect).unwrap()).unwrap(), effect);
    let PartKind::Particle(part) = &mut effect.parts[0].kind else {
        unreachable!()
    };
    part.keys.push([0; 4]);
    assert!(write(&effect).is_err());

    let mut effect = bundle();
    effect.parts[2].common.frames.push(None);
    assert!(write(&effect).is_err());
    effect.parts[2].common.frames.clear();
    effect.parts[0].common.frames[0] = Some(String::new());
    assert!(write(&effect).is_err());
    effect.parts[0].common.frames[0] = Some("a".repeat(256));
    assert!(write(&effect).is_err());
    effect.parts[0].common.frames.clear();
    effect.shake_delay = f32::NAN;
    assert!(write(&effect).is_err());
}

#[test]
fn t_fxf_01_validates_referenced_textures_and_shapes() {
    let bytes = write(&bundle()).unwrap();
    let shape = shape::finish_glb(shape_seed::builder(false)).unwrap();
    effect::validate_with_refs(&bytes, ReferenceScope::Release, |id| match id {
        TEXTURE => Some(Asset::Texture),
        SHAPE => Some(Asset::Mesh(&shape)),
        _ => None,
    })
    .unwrap();
    effect::validate_with_refs(&bytes, ReferenceScope::Package, |_| None).unwrap();
    let missing = effect::validate_with_refs(&bytes, ReferenceScope::Release, |_| None).unwrap_err();
    assert!(missing.to_string().contains("part[0].frames[0]"));
    assert!(missing.to_string().contains("missing from the release"));
    let texture_error =
        effect::validate_with_refs(&bytes, ReferenceScope::Package, |_| Some(Asset::Mesh(&shape)))
            .unwrap_err();
    assert!(texture_error.to_string().contains("must be a texture"));
    let shape_error = effect::validate_with_refs(&bytes, ReferenceScope::Package, |id| {
        if id == TEXTURE {
            Some(Asset::Texture)
        } else {
            Some(Asset::Mesh(b"not a shape"))
        }
    })
    .unwrap_err();
    assert!(shape_error.to_string().contains("part[0].emitter_shape"));
    assert!(shape_error.to_string().contains("must hold a shape"));
    let mut without_emitter = bundle();
    let PartKind::Particle(particle) = &mut without_emitter.parts[0].kind else {
        unreachable!()
    };
    particle.emitter_shape = None;
    let error =
        effect::validate_with_refs(&write(&without_emitter).unwrap(), ReferenceScope::Package, |_| {
            Some(Asset::Texture)
        })
        .unwrap_err();
    assert!(error.to_string().contains("part[2].shape"));
}

// FXF-012 (Q-2314): a billboard's `camera_pull` may be negative, down to -1000: -0.4 loads and survives a round
// trip, and -1000.1 is refused.
#[test]
fn fxf_012_q2314_a_negative_camera_pull_round_trips_down_to_minus_1000() {
    let mut effect = bundle();
    let PartKind::Billboard(board) = &mut effect.parts[1].kind else {
        panic!("part 1 is the billboard");
    };
    board.camera_pull = -0.4;
    let bytes = write(&effect).unwrap();
    assert_eq!(read(&bytes).unwrap(), effect);
    let pull = record_starts(&bytes)[1] + 86 + 4 + TEXTURE.len() + 12;
    assert_eq!(bytes[pull..pull + 4], (-0.4f32).to_le_bytes());
    reject_patch(&bytes, pull, &(-1000.1f32).to_le_bytes());
    let PartKind::Billboard(board) = &mut effect.parts[1].kind else {
        unreachable!()
    };
    board.camera_pull = -1000.1;
    assert!(write(&effect).is_err());
}

fn reject_floats(bytes: &[u8], start: usize, ranges: &[(std::ops::Range<usize>, f32, f32)]) {
    for (range, min, max) in ranges {
        for offset in range.clone().step_by(4) {
            for bad in [min - 1.0, max + 1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                reject_patch(bytes, start + offset, &bad.to_le_bytes());
            }
        }
    }
}

fn reject_patch(bytes: &[u8], offset: usize, bad: &[u8]) {
    let mut patched = bytes.to_vec();
    patched[offset..offset + bad.len()].copy_from_slice(bad);
    assert!(read(&patched).is_err(), "accepted patch {bad:?} at byte {offset}");
}

fn record_starts(bytes: &[u8]) -> [usize; 4] {
    let mut at = section_offset(bytes, 1);
    std::array::from_fn(|_| {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let start = at + 4;
        at = start + len;
        start
    })
}

fn section_offset(bytes: &[u8], section: usize) -> usize {
    let at = csb::HEADER_LEN + csb::ENTRY_LEN * section + 4;
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

const PLUG_FILE: &str = "fx/spark.csfxplug";
const ENTRY: &str = "[[entry]]\neffect = 'fx/spark.cseffect'\njoint = 9\n";
const GLOW_FILE: &str = "fx/spark.csglow";
const GLOW: &str = "effect = 'fx/spark.cseffect'\n";

#[test]
fn t_fxf_02_loads_plugs_and_applies_defaults() {
    let seed = include_bytes!("../fuzz/corpus/fxplug_parse/joint.csfxplug");
    assert_eq!(plug::parse(PLUG_FILE, seed).unwrap().entry.len(), 1);
    let entries = plug::parse(PLUG_FILE, ENTRY.repeat(16).as_bytes()).unwrap().entry;
    assert_eq!(entries.len(), 16);
    assert_eq!(entries[0].effect, "fx/spark.cseffect");
    assert_eq!(entries[0].joint, 9);
    assert_eq!(entries[0].offset, [0.0; 3]);
    assert_eq!(entries[0].direction, [0.0, 0.0, 1.0]);
    assert_eq!(entries[0].scale, 1.0);
    assert_eq!(entries[0].show, PlugShow::Always);
    assert_eq!(entries[0].period, 6.0);
    let custom = format!(
        "{ENTRY}offset = [1, -2, 3]\ndirection = [3, 2, 1]\nscale = 0.001\nshow = 'periodic'\nperiod = 0.1\n{ENTRY}show = 'moving'\n"
    );
    let entries = plug::parse(PLUG_FILE, custom.as_bytes()).unwrap().entry;
    assert_eq!(entries[0].offset, [1.0, -2.0, 3.0]);
    assert_eq!(entries[0].direction, [3.0, 2.0, 1.0]);
    assert_eq!(entries[0].scale, 0.001);
    assert_eq!(entries[0].show, PlugShow::Periodic);
    assert_eq!(entries[0].period, 0.1);
    assert_eq!(entries[1].show, PlugShow::Moving);
}

#[test]
fn t_fxf_02_rejects_invalid_plugs_with_a_file_and_key() {
    for (text, key) in [
        (String::new(), "entry"),
        ("entry = []".into(), "entry"),
        (ENTRY.repeat(17), "entry"),
        (ENTRY.replace("joint = 9", "joint = 1024"), "entry[0].joint"),
        (ENTRY.replace("joint = 9", "joint = 1.0"), "entry[0].joint"),
        (ENTRY.replace("joint = 9\n", ""), "entry[0].joint"),
        (ENTRY.replace(".cseffect", ".ktx2"), "entry[0].effect"),
        (ENTRY.replace("fx/spark", "fx/../spark"), "entry[0].effect"),
        (format!("{ENTRY}direction = [0, -0.0, 0]\n"), "entry[0].direction"),
        (format!("{ENTRY}offset = [0, 1001, 0]\n"), "entry[0].offset[1]"),
        (format!("{ENTRY}scale = nan\n"), "entry[0].scale"),
        (format!("{ENTRY}period = 0.09\n"), "entry[0].period"),
        (format!("{ENTRY}show = 'never'\n"), "entry[0].show"),
        (format!("{ENTRY}extra = 2\n"), "entry[0].extra"),
    ] {
        let error = plug::parse(PLUG_FILE, text.as_bytes()).unwrap_err();
        assert_descriptor_error(error, PLUG_FILE, key);
    }
    let error = plug::validate_with_refs(PLUG_FILE, ENTRY.as_bytes(), ReferenceScope::Package, |_| {
        Some(Asset::Texture)
    })
    .unwrap_err();
    assert_descriptor_error(error, PLUG_FILE, "entry[0].effect");
    plug::validate_with_refs(PLUG_FILE, ENTRY.as_bytes(), ReferenceScope::Package, |_| None).unwrap();
    let error =
        plug::validate_with_refs(PLUG_FILE, ENTRY.as_bytes(), ReferenceScope::Release, |_| None).unwrap_err();
    assert_descriptor_error(error, PLUG_FILE, "entry[0].effect");
}

#[test]
fn t_fxf_03_applies_all_glow_defaults_and_loads_explicit_values() {
    let seed = include_bytes!("../fuzz/corpus/glow_parse/layers.csglow");
    let skin = include_bytes!("../fuzz/corpus/effect_read/all-parts.cseffect");
    glow::validate_with_refs(GLOW_FILE, seed, ReferenceScope::Release, |_| {
        Some(Asset::Bundle(skin))
    })
    .unwrap();
    assert_eq!(
        glow::parse(GLOW_FILE, GLOW.as_bytes()).unwrap(),
        Glow {
            effect: "fx/spark.cseffect".into(),
            skin_part: 0,
            jitter_steps: 1000,
            jitter_step: 0.01,
            pulse: GlowPulse {
                amplitude: 0.07,
                offset: 0.035,
                rate: 1.2
            },
            layer: vec![GlowLayer {
                yaw: 0.0,
                push: 0,
                frame_offset: 0
            }],
            tail: GlowTail {
                effect: None,
                count: 2,
                scale: 0.7,
                region_start: [0.25; 3],
                region_steps: 50,
                region_step: [0.01; 3]
            },
            trail_colour: None,
        }
    );
    let explicit = br#"
effect = "fx/spark.cseffect"
skin_part = 1
jitter_steps = 50
jitter_step = 0.04
trail_colour = [23, 45, 67, 89]
[pulse]
amplitude = 2
offset = -1
rate = 4
[[layer]]
yaw = 0.5
push = -1
frame_offset = 255
[[layer]]
push = 1
[tail]
effect = "fx/tail.cseffect"
count = 8
scale = 4
region_start = [0.1, 0.25, 0.75]
region_steps = 2
region_step = [0.2, 0.0, -0.2]
"#;
    let parsed = glow::parse(GLOW_FILE, explicit).unwrap();
    assert_eq!(
        parsed.pulse,
        GlowPulse {
            amplitude: 2.0,
            offset: -1.0,
            rate: 4.0
        }
    );
    assert_eq!(
        parsed.layer,
        [
            GlowLayer {
                yaw: 0.5,
                push: -1,
                frame_offset: 255
            },
            GlowLayer {
                yaw: 0.0,
                push: 1,
                frame_offset: 0
            },
        ]
    );
    assert_eq!(
        parsed.tail,
        GlowTail {
            effect: Some("fx/tail.cseffect".into()),
            count: 8,
            scale: 4.0,
            region_start: [0.1, 0.25, 0.75],
            region_steps: 2,
            region_step: [0.2, 0.0, -0.2],
        }
    );
    assert_eq!(parsed.skin_part, 1);
    assert_eq!(parsed.jitter_steps, 50);
    assert_eq!(parsed.jitter_step, 0.04);
    assert_eq!(parsed.trail_colour, Some([23, 45, 67, 89]));
    let written = glow::write(&parsed).unwrap();
    assert_eq!(glow::parse(GLOW_FILE, written.as_bytes()).unwrap(), parsed);
    let mut invalid = parsed;
    invalid.tail.region_step = [0.1, -1.1, 0.1];
    assert!(
        glow::write(&invalid)
            .unwrap_err()
            .to_string()
            .contains("tail.region_step[1]")
    );
}

#[test]
fn t_fxf_03_rejects_invalid_glow_fields_and_non_billboard_skins() {
    for (suffix, key) in [
        ("skin_part = 32", "skin_part"),
        ("jitter_steps = 0", "jitter_steps"),
        ("jitter_step = inf", "jitter_step"),
        ("trail_colour = [0, 0, 0, 256]", "trail_colour[3]"),
        ("layer = []", "layer"),
        ("[pulse]\noffset = -11", "pulse.offset"),
        ("[pulse]\nunknown = 1", "pulse.unknown"),
        ("[[layer]]\nyaw = 3.2", "layer[0].yaw"),
        ("[[layer]]\npush = -2", "layer[0].push"),
        ("[[layer]]\nframe_offset = 256", "layer[0].frame_offset"),
        ("[tail]\ncount = 9", "tail.count"),
        ("[tail]\neffect = 'fx/tail.csglow'", "tail.effect"),
        ("[tail]\nregion_steps = 100001", "tail.region_steps"),
        ("[tail]\nregion_start = [0.0, 1.0, -0.1]", "tail.region_start[2]"),
        ("[tail]\nregion_step = -1", "tail.region_step"),
        ("[tail]\nregion_step = [0.0, 1.1, -1.0]", "tail.region_step[1]"),
        ("[tail]\nregion_step = [0.0, 0.0]", "tail.region_step"),
    ] {
        let error = glow::parse(GLOW_FILE, format!("{GLOW}{suffix}").as_bytes()).unwrap_err();
        assert_descriptor_error(error, GLOW_FILE, key);
    }
    let layers = "[[layer]]\n".repeat(9);
    let error = glow::parse(GLOW_FILE, format!("{GLOW}{layers}").as_bytes()).unwrap_err();
    assert_descriptor_error(error, GLOW_FILE, "layer");

    let bytes = write(&bundle()).unwrap();
    let resolve = |_: &str| Some(Asset::Bundle(&bytes));
    for index in [0, 2, 3, 4] {
        let glow = format!("{GLOW}skin_part = {index}");
        let error = glow::validate_with_refs(GLOW_FILE, glow.as_bytes(), ReferenceScope::Package, resolve)
            .unwrap_err();
        assert_descriptor_error(error, GLOW_FILE, "skin_part");
    }
    let glow = format!("{GLOW}skin_part = 1\n[tail]\neffect = 'fx/tail.cseffect'\n");
    glow::validate_with_refs(GLOW_FILE, glow.as_bytes(), ReferenceScope::Release, resolve).unwrap();
    let error = glow::validate_with_refs(GLOW_FILE, glow.as_bytes(), ReferenceScope::Package, |id| {
        if id == "fx/tail.cseffect" {
            Some(Asset::Texture)
        } else {
            resolve(id)
        }
    })
    .unwrap_err();
    assert_descriptor_error(error, GLOW_FILE, "tail.effect");
    glow::validate_with_refs(GLOW_FILE, glow.as_bytes(), ReferenceScope::Package, |_| None).unwrap();
    let error =
        glow::validate_with_refs(GLOW_FILE, glow.as_bytes(), ReferenceScope::Release, |_| None).unwrap_err();
    assert_descriptor_error(error, GLOW_FILE, "effect");
}

#[test]
fn t_fxf_02_and_03_bound_and_check_descriptor_input() {
    let oversized = vec![b' '; effect::MAX_DESCRIPTOR_BYTES + 1];
    for (file, validate) in [
        (PLUG_FILE, plug::validate as fn(_, _) -> _),
        (GLOW_FILE, glow::validate),
    ] {
        assert!(
            validate(file, &oversized)
                .unwrap_err()
                .to_string()
                .contains("larger")
        );
        assert!(validate(file, b"\xff").unwrap_err().to_string().contains("UTF-8"));
    }
}

fn assert_descriptor_error(error: effect::DescriptorError, file: &str, key: &str) {
    assert_eq!(error.file, file);
    assert_eq!(error.key(), Some(key), "{error}");
    assert!(error.to_string().starts_with(&format!("{file}: {key}:")));
}
