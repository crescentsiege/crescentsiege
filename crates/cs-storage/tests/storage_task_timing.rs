#![allow(clippy::expect_used, clippy::panic)]
//! Storage task and write-delay tests that measure wall-clock time: retry backoff, the delay hook
//! and real SQLite lock contention. They sleep or time their steps, so this target is not a
//! TST-007 unit target; the in-process storage tests are in `storage_tests`.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use cs_storage::{
    Account, AccountId, AccountWithHash, CharId, Character, CharacterState, CharacterSummary,
    DEFAULT_BUSY_TIMEOUT, DEFAULT_MAX_PENDING_RETRIES, DelayedStorage, DeleteCharacterOutcome,
    EncodedPasswordHash, EnqueueError, GmLevel, ManualClock, NewCharacter, PurgeReport, ReplyError,
    SqliteStorage, Storage, StorageConfig, StorageError, StorageTaskConfig, WorldId, WriteDelayHandle,
    ZoneId, spawn_storage_task,
};
use rusqlite::Connection;
use tempfile::tempdir;

#[path = "support/storage_common.rs"]
#[allow(dead_code)]
mod common;
use common::{FaultyStorage, fast_hash, sample_character};

/// Storage task acceptance test (ARCH-081, ARCH-091, SRV-011, T-ARCH-07 hook):
/// Full queue is reported without blocking; write-delay hook works dynamically; default busy_timeout is 250 ms.
#[test]
fn storage_task_reports_full_queue_without_blocking() {
    assert_eq!(StorageConfig::default().busy_timeout, DEFAULT_BUSY_TIMEOUT);
    assert_eq!(DEFAULT_BUSY_TIMEOUT, Duration::from_millis(250));

    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let delay_handle = WriteDelayHandle::new(Duration::from_millis(120));
    let delayed = DelayedStorage::with_handle(sqlite, delay_handle.clone());

    let (handle, worker) = spawn_storage_task(
        delayed,
        StorageTaskConfig {
            queue_capacity: 2,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 0,
            initial_retry_backoff: Duration::ZERO,
            max_retry_backoff: Duration::ZERO,
        },
    )
    .expect("spawn");

    let mut replies = Vec::new();
    let mut saw_full = false;
    let start = Instant::now();
    for i in 0..8 {
        let call_start = Instant::now();
        match handle.kv_set(format!("k{i}"), format!("v{i}")) {
            Ok(reply) => replies.push(reply),
            Err(EnqueueError::QueueFull) => {
                assert!(call_start.elapsed() < Duration::from_millis(30));
                saw_full = true;
                break;
            }
            Err(other) => panic!("unexpected enqueue error: {other}"),
        }
    }
    assert!(saw_full, "expected bounded queue to report QueueFull");
    assert!(start.elapsed() < Duration::from_millis(80));
    assert!(handle.queue_len() <= handle.queue_capacity());

    delay_handle.set_delay(Duration::ZERO);
    for reply in replies {
        reply.recv_blocking().expect("queued write succeeds");
    }
    drop(handle);
    worker.join().expect("worker joins cleanly");
}

/// Defect 2: Delayed retries must NOT sleep on the worker thread; other requests keep being
/// served immediately while a failed write waits in the delayed-retry heap, and reads are never retried.
#[test]
fn storage_task_delayed_retries_do_not_block_other_requests() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let (mut faulty, write_attempts) = FaultyStorage::new(sqlite, 1, true);
    faulty.fail_key = Some("slow_retry".to_owned());
    let read_attempts = faulty.read_attempts.clone();

    let (handle, worker) = spawn_storage_task(
        faulty,
        StorageTaskConfig {
            queue_capacity: 16,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 2,
            initial_retry_backoff: Duration::from_millis(200),
            max_retry_backoff: Duration::from_millis(400),
        },
    )
    .expect("spawn");

    // Seed a key to read quickly.
    handle
        .kv_set("fast_key", "initial")
        .expect("enqueue")
        .recv_blocking()
        .expect("seed");

    // Enqueue a failing write whose first retry is scheduled 200 ms from now.
    let retry_start = Instant::now();
    let slow_reply = handle
        .kv_set("slow_retry", "eventually_ok")
        .expect("enqueue slow");

    // Immediately serve an unrelated write and read while `slow_retry` is waiting for backoff.
    let fast_start = Instant::now();
    handle
        .kv_set("other_key", "fast_write")
        .expect("enqueue other")
        .recv_blocking()
        .expect("other write");
    let got = handle
        .kv_get("other_key")
        .expect("enqueue read")
        .recv_blocking()
        .expect("other read");
    assert_eq!(got, Some("fast_write".to_owned()));
    // Must complete well under the 200 ms retry backoff (worker did NOT sleep!).
    assert!(
        fast_start.elapsed() < Duration::from_millis(80),
        "worker was blocked during retry backoff: {:?}",
        fast_start.elapsed()
    );

    // Wait for `slow_retry` to complete on its delayed retry.
    slow_reply.recv_blocking().expect("slow retry succeeds");
    assert!(retry_start.elapsed() >= Duration::from_millis(180));
    assert_eq!(write_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(read_attempts.load(Ordering::SeqCst), 1);

    drop(handle);
    worker.join().expect("join");

    // Verify reads returning a retryable error are NOT retried.
    let clock2 = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite2 = SqliteStorage::open_in_memory(StorageConfig::default(), clock2).expect("open");
    let (faulty_read, _) = FaultyStorage::new(sqlite2, 0, true);
    faulty_read.fail_reads.store(true, Ordering::SeqCst);
    let read_attempts2 = faulty_read.read_attempts.clone();

    let (handle2, worker2) = spawn_storage_task(
        faulty_read,
        StorageTaskConfig {
            queue_capacity: 8,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 3,
            initial_retry_backoff: Duration::from_millis(50),
            max_retry_backoff: Duration::from_millis(200),
        },
    )
    .expect("spawn");

    let err = handle2
        .kv_get("any")
        .expect("enqueue")
        .recv_blocking()
        .expect_err("read fails");
    assert!(matches!(
        err,
        ReplyError::Storage(StorageError::Backend { retryable: true, .. })
    ));
    assert_eq!(read_attempts2.load(Ordering::SeqCst), 1);
    drop(handle2);
    worker2.join().expect("join");
}

