use cs_proto::{
    EntityId, InventoryReason, ItemCode, ItemDetail, ItemSlot, MoneyMove, MoneyPlace, NpcWindow,
    NpcWindowClose, Role, ServerMessage, StorageOpen,
};
use cs_storage::{
    CharId, ItemHoldings, ItemInstance, ItemLogKind, ItemParty, ItemPlace, ItemTransfer, StorageOwner,
    StorageReply,
};
use tokio::sync::oneshot;

use crate::inventory::{
    AreaKind, InventoryProfile, ItemError, ItemOutcome, Places, balance, into_slots, log, wire_item,
    wire_place,
};
use crate::login::now;
use crate::zone::rules::{item_rule, item_rule_code};

use super::{Resident, TransferReply, Zone};

/// A storage snapshot after the NPC, rule and fee checks of ISV-071.
#[derive(Clone)]
pub(crate) struct StorageSession {
    pub(crate) npc: EntityId,
    pub(crate) area: u8,
    pub(crate) owner: StorageOwner,
    pub(crate) holdings: ItemHoldings,
    pub(crate) records: Vec<cs_proto::FamiliarRecord>,
    #[cfg(feature = "test-hooks")]
    pub(crate) skip_range_check: bool,
}

impl StorageSession {
    /// ISV-071 (Q-2428): the stored items whose place is at or past the area's `size` (the area
    /// was made smaller). They stay in the holdings, and so in every write of them, but are not
    /// shown, and no request can name their places (ISV-030 step 1: `stale`).
    fn outside(&self, profile: &InventoryProfile) -> usize {
        let size = profile.areas.get(&self.area).map_or(0, |area| area.size);
        self.holdings
            .slots
            .iter()
            .filter(|slot| slot.place.index >= size)
            .count()
    }

    pub(super) fn send(&self, player: &Resident, profile: &InventoryProfile) {
        let Some(area) = profile.areas.get(&self.area) else {
            return;
        };
        for message in super::super::familiars::record_messages(self.records.iter().cloned(), false, &[]) {
            player.output.send(Role::World, message);
        }
        player.output.send(
            Role::World,
            ServerMessage::StorageOpen(StorageOpen {
                npc: self.npc,
                area: self.area,
                size: area.size,
                pages: area.pages,
                money: self.holdings.money,
                slots: self
                    .holdings
                    .slots
                    .iter()
                    .filter(|slot| slot.place.index < area.size)
                    .map(|slot| ItemSlot {
                        pos: wire_place(slot.place),
                        inst: wire_item(&slot.item),
                    })
                    .collect(),
            }),
        );
    }
}

pub(super) struct StoragePlan {
    transfer: ItemTransfer,
    session: StorageSession,
}

impl StoragePlan {
    fn money(
        profile: &InventoryProfile,
        player: &Resident,
        session: &StorageSession,
        request: &MoneyMove,
    ) -> ItemOutcome<Self> {
        let deposit = request.from == MoneyPlace::Carried;
        let amount = i128::from(request.amount);
        let mut session = session.clone();
        let mut carried = player.character.state.money;
        let (from, to) = if deposit {
            (&mut carried, &mut session.holdings.money)
        } else {
            (&mut session.holdings.money, &mut carried)
        };
        *from = balance(*from, -amount, profile.money_max)?;
        *to = balance(*to, amount, profile.money_max)?;
        let kind = if deposit {
            ItemLogKind::Store
        } else {
            ItemLogKind::Withdraw
        };
        let mut row = log(&player.character, kind, None, request.amount, !deposit, now());
        if deposit {
            row.to = Some(ItemParty::Storage(session.owner));
        } else {
            row.from = Some(ItemParty::Storage(session.owner));
        }
        Ok(Self {
            transfer: ItemTransfer {
                quests: Default::default(),
                characters: vec![(
                    player.character.id,
                    ItemHoldings {
                        slots: player.character.state.inventory.to_vec(),
                        money: carried,
                        revision: player.character.state.item_revision,
                    },
                )],
                storage: Some((session.owner, session.holdings.clone())),
                log: vec![row],
            },
            session,
        })
    }

