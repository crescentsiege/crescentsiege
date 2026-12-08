#![no_main]
// T-TER-01: exercise the terrain reader and round-trip every successfully decoded asset.
use cs_formats::terrain;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(asset) = terrain::read(data) {
        let encoded = terrain::write(&asset).unwrap();
        assert_eq!(terrain::read(&encoded).unwrap(), asset);
    }
});
