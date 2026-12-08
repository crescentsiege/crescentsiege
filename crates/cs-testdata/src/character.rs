//! Synthetic character assets (specs/15, CHR-001 to CHR-052):
//! skeleton with joint-scale case, animation timeline, clip table with events and upper-body
//! clips, skinned parts in slots (plus collision part), weapon plug with trail, simple and cloth
//! cloaks, and character descriptor with LOD thresholds and layers.

use cs_formats::character::descriptor::{
    self, Character, CharacterSet, JointRange, Layers, LodThresholds, PlugEntry,
};
use cs_formats::character::part::{self, PartData, PartJoint, PartPrimitive};
use cs_formats::character::plug::{self, JointRef, Plug, Trail};
use cs_formats::character::skeleton::{
    self, IDENTITY, Joint, JointTransform, Mat4, Skeleton, local_matrix, mat4_inverse, mat4_mul,
};
use cs_formats::character::timeline::{self, Channel, ChannelKeys, Timeline};
use cs_formats::character::{Clip, ClipEvent, ClipTable, EventKind, LoopMode, clips};
use cs_formats::mesh::{Indices, Material, TextureSource};

use crate::error::Error;
use crate::textures::GeneratedFile;

/// Part slots used by the synthetic hero character (declared in `tables/slots.toml`).
pub const PART_SLOTS: &[&str] = &["lower", "upper", "head"];
/// Plug slots used by the synthetic hero character (declared in `tables/slots.toml`).
pub const PLUG_SLOTS: &[&str] = &["right_hand", "back", "mantle"];

