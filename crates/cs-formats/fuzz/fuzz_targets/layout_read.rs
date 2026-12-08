#![no_main]

use cs_formats::layout;
use libfuzzer_sys::fuzz_target;

// T-LAY-01: malformed assets must return errors and valid layouts must round trip.
fuzz_target!(|data: &[u8]| {
    if let Ok(model) = layout::read(data) {
        let written = layout::write(&model).unwrap();
        assert_eq!(layout::read(written.as_bytes()).unwrap(), model);
    }
    let _ = layout::registry::read(data);
});
