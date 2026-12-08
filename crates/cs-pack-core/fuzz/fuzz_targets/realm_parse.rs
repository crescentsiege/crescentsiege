#![no_main]

use cs_pack_core::Realm;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for allow_insecure in [false, true] {
        if let Ok(realm) = Realm::parse(data, allow_insecure) {
            assert!(realm.tls_pins().len() <= 16);
        }
    }
});
