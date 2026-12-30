use cs_proto::{EntityId, InventoryReason, InventoryUpdate, Role, ServerMessage, SlotChange, WearEntry};
use cs_script::Value;
use cs_storage::{InventorySlot, ItemLogKind};
use cs_world::items::{ItemValue, ItemView};

use crate::inventory::{
    InventoryProfile, ItemError, ItemOutcome, column, durability_limit, from_slots, log, wire_item,
    wire_place,
};
use crate::login::now;
use crate::zone::rules::item_rule;

use super::{Resident, Zone, item_notice};
use crate::zone::{Rules, Simulation};

#[derive(Clone, Copy)]
pub(in crate::zone) enum WearEvent {
    Attack,
    Defence,
    Skill,
}

impl WearEvent {
    fn name(self) -> &'static str {
        match self {
            Self::Attack => "attack",
            Self::Defence => "defence",
            Self::Skill => "skill",
        }
    }

    fn wears(self, item: ItemView<'_>) -> bool {
        let wear = match item.get("wear") {
            Some(ItemValue::Enum { name: "attack", .. }) => "attack",
            Some(ItemValue::Enum { name: "defence", .. }) => "defence",
            Some(ItemValue::Enum { name: "auto", .. }) => match item.get("category") {
                Some(ItemValue::Enum { name: "weapon", .. }) => "attack",
                Some(ItemValue::Enum {
                    name: "shield" | "armour",
                    ..
                }) => "defence",
                _ => return false,
            },
            _ => return false,
        };
        wear == if matches!(self, Self::Skill) {
            "defence"
        } else {
            self.name()
        }
    }
}

impl Resident {
    pub(super) fn refresh_wear_looks(&mut self, profile: &InventoryProfile) {
        let wear = profile.shown_wear(&self.character.state.inventory);
        let percent = |list: &Option<Vec<WearEntry>>, id| {
            list.iter()
                .flatten()
                .find(|entry| entry.slot == id)
                .map_or(100, |entry| entry.percent)
        };
        self.inventory.looks_changed |= self.spawn.equipment.iter().any(|slot| {
            let old = percent(&self.spawn.wear, slot.slot);
            let new = percent(&wear, slot.slot);
            profile
                .durability_look_bands
                .iter()
                .any(|&band| (old <= band) != (new <= band))
        });
        self.spawn.wear = wear;
    }
}

impl Zone {
    pub(in crate::zone) fn wear_items(&mut self, entity: EntityId, event: WearEvent, amount: u32) {
        if self.companion_owner(entity).is_some() {
            self.familiar_wear.push((entity, event, amount));
            return;
        }
        let area = self.simulation.inventory.worn();
        let wear = self.wear_plan(entity, area, event, amount);
        if let Some(player) = self.residents.get_mut(&entity) {
            for (slot, value, max) in wear {
                if let Err(error) = player.apply_durability(&slot, value, max, &self.simulation, &self.rules)
                {
                    tracing::warn!(%entity, ?error, "could not apply item wear");
                }
            }
        }
        self.publish_inventory_looks(entity);
    }

    fn wear_plan(
        &self,
        owner: EntityId,
        area: u8,
        event: WearEvent,
        amount: u32,
    ) -> Vec<(InventorySlot, u32, u32)> {
        let Some(player) = self
            .residents
            .get(&owner)
            .filter(|player| !player.frozen && !player.inventory.transfer_pending)
        else {
            return Vec::new();
        };
        let profile = &self.simulation.inventory;
        let character = player.inventory_rule_view();
        player
            .character
            .state
            .inventory
            .iter()
            .filter(|slot| slot.place.area == area && !player.inventory.other_place_locked(slot.place))
            .filter_map(|slot| {
                let view = profile.catalog.resolve(slot.item.item)?;
                let max = column(view, "durability_max");
                if max == 0 || slot.item.durability == 0 || !event.wears(view) {
                    return None;
                }
                let loss = item_rule(
                    Some(&self.rules),
                    "wear_amount",
                    &[
                        Value::enum_name(event.name()),
                        character.clone(),
                        profile.item_view(view, &slot.item),
                        Value::Int(amount.into()),
                    ],
                )
                .and_then(|result| result.as_int())
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or_default();
                (loss != 0).then(|| (slot.clone(), slot.item.durability.saturating_sub(loss), max))
            })
            .collect()
    }

    pub(in crate::zone) async fn flush_familiar_wear(&mut self) {
        for (id, event, amount) in std::mem::take(&mut self.familiar_wear) {
            self.persist_familiar_wear(id, event, amount).await;
        }
    }

    async fn persist_familiar_wear(&mut self, id: EntityId, event: WearEvent, amount: u32) {
        let Some(owner) = self.companion_owner(id) else {
            return;
        };
        let Some(area) = self.simulation.inventory.companion_area() else {
            return;
        };
        let wear = self.wear_plan(owner, area, event, amount);
        if wear.is_empty() {
            return;
        }
        let Some(player) = self.residents.get(&owner) else {
            return;
        };
        let profile = &self.simulation.inventory;
        let money = player.character.state.money;
        let mut places = from_slots(&player.character.state.inventory);
        let mut audit = Vec::new();
        for (slot, value, _) in &wear {
            let mut item = slot.item.clone();
            item.durability = *value;
            if breaks(profile, slot.place, &item, &places) {
                places.remove(&slot.place);
                audit.push(log(
                    &player.character,
                    ItemLogKind::WearBreak,
                    Some(item),
                    0,
                    false,
                    now(),
                ));
            } else {
                places.insert(slot.place, item);
            }
        }
        let Some(change) = self.familiar_places_write(id, &places) else {
            return;
        };
        let record = change.record.clone();
        let Ok(revision) = self
            .persist_familiar_holdings(owner, &places, money, audit, Some(change))
            .await
        else {
            return;
        };
        if let Some(player) = self.residents.get_mut(&owner) {
            player.character.state.item_revision = revision;
            player.familiar.records.insert(record.serial, record);
            for (slot, value, max) in wear {
                if let Err(error) =
                    player.apply_saved_durability(&slot, value, max, &self.simulation, &self.rules, false)
                {
                    tracing::warn!(%id, ?error, "could not publish familiar item wear");
                }
            }
        }
        self.refresh_companion_equipment(id);
    }
}

