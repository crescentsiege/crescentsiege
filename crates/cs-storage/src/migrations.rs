//! Numbered SQLite schema migrations (ARCH-093, SRV-020, SRV-021).

use rusqlite::{Connection, TransactionBehavior, params};
use tracing::info;

use crate::StorageError;

/// Latest schema version supported by this crate.
pub const LATEST_SCHEMA_VERSION: u32 = 25;

/// One numbered, forward-only schema migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Summary returned after running migrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub from_version: u32,
    pub to_version: u32,
    pub applied: Vec<u32>,
}

/// Ordered list of all migrations. Later milestones append new entries here.
///
/// World-column note: `characters` and `character_name_holds` carry `world` (`u16`,
/// defaulting to 0) so uniqueness and slot numbering are scoped per `(account, world)`
/// and per `world` as required by CHA-003, SES-005 and SES-011.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "m5_accounts_and_characters",
        sql: r#"
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    name_folded TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    gm_level INTEGER NOT NULL DEFAULT 0 CHECK (gm_level BETWEEN 0 AND 3),
    banned INTEGER NOT NULL DEFAULT 0 CHECK (banned IN (0, 1)),
    ban_until INTEGER,
    ban_reason TEXT,
    created_at INTEGER NOT NULL,
    last_login_at INTEGER
);

CREATE TABLE characters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    world INTEGER NOT NULL DEFAULT 0 CHECK (world BETWEEN 0 AND 65535),
    account_id INTEGER REFERENCES accounts(id) ON DELETE RESTRICT,
    slot INTEGER CHECK (slot IS NULL OR slot BETWEEN 0 AND 255),
    name TEXT NOT NULL,
    name_folded TEXT NOT NULL,
    nation INTEGER NOT NULL CHECK (nation BETWEEN 0 AND 255),
    race INTEGER NOT NULL CHECK (race BETWEEN 0 AND 65535),
    class INTEGER NOT NULL CHECK (class BETWEEN 0 AND 65535),
    appearance TEXT NOT NULL DEFAULT '[]',
    level INTEGER NOT NULL DEFAULT 1 CHECK (level BETWEEN 1 AND 65535),
    experience INTEGER NOT NULL DEFAULT 0 CHECK (experience >= 0),
    zone INTEGER NOT NULL DEFAULT 0 CHECK (zone BETWEEN 0 AND 65535),
    pos_x REAL NOT NULL DEFAULT 0.0,
    pos_y REAL NOT NULL DEFAULT 0.0,
    pos_z REAL NOT NULL DEFAULT 0.0,
    heading REAL NOT NULL DEFAULT 0.0,
    hp INTEGER NOT NULL DEFAULT 0 CHECK (hp >= 0),
    mp INTEGER NOT NULL DEFAULT 0 CHECK (mp >= 0),
    stats TEXT NOT NULL DEFAULT '[]',
    money INTEGER NOT NULL DEFAULT 0 CHECK (money >= 0),
    deleted_at INTEGER,
    created_at INTEGER NOT NULL,
    last_saved_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX idx_characters_account_world_slot
    ON characters (account_id, world, slot)
    WHERE deleted_at IS NULL AND account_id IS NOT NULL AND slot IS NOT NULL;

CREATE UNIQUE INDEX idx_characters_world_name_folded
    ON characters (world, name_folded)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_characters_deleted_at
    ON characters (deleted_at)
    WHERE deleted_at IS NOT NULL;

CREATE TABLE character_name_holds (
    world INTEGER NOT NULL DEFAULT 0 CHECK (world BETWEEN 0 AND 65535),
    name_folded TEXT NOT NULL,
    held_until INTEGER NOT NULL,
    character_id INTEGER,
    PRIMARY KEY (world, name_folded)
);

CREATE INDEX idx_character_name_holds_until
    ON character_name_holds (held_until);

