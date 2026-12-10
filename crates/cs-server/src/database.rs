//! SQLite path handling, the advisory lock shared by run and offline writers (SRV-002), the
//! start-up check of the database file (OPS-030), and the checked backup and `check-database`
//! (OPS-031).

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cs_storage::{BackupError, DatabaseDamage, SqliteStorage, StorageError};
use thiserror::Error;
use tracing::info;

/// The exit status for a damaged database (OPS-030, Q-1698): `cs-server run` and `migrate` when
/// the start-up check fails, so the systemd unit does not restart (`RestartPreventExitStatus`).
/// OPS-031 (Q-1702): `backup` whose copy fails its check and `check-database` finding problems
/// exit with it too; `check-database` exits 1 for a file it cannot read.
pub const DAMAGED_DATABASE_EXIT: u8 = 4;

#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("database {} does not exist; use cs-server migrate to create it", .0.display())]
    Missing(PathBuf),
    #[error("database {} is locked by a running server or another admin command", .0.display())]
    Locked(PathBuf),
    #[error("database path or lock {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("could not check database {}: {source}", path.display())]
    Unreadable { path: PathBuf, source: StorageError },
    #[error(
        "database {} failed SQLite's PRAGMA quick_check, so it is damaged: {damage}. Nothing was \
         changed and the server will not start on it: restore from backup (docs/hosting.md, \
         \"Back up and restore\")",
        path.display()
    )]
    Damaged { path: PathBuf, damage: DatabaseDamage },
    /// `check-database` found problems (OPS-031).
    #[error("database {} failed SQLite's PRAGMA integrity_check, so it is damaged: {damage}", path.display())]
    CheckFailed { path: PathBuf, damage: DatabaseDamage },
    /// `backup`'s copy failed its check and was deleted (OPS-031).
    #[error(
        "could not back up {} to {}: {source}. The copy was deleted and nothing was written to {}. \
         Check the realm's database with cs-server check-database, and restore from backup if it is \
         damaged (docs/hosting.md, \"A damaged database\")",
        source_path.display(),
        destination.display(),
        destination.display()
    )]
    BackupDamaged {
        source_path: PathBuf,
        destination: PathBuf,
        source: BackupError,
    },
    /// `backup` failed for another reason; nothing was written.
    #[error("could not back up {} to {}: {source}", source_path.display(), destination.display())]
    Backup {
        source_path: PathBuf,
        destination: PathBuf,
        source: BackupError,
    },
}

impl DatabaseError {
    /// The process exit status for this error: [`DAMAGED_DATABASE_EXIT`] for a damaged
    /// database, else 1.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Damaged { .. } | Self::CheckFailed { .. } | Self::BackupDamaged { .. } => {
                DAMAGED_DATABASE_EXIT
            }
            _ => 1,
        }
    }
}

/// `cs-server backup <file>` (OPS-031): the online backup of `db` to `destination`, published
/// only once its copy passed `PRAGMA integrity_check`. A copy that fails is deleted and the
/// error's exit status is [`DAMAGED_DATABASE_EXIT`].
pub(crate) fn backup(db: &Path, destination: &Path, busy_timeout: Duration) -> Result<(), DatabaseError> {
    SqliteStorage::backup(db, destination, busy_timeout).map_err(|source| {
        let (source_path, destination) = (db.to_owned(), destination.to_owned());
        if matches!(source, BackupError::Damaged(_)) {
            DatabaseError::BackupDamaged {
                source_path,
                destination,
                source,
            }
        } else {
            DatabaseError::Backup {
                source_path,
                destination,
                source,
            }
        }
    })
}

