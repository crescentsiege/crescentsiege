//! TST-050, TST-051 (Q-2322, Q-2324): the played-sequence runner, `--run-sequences <root>`.
//!
//! `<root>` holds `matrix.toml`, whose `[[row]]` tables name a class line, a sequence and a window, and
//! `<line>/<sequence>/{start.toml,steps.toml,events.toml}`. Each sequence a selected row names is played once with the
//! session replay against the embedded server, on the replay's virtual clock; CS's event line is recorded from the
//! client's own state and written as `<report>/<line>/<sequence>/events.toml`, then compared with the reference runs of
//! the sequence's `events.toml` over each row's window. `<report>/report.json` and `summary.txt` give each row's
//! verdict. TST-051A (Q-2346): the reference times lose the recording's delay first, the matrix's `recording_delay`
//! or [`DEFAULT_RECORDING_DELAY`]; `--compare <report>` compares an earlier report's CS lines again, playing nothing.
//! TST-051 (Q-2552): a row whose play leaves a swing uncovered by chance is compared with a play of its sequence with
//! the swing clips of the row's first take that names them, written as `<line>/<sequence>/replay-<take>/events.toml`.
//! TST-051 (Q-2562): a row that fails where no take names its swing clips is played again with each order of the
//! weapon's clips for its swings, at most 16 plays, each written as `<line>/<sequence>/order-<clips>/events.toml`; it
//! passes when one of them does.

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
        BRIEF_REST, DEFAULT_RECORDING_DELAY, DRAW_LATENESS, Difference, EdgePair, HIT_SIDE, MAX_ORDERS,
        MAX_RECORDING_DELAY, OTHER_LIMIT, Outcome, PROJECTILE_EARLINESS, SERVER_ANSWER, SHORT_REST,
        SPAN_CLOSE_TOLERANCE, START_LATENESS, STEP_LIMIT, SWING_CLIPS,
    },
    events::{Event, EventFile, FRAME, Run},
    record::{EventRecorder, STEP_WINDOW},
};
use super::{
    super::Content,
    Target, live,
    model::{self, Action, Recording},
    report, server,
    smoke::warnings::{self, RawPlaceholder, Warnings},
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
    /// TST-051 (Q-2552): the play of the sequence with a take's swing clips that the row's verdict and outcome are
    /// from, when its first play left a swing uncovered.
    #[serde(skip_serializing_if = "Option::is_none")]
    replayed: Option<Replayed>,
    /// TST-051 (Q-2562): the plays of the sequence with orders of the swing clips, when the row failed and no take
    /// names its clips: the play the row's verdict and outcome are from.
    #[serde(skip_serializing_if = "Option::is_none")]
    ordered: Option<Ordered>,
    /// TST-057, STR-013: the texts that kept a placeholder while the row's sequence played, which fail the row.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    raw_placeholders: Vec<RawPlaceholder>,
}

/// TST-057, STR-013: the verdict of a row whose sequence's plays left texts with raw placeholders, `found`: a failure
/// naming each before any `reason` the row had; without any, the row's own `status` and `reason`.
fn raw_placeholder_verdict(
    status: &'static str,
    reason: Option<String>,
    found: &[RawPlaceholder],
) -> (&'static str, Option<String>) {
    if found.is_empty() {
        return (status, reason);
    }
    let why = warnings::reason(found);
    (
        "fail",
        Some(match reason {
            Some(earlier) => format!("{why}; {earlier}"),
            None => why,
        }),
    )
}

/// TST-051 (Q-2562): a row played again with each order of the weapon's swing clips for its swings: "the row passes
/// when one of them does; the report names that order. When none does, it shows the play with the fewest differences."
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Ordered {
    /// The clips of the row's swings in the order the row's verdict is from: the first that passed, else the play with
    /// the fewest differences (the first of equals).
    clips: Vec<String>,
    /// Every clip that play fixed from the sequence's start, the row's swings' after the ones its first play drew.
    played: Vec<String>,
    passed: bool,
    /// The row's swings while moving, which keep their one clip in every order.
    moving: usize,
    /// The plays compared, stopping at the first that passed; the orders to try (at most 16); and how many there are.
    tried: usize,
    orders: usize,
    all: usize,
    /// The play's CS line, under the report.
    events: String,
    /// The first play's verdict, and its differences.
    first_status: &'static str,
    first_differences: usize,
}

/// TST-051 (Q-2562): what one play of a row with an order of its swings' clips gave.
#[derive(Debug)]
enum OrderPlay {
    /// Its comparison, and where its CS line was written.
    Compared(Box<Outcome>, String),
    /// Compared again, the earlier report holds no such play.
    Missing,
    Failed(String),
}

/// TST-051 (Q-2562): the plays of a row with its orders of the clips: the plays compared, and the order (by its index)
/// and comparison the row's verdict is from: the first that passed, else the one with the fewest differences, the
/// first of equals. A play that does not run ends the trial with its error.
#[derive(Debug, Default)]
struct OrderTrial {
    tried: usize,
    passed: bool,
    best: Option<(usize, Outcome, String)>,
    failed: Option<String>,
}

/// TST-051 (Q-2562): plays a row with each of `orders` in turn by `play`, stopping at the first that passes: "the
/// runner plays it again with each order of the weapon's swing clips for the row's swings, at most 16 plays, and the
/// row passes when one of them does". A play missing from an earlier report is passed over.
fn try_orders(orders: &[Vec<String>], mut play: impl FnMut(&[String]) -> OrderPlay) -> OrderTrial {
    let mut trial = OrderTrial::default();
    for (index, order) in orders.iter().enumerate() {
        match play(order) {
            OrderPlay::Compared(outcome, file) => {
                trial.tried += 1;
                let passed = outcome.status == compare::Status::Pass;
                let fewer = trial
                    .best
                    .as_ref()
                    .is_none_or(|(_, best, _)| outcome.differences.len() < best.differences.len());
                if passed || fewer {
                    trial.best = Some((index, *outcome, file));
                }
                if passed {
                    trial.passed = true;
                    break;
                }
            }
            OrderPlay::Missing => {}
            OrderPlay::Failed(error) => {
                trial.failed = Some(error);
                break;
            }
        }
    }
    trial
}

