//! Schema files and the schema encoding must never panic (ARCH-121), and a parsed schema must survive an
//! encode/decode round trip unchanged.
#![no_main]

use cs_formats::table::Schema;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(src) = std::str::from_utf8(data) {
        match Schema::from_toml(src) {
            Ok(s) => {
                let d = Schema::decode(s.encoded()).expect("an encoded schema decodes");
                assert_eq!(d, s);
                assert_eq!(d.hash(), s.hash());
            }
            Err(e) => {
                let _ = e.to_string();
            }
        }
    }
    if let Ok(s) = Schema::decode(data) {
        assert_eq!(s.encoded(), data, "decode accepts only the normalised encoding");
    }
});
