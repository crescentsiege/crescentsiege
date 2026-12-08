//! The append-only history for character and clan renames (CSS-142, CSS-155).

use crate::world::{NameChangeRecord, NameSource, NameSubject};

use super::*;

fn subject_key(subject: NameSubject) -> Result<(&'static str, i64), StorageError> {
    Ok(match subject {
        NameSubject::Character(id) => ("character", i64_from_u64(id.0, "character")?),
        NameSubject::Clan(id) => ("clan", i64::from(id)),
    })
}

pub(super) fn record(
    tx: &Transaction<'_>,
    world: WorldId,
    subject: NameSubject,
    old_name: &str,
    new_name: &str,
    time: i64,
    source: NameSource,
) -> Result<(), StorageError> {
    let (kind, id) = subject_key(subject)?;
    let (kind_source, actor, serial) = match source {
        NameSource::Item { actor, serial } => ("item", Some(actor), Some(serial as i64)),
        NameSource::Gm(actor) => ("gm", Some(actor), None),
        NameSource::Service(actor) => ("service", Some(actor), None),
        NameSource::Administrator => ("administrator", None, None),
    };
    let actor = actor
        .map(|id| i64_from_u64(id.0, "name change actor"))
        .transpose()?;
    tx.execute(
        "INSERT INTO name_changes (world, kind, subject_id, old_name, new_name, time, source, actor, item_serial)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![world, kind, id, old_name, new_name, time, kind_source, actor, serial],
    ).map_err(map_sqlite_err)?;
    Ok(())
}

pub(super) fn history(
    conn: &Connection,
    world: WorldId,
    subject: NameSubject,
    limit: u16,
) -> Result<Vec<NameChangeRecord>, StorageError> {
    let (kind, id) = subject_key(subject)?;
    let mut statement = conn
        .prepare(
            "SELECT old_name, new_name, time, source, actor, item_serial FROM name_changes
         WHERE world = ? AND kind = ? AND subject_id = ? ORDER BY id DESC LIMIT ?",
        )
        .map_err(map_sqlite_err)?;
    let rows = statement
        .query_map(params![world, kind, id, limit.min(200)], |row| {
            let source: String = row.get(3)?;
            let actor: Option<i64> = row.get(4)?;
            let source = match (source.as_str(), actor.map(|id| CharId(id as u64))) {
                ("item", Some(actor)) => NameSource::Item {
                    actor,
                    serial: row.get::<_, i64>(5)? as u64,
                },
                ("gm", Some(actor)) => NameSource::Gm(actor),
                ("service", Some(actor)) => NameSource::Service(actor),
                ("administrator", None) => NameSource::Administrator,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok(NameChangeRecord {
                old_name: row.get(0)?,
                new_name: row.get(1)?,
                time: row.get(2)?,
                source,
            })
        })
        .map_err(map_sqlite_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(map_sqlite_err)
}
