use std::collections::BTreeMap;

use cs_proto::{EntityId, MoveMode, ServerMessage};
use cs_storage::{CharId, CharacterState, WorldId, ZoneId};

use super::Server;
use crate::content::ContentBundle;
use crate::data::ServerData;
use crate::inventory::InventoryProfile;
use crate::zone::{
    Placement, ZoneError, ZoneHandle,
    replay::{CharacterAction, NpcAction, Spawn},
};

/// Q-2054 (REF-020A placement `loot`): what a replay monster drops at its death.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplayLoot {
    /// Its template's drop table rolls as in play.
    #[default]
    Table,
    /// No drop.
    None,
    /// A drop always appears at its death: the drop table's roll, or the template's `money_max`
    /// alone when the roll gives nothing (or no one earned the loot).
    Chest,
}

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
            | ZoneError::ReplayMailCapacity
            | ZoneError::NpcTemplate
            | ZoneError::InventoryBusy
            | ZoneError::Full
            | ZoneError::Duplicate
            | ZoneError::WarEntry
            | ZoneError::CastleFee(_)
            | ZoneError::WarpPrice(_)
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

    /// Takes a live replay spawn (`spawn_npc_for_test`, not an adopted zone spawn) out of the world
    /// without a death (Q-2343, REF-020A `despawn`): its viewers receive `EntityDespawn` with the
    /// reason `Left`, and no death, loot, experience, quest credit, corpse or respawn follows.
    ///
    /// Fails with [`ReplayHookErrorKind::NoEntity`] for an unknown, dead or adopted NPC, and with
    /// [`ReplayHookErrorKind::ZoneUnavailable`] for an unknown or closed zone.
    pub async fn despawn_npc_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        npc: EntityId,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, npc, NpcAction::Despawn).await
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

    /// Gives a live replay NPC (a replay spawn, or a zone spawn the replay adopted) a routing
    /// feature, as a REF-020A placement's `feature` does beside its `type` (Q-1819): `Some` is one
    /// of WAR-007's actions, `None` (the placement's `"none"`) clears it.
    ///
    /// It is set after Q-1751's routing: while the NPC's assigned type (`spawn_npc_typed_for_test`,
    /// `adopt_zone_npc_typed_for_test`) is one no template of the release carries, `Interact`
    /// takes it in place of the `feature` routing column and of the war board and ruler features
    /// of the NPC's own template, and opens it right after NQS-002's case 2 (`talk = none` still
    /// opens nothing), before the NPC's quests and menu (Q-1822). With a template of that type, that template's routing
    /// wins and the feature is ignored, as it is on an NPC of its template's own type. Nothing
    /// else changes: rules, `EntitySpawn` and the other routing columns are as before.
    ///
    /// The feature stays while the NPC lives, a later adoption included; an adopted spawn's
    /// respawn brings back its spawn's own routing. Fails as the NPC remotes do: with
    /// [`ReplayHookErrorKind::NoEntity`] for a dead, unknown or non-replay NPC.
    pub async fn set_npc_feature_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        npc: EntityId,
        feature: Option<crate::data::NpcFeature>,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, npc, NpcAction::Feature(feature))
            .await
    }

    /// REF-020A (Q-1940): gives the replay NPC `npc` the `item_services` id `service` its
    /// placement's `service` names, after its `type`'s routing. While no template of the release
    /// has the NPC's assigned type, its talk takes it in place of the `service` routing column, so
    /// an `auto` talk opens that service as a template's own `service` would (after its menu,
    /// features and shop). With a template of that type, that template's routing wins and the
    /// service is ignored. The service stays while the NPC lives; a respawn brings back its
    /// spawn's own routing. Fails as the NPC remotes do: with [`ReplayHookErrorKind::NoEntity`]
    /// for a dead, unknown or non-replay NPC.
    pub async fn set_npc_service_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        npc: EntityId,
        service: u16,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, npc, NpcAction::Service(service))
            .await
    }

    /// REF-020A (Q-2054): sets the live replay NPC `npc`'s HP to `fraction` (0 to 1) of its maximum,
    /// rounded down and at least 1, as its placement's `hp_fraction` says. A respawn restores full
    /// HP. Fails with [`ReplayHookErrorKind::Refused`] for a fraction outside 0 to 1, and as the
    /// NPC remotes do: with [`ReplayHookErrorKind::NoEntity`] for a dead, unknown or non-replay NPC.
    pub async fn set_npc_hp_fraction_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        npc: EntityId,
        fraction: f64,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, npc, NpcAction::HpFraction(fraction))
            .await
    }

    /// REF-020A (Q-2054): what the live replay NPC `npc` drops at its death, as its placement's
    /// `loot` says ([`ReplayLoot`]). It holds until the NPC's death; a respawn restores the
    /// table. Fails as the NPC remotes do: with [`ReplayHookErrorKind::NoEntity`] for a dead,
    /// unknown or non-replay NPC.
    pub async fn set_npc_loot_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        npc: EntityId,
        loot: ReplayLoot,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, npc, NpcAction::Loot(loot)).await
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
                room: None,
                zone,
                position,
                heading,
            }),
        )
        .await
    }

    /// REF-030: moves a resident character into `zone` where the zone's own arrival rule puts the
    /// character's nation (WLD-097's table source for the nation, else the zone's start), with
    /// `heading` in radians, else the arrival's. A change of zone still requires the client to send
    /// ZoneReady.
    pub async fn arrive_character_for_test(
        &self,
        character: CharId,
        zone: ZoneId,
        heading: Option<f32>,
    ) -> Result<(), ReplayHookError> {
        self.replay_character(character, CharacterAction::Arrive { zone, heading })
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
        self.replay_npc(
            world,
            zone,
            entity,
            NpcAction::Move {
                to,
                speed,
                mode: MoveMode::Run,
            },
        )
        .await
    }

    /// Q-2645 (REF-020A placement `walk`): one step of a replay NPC's recorded walk, as the NPC's own
    /// steps are sent: a move to an exact position in metres at `speed` m/s with `mode` (walk or
    /// run by the step's speed, stop on the step that ends a leg), facing from its position toward
    /// `to` (its heading when `to` is its position). The zone's NPC AI is not involved: a held NPC
    /// stays held. Fails as `npc_move_for_test` does: `NoEntity` for a dead, unknown or
    /// non-replay NPC (so a walk ends at its death), `Refused` for a destination off the map or a
    /// speed outside 0 to 100.
    pub async fn npc_step_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        entity: EntityId,
        to: [f32; 3],
        speed: f32,
        mode: MoveMode,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(
            world,
            zone,
            entity,
            NpcAction::Move {
                to,
                speed: Some(speed),
                mode,
            },
        )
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

    /// Q-2352 (REF-020A `remote_attack` of a monster at the character): one basic strike from a live replay NPC
    /// (held or not, whatever its AI is doing) at the given local entity that always lands as a hit taking exactly
    /// `hp`, sent to viewers as the NPC's own `AttackResult`. The hit chance, damage and result rules, the strike's
    /// reach and interval, and GM-002's weaken and immunity do not apply; the target's vitals, statuses and casts
    /// follow as for any strike.
    ///
    /// Fails with [`ReplayHookErrorKind::NoEntity`] for an unknown or dead NPC or target, or the NPC itself as the
    /// target, and with [`ReplayHookErrorKind::ZoneUnavailable`] for an unknown or closed zone.
    pub async fn npc_blow_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        entity: EntityId,
        target: EntityId,
        hp: u32,
    ) -> Result<(), ReplayHookError> {
        self.replay_npc(world, zone, entity, NpcAction::Blow { target, hp })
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
    /// REF-020A (Q-1801): the character's next login counts `quests` as already offered, so its entry does not offer
    /// them automatically (NQS-051); later logins offer them as usual. Call before the character enters.
    pub fn offer_on_next_login_for_test(
        &self,
        world: WorldId,
        character: CharId,
        quests: impl IntoIterator<Item = u32>,
    ) -> Result<(), ReplayHookError> {
        let simulation = self.simulation.as_ref().ok_or(ZoneError::Closed)?;
        simulation.offer_on_next_login(world, character, quests);
        Ok(())
    }

    /// REF-030 (Q-2224): the character's next login sends no `story_scene` from its own triggers (the `on_login`
    /// event and the automatic quest offer or start); the rest of those runs, other scenes in that session and
    /// later logins are unchanged. Held in memory only, no record changes. Call before the character enters.
    pub fn skip_login_story_scenes_for_test(
        &self,
        world: WorldId,
        character: CharId,
    ) -> Result<(), ReplayHookError> {
        let simulation = self.simulation.as_ref().ok_or(ZoneError::Closed)?;
        simulation.skip_login_story_scenes(world, character);
        Ok(())
    }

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

    /// REF-020A (Q-1926): a capture setup's `warmap_flags` and `warmap_score` also set the replay
    /// server's war state for `war`, so its answer to a later `WarInfoRequest` carries the same
    /// owners and score, whether or not the war is open.
    ///
    /// `Some(owners)` replaces the replayed objective owners with these `(index, owner)` pairs (a
    /// `warmap_flags` list gives index = list position); `Some(scores)` sets the replayed score of
    /// each listed nation (a `warmap_score` gives nations 1 and 2) and keeps the others. `None`
    /// leaves that part as it is. The war's score recalculation keeps the replayed scores; nations
    /// not replayed keep the war's own. The state stays for the server's life.
    ///
    /// Nothing is sent: the replay sends its own message for the event. Fails with
    /// [`ReplayHookErrorKind::ZoneUnavailable`] for an unknown world or a server without a running
    /// simulation.
    pub fn set_replay_war_state_for_test(
        &self,
        world: WorldId,
        war: u16,
        owners: Option<Vec<(u8, u8)>>,
        scores: Option<BTreeMap<u8, i32>>,
    ) -> Result<(), ReplayHookError> {
        let simulation = self.simulation.as_ref().ok_or(ZoneError::Closed)?;
        Ok(simulation.wars.set_replay_war_state(world, war, owners, scores)?)
    }

    /// REF-020A (Q-1926): a capture setup's `warmap_flag_change`: objective `index` of `war` now
    /// belongs to `owner` in the replay server's war state, as
    /// [`Self::set_replay_war_state_for_test`] describes. The other owners stay: the replayed
    /// owners, or, before any were set, the open or stored war instance's. Nothing is sent; the
    /// failures are those of `set_replay_war_state_for_test`.
    pub fn set_replay_war_owner_for_test(
        &self,
        world: WorldId,
        war: u16,
        index: u8,
        owner: u8,
    ) -> Result<(), ReplayHookError> {
        let simulation = self.simulation.as_ref().ok_or(ZoneError::Closed)?;
        Ok(simulation.wars.set_replay_war_owner(world, war, index, owner)?)
    }

    /// REF-020A (Q-2575): a capture setup's `war_open` runs the server's own opening of `war`
    /// (WAR-011) in `world`, as the GM command `war open <war> [minutes]` does: the war's instance,
    /// spawns and `clear_on_open` send-home, `WarState` to every player in the world, the `opened`
    /// notice and, when the war has an end, its timer. `max_minutes` replaces the war's own
    /// `max_minutes` for this opening; `None` keeps it.
    ///
    /// Fails with the command's refusal: `not_found` for a war the profile does not define, `busy`
    /// when an open war already holds one of its zones (the war itself included), `failed` when
    /// the instance could not be stored, or an unknown world or a server that is not serving.
    #[doc(hidden)]
    pub async fn open_war_for_test(
        &self,
        world: WorldId,
        war: u16,
        max_minutes: Option<u32>,
    ) -> Result<(), String> {
        let network = self.network.as_ref().ok_or("the server is not serving")?;
        network.open_war_for_test(world, war, max_minutes).await.map(drop)
    }

    /// REF-020A (Q-1824): the mailbox capacity (1 – 200) the character's `MailList` and `MailNotify` show, in place
    /// of the `mail_capacity` rule; `None` restores the rule. It may be set before the character logs in.
    pub fn set_mail_capacity_for_test(
        &self,
        world: WorldId,
        character: CharId,
        capacity: Option<u16>,
    ) -> Result<(), ReplayHookError> {
        if capacity.is_some_and(|capacity| !(1..=200).contains(&capacity)) {
            return Err(ZoneError::ReplayMailCapacity.into());
        }
        let simulation = self.simulation.as_ref().ok_or(ZoneError::Closed)?;
        simulation
            .social(world)
            .ok_or(ZoneError::Closed)?
            .set_replay_capacity(character, capacity);
        Ok(())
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

    /// REF (Q-1934, Q-1937): after a capture setup seeds the character's `quests` and bag, the
    /// replay runs quest readiness once on `state`, as an inventory change and a kill would. Every
    /// seeded item and the seeded money count as arrived (from an empty bag and no money), and the
    /// seeded kill counters count as killed, so an `auto_ready` step at `active` whose item and
    /// money needs the seeded bag and money meet and whose kill counts the seeded counters meet
    /// becomes `ready`; a step still short and other records stay as seeded. Call it on the seeded
    /// state before it is stored. Needs no running server; nothing is sent.
    pub fn run_quest_readiness_for_test(content: &ContentBundle, state: &mut CharacterState) {
        readiness_after_seeding(&content.server_data, &content.inventory, state);
    }
}

/// Q-1934, Q-1937: quest readiness as an inventory change from an empty bag and no money to
/// `state`'s, and as a kill on the seeded kill counters.
fn readiness_after_seeding(data: &ServerData, inventory: &InventoryProfile, state: &mut CharacterState) {
    crate::zone::replay::seeded_quest_readiness(data, inventory, state);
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
            ZoneError::ReplayMailCapacity,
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

    /// The synthetic inventory rules of the readiness test: a worn area and an 8-place bag, and
    /// item 501 stacking to 10.
    fn inventory_rules() -> InventoryProfile {
        use std::sync::Arc;

        use cs_formats::table::{NoResolver, SourceFormat, source};
        use cs_profile::{
            MemorySource,
            engine::{engine_tables, profile_schema},
        };
        use cs_world::items::{ItemAudience, ItemCatalog, ItemProfile};

        let mut assets = MemorySource::new().with(
            cs_profile::MANIFEST_ID,
            "name = 'readiness-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n",
        );
        let profile =
            ItemProfile::load(&assets, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        for (name, text) in [
            (
                "items",
                "[[row]]\nid = 501\nname = 'item.token'\nstack_max = 10\n",
            ),
            (
                "inventory_areas",
                "[[row]]\nid = 0\nkey = 'worn'\nkind = 'worn'\n\
                 [[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 8\n",
            ),
        ] {
            let schema = profile.profile().tables().schema(name).unwrap();
            let compiled = source::compile_format(
                schema,
                name,
                text.as_bytes(),
                SourceFormat::Toml,
                &NoResolver,
                &source::SourceOptions {
                    table_name: Some(name.to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
            assets.insert(cs_profile::compiled_table_id(name), compiled.bytes);
        }
        let areas = profile
            .profile()
            .tables()
            .open_from(&assets, "inventory_areas")
            .unwrap();
        let catalog = ItemCatalog::open(profile, &assets, ItemAudience::Server).unwrap();
        InventoryProfile::load(
            catalog,
            &BTreeMap::from([("inventory_areas".into(), Arc::new(areas))]),
        )
        .unwrap()
    }

    /// A one-step quest whose step needs `count` of item 501 and is `auto_ready` or not.
    fn quest(auto_ready: bool, count: u64) -> crate::data::quests::Quest {
        use crate::data::quests::{Auto, Filters, Need, Offer, Quest, Repeat, Scripts, Step};
        let step = Step {
            filters: Filters::default(),
            npc: None,
            offer: None,
            active: None,
            ready: None,
            done: None,
            portrait: 0,
            auto_ready,
            needs: vec![Need {
                item: Some(501),
                count,
                consume: true,
            }],
            kills: Vec::new(),
            rewards: Vec::new(),
        };
        Quest {
            filters: Filters::default(),
            givers: Vec::new(),
            list_order: 0,
            requires: Vec::new(),
            start_anywhere: false,
            hidden: false,
            level_min: 1,
            level_max: 0,
            experience_min: 0,
            abandon: true,
            repeat: Repeat::Once,
            max_completions: 0,
            offer: Offer {
                mode: Auto::None,
                priority: 0,
                order: 0,
                text: None,
                close: None,
                sound: 0,
            },
            portrait: 0,
            title: "test.quest".into(),
            summary: None,
            scripts: Scripts::default(),
            steps: BTreeMap::from([(1, BTreeMap::from([(0, step)]))]),
        }
    }

    /// REF (Q-1934): readiness after seeding counts the seeded bag as arrived, so an `auto_ready`
    /// step at `active` whose item need the bag meets becomes `ready`; a step without
    /// `auto_ready` (its need also met) and an `auto_ready` step whose need the bag does not meet
    /// stay `active`.
    #[test]
    fn q1934_readiness_after_seeding_readies_only_met_auto_ready_steps() {
        use cs_storage::{InventorySlot, ItemInstance, ItemPlace, QuestRecord, QuestStatus};

        let mut data = ServerData::default();
        for (id, auto_ready, count) in [(71, true, 5), (72, false, 5), (73, true, 6)] {
            data.quests.entries.insert(id, quest(auto_ready, count));
        }
        let mut state = CharacterState {
            inventory: vec![InventorySlot {
                place: ItemPlace { area: 1, index: 0 },
                item: ItemInstance {
                    serial: 1,
                    item: 501,
                    count: 5,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            }]
            .into(),
            ..CharacterState::default()
        };
        for id in [71, 72, 73] {
            state.events.quests.insert(
                id,
                QuestRecord {
                    status: QuestStatus::Active,
                    step: 1,
                    variant: 0,
                    counters: [0; 4],
                    completions: 0,
                    started_at: None,
                    completed_at: None,
                },
            );
        }
        readiness_after_seeding(&data, &inventory_rules(), &mut state);
        let statuses: Vec<_> = state
            .events
            .quests
            .iter()
            .map(|(&id, record)| (id, record.status))
            .collect();
        assert_eq!(
            statuses,
            [
                (71, QuestStatus::Ready),
                (72, QuestStatus::Active),
                (73, QuestStatus::Active)
            ]
        );
    }

    /// A one-step `auto_ready` quest whose step counts `kills` kills of template 9001 and needs
    /// `items` of item 501 (none when 0).
    fn kill_quest(kills: u32, items: u64) -> crate::data::quests::Quest {
        use crate::data::quests::Kill;
        let mut quest = quest(true, items);
        let step = quest
            .steps
            .get_mut(&1)
            .and_then(|variants| variants.get_mut(&0))
            .unwrap();
        if items == 0 {
            step.needs.clear();
        }
        step.kills = vec![Kill {
            templates: vec![9001],
            count: kills,
        }];
        quest
    }

    /// REF (Q-1937): readiness after seeding also counts the seeded kill counters, as a kill
    /// would: an `auto_ready` kill-only step whose seeded counter meets its count becomes
    /// `ready`, one still short stays `active`, a kill step that also needs items the bag lacks
    /// stays `active`, and an item step (Q-1934) is unchanged.
    #[test]
    fn q1937_readiness_after_seeding_counts_seeded_kills() {
        use cs_storage::{InventorySlot, ItemInstance, ItemPlace, QuestRecord, QuestStatus};

        let mut data = ServerData::default();
        // 81: 3 kills, seeded 3. 82: 3 kills, seeded 2. 83: 3 kills and 6 items, seeded 3 kills
        // and 5 items. 84: 3 kills and 5 items, both met. 85: the Q-1934 item step, met.
        data.quests.entries.insert(81, kill_quest(3, 0));
        data.quests.entries.insert(82, kill_quest(3, 0));
        data.quests.entries.insert(83, kill_quest(3, 6));
        data.quests.entries.insert(84, kill_quest(3, 5));
        data.quests.entries.insert(85, quest(true, 5));
        let mut state = CharacterState {
            inventory: vec![InventorySlot {
                place: ItemPlace { area: 1, index: 0 },
                item: ItemInstance {
                    serial: 1,
                    item: 501,
                    count: 5,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            }]
            .into(),
            ..CharacterState::default()
        };
        for (id, kills) in [(81, 3), (82, 2), (83, 3), (84, 3), (85, 0)] {
            state.events.quests.insert(
                id,
                QuestRecord {
                    status: QuestStatus::Active,
                    step: 1,
                    variant: 0,
                    counters: [kills, 0, 0, 0],
                    completions: 0,
                    started_at: None,
                    completed_at: None,
                },
            );
        }
        readiness_after_seeding(&data, &inventory_rules(), &mut state);
        let statuses: Vec<_> = state
            .events
            .quests
            .iter()
            .map(|(&id, record)| (id, record.status))
            .collect();
        assert_eq!(
            statuses,
            [
                (81, QuestStatus::Ready),
                (82, QuestStatus::Active),
                (83, QuestStatus::Active),
                (84, QuestStatus::Ready),
                (85, QuestStatus::Ready)
            ]
        );
    }

    /// Q-1937: a kill step without `auto_ready` stays `active` with its kill count met.
    #[test]
    fn q1937_readiness_after_seeding_leaves_kill_steps_without_auto_ready() {
        use cs_storage::{QuestRecord, QuestStatus};

        let mut data = ServerData::default();
        let mut manual = kill_quest(3, 0);
        for variants in manual.steps.values_mut() {
            for step in variants.values_mut() {
                step.auto_ready = false;
            }
        }
        data.quests.entries.insert(86, manual);
        let mut state = CharacterState::default();
        state.events.quests.insert(
            86,
            QuestRecord {
                status: QuestStatus::Active,
                step: 1,
                variant: 0,
                counters: [3, 0, 0, 0],
                completions: 0,
                started_at: None,
                completed_at: None,
            },
        );
        readiness_after_seeding(&data, &inventory_rules(), &mut state);
        assert_eq!(state.events.quests[&86].status, QuestStatus::Active);
    }
}
