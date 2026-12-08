//! Prepare and freeze the zone-owned part of an arena escrow transaction.

use cs_proto::InventoryReason;
use cs_storage::{CharId, ItemHoldings, ItemInstance, ItemLogEntry, ItemLogKind, ItemPlace, arena::Delivery};

use super::{QuestRecords, TransferCharacter};
use crate::{
    inventory::{
        AreaKind, ItemError, ItemOutcome, balance, credit_reward, from_slots, into_slots, log, take,
    },
    zone::{Command, Zone, ZoneHandle},
};

#[derive(Debug)]
pub(crate) enum Edit {
    Stake(u64),
    Bet { at: ItemPlace, serial: u64, count: u32 },
    Deliver { money: u64, items: Vec<ItemInstance> },
}

pub(crate) struct Prepared {
    pub(crate) holdings: Option<ItemHoldings>,
    pub(crate) quests: Option<QuestRecords>,
    pub(crate) bet: Option<ItemInstance>,
    pub(crate) mail: Vec<Delivery>,
    pub(crate) log: Vec<ItemLogEntry>,
    projection: Option<TransferCharacter>,
}

impl ZoneHandle {
    pub(crate) async fn prepare_arena_inventory(&self, id: CharId, edit: Edit) -> ItemOutcome<Prepared> {
        self.request(|reply| Command::PrepareArenaInventory(id, edit, reply))
            .await
            .unwrap_or(Err(ItemError::Busy))
    }

    pub(crate) async fn finish_arena_inventory(&self, id: CharId, applied: Option<Prepared>) {
        let _ = self
            .request(|reply| Command::FinishArenaInventory(id, applied, reply))
            .await;
    }
}

impl Zone {
    pub(in crate::zone) fn prepare_arena_inventory(
        &mut self,
        id: CharId,
        edit: Edit,
    ) -> ItemOutcome<Prepared> {
        let player = self.resident_in_zone(id).ok_or(ItemError::Stale)?;
        if player.inventory.transfer_pending || player.inventory.quest_save_pending() {
            return Err(ItemError::Busy);
        }
        let profile = &self.simulation.inventory;
        let state = &player.character.state;
        let now = crate::login::now();
        let mut places = from_slots(&state.inventory);
        let mut money = state.money;
        let mut audit = Vec::new();
        let mut mail = Vec::new();
        let mut bet = None;
        match edit {
            Edit::Stake(amount) => {
                money = balance(money, -i128::from(amount), profile.money_max)?;
                audit.push(log(&player.character, ItemLogKind::War, None, amount, false, now));
            }
            Edit::Bet { at, serial, count } => {
                if player.inventory.has_trade() || player.inventory.locked_places.contains(&at) {
                    return Err(ItemError::Busy);
                }
                let current = places
                    .get(&at)
                    .filter(|item| {
                        item.serial == serial && item.expires.is_none_or(|expiry| expiry > now as u64)
                    })
                    .ok_or(ItemError::Stale)?;
                if profile
                    .areas
                    .get(&at.area)
                    .is_none_or(|area| area.kind != AreaKind::Bag)
                {
                    return Err(ItemError::NotAllowed);
                }
                super::trade::check_trade_item(profile, &places, at, current, count)?;
                let split = current.count > count;
                let mut item = take(&mut places, at, serial, count)?;
                if split {
                    item.serial = self
                        .simulation
                        .allocate_item_serial(&self.simulation.storage, self.world)
                        .ok_or(ItemError::Busy)?;
                }
                audit.push(log(
                    &player.character,
                    ItemLogKind::War,
                    Some(item.clone()),
                    0,
                    false,
                    now,
                ));
                bet = Some(item);
            }
            Edit::Deliver { money: credit, items } => {
                let (after, overflow) = credit_reward(money, credit, profile.money_max);
                if after != money {
                    audit.push(log(
                        &player.character,
                        ItemLogKind::War,
                        None,
                        after - money,
                        true,
                        now,
                    ));
                }
                money = after;
                if overflow != 0 {
                    mail.push(Delivery {
                        receiver: id,
                        money: overflow,
                        item: None,
                    });
                }
                for item in items {
                    match self.receive_trade(
                        player,
                        places.clone(),
                        std::slice::from_ref(&item),
                        (0, money - state.money),
                    ) {
                        Ok(held) => {
                            places = from_slots(&held.slots);
                            audit.push(log(&player.character, ItemLogKind::War, Some(item), 0, true, now));
                        }
                        Err(_) => mail.push(Delivery {
                            receiver: id,
                            money: 0,
                            item: Some(item),
                        }),
                    }
                }
            }
        }
        let changed = money != state.money || !audit.is_empty();
        let (holdings, projection, quests) = if changed {
            if let Some(area) = profile.companion_area() {
                places.retain(|place, _| place.area != area);
            }
            let holdings = ItemHoldings {
                slots: into_slots(places),
                money,
                revision: state.item_revision,
            };
            let (projection, quests) = self.plan_transfer_character(player, &holdings);
            (Some(holdings), Some(projection), quests)
        } else {
            (None, None, None)
        };
        self.resident_mut(id)
            .map_err(|_| ItemError::Stale)?
            .inventory
            .transfer_pending = true;
        Ok(Prepared {
            holdings,
            quests,
            bet,
            mail,
            log: audit,
            projection,
        })
    }

    pub(in crate::zone) fn finish_arena_inventory(&mut self, id: CharId, applied: Option<Prepared>) {
        if let Some(projection) = applied.and_then(|prepared| prepared.projection) {
            self.apply_transfer_character(projection, InventoryReason::War, None);
        }
        if let Ok(player) = self.resident_mut(id) {
            player.inventory.transfer_pending = false;
            for waiter in player.inventory.after_transfer_freeze.drain(..) {
                let _ = waiter.send(());
            }
        }
    }
}
