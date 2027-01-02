//! The zone owns NPCs, their data, RNG and interest membership.
//!
//! Movement and reactions extend `behaviour::think` (called at the think cadence,
//! including while standing NPCs wait) and `reactions::on_struck`. Combat owns
//! `combat::request`, `combat::resolve_strike` and `combat::tick`. Death and
//! respawn own `death::on_death` and `death::tick`. Timer hooks run after player
//! movement, before the NPC think pass. Hooks take IDs and the actor as context so
//! an entity stays available to interest and combat lookups during its action.
//! Deferred decisions can use `Zone::entity_ref` and the typed bridge in `rules`.
//! Use the shared interest operations when moving, hiding or revealing an NPC.
//! Those operations call `combat::interest_lost` so target selection can clear
//! synchronously with visibility changes.

pub(super) mod behaviour;
pub(super) mod combat;
pub(super) mod death;
mod fight;
pub(super) mod navigation;
mod pace;
pub(super) mod placement;
mod reactions;
#[cfg(feature = "test-hooks")]
mod replay;
mod search;
mod settings;

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::zone_server::{SpawnHeading, SpawnMove};
use cs_proto::{CompanionRole, EntityId, EntityKind, EntityMove, EntitySpawn, entity_state_bits::DEAD};
use cs_script::Rng;
use cs_storage::CharId;

use crate::data::{Aggression, AttackStyle, NpcCombat, NpcDefinition, NpcFlag, NpcFlags, NpcKind};

use super::entity::{EntityRef, Vitals};
use super::interest::{Region, Regions};
use super::skills::{Casts, persistence::LiveTimers};
use super::{Zone, ZoneError};

pub(super) use fight::SkillAction;
pub(super) use pace::Pace;
pub(super) use settings::Settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Standing,
    Moving,
    Attacking,
    Tracing,
    Fighting,
    Healing,
    Fainting,
    #[allow(dead_code, reason = "WLD-076 leaves entry to later features and rules")]
    Sleeping,
    Dead,
}

impl State {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Standing => "standing",
            Self::Moving => "moving",
            Self::Attacking => "attacking",
            Self::Tracing => "tracing",
            Self::Fighting => "fighting",
            Self::Healing => "healing",
            Self::Fainting => "fainting",
            Self::Sleeping => "sleeping",
            Self::Dead => "dead",
        }
    }
}

pub(super) struct Npc {
    pub(super) id: EntityId,
    pub(super) template: u32,
    pub(super) kind: NpcKind,
    pub(super) vitals: Vitals,
    pub(super) skill_timers: LiveTimers,
    status_bits: u32,
    pub(super) open: bool,
    pub(super) level: u16,
    pub(super) nation: u8,
    pub(super) position: [f32; 3],
    pub(super) heading: f32,
    pub(super) state: State,
    idle_ticks: u64,
    last_action: u64,
    delay: u64,
    pub(super) home: [f32; 3],
    first_position: [f32; 3],
    pub(super) spawn_index: Option<usize>,
    wave: Option<u16>,
    wave_death: Option<Box<death::WaveDeath>>,
    pub(super) last_broadcast: Option<u64>,
    motion: Motion,
    target: Option<Target>,
    cast: Option<fight::Cast>,
    pub(super) casts: Casts,
    pub(super) owner: Option<EntityId>,
    pub(super) companion: Option<super::familiars::Companion>,
    tactics: Tactics,
    pub(super) damage: BTreeMap<CharId, u64>,
    pub(super) damage_order: Vec<CharId>,
    pub(in crate::zone) last_striker: Option<CharId>,
    pub(super) total_damage: u64,
    pub(super) last_combat: Option<u64>,
    pub(super) zone_object_override: Option<u32>,
    /// Q-1749: the NPC's assigned type when it differs from its template's `type` (the spawn's
    /// `type`, SVD-010, or a replay placement's, REF-020A). Rules see it as `template.type`,
    /// Interact routes by it and `EntitySpawn.npc_type` carries it.
    npc_type: Option<u8>,
    /// GM-002 `hold` (Q-1779): it takes no step of its own and is moved by nothing but its
    /// respawn; it still turns, fights in reach and dies. Live state only, cleared at death.
    held: bool,
    /// GM-002 `weaken` (Q-1791): the percent (0–1000) of normal hp damage it deals; 100 is
    /// normal. Live state only, back to 100 at death.
    damage_percent: u16,
    /// Some for replay placements, with the value indicating whether AI is held.
    #[cfg(feature = "test-hooks")]
    replay_held: Option<bool>,
    /// REF-020A: the replay killed this NPC while it was held, so its corpse and respawn wait for
    /// `release_npc_for_test`.
    #[cfg(feature = "test-hooks")]
    replay_corpse: bool,
    /// Q-1819 (REF-020A): the routing feature a replay placement's `feature` gave the NPC, none
    /// (`Some(None)`) for `"none"`. Interact uses it in place of the `feature` routing column while
    /// the NPC's assigned type has no template (`Zone::replay_feature`). A respawn clears it, as it
    /// restores the spawn's own type.
    #[cfg(feature = "test-hooks")]
    replay_feature: Option<Option<crate::data::NpcFeature>>,
    /// Q-1940 (REF-020A): the `item_services` id a replay placement's `service` gave the NPC.
    /// Interact uses it in place of the `service` routing column while the NPC's assigned type has
    /// no template (`Zone::replay_service`). A respawn clears it, as it does the feature.
    #[cfg(feature = "test-hooks")]
    replay_service: Option<u16>,
    /// Q-2054 (REF-020A): what a replay placement's `loot` says the NPC drops at its death. A
    /// respawn restores the table.
    #[cfg(feature = "test-hooks")]
    pub(in crate::zone) replay_loot: crate::server::ReplayLoot,
}

