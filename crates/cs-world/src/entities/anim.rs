//! ENT-050 to ENT-059 animation requests and playback.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

use cs_formats::character::{Clip, ClipTable, clips::EventKind};
use cs_profile::{
    Profile,
    engine::entities::{
        self, AnimationBinding, AnimationKind, AttackSpeed, BindingKind, ClipChoice, ClipReference,
        EntityKind, IdleJudge, MappedAction, MovingReaction, NpcAttackWhileMoving, StanceWhen, WeaponKind,
    },
};

use super::{Entity, Kind, Life};
use crate::{
    animation::{Animation, AnimationError, ControllerId, Playback, SpeedLimits, StartOptions, UpperClosing},
    effects::random::{Pcg32, streams},
    movement::Mode,
};

#[derive(Debug)]
pub struct Bindings {
    rows: Vec<AnimationBinding>,
    by_action: BTreeMap<String, Vec<usize>>,
    pub(super) actions: Vec<MappedAction>,
    pub weapons: Vec<WeaponKind>,
    pub(super) skill_weapons: Vec<WeaponKind>,
    invalid: BTreeSet<Arc<str>>,
    /// (model, action) pairs already reported as falling back to `idle` (ANI-041: logged once).
    pub(super) fell_back: BTreeSet<(Arc<str>, String)>,
    pub(super) unmapped: BTreeSet<u16>,
    random: Pcg32,
}

impl Bindings {
    pub fn new(profile: Option<&Profile>, seed: u64) -> Self {
        let rows = profile.map_or_else(Vec::new, |profile| profile.animation_bindings().to_vec());
        let mut by_action = BTreeMap::<_, Vec<_>>::new();
        for (index, row) in rows.iter().enumerate() {
            by_action.entry(row.action.clone()).or_default().push(index);
        }
        Self {
            rows,
            by_action,
            actions: profile.map_or_else(Vec::new, entities::actions),
            weapons: profile.map_or_else(Vec::new, entities::weapon_kinds),
            skill_weapons: profile.map_or_else(Vec::new, entities::skill_weapon_kinds),
            invalid: BTreeSet::new(),
            fell_back: BTreeSet::new(),
            unmapped: BTreeSet::new(),
            random: Pcg32::new(seed, streams::ENTITIES),
        }
    }

    /// Resolve the authored action variants for this loaded model, including the unarmed fallback.
    /// Smoke checks require an explicit binding even when the runtime can find a clip by convention.
    pub fn authored_clips(&mut self, entity: &super::Entity, action: &str) -> Vec<usize> {
        let Some(model) = entity.anim.model.as_ref().filter(|model| !model.placeholder) else {
            return Vec::new();
        };
        let mut state = State {
            model: Some(model.clone()),
            ..State::default()
        };
        let variants = self
            .rows
            .iter()
            .filter(|row| row.action == action)
            .map(|row| row.clips.len())
            .max()
            .unwrap_or(0);
        let mut request = Request::named(action);
        (0..variants)
            .filter_map(|variant| {
                request.variant = u16::try_from(variant).ok();
                self.lookup(&mut state, entity.binding_kind(), &request, Fallback::Authored)
                    .map(|choice| choice.clip)
            })
            .collect()
    }

    pub fn loaded_clip_name(entity: &super::Entity, clip: usize) -> Option<&str> {
        Some(&entity.anim.model.as_ref()?.clips.get(clip)?.name)
    }

    #[cfg(test)]
    pub(super) fn for_test(rows: Vec<AnimationBinding>) -> Self {
        Self::for_test_seed(rows, 0)
    }

    /// Whether the missing-clip log fired: it fires exactly when its asset is first recorded here.
    #[cfg(test)]
    pub(super) fn logged_missing(&self, asset: &str) -> bool {
        self.invalid.contains(asset)
    }

    #[cfg(test)]
    pub(super) fn for_test_seed(rows: Vec<AnimationBinding>, seed: u64) -> Self {
        let mut bindings = Self::new(None, seed);
        for (index, row) in rows.iter().enumerate() {
            bindings
                .by_action
                .entry(row.action.clone())
                .or_default()
                .push(index);
        }
        bindings.rows = rows;
        bindings
    }

    fn lookup(
        &mut self,
        state: &mut State,
        kind: AnimationKind,
        request: &Request,
        fallback: Fallback,
    ) -> Option<Choice> {
        let model = state.model.as_ref()?;
        let weapon = state
            .skill_weapon
            .as_deref()
            .filter(|_| request.skill_timing.is_some())
            .unwrap_or(&model.weapon);
        self.lookup_model(model, weapon, &mut state.cycles, kind, request, fallback)
    }

    /// Tests whether an action has a usable clip for structural content validation (TST-041).
    /// Random and cycling bindings need at least one usable choice. Idle may use the first clip.
    pub fn has_action_clip(&mut self, model: &Model, kind: BindingKind, action: &str) -> bool {
        self.lookup_model(
            model,
            &model.weapon,
            &mut BTreeMap::new(),
            kind.into(),
            &Request::named(action),
            Fallback::Check,
        )
        .is_some()
    }

    /// ENT-055: the weapon kind of a character dressed with `right` and `left` in its hands, as the binding lookup
    /// (ENT-056) reads it.
    pub fn dressed_weapon_kind(
        &self,
        right: crate::items::outfit::OutfitHand,
        left: crate::items::outfit::OutfitHand,
    ) -> &str {
        super::looks::weapon_kind_with_weight(&self.weapons, right.kind, left.kind, right.weight)
    }

    /// IWN-023 (Q-2040): the clip that variant `variant` of `action` plays for `model` drawn as `kind`, by ENT-056's
    /// lookup as a base action resolves it: the clip at `variant` in the first binding row that applies (the look's
    /// rows with its weapon, then with `none`, then rows naming no looks likewise), else a clip named
    /// `<action>_<weapon>`, then one named `<action>`, else, for another action, `idle`'s, else clip 0. A row's choice
    /// draws nothing here. `None` for a rigid model (no clips).
    pub fn variant_clip(
        &mut self,
        model: &Model,
        kind: AnimationKind,
        action: &str,
        variant: u16,
    ) -> Option<usize> {
        let mut request = Request::named(action);
        request.variant = Some(variant);
        self.lookup_model(
            model,
            &model.weapon,
            &mut BTreeMap::new(),
            kind,
            &request,
            Fallback::Base,
        )
        .map(|choice| choice.clip)
    }

    /// Q-2029 (REF-033): the clips of the binding row that a request for one of `action`'s variants reads for
    /// `model` drawn as `kind` (ENT-056): the first row, in the lookup's order, that applies and lists clips. Each is
    /// its index in the model's clip table, `None` where the table lacks it. `None` when no row applies.
    pub(super) fn action_row_clips(
        &self,
        model: &Model,
        kind: AnimationKind,
        action: &str,
    ) -> Option<Vec<Option<usize>>> {
        let weapon = model.weapon.as_ref();
        let rows = self.by_action.get(action)?;
        [
            Some((true, weapon)),
            (weapon != "none").then_some((true, "none")),
            Some((false, weapon)),
            (weapon != "none").then_some((false, "none")),
        ]
        .into_iter()
        .flatten()
        .find_map(|(specific, weapon)| {
            rows.iter()
                .filter_map(|&index| self.rows.get(index))
                .find(|row| !row.clips.is_empty() && row_matches(row, kind, model, weapon, specific))
        })
        .map(|row| {
            row.clips
                .iter()
                .map(|reference| match reference {
                    ClipReference::Index(index) => {
                        model.clips.get(usize::from(*index)).map(|_| usize::from(*index))
                    }
                    ClipReference::Name(name) => model.clips.index_of(name),
                })
                .collect()
        })
    }

