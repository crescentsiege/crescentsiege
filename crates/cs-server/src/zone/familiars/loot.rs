use std::collections::BTreeMap;

use cs_proto::{CompanionStanceReason, EntityId, FamiliarLootFilter, Notice, ServerMessage, Stance};
use cs_script::Value;

use crate::inventory::{column, from_slots, take};

use super::{Zone, distance, progress::exact};

#[derive(Default)]
pub(super) struct Trip {
    bundle: Option<EntityId>,
    next_scan: u64,
    excluded: BTreeMap<EntityId, u64>,
}

impl Zone {
    pub(super) async fn tick_companion_loot(&mut self, owner: EntityId, id: EntityId) {
        let Some(npc) = self.npcs.entities.get(&id) else {
            return;
        };
        let Some(companion) = &npc.companion else { return };
        if companion.stance != Stance::Loot {
            return;
        }
        if !self.has_loot_supply(owner) {
            let fallback = self.simulation.familiars.loot_fallback;
            self.change_companion_stance(id, fallback, CompanionStanceReason::Supply);
            return;
        }
        let (bundle, next_scan, position) = (companion.loot.bundle, companion.loot.next_scan, npc.position);
        let Some(player) = self
            .residents
            .get(&owner)
            .filter(|p| p.alive() && !p.inventory.trading() && !p.inventory.transfer_pending)
        else {
            self.set_loot_bundle(id, None);
            return;
        };
        let filter = player.familiar.filter.clone().unwrap_or(FamiliarLootFilter {
            stackable: true,
            min_value: 0,
            enabled: true,
        });
        if !filter.enabled || self.companion_target(id).is_some() {
            self.set_loot_bundle(id, None);
            return;
        }
        let owner_position = player.spawn.position;
        let config = &self.simulation.familiars;
        let character = player.character.id;
        let owner_speed = player.movement.current_speed(&self.simulation.movement);
        let bundle = if let Some(bundle) = bundle {
            self.companion_loot_bundles(character)
                .find(|&(candidate, _)| candidate == bundle)
        } else if self.tick >= next_scan {
            let chosen = self
                .companion_loot_bundles(character)
                .filter_map(|(bundle, point)| {
                    let nearby = distance(position, point);
                    (nearby < config.loot_range
                        && distance(owner_position, point) < config.owner_range
                        && companion
                            .loot
                            .excluded
                            .get(&bundle)
                            .is_none_or(|&until| self.tick >= until))
                    .then_some((bundle, point, nearby))
                })
                .min_by(|(a, _, da), (b, _, db)| da.total_cmp(db).then(a.cmp(b)))
                .map(|(bundle, point, _)| (bundle, point));
            if let Some(trip) = self
                .npcs
                .entities
                .get_mut(&id)
                .and_then(|npc| npc.companion.as_mut())
                .map(|c| &mut c.loot)
            {
                trip.next_scan = self
                    .tick
                    .saturating_add(super::super::skills::ticks(config.loot_interval, self.hz));
                trip.excluded.retain(|_, until| *until > self.tick);
                if let Some((bundle, _)) = chosen {
                    trip.excluded
                        .insert(bundle, self.tick.saturating_add(u64::from(self.hz) * 20));
                }
            }
            chosen
        } else {
            None
        };
        self.set_loot_bundle(id, bundle.map(|(id, _)| id));
        let Some((bundle, point)) = bundle else { return };
        if distance(position, point) >= 2.0 {
            if self.tick >= self.companion_step_due(id) {
                self.walk_companion(id, point, owner_speed);
            }
            return;
        }
        self.set_loot_bundle(id, None);
        if distance(owner_position, point) >= self.simulation.familiars.owner_range {
            self.send_companion(
                owner,
                ServerMessage::Notice(Notice {
                    kind: "familiar".into(),
                    text: Some("familiars.loot_too_far".into()),
                    args: Vec::new(),
                    from: None,
                    literal: None,
                }),
            );
            return;
        }
        if !self.consume_loot_supply(owner, id).await {
            return;
        }
        self.take_companion_loot(owner, bundle, |zone, item| {
            let profile = &zone.simulation.inventory;
            let Some(view) = profile.catalog.resolve(item.item) else {
                return false;
            };
            let value = zone
                .residents
                .get(&owner)
                .and_then(|player| zone.item_sale_price(player, item, view).ok())
                .unwrap_or_default();
            let fallback = (column(view, "stack_max") > 1 && filter.stackable)
                || value.saturating_mul(u64::from(item.count)) >= filter.min_value;
            if !zone.rules.is_scripted("familiar_loot_wanted") {
                return fallback;
            }
            let Ok(Some(player)) = zone.entity_view(owner) else {
                return fallback;
            };
            zone.rules
                .call_override(
                    "familiar_loot_wanted",
                    &[
                        player.value(),
                        profile.item_view(view, item),
                        Value::Int(item.count.into()),
                        Value::record([
                            ("stackable", Value::Bool(filter.stackable)),
                            ("min_value", exact(filter.min_value)),
                            ("enabled", Value::Bool(filter.enabled)),
                        ]),
                    ],
                )
                .and_then(|value| value.field("wanted"))
                .and_then(|value| value.as_bool())
                .unwrap_or(fallback)
        })
        .await;
    }

    fn set_loot_bundle(&mut self, id: EntityId, bundle: Option<EntityId>) {
        if let Some(c) = self
            .npcs
            .entities
            .get_mut(&id)
            .and_then(|npc| npc.companion.as_mut())
        {
            c.loot.bundle = bundle;
        }
    }

    pub(super) fn looting(&self, id: EntityId) -> bool {
        self.npcs
            .entities
            .get(&id)
            .and_then(|npc| npc.companion.as_ref())
            .is_some_and(|c| c.stance == Stance::Loot && c.loot.bundle.is_some())
    }

    async fn consume_loot_supply(&mut self, owner: EntityId, id: EntityId) -> bool {
        let mut count = u32::from(self.simulation.familiars.loot_consumes);
        if count == 0 {
            return true;
        }
        let supply = self.loot_supply_places(owner);
        let Some(player) = self.residents.get(&owner) else {
            return false;
        };
        let previous = player.character.state.inventory.clone();
        let mut places = from_slots(&previous);
        let mut logs = Vec::new();
        for place in supply {
            let Some(item) = places.get(&place) else { continue };
            let units = count.min(item.count);
            let serial = item.serial;
            if let Ok(item) = take(&mut places, place, serial, units) {
                logs.push(crate::inventory::log(
                    &player.character,
                    cs_storage::ItemLogKind::Use,
                    Some(item),
                    0,
                    false,
                    crate::login::now(),
                ));
                count -= units;
            }
            if count == 0 {
                break;
            }
        }
        let Some(change) = self
            .familiar_places_write(id, &places)
            .filter(|_| !logs.is_empty())
        else {
            return false;
        };
        if self
            .commit_familiar_inventory(owner, places, change, logs, cs_proto::InventoryReason::Use)
            .await
            .is_err()
        {
            return false;
        }
        self.refresh_companion_equipment(id);
        true
    }
}
