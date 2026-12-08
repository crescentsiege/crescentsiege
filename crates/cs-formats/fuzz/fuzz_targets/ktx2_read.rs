//! T-TEX-05: exercise both direct parsing and payload mutations inside valid containers.
#![no_main]

use cs_formats::texture::{DeviceCaps, Quality, prepare, read};
use libfuzzer_sys::fuzz_target;

const SEEDS: [&[u8]; 6] = [
    include_bytes!("texture_fixtures/basis-lz-0-3.ktx2"),
    include_bytes!("texture_fixtures/basis-lz-1-3.ktx2"),
    include_bytes!("texture_fixtures/uastc-1-3.ktx2"),
    include_bytes!("texture_fixtures/uastc-zstd.ktx2"),
    include_bytes!("texture_fixtures/basis-array.ktx2"),
    include_bytes!("texture_fixtures/uastc-cube.ktx2"),
];

fn exercise(bytes: &[u8]) {
    if let Ok(texture) = read(bytes) {
        let _ = prepare(&texture, DeviceCaps::default(), Quality::High);
    }
}

fuzz_target!(|bytes: &[u8]| {
    exercise(bytes);
    if let Some((&seed, patches)) = bytes.split_first() {
        let mut file = SEEDS[usize::from(seed) % SEEDS.len()].to_vec();
        for [lo, hi, value] in patches.as_chunks::<3>().0.iter().take(128).copied() {
            let index = usize::from(u16::from_le_bytes([lo, hi])) % file.len();
            file[index] = value;
        }
        exercise(&file);
    }
});
