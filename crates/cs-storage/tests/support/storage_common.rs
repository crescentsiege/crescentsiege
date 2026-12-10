//! Helpers shared by the storage test targets: fast password hashes, a sample character, an
//! inventory slot and a storage double that fails or panics on chosen writes.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

use cs_storage::{
    Account, AccountId, AccountWithHash, CharId, Character, CharacterState, CharacterSummary,
    DeleteCharacterOutcome, EncodedPasswordHash, GmLevel, NewCharacter, PasswordHashConfig, PurgeReport,
    SqliteStorage, StatValue, Storage, StorageError, WorldId, ZoneId, password,
};

pub(crate) fn fast_hash_config() -> PasswordHashConfig {
    PasswordHashConfig {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
        salt_len: 16,
        output_len: 32,
    }
}

pub(crate) fn fast_hash(pw: &str) -> EncodedPasswordHash {
    password::hash(pw, &fast_hash_config()).expect("fast hash")
}

pub(crate) fn sample_character(account_id: AccountId, world: WorldId, slot: u8, name: &str) -> NewCharacter {
    NewCharacter {
        account_id,
        world,
        slot,
        name: name.to_owned(),
        nation: 1,
        race: 2,
        class: 3,
        appearance: vec![10, 20, 30],
        state: CharacterState {
            zone: 101,
            position: [12.5, 1.0, -45.25],
            heading: 1.5,
            level: 1,
            experience: 0,
            hp: 100,
            mp: 50,
            stats: vec![StatValue { id: 1, value: 60 }, StatValue { id: 2, value: 55 }],
            money: 250,
            inventory: Default::default(),
            item_revision: 0,
            ..Default::default()
        },
    }
}

/// Configurable fault/panic-injecting Storage test double for verifying Defect 2 & Nit 2.
pub(crate) struct FaultyStorage {
    pub(crate) inner: SqliteStorage,
    pub(crate) fail_key: Option<String>,
    pub(crate) fail_write_remaining: AtomicU32,
    pub(crate) write_attempts: Arc<AtomicU32>,
    pub(crate) retryable: bool,
    pub(crate) fail_reads: AtomicBool,
    pub(crate) read_attempts: Arc<AtomicU32>,
    pub(crate) panic_on_key: Option<String>,
}

impl FaultyStorage {
    pub(crate) fn new(inner: SqliteStorage, fail_times: u32, retryable: bool) -> (Self, Arc<AtomicU32>) {
        let write_attempts = Arc::new(AtomicU32::new(0));
        let read_attempts = Arc::new(AtomicU32::new(0));
        (
            Self {
                inner,
                fail_key: None,
                fail_write_remaining: AtomicU32::new(fail_times),
                write_attempts: write_attempts.clone(),
                retryable,
                fail_reads: AtomicBool::new(false),
                read_attempts,
                panic_on_key: None,
            },
            write_attempts,
        )
    }

    fn maybe_fail_write(&self, key: Option<&str>) -> Result<(), StorageError> {
        if let (Some(panic_key), Some(k)) = (&self.panic_on_key, key)
            && panic_key == k
        {
            panic!("simulated backend panic");
        }
        if let Some(target_key) = &self.fail_key
            && key != Some(target_key.as_str())
        {
            return Ok(());
        }
        self.write_attempts.fetch_add(1, Ordering::SeqCst);
        let prev = self.fail_write_remaining.load(Ordering::SeqCst);
        if prev > 0 {
            self.fail_write_remaining.fetch_sub(1, Ordering::SeqCst);
            if self.retryable {
                return Err(StorageError::retryable("simulated transient sqlite busy"));
            }
            return Err(StorageError::non_retryable("simulated permanent error"));
        }
        Ok(())
    }

    fn maybe_fail_read(&self) -> Result<(), StorageError> {
        self.read_attempts.fetch_add(1, Ordering::SeqCst);
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err(StorageError::retryable("simulated transient read error"));
        }
        Ok(())
    }
}

