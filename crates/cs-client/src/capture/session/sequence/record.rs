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
use crate::{
    front::FrontRuntime,
    hud::OwnBlow,
    net::SEQUENCE_TRACE,
    world::{controls::ShownMarker, pick::Selection},
};

/// An event's `step` is the `[[step]]` whose key went down at most this long before it (Q-2324).
pub const STEP_WINDOW: f64 = 0.15;

/// The own overlays that are swings, whose `action_start` names its clip.
const SWINGS: [&str; 3] = ["attack", MOVING_SWING, "shoot"];

/// TST-051 (Q-2562): the own swing while moving, whose one clip is the same for every weapon (`moving_swing`).
const MOVING_SWING: &str = "attack_moving";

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

/// TST-051A item 4 (Q-2386, Q-2364): an own blow is a `miss` event when it did nothing (a `miss` result, or a blow
/// meant to take hp that took none: an `AttackResult` with damage 0, an entry of a skill whose effects take hp that
/// lost no hp; a status that took hold is none) and the HUD printed no line for it. A printed line is already its
/// event (a `hud.combat.missed` line a `miss`, a damage line a `damage`, one kind in the comparison), so no blow is
/// two events.
fn blow_miss(blow: &OwnBlow) -> bool {
    !blow.printed && (blow.missed || (blow.damaging && blow.lost == 0))
}

/// Stands for a placeholder's value when a string is split into its literal pieces.
const SLOT: &str = "\u{e000}";

impl LineKinds {
    fn new(front: &FrontRuntime) -> Self {
        Self::from_strings(
            Self::ids(&front.content.profile),
            &front.content.strings,
            &front.options.language,
        )
    }

    /// Each string the client prints a line from, with the line's kind, in the order [Self::kind] breaks ties by:
    /// the attack lines, the HUD's own lines (`cast_failed` among them), the vitals sets, then the skill strings.
    fn ids(profile: &cs_profile::Profile) -> Vec<(&'static str, String)> {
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
        ids
    }