#[derive(Default)]
struct Motion {
    next_waypoint: usize,
    wander_count: u64,
    cycle_anchor: Option<[f32; 2]>,
    course: Option<Course>,
    drawn: pace::Drawn,
}

struct Course {
    points: std::collections::VecDeque<[f32; 2]>,
    returning: bool,
}

impl Npc {
    /// WLD-080 (Q-1129, Q-1560): the point clients draw now, which the strike reach tests measure.
    pub(super) fn shown_position(&self, tick: u64, hz: u16, pace: Pace) -> [f32; 3] {
        self.motion.drawn.shown(self.position, tick, hz, pace)
    }
}

#[derive(Clone, Copy)]
struct Target {
    id: EntityId,
    leash: f64,
    ordered: bool,
    chase_slot: Option<u16>,
}

/// Template data and effective combat and movement values used during thinks and strikes.
struct Tactics {
    walk_speed: f32,
    run_speed: f32,
    move_speed_factor: f64,
    /// SVD-001: the NPC's own chase and reach radius (WLD-056, WLD-060).
    body_radius: f32,
    /// WLD-080 (Q-1561): the radius players' strikes measure to, sent as `EntitySpawn.reach_radius`.
    strike_radius: f32,
    attack_ticks: u64,
    cast_ticks: u64,
    cast_skill: Option<u32>,
    special_skill: Option<u32>,
    heal_skill: Option<u32>,
    attack_range: f32,
    search_range: f32,
    chase_range: f32,
    attack_style: AttackStyle,
    aggression: Aggression,
    family: u16,
    flags: NpcFlags,
    movement: SpawnMove,
    confine: Option<[f32; 4]>,
}

fn legacy_cast_time(combat: NpcCombat<'_>) -> f64 {
    if combat.cast_skill.is_some() || combat.special_skill.is_some() || combat.heal_skill.is_some() {
        0.0
    } else {
        f64::from(combat.cast_time)
    }
}

impl Npc {
    pub(super) fn requires_npc_effect(&self) -> bool {
        self.companion
            .as_ref()
            .is_none_or(|companion| companion.role != CompanionRole::Familiar)
    }

