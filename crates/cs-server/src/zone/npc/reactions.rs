use cs_proto::EntityId;
use cs_storage::GmLevel;

use crate::data::{Aggression, NpcFlag};
use crate::zone::{entity::EntityRef, rules::M6Call};

use super::navigation::{ReachResult, distance};
use super::search::{self, Cause};
use super::{State, Zone, behaviour, combat, ticks};

/// WLD-066 to WLD-069. The strike pipeline records damage (WLD-084) before calling this hook;
/// `lost` is the hit points the strike removed (WLD-081 step 4).
pub(super) fn on_struck(id: EntityId, striker: EntityId, lost: u32, zone: &mut Zone) {
    let (Some(npc), Some(source)) = (zone.npcs.entities.get(&id), zone.entity_ref(striker)) else {
        return;
    };
    // WLD-066: "A zero-damage strike by an NPC causes no target reaction. A player's zero-damage
    // strike can still cause one." A companion's strike is reacted to as its owner's (FMS-033).
    if lost == 0 && matches!(source, EntityRef::Npc(other) if other.owner.is_none()) {
        return;
    }
    let (nation, gm) = match source {
        EntityRef::Player(player) => (player.spawn.nation, player.gm_level),
        EntityRef::Npc(other) => (other.nation, GmLevel::Player),
    };
    let settings = &zone.simulation.npc;
    let flags = npc.tactics.flags;
    if !npc.alive()
        || !npc.ai_enabled()
        || (npc.nation != 0 && npc.nation == nation)
        || (settings.ignore_gm && gm >= GmLevel::GameMaster)
        || flags.contains(NpcFlag::Object)
        || matches!(npc.state, State::Fainting | State::Dead)
    {
        return;
    }

    let from = npc.position;
    let source_position = source.position();
    // WLD-069: the NPC distance (WLD-060), truncated for the fight test only.
    let d = settings.distance(from, source_position);
    let fight_d = if settings.reach_truncate { d.floor() } else { d };
    let current = npc.target.map(|target| target.id);
    let idle = matches!(npc.state, State::Standing | State::Moving | State::Sleeping);
    let player_striker = matches!(source, EntityRef::Player(_));
    // FMS-033: monsters "react to a companion's strike as to a player's (WLD-068, WLD-069)". The
    // companion stays the striker: it is the attacker (FMS-051) that WLD-068 takes and the
    // attacker WLD-069 measures `a` to. WLD-067 names no companion, so its call for help keeps
    // the NPC-striker rule below (`player_striker`).
    let player_reaction = player_striker || matches!(source, EntityRef::Npc(other) if other.owner.is_some());
    // WLD-069 (Q-1552): against a player the fight test comes first, whatever `react_max`;
    // otherwise the initial reaction path is tried only under `react_max` (tracing, or standing
    // when it fails), and at or beyond it the state and current delay stay as they are.
    // Against an NPC the ordinary reach test (WLD-060) decides the fight, and the NPC leash
    // (WLD-061), tested once the striker is the target, stands in for `react_max`.
    let react = if !idle {
        None
    } else if !player_reaction {
        match behaviour::reach_test(npc, striker, source_position, zone) {
            ReachResult::InReach => Some(Reaction::Fight),
            ReachResult::GiveUp => Some(Reaction::GiveUp),
            ReachResult::OutsideRange | ReachResult::InRange => Some(Reaction::Path),
        }
    } else if fight_d <= settings.react_fight_factor * f64::from(npc.tactics.attack_range) {
        Some(Reaction::Fight)
    } else if d < settings.react_max {
        Some(Reaction::Path)
    } else {
        None
    };
    let any_family = player_striker && flags.contains(NpcFlag::Boss);
    let search_range = f64::from(npc.tactics.search_range);
    let calls_help = search_range > 0.0
        && (any_family || npc.tactics.aggression == Aggression::PassiveFamily)
        && (player_striker || current != Some(striker));
    let family = npc.tactics.family;
    let radius = f64::from(npc.tactics.chase_range);
    if let Some(other) = current
        && other != striker
        && !switches(zone, id, other, striker)
    {
        return;
    }
    let tick = zone.tick;
    let delay = ticks(settings.step_time, zone.hz);
    let returning = npc.returning();
    if current != Some(striker) {
        let cause = if idle && current.is_none() {
            Cause::React
        } else {
            Cause::Struck
        };
        if search::acquire(zone, id, striker, cause, d).is_none() {
            return;
        }
    }
    // The initial reaction path, from the target just taken (its chase slot and leash). An NPC
    // striker past the NPC leash changes nothing, as a player at or beyond `react_max` does.
    let react = match react {
        Some(Reaction::Path) if !player_reaction && past_npc_leash(id, zone) => None,
        Some(Reaction::Path) if behaviour::chase_route(id, source_position, zone).is_none() => {
            Some(State::Standing)
        }
        Some(Reaction::Path) => Some(State::Tracing),
        Some(Reaction::Fight) => Some(State::Fighting),
        Some(Reaction::GiveUp) => {
            behaviour::give_up(id, zone);
            None
        }
        None => None,
    };
    let Some(npc) = zone.npcs.entities.get_mut(&id) else {
        return;
    };
    if current != Some(striker) && returning && react.is_none() && npc.target.is_some() {
        npc.transition(State::Standing, npc.idle_ticks, tick);
    }
    if let Some(state) = react {
        npc.motion.course = None;
        npc.transition(state, 0, tick);
    }

    if !calls_help {
        return;
    }
    let activity = zone
        .npcs
        .activity
        .as_ref()
        .filter(|_| zone.simulation.npc.assist_search_regions);
    let allies: Vec<_> = zone
        .npcs
        .entities
        .values()
        .filter(|ally| {
            ally.id != id
                && ally.id != striker
                && ally.owner.is_none()
                && ally.alive()
                && ally.ai_enabled()
                && (any_family || (family != 0 && ally.tactics.family == family))
                && !matches!(
                    ally.state,
                    State::Attacking | State::Tracing | State::Fighting | State::Fainting
                )
                && ally.can_attack()
                && activity
                    .is_none_or(|activity| activity.grid.intersects_square(from, search_range, ally.position))
                && zone.simulation.npc.distance(from, ally.position) <= radius
        })
        .map(|ally| ally.id)
        .collect();
    for ally in allies {
        if let Some(ally) = search::acquire(zone, ally, striker, Cause::Search, 0.0) {
            ally.motion.course = None;
            ally.transition(State::Tracing, delay, tick);
        }
    }
}

