use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use cs_proto::{EntityId, ProjectileHit, Role, ServerMessage, SkillEffect, SkillHit};
use cs_script::Value;
use cs_storage::{CharId, CooldownKey};

use crate::{
    data::skills::{Affects, Aim, ProjectileMotion},
    zone::{Zone, ZoneSession, entity::EntityRef, npc::combat},
};

use super::{
    casting::{Cast, ticks_after_fire},
    checks::{Cost, skill_range},
    distance, ticks,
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
    /// SKS-038 (Q-2650, `skills.straight_shots`): this flight is one projectile of a straight shot.
    pub(super) straight: Option<Straight>,
}

/// SKS-038 (Q-2650, `skills.straight_shots`): one projectile of a player's shot of motion `point` at a target. It
/// flies along its own line and does not follow the target; it lands on what it meets, on its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Straight {
    /// The projectile's index in the cast, 0 first.
    pub(super) index: u8,
    /// The horizontal unit direction of its line from the flight's origin: towards where the target stood at the
    /// fire, turned by the projectile's fan angle (SKC-052); `None` when the target stood on the caster.
    direction: Option<[f64; 2]>,
    /// The skill's reach at the fire (SKS-033); `None` for an unlimited range.
    reach: Option<f64>,
    /// The tick at which the server decides the projectile without a report: its landing + `skills.straight_wait`.
    deadline: u64,
}

/// SKS-038 (Q-2650): the horizontal unit direction from `from` to `to`, turned about the vertical axis by `angle`
/// as the client turns a fan's projectile (SKC-052, a rotation about y); `None` when the two stand on each other.
fn straight_direction(from: [f32; 3], to: [f32; 3], angle: f64) -> Option<[f64; 2]> {
    let [x, z] = [
        f64::from(to[0]) - f64::from(from[0]),
        f64::from(to[2]) - f64::from(from[2]),
    ];
    let length = x.hypot(z);
    (length > 0.0).then(|| {
        let [x, z] = [x / length, z / length];
        let (sin, cos) = angle.sin_cos();
        [x * cos + z * sin, z * cos - x * sin]
    })
}

/// SKS-038 (Q-2650): the horizontal distance from `point` to a straight shot's line, the ray from `from` along
/// `direction`: square to the ray in front of `from`, to `from` itself behind it or when the line has no direction.
fn distance_to_ray(from: [f32; 3], direction: Option<[f64; 2]>, point: [f32; 3]) -> f64 {
    let [x, z] = [
        f64::from(point[0]) - f64::from(from[0]),
        f64::from(point[2]) - f64::from(from[2]),
    ];
    match direction {
        Some([dx, dz]) if x * dx + z * dz > 0.0 => {
            let along = x * dx + z * dz;
            (x - along * dx).hypot(z - along * dz)
        }
        _ => x.hypot(z),
    }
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
            straight: None,
        }
    }

    /// The straight shot's projectile index this flight answers, for its `SkillEffect` (SKS-038, Q-2650).
    pub(super) fn projectile(&self) -> Option<u8> {
        self.straight.map(|straight| straight.index)
    }

    /// The tick it is due on the timer: its landing, or for a straight shot's projectile the server's decision.
    fn due(&self) -> u64 {
        self.straight.map_or(self.ready, |straight| straight.deadline)
    }

    /// Its key among the pending flights: the cast, and a straight shot's projectile index (0 otherwise).
    fn key(&self) -> (u32, u8) {
        (self.cast.id, self.projectile().unwrap_or(0))
    }

    /// One projectile of this flight as a straight shot (SKS-038, Q-2650): the same cast, landing and costs.
    fn projectile_of(&self, straight: Straight) -> Self {
        Self {
            cast: self.cast,
            ready: self.ready,
            origin: self.origin,
            source: self.source.clone(),
            character: self.character,
            session: self.session.clone(),
            cooldown: self.cooldown,
            mp_on_effect: self.mp_on_effect,
            landing_cost: self.landing_cost,
            fired: self.fired,
            offset: self.offset,
            speed: self.speed,
            first_hit: None,
            straight: Some(straight),
        }
    }
}

/// The most landings pending in a zone, and for one caster (SKS-038, SKS-130).
const ZONE_FLIGHTS: usize = 20_000;
const CASTER_FLIGHTS: usize = 16;

