//! REF-020/021 screenshot reproduction and capture running.

mod effects;
mod scene;
mod settings;
mod sound;
mod timing;

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufWriter, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cs_engine::assets::{PrerequisiteMissing, Result, RuntimeProfile};
use cs_engine::capture::images;
use cs_engine::capture::model::{self as model, Capture, FilePattern, Kind, Rect, Tolerance};
use cs_pack_core::Resolver;
use cs_render::RenderSettings;
use cs_render::timing::FrameTimer;
use serde::{Deserialize, Serialize};

use scene::{Scene, Unavailable, check_prerequisites, side_file};
use settings::Settings;

pub fn screenshot(
    file: &Path,
    out: &Path,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    render: RenderSettings,
) -> Result<()> {
    let (capture, warnings) = read_capture(file).map_err(|error| format!("{}: {error}", file.display()))?;
    for warning in warnings {
        eprintln!("capture warning: {warning}");
    }
    if capture.kind() != Kind::Screenshot {
        return Err("--capture --out requires a screenshot capture".into());
    }
    let settings = Settings::from_values(render, &capture.settings, capture.zone.is_some())?;
    for key in &settings.ignored {
        eprintln!("capture warning: ignored setting {key}");
    }
    let image = (|| -> Result<_> {
        check_prerequisites(&capture, &resolver)?;
        Scene::new(&capture, resolver, profile, &settings)?.render(0.0)
    })()
    .map_err(|error| {
        if let Some(reason) = skip_reason(error.as_ref()) {
            format!("skipped: {reason}").into()
        } else {
            error
        }
    })?;
    images::write_png(out, &image)?;
    println!(
        "capture {}: {}x{} PNG written to {}",
        capture.id.as_deref().unwrap_or("viewer"),
        image.width,
        image.height,
        out.display(),
    );
    Ok(())
}

pub fn benchmark(
    file: &Path,
    seconds: Option<u32>,
    stats_path: Option<&Path>,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    render: RenderSettings,
) -> Result<()> {
    let (capture, warnings) = read_capture(file).map_err(|error| format!("{}: {error}", file.display()))?;
    for warning in warnings {
        eprintln!("capture warning: {warning}");
    }
    check_prerequisites(&capture, &resolver)?;
    let zone = capture
        .zone
        .as_deref()
        .ok_or("--bench-scene requires a world capture with a zone")?;
    let settings = Settings::from_values(render, &capture.settings, true)?;
    for key in &settings.ignored {
        eprintln!("capture warning: ignored setting {key}");
    }
    let mut scene = scene::WorldCapture::new(&capture, zone, resolver, profile, &settings, true)?;
    let mut csv = stats_path.map(crate::stats::Csv::open).transpose()?;
    let mut timer = FrameTimer::new(scene.gpu());
    let adapter = scene.gpu().adapter().get_info();
    let warmup = if seconds.is_some() {
        Duration::ZERO
    } else {
        crate::bench::WARM_UP
    };
    let run = seconds.map_or(crate::bench::RUN_TIME, |seconds| {
        Duration::from_secs(u64::from(seconds))
    });
    println!(
        "benchmark scene {} on {} ({:?}): {} s warm-up, {} s measured",
        capture.id.as_deref().unwrap_or(zone),
        adapter.name,
        adapter.backend,
        warmup.as_secs(),
        run.as_secs(),
    );
    // Compile the first frame's pipelines and finish its GPU work during setup.
    scene.benchmark_frame(Duration::ZERO, Duration::ZERO, &mut timer)?;
    let started = Instant::now();
    while started.elapsed() < warmup {
        scene.benchmark_frame(started.elapsed(), Duration::ZERO, &mut timer)?;
    }
    let measured = Instant::now();
    let mut samples = Vec::new();
    loop {
        let elapsed = measured.elapsed();
        if elapsed >= run && !samples.is_empty() {
            break;
        }
        let sample =
            scene.benchmark_frame(measured.duration_since(started) + elapsed, elapsed, &mut timer)?;
        let end = measured.elapsed().min(run);
        samples.push(sample.frame_ms);
        if let Some(csv) = &mut csv {
            csv.record(elapsed, end, sample, || scene.gauges())?;
        }
    }
    if let Some(csv) = &mut csv {
        csv.publish_through(run.as_secs(), &scene.gauges())?;
    }
    samples.sort_unstable_by(f64::total_cmp);
    println!(
        "{} measured frames: wall p99 {:.3} ms, max {:.3} ms",
        samples.len(),
        crate::stats::percentile(&samples, 99).ok_or("no measured frames")?,
        samples.last().ok_or("no measured frames")?,
    );
    Ok(())
}

