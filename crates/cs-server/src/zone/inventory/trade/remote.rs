//! A remote trade belongs to two world sessions. Each zone retains authority over its own
//! character's inventory, including reservations and the application of a committed exchange.
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cs_proto::{
    EntityId, InventoryReason, ItemCode, ItemDetail, Role, ServerMessage, TradeAsked, TradeEntry,
    TradeOffers, TradePartner, TradePhase, TradeReason, TradeSide, TradeState,
};
use cs_storage::{CharId, ItemInstance, ItemLogEntry, ItemParty, ItemPlace, ItemTransfer, WorldId};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::{Offer, TradeRequest, failure_detail, reserve_item, trade_log};
use crate::inventory::{ItemError, ItemOutcome, Places, wire_item};
use crate::net::SessionOutput;
use crate::zone::inventory::{TransferCharacter, TransferReply, board, windows::Window};
use crate::zone::{Resident, Simulation, Zone, ZoneHandle, ZoneSession};

#[derive(Clone, Default)]
pub(in crate::zone) struct Slot(Arc<Mutex<Option<Seat>>>);

impl Slot {
    pub(in crate::zone) fn seat(&self) -> Option<Seat> {
        let mut current = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let seat = current.as_ref()?;
        if seat.lock().phase == Phase::Ended {
            *current = None;
            None
        } else {
            Some(seat.clone())
        }
    }

    fn set(&self, seat: Seat) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(seat);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Reserving,
    Funding(Option<TradeReason>),
    Waiting(Instant),
    Open,
    Settling,
    Committing,
    Ended,
}

impl Phase {
    fn open(self) -> bool {
        matches!(self, Self::Open | Self::Settling | Self::Committing)
    }
}

#[derive(Clone)]
pub(in crate::zone) struct Seat {
    pair: Arc<Mutex<Pair>>,
    asker: bool,
}

struct Pair {
    asker: Side,
    owner: Side,
    phase: Phase,
    /// The owner has been sent its ask (`TradeState { asked }` and `TradeAsked`).
    owner_asked: bool,
}

struct Side {
    id: CharId,
    peer: TradePartner,
    output: SessionOutput,
    offer: Offer,
}

impl Side {
    fn new(session: &ZoneSession) -> Self {
        Self {
            id: session.char_id,
            peer: TradePartner {
                id: session.entity,
                name: session.name(),
            },
            output: session.output.clone(),
            offer: Offer::default(),
        }
    }

    fn send(&self, message: ServerMessage) {
        if message.states().contains(&self.output.state()) {
            self.output.send(Role::World, message);
        }
    }

    fn party(&self) -> ItemParty {
        ItemParty::Character {
            id: self.id,
            name: self.peer.name.clone(),
        }
    }
}

impl Pair {
    fn sides(&self, asker: bool) -> (&Side, &Side) {
        if asker {
            (&self.asker, &self.owner)
        } else {
            (&self.owner, &self.asker)
        }
    }

    fn sides_mut(&mut self, asker: bool) -> (&mut Side, &mut Side) {
        if asker {
            (&mut self.asker, &mut self.owner)
        } else {
            (&mut self.owner, &mut self.asker)
        }
    }

    fn state(&self, asker: bool, reason: Option<TradeReason>, detail: Option<ItemDetail>) {
        let state = match self.phase {
            Phase::Waiting(_) if asker => TradePhase::Waiting,
            Phase::Waiting(_) => TradePhase::Asked,
            phase if phase.open() => TradePhase::Open,
            _ => TradePhase::None,
        };
        let (side, partner) = self.sides(asker);
        side.send(ServerMessage::TradeState(TradeState {
            state,
            partner: (state != TradePhase::None).then(|| partner.peer.clone()),
            decided_self: state == TradePhase::Open && side.offer.decided,
            decided_partner: state == TradePhase::Open && partner.offer.decided,
            reason,
            detail,
        }));
    }

    fn end(&mut self, reason: TradeReason, detail: Option<ItemDetail>) {
        let previous = std::mem::replace(&mut self.phase, Phase::Ended);
        if !matches!(previous, Phase::Ended | Phase::Reserving | Phase::Funding(_)) {
            self.state(true, Some(reason), detail.clone());
            if self.owner_asked {
                self.state(false, Some(reason), detail);
            }
        }
    }

