//! Storage interface (ARCH-090) and write-delay test hook (T-ARCH-07).

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::{
    Account, AccountId, AccountWithHash, CharId, Character, CharacterState, CharacterSummary,
    DeleteCharacterOutcome, EncodedPasswordHash, GmLevel, NewCharacter, PurgeReport, StorageError,
    StorageLimits, WorldId, ZoneId,
};

/// Durable server storage interface (ARCH-090, ARCH-091).
///
/// Implementations must ensure that every acknowledged write is durable before returning `Ok`.
/// Password hashing never runs inside storage (ACC-003, SRV-011): account methods accept and
/// return [`EncodedPasswordHash`] PHC strings produced by [`crate::password`] on a separate pool.
pub trait Storage: Send + Sync {
    // --- Accounts ---

    /// Creates a new account after validating name rules (ACC-001) and storing the pre-hashed
    /// PHC string (ACC-002, ACC-003).
    fn create_account(
        &self,
        name: &str,
        password_hash: &EncodedPasswordHash,
    ) -> Result<Account, StorageError>;

    /// Looks up an account by name after validating against ACC-001 rules.
    ///
    /// Returns `Ok(None)` if the name fails ACC-001 validation or does not exist.
    fn get_account_by_name(&self, name: &str) -> Result<Option<Account>, StorageError>;

    /// Looks up an account and its stored PHC password hash by name after validating against
    /// ACC-001 rules (for off-thread verification in the server's hashing pool, ACC-003).
    ///
    /// Returns `Ok(None)` if the name fails ACC-001 validation or does not exist.
    fn get_account_with_hash_by_name(&self, name: &str) -> Result<Option<AccountWithHash>, StorageError>;

    /// Looks up an account by its identifier.
    fn get_account_by_id(&self, id: AccountId) -> Result<Option<Account>, StorageError>;

    /// Returns an account's stored PHC password hash by account ID.
    fn get_account_password_hash(&self, id: AccountId) -> Result<Option<EncodedPasswordHash>, StorageError>;

    /// Replaces an account's stored PHC password hash unconditionally (e.g. admin `set-password`).
    fn set_password_hash(&self, id: AccountId, new_hash: &EncodedPasswordHash) -> Result<(), StorageError>;

    /// Atomically updates an account's stored PHC password hash only if it still equals `old_hash`.
    ///
    /// Used when upgrading a hash after login so a concurrent password change is never overwritten.
    /// Returns `Ok(true)` if the swap occurred, or `Ok(false)` if 0 rows matched (not an error).
    fn compare_and_set_password_hash(
        &self,
        id: AccountId,
        old_hash: &EncodedPasswordHash,
        new_hash: &EncodedPasswordHash,
    ) -> Result<bool, StorageError>;

    /// Bans an account with an optional expiry timestamp (UTC Unix seconds) and reason (ACC-006).
    fn ban_account(
        &self,
        id: AccountId,
        until: Option<i64>,
        reason: Option<&str>,
    ) -> Result<(), StorageError>;

    /// Clears any ban on an account (ACC-006).
    fn unban_account(&self, id: AccountId) -> Result<(), StorageError>;

    /// Sets an account's GM level (0..=3, ACC-007).
    fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<(), StorageError>;

    /// Lists all accounts ordered by ID.
    fn list_accounts(&self) -> Result<Vec<Account>, StorageError>;

    /// Records the current UTC timestamp as the account's `last_login_at`, and `ip` as its
    /// `last_login_ip` (ACC-008), and returns the timestamp.
    fn record_last_login(&self, id: AccountId, ip: std::net::IpAddr) -> Result<i64, StorageError>;

    // --- Characters ---

    /// Creates a character in `(account_id, world, slot)` enforcing per-world folded-name
    /// uniqueness and active name holds (CHA-003, SES-012).
    fn create_character(&self, character: &NewCharacter) -> Result<Character, StorageError>;

