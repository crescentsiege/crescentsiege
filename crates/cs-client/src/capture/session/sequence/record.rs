//! TST-050 (Q-2324): CS's event line, recorded each frame from the client's own state: the lines the HUD puts in
//! its message windows, the own figure's animation layers, the move marker and the target. No pixel is read.

use cs_formats::strings::format::{Formatter, Value};
use cs_profile::engine::{
    controls,
    hud::{self, HudString},
    skills_ui::SkillString,
};
use cs_world::entities::{EntityId, anim::Bindings};

use super::events::{Event, WITH_MESSAGE, canonical};
use crate::{front::FrontRuntime, world::pick::Selection};

/// An event's `step` is the `[[step]]` whose key went down at most this long before it (Q-2324).
pub const STEP_WINDOW: f64 = 0.15;

/// The own overlays that are swings, whose `action_start` names its clip.
const SWINGS: [&str; 3] = ["attack", "attack_moving", "shoot"];

/// The base actions of the stance: standing, at peace or in the battle stance.
const STANCE: [&str; 2] = ["idle", "stance_idle"];

/// The base action of a figure sitting: out of the stance, but no move.
const SITTING: &str = "sitting";

/// The overlays of sitting down and standing up, whose first frame is `sit_start` or `stand_start`.
const POSTURE: [(&str, &str); 2] = [("sit_down", "sit_start"), ("stand_up", "stand_start")];

/// One text row of a string a line is printed from, split at its placeholders. A string with line breaks prints a
/// row per line; its rows after the first (`row` > 0) continue the event the first row starts.
#[derive(Debug)]
struct Template {
    kind: &'static str,
    row: usize,
    pieces: Vec<String>,
    literal: usize,
}

impl Template {
    fn matches(&self, text: &str) -> bool {
        let Some((first, rest)) = self.pieces.split_first() else {
            return false;
        };
        let Some(mut text) = text.strip_prefix(first.as_str()) else {
            return false;
        };
        let Some((last, middle)) = rest.split_last() else {
            return text.is_empty();
        };
        for piece in middle {
            match text
                .find(piece.as_str())
                .and_then(|at| text.get(at + piece.len()..))
            {
                Some(rest) => text = rest,
                None => return false,
            }
        }
        text.ends_with(last.as_str())
    }
}

/// The kinds of the lines the client prints, by the strings it prints them from.
#[derive(Debug)]
struct LineKinds {
    templates: Vec<Template>,
}

/// The kinds of the HUD's own lines, by the string each is printed from; `hp_lost` is the character's damage lines
/// (HUD-022).
const HUD_LINES: [(&str, HudString); 8] = [
    ("damage", HudString::TargetDamaged),
    ("miss", HudString::Missed),
    ("cast_failed", HudString::CastFailed),
    ("mp_used", HudString::MpUsed),
    ("regen", HudString::HpGained),
    ("regen", HudString::MpGained),
    ("hp_lost", HudString::HpLost),
    ("hp_lost", HudString::HpLostFrom),
];

/// Stands for a placeholder's value when a string is split into its literal pieces.
const SLOT: &str = "\u{e000}";

impl LineKinds {
    fn new(front: &FrontRuntime) -> Self {
        let profile = &front.content.profile;
        let mut ids: Vec<(&'static str, String)> = Vec::new();
        for (kind, role) in [
            ("attack_on", "attack_start"),
            ("attack_off", "attack_stop"),
            ("attack_refused", "attack_unreachable"),
        ] {
            if let Some(message) = controls::message(profile, role) {
                ids.push((kind, message.text));
            }
        }
        for (kind, string) in HUD_LINES {
            ids.push((kind, string.id().to_owned()));
        }
        for set in hud::vitals_mp_sets(profile) {
            ids.push(("mp_used", set.used));
            ids.push(("regen", set.gained));
        }
        for &code in SkillString::ALL {
            let id = code.id();
            let kind = if code == SkillString::Using {
                "skill_used"
            } else if id.starts_with("skills.messages.interrupted_") {
                "cast_failed"
            } else if id.starts_with("skills.messages.") {
                "skill_refused"
            } else {
                continue;
            };
            ids.push((kind, id.to_owned()));
            if let Some(message) = code.message(profile) {
                ids.extend(message.string.map(|string| (kind, string)));
                ids.extend(message.by_class.into_iter().map(|row| (kind, row.string)));
            }
        }
        let language = front.options.language.as_str();
        let mut templates = Vec::new();
        for (kind, id) in ids {
            let resolved = front.content.strings.resolve(language, &id);
            let text = Formatter::new(resolved.language).format(&resolved.text, |_| Some(Value::Text(SLOT)));
            for (row, line) in text.lines().enumerate() {
                let pieces: Vec<String> = line.split(SLOT).map(str::to_owned).collect();
                let literal = pieces.iter().map(String::len).sum();
                if literal > 0 {
                    templates.push(Template {
                        kind,
                        row,
                        pieces,
                        literal,
                    });
                }
            }
        }
        Self { templates }
    }

    /// The kind of the line `text` as a string's first row: the matching one with the most literal text.
    fn kind(&self, text: &str) -> Option<&'static str> {
        self.templates
            .iter()
            .filter(|template| template.row == 0 && template.matches(text))
            .max_by_key(|template| template.literal)
            .map(|template| template.kind)
    }