fn breaks(
    profile: &InventoryProfile,
    place: cs_storage::ItemPlace,
    item: &cs_storage::ItemInstance,
    places: &crate::inventory::Places,
) -> bool {
    item.durability == 0 && profile.has_flag(item, "break_at_zero") && profile.can_remove(place, places)
}

impl Resident {
    pub(in crate::zone) fn apply_durability(
        &mut self,
        slot: &InventorySlot,
        value: u32,
        max: u32,
        simulation: &Simulation,
        rules: &Rules,
    ) -> ItemOutcome<()> {
        self.apply_saved_durability(slot, value, max, simulation, rules, true)
    }

    fn apply_saved_durability(
        &mut self,
        slot: &InventorySlot,
        value: u32,
        max: u32,
        simulation: &Simulation,
        rules: &Rules,
        write_audit: bool,
    ) -> ItemOutcome<()> {
        // ISV-012 (Q-2024): the instance range reaches the larger of `max` and the item's `server_durability`.
        let limit = simulation
            .inventory
            .catalog
            .resolve(slot.item.item)
            .map_or(max, |view| durability_limit(view).max(max));
        if value > limit {
            return Err(ItemError::NotAllowed);
        }
        if value == slot.item.durability {
            return Ok(());
        }
        if self.inventory.transfer_pending || self.inventory.other_place_locked(slot.place) {
            return Err(ItemError::Busy);
        }
        let profile = &simulation.inventory;
        let old = self.character.state.inventory.clone();
        let mut item = slot.item.clone();
        item.durability = value;
        let zero = value == 0;
        let broken = breaks(profile, slot.place, &item, &from_slots(&old));
        if broken && write_audit {
            simulation
                .storage
                .append_item_log(vec![log(
                    &self.character,
                    ItemLogKind::WearBreak,
                    Some(item.clone()),
                    0,
                    false,
                    now(),
                )])
                .map_err(|_| ItemError::Other)?;
        }
        let step = u64::from(profile.durability_notify_step);
        // ISV-041: p = durability × 100 ÷ M, which exceeds 100 above the maximum (Q-2024).
        let percent = |durability: u32| {
            (u64::from(durability) * 100)
                .checked_div(u64::from(max))
                .unwrap_or(100)
        };
        // Q-2590: while a shop or repair session is open every loss is sent at once.
        let notify = zero
            || self.inventory.price_session()
            || percent(slot.item.durability) / step != percent(value) / step;
        if !notify && profile.visible(slot.place.area) {
            // The owner keeps the durability it was last sent until a session asks for it.
            self.inventory
                .told
                .entry(slot.item.serial)
                .or_insert(slot.item.durability);
        }
        let mut slots = old.to_vec();
        if broken {
            slots.retain(|entry| entry.place != slot.place);
        } else if let Some(entry) = slots.iter_mut().find(|entry| entry.place == slot.place) {
            entry.item.durability = value;
        }
        self.character.state.inventory = slots.into();
        if zero || slot.item.durability == 0 {
            self.refresh_worn(&simulation.stats, rules, profile, &old, true);
        } else {
            self.rule_stats.equipment = profile.equipment(&self.character.state.inventory);
            self.refresh_wear_looks(profile);
        }

        let notice = zero.then(|| {
            item_notice(
                item.item,
                profile,
                if broken { "items.broken" } else { "items.worn_out" },
            )
        });
        let current = self.character.state.inventory.clone();
        self.publish_inventory(
            profile,
            rules,
            if notify { &old } else { &current },
            InventoryReason::Wear,
            notice,
        );
        Ok(())
    }
}

impl Resident {
    /// ISV-041 (Q-2590): before a shop or repair session opens, one `InventoryUpdate { reason: wear }`
    /// with every place whose durability differs from what its owner was last told, whatever the
    /// step, so the prices the client works out from the instance are the server's.
    pub(in crate::zone) fn send_exact_wear(&mut self, profile: &InventoryProfile) {
        if self.frozen || self.inventory.told.is_empty() {
            return;
        }
        let told = std::mem::take(&mut self.inventory.told);
        let changes: Vec<SlotChange> = self
            .character
            .state
            .inventory
            .iter()
            .filter(|slot| {
                profile.visible(slot.place.area)
                    && told
                        .get(&slot.item.serial)
                        .is_some_and(|&durability| durability != slot.item.durability)
            })
            .map(|slot| SlotChange {
                pos: wire_place(slot.place),
                inst: Some(wire_item(&slot.item)),
            })
            .collect();
        // At most 64 changes per update, the `InventoryUpdate` bound.
        for changes in changes.chunks(64) {
            self.output.send(
                Role::World,
                ServerMessage::InventoryUpdate(InventoryUpdate {
                    reason: InventoryReason::Wear,
                    changes: changes.to_vec(),
                    money: None,
                    weight: None,
                    areas: None,
                    notice: None,
                }),
            );
        }
    }
}
