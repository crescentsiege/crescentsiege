use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use cs_proto::{InventoryReason, ItemInst, SealRecord, SealRecords, ServerMessage, TradePhase, TradeSide};
use cs_storage::{
    CharId, Character, StorageHandle, seals,
    world::{WorldRequest, WorldResponse},
};

use crate::{content::ContentError, world::Stats};

#[derive(Debug, Clone, Default)]
pub(crate) struct Records(Arc<RwLock<BTreeMap<u64, SealRecord>>>);

impl Records {
    pub(in crate::zone) fn load(storage: &StorageHandle, stats: &Stats) -> Result<Self, ContentError> {
        let mut after = CharId(0);
        let mut records = BTreeMap::new();
        loop {
            let result = storage
                .world_request(WorldRequest::Seal(seals::Request::List(None, after, 256)))
                .map_err(|error| ContentError::Profile(error.to_string()))?
                .recv_blocking()
                .map_err(|error| ContentError::Profile(error.to_string()))?;
            let WorldResponse::Seal(seals::Response::List(rows)) = result else {
                return Err(ContentError::Profile("character seal records unavailable".into()));
            };
            let more = rows.len() == 256;
            for row in rows {
                after = row.character;
                records.insert(
                    row.serial,
                    SealRecord {
                        serial: row.serial,
                        name: row.name,
                        nation: row.nation,
                        race: row.race,
                        class: row.class,
                        level: row.level,
                        progress: stats.experience_progress(row.level, row.experience),
                    },
                );
            }
            if !more {
                return Ok(Self(Arc::new(RwLock::new(records))));
            }
        }
    }

    pub(in crate::zone) fn insert(&self, record: SealRecord) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(record.serial, record);
    }

    pub(crate) fn remove(&self, serial: u64) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&serial);
    }
}

pub(in crate::zone) fn record(stats: &Stats, serial: u64, character: &Character) -> SealRecord {
    SealRecord {
        serial,
        name: character.name.clone(),
        nation: character.nation,
        race: character.race,
        class: character.class,
        level: character.state.level,
        progress: stats.experience_progress(character.state.level, character.state.experience),
    }
}

#[derive(Default)]
pub(crate) struct Visibility {
    catalog: Option<Records>,
    sent_full: bool,
    carried: BTreeMap<(u8, u16), ItemInst>,
    storage: Option<(u8, BTreeMap<u16, ItemInst>)>,
    offered: [Vec<ItemInst>; 2],
    stall: Vec<ItemInst>,
    shown: BTreeMap<u64, SealRecord>,
}

impl Visibility {
    pub(crate) fn reset(&mut self, catalog: Records) {
        *self = Self {
            catalog: Some(catalog),
            ..Self::default()
        };
    }

    pub(crate) fn items(&self, serial: u64) -> Option<ItemInst> {
        self.held().find(|item| item.serial == serial).cloned()
    }

    fn held(&self) -> impl Iterator<Item = &ItemInst> {
        self.carried
            .values()
            .chain(self.storage.iter().flat_map(|(_, items)| items.values()))
            .chain(self.offered.iter().flatten())
            .chain(&self.stall)
    }

    pub(crate) fn close_storage(&mut self) -> Vec<ServerMessage> {
        if self.storage.take().is_some() {
            self.refresh(false)
        } else {
            Vec::new()
        }
    }

    /// Forgets the browsed stall's items when the browse ends without a closing `StallContents` (IXS-047).
    pub(crate) fn leave_stall(&mut self) -> Vec<ServerMessage> {
        if std::mem::take(&mut self.stall).is_empty() {
            Vec::new()
        } else {
            self.refresh(false)
        }
    }

