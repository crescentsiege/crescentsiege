use std::sync::{Arc, PoisonError};

use cs_proto::{InventoryReason, MailBody, MailList, ServerMessage, SocialAction, SocialCode};
use cs_script::Value;
use cs_storage::social::{HoldingsChange, Letter, LetterKind, MailSend, Request as Store, Response};
use cs_storage::{ItemHoldings, ItemLogKind, ItemParty, ItemPlace};

use crate::inventory::{
    AreaKind, ItemError, balance, check_weight, from_slots, into_slots, log, take, wire_item,
};
use crate::social::{MailRecipient, Social, character_record, clean, head, integer, named_result};
use crate::zone::{Resident, Zone, ZoneSession, rules};

use super::{Request, Stage, outside_interval};

pub(super) enum Write {
    Read,
    Send {
        receiver: cs_storage::CharId,
        /// MSG-053 (Q-2485): the receiver's stored name and the money the letter gives, for
        /// the `ok` result.
        name: String,
        money: u64,
        capacity: u16,
        holdings: ItemHoldings,
    },
    Take {
        id: u64,
        holdings: ItemHoldings,
        serial: Option<u64>,
    },
    Delete(Vec<u64>),
}

impl Write {
    fn action(&self) -> SocialAction {
        match self {
            Self::Read => SocialAction::MailRead,
            Self::Send { .. } => SocialAction::MailSend,
            Self::Take { .. } => SocialAction::MailTake,
            Self::Delete(_) => SocialAction::MailDelete,
        }
    }

    fn holdings(&self) -> Option<&ItemHoldings> {
        match self {
            Self::Send { holdings, .. } | Self::Take { holdings, .. } => Some(holdings),
            _ => None,
        }
    }
}

impl Request {
    pub(super) fn action(&self) -> SocialAction {
        match self {
            Self::MailRead(_) => SocialAction::MailRead,
            Self::MailTake(_) => SocialAction::MailTake,
            Self::MailDelete(_) => SocialAction::MailDelete,
            _ => SocialAction::MailSend,
        }
    }
}

impl Zone {
    pub(super) fn begin_mail(
        &self,
        service: &Arc<Social>,
        entity: cs_proto::EntityId,
        request: Request,
    ) -> Result<Stage, SocialCode> {
        let player = self.residents.get(&entity).ok_or(SocialCode::NotFound)?;
        let id = player.character.id;
        let settings = &service.settings.mail;
        let enqueue = |request| service.submit(request).map_err(|_| SocialCode::Other);
        Ok(match request {
            Request::MailRead(letter) => {
                let expires = settings
                    .read_age
                    .map(|age| crate::login::now().saturating_add(age));
                Stage::Mail(Write::Read, enqueue(Store::Read(id, letter, expires))?)
            }
            Request::MailSend(request) => {
                // CSS-110 (Q-1559): the sender's own state first, before the receiver is looked up.
                if !player.alive() && !settings.dead_can_send {
                    return Err(SocialCode::Dead);
                }
                let receiver = self
                    .simulation
                    .storage
                    .get_character_by_name(self.world, request.to.clone())
                    .map_err(|error| match error {
                        cs_storage::EnqueueError::InputTooLarge { .. } => SocialCode::NotFound,
                        _ => SocialCode::Other,
                    })?;
                let service = service.clone();
                let with_view =
                    self.rules.is_scripted("mail_allowed") || self.rules.is_scripted("mail_capacity");
                let blocks_max =
                    crate::zone::social::block_limit(player.session.gm_level(), service.settings.blocks_max);
                let (send, receive) = tokio::sync::oneshot::channel();
                tokio::spawn(async move {
                    let recipient = service.mail_recipient(receiver, with_view, id, blocks_max).await;
                    let _ = send.send(recipient);
                });
                Stage::MailSend(request, receive)
            }
            Request::MailTake(letter) => Stage::MailTake(enqueue(Store::Letter(id, letter))?),
            Request::MailDelete(ids) => {
                let reply = enqueue(Store::Delete(
                    id,
                    ids.clone(),
                    settings.delete_with_contents,
                    crate::login::now(),
                ))?;
                Stage::Mail(Write::Delete(ids), reply)
            }
            _ => return Err(SocialCode::Other),
        })
    }

