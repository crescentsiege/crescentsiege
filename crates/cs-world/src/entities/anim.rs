//! ENT-050 to ENT-059 animation requests and playback.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::character::{ClipTable, clips::EventKind};
use cs_profile::{
    Profile,
    engine::entities::{
        self, AnimationBinding, AnimationKind, AttackSpeed, BindingKind, ClipChoice, ClipReference,
        EntityKind, IdleJudge, MappedAction, MovingReaction, NpcAttackWhileMoving, StanceWhen, WeaponKind,
    },
};

use super::{Entity, Kind, Life};
use crate::{
    animation::{Animation, AnimationError, ControllerId, Playback, SpeedLimits, StartOptions},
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
                        if row.weapon != weapon
                            || !row.kind.contains(&kind)
                            || match &row.looks {
                                Some(looks) => {
                                    !specific || !model.look.is_some_and(|look| looks.contains(&look))
                                }
                                None => specific,
                            }
                        {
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

#[derive(Debug, Clone)]
pub(super) struct Request {
    pub name: Arc<str>,
    pub variant: Option<u16>,
    pub cast: bool,
    pub attack_period: Option<f32>,
    pub attack: bool,
    pub predicted: bool,
    pub skill_timing: Option<(f64, Option<f32>)>,
    melee_target: Option<super::EntityId>,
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
            skill_timing: None,
            melee_target: None,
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
    started: bool,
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
    pending_skill: Option<PendingSkill>,
    serial: u64,
    base: Option<(&'static str, Choice)>,
    base_last_judged_loop: u64,
    base_ended: bool,
    pub judge_base: bool,
    main_casting: bool,
    skill_strike_hit: Option<u64>,
    main_overlay_played: bool,
    pub form: bool,
    form_changed: bool,
    pub target: Option<super::EntityId>,
    pub hostile_target: bool,
    pub reset: bool,
    pub sitting: bool,
    pub death_started: bool,
    pub last_attack: Option<f64>,
    pub last_strike: Option<f64>,
}

impl State {
    pub(super) fn reset_for_corpse(&mut self) {
        self.death_started = false;
        self.reset = true;
    }

    pub(super) fn base_reset(&mut self, snap: bool) {
        self.overlay = None;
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
        let entity = self.records.get_mut(&id)?;
        if entity.life != Life::Alive {
            return None;
        }
        let action = action.or(fallback)?;
        let fallback = fallback.filter(|&fallback| fallback != action).map(Arc::from);
        let mut request = Request::named(action);
        request.cast = true;
        request.skill_timing = Some((now, duration));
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

    pub(super) fn overlay(&mut self, bindings: &mut Bindings, request: Request) -> Option<u64> {
        if self.anim.form && matches!(request.name.as_ref(), "sit_down" | "sitting" | "stand_up") {
            return None;
        }
        let kind = self.binding_kind();
        let choice = bindings.lookup(&mut self.anim, kind, &request, Fallback::Overlay)?;
        let moving = self.motion.displayed.movement != Mode::Stopped;
        let whole_attack = moving && request.name.as_ref() == "attack" && self.whole_attack_while_moving();
        let upper = moving
            && !whole_attack
            && choice.upper
            && self.anim.model.as_ref().is_some_and(|model| model.upper);
        // ENT-050: an overlay that can play neither on the main controller nor on the upper body
        // while the character is moving is not started; a skill's action is no exception.
        if moving && !upper && !whole_attack {
            return None;
        }
        Some(self.start_overlay(request, choice, upper, whole_attack))
    }

    fn start_overlay(&mut self, request: Request, choice: Choice, upper: bool, while_moving: bool) -> u64 {
        self.anim.serial = self.anim.serial.wrapping_add(1);
        let serial = self.anim.serial;
        self.anim.overlay = Some(Overlay {
            request,
            choice,
            serial,
            hit: false,
            upper,
            while_moving,
            started: false,
        });
        serial
    }

    pub(super) fn strike_reaction(&mut self, bindings: &mut Bindings, action: &str, policy: MovingReaction) {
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
            if choice.upper {
                self.start_overlay(request, choice, true, false);
                return;
            }
            if !moving && self.anim.overlay.is_none() {
                self.start_overlay(request, choice, false, false);
            }
        } else if !moving && overlay.is_none() {
            self.overlay(bindings, Request::named(action));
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
        let moving = self.motion.displayed.movement != Mode::Stopped && !(self.anim.form && self.sitting());
        let reset = std::mem::take(&mut self.anim.reset);
        let dying =
            self.death.started.is_some() && matches!(self.life, Life::Dying | Life::Corpse | Life::Removing);
        let mut base = None;
        let mut action = super::sound::Action::Other;
        let mut speed = 1.0;
        if dying {
            self.anim.overlay = None;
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
            if self.anim.overlay.as_ref().is_some_and(|overlay| {
                if overlay.while_moving {
                    !moving
                } else {
                    // ENT-050: starting to move ends an overlay on the main controller.
                    moving && !overlay.upper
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
            let main_overlay = self.anim.overlay.as_ref().is_some_and(|overlay| !overlay.upper);
            let resume_base = self.anim.main_overlay_played && !main_overlay;
            self.anim.main_overlay_played = main_overlay;
            if !main_overlay {
                let name = self.base_action(frame, moving);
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
                    self.anim.base = bindings
                        .lookup(&mut self.anim, kind, &Request::named(name), Fallback::Base)
                        .map(|choice| (name, choice));
                }
                self.anim.base_last_judged_loop = loop_count;
                if let Some((name, choice)) = self.anim.base {
                    base = Some(choice);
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
                    runtime.advance_layers(dt, if overlay.upper { speed } else { fit }, fit)?;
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
                    runtime.advance_layers(
                        frame.dt,
                        if overlay.upper { speed } else { speed * attack_rate },
                        attack_rate,
                    )?;
                }
            } else {
                runtime.clear_upper();
                runtime.advance(Playback::Step {
                    seconds: frame.dt,
                    speed,
                })?;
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
        }) {
            self.anim.overlay = None;
        }
        Ok(step)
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
}

#[derive(Debug, Default)]
pub(super) struct AnimationStep {
    pub hit: Option<u64>,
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