impl Storage for FaultyStorage {
    fn create_account(
        &self,
        name: &str,
        password_hash: &EncodedPasswordHash,
    ) -> Result<Account, StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.create_account(name, password_hash)
    }
    fn get_account_by_name(&self, name: &str) -> Result<Option<Account>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.get_account_by_name(name)
    }
    fn get_account_with_hash_by_name(&self, name: &str) -> Result<Option<AccountWithHash>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.get_account_with_hash_by_name(name)
    }
    fn get_account_by_id(&self, id: AccountId) -> Result<Option<Account>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.get_account_by_id(id)
    }
    fn get_account_password_hash(&self, id: AccountId) -> Result<Option<EncodedPasswordHash>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.get_account_password_hash(id)
    }
    fn set_password_hash(&self, id: AccountId, new_hash: &EncodedPasswordHash) -> Result<(), StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.set_password_hash(id, new_hash)
    }
    fn compare_and_set_password_hash(
        &self,
        id: AccountId,
        old_hash: &EncodedPasswordHash,
        new_hash: &EncodedPasswordHash,
    ) -> Result<bool, StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.compare_and_set_password_hash(id, old_hash, new_hash)
    }
    fn ban_account(
        &self,
        id: AccountId,
        until: Option<i64>,
        reason: Option<&str>,
    ) -> Result<(), StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.ban_account(id, until, reason)
    }
    fn unban_account(&self, id: AccountId) -> Result<(), StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.unban_account(id)
    }
    fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<(), StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.set_gm_level(id, level)
    }
    fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.list_accounts()
    }
    fn record_last_login(&self, id: AccountId, ip: std::net::IpAddr) -> Result<i64, StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.record_last_login(id, ip)
    }
    fn create_character(&self, character: &NewCharacter) -> Result<Character, StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.create_character(character)
    }
    fn list_characters(
        &self,
        account_id: AccountId,
        world: WorldId,
    ) -> Result<Vec<CharacterSummary>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.list_characters(account_id, world)
    }
    fn list_all_characters(
        &self,
        world: Option<WorldId>,
        include_deleted: bool,
        after_id: Option<CharId>,
        limit: u32,
    ) -> Result<Vec<Character>, StorageError> {
        self.maybe_fail_read()?;
        self.inner
            .list_all_characters(world, include_deleted, after_id, limit)
    }
    fn load_character(&self, id: CharId) -> Result<Option<Character>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.load_character(id)
    }
    fn get_character_by_name(&self, world: WorldId, name: &str) -> Result<Option<Character>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.get_character_by_name(world, name)
    }
    fn name_available(&self, world: WorldId, name: &str, now: i64) -> Result<bool, StorageError> {
        self.maybe_fail_read()?;
        self.inner.name_available(world, name, now)
    }
    fn delete_character(&self, id: CharId) -> Result<DeleteCharacterOutcome, StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.delete_character(id)
    }
    fn restore_character(&self, id: CharId, target_slot: Option<u8>) -> Result<Character, StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.restore_character(id, target_slot)
    }
    fn purge_expired(&self, limit: u32) -> Result<PurgeReport, StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.purge_expired(limit)
    }
    fn rename_character(&self, id: CharId, new_name: &str) -> Result<Character, StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.rename_character(id, new_name)
    }
    fn move_character(
        &self,
        id: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    ) -> Result<(), StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.move_character(id, zone, position, heading)
    }
    fn save_character_state(&self, id: CharId, state: &CharacterState) -> Result<(), StorageError> {
        self.maybe_fail_write(None)?;
        self.inner.save_character_state(id, state)
    }
    fn kv_get(&self, key: &str) -> Result<Option<String>, StorageError> {
        self.maybe_fail_read()?;
        self.inner.kv_get(key)
    }
    fn kv_set(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.maybe_fail_write(Some(key))?;
        self.inner.kv_set(key, value)
    }
    fn kv_delete(&self, key: &str) -> Result<bool, StorageError> {
        self.maybe_fail_write(Some(key))?;
        self.inner.kv_delete(key)
    }
}

pub(crate) fn item_slot(serial: u64, index: u16) -> cs_storage::InventorySlot {
    use cs_storage::{InventorySlot, ItemInstance, ItemPlace, ItemProperty};
    InventorySlot {
        place: ItemPlace { area: 1, index },
        item: ItemInstance {
            serial,
            item: 70_021,
            count: 3,
            durability: 0,
            state: 3,
            expires: Some(u64::MAX - 5),
            props: vec![ItemProperty {
                id: 152,
                value: i32::MIN,
            }],
        },
    }
}

/// A temporary folder for a test database, on a RAM-backed file system where the host has one
/// (`/dev/shm`), else in the system's temporary folder. The real writers write real files there; only the
/// disk's sync time is left out, which on a busy disk took seconds a test (TST-007). Durability
/// across a real crash is checked in `storage_process`, on the system's temporary folder.
pub(crate) fn test_dir() -> tempfile::TempDir {
    let shm = std::path::Path::new("/dev/shm");
    if shm.is_dir()
        && let Ok(dir) = tempfile::Builder::new().prefix("cs-storage-").tempdir_in(shm)
    {
        return dir;
    }
    tempfile::tempdir().expect("a temporary folder")
}
