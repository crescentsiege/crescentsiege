use cs_proto::{EntityId, entity_state_bits::PROTECTED};
use cs_storage::GmLevel;

use crate::data::{Aggression, NpcFlag};
use crate::zone::{Resident, entity::EntityRef};

use cs_formats::walk::WalkGrid;

use super::navigation::{chase_goal, distance, horizontal, nearest_chase_slot, outside_cell_square, xz};
use super::settings::LeashFrom;
use super::{Npc, Settings, State, Tactics, Target, Zone};

#[derive(Clone, Copy)]
pub(super) enum Cause {
    Search,
    Struck,
    React,
    Order(f64),
}

pub(super) fn acquire(
    zone: &mut Zone,
    chaser: EntityId,
    id: EntityId,
    cause: Cause,
    distance: f64,
) -> Option<&mut Npc> {
    let npc = zone.npcs.entities.get(&chaser)?;
    let settings = &zone.simulation.npc;
    let mut next = target(id, cause, distance, &npc.tactics, settings);
    if let Some(current) = npc.target.filter(|current| current.id == id) {
        next.chase_slot = current.chase_slot;
    } else if settings.reserve_chase_slots
        && npc.owner.is_none()
        && npc.tactics.flags.contains(NpcFlag::ReserveSlot)
        && let Some(player) = zone.residents.get(&id)
    {
        let occupied = zone
            .npcs
            .entities
            .values()
            .filter(|other| other.alive())
            .filter_map(|other| other.target.filter(|target| target.id == id)?.chase_slot)
            .fold(0, |mask, slot| mask | (1 << slot));
        next.chase_slot = nearest_chase_slot(
            npc.position,
            player.spawn.position,
            settings.chase_slots,
            settings.chase_gap + f64::from(npc.tactics.body_radius),
            occupied,
        );
    }

    let npc = zone.npcs.entities.get_mut(&chaser)?;
    npc.target = Some(next);
    if npc.returning() {
        npc.motion.course = None;
    }
    Some(npc)
}

fn target(id: EntityId, cause: Cause, distance: f64, tactics: &Tactics, settings: &Settings) -> Target {
    let leash = match cause {
        Cause::Search => f64::from(tactics.search_range) + settings.search_extra,
        Cause::Struck => f64::from(tactics.chase_range),
        Cause::React => distance + settings.react_extra,
        Cause::Order(leash) => leash,
    };
    Target {
        id,
        leash,
        ordered: matches!(cause, Cause::Order(_)),
        chase_slot: None,
    }
}

pub(super) fn lost(npc: &Npc, target: Target, zone: &Zone) -> bool {
    let Some(entity) = zone.entity_ref(target.id) else {
        return true;
    };
    if !available(&entity) || zone.hidden_from(npc.id, target.id) {
        return true;
    }
    if let Some(owner) = npc.owner {
        return zone.residents.get(&owner).is_none_or(|owner| {
            distance(owner.spawn.position, entity.position()) > zone.simulation.familiars.leash
                || !super::combat::can_strike(zone, npc.id, target.id)
        });
    }
    let use_chase_range = match entity {
        EntityRef::Npc(_) => true,
        EntityRef::Player(player) => npc.damage.contains_key(&player.character.id),
    };
    past_leash(
        npc,
        target,
        entity.position(),
        use_chase_range,
        &zone.simulation.npc,
        zone.simulation.data.walk_grid(zone.map.server.id),
    )
}

fn past_leash(
    npc: &Npc,
    target: Target,
    position: [f32; 3],
    use_chase_range: bool,
    settings: &Settings,
    grid: Option<&WalkGrid>,
) -> bool {
    let leash = if !target.ordered && use_chase_range {
        f64::from(npc.tactics.chase_range)
    } else {
        target.leash
    };
    match settings.leash_from {
        LeashFrom::Home => settings.distance(npc.position, npc.home) > leash,
        LeashFrom::Target => settings.distance(npc.position, position) > leash,
        LeashFrom::ChasePoint => {
            if grid.is_some_and(|grid| outside_cell_square(grid, npc.position, position, leash)) {
                return true;
            }
            let goal = chase_goal(
                npc.position,
                position,
                target.chase_slot,
                npc.tactics.body_radius,
                settings,
            );
            let to_goal = horizontal(xz(npc.position), goal);
            let run_step = f64::from(npc.tactics.run_speed) * settings.step_time;
            to_goal > run_step && to_goal.trunc() > leash
        }
    }
}

fn available(entity: &EntityRef<'_>) -> bool {
    entity.alive() && !entity.invisible() && !matches!(entity, EntityRef::Player(player) if player.frozen)
}

