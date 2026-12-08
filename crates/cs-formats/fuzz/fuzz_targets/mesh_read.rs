//! T-MESH-02 / T-ARCH-09 / TST-003: the `mesh` reader must never panic (ARCH-121). Accepted progressive
//! meshes are driven through targets derived from the input; materials round-trip through the writer.
#![no_main]

#[path = "glb_seeds.rs"]
mod glb_seeds;

use std::sync::OnceLock;

use cs_formats::gltf::Limits;
use cs_formats::mesh::{Material, MeshAsset};
use libfuzzer_sys::fuzz_target;

fn seeds() -> &'static [Vec<u8>; 2] {
    static SEEDS: OnceLock<[Vec<u8>; 2]> = OnceLock::new();
    SEEDS.get_or_init(|| [glb_seeds::seed(false), glb_seeds::seed(true)])
}

fn exercise(bytes: &[u8], script: &[u8]) {
    let limits = Limits {
        max_glb_bytes: 1 << 20,
        max_decoded_bytes: 1 << 24,
    };
    let Ok(asset) = MeshAsset::from_slice_with(bytes, &limits) else {
        return;
    };
    let _ = asset.info();
    for m in asset.materials() {
        assert_eq!(
            &Material::from_json(&m.to_json()).expect("material round trip"),
            m
        );
    }
    for p in asset.meshes().iter().flat_map(|m| &m.primitives) {
        let _ = p.bounds.radius();
        let Some(pm) = &p.progressive else { continue };
        let vc = pm.vertex_count();
        let mut s = pm.lowest();
        for &b in script.iter().take(64) {
            if b & 0x80 != 0 {
                s.set_detail(pm, f32::from(b & 0x7f) * 0.5);
            } else {
                s.go_to(pm, i64::from(b) - 8);
            }
            assert!(s.vertex_count() <= vc);
            assert!(s.indices().iter().all(|i| *i < vc));
            assert!(s.active_indices().len() <= s.indices().len());
        }
        while s.coarsen(pm) {}
        assert_eq!(s.vertex_count(), pm.min_vertices());
    }
}

fuzz_target!(|data: &[u8]| {
    exercise(data, data);
    let which = usize::from(data.first().copied().unwrap_or(0) & 1);
    exercise(&glb_seeds::patch(&seeds()[which], data), data);
});