/// Generates all synthetic character assets and cross-checks them against the skeleton and slots.
pub(crate) fn generate_all() -> Result<Vec<GeneratedFile>, Error> {
    let mut files = Vec::new();

    // 1. Skeleton (8 joints in depth-first pre-order, with CHR-002 bind scale and CHR-003
    //    scale_in_parent_space on `spine`).
    let skel_id = "characters/hero/hero.skel.glb";
    let skeleton = build_skeleton(skel_id)?;
    let skel_bytes = skeleton.to_glb().map_err(|source| Error::Skeleton {
        asset_id: skel_id.to_owned(),
        source,
    })?;
    skeleton::validate(&skel_bytes).map_err(|source| Error::Skeleton {
        asset_id: skel_id.to_owned(),
        source,
    })?;
    files.push(GeneratedFile {
        id: skel_id.to_owned(),
        bytes: skel_bytes,
    });

    // 2. Animation timeline (30 fps, frames 0..=120, evenly spaced 30 Hz and 15 Hz channels plus
    //    general key-time channels across translation, rotation, and scale).
    let timeline_id = "characters/hero/hero.timeline.glb";
    let timeline = build_timeline(timeline_id, &skeleton)?;
    let timeline_bytes = timeline.to_glb().map_err(|source| Error::Timeline {
        asset_id: timeline_id.to_owned(),
        source,
    })?;
    timeline::validate(&timeline_bytes).map_err(|source| Error::Timeline {
        asset_id: timeline_id.to_owned(),
        source,
    })?;
    files.push(GeneratedFile {
        id: timeline_id.to_owned(),
        bytes: timeline_bytes,
    });

    // 3. Clip table (idle, walk, attack with trail+hit events, upper_wave, upper_salute, pose_rest).
    let clips_id = "characters/hero/hero.csclips";
    let clip_table = build_clips(clips_id)?;
    let clips_bytes = clip_table.to_toml().into_bytes();
    clips::validate_with_timeline(&clips_bytes, &timeline).map_err(|source| Error::Clips {
        asset_id: clips_id.to_owned(),
        source,
    })?;
    files.push(GeneratedFile {
        id: clips_id.to_owned(),
        bytes: clips_bytes,
    });

    // 4. Skinned parts: upper (multi-set influences, non-unit weight sum, zero-weight vertex,
    //    missing lod3), lower (static_normals, _CS_NORMAL_SCALE, all 4 LODs), head (lod0+lod1),
    //    and collision part (lod0).
    let upper_id = "characters/hero/upper.part.glb";
    let upper_part = build_upper_part(&skeleton);
    let upper_bytes = write_part(upper_id, &upper_part)?;
    files.push(GeneratedFile {
        id: upper_id.to_owned(),
        bytes: upper_bytes,
    });

    let lower_id = "characters/hero/lower.part.glb";
    let lower_part = build_lower_part(&skeleton);
    let lower_bytes = write_part(lower_id, &lower_part)?;
    files.push(GeneratedFile {
        id: lower_id.to_owned(),
        bytes: lower_bytes,
    });

    let head_id = "characters/hero/head.part.glb";
    let head_part = build_head_part(&skeleton);
    let head_bytes = write_part(head_id, &head_part)?;
    files.push(GeneratedFile {
        id: head_id.to_owned(),
        bytes: head_bytes,
    });

    let col_id = "characters/hero/collision.part.glb";
    let col_part = build_collision_part(&skeleton);
    let col_bytes = write_part(col_id, &col_part)?;
    files.push(GeneratedFile {
        id: col_id.to_owned(),
        bytes: col_bytes,
    });

    // 5. Plugs: weapon with 8-step trail, simple cloak, and cloth cloak.
    let sword_id = "characters/hero/sword.csplug";
    let sword_plug = build_sword_plug();
    let sword_bytes = write_plug(sword_id, &sword_plug)?;
    files.push(GeneratedFile {
        id: sword_id.to_owned(),
        bytes: sword_bytes,
    });

    let simple_cloak_id = "characters/hero/cloak_simple.csplug";
    let simple_cloak = build_simple_cloak(simple_cloak_id)?;
    let simple_cloak_bytes = write_plug(simple_cloak_id, &simple_cloak)?;
    files.push(GeneratedFile {
        id: simple_cloak_id.to_owned(),
        bytes: simple_cloak_bytes,
    });

    let cloth_cloak_id = "characters/hero/cloak_cloth.csplug";
    let cloth_cloak = build_cloth_cloak(cloth_cloak_id)?;
    let cloth_cloak_bytes = write_plug(cloth_cloak_id, &cloth_cloak)?;
    files.push(GeneratedFile {
        id: cloth_cloak_id.to_owned(),
        bytes: cloth_cloak_bytes,
    });

    // 6. Character descriptor combining all parts, plugs, LOD thresholds, and layers.
    let chr_id = "characters/hero/hero.cschr";
    let mut character = Character::new(skel_id, timeline_id, clips_id);
    character.collision = Some(col_id.to_owned());
    character.scale = [1.05, 1.1, 1.05];
    character.parts.insert("upper".into(), upper_id.to_owned());
    character.parts.insert("lower".into(), lower_id.to_owned());
    character.parts.insert("head".into(), head_id.to_owned());
    character.plugs.insert(
        "right_hand".into(),
        PlugEntry {
            plug: sword_id.to_owned(),
            joint: None,
        },
    );
    character.plugs.insert(
        "back".into(),
        PlugEntry {
            plug: simple_cloak_id.to_owned(),
            joint: None,
        },
    );
    character.plugs.insert(
        "mantle".into(),
        PlugEntry {
            plug: cloth_cloak_id.to_owned(),
            joint: Some(JointRef::Name("spine".into())),
        },
    );
    character.lod = Some(
        LodThresholds::new(vec![vec![1.5, 4.0, 8.0, 16.0], vec![1.0, 3.0, 6.0]]).map_err(|source| {
            Error::Descriptor {
                asset_id: chr_id.to_owned(),
                source,
            }
        })?,
    );
    character.layers = Layers {
        lower: Some(JointRange {
            first: JointRef::Index(1),
            last: JointRef::Index(3),
        }),
        upper: Some(JointRange {
            first: JointRef::Name("spine".into()),
            last: JointRef::Name("hand_r".into()),
        }),
    };

    // Cross-validate descriptor against slots, skeleton, parts, and plugs.
    character
        .check_part_slots(PART_SLOTS)
        .map_err(|source| Error::Descriptor {
            asset_id: chr_id.to_owned(),
            source,
        })?;
    character
        .check_plug_slots(PLUG_SLOTS)
        .map_err(|source| Error::Descriptor {
            asset_id: chr_id.to_owned(),
            source,
        })?;
    let report = CharacterSet::new(&character, &skeleton)
        .with_part("upper", &upper_part)
        .with_part("lower", &lower_part)
        .with_part("head", &head_part)
        .with_part("collision", &col_part)
        .with_plug("right_hand", &sword_plug)
        .with_plug("back", &simple_cloak)
        .with_plug("mantle", &cloth_cloak)
        .check();
    if !report.is_ok() {
        return Err(Error::ProfileOrTable {
            asset_id: chr_id.to_owned(),
            message: format!("character cross-check reported {} issue(s)", report.issues.len()),
        });
    }

    let chr_bytes = character.to_toml().into_bytes();
    descriptor::validate(&chr_bytes).map_err(|source| Error::Descriptor {
        asset_id: chr_id.to_owned(),
        source,
    })?;
    files.push(GeneratedFile {
        id: chr_id.to_owned(),
        bytes: chr_bytes,
    });

    Ok(files)
}

