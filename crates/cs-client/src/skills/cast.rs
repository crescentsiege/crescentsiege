//! Client cast lifetimes and presentation (SKC-050–059).

mod visuals;

use std::collections::{BTreeMap, VecDeque};

use cs_formats::{
    strings::format::Value,
    table::{KeyPart, Table, Value as Cell},
};
use cs_profile::{
    Profile,
    engine::{
        audio::BATTLE_ON_OTHERS_CASTS,
        hud::HudString,
        skills_ui::{Rows, Settings, SkillString},
    },
};
use cs_world::entities::{CompanionRole, EntityStore, Kind, Life};
use cs_world::movement::Vec3;

use crate::{
    front::FrontRuntime,
    hud::{Line, Text},
    session::{
        messages::{ClientMessage, EntityId, ServerMessage},
        skills::{SkillCode, SkillHit, SkillInterruptedReason, StatusEntry},
    },
};

use super::checks::{self, Picking, Skill, Trigger};
use super::cooldown::OwnCast;
use crate::world::client_trace::client_trace;
pub(crate) use visuals::SkillEffects;
pub use visuals::{CastVisual, FireVisual};

#[derive(Debug, Default)]
pub(crate) struct Casts {
    pub(super) triggers: VecDeque<Trigger>,
    pub(super) picking: Option<Picking>,
    pub(super) queued: Option<Trigger>,
    /// SKC-035 (Q-2565): the `seq` of the use queued behind the own automatic cast, which went to the server at once
    /// for it to hold (SKS-039), until the server answers it.
    held: Option<u16>,
    /// SKC-035 (Q-2565): the `seq`s of held uses that are no longer queued (replaced, or the queue emptied), whose
    /// `SkillFailed` (`busy`, the server dropping them) prints nothing; the latest few.
    dropped: VecDeque<u16>,
    pub(super) selected_buddy: Option<EntityId>,
    pub(super) party_target: Option<EntityId>,
    pub(super) pages: BTreeMap<u8, u16>,
    pub(super) statuses: BTreeMap<u32, StatusEntry>,
    pub(super) status_regions: Vec<(u32, cs_formats::layout::Rect)>,
    active: BTreeMap<u32, Cast>,
    next_token: u32,
    seq: u16,
    aim_owner: Option<u32>,
    pending_landings: Vec<Landing>,
    pub(crate) visuals: Vec<CastVisual>,
    pub(crate) battle_music: bool,
    /// INP-066 (Q-2564): an own ground cast with a cast time started, so the frame's world step drops the target.
    pub(crate) drops_target: bool,
    /// INP-063, SKS-039 (Q-2441): when the last automatic cast the server announced for the own player started.
    pub(crate) automatic_started: Option<f64>,
}

#[derive(Debug)]
struct Cast {
    skill: u32,
    caster: EntityId,
    target: Option<EntityId>,
    point: Option<Vec3>,
    seq: Option<u16>,
    id: Option<u32>,
    phase: Phase,
    main: bool,
    local_item: bool,
    confirmed_fire: bool,
    using_announced: bool,
    started_at: Option<f64>,
    predicted: bool,
    prepared: bool,
    cast_effect_started: bool,
    movement_stopped: bool,
    /// INP-085, SKC-057 (Q-2337): an own cast whose cast time is 0: it sends no stop and drops no run-up.
    instant: bool,
    /// SKC-057 (Q-2384): an own item's cast whose skill has a cast time above 0 by the client's timing, so auto-attack
    /// going off or on cancels it also while its request is unanswered.
    item_timed: bool,
    /// SKS-039, SKC-035 (Q-2385): an own automatic cast of the matching `skills.auto_attack` row's skill, which the
    /// server announced without a `seq`.
    automatic: bool,
    overlay: Option<u64>,
    cast_overlay: Option<u64>,
    /// SKC-051, SKC-057 (Q-2442): for a cast with a cast time, the moment its stretched `cast_action` shows its last
    /// frame (`blend_time` + the cast time after its start), taken at its fire. The lock ends there: a release that
    /// replaces the action, the blend back into the stance and the time until the next cast lock nothing.
    action_end: Option<f64>,
    /// Q-2442: [`Self::action_end`] has passed, as the frame's [`FrontRuntime::advance_skill_casts`] found.
    action_over: bool,
    melee_target: Option<EntityId>,
    expires: f64,
    fire_at: Option<f64>,
    fire_fraction: f64,
    /// SKC-052 (Q-2390): the predicted fire's delay after the cast time's share, while the cast action blends in.
    fire_delay: f64,
    /// SKC-060 (Q-2377): the cooldown of the row or rule a predicted own cast starts its entry with at its fire.
    cooldown: f32,
    music_checked: bool,
    /// FXR-095 hits waiting for the confirmed fire before they are reported (SKC-053).
    hits: Vec<HitReport>,
    /// The projectiles whose hit was reported, one bit per index (SKC-053): one report per cast, or per projectile
    /// for a straight shot (Q-2650).
    reported: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Request,
    Prepare,
    Fire,
    Landed,
    Cancelled,
}

#[derive(Debug, Clone)]
struct Landing {
    token: Option<u32>,
    skill: u32,
    caster: Option<EntityId>,
    point: Option<Vec3>,
    entries: Vec<SkillHit>,
    until: f64,
    overlay: Option<u64>,
    melee_target: Option<EntityId>,
    /// SKC-054 (Q-2450, Q-2451): a later `SkillEffect` of a cast that has already landed (an over-time tick,
    /// SKS-054): its entries change hp, the target bar and the HUD lines, but it plays no `target_effect`, no shake
    /// and no `hit` overlay.
    repeat: bool,
    /// TST-051A item 12 (Q-2554): the first `SkillEffect` of a cast whose flight's hit the client reported
    /// (`ProjectileHit`, SKC-053): the answer to that report.
    projectile: bool,
}

#[derive(Debug, Clone, Copy)]
struct HitReport {
    target: Option<EntityId>,
    point: Vec3,
    projectile: u8,
}

/// The bit of projectile `index` in [`Cast::reported`].
fn projectile_bit(index: u8) -> u16 {
    1 << index.min(15)
}

impl Casts {
    pub(crate) fn main_locked(&self, store: &EntityStore, profile: &Profile) -> bool {
        self.active.values().any(|cast| {
            Some(cast.caster) == store.own()
                && cast.main
                && (cast.locks_input() || (cast.action_locked(store, profile) && !cast.action_over))
        })
    }

    /// INP-085, SKC-057 (Q-2337): with `skills.busy_through_action`, every own main cast that holds the cast lock is an
    /// instant one (cast time 0): a run-up already under way goes on through it, INP-084 steering it; a new one does
    /// not start while it holds the lock.
    pub(crate) fn instant_main_lock(&self, store: &EntityStore, profile: &Profile) -> bool {
        let own = store.own();
        let holding: Vec<&Cast> = self
            .active
            .values()
            .filter(|cast| {
                Some(cast.caster) == own
                    && cast.main
                    && (cast.locks_input() || cast.action_locked(store, profile))
            })
            .collect();
        profile.bool("skills.busy_through_action") == Some(true)
            && !holding.is_empty()
            && holding.iter().all(|cast| cast.instant)
    }

    /// The main casts' presentation lock: tells the store which casters are casting (ENT-062) and returns whether
    /// the own main cast holds the input lock (SKC-050, SKC-057).
    pub(crate) fn refresh_lock(&self, store: &mut EntityStore, profile: &Profile) -> bool {
        let own = store.own();
        let active = self.main_locked(store, profile);
        store.update_main_casts(
            self.active
                .values()
                .filter(|cast| {
                    cast.main
                        && if Some(cast.caster) == own {
                            active
                        } else {
                            matches!(cast.phase, Phase::Prepare | Phase::Fire)
                        }
                })
                .map(|cast| cast.caster),
        );
        active
    }

    /// SKC-057 (Q-2289): with `skills.busy_through_action`, a movement command that changes the movement state, or
    /// auto-attack switching off or on against an attackable target, ends the own main cast's `cast_action` at once
    /// from its fire on, which for an instant cast is predicted at its trigger, so before its action's hit event
    /// too. The overlay ends and the cast no longer counts as casting (SKC-050), so the base action or a swing
    /// starts on this frame and a further main trigger is accepted; a landing waiting for the action's hit event
    /// presents without waiting (SKC-054), and a `melee_strike` still to come presents now. The request, its
    /// effect, projectiles and cooldown stand. A cast with a cast time before its fire is not ended here (SKC-056
    /// interrupts it). Returns whether an action ended.
    pub(crate) fn end_own_action(&mut self, store: &mut EntityStore, profile: &Profile, now: f64) -> bool {
        if profile.bool("skills.busy_through_action") != Some(true) {
            return false;
        }
        let own = store.own();
        let mut ended = false;
        for cast in self.active.values_mut() {
            if !cast.own_action(own, store, profile) {
                continue;
            }
            let Some(serial) = cast.cast_overlay.take() else {
                continue;
            };
            cast.overlay = cast.overlay.filter(|&overlay| overlay != serial);
            let strike = cast.melee_target.filter(|_| {
                store.skill_hit_pending(cast.caster, serial)
                    && !store.skill_struck_at_hit(cast.caster, serial)
            });
            store.end_skill_action(cast.caster, serial);
            if let Some(target) = strike {
                store.present_cut_skill_strike(cast.caster, target, now);
            }
            ended = true;
        }
        ended
    }

