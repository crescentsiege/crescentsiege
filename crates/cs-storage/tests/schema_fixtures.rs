#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    clippy::indexing_slicing
)]
//! Released realm databases upgrade in place (ARCH-093, SRV-020, SRV-021).
//!
//! Each `fixtures/schema/*.sql` is a `sqlite3 .dump` of a database written by a released server
//! (see the README there). The test rebuilds each into a fresh file, runs the current migrations
//! as `cs-server migrate` does, opens it again as `cs-server run` does, and checks that every row
//! and every value the release stored is still there, that each column a later migration added
//! is listed in [`ADDED_COLUMNS`] with how its value is derived, and that SQLite finds the file
//! intact. A new release adds its dump; nothing here names a release.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cs_storage::moderation::{self, Action};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{
    LATEST_SCHEMA_VERSION, ManualClock, SqliteStorage, Storage, StorageConfig, StorageOwner, clans,
};
use rusqlite::Connection;
use rusqlite::types::Value;

/// Columns that a migration newer than some fixture adds to a table the fixture already has, with
/// how the migration fills them for existing rows. A column missing here fails the test: whoever
/// adds a column to an existing table decides what the rows written before it hold.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    // GM-010 (Q-1700): who detained a character and when; unknown for older detentions.
    (
        "detentions",
        "since",
        "NULL: detained before the time was recorded",
    ),
    (
        "detentions",
        "author",
        "NULL: detained before the author was recorded",
    ),
    // GM-010, GM-012 (Q-1700): a report closed by a GM or the operator; older reports are open.
    ("reports", "closed", "NULL: open"),
    ("reports", "closed_by", "NULL: open"),
    ("reports", "close_reason", "NULL: open"),
    // CSS-050A (Q-2425): a member's own note; a member stored before notes has none.
    ("clan_members", "note", "'': no note"),
    // CSS-072A (Q-2447): the alliance's notice on its leader's row; an alliance stored before notices has none.
    ("alliances", "notice", "'': no notice"),
];

/// Tables whose rows the release wrote must stay as they were, but that a migration may add
/// rows to: `schema_migrations` gains one row for each migration applied.
const GROWING_TABLES: &[&str] = &["schema_migrations"];

/// Tables a migration newer than some fixture renamed: (old name, new name).
const RENAMED_TABLES: &[(&str, &str)] = &[];

/// Columns a migration newer than some fixture renamed: (table, old name, new name).
const RENAMED_COLUMNS: &[(&str, &str, &str)] = &[];

/// Every schema fixture, in name order.
fn schema_fixtures() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schema");
    let mut found: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
        .collect();
    found.sort();
    assert!(!found.is_empty(), "no schema fixtures in {}", dir.display());
    found
}

/// Rebuilds the database of `dump` at `db`, as `sqlite3 <db> < dump` does.
fn load_dump(dump: &Path, db: &Path) {
    let sql = fs::read_to_string(dump).unwrap();
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(&sql)
        .unwrap_or_else(|error| panic!("{}: {error}", dump.display()));
}

/// Every table's columns and rows, each row as its columns' values in column order.
#[derive(Debug)]
struct Snapshot {
    tables: BTreeMap<String, (Vec<String>, Vec<Vec<Value>>)>,
}

fn snapshot(conn: &Connection) -> Snapshot {
    let mut names = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
        .unwrap();
    let names: Vec<String> = names
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut tables = BTreeMap::new();
    for name in names {
        let mut statement = conn.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
        let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
        let width = columns.len();
        let rows = statement
            .query_map([], |row| (0..width).map(|i| row.get::<_, Value>(i)).collect())
            .unwrap()
            .collect::<Result<Vec<Vec<Value>>, _>>()
            .unwrap();
        tables.insert(name, (columns, rows));
    }
    Snapshot { tables }
}

/// Rows as sortable text, projected onto `columns` of `have`.
fn projected(have: &[String], rows: &[Vec<Value>], columns: &[String]) -> Vec<String> {
    let at: Vec<usize> = columns
        .iter()
        .map(|column| have.iter().position(|c| c == column).unwrap())
        .collect();
    let mut out: Vec<String> = rows
        .iter()
        .map(|row| format!("{:?}", at.iter().map(|&i| &row[i]).collect::<Vec<_>>()))
        .collect();
    out.sort();
    out
}

