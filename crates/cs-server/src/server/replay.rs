use cs_proto::{EntityId, ServerMessage};
use cs_storage::{CharId, WorldId, ZoneId};

use super::Server;
use crate::zone::{
    Placement, ZoneError, ZoneHandle,
    replay::{CharacterAction, NpcAction, Spawn},
};

/// A capture replay command could not be applied.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct ReplayHookError(#[from] ZoneError);

impl Server {
    /// Spawns an NPC at an exact position in metres and heading in radians, without respawn.
    /// A held NPC is still a combat target and can be driven by the NPC remotes.
    pub async fn spawn_npc_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        template: u32,
        position: [f32; 3],
        heading: f32,
        hold: bool,
    ) -> Result<EntityId, ReplayHookError> {
        Ok(self
            .replay_zone(world, zone)?
            .replay_spawn(Spawn {
                template,
                position,
                heading,
                hold,
            })
            .await?)
    }

    /// Enables autonomous behavior on a surviving replay NPC.
    pub async fn release_npc_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        entity: EntityId,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, entity, NpcAction::Release).await
    }

    /// Kills a resident character, with optional credit to a live entity in their zone.
    pub async fn kill_character_for_test(
        &self,
        character: CharId,
        killer: Option<EntityId>,
    ) -> Result<(), ReplayHookError> {
        self.replay_character(character, CharacterAction::Kill(killer))
            .await
    }

    /// Applies a signed experience change using the zone's level rules.
    pub async fn add_experience_for_test(
        &self,
        character: CharId,
        delta: i64,
    ) -> Result<(), ReplayHookError> {
        self.replay_character(character, CharacterAction::Experience(delta))
            .await
    }

    /// Teleports a resident character in their world using metres and radians.
    /// A change of zone still requires the client to send ZoneReady.
    pub async fn place_character_for_test(
        &self,
        character: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    ) -> Result<(), ReplayHookError> {
        self.replay_character(
            character,
            CharacterAction::Place(Placement {
                zone,
                position,
                heading,
            }),
        )
        .await
    }

    /// Queues a server message on the resident character's session.
    pub async fn send_to_character_for_test(&self, character: CharId, message: ServerMessage) -> bool {
        self.replay_character(character, CharacterAction::Send(Box::new(message)))
            .await
            .is_ok()
    }

    /// Moves a replay NPC to an exact position with the run mode and an optional speed in m/s.
    pub async fn npc_move_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        entity: EntityId,
        to: [f32; 3],
        speed: Option<f32>,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, entity, NpcAction::Move { to, speed })
            .await
    }

    /// Turns a replay NPC in place to a heading in radians.
    pub async fn npc_turn_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        entity: EntityId,
        heading: f32,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, entity, NpcAction::Turn(heading))
            .await
    }

    /// Broadcasts an action for a replay NPC to its viewers.
    pub async fn npc_action_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        entity: EntityId,
        action: u16,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, entity, NpcAction::Emote(action))
            .await
    }

    /// Attempts one immediate strike from a replay NPC against the given local entity.
    pub async fn npc_attack_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        entity: EntityId,
        target: EntityId,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, entity, NpcAction::Attack(target))
            .await
    }

    fn replay_zone(&self, world: WorldId, zone: ZoneId) -> Result<ZoneHandle, ZoneError> {
        self.simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
            .ok_or(ZoneError::Closed)
    }

    async fn replay_npc(
        &self,
        world: WorldId,
        zone: ZoneId,
        entity: EntityId,
        action: NpcAction,
    ) -> Result<(), ReplayHookError> {
        Ok(self.replay_zone(world, zone)?.replay_npc(entity, action).await?)
    }

    async fn replay_character(
        &self,
        character: CharId,
        action: CharacterAction,
    ) -> Result<(), ReplayHookError> {
        let zone = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.replay_character_zone(character))
            .ok_or(ZoneError::Missing)?;
        Ok(zone.replay_character(character, action).await?)
    }
}

impl Server {
    /// Sets the resident as its nation's ruler with the configured title and the given report flag.
    pub async fn set_king_for_test(
        &self,
        world: WorldId,
        character: CharId,
        reported: bool,
    ) -> Result<(), ReplayHookError> {
        let simulation = self.simulation.as_ref().ok_or(ZoneError::Closed)?;
        Ok(simulation
            .wars
            .set_replay_king(simulation, world, character, reported)
            .await?)
    }

    /// Appoints a resident chief in the first open war that includes its nation.
    pub async fn set_command_rank_for_test(
        &self,
        world: WorldId,
        character: CharId,
    ) -> Result<(), ReplayHookError> {
        let simulation = self.simulation.as_ref().ok_or(ZoneError::Closed)?;
        Ok(simulation
            .wars
            .set_replay_commander(simulation, world, character)
            .await?)
    }
}