    /// `melee_reach` is the profile's `npc.melee_reach`, which resolves an unset `attack_range` (Q-1781).
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: EntityId,
        definition: NpcDefinition<'_>,
        origin: Origin,
        position: [f32; 3],
        heading: f32,
        tick: u64,
        hz: u16,
        melee_reach: f64,
    ) -> Self {
        let NpcDefinition { template, combat } = definition;
        let idle_ticks = (combat.idle_time * f32::from(hz)).ceil() as u64;
        Self {
            id,
            template: template.id,
            kind: template.kind,
            skill_timers: LiveTimers::new(tick),
            status_bits: 0,
            open: false,
            vitals: Vitals {
                hp: combat.hp_max,
                hp_max: combat.hp_max,
                mp: combat.mp_max,
                mp_max: combat.mp_max,
            },
            level: template.level,
            nation: template.nation,
            position,
            heading,
            state: State::Standing,
            idle_ticks,
            held: false,
            damage_percent: 100,
            #[cfg(feature = "test-hooks")]
            replay_held: None,
            #[cfg(feature = "test-hooks")]
            replay_corpse: false,
            #[cfg(feature = "test-hooks")]
            replay_feature: None,
            #[cfg(feature = "test-hooks")]
            replay_service: None,
            #[cfg(feature = "test-hooks")]
            replay_loot: crate::server::ReplayLoot::Table,
            npc_type: origin.npc_type.filter(|npc_type| *npc_type != template.r#type),
            delay: idle_ticks,
            last_action: tick,
            home: position,
            first_position: position,
            spawn_index: origin.index,
            wave: None,
            wave_death: None,
            last_broadcast: None,
            motion: Motion::default(),
            target: None,
            cast: None,
            casts: Casts::default(),
            owner: None,
            companion: None,
            last_striker: None,
            tactics: Tactics {
                walk_speed: template.walk_speed,
                run_speed: template.run_speed,
                move_speed_factor: 1.0,
                body_radius: template.body_radius,
                strike_radius: template.strike_radius(),
                attack_ticks: ((combat.attack_interval * f32::from(hz)).ceil() as u64).max(1),
                cast_ticks: (legacy_cast_time(combat) as f32 * f32::from(hz)).ceil() as u64,
                cast_skill: combat.cast_skill,
                special_skill: combat.special_skill,
                heal_skill: combat.heal_skill,
                attack_range: definition.attack_range(melee_reach),
                search_range: combat.search_range,
                chase_range: combat.chase_range,
                attack_style: combat.attack_style,
                aggression: combat.aggression,
                family: combat.family,
                flags: combat.flags,
                movement: origin.movement,
                confine: origin.confine,
            },
            damage: BTreeMap::new(),
            damage_order: Vec::new(),
            total_damage: 0,
            last_combat: None,
            zone_object_override: origin.zone_object_override,
        }
    }

    fn transition(&mut self, state: State, delay: u64, now: u64) {
        self.cast = None;
        self.state = state;
        self.delay = delay;
        self.last_action = now;
    }

    fn returning(&self) -> bool {
        self.motion.course.as_ref().is_some_and(|course| course.returning)
    }

    /// GM-002 `hold` / `unhold` (Q-1779). A walk, chase or return under way stops where it is.
    pub(super) fn set_held(&mut self, held: bool) {
        self.held = held;
        if held {
            self.motion.course = None;
        }
    }

    /// GM-002 `weaken <percent>` (Q-1791); 100 ends it.
    pub(super) fn set_damage_percent(&mut self, percent: u16) {
        self.damage_percent = percent;
    }

    /// GM-002 `weaken` (Q-1791): `hp`, the hp damage it would deal after every other step of the
    /// damage formula, scaled to its damage percent and rounded up. A hit that would deal damage
    /// still deals at least 1; one that would deal none deals none.
    pub(super) fn weakened(&self, hp: u32) -> u32 {
        if self.damage_percent == 100 || hp == 0 {
            return hp;
        }
        let scaled = (u64::from(hp) * u64::from(self.damage_percent)).div_ceil(100);
        u32::try_from(scaled).unwrap_or(u32::MAX).max(1)
    }

    pub(super) fn alive(&self) -> bool {
        self.state != State::Dead && self.vitals.hp != 0
    }

    pub(super) fn attack_range(&self) -> f64 {
        f64::from(self.tactics.attack_range)
    }

    fn ranged_skill(&self) -> Option<u32> {
        if self.tactics.attack_style == AttackStyle::Ranged {
            self.tactics.cast_skill
        } else {
            None
        }
    }

    pub(super) fn accepts_interact(&self, player: &super::Resident, settings: &Settings) -> bool {
        self.owner.is_none()
            && !(self.kind == NpcKind::Monster
                && self.can_attack()
                && search::player_candidate(self, player, settings))
    }

    fn can_attack(&self) -> bool {
        self.tactics.aggression != Aggression::Peaceful && !self.tactics.flags.contains(NpcFlag::Object)
    }

    fn ai_enabled(&self) -> bool {
        #[cfg(feature = "test-hooks")]
        {
            self.replay_held != Some(true)
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            true
        }
    }

    /// REF-020A: a held replay corpse keeps its death timers waiting until it is released.
    fn death_timers_held(&self) -> bool {
        #[cfg(feature = "test-hooks")]
        {
            self.replay_corpse && self.replay_held == Some(true)
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            false
        }
    }

    /// Q-1749: the NPC's type when it differs from its template's `type`, else none (the
    /// effective type is then the template's).
    pub(super) fn type_override(&self) -> Option<u8> {
        self.npc_type
    }

    /// Q-1749: assigns the NPC type `npc_type` (none = the template's, `template_type`) and says
    /// whether the effective type changed.
    pub(super) fn assign_type(&mut self, npc_type: Option<u8>, template_type: u8) -> bool {
        let npc_type = npc_type.filter(|npc_type| *npc_type != template_type);
        std::mem::replace(&mut self.npc_type, npc_type) != npc_type
    }

    /// Q-1819: the routing feature a replay placement gave the NPC (`Some(None)`: cleared), if
    /// any, whether or not its assigned type lets it apply.
    #[cfg(feature = "test-hooks")]
    pub(super) fn replay_feature(&self) -> Option<Option<crate::data::NpcFeature>> {
        self.replay_feature
    }

    /// Q-1940: the service a replay placement gave the NPC, if any, whether or not its assigned
    /// type lets it apply.
    #[cfg(feature = "test-hooks")]
    pub(super) fn replay_service(&self) -> Option<u16> {
        self.replay_service
    }

    fn record_damage(&mut self, player: Option<CharId>, credited_hp: u32, limit: usize) {
        let damage = u64::from(credited_hp);
        self.total_damage = self.total_damage.saturating_add(damage);
        if let Some(player) = player
            && (self.damage.len() < limit || self.damage.contains_key(&player))
        {
            let entry = self.damage.entry(player).or_insert_with(|| {
                self.damage_order.push(player);
                0
            });
            *entry = entry.saturating_add(damage);
        }
    }

    pub(super) fn clear_damage(&mut self) {
        self.last_striker = None;
        self.damage.clear();
        self.damage_order.clear();
        self.total_damage = 0;
    }

    pub(super) fn entity_kind(&self) -> EntityKind {
        if self.companion.is_some() {
            return EntityKind::Npc;
        }
        match self.kind {
            NpcKind::Npc => EntityKind::Npc,
            NpcKind::Monster => EntityKind::Monster,
        }
    }

    pub(super) fn spawn(&self) -> EntitySpawn {
        EntitySpawn {
            id: self.id,
            kind: self.entity_kind(),
            template: self.template,
            // MSG-009A: template NPCs and monsters carry no literal name; the client shows the template's. A
            // companion carries its entity name (FMS-030, Q-2243).
            name: self
                .companion
                .as_ref()
                .map_or_else(String::new, |c| c.entity_name.clone()),
            position: self.position,
            heading: self.heading,
            nation: self.nation,
            level: self.level,
            hp_pct: self.vitals.hp_percent(),
            state: self.status_bits
                | if self.open {
                    cs_proto::entity_state_bits::OPEN
                } else {
                    0
                }
                | if self.state == State::Dead && self.wave.is_none() {
                    DEAD
                } else {
                    0
                },
            appearance: Vec::new(),
            equipment: Vec::new(),
            zone_object: self.zone_object_override,
            form: self.skill_timers.form(),
            player: None,
            wear: None,
            social: None,
            standing: None,
            companion: self.companion.as_ref().and_then(|c| {
                Some(cs_proto::EntityCompanion {
                    owner: self.owner?,
                    role: c.role,
                    kind: c.kind,
                })
            }),
            reach_radius: Some(self.tactics.strike_radius),
            arrival: None,
            npc_type: self.npc_type,
        }
    }
}