pub fn run(
    dir: &Path,
    report_dir: &Path,
    filter: Option<&str>,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    render: RenderSettings,
) -> Result<()> {
    let mut report = Report::default();
    let files = discover(dir)?;
    let references = References {
        root: dir,
        files: &files,
        index: OnceCell::new(),
    };
    fs::create_dir_all(report_dir)?;
    for file in &files {
        let relative = file.strip_prefix(dir)?.display().to_string();
        let artifact_dir = format!("failures/capture-{:04}", report.captures.len());
        let bytes = read_manifest(file);
        let parsed = bytes
            .as_deref()
            .map_err(ToString::to_string)
            .and_then(model::parse);
        let entry = match parsed {
            Ok((capture, warnings)) => {
                let Some(id) = capture.id.as_deref() else {
                    report.push(Entry::invalid(relative, "capture is missing its id".into()));
                    continue;
                };
                if filter.is_some_and(|prefix| !id.starts_with(prefix)) {
                    continue;
                }
                if capture.kind.is_none() {
                    report.push(Entry::invalid(relative, "capture is missing its kind".into()));
                    continue;
                }
                let mut entry = Entry {
                    id: id.to_owned(),
                    file: relative,
                    notes: capture.notes.clone(),
                    tolerance: capture.tolerance.clone(),
                    warnings,
                    ..Entry::default()
                };
                let folder = file.parent().ok_or("capture file has no parent folder")?;
                if let Err(error) = run_capture(
                    &capture,
                    CaptureFiles {
                        folder,
                        references: &references,
                    },
                    &resolver,
                    &profile,
                    &render,
                    &mut entry,
                    Artifacts {
                        root: report_dir,
                        relative: &artifact_dir,
                    },
                ) {
                    if let Some(reason) = skip_reason(error.as_ref()) {
                        entry.status = Status::Skipped;
                        entry.reason = Some(reason);
                    } else {
                        entry.status = Status::Fail;
                        entry.reason = Some(error.to_string());
                    }
                }
                entry
            }
            Err(error) => {
                let id = bytes
                    .ok()
                    .and_then(|bytes| toml::from_slice::<CaptureId>(&bytes).ok()?.id);
                if let Some(id) = &id
                    && filter.is_some_and(|prefix| !id.starts_with(prefix))
                {
                    continue;
                }
                Entry {
                    id: id.unwrap_or_else(|| relative.clone()),
                    ..Entry::invalid(relative, error)
                }
            }
        };
        report.push(entry);
    }
    report.write(report_dir)?;
    println!("captures: {}", report.summary());
    if report.fail != 0 {
        return Err(format!("{} capture(s) failed; see {}", report.fail, report_dir.display()).into());
    }
    Ok(())
}

struct CaptureFiles<'a> {
    folder: &'a Path,
    references: &'a References<'a>,
}