    /// CSS-110's checks after the receiver lookup, in the stated order, the first failure answering
    /// (Q-1559): `not_found`, `self`, the sender alive, subject and text, money, the receiver's
    /// mailbox, its block list, the item, the nation, `mail_allowed`, the postage, the sender's
    /// money, then the interval (`too_soon`); the daily count is the send's transaction's. Only a
    /// committed send starts the interval ([`Self::finish_mail`]).
    pub(super) fn commit_mail_send(
        &mut self,
        service: &Social,
        owner: &ZoneSession,
        request: &cs_proto::MailSend,
        recipient: MailRecipient,
    ) -> Result<Stage, SocialCode> {
        let MailRecipient {
            character: receiver,
            view: receiver_view,
            letters,
            blocks_sender,
        } = recipient;
        if receiver.is_deleted() {
            return Err(SocialCode::NotFound);
        }
        if receiver.id == owner.char_id {
            return Err(SocialCode::SelfTarget);
        }
        let entity = owner.entity;
        let player = self.mail_player(owner)?;
        let settings = &service.settings.mail;
        // Checked again: the sender may have died while the receiver was looked up.
        if !player.alive() && !settings.dead_can_send {
            return Err(SocialCode::Dead);
        }
        let subject = clean(&request.subject, false);
        let text = clean(&request.text, true);
        if subject.is_empty() || subject.len() > settings.subject || text.len() > settings.text {
            return Err(SocialCode::TooLong);
        }
        if request.money > settings.money_max {
            return Err(SocialCode::AmountTooHigh);
        }
        let capacity = service.capacity(receiver_view.as_ref());
        if letters >= capacity {
            return Err(SocialCode::MailboxFull);
        }
        if blocks_sender {
            return Err(SocialCode::NotAllowed);
        }
        let sender_view = player.inventory_rule_view();
        let profile = &self.simulation.inventory;
        let mut places = from_slots(&player.character.state.inventory);
        let now = crate::login::now();
        let mut split_from = None;
        let mut item = if let Some(attachment) = &request.item {
            let at = ItemPlace {
                area: attachment.pos.area,
                index: attachment.pos.index,
            };
            let before = places
                .get(&at)
                .filter(|item| attachment.count <= item.count)
                .ok_or(SocialCode::Stale)?;
            if !profile
                .areas
                .get(&at.area)
                .is_some_and(|area| area.kind == AreaKind::Bag && !area.locked_out)
            {
                return Err(SocialCode::Stale);
            }
            if profile.has_flag(before, "no_trade")
                || crate::inventory::check_familiar(Some(&player.familiar), before).is_err()
                || profile.matches_condition(&settings.refuse_items, before, &player.item_player(&self.rules))
                || (attachment.count == before.count && !profile.can_remove(at, &places))
            {
                return Err(SocialCode::ItemNotAllowed);
            }
            let serial = before.serial;
            if attachment.count < before.count {
                split_from = Some(serial);
            }
            Some(take(&mut places, at, serial, attachment.count).map_err(item_error)?)
        } else {
            None
        };
        if !settings.cross_nation && owner.nation != receiver.nation {
            return Err(SocialCode::OtherNation);
        }
        let allowed = self
            .rules
            .call_override(
                "mail_allowed",
                &[sender_view.clone(), receiver_view.unwrap_or(Value::Nil)],
            )
            .map_or(SocialCode::Ok, |value| {
                let code = value.field("code").unwrap_or(value);
                code.as_str()
                    .map_or(SocialCode::Other, crate::clans::requests::social_code)
            });
        if allowed != SocialCode::Ok {
            if allowed == SocialCode::Other {
                tracing::warn!(sender = %owner.char_id, receiver = %receiver.id, "mail_allowed returned other");
            }
            return Err(if allowed == SocialCode::NoTarget {
                SocialCode::Other
            } else {
                allowed
            });
        }
        let postage = self
            .rules
            .call_override(
                "mail_postage",
                &[
                    character_record(&sender_view),
                    Value::Int(request.money.min(cs_script::MAX_SAFE_INTEGER as u64) as i64),
                    Value::Bool(item.is_some()),
                ],
            )
            .and_then(|value| integer(&value, "postage"))
            .unwrap_or_else(|| {
                let [letter, money, attachment] = settings.postage;
                letter
                    .max(if request.money > 0 { money } else { 0 })
                    .max(if item.is_some() { attachment } else { 0 })
            });
        if request.postage != postage {
            return Err(SocialCode::PriceChanged);
        }
        let payment = request
            .money
            .checked_add(postage)
            .ok_or(SocialCode::NotEnoughMoney)?;
        let money = player
            .character
            .state
            .money
            .checked_sub(payment)
            .ok_or(SocialCode::NotEnoughMoney)?;
        let last_sent = owner
            .social_limits
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .mail_send;
        if !outside_interval(last_sent, self.time.instant(), settings.interval) {
            return Err(SocialCode::TooSoon);
        }
        // Every check has passed: a split part takes a new serial, the rest keeps the old one.
        if let (Some(_), Some(item)) = (split_from, item.as_mut()) {
            let pool = self
                .simulation
                .serials
                .get(&self.world)
                .ok_or(SocialCode::Other)?;
            pool.refill(&self.simulation.storage, self.world);
            item.serial = pool
                .allocate(self.world, 1)
                .map_err(item_error)?
                .into_iter()
                .next()
                .ok_or(SocialCode::Other)?;
        }
        let related = split_from;
        let holdings = ItemHoldings {
            slots: into_slots(places),
            money,
            revision: player.character.state.item_revision,
        };
        let mut logs = Vec::new();
        if item.is_some() || request.money != 0 {
            let mut row = log(
                &player.character,
                ItemLogKind::Mail,
                item.clone(),
                request.money,
                false,
                now,
            );
            row.to = Some(ItemParty::Character {
                id: receiver.id,
                name: receiver.name.clone(),
            });
            row.related_serial = related;
            logs.push(row);
        }
        if postage != 0 {
            let mut row = log(&player.character, ItemLogKind::Mail, None, postage, false, now);
            row.to = Some(ItemParty::Discarded);
            logs.push(row);
        }
        let reply = service
            .submit(Store::Send(MailSend {
                letter: Letter {
                    id: 0,
                    receiver: receiver.id,
                    sender: Some(owner.char_id),
                    sender_name: owner.name(),
                    kind: LetterKind::Player,
                    subject,
                    text,
                    money: request.money,
                    item,
                    sent: now,
                    read: false,
                    expires: now.saturating_add(settings.unread_age),
                },
                world: self.world,
                capacity,
                system_over_capacity: false,
                blocks_max: crate::zone::social::block_limit(owner.gm_level(), service.settings.blocks_max),
                daily_max: settings.daily_max,
                payment: Some(HoldingsChange {
                    owner: owner.char_id,
                    holdings: self.without_familiar_places(&holdings),
                    log: logs,
                }),
            }))
            .map_err(|_| SocialCode::Other)?;
        if let Some(player) = self.residents.get_mut(&entity) {
            player.inventory.transfer_pending = true;
        }
        Ok(Stage::Mail(
            Write::Send {
                receiver: receiver.id,
                name: receiver.name.clone(),
                money: request.money,
                capacity,
                holdings,
            },
            reply,
        ))
    }

