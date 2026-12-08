//! T-ARCH-09 / TST-003: the `skeleton` reader must never panic (ARCH-121). Accepted skeletons are posed
//! (rest pose and a pose derived from the input), skinned and written back; the written file must read
//! back as the same joints.
#![no_main]

use std::sync::OnceLock;

use cs_formats::character::skeleton::{IDENTITY, Joint, JointTransform, Skeleton, transform_point};
use cs_formats::gltf::Limits;
use libfuzzer_sys::fuzz_target;

fn seed() -> &'static [u8] {
    static SEED: OnceLock<Vec<u8>> = OnceLock::new();
    SEED.get_or_init(|| {
        let j = |parent, y: f32, flag| Joint {
            name: Some("j".into()),
            parent,
            rest: JointTransform {
                translation: [0.0, y, 0.0],
                rotation: [0.0, 0.0, 0.0, 0.0],
                scale: [1.0, 2.0, 1.0],
            },
            scale_in_parent_space: flag,
            inverse_bind: {
                let mut m = IDENTITY;
                m[13] = -y;
                m[0] = 0.5;
                m
            },
        };
        Skeleton::new(vec![
            j(None, 0.0, false),
            j(Some(0), 1.0, true),
            j(Some(1), 2.0, false),
            j(Some(0), 3.0, false),
        ])
        .and_then(|s| s.to_glb())
        .expect("seed skeleton")
    })
}

/// XORs bytes of `seed` at offsets taken from `data`.
fn patch(seed: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = seed.to_vec();
    if out.is_empty() {
        return out;
    }
    for p in data.chunks_exact(3) {
        let at = usize::from(u16::from_le_bytes([p[0], p[1]])) % out.len();
        out[at] ^= p[2];
    }
    out
}

fn exercise(bytes: &[u8], data: &[u8]) {
    let limits = Limits {
        max_glb_bytes: 1 << 20,
        max_decoded_bytes: 1 << 24,
    };
    let Ok(skel) = Skeleton::from_slice_with(bytes, &limits) else {
        return;
    };
    let _ = skel.info();
    let _ = (skel.radius(), skel.height(1.0), skel.node_children());
    let mut pose = skel.rest_pose();
    for (t, b) in pose.iter_mut().zip(data) {
        t.rotation = [f32::from(*b), 0.0, 0.0, 1.0];
        t.scale = [f32::from(*b) * 0.1; 3];
    }
    let m = skel.pose_matrices(&pose);
    assert_eq!(m.len(), skel.len());
    for s in skel.skin_matrices(&m) {
        let _ = transform_point(&s, [1.0, 2.0, 3.0]);
    }
    let written = skel.to_glb().expect("a valid skeleton writes");
    let back = Skeleton::from_slice(&written).expect("a written skeleton reads");
    assert_eq!(back.joints(), skel.joints());
}

fuzz_target!(|data: &[u8]| {
    exercise(data, data);
    exercise(&patch(seed(), data), data);
});