    /// Whether `text` is a later row of a string of `kind`.
    fn continues(&self, kind: &str, text: &str) -> bool {
        self.templates
            .iter()
            .any(|template| template.row > 0 && template.kind == kind && template.matches(text))
    }
}

/// The lines of `current` added since `previous`: the HUD appends lines and drops the oldest of a full window, so
/// `current` is `previous` less some lines, then the new ones.
fn added<'a>(previous: &[String], current: &'a [String]) -> &'a [String] {
    // A prefix of `current` that is in `previous`, in order, is kept: the longest one is followed by the new lines.
    let kept = |end: usize| {
        let mut from = previous.iter();
        current
            .get(..end)
            .is_some_and(|kept| kept.iter().all(|line| from.any(|old| old == line)))
    };
    let end = (0..=current.len()).rev().find(|&end| kept(end)).unwrap_or(0);
    current.get(end..).unwrap_or_default()
}

/// One frame of the own figure: its base action and its overlay, the clip a swing overlay plays, and the overlay's
/// serial, which a new overlay changes.
#[derive(Clone, Copy, Debug, Default)]
struct Figure<'a> {
    base: Option<&'a str>,
    overlay: Option<&'a str>,
    clip: Option<&'a str>,
    serial: Option<u64>,
}

impl Figure<'_> {
    /// In the stance: no overlay, and the base action standing (or none).
    fn stance(&self) -> bool {
        self.overlay.is_none() && self.base.is_none_or(|base| STANCE.contains(&base))
    }

    /// Moving: no overlay, and the base action a move (running, walking, stepping back).
    fn moving(&self) -> bool {
        self.overlay.is_none()
            && self
                .base
                .is_some_and(|base| !STANCE.contains(&base) && base != SITTING)
    }

    /// An overlay plays over legs that stand.
    fn standing_overlay(&self) -> bool {
        self.overlay.is_some() && self.base.is_none_or(|base| STANCE.contains(&base))
    }

    /// The serial of a swing overlay playing over legs that stand.
    fn standing_swing(&self) -> Option<u64> {
        self.overlay
            .filter(|overlay| SWINGS.contains(overlay) && self.standing_overlay())
            .and(self.serial)
    }
}

/// The own figure's actions: out of the stance from an overlay's start, or a move's first step, until the frame it
/// stands in the stance with no overlay. Two actions with no stance frame between them are one, except that in the
/// click-to-move reading a run's arrival ends its action and the swing that follows starts another; read from the
/// whole figure (the follow view's files), the run and that swing are one action. TST-051A item 7 (Q-2369): a standing
/// swing that follows another on the frame it ends (a new overlay serial), a bow's shot included, is a join: the last
/// swing's end and the next one's start on that frame, both marked `join`.
#[derive(Debug, Default)]
struct Actions {
    whole_figure: bool,
    acting: bool,
    moving: bool,
    overlay: Option<String>,
    /// The serial of the standing swing of the last frame.
    swing: Option<u64>,
}

impl Actions {
    fn observe(&mut self, t: f64, figure: Figure<'_>) -> Vec<Event> {
        let mut events = Vec::new();
        let start = |events: &mut Vec<Event>| {
            let event = Event::new(t, "action_start");
            events.push(match figure.clip {
                Some(clip) => event.with_clip(clip),
                None => event,
            });
        };
        let stance = figure.stance();
        if !self.acting && !stance {
            start(&mut events);
        } else if self.acting && stance {
            events.push(Event::new(t, "action_end"));
        } else if self.acting && !self.whole_figure && self.moving && figure.standing_overlay() {
            events.push(Event::new(t, "action_end"));
            start(&mut events);
        } else if let (Some(last), Some(next)) = (self.swing, figure.standing_swing())
            && last != next
        {
            events.push(Event::new(t, "action_end").joined());
            start(&mut events);
            if let Some(event) = events.last_mut() {
                event.join = true;
            }
        }
        self.swing = figure.standing_swing();
        if figure.overlay != self.overlay.as_deref() {
            events.extend(
                POSTURE
                    .iter()
                    .filter(|(overlay, _)| figure.overlay == Some(*overlay))
                    .map(|(_, kind)| Event::new(t, kind)),
            );
            self.overlay = figure.overlay.map(str::to_owned);
        }
        self.acting = !stance;
        self.moving = figure.moving();
        events
    }
}

