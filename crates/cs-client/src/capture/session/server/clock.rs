//! The replay server's runtime and its virtual clock (REF-030, Q-2023).
//!
//! A capture replay's embedded server keeps the replay's virtual clock, not real time. Its runtime is a single-thread
//! Tokio runtime with paused time on a thread of its own. The server's simulation (its intervals, sleeps, deadlines
//! and `Instant`s) runs on Tokio's clock, which moves only when the harness advances it; between advances the server
//! still takes its network traffic, storage replies and commands at once, at the time the clock stands at. Before a
//! client step the harness lets the server finish what reached it ([`ServerRuntime::settle`]) and then runs its
//! simulation to the step's time ([`ServerRuntime::advance_to`]), one timer tick (Tokio's millisecond) at a time,
//! settling after each, so a timer fires at its own time and what it starts (a storage read, a rule run on the
//! runtime's blocking pool, a reply to a placed player) is done before the next tick, however fast or slowly the
//! harness runs.
//!
//! Settling runs to a fixpoint (#255, Q-2643): the server's work outside its runtime (storage, password hashing, the
//! blocking pool) is waited for, and what its answers wake is run, again and again until a pass starts no new outside
//! work and moves no message between the server and the placed players' connections on its runtime. A chain of such
//! work of any length (a world entry's storage reads one after another, each answer starting the next) therefore ends
//! at the clock's time it began at, as Q-2023 has server work take no time on the clock; with a fixed number of
//! passes, how far such a chain got before the clock moved on depended on how fast the storage thread ran.
//!
//! The smoke run's server ([`ServerRuntime::real`]) keeps real time.

use std::{
    future::Future,
    pin::pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};

use cs_engine::assets::Result;
use tokio::runtime::{Builder, Handle, Runtime};

use crate::net::idle::Parks;

/// The step the clock advances by: Tokio's timer resolution, so every timer fires at its own millisecond.
const TICK: Duration = Duration::from_millis(1);

/// How far a wait outside the client's steps runs the server's clock on, each time nothing it waits for has come.
pub(in crate::capture::session) const QUANTUM: Duration = Duration::from_millis(10);

/// How long the harness waits for the server's runtime to go idle before it reports the runtime stopped.
const IDLE_WAIT: Duration = Duration::from_secs(30);

/// The virtual clock's blocking pool: the task that holds the clock, and one thread for the server's own blocking
/// work (a rule run such as `derive_stats`), which therefore runs one task at a time in the order it was spawned.
const BLOCKING_THREADS: usize = 2;

/// The rounds of [`Virtual::quiet`]: each lets the runtime poll its sockets once and run what that woke, so a reply
/// that crosses a loopback socket inside the runtime (a placed player's client answering the server) is taken too.
const QUIET_ROUNDS: usize = 3;

/// The server's work outside its runtime that the clock waits for (its storage thread, its password hashing): run on
/// the harness thread, it returns once all of it queued so far is done.
pub(in crate::capture::session) type Barrier = Box<dyn Fn() -> Result<()> + Send + Sync>;

/// A reading of the server's work a settling pass waits for or runs (#255, Q-2643), for telling whether the pass
/// started any: two equal readings with no job pending mean none began between them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::capture::session) struct Outside {
    /// The storage requests submitted so far, a count that only grows ([`Barrier`] waits for them).
    pub storage: u64,
    /// The messages the placed players' connections on the server's runtime have taken from the server or sent to it
    /// so far, a count that only grows: a pass whose quiet rounds moved it may have left a message on its way over a
    /// loopback socket, which the next pass's rounds take.
    pub placed: u64,
    /// The password hashing jobs still pending ([`Barrier`] waits for them).
    pub pending_jobs: usize,
}

/// Reads [`Outside`] for the server the clock runs.
pub(in crate::capture::session) type Activity = Box<dyn Fn() -> Outside + Send + Sync>;

/// How many settling passes a settle may make before it reports that the server's work never settles: each pass
/// waits for all the outside work started so far, so only a server that keeps starting more exhausts it.
const SETTLE_PASSES: usize = 100_000;

pub(in crate::capture::session) struct ServerRuntime {
    kind: Kind,
    /// Set once the server runs; [`Self::settle`] waits for its outside work.
    barrier: Mutex<Option<Barrier>>,
    /// Set with the barrier; [`Self::settle`] reads it to find its fixpoint.
    activity: Mutex<Option<Activity>>,
}

enum Kind {
    Real { runtime: Runtime, started: Instant },
    Virtual(Virtual),
}