    /// Lists an account's active, slotted characters in one world in ascending slot order (SES-011).
    fn list_characters(
        &self,
        account_id: AccountId,
        world: WorldId,
    ) -> Result<Vec<CharacterSummary>, StorageError>;

    /// Lists characters across accounts with keyset pagination (`id > after_id`, at most `limit`
    /// rows in ascending ID order), optionally filtered to one world and optionally including deleted.
    fn list_all_characters(
        &self,
        world: Option<WorldId>,
        include_deleted: bool,
        after_id: Option<CharId>,
        limit: u32,
    ) -> Result<Vec<Character>, StorageError>;

    /// Loads a character record by ID (including soft-deleted rows prior to purge).
    fn load_character(&self, id: CharId) -> Result<Option<Character>, StorageError>;

    /// Looks up a live (not deleted, not sealed) character in `world` by its CHA-003 folded name.
    fn get_character_by_name(&self, world: WorldId, name: &str) -> Result<Option<Character>, StorageError>;

    /// Whether no active character or unexpired hold reserves the folded name in this world.
    /// Pass the current UTC second from the caller's clock (CHA-003).
    fn name_available(&self, world: WorldId, name: &str, now: i64) -> Result<bool, StorageError>;

    /// Soft-deletes an active character, freeing its slot and recording a name hold owned by
    /// this character for `name_hold_days` (CHA-003, CHA-004, CHA-009).
    fn delete_character(&self, id: CharId) -> Result<DeleteCharacterOutcome, StorageError>;

    /// Restores a soft-deleted character within its purge window into `target_slot` or its
    /// original slot if `target_slot` is `None` (CHA-004).
    fn restore_character(&self, id: CharId, target_slot: Option<u8>) -> Result<Character, StorageError>;

    /// Permanently deletes soft-deleted characters past `purge_days` and expired name holds
    /// (CHA-004, OPS-033): at most `limit` of each, oldest first, in one short transaction. A
    /// purged character's items go with it; `item_log` rows stay for ISV-110's own retention.
    /// A sealed character held by one of those items is purged with it and counted, beyond
    /// `limit` (Q-1702). A backlog goes in several calls, so other writes run between them.
    fn purge_expired(&self, limit: u32) -> Result<PurgeReport, StorageError>;

    /// Renames an active character, enforcing CHA-003 and holding the old name (owned by this
    /// character) for `name_hold_days` (CHA-008).
    fn rename_character(&self, id: CharId, new_name: &str) -> Result<Character, StorageError>;

    /// Moves an active character to a new zone, position and heading (SRV-002, CHA-005).
    fn move_character(
        &self,
        id: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    ) -> Result<(), StorageError>;

    /// Saves the M5 mutable character state (CHA-005).
    fn save_character_state(&self, id: CharId, state: &CharacterState) -> Result<(), StorageError>;

    // --- Key-value state (SRV-020) ---

    /// Reads a value from the server key-value table.
    fn load_familiars(&self, holder: CharId) -> Result<Vec<crate::FamiliarRecord>, StorageError> {
        let _ = holder;
        Ok(Vec::new())
    }

    fn load_familiar_serials(&self, serials: &[u64]) -> Result<Vec<crate::FamiliarRecord>, StorageError> {
        let _ = serials;
        Ok(Vec::new())
    }

    fn load_familiar_places(&self, serial: u64, area: u8) -> Result<Vec<crate::InventorySlot>, StorageError> {
        let _ = (serial, area);
        Ok(Vec::new())
    }

    fn write_familiar(&self, change: &crate::FamiliarWrite) -> Result<(), StorageError> {
        let _ = change;
        Err(StorageError::non_retryable(
            "familiar storage operation unavailable",
        ))
    }

    fn reserve_item_serials(&self, world: WorldId) -> Result<std::ops::Range<u64>, StorageError> {
        let _ = (world,);
        Err(StorageError::non_retryable("item storage operation unavailable"))
    }

