//! The zone side of the capture replay's state hooks (REF-020A): a party member's status layer
//! and a quest list, each through the zone's own rule.

use cs_proto::EntityId;
use cs_storage::CharId;

use super::{Command, Zone, ZoneError, ZoneHandle};

pub(crate) enum StateAction {
    /// Turns the character's status layer on or off (SKS-070), which its party, if any, hears
    /// (NQS-065).
    PartyStatus { member: CharId, layer: u8, on: bool },
    /// Sends the character NQS-005's quest list of the NPC template `greeting`, for the live
    /// NPC `npc` of that template or, with none, NPC-less.
    QuestMenu {
        character: CharId,
        greeting: u32,
        npc: Option<EntityId>,
    },
}

impl ZoneHandle {
    /// True when the action changed something; only a party status can be a no-op (false).
    pub(crate) async fn replay_state(&self, action: StateAction) -> Result<bool, ZoneError> {
        self.request(|reply| Command::ReplayState(action, reply)).await?
    }
}

impl Zone {
    pub(super) fn replay_state(&mut self, action: StateAction) -> Result<bool, ZoneError> {
        match action {
            // Q-1749 (3): a character without a party gets its own status update only.
            StateAction::PartyStatus { member, layer, on } => {
                let entity = self.replay_resident(member)?;
                self.replay_layer(entity, layer, on)
            }
            StateAction::QuestMenu {
                character,
                greeting,
                npc,
            } => {
                let entity = self.replay_resident(character)?;
                if self.simulation.data.npc(greeting).is_none() {
                    return Err(ZoneError::NpcTemplate);
                }
                let Some(npc) = npc else {
                    return self.npcless_quest_list(entity, greeting).map(|()| true);
                };
                let template = self
                    .npcs
                    .entities
                    .get(&npc)
                    .filter(|_| self.replay_entity_alive(npc))
                    .map(|npc| npc.template)
                    .ok_or(ZoneError::ReplayEntity)?;
                if template != greeting {
                    return Err(ZoneError::GmArgument("the NPC is not of that greeting"));
                }
                self.event_quest_list(entity, npc, false)
                    .then_some(true)
                    .ok_or(ZoneError::GmArgument("no quest is relevant for that greeting"))
            }
        }
    }

    /// The live resident entity of `character` in this zone: `Missing` when it is not here,
    /// `ReplayEntity` when it is dead.
    fn replay_resident(&self, character: CharId) -> Result<EntityId, ZoneError> {
        let player = self.resident_in_zone(character).ok_or(ZoneError::Missing)?;
        if !player.alive() {
            return Err(ZoneError::ReplayEntity);
        }
        Ok(player.spawn.id)
    }
}