CREATE TABLE kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
"#,
    },
    Migration {
        version: 2,
        name: "m8_inventory",
        sql: include_str!("migrations/002_inventory.sql"),
    },
    Migration {
        version: 3,
        name: "m9_skills",
        sql: include_str!("migrations/003_skills.sql"),
    },
    Migration {
        version: 4,
        name: "m10_blocks",
        sql: include_str!("migrations/004_blocks.sql"),
    },
    Migration {
        version: 5,
        name: "m10_events",
        sql: include_str!("migrations/005_events.sql"),
    },
    Migration {
        version: 6,
        name: "m10_world",
        sql: include_str!("migrations/006_world.sql"),
    },
    Migration {
        version: 7,
        name: "m11_clans",
        sql: include_str!("migrations/007_clans.sql"),
    },
    Migration {
        version: 8,
        name: "m12_war",
        sql: include_str!("migrations/008_war.sql"),
    },
    Migration {
        version: 9,
        name: "m11_social",
        sql: include_str!("migrations/009_social.sql"),
    },
    Migration {
        version: 10,
        name: "m11_clan_rankings",
        sql: include_str!("migrations/010_clan_rankings.sql"),
    },
    Migration {
        version: 11,
        name: "m11_name_changes",
        sql: include_str!("migrations/011_name_changes.sql"),
    },
    Migration {
        version: 12,
        name: "m12_war_points",
        sql: include_str!("migrations/012_war_points.sql"),
    },
    Migration {
        version: 13,
        name: "m13_mall",
        sql: include_str!("migrations/013_mall.sql"),
    },
    Migration {
        version: 14,
        name: "m13_item_extras",
        sql: include_str!("migrations/014_item_extras.sql"),
    },
    Migration {
        version: 15,
        name: "m12_battle_returns",
        sql: include_str!("migrations/015_battle_returns.sql"),
    },
    Migration {
        version: 16,
        name: "m13_familiars",
        sql: include_str!("migrations/016_familiars.sql"),
    },
    Migration {
        version: 17,
        name: "m12_moderation",
        sql: include_str!("migrations/017_moderation.sql"),
    },
    Migration {
        version: 18,
        name: "m12_rulers",
        sql: include_str!("migrations/018_rulers.sql"),
    },
    Migration {
        version: 19,
        name: "castles",
        sql: include_str!("migrations/019_castles.sql"),
    },
    Migration {
        version: 20,
        name: "account_address",
        sql: include_str!("migrations/020_account_address.sql"),
    },
    Migration {
        version: 21,
        name: "moderation_records",
        sql: include_str!("migrations/021_moderation_records.sql"),
    },
    Migration {
        version: 22,
        name: "clan_member_notes",
        sql: include_str!("migrations/022_clan_member_notes.sql"),
    },
    Migration {
        version: 23,
        name: "alliance_notices",
        sql: include_str!("migrations/023_alliance_notices.sql"),
    },
    Migration {
        version: 24,
        name: "room_returns",
        sql: include_str!("migrations/024_room_returns.sql"),
    },
    Migration {
        version: 25,
        name: "room_rewards",
        sql: include_str!("migrations/025_room_rewards.sql"),
    },
];

/// Reads and cross-checks the schema version from `PRAGMA user_version` and `schema_migrations`.
///
/// Refuses databases where `user_version` and `schema_migrations` disagree instead of silently
/// taking the maximum (ARCH-093).
pub fn current_schema_version(conn: &Connection) -> Result<u32, StorageError> {
    let raw_user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(map_migration_err)?;
    let user_version = u32::try_from(raw_user_version)
        .map_err(|_| StorageError::CorruptData(format!("invalid user_version {raw_user_version}")))?;

    let has_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations')",
            [],
            |row| row.get(0),
        )
        .map_err(map_migration_err)?;

    if !has_table {
        if user_version > LATEST_SCHEMA_VERSION {
            return Err(StorageError::DatabaseTooNew {
                found: user_version,
                supported: LATEST_SCHEMA_VERSION,
            });
        }
        if user_version != 0 {
            return Err(StorageError::SchemaVersionMismatch {
                user_version,
                migrations_version: 0,
            });
        }
        return Ok(0);
    }

    let raw_max: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(map_migration_err)?;
    let migrations_version = u32::try_from(raw_max)
        .map_err(|_| StorageError::CorruptData(format!("invalid schema_migrations version {raw_max}")))?;

    if user_version != migrations_version {
        return Err(StorageError::SchemaVersionMismatch {
            user_version,
            migrations_version,
        });
    }

    Ok(user_version)
}

/// Verifies that the database schema metadata is consistent and not newer than
/// [`LATEST_SCHEMA_VERSION`] (ARCH-093). Called by every open path.
pub fn verify_schema_compatible(conn: &Connection) -> Result<u32, StorageError> {
    let version = current_schema_version(conn)?;
    if version > LATEST_SCHEMA_VERSION {
        return Err(StorageError::DatabaseTooNew {
            found: version,
            supported: LATEST_SCHEMA_VERSION,
        });
    }
    Ok(version)
}

/// Applies all pending numbered migrations up to [`LATEST_SCHEMA_VERSION`] (ARCH-093, SRV-021).
///
/// Refuses a database whose version is newer than [`LATEST_SCHEMA_VERSION`] or whose version
/// metadata disagrees, without altering it. Running on an already-migrated database is a no-op.
pub fn run_migrations(conn: &mut Connection, now_unix_secs: i64) -> Result<MigrationReport, StorageError> {
    apply_migrations(conn, now_unix_secs, MIGRATIONS)
}

