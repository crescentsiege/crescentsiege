pub(crate) mod arena;
pub(crate) mod board;
mod requests;
pub(crate) mod seals;
pub(super) mod service;
mod shops;
mod stat_reset;
mod storage;
pub(super) mod trade;
mod wear;
pub(super) mod windows;

pub(crate) use requests::{Request, TransferRequest};
pub(super) use shops::{ShopSettings, WorldStock};
#[cfg(feature = "test-hooks")]
pub(crate) use storage::StorageSession;
#[cfg(not(feature = "test-hooks"))]
use storage::StorageSession;
use storage::{StorageMove, StorageRead};
pub(super) use wear::WearEvent;
pub(crate) mod rulers;
pub(crate) use windows::WindowRequest;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cs_proto::{
    EntityId, EntityLooks, EntitySpawn, InventoryReason, InventoryUpdate, ItemDetail, Role, ServerMessage,
    SlotChange,
};
use cs_script::Value;
use cs_storage::{CharId, Character, GmLevel, InventorySlot, ItemLogKind, ItemParty, ItemPlace, StatValue};
use tokio::time::Instant;

use crate::inventory::{
    InventoryProfile, InventorySummary, ItemError, ItemOutcome, ItemPlayer, MoveRequest, balance,
    check_weight, credit_reward, expired_slots, expiry_log, find_by_serial, from_slots, initial_item, log,
    remove_expired, take, wire_place,
};
use crate::login::now;

use super::rules::{PlayerRuleStats, Rules, player_view, posture};
use super::{Resident, Zone};

/// The request layer supplies the action and log context after its own session checks.
#[derive(Debug)]
#[allow(
    dead_code,
    reason = "internal inventory API for subsequent item request tasks"
)]
pub(crate) enum Edit {
    Put {
        item: u32,
        count: u32,
        check_capacity: bool,
        state: u8,
    },
    TakeNumber {
        item: u32,
        count: u32,
        source: ConsumeSource,
        /// The place taken from first when it holds the item (an item cast's used place,
        /// SKS-039, Q-2242); then ISV-034's order.
        from: Option<ItemPlace>,
    },
    Take {
        serial: u64,
        count: u32,
    },
    /// NQS-022 `take_item` for another member of a run's party (Q-2193).
    Script(super::events::members::ScriptTake),
    Move {
        from: ItemPlace,
        to: ItemPlace,
        serial: u64,
    },
    Money(i128),
    Equip {
        to: ItemPlace,
        item: u32,
        skip_equip_rule: bool,
    },
    State(ItemPlace, u8),
    RewardMoney {
        amount: u64,
        kind: ItemLogKind,
    },
    PayCurrency {
        id: u8,
        amount: u32,
    },
}

/// The same atomic operation backs event takes and accepted skill costs.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code, reason = "event and skill entry points")]
pub(crate) enum ConsumeSource {
    Script,
    Skill,
}

pub(super) struct ResidentInventory {
    pub(super) summary: InventorySummary,
    capacity_input: Option<Value>,
    expiry_check: Instant,
    pub(super) transfer_pending: bool,
    trade: Option<trade::Trade>,
    pub(super) remote: trade::remote::Slot,
    pub(super) stall: Option<super::stalls::Stall>,
    pub(super) next_trade_ask: Option<Instant>,
    storage: Option<StorageSession>,
    window: Option<windows::WindowSession>,
    storage_open: Option<StorageRead>,
    pub(super) after_transfer_freeze: Vec<tokio::sync::oneshot::Sender<()>>,
    pub(super) locked_places: BTreeSet<ItemPlace>,
    pub(super) cooldowns: ItemCooldowns,
    looks_changed: bool,
    quest_updates: Vec<cs_proto::QuestUpdate>,
    quest_write: Option<QuestInventoryWrite>,
    /// ISV-041 (Q-2590): by serial, the durability the owner was last told of an item whose loss
    /// was not sent (below the notify step). An item not listed was last sent as it is held.
    pub(super) told: BTreeMap<u64, u32>,
}

struct QuestInventoryWrite {
    updates: Vec<cs_proto::QuestUpdate>,
    reply: cs_storage::StorageReply<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Cooldown {
    Item(u32),
    Group(u16),
}

pub(crate) type ItemCooldowns = BTreeMap<Cooldown, Instant>;

pub(super) fn capacity(profile: &InventoryProfile, rules: &Rules, input: Option<&Value>) -> u32 {
    if let Some(input) = input {
        match rules.call_registered("carry_capacity", std::slice::from_ref(input)) {
            Ok(Some(result)) => {
                if let Some(value) = result.as_int().and_then(|value| u32::try_from(value).ok()) {
                    return value;
                }
            }
            Err(error) => tracing::warn!(%error, "carry_capacity failed"),
            Ok(None) => {}
        }
    }
    profile.default_capacity
}

impl ResidentInventory {
    pub(super) fn new(
        profile: &InventoryProfile,
        character: &Character,
        stats: &PlayerRuleStats,
        spawn: &EntitySpawn,
        gm: GmLevel,
        rules: &Rules,
        entered_at: Instant,
    ) -> Self {
        let input = profile
            .custom_capacity
            .then(|| player_view(character, spawn, stats, gm, "standing").value());
        let capacity = capacity(profile, rules, input.as_ref());
        Self {
            summary: profile.summary(&character.state.inventory, character.state.money, capacity),
            capacity_input: input,
            expiry_check: entered_at + Duration::from_secs(60),
            transfer_pending: false,
            trade: None,
            remote: Default::default(),
            stall: None,
            next_trade_ask: None,
            storage: None,
            window: None,
            storage_open: None,
            after_transfer_freeze: Vec::new(),
            locked_places: BTreeSet::new(),
            cooldowns: BTreeMap::new(),
            looks_changed: false,
            quest_updates: Vec::new(),
            quest_write: None,
            told: BTreeMap::new(),
        }
    }

    /// ISV-041 (Q-2590): the items `update` sends are known to their owner as they are held.
    pub(super) fn forget_told(&mut self, update: &InventoryUpdate) {
        if self.told.is_empty() {
            return;
        }
        for change in &update.changes {
            if let Some(item) = &change.inst {
                self.told.remove(&item.serial);
            }
        }
    }

    /// ISV-041 (Q-2590): a shop or repair session is open (ISV-061, ISV-064), so every loss of
    /// durability is sent at once.
    pub(super) fn price_session(&self) -> bool {
        self.window.as_ref().is_some_and(|session| {
            matches!(
                session.window,
                windows::Window::Shop(_) | windows::Window::Repair(_)
            )
        })
    }

