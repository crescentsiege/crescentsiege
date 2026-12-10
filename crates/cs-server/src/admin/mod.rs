//! Administrative commands for `cs-server` (SRV-002, ACC-006 to ACC-008, CHA-004, CHA-008).
//!
//! The same command functions serve a stopped server and a running one. Offline, an
//! [`AdminContext`] opens the database and holds its run lock. While a server holds that lock,
//! `cs-server` sends the write commands over the status socket (SRV-031), and the server runs
//! them against a context built with [`AdminContext::live`] over its own storage queue, with an
//! [`OnlineGuard`] that keeps rename and move away from online characters.

pub mod account;
pub mod character;
pub mod moderation;
mod operator;
pub mod social;

pub use operator::OsUser;

use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cs_formats::strings::player::{NameFilter, NameRule};
use cs_formats::table::KeyRef;
use cs_formats::{terrain, zone::Zone, zone_server::ZoneServer};
use cs_pack_core::{AssetId, AssetKind, Role};
use cs_profile::engine::{fonts, terrain::TerrainSettings, zone::ZONES};
use cs_storage::{
    AccountId, AccountRules, Character, CharacterRetentionConfig, Clock, LATEST_SCHEMA_VERSION,
    MigrationReport, PasswordHashConfig, SqliteStorage, Storage, StorageConfig, StorageError, SystemClock,
    WorldId, ZoneId,
};
use thiserror::Error;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use zeroize::Zeroizing;

use crate::config::ServerConfig;
use crate::content::{self, ContentCheckReport, ContentError};
use crate::database::{DatabaseError, check_database, database_path, existing_database_uri, lock_database};

/// Maximum bytes read from stdin or a password file for a single password (ARCH-121).
const MAX_PASSWORD_INPUT_BYTES: usize = 4096;

/// Errors returned by administrative commands.
#[derive(Debug, Error)]
pub enum AdminError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    AccountRule(#[from] cs_storage::AccountRuleError),
    #[error(transparent)]
    PasswordHash(#[from] cs_storage::PasswordHashError),
    #[error(transparent)]
    Content(#[from] ContentError),
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("this character command requires --config <file> to load the release profile and content")]
    ContentRequired,
    #[error("could not load content for this character command: {0}")]
    CharacterContent(#[source] ContentError),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("ambiguous character name {name:?} in world {world} ({count} matches); specify --by-id")]
    AmbiguousCharacter {
        name: String,
        world: WorldId,
        count: usize,
    },
    #[error("invalid character name: {0}")]
    InvalidCharacterName(String),
    #[error("content check failed with {0} problem(s)")]
    ContentCheckFailed(usize),
    #[error(
        "character {name:?} is online (its account has a session); log it out before you rename or move it"
    )]
    CharacterOnline { name: String },
    /// ARCH-093 (Q-1690): the database's schema is older than this binary's, and an offline
    /// admin command never migrates. The text is the spec's.
    #[error("run `cs-server migrate` first")]
    NeedsMigration { found: u32, current: u32 },
}

impl AdminError {
    /// Whether the database is locked by another process, usually a running server, so the
    /// command should go to that server's status socket instead (SRV-002, SRV-031).
    #[must_use]
    pub const fn is_locked(&self) -> bool {
        matches!(self, Self::Database(DatabaseError::Locked(_)))
    }

    /// The exit status of `cs-server` for this error: 2 for a database that needs `migrate`
    /// first (ARCH-093, Q-1690), 4 for one that failed `migrate`'s start-up check
    /// ([`crate::database::DAMAGED_DATABASE_EXIT`]), 1 for any other.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::NeedsMigration { .. } => 2,
            Self::Database(error) => error.exit_code(),
            _ => 1,
        }
    }
}

/// Keeps characters that are online out of live renames and moves (SRV-031).
///
/// [`Self::hold`] returns a value that keeps the account offline until it is dropped, so a
/// login cannot load the character while its row changes.
pub trait OnlineGuard: Send + Sync {
    /// Reserve `account` against logins, or return [`AdminError::CharacterOnline`].
    fn hold(&self, account: AccountId, name: &str) -> Result<Box<dyn Send>, AdminError>;
}

