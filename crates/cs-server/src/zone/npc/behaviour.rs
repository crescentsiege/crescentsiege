use std::collections::VecDeque;
use std::f64::consts::TAU;

use cs_formats::zone_server::{SpawnArea, SpawnMove};
use cs_proto::{EntityId, EntityMove, MoveMode};
use cs_script::Rng;

use crate::data::NpcFlag;

use super::navigation::{self, ReachResult, confine, horizontal, toward, xz};
use super::settings::Wander;
use super::{Course, Npc, State, Zone, fight, search, ticks};

/// WLD-050/WLD-052. Standing searches can interrupt the idle timer.
pub(super) async fn think(id: EntityId, zone: &mut Zone) {
    let Some(npc) = zone
        .npcs
        .entities
        .get(&id)
        .filter(|npc| npc.alive() && npc.ai_enabled())
    else {
        return;
    };
    if npc.companion.is_some() && !zone.think_companion(id) {
        return;
    }
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return;
    };
    if npc.casts.main_active() {
        return;
    }
    if let Some(cast) = npc.cast {
        if zone.tick >= cast.ready_at {
            fight::finish_cast(id, zone).await;
        }
        return;
    }
    let state = npc.state;
    let autonomous = npc.owner.is_none();
    let elapsed = zone.tick.saturating_sub(npc.last_action);
    let due = elapsed > 0 && elapsed >= npc.delay;
    if due && matches!(state, State::Standing | State::Fighting) && fight::start_heal(id, zone).await {
        return;
    }
    if autonomous && state == State::Standing && search::run(id, zone) {
        transition(zone, id, State::Attacking, 0);
        return;
    }
    if !due {
        return;
    }
    let step_ticks = ticks(zone.simulation.npc.step_time, zone.hz);
    match state {
        State::Standing => start_course(id, zone, None),
        State::Moving => {
            if search::run(id, zone) {
                transition(zone, id, State::Attacking, step_ticks);
            } else {
                walk(id, zone, step_ticks);
            }
        }
        State::Attacking | State::Tracing | State::Fighting => engage(id, zone, state, step_ticks).await,
        State::Fainting => transition(zone, id, State::Standing, 0),
        State::Sleeping => {
            let settings = &zone.simulation.npc;
            let hour = f64::from(zone.time.hours(zone.map.server.id));
            let day = if settings.day_start <= settings.day_end {
                (settings.day_start..=settings.day_end).contains(&hour)
            } else {
                hour >= settings.day_start || hour <= settings.day_end
            };
            if day {
                transition(zone, id, State::Standing, 0);
            } else {
                stand_or_wait(zone, id, State::Sleeping);
            }
        }
        State::Healing | State::Dead => {}
    }
}

pub(super) fn transition(zone: &mut Zone, id: EntityId, state: State, delay: u64) {
    if let Some(npc) = zone.npcs.entities.get_mut(&id) {
        npc.transition(state, delay, zone.tick);
    }
}

fn stand_or_wait(zone: &mut Zone, id: EntityId, state: State) {
    if let Some(npc) = zone.npcs.entities.get_mut(&id) {
        npc.transition(state, npc.idle_ticks, zone.tick);
    }
}

fn start_course(id: EntityId, zone: &mut Zone, move_delay: Option<u64>) {
    let points = walking_goal(id, zone);
    if let Some(npc) = zone.npcs.entities.get_mut(&id) {
        let state = if let Some(points) = points {
            npc.motion.course = Some(Course {
                points,
                returning: false,
            });
            State::Moving
        } else {
            State::Standing
        };
        let delay = move_delay
            .filter(|_| state == State::Moving)
            .unwrap_or(npc.idle_ticks);
        npc.transition(state, delay, zone.tick);
    }
}

