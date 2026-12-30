//! Score live frames using REF-010 tolerances and REF-014 alignment.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use cs_engine::{
    assets::Result,
    capture::{
        front::{At, Event, Loading, State},
        images,
        model::{MAX_CAPTURE_BYTES, MAX_TICKS, Tolerance},
    },
};
use cs_render::{
    RgbaImage,
    passes::categories::{CategoryImage, WorldCategory},
};
use serde::{Deserialize, Serialize};

use super::model::{self, Checkpoint, Frame, Kind, Recording};
use crate::capture::render::{DrawnWindow, DrawnWindows};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Window {
    pub name: String,
    pub rect: [i32; 4],
}

#[derive(Clone, Serialize)]
struct Score {
    pixels: u64,
    within: f64,
    mean: [f64; 4],
    score: f64,
    passed: bool,
    /// REF-034 (Q-1771): for a window region, whether the run has its windows open; `false` for a window the
    /// recorded frame shows and the run does not, whose rectangle (where the list gives one) is scored like any
    /// other region's.
    #[serde(skip_serializing_if = "Option::is_none")]
    open: Option<bool>,
    /// REF-034 (Q-1980): why the region fails whatever its pixels: [`WINDOW_NOT_OPEN`] for a window the recorded
    /// frame shows that the run does not have open.
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<&'static str>,
    /// Q-2035: for a category with its own `tolerance.regions` override, the thresholds its `passed` was decided
    /// under, with the override's reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    tolerance: Option<Tolerance>,
    /// Q-2035 (TST-010, as TST-012's "the rest of the frame"): for a frame of a capture with `tolerance.regions`,
    /// the pixels outside the categories and window regions that have their own override, scored under the
    /// capture's tolerance; the frame's `passed` is theirs, each overridden region passing or failing on its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    rest: Option<Box<Score>>,
    /// Q-2044: for a window region, the frame pixels inside its window's rectangle; `pixels` are only those its
    /// window drew and no window in front of it drew over.
    #[serde(skip_serializing_if = "Option::is_none")]
    rect_pixels: Option<u64>,
    /// Q-2044: for a window region whose window the run drew, the pixels of its rectangle no window drew, which are
    /// the world's and scored with its categories.
    #[serde(skip_serializing_if = "Option::is_none")]
    world_pixels: Option<u64>,
    /// REF-034 (#67 19825): a failing window region whose failure is the letter edges of the text its window drew
    /// ([`Differences::text_edges`]). It still fails, and is counted apart from the other failures.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    text_edges: bool,
}

/// REF-034 (Q-1980): the failure of a window the recorded frame lists that the run does not have open, with or
/// without a rectangle in the list.
const WINDOW_NOT_OPEN: &str = "WINDOW_NOT_OPEN";

/// REF-034 (#67 19825): the largest score at which a failing window region can be text edges.
const TEXT_EDGE_MAX: f64 = 0.02;

/// REF-034 (#67 19825): how many pixels from a glyph the run drew in its window a letter-edge pixel may lie.
const TEXT_EDGE_PX: i32 = 1;

#[derive(Clone, Default)]
struct Differences {
    pixels: u64,
    within: u64,
    sums: [u64; 4],
    /// REF-034 (#67 19825): of `pixels`, those past the channel threshold within [`TEXT_EDGE_PX`] of a glyph their
    /// window drew, and their summed differences.
    edge_pixels: u64,
    edge_sums: [u64; 4],
}

impl Differences {
    /// Counts one pixel's `difference`, which matches when no channel is past `channel`; `near_text` says whether
    /// it lies within [`TEXT_EDGE_PX`] of a glyph its window drew.
    fn add_pixel(&mut self, difference: [u8; 4], channel: u8, near_text: bool) {
        let matches = difference.iter().all(|&d| d <= channel);
        self.pixels += 1;
        self.within += u64::from(matches);
        for (sum, delta) in self.sums.iter_mut().zip(difference) {
            *sum += u64::from(delta);
        }
        if near_text && !matches {
            self.edge_pixels += 1;
            for (sum, delta) in self.edge_sums.iter_mut().zip(difference) {
                *sum += u64::from(delta);
            }
        }
    }

    /// Adds `other`'s pixels to these.
    fn add(&mut self, other: &Self) {
        self.pixels += other.pixels;
        self.within += other.within;
        self.edge_pixels += other.edge_pixels;
        for (sum, delta) in self.sums.iter_mut().zip(other.sums) {
            *sum += delta;
        }
        for (sum, delta) in self.edge_sums.iter_mut().zip(other.edge_sums) {
            *sum += delta;
        }
    }

    /// REF-034 (#67 19825): whether a window region scored `score` from these pixels under `tolerance` fails on the
    /// letter edges of its window's text alone: it fails, by at most [`TEXT_EDGE_MAX`], every pixel past the channel
    /// threshold lies within [`TEXT_EDGE_PX`] of a glyph its window drew, and the region without those pixels
    /// passes (so a tint over the whole window, inside the channel threshold but past the mean, is no text edge).
    fn text_edges(&self, score: &Score, tolerance: &Tolerance) -> bool {
        let mut sums = self.sums;
        for (sum, edge) in sums.iter_mut().zip(self.edge_sums) {
            *sum -= edge;
        }
        let rest = Self {
            pixels: self.pixels - self.edge_pixels,
            within: self.within,
            sums,
            edge_pixels: 0,
            edge_sums: [0; 4],
        };
        !score.passed
            && score.failure.is_none()
            && score.score <= TEXT_EDGE_MAX
            && self.edge_pixels > 0
            && rest.within == rest.pixels
            && rest.score(tolerance).passed
    }

    fn score(&self, tolerance: &Tolerance) -> Score {
        let pixels = self.pixels.max(1) as f64;
        let within = if self.pixels == 0 {
            1.0
        } else {
            self.within as f64 / pixels
        };
        let mean = self.sums.map(|sum| sum as f64 / pixels);
        let max_mean = mean.into_iter().fold(0.0, f64::max);
        Score {
            pixels: self.pixels,
            within,
            mean,
            score: (1.0 - within).max(max_mean / 255.0),
            passed: within >= tolerance.within && max_mean <= tolerance.mean,
            open: None,
            failure: None,
            tolerance: None,
            rest: None,
            rect_pixels: None,
            world_pixels: None,
            text_edges: false,
        }
    }
}

const WORLD_REGIONS: usize = WorldCategory::ALL.len();

/// The windows a frame is scored by, front to back, each with the pixels the run drew it with where it has them.
struct Stack<'a> {
    windows: &'a [Window],
    /// Q-2044: for each of `windows`, the pixels the run drew it with: a window the run has open, drawn with the
    /// report's window pass. A window without them (one the run does not have open, or one drawn outside the window
    /// stack) holds its whole rectangle.
    drawn: Vec<Option<&'a DrawnWindow>>,
    /// REF-034 (#67 19825): for each of `windows` the run drew, the pixels of its rectangle within [`TEXT_EDGE_PX`]
    /// of a glyph it drew.
    near_text: Vec<Option<NearText>>,
}

/// REF-034 (#67 19825): the frame pixels within [`TEXT_EDGE_PX`] of a window's glyphs, inside its rectangle.
struct NearText {
    /// Left, top, right, bottom of the area `near` covers, in frame pixels.
    area: [usize; 4],
    /// Row-major over `area`.
    near: Vec<bool>,
}

impl NearText {
    /// The pixels of `rect` within [`TEXT_EDGE_PX`] of `glyphs`; `None` for a window that drew no glyph there.
    fn new(
        [window_left, window_top, window_right, window_bottom]: [i32; 4],
        glyphs: &[[i32; 4]],
    ) -> Option<Self> {
        let to = |value: i32| usize::try_from(value.max(0)).unwrap_or_default();
        let grown: Vec<_> = glyphs
            .iter()
            .filter_map(|&[left, top, right, bottom]| {
                let left = to(left.saturating_sub(TEXT_EDGE_PX).max(window_left));
                let top = to(top.saturating_sub(TEXT_EDGE_PX).max(window_top));
                let right = to(right.saturating_add(TEXT_EDGE_PX).min(window_right));
                let bottom = to(bottom.saturating_add(TEXT_EDGE_PX).min(window_bottom));
                (left < right && top < bottom).then_some([left, top, right, bottom])
            })
            .collect();
        let area = grown
            .iter()
            .copied()
            .reduce(|[l, t, r, b], [left, top, right, bottom]| {
                [l.min(left), t.min(top), r.max(right), b.max(bottom)]
            })?;
        let [area_left, area_top, area_right, area_bottom] = area;
        let width = area_right - area_left;
        let mut near = vec![false; width * (area_bottom - area_top)];
        for [left, top, right, bottom] in grown {
            for y in top..bottom {
                let row = (y - area_top) * width;
                if let Some(span) = near.get_mut(row + left - area_left..row + right - area_left) {
                    span.fill(true);
                }
            }
        }
        Some(Self { area, near })
    }

    fn contains(&self, x: usize, y: usize) -> bool {
        let [left, top, right, bottom] = self.area;
        (left..right).contains(&x)
            && (top..bottom).contains(&y)
            && self
                .near
                .get((y - top) * (right - left) + (x - left))
                .copied()
                .unwrap_or(false)
    }
}

impl<'a> Stack<'a> {
    /// `windows`, of which the first `open` are the run's own, and `drawn`, the pixels the run drew them with.
    fn new(windows: &'a [Window], open: usize, drawn: Option<&'a DrawnWindows>) -> Self {
        let drawn = windows
            .iter()
            .enumerate()
            .map(|(index, window)| {
                drawn
                    .filter(|_| index < open)
                    .and_then(|drawn| drawn.window(&window.name, window.rect))
            })
            .collect::<Vec<_>>();
        let near_text = windows
            .iter()
            .zip(&drawn)
            .map(|(window, drawn)| drawn.and_then(|drawn| NearText::new(window.rect, &drawn.glyphs)))
            .collect();
        Self {
            windows,
            drawn,
            near_text,
        }
    }

    /// REF-034 (#67 19825): whether the frame pixel `(x, y)` lies within [`TEXT_EDGE_PX`] of a glyph window
    /// `index` drew.
    fn near_text(&self, index: usize, x: usize, y: usize) -> bool {
        self.near_text
            .get(index)
            .and_then(Option::as_ref)
            .is_some_and(|near| near.contains(x, y))
    }

    /// The frame columns of window `index`'s rectangle in row `y`, or `None` where the row misses it.
    fn span(&self, index: usize, y: usize, width: usize) -> Option<std::ops::Range<usize>> {
        let [left, top, right, bottom] = self.windows.get(index)?.rect;
        let clip = |x: i32| (x.max(0) as usize).min(width);
        (top..bottom)
            .contains(&(y as i32))
            .then(|| clip(left)..clip(right))
    }
}

/// Each pixel of row `y`'s region: its world category, or the front window that drew it (Q-1978: every pixel has
/// one). Q-2044: a window region holds only the pixels its window drew; where it drew nothing the pixel is the
/// world's, or a window's behind it that drew there.
fn region_labels(y: usize, labels: &mut [usize], categories: Option<&[WorldCategory]>, stack: &Stack<'_>) {
    labels.fill(WorldCategory::Unclassified as usize);
    if let Some(categories) = categories {
        for (label, &category) in labels.iter_mut().zip(categories) {
            *label = category as usize;
        }
    }

    let width = labels.len();
    // The window stack is front to back. Paint the back windows first.
    for index in (0..stack.windows.len()).rev() {
        let Some(columns) = stack.span(index, y, width) else {
            continue;
        };
        let Some(span) = labels.get_mut(columns.clone()) else {
            continue;
        };
        match stack.drawn.get(index).copied().flatten() {
            Some(drawn) => {
                for (x, label) in columns.zip(span) {
                    if drawn.drew(x, y) {
                        *label = WORLD_REGIONS + index;
                    }
                }
            }
            None => span.fill(WORLD_REGIONS + index),
        }
    }
}

fn category_row(categories: Option<&CategoryImage>, width: usize, y: usize) -> Option<&[WorldCategory]> {
    categories?.pixels.get(y * width..(y + 1) * width)
}

fn window_region(window: &Window) -> String {
    if WorldCategory::ALL
        .iter()
        .any(|category| category.name() == window.name)
    {
        format!("ui/{}", window.name)
    } else {
        window.name.clone()
    }
}

