//! Quest journal, NPC choices and automatic offers.

mod run;
mod state;

use std::collections::BTreeSet;

use cs_proto::{
    DialogChoice, DialogQuest, DialogStyle, EntityId, NpcDialog, NpcQuest, NpcQuestChoose, NpcQuestList,
    QuestAction, QuestList, QuestRequest, Role, ServerMessage,
};
use cs_storage::{CharId, QuestRecord, QuestStatus, WorldId};

use super::{Effect, Run, Trigger, Zone, dialogue::Choice};
use crate::{
    data::{
        NpcTalk,
        events::QuestFirst,
        quests::{Auto, Quest, Step},
    },
    inventory::from_slots,
    zone::{
        Resident, Simulation,
        kills::{KillEvent, Victim},
        npc::navigation::distance,
    },
};

pub(super) use run::condition;
pub(in crate::zone) use state::inventory_readiness;

pub(in crate::zone) struct List {
    ids: Vec<u32>,
    more: bool,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::zone) enum Work {
    Request {
        seq: Option<u16>,
        action: QuestAction,
        quest: u32,
        pick: Option<u8>,
        session_required: bool,
    },
    Kill {
        template: u32,
    },
    Automatic,
    Set {
        quest: u32,
        status: Option<QuestStatus>,
        step: Option<u8>,
    },
    Counter {
        quest: u32,
        index: u8,
        value: u32,
    },
}

pub(in crate::zone) fn send_list(
    records: &std::collections::BTreeMap<u32, QuestRecord>,
    send: impl Fn(ServerMessage) -> bool,
) -> bool {
    let count = records.len().div_ceil(1024).max(1);
    let Ok(parts) = u8::try_from(count) else {
        return false;
    };
    let mut records = records.iter();
    (0..parts).all(|part| {
        send(ServerMessage::QuestList(QuestList {
            part,
            parts,
            records: records
                .by_ref()
                .take(1024)
                .map(|(&id, &record)| state::wire(id, record))
                .collect(),
        }))
    })
}

impl Zone {
    pub(in crate::zone) fn quest_kill_event(&mut self, event: &KillEvent) {
        let Victim::Npc { template, .. } = event.victim else {
            return;
        };
        let quests = &self.simulation.data.quests;
        if quests.entries.is_empty() || event.damage_list.is_empty() {
            return;
        }
        let mut credited: BTreeSet<_> = event.damage_list.iter().map(|&(id, _)| id).collect();
        if quests.config.party_credit
            && let Some(parties) = self.simulation.parties(self.world)
        {
            let range = quests.config.share_range;
            let mut seen = BTreeSet::new();
            for party in parties.party_snapshots(credited.iter().copied()).into_values() {
                if seen.insert(party.id) {
                    credited.extend(party.members.into_iter().filter_map(|member| {
                        let player = self.resident_in_zone(CharId(member.id))?;
                        (player.alive()
                            && !player.frozen
                            && distance(event.position, player.spawn.position) <= range)
                            .then_some(CharId(member.id))
                    }));
                }
            }
        }
        for character in credited {
            if let Some(player) = self.resident_in_zone(character).filter(|player| !player.frozen) {
                player.session.live().quest_kills.push(template);
                self.drain_quest_kills(character);
            } else {
                self.simulation
                    .deliver_quest_kill(self.world, character, template);
            }
        }
    }

    pub(in crate::zone) fn drain_quest_kills(&mut self, character: CharId) {
        let Some(player) = self.resident_in_zone(character).filter(|player| !player.frozen) else {
            return;
        };
        let entity = player.spawn.id;
        let kills = std::mem::take(&mut player.session.live().quest_kills);
        for template in kills {
            self.queue_quest(entity, None, Work::Kill { template });
        }
    }

    pub(in crate::zone) fn quest_request(&mut self, entity: EntityId, request: QuestRequest) {
        let npc = self
            .residents
            .get(&entity)
            .and_then(|player| player.dialogue.npc)
            .filter(|&npc| request.npc.is_none_or(|requested| requested == npc));
        self.queue_quest(
            entity,
            npc,
            Work::Request {
                seq: Some(request.seq),
                action: request.action,
                quest: request.quest,
                pick: request.pick,
                session_required: true,
            },
        );
    }

    pub(super) fn quest_answer(
        &mut self,
        entity: EntityId,
        npc: Option<EntityId>,
        action: QuestAction,
        quest: u32,
        pick: Option<u8>,
    ) {
        self.queue_quest(
            entity,
            npc,
            Work::Request {
                seq: None,
                action,
                quest,
                pick,
                session_required: npc.is_some(),
            },
        );
    }

