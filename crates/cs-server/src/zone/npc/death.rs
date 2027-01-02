use cs_formats::zone_server::{RespawnMode, SpawnPlacement};
use cs_proto::{
    Death, EntityDespawnReason, EntityId, LootCloseReason, Role, ServerMessage,
    entity_state_bits::{DEAD, PROTECTED, SITTING},
};
use cs_script::{MAX_SAFE_INTEGER, Value};
use cs_storage::CharId;
use tracing::warn;

use super::{Motion, State, Zone, combat, placement, ticks};
use crate::zone::ground::DeathSnapshot;
use crate::zone::kills::{KillCause, KillEvent, Victim};
use crate::zone::rules::{DeathCause, ExperienceInput, M6Call};
use crate::zone::skills::statuses::EffectSource;

pub(super) struct NpcDeath {
    corpse_until: Option<u64>,
    respawn: Option<RespawnTimer>,
}

pub(super) struct WaveDeath {
    killer: Option<EntityId>,
    event: KillEvent,
}

struct RespawnTimer {
    due: u64,
    delay: u64,
    mode: RespawnMode,
}

impl NpcDeath {
    pub(super) fn hidden(&self) -> bool {
        self.corpse_until.is_none()
    }
}

pub(super) fn tick(ctx: &mut Zone) {
    let due: Vec<_> = ctx
        .npcs
        .deaths
        .iter()
        .filter_map(|(&id, death)| {
            ((death.corpse_until.is_some_and(|due| ctx.tick >= due)
                || death.respawn.as_ref().is_some_and(|timer| ctx.tick >= timer.due))
                && !ctx
                    .npcs
                    .entities
                    .get(&id)
                    .is_some_and(super::Npc::death_timers_held))
            .then_some(id)
        })
        .collect();
    for id in due {
        let Some(mut death) = ctx.npcs.deaths.remove(&id) else {
            continue;
        };
        let Some(npc) = ctx.npcs.entities.get(&id) else {
            continue;
        };
        let respawning = death
            .respawn
            .as_ref()
            .is_some_and(|timer| ctx.tick >= timer.due && timer.mode == RespawnMode::Always);
        if death
            .corpse_until
            .is_some_and(|due| ctx.tick >= due || respawning)
        {
            death.corpse_until = None;
            ctx.remove_interest(id, npc.position, false, EntityDespawnReason::Died);
            ctx.remove_corpse_loot(id);
        }
        if respawning {
            respawn(id, ctx);
        } else if death.hidden() && death.respawn.is_none() {
            ctx.npcs.entities.remove(&id);
        } else {
            if let Some(timer) = &mut death.respawn
                && ctx.tick >= timer.due
            {
                timer.due = ctx.tick.saturating_add(timer.delay.max(1));
            }
            ctx.npcs.deaths.insert(id, death);
        }
    }
}