    pub(super) fn trading(&self) -> bool {
        self.trade.as_ref().is_some_and(trade::Trade::open)
            || self.remote.seat().is_some_and(|seat| seat.open())
    }

    pub(super) fn has_trade(&self) -> bool {
        self.trade.is_some() || self.remote.seat().is_some()
    }

    pub(super) fn quest_save_pending(&self) -> bool {
        !self.quest_updates.is_empty() || self.quest_write.is_some()
    }

    pub(super) fn reserved_money(&self) -> u64 {
        self.trade.as_ref().map_or_else(
            || self.remote.seat().map_or(0, |seat| seat.money()),
            trade::Trade::money,
        )
    }

    fn has_npc_session(&self) -> bool {
        self.window.is_some() || self.storage.is_some() || self.storage_open.is_some()
    }

    pub(super) fn place_locked(&self, place: ItemPlace) -> bool {
        self.other_place_locked(place) || self.stall.as_ref().is_some_and(|stall| stall.locks(place))
    }

    pub(super) fn other_place_locked(&self, place: ItemPlace) -> bool {
        self.locked_places.contains(&place)
            || self.trade.as_ref().is_some_and(|trade| trade.locks(place))
            || self.remote.seat().is_some_and(|seat| seat.locks(place))
    }

    fn refresh_capacity(&mut self, profile: &InventoryProfile, rules: &Rules, input: Option<Value>) -> u32 {
        if input != self.capacity_input {
            let result = capacity(profile, rules, input.as_ref());
            self.capacity_input = input;
            return result;
        }
        self.summary.weight.capacity
    }
}

fn item_notice(item: u32, profile: &InventoryProfile, text: &str) -> ItemDetail {
    let name = profile.catalog.resolve(item).and_then(|item| item.get("name"));
    let arg = match name {
        Some(cs_world::items::ItemValue::Text(text)) if text.len() <= 64 => text.to_owned(),
        _ => item.to_string(),
    };
    ItemDetail {
        text: text.into(),
        args: vec![arg],
    }
}

fn expiry_notice(slot: &InventorySlot, profile: &InventoryProfile) -> ItemDetail {
    item_notice(slot.item.item, profile, "items.expired")
}

pub(super) fn entry_expiry(slot: &InventorySlot, profile: &InventoryProfile) -> InventoryUpdate {
    InventoryUpdate {
        reason: InventoryReason::Expire,
        changes: vec![SlotChange {
            pos: wire_place(slot.place),
            inst: None,
        }],
        money: None,
        weight: None,
        areas: None,
        notice: Some(expiry_notice(slot, profile)),
    }
}

impl Zone {
    pub(super) fn send_inventory(&mut self, character: CharId) {
        let Ok(entity) = self.entity(character) else {
            tracing::debug!(%character, "ignored InventoryRequest after leaving the zone");
            return;
        };
        let Some(player) = self.residents.get_mut(&entity).filter(|player| !player.frozen) else {
            tracing::debug!(%character, "ignored InventoryRequest without an active resident");
            return;
        };
        let profile = &self.simulation.inventory;
        let input = profile.custom_capacity.then(|| player.inventory_rule_view());
        player.inventory.summary.weight.capacity =
            player.inventory.refresh_capacity(profile, &self.rules, input);
        let inventory = player
            .inventory
            .summary
            .inventory(&self.simulation.inventory, &player.character.state.inventory);
        player
            .output
            .send(Role::World, ServerMessage::Inventory(inventory));
        // ISV-041 (Q-2590): the owner now holds every place as it is.
        player.inventory.told.clear();
        if self.check_storage_window(entity).is_ok()
            && let Some(player) = self.residents.get(&entity)
            && let Some(storage) = &player.inventory.storage
        {
            storage.send(player, &self.simulation.inventory);
        }
    }