    pub(in crate::zone) fn automatic_quest(&mut self, entity: EntityId) {
        if !self.simulation.data.quests.automatic.is_empty() {
            self.queue_quest(entity, None, Work::Automatic);
        }
    }

    pub(in crate::zone) fn event_quest_list(&mut self, entity: EntityId, npc: EntityId, first: bool) -> bool {
        let Some(player) = self.residents.get(&entity) else {
            return false;
        };
        let Some(template) = self.npcs.entities.get(&npc).map(|npc| npc.template) else {
            return false;
        };
        let data = &self.simulation.data;
        let config = &data.events;
        if first
            && match config.quest_first {
                QuestFirst::Always => false,
                QuestFirst::Never => true,
                QuestFirst::Pending => !player.character.state.events.quests.iter().any(|(id, record)| {
                    record.status == QuestStatus::Ready
                        && data
                            .quests
                            .entries
                            .get(id)
                            .and_then(|quest| quest.step(record.step, record.variant))
                            .and_then(|step| step.npc)
                            == Some(template)
                }),
            }
        {
            return false;
        }
        let Some((ids, message)) = self.npc_quest_list(player, template, npc) else {
            return false;
        };
        let more = message.more;
        self.open_event_session(entity, npc);
        if let [id] = ids.as_slice()
            && !more
        {
            self.show_quest(entity, npc, *id);
            return true;
        }
        if let Some(player) = self.residents.get_mut(&entity) {
            player.dialogue.clear_active();
            player.dialogue.quest_list = Some(List { ids, more });
            player
                .output
                .send(Role::World, ServerMessage::NpcQuestList(message));
        }
        true
    }

    /// NQS-005's quest list of the NPC template `template` for `player`, addressed to `npc`: the
    /// relevant quest ids and the `NpcQuestList`. None when no quest is relevant or the template
    /// is unknown.
    fn npc_quest_list(
        &self,
        player: &Resident,
        template: u32,
        npc: EntityId,
    ) -> Option<(Vec<u32>, NpcQuestList)> {
        let data = &self.simulation.data;
        let config = &data.events;
        let ids = self.relevant_quests(player, template);
        if ids.is_empty() {
            return None;
        }
        let npc_data = data.npc(template)?;
        let another_talk = match npc_data.combat.talk {
            NpcTalk::Quests => npc_data.combat.talk_arg != 0,
            NpcTalk::None => false,
            _ => true,
        };
        let more = config.quest_more && another_talk;
        let text = npc_data
            .combat
            .quest_text
            .unwrap_or(&config.quest_text)
            .to_owned();
        let title = npc_data.combat.dialogue_title.map(str::to_owned);
        let quests = ids
            .iter()
            .map(|&quest| NpcQuest {
                quest,
                status: player
                    .character
                    .state
                    .events
                    .quests
                    .get(&quest)
                    .map(|record| state::wire_status(record.status)),
            })
            .collect();
        let message = NpcQuestList {
            npc,
            title,
            text,
            args: Vec::new(),
            quests,
            more,
        };
        Some((ids, message))
    }

    /// Sends the character at `entity` the NPC-less quest list of the NPC template `template`
    /// for the capture replay (REF-020A): NQS-005's list as an NPC of that template would send
    /// it, addressed to NPC 0 (none, as `ClassChangeOffer`'s NPC-less offer). No NPC session
    /// opens, so a choice from it is ignored (NQS-006), and it is sent even for a single quest.
    #[cfg(feature = "test-hooks")]
    pub(in crate::zone) fn npcless_quest_list(
        &self,
        entity: EntityId,
        template: u32,
    ) -> Result<(), crate::zone::ZoneError> {
        use crate::zone::ZoneError;
        let player = self.residents.get(&entity).ok_or(ZoneError::Missing)?;
        if self.simulation.data.npc(template).is_none() {
            return Err(ZoneError::NpcTemplate);
        }
        let (_, message) = self
            .npc_quest_list(player, template, 0)
            .ok_or(ZoneError::GmArgument("no quest is relevant for that greeting"))?;
        player
            .output
            .send(Role::World, ServerMessage::NpcQuestList(message))
            .then_some(())
            .ok_or(ZoneError::Outbound)
    }

