use cs_profile::rules::check_npc_action_shape;
use cs_proto::{EntityAction, EntityId, ServerMessage};
use cs_script::Value;

use crate::data::{
    AttackStyle, NpcFlag,
    skills::{StatusEnd, StatusState},
};
use crate::zone::rules::{M6Call, StrikeKind, default_npc_action};

use super::behaviour::{give_up, transition};
use super::combat::{self, Action, resolve_strike};
use super::navigation::{self, ReachResult};
use super::{State, Zone, search, ticks};

pub(super) const STRIKE: Action = Action {
    kind: StrikeKind::Strike,
    number: 0,
};

#[derive(Clone, Copy)]
pub(super) struct Cast {
    target: EntityId,
    pub(super) ready_at: u64,
    effect: CastEffect,
}

#[derive(Clone, Copy)]
enum CastEffect {
    Ranged,
    Heal { resume: State },
}

#[derive(Clone, Copy)]
pub(in crate::zone) enum SkillAction {
    Ranged,
    Special { area: bool, extra_delay: f64 },
    Heal { resume: State },
}

impl Zone {
    pub(in crate::zone) fn npc_skill_started(&mut self, id: EntityId, action: SkillAction) {
        if matches!(action, SkillAction::Heal { .. }) {
            transition(self, id, State::Healing, 0);
        }
    }

    pub(in crate::zone) fn npc_skill_finished(&mut self, id: EntityId, action: SkillAction, fired: bool) {
        let Some(npc) = self.npcs.entities.get_mut(&id).filter(|npc| npc.alive()) else {
            return;
        };
        let interval = npc.tactics.attack_ticks;
        match action {
            SkillAction::Ranged if npc.state == State::Fighting => {
                let (state, delay) = if fired {
                    (State::Fighting, interval)
                } else {
                    (State::Tracing, 0)
                };
                npc.transition(state, delay, self.tick);
            }
            SkillAction::Special { extra_delay, .. } if npc.state == State::Fighting => {
                let delay = interval.saturating_add(ticks(extra_delay, self.hz));
                npc.transition(State::Fighting, delay, self.tick);
            }
            SkillAction::Heal { resume } if npc.state == State::Healing || npc.state == resume => {
                npc.transition(resume, interval, self.tick);
            }
            _ => {}
        }
    }
}

/// One plain, immediate strike per tracing step (WLD-052). It is not a ranged action, so it lands
/// on an NPC target whatever `npc.ranged_vs_npc` says (WLD-071, Q-2371).
pub(super) async fn trace_strike(id: EntityId, target: EntityId, zone: &mut Zone) {
    if zone
        .npcs
        .entities
        .get(&id)
        .is_some_and(|npc| npc.tactics.attack_ticks != u64::MAX)
    {
        resolve_strike(id, target, STRIKE, zone).await;
    }
}

/// WLD-070 to WLD-073. The state machine has already checked target and reach.
pub(super) async fn act(id: EntityId, target: EntityId, outer_ranged: bool, zone: &mut Zone) {
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return;
    };
    let interval = npc.tactics.attack_ticks;
    if interval == u64::MAX {
        return;
    }
    let ranged = outer_ranged || npc.tactics.attack_style == AttackStyle::Ranged;
    if ranged && !ranged_target(target, zone) {
        transition(zone, id, State::Fighting, interval);
        return;
    }
    let silenced = zone.skill_active(id, StatusState::Silenced);
    let disarmed = zone.skill_active(id, StatusState::Disarmed);
    if ranged {
        if let Some(skill) = npc.tactics.cast_skill {
            zone.cast_npc(id, skill, target, SkillAction::Ranged).await;
            return;
        }
        let cast_ticks = npc.tactics.cast_ticks;
        let action = zone.simulation.npc.cast_action;
        transition(zone, id, State::Fighting, interval);
        if !silenced && !disarmed {
            cast(zone, id, target, cast_ticks, action, CastEffect::Ranged).await;
        }
        return;
    }

    // WLD-072 (Q-2382): `npc_action` chooses only against a player; an NPC target gets the plain
    // strike, with no rule call and no draw from the NPC rng. A `special_skill` template still
    // asks while silenced or disarmed, for a `usable_silenced` skill or a skill cast unarmed.
    let action = if zone.residents.contains_key(&target)
        && (npc.tactics.special_skill.is_some() || (!silenced && !disarmed))
    {
        melee_action(zone, id, target)
    } else {
        MeleeAction::Strike
    };
    match action {
        MeleeAction::LegacySpecial {
            number,
            area,
            extra_delay,
        } if !silenced && !disarmed => {
            let delay = ticks(extra_delay, zone.hz);
            transition(zone, id, State::Fighting, interval.saturating_add(delay));
            zone.end_statuses(id, StatusEnd::Cast);
            show_action(zone, id, number, (!area).then_some(target));
            let targets = if area {
                area_targets(zone, id)
            } else {
                vec![target]
            };
            let action = Action {
                kind: StrikeKind::Special,
                number: u32::from(number),
            };
            for target in targets {
                resolve_strike(id, target, action, zone).await;
            }
        }
        MeleeAction::Skill {
            skill,
            area,
            extra_delay,
        } if !silenced || zone.usable_silenced(skill) => {
            zone.cast_npc(id, skill, target, SkillAction::Special { area, extra_delay })
                .await;
        }
        // WLD-072 with SKS-058 (Q-2372): a special and a skill are casts, so a silenced NPC strikes
        // plainly instead, at the plain strike's delay; a disarmed one does not strike.
        MeleeAction::Strike | MeleeAction::LegacySpecial { .. } | MeleeAction::Skill { .. } => {
            transition(zone, id, State::Fighting, interval);
            if !disarmed {
                resolve_strike(id, target, STRIKE, zone).await;
            }
        }
    }
}