    fn load_item_storage(
        &self,
        owner: crate::StorageOwner,
        area: u8,
    ) -> Result<crate::ItemHoldings, StorageError> {
        let _ = (owner, area);
        Err(StorageError::non_retryable("item storage operation unavailable"))
    }

    /// Return the current storage and commit any expirations before opening it (ISV-018).
    fn open_item_storage(
        &self,
        owner: crate::StorageOwner,
        area: u8,
        zone: ZoneId,
    ) -> Result<crate::ItemHoldings, StorageError> {
        let _ = (owner, area, zone);
        Err(StorageError::non_retryable("item storage operation unavailable"))
    }

    /// Replace the whole inn storage of `owner` (ISV-070) with `slots` and `money`, as a
    /// start state seeds it before a server loads (REF-020A `storage`, `storage_gold`; Q-1726).
    /// The owner must exist (an account, or a character not deleted). Storage keeps places by
    /// index only: a slot's `place.area` is not stored, and readers give the storage area. No
    /// item log row is written; the storage revision moves on, so a session that read the
    /// storage before cannot overwrite it. Slots and money follow ISV-120's bounds; serials
    /// come from [`Self::reserve_item_serials`] and must be unused.
    fn seed_item_storage(
        &self,
        owner: crate::StorageOwner,
        slots: &[crate::InventorySlot],
        money: u64,
    ) -> Result<(), StorageError> {
        let _ = (owner, slots, money);
        Err(StorageError::non_retryable("item storage operation unavailable"))
    }

    fn mall_request(&self, _request: &crate::mall::Request) -> Result<crate::mall::Response, StorageError> {
        Err(StorageError::non_retryable("mall storage is unavailable"))
    }

    fn commit_item_transfer(&self, transfer: &crate::ItemTransfer) -> Result<(), StorageError> {
        let _ = (transfer,);
        Err(StorageError::non_retryable("item storage operation unavailable"))
    }

    fn load_service_secret(
        &self,
        account: AccountId,
        key: &str,
    ) -> Result<Option<crate::EncodedPasswordHash>, StorageError> {
        let _ = (account, key);
        Err(StorageError::non_retryable("item service operation unavailable"))
    }

    fn commit_item_service(
        &self,
        transfer: &crate::ItemTransfer,
        effects: &crate::ItemServiceEffects,
    ) -> Result<(), StorageError> {
        let _ = (transfer, effects);
        Err(StorageError::non_retryable("item service operation unavailable"))
    }

    fn commit_item_seal(
        &self,
        _transfer: &crate::ItemTransfer,
        _seal: &crate::seals::Change,
    ) -> Result<(), StorageError> {
        Err(StorageError::non_retryable("character seals unavailable"))
    }

    fn war_item_held(&self, _world: WorldId, _id: CharId, _item: u32) -> Result<bool, StorageError> {
        Err(StorageError::non_retryable("war holdings operation unavailable"))
    }

    fn reset_war_month(&self, _world: WorldId, _period: i32) -> Result<bool, StorageError> {
        Ok(false)
    }

    fn castles(&self, _world: WorldId) -> Result<Vec<crate::castles::Castle>, StorageError> {
        Ok(Vec::new())
    }

    fn commit_castle(&self, _commit: &crate::castles::CastleCommit) -> Result<(), StorageError> {
        Err(StorageError::non_retryable("castle storage unavailable"))
    }

    fn stored_wars(&self, world: WorldId) -> Result<crate::StoredWars, StorageError> {
        let _ = world;
        Ok(crate::StoredWars::default())
    }

    fn commit_war(&self, commit: &crate::WarCommit) -> Result<(), StorageError> {
        let _ = commit;
        Err(StorageError::non_retryable("war storage operation unavailable"))
    }

    fn store_battle_returns(
        &self,
        _world: WorldId,
        _returns: &[crate::BattleReturn],
    ) -> Result<(), StorageError> {
        Err(StorageError::non_retryable("battle return storage unavailable"))
    }