fn build_skeleton(id: &str) -> Result<Skeleton, Error> {
    // Hierarchy (depth-first pre-order, CHR-001):
    // 0: root
    // 1: pelvis (parent 0)
    // 2: leg_l  (parent 1)
    // 3: leg_r  (parent 1)
    // 4: spine  (parent 1) -- scale_in_parent_space: true, rest scale != bind scale (CHR-002/003)
    // 5: head   (parent 4)
    // 6: arm_r  (parent 4)
    // 7: hand_r (parent 6)
    struct Spec {
        name: &'static str,
        parent: Option<usize>,
        rest: JointTransform,
        bind_scale_override: Option<[f32; 3]>,
        scale_in_parent_space: bool,
    }

    let specs = [
        Spec {
            name: "root",
            parent: None,
            rest: JointTransform::IDENTITY,
            bind_scale_override: None,
            scale_in_parent_space: false,
        },
        Spec {
            name: "pelvis",
            parent: Some(0),
            rest: JointTransform {
                translation: [0.0, 0.9, 0.0],
                ..JointTransform::IDENTITY
            },
            bind_scale_override: None,
            scale_in_parent_space: false,
        },
        Spec {
            name: "leg_l",
            parent: Some(1),
            rest: JointTransform {
                translation: [-0.15, -0.45, 0.0],
                ..JointTransform::IDENTITY
            },
            bind_scale_override: None,
            scale_in_parent_space: false,
        },
        Spec {
            name: "leg_r",
            parent: Some(1),
            rest: JointTransform {
                translation: [0.15, -0.45, 0.0],
                ..JointTransform::IDENTITY
            },
            bind_scale_override: None,
            scale_in_parent_space: false,
        },
        Spec {
            name: "spine",
            parent: Some(1),
            rest: JointTransform {
                translation: [0.0, 0.4, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.05, 1.0, 1.05],
            },
            // Authoritative inverse bind matrix carries a 1.25 horizontal bind scale the rest pose lacks.
            bind_scale_override: Some([1.25, 1.0, 1.25]),
            scale_in_parent_space: true,
        },
        Spec {
            name: "head",
            parent: Some(4),
            rest: JointTransform {
                translation: [0.0, 0.45, 0.0],
                ..JointTransform::IDENTITY
            },
            bind_scale_override: None,
            scale_in_parent_space: false,
        },
        Spec {
            name: "arm_r",
            parent: Some(4),
            rest: JointTransform {
                translation: [0.35, 0.25, 0.0],
                ..JointTransform::IDENTITY
            },
            bind_scale_override: None,
            scale_in_parent_space: false,
        },
        Spec {
            name: "hand_r",
            parent: Some(6),
            rest: JointTransform {
                translation: [0.3, -0.1, 0.1],
                ..JointTransform::IDENTITY
            },
            bind_scale_override: None,
            scale_in_parent_space: false,
        },
    ];

    let mut world_bind: Vec<Mat4> = Vec::with_capacity(specs.len());
    let mut joints = Vec::with_capacity(specs.len());
    for spec in specs {
        let bind_tf = JointTransform {
            scale: spec.bind_scale_override.unwrap_or(spec.rest.scale),
            ..spec.rest
        };
        let local = local_matrix(&bind_tf, spec.scale_in_parent_space);
        let world = match spec.parent.and_then(|p| world_bind.get(p)) {
            Some(parent_world) => mat4_mul(parent_world, &local),
            None => local,
        };
        let inverse_bind = mat4_inverse(&world).unwrap_or(IDENTITY);
        world_bind.push(world);
        joints.push(Joint {
            name: Some(spec.name.to_owned()),
            parent: spec.parent,
            rest: spec.rest,
            scale_in_parent_space: spec.scale_in_parent_space,
            inverse_bind,
        });
    }

    Skeleton::new(joints).map_err(|source| Error::Skeleton {
        asset_id: id.to_owned(),
        source,
    })
}

