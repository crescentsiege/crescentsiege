#![allow(clippy::unwrap_used, clippy::panic)]

use std::panic::PanicHookInfo;
use std::sync::atomic::AtomicBool;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use super::*;
use crate::{Clock, PasswordHashConfig, SqliteStorage, StorageConfig, password};

/// A storage clock that holds whoever reads it until the test opens the gate. It stands for a
/// slow database: the worker stops inside a write, and the test decides when it goes on.
#[derive(Debug)]
struct GatedClock {
    open: Mutex<bool>,
    changed: Condvar,
    reached: mpsc::SyncSender<()>,
}

impl Clock for GatedClock {
    fn now_unix_secs(&self) -> i64 {
        let mut open = self.open.lock().unwrap();
        if !*open {
            let _ = self.reached.try_send(());
        }
        while !*open {
            open = self.changed.wait(open).unwrap();
        }
        1_767_225_600
    }
}

impl GatedClock {
    fn set(&self, open: bool) {
        *self.open.lock().unwrap() = open;
        self.changed.notify_all();
    }
}

/// ARCH-081, SRV-011: storage writes go through a bounded queue to the storage task. A caller
/// (a simulation tick, a session) only enqueues: while the database is busy the call returns
/// at once, and when the queue is full it is refused at once instead of waiting.
#[test]
fn arch_081_storage_writes_queue_to_the_storage_task_and_a_full_queue_refuses_without_blocking() {
    let (reached, held) = mpsc::sync_channel(1);
    let clock = Arc::new(GatedClock {
        open: Mutex::new(true),
        changed: Condvar::new(),
        reached,
    });
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).unwrap();
    let (handle, worker) = spawn_storage_task(
        sqlite,
        StorageTaskConfig {
            queue_capacity: 3,
            max_write_retries: 0,
            ..StorageTaskConfig::default()
        },
    )
    .unwrap();
    assert_eq!(handle.queue_capacity(), 3);
    let hash = password::hash(
        "a long password",
        &PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..PasswordHashConfig::default()
        },
    )
    .unwrap();

    // The database stalls inside the first write: the worker is held there.
    clock.set(false);
    let first = handle.create_account("Account0", hash.clone()).unwrap();
    held.recv().unwrap();

    // Three more requests fit the queue; each call returned without waiting for the worker.
    let mut queued = Vec::new();
    for index in 1..=3 {
        queued.push(
            handle
                .create_account(format!("Account{index}"), hash.clone())
                .unwrap(),
        );
    }
    assert_eq!(handle.queue_len(), 3);
    // The queue is full: the next write, and a read, are refused at once.
    assert!(matches!(
        handle.create_account("Account4", hash.clone()),
        Err(EnqueueError::QueueFull)
    ));
    assert!(matches!(handle.list_accounts(), Err(EnqueueError::QueueFull)));
    assert_eq!(handle.queue_len(), 3);
    // Nothing queued was answered while the database was busy.
    let mut first = first;
    assert!(matches!(first.try_recv(), Ok(None)));

    // The database recovers: every queued write is done, in order, and the queue has room again.
    clock.set(true);
    assert_eq!(first.recv_blocking().unwrap().name, "Account0");
    for (index, reply) in queued.into_iter().enumerate() {
        assert_eq!(
            reply.recv_blocking().unwrap().name,
            format!("Account{}", index + 1)
        );
    }
    let accounts = handle.list_accounts().unwrap().recv_blocking().unwrap();
    assert_eq!(accounts.len(), 4);
    drop(handle);
    worker.join().unwrap();
}

