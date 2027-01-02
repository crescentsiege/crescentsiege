//! SQLite implementation of [`crate::Storage`] (ARCH-090, ARCH-091, ARCH-093, SRV-020, SRV-021).
//!
//! No Argon2 hashing runs inside this module (ACC-003, SRV-011): callers pass pre-encoded
//! [`EncodedPasswordHash`] values computed on the server's separate hashing pool.

mod arena;
mod castles;
#[cfg(test)]
mod character_tests;
#[cfg(test)]
mod clan_tests;
mod clans;
mod events;
mod familiars;
#[cfg(test)]
mod fixture_tests;
mod integrity;
mod inventory;
#[cfg(test)]
mod item_tests;
mod mall;
mod moderation;
mod names;
#[cfg(test)]
mod ranking_tests;
mod rankings;
#[cfg(test)]
mod realm_tests;
mod rulers;
mod seals;
mod skills;
mod social;
#[cfg(test)]
mod social_tests;
mod war;
#[cfg(test)]
mod war_tests;
mod world;
#[cfg(test)]
mod world_tests;

pub use integrity::{BackupError, DatabaseDamage, QUICK_CHECK_PROBLEMS};

use std::{
    fmt,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior,
    backup::{Backup, StepResult},
    ffi, params,
};
use tracing::{debug, error, warn};

use crate::{
    Account, AccountId, AccountWithHash, Ban, CharId, Character, CharacterState, CharacterSummary, Clock,
    DelayedStorage, DeleteCharacterOutcome, EncodedPasswordHash, GmLevel, MigrationReport, NewCharacter,
    PurgeReport, SECS_PER_DAY, StatValue, Storage, StorageConfig, StorageError, StorageLimits, SystemClock,
    WorldId, ZoneId, fold_name, migrations,
};

/// SQLite-backed durable storage implementation (file-backed or in-memory).
pub struct SqliteStorage {
    conn: Mutex<Connection>,
    config: StorageConfig,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for SqliteStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteStorage")
            .field("config", &self.config)
            .field("clock", &self.clock)
            .finish_non_exhaustive()
    }
}

impl SqliteStorage {
    /// Opens a file-backed SQLite database, configures WAL + `synchronous = FULL` durability
    /// (ARCH-091), checks schema compatibility, and runs pending migrations (ARCH-093).
    pub fn open(
        path: impl AsRef<Path>,
        config: StorageConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, StorageError> {
        let mut conn = Connection::open(path).map_err(map_sqlite_err)?;
        configure_connection(&conn, true, config.busy_timeout)?;
        migrations::run_migrations(&mut conn, clock.now_unix_secs())?;
        Ok(Self::from_connection(conn, config, clock))
    }

    /// Opens a file-backed SQLite database using [`SystemClock`] and default [`StorageConfig`].
    pub fn open_default(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        Self::open(path, StorageConfig::default(), Arc::new(SystemClock))
    }

    /// Opens an in-memory SQLite database (ARCH-003, ARCH-090) and runs pending migrations.
    pub fn open_in_memory(config: StorageConfig, clock: Arc<dyn Clock>) -> Result<Self, StorageError> {
        let mut conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        configure_connection(&conn, false, config.busy_timeout)?;
        migrations::run_migrations(&mut conn, clock.now_unix_secs())?;
        Ok(Self::from_connection(conn, config, clock))
    }

    /// Opens the shared in-memory SQLite database `name` and runs pending migrations. Every
    /// storage of this process opened with the same `name` sees the same database, which lives
    /// while at least one of them is open: a test can keep one open, stop a server and start
    /// another on the same data (a restart) without a database file (specs/60 TST-007).
    pub fn open_shared_in_memory(
        name: &str,
        config: StorageConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, StorageError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Connection::open_with_flags(format!("file:{name}?mode=memory&cache=shared"), flags)
            .map_err(map_sqlite_err)?;
        configure_connection(&conn, false, config.busy_timeout)?;
        migrations::run_migrations(&mut conn, clock.now_unix_secs())?;
        Ok(Self::from_connection(conn, config, clock))
    }

    /// Opens an in-memory SQLite database with default configuration and [`SystemClock`].
    pub fn open_in_memory_default() -> Result<Self, StorageError> {
        Self::open_in_memory(StorageConfig::default(), Arc::new(SystemClock))
    }

    /// Opens a file-backed SQLite database without automatically running migrations.
    ///
    /// Still verifies schema compatibility (ARCH-093): refuses databases newer than the code or
    /// with mismatched `user_version` / `schema_migrations` metadata.
    pub fn open_unmigrated(
        path: impl AsRef<Path>,
        config: StorageConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, StorageError> {
        let conn = Connection::open(path).map_err(map_sqlite_err)?;
        configure_connection(&conn, true, config.busy_timeout)?;
        let _ = migrations::verify_schema_compatible(&conn)?;
        Ok(Self::from_connection(conn, config, clock))
    }

    /// Opens an in-memory SQLite database without automatically running migrations.
    ///
    /// Still verifies schema compatibility (ARCH-093).
    pub fn open_in_memory_unmigrated(
        config: StorageConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        configure_connection(&conn, false, config.busy_timeout)?;
        let _ = migrations::verify_schema_compatible(&conn)?;
        Ok(Self::from_connection(conn, config, clock))
    }

    fn from_connection(conn: Connection, config: StorageConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            conn: Mutex::new(conn),
            config,
            clock,
        }
    }

    /// Runs pending schema migrations on this connection (ARCH-093, SRV-021).
    pub fn migrate(&self) -> Result<MigrationReport, StorageError> {
        let mut conn = self.lock_conn()?;
        migrations::run_migrations(&mut conn, self.clock.now_unix_secs())
    }

    /// Returns the database's current schema version.
    pub fn schema_version(&self) -> Result<u32, StorageError> {
        let conn = self.lock_conn()?;
        migrations::current_schema_version(&conn)
    }

    /// The schema version of the existing database file at `path`, read through a read-only
    /// connection that writes nothing to the file (ARCH-093, Q-1690): an offline admin command
    /// checks it before it opens the database. Refuses as every open path does: a database
    /// newer than this code knows, or one whose two version records disagree.
    pub fn file_schema_version(path: &Path, busy_timeout: Duration) -> Result<u32, StorageError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(map_sqlite_err)?;
        configure_connection(&conn, false, busy_timeout)?;
        migrations::verify_schema_compatible(&conn)
    }

