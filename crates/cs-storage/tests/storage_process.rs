#![allow(clippy::expect_used, clippy::panic)]
//! Storage tests that run in a child process of this test binary: two that end the child
//! mid-write to check recovery after a crash, and one that captures log lines in a process of its
//! own (see `support/test_process.rs`). They start processes, so this target is not a TST-007
//! unit target; the in-process storage tests are in `storage_tests`.

use std::{
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};

use cs_storage::{
    CharacterState, DEFAULT_MAX_PENDING_RETRIES, ManualClock, SECS_PER_DAY, SqliteStorage, Storage,
    StorageConfig, StorageTaskConfig, spawn_storage_task,
};
use rusqlite::Connection;
use tempfile::tempdir;
use tracing_subscriber::fmt::MakeWriter;

#[path = "support/test_process.rs"]
mod test_process;

#[path = "support/storage_common.rs"]
#[allow(dead_code)]
mod common;
use common::{FaultyStorage, fast_hash, item_slot, sample_character};

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

struct LogBufferWriter(Arc<Mutex<Vec<u8>>>);

impl Write for LogBufferWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut guard) = self.0.lock() {
            guard.extend_from_slice(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = LogBufferWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LogBufferWriter(self.0.clone())
    }
}

/// ARCH-123: storage operations and retry logs never leak passwords or hashes.
#[test]
fn logs_never_contain_passwords_or_hashes() {
    // The storage task writes its lines on its own thread, so the capture is the process's global default, in a
    // process that runs this test alone (test_process).
    if !test_process::alone(concat!(
        module_path!(),
        "::logs_never_contain_passwords_or_hashes"
    )) {
        return;
    }
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(buffer.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("the only global subscriber in this process");

    let secret_pw = "UltraSecretPassword_ARCH123_Sentinel!";
    let secret_pw2 = "SecondUltraSecret_ARCH123_Sentinel!";
    let hash1 = fast_hash(secret_pw);
    let hash2 = fast_hash(secret_pw2);

    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let (flaky, _) = FaultyStorage::new(sqlite, 1, true);
    let (handle, worker) = spawn_storage_task(
        flaky,
        StorageTaskConfig {
            queue_capacity: 8,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 2,
            initial_retry_backoff: Duration::from_millis(1),
            max_retry_backoff: Duration::from_millis(5),
        },
    )
    .expect("spawn");

    let acc = handle
        .create_account("LogAuditUser", hash1.clone())
        .expect("enqueue")
        .recv_blocking()
        .expect("create");
    // The lookup a login makes writes no line of its own; it finds the account and its hash.
    let found = handle
        .get_account_with_hash_by_name("LogAuditUser")
        .expect("enqueue")
        .recv_blocking()
        .expect("lookup")
        .expect("the account exists");
    assert_eq!((found.account.id, &found.password_hash), (acc.id, &hash1));
    let swapped = handle
        .compare_and_set_password_hash(acc.id, hash1, hash2.clone())
        .expect("enqueue")
        .recv_blocking()
        .expect("cas");
    assert!(swapped, "the stored hash was the old one");
    handle
        .set_password_hash(acc.id, hash2)
        .expect("enqueue")
        .recv_blocking()
        .expect("set_password_hash");
    drop(handle);
    worker.join().expect("join");

    let logs = String::from_utf8(buffer.0.lock().expect("lock").clone()).expect("utf8");
    // The lines a leak would sit in were written and captured: the account's creation (after one retry),
    // and both password-hash changes.
    for expected in [
        "storage write failed; scheduling delayed retry",
        "storage write succeeded after retry",
        "created account",
        "compare-and-set upgraded password hash",
        "updated account password hash",
    ] {
        assert!(
            logs.contains(expected),
            "{expected:?} missing from the logs: {logs}"
        );
    }
    assert!(!logs.contains(secret_pw), "password leaked into logs: {logs}");
    assert!(
        !logs.contains(secret_pw2),
        "new password leaked into logs: {logs}"
    );
    assert!(
        !logs.contains("$argon2id$"),
        "password hash leaked into logs: {logs}"
    );
}

#[test]
fn t_isv_02_serials_and_inventory_survive_restarts_and_crash() {
    use std::collections::BTreeSet;

    const WORLD: u16 = u16::MAX;
    const CHILD_PATH: &str = "CS_TEST_INVENTORY_CRASH_DB";
    if let Some(path) = std::env::var_os(CHILD_PATH) {
        let storage = SqliteStorage::open_default(path).unwrap();
        let lost = storage.reserve_item_serials(WORLD).unwrap();
        std::fs::write(
            std::path::PathBuf::from(std::env::var_os(CHILD_PATH).unwrap()).with_extension("lost"),
            format!("{} {}", lost.start, lost.end),
        )
        .unwrap();
        // Leave the database open to exercise WAL recovery after reserving and before saving.
        std::process::exit(97);
    }

    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("serial.sqlite");
    let mut seen = BTreeSet::new();
    let mut expected = CharacterState::default();
    let mut character_id = None;
    for (stage, count) in [3072_u64, 4000, 2928].into_iter().enumerate() {
        let storage = SqliteStorage::open_default(&file).unwrap();
        let id = if let Some(id) = character_id {
            assert_eq!(storage.load_character(id).unwrap().unwrap().state, expected);
            id
        } else {
            let account = storage
                .create_account("inventor", &fast_hash("a-password"))
                .unwrap();
            let character = storage
                .create_character(&sample_character(account.id, WORLD, 0, "Inventor"))
                .unwrap();
            expected = character.state;
            character_id = Some(character.id);
            character.id
        };
        let mut remaining = count;
        while remaining > 0 {
            let block = storage.reserve_item_serials(WORLD).unwrap();
            for batch in block
                .take(usize::try_from(remaining).unwrap())
                .collect::<Vec<_>>()
                .chunks(1024)
            {
                let slots: Vec<_> = batch
                    .iter()
                    .enumerate()
                    .map(|(index, &num)| {
                        let serial = (u64::from(WORLD) << 48) | num;
                        assert!(seen.insert(serial));
                        item_slot(serial, index as u16)
                    })
                    .collect();
                remaining -= slots.len() as u64;
                expected.inventory = slots.into();
                storage.save_character_state(id, &expected).unwrap();
            }
        }
        drop(storage);
        if stage == 1 {
            let crash = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "t_isv_02_serials_and_inventory_survive_restarts_and_crash",
                ])
                .env(CHILD_PATH, &file)
                .status()
                .unwrap();
            assert_eq!(crash.code(), Some(97));
        }
    }
    assert_eq!(seen.len(), 10_000);
    let lost = std::fs::read_to_string(file.with_extension("lost")).unwrap();
    let (start, end) = lost.split_once(' ').unwrap();
    let lost = start.parse::<u64>().unwrap()..end.parse::<u64>().unwrap();
    assert!(
        seen.iter()
            .all(|serial| !lost.contains(&(serial & ((1 << 48) - 1))))
    );
    let storage = SqliteStorage::open_default(&file).unwrap();
    assert_eq!(
        storage
            .load_character(character_id.unwrap())
            .unwrap()
            .unwrap()
            .state,
        expected
    );
}

