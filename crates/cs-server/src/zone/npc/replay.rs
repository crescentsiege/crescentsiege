use cs_proto::{EntityAction, EntityId, EntityMove, MoveMode};

use super::{Npc, Origin, Zone, ZoneError, behaviour, combat, fight, navigation::xz};
use crate::zone::replay::{NpcAction, Spawn};

impl Zone {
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
            .allocate_entities(1)
            .and_then(|mut ids| ids.next())
            .ok_or(ZoneError::EntityIds)?;
        let mut npc = Npc::new(
            id,
            definition,
            Origin::default(),
            spawn.position,
            spawn.heading,
            self.tick,
            self.hz,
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
        let npc = self
            .npcs
            .entities
            .get_mut(&entity)
            .filter(|npc| npc.alive() && npc.replay_held.is_some())
            .ok_or(ZoneError::ReplayEntity)?;
        match action {
            NpcAction::Release => npc.replay_held = Some(false),
            NpcAction::Move { to, speed } => {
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
                        mode: MoveMode::Run,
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
        }
        Ok(())
    }
}
