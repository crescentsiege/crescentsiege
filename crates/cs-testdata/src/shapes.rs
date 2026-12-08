//! Synthetic shape asset (MESH-040 to MESH-045): animated root, plain progressive part,
//! camera-facing billboard part (`face_camera_y`), wind-swaying part (`sway`), and attached
//! solid + climb collision meshes.

use cs_formats::gltf::{
    AccessorData, AccessorSpec, Animation, AnimationSampler, CS_COLLISION, CS_PART, CS_SHAPE, Channel,
    ChannelTarget, ElementType, GlbBuilder, Interpolation, Node, Primitive, TargetPath,
};
use cs_formats::mesh::collision::CollisionKind;
use cs_formats::mesh::{Material, TextureSource};
use cs_formats::shape::{self, PartBehavior, ShapeRoot, Sway};

use crate::error::Error;
use crate::meshes::{build_progressive_primitive, gltf_material, gltf_mesh, gltf_scene};
use crate::textures::GeneratedFile;

fn linear_sampler(input: u32, output: u32) -> AnimationSampler {
    let mut s = AnimationSampler::default();
    s.input = input;
    s.interpolation = Interpolation::Linear;
    s.output = output;
    s
}

fn root_channel(sampler: u32, path: TargetPath) -> Channel {
    let mut target = ChannelTarget::default();
    target.node = Some(0);
    target.path = path;
    let mut ch = Channel::default();
    ch.sampler = sampler;
    ch.target = target;
    ch
}