fn walking_goal(id: EntityId, zone: &mut Zone) -> Option<VecDeque<[f32; 2]>> {
    let npc = zone.npcs.entities.get(&id)?;
    let movement = npc.tactics.movement;
    let settings = &zone.simulation.npc.wander;
    if movement == SpawnMove::Stand
        || npc.owner.is_some()
        || npc.target.is_some()
        || (settings.needs_search_range && npc.tactics.search_range <= 0.0)
        || (movement == SpawnMove::Wander && npc.tactics.flags.contains(NpcFlag::Object))
        || !search::live_player_near(npc.position, settings.player_radius, zone)
    {
        return None;
    }
    let from = xz(npc.position);
    let bounds = npc.tactics.confine;
    if matches!(movement, SpawnMove::PathLoop | SpawnMove::PathOnce) {
        let spawn = zone.map.server.data.spawns.get(npc.spawn_index?)?;
        let goal = *spawn.path.get(npc.motion.next_waypoint)?;
        return Some(VecDeque::from([confine(from, goal, bounds)]));
    }

    let npc = zone.npcs.entities.get_mut(&id)?;
    let (goal, cut) = wander_goal(npc, settings, &zone.npcs.rng, from)?;
    if horizontal(from, goal) > settings.max_goal {
        return None;
    }
    let npc = zone.npcs.entities.get(&id)?;
    if settings.route_outside_area && !routed_wander(zone, npc, goal, cut) {
        // Q-1458: a straight walk, refused only outside the confine or the terrain (TER-033).
        let on_terrain = zone
            .map
            .ground_point([goal[0], npc.position[1], goal[1]])
            .is_some();
        return (navigation::contains(bounds, goal) && on_terrain).then(|| VecDeque::from([goal]));
    }
    navigation::route(zone, npc, goal)
}

/// WLD-054 step 4 with `wander.route = outside_area` (Q-1458): only an uncut wander that starts outside the
/// NPC's area and whose goal is more than one walk step away is tested for walkability and routed.
fn routed_wander(zone: &Zone, npc: &Npc, goal: [f32; 2], cut: bool) -> bool {
    let from = xz(npc.position);
    let walk_step = f64::from(npc.tactics.walk_speed) * zone.simulation.npc.step_time;
    // The area is the confine, else the spawn's rectangle. Without one, no start is inside it.
    let area = npc.tactics.confine.or_else(|| {
        let spawn = zone.map.server.data.spawns.get(npc.spawn_index?)?;
        match spawn.area {
            // Spawn rectangles may list their corners in either order (WLD-092 draws between them).
            Some(SpawnArea::Rect {
                rect: [x1, z1, x2, z2],
            }) => Some([x1.min(x2), z1.min(z2), x1.max(x2), z1.max(z2)]),
            _ => None,
        }
    });
    let inside = area.is_some_and(|area| navigation::contains(Some(area), from));
    !cut && !inside && horizontal(from, goal) > walk_step
}

/// WLD-054 steps 1 to 3. Returns the goal and whether step 3 cut it.
fn wander_goal(npc: &mut Npc, settings: &Wander, rng: &Rng, from: [f32; 2]) -> Option<([f32; 2], bool)> {
    let motion = &mut npc.motion;
    // A cut resets the count but retains the anchor for the next return attempt.
    let cut_return = motion.cycle_anchor.is_some() && motion.wander_count == 0;
    if settings.cycle_origin && motion.cycle_anchor.is_none() {
        motion.cycle_anchor = Some(from.map(f32::trunc));
    }
    motion.wander_count = motion.wander_count.saturating_add(1);
    let periodic_return = settings.return_every > 0 && motion.wander_count == settings.return_every;
    if cut_return || periodic_return {
        motion.wander_count = 0;
        return Some((motion.cycle_anchor.take().unwrap_or_else(|| xz(npc.home)), false));
    }

    let [dx, dz] = if let Some([sx, sz]) = settings.quadrant {
        let min = settings.offset_min.ceil() as i64;
        let max = settings.offset_max.floor() as i64;
        if min > max {
            return None;
        }
        [
            sx * rng.int_in(min, max)? as f64,
            sz * rng.int_in(min, max)? as f64,
        ]
    } else {
        let (sin, cos) = (rng.real() * TAU).sin_cos();
        let radius = settings.offset_min + (settings.offset_max - settings.offset_min) * rng.real();
        [cos * radius, sin * radius]
    };
    let [x, z] = from.map(f64::from);
    let goal = [(x + dx) as f32, (z + dz) as f32];
    let home = xz(npc.home);
    if horizontal(home, goal) > settings.max_from_home {
        motion.wander_count = 0;
        let cut_from = if settings.cycle_origin { from } else { home };
        return Some((toward(cut_from, goal, settings.cut_to), true));
    }
    Some((goal, false))
}

