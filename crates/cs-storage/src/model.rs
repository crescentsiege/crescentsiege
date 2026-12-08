//! Domain types and configuration for M5 server storage.

use std::{fmt, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{AccountRules, EncodedPasswordHash, StorageError};

/// Default SQLite `busy_timeout` (250 ms) so a single locked attempt never stalls the storage worker.
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_millis(250);

/// Default maximum byte length of a `kv_set` value (64 KiB).
pub const DEFAULT_MAX_KV_VALUE_BYTES: usize = 64 * 1024;

/// Default maximum byte length of a `kv` key.
pub const DEFAULT_MAX_KV_KEY_BYTES: usize = 256;

/// Default maximum byte length of an account or character name accepted by storage.
pub const DEFAULT_MAX_NAME_BYTES: usize = 256;

/// Default maximum byte length of an encoded PHC password hash string.
pub const DEFAULT_MAX_PASSWORD_HASH_BYTES: usize = 512;

/// Default maximum byte length of a ban reason.
pub const DEFAULT_MAX_BAN_REASON_BYTES: usize = 1024;

/// Account identifier (`accounts.id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AccountId(pub u64);

impl AccountId {
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl From<u64> for AccountId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Character identifier (`characters.id`, `CharId` in spec 32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CharId(pub u64);

impl CharId {
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl From<u64> for CharId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl fmt::Display for CharId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// World identifier (scoped on `characters` and `character_name_holds` per CHA-003/SES-005/SES-011).
pub type WorldId = u16;

/// Zone identifier (`ZoneId` in spec 32).
pub type ZoneId = u16;

/// Account privilege level (ACC-007).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum GmLevel {
    #[default]
    Player = 0,
    Helper = 1,
    GameMaster = 2,
    Administrator = 3,
}

impl GmLevel {
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

impl TryFrom<u8> for GmLevel {
    type Error = StorageError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Player),
            1 => Ok(Self::Helper),
            2 => Ok(Self::GameMaster),
            3 => Ok(Self::Administrator),
            other => Err(StorageError::InvalidGmLevel(other)),
        }
    }
}

/// Stored ban state for an account (ACC-006).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ban {
    /// Optional ban expiration in UTC Unix seconds (`None` = permanent ban).
    pub until: Option<i64>,
    /// Optional human-readable reason.
    pub reason: Option<String>,
}

impl Ban {
    /// Returns `true` if this ban is still active at `now_unix_secs`.
    #[must_use]
    pub const fn is_active_at(&self, now_unix_secs: i64) -> bool {
        match self.until {
            None => true,
            Some(until) => now_unix_secs < until,
        }
    }
}

/// Account record returned by storage (password hash is intentionally omitted, ARCH-123).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    /// Stored as entered (SRV-020).
    pub name: String,
    pub gm_level: GmLevel,
    pub ban: Option<Ban>,
    /// UTC Unix seconds.
    pub created_at: i64,
    /// UTC Unix seconds of the most recent recorded login.
    pub last_login_at: Option<i64>,
    /// Remote address of the most recent recorded login (ACC-008).
    pub last_login_ip: Option<std::net::IpAddr>,
}

impl Account {
    /// Returns `true` if the account has an active ban at `now_unix_secs`.
    #[must_use]
    pub fn is_banned_at(&self, now_unix_secs: i64) -> bool {
        self.ban
            .as_ref()
            .is_some_and(|ban| ban.is_active_at(now_unix_secs))
    }
}

/// Account record bundled with its stored PHC password hash for off-thread verification (ACC-003).
///
/// [`EncodedPasswordHash`] redacts itself in [`fmt::Debug`] so hashes never leak into logs (ARCH-123).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountWithHash {
    pub account: Account,
    pub password_hash: EncodedPasswordHash,
}

/// A single stat entry (`id` from the profile `stats` table, CHA-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatValue {
    pub id: u16,
    pub value: i32,
}

/// Character summary for `CharacterList` (SES-011, spec 32 `CharSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterSummary {
    pub id: CharId,
    pub account_id: AccountId,
    pub world: WorldId,
    pub slot: u8,
    pub name: String,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub level: u16,
    pub zone: ZoneId,
    pub appearance: Vec<u16>,
}

/// Mutable character state persisted on logout, zone change, save interval and shutdown (CHA-005).
#[derive(Debug, Clone, PartialEq)]
pub struct CharacterState {
    pub events: crate::CharacterEvents,
    pub standing: crate::WarStanding,
    pub zone: ZoneId,
    pub position: [f32; 3],
    pub heading: f32,
    pub level: u16,
    pub experience: u64,
    pub hp: u32,
    pub mp: u32,
    pub stats: Vec<StatValue>,
    pub money: u64,
    pub inventory: std::sync::Arc<[crate::InventorySlot]>,
    /// Advances when a transfer commits. Older saves cannot overwrite its inventory.
    pub item_revision: u64,
    pub skill_points: crate::SkillPoints,
    pub skill_timers: crate::SkillTimers,
    pub last_death_loss: u64,
    pub last_killer_player: bool,
}

