//! Bounded read-only queries against the persisted item log (ISV-110): the GM `itemlog`
//! command (GM-002, GM-010) and the operator's `cs-server character history` (GM-012).
//!
//! A character's rows are read through the per-character time indexes (`item_log_from_time`,
//! `item_log_to_time`), so neither query ever scans the table, whatever its size.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cs_storage::CharId;
use rusqlite::{Connection, OpenFlags, Row, ToSql};
use serde::{Deserialize, Serialize};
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

    /// The last `limit` rows (at most 200) of `search`, newest first, from `since` (UTC seconds)
    /// when given.
    pub(super) async fn read(
        &self,
        search: Search,
        limit: u16,
        since: Option<i64>,
    ) -> Result<Vec<String>, &'static str> {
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
            read_rows(&path, search, limit.min(200), since.unwrap_or(i64::MIN))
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

/// The GM `itemlog` query for a character: `?1` the character, `?2` the row count, `?3` the
/// earliest time.
const CHARACTER_ROWS: &str = "id IN (
    SELECT id FROM (
        SELECT id FROM item_log WHERE from_character = ?1 AND time >= ?3
        ORDER BY time DESC, id DESC LIMIT ?2
    )
    UNION
    SELECT id FROM (
        SELECT id FROM item_log WHERE to_character = ?1 AND time >= ?3
        ORDER BY time DESC, id DESC LIMIT ?2
    )
)";

/// The GM `itemlog` query for a serial, with the same parameters.
const SERIAL_ROWS: &str = "serial = ?1 AND time >= ?3";

fn read_sql(condition: &str) -> String {
    format!(
        "SELECT time, kind, serial, item, count, durability, state,
                COALESCE(from_name, from_context, '-'), COALESCE(to_name, to_context, '-'), zone, money
         FROM item_log WHERE {condition} ORDER BY time DESC, id DESC LIMIT ?2"
    )
}

fn read_rows(path: &Path, search: Search, limit: u16, since: i64) -> rusqlite::Result<Vec<String>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (condition, value) = match search {
        Search::Character(id) => (CHARACTER_ROWS, id.0.cast_signed()),
        Search::Serial(serial) => (SERIAL_ROWS, serial.cast_signed()),
    };
    let mut statement = db.prepare(&read_sql(condition))?;
    statement.query_map((value, limit, since), format_row)?.collect()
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

/// Most rows `cs-server character history` prints; a longer history says it was cut and is read
/// in parts with `--since` and `--until`.
pub(crate) const HISTORY_MAX_ROWS: u32 = 10_000;

/// Most `--kind` values one history takes.
pub(crate) const HISTORY_MAX_KINDS: usize = 32;

/// What `cs-server character history` reads (GM-012).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HistoryFilter {
    /// Earliest time, UTC seconds, included.
    pub(crate) since: Option<i64>,
    /// Latest time, UTC seconds, included.
    pub(crate) until: Option<i64>,
    /// ISV-110 kinds to keep; all when empty.
    pub(crate) kinds: Vec<String>,
}

/// One side of a row: a character (id and name), or the NPC template, bundle or service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HistoryParty {
    pub(crate) character: Option<u64>,
    pub(crate) name: Option<String>,
    pub(crate) context: Option<String>,
}

impl std::fmt::Display for HistoryParty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.name, self.character, &self.context) {
            (Some(name), Some(id), _) => write!(f, "{name}#{id}"),
            (Some(name), None, _) => f.write_str(name),
            (None, Some(id), _) => write!(f, "#{id}"),
            (None, None, Some(context)) => f.write_str(context),
            (None, None, None) => f.write_str("-"),
        }
    }
}

/// One `item_log` row (ISV-110) as the history prints it: an item row (item, count, serial,
/// durability, state) or a money row (money only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HistoryRow {
    pub(crate) time: i64,
    pub(crate) kind: String,
    pub(crate) serial: Option<u64>,
    pub(crate) related_serial: Option<u64>,
    pub(crate) item: Option<u32>,
    pub(crate) count: Option<u32>,
    pub(crate) durability: Option<u32>,
    pub(crate) state: Option<u8>,
    pub(crate) from: HistoryParty,
    pub(crate) to: HistoryParty,
    pub(crate) zone: u16,
    pub(crate) money: i64,
}