/// Scores every pixel of the frame (Q-1978), per world category and window. `windows` are the run's open windows,
/// front to back, followed by the windows the recorded frame shows that the run does not have open, whose regions are
/// reported as not open and fail as [`WINDOW_NOT_OPEN`] (REF-034, Q-1771, Q-1980); `open` is how many of them the
/// run has open. Q-2044: an open window's region holds the pixels it drew (`drawn`), the rest of its rectangle
/// scored with the world's categories or the window behind. A world category or window region with its own
/// `tolerance.regions` override is scored under it on its pixels alone, and the frame passes on the rest of its
/// pixels (Q-2035, Q-2044).
fn score(
    reference: &RgbaImage,
    actual: &RgbaImage,
    categories: Option<&CategoryImage>,
    windows: &[Window],
    open: usize,
    drawn: Option<&DrawnWindows>,
    tolerance: &Tolerance,
) -> Result<(Score, BTreeMap<String, Score>)> {
    let (width, height) = (reference.width as usize, reference.height as usize);
    if width == 0
        || (actual.width, actual.height) != (reference.width, reference.height)
        || Some(reference.rgba.len()) != width.checked_mul(height).and_then(|pixels| pixels.checked_mul(4))
        || actual.rgba.len() != reference.rgba.len()
    {
        return Err("session comparison images have different sizes".into());
    }
    if categories.is_some_and(|categories| {
        (categories.size.width, categories.size.height) != (reference.width, reference.height)
            || categories.pixels.len() != reference.rgba.len() / 4
    }) {
        return Err("session category image has a different size from the comparison images".into());
    }
    let stack = Stack::new(windows, open, drawn);
    let mut areas = vec![Differences::default(); WORLD_REGIONS + windows.len()];
    // Q-2044: each window's rectangle, and the part of it that is the world's.
    let mut rects = vec![(0_u64, 0_u64); windows.len()];
    // Q-2035, Q-2044: each world category's and window region's own override; regions without one keep the
    // capture's tolerance.
    let overrides: Vec<_> = WorldCategory::ALL
        .iter()
        .map(|category| tolerance.region(category.name()))
        .chain(
            windows
                .iter()
                .map(|window| tolerance.region(&window_region(window))),
        )
        .collect();
    let channels: Vec<_> = overrides
        .iter()
        .map(|region| region.as_ref().unwrap_or(tolerance).channel)
        .collect();
    let mut total = Differences::default();
    let mut rest = Differences::default();
    let mut labels = vec![0; width];
    for (y, (reference, actual)) in reference
        .rgba
        .chunks_exact(width * 4)
        .zip(actual.rgba.chunks_exact(width * 4))
        .enumerate()
    {
        region_labels(y, &mut labels, category_row(categories, width, y), &stack);
        for (index, (rect, world)) in rects.iter_mut().enumerate() {
            if let Some(span) = stack
                .span(index, y, width)
                .and_then(|columns| labels.get(columns))
            {
                *rect += span.len() as u64;
                *world += span.iter().filter(|&&label| label < WORLD_REGIONS).count() as u64;
            }
        }
        for (x, ((&a, &b), &region)) in reference
            .as_chunks::<4>()
            .0
            .iter()
            .zip(actual.as_chunks::<4>().0)
            .zip(&labels)
            .enumerate()
        {
            let ([ar, ag, ab, aa], [br, bg, bb, ba]) = (a, b);
            let difference = [ar.abs_diff(br), ag.abs_diff(bg), ab.abs_diff(bb), aa.abs_diff(ba)];
            // #67 19825: the same pixels past the threshold as `within`, marked where they are letter edges.
            let near_text = region
                .checked_sub(WORLD_REGIONS)
                .is_some_and(|index| stack.near_text(index, x, y));
            if let (Some(area), Some(&channel)) = (areas.get_mut(region), channels.get(region)) {
                area.add_pixel(difference, channel, near_text);
            }
            total.add_pixel(difference, tolerance.channel, near_text);
            if overrides.get(region).is_none_or(Option::is_none) {
                rest.add_pixel(difference, tolerance.channel, near_text);
            }
        }
    }
    // #67 19825: a frame whose total fails on the letter edges of the windows' text alone is marked as a region
    // is.
    let mut total_score = total.score(tolerance);
    total_score.text_edges = total.text_edges(&total_score, tolerance);
    if !tolerance.regions.is_empty() {
        let mut rest_score = rest.score(tolerance);
        rest_score.text_edges = rest.text_edges(&rest_score, tolerance);
        total_score.passed = rest_score.passed;
        total_score.text_edges = rest_score.text_edges;
        total_score.rest = Some(Box::new(rest_score));
    }
    let total = total_score;
    let mut regions = BTreeMap::<String, Region>::new();
    let names = WorldCategory::ALL
        .map(|category| (category.name().to_owned(), None, None))
        .into_iter()
        .chain(windows.iter().enumerate().map(|(index, window)| {
            let (rect, world) = rects.get(index).copied().unwrap_or_default();
            let world = stack.drawn.get(index).copied().flatten().map(|_| world);
            (window_region(window), Some(index < open), Some((rect, world)))
        }));
    for (((name, open, pixels), area), own) in names.zip(areas).zip(overrides) {
        // A window the run does not have open keeps its region, even with no pixel in the frame; Q-2044: so does an
        // open window the run drew whose rectangle is in the frame, though it drew none of its pixels.
        let in_frame = pixels.is_some_and(|(rect, world)| rect > 0 && world.is_some());
        if area.pixels == 0 && open != Some(false) && !in_frame {
            continue;
        }
        let region = regions.entry(name).or_insert_with(|| Region {
            open,
            own,
            ..Region::default()
        });
        region.differences.add(&area);
        if let Some((rect, world)) = pixels {
            *region.rect.get_or_insert(0) += rect;
            if let Some(world) = world {
                *region.world.get_or_insert(0) += world;
            }
        }
    }
    Ok((
        total,
        regions
            .into_iter()
            .map(|(name, region)| {
                let Region {
                    differences,
                    open,
                    own,
                    rect,
                    world,
                } = region;
                let thresholds = own.as_ref().unwrap_or(tolerance);
                let mut score = differences.score(thresholds);
                // Q-1980: a listed window the run does not have open fails, whatever its pixels.
                if open == Some(false) {
                    score.passed = false;
                    score.failure = Some(WINDOW_NOT_OPEN);
                }
                // #67 19825: only a window region the run has open can fail on its text's letter edges.
                score.text_edges = open == Some(true) && differences.text_edges(&score, thresholds);
                score.open = open;
                score.tolerance = own;
                score.rect_pixels = rect;
                score.world_pixels = world;
                (name, score)
            })
            .collect(),
    ))
}

/// One region's pixels across the frame, by name: a world category, or the windows of that name.
#[derive(Default)]
struct Region {
    differences: Differences,
    open: Option<bool>,
    own: Option<Tolerance>,
    rect: Option<u64>,
    world: Option<u64>,
}

/// Writes `categories.png`, each pixel coloured by its region as [`score`] counts it (Q-2044: a window's colour only
/// where it drew).
fn write_categories(
    out: &Path,
    image: &RgbaImage,
    categories: Option<&CategoryImage>,
    stack: &Stack<'_>,
) -> Result<()> {
    let width = image.width as usize;
    let palette = WorldCategory::ALL.map(WorldCategory::colour);
    let mut rgba = Vec::with_capacity(image.rgba.len());
    let mut labels = vec![0; width];
    for y in 0..image.height as usize {
        region_labels(y, &mut labels, category_row(categories, width, y), stack);
        for &label in &labels {
            rgba.extend_from_slice(
                &palette
                    .get(label)
                    .copied()
                    .unwrap_or(WorldCategory::Unclassified.colour()),
            );
        }
    }
    images::write_png(
        &out.join("categories.png"),
        &RgbaImage {
            width: image.width,
            height: image.height,
            rgba,
        },
    )
}

#[derive(Serialize)]
struct Compared {
    file: String,
    stock_time: f64,
    run_time: f64,
    windows: Vec<Window>,
    /// REF-034 (Q-1771, Q-1980): the windows the recorded frame shows that the run does not have open; each fails
    /// its region as [`WINDOW_NOT_OPEN`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    closed: Vec<Window>,
    artifacts: String,
    total: Score,
    regions: BTreeMap<String, Score>,
}

/// The run's frame at a tick and what the replay drew beside it.
#[derive(Clone, Copy)]
pub(super) struct Run<'a> {
    pub image: &'a RgbaImage,
    pub categories: Option<&'a CategoryImage>,
    pub windows: &'a [Window],
    /// Q-2044: the pixels each of `windows` drew.
    pub drawn: Option<&'a DrawnWindows>,
}

struct Candidate {
    compared: Compared,
    image: RgbaImage,
    categories: Option<CategoryImage>,
    drawn: Option<DrawnWindows>,
}

impl Candidate {
    fn rank(&self) -> (usize, f64) {
        let c = &self.compared;
        let failed = c.regions.values().filter(|score| !score.passed).count() + usize::from(!c.total.passed);
        (failed, c.total.score)
    }
}

struct Sample<'a> {
    checkpoint: usize,
    frame: &'a Frame,
    align: Option<&'a At>,
    range: Option<RangeInclusive<u64>>,
    reference: Option<(RgbaImage, bool)>,
    best: Option<Candidate>,
    /// REF-033 (Q-1746): the `arrive` step whose run arrival this frame's time counts from.
    anchor: Option<usize>,
    /// REF-034 (Q-1746): the `arrive` step a motion frame before it waits for; it is compared with the run's last
    /// frame before its own arrival.
    waiting: Option<usize>,
    /// REF-033 (Q-2574): the `arrive` step whose `loading` this motion frame comes before: it is compared with the
    /// run's frame at its own time on the clock before that arrival, or, when the run has arrived by then, with the
    /// run's last frame before its arrival.
    early: Option<usize>,
}

/// The run's last frame while it waits for an arrival a motion checkpoint spans (Q-1746).
struct Held {
    tick: u64,
    image: RgbaImage,
    categories: Option<CategoryImage>,
    windows: Vec<Window>,
    drawn: Option<DrawnWindows>,
}

/// REF-034 (Q-1746): the recorded frames of a motion checkpoint that show the wait for an arrival.
#[derive(Serialize)]
struct Waiting {
    recorded_from: f64,
    recorded_to: f64,
    run_time: f64,
    note: String,
}

#[derive(Clone, Serialize)]
struct Step<'a> {
    index: usize,
    t: f64,
    #[serde(flatten)]
    action: &'a model::Action,
}

#[derive(Serialize)]
struct CheckpointReport<'a> {
    name: &'a str,
    kind: &'static str,
    draw_rate: f64,
    step: Option<Step<'a>>,
    frames: Vec<Compared>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    skipped_frames: BTreeMap<String, String>,
    status: &'static str,
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<Waiting>,
    /// REF-014 (Q-1920): the loading state the checkpoint's frame is compared held at.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "model::serialize_state"
    )]
    state: Option<State>,
    /// REF-034 (#67 19825): the checkpoint's failing regions marked as text edges (each region's worst frame).
    text_edge_regions: usize,
}

#[derive(Serialize)]
struct Ranked<'a> {
    checkpoint: &'a str,
    region: String,
    frame: String,
    step: Option<Step<'a>>,
    #[serde(flatten)]
    score: Score,
}

/// REF-034 (#67 19825): whether `score` is a worse frame for its region than `than`: a failure ahead of a pass, a
/// failure that is not text edges ahead of one that is (so a real fault in the region stands out), then the
/// larger score.
fn worse(score: &Score, than: &Score) -> bool {
    let rank = |score: &Score| (!score.passed, !score.text_edges);
    rank(score)
        .cmp(&rank(than))
        .then(score.score.total_cmp(&than.score))
        .is_gt()
}

/// What a finished session report found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Outcome {
    pub passed: bool,
    /// REF-034 (#67 19825): the failing regions marked as text edges, one per checkpoint and region.
    pub text_edge_regions: usize,
    /// REF-034 (#67 19825): for a failing report whose every failure is a text-edge region, those regions' names;
    /// empty otherwise.
    pub only_text_edges: Vec<String>,
}

fn rank(entries: &mut [Ranked<'_>]) {
    entries.sort_by(|a, b| {
        b.score
            .score
            .total_cmp(&a.score.score)
            .then_with(|| a.checkpoint.cmp(b.checkpoint))
            .then_with(|| a.region.cmp(&b.region))
    });
}

pub(super) struct Report<'a> {
    recording: &'a Recording,
    out: PathBuf,
    rate: f64,
    tolerance: Tolerance,
    samples: Vec<Sample<'a>>,
    pending: BTreeSet<usize>,
    due: BTreeMap<u64, Vec<usize>>,
    active: BTreeSet<usize>,
    motion: Vec<(RangeInclusive<u64>, &'a str)>,
    checkpoints: Vec<CheckpointReport<'a>>,
    steps: BTreeMap<usize, u64>,
    events: BTreeMap<Event, u64>,
    /// The `arrive` steps (REF-030), and the run's arrival tick for each reached.
    arrives: Vec<usize>,
    arrivals: BTreeMap<usize, u64>,
    /// The `arrive` steps motion checkpoints span, with each checkpoint.
    spans: BTreeSet<(usize, usize)>,
    held: Option<Held>,
    /// Q-1769: the windows each recorded frame shows, by frame file, when the recording lists them.
    recorded_windows: Option<BTreeMap<String, Vec<Window>>>,
    /// Q-1771: the windows every frame shows, from `capture.toml`'s `windows`, for frames `recording.json` does not
    /// list. The list names windows only, so each rectangle is empty; a listed window the run does not have open
    /// fails as [`WINDOW_NOT_OPEN`] on its name alone, as a closed `recording.json` window does (Q-1980).
    capture_windows: Option<Vec<Window>>,
}

/// Q-2044 (specs/61 `tolerance`): a session capture's `tolerance.regions` key that is not a world category names a
/// window region, so it must be a window `is_window` (the run's window registry) knows; refused before the run.
pub(super) fn check_window_tolerances(recording: &Recording, is_window: impl Fn(&str) -> bool) -> Result<()> {
    if let Some(tolerance) = &recording.manifest.tolerance {
        tolerance
            .validate_with_windows(is_window)
            .map_err(|error| format!("invalid session tolerance: {error}"))?;
    }
    Ok(())
}

/// The per-frame window list a recording made by `--record` keeps beside its frames.
const RECORDED_WINDOWS: &str = "recording.json";

/// Q-1769 (REF-034): the windows each frame of a recording shows, from its [`RECORDED_WINDOWS`] file, or `None` for
/// a recording without one.
fn recorded_windows(folder: &Path) -> Result<Option<BTreeMap<String, Vec<Window>>>> {
    #[derive(Deserialize)]
    struct Listed {
        windows: BTreeMap<String, Vec<Window>>,
    }
    let path = folder.join(RECORDED_WINDOWS);
    if !path.is_file() {
        return Ok(None);
    }
    let limit = 64 * MAX_CAPTURE_BYTES;
    let mut bytes = Vec::new();
    File::open(&path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(format!("{} exceeds {} MiB", path.display(), limit >> 20).into());
    }
    let listed: Listed =
        serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Some(listed.windows))
}

impl<'a> Report<'a> {
    pub fn new(recording: &'a Recording, out: &Path) -> Result<Self> {
        let rate = recording.manifest.session.rate;
        let mut report = Self {
            recording,
            out: out.to_owned(),
            rate,
            tolerance: recording.manifest.tolerance.clone().unwrap_or_default(),
            samples: vec![],
            pending: BTreeSet::new(),
            due: BTreeMap::new(),
            active: BTreeSet::new(),
            motion: vec![],
            checkpoints: vec![],
            steps: BTreeMap::new(),
            events: BTreeMap::from([(Event::Launch, 0)]),
            arrives: recording
                .steps
                .iter()
                .enumerate()
                .filter(|(_, step)| matches!(step.action, model::Action::Arrive { .. }))
                .map(|(index, _)| index)
                .collect(),
            arrivals: BTreeMap::new(),
            spans: BTreeSet::new(),
            held: None,
            recorded_windows: recorded_windows(&recording.folder)?,
            capture_windows: recording.manifest.windows.as_ref().map(|names| {
                names
                    .iter()
                    .map(|name| Window {
                        name: name.clone(),
                        rect: [0; 4],
                    })
                    .collect()
            }),
        };
        for (index, checkpoint) in recording.checkpoints.iter().enumerate() {
            if checkpoint.kind == Kind::Motion {
                let start = (checkpoint.t * rate - 1e-6).ceil() as u64;
                let end = ((checkpoint.t + checkpoint.settle) * rate + 1e-6).floor() as u64;
                report.motion.push((start..=end, &checkpoint.name));
            }
            report.checkpoints.push(CheckpointReport {
                name: &checkpoint.name,
                kind: checkpoint.kind.name(),
                draw_rate: checkpoint.draw_rate,
                step: checkpoint.cause.and_then(|i| {
                    recording.steps.get(i).map(|step| Step {
                        index: i + 1,
                        t: step.t,
                        action: &step.action,
                    })
                }),
                frames: vec![],
                skipped_frames: BTreeMap::new(),
                status: "pending",
                reason: None,
                waiting: None,
                state: checkpoint.state.map(State::Loading),
                text_edge_regions: 0,
            });
            for frame in model::reference_frames(&recording.frames, checkpoint)? {
                if let Some(milestone) = recording
                    .frame_milestone(&frame.file)
                    .filter(|&milestone| milestone > super::super::timeline::CURRENT_MILESTONE)
                {
                    if let Some(checkpoint) = report.checkpoints.last_mut() {
                        checkpoint
                            .skipped_frames
                            .insert(frame.file.clone(), milestone.to_string());
                    }
                    continue;
                }
                let align = recording.alignment(checkpoint, &frame.file);
                // REF-014: a held state takes the place of a frame's alignment.
                if checkpoint.state.is_some() && align.is_some() {
                    return Err(format!(
                        "checkpoint {:?} holds a loading state, so its frame may not carry an align",
                        checkpoint.name
                    )
                    .into());
                }
                let Clocked {
                    anchor,
                    waiting,
                    early,
                } = if align.is_none_or(|align| align.event == Event::Action) {
                    arrival_clock(recording, checkpoint, frame)
                } else {
                    Clocked::default()
                };
                // The run's frames are held for both: an early frame the run's arrival overtakes is compared with
                // the last one too (Q-2574).
                if let Some(step) = waiting.or(early) {
                    report.spans.insert((step, index));
                }
                report.pending.insert(report.samples.len());
                report.samples.push(Sample {
                    checkpoint: index,
                    frame,
                    align,
                    range: None,
                    reference: None,
                    best: None,
                    anchor,
                    waiting,
                    early,
                });
            }
        }
        Ok(report)
    }