fn quat_axis_y(radians: f32) -> [f32; 4] {
    let half = radians * 0.5;
    [0.0, half.sin(), 0.0, half.cos()]
}

fn quat_axis_x(radians: f32) -> [f32; 4] {
    let half = radians * 0.5;
    [half.sin(), 0.0, 0.0, half.cos()]
}

fn quat_axis_z(radians: f32) -> [f32; 4] {
    let half = radians * 0.5;
    [0.0, 0.0, half.sin(), half.cos()]
}

fn build_timeline(id: &str, skeleton: &Skeleton) -> Result<Timeline, Error> {
    let frame_rate = 30.0f32;
    let total_frames = 120usize;

    // 30 keys/s (121 keys: 0.0 ..= 4.0 s) for pelvis translation and hand_r rotation.
    let times_30: Vec<f32> = (0..=total_frames).map(|i| i as f32 / 30.0).collect();
    // 15 keys/s (61 keys: 0.0 ..= 4.0 s) for legs and arm_r rotation.
    let times_15: Vec<f32> = (0..=(total_frames / 2)).map(|i| i as f32 / 15.0).collect();
    // Non-uniform key times for spine scale and head rotation (keys_per_second = None).
    let times_sparse = vec![0.0, 0.5, 1.5, 2.5, 3.5, 4.0];

    let pelvis_trans: Vec<[f32; 3]> = (0..=total_frames)
        .map(|f| {
            let phase = (f as f32 / 15.0) * std::f32::consts::TAU;
            let bob = if (30..=60).contains(&f) {
                0.04 * phase.sin()
            } else {
                0.01 * phase.sin()
            };
            [0.0, 0.9 + bob, 0.0]
        })
        .collect();

    let leg_l_rot: Vec<[f32; 4]> = (0..=(total_frames / 2))
        .map(|k| {
            let f = k * 2;
            let angle = if (30..=60).contains(&f) {
                let t = (f - 30) as f32 / 30.0 * std::f32::consts::TAU;
                0.45 * t.sin()
            } else {
                0.0
            };
            quat_axis_x(angle)
        })
        .collect();

    let leg_r_rot: Vec<[f32; 4]> = (0..=(total_frames / 2))
        .map(|k| {
            let f = k * 2;
            let angle = if (30..=60).contains(&f) {
                let t = (f - 30) as f32 / 30.0 * std::f32::consts::TAU;
                -0.45 * t.sin()
            } else {
                0.0
            };
            quat_axis_x(angle)
        })
        .collect();

    let arm_r_rot: Vec<[f32; 4]> = (0..=(total_frames / 2))
        .map(|k| {
            let f = k * 2;
            if (60..=90).contains(&f) {
                // Attack swing arc for weapon trail (T-CHR-04).
                let t = (f - 60) as f32 / 30.0;
                quat_axis_y(-0.9 + 1.8 * t)
            } else if (90..=115).contains(&f) {
                // Upper-body wave clip.
                let t = (f - 90) as f32 / 25.0 * std::f32::consts::TAU;
                quat_axis_z(0.6 + 0.35 * t.sin())
            } else if f >= 115 {
                // Upper-body salute clip.
                quat_axis_z(0.85)
            } else {
                quat_axis_x(0.05 * ((f as f32 / 30.0) * std::f32::consts::TAU).sin())
            }
        })
        .collect();

    let hand_r_rot: Vec<[f32; 4]> = (0..=total_frames)
        .map(|f| {
            if (60..=90).contains(&f) {
                let t = (f - 60) as f32 / 30.0;
                quat_axis_x(-0.4 + 0.8 * t)
            } else {
                [0.0, 0.0, 0.0, 1.0]
            }
        })
        .collect();

    let spine_scale = vec![
        [1.05, 1.0, 1.05],
        [1.08, 1.02, 1.08],
        [1.05, 1.0, 1.05],
        [1.12, 0.98, 1.12],
        [1.06, 1.01, 1.06],
        [1.05, 1.0, 1.05],
    ];

    let head_rot = vec![
        quat_axis_y(0.0),
        quat_axis_y(0.15),
        quat_axis_y(-0.15),
        quat_axis_y(0.25),
        quat_axis_y(-0.1),
        quat_axis_y(0.0),
    ];

    let channels = vec![
        Channel {
            node: 1, // pelvis
            times: times_30.clone(),
            keys: ChannelKeys::Translation(pelvis_trans),
            keys_per_second: Some(30.0),
        },
        Channel {
            node: 2, // leg_l
            times: times_15.clone(),
            keys: ChannelKeys::Rotation(leg_l_rot),
            keys_per_second: Some(15.0),
        },
        Channel {
            node: 3, // leg_r
            times: times_15.clone(),
            keys: ChannelKeys::Rotation(leg_r_rot),
            keys_per_second: Some(15.0),
        },
        Channel {
            node: 4, // spine
            times: times_sparse.clone(),
            keys: ChannelKeys::Scale(spine_scale),
            keys_per_second: None,
        },
        Channel {
            node: 5, // head
            times: times_sparse,
            keys: ChannelKeys::Rotation(head_rot),
            keys_per_second: None,
        },
        Channel {
            node: 6, // arm_r
            times: times_15,
            keys: ChannelKeys::Rotation(arm_r_rot),
            keys_per_second: Some(15.0),
        },
        Channel {
            node: 7, // hand_r
            times: times_30,
            keys: ChannelKeys::Rotation(hand_r_rot),
            keys_per_second: Some(30.0),
        },
    ];

    Timeline::for_skeleton(skeleton, frame_rate, channels).map_err(|source| Error::Timeline {
        asset_id: id.to_owned(),
        source,
    })
}

