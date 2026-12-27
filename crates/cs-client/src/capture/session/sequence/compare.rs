//! TST-051 (Q-2324): CS's event line against the reference runs of the same sequence, over a matrix row's window.
//! TST-051A (Q-2346): the reference times less the recording's delay, and CS's action ends and starts as spans.

use std::collections::BTreeSet;

use serde::Serialize;

use super::events::{Event, FRAME, Run, WITH_MESSAGE, canonical};

/// The limit for an event caused by the player's input, measured from its step's key: 2 frames.
pub const STEP_LIMIT: f64 = 2.0 * FRAME;
/// The limit for any other event, measured from the previous matched event caused by input (or the window start).
pub const OTHER_LIMIT: f64 = 0.100;
/// The rounding of times written to 3 decimals in an event file, allowed on top of a limit.
const ROUNDING: f64 = 0.001;
/// TST-051A: the recording's delay taken off every reference time when the matrix gives none: two frames.
pub const DEFAULT_RECORDING_DELAY: f64 = 0.067;
/// TST-051A: the largest recording delay a matrix may give, in seconds.
pub const MAX_RECORDING_DELAY: f64 = 0.5;
/// TST-051A: how much later than CS's `action_start` a reference start may be, on top of the limit: some swing clips
/// begin almost still, so the first visible change comes late.
pub const START_LATENESS: f64 = 0.13;

/// A row's verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Status {
    #[serde(rename = "pass")]
    Pass,
    #[serde(rename = "fail")]
    Fail,
    #[serde(rename = "not covered")]
    NotCovered,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::NotCovered => "not covered",
        }
    }
}

/// One difference from a reference run (`run`, from 1).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Difference {
    /// `missing` (in the reference run, not in CS's line), `extra` (in CS's line, not in the reference run), `timing`, or
    /// `message` (a refusal's line reads otherwise).
    pub kind: &'static str,
    pub event: String,
    pub run: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cs_t: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_t: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    /// A timing difference's measure on each side, CS's then the reference run's, in seconds from `from`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured: Option<[f64; 2]>,
    /// TST-051A: how far CS's measure reaches past its start: the blend of an `action_end`, the late visible start
    /// of an `action_start`. The reference measure matches anywhere in it, or outside it within `limit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cs_span: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    pub widened: bool,
    /// A `message` difference's text on each side, CS's then the reference run's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub messages: Option<[Option<String>; 2]>,
}

/// An event whose limit widened to the reference runs' own spread.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Widened {
    pub event: String,
    pub cs_t: f64,
    pub base: f64,
    pub limit: f64,
    pub reason: String,
}

/// A reference run that missed frames: used, and its events named.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MissedFrames {
    pub run: usize,
    pub frames_missed: u32,
    pub events: Vec<Event>,
}

/// The comparison of one row.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Outcome {
    pub status: Status,
    /// CS's compared events in the window, less the ones not covered.
    pub compared: usize,
    pub differences: Vec<Difference>,
    /// CS's events of a swing whose clip no reference run's same swing plays.
    pub not_covered: Vec<Event>,
    pub widened: Vec<Widened>,
    pub missed_frames: Vec<MissedFrames>,
}

/// The compared events of `events` with `from <= t < to`, in the event line's order.
fn within(events: &[Event], [from, to]: [f64; 2]) -> Vec<Event> {
    let mut kept: Vec<_> = events
        .iter()
        .filter(|event| event.compared() && from <= event.t && event.t < to)
        .cloned()
        .collect();
    canonical(&mut kept, Event::key);
    kept
}

/// A swing: an `action_start` that names its clip, with its damage or miss lines and its `action_end` (the events up
/// to the next `action_start`).
struct Swing {
    clip: Option<String>,
    members: Vec<usize>,
}

