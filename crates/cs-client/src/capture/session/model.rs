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
        front::{At, Loading, State},
        model::{
            Capture, ChaseStop, CloudPhase, FilePattern, MAX_CAPTURE_BYTES, MAX_TICKS, Milestone,
            PreviewPhase, Setup, TextFace, Tolerance, unknown_cloud_phase, unknown_preview_phase,
            validate_cloud_phase, validate_preview_phase,
        },
    },
};
use serde::{Deserialize, Serialize};

use super::arrive::NO_ARRIVE;
use super::setup::{Event, Placement, PlacementKind};
use super::start::{LegacyWeather, START_NOTES, Start, StartScreen, WeatherChange, Zone};

pub(super) const VIEWPORT: [u32; 2] = [1024, 768];
const VIDEO: &str = "frames/frame-%05d.png";
const CSV_LIMIT: usize = 64 * MAX_CAPTURE_BYTES;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub id: String,
    /// REF-004 (Q-1960): the client version the capture recorded; the runner reads it before the replay.
    #[serde(rename = "client")]
    _client: Option<String>,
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
    #[serde(default, alias = "checkpoints")]
    checkpoint: Vec<CheckpointAlign>,
    #[serde(default)]
    frames: Vec<FrameOverride>,
    pub tolerance: Option<Tolerance>,
    pub text_face: Option<TextFace>,
    /// REF-034 (Q-1771): the registry windows every frame of the recording shows, the report's UI regions where
    /// `recording.json` does not list the frame.
    pub windows: Option<Vec<String>>,
    pub milestone: Option<Milestone>,
    /// REF-035 (Q-1996): `shared` for a recording from the shared setup.
    pub setup: Option<Setup>,
    /// Q-2037 (REF-033): `[[cloud_phase]]`, the cloud offsets the replay draws at a checkpoint's compared frame.
    #[serde(default)]
    pub cloud_phase: Vec<CloudPhase>,
    /// Q-2040 (REF-033): `[[preview_phase]]`, the inventory preview's `idle` clip time the replay draws at a
    /// checkpoint's compared frame (IWN-023).
    #[serde(default)]
    pub preview_phase: Vec<PreviewPhase>,
    /// REF-020A: built from an ordinary capture's `start.toml` and `steps.toml` (`Recording::read_sidecars`), which
    /// replays at its own `viewport`, rather than read from a REF-030 play session's `capture.toml`.
    #[serde(skip)]
    from_setup: bool,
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

/// REF-014: a checkpoint's alignment, by name.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointAlign {
    name: String,
    align: At,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameOverride {
    file: String,
    align: Option<At>,
    milestone: Option<Milestone>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Script {
    session: Option<ScriptSession>,
    #[serde(rename = "step")]
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptSession {
    rate: Option<f64>,
    /// TST-050: a played sequence's seconds of play after its last step.
    tail: Option<f64>,
}

/// TST-050: a played sequence's frame rate when its `steps.toml` gives none, the event line's 30 frames a second.
pub(super) const SEQUENCE_RATE: f64 = 30.0;

impl Script {
    fn read(folder: &Path, manifest: &Manifest) -> Result<Vec<Step>> {
        let Self { session, steps } = read_toml(&folder.join(&manifest.session.steps))?;
        if session.as_ref().is_some_and(|session| session.tail.is_some()) {
            return Err("steps.toml `[session] tail` is a played sequence's key (TST-050)".into());
        }
        if let Some(rate) = session.and_then(|session| session.rate)
            && rate != manifest.session.rate
        {
            return Err(format!(
                "steps.toml session.rate {rate} differs from capture.toml session.rate {}",
                manifest.session.rate
            )
            .into());
        }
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
        /// REF-030 (Q-1931): `"server"`, a menu or window opened by command: the replay adds no selecting click, the
        /// click presses nothing and so selects nothing, and the replay's server sends `entity`'s menu.
        #[serde(skip_serializing_if = "Option::is_none")]
        menu: Option<StepMenu>,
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
        /// REF-030 (Q-1903): `"server"`, a menu opened by command: the replay adds no selecting click, and its
        /// server sends `entity`'s menu once the click has played.
        #[serde(skip_serializing_if = "Option::is_none")]
        menu: Option<StepMenu>,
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
        /// REF-017 (Q-2100): the control the wheel turns over, where CS placed it; at 1024 × 768 without one it turns at
        /// `x`, `y`, and at other sizes it is required.
        #[serde(skip_serializing_if = "Option::is_none")]
        control: Option<String>,
    },
    Wait {},
    Mark {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        kind: Option<Kind>,
        #[serde(skip_serializing_if = "Option::is_none")]
        settle: Option<f64>,
        /// REF-014 (Q-1920): a frame showing a state the recorded frame rate paced: the run is compared held at that
        /// state, and the mark's `t` is informative only. A session mark holds `loading` only.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_state"
        )]
        state: Option<State>,
    },
    /// REF-030 (Q-1746): `t` is the recording's first frame of the world after a world login, or of the new zone
    /// after a zone change's loading; REF-033 aligns the replay on the run's own.
    Arrive {
        what: ArrivalKind,
        /// REF-030 (Q-2574): the recording's first loading frame before the arrival, in seconds from the session
        /// start: REF-033 compares a motion checkpoint's frames before it on the script's own clock.
        #[serde(skip_serializing_if = "Option::is_none")]
        loading: Option<f64>,
    },
}

impl Action {
    /// The placement IDs a pointer step names: a click's `entity`, a drag's `from_entity` and `to_entity`.
    pub fn entities(&self) -> impl Iterator<Item = &str> {
        let entities = match self {
            Self::Click { entity, .. } | Self::Dclick { entity, .. } | Self::Rclick { entity, .. } => {
                [entity.as_deref(), None]
            }
            Self::Drag {
                from_entity,
                to_entity,
                ..
            } => [from_entity.as_deref(), to_entity.as_deref()],
            _ => [None, None],
        };
        entities.into_iter().flatten()
    }

    /// REF-030 (Q-1903, Q-1931): the `npc` placement whose menu the replay's server sends for an `rclick` or
    /// `click` with `menu = "server"`.
    pub fn server_menu(&self) -> Option<&str> {
        match self {
            Self::Rclick {
                entity,
                menu: Some(StepMenu::Server),
                ..
            }
            | Self::Click {
                entity,
                menu: Some(StepMenu::Server),
                ..
            } => entity.as_deref(),
            _ => None,
        }
    }

    /// Q-1994 (REF-030): whether the step, played at character select, presses Start and so enters the world: a
    /// click on the select screen's Start control (`character_select.btn_start`) or the Enter key, which the select
    /// screen takes as Start.
    pub fn presses_start(&self) -> bool {
        match self {
            Self::Click { control, .. } | Self::Dclick { control, .. } => {
                control.as_deref() == Some(START_CONTROL)
            }
            Self::Key { name, .. } => super::input::key(name).is_ok_and(|key| {
                key.logical == cs_platform::input::LogicalKey::Named(cs_platform::input::NamedKey::Enter)
            }),
            _ => false,
        }
    }
}

/// Q-1994 (REF-030): the select screen's Start control, as a step names it.
const START_CONTROL: &str = "character_select.btn_start";

/// The report's form of a mark's held state (REF-014): `{ loading = { phase, percent } }` or
/// `{ loading = { phase, page, count } }`.
pub(super) fn serialize_state<S: serde::Serializer>(
    state: &Option<State>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let value = match state {
        Some(State::Loading(loading)) => {
            let mut fields = serde_json::Map::new();
            fields.insert("phase".into(), loading.phase.name().into());
            if let Some(percent) = loading.percent {
                fields.insert("percent".into(), percent.into());
            }
            if let Some(page) = loading.page {
                fields.insert("page".into(), page.into());
            }
            if let Some(count) = loading.count {
                fields.insert("count".into(), count.into());
            }
            serde_json::json!({ "loading": fields })
        }
        Some(other) => serde_json::json!(state_kind(other)),
        None => serde_json::Value::Null,
    };
    value.serialize(serializer)
}

/// The key a REF-014 `state` table names.
fn state_kind(state: &State) -> &'static str {
    match state {
        State::Splash { .. } => "splash",
        State::CreateSlide { .. } => "create_slide",
        State::Loading(_) => "loading",
        State::Intro { .. } => "intro",
    }
}

/// REF-014 (Q-1920): the loading state a session mark holds. A session mark may hold only `loading` (the front-end
/// states have no screen in a session), valid as GST-153 gives it, on a `still`: a held state is one frame.
fn mark_state(state: Option<State>, kind: Option<Kind>) -> Result<Option<Loading>> {
    let Some(state) = state else {
        return Ok(None);
    };
    let State::Loading(loading) = state else {
        return Err(format!(
            "mark `state` may hold only `loading` in a session (REF-014); `{}` is a front-end state",
            state_kind(&state)
        )
        .into());
    };
    state
        .validate()
        .map_err(|error| format!("mark `state`: {error}"))?;
    if kind == Some(Kind::Motion) {
        return Err("mark `state` holds one frame: its kind must be `still`".into());
    }
    Ok(Some(loading))
}