impl HistoryRow {
    /// The row as one text line: `<time> <kind> [item <item> x<count> serial <serial>
    /// durability <d> state <s>] <from> -> <to> zone <zone> money <money>`.
    pub(crate) fn line(&self) -> String {
        let mut text = format!("{} {}", crate::admin::format_unix_utc(self.time), self.kind);
        if let (Some(item), Some(count)) = (self.item, self.count) {
            text.push_str(&format!(" item {item} x{count}"));
            if let Some(serial) = self.serial {
                text.push_str(&format!(" serial {serial}"));
            }
            if let (Some(durability), Some(state)) = (self.durability, self.state) {
                text.push_str(&format!(" durability {durability} state {state}"));
            }
        }
        if let Some(related) = self.related_serial {
            text.push_str(&format!(" related {related}"));
        }
        text.push_str(&format!(
            " {} -> {} zone {} money {}",
            self.from, self.to, self.zone, self.money
        ));
        text
    }
}

/// Whether `kind` reads as an ISV-110 kind (lowercase letters and underscores).
pub(crate) fn valid_kind(kind: &str) -> bool {
    (1..=32).contains(&kind.len()) && kind.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_')
}

/// The history query: `?1` the character, `?2` and `?3` the time range, `?4` the row count,
/// then one parameter per kind.
pub(crate) fn history_sql(kinds: usize) -> String {
    let kinds = if kinds == 0 {
        String::new()
    } else {
        let marks = (0..kinds)
            .map(|i| format!("?{}", i + 5))
            .collect::<Vec<_>>()
            .join(", ");
        format!(" AND kind IN ({marks})")
    };
    format!(
        "SELECT time, kind, serial, related_serial, item, count, durability, state,
                from_character, from_name, from_context, to_character, to_name, to_context, zone, money
         FROM item_log WHERE id IN (
             SELECT id FROM item_log WHERE from_character = ?1 AND time BETWEEN ?2 AND ?3
             UNION
             SELECT id FROM item_log WHERE to_character = ?1 AND time BETWEEN ?2 AND ?3
         ){kinds}
         ORDER BY time, id LIMIT ?4"
    )
}

/// `character`'s item and money rows (ISV-110) that `filter` keeps, oldest first, at most
/// [`HISTORY_MAX_ROWS`]; true when there were more.
pub(crate) fn history(
    path: &Path,
    character: CharId,
    filter: &HistoryFilter,
) -> rusqlite::Result<(Vec<HistoryRow>, bool)> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    history_from(&db, character, filter)
}