/// Storage task retries transient write failures with backoff and reports exhaustion (SRV-011).
#[test]
fn storage_task_retries_failing_write_and_reports_error() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));

    // Case 1: fails twice, succeeds on third attempt.
    let sqlite_ok = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");
    let (flaky_ok, attempts_ok) = FaultyStorage::new(sqlite_ok, 2, true);
    let (handle_ok, worker_ok) = spawn_storage_task(
        flaky_ok,
        StorageTaskConfig {
            queue_capacity: 8,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 3,
            initial_retry_backoff: Duration::from_millis(10),
            max_retry_backoff: Duration::from_millis(40),
        },
    )
    .expect("spawn");

    let start_ok = Instant::now();
    handle_ok
        .kv_set("retry_key", "recovered")
        .expect("enqueue")
        .recv_blocking()
        .expect("should succeed on attempt 3");
    assert!(start_ok.elapsed() >= Duration::from_millis(25));
    assert_eq!(attempts_ok.load(Ordering::SeqCst), 3);
    assert_eq!(
        handle_ok
            .kv_get("retry_key")
            .expect("enqueue")
            .recv_blocking()
            .expect("read"),
        Some("recovered".to_owned())
    );
    drop(handle_ok);
    worker_ok.join().expect("join");

    // Case 2: fails more times than max_write_retries -> exhausted and reported to caller.
    let sqlite_err = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");
    let (flaky_err, attempts_err) = FaultyStorage::new(sqlite_err, 10, true);
    let (handle_err, worker_err) = spawn_storage_task(
        flaky_err,
        StorageTaskConfig {
            queue_capacity: 8,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 2,
            initial_retry_backoff: Duration::from_millis(10),
            max_retry_backoff: Duration::from_millis(40),
        },
    )
    .expect("spawn");

    let start_err = Instant::now();
    let res = handle_err
        .kv_set("failing_key", "nope")
        .expect("enqueue")
        .recv_blocking();
    assert!(start_err.elapsed() >= Duration::from_millis(25));
    assert_eq!(attempts_err.load(Ordering::SeqCst), 3);
    assert!(matches!(
        res,
        Err(ReplyError::Storage(StorageError::Backend { retryable: true, .. }))
    ));
    drop(handle_err);
    worker_err.join().expect("join");

    // Case 3: non-retryable error is NOT retried.
    let sqlite_perm = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let (flaky_perm, attempts_perm) = FaultyStorage::new(sqlite_perm, 5, false);
    let (handle_perm, worker_perm) = spawn_storage_task(
        flaky_perm,
        StorageTaskConfig {
            queue_capacity: 8,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 3,
            initial_retry_backoff: Duration::from_millis(50),
            max_retry_backoff: Duration::from_millis(200),
        },
    )
    .expect("spawn");

    let perm_res = handle_perm
        .kv_set("perm_key", "nope")
        .expect("enqueue")
        .recv_blocking();
    assert_eq!(attempts_perm.load(Ordering::SeqCst), 1);
    assert!(matches!(
        perm_res,
        Err(ReplyError::Storage(StorageError::Backend {
            retryable: false,
            ..
        }))
    ));
    drop(handle_perm);
    worker_perm.join().expect("join");
}