    pub(super) fn refresh_inventory_capacity(&mut self, entity: EntityId) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.refresh_inventory_capacity(&self.simulation.inventory, &self.rules);
        }
    }

    pub(super) fn complete_quest_inventory_updates(&mut self) {
        let storage = &self.simulation.storage;
        for player in self.residents.values_mut() {
            if let Some(mut write) = player.inventory.quest_write.take() {
                match write.reply.try_recv() {
                    Ok(Some(())) => {
                        if !player.frozen {
                            for update in write.updates {
                                player
                                    .output
                                    .send(Role::World, ServerMessage::QuestUpdate(update));
                            }
                        }
                    }
                    Ok(None) => {
                        player.inventory.quest_write = Some(write);
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(character = %player.character.id, %error, "quest readiness save failed");
                        if matches!(error, cs_storage::ReplyError::Storage(error) if error.is_retryable()) {
                            write.updates.append(&mut player.inventory.quest_updates);
                            player.inventory.quest_updates = write.updates;
                        }
                    }
                }
            }
            if !player.inventory.quest_updates.is_empty() && !player.inventory.transfer_pending {
                match storage.save_character_state(player.character.id, player.persistent_state()) {
                    Ok(reply) => {
                        player.inventory.quest_write = Some(QuestInventoryWrite {
                            updates: std::mem::take(&mut player.inventory.quest_updates),
                            reply,
                        });
                    }
                    Err(cs_storage::EnqueueError::QueueFull) => {}
                    Err(error) => {
                        tracing::warn!(character = %player.character.id, %error, "quest readiness save could not be queued");
                        player.inventory.quest_updates.clear();
                    }
                }
            }
        }
        self.quest_saves_pending = self
            .residents
            .values()
            .any(|player| player.inventory.quest_save_pending());
    }

    pub(super) async fn tick_inventory(&mut self) {
        self.complete_quest_inventory_updates();
        self.tick_trades();
        let simulation = self.simulation.clone();
        if !self.residents.is_empty()
            && let Some(serials) = simulation.serials.get(&self.world)
        {
            serials.refill(&simulation.storage, self.world);
        }
        let due: Vec<_> = self
            .residents
            .values_mut()
            .filter(|player| !player.frozen)
            .filter_map(|player| {
                player
                    .inventory
                    .cooldowns
                    .retain(|_, ready| *ready > self.tick_at);
                (!player.inventory.transfer_pending && self.tick_at >= player.inventory.expiry_check)
                    .then_some(player.spawn.id)
            })
            .collect();
        for entity in due {
            self.expire_inventory(entity).await;
        }
        for player in self.residents.values_mut().filter(|player| !player.frozen) {
            player.refresh_inventory_capacity(&simulation.inventory, &self.rules);
        }
        self.flush_inventory_looks();
    }

    async fn expire_inventory(&mut self, entity: EntityId) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let time = self.simulation.item_expiry_time();
        let expired = expired_slots(&player.character.state.inventory, time);
        if expired.is_empty() {
            if let Some(player) = self.residents.get_mut(&entity) {
                player.inventory.expiry_check = self.tick_at + Duration::from_secs(60);
            }
            return;
        }
        let simulation = self.simulation.clone();
        let profile = &simulation.inventory;
        let area = profile.companion_area();
        let audit = expiry_log(&player.character, &expired, time);
        let serials: Vec<_> = expired
            .iter()
            .filter(|slot| player.familiar.records.contains_key(&slot.item.serial))
            .map(|slot| slot.item.serial)
            .collect();
        let changed_places = expired.iter().any(|slot| Some(slot.place.area) == area);
        let active = self.active_familiar(entity);
        if changed_places || !serials.is_empty() {
            let mut places = from_slots(&player.character.state.inventory);
            let money = player.character.state.money;
            for slot in &expired {
                places.remove(&slot.place);
            }
            let dismissed = active.filter(|&id| {
                self.live_record(id)
                    .is_some_and(|record| serials.contains(&record.serial))
            });
            let change = active
                .filter(|_| changed_places && dismissed.is_none())
                .and_then(|id| self.familiar_places_write(id, &places));
            let live_record = change.as_ref().map(|change| change.record.clone());
            let Ok(revision) = self
                .persist_familiar_holdings(entity, &places, money, audit, change)
                .await
            else {
                return;
            };
            if let Some(id) = dismissed {
                self.publish_companion_dismissal(id, cs_proto::CompanionGoneReason::Unequipped, None);
            }
            if let Some(player) = self.residents.get_mut(&entity) {
                player.character.state.item_revision = revision;
                if let Some(record) = live_record {
                    player.familiar.records.insert(record.serial, record);
                }
            }
            if !serials.is_empty() {
                self.publish_removed_familiar_records(entity, &serials);
            }
        } else if simulation.storage.append_item_log(audit).is_err() {
            return;
        }
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        player.inventory.expiry_check = self.tick_at + Duration::from_secs(60);
        for slot in expired {
            let previous = player.character.state.inventory.clone();
            remove_expired(&mut player.character.state, std::slice::from_ref(&slot));
            player.refresh_worn(&simulation.stats, &self.rules, profile, &previous, true);
            player.publish_inventory(
                profile,
                &self.rules,
                &previous,
                InventoryReason::Expire,
                Some(expiry_notice(&slot, profile)),
            );
        }
        if changed_places && let Some(id) = self.active_familiar(entity) {
            self.refresh_companion_equipment(id);
        }
    }

    pub(super) fn has_items(&self, id: CharId, item: u32, count: u32) -> bool {
        self.entity(id)
            .ok()
            .and_then(|entity| self.residents.get(&entity))
            .filter(|player| !player.frozen)
            .is_some_and(|player| {
                self.simulation
                    .inventory
                    .has(&from_slots(&player.character.state.inventory), item, count)
            })
    }

    pub(super) fn edit_inventory(&mut self, id: CharId, edit: Edit) -> ItemOutcome<()> {
        self.edit_inventory_as(id, edit, false)
    }

    pub(super) fn edit_inventory_as(&mut self, id: CharId, edit: Edit, gm: bool) -> ItemOutcome<()> {
        let entity = self.entity(id).map_err(|_| ItemError::Stale)?;
        let Some(player) = self.residents.get_mut(&entity).filter(|player| !player.frozen) else {
            return Err(ItemError::Stale);
        };
        if player.inventory.transfer_pending {
            return Err(ItemError::Busy);
        }
        let profile = &self.simulation.inventory;
        let previous = player.character.state.inventory.clone();
        let before = from_slots(&previous);
        let mut money = player.character.state.money;
        let mut audit = Vec::new();
        let time = now();
        let (edit_kind, edit_reason) = if gm {
            (ItemLogKind::Gm, InventoryReason::Gm)
        } else {
            (ItemLogKind::Script, InventoryReason::Script)
        };
        let context = ItemPlayer {
            familiar: None,
            character: &player.character,
            rule_view: player.inventory_rule_view(),
            rules: Some(&self.rules),
        };
        let (places, reason) = match edit {
            Edit::Put {
                item,
                count,
                check_capacity,
                state,
            } => {
                let item = profile.catalog.resolve(item).ok_or(ItemError::NotAllowed)?;
                let mut template = initial_item(item, u64::try_from(time).unwrap_or_default());
                template.state = state;
                let serials = self.simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
                let places = profile.put(&before, &template, count, &context, |slots| {
                    serials.refill(&self.simulation.storage, self.world);
                    serials.allocate(self.world, slots)
                })?;
                if check_capacity {
                    let current = capacity(
                        profile,
                        &self.rules,
                        profile.custom_capacity.then_some(&context.rule_view),
                    );
                    check_weight(profile.weight(&places, false), current)?;
                }
                for (place, item) in &places {
                    let delta = item
                        .count
                        .saturating_sub(before.get(place).map_or(0, |item| item.count));
                    if delta > 0 {
                        let mut item = item.clone();
                        item.count = delta;
                        audit.push(log(&player.character, edit_kind, Some(item), 0, true, time));
                    }
                }
                (places, edit_reason)
            }
            Edit::TakeNumber {
                item,
                count,
                source,
                from,
            } => {
                let (kind, reason) = match source {
                    ConsumeSource::Script => (edit_kind, edit_reason),
                    ConsumeSource::Skill => (ItemLogKind::Skill, InventoryReason::Skill),
                };
                let (places, taken) = profile.take_number_from(&before, item, count, from)?;
                audit.extend(
                    taken
                        .into_iter()
                        .map(|item| log(&player.character, kind, Some(item), 0, false, time)),
                );
                (places, reason)
            }
            Edit::Script(take) => {
                let (places, taken) =
                    take.plan(profile, &before, |place| player.inventory.place_locked(place))?;
                audit.extend(
                    taken
                        .into_iter()
                        .map(|item| log(&player.character, edit_kind, Some(item), 0, false, time)),
                );
                (places, edit_reason)
            }
            Edit::Take { serial, count } => {
                let mut places = before;
                let (place, item) = find_by_serial(&places, serial).ok_or(ItemError::Stale)?;
                if !profile.exists(place, &places, false)
                    || (count == item.count && !profile.can_leave(place, &places))
                {
                    return Err(ItemError::NotAllowed);
                }
                let taken = take(&mut places, place, serial, count)?;
                audit.push(log(
                    &player.character,
                    ItemLogKind::Script,
                    Some(taken),
                    0,
                    false,
                    time,
                ));
                (places, InventoryReason::Script)
            }
            Edit::Move { from, to, serial } => (
                profile.move_place(
                    &before,
                    &MoveRequest {
                        from,
                        to,
                        serial,
                        count: 0,
                        storage_capacity: None,
                    },
                    &context,
                    || Err(ItemError::Other),
                )?,
                InventoryReason::Move,
            ),
            Edit::Money(delta) => {
                money = balance(money, delta, profile.money_max)?;
                let change = player.character.state.money.abs_diff(money);
                if change != 0 {
                    audit.push(log(&player.character, edit_kind, None, change, delta > 0, time));
                }
                (before, edit_reason)
            }
            Edit::Equip {
                to,
                item,
                skip_equip_rule,
            } => {
                let (places, created) =
                    profile.gm_equip(&before, to, item, &context, skip_equip_rule, || {
                        let view = profile.catalog.resolve(item).ok_or(ItemError::NotAllowed)?;
                        let mut item = initial_item(view, u64::try_from(time).unwrap_or_default());
                        let serials = self.simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
                        serials.refill(&self.simulation.storage, self.world);
                        item.serial = serials
                            .allocate(self.world, 1)?
                            .into_iter()
                            .next()
                            .ok_or(ItemError::Other)?;
                        Ok(item)
                    })?;
                if let Some(item) = created {
                    audit.push(log(&player.character, edit_kind, Some(item), 0, true, time));
                }
                (places, edit_reason)
            }
            Edit::State(place, state) => {
                let mut places = before;
                if !profile.visible(place.area) || !profile.exists(place, &places, false) {
                    return Err(ItemError::Stale);
                }
                places.get_mut(&place).ok_or(ItemError::Stale)?.state = state;
                (places, edit_reason)
            }
            Edit::RewardMoney { amount, kind } => {
                if !matches!(kind, ItemLogKind::LootMoney | ItemLogKind::PartyShare) {
                    return Err(ItemError::NotAllowed);
                }
                let (balance, lost) = credit_reward(money, amount, profile.money_max);
                if balance != money {
                    audit.push(log(&player.character, kind, None, balance - money, true, time));
                }
                if lost != 0 {
                    let mut entry = log(&player.character, kind, None, lost, false, time);
                    entry.to = Some(ItemParty::Discarded);
                    audit.push(entry);
                }
                money = balance;
                (before, InventoryReason::PickUp)
            }
            Edit::PayCurrency { id, amount } => {
                let stat = *profile.currencies.get(&id).ok_or(ItemError::NotAllowed)?;
                let values = &mut player.character.state.stats;
                let old = values
                    .iter()
                    .find(|value| value.id == stat)
                    .map_or(0, |stat| stat.value);
                let remaining = balance(
                    u64::try_from(old).unwrap_or_default(),
                    -i128::from(amount),
                    i32::MAX as u64,
                )?;
                if let Some(value) = values.iter_mut().find(|value| value.id == stat) {
                    value.value = remaining as i32;
                } else {
                    values.push(StatValue {
                        id: stat,
                        value: remaining as i32,
                    });
                }
                player.rederive(&self.simulation.stats, &self.rules);
                player.send_stats();
                (before, InventoryReason::Script)
            }
        };
        let previous_places = from_slots(&previous);
        if previous_places.keys().chain(places.keys()).any(|&place| {
            (player.inventory.other_place_locked(place) || (!gm && player.inventory.place_locked(place)))
                && previous_places.get(&place) != places.get(&place)
        }) || money < player.inventory.reserved_money()
        {
            return Err(ItemError::Busy);
        }
        if !audit.is_empty() && self.simulation.storage.append_item_log(audit).is_err() {
            return Err(ItemError::Other);
        }
        player.character.state.money = money;
        player.commit_inventory(
            profile,
            &self.rules,
            &self.simulation.stats,
            &previous,
            places,
            reason,
        );
        self.publish_inventory_looks(entity);
        Ok(())
    }
}