    /// SKC-057, SKC-056 (Q-2289, Q-2378, Q-2384): with `skills.busy_through_action`, auto-attack switching off, or on
    /// against an attackable target, before the fire of the own main cast with a cast time fails that cast, also while
    /// its request is unanswered, an item's cast like any other: its presentation stops at once (its overlay ends, its
    /// cast effects stop, nothing fires), so the cast no longer counts as casting and the base action or a swing starts
    /// on this frame. Its cast stays as a tombstone that the server's answers to the request still find, so a late
    /// `SkillCastStart` or `SkillFire` presents nothing; the caller sends `SkillCancel` (SKS-041), whose
    /// `SkillInterrupted { cancelled }` prints the failure line (SKC-056). The server handles an `ItemUse` and the cast
    /// it begins before the next request, so the `SkillCancel` that follows it finds the item's cast. An instant cast
    /// is left alone: its request stands (Q-2289). Without `busy_through_action` nothing is cancelled. Returns the
    /// cast's token.
    pub(crate) fn cancel_own_before_fire(
        &mut self,
        store: &mut EntityStore,
        profile: &Profile,
    ) -> Option<u32> {
        let token = self.own_timed_before_fire(store, profile)?;
        self.cancel_before_fire(token, store)
    }

    /// SKC-057 (Q-2384): the token of the own main cast with a cast time that auto-attack going off would fail now
    /// ([`Self::cancel_own_before_fire`]): before its fire, also while its request is unanswered; `None` without
    /// `skills.busy_through_action`.
    pub(crate) fn own_timed_before_fire(&self, store: &EntityStore, profile: &Profile) -> Option<u32> {
        if profile.bool("skills.busy_through_action") != Some(true) {
            return None;
        }
        let own = store.own();
        self.active.iter().find_map(|(&token, cast)| {
            (Some(cast.caster) == own
                && cast.main
                && !cast.instant
                && (cast.phase == Phase::Prepare
                    || cast.phase == Phase::Request && (!cast.local_item || cast.item_timed)))
                .then_some(token)
        })
    }

    /// The failure of [`Self::cancel_own_before_fire`] for the cast `token`: its presentation stops and it stays as a
    /// tombstone. Returns the token.
    fn cancel_before_fire(&mut self, token: u32, store: &mut EntityStore) -> Option<u32> {
        let cast = self.active.get_mut(&token)?;
        if let Some(serial) = cast.overlay.take() {
            store.end_skill_action(cast.caster, serial);
        }
        cast.cast_overlay = None;
        cast.fire_at = None;
        cast.phase = Phase::Cancelled;
        self.pending_landings
            .retain(|landing| landing.token != Some(token));
        self.visuals.push(CastVisual::Stop {
            token,
            flight_only: false,
        });
        Some(token)
    }

    /// SKC-057 (Q-2319): the own main cast's `cast_action` plays: from its fire on, where [`Self::end_own_action`]
    /// would end it, and before its fire too, since under `skills.busy_through_action` it plays from the cast's start.
    /// A target that only vanishes waits for its end either way; before the fire the server's own interrupt for the
    /// lost target ends the cast. Only this question counts the action before the fire: the cast lock and what ends
    /// the action stay as they are.
    pub(crate) fn own_action_playing(&self, store: &EntityStore, profile: &Profile) -> bool {
        let own = store.own();
        self.active
            .values()
            .any(|cast| cast.own_cast_action(own, store, profile))
    }

    /// TST-051A item 3 (Q-2383): whether the overlay `serial` of the own figure `own` plays the action of an own cast
    /// the player asked for (one sent with its `seq`, by a skill's key), not an automatic cast of auto-attack's
    /// (SKS-039), which the server announces without one, nor an item's.
    #[cfg(feature = "dev")]
    pub(crate) fn requested_own_action(&self, own: Option<EntityId>, serial: u64) -> bool {
        self.active.values().any(|cast| {
            Some(cast.caster) == own
                && cast.seq.is_some()
                && (cast.overlay == Some(serial) || cast.cast_overlay == Some(serial))
        })
    }

    /// SKC-035 (Q-2319, Q-2385): auto-attack switching on empties the queue.
    /// The developer client trace: the own casts under way (token, skill, target, phase, automatic, predicted), the
    /// triggers waiting, the queued use, the held use and the pick under way.
    pub(crate) fn trace_view(&self, store: &EntityStore) -> String {
        let own = store.own();
        let casts: Vec<_> = self
            .active
            .iter()
            .filter(|(_, cast)| Some(cast.caster) == own)
            .map(|(token, cast)| {
                format!(
                    "#{token} skill {} target {:?} point {:?} phase {:?} automatic {} main {} predicted {} seq {:?} id \
                     {:?} fire at {:?}",
                    cast.skill,
                    cast.target,
                    cast.point.map(|point| point.to_array()),
                    cast.phase,
                    cast.automatic,
                    cast.main,
                    cast.predicted,
                    cast.seq,
                    cast.id,
                    cast.fire_at.map(|at| (at * 1000.0).round())
                )
            })
            .collect();
        let trigger = |trigger: &Trigger| format!("skill {} target {:?}", trigger.skill, trigger.target);
        let waiting: Vec<_> = self.triggers.iter().map(trigger).collect();
        let picking = self.picking.as_ref().map(|picking| match picking {
            Picking::Ground(waiting) => format!("ground: {}", trigger(waiting)),
            Picking::Status(waiting) => format!("status: {}", trigger(waiting)),
        });
        format!(
            "own casts [{}]; waiting [{}]; queued {:?}; held seq {:?}; picking {:?}",
            casts.join("; "),
            waiting.join("; "),
            self.queued.as_ref().map(trigger),
            self.held,
            picking
        )
    }

    /// The developer client trace: the targets the skills hold apart from the selection: the own casts', the
    /// queued use's and the party pick's.
    pub(crate) fn trace_targets(&self) -> String {
        let casts: Vec<_> = self
            .active
            .iter()
            .filter(|(_, cast)| cast.phase != Phase::Cancelled)
            .filter_map(|(token, cast)| cast.target.map(|target| format!("#{token} -> {target}")))
            .collect();
        format!(
            "cast targets [{}]; queued use target {:?}; party target {:?}; buddy {:?}",
            casts.join(", "),
            self.queued.as_ref().map(|trigger| trigger.target),
            self.party_target,
            self.selected_buddy
        )
    }

    pub(crate) fn empty_queue(&mut self) {
        self.queued = None;
        if let Some(seq) = self.held.take() {
            self.drop_held(seq);
        }
    }

    /// SKC-035 (Q-2565): the use `seq` was sent behind the own automatic cast for the server to hold; one queued
    /// before it, here or held, is replaced.
    pub(super) fn hold(&mut self, seq: u16) {
        self.queued = None;
        if let Some(old) = self.held.replace(seq) {
            self.drop_held(old);
        }
    }

    /// SKC-035 (Q-2319, Q-2385): `trigger` waits here for the end of the pressed cast it was refused behind, replacing
    /// one queued before it, here or held by the server.
    pub(super) fn queue(&mut self, trigger: Trigger) {
        self.queued = Some(trigger);
        if let Some(seq) = self.held.take() {
            self.drop_held(seq);
        }
    }

    fn drop_held(&mut self, seq: u16) {
        const KEPT: usize = 8;
        if self.dropped.len() >= KEPT {
            self.dropped.pop_front();
        }
        self.dropped.push_back(seq);
    }

    /// SKC-035 (Q-2565): the server answered the held use `seq` (its `SkillCastStart`, `SkillFire` or `SkillFailed`
    /// at its turn): it is no longer held.
    pub(super) fn answered(&mut self, seq: u16) {
        if self.held == Some(seq) {
            self.held = None;
        }
    }

    /// SKC-035 (Q-2565): whether `seq` was a held use no longer queued, whose `SkillFailed` prints nothing; once.
    pub(crate) fn take_dropped(&mut self, seq: u16) -> bool {
        let found = self.dropped.iter().position(|&dropped| dropped == seq);
        if let Some(index) = found {
            self.dropped.remove(index);
        }
        found.is_some()
    }

    /// SKC-035 (Q-2565): whether the own main cast that makes a main skill `busy` now is an automatic one (SKS-039):
    /// it holds the main slot or the cast lock.
    pub(super) fn automatic_busy(&self, store: &EntityStore, profile: &Profile) -> bool {
        let own = store.own();
        self.active.values().any(|cast| {
            Some(cast.caster) == own
                && cast.automatic
                && (cast.holds_main()
                    || cast.locks_input()
                    || (cast.action_locked(store, profile) && !cast.action_over))
        })
    }

    /// SKC-035 (Q-2385): whether `skill` is the own main cast's skill while that cast keeps the main slot busy or holds
    /// the cast lock (SKC-050), so a press of it is not queued again.
    pub(super) fn casting_own(&self, skill: u32, store: &EntityStore, profile: &Profile) -> bool {
        let own = store.own();
        self.active.values().any(|cast| {
            Some(cast.caster) == own
                && cast.main
                && cast.skill == skill
                && (cast.holds_main() || cast.locks_input() || cast.action_locked(store, profile))
        })
    }

    pub(crate) fn preparing_main(&self, id: EntityId) -> bool {
        self.active
            .values()
            .any(|cast| cast.caster == id && cast.main && cast.phase == Phase::Prepare)
    }