/// Generates `meshes/shape_banner.glb`.
pub(crate) fn generate_all() -> Result<Vec<GeneratedFile>, Error> {
    let id = "meshes/shape_banner.glb";
    let mut b = GlbBuilder::new();

    let add = |b: &mut GlbBuilder, spec: AccessorSpec| {
        b.add_accessor(spec).map_err(|source| Error::Gltf {
            asset_id: id.to_owned(),
            source,
        })
    };

    // Part 0 mesh: progressive post/base (mesh 0, material 0).
    let base_prim = build_progressive_primitive(id, &mut b, 0)?;

    // Part 1 mesh: billboard emblem quad (mesh 1, material 1).
    let bill_pos = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                -0.35, -0.35, 0.0, //
                0.35, -0.35, 0.0, //
                0.35, 0.35, 0.0, //
                -0.35, 0.35, 0.0, //
            ]),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let quad_norm = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                0.0, 0.0, 1.0, //
                0.0, 0.0, 1.0, //
                0.0, 0.0, 1.0, //
                0.0, 0.0, 1.0, //
            ]),
            ElementType::Vec3,
        )
        .vertex(),
    )?;
    let quad_uv = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                0.0, 1.0, //
                1.0, 1.0, //
                1.0, 0.0, //
                0.0, 0.0, //
            ]),
            ElementType::Vec2,
        )
        .vertex(),
    )?;
    let quad_idx = add(
        &mut b,
        AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
    )?;

    let mut bill_prim = Primitive::default();
    bill_prim.attributes.insert("POSITION".into(), bill_pos);
    bill_prim.attributes.insert("NORMAL".into(), quad_norm);
    bill_prim.attributes.insert("TEXCOORD_0".into(), quad_uv);
    bill_prim.indices = Some(quad_idx);
    bill_prim.material = Some(1);

    // Part 2 mesh: swaying banner cloth quad (mesh 2, material 2).
    let sway_pos = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                -0.4, -0.8, 0.0, //
                0.4, -0.8, 0.0, //
                0.4, 0.0, 0.0, //
                -0.4, 0.0, 0.0, //
            ]),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let mut sway_prim = Primitive::default();
    sway_prim.attributes.insert("POSITION".into(), sway_pos);
    sway_prim.attributes.insert("NORMAL".into(), quad_norm);
    sway_prim.attributes.insert("TEXCOORD_0".into(), quad_uv);
    sway_prim.indices = Some(quad_idx);
    sway_prim.material = Some(2);

    // Solid collision mesh (mesh 3).
    let solid_pos = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                -0.5, 0.0, -0.5, //
                0.5, 0.0, -0.5, //
                0.5, 2.0, -0.5, //
                -0.5, 2.0, -0.5, //
            ]),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let mut solid_prim = Primitive::default();
    solid_prim.attributes.insert("POSITION".into(), solid_pos);
    solid_prim.indices = Some(quad_idx);
    solid_prim
        .extensions
        .insert(CS_COLLISION.into(), CollisionKind::Solid.to_json());

    // Climb collision mesh (mesh 4).
    let climb_pos = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                -0.25, 0.0, 0.25, //
                0.25, 0.0, 0.25, //
                0.25, 1.5, 0.25, //
                -0.25, 1.5, 0.25, //
            ]),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let mut climb_prim = Primitive::default();
    climb_prim.attributes.insert("POSITION".into(), climb_pos);
    climb_prim.indices = Some(quad_idx);
    climb_prim
        .extensions
        .insert(CS_COLLISION.into(), CollisionKind::Climb.to_json());

    // Root animation (MESH-043): looping translation, rotation, and scale on node 0.
    let anim_times = add(
        &mut b,
        AccessorSpec::new(AccessorData::F32(vec![0.0, 1.0, 2.0]), ElementType::Scalar).bounds(),
    )?;
    let anim_trans = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                0.0, 0.0, 0.0, //
                0.0, 0.25, 0.0, //
                0.0, 0.0, 0.0, //
            ]),
            ElementType::Vec3,
        ),
    )?;
    let half_angle = std::f32::consts::FRAC_PI_4 * 0.5;
    let s = half_angle.sin();
    let c = half_angle.cos();
    let anim_rot = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                0.0, 0.0, 0.0, 1.0, //
                0.0, s, 0.0, c, //
                0.0, 0.0, 0.0, 1.0, //
            ]),
            ElementType::Vec4,
        ),
    )?;
    let anim_scale = add(
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                1.0, 1.0, 1.0, //
                1.05, 1.05, 1.05, //
                1.0, 1.0, 1.0, //
            ]),
            ElementType::Vec3,
        ),
    )?;

    // Materials for the three drawable parts.
    let mut mat_base = Material::default();
    mat_base.texture = TextureSource::Single("textures/bc1_rgb_mips.ktx2".into());

    let mut mat_billboard = Material::default();
    mat_billboard.texture = TextureSource::Single("textures/anim_loop.cstexseq".into());
    mat_billboard.lit = false;
    mat_billboard.two_sided = true;

    let mut mat_sway = Material::default();
    mat_sway.texture = TextureSource::Frames {
        fps: 2.0,
        frames: vec![
            Some("textures/seq_frame_0.ktx2".into()),
            Some("textures/seq_frame_1.ktx2".into()),
            Some("textures/seq_frame_2.ktx2".into()),
        ],
    };
    mat_sway.two_sided = true;

    let doc = b.document_mut();
    doc.materials.push(gltf_material("shape_base_mat", &mat_base));
    doc.materials
        .push(gltf_material("shape_billboard_mat", &mat_billboard));
    doc.materials.push(gltf_material("shape_sway_mat", &mat_sway));

    doc.meshes.push(gltf_mesh("base_progressive", vec![base_prim]));
    doc.meshes.push(gltf_mesh("billboard_emblem", vec![bill_prim]));
    doc.meshes.push(gltf_mesh("swaying_banner", vec![sway_prim]));
    doc.meshes.push(gltf_mesh("shape_solid_col", vec![solid_prim]));
    doc.meshes.push(gltf_mesh("shape_climb_col", vec![climb_prim]));

    // Nodes:
    // 0: shape root (CS_shape -> collision: 4, climb: 5), children [1, 2, 3, 4]
    // 1: plain progressive base part
    // 2: billboard part (CS_part face_camera_y = true)
    // 3: swaying part (CS_part sway)
    // 4: solid collision child
    // 5: detached climb collision node (also listed in scene)
    let mut root = Node::default();
    root.name = Some("banner_root".into());
    root.children = vec![1, 2, 3, 4];
    root.extensions.insert(
        CS_SHAPE.into(),
        ShapeRoot {
            collision: Some(4),
            climb: Some(5),
        }
        .to_json(),
    );

    let mut part_base = Node::default();
    part_base.name = Some("base_part".into());
    part_base.mesh = Some(0);
    part_base.translation = Some([0.0, 0.0, 0.0]);

    let mut part_billboard = Node::default();
    part_billboard.name = Some("billboard_part".into());
    part_billboard.mesh = Some(1);
    part_billboard.translation = Some([0.0, 2.2, 0.0]);
    part_billboard.extensions.insert(
        CS_PART.into(),
        PartBehavior {
            face_camera_y: true,
            sway: None,
        }
        .to_json(),
    );

    let mut part_sway = Node::default();
    part_sway.name = Some("sway_part".into());
    part_sway.mesh = Some(2);
    part_sway.translation = Some([0.0, 1.8, 0.1]);
    part_sway.extensions.insert(
        CS_PART.into(),
        PartBehavior {
            face_camera_y: false,
            sway: Some(Sway {
                angles: [0.15, 0.05, 0.2],
                retarget_max: 2.0,
            }),
        }
        .to_json(),
    );

    let mut col_solid = Node::default();
    col_solid.name = Some("solid_collision".into());
    col_solid.mesh = Some(3);

    let mut col_climb = Node::default();
    col_climb.name = Some("climb_collision".into());
    col_climb.mesh = Some(4);
    col_climb.translation = Some([0.0, 0.0, 0.1]);

    doc.nodes
        .extend([root, part_base, part_billboard, part_sway, col_solid, col_climb]);
    doc.scenes.push(gltf_scene("shape_banner", vec![0, 5]));
    doc.scene = Some(0);

    let mut anim = Animation::default();
    anim.name = Some("root_loop".into());
    anim.samplers = vec![
        linear_sampler(anim_times, anim_trans),
        linear_sampler(anim_times, anim_rot),
        linear_sampler(anim_times, anim_scale),
    ];
    anim.channels = vec![
        root_channel(0, TargetPath::Translation),
        root_channel(1, TargetPath::Rotation),
        root_channel(2, TargetPath::Scale),
    ];
    doc.animations.push(anim);

    let bytes = shape::finish_glb(b).map_err(|source| Error::Shape {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(vec![GeneratedFile {
        id: id.to_owned(),
        bytes,
    }])
}
