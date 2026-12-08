#![no_main]

// T-ZON-01: Exercise the zone reader with arbitrary bytes and mutations of valid assets.
use cs_formats::zone::Zone;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(zone) = Zone::from_slice(data) {
        let bytes = zone.to_bytes().expect("decoded zones can be serialized");
        Zone::from_slice(&bytes).expect("serialized zones can be decoded");
    }
});
