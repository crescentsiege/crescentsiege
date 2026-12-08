#![no_main]

use cs_client::settings::files::SettingsFile;
use libfuzzer_sys::fuzz_target;

// T-SET-02: parse arbitrary files and re-read successfully encoded forward-compatible data.
fuzz_target!(|data: &[u8]| {
    if let Ok(file) = SettingsFile::parse(data) {
        let _ = file.get("input.bindings");
        let schema = Default::default();
        if let Ok(encoded) = file.encode(&schema) {
            let reread = SettingsFile::parse(encoded.as_bytes()).unwrap();
            assert_eq!(reread.encode(&schema).unwrap(), encoded);
        }
    }
});
