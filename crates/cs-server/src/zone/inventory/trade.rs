pub(in crate::zone) mod remote;

use cs_proto::{
    EntityId, ItemCode, ItemDetail, Role, ServerMessage, TradeAsked, TradeEntry, TradeOffer, TradeOffers,
    TradePartner, TradePhase, TradeReason, TradeSide, TradeState,
};
use cs_storage::{ItemHoldings, ItemInstance, ItemLogEntry, ItemLogKind, ItemParty, ItemPlace, ItemTransfer};
use glam::DVec3;
use tokio::time::Instant;

use crate::inventory::{
    ItemError, ItemOutcome, Places, balance, check_weight, from_slots, into_slots, log, take, wire_item,
};
use crate::login::now;
use crate::zone::rules::{item_rule, player_view, posture};

use super::{Resident, TransferReply, Zone, capacity};

#[derive(Debug)]
pub(super) enum TradeRequest {
    Ask(EntityId),
    Answer(bool),
    Offer(TradeOffer),
    Decide,
    Cancel,
}

#[derive(Clone)]
struct OfferedItem {
    place: ItemPlace,
    item: ItemInstance,
}

pub(super) struct Trade {
    partner: EntityId,
    phase: TradePhase,
    by: EntityId,
    deadline: Instant,
    offer: Offer,
    committing: bool,
}

#[derive(Default)]
struct Offer {
    items: Vec<OfferedItem>,
    money: u64,
    decided: bool,
}

impl Offer {
    fn locks(&self, place: ItemPlace) -> bool {
        self.items.iter().any(|entry| entry.place == place)
    }
}

impl Trade {
    pub(super) fn open(&self) -> bool {
        self.phase == TradePhase::Open
    }

    pub(super) fn locks(&self, place: ItemPlace) -> bool {
        self.offer.locks(place)
    }

    pub(super) fn money(&self) -> u64 {
        self.offer.money
    }
}

pub(super) fn within(a: [f32; 3], b: [f32; 3], range: f64) -> bool {
    DVec3::from_array(a.map(f64::from)).distance_squared(DVec3::from_array(b.map(f64::from))) <= range * range
}

impl Zone {
    pub(super) fn trade_request(&mut self, entity: EntityId, request: TradeRequest) {
        if matches!(request, TradeRequest::Answer(_) | TradeRequest::Decide)
            && self.residents.get(&entity).is_some_and(|player| !player.alive())
        {
            tracing::debug!(%entity, ?request, "ignored trade request from a dead character");
            return;
        }
        if self.remote_trade_request(entity, &request) {
            return;
        }
        self.check_trade_end(entity);
        match request {
            TradeRequest::Ask(target) => self.ask_trade(entity, target),
            TradeRequest::Answer(accept) => self.answer_trade(entity, accept),
            TradeRequest::Offer(request) => {
                let result = self.offer_trade_item(entity, &request);
                let (code, detail) = match result {
                    Ok(()) => (ItemCode::Ok, None),
                    Err(ItemError::FamiliarNotEmpty) => (
                        ItemCode::NotAllowed,
                        Some(crate::zone::familiars::detail("familiars.not_empty")),
                    ),
                    Err(error) => (error.into(), None),
                };
                self.send_item_result(entity, request.seq, code, detail);
            }
            TradeRequest::Decide => self.decide_trade(entity),
            TradeRequest::Cancel if self.trade(entity).is_none() => {
                tracing::debug!(%entity, "ignored TradeCancel without an active trade");
            }
            TradeRequest::Cancel => self.cancel_trade(entity, TradeReason::Cancelled),
        }
    }

    fn trade(&self, entity: EntityId) -> Option<&Trade> {
        self.residents.get(&entity)?.inventory.trade.as_ref()
    }

    fn trade_mut(&mut self, entity: EntityId) -> Option<&mut Trade> {
        self.residents.get_mut(&entity)?.inventory.trade.as_mut()
    }