fn walk(id: EntityId, zone: &mut Zone, step_ticks: u64) {
    if zone.skill_active(id, crate::data::skills::StatusState::Rooted) {
        return;
    }
    let Some(npc) = zone.npcs.entities.get_mut(&id) else {
        return;
    };
    let Some(mut course) = npc.motion.course.take() else {
        npc.transition(State::Standing, npc.idle_ticks, zone.tick);
        return;
    };
    let before = npc.position;
    let goal = navigation::advance(
        xz(before),
        &mut course.points,
        f64::from(npc.tactics.walk_speed) * zone.simulation.npc.step_time,
    );
    let arrived = course.points.is_empty();
    let mode = if arrived { MoveMode::Stop } else { MoveMode::Walk };
    let returning = course.returning;
    npc.motion.course = (!arrived).then_some(course);
    if !move_npc(id, goal, mode, zone) {
        // The terrain has no ground at this point. Drop the invalid course.
        if let Some(npc) = zone.npcs.entities.get_mut(&id) {
            npc.motion.course = None;
            npc.transition(State::Standing, npc.idle_ticks, zone.tick);
        }
        return;
    }
    if !arrived {
        transition(zone, id, State::Moving, step_ticks);
        return;
    }
    let Some(npc) = zone.npcs.entities.get_mut(&id) else {
        return;
    };
    npc.transition(State::Standing, npc.idle_ticks, zone.tick);
    if returning {
        if zone.simulation.npc.return_heal {
            let hp_changed = npc.vitals.hp_percent() < 100;
            npc.vitals.gain(npc.vitals.hp_max, npc.vitals.mp_max);
            let position = npc.position;
            if hp_changed {
                zone.publish_state_at(id, position);
            }
        }
    } else if let Some(spawn) = npc
        .spawn_index
        .and_then(|index| zone.map.server.data.spawns.get(index))
        && matches!(npc.tactics.movement, SpawnMove::PathLoop | SpawnMove::PathOnce)
    {
        npc.motion.next_waypoint += 1;
        if npc.motion.next_waypoint == spawn.path.len() {
            npc.motion.next_waypoint = 0;
            if npc.tactics.movement == SpawnMove::PathOnce {
                npc.tactics.movement = SpawnMove::Stand;
            }
        }
    }
}

async fn engage(id: EntityId, zone: &mut Zone, state: State, step_ticks: u64) {
    if zone.skill_active(id, crate::data::skills::StatusState::Stunned) {
        return;
    }
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return;
    };
    if !npc.can_attack() {
        if let Some(npc) = zone.npcs.entities.get_mut(&id) {
            npc.target = None;
        }
        stand_or_wait(zone, id, State::Standing);
        return;
    }
    let Some(target) = npc.target.filter(|target| !search::lost(npc, *target, zone)) else {
        give_up(id, zone);
        return;
    };
    let Some(position) = zone.entity_ref(target.id).map(|entity| entity.position()) else {
        return;
    };
    let flags = npc.tactics.flags;
    // WLD-052 (Q-1576): reach is tested before a tracing step, which a fighting result or a
    // give-up does not take. A tracing strike uses this pre-step result.
    let reach = reach_test(npc, target.id, position, zone);
    let can_fight = reach == ReachResult::InReach
        || (state != State::Attacking
            && reach == ReachResult::InRange
            && flags.contains(NpcFlag::FightInRange));

    if state == State::Tracing
        && reach != ReachResult::GiveUp
        && !can_fight
        && !zone.skill_active(id, crate::data::skills::StatusState::Rooted)
    {
        if let Some(mut course) = chase_route(id, position, zone) {
            let goal = navigation::advance(
                xz(npc.position),
                &mut course,
                f64::from(npc.tactics.run_speed) * zone.simulation.npc.step_time,
            );
            let mode = if course.is_empty() {
                MoveMode::Stop
            } else {
                MoveMode::Run
            };
            move_npc(id, goal, mode, zone);
        }
        let Some(npc) = zone.npcs.entities.get(&id) else {
            return;
        };
        if search::lost(npc, target, zone) {
            give_up(id, zone);
            return;
        }
    }

    if reach == ReachResult::GiveUp {
        give_up(id, zone);
    } else if can_fight && state == State::Fighting {
        let outer_ranged = reach == ReachResult::InRange && flags.contains(NpcFlag::RangedInOuterRange);
        fight::act(id, target.id, outer_ranged, zone).await;
    } else if can_fight {
        transition(zone, id, State::Fighting, 0);
    } else if state == State::Fighting {
        transition(zone, id, State::Attacking, 0);
    } else if state == State::Attacking {
        if flags.contains(NpcFlag::GridChase) && chase_route(id, position, zone).is_none() {
            let try_walking = zone.simulation.npc.move_on_failed_chase;
            if let Some(npc) = zone.npcs.entities.get_mut(&id) {
                npc.target = None;
                npc.motion.course = None;
            }
            if try_walking {
                start_course(id, zone, Some(step_ticks));
            } else {
                stand_or_wait(zone, id, State::Standing);
            }
        } else {
            transition(zone, id, State::Tracing, 0);
        }
    } else {
        transition(zone, id, State::Tracing, step_ticks);
        if reach == ReachResult::InRange && flags.contains(NpcFlag::StrikeWhileTracing) {
            fight::trace_strike(id, target.id, zone).await;
        }
    }
}