    pub fn action(&mut self, step: usize, tick: u64) {
        self.steps.insert(step, tick);
    }

    pub fn observe(&mut self, screen: &str, windows: &[Window], tick: u64) -> Result<bool> {
        self.events.entry(Event::Screen(screen.into())).or_insert(tick);
        for window in windows {
            self.events
                .entry(Event::Window(window.name.clone()))
                .or_insert(tick);
        }
        let ready: Vec<_> = self
            .pending
            .iter()
            .filter_map(|&id| {
                let sample = self.samples.get(id)?;
                let checkpoint = self.recording.checkpoints.get(sample.checkpoint)?;
                // Q-1746: a frame waiting for an arrival is compared when the run arrives; REF-014: a held loading
                // state, on the run's loading screen ([`Self::hold_loading`]).
                if sample.waiting.is_some() || checkpoint.state.is_some() {
                    return None;
                }
                let origin = match sample.align.map(|align| &align.event) {
                    Some(Event::Action) | None => match (sample.anchor, checkpoint.cause) {
                        (Some(arrive), _) => self.arrivals.get(&arrive).copied(),
                        (None, Some(step)) => self.steps.get(&step).copied(),
                        (None, None) => Some(0),
                    },
                    Some(event) => self.events.get(event).copied(),
                }?;
                Some((id, origin))
            })
            .collect();
        for (id, origin) in ready {
            let sample = self.samples.get_mut(id).ok_or("missing report sample")?;
            let checkpoint = self
                .recording
                .checkpoints
                .get(sample.checkpoint)
                .ok_or("missing report checkpoint")?;
            let cause_time = sample
                .anchor
                .or(checkpoint.cause)
                .and_then(|i| self.recording.steps.get(i))
                .map_or(0.0, |step| step.t);
            let interval = alignment(
                checkpoint,
                sample.frame,
                sample.align,
                origin,
                cause_time,
                self.rate,
            )?;
            if *interval.start() < tick {
                return Err(format!(
                    "checkpoint {:?} alignment starts before its event can be observed",
                    checkpoint.name
                )
                .into());
            }
            self.due.entry(*interval.start()).or_default().push(id);
            sample.range = Some(interval);
            self.pending.remove(&id);
        }
        self.active.extend(self.due.remove(&tick).into_iter().flatten());
        Ok(!self.active.is_empty()
            || self.motion.iter().any(|(range, _)| range.contains(&tick))
            || self.holding())
    }

    /// Whether the run's frames are kept while the replay waits for an arrival a motion checkpoint spans: from that
    /// checkpoint's step on, its last one before the arrival is compared with the frames that wait (Q-1746).
    fn holding(&self) -> bool {
        let Some(&next) = self.arrives.iter().find(|step| !self.arrivals.contains_key(step)) else {
            return false;
        };
        self.spans.iter().any(|&(step, checkpoint)| {
            step == next
                && self
                    .recording
                    .checkpoints
                    .get(checkpoint)
                    .is_some_and(|checkpoint| {
                        checkpoint
                            .cause
                            .is_none_or(|cause| self.steps.contains_key(&cause))
                    })
        })
    }

    /// REF-033 (Q-1746): the run drew its own first world or zone frame for the `arrive` step `step` at `tick`. The
    /// frames timed after the step now count from `tick`; the motion frames that wait for it are compared with the
    /// run's last frame before it (or, when the run drew none while waiting, with this one), and each such checkpoint
    /// notes the span. Q-2574: with the step's `loading`, only the frames from it on wait; a frame before it that
    /// the run has not reached on its own clock by now is compared with that last frame too, and noted.
    pub fn arrive(&mut self, step: usize, tick: u64) -> Result<()> {
        self.arrivals.insert(step, tick);
        let t = self.recording.steps.get(step).map_or(0.0, |step| step.t);
        let held = self.held.take();
        let waiting: Vec<_> = self
            .pending
            .iter()
            .copied()
            .filter(|&id| {
                self.samples
                    .get(id)
                    .is_some_and(|sample| sample.waiting == Some(step))
            })
            .collect();
        let overtaken = self.overtaken(step, tick);
        let mut spans = BTreeMap::<usize, (f64, f64)>::new();
        let mut early = BTreeMap::<usize, (f64, f64)>::new();
        for id in waiting.into_iter().chain(overtaken.iter().copied()) {
            self.pending.remove(&id);
            self.active.remove(&id);
            let sample = self.samples.get_mut(id).ok_or("missing waiting report sample")?;
            let spans = if sample.early == Some(step) {
                &mut early
            } else {
                &mut spans
            };
            let span = spans
                .entry(sample.checkpoint)
                .or_insert((sample.frame.t, sample.frame.t));
            *span = (span.0.min(sample.frame.t), span.1.max(sample.frame.t));
            match &held {
                Some(held) => {
                    // An overtaken frame already compared with run frames before the arrival keeps its best of them.
                    let start = sample
                        .range
                        .as_ref()
                        .map_or(held.tick, |range| (*range.start()).min(held.tick));
                    sample.range = Some(start..=held.tick);
                    self.compare(
                        id,
                        held.tick,
                        Run {
                            image: &held.image,
                            categories: held.categories.as_ref(),
                            windows: &held.windows,
                            drawn: held.drawn.as_ref(),
                        },
                    )?;
                }
                None => {
                    sample.range = Some(tick..=tick);
                    self.due.entry(tick).or_default().push(id);
                }
            }
        }
        let (what, loading) = match self.recording.steps.get(step).map(|step| &step.action) {
            Some(model::Action::Arrive { what, loading }) => (what.name(), *loading),
            _ => ("world", None),
        };
        let (run_tick, compared) = match &held {
            Some(held) => (held.tick, "the run's last frame before its own arrival"),
            None => (tick, "the run's arrival frame, as it drew none while waiting"),
        };
        let run_time = run_tick as f64 / self.rate;
        for checkpoint in spans.keys().chain(early.keys()).copied().collect::<BTreeSet<_>>() {
            // Q-2574: the frames before the loading the run's arrival overtook, noted after the waiting ones.
            let overtaken = early.get(&checkpoint).map(|(from, to)| {
                format!(
                    "recorded frames from {from} s to {to} s, before the loading at {} s, come after the run's own \
                     arrival on the script's clock; compared with {compared}, at {run_time} s (Q-2574)",
                    loading.unwrap_or(t)
                )
            });
            let (from, to, note) = match spans.get(&checkpoint) {
                Some(&(from, to)) => {
                    let from_loading = loading.map_or_else(String::new, |loading| {
                        format!(" from its loading at {loading} s (Q-2574)")
                    });
                    let note = format!(
                        "recorded frames from {from} s to {to} s wait for the {what} arrival at {t} s (step {})\
                         {from_loading}; compared with {compared}, at {run_time} s (Q-1746)",
                        step + 1
                    );
                    let note = match overtaken {
                        Some(overtaken) => format!("{note}; {overtaken}"),
                        None => note,
                    };
                    (from, to, note)
                }
                None => {
                    let &(from, to) = early.get(&checkpoint).ok_or("missing overtaken span")?;
                    (from, to, overtaken.unwrap_or_default())
                }
            };
            let entry = self
                .checkpoints
                .get_mut(checkpoint)
                .ok_or("missing waiting checkpoint")?;
            entry.waiting = Some(Waiting {
                recorded_from: from,
                recorded_to: to,
                run_time,
                note,
            });
        }
        // The run frames written for motion checkpoints follow the arrival too.
        for (range, name) in &mut self.motion {
            let Some(checkpoint) = self.recording.checkpoints.iter().find(|c| c.name == *name) else {
                continue;
            };
            let end = checkpoint.t + checkpoint.settle;
            if end < t {
                continue;
            }
            let shifted = |time: f64| tick as f64 + (time - t) * self.rate;
            // A checkpoint spanning the arrival keeps its frames from its start or the arrival, whichever is first.
            let start = if checkpoint.t >= t {
                (shifted(checkpoint.t) - 1e-6).ceil() as u64
            } else {
                (*range.start()).min(tick)
            };
            *range = start..=((shifted(end) + 1e-6).floor() as u64).max(start);
        }
        Ok(())
    }

    /// REF-033 (Q-2574): the frames before the `loading` of the `arrive` step `step` that the run, arriving at
    /// `tick`, has not finished comparing on its own clock: not yet scheduled, due at or after `tick`, or compared
    /// over a range that reaches it. Each is taken out of the schedule, to be compared with the run's last frame
    /// before its arrival.
    fn overtaken(&mut self, step: usize, tick: u64) -> BTreeSet<usize> {
        let early = |id: usize| {
            self.samples
                .get(id)
                .is_some_and(|sample| sample.early == Some(step))
        };
        let reaches = |id: usize| {
            self.samples
                .get(id)
                .and_then(|sample| sample.range.as_ref())
                .is_some_and(|range| *range.end() >= tick)
        };
        let mut overtaken: BTreeSet<usize> = self
            .pending
            .iter()
            .copied()
            .chain(self.active.iter().copied().filter(|&id| reaches(id)))
            .filter(|&id| early(id))
            .collect();
        for (_, ids) in self.due.range_mut(tick..) {
            ids.retain(|&id| {
                if early(id) {
                    overtaken.insert(id);
                    return false;
                }
                true
            });
        }
        self.due.retain(|_, ids| !ids.is_empty());
        overtaken
    }

    /// REF-014 (Q-1920): the run shows the loading screen the mark of `checkpoint` holds its state on: its frames
    /// are compared at `tick`, whatever the mark's `t`.
    pub fn hold_loading(&mut self, checkpoint: usize, tick: u64) {
        let ids: Vec<_> = self
            .pending
            .iter()
            .copied()
            .filter(|&id| {
                self.samples
                    .get(id)
                    .is_some_and(|sample| sample.checkpoint == checkpoint)
            })
            .collect();
        for id in ids {
            self.pending.remove(&id);
            if let Some(sample) = self.samples.get_mut(id) {
                sample.range = Some(tick..=tick);
            }
            self.due.entry(tick).or_default().push(id);
        }
    }

    /// REF-014: the loading state a frame compared at this tick (after [`Self::observe`]) holds the run at.
    pub fn held_loading(&self) -> Option<Loading> {
        self.active.iter().find_map(|&id| {
            let sample = self.samples.get(id)?;
            self.recording.checkpoints.get(sample.checkpoint)?.state
        })
    }

    pub fn has_scheduled_frames(&self) -> bool {
        !self.due.is_empty() || !self.active.is_empty()
    }

    /// Whether a frame compared at this tick (after [`Self::observe`]) is a `still` sampled on the session's own
    /// clock: the UI and world at rest (REF-030). A frame with its own `align` follows its event instead (REF-014),
    /// and one holding a loading state is the run's loading screen (REF-014).
    pub fn compares_timed_still(&self) -> bool {
        self.active.iter().any(|&id| {
            self.samples.get(id).is_some_and(|sample| {
                sample.align.is_none()
                    && self
                        .recording
                        .checkpoints
                        .get(sample.checkpoint)
                        .is_some_and(|checkpoint| {
                            checkpoint.kind == Kind::Still && checkpoint.state.is_none()
                        })
            })
        })
    }

    /// REF-035 (Q-1993): the recorded frame of the checkpoint `name` that a frame compared at this tick (after
    /// [`Self::observe`]) is compared with, for the developer facing fit; None when none is.
    pub fn compared_frame(&self, name: &str) -> Option<PathBuf> {
        self.active.iter().find_map(|&id| {
            let sample = self.samples.get(id)?;
            (self.recording.checkpoints.get(sample.checkpoint)?.name == name)
                .then(|| self.recording.folder.join(&sample.frame.file))
        })
    }

    /// Q-2029 (REF-033): the first tick at which a run frame is compared with a recorded frame of the checkpoint
    /// `name`, once [`Self::observe`] (or an arrival or a held loading state) has scheduled one: an aligned
    /// checkpoint's falls where its event or step falls, not always at its time on the replay's clock. None until
    /// then.
    pub fn compared_tick(&self, name: &str) -> Option<u64> {
        self.samples
            .iter()
            .filter(|sample| {
                self.recording
                    .checkpoints
                    .get(sample.checkpoint)
                    .is_some_and(|checkpoint| checkpoint.name == name)
            })
            .filter_map(|sample| Some(*sample.range.as_ref()?.start()))
            .min()
    }

    pub fn wants_categories(&self) -> bool {
        !self.active.is_empty() || self.holding()
    }

    pub fn frame(&mut self, tick: u64, run: Run<'_>) -> Result<()> {
        let Run {
            image,
            categories,
            windows,
            drawn,
        } = run;
        if self.holding() {
            self.held = Some(Held {
                tick,
                image: image.clone(),
                categories: categories.cloned(),
                windows: windows.to_vec(),
                drawn: drawn.cloned(),
            });
        }
        for (_, checkpoint) in self.motion.iter().filter(|(range, _)| range.contains(&tick)) {
            let path = self
                .out
                .join(checkpoint)
                .join("run")
                .join(format!("frame-{tick:05}.png"));
            images::write_png(&path, image)?;
        }
        let mut done = vec![];
        for id in self.active.iter().copied().collect::<Vec<_>>() {
            if self.compare(id, tick, run)? {
                done.push(id);
            }
        }
        for id in done {
            self.active.remove(&id);
        }
        Ok(())
    }

