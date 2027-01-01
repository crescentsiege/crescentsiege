//! The zone side of the capture replay's state hooks (REF-020A): a party member's status layer,
//! a quest list, the fortune and the form chooser, each through the zone's own rule, and the
//! spawn rows a start clears (Q-2645).

use cs_proto::EntityId;
use cs_storage::CharId;

use super::{Command, Zone, ZoneError, ZoneHandle};
use crate::data::skills::EffectKind;

pub(crate) enum StateAction {
    /// Turns the character's status layer on or off (SKS-070), which its party, if any, hears
    /// (NQS-065).
    PartyStatus { member: CharId, layer: u8, on: bool },
    /// Sends the character NQS-005's quest list of the live NPC `npc` of template `greeting`
    /// or, with none, the NPC-less list (Q-1760, Q-1828) with the text `text`, else
    /// `greeting`'s; `text` is unused at an NPC.
    QuestMenu {
        character: CharId,
        greeting: u32,
        npc: Option<EntityId>,
        text: Option<String>,
    },
    /// Opens IXS-011's fortune for the character with no NPC, as an event's `open` action does:
    /// `check_fortune_open`, then `open_fortune` (Q-2187).
    Fortune { character: CharId },
    /// Opens IXS-002's form chooser of `skill` for the character, as the skill's landing does:
    /// `open_form_choice` with each `choice` effect's `choice_list`, in effect order (Q-2187).
    FormChoice { character: CharId, skill: u32 },
    /// Q-2645 (REF-020A `clear_spawns`): removes the NPCs of these spawn rows (indexes into the
    /// zone server file's spawn list), so they create nothing for the capture.
    ClearSpawns { rows: Vec<usize> },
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
                text,
            } => {
                let entity = self.replay_resident(character)?;
                if self.simulation.data.npc(greeting).is_none() {
                    return Err(ZoneError::NpcTemplate);
                }
                let Some(npc) = npc else {
                    return self.npcless_quest_list(entity, greeting, text).map(|()| true);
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
            StateAction::Fortune { character } => {
                let entity = self.replay_resident(character)?;
                self.check_fortune_open(entity)
                    .map_err(|(code, _)| ZoneError::GmItem(code))?;
                self.open_fortune(entity, None);
                Ok(true)
            }
            StateAction::FormChoice { character, skill } => {
                let entity = self.replay_resident(character)?;
                let lists: Vec<u16> = self
                    .simulation
                    .data
                    .skills
                    .effects
                    .iter()
                    .flat_map(|table| table.for_skill(skill))
                    .filter(|effect| effect.kind == EffectKind::Choice)
                    .filter_map(|effect| effect.choice_list)
                    .collect();
                if lists.is_empty() {
                    return Err(ZoneError::GmArgument("the skill has no choice list"));
                }
                for list in lists {
                    self.open_form_choice(entity, skill, list);
                }
                Ok(true)
            }
            StateAction::ClearSpawns { rows } => Ok(self.clear_replay_spawns(&rows) > 0),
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