fn swings(events: &[Event]) -> Vec<Swing> {
    let mut swings: Vec<Swing> = Vec::new();
    let mut open = false;
    for (index, event) in events.iter().enumerate() {
        match event.kind.as_str() {
            "action_start" => {
                open = event.clip.is_some();
                if open {
                    swings.push(Swing {
                        clip: event.clip.clone(),
                        members: vec![index],
                    });
                }
            }
            "damage" | "miss" | "action_end" if open => {
                if let Some(swing) = swings.last_mut() {
                    swing.members.push(index);
                }
                if event.kind == "action_end" {
                    open = false;
                }
            }
            _ => {}
        }
    }
    swings
}

/// The longest common subsequence of `a` and `b` by kind: the matched index pairs, in order.
fn matched(a: &[&Event], b: &[&Event]) -> Vec<(usize, usize)> {
    // `rows[i][j]`: the length of the longest common subsequence of `a[i..]` and `b[j..]`.
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, x) in a.iter().enumerate().rev() {
        let (head, tail) = rows.split_at_mut(i + 1);
        let (Some(row), Some(next)) = (head.last_mut(), tail.first()) else {
            continue;
        };
        for (j, y) in b.iter().enumerate().rev() {
            let cell = |row: &[usize], j: usize| row.get(j).copied().unwrap_or_default();
            let value = if x.key() == y.key() {
                cell(next, j + 1) + 1
            } else {
                cell(next, j).max(cell(row, j + 1))
            };
            if let Some(slot) = row.get_mut(j) {
                *slot = value;
            }
        }
    }
    let at = |i: usize, j: usize| {
        rows.get(i)
            .and_then(|row| row.get(j))
            .copied()
            .unwrap_or_default()
    };
    let (mut i, mut j, mut pairs) = (0, 0, Vec::new());
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        if x.key() == y.key() {
            pairs.push((i, j));
            i += 1;
            j += 1;
        } else if at(i + 1, j) >= at(i, j + 1) {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// One reference run's measure of a CS event matched to it.
struct Measure {
    run: usize,
    reference_t: f64,
    cs: f64,
    /// TST-051A: CS's measure is the span from `cs` to `cs + span`.
    span: f64,
    reference: f64,
    base: f64,
    from: String,
    step: Option<usize>,
}

impl Measure {
    /// The measure of CS's `ours` matched to the reference run `run`'s `theirs`: from its step's key when the reference event
    /// names a step (CS's own step's key when it names one too), else from `anchor`, the last matched event caused by
    /// input on each side, or the window start `from`.
    fn of(
        run: usize,
        (ours, theirs): (&Event, &Event),
        anchor: Option<&(f64, f64, String)>,
        from: f64,
        steps: &[f64],
    ) -> Self {
        let key = |step: Option<usize>| step.and_then(|step| steps.get(step).copied());
        let span = cs_span(ours);
        if let Some(reference_key) = key(theirs.step) {
            let cs_key = key(ours.step).unwrap_or(reference_key);
            return Self {
                run,
                reference_t: theirs.t,
                cs: ours.t - cs_key,
                span,
                reference: theirs.t - reference_key,
                base: STEP_LIMIT,
                from: format!("the key of step {}", theirs.step.unwrap_or_default()),
                step: theirs.step,
            };
        }
        let (cs_from, reference_from, named) = match anchor {
            Some((cs_from, reference_from, named)) => (*cs_from, *reference_from, named.clone()),
            None => (from, from, "the window start".to_owned()),
        };
        Self {
            run,
            reference_t: theirs.t,
            cs: ours.t - cs_from,
            span,
            reference: theirs.t - reference_from,
            base: OTHER_LIMIT,
            from: named,
            step: None,
        }
    }
}

impl Measure {
    /// How far the reference measure lies outside CS's span; 0 inside it.
    fn off(&self) -> f64 {
        (self.cs - self.reference)
            .max(self.reference - (self.cs + self.span))
            .max(0.0)
    }
}

/// TST-051A: how far CS's measure of `event` reaches past its time. An `action_end` is seen anywhere from the frame
/// the action ends or is cut to the end of its blend into the next clip (`until`); an `action_start` is seen up to
/// [`START_LATENESS`] after its frame. Every other event is a point.
fn cs_span(event: &Event) -> f64 {
    match event.kind.as_str() {
        "action_end" => event.until.map_or(0.0, |until| (until - event.t).max(0.0)),
        "action_start" => START_LATENESS,
        _ => 0.0,
    }
}

/// A message's words: its rows and spacing aside, as a line may wrap onto two rows.
fn words(message: &str) -> Vec<&str> {
    message.split_whitespace().collect()
}

fn presence(kind: &'static str, event: &Event, run: usize, cs: bool) -> Difference {
    Difference {
        kind,
        event: event.kind.clone(),
        run: run + 1,
        cs_t: cs.then_some(event.t),
        reference_t: (!cs).then_some(event.t),
        step: event.step,
        measured: None,
        cs_span: None,
        from: None,
        limit: None,
        widened: false,
        messages: None,
    }
}

/// Compares CS's event line `cs` with the reference runs `reference` over `window`, the steps' key times being `steps` (the
/// `t` of each `[[step]]`, by index), with the reference times as recorded: [`compare_delayed`] with no delay.
#[cfg(test)]
pub fn compare(cs: &[Event], reference: &[Run], window: [f64; 2], steps: &[f64]) -> Outcome {
    compare_delayed(cs, reference, window, steps, 0.0)
}

/// TST-051A: the reference runs with the recording's `delay` taken off every time, whatever its kind.
pub fn delayed(reference: &[Run], delay: f64) -> Vec<Run> {
    reference
        .iter()
        .map(|run| Run {
            frames_missed: run.frames_missed,
            events: run
                .events
                .iter()
                .map(|event| Event {
                    t: event.t - delay,
                    until: event.until.map(|until| until - delay),
                    ..event.clone()
                })
                .collect(),
        })
        .collect()
}

/// Compares CS's event line `cs` with the reference runs `reference` over `window`, the steps' key times being `steps` (the
/// `t` of each `[[step]]`, by index). TST-051A: the recording's `delay` (seconds) is taken off every reference time
/// first, so the window holds both lines on one clock.
pub fn compare_delayed(
    cs: &[Event],
    reference: &[Run],
    window: [f64; 2],
    steps: &[f64],
    delay: f64,
) -> Outcome {
    let reference = delayed(reference, delay);
    let reference = reference.as_slice();
    let cs = within(cs, window);
    let runs: Vec<Vec<Event>> = reference.iter().map(|run| within(&run.events, window)).collect();
    let cs_swings = swings(&cs);
    let run_swings: Vec<Vec<Swing>> = runs.iter().map(|run| swings(run)).collect();
    // A swing is compared with a reference run only when the run's same swing plays the same clip; a side that does not
    // know its clip compares with every run.
    let eligible = |run: usize, swing: usize| {
        let ours = cs_swings.get(swing).and_then(|swing| swing.clip.as_deref());
        let theirs = run_swings
            .get(run)
            .and_then(|swings| swings.get(swing))
            .and_then(|swing| swing.clip.as_deref());
        match (ours, theirs) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => true,
        }
    };
    let mut uncovered = BTreeSet::new();
    for (index, swing) in cs_swings.iter().enumerate() {
        if !runs.is_empty() && (0..runs.len()).all(|run| !eligible(run, index)) {
            uncovered.extend(swing.members.iter().copied());
        }
    }
    let mut differences = Vec::new();
    let mut measures: Vec<Vec<Measure>> = cs.iter().map(|_| Vec::new()).collect();
    for (run, (events, swings)) in runs.iter().zip(&run_swings).enumerate() {
        let mut dropped_cs = uncovered.clone();
        let mut dropped_reference = BTreeSet::new();
        for (index, swing) in cs_swings.iter().enumerate() {
            if !eligible(run, index) {
                dropped_cs.extend(swing.members.iter().copied());
                if let Some(theirs) = swings.get(index) {
                    dropped_reference.extend(theirs.members.iter().copied());
                }
            }
        }
        let ours: Vec<(usize, &Event)> = cs
            .iter()
            .enumerate()
            .filter(|(index, _)| !dropped_cs.contains(index))
            .collect();
        let theirs: Vec<(usize, &Event)> = events
            .iter()
            .enumerate()
            .filter(|(index, _)| !dropped_reference.contains(index))
            .collect();
        let pairs = matched(
            &ours.iter().map(|&(_, event)| event).collect::<Vec<_>>(),
            &theirs.iter().map(|&(_, event)| event).collect::<Vec<_>>(),
        );
        let paired_ours: BTreeSet<_> = pairs.iter().map(|&(i, _)| i).collect();
        let paired_theirs: BTreeSet<_> = pairs.iter().map(|&(_, j)| j).collect();
        for (_, event) in theirs
            .iter()
            .enumerate()
            .filter(|(j, _)| !paired_theirs.contains(j))
            .map(|(_, entry)| entry)
        {
            differences.push(presence("missing", event, run, false));
        }
        for (_, event) in ours
            .iter()
            .enumerate()
            .filter(|(i, _)| !paired_ours.contains(i))
            .map(|(_, entry)| entry)
        {
            differences.push(presence("extra", event, run, true));
        }
        // The last matched event caused by input, on each side: what an event without a step is measured from.
        let mut anchor: Option<(f64, f64, String)> = None;
        for &(i, j) in &pairs {
            let (Some(&(index, ours)), Some(&(_, theirs))) = (ours.get(i), theirs.get(j)) else {
                continue;
            };
            if WITH_MESSAGE.contains(&theirs.kind.as_str())
                && let Some(message) = theirs.message.as_deref()
                && ours.message.as_deref().map(words) != Some(words(message))
            {
                differences.push(Difference {
                    kind: "message",
                    messages: Some([ours.message.clone(), theirs.message.clone()]),
                    ..presence("message", ours, run, true)
                });
            }
            let measure = Measure::of(run, (ours, theirs), anchor.as_ref(), window[0], steps);
            if theirs.step.is_some() {
                anchor = Some((
                    ours.t,
                    theirs.t,
                    format!(
                        "the previous input event ({} at {:.3} s in the reference run)",
                        theirs.kind, theirs.t
                    ),
                ));
            }
            if let Some(list) = measures.get_mut(index) {
                list.push(measure);
            }
        }
    }
    // A swing's end is a pass when it matches any one reference take: the takes of one swing end at different times.
    let swing_ends: BTreeSet<usize> = cs_swings
        .iter()
        .flat_map(|swing| swing.members.iter().copied())
        .filter(|&index| cs.get(index).is_some_and(|event| event.kind == "action_end"))
        .collect();
    let mut widened = Vec::new();
    for (index, (event, measures)) in cs.iter().zip(&measures).enumerate() {
        let take = measures
            .iter()
            .find(|measure| measure.off() <= measure.base + ROUNDING);
        if swing_ends.contains(&index)
            && let Some(take) = take
        {
            if measures
                .iter()
                .any(|measure| measure.off() > measure.base + ROUNDING)
            {
                widened.push(Widened {
                    event: event.kind.clone(),
                    cs_t: event.t,
                    base: take.base,
                    limit: take.base,
                    reason: format!(
                        "a swing's end matches reference run {}; its takes end at different times, so one take is enough",
                        take.run + 1
                    ),
                });
            }
            continue;
        }
        let (low, high) = measures
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), measure| {
                (low.min(measure.reference), high.max(measure.reference))
            });
        let spread = if measures.len() > 1 { high - low } else { 0.0 };
        let base = measures.iter().map(|measure| measure.base).fold(0.0, f64::max);
        let wide = spread > base + 1e-9;
        if wide {
            widened.push(Widened {
                event: event.kind.clone(),
                cs_t: event.t,
                base,
                limit: spread,
                reason: format!(
                    "the reference runs themselves differ by {spread:.3} s here, more than the {base:.3} s limit"
                ),
            });
        }
        for measure in measures {
            let limit = measure.base.max(spread);
            if measure.off() > limit + ROUNDING {
                differences.push(Difference {
                    kind: "timing",
                    event: event.kind.clone(),
                    run: measure.run + 1,
                    cs_t: Some(event.t),
                    reference_t: Some(measure.reference_t),
                    step: measure.step,
                    measured: Some([measure.cs, measure.reference]),
                    cs_span: (measure.span > 0.0).then_some(measure.span),
                    from: Some(measure.from.clone()),
                    limit: Some(limit),
                    widened: wide,
                    messages: None,
                });
            }
        }
    }
    let missed_frames = reference
        .iter()
        .zip(&runs)
        .enumerate()
        .filter(|(_, (run, _))| run.frames_missed > 0)
        .map(|(index, (run, events))| MissedFrames {
            run: index + 1,
            frames_missed: run.frames_missed,
            events: events.clone(),
        })
        .collect();
    let compared = cs.len() - uncovered.len();
    let status = if !differences.is_empty() {
        Status::Fail
    } else if compared == 0 && !uncovered.is_empty() {
        Status::NotCovered
    } else {
        Status::Pass
    };
    Outcome {
        status,
        compared,
        differences,
        not_covered: cs
            .iter()
            .enumerate()
            .filter(|(index, _)| uncovered.contains(index))
            .map(|(_, event)| event.clone())
            .collect(),
        widened,
        missed_frames,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: [f64; 3] = [1.0, 2.0, 3.0];

    fn swing(at: f64, step: usize, clip: &str) -> Vec<Event> {
        vec![
            Event::new(at, "attack_on").with_step(step),
            Event::new(at + 0.03, "action_start")
                .with_step(step)
                .with_clip(clip),
            Event::new(at + 0.4, "damage"),
            Event::new(at + 0.9, "action_end"),
        ]
    }

    fn run(events: Vec<Event>) -> Run {
        Run {
            frames_missed: 0,
            events,
        }
    }

    fn outcome(cs: &[Event], reference: &[Run]) -> Outcome {
        compare(cs, reference, [0.0, 10.0], &STEPS)
    }

    #[test]
    fn tst_051_the_same_events_in_the_same_order_pass() {
        let reference = swing(1.0, 0, "a");
        let result = outcome(
            &reference,
            &[
                run(reference.clone()),
                run(reference.clone()),
                run(reference.clone()),
            ],
        );
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 4);
        assert!(result.differences.is_empty());
    }

    #[test]
    fn tst_051_a_missing_or_an_extra_compared_event_fails() {
        let reference = swing(1.0, 0, "a");
        let mut missing = reference.clone();
        missing.remove(2);
        let result = outcome(&missing, &[run(reference.clone())]);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(
            result
                .differences
                .iter()
                .map(|d| (d.kind, d.event.as_str()))
                .collect::<Vec<_>>(),
            [("missing", "damage")]
        );
        let mut extra = reference.clone();
        extra.push(Event::new(2.5, "attack_off"));
        let result = outcome(&extra, &[run(reference)]);
        assert_eq!(
            result
                .differences
                .iter()
                .map(|d| (d.kind, d.event.as_str()))
                .collect::<Vec<_>>(),
            [("extra", "attack_off")]
        );
    }

    #[test]
    fn tst_051_a_step_caused_event_may_be_two_frames_late_not_three() {
        let reference = vec![Event::new(1.1, "attack_on").with_step(0)];
        for (frames, status) in [(2.0, Status::Pass), (3.0, Status::Fail)] {
            let cs = vec![Event::new(1.1 + frames * FRAME, "attack_on").with_step(0)];
            let result = outcome(&cs, &[run(reference.clone())]);
            assert_eq!(result.status, status, "{frames} frames: {result:?}");
            if status == Status::Fail {
                let difference = &result.differences[0];
                assert_eq!(difference.kind, "timing");
                assert_eq!(difference.limit, Some(STEP_LIMIT));
                assert_eq!(difference.from.as_deref(), Some("the key of step 0"));
            }
        }
    }

    #[test]
    fn tst_051_an_event_without_a_step_is_timed_from_the_previous_input_event() {
        let reference = vec![
            Event::new(1.1, "attack_on").with_step(0),
            Event::new(1.5, "damage"),
        ];
        // CS's input event is a frame later; its damage line 0.09 s later after it passes, 0.12 s fails.
        for (late, status) in [(0.09, Status::Pass), (0.12, Status::Fail)] {
            let cs = vec![
                Event::new(1.1 + FRAME, "attack_on").with_step(0),
                Event::new(1.5 + FRAME + late, "damage"),
            ];
            assert_eq!(outcome(&cs, &[run(reference.clone())]).status, status, "{late}");
        }
    }

    #[test]
    fn tst_051_the_limit_widens_to_the_reference_runs_spread() {
        let at = |t: f64| run(vec![Event::new(t, "attack_on").with_step(0)]);
        let reference = [at(1.1), at(1.1 + 4.0 * FRAME), at(1.1 + 2.0 * FRAME)];
        // 3 frames from the first run is inside the 4-frame spread.
        let cs = vec![Event::new(1.1 + 3.0 * FRAME, "attack_on").with_step(0)];
        let result = outcome(&cs, &reference);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.widened.len(), 1);
        assert!((result.widened[0].limit - 4.0 * FRAME).abs() < 1e-9);
        // Without the spread the same event fails.
        let result = outcome(&cs, &reference[..1]);
        assert_eq!(result.status, Status::Fail);
        assert!(result.widened.is_empty());
    }

    #[test]
    fn tst_051_damage_and_miss_are_one_kind() {
        let reference = swing(1.0, 0, "a");
        let mut cs = reference.clone();
        cs[2].kind = "miss".into();
        assert_eq!(outcome(&cs, &[run(reference)]).status, Status::Pass);
    }

    #[test]
    fn tst_051_regen_and_unknown_kinds_are_not_compared() {
        let reference = swing(1.0, 0, "a");
        let mut cs = reference.clone();
        cs.push(Event::new(1.2, "regen"));
        cs.push(Event::new(1.3, "cooldown_start"));
        let result = outcome(&cs, &[run(reference)]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 4);
    }

    /// TST-051: the character's own damage line (HUD-022's `hp_lost`) is compared, unlike `regen`.
    #[test]
    fn tst_051_hp_lost_is_compared() {
        let reference = swing(1.0, 0, "a");
        let mut cs = reference.clone();
        cs.push(Event::new(1.2, "hp_lost"));
        let result = outcome(&cs, &[run(reference.clone())]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        let mut struck = reference;
        struck.push(Event::new(1.25, "hp_lost"));
        let result = outcome(&cs, &[run(struck)]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 5);
    }

    #[test]
    fn tst_051_a_swing_whose_clip_no_reference_run_plays_is_not_covered() {
        let reference = swing(1.0, 0, "a");
        let cs = swing(1.0, 0, "b");
        let result = outcome(&cs, &[run(reference.clone()), run(reference.clone())]);
        // The swing's start, damage and end are not covered; its attack_on is still compared.
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 1);
        assert_eq!(
            result
                .not_covered
                .iter()
                .map(|e| e.kind.as_str())
                .collect::<Vec<_>>(),
            ["action_start", "damage", "action_end"]
        );
        // A swing alone with the other clip leaves nothing compared.
        let only = |events: Vec<Event>| events.into_iter().skip(1).collect::<Vec<_>>();
        let result = outcome(&only(cs.clone()), &[run(only(reference.clone()))]);
        assert_eq!(result.status, Status::NotCovered);
        // A run with the same clip covers it, and the other run's swing, whose damage line comes much later, is left
        // out.
        let mut first = reference.clone();
        first[2].t += 0.3;
        let mut other = reference;
        other[1].clip = Some("b".into());
        let result = outcome(&cs, &[run(first), run(other)]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 4);
        assert!(result.not_covered.is_empty());
    }

    #[test]
    fn tst_051_only_the_window_is_compared() {
        let reference = swing(1.0, 0, "a");
        let mut cs = reference.clone();
        cs.push(Event::new(5.0, "attack_off"));
        cs.insert(0, Event::new(0.2, "skill_used"));
        let result = compare(&cs, &[run(reference)], [0.5, 4.5], &STEPS);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        let result = compare(&cs, &[run(swing(1.0, 0, "a"))], [0.0, 10.0], &STEPS);
        assert_eq!(result.status, Status::Fail);
    }

    #[test]
    fn tst_051_same_frame_events_are_unordered() {
        let reference = vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.01, "action_start").with_step(0),
        ];
        let cs = vec![
            Event::new(1.0, "action_start").with_step(0),
            Event::new(1.02, "attack_on").with_step(0),
        ];
        assert_eq!(outcome(&cs, &[run(reference)]).status, Status::Pass);
    }

    #[test]
    fn tst_051_a_run_that_missed_frames_is_used_and_named() {
        let reference = swing(1.0, 0, "a");
        let mut missed = run(reference.clone());
        missed.frames_missed = 2;
        let result = outcome(&reference, &[run(reference.clone()), missed]);
        assert_eq!(result.status, Status::Pass);
        assert_eq!(result.missed_frames.len(), 1);
        assert_eq!(result.missed_frames[0].run, 2);
        assert_eq!(result.missed_frames[0].events.len(), 4);
    }

    #[test]
    fn tst_051_a_swing_s_end_matching_any_one_take_passes() {
        let take = |end: f64| {
            let mut events = swing(1.0, 0, "a");
            events[3].t = end;
            run(events)
        };
        let reference = [take(1.9), take(2.3)];
        let ending = |end: f64| {
            let mut events = swing(1.0, 0, "a");
            events[3].t = end;
            outcome(&events, &reference)
        };
        // Within 0.1 s of the first take, though 0.48 s from the second and outside their 0.4 s spread.
        let result = ending(1.82);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(
            result
                .widened
                .iter()
                .any(|widened| widened.reason.contains("reference run 1"))
        );
        let result = ending(1.75);
        assert_eq!(result.status, Status::Fail);
        // An event that ends no swing still has to match every run.
        let off = |t: f64| {
            run(vec![
                Event::new(1.0, "attack_on").with_step(0),
                Event::new(t, "attack_off"),
            ])
        };
        let cs = [
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.82, "attack_off"),
        ];
        assert_eq!(outcome(&cs, &[off(1.9), off(2.3)]).status, Status::Fail);
    }

    #[test]
    fn tst_051_a_refusal_s_message_is_compared_where_the_reference_run_gives_it() {
        let refused = |message: Option<&str>| {
            let event = Event::new(1.1, "attack_refused").with_step(0);
            vec![match message {
                Some(message) => event.with_message(message),
                None => event,
            }]
        };
        let reference = [run(refused(Some("Too far away")))];
        assert_eq!(
            outcome(&refused(Some("Too far away")), &reference).status,
            Status::Pass
        );
        let result = outcome(&refused(Some("Out of reach")), &reference);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(result.differences[0].kind, "message");
        assert_eq!(
            result.differences[0].messages,
            Some([Some("Out of reach".to_owned()), Some("Too far away".to_owned())])
        );
        assert_eq!(outcome(&refused(None), &reference).status, Status::Fail);
        // A message read over two rows is the same message.
        assert_eq!(
            outcome(&refused(Some("Too far\naway")), &reference).status,
            Status::Pass
        );
        // A reference run that gives no message compares the kind and its time only.
        assert_eq!(
            outcome(&refused(Some("Out of reach")), &[run(refused(None))]).status,
            Status::Pass
        );
    }

    /// TST-051A (Q-2346): the recording's delay comes off every reference time, a server's event included, before the
    /// window and the limits apply.
    #[test]
    fn tst_051a_the_recording_delay_comes_off_every_reference_time() {
        let delay = DEFAULT_RECORDING_DELAY;
        // A key's event that CS shows on the key's frame and the recording 0.10 s after it.
        let reference = [run(vec![Event::new(1.10, "attack_on").with_step(0)])];
        let cs = [Event::new(1.0, "attack_on").with_step(0)];
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 10.0], &STEPS, delay).status,
            Status::Pass
        );
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 10.0], &STEPS, 0.0).status,
            Status::Fail
        );
        // A server's event, timed from the window start: 0.15 s later in the recording.
        let reference = [run(vec![Event::new(0.65, "damage")])];
        let cs = [Event::new(0.5, "damage")];
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 10.0], &STEPS, delay).status,
            Status::Pass
        );
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 10.0], &STEPS, 0.0).status,
            Status::Fail
        );
        // A reference event recorded just after the window's end is inside it on CS's clock.
        let reference = [run(vec![Event::new(4.52, "damage")])];
        let cs = [Event::new(4.45, "damage")];
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 4.5], &STEPS, delay).status,
            Status::Pass
        );
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 4.5], &STEPS, 0.0).status,
            Status::Fail
        );
        assert!((delayed(&reference, delay)[0].events[0].t - (4.52 - delay)).abs() < 1e-9);
    }

    /// TST-051A: CS's `action_end` is a span from the frame the action ends to the end of its blend (`until`); a
    /// reference end matches inside it, or outside it within TST-051's limit.
    #[test]
    fn tst_051a_an_action_end_matches_anywhere_in_its_blend() {
        let cs = [Event::new(1.5, "action_end").with_until(1.75)];
        let at = |t: f64| {
            compare(
                &cs,
                &[run(vec![Event::new(t, "action_end")])],
                [0.0, 10.0],
                &STEPS,
            )
        };
        // Inside the span; past its far end, or before its start, by 0.09 s; and by 0.12 s.
        for (t, status) in [
            (1.70, Status::Pass),
            (1.84, Status::Pass),
            (1.41, Status::Pass),
            (1.87, Status::Fail),
            (1.38, Status::Fail),
        ] {
            assert_eq!(at(t).status, status, "reference end at {t}");
        }
        assert_eq!(at(1.87).differences[0].cs_span, Some(0.25));
        // Without its blend the end is a point again.
        let point = [Event::new(1.5, "action_end")];
        let result = compare(
            &point,
            &[run(vec![Event::new(1.70, "action_end")])],
            [0.0, 10.0],
            &STEPS,
        );
        assert_eq!(result.status, Status::Fail);
    }

    /// TST-051A: a reference `action_start` may come up to 0.13 s later than CS's, on top of the limit, as some swing
    /// clips begin almost still; one earlier than CS's has the limit alone.
    #[test]
    fn tst_051a_a_reference_start_may_be_up_to_0_13_s_later() {
        let cs = [Event::new(1.0, "action_start").with_step(0)];
        let at = |t: f64| {
            compare(
                &cs,
                &[run(vec![Event::new(t, "action_start").with_step(0)])],
                [0.0, 10.0],
                &STEPS,
            )
            .status
        };
        // 0.13 s and 2 frames later is in; 0.13 s and 0.08 s is not. Earlier: 0.06 s is in, 0.08 s is not.
        assert_eq!(at(1.0 + START_LATENESS + 0.06), Status::Pass);
        assert_eq!(at(1.0 + START_LATENESS + 0.08), Status::Fail);
        assert_eq!(at(0.94), Status::Pass);
        assert_eq!(at(0.92), Status::Fail);
        assert!((START_LATENESS - 0.13).abs() < 1e-12);
    }
}