    fn lookup_model(
        &mut self,
        model: &Model,
        weapon: &str,
        cycles: &mut BTreeMap<usize, usize>,
        kind: AnimationKind,
        request: &Request,
        fallback: Fallback,
    ) -> Option<Choice> {
        // ENT-056 (Q-1561): a character whose clip table is empty is rigid. It skips the lookup,
        // draws in its rest pose and logs nothing.
        if model.clips.clips().is_empty() {
            return None;
        }
        let mut action = request.name.as_ref();
        loop {
            for (specific, weapon) in [
                Some((true, weapon)),
                (weapon != "none").then_some((true, "none")),
                Some((false, weapon)),
                (weapon != "none").then_some((false, "none")),
            ]
            .into_iter()
            .flatten()
            {
                if let Some(rows) = self.by_action.get(action) {
                    for &index in rows {
                        let Some(row) = self.rows.get(index) else { continue };
                        if !row_matches(row, kind, model, weapon, specific) {
                            continue;
                        }
                        let count = row.clips.len();
                        if count == 0 {
                            continue;
                        }
                        let resolve = |reference: &ClipReference| match reference {
                            ClipReference::Index(index) => {
                                model.clips.get(usize::from(*index)).map(|_| usize::from(*index))
                            }
                            ClipReference::Name(name) => model.clips.index_of(name),
                        };
                        let variant = match (request.variant, row.choice) {
                            (Some(variant), _) => Some(usize::from(variant)),
                            (None, ClipChoice::First) => Some(0),
                            (None, _) if fallback == Fallback::Check => Some(0),
                            // ENT-056 (Q-1561): a random row draws among its clips that are in
                            // the table.
                            (None, ClipChoice::Random) => {
                                let present: Vec<bool> =
                                    row.clips.iter().map(|clip| resolve(clip).is_some()).collect();
                                draw(&mut self.random, row.weights.as_deref(), &present)
                            }
                            (None, ClipChoice::Cycle) => Some(*cycles.get(&index).unwrap_or(&0)),
                        };
                        let Some(variant) = variant else {
                            if fallback != Fallback::Check
                                && row.clips.iter().all(|clip| resolve(clip).is_none())
                                && self.invalid.insert(Arc::clone(&model.asset))
                            {
                                tracing::warn!(asset = %model.asset, action, "entity animation references a missing clip");
                            }
                            continue;
                        };
                        let clip = if fallback == Fallback::Check && row.choice != ClipChoice::First {
                            row.clips.iter().enumerate().find_map(|(index, clip)| {
                                let reachable = row.weights.as_ref().is_none_or(|weights| {
                                    weights.get(index).is_some_and(|&weight| weight > 0)
                                });
                                reachable.then(|| resolve(clip)).flatten()
                            })
                        } else {
                            row.clips.get(variant % count).and_then(resolve)
                        };
                        if let Some(clip) = clip {
                            if fallback != Fallback::Check
                                && request.variant.is_none()
                                && row.choice == ClipChoice::Cycle
                            {
                                cycles.insert(index, (variant + 1) % count);
                            }
                            return Some(Choice {
                                clip,
                                requested_action: action == request.name.as_ref(),
                                blend: row.blend,
                                upper: row.upper,
                                redraw: row.choice != ClipChoice::First,
                            });
                        }
                        // ENT-056 (Q-1561): logged once per asset, only when no clip of the row
                        // is in the table.
                        if fallback != Fallback::Check
                            && row.clips.iter().all(|clip| resolve(clip).is_none())
                            && self.invalid.insert(Arc::clone(&model.asset))
                        {
                            tracing::warn!(asset = %model.asset, action, "entity animation references a missing clip");
                        }
                    }
                }
            }
            if fallback == Fallback::Authored {
                return None;
            }
            if let Some(clip) = model
                .clips
                .index_of(&format!("{action}_{weapon}"))
                .or_else(|| model.clips.index_of(action))
            {
                return Some(Choice {
                    clip,
                    requested_action: action == request.name.as_ref(),
                    blend: None,
                    upper: false,
                    redraw: false,
                });
            }
            if fallback == Fallback::Base && action != "idle" {
                if self
                    .fell_back
                    .insert((Arc::clone(&model.asset), action.to_owned()))
                {
                    tracing::warn!(
                        asset = %model.asset,
                        action,
                        weapon,
                        "no animation binding or clip for this action; playing idle (ANI-041)"
                    );
                }
                action = "idle";
            } else {
                let allow_first = match fallback {
                    Fallback::Overlay => false,
                    Fallback::Check => action == "idle",
                    Fallback::Authored => false,
                    Fallback::Base | Fallback::Death => true,
                };
                return (allow_first && model.clips.get(0).is_some()).then_some(Choice {
                    clip: 0,
                    requested_action: false,
                    blend: None,
                    upper: false,
                    redraw: false,
                });
            }
        }
    }
}

/// ENT-056: whether binding `row` applies to `model` drawn as `kind` holding `weapon`: its weapon and kind match, and
/// in the `specific` pass it names the model's look, otherwise it names no looks.
fn row_matches(
    row: &AnimationBinding,
    kind: AnimationKind,
    model: &Model,
    weapon: &str,
    specific: bool,
) -> bool {
    row.weapon == weapon
        && row.kind.contains(&kind)
        && match &row.looks {
            Some(looks) => specific && model.look.is_some_and(|look| looks.contains(&look)),
            None => !specific,
        }
}

/// ENT-056 (Q-1561): a random row's draw among its clips that are in the table (`present`), by
/// their weights (absent: equal). None when no such clip can be drawn. With every clip present,
/// this is the plain draw over the whole row.
fn draw(random: &mut Pcg32, weights: Option<&[u16]>, present: &[bool]) -> Option<usize> {
    let weight = |index: usize| match (present.get(index), weights) {
        (Some(true), None) => 1,
        (Some(true), Some(weights)) => weights.get(index).copied().map_or(0, u32::from),
        _ => 0,
    };
    let total: u32 = (0..present.len()).map(weight).sum();
    if total == 0 {
        return None;
    }
    let mut draw = random.integer(total);
    (0..present.len()).find(|&index| {
        let weight = weight(index);
        if draw < weight {
            true
        } else {
            draw -= weight;
            false
        }
    })
}

#[derive(Debug, Clone)]
pub struct Model {
    pub asset: Arc<str>,
    pub clips: Arc<ClipTable>,
    pub look: Option<u32>,
    pub weapon: Arc<str>,
    pub upper: bool,
    pub placeholder: bool,
    pub turns: bool,
    pub scale: f32,
    pub remove_on_death: bool,
}

/// Q-2029 (REF-033): a capture replay's pin of an entity's `idle`: the entity plays the clip at `variant` of its
/// `idle` binding row (ENT-056) alone, looped, with no draw among the row's clips, and from `at` on its frame follows
/// the time: it shows `frame` at `at`. Nothing pins an entity outside a capture replay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IdlePin {
    /// The index into the clip list of the entity's `idle` binding row.
    pub variant: u16,
    /// The frame shown at `at`, counted from the clip's first frame.
    pub frame: f32,
    /// The time, on the clock of the entity's animation frames (`now`), at which the clip shows `frame`; `None` plays
    /// the clip from its start as it comes, unphased.
    pub at: Option<f64>,
}

impl IdlePin {
    /// The timeline frame `clip` shows at `now`: its first frame plus `frame` at `at`, moving on at the clip's rate
    /// and wrapping over its length (a clip whose end does not follow its start shows its first frame). `None` when
    /// the pin is unphased.
    pub fn timeline_frame(&self, clip: &Clip, now: f64) -> Option<f32> {
        let at = self.at?;
        let length = f64::from(clip.end - clip.start).max(0.0);
        let mut offset = f64::from(self.frame) + f64::from(clip.rate) * (now - at);
        if length == 0.0 {
            offset = 0.0;
        } else if !(0.0..=length).contains(&offset) {
            offset = offset.rem_euclid(length);
        }
        Some((f64::from(clip.start) + offset) as f32)
    }
}

#[derive(Debug, Clone)]
pub(super) struct Request {
    pub name: Arc<str>,
    pub variant: Option<u16>,
    pub cast: bool,
    pub attack_period: Option<f32>,
    pub attack: bool,
    pub predicted: bool,
    /// ENT-060 (Q-2289): the own entity's swing chain holds this swing, so when it ends while the entity is
    /// `stopped` the animation update starts the next one on that frame (see [`State::chain`]).
    repeat: bool,
    /// ENT-060 (Q-2289): the own swing was started by the interval, or repeats one that was; only such a swing
    /// repeats, so a movement or stop command's swing that plays when the interval passes is not taken up.
    pub interval: bool,
    pub skill_timing: Option<(f64, Option<f32>)>,
    melee_target: Option<super::EntityId>,
    /// ENT-050, SKC-057 (Q-2289, Q-2334): a main cast's skill action that stops no movement
    /// ([`super::EntityStore::play_moving_skill_action`]).
    keeps_moving: bool,
}

