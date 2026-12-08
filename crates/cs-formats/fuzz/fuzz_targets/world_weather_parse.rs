#![no_main]

use cs_formats::zone_server::parse_world_weather;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = parse_world_weather(data);
});
