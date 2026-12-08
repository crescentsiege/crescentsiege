//! PNG I/O and masked reference image comparisons (TST-010).

use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::ops::Range;
use std::path::Path;

use cs_render::RgbaImage;
use serde::Serialize;

use crate::assets::Result;
use crate::capture::model::{Rect, Tolerance};

/// Accumulated pixel differences for one frame or a sequence.
#[derive(Debug, Default)]
pub struct Stats {
    pixels: u64,
    masked_pixels: u64,
    world_pixels: u64,
    within_8: u64,
    within_limit: u64,
    sums: [u64; 4],
}

/// Per-channel mean differences and the fraction of pixels within tolerance.
#[derive(Debug, Serialize)]
pub struct Metrics {
    pub pixels: u64,
    pub masked_pixels: u64,
    pub share_within_8: f64,
    pub share_within_tolerance: f64,
    pub mean_absolute_difference: [f64; 4],
}

impl Stats {
    pub fn add(&mut self, other: &Self) {
        self.pixels += other.pixels;
        self.masked_pixels += other.masked_pixels;
        self.world_pixels += other.world_pixels;
        self.within_8 += other.within_8;
        self.within_limit += other.within_limit;
        for (sum, value) in self.sums.iter_mut().zip(other.sums) {
            *sum += value;
        }
    }

    pub fn masked_pixels(&self) -> u64 {
        self.masked_pixels
    }

    pub fn metrics(&self) -> Option<Metrics> {
        let pixels = self.pixels as f64;
        (self.pixels != 0).then(|| Metrics {
            pixels: self.pixels,
            masked_pixels: self.masked_pixels,
            share_within_8: self.within_8 as f64 / pixels,
            share_within_tolerance: self.within_limit as f64 / pixels,
            mean_absolute_difference: self.sums.map(|sum| sum as f64 / pixels),
        })
    }

    pub fn matches(&self, tolerance: &Tolerance) -> bool {
        self.pixels > 0
            && self.within_limit as f64 / self.pixels as f64 >= tolerance.within
            && self
                .sums
                .iter()
                .all(|&sum| sum as f64 / self.pixels as f64 <= tolerance.mean)
    }
}

/// Compares two RGBA frames, excluding masked pixels. Returns `None` for mismatched sizes.
pub fn compare(
    expected: &RgbaImage,
    actual: &RgbaImage,
    mask: &[Rect],
    tolerance: &Tolerance,
) -> Option<Stats> {
    compare_pixels(expected, actual, mask, tolerance, None)
}

/// TST-013's renders of the same UI over solid black and white.
#[derive(Debug, Clone, Copy)]
pub struct WorldBounds<'a> {
    pub black: &'a RgbaImage,
    pub white: &'a RgbaImage,
    pub opaque: &'a [Rect],
}

impl<'a> WorldBounds<'a> {
    fn row(self, y: usize, stride: usize) -> Option<WorldRow<'a>> {
        let bytes = y * stride..(y + 1) * stride;
        Some(WorldRow {
            black: self.black.rgba.get(bytes.clone())?.as_chunks::<4>().0,
            white: self.white.rgba.get(bytes)?.as_chunks::<4>().0,
            opaque: self.opaque,
            y,
        })
    }
}

struct WorldRow<'a> {
    black: &'a [[u8; 4]],
    white: &'a [[u8; 4]],
    opaque: &'a [Rect],
    y: usize,
}

fn pixel_difference(
    x: usize,
    reference: [u8; 4],
    actual: [u8; 4],
    world: Option<&WorldRow<'_>>,
) -> Option<[u8; 4]> {
    if let Some(world) = world
        && !world.opaque.iter().any(|&Rect([left, top, width, height])| {
            (left..left.saturating_add(width)).contains(&(x as u32))
                && (top..top.saturating_add(height)).contains(&(world.y as u32))
        })
        && let (Some(black), Some(white)) = (world.black.get(x), world.white.get(x))
    {
        // Both background renders are opaque. The world can vary the three colour channels.
        if matches!(black, [0, 0, 0, _]) && matches!(white, [255, 255, 255, _]) {
            return None;
        }
        let distance =
            |value: u8, low: u8, high: u8| low.saturating_sub(value).max(value.saturating_sub(high));
        let [r, g, b, a] = reference;
        let [br, bg, bb, ba] = *black;
        let [wr, wg, wb, wa] = *white;
        return Some([
            distance(r, br, wr),
            distance(g, bg, wg),
            distance(b, bb, wb),
            distance(a, ba, wa),
        ]);
    }
    let [r, g, b, a] = reference;
    let [rr, gg, bb, aa] = actual;
    Some([r.abs_diff(rr), g.abs_diff(gg), b.abs_diff(bb), a.abs_diff(aa)])
}

