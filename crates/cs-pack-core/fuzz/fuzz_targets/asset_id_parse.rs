#![no_main]

use libfuzzer_sys::fuzz_target;

use cs_pack_core::AssetId;

fn fuzz_input(data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data)
        && let Ok(id) = text.parse::<AssetId>()
    {
        assert_eq!(id.as_str(), text);
    }
}

fuzz_target!(|data: &[u8]| fuzz_input(data));