    /// Whether the ask is waiting for its owner to be told of it.
    fn owner_unasked(&self) -> bool {
        matches!(self.phase, Phase::Waiting(_)) && !self.owner_asked
    }

    /// MSG-165 (Q-1675): the owner's `TradeState { asked }`, then `TradeAsked`.
    fn ask_owner(&mut self) {
        self.owner_asked = true;
        self.state(false, None, None);
        self.owner.send(ServerMessage::TradeAsked(TradeAsked {
            from: self.asker.peer.id,
            name: self.asker.peer.name.clone(),
        }));
    }

    fn publish_offer(&mut self, asker: bool, clears_decision: bool) {
        let (side, partner) = self.sides_mut(asker);
        let items: Vec<_> = (0u8..)
            .zip(&side.offer.items)
            .map(|(index, entry)| TradeEntry {
                index,
                inst: wire_item(&entry.item),
            })
            .collect();
        for (recipient, which) in [(&*side, TradeSide::Own), (&*partner, TradeSide::Partner)] {
            recipient.send(ServerMessage::TradeOffers(TradeOffers {
                side: which,
                items: items.clone(),
                money: side.offer.money,
            }));
        }
        if clears_decision && partner.offer.decided {
            partner.offer.decided = false;
            self.state(true, None, None);
            self.state(false, None, None);
        }
    }
}

impl Seat {
    fn lock(&self) -> MutexGuard<'_, Pair> {
        self.pair.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn other(&self) -> Self {
        Self {
            pair: self.pair.clone(),
            asker: !self.asker,
        }
    }

    fn matches(&self, player: &Resident) -> bool {
        player
            .inventory
            .remote
            .seat()
            .is_some_and(|seat| Arc::ptr_eq(&seat.pair, &self.pair))
    }

    pub(in crate::zone) fn open(&self) -> bool {
        self.lock().phase.open()
    }

    pub(in crate::zone) fn money(&self) -> u64 {
        let pair = self.lock();
        if pair.phase.open() {
            pair.sides(self.asker).0.offer.money
        } else {
            0
        }
    }

    pub(in crate::zone) fn locks(&self, place: ItemPlace) -> bool {
        let pair = self.lock();
        pair.phase.open() && pair.sides(self.asker).0.offer.locks(place)
    }

    pub(in crate::zone) fn cancel(&self, reason: TradeReason) {
        let mut pair = self.lock();
        match pair.phase {
            Phase::Funding(ref mut pending) => {
                pending.get_or_insert(reason);
            }
            Phase::Committing | Phase::Ended => {}
            _ => pair.end(reason, None),
        }
    }

    /// Tells the owner of its ask, unless the ask already ended or the owner was told.
    fn ask_owner(&self) {
        let mut pair = self.lock();
        if pair.owner_unasked() {
            pair.ask_owner();
        }
    }

    pub(super) fn expire(&self, now: Instant) {
        let mut pair = self.lock();
        if matches!(pair.phase, Phase::Waiting(deadline) if now >= deadline) {
            pair.end(TradeReason::Cancelled, None);
        }
    }
}

pub(in crate::zone) struct Ask {
    pub(in crate::zone) asker: ZoneSession,
    pub(in crate::zone) target: ZoneSession,
    pub(in crate::zone) fee: u64,
    pub(in crate::zone) post: u32,
    pub(in crate::zone) npc: Option<EntityId>,
}

struct Reservation(Seat);

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut pair = self.0.lock();
        if pair.phase == Phase::Reserving {
            pair.end(TradeReason::Cancelled, None);
        }
    }
}

struct TargetView {
    view: cs_script::Value,
    busy: bool,
    blocked: bool,
}

fn zone(simulation: &Simulation, world: WorldId, peer: &ZoneSession) -> Result<ZoneHandle, ItemCode> {
    let id = peer.resident_key().ok_or(ItemCode::Busy)?;
    simulation.zone_at(world, id).ok_or(ItemCode::Busy)
}

