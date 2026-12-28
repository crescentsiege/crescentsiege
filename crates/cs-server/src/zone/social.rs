//! Social requests run on the zone actor. Durable work is polled through the storage queue.

mod mail;
pub(super) mod rooms;

use std::collections::VecDeque;
use std::sync::PoisonError;
use std::time::Duration;

use cs_proto::{BlockList, ClientMessage, FriendList, ServerMessage, SocialAction, SocialCode};
use cs_storage::social::{Contact, ContactChange, ContactList, Request as Store, Response};
use cs_storage::world::WorldResponse;
use cs_storage::{CharId, GmLevel, StorageReply};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::social::{MailRecipient, Social, named_result, refusal, result};

use super::{Zone, ZoneSession};

pub(crate) enum Request {
    FriendList,
    Contact(ContactList, bool, String),
    Whisper(bool),
    MailList,
    MailRead(u64),
    MailSend(cs_proto::MailSend),
    MailTake(u64),
    MailDelete(Vec<u64>),
    Room(rooms::Request),
}

impl Request {
    pub(crate) fn is_social(message: &ClientMessage) -> bool {
        (0x0c10..=0x0c38).contains(&message.id())
    }

    pub(crate) fn from_client(message: ClientMessage) -> Option<Self> {
        use ClientMessage as C;
        use ContactList::{Blocks, Friends};
        use rooms::Request as Room;
        Some(match message {
            C::FriendListRequest(_) => Self::FriendList,
            C::FriendAdd(m) => Self::Contact(Friends, true, m.name),
            C::FriendRemove(m) => Self::Contact(Friends, false, m.name),
            C::BlockAdd(m) => Self::Contact(Blocks, true, m.name),
            C::BlockRemove(m) => Self::Contact(Blocks, false, m.name),
            C::MailListRequest(_) => Self::MailList,
            C::MailRead(m) => Self::MailRead(m.id),
            C::MailSend(m) => Self::MailSend(m),
            C::MailTake(m) => Self::MailTake(m.id),
            C::MailDelete(m) => Self::MailDelete(m.ids),
            C::RoomCreate(m) => Self::Room(Room::Create(m)),
            C::RoomEnter(m) => Self::Room(Room::Enter(m)),
            C::RoomLeave(_) => Self::Room(Room::Leave),
            C::RoomSetPassword(m) => Self::Room(Room::Password(m.password)),
            C::RoomKick(m) => Self::Room(Room::Kick(m.name)),
            C::RoomSay(m) => Self::Room(Room::Say(m.text)),
            _ => return None,
        })
    }
}

#[derive(Default)]
pub(super) struct Limits {
    contacts: Option<Instant>,
    blocks: Option<Instant>,
    friends_list: Option<Instant>,
    mail_list: Option<Instant>,
    mail_send: Option<Instant>,
    contact_pending: bool,
    mail_pending: bool,
    whisper_pending: Option<bool>,
    room_passwords: VecDeque<Instant>,
    room_spam: rooms::Spam,
}

/// Whether an action last counted at `last` may run again at `now`: outside its interval (CSS-175).
/// `now` is the world clock's [`instant`](crate::clock::WorldClock::instant), which `Harness::advance`
/// steps (TST-007).
pub(super) fn outside_interval(last: Option<Instant>, now: Instant, interval: Duration) -> bool {
    !last.is_some_and(|last| now.saturating_duration_since(last) < interval)
}

/// As [`outside_interval`], counting the attempt at `now` when it is admitted, whatever its outcome
/// (the data requests' intervals; a state-changing request counts only a change that succeeds, Q-1564).
pub(super) fn allow(last: &mut Option<Instant>, now: Instant, interval: Duration) -> bool {
    if !outside_interval(*last, now, interval) {
        return false;
    }
    *last = Some(now);
    true
}

pub(super) struct Pending {
    owner: ZoneSession,
    stage: Stage,
}

type Recipient = Result<MailRecipient, SocialCode>;

enum Stage {
    Contacts(ContactList, bool, SocialAction, StorageReply<WorldResponse>),
    Whisper(StorageReply<WorldResponse>),
    MailList(StorageReply<WorldResponse>),
    MailSend(cs_proto::MailSend, oneshot::Receiver<Recipient>),
    MailTake(StorageReply<WorldResponse>),
    Mail(mail::Write, StorageReply<WorldResponse>),
}