fn ranged_target(target: EntityId, zone: &Zone) -> bool {
    zone.simulation.npc.ranged_vs_npc || zone.residents.contains_key(&target)
}

enum MeleeAction {
    Strike,
    LegacySpecial {
        number: u16,
        area: bool,
        extra_delay: f64,
    },
    Skill {
        skill: u32,
        area: bool,
        extra_delay: f64,
    },
}

fn melee_action(zone: &Zone, id: EntityId, target: EntityId) -> MeleeAction {
    let (Some(npc), Some(target)) = (combat::view(zone, id), combat::view(zone, target)) else {
        return MeleeAction::Strike;
    };
    combat::rule(
        zone,
        M6Call::NpcAction {
            npc: &npc,
            target: &target,
        },
    )
    .and_then(decode_melee_action)
    .or_else(|| decode_melee_action(default_npc_action(&npc.value(), &zone.npcs.rng)))
    .unwrap_or(MeleeAction::Strike)
}

fn decode_melee_action(value: Value) -> Option<MeleeAction> {
    let Value::Record(fields) = value else { return None };
    let kind = fields.get("kind")?.as_str()?;
    if !check_npc_action_shape(
        kind,
        fields
            .iter()
            .filter(|(key, value)| *key != "kind" && **value != Value::Nil)
            .map(|(key, _)| key.as_str()),
    ) {
        return None;
    }
    if kind == "strike" {
        return Some(MeleeAction::Strike);
    }
    let area = fields.get("area")?.as_bool()?;
    let extra_delay = fields.get("extra_delay")?.as_real()?;
    Some(if kind == "skill" {
        MeleeAction::Skill {
            skill: u32::try_from(fields.get("skill")?.as_int()?).ok()?,
            area,
            extra_delay,
        }
    } else {
        MeleeAction::LegacySpecial {
            number: u16::try_from(fields.get("action")?.as_int()?).ok()?,
            area,
            extra_delay,
        }
    })
}

fn area_targets(zone: &Zone, id: EntityId) -> Vec<EntityId> {
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return Vec::new();
    };
    zone.residents
        .iter()
        .filter_map(|(&id, player)| {
            (search::player_candidate(npc, player, &zone.simulation.npc)
                && !zone.hidden_from(npc.id, id)
                && zone.simulation.npc.distance(npc.position, player.spawn.position)
                    <= f64::from(npc.tactics.attack_range))
            .then_some(id)
        })
        .collect()
}

