use cs_proto::{EntityAction, EntityDespawnReason, EntityId, EntityMove, MoveMode, SkillInterruptedReason};
use cs_storage::CharId;

use super::{Npc, Origin, State, Zone, ZoneError, behaviour, combat, death, fight, navigation::xz};
use crate::zone::kills::KillCause;
use crate::zone::replay::{Adopted, NpcAction, Spawn};

impl Zone {
    /// The zone's live spawn of `template` that the test hooks report: the living NPC with the
    /// lowest entity id among those placed by the zone's spawn table.
    pub(in crate::zone) fn live_zone_spawn(&self, template: u32) -> Option<EntityId> {
        self.npcs
            .entities
            .values()
            .find(|npc| npc.template == template && npc.spawn_index.is_some() && npc.alive())
            .map(|npc| npc.id)
    }

    /// Q-1731: holds the zone's live spawn of `template` for the replay, as a held replay spawn.
    /// A pending pursuit, course and cast end, so the NPC stands where it is. Adopting an NPC
    /// that is already held changes nothing.
    ///
    /// Q-1749: with `npc_type`, the NPC also takes that type (as a typed replay spawn does) until
    /// it respawns; when that changes its effective type, the players who see it get its
    /// `EntitySpawn` again, which replaces it in place (ENT-014). Any type is taken: one no
    /// template carries keeps the NPC's own routing columns (Q-1751).
    pub(in crate::zone) fn adopt_replay_npc(
        &mut self,
        template: u32,
        npc_type: Option<u8>,
    ) -> Result<Adopted, ZoneError> {
        let id = self.live_zone_spawn(template).ok_or(ZoneError::ReplayEntity)?;
        let template_type = self
            .simulation
            .data
            .npc(template)
            .ok_or(ZoneError::NpcTemplate)?
            .template
            .r#type;
        let tick = self.tick;
        let npc = self.npcs.entities.get_mut(&id).ok_or(ZoneError::ReplayEntity)?;
        let retyped = npc_type.is_some_and(|npc_type| npc.assign_type(Some(npc_type), template_type));
        let newly_held = npc.replay_held != Some(true);
        if newly_held {
            npc.replay_held = Some(true);
            npc.target = None;
            npc.motion.course = None;
            if matches!(
                npc.state,
                State::Moving | State::Attacking | State::Tracing | State::Fighting
            ) {
                npc.transition(State::Standing, npc.idle_ticks, tick);
            }
        }
        let adopted = (id, npc.position, npc.heading);
        if newly_held {
            self.interrupt_main(id, SkillInterruptedReason::Cancelled);
        }
        if retyped {
            self.respawn_for_viewers(id);
        }
        Ok(adopted)
    }

    pub(in crate::zone) fn spawn_replay_npc(&mut self, spawn: Spawn) -> Result<EntityId, ZoneError> {
        if !spawn.heading.is_finite()
            || !spawn.position.into_iter().all(f32::is_finite)
            || !self.map.contains(spawn.position)
        {
            return Err(ZoneError::Placement);
        }
        let definition = self
            .simulation
            .data
            .npc(spawn.template)
            .ok_or(ZoneError::NpcTemplate)?;
        let id = self
            .population
            .allocate_npcs(1)
            .and_then(|mut ids| ids.next())
            .ok_or(ZoneError::EntityIds)?;
        let mut npc = Npc::new(
            id,
            definition,
            Origin {
                npc_type: spawn.npc_type,
                ..Origin::default()
            },
            spawn.position,
            spawn.heading,
            self.tick,
            self.hz,
            self.simulation.npc.melee_reach,
        );
        npc.replay_held = Some(spawn.hold);
        self.insert_npc(npc);
        Ok(id)
    }