#[test]
fn t_ixs_03_04_fortune_draw_commit_and_utc_days() {
    use cs_storage::world::{WorldRequest as Request, WorldResponse as Response};

    const CHILD_PATH: &str = "CS_TEST_FORTUNE_CRASH_DB";
    const TICK: i64 = 40_000 * SECS_PER_DAY - 1;
    if let Some(path) = std::env::var_os(CHILD_PATH) {
        let db = SqliteStorage::open_default(path).unwrap();
        let character = db.get_character_by_name(1, "Drawing").unwrap().unwrap().id;
        let (storage, _worker) = cs_storage::spawn_storage_task(db, Default::default()).unwrap();
        assert!(matches!(
            storage
                .world_request(Request::RecordFortune {
                    character,
                    time: TICK,
                    fortune: 3,
                    limit: 1,
                })
                .unwrap()
                .recv_blocking(),
            Ok(Response::FortuneCount(1))
        ));
        // Exit after the worker acknowledges the write, with the WAL still open.
        std::process::exit(98);
    }

    let dir = tempdir().unwrap();
    let path = dir.path().join("fortunes.sqlite");
    let db = SqliteStorage::open_default(&path).unwrap();
    let account = db.create_account("Fortune", &fast_hash("password123")).unwrap();
    let character = db
        .create_character(&sample_character(account.id, 1, 0, "Drawing"))
        .unwrap()
        .id;
    let time = TICK;
    let draw = |time, fortune, limit| Request::RecordFortune {
        character,
        time,
        fortune,
        limit,
    };
    drop(db);
    let crashed = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "t_ixs_03_04_fortune_draw_commit_and_utc_days"])
        .env(CHILD_PATH, &path)
        .status()
        .unwrap();
    assert_eq!(crashed.code(), Some(98));

    let db = SqliteStorage::open_default(&path).unwrap();
    assert!(matches!(
        db.world_request(&draw(time, 4, 1)),
        Ok(Response::FortuneLimit)
    ));
    let conn = Connection::open(&path).unwrap();
    let record = conn
        .query_row(
            "SELECT count, last_fortune, last_draw FROM fortune_draws",
            [],
            |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, u16>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(record, (1, 3, time));
    assert!(matches!(
        db.world_request(&draw(time + 1, 4, 1)),
        Ok(Response::FortuneCount(1))
    ));
    assert!(matches!(
        db.world_request(&Request::PruneFortunes(40_000)),
        Ok(Response::Done)
    ));
    assert!(matches!(
        db.world_request(&Request::FortuneCount(character, 39_999)),
        Ok(Response::FortuneCount(0))
    ));
    assert!(matches!(
        db.world_request(&Request::ResetFortune(character, 40_000)),
        Ok(Response::Done)
    ));
    assert!(matches!(
        db.world_request(&draw(time + 1, 4, 1)),
        Ok(Response::FortuneCount(1))
    ));
}