    /// Copies a consistent snapshot of an existing database to a new file (OPS-031).
    ///
    /// The source uses a separate read-only connection, so the server can still commit WAL
    /// writes. Neither the live server lock nor a migration is needed. The copy is written under
    /// a temporary name in the destination's directory and checked with the full
    /// `PRAGMA integrity_check`; only a copy that passes is renamed to `destination`, which it
    /// never replaces. A copy that fails is deleted and the error is
    /// [`BackupError::Damaged`], so a published backup is always a checked one (Q-1698).
    pub fn backup(source: &Path, destination: &Path, busy_timeout: Duration) -> Result<(), BackupError> {
        let mut source = Connection::open_with_flags(
            source,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(BackupError::sqlite)?;
        configure_connection(&source, false, busy_timeout)?;

        // Keep the schema check and backup on the same read snapshot.
        let snapshot = source.transaction().map_err(BackupError::sqlite)?;
        migrations::verify_schema_compatible(&snapshot)?;
        let directory = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let io_error =
            |err| StorageError::non_retryable(format!("backup to {}: {err}", destination.display()));
        // Deleted when dropped: on every early return below, a failed check among them.
        let output = tempfile::Builder::new()
            .prefix(".cs-backup-")
            .suffix(".tmp")
            .tempfile_in(directory)
            .map_err(io_error)?;
        let mut target = Connection::open_with_flags(
            output.path(),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(map_sqlite_err)?;
        configure_connection(&target, false, busy_timeout)?;
        {
            let backup = Backup::new(&snapshot, &mut target).map_err(BackupError::sqlite)?;
            if backup.step(-1).map_err(BackupError::sqlite)? != StepResult::Done {
                return Err(StorageError::retryable("SQLite backup could not complete the snapshot").into());
            }
        }
        snapshot.commit().map_err(map_sqlite_err)?;
        if let Some(damage) =
            integrity::run_check(&target, integrity::Check::Full).map_err(BackupError::sqlite)?
        {
            return Err(BackupError::Damaged(damage));
        }
        target.close().map_err(|(_, err)| map_sqlite_err(err))?;
        output.as_file().sync_all().map_err(io_error)?;
        output
            .persist_noclobber(destination)
            .map_err(|err| io_error(err.error))?;
        Ok(())
    }

    /// Wraps this storage in a [`DelayedStorage`] test hook that slows every write by `delay` (T-ARCH-07).
    #[must_use]
    pub fn with_write_delay(self, delay: Duration) -> DelayedStorage<Self> {
        DelayedStorage::new(self, delay)
    }

    /// Returns the active [`StorageConfig`].
    #[must_use]
    pub const fn config(&self) -> &StorageConfig {
        &self.config
    }

    /// Recovers from a poisoned mutex (e.g. after a caught panic mid-request), clearing poison
    /// and rolling back any transaction left open on the SQLite connection.
    fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        match self.conn.lock() {
            Ok(guard) => Ok(guard),
            Err(poisoned) => {
                let guard = poisoned.into_inner();
                self.conn.clear_poison();
                if !guard.is_autocommit() {
                    warn!("recovering poisoned SQLite connection: rolling back open transaction");
                    if let Err(err) = guard.execute_batch("ROLLBACK") {
                        error!(
                            error = %err,
                            "failed to roll back open transaction while recovering poisoned SQLite connection"
                        );
                        return Err(map_sqlite_err(err));
                    }
                }
                Ok(guard)
            }
        }
    }
}

fn configure_connection(
    conn: &Connection,
    enable_wal: bool,
    busy_timeout: Duration,
) -> Result<(), StorageError> {
    let busy_ms = i64::try_from(busy_timeout.as_millis()).unwrap_or(i64::MAX);
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(map_sqlite_err)?;
    conn.pragma_update(None, "busy_timeout", busy_ms)
        .map_err(map_sqlite_err)?;
    if enable_wal {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(map_sqlite_err)?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(map_sqlite_err)?;
    }
    Ok(())
}

impl SqliteStorage {
    fn delete_character_with_clan(
        &self,
        id: CharId,
        change: Option<&crate::clans::Change>,
    ) -> Result<(DeleteCharacterOutcome, Vec<crate::clans::Pending>), StorageError> {
        let raw_id = i64_from_u64(id.0, "char_id")?;
        let now = self.clock.now_unix_secs();
        let hold_days = self.config.retention.name_hold_days;

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;

        let existing: Option<(i64, String, Option<i64>, Option<i64>)> = tx
            .query_row(
                "SELECT world, name_folded, slot, deleted_at FROM characters WHERE id = ?1",
                params![raw_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(map_sqlite_err)?;

        let Some((world, name_folded, slot, deleted_at)) = existing else {
            return Err(StorageError::CharacterNotFound);
        };
        // Already deleted, or sealed (CHA-009: a sealed character has no slot and cannot be deleted).
        if deleted_at.is_some() || slot.is_none() {
            return Err(StorageError::CharacterNotFound);
        }

        let pending = if let Some(change) = change {
            let clan: Option<u32> = tx
                .query_row(
                    "SELECT clan FROM clan_members WHERE character = ?",
                    [raw_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if clan != Some(change.clan.id) || !change.remove.contains(&id) {
                return Err(StorageError::non_retryable(
                    "clan membership changed before deletion",
                ));
            }
            clans::write_change(&tx, change)?
        } else {
            Vec::new()
        };

        tx.execute(
            "UPDATE characters SET deleted_at = ?1, last_saved_at = ?1 WHERE id = ?2",
            params![now, raw_id],
        )
        .map_err(map_sqlite_err)?;

        for table in ["inventory", "storage"] {
            tx.execute(
                &format!(
                    "DELETE FROM {table} WHERE serial IN (SELECT serial FROM familiars WHERE holder = ?1)"
                ),
                [raw_id],
            )
            .map_err(map_sqlite_err)?;
        }
        tx.execute("DELETE FROM familiars WHERE holder = ?1", [raw_id])
            .map_err(map_sqlite_err)?;

        tx.execute("DELETE FROM friends WHERE character = ?1 OR other = ?1", [raw_id])
            .map_err(map_sqlite_err)?;
        tx.execute("DELETE FROM blocks WHERE character = ?1 OR other = ?1", [raw_id])
            .map_err(map_sqlite_err)?;

        let name_held_until = if hold_days > 0 {
            let until = now.saturating_add(i64::from(hold_days).saturating_mul(SECS_PER_DAY));
            tx.execute(
                "INSERT OR REPLACE INTO character_name_holds (world, name_folded, held_until, character_id)
                 VALUES (?1, ?2, ?3, ?4)",
                params![world, name_folded, until, raw_id],
            )
            .map_err(map_sqlite_err)?;
            Some(until)
        } else {
            None
        };

        tx.commit().map_err(map_sqlite_err)?;
        Ok((
            DeleteCharacterOutcome {
                deleted_at: now,
                name_held_until,
            },
            pending,
        ))
    }
}

impl SqliteStorage {
    fn rename_character_in(
        &self,
        tx: &Transaction<'_>,
        id: CharId,
        new_name: &str,
        source: crate::world::NameSource,
    ) -> Result<Character, StorageError> {
        check_max_len("name", new_name.len(), self.config.limits.max_name_bytes)?;
        validate_character_name_non_empty(new_name)?;
        let raw_id = i64_from_u64(id.0, "char_id")?;
        let new_folded = fold_name(new_name);
        let now = self.clock.now_unix_secs();
        let hold_days = self.config.retention.name_hold_days;

        let mut character = tx
            .query_row(
                "SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                        level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                        money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
                 FROM characters
                 WHERE id = ?1 AND deleted_at IS NULL",
                params![raw_id],
                row_to_character,
            )
            .optional()
            .map_err(map_sqlite_err)?
            .transpose()?
            .ok_or(StorageError::CharacterNotFound)?;

        let old_folded = fold_name(&character.name);
        let world_i64 = i64::from(character.world);

        if new_folded != old_folded {
            let name_taken: bool = tx
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM characters
                        WHERE world = ?1 AND name_folded = ?2 AND deleted_at IS NULL
                    )",
                    params![world_i64, new_folded],
                    |row| row.get(0),
                )
                .map_err(map_sqlite_err)?;
            if name_taken {
                return Err(StorageError::CharacterNameTaken {
                    world: character.world,
                });
            }

            // CHA-003: a hold does not block the character it belongs to (e.g. renaming back to
            // its own previously held name), only everyone else until expiry.
            let held_until: Option<i64> = tx
                .query_row(
                    "SELECT held_until FROM character_name_holds
                     WHERE world = ?1 AND name_folded = ?2 AND held_until > ?3
                       AND (character_id IS NULL OR character_id != ?4)",
                    params![world_i64, new_folded, now, raw_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if let Some(until) = held_until {
                return Err(StorageError::CharacterNameHeld {
                    world: character.world,
                    until,
                });
            }

            // Clear any hold on `new_folded` owned by this character (if renaming back to it).
            tx.execute(
                "DELETE FROM character_name_holds
                 WHERE world = ?1 AND name_folded = ?2 AND character_id = ?3",
                params![world_i64, new_folded, raw_id],
            )
            .map_err(map_sqlite_err)?;

            if hold_days > 0 {
                let until = now.saturating_add(i64::from(hold_days).saturating_mul(SECS_PER_DAY));
                tx.execute(
                    "INSERT OR REPLACE INTO character_name_holds (world, name_folded, held_until, character_id)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![world_i64, old_folded, until, raw_id],
                )
                .map_err(map_sqlite_err)?;
            }
        }

        let update_res = tx.execute(
            "UPDATE characters SET name = ?1, name_folded = ?2, last_saved_at = ?3 WHERE id = ?4",
            params![new_name, new_folded, now, raw_id],
        );
        if let Err(err) = update_res {
            if is_character_name_unique_violation(&err) {
                return Err(StorageError::CharacterNameTaken {
                    world: character.world,
                });
            }
            return Err(map_sqlite_err(err));
        }
        tx.execute(
            "UPDATE letters SET sender_name = ?1 WHERE sender = ?2",
            params![new_name, raw_id],
        )
        .map_err(map_sqlite_err)?;
        names::record(
            tx,
            character.world,
            crate::world::NameSubject::Character(id),
            &character.name,
            new_name,
            now,
            source,
        )?;
        character.name = new_name.to_owned();
        character.last_saved_at = now;
        Ok(character)
    }
}

impl Storage for SqliteStorage {
    fn create_account(
        &self,
        name: &str,
        password_hash: &EncodedPasswordHash,
    ) -> Result<Account, StorageError> {
        check_max_len("name", name.len(), self.config.limits.max_name_bytes)?;
        check_max_len(
            "password_hash",
            password_hash.as_phc().len(),
            self.config.limits.max_password_hash_bytes,
        )?;
        self.config.account_rules.validate_name(name)?;
        let folded = fold_name(name);
        let now = self.clock.now_unix_secs();

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;

        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE name_folded = ?1)",
                params![folded],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if exists {
            return Err(StorageError::AccountNameTaken);
        }

        let insert_res = tx.execute(
            "INSERT INTO accounts (name, name_folded, password_hash, gm_level, banned, created_at)
             VALUES (?1, ?2, ?3, 0, 0, ?4)",
            params![name, folded, password_hash.as_phc(), now],
        );
        if let Err(err) = insert_res {
            if is_account_name_unique_violation(&err) {
                return Err(StorageError::AccountNameTaken);
            }
            return Err(map_sqlite_err(err));
        }

        let id = u64_from_i64(tx.last_insert_rowid(), "accounts.id")?;
        tx.commit().map_err(map_sqlite_err)?;
        debug!(account_id = id, "created account");

        Ok(Account {
            id: AccountId(id),
            name: name.to_owned(),
            gm_level: GmLevel::Player,
            ban: None,
            created_at: now,
            last_login_at: None,
            last_login_ip: None,
        })
    }

    fn get_account_by_name(&self, name: &str) -> Result<Option<Account>, StorageError> {
        check_max_len("name", name.len(), self.config.limits.max_name_bytes)?;
        // Validate against ACC-001 before folding so non-ASCII spellings (e.g. U+212A KELVIN SIGN)
        // never match an ASCII account.
        if self.config.account_rules.validate_name(name).is_err() {
            return Ok(None);
        }
        let folded = fold_name(name);
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, gm_level, banned, ban_until, ban_reason, created_at, last_login_at, last_login_ip
             FROM accounts
             WHERE name_folded = ?1",
            params![folded],
            row_to_account,
        )
        .optional()
        .map_err(map_sqlite_err)?
        .transpose()
    }

    fn get_account_with_hash_by_name(&self, name: &str) -> Result<Option<AccountWithHash>, StorageError> {
        check_max_len("name", name.len(), self.config.limits.max_name_bytes)?;
        if self.config.account_rules.validate_name(name).is_err() {
            return Ok(None);
        }
        let folded = fold_name(name);
        let conn = self.lock_conn()?;
        let row_opt: Option<(Result<Account, StorageError>, String)> = conn
            .query_row(
                "SELECT id, name, gm_level, banned, ban_until, ban_reason, created_at, last_login_at, last_login_ip, password_hash
                 FROM accounts
                 WHERE name_folded = ?1",
                params![folded],
                |row| {
                    let account = row_to_account(row)?;
                    let hash: String = row.get(9)?;
                    Ok((account, hash))
                },
            )
            .optional()
            .map_err(map_sqlite_err)?;

        match row_opt {
            None => Ok(None),
            Some((account_res, raw_hash)) => {
                let account = account_res?;
                let password_hash = EncodedPasswordHash::from_phc(raw_hash)?;
                Ok(Some(AccountWithHash {
                    account,
                    password_hash,
                }))
            }
        }
    }

    fn get_account_by_id(&self, id: AccountId) -> Result<Option<Account>, StorageError> {
        let raw_id = i64_from_u64(id.0, "account_id")?;
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, gm_level, banned, ban_until, ban_reason, created_at, last_login_at, last_login_ip
             FROM accounts
             WHERE id = ?1",
            params![raw_id],
            row_to_account,
        )
        .optional()
        .map_err(map_sqlite_err)?
        .transpose()
    }

    fn get_account_password_hash(&self, id: AccountId) -> Result<Option<EncodedPasswordHash>, StorageError> {
        let raw_id = i64_from_u64(id.0, "account_id")?;
        let conn = self.lock_conn()?;
        let stored: Option<String> = conn
            .query_row(
                "SELECT password_hash FROM accounts WHERE id = ?1",
                params![raw_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        stored
            .map(|raw| EncodedPasswordHash::from_phc(raw).map_err(StorageError::from))
            .transpose()
    }

    fn set_password_hash(&self, id: AccountId, new_hash: &EncodedPasswordHash) -> Result<(), StorageError> {
        check_max_len(
            "password_hash",
            new_hash.as_phc().len(),
            self.config.limits.max_password_hash_bytes,
        )?;
        let raw_id = i64_from_u64(id.0, "account_id")?;

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let updated = tx
            .execute(
                "UPDATE accounts SET password_hash = ?1 WHERE id = ?2",
                params![new_hash.as_phc(), raw_id],
            )
            .map_err(map_sqlite_err)?;
        if updated == 0 {
            return Err(StorageError::AccountNotFound);
        }
        tx.commit().map_err(map_sqlite_err)?;
        debug!(account_id = id.0, "updated account password hash");
        Ok(())
    }

    fn compare_and_set_password_hash(
        &self,
        id: AccountId,
        old_hash: &EncodedPasswordHash,
        new_hash: &EncodedPasswordHash,
    ) -> Result<bool, StorageError> {
        check_max_len(
            "password_hash",
            old_hash.as_phc().len(),
            self.config.limits.max_password_hash_bytes,
        )?;
        check_max_len(
            "password_hash",
            new_hash.as_phc().len(),
            self.config.limits.max_password_hash_bytes,
        )?;
        let raw_id = i64_from_u64(id.0, "account_id")?;

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let updated = tx
            .execute(
                "UPDATE accounts SET password_hash = ?1 WHERE id = ?2 AND password_hash = ?3",
                params![new_hash.as_phc(), raw_id, old_hash.as_phc()],
            )
            .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        if updated > 0 {
            debug!(account_id = id.0, "compare-and-set upgraded password hash");
        }
        Ok(updated > 0)
    }

    fn ban_account(
        &self,
        id: AccountId,
        until: Option<i64>,
        reason: Option<&str>,
    ) -> Result<(), StorageError> {
        if let Some(reason_str) = reason {
            check_max_len(
                "ban_reason",
                reason_str.len(),
                self.config.limits.max_ban_reason_bytes,
            )?;
        }
        let raw_id = i64_from_u64(id.0, "account_id")?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        // GM-012: the history row names no author; the operator's command and the GM's go
        // through `moderation::Action::Ban`, which does.
        let stamp = (self.clock.now_unix_secs(), None);
        if !moderation::write_ban(&tx, raw_id, Some((until, reason)), stamp)? {
            return Err(StorageError::AccountNotFound);
        }
        tx.commit().map_err(map_sqlite_err)?;
        debug!(account_id = id.0, until = ?until, "banned account");
        Ok(())
    }

    fn unban_account(&self, id: AccountId) -> Result<(), StorageError> {
        let raw_id = i64_from_u64(id.0, "account_id")?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let stamp = (self.clock.now_unix_secs(), None);
        if !moderation::write_ban(&tx, raw_id, None, stamp)? {
            return Err(StorageError::AccountNotFound);
        }
        tx.commit().map_err(map_sqlite_err)?;
        debug!(account_id = id.0, "unbanned account");
        Ok(())
    }

    fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<(), StorageError> {
        let raw_id = i64_from_u64(id.0, "account_id")?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let updated = tx
            .execute(
                "UPDATE accounts SET gm_level = ?1 WHERE id = ?2",
                params![i64::from(level.as_u8()), raw_id],
            )
            .map_err(map_sqlite_err)?;
        if updated == 0 {
            return Err(StorageError::AccountNotFound);
        }
        tx.commit().map_err(map_sqlite_err)?;
        debug!(account_id = id.0, gm_level = level.as_u8(), "updated GM level");
        Ok(())
    }

    fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, name, gm_level, banned, ban_until, ban_reason, created_at, last_login_at, last_login_ip
                 FROM accounts
                 ORDER BY id ASC",
            )
            .map_err(map_sqlite_err)?;
        let rows = stmt.query_map([], row_to_account).map_err(map_sqlite_err)?;
        let mut accounts = Vec::new();
        for row in rows {
            accounts.push(row.map_err(map_sqlite_err)??);
        }
        Ok(accounts)
    }

    fn record_last_login(&self, id: AccountId, ip: std::net::IpAddr) -> Result<i64, StorageError> {
        let raw_id = i64_from_u64(id.0, "account_id")?;
        let now = self.clock.now_unix_secs();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let updated = tx
            .execute(
                "UPDATE accounts SET last_login_at = ?1, last_login_ip = ?3 WHERE id = ?2",
                params![now, raw_id, ip.to_string()],
            )
            .map_err(map_sqlite_err)?;
        if updated == 0 {
            return Err(StorageError::AccountNotFound);
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(now)
    }

    fn create_character(&self, character: &NewCharacter) -> Result<Character, StorageError> {
        check_max_len("name", character.name.len(), self.config.limits.max_name_bytes)?;
        validate_character_name_non_empty(&character.name)?;
        validate_character_state(&character.state)?;
        let account_id_i64 = i64_from_u64(character.account_id.0, "account_id")?;
        let experience_i64 = i64_from_u64(character.state.experience, "experience")?;
        let money_i64 = i64_from_u64(character.state.money, "money")?;
        let appearance_json = serialize_json(&character.appearance, "appearance")?;
        let stats_json = serialize_json(&character.state.stats, "stats")?;
        let folded = fold_name(&character.name);
        let now = self.clock.now_unix_secs();

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;

        let account_exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE id = ?1)",
                params![account_id_i64],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if !account_exists {
            return Err(StorageError::AccountNotFound);
        }

        let slot_occupied: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM characters
                    WHERE account_id = ?1 AND world = ?2 AND slot = ?3 AND deleted_at IS NULL
                )",
                params![
                    account_id_i64,
                    i64::from(character.world),
                    i64::from(character.slot)
                ],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if slot_occupied {
            return Err(StorageError::SlotOccupied { slot: character.slot });
        }

        let name_taken: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM characters
                    WHERE world = ?1 AND name_folded = ?2 AND deleted_at IS NULL
                )",
                params![i64::from(character.world), folded],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if name_taken {
            return Err(StorageError::CharacterNameTaken {
                world: character.world,
            });
        }