fn run_capture(
    capture: &Capture,
    CaptureFiles { folder, references }: CaptureFiles<'_>,
    resolver: &Arc<Resolver>,
    profile: &RuntimeProfile,
    render: &RenderSettings,
    entry: &mut Entry,
    artifacts: Artifacts<'_>,
) -> Result<()> {
    let settings = Settings::from_values(render.clone(), &capture.settings, capture.zone.is_some())?;
    entry.ignored_settings = settings.ignored.clone();
    check_prerequisites(capture, resolver)?;
    if capture.kind() == Kind::Timing {
        let timing = timing::run(capture, folder, resolver, profile, &settings, references)?;
        if let Some(reason) = &timing.reason {
            entry.status = Status::Fail;
            entry.reason = Some(reason.clone());
        }
        entry.timing = Some(timing);
        return Ok(());
    }

    let default = Tolerance::default();
    let mut images = ImageRun {
        folder,
        scene: Scene::new(capture, Arc::clone(resolver), profile.clone(), &settings)?,
        tolerance: capture.tolerance.as_ref().unwrap_or(&default),
        masks: capture.mask.iter().map(|mask| mask.rect.rect()).collect(),
        stats: images::Stats::default(),
        artifacts,
        frames: &mut entry.frames,
    };
    let result = if let Some(sequence) = &capture.sequence {
        let pattern = FilePattern::parse(&sequence.files)?;
        let masks: BTreeMap<_, _> = capture
            .frames
            .iter()
            .flatten()
            .map(|frame| (frame.file.as_str(), frame.masks()))
            .collect();
        (0..sequence.count).try_for_each(|i| {
            let file = pattern.file(i);
            let mask = masks.get(file.as_str()).copied().unwrap_or_default();
            images.compare(&file, sequence.time(i), mask.iter().map(model::FrameMask::rect))
        })
    } else if let Some(frames) = &capture.frames {
        frames.iter().try_for_each(|frame| {
            images.compare(
                &frame.file,
                frame.t.ok_or("frames without sequence require a time t")?,
                frame.masks().iter().map(model::FrameMask::rect),
            )
        })
    } else {
        let file = screenshot_file(folder)?;
        images.compare(&file, 0.0, std::iter::empty())
    };
    entry.image = images.stats.metrics();
    result?;
    let failed = entry
        .frames
        .iter()
        .filter(|frame| frame.failure.is_some())
        .count();
    let compared = entry
        .frames
        .iter()
        .filter(|frame| !matches!(frame.status, Status::Skipped))
        .count();
    if failed != 0 {
        entry.status = Status::Fail;
        entry.reason = Some(format!("{failed} of {} image(s) differ", entry.frames.len()));
    } else if compared == 0 && !entry.frames.is_empty() {
        // A capture must compare at least one pixel somewhere (spec#46 default).
        entry.status = Status::Fail;
        entry.reason = Some("every frame is fully masked: nothing was compared".into());
    }
    Ok(())
}

struct Artifacts<'a> {
    root: &'a Path,
    relative: &'a str,
}

struct ImageRun<'a> {
    folder: &'a Path,
    scene: Scene<'a>,
    tolerance: &'a Tolerance,
    masks: Vec<Rect>,
    stats: images::Stats,
    artifacts: Artifacts<'a>,
    frames: &'a mut Vec<FrameReport>,
}

impl ImageRun<'_> {
    fn compare(&mut self, file: &str, t: f64, frame_mask: impl Iterator<Item = Rect>) -> Result<()> {
        let path = side_file(self.folder, file).map_err(|error| format!("reading {file:?}: {error}"))?;
        let (expected, has_alpha) =
            images::read_png(&path).map_err(|error| format!("reading {file:?}: {error}"))?;
        let mut actual = self
            .scene
            .render(t)
            .map_err(|error| format!("rendering {file:?} at {t}s: {error}"))?;
        if !has_alpha {
            images::drop_alpha(&mut actual);
        }
        let mask = self.masks.iter().copied().chain(frame_mask).collect::<Vec<_>>();
        let stats = images::compare(&expected, &actual, &mask, self.tolerance);
        let failure = match &stats {
            None => Some(format!(
                "expected {}x{}, rendered {}x{}",
                expected.width, expected.height, actual.width, actual.height
            )),
            // spec#46 default: a fully masked frame is not compared (see `fully_masked` below).
            Some(stats) if stats.metrics().is_none() => None,
            Some(stats) if !stats.matches(self.tolerance) => Some(format!(
                "need at least {}% of pixels within {}/255 per channel and a mean error at most {}/255 per channel",
                self.tolerance.within * 100.0,
                self.tolerance.channel,
                self.tolerance.mean,
            )),
            Some(_) => None,
        };
        let metrics = stats.as_ref().and_then(images::Stats::metrics);
        let masked_pixels = stats.as_ref().map(images::Stats::masked_pixels);
        // spec#46 default (REF-010, TST-010): a frame whose every pixel is masked is not compared, not failed.
        let fully_masked = failure.is_none() && stats.is_some() && metrics.is_none();
        if let Some(stats) = stats {
            self.stats.add(&stats);
        }
        let mut folder = None;
        if failure.is_some() {
            let relative = format!("{}/frame-{:04}", self.artifacts.relative, self.frames.len());
            images::write_artifacts(
                &self.artifacts.root.join(&relative),
                &path,
                &expected,
                &actual,
                &mask,
            )?;
            folder = Some(relative);
        }
        self.frames.push(FrameReport {
            file: file.to_owned(),
            t,
            status: if failure.is_some() {
                Status::Fail
            } else if fully_masked {
                Status::Skipped
            } else {
                Status::Pass
            },
            masked_pixels,
            metrics,
            failure,
            artifacts: folder,
        });
        Ok(())
    }
}