pub(in crate::zone) async fn ask(simulation: &Simulation, world: WorldId, ask: Ask) -> ItemCode {
    async fn start(simulation: &Simulation, world: WorldId, ask: Ask) -> Result<(), ItemCode> {
        // ROM-001: no trade crosses into or out of an event room.
        let (asker_key, target_key) = (ask.asker.resident_key(), ask.target.resident_key());
        if asker_key != target_key
            && (asker_key.is_some_and(|key| key.is_room()) || target_key.is_some_and(|key| key.is_room()))
        {
            return Err(ItemCode::Busy);
        }
        let target = zone(simulation, world, &ask.target)?;
        let asker = zone(simulation, world, &ask.asker)?;
        let asker_id = ask.asker.entity;
        let target_id = ask.target.entity;
        let gm = ask.asker.gm_level();
        let from = ask.asker.char_id;
        let view = target
            .remote_call(move |zone| zone.inspect_remote(target_id, from, gm))
            .await??;
        let seat = Seat {
            pair: Arc::new(Mutex::new(Pair {
                asker: Side::new(&ask.asker),
                owner: Side::new(&ask.target),
                phase: Phase::Reserving,
                owner_asked: false,
            })),
            asker: true,
        };
        let _reservation = Reservation(seat.clone());
        let ask_seat = seat.clone();
        let npc = ask.npc;
        asker
            .remote_call(move |zone| zone.reserve_asker(asker_id, ask_seat, view, npc))
            .await??;
        let target_seat = seat.other();
        let owner_seat = seat.other();
        target
            .remote_call(move |zone| zone.reserve_target(target_id, target_seat, from, gm))
            .await??;
        let (done, reply) = oneshot::channel();
        let fee = ask.fee;
        let post = ask.post;
        asker
            .remote_call(move |zone| zone.fund_remote(asker_id, seat, npc, fee, post, done))
            .await??;
        reply
            .await
            .map_err(|_| ItemCode::Other)?
            .map_err(ItemCode::from)?;
        // BLS-006 (Q-1675): the ask proceeds. The owner's zone ends its board session, then tells
        // it of the ask; an owner between zones has no session to end.
        let told = owner_seat.clone();
        let asked = match zone(simulation, world, &ask.target) {
            Ok(target) => target
                .remote_call(move |zone| zone.ask_remote_owner(target_id, &told))
                .await
                .is_ok(),
            Err(_) => false,
        };
        if !asked {
            owner_seat.ask_owner();
        }
        Ok(())
    }
    start(simulation, world, ask)
        .await
        .map_or_else(|code| code, |()| ItemCode::Ok)
}

type Job = Box<dyn FnOnce(&mut Zone) + Send>;
pub(in crate::zone) struct Command(Job);

impl ZoneHandle {
    async fn remote_call<T: Send + 'static>(
        &self,
        call: impl FnOnce(&mut Zone) -> T + Send + 'static,
    ) -> Result<T, ItemCode> {
        self.request(|reply| {
            crate::zone::Command::RemoteTrade(Command(Box::new(move |zone| {
                let _ = reply.send(call(zone));
            })))
        })
        .await
        .map_err(|_| ItemCode::Busy)
    }
}

pub(in crate::zone::inventory) struct Funding {
    seat: Seat,
    deadline: Duration,
    interval: Duration,
    done: oneshot::Sender<ItemOutcome<()>>,
}

impl Funding {
    pub(in crate::zone::inventory) fn complete(self, zone: &mut Zone, outcome: ItemOutcome<()>) {
        let mut pair = self.seat.lock();
        if let Phase::Funding(cancelled) = pair.phase {
            if outcome.is_ok() {
                // ISV-074: stamped on the zone's tick clock, the one `reserve_asker` checks it
                // against (as a local ask's is).
                let next = zone.tick_at + self.interval;
                if let Some(player) = zone.residents.get_mut(&pair.asker.peer.id) {
                    player.inventory.next_trade_ask = Some(next);
                }
                pair.phase = Phase::Waiting(Instant::now() + self.deadline);
                // Without a cancel the owner is told from its own zone (BLS-006, `ask`).
                if let Some(reason) = cancelled {
                    pair.ask_owner();
                    pair.state(true, None, None);
                    pair.end(reason, None);
                } else {
                    pair.state(true, None, None);
                }
            } else {
                pair.end(TradeReason::Cancelled, None);
            }
        }
        let _ = self.done.send(outcome);
    }
}

