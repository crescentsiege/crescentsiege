#![no_main]

use libfuzzer_sys::fuzz_target;

use cs_pack_core::{Limits, PackageManifest};

fn fuzz_input(data: &[u8]) {
    let limits = Limits {
        max_asset_size: 64 * 1024,
        max_manifest_size: 64 * 1024,
        max_assets_per_package: 256,
        ..Limits::default()
    };
    let _ = PackageManifest::decode_json(data, &limits);
    let _ = PackageManifest::decode_zstd(data, &limits);
}

fuzz_target!(|data: &[u8]| fuzz_input(data));
