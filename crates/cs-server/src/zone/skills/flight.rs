use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use cs_proto::{EntityId, ProjectileHit, Role, ServerMessage, SkillEffect, SkillHit};
use cs_script::Value;
use cs_storage::{CharId, CooldownKey};

use crate::{
    data::skills::{Affects, Aim},
    zone::{Zone, ZoneSession, npc::combat},
};

use super::{
    casting::{Cast, ticks_after_fire},
    checks::Cost,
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
    /// SKS-036 `skill_cost.at_landing` (Q-2465): the costs checked at fire and taken at the
    /// landing, when it comes; `None` when they were taken at fire.
    pub(super) landing_cost: Option<Cost>,
    /// The fire's tick, its moment in it and the flight speed, for the flight time to an entity a
    /// ground cast meets (SKS-038, Q-2464).
    pub(super) fired: u64,
    pub(super) offset: Duration,
    pub(super) speed: f64,
    /// SKS-038 (Q-2464, `skills.ground_flight_hits = first`): the enemy a ground cast's projectile
    /// met; the cast lands on it alone, as on a cast's target, and searches no area.
    pub(super) first_hit: Option<EntityId>,
}

/// The ticks after a fire `offset` into its tick at which a flight from `origin` to `point` at
/// `speed` lands (SKS-038, at most 60 s); 0 without a flight.
fn flight_ticks(origin: [f32; 3], point: [f32; 3], speed: f64, offset: Duration, hz: u16) -> u64 {
    if speed > 0.0 {
        ticks_after_fire(offset, (distance(origin, point) / speed).min(60.0), hz)
    } else {
        0
    }
}

