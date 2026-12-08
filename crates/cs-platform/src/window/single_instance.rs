//! Single-instance policy (PLAT-053).
//!
//! Several clients may run at once on one machine unless the realm configuration forbids it. The
//! "forbid" case holds an OS file lock in a folder the caller chooses (normally the realm's data
//! folder), so two clients of the same realm cannot run together while other realms are not
//! affected. The OS releases the lock when the process ends, even after a crash.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

/// Whether more than one client may run at once (from the realm configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum InstancePolicy {
    /// Any number of clients (the default).
    #[default]
    AllowMultiple,
    /// Only one client per lock folder.
    Forbid,
}

/// The name of the lock file inside the folder.
pub const LOCK_FILE_NAME: &str = "instance.lock";

/// Why the client may not start.
#[derive(Debug, thiserror::Error)]
pub enum InstanceError {
    /// Another client holds the lock.
    #[error("another client is already running (lock {0})")]
    AlreadyRunning(PathBuf),
    /// The lock file could not be created or locked.
    #[error("cannot use instance lock {path}: {source}")]
    Io {
        /// The lock file.
        path: PathBuf,
        /// The OS error.
        #[source]
        source: std::io::Error,
    },
}

/// Holds the single-instance lock while alive.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
    path: PathBuf,
}

impl InstanceLock {
    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Applies the policy. With [`InstancePolicy::AllowMultiple`] returns `Ok(None)` and touches
/// nothing. With [`InstancePolicy::Forbid`] creates `dir` if needed and takes an exclusive lock on
/// `dir/instance.lock`; keep the returned lock alive for the life of the client.
pub fn acquire_instance_lock(
    policy: InstancePolicy,
    dir: &Path,
) -> Result<Option<InstanceLock>, InstanceError> {
    if policy == InstancePolicy::AllowMultiple {
        return Ok(None);
    }
    let path = dir.join(LOCK_FILE_NAME);
    let io = |source| InstanceError::Io {
        path: path.clone(),
        source,
    };
    std::fs::create_dir_all(dir).map_err(io)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(io)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(InstanceLock { _file: file, path })),
        Err(TryLockError::WouldBlock) => Err(InstanceError::AlreadyRunning(path)),
        Err(TryLockError::Error(e)) => Err(io(e)),
    }
}