        let held_until: Option<i64> = tx
            .query_row(
                "SELECT held_until FROM character_name_holds
                 WHERE world = ?1 AND name_folded = ?2 AND held_until > ?3",
                params![i64::from(character.world), folded, now],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if let Some(until) = held_until {
            return Err(StorageError::CharacterNameHeld {
                world: character.world,
                until,
            });
        }

        let insert_res = tx.execute(
            "INSERT INTO characters (
                world, account_id, slot, name, name_folded, nation, race, class,
                appearance, level, experience, zone, pos_x, pos_y, pos_z, heading,
                hp, mp, stats, money, deleted_at, created_at, last_saved_at, last_death_loss, last_killer_player, bind_zone, bind_id,
                points, points_month, points_month_period, title, standing_flags
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20, NULL, ?21, ?21, ?22, ?23, ?24, ?25,
                ?26, ?27, ?28, ?29, ?30
            )",
            params![
                i64::from(character.world),
                account_id_i64,
                i64::from(character.slot),
                character.name,
                folded,
                i64::from(character.nation),
                i64::from(character.race),
                i64::from(character.class),
                appearance_json,
                i64::from(character.state.level),
                experience_i64,
                i64::from(character.state.zone),
                f64::from(character.state.position[0]),
                f64::from(character.state.position[1]),
                f64::from(character.state.position[2]),
                f64::from(character.state.heading),
                i64::from(character.state.hp),
                i64::from(character.state.mp),
                stats_json,
                money_i64,
                now,
                i64::from_ne_bytes(character.state.last_death_loss.to_ne_bytes()),
                character.state.last_killer_player,
                character.state.events.bind.map(|(zone, _)| zone),
                character.state.events.bind.map(|(_, id)| id),
                // CHA-002 (Q-2084): the starting national points; the standing is stored as given,
                // so the returned character matches its row.
                character.state.standing.points,
                character.state.standing.points_month,
                character.state.standing.month_period,
                character.state.standing.title,
                character.state.standing.standing_flags,
            ],
        );
        if let Err(err) = insert_res {
            if is_character_name_unique_violation(&err) {
                return Err(StorageError::CharacterNameTaken {
                    world: character.world,
                });
            }
            if is_character_slot_unique_violation(&err) {
                return Err(StorageError::SlotOccupied { slot: character.slot });
            }
            return Err(map_sqlite_err(err));
        }

        let raw_id = tx.last_insert_rowid();
        inventory::insert_inventory(&tx, raw_id, &character.state.inventory)?;
        skills::write_points(&tx, raw_id, &character.state.skill_points)?;
        skills::write_timers(&tx, raw_id, &character.state.skill_timers)?;
        let id = u64_from_i64(raw_id, "characters.id")?;
        let starter_log: Vec<_> = character
            .state
            .inventory
            .iter()
            .map(|slot| crate::ItemLogEntry {
                time: now,
                kind: crate::ItemLogKind::Script,
                item: Some(slot.item.clone()),
                related_serial: None,
                from: None,
                to: Some(crate::ItemParty::Character {
                    id: CharId(id),
                    name: character.name.clone(),
                }),
                zone: character.state.zone,
                money: 0,
            })
            .collect();
        inventory::insert_log(&tx, &starter_log)?;
        tx.commit().map_err(map_sqlite_err)?;

        Ok(Character {
            id: CharId(id),
            account_id: Some(character.account_id),
            world: character.world,
            slot: Some(character.slot),
            name: character.name.clone(),
            nation: character.nation,
            race: character.race,
            class: character.class,
            appearance: character.appearance.clone(),
            state: character.state.clone(),
            deleted_at: None,
            created_at: now,
            last_saved_at: now,
            storage_serial_conflicts: Vec::new(),
            blocked_characters: Vec::new(),
        })
    }