#[derive(Default)]
pub(in crate::zone) struct Flights {
    /// By cast and, for a straight shot, projectile index (0 for every other flight).
    by_id: BTreeMap<(u32, u8), Flight>,
    due: BTreeSet<(u64, u32, u8)>,
    per_caster: BTreeMap<EntityId, usize>,
    /// SKS-037 (Q-2650): for a straight shot with projectiles still pending, whether a strike was resolved and
    /// whether one hit, over those that have landed.
    strikes: BTreeMap<u32, (bool, bool)>,
}

impl Flights {
    pub(super) fn contains(&self, cast: u32) -> bool {
        self.by_id.range((cast, 0)..=(cast, u8::MAX)).next().is_some()
    }

    fn get(&self, key: (u32, u8)) -> Option<&Flight> {
        self.by_id.get(&key)
    }

    /// The landings `caster` may still have pending: of the caster's 16, and of the zone's limit (SKS-038, SKS-130).
    fn free(&self, caster: EntityId) -> usize {
        let caster = CASTER_FLIGHTS.saturating_sub(self.per_caster.get(&caster).copied().unwrap_or_default());
        caster.min(ZONE_FLIGHTS.saturating_sub(self.by_id.len()))
    }

    /// SKS-036, SKS-110 (Q-2650): a straight shot's held landing costs (`landing_cost`) or held mana (`on_effect`)
    /// were taken by one of its projectiles: the others hold them no more.
    pub(super) fn settle(&mut self, cast: u32, landing_cost: bool, on_effect: bool) {
        for flight in self
            .by_id
            .range_mut((cast, 0)..=(cast, u8::MAX))
            .map(|(_, flight)| flight)
        {
            if landing_cost {
                flight.landing_cost = None;
            }
            if on_effect {
                flight.mp_on_effect = 0;
            }
        }
    }

    /// SKS-037 (Q-2650): counts an ended projectile of straight shot `cast` with its strikes (`any` resolved, one
    /// `hit`); once none is pending, the whole cast's.
    fn end_projectile(&mut self, cast: u32, any: bool, hit: bool) -> Option<(bool, bool)> {
        let entry = self.strikes.entry(cast).or_default();
        entry.0 |= any;
        entry.1 |= hit;
        if self.contains(cast) {
            None
        } else {
            self.strikes.remove(&cast)
        }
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
        self.free(caster) == 0
    }

    pub(super) fn insert(&mut self, flight: Flight) {
        *self.per_caster.entry(flight.cast.caster).or_default() += 1;
        let (cast, index) = flight.key();
        self.due.insert((flight.due(), cast, index));
        self.by_id.insert((cast, index), flight);
    }

    fn remove(&mut self, key: (u32, u8)) -> Option<Flight> {
        let flight = self.by_id.remove(&key)?;
        self.due.remove(&(flight.due(), key.0, key.1));
        if let Some(count) = self.per_caster.get_mut(&flight.cast.caster) {
            *count -= 1;
            if *count == 0 {
                self.per_caster.remove(&flight.cast.caster);
            }
        }
        Some(flight)
    }

