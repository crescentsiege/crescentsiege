use rusqlite::{Connection, Row, TransactionBehavior, params};

use crate::{CharId, FamiliarRecord, FamiliarWrite, InventorySlot, StorageError};

use super::{SqliteStorage, i64_from_u64, inventory, map_sqlite_err};

const COLUMNS: &str = "serial, kind, name, name_key, level, experience, satiety, hp, mp, stance, holder, created_at, died_at, summon_at_login, EXISTS(SELECT 1 FROM familiar_items WHERE familiar_items.serial = familiars.serial)";

fn record(row: &Row<'_>) -> rusqlite::Result<FamiliarRecord> {
    Ok(FamiliarRecord {
        serial: row.get::<_, i64>(0)? as u64,
        kind: row.get(1)?,
        name: row.get(2)?,
        name_key: row.get(3)?,
        level: row.get(4)?,
        experience: row.get::<_, i64>(5)? as u64,
        satiety: row.get(6)?,
        hp: row.get(7)?,
        mp: row.get(8)?,
        stance: row.get(9)?,
        holder: row
            .get::<_, Option<i64>>(10)?
            .and_then(|id| u64::try_from(id).ok())
            .map(CharId),
        created_at: row.get(11)?,
        died_at: row.get(12)?,
        summon_at_login: row.get(13)?,
        has_contents: row.get(14)?,
    })
}