    fn list_characters(
        &self,
        account_id: AccountId,
        world: WorldId,
    ) -> Result<Vec<CharacterSummary>, StorageError> {
        let account_id_i64 = i64_from_u64(account_id.0, "account_id")?;
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, account_id, world, slot, name, nation, race, class, level, zone, appearance
                 FROM characters
                 WHERE account_id = ?1 AND world = ?2 AND deleted_at IS NULL AND slot IS NOT NULL
                 ORDER BY slot ASC",
            )
            .map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(
                params![account_id_i64, i64::from(world)],
                row_to_character_summary,
            )
            .map_err(map_sqlite_err)?;
        let mut summaries = Vec::new();
        for row in rows {
            summaries.push(row.map_err(map_sqlite_err)??);
        }
        Ok(summaries)
    }

    fn list_all_characters(
        &self,
        world: Option<WorldId>,
        include_deleted: bool,
        after_id: Option<CharId>,
        limit: u32,
    ) -> Result<Vec<Character>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let after_i64 = match after_id {
            Some(id) => i64_from_u64(id.0, "after_id")?,
            None => 0_i64,
        };
        let limit_i64 = i64::from(limit);

        let conn = self.lock_conn()?;
        let sql = match (world.is_some(), include_deleted) {
            (true, true) => {
                "SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                        level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                        money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
                 FROM characters
                 WHERE world = ?1 AND id > ?2
                 ORDER BY id ASC
                 LIMIT ?3"
            }
            (true, false) => {
                "SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                        level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                        money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
                 FROM characters
                 WHERE world = ?1 AND deleted_at IS NULL AND id > ?2
                 ORDER BY id ASC
                 LIMIT ?3"
            }
            (false, true) => {
                "SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                        level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                        money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
                 FROM characters
                 WHERE id > ?1
                 ORDER BY id ASC
                 LIMIT ?2"
            }
            (false, false) => {
                "SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                        level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                        money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
                 FROM characters
                 WHERE deleted_at IS NULL AND id > ?1
                 ORDER BY id ASC
                 LIMIT ?2"
            }
        };

        let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
        let mut characters = Vec::new();
        if let Some(w) = world {
            let rows = stmt
                .query_map(params![i64::from(w), after_i64, limit_i64], row_to_character)
                .map_err(map_sqlite_err)?;
            for row in rows {
                characters.push(row.map_err(map_sqlite_err)??);
            }
        } else {
            let rows = stmt
                .query_map(params![after_i64, limit_i64], row_to_character)
                .map_err(map_sqlite_err)?;
            for row in rows {
                characters.push(row.map_err(map_sqlite_err)??);
            }
        }
        Ok(characters)
    }

    fn load_character(&self, id: CharId) -> Result<Option<Character>, StorageError> {
        let raw_id = i64_from_u64(id.0, "char_id")?;
        let conn = self.lock_conn()?;
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        let mut character = tx
            .query_row(
                "SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                    level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                    money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
             FROM characters
             WHERE id = ?1",
                params![raw_id],
                row_to_character,
            )
            .optional()
            .map_err(map_sqlite_err)?
            .transpose()?;
        if let Some(character) = &mut character {
            inventory::attach_inventory(&tx, character)?;
            skills::attach(&tx, raw_id, &mut character.state)?;
            character.state.events = events::attach(&tx, raw_id)?;
            let mut blocks = tx
                .prepare("SELECT other FROM blocks WHERE character = ?1 ORDER BY added, other LIMIT 200")
                .map_err(map_sqlite_err)?;
            let ids = blocks
                .query_map([raw_id], |row| row.get::<_, i64>(0))
                .map_err(map_sqlite_err)?;
            for id in ids {
                character
                    .blocked_characters
                    .push(CharId(u64_from_i64(id.map_err(map_sqlite_err)?, "blocks.other")?));
            }
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(character)
    }

    fn get_character_by_name(&self, world: WorldId, name: &str) -> Result<Option<Character>, StorageError> {
        check_max_len("name", name.len(), self.config.limits.max_name_bytes)?;
        let folded = fold_name(name);
        if name.is_empty() || folded.is_empty() {
            return Ok(None);
        }
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                    level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                    money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
             FROM characters
             WHERE world = ?1 AND name_folded = ?2 AND deleted_at IS NULL
               AND account_id IS NOT NULL AND slot IS NOT NULL",
            params![i64::from(world), folded],
            row_to_character,
        )
        .optional()
        .map_err(map_sqlite_err)?
        .transpose()
    }

    fn name_available(&self, world: WorldId, name: &str, now: i64) -> Result<bool, StorageError> {
        check_max_len("name", name.len(), self.config.limits.max_name_bytes)?;
        let folded = fold_name(name);
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM characters
                WHERE world = ?1 AND name_folded = ?2 AND deleted_at IS NULL)
             AND NOT EXISTS(SELECT 1 FROM character_name_holds
                WHERE world = ?1 AND name_folded = ?2 AND held_until > ?3)",
            params![i64::from(world), folded, now],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)
    }

    fn delete_character(&self, id: CharId) -> Result<DeleteCharacterOutcome, StorageError> {
        self.delete_character_with_clan(id, None)
            .map(|(outcome, _)| outcome)
    }

    fn restore_character(&self, id: CharId, target_slot: Option<u8>) -> Result<Character, StorageError> {
        let raw_id = i64_from_u64(id.0, "char_id")?;
        let now = self.clock.now_unix_secs();
        let purge_secs = i64::from(self.config.retention.purge_days).saturating_mul(SECS_PER_DAY);

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;

        let mut character = tx
            .query_row(
                "SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                        level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                        money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
                 FROM characters
                 WHERE id = ?1",
                params![raw_id],
                row_to_character,
            )
            .optional()
            .map_err(map_sqlite_err)?
            .transpose()?
            .ok_or(StorageError::CharacterNotFound)?;

        let Some(deleted_at) = character.deleted_at else {
            return Err(StorageError::CharacterNotDeleted);
        };

        if now >= deleted_at.saturating_add(purge_secs) {
            return Err(StorageError::CharacterPurgeExpired);
        }

        let account_id = character
            .account_id
            .ok_or_else(|| StorageError::InvalidInput("character has no owning account".to_owned()))?;
        let slot = target_slot
            .or(character.slot)
            .ok_or_else(|| StorageError::InvalidInput("character has no target slot".to_owned()))?;
        let account_id_i64 = i64_from_u64(account_id.0, "account_id")?;
        let world_i64 = i64::from(character.world);

        let slot_occupied: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM characters
                    WHERE account_id = ?1 AND world = ?2 AND slot = ?3 AND deleted_at IS NULL
                )",
                params![account_id_i64, world_i64, i64::from(slot)],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if slot_occupied {
            return Err(StorageError::SlotOccupied { slot });
        }

        let folded = fold_name(&character.name);
        let name_taken: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM characters
                    WHERE world = ?1 AND name_folded = ?2 AND deleted_at IS NULL
                )",
                params![world_i64, folded],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if name_taken {
            return Err(StorageError::CharacterNameTaken {
                world: character.world,
            });
        }

        let other_hold: Option<i64> = tx
            .query_row(
                "SELECT held_until FROM character_name_holds
                 WHERE world = ?1 AND name_folded = ?2 AND held_until > ?3
                   AND (character_id IS NULL OR character_id != ?4)",
                params![world_i64, folded, now, raw_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if let Some(until) = other_hold {
            return Err(StorageError::CharacterNameHeld {
                world: character.world,
                until,
            });
        }

        let update_res = tx.execute(
            "UPDATE characters SET deleted_at = NULL, slot = ?1, last_saved_at = ?2 WHERE id = ?3",
            params![i64::from(slot), now, raw_id],
        );
        if let Err(err) = update_res {
            if is_character_name_unique_violation(&err) {
                return Err(StorageError::CharacterNameTaken {
                    world: character.world,
                });
            }
            if is_character_slot_unique_violation(&err) {
                return Err(StorageError::SlotOccupied { slot });
            }
            return Err(map_sqlite_err(err));
        }
        tx.execute(
            "DELETE FROM character_name_holds
             WHERE world = ?1 AND name_folded = ?2 AND character_id = ?3",
            params![world_i64, folded, raw_id],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;

        character.deleted_at = None;
        character.slot = Some(slot);
        character.last_saved_at = now;
        Ok(character)
    }

    fn purge_expired(&self, limit: u32) -> Result<PurgeReport, StorageError> {
        let now = self.clock.now_unix_secs();
        let purge_secs = i64::from(self.config.retention.purge_days).saturating_mul(SECS_PER_DAY);
        let cutoff = now.saturating_sub(purge_secs);

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;

        // The oldest deletions first, through the partial index on `deleted_at`.
        let ids: Vec<i64> = tx
            .prepare(
                "SELECT id FROM characters
                 WHERE deleted_at IS NOT NULL AND deleted_at <= ?1
                 ORDER BY deleted_at, id LIMIT ?2",
            )
            .and_then(|mut select| {
                select
                    .query_map(params![cutoff, limit], |row| row.get(0))?
                    .collect::<Result<_, _>>()
            })
            .map_err(map_sqlite_err)?;
        let mut purged_characters = 0_usize;
        // A sealed character (CHA-009) held by an item that goes with a purged character goes
        // too, and so on for what it holds; one held by an item that survives (account storage,
        // or a letter to someone else) stays (Q-1702). They count as purged characters.
        let mut pending: Vec<i64> = ids;
        while let Some(id) = pending.pop() {
            let held: Vec<i64> = tx
                .prepare(
                    "SELECT id FROM characters WHERE sealed_in IN (
                         SELECT serial FROM inventory WHERE character = ?1
                         UNION SELECT serial FROM storage
                             WHERE owner_kind = 1 AND world = 0 AND owner = ?1
                         UNION SELECT serial FROM letters
                             WHERE receiver = ?1 AND serial IS NOT NULL
                     ) ORDER BY id",
                )
                .and_then(|mut select| {
                    select
                        .query_map([id], |row| row.get(0))?
                        .collect::<Result<_, _>>()
                })
                .map_err(map_sqlite_err)?;
            pending.extend(held);
            // CHA-004: the character's items go with it. Inventory, familiars, letters to it and
            // every other per-character table follow the row's `ON DELETE CASCADE`; storage of
            // `storage.scope = "character"` (ISV-070) is keyed by owner, not by reference, and
            // the seal link (`sealed_items`, ON DELETE RESTRICT) goes first.
            // `item_log`, `mall_log`, `name_changes` and `cloak_purchases` stay (OPS-033).
            tx.execute(
                "DELETE FROM storage WHERE owner_kind = 1 AND world = 0 AND owner = ?1",
                [id],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM storage_money WHERE owner_kind = 1 AND world = 0 AND owner = ?1",
                [id],
            )
            .map_err(map_sqlite_err)?;
            tx.execute("DELETE FROM sealed_items WHERE character = ?1", [id])
                .map_err(map_sqlite_err)?;
            purged_characters += tx
                .execute("DELETE FROM characters WHERE id = ?1", [id])
                .map_err(map_sqlite_err)?;
        }
        let purged_name_holds = tx
            .execute(
                "DELETE FROM character_name_holds WHERE rowid IN (
                     SELECT rowid FROM character_name_holds WHERE held_until <= ?1
                     ORDER BY held_until LIMIT ?2
                 )",
                params![now, limit],
            )
            .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;

        Ok(PurgeReport {
            purged_characters: u64::try_from(purged_characters).unwrap_or(u64::MAX),
            purged_name_holds: u64::try_from(purged_name_holds).unwrap_or(u64::MAX),
        })
    }

    fn rename_character(&self, id: CharId, new_name: &str) -> Result<Character, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let character =
            self.rename_character_in(&tx, id, new_name, crate::world::NameSource::Administrator)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(character)
    }

    fn move_character(
        &self,
        id: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    ) -> Result<(), StorageError> {
        validate_position_and_heading(position, heading)?;
        let raw_id = i64_from_u64(id.0, "char_id")?;
        let now = self.clock.now_unix_secs();

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let updated = tx
            .execute(
                "UPDATE characters
                 SET zone = ?1, pos_x = ?2, pos_y = ?3, pos_z = ?4, heading = ?5, last_saved_at = ?6
                 WHERE id = ?7 AND deleted_at IS NULL",
                params![
                    i64::from(zone),
                    f64::from(position[0]),
                    f64::from(position[1]),
                    f64::from(position[2]),
                    f64::from(heading),
                    now,
                    raw_id,
                ],
            )
            .map_err(map_sqlite_err)?;
        if updated == 0 {
            return Err(StorageError::CharacterNotFound);
        }
        // ROM-005: an operator's move wins over a room's return place.
        tx.execute("DELETE FROM room_returns WHERE character = ?1", params![raw_id])
            .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    fn save_character_state(&self, id: CharId, state: &CharacterState) -> Result<(), StorageError> {
        validate_character_state(state)?;
        let now = self.clock.now_unix_secs();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        write_character_state(&tx, id, state, now)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    fn load_familiars(&self, holder: CharId) -> Result<Vec<crate::FamiliarRecord>, StorageError> {
        self.read_familiars(holder)
    }

    fn load_familiar_serials(&self, serials: &[u64]) -> Result<Vec<crate::FamiliarRecord>, StorageError> {
        self.read_familiar_serials(serials)
    }

    fn load_familiar_places(&self, serial: u64, area: u8) -> Result<Vec<crate::InventorySlot>, StorageError> {
        self.read_familiar_places(serial, area)
    }

    fn write_familiar(&self, change: &crate::FamiliarWrite) -> Result<(), StorageError> {
        self.save_familiar(change)
    }

    fn reserve_item_serials(&self, world: WorldId) -> Result<std::ops::Range<u64>, StorageError> {
        self.reserve_serials(world)
    }

    fn load_item_storage(
        &self,
        owner: crate::StorageOwner,
        area: u8,
    ) -> Result<crate::ItemHoldings, StorageError> {
        self.read_storage(owner, area, None)
    }

    fn open_item_storage(
        &self,
        owner: crate::StorageOwner,
        area: u8,
        zone: ZoneId,
    ) -> Result<crate::ItemHoldings, StorageError> {
        self.read_storage(owner, area, Some(zone))
    }

    fn seed_item_storage(
        &self,
        owner: crate::StorageOwner,
        slots: &[crate::InventorySlot],
        money: u64,
    ) -> Result<(), StorageError> {
        self.write_seeded_storage(owner, slots, money)
    }

    fn mall_request(&self, request: &crate::mall::Request) -> Result<crate::mall::Response, StorageError> {
        self.handle_mall(request)
    }

    fn commit_item_transfer(&self, transfer: &crate::ItemTransfer) -> Result<(), StorageError> {
        self.write_transfer(transfer, None, None)
    }

    fn load_service_secret(
        &self,
        account: AccountId,
        key: &str,
    ) -> Result<Option<EncodedPasswordHash>, StorageError> {
        self.read_service_secret(account, key)
    }

    fn commit_item_service(
        &self,
        transfer: &crate::ItemTransfer,
        effects: &crate::ItemServiceEffects,
    ) -> Result<(), StorageError> {
        self.write_transfer(transfer, Some(effects), None)
    }

    fn commit_item_seal(
        &self,
        transfer: &crate::ItemTransfer,
        seal: &crate::seals::Change,
    ) -> Result<(), StorageError> {
        self.write_transfer(transfer, None, Some(seal))
    }

    fn war_item_held(&self, world: WorldId, id: CharId, item: u32) -> Result<bool, StorageError> {
        self.read_war_holding(world, id, item)
    }

    fn reset_war_month(&self, world: WorldId, period: i32) -> Result<bool, StorageError> {
        self.write_war_month(world, period)
    }

    fn castles(&self, world: WorldId) -> Result<Vec<crate::castles::Castle>, StorageError> {
        self.read_castles(world)
    }

    fn commit_castle(&self, commit: &crate::castles::CastleCommit) -> Result<(), StorageError> {
        self.write_castle(commit)
    }

    fn stored_wars(&self, world: WorldId) -> Result<crate::StoredWars, StorageError> {
        self.read_wars(world)
    }

    fn commit_war(&self, commit: &crate::WarCommit) -> Result<(), StorageError> {
        self.write_war(commit)
    }

    fn store_battle_returns(
        &self,
        world: WorldId,
        returns: &[crate::BattleReturn],
    ) -> Result<(), StorageError> {
        self.write_battle_returns(world, returns)
    }

    fn remove_battle_return(&self, world: WorldId, id: CharId, conflict: u64) -> Result<(), StorageError> {
        self.delete_battle_return(world, id, conflict)
    }

    fn load_battle_returns(&self, world: WorldId) -> Result<Vec<crate::BattleReturn>, StorageError> {
        self.read_battle_returns(world)
    }

    fn store_room_return(&self, world: WorldId, row: &crate::RoomReturn) -> Result<(), StorageError> {
        self.write_room_return(world, row)
    }

    fn clear_room_return(
        &self,
        world: WorldId,
        id: CharId,
        place: Option<(ZoneId, [f32; 3], f32)>,
    ) -> Result<(), StorageError> {
        self.delete_room_return(world, id, place)
    }

    fn end_room_returns(&self, world: WorldId) -> Result<u64, StorageError> {
        self.delete_room_returns(world)
    }

    fn commit_room_reward(&self, commit: &crate::RoomRewardCommit) -> Result<bool, StorageError> {
        self.write_room_reward(commit)
    }

    fn commit_event(&self, event: &crate::EventCommit) -> Result<(), StorageError> {
        self.write_event(event)
    }

    fn update_quest_records(
        &self,
        id: CharId,
        world: WorldId,
        update: &crate::UpdateQuestRecords,
    ) -> Result<(), StorageError> {
        self.write_quest_progress(id, world, update)
    }

    fn world_variables(
        &self,
        world: WorldId,
    ) -> Result<std::collections::BTreeMap<String, i64>, StorageError> {
        self.read_world_variables(world)
    }

    fn append_item_log(&self, entries: &[crate::ItemLogEntry]) -> Result<(), StorageError> {
        self.write_item_log(entries)
    }

    fn prune_item_log(&self, before: i64, limit: u32) -> Result<u64, StorageError> {
        self.prune_log(before, limit)
    }

    fn prune_social_pending(&self, before: i64, limit: u32) -> Result<u64, StorageError> {
        let deleted = self
            .lock_conn()?
            .execute(
                "DELETE FROM social_pending WHERE id IN (
                     SELECT id FROM social_pending WHERE time < ?1 ORDER BY id LIMIT ?2
                 )",
                params![before, limit],
            )
            .map_err(map_sqlite_err)?;
        Ok(u64::try_from(deleted).unwrap_or(u64::MAX))
    }

    fn world_request(
        &self,
        request: &crate::world::WorldRequest,
    ) -> Result<crate::world::WorldResponse, StorageError> {
        if let crate::world::WorldRequest::Clan(request) = request
            && let crate::clans::Request::DeleteCharacter { character, change } = request.as_ref()
        {
            let (outcome, pending) = self.delete_character_with_clan(*character, Some(change))?;
            return Ok(crate::world::WorldResponse::Clan(
                crate::clans::Response::CharacterDeleted(outcome, pending),
            ));
        }
        self.world_operation(request)
    }

    fn kv_get(&self, key: &str) -> Result<Option<String>, StorageError> {
        check_max_len("kv_key", key.len(), self.config.limits.max_kv_key_bytes)?;
        let conn = self.lock_conn()?;
        conn.query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
            row.get(0)
        })
        .optional()
        .map_err(map_sqlite_err)
    }

    fn kv_set(&self, key: &str, value: &str) -> Result<(), StorageError> {
        check_max_len("kv_key", key.len(), self.config.limits.max_kv_key_bytes)?;
        check_max_len("kv_value", value.len(), self.config.limits.max_kv_value_bytes)?;
        let now = self.clock.now_unix_secs();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        tx.execute(
            "INSERT OR REPLACE INTO kv (key, value, updated_at) VALUES (?1, ?2, ?3)",
            params![key, value, now],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    fn kv_delete(&self, key: &str) -> Result<bool, StorageError> {
        check_max_len("kv_key", key.len(), self.config.limits.max_kv_key_bytes)?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let deleted = tx
            .execute("DELETE FROM kv WHERE key = ?1", params![key])
            .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(deleted > 0)
    }

    fn limits(&self) -> StorageLimits {
        self.config.limits
    }
}

fn check_max_len(field: &'static str, actual: usize, max: usize) -> Result<(), StorageError> {
    if actual > max {
        return Err(StorageError::InputTooLarge { field, actual, max });
    }
    Ok(())
}

fn row_to_account(row: &Row<'_>) -> rusqlite::Result<Result<Account, StorageError>> {
    let raw_id: i64 = row.get(0)?;
    let name: String = row.get(1)?;
    let raw_gm: i64 = row.get(2)?;
    let raw_banned: i64 = row.get(3)?;
    let ban_until: Option<i64> = row.get(4)?;
    let ban_reason: Option<String> = row.get(5)?;
    let created_at: i64 = row.get(6)?;
    let last_login_at: Option<i64> = row.get(7)?;
    let last_login_ip: Option<String> = row.get(8)?;

    Ok((|| {
        let id = u64_from_i64(raw_id, "accounts.id")?;
        let gm_u8 = u8::try_from(raw_gm)
            .map_err(|_| StorageError::CorruptData(format!("invalid gm_level {raw_gm}")))?;
        let gm_level = GmLevel::try_from(gm_u8)?;
        let ban = if raw_banned != 0 {
            Some(Ban {
                until: ban_until,
                reason: ban_reason,
            })
        } else {
            None
        };
        Ok(Account {
            id: AccountId(id),
            name,
            gm_level,
            ban,
            created_at,
            last_login_at,
            last_login_ip: last_login_ip
                .map(|ip| {
                    ip.parse()
                        .map_err(|_| StorageError::CorruptData(format!("invalid last_login_ip {ip:?}")))
                })
                .transpose()?,
        })
    })())
}

fn row_to_character_summary(row: &Row<'_>) -> rusqlite::Result<Result<CharacterSummary, StorageError>> {
    let raw_id: i64 = row.get(0)?;
    let raw_account_id: i64 = row.get(1)?;
    let raw_world: i64 = row.get(2)?;
    let raw_slot: i64 = row.get(3)?;
    let name: String = row.get(4)?;
    let raw_nation: i64 = row.get(5)?;
    let raw_race: i64 = row.get(6)?;
    let raw_class: i64 = row.get(7)?;
    let raw_level: i64 = row.get(8)?;
    let raw_zone: i64 = row.get(9)?;
    let appearance_json: String = row.get(10)?;

    Ok((|| {
        Ok(CharacterSummary {
            id: CharId(u64_from_i64(raw_id, "characters.id")?),
            account_id: AccountId(u64_from_i64(raw_account_id, "characters.account_id")?),
            world: u16_from_i64(raw_world, "characters.world")?,
            slot: u8_from_i64(raw_slot, "characters.slot")?,
            name,
            nation: u8_from_i64(raw_nation, "characters.nation")?,
            race: u16_from_i64(raw_race, "characters.race")?,
            class: u16_from_i64(raw_class, "characters.class")?,
            level: u16_from_i64(raw_level, "characters.level")?,
            zone: u16_from_i64(raw_zone, "characters.zone")?,
            appearance: deserialize_json(&appearance_json, "characters.appearance")?,
        })
    })())
}

fn row_to_character(row: &Row<'_>) -> rusqlite::Result<Result<Character, StorageError>> {
    let raw_id: i64 = row.get(0)?;
    let raw_world: i64 = row.get(1)?;
    let raw_account_id: Option<i64> = row.get(2)?;
    let raw_slot: Option<i64> = row.get(3)?;
    let name: String = row.get(4)?;
    let raw_nation: i64 = row.get(5)?;
    let raw_race: i64 = row.get(6)?;
    let raw_class: i64 = row.get(7)?;
    let appearance_json: String = row.get(8)?;
    let raw_level: i64 = row.get(9)?;
    let raw_experience: i64 = row.get(10)?;
    let raw_zone: i64 = row.get(11)?;
    let pos_x: f64 = row.get(12)?;
    let pos_y: f64 = row.get(13)?;
    let pos_z: f64 = row.get(14)?;
    let heading: f64 = row.get(15)?;
    let raw_hp: i64 = row.get(16)?;
    let raw_mp: i64 = row.get(17)?;
    let stats_json: String = row.get(18)?;
    let raw_money: i64 = row.get(19)?;
    let deleted_at: Option<i64> = row.get(20)?;
    let created_at: i64 = row.get(21)?;
    let last_saved_at: i64 = row.get(22)?;
    let item_revision = row.get(23)?;
    let last_death_loss: i64 = row.get(24)?;
    let last_killer_player = row.get(25)?;
    let standing = crate::WarStanding {
        points: row.get(26)?,
        points_month: row.get(27)?,
        title: row.get(28)?,
        standing_flags: row.get(29)?,
        month_period: row.get(30)?,
    };

    Ok((|| {
        let account_id = raw_account_id
            .map(|v| u64_from_i64(v, "characters.account_id").map(AccountId))
            .transpose()?;
        let slot = raw_slot.map(|v| u8_from_i64(v, "characters.slot")).transpose()?;
        let appearance: Vec<u16> = deserialize_json(&appearance_json, "characters.appearance")?;
        let stats: Vec<StatValue> = deserialize_json(&stats_json, "characters.stats")?;
        let position = [
            f32_from_f64(pos_x, "characters.pos_x")?,
            f32_from_f64(pos_y, "characters.pos_y")?,
            f32_from_f64(pos_z, "characters.pos_z")?,
        ];
        let heading_f32 = f32_from_f64(heading, "characters.heading")?;

        Ok(Character {
            id: CharId(u64_from_i64(raw_id, "characters.id")?),
            account_id,
            world: u16_from_i64(raw_world, "characters.world")?,
            slot,
            name,
            nation: u8_from_i64(raw_nation, "characters.nation")?,
            race: u16_from_i64(raw_race, "characters.race")?,
            class: u16_from_i64(raw_class, "characters.class")?,
            appearance,
            state: CharacterState {
                zone: u16_from_i64(raw_zone, "characters.zone")?,
                position,
                heading: heading_f32,
                level: u16_from_i64(raw_level, "characters.level")?,
                experience: u64_from_i64(raw_experience, "characters.experience")?,
                hp: u32_from_i64(raw_hp, "characters.hp")?,
                mp: u32_from_i64(raw_mp, "characters.mp")?,
                stats,
                money: u64_from_i64(raw_money, "characters.money")?,
                inventory: Default::default(),
                item_revision: u64_from_i64(item_revision, "inventory revision")?,
                last_death_loss: u64::from_ne_bytes(last_death_loss.to_ne_bytes()),
                last_killer_player,
                standing,
                ..CharacterState::default()
            },
            deleted_at,
            created_at,
            last_saved_at,
            storage_serial_conflicts: Vec::new(),
            blocked_characters: Vec::new(),
        })
    })())
}

fn validate_character_name_non_empty(name: &str) -> Result<(), StorageError> {
    if name.is_empty() || fold_name(name).is_empty() {
        return Err(StorageError::InvalidInput(
            "character name must not be empty".to_owned(),
        ));
    }
    Ok(())
}

fn validate_position_and_heading(position: [f32; 3], heading: f32) -> Result<(), StorageError> {
    if !position.iter().all(|v| v.is_finite()) {
        return Err(StorageError::InvalidInput(
            "character position coordinates must be finite".to_owned(),
        ));
    }
    if !heading.is_finite() {
        return Err(StorageError::InvalidInput(
            "character heading must be finite".to_owned(),
        ));
    }
    Ok(())
}

fn validate_character_state(state: &CharacterState) -> Result<(), StorageError> {
    validate_position_and_heading(state.position, state.heading)?;
    if state.money > crate::MAX_ITEM_MONEY {
        return Err(StorageError::InvalidInput(
            "character money exceeds its wire limit".into(),
        ));
    }
    if state.level == 0 {
        return Err(StorageError::InvalidInput(
            "character level must be at least 1".to_owned(),
        ));
    }
    Ok(())
}

fn i64_from_u64(value: u64, field: &str) -> Result<i64, StorageError> {
    i64::try_from(value)
        .map_err(|_| StorageError::InvalidInput(format!("{field} exceeds SQLite 64-bit integer range")))
}

fn u64_from_i64(value: i64, field: &str) -> Result<u64, StorageError> {
    u64::try_from(value).map_err(|_| StorageError::CorruptData(format!("negative value {value} in {field}")))
}

fn u32_from_i64(value: i64, field: &str) -> Result<u32, StorageError> {
    u32::try_from(value)
        .map_err(|_| StorageError::CorruptData(format!("out-of-range u32 value {value} in {field}")))
}

fn u16_from_i64(value: i64, field: &str) -> Result<u16, StorageError> {
    u16::try_from(value)
        .map_err(|_| StorageError::CorruptData(format!("out-of-range u16 value {value} in {field}")))
}

fn u8_from_i64(value: i64, field: &str) -> Result<u8, StorageError> {
    u8::try_from(value)
        .map_err(|_| StorageError::CorruptData(format!("out-of-range u8 value {value} in {field}")))
}

fn f32_from_f64(value: f64, field: &str) -> Result<f32, StorageError> {
    let cast = value as f32;
    if !cast.is_finite() {
        return Err(StorageError::CorruptData(format!("non-finite float in {field}")));
    }
    Ok(cast)
}

fn serialize_json<T: serde::Serialize>(value: &T, field: &str) -> Result<String, StorageError> {
    serde_json::to_string(value)
        .map_err(|err| StorageError::InvalidInput(format!("failed to serialize {field}: {err}")))
}

fn deserialize_json<T: serde::de::DeserializeOwned>(raw: &str, field: &str) -> Result<T, StorageError> {
    serde_json::from_str(raw)
        .map_err(|err| StorageError::CorruptData(format!("failed to parse {field}: {err}")))
}

/// Returns `true` only for a `SQLITE_CONSTRAINT_UNIQUE` violation on `accounts.name_folded`.
fn is_account_name_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(sqlite_err, Some(msg))
            if sqlite_err.extended_code == ffi::SQLITE_CONSTRAINT_UNIQUE
                && (msg == "UNIQUE constraint failed: accounts.name_folded"
                    || msg == "UNIQUE constraint failed: index 'idx_accounts_name_folded'")
    )
}