/// The frames an end waits for its blend to start: the figure's controller may take the end a frame after its layers.
const BLEND_WAIT: u32 = 2;

/// TST-051A (Q-2346, ANI-004): the far end of an `action_end`'s span. From the end's frame on, while the own figure's
/// main controller blends into the clip that follows (the stance, or a new action), the end of that blend is the
/// span's end: the clip's frame does not advance while it blends, so the clip that follows shows from then on.
#[derive(Debug, Default)]
struct Ends {
    /// The end still open: its index in the line, whether its blend was seen, and the frames looked at since it.
    open: Option<(usize, bool, u32)>,
    /// The `t` of the open end's frame.
    at: f64,
}

impl Ends {
    fn open(&mut self, index: usize, t: f64) {
        self.open = Some((index, false, 0));
        self.at = t;
    }

    /// A new action starts at `t`: an end of an earlier frame closes, as the blends from now on are the new action's.
    /// An end cut on the same frame keeps its blend, which is into the new action's clip.
    fn start(&mut self, t: f64) {
        if t > self.at + 1e-9 {
            self.open = None;
        }
    }

    /// The frame at `t` blends for `left` more seconds, or blends no more (`None`): the open end's index and the end
    /// of its span so far, while one is open.
    fn frame(&mut self, t: f64, left: Option<f64>) -> Option<(usize, f64)> {
        let (index, seen, frames) = self.open?;
        match left.filter(|left| *left > 0.0) {
            Some(left) => {
                self.open = Some((index, true, frames.saturating_add(1)));
                Some((index, t + left))
            }
            None => {
                let frames = frames.saturating_add(1);
                self.open = (!seen && frames < BLEND_WAIT).then_some((index, false, frames));
                None
            }
        }
    }
}

/// Records the event line of one played sequence.
#[derive(Debug)]
pub struct EventRecorder {
    kinds: LineKinds,
    lines: Vec<String>,
    actions: Actions,
    presses: Vec<(usize, f64)>,
    bindings: Bindings,
    marker: Option<u32>,
    target: Option<EntityId>,
    refusals: usize,
    ends: Ends,
    events: Vec<Event>,
    hotkeys: HotkeyTrace,
}

/// TST-050 (a sequence's notes): the hotkey bar and the start's hotkey skills at t = 0, and each traced `hotkey:N`
/// line with its frame's `t`.
#[derive(Debug, Default)]
struct HotkeyTrace {
    skills: Vec<u32>,
    at_start: Option<Vec<String>>,
    lines: Vec<(f64, String)>,
}

/// TST-050: the notes of the traced hotkey `lines` (each with its frame's `t`): one per step of `steps` (index, `t`
/// and what it pressed) that has lines, and one for lines before any step. A press its binding routed that no
/// handler then saw says so.
fn hotkey_notes(steps: &[(usize, f64, String)], lines: &[(f64, String)]) -> Vec<String> {
    let mut by_step: Vec<(Option<usize>, Vec<&str>)> = Vec::new();
    for (t, line) in lines {
        let step = steps.iter().rposition(|(_, at, _)| *at <= *t + 1e-9);
        match by_step.last_mut() {
            Some((last, lines)) if *last == step => lines.push(line.as_str()),
            _ => by_step.push((step, vec![line.as_str()])),
        }
    }
    by_step
        .into_iter()
        .map(|(step, mut lines)| {
            let routed_only: Vec<String> = lines
                .iter()
                .filter_map(|line| line.strip_suffix(": pressed"))
                .filter(|action| {
                    !lines
                        .iter()
                        .any(|line| line.starts_with(&format!("{action}: ")) && !line.ends_with(": pressed"))
                })
                .map(|action| format!("{action}: no hotkey handler saw it after its binding"))
                .collect();
            lines.retain(|line| !line.ends_with(": pressed"));
            let mut text: Vec<&str> = lines;
            text.extend(routed_only.iter().map(String::as_str));
            let what = text.join("; ");
            match step.and_then(|index| steps.get(index)) {
                Some((index, t, pressed)) => format!("step {index} (t = {t:.3} s, {pressed}): {what}"),
                None => format!("before any step: {what}"),
            }
        })
        .filter(|note| !note.ends_with(": "))
        .collect()
}