    /// Compares sample `id` with the run's frame at `tick`, keeping the best; at the end of its range writes its
    /// artifacts and returns `true`.
    fn compare(&mut self, id: usize, tick: u64, run: Run<'_>) -> Result<bool> {
        let Run {
            image,
            categories,
            windows,
            drawn,
        } = run;
        let sample = self.samples.get_mut(id).ok_or("missing due report sample")?;
        // Q-1769, Q-1771: the windows the recorded frame shows: `recording.json`'s list for the frame, else
        // `capture.toml`'s list for every frame, else (`None`) the run's own.
        let recorded = self
            .recorded_windows
            .as_ref()
            .and_then(|listed| listed.get(&sample.frame.file))
            .or(self.capture_windows.as_ref());
        let source = self.recording.folder.join(&sample.frame.file);
        if sample.reference.is_none() {
            sample.reference =
                Some(images::read_png(&source).map_err(|error| {
                    format!("could not read session frame {}: {error}", source.display())
                })?);
        }
        let (reference, alpha) = sample.reference.as_ref().ok_or("missing reference frame")?;
        let mut actual = image.clone();
        if !alpha {
            images::drop_alpha(&mut actual);
        }
        // REF-034 (Q-1771, Q-1980): a window the recorded frame shows that the run does not have open keeps its
        // region, behind the run's windows, reported as not open and failing as `WINDOW_NOT_OPEN`; a listed window
        // the run has open is a region over the run's rectangle for it.
        let closed: Vec<_> = recorded
            .into_iter()
            .flatten()
            .filter(|shown| !windows.iter().any(|window| window.name == shown.name))
            .cloned()
            .collect();
        let regions: Vec<_> = windows.iter().chain(&closed).cloned().collect();
        let (total, regions) = score(
            reference,
            &actual,
            categories,
            &regions,
            windows.len(),
            drawn,
            &self.tolerance,
        )?;
        let checkpoint = self
            .checkpoints
            .get(sample.checkpoint)
            .ok_or("missing due checkpoint")?;
        let artifacts = if checkpoint.kind == "motion" {
            format!("frame-{id:05}")
        } else {
            ".".into()
        };
        let compared = Compared {
            file: sample.frame.file.clone(),
            stock_time: sample.frame.t,
            run_time: tick as f64 / self.rate,
            windows: windows.to_vec(),
            closed,
            artifacts,
            total,
            regions,
        };
        let mut candidate = Candidate {
            compared,
            image: actual,
            categories: None,
            drawn: None,
        };
        if sample
            .best
            .as_ref()
            .is_none_or(|best| candidate.rank() < best.rank())
        {
            candidate.categories = categories.cloned();
            candidate.drawn = drawn.cloned();
            sample.best = Some(candidate);
        }
        if sample.range.as_ref().is_some_and(|range| *range.end() == tick) {
            let checkpoint = self
                .checkpoints
                .get_mut(sample.checkpoint)
                .ok_or("missing due checkpoint")?;
            let best = sample.best.take().ok_or("no aligned frames")?;
            let out = self.out.join(checkpoint.name);
            let out = if checkpoint.kind == "motion" {
                out.join(&best.compared.artifacts)
            } else {
                out
            };
            images::write_artifacts(&out, &source, reference, &best.image).map_err(|error| {
                format!("could not write session artifacts in {}: {error}", out.display())
            })?;
            let windows: Vec<_> = best
                .compared
                .windows
                .iter()
                .chain(&best.compared.closed)
                .cloned()
                .collect();
            let stack = Stack::new(&windows, best.compared.windows.len(), best.drawn.as_ref());
            write_categories(&out, &best.image, best.categories.as_ref(), &stack)?;
            sample.reference = None;
            checkpoint.frames.push(best.compared);
            return Ok(true);
        }
        Ok(false)
    }

    /// Writes each checkpoint's `scores.json` and the `summary.json`, prints each failing region, and returns what
    /// the report found. REF-034 (#67 19825): a region failing on its text's letter edges stays failing, marked and
    /// counted apart.
    pub fn finish(mut self, notes: &[String], interruption: Option<&str>) -> Result<Outcome> {
        let mut largest = vec![];
        let mut passed = self.pending.is_empty() && !self.has_scheduled_frames() && interruption.is_none();
        // #67 19825: whether anything but a text-edge region fails the report.
        let mut other_failure = !passed;
        for checkpoint in &mut self.checkpoints {
            checkpoint
                .frames
                .sort_by(|a, b| a.stock_time.total_cmp(&b.stock_time));
            let unresolved = self.pending.iter().chain(self.due.values().flatten()).any(|&i| {
                self.samples
                    .get(i)
                    .and_then(|s| self.recording.checkpoints.get(s.checkpoint))
                    .is_some_and(|source| source.name == checkpoint.name)
            });
            let mut worst = BTreeMap::<String, (&str, Score)>::new();
            let mut compared = false;
            let mut failed = unresolved;
            for frame in &checkpoint.frames {
                compared |= frame.total.pixels > 0;
                failed |= !frame.total.passed || frame.regions.values().any(|score| !score.passed);
                other_failure |= !frame.total.passed && !frame.total.text_edges;
                for (region, score) in &frame.regions {
                    let entry = worst
                        .entry(region.clone())
                        .or_insert((&frame.file, score.clone()));
                    if worse(score, &entry.1) {
                        *entry = (&frame.file, score.clone());
                    }
                }
            }
            other_failure |= unresolved
                || worst
                    .values()
                    .any(|(_, score)| !score.passed && !score.text_edges);
            checkpoint.text_edge_regions = worst.values().filter(|(_, score)| score.text_edges).count();
            checkpoint.reason = if unresolved {
                Some("replay ended before all aligned frames were compared")
            } else if !compared && checkpoint.frames.is_empty() && !checkpoint.skipped_frames.is_empty() {
                Some("frame milestone not reached")
            } else if !compared {
                Some("no frame was compared")
            } else {
                None
            };
            checkpoint.status = if failed {
                "failed"
            } else if compared {
                "passed"
            } else {
                "not_compared"
            };
            passed &= !failed;
            json(&self.out.join(checkpoint.name).join("scores.json"), checkpoint)?;
            largest.extend(worst.into_iter().map(|(region, (frame, score))| Ranked {
                checkpoint: checkpoint.name,
                region,
                frame: frame.into(),
                step: checkpoint.step.clone(),
                score,
            }));
        }
        rank(&mut largest);
        for entry in largest.iter().filter(|entry| !entry.score.passed) {
            let step = entry.step.as_ref().map_or_else(
                || "start".into(),
                |step| format!("step {} ({:?})", step.index, step.action),
            );
            let failure = entry
                .score
                .failure
                .map_or_else(String::new, |failure| format!(" {failure}"));
            let failure = if entry.score.text_edges {
                format!("{failure} (text edges)")
            } else {
                failure
            };
            println!(
                "FAIL {} / {} / {}{failure} score {:.6} after {step}",
                self.recording.manifest.name(),
                entry.checkpoint,
                entry.region,
                entry.score.score
            );
        }
        let text_edges: Vec<_> = largest.iter().filter(|entry| entry.score.text_edges).collect();
        let only_text_edges = !passed && !other_failure && !text_edges.is_empty();
        let outcome = Outcome {
            passed,
            text_edge_regions: text_edges.len(),
            only_text_edges: if only_text_edges {
                text_edges
                    .iter()
                    .map(|entry| entry.region.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            } else {
                vec![]
            },
        };
        json(
            &self.out.join("summary.json"),
            &serde_json::json!({
                "passed": passed,
                "setup_notes": notes,
                "interruption": interruption,
                "tolerance": self.tolerance,
                "checkpoints": self.checkpoints,
                "largest_differences": largest,
                "text_edge_regions": outcome.text_edge_regions,
                "only_text_edges": only_text_edges,
            }),
        )?;
        Ok(outcome)
    }
}

/// REF-033 and REF-034 (Q-1746, Q-2574): where a recorded frame's run frame is found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Clocked {
    /// The `arrive` step the frame's time counts from.
    anchor: Option<usize>,
    /// The `arrive` step a motion frame waits for.
    waiting: Option<usize>,
    /// The `arrive` step whose `loading` a motion frame comes before (Q-2574).
    early: Option<usize>,
}

/// REF-033 and REF-034 (Q-1746): for a frame on the session's clock, the `arrive` step its time counts from (the
/// last one after its checkpoint's step and at or before its time), or, for a motion frame before an arrival its
/// checkpoint spans, the `arrive` step it waits for. Q-2574: a motion frame before that step's `loading` waits for
/// nothing: its time counts as a frame's before the arrival does, on the script's clock, and the step is its
/// `early` one.
fn arrival_clock(recording: &Recording, checkpoint: &Checkpoint, frame: &Frame) -> Clocked {
    // REF-030 (Q-1847): a still is sampled at its row's `t`; its `settle` adds no delay.
    let time = match checkpoint.kind {
        Kind::Still => checkpoint.t,
        Kind::Motion => frame.t.max(checkpoint.t),
    };
    let arrives = recording
        .steps
        .iter()
        .enumerate()
        .filter(|(_, step)| matches!(step.action, model::Action::Arrive { .. }));
    let end = checkpoint.t + checkpoint.settle;
    let mut early = None;
    if checkpoint.kind == Kind::Motion
        && let Some((step, arrive)) = arrives
            .clone()
            .find(|(_, step)| time < step.t && checkpoint.t < step.t && step.t <= end)
    {
        match arrive.action {
            model::Action::Arrive {
                loading: Some(loading),
                ..
            } if time < loading => early = Some(step),
            _ => {
                return Clocked {
                    waiting: Some(step),
                    ..Clocked::default()
                };
            }
        }
    }
    let anchor = arrives
        .rev()
        .find(|&(index, step)| checkpoint.cause.is_none_or(|cause| index > cause) && step.t <= time)
        .map(|(index, _)| index);
    Clocked {
        anchor,
        waiting: None,
        early,
    }
}

fn alignment(
    checkpoint: &Checkpoint,
    frame: &Frame,
    explicit: Option<&At>,
    origin: u64,
    cause: f64,
    rate: f64,
) -> Result<RangeInclusive<u64>> {
    // REF-030 (Q-1847): a still is sampled at its row's `t`; its `settle` adds no delay.
    let run_time = match checkpoint.kind {
        Kind::Still => checkpoint.t,
        Kind::Motion => frame.t.max(checkpoint.t),
    };
    let (dt, within) = explicit.map_or_else(
        || {
            let within = if checkpoint.kind == Kind::Motion && checkpoint.draw_rate < rate {
                1.0 / checkpoint.draw_rate
            } else {
                0.0
            };
            (run_time - cause, within)
        },
        |align| (align.dt, align.within),
    );
    let start = origin as f64 + dt * rate;
    let (first, last) = if within == 0.0 {
        (start.round(), start.round())
    } else {
        ((start - 1e-6).ceil(), (start + within * rate + 1e-6).floor())
    };
    if first < 0.0 || last < first || last > f64::from(MAX_TICKS) {
        return Err(format!("no valid fixed frames for checkpoint {:?}", checkpoint.name).into());
    }
    Ok(first as u64..=last as u64)
}