    fn ask_trade(&mut self, asker: EntityId, target: EntityId) {
        if self.trade(asker).is_some() {
            self.send_trade_state(asker, None, None);
            return;
        }
        if let Err(reason) = self.check_trade_ask(asker, target) {
            self.send_trade_state(asker, Some(reason), None);
            return;
        }
        let now = self.tick_at;
        let deadline = now + self.simulation.inventory.trade_answer_timeout;
        let Some(asking) = self.residents.get_mut(&asker) else {
            return;
        };
        asking.inventory.next_trade_ask = Some(now + self.simulation.inventory.trade_ask_interval);
        let name = asking.spawn.name.clone();
        let session = |partner, phase| Trade {
            partner,
            phase,
            by: asker,
            deadline,
            offer: Offer::default(),
            committing: false,
        };
        asking.inventory.trade = Some(session(target, TradePhase::Waiting));
        let asked = self.residents.get_mut(&target).map(|asked| {
            asked.inventory.trade = Some(session(asker, TradePhase::Asked));
        });
        // specs/32 trade note: the target's asked state goes before `TradeAsked`, so the client has the asked
        // session the invitation attaches to (IWN-082).
        self.send_trade_state(target, None, None);
        if asked.is_some()
            && let Some(asked) = self.residents.get(&target)
        {
            asked.output.send(
                Role::World,
                ServerMessage::TradeAsked(TradeAsked { from: asker, name }),
            );
        }
        self.send_trade_state(asker, None, None);
    }

    fn check_trade_ask(&self, asker: EntityId, target: EntityId) -> Result<(), TradeReason> {
        let a = self
            .residents
            .get(&asker)
            .filter(|player| asker != target && player.alive() && !player.frozen)
            .ok_or(TradeReason::NotAllowed)?;
        let b = self
            .residents
            .get(&target)
            .filter(|player| player.alive() && !player.frozen);
        if b.is_none()
            && !self
                .simulation
                .world_sessions(self.world)
                .into_iter()
                .any(|session| {
                    session.entity == target
                        && session.resident_zone().is_some()
                        && session.state.borrow().hp != 0
                })
        {
            return Err(TradeReason::NotAllowed);
        }
        if a.inventory.next_trade_ask.is_some_and(|next| self.tick_at < next) {
            return Err(TradeReason::Busy);
        }
        let b = b
            .filter(|b| {
                within(
                    a.spawn.position,
                    b.spawn.position,
                    self.simulation.inventory.trade_range,
                )
            })
            .ok_or(TradeReason::TooFar)?;
        if self.simulation.social(self.world).is_some_and(|social| {
            b.session.declines(
                a.character.id,
                a.gm_level,
                usize::from(social.settings.blocks_max),
            )
        }) {
            return Err(TradeReason::Declined);
        }
        if [a, b].into_iter().any(|player| {
            player.inventory.has_trade()
                || player.inventory.stall.is_some()
                || player.inventory.has_npc_session()
                || player.dialogue.has_window()
                || player.inventory.transfer_pending
        }) {
            return Err(TradeReason::Busy);
        }
        if !self.trade_allowed(a, b.inventory_rule_view()) {
            return Err(TradeReason::NotAllowed);
        }
        Ok(())
    }

    fn trade_allowed(&self, asker: &Resident, target: cs_script::Value) -> bool {
        let args = [asker.inventory_rule_view(), target];
        item_rule(Some(&self.rules), "trade_allowed", &args)
            .and_then(|result| result.as_bool().or_else(|| result.field("allowed")?.as_bool()))
            .unwrap_or(false)
    }

    fn answer_trade(&mut self, entity: EntityId, accept: bool) {
        let Some(partner) = self
            .trade(entity)
            .filter(|trade| trade.phase == TradePhase::Asked)
            .map(|trade| trade.partner)
        else {
            tracing::debug!(%entity, "ignored TradeAnswer without a pending invitation");
            return;
        };
        if !accept {
            self.cancel_trade(entity, TradeReason::Declined);
            return;
        }
        for id in [entity, partner] {
            if let Some(player) = self.residents.get_mut(&id) {
                player.close_mall(Some(ItemCode::Busy));
                player.close_npc_window(Some(ItemCode::Trading));
            }
            if let Some(trade) = self.trade_mut(id) {
                trade.phase = TradePhase::Open;
            }
            self.send_trade_state(id, None, None);
        }
    }