impl EventRecorder {
    /// A recorder for `front` as it stands now (its lines so far are not events); `presses` are the steps whose key or
    /// button goes down, by index, with their `t`.
    pub fn new(front: &FrontRuntime, presses: impl IntoIterator<Item = (usize, f64)>) -> Self {
        let mut presses: Vec<_> = presses.into_iter().collect();
        presses.sort_by(|a, b| a.1.total_cmp(&b.1));
        Self {
            kinds: LineKinds::new(front),
            lines: lines(front),
            actions: Actions::default(),
            presses,
            bindings: Bindings::new(Some(&front.content.profile), 0),
            marker: marker(front),
            target: target(front),
            refusals: front.world_unreachable_reports(),
            ends: Ends::default(),
            events: Vec::new(),
            hotkeys: HotkeyTrace::default(),
        }
    }

    /// TST-050: the start's hotkey skills, whose state the notes give at t = 0 ([`Self::hotkey_notes`]).
    pub fn hotkey_skills(mut self, skills: Vec<u32>) -> Self {
        self.hotkeys.skills = skills;
        self
    }

    /// TST-050: this frame's traced hotkey lines ([`FrontRuntime::take_hotkey_trace`]).
    pub fn hotkey_lines(&mut self, t: f64, lines: Vec<String>) {
        self.hotkeys.lines.extend(lines.into_iter().map(|line| (t, line)));
    }

    /// TST-050: the sequence's hotkey notes: the bar and the start's hotkey skills at t = 0, then what became of the
    /// hotkey presses of `steps` (index, `t` and what it pressed).
    pub fn hotkey_notes(&self, steps: &[(usize, f64, String)]) -> Vec<String> {
        let mut notes = self.hotkeys.at_start.clone().unwrap_or_default();
        notes.extend(hotkey_notes(steps, &self.hotkeys.lines));
        notes
    }

    /// Reads actions from the whole figure, as the follow view's files do: a run and the swing after it with no rest
    /// between are one action (TST-052).
    pub fn whole_figure(mut self, whole: bool) -> Self {
        self.actions.whole_figure = whole;
        self
    }

    /// The step whose key went down at most [`STEP_WINDOW`] before `t`.
    fn step(&self, t: f64) -> Option<usize> {
        self.presses
            .iter()
            .rev()
            .find(|(_, at)| *at <= t + 1e-9 && t - at <= STEP_WINDOW + 1e-9)
            .map(|&(step, _)| step)
    }

    /// Records the frame at `t`: the lines added since the last frame, the own figure leaving or reaching the stance,
    /// the move marker showing or going and the target going. `drawn` is the own character's drawn main and
    /// upper-body clip, which names a swing's clip.
    pub fn observe(&mut self, front: &FrontRuntime, t: f64, drawn: Option<(usize, Option<usize>)>) {
        if self.hotkeys.at_start.is_none() && t >= -1e-9 {
            self.hotkeys.at_start = Some(front.hotkey_report(&self.hotkeys.skills));
        }
        let current = lines(front);
        let first = self.events.len();
        // The frame's last line event, which a string's later rows continue.
        let mut open: Option<usize> = None;
        for line in added(&self.lines, &current) {
            if let Some(index) = open
                && let Some(event) = self.events.get_mut(index)
                && self.kinds.continues(&event.kind, line)
            {
                if let Some(message) = &mut event.message {
                    message.push('\n');
                    message.push_str(line);
                }
                continue;
            }
            open = None;
            if let Some(kind) = self.kinds.kind(line) {
                let event = Event::new(t, kind);
                open = Some(self.events.len());
                self.push(if WITH_MESSAGE.contains(&kind) {
                    event.with_message(line)
                } else {
                    event
                });
            }
        }
        self.lines = current;
        // INP-063: a report that the target cannot be reached is a refusal even when the profile prints no line.
        let refusals = front.world_unreachable_reports();
        let printed = self
            .events
            .get(first..)
            .is_some_and(|events| events.iter().any(|event| event.kind == "attack_refused"));
        if refusals > self.refusals && !printed {
            self.push(Event::new(t, "attack_refused").with_message(""));
        }
        self.refusals = refusals;
        let shown = marker(front);
        if shown != self.marker {
            if shown.is_some() {
                self.push(Event::new(t, "marker_on"));
            } else {
                self.push(Event::new(t, "marker_off"));
            }
            self.marker = shown;
        }
        // The target bar goes, or the selection moves to another entity (a click on a second monster).
        let target = target(front);
        match (self.target, target) {
            (Some(_), None) => self.push(Event::new(t, "target_cleared")),
            (Some(old), Some(new)) if old != new => self.push(Event::new(t, "target_changed")),
            _ => {}
        }
        self.target = target;
        let Some(own) = front.world_entities().and_then(|store| store.own_entity()) else {
            return;
        };
        let (base, overlay) = own.animation_layers();
        let clip = overlay
            .filter(|(name, _)| SWINGS.contains(name))
            .and_then(|(name, upper)| {
                let (main, top) = drawn?;
                let clip = if upper { top? } else { main };
                let variants = self.bindings.authored_clips(own, name);
                match variants.iter().position(|&variant| variant == clip)? {
                    0 => Some("a"),
                    1 => Some("b"),
                    _ => None,
                }
            });
        let figure = Figure {
            base,
            overlay: overlay.map(|(name, _)| name),
            clip,
            serial: own.animation_overlay_serial(),
        };
        for event in self.actions.observe(t, figure) {
            match event.kind.as_str() {
                // TST-051A: the end's span starts at its own frame; `blend` reaches it to the blend's end.
                "action_end" => {
                    self.ends.open(self.events.len(), t);
                    self.push(event.with_until(t));
                }
                "action_start" => {
                    self.ends.start(t);
                    self.push(event);
                }
                _ => self.push(event),
            }
        }
    }