pub(crate) fn spawned_npc_view(
    id: EntityId,
    definition: NpcDefinition<'_>,
    zone: cs_storage::ZoneId,
    position: [f32; 3],
    melee_reach: f64,
) -> Result<super::rules::EntityView, super::rules::ViewError> {
    // Only the initial standing snapshot is used. No AI timers are advanced.
    let hz = 20;
    let npc = Npc::new(
        id,
        definition,
        Origin::default(),
        position,
        0.0,
        0,
        hz,
        melee_reach,
    );
    super::rules::npc_view(&npc, definition, zone, &Default::default(), hz)
}

#[derive(Clone, Copy, Default)]
struct Origin {
    index: Option<usize>,
    pub(super) zone_object_override: Option<u32>,
    /// SVD-010: the spawn's NPC type, or a replay placement's (Q-1749).
    npc_type: Option<u8>,
    movement: SpawnMove,
    confine: Option<[f32; 4]>,
}

pub(super) struct Npcs {
    pub(super) entities: BTreeMap<EntityId, Npc>,
    pub(super) status_owners: BTreeSet<EntityId>,
    /// The same generator is passed to rule calls and gameplay hooks.
    pub(super) rng: Rng,
    pub(super) pending_moves: BTreeMap<EntityId, EntityMove>,
    deaths: BTreeMap<EntityId, death::NpcDeath>,
    think: Cadence,
    activity: Option<Activity>,
}

impl Npcs {
    pub(super) fn new(settings: &Settings, hz: u16, seed: u64) -> Self {
        Self {
            entities: BTreeMap::new(),
            status_owners: BTreeSet::new(),
            rng: Rng::seeded(seed),
            pending_moves: BTreeMap::new(),
            deaths: BTreeMap::new(),
            think: Cadence::new(settings.think_interval, hz),
            activity: (settings.activity_region > 0.0).then(|| Activity {
                grid: Regions::new(settings.activity_region, 0),
                populated: BTreeSet::new(),
                refresh: Cadence::new(settings.activity_refresh, hz),
            }),
        }
    }

    pub(super) fn hidden_corpse(&self, id: EntityId) -> bool {
        self.deaths.get(&id).is_some_and(death::NpcDeath::hidden)
    }

    /// #255: a digest of every NPC's id, place, heading, HP, state and target, in `EntityId` order, for comparing
    /// two runs that should repeat ([`super::REPLAY_TRACE`]).
    pub(super) fn trace_digest(&self) -> u64 {
        self.entities.values().fold(super::TRACE_SEED, |hash, npc| {
            let [x, y, z] = npc.position.map(f32::to_bits);
            [
                u64::from(npc.id),
                u64::from(x),
                u64::from(y),
                u64::from(z),
                u64::from(npc.heading.to_bits()),
                u64::from(npc.vitals.hp),
                npc.state as u64,
                npc.target
                    .as_ref()
                    .map_or(u64::MAX, |target| u64::from(target.id)),
            ]
            .into_iter()
            .fold(hash, super::trace_mix)
        })
    }

    /// WLD-051. With activity regions disabled, searches are unrestricted.
    pub(super) fn active_at(&self, position: [f32; 3]) -> bool {
        self.activity
            .as_ref()
            .is_none_or(|activity| activity.populated.contains(&activity.grid.at(position)))
    }
}

struct Cadence {
    interval: u64,
    next: u64,
}

impl Cadence {
    fn new(seconds: f64, hz: u16) -> Self {
        let interval = ticks(seconds, hz).max(1);
        Self {
            interval,
            next: interval,
        }
    }

    fn due(&mut self, tick: u64) -> bool {
        if tick < self.next {
            return false;
        }
        // If the zone skipped ticks, run once and resume on the original cadence.
        self.next = tick.saturating_add(self.interval - tick % self.interval);
        true
    }
}