/// Review round 2, Defect 1 (SRV-011, ARCH-091):
/// Per-key FIFO ordering prevents a retried write s1 from overwriting a newer write s2,
/// and prevents a load issued after a failed save from reading stale pre-save state,
/// while requests for other keys keep flowing immediately.
#[test]
fn storage_task_per_key_fifo_prevents_stale_overwrite_and_stale_read() {
    struct CharSaveFaultStorage {
        inner: SqliteStorage,
        target_char: Mutex<Option<CharId>>,
        fail_save_remaining: AtomicU32,
    }

    impl Storage for CharSaveFaultStorage {
        fn create_account(
            &self,
            name: &str,
            password_hash: &EncodedPasswordHash,
        ) -> Result<Account, StorageError> {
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
        fn get_account_password_hash(
            &self,
            id: AccountId,
        ) -> Result<Option<EncodedPasswordHash>, StorageError> {
            self.inner.get_account_password_hash(id)
        }
        fn set_password_hash(
            &self,
            id: AccountId,
            new_hash: &EncodedPasswordHash,
        ) -> Result<(), StorageError> {
            self.inner.set_password_hash(id, new_hash)
        }
        fn compare_and_set_password_hash(
            &self,
            id: AccountId,
            old_hash: &EncodedPasswordHash,
            new_hash: &EncodedPasswordHash,
        ) -> Result<bool, StorageError> {
            self.inner.compare_and_set_password_hash(id, old_hash, new_hash)
        }
        fn ban_account(
            &self,
            id: AccountId,
            until: Option<i64>,
            reason: Option<&str>,
        ) -> Result<(), StorageError> {
            self.inner.ban_account(id, until, reason)
        }
        fn unban_account(&self, id: AccountId) -> Result<(), StorageError> {
            self.inner.unban_account(id)
        }
        fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<(), StorageError> {
            self.inner.set_gm_level(id, level)
        }
        fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
            self.inner.list_accounts()
        }
        fn record_last_login(&self, id: AccountId, ip: std::net::IpAddr) -> Result<i64, StorageError> {
            self.inner.record_last_login(id, ip)
        }
        fn create_character(&self, character: &NewCharacter) -> Result<Character, StorageError> {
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
        fn get_character_by_name(
            &self,
            world: WorldId,
            name: &str,
        ) -> Result<Option<Character>, StorageError> {
            self.inner.get_character_by_name(world, name)
        }

        fn name_available(&self, world: WorldId, name: &str, now: i64) -> Result<bool, StorageError> {
            self.inner.name_available(world, name, now)
        }
        fn delete_character(&self, id: CharId) -> Result<DeleteCharacterOutcome, StorageError> {
            self.inner.delete_character(id)
        }
        fn restore_character(&self, id: CharId, target_slot: Option<u8>) -> Result<Character, StorageError> {
            self.inner.restore_character(id, target_slot)
        }
        fn purge_expired(&self, limit: u32) -> Result<PurgeReport, StorageError> {
            self.inner.purge_expired(limit)
        }
        fn rename_character(&self, id: CharId, new_name: &str) -> Result<Character, StorageError> {
            self.inner.rename_character(id, new_name)
        }
        fn move_character(
            &self,
            id: CharId,
            zone: ZoneId,
            position: [f32; 3],
            heading: f32,
        ) -> Result<(), StorageError> {
            self.inner.move_character(id, zone, position, heading)
        }
        fn save_character_state(&self, id: CharId, state: &CharacterState) -> Result<(), StorageError> {
            let is_target = self.target_char.lock().expect("lock").is_some_and(|t| t == id);
            if is_target && self.fail_save_remaining.load(Ordering::SeqCst) > 0 {
                self.fail_save_remaining.fetch_sub(1, Ordering::SeqCst);
                return Err(StorageError::retryable("simulated SQLITE_BUSY on save"));
            }
            self.inner.save_character_state(id, state)
        }
        fn kv_get(&self, key: &str) -> Result<Option<String>, StorageError> {
            self.inner.kv_get(key)
        }
        fn kv_set(&self, key: &str, value: &str) -> Result<(), StorageError> {
            self.inner.kv_set(key, value)
        }
        fn kv_delete(&self, key: &str) -> Result<bool, StorageError> {
            self.inner.kv_delete(key)
        }
    }

    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let acc = sqlite
        .create_account("OrderUser", &fast_hash("password123"))
        .expect("acc");
    let char_a = sqlite
        .create_character(&sample_character(acc.id, 1, 0, "CharA"))
        .expect("char_a");
    let char_b = sqlite
        .create_character(&sample_character(acc.id, 1, 1, "CharB"))
        .expect("char_b");

    let backend = CharSaveFaultStorage {
        inner: sqlite,
        target_char: Mutex::new(Some(char_a.id)),
        fail_save_remaining: AtomicU32::new(1),
    };

    let (handle, worker) = spawn_storage_task(
        backend,
        StorageTaskConfig {
            queue_capacity: 32,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 3,
            initial_retry_backoff: Duration::from_millis(120),
            max_retry_backoff: Duration::from_millis(240),
        },
    )
    .expect("spawn");

    let s1 = CharacterState {
        level: 10,
        money: 1_000,
        ..CharacterState::default()
    };
    let s2 = CharacterState {
        level: 20,
        money: 2_000,
        ..CharacterState::default()
    };
    let sb = CharacterState {
        level: 30,
        money: 3_000,
        ..CharacterState::default()
    };

    // 1. s1 fails with BUSY and enters delayed retry; s2 and load(A) wait behind s1 in A's FIFO.
    let r_s1 = handle.save_character_state(char_a.id, s1).expect("enqueue s1");
    let r_s2 = handle
        .save_character_state(char_a.id, s2.clone())
        .expect("enqueue s2");
    let r_load_a = handle.load_character(char_a.id).expect("enqueue load A");

    // 2. Requests for another character (char_b) keep flowing immediately without waiting 120 ms!
    let other_start = Instant::now();
    handle
        .save_character_state(char_b.id, sb.clone())
        .expect("enqueue sb")
        .recv_blocking()
        .expect("save B");
    let loaded_b = handle
        .load_character(char_b.id)
        .expect("enqueue load B")
        .recv_blocking()
        .expect("load B")
        .expect("B exists");
    assert_eq!(loaded_b.state, sb);
    assert!(
        other_start.elapsed() < Duration::from_millis(60),
        "other character was blocked by char_a retry: {:?}",
        other_start.elapsed()
    );

    // 3. s1 retries and succeeds, then s2 runs and overwrites s1, then load(A) sees s2!
    r_s1.recv_blocking().expect("s1 retry ok");
    r_s2.recv_blocking().expect("s2 ok");
    let loaded_a = r_load_a.recv_blocking().expect("load A ok").expect("A exists");
    assert_eq!(loaded_a.state, s2);

    // Final DB state is s2 (s1 did NOT overwrite s2!).
    let final_a = handle
        .load_character(char_a.id)
        .expect("enqueue final load")
        .recv_blocking()
        .expect("final load")
        .expect("exists");
    assert_eq!(final_a.state, s2);

    drop(handle);
    worker.join().expect("join");

    // 4. Separate logout-save -> load sequence: load issued right after a failed save waits for
    //    the retry and returns the newly saved state (never stale state).
    let clock2 = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite2 = SqliteStorage::open_in_memory(StorageConfig::default(), clock2).expect("open");
    let acc2 = sqlite2
        .create_account("LogoutUser", &fast_hash("password123"))
        .expect("acc");
    let c = sqlite2
        .create_character(&sample_character(acc2.id, 1, 0, "LogoutHero"))
        .expect("c");
    let backend2 = CharSaveFaultStorage {
        inner: sqlite2,
        target_char: Mutex::new(Some(c.id)),
        fail_save_remaining: AtomicU32::new(1),
    };
    let (h2, w2) = spawn_storage_task(
        backend2,
        StorageTaskConfig {
            queue_capacity: 16,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 3,
            initial_retry_backoff: Duration::from_millis(40),
            max_retry_backoff: Duration::from_millis(80),
        },
    )
    .expect("spawn");

    let logout_state = CharacterState {
        zone: 404,
        level: 55,
        money: 99_999,
        ..CharacterState::default()
    };
    let r_logout = h2
        .save_character_state(c.id, logout_state.clone())
        .expect("enqueue logout save");
    let r_reload = h2.load_character(c.id).expect("enqueue reload");

    r_logout.recv_blocking().expect("logout save retried ok");
    let reloaded = r_reload.recv_blocking().expect("reload ok").expect("exists");
    assert_eq!(reloaded.state, logout_state);

    drop(h2);
    w2.join().expect("join");
}

/// Review round 2, Defect 3:
/// Retry list + per-key waiters are capped by `max_pending_retries` (default 256).
/// When full, new write requests receive `EnqueueError::QueueFull` at enqueue time while
/// requests already retrying keep their place and complete.
#[test]
fn storage_task_retry_cap_applies_backpressure_and_preserves_retrying_writes() {
    assert_eq!(
        StorageTaskConfig::default().max_pending_retries,
        DEFAULT_MAX_PENDING_RETRIES
    );
    assert_eq!(DEFAULT_MAX_PENDING_RETRIES, 256);

    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    // Fail the first 2 writes (k1#1 and k2#1); k1#2 parks behind k1#1 so total backlog reaches 3.
    let (faulty, _) = FaultyStorage::new(sqlite, 2, true);

    let (handle, worker) = spawn_storage_task(
        faulty,
        StorageTaskConfig {
            queue_capacity: 32,
            max_pending_retries: 3,
            max_write_retries: 2,
            initial_retry_backoff: Duration::from_millis(120),
            max_retry_backoff: Duration::from_millis(240),
        },
    )
    .expect("spawn");

    let r_k1_a = handle.kv_set("k1", "v1a").expect("k1#1");
    let r_k1_b = handle.kv_set("k1", "v1b").expect("k1#2");
    let r_k2 = handle.kv_set("k2", "v2").expect("k2");

    let deadline = Instant::now() + Duration::from_millis(100);
    while handle.pending_retries_len() < 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(handle.pending_retries_len(), 3);

    // At cap: new write is immediately refused with QueueFull at enqueue time.
    assert_eq!(
        handle.kv_set("k3", "rejected").expect_err("must be full"),
        EnqueueError::QueueFull
    );

    // Already-retrying writes (and k1's waiter) keep their place and complete in order.
    r_k1_a.recv_blocking().expect("k1#1 ok");
    r_k1_b.recv_blocking().expect("k1#2 ok");
    r_k2.recv_blocking().expect("k2 ok");
    assert_eq!(
        handle.kv_get("k1").expect("get k1").recv_blocking().expect("ok"),
        Some("v1b".to_owned())
    );
    assert_eq!(handle.pending_retries_len(), 0);

    // Backpressure cleared: new writes succeed again.
    handle
        .kv_set("k3", "accepted")
        .expect("k3 ok")
        .recv_blocking()
        .expect("stored");

    drop(handle);
    worker.join().expect("join");
}

/// Review round 2, Defect 4:
/// Due retries are interleaved with waiting new requests (at most one due retry per incoming
/// request) so a burst of due retries cannot starve new requests.
#[test]
fn storage_task_interleaves_due_retries_with_new_requests() {
    struct InterleaveStorage {
        inner: SqliteStorage,
        failed_once: Mutex<std::collections::HashSet<String>>,
        events: Arc<Mutex<Vec<String>>>,
        retry_work_delay: Duration,
    }

    impl Storage for InterleaveStorage {
        fn create_account(
            &self,
            name: &str,
            password_hash: &EncodedPasswordHash,
        ) -> Result<Account, StorageError> {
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
        fn get_account_password_hash(
            &self,
            id: AccountId,
        ) -> Result<Option<EncodedPasswordHash>, StorageError> {
            self.inner.get_account_password_hash(id)
        }
        fn set_password_hash(
            &self,
            id: AccountId,
            new_hash: &EncodedPasswordHash,
        ) -> Result<(), StorageError> {
            self.inner.set_password_hash(id, new_hash)
        }
        fn compare_and_set_password_hash(
            &self,
            id: AccountId,
            old_hash: &EncodedPasswordHash,
            new_hash: &EncodedPasswordHash,
        ) -> Result<bool, StorageError> {
            self.inner.compare_and_set_password_hash(id, old_hash, new_hash)
        }
        fn ban_account(
            &self,
            id: AccountId,
            until: Option<i64>,
            reason: Option<&str>,
        ) -> Result<(), StorageError> {
            self.inner.ban_account(id, until, reason)
        }
        fn unban_account(&self, id: AccountId) -> Result<(), StorageError> {
            self.inner.unban_account(id)
        }
        fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<(), StorageError> {
            self.inner.set_gm_level(id, level)
        }
        fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
            self.inner.list_accounts()
        }
        fn record_last_login(&self, id: AccountId, ip: std::net::IpAddr) -> Result<i64, StorageError> {
            self.inner.record_last_login(id, ip)
        }
        fn create_character(&self, character: &NewCharacter) -> Result<Character, StorageError> {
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
        fn get_character_by_name(
            &self,
            world: WorldId,
            name: &str,
        ) -> Result<Option<Character>, StorageError> {
            self.inner.get_character_by_name(world, name)
        }

        fn name_available(&self, world: WorldId, name: &str, now: i64) -> Result<bool, StorageError> {
            self.inner.name_available(world, name, now)
        }
        fn delete_character(&self, id: CharId) -> Result<DeleteCharacterOutcome, StorageError> {
            self.inner.delete_character(id)
        }
        fn restore_character(&self, id: CharId, target_slot: Option<u8>) -> Result<Character, StorageError> {
            self.inner.restore_character(id, target_slot)
        }
        fn purge_expired(&self, limit: u32) -> Result<PurgeReport, StorageError> {
            self.inner.purge_expired(limit)
        }
        fn rename_character(&self, id: CharId, new_name: &str) -> Result<Character, StorageError> {
            self.inner.rename_character(id, new_name)
        }
        fn move_character(
            &self,
            id: CharId,
            zone: ZoneId,
            position: [f32; 3],
            heading: f32,
        ) -> Result<(), StorageError> {
            self.inner.move_character(id, zone, position, heading)
        }
        fn save_character_state(&self, id: CharId, state: &CharacterState) -> Result<(), StorageError> {
            self.inner.save_character_state(id, state)
        }
        fn kv_get(&self, key: &str) -> Result<Option<String>, StorageError> {
            self.events.lock().expect("events").push(format!("new:{key}"));
            self.inner.kv_get(key)
        }
        fn kv_set(&self, key: &str, value: &str) -> Result<(), StorageError> {
            let mut set = self.failed_once.lock().expect("set");
            if key.starts_with("r") && set.insert(key.to_owned()) {
                return Err(StorageError::retryable("busy once"));
            }
            drop(set);
            if key.starts_with("r") {
                std::thread::sleep(self.retry_work_delay);
                self.events.lock().expect("events").push(format!("retry:{key}"));
            }
            self.inner.kv_set(key, value)
        }
        fn kv_delete(&self, key: &str) -> Result<bool, StorageError> {
            self.inner.kv_delete(key)
        }
    }

    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let events = Arc::new(Mutex::new(Vec::new()));
    let storage = InterleaveStorage {
        inner: sqlite,
        failed_once: Mutex::new(std::collections::HashSet::new()),
        events: events.clone(),
        retry_work_delay: Duration::from_millis(20),
    };

    let (handle, worker) = spawn_storage_task(
        storage,
        StorageTaskConfig {
            queue_capacity: 32,
            max_pending_retries: 32,
            max_write_retries: 2,
            initial_retry_backoff: Duration::from_millis(40),
            max_retry_backoff: Duration::from_millis(80),
        },
    )
    .expect("spawn");

    let mut retry_replies = Vec::new();
    for i in 0..6 {
        retry_replies.push(handle.kv_set(format!("r{i}"), "v").expect("enqueue retry"));
    }

    std::thread::sleep(Duration::from_millis(48));
    let fresh_reply = handle.kv_get("fresh").expect("enqueue fresh");
    let _ = fresh_reply.recv_blocking().expect("fresh ok");

    for r in retry_replies {
        r.recv_blocking().expect("retry ok");
    }
    drop(handle);
    worker.join().expect("join");

    let recorded = events.lock().expect("events").clone();
    let fresh_idx = recorded
        .iter()
        .position(|e| e == "new:fresh")
        .expect("fresh event recorded");
    assert!(
        fresh_idx < 5,
        "new request starved behind due retries; order = {recorded:?}"
    );
}

/// Review round 2, Defect 5 (real SQLITE_BUSY contention):
/// A real SQLITE_BUSY error on a file-backed database is retried and succeeds once the competing
/// lock is released.
#[test]
fn sqlite_busy_contention_is_retried_and_succeeds() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("busy.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));

    let sqlite = SqliteStorage::open(
        &db_path,
        StorageConfig {
            busy_timeout: Duration::from_millis(15),
            ..StorageConfig::default()
        },
        clock,
    )
    .expect("open");

    let (handle, worker) = spawn_storage_task(
        sqlite,
        StorageTaskConfig {
            queue_capacity: 16,
            max_pending_retries: 16,
            max_write_retries: 8,
            initial_retry_backoff: Duration::from_millis(20),
            max_retry_backoff: Duration::from_millis(40),
        },
    )
    .expect("spawn");

    let locker_path = db_path.clone();
    let lock_acquired = Arc::new(AtomicBool::new(false));
    let lock_acquired_bg = lock_acquired.clone();
    let locker = std::thread::spawn(move || {
        let conn = Connection::open(&locker_path).expect("locker open");
        conn.execute_batch("BEGIN EXCLUSIVE;").expect("begin exclusive");
        lock_acquired_bg.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(70));
        conn.execute_batch("COMMIT;").expect("commit");
    });

    while !lock_acquired.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(2));
    }

    handle
        .kv_set("contended", "saved_after_busy")
        .expect("enqueue")
        .recv_blocking()
        .expect("write succeeds after SQLITE_BUSY retry");

    locker.join().expect("locker join");
    assert_eq!(
        handle
            .kv_get("contended")
            .expect("enqueue")
            .recv_blocking()
            .expect("read"),
        Some("saved_after_busy".to_owned())
    );

    drop(handle);
    worker.join().expect("join");
}

