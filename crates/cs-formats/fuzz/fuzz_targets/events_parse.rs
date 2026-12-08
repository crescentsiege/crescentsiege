#![no_main]

use cs_formats::events::EventSet;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    if let Ok(events) = EventSet::from_slice(bytes) {
        if let Ok(toml) = events.to_toml() {
            assert_eq!(EventSet::from_slice(toml.as_bytes()).unwrap(), events);
        }
    }
});