impl ServerRuntime {
    /// A runtime on real time, for the smoke run's server.
    pub fn real(runtime: Runtime) -> Self {
        Self {
            kind: Kind::Real {
                runtime,
                started: Instant::now(),
            },
            barrier: Mutex::new(None),
            activity: Mutex::new(None),
        }
    }

    /// A runtime on the replay's virtual clock (Q-2023): it stands still until the harness advances it.
    pub fn virtual_clock() -> Result<Self> {
        Ok(Self {
            kind: Kind::Virtual(Virtual::start()?),
            barrier: Mutex::new(None),
            activity: Mutex::new(None),
        })
    }

    pub fn is_virtual(&self) -> bool {
        matches!(self.kind, Kind::Virtual(_))
    }

    pub fn set_barrier(&self, barrier: Barrier, activity: Activity) {
        *lock(&self.barrier) = Some(barrier);
        *lock(&self.activity) = Some(activity);
    }

    pub fn clear_barrier(&self) {
        let barrier = lock(&self.barrier).take();
        drop(barrier);
        let activity = lock(&self.activity).take();
        drop(activity);
    }

    /// Runs `future` to completion on the server's runtime. On the virtual clock, while the future waits and the
    /// server has nothing left to do at the clock's time, the clock moves on by [`QUANTUM`] at a time, so a wait for
    /// the server's answer (or a Tokio timeout) ends at the same virtual time whatever the real time it takes.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        match &self.kind {
            Kind::Real { runtime, .. } => runtime.block_on(future),
            Kind::Virtual(clock) => self.drive(clock, future),
        }
    }

    /// Runs `future` to completion without moving the clock: for work that needs no time on the server's clock (its
    /// start-up, a marker), however long it takes in real time.
    pub fn block_on_held<F: Future>(&self, future: F) -> F::Output {
        match &self.kind {
            Kind::Real { runtime, .. } => runtime.block_on(future),
            Kind::Virtual(clock) => clock.handle.block_on(future),
        }
    }

    /// The time on the server's clock since the runtime started: virtual on the virtual clock.
    pub fn now(&self) -> Duration {
        match &self.kind {
            Kind::Real { started, .. } => started.elapsed(),
            Kind::Virtual(clock) => clock.elapsed(),
        }
    }

    /// Lets the server take what reached it and finish its work at the clock's time: its runtime runs until it has
    /// nothing to do, and its storage, password and blocking-pool work is done, with what that work's answers start,
    /// to a fixpoint ([`Self::settle_work`]). Real time: nothing to do.
    pub fn settle(&self) -> Result<()> {
        let Kind::Virtual(clock) = &self.kind else {
            return Ok(());
        };
        self.settle_work(clock)
    }

    /// #255 (Q-2023): runs the server's runtime until it is quiet, then, pass after pass, waits for all its outside
    /// work started so far and runs what the answers woke, until a pass starts no new outside work (a storage request,
    /// a password hashing job or a blocking-pool task) and moves no message between the server and a placed player
    /// (Q-2643). However long that work takes in real time, and however many times an answer starts more, it all
    /// happens at the clock's present time.
    fn settle_work(&self, clock: &Virtual) -> Result<()> {
        clock.quiet()?;
        for _ in 0..SETTLE_PASSES {
            let before = self.activity(clock);
            self.wait_barrier()?;
            clock.quiet()?;
            let after = self.activity(clock);
            if after == before && after.outside.pending_jobs == 0 {
                return Ok(());
            }
        }
        Err("the replay server's work outside its runtime never settled".into())
    }

    /// The reading of the server's outside work a settling pass compares ([`Activity`]), with the blocking-pool tasks
    /// the runtime started threads for.
    fn activity(&self, clock: &Virtual) -> WorkReading {
        WorkReading {
            outside: lock(&self.activity)
                .as_ref()
                .map_or_else(Outside::default, |read| read()),
            blocking: clock.blocking.spawned(),
        }
    }

    /// Before a client step whose time on the replay's clock is `front` (Q-2023): runs the server's simulation to the
    /// same time, settling at each tick. The waits outside the client's steps ([`Self::advance_by`]) may have run the
    /// server ahead; the server's clock then stays that far ahead of the client's, so it never runs backwards.
    pub fn advance_to(&self, front: Duration) -> Result<()> {
        let Kind::Virtual(clock) = &self.kind else {
            return Ok(());
        };
        let ahead = {
            let mut ahead = lock(&clock.ahead);
            *ahead = clock.elapsed().saturating_sub(front).max(*ahead);
            *ahead
        };
        self.run_to(clock, front + ahead)
    }

    /// Runs the server's clock on by `duration`, settling at each tick; real time: sleeps.
    pub fn advance_by(&self, duration: Duration) -> Result<()> {
        match &self.kind {
            Kind::Real { .. } => {
                thread::sleep(duration);
                Ok(())
            }
            Kind::Virtual(clock) => self.run_to(clock, clock.elapsed() + duration),
        }
    }

    /// Lets the server's clock run freely again, as a paused Tokio clock does (auto-advancing whenever the runtime is
    /// idle): for the server's shutdown, whose waits must end.
    pub fn release(&self) {
        if let Kind::Virtual(clock) = &self.kind {
            let release = lock(&clock.release).take();
            drop(release);
        }
    }

    fn run_to(&self, clock: &Virtual, target: Duration) -> Result<()> {
        loop {
            let now = clock.elapsed();
            if now >= target {
                return Ok(());
            }
            clock.advance((target - now).min(TICK));
            self.settle_work(clock)?;
        }
    }

    /// Waits for the server's work outside its runtime: its storage and password work ([`Barrier`]) and, on the
    /// virtual clock, the tasks on its runtime's blocking pool, whose results reach the runtime as they finish in
    /// real time rather than at a time on the server's clock.
    fn wait_barrier(&self) -> Result<()> {
        if let Some(barrier) = &*lock(&self.barrier) {
            barrier()?;
        }
        match &self.kind {
            Kind::Virtual(clock) => clock.finish_blocking(),
            Kind::Real { .. } => Ok(()),
        }
    }

    fn drive<F: Future>(&self, clock: &Virtual, future: F) -> F::Output {
        let _context = clock.handle.enter();
        let wake = Arc::new(ThreadWake {
            thread: thread::current(),
            woken: AtomicBool::new(true),
        });
        let waker = Waker::from(Arc::clone(&wake));
        let mut context = Context::from_waker(&waker);
        let mut future = pin!(future);
        loop {
            if wake.woken.swap(false, Ordering::SeqCst) {
                if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                    return output;
                }
                continue;
            }
            // Nothing woke the future: the server finishes what it has at this time, which may answer it.
            if self.settle().is_err() {
                thread::park_timeout(Duration::from_millis(10));
                continue;
            }
            if wake.woken.load(Ordering::SeqCst) {
                continue;
            }
            // #255: a socket the last quiet round's writes made ready (a placed player's answer to the harness) is
            // found by the runtime's poll right after that round; one more round has it wake the future, so the clock
            // never moves on because the poll came a moment late.
            if clock.quiet().is_ok() && wake.woken.load(Ordering::SeqCst) {
                continue;
            }
            // Still waiting: the answer needs time on the server's clock.
            if self.run_to(clock, clock.elapsed() + QUANTUM).is_err() {
                thread::park_timeout(Duration::from_millis(10));
            }
        }
    }
}

