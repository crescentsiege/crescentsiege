#![no_main]

// T-FXF-01 / TST-003: read bounded CSBE records and round-trip accepted effects.
use cs_formats::effect;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    if let Ok(effect) = effect::read(bytes) {
        let encoded = effect::write(&effect).unwrap();
        assert_eq!(effect::read(&encoded).unwrap(), effect);
    }
});
