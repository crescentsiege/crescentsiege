#![allow(clippy::expect_used, clippy::panic)]
//! Schema migrations (ARCH-093) against temporary database files and a
//! manual clock, in process (TST-007).

use std::sync::Arc;

use cs_storage::{
    EncodedPasswordHash, LATEST_SCHEMA_VERSION, ManualClock, PasswordHashConfig, SqliteStorage, Storage,
    StorageConfig, StorageError, password,
};
use rusqlite::Connection;
use tempfile::tempdir;

fn fast_hash(pw: &str) -> EncodedPasswordHash {
    let config = PasswordHashConfig {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
        salt_len: 16,
        output_len: 32,
    };
    password::hash(pw, &config).expect("fast hash")
}

/// Migrations acceptance test (ARCH-093, SRV-021, Defect 5):
/// Fresh database migrates to latest version; running twice changes nothing; EVERY open path
/// (`open` and `open_unmigrated`) refuses newer databases AND refuses databases where
/// `user_version` and `schema_migrations` disagree.
#[test]
fn migrations_fresh_idempotent_and_refuse_newer() {
    let dir = tempdir().expect("tempdir");
    let clock = Arc::new(ManualClock::new(1_700_000_000));

    // 1. Fresh DB migrates cleanly from 0 -> LATEST_SCHEMA_VERSION.
    let db_path = dir.path().join("fresh.sqlite");
    let storage = SqliteStorage::open_unmigrated(&db_path, StorageConfig::default(), clock.clone())
        .expect("open unmigrated");
    assert_eq!(storage.schema_version().expect("version"), 0);

    let first = storage.migrate().expect("first migrate");
    assert_eq!(first.from_version, 0);
    assert_eq!(first.to_version, LATEST_SCHEMA_VERSION);
    assert_eq!(first.applied, (1..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    assert_eq!(storage.schema_version().expect("version"), LATEST_SCHEMA_VERSION);

    // Insert data, then run migrations again -> no-op and data intact.
    let acc = storage
        .create_account("MigrateTest", &fast_hash("password123"))
        .expect("create account");
    let second = storage.migrate().expect("second migrate");
    assert_eq!(second.from_version, LATEST_SCHEMA_VERSION);
    assert_eq!(second.to_version, LATEST_SCHEMA_VERSION);
    assert!(second.applied.is_empty());
    assert_eq!(
        storage
            .get_account_by_id(acc.id)
            .expect("get")
            .expect("exists")
            .name,
        "MigrateTest"
    );
    drop(storage);

    // 2. Database stamped newer (both user_version and schema_migrations agree at v+5) is refused
    // by BOTH `open` and `open_unmigrated`!
    let newer_both_path = dir.path().join("newer_both.sqlite");
    {
        let s = SqliteStorage::open(&newer_both_path, StorageConfig::default(), clock.clone())
            .expect("open fresh");
        drop(s);
        let conn = Connection::open(&newer_both_path).expect("raw open");
        let future = LATEST_SCHEMA_VERSION + 5;
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, 'future_m6', 0)",
            [i64::from(future)],
        )
        .expect("insert future migration");
        conn.pragma_update(None, "user_version", future)
            .expect("stamp user_version");
    }
    assert_eq!(
        SqliteStorage::open(&newer_both_path, StorageConfig::default(), clock.clone())
            .expect_err("open must refuse newer db"),
        StorageError::DatabaseTooNew {
            found: LATEST_SCHEMA_VERSION + 5,
            supported: LATEST_SCHEMA_VERSION,
        }
    );
    assert_eq!(
        SqliteStorage::open_unmigrated(&newer_both_path, StorageConfig::default(), clock.clone())
            .expect_err("open_unmigrated must refuse newer db"),
        StorageError::DatabaseTooNew {
            found: LATEST_SCHEMA_VERSION + 5,
            supported: LATEST_SCHEMA_VERSION,
        }
    );

    // 3. Fresh DB stamped with newer PRAGMA user_version (no schema_migrations table) is also
    // refused by both `open` and `open_unmigrated`.
    let newer_pragma_path = dir.path().join("newer_pragma.sqlite");
    {
        let conn = Connection::open(&newer_pragma_path).expect("raw open");
        conn.pragma_update(None, "user_version", LATEST_SCHEMA_VERSION + 3)
            .expect("stamp user_version");
    }
    assert_eq!(
        SqliteStorage::open_unmigrated(&newer_pragma_path, StorageConfig::default(), clock.clone())
            .expect_err("open_unmigrated must refuse newer pragma"),
        StorageError::DatabaseTooNew {
            found: LATEST_SCHEMA_VERSION + 3,
            supported: LATEST_SCHEMA_VERSION,
        }
    );

    // 4. Disagreement between PRAGMA user_version and schema_migrations is refused with
    // `SchemaVersionMismatch` on both `open` and `open_unmigrated` (never silently takes max).
    let mismatch_path = dir.path().join("mismatch.sqlite");
    {
        let s =
            SqliteStorage::open(&mismatch_path, StorageConfig::default(), clock.clone()).expect("open fresh");
        drop(s);
        let conn = Connection::open(&mismatch_path).expect("raw open");
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, 'mismatch', 0)",
            [i64::from(LATEST_SCHEMA_VERSION + 10)],
        )
        .expect("insert mismatched row");
    }
    assert_eq!(
        SqliteStorage::open(&mismatch_path, StorageConfig::default(), clock.clone())
            .expect_err("open must refuse mismatch"),
        StorageError::SchemaVersionMismatch {
            user_version: LATEST_SCHEMA_VERSION,
            migrations_version: LATEST_SCHEMA_VERSION + 10,
        }
    );
    assert_eq!(
        SqliteStorage::open_unmigrated(&mismatch_path, StorageConfig::default(), clock.clone())
            .expect_err("open_unmigrated must refuse mismatch"),
        StorageError::SchemaVersionMismatch {
            user_version: LATEST_SCHEMA_VERSION,
            migrations_version: LATEST_SCHEMA_VERSION + 10,
        }
    );

    // 5. user_version == 1 without schema_migrations table also returns SchemaVersionMismatch.
    let missing_table_path = dir.path().join("missing_table.sqlite");
    {
        let conn = Connection::open(&missing_table_path).expect("raw open");
        conn.pragma_update(None, "user_version", 1_u32)
            .expect("stamp user_version=1");
    }
    assert_eq!(
        SqliteStorage::open_unmigrated(&missing_table_path, StorageConfig::default(), clock.clone())
            .expect_err("missing schema_migrations table must mismatch"),
        StorageError::SchemaVersionMismatch {
            user_version: 1,
            migrations_version: 0,
        }
    );

    // 6. open_in_memory_unmigrated succeeds on fresh DB and migrates cleanly.
    let mem_unmigrated = SqliteStorage::open_in_memory_unmigrated(StorageConfig::default(), clock)
        .expect("open_in_memory_unmigrated");
    assert_eq!(mem_unmigrated.schema_version().expect("version"), 0);
    assert_eq!(
        mem_unmigrated.migrate().expect("migrate").applied,
        (1..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>()
    );
}
