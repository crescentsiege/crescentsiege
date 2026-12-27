//! Server result timing and consequences (ENT-060 to ENT-063).

use cs_profile::engine::entities::{MissPresentation, OwnSwing, StanceWhen};

use super::{Entity, EntityId, EntityStore, InvalidEntity, Kind, Life, anim::Request, sound};
use crate::{effects::glow::WeaponVisuals, movement::Mode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Hit,
    Miss,
    Critical,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackKind {
    Strike,
    Ranged,
    Special,
}

#[derive(Debug, Clone, Copy)]
pub struct Attack {
    pub attacker: EntityId,
    pub target: EntityId,
    pub kind: AttackKind,
    pub result: Outcome,
    pub hp: u8,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Pending {
    pub attack: Attack,
    serial: u64,
    deadline: f64,
    order: u64,
    guarding_miss: bool,
    /// ENT-060 (Q-2319): a movement command or auto-attack cut the own swing this strike waited on: it resolves at
    /// the `hit0` of the own entity's next swing or skill action, else unseen at its deadline.
    cut: bool,
}

enum StrikeTiming {
    Immediate,
    Pending,
    SkillImpact,
    /// ENT-060 (Q-2319): a cut swing's strike that no later `hit0` took up: no presentation, as a `miss`.
    Unseen,
}

#[derive(Debug, Clone, Copy)]
pub struct Impact {
    pub attack: Attack,
    pub position: glam::Vec3,
    pub right: WeaponVisuals,
    pub left: WeaponVisuals,
    pub player: bool,
}

impl EntityStore {
    pub fn set_own_attack_interval(&mut self, interval: f32) {
        self.own_attack_interval = Some(interval);
    }

    fn predicts_own_swing(&self) -> bool {
        self.settings.own_swing == OwnSwing::Predicted && self.own_attack_interval.is_some()
    }

    /// INP-085 uses the last swing's start and the latest server interval.
    pub fn own_swing_ready(&self, now: f64) -> bool {
        let last = if self.predicts_own_swing() {
            self.own_predicted_swing_at
        } else {
            self.own_attack_result_at
        };
        last.zip(self.own_attack_interval)
            .is_none_or(|(at, interval)| now >= at + f64::from(interval))
    }

    /// ENT-060: on a frame that passes the attackable test, a predicted swing starts once
    /// `attack_interval` has passed since the previous predicted swing, or at once without one, so
    /// switching auto-attack off and on or a target flickering at the reach or facing limit starts no
    /// extra swing (Q-1560). A swing still playing then is not restarted (Q-2289). This is
    /// [`Self::update_own_swing`] on an attackable frame without a movement command, with no chain kept.
    pub fn predict_own_swing(&mut self, now: f64) {
        self.update_own_swing(
            now,
            &mut OwnSwingChain::default(),
            OwnSwingFrame {
                armed: true,
                attackable: true,
                command: None,
                cut: false,
            },
        );
        if let Some(own) = self.own.and_then(|id| self.records.get_mut(&id)) {
            own.anim.chain(None);
        }
    }

    /// ENT-060 (Q-2289): the own entity's swings under `predicted` for one frame, before its animation.
    /// - The interval's swing: on a frame where `attack_interval` has passed since the last one (or none came
    ///   before), with the target attackable, a predicted swing starts; a swing still playing is not restarted. When
    ///   the interval started that swing (a reaction over it ended its repeat, Q-2292) it repeats again; a movement or
    ///   stop command's swing does not, and plays once. The target not attackable then ends the chain.
    /// - Repeats: when the interval's swing ends while the entity is `stopped`, another starts on that frame, and so
    ///   on, until `armed` goes off, another action or a movement command takes over, a reaction plays over the
    ///   swing (Q-2292; the interval passing while it still plays takes it up again), or the target is not
    ///   attackable when the interval has next passed. The chain marks the swing it holds, the entity's animation
    ///   update starts the next when that one ends, and the chain follows it here on the next frame.
    /// - Moving swings: on a forward, backward, click-to-move or stop command, with the target attackable, a
    ///   command that changed the movement state first ends the playing swing; then, when no swing plays,
    ///   `attack_moving` starts while moving and `attack` after a stop. It does not repeat by itself. A reaction
    ///   that took the swing's place on this frame stays for it (Q-2292).
    /// - The cut (Q-2316): on a frame where auto-attack went off or switched on against an attackable target
    ///   (`cut`), the playing swing ends first, on either controller and its closing included, and a reaction on
    ///   the upper body with it, so the base action follows by its own blend. The interval is not touched: the
    ///   next swing is the interval's, from its first frame, or a held key's command's on the next frame.
    ///
    /// Repeats and moving swings are not predicted swings for the interval or INP-085 (`own_swing_ready`), send
    /// nothing and present no strike of their own; an own `strike` result's pending strike resolves at the playing
    /// swing's `hit0` (ENT-060). Nothing starts under `on_result`, before an interval is known, or while not
    /// `armed`, which also ends the chain.
    pub fn update_own_swing(&mut self, now: f64, chain: &mut OwnSwingChain, frame: OwnSwingFrame) {
        let ready = self.own_swing_ready(now);
        let predicts = self.predicts_own_swing();
        if frame.cut
            && predicts
            && let Some(own) = self.own.and_then(|id| self.records.get_mut(&id))
        {
            chain.repeat = None;
            if let Some(serial) = own.anim.cut_own_swing(true) {
                cut_pending(&mut self.pending, own.id, serial);
            }
        }
        // Q-2319: a command that changes the movement state ends the playing swing, below or, on the main controller
        // as the entity starts to move, in its animation (ENT-050): its strike is a cut swing's.
        if predicts
            && frame.command.is_some_and(|command| command.changed)
            && let Some(own) = self.own.and_then(|id| self.records.get_mut(&id))
            && let Some(serial) = own.anim.swing_serial()
            && (playing_swing(own).is_none()
                || frame.armed && frame.attackable && !frame.cut && own.life == Life::Alive)
        {
            cut_pending(&mut self.pending, own.id, serial);
        }
        let Some(own) = self
            .own
            .and_then(|id| self.records.get_mut(&id))
            .filter(|own| predicts && frame.armed && own.life == Life::Alive)
        else {
            chain.repeat = None;
            if let Some(own) = self.own.and_then(|id| self.records.get_mut(&id)) {
                own.anim.chain(None);
            }
            return;
        };
        // Q-2316: on the cut's frame a held key's command starts no swing; the next frame's does.
        if let Some(command) = frame.command.filter(|_| frame.attackable && !frame.cut) {
            if command.changed && playing_swing(own).is_some() {
                own.anim.cut_own_swing(false);
            }
            if playing_swing(own).is_none()
                && own
                    .anim
                    .overlay
                    .as_ref()
                    .is_none_or(|overlay| !overlay.cast() && !own.anim.posture_transition())
                && !own.anim.struck_at(now)
            {
                own.overlay(
                    &mut self.bindings,
                    swing_request(own, AttackKind::Strike, None, true),
                );
            }
        }
        let current = own.anim.overlay.as_ref().map(|overlay| overlay.serial);
        if chain.repeat.is_some() {
            match own.anim.chained() {
                // The animation update started the chain's next swing when the last one ended.
                Some(next) => chain.repeat = Some(next),
                // A reaction over the chain's swing ended its repeat (Q-2292).
                None if chain.repeat == current => chain.repeat = None,
                None => {}
            }
        }
        if chain.repeat.is_some() && chain.repeat != current {
            chain.repeat = None;
            if current.is_none() && own.motion.displayed.movement == Mode::Stopped {
                chain.repeat = own.overlay(&mut self.bindings, interval_swing_request(own));
            }
        }
        if ready {
            if frame.attackable {
                // Under prediction the swing timer is the last predicted swing's start.
                self.own_predicted_swing_at = Some(now);
                // Q-2289: a swing still playing is not restarted. One the interval started (a reaction may have ended
                // its repeat, Q-2292) repeats again; a movement or stop command's swing plays once all the same.
                chain.repeat = match playing_swing(own) {
                    Some(serial) => own.anim.interval_swing().filter(|&interval| interval == serial),
                    None => own.overlay(&mut self.bindings, interval_swing_request(own)),
                };
            } else {
                chain.repeat = None;
            }
        }
        own.anim.chain(chain.repeat);
    }

    /// SKC-054, SKC-057 (Q-2289): the player ended a `melee_strike` skill's action before its hit event: its strike
    /// on `target` presents now, as the hit event would have.
    pub fn present_cut_skill_strike(&mut self, attacker: EntityId, target: EntityId, now: f64) {
        self.present_skill_strike(attacker, target, now);
    }

    pub fn mapped_action(&mut self, id: EntityId, action: u16, target: Option<EntityId>) {
        let position = target
            .and_then(|id| self.get(id))
            .map(|entity| entity.motion.displayed.position);
        if self.known(id).is_none() {
            return;
        }
        let Some(entity) = self.records.get_mut(&id) else {
            return;
        };
        if entity.life != Life::Alive {
            return;
        }
        let Some(kind) = entity.action_kind() else { return };
        let Some(row) = self
            .bindings
            .actions
            .iter()
            .find(|row| row.id == action && row.kinds.as_ref().is_none_or(|kinds| kinds.contains(&kind)))
        else {
            if self.bindings.unmapped.insert(action) {
                tracing::warn!(action, "unmapped entity action");
            }
            return;
        };
        if let Some(position) = position
            && entity.traits.turns
        {
            face(entity, position);
        }
        let mut request = Request::named(row.action.as_str());
        request.variant = row.variant;
        request.cast = row.strike;
        entity.overlay(&mut self.bindings, request);
    }

    pub fn attack(&mut self, attack: Attack, now: f64) -> Result<(), InvalidEntity> {
        self.attack_with_swing(attack, now, true, false)
    }

    pub fn attack_with_swing(
        &mut self,
        attack: Attack,
        now: f64,
        show_swing: bool,
        target_preparing_main_cast: bool,
    ) -> Result<(), InvalidEntity> {
        super::validate_percent(attack.hp)?;
        if let Some(previous) = self.pending.remove(&attack.attacker) {
            self.resolve_strike(
                previous.attack,
                now,
                previous.guarding_miss,
                StrikeTiming::Pending,
            );
        }

        let target = self
            .get(attack.target)
            .map(|entity| entity.motion.displayed.position);
        let own = self.own;
        let own_attack = Some(attack.attacker) == own;
        if own_attack {
            self.own_attack_result_at = Some(now);
        }
        let predicted = own_attack && attack.kind == AttackKind::Strike && self.predicts_own_swing();
        self.track_stance_target(attack.attacker, attack.target);
        let overlay = self.records.get_mut(&attack.attacker).and_then(|attacker| {
            if attacker.life != Life::Alive || !attacker.kind.is_character() {
                return None;
            }
            if predicted {
                return attacker.anim.pending_predicted_hit();
            }
            if !show_swing {
                return None;
            }
            let moving = attacker.motion.displayed.movement != Mode::Stopped;
            if !own_attack
                && !moving
                && attacker.traits.turns
                && let Some(target) = target
            {
                face(attacker, target);
            }
            let period = attacker
                .anim
                .last_attack
                .replace(now)
                .map(|last| (now - last) as f32)
                .filter(|&period| period > 0.0);
            if attack.kind != AttackKind::Strike
                && attacker
                    .anim
                    .overlay
                    .as_ref()
                    .is_some_and(|overlay| overlay.cast())
            {
                return attacker.anim.pending_hit();
            }
            let request = swing_request(attacker, attack.kind, period, false);
            attacker.overlay(&mut self.bindings, request)?;
            attacker.anim.pending_hit()
        });

        let Some(target) = self.records.get_mut(&attack.target) else {
            return Ok(());
        };
        if !matches!(target.life, Life::Alive | Life::Doomed) {
            return Ok(());
        }
        if target.life == Life::Alive {
            target.hp_pct = attack.hp;
        }
        if let Some(serial) = overlay
            && self.settings.strike_wait > 0.0
        {
            let for_target = self
                .pending
                .values()
                .filter(|pending| pending.attack.target == attack.target);
            if for_target.clone().count() >= usize::from(self.settings.pending_max)
                && let Some(old) = for_target.min_by_key(|pending| pending.order).copied()
                && let Some(old) = self.pending.remove(&old.attack.attacker)
            {
                self.resolve_strike(old.attack, now, old.guarding_miss, StrikeTiming::Pending);
            }
            self.strike_order = self.strike_order.wrapping_add(1);
            self.pending.insert(
                attack.attacker,
                Pending {
                    attack,
                    serial,
                    guarding_miss: target_preparing_main_cast,
                    cut: false,
                    order: self.strike_order,
                    deadline: now + f64::from(self.settings.strike_wait),
                },
            );
        } else {
            self.resolve_strike(attack, now, target_preparing_main_cast, StrikeTiming::Immediate);
        }
        Ok(())
    }

    /// ENT-061: the attacker's overlay `serial` fired its first `hit0`; `action` says it is a swing or a skill action,
    /// whose `hit0` also takes up a cut swing's strike (ENT-060, Q-2319).
    pub(super) fn strike_event(&mut self, attacker: EntityId, serial: u64, action: bool, now: f64) {
        if self
            .pending
            .get(&attacker)
            .is_some_and(|pending| pending.serial == serial || pending.cut && action)
            && let Some(pending) = self.pending.remove(&attacker)
        {
            self.resolve_strike(pending.attack, now, pending.guarding_miss, StrikeTiming::Pending);
        }
    }

    pub(super) fn expire_strikes(&mut self, now: f64) {
        let mut expired = Vec::new();
        self.pending.retain(|attacker, pending| {
            let deadline = self
                .records
                .get(&pending.attack.target)
                .filter(|target| target.life == Life::Doomed && self.settings.death_wait > 0.0)
                .and_then(|target| target.death.reported)
                .map_or(pending.deadline, |death| {
                    death + f64::from(self.settings.death_wait)
                });
            let gone = self
                .records
                .get(attacker)
                .is_none_or(|entity| entity.life != Life::Alive);
            let due = now >= deadline || gone;
            if due {
                // ENT-060 (Q-2319): a cut swing's strike that no `hit0` took up resolves unseen at its deadline.
                expired.push((*pending, pending.cut && !gone));
            }
            !due
        });
        expired.sort_by_key(|(strike, _)| strike.order);
        for (pending, unseen) in expired {
            let timing = if unseen {
                StrikeTiming::Unseen
            } else {
                StrikeTiming::Pending
            };
            self.resolve_strike(pending.attack, now, pending.guarding_miss, timing);
        }
    }

    fn resolve_strike(&mut self, attack: Attack, now: f64, guarding_miss: bool, timing: StrikeTiming) {
        if let Some(attacker) = self.records.get_mut(&attack.attacker) {
            attacker.anim.last_strike = Some(now);
        }
        if matches!(timing, StrikeTiming::Unseen) {
            // ENT-062 as for a `miss` under `miss_presentation = none`: nothing on the target, whose death, if this
            // was its killing strike, no longer waits on it (ENT-070).
            if let Some(target) = self.records.get_mut(&attack.target) {
                target.anim.last_strike = Some(now);
                if target.death.started.is_none() {
                    target.death.killing_strike = None;
                }
            }
            return;
        }
        let attacker = self.records.get(&attack.attacker);
        let victim = self.records.get(&attack.target).and_then(Entity::action_kind);
        let killing_strike = if attack.result != Outcome::Miss && attack.kind == AttackKind::Strike {
            attacker.zip(victim).and_then(|(attacker, victim)| {
                let weapon = attacker
                    .anim
                    .model
                    .as_ref()
                    .map_or("none", |model| model.weapon.as_ref());
                let style = self.death_styles.iter().find(|style| {
                    style.victims.contains(&victim) && style.weapons.iter().any(|kind| kind == weapon)
                })?;
                Some(super::death::KillingStrike {
                    variant: style.variant,
                    push_from: style.push.then_some(attacker.motion.displayed.position),
                })
            })
        } else {
            None
        };
        let mut presented = attack;
        let mut reaction = true;
        if attack.result == Outcome::Miss && self.settings.miss_presentation == MissPresentation::Hit {
            presented.result = if guarding_miss {
                Outcome::Block
            } else {
                Outcome::Hit
            };
            reaction = !guarding_miss;
        }
        if let Some(target) = self.records.get(&attack.target)
            && (target.life == Life::Alive || target.life == Life::Doomed && attack.result != Outcome::Miss)
            && presented.result != Outcome::Miss
        {
            let base = target.motion.displayed.position;
            let pose = base + glam::Vec3::Y * (target.traits.height * 0.5);
            let (right, left) = attacker.map_or(Default::default(), |entity| entity.weapons);
            let impact = Impact {
                attack: presented,
                position: pose,
                right,
                left,
                player: attacker.is_some_and(|attacker| attacker.kind == Kind::Player),
            };
            let blow_only = attack.result != Outcome::Miss
                // A reported death waiting for its killing strike (Doomed, death_wait) is a killing strike too.
                && (matches!(target.life, Life::Doomed | Life::Dying)
                    || (matches!(timing, StrikeTiming::Immediate) && attack.hp == 0));
            sound::queue_strike(&mut self.sounds, presented, attacker, target, self.own, blow_only);
            self.impacts.push(impact);
        }
        if let Some(target) = self.records.get_mut(&attack.target) {
            target.anim.last_strike = Some(now);
            if target.death.started.is_none() {
                target.death.killing_strike = killing_strike;
            }
            if target.life == Life::Alive && presented.result != Outcome::Miss && reaction && attack.hp > 0 {
                target.strike_reaction(
                    &mut self.bindings,
                    if presented.result == Outcome::Block {
                        "guard"
                    } else {
                        "hit"
                    },
                    self.settings.struck_while_moving,
                    (Some(attack.target) == self.own).then_some(now),
                );
            }
        }
    }

    pub fn track_stance_target(&mut self, attacker: EntityId, target: EntityId) {
        if self.settings.stance_when == StanceWhen::HostileTarget
            && Some(attacker) != self.own
            && let Some(entity) = self.records.get_mut(&attacker)
            && entity.kind == Kind::Player
            && entity.life == Life::Alive
        {
            entity.anim.target = Some(target);
        }
    }

    pub fn judge_stance_targets(
        &mut self,
        selected: Option<EntityId>,
        hostile: impl Fn(&Entity, &Entity, Option<&Entity>) -> bool,
    ) {
        if let Some(own) = self.own.and_then(|id| self.records.get_mut(&id))
            && own.anim.target != selected
        {
            own.anim.target = selected;
            own.anim.judge_base = true;
        }
        if self.settings.stance_when != StanceWhen::HostileTarget {
            return;
        }
        let stances: Vec<_> = self
            .records
            .values()
            .filter(|entity| entity.kind == Kind::Player)
            .map(|player| {
                let target = if Some(player.id) == self.own {
                    selected
                } else {
                    player.anim.target
                };
                (
                    player.id,
                    target
                        .and_then(|id| self.get(id))
                        .is_some_and(|target| hostile(player, target, self.own_entity())),
                )
            })
            .collect();
        for (id, hostile) in stances {
            if let Some(entity) = self.records.get_mut(&id) {
                entity.anim.hostile_target = hostile;
            }
        }
    }

    pub fn judge_own_base_action(&mut self) {
        if let Some(own) = self.own.and_then(|id| self.records.get_mut(&id)) {
            own.anim.judge_base = true;
        }
    }

    pub(super) fn present_skill_strike(&mut self, attacker: EntityId, target: EntityId, now: f64) {
        if let Some(entity) = self.get(target).filter(|entity| entity.life == Life::Alive) {
            self.resolve_strike(
                Attack {
                    attacker,
                    target,
                    kind: AttackKind::Strike,
                    result: Outcome::Hit,
                    hp: entity.hp_pct,
                },
                now,
                false,
                StrikeTiming::SkillImpact,
            );
        }
    }

    pub fn drain_impacts(&mut self) -> impl Iterator<Item = Impact> + '_ {
        self.impacts.drain(..)
    }
}

/// ENT-060 (Q-2289): what a frame gives the own entity's swings ([`EntityStore::update_own_swing`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnSwingFrame {
    /// Auto-attack is on against a target, and nothing forbids swinging: no main cast is in progress (SKC-050).
    pub armed: bool,
    /// The target passes the attackable test this frame (INP-063).
    pub attackable: bool,
    /// The player's forward, backward, click-to-move or stop command of this frame, if one was given.
    pub command: Option<SwingCommand>,
    /// Auto-attack went off this frame, whatever the cause, or switched on against an attackable target (Q-2316).
    pub cut: bool,
}