    pub(crate) fn observe(&mut self, message: &ServerMessage) -> (Vec<ServerMessage>, bool) {
        let (full, after) = match message {
            ServerMessage::Inventory(message) => {
                self.carried = message
                    .slots
                    .iter()
                    .map(|slot| ((slot.pos.area, slot.pos.index), slot.inst.clone()))
                    .collect();
                (!std::mem::replace(&mut self.sent_full, true), false)
            }
            ServerMessage::InventoryUpdate(message) if !message.changes.is_empty() => {
                for change in &message.changes {
                    let pos = (change.pos.area, change.pos.index);
                    if let Some((area, items)) = &mut self.storage
                        && *area == pos.0
                    {
                        set(items, pos.1, &change.inst);
                    } else {
                        set(&mut self.carried, pos, &change.inst);
                    }
                }
                (false, message.reason == InventoryReason::Seal)
            }
            ServerMessage::StorageOpen(message) => {
                self.storage = Some((
                    message.area,
                    message
                        .slots
                        .iter()
                        .map(|slot| (slot.pos.index, slot.inst.clone()))
                        .collect(),
                ));
                (false, false)
            }
            ServerMessage::TradeOffers(message) => {
                let side = usize::from(message.side == TradeSide::Partner);
                if let Some(offers) = self.offered.get_mut(side) {
                    *offers = message.items.iter().map(|entry| entry.inst.clone()).collect();
                }
                (false, false)
            }
            ServerMessage::TradeState(message) if message.state != TradePhase::Open => {
                self.offered = Default::default();
                (false, true)
            }
            ServerMessage::StallContents(message) => {
                self.stall = if message.open {
                    message.places.iter().map(|place| place.inst.clone()).collect()
                } else {
                    Vec::new()
                };
                (false, !message.open)
            }
            ServerMessage::NpcWindowClose(message) if message.window == cs_proto::NpcWindow::Storage => {
                self.storage = None;
                (false, true)
            }
            ServerMessage::ZoneChange(_) => {
                self.storage = None;
                self.offered = Default::default();
                self.stall.clear();
                (false, true)
            }
            _ => return (Vec::new(), false),
        };
        (self.refresh(full), after)
    }

    fn refresh(&mut self, full: bool) -> Vec<ServerMessage> {
        let Some(catalog) = &self.catalog else {
            return Vec::new();
        };
        let records = catalog.0.read().unwrap_or_else(PoisonError::into_inner);
        let current = self
            .held()
            .filter_map(|item| Some((item.serial, records.get(&item.serial)?.clone())))
            .collect::<BTreeMap<_, _>>();
        let added = current
            .iter()
            .filter(|(serial, record)| full || self.shown.get(serial) != Some(record))
            .map(|(_, record)| record.clone())
            .collect::<Vec<_>>();
        let removed = if full {
            Vec::new()
        } else {
            self.shown
                .keys()
                .filter(|serial| !current.contains_key(serial))
                .copied()
                .collect()
        };
        drop(records);
        self.shown = current;

        let count = added
            .len()
            .div_ceil(256)
            .max(removed.len().div_ceil(64))
            .max(usize::from(full));
        let mut added = added.into_iter();
        let mut removed = removed.into_iter();
        (0..count)
            .map(|index| {
                ServerMessage::SealRecords(SealRecords {
                    full: full && index == 0,
                    records: added.by_ref().take(256).collect(),
                    removed: removed.by_ref().take(64).collect(),
                })
            })
            .collect()
    }
}