#[derive(Deserialize)]
struct CaptureId {
    id: Option<String>,
}

struct References<'a> {
    root: &'a Path,
    files: &'a [PathBuf],
    index: OnceCell<BTreeMap<String, Vec<PathBuf>>>,
}

impl References<'_> {
    fn get(&self, id: &str) -> Result<Capture> {
        let index = self.index.get_or_init(|| {
            let sibling = self.root.parent().map(|parent| parent.join("fx"));
            let sibling_files = sibling
                .filter(|folder| self.root.ends_with("sound") && folder.is_dir())
                .and_then(|folder| discover(&folder).ok())
                .unwrap_or_default();
            let mut index = BTreeMap::<String, Vec<PathBuf>>::new();
            for file in self.files.iter().chain(&sibling_files) {
                if let Ok(bytes) = read_manifest(file)
                    && let Ok(CaptureId { id: Some(id) }) = toml::from_slice(&bytes)
                {
                    index.entry(id).or_default().push(file.clone());
                }
            }
            index
        });
        match index.get(id).map(Vec::as_slice) {
            Some([file]) => Ok(read_capture(file)?.0),
            None => Err(PrerequisiteMissing(format!("capture {id}")).into()),
            _ => Err(format!("multiple captures have ID {id:?}").into()),
        }
    }
}

fn read_capture(path: &Path) -> Result<(Capture, Vec<String>)> {
    Ok(model::parse(&read_manifest(path)?)?)
}

fn read_manifest(path: &Path) -> Result<Vec<u8>> {
    let limit = model::MAX_CAPTURE_BYTES;
    let mut bytes = Vec::new();
    File::open(path)?.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err("capture file exceeds 1 MiB".into());
    }
    Ok(bytes)
}