    fn pop_due(&mut self, tick: u64) -> Option<Flight> {
        let &(due, cast, index) = self.due.first()?;
        if due <= tick {
            self.remove((cast, index))
        } else {
            None
        }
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
            if flight.straight.is_some() {
                self.decide_straight(flight).await;
            } else {
                self.apply_effects(flight, false).await;
            }
        }
    }

    /// Whether `reporter` may report `flight`'s hit: its caster, or the owner of the familiar that cast it.
    fn reports_for(&self, reporter: EntityId, flight: &Flight) -> bool {
        flight.cast.caster == reporter || self.companion_owner(flight.cast.caster) == Some(reporter)
    }

    pub(super) async fn projectile_hit(&mut self, caster: EntityId, report: ProjectileHit) {
        if !self.residents.get(&caster).is_some_and(|player| player.alive()) {
            return;
        }
        // SKS-038 (Q-2650): a report for a straight shot names its projectile.
        let straight = self
            .flights
            .get((report.cast, report.projectile))
            .is_some_and(|flight| flight.straight.is_some() && self.reports_for(caster, flight));
        if straight {
            self.straight_hit(report).await;
            return;
        }
        let Some(flight) = self
            .flights
            .get((report.cast, 0))
            .filter(|flight| flight.straight.is_none() && self.reports_for(caster, flight))
        else {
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
        if let Some(mut flight) = self.flights.remove((report.cast, 0)) {
            if matches {
                flight.first_hit = first_hit.map(|(target, _)| target);
                self.apply_effects(flight, false).await;
            } else {
                self.send_skill_effect(flight.cast, None, true, &[]);
            }
        }
    }

    /// SKS-038 (Q-2650): with `skills.straight_shots`, a player's cast at a target whose skill has motion `point`
    /// flies as its `projectile_count` projectiles, as many as the caster's 16 pending landings and the zone's limit
    /// leave (the rest are not fired). Projectile i flies along the line from the caster's position at fire through
    /// the target's, turned by its fan angle (i − (count − 1) ÷ 2) × `projectile_spread` (SKC-052), and keeps the
    /// cast's landing; the server decides it `skills.straight_wait` after that landing. Any other flight stays
    /// whole and lands at its computed time: a homing or arc skill, an NPC's or a familiar's cast, a ground cast, a
    /// lost target's shot, a cast at a target the caster may not attack (a friend's heal or buff), and a skill that
    /// draws no `projectile_effect`, which no client reports (Q-2661).
    pub(super) fn straight_projectiles(&self, flight: Flight) -> Vec<Flight> {
        let settings = &self.simulation.skills;
        let caster = flight.cast.caster;
        let straight = settings.straight_shots
            && self.residents.contains_key(&caster)
            && flight.cast.point.is_none()
            && !flight.cast.lost_target
            && flight
                .cast
                .target
                .is_some_and(|target| self.affects(caster, target, Affects::Enemies, Some(&flight.source)));
        let skill = self.skill_row(flight.cast.input.skill).filter(|skill| {
            straight
                && skill.projectile_motion == ProjectileMotion::Point
                && skill.projectile_effect.is_some()
        });
        let target = flight.cast.target.and_then(|target| self.entity_ref(target));
        let (Some(skill), Some(target), Some(source)) = (skill, target, self.entity_ref(caster)) else {
            return vec![flight];
        };
        let count = skill.projectile_count.clamp(1, 16);
        let fired = usize::from(count).min(self.flights.free(caster)).max(1);
        // Q-2715: the reach the fire was checked with (SKS-036): the reach when the cast began under
        // `skills.weapon_at_fire = false`, else the weapon worn at the fire, as the fire's check took it.
        let began_reach = flight.cast.began_reach.filter(|_| !settings.weapon_at_fire);
        let reach = skill_range(&source, &skill, began_reach);
        let deadline = flight
            .ready
            .saturating_add(ticks(settings.straight_wait, self.hz));
        let at = target.position();
        (0..count)
            .take(fired)
            .map(|index| {
                let angle =
                    (f64::from(index) - f64::from(count - 1) / 2.0) * f64::from(skill.projectile_spread);
                flight.projectile_of(Straight {
                    index,
                    direction: straight_direction(flight.origin, at, angle),
                    reach,
                    deadline,
                })
            })
            .collect()
    }

    /// SKS-038 (Q-2650): whether a straight shot's projectile meets `entity`: at most `skills.ground_hit_radius`
    /// plus its radius (WLD-080) off the projectile's line, and no farther from the line's start than the skill's
    /// reach plus the same.
    fn on_straight_line(&self, flight: &Flight, straight: Straight, entity: &EntityRef<'_>) -> bool {
        let margin = self.simulation.skills.ground_hit_radius + self.skill_target_radius(entity);
        let position = entity.position();
        distance_to_ray(flight.origin, straight.direction, position) <= margin
            && straight
                .reach
                .is_none_or(|reach| distance(flight.origin, position) <= reach + margin)
    }

    /// SKS-038 (Q-2650): the tick a straight shot's projectile reaches `target`, when it meets it: an entity the
    /// caster may attack (`enemies`), alive, on the projectile's line ([`Self::on_straight_line`]). The flight time
    /// is its distance now from the place of the fire, as for a ground cast that meets an enemy (Q-2489).
    fn straight_meets(&self, flight: &Flight, target: EntityId) -> Option<u64> {
        let straight = flight.straight?;
        let entity = self.entity_ref(target).filter(|entity| entity.alive())?;
        if !self.affects(flight.cast.caster, target, Affects::Enemies, Some(&flight.source))
            || !self.on_straight_line(flight, straight, &entity)
        {
            return None;
        }
        let delay = flight_ticks(
            flight.origin,
            entity.position(),
            flight.speed,
            flight.offset,
            self.hz,
        );
        Some(flight.fired.saturating_add(delay))
    }

    /// SKS-038 (Q-2650): a report for one projectile of a straight shot. One naming an entity the projectile meets
    /// ([`Self::straight_meets`]) lands this projectile on that entity, the cast's target or not, with every effect
    /// of the skill and its own rolls, when received within `skills.hit_report_early` of the flight time to it or
    /// later; an earlier one leaves it pending. One with no target ends the projectile with nothing hit. Any other
    /// report is ignored.
    async fn straight_hit(&mut self, report: ProjectileHit) {
        let key = (report.cast, report.projectile);
        let Some(flight) = self.flights.get(key) else {
            return;
        };
        if let Some(target) = report.target {
            let Some(due) = self.straight_meets(flight, target) else {
                return;
            };
            let early = self.simulation.skills.hit_report_early * f64::from(self.hz);
            if due.saturating_sub(self.tick) as f64 > early {
                return;
            }
            if let Some(mut flight) = self.flights.remove(key) {
                flight.cast.target = Some(target);
                self.apply_effects(flight, false).await;
            }
        } else if let Some(flight) = self.flights.remove(key) {
            self.straight_missed(flight);
        }
    }

    /// SKS-038 (Q-2650): a straight shot's projectile without a report by its landing + `skills.straight_wait`: the
    /// server lands it on the cast's target when that is alive and on the projectile's line, else nothing is hit.
    async fn decide_straight(&mut self, flight: Flight) {
        let hits = flight
            .straight
            .zip(flight.cast.target)
            .is_some_and(|(straight, target)| {
                self.entity_ref(target)
                    .filter(|entity| entity.alive())
                    .is_some_and(|entity| self.on_straight_line(&flight, straight, &entity))
            });
        if hits {
            self.apply_effects(flight, false).await;
        } else {
            self.straight_missed(flight);
        }
    }

    /// SKS-038 (Q-2650): a straight shot's projectile hit nothing: its `SkillEffect` has no entries and is
    /// `blocked`; it pays nothing and resolves no strike.
    fn straight_missed(&mut self, flight: Flight) {
        self.send_skill_effect(flight.cast, flight.projectile(), true, &[]);
        self.end_straight(flight.cast, flight.cooldown, (false, false));
    }

    /// SKS-036 (Q-2650): a straight shot whose landing cost can no longer be paid ends its other projectiles, each
    /// with an empty `SkillEffect`.
    pub(super) fn drop_straight(&mut self, cast: u32) {
        let keys: Vec<_> = self
            .flights
            .by_id
            .range((cast, 0)..=(cast, u8::MAX))
            .map(|(&key, _)| key)
            .collect();
        for key in keys {
            if let Some(flight) = self.flights.remove(key) {
                self.send_skill_effect(flight.cast, flight.projectile(), false, &[]);
            }
        }
    }

    /// SKS-037 (Q-2650): one of a straight shot's projectiles has ended with its strikes (`any` resolved, one `hit`).
    /// After the last, a cast whose resolved strikes all missed frees its cooldown under
    /// `skills.miss_resets_cooldown`; a projectile that hit nothing counts as no strike.
    pub(super) fn end_straight(
        &mut self,
        cast: Cast,
        cooldown: Option<CooldownKey>,
        (any, hit): (bool, bool),
    ) {
        let Some((any, hit)) = self.flights.end_projectile(cast.id, any, hit) else {
            return;
        };
        if self.simulation.skills.miss_resets_cooldown && any && !hit {
            self.reset_missed_cooldown(cast.caster, cast.id, cooldown);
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

    /// The `SkillEffect` of `cast`'s landing; `projectile` names the straight shot's projectile it answers
    /// (SKS-038, Q-2650).
    pub(super) fn send_skill_effect(
        &self,
        cast: Cast,
        projectile: Option<u8>,
        blocked: bool,
        entries: &[SkillHit],
    ) {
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
            projectile,
            entries,
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the fields of the SkillEffect, from the landing or the tick"
    )]
    pub(super) fn send_effect_entries(
        &self,
        cast: u32,
        skill: u32,
        source: Option<EntityId>,
        point: Option<[f32; 3]>,
        blocked: bool,
        projectile: Option<u8>,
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
                        projectile,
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

    use super::{
        Flights, Straight, distance_to_line, distance_to_ray, flight_ticks, straight_direction,
        ticks_after_fire,
    };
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

    /// SKS-038 (Q-2650): a straight shot's line runs from the caster at fire towards where the target stood, turned
    /// by the projectile's fan angle as the client turns it (about y: a positive angle turns +z towards +x); an
    /// entity's distance off it is horizontal, square to the ray in front of the caster and to the caster behind it.
    #[test]
    fn sks_038_q_2650_a_straight_line_is_a_turned_ray_from_the_fire() {
        let from = [2.0, 0.0, 1.0];
        let ahead = straight_direction(from, [2.0, 5.0, 11.0], 0.0).unwrap();
        assert!(near(ahead[0], 0.0) && near(ahead[1], 1.0), "{ahead:?}");
        let turned = straight_direction(from, [2.0, 0.0, 11.0], std::f64::consts::FRAC_PI_2).unwrap();
        assert!(near(turned[0], 1.0) && near(turned[1], 0.0), "{turned:?}");
        let back = straight_direction(from, [2.0, 0.0, 11.0], -0.5).unwrap();
        assert!(
            near(back[0], -(0.5_f64.sin())) && near(back[1], 0.5_f64.cos()),
            "{back:?}"
        );
        assert_eq!(straight_direction(from, [2.0, 3.0, 1.0], 0.2), None);
        // Across the ray, 3 m out at any distance along it, past where the target stood too.
        assert!(near(distance_to_ray(from, Some(ahead), [5.0, 0.0, 4.0]), 3.0));
        assert!(near(distance_to_ray(from, Some(ahead), [-1.0, 9.0, 40.0]), 3.0));
        // Behind the caster: to the caster.
        assert!(near(distance_to_ray(from, Some(ahead), [5.0, 0.0, -3.0]), 5.0));
        // No direction: to the caster.
        assert!(near(distance_to_ray(from, None, [5.0, 0.0, 5.0]), 5.0));
    }

    /// SKS-038 (Q-2650): a straight shot's projectiles are pending flights of their own under one cast: each counts
    /// toward the caster's 16, is due at its deadline rather than its landing, and leaves the cast pending while any
    /// other is.
    #[test]
    fn sks_038_q_2650_projectiles_are_pending_one_by_one() {
        let mut pending = Flights::default();
        let projectile = |index, deadline| {
            let mut flight = test_flight(1, 5, 50);
            flight.straight = Some(Straight {
                index,
                direction: Some([0.0, 1.0]),
                reach: None,
                deadline,
            });
            flight
        };
        for index in 0..3 {
            pending.insert(projectile(index, 70));
        }
        assert_eq!(pending.free(1), 13);
        assert!(pending.contains(5) && !pending.contains(4) && !pending.contains(6));
        assert!(pending.pop_due(69).is_none());
        let first = pending.pop_due(70).unwrap();
        assert_eq!(first.projectile(), Some(0));
        assert!(pending.contains(5));
        assert_eq!(pending.remove((5, 2)).unwrap().projectile(), Some(2));
        assert!(pending.remove((5, 2)).is_none());
        assert_eq!(pending.end_projectile(5, true, false), None);
        assert_eq!(pending.remove((5, 1)).unwrap().projectile(), Some(1));
        assert!(!pending.contains(5));
        assert_eq!(pending.free(1), 16);
        assert_eq!(pending.end_projectile(5, false, false), Some((true, false)));
        assert_eq!(pending.end_projectile(5, false, true), Some((false, true)));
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
        assert!(pending.remove((3, 0)).is_some());
        assert!(!pending.contains(3) && pending.contains(4));
        assert_eq!(pending.landing_tick(&test_flight(1, 16, 50), 1), 50);
        pending.insert(test_flight(1, 16, 50));
        assert_eq!(pending.landing_tick(&test_flight(1, 17, 50), 1), 1);
        for id in (0..17).filter(|&id| id != 3) {
            assert!(pending.remove((id, 0)).is_some());
        }
        assert_eq!(pending.landing_tick(&test_flight(1, 18, 50), 1), 50);
    }
}
