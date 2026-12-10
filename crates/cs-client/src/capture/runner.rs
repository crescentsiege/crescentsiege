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
    content::Content,
    fonts::{FontOverride, MissingFont},
    options::{self, Route},
    render::{Rendered, Renderer, UiOnly},
    replay::{self, Entry},
    session::{self, Endpoint},
    timeline::{self, CURRENT_MILESTONE, Run, Sample},
};

const STOCK_VIEWPORT: [u32; 2] = [1024, 768];

#[derive(Debug, thiserror::Error)]
#[error("REF-017 uses layout placement for this viewport")]
struct PlacementOnly;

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
}

pub(super) struct Command {
    mode: Mode,
    input: Option<PathBuf>,
    source: Option<PathBuf>,
    report: PathBuf,
    server: Option<Endpoint>,
    record: bool,
}

impl Command {
    pub fn parse(args: &[OsString]) -> std::result::Result<Self, String> {
        let (mut mode, mut input, mut report, mut source, mut server, mut realm) =
            (None, None, None, None, None, None);
        let (mut dev, mut record) = (false, false);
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
                "--run-captures" | "--capture" | "--run-session" | "--smoke" => {
                    if mode.is_some() {
                        return Err("choose one capture mode".into());
                    }
                    let selected = match name {
                        "--capture" => Mode::Capture,
                        "--run-session" => Mode::Session,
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
                "--run-captures" | "--capture" | "--run-session" if input.is_none() => &mut input,
                "--content" => &mut source,
                "--report" => &mut report,
                "--server" => &mut server,
                "--realm" => &mut realm,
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
        if (record && mode != Mode::Session)
            || (matches!(mode, Mode::Capture | Mode::Smoke) && server.is_some())
            || (realm.is_some() && server.is_none())
        {
            return Err("incompatible session options".into());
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
                run_one(&input, &self.report, mount, &mut gpu, &mut entry, None)?;
                entry.status = "passed";
                write_report(
                    &self.report,
                    &Report {
                        passed: 1,
                        captures: vec![entry],
                        ..Report::default()
                    },
                )?;
                Ok(true)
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
                )
            }
            Mode::Smoke => {
                let gpu = GpuDevice::headless()?;
                let release = self.source.ok_or("missing --content")?;
                Ok(session::smoke::run_smoke(&release, &self.report, &gpu)?.passed())
            }
            Mode::Session => session::execute(
                &self.input.ok_or("missing session directory")?,
                Content::open(&self.source.ok_or("missing --content")?)?,
                &self.server.ok_or("missing --server")?,
                &self.report,
                &mut None,
                self.record,
            ),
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
    run_captures(Some(root), Some(source), report_dir, None)
}

fn run_captures(
    root: Option<&Path>,
    source: Option<&Path>,
    report_dir: &Path,
    server: Option<&Endpoint>,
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
        return Ok(true);
    };
    let files = discover(root)?;
    let mount = Content::open(source)?;
    let mut gpu = None;
    for (index, file) in files.iter().enumerate() {
        let path = file.strip_prefix(root)?;
        let mut entry = EntryReport::new(path.display().to_string());
        let out = report_dir.join(format!("capture-{index:04}"));
        let result = (|| {
            let folder = file.parent().ok_or("capture manifest has no parent directory")?;
            if path.starts_with("session") {
                if let Some(server) = server {
                    return session::execute(folder, Arc::clone(&mount), server, report_dir, &mut gpu, false)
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
                );
            }
            if setup_capture(root, path) {
                let (capture, warnings) = read_manifest(file)?;
                entry.id = capture.id.clone().unwrap_or_else(|| entry.file.clone());
                entry.warnings.clone_from(&warnings);
                entry.tolerance = capture.tolerance.clone().unwrap_or_default();
                let milestone = capture.milestone.unwrap_or_else(|| folder_milestone(root, file));
                if milestone > CURRENT_MILESTONE {
                    return Err(LaterMilestone(milestone).into());
                }
                if !["start.toml", "steps.toml"]
                    .iter()
                    .all(|name| folder.join(name).is_file())
                {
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
                );
            }
            run_one(file, &out, Arc::clone(&mount), &mut gpu, &mut entry, Some(root))
        })();
        match result {
            Ok(()) => {
                entry.status = "passed";
                report.passed += 1;
            }
            Err(error) => {
                if missing(error.as_ref()) {
                    entry.status = "skipped";
                    report.skipped += 1;
                } else {
                    entry.status = "failed";
                    report.failed += 1;
                }
                entry.reason = Some(error.to_string());
            }
        }
        if let Some(reason) = &entry.reason {
            println!("{} {} ({reason})", entry.status.to_uppercase(), entry.id);
        } else {
            println!("PASS {}", entry.id);
        }
        report.captures.push(entry);
    }
    write_report(report_dir, &report)?;
    Ok(report.failed == 0)
}

fn missing(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if error.is::<PrerequisiteMissing>()
            || error.is::<NoSetup>()
            || error.is::<PlacementOnly>()
            || error.is::<LaterMilestone>()
            || error.is::<NeedsSession>()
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
    captures: Vec<EntryReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_skip_reason: Option<&'static str>,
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
        }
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
    variation_masks: Vec<[u32; 4]>,
    variation_reason: Option<String>,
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

impl Setup<'_> {
    fn runtime(&self, appearance: &BTreeMap<u8, [u16; 2]>) -> Result<FrontRuntime> {
        let mut content = if let Some(assets) = &self.options_assets {
            FrontContent::load(self.profile.clone(), &ReleaseProfile(assets))?
        } else {
            FrontContent::load(self.profile.clone(), self.content.as_ref())?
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

    fn session(&self, appearance: &BTreeMap<u8, [u16; 2]>, phase: f64) -> Result<Run<'_>> {
        let raw_input = [self.size.width, self.size.height] == STOCK_VIEWPORT;
        Run::new(
            self.runtime(appearance)?,
            &self.script,
            raw_input,
            self.step,
            phase,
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

/// Run `run`'s `effects.seed` (ENG-100, FXR-120): k + 1 for `vary`'s run k (REF-019), else the capture's
/// `effects.seed` setting, else 0. A capture never takes a clock seed, so that it repeats.
fn capture_seed(capture: &Capture, settings: &BTreeMap<String, Value>, run: u32) -> u64 {
    capture.vary.as_ref().map_or_else(
        || {
            settings
                .get("effects.seed")
                .and_then(Value::as_integer)
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or(0)
        },
        |_| u64::from(run) + 1,
    )
}

fn setup_capture(root: &Path, relative: &Path) -> bool {
    let categories = ["hud", "windows", "war", "entities"];
    root.file_name()
        .into_iter()
        .chain(relative.components().next().map(|part| part.as_os_str()))
        .any(|name| name.to_str().is_some_and(|name| categories.contains(&name)))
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
            let relative = file.parent()?.strip_prefix(root).ok()?;
            category(relative.components().next()?.as_os_str().to_str()?)
        })
        .unwrap_or(Milestone(4))
}

fn run_one(
    file: &Path,
    out: &Path,
    mount: Arc<Content>,
    gpu: &mut Option<GpuDevice>,
    entry: &mut EntryReport,
    reference_root: Option<&Path>,
) -> Result<()> {
    let (capture, warnings) = read_manifest(file)?;
    entry.warnings = warnings;
    entry.id = capture.id.clone().unwrap_or_else(|| entry.file.clone());
    entry.tolerance = capture.tolerance.clone().unwrap_or_default();
    let render_only = reference_root.is_none();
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
    let [stock_width, stock_height] = STOCK_VIEWPORT;
    let placement_only =
        !render_only && width >= stock_width && height >= stock_height && [width, height] != STOCK_VIEWPORT;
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
    enumerate(&choices, &mut appearances, &mut |appearance| {
        let trial = Trial::run(
            &setup,
            &capture,
            &samples,
            folder,
            gpu,
            appearance,
            render_only || placement_only,
        )?;
        if best.as_ref().is_none_or(|(_, best)| trial.score() < best.score()) {
            best = Some((appearance.clone(), trial));
        }
        Ok(())
    })?;
    let Some((appearance, trial)) = best else {
        return Err("no appearance combination was rendered".into());
    };
    entry.appearance = appearance;
    entry.loading_window = trial.loading_window;
    let mut compared = 0;
    let mut failures = 0;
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
            report.status = "not_compared";
            report.reason = Some("REF-017 placement viewport".into());
        } else if let Some(rendered) = result.actual {
            let artifact_dir = out.join(format!("frame-{index:04}"));
            let source = folder.join(&report.file);
            let (expected, _) = images::read_png(&source)?;
            images::write_ui_artifacts(
                &artifact_dir,
                &source,
                &expected,
                &rendered.image,
                &result.masks,
                rendered.world_bounds(&setup.opaque),
            )?;
            report.artifacts = Some(artifact_dir);
        }
        entry.frames.push(report);
    }
    if placement_only {
        return Err(PlacementOnly.into());
    }
    if compared == 0 {
        return Err("no frame was compared".into());
    }
    if failures != 0 {
        return Err(format!("{failures} frame(s) exceeded capture tolerance").into());
    }
    Ok(())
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
}