    pub(in crate::zone) async fn replay_npc(
        &mut self,
        entity: EntityId,
        action: NpcAction,
    ) -> Result<(), ZoneError> {
        if let NpcAction::Kill(killer) = action {
            return self.kill_replay_npc(entity, killer).await;
        }
        if matches!(action, NpcAction::Despawn) {
            return self.despawn_replay_npc(entity);
        }
        let release = matches!(action, NpcAction::Release);
        let npc = self
            .npcs
            .entities
            .get_mut(&entity)
            .filter(|npc| (npc.alive() || release && npc.replay_corpse) && npc.replay_held.is_some())
            .ok_or(ZoneError::ReplayEntity)?;
        match action {
            // A held corpse's death timers resume: it goes at its normal corpse time, at once if
            // that has passed.
            NpcAction::Release => npc.replay_held = Some(false),
            NpcAction::Kill(_) | NpcAction::Despawn => {}
            // Q-1819: set after the assigned type's routing; `Zone::replay_feature` applies it.
            NpcAction::Feature(feature) => npc.replay_feature = Some(feature),
            // Q-1940: as the feature; `Zone::replay_service` applies it.
            NpcAction::Service(service) => npc.replay_service = Some(service),
            NpcAction::Loot(loot) => npc.replay_loot = loot,
            NpcAction::HpFraction(fraction) => {
                if !(0.0..=1.0).contains(&fraction) {
                    return Err(ZoneError::Placement);
                }
                // As the client rounds a placed player's bars (Q-1906), and alive at 1 or more.
                let mut vitals = npc.vitals;
                let hp = (f64::from(vitals.hp_max) * fraction + 1e-9).floor() as u32;
                vitals.hp = hp.clamp(1, vitals.hp_max.max(1));
                super::combat::set_npc_vitals(self, entity, vitals);
            }
            NpcAction::Move { to, speed, mode } => {
                if !to.into_iter().all(f32::is_finite) || !self.map.contains(to) {
                    return Err(ZoneError::Placement);
                }
                if speed.is_some_and(|speed| !(0.0..=100.0).contains(&speed)) {
                    return Err(ZoneError::ReplaySpeed);
                }
                let heading = if xz(npc.position) == xz(to) {
                    npc.heading
                } else {
                    behaviour::move_heading(npc.position, to)
                };
                behaviour::apply_motion(
                    self,
                    EntityMove {
                        id: entity,
                        tick: self.tick as u32,
                        position: to,
                        heading,
                        mode,
                        speed,
                    },
                );
            }
            NpcAction::Turn(heading) => {
                if !heading.is_finite() {
                    return Err(ZoneError::Placement);
                }
                let position = npc.position;
                behaviour::apply_motion(
                    self,
                    EntityMove {
                        id: entity,
                        tick: self.tick as u32,
                        position,
                        heading,
                        mode: MoveMode::Stop,
                        speed: None,
                    },
                );
            }
            NpcAction::Emote(action) => self.broadcast_entity_action(EntityAction {
                id: entity,
                action,
                target: None,
            }),
            NpcAction::Attack(target) => {
                if target == entity || !self.replay_entity_alive(target) {
                    return Err(ZoneError::ReplayEntity);
                }
                combat::resolve_strike(entity, target, fight::STRIKE, self).await;
            }
            NpcAction::Blow { target, hp } => {
                if target == entity || !self.replay_entity_alive(target) {
                    return Err(ZoneError::ReplayEntity);
                }
                combat::resolve_fixed_strike(entity, target, hp, self).await;
            }
        }
        Ok(())
    }

    /// Q-2645 (REF-020A `clear_spawns`): removes every NPC that the zone's spawn table placed from
    /// the spawn rows `rows` (indexes into the zone server file's spawn list), alive or dead, with
    /// no death, reward, corpse or respawn, so those rows create nothing more for the capture.
    /// Viewers get each one's despawn as one that left. Returns how many were removed.
    pub(in crate::zone) fn clear_replay_spawns(&mut self, rows: &[usize]) -> usize {
        let ids: Vec<EntityId> = self
            .npcs
            .entities
            .values()
            .filter(|npc| npc.spawn_index.is_some_and(|row| rows.contains(&row)))
            .map(|npc| npc.id)
            .collect();
        for &id in &ids {
            self.npcs.deaths.remove(&id);
            self.despawn_companion_npc(id, EntityDespawnReason::Left);
        }
        ids.len()
    }

    /// Q-2343 (REF-020A `despawn`): a live replay spawn (not an adopted zone spawn) leaves the world without dying:
    /// its viewers get its despawn as one that left, and there is no death, reward, corpse or respawn.
    fn despawn_replay_npc(&mut self, entity: EntityId) -> Result<(), ZoneError> {
        self.npcs
            .entities
            .get(&entity)
            .filter(|npc| npc.alive() && npc.replay_held.is_some() && npc.spawn_index.is_none())
            .ok_or(ZoneError::ReplayEntity)?;
        self.despawn_companion_npc(entity, EntityDespawnReason::Left);
        Ok(())
    }

    /// REF-020A: kills a live NPC through the zone's death path, as if `killer` (a living resident
    /// of this zone) dealt the last hit for its remaining hit points. A held NPC keeps its corpse,
    /// and its respawn waits, until it is released.
    async fn kill_replay_npc(&mut self, entity: EntityId, killer: Option<CharId>) -> Result<(), ZoneError> {
        let npc = self
            .npcs
            .entities
            .get(&entity)
            .filter(|npc| npc.alive())
            .ok_or(ZoneError::ReplayEntity)?;
        let (held, remaining) = (npc.replay_held == Some(true), npc.vitals.hp);
        let killer = match killer {
            Some(character) => {
                let player = self.resident_in_zone(character).ok_or(ZoneError::Missing)?;
                if !self.replay_entity_alive(player.spawn.id) {
                    return Err(ZoneError::ReplayEntity);
                }
                Some((character, player.spawn.id))
            }
            None => None,
        };
        let cause = if let Some((character, _)) = killer {
            let limit = self.simulation.combat.damage_list_size;
            if let Some(npc) = self.npcs.entities.get_mut(&entity) {
                npc.record_damage(Some(character), remaining, limit);
            }
            self.record_last_striker(entity, Some(character), remaining);
            KillCause::Strike
        } else {
            KillCause::Other
        };
        death::kill(entity, killer.map(|(_, id)| id), cause, self).await;
        if held && let Some(npc) = self.npcs.entities.get_mut(&entity) {
            npc.replay_corpse = true;
        }
        Ok(())
    }
}
