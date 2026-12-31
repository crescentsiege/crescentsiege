use cs_proto::{
    CompanionGoneReason, CompanionRole, EntityId, InventoryReason, ItemCode, LevelChange, ServerMessage,
};
use cs_storage::{CharId, FamiliarWrite, GmLevel, ItemLogKind};

use crate::inventory::{from_slots, initial_item, log};

use super::{Zone, ZoneError};

#[derive(Debug)]
pub(crate) enum Gm {
    Show,
    Level(u16),
    Feed(u16),
    Make(String, String),
    Dismiss,
}

impl Zone {
    pub(in crate::zone) async fn gm_companion(
        &mut self,
        holder: CharId,
        caller: GmLevel,
        action: Gm,
    ) -> Result<Vec<String>, ZoneError> {
        let player = self.resident_in_zone(holder).ok_or(ZoneError::GmPlayer)?;
        if player.gm_level > caller {
            return Err(ZoneError::GmHigherTarget(player.gm_level.as_u8()));
        }
        let owner = player.spawn.id;
        if player.inventory.transfer_pending {
            return Err(ZoneError::InventoryBusy);
        }
        let config = &self.simulation.familiars;
        let worn = player
            .worn_familiar(config.slot, self.simulation.inventory.worn())
            .cloned();
        match action {
            Gm::Show => {
                let mut lines = vec![worn.map_or_else(
                    || "No familiar equipped".to_owned(),
                    |r| {
                        format!(
                            "{} (kind {}, serial {}) level {}, experience {}, satiety {:.2}%",
                            r.name,
                            r.kind,
                            r.serial,
                            r.level,
                            r.experience,
                            f64::from(r.satiety) / 100.0
                        )
                    },
                )];
                lines.extend(
                    self.npcs
                        .entities
                        .values()
                        .filter(|npc| npc.owner == Some(owner) && npc.alive())
                        .filter_map(|npc| {
                            npc.companion
                                .as_ref()
                                .map(|c| format!("{} ({:?}, id {}, {:?})", c.name, c.role, npc.id, c.stance))
                        }),
                );
                Ok(lines)
            }
            Gm::Dismiss => {
                if self
                    .dismiss_owner_companions(owner, CompanionGoneReason::Gm)
                    .await
                {
                    Ok(vec!["Companions dismissed".into()])
                } else {
                    Err(ZoneError::GmArgument("could not save familiar dismissal"))
                }
            }
            Gm::Make(key, name) => self.gm_make_familiar(owner, &key, &name).await,
            Gm::Level(_) | Gm::Feed(_) => {
                let mut record = worn.ok_or(ZoneError::GmArgument("no familiar equipped"))?;
                let live = self
                    .active_familiar(owner)
                    .filter(|&id| self.live_record(id).is_some_and(|r| r.serial == record.serial));
                if let Some(npc) = live.and_then(|id| self.npcs.entities.get(&id)) {
                    record.hp = npc.vitals.hp;
                    record.mp = npc.vitals.mp;
                }
                let mut stats = None;
                let mut level_set = false;
                let report = match action {
                    Gm::Level(level) => {
                        level_set = true;
                        let kind = config
                            .kinds
                            .get(&record.kind)
                            .ok_or(ZoneError::GmArgument("unknown companion kind"))?;
                        if !(1..=kind.level_max).contains(&level) {
                            return Err(ZoneError::GmLevelRange(kind.level_max));
                        }
                        record.level = level;
                        record.experience = 0;
                        stats = self.companion_stats(kind, level, &self.companion_places(owner));
                        if let Some(stats) = &stats {
                            record.hp = record.hp.min(stats.hp);
                            record.mp = record.mp.min(stats.mp);
                        }
                        format!("Familiar level set to {level}")
                    }
                    Gm::Feed(satiety) => {
                        record.satiety = satiety.min(10_000);
                        format!(
                            "Familiar satiety set to {:.2}%",
                            f64::from(record.satiety) / 100.0
                        )
                    }
                    _ => return Err(ZoneError::GmArgument("invalid familiar command")),
                };
                if !self.write_familiar_progress(record.clone()).await {
                    return Err(ZoneError::GmItem(ItemCode::Other));
                }
                if let Some(player) = self.residents.get_mut(&owner) {
                    player.familiar.records.insert(record.serial, record.clone());
                }
                if let Some(id) = live {
                    if let Some(stats) = stats {
                        if let Some(npc) = self.npcs.entities.get_mut(&id) {
                            npc.level = record.level;
                            if let Some(c) = &mut npc.companion {
                                c.stats = stats;
                            }
                        }
                        self.refresh_npc_statuses(id);
                    }
                    self.publish_companion_vitals(id);
                }
                self.send_owner_record(owner, record.serial);
                // FMS-062, FMS-130: a level set on the summoned familiar reaches its owner as a gained level does,
                // in `FamiliarProgress` (level, progress and stats; no experience change), and its viewers in
                // `LevelChange`.
                if let Some(id) = live.filter(|_| level_set) {
                    let message = ServerMessage::LevelChange(LevelChange {
                        id,
                        level: record.level,
                        own: None,
                    });
                    self.send_entity_update(id, &self.neighbours(id), &message);
                    self.send_familiar_progress(owner, id, &record, 0, false);
                }
                Ok(vec![report])
            }
        }
    }