impl Resident {
    pub(super) fn item_player<'a>(&'a self, rules: &'a Rules) -> ItemPlayer<'a> {
        ItemPlayer {
            familiar: Some(&self.familiar),
            character: &self.character,
            rule_view: self.inventory_rule_view(),
            rules: Some(rules),
        }
    }

    pub(super) fn inventory_rule_view(&self) -> Value {
        let view = player_view(
            &self.character,
            &self.spawn,
            &self.rule_stats,
            self.gm_level,
            posture(self),
        );
        self.wars
            .decorate_rule_value(self.character.world, self.character.state.zone, view.value())
    }

    pub(super) fn refresh_inventory_capacity(&mut self, profile: &InventoryProfile, rules: &Rules) {
        let input = profile.custom_capacity.then(|| self.inventory_rule_view());
        let capacity = self.inventory.refresh_capacity(profile, rules, input);
        if capacity != self.inventory.summary.weight.capacity {
            self.inventory.summary.weight.capacity = capacity;
            self.output.send(
                Role::World,
                ServerMessage::InventoryUpdate(InventoryUpdate {
                    reason: InventoryReason::Other,
                    changes: Vec::new(),
                    money: None,
                    areas: None,
                    notice: None,
                    weight: Some(self.inventory.summary.weight.clone()),
                }),
            );
        }
    }