impl Zone {
    pub(in crate::zone) fn remote_trade_command(&mut self, command: Command) {
        command.0(self);
    }

    fn remote_player(&self, entity: EntityId) -> Result<&Resident, ItemCode> {
        self.residents
            .get(&entity)
            .filter(|p| !p.frozen && p.alive())
            .ok_or(ItemCode::NotAllowed)
    }

    pub(super) fn remote_seat(&self, entity: EntityId) -> Option<Seat> {
        self.residents.get(&entity)?.inventory.remote.seat()
    }

    fn blocks_trade(&self, player: &Resident, asker: CharId, gm: cs_storage::GmLevel) -> bool {
        self.simulation.social(self.world).is_some_and(|social| {
            player
                .session
                .declines(asker, gm, usize::from(social.settings.blocks_max))
        })
    }

    fn inspect_remote(
        &self,
        entity: EntityId,
        asker: CharId,
        gm: cs_storage::GmLevel,
    ) -> Result<TargetView, ItemCode> {
        let player = self.remote_player(entity)?;
        Ok(TargetView {
            view: player.inventory_rule_view(),
            // BLS-006 (Q-1675): the owner's own board session does not count.
            busy: remote_busy(player, board::sale_window(player)),
            blocked: self.blocks_trade(player, asker, gm),
        })
    }

    fn reserve_asker(
        &self,
        entity: EntityId,
        seat: Seat,
        target: TargetView,
        npc: Option<EntityId>,
    ) -> Result<(), ItemCode> {
        let player = self.remote_player(entity)?;
        if player
            .inventory
            .next_trade_ask
            .is_some_and(|next| self.tick_at < next)
            || target.busy
            || remote_busy(player, npc)
        {
            return Err(ItemCode::Busy);
        }
        if target.blocked || !self.trade_allowed(player, target.view) {
            return Err(ItemCode::NotAllowed);
        }
        player.inventory.remote.set(seat);
        Ok(())
    }

    fn reserve_target(
        &self,
        entity: EntityId,
        seat: Seat,
        asker: CharId,
        gm: cs_storage::GmLevel,
    ) -> Result<(), ItemCode> {
        let player = self.remote_player(entity)?;
        if remote_busy(player, board::sale_window(player)) {
            return Err(ItemCode::Busy);
        }
        if self.blocks_trade(player, asker, gm) {
            return Err(ItemCode::NotAllowed);
        }
        if seat.lock().phase != Phase::Reserving {
            return Err(ItemCode::NotAllowed);
        }
        player.inventory.remote.set(seat);
        Ok(())
    }

    /// BLS-006 (Q-1675): the ask to the post's owner proceeds. An open board session of the owner
    /// ends, its window closing (`NpcWindowClose { npc, sale_board }` without a code), before the
    /// owner's `TradeState { asked }` and `TradeAsked`.
    fn ask_remote_owner(&mut self, entity: EntityId, seat: &Seat) {
        let matches = self
            .residents
            .get(&entity)
            .is_some_and(|player| seat.matches(player));
        let mut pair = seat.lock();
        if !pair.owner_unasked() {
            return;
        }
        if matches
            && let Some(player) = self.residents.get_mut(&entity)
            && board::sale_window(player).is_some()
        {
            player.close_npc_window(None);
        }
        pair.ask_owner();
    }

