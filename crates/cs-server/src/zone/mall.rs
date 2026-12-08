//! MCS-060–064. The zone owns mall sessions and plans delivery. SQLite commits
//! the account, inventory or storage, and both audit logs before any success reply.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::PoisonError;
use std::time::Duration;

use cs_proto::{
    ClientMessage, EntityId, ItemCode, MallBuy, MallClosed, MallOpen, NpcWindow, NpcWindowClose, Role,
    ServerMessage, SessionState,
};
use cs_storage::mall::{Balance, Charge, Play, Request as DbRequest, Response, Snapshot};
use cs_storage::{
    AccountId, CharId, ItemHoldings, ItemLogKind, ItemParty, ItemTransfer, StorageOwner, StorageReply,
};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::{Resident, Zone, ZoneError};
use crate::inventory::{ItemError, check_weight, from_slots, initial_item, into_slots, log};
use crate::login::now;
use crate::mall::{Offer, balance_message, detail};
use crate::net::SessionOutput;

#[derive(Clone)]
pub(crate) enum Request {
    Open(u16),
    Buy(MallBuy),
    Close,
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        match message {
            ClientMessage::MallRequest(request) => Some(Self::Open(request.seq)),
            ClientMessage::MallBuy(request) => Some(Self::Buy(request.clone())),
            ClientMessage::MallClose(_) => Some(Self::Close),
            _ => None,
        }
    }

    fn seq(&self) -> Option<u16> {
        match self {
            Self::Open(seq) => Some(*seq),
            Self::Buy(request) => Some(request.seq),
            Self::Close => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Window {
    shown: Option<BTreeSet<u32>>,
    balance: Option<Balance>,
}

impl Window {
    pub(super) fn balance(&mut self, output: &SessionOutput, balance: Balance) {
        if self.balance.is_none_or(|old| old.sequence < balance.sequence) {
            let changed = self.balance.is_none_or(|old| old.points != balance.points);
            self.balance = Some(balance);
            if changed && self.shown.is_some() {
                output.send(Role::World, balance_message(balance));
            }
        }
    }
}

#[derive(Default)]
pub(super) struct PlayTime {
    pub(super) sampled: Option<Instant>,
    elapsed: Duration,
    pending: Option<StorageReply<Response>>,
}

#[derive(Default)]
pub(super) struct Work {
    reads: BTreeMap<EntityId, Read>,
    queued: BTreeMap<EntityId, VecDeque<Request>>,
    /// Sessions waiting for their mall requests to be answered (MSG-082).
    waiters: BTreeMap<EntityId, Vec<Done>>,
}

/// A session's wait for its mall request. The session reads its next request only once this is
/// released, so items-class requests are handled in one arrival order (MSG-082). Dropping it releases
/// the wait, whichever way the request ends.
pub(crate) struct Done(Option<oneshot::Sender<()>>);

impl Drop for Done {
    fn drop(&mut self) {
        if let Some(done) = self.0.take() {
            let _ = done.send(());
        }
    }
}

enum Read {
    Snapshot(Request, StorageReply<Response>),
    Storage(Delivery, StorageOwner, u8, StorageReply<ItemHoldings>),
}

pub(super) struct Delivery {
    offer: Offer,
    requester: Requester,
}

enum Requester {
    Buyer(u16),
    Gm(String, oneshot::Sender<Result<(), ZoneError>>),
}

pub(super) struct Commit {
    pub entity: EntityId,
    pub account: AccountId,
    pub character: CharId,
    pub offer: u32,
    pub charge: Option<Charge>,
    pub by: String,
    requester: Requester,
    pub storage: Option<(StorageOwner, ItemHoldings)>,
}

impl Work {
    pub(super) fn pending(&self) -> bool {
        !self.reads.is_empty() || !self.queued.is_empty() || !self.waiters.is_empty()
    }

    pub(super) fn remove(&mut self, entity: EntityId) {
        self.reads.remove(&entity);
        self.queued.remove(&entity);
        self.waiters.remove(&entity);
    }
}

impl Resident {
    pub(super) fn close_mall(&mut self, code: Option<ItemCode>) {
        let mut window = self.session.mall.lock().unwrap_or_else(PoisonError::into_inner);
        if window.shown.take().is_some()
            && let Some(code) = code
        {
            self.output.send(
                Role::World,
                ServerMessage::MallClosed(MallClosed { code, detail: None }),
            );
        }
    }

    fn mall_shows(&self, offer: u32) -> Result<(), ItemCode> {
        let window = self.session.mall.lock().unwrap_or_else(PoisonError::into_inner);
        let shown = window.shown.as_ref().ok_or(ItemCode::WrongState)?;
        if shown.contains(&offer) {
            Ok(())
        } else {
            Err(ItemCode::Unavailable)
        }
    }

    fn send_mall_quote(&self, snapshot: Snapshot, offers: &[Offer]) {
        let mut window = self.session.mall.lock().unwrap_or_else(PoisonError::into_inner);
        let balance = window
            .balance
            .filter(|balance| balance.sequence > snapshot.balance.sequence)
            .unwrap_or(snapshot.balance);
        window.balance = Some(balance);
        window.shown = Some(offers.iter().map(|offer| offer.wire.offer).collect());
        self.output.send(
            Role::World,
            ServerMessage::MallOpen(MallOpen {
                balance: balance.points,
                offers: offers
                    .iter()
                    .map(|offer| offer.quote(&snapshot.purchases))
                    .collect(),
            }),
        );
    }
}

impl Zone {
    fn mall_now(&self) -> i64 {
        #[cfg(feature = "test-hooks")]
        if let Some(now) = self.mall_test_time {
            return now;
        }
        now()
    }

    pub(super) fn process_mall_request(
        &mut self,
        character: CharId,
        request: Request,
        done: oneshot::Sender<()>,
    ) {
        let done = Done(Some(done));
        let Ok(entity) = self.entity(character) else {
            return;
        };
        self.mall_work.waiters.entry(entity).or_default().push(done);
        self.queue_mall_request(entity, request);
        self.release_mall_waiters();
    }

    /// Release the sessions whose mall requests have all been answered (MSG-082).
    pub(super) fn release_mall_waiters(&mut self) {
        let answered = self
            .mall_work
            .waiters
            .keys()
            .copied()
            .filter(|entity| {
                !self.mall_work.reads.contains_key(entity)
                    && !self.mall_work.queued.contains_key(entity)
                    && !self.mall_transfer_pending(*entity)
            })
            .collect::<Vec<_>>();
        for entity in answered {
            self.mall_work.waiters.remove(&entity);
        }
    }

    fn queue_mall_request(&mut self, entity: EntityId, request: Request) {
        if self.mall_work.reads.contains_key(&entity)
            || self.mall_work.queued.contains_key(&entity)
            || self
                .residents
                .get(&entity)
                .is_some_and(|player| player.inventory.transfer_pending)
        {
            let queue = self.mall_work.queued.entry(entity).or_default();
            if queue.len() < 64 {
                queue.push_back(request);
            } else if let Some(seq) = request.seq() {
                self.send_item_result(entity, seq, ItemCode::Busy, None);
            }
            return;
        }
        self.start_mall_request(entity, request);
    }

    fn start_mall_request(&mut self, entity: EntityId, request: Request) {
        let Some(player) = self.residents.get_mut(&entity).filter(|player| !player.frozen) else {
            return;
        };
        let Some(seq) = request.seq() else {
            player.close_mall(None);
            return;
        };
        match self.mall_request_account(entity, &request) {
            Ok(account) => match self.simulation.storage.mall_request(DbRequest::Snapshot(account)) {
                Ok(read) => {
                    self.mall_work.reads.insert(entity, Read::Snapshot(request, read));
                }
                Err(_) => self.send_item_result(entity, seq, ItemCode::Other, None),
            },
            Err(code) => self.send_item_result(entity, seq, code, None),
        }
    }

    fn mall_request_account(&self, entity: EntityId, request: &Request) -> Result<AccountId, ItemCode> {
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemCode::WrongState)?;
        if !self.simulation.mall.enabled() {
            return Err(ItemCode::Unavailable);
        }
        if !player.alive() {
            return Err(ItemCode::Dead);
        }
        match request {
            Request::Open(_) => {
                if player.inventory.trading() {
                    return Err(ItemCode::Trading);
                }
                if player.inventory.stall.is_some() {
                    return Err(ItemCode::Busy);
                }
            }
            Request::Buy(request) => player.mall_shows(request.offer)?,
            Request::Close => (),
        }
        player.character.account_id.ok_or(ItemCode::WrongState)
    }

    fn mall_offers(&self, entity: EntityId) -> Vec<Offer> {
        let time = u64::try_from(self.mall_now()).unwrap_or_default();
        if self.rules.is_scripted("mall_offers")
            && let Some(character) = self.entity_view(entity).ok().flatten()
            && let Some(value) = self.rules.call_override("mall_offers", &[character.value()])
        {
            if let Some(offers) = crate::mall::rule_offers(&value, &self.simulation.inventory, time) {
                return offers;
            }
            tracing::warn!(entity, "invalid rows from mall_offers");
        }
        self.simulation
            .data
            .mall_offers
            .values()
            .filter(|offer| offer.visible(time))
            .cloned()
            .collect()
    }

    fn finish_mall_snapshot(&mut self, entity: EntityId, request: Request, snapshot: Snapshot) {
        let Some(seq) = request.seq() else { return };
        if let Err(code) = self.mall_request_account(entity, &request) {
            self.send_item_result(entity, seq, code, None);
            return;
        }
        match request {
            Request::Open(seq) => self.open_mall(entity, seq, snapshot),
            Request::Buy(request) => self.buy_mall_offer(entity, request, snapshot),
            Request::Close => (),
        }
    }

    fn open_mall(&mut self, entity: EntityId, seq: u16, snapshot: Snapshot) {
        let refusal = self.mall_menu_choice_refusal(entity).or_else(|| {
            let character = self.entity_view(entity).ok().flatten()?;
            let output = self
                .rules
                .call_override("mall_open_allowed", &[character.value()])?;
            crate::mall::refusal(&output)
        });
        if let Some((code, detail)) = refusal {
            if let Some(player) = self.residents.get_mut(&entity) {
                let npc = player.mall_menu_npc().unwrap_or_default();
                if npc != 0 {
                    player.clear_npc_window();
                }
                player.output.send(
                    Role::World,
                    ServerMessage::NpcWindowClose(NpcWindowClose {
                        npc,
                        window: NpcWindow::Menu,
                        code: Some(code),
                        detail: detail.clone(),
                    }),
                );
            }
            self.send_item_result(entity, seq, code, detail);
            return;
        }
        let offers = self.mall_offers(entity);
        self.leave_stall(entity, Some(ItemCode::Busy));
        if let Some(player) = self.residents.get_mut(&entity) {
            player.close_npc_window(None);
            player.close_dialogue_session(Some(cs_proto::DialogCloseReason::Closed));
            player.send_mall_quote(snapshot, &offers);
        }
        self.send_item_result(entity, seq, ItemCode::Ok, None);
    }

    fn buy_mall_offer(&mut self, entity: EntityId, request: MallBuy, snapshot: Snapshot) {
        let seq = request.seq;
        let offers = self.mall_offers(entity);
        let Some(offer) = offers.iter().find(|offer| offer.wire.offer == request.offer) else {
            self.send_item_result(entity, seq, ItemCode::Unavailable, None);
            return;
        };
        if request.price != offer.wire.price {
            if let Some(player) = self.residents.get(&entity) {
                player.send_mall_quote(snapshot, &offers);
            }
            self.send_item_result(entity, seq, ItemCode::PriceChanged, None);
            return;
        }
        let bought = snapshot
            .purchases
            .get(&request.offer)
            .copied()
            .unwrap_or_default();
        if offer.left(bought) == Some(0) {
            self.send_item_result(
                entity,
                seq,
                ItemCode::NotAllowed,
                Some(detail("items.mall.limit")),
            );
        } else if snapshot.balance.points < offer.wire.price {
            self.send_item_result(
                entity,
                seq,
                ItemCode::NotEnoughMoney,
                Some(detail("items.mall.no_points")),
            );
        } else {
            self.prepare_mall_delivery(
                entity,
                Delivery {
                    offer: offer.clone(),
                    requester: Requester::Buyer(seq),
                },
            );
        }
    }

    pub(super) fn mall_give(
        &mut self,
        character: CharId,
        offer: u32,
        by: String,
        reply: oneshot::Sender<Result<(), ZoneError>>,
    ) {
        let result = self
            .entity(character)
            .ok()
            .zip(self.simulation.data.mall_offers.get(&offer).cloned());
        if let Some((entity, offer)) = result {
            self.prepare_mall_delivery(
                entity,
                Delivery {
                    offer,
                    requester: Requester::Gm(by, reply),
                },
            );
        } else {
            let _ = reply.send(Err(ZoneError::GmItem(ItemCode::Unavailable)));
        }
    }

    fn prepare_mall_delivery(&mut self, entity: EntityId, delivery: Delivery) {
        let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) else {
            self.mall_reply(entity, delivery.requester, ItemCode::WrongState, false);
            return;
        };
        if !self.simulation.mall.storage {
            self.commit_mall_delivery(entity, delivery, None);
            return;
        }
        if self.mall_work.reads.contains_key(&entity) {
            self.mall_reply(entity, delivery.requester, ItemCode::Busy, false);
            return;
        }
        let inventory = &self.simulation.inventory;
        let area = inventory
            .areas
            .iter()
            .find(|(_, area)| area.kind == crate::inventory::AreaKind::Storage);
        let owner = if inventory.storage_account_scope {
            player
                .character
                .account_id
                .map(|account| StorageOwner::Account(self.world, account))
        } else {
            Some(StorageOwner::Character(player.character.id))
        };
        let Some((owner, (&area, _))) = owner.zip(area) else {
            self.mall_reply(entity, delivery.requester, ItemCode::NoSpace, false);
            return;
        };
        match self.simulation.storage.load_item_storage(owner, area) {
            Ok(read) => {
                self.mall_work
                    .reads
                    .insert(entity, Read::Storage(delivery, owner, area, read));
            }
            Err(_) => self.mall_reply(entity, delivery.requester, ItemCode::Other, false),
        }
    }

    fn commit_mall_delivery(
        &mut self,
        entity: EntityId,
        delivery: Delivery,
        storage: Option<(StorageOwner, u8, ItemHoldings)>,
    ) {
        let result = self.plan_mall_delivery(entity, &delivery, storage);
        match result {
            Ok((account, character, transfer)) => {
                let (charge, by) = match &delivery.requester {
                    Requester::Buyer(_) => (
                        Some(Charge {
                            price: delivery.offer.wire.price,
                            limit: delivery.offer.limit(),
                        }),
                        "player".to_owned(),
                    ),
                    Requester::Gm(by, _) => (None, by.clone()),
                };
                let commit = Commit {
                    entity,
                    account,
                    character,
                    offer: delivery.offer.wire.offer,
                    charge,
                    by,
                    requester: delivery.requester,
                    storage: transfer.storage.clone(),
                };
                self.begin_mall_transfer(transfer, commit);
            }
            Err(code) => self.mall_reply(entity, delivery.requester, code, false),
        }
    }

    fn plan_mall_delivery(
        &self,
        entity: EntityId,
        delivery: &Delivery,
        storage: Option<(StorageOwner, u8, ItemHoldings)>,
    ) -> Result<(AccountId, CharId, ItemTransfer), ItemCode> {
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemCode::WrongState)?;
        let account = player.character.account_id.ok_or(ItemCode::WrongState)?;
        let inventory = &self.simulation.inventory;
        let offer = &delivery.offer.wire;
        if let Requester::Buyer(seq) = &delivery.requester {
            self.mall_request_account(
                entity,
                &Request::Buy(MallBuy {
                    seq: *seq,
                    offer: offer.offer,
                    price: offer.price,
                }),
            )?;
        }
        if player.inventory.transfer_pending || player.inventory.quest_save_pending() {
            return Err(ItemCode::Busy);
        }
        let item = inventory
            .catalog
            .resolve(offer.item)
            .ok_or(ItemCode::Unavailable)?;
        let timestamp = self.mall_now();
        let time = u64::try_from(timestamp).unwrap_or_default();
        let mut instance = initial_item(item, time);
        instance.state = offer.state;
        if offer.lifetime != 0 {
            instance.expires = Some(time.saturating_add(u64::from(offer.lifetime)));
        }
        let before = from_slots(
            storage
                .as_ref()
                .map_or(&player.character.state.inventory, |(_, _, holdings)| {
                    &holdings.slots
                }),
        );
        let reserve = |count| {
            let serials = self.simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
            serials.refill(&self.simulation.storage, self.world);
            serials.allocate(self.world, count)
        };
        let plan = inventory.plan_mall_put(
            &before,
            &instance,
            offer.count,
            &player.item_player(&self.rules),
            storage.as_ref().map(|(_, area, _)| *area),
            |place| player.inventory.place_locked(place),
        )?;
        if storage.is_none() {
            check_weight(
                inventory.weight(&plan.places, false),
                player.inventory.summary.weight.capacity,
            )?;
        }
        let places = plan.finish(reserve)?;
        let mut audit = Vec::new();
        for (place, item) in &places {
            let delta = item
                .count
                .saturating_sub(before.get(place).map_or(0, |item| item.count));
            if delta > 0 {
                let mut item = item.clone();
                item.count = delta;
                let mut entry = log(
                    &player.character,
                    ItemLogKind::Mall,
                    Some(item),
                    0,
                    true,
                    timestamp,
                );
                if let Some((owner, _, _)) = &storage {
                    entry.to = Some(ItemParty::Storage(*owner));
                }
                audit.push(entry);
            }
        }
        let slots = into_slots(places);
        let mut transfer = ItemTransfer {
            characters: Vec::new(),
            storage: None,
            log: audit,
            quests: BTreeMap::new(),
        };
        let character = player.character.id;
        if let Some((owner, _, mut holdings)) = storage {
            holdings.slots = slots;
            transfer.storage = Some((owner, holdings));
        } else {
            let state = &player.character.state;
            transfer.characters.push((
                character,
                ItemHoldings {
                    slots,
                    money: state.money,
                    revision: state.item_revision,
                },
            ));
        }
        Ok((account, character, transfer))
    }

    pub(super) fn finish_mall_transfer(&mut self, commit: Commit, result: Result<Balance, ItemCode>) {
        let delivered_to_storage = commit.storage.is_some();
        let code = match result {
            Ok(balance) => {
                if let Some((owner, mut holdings)) = commit.storage {
                    holdings.revision = holdings.revision.saturating_add(1);
                    self.refresh_mall_storage(commit.entity, owner, holdings);
                }
                if commit.charge.is_some()
                    && let Some(player) = self.residents.get(&commit.entity).filter(|player| !player.frozen)
                {
                    let mut window = player.session.mall.lock().unwrap_or_else(PoisonError::into_inner);
                    let balance = window
                        .balance
                        .filter(|old| old.sequence > balance.sequence)
                        .unwrap_or(balance);
                    window.balance = Some(balance);
                    player.output.send(Role::World, balance_message(balance));
                }
                ItemCode::Ok
            }
            Err(code) => code,
        };
        self.mall_reply(commit.entity, commit.requester, code, delivered_to_storage);
    }

    fn mall_reply(&mut self, entity: EntityId, requester: Requester, code: ItemCode, storage: bool) {
        match requester {
            Requester::Buyer(seq) => {
                let detail = match code {
                    ItemCode::Ok if storage => Some(detail("items.mall.to_storage")),
                    ItemCode::NotAllowed => Some(detail("items.mall.limit")),
                    ItemCode::NotEnoughMoney => Some(detail("items.mall.no_points")),
                    _ => None,
                };
                self.send_item_result(entity, seq, code, detail);
            }
            Requester::Gm(_, done) => {
                let _ = done.send(if code == ItemCode::Ok {
                    Ok(())
                } else {
                    Err(ZoneError::GmItem(code))
                });
            }
        }
    }

    pub(super) fn complete_mall_reads(&mut self) {
        for (entity, read) in std::mem::take(&mut self.mall_work.reads) {
            match read {
                Read::Snapshot(request, mut reply) => match reply.try_recv() {
                    Ok(None) => {
                        self.mall_work
                            .reads
                            .insert(entity, Read::Snapshot(request, reply));
                    }
                    Ok(Some(Response::Snapshot(snapshot))) => {
                        self.finish_mall_snapshot(entity, request, snapshot)
                    }
                    _ => {
                        if let Some(seq) = request.seq() {
                            self.send_item_result(entity, seq, ItemCode::Other, None);
                        }
                    }
                },
                Read::Storage(delivery, owner, area, mut reply) => match reply.try_recv() {
                    Ok(None) => {
                        self.mall_work
                            .reads
                            .insert(entity, Read::Storage(delivery, owner, area, reply));
                    }
                    Ok(Some(holdings)) => {
                        self.commit_mall_delivery(entity, delivery, Some((owner, area, holdings)))
                    }
                    Err(_) => self.mall_reply(entity, delivery.requester, ItemCode::Other, false),
                },
            }
        }

        for (entity, mut queue) in std::mem::take(&mut self.mall_work.queued) {
            while !self.mall_work.reads.contains_key(&entity)
                && self
                    .residents
                    .get(&entity)
                    .is_some_and(|player| !player.inventory.transfer_pending)
            {
                let Some(request) = queue.pop_front() else { break };
                self.start_mall_request(entity, request);
            }
            if !queue.is_empty() {
                self.mall_work.queued.insert(entity, queue);
            }
        }
    }

    pub(super) fn close_disabled_malls(&mut self) {
        for player in self.residents.values_mut().filter(|player| !player.frozen) {
            player.close_mall(Some(ItemCode::Unavailable));
        }
    }

    pub(super) fn tick_mall(&mut self) {
        let settings = &self.simulation.mall;
        if settings.play_points == 0 {
            return;
        }
        let day = u32::try_from(self.mall_now().div_euclid(cs_storage::SECS_PER_DAY)).unwrap_or_default();
        for player in self.residents.values_mut().filter(|player| !player.frozen) {
            let mut play = player
                .session
                .mall_play
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let in_world = player.output.state() == SessionState::InWorld;
            let previous = std::mem::replace(&mut play.sampled, in_world.then_some(self.tick_at));
            if let Some(previous) = previous.filter(|_| in_world) {
                play.elapsed += self.tick_at.saturating_duration_since(previous);
            }
            let Some(account) = player.character.account_id else {
                continue;
            };
            if let Some(reply) = &mut play.pending {
                match reply.try_recv() {
                    Ok(None) => continue,
                    Ok(Some(Response::Played(changes))) => {
                        for balance in changes {
                            self.simulation.publish_mall_balance(account, balance);
                        }
                    }
                    Ok(Some(_)) => tracing::error!(%account, "unexpected mall play reply"),
                    Err(error) => tracing::error!(%account, %error, "mall play grant failed"),
                }
                play.pending = None;
            }
            let minutes = (play.elapsed.as_secs() / 60).min(1440) as u32;
            if minutes > 0
                && let Ok(reply) = self.simulation.storage.mall_request(DbRequest::Play(Play {
                    account,
                    character: player.character.id,
                    day,
                    minutes,
                    interval: settings.play_minutes,
                    points: settings.play_points,
                    daily_maximum: settings.daily_maximum,
                    maximum: settings.maximum,
                }))
            {
                play.elapsed -= Duration::from_secs(u64::from(minutes) * 60);
                play.pending = Some(reply);
            }
        }
    }
}
