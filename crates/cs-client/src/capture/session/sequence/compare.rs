//! TST-051 (Q-2324): CS's event line against the reference runs of the same sequence, over a matrix row's window.
//! TST-051A (Q-2346): the reference times less the recording's delay, and CS's action ends and starts as spans.
//! TST-051A item 4 (Q-2363): events are paired within their kind, first with first, and each pair held to its limit.
//! TST-051A item 6 (Q-2550): the takes are grouped by their own counts, and CS passes when it is like one group.
//! TST-051 (Q-2552): a swing whose clip no take plays is left uncovered with what only its clip's length decides, and
//! the row names the take whose clips a replay plays.
//! TST-051 (Q-2560): where the takes differ in a time, CS's lies between the earliest and the latest of them, or
//! outside by no more than the limit; no other widening is allowed.
//! TST-051 (Q-2562): a row that fails where no take names its swing clips names the orders of the clips to play it in.
//! TST-051A item 6 (Q-2559): takes of equal counts part where an action's start or end lies on different sides of an
//! own hit. Item 9 (Q-2561): a rest under 0.2 s that one side alone shows, and a bow's draw cut before it shows, need
//! no pair.
//! TST-051A item 5 (Q-2576): an event inside a window with no partner there is paired with one of its kind on the
//! other side just outside the window, within their limit of each other, when that one belongs to no compared window.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::events::{Event, FRAME, Run, WITH_MESSAGE, canonical};

/// The limit for an event caused by the player's input, measured from its step's key: 2 frames.
pub const STEP_LIMIT: f64 = 2.0 * FRAME;
/// The limit for any other event, measured from the previous matched event caused by input (or the window start).
pub const OTHER_LIMIT: f64 = 0.100;
/// TST-051 (Q-2366): the kinds the server's answer brings: the damage or miss line, and the mana used and health lost
/// lines. They have [`OTHER_LIMIT`] also when a key asked for them, measured from that key: the server answers on its
/// tick.
pub const SERVER_ANSWER: [&str; 4] = ["damage", "hp_lost", "miss", "mp_used"];
/// The rounding of times written to 3 decimals in an event file, allowed on top of a limit.
const ROUNDING: f64 = 0.001;
/// TST-051A: the recording's delay taken off every reference time when the matrix gives none: two frames.
pub const DEFAULT_RECORDING_DELAY: f64 = 0.067;
/// TST-051A: the largest recording delay a matrix may give, in seconds.
pub const MAX_RECORDING_DELAY: f64 = 0.5;
/// TST-051A: how much later than CS's `action_start` a reference start may be, on top of the limit: some swing clips
/// begin almost still, so the first visible change comes late.
pub const START_LATENESS: f64 = 0.13;
/// TST-051A item 3 (Q-2383): [`START_LATENESS`] for CS's `action_start` of a bow's shot by a skill's key (`draw`):
/// the draw begins nearly still for longer. A shot of the bow's auto-attack has [`START_LATENESS`].
pub const DRAW_LATENESS: f64 = 0.23;
/// TST-051A item 9 (Q-2561, Q-2568): a bow's draw cut within this of its start, before it shows, needs no pair: item 3's
/// [`DRAW_LATENESS`] and the frame on which the cut falls.
pub const CUT_DRAW: f64 = 0.25;
/// TST-051A item 10 (Q-2540): how much earlier than the reference's CS's `damage` of a periodic tick of an effect over
/// time (`periodic`) may come, the limit included: the reference client notices a due tick up to 0.2 s late. A later
/// one has the limit alone.
pub const PERIODIC_EARLINESS: f64 = 0.2;
/// TST-051A item 12 (Q-2554): how much earlier than TST-051 allows CS's `damage`, `miss` or `mp_used` that answers
/// a `ProjectileHit` (`projectile`) may come, on top of the limit: two frames. A later one has the limit alone.
pub const PROJECTILE_EARLINESS: f64 = 2.0 * FRAME;
/// TST-051A item 9 (Q-2561): "A rest that only one side shows is no difference while it lasts less than 0.2 s", on the
/// reference's side from its `action_end`, "in CS from the close of the span, to the next `action_start` or
/// `sit_start`: the last frames of the blend look like the stance."
pub const BRIEF_REST: f64 = 0.2;
/// TST-051A item 6 (Q-2559): how far from an own hit an action's start or end must lie in each of two takes, on
/// different sides of it, for takes with equal counts to be two groups: "more than 0.1 s from it in each".
pub const HIT_SIDE: f64 = 0.1;
/// TST-051A item 6 (Q-2559): the own hits, by their pairing key ([`Event::key`]): "`damage`, `miss` or `skill_used`".
const OWN_HITS: [&str; 2] = ["damage", "skill_used"];
/// TST-051 (Q-2562): the weapon's swing clips, as CS's line names them: the first and the second clip the swing's
/// binding row gives ([`super::CLIP_MAPPING`]).
pub const SWING_CLIPS: [&str; 2] = ["a", "b"];
/// TST-051 (Q-2562): "at most 16 plays" of a row with the orders of its swings' clips.
pub const MAX_ORDERS: usize = 16;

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
    /// `missing` (in the reference run, not in CS's line), `extra` (in CS's line, not in the reference run), `count`
    /// (both have the kind, a different number of times: none of it is paired), `timing`, or `message` (a refusal's
    /// line reads otherwise).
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
    /// TST-051 (Q-2560): a timing difference's reference measures over the takes compared, the earliest and the
    /// latest, where more than one take is compared: CS's lies outside them on one side by more than the limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<[f64; 2]>,
    /// A `message` difference's text on each side, CS's then the reference run's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub messages: Option<[Option<String>; 2]>,
    /// TST-051A item 4: the line of a kind paired by its text (a `skill_used` by its skill's line, a refusal by its
    /// text), which the `missing`, `extra` or `count` events share.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A `count` difference's times on each side, CS's then the reference run's, in the line's order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<[Vec<f64>; 2]>,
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
    /// CS's events of a swing whose clip no reference run's same swing plays: its start, hits and end, and the start
    /// that follows its end without naming a step (TST-051, Q-2552).
    pub not_covered: Vec<Event>,
    pub missed_frames: Vec<MissedFrames>,
    /// The number of reference runs (takes).
    pub runs: usize,
    /// TST-051A item 6 (Q-2368, Q-2550): the reference runs compared (from 1): the group of takes the row passes by,
    /// or, when no group passes, the one with the fewest differences.
    pub takes: Vec<usize>,
    /// The first take of the group shown when no group holds CS's count of every kind, with the number of events its
    /// counts differ by: the row fails with the group's differences.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nearest: Option<Nearest>,
    /// TST-051A item 6 (Q-2550): the takes grouped by their own count of every kind, in the order of their first take.
    pub groups: Vec<TakeGroup>,
    /// TST-051 (Q-2552): where a swing is left uncovered, the play that covers it: the sequence played again with the
    /// swing clips of the row's first take that names them, in their order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<Replay>,
    /// TST-051 (Q-2562): where the row fails and no take names its swing clips, the orders of the weapon's clips for
    /// the row's swings that the runner plays it with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orders: Option<ClipOrders>,
    /// TST-051A item 5 (Q-2576): the pairs the takes compared make across the window's end or start, an event inside
    /// it with one of its kind on the other side just outside it; both count as inside.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edge_pairs: Vec<EdgePair>,
}

/// TST-051 (Q-2552): a play of the sequence with a take's swing clips: the take (from 1), and the clips its swings
/// play over its whole line as recorded, in their order. A swing past them is drawn as always.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Replay {
    pub run: usize,
    pub clips: Vec<String>,
}

/// TST-051 (Q-2562): "Where no take names its clips and the row fails, the runner plays it again with each order of
/// the weapon's swing clips for the row's swings, at most 16 plays, and the row passes when one of them does; the
/// report names that order." The weapon's clips are [`SWING_CLIPS`]. A play fixes the own swings' clips from the
/// sequence's start ([`ClipOrders::queue`]): CS's swings before the row's keep the clips its first play drew, the row's
/// take the order's, and a swing past them is drawn as always. A swing while moving ([`Event::moving_swing`]) has a
/// single clip, the same for every weapon, so there is nothing to try for it: it takes no part in the orders, and the
/// replay hook gives it none of the clips (cs-world's `fix_own_swing_clips`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ClipOrders {
    /// The clips CS's first play drew for its own standing swings before the row's, in their order.
    pub before: Vec<String>,
    /// The row's swings whose clip is tried: CS's standing swings that name a clip from the first to the last in the
    /// row's window.
    pub swings: usize,
    /// The row's swings while moving, which play their one clip in every order, for the summary.
    pub moving: usize,
    /// How many orders there are: the number of clips to the power of the row's swings (at most `usize::MAX`).
    pub all: usize,
    /// The orders played, each the clips of the row's swings in their order: all of them, or where there are more
    /// than [`MAX_ORDERS`], the first 16. The spec does not say which 16; they are counted in base 2 with the row's
    /// first swing changing fastest, so every order of its first four swings is tried and the later swings keep the
    /// first clip.
    pub orders: Vec<Vec<String>>,
}

impl ClipOrders {
    /// The orders of the weapon's [`SWING_CLIPS`] for `swings` swings after the clips `before`, at most [`MAX_ORDERS`]
    /// of them: order `n` gives swing `i` (from 0) the clip at digit `i` of `n` in base 2, the first swing changing
    /// fastest.
    pub fn new(before: Vec<String>, swings: usize) -> Self {
        let clips = SWING_CLIPS.len();
        let all = (0..swings)
            .try_fold(1_usize, |all, _| all.checked_mul(clips))
            .unwrap_or(usize::MAX);
        let orders = (0..all.min(MAX_ORDERS))
            .map(|number| {
                let mut rest = number;
                (0..swings)
                    .map(|_| {
                        let clip = SWING_CLIPS.get(rest % clips).copied().unwrap_or_default();
                        rest /= clips;
                        clip.to_owned()
                    })
                    .collect()
            })
            .collect();
        Self {
            before,
            swings,
            moving: 0,
            all,
            orders,
        }
    }

    /// The clips a play with `order` fixes from the sequence's start, one for each standing swing: the swings' before
    /// the row's, then the order's. A swing while moving takes none.
    pub fn queue(&self, order: &[String]) -> Vec<String> {
        self.before.iter().chain(order).cloned().collect()
    }
}

/// TST-051A item 6: the take named when no group holds CS's count of every kind: the first of the group shown, with
/// the events its counts differ from CS's by (the sum over the kinds of the difference in count).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Nearest {
    pub run: usize,
    pub counted: usize,
}

/// TST-051A item 6 (Q-2550): a group of the takes whose own count of every kind, `action_end` and `action_start`
/// included, is the same, and how CS compares with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TakeGroup {
    /// Its takes (from 1).
    pub takes: Vec<usize>,
    /// The events its counts differ from CS's by once CS's joins left over (item 7) are out: 0 where they are CS's.
    pub counted: usize,
    /// The differences of CS's comparison with the group's takes.
    pub differences: usize,
}

/// One reference run's comparison with CS's line before the takes are chosen.
struct Take {
    /// The events its counts differ from CS's by.
    counted: usize,
    /// Its missing, extra and count differences.
    found: Vec<Difference>,
    /// Its message differences.
    messages: Vec<Difference>,
    /// The measure of each CS event it pairs, by the event's index.
    measures: Vec<(usize, Measure)>,
    /// CS's events it leaves out as a swing's whose clip its same swing does not play (TST-051).
    unmatched: BTreeSet<usize>,
    /// CS's events of the joins left over against it (item 7).
    left_over: BTreeSet<usize>,
    /// TST-051A item 5 (Q-2576): CS's events outside the window that another take pairs across its edge and this one
    /// does not: they are not in its comparison.
    absent: BTreeSet<usize>,
    /// Its pairs across the window's edges.
    edge_pairs: Vec<EdgePair>,
}

/// TST-051A item 6 (Q-2550): CS's comparison with one group of takes.
#[derive(Default)]
struct Judged {
    /// The takes compared (from 0): the group's whose counts differ from CS's by the fewest events, which is all of
    /// them unless a swing's clip leaves some of a take's events out.
    takes: Vec<usize>,
    /// The events those takes' counts differ from CS's by.
    counted: usize,
    differences: Vec<Difference>,
    /// CS's events not covered: every take compared leaves them out, as a swing's whose clip its same swing does not
    /// play or as a join left over, and one as the former.
    uncovered: BTreeSet<usize>,
    /// The number of CS's events in the window for these takes: its events inside it, and those outside it that one
    /// of them pairs across its edge (item 5, Q-2576).
    line: usize,
    /// The takes' pairs across the window's edges.
    edge_pairs: Vec<EdgePair>,
}

impl Judged {
    /// The group's verdict on CS's line in the window.
    fn status(&self) -> Status {
        if !self.differences.is_empty() {
            Status::Fail
        } else if !self.uncovered.is_empty() && self.uncovered.len() == self.line {
            Status::NotCovered
        } else {
            Status::Pass
        }
    }

    /// How near CS the group is beside `other` (`Less` is nearer): a pass before a row not covered before a failure,
    /// and of two failures the one with fewer differences per take compared, so that a group of more takes is not
    /// charged for each of them showing the same difference.
    fn nearer(&self, other: &Self) -> std::cmp::Ordering {
        let rank = |group: &Self| match group.status() {
            Status::Pass => 0,
            Status::NotCovered => 1,
            Status::Fail => 2,
        };
        let per_take = |group: &Self, by: &Self| group.differences.len() * by.takes.len().max(1);
        rank(self)
            .cmp(&rank(other))
            .then_with(|| per_take(self, other).cmp(&per_take(other, self)))
    }
}

/// Whether `t` lies in the window `[from, to)`.
fn inside(t: f64, [from, to]: [f64; 2]) -> bool {
    from <= t && t < to
}

/// Whether `event` belongs to `window`: an event that names a step belongs to the window that holds its step's key
/// (its `t` in `steps`), whatever its own time, as a reference time less the recording's delay may come just before
/// the key; one whose key lies in none of `windows` (the windows of the sequence's rows), or that names no step,
/// belongs to the window that holds its own time.
fn belongs(event: &Event, window: [f64; 2], windows: &[[f64; 2]], steps: &[f64]) -> bool {
    match event.step.and_then(|step| steps.get(step)).copied() {
        Some(key) if inside(key, window) => true,
        Some(key) if windows.iter().any(|&other| inside(key, other)) => false,
        _ => inside(event.t, window),
    }
}

/// The compared events of `events` that belong to `window` ([`belongs`]), in the event line's order.
fn within(events: &[Event], window: [f64; 2], windows: &[[f64; 2]], steps: &[f64]) -> Vec<Event> {
    let mut kept: Vec<_> = events
        .iter()
        .filter(|event| event.compared() && belongs(event, window, windows, steps))
        .cloned()
        .collect();
    canonical(&mut kept, Event::key);
    kept
}

/// TST-051A item 5 (Q-2576): the compared events of `events` that belong to no compared window, neither to `window`
/// nor to any of `windows` ([`belongs`]), in the event line's order: the ones that may partner an event across
/// `window`'s edge. Each lies before the window's start or at or after its end by its own time.
fn beyond(events: &[Event], window: [f64; 2], windows: &[[f64; 2]], steps: &[f64]) -> Vec<Event> {
    let mut kept: Vec<_> = events
        .iter()
        .filter(|event| {
            event.compared()
                && std::iter::once(&window)
                    .chain(windows)
                    .all(|&other| !belongs(event, other, windows, steps))
        })
        .cloned()
        .collect();
    canonical(&mut kept, Event::key);
    kept
}

/// TST-051A item 5 (Q-2576): a pair made across a window's edge, which the report names: the reference run (from 1),
/// CS's event's kind, the edge (`end` or `start`) and its time, both sides' times, and the side whose event lies
/// outside the window (`cs` or `reference`). Both events count as inside for that run, for item 6 too.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EdgePair {
    pub run: usize,
    pub event: String,
    pub edge: &'static str,
    pub at: f64,
    pub cs_t: f64,
    pub reference_t: f64,
    pub outside: &'static str,
}

/// TST-051A item 5 (Q-2576): one take's pairs across the window's edges: the events outside the window it takes in,
/// CS's by their places in CS's line beyond the window and the take's by theirs in its own ([`beyond`]), and the
/// pairs for the report.
#[derive(Default)]
struct Crossings {
    cs: BTreeSet<usize>,
    reference: BTreeSet<usize>,
    pairs: Vec<EdgePair>,
}

/// TST-051A item 5 (Q-2576): how far the reference run's `theirs` lies from CS's `ours`, one inside the window and
/// the other outside it, and whether "the two are within their limit of each other (items 3, 10 and 12 included)":
/// the reference's time inside CS's span ([`cs_span`]: an end's blend, item 2; a start's lateness, item 3; a periodic
/// tick's earliness, item 10; a projectile's hit's, item 12) or outside it by no more than the limit, 2 frames for an
/// event caused by input and [`OTHER_LIMIT`] for any other or for what the server's answer brings, as [`Measure::of`]
/// gives them.
fn edge_off(ours: &Event, theirs: &Event) -> (f64, bool) {
    let base = if theirs.step.is_some() && !SERVER_ANSWER.contains(&theirs.kind.as_str()) {
        STEP_LIMIT
    } else {
        OTHER_LIMIT
    };
    let span = cs_span(ours, base);
    let off = (ours.t - theirs.t).max(theirs.t - (ours.t + span)).max(0.0);
    (off, off <= base + ROUNDING)
}

/// TST-051A item 5 (Q-2576): one way to share a pairing's events without a partner between the window's two edges:
/// how many are paired at the start and at the end, and how many of the pairs in the window then lie outside their
/// limit ([`edge_off`]), and by how much time all the pairs do.
struct Split {
    start: usize,
    end: usize,
    outside: usize,
    off: f64,
}

impl Split {
    /// More pairs across the edges than `other`, or as many and fewer pairs outside their limits, or as many and less
    /// time outside them.
    fn better(&self, other: &Self) -> bool {
        let (pairs, other_pairs) = (self.start + self.end, other.start + other.end);
        pairs > other_pairs
            || (pairs == other_pairs
                && (self.outside < other.outside || (self.outside == other.outside && self.off < other.off)))
    }
}

