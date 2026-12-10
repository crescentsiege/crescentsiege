//! The start-up check of a database file: SQLite's `PRAGMA quick_check`, run before the server
//! or `migrate` writes to the file (OPS-031: a damaged realm is restored from a backup).
//!
//! `quick_check` reads every page and checks the b-trees' structure, but not that each index
//! matches its table, which the full `integrity_check` adds at several times the cost. A backup
//! is still checked with `integrity_check` (docs/hosting.md).

use std::fmt;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags};

use super::{SqliteStorage, map_sqlite_err};
use crate::StorageError;

/// How many problems a [`DatabaseDamage`] lists; the check stops after one more.
pub const QUICK_CHECK_PROBLEMS: usize = 5;

/// What `PRAGMA quick_check` found wrong in a database file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseDamage {
    /// The first problems SQLite reported, at most [`QUICK_CHECK_PROBLEMS`].
    pub problems: Vec<String>,
    /// Whether SQLite reported more problems than these.
    pub more: bool,
}

impl DatabaseDamage {
    fn new(mut problems: Vec<String>) -> Self {
        let more = problems.len() > QUICK_CHECK_PROBLEMS;
        problems.truncate(QUICK_CHECK_PROBLEMS);
        Self { problems, more }
    }
}

impl fmt::Display for DatabaseDamage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.problems.join("; "))?;
        if self.more {
            f.write_str("; and more")?;
        }
        Ok(())
    }
}

/// SQLite's answer when the file itself is damaged rather than unreadable: a page that does not
/// parse, or a header that is not a database's.
fn is_damage(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

impl SqliteStorage {
    /// Runs `PRAGMA quick_check` on the existing database file at `path`: `Ok(None)` when it
    /// passes, `Ok(Some(damage))` with the first problems when the file is damaged, and an error
    /// when it cannot be read at all (missing, no permission, busy). Opens its own connection,
    /// which never creates the file and changes nothing in it beyond what SQLite's own recovery
    /// of a WAL left by a crash writes.
    pub fn quick_check(path: &Path, busy_timeout: Duration) -> Result<Option<DatabaseDamage>, StorageError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(map_sqlite_err)?;
        conn.busy_timeout(busy_timeout).map_err(map_sqlite_err)?;
        let rows = conn
            .prepare(&format!("PRAGMA quick_check({})", QUICK_CHECK_PROBLEMS + 1))
            .and_then(|mut check| {
                check
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()
            });
        match rows {
            Ok(rows) if rows.len() == 1 && rows.first().is_some_and(|row| row == "ok") => Ok(None),
            Ok(rows) => Ok(Some(DatabaseDamage::new(rows))),
            Err(err) if is_damage(&err) => Ok(Some(DatabaseDamage::new(vec![err.to_string()]))),
            Err(err) => Err(map_sqlite_err(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use std::fs;
    use std::io::{Seek, SeekFrom, Write};

    use super::*;
    use crate::{Storage, StorageConfig, SystemClock};
    use std::sync::Arc;

    /// A migrated database with a few hundred item log rows, so it spans many pages.
    fn healthy(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("realm.sqlite");
        let storage = SqliteStorage::open(&path, StorageConfig::default(), Arc::new(SystemClock)).unwrap();
        storage
            .lock_conn()
            .unwrap()
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
                 INSERT INTO item_log (time, kind, serial, from_name, zone, money)
                 SELECT i, 'gm', i, printf('%.40c', 'x'), 1, 0 FROM n;
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .unwrap();
        storage.kv_set("checked", "yes").unwrap();
        drop(storage);
        path
    }

    /// The page size and the number of the root page of `item_log`'s table b-tree.
    fn item_log_root(path: &Path) -> (u64, u64) {
        let conn = Connection::open(path).unwrap();
        let size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0)).unwrap();
        let root: i64 = conn
            .query_row(
                "SELECT rootpage FROM sqlite_schema WHERE name = 'item_log'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (size.try_into().unwrap(), root.try_into().unwrap())
    }

    fn overwrite(path: &Path, offset: u64, bytes: &[u8]) {
        let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.seek(SeekFrom::Start(offset)).unwrap();
        file.write_all(bytes).unwrap();
        file.sync_all().unwrap();
    }

    /// A healthy database passes; the same database with garbage written over one page of a
    /// table is reported damaged, with SQLite's own description of the problem; a file whose
    /// header is not a database's is reported damaged too. The check never creates a file.
    #[test]
    fn ops_031_quick_check_passes_a_healthy_database_and_reports_a_damaged_page() {
        let dir = tempfile::tempdir().unwrap();
        let path = healthy(dir.path());
        assert_eq!(
            SqliteStorage::quick_check(&path, Duration::from_secs(1)).unwrap(),
            None
        );

        // Garbage over the root page of a table b-tree: its page type is no longer valid.
        let (size, root) = item_log_root(&path);
        let damaged = dir.path().join("damaged.sqlite");
        fs::copy(&path, &damaged).unwrap();
        overwrite(
            &damaged,
            (root - 1) * size,
            &vec![0xA5; usize::try_from(size).unwrap()],
        );
        let damage = SqliteStorage::quick_check(&damaged, Duration::from_secs(1))
            .unwrap()
            .expect("the damaged page is found");
        assert!(!damage.problems.is_empty());
        assert!(damage.problems.len() <= QUICK_CHECK_PROBLEMS);
        let text = damage.to_string();
        assert!(
            text.contains("page") || text.contains("malformed") || text.contains("corrupt"),
            "{text}"
        );

        // A header that is not SQLite's: nothing past it can be read.
        let not_a_database = dir.path().join("header.sqlite");
        fs::copy(&path, &not_a_database).unwrap();
        overwrite(&not_a_database, 0, b"this is not a database header");
        let damage = SqliteStorage::quick_check(&not_a_database, Duration::from_secs(1))
            .unwrap()
            .expect("a foreign header is damage");
        assert_eq!(damage.problems.len(), 1, "{damage}");

        // A missing file is an error, not damage, and is not created.
        let missing = dir.path().join("missing.sqlite");
        assert!(SqliteStorage::quick_check(&missing, Duration::from_secs(1)).is_err());
        assert!(!missing.exists());
    }

    /// The list is cut at five problems and says that there were more.
    #[test]
    fn ops_031_damage_lists_the_first_five_problems_and_says_there_are_more() {
        let many = DatabaseDamage::new((1..=6).map(|n| format!("problem {n}")).collect());
        assert_eq!(many.problems.len(), 5);
        assert!(many.more);
        assert_eq!(
            many.to_string(),
            "problem 1; problem 2; problem 3; problem 4; problem 5; and more"
        );
        let few = DatabaseDamage::new(vec!["one".into()]);
        assert!(!few.more);
        assert_eq!(few.to_string(), "one");
    }
}