impl Zone {
    pub(super) fn social_request(&mut self, character: CharId, request: Request) {
        let Some(service) = self.simulation.social(self.world).cloned() else {
            return;
        };
        let Ok(entity) = self.entity(character) else {
            return;
        };
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        if player.frozen || player.warping {
            // CSS-110: a frozen or warping mail sender is answered `busy` (as `mail_player` would);
            // the other social requests of a resident in either state are dropped.
            if matches!(
                request,
                Request::MailRead(_) | Request::MailSend(_) | Request::MailTake(_) | Request::MailDelete(_)
            ) {
                player
                    .session
                    .send_clan(result(request.action(), SocialCode::Busy, Vec::new()));
            }
            return;
        }
        let owner = player.session.clone();
        let now = self.time.instant();
        let mut limits = owner.social_limits.lock().unwrap_or_else(PoisonError::into_inner);
        let settings = &service.settings;
        let stage = match request {
            Request::Room(request) => {
                drop(limits);
                self.room_request(entity, request, &settings.rooms);
                return;
            }
            Request::FriendList => {
                if allow(&mut limits.friends_list, now, settings.friends_list_interval) {
                    owner.send_clan(ServerMessage::FriendList(FriendList {
                        friends: service.friend_list(character),
                    }));
                } else {
                    owner.output.count_interaction_drop();
                    tracing::debug!(%character, "ignored friend list request inside its interval");
                }
                return;
            }
            Request::Contact(list, add, name) => {
                let pending = limits.contact_pending;
                let (action, max, cross, last) = match list {
                    ContactList::Friends => (
                        if add {
                            SocialAction::FriendAdd
                        } else {
                            SocialAction::FriendRemove
                        },
                        settings.friends_max,
                        settings.friends_cross_nation,
                        limits.contacts,
                    ),
                    ContactList::Blocks => (
                        if add {
                            SocialAction::BlockAdd
                        } else {
                            SocialAction::BlockRemove
                        },
                        settings.blocks_max,
                        true,
                        limits.blocks,
                    ),
                };
                let stage = if pending {
                    Err(SocialCode::Busy)
                } else if max == 0 {
                    Err(SocialCode::Unavailable)
                } else if !outside_interval(last, now, settings.friends_interval) {
                    // CSS-100, CSS-175 (Q-1564): checked before the change, without counting it; only
                    // a change that succeeds starts the interval, when it completes.
                    Err(SocialCode::TooSoon)
                } else {
                    service
                        .submit(Store::ContactChange(ContactChange {
                            owner: character,
                            world: self.world,
                            list,
                            name,
                            add,
                            max,
                            cross_nation: cross,
                            now: crate::login::now(),
                        }))
                        .map_err(|_| SocialCode::Other)
                };
                match stage {
                    Ok(reply) => {
                        limits.contact_pending = true;
                        Stage::Contacts(list, add, action, reply)
                    }
                    Err(code) => {
                        owner.send_clan(result(action, code, Vec::new()));
                        return;
                    }
                }
            }
            Request::Whisper(blocked) => {
                if !settings.whisper_persist {
                    owner.set_whisper_block(blocked);
                    return;
                }
                if limits.whisper_pending.is_some() {
                    limits.whisper_pending = Some(blocked);
                    return;
                }
                let Ok(reply) = service.submit(Store::SetWhisperPreference(character, blocked)) else {
                    return;
                };
                limits.whisper_pending = Some(blocked);
                Stage::Whisper(reply)
            }
            Request::MailList => {
                if !allow(&mut limits.mail_list, now, Duration::from_secs(2)) {
                    owner.output.count_interaction_drop();
                    tracing::debug!(%character, "ignored mail list request inside its interval");
                    return;
                }
                let Ok(reply) = service.submit(Store::Mailbox(character)) else {
                    return;
                };
                Stage::MailList(reply)
            }
            mail => {
                let action = mail.action();
                if limits.mail_pending {
                    owner.send_clan(result(action, SocialCode::Busy, Vec::new()));
                    return;
                }
                match self.begin_mail(&service, entity, mail) {
                    Ok(stage) => {
                        limits.mail_pending = true;
                        stage
                    }
                    Err(code) => {
                        owner.send_clan(result(action, code, Vec::new()));
                        return;
                    }
                }
            }
        };
        drop(limits);
        self.social_writes.push(Pending { owner, stage });
    }

    pub(super) async fn complete_social(&mut self) {
        let Some(service) = self.simulation.social(self.world).cloned() else {
            return;
        };
        for mut pending in std::mem::take(&mut self.social_writes) {
            if !self.complete_social_request(&service, &mut pending).await {
                self.social_writes.push(pending);
            }
        }
    }