/// The horizontal distance from `point` to the segment from `from` to `to`.
fn distance_to_line(from: [f32; 3], to: [f32; 3], point: [f32; 3]) -> f64 {
    let [ax, az] = [f64::from(from[0]), f64::from(from[2])];
    let [dx, dz] = [f64::from(to[0]) - ax, f64::from(to[2]) - az];
    let [px, pz] = [f64::from(point[0]) - ax, f64::from(point[2]) - az];
    let length = dx * dx + dz * dz;
    let along = if length > 0.0 {
        ((px * dx + pz * dz) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (px - along * dx).hypot(pz - along * dz)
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
        let delay = zone.flight_delay(&cast, origin, speed, offset);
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
            landing_cost: None,
            fired: zone.tick,
            offset,
            speed,
            first_hit: None,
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
        if self.full(flight.cast.caster) {
            fire
        } else {
            flight.ready
        }
    }

    /// Whether a cast of `caster` fired now lands at fire: the caster has 16 landings pending, or
    /// the zone its limit (SKS-038, SKS-130).
    fn full(&self, caster: EntityId) -> bool {
        self.by_id.len() >= 20_000 || self.per_caster.get(&caster).copied().unwrap_or_default() >= 16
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
    /// The ticks after its fire at which `cast`, fired now from `origin` at `speed`, lands: its aim
    /// point, else its target's position, at the flight speed (SKS-038); 0 without either.
    fn flight_delay(&self, cast: &Cast, origin: [f32; 3], speed: f64, offset: Duration) -> u64 {
        let destination = cast.point.or_else(|| {
            cast.target
                .and_then(|target| self.entity_ref(target))
                .map(|target| target.position())
        });
        destination.map_or(0, |point| flight_ticks(origin, point, speed, offset, self.hz))
    }

    /// SKS-036 (Q-2465): whether `cast`, fired now at `speed`, has a flight: it lands after its
    /// fire tick, not at fire.
    pub(super) fn has_flight(&self, cast: &Cast, speed: f64, offset: Duration) -> bool {
        let origin = self
            .entity_ref(cast.caster)
            .map_or([0.0; 3], |entity| entity.position());
        self.flight_delay(cast, origin, speed, offset) > 0 && !self.flights.full(cast.caster)
    }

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
        let first_hit = report
            .target
            .and_then(|target| self.ground_first_hit(flight, target));
        let matches = match report.target {
            Some(target) => Some(target) == flight.cast.target || first_hit.is_some(),
            None => flight
                .cast
                .point
                .is_some_and(|aim| distance(aim, report.point) <= self.simulation.skills.ground_hit_radius),
        };
        if matches {
            let early = self.simulation.skills.hit_report_early * f64::from(self.hz);
            // Q-2464: the early test of an entity a ground cast met takes the flight time to it.
            let due = first_hit.map_or(flight.ready, |(_, due)| due);
            if due.saturating_sub(self.tick) as f64 > early {
                return;
            }
        } else if report.target.is_some() {
            return;
        }
        if let Some(mut flight) = self.flights.remove(report.cast) {
            if matches {
                flight.first_hit = first_hit.map(|(target, _)| target);
                self.apply_effects(flight, false).await;
            } else {
                self.send_skill_effect(flight.cast, true, &[]);
            }
        }
    }

    /// SKS-038 (Q-2464): with `skills.ground_flight_hits = first`, the entity a report for a ground
    /// cast names lands it on that one alone when the caster may attack it (`enemies`), it is alive
    /// and it is at most `skills.ground_hit_radius` plus its radius (WLD-080) off the line from the
    /// caster's position at fire to the aim point; with the tick its flight time from the fire
    /// gives, at its distance from the fire's origin.
    fn ground_first_hit(&self, flight: &Flight, target: EntityId) -> Option<(EntityId, u64)> {
        let settings = &self.simulation.skills;
        let aim = flight.cast.point.filter(|_| settings.ground_flight_first)?;
        let skill = self.skill_row(flight.cast.input.skill)?;
        if flight.cast.input.aim(&skill) != Aim::Ground {
            return None;
        }
        let entity = self.entity_ref(target).filter(|entity| entity.alive())?;
        if !self.affects(flight.cast.caster, target, Affects::Enemies, Some(&flight.source)) {
            return None;
        }
        let position = entity.position();
        if distance_to_line(flight.origin, aim, position)
            > settings.ground_hit_radius + self.skill_target_radius(&entity)
        {
            return None;
        }
        // Q-2489: the flight time is the entity's distance now from the place of the fire.
        let delay = flight_ticks(flight.origin, position, flight.speed, flight.offset, self.hz);
        Some((target, flight.fired.saturating_add(delay)))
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
    use std::time::Duration;

    use super::{Flights, distance_to_line, flight_ticks, ticks_after_fire};
    use crate::zone::skills::casting::test_flight;

    fn near(actual: f64, expected: f64) -> bool {
        (actual - expected).abs() < 1e-4
    }

    /// SKS-038 (Q-2464): a ground cast's line runs from the caster's position at fire to the aim
    /// point; an entity's distance off it is horizontal (height is not read), to the nearest point
    /// of that segment: across its middle, past either end to that end, and to the point itself
    /// when the fire stood on the aim point.
    #[test]
    fn sks_038_q_2464_the_distance_off_a_ground_line_is_to_its_nearest_point() {
        let (from, to) = ([1.0, 0.0, 1.0], [4.0, 9.0, 5.0]);
        // Across the middle: half way along (2.5, 3), then 2 m square to the line.
        assert!(near(distance_to_line(from, to, [0.9, -7.0, 4.2]), 2.0));
        // On the line itself, at a quarter of its length.
        assert!(near(distance_to_line(from, to, [1.75, 3.0, 2.0]), 0.0));
        // Past the aim point: to the aim point.
        assert!(near(distance_to_line(from, to, [7.0, 0.0, 9.0]), 5.0));
        // Behind the fire: to the fire's place.
        assert!(near(distance_to_line(from, to, [-2.0, 0.0, -3.0]), 5.0));
        // Axis-aligned, offset from the origin.
        assert!(near(
            distance_to_line([2.0, 0.0, -3.0], [12.0, 0.0, -3.0], [6.0, 1.0, 1.0]),
            4.0
        ));
        // A fire on the aim point: the distance to that point.
        assert!(near(
            distance_to_line([2.0, 0.0, 2.0], [2.0, 0.0, 2.0], [5.0, 0.0, 6.0]),
            5.0
        ));
    }

    /// SKS-038: a flight's landing is its distance over its speed after the fire (at most 60 s);
    /// with no speed it lands at fire.
    #[test]
    fn sks_038_a_flight_lands_its_distance_over_its_speed_after_the_fire_within_60_s() {
        let offset = Duration::from_millis(30);
        let (origin, point) = ([1.0, 0.0, 1.0], [4.0, 0.0, 5.0]);
        assert_eq!(flight_ticks(origin, point, 0.0, offset, 10), 0);
        assert_eq!(flight_ticks(origin, point, -2.0, offset, 10), 0);
        let half = flight_ticks(origin, point, 2.0, offset, 10);
        assert_eq!(half, ticks_after_fire(offset, 2.5, 10));
        assert!(half > 0 && half < flight_ticks(origin, point, 1.0, offset, 10));
        let far = [1.0, 0.0, 901.0];
        assert_eq!(
            flight_ticks(origin, far, 3.0, offset, 10),
            ticks_after_fire(offset, 60.0, 10)
        );
    }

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
