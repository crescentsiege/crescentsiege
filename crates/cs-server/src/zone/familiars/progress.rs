use cs_proto::{CompanionGoneReason, EntityId, FamiliarProgress, LevelChange, ServerMessage};
use cs_script::{Value, View};
use cs_storage::{FamiliarRecord, FamiliarWrite, InventorySlot};

use crate::data::ServerData;
use crate::inventory::InventoryProfile;
use crate::login::now;
use crate::zone::rules::Rules;

use super::{Kind, Stats, Zone};

pub(super) fn exact(n: u64) -> Value {
    if n <= cs_script::MAX_SAFE_INTEGER as u64 {
        Value::Int(n as i64)
    } else {
        Value::Str(n.to_string())
    }
}

fn unsigned(value: Value) -> Option<u64> {
    match value {
        Value::Str(text) => text.parse().ok(),
        _ => u64::try_from(value.as_int()?).ok(),
    }
}

pub(super) fn record_view(record: &FamiliarRecord) -> Value {
    Value::View(View::new([
        ("serial", exact(record.serial)),
        ("kind", Value::Int(record.kind.into())),
        ("name", Value::Str(record.name.clone())),
        ("level", Value::Int(record.level.into())),
        ("experience", exact(record.experience)),
        ("satiety", Value::Int(record.satiety.into())),
        ("hp", Value::Int(record.hp.into())),
        ("mp", Value::Int(record.mp.into())),
    ]))
}

impl Kind {
    fn view(&self) -> Value {
        Value::View(View::new([
            ("id", Value::Int(self.id.into())),
            ("key", Value::Str(self.key.clone())),
            ("template", Value::Int(self.template.into())),
            (
                "item",
                self.item.map_or(Value::Nil, |item| Value::Int(item.into())),
            ),
            ("level_max", Value::Int(self.level_max.into())),
        ]))
    }
}

/// FMS-050's stats of `kind` at `level` with the items of its familiar `places`: the kind's row (its template's
/// `npc_combat` values where the row gives 0), then the `companion_stats` rule (FMS-140) when scripted. The zone
/// and [`crate::content::ContentBundle::familiar_record`] both come here, so a seeded record's hp and mp are the
/// ones the zone gives.
pub(super) fn companion_stats(
    rules: &Rules,
    data: &ServerData,
    profile: &InventoryProfile,
    kind: &Kind,
    level: u16,
    places: &[InventorySlot],
) -> Option<Stats> {
    let mut bonuses = [0_i64; 2];
    for slot in places {
        let Some(item) = profile.catalog.resolve(slot.item.item) else {
            continue;
        };
        if !matches!(
            item.get("category"),
            Some(cs_world::items::ItemValue::Enum {
                name: "weapon" | "shield" | "armour" | "accessory",
                ..
            })
        ) {
            continue;
        }
        for (bonus, name) in bonuses.iter_mut().zip(["attack", "defence"]) {
            if let Some(cs_world::items::ItemValue::Int(value)) = item.get(name) {
                *bonus = bonus.saturating_add(value);
            }
        }
    }
    let mut stats = kind.stats(data.npc(kind.template)?, level, bonuses);
    if rules.is_scripted("companion_stats") {
        let items = places
            .iter()
            .filter_map(|slot| Some(profile.item_view(profile.catalog.resolve(slot.item.item)?, &slot.item)))
            .collect();
        if let Some(result) = rules.call_override(
            "companion_stats",
            &[kind.view(), Value::Int(level.into()), Value::List(items)],
        ) {
            let uint = |key| {
                result
                    .field(key)
                    .and_then(unsigned)
                    .and_then(|value| u32::try_from(value).ok())
            };
            let number = |key| {
                result
                    .field(key)
                    .and_then(|value| value.as_real())
                    .map(|value| value as f32)
            };
            stats.hp = uint("hp_max").unwrap_or(stats.hp);
            stats.mp = uint("mp_max").unwrap_or(stats.mp);
            stats.attack = uint("attack").unwrap_or(stats.attack);
            stats.defence = uint("defence").unwrap_or(stats.defence);
            stats.attack_range = number("attack_range").unwrap_or(stats.attack_range);
            stats.attack_interval = number("attack_interval").unwrap_or(stats.attack_interval);
            stats.search_range = number("search_range").unwrap_or(stats.search_range);
            stats.speed = number("speed").unwrap_or(stats.speed);
            if let Some(Value::List(resists)) = result.field("resists") {
                stats.resists = resists
                    .into_iter()
                    .filter_map(unsigned)
                    .filter_map(|n| u16::try_from(n).ok())
                    .take(8)
                    .collect();
            }
        }
    }
    Some(stats)
}