/// SRV-011, ARCH-091: `ListCharacters { account_id }` waits behind pending character retries
/// belonging to that account (including per-key waiters s2 behind s1, multiple retrying characters,
/// and exhausted retries), while `ListCharacters` for other accounts flows immediately.
#[test]
fn list_characters_waits_behind_pending_character_retry_for_same_account() {
    struct PerCharSaveFaultStorage {
        inner: SqliteStorage,
        fail_counts: Mutex<std::collections::HashMap<CharId, u32>>,
    }

    impl Storage for PerCharSaveFaultStorage {
        fn create_account(
            &self,
            name: &str,
            password_hash: &EncodedPasswordHash,
        ) -> Result<Account, StorageError> {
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
        fn get_account_password_hash(
            &self,
            id: AccountId,
        ) -> Result<Option<EncodedPasswordHash>, StorageError> {
            self.inner.get_account_password_hash(id)
        }
        fn set_password_hash(
            &self,
            id: AccountId,
            new_hash: &EncodedPasswordHash,
        ) -> Result<(), StorageError> {
            self.inner.set_password_hash(id, new_hash)
        }
        fn compare_and_set_password_hash(
            &self,
            id: AccountId,
            old_hash: &EncodedPasswordHash,
            new_hash: &EncodedPasswordHash,
        ) -> Result<bool, StorageError> {
            self.inner.compare_and_set_password_hash(id, old_hash, new_hash)
        }
        fn ban_account(
            &self,
            id: AccountId,
            until: Option<i64>,
            reason: Option<&str>,
        ) -> Result<(), StorageError> {
            self.inner.ban_account(id, until, reason)
        }
        fn unban_account(&self, id: AccountId) -> Result<(), StorageError> {
            self.inner.unban_account(id)
        }
        fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<(), StorageError> {
            self.inner.set_gm_level(id, level)
        }
        fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
            self.inner.list_accounts()
        }
        fn record_last_login(&self, id: AccountId, ip: std::net::IpAddr) -> Result<i64, StorageError> {
            self.inner.record_last_login(id, ip)
        }
        fn create_character(&self, character: &NewCharacter) -> Result<Character, StorageError> {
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
        fn get_character_by_name(
            &self,
            world: WorldId,
            name: &str,
        ) -> Result<Option<Character>, StorageError> {
            self.inner.get_character_by_name(world, name)
        }

        fn name_available(&self, world: WorldId, name: &str, now: i64) -> Result<bool, StorageError> {
            self.inner.name_available(world, name, now)
        }
        fn delete_character(&self, id: CharId) -> Result<DeleteCharacterOutcome, StorageError> {
            self.inner.delete_character(id)
        }
        fn restore_character(&self, id: CharId, target_slot: Option<u8>) -> Result<Character, StorageError> {
            self.inner.restore_character(id, target_slot)
        }
        fn purge_expired(&self, limit: u32) -> Result<PurgeReport, StorageError> {
            self.inner.purge_expired(limit)
        }
        fn rename_character(&self, id: CharId, new_name: &str) -> Result<Character, StorageError> {
            self.inner.rename_character(id, new_name)
        }
        fn move_character(
            &self,
            id: CharId,
            zone: ZoneId,
            position: [f32; 3],
            heading: f32,
        ) -> Result<(), StorageError> {
            self.inner.move_character(id, zone, position, heading)
        }
        fn save_character_state(&self, id: CharId, state: &CharacterState) -> Result<(), StorageError> {
            let mut map = self.fail_counts.lock().expect("lock");
            if let Some(rem) = map.get_mut(&id)
                && *rem > 0
            {
                *rem -= 1;
                return Err(StorageError::retryable("simulated SQLITE_BUSY on save"));
            }
            drop(map);
            self.inner.save_character_state(id, state)
        }
        fn kv_get(&self, key: &str) -> Result<Option<String>, StorageError> {
            self.inner.kv_get(key)
        }
        fn kv_set(&self, key: &str, value: &str) -> Result<(), StorageError> {
            self.inner.kv_set(key, value)
        }
        fn kv_delete(&self, key: &str) -> Result<bool, StorageError> {
            self.inner.kv_delete(key)
        }
    }

    // 1. s1/s2 shape: s1 fails with BUSY, s2 queues behind s1, ListCharacters(acc_a) waits behind
    //    BOTH s1 and s2 and observes s2; meanwhile ListCharacters(acc_b) returns immediately!
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let acc_a = sqlite
        .create_account("ListOrderA", &fast_hash("password123"))
        .expect("acc_a");
    let acc_b = sqlite
        .create_account("ListOrderB", &fast_hash("password123"))
        .expect("acc_b");
    let char_a1 = sqlite
        .create_character(&sample_character(acc_a.id, 1, 0, "HeroA1"))
        .expect("char_a1");
    let char_a2 = sqlite
        .create_character(&sample_character(acc_a.id, 1, 1, "HeroA2"))
        .expect("char_a2");
    let _char_b = sqlite
        .create_character(&sample_character(acc_b.id, 1, 0, "HeroB"))
        .expect("char_b");

    let mut fails = std::collections::HashMap::new();
    fails.insert(char_a1.id, 1);
    let backend = PerCharSaveFaultStorage {
        inner: sqlite,
        fail_counts: Mutex::new(fails),
    };

    let (handle, worker) = spawn_storage_task(
        backend,
        StorageTaskConfig {
            queue_capacity: 32,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 3,
            initial_retry_backoff: Duration::from_millis(120),
            max_retry_backoff: Duration::from_millis(240),
        },
    )
    .expect("spawn");

    let s1 = CharacterState {
        zone: 201,
        level: 10,
        ..CharacterState::default()
    };
    let s2 = CharacterState {
        zone: 202,
        level: 20,
        ..CharacterState::default()
    };

    let r_s1 = handle.save_character_state(char_a1.id, s1).expect("enqueue s1");
    let r_s2 = handle.save_character_state(char_a1.id, s2).expect("enqueue s2");
    let r_list_a = handle.list_characters(acc_a.id, 1).expect("enqueue list A");

    // Unrelated account B's ListCharacters completes immediately without waiting 120 ms.
    let other_start = Instant::now();
    let list_b = handle
        .list_characters(acc_b.id, 1)
        .expect("enqueue list B")
        .recv_blocking()
        .expect("list B ok");
    assert_eq!(list_b.len(), 1);
    assert_eq!(list_b[0].name, "HeroB");
    assert!(
        other_start.elapsed() < Duration::from_millis(60),
        "other account ListCharacters was blocked by acc_a retry: {:?}",
        other_start.elapsed()
    );

    r_s1.recv_blocking().expect("s1 retried ok");
    r_s2.recv_blocking().expect("s2 ok");
    let list_a = r_list_a.recv_blocking().expect("list A ok");
    assert_eq!(list_a.len(), 2);
    assert_eq!(list_a[0].id, char_a1.id);
    assert_eq!(list_a[0].level, 20);
    assert_eq!(list_a[0].zone, 202);
    assert_eq!(list_a[1].id, char_a2.id);

    drop(handle);
    worker.join().expect("join");

    // 2. Multiple characters of the same account retrying simultaneously: ListCharacters waits
    //    until ALL of that account's retrying characters finish, then returns all updated summaries.
    let clock2 = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite2 = SqliteStorage::open_in_memory(StorageConfig::default(), clock2).expect("open");
    let acc2 = sqlite2
        .create_account("MultiCharAcc", &fast_hash("password123"))
        .expect("acc2");
    let c1 = sqlite2
        .create_character(&sample_character(acc2.id, 1, 0, "MultiOne"))
        .expect("c1");
    let c2 = sqlite2
        .create_character(&sample_character(acc2.id, 1, 1, "MultiTwo"))
        .expect("c2");

    let mut fails2 = std::collections::HashMap::new();
    fails2.insert(c1.id, 1);
    fails2.insert(c2.id, 2);
    let backend2 = PerCharSaveFaultStorage {
        inner: sqlite2,
        fail_counts: Mutex::new(fails2),
    };
    let (h2, w2) = spawn_storage_task(
        backend2,
        StorageTaskConfig {
            queue_capacity: 32,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 3,
            initial_retry_backoff: Duration::from_millis(25),
            max_retry_backoff: Duration::from_millis(60),
        },
    )
    .expect("spawn");

    let r1 = h2
        .save_character_state(
            c1.id,
            CharacterState {
                zone: 301,
                level: 31,
                ..CharacterState::default()
            },
        )
        .expect("enqueue c1");
    let r2 = h2
        .save_character_state(
            c2.id,
            CharacterState {
                zone: 302,
                level: 42,
                ..CharacterState::default()
            },
        )
        .expect("enqueue c2");
    let r_list2 = h2.list_characters(acc2.id, 1).expect("enqueue list2");

    r1.recv_blocking().expect("c1 ok");
    r2.recv_blocking().expect("c2 ok");
    let list2 = r_list2.recv_blocking().expect("list2 ok");
    assert_eq!(list2.len(), 2);
    assert_eq!(list2[0].level, 31);
    assert_eq!(list2[0].zone, 301);
    assert_eq!(list2[1].level, 42);
    assert_eq!(list2[1].zone, 302);

    drop(h2);
    w2.join().expect("join");

    // 3. Exhausted character retry still releases waiting ListCharacters cleanly (never hangs).
    let clock3 = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite3 = SqliteStorage::open_in_memory(StorageConfig::default(), clock3).expect("open");
    let acc3 = sqlite3
        .create_account("ExhaustAcc", &fast_hash("password123"))
        .expect("acc3");
    let c3 = sqlite3
        .create_character(&sample_character(acc3.id, 1, 0, "ExhaustHero"))
        .expect("c3");

    let mut fails3 = std::collections::HashMap::new();
    fails3.insert(c3.id, 10);
    let backend3 = PerCharSaveFaultStorage {
        inner: sqlite3,
        fail_counts: Mutex::new(fails3),
    };
    let (h3, w3) = spawn_storage_task(
        backend3,
        StorageTaskConfig {
            queue_capacity: 16,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 1,
            initial_retry_backoff: Duration::from_millis(10),
            max_retry_backoff: Duration::from_millis(20),
        },
    )
    .expect("spawn");

    let r_fail = h3
        .save_character_state(
            c3.id,
            CharacterState {
                level: 99,
                ..CharacterState::default()
            },
        )
        .expect("enqueue fail");
    let r_list3 = h3.list_characters(acc3.id, 1).expect("enqueue list3");

    assert!(r_fail.recv_blocking().is_err());
    let list3 = r_list3
        .recv_blocking()
        .expect("list3 still completes after exhausted retry");
    assert_eq!(list3.len(), 1);
    assert_eq!(list3[0].level, 1);

    drop(h3);
    w3.join().expect("join");
}

/// T-ARCH-07: the DelayedStorage hook slows every write by its delay while reads stay fast.
/// (Split out of `storage_tests::edge_cases_sealed_hook_fire_and_forget_and_bounds`.)
#[test]
fn delayed_storage_slows_writes_while_reads_stay_fast() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let delayed = storage.with_write_delay(Duration::from_millis(50));
    let write_start = Instant::now();
    delayed.kv_set("delay_test", "1").expect("delayed write");
    assert!(write_start.elapsed() >= Duration::from_millis(45));
    let read_start = Instant::now();
    assert_eq!(
        delayed.kv_get("delay_test").expect("fast read"),
        Some("1".to_owned())
    );
    assert!(read_start.elapsed() < Duration::from_millis(30));
}

