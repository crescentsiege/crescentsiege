#![no_main]

use cs_launcher::settings::SettingsDocument;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = SettingsDocument::parse(data);
});