    fn fund_remote(
        &mut self,
        entity: EntityId,
        seat: Seat,
        npc: Option<EntityId>,
        fee: u64,
        post: u32,
        done: oneshot::Sender<ItemOutcome<()>>,
    ) -> Result<(), ItemCode> {
        let player = self.remote_player(entity)?;
        if player.character.state.money < fee {
            return Err(ItemCode::NotEnoughMoney);
        }
        if !seat.matches(player) || busy_except_trade(player, npc) {
            return Err(ItemCode::Busy);
        }
        if !self.simulation.board_settings.anywhere
            && !npc.is_some_and(|id| {
                self.checked_window(player, id, |window| window == Window::SaleBoard)
                    .is_ok()
            })
        {
            return Err(ItemCode::NotAllowed);
        }
        let plan = self.world_fee(player, fee, Some(board::audit(player, post, fee)));
        {
            let mut pair = seat.lock();
            if pair.phase != Phase::Reserving {
                return Err(ItemCode::NotAllowed);
            }
            pair.phase = Phase::Funding(None);
        }
        self.begin_item_transfer_with(
            plan,
            TransferReply::RemoteFee(Funding {
                seat,
                deadline: self.simulation.inventory.trade_answer_timeout,
                interval: self.simulation.inventory.trade_ask_interval,
                done,
            }),
        );
        Ok(())
    }

    pub(super) fn remote_trade_request(&mut self, entity: EntityId, request: &TradeRequest) -> bool {
        let Some(seat) = self.remote_seat(entity) else {
            return false;
        };
        seat.expire(Instant::now());
        let Some(player) = self.residents.get(&entity) else {
            return false;
        };
        let mut pair = seat.lock();
        match request {
            TradeRequest::Ask(_) if pair.phase == Phase::Ended => return false,
            TradeRequest::Ask(_) => {
                let reason =
                    matches!(pair.phase, Phase::Reserving | Phase::Funding(_)).then_some(TradeReason::Busy);
                pair.state(seat.asker, reason, None);
            }
            TradeRequest::Cancel => {
                drop(pair);
                seat.cancel(TradeReason::Cancelled);
            }
            TradeRequest::Answer(accept) if !seat.asker && matches!(pair.phase, Phase::Waiting(_)) => {
                if *accept {
                    pair.phase = Phase::Open;
                    if let Some(player) = self.residents.get_mut(&entity) {
                        player.close_mall(Some(ItemCode::Busy));
                        player.close_npc_window(Some(ItemCode::Trading));
                    }
                    pair.state(true, None, None);
                    pair.state(false, None, None);
                } else {
                    pair.end(TradeReason::Declined, None);
                }
            }
            TradeRequest::Offer(request) => {
                let open = pair.phase.open();
                let result = reserve_item(
                    &self.simulation.inventory,
                    &player.character.state.inventory,
                    &player.inventory.locked_places,
                    player.alive(),
                    open.then(|| &mut pair.sides_mut(seat.asker).0.offer),
                    request,
                );
                if result.is_ok() {
                    pair.publish_offer(seat.asker, self.simulation.inventory.trade_change_clears_decision);
                }
                self.send_item_result(
                    entity,
                    request.seq,
                    result.map_or_else(Into::into, |()| ItemCode::Ok),
                    None,
                );
            }
            TradeRequest::Decide if pair.phase == Phase::Open => {
                let (side, other) = pair.sides_mut(seat.asker);
                if !side.offer.decided {
                    side.offer.decided = true;
                    if other.offer.decided {
                        pair.phase = Phase::Settling;
                        let simulation = self.simulation.clone();
                        let world = self.world;
                        drop(pair);
                        tokio::spawn(settle(simulation, world, seat));
                    } else {
                        pair.state(true, None, None);
                        pair.state(false, None, None);
                    }
                }
            }
            _ => {}
        }
        true
    }

    pub(super) fn offer_remote_money(&mut self, entity: EntityId, amount: u64) -> Option<ItemCode> {
        let seat = self.remote_seat(entity)?;
        let player = self.residents.get(&entity)?;
        if !player.alive() {
            return Some(ItemCode::Dead);
        }
        let mut pair = seat.lock();
        if pair.phase != Phase::Open {
            return Some(ItemCode::WrongState);
        }
        let offer = &mut pair.sides_mut(seat.asker).0.offer;
        if offer.decided {
            return Some(ItemCode::WrongState);
        }
        if amount > player.character.state.money.saturating_sub(offer.money) {
            return Some(ItemCode::NotEnoughMoney);
        }
        offer.money += amount;
        pair.publish_offer(seat.asker, self.simulation.inventory.trade_change_clears_decision);
        Some(ItemCode::Ok)
    }
}

