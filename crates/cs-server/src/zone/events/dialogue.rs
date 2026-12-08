use std::collections::{BTreeMap, VecDeque};

use cs_formats::strings::player::TextLimits;
use cs_proto::{
    DialogCloseReason, DialogStyle, EntityId, NpcAnswer, NpcDialog, NpcDialogClose, NpcPrompt,
    NpcPromptAnswer, PromptKind, Role, ServerMessage,
};
use tokio::time::Instant;

use super::{Trigger, Zone};
use crate::zone::Resident;

#[derive(Clone, Debug, Default)]
pub(in crate::zone) enum Answer {
    #[default]
    None,
    Number(i64),
    Text(String),
}

#[derive(Clone, Copy)]
pub(in crate::zone) enum Choice {
    Close,
    Event(u32),
    QuestStart(u32),
    QuestComplete(u32),
}

#[derive(Clone)]
enum Reply {
    Choices(Vec<Choice>),
    Prompt {
        kind: PromptKind,
        min: i64,
        max: i64,
        max_len: u8,
        event: u32,
    },
}

struct Token {
    npc: Option<EntityId>,
    deadline: Instant,
    reply: Reply,
}

#[derive(Default)]
pub(in crate::zone) struct Dialogue {
    pub(in crate::zone) npc: Option<EntityId>,
    active: Option<u32>,
    pub(in crate::zone) quest_list: Option<super::quests::List>,
    popups: VecDeque<u32>,
    live: BTreeMap<u32, Token>,
}

impl Dialogue {
    fn remove(&mut self, token: u32) -> Option<Token> {
        let entry = self.live.remove(&token)?;
        if self.active == Some(token) {
            self.active = None;
        }
        self.popups.retain(|&popup| popup != token);
        Some(entry)
    }

    fn add(&mut self, token: u32, entry: Token, popup: bool, max_popups: usize) -> Option<u32> {
        if popup {
            let evicted = if self.popups.len() >= max_popups {
                self.popups.pop_front()
            } else {
                None
            };
            self.popups.push_back(token);
            if let Some(evicted) = evicted {
                self.live.remove(&evicted);
            }
            self.live.insert(token, entry);
            evicted
        } else {
            if let Some(old) = self.active.replace(token) {
                self.live.remove(&old);
            }
            self.live.insert(token, entry);
            None
        }
    }

    pub(in crate::zone) fn has_window(&self) -> bool {
        self.active.is_some()
            || self.quest_list.is_some()
            || self
                .popups
                .iter()
                .any(|token| self.live.get(token).is_some_and(|entry| entry.npc.is_some()))
    }

    pub(super) fn clear_active(&mut self) {
        if let Some(token) = self.active.take() {
            self.live.remove(&token);
        }
        self.quest_list = None;
    }

    fn expired(&self, now: Instant) -> Vec<u32> {
        self.live
            .iter()
            .filter_map(|(&token, entry)| (entry.deadline <= now).then_some(token))
            .collect()
    }
}

impl Resident {
    pub(in crate::zone) fn close_dialogue_session(&mut self, reason: Option<DialogCloseReason>) {
        if let Some(npc) = self.dialogue.npc.take() {
            let list = self
                .dialogue
                .quest_list
                .take()
                .map(|_| cs_proto::NpcWindow::Quests);
            if let Some(window) = list
                && let Some(reason) = reason
            {
                let code = match reason {
                    DialogCloseReason::Dead => Some(cs_proto::ItemCode::Dead),
                    DialogCloseReason::TooFar => Some(cs_proto::ItemCode::TooFar),
                    _ => None,
                };
                self.output.send(
                    Role::World,
                    ServerMessage::NpcWindowClose(cs_proto::NpcWindowClose {
                        npc,
                        window,
                        code,
                        detail: None,
                    }),
                );
            }
            let tokens: Vec<_> = self
                .dialogue
                .live
                .iter()
                .filter_map(|(&token, entry)| (entry.npc == Some(npc)).then_some(token))
                .collect();
            for token in tokens {
                self.dialogue.remove(token);
                if let Some(reason) = reason {
                    self.send_dialogue_close(token, reason);
                }
            }
        }
    }

