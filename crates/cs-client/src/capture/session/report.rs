//! Score live frames using REF-010 tolerances and REF-014 alignment.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use cs_engine::{
    assets::Result,
    capture::{
        front::{At, Event},
        images,
        model::{MAX_TICKS, Rect, Tolerance},
    },
};
use cs_render::{
    RgbaImage,
    passes::categories::{CategoryImage, WorldCategory},
};
use serde::Serialize;

use super::model::{self, Checkpoint, Frame, Kind, Recording};

#[derive(Clone, Serialize)]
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
}

#[derive(Clone, Default)]
struct Differences {
    pixels: u64,
    within: u64,
    sums: [u64; 4],
}

impl Differences {
    fn add_pixel(&mut self, a: [u8; 4], b: [u8; 4], channel: u8) {
        let [ar, ag, ab, aa] = a;
        let [br, bg, bb, ba] = b;
        let difference = [ar.abs_diff(br), ag.abs_diff(bg), ab.abs_diff(bb), aa.abs_diff(ba)];
        self.pixels += 1;
        self.within += u64::from(difference.iter().all(|&d| d <= channel));
        for (sum, delta) in self.sums.iter_mut().zip(difference) {
            *sum += u64::from(delta);
        }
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
        }
    }
}

const WORLD_REGIONS: usize = WorldCategory::ALL.len();
const MASKED: usize = usize::MAX;

fn region_labels(
    y: usize,
    labels: &mut [usize],
    categories: Option<&[WorldCategory]>,
    windows: &[Window],
    masks: &[Rect],
) {
    labels.fill(WorldCategory::Unclassified as usize);
    if let Some(categories) = categories {
        for (label, &category) in labels.iter_mut().zip(categories) {
            *label = category as usize;
        }
    }

    let width = labels.len();
    // The window stack is front to back. Paint the back windows first.
    for (index, window) in windows.iter().enumerate().rev() {
        let [left, top, right, bottom] = window.rect;
        if (top..bottom).contains(&(y as i32)) {
            let clip = |x: i32| (x.max(0) as usize).min(width);
            if let Some(span) = labels.get_mut(clip(left)..clip(right)) {
                span.fill(WORLD_REGIONS + index);
            }
        }
    }
    for &Rect([x, top, w, h]) in masks {
        if (top..top.saturating_add(h)).contains(&(y as u32))
            && let Some(span) = labels.get_mut(x as usize..x.saturating_add(w) as usize)
        {
            span.fill(MASKED);
        }
    }
}

fn category_row(categories: Option<&CategoryImage>, width: usize, y: usize) -> Option<&[WorldCategory]> {
    categories?.pixels.get(y * width..(y + 1) * width)
}

fn score(
    reference: &RgbaImage,
    actual: &RgbaImage,
    categories: Option<&CategoryImage>,
    masks: &[Rect],
    windows: &[Window],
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
    let mut areas = vec![Differences::default(); WORLD_REGIONS + windows.len()];
    let mut total = Differences::default();
    let mut labels = vec![0; width];
    for (y, (reference, actual)) in reference
        .rgba
        .chunks_exact(width * 4)
        .zip(actual.rgba.chunks_exact(width * 4))
        .enumerate()
    {
        region_labels(y, &mut labels, category_row(categories, width, y), windows, masks);
        for ((&a, &b), &region) in reference
            .as_chunks::<4>()
            .0
            .iter()
            .zip(actual.as_chunks::<4>().0)
            .zip(&labels)
        {
            if let Some(area) = areas.get_mut(region) {
                area.add_pixel(a, b, tolerance.channel);
                total.add_pixel(a, b, tolerance.channel);
            }
        }
    }
    let names = WorldCategory::ALL.map(WorldCategory::name);
    let mut regions = BTreeMap::<String, Differences>::new();
    for (name, area) in names
        .into_iter()
        .map(str::to_owned)
        .chain(windows.iter().map(|w| {
            if names.contains(&w.name.as_str()) {
                format!("ui/{}", w.name)
            } else {
                w.name.clone()
            }
        }))
        .zip(areas)
    {
        if area.pixels == 0 {
            continue;
        }
        let region = regions.entry(name).or_default();
        region.pixels += area.pixels;
        region.within += area.within;
        for (sum, delta) in region.sums.iter_mut().zip(area.sums) {
            *sum += delta;
        }
    }
    Ok((
        total.score(tolerance),
        regions
            .into_iter()
            .map(|(name, diff)| (name, diff.score(tolerance)))
            .collect(),
    ))
}

