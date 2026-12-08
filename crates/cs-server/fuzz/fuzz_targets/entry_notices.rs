#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../src/war/notices/format.rs"]
mod format;

fuzz_target!(|source: &str| {
    if let Ok(lines) = format::lines(source) {
        assert!(lines.len() <= 40 && lines.iter().all(|line| line.len() <= 256));
    }
    if let Ok(items) = format::strip(source) {
        assert!(
            items.len() <= 20
                && items
                    .iter()
                    .all(|item| item.title.len() <= 64 && item.text.len() <= 2_048)
        );
    }
});