/// WLD-062 eligibility shared by search and WLD-072 area specials.
pub(super) fn player_candidate(npc: &Npc, player: &Resident, settings: &Settings) -> bool {
    !npc.tactics.flags.contains(NpcFlag::IgnorePlayers)
        && player.spawn.nation != npc.nation
        && !(settings.ignore_gm && player.gm_level >= GmLevel::GameMaster)
        && !(settings.ignore_protected && player.spawn.state & PROTECTED != 0)
        && available(&EntityRef::Player(player))
}

pub(super) fn live_player_near(position: [f32; 3], radius: f64, zone: &Zone) -> bool {
    radius == 0.0
        || zone.residents.values().any(|player| {
            !player.frozen
                && player.alive()
                && zone.simulation.npc.distance(position, player.spawn.position) <= radius
        })
}

/// WLD-062 to WLD-065. A skipped search leaves the current history alone.
pub(super) fn run(id: EntityId, zone: &mut Zone) -> bool {
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return false;
    };
    let tactics = &npc.tactics;
    let guard = tactics.flags.contains(NpcFlag::Guard);
    if !npc.can_attack()
        || tactics.search_range <= 0.0
        || npc.returning()
        || (npc.state == State::Standing && !guard && !zone.npcs.active_at(npc.position))
    {
        return false;
    }

    let settings = &zone.simulation.npc;
    let mut pick = Pick::new(settings);
    let players = || {
        zone.residents
            .iter()
            .map(|(&id, player)| (id, EntityRef::Player(player)))
    };
    if guard && settings.guard_players_first {
        for (id, player) in players() {
            pick.consider(npc, id, player, zone);
        }
        if pick.target.is_none() {
            // The player pass's distance threshold does not carry over.
            pick = Pick::new(settings);
            for (&id, candidate) in &zone.npcs.entities {
                pick.consider(npc, id, EntityRef::Npc(candidate), zone);
            }
        }
    } else if guard || zone.simulation.familiars.monsters_search {
        // Merge the two sorted ID streams. The late filter depends on the order.
        let mut players = players().peekable();
        for (&id, candidate) in &zone.npcs.entities {
            while let Some((other, player)) = players.next_if(|(other, _)| *other < id) {
                pick.consider(npc, other, player, zone);
            }
            pick.consider(npc, id, EntityRef::Npc(candidate), zone);
        }
        for (id, player) in players {
            pick.consider(npc, id, player, zone);
        }
    } else if !tactics.flags.contains(NpcFlag::IgnorePlayers) {
        for (id, player) in players() {
            pick.consider(npc, id, player, zone);
        }
    }

    if let Some(target) = pick.target {
        if let Some(npc) = acquire(zone, id, target, Cause::Search, 0.0) {
            npc.motion.course = None;
            return true;
        }
    } else if settings.forget_on_empty
        && let Some(npc) = zone.npcs.entities.get_mut(&id)
    {
        npc.clear_damage();
        npc.target = None;
    }
    false
}

struct Pick {
    target: Option<EntityId>,
    distance: f64,
}

impl Pick {
    fn new(settings: &Settings) -> Self {
        Self {
            target: None,
            distance: if settings.farthest {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            },
        }
    }