/// WLD-069's reaction to a strike while idle, before the striker becomes the target.
enum Reaction {
    /// `fighting` with delay 0.
    Fight,
    /// The initial reaction path: `tracing` with delay 0, or `standing` with delay 0 without one.
    Path,
    /// An NPC striker outside the NPC's confine: reach result −1 (WLD-060) gives up (WLD-061).
    GiveUp,
}

/// WLD-061: whether the NPC's target, an NPC striker it has just taken, is lost: past the NPC
/// leash (`chase_range`, measured by `npc.leash_from`), or no longer there to chase.
fn past_npc_leash(id: EntityId, zone: &Zone) -> bool {
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return true;
    };
    npc.target.is_none_or(|target| search::lost(npc, target, zone))
}

fn switches(zone: &Zone, id: EntityId, current: EntityId, striker: EntityId) -> bool {
    let (Some(npc), Some(current_target), Some(attacker)) = (
        combat::view(zone, id),
        combat::view(zone, current),
        combat::view(zone, striker),
    ) else {
        return false;
    };
    combat::rule(
        zone,
        M6Call::Retarget {
            npc: &npc,
            current_target: &current_target,
            attacker: &attacker,
        },
    )
    .is_some_and(|value| value.as_str() == Some("switch"))
}

pub(super) fn heal_notice(healer: EntityId, patient: EntityId, zone: &mut Zone) {
    let range = zone.simulation.skills.heal_notice_range;
    if range <= 0.0 || healer == patient || !zone.residents.contains_key(&patient) {
        return;
    }
    let Some(player) = zone
        .residents
        .get(&healer)
        .filter(|player| !player.frozen && player.alive())
    else {
        return;
    };
    let origin = player.spawn.position;
    let candidates: Vec<_> = zone
        .npcs
        .entities
        .values()
        .filter_map(|npc| {
            let target = npc.target?;
            (npc.alive()
                && zone.residents.contains_key(&target.id)
                && matches!(npc.state, State::Attacking | State::Fighting | State::Tracing)
                && distance(npc.position, origin) <= range
                && zone.skill_enemies(npc.id, healer))
            .then_some((npc.id, target.id))
        })
        .collect();
    for (id, current) in candidates {
        if switches(zone, id, current, healer)
            && let Some(npc) = zone.npcs.entities.get(&id)
        {
            search::acquire(zone, id, healer, Cause::Struck, distance(npc.position, origin));
        }
    }
}