/// T-WAR-13: a war commit's reply stays empty while its write is still running, and arrives once
/// the write is done. (Split out of `storage_tests::t_war_13_war_commit_ack_retention_and_world_isolation`.)
#[tokio::test]
async fn t_war_13_war_commit_is_not_acknowledged_before_its_write() {
    use cs_storage::{WarCommit, WarCount, WarInstance, WarPhase};

    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let delay = WriteDelayHandle::new(Duration::from_millis(40));
    let (storage, worker) = spawn_storage_task(
        DelayedStorage::with_handle(db, delay.clone()),
        StorageTaskConfig::default(),
    )
    .expect("spawn");
    let instance = WarInstance {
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
        tallies: Default::default(),
        progress: Default::default(),
    };
    let commit = WarCommit {
        world: 1,
        instance: instance.clone(),
        result: None,
        results_kept: 1,
        payout: None,
    };
    let mut pending = storage.commit_war(commit).expect("enqueue");
    assert!(pending.try_recv().expect("no error yet").is_none());
    pending.await.expect("commit");
    assert_eq!(
        storage
            .stored_wars(1)
            .expect("enqueue")
            .await
            .expect("read")
            .instances,
        [instance]
    );
    delay.set_delay(Duration::ZERO);
    drop(storage);
    worker.join().expect("join");
}
