//! Persistent rollback protection per realm and channel.

use std::{
    fs::{File, OpenOptions},
    io,
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    files::{atomic_write, read_limited},
    json::{JsonObject, deserialize_objects},
    realm::{Channel, RealmId},
    release::ReleaseIdentity,
};

const MAX_HISTORY_BYTES: u64 = 4 * 1024 * 1024;
const HISTORY_FORMAT: u32 = 1;

/// Versioned local history, shared by readers and writers using the same path.
///
/// Writers lock a sibling file so concurrent acceptance cannot lower the stored maximum.
#[derive(Debug)]
pub struct ReleaseHistory {
    path: PathBuf,
    lock_path: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryFile {
    format: u32,
    #[serde(deserialize_with = "deserialize_objects")]
    entries: Vec<ReleaseIdentity>,
}

impl ReleaseHistory {
    /// Open history at a path whose parent already exists. A missing file is empty history.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, HistoryError> {
        let name = path.as_ref().file_name().ok_or(HistoryError::InvalidPath)?;
        let mut lock_name = name.to_os_string();
        lock_name.push(".lock");
        let path = std::path::absolute(path.as_ref())?;
        let lock_path = path.with_file_name(lock_name);
        let history = Self { path, lock_path };
        history.load()?;
        Ok(history)
    }

    /// Return the highest accepted number, if this realm and channel have a record.
    pub fn highest(&self, realm: &RealmId, channel: &Channel) -> Result<Option<NonZeroU64>, HistoryError> {
        Ok(self
            .load()?
            .entries
            .iter()
            .find(|entry| &entry.realm == realm && &entry.channel == channel)
            .map(|entry| entry.release))
    }

    /// Check the current snapshot. `accept` repeats the check under the write lock.
    pub fn check(&self, identity: &ReleaseIdentity) -> Result<(), HistoryError> {
        check_number(identity, self.highest(&identity.realm, &identity.channel)?)
    }

    /// Accept an already verified release, persisting a new maximum atomically.
    pub fn accept(&self, identity: &ReleaseIdentity) -> Result<(), HistoryError> {
        let _lock = self.lock_writer()?;
        let mut file = self.load()?;
        let existing = file
            .entries
            .iter_mut()
            .find(|entry| entry.realm == identity.realm && entry.channel == identity.channel);
        check_number(identity, existing.as_ref().map(|entry| entry.release))?;
        if let Some(entry) = existing {
            if entry.release == identity.release {
                return Ok(());
            }
            entry.release = identity.release;
        } else {
            file.entries.push(identity.clone());
            file.entries
                .sort_by(|left, right| history_key(left).cmp(&history_key(right)));
        }
        self.save(&file)
    }

    /// Explicitly clear the accepted number for one realm and channel.
    pub fn reset(&self, realm: &RealmId, channel: &Channel) -> Result<(), HistoryError> {
        let _lock = self.lock_writer()?;
        let mut file = self.load()?;
        let count = file.entries.len();
        file.entries
            .retain(|entry| &entry.realm != realm || &entry.channel != channel);
        if count == file.entries.len() {
            return Ok(());
        }
        self.save(&file)
    }

    fn lock_writer(&self) -> Result<File, HistoryError> {
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.lock_path)?;
        lock.lock()?;
        Ok(lock)
    }

    fn load(&self) -> Result<HistoryFile, HistoryError> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(HistoryFile {
                    format: HISTORY_FORMAT,
                    entries: Vec::new(),
                });
            }
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        read_limited(file, MAX_HISTORY_BYTES, &mut bytes)?;
        check_size(bytes.len())?;
        let JsonObject(file): JsonObject<HistoryFile> = serde_json::from_slice(&bytes)?;
        if file.format != HISTORY_FORMAT {
            return Err(HistoryError::UnsupportedFormat(file.format));
        }
        if !file
            .entries
            .is_sorted_by(|left, right| history_key(left) < history_key(right))
        {
            return Err(HistoryError::InvalidOrder);
        }
        Ok(file)
    }

    fn save(&self, file: &HistoryFile) -> Result<(), HistoryError> {
        let bytes = serde_json::to_vec(file)?;
        check_size(bytes.len())?;
        atomic_write(&self.path, &bytes)?;
        Ok(())
    }
}

fn history_key(entry: &ReleaseIdentity) -> (&RealmId, &Channel) {
    (&entry.realm, &entry.channel)
}

fn check_number(identity: &ReleaseIdentity, highest: Option<NonZeroU64>) -> Result<(), HistoryError> {
    if let Some(highest) = highest
        && identity.release < highest
    {
        return Err(HistoryError::Rollback {
            attempted: identity.clone(),
            highest,
        });
    }
    Ok(())
}

fn check_size(size: usize) -> Result<(), HistoryError> {
    if size as u64 > MAX_HISTORY_BYTES {
        return Err(HistoryError::TooLarge(size));
    }
    Ok(())
}

/// A release number was refused or its history could not be read or written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HistoryError {
    #[error("release history path must name a file")]
    InvalidPath,
    #[error("release history I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("release history is {0} bytes, exceeding 4 MiB")]
    TooLarge(usize),
    #[error("invalid release history JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported release history format {0}")]
    UnsupportedFormat(u32),
    #[error("release history entries must be unique and sorted by realm and channel")]
    InvalidOrder,
    #[error("rollback refused for {realm}/{channel}: release {release} is below accepted release {highest}", realm = .attempted.realm, channel = .attempted.channel, release = .attempted.release)]
    Rollback {
        attempted: ReleaseIdentity,
        highest: NonZeroU64,
    },
}
