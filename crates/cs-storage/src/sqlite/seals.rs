use crate::seals::{Action, Change, Inconsistency, Listing, Request, Response};
use crate::{ItemLogEntry, ItemLogKind, ItemParty};

use super::*;

const LOCATIONS: &str = "
    SELECT serial, printf('inventory:%lld/%d/%d', character, area, \"index\") AS location FROM inventory
    UNION ALL
    SELECT serial, printf('storage:%d/%d/%lld/%d', owner_kind, world, owner, \"index\") FROM storage
    UNION ALL
    SELECT serial, printf('mail:%lld', id) FROM letters WHERE serial IS NOT NULL
";

pub(super) fn operation(
    conn: &mut Connection,
    request: &Request,
    now: i64,
) -> Result<Response, StorageError> {
    match *request {
        Request::BySerial(serial) => conn
            .query_row(
                "SELECT c.id FROM sealed_items s JOIN characters c ON c.id = s.character
             WHERE s.serial = ? AND c.sealed_in = s.serial",
                [serial as i64],
                |row| row.get::<_, i64>(0).map(|id| CharId(id.cast_unsigned())),
            )
            .optional()
            .map(Response::Character)
            .map_err(map_sqlite_err),
        Request::List(world, after, limit) => {
            let mut stmt = conn.prepare(&format!(
                "SELECT c.id, c.sealed_in, c.name, c.world, c.nation, c.race, c.class, c.level,
                        c.experience, (SELECT location FROM ({LOCATIONS}) i WHERE i.serial = c.sealed_in LIMIT 1)
                 FROM characters c WHERE c.sealed_in IS NOT NULL AND c.id > ?1
                 AND (?2 IS NULL OR c.world = ?2) ORDER BY c.id LIMIT ?3",
            )).map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(
                    params![i64_from_u64(after.0, "character")?, world, limit],
                    |row| {
                        Ok(Listing {
                            character: CharId(row.get::<_, i64>(0)?.cast_unsigned()),
                            serial: row.get::<_, i64>(1)? as u64,
                            name: row.get(2)?,
                            world: row.get(3)?,
                            nation: row.get(4)?,
                            race: row.get(5)?,
                            class: row.get(6)?,
                            level: row.get(7)?,
                            experience: row.get::<_, i64>(8)?.cast_unsigned(),
                            location: row.get(9)?,
                        })
                    },
                )
                .map_err(map_sqlite_err)?;
            rows.collect::<Result<_, _>>()
                .map(Response::List)
                .map_err(map_sqlite_err)
        }
        Request::Restore {
            character,
            account,
            world,
            slot,
            one_nation,
        } => {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let id = i64_from_u64(character.0, "character")?;
            let (serial, name, zone): (i64, String, u16) = tx.query_row(
                "SELECT sealed_in, name, zone FROM characters WHERE id = ? AND world = ? AND sealed_in IS NOT NULL",
                params![id, world],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional().map_err(map_sqlite_err)?.ok_or(StorageError::CharacterNotFound)?;
            let exists: bool = tx
                .query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM ({LOCATIONS}) i WHERE i.serial = ?)"),
                    [serial],
                    |row| row.get(0),
                )
                .map_err(map_sqlite_err)?;
            if exists {
                return Err(StorageError::non_retryable("sealed item still exists"));
            }
            release(
                &tx,
                id,
                serial,
                i64_from_u64(account.0, "account")?,
                world,
                slot,
                one_nation,
            )?;
            super::inventory::insert_log(
                &tx,
                &[ItemLogEntry {
                    time: now,
                    kind: ItemLogKind::Unseal,
                    item: None,
                    related_serial: Some(serial as u64),
                    from: None,
                    to: Some(ItemParty::Character { id: character, name }),
                    zone,
                    money: 0,
                }],
            )?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(Response::Restored(serial.cast_unsigned()))
        }
        Request::Check => consistency(conn).map(Response::Consistency),
    }
}

fn consistency(conn: &Connection) -> Result<Vec<Inconsistency>, StorageError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT 0, c.id, c.sealed_in FROM characters c WHERE c.sealed_in IS NOT NULL AND
           NOT EXISTS(SELECT 1 FROM ({LOCATIONS}) i WHERE i.serial = c.sealed_in)
         UNION ALL
         SELECT 1, s.character, s.serial FROM sealed_items s JOIN characters c ON c.id = s.character
           WHERE c.sealed_in IS NOT s.serial
         UNION
         SELECT 1, c.id, c.sealed_in FROM characters c WHERE c.sealed_in IS NOT NULL
           AND EXISTS(SELECT 1 FROM ({LOCATIONS}) i WHERE i.serial = c.sealed_in)
           AND NOT EXISTS(SELECT 1 FROM sealed_items s WHERE s.serial = c.sealed_in AND s.character = c.id)
         ORDER BY 1, 2",
        ))
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map([], |row| {
            let character = CharId(row.get::<_, i64>(1)?.cast_unsigned());
            let serial = row.get::<_, i64>(2)? as u64;
            Ok(if row.get::<_, bool>(0)? {
                Inconsistency::UnlinkedItem { character, serial }
            } else {
                Inconsistency::MissingItem { character, serial }
            })
        })
        .map_err(map_sqlite_err)?;
    rows.collect::<Result<_, _>>().map_err(map_sqlite_err)
}

