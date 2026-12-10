//! T-CHR-01 (CHR-001 to CHR-004): a synthetic skeleton whose inverse bind matrices include a joint scale
//! its rest pose lacks skins exactly as specified (the stored matrices are used, never recomputed); an
//! all-zero rotation acts as none; bounds and height match. Also the `CS_joint` scale rule, the writer's
//! determinism and round trip, and the refusals of the skeleton reader.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::character::skeleton::{
    self, IDENTITY, Joint, JointTransform, Mat4, Skeleton, SkeletonError, local_matrix, mat4_inverse,
    mat4_mul, transform_point,
};
use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::{CS_JOINT, Gltf, Node, write_glb};

fn translation(t: [f32; 3]) -> Mat4 {
    let mut m = IDENTITY;
    m[12] = t[0];
    m[13] = t[1];
    m[14] = t[2];
    m
}

fn scaling(s: f32) -> Mat4 {
    let mut m = IDENTITY;
    m[0] = s;
    m[5] = s;
    m[10] = s;
    m
}

fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
}

fn close16(a: &Mat4, b: &Mat4) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
}

fn joint(name: &str, parent: Option<usize>, rest: JointTransform, inverse_bind: Mat4) -> Joint {
    Joint {
        name: Some(name.into()),
        parent,
        rest,
        scale_in_parent_space: false,
        inverse_bind,
    }
}

/// Root at the origin; a child 1 m up whose bind pose was scaled by 2 (its inverse bind matrix is the
/// inverse of T(0, 1, 0) × S(2)) while its rest pose has unit scale and an all-zero rotation.
fn scaled_bind_skeleton() -> Skeleton {
    let bind1 = mat4_mul(&translation([0.0, 1.0, 0.0]), &scaling(2.0));
    let child_rest = JointTransform {
        translation: [0.0, 1.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 0.0],
        scale: [1.0; 3],
    };
    Skeleton::new(vec![
        joint("root", None, JointTransform::IDENTITY, IDENTITY),
        joint("child", Some(0), child_rest, mat4_inverse(&bind1).unwrap()),
    ])
    .unwrap()
}

#[test]
fn t_chr_01_inverse_bind_scale_skins_as_stored() {
    let bytes = scaled_bind_skeleton().to_glb().unwrap();
    let skel = Skeleton::from_slice(&bytes).unwrap();
    assert_eq!(skel.len(), 2);
    let pose = skel.pose_matrices(&skel.rest_pose());
    // The child's joint matrix is a plain translation: the all-zero rotation is no rotation.
    assert!(close16(&pose[1], &translation([0.0, 1.0, 0.0])));
    let skin = skel.skin_matrices(&pose);
    assert!(close16(&skin[0], &IDENTITY));
    // Skinning with the stored inverse bind matrix undoes the bind scale: a vertex 3 m up in bind space
    // (2 m above the child's bind position) lands 1 + 2 / 2 = 2 m up.
    assert!(close3(
        transform_point(&skin[1], [0.0, 3.0, 0.0]),
        [0.0, 2.0, 0.0]
    ));
    assert!(close3(
        transform_point(&skin[1], [1.0, 1.0, 0.0]),
        [0.5, 1.0, 0.0]
    ));
    // A matrix recomputed from the rest pose would leave the vertex where it is; the stored one does not.
    let recomputed = mat4_mul(&pose[1], &mat4_inverse(&pose[1]).unwrap());
    assert!(close3(
        transform_point(&recomputed, [0.0, 3.0, 0.0]),
        [0.0, 3.0, 0.0]
    ));
}