    pub(super) fn commit_mail_take(
        &mut self,
        service: &Social,
        owner: &ZoneSession,
        letter: Letter,
    ) -> Result<Stage, SocialCode> {
        let player = self.mail_player(owner)?;
        let profile = &self.simulation.inventory;
        let money = balance(
            player.character.state.money,
            i128::from(letter.money),
            profile.money_max,
        )
        .map_err(item_error)?;
        let mut places = from_slots(&player.character.state.inventory);
        if let Some(item) = &letter.item {
            places = profile
                .put_displaced(&places, item, &player.item_player(&self.rules))
                .map_err(item_error)?;
            check_weight(
                profile.weight(&places, player.familiar.active.is_some()),
                player.inventory.summary.weight.capacity,
            )
            .map_err(item_error)?;
        }
        let holdings = ItemHoldings {
            slots: into_slots(places),
            money,
            revision: player.character.state.item_revision,
        };
        let id = letter.id;
        let serial = letter.item.as_ref().map(|item| item.serial);
        let mut logs = Vec::new();
        if letter.item.is_some() || letter.money != 0 {
            let mut row = log(
                &player.character,
                ItemLogKind::Mail,
                letter.item.clone(),
                letter.money,
                true,
                crate::login::now(),
            );
            row.from = Some(ItemParty::Letter(id));
            logs.push(row);
        }
        let reply = service
            .submit(Store::Take {
                id,
                expected: letter,
                change: HoldingsChange {
                    owner: owner.char_id,
                    holdings: self.without_familiar_places(&holdings),
                    log: logs,
                },
                delete_when_empty: service.settings.mail.delete_when_empty,
            })
            .map_err(|_| SocialCode::Other)?;
        if let Some(player) = self.residents.get_mut(&owner.entity) {
            player.inventory.transfer_pending = true;
        }
        Ok(Stage::Mail(Write::Take { id, holdings, serial }, reply))
    }

