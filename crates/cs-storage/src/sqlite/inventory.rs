use std::ops::Range;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use super::{SqliteStorage, i64_from_u64, map_sqlite_err, u64_from_i64};
use crate::inventory::*;
use crate::{AccountId, StorageError, WorldId};

pub(super) fn read_inventory(conn: &Connection, id: i64) -> Result<Vec<InventorySlot>, StorageError> {
    let mut query = conn
        .prepare(
            "SELECT \"index\", serial, item, count, durability, state, expires, props, area
         FROM inventory WHERE character = ?1 ORDER BY area, \"index\" LIMIT 1025",
        )
        .map_err(map_sqlite_err)?;
    let rows = query
        .query_map([id], |row| read_slot(row, row.get(8)?))
        .map_err(map_sqlite_err)?;
    let slots = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_sqlite_err)?;
    validate_slots(&slots)?;
    Ok(slots)
}

pub(super) fn read_slot(row: &Row<'_>, area: u8) -> rusqlite::Result<InventorySlot> {
    let encoded: Vec<u8> = row.get(7)?;
    let props = serde_json::from_slice(&encoded).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Blob, Box::new(error))
    })?;
    Ok(InventorySlot {
        place: ItemPlace {
            area,
            index: row.get(0)?,
        },
        item: ItemInstance {
            serial: row.get::<_, i64>(1)? as u64,
            item: row.get(2)?,
            count: row.get(3)?,
            durability: row.get(4)?,
            state: row.get(5)?,
            expires: row.get::<_, Option<i64>>(6)?.map(|value| value as u64),
            props,
        },
    })
}

pub(super) fn validate_slots(slots: &[InventorySlot]) -> Result<(), StorageError> {
    if slots.len() > MAX_INVENTORY_PLACES
        || slots.iter().any(|slot| {
            slot.place.area >= 16
                || usize::from(slot.place.index) >= MAX_INVENTORY_PLACES
                || slot.item.serial == 0
                || slot.item.item == 0
                || !(1..=MAX_ITEM_STACK).contains(&slot.item.count)
                || slot.item.props.len() > MAX_ITEM_PROPERTIES
                || slot.item.props.iter().enumerate().any(|(index, prop)| {
                    slot.item
                        .props
                        .iter()
                        .take(index)
                        .any(|other| other.id == prop.id)
                })
        })
    {
        return Err(StorageError::non_retryable("invalid inventory slots"));
    }
    Ok(())
}