    pub(super) fn next_sequence(&mut self) -> u16 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    pub(super) fn busy(
        &self,
        own: EntityId,
        skill: Skill<'_>,
        store: &EntityStore,
        profile: &Profile,
    ) -> bool {
        let mut waiting = self
            .active
            .values()
            .filter(|cast| cast.caster == own && cast.awaits_fire());
        if skill.main() {
            waiting.any(Cast::holds_main) || self.main_locked(store, profile)
        } else {
            let background = waiting.filter(|cast| !cast.main);
            background.clone().any(|cast| cast.skill == skill.id())
                || background.count() >= profile.int("skills.background_max").unwrap_or(4) as usize
        }
    }

    pub(super) fn take_ready_trigger(&mut self, store: &EntityStore, profile: &Profile) -> Option<Trigger> {
        if self.main_locked(store, profile)
            || self
                .active
                .values()
                .any(|cast| Some(cast.caster) == store.own() && cast.holds_main())
        {
            return None;
        }
        self.queued.take()
    }

    fn insert(&mut self, cast: Cast) -> u32 {
        self.next_token = self.next_token.wrapping_add(1);
        self.active.insert(self.next_token, cast);
        self.next_token
    }

    fn find(&self, caster: EntityId, id: u32, skill: u32, seq: Option<u16>) -> Option<u32> {
        self.active.iter().find_map(|(&token, cast)| {
            (cast.caster == caster
                && cast.skill == skill
                && (cast.id == Some(id)
                    || cast.id.is_none() && cast.seq == seq && (seq.is_some() || cast.local_item)))
                .then_some(token)
        })
    }
}

/// TST-051A item 4 (Q-2386): whether `skill`'s effects (its `skill_effects` rows) take hp as it lands: a `strike`, or a
/// `spell` or `over_time` whose initial `amount` harms `hp` (SKS-052 to SKS-054). An own entry of such a skill that
/// lost no hp is a blow that did nothing; a skill with none (a status, a cure, a heal, a drain of `mp`) takes hold
/// with no hp to lose. A `SkillHit` entry does not say which effect it carries, so the skill's rows decide.
pub(crate) fn takes_hp(effects: Option<&Table>, skill: u32) -> bool {
    let Some(effects) = effects else {
        return false;
    };
    effects
        .find_prefix(&[KeyPart::U32(skill)])
        .filter_map(|index| effects.row(index))
        .map(Skill)
        .any(|effect| match effect.name("kind") {
            Some("strike") => true,
            Some("spell" | "over_time") => {
                let harms = matches!(effect.0.get("amount"), Some(Cell::Int(amount)) if amount < 0);
                harms && effect.name("stat").unwrap_or("hp") == "hp"
            }
            _ => false,
        })
}

impl FrontRuntime {
    /// SKC-035, SKS-039 (Q-2565): a main skill refused only as `busy` behind the own automatic cast goes to the server
    /// at once, for it to hold and start in place of the chain's next shot. Nothing is predicted: no cast, lock, stop
    /// or cooldown starts here, and the cast presents from the server's `SkillCastStart` with this `seq`. A use queued
    /// before it is replaced, and its `SkillFailed` prints nothing.
    pub(super) fn send_held_skill(&mut self, trigger: Trigger) {
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let seq = world.skills.next_sequence();
        let message = ClientMessage::SkillCast {
            seq,
            skill: trigger.skill,
            target: trigger.target,
            point: trigger.point.map(|point| point.to_array()),
            power: trigger.power.or_else(|| self.catapult_power(trigger.skill)),
            status: trigger.status,
            familiar: None,
        };
        if self.send_world(message).is_err() {
            return;
        }
        client_trace!(
            "skill",
            "held use sent: SkillCast seq {seq} skill {} target {:?} (SKC-035, the server holds it)",
            trigger.skill,
            trigger.target
        );
        if let Some(world) = &mut self.world_entities {
            world.skills.hold(seq);
        }
    }

    pub(super) fn send_checked_skill(&mut self, mut trigger: Trigger) {
        let Some(main) = self.skill(trigger.skill).map(Skill::main) else {
            return;
        };
        let predict = self.content.profile.bool("skills.predict").unwrap_or(true);
        let timeout = self
            .content
            .profile
            .float("skills.request_timeout")
            .unwrap_or(2.0);
        let pick_seq = if trigger.item.is_some() && (trigger.point.is_some() || trigger.status.is_some()) {
            self.hud.as_mut().map(|hud| hud.items.core.sequence())
        } else {
            None
        };
        if let Some(effect) = checks::item_request(&mut trigger, pick_seq) {
            use crate::items::inventory::Effect;
            let (message, window, seq) = match &effect {
                Effect::Request {
                    message, window, seq, ..
                } => (message, Some(*window), *seq),
                Effect::WindowRequest {
                    message,
                    windows,
                    seq,
                    ..
                } => (message, windows.first().copied(), *seq),
                _ => return,
            };
            if window
                .and_then(|window| self.prepare_item_use(message, window))
                .flatten()
                != Some(trigger.skill)
            {
                self.cancel_skill_pick();
                return;
            }
            self.item_effects_checked(vec![effect]);
            // SKC-057 (Q-2384): whether the item's skill has a cast time, which its request does not tell.
            let item_timed = self
                .skill(trigger.skill)
                .is_some_and(|skill| self.cast_timing(skill).cast_time > 0.0);
            if self.hud.as_ref().is_some_and(|hud| hud.items.core.pending(seq))
                && let Some(world) = &mut self.world_entities
                && let Some(caster) = world.store.own()
            {
                let token = world.skills.insert(Cast {
                    caster,
                    skill: trigger.skill,
                    target: trigger.target,
                    point: trigger.point,
                    main,
                    local_item: true,
                    item_timed,
                    expires: self.time.now + timeout,
                    ..Cast::new()
                });
                if trigger.point.is_some() {
                    world.skills.aim_owner = Some(token);
                }
                self.update_skill_lock();
            } else if trigger.point.is_some() {
                self.cancel_skill_pick();
            }
            return;
        }
        let timing = self.skill(trigger.skill).map(|skill| self.cast_timing(skill));
        let cast_time = timing.map_or(0.0, |timing| timing.cast_time);
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let Some(caster) = world.store.own() else { return };
        let seq = world.skills.next_sequence();
        // SKC-051, SKS-035 (Q-2537): a main cast with a cast time sends its movement stop on the wire before its
        // `SkillCast`, so the server starts the cast where the stop leaves the player and the stop never fails it.
        let stop_first = main && cast_time > 0.0;
        if stop_first {
            self.stop_for_own_cast(caster);
        }
        let message = ClientMessage::SkillCast {
            seq,
            skill: trigger.skill,
            target: trigger.target,
            point: trigger.point.map(|p| p.to_array()),
            power: trigger.power.or_else(|| self.catapult_power(trigger.skill)),
            status: trigger.status,
            familiar: None,
        };
        if self.send_world(message).is_err() {
            #[cfg(feature = "dev")]
            self.note_hotkey_skill("checks passed; sending SkillCast failed".into());
            self.cancel_skill_pick();
            return;
        }
        #[cfg(feature = "dev")]
        self.note_hotkey_skill("checks passed; SkillCast sent".into());
        client_trace!(
            "skill",
            "cast started: SkillCast seq {seq} skill {} target {:?} point {:?}; main {main} cast time {cast_time:.3} s \
             predicted {}",
            trigger.skill,
            trigger.target,
            trigger.point.map(|point| point.to_array()),
            predict && main
        );
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let token = world.skills.insert(Cast {
            caster,
            skill: trigger.skill,
            target: trigger.target,
            point: trigger.point,
            seq: Some(seq),
            main,
            predicted: predict && main,
            movement_stopped: stop_first,
            instant: cast_time <= 0.0,
            fire_fraction: timing.map_or(1.0, |timing| timing.fire_at),
            fire_delay: timing.map_or(0.0, |timing| timing.fire_delay),
            cooldown: timing.map_or(0.0, |timing| timing.cooldown),
            expires: self.time.now + timeout,
            ..Cast::new()
        });
        if trigger.point.is_some() {
            world.skills.aim_owner = Some(token);
        }
        self.start_skill_music(token);
        self.update_skill_lock();
        if predict && main {
            if cast_time > 0.0 {
                self.prepare_skill(token, cast_time, false);
            } else {
                self.fire_skill(token, None);
            }
        }
    }

