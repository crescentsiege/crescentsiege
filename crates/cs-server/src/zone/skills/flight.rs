use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use cs_proto::{EntityId, ProjectileHit, Role, ServerMessage, SkillEffect, SkillHit};
use cs_script::Value;
use cs_storage::{CharId, CooldownKey};

use crate::zone::{Zone, ZoneSession, npc::combat};

use super::{
    casting::{Cast, ticks_after_fire},
    distance,
};

pub(super) struct Flight {
    pub(super) cast: Cast,
    pub(super) ready: u64,
    pub(super) origin: [f32; 3],
    pub(super) source: Value,
    pub(super) character: Option<CharId>,
    pub(super) session: Option<ZoneSession>,
    pub(super) cooldown: Option<CooldownKey>,
    /// The `mp` cost left to take at landing, once an effect of the cast took hold on its
    /// target (SKS-110 `skill_cost.on_effect`, Q-2375); 0 when it was taken at fire.
    pub(super) mp_on_effect: u32,
}

impl Flight {
    /// A flight fired `offset` into the current tick (zero for a fire in a tick): its landing is
    /// the first boundary at or after the fire's own moment + its flight time (SKS-038, SKC-052,
    /// Q-2373).
    pub(super) fn new(
        zone: &Zone,
        mut cast: Cast,
        speed: f64,
        offset: Duration,
        cooldown: Option<CooldownKey>,
    ) -> Self {
        let player = zone
            .residents
            .get(&zone.companion_owner(cast.caster).unwrap_or(cast.caster));
        let origin = zone
            .entity_ref(cast.caster)
            .map_or([0.0; 3], |entity| entity.position());
        let destination = cast.point.or_else(|| {
            cast.target
                .and_then(|target| zone.entity_ref(target))
                .map(|target| target.position())
        });
        let delay = destination.filter(|_| speed > 0.0).map_or(0, |point| {
            ticks_after_fire(offset, (distance(origin, point) / speed).min(60.0), zone.hz)
        });
        // The landing hook resolves aim-centred areas from a point or the skill's
        // table aim. An NPC action can override that aim without changing the row.
        if cast.input.around_self() {
            cast.point = Some(origin);
        }
        Self {
            cast,
            ready: zone.tick.saturating_add(delay),
            origin,
            source: combat::view(zone, cast.caster).map_or(Value::Nil, |view| view.value()),
            character: player.map(|player| player.character.id),
            session: player.map(|player| player.session.clone()),
            cooldown,
            mp_on_effect: 0,
        }
    }
}

#[derive(Default)]
pub(in crate::zone) struct Flights {
    by_id: BTreeMap<u32, Flight>,
    due: BTreeSet<(u64, u32)>,
    per_caster: BTreeMap<EntityId, usize>,
}

impl Flights {
    pub(super) fn contains(&self, cast: u32) -> bool {
        self.by_id.contains_key(&cast)
    }

    /// SKS-039 (Q-2436): whether a shot `caster` kept at a lost target is in flight.
    pub(super) fn lost_shot(&self, caster: EntityId) -> bool {
        self.per_caster.contains_key(&caster)
            && self
                .by_id
                .values()
                .any(|flight| flight.cast.caster == caster && flight.cast.lost_target)
    }

    pub(super) fn landing_tick(&self, flight: &Flight, fire: u64) -> u64 {
        if self.by_id.len() >= 20_000
            || self
                .per_caster
                .get(&flight.cast.caster)
                .copied()
                .unwrap_or_default()
                >= 16
        {
            fire
        } else {
            flight.ready
        }
    }

    pub(super) fn insert(&mut self, flight: Flight) {
        *self.per_caster.entry(flight.cast.caster).or_default() += 1;
        self.due.insert((flight.ready, flight.cast.id));
        self.by_id.insert(flight.cast.id, flight);
    }

    fn remove(&mut self, id: u32) -> Option<Flight> {
        let flight = self.by_id.remove(&id)?;
        self.due.remove(&(flight.ready, id));
        if let Some(count) = self.per_caster.get_mut(&flight.cast.caster) {
            *count -= 1;
            if *count == 0 {
                self.per_caster.remove(&flight.cast.caster);
            }
        }
        Some(flight)
    }

    fn pop_due(&mut self, tick: u64) -> Option<Flight> {
        let &(ready, cast) = self.due.first()?;
        if ready <= tick { self.remove(cast) } else { None }
    }
}