    pub(super) fn publish_inventory(
        &mut self,
        profile: &InventoryProfile,
        rules: &Rules,
        previous: &[InventorySlot],
        reason: InventoryReason,
        notice: Option<ItemDetail>,
    ) {
        self.stall_items_changed |= self.inventory.stall.is_some() && reason != InventoryReason::Stall;
        let input = profile.custom_capacity.then(|| self.inventory_rule_view());
        let capacity = self.inventory.refresh_capacity(profile, rules, input);
        let state = &mut self.character.state;
        let quest_updates = if state.events.quests.is_empty() || reason == InventoryReason::Quest {
            Vec::new()
        } else {
            super::events::quests::inventory_readiness(
                &self.data,
                profile,
                previous,
                self.inventory.summary.money,
                &from_slots(&state.inventory),
                state.money,
                &mut state.events.quests,
            )
        };
        let current = profile.summary_with_companion(
            &state.inventory,
            state.money,
            capacity,
            self.familiar.active.is_some(),
        );
        let mut updates = current.updates(
            &self.inventory.summary,
            profile,
            previous,
            &state.inventory,
            reason,
            notice,
        );
        self.inventory.summary = current;
        self.publish_snapshot();
        if updates.is_empty()
            && matches!(
                reason,
                InventoryReason::Trade | InventoryReason::Mail | InventoryReason::Stall
            )
        {
            updates.push(InventoryUpdate {
                reason,
                changes: Vec::new(),
                money: None,
                weight: None,
                areas: None,
                notice: None,
            });
        }
        for update in updates {
            if !self.frozen {
                self.inventory.forget_told(&update);
                self.output
                    .send(Role::World, ServerMessage::InventoryUpdate(update));
            }
        }
        if !self.frozen
            && let Some(source) = super::item_extras::gain_source(reason)
            && rules.is_scripted("item_gained")
        {
            let before: std::collections::BTreeMap<_, _> = previous
                .iter()
                .map(|slot| (slot.item.serial, slot.item.count))
                .collect();
            self.item_gains
                .extend(self.character.state.inventory.iter().filter_map(|slot| {
                    let mut item = slot.item.clone();
                    item.count = item
                        .count
                        .saturating_sub(before.get(&item.serial).copied().unwrap_or_default());
                    (item.count > 0).then_some((item, source))
                }));
        }
        if !quest_updates.is_empty() {
            self.inventory.quest_updates.extend(quest_updates);
        }
    }

    pub(super) fn refresh_worn(
        &mut self,
        stats: &crate::world::Stats,
        rules: &Rules,
        profile: &InventoryProfile,
        previous: &[InventorySlot],
        notify: bool,
    ) -> bool {
        let worn = |slot: &&InventorySlot| slot.place.area == profile.worn();
        if !previous
            .iter()
            .filter(worn)
            .eq(self.character.state.inventory.iter().filter(worn))
        {
            let slots = &self.character.state.inventory;
            let equipment = profile.equipment_visible(slots);
            self.inventory.looks_changed |= self.spawn.equipment != equipment;
            self.spawn.equipment = equipment;
            self.refresh_wear_looks(profile);
            self.rederive(stats, rules);
            if notify {
                self.send_stats();
            }
            return true;
        }
        false
    }
}

impl Zone {
    fn flush_inventory_looks(&mut self) {
        let changed: Vec<_> = self
            .residents
            .iter()
            .filter_map(|(&entity, player)| player.inventory.looks_changed.then_some(entity))
            .collect();
        for entity in changed {
            self.publish_inventory_looks(entity);
        }
    }

    pub(super) fn publish_form_looks(&mut self, entity: EntityId) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.inventory.looks_changed = true;
            self.publish_inventory_looks(entity);
        } else if let Some(npc) = self.npcs.entities.get(&entity) {
            let spawn = npc.spawn();
            self.send_entity_update(
                entity,
                &self.neighbours(entity),
                &ServerMessage::EntityLooks(EntityLooks {
                    id: entity,
                    appearance: spawn.appearance,
                    equipment: spawn.equipment,
                    form: spawn.form.unwrap_or_default(),
                    wear: spawn.wear,
                }),
            );
        }
    }

    pub(super) fn publish_inventory_looks(&mut self, entity: EntityId) {
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        if !std::mem::take(&mut player.inventory.looks_changed) || player.frozen {
            return;
        }
        let spawn = &player.spawn;
        let observer = EntityLooks {
            id: entity,
            appearance: spawn.appearance.clone(),
            equipment: spawn.equipment.clone(),
            form: spawn.form.unwrap_or_default(),
            wear: spawn.wear.clone(),
        };
        let owner = EntityLooks {
            equipment: self
                .simulation
                .inventory
                .equipment_entries(&player.character.state.inventory, false),
            ..observer.clone()
        };
        player.output.send(Role::World, ServerMessage::EntityLooks(owner));
        self.send_entity_update(
            entity,
            &self.neighbours(entity),
            &ServerMessage::EntityLooks(observer),
        );
    }
}

/// The old places stay live and locked until SQLite commits both endpoints and their audit rows.
pub(super) struct PendingTransfer {
    characters: Vec<TransferCharacter>,
    reason: InventoryReason,
    write: TransferWrite,
    reply: TransferReply,
}

struct TransferCharacter {
    entity: EntityId,
    holdings: Option<cs_storage::ItemHoldings>,
    quests: Vec<cs_proto::QuestUpdate>,
}

type QuestRecords = BTreeMap<u32, cs_storage::QuestRecord>;

enum TransferWrite {
    Items(cs_storage::StorageReply<()>),
    Mall(cs_storage::StorageReply<cs_storage::mall::Response>),
}

enum TransferReply {
    Board(board::Write),
    RemoteFee(trade::remote::Funding),
    Direct(tokio::sync::oneshot::Sender<ItemOutcome<()>>),
    Storage(Box<StorageMove>),
    Service(Box<service::ServiceCommit>),
    Seal(Box<seals::Commit>),
    Trade(EntityId),
    Stall(super::stalls::Sale),
    StatReset(stat_reset::Commit),
    Mall(super::mall::Commit),
}

impl TransferReply {
    fn is_closed(&self) -> bool {
        match self {
            Self::Direct(reply) => reply.is_closed(),
            Self::Storage(request) => request.done.is_closed(),
            Self::Service(request) => request.done.is_closed(),
            Self::Seal(request) => request.is_closed(),
            Self::RemoteFee(_)
            | Self::Board(_)
            | Self::Trade(_)
            | Self::Stall(_)
            | Self::StatReset(_)
            | Self::Mall(_) => false,
        }
    }
}

impl Zone {
    fn finish_transfer_reply(&mut self, reply: TransferReply, outcome: ItemOutcome<()>) {
        match reply {
            TransferReply::Board(write) => self.finish_board_write(write, outcome),
            TransferReply::RemoteFee(funding) => funding.complete(self, outcome),
            TransferReply::Direct(reply) => {
                let _ = reply.send(outcome);
            }
            TransferReply::Storage(request) => self.finish_storage_move(*request, outcome),
            TransferReply::Service(request) => self.finish_service_commit(*request, outcome),
            TransferReply::Seal(request) => self.finish_seal(*request, outcome),
            TransferReply::Trade(entity) => self.finish_trade_commit(entity, outcome),
            TransferReply::Stall(sale) => self.finish_stall_sale(sale, outcome),
            TransferReply::StatReset(commit) => self.finish_stat_reset(commit, outcome),
            TransferReply::Mall(commit) => self.finish_mall_transfer(
                commit,
                Err(outcome.err().map_or(cs_proto::ItemCode::Other, Into::into)),
            ),
        }
    }
}