    async fn complete_social_request(&mut self, service: &Social, pending: &mut Pending) -> bool {
        let owner = &pending.owner;
        let response = match &mut pending.stage {
            Stage::MailSend(request, reply) => {
                let response = match reply.try_recv() {
                    Ok(Ok(receiver)) => self.commit_mail_send(service, owner, request, receiver),
                    Ok(Err(code)) => Err(code),
                    Err(oneshot::error::TryRecvError::Empty) => return false,
                    Err(oneshot::error::TryRecvError::Closed) => Err(SocialCode::Other),
                };
                if matches!(response, Err(SocialCode::ItemNotAllowed))
                    && let Some(detail) = self.familiar_mail_refusal(owner.entity, request)
                    && let ServerMessage::SocialResult(mut refused) =
                        result(SocialAction::MailSend, SocialCode::ItemNotAllowed, Vec::new())
                {
                    refused.detail = Some(detail);
                    owner.send_clan(ServerMessage::SocialResult(refused));
                    owner
                        .social_limits
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .mail_pending = false;
                    return true;
                }
                return self.next_mail(pending, SocialAction::MailSend, response);
            }
            Stage::Contacts(_, _, _, reply)
            | Stage::Whisper(reply)
            | Stage::MailList(reply)
            | Stage::MailTake(reply)
            | Stage::Mail(_, reply) => match reply.try_recv() {
                Ok(None) => return false,
                Ok(Some(WorldResponse::Social(response))) => Ok(response),
                Ok(Some(_)) => Err(SocialCode::Other),
                Err(error) => {
                    tracing::warn!(character = %owner.char_id, %error, "social storage operation failed");
                    Err(SocialCode::Other)
                }
            },
        };
        let response = response.and_then(|response| match response {
            Response::Refused(code) => Err(refusal(code)),
            other => Ok(other),
        });
        match &pending.stage {
            Stage::Contacts(list, added, action, _) => {
                let (code, name) = match response {
                    Ok(Response::ContactChanged(contact, contacts)) => {
                        // MSG-053 (Q-2485): the `ok` repeats the character's stored name.
                        let name = contact.name.clone();
                        let changed = Some(self.time.instant());
                        let mut limits = owner.social_limits.lock().unwrap_or_else(PoisonError::into_inner);
                        match list {
                            ContactList::Friends => limits.contacts = changed,
                            ContactList::Blocks => limits.blocks = changed,
                        }
                        drop(limits);
                        match list {
                            ContactList::Friends => service.contact_changed(owner, contact, contacts, *added),
                            ContactList::Blocks => {
                                owner.set_block_contacts(contacts.clone());
                                owner.send_clan(block_list(contacts));
                            }
                        }
                        (SocialCode::Ok, Some(name))
                    }
                    Err(code) => (code, None),
                    _ => (SocialCode::Other, None),
                };
                owner.send_clan(named_result(*action, code, name, None, Vec::new()));
                owner
                    .social_limits
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .contact_pending = false;
            }
            Stage::Whisper(_) => {
                let mut limits = owner.social_limits.lock().unwrap_or_else(PoisonError::into_inner);
                let next = limits.whisper_pending.take();
                if let Ok(Response::WhisperPreference(blocked)) = response {
                    owner.set_whisper_block(blocked);
                    if let Some(next) = next.filter(|next| *next != blocked)
                        && let Ok(reply) = service.submit(Store::SetWhisperPreference(owner.char_id, next))
                    {
                        limits.whisper_pending = Some(next);
                        pending.stage = Stage::Whisper(reply);
                        return false;
                    }
                }
            }
            Stage::MailList(_) => {
                if let Ok(Response::Mailbox(letters)) = response {
                    owner.send_clan(self.mail_list(service, owner, &letters));
                }
            }
            Stage::MailTake(_) => {
                let response = match response {
                    Ok(Response::Letter(letter)) => self.commit_mail_take(service, owner, letter),
                    Err(code) => Err(code),
                    _ => Err(SocialCode::Other),
                };
                return self.next_mail(pending, SocialAction::MailTake, response);
            }
            Stage::Mail(write, _) => self.finish_mail(service, owner, write, response).await,
            Stage::MailSend(..) => {}
        }
        true
    }

    fn next_mail(
        &mut self,
        pending: &mut Pending,
        action: SocialAction,
        next: Result<Stage, SocialCode>,
    ) -> bool {
        match next {
            Ok(stage) => {
                pending.stage = stage;
                false
            }
            Err(code) => {
                pending.owner.send_clan(result(action, code, Vec::new()));
                pending
                    .owner
                    .social_limits
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .mail_pending = false;
                true
            }
        }
    }

    pub(super) async fn tick_social(&mut self) {
        self.complete_social().await;
        self.remove_dead_from_rooms();
        let Some(service) = self.simulation.social(self.world) else {
            return;
        };
        for player in self.residents.values().filter(|player| !player.frozen) {
            service.update(
                &player.session,
                self.map.server.id,
                player.character.state.level,
                player.spawn.state & cs_proto::entity_state_bits::IN_PARTY != 0,
            );
        }
    }
}

/// CSS-101: how many of a receiver's block-list entries count against a sender of `sender_level`: the first
/// `blocks.max` (0 turns blocking off), and none for a game master of level 2 or more.
pub(crate) fn block_limit<T: Default>(sender_level: GmLevel, max: T) -> T {
    if sender_level < GmLevel::GameMaster {
        max
    } else {
        T::default()
    }
}

pub(crate) fn block_list(mut contacts: Vec<Contact>) -> ServerMessage {
    contacts.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    ServerMessage::BlockList(BlockList {
        names: contacts.into_iter().map(|contact| contact.name).collect(),
    })
}
