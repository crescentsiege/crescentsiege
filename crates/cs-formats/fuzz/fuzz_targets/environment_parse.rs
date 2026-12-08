#![no_main]

use cs_formats::environment::{DEFAULT_DAY_LENGTH, parse};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    if let Ok(environment) = parse("fuzz.csenv", bytes, DEFAULT_DAY_LENGTH) {
        let output = environment.to_toml().unwrap();
        let restored = parse("roundtrip.csenv", output.as_bytes(), DEFAULT_DAY_LENGTH).unwrap();
        assert_eq!(restored, environment);
    }
});