pub(super) fn insert_inventory(
    conn: &Connection,
    id: i64,
    slots: &[InventorySlot],
) -> Result<(), StorageError> {
    validate_slots(slots)?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO inventory (character, area, \"index\", serial, item, count, durability, state, expires, props)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    ).map_err(map_sqlite_err)?;
    for InventorySlot { place, item } in slots {
        let props = serde_json::to_vec(&item.props)
            .map_err(|error| StorageError::non_retryable(error.to_string()))?;
        // SQLite's signed INTEGER stores the complete bit patterns of the two u64 fields.
        insert
            .execute(params![
                id,
                place.area,
                place.index,
                item.serial as i64,
                item.item,
                item.count,
                item.durability,
                item.state,
                item.expires.map(|value| value as i64),
                props,
            ])
            .map_err(map_sqlite_err)?;
    }
    Ok(())
}

fn storage_key(owner: StorageOwner) -> Result<(u8, WorldId, i64), StorageError> {
    match owner {
        StorageOwner::Account(world, id) => Ok((0, world, i64_from_u64(id.0, "storage account")?)),
        StorageOwner::Character(id) => Ok((1, 0, i64_from_u64(id.0, "storage character")?)),
    }
}

fn validate_money(money: u64) -> Result<i64, StorageError> {
    if money > MAX_ITEM_MONEY {
        Err(StorageError::non_retryable("item money limit exceeded"))
    } else {
        i64_from_u64(money, "item money")
    }
}

fn endpoint(party: Option<&ItemParty>) -> (Option<u64>, Option<&str>, Option<String>) {
    match party {
        None => (None, None, None),
        Some(ItemParty::Character { id, name }) => (Some(id.0), Some(name), None),
        Some(ItemParty::Npc(id)) => (None, None, Some(format!("npc:{id}"))),
        Some(ItemParty::Bundle(id)) => (None, None, Some(format!("bundle:{id}"))),
        Some(ItemParty::Service(id)) => (None, None, Some(format!("service:{id}"))),
        Some(ItemParty::Storage(StorageOwner::Account(world, id))) => {
            (None, None, Some(format!("storage:account:{world}:{}", id.0)))
        }
        Some(ItemParty::Storage(StorageOwner::Character(id))) => {
            (Some(id.0), None, Some("storage:character".to_owned()))
        }
        Some(ItemParty::Letter(id)) => (None, None, Some(format!("letter:{id}"))),
        Some(ItemParty::SalePost(id)) => (None, None, Some(format!("sale_post:{id}"))),
        Some(ItemParty::Castle(id)) => (None, None, Some(format!("castle:{id}"))),
        Some(ItemParty::Discarded) => (None, None, Some("discarded".into())),
    }
}

pub(super) fn insert_log(conn: &Connection, entries: &[ItemLogEntry]) -> Result<(), StorageError> {
    let mut insert = conn
        .prepare_cached(
            "INSERT INTO item_log (time, kind, serial, related_serial, item, count, durability, state,
         from_character, from_name, from_context, to_character, to_name, to_context, zone, money)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
         ON CONFLICT (from_character, serial) WHERE kind = 'expire' DO NOTHING",
        )
        .map_err(map_sqlite_err)?;
    for row in entries {
        let item = row.item.as_ref();
        let (from, from_name, from_context) = endpoint(row.from.as_ref());
        let (to, to_name, to_context) = endpoint(row.to.as_ref());
        insert
            .execute(params![
                row.time,
                row.kind.as_str(),
                item.map(|item| item.serial as i64),
                row.related_serial.map(|serial| serial as i64),
                item.map(|item| item.item),
                item.map(|item| item.count),
                item.map(|item| item.durability),
                item.map(|item| item.state),
                from.map(|id| i64_from_u64(id, "logged character")).transpose()?,
                from_name,
                from_context,
                to.map(|id| i64_from_u64(id, "logged character")).transpose()?,
                to_name,
                to_context,
                row.zone,
                i64_from_u64(row.money, "logged money")?,
            ])
            .map_err(map_sqlite_err)?;
    }
    Ok(())
}

pub(super) fn update_holdings(
    conn: &Connection,
    id: i64,
    holdings: &ItemHoldings,
) -> Result<(), StorageError> {
    let updated = conn
        .execute(
            "UPDATE characters SET money = ?1, item_revision = item_revision + 1
         WHERE id = ?2 AND item_revision = ?3 AND deleted_at IS NULL",
            params![
                validate_money(holdings.money)?,
                id,
                i64_from_u64(holdings.revision, "inventory revision")?
            ],
        )
        .map_err(map_sqlite_err)?;
    if updated != 1 {
        return Err(StorageError::non_retryable("stale inventory revision"));
    }
    conn.execute("DELETE FROM inventory WHERE character = ?1", [id])
        .map_err(map_sqlite_err)?;
    Ok(())
}

impl SqliteStorage {
    pub(super) fn reserve_serials(&self, world: WorldId) -> Result<Range<u64>, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        // Keep the spec's key for the default world and namespace other worlds in the shared DB.
        let key = if world == 0 {
            "item_serial_next".into()
        } else {
            format!("item_serial_next:{world}")
        };
        let stored: Option<String> = tx
            .query_row("SELECT value FROM kv WHERE key = ?1", [&key], |row| row.get(0))
            .optional()
            .map_err(map_sqlite_err)?;
        let start = stored
            .as_deref()
            .unwrap_or("1")
            .parse::<u64>()
            .ok()
            .filter(|start| (1..=ITEM_SERIAL_COUNTER_END).contains(start))
            .ok_or_else(|| StorageError::CorruptData(format!("invalid {key}")))?;
        let end = start
            .checked_add(ITEM_SERIAL_BLOCK)
            .filter(|&end| end <= ITEM_SERIAL_COUNTER_END)
            .ok_or_else(|| StorageError::non_retryable("world item serial counter exhausted"))?;
        tx.execute(
            "INSERT INTO kv (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, end.to_string(), self.clock.now_unix_secs()],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(start..end)
    }

