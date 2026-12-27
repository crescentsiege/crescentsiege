//! TST-046, SRV-003: `cs-server run --ready-file --stop-file` run to its end in process. The
//! stop file is the portable shutdown request of the local playtest tool (Windows has no
//! `SIGTERM`): it shuts the server down exactly as a signal does, and the ready file goes last.
//!
//! SRV-003, Q-1651: a Windows console close or system shutdown, sent through the test hook in
//! place of a real console event, skips the countdown and saves at once; any signal after it
//! forces exit 3. A `SIGTERM` still waits out the countdown.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cs_bot::Bot;
use cs_bot::proto::{DisconnectReason, MoveInput, MoveMode};
use cs_server::config::ServerConfig;
use cs_server::server::{HarnessError, ServerError, ShutdownSignal, StopFile};
use cs_storage::{CharId, SqliteStorage, Storage, StorageConfig, SystemClock};
use tokio::sync::mpsc;

use super::{Content, Seed, Timed, WATCHDOG, WORLD, World, closed, zone_barrier};

/// The database file is closed: its run lock is free again and SQLite removed the write-ahead
/// log, which it does only when the last connection closes cleanly.
fn database_closed(db: &Path) -> bool {
    let mut lock = db.as_os_str().to_owned();
    lock.push(".lock");
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    let lock_free = File::options()
        .read(true)
        .write(true)
        .open(PathBuf::from(lock))
        .is_ok_and(|file| file.try_lock().is_ok());
    lock_free && !Path::new(&wal).exists()
}

#[tokio::test]
async fn ops_tst_046_srv_003_a_stop_file_shuts_the_server_down_and_the_ready_file_goes_last() {
    let _timed = Timed::start("ops_stop_file");
    let work = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(work.path()).unwrap();
    let db = dir.join("cs.db");
    let ready = dir.join("cs-server.ready");
    let stop_path = dir.join("cs-server.stop");

    // A stop file left by an earlier run is removed before the server starts, so it does not
    // stop this one.
    fs::write(&stop_path, "left over").unwrap();
    let stop = StopFile::prepare(&stop_path).unwrap();
    assert!(!stop_path.exists());

    let (world, mut bot, walker) = walker_online(&db, |config| {
        config.server.shutdown_countdown = Duration::ZERO;
    })
    .await;

    // From here the stop file's polling runs on Tokio's paused clock: no wall-clock wait. It runs
    // unheld (TST-007), as the polling needs the clock's jumps; the waits on the saves are bounded
    // in real time instead.
    tokio::time::pause();
    let World { harness, _release } = world;
    let run = tokio::spawn({
        let ready = ready.clone();
        async move { harness.run_until_stop_file(Some(&ready), stop).await }
    });
    while !ready.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!run.is_finished(), "a server without a stop file keeps running");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!run.is_finished(), "a server without a stop file keeps running");

    fs::write(&stop_path, "any content").unwrap();
    // Watch the ready file: the moment it is gone, the database must already be closed.
    // A real-time watchdog: the paused clock jumps while the storage thread writes the saves.
    let watchdog = Instant::now();
    while ready.exists() {
        assert!(watchdog.elapsed() < WATCHDOG, "the server did not stop");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(
        database_closed(&db),
        "the ready file went before the database closed"
    );
    tokio::time::timeout(WATCHDOG, run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!stop_path.exists(), "the stop file is consumed");

    assert_walker_saved_and_disconnected(&db, &mut bot, walker).await;
}

/// A server on the database file `db` with "Walker" online and moved to a position that only
/// its shutdown save can store.
async fn walker_online(db: &Path, configure: impl FnOnce(&mut ServerConfig)) -> (World, Bot, CharId) {
    let world = World::start_on_file(Content::new(), configure, db).await;
    assert!(!database_closed(db), "the running server holds its database");
    let walker = world.player(Seed::new("Walker")).await;
    let (mut bot, entity, _) = world.join("Walker", walker).await;
    bot.move_input(MoveInput {
        seq: 1,
        tick: u32::MAX,
        position: [6.2, 0.0, 4.2],
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: None,
    })
    .unwrap();
    zone_barrier(&mut bot, entity).await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    zone_barrier(&mut bot, entity).await;
    // Not written yet: only the shutdown save can store the new position.
    assert_eq!(world.saved(walker).await.position, [6.0, 0.0, 4.0]);
    (world, bot, walker)
}

/// The online character got its shutdown save and the `shutdown` disconnect.
async fn assert_walker_saved_and_disconnected(db: &Path, bot: &mut Bot, walker: CharId) {
    assert_eq!(closed(bot).await, DisconnectReason::Shutdown);
    assert_walker_saved(db, walker);
}

/// The online character's shutdown save stored its last position.
fn assert_walker_saved(db: &Path, walker: CharId) {
    let storage = SqliteStorage::open(db, StorageConfig::default(), Arc::new(SystemClock)).unwrap();
    let saved = storage.load_character(walker).unwrap().unwrap();
    assert_eq!(saved.state.position, [6.2, 0.0, 4.2]);
}

/// The default countdown, and a client that sends nothing for the whole of it: its connection
/// stays open, so the countdown cannot end early for want of clients.
fn countdown_with_a_quiet_client(config: &mut ServerConfig) {
    assert_eq!(config.server.shutdown_countdown, Duration::from_secs(60));
    config.limits.idle_timeout = Duration::from_secs(3_600);
}