/// Selects the database access and content needed for an offline administrative command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminCommand {
    ReadOnly,
    AccountWrite,
    Rename,
    Move(ZoneId),
    Restore,
}

#[derive(Debug)]
enum CharacterContent {
    Rename {
        rule: NameRule,
        filter: NameFilter,
    },
    Move {
        zone: ZoneId,
        bounds: Option<TerrainBounds>,
    },
    Restore,
}

#[derive(Debug)]
struct TerrainBounds {
    min: [f64; 2],
    max: [f64; 2],
}

/// The way an administrative command came, which its audit line names (SRV-002, SRV-031,
/// ACC-008): `cs-server` on a stopped server's database, or a running server's status socket
/// with the operator's uid and pid where the transport reports them (as its `ops_command`
/// line has them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandPath {
    /// An offline admin command: `cs-server` holding the database's run lock.
    Offline,
    /// A running server's status socket. A named pipe reports neither id.
    StatusSocket { uid: Option<u32>, pid: Option<i32> },
}

impl CommandPath {
    /// The operator's uid, on the status socket where the transport reports it.
    #[must_use]
    pub const fn uid(self) -> Option<u32> {
        match self {
            Self::StatusSocket { uid, .. } => uid,
            Self::Offline => None,
        }
    }

    /// The operator's process id, on the status socket where the transport reports it.
    #[must_use]
    pub const fn pid(self) -> Option<i32> {
        match self {
            Self::StatusSocket { pid, .. } => pid,
            Self::Offline => None,
        }
    }
}

impl std::fmt::Display for CommandPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Offline => "offline admin command",
            Self::StatusSocket { .. } => "status socket",
        })
    }
}

/// Shared context for administrative commands operating on server storage.
pub struct AdminContext {
    /// The database itself (offline) or a blocking adapter over the running server's storage
    /// queue (live).
    pub storage: Box<dyn Storage>,
    pub account_rules: AccountRules,
    pub password_hash: PasswordHashConfig,
    pub default_world: WorldId,
    character_content: Option<CharacterContent>,
    pub clock: Arc<dyn Clock>,
    /// The way the command came, for its audit line.
    pub path: CommandPath,
    online: Option<Box<dyn OnlineGuard>>,
    _database_lock: Option<File>,
}

