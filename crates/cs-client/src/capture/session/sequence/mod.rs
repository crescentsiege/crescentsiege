//! TST-050, TST-051 (Q-2322, Q-2324): the played-sequence runner, `--run-sequences <root>`.
//!
//! `<root>` holds `matrix.toml`, whose `[[row]]` tables name a class line, a sequence and a window, and
//! `<line>/<sequence>/{start.toml,steps.toml,events.toml}`. Each sequence a selected row names is played once with the
//! session replay against the embedded server, on the replay's virtual clock; CS's event line is recorded from the
//! client's own state and written as `<report>/<line>/<sequence>/events.toml`, then compared with the reference runs of
//! the sequence's `events.toml` over each row's window. `<report>/report.json` and `summary.txt` give each row's
//! verdict. TST-051A (Q-2346): the reference times lose the recording's delay first, the matrix's `recording_delay`
//! or [`DEFAULT_RECORDING_DELAY`]; `--compare <report>` compares an earlier report's CS lines again, playing nothing.

pub mod compare;
pub mod events;
pub mod record;

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use cs_engine::assets::Result;
use cs_render::GpuDevice;
use serde::{Deserialize, Serialize};

use self::{
    compare::{
        DEFAULT_RECORDING_DELAY, DRAW_LATENESS, Difference, MAX_RECORDING_DELAY, OTHER_LIMIT, Outcome,
        SERVER_ANSWER, SHORT_REST, SPAN_CLOSE_TOLERANCE, START_LATENESS, STEP_LIMIT,
    },
    events::{Event, EventFile, FRAME, Run},
    record::{EventRecorder, STEP_WINDOW},
};
use super::{
    super::Content,
    Target, live,
    model::{self, Action, Recording},
    report, server,
};

/// The seconds a sequence plays after its last step when its `steps.toml` gives no `[session] tail`.
pub const DEFAULT_TAIL: f64 = 1.0;

/// How CS's two swing clips are named in its event line.
pub const CLIP_MAPPING: &str = "`a` and `b` are the first and the second clip the profile's animation bindings give \
     the own figure's swing action (`attack`, `attack_moving` or `shoot`) for its model and weapon, in the bindings' \
     order (the clip variants 0 and 1); the swing's clip is the one drawn on the controller its overlay plays on, on \
     the frame its action starts. A swing whose drawn clip is neither, or that starts while another action plays, \
     names no clip.";

/// The matrix file (TST-052): its `[matrix]` header, a `[line.<name>]` table per class line describing its start, and
/// the rows.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Matrix {
    #[serde(default, rename = "matrix")]
    header: Option<MatrixHeader>,
    /// Each line's description, read for the report only: the start each row plays is its sequence's `start.toml`.
    #[serde(default, rename = "line")]
    lines: BTreeMap<String, toml::Table>,
    #[serde(default, rename = "row")]
    rows: Vec<Row>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MatrixHeader {
    version: u32,
    /// TST-051A: the recording's delay in seconds, taken off every reference time of every row.
    #[serde(default)]
    recording_delay: Option<f64>,
}

/// TST-051A: the recording's delay a run takes off the reference times, and where it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
struct Delay {
    seconds: f64,
    /// `matrix` (its `[matrix] recording_delay`) or `default`.
    source: &'static str,
}

impl Matrix {
    /// The matrix's recording delay, else [`DEFAULT_RECORDING_DELAY`]: one value for all rows, never fitted to one.
    fn delay(&self) -> Delay {
        match self.header.as_ref().and_then(|header| header.recording_delay) {
            Some(seconds) => Delay {
                seconds,
                source: "matrix",
            },
            None => Delay {
                seconds: DEFAULT_RECORDING_DELAY,
                source: "default",
            },
        }
    }

    fn validate(&self) -> Result<()> {
        if let Some(header) = &self.header {
            if header.version != 1 {
                return Err(format!("matrix version {} is not 1", header.version).into());
            }
            if let Some(delay) = header.recording_delay
                && !(delay.is_finite() && (0.0..=MAX_RECORDING_DELAY).contains(&delay))
            {
                return Err(format!(
                    "matrix recording_delay {delay} is not a number of seconds from 0 to {MAX_RECORDING_DELAY}"
                )
                .into());
            }
        }
        for row in &self.rows {
            row.validate()?;
            if !self.lines.is_empty() && !self.lines.contains_key(&row.line) {
                return Err(format!(
                    "matrix row {:?}: line {:?} has no [line.{}] table",
                    row.id, row.line, row.line
                )
                .into());
            }
        }
        Ok(())
    }
}

/// A matrix row: the keys the runner reads, and the others (`case`, `interrupter`, `during`, `moment`, `view`, ...),
/// kept for the report.
#[derive(Clone, Deserialize, Serialize)]
struct Row {
    id: String,
    line: String,
    /// Empty, with no window, while the row isn't recorded yet: such a row is `not run`.
    #[serde(default)]
    sequence: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window: Option<[f64; 2]>,
    #[serde(flatten)]
    keys: toml::Table,
}

/// The view a row plays its sequence in (TST-052): the follow view's lines share their click-to-move twin's start
/// and steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    ClickToMove,
    Follow,
}

impl View {
    /// The camera view the sequence starts in.
    fn camera(self) -> &'static str {
        match self {
            Self::ClickToMove => "orbit",
            Self::Follow => "behind",
        }
    }
}