    pub(crate) fn observe_skills(&mut self, message: &ServerMessage) {
        let now = self.time.now;
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let own = world.store.own();
        match message {
            ServerMessage::SkillPoints { pages, .. } => {
                world.skills.pages = pages.iter().map(|page| (page.page, page.points)).collect();
            }
            ServerMessage::StatusUpdate { full, set, removed } => {
                if *full {
                    world.skills.statuses.clear();
                }
                for id in removed {
                    world.skills.statuses.remove(id);
                }
                world
                    .skills
                    .statuses
                    .extend(set.iter().map(|entry| (entry.instance, *entry)));
            }
            ServerMessage::SkillCastStart {
                caster,
                cast,
                skill,
                target,
                point,
                cast_time,
                seq,
            } => {
                if let Some(token) = self.bind_skill(Announcement {
                    caster: *caster,
                    cast: *cast,
                    skill: *skill,
                    target: *target,
                    point: *point,
                    seq: *seq,
                }) {
                    self.prepare_skill(token, *cast_time, true);
                }
            }
            ServerMessage::SkillFire {
                caster,
                cast,
                skill,
                target,
                point,
                landing,
                seq,
                ..
            } => {
                if let Some(token) = self.bind_skill(Announcement {
                    caster: *caster,
                    cast: *cast,
                    skill: *skill,
                    target: *target,
                    point: *point,
                    seq: *seq,
                }) {
                    let first_confirmation = self
                        .world_entities
                        .as_ref()
                        .and_then(|world| world.skills.active.get(&token))
                        .is_some_and(|cast| !cast.confirmed_fire);
                    if first_confirmation {
                        self.fire_skill(token, Some(*landing));
                    }
                }
            }
            ServerMessage::SkillEffect {
                cast,
                skill,
                caster,
                point,
                blocked,
                projectile: straight,
                entries,
            } => {
                let token = world.skills.active.iter().find_map(|(&token, active)| {
                    (active.id == Some(*cast) && caster.is_none_or(|caster| active.caster == caster))
                        .then_some(token)
                });
                // SKC-054 (Q-2450, Q-2451): a cast that has landed still lands each later `SkillEffect` (its over-time
                // ticks, SKS-054), which touches nothing of the cast's presentation: only the first changes the cast
                // and stops its projectiles. Q-2650: one with `projectile` answers that straight shot: it stops that
                // projectile only and is a landing of its own, never a tick.
                let mut repeat = false;
                if let Some(active) = token.and_then(|token| world.skills.active.get_mut(&token)) {
                    if active.phase == Phase::Cancelled {
                        return;
                    }
                    let first = active.phase != Phase::Landed;
                    repeat = !first && straight.is_none();
                    if first {
                        active.phase = Phase::Landed;
                        if *blocked
                            && entries.is_empty()
                            && let Some(serial) = active.overlay
                        {
                            world.store.set_skill_strike_target(active.caster, serial, None);
                        }
                    }
                }
                if let Some(token) = token.filter(|_| !repeat) {
                    world.skills.visuals.push(match *straight {
                        Some(projectile) => CastVisual::StopProjectile { token, projectile },
                        None => CastVisual::Stop {
                            token,
                            flight_only: true,
                        },
                    });
                }
                if !*blocked || !entries.is_empty() {
                    let active = token.and_then(|token| world.skills.active.get(&token));
                    let overlay = active.and_then(|active| active.overlay);
                    let melee_target = active.and_then(|active| active.melee_target);
                    // TST-051A item 12 (Q-2554): the answer to the own report; Q-2650: to that projectile's.
                    let projectile = !repeat
                        && active.is_some_and(|active| match *straight {
                            Some(index) => active.reported & projectile_bit(index) != 0,
                            None => active.reported != 0,
                        });
                    let caster = caster.or_else(|| active.map(|active| active.caster));
                    // TST-051A item 4 (Q-2569): the own blows of the entries that print no line come with the result,
                    // as a hit's `TargetHp` line does; the entries wait for the caster's hit event below (SKC-054).
                    if caster.is_some()
                        && caster == own
                        && let Some(hud) = &mut self.hud
                    {
                        let damaging = takes_hp(self.content.tables.get("skill_effects"), *skill);
                        hud.skill_blows_arrived(own, entries, (damaging, repeat, projectile));
                    }
                    world.skills.pending_landings.push(Landing {
                        token,
                        skill: *skill,
                        caster,
                        point: point.map(Vec3::from_array),
                        entries: entries.clone(),
                        overlay,
                        melee_target,
                        until: now + self.content.profile.float("skills.landing_wait").unwrap_or(1.0),
                        repeat,
                        projectile,
                    });
                }
                self.update_skill_lock();
                self.advance_skill_landings();
            }
            ServerMessage::SkillFailed {
                seq,
                cast,
                skill,
                caster,
                ..
            } => {
                // A familiar's failure carries its owner's request seq (SKS-089), so it must only ever
                // stop the familiar's own cast, never the player's (Q-1007).
                let failed = caster.or(own);
                // SKC-035 (Q-2565): the held use refused at its turn is no longer held.
                if let Some(seq) = seq
                    && failed == own
                {
                    world.skills.answered(*seq);
                }
                let token = world.skills.active.iter().find_map(|(&token, active)| {
                    (Some(active.caster) == failed
                        && active.skill == *skill
                        && !matches!(active.phase, Phase::Landed | Phase::Cancelled)
                        && ((seq.is_some() && active.seq == *seq)
                            || (cast.is_some() && active.id == *cast)
                            || active.local_item && active.id.is_none() && cast.is_none() && seq.is_none()))
                    .then_some(token)
                });
                if let Some(token) = token {
                    self.stop_skill(token, false);
                    // SKC-055: an own failure ends aiming and its circle effects, also when the aim being picked
                    // is not this cast's own (a ground pick started while the refused cast was waiting).
                    if failed == own {
                        self.cancel_skill_pick();
                    }
                }
            }
            ServerMessage::SkillInterrupted { caster, cast, .. } => {
                let token = world.skills.active.iter().find_map(|(&token, active)| {
                    (active.caster == *caster && active.id == Some(*cast) && active.phase != Phase::Landed)
                        .then_some(token)
                });
                if let Some(token) = token {
                    self.stop_skill(token, false);
                }
            }
            ServerMessage::Death { id, .. } if Some(*id) == own => {
                world.skills.empty_queue();
                world.skills.triggers.clear();
                let tokens: Vec<_> = world
                    .skills
                    .active
                    .iter()
                    .filter_map(|(&token, cast)| (cast.caster == *id && cast.awaits_fire()).then_some(token))
                    .collect();
                for token in tokens {
                    self.stop_skill(token, false);
                }
            }
            ServerMessage::EntityDespawn { id, .. } | ServerMessage::CompanionGone { id, .. } => {
                let tokens: Vec<_> = world
                    .skills
                    .active
                    .iter()
                    .filter_map(|(&token, cast)| {
                        (cast.caster == *id && cast.phase != Phase::Landed).then_some(token)
                    })
                    .collect();
                for token in tokens {
                    self.stop_skill(token, false);
                }
            }
            _ => {}
        }
        if self
            .world_entities()
            .and_then(|store| store.own_entity())
            .is_some_and(|own| own.life != Life::Alive)
            && self
                .world_entities
                .as_ref()
                .is_some_and(|world| world.skills.picking.is_some())
        {
            self.cancel_skill_pick();
        }
    }

    fn bind_skill(&mut self, announced: Announcement) -> Option<u32> {
        let skill = self.skill(announced.skill)?;
        let main = skill.main();
        let now = self.time.now;
        let automatic = self
            .world_entities()
            .and_then(|store| crate::world::pick::auto_attack_skill(&self.content, store))
            == Some(announced.skill);
        let world = self.world_entities.as_mut()?;
        let caster = world.store.get(announced.caster)?;
        let npc = caster.kind != Kind::Player;
        let own = world.store.own() == Some(caster.id);
        let seq = announced.seq.filter(|_| own);
        // SKC-035 (Q-2565): a held use the server starts is no longer held; it presents from this answer, as a cast
        // the client did not predict.
        if let Some(seq) = seq {
            world.skills.answered(seq);
        }
        let existing = world.skills.find(caster.id, announced.cast, announced.skill, seq);
        let token = existing.unwrap_or_else(|| {
            world.skills.insert(Cast {
                skill: announced.skill,
                caster: announced.caster,
                seq,
                main: main || npc,
                local_item: own && seq.is_none(),
                ..Cast::new()
            })
        });
        if existing.is_none() && own && seq.is_none() && automatic {
            world.skills.automatic_started = Some(now);
            if let Some(cast) = world.skills.active.get_mut(&token) {
                cast.automatic = true;
            }
        }
        if let Some(target) = announced.target
            && world
                .store
                .get(target)
                .is_none_or(|entity| entity.kind.is_character())
        {
            world.store.track_stance_target(announced.caster, target);
        }
        let active = world.skills.active.get_mut(&token)?;
        if own {
            client_trace!(
                "skill",
                "the server announces own cast {} of skill {} on {:?} (seq {:?}, automatic {}): token #{token} {}, \
                 its target was {:?}",
                announced.cast,
                announced.skill,
                announced.target,
                announced.seq,
                active.automatic,
                if existing.is_some() { "known" } else { "new" },
                active.target
            );
        }
        active.id = Some(announced.cast);
        active.target = announced.target;
        active.point = announced.point.map(Vec3::from_array);
        active.expires = self.time.now + 65.0;
        Some(token)
    }