impl Zone {
    pub(super) fn companion_stats(&self, kind: &Kind, level: u16, places: &[InventorySlot]) -> Option<Stats> {
        companion_stats(
            &self.rules,
            &self.simulation.data,
            &self.simulation.inventory,
            kind,
            level,
            places,
        )
    }

    fn experience_next(&self, record: &FamiliarRecord) -> u64 {
        let fallback = 100 * u64::from(record.level).pow(2);
        self.simulation
            .familiars
            .kinds
            .get(&record.kind)
            .and_then(|kind| {
                self.rules.call_override(
                    "familiar_experience_next",
                    &[kind.view(), Value::Int(record.level.into())],
                )
            })
            .and_then(|result| result.field("experience"))
            .and_then(unsigned)
            .unwrap_or(fallback)
            .max(1)
    }

    pub(in crate::zone) fn refresh_companion_equipment(&mut self, id: EntityId) {
        let Some(npc) = self.npcs.entities.get(&id) else {
            return;
        };
        let (Some(owner), Some(companion)) = (npc.owner, npc.companion.as_ref()) else {
            return;
        };
        let Some(kind) = self.simulation.familiars.kinds.get(&companion.kind) else {
            return;
        };
        let Some(stats) = self.companion_stats(kind, npc.level, &self.companion_places(owner)) else {
            return;
        };
        if let Some(c) = self
            .npcs
            .entities
            .get_mut(&id)
            .and_then(|npc| npc.companion.as_mut())
        {
            c.stats = stats;
        }
        self.refresh_npc_statuses(id);
        if let Some(record) = self.live_record(id) {
            self.send_familiar_progress(owner, id, record, 0, false);
        }
        if self
            .npcs
            .entities
            .get(&id)
            .and_then(|npc| npc.companion.as_ref())
            .is_some_and(|c| c.stance == cs_proto::Stance::Loot)
            && !self.has_loot_supply(owner)
        {
            self.change_companion_stance(
                id,
                self.simulation.familiars.loot_fallback,
                cs_proto::CompanionStanceReason::Supply,
            );
        }
    }

    pub(super) fn familiar_progress(&self, record: &FamiliarRecord) -> u16 {
        ((u128::from(record.experience) * 10_000 / u128::from(self.experience_next(record))).min(10_000))
            as u16
    }

    pub(in crate::zone) fn wire_familiar_record(&self, record: &FamiliarRecord) -> cs_proto::FamiliarRecord {
        cs_proto::FamiliarRecord {
            serial: record.serial,
            kind: record.kind,
            name: record.name.clone(),
            level: record.level,
            progress: self.familiar_progress(record),
            satiety: record.satiety,
        }
    }

    pub(in crate::zone) fn live_record(&self, id: EntityId) -> Option<&FamiliarRecord> {
        let npc = self.npcs.entities.get(&id)?;
        let serial = npc.companion.as_ref()?.serial?;
        self.residents.get(&npc.owner?)?.familiar.records.get(&serial)
    }

    pub(super) fn hungry_refuses(&self, id: EntityId) -> bool {
        self.simulation.familiars.hungry_refuses
            && self.live_record(id).is_some_and(|record| record.satiety == 0)
    }