fn write_categories(
    out: &Path,
    image: &RgbaImage,
    categories: Option<&CategoryImage>,
    masks: &[Rect],
    windows: &[Window],
) -> Result<()> {
    let width = image.width as usize;
    let palette = WorldCategory::ALL.map(WorldCategory::colour);
    let mut rgba = Vec::with_capacity(image.rgba.len());
    let mut labels = vec![0; width];
    for y in 0..image.height as usize {
        region_labels(y, &mut labels, category_row(categories, width, y), windows, masks);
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

fn world_masks([width, height]: [u32; 2], windows: &[Window]) -> Vec<Rect> {
    let windows: Vec<_> = windows
        .iter()
        .filter_map(|window| {
            let [left, top, right, bottom] = window.rect;
            let clip = |coordinate: i32, limit| (coordinate.max(0) as u32).min(limit);
            let (left, top, right, bottom) = (
                clip(left, width),
                clip(top, height),
                clip(right, width),
                clip(bottom, height),
            );
            (left < right && top < bottom).then_some([left, top, right, bottom])
        })
        .collect();
    let mut edges: Vec<_> = windows
        .iter()
        .flat_map(|&[_, top, _, bottom]| [top, bottom])
        .collect();
    edges.extend([0, height]);
    edges.sort_unstable();
    edges.dedup();
    let mut masks = Vec::new();
    for &[top, bottom] in edges.array_windows() {
        let mut spans: Vec<_> = windows
            .iter()
            .filter_map(|&[left, y, right, end]| (y <= top && bottom <= end).then_some((left, right)))
            .collect();
        spans.sort_unstable();
        let mut x = 0;
        for (left, right) in spans.into_iter().chain([(width, width)]) {
            if left > x {
                masks.push(Rect([x, top, left - x, bottom - top]));
            }
            x = x.max(right);
        }
    }
    masks
}

#[derive(Serialize)]
struct Compared {
    file: String,
    stock_time: f64,
    run_time: f64,
    windows: Vec<Window>,
    masks: Vec<[u32; 4]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mask_reasons: Vec<MaskReason>,
    artifacts: String,
    total: Score,
    regions: BTreeMap<String, Score>,
}

/// Q-1002 (REF-034): without start `stats`, the HP and MP numbers and fills are `vary`.
pub(super) const VITALS_VARY: &str = "HP and MP numbers and fills: the start state has no stats (Q-1002)";

#[derive(Serialize)]
struct MaskReason {
    rect: [u32; 4],
    reason: String,
}

struct Candidate {
    compared: Compared,
    image: RgbaImage,
    categories: Option<CategoryImage>,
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
    masks: Vec<(Rect, Option<&'a str>)>,
    reference: Option<(RgbaImage, bool)>,
    best: Option<Candidate>,
    /// REF-033 (Q-1746): the `arrive` step whose run arrival this frame's time counts from.
    anchor: Option<usize>,
    /// REF-034 (Q-1746): the `arrive` step a motion frame before it waits for; it is compared with the run's last
    /// frame before its own arrival.
    waiting: Option<usize>,
}

/// The run's last frame while it waits for an arrival a motion checkpoint spans (Q-1746).
struct Held {
    tick: u64,
    image: RgbaImage,
    categories: Option<CategoryImage>,
    windows: Vec<Window>,
    vary: Vec<Rect>,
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
                let (anchor, waiting) = if align.is_none_or(|align| align.event == Event::Action) {
                    arrival_clock(recording, checkpoint, frame)
                } else {
                    (None, None)
                };
                if let Some(step) = waiting {
                    report.spans.insert((step, index));
                }
                report.pending.insert(report.samples.len());
                report.samples.push(Sample {
                    checkpoint: index,
                    frame,
                    align,
                    masks: recording.masks(checkpoint, frame),
                    range: None,
                    reference: None,
                    best: None,
                    anchor,
                    waiting,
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
                // Q-1746: a frame waiting for an arrival is compared when the run arrives.
                if sample.waiting.is_some() {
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
    /// notes the span.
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
        let mut spans = BTreeMap::<usize, (f64, f64)>::new();
        for id in waiting {
            self.pending.remove(&id);
            let sample = self.samples.get_mut(id).ok_or("missing waiting report sample")?;
            let span = spans
                .entry(sample.checkpoint)
                .or_insert((sample.frame.t, sample.frame.t));
            *span = (span.0.min(sample.frame.t), span.1.max(sample.frame.t));
            match &held {
                Some(held) => {
                    sample.range = Some(held.tick..=held.tick);
                    self.compare(
                        id,
                        held.tick,
                        &held.image,
                        held.categories.as_ref(),
                        &held.windows,
                        &held.vary,
                    )?;
                }
                None => {
                    sample.range = Some(tick..=tick);
                    self.due.entry(tick).or_default().push(id);
                }
            }
        }
        let what = match self.recording.steps.get(step).map(|step| &step.action) {
            Some(model::Action::Arrive { what }) => what.name(),
            _ => "world",
        };
        for (checkpoint, (from, to)) in spans {
            let (run_tick, compared) = match &held {
                Some(held) => (held.tick, "the run's last frame before its own arrival"),
                None => (tick, "the run's arrival frame, as it drew none while waiting"),
            };
            let run_time = run_tick as f64 / self.rate;
            let entry = self
                .checkpoints
                .get_mut(checkpoint)
                .ok_or("missing waiting checkpoint")?;
            entry.waiting = Some(Waiting {
                recorded_from: from,
                recorded_to: to,
                run_time,
                note: format!(
                    "recorded frames from {from} s to {to} s wait for the {what} arrival at {t} s (step {}); \
                     compared with {compared}, at {run_time} s (Q-1746)",
                    step + 1
                ),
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

    pub fn has_scheduled_frames(&self) -> bool {
        !self.due.is_empty() || !self.active.is_empty()
    }

    /// Whether a frame compared at this tick (after [`Self::observe`]) is a `still` sampled on the session's own
    /// clock: the UI and world at rest (REF-030). A frame with its own `align` follows its event instead (REF-014).
    pub fn compares_timed_still(&self) -> bool {
        self.active.iter().any(|&id| {
            self.samples.get(id).is_some_and(|sample| {
                sample.align.is_none()
                    && self
                        .recording
                        .checkpoints
                        .get(sample.checkpoint)
                        .is_some_and(|checkpoint| checkpoint.kind == Kind::Still)
            })
        })
    }

    pub fn wants_categories(&self) -> bool {
        (!self.active.is_empty() || self.holding()) && self.recording.manifest.session.start.compare.is_none()
    }

    pub fn frame(
        &mut self,
        tick: u64,
        image: &RgbaImage,
        categories: Option<&CategoryImage>,
        windows: &[Window],
        vary: &[Rect],
    ) -> Result<()> {
        if self.holding() {
            self.held = Some(Held {
                tick,
                image: image.clone(),
                categories: categories.cloned(),
                windows: windows.to_vec(),
                vary: vary.to_vec(),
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
            if self.compare(id, tick, image, categories, windows, vary)? {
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
    fn compare(
        &mut self,
        id: usize,
        tick: u64,
        image: &RgbaImage,
        categories: Option<&CategoryImage>,
        windows: &[Window],
        vary: &[Rect],
    ) -> Result<bool> {
        let sample = self.samples.get_mut(id).ok_or("missing due report sample")?;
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
        let mut masks: Vec<_> = sample.masks.iter().map(|&(rect, _)| rect).collect();
        masks.extend(vary.iter().copied());
        if self.recording.manifest.session.start.compare.is_some() {
            masks.extend(world_masks([reference.width, reference.height], windows));
        }
        let (total, regions) = score(reference, &actual, categories, &masks, windows, &self.tolerance)?;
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
            masks: masks.iter().map(|mask| mask.0).collect(),
            mask_reasons: sample
                .masks
                .iter()
                .filter_map(|&(rect, reason)| {
                    Some(MaskReason {
                        rect: rect.0,
                        reason: reason?.into(),
                    })
                })
                .chain(vary.iter().map(|rect| MaskReason {
                    rect: rect.0,
                    reason: VITALS_VARY.into(),
                }))
                .collect(),
            artifacts,
            total,
            regions,
        };
        let mut candidate = Candidate {
            compared,
            image: actual,
            categories: None,
        };
        if sample
            .best
            .as_ref()
            .is_none_or(|best| candidate.rank() < best.rank())
        {
            candidate.categories = categories.cloned();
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
            let masks: Vec<_> = best.compared.masks.iter().copied().map(Rect).collect();
            images::write_artifacts(&out, &source, reference, &best.image, &masks).map_err(|error| {
                format!("could not write session artifacts in {}: {error}", out.display())
            })?;
            write_categories(
                &out,
                &best.image,
                best.categories.as_ref(),
                &masks,
                &best.compared.windows,
            )?;
            sample.reference = None;
            checkpoint.frames.push(best.compared);
            return Ok(true);
        }
        Ok(false)
    }

    pub fn finish(mut self, notes: &[String], interruption: Option<&str>) -> Result<bool> {
        let mut largest = vec![];
        let mut passed = self.pending.is_empty() && !self.has_scheduled_frames() && interruption.is_none();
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
                for (region, score) in &frame.regions {
                    let entry = worst
                        .entry(region.clone())
                        .or_insert((&frame.file, score.clone()));
                    if (entry.1.passed && !score.passed)
                        || (entry.1.passed == score.passed && score.score > entry.1.score)
                    {
                        *entry = (&frame.file, score.clone());
                    }
                }
            }
            checkpoint.reason = if unresolved {
                Some("replay ended before all aligned frames were compared")
            } else if !compared && checkpoint.frames.is_empty() && !checkpoint.skipped_frames.is_empty() {
                Some("frame milestone not reached")
            } else if !compared {
                Some("all pixels are masked")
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
            println!(
                "FAIL {} / {} / {} score {:.6} after {step}",
                self.recording.manifest.name(),
                entry.checkpoint,
                entry.region,
                entry.score.score
            );
        }
        json(
            &self.out.join("summary.json"),
            &serde_json::json!({
                "passed": passed,
                "setup_notes": notes,
                "interruption": interruption,
                "tolerance": self.tolerance,
                "checkpoints": self.checkpoints,
                "largest_differences": largest,
            }),
        )?;
        Ok(passed)
    }
}

/// REF-033 and REF-034 (Q-1746): for a frame on the session's clock, the `arrive` step its time counts from (the
/// last one after its checkpoint's step and at or before its time), or, for a motion frame before an arrival its
/// checkpoint spans, the `arrive` step it waits for.
fn arrival_clock(
    recording: &Recording,
    checkpoint: &Checkpoint,
    frame: &Frame,
) -> (Option<usize>, Option<usize>) {
    let time = match checkpoint.kind {
        Kind::Still => checkpoint.t + checkpoint.settle,
        Kind::Motion => frame.t.max(checkpoint.t),
    };
    let arrives = recording
        .steps
        .iter()
        .enumerate()
        .filter(|(_, step)| matches!(step.action, model::Action::Arrive { .. }));
    let end = checkpoint.t + checkpoint.settle;
    if checkpoint.kind == Kind::Motion
        && let Some((step, _)) = arrives
            .clone()
            .find(|(_, step)| time < step.t && checkpoint.t < step.t && step.t <= end)
    {
        return (None, Some(step));
    }
    let anchor = arrives
        .rev()
        .find(|&(index, step)| checkpoint.cause.is_none_or(|cause| index > cause) && step.t <= time)
        .map(|(index, _)| index);
    (anchor, None)
}

fn alignment(
    checkpoint: &Checkpoint,
    frame: &Frame,
    explicit: Option<&At>,
    origin: u64,
    cause: f64,
    rate: f64,
) -> Result<RangeInclusive<u64>> {
    let run_time = match checkpoint.kind {
        Kind::Still => checkpoint.t + checkpoint.settle,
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

    #[test]
    fn t_ref_02_masks_and_ranks_overlapping_windows_and_world() {
        let reference = RgbaImage {
            width: 4,
            height: 2,
            rgba: [0, 0, 0, 255].repeat(8),
        };
        let mut run = reference.clone();
        run.rgba[0] = 255; // masked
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
        let (total, scores) = score(
            &reference,
            &run,
            None,
            &[Rect([0, 0, 1, 1])],
            &windows,
            &Tolerance::default(),
        )
        .unwrap();
        assert_eq!(total.pixels, 7);
        assert_eq!(scores["front"].pixels, 3);
        assert_eq!(scores["back"].pixels, 2);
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
        };
        let frame = Frame {
            t: 2.05,
            file: "fixture".into(),
        };
        assert_eq!(
            alignment(&checkpoint, &frame, None, 59, 1.95, 30.0).unwrap(),
            62..=65
        );
        checkpoint.kind = Kind::Still;
        assert_eq!(
            alignment(&checkpoint, &frame, None, 59, 1.95, 30.0).unwrap(),
            91..=91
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
            "[[checkpoint]]\nname = \"door\"\nmask = []\nalign = { event = \"screen:loading\", dt = 0.0 }",
        );
        let states = run(&aligned);
        assert_eq!(ticks(&states, (true, false)), (30..40).collect::<Vec<_>>());
        assert!(ticks(&states, (true, true)).is_empty());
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
                    report.frame(tick, &image, None, &[], &[]).unwrap();
                }
            }
            assert!(report.finish(&[], None).unwrap());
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
}