    fn mail_player(&self, owner: &ZoneSession) -> Result<&Resident, SocialCode> {
        let player = self
            .residents
            .get(&owner.entity)
            .filter(|p| !p.frozen && !p.warping)
            .ok_or(SocialCode::Busy)?;
        if player.inventory.transfer_pending
            || player.inventory.trading()
            || self.pending_events.contains_key(&owner.entity)
        {
            return Err(SocialCode::Busy);
        }
        Ok(player)
    }

    pub(super) fn familiar_mail_refusal(
        &self,
        entity: cs_proto::EntityId,
        request: &cs_proto::MailSend,
    ) -> Option<cs_proto::ItemDetail> {
        let player = self.residents.get(&entity)?;
        let place = &request.item.as_ref()?.pos;
        let item = player
            .character
            .state
            .inventory
            .iter()
            .find(|slot| slot.place.area == place.area && slot.place.index == place.index)?;
        crate::inventory::check_familiar(Some(&player.familiar), &item.item).err()
    }

    fn without_familiar_places(&self, holdings: &ItemHoldings) -> ItemHoldings {
        let mut holdings = holdings.clone();
        if let Some(area) = self.simulation.inventory.companion_area() {
            holdings.slots.retain(|slot| slot.place.area != area);
        }
        holdings
    }