    /// TST-051A: the own figure's main controller at `t` blends into its clip for `left` more seconds (`None`: it does
    /// not blend). Called after [`Self::observe`] on each frame; it reaches the last `action_end`'s `until` to the
    /// blend's end.
    pub fn blend(&mut self, t: f64, left: Option<f64>) {
        if let Some((index, until)) = self.ends.frame(t, left)
            && let Some(event) = self.events.get_mut(index)
        {
            event.until = Some(event.until.map_or(until, |known| known.max(until)));
        }
    }

    fn push(&mut self, mut event: Event) {
        event.step = self.step(event.t);
        self.events.push(event);
    }

    /// The event line so far, a frame's events sorted by kind name.
    pub fn events(&self) -> Vec<Event> {
        let mut events = self.events.clone();
        canonical(&mut events, |event| event.kind.as_str());
        events
    }
}

/// The serial of the move marker on show (INP-081, INP-093): a new marker has a new serial.
fn marker(front: &FrontRuntime) -> Option<u32> {
    front
        .world_controls
        .as_ref()
        .and_then(|controls| controls.marker())
        .map(|marker| marker.serial)
}

/// The entity the target bar shows, if any.
fn target(front: &FrontRuntime) -> Option<EntityId> {
    match front.world_target()? {
        Selection::Entity(id) => Some(id),
        Selection::Object(_) => None,
    }
}