    fn send_trade_state(&self, entity: EntityId, reason: Option<TradeReason>, detail: Option<ItemDetail>) {
        let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) else {
            return;
        };
        let trade = player.inventory.trade.as_ref();
        let partner = trade.and_then(|trade| self.residents.get(&trade.partner));
        player.output.send(
            Role::World,
            ServerMessage::TradeState(TradeState {
                state: trade.map_or(TradePhase::None, |trade| trade.phase),
                partner: partner.map(|other| TradePartner {
                    id: other.spawn.id,
                    name: other.spawn.name.clone(),
                }),
                decided_self: trade.is_some_and(|trade| trade.offer.decided),
                decided_partner: partner
                    .and_then(|other| other.inventory.trade.as_ref())
                    .is_some_and(|trade| trade.offer.decided),
                reason,
                detail,
            }),
        );
    }

    fn offer_trade_item(&mut self, entity: EntityId, request: &TradeOffer) -> ItemOutcome<()> {
        let result = self.reserve_trade_item(entity, request);
        if result.is_ok() {
            self.send_trade_offer(entity);
        }
        result
    }

    fn reserve_trade_item(&mut self, entity: EntityId, request: &TradeOffer) -> ItemOutcome<()> {
        let profile = &self.simulation.inventory;
        let player = self
            .residents
            .get_mut(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemError::Stale)?;
        let alive = player.alive();
        let trade = player.inventory.trade.as_mut().filter(|trade| trade.open());
        if alive
            && trade.is_some()
            && let Some(slot) = player.character.state.inventory.iter().find(|slot| {
                slot.place.area == request.at.area
                    && slot.place.index == request.at.index
                    && slot.item.serial == request.serial
            })
        {
            crate::inventory::check_familiar(Some(&player.familiar), &slot.item)
                .map_err(|_| ItemError::FamiliarNotEmpty)?;
        }
        reserve_item(
            profile,
            &player.character.state.inventory,
            &player.inventory.locked_places,
            alive,
            trade.map(|trade| &mut trade.offer),
            request,
        )
    }

    pub(super) fn offer_trade_money(&mut self, entity: EntityId, amount: u64) -> ItemCode {
        if let Some(code) = self.offer_remote_money(entity, amount) {
            return code;
        }
        self.check_trade_end(entity);
        let Some(player) = self.residents.get_mut(&entity).filter(|player| !player.frozen) else {
            return ItemCode::Stale;
        };
        if !player.alive() {
            return ItemCode::Dead;
        }
        let Some(trade) = player
            .inventory
            .trade
            .as_mut()
            .filter(|trade| trade.open() && !trade.offer.decided)
        else {
            return ItemCode::WrongState;
        };
        if amount > player.character.state.money.saturating_sub(trade.offer.money) {
            return ItemCode::NotEnoughMoney;
        }
        trade.offer.money += amount;
        self.send_trade_offer(entity);
        ItemCode::Ok
    }

    fn send_trade_offer(&mut self, entity: EntityId) {
        let Some(trade) = self.trade(entity) else { return };
        let partner = trade.partner;
        let items: Vec<_> = (0u8..)
            .zip(&trade.offer.items)
            .map(|(index, entry)| TradeEntry {
                index,
                inst: wire_item(&entry.item),
            })
            .collect();
        let money = trade.offer.money;
        if let Some(owner) = self.residents.get(&entity)
            && let Some(viewer) = self.residents.get(&partner)
        {
            let records = trade
                .offer
                .items
                .iter()
                .filter_map(|entry| owner.familiar.records.get(&entry.item.serial))
                .map(|record| self.wire_familiar_record(record));
            for message in super::super::familiars::record_messages(records, false, &[]) {
                viewer.output.send(Role::World, message);
            }
        }
        for (id, side) in [(entity, TradeSide::Own), (partner, TradeSide::Partner)] {
            if let Some(player) = self.residents.get(&id).filter(|player| !player.frozen) {
                player.output.send(
                    Role::World,
                    ServerMessage::TradeOffers(TradeOffers {
                        side,
                        items: items.clone(),
                        money,
                    }),
                );
            }
        }
        if self.simulation.inventory.trade_change_clears_decision
            && self.trade(partner).is_some_and(|trade| trade.offer.decided)
        {
            if let Some(trade) = self.trade_mut(partner) {
                trade.offer.decided = false;
            }
            self.send_trade_state(entity, None, None);
            self.send_trade_state(partner, None, None);
        }
    }

    fn decide_trade(&mut self, entity: EntityId) {
        let Some(trade) = self
            .trade_mut(entity)
            .filter(|trade| trade.open() && !trade.offer.decided)
        else {
            tracing::debug!(%entity, "ignored TradeDecide without a pending decision");
            return;
        };
        trade.offer.decided = true;
        let (asker, partner) = (trade.by, trade.partner);
        if !self.trade(partner).is_some_and(|trade| trade.offer.decided) {
            self.send_trade_state(entity, None, None);
            self.send_trade_state(partner, None, None);
            return;
        }
        let asked = if asker == entity { partner } else { entity };
        match self.plan_trade(asker, asked) {
            Ok(plan) => {
                for id in [asker, asked] {
                    if let Some(trade) = self.trade_mut(id) {
                        trade.committing = true;
                    }
                }
                self.begin_item_transfer_with(plan, TransferReply::Trade(asker));
            }
            Err((side, error)) => {
                let name = self.residents.get(&side).map(|player| player.spawn.name.as_str());
                self.finish_trade(asker, TradeReason::Failed, Some(failure_detail(name, error)));
            }
        }
    }

    fn plan_trade(&self, asker: EntityId, asked: EntityId) -> Result<ItemTransfer, (EntityId, ItemError)> {
        let side = |entity| {
            self.residents
                .get(&entity)
                .zip(self.trade(entity))
                .ok_or((entity, ItemError::Stale))
        };
        let (a, a_offer) = side(asker)?;
        let (b, b_offer) = side(asked)?;
        let (a_places, a_items) = self
            .take_trade_offer(a, &a_offer.offer)
            .map_err(|error| (asker, error))?;
        let (b_places, b_items) = self
            .take_trade_offer(b, &b_offer.offer)
            .map_err(|error| (asked, error))?;
        let a_money = (a_offer.offer.money, b_offer.offer.money);
        let b_money = (b_offer.offer.money, a_offer.offer.money);
        let a_holdings = self
            .receive_trade(a, a_places, &b_items, a_money)
            .map_err(|error| (asker, error))?;
        let b_holdings = self
            .receive_trade(b, b_places, &a_items, b_money)
            .map_err(|error| (asked, error))?;
        let time = now();
        let mut audit = trade_log(a, trade_party(b), a_items, a_offer.offer.money, time);
        audit.extend(trade_log(b, trade_party(a), b_items, b_offer.offer.money, time));
        Ok(ItemTransfer {
            quests: Default::default(),
            characters: vec![(a.character.id, a_holdings), (b.character.id, b_holdings)],
            storage: None,
            log: audit,
        })
    }

    fn take_trade_offer(&self, player: &Resident, offer: &Offer) -> ItemOutcome<(Places, Vec<ItemInstance>)> {
        let profile = &self.simulation.inventory;
        let mut places = from_slots(&player.character.state.inventory);
        let mut items = Vec::new();
        let time = u64::try_from(now()).unwrap_or_default();
        for entry in &offer.items {
            let current = places
                .get(&entry.place)
                .filter(|item| {
                    item.serial == entry.item.serial
                        && profile.exists(entry.place, &places, false)
                        && item.expires.is_none_or(|expiry| expiry > time)
                })
                .ok_or(ItemError::Stale)?;
            check_trade_item(profile, &places, entry.place, current, entry.item.count)?;
            if player.inventory.locked_places.contains(&entry.place) {
                return Err(ItemError::Busy);
            }
            let split = current.count > entry.item.count;
            let mut item = take(&mut places, entry.place, entry.item.serial, entry.item.count)?;
            if split {
                let serials = self.simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
                serials.refill(&self.simulation.storage, self.world);
                item.serial = serials
                    .allocate(self.world, 1)?
                    .into_iter()
                    .next()
                    .ok_or(ItemError::Other)?;
            }
            items.push(item);
        }
        if places.keys().any(|&place| !profile.exists(place, &places, false)) {
            return Err(ItemError::NotAllowed);
        }
        Ok((places, items))
    }

    pub(super) fn receive_trade(
        &self,
        player: &Resident,
        mut places: Places,
        items: &[ItemInstance],
        (sent, received): (u64, u64),
    ) -> ItemOutcome<ItemHoldings> {
        let profile = &self.simulation.inventory;
        let money = balance(
            balance(player.character.state.money, -i128::from(sent), profile.money_max)?,
            i128::from(received),
            profile.money_max,
        )?;
        let mut candidate = player.character.clone();
        candidate.state.money = money;
        candidate.state.inventory = into_slots(places.clone()).into();
        let mut context = player.item_player(&self.rules);
        context.character = &candidate;
        for item in items {
            places = profile.put_displaced(&places, item, &context)?;
        }
        let weight = profile.weight(&places, false);
        let slots = into_slots(places);
        let input = if profile.custom_capacity {
            candidate.state.inventory = slots.clone().into();
            let view = self
                .simulation
                .stats
                .live_view(
                    &candidate,
                    player.spawn.id,
                    player.spawn.form,
                    player.spawn.state,
                    &self.rules,
                    &player.status_effects,
                )
                .map_err(|_| ItemError::Other)?;
            Some(
                player_view(
                    &candidate,
                    &view.spawn,
                    &view.rule_stats,
                    player.gm_level,
                    posture(player),
                )
                .value(),
            )
        } else {
            None
        };
        check_weight(weight, capacity(profile, &self.rules, input.as_ref()))?;
        Ok(ItemHoldings {
            slots,
            money,
            revision: player.character.state.item_revision,
        })
    }

    pub(in crate::zone) fn cancel_trade(&mut self, entity: EntityId, reason: TradeReason) {
        if let Some(seat) = self.remote_seat(entity) {
            seat.cancel(reason);
        }
        self.cancel_local_trade(entity, reason);
    }

    pub(in crate::zone) fn cancel_local_trade(&mut self, entity: EntityId, reason: TradeReason) {
        if self.trade(entity).is_some_and(|trade| !trade.committing) {
            self.finish_trade(entity, reason, None);
        }
    }

    pub(super) fn finish_trade(&mut self, entity: EntityId, reason: TradeReason, detail: Option<ItemDetail>) {
        let Some(partner) = self.trade(entity).map(|trade| trade.partner) else {
            return;
        };
        for id in [entity, partner] {
            if let Some(player) = self.residents.get_mut(&id) {
                player.inventory.trade = None;
            }
            self.send_trade_state(id, Some(reason), detail.clone());
        }
    }

    pub(super) fn finish_trade_commit(&mut self, entity: EntityId, result: ItemOutcome<()>) {
        match result {
            Ok(()) => self.finish_trade(entity, TradeReason::Done, None),
            Err(error) => self.finish_trade(entity, TradeReason::Failed, Some(failure_detail(None, error))),
        }
    }

    fn check_trade_end(&mut self, entity: EntityId) {
        let Some(trade) = self.trade(entity).filter(|trade| !trade.committing) else {
            return;
        };
        let active = self
            .residents
            .get(&entity)
            .zip(self.residents.get(&trade.partner))
            .is_some_and(|(a, b)| {
                !a.frozen
                    && !b.frozen
                    && a.alive()
                    && b.alive()
                    && within(
                        a.spawn.position,
                        b.spawn.position,
                        2.0 * self.simulation.inventory.trade_range,
                    )
            });
        if !active {
            self.finish_trade(entity, TradeReason::Left, None);
        } else if !trade.open() && self.tick_at >= trade.deadline {
            self.finish_trade(entity, TradeReason::Cancelled, None);
        }
    }

    pub(super) fn tick_trades(&mut self) {
        for player in self.residents.values_mut() {
            if let Some(seat) = player.inventory.remote.seat() {
                seat.expire(self.tick_at);
                if seat.open() {
                    player.close_mall(Some(ItemCode::Busy));
                }
            }
        }
        let open: Vec<_> = self
            .residents
            .iter()
            .filter_map(|(&id, player)| {
                player
                    .inventory
                    .trade
                    .as_ref()
                    .filter(|trade| trade.by == id)
                    .map(|_| id)
            })
            .collect();
        for id in open {
            self.check_trade_end(id);
        }
    }
}

