//! Bounded read-only queries against the persisted item log.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cs_storage::CharId;
use rusqlite::{Connection, OpenFlags, Row};
use tokio::sync::Semaphore;

pub(crate) struct ItemLogReader {
    database: PathBuf,
    readers: Arc<Semaphore>,
}

pub(super) enum Search {
    Character(CharId),
    Serial(u64),
}

impl ItemLogReader {
    pub(crate) fn new(database: PathBuf) -> Self {
        Self {
            database,
            readers: Arc::new(Semaphore::new(4)),
        }
    }

    pub(super) async fn read(&self, search: Search, limit: u16) -> Result<Vec<String>, &'static str> {
        let permit = self
            .readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| "item log is busy")?;
        let path = self.database.clone();
        let rows = tokio::task::spawn_blocking(move || {
            // A panic fails this query only, handled (ENG-049).
            let _handled = cs_platform::crash::PanicsHandled::enter();
            let _permit = permit;
            read_rows(&path, search, limit.min(200))
        })
        .await;
        match rows {
            Ok(Ok(rows)) => Ok(rows),
            error => {
                tracing::warn!(?error, "item log query failed");
                Err("could not read item log")
            }
        }
    }
}

fn read_rows(path: &Path, search: Search, limit: u16) -> rusqlite::Result<Vec<String>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (condition, value) = match search {
        Search::Character(id) => (
            "id IN (
                SELECT id FROM (
                    SELECT id FROM item_log WHERE from_character = ?1 ORDER BY id DESC LIMIT ?2
                )
                UNION
                SELECT id FROM (
                    SELECT id FROM item_log WHERE to_character = ?1 ORDER BY id DESC LIMIT ?2
                )
            )",
            id.0.cast_signed(),
        ),
        Search::Serial(serial) => ("serial = ?1", serial.cast_signed()),
    };
    let sql = format!(
        "SELECT time, kind, serial, item, count, durability, state,
                COALESCE(from_name, from_context, '-'), COALESCE(to_name, to_context, '-'), zone, money
         FROM item_log WHERE {condition} ORDER BY id DESC LIMIT ?2"
    );
    let mut statement = db.prepare(&sql)?;
    statement.query_map((value, limit), format_row)?.collect()
}

fn format_row(row: &Row<'_>) -> rusqlite::Result<String> {
    let time: i64 = row.get(0)?;
    let kind: String = row.get(1)?;
    let serial = row.get::<_, Option<i64>>(2)?.map(i64::cast_unsigned);
    let item: Option<u32> = row.get(3)?;
    let count: Option<u32> = row.get(4)?;
    let durability: Option<u32> = row.get(5)?;
    let state: Option<u8> = row.get(6)?;
    let from: String = row.get(7)?;
    let to: String = row.get(8)?;
    let zone: u16 = row.get(9)?;
    let money: i64 = row.get(10)?;
    let details = match (item, serial, count, durability, state) {
        (Some(item), Some(serial), Some(count), Some(durability), Some(state)) => {
            format!(" item {item} x{count} serial {serial} durability {durability} state {state}")
        }
        _ => String::new(),
    };
    Ok(format!(
        "{time} {kind}{details} {from} -> {to} zone {zone} money {money}"
    ))
}
