#![no_main]

use cs_formats::strings;
use libfuzzer_sys::fuzz_target;

// T-STR-06: compiled string tables.
fuzz_target!(|bytes: &[u8]| {
    let path = "strings/en/ui.csstr";
    if let Ok(table) = strings::read(bytes, path) {
        let source = strings::StringTable {
            language: table.language().to_owned(),
            namespace: table.namespace().to_owned(),
            entries: table
                .entries()
                .map(|(id, text)| (id.parse().unwrap(), text.to_owned()))
                .collect(),
        };
        let encoded = strings::write(&source).unwrap();
        let decoded = strings::read(encoded, path).unwrap();
        assert!(decoded.entries().eq(table.entries()));
        for (id, text) in table.entries() {
            assert_eq!(table.get(id), Some(text));
        }
    }
});