/// `cs-server check-database <file>` (OPS-031, Q-1698): SQLite's full `integrity_check` on any
/// database file, read-only, never creating or changing a file. Writes `ok`; or each of the
/// first problems on its own line (and `and more` when there were more) and returns
/// [`DatabaseError::CheckFailed`], exit status [`DAMAGED_DATABASE_EXIT`]; a file that can't be
/// read is [`DatabaseError::Unreadable`], exit status 1.
pub(crate) fn check_database_file(
    path: &Path,
    busy_timeout: Duration,
    out: &mut impl io::Write,
) -> Result<(), DatabaseError> {
    let io = |source| DatabaseError::Io {
        path: path.to_owned(),
        source,
    };
    match SqliteStorage::integrity_check(path, busy_timeout) {
        Ok(None) => writeln!(out, "ok").map_err(io),
        Ok(Some(damage)) => {
            for problem in &damage.problems {
                writeln!(out, "{problem}").map_err(io)?;
            }
            if damage.more {
                writeln!(out, "and more").map_err(io)?;
            }
            Err(DatabaseError::CheckFailed {
                path: path.to_owned(),
                damage,
            })
        }
        Err(source) => Err(DatabaseError::Unreadable {
            path: path.to_owned(),
            source,
        }),
    }
}

/// Runs SQLite's `PRAGMA quick_check` on the database at `db` before anything writes to it
/// (`run` and `migrate`): every page is read and every b-tree's structure checked. A new or
/// empty file has nothing to check. The caller holds the database lock.
pub(crate) fn check_database(db: &Path, busy_timeout: Duration) -> Result<(), DatabaseError> {
    if fs::metadata(db).map_or(true, |meta| meta.len() == 0) {
        return Ok(());
    }
    let started = Instant::now();
    match SqliteStorage::quick_check(db, busy_timeout) {
        Ok(None) => {
            info!(
                event = "database_check",
                path = %db.display(),
                elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                "database passed PRAGMA quick_check"
            );
            Ok(())
        }
        Ok(Some(damage)) => Err(DatabaseError::Damaged {
            path: db.to_owned(),
            damage,
        }),
        Err(source) => Err(DatabaseError::Unreadable {
            path: db.to_owned(),
            source,
        }),
    }
}

pub(crate) fn database_path(path: &Path, create: bool) -> Result<PathBuf, DatabaseError> {
    let io = |source| DatabaseError::Io {
        path: path.to_owned(),
        source,
    };
    match fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if !create {
                return Err(DatabaseError::Missing(path.to_owned()));
            }
            // An existing dangling symlink must not create a database under a different lock path.
            if fs::symlink_metadata(path).is_ok() {
                return Err(io(err));
            }
            let name = path.file_name().ok_or_else(|| io(err))?;
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            fs::create_dir_all(parent).map_err(io)?;
            Ok(fs::canonicalize(parent).map_err(io)?.join(name))
        }
        Err(err) => Err(io(err)),
    }
}

pub(crate) fn lock_database(db: &Path) -> Result<File, DatabaseError> {
    let mut name = db.as_os_str().to_owned();
    name.push(".lock");
    let path = PathBuf::from(name);
    let io = |source| DatabaseError::Io {
        path: path.clone(),
        source,
    };
    // Keep the pathname in place so concurrent processes always lock the same file.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(io)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(DatabaseError::Locked(db.to_owned())),
        Err(TryLockError::Error(err)) => Err(io(err)),
    }
}