    fn remove_battle_return(&self, _world: WorldId, _id: CharId, _conflict: u64) -> Result<(), StorageError> {
        Err(StorageError::non_retryable("battle return storage unavailable"))
    }

    fn load_battle_returns(&self, _world: WorldId) -> Result<Vec<crate::BattleReturn>, StorageError> {
        Ok(Vec::new())
    }

    /// ROM-005: stores `row` and writes its return place as the character's location, in one transaction.
    fn store_room_return(&self, _world: WorldId, _row: &crate::RoomReturn) -> Result<(), StorageError> {
        Err(StorageError::non_retryable("room return storage unavailable"))
    }

    /// ROM-005: deletes the character's room return and, when `place` is given, writes it as the location, in one
    /// transaction.
    fn clear_room_return(
        &self,
        _world: WorldId,
        _id: CharId,
        _place: Option<(ZoneId, [f32; 3], f32)>,
    ) -> Result<(), StorageError> {
        Err(StorageError::non_retryable("room return storage unavailable"))
    }

    /// ROM-005: deletes every room return of `world` (a server start ends every run); how many there were.
    fn end_room_returns(&self, _world: WorldId) -> Result<u64, StorageError> {
        Ok(0)
    }

    /// ROM-031: records the reward of `commit`'s run and character and applies its payout, in one transaction:
    /// true when paid now, false (nothing written) when that run already paid that character.
    fn commit_room_reward(&self, _commit: &crate::RoomRewardCommit) -> Result<bool, StorageError> {
        Err(StorageError::non_retryable("room reward storage unavailable"))
    }

    fn commit_event(&self, event: &crate::EventCommit) -> Result<(), StorageError> {
        let _ = event;
        Err(StorageError::non_retryable("event storage operation unavailable"))
    }

    fn update_quest_records(
        &self,
        id: CharId,
        world: WorldId,
        update: &crate::UpdateQuestRecords,
    ) -> Result<(), StorageError> {
        let _ = (id, world, update);
        Err(StorageError::non_retryable("quest storage operation unavailable"))
    }

    fn world_variables(
        &self,
        world: WorldId,
    ) -> Result<std::collections::BTreeMap<String, i64>, StorageError> {
        let _ = world;
        Ok(Default::default())
    }

    fn append_item_log(&self, entries: &[crate::ItemLogEntry]) -> Result<(), StorageError> {
        let _ = (entries,);
        Err(StorageError::non_retryable("item storage operation unavailable"))
    }

    /// Deletes at most `limit` `item_log` rows older than `before` (ISV-110) and returns how
    /// many it deleted. A backlog goes in several calls, so other writes run between them.
    fn prune_item_log(&self, before: i64, limit: u32) -> Result<u64, StorageError> {
        let _ = (before, limit);
        Err(StorageError::non_retryable("item storage operation unavailable"))
    }

    /// Deletes at most `limit` `social_pending` rows (CSS-045) older than `before`, oldest
    /// first, and returns how many it deleted (`social.pending_days`, OPS-033).
    fn prune_social_pending(&self, before: i64, limit: u32) -> Result<u64, StorageError> {
        let _ = (before, limit);
        Err(StorageError::non_retryable(
            "social storage operation unavailable",
        ))
    }

    fn kv_get(&self, key: &str) -> Result<Option<String>, StorageError>;

    /// Read or update durable world data.
    fn world_request(
        &self,
        request: &crate::world::WorldRequest,
    ) -> Result<crate::world::WorldResponse, StorageError> {
        let _ = request;
        Err(StorageError::non_retryable("world storage operation unavailable"))
    }

    /// Writes a value to the server key-value table.
    fn kv_set(&self, key: &str, value: &str) -> Result<(), StorageError>;

    /// Deletes a key from the server key-value table, returning `true` if a row existed.
    fn kv_delete(&self, key: &str) -> Result<bool, StorageError>;

    /// Input size limits enforced by this storage backend (shared with [`crate::StorageHandle`]).
    fn limits(&self) -> StorageLimits {
        StorageLimits::default()
    }
}