pub(super) fn json(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    serde_json::to_writer_pretty(File::create(path)?, value)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REF-034 (Q-1978): every pixel is scored, in the front window where windows overlap, and the regions are
    /// ranked by score.
    #[test]
    fn t_ref_02_scores_and_ranks_overlapping_windows_and_world() {
        let reference = RgbaImage {
            width: 4,
            height: 2,
            rgba: [0, 0, 0, 255].repeat(8),
        };
        let mut run = reference.clone();
        run.rgba[0] = 255; // front
        run.rgba[4] = 100; // stack overlap, front wins
        run.rgba[8] = 15; // back
        let windows = vec![
            Window {
                name: "front".into(),
                rect: [0, 0, 2, 2],
            },
            Window {
                name: "back".into(),
                rect: [1, 0, 3, 2],
            },
        ];
        let (total, scores) =
            score(&reference, &run, None, &windows, 2, None, &Tolerance::default()).unwrap();
        assert_eq!(total.pixels, 8);
        assert_eq!(scores["front"].pixels, 4);
        assert_eq!(scores["back"].pixels, 2);
        assert_eq!(scores["front"].open, Some(true));
        assert!(scores["unclassified"].passed);
        assert!(!scores["front"].passed);
        let mut entries: Vec<_> = scores
            .into_iter()
            .map(|(region, score)| Ranked {
                region,
                score,
                checkpoint: "walk",
                frame: "fixture".into(),
                step: None,
            })
            .collect();
        rank(&mut entries);
        assert_eq!(
            entries.into_iter().map(|entry| entry.region).collect::<Vec<_>>(),
            ["back", "front", "unclassified"]
        );
    }

    /// Q-2035: the categories `tolerance.regions` may name are the category image's, without its unclassified rest.
    #[test]
    fn q2035_region_tolerance_categories_are_the_world_categories() {
        let named: Vec<_> = WorldCategory::ALL
            .into_iter()
            .filter(|&category| category != WorldCategory::Unclassified)
            .map(WorldCategory::name)
            .collect();
        assert_eq!(named, cs_engine::capture::model::TOLERANCE_CATEGORIES);
    }

    /// Q-2035: a category with its own `tolerance.regions` override is scored under it on its pixels alone and
    /// reports the thresholds it used; the frame passes on the rest of its pixels. Here 10 of 400 `object` pixels
    /// sway (0.975 within): under TST-010 the region and the frame (0.98) fail; with `object = { within = 0.968 }`
    /// both pass, while a sway past the override still fails the region.
    #[test]
    fn q2035_region_tolerance_scores_its_category_alone() {
        let (width, objects) = (500, 400);
        let reference = RgbaImage {
            width,
            height: 1,
            rgba: [40, 80, 120, 255].repeat(width as usize),
        };
        let categories = CategoryImage {
            size: cs_platform::window::PixelSize::new(width, 1),
            pixels: (0..width)
                .map(|x| {
                    if x < objects {
                        WorldCategory::Object
                    } else {
                        WorldCategory::Terrain
                    }
                })
                .collect(),
        };
        let sway = |count: usize| {
            let mut run = reference.clone();
            for pixel in run.rgba.as_chunks_mut::<4>().0.iter_mut().take(count) {
                pixel[0] = 90;
            }
            run
        };
        let scored = |run: &RgbaImage, tolerance: &Tolerance| {
            score(&reference, run, Some(&categories), &[], 0, None, tolerance).unwrap()
        };

        let (total, regions) = scored(&sway(10), &Tolerance::default());
        assert_eq!(regions["object"].within, 0.975);
        assert!(!regions["object"].passed && !total.passed);
        assert!(regions["object"].tolerance.is_none() && total.rest.is_none());

        let overridden: Tolerance = toml::from_str(
            "regions = { object = { within = 0.968, reason = 'sway: two synthetic recordings, 2.7% off' } }",
        )
        .unwrap();
        overridden.validate().unwrap();
        let (total, regions) = scored(&sway(10), &overridden);
        assert!(
            regions["object"].passed,
            "object within {}",
            regions["object"].within
        );
        assert!(regions["terrain"].passed && regions["terrain"].tolerance.is_none());
        assert_eq!(total.within, 0.98);
        let rest = total.rest.as_ref().unwrap();
        assert_eq!((rest.pixels, rest.within), (100, 1.0));
        assert!(total.passed);
        let json = serde_json::to_value(&regions["object"]).unwrap();
        assert_eq!(json["tolerance"]["within"], 0.968);
        assert_eq!(json["tolerance"]["channel"], 8);
        assert_eq!(
            json["tolerance"]["reason"],
            "sway: two synthetic recordings, 2.7% off"
        );

        // 14 of 400 off (0.965) is past the override: the region fails, the rest still passes.
        let (total, regions) = scored(&sway(14), &overridden);
        assert!(!regions["object"].passed && total.passed);
        // The override's channel decides which of its pixels match: 50/255 is within a channel of 60.
        let channel: Tolerance =
            toml::from_str("regions = { object = { channel = 60, reason = 'sway' } }").unwrap();
        let (_, regions) = scored(&sway(14), &channel);
        assert_eq!(regions["object"].within, 1.0);
    }

    #[test]
    fn t_ref_02_slow_motion_uses_a_forward_alignment_window() {
        let mut checkpoint = Checkpoint {
            name: "walk".into(),
            t: 2.0,
            kind: Kind::Motion,
            settle: 1.0,
            draw_rate: 10.0,
            cause: Some(0),
            image: None,
            state: None,
        };
        let frame = Frame {
            t: 2.05,
            file: "fixture".into(),
        };
        assert_eq!(
            alignment(&checkpoint, &frame, None, 59, 1.95, 30.0).unwrap(),
            62..=65
        );
        // REF-030 (Q-1847): a still is one frame at its row's `t`, 0.05 s after its step; `settle` adds no delay.
        checkpoint.kind = Kind::Still;
        assert_eq!(
            alignment(&checkpoint, &frame, None, 59, 1.95, 30.0).unwrap(),
            61..=61
        );
    }

    /// REF-030 (Q-1847): a still whose state had been at rest for `settle` seconds before its row's `t` is sampled at
    /// that `t`, the captured frame: its reference frame, its run tick and the `arrive` step its time counts from
    /// (none here, as the arrival comes after `t`) all follow `t`, not `t + settle`.
    #[test]
    fn q1847_still_with_settle_is_sampled_at_its_rows_t() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        fs::write(
            dir.join("capture.toml"),
            "id = \"synthetic\"\nkind = \"session\"\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
             video = \"frames/frame-%05d.png\"\n[session.start]\n\
             character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n",
        )
        .unwrap();
        fs::write(
            dir.join("steps.toml"),
            "[[step]]\nt = 0.5\naction = 'mark'\nname = 'rest'\nkind = 'still'\nsettle = 1.0\n\
             [[step]]\nt = 1.0\naction = 'arrive'\nwhat = 'world'\n",
        )
        .unwrap();
        fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nrest,0.5,10,still,1.0,20\n",
        )
        .unwrap();
        fs::write(
            dir.join("frames.csv"),
            "file,t\nframes/frame-00010.png,0.5\nframes/frame-00020.png,1.0\nframes/frame-00030.png,1.5\n",
        )
        .unwrap();
        fs::write(dir.join("traffic.csv"), "t,direction,message,fields,bundled\n").unwrap();
        let recording = Recording::read(dir, false).unwrap();
        let checkpoint = &recording.checkpoints[0];
        assert_eq!(checkpoint.settle, 1.0, "settle is still read");

        let reference = model::reference_frames(&recording.frames, checkpoint).unwrap();
        assert_eq!(reference.len(), 1);
        assert_eq!(reference[0].file, "frames/frame-00010.png");
        assert_eq!(
            arrival_clock(&recording, checkpoint, &reference[0]),
            Clocked::default()
        );
        assert_eq!(
            alignment(checkpoint, &reference[0], None, 0, 0.0, 20.0).unwrap(),
            10..=10
        );

        // The replay compares the still from tick 10, its row's `t`, though the run never arrives.
        let out = tempfile::tempdir().unwrap();
        let mut report = Report::new(&recording, out.path()).unwrap();
        let compared: Vec<_> = (0..40)
            .filter(|&tick| report.observe("world", &[], tick).unwrap())
            .collect();
        assert_eq!(compared.first(), Some(&10), "{compared:?}");
        assert_eq!(
            report
                .samples
                .iter()
                .map(|sample| sample.range.clone())
                .collect::<Vec<_>>(),
            [Some(10..=10)]
        );
    }

    #[test]
    fn t_ref_02_only_timed_stills_ask_for_a_world_at_rest() {
        // One synthetic session per checkpoint, at 20 frames per second.
        let session = |row: &str, align: &str| {
            let folder = tempfile::tempdir().unwrap();
            let dir = folder.path();
            let name = row.split(',').next().unwrap();
            let t = row.split(',').nth(1).unwrap();
            fs::write(
                dir.join("capture.toml"),
                format!(
                    "id = \"synthetic\"\nkind = \"session\"\n{align}\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
                     video = \"frames/frame-%05d.png\"\n[session.start]\n\
                     character = {{ race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }}\n"
                ),
            )
            .unwrap();
            fs::write(
                dir.join("checkpoints.csv"),
                format!("name,t,frame,kind,settle,draw_rate\n{row}\n"),
            )
            .unwrap();
            fs::write(
                dir.join("steps.toml"),
                format!("[[step]]\nt = {t}\naction = 'mark'\nname = '{name}'\n"),
            )
            .unwrap();
            fs::write(
                dir.join("frames.csv"),
                "file,t\nframes/frame-00010.png,0.5\nframes/frame-00020.png,1.0\nframes/frame-00022.png,1.1\n\
                 frames/frame-00030.png,1.5\n",
            )
            .unwrap();
            fs::write(dir.join("traffic.csv"), "t,direction,message,fields,bundled\n").unwrap();
            let recording = Recording::read(dir, false).unwrap();
            (folder, recording)
        };
        // Each tick's (compared, timed still); the loading screen first shows at tick 30.
        let run = |recording: &Recording| {
            let out = tempfile::tempdir().unwrap();
            let mut report = Report::new(recording, out.path()).unwrap();
            (0..40)
                .map(|tick| {
                    let screen = if tick < 30 { "world" } else { "loading" };
                    let compared = report.observe(screen, &[], tick).unwrap();
                    (compared, report.compares_timed_still())
                })
                .collect::<Vec<_>>()
        };
        let ticks = |states: &[(bool, bool)], wanted: (bool, bool)| {
            states
                .iter()
                .enumerate()
                .filter(|&(_, &state)| state == wanted)
                .map(|(tick, _)| tick)
                .collect::<Vec<_>>()
        };

        // A still on the session clock is compared at its mark (tick 10) and asks for the world at rest.
        let (_folder, still) = session("rest,0.5,10,still,0,20", "");
        let states = run(&still);
        assert_eq!(ticks(&states, (true, true)), (10..40).collect::<Vec<_>>());
        assert_eq!(ticks(&states, (false, false)), (0..10).collect::<Vec<_>>());

        // A motion checkpoint is compared from its mark (tick 20) but keeps the session's time.
        let (_folder, motion) = session("walk,1.0,20,motion,0.2,20", "");
        let states = run(&motion);
        assert_eq!(ticks(&states, (true, false)), (20..40).collect::<Vec<_>>());
        assert!(ticks(&states, (true, true)).is_empty());

        // A still with its own alignment follows its event (here the loading screen), never the world.
        let (_folder, aligned) = session(
            "door,1.5,30,still,0,20",
            "[[checkpoint]]\nname = \"door\"\nalign = { event = \"screen:loading\", dt = 0.0 }",
        );
        let states = run(&aligned);
        assert_eq!(ticks(&states, (true, false)), (30..40).collect::<Vec<_>>());
        assert!(ticks(&states, (true, true)).is_empty());
    }

    /// Q-2029 (REF-033): the tick a checkpoint's frame is compared at, as a pin of the checkpoint is phased to: a
    /// still on the session clock is scheduled at its time from the start; one aligned to an event is known only once
    /// the run shows the event, on the tick it does, and falls there, off its time on the replay's clock.
    #[test]
    fn q2029_a_checkpoints_compared_tick_is_where_the_report_schedules_it() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        fs::write(
            dir.join("capture.toml"),
            "id = \"synthetic\"\nkind = \"session\"\n\
             [[checkpoint]]\nname = \"door\"\nalign = { event = \"screen:loading\", dt = 0.0 }\n\
             [session]\nrate = 20\nsteps = \"steps.toml\"\nvideo = \"frames/frame-%05d.png\"\n[session.start]\n\
             character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n",
        )
        .unwrap();
        fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nrest,0.5,10,still,0,20\ndoor,1.5,30,still,0,20\n",
        )
        .unwrap();
        fs::write(
            dir.join("steps.toml"),
            "[[step]]\nt = 0.5\naction = 'mark'\nname = 'rest'\n[[step]]\nt = 1.5\naction = 'mark'\nname = 'door'\n",
        )
        .unwrap();
        fs::write(
            dir.join("frames.csv"),
            "file,t\nframes/frame-00010.png,0.5\nframes/frame-00030.png,1.5\n",
        )
        .unwrap();
        fs::write(dir.join("traffic.csv"), "t,direction,message,fields,bundled\n").unwrap();
        let recording = Recording::read(dir, false).unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut report = Report::new(&recording, out.path()).unwrap();
        // The loading screen first shows at tick 33, 0.15 s after the door's time.
        let ticks: Vec<_> = (0..40)
            .map(|tick| {
                let before = report.compared_tick("door");
                let screen = if tick < 33 { "world" } else { "loading" };
                report.observe(screen, &[], tick).unwrap();
                (tick, before, report.compared_tick("door"))
            })
            .collect();
        assert_eq!(report.compared_tick("rest"), Some(10));
        assert_eq!(report.compared_tick("none"), None);
        assert!(
            ticks[..33]
                .iter()
                .all(|&(_, before, after)| (before, after) == (None, None)),
            "{ticks:?}"
        );
        assert_eq!(
            ticks[33],
            (33, None, Some(33)),
            "known on the tick it is compared"
        );
        assert!(
            ticks[34..]
                .iter()
                .all(|&(_, before, after)| (before, after) == (Some(33), Some(33))),
            "{ticks:?}"
        );
    }

    /// REF-033 and REF-034 (Q-1746): in a motion checkpoint spanning an `arrive` step, the recorded frames before
    /// its `t` are compared with the run's last frame before its own arrival and noted as waiting; the frames from
    /// `t` on, and later checkpoints, count from the run's arrival.
    #[test]
    fn q1746_motion_checkpoint_across_an_arrival_waits_then_aligns() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        fs::create_dir_all(dir.join("frames")).unwrap();
        fs::write(
            dir.join("capture.toml"),
            "id = \"synthetic\"\nkind = \"session\"\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
             video = \"frames/frame-%05d.png\"\n[session.start]\n\
             character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n",
        )
        .unwrap();
        fs::write(
            dir.join("steps.toml"),
            "[[step]]\nt = 0.1\naction = 'key'\nname = 'Return'\n\
             [[step]]\nt = 4.8\naction = 'mark'\nname = 'login'\nkind = 'motion'\nsettle = 0.4\n\
             [[step]]\nt = 5.0\naction = 'arrive'\nwhat = 'world'\n\
             [[step]]\nt = 6.0\naction = 'mark'\nname = 'after'\n",
        )
        .unwrap();
        fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nlogin,4.8,96,motion,0.4,20\nafter,6.0,120,still,0,20\n",
        )
        .unwrap();
        let mut csv = String::from("file,t\n");
        for t in [4.8, 4.9, 5.0, 5.1, 5.2, 6.0] {
            let file = format!("frames/frame-{:05}.png", (t * 20.0_f64).round() as u32);
            csv += &format!("{file},{t}\n");
            image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 0, 255]))
                .save(dir.join(file))
                .unwrap();
        }
        fs::write(dir.join("frames.csv"), csv).unwrap();
        fs::write(dir.join("traffic.csv"), "t,direction,message,fields,bundled\n").unwrap();
        let recording = Recording::read(dir, false).unwrap();

        // `key` and `arrival` are the ticks at which the run plays the key and draws its first world frame.
        let replay = |key: Option<u64>, arrival: u64| {
            let out = tempfile::tempdir().unwrap();
            let mut report = Report::new(&recording, out.path()).unwrap();
            for tick in 0..80 {
                if Some(tick) == key {
                    report.action(0, tick);
                }
                if tick == arrival {
                    report.arrive(2, tick).unwrap();
                }
                if report.observe("world", &[], tick).unwrap() {
                    let image = RgbaImage {
                        width: 4,
                        height: 2,
                        rgba: [0, 0, 0, 255].repeat(8),
                    };
                    let run = Run {
                        image: &image,
                        categories: None,
                        windows: &[],
                        drawn: None,
                    };
                    report.frame(tick, run).unwrap();
                }
            }
            assert!(report.finish(&[], None).unwrap().passed);
            let summary: serde_json::Value =
                serde_json::from_slice(&fs::read(out.path().join("summary.json")).unwrap()).unwrap();
            let checkpoints = summary["checkpoints"].as_array().unwrap().clone();
            let times: Vec<Vec<(f64, f64)>> = checkpoints
                .iter()
                .map(|checkpoint| {
                    checkpoint["frames"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|frame| {
                            let time = |key: &str| (frame[key].as_f64().unwrap() * 1e6).round() / 1e6;
                            (time("stock_time"), time("run_time"))
                        })
                        .collect()
                })
                .collect();
            (checkpoints, times)
        };

        // The run plays the key at tick 3 and arrives at tick 12 (0.6 s), long before the recording's 5 s.
        let (checkpoints, times) = replay(Some(3), 12);
        assert_eq!(
            times[0],
            [(4.8, 0.55), (4.9, 0.55), (5.0, 0.6), (5.1, 0.7), (5.2, 0.8)]
        );
        assert_eq!(times[1], [(6.0, 1.6)]);
        let waiting = &checkpoints[0]["waiting"];
        assert_eq!(
            (waiting["recorded_from"].as_f64(), waiting["recorded_to"].as_f64()),
            (Some(4.8), Some(4.9)),
            "{waiting}"
        );
        assert_eq!(waiting["run_time"].as_f64(), Some(0.55));
        let note = waiting["note"].as_str().unwrap();
        assert!(
            note.contains("from 4.8 s to 4.9 s wait for the world arrival at 5 s (step 3)"),
            "{note}"
        );
        assert!(checkpoints[1]["waiting"].is_null());

        // A run that drew nothing before its arrival compares the waiting frames with its arrival frame.
        let (checkpoints, times) = replay(None, 0);
        assert_eq!(
            times[0],
            [(4.8, 0.0), (4.9, 0.0), (5.0, 0.0), (5.1, 0.1), (5.2, 0.2)]
        );
        assert_eq!(times[1], [(6.0, 1.0)]);
        let note = checkpoints[0]["waiting"]["note"].as_str().unwrap();
        assert!(note.contains("the run's arrival frame"), "{note}");
    }

    /// Q-2574: a synthetic session whose motion checkpoint runs from a Start press at 1 s across a world arrival at
    /// 3 s, with the frames the recording shows of it (every one black), and the arrival's `loading` at 2 s when
    /// `loading`. Replayed with the press played at tick 21 and the run's own arrival at tick `arrival`, it gives
    /// each checkpoint's summary and its (recorded time, run time) pairs.
    fn q2574_replay(loading: bool, arrival: u64) -> (Vec<serde_json::Value>, Vec<Vec<(f64, f64)>>) {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        fs::create_dir_all(dir.join("frames")).unwrap();
        fs::write(
            dir.join("capture.toml"),
            "id = \"synthetic\"\nkind = \"session\"\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
             video = \"frames/frame-%05d.png\"\n[session.start]\n\
             character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n",
        )
        .unwrap();
        let loading = if loading { "loading = 2.0\n" } else { "" };
        fs::write(
            dir.join("steps.toml"),
            format!(
                "[[step]]\nt = 1.0\naction = 'key'\nname = 'Return'\n\
                 [[step]]\nt = 1.0\naction = 'mark'\nname = 'entry'\nkind = 'motion'\nsettle = 3.0\n\
                 [[step]]\nt = 3.0\naction = 'arrive'\nwhat = 'world'\n{loading}\
                 [[step]]\nt = 4.5\naction = 'mark'\nname = 'after'\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nentry,1.0,20,motion,3.0,20\nafter,4.5,90,still,0,20\n",
        )
        .unwrap();
        let mut csv = String::from("file,t\n");
        // The frames fed in: the motion checkpoint's from 1 s to 4 s, then the still's at 4.5 s.
        let fed: [&[f64]; 2] = [&[1.0, 1.5, 1.9, 2.0, 2.5, 3.0, 3.5, 4.0], &[4.5]];
        for &t in fed.iter().copied().flatten() {
            let file = format!("frames/frame-{:05}.png", (t * 20.0_f64).round() as u32);
            csv += &format!("{file},{t}\n");
            image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 0, 255]))
                .save(dir.join(file))
                .unwrap();
        }
        fs::write(dir.join("frames.csv"), csv).unwrap();
        fs::write(dir.join("traffic.csv"), "t,direction,message,fields,bundled\n").unwrap();
        let recording = Recording::read(dir, false).unwrap();

        let out = tempfile::tempdir().unwrap();
        let mut report = Report::new(&recording, out.path()).unwrap();
        for tick in 0..120 {
            if tick == 21 {
                report.action(0, tick);
            }
            if tick == arrival {
                report.arrive(2, tick).unwrap();
            }
            if report.observe("world", &[], tick).unwrap() {
                let image = RgbaImage {
                    width: 4,
                    height: 2,
                    rgba: [0, 0, 0, 255].repeat(8),
                };
                let run = Run {
                    image: &image,
                    categories: None,
                    windows: &[],
                    drawn: None,
                };
                report.frame(tick, run).unwrap();
            }
        }
        assert!(report.finish(&[], None).unwrap().passed);
        let summary: serde_json::Value =
            serde_json::from_slice(&fs::read(out.path().join("summary.json")).unwrap()).unwrap();
        let checkpoints = summary["checkpoints"].as_array().unwrap().clone();
        // Each compared frame's run time, in frame order, paired with the recorded time fed in for it.
        let times = checkpoints
            .iter()
            .zip(fed)
            .map(|(checkpoint, recorded)| {
                let frames = checkpoint["frames"].as_array().unwrap();
                assert_eq!(frames.len(), recorded.len(), "{checkpoint}");
                recorded
                    .iter()
                    .zip(frames)
                    .map(|(&t, frame)| (t, (frame["run_time"].as_f64().unwrap() * 1e6).round() / 1e6))
                    .collect()
            })
            .collect();
        (checkpoints, times)
    }

    /// REF-033 (Q-2574): in a motion checkpoint across an `arrive` step with `loading`, the recorded frames before the
    /// loading are compared with the run's frames at the same time on the script's clock (the press's tick on), those
    /// from the loading to the arrival with the run's last frame before its own arrival, and those after it on the
    /// aligned clock, as before. Without `loading` every frame before the arrival waits (Q-1746).
    #[test]
    fn q2574_motion_frames_before_the_loading_follow_the_scripts_clock() {
        // The run arrives late, at tick 70 (3.5 s): its last frame before that is tick 69.
        let (checkpoints, times) = q2574_replay(true, 70);
        assert_eq!(
            times[0],
            [
                (1.0, 1.05),
                (1.5, 1.55),
                (1.9, 1.95),
                (2.0, 3.45),
                (2.5, 3.45),
                (3.0, 3.5),
                (3.5, 4.0),
                (4.0, 4.5)
            ]
        );
        assert_eq!(times[1], [(4.5, 5.0)]);
        let waiting = &checkpoints[0]["waiting"];
        assert_eq!(
            (waiting["recorded_from"].as_f64(), waiting["recorded_to"].as_f64()),
            (Some(2.0), Some(2.5)),
            "{waiting}"
        );
        assert_eq!(waiting["run_time"].as_f64(), Some(3.45));
        let note = waiting["note"].as_str().unwrap();
        assert!(
            note.contains(
                "from 2 s to 2.5 s wait for the world arrival at 3 s (step 3) from its loading at 2 s (Q-2574)"
            ),
            "{note}"
        );
        assert!(!note.contains("before the loading"), "{note}");

        // Without `loading`, the same run compares every frame before the arrival with its last one (Q-1746).
        let (checkpoints, times) = q2574_replay(false, 70);
        assert_eq!(
            times[0],
            [
                (1.0, 3.45),
                (1.5, 3.45),
                (1.9, 3.45),
                (2.0, 3.45),
                (2.5, 3.45),
                (3.0, 3.5),
                (3.5, 4.0),
                (4.0, 4.5)
            ]
        );
        assert_eq!(checkpoints[0]["waiting"]["recorded_from"].as_f64(), Some(1.0));
    }

    /// REF-033 (Q-2574): a run that arrives before the recording's loading compares the frames before the loading it
    /// had not reached on the script's clock, like the waiting ones, with its last frame before its arrival, and
    /// notes them; a frame it had reached keeps its own time.
    #[test]
    fn q2574_frames_before_the_loading_are_held_at_an_earlier_run_arrival() {
        // The run arrives at tick 30 (1.5 s): its last frame before that is tick 29.
        let (checkpoints, times) = q2574_replay(true, 30);
        assert_eq!(
            times[0],
            [
                (1.0, 1.05),
                (1.5, 1.45),
                (1.9, 1.45),
                (2.0, 1.45),
                (2.5, 1.45),
                (3.0, 1.5),
                (3.5, 2.0),
                (4.0, 2.5)
            ]
        );
        assert_eq!(times[1], [(4.5, 3.0)]);
        let waiting = &checkpoints[0]["waiting"];
        assert_eq!(
            (waiting["recorded_from"].as_f64(), waiting["recorded_to"].as_f64()),
            (Some(2.0), Some(2.5)),
            "{waiting}"
        );
        let note = waiting["note"].as_str().unwrap();
        assert!(
            note.contains(
                "recorded frames from 1.5 s to 1.9 s, before the loading at 2 s, come after the run's own arrival \
                 on the script's clock; compared with the run's last frame before its own arrival, at 1.45 s \
                 (Q-2574)"
            ),
            "{note}"
        );
    }

    fn q1767_window() -> Vec<Window> {
        vec![Window {
            name: "panel".into(),
            rect: [0, 0, 4, 2],
        }]
    }

    fn q1767_black() -> RgbaImage {
        RgbaImage {
            width: 4,
            height: 2,
            rgba: [0, 0, 0, 255].repeat(8),
        }
    }

    /// Replays the `rest` still of `recording` with the run showing `image` and `windows` at every tick, and returns
    /// whether the report passed and the checkpoint's `scores.json`.
    fn replay_rest(
        recording: &Recording,
        image: &RgbaImage,
        windows: &[Window],
    ) -> Result<(bool, serde_json::Value)> {
        replay_rest_drawn(recording, image, windows, None).map(|(passed, scores, _)| (passed, scores))
    }

    /// [`replay_rest`] with the pixels the run drew its windows with, also returning the checkpoint's
    /// `categories.png`.
    fn replay_rest_drawn(
        recording: &Recording,
        image: &RgbaImage,
        windows: &[Window],
        drawn: Option<&DrawnWindows>,
    ) -> Result<(bool, serde_json::Value, RgbaImage)> {
        let out = tempfile::tempdir()?;
        let mut report = Report::new(recording, out.path())?;
        for tick in 0..12 {
            if report.observe("world", windows, tick)? {
                let run = Run {
                    image,
                    categories: None,
                    windows,
                    drawn,
                };
                report.frame(tick, run)?;
            }
        }
        let passed = report.finish(&[], None)?.passed;
        Ok((
            passed,
            serde_json::from_slice(&fs::read(out.path().join("rest/scores.json"))?)?,
            images::read_png(&out.path().join("rest/categories.png"))?.0,
        ))
    }

    /// A `width` by `height` frame of one colour.
    fn q2044_frame(width: u32, height: u32) -> RgbaImage {
        RgbaImage {
            width,
            height,
            rgba: [40, 80, 120, 255].repeat(width as usize * height as usize),
        }
    }

    /// `image` with the pixels `at` marks changed past TST-010's channel threshold.
    fn q2044_changed(image: &RgbaImage, at: impl Fn(usize, usize) -> bool) -> RgbaImage {
        let mut changed = image.clone();
        let width = image.width as usize;
        for (index, pixel) in changed.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if at(index % width, index / width) {
                pixel[0] = 200;
            }
        }
        changed
    }

    /// The inventory-like window of the Q-2044 tests: [2, 0, 8, 4] in a 10 by 4 frame (24 pixels), drawn everywhere
    /// but a transparent hole of 4 pixels, [4, 1, 6, 3]; the world beneath is terrain left of x = 5 and sky from it.
    fn q2044_window() -> (Vec<Window>, DrawnWindows, CategoryImage) {
        let windows = vec![Window {
            name: "inventory".into(),
            rect: [2, 0, 8, 4],
        }];
        let hole = |x: usize, y: usize| (4..6).contains(&x) && (1..3).contains(&y);
        let drawn = DrawnWindows {
            windows: vec![DrawnWindow::from_mask(
                "inventory",
                [2, 0, 8, 4],
                (10, 4),
                |x, y| !hole(x, y),
            )],
        };
        let categories = CategoryImage {
            size: cs_platform::window::PixelSize::new(10, 4),
            pixels: (0..40)
                .map(|index| {
                    if index % 10 < 5 {
                        WorldCategory::Terrain
                    } else {
                        WorldCategory::Sky
                    }
                })
                .collect(),
        };
        (windows, drawn, categories)
    }

    /// Q-2044 (specs/61 `tolerance`, REF-034): a window region counts only the pixels its window draws. The world
    /// seen through the window's transparent hole is scored with the world's categories beneath (half terrain, half
    /// sky), not masked: a world difference there fails those categories and leaves the window's region passing.
    /// Every pixel still lands in exactly one region. Before Q-2044 (no drawn pixels: the whole rectangle) the window's
    /// region held all 24 pixels and failed on the hole.
    #[test]
    fn q2044_window_hole_pixels_score_with_the_world_beneath() {
        let (windows, drawn, categories) = q2044_window();
        let reference = q2044_frame(10, 4);
        let run = q2044_changed(&reference, |x, y| (4..6).contains(&x) && (1..3).contains(&y));
        let tolerance = Tolerance::default();

        let (total, regions) = score(
            &reference,
            &run,
            Some(&categories),
            &windows,
            1,
            Some(&drawn),
            &tolerance,
        )
        .unwrap();
        let inventory = &regions["inventory"];
        assert_eq!(
            (inventory.pixels, inventory.rect_pixels, inventory.world_pixels),
            (20, Some(24), Some(4))
        );
        assert!(inventory.passed && inventory.within == 1.0);
        // The hole's pixels: (4, 1) and (4, 2) are terrain, (5, 1) and (5, 2) sky.
        assert_eq!((regions["terrain"].pixels, regions["sky"].pixels), (8 + 2, 8 + 2));
        assert!(!regions["terrain"].passed && !regions["sky"].passed);
        assert_eq!(total.pixels, 40);
        assert_eq!(regions.values().map(|region| region.pixels).sum::<u64>(), 40);

        let (_, before) = score(&reference, &run, Some(&categories), &windows, 1, None, &tolerance).unwrap();
        let inventory = &before["inventory"];
        assert_eq!(
            (inventory.pixels, inventory.rect_pixels, inventory.world_pixels),
            (24, Some(24), None)
        );
        assert!(!inventory.passed);
        assert_eq!((before["terrain"].pixels, before["sky"].pixels), (8, 8));
    }

    /// Q-2044: where windows overlap, the frontmost window that drew a pixel owns it: a front window's transparent
    /// part shows the window behind where that one drew, and the world where neither did.
    #[test]
    fn q2044_overlapping_windows_the_frontmost_that_drew_owns_the_pixel() {
        // Front `bag` [0, 0, 6, 2] draws only x < 3; back `panel` [2, 0, 8, 2] draws only x >= 4.
        let windows = vec![
            Window {
                name: "bag".into(),
                rect: [0, 0, 6, 2],
            },
            Window {
                name: "panel".into(),
                rect: [2, 0, 8, 2],
            },
        ];
        let drawn = DrawnWindows {
            windows: vec![
                DrawnWindow::from_mask("bag", [0, 0, 6, 2], (10, 2), |x, _| x < 3),
                DrawnWindow::from_mask("panel", [2, 0, 8, 2], (10, 2), |x, _| x >= 4),
            ],
        };
        let reference = q2044_frame(10, 2);
        // A difference at x = 3, which neither window drew: the world's.
        let run = q2044_changed(&reference, |x, _| x == 3);
        let (_, regions) = score(
            &reference,
            &run,
            None,
            &windows,
            2,
            Some(&drawn),
            &Tolerance::default(),
        )
        .unwrap();
        let counts = |name: &str| {
            let region = &regions[name];
            (region.pixels, region.rect_pixels, region.world_pixels)
        };
        // bag: x 0..3; panel: x 4..8 (its 2..3 lies under bag's drawn pixel, 3 is the world's).
        assert_eq!(counts("bag"), (6, Some(12), Some(2)));
        assert_eq!(counts("panel"), (8, Some(12), Some(2)));
        assert_eq!(regions["unclassified"].pixels, 2 + 4);
        assert!(regions["bag"].passed && regions["panel"].passed);
        assert!(!regions["unclassified"].passed);
    }

    /// Q-2044: `tolerance.regions` may name a window region: its pixels are scored under the override alone and
    /// excluded from the rest of the frame, which decides the frame. Here 2 of the window's 20 drawn pixels are off
    /// by 160 (0.9 within, a mean of 16): it fails under TST-010 and passes with
    /// `inventory = { within = 0.9, mean = 20 }`.
    #[test]
    fn q2044_a_window_region_override_is_applied() {
        let (windows, drawn, categories) = q2044_window();
        let reference = q2044_frame(10, 4);
        let run = q2044_changed(&reference, |x, y| y == 0 && (2..4).contains(&x));
        let scored = |tolerance: &Tolerance| {
            score(
                &reference,
                &run,
                Some(&categories),
                &windows,
                1,
                Some(&drawn),
                tolerance,
            )
            .unwrap()
        };
        let (total, regions) = scored(&Tolerance::default());
        assert_eq!(regions["inventory"].within, 0.9);
        assert!(!regions["inventory"].passed && !total.passed);

        let overridden: Tolerance = toml::from_str(
            "regions = { inventory = { within = 0.9, mean = 20, reason = 'triage: synthetic preview flips, 9.5% off' } }",
        )
        .unwrap();
        overridden
            .validate_with_windows(|name| name == "inventory")
            .unwrap();
        let (total, regions) = scored(&overridden);
        assert!(regions["inventory"].passed);
        let rest = total.rest.as_ref().unwrap();
        assert_eq!((rest.pixels, rest.within), (20, 1.0));
        assert!(total.passed && total.within == 0.95);
        let json = serde_json::to_value(&regions["inventory"]).unwrap();
        assert_eq!(json["tolerance"]["within"], 0.9);
        assert_eq!(json["rect_pixels"], 24);
        assert_eq!(json["world_pixels"], 4);
        assert!(
            serde_json::to_value(&regions["terrain"])
                .unwrap()
                .get("rect_pixels")
                .is_none()
        );
    }

    /// Q-2044: a session capture's `tolerance.regions` may name a window region the run's registry has; another name
    /// is refused before the run.
    #[test]
    fn q2044_an_unknown_window_override_is_refused() -> Result<()> {
        let (_folder, recording) = q1771_session(
            "tolerance = { regions = { inventory = { within = 0.98, reason = 'triage' } } }\n",
            "",
        )?;
        check_window_tolerances(&recording, |name| name == "inventory")?;
        let error = check_window_tolerances(&recording, |name| name == "bag")
            .err()
            .ok_or("an unknown window must be refused")?;
        assert!(
            error
                .to_string()
                .contains("unknown category or window `inventory`"),
            "{error}"
        );
        Ok(())
    }

    /// Q-2044: a setup capture's own `capture.toml` (with `start.toml` and `steps.toml` beside it) may name a window
    /// region in `tolerance.regions`. It passes the parse the capture runner uses, reaches the recording unchanged,
    /// and the run's registry check accepts a window the registry has and refuses one it does not.
    #[test]
    fn q2044_a_capture_toml_window_override_reaches_the_registry_check() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let dir = folder.path();
        fs::write(
            dir.join("start.toml"),
            "[session.start]\n[session.start.character]\n\
             race = 1\nclass = 1\nlevel = 2\nzone = 1\nposition = [5, 0, 5]\nheading = 0\n",
        )?;
        fs::write(
            dir.join("steps.toml"),
            "[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\n",
        )?;
        let (capture, warnings) = cs_engine::capture::model::parse(
            b"kind = 'screenshot'\nviewport = { width = 1024, height = 768 }\n\
              tolerance = { regions = { object = { within = 0.979, reason = 'sway, two recordings' }, \
              inventory = { within = 0.973, reason = 'triage: synthetic preview flips' } } }\n",
        )?;
        let recording = Recording::read_sidecars(
            dir,
            capture,
            "synthetic-window".into(),
            Some("image.png".into()),
            warnings,
        )?;
        let tolerance = recording
            .manifest
            .tolerance
            .as_ref()
            .ok_or("the capture's tolerance reaches the recording")?;
        assert_eq!(tolerance.region("inventory").map(|t| t.within), Some(0.973));
        assert_eq!(tolerance.region("object").map(|t| t.within), Some(0.979));
        check_window_tolerances(&recording, |name| name == "inventory")?;
        let error = check_window_tolerances(&recording, |name| name == "bag")
            .err()
            .ok_or("a window the registry does not have must be refused")?;
        assert!(
            error
                .to_string()
                .contains("unknown category or window `inventory`"),
            "{error}"
        );
        Ok(())
    }

    /// Q-2044: a fully opaque window, which draws every pixel of its rectangle, scores as before: the same regions,
    /// pixels and scores as its whole rectangle, with none of it the world's.
    #[test]
    fn q2044_fully_opaque_windows_score_as_before() {
        let (windows, _, categories) = q2044_window();
        let opaque = DrawnWindows {
            windows: vec![DrawnWindow::from_mask(
                "inventory",
                [2, 0, 8, 4],
                (10, 4),
                |_, _| true,
            )],
        };
        let reference = q2044_frame(10, 4);
        let run = q2044_changed(&reference, |x, y| (x + y) % 3 == 0);
        let tolerance = Tolerance::default();
        let (total, drawn) = score(
            &reference,
            &run,
            Some(&categories),
            &windows,
            1,
            Some(&opaque),
            &tolerance,
        )
        .unwrap();
        let (before_total, before) =
            score(&reference, &run, Some(&categories), &windows, 1, None, &tolerance).unwrap();
        let summary = |regions: &BTreeMap<String, Score>| {
            regions
                .iter()
                .map(|(name, score)| (name.clone(), score.pixels, score.within, score.mean, score.passed))
                .collect::<Vec<_>>()
        };
        assert_eq!(summary(&drawn), summary(&before));
        assert_eq!(
            (total.pixels, total.within, total.passed),
            (before_total.pixels, before_total.within, before_total.passed)
        );
        assert_eq!(drawn["inventory"].world_pixels, Some(0));
    }

    /// Q-2044 (REF-034): through the report, a window's region in `scores.json` counts the pixels its window drew:
    /// the run's world differs behind the window's transparent right half, which fails the world, not the window. A
    /// window that drew none of its rectangle keeps its region, with no pixels.
    #[test]
    fn q2044_report_scores_follow_the_drawn_pixels() -> Result<()> {
        let (_folder, recording) = q1767_session("")?;
        let windows = q1767_window();
        let run = q2044_changed(&q1767_black(), |x, _| x >= 2);
        let drawn = DrawnWindows {
            windows: vec![DrawnWindow::from_mask("panel", [0, 0, 4, 2], (4, 2), |x, _| {
                x < 2
            })],
        };
        let (passed, scores, _) = replay_rest_drawn(&recording, &run, &windows, Some(&drawn))?;
        assert!(!passed);
        let panel = &scores["frames"][0]["regions"]["panel"];
        assert_eq!(panel["pixels"], 4);
        assert_eq!(panel["rect_pixels"], 8);
        assert_eq!(panel["world_pixels"], 4);
        assert_eq!(panel["passed"], true);
        let world = &scores["frames"][0]["regions"]["unclassified"];
        assert_eq!(
            (world["pixels"].as_u64(), world["passed"].as_bool()),
            (Some(4), Some(false))
        );
        let none = DrawnWindows {
            windows: vec![DrawnWindow::from_mask("panel", [0, 0, 4, 2], (4, 2), |_, _| {
                false
            })],
        };
        let (_, scores, _) = replay_rest_drawn(&recording, &run, &windows, Some(&none))?;
        let panel = &scores["frames"][0]["regions"]["panel"];
        assert_eq!(
            (panel["pixels"].as_u64(), panel["world_pixels"].as_u64()),
            (Some(0), Some(8))
        );
        Ok(())
    }

    /// Q-2044: `categories.png` follows the partition: inside the window's rectangle, its transparent hole shows the
    /// world categories beneath, and its drawn pixels the window's colour.
    #[test]
    fn q2044_categories_image_shows_the_world_through_the_hole() -> Result<()> {
        let (windows, drawn, categories) = q2044_window();
        let image = q2044_frame(10, 4);
        let out = tempfile::tempdir()?;
        write_categories(
            out.path(),
            &image,
            Some(&categories),
            &Stack::new(&windows, 1, Some(&drawn)),
        )?;
        let (written, _) = images::read_png(&out.path().join("categories.png"))?;
        let colour = |x: usize, y: usize| {
            let at = (y * 10 + x) * 4;
            <[u8; 4]>::try_from(&written.rgba[at..at + 4]).unwrap()
        };
        let window = WorldCategory::Unclassified.colour();
        assert_eq!(colour(4, 1), WorldCategory::Terrain.colour());
        assert_eq!(colour(5, 2), WorldCategory::Sky.colour());
        assert_eq!(colour(3, 1), window);
        assert_eq!(colour(6, 1), window);
        assert_eq!(colour(0, 0), WorldCategory::Terrain.colour());
        assert_eq!(colour(9, 3), WorldCategory::Sky.colour());
        Ok(())
    }

    /// Q-1978 (REF-034): a window's pixels are all scored, the world seen through a translucent part of it included:
    /// where the run's world behind the window differs from the recorded one, the window's region fails on its
    /// pixels, and nothing is listed as masked.
    #[test]
    fn q1978_window_pixels_behind_a_translucent_area_are_scored() -> Result<()> {
        let (_folder, recording) = q1767_session("")?;
        let windows = q1767_window();
        let (passed, scores) = replay_rest(&recording, &q1767_black(), &windows)?;
        assert!(passed, "{scores}");
        // The window's body is opaque on the left and translucent on the right, where the run's world shows
        // differently from the recorded one.
        let mut run = q1767_black();
        for x in [2, 3, 6, 7] {
            run.rgba[x * 4..x * 4 + 3].copy_from_slice(&[90, 140, 200]);
        }
        let (passed, scores) = replay_rest(&recording, &run, &windows)?;
        assert!(!passed, "{scores}");
        let frame = &scores["frames"][0];
        let panel = &frame["regions"]["panel"];
        assert_eq!(
            (panel["pixels"].as_u64(), panel["passed"].as_bool()),
            (Some(8), Some(false)),
            "{scores}"
        );
        assert!(frame.get("mask_reasons").is_none(), "{scores}");
        assert!(frame.get("masks").is_none(), "{scores}");
        Ok(())
    }

    /// Q-1978 (REF-034): a log window's lines and its scroll track are scored like the rest of the window: a
    /// difference only in the lines, or only in the track, fails the window's region.
    #[test]
    fn q1978_log_lines_and_scroll_track_are_scored() -> Result<()> {
        let (_folder, recording) = q1767_session("")?;
        // `chat` spans the frame: its lines in columns 0 to 2, its scroll bar in column 3 (the up button in the top
        // row, the track below it).
        let windows = [Window {
            name: "chat".into(),
            rect: [0, 0, 4, 2],
        }];
        for (what, pixel) in [("a line", 1), ("the track", 7)] {
            let mut run = q1767_black();
            run.rgba[pixel * 4] = 255;
            run.rgba[pixel * 4 + 1] = 255;
            let (passed, scores) = replay_rest(&recording, &run, &windows)?;
            assert!(!passed, "{what}: {scores}");
            let chat = &scores["frames"][0]["regions"]["chat"];
            assert_eq!(
                (chat["pixels"].as_u64(), chat["passed"].as_bool()),
                (Some(8), Some(false)),
                "{what}: {scores}"
            );
        }
        Ok(())
    }

    /// Q-1979 (REF-034): with no UI-only compare, a checkpoint whose frame shows windows scores the world outside
    /// them too: a world difference beside the window fails the checkpoint in its world region.
    #[test]
    fn q1979_ui_checkpoint_scores_the_world_outside_the_windows() -> Result<()> {
        let (_folder, recording) = q1767_session("")?;
        let windows = [Window {
            name: "panel".into(),
            rect: [0, 0, 2, 2],
        }];
        let mut run = q1767_black();
        for x in [2, 3, 6, 7] {
            run.rgba[x * 4] = 200;
        }
        let (passed, scores) = replay_rest(&recording, &run, &windows)?;
        assert!(!passed, "{scores}");
        let frame = &scores["frames"][0];
        assert_eq!(frame["total"]["pixels"].as_u64(), Some(8), "{scores}");
        assert_eq!(frame["regions"]["panel"]["passed"], true, "{scores}");
        let world = &frame["regions"]["unclassified"];
        assert_eq!(
            (world["pixels"].as_u64(), world["passed"].as_bool()),
            (Some(4), Some(false)),
            "{scores}"
        );
        Ok(())
    }

    /// Q-1970 (REF-034): a session reference that is RGBA with alpha 255 in every pixel is compared on RGB only, so
    /// a run whose framebuffer alpha is 198 passes; with one reference pixel at 254 the alpha is compared and fails.
    #[test]
    fn q1970_report_compares_an_opaque_rgba_reference_on_rgb_only() -> Result<()> {
        let (folder, recording) = q1767_session("")?;
        let mut image = q1767_black();
        for [_, _, _, alpha] in image.rgba.as_chunks_mut::<4>().0 {
            *alpha = 198;
        }
        let replay = || -> Result<bool> {
            let out = tempfile::tempdir()?;
            let mut report = Report::new(&recording, out.path())?;
            for tick in 0..12 {
                if report.observe("world", &[], tick)? {
                    let run = Run {
                        image: &image,
                        categories: None,
                        windows: &[],
                        drawn: None,
                    };
                    report.frame(tick, run)?;
                }
            }
            Ok(report.finish(&[], None)?.passed)
        };
        assert!(replay()?);
        let mut reference = image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 0, 255]));
        reference.put_pixel(0, 0, image::Rgba([0, 0, 0, 254]));
        reference.save(folder.path().join("frames/frame-00010.png"))?;
        assert!(!replay()?);
        Ok(())
    }

    /// REF-004 (Q-1960): a session capture may name its client; the runner reads it, and the replay's manifest
    /// accepts it.
    #[test]
    fn ref_004_session_captures_may_name_their_client() -> Result<()> {
        q1771_session("client = 'client-1298'\n", "")?;
        Ok(())
    }

    /// A synthetic session at 20 frames per second with one still, `rest`, compared at tick 10 against a black
    /// 4 × 2 frame; `start` adds lines to `[session.start]`.
    fn q1767_session(start: &str) -> Result<(tempfile::TempDir, Recording)> {
        q1771_session("", start)
    }

    /// [`q1767_session`] with `root` keys at the top of its `capture.toml`.
    fn q1771_session(root: &str, start: &str) -> Result<(tempfile::TempDir, Recording)> {
        let folder = tempfile::tempdir()?;
        let dir = folder.path();
        fs::create_dir_all(dir.join("frames"))?;
        fs::write(
            dir.join("capture.toml"),
            format!(
                "{root}id = \"synthetic\"\nkind = \"session\"\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
                 video = \"frames/frame-%05d.png\"\n[session.start]\n{start}\
                 character = {{ race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }}\n"
            ),
        )?;
        fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nrest,0.5,10,still,0,20\n",
        )?;
        fs::write(
            dir.join("steps.toml"),
            "[[step]]\nt = 0.5\naction = 'mark'\nname = 'rest'\n",
        )?;
        fs::write(dir.join("frames.csv"), "file,t\nframes/frame-00010.png,0.5\n")?;
        image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 0, 255]))
            .save(dir.join("frames/frame-00010.png"))?;
        fs::write(dir.join("traffic.csv"), "t,direction,message,fields,bundled\n")?;
        let recording = Recording::read(dir, false)?;
        Ok((folder, recording))
    }

    /// The `bag` region's `open`, `passed` and `failure` in a checkpoint's `scores.json`.
    fn bag_not_open(scores: &serde_json::Value) -> (Option<bool>, Option<bool>, Option<&str>) {
        let bag = &scores["frames"][0]["regions"]["bag"];
        (
            bag["open"].as_bool(),
            bag["passed"].as_bool(),
            bag["failure"].as_str(),
        )
    }

    /// REF-034 (Q-1769, Q-1771, Q-1980): the windows a frame shows come from `recording.json`'s list for the frame,
    /// else `capture.toml`'s `windows`, else the run's own. A window `capture.toml`'s names-only list gives that the
    /// run does not have open fails the checkpoint as `WINDOW_NOT_OPEN`, reported with `open = false`, no pixels and
    /// under the frame's `closed`, though every pixel of the frame matches.
    #[test]
    fn q1980_a_names_only_listed_window_the_run_does_not_open_fails_window_not_open() -> Result<()> {
        let (_folder, recording) = q1771_session("windows = ['panel', 'bag']\n", "")?;
        let panel = q1767_window();
        let (passed, scores) = replay_rest(&recording, &q1767_black(), &panel)?;
        assert!(!passed, "{scores}");
        assert_eq!(scores["status"], "failed", "{scores}");
        assert_eq!(
            bag_not_open(&scores),
            (Some(false), Some(false), Some(WINDOW_NOT_OPEN)),
            "{scores}"
        );
        let frame = &scores["frames"][0];
        assert_eq!(frame["regions"]["bag"]["pixels"], 0, "{scores}");
        assert_eq!(frame["regions"]["panel"]["open"], true, "{scores}");
        assert_eq!(frame["regions"]["panel"]["passed"], true, "{scores}");
        assert!(frame["regions"]["panel"].get("failure").is_none(), "{scores}");
        assert_eq!(frame["closed"][0]["name"], "bag", "{scores}");

        // An empty name is refused when the recording is read.
        let error = q1771_session("windows = ['panel', '']\n", "")
            .err()
            .ok_or("an empty window name must be refused")?;
        assert!(error.to_string().contains("windows"), "{error}");
        Ok(())
    }

    /// REF-034 (Q-1769, Q-1980): a window `recording.json` lists for the frame with its rectangle that the run does
    /// not have open fails the checkpoint as `WINDOW_NOT_OPEN`, its region over the listed rectangle, though the
    /// pixels there match.
    #[test]
    fn q1980_a_listed_window_with_a_rectangle_the_run_does_not_open_fails_window_not_open() -> Result<()> {
        let (folder, recording) = q1771_session("", "")?;
        json(
            &folder.path().join("recording.json"),
            &serde_json::json!({
                "windows": { "frames/frame-00010.png": [{ "name": "bag", "rect": [2, 0, 4, 2] }] }
            }),
        )?;
        let small = [Window {
            name: "panel".into(),
            rect: [0, 0, 2, 2],
        }];
        let (passed, scores) = replay_rest(&recording, &q1767_black(), &small)?;
        assert!(!passed, "{scores}");
        assert_eq!(scores["status"], "failed", "{scores}");
        assert_eq!(
            bag_not_open(&scores),
            (Some(false), Some(false), Some(WINDOW_NOT_OPEN)),
            "{scores}"
        );
        assert_eq!(scores["frames"][0]["regions"]["bag"]["pixels"], 4, "{scores}");
        assert_eq!(
            scores["frames"][0]["closed"][0]["rect"],
            serde_json::json!([2, 0, 4, 2]),
            "{scores}"
        );
        assert_eq!(
            scores["frames"][0]["regions"]["panel"]["passed"], true,
            "{scores}"
        );
        Ok(())
    }

    /// REF-034 (Q-1980): a listed window the run has open is a region over the run's rectangle for it, not the
    /// list's: with `capture.toml`'s names-only list and with `recording.json`'s rectangle elsewhere, it passes on the
    /// run's own pixels and is not reported closed.
    #[test]
    fn q1980_a_listed_window_the_run_opens_is_scored_over_the_run_rectangle() -> Result<()> {
        let (folder, recording) = q1771_session("windows = ['bag']\n", "")?;
        let bag = [Window {
            name: "bag".into(),
            rect: [0, 0, 1, 2],
        }];
        let check = |scores: &serde_json::Value| {
            let frame = &scores["frames"][0];
            let region = &frame["regions"]["bag"];
            assert_eq!(
                (
                    region["open"].as_bool(),
                    region["pixels"].as_u64(),
                    region["passed"].as_bool()
                ),
                (Some(true), Some(2), Some(true)),
                "{scores}"
            );
            assert!(region.get("failure").is_none(), "{scores}");
            assert!(frame.get("closed").is_none(), "{scores}");
        };
        let (passed, scores) = replay_rest(&recording, &q1767_black(), &bag)?;
        assert!(passed, "{scores}");
        check(&scores);
        json(
            &folder.path().join("recording.json"),
            &serde_json::json!({
                "windows": { "frames/frame-00010.png": [{ "name": "bag", "rect": [2, 0, 4, 2] }] }
            }),
        )?;
        let (passed, scores) = replay_rest(&recording, &q1767_black(), &bag)?;
        assert!(passed, "{scores}");
        check(&scores);
        Ok(())
    }

    /// The text-edge tests' 200 by 10 frame, one colour.
    fn text_edge_frame() -> RgbaImage {
        q2044_frame(200, 10)
    }

    /// Two windows side by side, each drawn over all of its 1000 pixels: `strip`, [0, 0, 100, 10], with one glyph
    /// over [10, 2, 15, 8], and `bar`, [100, 0, 200, 10], with no text.
    fn text_edge_windows() -> (Vec<Window>, DrawnWindows) {
        let windows = vec![
            Window {
                name: "strip".into(),
                rect: [0, 0, 100, 10],
            },
            Window {
                name: "bar".into(),
                rect: [100, 0, 200, 10],
            },
        ];
        let drawn = DrawnWindows {
            windows: vec![
                DrawnWindow::from_mask("strip", [0, 0, 100, 10], (200, 10), |_, _| true)
                    .with_glyphs(vec![[10, 2, 15, 8]]),
                DrawnWindow::from_mask("bar", [100, 0, 200, 10], (200, 10), |_, _| true),
            ],
        };
        (windows, drawn)
    }

    /// The 11 pixels just outside the glyph's left and right edges, one pixel from it: 0.011 of `strip`.
    fn letter_edges() -> Vec<(usize, usize)> {
        (2..8).map(|y| (9, y)).chain((2..7).map(|y| (15, y))).collect()
    }

    /// `image` with the red channel of each pixel of `at` raised by 20, past TST-010's channel threshold of 8.
    fn text_edge_changed(image: &RgbaImage, at: &[(usize, usize)]) -> RgbaImage {
        let mut changed = image.clone();
        for &(x, y) in at {
            changed.rgba[(y * image.width as usize + x) * 4] += 20;
        }
        changed
    }

    /// The run's frame `run` scored against [`text_edge_frame`] with [`text_edge_windows`] open.
    fn text_edge_score(run: &RgbaImage, drawn: &DrawnWindows) -> (Score, BTreeMap<String, Score>) {
        let (windows, _) = text_edge_windows();
        score(
            &text_edge_frame(),
            run,
            None,
            &windows,
            2,
            Some(drawn),
            &Tolerance::default(),
        )
        .unwrap()
    }

    /// REF-034 (#67 19825): a window region whose every failing pixel lies one pixel from a glyph its window drew,
    /// at a score of 0.011, stays failing and is marked `text_edges`; the same failure without the glyphs is not.
    #[test]
    fn ref_034_a_window_failing_on_its_glyph_edges_is_marked_text_edges() {
        let (_, drawn) = text_edge_windows();
        let run = text_edge_changed(&text_edge_frame(), &letter_edges());
        let (total, regions) = text_edge_score(&run, &drawn);
        let strip = &regions["strip"];
        assert!((strip.score - 0.011).abs() < 1e-9, "{}", strip.score);
        assert!(!strip.passed);
        assert!(strip.text_edges);
        assert_eq!(serde_json::to_value(strip).unwrap()["text_edges"], true);
        let bar = &regions["bar"];
        assert!(bar.passed && !bar.text_edges);
        assert!(serde_json::to_value(bar).unwrap().get("text_edges").is_none());
        // The whole frame passes: 11 of its 2000 pixels.
        assert!(total.passed && !total.text_edges);

        let mut plain = drawn.clone();
        plain.windows[0].glyphs.clear();
        let (_, regions) = text_edge_score(&run, &plain);
        assert!(!regions["strip"].passed && !regions["strip"].text_edges);
    }

    /// REF-034 (#67 19825): the same letter-edge failure with one failing pixel away from the text is not marked.
    #[test]
    fn ref_034_one_failing_pixel_away_from_text_leaves_the_region_unmarked() {
        let (_, drawn) = text_edge_windows();
        let mut at = letter_edges();
        at.push((60, 5));
        let (_, regions) = text_edge_score(&text_edge_changed(&text_edge_frame(), &at), &drawn);
        let strip = &regions["strip"];
        assert!((strip.score - 0.012).abs() < 1e-9, "{}", strip.score);
        assert!(!strip.passed && !strip.text_edges);
    }

    /// REF-034 (#67 19825): a failure on the glyph's edges alone above `TEXT_EDGE_MAX` (0.026 of the region) is not
    /// marked.
    #[test]
    fn ref_034_a_letter_edge_failure_above_text_edge_max_is_not_marked() {
        let (_, drawn) = text_edge_windows();
        let ring: Vec<_> = (9..16)
            .flat_map(|x| [(x, 1), (x, 8)])
            .chain((2..8).flat_map(|y| [(9, y), (15, y)]))
            .collect();
        assert_eq!(ring.len(), 26);
        let (_, regions) = text_edge_score(&text_edge_changed(&text_edge_frame(), &ring), &drawn);
        let strip = &regions["strip"];
        assert!((strip.score - 0.026).abs() < 1e-9, "{}", strip.score);
        assert!(strip.score > TEXT_EDGE_MAX);
        assert!(!strip.passed && !strip.text_edges);
    }

    /// REF-034 (#67 19825): a passing region is never marked, though its few failing pixels are all letter edges.
    #[test]
    fn ref_034_a_passing_region_is_never_marked_text_edges() {
        let (_, drawn) = text_edge_windows();
        let edges = letter_edges();
        let (total, regions) = text_edge_score(&text_edge_changed(&text_edge_frame(), &edges[..5]), &drawn);
        assert!(regions["strip"].passed && !regions["strip"].text_edges);
        assert!(total.passed && !total.text_edges);
        let (_, regions) = text_edge_score(&text_edge_frame(), &drawn);
        assert!(regions.values().all(|region| region.passed && !region.text_edges));
    }

    /// REF-034 (#67 19825): a tint over the whole window, inside the channel threshold but past the mean, with the
    /// letter-edge failure on top, is a real fault: the region without the letter-edge pixels still fails, so it is
    /// not marked.
    #[test]
    fn ref_034_a_tint_past_the_mean_with_letter_edges_is_not_marked() {
        let (_, drawn) = text_edge_windows();
        let mut run = text_edge_frame();
        for (index, pixel) in run.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if index % 200 < 100 {
                pixel[1] += 3;
            }
        }
        let (_, regions) = text_edge_score(&text_edge_changed(&run, &letter_edges()), &drawn);
        let strip = &regions["strip"];
        assert!(
            strip.score <= TEXT_EDGE_MAX && strip.mean[1] > 2.0,
            "{:?}",
            strip.mean
        );
        assert!(!strip.passed && !strip.text_edges);
    }

    /// Replays the `rest` still of `recording` with the run showing `image` and [`text_edge_windows`] at every
    /// tick, and returns what the report found, the checkpoint's `scores.json` and the `summary.json`.
    fn replay_text_edges(
        recording: &Recording,
        image: &RgbaImage,
    ) -> Result<(Outcome, serde_json::Value, serde_json::Value)> {
        let (windows, drawn) = text_edge_windows();
        let out = tempfile::tempdir()?;
        let mut report = Report::new(recording, out.path())?;
        for tick in 0..12 {
            if report.observe("world", &windows, tick)? {
                let run = Run {
                    image,
                    categories: None,
                    windows: &windows,
                    drawn: Some(&drawn),
                };
                report.frame(tick, run)?;
            }
        }
        let outcome = report.finish(&[], None)?;
        let read = |file: &str| -> Result<serde_json::Value> {
            Ok(serde_json::from_slice(&fs::read(out.path().join(file))?)?)
        };
        Ok((outcome, read("rest/scores.json")?, read("summary.json")?))
    }

    /// REF-034 (#67 19825): through the report, a letter-edge failure keeps its region and the checkpoint failing,
    /// marks the region `text_edges` in `scores.json` and the summary, and is counted apart: the summary counts the
    /// text-edge regions and says when they are the only failures. A real fault in another window is not counted
    /// with them, and ends "only text edges".
    #[test]
    fn ref_034_report_marks_text_edge_regions_and_counts_them_apart() -> Result<()> {
        let (folder, recording) = q1767_session("")?;
        let reference = text_edge_frame();
        image::RgbaImage::from_raw(200, 10, reference.rgba.clone())
            .ok_or("synthetic frame")?
            .save(folder.path().join("frames/frame-00010.png"))?;

        let (outcome, scores, summary) =
            replay_text_edges(&recording, &text_edge_changed(&reference, &letter_edges()))?;
        assert_eq!(
            outcome,
            Outcome {
                passed: false,
                text_edge_regions: 1,
                only_text_edges: vec!["strip".into()],
            }
        );
        assert_eq!(scores["status"], "failed", "{scores}");
        assert_eq!(scores["text_edge_regions"], 1, "{scores}");
        let strip = &scores["frames"][0]["regions"]["strip"];
        assert_eq!(strip["passed"], false, "{scores}");
        assert_eq!(strip["text_edges"], true, "{scores}");
        assert!(
            scores["frames"][0]["regions"]["bar"].get("text_edges").is_none(),
            "{scores}"
        );
        assert_eq!(summary["passed"], false, "{summary}");
        assert_eq!(summary["text_edge_regions"], 1, "{summary}");
        assert_eq!(summary["only_text_edges"], true, "{summary}");
        let largest = summary["largest_differences"].as_array().unwrap();
        let entry = largest.iter().find(|entry| entry["region"] == "strip").unwrap();
        assert_eq!(entry["passed"], false, "{summary}");
        assert_eq!(entry["text_edges"], true, "{summary}");

        // A real fault in `bar`: a green tint of 3 over it, inside the channel threshold but past the mean, which
        // leaves the frame's total passing, so only the region tells the report it is not text edges alone.
        let mut tinted = reference.clone();
        for (index, pixel) in tinted.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if index % 200 >= 100 {
                pixel[1] += 3;
            }
        }
        let (outcome, scores, summary) =
            replay_text_edges(&recording, &text_edge_changed(&tinted, &letter_edges()))?;
        assert_eq!(scores["frames"][0]["total"]["passed"], true, "{scores}");
        assert_eq!(
            outcome,
            Outcome {
                passed: false,
                text_edge_regions: 1,
                only_text_edges: vec![],
            }
        );
        assert_eq!(scores["frames"][0]["regions"]["bar"]["passed"], false, "{scores}");
        assert_eq!(scores["text_edge_regions"], 1, "{scores}");
        assert_eq!(summary["text_edge_regions"], 1, "{summary}");
        assert_eq!(summary["only_text_edges"], false, "{summary}");

        let (outcome, _, summary) = replay_text_edges(&recording, &reference)?;
        assert_eq!(
            outcome,
            Outcome {
                passed: true,
                ..Outcome::default()
            }
        );
        assert_eq!(summary["text_edge_regions"], 0, "{summary}");
        assert_eq!(summary["only_text_edges"], false, "{summary}");
        Ok(())
    }
}