    /// The templates of `ids`' strings in `language`, one per row, in the order of `ids`.
    fn from_strings(
        ids: Vec<(&'static str, String)>,
        strings: &cs_formats::strings::Catalog,
        language: &str,
    ) -> Self {
        let mut templates = Vec::new();
        for (kind, id) in ids {
            let resolved = strings.resolve(language, &id);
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
    ///
    /// TST-051A item 4 (Q-2391, Q-2399): among matches with equally much literal text the earliest template wins, so
    /// the HUD's own lines, `cast_failed` among them, beat `skill_refused`: a cast's failure line ("Casting failed")
    /// has the same text as a refusal string, and is still the cast's failure.
    fn kind(&self, text: &str) -> Option<&'static str> {
        self.templates
            .iter()
            .filter(|template| template.row == 0 && template.matches(text))
            .rev()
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

/// One frame of the own figure: its base action and its overlay, the clip a swing overlay plays, the overlay's
/// serial, which a new overlay changes, and whether it leans into an obstacle.
#[derive(Clone, Copy, Debug, Default)]
struct Figure<'a> {
    base: Option<&'a str>,
    overlay: Option<&'a str>,
    clip: Option<&'a str>,
    serial: Option<u64>,
    /// INP-093 (Q-2330): a held key's command set the moving state this frame and its blocked start stopped it, so
    /// the standing base action, started last, shows the moving clip's first frame blended by a single frame: the
    /// picture is the lean, not the stance (TST-051A item 2).
    leaning: bool,
}

impl Figure<'_> {
    /// In the stance: no overlay, not leaning, and the base action standing (or none).
    fn stance(&self) -> bool {
        self.overlay.is_none() && !self.leaning && self.base.is_none_or(|base| STANCE.contains(&base))
    }

    /// Moving: no overlay, and the base action a move (running, walking, stepping back) or the lean into an obstacle,
    /// which shows a moving clip's first frame.
    fn moving(&self) -> bool {
        self.overlay.is_none()
            && (self.leaning
                || self
                    .base
                    .is_some_and(|base| !STANCE.contains(&base) && base != SITTING))
    }

    /// An overlay plays over legs that stand.
    fn standing_overlay(&self) -> bool {
        self.overlay.is_some() && self.base.is_none_or(|base| STANCE.contains(&base))
    }

    /// TST-051A item 8 (Q-2380): sitting down, sitting and standing up, which are no action.
    fn posture(&self) -> bool {
        match self.overlay {
            Some(overlay) => POSTURE.iter().any(|(posture, _)| *posture == overlay),
            None => self.base == Some(SITTING),
        }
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
/// swing's end and the next one's start on that frame, both marked `join`. TST-051A item 8 (Q-2380): sitting down,
/// sitting and standing up are no action: the sit closes an open action without an `action_end`, and none starts
/// until the stand-up has ended; `sit_start` and `stand_start` are still written.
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
            let event = match figure.clip {
                Some(clip) => event.with_clip(clip),
                None => event,
            };
            // TST-051 (Q-2562): a swing while moving has one clip, the same for every weapon.
            events.push(if figure.overlay == Some(MOVING_SWING) {
                event.moving()
            } else {
                event
            });
        };
        let stance = figure.stance();
        let posture = figure.posture();
        if posture {
            // Q-2380: the sit closes an open action, with no `action_end`; nothing starts while it lasts.
        } else if !self.acting && !stance {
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
        self.swing = figure.standing_swing().filter(|_| !posture);
        if figure.overlay != self.overlay.as_deref() {
            events.extend(
                POSTURE
                    .iter()
                    .filter(|(overlay, _)| figure.overlay == Some(*overlay))
                    .map(|(_, kind)| Event::new(t, kind)),
            );
            self.overlay = figure.overlay.map(str::to_owned);
        }
        self.acting = !stance && !posture;
        self.moving = figure.moving() && !posture;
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
    marker: Option<ShownMarker>,
    target: Option<EntityId>,
    refusals: usize,
    ends: Ends,
    events: Vec<Event>,
    hotkeys: HotkeyTrace,
    /// TST-050 (sequence trace): the own swing's last traced state ([`trace_swing`]).
    swing: Option<String>,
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
            swing: None,
        }
    }

    /// TST-050: the start's hotkey skills, whose state the notes give at t = 0 ([`Self::hotkey_notes`]).
    pub fn hotkey_skills(mut self, skills: Vec<u32>) -> Self {
        self.hotkeys.skills = skills;
        self
    }

    /// TST-050: this frame's traced hotkey lines ([`FrontRuntime::take_hotkey_trace`]).
    pub fn hotkey_lines(&mut self, t: f64, lines: Vec<String>) {
        // TST-050: when the hotkey handler took each own key, on the sequence's clock.
        for line in &lines {
            tracing::debug!(target: SEQUENCE_TRACE, "sequence {t:.4} s: {line}");
        }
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
        let first = self.events.len();
        self.read_lines(t, lines(front));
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
        if let Some(kind) = marker_event(self.marker, shown, front.front_time().now) {
            self.push(Event::new(t, kind));
        }
        self.marker = shown;
        // The target bar goes, or the selection moves to another entity (a click on a second monster).
        let target = target(front);
        match (self.target, target) {
            (Some(_), None) => self.push(Event::new(t, "target_cleared")),
            (Some(old), Some(new)) if old != new => self.push(Event::new(t, "target_changed")),
            _ => {}
        }
        self.target = target;
        trace_swing(&mut self.swing, front, t);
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
            leaning: leaning(front),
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
                    // TST-051A item 3 (Q-2383): a bow's shot by a skill's key begins nearly still for longer.
                    self.push(if bow_draw(front, figure.serial) {
                        event.drawn()
                    } else {
                        event
                    });
                }
                _ => self.push(event),
            }
        }
    }

    /// The lines of the HUD's message windows at `t`, `current`: each one added since the last frame whose string has
    /// a kind is an event, and a later row of its string continues it.
    fn read_lines(&mut self, t: f64, current: Vec<String>) {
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
    }

    /// TST-051A item 4 (Q-2386): the own blows the HUD took on the frame at `t` ([`FrontRuntime::take_own_blows`]),
    /// after [`Self::observe`]: each that did nothing and printed no line ([`blow_miss`]) is a `miss` at `t`, the
    /// frame a hit's line shows on (the result's arrival for a strike; for a cast's entry its landing, or the result's
    /// arrival when the damage lines come from `TargetHp`, Q-2569, [`crate::hud::Hud::skill_blows_arrived`]). Item 12
    /// (Q-2554): the `miss` of an entry that answers a `ProjectileHit` is marked `projectile`.
    pub fn own_blows(&mut self, t: f64, blows: &[OwnBlow]) {
        for blow in blows.iter().filter(|blow| blow_miss(blow)) {
            let miss = Event::new(t, "miss");
            self.push(if blow.projectile {
                miss.projectile_hit()
            } else {
                miss
            });
        }
    }

    /// TST-051A item 10 (Q-2540): the frame at `t`'s own blows ([`FrontRuntime::take_own_blows`]) and the entity of
    /// each damage line the HUD printed for it, in print order ([`FrontRuntime::take_damage_lines`]), after
    /// [`Self::observe`]: each `damage` of the frame whose line is for an entity a periodic tick of an own effect over
    /// time took hp from (a later `SkillEffect` of a landed cast, SKC-054) is marked `periodic`, one per tick. A
    /// landing's or a strike's `damage` is not. When the frame's `damage` events are not its damage lines one for one
    /// (a line held back for a window not yet built), none is marked.
    pub fn periodic_ticks(&mut self, t: f64, blows: &[OwnBlow], damage_lines: &[EntityId]) {
        let ticked = blows
            .iter()
            .filter(|blow| blow.periodic && blow.lost > 0)
            .map(|blow| blow.target)
            .collect();
        self.mark_damage(t, ticked, damage_lines, "a periodic tick", |event| {
            event.periodic = true
        });
    }

    /// TST-051A item 12 (Q-2554): as [`Self::periodic_ticks`], each `damage` of the frame at `t` whose line is for an
    /// entity an own cast's entry that answers a `ProjectileHit` took hp from is marked `projectile`, one per entry,
    /// and none when the frame's `damage` events are not its damage lines one for one. Such an entry's unprinted
    /// `miss` is marked by [`Self::own_blows`]; a printed `missed` line, which names no entity here, is not. The
    /// frame's `mp_used`, the mana line that comes with the answer (Q-2554), is marked when one of the frame's blows
    /// is such an entry.
    pub fn projectile_hits(&mut self, t: f64, blows: &[OwnBlow], damage_lines: &[EntityId]) {
        if blows.iter().any(|blow| blow.projectile) {
            for event in self
                .events
                .iter_mut()
                .filter(|event| event.kind == "mp_used" && event.t == t)
            {
                event.projectile = true;
                tracing::debug!(target: SEQUENCE_TRACE, "sequence {t:.4} s: the mp_used is a projectile's hit's");
            }
        }
        let hit = blows
            .iter()
            .filter(|blow| blow.projectile && blow.lost > 0)
            .map(|blow| blow.target)
            .collect();
        self.mark_damage(t, hit, damage_lines, "a projectile's hit", |event| {
            event.projectile = true
        });
    }

    /// The `damage` events of the frame at `t`, one for each of `damage_lines` (the entities of the frame's damage
    /// lines, in print order): one whose line is for an entity of `marked` is marked by `mark`, one per entry of
    /// `marked`. None is marked when the events are not the lines one for one.
    fn mark_damage(
        &mut self,
        t: f64,
        mut marked: Vec<EntityId>,
        damage_lines: &[EntityId],
        what: &str,
        mark: fn(&mut Event),
    ) {
        if marked.is_empty() {
            return;
        }
        let frame: Vec<usize> = self
            .events
            .iter()
            .enumerate()
            .filter(|(_, event)| event.kind == "damage" && event.t == t)
            .map(|(index, _)| index)
            .collect();
        if frame.len() != damage_lines.len() {
            tracing::debug!(
                target: SEQUENCE_TRACE,
                "sequence {t:.4} s: {} damage events for {} damage lines; none marked as {what}",
                frame.len(),
                damage_lines.len()
            );
            return;
        }
        for (index, target) in frame.into_iter().zip(damage_lines) {
            if let Some(at) = marked.iter().position(|known| known == target) {
                marked.remove(at);
                if let Some(event) = self.events.get_mut(index) {
                    mark(event);
                    tracing::debug!(
                        target: SEQUENCE_TRACE,
                        "sequence {t:.4} s: the damage on {target} is {what}"
                    );
                }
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
        trace_event(&event);
        self.events.push(event);
    }

    /// The event line so far, a frame's events sorted by kind name.
    pub fn events(&self) -> Vec<Event> {
        let mut events = self.events.clone();
        canonical(&mut events, |event| event.kind.as_str());
        events
    }
}

/// TST-051A item 3 (Q-2383): whether the own figure's overlay `serial`, on the frame an action starts, is a bow's shot by
/// a skill's key: a `skills.auto_attack` row matches the own player (SKS-039: the worn weapon's auto-attack is a chain
/// of shots, the bow's), and the overlay plays the action of an own cast the player asked for by its request, not one
/// of that chain's automatic casts.
fn bow_draw(front: &FrontRuntime, serial: Option<u64>) -> bool {
    let (Some(serial), Some(world)) = (serial, front.world_entities.as_ref()) else {
        return false;
    };
    crate::world::pick::auto_attack_row_matches(&front.content, &world.store)
        && world.skills.requested_own_action(world.store.own(), serial)
}

/// TST-050 (sequence trace, ENT-060, ENT-091): the own swing's state after the frame at `t`, one line on the frame
/// it changes (the own overlay's serial and flags, the chain, `armed`, `cut`, the interval and the last model
/// attach's `preserve`), so a swing that ends or starts again on a redress can be followed. Nothing is built while
/// the target is off.
fn trace_swing(last: &mut Option<String>, front: &FrontRuntime, t: f64) {
    if !tracing::enabled!(target: SEQUENCE_TRACE, tracing::Level::DEBUG) {
        return;
    }
    let now = front.front_time().now;
    let Some(line) = front
        .world_entities
        .as_ref()
        .and_then(|world| world.own_swing_trace(now))
    else {
        return;
    };
    if last.as_deref() != Some(line.as_str()) {
        tracing::debug!(target: SEQUENCE_TRACE, "sequence {t:.4} s: {line}");
        *last = Some(line);
    }
}

/// TST-050: the sequence trace's line for `event` as the recorder writes it, on the sequence's clock.
fn trace_event(event: &Event) {
    if tracing::enabled!(target: SEQUENCE_TRACE, tracing::Level::DEBUG) {
        tracing::debug!(
            target: SEQUENCE_TRACE,
            "sequence {:.4} s: event {} step {:?} clip {:?} draw {} message {:?}",
            event.t,
            event.kind,
            event.step,
            event.clip,
            event.draw,
            event.message,
        );
    }
}

/// The marker event of the frame at the client's time `now` whose move marker is `shown` after `last`: a new marker
/// (a new serial) is a `marker_on`, its going a `marker_off`. TST-051A item 8 (Q-2380): the renewal of INP-093, a new
/// marker in the same place as the last one on the frame the last one's time ended (the feet marker of steps still
/// blocked shown again at the feet), never left the picture: no event. A new destination clicked while a marker
/// shows is a new `marker_on`.
fn marker_event(last: Option<ShownMarker>, shown: Option<ShownMarker>, now: f64) -> Option<&'static str> {
    match (last, shown) {
        (None, Some(_)) => Some("marker_on"),
        (Some(_), None) => Some("marker_off"),
        (Some(last), Some(shown)) if last.serial != shown.serial => {
            let renewed = last.until.is_some_and(|until| now >= until) && last.position == shown.position;
            (!renewed).then_some("marker_on")
        }
        _ => None,
    }
}