/// Returns `true` only for a `SQLITE_CONSTRAINT_UNIQUE` violation on `idx_characters_world_name_folded`.
fn is_character_name_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(sqlite_err, Some(msg))
            if sqlite_err.extended_code == ffi::SQLITE_CONSTRAINT_UNIQUE
                && (msg == "UNIQUE constraint failed: characters.world, characters.name_folded"
                    || msg == "UNIQUE constraint failed: index 'idx_characters_world_name_folded'")
    )
}

/// Returns `true` only for a `SQLITE_CONSTRAINT_UNIQUE` violation on `idx_characters_account_world_slot`.
fn is_character_slot_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(sqlite_err, Some(msg))
            if sqlite_err.extended_code == ffi::SQLITE_CONSTRAINT_UNIQUE
                && (msg == "UNIQUE constraint failed: characters.account_id, characters.world, characters.slot"
                    || msg == "UNIQUE constraint failed: index 'idx_characters_account_world_slot'")
    )
}

/// Maps SQLite errors to [`StorageError`].
///
/// Only `SQLITE_BUSY` and `SQLITE_LOCKED` are marked retryable because they guarantee that
/// nothing was committed. I/O errors, full disks and open failures have an unknown commit outcome
/// and are reported immediately without retry.
fn map_sqlite_err(err: rusqlite::Error) -> StorageError {
    let retryable = matches!(
        err,
        rusqlite::Error::SqliteFailure(sqlite_err, _)
            if matches!(
                sqlite_err.code,
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
            )
    );
    StorageError::Backend {
        message: err.to_string(),
        retryable,
    }
}