impl Row {
    fn validate(&self) -> Result<()> {
        model::identifier(&self.id, "matrix row id")?;
        model::identifier(&self.line, "matrix row line")?;
        let Some([from, to]) = self.window else {
            if self.recorded() {
                return Err(format!(
                    "matrix row {:?}: sequence {:?} has no window",
                    self.id, self.sequence
                )
                .into());
            }
            return self.view().map(|_| ());
        };
        if !self.recorded() {
            return Err(format!("matrix row {:?}: a window but no sequence", self.id).into());
        }
        model::identifier(&self.sequence, "matrix row sequence")?;
        if !from.is_finite() || !to.is_finite() || from < 0.0 || to <= from {
            return Err(format!(
                "matrix row {:?}: window [{from}, {to}] is not a span from 0",
                self.id
            )
            .into());
        }
        self.view()?;
        Ok(())
    }

    /// The row's `view`, `click_to_move` or `follow`; without one the start's own view.
    fn view(&self) -> Result<Option<View>> {
        match self.keys.get("view") {
            None => Ok(None),
            Some(toml::Value::String(view)) if view == "click_to_move" => Ok(Some(View::ClickToMove)),
            Some(toml::Value::String(view)) if view == "follow" => Ok(Some(View::Follow)),
            Some(view) => Err(format!(
                "matrix row {:?}: view {view} is not \"click_to_move\" or \"follow\"",
                self.id
            )
            .into()),
        }
    }

    /// Whether the row names its sequence: one not recorded yet has `sequence = ""`.
    fn recorded(&self) -> bool {
        !self.sequence.is_empty()
    }

    fn folder(&self) -> String {
        format!("{}/{}", self.line, self.sequence)
    }

    /// Whether `--filter` selects the row: its id, its sequence, or its `<line>/<sequence>`.
    fn selected(&self, filter: Option<&str>) -> bool {
        filter.is_none_or(|filter| {
            let filter = filter.trim_matches('/');
            filter == self.id || (self.recorded() && (filter == self.sequence || filter == self.folder()))
        })
    }
}

#[derive(Serialize)]
struct RowReport {
    #[serde(flatten)]
    row: Row,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<Outcome>,
}

#[derive(Serialize)]
struct SequenceReport {
    sequence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    events: Option<String>,
    /// The reference file's header comment, which says how its events were read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reference_header: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    notes: Vec<String>,
}

#[derive(Serialize)]
struct Limits {
    step: f64,
    other: f64,
    same_frame: f64,
    step_window: f64,
    /// TST-051A: how much later a reference `action_start` may be than CS's, on top of the limit.
    start_lateness: f64,
    /// TST-051A item 3 (Q-2383): the same for CS's start of a bow's shot by a skill's key (`draw`).
    draw_lateness: f64,
}

#[derive(Serialize)]
struct Report {
    passed: usize,
    failed: usize,
    not_covered: usize,
    not_run: usize,
    limits: Limits,
    recording_delay: Delay,
    /// The earlier report whose CS lines were compared again (`--compare`), if no sequence was played.
    #[serde(skip_serializing_if = "Option::is_none")]
    compared_again: Option<String>,
    clip_mapping: &'static str,
    rows: Vec<RowReport>,
    sequences: Vec<SequenceReport>,
}

/// What a sequence's play gave: its event line and step times, or why it gave none.
enum Played {
    NotRun(String),
    Failed(String),
    Ran {
        events: Vec<Event>,
        steps: Vec<f64>,
        reference: Vec<Run>,
    },
}

