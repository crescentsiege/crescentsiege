#![no_main]

use cs_profile::engine::controls::{Chord, parse_bindings};
use libfuzzer_sys::fuzz_target;

// T-INP-03 checks the binding file and canonical chord spelling.
fuzz_target!(|data: &[u8]| {
    if let Ok(bindings) = parse_bindings(data) {
        for binding in bindings {
            assert!(binding.keys.len() <= 4);
            for chord in binding.keys {
                assert_eq!(Chord::parse(&chord.to_string()), Ok(chord));
            }
        }
    }
});