fn respawn(id: EntityId, ctx: &mut Zone) {
    let Some(npc) = ctx.npcs.entities.get_mut(&id) else {
        return;
    };
    let data = &ctx.simulation.data;
    let Some(spawn) = npc
        .spawn_index
        .and_then(|index| data.spawn(ctx.map.server.id, index))
    else {
        return;
    };
    let position = match spawn.spawn.placement {
        SpawnPlacement::First => npc.first_position,
        SpawnPlacement::Random => placement::position(
            &ctx.map,
            data,
            &ctx.simulation.npc,
            spawn,
            Some(npc.position),
            &ctx.npcs.rng,
        ),
    };
    if let Some(nation) = spawn.spawn.objective.and_then(|link| {
        ctx.simulation
            .wars
            .monument_nation(ctx.world, ctx.map.server.id, link)
    }) {
        npc.nation = nation;
    }
    npc.position = position;
    npc.home = position;
    npc.heading = placement::heading(spawn.spawn.heading, &ctx.npcs.rng);
    npc.clear_damage();
    npc.vitals.hp = npc.vitals.hp_max;
    npc.vitals.mp = npc.vitals.mp_max;
    npc.target = None;
    npc.motion = Motion::default();
    npc.tactics.movement = spawn.spawn.movement;
    npc.last_combat = None;
    npc.last_broadcast = None;
    npc.transition(State::Standing, npc.idle_ticks, ctx.tick);
    // Q-1749: it comes back with its spawn's own type, ending a typed adoption's.
    npc.assign_type(spawn.npc_type(), spawn.npc.template.r#type);
    // Q-1731: a zone spawn the replay adopted comes back as the zone's own, autonomous NPC.
    #[cfg(feature = "test-hooks")]
    {
        npc.replay_held = None;
        npc.replay_corpse = false;
        // Q-1819: and with its spawn's own routing feature.
        npc.replay_feature = None;
        // Q-1940: and its own service.
        npc.replay_service = None;
        npc.replay_loot = crate::server::ReplayLoot::Table;
    }
    // SKS-084: statuses that outlived the death (no `death` in `ends_on`) end at the respawn.
    let refresh_statuses = !npc.skill_timers.is_empty();
    npc.skill_timers.clear_statuses();
    ctx.initialize_switch_copy(id);
    if refresh_statuses {
        ctx.refresh_npc_statuses(id);
    }
    ctx.add_interest(id, position);
}

/// Establish the dead state before allowing the zone to handle another request or strike.
pub(in crate::zone) async fn kill(
    victim: EntityId,
    killer: Option<EntityId>,
    cause: KillCause,
    ctx: &mut Zone,
) {
    kill_with_source(victim, killer, cause, None, ctx).await;
}

pub(in crate::zone) async fn kill_from_effect(
    victim: EntityId,
    source: &EffectSource,
    cause: KillCause,
    ctx: &mut Zone,
) {
    let killer = source.entity.or_else(|| source.present(ctx));
    kill_with_source(victim, killer, cause, Some(source), ctx).await;
}

async fn kill_with_source(
    victim: EntityId,
    killer: Option<EntityId>,
    cause: KillCause,
    source: Option<&EffectSource>,
    ctx: &mut Zone,
) {
    let player_needs_vitals = if let Some(player) = ctx.residents.get_mut(&victim) {
        if player.spawn.state & DEAD != 0 {
            return;
        }
        let needs_vitals = player.character.state.hp != 0;
        player.character.state.hp = 0;
        player.spawn.hp_pct = 0;
        player.spawn.state = (player.spawn.state | DEAD) & !(SITTING | PROTECTED);
        player.protected_until = None;
        player.targeting.died();
        for bundle in std::mem::take(&mut player.open_loot) {
            player.close_loot(bundle, LootCloseReason::NotAllowed);
        }
        player.pending_move = None;
        player.inbox.discard();
        player.movement.place(ctx.tick, ctx.tick_at);
        player
            .combat
            .send_if_modified(|state| std::mem::replace(&mut state.active, false));
        Some(needs_vitals)
    } else if let Some(npc) = ctx.npcs.entities.get_mut(&victim) {
        if npc.state == State::Dead {
            return;
        }
        npc.transition(State::Dead, 0, ctx.tick);
        npc.vitals.hp = 0;
        npc.target = None;
        // GM-002 (Q-1779, Q-1791): a hold and a weaken end when the NPC dies.
        npc.held = false;
        npc.damage_percent = 100;
        npc.motion = Motion::default();
        ctx.npcs.pending_moves.remove(&victim);
        None
    } else {
        return;
    };
    if ctx.companion_owner(victim).is_some() {
        ctx.interrupt_all_casts(victim, cs_proto::SkillInterruptedReason::Died);
        ctx.cast_target_gone(victim, true);
        ctx.lose_npc_target(victim);
        let message = ServerMessage::Death(Death { id: victim, killer });
        ctx.send_entity_update(victim, &ctx.neighbours(victim), &message);
        ctx.companion_died(victim).await;
        return;
    }
    let present_killer = source.map_or(killer, |source| source.present(ctx));
    let Some(mut event) = ctx.capture_kill(victim, present_killer, cause) else {
        return;
    };
    if present_killer.is_none()
        && let Some(character) = event.last_striker
        && let Some(source) = source.filter(|source| source.character == Some(character))
    {
        event.striker_view = match &source.view {
            Some(view) => Some(view.clone()),
            None => ctx.stored_striker_view(character).await,
        };
    }
    if let Some(npc) = ctx.npcs.entities.get_mut(&victim)
        && let Some(war) = npc.wave
    {
        npc.wave_death = Some(Box::new(WaveDeath { killer, event }));
        ctx.simulation
            .wars
            .queue_wave_removal(ctx.world, war, ctx.map.server.id, victim);
        return;
    }
    finish_death(
        victim,
        killer,
        event,
        player_needs_vitals.map(|vitals| (vitals, source)),
        ctx,
    )
    .await;
}

pub(super) async fn finish_wave_death(victim: EntityId, ctx: &mut Zone) -> bool {
    if let Some(npc) = ctx.npcs.entities.get_mut(&victim)
        && let Some(death) = npc.wave_death.take()
    {
        npc.wave = None;
        let WaveDeath { killer, event } = *death;
        finish_death(victim, killer, event, None, ctx).await;
        return true;
    }
    false
}

async fn finish_death(
    victim: EntityId,
    killer: Option<EntityId>,
    mut event: KillEvent,
    player: Option<(bool, Option<&EffectSource>)>,
    ctx: &mut Zone,
) {
    if let Victim::Player { character, .. } = event.victim {
        event.duel = ctx.simulation.wars.duel_death(ctx.world, event.zone, character);
    }
    ctx.interrupt_all_casts(victim, cs_proto::SkillInterruptedReason::Died);
    ctx.end_statuses(victim, crate::data::skills::StatusEnd::Death);
    ctx.cast_target_gone(victim, true);
    if player.is_some() {
        ctx.leave_room(victim);
        ctx.cancel_trade(victim, cs_proto::TradeReason::Left);
    }
    let attackers: Vec<_> = ctx
        .residents
        .iter()
        .filter(|(_, player)| player.targeting.attack_target() == Some(victim))
        .map(|(&id, _)| id)
        .collect();
    for id in attackers {
        super::combat::end_attack(ctx, id, false);
    }
    ctx.lose_npc_target(victim);
    ctx.mark_pending_fortune_dead(victim);
    let message = ServerMessage::Death(Death { id: victim, killer });
    ctx.note_room_death(victim);
    if let Some(player) = ctx.residents.get_mut(&victim) {
        player.output.send(Role::World, message.clone());
        player.end_item_extras_on_death();
        player.close_mall(Some(cs_proto::ItemCode::Dead));
        player.close_npc_window(Some(cs_proto::ItemCode::Dead));
        player.close_on_death();
    }
    ctx.send_entity_update(victim, &ctx.neighbours(victim), &message);
    ctx.close_stall(victim);
    ctx.publish_state_at(victim, event.position);
    if let Some((needs_vitals, source)) = player {
        let penalty_cause = match event.cause {
            KillCause::Strike => DeathCause::Strike,
            KillCause::Skill { .. } | KillCause::OverTime { .. } => DeathCause::Skill,
            KillCause::Gm | KillCause::Other => DeathCause::Other,
        };
        ctx.dismiss_owner_companions(victim, cs_proto::CompanionGoneReason::OwnerDied)
            .await;
        if !event.duel {
            ctx.apply_death_penalty(victim, killer, penalty_cause, source, needs_vitals);
        }
    } else {
        if let Some(snapshot) = death_snapshot(victim, ctx) {
            if snapshot.experience.total_damage != 0 {
                award_experience(victim, &snapshot, ctx).await;
                ctx.drop_npc_loot(victim, &snapshot);
            } else if ctx.replay_loot(victim).1 {
                // Q-2054: a replay chest drops at its death, whoever (if anyone) dealt it.
                ctx.drop_npc_loot(victim, &snapshot);
            }
            event.experience_input = Some(snapshot.experience);
        }
        schedule_respawn(victim, ctx);
    }
    ctx.publish_kill(event);
}

fn schedule_respawn(victim: EntityId, ctx: &mut Zone) {
    let Some(npc) = ctx.npcs.entities.get(&victim) else {
        return;
    };
    let settings = &ctx.simulation.npc;
    let respawn = npc
        .spawn_index
        .and_then(|index| ctx.simulation.data.spawn(ctx.map.server.id, index))
        .filter(|row| row.spawn.respawn_mode != RespawnMode::Never)
        .map(|row| {
            let seconds = row.spawn.respawn;
            let delay = if seconds < settings.respawn_min as f32 {
                ticks(settings.respawn_substitute, ctx.hz)
            } else {
                // Spawn files store seconds as f32. Multiply at the file's precision.
                (seconds * f32::from(ctx.hz)).ceil() as u64
            };
            RespawnTimer {
                due: ctx.tick.saturating_add(delay),
                delay,
                mode: row.spawn.respawn_mode,
            }
        });
    let corpse_until =
        (settings.corpse_time > 0.0).then(|| ctx.tick.saturating_add(ticks(settings.corpse_time, ctx.hz)));
    if corpse_until.is_none() {
        ctx.unindex(victim, npc.position);
        // WLD-090 with corpse time 0: no server corpse, so its bundle is not removed with it (ISV-051, Q-969).
        ctx.detach_corpse_loot(victim);
    }
    if corpse_until.is_none() && respawn.is_none() {
        ctx.npcs.entities.remove(&victim);
    } else {
        ctx.npcs.deaths.insert(
            victim,
            NpcDeath {
                corpse_until,
                respawn,
            },
        );
    }
}

fn death_snapshot(victim: EntityId, ctx: &Zone) -> Option<DeathSnapshot> {
    let npc = ctx.npcs.entities.get(&victim)?;
    if npc.total_damage > MAX_SAFE_INTEGER as u64 {
        warn!(victim, "NPC total damage exceeds the death rule integer range");
        return None;
    }
    let victim_view = combat::view(ctx, victim)?;
    let mut parties = Vec::new();
    let mut snapshots = ctx
        .simulation
        .parties(ctx.world)
        .map(|parties| parties.party_snapshots(npc.damage_order.iter().copied()))
        .unwrap_or_default();
    let damage_list = npc
        .damage_order
        .iter()
        .filter_map(|&character| {
            let damage = *npc.damage.get(&character)?;
            let resident = ctx.resident_in_zone(character);
            let player = resident
                .and_then(|player| combat::view(ctx, player.spawn.id))
                .map_or(Value::Nil, |view| view.value());
            let distance = resident.map_or(Value::Nil, |player| {
                Value::Real(ctx.simulation.npc.distance(npc.position, player.spawn.position))
            });
            let party = snapshots.remove(&character).map_or(Value::Nil, |party| {
                let id = party.id;
                if !parties
                    .iter()
                    .any(|seen: &crate::zone::ground::Party| seen.id == id)
                {
                    parties.push(crate::zone::ground::Party::from(party));
                }
                Value::Int(id.into())
            });
            Some(Value::record([
                ("id", Value::Str(character.to_string())),
                ("player", player),
                ("damage", Value::Int(damage as i64)),
                ("distance", distance),
                ("party", party),
            ]))
        })
        .collect();
    let party_views = parties
        .iter()
        .map(|party| party.death_view(ctx, npc.position))
        .collect();
    Some(DeathSnapshot {
        experience: ExperienceInput {
            victim: victim_view,
            total_damage: npc.total_damage as i64,
            damage_list: Value::List(damage_list),
            parties: Value::List(party_views),
        },
        parties,
    })
}

async fn award_experience(victim: EntityId, snapshot: &DeathSnapshot, ctx: &mut Zone) {
    let Some(Value::List(awards)) = combat::rule(ctx, M6Call::Experience(&snapshot.experience)) else {
        return;
    };
    let Some(npc) = ctx.npcs.entities.get(&victim) else {
        return;
    };
    let listed = &npc.damage;
    let mut eligible = Vec::new();
    for award in awards {
        let Some(character) = award
            .field("player")
            .and_then(|value| value.as_str()?.parse::<u64>().ok())
            .map(CharId)
        else {
            continue;
        };
        if !listed.contains_key(&character) && !snapshot.parties.iter().any(|party| party.contains(character))
        {
            warn!(victim, %character, "experience rule awarded a character outside the damage list");
            continue;
        }
        let Some(amount) = award
            .field("amount")
            .and_then(|value| u64::try_from(value.as_int()?).ok())
        else {
            continue;
        };
        let bonus = award
            .field("bonus")
            .and_then(|value| u16::try_from(value.as_int()?).ok())
            .unwrap_or_default();
        eligible.push((character, amount, bonus));
    }
    for (character, amount, bonus) in eligible {
        if let Some(player) = ctx.resident_in_zone(character) {
            let id = player.spawn.id;
            ctx.gain_experience(id, amount, bonus);
            ctx.gain_familiar_experience(id, amount).await;
        }
    }
}
