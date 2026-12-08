#![no_main]

// T-FXF-03 / TST-003: validate glow descriptors against a synthetic skin bundle.
use cs_formats::effect::{Asset, ReferenceScope, glow};
use libfuzzer_sys::fuzz_target;

const SKIN: &[u8] = include_bytes!("../corpus/effect_read/all-parts.cseffect");

fuzz_target!(|bytes: &[u8]| {
    if let Ok(parsed) = glow::parse("fuzz.csglow", bytes) {
        let output = glow::write(&parsed).expect("a parsed glow must be writable");
        assert_eq!(glow::parse("fuzz.csglow", output.as_bytes()).unwrap(), parsed);
    }
    let _ = glow::validate_with_refs("fuzz.csglow", bytes, ReferenceScope::Package, |_| {
        Some(Asset::Bundle(SKIN))
    });
});