fn busy_except_trade(player: &Resident, board_npc: Option<EntityId>) -> bool {
    let inv = &player.inventory;
    let board_window = inv
        .window
        .as_ref()
        .is_some_and(|window| window.window == Window::SaleBoard && board_npc == Some(window.npc));
    inv.transfer_pending
        || inv.quest_save_pending()
        || inv.stall.is_some()
        || player.dialogue.has_window()
        || (inv.has_npc_session() && !board_window)
}

fn remote_busy(player: &Resident, board_npc: Option<EntityId>) -> bool {
    busy_except_trade(player, board_npc) || player.inventory.has_trade()
}

struct Prepared {
    entity: EntityId,
    places: Places,
    items: Vec<ItemInstance>,
    money: u64,
    log: Vec<ItemLogEntry>,
}

struct RemoteTransfer {
    character: TransferCharacter,
    quests: Option<crate::zone::inventory::QuestRecords>,
}

impl Zone {
    fn prepare_remote(&mut self, entity: EntityId, seat: &Seat) -> ItemOutcome<Prepared> {
        let player = self.remote_player(entity).map_err(ItemError::Refused)?;
        if !seat.matches(player) {
            return Err(ItemError::Stale);
        }
        if player.inventory.transfer_pending || player.inventory.quest_save_pending() {
            return Err(ItemError::Busy);
        }
        let pair = seat.lock();
        if pair.phase != Phase::Settling {
            return Err(ItemError::Stale);
        }
        let (side, other) = pair.sides(seat.asker);
        let (places, items) = self.take_trade_offer(player, &side.offer)?;
        let money = side.offer.money;
        let log = trade_log(player, other.party(), items.clone(), money, crate::login::now());
        if let Some(player) = self.residents.get_mut(&entity) {
            player.inventory.transfer_pending = true;
        }
        Ok(Prepared {
            entity,
            places,
            items,
            money,
            log,
        })
    }

    fn plan_remote(
        &self,
        prepared: Prepared,
        received: Vec<ItemInstance>,
        money: u64,
    ) -> ItemOutcome<RemoteTransfer> {
        let player = self.remote_player(prepared.entity).map_err(ItemError::Refused)?;
        let holdings = self.receive_trade(player, prepared.places, &received, (prepared.money, money))?;
        let (character, quests) = self.plan_transfer_character(player, &holdings);
        Ok(RemoteTransfer { character, quests })
    }

    fn finish_remote(&mut self, entity: EntityId, applied: Option<TransferCharacter>) {
        if let Some(committed) = applied {
            self.apply_transfer_character(committed, InventoryReason::Trade, None);
        }
        if let Some(player) = self.residents.get_mut(&entity) {
            player.inventory.transfer_pending = false;
            for freeze in player.inventory.after_transfer_freeze.drain(..) {
                let _ = freeze.send(());
            }
        }
    }
}

struct ExchangeSide {
    session: ZoneSession,
    zone: Option<ZoneHandle>,
    committed: Option<TransferCharacter>,
}

impl ExchangeSide {
    async fn prepare(
        &mut self,
        simulation: &Simulation,
        world: WorldId,
        seat: Seat,
    ) -> ItemOutcome<Prepared> {
        loop {
            if seat.lock().phase != Phase::Settling {
                return Err(ItemError::Stale);
            }
            let Some(zone_id) = self.session.resident_key() else {
                // A ready packet installs the same world session in the destination.
                // A failed load or disconnect cancels the trade via WorldPresence.
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            };
            let zone = simulation.zone_at(world, zone_id).ok_or(ItemError::Stale)?;
            let entity = self.session.entity;
            let current = seat.clone();
            match zone
                .remote_call(move |zone| zone.prepare_remote(entity, &current))
                .await
            {
                Ok(Ok(prepared)) => {
                    self.zone = Some(zone);
                    return Ok(prepared);
                }
                Ok(Err(_)) if self.session.resident_key() != Some(zone_id) => continue,
                Ok(Err(error)) => return Err(error),
                Err(code) => return Err(ItemError::Refused(code)),
            }
        }
    }

