#![no_main]

use cs_client::front::stub::StubConfig;
use libfuzzer_sys::fuzz_target;

// T-GST-17: exercise the strict parser and the conversion to runtime session state.
fuzz_target!(|data: &[u8]| {
    if let Ok(config) = StubConfig::parse(data) {
        let _ = config.into_port_with_item_slots(16, ":", |_| (0..32).collect());
    }
});
