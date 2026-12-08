//! Image comparison and failure artifacts (TST-010/011).

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use crate::RgbaImage;

pub mod cpu_reference;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tolerance {
    /// Minimum percentage of pixels that meet the maximum per-channel error.
    pub min_matching_percent: u8,
    pub max_channel_error: u8,
    pub max_mean_channel_error: u8,
}

impl Default for Tolerance {
    fn default() -> Self {
        Self {
            min_matching_percent: 99,
            max_channel_error: 8,
            max_mean_channel_error: 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Comparison {
    pub matches: bool,
    pub pixels: usize,
    pub matching_pixels: usize,
    /// Mean absolute errors in RGBA order, in units of 1/255.
    pub mean_channel_errors: [f64; 4],
}

#[derive(Debug, thiserror::Error)]
pub enum ImageTestError {
    #[error("invalid {0} RGBA image dimensions or pixel length")]
    InvalidImage(&'static str),
    #[error("image comparison percentage must be in 0..=100")]
    InvalidTolerance,
    #[error("image test name must contain only ASCII letters, digits, underscores or hyphens")]
    InvalidName,
    #[error("expected image is {expected:?}, actual image is {actual:?}")]
    Dimensions {
        expected: (u32, u32),
        actual: (u32, u32),
    },
    #[error("image comparison failed ({reason}); see {folder}")]
    Mismatch { reason: String, folder: PathBuf },
    #[error("cannot write image comparison artifacts: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot encode image comparison artifacts: {0}")]
    Png(#[from] png::EncodingError),
}

/// Compares equal-sized images over all pixels, including the alpha channel.
pub fn compare(
    expected: &RgbaImage,
    actual: &RgbaImage,
    tolerance: Tolerance,
) -> Result<Comparison, ImageTestError> {
    validate(expected, "expected")?;
    validate(actual, "actual")?;
    if tolerance.min_matching_percent > 100 {
        return Err(ImageTestError::InvalidTolerance);
    }
    if (expected.width, expected.height) != (actual.width, actual.height) {
        return Err(ImageTestError::Dimensions {
            expected: (expected.width, expected.height),
            actual: (actual.width, actual.height),
        });
    }

    let pixels = expected.rgba.len() / 4;
    let mut matching_pixels = 0;
    let mut errors = [0_u128; 4];
    let (reference_pixels, _) = expected.rgba.as_chunks::<4>();
    let (observed_pixels, _) = actual.rgba.as_chunks::<4>();
    for (reference, observed) in reference_pixels.iter().zip(observed_pixels) {
        let mut within_max = true;
        for ((sum, &a), &b) in errors.iter_mut().zip(reference).zip(observed) {
            let delta = a.abs_diff(b);
            *sum += u128::from(delta);
            within_max &= delta <= tolerance.max_channel_error;
        }
        matching_pixels += usize::from(within_max);
    }
    let enough_matching =
        matching_pixels as u128 * 100 >= pixels as u128 * u128::from(tolerance.min_matching_percent);
    let max_total = pixels as u128 * u128::from(tolerance.max_mean_channel_error);
    Ok(Comparison {
        matches: enough_matching && errors.iter().all(|sum| *sum <= max_total),
        pixels,
        matching_pixels,
        mean_channel_errors: errors.map(|sum| sum as f64 / pixels as f64),
    })
}

/// Uses TST-010 tolerances. On mismatch writes both originals, a difference PNG and a text
/// report under `target/render-tests/<test_name>/`.
pub fn assert_matches(
    test_name: &str,
    expected: &RgbaImage,
    actual: &RgbaImage,
) -> Result<(), ImageTestError> {
    assert_matches_with_tolerance(test_name, expected, actual, Tolerance::default())
}

/// Compares a test image, or a named region supplied as a pair of cropped images.
pub fn assert_matches_with_tolerance(
    test_name: &str,
    expected: &RgbaImage,
    actual: &RgbaImage,
    tolerance: Tolerance,
) -> Result<(), ImageTestError> {
    if !valid_name(test_name) {
        return Err(ImageTestError::InvalidName);
    }
    let reason = match compare(expected, actual, tolerance) {
        Ok(comparison) if comparison.matches => return Ok(()),
        Ok(comparison) => format!(
            "{} of {} pixels within {}/255 in all channels (need {}%); RGBA mean errors {:?} (limit {}/255)",
            comparison.matching_pixels,
            comparison.pixels,
            tolerance.max_channel_error,
            tolerance.min_matching_percent,
            comparison.mean_channel_errors,
            tolerance.max_mean_channel_error,
        ),
        Err(error @ ImageTestError::Dimensions { .. }) => error.to_string(),
        Err(error) => return Err(error),
    };

    Err(write_artifacts(test_name, expected, actual, reason)?)
}

/// Writes the comparison artifacts and returns the mismatch error that points at them.
fn write_artifacts(
    test_name: &str,
    expected: &RgbaImage,
    actual: &RgbaImage,
    reason: String,
) -> Result<ImageTestError, ImageTestError> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/render-tests")
        .join(test_name);
    fs::create_dir_all(&folder)?;
    write_png(&folder.join("expected.png"), expected)?;
    write_png(&folder.join("actual.png"), actual)?;
    write_png(&folder.join("difference.png"), &difference(expected, actual))?;
    fs::write(folder.join("report.txt"), format!("{reason}\n"))?;
    Ok(ImageTestError::Mismatch { reason, folder })
}

fn valid_name(test_name: &str) -> bool {
    !test_name.is_empty()
        && test_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Linear-light bound for comparing an exact, shader-filtered image with one filtered by GPU
/// texture units, which may round bilinear weights and the trilinear LOD fraction.
///
/// GPUs commonly keep 8 fractional bits for each of these (Vulkan only guarantees 4); the
/// RTX 4090 returns 257 distinct values between two texels, at most 1/512 from the exact blend.
/// Each rounded weight moves a blend of values in `[0, 1]` by at most 1/512: two bilinear
/// axes and the mip blend give `3/512` (about 1.5/255) in linear light.
pub const GPU_FILTER_LINEAR_ERROR: f32 = 3.0 / 512.0;

/// Result of [`compare_linear`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinearComparison {
    pub matches: bool,
    pub pixels: usize,
    pub matching_pixels: usize,
    /// Largest per-channel distance in linear light, after allowing for 8-bit output rounding.
    pub max_linear_error: f32,
}

/// Compares two sRGB-encoded RGBA8 images in linear light, where filtering happens.
///
/// sRGB encoding is steep near black (slope 12.92), so a filtering difference of 1/512 in
/// linear light can change a dark output code by 6/255 or more while bright codes barely move.
/// Each RGB code stands for the interval of linear values that rounds to it; a channel
/// matches when the linear intervals of the expected and actual codes are within
/// `max_linear_error` of each other. Alpha is not sRGB-encoded and uses its linear interval.
/// Every pixel must match.
pub fn compare_linear(
    expected: &RgbaImage,
    actual: &RgbaImage,
    max_linear_error: f32,
) -> Result<LinearComparison, ImageTestError> {
    validate(expected, "expected")?;
    validate(actual, "actual")?;
    if !(0.0..1.0).contains(&max_linear_error) {
        return Err(ImageTestError::InvalidTolerance);
    }
    if (expected.width, expected.height) != (actual.width, actual.height) {
        return Err(ImageTestError::Dimensions {
            expected: (expected.width, expected.height),
            actual: (actual.width, actual.height),
        });
    }
    let (reference_pixels, _) = expected.rgba.as_chunks::<4>();
    let (observed_pixels, _) = actual.rgba.as_chunks::<4>();
    let mut matching_pixels = 0;
    let mut max_error = 0.0_f32;
    for (reference, observed) in reference_pixels.iter().zip(observed_pixels) {
        let mut pixel_error = 0.0_f32;
        for (channel, (&a, &b)) in reference.iter().zip(observed).enumerate() {
            let decode = if channel < 3 {
                srgb_code_interval
            } else {
                unorm_code_interval
            };
            let (a_low, a_high) = decode(a);
            let (b_low, b_high) = decode(b);
            pixel_error = pixel_error.max((b_low - a_high).max(a_low - b_high).max(0.0));
        }
        max_error = max_error.max(pixel_error);
        matching_pixels += usize::from(pixel_error <= max_linear_error);
    }
    let pixels = reference_pixels.len();
    Ok(LinearComparison {
        matches: matching_pixels == pixels,
        pixels,
        matching_pixels,
        max_linear_error: max_error,
    })
}

/// As [`assert_matches_with_tolerance`], comparing sRGB-encoded output in linear light with
/// [`compare_linear`]. On mismatch writes the same artifacts.
pub fn assert_matches_linear(
    test_name: &str,
    expected: &RgbaImage,
    actual: &RgbaImage,
    max_linear_error: f32,
) -> Result<(), ImageTestError> {
    if !valid_name(test_name) {
        return Err(ImageTestError::InvalidName);
    }
    let reason = match compare_linear(expected, actual, max_linear_error) {
        Ok(comparison) if comparison.matches => return Ok(()),
        Ok(comparison) => format!(
            "{} of {} pixels within {max_linear_error} in linear light (need all); largest error {}",
            comparison.matching_pixels, comparison.pixels, comparison.max_linear_error,
        ),
        Err(error @ ImageTestError::Dimensions { .. }) => error.to_string(),
        Err(error) => return Err(error),
    };
    Err(write_artifacts(test_name, expected, actual, reason)?)
}

fn srgb_to_linear(encoded: f32) -> f32 {
    if encoded <= 0.04045 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear values that round to an sRGB-encoded 8-bit code.
fn srgb_code_interval(code: u8) -> (f32, f32) {
    let code = f32::from(code);
    (
        srgb_to_linear((code - 0.5).max(0.0) / 255.0),
        srgb_to_linear((code + 0.5).min(255.0) / 255.0),
    )
}

/// Values that round to an 8-bit UNORM code.
fn unorm_code_interval(code: u8) -> (f32, f32) {
    let code = f32::from(code);
    ((code - 0.5).max(0.0) / 255.0, (code + 0.5).min(255.0) / 255.0)
}

fn validate(image: &RgbaImage, label: &'static str) -> Result<(), ImageTestError> {
    let len = usize::try_from(u64::from(image.width) * u64::from(image.height))
        .ok()
        .and_then(|pixels| pixels.checked_mul(4));
    if image.width == 0 || image.height == 0 || len != Some(image.rgba.len()) {
        return Err(ImageTestError::InvalidImage(label));
    }
    Ok(())
}

fn difference(expected: &RgbaImage, actual: &RgbaImage) -> RgbaImage {
    // For a dimension mismatch, use the observed image's bounds and mark extra pixels magenta.
    let mut rgba = Vec::with_capacity(actual.rgba.len());
    let expected_stride = expected.width as usize * 4;
    let actual_stride = actual.width as usize * 4;
    for (y, row) in actual.rgba.chunks_exact(actual_stride).enumerate() {
        let reference = y
            .checked_mul(expected_stride)
            .and_then(|start| expected.rgba.get(start..)?.get(..expected_stride))
            .map_or(&[][..], |row| row.as_chunks::<4>().0);
        for (x, &[rr, gg, bb, aa]) in row.as_chunks::<4>().0.iter().enumerate() {
            if let Some(&[r, g, b, a]) = reference.get(x) {
                let alpha = a.abs_diff(aa);
                rgba.extend([
                    r.abs_diff(rr).max(alpha),
                    g.abs_diff(gg).max(alpha),
                    b.abs_diff(bb).max(alpha),
                    255,
                ]);
            } else {
                rgba.extend([255, 0, 255, 255]);
            }
        }
    }
    RgbaImage { rgba, ..*actual }
}

fn write_png(path: &Path, image: &RgbaImage) -> Result<(), ImageTestError> {
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&image.rgba)?;
    writer.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn black() -> RgbaImage {
        RgbaImage {
            width: 10,
            height: 10,
            rgba: [0, 0, 0, 255].repeat(100),
        }
    }

    #[test]
    fn tst_010_identical_and_one_outlier_pass_two_percent_fails() {
        let expected = black();
        let mut actual = expected.clone();
        assert!(compare(&expected, &actual, Tolerance::default()).unwrap().matches);
        actual.rgba[0] = 200;
        let one = compare(&expected, &actual, Tolerance::default()).unwrap();
        assert!(one.matches);
        assert_eq!(one.matching_pixels, 99);
        assert_eq!(one.mean_channel_errors, [2.0, 0.0, 0.0, 0.0]);
        actual.rgba[0] = 201;
        assert!(!compare(&expected, &actual, Tolerance::default()).unwrap().matches);
        actual.rgba[0] = 9;
        actual.rgba[7] -= 9;
        let two = compare(&expected, &actual, Tolerance::default()).unwrap();
        assert_eq!(two.matching_pixels, 98);
        assert!(!two.matches);
    }

    #[test]
    fn tst_011_failed_comparison_writes_three_pngs_and_report() {
        let expected = RgbaImage {
            width: 10,
            height: 10,
            rgba: [10, 20, 30, 255].repeat(100),
        };
        let mut actual = expected.clone();
        actual.rgba[0] = 255;
        let mut difference = black();
        difference.rgba[0] = 245;
        let error = assert_matches("tst_011_expected_failure", &expected, &actual).unwrap_err();
        let ImageTestError::Mismatch { folder, .. } = error else {
            panic!("{error}");
        };
        for (name, image) in [
            ("expected.png", &expected),
            ("actual.png", &actual),
            ("difference.png", &difference),
        ] {
            let decoder = png::Decoder::new(std::io::BufReader::new(File::open(folder.join(name)).unwrap()));
            let mut reader = decoder.read_info().unwrap();
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut pixels).unwrap();
            assert_eq!(pixels, image.rgba);
        }
        assert!(
            fs::read_to_string(folder.join("report.txt"))
                .unwrap()
                .contains("99 of 100")
        );
    }

    fn solid(rgba: [u8; 4]) -> RgbaImage {
        RgbaImage {
            width: 2,
            height: 1,
            rgba: rgba.repeat(2),
        }
    }

    #[test]
    fn tst_010_linear_comparison_allows_filter_rounding_near_black_only() {
        // 0 and 8 are 6/255 apart as codes but only about 0.002 apart in linear light.
        let near_black = compare_linear(
            &solid([0, 0, 0, 255]),
            &solid([0, 0, 8, 255]),
            GPU_FILTER_LINEAR_ERROR,
        )
        .unwrap();
        assert!(near_black.matches, "{near_black:?}");
        assert!(near_black.max_linear_error > 0.002 && near_black.max_linear_error < 0.0025);
        // The same code distance near white is about 0.05 in linear light.
        let bright = compare_linear(
            &solid([0, 0, 240, 255]),
            &solid([0, 0, 248, 255]),
            GPU_FILTER_LINEAR_ERROR,
        )
        .unwrap();
        assert!(!bright.matches);
        assert!(bright.max_linear_error > 0.04);
        // Adjacent codes always match, because their rounding intervals touch.
        for code in 0..255 {
            let adjacent =
                compare_linear(&solid([code, code, code, code]), &solid([code + 1; 4]), 0.0).unwrap();
            assert!(adjacent.matches, "{code}");
        }
        // Alpha is compared as linear UNORM.
        assert!(
            !compare_linear(
                &solid([0, 0, 0, 0]),
                &solid([0, 0, 0, 3]),
                GPU_FILTER_LINEAR_ERROR
            )
            .unwrap()
            .matches
        );
        assert!(matches!(
            compare_linear(&solid([0; 4]), &solid([0; 4]), f32::NAN),
            Err(ImageTestError::InvalidTolerance)
        ));
    }

    #[test]
    fn tst_011_failed_linear_comparison_writes_artifacts() {
        let error = assert_matches_linear(
            "tst_011_expected_linear_failure",
            &solid([0, 0, 0, 255]),
            &solid([0, 0, 128, 255]),
            GPU_FILTER_LINEAR_ERROR,
        )
        .unwrap_err();
        let ImageTestError::Mismatch { folder, reason } = error else {
            panic!("{error}");
        };
        assert!(reason.contains("0 of 2 pixels"), "{reason}");
        assert!(folder.join("difference.png").exists());
    }
}