fn apply_migrations(
    conn: &mut Connection,
    now_unix_secs: i64,
    migrations: &[Migration],
) -> Result<MigrationReport, StorageError> {
    let from_version = verify_schema_compatible(conn)?;

    let pending = migrations
        .iter()
        .filter(|migration| migration.version > from_version);
    for (migration, expected) in pending.clone().zip(from_version + 1..) {
        if migration.version != expected {
            return Err(StorageError::non_retryable(format!(
                "missing migration {expected} before migration {}",
                migration.version
            )));
        }
    }

    let mut applied = Vec::new();
    let mut current = from_version;

    for migration in pending {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_migration_err)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at INTEGER NOT NULL
            );",
        )
        .map_err(map_migration_err)?;
        tx.execute_batch(migration.sql).map_err(map_migration_err)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            params![i64::from(migration.version), migration.name, now_unix_secs],
        )
        .map_err(map_migration_err)?;
        tx.pragma_update(None, "user_version", migration.version)
            .map_err(map_migration_err)?;
        tx.commit().map_err(map_migration_err)?;

        info!(
            version = migration.version,
            name = migration.name,
            "applied database migration"
        );
        applied.push(migration.version);
        current = migration.version;
    }

    Ok(MigrationReport {
        from_version,
        to_version: current,
        applied,
    })
}