    async fn gm_make_familiar(
        &mut self,
        owner: EntityId,
        key: &str,
        name: &str,
    ) -> Result<Vec<String>, ZoneError> {
        let kind = self
            .simulation
            .familiars
            .kinds
            .values()
            .find(|k| k.role == CompanionRole::Familiar && (k.key == key || key.parse::<u16>() == Ok(k.id)))
            .ok_or(ZoneError::GmArgument("unknown familiar kind"))?;
        let number = kind
            .item
            .ok_or(ZoneError::GmArgument("familiar kind has no item"))?;
        let name = self.familiar_name(owner, name).map_err(ZoneError::GmArgument)?;
        let player = self.residents.get(&owner).ok_or(ZoneError::GmPlayer)?;
        if self.familiar_limit_reached(player) {
            return Err(ZoneError::GmArgument("familiars.limit"));
        }
        let profile = &self.simulation.inventory;
        let item = profile
            .catalog
            .resolve(number)
            .ok_or(ZoneError::GmItem(ItemCode::Unavailable))?;
        let template = initial_item(item, crate::login::now() as u64);
        let previous = player.character.state.inventory.clone();
        let pool = self
            .simulation
            .serials
            .get(&self.world)
            .ok_or(ZoneError::GmItem(ItemCode::Other))?;
        pool.refill(&self.simulation.storage, self.world);
        let serials = pool.allocate(self.world, 1)?;
        let serial = *serials.first().ok_or(ZoneError::GmItem(ItemCode::Other))?;
        let planned = profile.put(
            &from_slots(&previous),
            &template,
            1,
            &player.item_player(&self.rules),
            |_| Ok(serials),
        )?;
        let mut familiar = self
            .make_familiar_record(player.character.id, kind.id, name.clone())
            .ok_or(ZoneError::GmArgument("unknown familiar kind"))?;
        familiar.record.serial = serial;
        let item = planned
            .values()
            .find(|item| item.serial == serial)
            .cloned()
            .ok_or(ZoneError::GmItem(ItemCode::Other))?;
        let log = log(
            &player.character,
            ItemLogKind::Gm,
            Some(item),
            0,
            true,
            crate::login::now(),
        );
        self.commit_familiar_inventory(owner, planned, familiar, vec![log], InventoryReason::Gm)
            .await?;
        Ok(vec![format!("Created familiar {name}")])
    }

    pub(in crate::zone) async fn commit_familiar_inventory(
        &mut self,
        owner: EntityId,
        places: crate::inventory::Places,
        change: FamiliarWrite,
        log: Vec<cs_storage::ItemLogEntry>,
        reason: InventoryReason,
    ) -> Result<(), ZoneError> {
        use cs_storage::{ItemHoldings, ItemServiceEffects, ItemTransfer, ReplyError, StorageError};
        let player = self.residents.get(&owner).ok_or(ZoneError::Missing)?;
        let previous = player.character.state.inventory.clone();
        let revision = player.character.state.item_revision;
        let profile = &self.simulation.inventory;
        let transfer = ItemTransfer {
            characters: vec![(
                player.character.id,
                ItemHoldings {
                    slots: crate::inventory::into_slots(places.clone())
                        .into_iter()
                        .filter(|slot| Some(slot.place.area) != profile.companion_area())
                        .collect(),
                    money: player.character.state.money,
                    revision,
                },
            )],
            storage: None,
            quests: Default::default(),
            log,
        };
        let serial = change.record.serial;
        let new_record = change.record.clone();
        let write = self
            .simulation
            .storage
            .commit_item_service(
                transfer,
                ItemServiceEffects {
                    familiar: Some(change),
                    stats: None,
                    enrolment: None,
                    placement: None,
                },
            )
            .map_err(|_| ZoneError::GmItem(ItemCode::Other))?;
        match write.await {
            Ok(()) => {}
            Err(ReplyError::Storage(StorageError::FamiliarNameExists)) => {
                return Err(ZoneError::GmArgument("familiars.name_taken"));
            }
            Err(error) => {
                tracing::warn!(%error, serial, "familiar inventory transaction failed");
                return Err(ZoneError::GmItem(ItemCode::Other));
            }
        }
        let player = self.residents.get_mut(&owner).ok_or(ZoneError::Missing)?;
        let created = player.familiar.records.insert(serial, new_record).is_none();
        player.character.state.item_revision = revision + 1;
        if created {
            self.send_owner_record(owner, serial);
        }
        if let Some(player) = self.residents.get_mut(&owner) {
            player.commit_inventory(
                profile,
                &self.rules,
                &self.simulation.stats,
                &previous,
                places,
                reason,
            );
        }
        Ok(())
    }
}
