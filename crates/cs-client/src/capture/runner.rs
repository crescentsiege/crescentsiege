//! Capture discovery, isolated runs and reports.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use cs_engine::{
    assets::{PrerequisiteMissing, ReleaseProfile, Result, RuntimeProfile},
    capture::{
        front::{Event, Front, State},
        images::{self, UiComparison},
        model::{self, Capture, MAX_CAPTURE_BYTES, MAX_TICKS, Milestone, Rect, Tolerance, Viewport},
    },
};
use cs_formats::table::Value as Cell;
use cs_platform::window::PixelSize;
use cs_profile::{
    Profile, SourceError,
    engine::{fonts, front as config},
    settings_schema,
};
use cs_render::GpuDevice;
use cs_ui::placement::UiScale;
use serde::Serialize;
use toml::Value;

use crate::front::{
    FrontOptions, FrontRuntime, Screen,
    roles::{ContentError, FrontContent},
    stub::{StubConfig, StubError, find_zone},
};

use super::{
    client_version,
    content::Content,
    fonts::{FontOverride, MissingFont},
    options::{self, Route},
    render::{Rendered, Renderer, UiOnly},
    replay::{self, Entry},
    session::{
        self, Endpoint,
        smoke::warnings::{self, RawPlaceholder, Warnings},
    },
    timeline::{self, CURRENT_MILESTONE, Run, Sample},
};

const REFERENCE_VIEWPORT: [u32; 2] = [1024, 768];

/// REF-017 (Q-2100): a capture larger than 1024 × 768 whose replay ran and showed every window its `windows` lists at
/// each mark: reported as `replayed`, apart from passed, skipped and failed, and never scored by pixels.
#[derive(Debug, thiserror::Error)]
#[error("larger viewport: replayed with every listed window open, not scored by pixels (REF-017, Q-2100)")]
pub(super) struct Replayed;

/// REF-017: a viewport larger than 1024 × 768, at which a capture is replayed and no pixel is compared (Q-2098: a
/// capture with `start.toml` and `steps.toml` too).
pub(super) fn placement_viewport(viewport: [u32; 2]) -> bool {
    let [width, height] = viewport;
    let [design_width, design_height] = REFERENCE_VIEWPORT;
    width >= design_width && height >= design_height && viewport != REFERENCE_VIEWPORT
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct LaterMilestone(pub(super) Milestone);

#[derive(Debug, thiserror::Error)]
#[error("{}", timeline::needs_session(*.0))]
struct NeedsSession(Milestone);

#[derive(Debug, thiserror::Error)]
#[error("no setup")]
struct NoSetup;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Capture,
    Captures,
    Session,
    Smoke,
    /// TST-050, TST-051: `--run-sequences <root>`, the played sequences of a matrix.
    Sequences,
}

pub(super) struct Command {
    mode: Mode,
    input: Option<PathBuf>,
    source: Option<PathBuf>,
    report: PathBuf,
    server: Option<Endpoint>,
    record: bool,
    /// TST-042A (Q-1959): the walk routes folder the integration runner passes to `--smoke`.
    walk_routes: Option<PathBuf>,
    /// `--filter <capture>`: `--run-captures` runs only the capture whose folder is named so, or has that path under
    /// the reference root.
    filter: Option<String>,
    /// TST-051A: `--compare <report>`: `--run-sequences` compares an earlier report's CS lines again, playing nothing.
    compare: Option<PathBuf>,
    /// TST-050: `--frames <seconds>`: `--run-sequences` writes the frames CS shows every that many seconds of script
    /// time, and one after each step, as PNGs.
    frames: Option<f64>,
    /// FXR-094 (Q-2673): `--world-rate <fps>`: `--run-captures` runs the world at least that many steps a second,
    /// splitting each recorded frame of 1 ÷ `rate` seconds into equal steps; inputs, server events, checkpoints and
    /// grabs stay on the recorded frames.
    world_rate: Option<f64>,
    /// REF-035 (Q-1993): `--fit-npc-facing <template>[@x,z]` with `--fit-checkpoint <name>` and `--fit-step <degrees>`;
    /// Q-2029: or `--fit-npc-pose <template>[@x,z]` with `--fit-checkpoint <name>`; Q-2037, Q-2040: or
    /// `--fit-cloud-phase` or `--fit-preview-phase` with `--fit-checkpoint <name>` and `--fit-step <seconds>`; Q-2071:
    /// or `--fit-object-effect-time` with those and `--fit-span <seconds>`.
    fit: Option<session::fit::Request>,
}

impl Command {
    pub fn parse(args: &[OsString]) -> std::result::Result<Self, String> {
        let (mut mode, mut input, mut report, mut source, mut server, mut realm) =
            (None, None, None, None, None, None);
        let (mut walk_routes, mut compare, mut frames, mut world_rate) = (None, None, None, None);
        let (mut filter, mut fit, mut fit_checkpoint, mut fit_step) = (None, None, None, None);
        let (mut fit_pose, mut fit_span) = (None, None);
        let (mut dev, mut record, mut fit_cloud, mut fit_preview) = (false, false, false, false);
        let mut fit_effects = false;
        let mut args = args.iter().peekable();
        while let Some(arg) = args.next() {
            let name = arg.to_str().ok_or("expected a capture option")?;
            match name {
                "--dev" => {
                    dev = true;
                    continue;
                }
                "--record" if !record => {
                    record = true;
                    continue;
                }
                "--fit-cloud-phase" if !fit_cloud => {
                    fit_cloud = true;
                    continue;
                }
                "--fit-preview-phase" if !fit_preview => {
                    fit_preview = true;
                    continue;
                }
                "--fit-object-effect-time" if !fit_effects => {
                    fit_effects = true;
                    continue;
                }
                "--run-captures" | "--capture" | "--run-session" | "--run-sequences" | "--smoke" => {
                    if mode.is_some() {
                        return Err("choose one capture mode".into());
                    }
                    let selected = match name {
                        "--capture" => Mode::Capture,
                        "--run-session" => Mode::Session,
                        "--run-sequences" => Mode::Sequences,
                        "--smoke" => Mode::Smoke,
                        _ => Mode::Captures,
                    };
                    mode = Some(selected);
                    if selected == Mode::Smoke {
                        continue;
                    }
                    if selected == Mode::Captures
                        && args
                            .peek()
                            .is_none_or(|arg| arg.to_string_lossy().starts_with("--"))
                    {
                        continue;
                    }
                }
                _ => {}
            }
            let path = match name {
                "--run-captures" | "--capture" | "--run-session" | "--run-sequences" if input.is_none() => {
                    &mut input
                }
                "--content" => &mut source,
                "--report" => &mut report,
                "--server" => &mut server,
                "--realm" => &mut realm,
                "--walk-routes" => &mut walk_routes,
                "--filter" => &mut filter,
                "--compare" => &mut compare,
                "--frames" => &mut frames,
                "--world-rate" => &mut world_rate,
                "--fit-npc-facing" => &mut fit,
                "--fit-npc-pose" => &mut fit_pose,
                "--fit-checkpoint" => &mut fit_checkpoint,
                "--fit-step" => &mut fit_step,
                "--fit-span" => &mut fit_span,
                _ => return Err(format!("unknown or repeated capture option {name}")),
            };
            if path.is_some() {
                return Err(format!("repeated capture option {name}"));
            }
            *path = Some(PathBuf::from(
                args.next()
                    .filter(|arg| !arg.is_empty() && !arg.to_string_lossy().starts_with("--"))
                    .ok_or_else(|| format!("{name} needs a value"))?,
            ));
        }
        if !dev {
            return Err("capture mode requires --dev".into());
        }
        let mode = mode.ok_or("capture mode requires --capture, --run-captures or --run-session")?;
        if mode == Mode::Smoke && source.is_none() {
            return Err("--smoke requires --content <release>".into());
        }
        if matches!(mode, Mode::Capture | Mode::Session) && (input.is_none() || source.is_none()) {
            return Err("capture mode requires a capture path and --content <dir>|<release>".into());
        }
        if compare.is_some() && mode != Mode::Sequences {
            return Err("--compare needs --run-sequences".into());
        }
        let frames = frames
            .map(|frames| {
                frames
                    .to_str()
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
                    .ok_or("--frames needs a number of seconds above 0")
            })
            .transpose()?;
        if frames.is_some() && (mode != Mode::Sequences || compare.is_some()) {
            return Err("--frames needs --run-sequences playing against --content".into());
        }
        let world_rate = world_rate
            .map(|rate| {
                rate.to_str()
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|rate| rate.is_finite() && *rate > 0.0 && *rate <= session::MAX_WORLD_RATE)
                    .ok_or("--world-rate needs a number of steps a second above 0, at most 1000")
            })
            .transpose()?;
        if world_rate.is_some() && mode != Mode::Captures {
            return Err("--world-rate needs --run-captures".into());
        }
        if mode == Mode::Sequences && compare.is_some() && source.is_some() {
            return Err(
                "--compare reads an earlier report and plays nothing, so it takes no --content".into(),
            );
        }
        if mode == Mode::Sequences && (input.is_none() || (source.is_none() && compare.is_none())) {
            return Err(
                "--run-sequences requires a sequences root and --content <release> (or --compare <report>)"
                    .into(),
            );
        }
        if (record && mode != Mode::Session)
            || (matches!(mode, Mode::Capture | Mode::Smoke | Mode::Sequences) && server.is_some())
            || (realm.is_some() && server.is_none())
            || (walk_routes.is_some() && mode != Mode::Smoke)
        {
            return Err("incompatible session options".into());
        }
        let text = |value: Option<PathBuf>, name: &str| {
            value
                .map(|value| {
                    value
                        .into_os_string()
                        .into_string()
                        .map_err(|_| format!("{name} must be UTF-8"))
                })
                .transpose()
        };
        let filter = text(filter, "--filter")?;
        let fit_checkpoint = text(fit_checkpoint, "--fit-checkpoint")?;
        let fit_step = text(fit_step, "--fit-step")?;
        let fit_span = text(fit_span, "--fit-span")?;
        let facing = text(fit, "--fit-npc-facing")?;
        let pose = text(fit_pose, "--fit-npc-pose")?;
        let mut fit = match (facing, pose, fit_cloud, fit_preview, fit_effects) {
            (Some(target), None, false, false, false) => {
                Some(session::fit::Request::parse(&target, fit_checkpoint.clone())?)
            }
            (None, Some(target), false, false, false) => Some(session::fit::Request::parse_kind(
                session::fit::FitKind::Pose,
                &target,
                fit_checkpoint.clone(),
            )?),
            (None, None, true, false, false) => Some(session::fit::Request::cloud(fit_checkpoint.clone())?),
            (None, None, false, true, false) => Some(session::fit::Request::preview(fit_checkpoint.clone())?),
            (None, None, false, false, true) => {
                Some(session::fit::Request::object_effect_time(fit_checkpoint.clone())?)
            }
            (None, None, false, false, false) => None,
            _ => {
                return Err(
                    "choose one of --fit-npc-facing, --fit-npc-pose, --fit-cloud-phase, --fit-preview-phase and \
                     --fit-object-effect-time"
                        .into(),
                );
            }
        };
        if filter.is_some() && !matches!(mode, Mode::Captures | Mode::Sequences) {
            return Err("--filter needs --run-captures or --run-sequences".into());
        }
        if fit_checkpoint.is_some() && fit.is_none() {
            return Err(
                "--fit-checkpoint needs --fit-npc-facing, --fit-npc-pose, --fit-cloud-phase, --fit-preview-phase or \
                 --fit-object-effect-time"
                    .into(),
            );
        }
        if let Some(step) = &fit_step {
            let fit = fit
                .as_mut()
                .filter(|fit| fit.kind != session::fit::FitKind::Pose)
                .ok_or(
                    "--fit-step needs --fit-npc-facing, --fit-cloud-phase, --fit-preview-phase or \
                     --fit-object-effect-time",
                )?;
            match fit.kind {
                session::fit::FitKind::CloudPhase => {
                    fit.phase_step = Some(session::fit::Request::cloud_step(step)?);
                }
                session::fit::FitKind::PreviewPhase => {
                    fit.phase_step = Some(session::fit::Request::preview_step(step)?);
                }
                session::fit::FitKind::ObjectEffectTime => {
                    fit.phase_step = Some(session::fit::Request::object_effect_step(step)?);
                }
                _ => fit.step = session::fit::Request::step(step)?,
            }
        }
        if let Some(span) = &fit_span {
            let fit = fit
                .as_mut()
                .filter(|fit| fit.kind == session::fit::FitKind::ObjectEffectTime)
                .ok_or("--fit-span needs --fit-object-effect-time")?;
            fit.span = Some(session::fit::Request::span(span)?);
        }
        if let Some(fit) = &fit
            && (mode != Mode::Captures || filter.is_none() || server.is_some())
        {
            return Err(format!(
                "{} needs --run-captures with --filter <capture>",
                fit.flag()
            ));
        }
        let realm = realm
            .map(|realm| {
                realm
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "--realm must be UTF-8")
            })
            .transpose()?;
        let server = server
            .map(|server| Endpoint::parse(server.to_str().ok_or("--server must be UTF-8")?, realm))
            .transpose()?;
        if mode == Mode::Session && server.is_none() {
            return Err("--run-session requires --server <host:port>".into());
        }
        Ok(Self {
            mode,
            input,
            source,
            report: report.ok_or("capture mode requires --report <dir>")?,
            server,
            record,
            walk_routes,
            filter,
            compare,
            frames,
            world_rate,
            fit,
        })
    }

    pub fn execute(self) -> Result<bool> {
        match self.mode {
            Mode::Capture => {
                let input = self.input.ok_or("missing capture path")?;
                let mut entry =
                    EntryReport::new(input.file_name().unwrap_or_default().to_string_lossy().into());
                let mount = Content::open(&self.source.ok_or("missing --content")?)?;
                let mut gpu = None;
                // TST-057, STR-013: a text that kept a placeholder fails the capture.
                let raw = Warnings::raw_placeholders();
                let dispatch = raw.run_dispatch();
                let _log = tracing::dispatcher::set_default(&dispatch);
                let (run, found) =
                    raw.watch(|| run_one(&input, &self.report, mount, &mut gpu, &mut entry, None, None));
                run?;
                let mut report = Report::default();
                report.settle(&mut entry, Ok(()));
                report.raw_placeholders(&mut entry, found);
                let passed = report.failed == 0;
                if !passed {
                    println!("{}", entry.line());
                }
                report.captures = vec![entry];
                write_report(&self.report, &report)?;
                Ok(passed)
            }
            Mode::Captures => {
                let root = self
                    .input
                    .or_else(|| std::env::var_os("CS_REFERENCE_DIR").map(PathBuf::from));
                let source = self
                    .source
                    .or_else(|| std::env::var_os("CS_CAPTURE_STORE").map(PathBuf::from));
                run_captures(
                    root.as_deref(),
                    source.as_deref(),
                    &self.report,
                    self.server.as_ref(),
                    Selection {
                        filter: self.filter.as_deref(),
                        fit: self.fit.as_ref(),
                        world_rate: self.world_rate,
                    },
                )
            }
            Mode::Sequences => {
                let root = self.input.ok_or("missing sequences root")?;
                match &self.compare {
                    Some(earlier) => {
                        session::sequence::compare_again(&root, earlier, &self.report, self.filter.as_deref())
                    }
                    None => session::sequence::run_with_frames(
                        &root,
                        &self.source.ok_or("missing --content")?,
                        &self.report,
                        self.filter.as_deref(),
                        self.frames,
                    ),
                }
            }
            Mode::Smoke => {
                let gpu = GpuDevice::headless()?;
                let release = self.source.ok_or("missing --content")?;
                Ok(session::smoke::run_smoke_with_routes(
                    &release,
                    &self.report,
                    &gpu,
                    self.walk_routes.as_deref(),
                )?
                .passed())
            }
            Mode::Session => {
                let mut warnings = Vec::new();
                let folder = self.input.ok_or("missing session directory")?;
                let content = Content::open(&self.source.ok_or("missing --content")?)?;
                let server = self.server.ok_or("missing --server")?;
                // TST-057, STR-013: a text that kept a placeholder fails the session.
                let raw = Warnings::raw_placeholders();
                let dispatch = raw.run_dispatch();
                let _log = tracing::dispatcher::set_default(&dispatch);
                let (run, found) = raw.watch(|| {
                    session::execute(
                        &folder,
                        content,
                        &server,
                        &self.report,
                        &mut None,
                        self.record,
                        &mut warnings,
                    )
                });
                // Q-1996: a capture's `NO_ARRIVE` warnings.
                for warning in warnings {
                    eprintln!("WARNING {warning}");
                }
                if !found.is_empty() {
                    println!("FAILED {}", warnings::reason(&found));
                }
                // A failing report is a run that did not match, not an error of the command.
                match run {
                    Err(error) if error.is::<session::Exceeded>() => Ok(false),
                    run => run.map(|matches| matches && found.is_empty()),
                }
            }
        }
    }
}