/// WLD-060: the reach test of an NPC against `target` at `position`. An NPC that acts by casting
/// tests its cast's range instead (SKS-081).
pub(super) fn reach_test(npc: &Npc, target: EntityId, position: [f32; 3], zone: &Zone) -> ReachResult {
    match npc.ranged_skill() {
        Some(skill) => navigation::cast_reach(npc.tactics.confine, position, || {
            zone.npc_skill_in_range(npc.id, target, skill)
        }),
        None => navigation::reach(npc, position, &zone.simulation.npc),
    }
}

pub(super) fn chase_route(id: EntityId, position: [f32; 3], zone: &Zone) -> Option<VecDeque<[f32; 2]>> {
    let npc = zone.npcs.entities.get(&id)?;
    if npc.owner.is_some() {
        return navigation::route(zone, npc, xz(position));
    }
    let goal = navigation::chase_goal(
        npc.position,
        position,
        npc.target.and_then(|target| target.chase_slot),
        npc.tactics.body_radius,
        &zone.simulation.npc,
    );
    if npc.tactics.flags.contains(NpcFlag::GridChase) {
        navigation::route(zone, npc, goal)
    } else {
        Some(VecDeque::from([confine(
            xz(npc.position),
            goal,
            npc.tactics.confine,
        )]))
    }
}

pub(super) fn give_up(id: EntityId, zone: &mut Zone) {
    if zone.companion_owner(id).is_some() {
        zone.set_companion_target(id, None);
        return;
    }
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return;
    };
    // WLD-100 also invalidates a target that teleports during a faint. Keep the stun timer.
    if npc.state == State::Fainting {
        if let Some(npc) = zone.npcs.entities.get_mut(&id) {
            npc.target = None;
        }
        return;
    }
    let home = xz(npc.home);
    let points = if zone.simulation.npc.return_home {
        let goal = confine(xz(npc.position), home, npc.tactics.confine);
        Some(navigation::route(zone, npc, goal).unwrap_or_else(|| VecDeque::from([goal])))
    } else {
        None
    };
    if let Some(npc) = zone.npcs.entities.get_mut(&id) {
        npc.target = None;
        npc.motion.course = points.map(|points| Course {
            points,
            returning: true,
        });
        if npc.returning() {
            npc.transition(State::Moving, 0, zone.tick);
        } else {
            npc.transition(State::Standing, npc.idle_ticks, zone.tick);
        }
    }
}