fn discover(root: &Path) -> Result<Vec<PathBuf>> {
    let mut work = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(folder) = work.pop() {
        for item in fs::read_dir(&folder).map_err(|error| format!("{}: {error}", folder.display()))? {
            let item = item?;
            let kind = item.file_type()?;
            if kind.is_dir() {
                work.push(item.path());
            } else if kind.is_file() && item.file_name() == "capture.toml" {
                files.push(item.path());
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn screenshot_file(folder: &Path) -> Result<String> {
    if folder.join("expected.png").is_file() {
        return Ok("expected.png".into());
    }
    let mut png = None;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry
            .path()
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
            && entry.path().is_file()
        {
            if png.is_some() {
                return Err("multiple screenshot PNGs; name the reference expected.png".into());
            }
            png = Some(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "screenshot file name is not UTF-8")?,
            );
        }
    }
    png.ok_or_else(|| "capture folder has no reference PNG".into())
}

fn skip_reason(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut cause = error;
    loop {
        if let Some(reason) = cause.downcast_ref::<PrerequisiteMissing>() {
            return Some(reason.to_string());
        }
        if let Some(cs_profile::SourceError::NotFound(id)) = cause.downcast_ref::<cs_profile::SourceError>() {
            return Some(PrerequisiteMissing(id.clone()).to_string());
        }
        if let Some(reason) = cause.downcast_ref::<Unavailable>() {
            return Some(reason.to_string());
        }
        // I/O adapters can wrap the load error itself rather than just its source.
        cause = if let Some(io) = cause.downcast_ref::<std::io::Error>()
            && let Some(inner) = io.get_ref()
        {
            inner
        } else {
            cause.source()?
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_021_world_prerequisite_survives_assembly_context() {
        let id = "environment/synthetic.csenv".to_owned();
        let error = cs_world::assembly::Error::Asset {
            id: id.clone(),
            source: PrerequisiteMissing(id.clone()).into(),
        };
        assert_eq!(skip_reason(&error), Some(format!("prerequisite missing: {id}")));
    }
}

#[derive(Debug, Default, Serialize)]
struct Report {
    pass: usize,
    fail: usize,
    skip: usize,
    captures: Vec<Entry>,
}

#[derive(Debug, Default, Serialize)]
struct Entry {
    id: String,
    file: String,
    status: Status,
    reason: Option<String>,
    notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tolerance: Option<Tolerance>,
    warnings: Vec<String>,
    ignored_settings: Vec<String>,
    image: Option<images::Metrics>,
    frames: Vec<FrameReport>,
    timing: Option<timing::Comparison>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    #[default]
    Pass,
    Fail,
    Skipped,
}

#[derive(Debug, Serialize)]
struct FrameReport {
    file: String,
    t: f64,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    masked_pixels: Option<u64>,
    metrics: Option<images::Metrics>,
    failure: Option<String>,
    artifacts: Option<String>,
}

impl Entry {
    fn invalid(file: String, reason: String) -> Self {
        Self {
            id: file.clone(),
            file,
            status: Status::Fail,
            reason: Some(reason),
            ..Self::default()
        }
    }
}

impl Report {
    fn push(&mut self, entry: Entry) {
        match entry.status {
            Status::Pass => self.pass += 1,
            Status::Fail => self.fail += 1,
            Status::Skipped => self.skip += 1,
        }
        self.captures.push(entry);
    }

    fn summary(&self) -> String {
        format!("{} pass, {} fail, {} skip", self.pass, self.fail, self.skip)
    }

    fn write(&self, out: &Path) -> Result<()> {
        let mut md = format!("# Capture report\n\n{}\n", self.summary());
        for entry in &self.captures {
            let status = match entry.status {
                Status::Pass => "pass",
                Status::Fail => "fail",
                Status::Skipped => "skipped",
            };
            writeln!(md, "\n## {}\n\n**{status}**", markdown(&entry.id))?;
            if let Some(reason) = &entry.reason {
                writeln!(md, "\n{}", markdown(reason))?;
            }
            if let Some(tolerance) = &entry.tolerance {
                writeln!(
                    md,
                    "\nImage tolerance requires a matching fraction of {} within {}/255 per channel and a mean error of at most {}/255 per channel. {}",
                    tolerance.within,
                    tolerance.channel,
                    tolerance.mean,
                    markdown(&tolerance.reason),
                )?;
            }
            if let Some(image) = &entry.image {
                writeln!(md, "\n{}", image_summary(image))?;
            }
            for frame in &entry.frames {
                if let Some(masked) = frame.masked_pixels.filter(|&count| count > 0) {
                    writeln!(
                        md,
                        "\n- {} at {:.6}s had {masked} masked pixels.",
                        markdown(&frame.file),
                        frame.t
                    )?;
                }
                if let Some(failure) = &frame.failure {
                    writeln!(
                        md,
                        "\n- {} at {:.6}s. {}",
                        markdown(&frame.file),
                        frame.t,
                        markdown(failure)
                    )?;
                    if let Some(metrics) = &frame.metrics {
                        writeln!(md, "  {}", image_summary(metrics))?;
                    }
                    if let Some(folder) = &frame.artifacts {
                        writeln!(
                            md,
                            "  [Expected]({folder}/expected.png), [actual]({folder}/actual.png), [difference]({folder}/difference.png)."
                        )?;
                    }
                }
            }
            if let Some(timing) = &entry.timing {
                writeln!(
                    md,
                    "\n{} expected {}, {} observed. Largest paired time error {:.6}s, tolerance {:.6}s.",
                    timing.expected_markers,
                    timing.rows.noun(),
                    timing.actual_markers,
                    timing.max_time_error,
                    timing.tolerance
                )?;
            }
            if !entry.ignored_settings.is_empty() {
                writeln!(
                    md,
                    "\nIgnored settings — {}",
                    markdown(&entry.ignored_settings.join(", "))
                )?;
            }
            for warning in &entry.warnings {
                writeln!(md, "\n- {}", markdown(warning))?;
            }
        }
        fs::write(out.join("report.md"), md)?;
        let mut json = BufWriter::new(File::create(out.join("report.json"))?);
        serde_json::to_writer_pretty(&mut json, self)?;
        json.flush()?;
        Ok(())
    }
}

fn image_summary(metrics: &images::Metrics) -> String {
    let [r, g, b, a] = metrics.mean_absolute_difference;
    format!(
        "{:.4}% of {} compared pixels within 8/255 in every channel, with {} pixels masked ({:.4}% within the capture limit). Mean absolute RGBA differences in units of 1/255 are {:.4}, {:.4}, {:.4}, {:.4}.",
        metrics.share_within_8 * 100.0,
        metrics.pixels,
        metrics.masked_pixels,
        metrics.share_within_tolerance * 100.0,
        r,
        g,
        b,
        a
    )
}

fn markdown(text: &str) -> String {
    let mut result = String::new();
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '&') {
            result.push('\\');
        }
        result.push(if c.is_control() { ' ' } else { c });
    }
    result
}