    pub(super) fn new(
        profile: &InventoryProfile,
        player: &Resident,
        session: &StorageSession,
        from: ItemPlace,
        to: ItemPlace,
        before: &Places,
        after: Places,
    ) -> Self {
        let time = now();
        let storage_party = ItemParty::Storage(session.owner);
        let mut audit = Vec::new();
        let store = |item: ItemInstance| {
            let mut row = log(&player.character, ItemLogKind::Store, Some(item), 0, false, time);
            row.to = Some(storage_party.clone());
            row
        };
        let withdraw = |mut item: ItemInstance, count| {
            item.count = count;
            let mut row = log(
                &player.character,
                ItemLogKind::Withdraw,
                Some(item),
                0,
                true,
                time,
            );
            row.from = Some(storage_party.clone());
            row
        };
        if profile.is_storage(from)
            && !profile.is_storage(to)
            && let Some(source) = before.get(&from)
        {
            let remaining = after
                .get(&from)
                .filter(|item| item.serial == source.serial)
                .map_or(0, |item| item.count);
            audit.push(withdraw(source.clone(), source.count - remaining));
            if let Some(returned) = after.get(&from).filter(|item| item.serial != source.serial) {
                audit.push(store(returned.clone()));
            }
        } else if profile.is_storage(to)
            && !profile.is_storage(from)
            && let Some(stored) = after.get(&to)
        {
            let previous = before.get(&to);
            let mut item = stored.clone();
            if let Some(previous) = previous {
                if previous.serial == stored.serial {
                    item.count -= previous.count;
                } else {
                    audit.push(withdraw(previous.clone(), previous.count));
                }
            }
            audit.push(store(item));
        }
        let (storage, carried): (Places, Places) = after
            .into_iter()
            .partition(|(place, _)| profile.is_storage(*place));
        let mut session = session.clone();
        session.holdings.slots = into_slots(storage);
        Self {
            transfer: ItemTransfer {
                quests: Default::default(),
                characters: vec![(
                    player.character.id,
                    ItemHoldings {
                        slots: into_slots(carried),
                        money: player.character.state.money,
                        revision: player.character.state.item_revision,
                    },
                )],
                storage: Some((session.owner, session.holdings.clone())),
                log: audit,
            },
            session,
        }
    }
}

pub(super) struct StorageMove {
    entity: EntityId,
    seq: u16,
    session: StorageSession,
    pub(super) done: oneshot::Sender<()>,
}

pub(super) struct StorageRead {
    pub(super) npc: EntityId,
    owner: StorageOwner,
    area: u8,
    fee: u64,
    read: StorageReply<ItemHoldings>,
}

struct OpenRefusal {
    code: ItemCode,
    detail: Option<ItemDetail>,
}

impl From<ItemCode> for OpenRefusal {
    fn from(code: ItemCode) -> Self {
        Self { code, detail: None }
    }
}

impl Zone {
    /// Menu dispatch validates the matching menu and its storage choice before calling this.
    pub(in crate::zone) fn open_storage(&mut self, character: CharId, npc: EntityId) {
        let Ok(entity) = self.entity(character) else {
            return;
        };
        let outcome = self.begin_storage_open(entity, npc);
        if let Err(refusal) = outcome {
            self.storage_window_close(entity, npc, refusal.code, refusal.detail);
        }
    }