/// The character save at `state.item_revision` inside `tx` (the body of
/// [`Storage::save_character_state`]): the fields the revision guards are written only while the row's
/// `item_revision` is the state's; the others always. The location is left alone while the character has a room
/// return (ROM-005): it stays the return place. `state` must be valid
/// ([`validate_character_state`]).
pub(super) fn write_character_state(
    tx: &Transaction<'_>,
    id: CharId,
    state: &CharacterState,
    now: i64,
) -> Result<(), StorageError> {
    let raw_id = i64_from_u64(id.0, "char_id")?;
    let experience_i64 = i64_from_u64(state.experience, "experience")?;
    let money_i64 = i64_from_u64(state.money, "money")?;
    let stats_json = serialize_json(&state.stats, "stats")?;
    let updated = tx
        .execute(
            "UPDATE characters
                 SET zone = CASE WHEN item_revision = ?14 AND NOT EXISTS
                                     (SELECT 1 FROM room_returns WHERE character = ?13) THEN ?1 ELSE zone END,
                     pos_x = CASE WHEN item_revision = ?14 AND NOT EXISTS
                                     (SELECT 1 FROM room_returns WHERE character = ?13) THEN ?2 ELSE pos_x END,
                     pos_y = CASE WHEN item_revision = ?14 AND NOT EXISTS
                                     (SELECT 1 FROM room_returns WHERE character = ?13) THEN ?3 ELSE pos_y END,
                     pos_z = CASE WHEN item_revision = ?14 AND NOT EXISTS
                                     (SELECT 1 FROM room_returns WHERE character = ?13) THEN ?4 ELSE pos_z END,
                     heading = CASE WHEN item_revision = ?14 AND NOT EXISTS
                                     (SELECT 1 FROM room_returns WHERE character = ?13) THEN ?5 ELSE heading END,
                     level = CASE WHEN item_revision = ?14 THEN ?6 ELSE level END,
                     class = CASE WHEN item_revision = ?14 THEN COALESCE(?22, class) ELSE class END,
                     experience = CASE WHEN item_revision = ?14 THEN ?7 ELSE experience END,
                     hp = CASE WHEN item_revision = ?14 THEN ?8 ELSE hp END,
                     mp = CASE WHEN item_revision = ?14 THEN ?9 ELSE mp END,
                     stats = CASE WHEN item_revision = ?14 THEN ?10 ELSE stats END,
                     money = CASE WHEN item_revision = ?14 THEN ?11 ELSE money END, last_saved_at = ?12,
                     last_death_loss = ?15, last_killer_player = ?16,
                     points = CASE WHEN item_revision = ?14 THEN ?17 ELSE points END,
                     points_month = CASE WHEN item_revision = ?14 AND points_month_period <= ?21
                                         THEN ?18 ELSE points_month END,
                     points_month_period = MAX(points_month_period, ?21),
                     title = ?19,
                     standing_flags = CASE WHEN EXISTS (SELECT 1 FROM report_flags WHERE character = ?13)
                                           THEN ((?20 & ~1) | (standing_flags & 1)) ELSE ?20 END
                 WHERE id = ?13 AND deleted_at IS NULL",
            params![
                i64::from(state.zone),
                f64::from(state.position[0]),
                f64::from(state.position[1]),
                f64::from(state.position[2]),
                f64::from(state.heading),
                i64::from(state.level),
                experience_i64,
                i64::from(state.hp),
                i64::from(state.mp),
                stats_json,
                money_i64,
                now,
                raw_id,
                i64_from_u64(state.item_revision, "inventory revision")?,
                i64::from_ne_bytes(state.last_death_loss.to_ne_bytes()),
                state.last_killer_player,
                state.standing.points,
                state.standing.points_month,
                state.standing.title,
                state.standing.standing_flags,
                state.standing.month_period,
                state.class,
            ],
        )
        .map_err(map_sqlite_err)?;
    if updated == 0 {
        return Err(StorageError::CharacterNotFound);
    }
    let revision: i64 = tx
        .query_row(
            "SELECT item_revision FROM characters WHERE id = ?1",
            [raw_id],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if u64_from_i64(revision, "inventory revision")? == state.item_revision {
        tx.execute("DELETE FROM inventory WHERE character = ?1", [raw_id])
            .map_err(map_sqlite_err)?;
        inventory::insert_inventory(tx, raw_id, &state.inventory)?;
        familiars::prune(tx, raw_id)?;
        // The free skill point pool in stats uses the same revision guard.
        skills::write_points(tx, raw_id, &state.skill_points)?;
        events::write_quests(tx, raw_id, &state.events.quests)?;
    }
    skills::write_timers(tx, raw_id, &state.skill_timers)?;
    Ok(())
}

/// engine#216: the pending in-memory state of a character that a paid write (a clan cost or counter)
/// was checked against, written in that write's transaction before it, so that money, items or a
/// counter edited in memory since the last save are what the write charges. The row must still be at
/// the state's `item_revision` (`revision`, the write's own guard): another writer advanced it, which
/// is a real concurrent change, and the write is refused as `stale`.
pub(super) fn write_pending_state(
    tx: &Transaction<'_>,
    id: CharId,
    revision: u64,
    state: &CharacterState,
    now: i64,
    stale: &'static str,
) -> Result<(), StorageError> {
    validate_character_state(state)?;
    let current: Option<i64> = tx
        .query_row(
            "SELECT item_revision FROM characters WHERE id = ?1 AND deleted_at IS NULL",
            [i64_from_u64(id.0, "char_id")?],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let current = current
        .map(|revision| u64_from_i64(revision, "inventory revision"))
        .transpose()?;
    if state.item_revision != revision || current != Some(revision) {
        return Err(StorageError::non_retryable(stale));
    }
    write_character_state(tx, id, state, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::AssertUnwindSafe;

    /// A shared in-memory database outlives a storage while another stays open, and a second
    /// open sees the first one's writes and finds nothing left to migrate.
    #[test]
    fn shared_in_memory_database_survives_a_reopen_while_one_storage_stays_open() {
        let name = "cs_storage_shared_reopen_test";
        let open = || {
            SqliteStorage::open_shared_in_memory(name, StorageConfig::default(), Arc::new(SystemClock))
                .expect("open")
        };
        let keeper = open();
        let first = open();
        first.kv_set("kept", "yes").expect("write");
        drop(first);
        let second = open();
        assert_eq!(second.kv_get("kept").expect("read").as_deref(), Some("yes"));
        drop((second, keeper));
        assert_eq!(
            open().kv_get("kept").expect("read"),
            None,
            "the last close drops it"
        );
    }

    /// WAR-130: the migrations give characters their standing columns and add the war, ruler,
    /// castle, cloak, report and detention tables; an instance commit round-trips with its
    /// counts, owners, captures, tallies and commanders, results are kept up to
    /// `results_kept` per war, and another world sees none of it.
    #[test]
    fn war_130_war_schema_commits_instances_and_keeps_results_per_world() {
        use crate::{WarCommander, WarCommit, WarCount, WarInstance, WarPhase, WarResult, WarTally};

        let storage = SqliteStorage::open_in_memory_default().expect("open");
        {
            let conn = storage.conn.lock().expect("lock");
            let columns = |table: &str| -> Vec<String> {
                conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
                    .expect("prepare")
                    .query_map([], |row| row.get(0))
                    .expect("query")
                    .collect::<Result<_, _>>()
                    .expect("columns")
            };
            let characters = columns("characters");
            for column in ["points", "points_month", "title", "standing_flags"] {
                assert!(
                    characters.iter().any(|name| name == column),
                    "characters.{column}"
                );
            }
            for column in [
                "war",
                "state",
                "opened",
                "closing_started",
                "winner",
                "counts",
                "owners",
                "captures",
                "commanders",
                "tallies",
            ] {
                assert!(
                    columns("war_instances").iter().any(|name| name == column),
                    "war_instances.{column}"
                );
            }
            for table in [
                "war_results",
                "nation_state",
                "elections",
                "impeachments",
                "castles",
                "siege_applicants",
                "cloak_purchases",
                "reports",
                "detentions",
            ] {
                assert!(!columns(table).is_empty(), "{table}");
            }
        }

        let commander = WarCommander {
            clan: 3,
            nation: 1,
            duty: 7,
            previous: 1,
            clan_name: "Amber".into(),
            name: "First".into(),
            appointed: true,
        };
        let mut instance = WarInstance {
            war: 4,
            state: WarPhase::Open,
            opened: 123,
            scheduled_end: Some(456),
            closing_started: None,
            next_step: 0,
            winner: None,
            counts: [(1, WarCount { kills: 2, dead: 1 })].into(),
            owners: [(7, 1)].into(),
            captures: [(1, 1)].into(),
            tallies: [(
                CharId(5),
                WarTally {
                    nation: 1,
                    kills: 2,
                    deaths: 0,
                    points: 9,
                    seconds: 60,
                },
            )]
            .into(),
            progress: Default::default(),
        };
        instance.progress.commanders.insert(CharId(5), commander);
        let mut commit = WarCommit {
            world: 1,
            instance: instance.clone(),
            result: None,
            results_kept: 1,
            payout: None,
        };
        storage.commit_war(&commit).expect("commit");
        assert_eq!(storage.stored_wars(1).expect("load").instances, [instance]);
        assert!(storage.stored_wars(2).expect("load").instances.is_empty());

        // Two instances closing in the same second are two results.
        for winner in [1, 2] {
            commit.instance.state = WarPhase::Open;
            commit.instance.winner = None;
            commit.result = None;
            storage.commit_war(&commit).expect("reopen");
            commit.instance.state = WarPhase::Closed;
            commit.instance.winner = Some(winner);
            commit.result = Some(WarResult {
                closed: 140,
                cleared: false,
                scores: [(winner, 4)].into(),
                top_three: Default::default(),
            });
            storage.commit_war(&commit).expect("commit");
        }
        assert_eq!(storage.stored_wars(1).expect("load").last_winners[&4], Some(2));
        let conn = storage.conn.lock().expect("lock");
        let kept: (u8, u32) = conn
            .query_row("SELECT winner, count(*) FROM war_results", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .expect("results");
        assert_eq!(kept, (2, 1));
    }

    #[test]
    fn sqlite_recovers_poisoned_mutex_and_rolls_back_open_transaction() {
        let storage = SqliteStorage::open_in_memory_default().expect("open");
        storage.kv_set("before", "persisted").expect("initial kv");

        // Poison the connection mutex while holding an uncommitted transaction.
        let panicked = cs_platform::crash::catch_panic(AssertUnwindSafe(|| {
            let conn = storage.conn.lock().expect("lock");
            conn.execute_batch(
                "BEGIN IMMEDIATE; INSERT INTO kv (key, value, updated_at) VALUES ('uncommitted', 'ghost', 0);",
            )
            .expect("begin tx");
            assert!(!conn.is_autocommit());
            panic!("simulated panic mid-transaction");
        }));
        assert!(panicked.is_err());
        assert!(storage.conn.is_poisoned());

        // Subsequent operations recover the guard, ROLLBACK the open tx, and succeed.
        assert_eq!(storage.kv_get("uncommitted").expect("get uncommitted"), None);
        assert_eq!(
            storage.kv_get("before").expect("get before"),
            Some("persisted".to_owned())
        );
        storage
            .kv_set("after", "recovered")
            .expect("write after poison recovery");
        assert_eq!(
            storage.kv_get("after").expect("get after"),
            Some("recovered".to_owned())
        );
        assert!(!storage.conn.is_poisoned());
    }

    #[test]
    fn map_sqlite_err_retries_only_busy_and_locked() {
        let busy = rusqlite::Error::SqliteFailure(
            ffi::Error::new(ffi::SQLITE_BUSY),
            Some("database is locked".to_owned()),
        );
        let locked = rusqlite::Error::SqliteFailure(
            ffi::Error::new(ffi::SQLITE_LOCKED),
            Some("database table is locked".to_owned()),
        );
        let ioerr = rusqlite::Error::SqliteFailure(
            ffi::Error::new(ffi::SQLITE_IOERR),
            Some("disk I/O error".to_owned()),
        );
        let full = rusqlite::Error::SqliteFailure(
            ffi::Error::new(ffi::SQLITE_FULL),
            Some("database or disk is full".to_owned()),
        );
        let cantopen = rusqlite::Error::SqliteFailure(
            ffi::Error::new(ffi::SQLITE_CANTOPEN),
            Some("unable to open database file".to_owned()),
        );

        assert!(map_sqlite_err(busy).is_retryable());
        assert!(map_sqlite_err(locked).is_retryable());
        assert!(!map_sqlite_err(ioerr).is_retryable());
        assert!(!map_sqlite_err(full).is_retryable());
        assert!(!map_sqlite_err(cantopen).is_retryable());
    }

    #[test]
    fn get_character_by_name_uses_world_name_unique_index() {
        let storage = SqliteStorage::open_in_memory_default().expect("open");
        let conn = storage.lock_conn().expect("lock");
        let mut stmt = conn
            .prepare(
                "EXPLAIN QUERY PLAN
                 SELECT id, world, account_id, slot, name, nation, race, class, appearance,
                        level, experience, zone, pos_x, pos_y, pos_z, heading, hp, mp, stats,
                        money, deleted_at, created_at, last_saved_at, item_revision, last_death_loss, last_killer_player,
                        points, points_month, title, standing_flags, points_month_period
                 FROM characters
                 WHERE world = ?1 AND name_folded = ?2 AND deleted_at IS NULL
                   AND account_id IS NOT NULL AND slot IS NOT NULL",
            )
            .expect("prepare explain");
        let details: Vec<String> = stmt
            .query_map(params![1_i64, "hero"], |row| row.get::<_, String>(3))
            .expect("query plan")
            .map(|r| r.expect("row"))
            .collect();
        assert!(
            details
                .iter()
                .any(|line| line.contains("idx_characters_world_name_folded")),
            "expected query plan to use idx_characters_world_name_folded, got: {details:?}"
        );
    }

    fn quick_hash() -> EncodedPasswordHash {
        crate::password::hash(
            "a long password",
            &crate::PasswordHashConfig {
                memory_kib: 64,
                iterations: 1,
                ..crate::PasswordHashConfig::default()
            },
        )
        .expect("hash")
    }

    fn warden(account_id: AccountId) -> NewCharacter {
        NewCharacter {
            account_id,
            world: 1,
            slot: 0,
            name: "Warden".to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![3, 4],
            state: CharacterState {
                zone: 2,
                position: [10.0, 0.5, -4.0],
                hp: 80,
                mp: 20,
                money: 15,
                ..CharacterState::default()
            },
        }
    }

    /// The durable state a server keeps, written and read back through the interface alone.
    fn exercise(storage: &dyn Storage) -> (Account, Character) {
        let account = storage.create_account("Durable", &quick_hash()).expect("account");
        storage
            .set_gm_level(account.id, GmLevel::GameMaster)
            .expect("gm level");
        let character = storage.create_character(&warden(account.id)).expect("character");
        let mut state = character.state.clone();
        state.position = [42.0, 1.0, 7.0];
        state.money = 900;
        storage.save_character_state(character.id, &state).expect("save");
        storage.kv_set("realm.note", "kept").expect("kv");

        let account = storage
            .get_account_by_name("durable")
            .expect("lookup")
            .expect("the account exists");
        let character = storage
            .load_character(character.id)
            .expect("load")
            .expect("the character exists");
        assert_eq!(account.gm_level, GmLevel::GameMaster);
        assert_eq!(character.state.position, [42.0, 1.0, 7.0]);
        assert_eq!(character.state.money, 900);
        assert_eq!(storage.kv_get("realm.note").expect("kv"), Some("kept".to_owned()));
        assert_eq!(storage.list_characters(account.id, 1).expect("list").len(), 1);
        (account, character)
    }

    /// ARCH-090: durable state goes through the `Storage` interface, which the SQLite file and
    /// the in-memory implementation both provide with the same results.
    #[test]
    fn arch_090_one_storage_interface_serves_the_sqlite_file_and_the_in_memory_database() {
        let clock = || Arc::new(crate::ManualClock::new(1_767_225_600));
        let memory = SqliteStorage::open_in_memory(StorageConfig::default(), clock()).expect("open");
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cs.db");
        let file = SqliteStorage::open(&path, StorageConfig::default(), clock()).expect("open file");

        let in_memory = exercise(&memory);
        let on_disk = exercise(&file);
        assert_eq!(in_memory, on_disk);

        // Only the file outlives its handle: what was acknowledged is there after a reopen.
        drop(file);
        let reopened = SqliteStorage::open(&path, StorageConfig::default(), clock()).expect("reopen");
        let character = reopened
            .load_character(on_disk.1.id)
            .expect("load")
            .expect("the character survived");
        assert_eq!(character, on_disk.1);
        let fresh = SqliteStorage::open_in_memory(StorageConfig::default(), clock()).expect("open");
        assert!(fresh.get_account_by_name("durable").expect("lookup").is_none());
    }

    /// OPS-031: the online backup copies a consistent snapshot of a database that stays open
    /// and keeps taking writes, into a new file that opens as a database of its own.
    #[test]
    fn ops_031_online_backup_snapshots_a_database_that_is_open_and_being_written() {
        let dir = tempfile::tempdir().expect("tempdir");
        let live_path = dir.path().join("cs.db");
        let copy_path = dir.path().join("backups").join("cs-1.db");
        std::fs::create_dir(dir.path().join("backups")).expect("backup folder");
        let clock = || Arc::new(crate::ManualClock::new(1_767_225_600));
        let live = SqliteStorage::open(&live_path, StorageConfig::default(), clock()).expect("open");
        let (account, character) = exercise(&live);

        // The server still holds its connection while the backup runs.
        SqliteStorage::backup(&live_path, &copy_path, Duration::from_millis(250)).expect("backup");
        // Writes go on afterwards and are not in the copy.
        live.kv_set("realm.note", "changed after the backup").expect("kv");
        let mut later = character.state.clone();
        later.money = 1;
        live.save_character_state(character.id, &later).expect("save");

        let copy = SqliteStorage::open(&copy_path, StorageConfig::default(), clock()).expect("open copy");
        assert_eq!(
            copy.get_account_by_id(account.id).expect("lookup"),
            Some(account.clone())
        );
        assert_eq!(
            copy.load_character(character.id).expect("load"),
            Some(character.clone())
        );
        assert_eq!(copy.kv_get("realm.note").expect("kv"), Some("kept".to_owned()));
        assert_eq!(
            live.kv_get("realm.note").expect("kv"),
            Some("changed after the backup".to_owned())
        );

        // A backup never replaces a file that is already there, and leaves nothing half-written.
        let error = SqliteStorage::backup(&live_path, &copy_path, Duration::from_millis(250));
        assert!(error.is_err());
        assert_eq!(copy.load_character(character.id).expect("load"), Some(character));
        let files: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .filter(|name| !name.to_string_lossy().starts_with("cs-1.db"))
            .collect();
        assert!(files.is_empty(), "{files:?}");
        // A source that is not a CS database is refused.
        let stray = dir.path().join("stray.db");
        std::fs::write(&stray, b"not a database").expect("write");
        assert!(
            SqliteStorage::backup(
                &stray,
                &dir.path().join("stray-copy.db"),
                Duration::from_millis(250)
            )
            .is_err()
        );
        assert!(!dir.path().join("stray-copy.db").exists());
    }

    /// NQS-120: the event state's tables hold quest records (status, step, variant, four counters,
    /// completions, start and completion times), character and world variables, the saved bind
    /// and the world state; one run is one transaction (NQS-121, NQS-024): a stale run writes
    /// none of them; `script_log` rows older than `events.log_days` are pruned.
    #[test]
    fn nqs_120_121_event_state_tables_one_transaction_and_log_days() {
        use std::collections::BTreeMap;

        use crate::world::{QuestRecord as Row, SavedBind, VariableScope, WorldRequest, WorldResponse};
        use crate::{
            CharacterEvents, CharacterState, EventCommit, EventLog, NewCharacter, QuestRecord, QuestStatus,
            password::{self, PasswordHashConfig},
        };

        let clock = Arc::new(crate::ManualClock::new(1_000 * crate::SECS_PER_DAY));
        let storage = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");
        let hash = password::hash(
            "password123",
            &PasswordHashConfig {
                memory_kib: 1024,
                iterations: 1,
                parallelism: 1,
                salt_len: 16,
                output_len: 32,
            },
        )
        .expect("hash");
        let account = storage.create_account("Owner", &hash).expect("account");
        let character = storage
            .create_character(&NewCharacter {
                account_id: account.id,
                world: 1,
                slot: 0,
                name: "Adventurer".into(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    zone: 1,
                    level: 1,
                    hp: 10,
                    ..Default::default()
                },
            })
            .expect("character");
        let id = character.id;
        let record = QuestRecord {
            status: QuestStatus::Ready,
            step: 2,
            variant: 1,
            counters: [u32::MAX, 2, 3, 4],
            completions: 5,
            started_at: Some(76),
            completed_at: Some(123),
        };
        let mut state = character.state.clone();
        state.events = CharacterEvents {
            vars: BTreeMap::from([("history.kill".to_owned(), i64::MIN)]),
            quests: BTreeMap::from([(u32::MAX, record)]),
            bind: Some((19, u16::MAX)),
        };
        let commit = |state: &CharacterState, after: i64, tag: &str| EventCommit {
            character: id,
            world: 1,
            class: 1,
            state: state.clone(),
            item_log: Vec::new(),
            script_log: vec![EventLog {
                event: 2,
                tag: tag.to_owned(),
                values: vec![4, -5],
            }],
            world_vars: BTreeMap::from([("trace".to_owned(), (None, after))]),
            log_days: 90,
            clan_change: None,
        };
        storage
            .commit_event(&commit(&state, i64::MAX, "first"))
            .expect("commit");
        storage
            .world_request(&WorldRequest::WriteState(
                "world.1.clock".into(),
                "saved clock".into(),
            ))
            .expect("state");

        let loaded = storage
            .load_character(id)
            .expect("load")
            .expect("character")
            .state;
        assert_eq!(loaded.events, state.events);
        assert!(matches!(
            storage.world_request(&WorldRequest::Quests(id)).expect("quests"),
            WorldResponse::Quests(rows) if rows == [Row {
                quest: u32::MAX,
                status: "ready".into(),
                step: 2,
                variant: 1,
                counters: [u32::MAX, 2, 3, 4],
                completions: 5,
                started_at: Some(76),
                completed_at: Some(123),
            }]
        ));
        for (scope, expected) in [
            (VariableScope::Character(id), Some(i64::MIN)),
            (VariableScope::World(1), None),
        ] {
            assert!(matches!(
                storage.world_request(&WorldRequest::Variable(scope, "history.kill".into(), None)).expect("var"),
                WorldResponse::Variable(value) if value == expected
            ));
        }
        assert_eq!(
            storage.world_variables(1).expect("world vars").get("trace"),
            Some(&i64::MAX)
        );
        assert!(matches!(
            storage.world_request(&WorldRequest::ReadState("world.1.clock".into())).expect("read"),
            WorldResponse::State(Some(value)) if value == "saved clock"
        ));
        storage
            .world_request(&WorldRequest::SaveBind(id, SavedBind { zone: 2, id: 7 }))
            .expect("bind");
        assert_eq!(
            storage
                .load_character(id)
                .expect("load")
                .expect("character")
                .state
                .events
                .bind,
            Some((2, 7))
        );

        // A run on a stale revision writes nothing: not its variables, quests, world
        // variables or log row.
        let mut stale = state.clone();
        stale.events.vars.insert("history.kill".into(), 1);
        stale.events.quests.clear();
        assert!(storage.commit_event(&commit(&stale, 3, "stale")).is_err());
        let after = storage
            .load_character(id)
            .expect("load")
            .expect("character")
            .state;
        assert_eq!(
            (&after.events.vars, &after.events.quests),
            (&state.events.vars, &state.events.quests)
        );
        assert_eq!(
            storage.world_variables(1).expect("world vars").get("trace"),
            Some(&i64::MAX)
        );
        let tags = || {
            let conn = storage.lock_conn().expect("lock");
            let mut statement = conn
                .prepare("SELECT tag, \"values\" FROM script_log ORDER BY id")
                .expect("prepare");
            statement
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
                .expect("query")
                .collect::<Result<Vec<_>, _>>()
                .expect("rows")
        };
        assert_eq!(tags(), [("first".to_owned(), "[4,-5]".to_owned())]);

        // 91 days on, the next logged run prunes the first row (`log_days` 90).
        clock.advance_days(91);
        let mut next = after.clone();
        next.events = state.events.clone();
        next.events.bind = Some((2, 7));
        next.item_revision = storage
            .load_character(id)
            .expect("load")
            .expect("character")
            .state
            .item_revision;
        let mut later = commit(&next, i64::MAX, "later");
        later.world_vars.clear();
        storage.commit_event(&later).expect("later commit");
        assert_eq!(tags(), [("later".to_owned(), "[4,-5]".to_owned())]);
        storage
            .world_request(&WorldRequest::PruneScriptLog(clock.now() + 1))
            .expect("prune");
        assert!(tags().is_empty());
    }
}