impl std::fmt::Debug for AdminContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminContext")
            .field("account_rules", &self.account_rules)
            .field("default_world", &self.default_world)
            .field("character_content", &self.character_content)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl AdminContext {
    /// Opens an existing database, loading only the content the command uses.
    pub fn open(
        db_path: &Path,
        config: Option<&ServerConfig>,
        command: AdminCommand,
    ) -> Result<Self, AdminError> {
        let db_path = database_path(db_path, false)?;
        let writable = command != AdminCommand::ReadOnly;
        let database_lock = writable.then(|| lock_database(&db_path)).transpose()?;
        // ARCH-093 (Q-1690): never migrate here. A database that needs it is left as it is,
        // read only through a read-only connection; upgrading stays the one `migrate` step.
        let busy_timeout = config.map_or(StorageConfig::default().busy_timeout, |cfg| {
            cfg.storage.busy_timeout
        });
        let found = SqliteStorage::file_schema_version(&db_path, busy_timeout.max(Duration::from_secs(5)))?;
        if found < LATEST_SCHEMA_VERSION {
            return Err(AdminError::NeedsMigration {
                found,
                current: LATEST_SCHEMA_VERSION,
            });
        }
        let (retention, character_content) = match command {
            AdminCommand::ReadOnly | AdminCommand::AccountWrite => {
                (CharacterRetentionConfig::default(), None)
            }
            _ => {
                let config = config.ok_or(AdminError::ContentRequired)?;
                load_character_content(config, command).map_err(AdminError::CharacterContent)?
            }
        };
        let mut storage_cfg = config.map_or_else(StorageConfig::default, |cfg| cfg.storage_config(retention));
        if !writable {
            // Operator reads can share the running realm's database during write contention.
            storage_cfg.busy_timeout = storage_cfg.busy_timeout.max(Duration::from_secs(5));
        }
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let db = existing_database_uri(&db_path, writable);
        // Checked above: the schema is current, so nothing is left to migrate.
        let storage = SqliteStorage::open_unmigrated(db, storage_cfg, Arc::clone(&clock))?;
        Ok(Self {
            account_rules: storage.config().account_rules.clone(),
            password_hash: config.map_or_else(PasswordHashConfig::default, |cfg| cfg.login.password_hash),
            default_world: config.map_or(1, ServerConfig::default_world_id),
            character_content,
            storage: Box::new(storage),
            clock,
            path: CommandPath::Offline,
            online: None,
            _database_lock: database_lock,
        })
    }

    /// Builds a context for a command a running server received on its status socket
    /// (SRV-002, SRV-031) from the operator `uid` and `pid` where the transport reports them.
    /// `storage` must reach the server's own storage, and `online` keeps online characters
    /// out of renames and moves. Loads the content the command uses from the server's
    /// configured release.
    pub fn live(
        storage: Box<dyn Storage>,
        config: &ServerConfig,
        command: AdminCommand,
        online: Box<dyn OnlineGuard>,
        (uid, pid): (Option<u32>, Option<i32>),
    ) -> Result<Self, AdminError> {
        let character_content = match command {
            AdminCommand::ReadOnly | AdminCommand::AccountWrite => None,
            _ => {
                load_character_content(config, command)
                    .map_err(AdminError::CharacterContent)?
                    .1
            }
        };
        Ok(Self {
            storage,
            account_rules: config.login.account_rules.clone(),
            password_hash: config.login.password_hash,
            default_world: config.default_world_id(),
            character_content,
            clock: Arc::new(SystemClock),
            path: CommandPath::StatusSocket { uid, pid },
            online: Some(online),
            _database_lock: None,
        })
    }

    /// Keeps `character`'s account offline for as long as the returned value lives, when this
    /// context runs inside a live server; offline the run lock already excludes logins.
    fn hold_offline(&self, character: &Character) -> Result<Option<Box<dyn Send>>, AdminError> {
        match (&self.online, character.account_id) {
            (Some(guard), Some(account)) => guard.hold(account, &character.name).map(Some),
            _ => Ok(None),
        }
    }

    /// Returns the effective world ID, defaulting to the first configured world.
    #[must_use]
    pub fn resolve_world(&self, world: Option<WorldId>) -> WorldId {
        world.unwrap_or(self.default_world)
    }

    /// Formats the current clock time in RFC 3339 UTC for audit logs (ACC-008).
    #[must_use]
    pub fn now_rfc3339(&self) -> String {
        format_unix_utc(self.clock.now_unix_secs())
    }
}

fn load_character_content(
    config: &ServerConfig,
    command: AdminCommand,
) -> Result<(CharacterRetentionConfig, Option<CharacterContent>), ContentError> {
    let cfg = &config.content;
    let release = content::open_release(cfg)?;
    let profile = release.load_profile(cfg)?;
    let character = match command {
        AdminCommand::Rename => {
            let names = release.load_table(fonts::NAME_FILTER, &profile, &cfg.limits)?;
            let chat = if profile.bool("strings.name_filter.chat").unwrap_or(true) {
                release.load_table(fonts::CHAT_FILTER, &profile, &cfg.limits)?
            } else {
                None
            };
            Some(CharacterContent::Rename {
                rule: fonts::name_rule(&profile),
                filter: fonts::name_filter(&profile, names.as_ref(), chat.as_ref()),
            })
        }
        AdminCommand::Move(zone) => {
            let zones = release
                .load_table(ZONES, &profile, &cfg.limits)?
                .ok_or_else(|| ContentError::Validation("missing tables/zones.cstbl".to_owned()))?;
            let not_hosted = || ContentError::Validation(format!("zone {zone} is not hosted"));
            let row = zones.get(KeyRef::U32(u32::from(zone))).ok_or_else(not_hosted)?;
            let server = content::server_zone_asset(&release.resolver, &row)
                .map_err(ContentError::Validation)?
                .ok_or_else(not_hosted)?;
            ZoneServer::from_slice(&release.read_asset(&server)?)
                .map_err(|err| ContentError::Validation(format!("{server}: {err}")))?;
            let zone_asset =
                content::zone_asset(&release.resolver, &row).map_err(ContentError::Validation)?;
            let margin = TerrainSettings::from_profile(&profile).edge_margin;
            let bounds = terrain_bounds(&release, &zone_asset, margin)?;
            Some(CharacterContent::Move { zone, bounds })
        }
        AdminCommand::Restore => Some(CharacterContent::Restore),
        AdminCommand::ReadOnly | AdminCommand::AccountWrite => None,
    };
    Ok((content::retention_config(&profile), character))
}