fn reserve_item(
    profile: &crate::inventory::InventoryProfile,
    inventory: &[cs_storage::InventorySlot],
    locked_places: &std::collections::BTreeSet<ItemPlace>,
    alive: bool,
    trade: Option<&mut Offer>,
    request: &TradeOffer,
) -> ItemOutcome<()> {
    if alive && trade.is_none() {
        return Err(ItemError::WrongState);
    }
    let place = ItemPlace {
        area: request.at.area,
        index: request.at.index,
    };
    let places = from_slots(inventory);
    let item = places
        .get(&place)
        .filter(|item| item.serial == request.serial && profile.exists(place, &places, false))
        .ok_or(ItemError::Stale)?;
    if !alive {
        return Err(ItemError::Refused(ItemCode::Dead));
    }
    let trade = trade.ok_or(ItemError::WrongState)?;
    check_trade_item(profile, &places, place, item, request.count)?;
    if trade.decided {
        return Err(ItemError::WrongState);
    }
    if locked_places.contains(&place) {
        return Err(ItemError::Busy);
    }
    let previous = trade.items.iter_mut().find(|entry| entry.place == place);
    if previous
        .as_ref()
        .is_some_and(|entry| entry.item.serial != request.serial)
    {
        return Err(ItemError::Busy);
    }
    let reserved = previous.as_ref().map_or(0, |entry| entry.item.count);
    let left = item.count.saturating_sub(reserved);
    let count = if request.count == 0 { left } else { request.count };
    if count == 0 || count > left {
        return Err(ItemError::NotAllowed);
    }
    if let Some(entry) = previous {
        entry.item.count += count;
    } else {
        if trade.items.len() >= profile.trade_max_items {
            return Err(ItemError::Space);
        }
        let mut item = item.clone();
        item.count = count;
        trade.items.push(OfferedItem { place, item });
    }
    Ok(())
}