fn read_manifest(file: &Path) -> Result<(Capture, Vec<String>)> {
    let mut bytes = Vec::new();
    File::open(file)?
        .take(MAX_CAPTURE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(model::parse(&bytes)?)
}

/// Parse a recording and its replay script without mounting or rendering content.
pub fn validate_manifest(file: &Path) -> Result<bool> {
    if session::is_session(file)? {
        session::validate(file.parent().ok_or("session manifest has no parent directory")?)?;
        return Ok(true);
    }
    let (capture, _) = read_manifest(file)?;
    if let Some(front) = &capture.front {
        StubConfig::from_table(front.stub.clone())?;
        replay::script(&front.actions)?;
        // Q-2037, Q-2040: each `[[cloud_phase]]` and `[[preview_phase]]` entry names a compared image; a screenshot's
        // is the folder's reference PNG.
        if !capture.cloud_phase.is_empty() || !capture.preview_phase.is_empty() {
            let mut samples = timeline::samples(&capture, front, false)?;
            if capture.kind() == model::Kind::Screenshot
                && let (Some(sample), Some(folder)) = (samples.first_mut(), file.parent())
                && let Ok(image) = screenshot_file(folder)
            {
                sample.file = image;
            }
            front_cloud_pins(&capture, &samples)?;
            front_preview_pins(&capture, &samples)?;
        }
        return Ok(true);
    }
    let folder = file
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let id = capture
        .id
        .as_deref()
        .and_then(|id| id.rsplit('/').next())
        .unwrap_or(folder);
    Ok(capture.zone.is_some()
        && (options::parts(&capture, id).is_some() || options::parts(&capture, folder).is_some()))
}

fn discover(root: &Path) -> Result<Vec<PathBuf>> {
    let mut work = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(dir) = work.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                work.push(entry.path());
            } else if kind.is_file() && entry.file_name() == "capture.toml" {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    Ok(files)
}

fn screenshot_file(folder: &Path) -> Result<String> {
    for canonical in ["image.png", "expected.png"] {
        if folder.join(canonical).is_file() {
            return Ok(canonical.into());
        }
    }
    let mut found = None;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
        {
            if found.is_some() {
                return Err("multiple reference PNGs; name the screenshot image.png or expected.png".into());
            }
            found = Some(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "reference filename must be UTF-8")?,
            );
        }
    }
    found.ok_or_else(|| "capture has no reference PNG".into())
}

/// Replay each front-end manifest in a fresh client instance with no platform or persistent user state.
/// The GPU device is shared. The stub, settings, UI, mixer, clock and render resources are disposable.
pub fn run(root: &Path, source: &Path, report_dir: &Path) -> Result<bool> {
    run_captures(Some(root), Some(source), report_dir, None, Selection::default())
}

/// The captures `--run-captures` runs, and the developer facing fit it runs on the one selected.
#[derive(Clone, Copy, Default)]
struct Selection<'a> {
    filter: Option<&'a str>,
    fit: Option<&'a session::fit::Request>,
    /// `--world-rate` (Q-2673): the replays' world steps a second, at least.
    world_rate: Option<f64>,
}

impl Selection<'_> {
    /// Whether the capture whose manifest is at `relative` under the reference root (`within` it inside a version
    /// folder, REF-004) is run: every one without a filter, else the one whose folder is named as the filter or has
    /// its path.
    fn runs(self, relative: &Path, within: &Path) -> bool {
        let Some(filter) = self.filter else {
            return true;
        };
        let folder = |path: &Path| {
            path.parent()
                .map(|folder| {
                    folder
                        .components()
                        .map(|part| part.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_default()
        };
        let filter = filter.trim_matches('/');
        folder(relative) == filter
            || folder(within) == filter
            || relative
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name.to_string_lossy() == filter)
    }
}

fn run_captures(
    root: Option<&Path>,
    source: Option<&Path>,
    report_dir: &Path,
    server: Option<&Endpoint>,
    selection: Selection<'_>,
) -> Result<bool> {
    let mut report = Report::default();
    let root = root.filter(|root| root.is_dir());
    let source = source.filter(|source| source.exists());
    report.session_skip_reason = match (root, source, server) {
        (None, _, _) => Some("reference root missing (pass a path or set CS_REFERENCE_DIR)"),
        (Some(root), _, _) if !root.join("session").is_dir() => Some("reference session/ folder is missing"),
        (_, None, _) => Some("the content package is missing (pass --content)"),
        (_, Some(source), None) if source.is_dir() => {
            Some("live reference replay needs a packaged --content release")
        }
        _ => None,
    };
    if let Some(reason) = report.session_skip_reason {
        println!("SKIPPED T-REF-03 ({reason})");
    }
    let (Some(root), Some(source)) = (root, source) else {
        write_report(report_dir, &report)?;
        if let Some(fit) = selection.fit {
            return Err(format!("{} needs the reference root and the content package", fit.flag()).into());
        }
        return Ok(true);
    };
    let files = discover(root)?;
    let mount = Content::open(source)?;
    let release = client_version::release_client(mount.as_ref());
    let mut gpu = None;
    // TST-057, STR-013: a text that kept a placeholder while a capture ran fails that capture.
    let raw = Warnings::raw_placeholders();
    let dispatch = raw.run_dispatch();
    let _log = tracing::dispatcher::set_default(&dispatch);
    for (index, file) in files.iter().enumerate() {
        let full = file.strip_prefix(root)?;
        // REF-004: a version folder has the root's own layout.
        let path = client_version::within_version(full);
        if !selection.runs(full, path) {
            continue;
        }
        let mut entry = EntryReport::new(full.display().to_string());
        let out = report_dir.join(format!("capture-{index:04}"));
        let (result, found) = raw.watch(|| -> Result<()> {
            let folder = file.parent().ok_or("capture manifest has no parent directory")?;
            let client = client_version::capture_client(client_version::client_field(file).as_deref(), full);
            if !client_version::same_client(&client, &release.value) {
                return Err(client_version::OtherClient {
                    capture: client,
                    release: release.clone(),
                }
                .into());
            }
            if path.starts_with("session") {
                if let Some(server) = server {
                    return session::execute(
                        folder,
                        Arc::clone(&mount),
                        server,
                        report_dir,
                        &mut gpu,
                        false,
                        &mut entry.warnings,
                    )
                    .and_then(|matches| {
                        matches
                            .then_some(())
                            .ok_or_else(|| "checkpoint exceeded tolerance; see session summary".into())
                    });
                }
                return session::execute_reference(
                    file,
                    None,
                    root,
                    source,
                    Arc::clone(&mount),
                    report_dir,
                    &mut gpu,
                    &mut entry.warnings,
                    selection.fit,
                    selection.world_rate,
                );
            }
            if setup_capture(root, path, folder) {
                let (capture, warnings) = read_manifest(file)?;
                entry.id = capture.id.clone().unwrap_or_else(|| entry.file.clone());
                entry.warnings.clone_from(&warnings);
                entry.tolerance = capture.tolerance.clone().unwrap_or_default();
                let milestone = capture.milestone.unwrap_or_else(|| folder_milestone(root, file));
                if milestone > CURRENT_MILESTONE {
                    return Err(LaterMilestone(milestone).into());
                }
                if !has_setup(folder) {
                    return Err(NoSetup.into());
                }
                let fallback =
                    if capture.sequence.is_none() && capture.frames.as_ref().is_none_or(Vec::is_empty) {
                        if capture.kind() != model::Kind::Screenshot {
                            return Err(PrerequisiteMissing(
                                "live sidecar replay needs listed PNG frames".into(),
                            )
                            .into());
                        }
                        Some(screenshot_file(folder)?)
                    } else {
                        None
                    };
                let id = capture
                    .id
                    .as_deref()
                    .and_then(|id| id.rsplit('/').next())
                    .or_else(|| folder.file_name()?.to_str())
                    .ok_or("capture has no report id")?
                    .to_owned();
                return session::execute_reference(
                    file,
                    Some((capture, id, fallback, warnings)),
                    root,
                    source,
                    Arc::clone(&mount),
                    report_dir,
                    &mut gpu,
                    &mut entry.warnings,
                    selection.fit,
                    selection.world_rate,
                );
            }
            // Q-2037, Q-2040: a front capture fits its clouds or its inventory preview; the NPC fits need a session or
            // setup capture's world.
            if let Some(fit) = selection.fit
                && !matches!(
                    fit.kind,
                    session::fit::FitKind::CloudPhase | session::fit::FitKind::PreviewPhase
                )
            {
                return Err(format!("{} needs a session capture or a setup capture", fit.flag()).into());
            }
            run_one(
                file,
                &out,
                Arc::clone(&mount),
                &mut gpu,
                &mut entry,
                Some(root),
                selection.fit,
            )
        });
        report.settle(&mut entry, result);
        report.raw_placeholders(&mut entry, found);
        println!("{}", entry.line());
        report.captures.push(entry);
    }
    write_report(report_dir, &report)?;
    if let Some(filter) = selection.filter
        && report.captures.is_empty()
    {
        return Err(format!("--filter {filter:?} names no capture under the reference root").into());
    }
    if let Some(fit) = selection.fit
        && report.passed == 0
    {
        println!("FAILED the {} ran on no capture", fit.kind.name());
        return Ok(false);
    }
    Ok(report.failed == 0)
}

fn missing(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if error.is::<PrerequisiteMissing>()
            || error.is::<NoSetup>()
            || error.is::<LaterMilestone>()
            || error.is::<NeedsSession>()
            || error.is::<client_version::OtherClient>()
            || error.is::<MissingFont>()
            || matches!(
                error.downcast_ref::<SourceError>(),
                Some(SourceError::NotFound(_))
            )
            || matches!(
                error.downcast_ref::<StubError>(),
                Some(StubError::Zone(_) | StubError::Equipment(_))
            )
        {
            return true;
        }
        error = match error.downcast_ref::<ContentError>() {
            Some(ContentError::Data(source) | ContentError::Strings(source)) => source.as_ref(),
            None => match error.source() {
                Some(source) => source,
                None => return false,
            },
        };
    }
}