/// REF-030 (Q-1903, Q-1931): who opens the menu an `rclick` or `click` step's frames show: `"server"`, the only value,
/// for a menu or window opened by command rather than by the click.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum StepMenu {
    Server,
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
    /// REF-014: the loading state the mark's frame is compared held at.
    state: Option<Loading>,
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
        if self.state.is_some() && kind != Kind::Still {
            return Err(format!(
                "mark {name:?} holds a loading state, but its checkpoint kind is {}",
                kind.name()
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
    /// REF-014 (Q-1920): the loading state this still is compared held at; its `t` is then informative only.
    pub state: Option<Loading>,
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
    /// Q-1996: whether the capture is a recording from the shared setup (`setup = "shared"`), whose checks are errors.
    pub shared: bool,
    /// Q-1994, Q-1996: the `NO_ARRIVE` warnings of a capture without `setup = "shared"`, from its files, with the kind
    /// of arrival each misses.
    pub arrivals: Vec<(ArrivalKind, String)>,
    /// REF-014 (Q-2063): a sequence capture's `chase_stop`, its target a placement of the start.
    pub chase_stop: Option<ChaseStop>,
    /// TST-050: whether the start is a played sequence's ([`Recording::read_sequence`]); Q-2355: its server then
    /// begins without the protection on entry, as every replay whose recording begins in the world does
    /// ([`Recording::begins_in_world`]).
    pub played: bool,
}

impl Recording {
    /// Q-2355, Q-2644 (REF-020A): whether the recording begins in the world: a played start, or a setup (a recorded
    /// session's included) that does not start at character select ([`starts_at_select`]). Its replay's server begins
    /// without the protection on entry; a recording that starts at character select enters the world in its own
    /// steps, as the recorded client did.
    pub fn begins_in_world(&self) -> bool {
        self.played || !starts_at_select(&self.manifest.session.start, &self.steps, &self.traffic)
    }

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
        manifest.validate()?;
        let steps = Script::read(folder, &manifest)?;
        let marks = validate_steps(&steps, manifest.session.rate, manifest.viewport())?;
        validate_entities(&steps, &manifest.session.start.placements)?;
        let session = &manifest.session;
        let checkpoints = read_checkpoints(folder, session.checkpoints(), &marks, session.rate)?;
        for entry in &manifest.checkpoint {
            if !marks.contains_key(entry.name.as_str()) {
                return Err(format!("checkpoint alignment names unknown checkpoint {:?}", entry.name).into());
            }
        }
        known_cloud_phase(&manifest, &checkpoints)?;
        known_preview_phase(&manifest, &checkpoints)?;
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
        let shared = manifest.setup == Some(Setup::Shared);
        let arrivals = validate_arrivals(&steps, &manifest.session.start, &traffic, shared)?;
        if !record {
            for checkpoint in &checkpoints {
                reference_frames(&frames, checkpoint)?;
            }
            for frame in &manifest.frames {
                if !frames.iter().any(|row| row.file == frame.file) {
                    return Err(format!("frame entry names unlisted file {:?}", frame.file).into());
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
            warnings: Vec::new(),
            shared,
            arrivals,
            chase_stop: None,
            played: false,
        })
    }

    pub fn read_sidecars(
        folder: &Path,
        capture: Capture,
        id: String,
        fallback: Option<String>,
        warnings: Vec<String>,
    ) -> Result<Self> {
        // Each mark gives its image's sample time on the replay clock. No session CSVs are needed.
        const RATE: f64 = 60.0;
        let start: Start = start_fields(folder)?;
        let listed = capture.frames.unwrap_or_default();
        let single_screenshot = capture.sequence.is_none() && listed.is_empty();
        let chase_stop = capture.chase_stop.clone();
        if let Some(stop) = &chase_stop {
            stop.validate()?;
        }
        if let Some(stop) = &chase_stop
            && !start
                .placements
                .iter()
                .any(|placement| placement.id == stop.target)
        {
            return Err(format!(
                "chase_stop.target {:?} names no placement of the start (REF-014, Q-2063)",
                stop.target
            )
            .into());
        }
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
            _client: capture.client,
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
            checkpoint: Vec::new(),
            frames: listed
                .into_iter()
                .map(|frame| FrameOverride {
                    file: frame.file,
                    align: frame.align,
                    milestone: frame.milestone,
                })
                .collect(),
            tolerance: capture.tolerance,
            text_face: capture.text_face,
            windows: capture.windows,
            milestone: capture.milestone,
            setup: capture.setup,
            cloud_phase: capture.cloud_phase,
            preview_phase: capture.preview_phase,
            from_setup: true,
        };
        let mut manifest = manifest;
        let start = &mut manifest.session.start;
        start.time_of_day = start.time_of_day.or(manifest.time_of_day);
        if start.weather.is_empty()
            && let Some(weather) = manifest.weather.take()
        {
            start.weather.push(WeatherChange::legacy(weather));
        }
        manifest.validate()?;
        let steps = Script::read(folder, &manifest)?;
        let marks = validate_steps(&steps, RATE, manifest.viewport())?;
        validate_entities(&steps, &manifest.session.start.placements)?;
        let shared = manifest.setup == Some(Setup::Shared);
        let arrivals = validate_arrivals(&steps, &manifest.session.start, &[], shared)?;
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
                state,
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
                state,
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
        known_cloud_phase(&manifest, &checkpoints)?;
        known_preview_phase(&manifest, &checkpoints)?;
        Ok(Self {
            folder: folder.into(),
            manifest,
            steps,
            checkpoints,
            frames,
            traffic: Vec::new(),
            warnings,
            shared,
            arrivals,
            chase_stop,
            played: false,
        })
    }

    /// TST-050: a played sequence's folder, `start.toml` (REF-020A's form) and `steps.toml` with an optional
    /// `[session] rate` (default [`SEQUENCE_RATE`]) and `tail`, the seconds it plays after its last step. It has no
    /// frames, checkpoints or traffic; its marks are kept as steps and compare nothing. Returns the recording and its
    /// `tail`.
    pub fn read_sequence(folder: &Path, id: String) -> Result<(Self, Option<f64>)> {
        let mut start: Start = start_fields(folder)?;
        // REF-020A (Q-2349): a played start's `target` placement starts selected unless it says otherwise.
        super::setup::default_played_selection(&mut start.placements);
        // TST-050: a GM passes through objects, so a played sequence's character is none (`gm = false`).
        if start.character.gm == Some(true) {
            return Err(
                "a played sequence's character is no GM: start.toml needs `gm = false` (TST-050)".into(),
            );
        }
        let Script { session, steps } = read_toml(&folder.join("steps.toml"))?;
        let rate = session
            .as_ref()
            .and_then(|session| session.rate)
            .unwrap_or(SEQUENCE_RATE);
        let tail = session.and_then(|session| session.tail);
        if tail.is_some_and(|tail| !tail.is_finite() || tail < 0.0) {
            return Err("steps.toml `[session] tail` must be a number of seconds from 0".into());
        }
        let manifest = Manifest {
            id,
            _client: None,
            kind: SessionKind::Session,
            viewport: None,
            _zone: None,
            _zone_row: None,
            time_of_day: None,
            weather: None,
            session: Session {
                start,
                steps: "steps.toml".into(),
                rate,
                video: VIDEO.into(),
                checkpoints: None,
                traffic: None,
                frame_times: None,
                _recorded_frames: None,
                _unique_frames: None,
                _frames: None,
                _draw_rate: None,
            },
            settings: BTreeMap::new(),
            checkpoint: Vec::new(),
            frames: Vec::new(),
            tolerance: None,
            text_face: None,
            windows: None,
            milestone: None,
            setup: None,
            cloud_phase: Vec::new(),
            preview_phase: Vec::new(),
            from_setup: true,
        };
        manifest.validate()?;
        validate_steps(&steps, rate, manifest.viewport())?;
        validate_entities(&steps, &manifest.session.start.placements)?;
        let arrivals = validate_arrivals(&steps, &manifest.session.start, &[], false)?;
        Ok((
            Self {
                folder: folder.into(),
                manifest,
                steps,
                checkpoints: Vec::new(),
                frames: Vec::new(),
                traffic: Vec::new(),
                warnings: Vec::new(),
                shared: false,
                arrivals,
                chase_stop: None,
                played: true,
            },
            tail,
        ))
    }

    pub fn frame_milestone(&self, file: &str) -> Option<Milestone> {
        self.manifest
            .frames
            .iter()
            .find(|frame| frame.file == file)?
            .milestone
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
                    .find(|entry| entry.name == checkpoint.name)
                    .map(|entry| &entry.align)
            })
    }
}

impl Manifest {
    pub fn name(&self) -> &str {
        self.id.strip_prefix("session/").unwrap_or(&self.id)
    }

    /// The replay's window size in pixels: the capture's `viewport`, else 1024 × 768.
    pub fn viewport(&self) -> [u32; 2] {
        self.viewport
            .as_ref()
            .map_or(VIEWPORT, |viewport| [viewport.width, viewport.height])
    }