/// Where a run's CS lines come from: played against a content release, or read from an earlier report.
#[derive(Clone, Copy)]
enum Lines<'a> {
    /// Played against the release, writing the frame dump every so many seconds when there is one.
    Play(&'a Path, Option<f64>),
    Again(&'a Path),
}

/// Runs `--run-sequences`: the rows of `root`'s matrix that `filter` selects (all without one), against the content
/// release `release`, with the report in `out`. Returns whether no row failed.
#[cfg(test)]
pub(in crate::capture) fn run(root: &Path, release: &Path, out: &Path, filter: Option<&str>) -> Result<bool> {
    run_with_frames(root, release, out, filter, None)
}

/// As [`run`]; with `frames` (`--frames <seconds>`), each played sequence also writes the frames CS shows every that
/// many seconds of script time, and at each step's `t` plus 0.1 s, as `<out>/<line>/<sequence>/frames/<t>.png`.
pub(in crate::capture) fn run_with_frames(
    root: &Path,
    release: &Path,
    out: &Path,
    filter: Option<&str>,
    frames: Option<f64>,
) -> Result<bool> {
    run_lines(root, Lines::Play(release, frames), out, filter)
}

/// TST-051A: `--run-sequences <root> --compare <earlier>`: each selected sequence's CS line is read from the earlier
/// report's `<line>/<sequence>/events.toml`, as a run wrote it (its ends' `until` included), and compared again with
/// the reference runs; nothing is played, so no release and no GPU are needed. Returns whether no row failed.
pub(in crate::capture) fn compare_again(
    root: &Path,
    earlier: &Path,
    out: &Path,
    filter: Option<&str>,
) -> Result<bool> {
    run_lines(root, Lines::Again(earlier), out, filter)
}

/// TST-051A: an earlier report's CS line for the sequence in `folder` (`<line>/<sequence>`), and the `t` of each of
/// the sequence's steps from its own `steps.toml`.
fn saved(earlier: &Path, folder: &str, path: &Path, id: String) -> Result<(Vec<Event>, Vec<f64>)> {
    let file = earlier.join(folder).join("events.toml");
    let saved = EventFile::read(&file)?;
    let [run] = saved.runs.as_slice() else {
        return Err(format!(
            "{}: a CS line has one [[run]], not {}",
            file.display(),
            saved.runs.len()
        )
        .into());
    };
    let (recording, _) = Recording::read_sequence(path, id)?;
    let steps = recording.steps.iter().map(|step| step.t).collect();
    Ok((run.events.clone(), steps))
}

fn run_lines(root: &Path, lines: Lines<'_>, out: &Path, filter: Option<&str>) -> Result<bool> {
    let matrix = root.join("matrix.toml");
    let text = fs::read_to_string(&matrix).map_err(|error| format!("{}: {error}", matrix.display()))?;
    let parsed: Matrix = toml::from_str(&text).map_err(|error| format!("{}: {error}", matrix.display()))?;
    parsed
        .validate()
        .map_err(|error| format!("{}: {error}", matrix.display()))?;
    let delay = parsed.delay();
    let Matrix { rows, .. } = parsed;
    let mut views = BTreeMap::new();
    // TST-051A: the windows of each sequence's rows, the unselected ones included, as an event caused by a key in one
    // row's window is that row's.
    let mut windows: BTreeMap<String, Vec<[f64; 2]>> = BTreeMap::new();
    for row in rows.iter().filter(|row| row.recorded()) {
        windows.entry(row.folder()).or_default().extend(row.window);
        let view = row.view()?;
        if views
            .insert(row.folder(), view)
            .is_some_and(|previous| previous != view)
        {
            return Err(format!(
                "matrix row {:?}: the rows of sequence {} name different views",
                row.id,
                row.folder()
            )
            .into());
        }
    }
    let rows: Vec<Row> = rows.into_iter().filter(|row| row.selected(filter)).collect();
    if let Some(filter) = filter
        && rows.is_empty()
    {
        return Err(format!("--filter {filter:?} names no matrix row or sequence").into());
    }
    let mut played: BTreeMap<String, Played> = BTreeMap::new();
    let mut sequences = Vec::new();
    let mut source = None;
    let mut gpu = None;
    for row in rows.iter().filter(|row| row.recorded()) {
        let folder = row.folder();
        if played.contains_key(&folder) {
            continue;
        }
        let path = root.join(&folder);
        let reference = path.join("events.toml");
        let mut report = SequenceReport {
            sequence: folder.clone(),
            events: None,
            reference_header: Vec::new(),
            error: None,
            notes: Vec::new(),
        };
        let result = if !reference.is_file() {
            Played::NotRun(format!(
                "{folder}/events.toml is missing: the sequence has no reference recording"
            ))
        } else {
            let id = format!("{}-{}", row.line, row.sequence);
            let read = match lines {
                Lines::Again(earlier) => EventFile::read(&reference).and_then(|reference| {
                    let (events, steps) = saved(earlier, &folder, &path, id)?;
                    Ok((reference, events, steps))
                }),
                Lines::Play(release, every) => {
                    let content = match source.clone() {
                        Some(content) => Ok(content),
                        None => Content::open(release),
                    };
                    if let Ok(content) = &content {
                        source = Some(Arc::clone(content));
                    }
                    content.and_then(|content| {
                        let reference = EventFile::read(&reference)?;
                        let view = row.view()?;
                        let frames = every.map(|every| (out.join(&folder).join("frames"), every));
                        let (events, steps) = play(
                            &path,
                            id,
                            view,
                            (root, release),
                            (content, frames),
                            &mut gpu,
                            &mut report.notes,
                        )?;
                        Ok((reference, events, steps))
                    })
                }
            };
            match read {
                Ok((reference, events, steps)) => {
                    report.reference_header.clone_from(&reference.header);
                    let file = Path::new(&folder).join("events.toml");
                    write_events(&out.join(&file), &events)?;
                    report.events = Some(file.display().to_string());
                    if reference.runs.is_empty() {
                        Played::NotRun(format!("{folder}/events.toml has no reference run"))
                    } else {
                        Played::Ran {
                            events,
                            steps,
                            reference: reference.runs,
                        }
                    }
                }
                Err(error) => {
                    report.error = Some(error.to_string());
                    Played::Failed(error.to_string())
                }
            }
        };
        played.insert(folder, result);
        sequences.push(report);
    }
    let mut report = Report {
        passed: 0,
        failed: 0,
        not_covered: 0,
        not_run: 0,
        limits: Limits {
            step: STEP_LIMIT,
            other: OTHER_LIMIT,
            same_frame: FRAME,
            step_window: STEP_WINDOW,
            start_lateness: START_LATENESS,
            draw_lateness: DRAW_LATENESS,
        },
        recording_delay: delay,
        compared_again: match lines {
            Lines::Again(earlier) => Some(earlier.display().to_string()),
            Lines::Play(..) => None,
        },
        clip_mapping: CLIP_MAPPING,
        rows: Vec::new(),
        sequences,
    };
    for row in rows {
        let played_row = match row.window {
            Some(window) if row.recorded() => played.get(&row.folder()).map(|played| (played, window)),
            _ => None,
        };
        let (status, reason, outcome) = match played_row.map(|(played, _)| played) {
            None if !row.recorded() => ("not run", Some("the row is not recorded yet".to_owned()), None),
            None => ("not run", Some("the sequence was not played".to_owned()), None),
            Some(Played::NotRun(reason)) => ("not run", Some(reason.clone()), None),
            Some(Played::Failed(reason)) => {
                ("fail", Some(format!("the sequence did not play: {reason}")), None)
            }
            Some(Played::Ran {
                events,
                steps,
                reference,
            }) => {
                let window = played_row.map_or([0.0, 0.0], |(_, window)| window);
                let others = windows.get(&row.folder()).map_or(&[][..], Vec::as_slice);
                let outcome =
                    compare::compare_delayed(events, reference, window, others, steps, delay.seconds);
                (outcome.status.name(), None, Some(outcome))
            }
        };
        match status {
            "pass" => report.passed += 1,
            "not run" => report.not_run += 1,
            "not covered" => report.not_covered += 1,
            _ => report.failed += 1,
        }
        println!(
            "{} {}{}",
            status.to_uppercase(),
            row.id,
            reason
                .as_deref()
                .map_or_else(String::new, |reason| format!(" ({reason})"))
        );
        report.rows.push(RowReport {
            row,
            status,
            reason,
            outcome,
        });
    }
    report::json(&out.join("report.json"), &report)?;
    fs::write(out.join("summary.txt"), summary(&report))?;
    Ok(report.failed == 0)
}

/// Whether a step's key or button goes down: what an event's `step` names.
fn presses(action: &Action) -> bool {
    matches!(
        action,
        Action::Key { .. }
            | Action::Click { .. }
            | Action::Dclick { .. }
            | Action::Rclick { .. }
            | Action::Drag { .. }
    )
}

/// What a pressing step presses, for the notes: `key "1"`, or the action's kind.
fn pressed_name(action: &Action) -> String {
    match action {
        Action::Key { name, .. } => format!("key {name:?}"),
        other => model::action_name(other).to_owned(),
    }
}

/// Plays the sequence in `folder` in `view` (the start's own without one) against the embedded server, from the
/// sequences' `root` with the content `release`, and returns CS's event line and the `t` of each step.
fn play(
    folder: &Path,
    id: String,
    view: Option<View>,
    (root, release): (&Path, &Path),
    (source, frames): (Arc<Content>, Option<(PathBuf, f64)>),
    gpu: &mut Option<GpuDevice>,
    notes: &mut Vec<String>,
) -> Result<(Vec<Event>, Vec<f64>)> {
    let (recording, tail) = Recording::read_sequence(folder, id)?;
    let steps: Vec<f64> = recording.steps.iter().map(|step| step.t).collect();
    let end = steps.last().copied().unwrap_or(0.0) + tail.unwrap_or(DEFAULT_TAIL);
    let local = server::Embedded::start(&recording, &source, release, root)?;
    let source = match &local.client_release {
        Some(copy) => Content::open(copy)?,
        None => source,
    };
    let gpu = match gpu {
        Some(gpu) => gpu,
        None => gpu.insert(GpuDevice::headless()?),
    };
    let run = (|| -> Result<Vec<Event>> {
        let mut live = live::Live::open(&recording, source, Target::Embedded(&local), root, gpu, false)?;
        // Q-1005, Q-1745, Q-2136: the entry pop-ups are closed, and noted, before t = 0 and the event line's start.
        live.close_entry_before_play()?;
        if let Some(view) = view {
            start_view(&mut live.front, view)?;
        }
        let pressed = recording
            .steps
            .iter()
            .enumerate()
            .filter(|(_, step)| presses(&step.action))
            .map(|(index, step)| (index, step.t));
        let skills = recording
            .manifest
            .session
            .start
            .hotkeys
            .iter()
            .filter_map(|hotkey| hotkey.skill.as_ref()?.number())
            .collect();
        let recorder = EventRecorder::new(&live.front, pressed)
            .whole_figure(view == Some(View::Follow))
            .hotkey_skills(skills);
        // TST-050: the notes say what became of each hotkey press.
        live.front.trace_hotkey_presses();
        // TST-051A item 4 (Q-2386): the event line reads a `miss` from the own blows' results.
        live.front.trace_own_blows();
        live.draws_every_frame = true;
        // TST-051A item 1 (Q-2539): the frame at a step's time takes it; captures keep the next frame (Q-1003).
        live.steps_at_their_time = true;
        live.frame_dump = frames.map(|(dir, every)| live::FrameDump::new(dir, every, &steps, end));
        live.events = Some((recorder, end));
        let drive = live.drive(&recording, None, None);
        notes.append(&mut live.notes);
        let (recorder, _) = live.events.take().ok_or("the event recorder was lost")?;
        let steps: Vec<_> = recording
            .steps
            .iter()
            .enumerate()
            .filter(|(_, step)| presses(&step.action))
            .map(|(index, step)| (index, step.t, pressed_name(&step.action)))
            .collect();
        notes.extend(recorder.hotkey_notes(&steps));
        drive?;
        Ok(recorder.events())
    })();
    let stopped = local.shutdown();
    let events = run?;
    stopped?;
    Ok((events, steps))
}

/// Puts the world camera of `front`, which has entered the world, in `view` before the first step.
fn start_view(front: &mut crate::front::FrontRuntime, view: View) -> Result<()> {
    let profile = &front.content.profile;
    let controls = front
        .world_controls
        .as_mut()
        .ok_or("a played sequence starts in the world")?;
    controls.camera.restore_view(profile, Some(view.camera()));
    // The remembered view is not restored over the row's (INP-101).
    controls.view_loaded = true;
    if controls.camera.click_to_move(profile) != (view == View::ClickToMove) {
        return Err(format!(
            "the profile has no {} view for the row's {view:?} view",
            view.camera()
        )
        .into());
    }
    Ok(())
}

fn write_events(path: &Path, events: &[Event]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = EventFile {
        version: 1,
        runs: vec![Run {
            frames_missed: 0,
            events: events.to_vec(),
        }],
        header: Vec::new(),
    };
    fs::write(path, file.to_toml())?;
    Ok(())
}

fn seconds(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:.3} s"))
}