    fn prepare_skill(&mut self, token: u32, cast_time: f32, confirmed: bool) {
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let Some(active) = world.skills.active.get_mut(&token) else {
            return;
        };
        if confirmed && active.phase == Phase::Fire && !active.confirmed_fire && !active.prepared {
            if let Some(serial) = active.overlay.take() {
                world.store.end_skill_action(active.caster, serial);
            }
            active.hits.clear();
            active.cast_effect_started = false;
            world.skills.visuals.push(CastVisual::Stop {
                token,
                flight_only: false,
            });
        } else if !matches!(active.phase, Phase::Request | Phase::Prepare) {
            if confirmed && active.phase == Phase::Fire {
                self.start_caster_effect(token, true);
            }
            return;
        }
        active.phase = Phase::Prepare;
        active.instant &= cast_time <= 0.0;
        let now = self.time.now;
        if active.predicted {
            let start = *active.started_at.get_or_insert(now);
            const TICKS_PER_SECOND: f32 = 20.0;
            // SKC-052, SKS-034 (Q-2390): start + ⌈(cast time × `fire_at` + `fire_delay`) × 20⌉ ticks.
            let delay = if cast_time > 0.0 { active.fire_delay } else { 0.0 };
            let fire_seconds = (f64::from(cast_time) * active.fire_fraction + delay) as f32;
            let ticks = (fire_seconds * TICKS_PER_SECOND).ceil();
            active.fire_at = Some(start + f64::from(ticks) / f64::from(TICKS_PER_SECOND));
        }
        if confirmed {
            active.expires = now + f64::from(cast_time) + active.fire_delay + 5.0;
        }
        let caster = active.caster;
        let skill_id = active.skill;
        let main = active.main;
        let placed = active.point.is_some();
        let own = world.store.own() == Some(caster);
        let first = !std::mem::replace(&mut active.prepared, true);
        // INP-066 (Q-2564): with `aim.cast_clears_target` the start of the own ground cast drops the target, whatever
        // the fixing press found. Only a cast with a cast time starts: a predicted one prepares only then, and the
        // server announces no start for one without (it fires at once); a refused skill is never sent.
        if first && own && placed && self.content.profile.bool("aim.cast_clears_target") == Some(true) {
            world.skills.drops_target = true;
        }
        // SKC-051 (Q-2537): a requested cast with a cast time has sent its stop before its `SkillCast`
        // (`send_checked_skill`); an item's cast, or one whose cast time only the server's `SkillCastStart` gives,
        // stops here.
        let stop_moving = own && main && !std::mem::replace(&mut active.movement_stopped, true);
        if stop_moving {
            self.stop_for_own_cast(caster);
        }
        if first {
            self.start_skill_music(token);
            if main {
                self.skill_action(token, false, Some(cast_time));
            }
        } else if confirmed {
            let stretch_min = self.content.profile.float("skills.stretch_min").unwrap_or(0.1) as f32;
            if cast_time > stretch_min
                && self
                    .skill(skill_id)
                    .is_some_and(|skill| skill.boolean("stretch", true))
                && let Some(world) = &mut self.world_entities
                && let Some(active) = world.skills.active.get(&token)
                && let Some(overlay) = active.overlay
            {
                world.store.retime_skill_action(caster, overlay, cast_time);
            }
        }
        self.start_caster_effect(token, confirmed);
        self.update_skill_lock();
    }

    /// SKC-051 (Q-2537): the own main cast's movement stop: sitting is left (the figure's and the controls', with
    /// `Posture`), the player stops and the stop is reported, and the placement follows.
    fn stop_for_own_cast(&mut self, caster: EntityId) {
        let now = self.time.now;
        if let Some(world) = &mut self.world_entities {
            world.store.leave_skill_sit(caster);
        }
        let mut messages = Vec::new();
        if let Some(controls) = &mut self.world_controls {
            controls.stop_for_skill(now, &mut messages);
        }
        for message in messages {
            let _ = self.send_world(message);
        }
        self.sync_world_placement();
    }

    fn fire_skill(&mut self, token: u32, landing: Option<f32>) {
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let Some(active) = world.skills.active.get_mut(&token) else {
            return;
        };
        if matches!(active.phase, Phase::Cancelled | Phase::Landed) {
            return;
        }
        let first = active.phase != Phase::Fire;
        active.phase = Phase::Fire;
        let predicted_fire = active.fire_at.take();
        active.confirmed_fire = landing.is_some();
        let (caster, skill_id, main, instant) = (active.caster, active.skill, active.main, !active.prepared);
        let own = world.store.own() == Some(caster);
        if own && first {
            client_trace!(
                "skill",
                "own cast #{token} skill {skill_id} fires on {:?} ({}, automatic {})",
                active.target,
                if landing.is_some() {
                    "the server's SkillFire"
                } else {
                    "predicted"
                },
                active.automatic
            );
            crate::world::client_trace::own_fire(skill_id, active.automatic);
        }
        let target = active.target;
        let point = active.point;
        let announce = own && !std::mem::replace(&mut active.using_announced, true);
        if first && own && active.predicted && landing.is_none() {
            // SKC-040, SKC-060 (Q-2377): the own fire on the client's clock: an instant skill's on the frame that took
            // its key, a timed cast's at its predicted fire.
            let fire = OwnCast {
                skill: skill_id,
                seq: active.seq,
                cast: active.id,
                start: predicted_fire.filter(|_| !instant).unwrap_or(self.time.now),
                cooldown: active.cooldown,
            };
            self.start_own_cooldown(fire);
        }
        if first {
            if instant {
                self.start_skill_music(token);
            }
            self.cast_visual(CastVisual::Stop {
                token,
                flight_only: false,
            });
            if instant || landing.is_some() {
                self.start_caster_effect(token, landing.is_some());
            }
            if main && instant {
                self.skill_action(token, false, None);
            }
            // SKC-057 (Q-2442): a cast with a cast time locks to the end of its stretched `cast_action`, which the
            // release about to replace it would otherwise prolong.
            if main
                && !instant
                && let Some(world) = &mut self.world_entities
                && let Some(active) = world.skills.active.get_mut(&token)
            {
                active.action_end = active
                    .cast_overlay
                    .and_then(|serial| world.store.skill_action_end(active.caster, serial));
            }
            if main {
                self.skill_action(token, true, None);
            }
            let Some(skill) = self.skill(skill_id) else { return };
            if let Some(visual) = self.skill_fire_visual(token, caster, target, point, skill, landing) {
                self.cast_visual(visual);
            }
            if announce {
                self.skill_feedback(skill_id, SkillString::Using);
            }
            self.clear_cast_aim(token);
        } else if let Some(landing) = landing {
            self.start_caster_effect(token, true);
            self.cast_visual(CastVisual::Retime { token, landing });
        }
        self.flush_hit_report(token);
        self.update_skill_lock();
    }

    fn start_own_cooldown(&mut self, fire: OwnCast) {
        let tick_rate = self.world_player().map_or(20, |player| player.tick_rate);
        let skills = self.content.tables.get("skills");
        if let Some(hud) = &mut self.hud {
            hud.items.hotkey.cooldowns.start_own(
                fire,
                |id| super::cooldown::group(skills?.get(id)?),
                &self.content.profile,
                tick_rate,
                self.time.now,
            );
        }
    }

    fn start_caster_effect(&mut self, token: u32, confirmed: bool) {
        let Some(cast) = self
            .world_entities
            .as_ref()
            .and_then(|world| world.skills.active.get(&token))
        else {
            return;
        };
        let Some(skill) = self.skill(cast.skill) else {
            return;
        };
        if cast.cast_effect_started || !confirmed && skill.name("cast_action").is_none() {
            return;
        }
        let Some(effect) = skill.number("cast_effect") else {
            return;
        };
        let caster = cast.caster;
        let joints = skill.list("cast_joints").filter_map(joint_value).collect();
        if let Some(world) = &mut self.world_entities
            && let Some(cast) = world.skills.active.get_mut(&token)
        {
            cast.cast_effect_started = true;
            world.skills.visuals.push(CastVisual::Prepare {
                token,
                caster,
                effect,
                joints,
            });
        }
    }

    fn start_skill_music(&mut self, token: u32) {
        let Some(world) = &self.world_entities else { return };
        let Some(active) = world.skills.active.get(&token).filter(|cast| !cast.music_checked) else {
            return;
        };
        let own = world.store.own();
        let eligible = world.store.get(active.caster).is_some_and(|caster| {
            caster
                .companion
                .is_some_and(|pet| pet.role == CompanionRole::Familiar && Some(pet.owner) == own)
                || (caster.kind == Kind::Player
                    && (Some(caster.id) == own
                        || self.content.profile.bool(BATTLE_ON_OTHERS_CASTS).unwrap_or(false)))
        });
        let start = eligible
            && self.skill(active.skill).is_some_and(|skill| {
                skill.name("affects") == Some("enemies") && !skill.flag("no_battle_music")
            });
        if let Some(world) = &mut self.world_entities {
            if let Some(active) = world.skills.active.get_mut(&token) {
                active.music_checked = true;
            }
            world.skills.battle_music |= start;
        }
    }

    /// Consume the battle music request from a qualifying skill cast.
    pub fn take_skill_battle_music(&mut self) -> bool {
        self.world_entities
            .as_mut()
            .is_some_and(|world| std::mem::take(&mut world.skills.battle_music))
    }

    /// Consume what starts battle music this frame: auto-attack turned on against a target or a
    /// qualifying skill cast (AUD-052).
    pub fn take_battle_trigger(&mut self) -> Option<cs_audio::game::music::BattleTrigger> {
        self.world_entities
            .as_mut()
            .and_then(crate::world::entities::WorldEntities::take_battle_trigger)
    }