fn history_from(
    db: &Connection,
    character: CharId,
    filter: &HistoryFilter,
) -> rusqlite::Result<(Vec<HistoryRow>, bool)> {
    let mut statement = db.prepare(&history_sql(filter.kinds.len()))?;
    let id = character.0.cast_signed();
    let since = filter.since.unwrap_or(i64::MIN);
    let until = filter.until.unwrap_or(i64::MAX);
    let limit = i64::from(HISTORY_MAX_ROWS) + 1;
    let mut params: Vec<&dyn ToSql> = vec![&id, &since, &until, &limit];
    params.extend(filter.kinds.iter().map(|kind| kind as &dyn ToSql));
    let mut rows: Vec<HistoryRow> = statement
        .query_map(params.as_slice(), |row| {
            let unsigned = |at| {
                row.get::<_, Option<i64>>(at)
                    .map(|value| value.map(i64::cast_unsigned))
            };
            Ok(HistoryRow {
                time: row.get(0)?,
                kind: row.get(1)?,
                serial: unsigned(2)?,
                related_serial: unsigned(3)?,
                item: row.get(4)?,
                count: row.get(5)?,
                durability: row.get(6)?,
                state: row.get(7)?,
                from: HistoryParty {
                    character: unsigned(8)?,
                    name: row.get(9)?,
                    context: row.get(10)?,
                },
                to: HistoryParty {
                    character: unsigned(11)?,
                    name: row.get(12)?,
                    context: row.get(13)?,
                },
                zone: row.get(14)?,
                money: row.get(15)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let more = rows.len() > HISTORY_MAX_ROWS as usize;
    rows.truncate(HISTORY_MAX_ROWS as usize);
    Ok((rows, more))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_storage::{ManualClock, SqliteStorage, StorageConfig};

    /// A migrated database file with `rows` item log rows spread over 500 characters and a
    /// day, analysed as a long-running realm's would be.
    fn large_log(rows: i64) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("realm.sqlite");
        let clock = Arc::new(ManualClock::new(1_000));
        drop(SqliteStorage::open(&path, StorageConfig::default(), clock).unwrap());
        let mut db = Connection::open(&path).unwrap();
        let tx = db.transaction().unwrap();
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO item_log (time, kind, serial, item, count, durability, state,
                         from_character, from_name, to_character, to_name, to_context, zone, money)
                     VALUES (?1, ?2, ?3, 7, 1, 10, 0, ?4, 'From', ?5, 'To', NULL, 1, ?6)",
                )
                .unwrap();
            for i in 0..rows {
                let kind = ["buy", "trade_out", "trade_in", "loot_money"][(i % 4) as usize];
                insert
                    .execute(rusqlite::params![
                        1_000 + i * 86_400 / rows,
                        kind,
                        i + 1,
                        i % 500 + 1,
                        (i + 7) % 500 + 1,
                        i % 3
                    ])
                    .unwrap();
            }
        }
        tx.commit().unwrap();
        db.execute_batch("ANALYZE").unwrap();
        (dir, path)
    }

    fn plan(db: &Connection, sql: &str, params: &[&dyn ToSql]) -> Vec<String> {
        let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        statement
            .query_map(params, |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// GM-012, ISV-120 (Q-1700): on a large item log, a character's history (with or without a
    /// time range and kinds) and the GM `itemlog` queries search the per-character time and
    /// serial indexes and never scan the table.
    #[test]
    fn gm_012_history_and_itemlog_queries_search_indexes_and_never_scan_the_log() {
        let (_dir, path) = large_log(20_000);
        let db = Connection::open(&path).unwrap();
        let (id, from, to, limit) = (42_i64, 2_000_i64, 50_000_i64, 100_i64);
        let kind = "trade_in".to_owned();
        let cases: Vec<(String, Vec<&dyn ToSql>)> = vec![
            (history_sql(0), vec![&id, &from, &to, &limit]),
            (history_sql(1), vec![&id, &from, &to, &limit, &kind]),
            (read_sql(CHARACTER_ROWS), vec![&id, &limit, &from]),
            (read_sql(SERIAL_ROWS), vec![&id, &limit, &from]),
        ];
        for (sql, params) in cases {
            let steps = plan(&db, &sql, &params);
            assert!(
                steps.iter().all(|step| !step.starts_with("SCAN item_log")),
                "{sql}\n{steps:#?}"
            );
            assert!(
                steps.iter().any(|step| step.starts_with("SEARCH item_log USING")),
                "{steps:#?}"
            );
        }
        let joined = plan(&db, &history_sql(0), &[&id, &from, &to, &limit]).join("\n");
        assert!(joined.contains("item_log_from_time"), "{joined}");
        assert!(joined.contains("item_log_to_time"), "{joined}");
    }

    /// GM-012: a history prints at most `HISTORY_MAX_ROWS` rows and says when there were more: a
    /// history of exactly that many is whole, one row more is cut.
    #[test]
    fn gm_012_a_history_is_cut_after_its_row_limit_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("realm.sqlite");
        drop(SqliteStorage::open(&path, StorageConfig::default(), Arc::new(ManualClock::new(1))).unwrap());
        let mut db = Connection::open(&path).unwrap();
        let insert = |db: &mut Connection, from: i64, count: i64| {
            let tx = db.transaction().unwrap();
            {
                let mut statement = tx
                    .prepare(
                        "INSERT INTO item_log (time, kind, to_character, to_name, zone, money)
                         VALUES (?1, 'gm', 5, 'Ashen', 1, 1)",
                    )
                    .unwrap();
                for time in from..from + count {
                    statement.execute([time]).unwrap();
                }
            }
            tx.commit().unwrap();
        };
        let limit = i64::from(HISTORY_MAX_ROWS);
        insert(&mut db, 0, limit);
        let (rows, more) = history_from(&db, CharId(5), &HistoryFilter::default()).unwrap();
        assert_eq!((rows.len(), more), (HISTORY_MAX_ROWS as usize, false));
        insert(&mut db, limit, 1);
        let (rows, more) = history_from(&db, CharId(5), &HistoryFilter::default()).unwrap();
        assert_eq!((rows.len(), more), (HISTORY_MAX_ROWS as usize, true));
        // Oldest first: the row past the limit is the one left out.
        assert_eq!(rows.last().map(|row| row.time), Some(limit - 1));
    }

    /// GM-012: the history keeps both sides of a character's rows, oldest first, within the
    /// range and kinds asked, and prints item rows and money rows as ISV-110 records them.
    #[test]
    fn gm_012_history_reads_both_sides_in_range_and_kind_and_prints_item_and_money_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("realm.sqlite");
        drop(SqliteStorage::open(&path, StorageConfig::default(), Arc::new(ManualClock::new(1))).unwrap());
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO item_log (time, kind, serial, item, count, durability, state, from_character,
                 from_name, from_context, to_character, to_name, to_context, zone, money) VALUES
             (100, 'buy', 9, 7, 1, 10, 0, NULL, NULL, 'npc 12', 5, 'Ashen', NULL, 1, 40),
             (200, 'trade_out', 9, 7, 1, 10, 0, 5, 'Ashen', NULL, 6, 'Fern', NULL, 1, 0),
             (200, 'trade_in', 9, 7, 1, 10, 0, 5, 'Ashen', NULL, 6, 'Fern', NULL, 1, 0),
             (300, 'loot_money', NULL, NULL, NULL, NULL, NULL, NULL, NULL, 'bundle 3', 5, 'Ashen', NULL, 2, 75),
             (400, 'sell', 11, 8, 2, 5, 1, 6, 'Fern', NULL, NULL, NULL, 'npc 12', 1, 10);",
        )
        .unwrap();
        let read = |filter: HistoryFilter| history_from(&db, CharId(5), &filter).unwrap();
        let (rows, more) = read(HistoryFilter::default());
        assert!(!more);
        let lines: Vec<String> = rows.iter().map(HistoryRow::line).collect();
        assert_eq!(
            lines,
            [
                "1970-01-01T00:01:40Z buy item 7 x1 serial 9 durability 10 state 0 npc 12 -> Ashen#5 zone 1 money 40",
                "1970-01-01T00:03:20Z trade_out item 7 x1 serial 9 durability 10 state 0 Ashen#5 -> Fern#6 zone 1 money 0",
                "1970-01-01T00:03:20Z trade_in item 7 x1 serial 9 durability 10 state 0 Ashen#5 -> Fern#6 zone 1 money 0",
                "1970-01-01T00:05:00Z loot_money bundle 3 -> Ashen#5 zone 2 money 75",
            ]
        );
        let (rows, _) = read(HistoryFilter {
            since: Some(150),
            until: Some(300),
            kinds: vec!["trade_in".into(), "loot_money".into()],
        });
        assert_eq!(
            rows.iter()
                .map(|row| (row.time, row.kind.as_str()))
                .collect::<Vec<_>>(),
            [(200, "trade_in"), (300, "loot_money")]
        );
        // The JSON form keeps every field and reads back the same.
        let json = serde_json::to_string(&rows).unwrap();
        assert_eq!(serde_json::from_str::<Vec<HistoryRow>>(&json).unwrap(), rows);
        assert!(valid_kind("trade_in") && !valid_kind("Trade") && !valid_kind("") && !valid_kind("a;b"));
    }
}