impl Zone {
    fn validate_item_transfer(
        &self,
        plan: &cs_storage::ItemTransfer,
        check_capacity: bool,
    ) -> ItemOutcome<()> {
        let profile = &self.simulation.inventory;
        for (id, holdings) in &plan.characters {
            let entity = self.entity(*id).map_err(|_| ItemError::Stale)?;
            let player = self
                .residents
                .get(&entity)
                .filter(|player| !player.frozen)
                .ok_or(ItemError::Stale)?;
            if player.inventory.transfer_pending || player.inventory.quest_save_pending() {
                return Err(ItemError::Busy);
            }
            if holdings.revision != player.character.state.item_revision {
                return Err(ItemError::Stale);
            }
            if holdings.money > profile.money_max {
                return Err(ItemError::MoneyLimit);
            }
            let old = from_slots(&player.character.state.inventory);
            let proposed = from_slots(&holdings.slots);
            if check_capacity && profile.weight(&proposed, false) > profile.weight(&old, false) {
                check_weight(
                    profile.weight(&proposed, false),
                    player.inventory.summary.weight.capacity,
                )?;
            }
        }
        if let Some((owner, storage)) = &plan.storage {
            if storage.money > profile.money_max {
                return Err(ItemError::MoneyLimit);
            }
            let account = matches!(owner, cs_storage::StorageOwner::Account(..));
            if account != profile.storage_account_scope {
                return Err(ItemError::WrongState);
            }
            // ISV-071 (Q-2428): a stored item at or past the area's `size` (the area was made
            // smaller) stays stored as it is, so the rewritten area keeps it. No request names such
            // a place (`exists`, ISV-030: `stale`) and no free-place search reaches it, so a plan
            // never puts an item there.
            if !profile.areas.iter().any(|(&id, area)| {
                area.kind == crate::inventory::AreaKind::Storage
                    && storage.slots.iter().all(|slot| slot.place.area == id)
            }) {
                return Err(ItemError::Stale);
            }
        }
        Ok(())
    }

    pub(super) fn begin_item_transfer(
        &mut self,
        plan: cs_storage::ItemTransfer,
        reply: tokio::sync::oneshot::Sender<ItemOutcome<()>>,
    ) {
        self.begin_item_transfer_with(plan, TransferReply::Direct(reply));
    }

    /// Whether a mall delivery to `entity` waits for its commit.
    pub(super) fn mall_transfer_pending(&self, entity: EntityId) -> bool {
        self.item_transfers
            .iter()
            .any(|pending| matches!(&pending.reply, TransferReply::Mall(commit) if commit.entity == entity))
    }

    pub(super) fn begin_mall_transfer(
        &mut self,
        plan: cs_storage::ItemTransfer,
        commit: super::mall::Commit,
    ) {
        self.begin_item_transfer_with(plan, TransferReply::Mall(commit));
    }

    pub(super) fn refresh_mall_storage(
        &mut self,
        entity: EntityId,
        owner: cs_storage::StorageOwner,
        holdings: cs_storage::ItemHoldings,
    ) {
        if let Some(player) = self.residents.get_mut(&entity)
            && let Some(mut session) = player
                .inventory
                .storage
                .clone()
                .filter(|session| session.owner == owner)
        {
            session.holdings = holdings;
            session.send(player, &self.simulation.inventory);
            player.inventory.storage = Some(session);
        }
    }

    pub(super) fn begin_stall_sale(&mut self, plan: cs_storage::ItemTransfer, sale: super::stalls::Sale) {
        self.begin_item_transfer_with(plan, TransferReply::Stall(sale));
    }

    pub(super) fn world_fee(
        &self,
        player: &Resident,
        price: u64,
        entry: Option<cs_storage::ItemLogEntry>,
    ) -> cs_storage::ItemTransfer {
        let state = &player.character.state;
        cs_storage::ItemTransfer {
            quests: Default::default(),
            characters: vec![(
                player.character.id,
                cs_storage::ItemHoldings {
                    slots: state.inventory.to_vec(),
                    money: state.money - price,
                    revision: state.item_revision,
                },
            )],
            storage: None,
            log: entry.into_iter().collect(),
        }
    }