/// TST-051A item 5 (Q-2576): "At a window's end or start, an event inside it that has no partner there is paired with
/// one of its kind on the other side that lies outside the window, when the two are within their limit of each other
/// (items 3, 10 and 12 included) and that partner belongs to no compared window." Run `run`'s pairs across the edges
/// of `window`, from CS's and the take's events in the window (`inside`, CS's first) and of no compared window
/// (`outside`, [`beyond`]). Within each [`Pairing`] (item 4, by the take's events in the window) the side with more
/// events in the window has as many without a partner there as it has more, and the other side's events of the
/// pairing outside the window partner them, first with first: at the start the nearest before it with the side's
/// first events, at the end the first after it with its last. Each such pair must lie within its limit. Where the
/// events without a partner can be shared between the two edges in more than one way, the comparison takes the way
/// that pairs the most, then the one whose pairs in the window (first with first, after those at the start) lie
/// outside their limits the fewest times, then by the least time, and of equals the end before the start: the spec
/// does not say which event lacks a partner where both edges offer one. "Without such a partner the event is extra or
/// missing as before, however near the edge it lies."
fn across<'a>(
    run: usize,
    window: [f64; 2],
    inside: [&'a [Event]; 2],
    outside: [&'a [Event]; 2],
) -> Crossings {
    let [from, to] = window;
    let [cs_in, reference_in]: [Entries<'a>; 2] = inside.map(|events| events.iter().enumerate().collect());
    let pairing = pairing_rule(&reference_in);
    let mut crossings = Crossings::default();
    for (key, [cs_side, reference_side]) in by_pairing(&cs_in, &reference_in) {
        // The side with more events in the window (`long`) and the other, whose events outside it may partner them.
        let (long, longer, shorter, others) = match cs_side.len().cmp(&reference_side.len()) {
            std::cmp::Ordering::Greater => (Side::Cs, cs_side, reference_side, outside[1]),
            std::cmp::Ordering::Less => (Side::Reference, reference_side, cs_side, outside[0]),
            std::cmp::Ordering::Equal => continue,
        };
        let excess = longer.len() - shorter.len();
        let partners = others
            .iter()
            .enumerate()
            .filter(|&(_, event)| pairing(event) == key);
        let mut after: Entries<'a> = partners.clone().filter(|(_, event)| event.t >= to).collect();
        after.sort_by(|a, b| a.1.t.total_cmp(&b.1.t));
        // Nearest the start first.
        let mut before: Entries<'a> = partners.filter(|(_, event)| event.t < from).collect();
        before.sort_by(|a, b| b.1.t.total_cmp(&a.1.t));
        // A pair of the long side's `mine` and the other side's `other`, held as CS's event with the take's.
        let off = |mine: &Event, other: &Event| match long {
            Side::Cs => edge_off(mine, other),
            Side::Reference => edge_off(other, mine),
        };
        // The pairs across the edges of a split: the long side's first `start` with the `start` events nearest before
        // the start, in time order, and its events after its pairs in the window with the first `end` after the end.
        let edges = |start: usize, end: usize| {
            let starting = (0..start).filter_map(|at| {
                Some((
                    longer.get(at)?.1,
                    *before.get(start.checked_sub(at + 1)?)?,
                    "start",
                ))
            });
            let ending = (0..end)
                .filter_map(|at| Some((longer.get(start + shorter.len() + at)?.1, *after.get(at)?, "end")));
            starting.chain(ending).collect::<Vec<_>>()
        };
        let mut best: Option<Split> = None;
        for start in 0..=excess.min(before.len()) {
            for end in 0..=(excess - start).min(after.len()) {
                let crossing = edges(start, end);
                if crossing.iter().any(|&(mine, (_, other), _)| !off(mine, other).1) {
                    continue;
                }
                let mut split = Split {
                    start,
                    end,
                    outside: 0,
                    off: crossing
                        .iter()
                        .map(|&(mine, (_, other), _)| off(mine, other).0)
                        .sum(),
                };
                for (&(_, mine), &(_, other)) in longer.iter().skip(start).zip(&shorter) {
                    let (time, held) = off(mine, other);
                    split.outside += usize::from(!held);
                    split.off += time;
                }
                if best.as_ref().is_none_or(|known| split.better(known)) {
                    best = Some(split);
                }
            }
        }
        let Some(Split { start, end, .. }) = best else {
            continue;
        };
        for (mine, (at, other), edge) in edges(start, end) {
            let (ours, theirs) = match long {
                Side::Cs => (mine, other),
                Side::Reference => (other, mine),
            };
            let taken = match long {
                Side::Cs => &mut crossings.reference,
                Side::Reference => &mut crossings.cs,
            };
            taken.insert(at);
            crossings.pairs.push(EdgePair {
                run: run + 1,
                event: ours.kind.clone(),
                edge,
                at: if edge == "end" { to } else { from },
                cs_t: ours.t,
                reference_t: theirs.t,
                outside: match long {
                    Side::Cs => "reference",
                    Side::Reference => "cs",
                },
            });
        }
    }
    crossings.pairs.sort_by(|a, b| a.cs_t.total_cmp(&b.cs_t));
    crossings
}

/// TST-051A item 5 (Q-2576): CS's line in the window `inside` with its events `beyond` it at `taken` (their places
/// there) merged in, in the line's order ([`canonical`]), and the place in the result of each one taken, by its place
/// beyond.
fn merged(
    inside: Vec<Event>,
    beyond: &[Event],
    taken: &BTreeSet<usize>,
) -> (Vec<Event>, BTreeMap<usize, usize>) {
    let mut line = inside;
    line.extend(taken.iter().filter_map(|&at| beyond.get(at).cloned()));
    canonical(&mut line, Event::key);
    let mut places = BTreeMap::new();
    for &at in taken {
        let Some(event) = beyond.get(at) else {
            continue;
        };
        if let Some(place) = (0..line.len())
            .find(|place| line.get(*place) == Some(event) && !places.values().any(|known| known == place))
        {
            places.insert(at, place);
        }
    }
    (line, places)
}

/// A swing: an `action_start` that names its clip, with what only its clip's length decides ([`chanced`]), by their
/// indexes in the line.
struct Swing {
    clip: Option<String>,
    members: Vec<usize>,
}

/// TST-051 (Q-2552): the kinds before the next of which a swing's hits come.
const AFTER_SWING: [&str; 3] = ["skill_used", "cast_started", "action_start"];

/// TST-051 (Q-2552): the swings of `events` (each event with its index in the line, in the line's order) with what
/// only their clip's length decides, which a swing whose clip no take plays leaves uncovered on both sides: its start,
/// its hits (`damage` or `miss`) up to the next `skill_used`, `cast_started` or `action_start`, its end, and the
/// `action_start` that follows its end without naming a step. Its end is its first `action_end` before that bound
/// (the reading the comparison takes): a swing that runs into the next action with no rest the line shows has no end
/// of its own, the joined action's end is the next action's, and the shots of that action (after their `skill_used`)
/// are not its hits. The start that follows its end is the bound itself when it names no step; another bound (a
/// `skill_used` before it, or a start that names a step) leaves none. A swing starts at each `action_start` that names
/// its clip.
fn chanced<'a>(events: impl IntoIterator<Item = (usize, &'a Event)>) -> Vec<Swing> {
    let mut swings: Vec<Swing> = Vec::new();
    // The open swing's state: whether its end has come.
    let mut open: Option<bool> = None;
    for (index, event) in events {
        let kind = event.kind.as_str();
        if let Some(ended) = open
            && let Some(swing) = swings.last_mut()
        {
            match kind {
                "damage" | "miss" => swing.members.push(index),
                "action_end" if !ended => {
                    swing.members.push(index);
                    open = Some(true);
                }
                "action_start" if ended && event.step.is_none() => {
                    swing.members.push(index);
                    open = None;
                }
                _ if AFTER_SWING.contains(&kind) => open = None,
                _ => {}
            }
        }
        if kind == "action_start" && event.clip.is_some() {
            swings.push(Swing {
                clip: event.clip.clone(),
                members: vec![index],
            });
            open = Some(false);
        }
    }
    swings
}

/// TST-051 (Q-2552): the play that covers a swing left uncovered by chance: the first take, in their order, whose
/// line in the window (`runs`, by take) names a swing's clip, with the clips the swings of its whole line as recorded
/// (`recorded`) play, in time order, so CS's swings take them from the sequence's start. `None` when no take names
/// one.
fn covering_replay(recorded: &[Run], runs: &[Vec<Event>]) -> Option<Replay> {
    let names = |event: &Event| event.kind == "action_start" && event.clip.is_some();
    let run = runs.iter().position(|events| events.iter().any(names))?;
    let mut line: Vec<&Event> = recorded
        .get(run)?
        .events
        .iter()
        .filter(|event| names(event))
        .collect();
    line.sort_by(|a, b| a.t.total_cmp(&b.t));
    Some(Replay {
        run: run + 1,
        clips: line.into_iter().filter_map(|event| event.clip.clone()).collect(),
    })
}

/// TST-051A item 4 (Q-2363): what an event is paired by within a reference run: its kind ([`Event::key`], so `damage`
/// and `miss` are one), and for a kind that carries its line ([`WITH_MESSAGE`]: a `skill_used` names its skill there,
/// a refusal its reason) the line's words, where the run gives the line on each of its events of the kind. A run that
/// leaves the line out of one of them pairs the kind as a whole and compares the lines it gives (`message`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Pairing<'a> {
    kind: &'a str,
    /// The line's words, where the kind is paired by its text; an event without a line has none.
    text: Option<Vec<&'a str>>,
}

/// A side's compared events, each with its index in the side's line.
type Entries<'a> = Vec<(usize, &'a Event)>;

/// TST-051A item 6 (Q-2550): a take's own count of each [`Pairing`].
type Counts<'a> = Vec<(Pairing<'a>, usize)>;

/// A pair: CS's event, by its index in CS's line, the reference run's, and the pair before it in its pairing
/// (TST-051A item 11, Q-2542).
type Paired<'a> = (usize, &'a Event, &'a Event, Option<(&'a Event, &'a Event)>);

/// The [`Pairing`] of an event where a reference run's events in the window are `theirs`: the kinds of
/// [`WITH_MESSAGE`] are paired by their text where the run gives the line on each of its events of the kind.
fn pairing_rule<'a>(theirs: &[(usize, &'a Event)]) -> impl Fn(&'a Event) -> Pairing<'a> + use<'a> {
    let by_text: BTreeSet<&'static str> = WITH_MESSAGE
        .iter()
        .copied()
        .filter(|&kind| {
            theirs
                .iter()
                .filter(|(_, event)| event.key() == kind)
                .all(|(_, event)| event.message.is_some())
        })
        .collect();
    move |event: &'a Event| Pairing {
        kind: event.key(),
        text: by_text
            .contains(event.key())
            .then(|| words(event.message.as_deref().unwrap_or_default())),
    }
}

/// CS's events `ours` and a reference run's `theirs` by their [`Pairing`], each side's in the line's order.
fn by_pairing<'a>(
    ours: &[(usize, &'a Event)],
    theirs: &[(usize, &'a Event)],
) -> BTreeMap<Pairing<'a>, [Entries<'a>; 2]> {
    let pairing = pairing_rule(theirs);
    let mut groups: BTreeMap<Pairing<'a>, [Entries<'a>; 2]> = BTreeMap::new();
    for (side, entries) in [ours, theirs].into_iter().enumerate() {
        for &(index, event) in entries {
            if let Some(list) = groups.entry(pairing(event)).or_default().get_mut(side) {
                list.push((index, event));
            }
        }
    }
    groups
}

/// The earliest time a difference names, which orders a run's differences.
fn earliest(difference: &Difference) -> f64 {
    let listed = difference
        .times
        .iter()
        .flatten()
        .filter_map(|times| times.first().copied());
    difference
        .cs_t
        .into_iter()
        .chain(difference.reference_t)
        .chain(listed)
        .fold(f64::INFINITY, f64::min)
}

/// The kinds of an action's end and start, a join's two events (TST-051A item 7).
const ACTIONS: [&str; 2] = ["action_end", "action_start"];

/// The entries of `entries` of `kind`, in the line's order.
fn of_kind<'a>(entries: &[(usize, &'a Event)], kind: &str) -> Entries<'a> {
    entries
        .iter()
        .copied()
        .filter(|(_, event)| event.kind == kind)
        .collect()
}

/// TST-051A items 7 and 9 (Q-2392, Q-2561): one way through one side's ends and starts while the events left over are
/// chosen: its pairs outside their limits, the time they lie outside them, the groups it leaves out (by their order),
/// how many ends and starts those are, and the pairs caused by input it has made ([`Input`]), which later events are
/// measured from.
#[derive(Clone, Debug, Default)]
struct Path {
    outside: usize,
    off: f64,
    dropped: Vec<usize>,
    counts: [usize; 2],
    inputs: Vec<Input>,
}

/// A pair caused by input, which later events are measured from: CS's time, the time CS's event counts at when an
/// event is measured from it ([`anchor_point`], Q-2541), and the reference run's time.
type Input = (f64, f64, f64);

impl Path {
    /// Fewer pairs outside their limits than `other`, or as many and less time outside them.
    fn better(&self, other: &Self) -> bool {
        self.outside < other.outside || (self.outside == other.outside && self.off < other.off)
    }
}

/// Puts `path` at `at` of `paths` unless the one there pairs as well: of equals, the first offered stays.
fn offer(paths: &mut BTreeMap<[usize; 2], Path>, at: [usize; 2], path: Path) {
    match paths.entry(at) {
        std::collections::btree_map::Entry::Vacant(slot) => {
            slot.insert(path);
        }
        std::collections::btree_map::Entry::Occupied(mut slot) => {
            if path.better(slot.get()) {
                slot.insert(path);
            }
        }
    }
}

/// Which side's events [`left_over`] leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Cs,
    Reference,
}

/// A group of one side's events that is left over whole or not at all, by their indexes in the side's line: an
/// `action_end` and the `action_start` after it, or an `action_end` alone where a `sit_start` follows it.
type Optional = [Option<usize>; 2];

/// TST-051A items 7 and 9: CS's events of `ours` (each with its index in CS's line) that may be left over where a take
/// lacks them. Item 7 (Q-2369): each join, an `action_end` and the `action_start` on its frame, both marked `join`.
/// Item 9 (Q-2561): each rest that lasts less than [`BRIEF_REST`] "in CS from the close of the span", the end's
/// `until` (its frame without one), "to the next `action_start` or `sit_start`": its end and its start, or its end
/// alone before a `sit_start`, which stays the sit's. A join is no such rest.
fn cs_optional(ours: &[(usize, &Event)]) -> Vec<Optional> {
    let mut groups: Vec<Optional> = Vec::new();
    for &(end, event) in ours
        .iter()
        .filter(|(_, event)| event.kind == "action_end" && event.join)
    {
        if let Some(&(start, _)) = ours.iter().find(|&&(at, start)| {
            start.kind == "action_start"
                && start.join
                && (start.t - event.t).abs() < 1e-9
                && !groups.iter().any(|group| group[1] == Some(at))
        }) {
            groups.push([Some(end), Some(start)]);
        }
    }
    let close = |event: &Event| event.until.unwrap_or(event.t);
    groups.extend(brief_rests(ours, close));
    groups
}

/// TST-051A item 9 (Q-2561): the rests of `entries` (a side's events, each with its index in its line) that last less
/// than [`BRIEF_REST`] from `close` of their `action_end` to the next action event when that is an `action_start` or a
/// `sit_start`: the end and the start, or the end alone before a `sit_start`. Neither event may be a CS join (item 7).
fn brief_rests(entries: &[(usize, &Event)], close: impl Fn(&Event) -> f64) -> Vec<Optional> {
    let mut lined: Vec<(usize, &Event)> = entries.to_vec();
    // By time, an end before a start of the same time, the line's order otherwise (the sort is stable).
    lined.sort_by(|(_, a), (_, b)| {
        a.t.total_cmp(&b.t)
            .then_with(|| (a.kind == "action_start").cmp(&(b.kind == "action_start")))
    });
    let mut rests = Vec::new();
    for (at, &(end, event)) in lined.iter().enumerate() {
        if event.kind != "action_end" || event.join {
            continue;
        }
        let next =
            lined.get(at + 1..).unwrap_or_default().iter().find(|(_, later)| {
                matches!(later.kind.as_str(), "action_start" | "action_end" | "sit_start")
            });
        if let Some(&(start, later)) = next
            && !later.join
            && later.kind != "action_end"
            && later.t - close(event) < BRIEF_REST - REST_TOLERANCE
        {
            rests.push([Some(end), (later.kind == "action_start").then_some(start)]);
        }
    }
    rests
}

/// TST-051A item 9 (Q-2561): a reference run's `events` as recorded, item 9's rests under 0.1 s already out, with each
/// rest under [`BRIEF_REST`] on the reference's side, "from its `action_end`" to the next `action_start` or `sit_start`,
/// marked ([`Event::brief_rest`]) on its end and its start, before the recording's delay moves either.
fn marked_brief_rests(events: &[Event]) -> Vec<Event> {
    let entries: Vec<(usize, &Event)> = events.iter().enumerate().collect();
    let mut marks: BTreeMap<usize, usize> = BTreeMap::new();
    for (number, rest) in brief_rests(&entries, |event| event.t).into_iter().enumerate() {
        marks.extend(rest.into_iter().flatten().map(|index| (index, number)));
    }
    events
        .iter()
        .enumerate()
        .map(|(index, event)| Event {
            brief_rest: marks.get(&index).copied(),
            ..event.clone()
        })
        .collect()
}

/// TST-051A item 9 (Q-2561): the marked rests of a take's line in the window `theirs` ([`marked_brief_rests`]), each by
/// the indexes of its end and its start that the window holds.
fn reference_optional(theirs: &[(usize, &Event)]) -> Vec<Optional> {
    let mut rests: BTreeMap<usize, Optional> = BTreeMap::new();
    for &(index, event) in theirs {
        if let Some(number) = event.brief_rest {
            let rest = rests.entry(number).or_default();
            match event.kind.as_str() {
                "action_end" => rest[0] = Some(index),
                "action_start" => rest[1] = Some(index),
                _ => {}
            }
        }
    }
    rests.into_values().collect()
}

