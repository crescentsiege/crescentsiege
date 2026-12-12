use cs_proto::{EntityId, ServerMessage};
use cs_storage::{CharId, WorldId, ZoneId};

use super::Server;
use crate::zone::{
    Placement, ZoneError, ZoneHandle,
    replay::{CharacterAction, NpcAction, Spawn},
};

/// A capture replay command could not be applied. [`ReplayHookError::kind`] says why.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct ReplayHookError(#[from] ZoneError);

/// Why a capture replay command could not be applied (REF-020A).
///
/// Each zone error maps to one kind; the quoted text is the error's `Display`:
///
/// - `NoEntity`: "no live entity for this replay command in the zone" (an NPC remote on a dead,
///   unknown or non-replay entity, a kill of a dead or unknown NPC, a dead or unknown strike
///   target or killer, a dead character, or no live zone spawn of the template to adopt) and "the
///   character is not in this zone" (the character, or an NPC kill's killer, has no resident
///   session or zone);
/// - `ZoneUnavailable`: "the zone task has stopped" (an unknown world or zone, a zone that has
///   closed, or a server without a running simulation);
/// - `Refused`: "invalid or unavailable placement destination", "invalid replay NPC movement
///   speed", "unknown NPC template", "an item transfer is pending", "the world is full", "the
///   character is already in this zone", "war entry refused", "castle entry fee could not be
///   paid", "invalid speed factor", and the GM command refusals;
/// - `Other`: "the session could not queue the zone entry", "could not save the familiar", "the
///   world has exhausted its entity ids", "could not derive stats for that level" and "could
///   not load zone rule host".
///
/// New kinds may be added, so match with a wildcard arm.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReplayHookErrorKind {
    /// No live entity, resident character or zone spawn for the command.
    NoEntity,
    /// The world or zone is unknown, or the zone is closed.
    ZoneUnavailable,
    /// The zone refused the command for another stated reason, such as an invalid destination,
    /// speed or template.
    Refused,
    /// The command failed for a reason other than the request itself.
    Other,
}