    pub(super) async fn finish_mail(
        &mut self,
        service: &Social,
        owner: &ZoneSession,
        write: &Write,
        response: Result<Response, SocialCode>,
    ) {
        {
            let mut limits = owner.social_limits.lock().unwrap_or_else(PoisonError::into_inner);
            limits.mail_pending = false;
            // CSS-110: `mail.interval` runs from the last letter sent; a refused send does not count.
            if matches!((write, &response), (Write::Send { .. }, Ok(Response::Sent(..)))) {
                limits.mail_send = Some(self.time.instant());
            }
        }
        if let (
            Write::Take {
                serial: Some(serial), ..
            },
            Ok(Response::Taken { .. }),
        )
        | (
            Write::Read,
            Ok(Response::Read(
                Letter {
                    item: Some(cs_storage::ItemInstance { serial, .. }),
                    ..
                },
                _,
            )),
        ) = (write, &response)
        {
            self.refresh_familiar_records(owner.entity, &[*serial]).await;
        } else if matches!((&response, write), (Ok(Response::Sent(..)), Write::Send { .. })) {
            self.refresh_familiar_records(owner.entity, &[]).await;
        }
        if let Some(holdings) = write.holdings()
            && let Some(player) = self.residents.get_mut(&owner.entity)
        {
            player.inventory.transfer_pending = false;
            if matches!(
                (&response, write),
                (Ok(Response::Sent(..)), Write::Send { .. })
                    | (Ok(Response::Taken { .. }), Write::Take { .. })
            ) {
                let state = &mut player.character.state;
                let previous = std::mem::replace(&mut state.inventory, Arc::from(holdings.slots.clone()));
                state.money = holdings.money;
                state.item_revision += 1;
                player.publish_inventory(
                    &self.simulation.inventory,
                    &self.rules,
                    &previous,
                    InventoryReason::Mail,
                    None,
                );
            }
            for freeze in player.inventory.after_transfer_freeze.drain(..) {
                let _ = freeze.send(());
            }
        }
        let mut ids = Vec::new();
        let mut named = (None, None);
        let action = write.action();
        let code = match (write, response) {
            (Write::Read, Ok(Response::Read(letter, changed))) => {
                owner.send_clan(ServerMessage::MailBody(MailBody {
                    id: letter.id,
                    text: letter.text,
                    item: letter.item.as_ref().map(wire_item),
                }));
                if let Some(mailbox) = changed {
                    service.notify(owner, mailbox, self.mail_capacity(service, owner), false);
                }
                return;
            }
            (
                Write::Send {
                    receiver,
                    name,
                    money,
                    capacity,
                    ..
                },
                Ok(Response::Sent(_, arrived, mailbox)),
            ) => {
                if arrived && let Some(session) = service.session(*receiver) {
                    service.notify(&session, mailbox, *capacity, true);
                }
                // MSG-053 (Q-2485): the receiver's stored name; the money given, when any.
                named = (Some(name.clone()), Some(*money).filter(|money| *money > 0));
                SocialCode::Ok
            }
            (
                Write::Take { id, .. },
                Ok(Response::Taken {
                    deleted,
                    promoted,
                    mailbox,
                }),
            ) => {
                if deleted {
                    ids.push(*id);
                }
                service.notify(owner, mailbox, self.mail_capacity(service, owner), promoted);
                SocialCode::Ok
            }
            (Write::Delete(deleted), Ok(Response::Deleted { promoted, mailbox })) => {
                ids.clone_from(deleted);
                service.notify(owner, mailbox, self.mail_capacity(service, owner), promoted);
                SocialCode::Ok
            }
            (_, Err(code)) => code,
            _ => SocialCode::Other,
        };
        owner.send_clan(named_result(action, code, named.0, named.1, ids));
    }

    pub(super) fn mail_list(
        &self,
        service: &Social,
        owner: &ZoneSession,
        letters: &[Letter],
    ) -> ServerMessage {
        ServerMessage::MailList(MailList {
            capacity: self.mail_capacity(service, owner),
            letters: letters.iter().map(head).collect(),
        })
    }

    fn mail_capacity(&self, service: &Social, owner: &ZoneSession) -> u16 {
        // REF-020A (Q-1824): a capture replay's capacity for the character goes before the rule.
        if let Some(capacity) = service.replay_capacity(owner.char_id) {
            return capacity;
        }
        let view = self.residents.get(&owner.entity).map(|player| {
            rules::player_view(
                &player.character,
                &player.spawn,
                &player.rule_stats,
                player.gm_level,
                rules::posture(player),
            )
            .value()
        });
        service.capacity(view.as_ref())
    }
}

fn item_error(error: ItemError) -> SocialCode {
    match error {
        ItemError::Stale => SocialCode::Stale,
        ItemError::Busy => SocialCode::Busy,
        ItemError::Space => SocialCode::NoSpace,
        ItemError::Heavy => SocialCode::TooHeavy,
        ItemError::MoneyLimit => SocialCode::MoneyLimit,
        ItemError::NotAllowed => SocialCode::ItemNotAllowed,
        _ => SocialCode::Other,
    }
}