#[test] // CHR-004: bind-pose positions invert the inverse bind matrices, so the inverse must be exact.
fn t_chr_01_inverse_undoes_general_matrices() {
    let (s, c) = 0.6f32.sin_cos();
    let axis = [1.0f32, 2.0, 3.0].map(|v| v / 14.0f32.sqrt());
    let m = local_matrix(
        &JointTransform {
            translation: [1.0, -2.0, 3.0],
            rotation: [axis[0] * s, axis[1] * s, axis[2] * s, c],
            scale: [2.0, 0.5, 1.5],
        },
        false,
    );
    let inverse = mat4_inverse(&m).unwrap();
    assert!(close16(&mat4_mul(&m, &inverse), &IDENTITY));
    assert!(close16(&mat4_mul(&inverse, &m), &IDENTITY));
    // A stored matrix need not be affine: the inverse is general.
    let mut projective = m;
    projective[3] = 0.1;
    projective[7] = 0.2;
    projective[11] = -0.1;
    let inverse = mat4_inverse(&projective).unwrap();
    assert!(close16(&mat4_mul(&projective, &inverse), &IDENTITY));
    assert_eq!(mat4_inverse(&scaling(0.0)), None, "singular");
    assert_eq!(mat4_inverse(&scaling(f32::NAN)), None, "not finite");
}

#[test]
fn t_chr_01_all_zero_rotation_acts_as_none() {
    let t = |rotation| JointTransform {
        translation: [1.0, 2.0, 3.0],
        rotation,
        scale: [2.0, 3.0, 4.0],
    };
    let none = local_matrix(&t([0.0, 0.0, 0.0, 1.0]), false);
    assert_eq!(local_matrix(&t([0.0, 0.0, 0.0, 0.0]), false), none);
    assert_eq!(
        local_matrix(&t([0.0, 0.0, 0.0, 0.0]), true),
        local_matrix(&t([0.0, 0.0, 0.0, 1.0]), true)
    );
    // Not unit length: normalised before use (CHR-003).
    assert!(close16(&local_matrix(&t([0.0, 0.0, 0.0, 5.0]), false), &none));
    let h = std::f32::consts::FRAC_1_SQRT_2;
    assert!(close16(
        &local_matrix(&t([0.0, 0.0, 3.0, 3.0]), false),
        &local_matrix(&t([0.0, 0.0, h, h]), false)
    ));
    assert_eq!(skeleton::normalize_rotation([0.0; 4]), [0.0, 0.0, 0.0, 1.0]);
}

#[test]
fn t_chr_01_bounds_and_height() {
    let skel = scaled_bind_skeleton();
    // Bind positions (0, 0, 0) and (0, 1, 0); x and z are thinner than 0.5 m and widen by 0.25 m.
    let b = skel.bounds();
    assert!(close3(b.min, [-0.25, 0.0, -0.25]));
    assert!(close3(b.max, [0.25, 1.0, 0.25]));
    let radius = 0.5 * (0.5f32 * 0.5 + 1.0 + 0.5 * 0.5).sqrt();
    assert!((skel.radius() - radius).abs() < 1e-6);
    assert!((skel.height(1.0) - 1.0).abs() < 1e-6);
    assert!((skel.height(1.5) - 1.5).abs() < 1e-6);
    let info = skeleton::validate(&skel.to_glb().unwrap()).unwrap();
    assert_eq!((info.format_version, info.joints, info.roots), (1, 2, 1));
    assert_eq!(info.bounds, b);

    // An axis exactly 0.5 m thick is not widened; the bind positions come from the inverse bind
    // matrices, not the rest pose.
    let wide = Skeleton::new(vec![
        joint("a", None, JointTransform::IDENTITY, translation([0.0, -2.0, 0.0])),
        joint(
            "b",
            Some(0),
            JointTransform::IDENTITY,
            translation([-0.5, -2.5, -0.1]),
        ),
    ])
    .unwrap();
    let b = wide.bounds();
    assert!(close3(b.min, [0.0, 2.0, -0.25]));
    assert!(close3(b.max, [0.5, 2.5, 0.35]));
    assert!((wide.height(2.0) - 5.0).abs() < 1e-6);
}