/// TST-051A items 7 and 9 (Q-2392, Q-2561): the events of `side` left over once CS's ends and starts (`ours`) are
/// paired with the reference run `theirs`'s like any other end and start (items 2 and 3), as their indexes in that
/// side's line. They are of `groups` ([`cs_optional`] on CS's side: its joins and its rests under 0.2 s;
/// [`reference_optional`] on the take's: its rests under 0.2 s), and only these are dropped from the take's
/// comparison and its item 6 counts; a group is never dropped before the pairing, and is left over whole.
///
/// Where `side` has more ends or more starts than the other, as many of its ends and starts are left over as its
/// groups allow without leaving it fewer than the other: those whose leaving out lets the rest pair, first with first
/// within the kind (item 4), with the fewest pairs outside their limits and then the least time outside them; of
/// equals, the later groups are the ones left over (the reading of item 7 the comparison takes, Q-2392: item 7 says
/// which joins are dropped, not how to choose among them). A pair is measured as the comparison measures it
/// ([`Measure::of`]: from its step's key in `steps`, else from the last pair caused by input before it, of any kind,
/// or the window start `from`). None is left over where `side` has as many ends and as many starts as the other, or
/// fewer, so a rest the other side shows too is paired and compared, and a reference end and start under 0.2 s apart
/// with no CS join near them are no difference only as a rest CS lacks (Q-2561). The swings are matched by their clips
/// only after this (TST-051), so the choice reads times alone.
fn left_over(
    run: usize,
    side: Side,
    [ours, theirs]: [&[(usize, &Event)]; 2],
    groups: &[Optional],
    from: f64,
    steps: &[f64],
) -> BTreeSet<usize> {
    /// A step of the walk through the side's action events in time order: an end or a start by its kind (its index in
    /// [`ACTIONS`]) and its place among the side's events of the kind, or a group by its order.
    enum Item {
        One(usize, usize),
        Group(usize),
    }
    let cs = ACTIONS.map(|kind| of_kind(ours, kind));
    let reference = ACTIONS.map(|kind| of_kind(theirs, kind));
    let (leaving, other) = match side {
        Side::Cs => (&cs, &reference),
        Side::Reference => (&reference, &cs),
    };
    // Each group by the places of its end among the side's ends and of its start among its starts.
    let place = |kind: usize, index: Option<usize>| {
        index.and_then(|index| leaving.get(kind)?.iter().position(|&(at, _)| at == index))
    };
    let groups: Vec<[Option<usize>; 2]> = groups
        .iter()
        .map(|&[end, start]| [place(0, end), place(1, start)])
        .filter(|group| group.iter().any(Option::is_some))
        .collect();
    let more = |kind: usize| {
        let counted = leaving.get(kind).map_or(0, Vec::len);
        counted.saturating_sub(other.get(kind).map_or(0, Vec::len))
    };
    let most = [more(0), more(1)];
    if groups.is_empty() || most == [0, 0] {
        return BTreeSet::new();
    }
    let mut items: Vec<(f64, Item)> = Vec::new();
    for (kind, entries) in leaving.iter().enumerate() {
        for (at, (_, event)) in entries.iter().enumerate() {
            match groups
                .iter()
                .position(|group| group.get(kind).copied().flatten() == Some(at))
            {
                // A group is walked at its end, or at its start when the window holds no end of it.
                Some(group) if kind == 0 || groups.get(group).is_some_and(|group| group[0].is_none()) => {
                    items.push((event.t, Item::Group(group)));
                }
                Some(_) => {}
                None => items.push((event.t, Item::One(kind, at))),
            }
        }
    }
    // A stable sort: of one time, the ends come first.
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    // The pairs caused by input of the other kinds, which leaving out an end or a start does not change.
    let mut inputs: Vec<Input> = Vec::new();
    for (pairing, [cs_side, reference_side]) in &by_pairing(ours, theirs) {
        if ACTIONS.contains(&pairing.kind) || cs_side.len() != reference_side.len() {
            continue;
        }
        inputs.extend(
            cs_side
                .iter()
                .zip(reference_side)
                .filter(|(_, (_, theirs))| theirs.step.is_some())
                .map(|((_, ours), (_, theirs))| (ours.t, anchor_point(ours, theirs), theirs.t)),
        );
    }
    // The side's event of `kind` at `at`, paired with the other side's at that place less the events of the kind
    // `path` left out before it.
    let pair = |path: &mut Path, kind: usize, at: usize| {
        let mine = leaving.get(kind).and_then(|entries| entries.get(at));
        let others = at
            .checked_sub(path.counts.get(kind).copied().unwrap_or_default())
            .and_then(|at| other.get(kind).and_then(|entries| entries.get(at)));
        let (Some(&(_, mine)), Some(&(_, others))) = (mine, others) else {
            path.outside += 1;
            return;
        };
        let (ours, theirs) = match side {
            Side::Cs => (mine, others),
            Side::Reference => (others, mine),
        };
        let anchor = inputs
            .iter()
            .chain(&path.inputs)
            .filter(|&&(cs_t, _, reference_t)| {
                // Before the pair in the comparison's order (CS's time, then the take's), and not after it in the take.
                let before = cs_t < ours.t || (cs_t == ours.t && reference_t < theirs.t);
                before && reference_t <= theirs.t + 1e-9
            })
            .max_by(|a, b| a.0.total_cmp(&b.0).then(a.2.total_cmp(&b.2)))
            .map(|&(_, point, reference_t)| (point, reference_t, String::new()));
        let measure = Measure::of(run, (ours, theirs), anchor.as_ref(), from, steps);
        let off = measure.off();
        path.outside += usize::from(off > measure.base + ROUNDING);
        path.off += off;
        if theirs.step.is_some() {
            path.inputs.push((ours.t, anchor_point(ours, theirs), theirs.t));
        }
    };
    // The best way through by the number of ends and starts left out so far.
    let mut paths: BTreeMap<[usize; 2], Path> = BTreeMap::new();
    offer(&mut paths, [0, 0], Path::default());
    for (_, item) in &items {
        match *item {
            Item::One(kind, at) => {
                for path in paths.values_mut() {
                    pair(path, kind, at);
                }
            }
            Item::Group(group) => {
                let Some(&[end, start]) = groups.get(group) else {
                    continue;
                };
                let cost = [usize::from(end.is_some()), usize::from(start.is_some())];
                let mut next: BTreeMap<[usize; 2], Path> = BTreeMap::new();
                for (&counts, path) in &paths {
                    let to = [counts[0] + cost[0], counts[1] + cost[1]];
                    if to[0] <= most[0] && to[1] <= most[1] {
                        let mut left = path.clone();
                        left.dropped.push(group);
                        left.counts = to;
                        offer(&mut next, to, left);
                    }
                    let mut kept = path.clone();
                    if let Some(end) = end {
                        pair(&mut kept, 0, end);
                    }
                    if let Some(start) = start {
                        pair(&mut kept, 1, start);
                    }
                    offer(&mut next, counts, kept);
                }
                paths = next;
            }
        }
    }
    // The way that leaves the most out, the one that pairs best of equals, the first of those.
    let mut best: Option<([usize; 2], Path)> = None;
    for (counts, path) in paths {
        let replace = best.as_ref().is_none_or(|(known, known_path)| {
            let (sum, known_sum) = (counts[0] + counts[1], known[0] + known[1]);
            sum > known_sum || (sum == known_sum && path.better(known_path))
        });
        if replace {
            best = Some((counts, path));
        }
    }
    let Some((_, path)) = best else {
        return BTreeSet::new();
    };
    path.dropped
        .iter()
        .filter_map(|&group| groups.get(group))
        .flat_map(|&[end, start]| {
            [
                end.and_then(|at| leaving.first()?.get(at)),
                start.and_then(|at| leaving.get(1)?.get(at)),
            ]
        })
        .flatten()
        .map(|&(index, _)| index)
        .collect()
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
    /// input that comes before it on both sides, or the window start `from`.
    fn of(
        run: usize,
        (ours, theirs): (&Event, &Event),
        anchor: Option<&(f64, f64, String)>,
        from: f64,
        steps: &[f64],
    ) -> Self {
        let key = |step: Option<usize>| step.and_then(|step| steps.get(step).copied());
        if let Some(reference_key) = key(theirs.step) {
            let cs_key = key(ours.step).unwrap_or(reference_key);
            let base = if SERVER_ANSWER.contains(&theirs.kind.as_str()) {
                OTHER_LIMIT
            } else {
                STEP_LIMIT
            };
            return Self {
                run,
                reference_t: theirs.t,
                cs: ours.t - cs_key,
                span: cs_span(ours, base),
                reference: theirs.t - reference_key,
                base,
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
            span: cs_span(ours, OTHER_LIMIT),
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
/// [`START_LATENESS`] after its frame, a bow's draw by a skill's key up to [`DRAW_LATENESS`] (item 3, Q-2383). A
/// periodic tick's `damage` (item 10, Q-2540) reaches [`PERIODIC_EARLINESS`] less its limit `base`, so that with the
/// limit it may come [`PERIODIC_EARLINESS`] before the reference's. A `damage`, `miss` or `mp_used` that answers a
/// `ProjectileHit` (item 12, Q-2554) reaches [`PROJECTILE_EARLINESS`], so it may come that much earlier than the
/// limit allows. Every other event is a point.
fn cs_span(event: &Event, base: f64) -> f64 {
    match event.kind.as_str() {
        "action_end" => event.until.map_or(0.0, |until| (until - event.t).max(0.0)),
        // Q-2383: a bow's draw by a skill's key.
        "action_start" if event.draw => DRAW_LATENESS,
        "action_start" => START_LATENESS,
        // Q-2540: earlier only; a later tick has the limit alone.
        "damage" if event.periodic => (PERIODIC_EARLINESS - base).max(0.0),
        // Q-2554: earlier only, on top of the limit; a later hit has the limit alone.
        "damage" | "miss" | "mp_used" if event.projectile => PROJECTILE_EARLINESS,
        _ => 0.0,
    }
}

/// TST-051A item 11 (Q-2541): the time CS's `ours`, paired with the reference run's `theirs`, counts at when a later
/// event is measured from it. A CS span (an action's end, to the end of its blend) or a start that item 3 lets come
/// late counts at its point nearest the reference's time, as a pair is held to its limit (item 4), so its own
/// allowance is not charged again to the event after it; any other event counts at its own time.
fn anchor_point(ours: &Event, theirs: &Event) -> f64 {
    let span = match ours.kind.as_str() {
        "action_end" | "action_start" => cs_span(ours, OTHER_LIMIT),
        _ => 0.0,
    };
    theirs.t.max(ours.t).min(ours.t + span)
}

/// TST-051A item 11 (Q-2542): the kinds, by their pairing key, of a running automatic attack's shots and strikes that
/// are measured from the one before them: a `skill_used`, and a `damage` or `miss`.
const RUNNING: [&str; 2] = ["skill_used", "damage"];

/// TST-051A item 11 (Q-2542): the pair before `ours` and `theirs` in their pairing (`previous`, the shot or strike
/// before them) when they follow it in a running automatic attack, which they are then measured from: a `skill_used`,
/// `damage` or `miss` that names no step on either side, with no step's key (`steps`) after the one before it and up
/// to its own time on either side. A periodic tick (item 10) is no shot or strike, and nor is the one before it.
/// Otherwise `None`, and the pair is measured as before.
fn running_attack<'a>(
    (ours, theirs): (&Event, &Event),
    previous: Option<(&'a Event, &'a Event)>,
    steps: &[f64],
) -> Option<(&'a Event, &'a Event)> {
    let (cs_before, reference_before) = previous?;
    let between = |from: f64, to: f64| steps.iter().any(|&key| from < key && key <= to + 1e-9);
    (RUNNING.contains(&theirs.key())
        && ours.step.is_none()
        && theirs.step.is_none()
        && !ours.periodic
        && !cs_before.periodic
        && !between(cs_before.t, ours.t)
        && !between(reference_before.t, theirs.t))
    .then_some((cs_before, reference_before))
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
        range: None,
        messages: None,
        text: None,
        times: None,
    }
}

/// TST-051A item 4: a pairing whose events both sides have, a different number of times: it is not paired, and both
/// lists are given.
fn count(pairing: &Pairing, [ours, theirs]: &[Entries; 2], run: usize) -> Difference {
    let times = |entries: &Entries| entries.iter().map(|(_, event)| event.t).collect();
    Difference {
        kind: "count",
        event: pairing.kind.to_owned(),
        run: run + 1,
        cs_t: None,
        reference_t: None,
        step: None,
        measured: None,
        cs_span: None,
        from: None,
        limit: None,
        range: None,
        messages: None,
        text: pairing.text.as_ref().map(|words| words.join(" ")),
        times: Some([times(ours), times(theirs)]),
    }
}

/// Compares CS's event line `cs` with the reference runs `reference` over `window`, the steps' key times being `steps` (the
/// `t` of each `[[step]]`, by index), with the reference times as recorded: [`compare_delayed`] with no delay.
#[cfg(test)]
pub fn compare(cs: &[Event], reference: &[Run], window: [f64; 2], steps: &[f64]) -> Outcome {
    compare_delayed(cs, reference, window, &[window], steps, 0.0)
}

/// TST-051A: the reference runs with the recording's `delay` taken off every time, whatever its kind. Item 1
/// (Q-2374): an event that names a step never counts earlier than that step's key (its `t` in `steps`): when the delay
/// would put it before, it counts at the key's time. An event without a step, or one recorded before its key already,
/// is never moved.
pub fn delayed(reference: &[Run], delay: f64, steps: &[f64]) -> Vec<Run> {
    reference
        .iter()
        .map(|run| Run {
            frames_missed: run.frames_missed,
            events: run
                .events
                .iter()
                .map(|event| {
                    let key = event
                        .step
                        .and_then(|step| steps.get(step))
                        .copied()
                        .filter(|&key| event.t >= key);
                    Event {
                        t: key.map_or(event.t - delay, |key| (event.t - delay).max(key)),
                        until: event.until.map(|until| until - delay),
                        ..event.clone()
                    }
                })
                .collect(),
        })
        .collect()
}

/// TST-051A item 9 (Q-2437): an `action_end` and the next `action_start` less than this many seconds apart are no rest.
pub const SHORT_REST: f64 = 0.1;

/// TST-051A item 9: how far under [`SHORT_REST`] a rest must be to count as shorter. Times written to three decimals
/// put a rest of three frames (0.100 s) a rounding of the f64 subtraction under 0.1, which is no shorter.
const REST_TOLERANCE: f64 = 1e-6;

/// TST-051A item 9 (Q-2535): in CS, how far after the close of an `action_end`'s span (its `until`, the end of its
/// blend into the stance) the next `action_start` still counts as inside it: half a frame.
pub const SPAN_CLOSE_TOLERANCE: f64 = FRAME / 2.0;

/// TST-051A item 9 (Q-2437): `events` with each `action_end` and the next `action_start` less than [`SHORT_REST`]
/// after it taken out, so the two actions count as one: the reading of a picture can't tell a stance of one or two
/// frames from none. Both sides go through it alike, CS's line and each reference run as recorded; the other events
/// and their order are kept. An end and a start of the same frame are a rest of 0 s. A CS join (item 7, Q-2369) is
/// left alone, being paired with the reference's ends and starts before any join is dropped (Q-2392): it neither
/// ends nor starts a rest here. Q-2535: on CS's side (`cs`), a start that comes before the end's span has closed (its
/// `until`), or within [`SPAN_CLOSE_TOLERANCE`] of its close, is no rest either, however long ago the action ended:
/// the figure has not stood in its stance yet. A start after the span is measured from the end's frame as above. The
/// reference side is read from the end's time alone.
fn without_short_rests(events: &[Event], cs: bool) -> Vec<Event> {
    let mut lined: Vec<(usize, &Event)> = events.iter().enumerate().collect();
    // By time, an end before a start of the same time, the line's order otherwise (the sort is stable).
    lined.sort_by(|(_, a), (_, b)| {
        a.t.total_cmp(&b.t)
            .then_with(|| (a.kind == "action_start").cmp(&(b.kind == "action_start")))
    });
    let mut taken_out = BTreeSet::new();
    // The open end: its index, its time and, on CS's side, the close of its span.
    let mut end: Option<(usize, f64, Option<f64>)> = None;
    for (index, event) in lined {
        match event.kind.as_str() {
            _ if event.join => end = None,
            "action_end" => end = Some((index, event.t, event.until.filter(|_| cs))),
            "action_start" => {
                if let Some((end_index, at, until)) = end.take()
                    && (event.t - at < SHORT_REST - REST_TOLERANCE
                        || until.is_some_and(|until| event.t <= until + SPAN_CLOSE_TOLERANCE))
                {
                    taken_out.extend([end_index, index]);
                }
            }
            _ => {}
        }
    }
    events
        .iter()
        .enumerate()
        .filter(|(index, _)| !taken_out.contains(index))
        .map(|(_, event)| event.clone())
        .collect()
}

/// TST-051A item 9 (Q-2561, Q-2568): CS's `events` without "a bow's draw that is cut within 0.25 s, before it shows
/// (item 3's 0.23 s and the frame on which the cut falls)": an `action_start` marked `draw` (item 3) whose next action
/// event is its `action_end` (not a join) no more than [`CUT_DRAW`] after it, or a `sit_start` that closes it (item 8) as soon. "Its `action_start` and `action_end` in
/// CS need no pair": no take can show them, as the reference client shows a draw 0.27 s after its key at the soonest
/// (Q-2383), so they are taken out before item 9's rests are read, and the start that follows the cut is measured as
/// that action's own, not as the end of a rest inside the draw's blend (Q-2535).
fn without_cut_draws(events: &[Event]) -> Vec<Event> {
    let mut lined: Vec<(usize, &Event)> = events.iter().enumerate().collect();
    // By time, an end before a start of the same time, the line's order otherwise (the sort is stable).
    lined.sort_by(|(_, a), (_, b)| {
        a.t.total_cmp(&b.t)
            .then_with(|| (a.kind == "action_start").cmp(&(b.kind == "action_start")))
    });
    let mut taken_out = BTreeSet::new();
    for (at, &(index, event)) in lined.iter().enumerate() {
        if !event.draw || event.kind != "action_start" {
            continue;
        }
        let next =
            lined.get(at + 1..).unwrap_or_default().iter().find(|(_, later)| {
                matches!(later.kind.as_str(), "action_start" | "action_end" | "sit_start")
            });
        if let Some(&(end, later)) = next
            && !later.join
            && later.t - event.t <= CUT_DRAW + REST_TOLERANCE
        {
            match later.kind.as_str() {
                "action_end" => taken_out.extend([index, end]),
                "sit_start" => {
                    taken_out.insert(index);
                }
                _ => {}
            }
        }
    }
    events
        .iter()
        .enumerate()
        .filter(|(index, _)| !taken_out.contains(index))
        .map(|(_, event)| event.clone())
        .collect()
}

/// TST-051A item 6 (Q-2559): whether two takes with equal counts, by their lines in the window `one` and `other`, are
/// still two groups: "when an `action_start` or `action_end` of theirs lies on different sides of an own hit (`damage`,
/// `miss` or `skill_used`) that both show, more than 0.1 s from it in each: one figure swung on through that hit, the
/// other had come to rest before it." The takes' ends and starts, and their hits, are paired first with first within
/// their kind (item 4), as their counts are equal: the `n`th end of one with the `n`th end of the other.
fn parted(one: &[Event], other: &[Event]) -> bool {
    let [one, other] = [one, other].map(|events| {
        let entries: Entries<'_> = events.iter().enumerate().collect();
        by_pairing(&[], &entries)
    });
    // The side of `hit` that `action` lies on, more than [`HIT_SIDE`] from it; 0 within it.
    let side = |action: &Event, hit: &Event| {
        let apart = action.t - hit.t;
        if apart > HIT_SIDE + REST_TOLERANCE {
            1
        } else if apart < -(HIT_SIDE + REST_TOLERANCE) {
            -1
        } else {
            0
        }
    };
    for (pairing, [_, actions]) in one.iter().filter(|(pairing, _)| ACTIONS.contains(&pairing.kind)) {
        let Some([_, other_actions]) = other.get(pairing) else {
            continue;
        };
        for (struck, [_, hits]) in one.iter().filter(|(pairing, _)| OWN_HITS.contains(&pairing.kind)) {
            let Some([_, other_hits]) = other.get(struck) else {
                continue;
            };
            for ((_, action), (_, other_action)) in actions.iter().zip(other_actions) {
                for ((_, hit), (_, other_hit)) in hits.iter().zip(other_hits) {
                    if side(action, hit) * side(other_action, other_hit) < 0 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// TST-051 (Q-2562): the orders a failing row whose takes name no swing clip is played in: CS's own standing swings in
/// its first play's line `played` that name a clip, in time order, the row's from the first to the last that belongs
/// to `window` ([`belongs`]) and the ones before them keeping the clips the play drew. A swing while moving
/// ([`Event::moving_swing`]) is none of them: "a swing while moving has a single clip, the same for all weapons", and
/// the replay hook gives it no clip; the row's are counted for the summary. `None` when the row has no standing swing.
fn clip_orders(
    played: &[Event],
    window: [f64; 2],
    windows: &[[f64; 2]],
    steps: &[f64],
) -> Option<ClipOrders> {
    let row = |event: &&Event| belongs(event, window, windows, steps);
    let swing = |event: &&Event| event.kind == "action_start" && event.clip.is_some();
    let mut standing: Vec<&Event> = played
        .iter()
        .filter(|event| swing(event) && !event.moving_swing)
        .collect();
    standing.sort_by(|a, b| a.t.total_cmp(&b.t));
    let first = standing.iter().position(row)?;
    let last = standing.iter().rposition(row)?;
    let before = standing
        .get(..first)
        .unwrap_or_default()
        .iter()
        .filter_map(|event| event.clip.clone())
        .collect();
    let moving = played
        .iter()
        .filter(|event| swing(event) && event.moving_swing && row(event))
        .count();
    Some(ClipOrders {
        moving,
        ..ClipOrders::new(before, last + 1 - first)
    })
}

/// Compares CS's event line `cs` with the reference runs `reference` over `window`, the steps' key times being `steps` (the
/// `t` of each `[[step]]`, by index). TST-051A: the recording's `delay` (seconds) is taken off every reference time
/// first, so the window holds both lines on one clock. `windows` are the windows of every row over the sequence: an
/// event caused by a key in another row's window is that row's, not this one's ([`belongs`]). Item 9 (Q-2437): before
/// that, a rest too short to see is taken out of both lines ([`without_short_rests`]), and in CS's line a start inside
/// the last end's span too (Q-2535). Item 6 (Q-2550): the takes are grouped by their own count of every kind, and CS
/// is compared with each group whose counts are its own once its joins left over are out ([`judge`]); the row passes
/// by the first group that passes, else it shows the nearest ([`Judged::nearer`]). Q-2551: only the fitting groups
/// that leave the fewest CS events uncovered are asked. Q-2559: takes of equal counts part where an action's start or
/// end lies on different sides of an own hit ([`parted`]). Q-2561: a bow's draw cut before it shows is taken out of
/// CS's line ([`without_cut_draws`]), and a rest under 0.2 s that one side alone shows is left over ([`left_over`]).
/// Q-2560: CS's time lies within the range of the group's takes, or outside by no more than the limit ([`judge`]).
/// Q-2562: a row that fails where no take names its swing clips names the orders to play it in ([`clip_orders`]).
/// Item 5 (Q-2576): after the window's cut, an event inside it with no partner there is paired with one of its kind
/// on the other side outside the window that belongs to no compared window, within their limit of each other
/// ([`across`]); both then count as inside for that take, for item 6's groups and counts too.
pub fn compare_delayed(
    cs: &[Event],
    reference: &[Run],
    window: [f64; 2],
    windows: &[[f64; 2]],
    steps: &[f64],
    delay: f64,
) -> Outcome {
    // Q-2552: the takes as recorded, whose swing clips a replay plays. Q-2562: CS's line as played, whose swings' clips
    // the orders of a replay keep before the row's.
    let (recorded, played) = (reference, cs);
    // TST-051A item 9 (Q-2437): on both sides, a rest under 0.1 s is none, read from the times as recorded. Q-2561: a
    // take's rest under 0.2 s is marked, read from the same times, before the delay moves them.
    let rested: Vec<Run> = reference
        .iter()
        .map(|run| Run {
            frames_missed: run.frames_missed,
            events: marked_brief_rests(&without_short_rests(&run.events, false)),
        })
        .collect();
    let reference = delayed(&rested, delay, steps);
    let reference = reference.as_slice();
    // Q-2561: in CS a bow's draw cut before it shows needs no pair. Q-2535: and a start inside the last end's span, the
    // blend into the stance, is no rest.
    let cs = without_short_rests(&without_cut_draws(cs), true);
    // TST-051A item 5 (Q-2576): the events of no compared window, which may partner an event across the window's edge.
    let cs_beyond = beyond(&cs, window, windows, steps);
    let cs = within(&cs, window, windows, steps);
    // Item 5 (Q-2576): each take's line in the window holds its events outside it that partner one of CS's across
    // an edge, for its item 6 counts too.
    let mut crossed: Vec<Crossings> = Vec::new();
    let mut runs: Vec<Vec<Event>> = Vec::new();
    for (run, events) in reference.iter().enumerate() {
        let inside = within(&events.events, window, windows, steps);
        let outside = beyond(&events.events, window, windows, steps);
        let crossings = across(
            run,
            window,
            [cs.as_slice(), inside.as_slice()],
            [cs_beyond.as_slice(), outside.as_slice()],
        );
        let mut line = inside;
        line.extend(
            crossings
                .reference
                .iter()
                .filter_map(|&at| outside.get(at).cloned()),
        );
        canonical(&mut line, Event::key);
        runs.push(line);
        crossed.push(crossings);
    }
    // CS's events outside the window that a take pairs across an edge join CS's line; each take's comparison holds
    // only those it pairs.
    let taken: BTreeSet<usize> = crossed
        .iter()
        .flat_map(|crossings| crossings.cs.iter().copied())
        .collect();
    let (cs, places) = merged(cs, &cs_beyond, &taken);
    let mut takes: Vec<Take> = Vec::new();
    for (run, (events, crossings)) in runs.iter().zip(&crossed).enumerate() {
        let absent: BTreeSet<usize> = places
            .iter()
            .filter(|(at, _)| !crossings.cs.contains(*at))
            .map(|(_, &place)| place)
            .collect();
        let every: Vec<(usize, &Event)> = cs
            .iter()
            .enumerate()
            .filter(|(index, _)| !absent.contains(index))
            .collect();
        // TST-051A items 7 and 9: CS's joins, and its rests under 0.2 s from the close of the span (Q-2561).
        let cs_groups = cs_optional(&every);
        let theirs: Vec<(usize, &Event)> = events.iter().enumerate().collect();
        // TST-051A item 7 (Q-2369, Q-2392): CS's joins are first paired with the take's ends and starts like any other
        // end and start; only the ones left over are no difference, and they are left out of its comparison and item 6
        // counts, so a paired join counts as an end and a start. Item 9 (Q-2561): a CS rest under 0.2 s that the take
        // lacks is left over alike.
        let kept_out = left_over(run, Side::Cs, [&every, &theirs], &cs_groups, window[0], steps);
        let ours: Vec<(usize, &Event)> = every
            .iter()
            .copied()
            .filter(|(index, _)| !kept_out.contains(index))
            .collect();
        // Q-2561: then a rest under 0.2 s of the take's that CS lacks.
        let unseen = left_over(
            run,
            Side::Reference,
            [&ours, &theirs],
            &reference_optional(&theirs),
            window[0],
            steps,
        );
        let theirs: Vec<(usize, &Event)> = theirs
            .into_iter()
            .filter(|(index, _)| !unseen.contains(index))
            .collect();
        // TST-051 (Q-2392): only then are the swings matched by their order, so a join the take does not show (its two
        // swings are one once it is out) moves the clip match of no later swing. A swing is compared with the run only
        // when the run's swing of its order plays its clip; a side that does not know its clip compares with every run.
        // Q-2552: one the run's swing does not match is left out on both sides with what only its clip's length decides
        // ([`chanced`]).
        let their_swings = chanced(theirs.iter().copied());
        let mut dropped_cs = BTreeSet::new();
        let mut dropped_reference = BTreeSet::new();
        for (index, swing) in chanced(ours.iter().copied()).iter().enumerate() {
            let Some(theirs) = their_swings.get(index) else {
                continue;
            };
            if let (Some(clip), Some(their_clip)) = (&swing.clip, &theirs.clip)
                && clip != their_clip
            {
                dropped_cs.extend(swing.members.iter().copied());
                dropped_reference.extend(theirs.members.iter().copied());
            }
        }
        let ours: Vec<(usize, &Event)> = ours
            .into_iter()
            .filter(|(index, _)| !dropped_cs.contains(index))
            .collect();
        let theirs: Vec<(usize, &Event)> = theirs
            .into_iter()
            .filter(|(index, _)| !dropped_reference.contains(index))
            .collect();
        let groups = by_pairing(&ours, &theirs);
        // TST-051A item 4 (Q-2363): within each pairing, first with first, and only where both sides have it as many
        // times: an event is never paired across a missing or an extra one.
        let mut pairs: Vec<Paired<'_>> = Vec::new();
        let mut take = Take {
            counted: 0,
            found: Vec::new(),
            messages: Vec::new(),
            measures: Vec::new(),
            unmatched: dropped_cs,
            left_over: kept_out,
            absent,
            edge_pairs: crossings.pairs.clone(),
        };
        let found = &mut take.found;
        for (pairing, sides) in &groups {
            let [cs_side, reference_side] = sides;
            take.counted += cs_side.len().abs_diff(reference_side.len());
            let text = pairing.text.as_ref().map(|words| words.join(" "));
            if cs_side.len() == reference_side.len() {
                let paired: Vec<(usize, &Event, &Event)> = cs_side
                    .iter()
                    .zip(reference_side)
                    .map(|(&(index, ours), &(_, theirs))| (index, ours, theirs))
                    .collect();
                let before =
                    std::iter::once(None).chain(paired.iter().map(|&(_, ours, theirs)| Some((ours, theirs))));
                pairs.extend(
                    paired
                        .iter()
                        .zip(before)
                        .map(|(&(index, ours, theirs), before)| (index, ours, theirs, before)),
                );
            } else if cs_side.is_empty() || reference_side.is_empty() {
                for &(_, event) in reference_side {
                    found.push(Difference {
                        text: text.clone(),
                        ..presence("missing", event, run, false)
                    });
                }
                for &(_, event) in cs_side {
                    found.push(Difference {
                        text: text.clone(),
                        ..presence("extra", event, run, true)
                    });
                }
            } else {
                found.push(count(pairing, sides, run));
            }
        }
        found.sort_by(|a, b| earliest(a).total_cmp(&earliest(b)));
        // The pairs in time order, CS's first: an event without a step is measured from the last pair caused by input
        // that comes before it on both sides (the anchor), as a pair of another kind may come the other way round.
        pairs.sort_by(|a, b| a.1.t.total_cmp(&b.1.t).then(a.2.t.total_cmp(&b.2.t)));
        for (at, &(index, ours, theirs, before)) in pairs.iter().enumerate() {
            if WITH_MESSAGE.contains(&theirs.kind.as_str())
                && let Some(message) = theirs.message.as_deref()
                && words(ours.message.as_deref().unwrap_or_default()) != words(message)
            {
                take.messages.push(Difference {
                    kind: "message",
                    messages: Some([ours.message.clone(), theirs.message.clone()]),
                    ..presence("message", ours, run, true)
                });
            }
            // TST-051A item 11 (Q-2542): in a running automatic attack, from the shot or strike before it.
            let shot = running_attack((ours, theirs), before, steps).map(|(cs_shot, shot)| {
                (
                    cs_shot.t,
                    shot.t,
                    format!(
                        "the shot or strike before it ({} at {:.3} s in the reference run)",
                        shot.kind, shot.t
                    ),
                )
            });
            // Q-2541: an input event that is a CS span, or a start item 3 lets come late, at its point nearest the
            // reference's time.
            let anchor = shot.or_else(|| {
                pairs
                    .get(..at)
                    .unwrap_or_default()
                    .iter()
                    .rev()
                    .find(|(_, _, input, _)| input.step.is_some() && input.t <= theirs.t + 1e-9)
                    .map(|&(_, cs_input, input, _)| {
                        (
                            anchor_point(cs_input, input),
                            input.t,
                            format!(
                                "the previous input event ({} at {:.3} s in the reference run)",
                                input.kind, input.t
                            ),
                        )
                    })
            });
            let measure = Measure::of(run, (ours, theirs), anchor.as_ref(), window[0], steps);
            take.measures.push((index, measure));
        }
        takes.push(take);
    }
    // TST-051A item 6 (Q-2550): the takes are grouped by their own count of every kind, `action_end` and
    // `action_start` included, before any join of item 7 is left over (a CS join is no take's own). Q-2559: a take
    // joins the first group of its counts none of whose takes it parts from ([`parted`]), else it starts its own.
    let mut groups: Vec<(Counts<'_>, Vec<usize>)> = Vec::new();
    for (run, events) in runs.iter().enumerate() {
        let theirs: Vec<(usize, &Event)> = events.iter().enumerate().collect();
        let counts: Counts<'_> = by_pairing(&[], &theirs)
            .into_iter()
            .map(|(pairing, [_, side])| (pairing, side.len()))
            .collect();
        match groups.iter_mut().find(|(known, members)| {
            *known == counts
                && members
                    .iter()
                    .all(|&member| runs.get(member).is_none_or(|line| !parted(line, events)))
        }) {
            Some((_, members)) => members.push(run),
            None => groups.push((counts, vec![run])),
        }
    }
    let mut judged: Vec<Judged> = groups
        .iter()
        .map(|(_, members)| judge(&cs, &takes, members))
        .collect();
    // CS is compared with each group whose counts are its own once item 7 has been applied, by that group's times
    // alone, and the row passes when one group passes; when none passes, the group with the fewest differences is
    // shown. Where no group has CS's counts (Q-2368), every group is a candidate, and the row fails.
    let fitting = judged.iter().any(|group| group.counted == 0);
    // Q-2551: of the fitting groups only those that leave the fewest CS events uncovered are asked, so a group whose
    // takes play other swing clips than CS's never hides the failure of one that can be compared; a row is not
    // covered only when no fitting group can be compared.
    let fewest_uncovered = judged
        .iter()
        .filter(|group| group.counted == 0)
        .map(|group| group.uncovered.len())
        .min();
    let shown = judged
        .iter()
        .enumerate()
        .filter(|(_, group)| {
            !fitting || (group.counted == 0 && Some(group.uncovered.len()) == fewest_uncovered)
        })
        .min_by(|(_, a), (_, b)| a.nearer(b))
        .map(|(index, _)| index);
    let report: Vec<TakeGroup> = judged
        .iter()
        .map(|group| TakeGroup {
            takes: group.takes.iter().map(|run| run + 1).collect(),
            counted: group.counted,
            differences: group.differences.len(),
        })
        .collect();
    let shown = shown
        .filter(|&index| index < judged.len())
        .map(|index| judged.swap_remove(index))
        .unwrap_or_else(|| Judged {
            line: cs.len(),
            ..Judged::default()
        });
    let nearest = shown.takes.first().filter(|_| !fitting).map(|&run| Nearest {
        run: run + 1,
        counted: shown.counted,
    });
    // TST-051 (Q-2552): a swing left uncovered asks for a play with the clips of the row's first take that names them.
    let replay = if shown.uncovered.is_empty() {
        None
    } else {
        covering_replay(recorded, &runs)
    };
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
    let status = shown.status();
    // TST-051 (Q-2562): a row that fails where no take names its swing clips asks for plays with each order of them.
    let names = |event: &Event| event.kind == "action_start" && event.clip.is_some();
    let orders = if status == Status::Fail && replay.is_none() && !runs.iter().flatten().any(names) {
        clip_orders(played, window, windows, steps)
    } else {
        None
    };
    let Judged {
        takes: chosen,
        differences,
        uncovered,
        line,
        edge_pairs,
        ..
    } = shown;
    Outcome {
        status,
        compared: line.saturating_sub(uncovered.len()),
        differences,
        not_covered: cs
            .iter()
            .enumerate()
            .filter(|(index, _)| uncovered.contains(index))
            .map(|(_, event)| event.clone())
            .collect(),
        missed_frames,
        runs: runs.len(),
        takes: chosen.iter().map(|run| run + 1).collect(),
        nearest,
        groups: report,
        replay,
        orders,
        edge_pairs,
    }
}

/// TST-051A item 6 (Q-2368, Q-2550): CS's line `cs` compared with the takes of one `group` (by their index in `takes`),
/// by the times of that group's takes alone: those whose counts differ from CS's by the fewest events, as a swing's
/// clip may leave some of a take's events out (TST-051). Their differences are the row's.
///
/// TST-051 (Q-2560): "Where the takes CS is compared with (item 6 of TST-051A) differ in a time, CS's must lie between
/// the earliest and the latest of them, or outside by no more than the limit: it is held to what" the takes show, "not to
/// every take at once. No other widening is allowed." Each take measures CS's event from its own anchor ([`Measure`]),
/// so the event is a timing difference only where every take compared lies more than its limit on one side of CS's
/// measure, all before it or all after its span; it is then one for each of them. With one take it is held to that
/// take's limit, as before; an end of a swing that matches any one take lies inside the range or within the limit.
fn judge(cs: &[Event], takes: &[Take], group: &[usize]) -> Judged {
    let counted = group
        .iter()
        .filter_map(|&run| takes.get(run))
        .map(|take| take.counted)
        .min()
        .unwrap_or_default();
    let chosen: Vec<usize> = group
        .iter()
        .copied()
        .filter(|&run| takes.get(run).is_some_and(|take| take.counted == counted))
        .collect();
    let compared: Vec<&Take> = chosen.iter().filter_map(|&run| takes.get(run)).collect();
    // A CS event is not covered where every take compared leaves it out, as a swing's whose clip the take's same swing
    // does not play or as a join left over, and one take as the former.
    // Item 5 (Q-2576): one outside the window that a take compared does not pair across its edge is not in that take's
    // comparison either.
    let uncovered: BTreeSet<usize> = (0..cs.len())
        .filter(|index| {
            compared.iter().any(|take| take.unmatched.contains(index))
                && compared.iter().all(|take| {
                    take.unmatched.contains(index)
                        || take.left_over.contains(index)
                        || take.absent.contains(index)
                })
        })
        .collect();
    // CS's events in the window for these takes: those every take compared leaves out as outside it are not.
    let line = (0..cs.len())
        .filter(|index| compared.iter().any(|take| !take.absent.contains(index)))
        .count();
    let edge_pairs = compared
        .iter()
        .flat_map(|take| take.edge_pairs.iter().cloned())
        .collect();
    let mut differences = Vec::new();
    let mut measures: Vec<Vec<&Measure>> = cs.iter().map(|_| Vec::new()).collect();
    for take in &compared {
        differences.extend(take.found.iter().cloned());
        differences.extend(take.messages.iter().cloned());
        for (index, measure) in &take.measures {
            if let Some(list) = measures.get_mut(*index) {
                list.push(measure);
            }
        }
    }
    // Q-2560: a take before CS's measure by more than its limit, or after its span by more.
    let early = |measure: &&Measure| measure.cs - measure.reference > measure.base + ROUNDING;
    let late = |measure: &&Measure| measure.reference - (measure.cs + measure.span) > measure.base + ROUNDING;
    for (event, measures) in cs.iter().zip(&measures) {
        if measures.is_empty() || !(measures.iter().all(early) || measures.iter().all(late)) {
            continue;
        }
        let range = (measures.len() > 1).then(|| {
            measures
                .iter()
                .fold([f64::INFINITY, f64::NEG_INFINITY], |[low, high], measure| {
                    [low.min(measure.reference), high.max(measure.reference)]
                })
        });
        for measure in measures {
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
                limit: Some(measure.base),
                range,
                messages: None,
                text: None,
                times: None,
            });
        }
    }
    Judged {
        takes: chosen,
        counted,
        differences,
        uncovered,
        line,
        edge_pairs,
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

    /// TST-051 (Q-2560): "Where the takes CS is compared with differ in a time, CS's must lie between the earliest
    /// and the latest of them, or outside by no more than the limit". Three takes of a key's `attack_on` 0.1 s, 0.233 s
    /// and 0.167 s after it: CS 3 frames after the first lies between them; 2 frames after the latest or before the
    /// earliest lies outside by the limit and passes, which the old widening to the takes' spread failed (6 frames from
    /// the first take, beyond its 4-frame spread); 3 frames outside fails against each take, naming their range. One
    /// take alone holds CS to its own limit.
    #[test]
    fn tst_051_q_2560_cs_lies_between_the_takes_or_within_the_limit_of_them() {
        let at = |t: f64| run(vec![Event::new(t, "attack_on").with_step(0)]);
        let reference = [at(1.1), at(1.1 + 4.0 * FRAME), at(1.1 + 2.0 * FRAME)];
        let cs = |t: f64| vec![Event::new(t, "attack_on").with_step(0)];
        for frames in [3.0, 6.0, -2.0] {
            let result = outcome(&cs(1.1 + frames * FRAME), &reference);
            assert_eq!(result.status, Status::Pass, "{frames}: {result:?}");
        }
        for frames in [7.0, -3.0] {
            let result = outcome(&cs(1.1 + frames * FRAME), &reference);
            assert_eq!(result.status, Status::Fail, "{frames}");
            assert_eq!(kinds_of(&result), [("timing", "attack_on"); 3], "{result:?}");
            assert_eq!(
                result.differences.iter().map(|d| d.run).collect::<Vec<_>>(),
                [1, 2, 3]
            );
            let [low, high] = result.differences[0].range.unwrap();
            assert!((low - 0.1).abs() < 1e-9 && (high - (0.1 + 4.0 * FRAME)).abs() < 1e-9);
            assert_eq!(result.differences[0].limit, Some(STEP_LIMIT));
        }
        // One take: its own limit, and no range.
        let result = outcome(&cs(1.1 + 3.0 * FRAME), &reference[..1]);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(result.differences[0].range, None);
        assert_eq!(
            outcome(&cs(1.1 + 2.0 * FRAME), &reference[..1]).status,
            Status::Pass
        );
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
        // Within 0.1 s of the first take, though 0.48 s from the second: inside the takes' range by its limit (Q-2560).
        let result = ending(1.82);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        let result = ending(1.75);
        assert_eq!(result.status, Status::Fail);
        // Q-2560: an event that ends no swing is held to the takes' range alike, no longer to every take at once.
        let off = |t: f64| {
            run(vec![
                Event::new(1.0, "attack_on").with_step(0),
                Event::new(t, "attack_off"),
            ])
        };
        let cs = |t: f64| {
            [
                Event::new(1.0, "attack_on").with_step(0),
                Event::new(t, "attack_off"),
            ]
        };
        assert_eq!(outcome(&cs(1.82), &[off(1.9), off(2.3)]).status, Status::Pass);
        assert_eq!(outcome(&cs(1.75), &[off(1.9), off(2.3)]).status, Status::Fail);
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
        // TST-051A item 4 (Q-2363): a refusal is paired by its text, so one that reads otherwise is another event.
        let result = outcome(&refused(Some("Out of reach")), &reference);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(
            result
                .differences
                .iter()
                .map(|d| (d.kind, d.text.as_deref()))
                .collect::<Vec<_>>(),
            [("extra", Some("Out of reach")), ("missing", Some("Too far away"))]
        );
        assert_eq!(outcome(&refused(None), &reference).status, Status::Fail);
        // A run that gives the text on some of a kind's events only pairs the kind as a whole and compares the texts
        // it gives.
        let mut cs = refused(Some("Out of reach"));
        cs.push(
            Event::new(2.1, "attack_refused")
                .with_step(1)
                .with_message("Not yet"),
        );
        let mut partly = refused(Some("Too far away"));
        partly.push(Event::new(2.1, "attack_refused").with_step(1));
        let result = outcome(&cs, &[run(partly)]);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(result.differences.len(), 1, "{result:?}");
        assert_eq!(result.differences[0].kind, "message");
        assert_eq!(
            result.differences[0].messages,
            Some([Some("Out of reach".to_owned()), Some("Too far away".to_owned())])
        );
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
            compare_delayed(&cs, &reference, [0.0, 10.0], &[], &STEPS, delay).status,
            Status::Pass
        );
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 10.0], &[], &STEPS, 0.0).status,
            Status::Fail
        );
        // A server's event, timed from the window start: 0.15 s later in the recording.
        let reference = [run(vec![Event::new(0.65, "damage")])];
        let cs = [Event::new(0.5, "damage")];
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 10.0], &[], &STEPS, delay).status,
            Status::Pass
        );
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 10.0], &[], &STEPS, 0.0).status,
            Status::Fail
        );
        // A reference event recorded just after the window's end is inside it on CS's clock. Without the delay it lies
        // outside, 0.11 s after CS's, too far to be paired across the end (Q-2576).
        let reference = [run(vec![Event::new(4.56, "damage")])];
        let cs = [Event::new(4.45, "damage")];
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 4.5], &[], &STEPS, delay).status,
            Status::Pass
        );
        assert_eq!(
            compare_delayed(&cs, &reference, [0.0, 4.5], &[], &STEPS, 0.0).status,
            Status::Fail
        );
        assert!((delayed(&reference, delay, &STEPS)[0].events[0].t - (4.56 - delay)).abs() < 1e-9);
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

    /// TST-051A item 3 (Q-2383): CS's start of a bow's shot by a skill's key (`draw`) may be matched by a reference
    /// start up to 0.23 s later, on top of the limit, as the draw begins nearly still for longer; a start without it
    /// keeps 0.13 s: a shot of the bow's auto-attack (a swing, with its clip) and another line's skill alike.
    #[test]
    fn tst_051a_q_2383_a_bow_skill_s_draw_may_be_up_to_0_23_s_later() {
        let at = |cs: &Event, late: f64| {
            compare(
                std::slice::from_ref(cs),
                &[run(vec![
                    Event::new(1.0 + STEP_LIMIT + late, "action_start").with_step(0),
                ])],
                [0.0, 10.0],
                &STEPS,
            )
        };
        let draw = Event::new(1.0, "action_start").with_step(0).drawn();
        assert_eq!(at(&draw, 0.20).status, Status::Pass);
        let late = at(&draw, 0.25);
        assert_eq!(late.status, Status::Fail);
        assert_eq!(late.differences[0].cs_span, Some(DRAW_LATENESS));
        let shot = Event::new(1.0, "action_start").with_step(0).with_clip("a");
        let skill = Event::new(1.0, "action_start").with_step(0);
        for start in [&shot, &skill] {
            assert_eq!(at(start, 0.12).status, Status::Pass, "{start:?}");
            assert_eq!(at(start, 0.20).status, Status::Fail, "{start:?}");
        }
        assert!((DRAW_LATENESS - 0.23).abs() < 1e-12);
    }

    /// TST-051A item 10 (Q-2540): CS's `damage` of a periodic tick (`periodic`) may come up to 0.2 s before the
    /// reference's, the limit included, measured as any other event without a step from the last input event; later
    /// it has TST-051's 0.1 s alone. A `damage` that is no tick keeps 0.1 s both ways.
    #[test]
    fn tst_051a_q_2540_a_periodic_tick_may_be_up_to_0_2_s_earlier() {
        let at = |cs: Event| {
            compare(
                &[Event::new(1.1, "attack_on").with_step(0), cs],
                &[run(vec![
                    Event::new(1.1, "attack_on").with_step(0),
                    Event::new(3.1, "damage"),
                ])],
                [0.0, 10.0],
                &STEPS,
            )
        };
        let tick = |off: f64| at(Event::new(3.1 + off, "damage").periodic_tick());
        let plain = |off: f64| at(Event::new(3.1 + off, "damage"));
        // Earlier: 0.15 s passes, 0.25 s fails.
        assert_eq!(tick(-0.15).status, Status::Pass);
        assert_eq!(tick(-0.19).status, Status::Pass);
        let early = tick(-0.25);
        assert_eq!(early.status, Status::Fail);
        let difference = &early.differences[0];
        assert_eq!((difference.kind, difference.event.as_str()), ("timing", "damage"));
        assert_eq!(difference.limit, Some(OTHER_LIMIT));
        let span = difference.cs_span.unwrap();
        assert!((span + OTHER_LIMIT - PERIODIC_EARLINESS).abs() < 1e-12, "{span}");
        // Later: the limit alone.
        assert_eq!(tick(0.09).status, Status::Pass);
        assert_eq!(tick(0.12).status, Status::Fail);
        // Without `periodic`: 0.1 s both ways.
        assert_eq!(plain(-0.09).status, Status::Pass);
        assert_eq!(plain(-0.15).status, Status::Fail);
        assert_eq!(plain(0.09).status, Status::Pass);
        assert_eq!(plain(0.12).status, Status::Fail);
        assert!((PERIODIC_EARLINESS - 0.2).abs() < 1e-12);
    }

    /// TST-051A item 10 (Q-2540): a periodic tick's `damage` that names a step (it came soon after a key) is measured
    /// from the key, as a server answer is (Q-2366), and has the same 0.2 s earlier from it.
    #[test]
    fn tst_051a_q_2540_a_periodic_tick_that_names_a_step_has_it_from_the_key() {
        // The key is at 1 s; the reference's tick 0.25 s after it, CS's 0.1 s after it, 0.15 s earlier.
        let at = |cs: Event| {
            compare(
                &[cs],
                &[run(vec![Event::new(1.25, "damage").with_step(0)])],
                [0.0, 10.0],
                &STEPS,
            )
            .status
        };
        let cs = Event::new(1.1, "damage").with_step(0);
        assert_eq!(at(cs.clone().periodic_tick()), Status::Pass);
        assert_eq!(at(cs), Status::Fail);
    }

    /// TST-051A item 11 (Q-2541): an end measured from a bow's draw (a start item 3 lets come 0.23 s late) counts from
    /// the draw's point nearest the reference's start, so the draw's lateness is not charged again: CS's draw at 1.033
    /// against the reference's 1.228, then CS's end at 2.600 (blending to 2.800) against the takes' 2.603 and 2.663,
    /// passes. Measured from the draw's own time (1.567 s against 1.375 s and 1.435 s) it would fail.
    #[test]
    fn tst_051a_q_2541_an_end_after_a_late_draw_counts_from_the_draw_s_nearest_point() {
        let cs = [
            Event::new(1.033, "action_start").with_step(0).drawn(),
            Event::new(2.6, "action_end").with_until(2.8),
        ];
        let take = |end: f64| {
            run(vec![
                Event::new(1.228, "action_start").with_step(0),
                Event::new(end, "action_end"),
            ])
        };
        let result = compare(&cs, &[take(2.603), take(2.663)], [0.0, 10.0], &STEPS);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        // A start that is no draw reaches 0.13 s, to 1.163: an end the reference shows at 2.45 is measured from there,
        // and fails.
        let plain = [
            Event::new(1.033, "action_start").with_step(0),
            Event::new(2.6, "action_end").with_until(2.8),
        ];
        let result = compare(&plain, &[take(2.45)], [0.0, 10.0], &STEPS);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        let difference = &result.differences[0];
        assert_eq!(difference.event, "action_end");
        let [cs_measure, reference_measure] = difference.measured.unwrap();
        let nearest = 1.033 + START_LATENESS;
        assert!((cs_measure - (2.6 - nearest)).abs() < 1e-9, "{cs_measure}");
        assert!(
            (reference_measure - (2.45 - 1.228)).abs() < 1e-9,
            "{reference_measure}"
        );
    }

    /// TST-051A item 11 (Q-2541): an anchor that is a point (`attack_on`) counts at its own time, wherever the
    /// reference's lies: a `damage` 0.123 s early from it fails, 0.083 s early passes.
    #[test]
    fn tst_051a_q_2541_a_point_anchor_counts_at_its_own_time() {
        let at = |damage: f64| {
            compare(
                &[
                    Event::new(1.033, "attack_on").with_step(0),
                    Event::new(damage, "damage"),
                ],
                &[run(vec![
                    Event::new(1.0, "attack_on").with_step(0),
                    Event::new(1.5, "damage"),
                ])],
                [0.0, 10.0],
                &STEPS,
            )
        };
        assert_eq!(at(1.45).status, Status::Pass);
        let early = at(1.41);
        assert_eq!(early.status, Status::Fail, "{early:?}");
        let [cs_measure, reference_measure] = early.differences[0].measured.unwrap();
        assert!((cs_measure - (1.41 - 1.033)).abs() < 1e-9, "{cs_measure}");
        assert!((reference_measure - 0.5).abs() < 1e-9, "{reference_measure}");
    }

    /// TST-051A item 11 (Q-2542): in a running automatic attack each shot is measured from the one before it, as the
    /// reference client adds a frame or two to every interval: CS's shots at 2.367, 3.833 and 5.267 s against the
    /// reference's 2.303, 3.803 and 5.303 s pass, the third 0.066 s early from the second. From the key's `attack_on`
    /// (CS 1.067, reference 1.0) the third would be 0.103 s early. A strike's `damage` is measured the same way. A step
    /// between the second shot and the third keeps today's measure, from the last input event, and fails.
    #[test]
    fn tst_051a_q_2542_a_running_attack_s_shot_is_measured_from_the_one_before() {
        let line = |attack_on: f64, shots: [f64; 3], kind: &str| {
            let mut events = vec![Event::new(attack_on, "attack_on").with_step(0)];
            events.extend(shots.map(|t| match kind {
                "skill_used" => used(t, "Arrow"),
                _ => Event::new(t, kind),
            }));
            events
        };
        for kind in ["skill_used", "damage"] {
            let cs = line(1.067, [2.367, 3.833, 5.267], kind);
            let reference = [run(line(1.0, [2.303, 3.803, 5.303], kind))];
            let result = compare(&cs, &reference, [0.0, 10.0], &[1.0]);
            assert_eq!(result.status, Status::Pass, "{kind}: {result:?}");
            // A step (a mark) at 4.5 s comes between the second shot and the third.
            let result = compare(&cs, &reference, [0.0, 10.0], &[1.0, 4.5]);
            assert_eq!(result.status, Status::Fail, "{kind}: {result:?}");
            let difference = &result.differences[0];
            assert_eq!(
                (difference.kind, difference.cs_t),
                ("timing", Some(5.267)),
                "{kind}"
            );
            assert!(
                difference
                    .from
                    .as_deref()
                    .is_some_and(|from| from.starts_with("the previous input event (attack_on")),
                "{kind}: {difference:?}"
            );
        }
    }

    /// TST-051A item 11 (Q-2542): a periodic tick (item 10) is no shot or strike: a tick's `damage` after a strike's,
    /// with no step between, is still measured from the last input event.
    #[test]
    fn tst_051a_q_2542_a_periodic_tick_is_not_measured_from_the_damage_before_it() {
        let cs = [
            Event::new(1.067, "attack_on").with_step(0),
            Event::new(1.5, "damage"),
            Event::new(3.4, "damage").periodic_tick(),
        ];
        let reference = [run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.5, "damage"),
            Event::new(3.55, "damage"),
        ])];
        // From the attack's start: 2.333 s against 2.55 s, outside even item 10's 0.2 s; from the strike, 1.9 s
        // against 2.05 s, inside.
        let result = compare(&cs, &reference, [0.0, 10.0], &[1.0]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert!(
            result.differences[0]
                .from
                .as_deref()
                .is_some_and(|from| from.starts_with("the previous input event")),
            "{result:?}"
        );
    }

    fn kinds_of(result: &Outcome) -> Vec<(&'static str, &str)> {
        result
            .differences
            .iter()
            .map(|d| (d.kind, d.event.as_str()))
            .collect()
    }

    /// TST-051A item 4 (Q-2363): events are paired within their kind, so two kinds may come the other way round as
    /// far as their limits let them. CS ends its action and turns auto-attack off on one frame, the reference's
    /// action_end shows 0.17 s after its attack_off; and a reference action_start shows 0.1 s late, after a damage
    /// line CS writes after its start.
    #[test]
    fn tst_051a_two_kinds_may_come_the_other_way_round_within_their_limits() {
        let cs = [
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.233, "action_end").with_until(1.4),
            Event::new(1.233, "attack_off"),
        ];
        let reference = [run(vec![
            Event::new(1.067, "attack_on").with_step(0),
            Event::new(1.3, "attack_off"),
            Event::new(1.47, "action_end"),
        ])];
        let result = compare_delayed(&cs, &reference, [0.0, 10.0], &[], &STEPS, DEFAULT_RECORDING_DELAY);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 3);
        // The late start: the damage line is measured from the input event before it on both sides (attack_on), not
        // from the start CS shows before it and the reference after it (0.07 s against -0.05 s).
        let cs = [
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0),
            Event::new(1.1, "damage"),
        ];
        let reference = [run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.08, "damage"),
            Event::new(1.13, "action_start").with_step(0),
        ])];
        let result = outcome(&cs, &reference);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 3);
    }

    /// TST-051A item 4: a swap beyond the limits is a timing difference of each kind, not a missing and an extra event.
    #[test]
    fn tst_051a_a_swap_beyond_the_limits_fails_as_timing() {
        let cs = [
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.2, "damage"),
            Event::new(1.5, "attack_off"),
        ];
        let reference = [run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.2, "attack_off"),
            Event::new(1.5, "damage"),
        ])];
        let result = outcome(&cs, &reference);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(
            kinds_of(&result),
            [("timing", "damage"), ("timing", "attack_off")]
        );
        let [cs, reference] = result.differences[0].measured.unwrap();
        assert!(
            (cs - 0.2).abs() < 1e-9 && (reference - 0.5).abs() < 1e-9,
            "{result:?}"
        );
    }

    /// TST-051A item 4: a kind the two lines have a different number of times is listed with both sides' times and none
    /// of it is paired, so no event is matched across the missing or extra one; `miss` counts as `damage`.
    #[test]
    fn tst_051a_a_kind_counted_differently_is_listed_and_not_paired() {
        let cs = [
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.2, "damage"),
            Event::new(1.6, "miss"),
            Event::new(2.0, "damage"),
        ];
        let reference = [run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.2, "damage"),
            Event::new(2.0, "damage"),
        ])];
        let result = outcome(&cs, &reference);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(kinds_of(&result), [("count", "damage")], "{result:?}");
        let difference = &result.differences[0];
        assert_eq!(difference.run, 1);
        assert_eq!(difference.times, Some([vec![1.2, 1.6, 2.0], vec![1.2, 2.0]]));
        assert_eq!((difference.cs_t, difference.reference_t), (None, None));
    }

    fn used(t: f64, skill: &str) -> Event {
        Event::new(t, "skill_used").with_message(&format!("{skill} used"))
    }

    /// TST-051A item 4: a `skill_used` is paired by its skill's line, never with another skill's use.
    #[test]
    fn tst_051a_a_skill_used_is_paired_by_its_skill() {
        // Each skill's use a second away from the reference's: a pairing by kind alone would match them in order.
        let cs = [used(1.1, "Slash"), used(2.1, "Pierce")];
        let reference = [run(vec![used(1.1, "Pierce"), used(2.1, "Slash")])];
        let result = outcome(&cs, &reference);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(
            kinds_of(&result),
            [("timing", "skill_used"), ("timing", "skill_used")]
        );
        // Another skill is an extra use and a missing one.
        let result = outcome(&cs[..1], &[run(vec![used(1.1, "Pierce")])]);
        assert_eq!(
            result
                .differences
                .iter()
                .map(|d| (d.kind, d.text.as_deref()))
                .collect::<Vec<_>>(),
            [("missing", Some("Pierce used")), ("extra", Some("Slash used"))]
        );
        // Two skills the other way round within the limit pass.
        let cs = [used(1.1, "Slash"), used(1.15, "Pierce")];
        let reference = [run(vec![used(1.1, "Pierce"), used(1.15, "Slash")])];
        assert_eq!(outcome(&cs, &reference).status, Status::Pass);
        // A reference run that does not give the line pairs the uses in order.
        let unread = [run(vec![
            Event::new(1.1, "skill_used"),
            Event::new(2.1, "skill_used"),
        ])];
        let cs = [used(1.1, "Slash"), used(2.1, "Pierce")];
        assert_eq!(outcome(&cs, &unread).status, Status::Pass);
    }

    /// TST-051A item 4: refusals are paired by their text: two refusals the other way round are timing differences
    /// (no message difference), and within the limit they pass.
    #[test]
    fn tst_051a_a_refusal_is_paired_by_its_text() {
        let refused = |t: f64, text: &str| Event::new(t, "skill_refused").with_message(text);
        let cs = [refused(1.1, "Not yet"), refused(2.1, "Too far away")];
        let reference = [run(vec![refused(1.1, "Too far away"), refused(2.1, "Not yet")])];
        let result = outcome(&cs, &reference);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(
            kinds_of(&result),
            [("timing", "skill_refused"), ("timing", "skill_refused")]
        );
        let cs = [refused(1.1, "Not yet"), refused(1.12, "Too far away")];
        let reference = [run(vec![refused(1.1, "Too far away"), refused(1.12, "Not yet")])];
        let result = outcome(&cs, &reference);
        assert_eq!(result.status, Status::Pass, "{result:?}");
    }

    /// TST-051A: the key times of the steps and two rows' windows over one sequence, with a key on their boundary.
    const KEYS: [f64; 3] = [1.0, 4.5, 7.5];
    const ROWS: [[f64; 2]; 2] = [[1.0, 4.5], [4.5, 8.0]];

    fn in_row(cs: &[Event], reference: Vec<Event>, row: usize, keys: &[f64]) -> Outcome {
        compare_delayed(
            cs,
            &[run(reference)],
            ROWS[row],
            &ROWS,
            keys,
            DEFAULT_RECORDING_DELAY,
        )
    }

    /// TST-051A: an event that names a step belongs to the window holding its step's key, though the reference time
    /// less the recording's delay comes before the key (1.030 s is 0.963 s) and so before the window's start.
    #[test]
    fn tst_051a_an_input_event_is_kept_in_the_window_of_its_key() {
        let reference = || vec![Event::new(1.03, "attack_on").with_step(0)];
        // Paired with CS's a frame after the key, and a match: the reference's counts at the key (Q-2374).
        let cs = [Event::new(1.033, "attack_on").with_step(0)];
        let result = in_row(&cs, reference(), 0, &KEYS);
        assert_eq!(result.compared, 1);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        // CS's on the key's frame matches it.
        let cs = [Event::new(1.0, "attack_on").with_step(0)];
        let result = in_row(&cs, reference(), 0, &KEYS);
        assert_eq!(result.status, Status::Pass, "{result:?}");
    }

    /// TST-051A: at a row boundary the event of the key at 4.5 s is the later row's on both sides, though the
    /// reference's is at 4.463 s less the delay: it is neither missing from that row nor counted in the earlier one,
    /// and it matches CS's, as it counts at the key's time (Q-2374).
    #[test]
    fn tst_051a_an_input_event_at_a_row_boundary_is_the_later_row_s() {
        let cs = [Event::new(4.533, "attack_on").with_step(1)];
        let reference = || vec![Event::new(4.53, "attack_on").with_step(1)];
        let later = in_row(&cs, reference(), 1, &KEYS);
        assert_eq!(later.compared, 1);
        assert_eq!(later.status, Status::Pass, "{later:?}");
        let earlier = in_row(&cs, reference(), 0, &KEYS);
        assert_eq!(earlier.status, Status::Pass, "{earlier:?}");
        assert_eq!(earlier.compared, 0);
        assert!(earlier.differences.is_empty(), "{earlier:?}");
    }

    /// TST-051A item 1 (Q-2374): an event that names a step never counts earlier than its key once the delay is off;
    /// one without a step is never moved, though it lands before a key, and is measured where it lands.
    #[test]
    fn tst_051a_only_an_event_that_names_a_step_counts_from_its_key() {
        let reference = [run(vec![
            Event::new(1.03, "attack_on").with_step(0),
            Event::new(1.03, "damage"),
            Event::new(1.2, "attack_off").with_step(0),
            // Recorded before its key: the delay did not put it there, so it is not moved either.
            Event::new(1.9, "attack_on").with_step(1),
        ])];
        let times: Vec<f64> = delayed(&reference, DEFAULT_RECORDING_DELAY, &KEYS)[0]
            .events
            .iter()
            .map(|event| event.t)
            .collect();
        let expected = [
            1.0,
            1.03 - DEFAULT_RECORDING_DELAY,
            1.2 - DEFAULT_RECORDING_DELAY,
            1.9 - DEFAULT_RECORDING_DELAY,
        ];
        assert!(
            times
                .iter()
                .zip(expected)
                .all(|(t, expected)| (t - expected).abs() < 1e-9),
            "{times:?}"
        );
        // CS's damage line 0.107 s after the reference's unmoved one fails; at the key it would have passed.
        let cs = [Event::new(1.07, "damage")];
        let result = compare_delayed(
            &cs,
            &[run(vec![Event::new(1.03, "damage")])],
            [0.0, 10.0],
            &[],
            &KEYS,
            DEFAULT_RECORDING_DELAY,
        );
        assert_eq!(result.status, Status::Fail, "{result:?}");
    }

    /// TST-051A: an event that names no step, or whose step's key lies in no row's window, belongs to the window
    /// holding its own time (less the delay on the reference side): one just before the window's start stays out.
    #[test]
    fn tst_051a_an_event_without_a_step_before_the_window_start_stays_out() {
        let result = in_row(&[], vec![Event::new(1.03, "damage")], 0, &KEYS);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(result.differences.is_empty());
        let result = in_row(&[], vec![Event::new(1.1, "damage")], 0, &KEYS);
        assert_eq!(kinds_of(&result), [("missing", "damage")]);
        // A key at 0.9 s is in neither window: its event is the window's by its own time.
        let keys = [0.9, 4.5, 7.5];
        let result = in_row(&[], vec![Event::new(1.03, "attack_on").with_step(0)], 0, &keys);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        let result = in_row(&[], vec![Event::new(1.1, "attack_on").with_step(0)], 0, &keys);
        assert_eq!(kinds_of(&result), [("missing", "attack_on")]);
    }

    /// TST-051A item 5 (Q-2576): a row's window, [1, 5.4) with its key at 1 s.
    const EDGE: [f64; 2] = [1.0, 5.4];

    /// TST-051A item 5 (Q-2576): the row of [`EDGE`] among the rows' `windows`, the takes less the recording's delay.
    fn at_edge(cs: &[Event], takes: &[Run], windows: &[[f64; 2]]) -> Outcome {
        compare_delayed(cs, takes, EDGE, windows, &[1.0], DEFAULT_RECORDING_DELAY)
    }

    /// TST-051A item 5 (Q-2576): auto-attack on the key at 1 s and a damage line at each of `hits`, on CS's clock; a
    /// take's line is recorded the delay later.
    fn hitting(hits: &[f64], recorded: bool) -> Vec<Event> {
        let later = if recorded { DEFAULT_RECORDING_DELAY } else { 0.0 };
        let mut line = vec![Event::new(1.0 + later, "attack_on").with_step(0)];
        line.extend(hits.iter().map(|&t| Event::new(t + later, "damage")));
        line
    }

    /// TST-051A item 5 (Q-2576): a pair across a window's edge: run, edge, the edge's time, CS's time, the
    /// reference's, the side outside.
    type Crossed = (usize, &'static str, f64, f64, f64, &'static str);

    /// TST-051A item 5 (Q-2576): the pairs across the window's edges in `result` ([`Crossed`]), the times to the
    /// millisecond.
    fn edges_of(result: &Outcome) -> Vec<Crossed> {
        let ms = |t: f64| (t * 1000.0).round() / 1000.0;
        result
            .edge_pairs
            .iter()
            .map(|pair| {
                (
                    pair.run,
                    pair.edge,
                    pair.at,
                    ms(pair.cs_t),
                    ms(pair.reference_t),
                    pair.outside,
                )
            })
            .collect()
    }

    /// TST-051A item 5 (Q-2576): "At a window's end or start, an event inside it that has no partner there is paired
    /// with one of its kind on the other side that lies outside the window, when the two are within their limit of
    /// each other". CS's fifth damage line lands at 5.367 s, inside [1, 5.4); the take's at 5.403 s less the delay,
    /// just outside: they are paired, the counts match and the row passes, the pair named. The other way round, CS's
    /// fifth just outside and the take's inside, alike, CS's counted among the compared events. "They then count as
    /// inside on both sides, for item 6 too": a take whose fifth lands inside (5.38 s) is in one group with the first.
    #[test]
    fn tst_051a_q_2576_a_partner_just_outside_the_window_s_end_is_paired() {
        let four = [1.4, 2.4, 3.4, 4.4];
        let with = |fifth: f64, recorded: bool| {
            let mut hits = four.to_vec();
            hits.push(fifth);
            hitting(&hits, recorded)
        };
        let result = at_edge(&with(5.367, false), &[run(with(5.403, true))], &[EDGE]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 6);
        assert_eq!(edges_of(&result), [(1, "end", 5.4, 5.367, 5.403, "reference")]);
        assert_eq!(result.edge_pairs[0].event, "damage");
        let result = at_edge(&with(5.403, false), &[run(with(5.367, true))], &[EDGE]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 6);
        assert_eq!(edges_of(&result), [(1, "end", 5.4, 5.403, 5.367, "cs")]);
        let takes = [run(with(5.403, true)), run(with(5.38, true))];
        let result = at_edge(&with(5.367, false), &takes, &[EDGE]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.groups, [group(&[1, 2], 0, 0)]);
        assert_eq!(result.takes, [1, 2]);
        assert_eq!(edges_of(&result), [(1, "end", 5.4, 5.367, 5.403, "reference")]);
    }

    /// TST-051A item 5 (Q-2576): "Without such a partner the event is extra or missing as before, however near the edge
    /// it lies." CS's fifth damage line at 5.367 s, the take with four and nothing near it: the counts differ and the
    /// row fails, with no pair across the edge.
    #[test]
    fn tst_051a_q_2576_an_event_at_the_edge_with_no_partner_still_fails() {
        let four = [1.4, 2.4, 3.4, 4.4];
        let mut five = four.to_vec();
        five.push(5.367);
        let result = at_edge(&hitting(&five, false), &[run(hitting(&four, true))], &[EDGE]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(kinds_of(&result), [("count", "damage")]);
        assert!(result.edge_pairs.is_empty(), "{result:?}");
        // A line whose one damage line lies just inside, against a take with none: extra.
        let result = at_edge(&hitting(&[5.367], false), &[run(hitting(&[], true))], &[EDGE]);
        assert_eq!(kinds_of(&result), [("extra", "damage")]);
    }

    /// TST-051A item 5 (Q-2576): the two must lie "within their limit of each other": the take's fifth damage line at
    /// 5.60 s is 0.233 s after CS's at 5.367 s, past a server answer's 0.1 s, and is not paired; the row fails. At
    /// 5.46 s it is within the limit and paired, at 5.48 s past it and not.
    #[test]
    fn tst_051a_q_2576_a_partner_past_the_limit_is_not_paired() {
        let four = [1.4, 2.4, 3.4, 4.4];
        let with = |fifth: f64, recorded: bool| {
            let mut hits = four.to_vec();
            hits.push(fifth);
            hitting(&hits, recorded)
        };
        let cs = with(5.367, false);
        for (fifth, status) in [(5.6, Status::Fail), (5.46, Status::Pass), (5.48, Status::Fail)] {
            let result = at_edge(&cs, &[run(with(fifth, true))], &[EDGE]);
            assert_eq!(result.status, status, "{fifth}: {result:?}");
            assert_eq!(result.edge_pairs.is_empty(), status == Status::Fail, "{fifth}");
            if status == Status::Fail {
                assert_eq!(kinds_of(&result), [("count", "damage")]);
            }
        }
    }

    /// TST-051A item 5 (Q-2576): at the window's start alike, either way round: CS's damage line at 1.02 s, inside
    /// [1, 5.4), and the take's at 0.98 s less the delay, just before the start, are paired, and so are CS's at 0.98 s
    /// and the take's at 1.02 s. One at 0.85 s is past the limit of CS's at 1.02 s, and the row fails.
    #[test]
    fn tst_051a_q_2576_a_partner_just_before_the_window_s_start_is_paired_either_way() {
        let line = |first: f64, recorded: bool| {
            let later = if recorded { DEFAULT_RECORDING_DELAY } else { 0.0 };
            vec![
                Event::new(first + later, "damage"),
                Event::new(2.4 + later, "damage"),
            ]
        };
        let result = at_edge(&line(1.02, false), &[run(line(0.98, true))], &[EDGE]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(edges_of(&result), [(1, "start", 1.0, 1.02, 0.98, "reference")]);
        let result = at_edge(&line(0.98, false), &[run(line(1.02, true))], &[EDGE]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 2);
        assert_eq!(edges_of(&result), [(1, "start", 1.0, 0.98, 1.02, "cs")]);
        let result = at_edge(&line(1.02, false), &[run(line(0.85, true))], &[EDGE]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert!(result.edge_pairs.is_empty(), "{result:?}");
    }

    /// TST-051A item 5 (Q-2576): the partner must belong "to no compared window". The take's fifth damage line at
    /// 5.403 s less the delay lies in the next row's window [5.4, 9): it is that row's and is not taken, so the row of
    /// [1, 5.4) fails with CS's fifth; and in the next row CS's fifth, the first row's, is not taken for its take's
    /// either. With the next row's window from 6 s the take's fifth belongs to none and is paired.
    #[test]
    fn tst_051a_q_2576_a_partner_of_another_compared_window_is_not_taken() {
        let five = |fifth: f64, recorded: bool| hitting(&[1.4, 2.4, 3.4, 4.4, fifth], recorded);
        let (cs, takes) = (five(5.367, false), [run(five(5.403, true))]);
        let next = [5.4, 9.0];
        let result = at_edge(&cs, &takes, &[EDGE, next]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(kinds_of(&result), [("count", "damage")]);
        assert!(result.edge_pairs.is_empty(), "{result:?}");
        let later = compare_delayed(&cs, &takes, next, &[EDGE, next], &[1.0], DEFAULT_RECORDING_DELAY);
        assert_eq!(kinds_of(&later), [("missing", "damage")]);
        assert!(later.edge_pairs.is_empty(), "{later:?}");
        let result = at_edge(&cs, &takes, &[EDGE, [6.0, 9.0]]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(edges_of(&result), [(1, "end", 5.4, 5.367, 5.403, "reference")]);
    }

    /// TST-051 (Q-2366): what the server's answer brings has the 100 ms limit also when a key asked for it, measured
    /// from that key; an event of the player's own, as `attack_on`, keeps 2 frames.
    #[test]
    fn tst_051_a_server_answer_has_100_ms_also_after_a_key() {
        let gap = |kind: &str, cs: f64| {
            let line = [Event::new(cs, kind).with_step(0)];
            outcome(&line, &[run(vec![Event::new(1.003, kind).with_step(0)])])
        };
        for kind in SERVER_ANSWER {
            let result = gap(kind, 1.097);
            assert_eq!(result.status, Status::Pass, "{kind}: {result:?}");
        }
        let result = gap("damage", 1.12);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(result.differences[0].limit, Some(OTHER_LIMIT));
        assert_eq!(result.differences[0].from.as_deref(), Some("the key of step 0"));
        let result = gap("attack_on", 1.097);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(result.differences[0].limit, Some(STEP_LIMIT));
    }

    /// TST-051A item 6 (Q-2368): where the takes hold different numbers of events, CS is compared with the takes
    /// whose count of every kind is its own, by their times; when none has its counts, the row fails with the
    /// differences of the nearest group of takes (Q-2550: the fewest differences per take, the first of equals).
    #[test]
    fn tst_051a_cs_is_compared_with_the_takes_holding_its_counts() {
        let start = vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0),
        ];
        // Two takes rest between two actions (an end and a start more); the third goes on in one.
        let rest = |end: f64| {
            let mut events = start.clone();
            events.extend([
                Event::new(1.5, "action_end"),
                Event::new(1.6, "action_start"),
                Event::new(end, "action_end"),
            ]);
            events
        };
        let mut whole = start.clone();
        whole.push(Event::new(2.3, "action_end"));
        let takes = [run(rest(2.0)), run(rest(2.05)), run(whole.clone())];
        // Q-2561: the resting takes' rest of 0.1 s, which CS lacks, is no difference, so they too have CS's counts once
        // it is left out; their ends 0.25 s and more before CS's fail it, and CS passes by the third.
        let result = outcome(&whole, &takes);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.groups, [group(&[1, 2], 0, 2), group(&[3], 0, 0)]);
        assert_eq!((result.takes.as_slice(), result.runs), ([3].as_slice(), 3));
        assert_eq!(result.nearest, None);
        // CS's line with a damage line no take holds: the nearest are the resting takes, one event apart.
        let mut struck = rest(2.0);
        struck.push(Event::new(1.3, "damage"));
        let result = outcome(&struck, &takes);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(result.nearest, Some(Nearest { run: 1, counted: 1 }));
        // Q-2550: the two resting takes are one group, shown whole: one difference per take against the third's two
        // (CS's rest of 0.1 s, which the third lacks, being no difference there, Q-2561).
        assert_eq!(result.takes, [1, 2]);
        assert_eq!(kinds_of(&result), [("extra", "damage"), ("extra", "damage")]);
        assert_eq!(
            result.differences.iter().map(|d| d.run).collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(result.groups, [group(&[1, 2], 1, 2), group(&[3], 1, 2)]);
    }

    /// TST-051A item 6 (Q-2550): CS's line of a swing that goes on without resting: its first two swings are one action
    /// (a rest of one frame, item 9), then two joins (item 7), at 3.967 s and at 4.8 s.
    fn swinging_on() -> Vec<Event> {
        vec![
            Event::new(1.0, "action_start").with_step(0).with_clip("a"),
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.033, "damage"),
            Event::new(2.167, "action_end").with_until(2.333),
            Event::new(2.2, "action_start").with_clip("b"),
            Event::new(2.233, "miss"),
            Event::new(3.433, "damage"),
            Event::new(3.967, "action_end").with_until(4.117).joined(),
            Event::new(3.967, "action_start").with_clip("a").joined(),
            Event::new(4.633, "damage"),
            Event::new(4.8, "action_end").with_until(4.95).joined(),
            Event::new(4.8, "action_start").with_clip("b").joined(),
        ]
    }

    /// TST-051A item 6 (Q-2550): the same line with a rest the picture shows, 2.967 to 3.4 s, in place of the first
    /// join.
    fn resting_once() -> Vec<Event> {
        let mut events = swinging_on();
        events.retain(|event| !(event.join && event.t < 4.0));
        events.extend([
            Event::new(2.967, "action_end").with_until(3.117),
            Event::new(3.4, "action_start").with_clip("a"),
        ]);
        events
    }

    /// TST-051A item 6 (Q-2550): three takes of that sequence, as recorded: the first two swing on without resting,
    /// the third rests once, 3.03 to 3.47 s.
    fn three_takes() -> [Run; 3] {
        let take = |events: &[(f64, &str)]| {
            let mut line = vec![
                Event::new(1.07, "action_start").with_step(0),
                Event::new(1.07, "attack_on").with_step(0),
            ];
            line.extend(events.iter().map(|&(t, kind)| Event::new(t, kind)));
            run(line)
        };
        [
            take(&[
                (1.10, "damage"),
                (2.30, "damage"),
                (3.50, "damage"),
                (4.67, "miss"),
            ]),
            take(&[
                (1.07, "miss"),
                (2.27, "damage"),
                (3.50, "damage"),
                (4.67, "damage"),
            ]),
            take(&[
                (1.07, "damage"),
                (2.30, "damage"),
                (3.03, "action_end"),
                (3.47, "action_start"),
                (3.47, "damage"),
                (4.67, "damage"),
            ]),
        ]
    }

    /// TST-051A item 6 (Q-2550): the window [1, 5) of that sequence with its key at 1 s, the takes less the recording's
    /// delay.
    fn in_groups(cs: &[Event], takes: &[Run]) -> Outcome {
        compare_delayed(cs, takes, [1.0, 5.0], &[], &[1.0], DEFAULT_RECORDING_DELAY)
    }

    fn group(takes: &[usize], counted: usize, differences: usize) -> TakeGroup {
        TakeGroup {
            takes: takes.to_vec(),
            counted,
            differences,
        }
    }

    /// TST-051A item 6 (Q-2550): the takes are grouped by their own counts, `action_end` and `action_start` included,
    /// before any join is left over: the two that swing on are one group, the one that rests another. Against the
    /// first group both of CS's joins are left over; against the second one is, and the other pairs with its rest by
    /// number. Both groups have CS's counts; CS is like the first as a whole and passes by it, measured by its times
    /// alone, though the join at 3.967 s lies far from the second group's rest.
    #[test]
    fn tst_051a_q_2550_cs_passes_by_the_group_of_takes_it_is_like() {
        let result = in_groups(&swinging_on(), &three_takes());
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(result.differences.is_empty(), "{result:?}");
        assert_eq!(
            (result.takes.as_slice(), result.nearest),
            ([1, 2].as_slice(), None)
        );
        assert_eq!(result.groups, [group(&[1, 2], 0, 0), group(&[3], 0, 2)]);
        assert_eq!(result.compared, 10);
    }

    /// TST-051A item 6 (Q-2550): the same CS line against the take that rests alone fails: its counts are the take's
    /// once one join is left over, and the join kept is measured against the rest, a second away.
    #[test]
    fn tst_051a_q_2550_the_line_fails_against_the_resting_take_alone() {
        let [_, _, resting] = three_takes();
        let result = in_groups(&swinging_on(), &[resting]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(
            kinds_of(&result),
            [("timing", "action_end"), ("timing", "action_start")],
            "{result:?}"
        );
        assert_eq!((result.takes.as_slice(), result.nearest), ([1].as_slice(), None));
    }

    /// TST-051A item 6 (Q-2550): a CS line that rests where the third take does passes by that take: its counts are
    /// the third take's once its one join is left over, and not the first two's, whose counts it fails.
    #[test]
    fn tst_051a_q_2550_a_line_that_rests_passes_by_the_resting_take() {
        let result = in_groups(&resting_once(), &three_takes());
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(result.differences.is_empty(), "{result:?}");
        assert_eq!((result.takes.as_slice(), result.nearest), ([3].as_slice(), None));
        assert_eq!(result.groups, [group(&[1, 2], 2, 4), group(&[3], 0, 0)]);
    }

    /// TST-051A item 6 (Q-2550): when no group passes, the report shows the group with the fewest differences (per
    /// take compared), whatever its order: a resting line without its last damage line is nearest the resting take,
    /// one damage line apart, and a line that swings on without it is nearest the two that swing on, each one apart.
    #[test]
    fn tst_051a_q_2550_with_no_group_passing_the_nearest_group_is_shown() {
        let without_last = |mut events: Vec<Event>| {
            events.retain(|event| (event.t - 4.633).abs() > 1e-9);
            events
        };
        let result = in_groups(&without_last(resting_once()), &three_takes());
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(result.takes, [3]);
        assert_eq!(result.nearest, Some(Nearest { run: 3, counted: 1 }));
        assert_eq!(kinds_of(&result), [("count", "damage")], "{result:?}");
        assert_eq!(result.groups, [group(&[1, 2], 3, 6), group(&[3], 1, 1)]);
        let result = in_groups(&without_last(swinging_on()), &three_takes());
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(result.takes, [1, 2]);
        assert_eq!(result.nearest, Some(Nearest { run: 1, counted: 1 }));
        assert_eq!(
            kinds_of(&result),
            [("count", "damage"), ("count", "damage")],
            "{result:?}"
        );
        assert_eq!(result.groups, [group(&[1, 2], 1, 2), group(&[3], 1, 3)]);
    }

    /// TST-051A item 6 (Q-2551): CS swings clip `a` twice, joined at 1.9 s, and its last end comes 0.3 s late. The two
    /// takes of `a` show the join as a rest and have CS's counts, and fail on that end. The take of `b` shows no join,
    /// so it is another group and has CS's counts once the join is left over, but its swing's clip leaves CS's swing
    /// uncovered: it passes on `attack_on` alone. It leaves more CS events uncovered, so it is not asked, and the row
    /// fails by the takes of `a`.
    #[test]
    fn tst_051a_q_2551_a_group_that_covers_less_never_hides_a_failure() {
        let cs = [
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.0, "action_start").with_step(0).with_clip("a"),
            Event::new(1.4, "damage"),
            Event::new(1.9, "action_end").with_until(2.0).joined(),
            Event::new(1.9, "action_start").with_clip("a").joined(),
            Event::new(2.3, "damage"),
            Event::new(2.8, "action_end").with_until(2.9),
        ];
        let resting = || {
            run(vec![
                Event::new(1.0, "attack_on").with_step(0),
                Event::new(1.03, "action_start").with_step(0).with_clip("a"),
                Event::new(1.4, "damage"),
                Event::new(1.95, "action_end"),
                Event::new(2.1, "action_start").with_clip("a"),
                Event::new(2.3, "damage"),
                Event::new(2.5, "action_end"),
            ])
        };
        let other_clip = run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0).with_clip("b"),
            Event::new(1.4, "damage"),
            Event::new(2.3, "damage"),
            Event::new(2.85, "action_end"),
        ]);
        // The take of `b` alone leaves CS's swing uncovered and passes on the rest.
        let alone = outcome(&cs, std::slice::from_ref(&other_clip));
        assert_eq!(alone.status, Status::Pass, "{alone:?}");
        assert_eq!(alone.not_covered.len(), 4, "{alone:?}");
        let result = outcome(&cs, &[resting(), resting(), other_clip]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(
            (result.takes.as_slice(), result.nearest),
            ([1, 2].as_slice(), None)
        );
        assert_eq!(
            kinds_of(&result),
            [("timing", "action_end"), ("timing", "action_end")],
            "{result:?}"
        );
        assert!(result.not_covered.is_empty(), "{result:?}");
        assert_eq!(result.groups, [group(&[1, 2], 0, 2), group(&[3], 0, 0)]);
    }

    /// TST-051A item 7: CS's line of three standing swings joined twice (the second join at `second`).
    fn joined_swings(second: f64) -> Vec<Event> {
        vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0).with_clip("a"),
            Event::new(1.4, "damage"),
            Event::new(1.9, "action_end").with_until(2.05).joined(),
            Event::new(1.9, "action_start").with_clip("b").joined(),
            Event::new(2.3, "damage"),
            Event::new(second, "action_end")
                .with_until(second + 0.15)
                .joined(),
            Event::new(second, "action_start").with_clip("a").joined(),
            Event::new(3.2, "damage"),
            Event::new(3.7, "action_end").with_until(3.9),
        ]
    }

    /// A reference take of the same swings that shows the joins at `joins`: each an end 0.07 s on and a start 0.2 s on,
    /// a rest the picture shows (TST-051A item 9).
    fn take_with_joins(joins: &[f64]) -> Run {
        let clips = ["b", "a"];
        let mut events = vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0).with_clip("a"),
            Event::new(1.4, "damage"),
            Event::new(2.3, "damage"),
            Event::new(3.2, "damage"),
            Event::new(3.8, "action_end"),
        ];
        for (&at, clip) in joins.iter().zip(clips) {
            events.push(Event::new(at + 0.07, "action_end"));
            events.push(Event::new(at + 0.2, "action_start").with_clip(clip));
        }
        run(events)
    }

    /// TST-051A item 7 (Q-2369): a CS join that a take's line lacks is no difference and no item 6 count: CS's two
    /// joins pass against a take with both, one with neither and one with the first only.
    #[test]
    fn tst_051a_a_join_a_take_lacks_is_no_difference() {
        let cs = joined_swings(2.8);
        let takes = [
            take_with_joins(&[1.9, 2.8]),
            take_with_joins(&[]),
            take_with_joins(&[1.9]),
        ];
        for take in &takes {
            let result = outcome(&cs, std::slice::from_ref(take));
            assert_eq!(result.status, Status::Pass, "{take:?}: {result:?}");
        }
        let result = outcome(&cs, &takes);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        // Q-2550: the takes' counts differ, so each is its own group; the row passes by the first, and every group
        // has CS's counts and passes, its joins left over being no difference.
        assert_eq!(result.takes, [1]);
        assert_eq!(
            result.groups,
            [group(&[1], 0, 0), group(&[2], 0, 0), group(&[3], 0, 0)]
        );
    }

    /// TST-051A item 7: a reference end and start with no CS join near them is a difference, as is one whose join
    /// comes 0.3 s away. Q-2561: a rest the take shows for 0.2 s or more; one under 0.2 s that CS lacks is none.
    #[test]
    fn tst_051a_a_reference_join_with_no_cs_join_near_it_fails() {
        let mut plain = joined_swings(2.8);
        plain.retain(|event| !event.join);
        assert_eq!(outcome(&plain, &[take_with_joins(&[1.9])]).status, Status::Pass);
        // The take's start 0.23 s after its end.
        let mut longer = take_with_joins(&[1.9]);
        for event in &mut longer.events {
            if event.kind == "action_start" && (event.t - 2.1).abs() < 1e-9 {
                event.t = 2.2;
            }
        }
        let take = [longer];
        let result = outcome(&plain, &take);
        assert_eq!(result.status, Status::Fail);
        assert!(
            result
                .differences
                .iter()
                .all(|d| d.kind == "count" && matches!(d.event.as_str(), "action_end" | "action_start")),
            "{result:?}"
        );
        let result = outcome(&joined_swings(2.8), &[take_with_joins(&[2.2])]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
    }

    /// TST-051A item 7: a join's end is a span as any end (item 2): a reference join seen 0.11 s after CS's frame,
    /// 0.05 s past the end of its blend, meets it; 0.4 s after is too far, and without the blend 0.11 s is. The take's
    /// start comes 0.11 s after its end, a rest the picture shows (item 9).
    #[test]
    fn tst_051a_a_join_s_end_matches_in_its_blend() {
        let take = |at: f64| {
            let mut events = take_with_joins(&[]).events;
            events.push(Event::new(at, "action_end"));
            events.push(Event::new(at + 0.11, "action_start").with_clip("b"));
            run(events)
        };
        let mut cs = joined_swings(2.8);
        cs.retain(|event| !(event.join && event.t > 2.0));
        for event in &mut cs {
            if event.join && event.kind == "action_end" {
                event.until = Some(1.96);
            }
        }
        let result = outcome(&cs, &[take(2.01)]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(outcome(&cs, &[take(2.3)]).status, Status::Fail);
        for event in &mut cs {
            if event.join && event.kind == "action_end" {
                event.until = None;
            }
        }
        assert_eq!(outcome(&cs, &[take(2.01)]).status, Status::Fail);
    }

    /// TST-051A item 7 (Q-2392): CS's line of two standing swings joined at 1.9 s, its blend 0.1 s long.
    fn one_join() -> Vec<Event> {
        vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.0, "action_start").with_step(0).with_clip("a"),
            Event::new(1.9, "action_end").with_until(2.0).joined(),
            Event::new(1.9, "action_start").with_clip("a").joined(),
            Event::new(2.8, "action_end").with_until(2.9),
        ]
    }

    /// A take of those swings whose first start shows 0.15 s late, with an end 0.14 s after each of `joins` and a
    /// start 3 frames (0.1 s, a rest the picture shows: TST-051A item 9) after that end. Q-2541 (item 11): CS's first
    /// start, the join's measure is taken from, counts at its point nearest the take's (1.13 s, the end of its 0.13 s),
    /// so the take's lateness is no longer charged to the join: its end and start are 0.02 s nearer than before.
    fn late_take(joins: &[f64]) -> Run {
        let mut events = vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.15, "action_start").with_step(0).with_clip("a"),
            Event::new(2.98, "action_end"),
        ];
        for &at in joins {
            events.push(Event::new(at + 0.14, "action_end"));
            events.push(Event::new(at + 0.24, "action_start").with_clip("a"));
        }
        run(events)
    }

    /// TST-051A item 7 (Q-2392): a CS join is paired with the take's end and start like any other end and start (items
    /// 2 and 3) before any join is dropped. Measured from the late first start, as the pairing measures them (that start
    /// at its point nearest the take's, Q-2541), the take's end and start lie in the join's spans within the limit,
    /// though on one clock its start comes 0.24 s after the join's frame: the join is kept, and the counts are the
    /// take's.
    #[test]
    fn tst_051a_q_2392_a_join_is_paired_before_any_join_is_dropped() {
        let result = outcome(&one_join(), &[late_take(&[1.9])]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(result.differences.is_empty(), "{result:?}");
        assert_eq!((result.compared, result.nearest), (5, None));
    }

    /// TST-051A item 7: CS's line of four standing swings of one clip, joined at `joins`.
    fn swings_joined_at(joins: &[f64]) -> Vec<Event> {
        let mut events = vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.0, "action_start").with_step(0).with_clip("a"),
            Event::new(4.6, "action_end").with_until(4.75),
        ];
        for &at in joins {
            events.push(Event::new(at, "action_end").with_until(at + 0.1).joined());
            events.push(Event::new(at, "action_start").with_clip("a").joined());
        }
        events
    }

    /// A take of those swings that shows the joins at `joins`, each an end 0.05 s after it and a start 0.15 s after it
    /// (a rest of 0.1 s the picture shows, TST-051A item 9).
    fn showing(joins: &[f64]) -> Run {
        let mut events = vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0).with_clip("a"),
            Event::new(4.65, "action_end"),
        ];
        for &at in joins {
            events.push(Event::new(at + 0.05, "action_end"));
            events.push(Event::new(at + 0.15, "action_start").with_clip("a"));
        }
        run(events)
    }

    /// TST-051A item 7 (Q-2392): of CS's three joins only the ones left over once the rest are paired are dropped:
    /// against a take that shows the first and the last, the middle one; against one that shows the middle one, the
    /// other two; against one that shows none, all three. A take whose middle end and start come 0.4 s after CS's
    /// middle join has CS's counts, so none is dropped and it fails on their times.
    #[test]
    fn tst_051a_q_2392_only_the_joins_left_over_are_dropped() {
        let cs = swings_joined_at(&[1.9, 2.8, 3.7]);
        let takes = [
            showing(&[1.9, 2.8, 3.7]),
            showing(&[1.9, 3.7]),
            showing(&[2.8]),
            showing(&[]),
        ];
        for take in &takes {
            let result = outcome(&cs, std::slice::from_ref(take));
            assert_eq!(result.status, Status::Pass, "{take:?}: {result:?}");
            assert_eq!(result.nearest, None);
        }
        let result = outcome(&cs, &takes);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        // Q-2550: four groups, one per take's counts; the row passes by the first, and every group has CS's counts
        // and passes once its own joins left over are out.
        assert_eq!(result.takes, [1]);
        assert_eq!(
            result.groups,
            [
                group(&[1], 0, 0),
                group(&[2], 0, 0),
                group(&[3], 0, 0),
                group(&[4], 0, 0)
            ]
        );
        let result = outcome(&cs, &[showing(&[1.9, 3.2, 3.7])]);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(
            kinds_of(&result),
            [("timing", "action_end"), ("timing", "action_start")],
            "{result:?}"
        );
    }

    /// TST-051A items 6 and 7 (Q-2392): a take's counts are those of the pairing: a CS join paired with the take's end
    /// and start counts as an end and a start, and one left over counts as neither. Of a take that shows the join (its
    /// start late, as above), one that lacks it, and one that shows it and a further end and start no CS join is near,
    /// the first two have CS's counts and pass (Q-2550: each its own group, the row passing by the first). A CS line
    /// without the join is compared with the take that lacks it, and against the one that shows it alone fails on
    /// that take's counts.
    #[test]
    fn tst_051a_q_2392_item_6_counts_a_paired_join_as_an_end_and_a_start() {
        // Q-2561: the third take's rests last 0.21 s and 0.3 s, so neither is one under 0.2 s that CS lacks.
        let resting_long = run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.15, "action_start").with_step(0).with_clip("a"),
            Event::new(2.98, "action_end"),
            Event::new(2.04, "action_end"),
            Event::new(2.25, "action_start").with_clip("a"),
            Event::new(2.44, "action_end"),
            Event::new(2.74, "action_start").with_clip("a"),
        ]);
        let takes = [late_take(&[1.9]), late_take(&[]), resting_long];
        let result = outcome(&one_join(), &takes);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        // Q-2550: each take is its own group; the row passes by the first, the second has CS's counts too once the
        // join is left over and passes, and the third, with an end and a start no join is near, does not fit.
        assert_eq!((result.takes.as_slice(), result.nearest), ([1].as_slice(), None));
        assert_eq!(
            result.groups,
            [group(&[1], 0, 0), group(&[2], 0, 0), group(&[3], 2, 2)]
        );
        let mut plain = one_join();
        plain.retain(|event| !event.join);
        // Q-2561: the first take's rest of 0.1 s, which CS lacks, is no difference: the row passes by the first take.
        let result = outcome(&plain, &takes);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.takes, [1]);
        assert_eq!(outcome(&plain, &takes[1..2]).status, Status::Pass);
        // A take whose rest lasts 0.3 s has an end and a start more than CS.
        let rests_long = run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.15, "action_start").with_step(0).with_clip("a"),
            Event::new(2.98, "action_end"),
            Event::new(2.04, "action_end"),
            Event::new(2.34, "action_start").with_clip("a"),
        ]);
        let result = outcome(&plain, &[rests_long]);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(result.nearest, Some(Nearest { run: 1, counted: 2 }));
    }

    /// TST-051 and TST-051A item 7 (Q-2392): the joins left over are taken out before the swings are matched by their
    /// clips, so a join a take does not show moves the clip match of no later swing. CS's swings play `a`, `a`, `b`,
    /// `b`, the take's `a`, `b`, `b`, as it does not show the join between the two `a`s: once that join is left over,
    /// CS's two `a`s are one swing, matched with the take's `a`, and its `b`s with the take's `b`s, so every event is
    /// compared and the row passes. Matched before, CS's second `a` would be compared with the take's first `b`.
    #[test]
    fn tst_051a_q_2392_a_join_left_over_moves_no_later_swing_s_clip_match() {
        let join = |t: f64, clip: &str| {
            [
                Event::new(t, "action_end").with_until(t + 0.1).joined(),
                Event::new(t, "action_start").with_clip(clip).joined(),
            ]
        };
        let mut cs = vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.0, "action_start").with_step(0).with_clip("a"),
            Event::new(1.4, "damage"),
            Event::new(2.3, "damage"),
            Event::new(3.7, "damage"),
            Event::new(5.45, "damage"),
            Event::new(6.3, "action_end").with_until(6.45),
        ];
        cs.extend(join(1.9, "a"));
        cs.extend(join(2.8, "b"));
        cs.extend(join(4.55, "b"));
        let take = run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0).with_clip("a"),
            Event::new(1.42, "damage"),
            Event::new(2.32, "damage"),
            Event::new(2.85, "action_end"),
            Event::new(2.95, "action_start").with_clip("b"),
            Event::new(3.72, "damage"),
            Event::new(4.6, "action_end"),
            Event::new(4.7, "action_start").with_clip("b"),
            Event::new(5.47, "damage"),
            Event::new(6.35, "action_end"),
        ]);
        let result = outcome(&cs, &[take]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(result.differences.is_empty(), "{result:?}");
        assert!(result.not_covered.is_empty(), "{result:?}");
        assert_eq!(result.compared, cs.len());
    }

    /// TST-051A item 9: a line's times and kinds.
    fn line_of(events: &[Event]) -> Vec<(f64, &str)> {
        events
            .iter()
            .map(|event| (event.t, event.kind.as_str()))
            .collect()
    }

    /// TST-051A item 9: two standing swings with a rest from `end` to `start` between them, a line of either side.
    fn rested_swings(end: f64, start: f64) -> Vec<Event> {
        vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0).with_clip("a"),
            Event::new(1.4, "damage"),
            Event::new(end, "action_end"),
            Event::new(start, "action_start").with_clip("b"),
            Event::new(2.3, "damage"),
            Event::new(2.8, "action_end"),
        ]
    }

    /// TST-051A item 9: the same two swings as one action, with no rest between them.
    fn one_action() -> Vec<Event> {
        let mut events = rested_swings(1.9, 2.0);
        events.drain(3..5);
        events
    }

    /// TST-051A item 9 (Q-2437): a rest of one or two frames between two actions is none, on both sides: the end and
    /// the start are taken out and the two actions are one, so a CS line with such a rest passes against a take that
    /// goes on in one action, and the other way round. A rest of 0 s (an end and a start of one frame, not a join) and
    /// a line that lists the start before its end are taken out alike; a CS join is item 7's and stays.
    #[test]
    fn tst_051a_q_2437_a_rest_of_one_or_two_frames_is_none_on_both_sides() {
        let one = one_action();
        for start in [1.9 + FRAME, 1.9 + 2.0 * FRAME, 1.9] {
            let rested = rested_swings(1.9, start);
            assert_eq!(
                line_of(&without_short_rests(&rested, false)),
                line_of(&one),
                "{start}"
            );
            let result = outcome(&one, &[run(rested.clone())]);
            assert_eq!(result.status, Status::Pass, "the reference rests: {result:?}");
            assert!(result.differences.is_empty(), "{result:?}");
            let result = outcome(&rested, &[run(one.clone())]);
            assert_eq!(result.status, Status::Pass, "CS rests: {result:?}");
            assert!(result.differences.is_empty(), "{result:?}");
        }
        let mut listed = rested_swings(1.9, 1.9 + FRAME);
        listed.swap(3, 4);
        assert_eq!(line_of(&without_short_rests(&listed, false)), line_of(&one));
        let joined: Vec<Event> = rested_swings(1.9, 1.9)
            .into_iter()
            .map(|event| {
                if (event.t - 1.9).abs() < 1e-9 {
                    event.joined()
                } else {
                    event
                }
            })
            .collect();
        assert_eq!(without_short_rests(&joined, true), joined);
    }

    /// TST-051A item 9 (Q-2437): a rest of 0.1 s or more stays: the two actions are two, on both sides, and against a
    /// line that shows the rest too they pair. Q-2561: against a line that goes on in one action, a rest of 0.2 s or
    /// more is counted differently; one under 0.2 s that one side alone shows is no difference.
    #[test]
    fn tst_051a_q_2437_a_rest_of_0_1_s_or_more_is_two_actions() {
        for start in [1.9 + 3.0 * FRAME, 2.0, 2.2] {
            let rested = rested_swings(1.9, start);
            assert_eq!(without_short_rests(&rested, false), rested, "{start}");
            let result = outcome(&rested, &[run(rested.clone())]);
            assert_eq!(result.status, Status::Pass, "{result:?}");
        }
        for start in [1.9 + BRIEF_REST + 0.001, 2.2] {
            let rested = rested_swings(1.9, start);
            for (cs, take) in [(one_action(), rested.clone()), (rested.clone(), one_action())] {
                let result = outcome(&cs, &[run(take)]);
                assert_eq!(result.status, Status::Fail, "{start}");
                assert!(
                    result
                        .differences
                        .iter()
                        .all(|d| d.kind == "count"
                            && matches!(d.event.as_str(), "action_end" | "action_start")),
                    "{result:?}"
                );
            }
        }
    }

    /// TST-051A item 9 (Q-2437): the boundary. Times written to three decimals three frames apart (1.233 s and
    /// 1.333 s) are 0.1 s apart, a rest, though their f64 difference is a rounding under 0.1; a millisecond less is
    /// no rest.
    #[test]
    fn tst_051a_q_2437_a_rest_of_exactly_0_1_s_stays() {
        assert!(std::hint::black_box(1.333) - std::hint::black_box(1.233) < SHORT_REST);
        let three = rested_swings(1.233, 1.333);
        assert_eq!(without_short_rests(&three, false), three);
        // Q-2561: kept, the rest of 0.1 s is still one a take alone shows for under 0.2 s, and no difference.
        assert_eq!(outcome(&one_action(), &[run(three)]).status, Status::Pass);
        let under = rested_swings(1.234, 1.333);
        assert_eq!(
            line_of(&without_short_rests(&under, false)),
            line_of(&one_action())
        );
        assert_eq!(outcome(&one_action(), &[run(under)]).status, Status::Pass);
    }

    /// TST-051A item 9 (Q-2535): CS's line of an action that ends at `end` and blends into the stance until `until`,
    /// then the next action, which starts at `start` and ends at 3.4.
    fn blended(end: f64, until: f64, start: f64) -> Vec<Event> {
        vec![
            Event::new(1.03, "action_start"),
            Event::new(end, "action_end").with_until(until),
            Event::new(start, "action_start"),
            Event::new(3.4, "action_end").with_until(3.6),
        ]
    }

    /// TST-051A item 9: [`blended`]'s two actions as one.
    fn blended_as_one() -> Vec<Event> {
        vec![Event::new(1.03, "action_start"), Event::new(3.4, "action_end")]
    }

    /// TST-051A item 9 (Q-2535): in CS a start before the last end's span has closed, or on its last frame (within
    /// half a frame of its close), is no rest, however long ago the action ended: the end and the start are taken
    /// out and the two actions count as one. The reference side reads the same times from the end's time alone, so
    /// there they stay two actions.
    #[test]
    fn tst_051a_q_2535_a_start_inside_the_last_end_s_span_is_no_rest_in_cs() {
        // On the span's close (2.600), inside a span of 0.167 s, and well inside one.
        for (end, until, start) in [(2.3, 2.6, 2.6), (2.4, 2.567, 2.5), (2.3, 2.6, 2.45)] {
            let cs = blended(end, until, start);
            assert_eq!(
                line_of(&without_short_rests(&cs, true)),
                line_of(&blended_as_one()),
                "{end} to {until}, start {start}"
            );
            let result = outcome(&cs, &[run(blended_as_one())]);
            assert_eq!(result.status, Status::Pass, "{result:?}");
            assert!(result.differences.is_empty(), "{result:?}");
            assert_eq!(
                without_short_rests(&cs, false),
                cs,
                "the reference side is unchanged"
            );
        }
    }

    /// TST-051A item 9 (Q-2535): a start after the span is measured from the end's frame, as before: a move at 2.667,
    /// two frames after an end whose span closed at 2.600 and 0.367 s after the end, is two actions and the rest is
    /// kept. Q-2561: lasting 0.067 s from the span's close, it is no difference against a take that goes on in one
    /// action; one 0.3 s after the close is. Without `until`, a start 0.05 s after the end is no rest (Q-2437), and a
    /// CS join (item 7) stays though its blend reaches past its start.
    #[test]
    fn tst_051a_q_2535_a_start_after_the_span_is_measured_from_the_end_s_frame() {
        let cs = blended(2.3, 2.6, 2.667);
        assert_eq!(without_short_rests(&cs, true), cs);
        assert_eq!(outcome(&cs, &[run(blended_as_one())]).status, Status::Pass);
        let later = blended(2.3, 2.6, 2.9);
        assert_eq!(without_short_rests(&later, true), later);
        let result = outcome(&later, &[run(blended_as_one())]);
        assert_eq!(result.status, Status::Fail);
        assert!(
            result
                .differences
                .iter()
                .all(|d| d.kind == "count" && matches!(d.event.as_str(), "action_end" | "action_start")),
            "{result:?}"
        );
        assert_eq!(outcome(&later, &[run(later.clone())]).status, Status::Pass);
        let plain = vec![
            Event::new(1.03, "action_start"),
            Event::new(2.3, "action_end"),
            Event::new(2.35, "action_start"),
            Event::new(3.4, "action_end"),
        ];
        assert_eq!(
            line_of(&without_short_rests(&plain, true)),
            line_of(&blended_as_one())
        );
        let joined = vec![
            Event::new(1.03, "action_start").with_clip("a"),
            Event::new(1.9, "action_end").with_until(2.05).joined(),
            Event::new(1.9, "action_start").with_clip("b").joined(),
            Event::new(2.8, "action_end").with_until(3.0),
        ];
        assert_eq!(without_short_rests(&joined, true), joined);
    }

    /// TST-051 (Q-2552): CS's line of a weapon change in the middle of a swing, from 1 s: a swing of clip `a` with its
    /// hit, its end and a rest, the bow's draw that follows with no step, the shot's `skill_used` and damage, the
    /// draw's end and a later shot's damage.
    fn weapon_change_line() -> Vec<Event> {
        vec![
            Event::new(1.0, "action_start").with_step(0).with_clip("a"),
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.033, "damage"),
            Event::new(1.867, "action_end").with_until(2.067),
            Event::new(2.533, "action_start"),
            Event::new(3.8, "skill_used"),
            Event::new(3.933, "damage"),
            Event::new(4.5, "action_end").with_until(4.7),
            Event::new(5.4, "damage"),
        ]
    }

    /// TST-051 (Q-2552): a take of that sequence: its swing plays the long clip `b`, which runs into the draw without a
    /// rest, so the shot's `skill_used` and damage (at `shot`) come within one action, whose end follows them.
    fn long_clip_take(shot: f64) -> Run {
        run(vec![
            Event::new(1.07, "attack_on").with_step(0),
            Event::new(1.07, "damage"),
            Event::new(1.07, "action_start").with_step(0).with_clip("b"),
            Event::new(3.83, "skill_used"),
            Event::new(shot, "damage"),
            Event::new(4.55, "action_end"),
            Event::new(shot + 1.5, "damage"),
        ])
    }

    /// TST-051 (Q-2552): the window [1, 6) of that sequence, its key at 1 s, against three takes of the long clip.
    fn weapon_change(cs: &[Event]) -> Outcome {
        let takes = [long_clip_take(3.92), long_clip_take(3.93), long_clip_take(3.93)];
        compare_delayed(cs, &takes, [1.0, 6.0], &[], &[1.0], DEFAULT_RECORDING_DELAY)
    }

    /// TST-051 (Q-2552): no take plays CS's clip `a`, so CS's swing is left uncovered on both sides with what only its
    /// clip's length decides: on CS's side its start, its hit, its end and the draw's start that follows its end
    /// without a step; on the takes' side the swing's start and its hit, up to the shot's `skill_used`. The shot's
    /// damage at 3.933 s is the shot's own, and the end of the takes' joined action is the draw's, so both stay. The
    /// rest is compared and passes: the row is covered in part, not "not covered", and asks for a play with the first
    /// take's clips. A line whose swing plays the takes' clip leaves nothing uncovered, asks for no play, and fails on
    /// the start after its rest and its end, which the takes lack.
    #[test]
    fn tst_051_q_2552_a_swing_no_take_plays_leaves_what_its_clip_decides_uncovered() {
        let result = weapon_change(&weapon_change_line());
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(result.differences.is_empty(), "{result:?}");
        assert_eq!(
            line_of(&result.not_covered),
            [
                (1.0, "action_start"),
                (1.033, "damage"),
                (1.867, "action_end"),
                (2.533, "action_start")
            ]
        );
        assert_eq!(result.compared, 5);
        assert_eq!(
            result.replay,
            Some(Replay {
                run: 1,
                clips: vec!["b".to_owned()]
            })
        );
        let mut same = weapon_change_line();
        same[0].clip = Some("b".into());
        let result = weapon_change(&same);
        assert!(result.not_covered.is_empty(), "{result:?}");
        assert_eq!(result.replay, None);
        assert_eq!(result.status, Status::Fail);
    }

    /// TST-051 (Q-2552): CS's line of two swings of clip `a` with a rest between them, 1.9 to 2.3 s.
    fn two_swings_of_a() -> Vec<Event> {
        vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.0, "action_start").with_step(0).with_clip("a"),
            Event::new(1.4, "damage"),
            Event::new(1.9, "action_end").with_until(2.0),
            Event::new(2.3, "action_start").with_clip("a"),
            Event::new(2.7, "damage"),
            Event::new(3.2, "action_end").with_until(3.3),
        ]
    }

    /// TST-051 (Q-2552): a take of those swings on CS's times, its clips `first` and `second` (`None`: not read).
    fn two_swings_take(first: Option<&str>, second: Option<&str>) -> Run {
        let start = |t: f64, clip: Option<&str>| {
            let event = Event::new(t, "action_start");
            match clip {
                Some(clip) => event.with_clip(clip),
                None => event,
            }
        };
        run(vec![
            Event::new(1.0, "attack_on").with_step(0),
            start(1.03, first).with_step(0),
            Event::new(1.4, "damage"),
            Event::new(1.95, "action_end"),
            start(2.35, second),
            Event::new(2.7, "damage"),
            Event::new(3.25, "action_end"),
        ])
    }

    /// TST-051 (Q-2552): a row with a swing left uncovered asks for a play with the swing clips of its first take that
    /// names them, all of that take's swings in their order: `b`, `a` from takes of `b`, `a` and `b`, `b`, and `b`, `b`
    /// the other way round. A first take that names no clip (here in a group of other counts, with an `attack_off`
    /// more) is passed over. A row whose window starts after the first swing still asks for the whole line's clips, so
    /// CS's swings take them from the sequence's start. Nothing uncovered asks for no play.
    #[test]
    fn tst_051_q_2552_an_uncovered_swing_asks_for_a_play_with_the_first_take_s_clips() {
        let take = |first: &str, second: &str| two_swings_take(Some(first), Some(second));
        let asked = |takes: &[Run]| outcome(&two_swings_of_a(), takes);
        let replay = |run: usize, clips: &[&str]| {
            Some(Replay {
                run,
                clips: clips.iter().map(|clip| (*clip).to_owned()).collect(),
            })
        };
        let result = asked(&[take("b", "a"), take("b", "b")]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(
            line_of(&result.not_covered),
            [
                (1.0, "action_start"),
                (1.4, "damage"),
                (1.9, "action_end"),
                (2.3, "action_start")
            ]
        );
        assert_eq!(result.replay, replay(1, &["b", "a"]));
        assert_eq!(
            asked(&[take("b", "b"), take("b", "a")]).replay,
            replay(1, &["b", "b"])
        );
        let mut unread = two_swings_take(None, None);
        unread.events.push(Event::new(3.5, "attack_off"));
        let result = asked(&[unread, take("b", "a"), take("b", "b")]);
        assert_eq!(result.takes, [2, 3], "{result:?}");
        assert_eq!(result.replay, replay(2, &["b", "a"]));
        let late = compare(
            &two_swings_of_a(),
            &[take("a", "b"), take("b", "b")],
            [2.2, 10.0],
            &STEPS,
        );
        assert_eq!(late.not_covered.len(), 3, "{late:?}");
        assert_eq!(late.replay, replay(1, &["a", "b"]));
        let covered = asked(&[take("a", "a")]);
        assert!(covered.not_covered.is_empty(), "{covered:?}");
        assert_eq!(covered.replay, None);
    }

    /// TST-051A item 12 (Q-2554): a cast whose projectile meets a monster: CS's cast starts at 9.000 s on its key and
    /// its damage, answering the `ProjectileHit` sent at 10.567 s, shows at 10.600 s; the takes' start shows at
    /// 9.003 s and the damage at 10.703 s. Measured from the start, CS's 1.597 s against the reference's 1.700 s is
    /// 0.103 s early with a 0.1 s limit: marked `projectile` it passes, unmarked it fails. A marked hit may come two
    /// frames earlier than the limit allows and no more, a `miss` alike, and later than the limit it fails, marked or
    /// not.
    #[test]
    fn tst_051a_q_2554_a_projectile_s_hit_may_be_two_frames_earlier_never_later() {
        let at = |cs: Event, reference: f64| {
            compare(
                &[Event::new(9.0, "action_start").with_step(0), cs],
                &[run(vec![
                    Event::new(9.003, "action_start").with_step(0),
                    Event::new(reference, "damage"),
                ])],
                [8.0, 12.0],
                &[9.0],
            )
        };
        let hit = |t: f64| Event::new(t, "damage").projectile_hit();
        let result = at(hit(10.6), 10.703);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        let result = at(Event::new(10.6, "damage"), 10.703);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(kinds_of(&result), [("timing", "damage")]);
        // Earlier than the reference by the limit and two frames passes, by more fails; a miss alike.
        let early = OTHER_LIMIT + PROJECTILE_EARLINESS;
        assert_eq!(at(hit(10.703 - early), 10.703).status, Status::Pass);
        assert_eq!(at(hit(10.703 - early - 0.01), 10.703).status, Status::Fail);
        let miss = Event::new(10.703 - early, "miss").projectile_hit();
        assert_eq!(at(miss, 10.703).status, Status::Pass);
        // Later: the limit alone.
        assert_eq!(at(hit(10.703 + 0.09), 10.703).status, Status::Pass);
        let late = at(hit(10.703 + 0.12), 10.703);
        assert_eq!(late.status, Status::Fail);
        assert_eq!(late.differences[0].limit, Some(OTHER_LIMIT));
        assert!((PROJECTILE_EARLINESS - 0.067).abs() < 0.001);
        // The mana line that comes with the answer (Q-2554): CS's `damage` and `mp_used` at 10.600 s against the
        // takes' at 10.703 s pass marked; an unmarked `mp_used` fails alone.
        let with_mana = |mana: Event| {
            compare(
                &[Event::new(9.0, "action_start").with_step(0), hit(10.6), mana],
                &[run(vec![
                    Event::new(9.003, "action_start").with_step(0),
                    Event::new(10.703, "damage"),
                    Event::new(10.703, "mp_used"),
                ])],
                [8.0, 12.0],
                &[9.0],
            )
        };
        let result = with_mana(Event::new(10.6, "mp_used").projectile_hit());
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.compared, 3);
        let result = with_mana(Event::new(10.6, "mp_used"));
        assert_eq!(kinds_of(&result), [("timing", "mp_used")], "{result:?}");
        let late = with_mana(Event::new(10.703 + 0.12, "mp_used").projectile_hit());
        assert_eq!(late.status, Status::Fail);
    }

    /// TST-051A item 6 (Q-2559): two takes of a swing with the same counts. In the first the figure swings on through
    /// the hit at 2.3 s and rests from `rest`; in the second it has come to rest at 1.9 s, before that hit.
    fn through_and_before(rest: [f64; 2], end: f64) -> [Run; 2] {
        let take = |rest: [f64; 2], end: f64| {
            run(vec![
                Event::new(1.0, "attack_on").with_step(0),
                Event::new(1.03, "action_start").with_step(0),
                Event::new(1.4, "damage"),
                Event::new(2.3, "damage"),
                Event::new(rest[0], "action_end"),
                Event::new(rest[1], "action_start"),
                Event::new(end, "action_end"),
            ])
        };
        [take([2.8, 3.0], 3.6), take(rest, end)]
    }

    /// TST-051A item 6 (Q-2559): "Takes with equal counts are still two groups when an `action_start` or
    /// `action_end` of theirs lies on different sides of an own hit ... that both show, more than 0.1 s from it in
    /// each." The first take's first end comes 0.5 s after the hit at 2.3 s, the second's 0.4 s before it: two groups.
    /// A CS line that ends where the second does and starts again where the first does is like neither; held to both
    /// as one group it lay inside their range and passed, and now it fails by the group nearest it. A line like the
    /// first take passes by the first group. Where the second take's end comes 0.05 s before the hit, within 0.1 s of
    /// it, the takes stay one group.
    #[test]
    fn tst_051a_q_2559_takes_part_where_an_action_lies_on_two_sides_of_a_hit() {
        let takes = through_and_before([1.9, 2.5], 3.2);
        assert!(parted(&takes[0].events, &takes[1].events));
        let mixed = [
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.03, "action_start").with_step(0),
            Event::new(1.4, "damage"),
            Event::new(1.9, "action_end"),
            Event::new(2.3, "damage"),
            Event::new(3.0, "action_start"),
            Event::new(3.6, "action_end"),
        ];
        let result = outcome(&mixed, &takes);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(result.groups, [group(&[1], 0, 1), group(&[2], 0, 2)]);
        assert_eq!((result.takes.as_slice(), result.nearest), ([1].as_slice(), None));
        assert_eq!(kinds_of(&result), [("timing", "action_end")]);
        let like_first = outcome(&takes[0].events, &takes);
        assert_eq!(like_first.status, Status::Pass, "{like_first:?}");
        assert_eq!(like_first.takes, [1]);
        assert_eq!(like_first.groups.len(), 2);
        // Within 0.1 s of the hit: one group, and the line like the first take passes by both.
        let near = through_and_before([2.25, 2.5], 3.2);
        assert!(!parted(&near[0].events, &near[1].events));
        let result = outcome(&near[0].events, &near);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert_eq!(result.groups, [group(&[1, 2], 0, 0)]);
    }

    /// TST-051A item 9 (Q-2561): CS's line of a cast from 1 s that a step cuts at 1.5 s, its blend into the stance
    /// closing at 1.6 s, and the move that starts at `start` and ends at 2.5 s.
    fn cut_cast(start: f64) -> Vec<Event> {
        vec![
            Event::new(1.0, "action_start").with_step(0),
            Event::new(1.5, "action_end").with_until(1.6),
            Event::new(start, "action_start"),
            Event::new(2.5, "action_end").with_until(2.6),
        ]
    }

    /// TST-051A item 9 (Q-2561): a take of a cast and a move, resting from `end` to `start` (none: one action).
    fn resting(rest: Option<[f64; 2]>) -> Run {
        let mut events = vec![Event::new(1.03, "action_start").with_step(0)];
        if let Some([end, start]) = rest {
            events.push(Event::new(end, "action_end"));
            events.push(Event::new(start, "action_start"));
        }
        events.push(Event::new(2.5, "action_end"));
        run(events)
    }

    /// TST-051A item 9 (Q-2561): "A rest that only one side shows is no difference while it lasts less than 0.2 s", on
    /// the reference's side from its `action_end`, "in CS from the close of the span, to the next `action_start` or
    /// `sit_start`". CS's stance of 0.15 s after its blend closes, which the take lacks, is none; 0.25 s is a rest the
    /// take lacks. A take's rest of 0.15 s from its end, which CS lacks, is none; 0.25 s is one. A rest both sides
    /// show is paired and compared: CS's 0.4 s before the take's fails on its times.
    #[test]
    fn tst_051a_q_2561_a_rest_under_0_2_s_one_side_alone_shows_is_no_difference() {
        let counted = |result: &Outcome| {
            result.status == Status::Fail
                && result
                    .differences
                    .iter()
                    .all(|d| d.kind == "count" && matches!(d.event.as_str(), "action_end" | "action_start"))
        };
        let result = outcome(&cut_cast(1.75), &[resting(None)]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(result.differences.is_empty(), "{result:?}");
        assert!(counted(&outcome(&cut_cast(1.85), &[resting(None)])));
        let one = [
            Event::new(1.0, "action_start").with_step(0),
            Event::new(2.5, "action_end").with_until(2.6),
        ];
        let result = outcome(&one, &[resting(Some([1.5, 1.65]))]);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        assert!(counted(&outcome(&one, &[resting(Some([1.5, 1.75]))])));
        let result = outcome(&cut_cast(1.75), &[resting(Some([1.9, 2.05]))]);
        assert_eq!(result.status, Status::Fail);
        assert_eq!(
            kinds_of(&result),
            [("timing", "action_end"), ("timing", "action_start")],
            "{result:?}"
        );
    }

    /// TST-051A item 9 (Q-2561): a rest before a sit. CS's cast ends at 1.5 s, its blend closes at 1.6 s, and the sit
    /// starts at `sit`; the take's sit closes the cast with no `action_end` (item 8). 0.1 s from the close, CS's end
    /// needs no pair; 0.3 s from it, it is an extra end.
    #[test]
    fn tst_051a_q_2561_a_rest_before_a_sit_needs_no_end_on_the_other_side() {
        let steps = [1.0, 1.65];
        let at = |sit: f64| {
            compare(
                &[
                    Event::new(1.0, "action_start").with_step(0),
                    Event::new(1.5, "action_end").with_until(1.6),
                    Event::new(sit, "sit_start").with_step(1),
                ],
                &[run(vec![
                    Event::new(1.03, "action_start").with_step(0),
                    Event::new(sit + 0.02, "sit_start").with_step(1),
                ])],
                [0.0, 10.0],
                &steps,
            )
        };
        let result = at(1.7);
        assert_eq!(result.status, Status::Pass, "{result:?}");
        let result = at(1.9);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(kinds_of(&result), [("extra", "action_end")]);
    }

    /// TST-051A item 9 (Q-2561, Q-2568): "The same holds for a bow's draw that is cut within 0.25 s, before it shows
    /// (item 3's 0.23 s and the frame on which the cut falls): its `action_start` and `action_end` in CS need no pair."
    /// A draw from its key at 1 s that Escape cuts at 1.2 s or at 1.233 s (the first frame after a key 0.228 s after
    /// the draw's), or a sit closes at 1.2 s, leaves only the step's own event to compare; cut at 1.3 s, past 0.25 s,
    /// its start and end are extra, and so are those of a start that is no draw cut at 1.2 s.
    #[test]
    fn tst_051a_q_2561_a_bow_s_draw_cut_before_it_shows_needs_no_pair() {
        let steps = [1.0, 1.2];
        let escape = |start: Event, end: f64| {
            compare(
                &[
                    start,
                    Event::new(end, "action_end").with_until(end + 0.1),
                    Event::new(1.2, "target_cleared").with_step(1),
                ],
                &[run(vec![Event::new(1.25, "target_cleared").with_step(1)])],
                [0.0, 10.0],
                &steps,
            )
        };
        let draw = || Event::new(1.0, "action_start").with_step(0).drawn();
        for end in [1.2, 1.233] {
            let result = escape(draw(), end);
            assert_eq!(result.status, Status::Pass, "{end} {result:?}");
            assert_eq!(result.compared, 1);
        }
        for (start, end) in [(draw(), 1.3), (Event::new(1.0, "action_start").with_step(0), 1.2)] {
            let result = escape(start, end);
            assert_eq!(result.status, Status::Fail, "{end}");
            assert_eq!(
                kinds_of(&result),
                [("extra", "action_start"), ("extra", "action_end")],
                "{result:?}"
            );
        }
        let sat = compare(
            &[draw(), Event::new(1.2, "sit_start").with_step(1)],
            &[run(vec![Event::new(1.22, "sit_start").with_step(1)])],
            [0.0, 10.0],
            &steps,
        );
        assert_eq!(sat.status, Status::Pass, "{sat:?}");
    }

    /// TST-051 (Q-2562): CS's line of two swings of clips `a` and `b` whose hits come at `hits`.
    fn swings_hitting(hits: [f64; 2]) -> Vec<Event> {
        vec![
            Event::new(1.0, "attack_on").with_step(0),
            Event::new(1.0, "action_start").with_step(0).with_clip("a"),
            Event::new(hits[0], "damage"),
            Event::new(1.9, "action_end").with_until(2.0),
            Event::new(2.3, "action_start").with_clip("b"),
            Event::new(hits[1], "damage"),
            Event::new(3.2, "action_end").with_until(3.3),
        ]
    }

    /// TST-051 (Q-2562): "Where no take names its clips and the row fails, the runner plays it again with each order
    /// of the weapon's swing clips for the row's swings". A row whose two swings hit 0.2 s early against takes that
    /// name no clip asks for the four orders of `a` and `b`. A row whose window starts after the first swing varies
    /// its second only and keeps the clip the play drew for the first. A row that passes, one whose take names its
    /// clips, and one whose swings name no clip ask for none.
    #[test]
    fn tst_051_q_2562_a_failing_row_whose_takes_name_no_clip_asks_for_each_order() {
        let unread = || two_swings_take(None, None);
        let early = swings_hitting([1.2, 2.5]);
        let result = outcome(&early, &[unread(), unread()]);
        assert_eq!(result.status, Status::Fail, "{result:?}");
        assert_eq!(result.replay, None);
        let orders = result.orders.unwrap();
        assert_eq!(orders, ClipOrders::new(Vec::new(), 2));
        assert_eq!((orders.swings, orders.all, orders.orders.len()), (2, 4, 4));
        let late = compare(&early, &[unread()], [2.2, 10.0], &STEPS);
        assert_eq!(late.status, Status::Fail, "{late:?}");
        let orders = late.orders.unwrap();
        assert_eq!(
            (orders.before.as_slice(), orders.swings),
            (["a".to_owned()].as_slice(), 1)
        );
        assert_eq!(orders.queue(&orders.orders[1]), ["a", "b"]);
        let on_time = outcome(&swings_hitting([1.4, 2.7]), &[unread()]);
        assert_eq!((on_time.status, on_time.orders), (Status::Pass, None));
        let named = outcome(&early, &[two_swings_take(Some("a"), Some("b"))]);
        assert_eq!(
            (named.status, named.replay, named.orders),
            (Status::Fail, None, None)
        );
        let mut no_clip = early.clone();
        for event in &mut no_clip {
            event.clip = None;
        }
        let result = outcome(&no_clip, &[unread()]);
        assert_eq!((result.status, result.orders), (Status::Fail, None));
    }

    /// TST-051 (Q-2562): "at most 16 plays". The orders are counted in base 2, the row's first swing changing fastest:
    /// two swings give all four; five give 32, of which the first 16 are played, every order of the first four swings
    /// with the fifth keeping `a`; a play fixes the clips drawn before the row's first.
    #[test]
    fn tst_051_q_2562_the_orders_of_the_clips_are_at_most_16_the_first_swing_changing_fastest() {
        let clips = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        let two = ClipOrders::new(Vec::new(), 2);
        assert_eq!(two.all, 4);
        assert_eq!(
            two.orders,
            [
                clips(&["a", "a"]),
                clips(&["b", "a"]),
                clips(&["a", "b"]),
                clips(&["b", "b"])
            ]
        );
        let five = ClipOrders::new(clips(&["b"]), 5);
        assert_eq!((five.all, five.orders.len()), (32, MAX_ORDERS));
        assert_eq!(five.orders[1], clips(&["b", "a", "a", "a", "a"]));
        assert_eq!(five.orders[15], clips(&["b", "b", "b", "b", "a"]));
        assert!(
            five.orders
                .iter()
                .all(|order| order.len() == 5 && order[4] == "a")
        );
        assert_eq!(five.orders.iter().collect::<BTreeSet<_>>().len(), MAX_ORDERS);
        assert_eq!(
            five.queue(&five.orders[1]),
            clips(&["b", "b", "a", "a", "a", "a"])
        );
        assert_eq!(ClipOrders::new(Vec::new(), 4).orders.len(), MAX_ORDERS);
        assert_eq!(ClipOrders::new(Vec::new(), 200).all, usize::MAX);
    }

    /// TST-051 (Q-2562): "a swing while moving has a single clip, the same for all weapons", so there is nothing to try
    /// for it. A row of two standing swings with one while moving between them gives the four orders of the two, not
    /// eight, each a clip for the two standing swings alone, as the replay hook gives the moving one none; the moving
    /// one is counted for the summary. Unmarked, the same line gives eight; a row whose only swing moves gives none;
    /// a moving swing before the row takes no place among the clips before it.
    #[test]
    fn tst_051_q_2562_a_swing_while_moving_takes_no_part_in_the_orders() {
        let line = |moving: bool| {
            let middle = Event::new(2.3, "action_start").with_clip("a");
            vec![
                Event::new(1.0, "action_start").with_step(0).with_clip("a"),
                Event::new(1.9, "action_end").with_until(2.0),
                if moving { middle.moving() } else { middle },
                Event::new(3.2, "action_end").with_until(3.3),
                Event::new(3.6, "action_start").with_clip("b"),
                Event::new(4.5, "action_end").with_until(4.6),
            ]
        };
        let clips = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        let orders = clip_orders(&line(true), [0.0, 10.0], &[[0.0, 10.0]], &STEPS).unwrap();
        assert_eq!(
            (orders.swings, orders.moving, orders.all, orders.orders.len()),
            (2, 1, 4, 4)
        );
        assert_eq!(orders.orders, ClipOrders::new(Vec::new(), 2).orders);
        assert_eq!(orders.queue(&orders.orders[1]), clips(&["b", "a"]));
        let unmarked = clip_orders(&line(false), [0.0, 10.0], &[[0.0, 10.0]], &STEPS).unwrap();
        assert_eq!((unmarked.swings, unmarked.moving, unmarked.all), (3, 0, 8));
        // Only the moving swing in the row's window: no order to try.
        assert_eq!(clip_orders(&line(true), [2.2, 3.4], &[[2.2, 3.4]], &STEPS), None);
        // Before the row, the moving swing takes no clip of the queue.
        let late = clip_orders(&line(true), [3.4, 10.0], &[[3.4, 10.0]], &STEPS).unwrap();
        assert_eq!(
            (late.before.as_slice(), late.swings, late.moving),
            (clips(&["a"]).as_slice(), 1, 0)
        );
    }
}