fn set<K: Ord>(items: &mut BTreeMap<K, ItemInst>, key: K, item: &Option<ItemInst>) {
    if let Some(item) = item {
        items.insert(key, item.clone());
    } else {
        items.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use cs_proto::{Inventory, InventoryUpdate, ItemSlot, Pos, SlotChange, StorageOpen};

    use super::*;

    fn sealed(serial: u64) -> ItemInst {
        ItemInst {
            serial,
            item: 1,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        }
    }

    fn record(serial: u64, level: u16) -> SealRecord {
        SealRecord {
            serial,
            name: format!("Sealed{serial}"),
            nation: 1,
            race: 1,
            class: 1,
            level,
            progress: 0,
        }
    }

    fn slot(area: u8, index: u16, serial: u64) -> ItemSlot {
        ItemSlot {
            pos: Pos { area, index },
            inst: sealed(serial),
        }
    }

    fn inventory(slots: Vec<ItemSlot>) -> ServerMessage {
        ServerMessage::Inventory(Inventory {
            money: 0,
            weight: 0,
            capacity: 0,
            areas: Vec::new(),
            slots,
        })
    }

    fn update(reason: InventoryReason, changes: Vec<SlotChange>) -> ServerMessage {
        ServerMessage::InventoryUpdate(InventoryUpdate {
            reason,
            changes,
            money: None,
            weight: None,
            areas: None,
            notice: None,
        })
    }

    fn change(index: u16, serial: Option<u64>) -> SlotChange {
        SlotChange {
            pos: Pos { area: 1, index },
            inst: serial.map(sealed),
        }
    }

    /// (full, records, removed) of each `SealRecords` chunk.
    fn chunks(messages: &[ServerMessage]) -> Vec<(bool, usize, usize)> {
        messages
            .iter()
            .map(|message| match message {
                ServerMessage::SealRecords(records) => {
                    (records.full, records.records.len(), records.removed.len())
                }
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn visibility(records: u64) -> (Records, Visibility) {
        let catalog = Records::default();
        for serial in 1..=records {
            catalog.insert(record(serial, 1));
        }
        let mut visibility = Visibility::default();
        visibility.reset(catalog.clone());
        (catalog, visibility)
    }

    /// MSG-156: a full snapshot before the login's first `Inventory`, empty when no sealed item is
    /// held, and none for a later `Inventory`; partial updates before a message that shows a
    /// sealed item not yet sent or whose character changed (an inventory update, storage), with
    /// `removed` for records no longer held or seen; the creating `InventoryUpdate { seal }` goes
    /// first with its record after it; chunks of 256 records and 64 removals, only the first chunk
    /// of a snapshot `full`.
    #[test]
    fn msg_156_seal_records_snapshot_first_then_partial_updates_in_chunks() {
        // No sealed item: one empty full snapshot, before the message.
        let (_, mut empty) = visibility(3);
        let (before, after) = empty.observe(&inventory(vec![slot(1, 0, 900)]));
        assert_eq!((chunks(&before), after), (vec![(true, 0, 0)], false));
        let (before, _) = empty.observe(&inventory(vec![slot(1, 0, 900)]));
        assert!(before.is_empty(), "{before:?}");

        // 300 sealed items: 256 records in the full chunk, 44 in the next, which is not full.
        let (catalog, mut seen) = visibility(301);
        let carried = (1..=300).map(|serial| slot(1, serial as u16, serial)).collect();
        let (before, after) = seen.observe(&inventory(carried));
        assert_eq!(
            (chunks(&before), after),
            (vec![(true, 256, 0), (false, 44, 0)], false)
        );
        let ServerMessage::SealRecords(first) = &before[0] else {
            unreachable!()
        };
        assert_eq!(first.records[0], record(1, 1));

        // 70 leave: removals in chunks of 64, never full.
        let gone = (1..=70).map(|index| change(index, None)).collect();
        let (before, after) = seen.observe(&update(InventoryReason::Move, gone));
        assert_eq!(
            (chunks(&before), after),
            (vec![(false, 0, 64), (false, 0, 6)], false)
        );
        let ServerMessage::SealRecords(last) = &before[1] else {
            unreachable!()
        };
        assert_eq!(last.removed, [65, 66, 67, 68, 69, 70]);

        // Storage shows three of them again: their records before the storage, and removed once it
        // closes.
        let storage = StorageOpen {
            npc: 1,
            area: 2,
            size: 8,
            pages: 1,
            money: 0,
            slots: (1..=3).map(|serial| slot(2, serial as u16, serial)).collect(),
        };
        let (before, after) = seen.observe(&ServerMessage::StorageOpen(storage));
        assert_eq!((chunks(&before), after), (vec![(false, 3, 0)], false));
        assert_eq!(chunks(&seen.close_storage()), [(false, 0, 3)]);

        // A held item whose character changed is sent again with the next update.
        catalog.insert(record(100, 2));
        let (before, _) = seen.observe(&update(InventoryReason::Move, vec![change(500, None)]));
        let ServerMessage::SealRecords(changed) = &before[0] else {
            unreachable!()
        };
        assert_eq!(
            (chunks(&before), changed.records[0].clone()),
            (vec![(false, 1, 0)], record(100, 2))
        );

        // A seal's creating update goes first, then its new record (the ordering exception).
        let (before, after) = seen.observe(&update(InventoryReason::Seal, vec![change(400, Some(301))]));
        assert_eq!((chunks(&before), after), (vec![(false, 1, 0)], true));
    }
}