#[test]
fn t_chr_01_scale_in_parent_space() {
    // 90° about z, scale (2, 1, 1).
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let t = JointTransform {
        translation: [0.0; 3],
        rotation: [0.0, 0.0, h, h],
        scale: [2.0, 1.0, 1.0],
    };
    // T × R × S: scale along local x first, then rotate: (1, 0, 0) → (2, 0, 0) → (0, 2, 0).
    assert!(close3(
        transform_point(&local_matrix(&t, false), [1.0, 0.0, 0.0]),
        [0.0, 2.0, 0.0]
    ));
    // T × S × R: rotate first, then scale along the parent's x: (1, 0, 0) → (0, 1, 0) → (0, 1, 0).
    assert!(close3(
        transform_point(&local_matrix(&t, true), [1.0, 0.0, 0.0]),
        [0.0, 1.0, 0.0]
    ));
    assert!(close3(
        transform_point(&local_matrix(&t, true), [0.0, -1.0, 0.0]),
        [2.0, 0.0, 0.0]
    ));

    let mut j = joint("s", None, t, IDENTITY);
    j.scale_in_parent_space = true;
    let skel = Skeleton::new(vec![j, joint("c", Some(0), JointTransform::IDENTITY, IDENTITY)]).unwrap();
    let bytes = skel.to_glb().unwrap();
    let doc = Gltf::from_slice(&bytes).unwrap();
    assert!(doc.document().extensions_required.iter().any(|e| e == CS_JOINT));
    let back = Skeleton::from_slice(&bytes).unwrap();
    assert_eq!(back, skel);
    assert!(close16(
        &back.pose_matrices(&back.rest_pose())[0],
        &local_matrix(&t, true)
    ));
    // Without the flag nothing requires CS_joint.
    let plain = scaled_bind_skeleton().to_glb().unwrap();
    assert!(
        Gltf::from_slice(&plain)
            .unwrap()
            .document()
            .extensions_required
            .is_empty()
    );
}

