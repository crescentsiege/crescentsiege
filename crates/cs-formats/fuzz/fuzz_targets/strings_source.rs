#![no_main]

use cs_formats::strings;
use libfuzzer_sys::fuzz_target;

// T-STR-06: strings authoring input including paths, templates and UTF-8.
fuzz_target!(|bytes: &[u8]| {
    if let Ok(text) = std::str::from_utf8(bytes) {
        let _ = strings::language_key(text);
        let _ = strings::asset_path("en", text);
    }
    if let Ok(table) = strings::parse_source("en", "ui", bytes)
        && let Ok(encoded) = strings::write(&table)
    {
        let decoded = strings::read(encoded, "strings/en/ui.csstr").unwrap();
        assert!(
            decoded.entries().eq(table
                .entries
                .iter()
                .map(|(id, text)| (id.as_str(), text.as_str())))
        );
        for (id, _) in decoded.entries() {
            assert_eq!(
                decoded.args(id),
                table
                    .args(id)
                    .map(|names| names.iter().map(String::as_str).collect())
            );
        }
    }
});