    fn skill_action(&mut self, token: u32, release: bool, duration: Option<f32>) {
        let Some(world) = &self.world_entities else { return };
        let Some(active) = world.skills.active.get(&token) else {
            return;
        };
        let Some(skill) = self.skill(active.skill) else {
            return;
        };
        let Some(caster) = world.store.get(active.caster) else {
            return;
        };
        let target = active.point.or_else(|| {
            active
                .target
                .and_then(|id| world.store.get(id))
                .map(|entity| entity.motion.displayed.position)
        });
        let melee_target = active.target.filter(|_| skill.flag("melee_strike"));
        let already_struck = active
            .overlay
            .is_some_and(|serial| world.store.skill_struck_at_hit(active.caster, serial));
        // SKC-050, SKC-057 (Q-2289): a release action that replaces the cast's `cast_action` while it plays (an
        // instant cast's at once, at its fire) takes its place as the cast's action: the main cast stays busy while it
        // plays, and the player's commands end it as they would the `cast_action`.
        let continues_action = release
            && active
                .cast_overlay
                .is_some_and(|serial| world.store.skill_action_active(active.caster, serial));
        let npc = caster.kind != Kind::Player;
        let caster_id = caster.id;
        let own = world.store.own() == Some(caster_id);
        // ENT-050, SKC-050, SKC-057 (Q-2289, Q-2334, Q-2337): with `busy_through_action` a character's main cast stops
        // no movement: its `cast_action` or `release_action` plays on the whole body while the character moves, and
        // the next change of its movement state ends it.
        let keeps_moving =
            active.main && self.content.profile.bool("skills.busy_through_action") == Some(true);
        let action = skill
            .name(if release { "release_action" } else { "cast_action" })
            .map(str::to_owned);
        let npc_action = npc.then(|| {
            let (key, default) = if release {
                ("npc_release_action", "cast_release")
            } else {
                ("npc_cast_action", "cast_start")
            };
            self.content
                .profile
                .str(&format!("skills.{key}"))
                .unwrap_or(default)
                .to_owned()
        });
        let duration = duration.filter(|&time| {
            skill.boolean("stretch", true)
                && f64::from(time) > self.content.profile.float("skills.stretch_min").unwrap_or(0.1)
        });
        let Some(world) = &mut self.world_entities else {
            return;
        };
        if !release && let Some(target) = target {
            let heading = world.store.face_skill(caster_id, target);
            if own
                && let Some(controls) = &mut self.world_controls
                && let Some(heading) = heading
            {
                if let Some(active) = world.skills.active.get(&token) {
                    client_trace!(
                        "skill",
                        "own cast #{token} skill {} turns the player to {:?} at {:.2?} (SKC-051, ENT-034): heading \
                         {heading:.4}, automatic {}",
                        active.skill,
                        active
                            .point
                            .map_or_else(|| format!("{:?}", active.target), |_| "its point".to_owned()),
                        target.to_array(),
                        active.automatic
                    );
                }
                controls.turn_now(heading);
            }
        }
        let play = if keeps_moving {
            EntityStore::play_moving_skill_action
        } else {
            EntityStore::play_skill_action
        };
        let serial = play(
            &mut world.store,
            caster_id,
            action.as_deref(),
            npc_action.as_deref(),
            duration,
            self.time.now,
        );
        if let Some(serial) = serial {
            if !already_struck && melee_target.is_some() {
                world
                    .store
                    .set_skill_strike_target(caster_id, serial, melee_target);
            }
            if let Some(active) = world.skills.active.get_mut(&token) {
                active.overlay = Some(serial);
                if !release && action.is_some() || continues_action {
                    active.cast_overlay = Some(serial);
                }
                active.melee_target = melee_target;
            }
        }
    }

    fn clear_cast_aim(&mut self, token: u32) {
        if let Some(world) = &mut self.world_entities
            && world.skills.aim_owner == Some(token)
        {
            world.skills.aim_owner = None;
            self.cancel_skill_pick();
        }
    }

    /// SKC-057 (Q-2289): the rest of [`Casts::cancel_own_before_fire`]'s stop, once the frame's input is done: the
    /// cast's aim ends (SKC-055) and the lock follows.
    pub(crate) fn finish_own_cast_cancel(&mut self, token: u32) {
        self.clear_cast_aim(token);
        self.update_skill_lock();
    }

    fn stop_skill(&mut self, token: u32, keep_tombstone: bool) {
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let Some(active) = world.skills.active.get_mut(&token) else {
            return;
        };
        let caster = active.caster;
        if world.store.own() == Some(caster) {
            client_trace!(
                "skill",
                "own cast #{token} skill {} stops in phase {:?} (automatic {})",
                active.skill,
                active.phase,
                active.automatic
            );
        }
        if let Some(serial) = active.overlay.take() {
            world.store.end_skill_action(caster, serial);
        }
        active.phase = Phase::Cancelled;
        if !keep_tombstone {
            world.skills.active.remove(&token);
        }
        world
            .skills
            .pending_landings
            .retain(|effect| effect.token != Some(token));
        world.skills.visuals.push(CastVisual::Stop {
            token,
            flight_only: false,
        });
        self.clear_cast_aim(token);
        self.update_skill_lock();
    }

    fn update_skill_lock(&mut self) {
        let profile = &self.content.profile;
        let active = self
            .world_entities
            .as_mut()
            .is_some_and(|world| world.skills.refresh_lock(&mut world.store, profile));
        self.set_main_cast_pending(active);
    }

    pub(crate) fn skill_movement(&mut self, message: &ClientMessage) {
        use crate::session::messages::MoveMode;
        if !matches!(message, ClientMessage::MoveInput { mode, .. } if *mode != MoveMode::Stop) {
            return;
        }
        let Some(world) = &self.world_entities else { return };
        let token = world.skills.active.iter().find_map(|(&token, cast)| {
            (cast.main
                && world.store.own() == Some(cast.caster)
                && matches!(cast.phase, Phase::Request | Phase::Prepare)
                && self
                    .skill(cast.skill)
                    .is_some_and(|skill| skill.boolean("cancel_on_move", true)))
            .then_some(token)
        });
        if let Some(token) = token {
            self.stop_skill(token, true);
        }
    }

    /// Advance request deadlines and predicted fire on the simulation clock.
    ///
    /// SKC-052 (Q-2367, Q-2370): it runs after the frame's input (F6.1), so an input that cancels the own cast and is
    /// taken in its predicted fire's own frame comes first. A server `SkillFire` is shown when it comes.
    pub fn advance_skill_casts(&mut self) {
        let now = self.time.now;
        let Some(world) = &self.world_entities else { return };
        let expired: Vec<_> = world
            .skills
            .active
            .iter()
            .filter_map(|(&token, cast)| {
                let finishing = (cast.confirmed_fire || cast.phase == Phase::Landed)
                    && cast.action_locked(&world.store, &self.content.profile);
                (now >= cast.expires && !finishing).then_some((token, cast.phase))
            })
            .collect();
        let fires: Vec<_> = world
            .skills
            .active
            .iter()
            .filter_map(|(&token, cast)| {
                (now < cast.expires
                    && cast.phase == Phase::Prepare
                    && cast.fire_at.is_some_and(|at| now + 1e-6 >= at))
                .then_some(token)
            })
            .collect();
        for (token, phase) in expired {
            if matches!(phase, Phase::Landed | Phase::Cancelled) {
                if let Some(world) = &mut self.world_entities {
                    world.skills.active.remove(&token);
                }
            } else {
                self.stop_skill(token, false);
            }
        }
        for token in fires {
            self.fire_skill(token, None);
        }
        // SKC-057 (Q-2442): the lock of a cast with a cast time ends with its stretched `cast_action`.
        if let Some(world) = &mut self.world_entities {
            for cast in world.skills.active.values_mut() {
                if cast.action_end.is_some_and(|end| now + 1e-6 >= end) {
                    cast.action_over = true;
                }
            }
        }
        if self.content.profile.bool("skills.busy_through_action") == Some(true) {
            self.update_skill_lock();
        }
    }

    /// Resolve authoritative effects after the entity animation step for this frame.
    pub fn advance_skill_landings(&mut self) {
        let now = self.time.now;
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let mut ready = Vec::new();
        world.skills.pending_landings.retain(|landing| {
            let pending = now < landing.until
                && landing
                    .caster
                    .zip(landing.overlay)
                    .is_some_and(|(caster, serial)| world.store.skill_hit_pending(caster, serial));
            if !pending {
                ready.push(landing.clone());
            }
            pending
        });
        for landing in ready {
            self.present_skill_landing(landing);
        }
    }

    fn present_skill_landing(&mut self, landing: Landing) {
        // SKC-054 (Q-2451): an over-time tick plays no `target_effect` and no shake.
        let visual = self
            .skill(landing.skill)
            .filter(|_| !landing.repeat)
            .and_then(|skill| self.skill_landing_visual(skill, &landing));
        // TST-051A item 4 (Q-2386): an entry of a skill that takes hp as it lands is a blow.
        let damaging = takes_hp(self.content.tables.get("skill_effects"), landing.skill);
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let own = landing.caster.is_some() && world.store.own() == landing.caster;
        for hit in &landing.entries {
            let _ = world.store.set_hp(hit.target, hit.hp_pct);
            // SKC-054 (Q-2451): nor does a tick start the `hit` overlay.
            if hit.hp < 0 && !landing.repeat && landing.melee_target != Some(hit.target) {
                world.store.react_to_skill(hit.target);
            }
        }
        if let Some(hud) = &mut self.hud {
            let text = Text {
                profile: &self.content.profile,
                catalog: &self.content.strings,
                language: &self.options.language,
            };
            for hit in &landing.entries {
                hud.skill_target_hp(&mut self.ui.windows, text.profile, hit.target, hit.hp_pct);
            }
            if own {
                hud.skill_hit_feedback(
                    &mut self.ui.windows,
                    text,
                    &world.store,
                    self.content.tables.get(cs_profile::engine::npcs::NPC_TEMPLATES),
                    &landing.entries,
                    // TST-051A item 10 (Q-2540): a later `SkillEffect` of a landed cast is a periodic tick; item 12
                    // (Q-2554): the first one after the client reported the flight's hit answers that report.
                    (damaging, landing.repeat, landing.projectile, self.time.now),
                );
            }
        }
        if let Some(visual) = visual {
            self.cast_visual(visual);
        }
    }

    /// Drains the presentation commands for rendered and headless scene hosts.
    pub fn take_skill_visuals(&mut self) -> Vec<CastVisual> {
        self.world_entities
            .as_mut()
            .map(|world| std::mem::take(&mut world.skills.visuals))
            .unwrap_or_default()
    }