/// `times` as a reader's list: their number, then each time.
fn listed(times: &[f64]) -> String {
    let each: Vec<_> = times.iter().map(|t| format!("{t:.3}")).collect();
    format!("{} at {} s", times.len(), each.join(", "))
}

/// One difference of a row, for the summary: its kind, event and reference run, then the times on each side (a
/// `count`'s two lists), its step, and a timing's measures from where they are taken and its limit.
fn difference_line(difference: &Difference) -> String {
    let text = difference
        .text
        .as_ref()
        .map_or_else(String::new, |text| format!(" {text:?}"));
    let mut line = format!(
        "{} {}{text} (reference run {}): ",
        difference.kind, difference.event, difference.run
    );
    if let Some([cs, reference]) = &difference.times {
        let _ = write!(
            line,
            "CS {}, reference {}; not paired",
            listed(cs),
            listed(reference)
        );
        return line;
    }
    let _ = write!(
        line,
        "CS {}, reference {}",
        seconds(difference.cs_t),
        seconds(difference.reference_t)
    );
    if let Some(step) = difference.step {
        let _ = write!(line, ", step {step}");
    }
    if let (Some([cs, reference]), Some(from), Some(limit)) =
        (difference.measured, &difference.from, difference.limit)
    {
        let span = difference
            .cs_span
            .map_or_else(String::new, |span| format!(" to {:.3} s", cs + span));
        let _ = write!(
            line,
            "; from {from}: CS {cs:.3} s{span}, reference {reference:.3} s, limit {limit:.3} s{}",
            if difference.widened { " (widened)" } else { "" }
        );
    }
    line
}