fn compare_pixels(
    expected: &RgbaImage,
    actual: &RgbaImage,
    mask: &[Rect],
    tolerance: &Tolerance,
    world: Option<WorldBounds<'_>>,
) -> Option<Stats> {
    let size = (actual.width, actual.height, actual.rgba.len());
    if actual.width == 0
        || (expected.width, expected.height, expected.rgba.len()) != size
        || world.is_some_and(|world| {
            [world.black, world.white]
                .iter()
                .any(|image| (image.width, image.height, image.rgba.len()) != size)
        })
    {
        return None;
    }
    let stride = actual.width as usize * 4;
    let mut stats = Stats::default();
    let reference = expected.rgba.chunks_exact(stride);
    let observed = actual.rgba.chunks_exact(stride);
    let mut spans = Vec::new();
    for (y, (reference, observed)) in reference.zip(observed).enumerate() {
        mask_spans(mask, y, &mut spans);
        let world = world.and_then(|world| world.row(y, stride));
        let reference = reference.as_chunks::<4>().0;
        let observed = observed.as_chunks::<4>().0;
        let mut start = 0;
        for span in spans
            .iter()
            .chain(std::iter::once(&(actual.width as usize..actual.width as usize)))
        {
            if let (Some(a), Some(b)) = (reference.get(start..span.start), observed.get(start..span.start)) {
                for (x, (&a, &b)) in a.iter().zip(b).enumerate() {
                    let Some(difference) = pixel_difference(start + x, a, b, world.as_ref()) else {
                        stats.world_pixels += 1;
                        continue;
                    };
                    let [r, g, b, a] = difference;
                    let max = r.max(g).max(b).max(a);
                    for (sum, difference) in stats.sums.iter_mut().zip(difference) {
                        *sum += u64::from(difference);
                    }
                    stats.pixels += 1;
                    stats.within_8 += u64::from(max <= 8);
                    stats.within_limit += u64::from(max <= tolerance.channel);
                }
            }
            start = start.max(span.end);
        }
    }
    stats.masked_pixels = u64::from(actual.width) * u64::from(actual.height) - stats.pixels;
    Some(stats)
}

fn mask_spans(mask: &[Rect], y: usize, spans: &mut Vec<Range<usize>>) {
    spans.clear();
    spans.extend(mask.iter().filter_map(|&Rect([x, top, width, height])| {
        (top as usize..top.saturating_add(height) as usize)
            .contains(&y)
            .then_some(x as usize..x.saturating_add(width) as usize)
    }));
    spans.sort_unstable_by_key(|s| s.start);
}

fn difference(
    expected: &RgbaImage,
    actual: &RgbaImage,
    mask: &[Rect],
    world: Option<WorldBounds<'_>>,
) -> RgbaImage {
    let mut rgba = Vec::with_capacity(actual.rgba.len());
    let mut rows = expected.rgba.chunks_exact(expected.width as usize * 4);
    let mut spans = Vec::new();
    for (y, row) in actual.rgba.chunks_exact(actual.width as usize * 4).enumerate() {
        mask_spans(mask, y, &mut spans);
        let world = world.and_then(|world| world.row(y, actual.width as usize * 4));
        let mut spans = spans.iter().peekable();
        let reference = rows.next().map_or(&[][..], |row| row.as_chunks::<4>().0);
        for (x, &observed) in row.as_chunks::<4>().0.iter().enumerate() {
            while spans.peek().is_some_and(|span| span.end <= x) {
                spans.next();
            }
            if spans.peek().is_some_and(|span| span.contains(&x)) {
                rgba.extend([128, 128, 128, 255]);
            } else if let Some(&reference) = reference.get(x) {
                let pixel = pixel_difference(x, reference, observed, world.as_ref())
                    .map_or([128, 128, 128, 255], |[r, g, b, a]| {
                        [r.max(a), g.max(a), b.max(a), 255]
                    });
                rgba.extend(pixel);
            } else {
                rgba.extend([255, 0, 255, 255]);
            }
        }
    }
    RgbaImage { rgba, ..*actual }
}

