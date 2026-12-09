//! Transitions and timers for ENT-070 to ENT-076.

use cs_profile::engine::entities::{DeathEffectSource, EntitySettings};
use glam::Vec3;

use super::{Entity, EntityId, EntityStore, Fade, Kind, Life, state};
use crate::effects::{
    motion::Motion,
    request::{Destination, EffectRequest, EntityJoint},
};

#[derive(Debug, Default)]
pub(super) struct State {
    pub reported: Option<f64>,
    pub started: Option<f64>,
    pub corpse_at: Option<f64>,
    pub despawn: bool,
    pub fade: Option<Fade>,
    pub killing_strike: Option<KillingStrike>,
    push: Option<Push>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct KillingStrike {
    pub variant: u8,
    pub push_from: Option<Vec3>,
}

#[derive(Debug)]
struct Push {
    origin: Vec3,
    direction: Vec3,
}

impl State {
    pub fn spawned(started: Option<f64>) -> Self {
        Self {
            started,
            reported: started,
            corpse_at: started,
            ..Self::default()
        }
    }

    pub fn variant(&self) -> Option<u16> {
        self.killing_strike.map(|strike| u16::from(strike.variant))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DeathEffect {
    pub id: u32,
    pub entity: EntityId,
    pub position: glam::Vec3,
    pub heading: f32,
}

impl DeathEffect {
    pub fn request(
        self,
        source: DeathEffectSource,
        viewer: Option<EntityId>,
        target_present: bool,
    ) -> EffectRequest {
        let target = EntityJoint {
            entity: self.entity,
            joint: -1,
        };
        let source = match source {
            DeathEffectSource::Viewer => viewer.map(|entity| EntityJoint { entity, joint: 0 }),
            DeathEffectSource::SelfEntity => Some(target),
        };
        let destination = if target_present {
            Destination::Entity(target)
        } else {
            Destination::Point(self.position)
        };
        EffectRequest {
            effect_id: self.id,
            source,
            destination,
            motion: Motion::Fixed,
            tag: None,
        }
    }
}

impl Entity {
    pub(super) fn mark_dead(&mut self, now: f64) {
        self.state |= state::DEAD;
        if self.life == Life::Alive {
            self.life = Life::Doomed;
            self.death.reported = Some(now);
            self.motion.stop();
        }
    }

    pub(super) fn revive(&mut self, snap: bool) {
        self.life = Life::Alive;
        self.death = State::default();
        self.anim.base_reset(snap);
    }

    pub(super) fn corpse(&mut self, now: f64) {
        self.life = Life::Corpse;
        self.death.corpse_at = Some(now);
    }

    fn begin_death(&mut self, now: f64, own: bool, effects: &mut Vec<DeathEffect>) {
        self.life = Life::Dying;
        self.death.started = Some(now);
        if let Some(from) = self.death.killing_strike.and_then(|strike| strike.push_from) {
            let origin = self.motion.displayed.position;
            let direction = (origin - from).with_y(0.0).normalize_or_zero();
            if direction != Vec3::ZERO {
                self.death.push = Some(Push { origin, direction });
            }
        }
        self.anim.overlay = None;
        if let Some(id) = self.death_effect {
            effects.push(DeathEffect {
                id,
                entity: self.id,
                position: self.motion.displayed.position,
                heading: self.motion.displayed.heading,
            });
        }
        if self.remove_on_death && !own {
            self.life = Life::Removing;
            self.fade = Fade::fixed(0.0);
        }
    }

    pub(super) fn advance_death_push(
        &mut self,
        now: f64,
        settings: &EntitySettings,
        ground: &impl Fn(Vec3) -> Option<f32>,
    ) {
        let (Some(start), Some(push)) = (self.death.started, &self.death.push) else {
            return;
        };
        if self.life != Life::Dying || settings.death_push_speed == 0.0 {
            return;
        }
        let end = settings.death_push_end;
        let hold = settings.death_push_hold;
        let t = ((now - start) as f32).clamp(0.0, end);
        let falloff = (t - hold).max(0.0);
        let distance = settings.death_push_speed * (t.min(hold) + falloff * (end - hold - 0.5 * falloff));
        let scale = settings.death_push_base
            + if self.traits.radius > 0.0 {
                settings.death_push_radius_factor / self.traits.radius
            } else {
                0.0
            };
        let position = push.origin + push.direction * (distance * scale);
        let height = ground(position).unwrap_or(self.motion.displayed.position.y);
        self.motion.displayed.position = position.with_y(height);
    }

    fn update_corpse(&mut self, now: f64, settings: &EntitySettings, own: bool) {
        let Some(start) = self.death.started else { return };
        if self.life == Life::Dying && now >= start + f64::from(settings.die_max) {
            self.corpse(start + f64::from(settings.die_max));
        }
        if own && !settings.corpse_players || self.death.fade.is_some() {
            return;
        }
        let player_fade = self.kind == Kind::Player && settings.corpse_players;
        if self.life != Life::Corpse && !(player_fade && self.life == Life::Dying && !self.death.despawn) {
            return;
        }
        if self.death.despawn {
            self.death.fade = Some(Fade::new(1.0, 0.0, &self.clock, now, settings.corpse_fade));
        } else if settings.corpse_remain > 0.0 && (self.kind != Kind::Player || player_fade) {
            let timer = if settings.corpse_from_death {
                self.death.reported.unwrap_or(start)
            } else {
                start
            };
            let expires = timer + f64::from(settings.corpse_remain);
            let fade_start = expires - f64::from(settings.corpse_fade);
            let from = if player_fade {
                fade_start
            } else {
                fade_start.max(self.death.corpse_at.unwrap_or(now))
            };
            if now >= from {
                // The fade's start is a client-clock stamp mapped onto the fade clock, so a clamped frame
                // advances the fade by at most its dt (ENG-022, Q-1678).
                self.death.fade = Some(Fade::new(
                    1.0,
                    0.0,
                    &self.clock,
                    from,
                    (expires - from).max(0.0) as f32,
                ));
            }
        }
    }

    pub fn corpse_opacity(&self, now: f64) -> f32 {
        self.death.fade.map_or(1.0, |fade| fade.at(&self.clock, now))
    }

    /// A despawn can leave a visual in the scene while a death animation or fade finishes.
    pub fn despawned(&self) -> bool {
        self.life == Life::Removing || self.death.despawn
    }

    pub fn death_playing(&self) -> bool {
        self.death.started.is_some() && self.life != Life::Alive
    }
}

impl EntityStore {
    pub fn death(&mut self, id: EntityId, now: f64) {
        if let Some(record) = self.known(id)
            && record.kind.is_character()
        {
            record.mark_dead(now);
            record.hp_pct = 0;
            self.advance_death(now);
        }
    }

    pub(super) fn advance_death(&mut self, now: f64) {
        let own = self.own;
        let settings = &self.settings;
        let pending = &self.pending;
        let effects = &mut self.death_effects;
        self.records.retain(|&id, entity| {
            if entity.life == Life::Doomed {
                let waits = entity
                    .action_kind()
                    .is_some_and(|kind| settings.death_wait_kinds.contains(&kind));
                if !waits {
                    entity.death.killing_strike = None;
                }
                if !waits || !pending.values().any(|strike| strike.attack.target == id) {
                    entity.begin_death(now, Some(id) == own, effects);
                }
            }
            entity.update_corpse(now, settings, Some(id) == own);
            let retained_player =
                entity.kind == Kind::Player && settings.corpse_players && !entity.death.despawn;
            (retained_player
                || entity
                    .death
                    .fade
                    .is_none_or(|fade| !fade.done(&entity.clock, now)))
                && (entity.life != Life::Removing || !entity.fade.done(&entity.clock, now))
        });
        self.pending.retain(|_, strike| {
            self.records
                .get(&strike.attack.target)
                .is_some_and(|target| matches!(target.life, Life::Alive | Life::Doomed))
        });
        self.bodies
            .retain(|_, body| !body.death.fade.is_some_and(|fade| fade.done(&body.clock, now)));
    }

    pub fn drain_death_effects(&mut self) -> impl Iterator<Item = DeathEffect> + '_ {
        self.death_effects.drain(..)
    }
}

#[cfg(test)]
#[test]
fn ent_070_death_effect_can_take_its_orientation_from_the_viewer() {
    let death = DeathEffect {
        id: 13,
        entity: 2,
        position: Vec3::X,
        heading: 0.3,
    };
    let viewer = death.request(DeathEffectSource::Viewer, Some(1), true);
    assert_eq!(viewer.effect_id, 13);
    assert_eq!(viewer.source, Some(EntityJoint { entity: 1, joint: 0 }));
    assert_eq!(
        viewer.destination,
        Destination::Entity(EntityJoint { entity: 2, joint: -1 })
    );
    assert_eq!(viewer.motion, Motion::Fixed);
    let own = death.request(DeathEffectSource::SelfEntity, Some(1), true);
    assert_eq!(own.source.map(Destination::Entity), Some(own.destination));
    let removed = death.request(DeathEffectSource::Viewer, Some(1), false);
    assert_eq!(removed.source, viewer.source);
    assert_eq!(removed.destination, Destination::Point(death.position));
}
