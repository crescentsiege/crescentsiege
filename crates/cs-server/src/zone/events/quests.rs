//! Quest journal, NPC choices and automatic offers.

mod run;
mod state;

use std::collections::{BTreeMap, BTreeSet};

use cs_proto::{
    DialogChoice, DialogQuest, DialogStyle, EntityId, NpcDialog, NpcQuest, NpcQuestChoose, NpcQuestList,
    QuestAction, QuestCode, QuestList, QuestRequest, Role, ServerMessage,
};
use cs_storage::{CharId, QuestRecord, QuestStatus, WorldId};

use super::{Effect, Run, Trigger, Zone, dialogue::Choice};
use crate::{
    data::{
        NpcTalk,
        events::QuestFirst,
        quests::{Auto, Step},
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
#[cfg(feature = "test-hooks")]
pub(in crate::zone) use state::kill_readiness;

pub(in crate::zone) struct List {
    ids: Vec<u32>,
    more: bool,
}

/// The tracing target of NQS-005's list diagnostics: why an NPC's quest list leaves out a quest
/// its `givers` index names (`debug`).
pub(crate) const LIST_TARGET: &str = "cs_server::quest_list";

/// The most entries the NPC-less replay list holds: 32 in `NpcQuestList.quests`, the rest in
/// `extra` (REF-020A, Q-1828).
#[cfg(feature = "test-hooks")]
const NPCLESS_LIST_MAX: usize = 64;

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
        if tracing::enabled!(target: LIST_TARGET, tracing::Level::DEBUG) {
            self.log_left_out(player, template, &ids);
        }
        if ids.is_empty() {
            return None;
        }
        let npc_data = data.npc(template)?;
        // Q-2192: the spawn's own `talk_arg` replaces the template's; its 0 leaves no other talk.
        let own = self.spawn_talk_arg(npc);
        let another_talk = match npc_data.combat.talk {
            NpcTalk::Quests => own.unwrap_or(npc_data.combat.talk_arg) != 0,
            NpcTalk::Event | NpcTalk::WarpList => own != Some(0),
            NpcTalk::None => false,
            _ => true,
        };
        let more = config.quest_more && another_talk;
        // Q-2201: a fitting giver entry's `text` of the listed quests, else the template's.
        let text = state::giver_list_text(data, &player.character, &ids, template)
            .map_or_else(|| quest_text(data, template), str::to_owned);
        let title = npc_data.combat.dialogue_title.map(str::to_owned);
        // Q-1938: the template's `quest_portrait` in the trailing block; 0 (none) is left out.
        let portrait = npc_data.combat.quest_portrait;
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
            extra: None,
            portrait: (portrait != 0).then_some(portrait),
        };
        Some((ids, message))
    }

    /// Sends the character at `entity` the capture replay's list for no particular NPC (REF-020A,
    /// Q-1760, Q-1828; [`Self::npcless_entries`]), addressed to NPC 0 (none, as
    /// `ClassChangeOffer`'s NPC-less offer): its first 32 entries in `quests`, the rest in
    /// `extra`. The text is `text` (a string key) when given, else the NPC template `greeting`'s
    /// `quest_text` (NQS-001); no title and no `more`. No NPC session opens, so a choice from it
    /// is ignored (NQS-006), and it is sent even for a single entry. Refused when it would be
    /// empty.
    #[cfg(feature = "test-hooks")]
    pub(in crate::zone) fn npcless_quest_list(
        &self,
        entity: EntityId,
        greeting: u32,
        text: Option<String>,
    ) -> Result<(), crate::zone::ZoneError> {
        use crate::zone::ZoneError;
        let player = self.residents.get(&entity).ok_or(ZoneError::Missing)?;
        let data = &self.simulation.data;
        if data.npc(greeting).is_none() {
            return Err(ZoneError::NpcTemplate);
        }
        let mut quests = self.npcless_entries(player);
        if quests.is_empty() {
            return Err(ZoneError::GmArgument("no quest is listed for the character"));
        }
        let extra = quests.split_off(quests.len().min(32));
        let message = NpcQuestList {
            npc: 0,
            title: None,
            text: text.unwrap_or_else(|| quest_text(data, greeting)),
            args: Vec::new(),
            quests,
            more: false,
            extra: (!extra.is_empty()).then_some(extra),
            portrait: None,
        };
        player
            .output
            .send(Role::World, ServerMessage::NpcQuestList(message))
            .then_some(())
            .ok_or(ZoneError::Outbound)
    }

    /// The entries of the list the replay sends for no particular NPC (REF-020A, Q-1828, as the
    /// legacy client builds it for every NPC's offers): one per `giver` entry whose `nations` and
    /// `classes` fit the character (Q-1142), in `list_order` then quest id then entry order (Q-1833), repeats not
    /// merged, at most [`NPCLESS_LIST_MAX`]. A quest is listed when it is not `done` and either
    /// has a record (`available`, `active` or `ready`) or the character meets its `level_min`:
    /// level above it, or equal with experience at least `experience_min`. Each entry carries the
    /// record's status.
    #[cfg(feature = "test-hooks")]
    fn npcless_entries(&self, player: &Resident) -> Vec<NpcQuest> {
        let character = &player.character;
        let data = &self.simulation.data;
        let (level, experience) = (character.state.level, character.state.experience);
        let mut entries = Vec::new();
        // Q-1833: in `list_order` (MAP-545: the legacy helper rows' order), then quest id.
        let mut quests: Vec<_> = data.quests.entries.iter().collect();
        quests.sort_by_key(|&(&id, quest)| (quest.list_order, id));
        for (&id, quest) in quests {
            let record = character.state.events.quests.get(&id);
            let listed = match record {
                Some(record) => record.status != QuestStatus::Done,
                None => {
                    level > quest.level_min
                        || (level == quest.level_min && experience >= quest.experience_min)
                }
            };
            if !listed {
                continue;
            }
            let status = record.map(|record| state::wire_status(record.status));
            for giver in &quest.givers {
                if !state::giver_entry_fits(data, character, giver) {
                    continue;
                }
                if entries.len() == NPCLESS_LIST_MAX {
                    return entries;
                }
                entries.push(NpcQuest { quest: id, status });
            }
        }
        entries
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

    /// NQS-005's relevant quests of the NPC template `template` for `player`, in `list_order` (the
    /// fitting giver entry's, else the quest's, Q-2200) then id order, at most 32 distinct ones.
    fn relevant_quests(&self, player: &Resident, template: u32) -> Vec<u32> {
        let character = &player.character;
        let data = &self.simulation.data;
        let now = state::now(&self.simulation);
        let records = &character.state.events.quests;
        // Q-2200: a quest offered here sorts by its fitting giver entry's `list_order`; one listed only
        // from its own record by the quest's. The giver's key is kept when both apply.
        let mut orders = BTreeMap::new();
        for &id in data.quests.givers.get(&template).into_iter().flatten() {
            if let Some(quest) = data.quests.entries.get(&id)
                && state::giver_matches(data, character, quest, template)
                && (records
                    .get(&id)
                    .is_some_and(|record| record.status == QuestStatus::Available)
                    || (!quest.hidden
                        && state::start_variant(data, character, quest, id, false, now).is_ok()))
            {
                orders.insert(id, state::giver_list_order(data, character, quest, template));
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
                orders.entry(id).or_insert(quest.list_order);
            }
        }
        let ids = orders
            .into_iter()
            .map(|(id, order)| (order, id))
            .collect::<BTreeSet<_>>();
        ids.into_iter().take(32).map(|(_, id)| id).collect()
    }

    /// NQS-005 diagnostics: one `debug` line on [`LIST_TARGET`] for each quest the `givers` index
    /// names for `template` that `listed` (its [`Self::relevant_quests`]) leaves out, with the
    /// first reason, in the order that function tests them. Called only when that level is on.
    fn log_left_out(&self, player: &Resident, template: u32, listed: &[u32]) {
        let character = &player.character;
        let data = &self.simulation.data;
        tracing::debug!(
            target: LIST_TARGET,
            character = character.id.0,
            template,
            candidates = data.quests.givers.get(&template).map_or(0, Vec::len),
            listed = ?listed,
            "quest list built"
        );
        let now = state::now(&self.simulation);
        let class = character.class;
        let line = state::class_line(data, class).map_or_else(|| "none".to_owned(), |line| line.to_string());
        for &id in data.quests.givers.get(&template).into_iter().flatten() {
            if listed.contains(&id) {
                continue;
            }
            let Some(quest) = data.quests.entries.get(&id) else {
                tracing::debug!(target: LIST_TARGET, quest = id, template, reason = "unknown", "quest list leaves out a quest");
                continue;
            };
            if !state::giver_matches(data, character, quest, template) {
                let entries = quest
                    .givers
                    .iter()
                    .filter(|giver| giver.template == template)
                    .map(|giver| {
                        let filters = &giver.filters;
                        format!(
                            "classes={:?} races={:?} nations={:?} fails {}",
                            filters.classes,
                            filters.races,
                            filters.nations,
                            state::misses(data, character, filters)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                tracing::debug!(
                    target: LIST_TARGET,
                    quest = id,
                    template,
                    reason = "giver",
                    class,
                    line = %line,
                    race = character.race,
                    nation = character.nation,
                    entries = %entries,
                    "quest list leaves out a quest"
                );
                continue;
            }
            let available = character
                .state
                .events
                .quests
                .get(&id)
                .is_some_and(|record| record.status == QuestStatus::Available);
            if !available && quest.hidden {
                tracing::debug!(target: LIST_TARGET, quest = id, template, reason = "hidden", "quest list leaves out a quest");
                continue;
            }
            match (
                available,
                state::start_variant(data, character, quest, id, false, now),
            ) {
                (false, Err(QuestCode::Class)) if state::misses(data, character, &quest.filters).any() => {
                    tracing::debug!(
                        target: LIST_TARGET,
                        quest = id,
                        template,
                        reason = "start_variant",
                        code = ?QuestCode::Class,
                        scope = "quest",
                        fails = %state::misses(data, character, &quest.filters),
                        classes = ?quest.filters.classes,
                        races = ?quest.filters.races,
                        class,
                        line = %line,
                        race = character.race,
                        "quest list leaves out a quest"
                    );
                }
                (false, Err(QuestCode::Class)) => {
                    let variants = quest.steps.get(&1);
                    let fails = variants
                        .into_iter()
                        .flatten()
                        .map(|(variant, step)| {
                            format!(
                                "{variant}: classes={:?} races={:?} nations={:?} fails {}",
                                step.filters.classes,
                                step.filters.races,
                                step.filters.nations,
                                state::misses(data, character, &step.filters)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    tracing::debug!(
                        target: LIST_TARGET,
                        quest = id,
                        template,
                        reason = "start_variant",
                        code = ?QuestCode::Class,
                        scope = "variant",
                        variants = variants.map_or(0, BTreeMap::len),
                        class,
                        line = %line,
                        race = character.race,
                        nation = character.nation,
                        fails = %fails,
                        "quest list leaves out a quest"
                    );
                }
                (false, Err(code)) => {
                    tracing::debug!(
                        target: LIST_TARGET,
                        quest = id,
                        template,
                        reason = "start_variant",
                        code = ?code,
                        level = character.state.level,
                        level_min = quest.level_min,
                        level_max = quest.level_max,
                        "quest list leaves out a quest"
                    );
                }
                // It passed: the list holds 32 quests before it (NQS-005).
                (true, _) | (false, Ok(_)) => {
                    tracing::debug!(
                        target: LIST_TARGET,
                        quest = id,
                        template,
                        reason = "over_32",
                        // Q-2200: the key it sorted by, its fitting giver entry's or its own.
                        list_order = state::giver_list_order(data, character, quest, template),
                        "quest list leaves out a quest"
                    );
                }
            }
        }
    }

    fn show_quest(&mut self, entity: EntityId, npc: EntityId, id: u32) {
        self.show_quest_offer(entity, npc, id, true);
    }

    /// [`Self::show_quest`]; with `script` false, an offer is the built-in one even when the quest has an
    /// `offer_event` (NQS-041: that event's conditions failed and it has no `else`, Q-1935).
    pub(super) fn show_quest_offer(&mut self, entity: EntityId, npc: EntityId, id: u32, script: bool) {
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
        if offer
            && script
            && let Some(event) = quest.scripts.offer
        {
            self.start_event(entity, Some(npc), event, Trigger::Offer(id));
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
        // Q-2620: the texts and portrait of the giver entry that fits the character, else the quest's.
        let shown = state::shown(data, &player.character, quest);
        let template = self.npcs.entities.get(&npc).map(|npc| npc.template);
        let config = &data.quests.config;
        let mut style = DialogStyle::Viewer;
        let mut choices = Vec::new();
        let mut replies = Vec::new();
        let text = if offer {
            if eligible.is_some() {
                // Q-1946: `quests.label_npc_accept` labels the start choice when set, and a set
                // `quests.label_npc_decline` adds a decline choice after it that closes the dialogue.
                choices.push(label(config.npc_accept.as_deref().unwrap_or(&config.accept)));
                replies.push(Choice::QuestStart(id));
                if let Some(decline) = &config.npc_decline {
                    choices.push(label(decline));
                    replies.push(Choice::Close);
                }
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
                text: dialogue_text(shown, text),
                args: Vec::new(),
                portrait: portrait(shown, row),
                choices,
                quest: Some(DialogQuest {
                    quest: id,
                    step,
                    variant,
                }),
                close_after: None,
                sound: 0,
                fallback_title: None,
                pages: None,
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
        let zone = self.zone;
        let data = &zone.simulation.data;
        let now = state::now(&zone.simulation);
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
                // NQS-041 (Q-1935): an `offer_event` that declines leaves the built-in popup.
                if let Some(event) = quest.scripts.offer
                    && self.event_unless_declined(event, 1).is_some()
                {
                    return;
                }
                let row = quest.step(1, variant);
                // NQS-051 (Q-2620): the summary, title and portrait of the first giver entry, by
                // `list_order`, that fits the character where it gives them, else the quest's.
                let shown = state::shown(data, &self.character, quest);
                self.effects.push(Effect::Dialogue(
                    NpcDialog {
                        npc: None,
                        token: 0,
                        style: DialogStyle::Popup,
                        window: None,
                        title: None,
                        // NQS-051 (Q-1495): `offer_text`, else the summary, else the title.
                        text: dialogue_text(shown, quest.offer.text.as_deref()),
                        args: Vec::new(),
                        portrait: portrait(shown, row),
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
                        pages: None,
                    },
                    vec![Choice::QuestStart(id), Choice::Close],
                ));
            }
            Auto::None => {}
        }
    }
}

/// The line above the NPC template `template`'s quest list: its `quest_text`, else
/// `quests.npc_text` (NQS-001).
fn quest_text(data: &crate::data::ServerData, template: u32) -> String {
    data.npc(template)
        .and_then(|npc| npc.combat.quest_text)
        .unwrap_or(&data.events.quest_text)
        .to_owned()
}

fn label(text: &str) -> DialogChoice {
    DialogChoice {
        label: text.to_owned(),
        args: Vec::new(),
    }
}

/// A quest dialogue's text (NQS-048, NQS-051, Q-1495): `text`, else the summary, else the title,
/// both as `shown` gives them (Q-2620).
fn dialogue_text(shown: state::Shown<'_>, text: Option<&str>) -> String {
    text.or(shown.summary).unwrap_or(shown.title).to_owned()
}

/// A quest dialogue's portrait (NQS-042): the step's, else (0) the quest's as `shown` gives it, the
/// fitting giver entry's where it gives one (Q-2620).
fn portrait(shown: state::Shown<'_>, step: Option<&Step>) -> u32 {
    step.map(|row| row.portrait)
        .filter(|&portrait| portrait != 0)
        .unwrap_or(shown.portrait)
}