/// Writes the reference, rendered frame and masked difference for a failed comparison.
pub fn write_artifacts(
    dir: &Path,
    source: &Path,
    expected: &RgbaImage,
    actual: &RgbaImage,
    mask: &[Rect],
) -> Result<()> {
    write_ui_artifacts(dir, source, expected, actual, mask, None)
}

pub fn write_ui_artifacts(
    dir: &Path,
    source: &Path,
    expected: &RgbaImage,
    actual: &RgbaImage,
    mask: &[Rect],
    world: Option<WorldBounds<'_>>,
) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::copy(source, dir.join("expected.png"))?;
    write_png(&dir.join("actual.png"), actual)?;
    write_png(
        &dir.join("difference.png"),
        &difference(expected, actual, mask, world),
    )?;
    if let Some(world) = world {
        write_png(&dir.join("ui-black.png"), world.black)?;
        write_png(&dir.join("ui-white.png"), world.white)?;
    }
    Ok(())
}

/// Reads a reference PNG. The flag says whether it has an alpha channel: a capture without one
/// (REF-011's 24-bit screenshots) is compared on RGB only.
pub fn read_png(path: &Path) -> Result<(RgbaImage, bool)> {
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path)?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let (width, height) = reader.info().size();
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return Err("reference PNG dimensions must be in 1..=16384".into());
    }
    let mut buffer = vec![0; reader.output_buffer_size().ok_or("reference PNG is too large")?];
    let info = reader.next_frame(&mut buffer)?;
    if info.buffer_size() > buffer.len() {
        return Err("invalid decoded PNG size".into());
    }
    buffer.truncate(info.buffer_size());
    let has_alpha = matches!(
        info.color_type,
        png::ColorType::Rgba | png::ColorType::GrayscaleAlpha
    );
    let rgba = match info.color_type {
        png::ColorType::Rgba => buffer,
        png::ColorType::Rgb => buffer
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buffer
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[v, a]| [v, v, v, a])
            .collect(),
        png::ColorType::Grayscale => buffer.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        png::ColorType::Indexed => return Err("reference PNG palette could not be expanded".into()),
    };
    Ok((RgbaImage { width, height, rgba }, has_alpha))
}

/// Sets every alpha to opaque, for comparing with a reference that has no alpha channel.
pub fn drop_alpha(image: &mut RgbaImage) {
    for [_, _, _, alpha] in image.rgba.as_chunks_mut::<4>().0 {
        *alpha = 255;
    }
}

pub fn write_png(path: &Path, image: &RgbaImage) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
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

    #[test]
    fn tst_010_threshold_edges_and_overrides() {
        let expected = RgbaImage {
            width: 100,
            height: 1,
            rgba: [0, 0, 0, 255].repeat(100),
        };
        let mut actual = expected.clone();
        actual.rgba[0] = 192;
        actual.rgba[4] = 8;
        let default = Tolerance::default();
        let stats = compare(&expected, &actual, &[], &default).unwrap();
        let metrics = stats.metrics().unwrap();
        assert_eq!(metrics.share_within_8, 0.99);
        assert_eq!(metrics.mean_absolute_difference, [2.0, 0.0, 0.0, 0.0]);
        assert!(stats.matches(&default));

        actual.rgba[0] = 193;
        assert!(
            !compare(&expected, &actual, &[], &default)
                .unwrap()
                .matches(&default)
        );
        actual.rgba[0] = 9;
        actual.rgba[4] = 9;
        assert!(
            !compare(&expected, &actual, &[], &default)
                .unwrap()
                .matches(&default)
        );
        let looser = Tolerance {
            within: 1.0,
            channel: 9,
            mean: 0.18,
            ..Tolerance::default()
        };
        let stats = compare(&expected, &actual, &[], &looser).unwrap();
        assert!(stats.matches(&looser));
        assert_eq!(stats.metrics().unwrap().share_within_8, 0.98);
    }

    #[test]
    fn tst_010_masks_exclude_overlaps_and_alpha_counts() {
        let expected = RgbaImage {
            width: 4,
            height: 2,
            rgba: [0, 0, 0, 255].repeat(8),
        };
        let mut actual = expected.clone();
        actual.rgba[2] = 19;
        actual.rgba[7] = 0;
        actual.rgba[31] = 253;
        let tolerance = Tolerance::default();
        let masks = [Rect([0, 0, 2, 1]), Rect([1, 0, 2, 1])];
        let stats = compare(&expected, &actual, &masks, &tolerance).unwrap();
        assert!(stats.matches(&tolerance));
        let metrics = stats.metrics().unwrap();
        assert_eq!(metrics.pixels, 5);
        assert_eq!(metrics.masked_pixels, 3);
        assert_eq!(metrics.mean_absolute_difference, [0.0, 0.0, 0.0, 0.4]);
        assert_eq!(
            &difference(&expected, &actual, &masks, None).rgba[..4],
            &[128, 128, 128, 255]
        );
        assert!(
            !compare(&expected, &actual, &[Rect([0, 0, 4, 2])], &tolerance)
                .unwrap()
                .matches(&tolerance)
        );
    }
}