    fn consider(&mut self, npc: &Npc, id: EntityId, entity: EntityRef<'_>, zone: &Zone) {
        let settings = &zone.simulation.npc;
        let enemy = match &entity {
            EntityRef::Player(player) => player_candidate(npc, player, settings),
            EntityRef::Npc(other) => {
                let flags = other.tactics.flags;
                id != npc.id
                    && other.nation != npc.nation
                    && !flags.contains(NpcFlag::Object)
                    && ((npc.tactics.flags.contains(NpcFlag::Guard) && other.owner.is_none())
                        || (zone.simulation.familiars.monsters_search && other.owner.is_some()))
                    && available(&entity)
            }
        };
        if !enemy || zone.hidden_from(npc.id, id) {
            return;
        }
        let position = entity.position();
        if settings.region_block
            && let Some(activity) = &zone.npcs.activity
            && !activity.grid.in_quarter_block(npc.position, position)
        {
            return;
        }
        let d = settings.distance(npc.position, position);
        let better = if settings.farthest {
            d >= self.distance
        } else {
            d < self.distance
        };
        if d > f64::from(npc.tactics.search_range) || !better {
            return;
        }
        let listed =
            matches!(&entity, EntityRef::Player(player) if npc.damage.contains_key(&player.character.id));
        let passes = match npc.tactics.aggression {
            Aggression::Aggressive => true,
            Aggression::Passive => listed,
            Aggression::PassiveFamily => listed || npc.target.is_some_and(|target| target.id == id),
            Aggression::Peaceful => false,
        };
        if settings.filter_late || passes {
            self.distance = d;
        }
        if passes {
            self.target = Some(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::zone_server::SpawnMove;
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };

    use super::super::super::entity::Vitals;
    use super::*;

    fn settings() -> Settings {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        Settings::load(&profile).unwrap()
    }

    fn test_npc() -> Npc {
        Npc {
            skill_timers: crate::zone::skills::persistence::LiveTimers::new(0),
            status_bits: 0,
            open: false,
            id: 1,
            template: 1,
            kind: crate::data::NpcKind::Monster,
            vitals: Vitals {
                hp: 100,
                hp_max: 100,
                mp: 0,
                mp_max: 0,
            },
            level: 1,
            nation: 2,
            position: [0.0; 3],
            heading: 0.0,
            state: State::Standing,
            idle_ticks: 0,
            last_action: 0,
            delay: 0,
            home: [0.0; 3],
            first_position: [0.0; 3],
            spawn_index: None,
            wave: None,
            wave_death: None,
            last_broadcast: None,
            motion: Default::default(),
            target: None,
            cast: None,
            casts: Default::default(),
            owner: None,
            companion: None,
            last_striker: None,
            tactics: Tactics {
                walk_speed: 0.0,
                run_speed: 0.0,
                move_speed_factor: 1.0,
                body_radius: 0.0,
                strike_radius: 0.0,
                attack_ticks: 0,
                cast_ticks: 0,
                cast_skill: None,
                special_skill: None,
                heal_skill: None,
                attack_range: 0.0,
                search_range: 6.0,
                chase_range: 20.0,
                attack_style: crate::data::AttackStyle::Melee,
                aggression: Aggression::Aggressive,
                family: 0,
                flags: Default::default(),
                movement: SpawnMove::Stand,
                confine: None,
            },
            damage: Default::default(),
            damage_order: Vec::new(),
            total_damage: 0,
            last_combat: None,
            zone_object_override: None,
            npc_type: None,
            #[cfg(feature = "test-hooks")]
            replay_held: None,
            #[cfg(feature = "test-hooks")]
            replay_corpse: false,
        }
    }

    /// Q-1749: an NPC's assigned type is kept only when it differs from its template's, reports
    /// whether the effective type changed, and is what rules see and `EntitySpawn.npc_type`
    /// carries.
    #[test]
    fn q_1749_an_assigned_type_differing_from_the_template_is_kept_and_spawned() {
        let mut npc = test_npc();
        assert_eq!((npc.type_override(), npc.spawn().npc_type), (None, None));
        assert!(!npc.assign_type(Some(7), 7));
        assert_eq!(npc.spawn().npc_type, None);
        assert!(npc.assign_type(Some(11), 7));
        assert_eq!((npc.type_override(), npc.spawn().npc_type), (Some(11), Some(11)));
        assert!(!npc.assign_type(Some(11), 7));
        assert!(npc.assign_type(Some(7), 7));
        assert_eq!((npc.type_override(), npc.spawn().npc_type), (None, None));
        assert!(npc.assign_type(Some(3), 7));
        assert!(npc.assign_type(None, 7));
        assert_eq!(npc.spawn().npc_type, None);
    }

    #[test]
    fn t_wld_09_leash_boundaries_by_cause_reference_and_damage() {
        let mut settings = settings();
        // With no gap and no body radius the chase point is the target itself.
        settings.chase_gap = 0.0;
        let mut npc = test_npc();
        for from in [LeashFrom::Home, LeashFrom::Target, LeashFrom::ChasePoint] {
            settings.leash_from = from;
            for (cause, expected) in [
                (Cause::Search, 8.0),
                (Cause::Struck, 20.0),
                (Cause::React, 16.0),
                (Cause::Order(24.0), 24.0),
            ] {
                let target = target(2, cause, 6.0, &npc.tactics, &settings);
                for (credited, npc_target) in [(false, false), (true, false), (false, true)] {
                    let limit = if !target.ordered && (credited || npc_target) {
                        20.0
                    } else {
                        expected
                    };
                    // Q-1456: the chase point distance is truncated to whole metres before the comparison.
                    let beyond = if from == LeashFrom::ChasePoint {
                        [(limit + 0.75, false), (limit + 1.0, true)]
                    } else {
                        [(limit, false), (limit + 0.25, true)]
                    };
                    for (measured, lost) in [(limit, false)].into_iter().chain(beyond) {
                        npc.home = if from == LeashFrom::Home {
                            [0.0, measured, 0.0]
                        } else {
                            [0.0, 99.0, 0.0]
                        };
                        let position = match from {
                            LeashFrom::Home => [0.0, 99.0, 0.0],
                            LeashFrom::Target => [0.0, measured, 0.0],
                            LeashFrom::ChasePoint => [measured, 99.0, 0.0],
                        };
                        assert_eq!(
                            past_leash(&npc, target, position, credited || npc_target, &settings, None),
                            lost,
                            "{from:?} {measured}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn t_wld_09_q1456_chase_point_leash_cells_run_step_and_truncation() {
        let mut settings = settings();
        settings.leash_from = LeashFrom::ChasePoint;
        assert_eq!((settings.chase_gap, settings.chase_slots), (2.0, 8));
        let mut npc = test_npc();
        npc.position = [50.0, 0.0, 50.0];
        npc.home = [0.0; 3];
        npc.tactics.run_speed = 2.0; // A run step of 3 m at the default 1.5 s step time.
        let grid = WalkGrid::new([0.0, 0.0], 1.0, 100, 100, Default::default(), vec![1; 10_000]).unwrap();
        let search = target(2, Cause::Search, 0.0, &npc.tactics, &settings);
        assert_eq!(search.leash, 8.0);
        let lost = |npc: &Npc, target: Target, position, grid| {
            past_leash(npc, target, position, false, &settings, grid)
        };
        // Rows of z - 8 to z + 8 are 42 to 58: row 58 is inside, row 59 outside, whatever the chase point.
        assert!(!lost(&npc, search, [50.0, 0.0, 58.5], Some(&grid)));
        assert!(lost(&npc, search, [50.0, 0.0, 59.2], Some(&grid)));
        assert!(lost(&npc, search, [41.9, 0.0, 50.0], Some(&grid)));
        // Without a grid only the chase point distance counts: 7.2 m truncates to 7.
        assert!(!lost(&npc, search, [50.0, 0.0, 59.2], None));
        // Diagonal targets inside the cell square: the chase point is 2 m short of the target on the 225° slot.
        let diagonal = |d: f64| {
            let offset = (d / std::f64::consts::SQRT_2 + std::f64::consts::SQRT_2) as f32;
            [50.0 + offset, 0.0, 50.0 + offset]
        };
        assert!(
            !lost(&npc, search, diagonal(8.9), Some(&grid)),
            "8.9 m truncates to 8"
        );
        assert!(lost(&npc, search, diagonal(10.0), Some(&grid)));
        // A target off the grid has no cell inside the square.
        let small = WalkGrid::new([0.0, 0.0], 1.0, 52, 52, Default::default(), vec![1; 52 * 52]).unwrap();
        assert!(lost(&npc, search, [50.0, 0.0, 53.0], Some(&small)));
        assert!(!lost(&npc, search, [50.0, 0.0, 51.5], Some(&small)));

        // Within one run step of the chase point only the cell test applies.
        settings.chase_gap = 0.0;
        let order = target(2, Cause::Order(1.0), 0.0, &npc.tactics, &settings);
        let near = [51.77, 0.0, 51.77]; // 2.5 m away, in cells 51, inside columns and rows 49 to 51.
        let lost = |npc: &Npc, position| past_leash(npc, order, position, false, &settings, Some(&grid));
        assert!(!lost(&npc, near));
        npc.tactics.run_speed = 1.0; // A 1.5 m run step: 2.5 m truncates to 2, beyond the 1 m leash.
        assert!(lost(&npc, near));
        npc.tactics.run_speed = 2.0;
        assert!(lost(&npc, [52.2, 0.0, 50.0]), "column 52 is outside 49 to 51");
    }

    #[test]
    fn t_wld_09_q1455_horizontal_distance_ignores_height() {
        let mut settings = settings();
        let mut npc = test_npc();
        let above = [3.0, 5.0, 4.0];
        let level = [3.0, 0.0, 4.0];
        assert_eq!(settings.distance([0.0; 3], above), 50.0_f64.sqrt());
        settings.horizontal_distance = true;
        assert_eq!(settings.distance([0.0; 3], above), 5.0);
        assert_eq!(settings.distance([0.0; 3], level), 5.0);
        for from in [LeashFrom::Home, LeashFrom::Target] {
            settings.leash_from = from;
            let order = target(2, Cause::Order(5.5), 0.0, &npc.tactics, &settings);
            npc.home = if from == LeashFrom::Home { above } else { [0.0; 3] };
            for horizontal in [false, true] {
                settings.horizontal_distance = horizontal;
                assert_eq!(
                    past_leash(&npc, order, above, false, &settings, None),
                    !horizontal,
                    "{from:?}"
                );
            }
        }
    }
}