pub(super) fn move_npc(id: EntityId, [x, z]: [f32; 2], mode: MoveMode, zone: &mut Zone) -> bool {
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return false;
    };
    let before = npc.position;
    if [x, z] == xz(before) {
        return true;
    }
    let Some(position) = zone.map.ground_point([x, before[1], z]) else {
        return false;
    };
    let heading = move_heading(before, position);
    let speed = (mode != MoveMode::Stop)
        .then(|| {
            step_speed(
                horizontal(xz(before), xz(position)),
                zone.simulation.npc.step_time,
            )
        })
        .flatten();
    apply_motion(
        zone,
        EntityMove {
            id,
            tick: zone.tick as u32,
            position,
            heading,
            mode,
            speed,
        },
    );
    true
}

/// WLD-053 (Q-1452): a moving step's `speed` is its horizontal length ÷ `npc.step_time`, so a short or slowed
/// step is drawn over the whole step time. Q: a speed past the wire's 100 m/s bound is not sent (the client
/// falls back to the mode's speed) rather than cut to fit.
fn step_speed(length: f64, step_time: f64) -> Option<f32> {
    let speed = length / step_time;
    (speed.is_finite() && speed > 0.0 && speed <= 100.0).then_some(speed as f32)
}

pub(super) fn move_heading(from: [f32; 3], to: [f32; 3]) -> f32 {
    (to[0] - from[0])
        .atan2(to[2] - from[2])
        .rem_euclid(std::f32::consts::TAU)
        .min(std::f32::consts::TAU.next_down())
}

pub(super) fn apply_motion(zone: &mut Zone, movement: EntityMove) {
    let id = movement.id;
    let Some(npc) = zone.npcs.entities.get_mut(&id) else {
        return;
    };
    let before = npc.position;
    let pace = zone.simulation.npc.pace;
    let start = npc.shown_position(zone.tick, zone.hz, pace);
    if let Some(definition) = zone.simulation.data.npc(npc.template) {
        let speeds = [definition.template.walk_speed, definition.template.run_speed];
        npc.motion.drawn.begin(start, &movement, speeds, zone.tick, pace);
    }
    npc.position = movement.position;
    npc.heading = movement.heading;
    if movement.position != before {
        zone.move_interest(id, before);
        zone.end_statuses(id, crate::data::skills::StatusEnd::Move);
    }
    if !zone.residents.is_empty() {
        zone.npcs.pending_moves.insert(id, movement);
    }
}

/// WLD-075. A faint cancels a pending cast and leaves the NPC's target in place.
pub(super) fn faint(id: EntityId, seconds: f64, zone: &mut Zone) {
    if let Some(npc) = zone.npcs.entities.get_mut(&id)
        && npc.alive()
        && !npc.tactics.flags.contains(NpcFlag::Object)
    {
        npc.motion.course = None;
        npc.transition(State::Fainting, ticks(seconds, zone.hz), zone.tick);
        zone.interrupt_main(id, cs_proto::SkillInterruptedReason::Stunned);
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::{FRAC_PI_2, PI};

    use super::{move_heading, step_speed};

    /// WLD-053: a step turns the NPC toward the step's end, a heading in radians about +Y with
    /// 0 facing +Z and +X at a quarter turn (ARCH-111), kept within [0, 2 pi).
    #[test]
    fn wld_053_a_step_heads_from_its_start_toward_its_end() {
        let from = [2.0, 0.0, 3.0];
        for (to, heading) in [
            ([2.0, 0.0, 5.0], 0.0),
            ([3.0, 0.0, 3.0], FRAC_PI_2),
            ([2.0, 0.0, 1.0], PI),
            ([1.0, 0.0, 3.0], 3.0 * FRAC_PI_2),
        ] {
            let got = move_heading(from, to);
            assert!((got - heading).abs() < 1e-6, "{to:?}: {got}");
        }
        assert_eq!(move_heading(from, from), 0.0);
    }

    #[test]
    fn q_1452_step_speed_is_length_over_step_time_within_the_wire_bound() {
        assert_eq!(step_speed(3.0, 1.5), Some(2.0));
        // A short (or slowed) step is drawn over the whole step time.
        assert_eq!(step_speed(0.75, 1.5), Some(0.5));
        assert_eq!(step_speed(50.0, 0.5), Some(100.0));
        for (length, time) in [(0.0, 1.5), (50.5, 0.5), (f64::NAN, 1.0), (1.0, 0.0)] {
            assert_eq!(step_speed(length, time), None, "{length} / {time}");
        }
    }
}