/// TST-012 uses the union of the text regions for the area cap and the strict comparison.
#[derive(Debug, Serialize)]
pub struct TextRegion {
    pub rect: [u32; 4],
    pub reason: &'static str,
    pub metrics: Option<Metrics>,
    pub passed: bool,
}

#[derive(Debug, Serialize)]
pub struct UiComparison {
    pub metrics: Option<Metrics>,
    pub strict: Option<Metrics>,
    pub text: Vec<TextRegion>,
    pub failure: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_mask: Option<WorldMask>,
}

#[derive(Debug, Serialize)]
pub struct WorldMask {
    pub pixels: u64,
    pub reason: &'static str,
}

impl UiComparison {
    #[must_use]
    pub fn passed(&self) -> bool {
        self.metrics.is_some() && self.failure.is_none()
    }

    /// Order alignment and appearance candidates by outcome, then mean pixel error.
    pub fn score(&self) -> (u8, f64) {
        self.metrics.as_ref().map_or((2, 0.0), |metrics| {
            (
                u8::from(!self.passed()),
                metrics.mean_absolute_difference.iter().sum::<f64>(),
            )
        })
    }
}

pub fn compare_ui(
    expected: &RgbaImage,
    actual: &RgbaImage,
    masks: &[Rect],
    text: &[Rect],
    tolerance: &Tolerance,
    cap_exception: bool,
    world: Option<WorldBounds<'_>>,
) -> Option<UiComparison> {
    if text.iter().any(|&Rect([x, y, w, h])| {
        x.saturating_add(w) > expected.width || y.saturating_add(h) > expected.height
    }) {
        return None;
    }
    let stats = compare_pixels(expected, actual, masks, tolerance, world)?;
    let mut text_mask = masks.to_vec();
    text_mask.extend_from_slice(text);
    let strict = compare_pixels(expected, actual, &text_mask, tolerance, world)?;
    let mut failure = None;
    if !cap_exception && (stats.pixels - strict.pixels) * 5 > stats.pixels {
        failure = Some("font tolerance over cap");
    } else if strict.pixels != 0 && !strict.matches(tolerance) {
        failure = Some("image tolerance exceeded");
    }

    const FONT_REASON: &str = "text in a substitute font (STR-020, REF-003)";
    let font = Tolerance {
        channel: 8,
        within: 0.85,
        mean: 10.0,
        reason: FONT_REASON.into(),
    };
    let mut regions = Vec::new();
    let mut region_mask = masks.to_vec();
    for &Rect([x, y, w, h]) in text {
        region_mask.truncate(masks.len());
        region_mask.extend([
            Rect([0, 0, expected.width, y]),
            Rect([0, y + h, expected.width, expected.height - y - h]),
            Rect([0, y, x, h]),
            Rect([x + w, y, expected.width - x - w, h]),
        ]);
        let stats = compare_pixels(expected, actual, &region_mask, &font, world)?;
        let passed = stats.pixels == 0 || stats.matches(&font);
        if !passed && failure.is_none() {
            failure = Some("font tolerance exceeded");
        }
        regions.push(TextRegion {
            rect: [x, y, w, h],
            reason: FONT_REASON,
            metrics: stats.metrics(),
            passed,
        });
    }
    Some(UiComparison {
        metrics: stats.metrics(),
        strict: strict.metrics(),
        text: regions,
        failure,
        world_mask: (stats.world_pixels != 0).then_some(WorldMask {
            pixels: stats.world_pixels,
            reason: "world behind the UI",
        }),
    })
}