pub(super) fn write(conn: &Connection, change: &FamiliarWrite) -> Result<(), StorageError> {
    let r = &change.record;
    let holder = r
        .holder
        .map(|id| i64_from_u64(id.0, "familiar holder"))
        .transpose()?;
    if change.unique_name
        && conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM familiars WHERE name_key = ? AND serial <> ?)",
                params![r.name_key, r.serial as i64],
                |row| row.get::<_, bool>(0),
            )
            .map_err(map_sqlite_err)?
    {
        return Err(StorageError::FamiliarNameExists);
    }
    let updated = conn.execute(
        "INSERT INTO familiars (serial, kind, name, name_key, level, experience, satiety, hp, mp, stance, holder,
                                created_at, died_at, summon_at_login)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14
         WHERE EXISTS(SELECT 1 FROM inventory WHERE serial = ?1 AND character = ?11)
         ON CONFLICT(serial) DO UPDATE SET
             kind = excluded.kind, name = excluded.name, name_key = excluded.name_key,
             level = excluded.level, experience = excluded.experience, satiety = excluded.satiety,
             hp = excluded.hp, mp = excluded.mp, stance = excluded.stance,
             died_at = excluded.died_at, summon_at_login = excluded.summon_at_login
         WHERE familiars.holder = excluded.holder",
        params![
            r.serial as i64, r.kind, r.name, r.name_key, r.level, r.experience as i64,
            r.satiety, r.hp, r.mp, r.stance, holder, r.created_at, r.died_at, r.summon_at_login,
        ],
    ).map_err(map_sqlite_err)?;
    if updated != 1 {
        return Err(StorageError::non_retryable("familiar item holder changed"));
    }
    if let Some(places) = &change.places {
        inventory::validate_slots(places)?;
        conn.execute("DELETE FROM familiar_items WHERE serial = ?", [r.serial as i64])
            .map_err(map_sqlite_err)?;
        let mut statement = conn.prepare_cached(
            "INSERT INTO familiar_items (serial, \"index\", item_serial, item, count, durability, state, expires, props)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        ).map_err(map_sqlite_err)?;
        for InventorySlot { place, item } in places {
            let props = super::serialize_json(&item.props, "familiar item properties")?;
            statement
                .execute(params![
                    r.serial as i64,
                    place.index,
                    item.serial as i64,
                    item.item,
                    item.count,
                    item.durability,
                    item.state,
                    item.expires.map(|value| value as i64),
                    props.into_bytes(),
                ])
                .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

/// Run after a complete inventory replacement, when the other endpoints of the
/// transfer are already written. Account storage retains the most recent holder.
pub(super) fn prune(conn: &Connection, holder: i64) -> Result<(), StorageError> {
    conn.execute(
        "DELETE FROM familiars WHERE holder = ?1
         AND NOT EXISTS (SELECT 1 FROM inventory WHERE inventory.serial = familiars.serial)
         AND NOT EXISTS (SELECT 1 FROM storage WHERE storage.serial = familiars.serial)
         AND NOT EXISTS (SELECT 1 FROM letters WHERE letters.serial = familiars.serial)
         AND NOT EXISTS (SELECT 1 FROM arena_escrow WHERE arena_escrow.serial = familiars.serial)
         AND NOT EXISTS (SELECT 1 FROM familiar_items WHERE item_serial = familiars.serial)",
        [holder],
    )
    .map_err(map_sqlite_err)?;
    Ok(())
}

pub(super) fn detach_ground(conn: &Connection, entries: &[crate::ItemLogEntry]) -> Result<(), StorageError> {
    for entry in entries {
        if entry.kind == crate::ItemLogKind::Drop
            && matches!(entry.to, Some(crate::ItemParty::Bundle(_)))
            && let Some(item) = &entry.item
        {
            conn.execute(
                "UPDATE familiars SET holder = NULL WHERE serial = ?1",
                [item.serial as i64],
            )
            .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

pub(super) fn expire_ground(conn: &Connection, entries: &[crate::ItemLogEntry]) -> Result<(), StorageError> {
    for entry in entries {
        if entry.kind == crate::ItemLogKind::Expire
            && matches!(entry.from, Some(crate::ItemParty::Bundle(_)))
            && let Some(item) = &entry.item
        {
            conn.execute(
                "DELETE FROM familiars WHERE serial = ?1 AND holder IS NULL",
                [item.serial as i64],
            )
            .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

impl SqliteStorage {
    /// Remove records of ephemeral ground items from the previous server process.
    pub fn discard_ground_familiars(&self) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM familiars WHERE holder IS NULL", [])
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    pub(super) fn read_familiar_serials(&self, serials: &[u64]) -> Result<Vec<FamiliarRecord>, StorageError> {
        use rusqlite::OptionalExtension;

        let conn = self.lock_conn()?;
        let mut statement = conn
            .prepare_cached(&format!("SELECT {COLUMNS} FROM familiars WHERE serial = ?"))
            .map_err(map_sqlite_err)?;
        let mut records = Vec::new();
        for serial in serials {
            if let Some(record) = statement
                .query_row([*serial as i64], record)
                .optional()
                .map_err(map_sqlite_err)?
            {
                records.push(record);
            }
        }
        Ok(records)
    }

    pub(super) fn read_familiars(&self, holder: CharId) -> Result<Vec<FamiliarRecord>, StorageError> {
        let conn = self.lock_conn()?;
        let mut statement = conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM familiars WHERE holder = ? ORDER BY serial"
            ))
            .map_err(map_sqlite_err)?;
        statement
            .query_map([i64_from_u64(holder.0, "familiar holder")?], record)
            .map_err(map_sqlite_err)?
            .collect::<Result<_, _>>()
            .map_err(map_sqlite_err)
    }

    pub(super) fn read_familiar_places(
        &self,
        serial: u64,
        area: u8,
    ) -> Result<Vec<InventorySlot>, StorageError> {
        let conn = self.lock_conn()?;
        let mut statement = conn
            .prepare_cached(
                "SELECT \"index\", item_serial, item, count, durability, state, expires, props
             FROM familiar_items WHERE serial = ? ORDER BY \"index\"",
            )
            .map_err(map_sqlite_err)?;
        statement
            .query_map([serial as i64], |row| inventory::read_slot(row, area))
            .map_err(map_sqlite_err)?
            .collect::<Result<_, _>>()
            .map_err(map_sqlite_err)
    }

    pub(super) fn save_familiar(&self, change: &FamiliarWrite) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        write(&tx, change)?;
        tx.commit().map_err(map_sqlite_err)
    }
}
