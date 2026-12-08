//! Error types for storage, validation, migrations and the storage task.
//!
//! Error messages intentionally omit passwords and password hashes (ARCH-123).

use thiserror::Error;

/// Validation failures for ACC-001 account name and password rules.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AccountRuleError {
    #[error("account name length {actual} characters is outside {min}..={max}")]
    NameLength { actual: usize, min: usize, max: usize },
    #[error("account name contains disallowed character")]
    NameDisallowedChar,
    #[error("password length {actual} bytes is outside {min}..={max}")]
    PasswordLength { actual: usize, min: usize, max: usize },
    #[error("password is missing a required character class ({requirement})")]
    PasswordMissingClass { requirement: &'static str },
}

/// Errors produced by [`crate::password`] hashing and verification functions.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PasswordHashError {
    #[error("invalid Argon2id parameters: {0}")]
    InvalidParams(String),
    #[error("invalid salt length {actual} bytes (expected {min}..={max})")]
    InvalidSaltLength { actual: usize, min: usize, max: usize },
    #[error("invalid output length {actual} bytes (expected {min}..={max})")]
    InvalidOutputLength { actual: usize, min: usize, max: usize },
    #[error("failed to generate cryptographic salt")]
    SaltGenerationFailed,
    #[error("password hashing failed")]
    HashFailed,
    #[error("stored password hash is malformed")]
    InvalidStoredHash,
}

/// Errors returned by [`crate::Storage`] operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StorageError {
    #[error("database schema version {found} is newer than supported version {supported}")]
    DatabaseTooNew { found: u32, supported: u32 },

    #[error(
        "database schema metadata disagrees: PRAGMA user_version is {user_version} but schema_migrations is {migrations_version}"
    )]
    SchemaVersionMismatch {
        user_version: u32,
        migrations_version: u32,
    },

    #[error("account validation failed: {0}")]
    AccountRule(#[from] AccountRuleError),

    #[error("password hashing error: {0}")]
    PasswordHash(#[from] PasswordHashError),

    #[error("account name is already taken")]
    AccountNameTaken,

    #[error("a service secret was enrolled concurrently")]
    ServiceSecretExists,

    #[error("familiar name is already taken")]
    FamiliarNameExists,

    #[error("account not found")]
    AccountNotFound,

    #[error("invalid GM level {0} (expected 0..=3)")]
    InvalidGmLevel(u8),

    #[error("character not found")]
    CharacterNotFound,

    #[error("character is not deleted")]
    CharacterNotDeleted,

    #[error("character purge window has expired")]
    CharacterPurgeExpired,

    #[error("stale clan national-points counter")]
    StaleClanNationalPoints,

    #[error("character slot {slot} is already occupied")]
    SlotOccupied { slot: u8 },

    #[error("sealed character is from another nation")]
    SealNation,

    #[error("character name is already taken in world {world}")]
    CharacterNameTaken { world: u16 },

    #[error("character name is held in world {world} until {until}")]
    CharacterNameHeld { world: u16, until: i64 },

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("input field '{field}' is too large: {actual} bytes exceeds maximum {max} bytes")]
    InputTooLarge {
        field: &'static str,
        actual: usize,
        max: usize,
    },

    #[error("data corruption detected in storage: {0}")]
    CorruptData(String),

    #[error("storage backend error: {message}")]
    Backend { message: String, retryable: bool },
}

impl StorageError {
    /// Creates a retryable backend error (for transient I/O, lock contention or test injection).
    #[must_use]
    pub fn retryable(message: impl Into<String>) -> Self {
        Self::Backend {
            message: message.into(),
            retryable: true,
        }
    }

    /// Creates a non-retryable backend error.
    #[must_use]
    pub fn non_retryable(message: impl Into<String>) -> Self {
        Self::Backend {
            message: message.into(),
            retryable: false,
        }
    }

    /// Whether the storage task should retry a write that failed with this error (SRV-011).
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(self, Self::Backend { retryable: true, .. })
    }

    /// Whether a character name was rejected because it is already used or currently held (CHA-003).
    #[must_use]
    pub const fn is_character_name_unavailable(&self) -> bool {
        matches!(
            self,
            Self::CharacterNameTaken { .. } | Self::CharacterNameHeld { .. }
        )
    }
}

/// Immediate non-blocking enqueue errors from [`crate::StorageHandle`] (ARCH-081, SRV-011).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum EnqueueError {
    #[error("storage queue is full")]
    QueueFull,
    #[error("storage worker has shut down")]
    Closed,
    #[error("input field '{field}' is too large: {actual} bytes exceeds maximum {max} bytes")]
    InputTooLarge {
        field: &'static str,
        actual: usize,
        max: usize,
    },
}

/// Errors waiting for a reply from [`crate::StorageReply`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReplyError {
    #[error("storage worker dropped the reply channel before answering")]
    Canceled,
    #[error(transparent)]
    Storage(#[from] StorageError),
}