/// A movement command as ENT-060's swings see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwingCommand {
    /// The command changed the movement state.
    pub changed: bool,
}

/// The own entity's repeating swing (ENT-060, Q-2289), kept by the caller from frame to frame: the overlay of the
/// interval's swing, which another follows when it ends while the entity is `stopped`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnSwingChain {
    repeat: Option<u64>,
}

impl OwnSwingChain {
    /// Whether a swing that repeats is playing.
    pub fn repeating(&self) -> bool {
        self.repeat.is_some()
    }
}

/// ENT-060 (Q-2319): the own swing whose overlay `serial` a movement command or auto-attack cut leaves its pending
/// strike to the next own swing's or skill action's `hit0`.
fn cut_pending(pending: &mut std::collections::BTreeMap<EntityId, Pending>, own: EntityId, serial: u64) {
    if let Some(strike) = pending.get_mut(&own).filter(|strike| strike.serial == serial) {
        strike.cut = true;
    }
}

/// The serial of the own swing playing on `entity`, unless starting or ending a movement ends it this frame
/// (ENT-050).
fn playing_swing(entity: &Entity) -> Option<u64> {
    let overlay = entity.anim.overlay.as_ref()?;
    let moving = entity.motion.displayed.movement != Mode::Stopped;
    let (_, layer) = entity.animation_layers();
    layer
        .filter(|(name, _)| matches!(*name, "attack" | "attack_moving"))
        .filter(|_| overlay.upper || !moving)
        .map(|_| overlay.serial)
}

pub(super) fn swing_request(
    attacker: &Entity,
    kind: AttackKind,
    period: Option<f32>,
    predicted: bool,
) -> Request {
    let moving = attacker.motion.displayed.movement != Mode::Stopped;
    let name = match kind {
        AttackKind::Strike if moving && !attacker.whole_attack_while_moving() => "attack_moving",
        AttackKind::Ranged => "shoot",
        _ => "attack",
    };
    let mut request = Request::named(name);
    request.attack = true;
    request.attack_period = period;
    request.predicted = predicted;
    request
}

/// ENT-060 (Q-2289): the own predicted swing the interval starts, or a repeat of one; only these repeat.
pub(super) fn interval_swing_request(attacker: &Entity) -> Request {
    let mut request = swing_request(attacker, AttackKind::Strike, None, true);
    request.interval = true;
    request
}

fn face(entity: &mut Entity, position: glam::Vec3) {
    let delta = position - entity.motion.displayed.position;
    if delta.x != 0.0 || delta.z != 0.0 {
        entity.motion.request_heading(delta.x.atan2(delta.z));
    }
}