    /// Accepts an FXR-095 hit from the scene. The token is bound to the wire cast ID here. One hit per cast is
    /// reported, while its flight is on; a straight shot reports one per projectile, also after an earlier
    /// projectile of the cast has landed (SKC-053, Q-2650).
    pub fn skill_projectile_hit(&mut self, hit: cs_world::effects::request::ProjectileHit) {
        let token = hit.cast;
        let (target, point, projectile) = (hit.target, hit.point, hit.projectile);
        let straight = self.straight_cast(token);

        if let Some(world) = &mut self.world_entities
            && let Some(active) = world.skills.active.get_mut(&token)
            && world.store.own() == Some(active.caster)
            && point.is_finite()
            && active.takes_hit(projectile, straight)
        {
            active.hits.push(HitReport {
                target,
                point,
                projectile,
            });
            self.flush_hit_report(token);
        }
    }

    /// SKC-053 (Q-2650): whether the cast of `token` is a straight shot ([`Self::straight_shot`]).
    fn straight_cast(&self, token: u32) -> bool {
        let Some(active) = self
            .world_entities
            .as_ref()
            .and_then(|world| world.skills.active.get(&token))
        else {
            return false;
        };
        self.skill(active.skill)
            .is_some_and(|skill| self.straight_shot(active.caster, skill, active.target, active.point))
    }

    fn flush_hit_report(&mut self, token: u32) {
        let straight = self.straight_cast(token);
        let Some(world) = &mut self.world_entities else {
            return;
        };
        let Some(active) = world.skills.active.get_mut(&token) else {
            return;
        };
        if (active.phase == Phase::Fire || (straight && active.phase == Phase::Landed))
            && active.confirmed_fire
            && let Some(cast) = active.id
        {
            let hits = std::mem::take(&mut active.hits);
            for hit in &hits {
                active.reported |= projectile_bit(hit.projectile);
            }
            for hit in hits {
                let _ = self.send_world(ClientMessage::ProjectileHit {
                    cast,
                    target: hit.target,
                    point: hit.point.to_array(),
                    projectile: hit.projectile,
                });
            }
        }
    }

    fn cast_visual(&mut self, effect: CastVisual) {
        if let Some(world) = &mut self.world_entities {
            world.skills.visuals.push(effect);
        }
    }
}

struct Announcement {
    caster: EntityId,
    cast: u32,
    skill: u32,
    target: Option<EntityId>,
    point: Option<[f32; 3]>,
    seq: Option<u16>,
}

impl Cast {
    /// FXR-095, SKC-053: whether a hit of projectile `index` is taken for a report: the cast's first, while its
    /// flight is on; for a straight shot, each projectile's first, also after an earlier projectile has landed
    /// (Q-2650).
    fn takes_hit(&self, index: u8, straight: bool) -> bool {
        if straight {
            matches!(self.phase, Phase::Fire | Phase::Landed)
                && self.reported & projectile_bit(index) == 0
                && !self.hits.iter().any(|hit| hit.projectile == index)
        } else {
            self.phase == Phase::Fire && self.hits.is_empty() && self.reported == 0
        }
    }

    /// SKC-057: this is the own main cast past its fire, its `cast_action` holding the lock of
    /// `skills.busy_through_action`.
    fn own_action(&self, own: Option<EntityId>, store: &EntityStore, profile: &Profile) -> bool {
        Some(self.caster) == own
            && self.main
            && matches!(self.phase, Phase::Fire | Phase::Landed)
            && self.action_locked(store, profile)
    }

    /// SKC-057 (Q-2319): this is the own main cast, before or past its fire, its `cast_action` playing from the cast's
    /// start under `skills.busy_through_action` ([`Self::own_action`] from the fire on).
    fn own_cast_action(&self, own: Option<EntityId>, store: &EntityStore, profile: &Profile) -> bool {
        Some(self.caster) == own
            && self.main
            && self.phase != Phase::Cancelled
            && self.action_locked(store, profile)
    }

    fn action_locked(&self, store: &EntityStore, profile: &Profile) -> bool {
        profile.bool("skills.busy_through_action") == Some(true)
            && self
                .cast_overlay
                .is_some_and(|serial| store.skill_action_active(self.caster, serial))
    }

    fn awaits_fire(&self) -> bool {
        matches!(self.phase, Phase::Request | Phase::Prepare)
            || self.phase == Phase::Fire && !self.confirmed_fire
    }

    /// SKC-050 (Q-1261): a cast that started no `cast_action` overlay ends at its fire, for the own
    /// cast at the predicted fire: it no longer locks input or counts as busy while its `SkillFire`
    /// is on the way.
    fn ended_at_fire(&self) -> bool {
        self.phase == Phase::Fire && self.cast_overlay.is_none()
    }

    /// Whether this cast keeps the caster's main slot busy (SKC-035, SKC-050).
    fn holds_main(&self) -> bool {
        self.main && self.awaits_fire() && !self.ended_at_fire()
    }

    fn locks_input(&self) -> bool {
        matches!(self.phase, Phase::Request | Phase::Prepare)
            || self.phase == Phase::Fire && self.id.is_none() && !self.ended_at_fire()
    }

    fn new() -> Self {
        Self {
            skill: 0,
            caster: 0,
            target: None,
            point: None,
            seq: None,
            id: None,
            phase: Phase::Request,
            main: true,
            predicted: false,
            prepared: false,
            cast_effect_started: false,
            movement_stopped: false,
            instant: false,
            item_timed: false,
            automatic: false,
            overlay: None,
            cast_overlay: None,
            action_end: None,
            action_over: false,
            melee_target: None,
            expires: 0.0,
            fire_at: None,
            fire_fraction: 1.0,
            fire_delay: 0.0,
            cooldown: 0.0,
            music_checked: false,
            hits: Vec::new(),
            reported: 0,
            local_item: false,
            confirmed_fire: false,
            using_announced: false,
            started_at: None,
        }
    }
}

fn joint_value(value: cs_formats::table::Value<'_>) -> Option<i16> {
    match value {
        cs_formats::table::Value::Int(value) => i16::try_from(value).ok(),
        _ => None,
    }
}

#[derive(Debug, Default)]
pub(crate) struct Feedback {
    casts: BTreeMap<u32, u32>,
    /// SKC-056, SKC-057 (Q-2391): the last own cast an interruption was shown for: a second one for the same cast
    /// (its step's `moved` and its `SkillCancel`'s `cancelled` both answered) prints nothing.
    interrupted: Option<u32>,
}

impl Feedback {
    pub(crate) fn observe(
        &mut self,
        text: Text<'_>,
        skills: Option<&Table>,
        own: Option<EntityId>,
        class: u16,
        message: &ServerMessage,
    ) -> Option<Line> {
        let settings = Settings::from_profile(text.profile);
        let (skill, string, colour) = match message {
            ServerMessage::SkillCastStart {
                caster, cast, skill, ..
            } if Some(*caster) == own => {
                self.casts.insert(*cast, *skill);
                return None;
            }
            ServerMessage::SkillFire { caster, cast, .. } if Some(*caster) == own => {
                self.casts.remove(cast);
                return None;
            }
            ServerMessage::SkillFailed {
                cast,
                skill,
                code,
                detail,
                ..
            } => {
                if let Some(cast) = cast {
                    self.casts.remove(cast);
                }
                if let Some(detail) = detail {
                    return Some(Line {
                        text: text.positional(&detail.text, &detail.args),
                        colour: settings.colour_error,
                    });
                }
                (Some(*skill), failed(*code), settings.colour_error)
            }
            ServerMessage::SkillInterrupted { caster, cast, reason } if Some(*caster) == own => {
                let skill = self.casts.remove(cast);
                if self.interrupted.replace(*cast) == Some(*cast) {
                    return None;
                }
                // SKC-056 (Q-2378): a hit, or the player's own move or cancel before the fire, fails the cast.
                if matches!(
                    reason,
                    SkillInterruptedReason::Hit
                        | SkillInterruptedReason::Moved
                        | SkillInterruptedReason::Cancelled
                ) {
                    return Some(Line {
                        text: text.optional_format(HudString::CastFailed.id(), &[])?,
                        colour: 0xffff3b3b,
                    });
                }
                (skill, interrupted(*reason)?, settings.colour_error)
            }
            ServerMessage::ZoneChange { .. } => {
                self.casts.clear();
                self.interrupted = None;
                return None;
            }
            ServerMessage::Death { id, .. } if Some(*id) == own => {
                self.casts.clear();
                self.interrupted = None;
                return None;
            }
            _ => return None,
        };
        let options = string.message(text.profile);
        if options.as_ref().is_some_and(|options| options.silent) {
            return None;
        }
        let id = options
            .as_ref()
            .and_then(|options| {
                options
                    .by_class
                    .iter()
                    .find(|row| row.classes.contains(&class))
                    .map(|row| row.string.as_str())
                    .or(options.string.as_deref())
            })
            .unwrap_or_else(|| string.id());
        let name = skill
            .and_then(|skill| skills?.get(skill))
            .and_then(|row| match row.get("name")? {
                cs_formats::table::Value::Text(id) => text.optional_format(id, &[]),
                _ => None,
            })
            .unwrap_or_default();
        Some(Line {
            text: text.optional_format(id, &[("name", Value::Text(&name))])?,
            colour: options.and_then(|options| options.colour).unwrap_or(colour),
        })
    }
}

