#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;

// Fuzz the same compiler that the package builder calls.
#[allow(dead_code)]
#[path = "../../src/build/effect.rs"]
mod effect;

fuzz_target!(|data: &[u8]| {
    let path = Path::new("fuzz.effect.toml");
    if let Ok((bytes, locations)) = effect::compile(path, data) {
        assert!(locations.validate(path, &bytes, |_| None).is_ok());
    }
});
