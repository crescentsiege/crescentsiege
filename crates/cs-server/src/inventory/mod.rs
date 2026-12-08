//! Authoritative instance model. Plans are applied by the owning zone after all checks pass.

mod moves;
pub(crate) mod prices;
pub(crate) mod profile;
pub(crate) mod services;
mod view;
pub(crate) use moves::{MoveRequest, requested_count};
pub(crate) use profile::{AreaKind, InventoryProfile, PlacementPlan};
pub(crate) use view::{FamiliarItem, ItemPlayer, check_familiar, durability_percent, wire_item, wire_place};

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

use cs_proto::{
    Inventory, InventoryReason, InventoryUpdate, InventoryWeight, ItemCode, ItemDetail, ItemSlot, SlotChange,
};
use cs_storage::{InventorySlot, ItemInstance, ItemPlace, StorageHandle, StorageReply, WorldId};
use cs_world::items::ItemView;

pub(crate) type Places = BTreeMap<ItemPlace, ItemInstance>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemError {
    Stale,
    Busy,
    NotAllowed,
    Requirements,
    FamiliarNameTaken,
    FamiliarNotEmpty,
    Heavy,
    Space,
    #[allow(dead_code, reason = "explicit stack limit checks in item requests")]
    Stack,
    Funds,
    MoneyLimit,
    WrongState,
    Other,
    Refused(ItemCode),
}

impl From<ItemError> for ItemCode {
    fn from(error: ItemError) -> Self {
        match error {
            ItemError::Stale => Self::Stale,
            ItemError::Busy => Self::Busy,
            ItemError::NotAllowed => Self::NotAllowed,
            ItemError::FamiliarNameTaken => Self::Requirements,
            ItemError::FamiliarNotEmpty => Self::NotAllowed,
            ItemError::Requirements => Self::Requirements,
            ItemError::Heavy => Self::TooHeavy,
            ItemError::Space => Self::NoSpace,
            ItemError::Stack => Self::StackLimit,
            ItemError::Funds => Self::NotEnoughMoney,
            ItemError::MoneyLimit => Self::MoneyLimit,
            ItemError::WrongState => Self::WrongState,
            ItemError::Other => Self::Other,
            ItemError::Refused(code) => code,
        }
    }
}

pub(crate) type ItemOutcome<T> = Result<T, ItemError>;

/// An independently committed reservation can be reused by every zone of this world.
#[derive(Debug, Default)]
pub(crate) struct Serials(Mutex<SerialBlocks>);

#[derive(Debug, Default)]
struct SerialBlocks {
    current: Range<u64>,
    spare: Range<u64>,
    pending: Option<StorageReply<Range<u64>>>,
}

impl Serials {
    /// Queue ahead of exhaustion. Polling never waits on a database write.
    pub(crate) fn refill(&self, storage: &StorageHandle, world: WorldId) {
        let mut blocks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pending) = &mut blocks.pending {
            match pending.try_recv() {
                Ok(None) => return,
                Ok(Some(range)) => blocks.spare = range,
                Err(error) => tracing::error!(world, %error, "item serial reservation failed"),
            }
            blocks.pending = None;
        }
        if blocks.current.is_empty() {
            blocks.current = std::mem::take(&mut blocks.spare);
        }
        if blocks.current.end - blocks.current.start <= 2048 && blocks.spare.is_empty() {
            blocks.pending = storage.reserve_item_serials(world).ok();
        }
    }

    pub(crate) fn allocate(&self, world: WorldId, count: usize) -> ItemOutcome<Vec<u64>> {
        let mut blocks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let available = (blocks.current.end - blocks.current.start) + (blocks.spare.end - blocks.spare.start);
        if available < count as u64 {
            return Err(ItemError::Busy);
        }
        Ok((0..count)
            .filter_map(|_| blocks.current.next().or_else(|| blocks.spare.next()))
            .map(|counter| (u64::from(world) << 48) | counter)
            .collect())
    }
}

pub(crate) fn find_by_serial(places: &Places, serial: u64) -> Option<(ItemPlace, &ItemInstance)> {
    places
        .iter()
        .find_map(|(&place, item)| (item.serial == serial).then_some((place, item)))
}

pub(crate) fn from_slots(slots: &[InventorySlot]) -> Places {
    slots.iter().map(|slot| (slot.place, slot.item.clone())).collect()
}

pub(crate) fn into_slots(places: Places) -> Vec<InventorySlot> {
    places
        .into_iter()
        .map(|(place, item)| InventorySlot { place, item })
        .collect()
}

pub(crate) fn initial_item(view: ItemView<'_>, now: u64) -> ItemInstance {
    let duration = column(view, "lifetime");
    ItemInstance {
        serial: 0,
        item: view.id(),
        count: 1,
        durability: column(view, "durability_max"),
        state: 0,
        expires: (duration != 0).then(|| now.saturating_add(u64::from(duration) * 60)),
        props: Vec::new(),
    }
}

pub(crate) fn column(view: ItemView<'_>, key: &str) -> u32 {
    view.get(key).and_then(|value| value.as_u32()).unwrap_or_default()
}

fn same_item(a: &ItemInstance, b: &ItemInstance) -> bool {
    a.item == b.item && a.state == b.state && a.expires == b.expires
}

pub(crate) fn check_weight(after: u64, capacity: u32) -> ItemOutcome<()> {
    if after > u64::from(capacity) {
        return Err(ItemError::Heavy);
    }
    Ok(())
}