fn lines(front: &FrontRuntime) -> Vec<String> {
    front
        .hud()
        .map(|hud| hud.lines().iter().map(|line| line.text.clone()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{super::events::FRAME, *};

    fn texts(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    #[test]
    fn tst_050_new_lines_follow_the_kept_ones() {
        let previous = texts(&["a", "b", "c"]);
        assert_eq!(added(&previous, &texts(&["a", "b", "c", "d"])), texts(&["d"]));
        // A full window drops its oldest line as it takes a new one.
        assert_eq!(added(&previous, &texts(&["b", "c", "c"])), texts(&["c"]));
        assert_eq!(
            added(&previous, &texts(&["b", "c", "a", "x"])),
            texts(&["a", "x"])
        );
        assert!(added(&previous, &previous).is_empty());
        assert_eq!(added(&[], &texts(&["a"])), texts(&["a"]));
    }

    /// A frame's time, base action, overlay and swing clip.
    type Frame<'a> = (f64, Option<&'a str>, Option<&'a str>, Option<&'a str>);

    fn play(actions: &mut Actions, frames: &[Frame<'_>]) -> Vec<Event> {
        frames
            .iter()
            .flat_map(|&(t, base, overlay, clip)| {
                actions.observe(
                    t,
                    Figure {
                        base,
                        overlay,
                        clip,
                        serial: overlay.map(|_| 1),
                    },
                )
            })
            .collect()
    }

    /// A frame's time, base action, overlay, swing clip and overlay serial.
    type Serial<'a> = (
        f64,
        Option<&'a str>,
        Option<&'a str>,
        Option<&'a str>,
        Option<u64>,
    );

    fn play_serials(actions: &mut Actions, frames: &[Serial<'_>]) -> Vec<Event> {
        frames
            .iter()
            .flat_map(|&(t, base, overlay, clip, serial)| {
                actions.observe(
                    t,
                    Figure {
                        base,
                        overlay,
                        clip,
                        serial,
                    },
                )
            })
            .collect()
    }

    /// TST-051A item 7: a bow's shots that follow each other while standing join like swings; a shot that goes on
    /// (one serial) is no join.
    #[test]
    fn tst_051a_standing_shots_that_follow_each_other_are_joined() {
        let frames = [
            (0.0, Some("idle"), None, None, None),
            (0.1, Some("idle"), Some("shoot"), Some("a"), Some(7)),
            (0.2, Some("idle"), Some("shoot"), Some("a"), Some(7)),
            (0.3, Some("idle"), Some("shoot"), Some("a"), Some(8)),
            (0.4, Some("stance_idle"), None, None, None),
        ];
        assert_eq!(
            play_serials(&mut Actions::default(), &frames),
            [
                Event::new(0.1, "action_start").with_clip("a"),
                Event::new(0.3, "action_end").joined(),
                Event::new(0.3, "action_start").with_clip("a").joined(),
                Event::new(0.4, "action_end"),
            ]
        );
    }

    /// TST-051A item 7 (Q-2369): standing swings that follow each other with no stance frame between are joined: each
    /// join is the last swing's end and the next one's start on its frame, both marked. A run into a swing keeps its
    /// arrival's end and start, unmarked, and a swing that goes on (one serial) is no join.
    #[test]
    fn tst_051a_standing_swings_that_follow_each_other_are_joined() {
        let frames = [
            (0.0, Some("idle"), None, None, None),
            (0.1, Some("idle"), Some("attack"), Some("a"), Some(1)),
            (0.2, Some("idle"), Some("attack"), None, Some(1)),
            (0.3, Some("idle"), Some("attack"), Some("b"), Some(2)),
            (0.4, Some("idle"), Some("attack"), Some("b"), Some(2)),
            (0.5, Some("idle"), Some("attack"), Some("a"), Some(3)),
            (0.6, Some("stance_idle"), None, None, None),
        ];
        assert_eq!(
            play_serials(&mut Actions::default(), &frames),
            [
                Event::new(0.1, "action_start").with_clip("a"),
                Event::new(0.3, "action_end").joined(),
                Event::new(0.3, "action_start").with_clip("b").joined(),
                Event::new(0.5, "action_end").joined(),
                Event::new(0.5, "action_start").with_clip("a").joined(),
                Event::new(0.6, "action_end"),
            ]
        );
        let frames = [
            (0.0, Some("run"), None, None, None),
            (0.1, Some("idle"), Some("attack"), Some("a"), Some(4)),
            (0.2, Some("idle"), Some("attack"), Some("a"), Some(4)),
            (0.3, Some("stance_idle"), None, None, None),
        ];
        assert_eq!(
            play_serials(&mut Actions::default(), &frames),
            [
                Event::new(0.0, "action_start"),
                Event::new(0.1, "action_end"),
                Event::new(0.1, "action_start").with_clip("a"),
                Event::new(0.3, "action_end"),
            ]
        );
    }

    #[test]
    fn tst_050_back_to_back_actions_are_one_start_and_one_end() {
        let frames = [
            (0.0, Some("idle"), None, None),
            (0.1, Some("idle"), Some("attack"), Some("a")),
            (0.2, Some("idle"), Some("attack"), None),
            // A skill's action straight after the swing, with no stance frame between them (swings that follow each
            // other are joined: TST-051A item 7).
            (0.3, Some("idle"), Some("skill"), None),
            (0.4, Some("stance_idle"), None, None),
            (0.5, Some("stance_idle"), None, None),
            // A step back and its return to the stance.
            (0.6, Some("back"), None, None),
            (0.7, Some("idle"), None, None),
        ];
        assert_eq!(
            play(&mut Actions::default(), &frames),
            [
                Event::new(0.1, "action_start").with_clip("a"),
                Event::new(0.4, "action_end"),
                Event::new(0.6, "action_start"),
                Event::new(0.7, "action_end"),
            ]
        );
    }

    /// TST-050: the hotkey notes give each pressing step's traced lines, a press its binding routed and no handler
    /// saw too, and lines before any step on their own.
    #[test]
    fn tst_050_hotkey_notes_say_what_became_of_each_press() {
        let steps = [(0, 1.5, "key \"1\"".to_owned()), (2, 3.0, "key \"2\"".to_owned())];
        let lines = [
            (0.0, "hotkey:3: taken by the trade window's routes".to_owned()),
            (1.5, "hotkey:1: pressed".to_owned()),
            (
                1.5,
                "hotkey:1: page 1 slot 1 skill 105510: to the skill checks".to_owned(),
            ),
            (1.5, "skill 105510: refused: known".to_owned()),
            (3.0, "hotkey:2: pressed".to_owned()),
        ];
        assert_eq!(
            hotkey_notes(&steps, &lines),
            [
                "before any step: hotkey:3: taken by the trade window's routes",
                "step 0 (t = 1.500 s, key \"1\"): hotkey:1: page 1 slot 1 skill 105510: to the skill checks; skill \
                 105510: refused: known",
                "step 2 (t = 3.000 s, key \"2\"): hotkey:2: no hotkey handler saw it after its binding",
            ]
        );
    }

    /// Q-2352 (TST-050): the flinch (the hit reaction's overlay) is an action like any other, and a skill whose
    /// overlay follows it with no stance frame between them is the same action, which starts with the flinch.
    #[test]
    fn tst_050_a_skill_straight_out_of_a_flinch_is_one_action_with_it() {
        let frames = [
            (0.0, Some("stance_idle"), None, None),
            (0.1, Some("stance_idle"), Some("hit"), None),
            (0.2, Some("stance_idle"), Some("hit"), None),
            (0.3, Some("stance_idle"), Some("skill_strike"), None),
            (0.4, Some("stance_idle"), Some("skill_strike"), None),
            (0.5, Some("stance_idle"), None, None),
            // A flinch alone, then a skill after a stance frame: two actions.
            (0.6, Some("stance_idle"), Some("hit"), None),
            (0.7, Some("stance_idle"), None, None),
            (0.8, Some("stance_idle"), Some("skill_strike"), None),
            (0.9, Some("stance_idle"), None, None),
        ];
        assert_eq!(
            play(&mut Actions::default(), &frames),
            [
                Event::new(0.1, "action_start"),
                Event::new(0.5, "action_end"),
                Event::new(0.6, "action_start"),
                Event::new(0.7, "action_end"),
                Event::new(0.8, "action_start"),
                Event::new(0.9, "action_end"),
            ]
        );
    }

    /// TST-051 (HUD-022): `hp_lost` is read from the character's own damage lines, the profile's
    /// `hud.vitals.hp_lost` and `hud.vitals.hp_lost_from` strings the message window prints, not from the HP bar.
    #[test]
    fn tst_051_hp_lost_comes_from_the_hud_022_damage_lines() {
        assert_eq!(
            [HudString::HpLost.id(), HudString::HpLostFrom.id()],
            ["hud.vitals.hp_lost", "hud.vitals.hp_lost_from"]
        );
        let lost: Vec<_> = HUD_LINES
            .iter()
            .filter(|(kind, _)| *kind == "hp_lost")
            .map(|(_, string)| *string)
            .collect();
        assert_eq!(lost, [HudString::HpLost, HudString::HpLostFrom]);
        let template = |kind, pieces: &[&str]| Template {
            kind,
            row: 0,
            pieces: texts(pieces),
            literal: pieces.iter().map(|piece| piece.len()).sum(),
        };
        let kinds = LineKinds {
            templates: vec![
                template("hp_lost", &["", " HP Damage"]),
                template("hp_lost", &["", " deals ", " HP Damage"]),
                template("regen", &["", " HP Recovered"]),
            ],
        };
        assert_eq!(kinds.kind("5 HP Damage"), Some("hp_lost"));
        assert_eq!(kinds.kind("Wolf deals 5 HP Damage"), Some("hp_lost"));
        assert_eq!(kinds.kind("5 HP Recovered"), Some("regen"));
    }

    #[test]
    fn tst_050_a_run_s_arrival_ends_its_action_unless_read_from_the_whole_figure() {
        let frames = [
            (0.0, Some("idle"), None, None),
            (0.1, Some("run"), None, None),
            (0.5, Some("run"), None, None),
            // The run arrives and the swing starts with no rest between.
            (0.6, Some("stance_idle"), Some("attack"), Some("b")),
            (1.0, Some("stance_idle"), None, None),
        ];
        assert_eq!(
            play(&mut Actions::default(), &frames),
            [
                Event::new(0.1, "action_start"),
                Event::new(0.6, "action_end"),
                Event::new(0.6, "action_start").with_clip("b"),
                Event::new(1.0, "action_end"),
            ]
        );
        let mut whole = Actions {
            whole_figure: true,
            ..Actions::default()
        };
        assert_eq!(
            play(&mut whole, &frames),
            [Event::new(0.1, "action_start"), Event::new(1.0, "action_end")]
        );
    }

    /// TST-051A (ANI-004): an `action_end`'s span reaches to the end of the main controller's blend into the clip
    /// that follows (the stance, or an action started on the end's frame), seen in the frames from the end on; an end
    /// whose blend does not start within two frames is a point, and a closed end takes no later blend.
    #[test]
    fn tst_051a_an_end_s_span_reaches_to_the_end_of_its_blend() {
        let near = |got: Option<(usize, f64)>, index: usize, until: f64| {
            got.is_some_and(|(at, end)| at == index && (end - until).abs() < 1e-9)
        };
        let mut ends = Ends::default();
        assert_eq!(ends.frame(1.0, Some(0.2)), None, "no end is open");
        ends.open(3, 1.5);
        // The controller takes the end a frame after the layers, then blends 0.2 s into the stance.
        assert_eq!(ends.frame(1.5, None), None);
        let blending = 1.5 + FRAME;
        assert!(near(ends.frame(blending, Some(0.2)), 3, blending + 0.2));
        assert!(near(
            ends.frame(blending + FRAME, Some(0.2 - FRAME)),
            3,
            blending + 0.2
        ));
        // The blend has ended: the end closes, and a later blend is another clip's.
        assert_eq!(ends.frame(blending + 2.0 * FRAME, None), None);
        assert_eq!(ends.frame(blending + 3.0 * FRAME, Some(0.3)), None);
        // An end with no blend within two frames stays a point.
        ends.open(5, 2.0);
        assert_eq!(ends.frame(2.0, None), None);
        assert_eq!(ends.frame(2.0 + FRAME, None), None);
        assert_eq!(ends.frame(2.0 + 2.0 * FRAME, Some(0.2)), None);
        // An action cut by a new one on its end's frame blends into the new clip; a new action on a later frame
        // closes the end at once.
        ends.open(7, 3.0);
        ends.start(3.0);
        assert!(near(ends.frame(3.0, Some(0.15)), 7, 3.15));
        ends.start(3.0 + FRAME);
        assert_eq!(ends.frame(3.0 + FRAME, Some(0.2)), None);
    }

    #[test]
    fn tst_050_sitting_down_and_standing_up_start_on_their_overlay_s_first_frame() {
        let frames = [
            (0.0, Some("idle"), None, None),
            (0.1, Some("idle"), Some("sit_down"), None),
            (0.2, Some("idle"), Some("sit_down"), None),
            (0.3, Some("sitting"), None, None),
            (0.9, Some("sitting"), Some("stand_up"), None),
            (1.0, Some("idle"), Some("stand_up"), None),
            (1.1, Some("idle"), None, None),
        ];
        let events = play(&mut Actions::default(), &frames);
        let kinds: Vec<_> = events
            .iter()
            .map(|event| (event.t, event.kind.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                (0.1, "action_start"),
                (0.1, "sit_start"),
                (0.9, "stand_start"),
                (1.1, "action_end")
            ]
        );
    }

    #[test]
    fn tst_050_a_line_takes_the_kind_of_its_most_specific_string() {
        let template = |kind, pieces: &[&str]| Template {
            kind,
            row: 0,
            pieces: texts(pieces),
            literal: pieces.iter().map(|piece| piece.len()).sum(),
        };
        let kinds = LineKinds {
            templates: vec![
                template("skill_used", &["", " used"]),
                template("skill_refused", &["", " used too soon"]),
                template("damage", &["", " takes ", " damage"]),
            ],
        };
        assert_eq!(kinds.kind("Slash used"), Some("skill_used"));
        assert_eq!(kinds.kind("Slash used too soon"), Some("skill_refused"));
        assert_eq!(kinds.kind("Wolf takes 12 damage"), Some("damage"));
        assert_eq!(kinds.kind("Wolf takes damage soon"), None);
        // A later row of a two-row string continues its event and starts none.
        let kinds = LineKinds {
            templates: vec![
                template("attack_refused", &["Too far"]),
                Template {
                    row: 1,
                    ..template("attack_refused", &["Move closer to ", ""])
                },
            ],
        };
        assert_eq!(kinds.kind("Too far"), Some("attack_refused"));
        assert_eq!(kinds.kind("Move closer to Wolf"), None);
        assert!(kinds.continues("attack_refused", "Move closer to Wolf"));
        assert!(!kinds.continues("skill_refused", "Move closer to Wolf"));
    }
}