fn build_clips(id: &str) -> Result<ClipTable, Error> {
    let mut idle = Clip::new("idle", 0.0, 30.0);
    idle.blend_time = 0.15;

    let mut walk = Clip::new("walk", 30.0, 60.0);
    walk.blend_time = 0.2;
    walk.events = vec![
        ClipEvent {
            kind: EventKind::Sound0,
            frame: 38.0,
        },
        ClipEvent {
            kind: EventKind::Sound1,
            frame: 53.0,
        },
    ];

    let mut attack = Clip::new("attack", 60.0, 90.0);
    attack.blend_time = 0.1;
    attack.loop_mode = LoopMode::PauseBlend;
    attack.events = vec![
        ClipEvent {
            kind: EventKind::TrailStart,
            frame: 66.0,
        },
        ClipEvent {
            kind: EventKind::Hit0,
            frame: 74.0,
        },
        ClipEvent {
            kind: EventKind::Hit1,
            frame: 80.0,
        },
        ClipEvent {
            kind: EventKind::TrailEnd,
            frame: 84.0,
        },
    ];

    let mut upper_wave = Clip::new("upper_wave", 90.0, 115.0);
    upper_wave.blend_time = 0.15;
    upper_wave.events = vec![ClipEvent {
        kind: EventKind::Sound0,
        frame: 100.0,
    }];

    let mut upper_salute = Clip::new("upper_salute", 115.0, 120.0);
    upper_salute.rate = 15.0;
    upper_salute.blend_time = 0.1;
    upper_salute.loop_mode = LoopMode::PauseBlend;

    let mut pose_rest = Clip::new("pose_rest", 0.0, 0.0);
    pose_rest.rate = 0.0;

    ClipTable::new(vec![idle, walk, attack, upper_wave, upper_salute, pose_rest]).map_err(|source| {
        Error::Clips {
            asset_id: id.to_owned(),
            source,
        }
    })
}

fn skeleton_part_joints(skeleton: &Skeleton) -> Vec<PartJoint> {
    skeleton
        .joints()
        .iter()
        .map(|j| PartJoint {
            name: j.name.clone(),
            parent: j.parent,
            inverse_bind_matrix: j.inverse_bind,
        })
        .collect()
}