pub(super) fn apply(tx: &Transaction<'_>, change: &Change, now: i64) -> Result<(), StorageError> {
    let id = i64_from_u64(change.character.0, "character")?;
    let account = i64_from_u64(change.account.0, "account")?;
    let serial = change.serial as i64;
    match &change.action {
        Action::Seal {
            name,
            enrolment,
            departure,
        } => {
            let changed = tx
                .execute(
                    "UPDATE characters SET account_id = NULL, slot = NULL, sealed_in = ?
                 WHERE id = ? AND world = ? AND account_id = ? AND slot IS NOT NULL AND name = ?
                   AND deleted_at IS NULL AND sealed_in IS NULL",
                    params![serial, id, change.world, account, name],
                )
                .map_err(map_sqlite_err)?;
            if changed != 1 {
                return Err(StorageError::CharacterNotFound);
            }
            leave_clan(tx, change.character, departure.as_deref(), now)?;
            if let Some(secret) = enrolment {
                if secret.account != change.account {
                    return Err(StorageError::non_retryable("invalid seal secret owner"));
                }
                let inserted = tx
                    .execute(
                        "INSERT OR IGNORE INTO service_secrets (account, service_key, hash) VALUES (?, ?, ?)",
                        params![account, secret.key, secret.hash.as_phc()],
                    )
                    .map_err(map_sqlite_err)?;
                if inserted == 0 {
                    return Err(StorageError::ServiceSecretExists);
                }
            }
            tx.execute(
                "INSERT INTO sealed_items (serial, character) VALUES (?, ?)",
                params![serial, id],
            )
            .map_err(map_sqlite_err)?;
        }
        Action::Release { slot, one_nation } => {
            let linked: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sealed_items WHERE serial = ? AND character = ?)",
                    params![serial, id],
                    |row| row.get(0),
                )
                .map_err(map_sqlite_err)?;
            if !linked {
                return Err(StorageError::CharacterNotFound);
            }
            release(tx, id, serial, account, change.world, *slot, *one_nation)?;
        }
    }
    Ok(())
}

/// Takes a character being sealed out of its clan, in the seal's transaction (CSS-157, IXS-045).
///
/// A planned departure must match the stored membership and remove the character; a chief's plan
/// must hand the chief duty to another member or disband the clan, so no committed state has a
/// sealed chief. Without a plan, a plain member's row is removed; a chief is refused.
fn leave_clan(
    tx: &Transaction<'_>,
    character: CharId,
    departure: Option<&crate::clans::Change>,
    now: i64,
) -> Result<(), StorageError> {
    let id = i64_from_u64(character.0, "character")?;
    let clan = tx
        .query_row(
            "SELECT c.id, c.chief, c.name FROM clan_members m JOIN clans c ON c.id = m.clan
             WHERE m.character = ?",
            [id],
            |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(map_sqlite_err)?;
    match (clan, departure) {
        (None, None) => Ok(()),
        (Some((clan, _, _)), Some(change))
            if clan == change.clan.id
                && change.remove.contains(&character)
                && (change.disband.is_some() || change.clan.chief != character) =>
        {
            super::clans::write_change(tx, change).map(drop)
        }
        (_, Some(_)) => Err(StorageError::non_retryable(
            "clan membership changed before the seal",
        )),
        (Some((_, chief, _)), None) if chief == id => Err(StorageError::non_retryable(
            "a clan chief is sealed only with a planned departure",
        )),
        (Some((_, _, name)), None) => {
            tx.execute("DELETE FROM clan_members WHERE character = ?", [id])
                .map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO social_pending (character, kind, clan_name, time) VALUES (?, 'clan_removed', ?, ?)",
                params![id, name, now],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        }
    }
}

fn release(
    tx: &Transaction<'_>,
    id: i64,
    serial: i64,
    account: i64,
    world: WorldId,
    slot: u8,
    one_nation: bool,
) -> Result<(), StorageError> {
    let nation: u8 = tx
        .query_row(
            "SELECT nation FROM characters WHERE id = ? AND world = ? AND sealed_in = ?",
            params![id, world, serial],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?
        .ok_or(StorageError::CharacterNotFound)?;
    let occupied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM characters WHERE account_id = ? AND world = ? AND slot = ? AND deleted_at IS NULL)",
        params![account, world, slot], |row| row.get(0),
    ).map_err(map_sqlite_err)?;
    if occupied {
        return Err(StorageError::SlotOccupied { slot });
    }
    if one_nation {
        let other_nation: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM characters WHERE account_id = ? AND world = ? AND slot IS NOT NULL
             AND deleted_at IS NULL AND nation <> ?)",
            params![account, world, nation], |row| row.get(0),
        ).map_err(map_sqlite_err)?;
        if other_nation {
            return Err(StorageError::SealNation);
        }
    }
    tx.execute(
        "UPDATE characters SET account_id = ?, slot = ?, sealed_in = NULL WHERE id = ?",
        params![account, slot, id],
    )
    .map_err(map_sqlite_err)?;
    tx.execute(
        "DELETE FROM sealed_items WHERE serial = ? AND character = ?",
        params![serial, id],
    )
    .map_err(map_sqlite_err)?;
    Ok(())
}