fn failure_detail(name: Option<&str>, error: ItemError) -> ItemDetail {
    let cause = match ItemCode::from(error) {
        ItemCode::Stale => "stale",
        ItemCode::NotAllowed => "not_allowed",
        ItemCode::NoSpace => "no_space",
        ItemCode::TooHeavy => "too_heavy",
        ItemCode::NotEnoughMoney => "not_enough_money",
        ItemCode::MoneyLimit => "money_limit",
        ItemCode::Busy => "busy",
        _ => "storage",
    };
    let detail = name.map_or_else(
        || cause.to_owned(),
        |name| {
            let name = name
                .get(..name.floor_char_boundary(64 - cause.len() - 3))
                .unwrap_or(name);
            format!("{name} ({cause})")
        },
    );
    ItemDetail {
        text: "items.trade.failed".into(),
        args: vec![detail],
    }
}

pub(super) fn check_trade_item(
    profile: &crate::inventory::InventoryProfile,
    places: &Places,
    place: ItemPlace,
    item: &ItemInstance,
    count: u32,
) -> ItemOutcome<()> {
    let allowed = profile
        .areas
        .get(&place.area)
        .is_some_and(|area| area.trade && !area.locked_out)
        && !profile.has_flag(item, "no_trade")
        && ((count != 0 && count < item.count) || profile.can_remove(place, places));
    allowed.then_some(()).ok_or(ItemError::NotAllowed)
}

