/// Normalizes a bounded, top-to-bottom RGBA image in place.
pub(super) fn normalize(width: u8, height: u8, pixels: &mut [u8], a1r5g5b5: bool) -> bool {
    if !(8..=64).contains(&width)
        || !(8..=64).contains(&height)
        || pixels.len() != usize::from(width) * usize::from(height) * 4
    {
        return false;
    }
    if a1r5g5b5 {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let [r, g, b, a] = pixel;
            if *a < 128 {
                pixel.fill(0);
            } else {
                for channel in [r, g, b] {
                    let five = *channel >> 3;
                    *channel = (five << 3) | (five >> 2);
                }
                *a = 255;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn dimensions_and_rgba_lengths_are_bounded() {
        assert!(!normalize(8, 8, &mut [0; 255], false));
        assert!(!normalize(8, 8, &mut [0; 257], true));
        assert!(!normalize(65, 8, &mut [0; 65 * 8 * 4], true));
        assert!(!normalize(255, 255, &mut [0; 16384], false));
        assert!(normalize(64, 64, &mut [0; 16384], true));
    }

    #[test]
    fn quantization_replicates_five_bits_and_clears_transparent_colour() {
        let mut pixels = [17, 47, 127, 128].repeat(64);
        pixels[..4].copy_from_slice(&[255, 241, 192, 127]);
        assert!(normalize(8, 8, &mut pixels, true));
        assert_eq!(pixels[..8], [0, 0, 0, 0, 16, 41, 123, 255]);
    }
}