/// The whole ticks that `seconds` take, rounded up (WLD-080, SKS-039).
///
/// SKS-039 (Q-2435): a time over a tick boundary by less than 10 µs, or by less than a millionth
/// of itself, counts as on it, so the storage error of a time read from a single-precision column
/// adds no tick: an automatic cast's interval of a 1.35 s cast time read as `f32` (1.350000024 s)
/// and a 0.15 s gap is 30 ticks at 20 Hz, not 31. Counted in whole nanoseconds, so the test itself
/// adds no rounding; a time that is not above 0 takes no tick.
pub(in crate::zone) fn ticks(seconds: f64, hz: u16) -> u64 {
    const NANOS: u128 = 1_000_000_000;
    if seconds.is_nan() || seconds <= 0.0 {
        return 0;
    }
    let exact = seconds * 1e9;
    if exact >= u64::MAX as f64 {
        // Beyond the nanosecond count no boundary is near; a float-to-integer cast saturates.
        return (seconds * f64::from(hz)).ceil() as u64;
    }
    let nanos = exact.round() as u128;
    let hz = u128::from(hz);
    // In units of a nanosecond × hz: a tick is `NANOS` of them.
    let scaled = nanos * hz;
    let over = scaled % NANOS;
    let slack = (nanos / 1_000_000).max(10_000) * hz;
    let whole = scaled / NANOS + u128::from(over >= slack);
    u64::try_from(whole).unwrap_or(u64::MAX)
}

struct Activity {
    grid: Regions,
    populated: BTreeSet<Region>,
    refresh: Cadence,
}

#[path = "../../war/spawns.rs"]
mod war_spawns;

impl Zone {
    pub(super) fn spawn_initial_npcs(&mut self) -> Result<(), ZoneError> {
        let data = self.simulation.data.clone();
        let zone = self.map.server.id;
        if self.room != 0 {
            // ROM-002: a room's copies take ids as later-created copies do, `id_index` ignored; war spawns stay the
            // ordinary zone's (Q-2651).
            // ROM-024: rows a stage's `spawn` names wait for their stage.
            let held = self.held_stage_marks();
            return self.spawn_file_npcs(
                data.spawns_in(zone, self.room)
                    .filter(|resolved| !Self::held_by_stage(resolved.spawn, &held)),
                false,
            );
        }
        self.spawn_file_npcs(data.spawns(zone), true)?;
        self.restore_war_spawns()
    }