    /// NQS-104 with ISV-110 (Q-2410): a warp's own price, taken last, once every check of its
    /// teleport or zone change has passed and the familiar's dismissal is recorded: the money, its
    /// `fee` log row and the arrival in one write, then `InventoryUpdate { fee }`. The purse is
    /// checked again here (short of the price: `money`); a write that cannot be made refuses the
    /// warp `busy` or `other` and takes nothing. A warp without a price (`price` 0) writes only its
    /// arrival here, at the same point, with no row (WAR-103, Q-2417).
    pub(super) async fn pay_warp_price(
        &mut self,
        entity: EntityId,
        destination: super::Placement,
        price: u64,
    ) -> Result<(), super::ZoneError> {
        use super::ZoneError::WarpPrice;
        use cs_proto::WarpCode;

        let player = self.residents.get(&entity).ok_or(super::ZoneError::Missing)?;
        if player.character.state.money < price {
            return Err(WarpPrice(WarpCode::Money));
        }
        let entry = (price != 0).then(|| {
            log(
                &player.character,
                ItemLogKind::Fee,
                None,
                price,
                false,
                crate::login::now(),
            )
        });
        let mut plan = self.world_fee(player, price, entry);
        self.validate_item_transfer(&plan, false)
            .map_err(|error| match error {
                ItemError::Busy => WarpPrice(WarpCode::Busy),
                _ => WarpPrice(WarpCode::Other),
            })?;
        let mut characters = Vec::new();
        plan.quests.clear();
        for (id, holdings) in &plan.characters {
            let Some(player) = self.resident_in_zone(*id) else {
                continue;
            };
            let (character, quests) = self.plan_transfer_character(player, holdings);
            if let Some(quests) = quests {
                plan.quests.insert(*id, quests);
            }
            characters.push(character);
        }
        if let Some(area) = self.simulation.inventory.companion_area() {
            for (_, holdings) in &mut plan.characters {
                holdings.slots.retain(|slot| slot.place.area != area);
            }
        }
        let effects = cs_storage::ItemServiceEffects {
            familiar: None,
            stats: None,
            enrolment: None,
            placement: Some((destination.zone, destination.position, destination.heading)),
        };
        let written = match self.simulation.storage.commit_item_service(plan, effects) {
            Ok(write) => write.await.map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = written {
            tracing::warn!(entity, %error, "a warp's price could not be taken");
            return Err(WarpPrice(WarpCode::Other));
        }
        for character in characters {
            self.apply_transfer_character(character, InventoryReason::Fee, None);
        }
        Ok(())
    }

    fn begin_item_transfer_with(&mut self, mut plan: cs_storage::ItemTransfer, mut reply: TransferReply) {
        if reply.is_closed() {
            return;
        }
        if let Err(error) = self.validate_item_transfer(&plan, matches!(reply, TransferReply::Direct(_))) {
            self.finish_transfer_reply(reply, Err(error));
            return;
        }
        let mut characters = Vec::new();
        plan.quests.clear();
        for (id, holdings) in &plan.characters {
            let Some(player) = self.resident_in_zone(*id) else {
                continue;
            };
            let (character, quests) = self.plan_transfer_character(player, holdings);
            if let Some(quests) = quests {
                plan.quests.insert(*id, quests);
            }
            characters.push(character);
        }
        if let TransferReply::Mall(commit) = &reply
            && characters.is_empty()
        {
            characters.push(TransferCharacter {
                entity: commit.entity,
                holdings: None,
                quests: Vec::new(),
            });
        }
        if let Some(area) = self.simulation.inventory.companion_area() {
            for (_, holdings) in &mut plan.characters {
                holdings.slots.retain(|slot| slot.place.area != area);
            }
        }
        let (reason, write) = match &mut reply {
            TransferReply::Seal(request) => {
                let Some(change) = request.change.take() else {
                    self.finish_transfer_reply(reply, Err(ItemError::Other));
                    return;
                };
                (
                    InventoryReason::Seal,
                    self.simulation
                        .storage
                        .commit_item_seal(plan, change)
                        .map(TransferWrite::Items),
                )
            }
            TransferReply::Service(request) => {
                let enrolment = request.enrolment.take();
                let stats = request
                    .payment
                    .as_mut()
                    .map(|payment| std::mem::take(&mut payment.stored));
                (
                    InventoryReason::Service,
                    self.simulation
                        .storage
                        .commit_item_service(
                            plan,
                            cs_storage::ItemServiceEffects {
                                familiar: request.familiar.clone(),
                                stats,
                                enrolment,
                                placement: None,
                            },
                        )
                        .map(TransferWrite::Items),
                )
            }
            TransferReply::StatReset(commit) => (
                InventoryReason::Fee,
                self.simulation
                    .storage
                    .commit_item_service(
                        plan,
                        cs_storage::ItemServiceEffects {
                            familiar: None,
                            stats: Some(commit.stats.clone()),
                            enrolment: None,
                            placement: None,
                        },
                    )
                    .map(TransferWrite::Items),
            ),
            TransferReply::Mall(commit) => (
                InventoryReason::Mall,
                self.simulation
                    .storage
                    .mall_request(cs_storage::mall::Request::Deliver(Box::new(
                        cs_storage::mall::Delivery {
                            account: commit.account,
                            character: commit.character,
                            offer: commit.offer,
                            charge: commit.charge,
                            by: commit.by.clone(),
                            transfer: plan,
                        },
                    )))
                    .map(TransferWrite::Mall),
            ),
            TransferReply::Board(_) if plan.characters.is_empty() => (
                InventoryReason::Fee,
                self.simulation
                    .storage
                    .append_item_log(plan.log)
                    .map(TransferWrite::Items),
            ),
            TransferReply::Board(_) | TransferReply::RemoteFee(_) => (
                InventoryReason::Fee,
                self.simulation
                    .storage
                    .commit_item_service(
                        plan,
                        cs_storage::ItemServiceEffects {
                            familiar: None,
                            stats: None,
                            enrolment: None,
                            placement: None,
                        },
                    )
                    .map(TransferWrite::Items),
            ),
            _ => {
                let reason = if matches!(reply, TransferReply::Stall(_)) {
                    InventoryReason::Stall
                } else if plan.storage.is_some() {
                    InventoryReason::Storage
                } else {
                    InventoryReason::Trade
                };
                (
                    reason,
                    self.simulation
                        .storage
                        .commit_item_transfer(plan)
                        .map(TransferWrite::Items),
                )
            }
        };
        let write = match write {
            Ok(write) => write,
            Err(error) => {
                tracing::warn!(%error, "could not submit item transfer");
                self.finish_transfer_reply(reply, Err(ItemError::Other));
                return;
            }
        };
        for character in &characters {
            if let Some(player) = self.residents.get_mut(&character.entity) {
                player.inventory.transfer_pending = true;
            }
        }
        self.item_transfers.push(PendingTransfer {
            characters,
            reason,
            write,
            reply,
        });
    }

    fn plan_transfer_character(
        &self,
        player: &Resident,
        holdings: &cs_storage::ItemHoldings,
    ) -> (TransferCharacter, Option<QuestRecords>) {
        let current = &player.character.state;
        let mut records = current.events.quests.clone();
        let quests = if records.is_empty() {
            Vec::new()
        } else {
            super::events::quests::inventory_readiness(
                &self.simulation.data,
                &self.simulation.inventory,
                &current.inventory,
                current.money,
                &from_slots(&holdings.slots),
                holdings.money,
                &mut records,
            )
        };
        let records = (!quests.is_empty()).then_some(records);
        (
            TransferCharacter {
                entity: player.spawn.id,
                holdings: Some(holdings.clone()),
                quests,
            },
            records,
        )
    }

    fn apply_transfer_character(
        &mut self,
        character: TransferCharacter,
        reason: InventoryReason,
        mut reply: Option<&mut TransferReply>,
    ) {
        let TransferCharacter {
            entity,
            holdings: Some(mut holdings),
            quests,
        } = character
        else {
            return;
        };
        if let Some(player) = self.residents.get_mut(&entity) {
            let unchanged_board_fee = player.character.state.money == holdings.money
                && matches!(reply, Some(TransferReply::Board(_) | TransferReply::RemoteFee(_)));
            let old = player.character.state.inventory.clone();
            if let Some(area) = self.simulation.inventory.companion_area() {
                holdings.slots.retain(|slot| slot.place.area != area);
                holdings
                    .slots
                    .extend(old.iter().filter(|slot| slot.place.area == area).cloned());
                holdings.slots.sort_by_key(|slot| slot.place);
            }
            let state = &mut player.character.state;
            state.item_revision = holdings.revision + 1;
            state.inventory = holdings.slots.into();
            state.money = holdings.money;
            for update in &quests {
                if let Some(record) = state.events.quests.get_mut(&update.record.quest) {
                    record.status = if update.reason == cs_proto::QuestUpdateReason::Ready {
                        cs_storage::QuestStatus::Ready
                    } else {
                        cs_storage::QuestStatus::Active
                    };
                }
            }
            if let Some(TransferReply::Service(request)) = reply.as_deref_mut()
                && let Some(payment) = request.payment.take()
            {
                payment.apply(&mut state.stats);
                player.rederive(&self.simulation.stats, &self.rules);
                player.send_stats();
            }
            if let Some(TransferReply::StatReset(commit)) = reply {
                player.character.state.stats = std::mem::take(&mut commit.stats);
                player.rederive(&self.simulation.stats, &self.rules);
            }
            let profile = &self.simulation.inventory;
            player.refresh_worn(&self.simulation.stats, &self.rules, profile, &old, true);
            player.publish_inventory(profile, &self.rules, &old, reason, None);
            if !player.frozen {
                if unchanged_board_fee {
                    player.output.send(
                        Role::World,
                        ServerMessage::InventoryUpdate(InventoryUpdate {
                            reason,
                            changes: Vec::new(),
                            money: Some(holdings.money),
                            weight: None,
                            areas: None,
                            notice: None,
                        }),
                    );
                }
                for update in quests {
                    player
                        .output
                        .send(Role::World, ServerMessage::QuestUpdate(update));
                }
            }
        }
    }

    pub(super) async fn complete_item_transfers(&mut self) {
        #[cfg(feature = "test-hooks")]
        if self.hold_item_transfer_replies {
            return;
        }
        let mut waiting = Vec::new();
        for mut pending in std::mem::take(&mut self.item_transfers) {
            let mut mall_balance = None;
            let response = match &mut pending.write {
                TransferWrite::Items(write) => write.try_recv(),
                TransferWrite::Mall(write) => write.try_recv().map(|result| {
                    result.map(|response| {
                        mall_balance = Some(match response {
                            cs_storage::mall::Response::Delivered(balance) => Ok(balance),
                            cs_storage::mall::Response::Limit => Err(cs_proto::ItemCode::NotAllowed),
                            cs_storage::mall::Response::NoPoints => Err(cs_proto::ItemCode::NotEnoughMoney),
                            _ => Err(cs_proto::ItemCode::Other),
                        });
                    })
                }),
            };
            let outcome = match response {
                Ok(None) => {
                    waiting.push(pending);
                    continue;
                }
                Ok(Some(())) if mall_balance.is_some_and(|result| result.is_err()) => Err(ItemError::Other),
                Ok(Some(())) => Ok(()),
                Err(cs_storage::ReplyError::Storage(cs_storage::StorageError::FamiliarNameExists)) => {
                    Err(ItemError::FamiliarNameTaken)
                }
                Err(cs_storage::ReplyError::Storage(
                    cs_storage::StorageError::SlotOccupied { .. }
                    | cs_storage::StorageError::CharacterNotFound,
                )) if matches!(pending.reply, TransferReply::Seal(_)) => Err(ItemError::Stale),
                Err(cs_storage::ReplyError::Storage(cs_storage::StorageError::SealNation))
                    if matches!(pending.reply, TransferReply::Seal(_)) =>
                {
                    Err(ItemError::NotAllowed)
                }
                Err(cs_storage::ReplyError::Storage(cs_storage::StorageError::ServiceSecretExists)) => {
                    Err(ItemError::Busy)
                }
                Err(error) => {
                    tracing::error!(%error, "item transfer failed");
                    Err(ItemError::Other)
                }
            };
            if outcome.is_ok()
                && let TransferReply::Service(request) = &pending.reply
                && let Some(change) = &request.familiar
            {
                let owner = request.entity;
                let serial = change.record.serial;
                if let Some(player) = self.residents.get_mut(&owner) {
                    player.familiar.records.insert(serial, change.record.clone());
                }
                self.send_owner_record(owner, serial);
            }
            if outcome.is_ok()
                && let TransferReply::Seal(commit) = &pending.reply
            {
                if let Some(record) = &commit.record {
                    self.simulation.seal_records.insert(record.clone());
                } else {
                    self.simulation.seal_records.remove(commit.serial);
                }
            }
            let entities = pending
                .characters
                .iter()
                .map(|character| character.entity)
                .collect::<Vec<_>>();
            for character in pending.characters {
                let entity = character.entity;
                if outcome.is_ok()
                    && let Some(holdings) = &character.holdings
                {
                    let profile = &self.simulation.inventory;
                    let familiar_serials = |slots: &[InventorySlot]| {
                        slots
                            .iter()
                            .filter(|slot| profile.is_familiar_item(slot.item.item))
                            .map(|slot| slot.item.serial)
                            .collect::<BTreeSet<_>>()
                    };
                    if let Some(player) = self.residents.get(&entity) {
                        let old = familiar_serials(&player.character.state.inventory);
                        let new = familiar_serials(&holdings.slots);
                        if old != new && !matches!(pending.reply, TransferReply::Service(_)) {
                            let show: Vec<_> = new.difference(&old).copied().collect();
                            self.refresh_familiar_records(entity, &show).await;
                        }
                    }
                }
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.inventory.transfer_pending = false;
                }
                if outcome.is_ok() {
                    self.apply_transfer_character(character, pending.reason, Some(&mut pending.reply));
                }
            }
            if let TransferReply::Mall(commit) = pending.reply {
                self.finish_mall_transfer(commit, mall_balance.unwrap_or(Err(cs_proto::ItemCode::Other)));
            } else {
                match pending.reply {
                    TransferReply::Storage(request) => {
                        self.finish_committed_storage_move(*request, outcome).await
                    }
                    reply => self.finish_transfer_reply(reply, outcome),
                }
            }
            for entity in entities {
                if let Some(player) = self.residents.get_mut(&entity) {
                    for freeze in player.inventory.after_transfer_freeze.drain(..) {
                        let _ = freeze.send(());
                    }
                }
            }
        }
        self.item_transfers = waiting;
        self.flush_inventory_looks();
        self.flush_stall_changes();
        self.drain_stall_sales();
    }
}