/// Shared handle to adjust the artificial write delay of a [`DelayedStorage`] at runtime (T-ARCH-07).
#[derive(Debug, Clone)]
pub struct WriteDelayHandle {
    delay_nanos: Arc<AtomicU64>,
}

impl WriteDelayHandle {
    /// Creates a new handle initialized with `delay`.
    #[must_use]
    pub fn new(delay: Duration) -> Self {
        Self {
            delay_nanos: Arc::new(AtomicU64::new(duration_to_nanos_sat(delay))),
        }
    }

    /// Reads the currently configured write delay.
    #[must_use]
    pub fn delay(&self) -> Duration {
        Duration::from_nanos(self.delay_nanos.load(Ordering::SeqCst))
    }

    /// Updates the write delay for subsequent writes.
    pub fn set_delay(&self, delay: Duration) {
        self.delay_nanos
            .store(duration_to_nanos_sat(delay), Ordering::SeqCst);
    }

    fn sleep_if_needed(&self) {
        let nanos = self.delay_nanos.load(Ordering::SeqCst);
        if nanos > 0 {
            std::thread::sleep(Duration::from_nanos(nanos));
        }
    }
}

fn duration_to_nanos_sat(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// Test hook wrapper that slows every write operation on an inner [`Storage`] by a configurable
/// delay (T-ARCH-07).
#[derive(Debug)]
pub struct DelayedStorage<S> {
    inner: S,
    delay: WriteDelayHandle,
}

impl<S> DelayedStorage<S> {
    /// Wraps `inner` so every write pauses for `delay`.
    #[must_use]
    pub fn new(inner: S, delay: Duration) -> Self {
        Self {
            inner,
            delay: WriteDelayHandle::new(delay),
        }
    }

    /// Wraps `inner` using an externally held [`WriteDelayHandle`].
    #[must_use]
    pub const fn with_handle(inner: S, delay: WriteDelayHandle) -> Self {
        Self { inner, delay }
    }

    /// Returns a clone of the handle controlling this wrapper's write delay.
    #[must_use]
    pub fn delay_handle(&self) -> WriteDelayHandle {
        self.delay.clone()
    }

    /// Updates the write delay.
    pub fn set_delay(&self, delay: Duration) {
        self.delay.set_delay(delay);
    }

    /// Returns a reference to the wrapped storage.
    #[must_use]
    pub const fn inner(&self) -> &S {
        &self.inner
    }

    /// Unwraps and returns the inner storage.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: Storage> Storage for DelayedStorage<S> {
    fn create_account(
        &self,
        name: &str,
        password_hash: &EncodedPasswordHash,
    ) -> Result<Account, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.create_account(name, password_hash)
    }

    fn get_account_by_name(&self, name: &str) -> Result<Option<Account>, StorageError> {
        self.inner.get_account_by_name(name)
    }

    fn get_account_with_hash_by_name(&self, name: &str) -> Result<Option<AccountWithHash>, StorageError> {
        self.inner.get_account_with_hash_by_name(name)
    }

    fn get_account_by_id(&self, id: AccountId) -> Result<Option<Account>, StorageError> {
        self.inner.get_account_by_id(id)
    }

    fn get_account_password_hash(&self, id: AccountId) -> Result<Option<EncodedPasswordHash>, StorageError> {
        self.inner.get_account_password_hash(id)
    }

    fn set_password_hash(&self, id: AccountId, new_hash: &EncodedPasswordHash) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.set_password_hash(id, new_hash)
    }

    fn compare_and_set_password_hash(
        &self,
        id: AccountId,
        old_hash: &EncodedPasswordHash,
        new_hash: &EncodedPasswordHash,
    ) -> Result<bool, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.compare_and_set_password_hash(id, old_hash, new_hash)
    }

    fn ban_account(
        &self,
        id: AccountId,
        until: Option<i64>,
        reason: Option<&str>,
    ) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.ban_account(id, until, reason)
    }

    fn unban_account(&self, id: AccountId) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.unban_account(id)
    }

    fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.set_gm_level(id, level)
    }

    fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
        self.inner.list_accounts()
    }

    fn record_last_login(&self, id: AccountId, ip: std::net::IpAddr) -> Result<i64, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.record_last_login(id, ip)
    }

    fn create_character(&self, character: &NewCharacter) -> Result<Character, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.create_character(character)
    }

    fn list_characters(
        &self,
        account_id: AccountId,
        world: WorldId,
    ) -> Result<Vec<CharacterSummary>, StorageError> {
        self.inner.list_characters(account_id, world)
    }

    fn list_all_characters(
        &self,
        world: Option<WorldId>,
        include_deleted: bool,
        after_id: Option<CharId>,
        limit: u32,
    ) -> Result<Vec<Character>, StorageError> {
        self.inner
            .list_all_characters(world, include_deleted, after_id, limit)
    }

    fn load_character(&self, id: CharId) -> Result<Option<Character>, StorageError> {
        self.inner.load_character(id)
    }

    fn get_character_by_name(&self, world: WorldId, name: &str) -> Result<Option<Character>, StorageError> {
        self.inner.get_character_by_name(world, name)
    }

    fn name_available(&self, world: WorldId, name: &str, now: i64) -> Result<bool, StorageError> {
        self.inner.name_available(world, name, now)
    }

    fn delete_character(&self, id: CharId) -> Result<DeleteCharacterOutcome, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.delete_character(id)
    }

    fn restore_character(&self, id: CharId, target_slot: Option<u8>) -> Result<Character, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.restore_character(id, target_slot)
    }

    fn purge_expired(&self, limit: u32) -> Result<PurgeReport, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.purge_expired(limit)
    }

    fn rename_character(&self, id: CharId, new_name: &str) -> Result<Character, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.rename_character(id, new_name)
    }

    fn move_character(
        &self,
        id: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    ) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.move_character(id, zone, position, heading)
    }

    fn save_character_state(&self, id: CharId, state: &CharacterState) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.save_character_state(id, state)
    }

    fn load_familiars(&self, holder: CharId) -> Result<Vec<crate::FamiliarRecord>, StorageError> {
        self.inner.load_familiars(holder)
    }

    fn load_familiar_serials(&self, serials: &[u64]) -> Result<Vec<crate::FamiliarRecord>, StorageError> {
        self.inner.load_familiar_serials(serials)
    }

    fn load_familiar_places(&self, serial: u64, area: u8) -> Result<Vec<crate::InventorySlot>, StorageError> {
        self.inner.load_familiar_places(serial, area)
    }

    fn write_familiar(&self, change: &crate::FamiliarWrite) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.write_familiar(change)
    }

    fn reserve_item_serials(&self, world: WorldId) -> Result<std::ops::Range<u64>, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.reserve_item_serials(world)
    }

    fn load_item_storage(
        &self,
        owner: crate::StorageOwner,
        area: u8,
    ) -> Result<crate::ItemHoldings, StorageError> {
        self.inner.load_item_storage(owner, area)
    }

    fn open_item_storage(
        &self,
        owner: crate::StorageOwner,
        area: u8,
        zone: ZoneId,
    ) -> Result<crate::ItemHoldings, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.open_item_storage(owner, area, zone)
    }

    fn seed_item_storage(
        &self,
        owner: crate::StorageOwner,
        slots: &[crate::InventorySlot],
        money: u64,
    ) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.seed_item_storage(owner, slots, money)
    }

    fn mall_request(&self, request: &crate::mall::Request) -> Result<crate::mall::Response, StorageError> {
        self.inner.mall_request(request)
    }

    fn commit_item_transfer(&self, transfer: &crate::ItemTransfer) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.commit_item_transfer(transfer)
    }

    fn load_service_secret(
        &self,
        account: AccountId,
        key: &str,
    ) -> Result<Option<crate::EncodedPasswordHash>, StorageError> {
        self.inner.load_service_secret(account, key)
    }

    fn commit_item_service(
        &self,
        transfer: &crate::ItemTransfer,
        effects: &crate::ItemServiceEffects,
    ) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.commit_item_service(transfer, effects)
    }

    fn commit_item_seal(
        &self,
        transfer: &crate::ItemTransfer,
        seal: &crate::seals::Change,
    ) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.commit_item_seal(transfer, seal)
    }

    fn war_item_held(&self, world: WorldId, id: CharId, item: u32) -> Result<bool, StorageError> {
        self.inner.war_item_held(world, id, item)
    }

    fn reset_war_month(&self, world: WorldId, period: i32) -> Result<bool, StorageError> {
        self.inner.reset_war_month(world, period)
    }

    fn castles(&self, world: WorldId) -> Result<Vec<crate::castles::Castle>, StorageError> {
        self.inner.castles(world)
    }

    fn commit_castle(&self, commit: &crate::castles::CastleCommit) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.commit_castle(commit)
    }

    fn stored_wars(&self, world: WorldId) -> Result<crate::StoredWars, StorageError> {
        self.inner.stored_wars(world)
    }

    fn commit_war(&self, commit: &crate::WarCommit) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.commit_war(commit)
    }

    fn store_battle_returns(
        &self,
        world: WorldId,
        returns: &[crate::BattleReturn],
    ) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.store_battle_returns(world, returns)
    }

    fn remove_battle_return(&self, world: WorldId, id: CharId, conflict: u64) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.remove_battle_return(world, id, conflict)
    }

    fn load_battle_returns(&self, world: WorldId) -> Result<Vec<crate::BattleReturn>, StorageError> {
        self.inner.load_battle_returns(world)
    }

    fn store_room_return(&self, world: WorldId, row: &crate::RoomReturn) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.store_room_return(world, row)
    }

    fn clear_room_return(
        &self,
        world: WorldId,
        id: CharId,
        place: Option<(ZoneId, [f32; 3], f32)>,
    ) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.clear_room_return(world, id, place)
    }

    fn end_room_returns(&self, world: WorldId) -> Result<u64, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.end_room_returns(world)
    }

    fn commit_room_reward(&self, commit: &crate::RoomRewardCommit) -> Result<bool, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.commit_room_reward(commit)
    }

    fn commit_event(&self, event: &crate::EventCommit) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.commit_event(event)
    }

    fn update_quest_records(
        &self,
        id: CharId,
        world: WorldId,
        update: &crate::UpdateQuestRecords,
    ) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.update_quest_records(id, world, update)
    }

    fn world_variables(
        &self,
        world: WorldId,
    ) -> Result<std::collections::BTreeMap<String, i64>, StorageError> {
        self.inner.world_variables(world)
    }

    fn append_item_log(&self, entries: &[crate::ItemLogEntry]) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.append_item_log(entries)
    }

    fn prune_item_log(&self, before: i64, limit: u32) -> Result<u64, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.prune_item_log(before, limit)
    }

    fn prune_social_pending(&self, before: i64, limit: u32) -> Result<u64, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.prune_social_pending(before, limit)
    }

    fn world_request(
        &self,
        request: &crate::world::WorldRequest,
    ) -> Result<crate::world::WorldResponse, StorageError> {
        if request.is_write() {
            self.delay.sleep_if_needed();
        }
        self.inner.world_request(request)
    }

    fn kv_get(&self, key: &str) -> Result<Option<String>, StorageError> {
        self.inner.kv_get(key)
    }

    fn kv_set(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.delay.sleep_if_needed();
        self.inner.kv_set(key, value)
    }

    fn kv_delete(&self, key: &str) -> Result<bool, StorageError> {
        self.delay.sleep_if_needed();
        self.inner.kv_delete(key)
    }

    fn limits(&self) -> StorageLimits {
        self.inner.limits()
    }
}
