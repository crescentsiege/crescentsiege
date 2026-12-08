#![no_main]

use cs_launcher::realms::{parse_realm, realm_link_url};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = parse_realm(data, false);
    if let Ok(link) = str::from_utf8(data) {
        let _ = realm_link_url(link);
    }
});