/// ISV-110 (Q-1700): what `from` gives `to` in a trade, each item and the money as two rows of
/// the same shape (time, serial, item, count, durability, state, from, to, zone, amount):
/// `trade_out` for the giver and `trade_in` for the receiver.
fn trade_log(
    from: &Resident,
    to: ItemParty,
    items: Vec<ItemInstance>,
    money: u64,
    time: i64,
) -> Vec<ItemLogEntry> {
    let item_rows = items.into_iter().map(|item| (Some(item), 0));
    item_rows
        .chain((money != 0).then_some((None, money)))
        .flat_map(|(item, amount)| {
            let mut given = log(&from.character, ItemLogKind::TradeOut, item, amount, false, time);
            given.to = Some(to.clone());
            given_and_received(given)
        })
        .collect()
}

/// ISV-110 (Q-1700): the giver's `trade_out` row and the receiver's `trade_in` row of one
/// thing a trade moves; they differ only in their kind.
fn given_and_received(given: ItemLogEntry) -> [ItemLogEntry; 2] {
    let received = ItemLogEntry {
        kind: ItemLogKind::TradeIn,
        ..given.clone()
    };
    [
        ItemLogEntry {
            kind: ItemLogKind::TradeOut,
            ..given
        },
        received,
    ]
}

fn trade_party(player: &Resident) -> ItemParty {
    ItemParty::Character {
        id: player.character.id,
        name: player.character.name.clone(),
    }
}