/// Counts pixels whose widest channel range across the runs exceeds the threshold.
pub fn variation_masks(images: &[&RgbaImage], vary: &super::front::Vary, channel: u8) -> Vec<Rect> {
    let Some(first) = images.first() else {
        return Vec::new();
    };
    let tile = vary.tile;
    if tile == 0
        || images.iter().any(|image| {
            (image.width, image.height, image.rgba.len()) != (first.width, first.height, first.rgba.len())
        })
    {
        return Vec::new();
    }
    let mut masks = Vec::new();
    for y in (0..first.height).step_by(tile as usize) {
        for x in (0..first.width).step_by(tile as usize) {
            let w = tile.min(first.width - x);
            let h = tile.min(first.height - y);
            let mut changed = 0;
            'tile: for row in y..y + h {
                for col in x..x + w {
                    let start = (row as usize * first.width as usize + col as usize) * 4;
                    let mut lo = [255; 4];
                    let mut hi = [0; 4];
                    for sample in images.iter().filter_map(|image| image.rgba.get(start..start + 4)) {
                        for ((low, high), &value) in lo.iter_mut().zip(&mut hi).zip(sample) {
                            *low = (*low).min(value);
                            *high = (*high).max(value);
                        }
                    }
                    if lo
                        .into_iter()
                        .zip(hi)
                        .any(|(low, high)| high.saturating_sub(low) > channel)
                    {
                        changed += 1;
                        if changed >= vary.pixels {
                            masks.push(Rect([x, y, w, h]));
                            break 'tile;
                        }
                    }
                }
            }
        }
    }
    masks
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    fn frame(width: u32, height: u32, pixels: impl Fn(u32, u32) -> u8) -> RgbaImage {
        RgbaImage {
            width,
            height,
            rgba: (0..height)
                .flat_map(|y| {
                    let pixels = &pixels;
                    (0..width).flat_map(move |x| [pixels(x, y), 0, 0, 255])
                })
                .collect(),
        }
    }

    #[test]
    fn tst_012_text_threshold_and_union_cap() {
        let reference = frame(100, 1, |_, _| 0);
        let observed = frame(100, 1, |x, _| if x < 2 { 30 } else { 0 });
        let font = [Rect([0, 0, 15, 1]), Rect([0, 0, 15, 1])];
        let tolerance = Tolerance::default();
        let report = compare_ui(&reference, &observed, &[], &font, &tolerance, false, None).unwrap();
        assert!(report.passed());
        assert_eq!(report.strict.unwrap().pixels, 85);
        assert_eq!(report.text.len(), 2);
        assert_eq!(
            report.text[0].reason,
            "text in a substitute font (STR-020, REF-003)"
        );
        assert!(
            !compare_ui(&reference, &observed, &[], &[], &tolerance, false, None)
                .unwrap()
                .passed()
        );
        let report = compare_ui(
            &reference,
            &observed,
            &[],
            &[Rect([0, 0, 21, 1])],
            &tolerance,
            false,
            None,
        )
        .unwrap();
        assert_eq!(report.failure, Some("font tolerance over cap"));
        let report = compare_ui(
            &reference,
            &observed,
            &[Rect([0, 0, 100, 1])],
            &font,
            &tolerance,
            false,
            None,
        )
        .unwrap();
        assert!(report.metrics.is_none() && report.failure.is_none());
    }

    #[test]
    fn tst_013_interval_distance_respects_authored_masks_and_text_thresholds() {
        let expected = frame(10, 1, |x, _| match x {
            0 => 9,  // Pure world.
            1 => 30, // Authored mask.
            2 => 25, // Within the interval.
            3 => 44, // Above the interval by 4.
            4 => 19, // Below the interval by 1.
            5 => 13, // Opaque UI, ordinary difference of 1.
            6 => 62, // Opaque region, compare with normal render.
            _ => 20,
        });
        let actual = frame(10, 1, |_, _| 60);
        let black = frame(10, 1, |x, _| match x {
            0 | 1 | 6 => 0,
            5 => 12,
            _ => 20,
        });
        let mut white = frame(10, 1, |x, _| match x {
            0 | 1 | 6 => 255,
            5 => 12,
            _ => 40,
        });
        for x in [0, 1, 6] {
            white.rgba[x * 4 + 1..x * 4 + 3].fill(255);
        }
        let world = WorldBounds {
            black: &black,
            white: &white,
            opaque: &[Rect([6, 0, 1, 1])],
        };
        let masks = [Rect([1, 0, 1, 1])];
        let tolerance = Tolerance::default();
        let report = compare_ui(
            &expected,
            &actual,
            &masks,
            &[Rect([3, 0, 1, 1])],
            &tolerance,
            false,
            Some(world),
        )
        .unwrap();
        assert!(report.passed());
        assert_eq!(
            report.metrics.unwrap().mean_absolute_difference,
            [1.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(report.world_mask.unwrap().pixels, 1);
        let text = report.text.first().unwrap().metrics.as_ref().unwrap();
        assert_eq!(text.mean_absolute_difference, [4.0, 0.0, 0.0, 0.0]);
        let diagnostic = difference(&expected, &actual, &masks, Some(world));
        assert_eq!(
            diagnostic.rgba.as_chunks::<4>().0,
            [
                [128, 128, 128, 255],
                [128, 128, 128, 255],
                [0, 0, 0, 255],
                [4, 0, 0, 255],
                [1, 0, 0, 255],
                [1, 0, 0, 255],
                [2, 0, 0, 255],
                [0, 0, 0, 255],
                [0, 0, 0, 255],
                [0, 0, 0, 255],
            ]
        );
    }

    #[test]
    fn ref_019_counts_any_pair_once_per_pixel_including_partial_tiles() {
        let base = frame(5, 1, |_, _| 8);
        let low = frame(5, 1, |x, _| if x >= 3 { 2 } else { 8 });
        let high = frame(5, 1, |x, _| if x >= 3 { 13 } else { 8 });
        let vary = super::super::front::Vary {
            runs: 3,
            tile: 3,
            pixels: 2,
            why: "fixture".into(),
        };
        let rects = variation_masks(&[&base, &low, &high], &vary, 8);
        assert_eq!(
            rects.into_iter().map(|rect| rect.0).collect::<Vec<_>>(),
            [[3, 0, 2, 1]]
        );
    }

    // TST-011: a failed comparison writes the expected, actual and difference images next to its report.
    #[test]
    fn tst_011_failed_comparison_writes_expected_actual_and_difference_images() {
        let root = tempfile::tempdir().unwrap();
        let expected = RgbaImage {
            width: 2,
            height: 1,
            rgba: [0, 0, 0, 255].repeat(2),
        };
        let mut actual = expected.clone();
        actual.rgba[0] = 200;
        let source = root.path().join("reference.png");
        write_png(&source, &expected).unwrap();
        let report = root.path().join("report/frame");
        write_artifacts(&report, &source, &expected, &actual, &[Rect([1, 0, 1, 1])]).unwrap();
        assert_eq!(
            read_png(&report.join("expected.png")).unwrap().0.rgba,
            expected.rgba
        );
        assert_eq!(read_png(&report.join("actual.png")).unwrap().0.rgba, actual.rgba);
        let (difference, _) = read_png(&report.join("difference.png")).unwrap();
        assert_eq!(difference.rgba, [200, 0, 0, 255, 128, 128, 128, 255]);
    }

    // REF-011: a 24-bit screenshot PNG reads as opaque RGBA and says it has no alpha channel.
    #[test]
    fn ref_011_rgb_screenshots_read_without_alpha() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("image.png");
        let mut encoder = png::Encoder::new(BufWriter::new(File::create(&path).unwrap()), 2, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[10, 20, 30, 40, 50, 60]).unwrap();
        writer.finish().unwrap();
        let (image, has_alpha) = read_png(&path).unwrap();
        assert!(!has_alpha);
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.rgba, [10, 20, 30, 255, 40, 50, 60, 255]);

        let rgba = root.path().join("rgba.png");
        write_png(&rgba, &image).unwrap();
        assert!(read_png(&rgba).unwrap().1);
    }
}