#[derive(Default, Serialize)]
struct Report {
    passed: usize,
    failed: usize,
    skipped: usize,
    /// REF-017 (Q-2100): larger captures whose replay ran with every listed window open.
    replayed: usize,
    /// REF-034 (#67 19825): of the `failed` captures, those whose only failures are text-edge regions.
    text_edges_only: usize,
    captures: Vec<EntryReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_skip_reason: Option<&'static str>,
}

impl Report {
    /// Counts the capture `entry` by the `result` of its run.
    fn settle(&mut self, entry: &mut EntryReport, result: Result<()>) {
        match result {
            Ok(()) => {
                entry.status = "passed";
                self.passed += 1;
            }
            Err(error) if error.is::<Replayed>() => {
                entry.status = "replayed";
                self.replayed += 1;
                entry.reason = Some(error.to_string());
            }
            Err(error) => {
                if missing(error.as_ref()) {
                    entry.status = "skipped";
                    self.skipped += 1;
                } else {
                    entry.status = "failed";
                    self.failed += 1;
                }
                // #67 19825: a session report's text-edge regions, counted apart.
                if let Some(exceeded) = error.downcast_ref::<session::Exceeded>() {
                    entry.text_edge_regions = exceeded.text_edge_regions;
                    entry.only_text_edges.clone_from(&exceeded.only_text_edges);
                    self.text_edges_only += usize::from(!exceeded.only_text_edges.is_empty());
                }
                entry.reason = Some(error.to_string());
            }
        }
    }

    /// TST-057, STR-013: fails the capture `entry` whose run left texts with raw placeholders, `found`, whatever its
    /// run gave otherwise; the reason names each before any earlier one. A text-edge failure (#67 19825) with them is
    /// no longer one whose only failures are text edges.
    fn raw_placeholders(&mut self, entry: &mut EntryReport, found: Vec<RawPlaceholder>) {
        if found.is_empty() {
            return;
        }
        let counted = match entry.status {
            "passed" => Some(&mut self.passed),
            "replayed" => Some(&mut self.replayed),
            "skipped" => Some(&mut self.skipped),
            _ => None,
        };
        if let Some(count) = counted {
            *count -= 1;
            self.failed += 1;
        }
        if !entry.only_text_edges.is_empty() {
            self.text_edges_only -= 1;
            entry.only_text_edges.clear();
        }
        entry.status = "failed";
        let why = warnings::reason(&found);
        entry.reason = Some(match entry.reason.take() {
            Some(earlier) => format!("{why}; {earlier}"),
            None => why,
        });
        entry.raw_placeholders = found;
    }
}

#[derive(Serialize)]
struct EntryReport {
    id: String,
    file: String,
    status: &'static str,
    reason: Option<String>,
    warnings: Vec<String>,
    tolerance: Tolerance,
    loading_window: Option<String>,
    appearance: BTreeMap<u8, [u16; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route: Option<Route>,
    frames: Vec<FrameReport>,
    /// REF-034 (#67 19825): the session report's failing regions marked as text edges.
    text_edge_regions: usize,
    /// REF-034 (#67 19825): for a capture whose only failures are text-edge regions, their names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    only_text_edges: Vec<String>,
    /// TST-057, STR-013: the texts that kept a placeholder while the capture ran, which fail it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    raw_placeholders: Vec<RawPlaceholder>,
}

impl EntryReport {
    fn new(file: String) -> Self {
        Self {
            id: file.clone(),
            file,
            status: "failed",
            reason: None,
            warnings: Vec::new(),
            tolerance: Tolerance::default(),
            loading_window: None,
            appearance: BTreeMap::new(),
            route: None,
            frames: Vec::new(),
            text_edge_regions: 0,
            only_text_edges: Vec::new(),
            raw_placeholders: Vec::new(),
        }
    }

    /// The capture's console line: `PASS <id>`, or its status and reason; a failure whose only failing regions are
    /// text edges says so, naming them (#67 19825).
    fn line(&self) -> String {
        let Some(reason) = &self.reason else {
            return format!("PASS {}", self.id);
        };
        let mut line = format!("{} {} ({reason})", self.status.to_uppercase(), self.id);
        if !self.only_text_edges.is_empty() {
            line.push_str(&format!(
                " (only text edges: {})",
                self.only_text_edges.join(", ")
            ));
        }
        line
    }
}

#[derive(Serialize)]
struct FrameReport {
    file: String,
    #[serde(flatten)]
    position: Option<FramePosition>,
    status: &'static str,
    reason: Option<String>,
    comparison: Option<UiComparison>,
    splash: Option<SplashReport>,
    artifacts: Option<PathBuf>,
}

#[derive(Serialize)]
struct FramePosition {
    tick: u64,
    run_time: f64,
    screen: &'static str,
    camera_path: Option<String>,
    camera_time: f64,
    windows: BTreeMap<String, [i32; 4]>,
}

#[derive(Serialize)]
struct SplashReport {
    group: usize,
    opacity: f64,
}

fn write_report(out: &Path, report: &Report) -> Result<()> {
    fs::create_dir_all(out)?;
    serde_json::to_writer_pretty(File::create(out.join("report.json"))?, report)?;
    Ok(())
}

struct Setup<'a> {
    content: Arc<Content>,
    profile: Profile,
    front: &'a Front,
    create_slide_end: Option<u32>,
    route: Option<&'a Route>,
    options_assets: Option<Arc<cs_pack_core::Resolver>>,
    script: Vec<Entry>,
    size: PixelSize,
    step: f64,
    settings: BTreeMap<String, Value>,
    font_override: Option<FontOverride>,
    opaque: Vec<Rect>,
}

/// [`ReleaseProfile`] over a shared resolver, so the content keeps it for reads after loading (LAY-022, Q-1942).
struct SharedRelease(Arc<cs_pack_core::Resolver>);

impl cs_profile::ProfileSource for SharedRelease {
    fn is_complete(&self) -> bool {
        ReleaseProfile(&self.0).is_complete()
    }

    fn includes_client_assets(&self) -> bool {
        ReleaseProfile(&self.0).includes_client_assets()
    }

    fn is_excluded(&self, id: &str) -> bool {
        ReleaseProfile(&self.0).is_excluded(id)
    }

    fn asset_kind(&self, id: &str) -> Option<cs_pack_core::AssetKind> {
        ReleaseProfile(&self.0).asset_kind(id)
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<String>, SourceError> {
        ReleaseProfile(&self.0).list(prefix)
    }

    fn read(&self, id: &str, max_bytes: usize) -> std::result::Result<Vec<u8>, SourceError> {
        ReleaseProfile(&self.0).read(id, max_bytes)
    }
}

impl Setup<'_> {
    fn runtime(&self, appearance: &BTreeMap<u8, [u16; 2]>) -> Result<FrontRuntime> {
        let mut content = if let Some(assets) = &self.options_assets {
            FrontContent::load_shared(self.profile.clone(), Arc::new(SharedRelease(Arc::clone(assets))))?
        } else {
            FrontContent::load_shared(self.profile.clone(), Arc::clone(&self.content) as _)?
        };
        if let Some(font_override) = &self.font_override {
            font_override.apply(&mut content);
        }
        let mut config = StubConfig::from_table(self.front.stub.clone())?;
        let release = self.content.release_number();
        let release_hash = self.content.release_hash();
        config.default_content_release(release, release_hash);
        for (&slot, &value) in appearance {
            config.set_appearance(slot, value.to_vec());
        }
        let stub = config.into_port_with_assets(
            config::character_slots(&self.profile),
            self.profile.str("front.world_list.separator").unwrap_or_default(),
            |item| content.item_slots(item),
            |asset| find_zone(&content, asset),
        )?;
        let mut options = FrontOptions {
            viewport: [self.size.width, self.size.height],
            language: self
                .settings
                .get("interface.language")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| fonts::default_language(&self.profile))
                .into(),
            scale: UiScale::resolve(self.settings.get("ui.scale").and_then(Value::as_float), 1.0),
            content_release: release,
            release_hash,
            ..FrontOptions::default()
        };
        options.startup.developer = true;
        let mut runtime = FrontRuntime::new(options, self.profile.clone(), Ok(content), Box::new(stub))?;
        runtime.capture_create_slide_end = self.create_slide_end;
        // REF-018 (Q-2306): the capture's login layout nation, in place of GST-040's random choice.
        runtime.capture_login_nation = self.front.login_nation;
        // GM-015: answers to the runner's own GM commands stay hidden.
        runtime.set_gm_replies_shown(false);
        if let Some(route) = self.route {
            let store = runtime.settings_store();
            store.login_ok(1)?;
            store.select_character(1, 1)?;
            for (key, value) in &self.settings {
                if store.can_change(key) && store.effective(key).is_none_or(|current| current.value != *value)
                {
                    store.commit(key, value.clone())?;
                }
            }
            store.poll();
            if !route.open(&mut runtime) {
                return Err(PrerequisiteMissing(format!("options layout for {}", route.window)).into());
            }
        }
        Ok(runtime)
    }

    fn session(&self, appearance: &BTreeMap<u8, [u16; 2]>) -> Result<Run<'_>> {
        let raw_input = [self.size.width, self.size.height] == REFERENCE_VIEWPORT;
        Run::new(
            self.runtime(appearance)?,
            &self.script,
            raw_input,
            self.step,
            timeline::pointer(self.front),
        )
    }
}

