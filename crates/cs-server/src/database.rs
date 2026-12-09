//! SQLite path handling and the advisory lock shared by run and offline writers (SRV-002).

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("database {} does not exist; use cs-server migrate to create it", .0.display())]
    Missing(PathBuf),
    #[error("database {} is locked by a running server or another admin command", .0.display())]
    Locked(PathBuf),
    #[error("database path or lock {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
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