pub(crate) fn balance(current: u64, delta: i128, max: u64) -> ItemOutcome<u64> {
    let result = i128::from(current)
        .checked_add(delta)
        .ok_or(ItemError::MoneyLimit)?;
    let result = u64::try_from(result).map_err(|_| {
        if result < 0 {
            ItemError::Funds
        } else {
            ItemError::MoneyLimit
        }
    })?;
    (result <= max).then_some(result).ok_or(ItemError::MoneyLimit)
}

/// A kill reward or party share fills the carried amount up to `max` and reports the discarded excess.
pub(crate) fn credit_reward(current: u64, amount: u64, max: u64) -> (u64, u64) {
    let credited = amount.min(max.saturating_sub(current));
    (current + credited, amount - credited)
}

pub(crate) fn take(
    places: &mut Places,
    place: ItemPlace,
    serial: u64,
    count: u32,
) -> ItemOutcome<ItemInstance> {
    let item = places
        .get_mut(&place)
        .filter(|item| item.serial == serial)
        .ok_or(ItemError::Stale)?;
    if count == 0 || count > item.count {
        return Err(ItemError::Stale);
    }
    let mut taken = item.clone();
    taken.count = count;
    item.count -= count;
    if item.count == 0 {
        places.remove(&place);
    }
    Ok(taken)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InventorySummary {
    pub(crate) money: u64,
    pub(crate) weight: InventoryWeight,
    pub(crate) areas: Vec<cs_proto::AreaSize>,
}

impl InventorySummary {
    pub(crate) fn inventory(&self, items: &InventoryProfile, slots: &[InventorySlot]) -> Inventory {
        Inventory {
            money: self.money,
            weight: self.weight.weight,
            capacity: self.weight.capacity,
            areas: self.areas.clone(),
            slots: slots
                .iter()
                .filter(|slot| items.visible(slot.place.area))
                .map(|slot| ItemSlot {
                    pos: wire_place(slot.place),
                    inst: wire_item(&slot.item),
                })
                .collect(),
        }
    }

    pub(crate) fn updates(
        &self,
        before: &Self,
        items: &InventoryProfile,
        old: &[InventorySlot],
        new: &[InventorySlot],
        reason: InventoryReason,
        notice: Option<ItemDetail>,
    ) -> Vec<InventoryUpdate> {
        let old = from_slots(old);
        let new = from_slots(new);
        let mut changes: BTreeMap<_, _> = old
            .iter()
            .filter(|(place, _)| items.visible(place.area) && !new.contains_key(place))
            .map(|(&place, _)| (place, None))
            .collect();
        changes.extend(
            new.iter()
                .filter(|(place, item)| items.visible(place.area) && old.get(place) != Some(item))
                .map(|(&place, item)| (place, Some(wire_item(item)))),
        );
        let mut update = InventoryUpdate {
            reason,
            changes: Vec::new(),
            money: (self.money != before.money).then_some(self.money),
            weight: (self.weight != before.weight).then_some(self.weight.clone()),
            areas: (self.areas != before.areas).then(|| self.areas.clone()),
            notice,
        };
        let mut packets = Vec::new();
        for (place, inst) in changes {
            if update.changes.len() == 64 {
                packets.push(InventoryUpdate {
                    reason,
                    changes: std::mem::take(&mut update.changes),
                    money: None,
                    weight: None,
                    areas: None,
                    notice: None,
                });
            }
            update.changes.push(SlotChange {
                pos: wire_place(place),
                inst,
            });
        }
        if !update.changes.is_empty()
            || update.money.is_some()
            || update.weight.is_some()
            || update.areas.is_some()
            || update.notice.is_some()
        {
            packets.push(update);
        }
        packets
    }
}

pub(crate) fn expired_slots(slots: &[InventorySlot], now: i64) -> Vec<InventorySlot> {
    let now = u64::try_from(now).unwrap_or_default();
    slots
        .iter()
        .filter(|slot| slot.item.expires.is_some_and(|until| until <= now))
        .cloned()
        .collect()
}

pub(crate) fn remove_expired(state: &mut cs_storage::CharacterState, slots: &[InventorySlot]) {
    let expired: std::collections::BTreeSet<_> = slots.iter().map(|slot| slot.place).collect();
    state.inventory = state
        .inventory
        .iter()
        .filter(|slot| !expired.contains(&slot.place))
        .cloned()
        .collect();
}

pub(crate) fn expiry_log(
    character: &cs_storage::Character,
    slots: &[InventorySlot],
    time: i64,
) -> Vec<cs_storage::ItemLogEntry> {
    slots
        .iter()
        .map(|slot| {
            log(
                character,
                cs_storage::ItemLogKind::Expire,
                Some(slot.item.clone()),
                0,
                false,
                time,
            )
        })
        .collect()
}

pub(crate) fn log(
    character: &cs_storage::Character,
    kind: cs_storage::ItemLogKind,
    item: Option<ItemInstance>,
    money: u64,
    incoming: bool,
    time: i64,
) -> cs_storage::ItemLogEntry {
    let owner = cs_storage::ItemParty::Character {
        id: character.id,
        name: character.name.clone(),
    };
    let (from, to) = if incoming {
        (None, Some(owner))
    } else {
        (Some(owner), None)
    };
    cs_storage::ItemLogEntry {
        item,
        kind,
        from,
        to,
        time,
        money,
        zone: character.state.zone,
        related_serial: None,
    }
}

#[cfg(test)]
mod tests;