impl Default for CharacterState {
    fn default() -> Self {
        Self {
            events: crate::CharacterEvents::default(),
            standing: crate::WarStanding::default(),
            zone: 0,
            position: [0.0, 0.0, 0.0],
            heading: 0.0,
            level: 1,
            experience: 0,
            hp: 0,
            mp: 0,
            stats: Vec::new(),
            money: 0,
            inventory: Default::default(),
            item_revision: 0,
            skill_points: Default::default(),
            skill_timers: Default::default(),
            last_death_loss: 0,
            last_killer_player: false,
        }
    }
}

/// Parameters for creating a new character (SES-012, CHA-002, CHA-005).
#[derive(Debug, Clone, PartialEq)]
pub struct NewCharacter {
    pub account_id: AccountId,
    pub world: WorldId,
    pub slot: u8,
    pub name: String,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub appearance: Vec<u16>,
    pub state: CharacterState,
}

/// Full character record stored in `characters` (SRV-020 M5 columns).
#[derive(Debug, Clone, PartialEq)]
pub struct Character {
    pub id: CharId,
    /// `None` when a character is sealed in a later milestone (CHA-009).
    pub account_id: Option<AccountId>,
    pub world: WorldId,
    /// `None` when a character is sealed in a later milestone (CHA-009).
    pub slot: Option<u8>,
    /// Stored as entered (SRV-020).
    pub name: String,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub appearance: Vec<u16>,
    pub state: CharacterState,
    /// UTC Unix seconds when soft-deleted (`None` = active, CHA-004).
    pub deleted_at: Option<i64>,
    /// UTC Unix seconds.
    pub created_at: i64,
    /// UTC Unix seconds.
    pub last_saved_at: i64,
    /// Inventory serials also present in storage, reported on full load.
    pub storage_serial_conflicts: Vec<u64>,
    /// Character ids on the stored CSS-101 block list, populated on full load.
    pub blocked_characters: Vec<CharId>,
}

impl Character {
    /// Returns `true` if the character is soft-deleted (CHA-004).
    #[must_use]
    pub const fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    /// Builds a [`CharacterSummary`] if this character is active and slotted.
    #[must_use]
    pub fn summary(&self) -> Option<CharacterSummary> {
        if self.deleted_at.is_some() {
            return None;
        }
        Some(CharacterSummary {
            id: self.id,
            account_id: self.account_id?,
            world: self.world,
            slot: self.slot?,
            name: self.name.clone(),
            nation: self.nation,
            race: self.race,
            class: self.class,
            level: self.state.level,
            zone: self.state.zone,
            appearance: self.appearance.clone(),
        })
    }
}

/// Outcome of soft-deleting a character (CHA-003, CHA-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteCharacterOutcome {
    /// UTC Unix seconds when the character was marked deleted.
    pub deleted_at: i64,
    /// UTC Unix seconds until the deleted character's name is held (`None` if hold is 0 days).
    pub name_held_until: Option<i64>,
}

/// Counts returned by [`crate::Storage::purge_expired`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PurgeReport {
    pub purged_characters: u64,
    pub purged_name_holds: u64,
}

/// Retention windows for character names and soft-deleted characters (CHA-003, CHA-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharacterRetentionConfig {
    /// Days to hold a deleted or renamed character's name (`characters.name_hold_days`, default 7).
    pub name_hold_days: u32,
    /// Days to keep a soft-deleted character row before purge (`characters.purge_days`, default 30).
    pub purge_days: u32,
}

impl Default for CharacterRetentionConfig {
    fn default() -> Self {
        Self {
            name_hold_days: 7,
            purge_days: 30,
        }
    }
}

/// Configurable input size limits enforced before queueing and inside storage backends (ARCH-121).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageLimits {
    /// Maximum UTF-8 byte length for account or character names.
    pub max_name_bytes: usize,
    /// Maximum byte length for encoded PHC password hash strings.
    pub max_password_hash_bytes: usize,
    /// Maximum byte length for `kv` keys.
    pub max_kv_key_bytes: usize,
    /// Maximum byte length for `kv` values (default 64 KiB).
    pub max_kv_value_bytes: usize,
    /// Maximum byte length for ban reasons.
    pub max_ban_reason_bytes: usize,
}

impl Default for StorageLimits {
    fn default() -> Self {
        Self {
            max_name_bytes: DEFAULT_MAX_NAME_BYTES,
            max_password_hash_bytes: DEFAULT_MAX_PASSWORD_HASH_BYTES,
            max_kv_key_bytes: DEFAULT_MAX_KV_KEY_BYTES,
            max_kv_value_bytes: DEFAULT_MAX_KV_VALUE_BYTES,
            max_ban_reason_bytes: DEFAULT_MAX_BAN_REASON_BYTES,
        }
    }
}

/// Top-level configuration for a storage backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageConfig {
    pub account_rules: AccountRules,
    pub retention: CharacterRetentionConfig,
    /// SQLite busy timeout per attempt (default 250 ms).
    pub busy_timeout: Duration,
    /// Input size limits enforced by storage.
    pub limits: StorageLimits,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            account_rules: AccountRules::default(),
            retention: CharacterRetentionConfig::default(),
            busy_timeout: DEFAULT_BUSY_TIMEOUT,
            limits: StorageLimits::default(),
        }
    }
}
