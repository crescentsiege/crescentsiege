#![no_main]

use cs_client::session::stub::WorldScript;
use libfuzzer_sys::fuzz_target;

// GST-197 and T-WKC-08: exercise world fixture decoding and bounds.
fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = WorldScript::parse(text);
    }
});
