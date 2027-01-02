//! Server storage for Crescent Siege (ARCH-081, ARCH-090 to ARCH-093, SRV-011, SRV-020, SRV-021).
//!
//! Provides:
//! - [`Storage`]: the durable storage interface with a [`SqliteStorage`] implementation
//!   (file-backed WAL + `synchronous = FULL`, or in-memory for tests) and [`DelayedStorage`]
//!   write-delay test hook (T-ARCH-07). No Argon2 hashing runs on the storage thread (ACC-003).
//! - [`migrations`]: numbered SQLite schema migrations that refuse databases newer than the code
//!   or with mismatched `user_version` / `schema_migrations` metadata on every open path.
//! - [`password`]: pure Argon2id password hashing functions (`hash`, `verify`, `needs_rehash`,
//!   `verify_dummy`, default 64 MiB, 3 passes, parallelism 1, 16-byte salt, 32-byte output) for the
//!   server's separate hashing pool.
//! - [`fold_name`] and [`AccountRules`]: Unicode case folding (CHA-003) and configurable account
//!   name/password validation (ACC-001).
//! - [`spawn_storage_task`]: bounded queue worker thread with non-blocking delayed retries,
//!   per-request panic containment, pre-queue size caps, and secret-free logging (ARCH-123).

pub mod castles;
pub mod clans;
pub mod clock;
pub mod error;
mod events;
pub mod rankings;
pub use events::{CharacterEvents, EventCommit, EventLog, QuestRecord, QuestStatus, UpdateQuestRecords};
pub mod arena;
pub mod familiars;
pub mod inventory;
pub mod mall;
pub mod migrations;
pub mod model;
pub mod moderation;
pub mod names;
pub mod password;
pub mod seals;
mod skills;
pub mod social;
pub mod sqlite;
pub mod storage;
pub mod task;
pub mod world;

pub use clock::{Clock, ManualClock, SECS_PER_DAY, SystemClock};
pub use error::{AccountRuleError, EnqueueError, PasswordHashError, ReplyError, StorageError};
pub use migrations::{LATEST_SCHEMA_VERSION, MIGRATIONS, Migration, MigrationReport};
pub use model::{
    Account, AccountId, AccountWithHash, Ban, CharId, Character, CharacterRetentionConfig, CharacterState,
    CharacterSummary, DEFAULT_BUSY_TIMEOUT, DEFAULT_MAX_BAN_REASON_BYTES, DEFAULT_MAX_KV_KEY_BYTES,
    DEFAULT_MAX_KV_VALUE_BYTES, DEFAULT_MAX_NAME_BYTES, DEFAULT_MAX_PASSWORD_HASH_BYTES,
    DeleteCharacterOutcome, GmLevel, NewCharacter, PurgeReport, StatValue, StorageConfig, StorageLimits,
    WorldId, ZoneId,
};
pub use names::{AccountNameRule, AccountRules, PasswordRule, fold_name, names_match};
pub use password::{
    DEFAULT_ITERATIONS, DEFAULT_MEMORY_KIB, DEFAULT_OUTPUT_LEN, DEFAULT_PARALLELISM, DEFAULT_SALT_LEN,
    EncodedPasswordHash, PasswordHashConfig, PasswordHashParams, PasswordHasher, PasswordVerifyOutcome,
};
pub use sqlite::{BackupError, DatabaseDamage, QUICK_CHECK_PROBLEMS, SqliteStorage};
pub use storage::{DelayedStorage, Storage, WriteDelayHandle};
pub use task::{
    DEFAULT_MAX_PENDING_RETRIES, StorageHandle, StorageReply, StorageTaskConfig, StorageWorker,
    spawn_storage_task,
};

pub use familiars::{FamiliarRecord, FamiliarWrite};
pub use inventory::*;

pub use skills::{Cooldown, CooldownKey, SkillPoints, SkillTimers, StatusInstance, StatusTime};

pub mod rulers;
mod war;
pub use war::{
    BattleReturn, RoomReturn, RoomRewardCommit, StoredWars, WarBoardEntry, WarBoardResult, WarCommander,
    WarCommit, WarCount, WarInstance, WarPayout, WarPhase, WarProgress, WarResult, WarReward, WarRewardItem,
    WarStanding, WarTally,
};