/// TST-051 (Q-2552): a row compared with a play of its sequence with the swing clips of its first take that names
/// them, in their order: that play counts.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Replayed {
    /// The take (from 1) whose clips were played, and the clips.
    run: usize,
    clips: Vec<String>,
    /// The play's CS line, under the report.
    events: String,
    /// The first play's verdict, and the number of CS events it left uncovered.
    first_status: &'static str,
    first_not_covered: usize,
}

/// TST-051 (Q-2552): a sequence's play with a take's swing clips: its CS line and where it was written; none, as the
/// earlier report compared again holds none; or why it did not play.
enum Replay {
    Ran { events: Vec<Event>, file: String },
    Missing(String),
    Failed(String),
}

/// TST-051 (Q-2552): where a play of the sequence in `folder` with take `run`'s swing clips writes its CS line.
#[cfg(test)]
fn replay_file(folder: &str, run: usize) -> PathBuf {
    play_file(folder, &replay_name(run))
}

/// TST-051 (Q-2552): the folder of a play with take `run`'s swing clips.
fn replay_name(run: usize) -> String {
    format!("replay-{run}")
}

/// TST-051 (Q-2562): the folder of a play whose own swings are fixed to `clips` from the sequence's start.
fn order_name(clips: &[String]) -> String {
    format!("order-{}", clips.concat())
}

/// TST-051 (Q-2552, Q-2562): where a play of the sequence in `folder` named `name` writes its CS line.
fn play_file(folder: &str, name: &str) -> PathBuf {
    Path::new(folder).join(name).join("events.toml")
}

/// TST-051 (Q-2552): the swing clips `clips` as the indexes the hook gives the own swings: `a` and `b` are the swing
/// row's variants 0 and 1 ([`CLIP_MAPPING`]).
fn swing_variants(clips: &[String]) -> Result<Vec<u16>> {
    clips
        .iter()
        .map(|clip| match clip.as_str() {
            "a" => Ok(0),
            "b" => Ok(1),
            other => Err(format!("swing clip {other:?} is not \"a\" or \"b\"").into()),
        })
        .collect()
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
    let events = cs_line(&earlier.join(folder).join("events.toml"))?;
    let (recording, _) = Recording::read_sequence(path, id)?;
    let steps = recording.steps.iter().map(|step| step.t).collect();
    Ok((events, steps))
}

/// A CS line a run wrote to `file`: its one `[[run]]`'s events.
fn cs_line(file: &Path) -> Result<Vec<Event>> {
    let saved = EventFile::read(file)?;
    let [run] = saved.runs.as_slice() else {
        return Err(format!(
            "{}: a CS line has one [[run]], not {}",
            file.display(),
            saved.runs.len()
        )
        .into());
    };
    Ok(run.events.clone())
}

