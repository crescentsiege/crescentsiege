#![no_main]

// T-ZON-12, TST-003: mutate bytes through the same reader used by packaging.
use cs_formats::zone_server::ZoneServer;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = ZoneServer::from_slice(data);
});