impl Zone {
    pub(super) async fn tick_flights(&mut self) {
        while let Some(flight) = self.flights.pop_due(self.tick) {
            self.apply_effects(flight, false).await;
        }
    }

    pub(super) async fn projectile_hit(&mut self, caster: EntityId, report: ProjectileHit) {
        if !self.residents.get(&caster).is_some_and(|player| player.alive()) {
            return;
        }
        let Some(flight) = self.flights.by_id.get(&report.cast).filter(|flight| {
            flight.cast.caster == caster || self.companion_owner(flight.cast.caster) == Some(caster)
        }) else {
            return;
        };
        let matches = match report.target {
            Some(target) => Some(target) == flight.cast.target,
            None => flight
                .cast
                .point
                .is_some_and(|aim| distance(aim, report.point) <= self.simulation.skills.ground_hit_radius),
        };
        if matches {
            let early = self.simulation.skills.hit_report_early * f64::from(self.hz);
            if flight.ready.saturating_sub(self.tick) as f64 > early {
                return;
            }
        } else if report.target.is_some() {
            return;
        }
        if let Some(flight) = self.flights.remove(report.cast) {
            if matches {
                self.apply_effects(flight, false).await;
            } else {
                self.send_skill_effect(flight.cast, true, &[]);
            }
        }
    }

    pub(super) fn send_skill_effect(&self, cast: Cast, blocked: bool, entries: &[SkillHit]) {
        let point = if cast.input.around_self() {
            None
        } else {
            cast.point
        };
        self.send_effect_entries(
            cast.id,
            cast.input.skill,
            Some(cast.caster),
            point,
            blocked,
            entries,
        );
    }

    pub(super) fn send_effect_entries(
        &self,
        cast: u32,
        skill: u32,
        source: Option<EntityId>,
        point: Option<[f32; 3]>,
        blocked: bool,
        entries: &[SkillHit],
    ) {
        let mut recipients = source.map_or_else(BTreeSet::new, |id| self.neighbours(id));
        if let Some(id) = source.filter(|id| self.residents.contains_key(id)) {
            recipients.insert(id);
        }
        if let Some(point) = point {
            recipients.extend(
                self.player_regions
                    .nearby(self.regions.at(point), source.unwrap_or(0)),
            );
        }
        for entry in entries {
            recipients.extend(self.neighbours(entry.target));
            if self.residents.contains_key(&entry.target) {
                recipients.insert(entry.target);
            }
        }
        for viewer in recipients {
            let Some(player) = self.residents.get(&viewer).filter(|player| !player.frozen) else {
                continue;
            };
            let known = |entity| entity == viewer || self.in_interest(viewer, entity);
            let caster = source.filter(|&id| self.entity_ref(id).is_some() && known(id));
            let filtered: Vec<_> = entries
                .iter()
                .filter(|entry| known(entry.target))
                .cloned()
                .collect();
            let sees_aim = point.is_some_and(|point| {
                self.regions
                    .within(self.regions.at(player.spawn.position), self.regions.at(point))
            });
            if caster.is_some() || sees_aim || !filtered.is_empty() {
                player.output.send(
                    Role::World,
                    ServerMessage::SkillEffect(SkillEffect {
                        cast,
                        skill,
                        caster,
                        point,
                        blocked,
                        entries: filtered,
                    }),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Flights;
    use crate::zone::skills::casting::test_flight;

    /// SKS-130: a landing leaving the air frees its place in the caster's 16; once the caster has
    /// 16 in the air again the next lands at fire.
    #[test]
    fn sks_130_a_removed_landing_frees_its_place_in_the_casters_sixteen() {
        let mut pending = Flights::default();
        for id in 0..16 {
            pending.insert(test_flight(1, id, 50));
        }
        assert_eq!(pending.landing_tick(&test_flight(1, 16, 50), 1), 1);
        assert!(pending.remove(3).is_some());
        assert!(!pending.contains(3) && pending.contains(4));
        assert_eq!(pending.landing_tick(&test_flight(1, 16, 50), 1), 50);
        pending.insert(test_flight(1, 16, 50));
        assert_eq!(pending.landing_tick(&test_flight(1, 17, 50), 1), 1);
        for id in (0..17).filter(|&id| id != 3) {
            assert!(pending.remove(id).is_some());
        }
        assert_eq!(pending.landing_tick(&test_flight(1, 18, 50), 1), 50);
    }
}
