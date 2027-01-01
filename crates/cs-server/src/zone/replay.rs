use cs_proto::{EntityId, MoveMode, Role, ServerMessage};
use cs_storage::CharId;

use super::{Command, Placement, Zone, ZoneError, ZoneHandle, entity::EntityRef, kills::KillCause, npc};

pub(crate) struct Spawn {
    pub(crate) template: u32,
    pub(crate) position: [f32; 3],
    pub(crate) heading: f32,
    pub(crate) hold: bool,
    /// The NPC's type instead of the template's (REF-020A placement `type`, Q-1749).
    pub(crate) npc_type: Option<u8>,
}

/// REF (Q-1934, Q-1937): the capture replay's quest readiness after seeding `state`'s quests and
/// bag: as an inventory change from an empty bag and no money to the seeded ones, then as a kill
/// on the seeded kill counters. An `auto_ready` step at `active` whose item and money needs and
/// kill counts are met becomes `ready`; a step still short stays `active`. Nothing is sent.
pub(crate) fn seeded_quest_readiness(
    data: &crate::data::ServerData,
    inventory: &crate::inventory::InventoryProfile,
    state: &mut cs_storage::CharacterState,
) {
    super::quest_updates_with(data, inventory, state, &[], 0);
    super::events::quests::kill_readiness(
        data,
        inventory,
        &crate::inventory::from_slots(&state.inventory),
        state.money,
        &mut state.events.quests,
    );
}

/// A zone spawn taken over by the replay: its entity, position in metres and heading in radians.
pub(crate) type Adopted = (EntityId, [f32; 3], f32);

pub(crate) enum CharacterAction {
    Kill(Option<EntityId>),
    Experience(i64),
    Place(Placement),
    /// REF-030: a placement in the zone by its own arrival rule for the character's nation, with
    /// this heading in radians, else the arrival's.
    Arrive {
        zone: cs_storage::ZoneId,
        heading: Option<f32>,
    },
    Send(Box<ServerMessage>),
}

pub(crate) enum NpcAction {
    Release,
    /// A move to `to` at `speed`, sent with `mode` (`npc_move_for_test` runs; Q-2645's walk steps walk, run or
    /// stop by their speed).
    Move {
        to: [f32; 3],
        speed: Option<f32>,
        mode: MoveMode,
    },
    Turn(f32),
    Emote(u16),
    Attack(EntityId),
    /// Q-2352 (REF-020A `remote_attack` at the character): one basic strike at the entity that always lands,
    /// taking exactly `hp`.
    Blow {
        target: EntityId,
        hp: u32,
    },
    /// Kills any live NPC of the zone, as if the resident character dealt the last hit.
    Kill(Option<CharId>),
    /// Q-2343 (REF-020A `despawn`): a live replay spawn leaves the world without dying.
    Despawn,
    /// Q-1819 (REF-020A placement `feature`): the NPC's routing feature, none for `"none"`.
    Feature(Option<crate::data::NpcFeature>),
    /// Q-1940 (REF-020A placement `service`): the `item_services` id the NPC's talk opens.
    Service(u16),
    /// Q-2054 (REF-020A placement `hp_fraction`): the NPC's HP as a share of its maximum.
    HpFraction(f64),
    /// Q-2054 (REF-020A placement `loot`): what the monster drops at its death.
    Loot(crate::server::ReplayLoot),
}

impl ZoneHandle {
    pub(crate) async fn replay_spawn(&self, spawn: Spawn) -> Result<EntityId, ZoneError> {
        self.request(|reply| Command::ReplaySpawn(spawn, reply)).await?
    }

    pub(crate) async fn replay_adopt(
        &self,
        template: u32,
        npc_type: Option<u8>,
    ) -> Result<Adopted, ZoneError> {
        self.request(|reply| Command::ReplayAdopt(template, npc_type, reply))
            .await?
    }

    pub(crate) async fn replay_character(
        &self,
        character: CharId,
        action: CharacterAction,
    ) -> Result<(), ZoneError> {
        self.request(|reply| Command::ReplayCharacter(character, action, reply))
            .await?
    }