impl ReplayHookError {
    /// The kind of failure, for callers that act on it; `Display` keeps the zone's own text.
    pub fn kind(&self) -> ReplayHookErrorKind {
        use ReplayHookErrorKind::{NoEntity, Other, Refused, ZoneUnavailable};
        match &self.0 {
            ZoneError::ReplayEntity | ZoneError::Missing => NoEntity,
            ZoneError::Closed => ZoneUnavailable,
            ZoneError::Placement
            | ZoneError::ReplaySpeed
            | ZoneError::NpcTemplate
            | ZoneError::InventoryBusy
            | ZoneError::Full
            | ZoneError::Duplicate
            | ZoneError::WarEntry
            | ZoneError::CastleFee(_)
            | ZoneError::SpeedFactor
            | ZoneError::GmRoom
            | ZoneError::GmPlayer
            | ZoneError::GmHigherTarget(_)
            | ZoneError::GmSelection
            | ZoneError::GmDead
            | ZoneError::GmLevelRange(_)
            | ZoneError::GmArgument(_)
            | ZoneError::GmCast(_)
            | ZoneError::GmQuest(_)
            | ZoneError::GmItem(_)
            | ZoneError::GmStatReset(_) => Refused,
            ZoneError::Outbound
            | ZoneError::FamiliarSave
            | ZoneError::EntityIds
            | ZoneError::GmLevelStats
            | ZoneError::RuleHost(_) => Other,
        }
    }
}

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
                npc_type: None,
            })
            .await?)
    }

    /// Spawns an NPC as `spawn_npc_for_test` does, with `npc_type` as its NPC type (REF-020A
    /// placement `type`, Q-1749), as a spawn's `type` (SVD-010) assigns one:
    ///
    /// - the zone's rules see `npc_type` as the NPC's `template.type` instead of the template's
    ///   own `type` column (SVD-001), for every rule that receives the NPC's view, such as
    ///   `menu_allowed` when its menu opens or a choice is made;
    /// - `Interact` routes by it: when it differs from the template's type, the `talk`,
    ///   `talk_arg`, `menu`, `shop`, `service`, `feature` and `repair_percent` columns of
    ///   `npc_combat` come from the lowest-id template whose `type` is `npc_type`, for the talk
    ///   dispatch, menu choices and the menu's skill services; when no template has that type,
    ///   the NPC's own columns stay (Q-1751);
    /// - the `EntitySpawn` clients receive carries it as `npc_type` when it differs from the
    ///   template's type, and omits it otherwise.
    ///
    /// The template still decides everything else (looks, combat, quests, zone object).
    ///
    /// Any `npc_type` is taken, including one no template of the release carries (Q-1751): it
    /// is still what rules see and what `EntitySpawn.npc_type` carries.
    #[allow(
        clippy::too_many_arguments,
        reason = "mirrors spawn_npc_for_test with one more field"
    )]
    pub async fn spawn_npc_typed_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        template: u32,
        position: [f32; 3],
        heading: f32,
        hold: bool,
        npc_type: u8,
    ) -> Result<EntityId, ReplayHookError> {
        Ok(self
            .replay_zone(world, zone)?
            .replay_spawn(Spawn {
                template,
                position,
                heading,
                hold,
                npc_type: Some(npc_type),
            })
            .await?)
    }

    /// Kills a live NPC of the zone (a replay spawn, an adopted spawn or the zone's own NPC)
    /// through the zone's normal death path (REF-020A): viewers receive `Death` with the killer's
    /// entity, then loot, experience, quest-kill credit and the respawn timer follow as for any
    /// death.
    ///
    /// With `Some(killer)` the NPC dies as if that character dealt the last hit: the NPC's
    /// remaining hit points are credited to the killer in its damage list, and the killer is its
    /// last striker, before it dies. The killer must be a living resident of this zone. With
    /// `None` nothing is credited: only damage dealt before shares experience, loot and quest
    /// credit, and an NPC no one has damaged drops nothing.
    ///
    /// A corpse that stays: an NPC that is held (`spawn_npc_for_test(.., hold: true)`, or adopted
    /// and not released) when this call kills it keeps its corpse, and does not respawn, until
    /// `release_npc_for_test` releases it, however long that is. Release resumes the zone's own
    /// corpse and respawn timers from the death: the corpse goes at the profile's
    /// `npc.corpse_time` after the death, or on the next zone tick when that has passed, and an
    /// adopted spawn then respawns as the zone's own. A profile with `npc.corpse_time = 0` keeps
    /// no server corpse at all. A held NPC that dies any other way (a player's strike, say) keeps
    /// the normal corpse time.
    ///
    /// Fails with [`ReplayHookErrorKind::NoEntity`] for an unknown or dead NPC, or a killer that
    /// is not a living resident of this zone, and with [`ReplayHookErrorKind::ZoneUnavailable`]
    /// for an unknown or closed zone.
    pub async fn kill_npc_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        npc: EntityId,
        killer: Option<CharId>,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, npc, NpcAction::Kill(killer)).await
    }

    /// Takes over the zone's own live spawn of `template` for the replay (Q-1731, REF-020A) and
    /// returns its entity, position in metres and heading in radians.
    ///
    /// The NPC is the one `CombatTestCommand::SpawnedNpc(template)` reports: the living NPC of
    /// that template placed by the zone's spawn table, with the lowest entity id. It is chosen
    /// and held in one zone command. Afterwards it is held as `spawn_npc_for_test(.., hold: true)`
    /// holds one: no autonomous movement or AI, its pursuit, course and cast ended. The NPC
    /// remotes and `release_npc_for_test` then act on it as on a replay spawn.
    ///
    /// The NPC keeps the zone's normal respawn, unless `kill_npc_for_test` kills it while held (its
    /// corpse then stays until it is released). As for a replay spawn, the remotes refuse it once
    /// it is dead; when it respawns it is the zone's own autonomous NPC again, which a later call
    /// may adopt anew. Adopting is idempotent: while the NPC lives, another call returns the same
    /// entity (holding it again if it was released). With no live spawn of `template` in the zone
    /// the call fails with [`ReplayHookErrorKind::NoEntity`], and with an unknown or closed zone
    /// with [`ReplayHookErrorKind::ZoneUnavailable`].
    pub async fn adopt_zone_npc_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        template: u32,
    ) -> Result<(EntityId, [f32; 3], f32), ReplayHookError> {
        Ok(self
            .replay_zone(world, zone)?
            .replay_adopt(template, None)
            .await?)
    }

    /// Adopts the zone's own live spawn of `template` as `adopt_zone_npc_for_test` does, and
    /// gives it `npc_type` as its NPC type, with the effects `spawn_npc_typed_for_test` describes
    /// (Q-1749, REF-020A: a placement's `type` on the zone's own spawn).
    ///
    /// When that changes the NPC's type, the players who see it get its `EntitySpawn` again, with
    /// the new `npc_type` (absent when it is the template's), which replaces it in place on their
    /// client (ENT-014). The type stays while the NPC lives, a later untyped adoption included;
    /// its respawn brings it back with its spawn's own type, as the zone's own NPC.
    ///
    /// Any `npc_type` is taken, as for `spawn_npc_typed_for_test` (Q-1751); the failures are
    /// those of `adopt_zone_npc_for_test`.
    pub async fn adopt_zone_npc_typed_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        template: u32,
        npc_type: u8,
    ) -> Result<(EntityId, [f32; 3], f32), ReplayHookError> {
        Ok(self
            .replay_zone(world, zone)?
            .replay_adopt(template, Some(npc_type))
            .await?)
    }

    /// Enables autonomous behavior on a surviving replay NPC. On the corpse of a held NPC that
    /// `kill_npc_for_test` killed, it lets the corpse go (see there); other dead NPCs are refused.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_020a_replay_hook_error_kind_maps_the_zone_errors() {
        let kind = |error: ZoneError| ReplayHookError::from(error).kind();
        assert_eq!(kind(ZoneError::ReplayEntity), ReplayHookErrorKind::NoEntity);
        assert_eq!(kind(ZoneError::Missing), ReplayHookErrorKind::NoEntity);
        assert_eq!(kind(ZoneError::Closed), ReplayHookErrorKind::ZoneUnavailable);
        for refused in [
            ZoneError::Placement,
            ZoneError::ReplaySpeed,
            ZoneError::NpcTemplate,
            ZoneError::InventoryBusy,
            ZoneError::WarEntry,
            ZoneError::GmArgument("synthetic"),
        ] {
            assert_eq!(kind(refused), ReplayHookErrorKind::Refused);
        }
        for other in [ZoneError::Outbound, ZoneError::FamiliarSave, ZoneError::EntityIds] {
            assert_eq!(kind(other), ReplayHookErrorKind::Other);
        }
        // Display is still the zone's own text.
        assert_eq!(
            ReplayHookError::from(ZoneError::ReplayEntity).to_string(),
            "no live entity for this replay command in the zone"
        );
    }
}