#[cfg(test)]
mod log_tests {
    use cs_storage::{ItemInstance, ItemLogEntry, ItemLogKind, ItemParty};

    use super::{failure_detail, given_and_received};
    use crate::inventory::ItemError;

    /// ISV-076: a failed trade's detail names the side and the cause, as one `Args` value of
    /// at most 64 bytes (specs/32): a long name is cut to leave room for ` (cause)`.
    #[test]
    fn isv_076_a_failed_trade_names_the_side_and_cause_within_64_bytes() {
        for (error, cause) in [
            (ItemError::Stale, "stale"),
            (ItemError::NotAllowed, "not_allowed"),
            (ItemError::Space, "no_space"),
            (ItemError::Heavy, "too_heavy"),
            (ItemError::Funds, "not_enough_money"),
            (ItemError::MoneyLimit, "money_limit"),
            (ItemError::Busy, "busy"),
            (ItemError::Other, "storage"),
        ] {
            let detail = failure_detail(Some("Trader"), error);
            assert_eq!(detail.text, "items.trade.failed");
            assert_eq!(detail.args, [format!("Trader ({cause})")]);
            assert_eq!(failure_detail(None, error).args, [cause]);
        }
        let long = "N".repeat(70);
        let [cut] = failure_detail(Some(&long), ItemError::NotAllowed)
            .args
            .try_into()
            .unwrap();
        assert_eq!(cut, format!("{} (not_allowed)", "N".repeat(50)));
        assert_eq!(cut.len(), 64);
    }

    /// ISV-110 (Q-1700): a trade writes both rows for each item and each amount of money it
    /// moves: `trade_out` for the giver and `trade_in` for the receiver, with the same time,
    /// serial, item, count, from, to, zone and money.
    #[test]
    fn isv_110_q_1700_a_trade_writes_trade_out_for_the_giver_and_trade_in_for_the_receiver() {
        let party = |id, name: &str| ItemParty::Character {
            id: cs_storage::CharId(id),
            name: name.into(),
        };
        let given = ItemLogEntry {
            time: 1_700,
            kind: ItemLogKind::Gm,
            item: Some(ItemInstance {
                serial: 77,
                item: 2001,
                count: 3,
                durability: 90,
                state: 0,
                expires: None,
                props: Vec::new(),
            }),
            related_serial: None,
            from: Some(party(1, "Giver")),
            to: Some(party(2, "Receiver")),
            zone: 4,
            money: 0,
        };
        let [out, received] = given_and_received(given.clone());
        assert_eq!(
            out,
            ItemLogEntry {
                kind: ItemLogKind::TradeOut,
                ..given.clone()
            }
        );
        assert_eq!(
            received,
            ItemLogEntry {
                kind: ItemLogKind::TradeIn,
                ..given
            }
        );
        assert_eq!(
            (out.kind.as_str(), received.kind.as_str()),
            ("trade_out", "trade_in")
        );
    }
}