pub(super) fn settings(profile: &Profile, manifest: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    fn flatten(out: &mut BTreeMap<String, Value>, key: String, value: &Value) {
        if let Value::Table(table) = value
            && !out.contains_key(&key)
        {
            for (name, value) in table {
                flatten(out, format!("{key}.{name}"), value);
            }
        } else {
            out.insert(key, value.clone());
        }
    }

    let schema = profile.settings().map_or_else(
        || settings_schema::schema(profile),
        |profile| profile.schema.clone(),
    );
    let mut out: BTreeMap<_, _> = schema
        .into_iter()
        .filter_map(|(key, definition)| Some((key, definition.default?)))
        .collect();
    for (key, value) in manifest {
        flatten(&mut out, key.clone(), value);
    }
    if let Some(profile) = profile.settings() {
        out.extend(profile.locked.clone());
    }
    out
}

/// The run's `effects.seed` (ENG-100, FXR-120): the capture's `effects.seed` setting, else 0. A capture never takes a
/// clock seed, so that it repeats; its loops start at phase 0 (Q-1978).
fn capture_seed(settings: &BTreeMap<String, Value>) -> u64 {
    settings
        .get("effects.seed")
        .and_then(Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0)
}

/// REF-020A: the session setup's files, beside a capture's `capture.toml`.
const SETUP_FILES: [&str; 2] = ["start.toml", "steps.toml"];

/// REF-020A (Q-2211): whether a capture outside `session/` replays a session setup as a live session. A capture in
/// the `hud/`, `windows/`, `war/` or `entities/` folders always does, and one missing either setup file is skipped
/// as `no setup`. A capture in any other folder (such as a `ui/options-*` capture recorded from a setup) does when
/// its folder (`folder`) holds `start.toml` and `steps.toml`; without them it keeps its own route: the developer
/// options page or its `[front]` recording.
fn setup_capture(root: &Path, relative: &Path, folder: &Path) -> bool {
    let categories = ["hud", "windows", "war", "entities"];
    root.file_name()
        .into_iter()
        .chain(relative.components().next().map(|part| part.as_os_str()))
        .any(|name| name.to_str().is_some_and(|name| categories.contains(&name)))
        || has_setup(folder)
}

/// REF-020A: whether a capture's folder holds both setup files.
fn has_setup(folder: &Path) -> bool {
    SETUP_FILES.iter().all(|name| folder.join(name).is_file())
}

fn folder_milestone(root: &Path, file: &Path) -> Milestone {
    fn category(folder: &str) -> Option<Milestone> {
        Some(Milestone(match folder {
            "viewer" => 1,
            "world" => 2,
            "anim" | "fx" | "sound" => 3,
            "ui" => 4,
            "hud" | "input" | "entities" => 6,
            "windows" | "war" => 8,
            _ => return None,
        }))
    }

    root.file_name()
        .and_then(|name| category(name.to_str()?))
        .or_else(|| {
            let relative = client_version::within_version(file.parent()?.strip_prefix(root).ok()?);
            category(relative.components().next()?.as_os_str().to_str()?)
        })
        .unwrap_or(Milestone(4))
}

/// The developer cloud or preview phase fit a front capture runs (Q-2037, Q-2040, REF-035): the request, the compared
/// image it runs on (an index into the samples) and the folder its images are written to.
struct FrontFit<'a> {
    request: &'a session::fit::Request,
    sample: usize,
    out: &'a Path,
}