fn terrain_bounds(
    release: &content::OpenedRelease,
    zone_id: &AssetId,
    edge_margin: Option<f64>,
) -> Result<Option<TerrainBounds>, ContentError> {
    if release
        .resolver
        .get(zone_id)
        .is_some_and(|zone| zone.entry().role == Role::Client)
    {
        return Ok(None);
    }
    let zone = Zone::from_slice(&release.read_asset(zone_id)?)
        .map_err(|err| ContentError::Validation(format!("{zone_id}: {err}")))?;
    let id: AssetId = zone
        .header
        .terrain
        .parse()
        .map_err(|err| ContentError::Validation(format!("{zone_id}: invalid terrain asset ID: {err}")))?;
    let Some(asset) = release
        .resolver
        .get(&id)
        .filter(|asset| asset.entry().role != Role::Client)
    else {
        return Ok(None);
    };
    if asset.entry().kind != AssetKind::Terrain {
        return Err(ContentError::Validation(format!(
            "{zone_id}: expected terrain at {id}"
        )));
    }
    let header = terrain::read(&release.read_asset(&id)?)
        .map_err(|err| ContentError::Validation(format!("{id}: {err}")))?
        .header;
    let cell = f64::from(header.cell_size);
    let margin = edge_margin.unwrap_or(cell);
    let side = f64::from(header.samples_per_side - 1) * cell;
    let origin = header.origin.map(f64::from);
    Ok(Some(TerrainBounds {
        min: origin.map(|v| v + margin),
        max: origin.map(|v| v + side - margin),
    }))
}

/// `cs-server backup <file>`: the checked online backup of OPS-031 (Q-1698). The exit status of
/// a copy that failed its check is 4 ([`AdminError::exit_code`]).
pub fn backup(
    db_path: &Path,
    destination: &Path,
    busy_timeout: Duration,
    out: &mut impl Write,
) -> Result<(), AdminError> {
    crate::database::backup(db_path, destination, busy_timeout)?;
    writeln!(
        out,
        "backed up and checked {} to {}",
        db_path.display(),
        destination.display()
    )?;
    Ok(())
}

/// `cs-server check-database <file>`: SQLite's full `integrity_check`, read-only (OPS-031,
/// Q-1698). Prints `ok`, or the first problems with exit status 4; an unreadable file exits 1.
pub fn check_database_file(
    path: &Path,
    busy_timeout: Duration,
    out: &mut impl Write,
) -> Result<(), AdminError> {
    Ok(crate::database::check_database_file(path, busy_timeout, out)?)
}

/// Runs numbered SQLite migrations on `db_path` (SRV-002, SRV-021, ARCH-093).
pub fn migrate(
    db_path: &Path,
    config: Option<&ServerConfig>,
    out: &mut impl Write,
) -> Result<MigrationReport, AdminError> {
    let db_path = database_path(db_path, true)?;
    let _lock = lock_database(&db_path)?;
    let storage_cfg = config.map_or_else(StorageConfig::default, |cfg| {
        cfg.storage_config(CharacterRetentionConfig::default())
    });
    // OPS-031: never migrate a damaged file; the way back is a backup.
    check_database(&db_path, storage_cfg.busy_timeout)?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let storage = SqliteStorage::open_unmigrated(db_path, storage_cfg, clock)?;
    let report = storage.migrate()?;
    if report.applied.is_empty() {
        writeln!(
            out,
            "database schema is up to date at version {}",
            report.to_version
        )?;
    } else {
        writeln!(
            out,
            "migrated database schema from version {} to {} (applied: {:?})",
            report.from_version, report.to_version, report.applied
        )?;
    }
    Ok(report)
}