/// TST-051 (Q-2552, Q-2562): the sequence of `row` in the sequences' `root` played again with the own swings' clips
/// fixed to `clips`, in their order (a swing past them draws as always), its CS line written to `out` under the play's
/// `name` ([`play_file`]); compared again (`--compare`), the line an earlier report wrote there, if it holds one.
/// `source` and `gpu` are the run's, opened on first use.
fn replay_sequence(
    lines: Lines<'_>,
    (root, out): (&Path, &Path),
    row: &Row,
    (name, clips): (&str, &[String]),
    (source, gpu): (&mut Option<Arc<Content>>, &mut Option<GpuDevice>),
    notes: &mut Vec<String>,
) -> Replay {
    let folder = row.folder();
    let file = play_file(&folder, name);
    let events = match lines {
        Lines::Again(earlier) => {
            let saved = earlier.join(&file);
            if !saved.is_file() {
                return Replay::Missing(format!(
                    "the earlier report holds no play with these clips ({})",
                    saved.display()
                ));
            }
            cs_line(&saved)
        }
        Lines::Play(release, every) => {
            let content = match source.clone() {
                Some(content) => Ok(content),
                None => Content::open(release),
            };
            if let Ok(content) = &content {
                *source = Some(Arc::clone(content));
            }
            let frames = every.map(|every| (out.join(&folder).join(name).join("frames"), every));
            content.and_then(|content| {
                let id = format!("{}-{}", row.line, row.sequence);
                let (events, _) = play(
                    &root.join(&folder),
                    id,
                    row.view()?,
                    (root, release),
                    (content, frames, clips),
                    gpu,
                    notes,
                )?;
                Ok(events)
            })
        }
    };
    match events.and_then(|events| {
        write_events(&out.join(&file), &events)?;
        Ok(events)
    }) {
        Ok(events) => Replay::Ran {
            events,
            file: file.display().to_string(),
        },
        Err(error) => Replay::Failed(error.to_string()),
    }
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
    // TST-057, STR-013: the texts that kept a placeholder while each sequence played, by its folder.
    let raw = Warnings::raw_placeholders();
    let dispatch = raw.run_dispatch();
    let _log = tracing::dispatcher::set_default(&dispatch);
    let mut placeholders: BTreeMap<String, Vec<RawPlaceholder>> = BTreeMap::new();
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
            let (read, found) = raw.watch(|| match lines {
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
                            (content, frames, &[][..]),
                            &mut gpu,
                            &mut report.notes,
                        )?;
                        Ok((reference, events, steps))
                    })
                }
            });
            warnings::merge(placeholders.entry(folder.clone()).or_default(), found);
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
        sequences: Vec::new(),
    };
    // TST-051 (Q-2552, Q-2562): the plays with fixed swing clips, by sequence and play (a take's clips or an order of
    // them), each played once for all its rows.
    let mut replays: BTreeMap<(String, String), Replay> = BTreeMap::new();
    for row in rows {
        let played_row = match row.window {
            Some(window) if row.recorded() => played.get(&row.folder()).map(|played| (played, window)),
            _ => None,
        };
        let mut replayed = None;
        let mut ordered = None;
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
                let compared = |events: &[Event]| {
                    compare::compare_delayed(events, reference, window, others, steps, delay.seconds)
                };
                let outcome = compared(events.as_slice());
                // TST-051 (Q-2552): a swing left uncovered by chance: the play with the clips of the row's first take
                // that names them counts.
                match (outcome.replay.clone(), outcome.orders.clone()) {
                    (None, None) => (outcome.status.name(), None, Some(outcome)),
                    // TST-051 (Q-2562): a failing row whose takes name no swing clip: each order of the clips is
                    // played until one passes.
                    (None, Some(orders)) => {
                        let trial = try_orders(&orders.orders, |order| {
                            let clips = orders.queue(order);
                            let name = order_name(&clips);
                            let replay = replays.entry((row.folder(), name.clone())).or_insert_with(|| {
                                let mut notes = Vec::new();
                                let (replay, found) = raw.watch(|| {
                                    replay_sequence(
                                        lines,
                                        (root, out),
                                        &row,
                                        (name.as_str(), clips.as_slice()),
                                        (&mut source, &mut gpu),
                                        &mut notes,
                                    )
                                });
                                warnings::merge(placeholders.entry(row.folder()).or_default(), found);
                                if let Some(sequence) = sequences
                                    .iter_mut()
                                    .find(|sequence| sequence.sequence == row.folder())
                                {
                                    sequence.notes.append(&mut notes);
                                }
                                replay
                            });
                            match replay {
                                Replay::Ran { events, file } => {
                                    OrderPlay::Compared(Box::new(compared(events.as_slice())), file.clone())
                                }
                                Replay::Missing(_) => OrderPlay::Missing,
                                Replay::Failed(error) => OrderPlay::Failed(error.clone()),
                            }
                        });
                        let failed = trial.failed.map(|error| {
                            format!(
                                "the sequence did not play again with an order of the swing clips {}: {error}",
                                SWING_CLIPS.join(", ")
                            )
                        });
                        match trial.best {
                            Some((index, again, events)) => {
                                let clips = orders.orders.get(index).cloned().unwrap_or_default();
                                ordered = Some(Ordered {
                                    played: orders.queue(&clips),
                                    clips,
                                    moving: orders.moving,
                                    passed: trial.passed,
                                    tried: trial.tried,
                                    orders: orders.orders.len(),
                                    all: orders.all,
                                    events,
                                    first_status: outcome.status.name(),
                                    first_differences: outcome.differences.len(),
                                });
                                (again.status.name(), failed, Some(again))
                            }
                            None => (
                                if failed.is_some() {
                                    "fail"
                                } else {
                                    outcome.status.name()
                                },
                                Some(failed.unwrap_or_else(|| {
                                    "not played again: the earlier report holds no play with an order of the \
                                     swing clips"
                                        .to_owned()
                                })),
                                Some(outcome),
                            ),
                        }
                    }
                    (Some(asked), _) => {
                        let name = replay_name(asked.run);
                        let replay = replays.entry((row.folder(), name.clone())).or_insert_with(|| {
                            let mut notes = Vec::new();
                            let (replay, found) = raw.watch(|| {
                                replay_sequence(
                                    lines,
                                    (root, out),
                                    &row,
                                    (name.as_str(), asked.clips.as_slice()),
                                    (&mut source, &mut gpu),
                                    &mut notes,
                                )
                            });
                            warnings::merge(placeholders.entry(row.folder()).or_default(), found);
                            if let Some(sequence) = sequences
                                .iter_mut()
                                .find(|sequence| sequence.sequence == row.folder())
                            {
                                sequence.notes.append(&mut notes);
                            }
                            replay
                        });
                        match replay {
                            Replay::Ran { events, file } => {
                                let again = compared(events.as_slice());
                                replayed = Some(Replayed {
                                    run: asked.run,
                                    clips: asked.clips.clone(),
                                    events: file.clone(),
                                    first_status: outcome.status.name(),
                                    first_not_covered: outcome.not_covered.len(),
                                });
                                (again.status.name(), None, Some(again))
                            }
                            Replay::Failed(error) => (
                                "fail",
                                Some(format!(
                                    "the sequence did not play again with the swing clips {} of reference run {}: \
                                     {error}",
                                    asked.clips.join(", "),
                                    asked.run
                                )),
                                Some(outcome),
                            ),
                            Replay::Missing(why) => (
                                outcome.status.name(),
                                Some(format!("not played again: {why}")),
                                Some(outcome),
                            ),
                        }
                    }
                }
            }
        };
        // TST-057, STR-013: a text that kept a placeholder while the row's sequence played (its first play, or a play
        // again for this row or an earlier one) fails the row.
        let raw_placeholders = placeholders.get(&row.folder()).cloned().unwrap_or_default();
        let (status, reason) = raw_placeholder_verdict(status, reason, &raw_placeholders);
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
            replayed,
            ordered,
            raw_placeholders,
        });
    }
    report.sequences = sequences;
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

/// TST-050: when a step ends: a key's or a click's release (its `t` plus its `hold`), a drag's end (its `t` plus its
/// `duration`), else its `t`.
fn step_end(step: &model::Step) -> f64 {
    let length = match &step.action {
        Action::Key { hold, .. } => Some(*hold),
        Action::Click { hold, .. } | Action::Dclick { hold, .. } | Action::Rclick { hold, .. } => *hold,
        Action::Drag { duration, .. } => *duration,
        _ => None,
    };
    step.t + length.unwrap_or_default()
}

/// TST-050 (Q-2556): the script time a played sequence runs and writes frames to: the latest end of any of its `steps`
/// ([`step_end`]) plus its `tail` ([`DEFAULT_TAIL`] without one), so the tail counts from the last release.
fn play_end(steps: &[model::Step], tail: Option<f64>) -> f64 {
    steps.iter().map(step_end).fold(0.0, f64::max) + tail.unwrap_or(DEFAULT_TAIL)
}

/// Plays the sequence in `folder` in `view` (the start's own without one) against the embedded server, from the
/// sequences' `root` with the content `release`, and returns CS's event line and the `t` of each step. TST-051
/// (Q-2552): with `clips`, the own swings play them in their order, and a swing past them draws as always.
fn play(
    folder: &Path,
    id: String,
    view: Option<View>,
    (root, release): (&Path, &Path),
    (source, frames, clips): (Arc<Content>, Option<(PathBuf, f64)>, &[String]),
    gpu: &mut Option<GpuDevice>,
    notes: &mut Vec<String>,
) -> Result<(Vec<Event>, Vec<f64>)> {
    let (recording, tail) = Recording::read_sequence(folder, id)?;
    let steps: Vec<f64> = recording.steps.iter().map(|step| step.t).collect();
    let end = play_end(&recording.steps, tail);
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
        // TST-051 (Q-2552): a replay gives the own swings a take's clips, from the sequence's start. The runner's
        // choice: the client in play always draws (Q-2376).
        if !clips.is_empty() {
            let variants = swing_variants(clips)?;
            let fixed = live
                .front
                .world_entities_mut()
                .is_some_and(|store| store.fix_own_swing_clips(variants));
            if !fixed {
                return Err("a replay's swing clips need the own character in the world".into());
            }
            notes.push(format!(
                "played again with the own swings' clips {} in their order, then drawn (Q-2552, Q-2562)",
                clips.join(", ")
            ));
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
            "; from {from}: CS {cs:.3} s{span}, reference {reference:.3} s, limit {limit:.3} s"
        );
        // Q-2560: the takes' range, which CS lies outside of by more than the limit.
        if let Some([low, high]) = difference.range {
            let _ = write!(line, "; the takes {low:.3} to {high:.3} s");
        }
    }
    line
}