fn write_part(id: &str, part: &PartData) -> Result<Vec<u8>, Error> {
    let bytes = part.to_glb().map_err(|source| Error::Part {
        asset_id: id.to_owned(),
        source,
    })?;
    part::validate(&bytes).map_err(|source| Error::Part {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(bytes)
}

/// Upper body part: `lod0..=lod2` (missing `lod3`), 2 influence sets on `lod0`, non-unit weight
/// sum (0.9) and a zero-weight vertex (CHR-020, CHR-021).
fn build_upper_part(skeleton: &Skeleton) -> PartData {
    let mut part = PartData::new(skeleton_part_joints(skeleton));
    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/rgba8_mips.ktx2".into());
    part.materials.push(mat);

    // lod0: 4-vertex torso quad with 2 influence sets (JOINTS_0/WEIGHTS_0 + JOINTS_1/WEIGHTS_1),
    // including a vertex with weights summing to 0.9 and a vertex with all-zero weights.
    let mut lod0 = PartPrimitive::new(
        vec![
            [-0.25, 1.0, 0.12],
            [0.25, 1.0, 0.12],
            [0.28, 1.55, 0.12],
            [-0.28, 1.55, 0.12],
        ],
        vec![
            [1, 4, 0, 0], // pelvis + spine
            [1, 4, 6, 0], // pelvis + spine + arm_r
            [4, 6, 5, 0], // spine + arm_r + head (weights sum 0.9 across sets)
            [0, 0, 0, 0], // zero-weight vertex (CHR-021)
        ],
        vec![
            [0.4, 0.5, 0.0, 0.0],
            [0.3, 0.5, 0.1, 0.0],
            [0.5, 0.2, 0.1, 0.0],
            [0.0, 0.0, 0.0, 0.0],
        ],
        0,
    );
    // Second influence set (JOINTS_1 / WEIGHTS_1).
    lod0.joints
        .push(vec![[6, 0, 0, 0], [7, 0, 0, 0], [7, 0, 0, 0], [0, 0, 0, 0]]);
    lod0.weights.push(vec![
        [0.1, 0.0, 0.0, 0.0],
        [0.1, 0.0, 0.0, 0.0],
        [0.1, 0.0, 0.0, 0.0], // total for v2 = 0.5 + 0.2 + 0.1 + 0.1 = 0.9
        [0.0, 0.0, 0.0, 0.0], // total for v3 = 0.0
    ]);
    lod0.normals = Some(vec![[0.0, 0.0, 1.0]; 4]);
    lod0.uv0 = Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    lod0.indices = Indices::U16(vec![0, 1, 2, 0, 2, 3]);

    // lod1 and lod2: simpler single-triangle torso proxies.
    let mut lod1 = PartPrimitive::new(
        vec![[-0.25, 1.0, 0.12], [0.25, 1.0, 0.12], [0.0, 1.55, 0.12]],
        vec![[4, 0, 0, 0]; 3],
        vec![[1.0, 0.0, 0.0, 0.0]; 3],
        0,
    );
    lod1.normals = Some(vec![[0.0, 0.0, 1.0]; 3]);
    lod1.uv0 = Some(vec![[0.0, 1.0], [1.0, 1.0], [0.5, 0.0]]);
    lod1.indices = Indices::U16(vec![0, 1, 2]);

    let lod2 = lod1.clone();

    part.lods = [Some(vec![lod0]), Some(vec![lod1]), Some(vec![lod2]), None];
    part
}

/// Lower body part: all 4 LODs (`lod0..=lod3`), `CS_part_skin.static_normals = true`, and
/// `_CS_NORMAL_SCALE` (CHR-020, CHR-021, MESH-006).
fn build_lower_part(skeleton: &Skeleton) -> PartData {
    let mut part = PartData::new(skeleton_part_joints(skeleton));
    part.static_normals = true;
    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/bc3_mips.ktx2".into());
    part.materials.push(mat);

    let mut lod0 = PartPrimitive::new(
        vec![
            [-0.22, 0.05, 0.1],
            [0.22, 0.05, 0.1],
            [0.22, 0.95, 0.1],
            [-0.22, 0.95, 0.1],
        ],
        vec![
            [2, 1, 0, 0], // leg_l + pelvis
            [3, 1, 0, 0], // leg_r + pelvis
            [1, 3, 0, 0],
            [1, 2, 0, 0],
        ],
        vec![
            [0.8, 0.2, 0.0, 0.0],
            [0.8, 0.2, 0.0, 0.0],
            [0.7, 0.3, 0.0, 0.0],
            [0.7, 0.3, 0.0, 0.0],
        ],
        0,
    );
    lod0.normals = Some(vec![[0.0, 0.0, 1.0]; 4]);
    lod0.normal_scales = Some(vec![0.8, 0.8, 1.0, 1.0]);
    lod0.uv0 = Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    lod0.indices = Indices::U16(vec![0, 1, 2, 0, 2, 3]);

    let mut simple = PartPrimitive::new(
        vec![[-0.22, 0.05, 0.1], [0.22, 0.05, 0.1], [0.0, 0.95, 0.1]],
        vec![[2, 0, 0, 0], [3, 0, 0, 0], [1, 0, 0, 0]],
        vec![[1.0, 0.0, 0.0, 0.0]; 3],
        0,
    );
    simple.normals = Some(vec![[0.0, 0.0, 1.0]; 3]);
    simple.uv0 = Some(vec![[0.0, 1.0], [1.0, 1.0], [0.5, 0.0]]);
    simple.indices = Indices::U16(vec![0, 1, 2]);

    part.lods = [
        Some(vec![lod0]),
        Some(vec![simple.clone()]),
        Some(vec![simple.clone()]),
        Some(vec![simple]),
    ];
    part
}

/// Head part: `lod0` and `lod1` skinned to `head` (joint 5).
fn build_head_part(skeleton: &Skeleton) -> PartData {
    let mut part = PartData::new(skeleton_part_joints(skeleton));
    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/bc7_mips.ktx2".into());
    part.materials.push(mat);

    let mut lod0 = PartPrimitive::new(
        vec![
            [-0.14, 1.6, 0.14],
            [0.14, 1.6, 0.14],
            [0.14, 1.9, 0.14],
            [-0.14, 1.9, 0.14],
        ],
        vec![[5, 0, 0, 0]; 4],
        vec![[1.0, 0.0, 0.0, 0.0]; 4],
        0,
    );
    lod0.normals = Some(vec![[0.0, 0.0, 1.0]; 4]);
    lod0.uv0 = Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    lod0.indices = Indices::U16(vec![0, 1, 2, 0, 2, 3]);

    let mut lod1 = PartPrimitive::new(
        vec![[-0.14, 1.6, 0.14], [0.14, 1.6, 0.14], [0.0, 1.9, 0.14]],
        vec![[5, 0, 0, 0]; 3],
        vec![[1.0, 0.0, 0.0, 0.0]; 3],
        0,
    );
    lod1.normals = Some(vec![[0.0, 0.0, 1.0]; 3]);
    lod1.uv0 = Some(vec![[0.0, 1.0], [1.0, 1.0], [0.5, 0.0]]);
    lod1.indices = Indices::U16(vec![0, 1, 2]);

    part.lods = [Some(vec![lod0]), Some(vec![lod1]), None, None];
    part
}

/// Optional skinned collision part referenced by `character.collision` (CHR-050).
fn build_collision_part(skeleton: &Skeleton) -> PartData {
    let mut part = PartData::new(skeleton_part_joints(skeleton));
    part.materials.push(Material::default());

    let mut lod0 = PartPrimitive::new(
        vec![
            [-0.35, 0.0, 0.0],
            [0.35, 0.0, 0.0],
            [0.35, 1.9, 0.0],
            [-0.35, 1.9, 0.0],
        ],
        vec![[1, 0, 0, 0]; 4],
        vec![[1.0, 0.0, 0.0, 0.0]; 4],
        0,
    );
    lod0.indices = Indices::U16(vec![0, 1, 2, 0, 2, 3]);
    part.lods = [Some(vec![lod0]), None, None, None];
    part
}

/// Weapon plug attached to `hand_r` with an 8-step weapon trail (CHR-030..032).
fn build_sword_plug() -> Plug {
    let mut plug = Plug::new("meshes/plug_blade.glb", JointRef::Name("hand_r".into()));
    plug.offset = [0.0, 0.05, 0.02];
    plug.rotation = [0.0, 0.0, 0.0, 1.0];
    plug.scale = [1.0, 1.15, 1.0];
    plug.effect_mesh = Some("meshes/plug_blade_glow.glb".into());
    plug.material.texture = TextureSource::Single("textures/bc1_rgb_mips.ktx2".into());
    plug.material.two_sided = true;
    plug.trail = Some(Trail {
        steps: 8,
        point_a: 0.15,
        point_b: 1.05,
        colour: [255, 160, 64, 220],
    });
    plug
}

/// Simple-model cloak plug (CHR-040, CHR-041).
/// `Cloak` is `#[non_exhaustive]` with no public constructor, so we construct it through
/// `plug::parse` and emit canonical output with `Plug::to_toml`.
fn build_simple_cloak(id: &str) -> Result<Plug, Error> {
    const TOML: &str = r#"
joint = "spine"
offset = [0.0, 0.35, -0.15]

[material]
texture = "textures/rgba8_mips.ktx2"

[cloak]
grid = "meshes/cloak_grid.glb"
columns = 5
rows = 4
lod_grids = [{ columns = [0, 1, 2, 3, 4], rows = [0, 1, 2, 3] }, { columns = [0, 2, 4], rows = [0, 3] }, "none"]
fixed_rows = 1
anchor_row = 1
model = "simple"
emblem_cells = [[1, 1], [2, 1]]

[cloak.simple]
mass = 1.0
damping = 0.9
spring_k = 0.05
angle_base = 0.5
angle_step = 0.1

[cloak.simple.stand]
gravity = [0.0, -0.002, 0.0]
force = 0.0
angle_scale = 1.0

[cloak.simple.walk]
gravity = [0.0, -0.002, 0.0]
force = 0.001
angle_scale = 1.0

[cloak.simple.run]
gravity = [0.0, -0.001, 0.002]
force = 0.003
angle_scale = 1.0

[cloak.simple.back]
gravity = [0.0, -0.002, 0.0]
force = 0.001
angle_scale = 1.0
"#;
    plug::parse(TOML.as_bytes()).map_err(|source| Error::Descriptor {
        asset_id: id.to_owned(),
        source,
    })
}

/// Cloth-model cloak plug with custom `[cloak.render]` lights (CHR-040, CHR-042, CHR-043).
fn build_cloth_cloak(id: &str) -> Result<Plug, Error> {
    const TOML: &str = r#"
joint = 4
offset = [0.0, 0.32, -0.18]

[material]
texture = "textures/bc7_mips.ktx2"

[cloak]
grid = "meshes/cloak_grid.glb"
columns = 5
rows = 4
lod_grids = [{ columns = [0, 1, 2, 3, 4], rows = [0, 1, 2, 3] }, { columns = [0, 2, 4], rows = [0, 2, 3] }]
fixed_rows = 1
anchor_row = 0
model = "cloth"
emblem_cells = [[2, 1]]

[cloak.simple]
mass = 1.0
damping = 0.9
spring_k = 0.05
angle_base = 0.5
angle_step = 0.1

[cloak.simple.stand]
gravity = [0.0, -0.002, 0.0]
force = 0.0
angle_scale = 1.0

[cloak.simple.walk]
gravity = [0.0, -0.002, 0.0]
force = 0.001
angle_scale = 1.0

[cloak.simple.run]
gravity = [0.0, -0.001, 0.002]
force = 0.003
angle_scale = 1.0

[cloak.simple.back]
gravity = [0.0, -0.002, 0.0]
force = 0.001
angle_scale = 1.0

[cloak.cloth]
cloth_lods = [0]
max_dt = 0.05
damping_base = 0.25
link_k = 280.0
gravity = [0.0, -9.8, 0.0]
locked_x = [15, 19]

[cloak.cloth.stand]
interval = 2.0
angle = [-0.5, 0.5]
speed = [0.0, 0.0]
z_offset = 0.1
z_clamp = [-1.0, 1.0]
move_rate = 0.5

[cloak.cloth.walk]
interval = 2.0
angle = [-0.5, 0.5]
speed = [0.0, 1.5]
z_offset = 0.1
z_clamp = [-1.0, 1.0]
move_rate = 1.0

[cloak.cloth.run]
interval = 1.0
angle = [-0.25, 0.25]
speed = [1.0, 3.0]
z_offset = 0.5
z_clamp = [0.0, 2.0]
move_rate = 1.0

[cloak.cloth.back]
interval = 2.0
angle = [-0.5, 0.5]
speed = [0.0, 1.5]
z_offset = 0.1
z_clamp = [-1.0, 1.0]
move_rate = 0.8

[cloak.render]
two_sided = true
address = "clamp"
lights = [
  { direction = [0.0, -0.8, 0.6], colour = [1.0, 0.95, 0.9, 1.0] },
  { direction = [0.6, -0.5, -0.6], colour = [0.35, 0.4, 0.5, 1.0] },
]
"#;
    plug::parse(TOML.as_bytes()).map_err(|source| Error::Descriptor {
        asset_id: id.to_owned(),
        source,
    })
}

fn write_plug(id: &str, plug: &Plug) -> Result<Vec<u8>, Error> {
    let bytes = plug.to_toml().into_bytes();
    plug::validate(&bytes).map_err(|source| Error::Descriptor {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(bytes)
}