/// Runs `cs-server check-content` and prints every discovered diagnostic (SRV-002, SRV-004).
pub fn run_check_content(
    config: &crate::config::ContentConfig,
    out: &mut impl Write,
) -> Result<ContentCheckReport, AdminError> {
    write_content_report(content::check_content(config)?, out)
}

/// Runs `check-content` with the war settings of a configured server.
pub fn run_check_content_with_war(
    config: &crate::config::ContentConfig,
    war: &crate::config::WarSettings,
    out: &mut impl Write,
) -> Result<ContentCheckReport, AdminError> {
    write_content_report(content::check_content_with_war(config, war)?, out)
}

fn write_content_report(
    report: ContentCheckReport,
    out: &mut impl Write,
) -> Result<ContentCheckReport, AdminError> {
    writeln!(
        out,
        "release {}/{} #{}: checked {} server-side asset(s), {} hosted zone(s), {} problem(s)",
        report.release.realm,
        report.release.channel,
        report.release.release.get(),
        report.assets_checked,
        report.zones_checked,
        report.problems.len()
    )?;
    for problem in &report.problems {
        writeln!(out, "ERROR: {problem}")?;
    }
    for warning in &report.warnings {
        writeln!(out, "WARNING: {warning}")?;
    }
    if !report.is_ok() {
        return Err(AdminError::ContentCheckFailed(report.problems.len()));
    }
    Ok(report)
}

/// Reads a password from a file or buffered reader (stdin), never from argv (SRV-002, ARCH-123).
///
/// Strips only a single trailing newline (`\n` or `\r\n`) and enforces a bounded read (ARCH-121).
pub fn read_password(
    password_file: Option<&Path>,
    stdin: &mut impl BufRead,
) -> Result<Zeroizing<String>, AdminError> {
    let mut raw = Zeroizing::new(Vec::with_capacity(MAX_PASSWORD_INPUT_BYTES + 1));
    match password_file {
        Some(path) => {
            let meta = fs::metadata(path)?;
            if !meta.is_file() {
                return Err(AdminError::InvalidArgument(format!(
                    "password file {} is not a regular file",
                    path.display()
                )));
            }
            if meta.len() > MAX_PASSWORD_INPUT_BYTES as u64 {
                return Err(AdminError::InvalidArgument(format!(
                    "password file exceeds {MAX_PASSWORD_INPUT_BYTES} bytes"
                )));
            }
            let file = File::open(path)?;
            file.take((MAX_PASSWORD_INPUT_BYTES + 1) as u64)
                .read_to_end(&mut raw)?;
        }
        None => {
            let mut limited = stdin.take((MAX_PASSWORD_INPUT_BYTES + 1) as u64);
            limited.read_until(b'\n', &mut raw)?;
        }
    }
    if raw.len() > MAX_PASSWORD_INPUT_BYTES {
        return Err(AdminError::InvalidArgument(format!(
            "password input exceeds {MAX_PASSWORD_INPUT_BYTES} bytes"
        )));
    }
    let text = std::str::from_utf8(&raw)
        .map_err(|_| AdminError::InvalidArgument("password input must be valid UTF-8".to_owned()))?;
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    Ok(Zeroizing::new(trimmed.to_owned()))
}

/// Formats UTC Unix seconds as RFC 3339 (falling back to numeric seconds if out of range).
#[must_use]
pub fn format_unix_utc(secs: i64) -> String {
    OffsetDateTime::from_unix_timestamp(secs)
        .ok()
        .and_then(|dt| dt.format(&Rfc3339).ok())
        .unwrap_or_else(|| secs.to_string())
}

#[cfg(test)]
mod tests;
