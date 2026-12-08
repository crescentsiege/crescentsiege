#![no_main]

use cs_client::settings::display::DisplayMarker;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let _ = DisplayMarker::parse(bytes);
});