impl<'a> FrontFit<'a> {
    /// The fit `request` names: at `--fit-checkpoint`, a compared image of `samples` by file stem
    /// ([`session::cloud::frame_name`]), else the first compared image.
    fn new(request: &'a session::fit::Request, samples: &[Sample], out: &'a Path) -> Result<Self> {
        let compared = || {
            samples
                .iter()
                .enumerate()
                .filter(|(_, sample)| sample.skip_reason.is_none())
        };
        let names = || {
            compared()
                .map(|(_, sample)| format!("{:?}", session::cloud::frame_name(&sample.file)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let sample = match &request.checkpoint {
            Some(name) => compared()
                .find(|(_, sample)| session::cloud::frame_name(&sample.file) == name)
                .ok_or_else(|| {
                    format!(
                        "--fit-checkpoint {name:?} is not a compared image of the capture ({})",
                        names()
                    )
                })?,
            None => compared()
                .next()
                .ok_or_else(|| format!("the capture compares no image for the {}", request.kind.name()))?,
        }
        .0;
        Ok(Self { request, sample, out })
    }
}

/// Q-2037: a front capture's `[[cloud_phase]]` seconds for each of `samples` (its compared images, named by file
/// stem); an entry naming no image is refused.
fn front_cloud_pins(capture: &Capture, samples: &[Sample]) -> Result<Vec<Option<f64>>> {
    let files: Vec<&str> = samples.iter().map(|sample| sample.file.as_str()).collect();
    Ok(session::cloud::front_pins(&capture.cloud_phase, &files)?)
}

/// Q-2040: a front capture's `[[preview_phase]]` seconds for each of `samples` (its compared images, named by file
/// stem); an entry naming no image is refused.
fn front_preview_pins(capture: &Capture, samples: &[Sample]) -> Result<Vec<Option<f64>>> {
    let files: Vec<&str> = samples.iter().map(|sample| sample.file.as_str()).collect();
    Ok(session::preview_phase::front_pins(
        &capture.preview_phase,
        &files,
    )?)
}

fn run_one(
    file: &Path,
    out: &Path,
    mount: Arc<Content>,
    gpu: &mut Option<GpuDevice>,
    entry: &mut EntryReport,
    reference_root: Option<&Path>,
    fit: Option<&session::fit::Request>,
) -> Result<()> {
    let (capture, warnings) = read_manifest(file)?;
    entry.warnings = warnings;
    entry.id = capture.id.clone().unwrap_or_else(|| entry.file.clone());
    entry.tolerance = capture.tolerance.clone().unwrap_or_default();
    let render_only = reference_root.is_none();
    if !render_only {
        // Q-2035: this comparison has no per-category scores to hold `tolerance.regions` to.
        entry.tolerance.whole_frame()?;
    }
    if let Some(root) = reference_root {
        let milestone = capture.milestone.unwrap_or_else(|| folder_milestone(root, file));
        if milestone > CURRENT_MILESTONE {
            return Err(LaterMilestone(milestone).into());
        }
        if milestone > timeline::FRONT_END_MILESTONE {
            return Err(NeedsSession(milestone).into());
        }
    }
    let folder = file.parent().ok_or("capture has no parent folder")?;
    let file_id = folder
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let route = options::parts(
        &capture,
        capture
            .id
            .as_deref()
            .unwrap_or(file_id)
            .rsplit('/')
            .next()
            .unwrap_or(file_id),
    )
    .or_else(|| options::parts(&capture, file_id));
    if capture.front.is_none() && route.is_none() {
        return Err(PrerequisiteMissing("manifest has no [front] or options page recording".into()).into());
    }
    let options_assets = route.map(|_| mount.resolver()).transpose()?;
    let profile = if let Some(assets) = &options_assets {
        RuntimeProfile::load(assets, &[])?.profile
    } else {
        mount.profile()?
    };
    let route = route
        .map(|(page, nation)| {
            let assets = options_assets.as_ref().ok_or("missing options capture content")?;
            let content = FrontContent::load(profile.clone(), &ReleaseProfile(assets))?;
            Route::resolve(&capture, &content, page, nation)
        })
        .transpose()?;
    let mut direct = Front {
        stub: Default::default(),
        actions: vec![],
        cursor: None,
        login_nation: None,
        at: None,
        loading_window: None,
        state: None,
    };
    if let Some(route) = &route {
        direct.at = Some(cs_engine::capture::front::At {
            event: Event::Window(route.window.clone()),
            dt: 0.0,
            within: 0.0,
        });
    }
    entry.route = route;
    let front = capture.front.as_ref().unwrap_or(&direct);
    check_login_nation(&profile, front)?;
    let stub = StubConfig::from_table(front.stub.clone())?;
    let script = replay::script(&front.actions)?;
    let Viewport { width, height } = capture.viewport.ok_or("capture requires a viewport")?;
    let mut samples = timeline::samples(&capture, front, !render_only)?;
    if samples.iter().all(|sample| sample.skip_reason.is_some()) {
        entry.frames.extend(
            samples
                .into_iter()
                .filter_map(|sample| Some(FrameReport::skipped(sample.file, sample.skip_reason?))),
        );
        return Err(PrerequisiteMissing("no frame was compared".into()).into());
    }
    let placement_only = !render_only && placement_viewport([width, height]);
    let font_override = reference_root
        .filter(|_| !placement_only)
        .map(|root| FontOverride::load(root, capture.text_face.as_ref()))
        .transpose()?
        .flatten();
    let step = capture
        .sequence
        .as_ref()
        .map_or(model::DEFAULT_SEQUENCE_STEP, |sequence| sequence.step);
    let setup = Setup {
        content: mount,
        script,
        step,
        size: PixelSize::new(width, height),
        settings: settings(&profile, &capture.settings),
        profile,
        front,
        create_slide_end: timeline::create_slide_end(capture.kind(), front.state),
        route: entry.route.as_ref(),
        options_assets,
        font_override,
        opaque: capture.opaque.iter().map(|region| region.rect).collect(),
    };
    if !render_only
        && !placement_only
        && capture.kind() == model::Kind::Screenshot
        && let Some(sample) = samples.first_mut()
        && sample.skip_reason.is_none()
    {
        sample.file = screenshot_file(folder)?;
    }
    // Q-2037, Q-2040: the `[[cloud_phase]]` and `[[preview_phase]]` pins, by compared image, and the phase fit's
    // image.
    let clouds = front_cloud_pins(&capture, &samples)?;
    let previews = front_preview_pins(&capture, &samples)?;
    let front_fit = fit
        .map(|request| FrontFit::new(request, &samples, out))
        .transpose()?;
    let choices: Vec<_> = stub
        .unknown_appearance_races()
        .map(|(slot, race)| {
            let counts = if render_only || placement_only {
                [1, 1]
            } else {
                appearance_counts(&setup.profile, race)
            };
            (slot, counts)
        })
        .collect();
    let mut appearances = BTreeMap::new();
    let mut best = None::<(BTreeMap<u8, [u16; 2]>, Trial)>;
    let draws = Draws {
        render_only: render_only || placement_only,
        clouds: &clouds,
        previews: &previews,
        fit: None,
    };
    if front_fit.is_none() || !choices.is_empty() {
        enumerate(&choices, &mut appearances, &mut |appearance| {
            let trial = Trial::run(&setup, &capture, &samples, folder, gpu, appearance, &draws)?;
            if best.as_ref().is_none_or(|(_, best)| trial.score() < best.score()) {
                best = Some((appearance.clone(), trial));
            }
            Ok(())
        })?;
    }
    // Q-2037, Q-2040 (REF-035): the phase fit runs on its image as the best appearance draws it, and ends the capture.
    if let Some(front_fit) = &front_fit {
        let appearance = best.map(|(appearance, _)| appearance).unwrap_or_default();
        let draws = Draws {
            fit: Some(front_fit),
            ..draws
        };
        let trial = Trial::run(&setup, &capture, &samples, folder, gpu, &appearance, &draws)?;
        return if trial.fitted {
            Ok(())
        } else {
            Err(format!(
                "the {}'s image was never drawn, so nothing was fitted",
                front_fit.request.kind.name()
            )
            .into())
        };
    }
    let Some((appearance, trial)) = best else {
        return Err("no appearance combination was rendered".into());
    };
    entry.appearance = appearance;
    entry.loading_window = trial.loading_window;
    let mut compared = 0;
    let mut failures = 0;
    let mut closed_window = None;
    for (index, result) in trial.frames.into_iter().enumerate() {
        let mut report = result.report;
        if report.status == "not_compared" {
            entry.frames.push(report);
            continue;
        }
        compared += 1;
        if report.status == "failed" {
            failures += 1;
        }
        if render_only {
            let image = result
                .actual
                .ok_or("capture render did not produce an image")?
                .image;
            images::write_png(&out.join(&report.file), &image)?;
        } else if placement_only {
            // REF-017 (Q-2100): no pixel is compared; every window the capture lists is open at the frame.
            let open = report.position.as_ref().map(|position| &position.windows);
            let closed = capture
                .windows
                .iter()
                .flatten()
                .find(|name| !open.is_some_and(|open| open.contains_key(name.as_str())));
            if let Some(name) = closed {
                let reason = format!(
                    "listed window {name:?} is not open at frame {:?} (REF-017, Q-2100)",
                    report.file
                );
                report.status = "failed";
                report.reason = Some(reason.clone());
                closed_window.get_or_insert(reason);
            } else {
                report.status = "replayed";
            }
        } else if let Some(rendered) = result.actual {
            let artifact_dir = out.join(format!("frame-{index:04}"));
            let source = folder.join(&report.file);
            let (expected, _) = images::read_png(&source)?;
            images::write_ui_artifacts(
                &artifact_dir,
                &source,
                &expected,
                &rendered.image,
                rendered.world_bounds(&setup.opaque),
            )?;
            report.artifacts = Some(artifact_dir);
        }
        entry.frames.push(report);
    }
    if placement_only {
        return Err(closed_window.map_or_else(|| Replayed.into(), Into::into));
    }
    if compared == 0 {
        return Err("no frame was compared".into());
    }
    if failures != 0 {
        return Err(format!("{failures} frame(s) exceeded capture tolerance").into());
    }
    Ok(())
}

/// REF-018 (Q-2306): a `[front]` `login_nation` must be a nation the login screen can show (a creation nation of the
/// profile, GST-040's choices); another is a setup error, refused when the capture loads, naming the key.
fn check_login_nation(profile: &Profile, front: &Front) -> Result<()> {
    let Some(nation) = front.login_nation else {
        return Ok(());
    };
    let nations = profile.front_data().creation.nation_ids();
    if nations.contains(&nation) {
        return Ok(());
    }
    Err(format!(
        "[front] login_nation {nation} is no nation of the profile (its nations: {nations:?}; Q-2306)"
    )
    .into())
}

fn appearance_counts(profile: &Profile, race: u16) -> [u16; 2] {
    let row = profile
        .front_data()
        .creation
        .table("races")
        .and_then(|table| table.get(u32::from(race)));
    ["face_count", "hair_count"].map(|column| match row.and_then(|row| row.get(column)) {
        Some(Cell::UInt(count)) => u16::try_from(count).unwrap_or(1).max(1),
        _ => 1,
    })
}

fn enumerate(
    choices: &[(u8, [u16; 2])],
    set: &mut BTreeMap<u8, [u16; 2]>,
    run: &mut impl FnMut(&BTreeMap<u8, [u16; 2]>) -> Result<()>,
) -> Result<()> {
    let Some((&(slot, [faces, hairs]), rest)) = choices.split_first() else {
        return run(set);
    };
    for face in 0..faces {
        for hair in 0..hairs {
            set.insert(slot, [face, hair]);
            enumerate(rest, set, run)?;
        }
    }
    Ok(())
}

struct Trial {
    frames: Vec<FrameResult>,
    loading_window: Option<String>,
    /// Q-2037, Q-2040: the trial ran the phase fit and stopped there.
    fitted: bool,
}

/// How a trial draws its compared images.
#[derive(Clone, Copy)]
struct Draws<'a> {
    render_only: bool,
    /// Q-2037: each sample's `[[cloud_phase]]` seconds, set on the drawn sky before each draw of the sample.
    clouds: &'a [Option<f64>],
    /// Q-2040: each sample's `[[preview_phase]]` seconds, set on the inventory preview's clock before each draw of the
    /// sample.
    previews: &'a [Option<f64>],
    /// Q-2037, Q-2040: the cloud or preview phase fit, run at its image's first draw.
    fit: Option<&'a FrontFit<'a>>,
}

struct FrameResult {
    report: FrameReport,
    actual: Option<Rendered>,
}

impl FrameResult {
    fn score(&self) -> (u8, f64) {
        match &self.report.comparison {
            Some(comparison) => comparison.score(),
            None if self.report.status == "failed" => (1, f64::INFINITY),
            None => (0, 0.0),
        }
    }
}

impl FrameReport {
    fn skipped(file: String, reason: String) -> Self {
        Self {
            file,
            position: None,
            status: "not_compared",
            reason: Some(reason),
            comparison: None,
            splash: None,
            artifacts: None,
        }
    }
}

impl Trial {
    fn score(&self) -> (usize, f64) {
        let mut failed = 0;
        let mut difference = 0.0;
        for frame in &self.frames {
            let (status, mean) = frame.score();
            failed += usize::from(status != 0);
            difference += mean;
        }
        (failed, difference)
    }

    fn run(
        setup: &Setup<'_>,
        capture: &Capture,
        samples: &[Sample],
        folder: &Path,
        gpu: &mut Option<GpuDevice>,
        appearance: &BTreeMap<u8, [u16; 2]>,
        draws: &Draws<'_>,
    ) -> Result<Self> {
        let render_only = draws.render_only;
        let mut results: Vec<_> = samples
            .iter()
            .map(|sample| {
                sample.skip_reason.as_ref().map(|reason| FrameResult {
                    report: FrameReport::skipped(sample.file.clone(), reason.clone()),
                    actual: None,
                })
            })
            .collect();
        let required: BTreeSet<_> = samples
            .iter()
            .filter(|sample| sample.skip_reason.is_none())
            .map(|sample| &sample.event)
            .collect();
        let mut probe = setup.session(appearance)?;
        // The probe aligns with the run, so it draws as the run does.
        let seed = capture_seed(&setup.settings);
        probe.front.set_presentation_seed(seed);
        let mut probe_scene = None;
        let mut wait_until = None;
        while probe.now < u64::from(MAX_TICKS) {
            probe.frame()?;
            require_layout(&probe.front)?;
            // Alignment uses the same chosen clip as the rendered run.
            if probe_scene.is_none() && probe.front.select_camera().is_some() {
                if gpu.is_none() {
                    *gpu = Some(GpuDevice::headless()?);
                }
                let mut renderer = Renderer::new(
                    Arc::clone(&setup.content),
                    gpu.as_ref().ok_or("no headless GPU")?,
                    &probe.front,
                    setup.size,
                    |key| setup.settings.get(key),
                )?;
                renderer.scene.configure(seed, capture)?;
                probe.front.follow_chosen_clip(true);
                probe_scene = Some(renderer.scene);
            }
            if let Some(scene) = &mut probe_scene {
                scene.tick(&mut probe.front)?;
            }
            if probe.finished()
                && required.iter().all(|&event| probe.events.contains_key(event))
                && (setup.front.loading_window.is_none() || probe.loading_window.is_some())
            {
                break;
            }
            if probe.finished() {
                let deadline = *wait_until.get_or_insert_with(|| probe.now + (120.0 / setup.step) as u64);
                if probe.now >= deadline {
                    break;
                }
            }
        }
        if !probe.finished() {
            return Err("front script exceeded the capture clock limit".into());
        }
        let schedule = timeline::schedule(samples, &probe.events, f64::from(setup.step as f32))?;
        let loading_window = probe.loading_window;
        if let Some(wanted) = &setup.front.loading_window
            && loading_window.as_ref() != Some(wanted)
        {
            return Err(format!("expected loading window {wanted:?}, reached {loading_window:?}").into());
        }
        drop((probe.front, probe_scene));
        if gpu.is_none() {
            *gpu = Some(GpuDevice::headless()?);
        }
        let gpu = gpu.as_ref().ok_or("no headless GPU")?;
        let mut session = setup.session(appearance)?;
        session.front.follow_chosen_clip(true);
        let mut renderer = Renderer::new(
            Arc::clone(&setup.content),
            gpu,
            &session.front,
            setup.size,
            |key| setup.settings.get(key),
        )?;
        session.front.set_presentation_seed(seed);
        renderer.scene.configure(seed, capture)?;
        if let (Some(route), Some(assets)) = (setup.route, &setup.options_assets) {
            renderer.scene.set_options_player(options::placeholder_asset(
                &setup.profile,
                &ReleaseProfile(assets),
                route,
            ));
        }
        let tolerance = capture.tolerance.clone().unwrap_or_default();
        for (tick, indexes) in schedule {
            while session.now <= tick {
                session.frame()?;
                renderer.scene.tick(&mut session.front)?;
            }
            for index in indexes {
                let sample = samples.get(index).ok_or("invalid sample index")?;
                let splash = session
                    .events
                    .get(&Event::Screen("splash".into()))
                    .copied()
                    .unwrap_or(tick);
                let clock = session.front.front_time().now;
                let elapsed = (tick.saturating_sub(splash)) as f64 * setup.step;
                require_layout(&session.front)?;
                let world_bounds = !render_only && capture.camera.is_none();
                // Q-2037 (REF-033): a pinned image draws its clouds at the pin's seconds of scroll, whatever the
                // sky's accumulator held, in each frame drawn for it.
                if let Some(seconds) = draws.clouds.get(index).copied().flatten() {
                    renderer.scene.session_cloud_phase(seconds).ok_or_else(|| {
                        format!(
                            "cloud_phase for checkpoint {:?}: the frame the report compares draws no sky (Q-2037)",
                            session::cloud::frame_name(&sample.file)
                        )
                    })?;
                }
                // Q-2040 (REF-033): a pinned image draws the inventory preview's idle clip at the pin's seconds,
                // whatever its clock had added up, in each frame drawn for it.
                let pinned_preview = draws.previews.get(index).copied().flatten();
                if let Some(seconds) = pinned_preview {
                    renderer
                        .scene
                        .session_preview_phase(&session.front, seconds)
                        .ok_or_else(|| {
                            format!(
                                "preview_phase for checkpoint {:?}: the frame the report compares draws no inventory \
                                 preview (the inventory window or its area_char is not shown) (Q-2040)",
                                session::cloud::frame_name(&sample.file)
                            )
                        })?;
                }
                // Q-2037, Q-2040 (REF-035): the phase fit runs on its image's first draw, and ends the trial.
                if let Some(fit) = draws.fit.filter(|fit| fit.sample == index) {
                    let checkpoint = session::cloud::frame_name(&sample.file);
                    let frame = folder.join(&sample.file);
                    let area = session.front.inventory_preview().map(|(rect, _)| rect);
                    let front = &mut session.front;
                    let mut draw = |renderer: &mut Renderer| -> Result<cs_render::RgbaImage> {
                        Ok(renderer
                            .frame(front, sample.state, elapsed, clock, world_bounds)?
                            .image)
                    };
                    if fit.request.kind == session::fit::FitKind::PreviewPhase {
                        let area = area.ok_or_else(|| {
                            format!(
                                "checkpoint {checkpoint:?} ({clock} s) draws no inventory preview to fit (the \
                                 inventory window is closed)"
                            )
                        })?;
                        let at = session::preview_phase::FitFrame {
                            checkpoint,
                            time: clock,
                            frame: &frame,
                            area,
                            pinned: pinned_preview,
                            step: fit.request.phase_step,
                            out: fit.out,
                        };
                        session::preview_phase::fit_frame(&mut renderer, &mut draw, &at)?;
                    } else {
                        let at = session::cloud::FitFrame {
                            checkpoint,
                            time: clock,
                            frame: &frame,
                            pinned: draws.clouds.get(index).copied().flatten(),
                            step: fit.request.phase_step,
                            out: fit.out,
                        };
                        session::cloud::fit_frame(&mut renderer, &mut draw, &at)?;
                    }
                    return Ok(Self {
                        frames: Vec::new(),
                        loading_window,
                        fitted: true,
                    });
                }
                let mut rendered =
                    renderer.frame(&mut session.front, sample.state, elapsed, clock, world_bounds)?;
                let state = session.front.state();
                let mut report = FrameReport {
                    file: sample.file.clone(),
                    position: Some(FramePosition {
                        tick,
                        run_time: session.front.front_time().now,
                        screen: state.screen.name(),
                        camera_path: state.camera_path,
                        camera_time: state.camera_time,
                        windows: session
                            .front
                            .ui
                            .windows
                            .visible()
                            .map(|(_, window)| (window.name().to_owned(), window.rect()))
                            .collect(),
                    }),
                    status: "rendered",
                    reason: None,
                    comparison: None,
                    splash: match sample.state {
                        Some(State::Splash { group, opacity }) => Some(SplashReport { group, opacity }),
                        _ => None,
                    },
                    artifacts: None,
                };
                let result = if render_only {
                    FrameResult {
                        report,
                        actual: Some(rendered),
                    }
                } else {
                    let (expected, alpha) = images::read_png(&folder.join(&sample.file))?;
                    if !alpha {
                        images::drop_alpha(&mut rendered.image);
                        if let Some(UiOnly { black, white }) = &mut rendered.ui_only {
                            images::drop_alpha(black);
                            images::drop_alpha(white);
                        }
                    }
                    report.comparison = images::compare_ui(
                        &expected,
                        &rendered.image,
                        &rendered.text,
                        &tolerance,
                        capture.tolerance.is_some(),
                        rendered.world_bounds(&setup.opaque),
                    );
                    report.status = match &report.comparison {
                        None => {
                            report.reason = Some("reference PNG dimensions differ from viewport".into());
                            "failed"
                        }
                        Some(comparison) if comparison.metrics.is_none() => {
                            report.reason = Some("no compared area".into());
                            "not_compared"
                        }
                        Some(comparison) if comparison.passed() => "passed",
                        Some(comparison) => {
                            report.reason = comparison.failure.map(str::to_owned);
                            "failed"
                        }
                    };
                    let actual = (report.status == "failed").then_some(rendered);
                    FrameResult { report, actual }
                };
                let best = results.get_mut(index).ok_or("invalid sample result index")?;
                if best.as_ref().is_none_or(|best| result.score() < best.score()) {
                    *best = Some(result);
                }
            }
        }
        let frames = results
            .into_iter()
            .map(|result| result.ok_or_else(|| "missing capture frame".into()))
            .collect::<Result<_>>()?;
        Ok(Self {
            frames,
            loading_window,
            fitted: false,
        })
    }
}

fn require_layout(front: &FrontRuntime) -> Result<()> {
    for (_, window) in front.ui.windows.visible() {
        if let Some(layout) = window.layout_asset()
            && !front.content.layouts.contains_key(layout)
        {
            return Err(PrerequisiteMissing(layout.into()).into());
        }
    }
    if front.screen() == Screen::Startup && !front.state().boxes.is_empty() {
        return Err("client startup posted an error".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REF-020, REF-033: capture mode is developer-only and takes exactly one mode with the paths it needs; a
    /// session run needs a server, recording is a session option, and a realm only names a server's realm.
    #[test]
    fn ref_020_capture_options_pick_one_mode_and_refuse_incomplete_or_mixed_sets() {
        let parse = |args: &str| Command::parse(&args.split(' ').map(OsString::from).collect::<Vec<_>>());
        let ok = |args: &str| parse(args).unwrap_or_else(|error| panic!("{args}: {error}"));

        let one = ok("--dev --capture cap/capture.toml --content pkg --report out");
        assert!(one.mode == Mode::Capture && !one.record && one.server.is_none());
        assert_eq!(one.input.as_deref(), Some(Path::new("cap/capture.toml")));
        assert_eq!(one.source.as_deref(), Some(Path::new("pkg")));
        assert_eq!(one.report, Path::new("out"));
        // `--run-captures` takes its root only when one follows.
        let all = ok("--dev --run-captures --report out");
        assert!(all.mode == Mode::Captures && all.input.is_none() && all.source.is_none());
        let rooted = ok("--dev --run-captures root --content store --report out");
        assert_eq!(rooted.input.as_deref(), Some(Path::new("root")));
        let smoke = ok("--dev --smoke --content release --report out");
        assert!(smoke.mode == Mode::Smoke && smoke.input.is_none());
        let session = ok(
            "--dev --run-session dir --content pkg --report out --server host.invalid:15000 --realm r --record",
        );
        assert!(session.mode == Mode::Session && session.record && session.server.is_some());
        // TST-050: `--run-sequences` takes its root, the release and the report, and a row or sequence filter.
        let sequences =
            ok("--dev --run-sequences root --content store/channels/live.release --report out --filter rr");
        assert!(sequences.mode == Mode::Sequences && sequences.filter.as_deref() == Some("rr"));
        assert_eq!(sequences.input.as_deref(), Some(Path::new("root")));
        assert_eq!(sequences.frames, None, "off by default");
        // TST-050: `--frames <seconds>` writes the frame dump of each played sequence.
        let dumped = ok("--dev --run-sequences root --content pkg --report out --frames 0.5");
        assert_eq!(dumped.frames, Some(0.5));
        // Q-2673: `--world-rate <fps>` runs the replays' world at least that many steps a second.
        assert_eq!(rooted.world_rate, None, "off by default");
        let stepped = ok("--dev --run-captures root --content store --report out --world-rate 30");
        assert_eq!(stepped.world_rate, Some(30.0));

        for (args, error) in [
            (
                "--capture cap --content pkg --report out",
                "capture mode requires --dev",
            ),
            (
                "--dev --capture cap --smoke --report out",
                "choose one capture mode",
            ),
            (
                "--dev --report out",
                "capture mode requires --capture, --run-captures or --run-session",
            ),
            (
                "--dev --capture cap --bogus x",
                "unknown or repeated capture option --bogus",
            ),
            (
                "--dev --capture cap --content a --content b",
                "repeated capture option --content",
            ),
            (
                "--dev --capture cap --content --report out",
                "--content needs a value",
            ),
            (
                "--dev --capture cap --report out",
                "capture mode requires a capture path and --content <dir>|<release>",
            ),
            (
                "--dev --smoke --report out",
                "--smoke requires --content <release>",
            ),
            (
                "--dev --capture cap --content pkg --report out --record",
                "incompatible session options",
            ),
            (
                "--dev --capture cap --content pkg --report out --server h:1",
                "incompatible session options",
            ),
            (
                "--dev --run-captures root --report out --realm r",
                "incompatible session options",
            ),
            (
                "--dev --run-session dir --content pkg --report out",
                "--run-session requires --server <host:port>",
            ),
            (
                "--dev --run-sequences root --report out",
                "--run-sequences requires a sequences root and --content <release> (or --compare <report>)",
            ),
            (
                "--dev --run-sequences root --content pkg --report out --server h:1",
                "incompatible session options",
            ),
            (
                "--dev --run-session dir --content pkg --report out --server nohost",
                "--server needs host:port",
            ),
            (
                "--dev --capture cap --content pkg",
                "capture mode requires --report <dir>",
            ),
            (
                "--dev --run-sequences root --content pkg --report out --world-rate 30",
                "--world-rate needs --run-captures",
            ),
            (
                "--dev --run-captures root --content pkg --report out --world-rate 0",
                "--world-rate needs a number of steps a second above 0, at most 1000",
            ),
            (
                "--dev --run-captures root --content pkg --report out --world-rate 1001",
                "--world-rate needs a number of steps a second above 0, at most 1000",
            ),
            (
                "--dev --run-captures root --content pkg --report out --world-rate fast",
                "--world-rate needs a number of steps a second above 0, at most 1000",
            ),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(error), "{args}");
        }
    }

    /// REF-035 (Q-1993): `--filter` picks one capture of `--run-captures`; the developer facing fit,
    /// `--fit-npc-facing <template>[@x,z]` with an optional `--fit-checkpoint`, runs on the capture it picks.
    #[test]
    fn q1993_facing_fit_options_need_run_captures_with_a_filter() {
        let parse = |args: &str| Command::parse(&args.split(' ').map(OsString::from).collect::<Vec<_>>());
        let fit = parse(
            "--dev --run-captures root --content pkg --report out --filter session/walk --fit-npc-facing 7@-3,4.5 \
             --fit-checkpoint arrival",
        )
        .unwrap();
        assert_eq!(fit.filter.as_deref(), Some("session/walk"));
        assert_eq!(
            fit.fit,
            Some(session::fit::Request {
                kind: session::fit::FitKind::Facing,
                template: 7,
                near: Some([-3.0, 4.5]),
                checkpoint: Some("arrival".into()),
                step: session::fit::STEP_DEGREES,
                phase_step: None,
                span: None,
            })
        );
        // `--fit-step <degrees>` sets the step between the headings tried.
        let stepped = parse(
            "--dev --run-captures root --content pkg --report out --filter walk --fit-step 1 --fit-npc-facing 7",
        )
        .unwrap();
        assert_eq!(stepped.fit.map(|fit| fit.step), Some(1));
        let plain = parse("--dev --run-captures root --content pkg --report out --filter walk").unwrap();
        assert!(plain.fit.is_none() && plain.filter.as_deref() == Some("walk"));
        for (args, error) in [
            (
                "--dev --run-captures root --content pkg --report out --fit-npc-facing 7",
                "--fit-npc-facing needs --run-captures with --filter <capture>",
            ),
            (
                "--dev --capture cap --content pkg --report out --filter walk",
                "--filter needs --run-captures or --run-sequences",
            ),
            (
                "--dev --run-sequences root --content pkg --report out --frames 0",
                "--frames needs a number of seconds above 0",
            ),
            (
                "--dev --run-sequences root --content pkg --report out --frames soon",
                "--frames needs a number of seconds above 0",
            ),
            (
                "--dev --run-captures root --content pkg --report out --frames 1",
                "--frames needs --run-sequences playing against --content",
            ),
            (
                "--dev --run-sequences root --compare earlier --report out --frames 1",
                "--frames needs --run-sequences playing against --content",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter walk --fit-checkpoint arrival",
                "--fit-checkpoint needs --fit-npc-facing, --fit-npc-pose, --fit-cloud-phase, --fit-preview-phase or \
                 --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter walk --fit-npc-facing seven",
                "--fit-npc-facing needs <template>[@x,z], not \"seven\"",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter walk --fit-step 1",
                "--fit-step needs --fit-npc-facing, --fit-cloud-phase, --fit-preview-phase or --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter walk --fit-npc-facing 7 --fit-step 7",
                "--fit-step needs a whole number of degrees from 1 to 90 that divides 360, not \"7\"",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter walk --fit-npc-facing 7 --fit-step 1 \
                 --fit-step 2",
                "repeated capture option --fit-step",
            ),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(error), "{args}");
        }
        let walk = Path::new("session/walk/capture.toml");
        let versioned = Path::new("v2/session/walk/capture.toml");
        let runs = |filter| {
            Selection {
                filter,
                ..Selection::default()
            }
            .runs(versioned, walk)
        };
        assert!(
            runs(None) && runs(Some("walk")) && runs(Some("session/walk")) && runs(Some("v2/session/walk"))
        );
        assert!(!runs(Some("session")) && !runs(Some("wal")) && !runs(Some("session/other")));
    }

    /// REF-034 (#67 19825): a capture whose session report failed counts its text-edge regions in `report.json`;
    /// one whose only failures are text edges is counted apart there, and its `FAILED` console line names them. A
    /// capture with another failure, or failing otherwise, is not.
    #[test]
    fn ref_034_console_line_and_report_count_captures_failing_only_on_text_edges() {
        let mut report = Report::default();
        let mut only = EntryReport::new("session/only".into());
        report.settle(
            &mut only,
            Err(session::Exceeded {
                text_edge_regions: 2,
                only_text_edges: vec!["bar".into(), "strip".into()],
            }
            .into()),
        );
        assert_eq!(
            only.line(),
            "FAILED session/only (checkpoint exceeded tolerance; see session summary) (only text edges: bar, strip)"
        );
        let mut mixed = EntryReport::new("session/mixed".into());
        report.settle(
            &mut mixed,
            Err(session::Exceeded {
                text_edge_regions: 1,
                only_text_edges: vec![],
            }
            .into()),
        );
        assert_eq!(
            mixed.line(),
            "FAILED session/mixed (checkpoint exceeded tolerance; see session summary)"
        );
        let mut other = EntryReport::new("session/other".into());
        report.settle(&mut other, Err("the replay stopped".into()));
        assert_eq!(other.line(), "FAILED session/other (the replay stopped)");
        let mut passed = EntryReport::new("session/passed".into());
        report.settle(&mut passed, Ok(()));
        assert_eq!(passed.line(), "PASS session/passed");
        assert_eq!((report.failed, report.passed, report.text_edges_only), (3, 1, 1));
        report.captures = vec![only, mixed, other];
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["text_edges_only"], 1, "{json}");
        let captures = &json["captures"];
        assert_eq!(
            (
                &captures[0]["text_edge_regions"],
                &captures[1]["text_edge_regions"],
                &captures[2]["text_edge_regions"]
            ),
            (
                &serde_json::json!(2),
                &serde_json::json!(1),
                &serde_json::json!(0)
            ),
            "{json}"
        );
        assert_eq!(
            captures[0]["only_text_edges"],
            serde_json::json!(["bar", "strip"])
        );
        assert!(captures[1].get("only_text_edges").is_none(), "{json}");
    }

    /// TST-057, STR-013: a capture whose run left a text with a placeholder the formatter could not fill fails,
    /// whatever its run gave otherwise: its console line and `report.json` name the placeholder, the argument and the
    /// string. A failure on text edges alone (#67 19825) with one is no longer counted apart. The same run whose text
    /// fills its placeholder passes.
    #[test]
    fn tst_057_str_013_a_raw_placeholder_fails_the_capture() {
        // The formatter's warning is reached by other tests too (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::tst_057_str_013_a_raw_placeholder_fails_the_capture"
        )) {
            return;
        }
        use cs_formats::strings::format::{Formatter, Value as Argument};