    fn validate(&self) -> Result<()> {
        let Self {
            kind: SessionKind::Session,
            ..
        } = self;
        identifier(self.name(), "session id")?;
        // REF-030: a play session is recorded at 1024 × 768; an ordinary capture's setup replays at its own viewport
        // (REF-020A), whose size the capture model has checked.
        if !self.from_setup && self.viewport() != VIEWPORT {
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
        super::setup::validate_shout_lines(&self.id, &session.start.server_events)?;
        if let Some(tolerance) = &self.tolerance {
            // Q-2044: the report scores window regions too, so `regions` may name a window; which windows the
            // registry has is known only to the run, which refuses an unknown one before it starts
            // (`report::check_window_tolerances`).
            tolerance
                .validate_with_windows(|_| true)
                .map_err(|error| format!("invalid session tolerance: {error}"))?;
        }
        if self
            .windows
            .iter()
            .flatten()
            .any(|window| window.trim().is_empty())
        {
            return Err("windows entries must be nonempty registry window names (Q-1771)".into());
        }
        let mut names = BTreeSet::new();
        for entry in &self.checkpoint {
            if !names.insert(&entry.name) {
                return Err(format!("duplicate checkpoint alignment {:?}", entry.name).into());
            }
            validate_align(Some(&entry.align))?;
        }
        names.clear();
        for frame in &self.frames {
            if !names.insert(&frame.file) {
                return Err(format!("duplicate frame override {:?}", frame.file).into());
            }
            validate_align(frame.align.as_ref())?;
        }
        validate_cloud_phase(&self.cloud_phase)?;
        validate_preview_phase(&self.preview_phase)?;
        Ok(())
    }
}

/// Q-2040: each `[[preview_phase]]` entry of `manifest` names one of the capture's `checkpoints`.
fn known_preview_phase(manifest: &Manifest, checkpoints: &[Checkpoint]) -> Result<()> {
    unknown_preview_phase(&manifest.preview_phase, |name| {
        checkpoints.iter().any(|checkpoint| checkpoint.name == name)
    })?;
    Ok(())
}

/// Q-2037: each `[[cloud_phase]]` entry of `manifest` names one of the capture's `checkpoints`.
fn known_cloud_phase(manifest: &Manifest, checkpoints: &[Checkpoint]) -> Result<()> {
    unknown_cloud_phase(&manifest.cloud_phase, |name| {
        checkpoints.iter().any(|checkpoint| checkpoint.name == name)
    })?;
    Ok(())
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

fn validate_align(align: Option<&At>) -> Result<()> {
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

fn validate_entities(steps: &[Step], placements: &[Placement]) -> Result<()> {
    let ids: BTreeSet<_> = placements.iter().map(|placement| placement.id.as_str()).collect();
    for (index, step) in steps.iter().enumerate() {
        if let Some(id) = step.action.entities().find(|id| !ids.contains(id)) {
            return Err(format!("steps.toml step {} names an unknown placement {id:?}", index + 1).into());
        }
        // REF-030 (Q-1903, Q-1931): `menu = "server"` on an `rclick` or `click` names the npc placement whose menu
        // the server sends.
        if let Action::Rclick {
            entity,
            menu: Some(_),
            ..
        }
        | Action::Click {
            entity,
            menu: Some(_),
            ..
        } = &step.action
        {
            let Some(id) = entity else {
                return Err(format!(
                    "steps.toml step {}: menu = \"server\" needs an `entity` naming an npc placement \
                     (Q-1903, Q-1931)",
                    index + 1
                )
                .into());
            };
            let kind = placements
                .iter()
                .find(|placement| placement.id == *id)
                .map(|placement| &placement.kind);
            if kind != Some(&PlacementKind::Npc) {
                return Err(format!(
                    "steps.toml step {}: menu = \"server\" names placement {id:?}, which is not an npc placement \
                     (Q-1903, Q-1931)",
                    index + 1
                )
                .into());
            }
        }
    }
    Ok(())
}

/// Whether a session starts at character select, its first steps driving the world entry: the start says so with
/// `screen`, or else the recording sent `SelectCharacter` or its first named click is on a `character_select` control.
pub(super) fn starts_at_select(start: &Start, steps: &[Step], traffic: &[Traffic]) -> bool {
    start.screen.map_or_else(
        || {
            traffic
                .iter()
                .any(|row| row.direction == Direction::Out && row.message == "SelectCharacter")
                || steps
                    .iter()
                    .find_map(|step| match &step.action {
                        Action::Click { control, .. }
                        | Action::Dclick { control, .. }
                        | Action::Rclick { control, .. } => control.as_deref(),
                        _ => None,
                    })
                    .is_some_and(|control| control.starts_with("character_select."))
        },
        |screen| screen == StartScreen::CharacterSelect,
    )
}

/// Q-1994 (REF-030, REF-033): a capture whose steps enter the world has the matching `arrive` step; one without it is
/// `NO_ARRIVE`. Read from the files: the Start press of a session that starts at character select needs an `arrive`
/// with `what = "world"` after it, and each `zone_change` server event to a zone other than the one the character is
/// in needs its own `arrive` with `what = "zone"` at or after its time, unless every mark after it shows the loading
/// window (Q-2327, [`loading_after`]). Where the zones' forms differ (a row and an
/// asset), the replay finds the zone change itself, as it does any other the files do not show (REF-033's run,
/// [`super::arrive::Clock::entered`]).
///
/// Q-1996: with `shared` (`setup = "shared"`, a REF-035 recording) the first finding refuses the capture; otherwise
/// each finding is returned as a warning, with the kind of arrival it misses, and the capture is replayed.
fn validate_arrivals(
    steps: &[Step],
    start: &Start,
    traffic: &[Traffic],
    shared: bool,
) -> Result<Vec<(ArrivalKind, String)>> {
    let findings = missing_arrivals(steps, start, traffic);
    if shared && let Some((_, error)) = findings.first() {
        return Err(error.clone().into());
    }
    Ok(findings
        .into_iter()
        .map(|(what, finding)| (what, format!("{finding}; {NOT_SHARED}")))
        .collect())
}

/// Q-1996: what a `NO_ARRIVE` warning adds: why the capture is replayed all the same.
pub(super) const NOT_SHARED: &str = "a warning, as the capture has no setup = \"shared\" (Q-1996)";

/// Q-1994: the entries into the world or a zone the files show without their `arrive` step: the kind of arrival each
/// misses and its `NO_ARRIVE` text.
fn missing_arrivals(steps: &[Step], start: &Start, traffic: &[Traffic]) -> Vec<(ArrivalKind, String)> {
    let mut findings = Vec::new();
    let arrives = |what: ArrivalKind| {
        steps
            .iter()
            .enumerate()
            .filter(move |(_, step)| matches!(step.action, Action::Arrive { what: kind, .. } if kind == what))
    };
    if starts_at_select(start, steps, traffic)
        && let Some((press, step)) = steps
            .iter()
            .enumerate()
            .find(|(_, step)| step.action.presses_start())
        && !arrives(ArrivalKind::World).any(|(index, _)| index > press)
    {
        findings.push((
            ArrivalKind::World,
            format!(
                "{NO_ARRIVE}: steps.toml step {} ({} at t = {}) presses Start at character select and enters the \
                 world, but no `arrive` step with what = \"world\" follows it (Q-1994)",
                press + 1,
                action_name(&step.action),
                step.t
            ),
        ));
    }
    let mut zone_arrives = arrives(ArrivalKind::Zone).map(|(_, step)| step.t).peekable();
    let mut changes: Vec<_> = start
        .server_events
        .iter()
        .enumerate()
        .filter_map(|(index, timed)| match &timed.event {
            Event::ZoneChange { zone, .. } => Some((index, timed.t, zone)),
            _ => None,
        })
        .collect();
    changes.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut zone = &start.character.zone;
    for (index, t, next) in changes {
        let other = match (zone, next) {
            (Zone::Row(from), Zone::Row(to)) => Some(from != to),
            (Zone::Asset(from), Zone::Asset(to)) => Some(from != to),
            _ => None,
        };
        zone = next;
        if other != Some(true) || loading_after(steps, t) {
            continue;
        }
        // The arrival into this zone is the first `arrive zone` at or after its change not taken by an earlier one.
        while zone_arrives.next_if(|&arrive| arrive < t).is_some() {}
        if zone_arrives.next().is_none() {
            findings.push((
                ArrivalKind::Zone,
                format!(
                    "{NO_ARRIVE}: server_events entry {} (zone_change at t = {t}) moves the character to another \
                     zone, but no `arrive` step with what = \"zone\" is at or after it (Q-1994)",
                    index + 1
                ),
            ));
        }
    }
    findings
}

/// Q-2327 (REF-030): whether every mark at or after a zone change at `t` shows the loading window (`state = { loading
/// = … }`), with at least one such mark: the capture never reaches the new zone, so the change needs no `arrive`.
fn loading_after(steps: &[Step], t: f64) -> bool {
    let mut marks = steps
        .iter()
        .filter(|step| step.t >= t)
        .filter_map(|step| match &step.action {
            Action::Mark { state, .. } => Some(state),
            _ => None,
        })
        .peekable();
    marks.peek().is_some() && marks.all(|state| matches!(state, Some(State::Loading(_))))
}

/// REF-017 (Q-2098, Q-2100): whether a pointer step acts at a raw window pixel, naming neither a control nor an entity
/// (a drag at either end; a wheel names only a control). A plain `move` does not act.
fn acts_at_a_pixel(action: &Action) -> bool {
    match action {
        Action::Click { control, entity, .. }
        | Action::Dclick { control, entity, .. }
        | Action::Rclick { control, entity, .. } => control.is_none() && entity.is_none(),
        Action::Drag {
            control,
            target,
            from_entity,
            to_entity,
            ..
        } => (control.is_none() && from_entity.is_none()) || (target.is_none() && to_entity.is_none()),
        Action::Wheel { control, .. } => control.is_none(),
        _ => false,
    }
}

/// Checks a script's steps; a step's pixels are window pixels of the replay's `viewport` (REF-030, REF-020A).
fn validate_steps(steps: &[Step], rate: f64, viewport: [u32; 2]) -> Result<BTreeMap<&str, Mark>> {
    let mut previous = 0.0;
    let mut cause = None;
    // Q-2574: the previous `arrive` step's time; a later one's loading comes after it.
    let mut arrived: Option<f64> = None;
    let mut marks = BTreeMap::new();
    let [width, height] = viewport;
    let point = |x: i32, y: i32| -> Result<()> {
        let inside = |value: i32, size: u32| u32::try_from(value).is_ok_and(|value| value < size);
        if !inside(x, width) || !inside(y, height) {
            return Err(format!("pointer position is outside {width} × {height}").into());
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
            // REF-017 (Q-2098): away from 1024 × 768 the runner acts on a control or an entity where CS placed it.
            if viewport != VIEWPORT && acts_at_a_pixel(&step.action) {
                return Err(format!(
                    "{} step acts at a raw pixel; at a {width} × {height} viewport an acting step names a control \
                     or an entity (REF-017, Q-2098)",
                    action_name(&step.action)
                )
                .into());
            }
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
                    ..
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
                    ..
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
                Action::Wheel {
                    x,
                    y,
                    clicks,
                    control,
                    ..
                } => {
                    target_point(*x, *y, control, &None)?;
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
                Action::Mark {
                    name, kind, state, ..
                } => {
                    identifier(name, "checkpoint name")?;
                    mark_state(*state, *kind)?;
                }
                Action::Arrive {
                    loading: Some(loading),
                    ..
                } => arrive_loading(*loading, step.t, arrived, rate)?,
                _ => {}
            }
            Ok(())
        };
        validate().map_err(|error| format!("steps.toml step {}: {error}", index + 1))?;
        previous = step.t;
        if matches!(step.action, Action::Arrive { .. }) {
            arrived = Some(step.t);
        }
        match &step.action {
            Action::Mark {
                name,
                kind,
                settle,
                state,
            } => {
                let mark = Mark {
                    t: step.t,
                    cause,
                    kind: *kind,
                    settle: *settle,
                    state: mark_state(*state, *kind)?,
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

/// REF-030 (Q-2574): an `arrive` step's `loading` is the recording's first loading frame before the arrival at `t`:
/// a time on the session's clock, before `t` and after the previous `arrive` step's time (`arrived`), whose arrival
/// that loading cannot precede.
fn arrive_loading(loading: f64, t: f64, arrived: Option<f64>, rate: f64) -> Result<()> {
    if tick(loading, rate).is_none() {
        return Err(format!(
            "arrive step loading = {loading} must be finite, nonnegative and within {MAX_TICKS} ticks at {rate} per \
             second (Q-2574)"
        )
        .into());
    }
    if loading >= t {
        return Err(format!(
            "arrive step loading = {loading} must come before the arrival's t = {t}: it is the recording's first \
             loading frame before the arrival (Q-2574)"
        )
        .into());
    }
    if let Some(arrived) = arrived.filter(|&arrived| loading <= arrived) {
        return Err(format!(
            "arrive step loading = {loading} must come after the previous arrive step's t = {arrived}: the loading \
             before an arrival follows the arrival before it (Q-2574)"
        )
        .into());
    }
    Ok(())
}

pub(super) fn action_name(action: &Action) -> &'static str {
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

/// TST-051A item 1 (Q-2539): in a played sequence the frame at time T takes the steps with `t` ≤ T, as a live frame
/// takes the input that is waiting, so a step takes effect from the first frame at or after its time: a step exactly
/// on a frame plays on it, one just after a frame on the next. Captures keep [`input_tick`] (Q-1003).
///
/// Step times are written to the millisecond, so a frame's own time is compared at that precision: a step at most
/// [`STEP_PRECISION`] after a frame belongs to it (8.467 s is the frame at 8.4667 s at 30 per second, not the next).
pub(super) fn played_tick(t: f64, rate: f64) -> Option<u64> {
    let n = t * rate;
    (t >= 0.0 && n < f64::from(MAX_TICKS))
        .then_some((n - STEP_PRECISION * rate - 1e-9).ceil().max(0.0) as u64)
}

/// Half the millisecond step times are written to (TST-051A item 1, Q-2539).
pub(super) const STEP_PRECISION: f64 = 0.0005;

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
                state: mark.state,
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
    // REF-030 (Q-1847): a motion sequence runs from the row's `t` for `settle` seconds; a still is the frame at `t`.
    let end = match checkpoint.kind {
        Kind::Motion => checkpoint.t + checkpoint.settle,
        Kind::Still => checkpoint.t,
    };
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
        // A repeat omitted by the recorder leaves the previous image on screen, so the frame shown at `t` is the
        // last one grabbed at or before it, however long ago a slow-drawing client grabbed it (REF-030, REF-031);
        // the first frame stands in only for a `t` before any.
        let index = frames.partition_point(|frame| frame.t <= end + 1e-6);
        let shown = index
            .checked_sub(1)
            .and_then(|index| frames.get(index))
            .or_else(|| frames.first());
        if let Some(frame) = shown {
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
    /// `start` is set for the root and for a table under a `start` key: the tables a start's fields can sit in.
    fn strip_notes(value: &mut toml::Value, start: bool) {
        match value {
            toml::Value::Table(table) => {
                // Q-1965, Q-1966 (REF-020A), Q-2002 (REF-035): a start's `nation_tax_notes`, `castle_tax_notes` and
                // `quests_held_notes` are the notes the start must give with those keys, so they are read, not dropped.
                table.retain(|key, _| !comment_key(key) || (start && START_NOTES.contains(&key)));
                for (key, field) in table.iter_mut() {
                    // Q-1905 (REF-020A): a start's `[server]` table is read whole: its keys are server profile keys,
                    // and its `server_notes` is the note the start must give with them.
                    if start && key == "server" && field.is_table() {
                        continue;
                    }
                    strip_notes(field, key == "start");
                }
            }
            toml::Value::Array(values) => values.iter_mut().for_each(|value| strip_notes(value, false)),
            _ => {}
        }
    }
    let mut value: toml::Value = toml::from_slice(bytes)?;
    strip_notes(&mut value, true);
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
        assert_eq!(manifest.checkpoint[0].name, "text");
        assert_eq!(
            manifest.checkpoint[0].align.event,
            cs_engine::capture::front::Event::Action
        );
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

    /// Q-1979: a session `capture.toml` with `[[mask]]`, `vary`, `log_text`, a start's `compare`, or a checkpoint or
    /// frame entry's `mask` is refused, the error naming the key; the same file without it loads.
    #[test]
    fn q1979_session_manifest_refuses_old_mask_keys() {
        let frame = "\n[[frames]]\nfile = 'frames/frame-00001.png'\nmilestone = 'M6'\n";
        assert!(parse_toml::<Manifest>(format!("{SHAPE}{frame}").as_bytes()).is_ok());
        for (key, manifest) in [
            (
                "mask",
                format!("{SHAPE}\n[[mask]]\nrect = [0, 0, 1, 1]\nreason = 'old'\n"),
            ),
            (
                "vary",
                SHAPE.replacen("\nkind =", "\nvary = { runs = 4, why = 'clouds' }\nkind =", 1),
            ),
            (
                "log_text",
                SHAPE.replacen("\nkind =", "\nlog_text = 'scored'\nkind =", 1),
            ),
            (
                "compare",
                SHAPE.replacen("\ntime_of_day =", "\ncompare = 'ui'\ntime_of_day =", 1),
            ),
            (
                "mask",
                SHAPE.replacen("\nname = \"text\"", "\nname = \"text\"\nmask = [[1, 1, 1, 1]]", 1),
            ),
            ("mask", format!("{SHAPE}{frame}mask = [[0, 0, 1, 1]]\n")),
        ] {
            assert_ne!(manifest, SHAPE, "{key}");
            let error = parse_toml::<Manifest>(manifest.as_bytes())
                .err()
                .unwrap_or_else(|| panic!("`{key}` must be refused"))
                .to_string();
            assert!(error.contains(&format!("unknown field `{key}`")), "{error}");
        }
    }

    /// REF-030 (Q-1847): a still is sampled at its row's `t`, the captured frame; its `settle` records how long
    /// the state had been at rest before that frame and adds no delay to its reference frame.
    // REF-030, REF-031 (Q-1847): a still compares the image on screen at its row's `t`. A client drawing slower than
    // the grab leaves a gap the recorder does not fill, and the frame grabbed before the gap is still on screen at
    // `t`, even when the next one, grabbed after the state changed, is nearer in time.
    #[test]
    fn q1847_still_takes_the_frame_on_screen_at_its_t_across_a_slow_draw_gap() {
        let frames: Vec<_> = [125.0, 126.0, 129.0]
            .map(|t| Frame {
                file: format!("frames/frame-{t:05}.png"),
                t,
            })
            .into();
        let mut checkpoint = Checkpoint {
            name: "slow".into(),
            t: 128.0,
            kind: Kind::Still,
            settle: 2.7,
            draw_rate: 1.11,
            cause: None,
            image: None,
            state: None,
        };
        assert_eq!(
            reference_frames(&frames, &checkpoint).unwrap()[0].file,
            "frames/frame-00126.png"
        );
        checkpoint.t = 129.0;
        assert_eq!(
            reference_frames(&frames, &checkpoint).unwrap()[0].file,
            "frames/frame-00129.png"
        );
        checkpoint.t = 100.0;
        assert_eq!(
            reference_frames(&frames, &checkpoint).unwrap()[0].file,
            "frames/frame-00125.png"
        );
    }

    #[test]
    fn q1847_still_with_settle_takes_its_reference_frame_at_its_t() {
        let manifest: Manifest = parse_toml(SHAPE.as_bytes()).unwrap();
        let frames: Vec<_> = [13.0, 14.0, 15.0]
            .map(|t| Frame {
                file: format!("frames/frame-{t:05}.png"),
                t,
            })
            .into();
        let recording = Recording {
            manifest,
            folder: PathBuf::new(),
            steps: vec![],
            checkpoints: vec![],
            frames,
            traffic: vec![],
            warnings: vec![],
            shared: false,
            arrivals: vec![],
            chase_stop: None,
            played: false,
        };
        // The still's row is at 14 s, at rest for the second before.
        let checkpoint = Checkpoint {
            name: "rest".into(),
            t: 14.0,
            kind: Kind::Still,
            settle: 1.0,
            draw_rate: 1.0,
            cause: None,
            image: None,
            state: None,
        };
        let reference = reference_frames(&recording.frames, &checkpoint).unwrap();
        assert_eq!(
            reference
                .iter()
                .map(|frame| frame.file.as_str())
                .collect::<Vec<_>>(),
            ["frames/frame-00014.png"]
        );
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
        let mark = validate_steps(&decoded.steps, 30.0, VIEWPORT).unwrap()["screen"];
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
                assert!(
                    validate_steps(&decoded.steps, 30.0, VIEWPORT).is_err(),
                    "accepted {input}"
                );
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

    /// TST-050: a played sequence reads its rate and `tail` from `steps.toml`, and its character is no GM.
    #[test]
    fn tst_050_a_played_sequence_reads_its_tail_and_refuses_a_gm() {
        let folder = tempfile::tempdir().unwrap();
        let character = Q1726_CHARACTER.replace("first_session = true\n", "");
        let write = |gm: &str| {
            std::fs::write(
                folder.path().join("start.toml"),
                format!("[character]\n{}", character.replace("gm = true", gm)),
            )
            .unwrap();
        };
        std::fs::write(
            folder.path().join("steps.toml"),
            "[session]\nrate = 30\ntail = 2.5\n[[step]]\nt = 0.5\naction = 'key'\nname = 'R'\n",
        )
        .unwrap();
        write("gm = false");
        let (recording, tail) = Recording::read_sequence(folder.path(), "warrior-rr".into()).unwrap();
        assert_eq!(tail, Some(2.5));
        assert_eq!(recording.steps.len(), 1);
        write("gm = true");
        let error = Recording::read_sequence(folder.path(), "warrior-rr".into())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("no GM"), "{error}");
    }

    /// REF-020A (Q-2349): in a played start the placement `target` starts selected when it leaves `selected` out;
    /// `selected = false` keeps it unselected, a second selected placement is refused, and an `object` placement
    /// takes no `selected` (nor its default).
    #[test]
    fn ref_020a_a_played_start_selects_its_target_placement() {
        let folder = tempfile::tempdir().unwrap();
        let character = Q1726_CHARACTER
            .replace("first_session = true\n", "")
            .replace("gm = true", "gm = false");
        std::fs::write(
            folder.path().join("steps.toml"),
            "[session]\nrate = 30\n[[step]]\nt = 0.5\naction = 'key'\nname = 'R'\n",
        )
        .unwrap();
        let read = |placements: &str| {
            std::fs::write(
                folder.path().join("start.toml"),
                format!("{placements}\n[character]\n{character}"),
            )
            .unwrap();
            Recording::read_sequence(folder.path(), "warrior-rr".into()).map(|(recording, _)| {
                recording
                    .manifest
                    .session
                    .start
                    .placements
                    .iter()
                    .map(|placement| (placement.id.clone(), placement.selected()))
                    .collect::<Vec<_>>()
            })
        };
        let monster = |id: &str, extra: &str| {
            format!("[[placements]]\nid = '{id}'\nkind = 'monster'\ntemplate = 2\nahead = 1\n{extra}")
        };
        assert_eq!(
            read(&format!("{}{}", monster("target", ""), monster("other", ""))).unwrap(),
            [("target".to_owned(), true), ("other".to_owned(), false)]
        );
        assert_eq!(
            read(&monster("target", "selected = false\n")).unwrap(),
            [("target".to_owned(), false)]
        );
        assert_eq!(
            read(&format!(
                "{}{}",
                monster("target", "selected = false\n"),
                monster("other", "selected = true\n")
            ))
            .unwrap(),
            [("target".to_owned(), false), ("other".to_owned(), true)]
        );
        let error = read(&format!(
            "{}{}",
            monster("target", ""),
            monster("other", "selected = true\n")
        ))
        .err()
        .unwrap()
        .to_string();
        assert!(
            error.contains("placements target, other: at most one placement is selected (REF-020A, Q-2349)"),
            "{error}"
        );
        // An object placement named `target` keeps no selection; given `selected`, it is refused.
        let object = "[[placements]]\nid = 'target'\nkind = 'object'\nservice = 'warp'\n";
        assert_eq!(read(object).unwrap(), [("target".to_owned(), false)]);
        let error = read(&format!("{object}selected = true\n"))
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("object placement \"target\": selected is not an object placement key"),
            "{error}"
        );
    }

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
                "{prefix}\nstorage_gold = 77\nstorage = [[3, 1001, 1]]\n{}\n{Q1726_CHARACTER}{}\nrole = 'chief'\ntype = 2\npoints = 1500\ncloak = 'none'\n",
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
            let start = format!("[session.start]\n[session.start.character]\n{Q1726_CHARACTER}");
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

    /// Reads a one-image setup (REF-020A) recorded at `viewport` whose `steps.toml` is `steps`.
    fn ref_020a_setup_at(viewport: &str, steps: &str) -> Result<Recording> {
        let folder = tempfile::tempdir().unwrap();
        let start = format!("[session.start]\n[session.start.character]\n{Q1726_CHARACTER}");
        std::fs::write(folder.path().join("start.toml"), start).unwrap();
        std::fs::write(folder.path().join("steps.toml"), steps).unwrap();
        let capture: Capture =
            toml::from_str(&format!("kind = 'screenshot'\nviewport = {viewport}")).unwrap();
        Recording::read_sidecars(
            folder.path(),
            capture,
            "setup".into(),
            Some("image.png".into()),
            vec![],
        )
    }

    const REF_020A_MARK: &str = "[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\n";

    /// REF-020A, REF-017: a capture with `start.toml` and `steps.toml` recorded at another viewport than 1024 × 768
    /// replays at its own viewport; only REF-030's play sessions are held to 1024 × 768.
    #[test]
    fn ref_020a_setup_replays_at_its_own_viewport() {
        let wide = ref_020a_setup_at("{ width = 1920, height = 1080 }", REF_020A_MARK).unwrap();
        assert_eq!(wide.manifest.viewport(), [1920, 1080]);
        let standard = ref_020a_setup_at("{ width = 1024, height = 768 }", REF_020A_MARK).unwrap();
        assert_eq!(standard.manifest.viewport(), VIEWPORT);
    }

    /// REF-020A: a setup's step pixels are window pixels of the capture's own viewport (a plain `move` at a larger
    /// one, REF-017).
    #[test]
    fn ref_020a_setup_step_pixels_are_within_its_own_viewport() {
        let steps =
            |x: u32, y: u32| format!("[[step]]\nt = 1.0\naction = 'move'\nx = {x}\ny = {y}\n{REF_020A_MARK}");
        let wide = "{ width = 1920, height = 1080 }";
        ref_020a_setup_at(wide, &steps(1919, 1079)).unwrap();
        for (x, y) in [(1920, 500), (500, 1080)] {
            let error = ref_020a_setup_at(wide, &steps(x, y)).err().unwrap().to_string();
            assert!(
                error.contains("pointer position is outside 1920 × 1080"),
                "{error}"
            );
        }
        let standard = "{ width = 1024, height = 768 }";
        let error = ref_020a_setup_at(standard, &steps(1500, 900))
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("pointer position is outside 1024 × 768"),
            "{error}"
        );
    }

    /// REF-017 (Q-2098): at a viewport other than 1024 × 768 a step that acts at a pointer position names a control or
    /// an entity, and one naming neither is refused as a setup error naming the step; a plain `move` keeps its recorded
    /// pixel. At 1024 × 768 raw pixels are replayed as before.
    #[test]
    fn ref_017_acting_steps_at_another_viewport_name_a_control_or_an_entity() {
        let steps = |step: &str| format!("[[step]]\nt = 1.0\n{step}\n{REF_020A_MARK}");
        let (wide, standard) = (
            "{ width = 1920, height = 1080 }",
            "{ width = 1024, height = 768 }",
        );
        for (action, step) in [
            ("click", "action = 'click'\nx = 10\ny = 10"),
            ("dclick", "action = 'dclick'\nx = 10\ny = 10"),
            ("rclick", "action = 'rclick'\nx = 10\ny = 10"),
            ("drag", "action = 'drag'\nx1 = 1\ny1 = 1\nx2 = 5\ny2 = 5"),
            (
                "drag",
                "action = 'drag'\nx1 = 1\ny1 = 1\nx2 = 5\ny2 = 5\ncontrol = 'bag.slot_00'",
            ),
            (
                "drag",
                "action = 'drag'\nx1 = 1\ny1 = 1\nx2 = 5\ny2 = 5\ntarget = 'bag.slot_01'",
            ),
            ("wheel", "action = 'wheel'\nx = 10\ny = 10\nclicks = 1"),
        ] {
            let error = ref_020a_setup_at(wide, &steps(step)).err().unwrap().to_string();
            assert_eq!(
                error,
                format!(
                    "steps.toml step 1: {action} step acts at a raw pixel; at a 1920 × 1080 viewport an acting \
                     step names a control or an entity (REF-017, Q-2098)"
                ),
                "{step}"
            );
            ref_020a_setup_at(standard, &steps(step)).unwrap();
        }
        for step in [
            "action = 'click'\nx = 0\ny = 0\ncontrol = 'task_bar.btn_00'",
            "action = 'rclick'\nx = 0\ny = 0\ncontrol = 'bag.slot_00'",
            "action = 'drag'\nx1 = 0\ny1 = 0\nx2 = 0\ny2 = 0\ncontrol = 'bag.slot_00'\ntarget = 'bag.slot_01'",
            "action = 'move'\nx = 1500\ny = 900",
            "action = 'wheel'\nx = 0\ny = 0\nclicks = 1\ncontrol = 'task_bar.btn_00'",
            "action = 'key'\nname = 'w'",
            "action = 'type'\ntext = 'synthetic'",
        ] {
            ref_020a_setup_at(wide, &steps(step)).unwrap_or_else(|error| panic!("{step}: {error}"));
        }
    }

    /// REF-030: a play session (`session/<id>/`, `kind = "session"`) is recorded at 1024 × 768 and refuses any other
    /// viewport, whatever an ordinary capture's setup may use.
    #[test]
    fn ref_030_session_viewport_must_be_1024_by_768() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        std::fs::write(
            dir.join("steps.toml"),
            "[[step]]\nt = 0.2\naction = 'mark'\nname = 'sample'\nkind = 'still'\nsettle = 0.1\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nsample,0.2,4,still,0.1,20\n",
        )
        .unwrap();
        let capture = |viewport: &str| {
            format!(
                "id = \"session/synthetic\"\nkind = \"session\"\n{viewport}\n[session]\nrate = 20\n\
                 steps = \"steps.toml\"\nvideo = \"frames/frame-%05d.png\"\n[session.start]\n\
                 character = {{ race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }}\n"
            )
        };
        for viewport in ["", "viewport = { width = 1024, height = 768 }"] {
            std::fs::write(dir.join("capture.toml"), capture(viewport)).unwrap();
            let recording = Recording::read(dir, true).unwrap();
            assert_eq!(recording.manifest.viewport(), VIEWPORT, "{viewport}");
        }
        for viewport in [
            "viewport = { width = 1920, height = 1080 }",
            "viewport = { width = 1024, height = 769 }",
        ] {
            std::fs::write(dir.join("capture.toml"), capture(viewport)).unwrap();
            let error = Recording::read(dir, true).err().unwrap().to_string();
            assert!(
                error.contains("session viewport must be 1024 × 768"),
                "{viewport}: {error}"
            );
        }
    }

    /// Reads a one-image setup (REF-020A) whose `steps.toml` is `steps`: its checkpoints, or the setup error.
    fn q1920_setup(steps: &str) -> Result<Vec<Checkpoint>> {
        let folder = tempfile::tempdir().unwrap();
        let start = format!("[session.start]\n[session.start.character]\n{Q1726_CHARACTER}");
        std::fs::write(folder.path().join("start.toml"), start).unwrap();
        std::fs::write(folder.path().join("steps.toml"), steps).unwrap();
        let capture: Capture =
            toml::from_str("kind = 'screenshot'\nviewport = { width = 1024, height = 768 }").unwrap();
        Recording::read_sidecars(
            folder.path(),
            capture,
            "setup".into(),
            Some("image.png".into()),
            vec![],
        )
        .map(|recording| recording.checkpoints)
    }

    fn q1920_mark(state: &str) -> String {
        format!(
            "[[step]]\nt = 40.25\naction = 'mark'\nname = 'image'\nkind = 'still'\nsettle = 0.0\nstate = {state}\n"
        )
    }

    /// REF-014 (Q-1920): a session mark may carry `state = { loading = { phase, percent } }` or the `world_data` form
    /// `{ phase = "world_data", page, count }` (GST-153); its checkpoint is a still held at that state, and the report
    /// gives the state with the step.
    #[test]
    fn q1920_session_mark_holds_a_loading_state_in_both_forms() {
        use cs_engine::loading::LoadingPhase;

        let progress = q1920_setup(&q1920_mark("{ loading = { phase = 'objects', percent = 56 } }")).unwrap();
        let [checkpoint] = &progress[..] else {
            panic!("one checkpoint")
        };
        assert_eq!((checkpoint.kind, checkpoint.t), (Kind::Still, 40.25));
        let state = checkpoint.state.expect("held state");
        assert_eq!(
            (state.phase, state.percent, state.page, state.count),
            (LoadingPhase::Objects, Some(56), None, None)
        );
        let world_data = q1920_setup(&q1920_mark(
            "{ loading = { phase = 'world_data', page = 2, count = 21 } }",
        ))
        .unwrap();
        let state = world_data[0].state.expect("held state");
        assert_eq!(
            (state.phase, state.percent, state.page, state.count),
            (LoadingPhase::WorldData, None, Some(2), Some(21))
        );
        // A mark without `state` holds nothing.
        let plain = q1920_setup("[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\n").unwrap();
        assert!(plain[0].state.is_none());
        let decoded: Script =
            toml::from_str(&q1920_mark("{ loading = { phase = 'objects', percent = 56 } }")).unwrap();
        assert_eq!(
            serde_json::to_value(&decoded.steps[0].action).unwrap()["state"],
            serde_json::json!({ "loading": { "phase": "objects", "percent": 56 } })
        );
    }

    /// REF-014 (Q-1920): a session mark holds only `loading` (the front-end states `splash`, `create_slide` and `intro`
    /// are setup errors naming the field), a valid GST-153 state (a percent for a progress phase, a page and count
    /// for `world_data`), and only on a still.
    #[test]
    fn q1920_session_mark_refuses_front_end_states_and_invalid_loading() {
        for (state, kind) in [
            ("{ splash = { group = 1, opacity = 0.5 } }", "splash"),
            ("{ create_slide = { lead_x = 10 } }", "create_slide"),
            ("{ intro = { chars = 4 } }", "intro"),
        ] {
            let error = q1920_setup(&q1920_mark(state)).err().unwrap().to_string();
            assert!(
                error.starts_with("steps.toml step 1: ")
                    && error.contains("mark `state` may hold only `loading`")
                    && error.contains(&format!("`{kind}`")),
                "{error}"
            );
        }
        for state in [
            "{ loading = { phase = 'objects', page = 1, count = 5 } }",
            "{ loading = { phase = 'objects', percent = 56, page = 1 } }",
            "{ loading = { phase = 'objects' } }",
            "{ loading = { phase = 'objects', percent = 101 } }",
            "{ loading = { phase = 'world_data', percent = 56 } }",
            "{ loading = { phase = 'world_data', page = 0, count = 5 } }",
            "{ loading = { phase = 'world_data', page = 1, count = 0 } }",
            "{ loading = { phase = 'world_data', page = 1 } }",
        ] {
            let error = q1920_setup(&q1920_mark(state)).err().unwrap().to_string();
            assert!(
                error.starts_with("steps.toml step 1: mark `state`: loading state needs"),
                "{state}: {error}"
            );
        }
        for state in [
            "{ loading = { phase = 'unknown', percent = 5 } }",
            "{ loading = { phase = 'objects', percent = 5, extra = 1 } }",
            "{ loading = { phase = 'objects', percent = 5 }, intro = { chars = 1 } }",
        ] {
            assert!(q1920_setup(&q1920_mark(state)).is_err(), "accepted {state}");
        }
        let motion = q1920_setup(
            "[[step]]\nt = 1.0\naction = 'mark'\nname = 'image'\nkind = 'motion'\n\
             state = { loading = { phase = 'objects', percent = 56 } }\n",
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            motion.contains("mark `state` holds one frame: its kind must be `still`"),
            "{motion}"
        );
        // A recorded session's checkpoint row may not make a held mark a motion either.
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        std::fs::write(
            dir.join("capture.toml"),
            "id = 'synthetic'\nkind = 'session'\n[session]\nrate = 20\nsteps = 'steps.toml'\n\
             video = 'frames/frame-%05d.png'\n[session.start]\n\
             character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("steps.toml"),
            "[[step]]\nt = 0.2\naction = 'mark'\nname = 'sample'\n\
             state = { loading = { phase = 'objects', percent = 56 } }\n",
        )
        .unwrap();
        for (row, expected) in [
            (
                "sample,0.2,4,motion,0.1,20",
                Some("mark \"sample\" holds a loading state"),
            ),
            ("sample,0.2,4,still,0,20", None),
        ] {
            std::fs::write(
                dir.join("checkpoints.csv"),
                format!("name,t,frame,kind,settle,draw_rate\n{row}\n"),
            )
            .unwrap();
            match (Recording::read(dir, true), expected) {
                (Err(error), Some(expected)) => assert!(error.to_string().contains(expected), "{error}"),
                (Ok(recording), None) => assert!(recording.checkpoints[0].state.is_some()),
                (Err(error), None) => panic!("{error}"),
                (Ok(_), Some(expected)) => panic!("accepted a motion row: {expected}"),
            }
        }
    }

    /// REF-034 (Q-1771): a session's or a setup's `capture.toml` may list the registry windows all its frames show;
    /// the list is optional and an empty name is refused.
    #[test]
    fn q1771_session_and_setup_manifests_carry_the_windows_list() {
        let manifest: Manifest = parse_toml(SHAPE.as_bytes()).unwrap();
        assert_eq!(manifest.windows, None);
        let listed = format!("windows = ['panel', 'bag']\n{SHAPE}");
        let manifest: Manifest = parse_toml(listed.as_bytes()).unwrap();
        assert_eq!(manifest.windows, Some(vec!["panel".into(), "bag".into()]));

        let setup = |windows: &str| {
            let folder = tempfile::tempdir().unwrap();
            let start = format!("[session.start]\n[session.start.character]\n{Q1726_CHARACTER}");
            std::fs::write(folder.path().join("start.toml"), start).unwrap();
            std::fs::write(
                folder.path().join("steps.toml"),
                "[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\n",
            )
            .unwrap();
            let capture: Capture = toml::from_str(&format!(
                "{windows}\nkind = 'screenshot'\nviewport = {{ width = 1024, height = 768 }}"
            ))
            .unwrap();
            Recording::read_sidecars(
                folder.path(),
                capture,
                "setup".into(),
                Some("image.png".into()),
                vec![],
            )
            .map(|recording| recording.manifest.windows)
        };
        assert_eq!(setup("").unwrap(), None);
        assert_eq!(setup("windows = ['panel']").unwrap(), Some(vec!["panel".into()]));
        let error = setup("windows = ['panel', ' ']").unwrap_err().to_string();
        assert!(error.contains("windows"), "{error}");
    }

    /// Q-2035: a session's or a setup's `capture.toml` may give per-category tolerances (`tolerance.regions`); an
    /// override without a reason is refused, naming it. Q-2044: a key that is not a world category is a window
    /// region's name, which the run checks against the window registry; a blank one is refused here.
    #[test]
    fn q2035_session_and_setup_manifests_carry_region_tolerances() {
        let regions =
            "tolerance = { regions = { object = { within = 0.968, reason = 'sway, two recordings' } } }";
        let manifest: Manifest = parse_toml(format!("{regions}\n{SHAPE}").as_bytes()).unwrap();
        let object = manifest.tolerance.unwrap().region("object").unwrap();
        assert_eq!((object.channel, object.within, object.mean), (8, 0.968, 2.0));

        let setup = |tolerance: &str| {
            let folder = tempfile::tempdir().unwrap();
            let start = format!("[session.start]\n[session.start.character]\n{Q1726_CHARACTER}");
            std::fs::write(folder.path().join("start.toml"), start).unwrap();
            std::fs::write(
                folder.path().join("steps.toml"),
                "[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\n",
            )
            .unwrap();
            let capture: Capture = toml::from_str(&format!(
                "{tolerance}\nkind = 'screenshot'\nviewport = {{ width = 1024, height = 768 }}"
            ))
            .unwrap();
            Recording::read_sidecars(
                folder.path(),
                capture,
                "setup".into(),
                Some("image.png".into()),
                vec![],
            )
            .map(|recording| recording.manifest.tolerance)
        };
        let tolerance = setup(regions).unwrap().unwrap();
        assert_eq!(tolerance.region("object").unwrap().within, 0.968);
        let window = "tolerance = { regions = { chat = { within = 0.9, reason = 'triage' } } }";
        let tolerance = setup(window).unwrap().unwrap();
        assert_eq!(tolerance.region("chat").unwrap().within, 0.9);
        for (tolerance, expected) in [
            (
                "tolerance = { regions = { '' = { within = 0.9, reason = 'x' } } }",
                "unknown category or window ``",
            ),
            (
                "tolerance = { regions = { chat = { reason = 'x' } } }",
                "tolerance.regions.chat must set channel, within or mean",
            ),
            (
                "tolerance = { regions = { object = { within = 0.9, reason = '' } } }",
                "tolerance.regions.object.reason",
            ),
            (
                "tolerance = { regions = { object = { mean = 300, reason = 'x' } } }",
                "tolerance.regions.object.mean",
            ),
        ] {
            let error = setup(tolerance).unwrap_err().to_string();
            assert!(error.contains(expected), "{tolerance}: {error}");
        }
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
        let error = validate_steps(&steps, 60.0, VIEWPORT).err().unwrap().to_string();
        assert_eq!(
            error,
            "steps.toml step 3: click step at t = 1.25 comes before step 2's t = 2; steps must be in time order"
        );
        let Script { steps, .. } = parse_toml(script.replace("t = 0.5", "t = -0.5").as_bytes()).unwrap();
        let error = validate_steps(&steps, 60.0, VIEWPORT).err().unwrap().to_string();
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
            // Q-1979: steps.toml no longer carries masks.
            (
                "[[mask]]\nrect = [0, 0, 1, 1]\nreason = 'test'\n[[step]]\nt = 0\naction = 'wait'\n",
                "unknown field `mask`",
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
            state: None,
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

    /// REF-030 (Q-1903): `menu = "server"` is accepted on an `rclick` whose `entity` names an npc placement, and kept
    /// in the step's report record; it is refused on a `dclick` or `drag` (a `click` takes it too, Q-1931), with any
    /// other value, without an `entity`, with a `control` and with an `entity` naming a monster or a player, each
    /// with a message naming `menu`.
    #[test]
    fn q1903_menu_server_is_accepted_only_on_an_rclick_naming_an_npc_placement() {
        let placements: Vec<Placement> = [
            ("sage", PlacementKind::Npc),
            ("wolf", PlacementKind::Monster),
            ("ally", PlacementKind::Player),
        ]
        .into_iter()
        .map(|(id, kind)| Placement {
            id: id.into(),
            kind,
            ..Placement::default()
        })
        .collect();
        let check = |action: &str| -> Result<Vec<Step>> {
            let script: Script = toml::from_str(&format!("[[step]]\nt = 1\n{action}\n"))?;
            validate_steps(&script.steps, 30.0, VIEWPORT)?;
            validate_entities(&script.steps, &placements)?;
            Ok(script.steps)
        };
        let steps = check("action = 'rclick'\nx = 1\ny = 2\nentity = 'sage'\nmenu = 'server'").unwrap();
        assert_eq!(steps[0].action.server_menu(), Some("sage"));
        assert_eq!(
            serde_json::to_value(&steps[0].action).unwrap()["menu"],
            serde_json::json!("server")
        );
        let plain = check("action = 'rclick'\nx = 1\ny = 2\nentity = 'sage'").unwrap();
        assert_eq!(plain[0].action.server_menu(), None);
        for (action, expected) in [
            (
                "action = 'dclick'\nx = 1\ny = 2\nentity = 'sage'\nmenu = 'server'",
                "unknown field `menu`",
            ),
            (
                "action = 'drag'\nx1 = 0\ny1 = 0\nx2 = 1\ny2 = 1\nfrom_entity = 'sage'\nmenu = 'server'",
                "unknown field `menu`",
            ),
            (
                "action = 'rclick'\nx = 1\ny = 2\nentity = 'sage'\nmenu = 'client'",
                "unknown variant `client`, expected `server`",
            ),
            (
                "action = 'rclick'\nx = 1\ny = 2\nmenu = 'server'",
                "menu = \"server\" needs an `entity` naming an npc placement",
            ),
            (
                "action = 'rclick'\nx = 1\ny = 2\ncontrol = 'hud.ok'\nmenu = 'server'",
                "menu = \"server\" needs an `entity` naming an npc placement",
            ),
            (
                "action = 'rclick'\nx = 1\ny = 2\ncontrol = 'hud.ok'\nentity = 'sage'\nmenu = 'server'",
                "pointer target must choose either control or entity",
            ),
            (
                "action = 'rclick'\nx = 1\ny = 2\nentity = 'wolf'\nmenu = 'server'",
                "names placement \"wolf\", which is not an npc placement",
            ),
            (
                "action = 'rclick'\nx = 1\ny = 2\nentity = 'ally'\nmenu = 'server'",
                "names placement \"ally\", which is not an npc placement",
            ),
        ] {
            let error = check(action)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(error.contains(expected), "{action}: {error:?}");
        }
    }

    /// REF-030 (Q-1931): `menu = "server"` is accepted on a `click` whose `entity` names an npc placement, as on an
    /// `rclick`, and kept in the step's report record; a `click` without it names no menu, and the `click` is
    /// refused with it without an `entity`, with a `control` or with an `entity` naming a monster or a player.
    #[test]
    fn q1931_menu_server_is_accepted_on_a_click_naming_an_npc_placement() {
        let placements: Vec<Placement> = [
            ("sage", PlacementKind::Npc),
            ("wolf", PlacementKind::Monster),
            ("ally", PlacementKind::Player),
        ]
        .into_iter()
        .map(|(id, kind)| Placement {
            id: id.into(),
            kind,
            ..Placement::default()
        })
        .collect();
        let check = |action: &str| -> Result<Vec<Step>> {
            let script: Script = toml::from_str(&format!("[[step]]\nt = 1\n{action}\n"))?;
            validate_steps(&script.steps, 30.0, VIEWPORT)?;
            validate_entities(&script.steps, &placements)?;
            Ok(script.steps)
        };
        let steps = check("action = 'click'\nx = 1\ny = 2\nentity = 'sage'\nmenu = 'server'").unwrap();
        assert_eq!(steps[0].action.server_menu(), Some("sage"));
        let record = serde_json::to_value(&steps[0].action).unwrap();
        assert_eq!(
            (&record["action"], &record["menu"]),
            (&serde_json::json!("click"), &serde_json::json!("server"))
        );
        let plain = check("action = 'click'\nx = 1\ny = 2\nentity = 'sage'").unwrap();
        assert_eq!(plain[0].action.server_menu(), None);
        assert!(
            serde_json::to_value(&plain[0].action)
                .unwrap()
                .get("menu")
                .is_none()
        );
        for (action, expected) in [
            (
                "action = 'click'\nx = 1\ny = 2\nentity = 'sage'\nmenu = 'client'",
                "unknown variant `client`, expected `server`",
            ),
            (
                "action = 'click'\nx = 1\ny = 2\nmenu = 'server'",
                "menu = \"server\" needs an `entity` naming an npc placement",
            ),
            (
                "action = 'click'\nx = 1\ny = 2\ncontrol = 'hud.ok'\nmenu = 'server'",
                "menu = \"server\" needs an `entity` naming an npc placement",
            ),
            (
                "action = 'click'\nx = 1\ny = 2\nentity = 'wolf'\nmenu = 'server'",
                "names placement \"wolf\", which is not an npc placement",
            ),
            (
                "action = 'click'\nx = 1\ny = 2\nentity = 'ally'\nmenu = 'server'",
                "names placement \"ally\", which is not an npc placement",
            ),
        ] {
            let error = check(action)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(error.contains(expected), "{action}: {error:?}");
        }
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
                Action::Arrive { what, .. } => Some((step.t, what.name())),
                _ => None,
            })
            .collect();
        assert_eq!(what, [(5.0, "world"), (8.0, "zone")]);
        assert_eq!(action_name(&decoded.steps[1].action), "arrive");
        let marks = validate_steps(&decoded.steps, 20.0, VIEWPORT).unwrap();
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

    /// REF-030 (Q-2574): an `arrive` step may carry `loading`, the recording's first loading frame before it; the
    /// step loads with it, and keeps it when serialized for the report. Any other action refuses the key, and a
    /// `loading` that is not a time before the arrival, or not after the previous arrival, is refused by name.
    #[test]
    fn q2574_arrive_loading_loads_and_is_refused_off_arrive_or_out_of_order() {
        let script = "[[step]]\nt = 2.0\naction = 'key'\nname = 'Return'\n\
            [[step]]\nt = 2.0\naction = 'mark'\nname = 'entry'\nkind = 'motion'\nsettle = 11.0\n\
            [[step]]\nt = 11.6\naction = 'arrive'\nwhat = 'world'\nloading = 6.2\n\
            [[step]]\nt = 20.0\naction = 'arrive'\nwhat = 'zone'\nloading = 17.5\n\
            [[step]]\nt = 30.0\naction = 'arrive'\nwhat = 'zone'\n";
        let decoded: Script = parse_toml(script.as_bytes()).unwrap();
        let loading: Vec<_> = decoded
            .steps
            .iter()
            .filter_map(|step| match step.action {
                Action::Arrive { what, loading } => Some((step.t, what.name(), loading)),
                _ => None,
            })
            .collect();
        assert_eq!(
            loading,
            [
                (11.6, "world", Some(6.2)),
                (20.0, "zone", Some(17.5)),
                (30.0, "zone", None)
            ]
        );
        validate_steps(&decoded.steps, 20.0, VIEWPORT).unwrap();
        let json = |index: usize| serde_json::to_value(&decoded.steps[index].action).unwrap();
        assert_eq!(
            json(2),
            serde_json::json!({ "action": "arrive", "what": "world", "loading": 6.2 })
        );
        assert_eq!(json(4), serde_json::json!({ "action": "arrive", "what": "zone" }));

        // Only an `arrive` step takes `loading`.
        for step in [
            "action = 'key'\nname = 'Return'",
            "action = 'mark'\nname = 'm'",
            "action = 'wait'",
            "action = 'click'\nx = 1\ny = 1",
        ] {
            let error = parse_toml::<Script>(format!("[[step]]\nt = 5\n{step}\nloading = 4.0\n").as_bytes())
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains("unknown field `loading`"), "{step}: {error}");
        }
        assert!(
            parse_toml::<Script>(b"[[step]]\nt = 5\naction = 'arrive'\nwhat = 'world'\nloading = 'early'\n")
                .is_err()
        );

        // A `loading` that is no time before the arrival, or not after the previous arrival, is refused.
        let refused = |steps: &str| {
            let decoded: Script = parse_toml(steps.as_bytes()).unwrap();
            validate_steps(&decoded.steps, 20.0, VIEWPORT)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default()
        };
        let arrive = |t: f64, loading: &str| {
            format!("[[step]]\nt = {t}\naction = 'arrive'\nwhat = 'world'\nloading = {loading}\n")
        };
        for (steps, expected) in [
            (
                arrive(5.0, "5.0"),
                "steps.toml step 1: arrive step loading = 5 must come before the arrival's t = 5",
            ),
            (arrive(5.0, "6.0"), "must come before the arrival's t = 5"),
            (
                arrive(5.0, "-0.5"),
                "arrive step loading = -0.5 must be finite, nonnegative",
            ),
            (arrive(5.0, "nan"), "must be finite, nonnegative"),
            (arrive(5.0, "inf"), "must be finite, nonnegative"),
            (
                format!("{}{}", arrive(5.0, "1.0"), arrive(9.0, "5.0")),
                "steps.toml step 2: arrive step loading = 5 must come after the previous arrive step's t = 5",
            ),
            (
                format!("{}{}", arrive(5.0, "1.0"), arrive(9.0, "3.0")),
                "must come after the previous arrive step's t = 5",
            ),
        ] {
            let error = refused(&steps);
            assert!(error.contains(expected), "{steps}: {error:?}");
        }
        // At the session start, and just after the previous arrival, are times before the arrival.
        for steps in [
            arrive(5.0, "0.0"),
            format!("{}{}", arrive(5.0, "1.0"), arrive(9.0, "5.05")),
        ] {
            assert_eq!(refused(&steps), "", "{steps}");
        }
    }

    /// Q-1994: a start (`[session.start]` keys) and a script of a shared-setup capture (Q-1996), checked for their
    /// `arrive` steps.
    fn q1994_arrivals(start: &str, steps: &str) -> Result<()> {
        q1996_arrivals(start, steps, true).map(|_| ())
    }

    /// Q-1996: as [`q1994_arrivals`], `shared` or not, with the warnings.
    fn q1996_arrivals(start: &str, steps: &str, shared: bool) -> Result<Vec<(ArrivalKind, String)>> {
        let start = format!(
            "character = {{ race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }}\n{start}"
        );
        let start: Start = parse_toml(start.as_bytes()).unwrap();
        let script: Script = parse_toml(steps.as_bytes()).unwrap();
        validate_arrivals(&script.steps, &start, &[], shared)
    }

    const Q1994_ENTER: &str = "[[step]]\nt = 0.1\naction = 'key'\nname = 'Enter'\n";
    const Q1994_ARRIVE: &str = "[[step]]\nt = 5.0\naction = 'arrive'\nwhat = 'world'\n";
    const Q1994_MARK: &str = "[[step]]\nt = 6.0\naction = 'mark'\nname = 'after'\n";

    /// Q-1994 (REF-033): a session that starts at character select and presses Start (the Enter key, or a click on
    /// `character_select.btn_start`) needs an `arrive` step with what = "world" after the press, else it is refused as
    /// NO_ARRIVE, in a session's files and a setup's alike. One that never presses Start, or that starts in the world
    /// (where Enter opens the chat), needs none.
    #[test]
    fn q1994_a_start_press_needs_a_world_arrive_after_it() {
        let select = "screen = 'character_select'";
        let error = q1994_arrivals(select, Q1994_ENTER).unwrap_err().to_string();
        assert_eq!(
            error,
            "NO_ARRIVE: steps.toml step 1 (key at t = 0.1) presses Start at character select and enters the world, \
             but no `arrive` step with what = \"world\" follows it (Q-1994)"
        );
        let click =
            "[[step]]\nt = 0.5\naction = 'click'\nx = 500\ny = 700\ncontrol = 'character_select.btn_start'\n";
        for (steps, refused) in [
            // The press with its arrival after it.
            (format!("{Q1994_ENTER}{Q1994_ARRIVE}"), false),
            (format!("{click}{Q1994_ARRIVE}"), false),
            // A click on Start, the first named click on the select screen, makes a session start there.
            (click.to_owned(), true),
            (
                "[[step]]\nt = 0.1\naction = 'key'\nname = 'Return'\n".to_owned(),
                true,
            ),
            (
                "[[step]]\nt = 0.1\naction = 'key'\nname = 'NumpadEnter'\n".to_owned(),
                true,
            ),
            // An arrival before the press is not its arrival.
            (
                format!("[[step]]\nt = 0.0\naction = 'arrive'\nwhat = 'world'\n{Q1994_ENTER}"),
                true,
            ),
            // A zone arrival is not a world arrival.
            (
                format!("{Q1994_ENTER}[[step]]\nt = 7.0\naction = 'arrive'\nwhat = 'zone'\n"),
                true,
            ),
            // No Start press: the select screen's other controls and keys.
            (
                "[[step]]\nt = 0.1\naction = 'key'\nname = 'ArrowLeft'\n\
                 [[step]]\nt = 0.2\naction = 'click'\nx = 10\ny = 10\ncontrol = 'character_select.btn_left'\n\
                 [[step]]\nt = 1.0\naction = 'mark'\nname = 'select'\n"
                    .to_owned(),
                false,
            ),
        ] {
            let checked = q1994_arrivals(select, &steps);
            assert_eq!(checked.is_err(), refused, "{steps}: {checked:?}");
            if let Err(error) = checked {
                assert!(error.to_string().starts_with("NO_ARRIVE: "), "{error}");
            }
        }
        // A session that starts in the world: Enter opens the chat and enters nothing.
        q1994_arrivals("", Q1994_ENTER).unwrap();
        q1994_arrivals("screen = 'world'", Q1994_ENTER).unwrap();

        // The check runs where a session's and a setup's files are read (Q-1996: of a shared-setup recording).
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        std::fs::write(
            dir.join("capture.toml"),
            "id = \"synthetic\"\nkind = \"session\"\nsetup = \"shared\"\n[session]\nrate = 20\n\
             steps = \"steps.toml\"\nvideo = \"frames/frame-%05d.png\"\n[session.start]\nscreen = 'character_select'\n\
             character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nafter,6.0,120,still,0,20\n",
        )
        .unwrap();
        std::fs::write(dir.join("steps.toml"), format!("{Q1994_ENTER}{Q1994_MARK}")).unwrap();
        let error = Recording::read(dir, true).err().unwrap().to_string();
        assert!(error.starts_with("NO_ARRIVE: steps.toml step 1 "), "{error}");
        std::fs::write(
            dir.join("steps.toml"),
            format!("{Q1994_ENTER}{Q1994_ARRIVE}{Q1994_MARK}"),
        )
        .unwrap();
        Recording::read(dir, true).unwrap();

        let setup = |steps: &str| {
            std::fs::write(
                dir.join("start.toml"),
                "[session.start]\nscreen = 'character_select'\n[session.start.character]\nrace = 1\nclass = 1\n\
                 level = 1\nzone = 1\nposition = [5, 0, 5]\nheading = 0\n",
            )
            .unwrap();
            std::fs::write(dir.join("steps.toml"), steps).unwrap();
            let capture: Capture = toml::from_str(
                "kind = 'screenshot'\nsetup = 'shared'\nviewport = { width = 1024, height = 768 }",
            )
            .unwrap();
            Recording::read_sidecars(dir, capture, "setup".into(), Some("after.png".into()), vec![])
        };
        let error = setup(&format!("{Q1994_ENTER}{Q1994_MARK}"))
            .err()
            .unwrap()
            .to_string();
        assert!(error.starts_with("NO_ARRIVE: steps.toml step 1 "), "{error}");
        setup(&format!("{Q1994_ENTER}{Q1994_ARRIVE}{Q1994_MARK}")).unwrap();
    }

    /// Q-1994 (REF-033): a `zone_change` server event to another zone than the character's needs an `arrive` step with
    /// what = "zone" at or after its time, else the capture is refused as NO_ARRIVE. A change to the zone the
    /// character is in (a teleport) needs none; one whose zones the files give in different forms is left to the run.
    #[test]
    fn q1994_a_zone_change_needs_a_zone_arrive_at_or_after_it() {
        let change = |t: f64, zone: &str| {
            format!(
                "[[server_events]]\nt = {t}\nevent = 'zone_change'\nzone = {zone}\nposition = [15, 0, 15]\n"
            )
        };
        let mark = "[[step]]\nt = 3.5\naction = 'mark'\nname = 'zoned'\n";
        let arrive = |t: f64| format!("[[step]]\nt = {t}\naction = 'arrive'\nwhat = 'zone'\n");
        let error = q1994_arrivals(&change(0.5, "2"), mark).unwrap_err().to_string();
        assert_eq!(
            error,
            "NO_ARRIVE: server_events entry 1 (zone_change at t = 0.5) moves the character to another zone, but no \
             `arrive` step with what = \"zone\" is at or after it (Q-1994)"
        );
        for (events, steps, refused) in [
            (change(0.5, "2"), format!("{}{mark}", arrive(3.0)), false),
            // An arrival before the change is not its arrival.
            (change(0.5, "2"), format!("{}{mark}", arrive(0.2)), true),
            // A world arrival is not a zone arrival.
            (
                change(0.5, "2"),
                format!("[[step]]\nt = 3.0\naction = 'arrive'\nwhat = 'world'\n{mark}"),
                true,
            ),
            // Two changes need two arrivals.
            (
                format!("{}{}", change(0.5, "2"), change(4.0, "1")),
                format!("{}{mark}", arrive(3.0)),
                true,
            ),
            (
                format!("{}{}", change(0.5, "2"), change(4.0, "1")),
                format!("{}{mark}{}", arrive(3.0), arrive(6.0)),
                false,
            ),
            // A move within the character's zone changes no zone.
            (change(0.5, "1"), mark.to_owned(), false),
            // A row and an asset path: the run finds out.
            (change(0.5, "'zones/synthetic.cszone'"), mark.to_owned(), false),
        ] {
            let checked = q1994_arrivals(&events, &steps);
            assert_eq!(checked.is_err(), refused, "{events}{steps}: {checked:?}");
        }
    }

    /// Q-2327 (REF-030, amending Q-1994): a zone change needs no `arrive` step when every mark at or after it shows
    /// the loading window (`state = { loading = … }`); a later mark that does not, or no mark after it at all, still
    /// needs one, else the capture is refused as NO_ARRIVE. Checked in a setup's files as well.
    #[test]
    fn ref_q2327_a_zone_change_with_only_loading_marks_after_it_needs_no_arrive() {
        let change = "[[server_events]]\nt = 0.5\nevent = 'zone_change'\nzone = 2\nposition = [15, 0, 15]\n";
        let loading = |t: f64, name: &str| {
            format!(
                "[[step]]\nt = {t}\naction = 'mark'\nname = '{name}'\nstate = {{ loading = {{ phase = 'objects', \
                 percent = 56 }} }}\n"
            )
        };
        let plain = |t: f64, name: &str| format!("[[step]]\nt = {t}\naction = 'mark'\nname = '{name}'\n");
        for (steps, refused) in [
            // Only loading marks after the change: it never reaches the new zone.
            (loading(1.0, "image"), false),
            (
                format!("{}{}", loading(1.0, "early"), loading(2.0, "image")),
                false,
            ),
            // A plain mark before the change is not after it.
            (
                format!("{}{}", plain(0.2, "before"), loading(1.0, "image")),
                false,
            ),
            // A later mark that shows the zone, and no arrive.
            (format!("{}{}", loading(1.0, "early"), plain(2.0, "image")), true),
            (plain(1.0, "image"), true),
            // A loading mark before the change only.
            (loading(0.2, "image"), true),
        ] {
            let checked = q1994_arrivals(change, &steps);
            assert_eq!(checked.is_err(), refused, "{steps}: {checked:?}");
            if let Err(error) = checked {
                assert!(
                    error
                        .to_string()
                        .starts_with("NO_ARRIVE: server_events entry 1 (zone_change at t = 0.5)"),
                    "{error}"
                );
            }
        }

        // A shared setup whose zone change is followed by its loading-held image only is read; one whose image shows
        // the zone without an arrive is refused.
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let setup = |steps: &str| {
            std::fs::write(
                dir.join("start.toml"),
                format!(
                    "[session.start]\n{change}[session.start.character]\nrace = 1\nclass = 1\nlevel = 1\nzone = 1\n\
                     position = [5, 0, 5]\nheading = 0\n"
                )
                .replace("[[server_events]]", "[[session.start.server_events]]"),
            )
            .unwrap();
            std::fs::write(dir.join("steps.toml"), steps).unwrap();
            let capture: Capture = toml::from_str(
                "kind = 'screenshot'\nsetup = 'shared'\nviewport = { width = 1024, height = 768 }",
            )
            .unwrap();
            Recording::read_sidecars(dir, capture, "setup".into(), Some("image.png".into()), vec![])
        };
        let recording = setup(&loading(1.0, "image")).unwrap();
        assert!(recording.arrivals.is_empty(), "{:?}", recording.arrivals);
        let error = setup(&plain(1.0, "image")).err().unwrap().to_string();
        assert!(error.starts_with("NO_ARRIVE: server_events entry 1 "), "{error}");
    }

    /// Q-1996 (REF-035): `NO_ARRIVE` refuses a capture with `setup = "shared"` only. One without it (recorded before
    /// the shared setup) is read, each finding kept as a warning with the `NO_ARRIVE:` text and the kind of arrival it
    /// misses: a Start press in a session's files, a zone change in a setup's. `setup` takes "shared" only.
    #[test]
    fn q1996_no_arrive_refuses_only_a_shared_setup_capture() {
        let change = "[[server_events]]\nt = 0.5\nevent = 'zone_change'\nzone = 2\nposition = [15, 0, 15]\n";
        let mark = "[[step]]\nt = 3.5\naction = 'mark'\nname = 'after'\n";
        let warned = q1996_arrivals(change, mark, false).unwrap();
        assert_eq!(
            warned,
            [(
                ArrivalKind::Zone,
                "NO_ARRIVE: server_events entry 1 (zone_change at t = 0.5) moves the character to another zone, but \
                 no `arrive` step with what = \"zone\" is at or after it (Q-1994); a warning, as the capture has no \
                 setup = \"shared\" (Q-1996)"
                    .to_owned()
            )]
        );
        assert!(q1996_arrivals(change, mark, true).is_err());

        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let session = |setup: &str| {
            std::fs::write(
                dir.join("capture.toml"),
                format!(
                    "id = \"synthetic\"\nkind = \"session\"\n{setup}\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
                     video = \"frames/frame-%05d.png\"\n[session.start]\nscreen = 'character_select'\n\
                     character = {{ race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }}\n"
                ),
            )
            .unwrap();
            Recording::read(dir, true)
        };
        std::fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nafter,6.0,120,still,0,20\n",
        )
        .unwrap();
        std::fs::write(dir.join("steps.toml"), format!("{Q1994_ENTER}{Q1994_MARK}")).unwrap();
        let error = session("setup = 'shared'").err().unwrap().to_string();
        assert!(error.starts_with("NO_ARRIVE: steps.toml step 1 "), "{error}");
        let recording = session("").unwrap();
        assert!(!recording.shared);
        let [(ArrivalKind::World, warning)] = &recording.arrivals[..] else {
            panic!("{:?}", recording.arrivals)
        };
        assert!(
            warning.starts_with("NO_ARRIVE: steps.toml step 1 (key at t = 0.1) presses Start")
                && warning
                    .ends_with("(Q-1994); a warning, as the capture has no setup = \"shared\" (Q-1996)"),
            "{warning}"
        );
        let error = session("setup = 'other'").err().unwrap().to_string();
        assert!(
            error.contains("unknown variant `other`, expected `shared`"),
            "{error}"
        );

        let setup = |setup: &str| {
            std::fs::write(
                dir.join("start.toml"),
                format!(
                    "[session.start]\n{change}[session.start.character]\nrace = 1\nclass = 1\nlevel = 1\nzone = 1\n\
                     position = [5, 0, 5]\nheading = 0\n"
                )
                .replace("[[server_events]]", "[[session.start.server_events]]"),
            )
            .unwrap();
            std::fs::write(dir.join("steps.toml"), mark).unwrap();
            let capture: Capture = toml::from_str(&format!(
                "kind = 'screenshot'\n{setup}\nviewport = {{ width = 1024, height = 768 }}"
            ))
            .unwrap();
            Recording::read_sidecars(dir, capture, "setup".into(), Some("after.png".into()), vec![])
        };
        let error = setup("setup = 'shared'").err().unwrap().to_string();
        assert!(error.starts_with("NO_ARRIVE: server_events entry 1 "), "{error}");
        let recording = setup("").unwrap();
        assert_eq!(
            recording
                .arrivals
                .iter()
                .map(|(what, _)| *what)
                .collect::<Vec<_>>(),
            [ArrivalKind::Zone]
        );
        assert!(
            recording.arrivals[0]
                .1
                .starts_with("NO_ARRIVE: server_events entry 1 ")
        );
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

    /// TST-051A item 1 (Q-2539): a played sequence's step takes effect from the first frame at or after its time: on
    /// the frame it falls on exactly, else on the next one, never on the nearest earlier one.
    #[test]
    fn tst_051a_q_2539_a_played_step_takes_effect_on_the_frame_at_its_time() {
        assert_eq!(played_tick(1.0, 30.0), Some(30));
        assert_eq!(played_tick(1.01, 30.0), Some(31));
        assert_eq!(played_tick(1.0 - 1e-9, 30.0), Some(30));
        assert_eq!(played_tick(46.0, 20.0), Some(920));
        assert_eq!(played_tick(45.98, 20.0), Some(920));
        assert_eq!(played_tick(0.0, 20.0), Some(0));
        assert_eq!(played_tick(0.3, 10.0), Some(3));
        assert_eq!(played_tick(-0.1, 20.0), None);
        // A time written to the millisecond belongs to the frame it was rounded from: 8.467 s is the frame at
        // 254 / 30 = 8.4667 s, and 6.533 s the one at 6.5333 s; 1 ms later is the next frame.
        assert_eq!(played_tick(8.467, 30.0), Some(254));
        assert_eq!(played_tick(6.533, 30.0), Some(196));
        assert_eq!(played_tick(8.468, 30.0), Some(255));
        assert_eq!(played_tick(2.367, 30.0), Some(71));
        // Q-1003 keeps captures on the next frame.
        assert_eq!(input_tick(1.0, 30.0), Some(31));
        assert_eq!(input_tick(1.01, 30.0), Some(31));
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
            state: None,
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

    /// Q-2037 (REF-033): a session capture lists `[[cloud_phase]]` at the top level of capture.toml (beside
    /// `[[checkpoint]]`), each naming one of its checkpoints with a finite, nonnegative `seconds`; an entry naming
    /// another checkpoint, a bad `seconds`, a second entry for a checkpoint, or the table under `[session.start]` is
    /// refused.
    #[test]
    fn q2037_session_cloud_phase_is_top_level_and_names_a_checkpoint() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let capture = |root: &str, start: &str| {
            format!(
                "id = \"synthetic\"\nkind = \"session\"\n{root}\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
                 video = \"frames/frame-%05d.png\"\n\n[session.start]\n\
                 character = {{ race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }}\n{start}"
            )
        };
        std::fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nsample,0.2,4,still,0.1,20\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("steps.toml"),
            "[session]\nrate = 20\n[[step]]\nt = 0.2\naction = 'mark'\nname = 'sample'\nkind = 'still'\nsettle = 0.1\n",
        )
        .unwrap();
        let read = |root: &str, start: &str| {
            std::fs::write(dir.join("capture.toml"), capture(root, start)).unwrap();
            Recording::read(dir, true)
        };
        assert!(read("", "").unwrap().manifest.cloud_phase.is_empty());
        let recording = read(
            "[[cloud_phase]]\ncheckpoint = 'sample'\nseconds = 37.25\nseconds_notes = 'fitted'\n",
            "",
        )
        .unwrap();
        assert_eq!(
            recording.manifest.cloud_phase,
            [CloudPhase {
                checkpoint: "sample".into(),
                seconds: 37.25,
                notes: None,
            }]
        );
        for (root, start, expected) in [
            (
                "[[cloud_phase]]\ncheckpoint = 'other'\nseconds = 1\n",
                "",
                "cloud_phase names unknown checkpoint \"other\" (Q-2037)",
            ),
            (
                "[[cloud_phase]]\ncheckpoint = 'sample'\nseconds = -1\n",
                "",
                "cloud_phase entry 1 (checkpoint \"sample\") needs a finite, nonnegative `seconds`, not -1 (Q-2037)",
            ),
            (
                "[[cloud_phase]]\ncheckpoint = 'sample'\nseconds = 1\n[[cloud_phase]]\ncheckpoint = 'sample'\nseconds = 2\n",
                "",
                "duplicate cloud_phase entry for checkpoint \"sample\" (Q-2037)",
            ),
            (
                "[[cloud_phase]]\ncheckpoint = 'sample'\nseconds = 1\nphase = 1\n",
                "",
                "unknown field `phase`",
            ),
            (
                "",
                "[[session.start.cloud_phase]]\ncheckpoint = 'sample'\nseconds = 1\n",
                "unknown field `cloud_phase`",
            ),
        ] {
            let error = read(root, start)
                .err()
                .unwrap_or_else(|| panic!("{root}{start} loaded"))
                .to_string();
            assert!(error.contains(expected), "{root}{start}: {error}");
        }
    }

    /// REF-020A (Q-2209, Q-2222): a `logos_shout` whose whole line, `<name> : <text>`, is longer than
    /// `Notice.literal`'s 512 bytes is refused when the setup loads, naming the capture and the line's length; one of
    /// exactly 512 bytes loads, and so does a 512-byte text without a sender.
    #[test]
    fn q2222_ref_020a_an_over_long_logos_shout_line_is_refused_at_load() {
        let read = |from: Option<&str>, text: &str| {
            let folder = tempfile::tempdir().unwrap();
            let from = from.map_or_else(String::new, |from| format!("from = '{from}'\n"));
            let start = format!(
                "[session.start]\n[session.start.character]\n{Q1726_CHARACTER}\
                 [[session.start.server_events]]\nt = 1\nevent = 'logos_shout'\n{from}text = '{text}'\n"
            );
            std::fs::write(folder.path().join("start.toml"), start).unwrap();
            std::fs::write(folder.path().join("steps.toml"), Q1994_MARK).unwrap();
            let capture: Capture =
                toml::from_str("kind = 'screenshot'\nviewport = { width = 1024, height = 768 }").unwrap();
            Recording::read_sidecars(
                folder.path(),
                capture,
                "shout_setup".into(),
                Some("after.png".into()),
                vec![],
            )
            .map(|_| ())
        };
        let name = "n".repeat(32);
        let text = |length: usize| "x".repeat(length);
        // 32 + 3 + 477 = 512 bytes.
        read(Some(&name), &text(477)).unwrap();
        read(None, &text(512)).unwrap();
        assert_eq!(
            read(Some(&name), &text(478)).unwrap_err().to_string(),
            "capture \"shout_setup\": server_events entry 1: logos_shout line is 513 bytes, over the notice's 512 \
             (Q-2222)"
        );
        assert!(
            read(Some(&name), &text(512))
                .unwrap_err()
                .to_string()
                .contains("logos_shout line is 547 bytes")
        );
    }

    /// REF-014 (Q-2063, Q-2069): a setup capture's top-level `chase_stop` reaches the recording when its target is a
    /// placement of the start; a target the start does not place, and a distance that is not above 0, are refused.
    #[test]
    fn q2063_setup_chase_stop_names_a_placement_of_the_start() {
        let read = |stop: &str| {
            let folder = tempfile::tempdir().unwrap();
            let start = format!(
                "[session.start]\n[session.start.character]\n{Q1726_CHARACTER}\
                 [[session.start.placements]]\nid = 'prey'\nkind = 'monster'\ntemplate = 2\nahead = 3\n"
            );
            std::fs::write(folder.path().join("start.toml"), start).unwrap();
            std::fs::write(
                folder.path().join("steps.toml"),
                "[[step]]\nt = 2.0\naction = 'mark'\nname = 'f0'\nkind = 'motion'\n\
                 [[step]]\nt = 2.1\naction = 'mark'\nname = 'f1'\nkind = 'motion'\n",
            )
            .unwrap();
            let capture = format!(
                "kind = 'sequence'\nviewport = {{ width = 1024, height = 768 }}\n{stop}\n\
                 [sequence]\nrate = 10\nstart = 0\ncount = 2\nfiles = 'f%d.png'\n"
            );
            let capture: Capture = toml::from_str(&capture).unwrap();
            Recording::read_sidecars(folder.path(), capture, "setup".into(), None, vec![])
                .map(|recording| recording.chase_stop)
        };
        assert_eq!(read("").unwrap(), None);
        assert_eq!(
            read("chase_stop = { target = 'prey', distance = 2.11 }").unwrap(),
            Some(ChaseStop {
                target: "prey".into(),
                distance: 2.11,
            })
        );
        for (stop, expected) in [
            (
                "chase_stop = { target = 'wolf', distance = 2.11 }",
                "chase_stop.target \"wolf\" names no placement of the start",
            ),
            (
                "chase_stop = { target = 'character', distance = 2.11 }",
                "chase_stop.target \"character\" names no placement of the start",
            ),
            (
                "chase_stop = { target = 'prey', distance = 0.0 }",
                "chase_stop.distance",
            ),
            (
                "chase_stop = { target = 'prey', distance = nan }",
                "chase_stop.distance",
            ),
        ] {
            let error = read(stop)
                .err()
                .unwrap_or_else(|| panic!("{stop} loaded"))
                .to_string();
            assert!(error.contains(expected), "{stop}: {error}");
        }
    }

    /// Q-2037 (REF-033): a setup capture (REF-020A) lists `[[cloud_phase]]` at the top level of its capture.toml too;
    /// its checkpoints are its images' marks.
    #[test]
    fn q2037_setup_cloud_phase_names_one_of_its_marks() {
        let read = |entries: &str| {
            let folder = tempfile::tempdir().unwrap();
            let start = format!("[session.start]\n[session.start.character]\n{Q1726_CHARACTER}");
            std::fs::write(folder.path().join("start.toml"), start).unwrap();
            std::fs::write(
                folder.path().join("steps.toml"),
                "[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\n",
            )
            .unwrap();
            let capture =
                format!("kind = 'screenshot'\nviewport = {{ width = 1024, height = 768 }}\n{entries}");
            let capture: Capture = toml::from_str(&capture).unwrap();
            Recording::read_sidecars(
                folder.path(),
                capture,
                "setup".into(),
                Some("image.png".into()),
                vec![],
            )
            .map(|recording| recording.manifest.cloud_phase)
        };
        assert_eq!(
            read("[[cloud_phase]]\ncheckpoint = 'image'\nseconds = 0.5\n").unwrap(),
            [CloudPhase {
                checkpoint: "image".into(),
                seconds: 0.5,
                notes: None,
            }]
        );
        let error = read("[[cloud_phase]]\ncheckpoint = 'login'\nseconds = 0.5\n")
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("cloud_phase names unknown checkpoint \"login\" (Q-2037)"),
            "{error}"
        );
        let error = read("[[cloud_phase]]\ncheckpoint = 'image'\nseconds = -0.5\n")
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("needs a finite, nonnegative `seconds`"), "{error}");
    }

    /// Q-2040 (REF-033): a session capture lists `[[preview_phase]]` at the top level of capture.toml beside
    /// `[[cloud_phase]]`, each naming one of its checkpoints with a finite, nonnegative `seconds`; an entry naming
    /// another checkpoint, a bad `seconds`, a second entry for a checkpoint, or the table under `[session.start]` is
    /// refused.
    #[test]
    fn q2040_session_preview_phase_is_top_level_and_names_a_checkpoint() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let capture = |root: &str, start: &str| {
            format!(
                "id = \"synthetic\"\nkind = \"session\"\n{root}\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
                 video = \"frames/frame-%05d.png\"\n\n[session.start]\n\
                 character = {{ race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }}\n{start}"
            )
        };
        std::fs::write(
            dir.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\ninventory,0.2,4,still,0.1,20\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("steps.toml"),
            "[session]\nrate = 20\n[[step]]\nt = 0.2\naction = 'mark'\nname = 'inventory'\nkind = 'still'\nsettle = 0.1\n",
        )
        .unwrap();
        let read = |root: &str, start: &str| {
            std::fs::write(dir.join("capture.toml"), capture(root, start)).unwrap();
            Recording::read(dir, true)
        };
        assert!(read("", "").unwrap().manifest.preview_phase.is_empty());
        let recording = read(
            "[[preview_phase]]\ncheckpoint = 'inventory'\nseconds = 1.6\nnotes = 'fitted'\n\
             [[cloud_phase]]\ncheckpoint = 'inventory'\nseconds = 3\n",
            "",
        )
        .unwrap();
        assert_eq!(
            recording.manifest.preview_phase,
            [PreviewPhase {
                checkpoint: "inventory".into(),
                seconds: 1.6,
                // Prose keys of a session manifest are dropped as it is read (Q-1728).
                notes: None,
            }]
        );
        assert_eq!(recording.manifest.cloud_phase.len(), 1);
        for (root, start, expected) in [
            (
                "[[preview_phase]]\ncheckpoint = 'other'\nseconds = 1\n",
                "",
                "preview_phase names unknown checkpoint \"other\" (Q-2040)",
            ),
            (
                "[[preview_phase]]\ncheckpoint = 'inventory'\nseconds = -1\n",
                "",
                "preview_phase entry 1 (checkpoint \"inventory\") needs a finite, nonnegative `seconds`, not -1 (Q-2040)",
            ),
            (
                "[[preview_phase]]\ncheckpoint = 'inventory'\nseconds = 1\n\
                 [[preview_phase]]\ncheckpoint = 'inventory'\nseconds = 2\n",
                "",
                "duplicate preview_phase entry for checkpoint \"inventory\" (Q-2040)",
            ),
            (
                "[[preview_phase]]\ncheckpoint = 'inventory'\nseconds = 1\nframe = 3\n",
                "",
                "unknown field `frame`",
            ),
            (
                "",
                "[[session.start.preview_phase]]\ncheckpoint = 'inventory'\nseconds = 1\n",
                "unknown field `preview_phase`",
            ),
        ] {
            let error = read(root, start)
                .err()
                .unwrap_or_else(|| panic!("{root}{start} loaded"))
                .to_string();
            assert!(error.contains(expected), "{root}{start}: {error}");
        }
    }

    /// Q-2040 (REF-033): a setup capture (REF-020A) lists `[[preview_phase]]` at the top level of its capture.toml
    /// too; its checkpoints are its images' marks.
    #[test]
    fn q2040_setup_preview_phase_names_one_of_its_marks() {
        let read = |entries: &str| {
            let folder = tempfile::tempdir().unwrap();
            let start = format!("[session.start]\n[session.start.character]\n{Q1726_CHARACTER}");
            std::fs::write(folder.path().join("start.toml"), start).unwrap();
            std::fs::write(
                folder.path().join("steps.toml"),
                "[[step]]\nt = 2.0\naction = 'mark'\nname = 'image'\n",
            )
            .unwrap();
            let capture =
                format!("kind = 'screenshot'\nviewport = {{ width = 1024, height = 768 }}\n{entries}");
            let capture: Capture = toml::from_str(&capture).unwrap();
            Recording::read_sidecars(
                folder.path(),
                capture,
                "setup".into(),
                Some("image.png".into()),
                vec![],
            )
            .map(|recording| recording.manifest.preview_phase)
        };
        assert_eq!(
            read("[[preview_phase]]\ncheckpoint = 'image'\nseconds = 0.75\n").unwrap(),
            [PreviewPhase {
                checkpoint: "image".into(),
                seconds: 0.75,
                notes: None,
            }]
        );
        let error = read("[[preview_phase]]\ncheckpoint = 'login'\nseconds = 0.5\n")
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("preview_phase names unknown checkpoint \"login\" (Q-2040)"),
            "{error}"
        );
        let error = read("[[preview_phase]]\ncheckpoint = 'image'\nseconds = -0.5\n")
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("needs a finite, nonnegative `seconds`"), "{error}");
    }
}