/// A run of the server in `dir` whose shutdown signals the test sends, from the moment its
/// ready file is written, on Tokio's paused clock: the sender, the run and the ready file.
async fn run_with_signals(
    world: World,
    dir: &Path,
) -> (
    mpsc::UnboundedSender<ShutdownSignal>,
    tokio::task::JoinHandle<Result<(), HarnessError>>,
    PathBuf,
) {
    let ready = dir.join("cs-server.ready");
    // Unheld (TST-007): the countdown and the ready file's polling need the clock's jumps; the
    // waits on the saves are bounded in real time, and move the clock 1 ms at a time at most.
    tokio::time::pause();
    let (signals, received) = mpsc::unbounded_channel();
    let World {
        harness,
        _release: release,
    } = world;
    let run = tokio::spawn({
        let ready = ready.clone();
        async move {
            let result = harness
                .run_until_signal_for_test(Some(&ready), None, received)
                .await;
            drop(release);
            result
        }
    });
    while !ready.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!run.is_finished(), "a server without a signal keeps running");
    (signals, run, ready)
}

/// One poll of a wait on Tokio's paused clock that moves the clock as little as it can: a
/// yield, and a 1 ms sleep every thousandth poll for the server's own timers to fire (a timer
/// due now fires at the next millisecond). Sleeping at every poll would let the clock run
/// ahead while the storage thread works, since the clock jumps whenever the runtime is idle.
async fn poll(polls: u32) {
    if polls.is_multiple_of(1_000) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    } else {
        tokio::task::yield_now().await;
    }
}

/// The run's result, waited for with [`poll`].
async fn finished(run: tokio::task::JoinHandle<Result<(), HarnessError>>) -> Result<(), HarnessError> {
    let watchdog = Instant::now();
    let mut polls = 0u32;
    while !run.is_finished() {
        assert!(watchdog.elapsed() < WATCHDOG, "the server did not stop");
        polls += 1;
        poll(polls).await;
    }
    run.await.unwrap()
}

#[tokio::test]
async fn ops_srv_003_a_console_close_saves_every_character_at_once_without_the_countdown() {
    let _timed = Timed::start("ops_console_close");
    let work = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(work.path()).unwrap();
    let db = dir.join("cs.db");
    let (world, mut bot, walker) = walker_online(&db, countdown_with_a_quiet_client).await;
    let (signals, run, ready) = run_with_signals(world, &dir).await;

    // The client reads to the end of its connection, as a game client does.
    let disconnect = tokio::spawn(async move { closed(&mut bot).await });
    // Windows closes the console or shuts down: it ends the process a few seconds later.
    let sent = tokio::time::Instant::now();
    signals.send(ShutdownSignal::TerminateNow).unwrap();
    let limit = Duration::from_secs(2);
    let mut polls = 0u32;
    while ready.exists() && sent.elapsed() <= limit {
        polls += 1;
        poll(polls).await;
    }
    assert!(
        !ready.exists(),
        "the server was still running {:?} after the console close",
        sent.elapsed()
    );
    assert!(
        database_closed(&db),
        "the ready file went before the database closed"
    );
    finished(run).await.unwrap();
    assert_eq!(disconnect.await.unwrap(), DisconnectReason::Shutdown);
    assert_walker_saved(&db, walker);
}

#[tokio::test]
async fn ops_srv_003_a_signal_after_a_console_close_forces_exit_3() {
    let _timed = Timed::start("ops_console_close_forced");
    let work = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(work.path()).unwrap();
    let db = dir.join("cs.db");
    let (world, _bot, _walker) = walker_online(&db, countdown_with_a_quiet_client).await;
    let (signals, run, ready) = run_with_signals(world, &dir).await;

    // The console close took the place of the second signal, so the next one is the third.
    signals.send(ShutdownSignal::TerminateNow).unwrap();
    signals.send(ShutdownSignal::Terminate).unwrap();
    let error = finished(run).await.unwrap_err();
    assert!(
        matches!(error, HarnessError::Server(ServerError::Forced)),
        "{error}"
    );
    assert_eq!(ServerError::Forced.exit_code(), 3);
    assert!(!ready.exists(), "a forced exit removes the ready file too");
}

#[tokio::test]
async fn ops_srv_003_a_sigterm_still_waits_out_the_countdown() {
    let _timed = Timed::start("ops_sigterm_countdown");
    let work = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(work.path()).unwrap();
    let db = dir.join("cs.db");
    let (world, mut bot, walker) = walker_online(&db, countdown_with_a_quiet_client).await;
    let (signals, run, ready) = run_with_signals(world, &dir).await;

    let sent = tokio::time::Instant::now();
    signals.send(ShutdownSignal::Terminate).unwrap();
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert!(
        !run.is_finished() && ready.exists(),
        "the server stopped before its countdown ended"
    );
    // A real-time watchdog: the paused clock jumps while the storage thread writes the saves.
    let watchdog = Instant::now();
    while ready.exists() {
        assert!(watchdog.elapsed() < WATCHDOG, "the server did not stop");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(
        sent.elapsed() >= Duration::from_secs(60),
        "the server stopped after {:?}, before its 60 s countdown ended",
        sent.elapsed()
    );
    assert!(
        database_closed(&db),
        "the ready file went before the database closed"
    );
    finished(run).await.unwrap();
    assert_walker_saved_and_disconnected(&db, &mut bot, walker).await;
}