/// The report for a reader: each row's verdict, its differences with their kind, times, step and limit.
fn summary(report: &Report) -> String {
    // Q-2388: the played defaults the server runs with.
    let played = server::PLAYED_DEFAULTS
        .iter()
        .map(|(key, value, question)| format!("{key} = {value} ({question})"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut text = format!(
        "Played sequences (TST-050, TST-051): {} passed, {} failed, {} not covered, {} not run\n\
         Limits: an event caused by input {:.3} s (2 frames) from its step's key, any other {:.3} s from the previous \
         matched input event or the window start; what the server's answer brings ({}) has {:.3} s also after a \
         key, from that key; an event's step is the one whose key went down at most {STEP_WINDOW} s before it.\n\
         Takes (TST-051A item 6): CS is compared with the reference runs whose count of every kind is its own, by \
         their times, and a limit widens to those runs' spread only; when none has CS's counts, the row fails with \
         the differences of the nearest run, the one whose counts differ by the fewest events (the first of \
         equals).\n\
         Joins (TST-051A item 7): where one standing swing follows another on the frame it ends, CS's line has an \
         action_end and an action_start marked join; a join a reference run's line lacks is left out of that run's \
         comparison and counts, and one it has is a reference action_end and the action_start after it, the end \
         within {:.3} s of the join's end and its blend, the start within it of the join's start (up to \
         {START_LATENESS:.3} s more later).\n\
         Short rests (TST-051A item 9, Q-2437): on both sides an action_end and the next action_start less than \
         {SHORT_REST:.3} s apart, as recorded, are taken out and the two actions count as one; a join is item 7's. \
         In CS an action_start before the last action_end's blend has ended, or within {SPAN_CLOSE_TOLERANCE:.3} s \
         after, is no rest either (Q-2535).\n\
         Windows: an event that names a step is compared in the row whose window holds its step's key, on both \
         sides and whatever its own time; any other event, or one whose key lies in no row's window, in the row \
         whose window holds its time.\n\
         Pairing (TST-051A item 4): events are paired within their kind, first with first (damage and miss are one \
         kind, a skill_used is paired by its skill's line and a refusal by its text where the reference run gives \
         them), and each pair is held to its limit, so two kinds may come the other way round only within their \
         limits; a kind the two lines have a different number of times is listed on both sides and not paired.\n\
         Misses (TST-051A item 4, Q-2386): CS's miss is read from the results, an own strike with damage 0 or an \
         own cast's entry that lost no hp where the skill's effects take hp (not a status that took hold), on the \
         frame a hit's line would show; one the client prints a line for is read from that line instead, so a \
         blow is one event.\n\
         Played defaults (TST-050): a played start's server runs with {played} unless the start's own [server] sets \
         the key; hud.combat.missed_skills waits for the release (Q-2387), as the event line reads a miss from the \
         results either way.\n\
         Clips: {CLIP_MAPPING}\n\
         Recording delay (TST-051A): {:.3} s ({}) taken off every reference time, \
         though an event that names a step never counts before its key (Q-2374); CS's action_end matches anywhere \
         from its frame to the end of its blend, and a reference action_start may be up to {START_LATENESS:.3} s \
         later than CS's ({DRAW_LATENESS:.3} s after a bow's shot by a skill's key, marked draw, Q-2383), each on \
         top of the limit. The reference times below are less the delay.\n",
        report.passed,
        report.failed,
        report.not_covered,
        report.not_run,
        STEP_LIMIT,
        OTHER_LIMIT,
        SERVER_ANSWER.join(", "),
        OTHER_LIMIT,
        OTHER_LIMIT,
        report.recording_delay.seconds,
        match report.recording_delay.source {
            "matrix" => "the matrix's recording_delay",
            _ => "the default; the matrix gives none",
        },
    );
    if let Some(earlier) = &report.compared_again {
        let _ = writeln!(
            text,
            "Compared again from the CS lines of {earlier}; nothing was played."
        );
    }
    for row in &report.rows {
        let place = match row.row.window {
            Some([from, to]) if row.row.recorded() => format!("{}, window [{from}, {to})", row.row.folder()),
            _ => "not recorded".to_owned(),
        };
        let _ = write!(text, "\n{} {} ({place})", row.status.to_uppercase(), row.row.id);
        if let Some(reason) = &row.reason {
            let _ = write!(text, ": {reason}");
        }
        text.push('\n');
        let Some(outcome) = &row.outcome else { continue };
        let _ = writeln!(text, "  {} compared events", outcome.compared);
        if let Some(nearest) = outcome.nearest {
            let _ = writeln!(
                text,
                "  no reference run holds CS's count of every kind; the nearest, run {}, differs by {} events:",
                nearest.run, nearest.counted
            );
        } else if outcome.takes.len() < outcome.runs {
            let runs: Vec<_> = outcome.takes.iter().map(usize::to_string).collect();
            let _ = writeln!(
                text,
                "  compared with reference runs {} of {}: the takes whose count of every kind is CS's",
                runs.join(", "),
                outcome.runs
            );
        }
        for difference in &outcome.differences {
            let _ = writeln!(text, "  {}", difference_line(difference));
        }
        for event in &outcome.not_covered {
            let _ = writeln!(
                text,
                "  not covered: {} at {:.3} s (no reference run's same swing plays clip {})",
                event.kind,
                event.t,
                event.clip.as_deref().unwrap_or("of its swing")
            );
        }
        for widened in &outcome.widened {
            let _ = writeln!(
                text,
                "  widened limit: {} at {:.3} s, {:.3} s instead of {:.3} s ({})",
                widened.event, widened.cs_t, widened.limit, widened.base, widened.reason
            );
        }
        for missed in &outcome.missed_frames {
            let events: Vec<_> = missed
                .events
                .iter()
                .map(|event| format!("{} {:.3}", event.kind, event.t))
                .collect();
            let _ = writeln!(
                text,
                "  reference run {} missed {} frames; used, with its events: {}",
                missed.run,
                missed.frames_missed,
                events.join(", ")
            );
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TST-051A item 4 (Q-2363): the summary gives a kind counted differently with both sides' lists, and a kind
    /// paired by its text with the text.
    #[test]
    fn tst_051a_a_count_difference_is_summarised_with_both_lists() {
        let line = |cs: Vec<Event>, reference: Vec<Event>| {
            let reference = [Run {
                frames_missed: 0,
                events: reference,
            }];
            let outcome = compare::compare(&cs, &reference, [0.0, 10.0], &[]);
            outcome
                .differences
                .iter()
                .map(difference_line)
                .collect::<Vec<_>>()
        };
        let damage = |times: &[f64]| times.iter().map(|&t| Event::new(t, "damage")).collect::<Vec<_>>();
        assert_eq!(
            line(damage(&[1.067, 2.233, 3.367]), damage(&[1.0, 2.2, 3.3, 3.9])),
            [
                "count damage (reference run 1): CS 3 at 1.067, 2.233, 3.367 s, reference 4 at 1.000, 2.200, \
                 3.300, 3.900 s; not paired"
            ]
        );
        let used = |skill: &str| vec![Event::new(1.1, "skill_used").with_message(&format!("{skill} used"))];
        assert_eq!(
            line(used("Slash"), used("Pierce")),
            [
                "missing skill_used \"Pierce used\" (reference run 1): CS -, reference 1.100 s",
                "extra skill_used \"Slash used\" (reference run 1): CS 1.100 s, reference -",
            ]
        );
    }

    #[test]
    fn tst_050_matrix_rows_keep_their_other_keys_and_refuse_a_bad_window() {
        let matrix: Matrix = toml::from_str(
            "[[row]]\nid = 'w-r-early'\nline = 'warrior'\ncase = 'interrupt'\ninterrupter = 'R'\nduring = 'swing'\n\
             moment = 'early'\nview = 'follow'\nsequence = 'rr'\nwindow = [1.0, 4.5]\nnote = 'kept'\n",
        )
        .unwrap();
        let row = &matrix.rows[0];
        row.validate().unwrap();
        assert_eq!(row.folder(), "warrior/rr");
        assert_eq!(row.keys["interrupter"].as_str(), Some("R"));
        assert_eq!(row.keys["note"].as_str(), Some("kept"));
        assert!(
            row.selected(Some("w-r-early")) && row.selected(Some("rr")) && row.selected(Some("warrior/rr"))
        );
        assert!(!row.selected(Some("other")));
        let mut bad = row.clone();
        bad.window = Some([4.5, 1.0]);
        assert!(bad.validate().is_err());
        let mut bad = row.clone();
        bad.line = "../up".into();
        assert!(bad.validate().is_err());
        // The row's view is the follow view or click-to-move, and nothing else.
        assert_eq!(row.view().unwrap(), Some(View::Follow));
        let mut other = row.clone();
        other.keys.insert("view".into(), "click_to_move".into());
        assert_eq!(other.view().unwrap(), Some(View::ClickToMove));
        other.keys.insert("view".into(), "free".into());
        assert!(other.validate().is_err());
        other.keys.remove("view");
        assert_eq!(other.view().unwrap(), None);
    }

    /// TST-052: the matrix's `[matrix]` header and `[line.<name>]` tables are read; a row's line needs its table when
    /// there are any, and another version is refused.
    #[test]
    fn tst_052_the_matrix_header_and_line_tables_are_read() {
        let text = "[matrix]\nversion = 1\n\n[line.warrior]\nstart = 'a warrior'\ninstant_skill = 7\n\n\
                    [[row]]\nid = 'one'\nline = 'warrior'\nsequence = 'rr'\nwindow = [0, 2]\n";
        let matrix: Matrix = toml::from_str(text).unwrap();
        matrix.validate().unwrap();
        assert_eq!(matrix.lines["warrior"]["instant_skill"].as_integer(), Some(7));
        assert_eq!(matrix.rows.len(), 1);
        let other: Matrix = toml::from_str(&text.replace("line = 'warrior'", "line = 'mage'")).unwrap();
        assert!(other.validate().is_err());
        let later: Matrix = toml::from_str(&text.replace("version = 1", "version = 2")).unwrap();
        assert!(later.validate().is_err());
        assert!(
            toml::from_str::<Matrix>(
                &text.replace("[matrix]\nversion = 1", "[matrix]\nversion = 1\nmore = 1")
            )
            .is_err()
        );
    }

    /// TST-052: a row not recorded yet (`sequence = ""`, no window) is read and reported as not run; a sequence needs
    /// a window, and a window a sequence.
    #[test]
    fn tst_052_a_row_not_recorded_yet_is_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("matrix.toml"),
            "[[row]]\nid = 'later'\nline = 'warrior'\ncase = 'interrupt'\nview = 'follow'\nsequence = ''\n",
        )
        .unwrap();
        let out = dir.path().join("out");
        assert!(run(&root, dir.path(), &out, None).unwrap());
        let report: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out.join("report.json")).unwrap()).unwrap();
        assert_eq!(report["not_run"], 1);
        assert_eq!(report["rows"][0]["status"], "not run");
        assert_eq!(report["rows"][0]["reason"], "the row is not recorded yet");
        let matrix: Matrix =
            toml::from_str("[[row]]\nid = 'a'\nline = 'warrior'\nsequence = 'rr'\n[[row]]\nid = 'b'\nline = 'warrior'\nwindow = [0, 1]\n").unwrap();
        assert!(matrix.rows[0].validate().is_err());
        assert!(matrix.rows[1].validate().is_err());
    }

    /// TST-051: a row whose sequence has no `events.toml` is `not run`; one with a matrix row naming nothing is refused.
    #[test]
    fn tst_051_a_sequence_without_reference_events_is_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("warrior/rr")).unwrap();
        fs::write(
            root.join("matrix.toml"),
            "[[row]]\nid = 'one'\nline = 'warrior'\nsequence = 'rr'\nwindow = [0, 2]\n\
             [[row]]\nid = 'two'\nline = 'warrior'\nsequence = 'rr'\nwindow = [1, 2]\n",
        )
        .unwrap();
        let out = dir.path().join("report");
        assert!(run(&root, &dir.path().join("no-release"), &out, None).unwrap());
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        assert_eq!(report["not_run"], 2);
        assert_eq!(report["rows"][0]["status"], "not run");
        assert_eq!(report["rows"][1]["id"], "two");
        assert!(
            fs::read_to_string(out.join("summary.txt"))
                .unwrap()
                .contains("NOT RUN one (warrior/rr")
        );
        assert!(run(&root, &dir.path().join("no-release"), &out, Some("three")).is_err());
        // The rows of one sequence play it once, so they name one view.
        fs::write(
            root.join("matrix.toml"),
            "[[row]]\nid = 'one'\nline = 'warrior'\nsequence = 'rr'\nwindow = [0, 2]\nview = 'follow'\n\
             [[row]]\nid = 'two'\nline = 'warrior'\nsequence = 'rr'\nwindow = [1, 2]\nview = 'click_to_move'\n",
        )
        .unwrap();
        let error = run(&root, &dir.path().join("no-release"), &out, None)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("different views"), "{error}");
    }

    /// TST-051A: the recording's delay is the matrix's `[matrix] recording_delay`, one value for all rows, else the
    /// 0.067 s default; a value outside 0 to 0.5 s is refused.
    #[test]
    fn tst_051a_the_recording_delay_is_the_matrix_s_or_the_default() {
        let rows = "[[row]]\nid = 'one'\nline = 'warrior'\nsequence = 'rr'\nwindow = [0, 2]\n";
        let read = |header: &str| toml::from_str::<Matrix>(&format!("{header}{rows}")).unwrap();
        let given = read("[matrix]\nversion = 1\nrecording_delay = 0.05\n");
        given.validate().unwrap();
        assert_eq!(
            given.delay(),
            Delay {
                seconds: 0.05,
                source: "matrix"
            }
        );
        let default = Delay {
            seconds: 0.067,
            source: "default",
        };
        assert_eq!(read("").delay(), default);
        assert_eq!(read("[matrix]\nversion = 1\n").delay(), default);
        for bad in ["0.6", "-0.01", "nan", "inf"] {
            let matrix = read(&format!("[matrix]\nversion = 1\nrecording_delay = {bad}\n"));
            assert!(matrix.validate().is_err(), "{bad}");
        }
    }

    /// TST-051A: `--compare <earlier>` reads each sequence's saved CS line, its ends' blends included, from an
    /// earlier report and compares it again, with no release and nothing played; the report names the delay used.
    /// TST-051A: an event caused by a key on the boundary of two rows over one sequence is the later row's on both
    /// sides, though the reference's comes before the key less the recording's delay; the rows' windows are known when
    /// `--filter` selects one row only.
    #[test]
    fn tst_051a_an_input_event_is_compared_in_the_row_of_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let folder = root.join("warrior/rr");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            root.join("matrix.toml"),
            "[matrix]\nversion = 1\nrecording_delay = 0.067\n\
             [[row]]\nid = 'one'\nline = 'warrior'\nsequence = 'rr'\nwindow = [0, 4.5]\n\
             [[row]]\nid = 'two'\nline = 'warrior'\nsequence = 'rr'\nwindow = [4.5, 8]\n",
        )
        .unwrap();
        fs::write(
            folder.join("start.toml"),
            "[session.start.character]\nrace = 1\nclass = 1\nlevel = 2\nzone = 1\nposition = [5, 0, 5]\nheading = 0\n",
        )
        .unwrap();
        fs::write(
            folder.join("steps.toml"),
            "[session]\nrate = 30\n[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\n\
             [[step]]\nt = 4.5\naction = 'key'\nname = 'R'\n",
        )
        .unwrap();
        fs::write(
            folder.join("events.toml"),
            "version = 1\n[[run]]\nevents = [\n  { t = 1.08, kind = 'attack_on', step = 0 },\n  \
             { t = 4.53, kind = 'attack_off', step = 1 },\n]\n",
        )
        .unwrap();
        let earlier = dir.path().join("earlier");
        write_events(
            &earlier.join("warrior/rr/events.toml"),
            &[
                Event::new(1.0, "attack_on").with_step(0),
                Event::new(4.5, "attack_off").with_step(1),
            ],
        )
        .unwrap();
        let out = dir.path().join("again");
        assert!(compare_again(&root, &earlier, &out, None).unwrap());
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        assert_eq!(report["rows"][0]["outcome"]["compared"], 1, "{report}");
        assert_eq!(report["rows"][1]["outcome"]["compared"], 1, "{report}");
        assert!(compare_again(&root, &earlier, &out, Some("one")).unwrap());
    }

    #[test]
    fn tst_051a_compare_again_reads_an_earlier_report_s_cs_lines() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let folder = root.join("warrior/rr");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            root.join("matrix.toml"),
            "[matrix]\nversion = 1\nrecording_delay = 0.067\n\
             [[row]]\nid = 'one'\nline = 'warrior'\nsequence = 'rr'\nwindow = [0, 5]\n",
        )
        .unwrap();
        fs::write(
            folder.join("start.toml"),
            "[session.start.character]\nrace = 1\nclass = 1\nlevel = 2\nzone = 1\nposition = [5, 0, 5]\nheading = 0\n",
        )
        .unwrap();
        fs::write(
            folder.join("steps.toml"),
            "[session]\nrate = 30\n[[step]]\nt = 1.0\naction = 'key'\nname = 'R'\n",
        )
        .unwrap();
        // The recording shows the key's line 0.10 s after it and the stance 0.75 s after it.
        fs::write(
            folder.join("events.toml"),
            "version = 1\n[[run]]\nevents = [\n  { t = 1.10, kind = 'attack_on', step = 0 },\n  \
             { t = 1.75, kind = 'action_end' },\n]\n",
        )
        .unwrap();
        let earlier = dir.path().join("earlier");
        let saved = |end: Event| {
            write_events(
                &earlier.join("warrior/rr/events.toml"),
                &[Event::new(1.0, "attack_on").with_step(0), end],
            )
            .unwrap();
        };
        // CS's line: the key's line on its frame; the action ends 0.5 s after the key and blends 0.3 s more.
        saved(Event::new(1.5, "action_end").with_until(1.8));
        let out = dir.path().join("again");
        assert!(compare_again(&root, &earlier, &out, None).unwrap());
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        assert_eq!(report["rows"][0]["status"], "pass", "{report}");
        assert_eq!(report["recording_delay"]["seconds"], 0.067);
        assert_eq!(report["recording_delay"]["source"], "matrix");
        assert_eq!(report["compared_again"], earlier.display().to_string());
        let written = EventFile::read(&out.join("warrior/rr/events.toml")).unwrap();
        assert_eq!(written.runs[0].events[1].until, Some(1.8));
        assert!(
            fs::read_to_string(out.join("summary.txt"))
                .unwrap()
                .contains("Recording delay (TST-051A): 0.067 s (the matrix's recording_delay)")
        );
        // The same line saved without its blend ends 0.15 s too soon.
        saved(Event::new(1.5, "action_end"));
        assert!(!compare_again(&root, &earlier, &out, None).unwrap());
    }
}