    pub(in crate::zone) async fn gain_familiar_experience(&mut self, owner: EntityId, amount: u64) {
        let Some(id) = self.active_familiar(owner) else {
            return;
        };
        let Some(mut record) = self.live_record(id).filter(|r| r.satiety != 0).cloned() else {
            return;
        };
        let Some(npc) = self.npcs.entities.get(&id) else {
            return;
        };
        let Some(player) = self.residents.get(&owner) else {
            return;
        };
        if super::distance(npc.position, player.spawn.position) > self.simulation.familiars.leash {
            return;
        }
        record.hp = npc.vitals.hp;
        record.mp = npc.vitals.mp;
        let config = &self.simulation.familiars;
        let Some(kind) = config.kinds.get(&record.kind) else {
            return;
        };
        let gain = self
            .rules
            .call_override("familiar_experience", &[record_view(&record), exact(amount)])
            .and_then(|result| result.field("experience"))
            .and_then(unsigned)
            .unwrap_or_else(|| {
                (u128::from(amount) * u128::from(config.experience_percent) / 100).min(u128::from(u64::MAX))
                    as u64
            });
        if gain == 0 {
            return;
        }
        let old = record.clone();
        record.experience = record.experience.saturating_add(gain);
        loop {
            let next = self.experience_next(&record);
            if record.level >= kind.level_max {
                record.experience = record.experience.min(next - 1);
                break;
            }
            if record.experience < next {
                break;
            }
            record.experience -= next;
            record.level += 1;
        }
        let levelled = record.level != old.level;
        if record.experience == old.experience && !levelled {
            return;
        }
        let stats = if levelled {
            self.companion_stats(kind, record.level, &self.companion_places(owner))
        } else {
            None
        };
        if let Some(stats) = &stats {
            record.hp = stats.hp;
            record.mp = stats.mp;
            if !self.write_familiar_progress(record.clone()).await {
                return;
            }
        }
        if let Some(player) = self.residents.get_mut(&owner) {
            player.familiar.records.insert(record.serial, record.clone());
        }
        if let Some(stats) = stats {
            if let Some(npc) = self.npcs.entities.get_mut(&id) {
                npc.level = record.level;
                npc.vitals.hp = stats.hp;
                npc.vitals.mp = stats.mp;
                if let Some(companion) = &mut npc.companion {
                    companion.stats = stats;
                }
            }
            self.refresh_npc_statuses(id);
            self.send_owner_record(owner, record.serial);
            let message = ServerMessage::LevelChange(LevelChange {
                id,
                level: record.level,
                own: None,
            });
            self.send_entity_update(id, &self.neighbours(id), &message);
        }
        let change = if levelled {
            gain
        } else {
            record.experience - old.experience
        };
        self.send_familiar_progress(
            owner,
            id,
            &record,
            i64::try_from(change).unwrap_or(i64::MAX),
            levelled,
        );
    }

    pub(super) async fn write_familiar_progress(&self, record: FamiliarRecord) -> bool {
        self.write_familiar(FamiliarWrite {
            record,
            unique_name: false,
            places: None,
        })
        .await
    }

    pub(super) async fn write_familiar(&self, change: FamiliarWrite) -> bool {
        match self.simulation.storage.write_familiar(change) {
            Ok(write) => match write.await {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, "could not save familiar progress");
                    false
                }
            },
            Err(error) => {
                tracing::warn!(%error, "could not submit familiar progress");
                false
            }
        }
    }

    fn send_familiar_progress(
        &self,
        owner: EntityId,
        id: EntityId,
        record: &FamiliarRecord,
        change: i64,
        levelled: bool,
    ) {
        let Some(stats) = self
            .npcs
            .entities
            .get(&id)
            .and_then(|npc| npc.companion.as_ref())
            .map(|c| &c.stats)
        else {
            return;
        };
        self.send_companion(
            owner,
            ServerMessage::FamiliarProgress(FamiliarProgress {
                id,
                level: record.level,
                progress: self.familiar_progress(record),
                change,
                levelled,
                attack: stats.attack,
                defence: stats.defence,
                resists: stats.resists.clone(),
            }),
        );
    }

    pub(in crate::zone) async fn companion_died(&mut self, id: EntityId) {
        let Some(owner) = self.companion_owner(id) else {
            return;
        };
        if let Some(mut change) = self.companion_dismissal_write(id, CompanionGoneReason::Died) {
            let record = &mut change.record;
            let loss = self
                .rules
                .call_override("familiar_death_loss", &[record_view(record)])
                .and_then(|result| result.field("experience"))
                .and_then(unsigned)
                .unwrap_or_else(|| {
                    ((u128::from(self.experience_next(record))
                        * u128::from(self.simulation.familiars.death_loss))
                        / 100) as u64
                })
                .min(record.experience);
            record.experience -= loss;
            record.hp = 0;
            record.died_at = Some(now());
            self.companions.revive_at.insert(
                record.serial,
                self.tick.saturating_add(super::super::skills::ticks(
                    self.simulation.familiars.revive_delay,
                    self.hz,
                )),
            );
            let record = record.clone();
            if self.write_familiar(change).await {
                self.send_familiar_progress(
                    owner,
                    id,
                    &record,
                    -i64::try_from(loss).unwrap_or(i64::MAX),
                    false,
                );
                self.publish_dismissed_record(id, record);
            }
        }
        self.finish_companion_dismissal(id, CompanionGoneReason::Died);
    }
}