    async fn plan(
        &self,
        prepared: Prepared,
        items: Vec<ItemInstance>,
        money: u64,
    ) -> ItemOutcome<RemoteTransfer> {
        let zone = self.zone.as_ref().ok_or(ItemError::Stale)?;
        zone.remote_call(move |zone| zone.plan_remote(prepared, items, money))
            .await
            .map_err(ItemError::Refused)?
    }

    async fn finish(self, committed: bool) {
        if let Some(zone) = self.zone {
            let entity = self.session.entity;
            let transfer = self.committed.filter(|_| committed);
            let _ = zone
                .remote_call(move |zone| zone.finish_remote(entity, transfer))
                .await;
        }
    }
}

async fn settle(simulation: Arc<Simulation>, world: WorldId, seat: Seat) {
    let online = simulation.board_sessions(world);
    let side = |asker| {
        let pair = seat.lock();
        let side = pair.sides(asker).0;
        let session = online
            .get(&side.id)
            .filter(|session| session.entity == side.peer.id)?;
        Some(ExchangeSide {
            session: session.clone(),
            zone: None,
            committed: None,
        })
    };
    let (Some(mut asker), Some(mut owner)) = (side(true), side(false)) else {
        seat.cancel(TradeReason::Left);
        return;
    };
    let result = exchange(&simulation, world, &seat, &mut asker, &mut owner).await;
    asker.finish(result.is_ok()).await;
    owner.finish(result.is_ok()).await;
    let mut pair = seat.lock();
    match result {
        Ok(()) => pair.end(TradeReason::Done, None),
        Err(detail) => pair.end(TradeReason::Failed, Some(detail)),
    }
}

async fn exchange(
    simulation: &Simulation,
    world: WorldId,
    seat: &Seat,
    asker: &mut ExchangeSide,
    owner: &mut ExchangeSide,
) -> Result<(), ItemDetail> {
    let ask_seat = if seat.asker { seat.clone() } else { seat.other() };
    let mut a = asker
        .prepare(simulation, world, ask_seat.clone())
        .await
        .map_err(|error| failure_detail(Some(&asker.session.name()), error))?;
    let mut b = owner
        .prepare(simulation, world, ask_seat.other())
        .await
        .map_err(|error| failure_detail(Some(&owner.session.name()), error))?;
    let (a_items, b_items) = (std::mem::take(&mut a.items), std::mem::take(&mut b.items));
    let (a_money, b_money) = (a.money, b.money);
    let mut log = std::mem::take(&mut a.log);
    log.append(&mut b.log);
    let a = asker
        .plan(a, b_items, b_money)
        .await
        .map_err(|error| failure_detail(Some(&asker.session.name()), error))?;
    let b = owner
        .plan(b, a_items, a_money)
        .await
        .map_err(|error| failure_detail(Some(&owner.session.name()), error))?;
    let storage_error = || failure_detail(None, ItemError::Other);
    let plan = ItemTransfer {
        quests: [
            (asker.session.char_id, a.quests),
            (owner.session.char_id, b.quests),
        ]
        .into_iter()
        .filter_map(|(id, quests)| Some((id, quests?)))
        .collect(),
        characters: vec![
            (
                asker.session.char_id,
                a.character.holdings.clone().ok_or_else(storage_error)?,
            ),
            (
                owner.session.char_id,
                b.character.holdings.clone().ok_or_else(storage_error)?,
            ),
        ],
        storage: None,
        log,
    };
    let write = {
        let mut pair = seat.lock();
        if pair.phase != Phase::Settling {
            return Err(storage_error());
        }
        let write = simulation
            .storage
            .commit_item_transfer(plan)
            .map_err(|_| storage_error())?;
        pair.phase = Phase::Committing;
        write
    };
    write.await.map_err(|_| storage_error())?;
    asker.committed = Some(a.character);
    owner.committed = Some(b.character);
    Ok(())
}