/// Q-2023: `is_idle` stays false while the worker is inside a request it already took from the queue (where
/// `queue_len` is back to 0) and turns true once the reply is sent; `submitted` grows with every request, refused
/// ones included, so a caller can tell whether storage work began between two readings.
#[test]
fn ref_q2023_storage_is_idle_only_once_every_submitted_request_is_answered() {
    let (reached, held) = mpsc::sync_channel(1);
    let clock = Arc::new(GatedClock {
        open: Mutex::new(true),
        changed: Condvar::new(),
        reached,
    });
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).unwrap();
    let (handle, worker) = spawn_storage_task(
        sqlite,
        StorageTaskConfig {
            queue_capacity: 1,
            max_write_retries: 0,
            ..StorageTaskConfig::default()
        },
    )
    .unwrap();
    assert!(handle.is_idle());
    assert_eq!(handle.submitted(), 0);
    let hash = password::hash(
        "a long password",
        &PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..PasswordHashConfig::default()
        },
    )
    .unwrap();
    clock.set(false);
    let first = handle.create_account("Account0", hash.clone()).unwrap();
    held.recv().unwrap();
    assert_eq!(handle.queue_len(), 0, "the worker took the write from the queue");
    assert!(!handle.is_idle(), "a write in progress is not idle");
    let queued = handle.create_account("Account1", hash.clone()).unwrap();
    assert!(matches!(
        handle.create_account("Account2", hash),
        Err(EnqueueError::QueueFull)
    ));
    assert_eq!(handle.submitted(), 3, "a refused request counts as submitted");
    assert!(!handle.is_idle());
    clock.set(true);
    assert_eq!(first.recv_blocking().unwrap().name, "Account0");
    assert_eq!(queued.recv_blocking().unwrap().name, "Account1");
    // The worker counts a request finished right after sending its reply.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !handle.is_idle() {
        assert!(Instant::now() < deadline, "the answered storage never went idle");
        thread::yield_now();
    }
    assert_eq!(handle.submitted(), 3);
    drop(handle);
    worker.join().unwrap();
}

/// A storage clock that panics with [`PANIC_MARKER`] while armed: a backend bug in the middle of
/// a request.
#[derive(Debug, Default)]
struct PanickingClock {
    armed: AtomicBool,
}

const PANIC_MARKER: &str = "eng-049 cs-storage probe";

impl Clock for PanickingClock {
    fn now_unix_secs(&self) -> i64 {
        if self.armed.load(Ordering::SeqCst) {
            std::panic::panic_any(PANIC_MARKER);
        }
        1_767_225_600
    }
}

type Hook = Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync + 'static>;

/// Panic hooks are process-wide, so probes take turns.
static PROBE_TURN: Mutex<()> = Mutex::new(());

/// While it lives, each panic whose payload is [`PANIC_MARKER`] is recorded with whether the
/// panicking thread had a `PanicsHandled` scope open; other panics go to the previous hook, which
/// is put back when the probe is dropped.
struct PanicProbe {
    seen: Arc<Mutex<Vec<bool>>>,
    previous: Option<Arc<Hook>>,
    _turn: MutexGuard<'static, ()>,
}

impl PanicProbe {
    fn install() -> Self {
        let turn = PROBE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let previous = Arc::new(std::panic::take_hook());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (record, forward) = (seen.clone(), previous.clone());
        std::panic::set_hook(Box::new(move |info| {
            if info.payload().downcast_ref::<&str>() == Some(&PANIC_MARKER) {
                record
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(cs_platform::crash::panics_handled());
            } else {
                forward(info);
            }
        }));
        Self {
            seen,
            previous: Some(previous),
            _turn: turn,
        }
    }

    fn seen(&self) -> Vec<bool> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for PanicProbe {
    fn drop(&mut self) {
        // The hook cannot be changed while this thread panics (a failed assertion).
        if thread::panicking() {
            return;
        }
        drop(std::panic::take_hook());
        if let Some(previous) = self.previous.take() {
            match Arc::try_unwrap(previous) {
                Ok(previous) => std::panic::set_hook(previous),
                Err(shared) => std::panic::set_hook(Box::new(move |info| shared(info))),
            }
        }
    }
}

/// ENG-049, ARCH-121: a backend panic during a request is handled on the storage thread (a
/// `PanicsHandled` scope, so a process with the crash hook goes on): the request fails, and the
/// task serves the next one.
#[test]
fn eng_049_a_backend_panic_in_the_storage_task_is_handled() {
    let probe = PanicProbe::install();
    let clock = Arc::new(PanickingClock::default());
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).unwrap();
    let (handle, worker) = spawn_storage_task(sqlite, StorageTaskConfig::default()).unwrap();

    clock.armed.store(true, Ordering::SeqCst);
    let failed = handle.kv_set("key", "value").unwrap().recv_blocking();
    assert!(matches!(failed, Err(ReplyError::Storage(error)) if !error.is_retryable()));
    clock.armed.store(false, Ordering::SeqCst);
    handle.kv_set("key", "value").unwrap().recv_blocking().unwrap();

    drop(handle);
    worker.join().unwrap();
    assert_eq!(probe.seen(), [true]);
}