/// The move marker on show (INP-081, INP-093): a new marker has a new serial.
fn marker(front: &FrontRuntime) -> Option<ShownMarker> {
    front
        .world_controls
        .as_ref()
        .and_then(|controls| controls.marker())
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

/// INP-093 (Q-2330): the own figure leans into an obstacle in this frame: the held key's blocked command passed
/// through a moving state.
fn leaning(front: &FrontRuntime) -> bool {
    front
        .world_controls
        .as_ref()
        .is_some_and(|controls| controls.passed_moving().is_some())
}

#[cfg(test)]
mod tests {
    use super::{super::events::FRAME, *};
    use crate::session::messages::{AttackOutcome, ServerMessage, SkillHit, SkillHitResult};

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
                        leaning: false,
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
                        leaning: false,
                    },
                )
            })
            .collect()
    }

    /// TST-051 (Q-2562): the start of a swing while moving (`attack_moving`) is marked `moving_swing`, as its one
    /// clip leaves a replay no order to try; a standing swing's start is not.
    #[test]
    fn tst_051_q_2562_a_swing_while_moving_is_marked_and_a_standing_one_is_not() {
        let moving = [
            (0.0, Some("idle"), None, None),
            (0.1, Some("run"), Some("attack_moving"), Some("a")),
            (0.5, Some("idle"), None, None),
        ];
        assert_eq!(
            play(&mut Actions::default(), &moving),
            [
                Event::new(0.1, "action_start").with_clip("a").moving(),
                Event::new(0.5, "action_end"),
            ]
        );
        let standing = [
            (0.0, Some("idle"), None, None),
            (0.1, Some("idle"), Some("attack"), Some("b")),
            (0.5, Some("idle"), None, None),
        ];
        assert_eq!(
            play(&mut Actions::default(), &standing),
            [
                Event::new(0.1, "action_start").with_clip("b"),
                Event::new(0.5, "action_end"),
            ]
        );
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

    /// TST-051A item 7 (Q-2392, ENT-060): a standing repeat that plays the clip of the swing it follows (`b` after `b`)
    /// is joined like one that changes the clip: the join is read from the overlay's serial, which every repeat renews,
    /// never from its clip. Swings `a`, `a`, `b`, `b` of 27 frames each at 30 frames a second, then the stance.
    #[test]
    fn tst_051a_q_2392_a_repeat_of_the_same_clip_is_joined() {
        let at = |frame: u32| f64::from(frame) * FRAME;
        // Each swing's first frame, its clip and its overlay's serial; the stance from frame 138.
        let swings = [(30, "a", 1), (57, "a", 2), (84, "b", 3), (111, "b", 4)];
        let frames: Vec<Serial<'_>> = (27..141)
            .map(
                |frame| match swings.iter().rev().find(|(first, _, _)| *first <= frame) {
                    Some(&(_, clip, serial)) if frame < 138 => (
                        at(frame),
                        Some("stance_idle"),
                        Some("attack"),
                        Some(clip),
                        Some(serial),
                    ),
                    _ => (at(frame), Some("stance_idle"), None, None, None),
                },
            )
            .collect();
        let mut expected = vec![Event::new(at(30), "action_start").with_clip("a")];
        for &(first, clip, _) in &swings[1..] {
            expected.push(Event::new(at(first), "action_end").joined());
            expected.push(Event::new(at(first), "action_start").with_clip(clip).joined());
        }
        expected.push(Event::new(at(138), "action_end"));
        assert_eq!(play_serials(&mut Actions::default(), &frames), expected);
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

    /// TST-051A items 1 and 2, INP-093 (Q-2330): forward held from 1.0 s, against an obstacle from 1.9 s and released
    /// at 5.0 s. The leaning frames, whose last-started base action is the standing clip, are no stance, so the run's
    /// action goes on to the release; its end is the release's frame, its span the blend into the stance after it.
    #[test]
    fn tst_051a_a_lean_into_an_obstacle_ends_its_action_after_the_release() {
        // A frame's time, base action, whether the figure leans, and how long its main controller still blends.
        let mut frames = vec![
            (0.9, Some("stance_idle"), false, None),
            (1.0, Some("run"), false, Some(0.1)),
            (1.5, Some("run"), false, None),
        ];
        // From the contact every frame starts the run clip and then the standing clip, blended a frame from it.
        frames.extend((0..62).map(|frame| {
            (
                1.9 + f64::from(frame) / 20.0,
                Some("stance_idle"),
                true,
                Some(0.2),
            )
        }));
        // The release: the standing clip blends on from the lean for its 0.25 s.
        frames.extend([
            (5.0, Some("stance_idle"), false, Some(0.25)),
            (5.05, Some("stance_idle"), false, Some(0.2)),
            (5.25, Some("stance_idle"), false, None),
            (5.3, Some("stance_idle"), false, None),
        ]);
        let mut actions = Actions::default();
        let mut ends = Ends::default();
        let mut line: Vec<Event> = Vec::new();
        for &(t, base, leaning, left) in &frames {
            for event in actions.observe(
                t,
                Figure {
                    base,
                    leaning,
                    ..Figure::default()
                },
            ) {
                if event.kind == "action_end" {
                    ends.open(line.len(), t);
                    line.push(event.with_until(t));
                } else {
                    line.push(event);
                }
            }
            // As `EventRecorder::blend` does: the span reaches to the latest blend end seen.
            if let Some((index, until)) = ends.frame(t, left) {
                line[index].until = Some(line[index].until.map_or(until, |known| known.max(until)));
            }
        }
        assert_eq!(
            line,
            [
                Event::new(1.0, "action_start"),
                Event::new(5.0, "action_end").with_until(5.25),
            ],
            "the lean is no stance: the action ends at the release, its span to the blend's end"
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

    /// TST-050, TST-051A item 8 (Q-2380): sitting down, sitting and standing up are no action: only `sit_start` and
    /// `stand_start`, on their overlays' first frames.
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
        assert_eq!(kinds, [(0.1, "sit_start"), (0.9, "stand_start")]);
    }

    fn kinds(events: &[Event]) -> Vec<(f64, &str)> {
        events
            .iter()
            .map(|event| (event.t, event.kind.as_str()))
            .collect()
    }

    /// TST-051A item 8 (Q-2380): a sit cutting a swing closes its action with no `action_end`; sitting and the
    /// stand-up write no action event, and a swing after the stand-up has ended starts an action as usual.
    #[test]
    fn tst_051a_q_2380_a_sit_closes_the_action_and_none_starts_until_the_stand_up_ends() {
        let frames = [
            (0.0, Some("stance_idle"), None, None, None),
            (0.1, Some("stance_idle"), Some("attack"), Some("a"), Some(1)),
            (0.2, Some("stance_idle"), Some("attack"), Some("a"), Some(1)),
            (0.3, Some("stance_idle"), Some("sit_down"), None, Some(2)),
            (0.4, Some("sitting"), None, None, None),
            (0.8, Some("sitting"), Some("stand_up"), None, Some(3)),
            (0.9, Some("idle"), Some("stand_up"), None, Some(3)),
            (1.0, Some("idle"), None, None, None),
            (1.1, Some("stance_idle"), Some("attack"), Some("b"), Some(4)),
            (1.2, Some("stance_idle"), None, None, None),
        ];
        let events = play_serials(&mut Actions::default(), &frames);
        assert_eq!(
            kinds(&events),
            [
                (0.1, "action_start"),
                (0.3, "sit_start"),
                (0.8, "stand_start"),
                (1.1, "action_start"),
                (1.2, "action_end"),
            ]
        );
        assert_eq!(events.first().and_then(|event| event.clip.as_deref()), Some("a"));
        assert_eq!(events.get(3).and_then(|event| event.clip.as_deref()), Some("b"));
    }

    /// The markers shown over `frames` (each the client's time and the marker on show), and the marker events they
    /// write, by frame index.
    fn marker_events(frames: &[(f64, Option<ShownMarker>)]) -> Vec<(usize, &'static str)> {
        let mut last = None;
        frames
            .iter()
            .enumerate()
            .filter_map(|(frame, &(now, shown))| {
                let event = marker_event(last, shown, now).map(|kind| (frame, kind));
                last = shown;
                event
            })
            .collect()
    }

    fn shown(serial: u32, x: f32, until: Option<f64>) -> Option<ShownMarker> {
        Some(ShownMarker {
            serial,
            position: cs_world::movement::Vec3::new(x, 0.0, 0.0),
            until,
        })
    }

    /// TST-051A item 8 (Q-2380, INP-093): the feet marker shown again at the feet on the frame its time ends (a new
    /// serial at once) writes no event: one `marker_on` and one `marker_off` over its whole showing.
    #[test]
    fn tst_051a_q_2380_a_marker_renewed_within_a_frame_is_one_marker_on() {
        let frames = [
            (0.0, None),
            (0.1, shown(1, 2.0, Some(0.3))),
            (0.2, shown(1, 2.0, Some(0.3))),
            (0.3, shown(2, 2.0, Some(0.5))),
            (0.4, shown(2, 2.0, Some(0.5))),
            (0.5, None),
            (0.6, None),
            (0.7, shown(3, 2.0, Some(0.9))),
        ];
        assert_eq!(
            marker_events(&frames),
            [(1, "marker_on"), (5, "marker_off"), (7, "marker_on")]
        );
    }

    /// TST-051A (Q-2380): a new destination clicked while a marker shows, elsewhere or before the shown one's time
    /// ends, is a second `marker_on`.
    #[test]
    fn tst_051a_q_2380_a_new_click_while_a_marker_shows_is_a_second_marker_on() {
        let frames = [
            (0.0, None),
            (0.1, shown(1, 2.0, None)),
            (0.2, shown(2, 5.0, None)),
            (0.3, shown(3, 5.0, None)),
            (0.4, shown(3, 5.0, Some(0.6))),
            (0.6, shown(4, 8.0, Some(0.8))),
        ];
        assert_eq!(
            marker_events(&frames),
            [
                (1, "marker_on"),
                (2, "marker_on"),
                (3, "marker_on"),
                (5, "marker_on")
            ]
        );
    }

    /// A recorder with no front: the line kinds `templates`, and nothing seen yet.
    fn bare_recorder(templates: Vec<Template>) -> EventRecorder {
        EventRecorder {
            kinds: LineKinds { templates },
            lines: Vec::new(),
            actions: Actions::default(),
            presses: Vec::new(),
            bindings: Bindings::new(None, 0),
            marker: None,
            target: None,
            refusals: 0,
            ends: Ends::default(),
            events: Vec::new(),
            hotkeys: HotkeyTrace::default(),
            swing: None,
        }
    }

    const OWN: EntityId = 1;
    const WOLF: EntityId = 7;

    /// An `AttackResult` by `attacker` on the wolf.
    fn strike(attacker: EntityId, result: AttackOutcome, damage: u32) -> ServerMessage {
        ServerMessage::AttackResult {
            attacker,
            target: WOLF,
            result,
            damage,
            target_hp_pct: 50,
            kind: None,
        }
    }

    /// A cast's entry on `target`, with its hp change.
    fn entry(target: EntityId, result: SkillHitResult, hp: i32) -> SkillHit {
        SkillHit {
            target,
            result,
            hp,
            mp: 0,
            hp_pct: 50,
        }
    }

    /// TST-051A item 4 (Q-2386): an own `AttackResult` with damage 0, which prints nothing, is a `miss` at the frame
    /// it arrives on, one per blow; one with damage is none (its damage line is its event), and nor is another's.
    #[test]
    fn tst_051a_q_2386_an_own_strike_with_no_damage_is_a_miss() {
        let own = Some(OWN);
        let unprinted = |message: &ServerMessage| OwnBlow::strike(message, own, false);
        assert_eq!(
            unprinted(&strike(9, AttackOutcome::Hit, 0)),
            None,
            "another's strike"
        );
        let mut recorder = bare_recorder(Vec::new());
        let blows: Vec<OwnBlow> = [strike(OWN, AttackOutcome::Hit, 0)]
            .iter()
            .filter_map(unprinted)
            .collect();
        recorder.own_blows(1.2, &blows);
        let blows: Vec<OwnBlow> = [strike(OWN, AttackOutcome::Hit, 14)]
            .iter()
            .filter_map(unprinted)
            .collect();
        recorder.own_blows(1.5, &blows);
        let blows: Vec<OwnBlow> = [
            strike(OWN, AttackOutcome::Hit, 0),
            strike(OWN, AttackOutcome::Block, 0),
        ]
        .iter()
        .filter_map(unprinted)
        .collect();
        recorder.own_blows(1.8, &blows);
        assert_eq!(
            kinds(&recorder.events()),
            [(1.2, "miss"), (1.8, "miss"), (1.8, "miss")]
        );
    }

    /// TST-051A item 4 (Q-2386, Q-2387): an own cast's entry that lost no hp is a `miss` at its landing: a `miss`
    /// entry whose line `hud.combat.missed_skills` turned off, and a hit of a skill whose effects take hp that took
    /// nothing. An entry that lost hp is none, nor is an entry of a skill whose effects take no hp (a heal) or one on
    /// the caster.
    #[test]
    fn tst_051a_q_2386_an_own_cast_s_entry_that_lost_no_hp_is_a_miss() {
        let own = Some(OWN);
        let blows = [
            OwnBlow::entry(&entry(WOLF, SkillHitResult::Miss, 0), own, true, false),
            OwnBlow::entry(&entry(WOLF, SkillHitResult::Hit, 0), own, true, false),
            OwnBlow::entry(&entry(WOLF, SkillHitResult::Hit, -30), own, true, false),
            OwnBlow::entry(&entry(WOLF, SkillHitResult::Hit, 25), own, false, false),
            OwnBlow::entry(&entry(OWN, SkillHitResult::Hit, 0), own, true, false),
        ];
        let mut recorder = bare_recorder(Vec::new());
        recorder.own_blows(2.0, &blows);
        assert_eq!(kinds(&recorder.events()), [(2.0, "miss"), (2.0, "miss")]);
    }

    /// TST-051A item 4 (Q-2386): a cast's entry that lost no hp is a `miss` only when its skill's effects take hp (a
    /// `strike`, or a `spell` harming `hp`); a status that took hold, a heal and a drain of `mp` write none, while
    /// any entry whose result is `miss` is one.
    #[test]
    fn tst_051a_q_2386_a_status_only_entry_with_no_hp_lost_writes_no_miss() {
        let schemas = cs_profile::engine::engine_tables().unwrap();
        let compiled = cs_formats::table::compile_with_schema(
            schemas.get("skill_effects").unwrap(),
            "tables/skill_effects.toml",
            b"[[row]]\nskill = 10\norder = 0\nkind = 'strike'\n\
              [[row]]\nskill = 11\norder = 0\nkind = 'status'\nduration = 10\n\
              [[row]]\nskill = 12\norder = 0\nkind = 'status'\nduration = 10\n\
              [[row]]\nskill = 12\norder = 1\nkind = 'spell'\namount = -20\n\
              [[row]]\nskill = 13\norder = 0\nkind = 'spell'\namount = 15\n\
              [[row]]\nskill = 14\norder = 0\nkind = 'spell'\nstat = 'mp'\namount = -10\n",
            &cs_formats::table::NoResolver,
            &Default::default(),
        )
        .unwrap();
        let effects = cs_formats::table::Table::from_bytes(&compiled.bytes).unwrap();
        let takes_hp = |skill| crate::skills::cast::takes_hp(Some(&effects), skill);
        assert_eq!(
            [10, 11, 12, 13, 14, 15].map(takes_hp),
            [true, false, true, false, false, false],
            "strike, status, status with a harmful spell, heal, mp drain, no rows"
        );
        let own = Some(OWN);
        let hit = entry(WOLF, SkillHitResult::Hit, 0);
        let took_nothing = |skill| OwnBlow::entry(&hit, own, takes_hp(skill), false);
        let mut recorder = bare_recorder(Vec::new());
        recorder.own_blows(1.0, &[took_nothing(11)]);
        recorder.own_blows(2.0, &[took_nothing(13), took_nothing(14)]);
        recorder.own_blows(3.0, &[took_nothing(10), took_nothing(12)]);
        recorder.own_blows(
            4.0,
            &[OwnBlow::entry(
                &entry(WOLF, SkillHitResult::Miss, 0),
                own,
                takes_hp(11),
                false,
            )],
        );
        assert_eq!(
            kinds(&recorder.events()),
            [(3.0, "miss"), (3.0, "miss"), (4.0, "miss")]
        );
    }

    /// TST-051A item 4 (Q-2386): a blow that did nothing and printed a line is one event, read from its line: a
    /// strike's `hud.combat.missed` line (results that report `miss`), a cast's `miss` entry with
    /// `hud.combat.missed_skills` on, and a strike's damage line for 0 (`hud.combat.damage_lines` = `attack_result`).
    #[test]
    fn tst_051a_q_2386_a_blow_whose_line_is_printed_is_one_event() {
        let template = |kind, pieces: &[&str]| Template {
            kind,
            row: 0,
            pieces: texts(pieces),
            literal: pieces.iter().map(|piece| piece.len()).sum(),
        };
        let mut recorder = bare_recorder(vec![
            template("miss", &["", " Missed."]),
            template("damage", &["", " takes ", " damage"]),
        ]);
        let own = Some(OWN);
        let mut shown = vec!["Wolf Missed.".to_owned()];
        recorder.read_lines(1.0, shown.clone());
        let printed = OwnBlow::strike(&strike(OWN, AttackOutcome::Miss, 0), own, true);
        recorder.own_blows(1.0, &printed.into_iter().collect::<Vec<_>>());
        shown.push("Wolf Missed.".to_owned());
        recorder.read_lines(2.0, shown.clone());
        recorder.own_blows(
            2.0,
            &[OwnBlow::entry(
                &entry(WOLF, SkillHitResult::Miss, 0),
                own,
                true,
                true,
            )],
        );
        shown.push("Wolf takes 0 damage".to_owned());
        recorder.read_lines(3.0, shown.clone());
        let printed = OwnBlow::strike(&strike(OWN, AttackOutcome::Hit, 0), own, true);
        recorder.own_blows(3.0, &printed.into_iter().collect::<Vec<_>>());
        assert_eq!(
            kinds(&recorder.events()),
            [(1.0, "miss"), (2.0, "miss"), (3.0, "damage")]
        );
    }

    /// TST-051 (SKC-054, SKS-054): a cast's landing and each of its over-time ticks, about 2 s apart, print a damage
    /// line; each line is one `damage` event at the frame its tick arrives on, also when ticks of one amount print
    /// the same text again. Each entry printed its line, so none is also a `miss`.
    #[test]
    fn tst_051_each_over_time_tick_s_damage_line_is_one_damage_event() {
        let mut recorder = bare_recorder(vec![Template {
            kind: "damage",
            row: 0,
            pieces: texts(&["", " takes ", " damage"]),
            literal: " takes  damage".len(),
        }]);
        let own = Some(OWN);
        let mut shown = Vec::new();
        for (t, hp) in [(1.0, -20i32), (3.0, -6), (5.0, -6), (7.0, -6)] {
            // The frame before the tick adds no line.
            recorder.read_lines(t - FRAME, shown.clone());
            shown.push(format!("Wolf takes {} damage", hp.unsigned_abs()));
            recorder.read_lines(t, shown.clone());
            recorder.own_blows(
                t,
                &[OwnBlow::entry(
                    &entry(WOLF, SkillHitResult::Hit, hp),
                    own,
                    true,
                    true,
                )],
            );
        }
        assert_eq!(
            kinds(&recorder.events()),
            [(1.0, "damage"), (3.0, "damage"), (5.0, "damage"), (7.0, "damage")]
        );
    }

    /// The own character (1) in the world with monsters 7 "Wolf", 8 "Boar" and 9 "Crow", nothing selected, the HUD
    /// up under `hud.combat.damage_lines = target_hp` and `hud.target.damaged` = "{name} takes {amount} damage".
    fn target_hp_front() -> FrontRuntime {
        lines_front("target_hp")
    }

    /// [`target_hp_front`] with `hud.combat.damage_lines` = `damage_lines`.
    fn lines_front(damage_lines: &str) -> FrontRuntime {
        hud_front(&format!("combat.damage_lines = '{damage_lines}'"))
    }

    /// [`target_hp_front`] with `hud` as the profile's `hud` part.
    fn hud_front(hud: &str) -> FrontRuntime {
        use crate::{
            front::{FrontOptions, roles::FrontContent, stub::StubConfig},
            hud::Hud,
            session::messages::{CharState, EntityKind},
            world::entities::WorldEntities,
        };

        let source = cs_testdata::hud::source_with_strings(
            hud,
            false,
            "\"hud.target.damaged\" = \"{name} takes {amount} damage\"",
        )
        .unwrap();
        let schema = cs_profile::engine::profile_schema().unwrap();
        let tables = cs_profile::engine::engine_tables().unwrap();
        let (profile, _) = cs_engine::assets::load_item_profile(&source, &schema, &tables).unwrap();
        let content = FrontContent::load(profile.profile().clone(), &source).unwrap();
        let options = FrontOptions {
            language: "en".into(),
            ..FrontOptions::default()
        };
        let mut front = FrontRuntime::new(
            options,
            cs_profile::Profile::defaults(&schema, &tables),
            Ok(content),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        let character = CharState {
            id: 1,
            name: "Fixture".into(),
            race: 1,
            class: 1,
            nation: 1,
            level: 1,
            zone: 1,
            appearance: vec![],
            equipment: vec![],
            hp: 100,
            hp_max: 100,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            experience_next: 1,
            flags: 0,
            social: None,
        };
        let monster = |id: EntityId, name: &str, x: f32| ServerMessage::EntitySpawn {
            id,
            kind: EntityKind::Monster,
            template: 0,
            name: name.into(),
            position: [x, 0.0, 3.0],
            heading: 0.0,
            nation: 0,
            level: 3,
            hp_pct: 100,
            state: 0,
            appearance: Vec::new(),
            equipment: Vec::new(),
            zone_object: None,
            form: None,
            player: None,
            wear: None,
            social: None,
            standing: None,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        };
        let mut world = WorldEntities::new(&front.content.profile, 1);
        for message in [
            ServerMessage::EnterWorld {
                zone: 1,
                position: [3.0, 0.0, 3.0],
                heading: 0.0,
                character: Box::new(character.clone()),
                tick: 0,
                tick_rate: 20,
                time_of_day: 12.0,
                entity: 1,
            },
            ServerMessage::ZoneEntered { zone: 1 },
            monster(7, "Wolf", 5.0),
            monster(8, "Boar", 6.0),
            monster(9, "Crow", 7.0),
        ] {
            assert!(world.observe(&message, &front.content, 0.0), "{message:?}");
        }
        front.world_entities = Some(world);
        let mut hud = Hud::new(&front.content.profile, &character, 1, 0);
        // The HUD's windows are built, as on entering the world: an information line that comes before the info box
        // is built waits for it (HUD-015, Q-2491).
        let text = crate::hud::Text {
            profile: &front.content.profile,
            catalog: &front.content.strings,
            language: "en",
        };
        hud.enter(&mut front.ui.windows, text, &front.content.tables, "Hunter", 1, 3);
        front.hud = Some(Box::new(hud));
        front
    }

    /// Hands `message` to `front`'s HUD at `now`, as the world session does.
    fn observe_hud(front: &mut FrontRuntime, message: &ServerMessage, now: f64) {
        use crate::hud::{Text, WorldTextContext};

        let world = front.world_entities.as_ref().unwrap();
        let context = WorldTextContext {
            entities: &world.store,
            hostility: world.hostility(&front.content),
            text: Text {
                profile: &front.content.profile,
                catalog: &front.content.strings,
                language: "en",
            },
            zone: 1,
            gm_level: 0,
            event_player: None,
            now,
            symbol: &|_, _| None,
        };
        front.hud.as_mut().unwrap().observe(
            &mut front.ui.windows,
            context,
            message,
            None,
            &front.content.tables,
        );
    }

    /// TST-051 (HUD-057, Q-2455): with nothing selected, an area skill's hits on three monsters come as `TargetHp`
    /// messages with `change` < 0; the HUD prints a damage line for each, and each line is a `damage` event at the
    /// frame it prints on. A later tick on one of them is one more.
    #[test]
    fn tst_051_q_2455_damage_lines_of_unselected_targets_are_damage_events() {
        let mut front = target_hp_front();
        assert_eq!(target(&front), None);
        let mut recorder = EventRecorder::new(&front, []);
        let hp = |id, change| ServerMessage::TargetHp {
            id,
            hp: 50,
            hp_max: 100,
            change,
        };
        for message in [hp(7, -12), hp(8, -13), hp(9, -14)] {
            observe_hud(&mut front, &message, 1.0);
        }
        recorder.read_lines(1.0, lines(&front));
        recorder.read_lines(2.0 - FRAME, lines(&front));
        observe_hud(&mut front, &hp(8, -5), 2.0);
        recorder.read_lines(2.0, lines(&front));
        let damage: Vec<_> = lines(&front)
            .into_iter()
            .filter(|line| line.contains(" takes "))
            .collect();
        assert_eq!(
            damage,
            [
                "Wolf takes 12 damage",
                "Boar takes 13 damage",
                "Crow takes 14 damage",
                "Boar takes 5 damage"
            ]
        );
        assert_eq!(
            kinds(&recorder.events()),
            [(1.0, "damage"), (1.0, "damage"), (1.0, "damage"), (2.0, "damage")]
        );
    }

    /// TST-051A item 10 (Q-2540; SKC-054, SKS-054): an own cast lands on the wolf at 1 s and its status ticks at 3 s
    /// and 5 s, the server's later `SkillEffect`s of the landed cast; at 5 s an own strike on the boar prints its
    /// damage line just before the tick's. Whether the HUD prints the damage lines from the results (`attack_result`)
    /// or from the hp changes the server sends first (`target_hp`), the ticks' `damage` are `periodic` and the
    /// landing's and the strike's are not, though the strike's shares the tick's frame.
    #[test]
    fn tst_051a_q_2540_a_status_s_periodic_tick_is_marked_and_a_landing_s_damage_is_not() {
        use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};

        const BOAR: EntityId = 8;
        for damage_lines in ["attack_result", "target_hp"] {
            let mut front = lines_front(damage_lines);
            let schemas = cs_profile::engine::engine_tables().unwrap();
            let mut skills = TableBuilder::new(schemas.get("skills").unwrap());
            assert!(skills.push_row(RowInput::new(()).with("id", 30u32).with("name", "skills.fixture")));
            front.content.tables.insert(
                "skills".into(),
                Table::from_bytes(skills.finish(&NoResolver).unwrap().bytes()).unwrap(),
            );
            front.trace_own_blows();
            let mut recorder = EventRecorder::new(&front, []);
            front.time.now = 1.0;
            front.observe_skills(&ServerMessage::SkillFire {
                caster: OWN,
                cast: 40,
                skill: 30,
                target: Some(WOLF),
                point: None,
                item: None,
                landing: 0.0,
                seq: Some(3),
                cooldown: None,
            });
            let target_hp = |id, change| ServerMessage::TargetHp {
                id,
                hp: 50,
                hp_max: 100,
                change,
            };
            // Each frame's time, the wolf's hp change, and whether the boar is struck on it.
            for (at, hp, struck) in [(1.0, -20, false), (3.0, -6, false), (5.0, -6, true)] {
                front.time.now = at;
                if struck {
                    if damage_lines == "target_hp" {
                        observe_hud(&mut front, &target_hp(BOAR, -9), at);
                    }
                    let strike = ServerMessage::AttackResult {
                        attacker: OWN,
                        target: BOAR,
                        result: AttackOutcome::Hit,
                        damage: 9,
                        target_hp_pct: 50,
                        kind: None,
                    };
                    observe_hud(&mut front, &strike, at);
                }
                // The server sends a skill's hp change before its effect.
                if damage_lines == "target_hp" {
                    observe_hud(&mut front, &target_hp(WOLF, hp), at);
                }
                front.observe_skills(&ServerMessage::SkillEffect {
                    cast: 40,
                    skill: 30,
                    caster: Some(OWN),
                    point: None,
                    blocked: false,
                    projectile: None,
                    entries: vec![entry(WOLF, SkillHitResult::Hit, hp)],
                });
                // The frame's casts and landings, and the wait a landing may take for its caster's hit event.
                front.advance_skill_casts();
                front.advance_skill_landings();
                front.time.now = at + 1.5;
                front.advance_skill_landings();
                recorder.read_lines(at, lines(&front));
                let blows = front.take_own_blows();
                recorder.own_blows(at, &blows);
                recorder.periodic_ticks(at, &blows, &front.take_damage_lines());
            }
            let damage: Vec<_> = lines(&front)
                .into_iter()
                .filter(|line| line.contains(" takes "))
                .collect();
            assert_eq!(
                damage,
                [
                    "Wolf takes 20 damage",
                    "Wolf takes 6 damage",
                    "Boar takes 9 damage",
                    "Wolf takes 6 damage"
                ],
                "{damage_lines}"
            );
            let marked: Vec<_> = recorder
                .events()
                .iter()
                .map(|event| (event.t, event.kind.clone(), event.periodic))
                .collect();
            let expected: Vec<_> = [(1.0, false), (3.0, true), (5.0, false), (5.0, true)]
                .into_iter()
                .map(|(t, periodic)| (t, "damage".to_owned(), periodic))
                .collect();
            assert_eq!(marked, expected, "{damage_lines}");
        }
    }

    /// TST-051A item 4 (Q-2569; SKC-054, HUD-057): an own instant skill with a `cast_action` fires and its
    /// `SkillEffect` arrives at 1 s with one `miss` entry, which prints no line (`hud.combat.missed_skills` = false).
    /// The caster's action has not passed its hit event (the figure has no model yet, so it waits), so the entry
    /// waits for it at most `skills.landing_wait` (1 s) and lands at 2 s. Where the damage lines come from `TargetHp`
    /// (a hit's line on the result's arrival), the `miss` is at 1 s, the arrival, and the landing writes no second
    /// one; where they come from the results (a hit's line at its landing), it is at the landing.
    #[test]
    fn tst_051a_q_2386_an_instant_skill_s_unprinted_miss_comes_with_its_result_under_target_hp_lines() {
        use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};

        for (damage_lines, landed_at) in [("target_hp", 1.0), ("attack_result", 2.0)] {
            let mut front = hud_front(&format!(
                "combat.damage_lines = '{damage_lines}'\ncombat.missed_skills = false\n"
            ));
            let schemas = cs_profile::engine::engine_tables().unwrap();
            let mut skills = TableBuilder::new(schemas.get("skills").unwrap());
            assert!(
                skills.push_row(
                    RowInput::new(())
                        .with("id", 30u32)
                        .with("name", "skills.fixture")
                        .with("cast_action", "fixture_swing")
                )
            );
            front.content.tables.insert(
                "skills".into(),
                Table::from_bytes(skills.finish(&NoResolver).unwrap().bytes()).unwrap(),
            );
            front.trace_own_blows();
            let mut recorder = EventRecorder::new(&front, []);
            front.time.now = 1.0;
            front.observe_skills(&ServerMessage::SkillFire {
                caster: OWN,
                cast: 40,
                skill: 30,
                target: Some(WOLF),
                point: None,
                item: None,
                landing: 0.0,
                seq: Some(3),
                cooldown: None,
            });
            front.observe_skills(&ServerMessage::SkillEffect {
                cast: 40,
                skill: 30,
                caster: Some(OWN),
                point: None,
                blocked: false,
                projectile: None,
                entries: vec![entry(WOLF, SkillHitResult::Miss, 0)],
            });
            for at in [1.0, 1.5, 2.0, 2.5] {
                front.time.now = at;
                front.advance_skill_casts();
                front.advance_skill_landings();
                recorder.read_lines(at, lines(&front));
                let blows = front.take_own_blows();
                recorder.own_blows(at, &blows);
            }
            assert_eq!(kinds(&recorder.events()), [(landed_at, "miss")], "{damage_lines}");
        }
    }

    /// TST-051A item 10 (Q-2540): the frame's damage lines, by their entities, say which `damage` a tick's is; a
    /// tick that took no hp (immune) marks none, nor does a blow that is no tick; and when the frame's `damage`
    /// events are not its damage lines one for one, none is marked.
    #[test]
    fn tst_051a_q_2540_a_tick_marks_the_damage_of_its_own_line() {
        let damage = || {
            let mut recorder = bare_recorder(vec![Template {
                kind: "damage",
                row: 0,
                pieces: texts(&["", " takes ", " damage"]),
                literal: " takes  damage".len(),
            }]);
            recorder.read_lines(1.0, texts(&["Boar takes 9 damage", "Wolf takes 6 damage"]));
            recorder
        };
        let own = Some(OWN);
        let tick = |hp| OwnBlow::entry(&entry(WOLF, SkillHitResult::Hit, hp), own, true, true).ticked(true);
        let landing = OwnBlow::entry(&entry(WOLF, SkillHitResult::Hit, -6), own, true, true);
        let marked = |blows: &[OwnBlow], lines: &[EntityId]| {
            let mut recorder = damage();
            recorder.periodic_ticks(1.0, blows, lines);
            recorder
                .events()
                .iter()
                .map(|event| event.periodic)
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(&[tick(-6)], &[8, WOLF]), [false, true]);
        assert_eq!(marked(&[tick(-6)], &[WOLF, 8]), [true, false]);
        assert_eq!(marked(&[tick(0)], &[8, WOLF]), [false, false]);
        assert_eq!(marked(&[landing], &[8, WOLF]), [false, false]);
        assert_eq!(marked(&[tick(-6)], &[WOLF]), [false, false]);
        // Another frame's `damage` is not this one's.
        let mut recorder = damage();
        recorder.periodic_ticks(2.0, &[tick(-6)], &[WOLF]);
        assert!(recorder.events().iter().all(|event| !event.periodic));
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

    /// TST-051A item 4 (Q-2391, Q-2399): a cast that fails before its fire prints `hud.combat.cast_failed`; when a
    /// `skills.messages.*` refusal string has the same text, the line is still `cast_failed`, the HUD's own string
    /// listed first winning the tie, and a refusal with longer text is still `skill_refused`.
    #[test]
    fn tst_051a_a_cast_failure_line_with_a_refusal_s_text_is_cast_failed() {
        use cs_formats::strings::{Catalog, parse_source, write};
        let profile = cs_profile::Profile::defaults(
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        );
        let refusals: Vec<_> = SkillString::ALL
            .iter()
            .map(|code| code.id())
            .filter(|id| {
                id.starts_with("skills.messages.") && !id.starts_with("skills.messages.interrupted_")
            })
            .filter(|&id| id != SkillString::Using.id())
            .collect();
        let [same, longer, ..] = refusals.as_slice() else {
            panic!("fewer than two refusal strings: {refusals:?}")
        };
        let mut catalog = Catalog::new("en").unwrap();
        for (namespace, source) in [
            (
                "hud",
                format!("{:?} = 'Casting failed'\n", HudString::CastFailed.id()),
            ),
            (
                "skills",
                format!("{same:?} = 'Casting failed'\n{longer:?} = 'Casting failed: no target'\n"),
            ),
        ] {
            let table = parse_source("en", namespace, source.as_bytes()).unwrap();
            catalog
                .insert(&format!("strings/en/{namespace}.csstr"), write(&table).unwrap())
                .unwrap();
        }
        let ids = LineKinds::ids(&profile);
        let position = |id: &str| ids.iter().position(|(_, listed)| listed == id).unwrap();
        assert!(position(HudString::CastFailed.id()) < position(same), "{ids:?}");
        let kinds = LineKinds::from_strings(ids, &catalog, "en");
        assert_eq!(kinds.kind("Casting failed"), Some("cast_failed"));
        assert_eq!(kinds.kind("Casting failed: no target"), Some("skill_refused"));
    }

    /// TST-051A item 12 (Q-2554): an own cast's first `SkillEffect` after the client reported its flight's hit
    /// (`ProjectileHit`) answers that report, and its `damage` is marked `projectile`. The cast's later tick is
    /// `periodic` and not `projectile`, and the landing of a cast whose hit the client did not report is neither.
    #[test]
    fn tst_051a_q_2554_the_answer_to_a_projectile_hit_marks_its_damage() {
        use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};
        use cs_world::{effects::request::ProjectileHit, movement::Vec3};

        let mut front = lines_front("attack_result");
        let schemas = cs_profile::engine::engine_tables().unwrap();
        let mut skills = TableBuilder::new(schemas.get("skills").unwrap());
        assert!(skills.push_row(RowInput::new(()).with("id", 30u32).with("name", "skills.fixture")));
        front.content.tables.insert(
            "skills".into(),
            Table::from_bytes(skills.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
        front.trace_own_blows();
        let mut recorder = EventRecorder::new(&front, []);
        let fire = |cast: u32, seq: u16| ServerMessage::SkillFire {
            caster: OWN,
            cast,
            skill: 30,
            target: Some(WOLF),
            point: None,
            item: None,
            landing: 0.0,
            seq: Some(seq),
            cooldown: None,
        };
        // Each frame's time, its cast (by its wire id), whether the cast fires on it, the token the client reports its
        // flight's hit by (the first cast's is 1), and the wolf's hp change.
        for (at, cast, fired, reported, hp) in [
            (1.0, 40, true, Some(1), -20),
            (3.0, 40, false, None, -6),
            (5.0, 41, true, None, -7),
        ] {
            front.time.now = at;
            if fired {
                front.observe_skills(&fire(cast, cast as u16));
            }
            if let Some(token) = reported {
                front.skill_projectile_hit(ProjectileHit {
                    cast: token,
                    target: Some(WOLF),
                    point: Vec3::ZERO,
                    projectile: 0,
                });
            }
            front.observe_skills(&ServerMessage::SkillEffect {
                cast,
                skill: 30,
                caster: Some(OWN),
                point: None,
                blocked: false,
                projectile: None,
                entries: vec![entry(WOLF, SkillHitResult::Hit, hp)],
            });
            front.advance_skill_casts();
            front.advance_skill_landings();
            front.time.now = at + 1.5;
            front.advance_skill_landings();
            recorder.read_lines(at, lines(&front));
            let blows = front.take_own_blows();
            recorder.own_blows(at, &blows);
            let damage_lines = front.take_damage_lines();
            recorder.periodic_ticks(at, &blows, &damage_lines);
            recorder.projectile_hits(at, &blows, &damage_lines);
        }
        let marked: Vec<_> = recorder
            .events()
            .iter()
            .map(|event| (event.t, event.kind.clone(), event.periodic, event.projectile))
            .collect();
        let expected: Vec<_> = [(1.0, false, true), (3.0, true, false), (5.0, false, false)]
            .into_iter()
            .map(|(t, periodic, projectile)| (t, "damage".to_owned(), periodic, projectile))
            .collect();
        assert_eq!(marked, expected);
    }

    /// TST-051A item 12 (Q-2554): a blow that answers a `ProjectileHit` marks the `damage` of its own line, one per
    /// blow, and none when the frame's `damage` events are not its damage lines one for one, nor for a blow that
    /// answers none; its unprinted `miss` is marked as it is written, and another blow's is not.
    #[test]
    fn tst_051a_q_2554_a_projectile_s_blow_marks_its_damage_and_its_miss() {
        let damage = || {
            let mut recorder = bare_recorder(vec![Template {
                kind: "damage",
                row: 0,
                pieces: texts(&["", " takes ", " damage"]),
                literal: " takes  damage".len(),
            }]);
            recorder.read_lines(1.0, texts(&["Boar takes 9 damage", "Wolf takes 6 damage"]));
            recorder
        };
        let own = Some(OWN);
        let blow = |result, hp| OwnBlow::entry(&entry(WOLF, result, hp), own, true, hp != 0);
        let answer = |hp| blow(SkillHitResult::Hit, hp).answering(true);
        let marked = |blows: &[OwnBlow], lines: &[EntityId]| {
            let mut recorder = damage();
            recorder.projectile_hits(1.0, blows, lines);
            recorder
                .events()
                .iter()
                .map(|event| event.projectile)
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(&[answer(-6)], &[8, WOLF]), [false, true]);
        assert_eq!(marked(&[answer(-6)], &[WOLF, 8]), [true, false]);
        assert_eq!(
            marked(&[blow(SkillHitResult::Hit, -6)], &[8, WOLF]),
            [false, false]
        );
        assert_eq!(marked(&[answer(-6)], &[WOLF]), [false, false]);
        let mut recorder = bare_recorder(Vec::new());
        recorder.own_blows(
            2.0,
            &[
                blow(SkillHitResult::Miss, 0).answering(true),
                blow(SkillHitResult::Miss, 0),
            ],
        );
        let misses: Vec<_> = recorder
            .events()
            .iter()
            .map(|event| (event.kind.clone(), event.projectile))
            .collect();
        assert_eq!(misses, [("miss".to_owned(), true), ("miss".to_owned(), false)]);
    }

    /// TST-051A item 12 (Q-2554): the `mp_used` of the frame a blow answers a `ProjectileHit` on, the mana line that
    /// comes with the answer, is marked `projectile`; another frame's, or the frame's when no blow answers one, is
    /// not, and a `damage` or `miss` that answers none stays unmarked.
    #[test]
    fn tst_051a_q_2554_the_mana_line_of_a_projectile_s_answer_is_marked() {
        let own = Some(OWN);
        let blow = |hp| OwnBlow::entry(&entry(WOLF, SkillHitResult::Hit, hp), own, true, true);
        let marked = |blows: &[OwnBlow]| {
            let mut recorder = bare_recorder(Vec::new());
            for (t, kind) in [(1.0, "mp_used"), (1.0, "damage"), (2.0, "mp_used")] {
                recorder.push(Event::new(t, kind));
            }
            recorder.projectile_hits(1.0, blows, &[8]);
            recorder
                .events()
                .iter()
                .map(|event| (event.t, event.kind.clone(), event.projectile))
                .collect::<Vec<_>>()
        };
        let line = |marks: [bool; 3]| {
            [(1.0, "damage"), (1.0, "mp_used"), (2.0, "mp_used")]
                .into_iter()
                .zip(marks)
                .map(|((t, kind), mark)| (t, kind.to_owned(), mark))
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(&[blow(-6).answering(true)]), line([false, true, false]));
        assert_eq!(marked(&[blow(-6)]), line([false, false, false]));
        assert_eq!(marked(&[]), line([false, false, false]));
    }
}