    /// Death closes the NPC session at once (NQS-003). Tokens tied to no NPC stay live: a dead
    /// character's answers to them are dropped and may be sent again after a respawn (NQS-007).
    pub(in crate::zone) fn close_on_death(&mut self) {
        self.close_dialogue_session(Some(DialogCloseReason::Dead));
        let tokens: Vec<_> = self
            .dialogue
            .live
            .iter()
            .filter_map(|(&token, entry)| entry.npc.is_some().then_some(token))
            .collect();
        for token in tokens {
            self.dialogue.remove(token);
            self.send_dialogue_close(token, DialogCloseReason::Dead);
        }
        self.dialogue.npc = None;
        self.dialogue.quest_list = None;
    }

    fn send_dialogue_close(&self, token: u32, reason: DialogCloseReason) {
        self.output.send(
            Role::World,
            ServerMessage::NpcDialogClose(NpcDialogClose { token, reason }),
        );
    }

    fn expire_dialogues(&mut self, now: Instant) {
        for token in self.dialogue.expired(now) {
            self.dialogue.remove(token);
            self.send_dialogue_close(token, DialogCloseReason::Timeout);
        }
    }
}

impl Zone {
    pub(in crate::zone) fn open_event_session(&mut self, entity: EntityId, npc: EntityId) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.close_mall(Some(cs_proto::ItemCode::Busy));
            player.close_npc_window(None);
            if player.dialogue.npc != Some(npc) {
                player.close_dialogue_session(Some(DialogCloseReason::Closed));
            }
            player.dialogue.npc = Some(npc);
        }
    }

    pub(super) fn send_dialogue(&mut self, entity: EntityId, mut message: NpcDialog, choices: Vec<Choice>) {
        let popup = message.style == DialogStyle::Popup;
        if let Some(npc) = message.npc {
            self.open_event_session(entity, npc);
        }
        // NQS-010 (Q-1503): the NPC's dialogue title goes beside the dialogue's own title.
        message.fallback_title = message
            .npc
            .and_then(|npc| self.npcs.entities.get(&npc))
            .and_then(|npc| self.simulation.data.npc(npc.template))
            .and_then(|npc| npc.combat.dialogue_title)
            .map(str::to_owned);
        let now = self.protection_clock();
        let Some(player) = self.residents.get_mut(&entity).filter(|player| player.alive()) else {
            return;
        };
        let Some(token) = player.output.next_interaction_token() else {
            return;
        };
        message.token = token;
        if !popup {
            player.dialogue.clear_active();
        }
        let settings = &self.simulation.data.events;
        let entry = Token {
            npc: message.npc,
            deadline: now + settings.timeout,
            reply: Reply::Choices(choices),
        };
        // The client sees this token until explicitly closed or it advances its queue.
        if let Some(evicted) = player.dialogue.add(token, entry, popup, settings.max_popups) {
            player.send_dialogue_close(evicted, DialogCloseReason::Closed);
        }
        player.output.send(Role::World, ServerMessage::NpcDialog(message));
    }

    pub(super) fn send_prompt(&mut self, entity: EntityId, mut message: NpcPrompt, event: u32) {
        if let Some(npc) = message.npc {
            self.open_event_session(entity, npc);
        }
        let now = self.protection_clock();
        let Some(player) = self.residents.get_mut(&entity).filter(|player| player.alive()) else {
            return;
        };
        let Some(token) = player.output.next_interaction_token() else {
            return;
        };
        message.token = token;
        player.dialogue.clear_active();
        player.session.live().event_answer = Answer::None;
        let reply = Reply::Prompt {
            kind: message.kind,
            min: message.min,
            max: message.max,
            max_len: message.max_len,
            event,
        };
        let settings = &self.simulation.data.events;
        player.dialogue.add(
            token,
            Token {
                npc: message.npc,
                deadline: now + settings.timeout,
                reply,
            },
            false,
            settings.max_popups,
        );
        player.output.send(Role::World, ServerMessage::NpcPrompt(message));
    }

    pub(in crate::zone) fn dialogue_close(&mut self, entity: EntityId, request: NpcDialogClose) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.dialogue.remove(request.token);
        }
    }

    pub(in crate::zone) fn dialogue_answer(&mut self, entity: EntityId, input: NpcAnswer) {
        self.accept_reply(
            entity,
            input.token,
            |reply| match reply {
                Reply::Choices(choices) => Some((*choices.get(usize::from(input.choice))?, None)),
                Reply::Prompt { .. } => None,
            },
            Trigger::Dialogue { pick: input.pick },
        );
    }

    pub(in crate::zone) fn prompt_answer(&mut self, entity: EntityId, input: NpcPromptAnswer) {
        self.accept_reply(
            entity,
            input.token,
            |reply| {
                let Reply::Prompt {
                    kind,
                    min,
                    max,
                    max_len,
                    event,
                } = *reply
                else {
                    return None;
                };
                let answer = match (kind, input.number, input.text) {
                    (PromptKind::Number, Some(value), None) if (min..=max).contains(&value) => {
                        Answer::Number(value)
                    }
                    (PromptKind::Text, None, Some(value)) => {
                        let value = TextLimits {
                            max_bytes: usize::MAX,
                            max_graphemes: usize::MAX,
                            allow_line_breaks: false,
                        }
                        .sanitize(&value);
                        if !(1..=usize::from(max_len)).contains(&value.len()) {
                            return None;
                        }
                        Answer::Text(value)
                    }
                    _ => return None,
                };
                Some((Choice::Event(event), Some(answer)))
            },
            Trigger::Prompt,
        );
    }

    fn accept_reply(
        &mut self,
        entity: EntityId,
        token: u32,
        check: impl FnOnce(&Reply) -> Option<(Choice, Option<Answer>)>,
        trigger: Trigger,
    ) {
        let now = self.protection_clock();
        let Some(player) = self.residents.get_mut(&entity).filter(|player| player.alive()) else {
            return;
        };
        player.expire_dialogues(now);
        let accepted = player
            .dialogue
            .live
            .get(&token)
            .filter(|entry| entry.npc.is_none() || entry.npc == player.dialogue.npc)
            .and_then(|entry| check(&entry.reply));
        if let Some((event, answer)) = accepted
            && let Some(entry) = player.dialogue.remove(token)
        {
            if let Some(answer) = answer {
                player.session.live().event_answer = answer;
            }
            match event {
                Choice::Event(id) => self.start_event(entity, entry.npc, id, trigger),
                Choice::QuestStart(id) => {
                    self.quest_answer(entity, entry.npc, cs_proto::QuestAction::Start, id, None)
                }
                Choice::QuestComplete(id) => {
                    let pick = if let Trigger::Dialogue { pick } = trigger {
                        pick
                    } else {
                        None
                    };
                    self.quest_answer(entity, entry.npc, cs_proto::QuestAction::Complete, id, pick);
                }
                Choice::Close => {}
            }
        } else {
            let mut live = player.session.live();
            live.invalid_event_answers = live.invalid_event_answers.saturating_add(1);
            tracing::debug!(character = %player.character.id, count = live.invalid_event_answers, "ignored event answer");
        }
    }

    pub(in crate::zone) fn tick_dialogues(&mut self, range_check: bool) {
        let now = self.protection_clock();
        if range_check {
            let close: Vec<_> = self
                .residents
                .iter()
                .filter_map(|(&entity, player)| {
                    let npc = player.dialogue.npc?;
                    if !player.alive() {
                        Some((entity, DialogCloseReason::Dead))
                    } else if !self.npc_in_range(player, npc) {
                        Some((entity, DialogCloseReason::TooFar))
                    } else {
                        None
                    }
                })
                .collect();
            for (entity, reason) in close {
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.close_dialogue_session(Some(reason));
                }
            }
        }
        for player in self.residents.values_mut() {
            player.expire_dialogues(now);
        }
    }
}