struct FrameResult {
    report: FrameReport,
    actual: Option<Rendered>,
    masks: Vec<Rect>,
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
            variation_masks: Vec::new(),
            variation_reason: None,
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
        render_only: bool,
    ) -> Result<Self> {
        let mut results: Vec<_> = samples
            .iter()
            .map(|sample| {
                sample.skip_reason.as_ref().map(|reason| FrameResult {
                    report: FrameReport::skipped(sample.file.clone(), reason.clone()),
                    actual: None,
                    masks: Vec::new(),
                })
            })
            .collect();
        let required: BTreeSet<_> = samples
            .iter()
            .filter(|sample| sample.skip_reason.is_none())
            .map(|sample| &sample.event)
            .collect();
        let mut probe = setup.session(appearance, 0.0)?;
        // The probe aligns with run 0, so it draws as run 0 does.
        let probe_seed = capture_seed(capture, &setup.settings, 0);
        probe.front.set_presentation_seed(probe_seed);
        let mut probe_scene = None;
        let mut wait_until = None;
        while probe.now < u64::from(MAX_TICKS) {
            probe.frame(None)?;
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
                renderer.scene.configure(0.0, probe_seed, capture)?;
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
        let runs = if render_only {
            1
        } else {
            capture.vary.as_ref().map_or(1, |vary| vary.runs)
        };
        let mut sessions = (0..runs)
            .map(|index| {
                let phase = f64::from(index) / f64::from(runs);
                let mut session = setup.session(appearance, phase)?;
                session.front.follow_chosen_clip(true);
                let mut renderer = Renderer::new(
                    Arc::clone(&setup.content),
                    gpu,
                    &session.front,
                    setup.size,
                    |key| setup.settings.get(key),
                )?;
                let seed = capture_seed(capture, &setup.settings, index);
                session.front.set_presentation_seed(seed);
                renderer.scene.configure(phase, seed, capture)?;
                if let (Some(route), Some(assets)) = (setup.route, &setup.options_assets) {
                    renderer.scene.set_options_player(options::placeholder_asset(
                        &setup.profile,
                        &ReleaseProfile(assets),
                        route,
                    ));
                }
                Ok((phase, session, renderer))
            })
            .collect::<Result<Vec<_>>>()?;
        let tolerance = capture.tolerance.clone().unwrap_or_default();
        for (tick, indexes) in schedule {
            for (_, session, renderer) in &mut sessions {
                while session.now <= tick {
                    let pointer = (session.now == tick).then(|| timeline::pointer(setup.front));
                    session.frame(pointer)?;
                    renderer.scene.tick(&mut session.front)?;
                }
            }
            for index in indexes {
                let sample = samples.get(index).ok_or("invalid sample index")?;
                let mut renders = Vec::new();
                for (run_index, (phase, session, renderer)) in sessions.iter_mut().enumerate() {
                    let splash = session
                        .events
                        .get(&Event::Screen("splash".into()))
                        .copied()
                        .unwrap_or(tick);
                    let clock = session.front.front_time().now;
                    let elapsed = (tick.saturating_sub(splash)) as f64 * setup.step;
                    require_layout(&session.front)?;
                    renders.push(renderer.frame(
                        &mut session.front,
                        sample.state,
                        elapsed,
                        (clock, *phase),
                        run_index == 0 && !render_only && capture.camera.is_none(),
                    )?);
                }
                let (_, session, _) = sessions.first().ok_or("no variation render")?;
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
                    variation_masks: Vec::new(),
                    variation_reason: capture.vary.as_ref().map(|vary| vary.why.clone()),
                    splash: match sample.state {
                        Some(State::Splash { group, opacity }) => Some(SplashReport { group, opacity }),
                        _ => None,
                    },
                    artifacts: None,
                };
                let mut masks = sample.mask.clone();
                let result = if render_only {
                    FrameResult {
                        report,
                        actual: renders.into_iter().next(),
                        masks,
                    }
                } else {
                    let (expected, alpha) = images::read_png(&folder.join(&sample.file))?;
                    if !alpha {
                        for frame in &mut renders {
                            images::drop_alpha(&mut frame.image);
                            if let Some(UiOnly { black, white }) = &mut frame.ui_only {
                                images::drop_alpha(black);
                                images::drop_alpha(white);
                            }
                        }
                    }
                    if let Some(vary) = &capture.vary {
                        let images: Vec<_> = renders.iter().map(|render| &render.image).collect();
                        let derived = images::variation_masks(&images, vary, Tolerance::default().channel);
                        report.variation_masks = derived.iter().map(|rect| rect.0).collect();
                        masks.extend(derived);
                    }
                    let rendered = renders.into_iter().next().ok_or("no render")?;
                    let cap_exception = capture.tolerance.is_some()
                        || !capture.mask.is_empty()
                        || capture
                            .frames
                            .iter()
                            .flatten()
                            .find(|frame| frame.file == sample.file)
                            .is_some_and(|frame| {
                                frame.masks().iter().any(|mask| {
                                    matches!(mask, model::FrameMask::Named { reason: Some(_), .. })
                                })
                            });
                    report.comparison = images::compare_ui(
                        &expected,
                        &rendered.image,
                        &masks,
                        &rendered.text,
                        &tolerance,
                        cap_exception,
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
                    FrameResult {
                        report,
                        actual,
                        masks,
                    }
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
                "--dev --run-session dir --content pkg --report out --server nohost",
                "--server needs host:port",
            ),
            (
                "--dev --capture cap --content pkg",
                "capture mode requires --report <dir>",
            ),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(error), "{args}");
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
