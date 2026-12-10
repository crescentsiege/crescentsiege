//! Checks of a database file (OPS-030, OPS-031):
//!
//! - the start-up check, SQLite's `PRAGMA quick_check`, run before the server or `migrate`
//!   writes to the file;
//! - the full `PRAGMA integrity_check`, which `cs-server backup` runs on its copy before
//!   publishing it and `cs-server check-database` runs on any file (Q-1698).
//!
//! `quick_check` reads every page and checks the b-trees' structure, but not that each index
//! matches its table, which the full `integrity_check` adds at several times the cost.

use std::fmt::{self, Write as _};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags};

use super::{SqliteStorage, map_sqlite_err};
use crate::StorageError;

/// How many problems a [`DatabaseDamage`] lists; the check stops after one more.
pub const QUICK_CHECK_PROBLEMS: usize = 5;

/// What `PRAGMA quick_check` or `integrity_check` found wrong in a database file.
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

    /// The damage SQLite reported as an error instead of as check rows.
    pub(super) fn from_error(err: &rusqlite::Error) -> Self {
        Self::new(vec![err.to_string()])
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

/// Why `cs-server backup` published no copy (OPS-031).
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// The copy, or the database it was read from, failed SQLite's check: the copy was deleted.
    #[error("the copy failed PRAGMA integrity_check, so the database is damaged: {0}")]
    Damaged(DatabaseDamage),
    /// The backup could not be made or published.
    #[error(transparent)]
    Storage(#[from] StorageError),
}

impl BackupError {
    /// A SQLite error, as damage when SQLite says the file is damaged.
    pub(super) fn sqlite(err: rusqlite::Error) -> Self {
        if is_damage(&err) {
            Self::Damaged(DatabaseDamage::from_error(&err))
        } else {
            Self::Storage(map_sqlite_err(err))
        }
    }
}

/// Which of SQLite's two checks to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Check {
    /// `PRAGMA quick_check`: every page read, every b-tree's structure checked.
    Quick,
    /// `PRAGMA integrity_check`: also every index against its table.
    Full,
}

/// SQLite's answer when the file itself is damaged rather than unreadable: a page that does not
/// parse, or a header that is not a database's.
fn is_damage(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

/// Runs `check` on an open connection: `Ok(None)` when it passes, `Ok(Some(damage))` with the
/// first problems when the file is damaged, and an error when it cannot be read.
pub(super) fn run_check(conn: &Connection, check: Check) -> Result<Option<DatabaseDamage>, rusqlite::Error> {
    let pragma = match check {
        Check::Quick => "quick_check",
        Check::Full => "integrity_check",
    };
    let rows = conn
        .prepare(&format!("PRAGMA {pragma}({})", QUICK_CHECK_PROBLEMS + 1))
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()
        });
    match rows {
        Ok(rows) if rows.len() == 1 && rows.first().is_some_and(|row| row == "ok") => Ok(None),
        Ok(rows) => Ok(Some(DatabaseDamage::new(rows))),
        Err(err) if is_damage(&err) => Ok(Some(DatabaseDamage::from_error(&err))),
        Err(err) => Err(err),
    }
}

/// The path's `file:` URI, read-only; `immutable` also tells SQLite that nothing changes the
/// file meanwhile, so it takes no lock and opens no journal, WAL or shared-memory file.
fn read_only_uri(path: &Path, immutable: bool) -> String {
    let mut uri = String::from("file:");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'/' | b'~') {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri.push_str(if immutable {
        "?mode=ro&immutable=1"
    } else {
        "?mode=ro"
    });
    uri
}