fn branching() -> Skeleton {
    // 0 ─ 1 ─ 2
    //   └ 3 ─ 4
    // 5 (a second root)
    let rest = |y: f32| JointTransform {
        translation: [0.0, y, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
    };
    let parents = [None, Some(0), Some(1), Some(0), Some(3), None];
    Skeleton::new(
        parents
            .iter()
            .enumerate()
            .map(|(i, p)| {
                joint(
                    &format!("j{i}"),
                    *p,
                    rest(i as f32 * 0.1),
                    translation([0.0, -(i as f32), 0.0]),
                )
            })
            .collect(),
    )
    .unwrap()
}

#[test]
fn writer_is_deterministic_and_round_trips() {
    for skel in [scaled_bind_skeleton(), branching()] {
        let a = skel.to_glb().unwrap();
        let b = skel.to_glb().unwrap();
        assert_eq!(a, b);
        let back = Skeleton::from_slice(&a).unwrap();
        assert_eq!(back, skel);
        assert_eq!(back.to_glb().unwrap(), a);
    }
    let skel = branching();
    assert_eq!(
        skel.node_children(),
        vec![vec![1, 3], vec![2], vec![], vec![4], vec![], vec![]]
    );
    assert_eq!(skel.info().roots, 2);
    // Parents before children: the pose of joint 4 adds the translations of 0, 3 and 4.
    let m = skel.pose_matrices(&skel.rest_pose());
    assert!(close3(transform_point(&m[4], [0.0; 3]), [0.0, 0.7, 0.0]));
}

fn expect_invalid(r: Result<Skeleton, SkeletonError>, needle: &str) {
    match r {
        Err(e @ SkeletonError::Invalid { .. }) => {
            let msg = e.to_string();
            assert!(msg.contains(needle), "`{msg}` does not mention `{needle}`");
        }
        other => panic!("expected a skeleton rule error mentioning `{needle}`, got {other:?}"),
    }
}

#[test]
fn new_refuses_broken_skeletons() {
    let j = |p| joint("x", p, JointTransform::IDENTITY, IDENTITY);
    expect_invalid(Skeleton::new(vec![]), "at least one joint");
    expect_invalid(Skeleton::new(vec![j(Some(0))]), "pre-order");
    // 0, 1 (child of 0), 2 (child of 0), 3 (child of 1): 1's subtree was already closed.
    expect_invalid(
        Skeleton::new(vec![j(None), j(Some(0)), j(Some(0)), j(Some(1))]),
        "pre-order",
    );
    expect_invalid(Skeleton::new(vec![j(None), j(Some(1))]), "pre-order");
    expect_invalid(Skeleton::new(vec![j(None); skeleton::MAX_JOINTS + 1]), "at most");
    let mut bad = j(None);
    bad.inverse_bind = [0.0; 16];
    expect_invalid(Skeleton::new(vec![bad]), "not invertible");
    let mut bad = j(None);
    bad.rest.translation[1] = f32::NAN;
    expect_invalid(Skeleton::new(vec![bad]), "finite");
    let mut bad = j(None);
    bad.inverse_bind[3] = f32::INFINITY;
    expect_invalid(Skeleton::new(vec![bad]), "finite");
}

/// Reads a valid skeleton file, lets `edit` change its document, and writes it again.
fn edited(edit: impl FnOnce(&mut cs_formats::gltf::Document)) -> Vec<u8> {
    let g = Gltf::from_slice(&branching().to_glb().unwrap()).unwrap();
    let mut doc = g.document().clone();
    edit(&mut doc);
    let bin = g.bin()[..doc.buffers[0].byte_length as usize].to_vec();
    write_glb(&doc, &bin).unwrap()
}

#[test]
fn reader_refuses_files_that_break_the_rules() {
    // Baseline: an unedited file reads.
    Skeleton::from_slice(&edited(|_| {})).unwrap();
    expect_invalid(
        Skeleton::from_slice(&edited(|d| d.skins.clear())),
        "exactly one skin",
    );
    expect_invalid(
        Skeleton::from_slice(&edited(|d| {
            let s = d.skins[0].clone();
            d.skins.push(s);
        })),
        "exactly one skin",
    );
    expect_invalid(
        Skeleton::from_slice(&edited(|d| d.skins[0].inverse_bind_matrices = None)),
        "inverseBindMatrices is required",
    );
    // Joints listed out of pre-order (swap two siblings' subtrees in the skin only).
    expect_invalid(
        Skeleton::from_slice(&edited(|d| d.skins[0].joints.swap(1, 3))),
        "pre-order",
    );
    // A node that is not a joint.
    expect_invalid(
        Skeleton::from_slice(&edited(|d| {
            d.nodes.push(Node::default());
            d.scenes[0].nodes.push(6);
        })),
        "every node",
    );
    expect_invalid(
        Skeleton::from_slice(&edited(|d| {
            d.nodes[2].translation = None;
            d.nodes[2].matrix = Some(IDENTITY);
        })),
        "not a matrix",
    );
    expect_invalid(
        Skeleton::from_slice(&edited(|d| {
            let mut ext = Object::new();
            ext.insert("scale_in_parent_space".into(), Value::Bool(true));
            ext.insert("bogus".into(), Value::Bool(true));
            d.nodes[1].extensions.insert(CS_JOINT.into(), Value::Object(ext));
            d.extensions_used.push(CS_JOINT.into());
        })),
        "unknown field `bogus`",
    );
    expect_invalid(
        Skeleton::from_slice(&edited(|d| {
            let mut ext = Object::new();
            ext.insert("scale_in_parent_space".into(), Value::uint(1));
            d.nodes[1].extensions.insert(CS_JOINT.into(), Value::Object(ext));
            d.extensions_used.push(CS_JOINT.into());
        })),
        "true or false",
    );
    expect_invalid(
        Skeleton::from_slice(&edited(|d| {
            d.scene = None;
            let s = d.scenes[0].clone();
            d.scenes.push(s);
        })),
        "one scene",
    );
    // A skin with an extra (unused) joint-less layout still has to cover every node.
    expect_invalid(
        Skeleton::from_slice(&edited(|d| {
            d.skins[0].joints = vec![0, 1, 2];
        })),
        "every node",
    );
    // The shared layer's own refusals come through as glTF errors.
    assert!(matches!(
        Skeleton::from_slice(b"glTF"),
        Err(SkeletonError::Gltf(_))
    ));
    assert!(matches!(skeleton::validate(&[]), Err(SkeletonError::Gltf(_))));
}