fn pragma_rows(conn: &Connection, pragma: &str) -> Vec<String> {
    let mut statement = conn.prepare(&format!("PRAGMA {pragma}")).unwrap();
    let width = statement.column_count();
    statement
        .query_map([], |row| {
            Ok((0..width)
                .map(|i| format!("{:?}", row.get::<_, Value>(i).unwrap()))
                .collect::<Vec<_>>()
                .join(" "))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// What the release stored, compared with the upgraded database: every table is still there
/// (or renamed as [`RENAMED_TABLES`] says) with as many rows, every stored value of every
/// column it had is unchanged, and every column added since is in [`ADDED_COLUMNS`].
fn compare(name: &str, before: &Snapshot, after: &Snapshot, applied: usize) -> Vec<String> {
    let mut problems = Vec::new();
    for (table, (old_columns, old_rows)) in &before.tables {
        let new_table = RENAMED_TABLES
            .iter()
            .find(|(old, _)| old == table)
            .map_or(table.as_str(), |(_, new)| *new);
        let Some((new_columns, new_rows)) = after.tables.get(new_table) else {
            problems.push(format!("{name}: table {table} is gone"));
            continue;
        };
        let added = if table == "schema_migrations" { applied } else { 0 };
        if old_rows.len() + added != new_rows.len() {
            problems.push(format!(
                "{name}: {table} had {} rows, now {}",
                old_rows.len(),
                new_rows.len()
            ));
            continue;
        }
        let mapped: Vec<String> = old_columns
            .iter()
            .map(|column| {
                RENAMED_COLUMNS
                    .iter()
                    .find(|(t, old, _)| *t == new_table && old == column)
                    .map_or_else(|| column.clone(), |(_, _, new)| (*new).to_owned())
            })
            .collect();
        if let Some(missing) = mapped.iter().find(|column| !new_columns.contains(column)) {
            problems.push(format!("{name}: column {table}.{missing} is gone"));
            continue;
        }
        let mut kept = projected(new_columns, new_rows, &mapped);
        let lost = projected(old_columns, old_rows, old_columns)
            .into_iter()
            .filter(|row| match kept.iter().position(|have| have == row) {
                Some(at) => {
                    kept.swap_remove(at);
                    false
                }
                None => true,
            })
            .count();
        if lost > 0 || (!kept.is_empty() && !GROWING_TABLES.contains(&table.as_str())) {
            problems.push(format!("{name}: stored values of {table} changed ({lost} rows)"));
        }
        for column in new_columns.iter().filter(|column| !mapped.contains(column)) {
            if !ADDED_COLUMNS
                .iter()
                .any(|(t, c, _)| *t == new_table && c == column)
            {
                problems.push(format!(
                    "{name}: {new_table}.{column} was added to rows the release wrote; \
                     list it in ADDED_COLUMNS with how its value is derived"
                ));
            }
        }
    }
    problems
}

/// The storage reads the server makes at start and at a character's load accept every stored row.
fn read_through_storage(name: &str, storage: &SqliteStorage, before: &Snapshot) {
    let accounts = storage.list_accounts().unwrap();
    assert_eq!(accounts.len(), before.tables["accounts"].1.len(), "{name}");
    let characters = storage.list_all_characters(None, true, None, 1_000).unwrap();
    assert_eq!(characters.len(), before.tables["characters"].1.len(), "{name}");
    let mut worlds = BTreeSet::new();
    for summary in &characters {
        worlds.insert(summary.world);
        let character = storage
            .load_character(summary.id)
            .unwrap()
            .unwrap_or_else(|| panic!("{name}: character {} does not load", summary.id.0));
        if let Some(account) = character.account_id {
            assert!(accounts.iter().any(|a| a.id == account), "{name}");
            storage
                .load_item_storage(StorageOwner::Account(character.world, account), 2)
                .unwrap();
        }
    }
    for world in worlds {
        let clans = storage
            .world_request(&WorldRequest::Clan(Box::new(clans::Request::Load(world))))
            .unwrap();
        assert!(
            matches!(clans, WorldResponse::Clan(clans::Response::Snapshot { .. })),
            "{name}"
        );
        storage.stored_wars(world).unwrap();
        // GM-010: the moderation lists read every stored detention and mute.
        for action in [Action::Detained, Action::Mutes { now: 0 }] {
            let response = storage
                .world_request(&WorldRequest::Moderation(moderation::Request { world, action }))
                .unwrap();
            assert!(matches!(response, WorldResponse::Moderation(_)), "{name}");
        }
        storage.castles(world).unwrap();
        storage.load_battle_returns(world).unwrap();
    }
}

/// GM-012 (Q-1700): every account the release stored as banned is in the ban history after the
/// upgrade, with its end and reason (its time and author were not recorded then).
fn bans_are_in_the_history(name: &str, storage: &SqliteStorage, before: &Snapshot) {
    let (columns, rows) = &before.tables["accounts"];
    let at = |column: &str| columns.iter().position(|c| c == column).unwrap();
    let banned: BTreeSet<(String, Option<i64>, Option<String>)> = rows
        .iter()
        .filter(|row| row[at("banned")] == Value::Integer(1))
        .map(|row| {
            let text = |value: &Value| match value {
                Value::Text(text) => Some(text.clone()),
                _ => None,
            };
            let until = match row[at("ban_until")] {
                Value::Integer(until) => Some(until),
                _ => None,
            };
            (
                text(&row[at("name")]).unwrap(),
                until,
                text(&row[at("ban_reason")]),
            )
        })
        .collect();
    let response = storage
        .world_request(&WorldRequest::Moderation(moderation::Request {
            world: 1,
            action: Action::BanHistory { limit: 10_000 },
        }))
        .unwrap();
    let WorldResponse::Moderation(moderation::Response::BanHistory(history)) = response else {
        panic!("{name}: {response:?}")
    };
    let kept: BTreeSet<_> = history
        .into_iter()
        .filter(|record| record.banned && record.time.is_none() && record.author.is_none())
        .map(|record| (record.name, record.until, record.reason))
        .collect();
    assert_eq!(kept, banned, "{name}");
}

#[test]
fn ops_srv_021_every_released_schema_upgrades_in_place_without_losing_a_value() {
    let clock = Arc::new(ManualClock::new(1_900_000_000));
    for dump in schema_fixtures() {
        let name = dump.file_name().unwrap().to_string_lossy().into_owned();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("realm.sqlite");
        load_dump(&dump, &db);
        let before = {
            let conn = Connection::open(&db).unwrap();
            snapshot(&conn)
        };

        // `cs-server migrate`: open without migrating (the version checks run), then migrate.
        let storage = SqliteStorage::open_unmigrated(&db, StorageConfig::default(), clock.clone())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let from = storage.schema_version().unwrap();
        let report = storage
            .migrate()
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(report.from_version, from, "{name}");
        assert_eq!(report.to_version, LATEST_SCHEMA_VERSION, "{name}");
        assert_eq!(
            report.applied,
            (from + 1..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>()
        );
        drop(storage);

        // `cs-server run`: the open path migrates too, and finds nothing left to do.
        let storage = SqliteStorage::open(&db, StorageConfig::default(), clock.clone()).unwrap();
        assert_eq!(storage.schema_version().unwrap(), LATEST_SCHEMA_VERSION, "{name}");
        assert!(storage.migrate().unwrap().applied.is_empty(), "{name}");
        read_through_storage(&name, &storage, &before);
        bans_are_in_the_history(&name, &storage, &before);
        drop(storage);

        let conn = Connection::open(&db).unwrap();
        let after = snapshot(&conn);
        let problems = compare(&name, &before, &after, report.applied.len());
        assert!(problems.is_empty(), "{problems:#?}");
        assert_eq!(pragma_rows(&conn, "integrity_check"), ["Text(\"ok\")"], "{name}");
        assert!(pragma_rows(&conn, "foreign_key_check").is_empty(), "{name}");
    }
}

/// The comparison itself: a dropped row, a changed value, a lost table and an unlisted added
/// column are each reported, so the upgrade test above cannot pass by not looking.
#[test]
fn ops_srv_021_the_comparison_reports_lost_rows_values_tables_and_unlisted_columns() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE kept (id INTEGER PRIMARY KEY, name TEXT, level INTEGER);
         INSERT INTO kept VALUES (1, 'Ash', 12), (2, 'Fern', 6);
         CREATE TABLE dropped (id INTEGER);",
    )
    .unwrap();
    let before = snapshot(&conn);
    assert!(compare("same", &before, &snapshot(&conn), 0).is_empty());

    conn.execute_batch("DELETE FROM kept WHERE id = 2; DROP TABLE dropped;")
        .unwrap();
    let problems = compare("lost", &before, &snapshot(&conn), 0);
    assert!(
        problems.iter().any(|p| p.contains("kept had 2 rows, now 1")),
        "{problems:?}"
    );
    assert!(
        problems.iter().any(|p| p.contains("table dropped is gone")),
        "{problems:?}"
    );

    conn.execute_batch(
        "INSERT INTO kept VALUES (2, 'Fern', 1);
         CREATE TABLE dropped (id INTEGER);
         ALTER TABLE kept ADD COLUMN title INTEGER NOT NULL DEFAULT 0;",
    )
    .unwrap();
    let problems = compare("changed", &before, &snapshot(&conn), 0);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("stored values of kept changed")),
        "{problems:?}"
    );
    assert!(
        problems.iter().any(|p| p.contains("kept.title was added")),
        "{problems:?}"
    );
}