fn failed(code: SkillCode) -> SkillString {
    match code {
        SkillCode::Unknown => SkillString::Unknown,
        SkillCode::NotKnown => SkillString::NotKnown,
        SkillCode::Dead => SkillString::Dead,
        SkillCode::Stunned => SkillString::Stunned,
        SkillCode::Silenced => SkillString::Silenced,
        SkillCode::State => SkillString::State,
        SkillCode::Busy => SkillString::Busy,
        SkillCode::Cooldown => SkillString::Cooldown,
        SkillCode::Zone => SkillString::Zone,
        SkillCode::Form => SkillString::Form,
        SkillCode::Weapon => SkillString::Weapon,
        SkillCode::NoMp => SkillString::NoMp,
        SkillCode::NoHp => SkillString::NoHp,
        SkillCode::NoItem => SkillString::NoItem,
        SkillCode::NoTarget => SkillString::NoTarget,
        SkillCode::BadTarget => SkillString::BadTarget,
        SkillCode::TooFar => SkillString::TooFar,
        SkillCode::Already => SkillString::Already,
        SkillCode::NotAllowed => SkillString::NotAllowed,
        SkillCode::Other => SkillString::Other,
    }
}

fn interrupted(reason: SkillInterruptedReason) -> Option<SkillString> {
    Some(match reason {
        SkillInterruptedReason::Stunned => SkillString::InterruptedStunned,
        SkillInterruptedReason::Silenced => SkillString::InterruptedSilenced,
        SkillInterruptedReason::TargetLost => SkillString::InterruptedTargetLost,
        SkillInterruptedReason::Died => SkillString::InterruptedDied,
        SkillInterruptedReason::Zone => SkillString::InterruptedZone,
        // SKC-056 (Q-2378): these print `hud.combat.cast_failed`; `failed` prints nothing.
        SkillInterruptedReason::Hit
        | SkillInterruptedReason::Moved
        | SkillInterruptedReason::Cancelled
        | SkillInterruptedReason::Failed => return None,
    })
}

#[cfg(test)]
mod feedback_tests {
    use cs_formats::strings::{self, Catalog};
    use cs_profile::engine::{engine_tables, profile_schema};

    use super::*;

    /// A catalog holding the cast-failed line and one optional interruption string.
    fn catalog() -> Catalog {
        let mut catalog = Catalog::new("en").unwrap();
        for (namespace, source) in [
            ("hud", &b"'hud.combat.cast_failed'='Casting failed'"[..]),
            (
                "skills",
                &b"'skills.messages.interrupted_stunned'='Stunned out of {name}'"[..],
            ),
        ] {
            let table = strings::parse_source("en", namespace, source).unwrap();
            catalog
                .insert(
                    &format!("strings/en/{namespace}.csstr"),
                    strings::write(&table).unwrap(),
                )
                .unwrap();
        }
        catalog
    }

    /// SKC-056 (Q-2378): the own player's cast interrupted by a hit, or by its own move or cancel before the fire,
    /// prints `hud.combat.cast_failed` in red; another reason prints its `skills.messages.interrupted_<reason>`
    /// only when that string is defined; another caster's interruption prints nothing.
    #[test]
    fn skc_056_q_2378_a_move_or_cancel_prints_the_cast_failed_line() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let catalog = catalog();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let interrupted = |caster: EntityId, reason| ServerMessage::SkillInterrupted {
            caster,
            cast: 41,
            reason,
        };
        let observe = |message: &ServerMessage| {
            Feedback::default()
                .observe(text, None, Some(1), 1, message)
                .map(|line| (line.text, line.colour))
        };
        let failed = Some(("Casting failed".to_owned(), 0xffff_3b3b));
        for reason in [
            SkillInterruptedReason::Hit,
            SkillInterruptedReason::Moved,
            SkillInterruptedReason::Cancelled,
        ] {
            assert_eq!(observe(&interrupted(1, reason)), failed, "{reason:?}");
            assert_eq!(
                observe(&interrupted(2, reason)),
                None,
                "{reason:?}: another caster's"
            );
        }
        // The other reasons keep their own strings, printed only when defined.
        assert_eq!(
            observe(&interrupted(1, SkillInterruptedReason::Stunned)).map(|(text, _)| text),
            Some("Stunned out of ".to_owned())
        );
        assert_eq!(observe(&interrupted(1, SkillInterruptedReason::Silenced)), None);
        assert_eq!(observe(&interrupted(1, SkillInterruptedReason::Failed)), None);
    }

    /// SKC-056, SKC-057 (Q-2391): a cast both the step (`moved`) and the `SkillCancel` (`cancelled`) interrupted prints
    /// its failure line once, in either order; the next cast's interruption prints again, and so does a cast id
    /// seen again after a zone change.
    #[test]
    fn skc_057_q_2391_a_cast_interrupted_twice_prints_its_line_once() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let catalog = catalog();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let interrupted = |cast, reason| ServerMessage::SkillInterrupted {
            caster: 1,
            cast,
            reason,
        };
        let lines = |feedback: &mut Feedback, messages: &[ServerMessage]| {
            messages
                .iter()
                .filter_map(|message| feedback.observe(text, None, Some(1), 1, message))
                .count()
        };
        let (moved, cancelled) = (SkillInterruptedReason::Moved, SkillInterruptedReason::Cancelled);
        for (first, second) in [(moved, cancelled), (cancelled, moved)] {
            let mut feedback = Feedback::default();
            let pair = [interrupted(41, first), interrupted(41, second)];
            assert_eq!(lines(&mut feedback, &pair), 1, "{first:?} then {second:?}");
            assert_eq!(
                lines(&mut feedback, &[interrupted(42, first)]),
                1,
                "the next cast"
            );
            let zone = ServerMessage::ZoneChange {
                zone: 2,
                position: [0.0; 3],
                heading: 0.0,
            };
            assert_eq!(
                lines(&mut feedback, &[zone, interrupted(42, second)]),
                1,
                "after a zone change"
            );
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod queue_tests {
    use cs_profile::engine::{engine_tables, profile_schema};

    use super::*;
    use crate::{front::roles::FrontContent, session::messages::CharState, world::entities::WorldEntities};

    const OWN: EntityId = 1;

    fn profile() -> Profile {
        Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap())
    }

    /// The own player entered, with no casts.
    fn world() -> WorldEntities {
        let content = FrontContent::empty(profile()).unwrap();
        let mut world = WorldEntities::new(&content.profile, 1);
        assert!(world.observe(
            &ServerMessage::EnterWorld {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                character: Box::new(CharState {
                    id: u64::from(OWN),
                    name: "Tester".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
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
                    experience_next: 0,
                    flags: 0,
                    social: None,
                }),
                tick: 0,
                tick_rate: 20,
                time_of_day: 12.0,
                entity: OWN,
            },
            &content,
            0.0
        ));
        assert_eq!(world.store.own(), Some(OWN));
        world
    }

    /// An own main cast drawing (its prepare stage): the server's automatic cast `id` (no `seq`), or a pressed one.
    fn drawing(id: u32, automatic: bool) -> Cast {
        Cast {
            skill: if automatic { 17 } else { 2 },
            caster: OWN,
            seq: (!automatic).then_some(1),
            id: Some(id),
            main: true,
            phase: Phase::Prepare,
            prepared: true,
            local_item: automatic,
            automatic,
            ..Cast::new()
        }
    }

    /// SKC-035 (Q-2565): a held use replaced by a later one, or dropped with the queue (auto-attack going off or on, a
    /// weapon change, death), is no longer queued, and its `SkillFailed` prints nothing, once. The use still held, or
    /// one the server has answered (started, or refused at its turn), is not among them. A use queued behind a pressed
    /// cast replaces the held one too, and a held one replaces the one queued here.
    #[test]
    fn skc_035_q_2565_only_a_replaced_or_dropped_held_use_fails_quietly() {
        let mut casts = Casts::default();
        casts.hold(1);
        casts.hold(2);
        assert!(casts.take_dropped(1), "replaced by 2");
        assert!(!casts.take_dropped(1), "once");
        assert!(!casts.take_dropped(2), "still held: its turn's failure prints");
        casts.answered(2);
        casts.empty_queue();
        assert!(!casts.take_dropped(2), "answered before the queue was emptied");
        casts.hold(3);
        casts.empty_queue();
        assert!(casts.take_dropped(3), "dropped with the queue");
        casts.hold(4);
        casts.queue(Trigger::new(5, None));
        assert!(
            casts.take_dropped(4),
            "replaced by a use queued behind a pressed cast"
        );
        casts.hold(6);
        assert!(
            casts.queued.is_none(),
            "the held use replaces the one queued here"
        );
    }

    /// SKC-035 (Q-2565): only the own automatic cast makes a busy use one for the server to hold: while it draws, not
    /// after its fire, and never a pressed cast, behind which a use waits for the cast's end as before.
    #[test]
    fn skc_035_q_2565_a_use_is_held_only_behind_the_own_automatic_cast() {
        let profile = profile();
        let mut world = world();
        let shot = world.skills.insert(drawing(50, true));
        assert!(world.skills.automatic_busy(&world.store, &profile));
        let cast = world.skills.active.get_mut(&shot).unwrap();
        cast.phase = Phase::Fire;
        cast.confirmed_fire = true;
        assert!(
            !world.skills.automatic_busy(&world.store, &profile),
            "after its fire"
        );
        world.skills.insert(drawing(40, false));
        assert!(
            !world.skills.automatic_busy(&world.store, &profile),
            "a pressed cast"
        );
    }
}