/// A path's sibling with `suffix` after its file name (`-wal`, `-shm`).
fn sibling(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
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
        run_check(&conn, Check::Quick).map_err(map_sqlite_err)
    }

    /// Runs the full `PRAGMA integrity_check` on the database file at `path`, read-only
    /// (`cs-server check-database`, OPS-031, Q-1698): `Ok(None)` when it passes,
    /// `Ok(Some(damage))` with the first problems, and an error when the file cannot be read.
    ///
    /// The check never writes: a file with no `-wal` beside it (a backup, a stopped realm) is
    /// opened immutable, so SQLite creates no journal, WAL or shared-memory file and takes no
    /// lock. A file with a `-wal` (a running realm, or one that stopped without its last
    /// checkpoint) is opened read-only so that the WAL's frames are checked too; SQLite may then
    /// create the `-shm` index beside it, but never changes the database or the WAL.
    pub fn integrity_check(
        path: &Path,
        busy_timeout: Duration,
    ) -> Result<Option<DatabaseDamage>, StorageError> {
        // Without this, SQLite would open a missing path as a new, empty, healthy database.
        std::fs::metadata(path)
            .map_err(|err| StorageError::non_retryable(format!("cannot read {}: {err}", path.display())))?;
        let wal = std::fs::metadata(sibling(path, "-wal")).is_ok_and(|meta| meta.len() > 0);
        let conn = Connection::open_with_flags(
            read_only_uri(path, !wal),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        let conn = match conn {
            Ok(conn) => conn,
            Err(err) if is_damage(&err) => return Ok(Some(DatabaseDamage::from_error(&err))),
            Err(err) => return Err(map_sqlite_err(err)),
        };
        conn.busy_timeout(busy_timeout).map_err(map_sqlite_err)?;
        run_check(&conn, Check::Full).map_err(map_sqlite_err)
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

    /// The directory's file names, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// OPS-031 (Q-1698): `check-database`'s full `integrity_check` passes a healthy file, reports
    /// a damaged page and a foreign header, and refuses a missing file. It opens the file
    /// read-only and immutable: no journal, WAL or shared-memory file appears, and the file's
    /// bytes and permissions are unchanged, even when the file is read-only.
    #[test]
    fn ops_031_integrity_check_reads_any_file_without_changing_or_creating_anything() {
        let dir = tempfile::tempdir().unwrap();
        let path = healthy(dir.path());
        let files = dir.path().join("files");
        fs::create_dir(&files).unwrap();
        let copy = files.join("copy.sqlite");
        fs::copy(&path, &copy).unwrap();
        let mut readonly = fs::metadata(&copy).unwrap().permissions();
        readonly.set_readonly(true);
        fs::set_permissions(&copy, readonly).unwrap();
        let bytes = fs::read(&copy).unwrap();
        assert_eq!(
            SqliteStorage::integrity_check(&copy, Duration::from_secs(1)).unwrap(),
            None
        );
        assert_eq!(names(&files), ["copy.sqlite"]);
        assert_eq!(fs::read(&copy).unwrap(), bytes);

        let (size, root) = item_log_root(&path);
        let damaged = files.join("damaged.sqlite");
        fs::copy(&path, &damaged).unwrap();
        overwrite(
            &damaged,
            (root - 1) * size,
            &vec![0xA5; usize::try_from(size).unwrap()],
        );
        let bytes = fs::read(&damaged).unwrap();
        let damage = SqliteStorage::integrity_check(&damaged, Duration::from_secs(1))
            .unwrap()
            .expect("the damaged page is found");
        assert!(!damage.problems.is_empty() && damage.problems.len() <= QUICK_CHECK_PROBLEMS);
        assert_eq!(fs::read(&damaged).unwrap(), bytes);

        let foreign = files.join("foreign.sqlite");
        fs::write(&foreign, b"this is not a database at all, only some text").unwrap();
        assert!(
            SqliteStorage::integrity_check(&foreign, Duration::from_secs(1))
                .unwrap()
                .is_some()
        );
        assert_eq!(names(&files), ["copy.sqlite", "damaged.sqlite", "foreign.sqlite"]);

        let missing = files.join("missing.sqlite");
        assert!(SqliteStorage::integrity_check(&missing, Duration::from_secs(1)).is_err());
        assert!(!missing.exists());
    }

    /// OPS-031: a database still open in WAL mode, with committed frames only in its `-wal`, is
    /// checked with those frames: a row added since the last checkpoint is part of what is read,
    /// and neither the database nor its WAL changes.
    #[test]
    fn ops_031_integrity_check_of_a_live_wal_database_reads_its_wal_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.sqlite");
        let live = SqliteStorage::open(&path, StorageConfig::default(), Arc::new(SystemClock)).unwrap();
        live.lock_conn()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        live.kv_set("since", "the checkpoint").unwrap();
        let wal = dir.path().join("live.sqlite-wal");
        assert!(fs::metadata(&wal).unwrap().len() > 0);
        let (main, frames) = (fs::read(&path).unwrap(), fs::read(&wal).unwrap());
        assert_eq!(
            SqliteStorage::integrity_check(&path, Duration::from_secs(1)).unwrap(),
            None
        );
        assert_eq!(fs::read(&path).unwrap(), main);
        assert_eq!(fs::read(&wal).unwrap(), frames);
        assert_eq!(live.kv_get("since").unwrap().as_deref(), Some("the checkpoint"));
    }

    /// OPS-031 (Q-1698): `backup` checks its copy before publishing it. From a damaged source
    /// it returns [`BackupError::Damaged`] naming the problem, and the backup directory is left
    /// as it was: no copy, no temporary file. A healthy source gives a copy that passes the
    /// read-only check.
    #[test]
    fn ops_031_backup_deletes_a_copy_that_fails_integrity_check_and_publishes_a_checked_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = healthy(dir.path());
        let backups = dir.path().join("backups");
        fs::create_dir(&backups).unwrap();

        let good = backups.join("good.sqlite");
        SqliteStorage::backup(&path, &good, Duration::from_secs(1)).unwrap();
        assert_eq!(names(&backups), ["good.sqlite"]);
        assert_eq!(
            SqliteStorage::integrity_check(&good, Duration::from_secs(1)).unwrap(),
            None
        );

        let (size, root) = item_log_root(&path);
        overwrite(
            &path,
            (root - 1) * size,
            &vec![0xA5; usize::try_from(size).unwrap()],
        );
        let bad = backups.join("bad.sqlite");
        let error = SqliteStorage::backup(&path, &bad, Duration::from_secs(1)).unwrap_err();
        let BackupError::Damaged(damage) = &error else {
            panic!("not reported as damage: {error}");
        };
        assert!(!damage.problems.is_empty());
        assert!(error.to_string().contains("integrity_check"), "{error}");
        assert_eq!(names(&backups), ["good.sqlite"]);
    }
}
