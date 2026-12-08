//! T-ARCH-09 / TST-003: the shared glTF layer must never panic (ARCH-121). An accepted file reads every
//! accessor, and writing what was read and reading it again gives the same document.
//!
//! Each input is tried as a whole glb, and as byte patches over valid seeds (plain, and meshopt plus
//! quantisation) so that mutations reach accessors, meshopt streams and extension JSON.
#![no_main]

#[path = "glb_seeds.rs"]
mod glb_seeds;

use std::sync::OnceLock;

use cs_formats::gltf::{Gltf, Limits, write_glb};
use libfuzzer_sys::fuzz_target;

fn seeds() -> &'static [Vec<u8>; 2] {
    static SEEDS: OnceLock<[Vec<u8>; 2]> = OnceLock::new();
    SEEDS.get_or_init(|| [glb_seeds::seed(false), glb_seeds::seed(true)])
}

fn exercise(bytes: &[u8]) {
    let limits = Limits {
        max_glb_bytes: 1 << 20,
        max_decoded_bytes: 1 << 24,
    };
    let Ok(g) = Gltf::from_slice_with(bytes, &limits) else {
        return;
    };
    let doc = g.document();
    for i in 0..doc.accessors.len() {
        let _ = g.accessor_data(i);
        let _ = g.read_f32(i);
        let _ = g.read_u32(i);
    }
    for p in doc.meshes.iter().flat_map(|m| &m.primitives) {
        let _ = g.vertex_count(p);
    }
    let again = write_glb(doc, g.bin()).expect("an accepted document must be writable");
    let g2 = Gltf::from_slice(&again).expect("a re-written file must be accepted");
    assert_eq!(g2.document(), doc, "round trip changed the document");
    assert_eq!(
        write_glb(g2.document(), g2.bin()).expect("write"),
        again,
        "writer is not deterministic"
    );
}

fuzz_target!(|data: &[u8]| {
    exercise(data);
    let which = usize::from(data.first().copied().unwrap_or(0) & 1);
    exercise(&glb_seeds::patch(&seeds()[which], data));
});
