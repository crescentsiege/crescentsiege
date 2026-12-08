//! T-ARCH-09 / TST-003: the `part` reader must never panic (ARCH-121). Accepted parts are written back
//! with the part writer and must read back equal; their skins are checked against a derived skeleton.
#![no_main]

use std::sync::OnceLock;

use cs_formats::character::descriptor::JointNames;
use cs_formats::character::part::{self, IDENTITY, PartData, PartJoint, PartPrimitive};
use cs_formats::gltf::Limits;
use cs_formats::mesh::{Indices, Material};
use libfuzzer_sys::fuzz_target;

struct Names(Vec<String>);

impl JointNames for Names {
    fn joint_index(&self, name: &str) -> Option<usize> {
        self.0.iter().position(|n| n == name)
    }
    fn joint_count(&self) -> usize {
        self.0.len()
    }
}

/// A valid two-LOD part with two influence sets.
fn seed() -> &'static [u8] {
    static SEED: OnceLock<Vec<u8>> = OnceLock::new();
    SEED.get_or_init(|| {
        let joints = (0..3)
            .map(|i| PartJoint {
                name: Some(format!("j{i}")),
                parent: if i == 0 { None } else { Some(i - 1) },
                inverse_bind_matrix: IDENTITY,
            })
            .collect();
        let mut p = PartData::new(joints);
        p.materials.push(Material::default());
        let pos = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.5]];
        let mut prim = PartPrimitive::new(
            pos,
            vec![[0, 1, 2, 0]; 4],
            vec![[0.5, 0.4, 0.0, 0.0], [0.0; 4], [1.0, 0.0, 0.0, 0.0], [0.2; 4]],
            0,
        );
        prim.joints.push(vec![[2, 1, 0, 0]; 4]);
        prim.weights.push(vec![[0.1, 0.0, 0.0, 0.0]; 4]);
        prim.normals = Some(vec![[0.0, 0.0, 1.0]; 4]);
        prim.uv0 = Some(vec![[0.0, 0.0]; 4]);
        prim.indices = Indices::U16(vec![0, 1, 2, 2, 1, 3]);
        p.lods[0] = Some(vec![prim.clone()]);
        prim.indices = Indices::U32(vec![0, 1, 2]);
        p.lods[2] = Some(vec![prim]);
        p.static_normals = true;
        p.shadow_corners = Some([4, 0, 2, 0]);
        p.to_glb().expect("seed part")
    })
}

fn exercise(bytes: &[u8]) {
    let limits = Limits {
        max_glb_bytes: 1 << 20,
        max_decoded_bytes: 1 << 24,
    };
    let Ok(p) = part::read_with(bytes, &limits) else {
        return;
    };
    let _ = p.info();
    for prim in p.lods.iter().flatten().flatten() {
        for v in 0..prim.positions.len() {
            for (j, w) in prim.influences(v) {
                assert!((j as usize) < p.joints.len());
                assert!(w > 0.0);
            }
        }
    }
    let names = Names(p.joints.iter().filter_map(|j| j.name.clone()).collect());
    let _ = p.check_skeleton(&names);
    // Files the writer can express read back equal (joint parents must be earlier joints).
    if p.joints.iter().enumerate().all(|(i, j)| j.parent.is_none_or(|q| q < i)) {
        if let Ok(out) = p.to_glb() {
            assert_eq!(part::read(&out).expect("written part reads back"), p);
            assert_eq!(part::read(&out).unwrap().to_glb().unwrap(), out);
        }
    }
}

/// XORs 3-byte patches (offset, value) into `seed`; a length of 1 mod 3 also truncates.
fn patch(seed: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = seed.to_vec();
    for p in data.chunks_exact(3) {
        let at = usize::from(u16::from_le_bytes([p[0], p[1]])) % out.len();
        out[at] ^= p[2];
    }
    if data.len() % 3 == 1 {
        out.truncate(out.len().saturating_sub(usize::from(data[0])));
    }
    out
}

fuzz_target!(|data: &[u8]| {
    exercise(data);
    exercise(&patch(seed(), data));
});
