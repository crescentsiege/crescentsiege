#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../src/clans/symbol_pixels.rs"]
mod symbol_pixels;

fuzz_target!(|input: &[u8]| {
    let [width, height, format, pixels @ ..] = input else {
        return;
    };
    let mut image = pixels.to_vec();
    let accepted = symbol_pixels::normalize(*width, *height, &mut image, *format & 1 == 1);
    assert_eq!(image.len(), pixels.len());
    if accepted {
        let normalized = image.clone();
        assert!(symbol_pixels::normalize(*width, *height, &mut image, *format & 1 == 1));
        assert_eq!(normalized, image);
    }
});
