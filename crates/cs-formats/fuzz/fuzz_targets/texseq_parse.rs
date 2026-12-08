//! T-TEX-05: exercise strict TOML parsing and clock selection.
#![no_main]

use cs_formats::texture::sequence::{frame_at, parse};
use libfuzzer_sys::fuzz_target;

const SEED: &[u8] = include_bytes!("texture_fixtures/sequence.cstexseq");

fn exercise(bytes: &[u8], time: f64) {
    if let Ok(seq) = parse(bytes) {
        assert!(frame_at(&seq, time) < seq.frames().len());
    }
}

fuzz_target!(|bytes: &[u8]| {
    let time = bytes
        .first_chunk::<8>()
        .map_or(0.0, |data| f64::from_le_bytes(*data));
    exercise(bytes, time);
    let mut descriptor = SEED.to_vec();
    for [offset, value] in bytes.as_chunks::<2>().0.iter().take(32).copied() {
        let index = usize::from(offset) % descriptor.len();
        descriptor[index] = value;
    }
    exercise(&descriptor, time);
});
