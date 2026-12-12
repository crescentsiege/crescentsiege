//! REF-030–032 session files and their cross-file validation.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};

use cs_engine::{
    assets::Result,
    capture::{
        front::{At, Vary},
        model::{
            Capture, FilePattern, FrameMask, MAX_CAPTURE_BYTES, MAX_TICKS, MaskRect, Milestone, Rect,
            TextFace, Tolerance,
        },
    },
};
use serde::{Deserialize, Serialize};

use super::start::{LegacyWeather, Start, WeatherChange};

pub(super) const VIEWPORT: [u32; 2] = [1024, 768];
const WIDTH: i32 = 1024;
const HEIGHT: i32 = 768;
const VIDEO: &str = "frames/frame-%05d.png";
const CSV_LIMIT: usize = 64 * MAX_CAPTURE_BYTES;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub id: String,
    kind: SessionKind,
    viewport: Option<Viewport>,
    #[serde(rename = "zone")]
    _zone: Option<String>,
    #[serde(rename = "zone_row")]
    _zone_row: Option<u16>,
    time_of_day: Option<u32>,
    weather: Option<LegacyWeather>,
    pub session: Session,
    #[serde(default)]
    pub settings: BTreeMap<String, toml::Value>,
    #[serde(default)]
    mask: Vec<ManifestMask>,
    #[serde(default, alias = "checkpoints")]
    checkpoint: Vec<CheckpointMask>,
    #[serde(default)]
    frames: Vec<FrameOverride>,
    pub tolerance: Option<Tolerance>,
    pub text_face: Option<TextFace>,
    pub milestone: Option<Milestone>,
    pub vary: Option<Vary>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Viewport {
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum SessionKind {
    Session,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub start: Start,
    pub steps: String,
    pub rate: f64,
    video: String,
    checkpoints: Option<String>,
    traffic: Option<String>,
    frame_times: Option<String>,
    #[serde(rename = "recorded_frames")]
    _recorded_frames: Option<u64>,
    #[serde(rename = "unique_frames")]
    _unique_frames: Option<u64>,
    #[serde(rename = "frames")]
    _frames: Option<u64>,
    #[serde(rename = "draw_rate")]
    _draw_rate: Option<f64>,
}

impl Session {
    pub fn checkpoints(&self) -> &str {
        self.checkpoints.as_deref().unwrap_or("checkpoints.csv")
    }

    pub fn traffic(&self) -> &str {
        self.traffic.as_deref().unwrap_or("traffic.csv")
    }

    pub fn frame_times(&self) -> &str {
        self.frame_times.as_deref().unwrap_or("frames.csv")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestMask {
    rect: MaskRect,
    reason: String,
    checkpoint: Option<String>,
    t: Option<[f64; 2]>,
}

impl ManifestMask {
    fn validate(&mut self, warnings: &mut Vec<String>) -> Result<()> {
        if self.reason.trim().is_empty() {
            return Err("mask reason is required".into());
        }
        if let Some([from, to]) = self.t
            && (!from.is_finite() || !to.is_finite() || from < 0.0 || from > to)
        {
            return Err("mask.t needs finite, nonnegative times in increasing order".into());
        }
        if self.rect.clip(VIEWPORT)? {
            warnings.push(format!("mask clipped to the viewport ({})", self.reason));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointMask {
    name: String,
    mask: Vec<FrameMask>,
    align: Option<At>,
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameOverride {
    file: String,
    mask: Option<Vec<FrameMask>>,
    align: Option<At>,
    milestone: Option<Milestone>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Script {
    session: Option<ScriptSession>,
    #[serde(default)]
    mask: Vec<ManifestMask>,
    #[serde(rename = "step")]
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptSession {
    rate: Option<f64>,
}

impl Script {
    fn read(folder: &Path, manifest: &mut Manifest, warnings: &mut Vec<String>) -> Result<Vec<Step>> {
        let Self {
            session,
            mut mask,
            steps,
        } = read_toml(&folder.join(&manifest.session.steps))?;
        if let Some(rate) = session.and_then(|session| session.rate)
            && rate != manifest.session.rate
        {
            return Err(format!(
                "steps.toml session.rate {rate} differs from capture.toml session.rate {}",
                manifest.session.rate
            )
            .into());
        }
        for mask in &mut mask {
            if mask.checkpoint.is_some() {
                return Err("steps.toml mask has unknown field `checkpoint`".into());
            }
            mask.validate(warnings)
                .map_err(|error| format!("steps.toml: {error}"))?;
        }
        manifest.mask.extend(mask);
        Ok(steps)
    }
}

#[derive(Deserialize)]
pub(super) struct Step {
    pub t: f64,
    #[serde(flatten)]
    pub action: Action,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Action {
    Click {
        x: i32,
        y: i32,
        control: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        entity: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hold: Option<f64>,
    },
    Dclick {
        x: i32,
        y: i32,
        control: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        entity: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hold: Option<f64>,
    },
    Rclick {
        x: i32,
        y: i32,
        control: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        entity: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hold: Option<f64>,
    },
    Move {
        x: i32,
        y: i32,
    },
    Drag {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        #[serde(alias = "from_control", skip_serializing_if = "Option::is_none")]
        control: Option<String>,
        #[serde(alias = "to_control", skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        from_entity: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        to_entity: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        button: Option<DragButton>,
        #[serde(skip_serializing_if = "Option::is_none")]
        duration: Option<f64>,
    },
    Key {
        name: String,
        #[serde(default)]
        hold: f64,
    },
    Type {
        text: String,
    },
    Wheel {
        x: i32,
        y: i32,
        clicks: i32,
    },
    Wait {},
    Mark {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        kind: Option<Kind>,
        #[serde(skip_serializing_if = "Option::is_none")]
        settle: Option<f64>,
    },
    /// REF-030 (Q-1746): `t` is the recording's first frame of the world after a world login, or of the new zone
    /// after a zone change's loading; REF-033 aligns the replay on the run's own.
    Arrive {
        what: ArrivalKind,
    },
}

/// What an `arrive` step marks (REF-030).
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum ArrivalKind {
    World,
    Zone,
}

impl ArrivalKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::World => "world",
            Self::Zone => "zone",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum DragButton {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Still,
    Motion,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Still => "still",
            Self::Motion => "motion",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "still" => Ok(Self::Still),
            "motion" => Ok(Self::Motion),
            _ => Err(format!("unknown checkpoint kind {value:?}").into()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Mark {
    t: f64,
    cause: Option<usize>,
    kind: Option<Kind>,
    settle: Option<f64>,
}

impl Mark {
    fn validate_checkpoint(self, name: &str, kind: Kind, settle: f64) -> Result<()> {
        if let Some(mark_kind) = self.kind
            && mark_kind != kind
        {
            return Err(format!(
                "mark {name:?} kind {} disagrees with checkpoint kind {}",
                mark_kind.name(),
                kind.name()
            )
            .into());
        }
        if let Some(mark_settle) = self.settle
            && mark_settle != settle
        {
            return Err(format!(
                "mark {name:?} settle {mark_settle} disagrees with checkpoint settle {settle}"
            )
            .into());
        }
        Ok(())
    }
}

pub(super) struct Checkpoint {
    pub name: String,
    pub t: f64,
    pub kind: Kind,
    pub settle: f64,
    pub draw_rate: f64,
    pub cause: Option<usize>,
    /// Sidecar captures pair stills by filename, including simultaneous marks.
    pub image: Option<usize>,
}

pub(super) struct Frame {
    pub file: String,
    pub t: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    In,
    Out,
}

impl Direction {
    fn parse(value: &str) -> Result<Self> {
        match value {
            "in" | "recv" | "s2c" | "S2C" | "server" | "server_to_client" | "server->client" => Ok(Self::In),
            "out" | "send" | "c2s" | "C2S" | "client" | "client_to_server" | "client->server" => {
                Ok(Self::Out)
            }
            _ => Err(format!("invalid traffic direction {value:?}").into()),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }
}

pub(super) struct Traffic {
    pub t: f64,
    pub direction: Direction,
    pub message: String,
    pub fields: String,
    pub bundled: bool,
}

pub(super) struct Recording {
    pub folder: PathBuf,
    pub manifest: Manifest,
    pub steps: Vec<Step>,
    pub checkpoints: Vec<Checkpoint>,
    pub frames: Vec<Frame>,
    pub traffic: Vec<Traffic>,
    pub warnings: Vec<String>,
}

impl Recording {
    pub fn read(folder: &Path, record: bool) -> Result<Self> {
        let mut manifest: Manifest = read_toml(&folder.join("capture.toml"))?;
        let start = &mut manifest.session.start;
        start.time_of_day = start.time_of_day.or(manifest.time_of_day);
        if start.weather.is_empty()
            && let Some(weather) = manifest.weather.take()
        {
            start.weather.push(WeatherChange::legacy(weather));
        }
        for frame in &mut manifest.frames {
            frame.file = frame_path(&frame.file)?;
        }
        let mut warnings = Vec::new();
        manifest.validate(&mut warnings)?;
        let steps = Script::read(folder, &mut manifest, &mut warnings)?;
        let marks = validate_steps(&steps, manifest.session.rate)?;
        validate_entities(&steps, &manifest.session.start)?;
        let session = &manifest.session;
        let checkpoints = read_checkpoints(folder, session.checkpoints(), &marks, session.rate)?;
        for name in manifest
            .checkpoint
            .iter()
            .map(|mask| mask.name.as_str())
            .chain(manifest.mask.iter().filter_map(|mask| mask.checkpoint.as_deref()))
        {
            if !marks.contains_key(name) {
                return Err(format!("mask names unknown checkpoint {name:?}").into());
            }
        }
        let frames = if record {
            vec![]
        } else {
            read_frames(folder, session.frame_times())?
        };
        let traffic = if record && !folder.join(session.traffic()).is_file() {
            vec![]
        } else {
            read_traffic(folder, session.traffic())?
        };
        if !record {
            for checkpoint in &checkpoints {
                reference_frames(&frames, checkpoint)?;
            }
            for frame in &manifest.frames {
                if !frames.iter().any(|row| row.file == frame.file) {
                    return Err(format!("frame mask names unlisted file {:?}", frame.file).into());
                }
            }
        }
        Ok(Self {
            folder: folder.into(),
            manifest,
            steps,
            checkpoints,
            frames,
            traffic,
            warnings,
        })
    }

    pub fn read_sidecars(
        folder: &Path,
        capture: Capture,
        id: String,
        fallback: Option<String>,
        mut warnings: Vec<String>,
    ) -> Result<Self> {
        // Each mark gives its image's sample time on the replay clock. No session CSVs are needed.
        const RATE: f64 = 60.0;
        let start: Start = start_fields(folder)?;
        let listed = capture.frames.unwrap_or_default();
        let single_screenshot = capture.sequence.is_none() && listed.is_empty();
        let files = if let Some(sequence) = capture.sequence {
            let pattern = FilePattern::parse(&sequence.files)?;
            (0..sequence.count)
                .map(|index| (pattern.file(index), Some(sequence.time(index))))
                .collect()
        } else if listed.is_empty() {
            vec![(
                fallback.ok_or("capture has no listed frames or screenshot")?,
                None,
            )]
        } else {
            listed.iter().map(|frame| (frame.file.clone(), frame.t)).collect()
        };
        let manifest = Manifest {
            id,
            kind: SessionKind::Session,
            viewport: capture.viewport.map(|v| Viewport {
                width: v.width,
                height: v.height,
            }),
            _zone: capture.zone,
            _zone_row: None,
            time_of_day: capture.time_of_day,
            weather: capture.weather.map(LegacyWeather::from),
            session: Session {
                start,
                steps: "steps.toml".into(),
                rate: RATE,
                video: VIDEO.into(),
                checkpoints: None,
                traffic: None,
                frame_times: None,
                _recorded_frames: None,
                _unique_frames: None,
                _frames: None,
                _draw_rate: None,
            },
            settings: capture.settings,
            mask: Vec::new(),
            checkpoint: Vec::new(),
            frames: listed
                .into_iter()
                .map(|frame| FrameOverride {
                    file: frame.file,
                    mask: frame.mask,
                    align: frame.align,
                    milestone: frame.milestone,
                })
                .collect(),
            tolerance: capture.tolerance,
            text_face: capture.text_face,
            milestone: capture.milestone,
            vary: capture.vary,
        };
        let mut manifest = manifest;
        let start = &mut manifest.session.start;
        start.time_of_day = start.time_of_day.or(manifest.time_of_day);
        if start.weather.is_empty()
            && let Some(weather) = manifest.weather.take()
        {
            start.weather.push(WeatherChange::legacy(weather));
        }
        manifest.validate(&mut warnings)?;
        manifest.mask = capture
            .mask
            .into_iter()
            .map(|mask| ManifestMask {
                rect: mask.rect,
                reason: mask.reason,
                checkpoint: None,
                t: None,
            })
            .collect();
        let steps = Script::read(folder, &mut manifest, &mut warnings)?;
        let marks = validate_steps(&steps, RATE)?;
        validate_entities(&steps, &manifest.session.start)?;
        if single_screenshot
            && !steps
                .last()
                .is_some_and(|step| matches!(&step.action, Action::Mark { .. }))
        {
            return Err("single-capture steps.toml must end with its frame mark".into());
        }
        let mut checkpoints = Vec::with_capacity(files.len());
        let mut frames = Vec::with_capacity(files.len());
        let mut names = BTreeSet::new();
        for (file, stock_time) in files {
            let path = Path::new(&file);
            if file.contains(['\\', ':'])
                || file
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
                || !path.components().all(|part| matches!(part, Component::Normal(_)))
                || !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            {
                return Err(format!("invalid sidecar image path {file:?}").into());
            }
            let name = path
                .file_stem()
                .and_then(|name| name.to_str())
                .ok_or("invalid screenshot filename")?;
            if !names.insert(name.to_owned()) {
                return Err(format!("capture lists more than one image with stem {name:?}").into());
            }
            let mark = marks
                .get(name)
                .copied()
                .ok_or_else(|| format!("image {file:?} needs a mark named {name:?}"))?;
            // REF-020A: a setup's mark gives its frame's `kind` and `settle` itself (there is no checkpoints.csv);
            // without them a frame is a still at its mark.
            let Mark {
                t,
                cause,
                kind,
                settle,
            } = mark;
            let (kind, settle) = (kind.unwrap_or(Kind::Still), settle.unwrap_or(0.0));
            checkpoints.push(Checkpoint {
                name: name.into(),
                t,
                cause,
                kind,
                settle,
                draw_rate: RATE,
                image: Some(frames.len()),
            });
            frames.push(Frame {
                file,
                t: stock_time.unwrap_or(t),
            });
        }
        if let Some(name) = marks.keys().find(|name| !names.contains(**name)) {
            return Err(format!("mark {name:?} has no listed image").into());
        }
        checkpoints.sort_by(|a, b| a.t.total_cmp(&b.t));
        Ok(Self {
            folder: folder.into(),
            manifest,
            steps,
            checkpoints,
            frames,
            traffic: Vec::new(),
            warnings,
        })
    }

    pub fn frame_milestone(&self, file: &str) -> Option<Milestone> {
        self.manifest
            .frames
            .iter()
            .find(|frame| frame.file == file)?
            .milestone
    }

    pub fn masks<'a>(&'a self, checkpoint: &Checkpoint, frame: &Frame) -> Vec<(Rect, Option<&'a str>)> {
        let t = match checkpoint.kind {
            Kind::Still => checkpoint.t + checkpoint.settle,
            Kind::Motion => frame.t,
        };
        self.manifest
            .mask
            .iter()
            .filter(|mask| {
                mask.checkpoint
                    .as_ref()
                    .is_none_or(|name| name == &checkpoint.name)
                    && mask.t.is_none_or(|[from, to]| (from..=to).contains(&t))
            })
            .map(|mask| (mask.rect.rect(), Some(mask.reason.as_str())))
            .chain(
                self.manifest
                    .checkpoint
                    .iter()
                    .filter(|mask| mask.name == checkpoint.name)
                    .flat_map(|entry| {
                        entry
                            .mask
                            .iter()
                            .map(|mask| mask_details(mask, entry.reason.as_deref()))
                    }),
            )
            .chain(
                self.manifest
                    .frames
                    .iter()
                    .filter(|entry| entry.file == frame.file)
                    .flat_map(|entry| entry.mask.iter().flatten().map(|mask| mask_details(mask, None))),
            )
            .collect()
    }

    pub fn alignment(&self, checkpoint: &Checkpoint, file: &str) -> Option<&At> {
        self.manifest
            .frames
            .iter()
            .find(|frame| frame.file == file)
            .and_then(|frame| frame.align.as_ref())
            .or_else(|| {
                self.manifest
                    .checkpoint
                    .iter()
                    .find(|mask| mask.name == checkpoint.name)
                    .and_then(|mask| mask.align.as_ref())
            })
    }
}

fn mask_details<'a>(mask: &'a FrameMask, fallback: Option<&'a str>) -> (Rect, Option<&'a str>) {
    let reason = match mask {
        FrameMask::Rect(_) => fallback,
        FrameMask::Named { reason, .. } => reason.as_deref().or(fallback),
    };
    (mask.rect(), reason)
}

impl Manifest {
    pub fn name(&self) -> &str {
        self.id.strip_prefix("session/").unwrap_or(&self.id)
    }

    fn validate(&mut self, warnings: &mut Vec<String>) -> Result<()> {
        let Self {
            kind: SessionKind::Session,
            ..
        } = self;
        identifier(self.name(), "session id")?;
        if self
            .viewport
            .as_ref()
            .is_some_and(|v| [v.width, v.height] != VIEWPORT)
        {
            return Err("session viewport must be 1024 × 768".into());
        }
        let session = &self.session;
        if !(10.0..=1000.0).contains(&session.rate) {
            return Err("session.rate must be between 10 and 1000 frames per second".into());
        }
        if session.steps != "steps.toml" || session.video != VIDEO {
            return Err("session requires steps.toml and frames/frame-%05d.png".into());
        }
        for (key, path) in [
            ("checkpoints", session.checkpoints()),
            ("traffic", session.traffic()),
            ("frame_times", session.frame_times()),
        ] {
            if path.contains(['\\', ':'])
                || path
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
                || !Path::new(path)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err(format!("session.{key} needs a relative recording path, got {path:?}").into());
            }
        }
        session.start.validate(session.rate)?;
        if let Some(tolerance) = &self.tolerance
            && (!(0.0..=1.0).contains(&tolerance.within)
                || !(0.0..=255.0).contains(&tolerance.mean)
                || tolerance.reason.trim().is_empty())
        {
            return Err("invalid session tolerance".into());
        }
        for mask in &mut self.mask {
            mask.validate(warnings)?;
        }
        let mut names = BTreeSet::new();
        for mask in &mut self.checkpoint {
            if !names.insert(&mask.name) {
                return Err(format!("duplicate checkpoint mask {:?}", mask.name).into());
            }
            validate_override(mask.mask.iter_mut(), mask.align.as_ref(), warnings)?;
        }
        names.clear();
        for frame in &mut self.frames {
            if !names.insert(&frame.file) {
                return Err(format!("duplicate frame override {:?}", frame.file).into());
            }
            validate_override(frame.mask.iter_mut().flatten(), frame.align.as_ref(), warnings)?;
        }
        Ok(())
    }
}

/// REF-020A (Q-1726): a setup's `start.toml` holds its state under `[session.start]`, as a session's does; the same
/// fields at the root or under `[start]` are read too. `notes`, `*_notes`, `race_name` and `class_name` keys are prose
/// (Q-1728); any other key is refused, naming the file and the key.
fn start_fields(folder: &Path) -> Result<Start> {
    let path = folder.join("start.toml");
    let value: toml::Value = read_toml(&path)?;
    start_value(value).map_err(|error| format!("{}: {error}", path.display()).into())
}

pub(super) fn start_value(value: toml::Value) -> std::result::Result<Start, String> {
    fn table(value: toml::Value, key: &str) -> std::result::Result<toml::Table, String> {
        match value {
            toml::Value::Table(table) => Ok(table),
            _ => Err(format!("`{key}` must be a table")),
        }
    }
    fn only(table: &toml::Table, prefix: &str) -> std::result::Result<(), String> {
        match table.keys().next() {
            Some(key) => Err(format!("unknown key `{prefix}{key}`")),
            None => Ok(()),
        }
    }
    let mut root = table(value, "start.toml")?;
    let (start, prefix) = if let Some(session) = root.remove("session") {
        let mut session = table(session, "session")?;
        let start = session
            .remove("start")
            .ok_or("`[session]` needs its `[session.start]` table")?;
        only(&session, "session.")?;
        only(&root, "")?;
        (start, "session.start.")
    } else if let Some(start) = root.remove("start") {
        only(&root, "")?;
        (start, "start.")
    } else {
        (toml::Value::Table(root), "")
    };
    start.clone().try_into::<Start>().map_err(|error| {
        let message = error.message().trim_end().to_owned();
        let at = unknown_key(&message)
            .and_then(|key| key_path(&start, key))
            .map(|path| format!(" (key `{prefix}{path}`)"))
            .unwrap_or_default();
        format!("{message}{at}")
    })
}

/// The key a serde "unknown field" message names.
fn unknown_key(message: &str) -> Option<&str> {
    let (_, rest) = message.split_once("unknown field `")?;
    Some(rest.split_once('`')?.0)
}

/// The dotted path of the first table key named `key`, depth first.
fn key_path(value: &toml::Value, key: &str) -> Option<String> {
    match value {
        toml::Value::Table(table) => table.iter().find_map(|(name, field)| {
            if name == key {
                Some(name.clone())
            } else {
                key_path(field, key).map(|path| format!("{name}.{path}"))
            }
        }),
        toml::Value::Array(values) => values
            .iter()
            .enumerate()
            .find_map(|(index, item)| key_path(item, key).map(|path| format!("{index}.{path}"))),
        _ => None,
    }
}

fn validate_override<'a>(
    masks: impl Iterator<Item = &'a mut FrameMask>,
    align: Option<&At>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    for mask in masks {
        if let FrameMask::Named { unknown, .. } = mask
            && let Some(key) = unknown.keys().next()
        {
            return Err(format!("unknown mask field {key:?}").into());
        }
        if mask.clip(VIEWPORT)? {
            warnings.push("frame or checkpoint mask clipped to the viewport".into());
        }
    }
    if let Some(align) = align
        && (!align.dt.is_finite() || !align.within.is_finite() || align.within < 0.0)
    {
        return Err("invalid session alignment".into());
    }
    Ok(())
}

pub(super) fn identifier(value: &str, field: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(format!("invalid {field} {value:?}").into());
    }
    Ok(())
}

fn validate_entities(steps: &[Step], start: &Start) -> Result<()> {
    let ids: BTreeSet<_> = start
        .placements
        .iter()
        .map(|placement| placement.id.as_str())
        .collect();
    for (index, step) in steps.iter().enumerate() {
        let entities = match &step.action {
            Action::Click { entity, .. } | Action::Dclick { entity, .. } | Action::Rclick { entity, .. } => {
                [entity.as_deref(), None]
            }
            Action::Drag {
                from_entity,
                to_entity,
                ..
            } => [from_entity.as_deref(), to_entity.as_deref()],
            _ => continue,
        };
        if let Some(id) = entities.into_iter().flatten().find(|id| !ids.contains(id)) {
            return Err(format!("steps.toml step {} names an unknown placement {id:?}", index + 1).into());
        }
    }
    Ok(())
}

fn validate_steps(steps: &[Step], rate: f64) -> Result<BTreeMap<&str, Mark>> {
    let mut previous = 0.0;
    let mut cause = None;
    let mut marks = BTreeMap::new();
    let point = |x, y| -> Result<()> {
        if !(0..WIDTH).contains(&x) || !(0..HEIGHT).contains(&y) {
            return Err("pointer position is outside 1024 × 768".into());
        }
        Ok(())
    };
    let target_point = |x, y, control: &Option<String>, entity: &Option<String>| -> Result<()> {
        match (control, entity) {
            (Some(_), Some(_)) => Err("pointer target must choose either control or entity".into()),
            (Some(name), None) => {
                super::input::control_name(name)?;
                Ok(())
            }
            (None, Some(name)) => identifier(name, "placement id"),
            (None, None) => point(x, y),
        }
    };
    for (index, step) in steps.iter().enumerate() {
        let validate = || -> Result<()> {
            if index > 0 && step.t < previous {
                // Q-1726: name the step that goes back in time, and both times.
                return Err(format!(
                    "{} step at t = {} comes before step {index}'s t = {previous}; steps must be in time order",
                    action_name(&step.action),
                    step.t
                )
                .into());
            }
            let Some(start) = tick(step.t, rate) else {
                return Err(format!(
                    "{} step time t = {} must be finite, nonnegative and within {MAX_TICKS} ticks at {rate} per second",
                    action_name(&step.action),
                    step.t
                )
                .into());
            };
            let fits = |offset| start + offset <= u64::from(MAX_TICKS);
            match &step.action {
                Action::Click {
                    x,
                    y,
                    control,
                    entity,
                    hold,
                }
                | Action::Dclick {
                    x,
                    y,
                    control,
                    entity,
                    hold,
                }
                | Action::Rclick {
                    x,
                    y,
                    control,
                    entity,
                    hold,
                } => {
                    target_point(*x, *y, control, entity)?;
                    if pointer_ticks(*hold, rate).is_none_or(|ticks| {
                        let end = if matches!(step.action, Action::Dclick { .. }) {
                            ticks * 2 + 1
                        } else {
                            ticks
                        };
                        !fits(end)
                    }) {
                        return Err("invalid click hold".into());
                    }
                }
                Action::Move { x, y } => point(*x, *y)?,
                Action::Wheel { x, y, clicks } => {
                    point(*x, *y)?;
                    if *clicks == 0 {
                        return Err("wheel clicks must be nonzero".into());
                    }
                }
                Action::Drag {
                    x1,
                    y1,
                    x2,
                    y2,
                    control,
                    target,
                    from_entity,
                    to_entity,
                    duration,
                    ..
                } => {
                    target_point(*x1, *y1, control, from_entity)?;
                    target_point(*x2, *y2, target, to_entity)?;
                    if pointer_ticks(*duration, rate).is_none_or(|ticks| !fits(ticks + 1)) {
                        return Err("invalid drag duration".into());
                    }
                }
                Action::Key { name, hold } => {
                    super::input::key(name)?;
                    if *hold < 0.0 || tick(step.t + hold, rate).is_none() {
                        return Err("invalid key hold".into());
                    }
                }
                Action::Type { text } if text.is_empty() || text.chars().any(char::is_control) => {
                    return Err("typed text must be nonempty and contain no control characters".into());
                }
                Action::Mark { name, .. } => identifier(name, "checkpoint name")?,
                _ => {}
            }
            Ok(())
        };
        validate().map_err(|error| format!("steps.toml step {}: {error}", index + 1))?;
        previous = step.t;
        match &step.action {
            Action::Mark { name, kind, settle } => {
                let mark = Mark {
                    t: step.t,
                    cause,
                    kind: *kind,
                    settle: *settle,
                };
                if marks.insert(name.as_str(), mark).is_some() {
                    return Err(format!("duplicate mark {name:?}").into());
                }
            }
            // An arrival is not an input: the frames after it follow it through REF-033's alignment instead.
            Action::Wait {} | Action::Arrive { .. } => {}
            _ => cause = Some(index),
        }
    }
    Ok(marks)
}

fn action_name(action: &Action) -> &'static str {
    match action {
        Action::Click { .. } => "click",
        Action::Dclick { .. } => "dclick",
        Action::Rclick { .. } => "rclick",
        Action::Move { .. } => "move",
        Action::Drag { .. } => "drag",
        Action::Key { .. } => "key",
        Action::Type { .. } => "type",
        Action::Wheel { .. } => "wheel",
        Action::Wait {} => "wait",
        Action::Mark { .. } => "mark",
        Action::Arrive { .. } => "arrive",
    }
}

pub(super) fn tick(t: f64, rate: f64) -> Option<u64> {
    let n = t * rate;
    (t >= 0.0 && n <= f64::from(MAX_TICKS)).then_some(n.round() as u64)
}

/// Q-1003 (REF-033): the frame at time T reflects the steps with `t` < T, so a step takes effect from the first
/// frame after its time, including when it falls exactly on a frame.
pub(super) fn input_tick(t: f64, rate: f64) -> Option<u64> {
    let n = t * rate;
    (t >= 0.0 && n < f64::from(MAX_TICKS)).then_some((n + 1e-6).floor() as u64 + 1)
}

pub(super) fn pointer_ticks(seconds: Option<f64>, rate: f64) -> Option<u64> {
    tick(seconds.unwrap_or_default(), rate).map(|ticks| ticks.max(1))
}

fn read_checkpoints(
    folder: &Path,
    file: &str,
    marks: &BTreeMap<&str, Mark>,
    rate: f64,
) -> Result<Vec<Checkpoint>> {
    let mut names = BTreeSet::new();
    let mut previous = 0.0;
    let rows = read_csv(
        folder,
        file,
        |header| csv_columns(header, ["name", "t", "frame", "kind", "settle", "draw_rate"]),
        |[name, t, frame, kind, settle, draw_rate], _| {
            let t: f64 = t.parse()?;
            frame_path(&frame)?;
            let settle: f64 = settle.parse()?;
            let draw_rate: f64 = draw_rate.parse()?;
            let kind = Kind::parse(&kind)?;
            let mark = marks
                .get(name.as_str())
                .ok_or_else(|| format!("checkpoint {name:?} has no matching mark"))?;
            mark.validate_checkpoint(&name, kind, settle)?;
            if !names.insert(name.clone())
                || t < previous
                || !t.is_finite()
                // Q-998: the row's t is the grabbed frame, at or up to 0.25 s after its mark.
                || t < mark.t - 1e-6
                || t - mark.t > CHECKPOINT_AFTER_MARK + 1e-6
                || settle < 0.0
                || tick(t + settle, rate).is_none()
                || !(draw_rate > 0.0 && draw_rate.is_finite())
            {
                return Err(format!(
                    "invalid time, settle or drawing rate, or duplicate checkpoint {name:?}"
                )
                .into());
            }
            previous = t;
            // Q-998: a measured rate at or above the grab rate means the client kept up with the grab.
            let draw_rate = draw_rate.min(rate);
            Ok(Checkpoint {
                name,
                t,
                kind,
                settle,
                draw_rate,
                cause: mark.cause,
                image: None,
            })
        },
    )?;
    if rows.is_empty() || rows.len() != marks.len() {
        return Err(format!("{file} must have one row per mark").into());
    }
    Ok(rows)
}

pub(super) fn reference_frames<'a>(frames: &'a [Frame], checkpoint: &Checkpoint) -> Result<&'a [Frame]> {
    if let Some(index) = checkpoint.image {
        return frames
            .get(index)
            .map(std::slice::from_ref)
            .ok_or_else(|| format!("no listed reference image for {:?}", checkpoint.name).into());
    }
    let end = checkpoint.t + checkpoint.settle;
    // The manifest's frame number is informative. A retained image continues to represent
    // what was visible until the next capture time, including across a deduplicated run.
    let first = frames.partition_point(|frame| frame.t < checkpoint.t - 1e-6);
    if checkpoint.kind == Kind::Motion {
        let last = frames.partition_point(|frame| frame.t <= end + 1e-6);
        if let Some(slice) = frames.get(first..last).filter(|slice| !slice.is_empty()) {
            return Ok(slice);
        }
        if let Some(frame) = first.checked_sub(1).and_then(|index| frames.get(index)) {
            return Ok(std::slice::from_ref(frame));
        }
    } else {
        // A repeat omitted by the recorder leaves the previous image on screen.
        let index = frames.partition_point(|frame| frame.t <= end + 1e-6);
        let before = index.checked_sub(1).and_then(|index| frames.get(index));
        let after = frames.get(index);
        let best = match (before, after) {
            (Some(a), Some(b)) if (a.t - end).abs() <= (b.t - end).abs() => Some(a),
            (_, Some(b)) => Some(b),
            (before, None) => before,
        };
        if let Some(frame) = best {
            return Ok(std::slice::from_ref(frame));
        }
    }
    Err(format!("no kept reference frame for checkpoint {:?}", checkpoint.name).into())
}

fn read_frames(folder: &Path, file: &str) -> Result<Vec<Frame>> {
    let mut files = BTreeSet::new();
    let mut previous = None;
    const RECORDED: [&str; 4] = ["frame", "t", "grab", "recorded_frame"];
    read_csv(
        folder,
        file,
        |header| {
            if header
                .iter()
                .any(|field| matches!(field.as_str(), "grab" | "recorded_frame"))
            {
                let [frame, t, _, _] = csv_columns(header, RECORDED)?;
                Ok([frame, t])
            } else if header.iter().any(|field| field == "frame") {
                csv_columns(header, ["frame", "t"])
            } else {
                csv_columns(header, ["file", "t"])
            }
        },
        |[file, t], header| {
            let file = if header.len() == RECORDED.len() {
                let number = file
                    .parse()
                    .ok()
                    .filter(|_| file.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(|| format!("invalid retained frame number {file:?}"))?;
                frame_file(number)
            } else {
                frame_path(&file)?
            };
            if !files.insert(file.clone()) {
                return Err(format!("duplicate frame filename {file:?}").into());
            }
            let t: f64 = t.parse()?;
            if !t.is_finite() || t < 0.0 || previous.is_some_and(|last| t <= last) {
                return Err("frame times must be finite, nonnegative and strictly increasing".into());
            }
            previous = Some(t);
            Ok(Frame { file, t })
        },
    )
}

fn frame_path(file: &str) -> Result<String> {
    if !file.is_empty() && file.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(frame_file(file.parse()?));
    }
    let file = if file.contains('/') {
        file.to_owned()
    } else {
        format!("frames/{file}")
    };
    let number = file
        .strip_prefix("frames/frame-")
        .and_then(|s| s.strip_suffix(".png"));
    if !number.is_some_and(|n| n.len() >= 5 && n.bytes().all(|b| b.is_ascii_digit())) {
        return Err(format!("invalid frame filename {file:?}").into());
    }
    Ok(file)
}

/// Q-998: the latest a checkpoint row's `t` may fall after its mark's `t`, in seconds.
const CHECKPOINT_AFTER_MARK: f64 = 0.25;

fn read_traffic(folder: &Path, file: &str) -> Result<Vec<Traffic>> {
    // Q-998: rows before the session's zero (negative t) are kept as context.
    let mut previous = f64::NEG_INFINITY;
    read_csv(
        folder,
        file,
        |header| csv_columns(header, ["t", "direction", "message", "fields", "bundled"]),
        |[t, direction, message, fields, bundled], _| {
            let t: f64 = t.parse()?;
            if !t.is_finite() || t < previous || message.trim().is_empty() {
                return Err("traffic needs nondecreasing finite times and message names".into());
            }
            previous = t;
            let direction = Direction::parse(&direction)?;
            let bundled = match bundled.as_str() {
                "0" => false,
                "1" => true,
                _ => return Err("traffic bundled must be 0 or 1".into()),
            };
            Ok(Traffic {
                t,
                direction,
                message,
                fields,
                bundled,
            })
        },
    )
}

fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_CAPTURE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CAPTURE_BYTES {
        return Err(format!("{} exceeds 1 MiB", path.display()).into());
    }
    parse_toml(&bytes).map_err(|error| format!("{}: {error}", path.display()).into())
}

/// Whether a key is prose the reader ignores: `notes`, any `*_notes` key, and the labels `race_name` and
/// `class_name` (REF-020A, Q-1728).
fn comment_key(key: &str) -> bool {
    key == "notes" || key.ends_with("_notes") || key == "race_name" || key == "class_name"
}

pub(super) fn parse_toml<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    fn strip_notes(value: &mut toml::Value) {
        match value {
            toml::Value::Table(table) => {
                table.retain(|key, _| !comment_key(key));
                for (_, field) in table.iter_mut() {
                    strip_notes(field);
                }
            }
            toml::Value::Array(values) => values.iter_mut().for_each(strip_notes),
            _ => {}
        }
    }
    let mut value: toml::Value = toml::from_slice(bytes)?;
    strip_notes(&mut value);
    Ok(value.try_into()?)
}

fn read_csv<const N: usize, T>(
    folder: &Path,
    name: &str,
    select: impl FnOnce(&[String]) -> Result<[usize; N]>,
    mut parse: impl FnMut([String; N], &[String]) -> Result<T>,
) -> Result<Vec<T>> {
    let mut text = String::new();
    File::open(folder.join(name))?
        .take(CSV_LIMIT as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > CSV_LIMIT {
        return Err(format!("{name} exceeds the CSV size limit").into());
    }
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    let header: Vec<_> = csv_record(&mut chars)?
        .ok_or_else(|| format!("{name} has no header"))?
        .into_iter()
        .map(|field| field.trim().to_owned())
        .collect();
    let columns = select(&header).map_err(|error| format!("{name}: {error}"))?;
    let mut rows = Vec::new();
    while chars.peek().is_some() {
        let mut row = || -> Result<T> {
            let fields = csv_record(&mut chars)?.ok_or("missing CSV fields")?;
            if fields.len() != header.len() {
                return Err(format!("expected {} fields", header.len()).into());
            }
            let fields = columns
                .iter()
                .filter_map(|&i| fields.get(i).cloned())
                .collect::<Vec<_>>();
            parse(
                fields.try_into().map_err(|_| "unexpected CSV field count")?,
                &header,
            )
        };
        rows.push(row().map_err(|error| format!("{name} record {}: {error}", rows.len() + 2))?);
    }
    Ok(rows)
}

fn csv_columns<const N: usize>(header: &[String], expected: [&str; N]) -> Result<[usize; N]> {
    let mut columns = [None; N];
    for (index, field) in header.iter().enumerate() {
        let (column, _) = columns
            .iter_mut()
            .zip(expected)
            .find(|(_, label)| field == label)
            .ok_or_else(|| format!("unknown column {field:?}"))?;
        if column.replace(index).is_some() {
            return Err(format!("duplicate column {field:?}").into());
        }
    }
    let mut indices = [0; N];
    for ((index, column), label) in indices.iter_mut().zip(columns).zip(expected) {
        *index = column.ok_or_else(|| format!("missing column {label}"))?;
    }
    Ok(indices)
}

fn csv_record(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<Option<Vec<String>>> {
    if chars.peek().is_none() {
        return Ok(None);
    }
    let mut fields = vec![];
    loop {
        let mut field = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                match chars.next() {
                    Some('"') if chars.next_if_eq(&'"').is_some() => field.push('"'),
                    Some('"') => break,
                    Some(c) => field.push(c),
                    None => return Err("unclosed CSV quote".into()),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|&c| !matches!(c, ',' | '\r' | '\n')) {
                if c == '"' {
                    return Err("quote in unquoted CSV field".into());
                }
                field.push(c);
            }
        }
        fields.push(field);
        match chars.next() {
            Some(',') => {}
            Some('\r') if chars.next_if_eq(&'\n').is_some() => return Ok(Some(fields)),
            Some('\n') | None => return Ok(Some(fields)),
            _ => return Err("unexpected text after CSV field".into()),
        }
    }
}

pub(super) fn csv_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

pub(super) fn frame_file(index: u64) -> String {
    format!("frames/frame-{index:05}.png")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHAPE: &str = include_str!("../../../tests/fixtures/session-manifest-shape.toml");

    #[test]
    fn t_ref_02_recorded_manifest_shape_parses() {
        let manifest: Manifest = parse_toml(SHAPE.as_bytes()).unwrap();
        let start = &manifest.session.start;
        assert_eq!(start.login(), (None, None, None));
        assert!(start.character.name.is_none());
        assert_eq!(start.character.inventory[0].count, 9999);
        assert_eq!(manifest.mask[1].t, Some([15.0, 104.0]));
        assert_eq!(manifest.checkpoint[0].reason.as_deref(), Some("text"));
    }

    #[test]
    fn t_ref_02_ignores_prose_but_names_unknown_recorded_manifest_keys() {
        for (key, anchor) in [
            ("root_typo", "kind ="),
            ("viewport_typo", "width ="),
            ("session_typo", "steps ="),
            ("start_typo", "time_of_day ="),
            ("camera_typo", "yaw ="),
            ("character_typo", "nation ="),
            ("mask_typo", "rect ="),
            ("checkpoint_typo", "name = \"text\""),
        ] {
            let anchor = format!("\n{anchor}");
            let notes = SHAPE.replacen(&anchor, &format!("\n{key}_notes = 'prose'{anchor}"), 1);
            assert!(parse_toml::<Manifest>(notes.as_bytes()).is_ok(), "{key}");
            let unknown = SHAPE.replacen(&anchor, &format!("\n{key} = 'unknown'{anchor}"), 1);
            let error = parse_toml::<Manifest>(unknown.as_bytes())
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains(key), "{error}");
        }
    }

    #[test]
    fn t_ref_02_timed_mask_uses_each_motion_frames_timestamp() {
        let manifest: Manifest = parse_toml(SHAPE.as_bytes()).unwrap();
        let recording = Recording {
            manifest,
            folder: PathBuf::new(),
            steps: vec![],
            checkpoints: vec![],
            frames: vec![],
            traffic: vec![],
            warnings: vec![],
        };
        let checkpoint = Checkpoint {
            name: "motion".into(),
            t: 14.0,
            kind: Kind::Motion,
            settle: 91.0,
            draw_rate: 10.0,
            cause: None,
            image: None,
        };
        for (t, count) in [(14.0, 1), (15.0, 2), (104.0, 2), (105.0, 1)] {
            let frame = Frame {
                file: "frames/frame-00001.png".into(),
                t,
            };
            assert_eq!(recording.masks(&checkpoint, &frame).len(), count, "t = {t}");
        }
    }

    #[test]
    fn t_ref_02_parses_all_gestures_and_refuses_invalid_arguments() {
        let actions = [
            "action = 'click'\nx = 0\ny = 8\ncontrol = 'task_bar.inventory'",
            "action = 'dclick'\nx = 1\ny = 0",
            "action = 'rclick'\nx = 2\ny = 3",
            "action = 'move'\nx = 3\ny = 4",
            "action = 'drag'\nx1 = 4\ny1 = 2\nx2 = 700\ny2 = 600",
            "action = 'drag'\nx1 = 0\ny1 = 0\nx2 = 0\ny2 = 0\nfrom_entity = 'guard'\nto_control = 'hud.ok'\nbutton = 'right'\nduration = 0.1",
            "action = 'key'\nname = 'W'\nhold = 1.1",
            "action = 'key'\nname = 'Return'",
            "action = 'type'\ntext = 'A, B'",
            "action = 'wheel'\nx = 42\ny = 17\nclicks = -3",
            "action = 'wait'",
            "action = 'mark'\nname = 'screen'",
        ];
        let script = |actions: &[&str]| {
            actions
                .iter()
                .enumerate()
                .map(|(i, action)| format!("[[step]]\nt = {i}\n{action}\n"))
                .collect::<String>()
        };
        let decoded: Script = toml::from_str(&script(&actions)).unwrap();
        assert_eq!(decoded.steps.len(), actions.len());
        let mark = validate_steps(&decoded.steps, 30.0).unwrap()["screen"];
        assert_eq!((mark.t, mark.cause), (11.0, Some(9)));
        for input in [
            "action = 'click'\nx = 1024\ny = 8",
            "action = 'rclick'\nx = 0\ny = 8\ncontrol = 'missing-dot'",
            "action = 'click'\nx = 0\ny = 8\ncontrol = 'hud.ok'\nentity = 'other'",
            "action = 'click'\nx = 0\ny = 8\nentity = '../outside'",
            "action = 'drag'\nx1 = 4\ny1 = 2\nx2 = 7\ny2 = 6\ntarget = 'missing-dot'",
            "action = 'drag'\nx1 = 0\ny1 = 0\nx2 = 0\ny2 = 0\nfrom_control = 'hud.ok'\nfrom_entity = 'guard'",
            "action = 'wheel'\nx = 0\ny = 8\nclicks = 0",
            "action = 'wheel'\nx = 0\ny = 8\nclicks = -1\nclick = 1",
            "action = 'key'\nname = 'madeup'",
            "action = 'key'\nname = 'W'\nhold = -1",
            "action = 'click'\nx = 0\ny = 0\nhold = -0.2",
            "action = 'rclick'\nx = 0\ny = 0\nhold = nan",
            "action = 'dclick'\nx = 0\ny = 0\nhold = 30000",
            "action = 'drag'\nx1 = 4\ny1 = 2\nx2 = 7\ny2 = 6\nduration = inf",
            "action = 'mark'\nname = '../outside'",
            "action = 'wait'\nseconds = 1",
        ] {
            if let Ok(decoded) = toml::from_str::<Script>(&script(&[input])) {
                assert!(validate_steps(&decoded.steps, 30.0).is_err(), "accepted {input}");
            }
        }
    }

    #[test]
    fn t_ref_03_names_disagreeing_marks_and_rate() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        std::fs::write(
            dir.join("capture.toml"),
            r#"
id = "synthetic"
kind = "session"

[session]
rate = 20
steps = "steps.toml"
video = "frames/frame-%05d.png"

[session.start]
character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nsample,0.2,4,still,0.1,20\n",
        )
        .unwrap();
        for (rate, kind, settle, expected) in [
            (20, "motion", 0.1, "mark \"sample\" kind"),
            (20, "still", 0.2, "mark \"sample\" settle"),
            (
                21,
                "still",
                0.1,
                "steps.toml session.rate 21 differs from capture.toml session.rate 20",
            ),
        ] {
            std::fs::write(
                dir.join("steps.toml"),
                format!(
                    "[session]\nrate = {rate}\n[[step]]\nt = 0.2\naction = 'mark'\nname = 'sample'\nkind = '{kind}'\nsettle = {settle}\n"
                ),
            )
            .unwrap();
            let error = Recording::read(dir, true).err().unwrap().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    const Q1726_CHARACTER: &str = "race = 1
class = 1
level = 2
zone = 1
position = [5, 0, 5]
heading = 90
gm = true
experience_percent = 25.0
first_session = true
national_points = 1234
";

    fn q1726_setup(start: &str) -> (tempfile::TempDir, Result<Start>) {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("start.toml"), start).unwrap();
        let read = start_fields(folder.path());
        (folder, read)
    }

    #[test]
    fn q1726_reads_session_start_root_and_start_forms() {
        for (form, prefix) in [
            ("session.start", "[session.start]"),
            ("start", "[start]"),
            ("root", ""),
        ] {
            let table = |name: &str| {
                if form == "root" {
                    format!("[{name}]")
                } else {
                    format!("[{form}.{name}]")
                }
            };
            let start = format!(
                "{prefix}\ncompare = 'ui'\nstorage_gold = 77\nstorage = [[3, 1001, 1]]\n{}\n{Q1726_CHARACTER}{}\nrole = 'chief'\ntype = 2\npoints = 1500\ncloak = 'none'\n",
                table("character"),
                table("clan"),
            );
            let (_folder, read) = q1726_setup(&start);
            let start = read.unwrap_or_else(|error| panic!("{form}: {error}"));
            let c = &start.character;
            assert_eq!(c.gm, Some(true), "{form}");
            assert_eq!(c.experience_percent, Some(25.0), "{form}");
            assert_eq!(c.first_session, Some(true), "{form}");
            assert_eq!(c.national_points, Some(1234), "{form}");
            assert_eq!(start.storage_gold, Some(77), "{form}");
            assert!(
                matches!(start.storage.as_slice(), [item] if item.slot == 3 && item.count == 1 && item.item.number() == Some(1001)),
                "{form}"
            );
            let clan = start.clan.as_ref().unwrap();
            assert_eq!(
                (
                    clan.tier,
                    clan.grade,
                    clan.points,
                    clan.cloak.as_ref().map(|cloak| cloak.id().unwrap())
                ),
                (Some(2), None, 1500, Some(0)),
                "{form}"
            );
            start.validate(60.0).unwrap();
        }
    }

    /// REF-020A: a setup's mark gives its frame's `kind` and `settle` (no checkpoints.csv); without them the frame
    /// is a still at its mark.
    #[test]
    fn ref_020a_setup_marks_give_their_frames_kind_and_settle() {
        let read = |capture: &str, steps: &str| {
            let folder = tempfile::tempdir().unwrap();
            let start =
                format!("[session.start]\ncompare = 'ui'\n[session.start.character]\n{Q1726_CHARACTER}");
            std::fs::write(folder.path().join("start.toml"), start).unwrap();
            std::fs::write(folder.path().join("steps.toml"), steps).unwrap();
            let capture: Capture = toml::from_str(capture).unwrap();
            Recording::read_sidecars(
                folder.path(),
                capture,
                "setup".into(),
                Some("image.png".into()),
                vec![],
            )
            .map(|recording| {
                recording
                    .checkpoints
                    .iter()
                    .map(|c| (c.name.clone(), c.kind, c.settle))
                    .collect::<Vec<_>>()
            })
        };
        let screenshot = "kind = 'screenshot'\nviewport = { width = 1024, height = 768 }";
        let still = read(
            screenshot,
            "[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\nkind = 'still'\nsettle = 1.0\n",
        )
        .unwrap();
        assert_eq!(still, [("image".to_owned(), Kind::Still, 1.0)]);
        let bare = read(screenshot, "[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\n").unwrap();
        assert_eq!(bare, [("image".to_owned(), Kind::Still, 0.0)]);
        let sequence = read(
            "kind = 'sequence'\nviewport = { width = 1024, height = 768 }\n\
             [[frames]]\nfile = 'frame-0013.png'\nt = 0.0\n[[frames]]\nfile = 'frame-0014.png'\nt = 0.1\n",
            "[[step]]\nt = 40.0\naction = 'mark'\nname = 'frame-0013'\nkind = 'motion'\nsettle = 0.0\n\
             [[step]]\nt = 40.1\naction = 'mark'\nname = 'frame-0014'\nkind = 'motion'\nsettle = 0.0\n",
        )
        .unwrap();
        assert_eq!(
            sequence,
            [
                ("frame-0013".to_owned(), Kind::Motion, 0.0),
                ("frame-0014".to_owned(), Kind::Motion, 0.0)
            ]
        );
    }

    #[test]
    fn q1726_ignores_notes_and_names_the_file_and_unknown_key() {
        let notes = format!(
            "[session.start]\ncompare_notes = 'prose'\n[session.start.character]\n{Q1726_CHARACTER}gm_notes = 'prose'\n\
             [session.start.clan]\ngrade = 3\nrole = 'member'\ngrade_notes = 'prose'\n"
        );
        let (_folder, read) = q1726_setup(&notes);
        assert_eq!(read.unwrap().clan.unwrap().grade, Some(3));
        // Q-1728: `notes` and the labels `race_name` and `class_name` are comments anywhere.
        let commented = format!(
            "notes = 'prose'\n{}race_name = 'Synthetic'\nclass_name = 'Tester'\nnotes = 'prose'\n\
             [[session.start.server_events]]\nt = 0\nevent = 'war_open'\nnotes = 'prose'\n\
             [[session.start.placements]]\nid = 'friend'\nkind = 'player'\nground = [1, 1]\n\
             race_name = 'Synthetic'\nclass_name = 'Tester'\nnotes = 'prose'\n",
            notes.replace("[session.start.clan]", "notes = 'prose'\n[session.start.clan]")
        );
        let (_folder, read) = q1726_setup(&commented);
        let start = read.unwrap();
        assert_eq!((start.server_events.len(), start.placements.len()), (1, 1));
        start.validate(60.0).unwrap();
        for (start, key) in [
            (
                notes.replace("gm_notes = 'prose'", "gm_note = 'prose'"),
                "`session.start.character.gm_note`",
            ),
            (
                notes.replace("compare_notes", "comparison"),
                "`session.start.comparison`",
            ),
            (
                format!(
                    "{notes}[[session.start.server_events]]\nt = 0\nevent = 'war_open'\nnote = 'prose'\n"
                ),
                "`session.start.server_events.0.note`",
            ),
            (format!("extra = 1\n{notes}"), "`extra`"),
            (
                notes.replace("[session.start]", "[session]\nrate = 20\n[session.start]"),
                "`session.rate`",
            ),
            (
                format!("[character]\n{Q1726_CHARACTER}bogus = 2\n"),
                "`character.bogus`",
            ),
        ] {
            let (folder, read) = q1726_setup(&start);
            let error = read.err().unwrap().to_string();
            let file = folder.path().join("start.toml").display().to_string();
            assert!(error.starts_with(&file), "{error}");
            assert!(error.contains(key), "{key}: {error}");
        }
    }

    #[test]
    fn q1726_out_of_order_step_names_the_step() {
        let script = "[[step]]\nt = 0.5\naction = 'move'\nx = 1\ny = 1\n\
                      [[step]]\nt = 2.0\naction = 'key'\nname = 'Escape'\n\
                      [[step]]\nt = 1.25\naction = 'click'\nx = 2\ny = 2\n";
        let Script { steps, .. } = parse_toml(script.as_bytes()).unwrap();
        let error = validate_steps(&steps, 60.0).err().unwrap().to_string();
        assert_eq!(
            error,
            "steps.toml step 3: click step at t = 1.25 comes before step 2's t = 2; steps must be in time order"
        );
        let Script { steps, .. } = parse_toml(script.replace("t = 0.5", "t = -0.5").as_bytes()).unwrap();
        let error = validate_steps(&steps, 60.0).err().unwrap().to_string();
        assert!(
            error.starts_with("steps.toml step 1: move step time t = -0.5 must be finite, nonnegative"),
            "{error}"
        );
    }

    #[test]
    fn t_ref_03_names_unknown_script_keys() {
        for (script, key) in [
            ("root_typo = 1\n[[step]]\nt = 0\naction = 'wait'\n", "root_typo"),
            (
                "[session]\nrate_typo = 20\n[[step]]\nt = 0\naction = 'wait'\n",
                "rate_typo",
            ),
            (
                "[[mask]]\nrect = [0, 0, 1, 1]\nreason = 'test'\nmask_typo = true\n[[step]]\nt = 0\naction = 'wait'\n",
                "mask_typo",
            ),
            (
                "[[step]]\nt = 0\naction = 'mark'\nname = 'sample'\nsettle_typo = 0\n",
                "settle_typo",
            ),
            (
                "[[step]]\nt = 0\naction = 'drag'\nx1 = 0\ny1 = 0\nx2 = 2\ny2 = 2\nbutton = 'middle'\n",
                "middle",
            ),
        ] {
            let error = parse_toml::<Script>(script.as_bytes()).err().unwrap().to_string();
            assert!(error.contains(key), "{error}");
        }
    }

    #[test]
    fn t_ref_03_reads_recorded_and_recorder_frame_times() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let path = dir.join("frames.csv");
        std::fs::write(
            &path,
            "file,t\nframes/frame-00123.png,1.1\nframes/frame-00456.png,2.1\n",
        )
        .unwrap();
        let file_based = read_frames(dir, "frames.csv").unwrap();
        std::fs::write(
            &path,
            "frame, t, grab, recorded_frame\n123,1.1,\"ignored,value\",600\n456,2.1,,900\n",
        )
        .unwrap();
        let recorded = read_frames(dir, "frames.csv").unwrap();
        let pairs = |frames: Vec<Frame>| {
            frames
                .into_iter()
                .map(|frame| (frame.file, frame.t))
                .collect::<Vec<_>>()
        };
        assert_eq!(pairs(file_based), pairs(recorded));
        for (header, error_column) in [
            ("frame,t,grab,recorded_frame,typo\n", "typo"),
            ("frame,t,grab,recorded_typo\n", "recorded_typo"),
            ("file,t,extra\n", "extra"),
            ("frame,t,grab\n", "recorded_frame"),
            ("frame,t,t\n", "duplicate column \"t\""),
        ] {
            std::fs::write(&path, header).unwrap();
            let error = read_frames(dir, "frames.csv").err().unwrap().to_string();
            assert!(error.contains(error_column), "{error}");
        }
    }

    /// Q-1731: a capture's frame times are never negative (a setup's step and event times are refused likewise).
    #[test]
    fn q1731_negative_frame_times_are_refused() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        std::fs::write(dir.join("frames.csv"), "file,t\nframe-00000.png,-1\n").unwrap();
        let error = read_frames(dir, "frames.csv").err().unwrap().to_string();
        assert!(
            error.contains("frame times must be finite, nonnegative"),
            "{error}"
        );
        std::fs::write(dir.join("frames.csv"), "file,t\nframe-00000.png,0\n").unwrap();
        assert_eq!(read_frames(dir, "frames.csv").unwrap().len(), 1);
    }

    #[test]
    fn t_ref_02_uses_sparse_frame_times_and_reads_compound_traffic() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        std::fs::write(
            dir.join("frames.csv"),
            "file,t\nframe-00123.png,1.1\nframes/frame-00456.png,2.1\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("traffic.csv"),
            "t,direction,message,fields,bundled\r\n0.2,in,ShopOpen,\"name=\"\"a,b\"\"\",1\r\n",
        )
        .unwrap();
        let frames = read_frames(dir, "frames.csv").unwrap();
        let traffic = read_traffic(dir, "traffic.csv").unwrap();
        assert_eq!(traffic[0].fields, "name=\"a,b\"");
        assert!(traffic[0].bundled);
        let mut checkpoint = Checkpoint {
            name: "example".into(),
            t: 1.5,
            kind: Kind::Still,
            settle: 0.1,
            draw_rate: 10.0,
            cause: None,
            image: None,
        };
        assert_eq!(
            reference_frames(&frames, &checkpoint).unwrap()[0].file,
            "frames/frame-00123.png"
        );
        checkpoint.kind = Kind::Motion;
        checkpoint.settle = 0.7;
        assert_eq!(
            reference_frames(&frames, &checkpoint).unwrap()[0].file,
            "frames/frame-00456.png"
        );
        for bad in [
            "file,t\n../frame-00000.png,0\n",
            "file,t\nframe-00000.png,2\nframe-00001.png,1\n",
            "file,t\nframe-00000.png,0\nframe-00000.png,1\n",
        ] {
            std::fs::write(dir.join("frames.csv"), bad).unwrap();
            assert!(read_frames(dir, "frames.csv").is_err(), "{bad}");
        }
        std::fs::write(
            dir.join("traffic.csv"),
            "t,direction,message,fields,bundled\n0.2,in,ShopOpen,,2\n",
        )
        .unwrap();
        assert!(read_traffic(dir, "traffic.csv").is_err());
    }

    /// REF-030 (Q-1746): an `arrive` step names a world or zone arrival; it is not a checkpoint's step, and any other
    /// `what` is refused by name.
    #[test]
    fn q1746_parses_arrive_steps_and_refuses_an_unknown_what() {
        let script = "[[step]]\nt = 0.1\naction = 'key'\nname = 'Return'\n\
            [[step]]\nt = 5.0\naction = 'arrive'\nwhat = 'world'\n\
            [[step]]\nt = 6.0\naction = 'mark'\nname = 'after'\n\
            [[step]]\nt = 8.0\naction = 'arrive'\nwhat = 'zone'\n\
            [[step]]\nt = 8.5\naction = 'mark'\nname = 'zoned'\n";
        let decoded: Script = parse_toml(script.as_bytes()).unwrap();
        let what: Vec<_> = decoded
            .steps
            .iter()
            .filter_map(|step| match step.action {
                Action::Arrive { what } => Some((step.t, what.name())),
                _ => None,
            })
            .collect();
        assert_eq!(what, [(5.0, "world"), (8.0, "zone")]);
        assert_eq!(action_name(&decoded.steps[1].action), "arrive");
        let marks = validate_steps(&decoded.steps, 20.0).unwrap();
        assert_eq!(marks["after"].cause, Some(0));
        assert_eq!(marks["zoned"].cause, Some(0));

        for (step, expected) in [
            (
                "action = 'arrive'\nwhat = 'moon'",
                "unknown variant `moon`, expected `world` or `zone`",
            ),
            ("action = 'arrive'", "missing field `what`"),
            (
                "action = 'arrive'\nwhat = 'zone'\nzone = 2",
                "unknown field `zone`",
            ),
        ] {
            let error = parse_toml::<Script>(format!("[[step]]\nt = 1\n{step}\n").as_bytes())
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    // Q-998: recorded drawing rates above the grab rate, late checkpoint rows and pre-session traffic.
    #[test]
    fn t_ref_02_q1003_steps_take_effect_from_the_next_frame() {
        // A step exactly on a frame shows from the following frame; one between frames shows from the next frame.
        assert_eq!(input_tick(46.0, 20.0), Some(921));
        assert_eq!(input_tick(45.98, 20.0), Some(920));
        assert_eq!(input_tick(0.0, 20.0), Some(1));
        assert_eq!(input_tick(0.3, 10.0), Some(4));
        assert_eq!(tick(46.0, 20.0), Some(920));
        assert_eq!(input_tick(-0.1, 20.0), None);
    }

    #[test]
    fn t_ref_02_q998_recorded_rates_offsets_and_pre_session_traffic() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let mark = |t| Mark {
            t,
            cause: None,
            kind: None,
            settle: None,
        };
        let marks = BTreeMap::from([("idle", mark(1.0)), ("run", mark(2.0))]);
        let write = |rows: &str| {
            std::fs::write(
                dir.join("checkpoints.csv"),
                format!("name,t,frame,kind,settle,draw_rate\n{rows}"),
            )
            .unwrap();
        };
        write("idle,1.000,2,still,0.7,15.71\nrun,2.107,4,motion,4.0,13.75\n");
        let checkpoints = read_checkpoints(dir, "checkpoints.csv", &marks, 15.0).unwrap();
        assert_eq!(
            checkpoints[0].draw_rate, 15.0,
            "a rate above the grab rate reads as the grab rate"
        );
        assert_eq!(checkpoints[1].draw_rate, 13.75);
        assert_eq!(checkpoints[1].t, 2.107, "the row's t is used for sampling");
        for bad in [
            "idle,1.000,2,still,0.7,0\nrun,2.0,4,motion,4.0,13.75\n",
            "idle,0.990,2,still,0.7,15\nrun,2.0,4,motion,4.0,13.75\n",
            "idle,1.000,2,still,0.7,15\nrun,2.260,4,motion,4.0,13.75\n",
        ] {
            write(bad);
            assert!(
                read_checkpoints(dir, "checkpoints.csv", &marks, 15.0).is_err(),
                "{bad}"
            );
        }
        std::fs::write(
            dir.join("traffic.csv"),
            "t,direction,message,fields,bundled\n-0.8152,in,NpcMove,,0\n-0.1,out,Check,,0\n0.5,in,ShopOpen,,0\n",
        )
        .unwrap();
        let traffic = read_traffic(dir, "traffic.csv").unwrap();
        assert_eq!(traffic[0].t, -0.8152);
        std::fs::write(
            dir.join("traffic.csv"),
            "t,direction,message,fields,bundled\n-0.1,in,NpcMove,,0\n-0.8,in,NpcMove,,0\n",
        )
        .unwrap();
        assert!(
            read_traffic(dir, "traffic.csv").is_err(),
            "times stay nondecreasing"
        );
    }
}