    pub(super) fn read_storage(
        &self,
        owner: StorageOwner,
        area: u8,
        open_zone: Option<crate::ZoneId>,
    ) -> Result<ItemHoldings, StorageError> {
        let mut conn = self.lock_conn()?;
        let behavior = if open_zone.is_some() {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        };
        let tx = conn.transaction_with_behavior(behavior).map_err(map_sqlite_err)?;
        let mut holdings = storage_holdings(&tx, owner, area)?;
        if let Some(zone) = open_zone {
            let time = self.clock.now_unix_secs();
            let now = u64::try_from(time).unwrap_or_default();
            let mut expired = Vec::new();
            holdings.slots.retain(|slot| {
                if slot.item.expires.is_some_and(|until| until <= now) {
                    expired.push(ItemLogEntry {
                        time,
                        kind: ItemLogKind::Expire,
                        item: Some(slot.item.clone()),
                        related_serial: None,
                        from: Some(ItemParty::Storage(owner)),
                        to: None,
                        zone,
                        money: 0,
                    });
                    false
                } else {
                    true
                }
            });
            if !expired.is_empty() {
                write_storage(&tx, owner, &holdings)?;
                for entry in &expired {
                    if let Some(item) = &entry.item {
                        tx.execute("DELETE FROM familiars WHERE serial = ?", [item.serial as i64])
                            .map_err(map_sqlite_err)?;
                    }
                }
                insert_log(&tx, &expired)?;
                holdings.revision += 1;
            }
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(holdings)
    }

    /// REF-020A's storage seed (Q-1726): the owner's whole storage, written over whatever it held.
    pub(super) fn write_seeded_storage(
        &self,
        owner: StorageOwner,
        slots: &[InventorySlot],
        money: u64,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let exists: bool = match owner {
            StorageOwner::Account(_, account) => tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ?1)",
                [i64_from_u64(account.0, "storage account")?],
                |row| row.get(0),
            ),
            StorageOwner::Character(character) => tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM characters WHERE id = ?1 AND deleted_at IS NULL)",
                [i64_from_u64(character.0, "storage character")?],
                |row| row.get(0),
            ),
        }
        .map_err(map_sqlite_err)?;
        if !exists {
            return Err(StorageError::non_retryable("storage owner not found"));
        }
        // `write_storage` checks the revision a session read; a seed replaces whatever is there.
        let (kind, world, id) = storage_key(owner)?;
        let revision: i64 = tx
            .query_row(
                "SELECT revision FROM storage_money WHERE owner_kind = ?1 AND world = ?2 AND owner = ?3",
                params![kind, world, id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?
            .unwrap_or_default();
        let holdings = ItemHoldings {
            slots: slots.to_vec(),
            money,
            revision: u64_from_i64(revision, "storage revision")?,
        };
        write_storage(&tx, owner, &holdings)?;
        tx.commit().map_err(map_sqlite_err)
    }

    pub(super) fn read_service_secret(
        &self,
        account: AccountId,
        key: &str,
    ) -> Result<Option<super::EncodedPasswordHash>, StorageError> {
        let hash: Option<String> = self
            .lock_conn()?
            .query_row(
                "SELECT hash FROM service_secrets WHERE account = ?1 AND service_key = ?2",
                params![i64_from_u64(account.0, "account")?, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        hash.map(super::EncodedPasswordHash::from_phc)
            .transpose()
            .map_err(Into::into)
    }

    pub(super) fn write_transfer(
        &self,
        transfer: &ItemTransfer,
        service: Option<&crate::ItemServiceEffects>,
        seal: Option<&crate::seals::Change>,
    ) -> Result<(), StorageError> {
        let characters = &transfer.characters;
        if transfer
            .quests
            .keys()
            .any(|id| !characters.iter().any(|(character, _)| character == id))
        {
            return Err(StorageError::non_retryable("invalid quest transfer endpoint"));
        }
        let seal_endpoint = if let Some(seal) = seal {
            let [(actor, holdings)] = characters.as_slice() else {
                return Err(StorageError::non_retryable("invalid seal transfer endpoint"));
            };
            let count = holdings
                .slots
                .iter()
                .filter(|slot| slot.item.serial == seal.serial && slot.item.count == 1)
                .count();
            if *actor == seal.character
                || transfer.storage.is_some()
                || count != usize::from(matches!(seal.action, crate::seals::Action::Seal { .. }))
            {
                return Err(StorageError::non_retryable("invalid seal transfer holdings"));
            }
            true
        } else {
            false
        };
        match (characters.as_slice(), &transfer.storage, service) {
            ([_], None, None) if seal_endpoint => (),
            ([_], None, Some(_)) => (),
            ([(a, _), (b, _)], None, None) if a != b => (),
            ([(id, _)], Some((StorageOwner::Character(owner), _)), None) if id == owner => (),
            ([_], Some((StorageOwner::Account(..), _)), None) => (),
            _ => return Err(StorageError::non_retryable("invalid item transfer endpoints")),
        }
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let mut ids = Vec::with_capacity(characters.len());
        let mut world = None;
        for (id, holdings) in characters {
            let id = i64_from_u64(id.0, "transfer character")?;
            let (character_world, account): (WorldId, Option<i64>) = tx
                .query_row(
                    "SELECT world, account_id FROM characters WHERE id = ?1 AND deleted_at IS NULL",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or(StorageError::CharacterNotFound)?;
            if let Some(seal) = seal
                && (character_world != seal.world
                    || account != Some(i64_from_u64(seal.account.0, "account")?))
            {
                return Err(StorageError::non_retryable("invalid seal transfer account"));
            }
            if world
                .replace(character_world)
                .is_some_and(|other| other != character_world)
                || matches!(&transfer.storage, Some((world_owner, _))
                    if matches!(world_owner, StorageOwner::Account(world, owner)
                       if *world != character_world || account.and_then(|id| u64::try_from(id).ok()) != Some(owner.0)))
            {
                return Err(StorageError::non_retryable(
                    "item transfer crosses storage owners or worlds",
                ));
            }
            if let Some(service) = service {
                if let Some(secret) = &service.enrolment {
                    let owner = i64_from_u64(secret.account.0, "account")?;
                    if account != Some(owner) {
                        return Err(StorageError::non_retryable("invalid service secret owner"));
                    }
                    let inserted = tx
                        .execute(
                            "INSERT INTO service_secrets (account, service_key, hash) VALUES (?1, ?2, ?3)
                         ON CONFLICT (account, service_key) DO NOTHING",
                            params![owner, secret.key, secret.hash.as_phc()],
                        )
                        .map_err(map_sqlite_err)?;
                    if inserted == 0 {
                        return Err(StorageError::ServiceSecretExists);
                    }
                }
                if let Some((zone, [x, y, z], heading)) = service.placement {
                    super::validate_position_and_heading([x, y, z], heading)?;
                    tx.execute(
                        "UPDATE characters SET zone = ?1, pos_x = ?2, pos_y = ?3, pos_z = ?4, heading = ?5 WHERE id = ?6
                         AND NOT EXISTS (SELECT 1 FROM room_returns WHERE character = ?6)",
                        params![zone, x, y, z, heading, id],
                    ).map_err(map_sqlite_err)?;
                }
                if let Some(stats) = &service.stats {
                    tx.execute(
                        "UPDATE characters SET stats = ?1 WHERE id = ?2",
                        params![super::serialize_json(stats, "stats")?, id],
                    )
                    .map_err(map_sqlite_err)?;
                }
            }
            update_holdings(&tx, id, holdings)?;
            ids.push(id);
        }
        for (id, (character, holdings)) in ids.into_iter().zip(characters) {
            insert_inventory(&tx, id, &holdings.slots)?;
            if let Some(quests) = transfer.quests.get(character) {
                super::events::write_quests(&tx, id, quests)?;
            }
        }
        if let Some((owner, holdings)) = &transfer.storage {
            write_storage(&tx, *owner, holdings)?;
        }
        if let Some(seal) = seal {
            super::seals::apply(&tx, seal, self.clock.now_unix_secs())?;
        }
        if let Some(change) = service.and_then(|effects| effects.familiar.as_ref()) {
            super::familiars::write(&tx, change)?;
        }
        super::familiars::detach_ground(&tx, &transfer.log)?;
        for (id, _) in characters {
            super::familiars::prune(&tx, i64_from_u64(id.0, "transfer character")?)?;
        }
        insert_log(&tx, &transfer.log)?;
        tx.commit().map_err(map_sqlite_err)
    }

    pub(super) fn write_item_log(&self, entries: &[ItemLogEntry]) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        super::familiars::expire_ground(&tx, entries)?;
        insert_log(&tx, entries)?;
        tx.commit().map_err(map_sqlite_err)
    }

    /// One bounded batch of ISV-110's retention: the oldest rows first, through the time index,
    /// at most `limit` of them in one short transaction.
    pub(super) fn prune_log(&self, before: i64, limit: u32) -> Result<u64, StorageError> {
        let deleted = self
            .lock_conn()?
            .execute(
                "DELETE FROM item_log WHERE id IN (
                     SELECT id FROM item_log WHERE time < ?1 ORDER BY time LIMIT ?2
                 )",
                params![before, limit],
            )
            .map_err(map_sqlite_err)?;
        Ok(u64::try_from(deleted).unwrap_or(u64::MAX))
    }
}

fn storage_holdings(conn: &Connection, owner: StorageOwner, area: u8) -> Result<ItemHoldings, StorageError> {
    let (kind, world, id) = storage_key(owner)?;
    let (money, revision): (i64, i64) = conn
        .query_row(
            "SELECT money, revision FROM storage_money WHERE owner_kind = ?1 AND world = ?2 AND owner = ?3",
            params![kind, world, id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_sqlite_err)?
        .unwrap_or_default();
    let mut query = conn
        .prepare(
            "SELECT \"index\", serial, item, count, durability, state, expires, props FROM storage
             WHERE owner_kind = ?1 AND world = ?2 AND owner = ?3 ORDER BY \"index\" LIMIT 1025",
        )
        .map_err(map_sqlite_err)?;
    let rows = query
        .query_map(params![kind, world, id], |row| read_slot(row, area))
        .map_err(map_sqlite_err)?;
    let slots = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_sqlite_err)?;
    validate_slots(&slots)?;
    Ok(ItemHoldings {
        slots,
        money: u64_from_i64(money, "storage money")?,
        revision: u64_from_i64(revision, "storage revision")?,
    })
}

pub(super) fn write_storage(
    conn: &Connection,
    owner: StorageOwner,
    holdings: &ItemHoldings,
) -> Result<(), StorageError> {
    let (kind, world, id) = storage_key(owner)?;
    validate_slots(&holdings.slots)?;
    let revision: i64 = conn
        .query_row(
            "SELECT revision FROM storage_money WHERE owner_kind = ?1 AND world = ?2 AND owner = ?3",
            params![kind, world, id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?
        .unwrap_or_default();
    if revision != i64_from_u64(holdings.revision, "storage revision")? {
        return Err(StorageError::non_retryable("stale storage revision"));
    }
    conn.execute(
        "INSERT INTO storage_money (owner_kind, world, owner, money, revision) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (owner_kind, world, owner) DO UPDATE SET money = excluded.money, revision = excluded.revision",
        params![kind, world, id, validate_money(holdings.money)?, revision.checked_add(1).ok_or_else(|| StorageError::non_retryable("storage revision exhausted"))?],
    ).map_err(map_sqlite_err)?;
    conn.execute(
        "DELETE FROM storage WHERE owner_kind = ?1 AND world = ?2 AND owner = ?3",
        params![kind, world, id],
    )
    .map_err(map_sqlite_err)?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO storage (owner_kind, world, owner, \"index\", serial, item, count, durability, state, expires, props)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    ).map_err(map_sqlite_err)?;
    for InventorySlot { place, item } in &holdings.slots {
        let props = serde_json::to_vec(&item.props)
            .map_err(|error| StorageError::non_retryable(error.to_string()))?;
        insert
            .execute(params![
                kind,
                world,
                id,
                place.index,
                item.serial as i64,
                item.item,
                item.count,
                item.durability,
                item.state,
                item.expires.map(|value| value as i64),
                props,
            ])
            .map_err(map_sqlite_err)?;
    }
    Ok(())
}

// Keep a character's places and its scalar state on the same read snapshot.
pub(super) fn attach_inventory(
    conn: &Connection,
    character: &mut crate::Character,
) -> Result<(), StorageError> {
    let id = i64_from_u64(character.id.0, "character")?;
    character.state.inventory = read_inventory(conn, id)?.into();
    let mut query = conn.prepare_cached(
        "SELECT i.serial FROM inventory i INNER JOIN storage s ON i.serial = s.serial WHERE i.character = ?1",
    ).map_err(map_sqlite_err)?;
    character.storage_serial_conflicts = query
        .query_map([id], |row| Ok(row.get::<_, i64>(0)? as u64))
        .map_err(map_sqlite_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(map_sqlite_err)?;
    Ok(())
}