    pub(crate) async fn replay_npc(&self, entity: EntityId, action: NpcAction) -> Result<(), ZoneError> {
        self.request(|reply| Command::ReplayNpc(entity, action, reply))
            .await?
    }
}

impl Zone {
    pub(super) fn replay_entity_alive(&self, entity: EntityId) -> bool {
        self.entity_ref(entity).is_some_and(|entity| {
            entity.alive() && !matches!(entity, EntityRef::Player(player) if player.frozen)
        })
    }

    pub(super) async fn replay_character(
        &mut self,
        character: CharId,
        action: CharacterAction,
    ) -> Result<(), ZoneError> {
        let player = self.resident_in_zone(character).ok_or(ZoneError::Missing)?;
        if !player.alive() {
            return Err(ZoneError::ReplayEntity);
        }
        let entity = player.spawn.id;
        match action {
            CharacterAction::Kill(killer) => {
                if killer.is_some_and(|id| !self.replay_entity_alive(id)) {
                    return Err(ZoneError::ReplayEntity);
                }
                npc::death::kill(entity, killer, KillCause::Other, self).await;
            }
            CharacterAction::Experience(delta) => match delta.cmp(&0) {
                std::cmp::Ordering::Greater => self.gain_experience(entity, delta.unsigned_abs(), 0),
                std::cmp::Ordering::Less => self.lose_replay_experience(entity, delta.unsigned_abs())?,
                std::cmp::Ordering::Equal => {}
            },
            CharacterAction::Place(destination) => {
                if !destination.heading.is_finite()
                    || !destination.position.into_iter().all(f32::is_finite)
                    || !self
                        .maps
                        .get(&destination.zone)
                        .is_some_and(|map| map.contains(destination.position))
                    || !self
                        .simulation
                        .zone_at(self.world, self.target_key(&destination))
                        .is_some_and(|zone| zone.available())
                {
                    return Err(ZoneError::Placement);
                }
                // WAR-103 (Q-2410): a replay's arrival pays no castle entry fee.
                self.place_arrival(entity, destination, None, super::ZoneEntry::Free)
                    .await?;
            }
            CharacterAction::Arrive { zone, heading } => {
                if heading.is_some_and(|heading| !heading.is_finite()) {
                    return Err(ZoneError::Placement);
                }
                let (destination, _) = self.zone_arrival(zone, player).ok_or(ZoneError::Placement)?;
                let destination = Placement {
                    heading: heading.unwrap_or(destination.heading),
                    ..destination
                };
                // WAR-103 (Q-2410): a replay's arrival pays no castle entry fee.
                self.place_arrival(entity, destination, None, super::ZoneEntry::Free)
                    .await?;
            }
            CharacterAction::Send(message) => {
                if !player.output.send(Role::World, *message) {
                    return Err(ZoneError::Outbound);
                }
            }
        }
        Ok(())
    }

    fn lose_replay_experience(&mut self, id: EntityId, amount: u64) -> Result<(), ZoneError> {
        // An event commit can replace the character's experience from its staged state.
        if self.pending_events.contains_key(&id) {
            return Err(ZoneError::InventoryBusy);
        }
        let player = self.residents.get_mut(&id).ok_or(ZoneError::Missing)?;
        let previous_level = player.character.state.level;
        let previous_hp_pct = player.spawn.hp_pct;
        let stats = &self.simulation.stats;
        stats.lose_experience(&mut player.character.state, amount);
        let level_changed = player.character.state.level != previous_level;
        if level_changed {
            player.rederive(stats, &self.rules);
        }
        player.publish_snapshot();
        if level_changed {
            self.publish_level(id);
            self.refresh_inventory_capacity(id);
        }
        if let Some(player) = self.residents.get(&id) {
            player.send_stats();
            if player.spawn.hp_pct != previous_hp_pct {
                self.publish_state_at(id, player.spawn.position);
            }
        }
        Ok(())
    }
}