/// WLD-074. Called before other timed standing or fighting actions.
pub(super) async fn start_heal(id: EntityId, zone: &mut Zone) -> bool {
    let Some(healer) = zone.npcs.entities.get(&id) else {
        return false;
    };
    let flags = healer.tactics.flags;
    if !flags.contains(NpcFlag::Healer)
        || flags.contains(NpcFlag::Object)
        || (healer.tactics.heal_skill.is_none() && zone.skill_active(id, StatusState::Silenced))
    {
        return false;
    }
    let settings = &zone.simulation.npc;
    let patient = zone
        .npcs
        .entities
        .values()
        .filter(|ally| {
            ally.nation == healer.nation
                && ally.alive()
                && f64::from(ally.vitals.hp) <= settings.heal_threshold * f64::from(ally.vitals.hp_max)
                && settings.distance(healer.position, ally.position) <= f64::from(healer.tactics.attack_range)
        })
        .min_by(|a, b| {
            let a_ratio = u64::from(a.vitals.hp) * u64::from(b.vitals.hp_max);
            let b_ratio = u64::from(b.vitals.hp) * u64::from(a.vitals.hp_max);
            a_ratio.cmp(&b_ratio).then_with(|| a.id.cmp(&b.id))
        });
    let Some(patient) = patient else {
        return false;
    };
    let target = patient.id;
    let resume = healer.state;
    if let Some(skill) = healer.tactics.heal_skill {
        zone.cast_npc(id, skill, target, SkillAction::Heal { resume })
            .await;
        return true;
    }
    let cast_ticks = healer.tactics.cast_ticks;
    let action = settings.heal_action;
    transition(zone, id, State::Healing, cast_ticks);
    cast(zone, id, target, cast_ticks, action, CastEffect::Heal { resume }).await;
    true
}

fn show_action(zone: &Zone, id: EntityId, action: u16, target: Option<EntityId>) {
    zone.send_entity_update(
        id,
        &zone.neighbours(id),
        &ServerMessage::EntityAction(EntityAction { id, action, target }),
    );
}

async fn cast(
    zone: &mut Zone,
    id: EntityId,
    target: EntityId,
    cast_ticks: u64,
    action: u16,
    effect: CastEffect,
) {
    let pending = Cast {
        target,
        ready_at: zone.tick.saturating_add(cast_ticks),
        effect,
    };
    show_action(zone, id, action, Some(target));
    if let Some(npc) = zone.npcs.entities.get_mut(&id) {
        npc.cast = Some(pending);
    }
    if cast_ticks == 0 {
        finish_cast(id, zone).await;
    }
}

pub(super) async fn finish_cast(id: EntityId, zone: &mut Zone) {
    let Some(cast) = zone.npcs.entities.get_mut(&id).and_then(|npc| npc.cast.take()) else {
        return;
    };
    let Some(npc) = zone.npcs.entities.get(&id) else {
        return;
    };
    match cast.effect {
        CastEffect::Ranged => {
            let Some(target) = npc.target.filter(|target| target.id == cast.target) else {
                return;
            };
            if search::lost(npc, target, zone) {
                give_up(id, zone);
                return;
            }
            let Some(victim) = zone.entity_ref(target.id) else {
                return;
            };
            match navigation::reach(npc, victim.position(), &zone.simulation.npc) {
                ReachResult::InReach | ReachResult::InRange => {
                    zone.end_statuses(id, StatusEnd::Cast);
                    resolve_strike(
                        id,
                        target.id,
                        Action {
                            kind: StrikeKind::Ranged,
                            number: u32::from(zone.simulation.npc.cast_action),
                        },
                        zone,
                    )
                    .await;
                }
                ReachResult::GiveUp => give_up(id, zone),
                ReachResult::OutsideRange => {}
            }
        }
        CastEffect::Heal { resume } => {
            let interval = npc.tactics.attack_ticks;
            zone.end_statuses(id, StatusEnd::Cast);
            zone.end_statuses(id, StatusEnd::Attack);
            heal(zone, id, cast.target);
            transition(zone, id, resume, interval);
        }
    }
}

fn heal(zone: &mut Zone, id: EntityId, target: EntityId) {
    let Some(patient) = zone.npcs.entities.get(&target).filter(|npc| npc.alive()) else {
        return;
    };
    let mut vitals = patient.vitals;
    let (Some(healer), Some(target_view)) = (combat::view(zone, id), combat::view(zone, target)) else {
        return;
    };
    let Some(hp) = combat::rule(
        zone,
        M6Call::NpcHeal {
            healer: &healer,
            target: &target_view,
        },
    )
    .and_then(|value| value.as_int())
    .and_then(|hp| u32::try_from(hp).ok()) else {
        return;
    };
    let before = vitals.hp_percent();
    vitals.gain(hp, 0);
    if let Some(patient) = zone.npcs.entities.get_mut(&target) {
        patient.vitals = vitals;
        let position = patient.position;
        if before != vitals.hp_percent() {
            zone.publish_state_at(target, position);
        }
    }
}
