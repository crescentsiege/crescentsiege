#![no_main]

use cs_formats::font;
use libfuzzer_sys::fuzz_target;

// STR-020 and PKG-091: all faces and the role file.
fuzz_target!(|bytes: &[u8]| {
    let _ = font::validate(bytes);
    let _ = font::roles::read(bytes);
});