/// TST-051A item 5 (Q-2576): the summary's line for a pair made across a window's edge: the edge and its time, the
/// kind, and each side's time, the one outside the window named so.
fn edge_line(pair: &EdgePair) -> String {
    let side = |outside: bool| if outside { "outside" } else { "inside" };
    format!(
        "paired across the window's {} at {:.3} s (Q-2576): {} (reference run {}): CS {:.3} s {}, reference {:.3} s {}",
        pair.edge,
        pair.at,
        pair.event,
        pair.run,
        pair.cs_t,
        side(pair.outside == "cs"),
        pair.reference_t,
        side(pair.outside == "reference")
    )
}

/// TST-051 (Q-2562): the summary's line for a row played with orders of the clips: which order passed, or which play
/// is shown, how many plays were tried of how many orders, and, past 16, which orders those are.
/// TST-051 (Q-2562): `moving` swings while moving of a row played with each order of the clips.
fn moving_line(moving: usize) -> String {
    format!(
        "its {moving} swings while moving keep their one clip in every order, as there is nothing to try for them"
    )
}

fn ordered_line(ordered: &Ordered) -> String {
    let mut line = format!(
        "played again with each order of the swing clips {} for its {} swings (Q-2562): {} plays tried of {} orders",
        SWING_CLIPS.join(", "),
        ordered.clips.len(),
        ordered.tried,
        ordered.orders
    );
    if ordered.moving > 0 {
        let _ = write!(line, "; {}", moving_line(ordered.moving));
    }
    if ordered.all > ordered.orders {
        let _ = write!(
            line,
            " (the first {MAX_ORDERS} of {}: counted in base {} with the row's first swing changing fastest, its \
             later swings keep clip {})",
            ordered.all,
            SWING_CLIPS.len(),
            SWING_CLIPS.first().copied().unwrap_or_default()
        );
    }
    let first = format!(
        "the first play was {} with {} differences",
        ordered.first_status, ordered.first_differences
    );
    if ordered.passed {
        let _ = write!(
            line,
            "; the order {} passed and counts, {first} ({})",
            ordered.clips.join(", "),
            ordered.events
        );
    } else {
        let _ = write!(
            line,
            "; none passed, and the play with the fewest differences is shown, the order {}, {first} ({})",
            ordered.clips.join(", "),
            ordered.events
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
         Takes (TST-051A item 6, Q-2550): the reference runs are grouped by their own count of every kind, \
         action_end and action_start included, and takes of equal counts are two groups where an action_start or \
         action_end lies on different sides of an own hit (damage, miss or skill_used) that both show, more than \
         {HIT_SIDE:.3} s from it in each (Q-2559); CS is compared with each group whose counts are its own once its \
         joins left over (item 7) are out, by that group's times alone, and the row passes when one group passes. \
         Where the group's runs differ in a time, CS's must lie between the earliest and the latest of them, or \
         outside by no more than the limit; no other widening is allowed (TST-051, Q-2560). When none passes, the \
         row fails with the differences of the group with the fewest per run compared (the first of equals); when \
         no group has CS's counts, of any group. Of the groups with CS's counts only those that leave the fewest CS events uncovered are asked \
         (Q-2551).\n\
         Joins (TST-051A item 7): where one standing swing follows another on the frame it ends, CS's line has an \
         action_end and an action_start marked join; a join a reference run's line lacks is left out of that run's \
         comparison and counts, and one it has is a reference action_end and the action_start after it, the end \
         within {:.3} s of the join's end and its blend, the start within it of the join's start (up to \
         {START_LATENESS:.3} s more later).\n\
         Short rests (TST-051A item 9, Q-2437): on both sides an action_end and the next action_start less than \
         {SHORT_REST:.3} s apart, as recorded, are taken out and the two actions count as one; a join is item 7's. \
         In CS an action_start before the last action_end's blend has ended, or within {SPAN_CLOSE_TOLERANCE:.3} s \
         after, is no rest either (Q-2535). A rest that only one side shows is no difference while it lasts less \
         than {BRIEF_REST:.3} s, in a reference run from its action_end, in CS from the end of the blend, to the next \
         action_start or sit_start: where one side has more ends or starts, such rests are left out of it as item 7's \
         joins are. A bow's draw cut within {DRAW_LATENESS:.3} s of its start, before it shows, is taken out of CS's \
         line (Q-2561).\n\
         Windows: an event that names a step is compared in the row whose window holds its step's key, on both \
         sides and whatever its own time; any other event, or one whose key lies in no row's window, in the row \
         whose window holds its time. At a window's end or start, an event inside it with no partner there is \
         paired with one of its kind on the other side that lies outside the window and belongs to no row's window, \
         when the two are within their limit of each other (a start's lateness, a periodic tick's or a projectile's \
         earliness and an end's blend included); both then count as inside, for the takes' groups too. Without such \
         a partner the event is extra or missing, however near the edge it lies (Q-2576).\n\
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
         Clips: {CLIP_MAPPING} A swing whose clip no reference run's same swing plays is left uncovered with its \
         start, its hits up to the next skill_used, cast_started or action_start, its end before that, and the \
         action_start that follows its end without a step; the row is then compared with a play of the sequence \
         with the swing clips of its first reference run that names them, in their order, a swing past them drawn \
         (TST-051, Q-2552). Where no reference run names its clips and the row fails, it is played again with each \
         order of the clips {clips} for its swings, at most {MAX_ORDERS} plays, the swings before its own keeping the \
         clips the first play drew, and passes when one of them does; when none does, the play with the fewest \
         differences is shown (Q-2562).\n\
         Projectiles (TST-051A item 12, Q-2554): CS's damage, miss or mp_used that answers a ProjectileHit, \
         marked projectile, may come up to {PROJECTILE_EARLINESS:.3} s earlier than its limit allows, never later.\n\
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
        clips = SWING_CLIPS.join(", "),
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
        // TST-051 (Q-2552): the play the row is compared with when a swing's clip left the first one uncovered.
        if let Some(replayed) = &row.replayed {
            let _ = writeln!(
                text,
                "  played again with the swing clips of reference run {}, {} in their order (Q-2552): the first play \
                 left {} CS events of a swing uncovered by chance and was {}; this play counts ({})",
                replayed.run,
                replayed.clips.join(", "),
                replayed.first_not_covered,
                replayed.first_status,
                replayed.events
            );
        } else if let Some(replay) = &outcome.replay {
            let _ = writeln!(
                text,
                "  not played again: a play with the swing clips of reference run {}, {} in their order, would cover \
                 the swing left uncovered by chance (Q-2552)",
                replay.run,
                replay.clips.join(", ")
            );
        }
        // TST-051 (Q-2562): the plays with orders of the clips when no take names them.
        if let Some(ordered) = &row.ordered {
            let _ = writeln!(text, "  {}", ordered_line(ordered));
        } else if let Some(orders) = &outcome.orders {
            let _ = writeln!(
                text,
                "  not played again: no reference run names its swing clips; plays with {} orders of the clips {} for \
                 its {} swings would be tried (Q-2562)",
                orders.orders.len(),
                SWING_CLIPS.join(", "),
                orders.swings
            );
            if orders.moving > 0 {
                let _ = writeln!(text, "  {}", moving_line(orders.moving));
            }
        }
        let runs = |takes: &[usize]| takes.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
        if outcome.groups.len() > 1 {
            let groups: Vec<_> = outcome.groups.iter().map(|group| runs(&group.takes)).collect();
            let _ = writeln!(
                text,
                "  reference runs grouped by their own counts: {}",
                groups.join("; ")
            );
        }
        if let Some(nearest) = outcome.nearest {
            let _ = writeln!(
                text,
                "  no group of reference runs holds CS's count of every kind; the nearest, runs {}, differs by {} \
                 events:",
                runs(&outcome.takes),
                nearest.counted
            );
        } else if outcome.takes.len() < outcome.runs {
            let fitting = outcome.groups.iter().filter(|group| group.counted == 0).count();
            let _ = writeln!(
                text,
                "  compared with reference runs {} of {}: {}",
                runs(&outcome.takes),
                outcome.runs,
                if outcome.status == compare::Status::Fail && fitting > 1 {
                    "of the groups whose count of every kind is CS's, none passes, and this one has the fewest \
                     differences"
                } else {
                    "a group whose count of every kind is CS's"
                }
            );
        }
        // TST-051A item 5 (Q-2576): the pairs made across the window's edges.
        for pair in &outcome.edge_pairs {
            let _ = writeln!(text, "  {}", edge_line(pair));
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

    /// TST-057, STR-013: a row whose sequence's plays left a text with a placeholder the formatter could not fill
    /// fails, `report.json` and its reason naming the placeholder, the argument and the string before any reason the
    /// row had; the sightings of two plays add up. A row whose plays filled every placeholder keeps its verdict.
    #[test]
    fn tst_057_str_013_a_raw_placeholder_fails_the_row() {
        // The formatter's warning is reached by other tests too (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::tst_057_str_013_a_raw_placeholder_fails_the_row"
        )) {
            return;
        }
        use cs_formats::strings::format::{Formatter, Value as Argument};

        let en = Formatter::new("en");
        let raw = Warnings::raw_placeholders();
        let dispatch = raw.run_dispatch();
        let _log = tracing::dispatcher::set_default(&dispatch);
        // A play of the sequence that shows a synthetic text, whose `{gold}` it gives `gold`.
        let play = |gold: Option<Argument<'static>>| {
            raw.watch(|| en.format_text("hud.synthetic.gold", "{gold} gold", |_| gold))
                .1
        };
        let why = "raw placeholder (STR-013): {gold} (argument gold, missing) in string hud.synthetic.gold, 2 times";
        let mut found = play(None);
        warnings::merge(&mut found, play(None));
        assert_eq!(
            raw_placeholder_verdict("pass", None, &found),
            ("fail", Some(why.to_owned()))
        );
        assert_eq!(
            raw_placeholder_verdict("fail", Some("the sequence did not play: boom".into()), &found),
            ("fail", Some(format!("{why}; the sequence did not play: boom")))
        );
        let matrix: Matrix =
            toml::from_str("[[row]]\nid = 'one'\nline = 'warrior'\nsequence = 'rr'\nwindow = [0, 2]\n")
                .unwrap();
        let (status, reason) = raw_placeholder_verdict("pass", None, &found);
        let json = serde_json::to_value(RowReport {
            row: matrix.rows[0].clone(),
            status,
            reason,
            outcome: None,
            replayed: None,
            ordered: None,
            raw_placeholders: found,
        })
        .unwrap();
        assert_eq!(json["status"], "fail", "{json}");
        assert_eq!(
            json["raw_placeholders"],
            serde_json::json!([{
                "argument": "gold",
                "placeholder": "{gold}",
                "kind": "none",
                "string_id": "hud.synthetic.gold",
                "text": "{gold} gold",
                "count": 2,
            }]),
            "{json}"
        );

        let filled = play(Some(Argument::UInt(5)));
        assert!(filled.is_empty(), "{filled:?}");
        assert_eq!(raw_placeholder_verdict("pass", None, &filled), ("pass", None));
        assert_eq!(
            raw_placeholder_verdict("not covered", Some("late".into()), &filled),
            ("not covered", Some("late".into()))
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

    /// TST-051A item 5 (Q-2576): CS's fifth damage line at 5.367 s lies inside the window [1, 5.4), the take's at
    /// 5.470 s, 5.403 s less the delay, just outside: they are paired across the window's end and the row passes.
    /// `report.json` names the pair and `summary.txt` says so on the row. With the take's fifth at 5.667 s, past the
    /// limit, the row fails and names none.
    #[test]
    fn tst_051a_q_2576_the_report_names_a_pair_across_the_window_s_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let folder = root.join("mage/swing");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            root.join("matrix.toml"),
            "[matrix]\nversion = 1\nrecording_delay = 0.067\n\
             [[row]]\nid = 'one'\nline = 'mage'\nsequence = 'swing'\nwindow = [1, 5.4]\n",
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
        let take = |fifth: f64| {
            let hits: String = [1.467, 2.467, 3.467, 4.467, fifth]
                .iter()
                .map(|t| format!("  {{ t = {t}, kind = 'damage' }},\n"))
                .collect();
            fs::write(
                folder.join("events.toml"),
                format!(
                    "version = 1\n[[run]]\nevents = [\n  {{ t = 1.067, kind = 'attack_on', step = 0 }},\n{hits}]\n"
                ),
            )
            .unwrap();
        };
        let earlier = dir.path().join("earlier");
        let mut line = vec![Event::new(1.0, "attack_on").with_step(0)];
        line.extend([1.4, 2.4, 3.4, 4.4, 5.367].map(|t| Event::new(t, "damage")));
        write_events(&earlier.join("mage/swing/events.toml"), &line).unwrap();
        let out = dir.path().join("again");
        take(5.47);
        assert!(compare_again(&root, &earlier, &out, None).unwrap());
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        let row = &report["rows"][0];
        assert_eq!(row["status"], "pass", "{report}");
        let pair = &row["outcome"]["edge_pairs"][0];
        assert_eq!(pair["run"], 1, "{report}");
        assert_eq!(pair["event"], "damage");
        assert_eq!(pair["edge"], "end");
        assert_eq!(pair["outside"], "reference");
        assert_eq!(pair["at"], 5.4);
        assert_eq!(pair["cs_t"], 5.367);
        assert!(
            (pair["reference_t"].as_f64().unwrap() - 5.403).abs() < 1e-9,
            "{report}"
        );
        let summary = fs::read_to_string(out.join("summary.txt")).unwrap();
        assert!(
            summary.contains(
                "  paired across the window's end at 5.400 s (Q-2576): damage (reference run 1): CS 5.367 s inside, \
                 reference 5.403 s outside"
            ),
            "{summary}"
        );
        take(5.667);
        assert!(!compare_again(&root, &earlier, &out, None).unwrap());
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        assert!(
            report["rows"][0]["outcome"].get("edge_pairs").is_none(),
            "{report}"
        );
        assert!(
            !fs::read_to_string(out.join("summary.txt"))
                .unwrap()
                .contains("paired across the window's")
        );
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

    /// TST-051 (Q-2552): the swing clips a replay gives the own swings are the swing row's variants, `a` 0 and `b` 1,
    /// in their order; another name is refused.
    #[test]
    fn tst_051_q_2552_a_replay_s_clips_are_the_swing_row_s_variants() {
        let clips = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        assert_eq!(swing_variants(&clips(&["b", "a", "b"])).unwrap(), [1, 0, 1]);
        assert!(swing_variants(&clips(&[])).unwrap().is_empty());
        assert!(swing_variants(&clips(&["a", "c"])).is_err());
        assert_eq!(
            replay_file("dagger/swing", 2),
            Path::new("dagger/swing/replay-2/events.toml")
        );
    }

    /// TST-051 (Q-2552): compared again, a row whose saved line leaves a swing uncovered (CS drew clip `a`, the take
    /// plays `b`) is compared with the earlier report's play with the take's clips, and that play counts: a line of
    /// the same times passes with nothing uncovered, one whose damage comes 0.3 s late fails though the first line
    /// passed on what it covered. The summary says the row was played again and with which clips, and the line is
    /// written under the new report. Without such a play the row keeps the first line's verdict and says no play was
    /// compared.
    #[test]
    fn tst_051_q_2552_a_row_with_a_swing_left_uncovered_counts_the_play_with_the_take_s_clips() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let folder = root.join("dagger/swing");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            root.join("matrix.toml"),
            "[matrix]\nversion = 1\nrecording_delay = 0.067\n\
             [[row]]\nid = 'one'\nline = 'dagger'\nsequence = 'swing'\nwindow = [0, 5]\n",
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
        fs::write(
            folder.join("events.toml"),
            "version = 1\n[[run]]\nevents = [\n  { t = 1.07, kind = 'attack_on', step = 0 },\n  \
             { t = 1.07, kind = 'action_start', step = 0, clip = 'b' },\n  { t = 1.5, kind = 'damage' },\n  \
             { t = 2.0, kind = 'action_end' },\n]\n",
        )
        .unwrap();
        let swing = |clip: &str, damage: f64, end: f64| {
            vec![
                Event::new(1.0, "attack_on").with_step(0),
                Event::new(1.0, "action_start").with_step(0).with_clip(clip),
                Event::new(damage, "damage"),
                Event::new(end, "action_end").with_until(end + 0.067),
            ]
        };
        let earlier = dir.path().join("earlier");
        write_events(&earlier.join("dagger/swing/events.toml"), &swing("a", 1.3, 1.6)).unwrap();
        let out = dir.path().join("again");
        let read = || -> (serde_json::Value, String) {
            (
                serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap(),
                fs::read_to_string(out.join("summary.txt")).unwrap(),
            )
        };
        // No play with the take's clips: the first line's verdict, on what it covers.
        assert!(compare_again(&root, &earlier, &out, None).unwrap());
        let (report, summary) = read();
        let row = &report["rows"][0];
        assert_eq!(row["status"], "pass", "{report}");
        assert!(row.get("replayed").is_none(), "{report}");
        assert_eq!(row["outcome"]["replay"]["run"], 1, "{report}");
        assert_eq!(row["outcome"]["replay"]["clips"][0], "b", "{report}");
        assert_eq!(row["outcome"]["not_covered"].as_array().unwrap().len(), 3);
        assert!(
            summary.contains("not played again: a play with the swing clips of reference run 1, b"),
            "{summary}"
        );
        // The earlier report's play with the take's clips counts.
        let replay = earlier.join(replay_file("dagger/swing", 1));
        write_events(&replay, &swing("b", 1.433, 1.933)).unwrap();
        assert!(compare_again(&root, &earlier, &out, None).unwrap());
        let (report, summary) = read();
        let row = &report["rows"][0];
        assert_eq!(row["status"], "pass", "{report}");
        assert_eq!(row["replayed"]["run"], 1, "{report}");
        assert_eq!(row["replayed"]["clips"][0], "b");
        assert_eq!(row["replayed"]["first_status"], "pass");
        assert_eq!(row["replayed"]["first_not_covered"], 3);
        assert_eq!(row["outcome"]["compared"], 4, "{report}");
        assert!(row["outcome"]["not_covered"].as_array().unwrap().is_empty());
        assert!(
            summary.contains(
                "played again with the swing clips of reference run 1, b in their order (Q-2552): the first play \
                 left 3 CS events of a swing uncovered by chance and was pass; this play counts"
            ),
            "{summary}"
        );
        assert!(out.join(replay_file("dagger/swing", 1)).is_file());
        write_events(&replay, &swing("b", 1.733, 1.933)).unwrap();
        assert!(!compare_again(&root, &earlier, &out, None).unwrap());
        let (report, _) = read();
        assert_eq!(report["rows"][0]["status"], "fail", "{report}");
        assert_eq!(report["rows"][0]["replayed"]["first_status"], "pass");
    }

    /// TST-051 (Q-2562): a comparison with `differences` CS damage lines a take lacks; none passes.
    fn with_differences(differences: usize) -> Outcome {
        let cs: Vec<Event> = (0..differences)
            .map(|index| Event::new(1.0 + index as f64, "damage"))
            .collect();
        compare::compare(&cs, &[Run::default()], [0.0, 10.0], &[])
    }

    /// TST-051 (Q-2562): "the runner plays it again with each order of the weapon's swing clips for the row's swings,
    /// at most 16 plays, and the row passes when one of them does; ... When none does, it shows the play with the
    /// fewest differences." With the play stubbed: the orders are played in turn and the first that passes ends the
    /// trial; with none passing, the play with the fewest differences is kept, the first of equals; a play missing
    /// from an earlier report is passed over, and one that does not run ends the trial.
    #[test]
    fn tst_051_q_2562_the_orders_are_played_in_turn_until_one_passes() {
        let orders = compare::ClipOrders::new(Vec::new(), 2).orders;
        let mut played = Vec::new();
        let trial = try_orders(&orders, |order| {
            played.push(order.concat());
            let differences = if order == ["a", "b"] { 0 } else { 2 };
            OrderPlay::Compared(Box::new(with_differences(differences)), order_name(order))
        });
        assert_eq!(played, ["aa", "ba", "ab"]);
        assert!(trial.passed);
        assert_eq!(trial.tried, 3);
        let (index, outcome, file) = trial.best.unwrap();
        assert_eq!((index, file.as_str()), (2, "order-ab"));
        assert_eq!(outcome.status, compare::Status::Pass);
        let counts = [3, 1, 2, 1];
        let trial = try_orders(&orders, |order| {
            let at = orders.iter().position(|known| known == order).unwrap();
            OrderPlay::Compared(Box::new(with_differences(counts[at])), String::new())
        });
        assert_eq!((trial.tried, trial.passed), (4, false));
        assert_eq!(
            trial
                .best
                .map(|(index, outcome, _)| (index, outcome.differences.len())),
            Some((1, 1))
        );
        let trial = try_orders(&orders, |order| match order.concat().as_str() {
            "aa" => OrderPlay::Missing,
            "ba" => OrderPlay::Compared(Box::new(with_differences(1)), String::new()),
            _ => OrderPlay::Failed("no adapter".to_owned()),
        });
        assert_eq!((trial.tried, trial.passed), (1, false));
        assert_eq!(trial.failed.as_deref(), Some("no adapter"));
        assert_eq!(trial.best.map(|(index, ..)| index), Some(1));
    }

    /// TST-051 (Q-2562): compared again, a row that fails where its take names no swing clip is compared with the
    /// earlier report's plays with each order of the clips for its two swings, in turn: `a, a` fails as the first play
    /// did, `b, a` passes and counts, and `b, b` after it is never read, as the trial stops at the first that passes.
    /// The summary names the order and the plays tried. Without `b, a` the row passes by `b, b`, the missing orders
    /// passed over; with `a, a` alone it fails and shows that play; with none it keeps the first play's verdict and says
    /// so.
    #[test]
    fn tst_051_q_2562_a_row_is_played_with_each_order_of_the_clips_until_one_passes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let folder = root.join("dagger/swing");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            root.join("matrix.toml"),
            "[matrix]\nversion = 1\nrecording_delay = 0.067\n\
             [[row]]\nid = 'one'\nline = 'dagger'\nsequence = 'swing'\nwindow = [0, 5]\n",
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
        fs::write(
            folder.join("events.toml"),
            "version = 1\n[[run]]\nevents = [\n  { t = 1.07, kind = 'attack_on', step = 0 },\n  \
             { t = 1.07, kind = 'action_start', step = 0 },\n  { t = 1.5, kind = 'damage' },\n  \
             { t = 2.0, kind = 'action_end' },\n  { t = 2.4, kind = 'action_start' },\n  \
             { t = 2.8, kind = 'damage' },\n  { t = 3.3, kind = 'action_end' },\n]\n",
        )
        .unwrap();
        let swings = |first: &str, second: &str, damage: f64| {
            vec![
                Event::new(1.0, "attack_on").with_step(0),
                Event::new(1.0, "action_start").with_step(0).with_clip(first),
                Event::new(1.433, "damage"),
                Event::new(1.933, "action_end").with_until(2.0),
                Event::new(2.333, "action_start").with_clip(second),
                Event::new(damage, "damage"),
                Event::new(3.233, "action_end").with_until(3.3),
            ]
        };
        let earlier = dir.path().join("earlier");
        write_events(
            &earlier.join("dagger/swing/events.toml"),
            &swings("a", "a", 2.533),
        )
        .unwrap();
        let order = |clips: &str| earlier.join(play_file("dagger/swing", &format!("order-{clips}")));
        write_events(&order("aa"), &swings("a", "a", 2.533)).unwrap();
        write_events(&order("ba"), &swings("b", "a", 2.733)).unwrap();
        write_events(&order("bb"), &swings("b", "b", 2.733)).unwrap();
        let again = |out: &str| -> (bool, serde_json::Value, String) {
            let out = dir.path().join(out);
            let passed = compare_again(&root, &earlier, &out, None).unwrap();
            (
                passed,
                serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap(),
                fs::read_to_string(out.join("summary.txt")).unwrap(),
            )
        };
        let (passed, report, summary) = again("first");
        let row = &report["rows"][0];
        assert!(passed, "{report}");
        assert_eq!(row["status"], "pass", "{report}");
        let ordered = &row["ordered"];
        assert_eq!(ordered["clips"], serde_json::json!(["b", "a"]), "{report}");
        assert_eq!(ordered["played"], serde_json::json!(["b", "a"]));
        assert_eq!(
            (ordered["tried"].as_u64(), ordered["orders"].as_u64()),
            (Some(2), Some(4))
        );
        assert_eq!(ordered["passed"], true);
        assert_eq!(ordered["first_status"], "fail");
        assert_eq!(ordered["first_differences"], 1);
        assert!(
            summary.contains(
                "played again with each order of the swing clips a, b for its 2 swings (Q-2562): 2 plays tried of \
                 4 orders; the order b, a passed and counts"
            ),
            "{summary}"
        );
        let out = dir.path().join("first");
        assert!(out.join(play_file("dagger/swing", "order-ba")).is_file());
        assert!(!out.join(play_file("dagger/swing", "order-bb")).is_file());
        fs::remove_file(order("ba")).unwrap();
        let (passed, report, _) = again("second");
        assert!(passed, "{report}");
        assert_eq!(
            report["rows"][0]["ordered"]["clips"],
            serde_json::json!(["b", "b"])
        );
        assert_eq!(report["rows"][0]["ordered"]["tried"], 2);
        fs::remove_file(order("bb")).unwrap();
        let (passed, report, summary) = again("third");
        assert!(!passed);
        let row = &report["rows"][0];
        assert_eq!(row["status"], "fail", "{report}");
        assert_eq!(row["ordered"]["clips"], serde_json::json!(["a", "a"]));
        assert_eq!(row["ordered"]["passed"], false);
        assert!(
            summary
                .contains("none passed, and the play with the fewest differences is shown, the order a, a"),
            "{summary}"
        );
        fs::remove_file(order("aa")).unwrap();
        let (passed, report, summary) = again("fourth");
        assert!(!passed);
        let row = &report["rows"][0];
        assert_eq!(row["status"], "fail", "{report}");
        assert!(row.get("ordered").is_none(), "{report}");
        assert_eq!(
            row["reason"],
            "not played again: the earlier report holds no play with an order of the swing clips"
        );
        assert!(
            summary.contains("not played again: no reference run names its swing clips; plays with 4 orders"),
            "{summary}"
        );
    }

    /// TST-051 (Q-2562): past 16 orders the summary says which 16 were tried, as the spec does not.
    #[test]
    fn tst_051_q_2562_the_summary_says_which_16_orders_of_more_were_tried() {
        let clips = |clip: &str| vec![clip.to_owned(); 5];
        let ordered = Ordered {
            clips: clips("a"),
            played: clips("a"),
            moving: 0,
            passed: false,
            tried: 16,
            orders: 16,
            all: 32,
            events: "dagger/swing/order-aaaaa/events.toml".to_owned(),
            first_status: "fail",
            first_differences: 2,
        };
        let line = ordered_line(&ordered);
        assert!(
            line.contains(
                "16 plays tried of 16 orders (the first 16 of 32: counted in base 2 with the row's first swing \
                 changing fastest, its later swings keep clip a); none passed"
            ),
            "{line}"
        );
        let all = ordered_line(&Ordered { all: 16, ..ordered });
        assert!(!all.contains("the first 16"), "{all}");
    }

    /// The steps of a `steps.toml`'s `[[step]]` tables, one table's keys per entry.
    fn steps(tables: &[&str]) -> Vec<model::Step> {
        tables
            .iter()
            .map(|table| toml::from_str(table).unwrap())
            .collect()
    }

    /// TST-050: a sequence whose last step is a key held 4 s from 1.0 plays its 1.5 s tail from the release at 5.0,
    /// to 6.5, not from the press (2.5): the tail counts from the last step's end.
    #[test]
    fn tst_050_the_tail_counts_from_the_last_key_s_release() {
        let held = steps(&[
            "t = 0.5\naction = 'key'\nname = 'Z'",
            "t = 1.0\naction = 'key'\nname = 'W'\nhold = 4.000",
        ]);
        assert_eq!(step_end(&held[1]), 5.0);
        assert_eq!(play_end(&held, Some(1.5)), 6.5);
        assert_eq!(play_end(&held, None), 5.0 + DEFAULT_TAIL);
    }

    /// TST-050: the play's end is the latest step end, not the last step's: a later short click whose release comes
    /// after an early long hold's sets it, and a later step that ends before the hold's release does not.
    #[test]
    fn tst_050_the_latest_step_end_sets_the_play_s_end() {
        let later = steps(&[
            "t = 0.5\naction = 'key'\nname = 'W'\nhold = 2.0",
            "t = 2.0\naction = 'click'\nx = 10\ny = 10\nhold = 0.75",
        ]);
        assert_eq!(play_end(&later, Some(1.0)), 3.75);
        let within = steps(&[
            "t = 0.5\naction = 'key'\nname = 'W'\nhold = 3.0",
            "t = 1.0\naction = 'key'\nname = 'R'",
            "t = 2.0\naction = 'drag'\nx1 = 0\ny1 = 0\nx2 = 5\ny2 = 5\nduration = 0.5",
        ]);
        assert_eq!(play_end(&within, Some(1.0)), 4.5);
        let dragged = steps(&[
            "t = 0.5\naction = 'key'\nname = 'W'\nhold = 1.0",
            "t = 1.0\naction = 'drag'\nx1 = 0\ny1 = 0\nx2 = 5\ny2 = 5\nduration = 1.25",
        ]);
        assert_eq!(play_end(&dragged, Some(1.0)), 3.25);
    }

    /// TST-050: a sequence without holds or drags ends as before, its last step's `t` plus the tail; with no steps,
    /// the tail alone.
    #[test]
    fn tst_050_a_sequence_without_holds_ends_its_tail_after_its_last_step() {
        let plain = steps(&[
            "t = 0.5\naction = 'key'\nname = 'Z'",
            "t = 1.0\naction = 'click'\nx = 10\ny = 10",
            "t = 2.25\naction = 'key'\nname = 'R'",
        ]);
        assert_eq!(play_end(&plain, Some(1.5)), 3.75);
        assert_eq!(play_end(&plain, None), 2.25 + DEFAULT_TAIL);
        assert_eq!(play_end(&[], Some(1.5)), 1.5);
    }
}