    pub(in crate::zone) fn event_quest_choose(&mut self, entity: EntityId, request: NpcQuestChoose) {
        let Some(player) = self.residents.get(&entity).filter(|player| {
            player.alive()
                && !player.inventory.trading()
                && player.dialogue.npc == Some(request.npc)
                && self.npc_in_range(player, request.npc)
        }) else {
            return;
        };
        let Some(list) = &player.dialogue.quest_list else {
            return;
        };
        let Some(template) = self.npcs.entities.get(&request.npc).map(|npc| npc.template) else {
            return;
        };
        if if request.quest == 0 {
            !list.more
        } else {
            !list.ids.contains(&request.quest)
                || !self.relevant_quests(player, template).contains(&request.quest)
        } {
            return;
        }
        let character = player.character.id;
        if let Some(player) = self.residents.get_mut(&entity) {
            player.dialogue.quest_list = None;
        }
        if request.quest == 0 {
            self.dispatch_npc_talk(character, entity, request.npc, true);
        } else {
            self.show_quest(entity, request.npc, request.quest);
        }
    }

    fn relevant_quests(&self, player: &Resident, template: u32) -> Vec<u32> {
        let character = &player.character;
        let data = &self.simulation.data;
        let now = state::now(&self.simulation);
        let records = &character.state.events.quests;
        let mut ids = BTreeSet::new();
        for &id in data.quests.givers.get(&template).into_iter().flatten() {
            if let Some(quest) = data.quests.entries.get(&id)
                && state::giver_matches(data, character, quest, template)
                && (records
                    .get(&id)
                    .is_some_and(|record| record.status == QuestStatus::Available)
                    || (!quest.hidden
                        && state::start_variant(data, character, quest, id, false, now).is_ok()))
            {
                ids.insert((quest.list_order, id));
            }
        }
        for (&id, record) in records {
            let Some(quest) = data.quests.entries.get(&id) else {
                continue;
            };
            let relevant = match record.status {
                QuestStatus::Active | QuestStatus::Ready => {
                    quest.step(record.step, record.variant).and_then(|step| step.npc) == Some(template)
                }
                QuestStatus::Done if data.quests.config.npc_list_done => {
                    state::terminal_step(data, character, quest, record)
                        .and_then(|(step, variant)| quest.step(step, variant))
                        .is_some_and(|step| {
                            step.done.is_some()
                                && step.npc.map_or_else(
                                    || state::giver_matches(data, character, quest, template),
                                    |npc| npc == template,
                                )
                        })
                }
                QuestStatus::Available | QuestStatus::Done => false,
            };
            if relevant {
                ids.insert((quest.list_order, id));
            }
        }
        ids.into_iter().take(32).map(|(_, id)| id).collect()
    }

    fn show_quest(&mut self, entity: EntityId, npc: EntityId, id: u32) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let data = &self.simulation.data;
        let Some(quest) = data.quests.entries.get(&id) else {
            return;
        };
        let record = player.character.state.events.quests.get(&id);
        let eligible = state::start_variant(
            data,
            &player.character,
            quest,
            id,
            false,
            state::now(&self.simulation),
        )
        .ok();
        let offer = eligible.is_some() || record.is_none_or(|record| record.status == QuestStatus::Available);
        if offer && let Some(event) = quest.scripts.offer {
            self.start_event(entity, Some(npc), event, Trigger::Talk);
            return;
        }
        let (step, variant) = if offer {
            (
                1,
                eligible
                    .or_else(|| state::variant(data, &player.character, quest, 1, false))
                    .unwrap_or_default(),
            )
        } else if let Some(step) = record.and_then(|record| match record.status {
            QuestStatus::Done => state::terminal_step(data, &player.character, quest, record),
            _ => Some((record.step, record.variant)),
        }) {
            step
        } else {
            return;
        };
        let row = quest.step(step, variant);
        let template = self.npcs.entities.get(&npc).map(|npc| npc.template);
        let config = &data.quests.config;
        let mut style = DialogStyle::Viewer;
        let mut choices = Vec::new();
        let mut replies = Vec::new();
        let text = if offer {
            if eligible.is_some() {
                choices.push(label(&config.accept));
                replies.push(Choice::QuestStart(id));
            }
            row.and_then(|row| row.offer.as_deref())
        } else {
            let status = record.map(|record| record.status);
            if let (Some(row), Some(record)) = (row, record)
                && (!config.complete_needs_npc || row.npc.is_none_or(|id| Some(id) == template))
                && (record.status == QuestStatus::Ready
                    || (record.status == QuestStatus::Active
                        && !row.auto_ready
                        && state::met(
                            &self.simulation.inventory,
                            &from_slots(&player.character.state.inventory),
                            player.character.state.money,
                            row,
                            record,
                        )))
            {
                if row.rewards.iter().any(|reward| reward.pick) {
                    style = DialogStyle::ViewerPick;
                }
                choices.push(label(&config.complete));
                replies.push(Choice::QuestComplete(id));
            }
            row.and_then(|row| match status {
                Some(QuestStatus::Active) => row.active.as_deref(),
                Some(QuestStatus::Ready) => row.ready.as_deref(),
                Some(QuestStatus::Done) => row.done.as_deref(),
                _ => None,
            })
        };
        self.send_dialogue(
            entity,
            NpcDialog {
                npc: Some(npc),
                token: 0,
                style,
                window: None,
                title: None,
                text: dialogue_text(quest, text),
                args: Vec::new(),
                portrait: portrait(quest, row),
                choices,
                quest: Some(DialogQuest {
                    quest: id,
                    step,
                    variant,
                }),
                close_after: None,
                sound: 0,
                fallback_title: None,
            },
            replies,
        );
    }
}