impl Request {
    pub fn named(name: impl Into<Arc<str>>) -> Self {
        Self {
            name: name.into(),
            variant: None,
            cast: false,
            attack_period: None,
            attack: false,
            predicted: false,
            repeat: false,
            interval: false,
            skill_timing: None,
            melee_target: None,
            keeps_moving: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Choice {
    clip: usize,
    requested_action: bool,
    blend: Option<f32>,
    upper: bool,
    redraw: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fallback {
    Authored,
    Base,
    Overlay,
    Death,
    Check,
}

#[derive(Debug)]
pub(super) struct Overlay {
    request: Request,
    choice: Choice,
    pub serial: u64,
    pub hit: bool,
    pub upper: bool,
    while_moving: bool,
    /// ENT-050, SKC-057 (Q-2289, Q-2334): a skill action started on the main controller while moving, with the
    /// displayed movement state it started in. Moving on in that state does not end it; for a remote character the
    /// next change of the state (stopped, walking, running, walking back), whatever its cause, does. The own entity's
    /// is ended by the client (SKC-057).
    through_moving: Option<Mode>,
    started: bool,
    /// ENT-060 (Q-2292): the time a reaction on the own entity started; a movement command on that frame does not
    /// replace it.
    struck_at: Option<f64>,
}

/// ENT-060 (Q-2292): an upper-body reaction over the own swing on the main controller (`under`), which plays on
/// under it.
#[derive(Debug)]
struct Reaction {
    under: u64,
    overlay: Overlay,
}

#[derive(Debug)]
struct PendingSkill {
    request: Request,
    fallback: Option<Arc<str>>,
    serial: u64,
}

#[derive(Debug, Default)]
pub(super) struct State {
    pub model: Option<Model>,
    pub skill_weapon: Option<Arc<str>>,
    cycles: BTreeMap<usize, usize>,
    pub overlay: Option<Overlay>,
    reaction: Option<Reaction>,
    pending_skill: Option<PendingSkill>,
    serial: u64,
    base: Option<(&'static str, Choice)>,
    base_last_judged_loop: u64,
    base_ended: bool,
    pub judge_base: bool,
    /// INP-093, ANI-002 (Q-2330): the moving state the own player's movement set and took back in its last frame (a
    /// held key's command against an obstacle); the next update starts its moving base action before the stopped
    /// one.
    pub passed_moving: Option<Mode>,
    main_casting: bool,
    skill_strike_hit: Option<u64>,
    main_overlay_played: bool,
    pub form: bool,
    form_changed: bool,
    pub target: Option<super::EntityId>,
    pub hostile_target: bool,
    pub reset: bool,
    pub sitting: bool,
    /// Q-2029 (REF-033): a capture replay's pin of the `idle` clip and its phase.
    idle_pin: Option<IdlePin>,
    pub death_started: bool,
    pub last_attack: Option<f64>,
    pub last_strike: Option<f64>,
    /// TST-050 (sequence trace): the last model attach, for the trace of a redress in the middle of an action.
    redress: Option<Redress>,
    /// TST-051 (Q-2552): the clips the own entity's next swings play, by their index in the swing's binding row, each
    /// taken by the swing that starts with it ([`super::EntityStore::fix_own_swing_clips`]). Empty, the swings draw.
    swing_clips: VecDeque<u16>,
}

/// TST-051 (Q-2562): the own swing while moving, whose single clip is the same for every weapon: a replay's fixed
/// swing clips pass it by ([`super::EntityStore::fix_own_swing_clips`]).
const MOVING_SWING: &str = "attack_moving";

/// TST-050 (sequence trace): a model attach ([`Entity::attach_model`]): how many there have been, whether the
/// controllers kept their state (ENT-091), whether the look or the weapon kind changed, and the overlay's serial
/// before and after it.
#[derive(Debug, Clone, PartialEq)]
struct Redress {
    count: u64,
    preserve: bool,
    reselect: bool,
    weapon: Arc<str>,
    placeholder: bool,
    overlay: [Option<u64>; 2],
}

impl State {
    pub(super) fn reset_for_corpse(&mut self) {
        self.death_started = false;
        self.reset = true;
    }

    pub(super) fn base_reset(&mut self, snap: bool) {
        self.overlay = None;
        self.reaction = None;
        self.pending_skill = None;
        self.base = None;
        self.main_overlay_played = false;
        self.death_started = false;
        self.reset = snap;
    }

    pub(super) fn set_form(&mut self, form: bool) {
        if self.form != form {
            self.form = form;
            self.form_changed = true;
            self.base = None;
            if form && self.posture_transition() {
                self.overlay = None;
            }
        }
    }

    fn skill_request(&mut self, serial: u64) -> Option<&mut Request> {
        self.overlay
            .as_mut()
            .filter(|overlay| overlay.serial == serial)
            .map(|overlay| &mut overlay.request)
            .or_else(|| {
                self.pending_skill
                    .as_mut()
                    .filter(|pending| pending.serial == serial)
                    .map(|pending| &mut pending.request)
            })
    }

    pub(super) fn pending_hit(&self) -> Option<u64> {
        let overlay = self.overlay.as_ref()?;
        let clip = self.model.as_ref()?.clips.get(overlay.choice.clip)?;
        (!self.model.as_ref()?.placeholder
            && !overlay.hit
            && clip
                .events
                .iter()
                .any(|event| event.kind == EventKind::Hit0 && clip.contains(event.frame)))
        .then_some(overlay.serial)
    }

    pub(super) fn pending_predicted_hit(&self) -> Option<u64> {
        self.overlay
            .as_ref()
            .filter(|overlay| overlay.request.predicted)?;
        self.pending_hit()
    }

    /// ENT-060 (Q-2289): the own swing chain holds the overlay with `serial`, and no other.
    pub(super) fn chain(&mut self, serial: Option<u64>) {
        if let Some(overlay) = &mut self.overlay {
            overlay.request.repeat = serial == Some(overlay.serial);
        }
    }

    /// ENT-060: ends the own entity's playing swing, on either controller and its closing included (the upper body
    /// clears with its overlay), as a command that changes the movement state does (Q-2289). With `reaction`,
    /// auto-attack's cut also ends an own reaction on the upper body, over the swing or in its place (Q-2316).
    /// Returns the ended swing's serial, whose pending strike the caller leaves to the next `hit0` (Q-2319).
    pub(super) fn cut_own_swing(&mut self, reaction: bool) -> Option<u64> {
        let swing = self.swing_serial();
        if swing.is_some()
            || reaction
                && self
                    .overlay
                    .as_ref()
                    .is_some_and(|overlay| overlay.upper && overlay.struck_at.is_some())
        {
            self.overlay = None;
        }
        if reaction {
            self.reaction = None;
        }
        swing
    }

    /// The serial of the overlay when it is a swing (`attack` or `attack_moving`), whether or not starting or ending a
    /// movement ends it this frame (ENT-050).
    pub(super) fn swing_serial(&self) -> Option<u64> {
        self.overlay
            .as_ref()
            .filter(|overlay| matches!(overlay.request.name.as_ref(), "attack" | "attack_moving"))
            .map(|overlay| overlay.serial)
    }

    /// ENT-060 (Q-2292): whether the overlay is a reaction on the own entity that started at `now`.
    pub(super) fn struck_at(&self, now: f64) -> bool {
        self.overlay
            .as_ref()
            .is_some_and(|overlay| overlay.struck_at == Some(now))
    }

    /// ENT-060 (Q-2292): a reaction outlives the swing it plays over by taking the overlay's place; another overlay
    /// in the swing's place ends it.
    fn settle_reaction(&mut self) {
        if self.reaction.as_ref().is_some_and(|reaction| {
            self.overlay.as_ref().map(|overlay| overlay.serial) != Some(reaction.under)
        }) && let Some(reaction) = self.reaction.take()
            && self.overlay.is_none()
        {
            self.overlay = Some(reaction.overlay);
        }
    }

    /// ENT-060 (Q-2289): the serial of the overlay when it is an own swing the interval started, or a repeat of one.
    pub(super) fn interval_swing(&self) -> Option<u64> {
        self.overlay
            .as_ref()
            .filter(|overlay| overlay.request.interval)
            .map(|overlay| overlay.serial)
    }

    /// The serial of the overlay the own swing chain holds, when one plays.
    pub(super) fn chained(&self) -> Option<u64> {
        self.overlay
            .as_ref()
            .filter(|overlay| overlay.request.repeat)
            .map(|overlay| overlay.serial)
    }

    pub fn posture_transition(&self) -> bool {
        self.overlay
            .as_ref()
            .is_some_and(|overlay| matches!(overlay.request.name.as_ref(), "sit_down" | "stand_up"))
    }
}

impl Overlay {
    pub(super) fn cast(&self) -> bool {
        self.request.cast
    }
}

impl super::EntityStore {
    pub fn play_skill_action(
        &mut self,
        id: super::EntityId,
        action: Option<&str>,
        fallback: Option<&str>,
        duration: Option<f32>,
        now: f64,
    ) -> Option<u64> {
        self.start_skill_action(id, action, fallback, duration, now, false)
    }

    /// ENT-050, SKC-050, SKC-057 (Q-2289, Q-2334): a character's main cast's action under
    /// `skills.busy_through_action`, which stops no movement. Started while the character moves, with no upper-body
    /// row or range to play it on, it plays on the main controller, the whole body, from its first frame while the
    /// character keeps moving; moving on in the displayed movement state it started in does not end it. For a remote
    /// character the next change of that state (stopped, walking, running, walking back) ends it, whatever its cause,
    /// when its clip has not ended first; a character already moving when it starts has made no change. The own
    /// entity's is not ended by a change of its displayed state: the client ends it, with the main cast, at the change
    /// in the player's movement, which may change the state twice in a frame (INP-093), and not at a stop the cast
    /// itself makes (SKC-057). Otherwise as [`Self::play_skill_action`].
    pub fn play_moving_skill_action(
        &mut self,
        id: super::EntityId,
        action: Option<&str>,
        fallback: Option<&str>,
        duration: Option<f32>,
        now: f64,
    ) -> Option<u64> {
        self.start_skill_action(id, action, fallback, duration, now, true)
    }

    fn start_skill_action(
        &mut self,
        id: super::EntityId,
        action: Option<&str>,
        fallback: Option<&str>,
        duration: Option<f32>,
        now: f64,
        keeps_moving: bool,
    ) -> Option<u64> {
        let entity = self.records.get_mut(&id)?;
        if entity.life != Life::Alive {
            return None;
        }
        let action = action.or(fallback)?;
        let fallback = fallback.filter(|&fallback| fallback != action).map(Arc::from);
        let mut request = Request::named(action);
        request.cast = true;
        request.skill_timing = Some((now, duration));
        request.keeps_moving = keeps_moving;
        if entity.anim.model.as_ref().is_none_or(|model| model.placeholder) {
            entity.anim.serial = entity.anim.serial.wrapping_add(1);
            let serial = entity.anim.serial;
            entity.anim.pending_skill = Some(PendingSkill {
                request,
                fallback,
                serial,
            });
            return Some(serial);
        }
        entity.skill_overlay(&mut self.bindings, request, fallback)
    }

    pub fn update_main_casts(&mut self, casting: impl IntoIterator<Item = super::EntityId>) {
        for entity in self.records.values_mut() {
            entity.anim.main_casting = false;
        }
        for id in casting {
            if let Some(entity) = self.records.get_mut(&id) {
                entity.anim.main_casting = true;
            }
        }
    }

    pub fn set_skill_strike_target(
        &mut self,
        id: super::EntityId,
        serial: u64,
        target: Option<super::EntityId>,
    ) {
        if let Some(request) = self
            .records
            .get_mut(&id)
            .and_then(|entity| entity.anim.skill_request(serial))
        {
            request.melee_target = target;
        }
    }

    pub fn skill_struck_at_hit(&self, id: super::EntityId, serial: u64) -> bool {
        self.get(id)
            .is_some_and(|entity| entity.anim.skill_strike_hit == Some(serial))
    }

    pub fn retime_skill_action(&mut self, id: super::EntityId, serial: u64, duration: f32) {
        if let Some((_, time)) = self
            .records
            .get_mut(&id)
            .and_then(|entity| entity.anim.skill_request(serial))
            .and_then(|request| request.skill_timing.as_mut())
        {
            *time = Some(duration);
        }
    }

    pub fn end_skill_action(&mut self, id: super::EntityId, serial: u64) {
        if let Some(entity) = self.records.get_mut(&id) {
            if entity
                .anim
                .overlay
                .as_ref()
                .is_some_and(|overlay| overlay.serial == serial)
            {
                entity.anim.overlay = None;
            }
            if entity
                .anim
                .pending_skill
                .as_ref()
                .is_some_and(|pending| pending.serial == serial)
            {
                entity.anim.pending_skill = None;
            }
        }
    }

    pub fn skill_hit_pending(&self, id: super::EntityId, serial: u64) -> bool {
        self.get(id).is_some_and(|entity| {
            entity.anim.pending_hit() == Some(serial)
                || entity
                    .anim
                    .pending_skill
                    .as_ref()
                    .is_some_and(|pending| pending.serial == serial)
        })
    }

    pub fn skill_action_active(&self, id: super::EntityId, serial: u64) -> bool {
        self.get(id).is_some_and(|entity| {
            entity.life == Life::Alive
                && entity
                    .anim
                    .overlay
                    .as_ref()
                    .is_some_and(|overlay| overlay.serial == serial)
        })
    }

    /// SKC-051, SKC-057 (Q-2442): the moment the skill action `serial` of `id` shows its last frame: its start, its
    /// opening blend and its stretched duration (its clip's own length when it is not stretched). A release that
    /// replaces it and the blend back into the stance come after it. `None` when it is not playing.
    pub fn skill_action_end(&self, id: super::EntityId, serial: u64) -> Option<f64> {
        let entity = self.get(id).filter(|entity| entity.life == Life::Alive)?;
        let overlay = entity
            .anim
            .overlay
            .as_ref()
            .filter(|overlay| overlay.serial == serial)?;
        let (start, duration) = overlay.request.skill_timing?;
        let clip = entity.anim.model.as_ref()?.clips.get(overlay.choice.clip)?;
        let length = match duration {
            Some(duration) => duration,
            None if clip.rate > 0.0 => (clip.end - clip.start).abs() / clip.rate,
            None => return None,
        };
        let blend = overlay.choice.blend.unwrap_or(clip.blend_time);
        Some(start + f64::from(blend) + f64::from(length))
    }

    pub fn react_to_skill(&mut self, id: super::EntityId) {
        if let Some(entity) = self.records.get_mut(&id)
            && entity.life == Life::Alive
            && !entity.anim.overlay.as_ref().is_some_and(Overlay::cast)
        {
            entity.overlay(&mut self.bindings, Request::named("hit"));
        }
    }

    pub fn leave_skill_sit(&mut self, id: super::EntityId) {
        if self.own == Some(id)
            && let Some(entity) = self.records.get_mut(&id)
        {
            entity.state &= !super::state::SITTING;
            entity.anim.sitting = false;
        }
    }

    /// TST-051 (Q-2552): a played sequence's runner, playing a row again with a take's swing clips: the own entity's
    /// next swings (`attack` and `shoot`) play the clips at `variants` of their binding rows (ENT-056), one each in
    /// their order, and draw nothing; a swing past them draws as always. TST-051 (Q-2562): a swing while moving
    /// (`attack_moving`) has a single clip, the same for every weapon, so it takes none of them and plays its own. A swing that does not
    /// start takes none, and one looked up again (a redress, ENT-091) keeps its own. A runner hook only: play never
    /// sets it, and the client in play always draws (Q-2376). Returns whether the store holds the own entity.
    pub fn fix_own_swing_clips(&mut self, variants: impl IntoIterator<Item = u16>) -> bool {
        let Some(own) = self.own.and_then(|id| self.records.get_mut(&id)) else {
            return false;
        };
        own.anim.swing_clips = variants.into_iter().collect();
        true
    }

    /// Q-2029 (REF-033): pins entity `id`'s `idle` to `pin` from its next animation update ([`IdlePin`]); `None`
    /// lifts the pin, and the idle draws again. A pin of another clip than before has the idle looked up again.
    /// Returns whether the store holds the entity.
    pub fn pin_idle(&mut self, id: super::EntityId, pin: Option<IdlePin>) -> bool {
        let Some(entity) = self.records.get_mut(&id) else {
            return false;
        };
        if entity.anim.idle_pin.map(|pin| pin.variant) != pin.map(|pin| pin.variant) {
            entity.anim.base = None;
        }
        entity.anim.idle_pin = pin;
        true
    }

    /// Q-2029 (REF-033): the clip table of entity `id`'s loaded look and the clips of the `idle` binding row a pin
    /// plays from ([`Bindings::action_row_clips`]). `None` while the entity has no look loaded (or only a
    /// placeholder), and when no row binds its idle.
    pub fn idle_clips(&self, id: super::EntityId) -> Option<(Arc<ClipTable>, Vec<Option<usize>>)> {
        let entity = self.records.get(&id)?;
        let model = entity.anim.model.as_ref().filter(|model| !model.placeholder)?;
        let clips = self
            .bindings
            .action_row_clips(model, entity.binding_kind(), "idle")?;
        Some((Arc::clone(&model.clips), clips))
    }

    pub fn face_skill(&mut self, id: super::EntityId, point: glam::Vec3) -> Option<f32> {
        let entity = self.records.get_mut(&id).filter(|entity| entity.traits.turns)?;
        let delta = point - entity.motion.displayed.position;
        if delta.x == 0.0 && delta.z == 0.0 {
            return None;
        }
        let heading = delta.x.atan2(delta.z);
        entity.motion.request_heading(heading);
        Some(heading)
    }
}

impl Entity {
    /// The layers of ENT-050 as last chosen, for diagnostics: the base action, and the overlay's
    /// action with whether it plays on the upper body.
    pub fn animation_layers(&self) -> (Option<&'static str>, Option<(&str, bool)>) {
        (
            self.anim.base.map(|(name, _)| name),
            self.anim
                .overlay
                .as_ref()
                .map(|overlay| (overlay.request.name.as_ref(), overlay.upper)),
        )
    }

    /// TST-050 (sequence trace): the overlay playing, its name, serial, controller and ENT-060 flags (`repeat`: the own
    /// swing chain holds it; `interval`: the interval started it), and the model's weapon kind, as one trace field.
    pub fn overlay_trace(&self) -> String {
        let weapon = self
            .anim
            .model
            .as_ref()
            .map_or("-", |model| model.weapon.as_ref());
        match &self.anim.overlay {
            Some(overlay) => format!(
                "overlay {} serial {} upper {} repeat {} interval {} predicted {} started {} weapon {weapon}",
                overlay.request.name,
                overlay.serial,
                overlay.upper,
                overlay.request.repeat,
                overlay.request.interval,
                overlay.request.predicted,
                overlay.started,
            ),
            None => format!("overlay none weapon {weapon}"),
        }
    }

    /// TST-050 (sequence trace): the last model attach as one trace field: its count, `preserve` (ENT-091: the
    /// controllers kept their state), whether the look or weapon kind changed, the weapon kind, a placeholder, and the
    /// overlay's serial before and after it.
    pub fn redress_trace(&self) -> String {
        match &self.anim.redress {
            Some(redress) => format!(
                "redress {} preserve {} reselect {} weapon {} placeholder {} overlay {:?} -> {:?}",
                redress.count,
                redress.preserve,
                redress.reselect,
                redress.weapon,
                redress.placeholder,
                redress.overlay[0],
                redress.overlay[1],
            ),
            None => "redress none".to_owned(),
        }
    }

    /// The serial of the overlay playing: a new overlay has a new one, the next swing of the own chain included
    /// (ENT-060), though it starts on the frame the last one ends under the same action name.
    pub fn animation_overlay_serial(&self) -> Option<u64> {
        self.anim.overlay.as_ref().map(|overlay| overlay.serial)
    }

    /// Whether the sitting action resolved to a clip in the current model.
    pub fn has_sitting_pose(&self) -> bool {
        self.anim
            .base
            .is_some_and(|(action, choice)| action == "sitting" && choice.requested_action)
    }

    fn binding_kind(&self) -> AnimationKind {
        if self.anim.model.as_ref().is_some_and(|model| model.placeholder) {
            return AnimationKind::Placeholder;
        }
        match self.kind {
            Kind::Player if self.anim.form => AnimationKind::Form,
            Kind::Player => AnimationKind::Player,
            Kind::Npc => AnimationKind::Npc,
            Kind::Monster => AnimationKind::Monster,
            Kind::Item => AnimationKind::Placeholder,
        }
    }

    pub(super) fn action_kind(&self) -> Option<EntityKind> {
        Some(match self.kind {
            Kind::Player => EntityKind::Player,
            Kind::Npc => EntityKind::Npc,
            Kind::Monster => EntityKind::Monster,
            Kind::Item => return None,
        })
    }

    pub(super) fn whole_attack_while_moving(&self) -> bool {
        self.kind.is_npc() && self.npc_attack_while_moving == NpcAttackWhileMoving::Whole
    }

    pub(super) fn overlay(&mut self, bindings: &mut Bindings, mut request: Request) -> Option<u64> {
        if self.anim.form && matches!(request.name.as_ref(), "sit_down" | "sitting" | "stand_up") {
            return None;
        }
        // TST-051 (Q-2552): a swing of a replay with a take's clips plays the next one given, and draws nothing.
        // Q-2562: a swing while moving has one clip, so it takes none.
        let fixed = request.attack
            && request.name.as_ref() != MOVING_SWING
            && request.variant.is_none()
            && !self.anim.swing_clips.is_empty();
        if fixed {
            request.variant = self.anim.swing_clips.front().copied();
        }
        let kind = self.binding_kind();
        let choice = bindings.lookup(&mut self.anim, kind, &request, Fallback::Overlay)?;
        let moving = self.motion.displayed.movement != Mode::Stopped;
        let whole_attack = moving && request.name.as_ref() == "attack" && self.whole_attack_while_moving();
        let upper = moving
            && !whole_attack
            && choice.upper
            && self.anim.model.as_ref().is_some_and(|model| model.upper);
        // ENT-050, SKC-057 (Q-2289, Q-2334): a main cast's skill action that stops no movement plays on the main
        // controller instead, until the displayed movement state it starts in changes.
        let whole_skill = moving && !upper && !whole_attack && request.keeps_moving;
        // ENT-050: an overlay that can play neither on the main controller nor on the upper body
        // while the character is moving is not started; another skill's action is no exception.
        if moving && !upper && !whole_attack && !whole_skill {
            return None;
        }
        let state = self.motion.displayed.movement;
        if fixed {
            self.anim.swing_clips.pop_front();
        }
        let serial = self.start_overlay(request, choice, upper, whole_attack);
        if let Some(overlay) = &mut self.anim.overlay {
            overlay.through_moving = whole_skill.then_some(state);
        }
        Some(serial)
    }

    fn start_overlay(&mut self, request: Request, choice: Choice, upper: bool, while_moving: bool) -> u64 {
        let overlay = self.new_overlay(request, choice, upper, while_moving);
        let serial = overlay.serial;
        self.anim.overlay = Some(overlay);
        serial
    }

    fn new_overlay(&mut self, request: Request, choice: Choice, upper: bool, while_moving: bool) -> Overlay {
        self.anim.serial = self.anim.serial.wrapping_add(1);
        Overlay {
            request,
            choice,
            serial: self.anim.serial,
            hit: false,
            upper,
            while_moving,
            through_moving: None,
            started: false,
            struck_at: None,
        }
    }

    /// ENT-062; for the own entity `own` is the time (ENT-060, Q-2292): a reaction over its swing on the main
    /// controller plays on the upper body without ending the swing, and ends its repeat.
    pub(super) fn strike_reaction(
        &mut self,
        bindings: &mut Bindings,
        action: &str,
        policy: MovingReaction,
        own: Option<f64>,
    ) {
        let started = self.anim.serial;
        let moving = self.motion.displayed.movement != Mode::Stopped;
        let overlay = self.anim.overlay.as_ref();
        let attack_overlay = overlay
            .is_some_and(|overlay| matches!(overlay.request.name.as_ref(), "attack" | "attack_moving"));
        if policy == MovingReaction::UpperAlways && (self.sitting() || self.anim.main_casting) {
            return;
        }
        let can_try_upper = match policy {
            MovingReaction::UpperAlways => overlay.is_none() || attack_overlay,
            MovingReaction::Upper => moving && overlay.is_none(),
            MovingReaction::None => false,
        };
        if can_try_upper && self.anim.model.as_ref().is_some_and(|model| model.upper) {
            let request = Request::named(action);
            let kind = self.binding_kind();
            let Some(choice) = bindings.lookup(&mut self.anim, kind, &request, Fallback::Overlay) else {
                return;
            };
            if choice.upper
                && own.is_some()
                && let Some(swing) = self.anim.overlay.as_mut().filter(|overlay| {
                    !overlay.upper && matches!(overlay.request.name.as_ref(), "attack" | "attack_moving")
                })
            {
                swing.request.repeat = false;
                let under = swing.serial;
                let overlay = self.new_overlay(request, choice, true, false);
                self.anim.reaction = Some(Reaction { under, overlay });
                return;
            }
            if choice.upper {
                self.start_overlay(request, choice, true, false);
            } else if !moving && self.anim.overlay.is_none() {
                self.start_overlay(request, choice, false, false);
            }
        } else if !moving && overlay.is_none() {
            self.overlay(bindings, Request::named(action));
        }
        if self.anim.serial != started
            && let Some(overlay) = &mut self.anim.overlay
            && overlay.serial == self.anim.serial
        {
            overlay.struck_at = own;
        }
    }

    fn skill_overlay(
        &mut self,
        bindings: &mut Bindings,
        mut request: Request,
        fallback: Option<Arc<str>>,
    ) -> Option<u64> {
        self.overlay(bindings, request.clone()).or_else(|| {
            request.name = fallback?;
            self.overlay(bindings, request)
        })
    }

    pub(super) fn attach_model(&mut self, bindings: &mut Bindings, model: Model, preserve: bool) {
        let reselect = self
            .anim
            .model
            .as_ref()
            .is_none_or(|old| old.look != model.look || old.weapon != model.weapon);
        let ready = !model.placeholder;
        let before = self.anim.overlay.as_ref().map(|overlay| overlay.serial);
        let traced = (Arc::clone(&model.weapon), model.placeholder);
        self.anim.model = Some(model);
        if reselect {
            self.anim.base = None;
        }
        let form_changed = std::mem::take(&mut self.anim.form_changed);
        if !preserve {
            self.anim.reset = true;
            self.anim.death_started = false;
            self.anim.base = None;
        }
        if (!preserve || form_changed)
            && let Some(overlay) = self.anim.overlay.take()
            && self.overlay(bindings, overlay.request).is_some()
            && let Some(active) = &mut self.anim.overlay
        {
            active.serial = overlay.serial;
            active.hit = overlay.hit;
        }
        if ready
            && let Some(pending) = self.anim.pending_skill.take()
            && self
                .skill_overlay(bindings, pending.request, pending.fallback)
                .is_some()
            && let Some(overlay) = &mut self.anim.overlay
        {
            overlay.serial = pending.serial;
        }
        let (weapon, placeholder) = traced;
        self.anim.redress = Some(Redress {
            count: self.anim.redress.as_ref().map_or(1, |last| last.count + 1),
            preserve,
            reselect,
            weapon,
            placeholder,
            overlay: [before, self.anim.overlay.as_ref().map(|overlay| overlay.serial)],
        });
    }

    pub(super) fn advance_animation(
        &mut self,
        bindings: &mut Bindings,
        runtime: &mut Animation<'_>,
        frame: AnimationFrame,
        sounds: &mut Vec<super::sound::Event>,
        stunned_action: Option<&Arc<str>>,
    ) -> Result<AnimationStep, AnimationError> {
        let kind = self.binding_kind();
        let mut step = AnimationStep::default();
        runtime.set_upper_closing(frame.upper_closing);
        let moving = self.motion.displayed.movement != Mode::Stopped && !(self.anim.form && self.sitting());
        let reset = std::mem::take(&mut self.anim.reset);
        let dying =
            self.death.started.is_some() && matches!(self.life, Life::Dying | Life::Corpse | Life::Removing);
        let mut base = None;
        let mut action = super::sound::Action::Other;
        let mut speed = 1.0;
        if dying {
            self.anim.overlay = None;
            self.anim.reaction = None;
            runtime.clear_upper();
            if !self.anim.death_started {
                let mut request = Request::named("die");
                request.variant = self
                    .death
                    .variant()
                    .or_else(|| (self.life != Life::Dying).then_some(0));
                if let Some(choice) = bindings.lookup(&mut self.anim, kind, &request, Fallback::Death) {
                    runtime.start_main(choice.clip, options(choice, reset, true, true))?;
                    if self.life != Life::Dying {
                        runtime.hold_last_frame()?;
                    }
                }
                self.anim.death_started = true;
            }
            if self.life != Life::Dying {
                return Ok(step);
            }
            action = super::sound::Action::Dying;
        } else {
            let posture = self.sitting();
            let sitting = posture && !self.anim.form;
            if self.life == Life::Alive
                && !self.anim.form
                && self.anim.sitting != posture
                && !moving
                && !reset
                && self
                    .anim
                    .overlay
                    .as_ref()
                    .is_none_or(|overlay| overlay.request.skill_timing.is_none())
            {
                self.overlay(
                    bindings,
                    Request::named(if sitting { "sit_down" } else { "stand_up" }),
                );
            }
            self.anim.sitting = posture;
            let state = self.motion.displayed.movement;
            // INP-093 (Q-2330): a moving state set and taken back in the frame's movement is a start and a stop of the
            // movement: both start their base action (ENT-051, ANI-002), the moving one first.
            let passed = std::mem::take(&mut self.anim.passed_moving)
                .filter(|mode| *mode != Mode::Stopped && !moving && self.life == Life::Alive);
            if self.anim.overlay.as_ref().is_some_and(|overlay| {
                if let Some(started) = overlay.through_moving {
                    // ENT-050 (Q-2334): the next change of the displayed movement state ends it, whatever its cause.
                    // The own player's is ended by the client at the change in its movement (SKC-057).
                    !frame.own && state != started
                } else if overlay.while_moving {
                    !moving
                } else {
                    // ENT-050: starting to move ends an overlay on the main controller.
                    (moving || passed.is_some()) && !overlay.upper
                }
            }) {
                self.anim.overlay = None;
            }
            let stunned = stunned_action.filter(|_| self.stunned());
            if let Some(stunned) = stunned {
                if self
                    .anim
                    .overlay
                    .as_ref()
                    .is_none_or(|overlay| overlay.request.name != *stunned)
                {
                    self.anim.overlay = None;
                    self.overlay(bindings, Request::named(Arc::clone(stunned)));
                }
            } else if self
                .anim
                .overlay
                .as_ref()
                .is_some_and(|overlay| Some(&overlay.request.name) == stunned_action)
            {
                self.anim.overlay = None;
            }
            self.anim.settle_reaction();
            let main_overlay = self.anim.overlay.as_ref().is_some_and(|overlay| !overlay.upper);
            let resume_base = self.anim.main_overlay_played && !main_overlay;
            self.anim.main_overlay_played = main_overlay;
            // Q-2029 (REF-033): a pinned idle is looked up as its pinned clip, with no draw and no redraw at its loops.
            let mut pinned = None;
            if !main_overlay {
                if let Some(mode) = passed {
                    let name = mode.action();
                    if let Some(choice) =
                        bindings.lookup(&mut self.anim, kind, &Request::named(name), Fallback::Base)
                    {
                        runtime.start_base(choice.clip, options(choice, reset, false, false))?;
                        // The stopped base action below then starts from this clip's first frame.
                        self.anim.base = Some((name, choice));
                    }
                }
                let name = self.base_action(frame, moving);
                let pin = self.anim.idle_pin.filter(|_| name == "idle");
                let loop_count = runtime.main().loop_count;
                self.anim.base_ended |= runtime.main().has_ended();
                let ended_idle = !moving && !sitting && frame.idle_judge == IdleJudge::Ended;
                let judge_base = std::mem::take(&mut self.anim.judge_base);
                let redraw = self.anim.base.is_none_or(|(old, choice)| {
                    let posture_changed = (old == "sitting") != sitting
                        || matches!(old, "walk" | "run" | "walk_back") != moving;
                    posture_changed
                        || if ended_idle {
                            self.anim.base_ended || judge_base && old != name
                        } else {
                            old != name || (choice.redraw && loop_count > self.anim.base_last_judged_loop)
                        }
                });
                if resume_base || redraw {
                    let mut request = Request::named(name);
                    request.variant = pin.map(|pin| pin.variant);
                    self.anim.base = bindings
                        .lookup(&mut self.anim, kind, &request, Fallback::Base)
                        .map(|choice| {
                            let redraw = choice.redraw && pin.is_none();
                            (name, Choice { redraw, ..choice })
                        });
                }
                self.anim.base_last_judged_loop = loop_count;
                if let Some((name, choice)) = self.anim.base {
                    base = Some(choice);
                    pinned = pin.map(|pin| (pin, choice.clip));
                    action = match name {
                        "idle" | "stance_idle" => super::sound::Action::Idle,
                        "walk" | "run" | "walk_back" => super::sound::Action::Moving,
                        _ => super::sound::Action::Other,
                    };
                }
            }
            if moving {
                speed = self.motion.displayed.animation_rate;
            }
            if let Some(overlay) = &self.anim.overlay
                && !overlay.upper
            {
                if !overlay.started {
                    runtime.start_main(
                        overlay.choice.clip,
                        options(overlay.choice, reset, stunned.is_none(), true),
                    )?;
                }
                base = None;
                action = super::sound::Action::Other;
                speed = 1.0;
            }
            if let Some(choice) = base {
                let force = reset || resume_base || runtime.main().once_and_hold;
                if force || runtime.main().clip != choice.clip {
                    self.anim.base_last_judged_loop = 0;
                    self.anim.base_ended = false;
                }
                runtime.start_base(choice.clip, options(choice, reset, false, force))?;
            }
            // ENT-060 (Q-2292): the reaction over the swing on the main controller.
            if let Some(reaction) = &mut self.anim.reaction
                && !reaction.overlay.started
            {
                runtime.start_upper_with_blend(
                    reaction.overlay.choice.clip,
                    0.0,
                    if reset {
                        Some(0.0)
                    } else {
                        reaction.overlay.choice.blend
                    },
                )?;
                reaction.overlay.started = true;
            }
            if let Some(overlay) = &mut self.anim.overlay {
                if overlay.upper && !overlay.started {
                    runtime.start_upper_with_blend(
                        overlay.choice.clip,
                        0.0,
                        if reset { Some(0.0) } else { overlay.choice.blend },
                    )?;
                }
                let started = std::mem::replace(&mut overlay.started, true);
                let attack_rate = if overlay.request.attack && frame.own && !moving {
                    self.attack_rate
                } else {
                    1.0
                };
                if let Some((start, duration)) = overlay.request.skill_timing {
                    let elapsed = (frame.now - start).max(0.0) as f32;
                    let dt = if started { frame.dt.min(elapsed) } else { elapsed };
                    let fit = duration
                        .and_then(|duration| {
                            let clip = self.anim.model.as_ref()?.clips.get(overlay.choice.clip)?;
                            (clip.rate > 0.0).then(|| (clip.end - clip.start).abs() / clip.rate / duration)
                        })
                        .unwrap_or(1.0);
                    // SKC-051, ANI-004 (Q-2390): the stretch multiplies the clip's rate, not the speed factor, so the
                    // clip's own opening blend, during which its frame stands still, keeps its length, and its last
                    // frame comes at `blend_time` + the cast time.
                    let layer = if overlay.upper {
                        ControllerId::Upper
                    } else {
                        ControllerId::Main
                    };
                    runtime.set_rate_scale(layer, fit)?;
                    runtime.advance_layers(dt, if overlay.upper { speed } else { 1.0 }, 1.0)?;
                } else if overlay.request.attack
                    && !frame.own
                    && frame.attack_speed == AttackSpeed::Fit
                    && let Some(period) = overlay.request.attack_period
                    && let Some(clip) = self
                        .anim
                        .model
                        .as_ref()
                        .and_then(|model| model.clips.get(overlay.choice.clip))
                    && clip.rate > 0.0
                {
                    let fit = frame
                        .limits
                        .clamp(((clip.end - clip.start) / clip.rate / period).max(1.0));
                    runtime.advance_layers(frame.dt, if overlay.upper { speed } else { fit }, fit)?;
                } else {
                    // A reaction over a swing on the main controller plays at its own rate.
                    runtime.advance_layers(
                        frame.dt,
                        if overlay.upper { speed } else { speed * attack_rate },
                        if overlay.upper { attack_rate } else { 1.0 },
                    )?;
                }
            } else {
                runtime.clear_upper();
                runtime.advance(Playback::Step {
                    seconds: frame.dt,
                    speed,
                })?;
            }
            // Q-2029 (REF-033): the pinned idle's frame follows the time, whatever the clock it ran from.
            if let Some((pin, clip)) = pinned
                && runtime.main().clip == clip
                && let Some(shown) = self
                    .anim
                    .model
                    .as_ref()
                    .and_then(|model| model.clips.get(clip))
                    .and_then(|table| pin.timeline_frame(table, frame.now))
            {
                let mut main = *runtime.main();
                main.frame = shown;
                main.blend = None;
                main.pausing = false;
                runtime.set_main(main)?;
            }
        }
        if dying {
            runtime.advance(Playback::Step {
                seconds: frame.dt,
                speed,
            })?;
            step.death_ended = self.anim.model.as_ref().is_some_and(|model| !model.placeholder)
                && runtime.main().clip != crate::animation::Controller::NO_CLIP
                && runtime.main().has_ended();
        }
        let sound_controller = if self.anim.overlay.as_ref().is_some_and(|overlay| overlay.upper) {
            ControllerId::Upper
        } else {
            ControllerId::Main
        };
        for event in runtime.drain_events() {
            let mut sound_action = action;
            if let Some(overlay) = &mut self.anim.overlay
                && overlay.upper == (event.controller == ControllerId::Upper)
            {
                if event.event.kind == EventKind::Hit0 && !overlay.hit {
                    overlay.hit = true;
                    step.hit = Some(overlay.serial);
                    step.hit_action = overlay.request.attack || overlay.request.cast;
                    step.melee_target = overlay.request.melee_target.take();
                    if step.melee_target.is_some() {
                        self.anim.skill_strike_hit = Some(overlay.serial);
                    }
                }
                sound_action = if overlay.request.attack {
                    super::sound::Action::Attack
                } else {
                    super::sound::Action::Other
                };
            }
            if event.controller == sound_controller
                && self.can_sound()
                && self.anim.model.as_ref().is_some_and(|model| !model.placeholder)
            {
                super::sound::queue_clip(sounds, self, sound_action, event.event.kind);
                if moving && !dying && sound_action != super::sound::Action::Moving {
                    super::sound::queue_clip(sounds, self, super::sound::Action::Moving, event.event.kind);
                }
            }
        }
        if self.anim.overlay.as_ref().is_some_and(|overlay| {
            if overlay.upper {
                runtime.upper().is_none()
            } else {
                runtime.main().has_ended()
            }
        }) && let Some(ended) = self.anim.overlay.take()
            && ended.request.repeat
        {
            self.repeat_own_swing(bindings, runtime)?;
        }
        if self
            .anim
            .reaction
            .as_ref()
            .is_some_and(|reaction| reaction.overlay.started)
            && runtime.upper().is_none()
        {
            self.anim.reaction = None;
        }
        self.anim.settle_reaction();
        Ok(step)
    }

    /// ENT-060 (Q-2289): a swing of the own chain ended while the entity is `stopped`: the next starts on the main
    /// controller at its first frame in this update, so no frame shows the ended swing held; the time of this frame
    /// past the old clip's end is not carried into it. Its blend from the held frame is the ordinary one (ANI-020).
    /// The repeat counts as the interval's swing for the chain.
    fn repeat_own_swing(
        &mut self,
        bindings: &mut Bindings,
        runtime: &mut Animation<'_>,
    ) -> Result<(), AnimationError> {
        if self.life != Life::Alive || self.motion.displayed.movement != Mode::Stopped {
            return Ok(());
        }
        let mut request = super::strike::interval_swing_request(self);
        request.repeat = true;
        if self.overlay(bindings, request).is_some()
            && let Some(overlay) = &mut self.anim.overlay
            && !overlay.upper
        {
            runtime.start_main(overlay.choice.clip, options(overlay.choice, false, true, true))?;
            overlay.started = true;
        }
        Ok(())
    }

    fn base_action(&self, frame: AnimationFrame, moving: bool) -> &'static str {
        match if moving {
            self.motion.displayed.movement
        } else {
            Mode::Stopped
        } {
            Mode::Walk => "walk",
            Mode::Run => "run",
            Mode::Back => "walk_back",
            Mode::Stopped if self.sitting() && !self.anim.form => "sitting",
            Mode::Stopped => {
                let stance = match frame.stance_when {
                    StanceWhen::HostileTarget => self.kind == Kind::Player && self.anim.hostile_target,
                    StanceWhen::AfterStrike => {
                        frame.stance_time > 0.0
                            && self
                                .anim
                                .last_strike
                                .is_some_and(|at| frame.now - at < f64::from(frame.stance_time))
                    }
                };
                if stance { "stance_idle" } else { "idle" }
            }
        }
    }
}

fn options(choice: Choice, reset: bool, once: bool, force: bool) -> StartOptions {
    StartOptions {
        force,
        blend_time: if reset { Some(0.0) } else { choice.blend },
        once_and_hold: once,
        hold_time: 0.0,
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct AnimationFrame {
    pub now: f64,
    pub dt: f32,
    pub stance_time: f32,
    pub stance_when: StanceWhen,
    pub idle_judge: IdleJudge,
    pub own: bool,
    pub attack_speed: AttackSpeed,
    pub limits: SpeedLimits,
    pub upper_closing: UpperClosing,
}

#[derive(Debug, Default)]
pub(super) struct AnimationStep {
    pub hit: Option<u64>,
    /// The overlay that fired `hit` is a swing or a skill action (ENT-060: a cut swing's strike waits for one).
    pub hit_action: bool,
    pub melee_target: Option<super::EntityId>,
    pub death_ended: bool,
}

#[cfg(test)]
mod tests {
    use cs_formats::character::clips::Clip;

    use super::*;

    fn model(asset: &str, names: &[&str]) -> Model {
        let clips = names.iter().map(|name| Clip::new(*name, 0.0, 10.0)).collect();
        Model {
            asset: Arc::from(asset),
            clips: Arc::new(ClipTable::new(clips).unwrap()),
            look: Some(1),
            weapon: Arc::from("none"),
            upper: false,
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        }
    }

    fn row(action: &str, clips: &[u16], choice: ClipChoice, weights: Option<Vec<u16>>) -> AnimationBinding {
        AnimationBinding {
            kind: vec![AnimationKind::Npc],
            looks: None,
            action: action.into(),
            weapon: "none".into(),
            clips: clips.iter().copied().map(ClipReference::Index).collect(),
            choice,
            weights,
            upper: false,
            blend: None,
        }
    }

    fn lookup(bindings: &mut Bindings, model: &Model, action: &str, fallback: Fallback) -> Option<usize> {
        bindings
            .lookup_model(
                model,
                &model.weapon,
                &mut BTreeMap::new(),
                AnimationKind::Npc,
                &Request::named(action),
                fallback,
            )
            .map(|choice| choice.clip)
    }

    // ENT-132: with no profile there are no bindings; clips are found by name, else clip 0.
    #[test]
    fn ent_132_an_empty_profile_finds_clips_by_name_or_clip_zero() {
        let mut bindings = Bindings::new(None, 0);
        assert!(bindings.actions.is_empty() && bindings.weapons.is_empty());
        let present = model("synthetic look", &["stand", "walk", "run"]);
        assert_eq!(lookup(&mut bindings, &present, "walk", Fallback::Base), Some(1));
        assert_eq!(lookup(&mut bindings, &present, "run", Fallback::Overlay), Some(2));
        assert_eq!(lookup(&mut bindings, &present, "dance", Fallback::Base), Some(0));
    }

    #[test]
    fn ent_056_an_empty_clip_table_is_rigid_and_logs_nothing() {
        let mut bindings = Bindings::for_test(vec![
            row("idle", &[0, 1], ClipChoice::Random, None),
            row("walk", &[2], ClipChoice::First, None),
            row("die", &[3], ClipChoice::First, None),
        ]);
        let rigid = model("synthetic board", &[]);
        for (action, fallback) in [
            ("idle", Fallback::Base),
            ("walk", Fallback::Base),
            ("attack", Fallback::Overlay),
            ("die", Fallback::Death),
        ] {
            assert_eq!(lookup(&mut bindings, &rigid, action, fallback), None, "{action}");
        }
        assert!(!bindings.logged_missing("synthetic board"));
        assert!(
            bindings.fell_back.is_empty(),
            "no ANI-041 idle fallback log either"
        );
    }

    #[test]
    fn ent_056_a_random_row_draws_only_the_clips_in_the_table() {
        let present = model("synthetic look", &["a", "b", "c"]);
        for weights in [None, Some(vec![9, 1, 9, 3])] {
            // Clips 5 and 9 are outside the table; 1 and 2 are in it.
            let mut bindings = Bindings::for_test_seed(
                vec![row("idle", &[5, 1, 9, 2], ClipChoice::Random, weights.clone())],
                3,
            );
            let mut drawn = BTreeMap::<usize, u32>::new();
            for _ in 0..200 {
                let clip = lookup(&mut bindings, &present, "idle", Fallback::Base).unwrap();
                *drawn.entry(clip).or_default() += 1;
            }
            assert_eq!(
                drawn.keys().copied().collect::<Vec<_>>(),
                [1, 2],
                "{weights:?}: {drawn:?}"
            );
            if weights.is_some() {
                // Weights 1 and 3 between the present clips.
                assert!(drawn[&2] > drawn[&1] * 2, "{drawn:?}");
            }
            assert!(!bindings.logged_missing("synthetic look"));
        }
    }

    /// ENG-100: entity presentation choices draw from the entity stream (2⁶³ + 6) seeded with the presentation
    /// seed, so the same seed gives the same clips and another seed others.
    #[test]
    fn eng_100_random_clip_choices_draw_from_the_entity_stream() {
        let names: Vec<String> = (0..8).map(|index| format!("clip {index}")).collect();
        let present = model(
            "synthetic look",
            &names.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let drawn = |seed| {
            let mut bindings = Bindings::for_test_seed(
                vec![row("idle", &[0, 1, 2, 3, 4, 5, 6, 7], ClipChoice::Random, None)],
                seed,
            );
            (0..40)
                .map(|_| lookup(&mut bindings, &present, "idle", Fallback::Base).unwrap())
                .collect::<Vec<_>>()
        };
        let mut stream = Pcg32::new(11, (1 << 63) + 6);
        let expected: Vec<_> = (0..40).map(|_| stream.integer(8) as usize).collect();
        assert_eq!(drawn(11), expected);
        assert_eq!(drawn(11), drawn(11));
        assert_ne!(drawn(12), expected, "the clips follow the seed");
    }

    /// Q-2029 (REF-033): a pin's timeline frame is the clip's first frame plus `frame` at `at`, moves at the clip's
    /// rate and wraps over its length; a clip with no length shows its first frame, and an unphased pin gives none.
    #[test]
    fn q2029_a_pins_frame_follows_the_clip_rate_and_wraps() {
        let pin = |frame: f32, at: Option<f64>| IdlePin {
            variant: 0,
            frame,
            at,
        };
        let clip = Clip::new("idle", 30.0, 60.0);
        assert_eq!(pin(14.0, Some(2.0)).timeline_frame(&clip, 2.0), Some(44.0));
        assert_eq!(pin(14.0, Some(2.0)).timeline_frame(&clip, 2.5), Some(59.0));
        assert_eq!(pin(14.0, Some(2.0)).timeline_frame(&clip, 2.6), Some(32.0));
        assert_eq!(pin(14.0, Some(2.0)).timeline_frame(&clip, 1.5), Some(59.0));
        // The last frame is shown at its time, and wraps on.
        assert_eq!(pin(30.0, Some(0.0)).timeline_frame(&clip, 0.0), Some(60.0));
        assert_eq!(pin(30.0, Some(0.0)).timeline_frame(&clip, 0.1), Some(33.0));
        assert_eq!(pin(14.0, None).timeline_frame(&clip, 2.0), None);
        let still = Clip::new("rest", 5.0, 5.0);
        assert_eq!(pin(0.0, Some(0.0)).timeline_frame(&still, 9.0), Some(5.0));
        let reversed = Clip::new("back", 8.0, 2.0);
        assert_eq!(pin(3.0, Some(0.0)).timeline_frame(&reversed, 0.0), Some(8.0));
        let mut slow = clip.clone();
        slow.rate = 0.0;
        assert_eq!(pin(7.0, Some(0.0)).timeline_frame(&slow, 100.0), Some(37.0));
    }

    #[test]
    fn ent_056_a_row_with_every_clip_missing_logs_once() {
        let mut bindings = Bindings::for_test(vec![
            row("idle", &[7, 8], ClipChoice::Random, None),
            row("walk", &[7, 1], ClipChoice::First, None),
        ]);
        let look = model("synthetic look", &["a", "b"]);
        // No clip of the walk row's first choice; another of its clips is present: silent.
        assert_eq!(lookup(&mut bindings, &look, "walk", Fallback::Overlay), None);
        assert!(!bindings.logged_missing("synthetic look"));
        // Neither idle clip is in the table: logged, then clip 0 (step 7).
        assert_eq!(lookup(&mut bindings, &look, "idle", Fallback::Base), Some(0));
        assert!(bindings.logged_missing("synthetic look"));
        // Once per character asset: the log fires only when the asset is first recorded.
        assert!(!bindings.invalid.insert(Arc::from("synthetic look")));
    }
}