fn map_migration_err(err: rusqlite::Error) -> StorageError {
    StorageError::non_retryable(format!("migration failed: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_missing_predecessor_before_applying_the_later_migration() {
        let mut conn = Connection::open_in_memory().expect("open test database");
        let incomplete = [
            Migration {
                version: 1,
                name: "first",
                sql: "CREATE TABLE first_step (id INTEGER)",
            },
            Migration {
                version: 3,
                name: "third",
                sql: "CREATE TABLE third_step (id INTEGER)",
            },
        ];
        let failure = apply_migrations(&mut conn, 0, &incomplete).expect_err("migration 2 is missing");
        assert!(
            failure
                .to_string()
                .contains("missing migration 2 before migration 3")
        );
        assert_eq!(current_schema_version(&conn).expect("schema version"), 0);
        let test_tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name IN ('first_step', 'third_step')",
                [],
                |row| row.get(0),
            )
            .expect("check pending migration");
        assert_eq!(test_tables, 0);
    }

    fn columns(conn: &Connection, table: &str) -> Vec<String> {
        let mut statement = conn
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .expect("table info");
        statement
            .query_map([], |row| row.get(0))
            .expect("columns")
            .collect::<Result<_, _>>()
            .expect("column names")
    }

    fn indexed(conn: &Connection, table: &str) -> Vec<Vec<String>> {
        let mut statement = conn
            .prepare("SELECT name FROM pragma_index_list(?1)")
            .expect("index list");
        let names: Vec<String> = statement
            .query_map([table], |row| row.get(0))
            .expect("indexes")
            .collect::<Result<_, _>>()
            .expect("index names");
        names
            .iter()
            .map(|index| {
                let mut statement = conn
                    .prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
                    .expect("index info");
                statement
                    .query_map([index], |row| row.get(0))
                    .expect("index columns")
                    .collect::<Result<_, _>>()
                    .expect("index column names")
            })
            .collect()
    }

    /// CSS-155: the migrations create every clan and social table with the columns the
    /// requirement lists, the receiver and expiry indexes of `letters` and the clan index of
    /// `clan_members`, and a clan name unique only among clans not disbanded.
    #[test]
    fn css_155_migrations_create_the_clan_and_social_tables() {
        let mut conn = Connection::open_in_memory().expect("open test database");
        run_migrations(&mut conn, 1_000).expect("migrate");
        let expected: &[(&str, &[&str])] = &[
            (
                "clans",
                &[
                    "id",
                    "nation",
                    "name",
                    "name_folded",
                    "tier",
                    "grade",
                    "ranking",
                    "points",
                    "method",
                    "created",
                    "notice",
                    "notice_setter",
                    "notice_time",
                    "symbol_version",
                    "symbol_width",
                    "symbol_height",
                    "symbol_pixels",
                    "symbol_setter",
                    "symbol_time",
                    "alliance",
                    "cloak",
                    "cloak_colour",
                    "wins",
                    "losses",
                    "disbanded",
                ],
            ),
            (
                "clan_members",
                &[
                    "character",
                    "clan",
                    "duty",
                    "joined",
                    "donated",
                    "last_online",
                    "note",
                ],
            ),
            ("clan_name_holds", &["world", "name_folded", "held_until"]),
            ("character_name_holds", &["world", "name_folded", "held_until"]),
            ("alliances", &["clan", "alliance", "joined", "notice"]),
            (
                "clan_wars",
                &[
                    "id",
                    "kind",
                    "clan_a",
                    "clan_b",
                    "started",
                    "ended",
                    "result",
                    "by_surrender",
                ],
            ),
            ("social_pending", &["character", "kind", "clan_name", "time"]),
            ("friends", &["character", "other", "added"]),
            ("blocks", &["character", "other", "added"]),
            (
                "letters",
                &[
                    "id",
                    "receiver",
                    "sender",
                    "sender_name",
                    "kind",
                    "subject",
                    "text",
                    "money",
                    "serial",
                    "item",
                    "count",
                    "durability",
                    "state",
                    "item_expires",
                    "props",
                    "sent",
                    "read",
                    "expires",
                    "returned",
                ],
            ),
            ("rankings_state", &["ranking", "computed"]),
            (
                "ranking_entries",
                &[
                    "ranking", "nation", "place", "subject", "name", "clan", "score", "change",
                ],
            ),
            (
                "name_changes",
                &["kind", "subject_id", "old_name", "new_name", "time", "source"],
            ),
            ("characters", &["whisper_block"]),
        ];
        for (table, wanted) in expected {
            let have = columns(&conn, table);
            for column in *wanted {
                assert!(
                    have.iter().any(|name| name == column),
                    "{table} lacks {column}: {have:?}"
                );
            }
        }
        for (table, first) in [
            ("letters", "receiver"),
            ("letters", "expires"),
            ("clan_members", "clan"),
        ] {
            assert!(
                indexed(&conn, table)
                    .iter()
                    .any(|columns| columns.first().map(String::as_str) == Some(first)),
                "no index on {table}({first})"
            );
        }
        for (table, key) in [
            ("friends", ["character", "other"]),
            ("blocks", ["character", "other"]),
        ] {
            assert!(
                indexed(&conn, table).iter().any(|columns| columns == &key),
                "{table} is not keyed by {key:?}"
            );
        }

        let insert = "INSERT INTO clans (world, nation, name, name_folded, chief, tier, grade, created) \
                      VALUES (1, 1, 'Blue', 'blue', 1, 1, 1, 0)";
        conn.execute(insert, []).expect("first clan");
        assert!(
            conn.execute(insert, []).is_err(),
            "a second active clan took the folded name"
        );
        conn.execute("UPDATE clans SET disbanded = 5", [])
            .expect("disband");
        conn.execute(insert, [])
            .expect("the name is free once the clan is disbanded");
    }

    /// ROM-031 (Q-2684): migration 025 keys `room_rewards` by world, run and character, so a second row for the same
    /// reward is refused, and indexes it by character; deleting the character deletes its rows.
    #[test]
    fn rom_031_migration_025_keys_room_rewards_by_world_run_and_character() {
        let mut conn = Connection::open_in_memory().expect("open test database");
        run_migrations(&mut conn, 1_000).expect("migrate");
        assert_eq!(
            columns(&conn, "room_rewards"),
            ["world", "run", "character", "event", "paid_at"]
        );
        let key: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('room_rewards') WHERE pk > 0 ORDER BY pk")
            .expect("primary key")
            .query_map([], |row| row.get(0))
            .expect("key columns")
            .collect::<Result<_, _>>()
            .expect("key names");
        assert_eq!(key, ["world", "run", "character"]);
        assert!(
            indexed(&conn, "room_rewards")
                .iter()
                .any(|columns| columns == &["character"]),
            "no index on room_rewards(character)"
        );
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             INSERT INTO characters (id, world, name, name_folded, nation, race, class, created_at, last_saved_at)
               VALUES (5, 1, 'R', 'r', 1, 1, 1, 0, 0);",
        )
        .expect("a character");
        let pay = |run: i64| {
            conn.execute(
                "INSERT INTO room_rewards (world, run, character, event, paid_at) VALUES (1, ?1, 5, 9, 0)",
                [run],
            )
        };
        pay(7).expect("the first reward of run 7");
        assert!(pay(7).is_err(), "run 7 paid character 5 twice");
        pay(8).expect("another run");
        conn.execute("DELETE FROM characters WHERE id = 5", [])
            .expect("delete the character");
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM room_rewards", [], |row| row.get(0))
            .expect("count");
        assert_eq!(left, 0);
    }
}
