//! T-MESH-05 / T-ARCH-09: read arbitrary GLBs and mutate an animated shape to exercise its evaluator.
#![no_main]

mod shape_seed;

use std::sync::OnceLock;

use cs_formats::gltf::Limits;
use cs_formats::shape::{self, CullSettings, CullView, ShapeAsset, SwayState, Transform};
use libfuzzer_sys::fuzz_target;

fn seeds() -> &'static [Vec<u8>; 2] {
    static SEEDS: OnceLock<[Vec<u8>; 2]> = OnceLock::new();
    SEEDS.get_or_init(|| {
        [false, true].map(|packed| shape::finish_glb(shape_seed::builder(packed)).expect("shape seed"))
    })
}

fn exercise(bytes: &[u8], script: &[u8]) {
    let limits = Limits {
        max_glb_bytes: 1 << 20,
        max_decoded_bytes: 1 << 20,
    };
    let Ok(asset) = ShapeAsset::from_slice_with(bytes, &limits) else {
        return;
    };
    let mut values = script.iter().copied().chain(std::iter::repeat(0));
    let camera = std::array::from_fn(|_| f32::from(values.next().unwrap() as i8));
    let time = f64::from(values.next().unwrap() as i8) * 0.125;
    let elapsed = f64::from(values.next().unwrap()) / 64.0;
    let mut sway = asset
        .parts()
        .iter()
        .filter_map(|part| part.behavior.sway)
        .map(|sway| {
            sway.advance(SwayState::new(), elapsed, &mut || 0x9e37_79b9_7f4a_7c15)
                .ok()
                .map_or(0.0, SwayState::factor)
        });
    let pose = asset
        .evaluate(time, Transform::default(), camera, |_| {
            sway.by_ref().next().unwrap_or(0.0)
        })
        .expect("evaluate valid asset");
    assert_eq!(pose.parts().len(), asset.parts().len());
    let view = CullView {
        far_distance: 50.0,
        vertical_fov: 1.0,
        frustum: &[[1.0, 0.0, 0.0, -camera[0]]],
    };
    let _ = pose
        .visible_parts(view, CullSettings::default())
        .expect("valid camera");

    let written = asset.write_glb().expect("write valid asset");
    let round_trip = ShapeAsset::from_slice_with(&written, &limits).expect("reread valid asset");
    assert_eq!(round_trip.parts(), asset.parts());
    assert_eq!(round_trip.animation(), asset.animation());
    assert_eq!(round_trip.write_glb().expect("rewrite valid asset"), written);
}

fuzz_target!(|data: &[u8]| {
    exercise(data, data);
    let which = usize::from(data.first().copied().unwrap_or(0) & 1);
    let mut patched = seeds()[which].clone();
    for &[low, high, xor] in data.as_chunks::<3>().0 {
        let offset = usize::from(u16::from_le_bytes([low, high])) % patched.len();
        patched[offset] ^= xor;
    }
    exercise(&patched, data);
});