pub(crate) fn existing_database_uri(db: &Path, writable: bool) -> String {
    // The storage crate opens SQLite with URI support. Pin the access mode so even a database
    // removed between canonicalization and SQLite's open is never recreated by an admin command.
    let mut uri = String::from("file:");
    for &byte in db.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_') {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri.push_str(if writable { "?mode=rw" } else { "?mode=ro" });
    uri
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io::{Seek, SeekFrom, Write as _};
    use std::sync::Arc;

    use cs_storage::{StorageConfig, SystemClock};

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    /// A realm database with a few hundred `kv` rows (in one transaction), closed.
    fn realm(dir: &Path) -> PathBuf {
        let path = dir.join("realm.sqlite");
        drop(SqliteStorage::open(&path, StorageConfig::default(), Arc::new(SystemClock)).unwrap());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400)
                 INSERT INTO kv (key, value, updated_at) SELECT 'key.' || i, printf('%.64c', 'v'), 0 FROM n;",
            )
            .unwrap();
        path
    }

    /// Garbage over the root page of the `kv` table.
    fn damage(path: &Path) {
        let (size, root): (i64, i64) = {
            let conn = rusqlite::Connection::open(path).unwrap();
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .unwrap();
            (
                conn.query_row("PRAGMA page_size", [], |row| row.get(0)).unwrap(),
                conn.query_row(
                    "SELECT rootpage FROM sqlite_schema WHERE name = 'kv'",
                    [],
                    |row| row.get(0),
                )
                .unwrap(),
            )
        };
        let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.seek(SeekFrom::Start(u64::try_from((root - 1) * size).unwrap()))
            .unwrap();
        file.write_all(&vec![0x5A; usize::try_from(size).unwrap()])
            .unwrap();
        file.sync_all().unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// OPS-031 (Q-1698): `check-database` prints `ok` for a sound file; for a damaged one it
    /// prints each problem on its own line and fails with exit status 4; a missing file fails
    /// with status 1. The directory is left as it was.
    #[test]
    fn ops_031_check_database_prints_ok_or_the_problems_with_status_4() {
        let dir = tempfile::tempdir().unwrap();
        let path = realm(dir.path());
        let before = names(dir.path());
        let mut out = Vec::new();
        check_database_file(&path, WAIT, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "ok\n");

        damage(&path);
        let before_damaged = names(dir.path());
        let mut out = Vec::new();
        let error = check_database_file(&path, WAIT, &mut out).unwrap_err();
        assert_eq!(error.exit_code(), DAMAGED_DATABASE_EXIT);
        assert_eq!(DAMAGED_DATABASE_EXIT, 4);
        // SQLite's own words, which may span lines; never `ok`.
        let printed = String::from_utf8(out).unwrap();
        assert!(printed.to_lowercase().contains("page"), "{printed}");
        assert!(printed.lines().all(|line| line != "ok"), "{printed}");
        let text = error.to_string();
        assert!(
            text.contains("integrity_check") && text.contains("damaged"),
            "{text}"
        );
        assert_eq!(names(dir.path()), before_damaged);
        assert!(before.iter().all(|name| before_damaged.contains(name)));

        let error =
            check_database_file(&dir.path().join("missing.sqlite"), WAIT, &mut Vec::new()).unwrap_err();
        assert_eq!(error.exit_code(), 1);
        assert!(!dir.path().join("missing.sqlite").exists());
    }

    /// OPS-031 (Q-1698): `backup` of a sound realm publishes a copy that `check-database` passes;
    /// of a damaged one it fails with exit status 4, says the copy was deleted, and leaves the
    /// backup directory as it was. A destination that exists fails with status 1.
    #[test]
    fn ops_031_a_backup_whose_copy_fails_its_check_exits_4_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = realm(dir.path());
        let backups = dir.path().join("backups");
        fs::create_dir(&backups).unwrap();
        backup(&path, &backups.join("good.sqlite"), WAIT).unwrap();
        check_database_file(&backups.join("good.sqlite"), WAIT, &mut Vec::new()).unwrap();
        let error = backup(&path, &backups.join("good.sqlite"), WAIT).unwrap_err();
        assert_eq!(error.exit_code(), 1, "{error}");

        damage(&path);
        let error = backup(&path, &backups.join("bad.sqlite"), WAIT).unwrap_err();
        assert_eq!(error.exit_code(), DAMAGED_DATABASE_EXIT, "{error}");
        let text = error.to_string();
        assert!(
            text.contains("integrity_check") && text.contains("copy was deleted"),
            "{text}"
        );
        assert_eq!(names(&backups), ["good.sqlite"]);
    }
}