impl Drop for ServerRuntime {
    fn drop(&mut self) {
        // The server the barrier holds is dropped while its runtime still runs.
        self.clear_barrier();
        if let Kind::Virtual(clock) = &self.kind {
            clock.stop();
        }
    }
}

/// The virtual clock's runtime thread and its controls.
struct Virtual {
    handle: Handle,
    parks: Arc<Parks>,
    /// The blocking pool's threads, started and stopped ([`BlockingThreads`]).
    blocking: Arc<BlockingThreads>,
    /// Tokio's clock when the runtime started.
    origin: tokio::time::Instant,
    /// How far the server's clock is ahead of the client's ([`ServerRuntime::advance_to`]).
    ahead: Mutex<Duration>,
    /// Dropping it ends the blocking task that keeps Tokio from advancing the clock by itself.
    release: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    exit: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Virtual {
    fn start() -> Result<Self> {
        let parks = Arc::new(Parks::default());
        let parked = Arc::clone(&parks);
        let blocking = Arc::new(BlockingThreads::default());
        let (spawning, stopping) = (Arc::clone(&blocking), Arc::clone(&blocking));
        let runtime = Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .on_thread_park(move || parked.parked())
            .max_blocking_threads(BLOCKING_THREADS)
            // #255: a blocking thread leaves as soon as it has nothing to run, so a task spawned while the pool is
            // idle always starts a thread, which the pool names (and counts) at once, on the spawning thread.
            .thread_keep_alive(Duration::ZERO)
            .thread_name_fn(move || {
                spawning.spawned.fetch_add(1, Ordering::SeqCst);
                "replay-server-blocking".to_owned()
            })
            .on_thread_stop(move || {
                stopping.stopped.fetch_add(1, Ordering::SeqCst);
            })
            .build()?;
        let handle = runtime.handle().clone();
        let origin = {
            let _context = handle.enter();
            tokio::time::Instant::now()
        };
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (exit, exited) = tokio::sync::oneshot::channel::<()>();
        let (held, holding) = std::sync::mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("replay-server".into())
            .spawn(move || {
                runtime.block_on(async move {
                    // Tokio advances a paused clock by itself only while no blocking task runs, so while this one
                    // waits, the clock moves only when the harness advances it. It reports from its own thread, so
                    // that thread is counted before the harness looks at the pool.
                    let hold = tokio::task::spawn_blocking(move || {
                        let _ = held.send(());
                        let _ = released.recv();
                    });
                    let _ = hold.await;
                    let _ = exited.await;
                });
                runtime.shutdown_timeout(Duration::from_secs(1));
            })?;
        holding
            .recv()
            .map_err(|_| "the replay server's runtime did not start")?;
        Ok(Self {
            handle,
            parks,
            blocking,
            origin,
            ahead: Mutex::new(Duration::ZERO),
            release: Mutex::new(Some(release)),
            exit: Mutex::new(Some(exit)),
            thread: Mutex::new(Some(thread)),
        })
    }

    fn elapsed(&self) -> Duration {
        let _context = self.handle.enter();
        tokio::time::Instant::now().duration_since(self.origin)
    }

    fn advance(&self, duration: Duration) {
        self.handle.block_on(tokio::time::advance(duration));
    }

    /// Waits until every task spawned on the runtime's blocking pool so far has finished, so the task awaiting it has
    /// been woken (Q-2023): until no thread but the one holding the clock is left, since a thread finishes its task,
    /// waking whoever awaits it, before it leaves ([`BlockingThreads`]). No task of the harness's own is spawned, so
    /// the pool's count of started threads is the server's alone (#255).
    fn finish_blocking(&self) -> Result<()> {
        let deadline = Instant::now() + IDLE_WAIT;
        while self.blocking.running() > HELD_THREADS {
            if Instant::now() >= deadline {
                return Err("the replay server's blocking work did not finish".into());
            }
            thread::sleep(Duration::from_micros(20));
        }
        Ok(())
    }

    /// Waits until the runtime has run out of work: a task spawned now has run and the runtime parked after it, in
    /// [`QUIET_ROUNDS`] rounds. Parking polls the runtime's sockets and fires its due timers, and the next round runs
    /// what that woke.
    fn quiet(&self) -> Result<()> {
        for _ in 0..QUIET_ROUNDS {
            if !self.parks.round(&self.handle, IDLE_WAIT) {
                return Err("the replay server's runtime stopped".into());
            }
        }
        Ok(())
    }

    fn stop(&self) {
        let release = lock(&self.release).take();
        drop(release);
        if let Some(exit) = lock(&self.exit).take() {
            let _ = exit.send(());
        }
        let thread = lock(&self.thread).take();
        if let Some(thread) = thread
            && thread.join().is_err()
        {
            tracing::error!("the replay server's runtime thread failed");
        }
    }
}

/// The blocking pool's threads that are not the server's work: the one the clock's hold occupies.
const HELD_THREADS: u64 = 1;

/// The virtual clock runtime's blocking-pool threads (#255): how many the pool has started, counted on the spawning
/// thread as it names each one, and how many have stopped. The pool lets a thread go as soon as it has nothing to run,
/// so a thread beyond the hold's means server work still running or just done, and a task spawned while none is left
/// starts a thread: the started count grows whenever the server starts blocking work after the pool went idle.
#[derive(Debug, Default)]
struct BlockingThreads {
    spawned: AtomicU64,
    stopped: AtomicU64,
}

impl BlockingThreads {
    fn spawned(&self) -> u64 {
        self.spawned.load(Ordering::SeqCst)
    }

    fn running(&self) -> u64 {
        let stopped = self.stopped.load(Ordering::SeqCst);
        self.spawned().saturating_sub(stopped)
    }
}

/// A settling pass's reading of the server's work ([`Activity`] and the blocking pool).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkReading {
    outside: Outside,
    blocking: u64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wakes the harness thread that polls a future of [`ServerRuntime::block_on`].
struct ThreadWake {
    thread: thread::Thread,
    woken: AtomicBool,
}

impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
        self.thread.unpark();
    }
}
