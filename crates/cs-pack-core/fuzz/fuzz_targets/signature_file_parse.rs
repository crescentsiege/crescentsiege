#![no_main]

use cs_pack_core::SignatureFile;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = SignatureFile::parse(data);
});