        let en = Formatter::new("en");
        let raw = Warnings::raw_placeholders();
        let dispatch = raw.run_dispatch();
        let _log = tracing::dispatcher::set_default(&dispatch);
        // A capture's run that shows a synthetic text, whose `{count:int}` it gives `count`, and ends with `result`.
        let run = |count: Argument<'static>, result: Result<()>| {
            raw.watch(|| {
                let shown =
                    en.format_text("hud.synthetic.arrows", "{count:int} arrows left", |_| Some(count));
                assert!(shown.ends_with(" arrows left"), "{shown}");
                result
            })
        };
        let why = "raw placeholder (STR-013): {count:int} (argument count, given text) in string hud.synthetic.arrows";
        let mut report = Report::default();

        let mut raw_text = EntryReport::new("front/raw".into());
        let (result, found) = run(Argument::Text("many"), Ok(()));
        report.settle(&mut raw_text, result);
        report.raw_placeholders(&mut raw_text, found);
        assert_eq!(raw_text.line(), format!("FAILED front/raw ({why})"));

        let mut filled = EntryReport::new("front/filled".into());
        let (result, found) = run(Argument::UInt(3), Ok(()));
        report.settle(&mut filled, result);
        report.raw_placeholders(&mut filled, found);
        assert_eq!(filled.line(), "PASS front/filled");

        let mut edges = EntryReport::new("session/edges".into());
        let exceeded = session::Exceeded {
            text_edge_regions: 1,
            only_text_edges: vec!["bar".into()],
        };
        let (result, found) = run(Argument::Text("many"), Err(exceeded.into()));
        report.settle(&mut edges, result);
        report.raw_placeholders(&mut edges, found);
        assert_eq!(
            edges.line(),
            format!("FAILED session/edges ({why}; checkpoint exceeded tolerance; see session summary)")
        );

        assert_eq!((report.passed, report.failed, report.text_edges_only), (1, 2, 0));
        report.captures = vec![raw_text, filled, edges];
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(
            json["captures"][0]["raw_placeholders"],
            serde_json::json!([{
                "argument": "count",
                "placeholder": "{count:int}",
                "kind": "text",
                "string_id": "hud.synthetic.arrows",
                "text": "{count:int} arrows left",
                "count": 1,
            }]),
            "{json}"
        );
        assert!(json["captures"][1].get("raw_placeholders").is_none(), "{json}");
        assert!(json["captures"][2].get("only_text_edges").is_none(), "{json}");
    }

    /// TST-051A: `--run-sequences <root> --compare <report>` compares an earlier report's CS lines again in place of
    /// playing against a release, so it takes no `--content`; `--compare` belongs to `--run-sequences` alone.
    #[test]
    fn tst_051a_compare_takes_an_earlier_report_in_place_of_the_content() {
        let parse = |args: &str| Command::parse(&args.split(' ').map(OsString::from).collect::<Vec<_>>());
        let ok = |args: &str| parse(args).unwrap_or_else(|error| panic!("{args}: {error}"));
        let again = ok("--dev --run-sequences root --compare earlier --report out --filter rr");
        assert!(again.mode == Mode::Sequences && again.source.is_none());
        assert_eq!(again.compare.as_deref(), Some(Path::new("earlier")));
        let played = ok("--dev --run-sequences root --content pkg --report out");
        assert!(played.compare.is_none());
        for (args, error) in [
            (
                "--dev --run-sequences root --content pkg --compare earlier --report out",
                "--compare reads an earlier report and plays nothing, so it takes no --content",
            ),
            (
                "--dev --run-captures root --content pkg --compare earlier --report out",
                "--compare needs --run-sequences",
            ),
            (
                "--dev --run-sequences root --compare earlier --compare later --report out",
                "repeated capture option --compare",
            ),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(error), "{args}");
        }
    }

    /// Q-2029 (REF-035): the developer pose fit, `--fit-npc-pose <template>[@x,z]` with an optional
    /// `--fit-checkpoint`, runs on the capture `--filter` picks, as the facing fit does; it takes no `--fit-step`, and
    /// one run fits a facing or a pose.
    #[test]
    fn q2029_pose_fit_options_need_run_captures_with_a_filter() {
        let parse = |args: &str| Command::parse(&args.split(' ').map(OsString::from).collect::<Vec<_>>());
        let fit = parse(
            "--dev --run-captures root --content pkg --report out --filter session/shop --fit-npc-pose 7@-3,4.5 \
             --fit-checkpoint bought",
        )
        .unwrap();
        assert_eq!(
            fit.fit,
            Some(session::fit::Request {
                kind: session::fit::FitKind::Pose,
                template: 7,
                near: Some([-3.0, 4.5]),
                checkpoint: Some("bought".into()),
                step: session::fit::STEP_DEGREES,
                phase_step: None,
                span: None,
            })
        );
        for (args, error) in [
            (
                "--dev --run-captures root --content pkg --report out --fit-npc-pose 7",
                "--fit-npc-pose needs --run-captures with --filter <capture>",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter shop --fit-npc-pose seven",
                "--fit-npc-pose needs <template>[@x,z], not \"seven\"",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter shop --fit-npc-pose 7 --fit-step 5",
                "--fit-step needs --fit-npc-facing, --fit-cloud-phase, --fit-preview-phase or --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter shop --fit-npc-pose 7 \
                 --fit-npc-facing 7",
                "choose one of --fit-npc-facing, --fit-npc-pose, --fit-cloud-phase, --fit-preview-phase and \
                 --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter shop --fit-npc-pose 7 \
                 --fit-npc-pose 8",
                "repeated capture option --fit-npc-pose",
            ),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(error), "{args}");
        }
    }

    /// Q-2037 (REF-035): the developer cloud phase fit, `--fit-cloud-phase` with an optional `--fit-checkpoint` and
    /// `--fit-step <seconds>`, runs on the capture `--filter` picks, as the NPC fits do; one run fits one thing.
    #[test]
    fn q2037_cloud_phase_fit_options_need_run_captures_with_a_filter() {
        let parse = |args: &str| Command::parse(&args.split(' ').map(OsString::from).collect::<Vec<_>>());
        let fit = parse(
            "--dev --run-captures root --content pkg --report out --filter front/select --fit-cloud-phase \
             --fit-checkpoint select",
        )
        .unwrap();
        assert_eq!(fit.filter.as_deref(), Some("front/select"));
        assert_eq!(
            fit.fit,
            Some(session::fit::Request {
                kind: session::fit::FitKind::CloudPhase,
                template: 0,
                near: None,
                checkpoint: Some("select".into()),
                step: session::fit::STEP_DEGREES,
                phase_step: None,
                span: None,
            })
        );
        let stepped = parse(
            "--dev --run-captures root --content pkg --report out --filter select --fit-step 0.025 --fit-cloud-phase",
        )
        .unwrap();
        assert_eq!(stepped.fit.and_then(|fit| fit.phase_step), Some(0.025));
        for (args, error) in [
            (
                "--dev --run-captures root --content pkg --report out --fit-cloud-phase",
                "--fit-cloud-phase needs --run-captures with --filter <capture>",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter select --fit-cloud-phase --fit-step 0",
                "--fit-step with --fit-cloud-phase needs a positive number of seconds, not \"0\"",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter select --fit-cloud-phase \
                 --fit-npc-facing 7",
                "choose one of --fit-npc-facing, --fit-npc-pose, --fit-cloud-phase, --fit-preview-phase and \
                 --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter select --fit-cloud-phase \
                 --fit-cloud-phase",
                "unknown or repeated capture option --fit-cloud-phase",
            ),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(error), "{args}");
        }
    }

    /// A synthetic front capture of the select screen: its stub, its actions and one compared `image.png`.
    const Q2037_FRONT_SHOT: &str = "id = 'front/select-sky'\nkind = 'screenshot'\nsetup = 'shared'\n\
        zone = 'zones/synthetic_intro.cszone'\n[viewport]\nwidth = 1024\nheight = 768\n[front]\n\
        [[front.stub.characters]]\nname = 'Alpha'\nrace = 1\nclass = 1\n\
        [[front.actions]]\nwait = 1.5\naction = 'login.submit'\nargs = { account = 'a', password = 'b' }\n";

    /// A synthetic front sequence capture comparing two listed frames.
    const Q2037_FRONT_FRAMES: &str = "id = 'front/opening'\nkind = 'sequence'\n[viewport]\nwidth = 1024\n\
        height = 768\n[front]\n[[frames]]\nfile = 'frame-0035.png'\nt = 0.0\n[[frames]]\nfile = 'frame-0036.png'\nt = 0.5\n";

    /// The capture `manifest` with `entries` added, parsed, and its compared images.
    fn q2037_front(manifest: &str, entries: &str) -> (Capture, Vec<Sample>) {
        let (capture, _) = model::parse(format!("{manifest}{entries}").as_bytes()).unwrap();
        let front = capture.front.as_ref().unwrap();
        let samples = timeline::samples(&capture, front, true).unwrap();
        (capture, samples)
    }

    /// Q-2037 (REF-033): a front capture (neither session nor setup) lists `[[cloud_phase]]` at the top level of its
    /// capture.toml, naming a compared image by its file's stem (`image` for `image.png`, `frame-0036` for a
    /// `[[frames]]` entry): that image's draws are pinned, and no other's. A name that is no compared image is refused.
    #[test]
    fn q2037_front_cloud_phase_pins_the_compared_image_it_names() {
        let (capture, samples) = q2037_front(Q2037_FRONT_SHOT, "");
        assert_eq!(front_cloud_pins(&capture, &samples).unwrap(), [None]);
        let (capture, samples) = q2037_front(
            Q2037_FRONT_SHOT,
            "[[cloud_phase]]\ncheckpoint = 'image'\nseconds = 12.35\nnotes = 'fitted'\n",
        );
        assert_eq!(
            samples
                .iter()
                .map(|sample| sample.file.as_str())
                .collect::<Vec<_>>(),
            ["image.png"]
        );
        assert_eq!(front_cloud_pins(&capture, &samples).unwrap(), [Some(12.35)]);
        let (capture, samples) = q2037_front(
            Q2037_FRONT_FRAMES,
            "[[cloud_phase]]\ncheckpoint = 'frame-0036'\nseconds = 3\n",
        );
        assert_eq!(front_cloud_pins(&capture, &samples).unwrap(), [None, Some(3.0)]);
        let (capture, samples) = q2037_front(
            Q2037_FRONT_SHOT,
            "[[cloud_phase]]\ncheckpoint = 'login'\nseconds = 1\n",
        );
        assert_eq!(
            front_cloud_pins(&capture, &samples).unwrap_err().to_string(),
            "cloud_phase names unknown checkpoint \"login\" (Q-2037): a front capture's checkpoints are its compared \
             images, by file stem (image)"
        );
        let (capture, samples) = q2037_front(
            Q2037_FRONT_FRAMES,
            "[[cloud_phase]]\ncheckpoint = 'frame-0035.png'\nseconds = 1\n",
        );
        assert!(front_cloud_pins(&capture, &samples).is_err());
        // The model's own checks hold for front captures too.
        let error = model::parse(
            format!("{Q2037_FRONT_SHOT}[[cloud_phase]]\ncheckpoint = 'image'\nseconds = -1\n").as_bytes(),
        )
        .err()
        .unwrap();
        assert!(error.contains("needs a finite, nonnegative `seconds`"), "{error}");
    }

    /// Q-2037 (REF-035): a front capture's cloud phase fit runs on the compared image `--fit-checkpoint` names by file
    /// stem, else the first compared image; another name is refused, listing the images.
    #[test]
    fn q2037_front_cloud_fit_runs_on_the_named_or_first_compared_image() {
        let out = Path::new("out");
        let (_, samples) = q2037_front(Q2037_FRONT_FRAMES, "");
        let first = session::fit::Request::cloud(None).unwrap();
        assert_eq!(FrontFit::new(&first, &samples, out).unwrap().sample, 0);
        let named = session::fit::Request::cloud(Some("frame-0036".into())).unwrap();
        assert_eq!(FrontFit::new(&named, &samples, out).unwrap().sample, 1);
        let other = session::fit::Request::cloud(Some("frame-0037".into())).unwrap();
        assert_eq!(
            FrontFit::new(&other, &samples, out).err().unwrap().to_string(),
            "--fit-checkpoint \"frame-0037\" is not a compared image of the capture (\"frame-0035\", \"frame-0036\")"
        );
        let (_, samples) = q2037_front(Q2037_FRONT_SHOT, "");
        assert_eq!(FrontFit::new(&first, &samples, out).unwrap().sample, 0);
    }

    /// Q-2040 (REF-035): the developer preview phase fit, `--fit-preview-phase` with an optional `--fit-checkpoint`
    /// and `--fit-step <seconds>`, runs on the capture `--filter` picks, as the other fits do; one run fits one thing.
    #[test]
    fn q2040_preview_phase_fit_options_need_run_captures_with_a_filter() {
        let parse = |args: &str| Command::parse(&args.split(' ').map(OsString::from).collect::<Vec<_>>());
        let fit = parse(
            "--dev --run-captures root --content pkg --report out --filter items/inventory --fit-preview-phase \
             --fit-checkpoint inventory",
        )
        .unwrap();
        assert_eq!(fit.filter.as_deref(), Some("items/inventory"));
        assert_eq!(
            fit.fit,
            Some(session::fit::Request {
                kind: session::fit::FitKind::PreviewPhase,
                template: 0,
                near: None,
                checkpoint: Some("inventory".into()),
                step: session::fit::STEP_DEGREES,
                phase_step: None,
                span: None,
            })
        );
        let stepped = parse(
            "--dev --run-captures root --content pkg --report out --filter inventory --fit-step 0.01 \
             --fit-preview-phase",
        )
        .unwrap();
        assert_eq!(stepped.fit.and_then(|fit| fit.phase_step), Some(0.01));
        for (args, error) in [
            (
                "--dev --run-captures root --content pkg --report out --fit-preview-phase",
                "--fit-preview-phase needs --run-captures with --filter <capture>",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter inventory --fit-preview-phase \
                 --fit-step -1",
                "--fit-step with --fit-preview-phase needs a positive number of seconds, not \"-1\"",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter inventory --fit-preview-phase \
                 --fit-cloud-phase",
                "choose one of --fit-npc-facing, --fit-npc-pose, --fit-cloud-phase, --fit-preview-phase and \
                 --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter inventory --fit-preview-phase \
                 --fit-preview-phase",
                "unknown or repeated capture option --fit-preview-phase",
            ),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(error), "{args}");
        }
    }

    /// Q-2071 (REF-035): the developer object effect time fit, `--fit-object-effect-time` with an optional
    /// `--fit-checkpoint`, `--fit-step <seconds>` and `--fit-span <seconds>`, runs on the capture `--filter` picks, as
    /// the other fits do; `--fit-span` is its own, and one run fits one thing.
    #[test]
    fn q2071_object_effect_time_fit_options_need_run_captures_with_a_filter() {
        let parse = |args: &str| Command::parse(&args.split(' ').map(OsString::from).collect::<Vec<_>>());
        let fit = parse(
            "--dev --run-captures root --content pkg --report out --filter session/night-forge \
             --fit-object-effect-time --fit-checkpoint forge",
        )
        .unwrap();
        assert_eq!(fit.filter.as_deref(), Some("session/night-forge"));
        assert_eq!(
            fit.fit,
            Some(session::fit::Request {
                kind: session::fit::FitKind::ObjectEffectTime,
                template: 0,
                near: None,
                checkpoint: Some("forge".into()),
                step: session::fit::STEP_DEGREES,
                phase_step: None,
                span: None,
            })
        );
        let stepped = parse(
            "--dev --run-captures root --content pkg --report out --filter forge --fit-span 90 --fit-step 0.05 \
             --fit-object-effect-time",
        )
        .unwrap()
        .fit
        .unwrap();
        assert_eq!((stepped.phase_step, stepped.span), (Some(0.05), Some(90.0)));
        for (args, error) in [
            (
                "--dev --run-captures root --content pkg --report out --fit-object-effect-time",
                "--fit-object-effect-time needs --run-captures with --filter <capture>",
            ),
            (
                "--dev --run-session dir --content pkg --report out --server 127.0.0.1:1 --fit-object-effect-time",
                "--fit-object-effect-time needs --run-captures with --filter <capture>",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter forge --fit-object-effect-time \
                 --fit-step 0",
                "--fit-step with --fit-object-effect-time needs a positive number of seconds, not \"0\"",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter forge --fit-object-effect-time \
                 --fit-span -5",
                "--fit-span with --fit-object-effect-time needs a positive number of seconds, not \"-5\"",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter forge --fit-object-effect-time \
                 --fit-span inf",
                "--fit-span with --fit-object-effect-time needs a positive number of seconds, not \"inf\"",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter forge --fit-span 30",
                "--fit-span needs --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter forge --fit-cloud-phase --fit-span 30",
                "--fit-span needs --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter forge --fit-object-effect-time \
                 --fit-cloud-phase",
                "choose one of --fit-npc-facing, --fit-npc-pose, --fit-cloud-phase, --fit-preview-phase and \
                 --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter forge --fit-object-effect-time \
                 --fit-object-effect-time",
                "unknown or repeated capture option --fit-object-effect-time",
            ),
            (
                "--dev --run-captures root --content pkg --report out --filter forge --fit-object-effect-time \
                 --fit-span 10 --fit-span 20",
                "repeated capture option --fit-span",
            ),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(error), "{args}");
        }
    }

    /// Q-2040 (REF-033): a front capture lists `[[preview_phase]]` at the top level of its capture.toml, naming a
    /// compared image by its file's stem, as `[[cloud_phase]]` does: that image's draws are pinned, and no other's; a
    /// name that is no compared image is refused, and so is a bad `seconds`. The preview phase fit runs on the image
    /// `--fit-checkpoint` names, else the first.
    #[test]
    fn q2040_front_preview_phase_pins_the_compared_image_it_names() {
        let (capture, samples) = q2037_front(Q2037_FRONT_FRAMES, "");
        assert_eq!(front_preview_pins(&capture, &samples).unwrap(), [None, None]);
        let (capture, samples) = q2037_front(
            Q2037_FRONT_FRAMES,
            "[[preview_phase]]\ncheckpoint = 'frame-0036'\nseconds = 0.85\n\
             [[cloud_phase]]\ncheckpoint = 'frame-0035'\nseconds = 3\n",
        );
        assert_eq!(
            front_preview_pins(&capture, &samples).unwrap(),
            [None, Some(0.85)]
        );
        assert_eq!(front_cloud_pins(&capture, &samples).unwrap(), [Some(3.0), None]);
        let (capture, samples) = q2037_front(
            Q2037_FRONT_SHOT,
            "[[preview_phase]]\ncheckpoint = 'login'\nseconds = 1\n",
        );
        assert_eq!(
            front_preview_pins(&capture, &samples).unwrap_err().to_string(),
            "preview_phase names unknown checkpoint \"login\" (Q-2040): a front capture's checkpoints are its \
             compared images, by file stem (image)"
        );
        let error = model::parse(
            format!("{Q2037_FRONT_SHOT}[[preview_phase]]\ncheckpoint = 'image'\nseconds = -1\n").as_bytes(),
        )
        .err()
        .unwrap();
        assert!(error.contains("needs a finite, nonnegative `seconds`"), "{error}");
        let out = Path::new("out");
        let (_, samples) = q2037_front(Q2037_FRONT_FRAMES, "");
        let first = session::fit::Request::preview(None).unwrap();
        assert_eq!(FrontFit::new(&first, &samples, out).unwrap().sample, 0);
        let named = session::fit::Request::preview(Some("frame-0036".into())).unwrap();
        assert_eq!(FrontFit::new(&named, &samples, out).unwrap().sample, 1);
    }

    /// REF-020A (Q-2211): a capture that carries a setup replays it as a live session whatever its folder. A
    /// `ui/options-*` capture with `start.toml` and `steps.toml` takes the live-session route; without them (or with
    /// one alone) it keeps the developer options page route, and a setup folder's capture still takes the setup route.
    #[test]
    fn ref_020a_q2211_options_capture_with_a_setup_replays_live_and_without_keeps_the_options_page() {
        const MANIFEST: &str = "id = 'ui/options-x-y-a'\nkind = 'screenshot'\nzone = 'zones/synthetic.cszone'\n\
                                viewport = { width = 64, height = 48 }\n[settings]\n'video.shadows' = false\n";
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("reference");
        let relative = Path::new("ui/options-x-y-a/capture.toml");
        let file = root.join(relative);
        let folder = file.parent().unwrap();
        fs::create_dir_all(folder).unwrap();
        fs::write(&file, MANIFEST).unwrap();
        let (capture, _) = read_manifest(&file).unwrap();

        // No setup: the runner hands it to `run_one`, which opens the developer options page.
        assert!(!setup_capture(&root, relative, folder));
        assert_eq!(options::parts(&capture, "options-x-y-a"), Some(("x", "y")));
        assert!(validate_manifest(&file).unwrap());

        // One setup file alone is no setup.
        fs::write(folder.join("start.toml"), "").unwrap();
        assert!(!setup_capture(&root, relative, folder));

        // Both files: the live-session route, before any options page.
        fs::write(folder.join("steps.toml"), "").unwrap();
        assert!(setup_capture(&root, relative, folder));
        // The same with the capture folder as the reference root.
        assert!(setup_capture(folder, Path::new("capture.toml"), folder));

        // A setup folder's capture takes the setup route without its files (and is then skipped as `no setup`).
        let hud = root.join("hud/x");
        assert!(setup_capture(&root, Path::new("hud/x/capture.toml"), &hud));
        assert!(!has_setup(&hud));
    }

    /// REF-018 (Q-2306): `[front] login_nation` is read; one that is no nation of the profile (GST-040's choices) is
    /// refused when the capture loads, naming the key.
    #[test]
    fn ref_018_q2306_login_nation_must_be_a_profile_nation() {
        let source = cs_testdata::front::login::source(true, false).unwrap();
        let profile = Profile::load(
            &source,
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        )
        .unwrap();
        let read = |front: &str| {
            let manifest = format!(
                "kind = \"screenshot\"\nviewport = {{ width = 1024, height = 768 }}\n[front]\n{front}\n"
            );
            model::parse(manifest.as_bytes()).unwrap().0.front.unwrap()
        };
        assert_eq!(read("").login_nation, None);
        for nation in [1, 2] {
            let front = read(&format!("login_nation = {nation}"));
            assert_eq!(front.login_nation, Some(nation));
            check_login_nation(&profile, &front).unwrap();
        }
        check_login_nation(&profile, &read("")).unwrap();
        for nation in [0, 3] {
            assert_eq!(
                check_login_nation(&profile, &read(&format!("login_nation = {nation}")))
                    .err()
                    .unwrap()
                    .to_string(),
                format!(
                    "[front] login_nation {nation} is no nation of the profile (its nations: [1, 2]; Q-2306)"
                )
            );
        }
    }

    #[test]
    fn t_ref_01_entities_folder_defaults_to_m6() {
        let file = Path::new("reference/entities/remote-turn/capture.toml");
        assert_eq!(folder_milestone(Path::new("reference"), file), Milestone(6));
        assert_eq!(
            folder_milestone(Path::new("reference/entities"), file),
            Milestone(6)
        );
    }
}