    /// `initial`: the zone's start-up copies, which take the ids reserved for this zone in zone order
    /// (SVD-012); otherwise (war spawns) the running NPC index continues.
    pub(in crate::zone) fn spawn_file_npcs<'a>(
        &mut self,
        spawns: impl Iterator<Item = crate::data::ResolvedSpawn<'a>>,
        initial: bool,
    ) -> Result<(), ZoneError> {
        let data = self.simulation.data.clone();
        let zone = self.map.server.id;
        for resolved in spawns {
            let count = u32::from(resolved.spawn.count);
            // Q-2014: a spawn with `id_index` names its ids, at start-up or later (a war, a restart).
            let ids = if let Some(index) = resolved.spawn.id_index.filter(|_| self.room == 0) {
                self.population.fixed_npcs(index, count)
            } else if initial {
                self.population.allocate_initial_npcs(zone, count)
            } else {
                self.population.allocate_npcs(count)
            }
            .ok_or(ZoneError::EntityIds)?;
            let origin = Origin {
                index: Some(resolved.index),
                zone_object_override: resolved.spawn.zone_object,
                npc_type: resolved.npc_type(),
                movement: resolved.spawn.movement,
                confine: resolved.spawn.confine,
            };
            for id in ids {
                let position = placement::position(
                    &self.map,
                    &data,
                    &self.simulation.npc,
                    resolved,
                    None,
                    &self.npcs.rng,
                );
                let heading = placement::heading(resolved.spawn.heading, &self.npcs.rng);
                self.insert_npc(Npc::new(
                    id,
                    resolved.npc,
                    origin,
                    position,
                    heading,
                    self.tick,
                    self.hz,
                    self.simulation.npc.melee_reach,
                ));
            }
        }
        Ok(())
    }

    pub(super) fn spawn_copies(
        &mut self,
        template: u32,
        count: u16,
        at: [f32; 3],
    ) -> Result<Vec<EntityId>, ZoneError> {
        if count == 0 || !at.into_iter().all(f32::is_finite) || !self.map.contains(at) {
            return Err(ZoneError::Placement);
        }
        let data = self.simulation.data.clone();
        let definition = data.npc(template).ok_or(ZoneError::NpcTemplate)?;
        let ids = self
            .population
            .allocate_npcs(u32::from(count))
            .ok_or(ZoneError::EntityIds)?;
        for id in ids.clone() {
            let heading = placement::heading(SpawnHeading::Random, &self.npcs.rng);
            // A copy without a file origin stands in place and never respawns (SVD-012).
            self.insert_npc(Npc::new(
                id,
                definition,
                Origin::default(),
                at,
                heading,
                self.tick,
                self.hz,
                self.simulation.npc.melee_reach,
            ));
        }
        Ok(ids.collect())
    }

    pub(super) fn spawn_companion_npc(
        &mut self,
        owner: EntityId,
        definition: NpcDefinition<'_>,
        level: u16,
        [hp, mp]: [u32; 2],
        companion: super::familiars::Companion,
    ) -> Option<EntityId> {
        let player = self.residents.get(&owner)?;
        let heading = player.spawn.heading;
        let nation = player.spawn.nation;
        let position = self.companion_position(owner);
        let id = self.population.allocate_npcs(1)?.next()?;
        let mut npc = Npc::new(
            id,
            definition,
            Origin::default(),
            position,
            heading,
            self.tick,
            self.hz,
            self.simulation.npc.melee_reach,
        );
        npc.owner = Some(owner);
        npc.level = level;
        npc.nation = nation;
        npc.vitals = Vitals {
            hp,
            hp_max: companion.stats.hp,
            mp,
            mp_max: companion.stats.mp,
        };
        npc.home = position;
        npc.tactics.flags = NpcFlags::default();
        npc.tactics.aggression = Aggression::Aggressive;
        npc.tactics.attack_style = AttackStyle::Melee;
        npc.tactics.cast_skill = None;
        npc.tactics.special_skill = None;
        npc.tactics.heal_skill = None;
        npc.tactics.search_range = companion.stats.search_range;
        if companion.stance == cs_proto::Stance::Hide {
            npc.status_bits |= cs_proto::entity_state_bits::HIDDEN;
        }
        npc.companion = Some(companion);
        self.insert_npc(npc);
        self.refresh_npc_statuses(id);
        Some(id)
    }

    pub(super) fn despawn_companion_npc(&mut self, id: EntityId, reason: cs_proto::EntityDespawnReason) {
        if let Some(npc) = self.npcs.entities.remove(&id) {
            self.npcs.status_owners.remove(&id);
            self.npcs.pending_moves.remove(&id);
            self.remove_interest(id, npc.position, false, reason);
            combat::despawned(id, self);
            self.lose_npc_target(id);
        }
    }

    pub(super) fn companion_target(&self, id: EntityId) -> Option<EntityId> {
        self.npcs.entities.get(&id)?.target.map(|target| target.id)
    }

    pub(super) fn set_companion_target(&mut self, id: EntityId, target: Option<EntityId>) {
        let tick = self.tick;
        let npc = if let Some(target) = target {
            let leash = self.simulation.familiars.leash;
            search::acquire(self, id, target, search::Cause::Order(leash), 0.0)
        } else {
            self.npcs.entities.get_mut(&id)
        };
        if let Some(npc) = npc {
            if target.is_some() {
                npc.transition(State::Attacking, 0, tick);
            } else {
                npc.target = None;
                if npc.state != State::Fainting {
                    npc.transition(State::Standing, 0, tick);
                }
            }
            npc.motion.course = None;
        }
        self.publish_companion_target(id);
    }

    pub(super) fn companion_search_candidate(&self, npc: &Npc, candidate: &EntityRef<'_>) -> bool {
        match candidate {
            EntityRef::Player(player) => search::player_candidate(npc, player, &self.simulation.npc),
            EntityRef::Npc(other) => {
                other.nation != npc.nation
                    && !other.tactics.flags.contains(NpcFlag::Object)
                    && (other.owner.is_none() || self.simulation.familiars.monsters_search)
            }
        }
    }

    pub(super) fn set_companion_hidden(&mut self, id: EntityId, hidden: bool) {
        if let Some(npc) = self.npcs.entities.get_mut(&id) {
            if hidden {
                npc.status_bits |= cs_proto::entity_state_bits::HIDDEN;
            } else {
                npc.status_bits &= !cs_proto::entity_state_bits::HIDDEN;
            }
            let position = npc.position;
            self.publish_state_at(id, position);
            self.refresh_stealth_interest(id);
        }
    }

    pub(super) fn move_companion_npc(&mut self, movement: EntityMove) {
        behaviour::apply_motion(self, movement);
    }

    pub(super) fn companion_step_due(&self, id: EntityId) -> u64 {
        self.npcs.entities.get(&id).map_or(u64::MAX, |npc| {
            npc.last_action
                .saturating_add(ticks(self.simulation.npc.step_time, self.hz))
        })
    }

    pub(super) fn walk_companion(&mut self, id: EntityId, point: [f32; 3], owner_speed: f64) {
        if self.skill_active(id, crate::data::skills::StatusState::Rooted) {
            return;
        }
        let Some(npc) = self.npcs.entities.get(&id) else {
            return;
        };
        let speed = f64::from(npc.tactics.run_speed).max(owner_speed * 1.1 * npc.tactics.move_speed_factor);
        if npc.state == State::Fainting || speed == 0.0 {
            return;
        }
        let Some(mut course) = navigation::route(self, npc, navigation::xz(point)) else {
            return;
        };
        let next = navigation::advance(
            navigation::xz(npc.position),
            &mut course,
            speed * self.simulation.npc.step_time,
        );
        let mode = if course.is_empty() {
            cs_proto::MoveMode::Stop
        } else {
            cs_proto::MoveMode::Run
        };
        if behaviour::move_npc(id, next, mode, self)
            && let Some(npc) = self.npcs.entities.get_mut(&id)
        {
            npc.last_action = self.tick;
        }
    }

    fn insert_npc(&mut self, mut npc: Npc) {
        self.project_war_spawn(&mut npc);
        let id = npc.id;
        let position = npc.position;
        let spawn_index = npc.spawn_index;
        self.npcs.entities.insert(id, npc);
        self.note_surface_npc(id, spawn_index);
        self.may_be_stealthed(id);
        self.initialize_switch_copy(id);
        self.add_interest(id, position);
    }

    pub(super) async fn tick_npcs(&mut self) {
        if let Some(activity) = &mut self.npcs.activity
            && activity.refresh.due(self.tick)
        {
            activity.populated = self
                .residents
                .values()
                .filter(|player| !player.frozen && player.alive())
                .map(|player| activity.grid.at(player.spawn.position))
                .collect();
        }
        combat::tick(self).await;
        death::tick(self);
        if self.npcs.think.due(self.tick) {
            let ids: Vec<_> = self
                .npcs
                .entities
                .values()
                .filter(|npc| npc.alive())
                .map(|npc| npc.id)
                .collect();
            for id in ids {
                behaviour::think(id, self).await;
            }
        }
    }

    pub(super) fn refresh_npc_statuses(&mut self, id: EntityId) {
        let data = &self.simulation.data;
        let Some(npc) = self.npcs.entities.get_mut(&id) else {
            return;
        };
        let Some(definition) = data.npc(npc.template) else {
            return;
        };
        let effects = npc
            .skill_timers
            .effects(&data.skills, self.hz, npc.requires_npc_effect());
        if npc.skill_timers.is_empty() && (npc.owner.is_none() || !npc.skill_timers.has_cooldowns()) {
            self.npcs.status_owners.remove(&id);
        } else {
            self.npcs.status_owners.insert(id);
        }
        let modified = |key, value| effects.value(key, effects.value(&format!("base.{key}"), value));
        let combat = definition.combat;
        let template = definition.template;
        let before = (npc.vitals.hp_percent(), npc.status_bits);
        let was_stunned = npc.status_bits & cs_proto::entity_state_bits::STUNNED != 0;
        npc.status_bits = effects.bits();
        let companion = npc.companion.as_ref();
        if companion.is_some_and(|c| c.stance == cs_proto::Stance::Hide) {
            npc.status_bits |= cs_proto::entity_state_bits::HIDDEN;
        }
        npc.vitals.hp_max = modified(
            "hp_max",
            f64::from(companion.map_or(combat.hp_max, |c| c.stats.hp)),
        )
        .max(1.0) as u32;
        npc.vitals.mp_max = modified(
            "mp_max",
            f64::from(companion.map_or(combat.mp_max, |c| c.stats.mp)),
        ) as u32;
        npc.vitals.hp = npc.vitals.hp.min(npc.vitals.hp_max);
        npc.vitals.mp = npc.vitals.mp.min(npc.vitals.mp_max);
        let speed = effects.factor("move_speed");
        npc.tactics.move_speed_factor = speed;
        npc.tactics.walk_speed =
            (modified("walk_speed", f64::from(template.walk_speed)).max(0.0) * speed) as f32;
        npc.tactics.run_speed = (modified(
            "run_speed",
            f64::from(companion.map_or(template.run_speed, |c| c.stats.speed)),
        )
        .max(0.0)
            * speed) as f32;
        // Q-1781: rules start from the resolved range; a companion's own range, when it has one, replaces it.
        let attack_range = definition.attack_range(self.simulation.npc.melee_reach);
        npc.tactics.attack_range = modified(
            "attack_range",
            f64::from(companion.map_or(attack_range, |c| c.stats.attack_range.unwrap_or(attack_range))),
        )
        .max(0.0) as f32;
        let attack_speed = effects.factor("attack_speed");
        let interval = modified(
            "attack_interval",
            f64::from(companion.map_or(combat.attack_interval, |c| c.stats.attack_interval)),
        )
        .max(0.0);
        let attack_interval = (interval / attack_speed) as f32;
        npc.tactics.attack_ticks = if attack_speed == 0.0 {
            u64::MAX
        } else {
            ((attack_interval * f32::from(self.hz)).ceil() as u64).max(1)
        };
        let cast_time = legacy_cast_time(combat);
        let cast_time = if cast_time == 0.0 {
            0.0
        } else {
            (cast_time / effects.factor("cast_speed")).min(60.0) as f32
        };
        npc.tactics.cast_ticks = (cast_time * f32::from(self.hz)).ceil() as u64;
        use crate::data::skills::StatusState;
        let stunned = effects.states.contains(&StatusState::Stunned);
        if npc.alive() && stunned && npc.state != State::Fainting {
            npc.motion.course = None;
            npc.transition(State::Fainting, 0, self.tick);
            self.npcs.pending_moves.remove(&id);
        } else if npc.alive() && was_stunned && !stunned && npc.state == State::Fainting && npc.delay == 0 {
            npc.transition(State::Standing, 0, self.tick);
        } else if effects.states.contains(&StatusState::Silenced) && npc.cast.is_some() {
            let state = if npc.target.is_some() {
                State::Fighting
            } else {
                State::Standing
            };
            npc.transition(state, 0, self.tick);
        }
        let position = npc.position;
        if before != (npc.vitals.hp_percent(), npc.status_bits) {
            self.publish_state_at(id, position);
        }
    }

    pub(super) fn taunt_npc(&mut self, target: EntityId, caster: EntityId) {
        if !self
            .npcs
            .entities
            .get(&target)
            .is_some_and(|npc| npc.alive() && npc.ai_enabled() && npc.can_attack())
        {
            return;
        };
        let tick = self.tick;
        let Some(npc) = search::acquire(self, target, caster, search::Cause::Struck, 0.0) else {
            return;
        };
        npc.motion.course = None;
        npc.transition(State::Attacking, 0, tick);
    }

    pub(super) fn skill_heal_notice(&mut self, healer: EntityId, patient: EntityId) {
        reactions::heal_notice(healer, patient, self);
    }

    pub(super) fn lose_hidden_npc_targets(&mut self, changed: EntityId) {
        let loses_target = |npc: &&Npc| {
            npc.alive()
                && npc.target.is_some_and(|target| {
                    (target.id == changed || npc.id == changed) && self.hidden_from(npc.id, target.id)
                })
        };
        let chasers: Vec<_> = if let Some(npc) = self.npcs.entities.get(&changed)
            && !self.skill_active(changed, crate::data::skills::StatusState::Stealth)
        {
            Some(npc)
                .filter(loses_target)
                .map(|npc| npc.id)
                .into_iter()
                .collect()
        } else {
            self.npcs
                .entities
                .values()
                .filter(loses_target)
                .map(|npc| npc.id)
                .collect()
        };
        for npc in chasers {
            behaviour::give_up(npc, self);
        }
    }

    /// WLD-100. Keep damage credit when a targeted player is relocated.
    pub(super) fn lose_npc_target(&mut self, entity: EntityId) {
        let chasers: Vec<_> = self
            .npcs
            .entities
            .values()
            .filter(|npc| npc.alive() && npc.target.is_some_and(|target| target.id == entity))
            .map(|npc| npc.id)
            .collect();
        for npc in chasers {
            behaviour::give_up(npc, self);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn wld_050_051_092_npc_settings_use_profile_defaults() {
        use cs_profile::{
            Profile,
            engine::{engine_tables, profile_schema},
        };

        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let settings = Settings::load(&profile).unwrap();
        assert_eq!(settings.think_interval, 0.1);
        assert_eq!(settings.activity_region, 0.0);
        assert_eq!(settings.activity_refresh, 10.0);
        assert_eq!(settings.min_span, 0.0);
        assert!(!settings.whole_metres);
        assert_eq!(settings.placement_tries, 16);
    }

    #[test]
    fn wld_050_think_rounds_up_and_skips_overdue_passes() {
        assert_eq!(ticks(0.05, 30), 2);
        assert_eq!(ticks(0.1, 20), 2);
        let mut cadence = Cadence::new(0.1, 30);
        assert!(!cadence.due(2));
        assert!(cadence.due(3));
        assert!(!cadence.due(4));
        assert!(cadence.due(8));
        assert!(!cadence.due(8));
        assert!(cadence.due(9));
    }

    /// SKS-039, WLD-080 (Q-2435): an automatic cast's interval (cast time +
    /// `skills.auto_attack_gap`) built from a cast time stored as `f32` lands on its tick
    /// boundary. A time over a boundary by less than 10 µs, or by less than a millionth of itself,
    /// counts as on it; one over by more takes the next tick.
    #[test]
    fn sks_039_q_2435_a_time_just_over_a_tick_boundary_counts_as_on_it() {
        // 1.35 as f32 is 1.350000024 s: with the 0.15 s gap the interval is 1.5 s, 30 ticks.
        assert_eq!(ticks(f64::from(1.35_f32) + 0.15, 20), 30);
        // 0.55 as f32 is 0.550000012 s: 11 ticks, not 12.
        assert_eq!(ticks(f64::from(0.55_f32), 20), 11);
        // 0.7 as f32 lies below 0.7: still 15 ticks with a 0.05 s gap.
        assert_eq!(ticks(f64::from(0.7_f32) + 0.05, 20), 15);
        // 10 µs is the least slack: 9 µs over is on the boundary, 11 µs over is the next tick.
        assert_eq!(ticks(1.500_009, 20), 30);
        assert_eq!(ticks(1.500_011, 20), 31);
        // A millionth of the time when that is more: 25 µs over at 50 s is on it, 60 µs is not.
        assert_eq!(ticks(50.000_025, 20), 1000);
        assert_eq!(ticks(50.000_060, 20), 1001);
        // Off-boundary times still round up, at other rates too.
        assert_eq!(ticks(1.51, 20), 31);
        assert_eq!(ticks(0.05, 30), 2);
        assert_eq!(ticks(0.0, 20), 0);
        assert_eq!(ticks(-1.0, 20), 0);
    }
}