pub(in crate::zone) fn store_offline_kills(
    simulation: &Simulation,
    world: WorldId,
    character: CharId,
    templates: &[u32],
) -> bool {
    let data = simulation.data.clone();
    let inventory = simulation.inventory.clone();
    let templates = templates.to_vec();
    let update: Box<cs_storage::UpdateQuestRecords> = Box::new(move |slots, money, records| {
        let places = from_slots(slots);
        let mut changed = false;
        for &template in &templates {
            changed |= state::kill_progress(&data, &inventory, &places, money, records, template, |_| {});
        }
        changed
    });
    match simulation.storage.update_quest_records(character, world, update) {
        Ok(reply) => {
            tokio::spawn(async move {
                if let Err(error) = reply.await {
                    tracing::warn!(%character, %error, "could not save offline quest kill credit");
                }
            });
        }
        Err(cs_storage::EnqueueError::QueueFull) => return false,
        Err(error) => tracing::warn!(%character, %error, "could not enqueue offline quest kill credit"),
    }
    true
}

impl Run<'_> {
    fn automatic_offer(&mut self) {
        if !self.player.alive() || self.player.inventory.trading() {
            return;
        }
        let data = &self.zone.simulation.data;
        let now = state::now(&self.zone.simulation);
        let level = self.character.state.level;
        let locked_by = data.quests.config.offer_requires.and_then(|(quest, status)| {
            let matches = self
                .character
                .state
                .events
                .quests
                .get(&quest)
                .is_some_and(|record| record.status == status);
            (!matches).then_some(quest)
        });
        let mut live = self.player.session.live();
        let next = data
            .quests
            .automatic
            .iter()
            .copied()
            .filter(|&id| locked_by.is_none_or(|quest| quest == id))
            .filter(|id| !live.offered_quests.contains(id))
            .find_map(|id| {
                let quest = data.quests.entries.get(&id)?;
                if data.quests.config.offer_below != 0
                    && quest.level_min < level.saturating_sub(data.quests.config.offer_below)
                {
                    return None;
                }
                state::start_variant(data, &self.character, quest, id, false, now)
                    .ok()
                    .map(|variant| (id, quest, variant))
            });
        let Some((id, quest, variant)) = next else { return };
        live.offered_quests.insert(id);
        drop(live);
        match quest.offer.mode {
            Auto::Start => {
                let _ = self.quest_start(id, false, false, 0);
            }
            Auto::Popup => {
                if let Some(event) = quest.scripts.offer {
                    self.event(event, 1);
                    return;
                }
                let row = quest.step(1, variant);
                self.effects.push(Effect::Dialogue(
                    NpcDialog {
                        npc: None,
                        token: 0,
                        style: DialogStyle::Popup,
                        window: None,
                        title: None,
                        // NQS-051 (Q-1495): `offer_text`, else the summary, else the title.
                        text: dialogue_text(quest, quest.offer.text.as_deref()),
                        args: Vec::new(),
                        portrait: portrait(quest, row),
                        choices: vec![
                            label(&data.quests.config.accept),
                            label(&data.quests.config.decline),
                        ],
                        quest: Some(DialogQuest {
                            quest: id,
                            step: 1,
                            variant,
                        }),
                        close_after: quest.offer.close,
                        sound: quest.offer.sound,
                        fallback_title: None,
                    },
                    vec![Choice::QuestStart(id), Choice::Close],
                ));
            }
            Auto::None => {}
        }
    }
}

fn label(text: &str) -> DialogChoice {
    DialogChoice {
        label: text.to_owned(),
        args: Vec::new(),
    }
}

fn dialogue_text(quest: &Quest, text: Option<&str>) -> String {
    text.or(quest.summary.as_deref())
        .unwrap_or(&quest.title)
        .to_owned()
}

fn portrait(quest: &Quest, step: Option<&Step>) -> u32 {
    step.map(|row| row.portrait)
        .filter(|&portrait| portrait != 0)
        .unwrap_or(quest.portrait)
}
