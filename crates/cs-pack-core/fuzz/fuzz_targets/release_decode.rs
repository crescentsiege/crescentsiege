#![no_main]

use cs_pack_core::{Limits, ReleaseManifest};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_manifest_size: 64 * 1024,
        max_packages_per_release: 8,
        ..Limits::default()
    };
    let _ = ReleaseManifest::decode_json(data, &limits);
    let _ = ReleaseManifest::decode_zstd(data, &limits);
});
