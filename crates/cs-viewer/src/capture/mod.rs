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
                let header = bytes
                    .ok()
                    .and_then(|bytes| toml::from_slice::<CaptureId>(&bytes).ok());
                let (id, kind) = header.map_or((None, None), |header| (header.id, header.kind));
                if let Some(id) = &id
                    && filter.is_some_and(|prefix| !id.starts_with(prefix))
                {
                    continue;
                }
                let id = id.unwrap_or_else(|| relative.clone());
                if kind.as_deref() == Some("session") {
                    Entry {
                        id,
                        file: relative,
                        status: Status::Skipped,
                        reason: Some(SESSION_SKIP.into()),
                        ..Entry::default()
                    }
                } else {
                    Entry {
                        id,
                        ..Entry::invalid(relative, error)
                    }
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
    kind: Option<String>,
}

/// A session capture (REF-030) replays in the client (REF-033); the viewer lists it as skipped.
const SESSION_SKIP: &str = "session captures replay in the client (REF-033)";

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
                    && let Ok(CaptureId { id: Some(id), .. }) = toml::from_slice(&bytes)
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

    /// The viewer's default render settings.
    fn render_settings() -> RenderSettings {
        let config = crate::config::registry()
            .unwrap()
            .load_with_env(Default::default(), &BTreeMap::new(), &[])
            .unwrap();
        crate::config::ViewerSettings::from_config(&config)
            .unwrap()
            .render_settings()
    }

    fn capture_settings(text: &str, world: bool) -> Result<Settings> {
        let values: BTreeMap<String, toml::Value> = toml::from_str(text).unwrap();
        Settings::from_values(render_settings(), &values, world)
    }

    // REF-021, REF-033: a session capture in a full run is skipped as the client's, not failed as an unreadable
    // manifest; a broken manifest beside it still fails.
    #[test]
    fn ref_021_a_session_capture_is_skipped_and_a_broken_manifest_still_fails() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        cs_testdata::generate_with_capture_assets(&source).unwrap();
        let package = crate::package::open_folder(&source, cs_pack_core::Limits::default()).unwrap();
        let suite = root.path().join("captures");
        for (folder, text) in [
            (
                "session/walk",
                "id = 'session/walk'\nkind = 'session'\nzone = 'synthetic'\n",
            ),
            ("broken/kind", "id = 'broken/kind'\nkind = 'replay'\n"),
        ] {
            fs::create_dir_all(suite.join(folder)).unwrap();
            fs::write(suite.join(folder).join("capture.toml"), text).unwrap();
        }
        let report = root.path().join("report");
        let result = run(
            &suite,
            &report,
            None,
            Arc::clone(&package.resolver),
            RuntimeProfile::load(&package.resolver, &[]).unwrap(),
            render_settings(),
        );
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(report.join("report.json")).unwrap()).unwrap();
        assert!(result.is_err(), "{json}");
        assert_eq!(
            (
                json["pass"].as_u64(),
                json["fail"].as_u64(),
                json["skip"].as_u64()
            ),
            (Some(0), Some(1), Some(1)),
            "{json}"
        );
        let entry = |id: &str| {
            json["captures"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"] == id)
                .cloned()
                .unwrap()
        };
        let session = entry("session/walk");
        assert_eq!(session["status"], "skipped", "{session}");
        assert_eq!(session["reason"], SESSION_SKIP, "{session}");
        assert_eq!(entry("broken/kind")["status"], "fail");
    }

    // AUF-010, T-ANI-06: the synthetic character and effect sound recordings match what the capture runtime plays,
    // and a recording whose event moved past its tolerance fails with the reason.
    #[test]
    fn auf_010_sound_timing_captures_match_their_recordings_and_report_a_moved_event() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        cs_testdata::generate_with_capture_assets(&source).unwrap();
        let package = crate::package::open_folder(&source, cs_pack_core::Limits::default()).unwrap();
        let suite = root.path().join("captures");
        cs_testdata::generate_capture_recordings(&suite).unwrap();
        let run_sounds = |report: &Path| {
            let result = run(
                &suite,
                report,
                Some("sound/"),
                Arc::clone(&package.resolver),
                RuntimeProfile::load(&package.resolver, &[]).unwrap(),
                render_settings(),
            );
            let json: serde_json::Value =
                serde_json::from_slice(&fs::read(report.join("report.json")).unwrap()).unwrap();
            (result, json)
        };
        let entry = |json: &serde_json::Value, id: &str| {
            json["captures"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"] == id)
                .cloned()
                .unwrap()
        };

        let (result, json) = run_sounds(&root.path().join("first"));
        result.unwrap();
        assert_eq!(
            (json["pass"].as_u64(), json["fail"].as_u64()),
            (Some(5), Some(0)),
            "{json}"
        );
        let walk = entry(&json, "sound/walk");
        assert_eq!(walk["timing"]["expected_markers"], 2, "{walk}");
        assert_eq!(walk["timing"]["actual_markers"], 2, "{walk}");
        assert_eq!(
            entry(&json, "sound/effect-trigger")["timing"]["observed"][0]["sound_file"],
            "snd/capture-tone.flac"
        );

        let events = suite.join("sound/attack/events.csv");
        let moved = fs::read_to_string(&events)
            .unwrap()
            .replace("0.333333333333333,", "0.433333333333333,");
        fs::write(&events, moved).unwrap();
        let (result, json) = run_sounds(&root.path().join("second"));
        assert!(result.unwrap_err().to_string().starts_with("1 capture(s) failed"));
        let attack = entry(&json, "sound/attack");
        assert_eq!(attack["status"], "fail", "{attack}");
        assert!(
            attack["reason"].as_str().is_some_and(|reason| !reason.is_empty()),
            "{attack}"
        );
        assert!(
            attack["timing"]["max_time_error"].as_f64().unwrap() > 0.09,
            "{attack}"
        );
    }

    // REF-010, T-REF-01: the synthetic effect sequences render each listed frame and compare it with its reference;
    // a frame that differs leaves its rendering as an artifact, and that rendering reproduces exactly.
    #[cfg(feature = "gpu")]
    #[test]
    fn t_ref_01_effect_sequences_render_every_listed_frame_and_reproduce_their_own_output() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        cs_testdata::generate_with_capture_assets(&source).unwrap();
        let package = crate::package::open_folder(&source, cs_pack_core::Limits::default()).unwrap();
        let suite = root.path().join("captures");
        cs_testdata::generate_capture_recordings(&suite).unwrap();
        let run_effects = |report: &Path| {
            let result = run(
                &suite,
                report,
                Some("fx/"),
                Arc::clone(&package.resolver),
                RuntimeProfile::load(&package.resolver, &[]).unwrap(),
                render_settings(),
            );
            let json: serde_json::Value =
                serde_json::from_slice(&fs::read(report.join("report.json")).unwrap()).unwrap();
            (result, json)
        };
        // The synthetic sequences render at 96×72; start from black references.
        let black = cs_render::RgbaImage {
            width: 96,
            height: 72,
            rgba: [0, 0, 0, 255].repeat(96 * 72),
        };
        let files = [
            ("fixed/frame-00.png", "capture-0000/frame-0000"),
            ("fixed/frame-01.png", "capture-0000/frame-0001"),
            ("uneven/first.png", "capture-0001/frame-0000"),
            ("uneven/particle.png", "capture-0001/frame-0001"),
            ("uneven/last.png", "capture-0001/frame-0002"),
        ];
        for (file, _) in files {
            images::write_png(&suite.join("fx").join(file), &black).unwrap();
        }
        let first = root.path().join("first");
        let (result, json) = run_effects(&first);
        assert!(result.unwrap_err().to_string().starts_with("2 capture(s) failed"));
        assert_eq!(json["captures"][0]["reason"], "2 of 2 image(s) differ", "{json}");
        assert_eq!(json["captures"][1]["reason"], "3 of 3 image(s) differ", "{json}");
        let times: Vec<f64> = json["captures"][1]["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| frame["t"].as_f64().unwrap())
            .collect();
        assert_eq!(times, [0.0, 0.2, 0.8]);

        for (file, artifact) in files {
            let actual = first.join("failures").join(artifact).join("actual.png");
            let (image, _) = images::read_png(&actual).unwrap();
            assert!(image.rgba != black.rgba, "{file} drew nothing");
            fs::copy(&actual, suite.join("fx").join(file)).unwrap();
        }
        let (result, json) = run_effects(&root.path().join("second"));
        result.unwrap();
        assert_eq!(
            (json["pass"].as_u64(), json["fail"].as_u64()),
            (Some(2), Some(0)),
            "{json}"
        );
    }

    // REF-021, T-REF-01: a world screenshot of a folder package's zone reproduces exactly when its defaults are
    // written out, and the zone row, date, weather and settings it names change the image.
    #[cfg(feature = "gpu")]
    #[test]
    fn t_ref_01_world_screenshots_reproduce_their_defaults_and_follow_the_world_state() {
        let root = tempfile::tempdir().unwrap();
        let content = root.path().join("content");
        cs_testdata::generate(&content).unwrap();
        // The second row of the zone gets its own view factor, sun hour and clock and weather locks.
        let table = content.join("tables/zones.toml");
        let rows = fs::read_to_string(&table).unwrap();
        fs::write(
            &table,
            format!("{rows}\nview_factor = 0.5\nsun_hour = 16\nclock_lock = 50000\nclock_lock_date = [0, 0, 12]\nweather_lock = 3\n"),
        )
        .unwrap();
        let package = crate::package::open_folder(&content, cs_pack_core::Limits::default()).unwrap();
        let shot = |name: &str, state: &str, settle: &str, settings: &str| {
            let manifest = root.path().join(format!("{name}.toml"));
            fs::write(
                &manifest,
                format!(
                    r#"
id = "world/{name}"
kind = "screenshot"
zone = "zones/synthetic.cszone"
{state}
[camera]
position = [16.0, 6.0, 24.0]
look_at = [13.0, 1.0, 11.0]
up = [0.1, 1.0, 0.0]
vertical_fov_deg = 48.0
near = 0.1
far = 60.0
[viewport]
width = 64
height = 48
{settle}
[settings]
{settings}
"#
                ),
            )
            .unwrap();
            let out = root.path().join(format!("{name}.png"));
            screenshot(
                &manifest,
                &out,
                Arc::clone(&package.resolver),
                RuntimeProfile::load(&package.resolver, &[]).unwrap(),
                render_settings(),
            )
            .unwrap();
            images::read_png(&out).unwrap().0
        };
        let base = "time_of_day = 120\nweather = { preset = 1, percent = 0 }";
        let default = shot("default", base, "", "");
        assert_eq!((default.width, default.height), (64, 48));
        let explicit = shot(
            "explicit",
            &format!("{base}\nzone_row = 1\ndate = '2026-01-15'"),
            "[settle]\nlead = 120\nframes = 360\nstep = 0.03333333333333333\ntime_scale = 10",
            "",
        );
        assert!(
            default.rgba == explicit.rgba,
            "writing out the defaults changed the image"
        );
        let second = shot("second", &format!("{base}\nzone_row = 2"), "", "");
        assert!(
            default.rgba != second.rgba,
            "the second zone row drew the first row's image"
        );
        let wet = shot(
            "wet",
            "zone_row = 2\ndate = '2031-04-26'\ntime_of_day = 100\nweather = { preset = 2, percent = 100 }",
            "[settle]\nlead = 25\nframes = 20\nstep = 0.125\ntime_scale = 10",
            "\"video.view_distance\" = 60\n\"video.texture_quality_terrain\" = \"low\"\n\"video.shadows\" = false",
        );
        assert!(
            default.rgba != wet.rgba,
            "the world state did not change the image"
        );
    }

    /// A screenshot of the synthetic character and banner.
    #[cfg(feature = "gpu")]
    fn screenshot_manifest(id: &str) -> String {
        format!(
            r##"
id = "{id}"
kind = "screenshot"

[camera]
position = [2.0, 1.5, 5.0]
target = [0.0, 0.7, 0.0]
up = [0.0, 1.0, 0.0]
fov_y_deg = 45.0
near = 0.05
far = 100.0

[viewport]
width = 64
height = 48

[settings.video]
brightness = 1.1
unknown_key = 1

[settings.debug]
bounds = true
wireframe = true

[scene]
clear_colour = "#223344"
global_ambient = [0.5, 0.5, 0.5]
fog = false

[[scene.lights]]
type = "directional"
direction = [0.5, -1.0, -1.0]
diffuse = [0.7, 0.6, 0.5]

[[scene.objects]]
asset = "characters/hero/hero.cschr"
clip = "attack"
frame = 81.0
time = 0.3

[[scene.objects]]
asset = "meshes/shape_banner.glb"
position = [-1.5, 0.0, 0.0]
time = 0.5
"##
        )
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn t_ref_01_a_screenshot_capture_reproduces_and_the_runner_reports_each_capture() {
        let root = tempfile::tempdir().unwrap();
        let content = root.path().join("content");
        cs_testdata::generate(&content).unwrap();
        let package = crate::package::open_folder(&content, cs_pack_core::Limits::default()).unwrap();
        let resolver = || Arc::clone(&package.resolver);
        let profile = || RuntimeProfile::load(&package.resolver, &[]).unwrap();
        let captures = root.path().join("captures");
        let write = |name: &str, text: &str| {
            let folder = captures.join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("capture.toml"), text).unwrap();
            folder
        };

        let passing = write("a", &screenshot_manifest("viewer/a"));
        let shot = root.path().join("a.png");
        screenshot(
            &passing.join("capture.toml"),
            &shot,
            resolver(),
            profile(),
            render_settings(),
        )
        .unwrap();
        let (image, _) = images::read_png(&shot).unwrap();
        assert_eq!((image.width, image.height), (64, 48));
        let colours: std::collections::BTreeSet<&[u8; 4]> = image.rgba.as_chunks::<4>().0.iter().collect();
        assert!(colours.len() > 8, "{} colours", colours.len());
        fs::copy(&shot, passing.join("expected.png")).unwrap();
        // A capture without a reference image fails; one that does not parse fails under its file name; one
        // outside the filter is not run.
        write("b", &screenshot_manifest("viewer/b"));
        write("c", "id = \"viewer/c\"\nkind = ");
        write("d", &screenshot_manifest("other/d"));
        write("e", "kind = \"screenshot\"\n");

        let report = root.path().join("report");
        let error = run(
            &captures,
            &report,
            Some("viewer/"),
            resolver(),
            profile(),
            render_settings(),
        )
        .unwrap_err();
        assert!(error.to_string().starts_with("3 capture(s) failed"), "{error}");
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(report.join("report.json")).unwrap()).unwrap();
        assert_eq!(
            (json["pass"].as_u64(), json["fail"].as_u64()),
            (Some(1), Some(3)),
            "{json}"
        );
        let entries: Vec<(&str, &str)> = json["captures"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| (entry["id"].as_str().unwrap(), entry["status"].as_str().unwrap()))
            .collect();
        assert_eq!(
            entries,
            [
                ("viewer/a", "pass"),
                ("viewer/b", "fail"),
                ("c/capture.toml", "fail"),
                ("e/capture.toml", "fail")
            ]
        );
        let markdown = fs::read_to_string(report.join("report.md")).unwrap();
        assert!(markdown.contains("no reference PNG"), "{markdown}");
    }

    #[test]
    fn ref_021_capture_settings_apply_known_keys_and_list_the_rest() {
        use cs_render::Multisampling;
        use cs_render::settings::Quality;
        use cs_world::effects::EffectDetail;

        let world = capture_settings(
            r#"
            unknown = 1
            "video.grid" = true
            [video]
            brightness = 2
            msaa = "4x"
            texture_quality = "low"
            texture_quality_characters = "medium"
            texture_quality_objects = "same"
            texture_quality_terrain = "high"
            view_distance = 512
            character_limit = 0
            character_detail = "reduced"
            shadows = false
            grid = true
            [effects]
            weapon_effects = false
            detail = "reduced"
            primitive_limit = 300
            [audio]
            effects = true
            effect_distance = 20
            [debug]
            wireframe = true
            collision = true
            grid = true
            bounds = true
            normals = true
            "#,
            true,
        )
        .unwrap();
        assert_eq!(world.render.brightness.exponent(), 2.0);
        assert_eq!(world.render.multisampling, Some(Multisampling::X4));
        assert_eq!(world.render.texture_quality, Quality::Low);
        assert_eq!(world.texture_groups.characters, Some(Quality::Medium));
        assert_eq!(world.texture_groups.objects, None);
        assert_eq!(world.texture_groups.terrain, Some(Quality::High));
        assert_eq!(world.view_distance, Some(512));
        assert_eq!(world.character_limit, None);
        assert!(world.reduced_detail);
        assert_eq!(world.shadows, Some(false));
        assert!(!world.weapon_effects);
        assert_eq!(world.effect_detail, EffectDetail::Reduced);
        assert_eq!(world.effect_primitive_limit, Some(300));
        assert_eq!(world.audio_effects, Some(true));
        assert_eq!(world.effect_distance, Some(20));
        assert!(world.debug.wireframe && world.debug.collision);
        // The object-preview views are left to object captures, and unknown keys are listed once, sorted.
        assert!(!world.debug.grid && !world.debug.bounds && !world.debug.normals);
        assert_eq!(
            world.ignored,
            [
                "debug.bounds",
                "debug.grid",
                "debug.normals",
                "unknown",
                "video.grid"
            ]
        );

        // An object capture takes the preview views and ignores the world-only keys.
        let object = capture_settings(
            r#"
            video.msaa = "off"
            video.view_distance = 512
            video.character_limit = 64
            video.shadows = true
            debug.grid = true
            debug.bounds = true
            debug.normals = true
            "#,
            false,
        )
        .unwrap();
        assert_eq!(object.render.multisampling, Some(Multisampling::Off));
        assert!(object.debug.grid && object.debug.bounds && object.debug.normals);
        assert_eq!(object.view_distance, None);
        assert_eq!(object.character_limit, None);
        assert_eq!(object.shadows, None);
        assert_eq!(
            object.ignored,
            ["video.character_limit", "video.shadows", "video.view_distance"]
        );
        assert_eq!(
            capture_settings("video.character_limit = 64", true)
                .unwrap()
                .character_limit,
            Some(64)
        );

        for bad in [
            "video.brightness = 0.4",
            "video.brightness = \"bright\"",
            "video.msaa = \"8x\"",
            "video.texture_quality = \"ultra\"",
            "video.texture_quality_terrain = 3",
            "video.view_distance = -1",
            "video.character_limit = 9",
            "video.character_limit = 4097",
            "video.character_detail = \"low\"",
            "video.shadows = 1",
            "effects.detail = \"none\"",
            "effects.primitive_limit = -5",
            "audio.effect_distance = 19",
            "audio.effect_distance = 49",
            "debug.wireframe = \"yes\"",
        ] {
            let error = capture_settings(bad, true).unwrap_err().to_string();
            assert!(error.contains("invalid capture setting"), "{bad}: {error}");
        }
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
