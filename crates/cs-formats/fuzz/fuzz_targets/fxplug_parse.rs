#![no_main]

// T-FXF-02 / TST-003: parse untrusted effect plug descriptors.
use cs_formats::effect::plug;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let _ = plug::parse("fuzz.csfxplug", bytes);
});