    fn begin_storage_open(&mut self, entity: EntityId, npc: EntityId) -> Result<(), OpenRefusal> {
        let profile = &self.simulation.inventory;
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemCode::Stale)?;
        if !player.alive() {
            return Err(ItemCode::Dead.into());
        }
        if player.inventory.has_trade() {
            return Err(ItemCode::Trading.into());
        }
        if player.inventory.transfer_pending || player.inventory.storage_open.is_some() {
            return Err(ItemCode::Busy.into());
        }
        self.validate_storage_npc(player, npc)?;
        let owner = self.storage_owner(player).map_err(ItemCode::from)?;
        let area = profile.storage_area().ok_or(ItemCode::Unavailable)?;
        let args = [player.inventory_rule_view()];
        let outcome = item_rule(Some(&self.rules), "storage_open", &args).ok_or(ItemCode::Other)?;
        let code = item_rule_code(outcome.field("code").as_ref());
        if code != ItemCode::Ok {
            let detail = outcome.field("detail").and_then(|detail| {
                let text = detail.field("text")?.as_str()?.to_owned();
                let cs_script::Value::List(args) = detail.field("args")? else {
                    return None;
                };
                Some(ItemDetail {
                    text,
                    args: args
                        .iter()
                        .filter_map(|arg| arg.as_str().map(str::to_owned))
                        .collect(),
                })
            });
            return Err(OpenRefusal { code, detail });
        }
        let fee = outcome
            .field("fee")
            .and_then(|fee| fee.as_int())
            .and_then(|fee| u64::try_from(fee).ok())
            .ok_or(ItemCode::Other)?;
        balance(player.character.state.money, -i128::from(fee), profile.money_max).map_err(ItemCode::from)?;
        let read = self
            .simulation
            .storage
            .open_item_storage(owner, area, self.map.server.id)
            .map_err(|error| {
                tracing::warn!(%error, "could not load item storage");
                ItemCode::Other
            })?;
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        player.replace_npc_window(npc, NpcWindow::Storage);
        player.inventory.storage_open = Some(StorageRead {
            npc,
            owner,
            area,
            fee,
            read,
        });
        Ok(())
    }

    fn storage_owner(&self, player: &Resident) -> ItemOutcome<StorageOwner> {
        let character = &player.character;
        self.simulation
            .inventory
            .storage_owner(self.world, character.account_id, character.id)
            .ok_or(ItemError::WrongState)
    }

    fn validate_storage_npc(&self, player: &Resident, npc: EntityId) -> Result<(), ItemCode> {
        if !player.alive() {
            return Err(ItemCode::Dead);
        }
        self.npc_in_range(player, npc)
            .then_some(())
            .ok_or(ItemCode::TooFar)
    }

    pub(super) fn validate_storage_session(
        &self,
        player: &Resident,
        session: &StorageSession,
    ) -> Result<(), ItemCode> {
        #[cfg(feature = "test-hooks")]
        if session.skip_range_check {
            return if player.alive() {
                Ok(())
            } else {
                Err(ItemCode::Dead)
            };
        }
        self.validate_storage_npc(player, session.npc)
    }

    /// The session is the character's own storage, of the profile's storage area, and holds only
    /// that area's places. A place at or past the area's `size` does not refuse the opening
    /// (ISV-071, Q-2428): [`StorageSession::send`] leaves it out.
    fn validate_storage_holdings(&self, player: &Resident, session: &StorageSession) -> ItemOutcome<()> {
        let profile = &self.simulation.inventory;
        if self.storage_owner(player)? != session.owner
            || !profile.areas.get(&session.area).is_some_and(|area| {
                area.kind == AreaKind::Storage
                    && session
                        .holdings
                        .slots
                        .iter()
                        .all(|slot| slot.place.area == session.area)
            })
        {
            return Err(ItemError::WrongState);
        }
        Ok(())
    }

    #[cfg(feature = "test-hooks")]
    pub(in crate::zone) fn install_item_storage(
        &mut self,
        id: CharId,
        session: StorageSession,
    ) -> ItemOutcome<()> {
        let entity = self.entity(id).map_err(|_| ItemError::Stale)?;
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemError::Stale)?;
        if player.inventory.transfer_pending || player.inventory.has_trade() {
            return Err(ItemError::Busy);
        }
        self.validate_storage_session(player, &session)
            .map_err(ItemError::Refused)?;
        self.validate_storage_holdings(player, &session)?;
        let player = self.residents.get_mut(&entity).ok_or(ItemError::Stale)?;
        player.install_storage_window(session, &self.simulation.inventory);
        Ok(())
    }

    pub(super) async fn storage_familiar_records(
        &self,
        holdings: &ItemHoldings,
    ) -> Result<Vec<cs_proto::FamiliarRecord>, ItemCode> {
        let serials: Vec<_> = holdings
            .slots
            .iter()
            .filter(|slot| self.simulation.inventory.is_familiar_item(slot.item.item))
            .map(|slot| slot.item.serial)
            .collect();
        if serials.is_empty() {
            return Ok(Vec::new());
        }
        let count = serials.len();
        let records = self
            .simulation
            .storage
            .load_familiar_serials(serials)
            .map_err(|_| ItemCode::Other)?
            .await
            .map_err(|_| ItemCode::Other)?;
        if records.len() != count {
            return Err(ItemCode::Other);
        }
        Ok(records
            .iter()
            .map(|record| self.wire_familiar_record(record))
            .collect())
    }

    fn finish_storage_open(
        &mut self,
        entity: EntityId,
        session: StorageSession,
        fee: u64,
    ) -> Result<(), ItemCode> {
        let profile = &self.simulation.inventory;
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemCode::Stale)?;
        self.validate_storage_session(player, &session)?;
        self.validate_storage_holdings(player, &session)?;
        if player.inventory.has_trade() {
            return Err(ItemCode::Trading);
        }
        if player.inventory.transfer_pending {
            return Err(ItemCode::Busy);
        }
        let money = balance(player.character.state.money, -i128::from(fee), profile.money_max)?;
        if fee != 0 {
            let mut row = log(&player.character, ItemLogKind::Fee, None, fee, false, now());
            row.to = self
                .npcs
                .entities
                .get(&session.npc)
                .map(|npc| ItemParty::Npc(npc.template));
            self.simulation
                .storage
                .append_item_log(vec![row])
                .map_err(|error| {
                    tracing::warn!(%error, "could not log storage opening fee");
                    ItemCode::Other
                })?;
        }
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        if fee != 0 {
            let before = player.character.state.inventory.clone();
            player.character.state.money = money;
            player.publish_inventory(profile, &self.rules, &before, InventoryReason::Storage, None);
        }
        player.install_storage_window(session, profile);
        Ok(())
    }

    fn storage_window_close(
        &self,
        entity: EntityId,
        npc: EntityId,
        code: ItemCode,
        detail: Option<ItemDetail>,
    ) {
        if let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) {
            player.output.send(
                Role::World,
                ServerMessage::NpcWindowClose(NpcWindowClose {
                    npc,
                    window: NpcWindow::Storage,
                    code: Some(code),
                    detail,
                }),
            );
        }
    }

    pub(super) fn check_storage_window(&mut self, entity: EntityId) -> Result<(), ItemCode> {
        let player = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        let session = player.inventory.storage.as_ref().ok_or(ItemCode::WrongState)?;
        let checked = self.validate_storage_session(player, session);
        if let Err(code) = checked
            && let Some(player) = self.residents.get_mut(&entity)
        {
            player.close_npc_window(Some(code));
        }
        checked
    }

    pub(super) fn storage_money(&mut self, entity: EntityId, request: MoneyMove, done: oneshot::Sender<()>) {
        let seq = request.seq;
        let plan = self.plan_storage_money(entity, &request);
        match plan {
            Ok(plan) => self.begin_storage_move(entity, seq, done, plan),
            Err(code) => {
                self.send_item_result(entity, seq, code, None);
                let _ = done.send(());
            }
        }
    }

    fn plan_storage_money(&mut self, entity: EntityId, request: &MoneyMove) -> Result<StoragePlan, ItemCode> {
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemCode::Stale)?;
        if !player.alive() {
            return Err(ItemCode::Dead);
        }
        if player.inventory.trading() {
            return Err(ItemCode::Trading);
        }
        if !matches!(
            (request.from, request.to),
            (MoneyPlace::Carried, MoneyPlace::Storage) | (MoneyPlace::Storage, MoneyPlace::Carried)
        ) {
            return Err(ItemCode::NotAllowed);
        }
        if player.inventory.transfer_pending {
            return Err(ItemCode::Busy);
        }
        self.check_storage_window(entity)?;
        let player = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        let session = player.inventory.storage.as_ref().ok_or(ItemCode::WrongState)?;
        StoragePlan::money(&self.simulation.inventory, player, session, request).map_err(Into::into)
    }

    pub(in crate::zone) fn has_storage_reads(&self) -> bool {
        self.residents
            .values()
            .any(|player| player.inventory.storage_open.is_some())
    }

    pub(in crate::zone) async fn complete_storage_reads(&mut self) {
        let ready: Vec<_> = self
            .residents
            .iter_mut()
            .filter_map(|(&entity, player)| {
                let pending = player.inventory.storage_open.as_mut()?;
                let outcome = pending.read.try_recv().transpose()?;
                player
                    .inventory
                    .storage_open
                    .take()
                    .map(|pending| (entity, pending, outcome))
            })
            .collect();
        for (entity, pending, outcome) in ready {
            let result = match outcome {
                Ok(holdings) => {
                    let show: Vec<_> = holdings
                        .slots
                        .iter()
                        .filter(|slot| {
                            self.simulation
                                .inventory
                                .catalog
                                .resolve(slot.item.item)
                                .is_some_and(|view| {
                                    matches!(
                                        view.get("familiar"),
                                        Some(cs_world::items::ItemValue::Enum { name: "familiar", .. })
                                    )
                                })
                        })
                        .map(|slot| slot.item.serial)
                        .collect();
                    if !show.is_empty() {
                        self.refresh_familiar_records(entity, &show).await;
                    }
                    match self.storage_familiar_records(&holdings).await {
                        Ok(records) => self.finish_storage_open(
                            entity,
                            StorageSession {
                                npc: pending.npc,
                                owner: pending.owner,
                                area: pending.area,
                                holdings,
                                records,
                                #[cfg(feature = "test-hooks")]
                                skip_range_check: false,
                            },
                            pending.fee,
                        ),
                        Err(code) => Err(code),
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "could not load item storage");
                    Err(ItemCode::Other)
                }
            };
            if let Err(code) = result {
                self.storage_window_close(entity, pending.npc, code, None);
            }
        }
    }

    pub(super) fn begin_storage_move(
        &mut self,
        entity: EntityId,
        seq: u16,
        done: oneshot::Sender<()>,
        plan: StoragePlan,
    ) {
        let response = StorageMove {
            entity,
            seq,
            session: plan.session,
            done,
        };
        self.begin_item_transfer_with(plan.transfer, TransferReply::Storage(Box::new(response)));
    }

    pub(super) async fn finish_committed_storage_move(
        &mut self,
        mut request: StorageMove,
        outcome: ItemOutcome<()>,
    ) {
        if outcome.is_ok() {
            match self.storage_familiar_records(&request.session.holdings).await {
                Ok(records) => request.session.records = records,
                Err(code) => {
                    self.storage_window_close(request.entity, request.session.npc, code, None);
                    if let Some(player) = self.residents.get_mut(&request.entity) {
                        player.inventory.storage = None;
                    }
                }
            }
        }
        self.finish_storage_move(request, outcome);
    }

    pub(super) fn finish_storage_move(&mut self, mut request: StorageMove, outcome: ItemOutcome<()>) {
        if outcome.is_ok()
            && let Some(player) = self.residents.get_mut(&request.entity)
            && let Some(current) = player.inventory.storage.as_mut()
            && current.npc == request.session.npc
        {
            request.session.holdings.revision += 1;
            request.session.send(player, &self.simulation.inventory);
            player.inventory.storage = Some(request.session);
        }
        let code = outcome.map_or_else(Into::into, |()| cs_proto::ItemCode::Ok);
        self.send_item_result(request.entity, request.seq, code, None);
        let _ = request.done.send(());
    }
}

impl Resident {
    fn install_storage_window(&mut self, session: StorageSession, profile: &InventoryProfile) {
        let outside = session.outside(profile);
        if outside > 0 {
            tracing::warn!(
                character = %self.character.id,
                outside,
                "storage opened with items past its area's size"
            );
        }
        self.replace_npc_window(session.npc, NpcWindow::Storage);
        session.send(self, profile);
        self.inventory.storage = Some(session);
    }
}
