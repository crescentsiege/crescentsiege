//! The shared worker pool and its tasks (ENG-040, ENG-042 to ENG-047, ENG-049).
//!
//! One pool of `engine.workers` threads named `cs-worker-<n>` runs every owner's tasks. A task is a chain of stages;
//! each stage is scheduled on its own, by class, then sort key, then request order, and the task's cancel flag is
//! checked between stages. Finished results wait in one bounded completion queue that the frame thread drains at F3
//! (ENG-010, ENG-048), `blocking` results first; [`Loading::apply_completions`](crate::loading::Loading) takes the
//! pool as its [`CompletionSource`].
//!
//! Results are type-erased so that owners with different result types share the pool and its one completion queue;
//! an owner takes its value back with [`Completion::into_result`].

use std::{
    any::Any,
    collections::{BTreeMap, HashMap, VecDeque},
    fmt, io,
    num::NonZeroUsize,
    ops::RangeInclusive,
    panic::AssertUnwindSafe,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use cs_platform::clock::{SystemClock, TimeSource};
use cs_platform::crash;

use crate::sets::LoadClass;

/// The most results that wait for F3 at once (ENG-047). A worker whose result does not fit waits.
pub const COMPLETION_QUEUE_MAX: usize = 4096;
/// Refused submissions are logged at most once per this interval, with a count (ENG-047).
pub const REFUSAL_LOG_INTERVAL: Duration = Duration::from_secs(60);
/// The time running stages get to finish when the pool is dropped at quit (ENG-131).
pub const QUIT_GRACE: Duration = Duration::from_secs(2);
const MIB: u64 = 1 << 20;

/// A task's priority class, highest first (ENG-044).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TaskClass {
    /// What a loading context waits for.
    Blocking,
    /// The own and selected entities, opening windows, sounds asked to start now, stream refills.
    High,
    /// Other entities' outfits by camera distance, icons, settings saves, screenshots.
    Normal,
    /// Work nothing waits for.
    Low,
}

impl TaskClass {
    /// Every class, highest first.
    pub const ALL: [Self; 4] = [Self::Blocking, Self::High, Self::Normal, Self::Low];

    pub fn name(self) -> &'static str {
        match self {
            Self::Blocking => "blocking",
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }

    /// `normal` and `low` stages leave one worker for `blocking` and `high` work (ENG-044).
    fn background(self) -> bool {
        matches!(self, Self::Normal | Self::Low)
    }
}

impl From<LoadClass> for TaskClass {
    fn from(class: LoadClass) -> Self {
        match class {
            LoadClass::Blocking(_) => Self::Blocking,
            LoadClass::High => Self::High,
            LoadClass::Normal => Self::Normal,
        }
    }
}

/// Who submitted a task: the asset manager, the entity scene, the settings store and so on. Groups are per owner
/// (ENG-045); the name appears in log lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Owner(pub &'static str);

/// A submitted task. Ids rise in request order (ENG-044).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(u64);

/// Automatic worker count: logical processors − 2, clamped to 2 … 8; any other value is taken as it is
/// (ENG-042).
pub fn worker_count(configured: u8, logical_processors: usize) -> usize {
    if configured == 0 {
        logical_processors.saturating_sub(2).clamp(2, 8)
    } else {
        usize::from(configured)
    }
}

/// The pool's client configuration: `engine.workers`, `engine.task_queue_max` and `engine.inflight_mib`
/// (ENG-140).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolConfig {
    workers: u8,
    task_queue_max: u32,
    inflight_mib: u32,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            workers: 0,
            task_queue_max: 65_536,
            inflight_mib: 512,
        }
    }
}

/// A pool key outside its ENG-140 range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{key} {value} is out of range ({} to {})", range.start(), range.end())]
pub struct PoolConfigError {
    pub key: &'static str,
    pub value: u64,
    pub range: RangeInclusive<u64>,
}

impl PoolConfig {
    pub const WORKERS: RangeInclusive<u64> = 0..=64;
    pub const TASK_QUEUE_MAX: RangeInclusive<u64> = 1_024..=1_048_576;
    pub const INFLIGHT_MIB: RangeInclusive<u64> = 64..=8_192;

    /// Checks each key against its ENG-140 range; `workers` 0 is automatic.
    pub fn new(workers: u8, task_queue_max: u32, inflight_mib: u32) -> Result<Self, PoolConfigError> {
        for (key, value, range) in [
            ("engine.workers", u64::from(workers), Self::WORKERS),
            (
                "engine.task_queue_max",
                u64::from(task_queue_max),
                Self::TASK_QUEUE_MAX,
            ),
            ("engine.inflight_mib", u64::from(inflight_mib), Self::INFLIGHT_MIB),
        ] {
            if !range.contains(&value) {
                return Err(PoolConfigError { key, value, range });
            }
        }
        Ok(Self {
            workers,
            task_queue_max,
            inflight_mib,
        })
    }

    /// `engine.workers` as configured: 0 is automatic.
    pub fn workers(&self) -> u8 {
        self.workers
    }

    pub fn task_queue_max(&self) -> u32 {
        self.task_queue_max
    }

    pub fn inflight_mib(&self) -> u32 {
        self.inflight_mib
    }

    /// The number of worker threads on a machine with this many logical processors (ENG-042).
    pub fn worker_threads(&self, logical_processors: usize) -> usize {
        worker_count(self.workers, logical_processors)
    }

    fn inflight_bytes(&self) -> u64 {
        u64::from(self.inflight_mib) * MIB
    }
}

/// Why the pool failed a task. Owners map these to their own failures (assets: ENG-055's reasons).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TaskError {
    /// `engine.task_queue_max` tasks were already waiting (ENG-047).
    #[error("task queue full")]
    QueueFull,
    /// A stage panicked, or the result was not of the asked type (ENG-049). The text names the task.
    #[error("internal error: {0}")]
    Internal(String),
}

impl TaskError {
    /// The ENG-055 reason: `queue_full` or `internal`.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::QueueFull => "queue_full",
            Self::Internal(_) => "internal",
        }
    }
}

type Run = Box<dyn FnOnce() -> Next + Send>;

/// One stage of a task: a separate unit of scheduling that runs on a worker without pre-emption (ENG-043,
/// ENG-044). It owns its inputs and returns the next stage or the task's result.
pub struct Stage {
    reserve: Option<u64>,
    run: Run,
}

impl fmt::Debug for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stage")
            .field("reserve", &self.reserve)
            .finish_non_exhaustive()
    }
}

impl Stage {
    /// A stage that is not a read: it may start whatever the in-flight bytes.
    pub fn new(run: impl FnOnce() -> Next + Send + 'static) -> Self {
        Self {
            reserve: None,
            run: Box::new(run),
        }
    }

    /// A read stage, which brings new data in. It counts `reserve` in-flight bytes from its start until it
    /// returns (for an asset, the manifest size), and it starts only while that fits under `engine.inflight_mib`,
    /// or when nothing is in flight, so that a load larger than the limit still progresses (ENG-047).
    pub fn read(reserve: u64, run: impl FnOnce() -> Next + Send + 'static) -> Self {
        Self {
            reserve: Some(reserve),
            run: Box::new(run),
        }
    }
}

enum Step {
    Stage(Stage),
    Done(Result<Box<dyn Any + Send>, TaskError>),
}

/// What a stage returns: the next stage, or the task's result, with the bytes it holds until then (ENG-047).
pub struct Next {
    step: Step,
    holding: u64,
}

impl fmt::Debug for Next {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let step = match &self.step {
            Step::Stage(_) => "stage",
            Step::Done(Ok(_)) => "done",
            Step::Done(Err(_)) => "failed",
        };
        f.debug_struct("Next")
            .field("step", &step)
            .field("holding", &self.holding)
            .finish()
    }
}

impl Next {
    /// Continue with `stage`, which is queued like any other (ENG-043).
    pub fn then(stage: Stage) -> Self {
        Self {
            step: Step::Stage(stage),
            holding: 0,
        }
    }

    /// Finish with `value`, which the frame thread takes at F3.
    pub fn done<T: Any + Send>(value: T) -> Self {
        Self {
            step: Step::Done(Ok(Box::new(value))),
            holding: 0,
        }
    }

    /// The decoded bytes waiting for the next stage or for F3, counted against `engine.inflight_mib` until the
    /// next stage returns or the frame thread drops the completion (ENG-047).
    pub fn holding(mut self, bytes: u64) -> Self {
        self.holding = bytes;
        self
    }
}

/// A task to submit (ENG-043).
pub struct Task {
    owner: Owner,
    class: TaskClass,
    key: u64,
    group: Option<u32>,
    description: Arc<str>,
    stage: Stage,
    detached: bool,
}

impl fmt::Debug for Task {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Task")
            .field("owner", &self.owner)
            .field("class", &self.class)
            .field("key", &self.key)
            .field("group", &self.group)
            .field("description", &self.description)
            .field("detached", &self.detached)
            .finish_non_exhaustive()
    }
}

impl Task {
    /// A task with sort key 0 and no group. `description` names it in log lines (ENG-049).
    pub fn new(owner: Owner, class: TaskClass, description: impl Into<Arc<str>>, stage: Stage) -> Self {
        Self {
            owner,
            class,
            key: 0,
            group: None,
            description: description.into(),
            stage,
            detached: false,
        }
    }

    /// The sort key within the class, smallest first (ENG-044).
    pub fn key(mut self, key: u64) -> Self {
        self.key = key;
        self
    }

    /// The priority class (ENG-044).
    pub fn class(mut self, class: TaskClass) -> Self {
        self.class = class;
        self
    }

    /// The owner's group, whose cap [`TaskPool::set_group_cap`] sets (ENG-045).
    pub fn group(mut self, group: u32) -> Self {
        self.group = Some(group);
        self
    }

    /// A task whose stages hand their output over themselves, as a texture or mesh cache's job sends its result to
    /// its cache (ENG-050): its last stage's value is dropped on the worker instead of waiting in the completion
    /// queue, so it never fills that queue and nothing drains it. It is scheduled, raised, capped and cancelled as
    /// any other.
    pub fn detached(mut self) -> Self {
        self.detached = true;
        self
    }
}

/// A finished task, taken from the completion queue on the frame thread at F3.
pub struct Completion {
    id: TaskId,
    owner: Owner,
    class: TaskClass,
    description: Arc<str>,
    result: Result<Box<dyn Any + Send>, TaskError>,
    cancel: Arc<AtomicBool>,
    _charge: Charge,
}

impl fmt::Debug for Completion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Completion")
            .field("id", &self.id)
            .field("owner", &self.owner)
            .field("class", &self.class)
            .field("description", &self.description)
            .field("failed", &self.result.as_ref().err())
            .finish_non_exhaustive()
    }
}

impl Completion {
    pub fn id(&self) -> TaskId {
        self.id
    }

    pub fn owner(&self) -> Owner {
        self.owner
    }

    pub fn class(&self) -> TaskClass {
        self.class
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    /// The task's failure, if it failed in the pool.
    pub fn failure(&self) -> Option<&TaskError> {
        self.result.as_ref().err()
    }

    /// The task's result as the type its last stage returned. Its in-flight bytes are released here.
    pub fn into_result<T: Any>(self) -> Result<T, TaskError> {
        let description = self.description;
        self.result.and_then(|value| {
            value
                .downcast::<T>()
                .map(|value| *value)
                .map_err(|_| TaskError::Internal(format!("{description}: unexpected result type")))
        })
    }
}

/// Where the frame thread takes finished work from at F3: the pool, or a plain channel.
pub trait CompletionSource {
    type Item;

    /// The next finished item, without waiting.
    fn try_next(&self) -> Option<Self::Item>;

    /// The next finished item, waiting at most `timeout` (loading contexts only, ENG-070).
    fn next_timeout(&self, timeout: Duration) -> Option<Self::Item>;
}

impl<T> CompletionSource for mpsc::Receiver<T> {
    type Item = T;

    fn try_next(&self) -> Option<T> {
        self.try_recv().ok()
    }

    fn next_timeout(&self, timeout: Duration) -> Option<T> {
        self.recv_timeout(timeout).ok()
    }
}

/// The pool's figures for the statistics (ENG-121's tasks group).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskStats {
    /// Tasks waiting, per class in [`TaskClass::ALL`] order, including tasks between stages.
    pub queued: [usize; 4],
    /// Workers running a stage.
    pub busy: usize,
    /// Results waiting for F3.
    pub results: usize,
    /// Decoded bytes between stages or waiting for F3, with the reserves of running read stages.
    pub inflight_bytes: u64,
    /// Submissions refused since start.
    pub refusals: u64,
}

/// Bytes counted against `engine.inflight_mib`; released on drop. Never dropped while the pool's lock is held,
/// since releasing takes it to wake workers held back by the limit.
struct Charge {
    bytes: u64,
    shared: Weak<Shared>,
}

impl fmt::Debug for Charge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Charge").field(&self.bytes).finish()
    }
}

impl Charge {
    fn new(shared: &Arc<Shared>, bytes: u64) -> Self {
        if bytes == 0 {
            return Self::none();
        }
        shared.inflight.fetch_add(bytes, Ordering::AcqRel);
        Self {
            bytes,
            shared: Arc::downgrade(shared),
        }
    }

    fn none() -> Self {
        Self {
            bytes: 0,
            shared: Weak::new(),
        }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        if let Some(shared) = self.shared.upgrade() {
            shared.inflight.fetch_sub(self.bytes, Ordering::AcqRel);
            // Taking the lock orders the release after any worker's check, so the wake-up is not lost.
            drop(shared.lock());
            shared.work.notify_all();
        }
    }
}

struct Meta {
    id: TaskId,
    owner: Owner,
    class: TaskClass,
    key: u64,
    group: Option<u32>,
    description: Arc<str>,
    cancel: Arc<AtomicBool>,
    /// [`Task::detached`]: its result is not delivered.
    detached: bool,
}

struct Pending {
    meta: Meta,
    /// Whether a stage of the task has run, so that it counts against its group's cap.
    started: bool,
    stage: Stage,
    charge: Charge,
}

/// A stage taken by a worker.
struct Running {
    meta: Meta,
    stage: Stage,
    held: Charge,
    reserved: Charge,
}

enum Place {
    Queued {
        class: TaskClass,
        key: u64,
        read: bool,
    },
    /// A running stage; `rekey` is a sort key set meanwhile, for the task's next stage.
    Running {
        rekey: Option<u64>,
    },
    Delivered,
}

#[derive(Default)]
struct ClassQueue {
    reads: BTreeMap<(u64, TaskId), Pending>,
    others: BTreeMap<(u64, TaskId), Pending>,
}

impl ClassQueue {
    fn len(&self) -> usize {
        self.reads.len() + self.others.len()
    }

    fn side(&mut self, read: bool) -> &mut BTreeMap<(u64, TaskId), Pending> {
        if read { &mut self.reads } else { &mut self.others }
    }
}

/// One queue per class.
#[derive(Default)]
struct Queues([ClassQueue; 4]);

impl Queues {
    fn class(&self, class: TaskClass) -> &ClassQueue {
        let [blocking, high, normal, low] = &self.0;
        match class {
            TaskClass::Blocking => blocking,
            TaskClass::High => high,
            TaskClass::Normal => normal,
            TaskClass::Low => low,
        }
    }

    fn class_mut(&mut self, class: TaskClass) -> &mut ClassQueue {
        let [blocking, high, normal, low] = &mut self.0;
        match class {
            TaskClass::Blocking => blocking,
            TaskClass::High => high,
            TaskClass::Normal => normal,
            TaskClass::Low => low,
        }
    }

    fn len(&self) -> usize {
        self.0.iter().map(ClassQueue::len).sum()
    }
}

#[derive(Default)]
struct Group {
    cap: Option<usize>,
    active: usize,
}

/// ENG-047's refusal log: the first refusal is logged at once, later ones at most once per
/// [`REFUSAL_LOG_INTERVAL`] with the count since the last line.
#[derive(Debug, Default)]
struct Refusals {
    total: u64,
    unlogged: u64,
    last_line: Option<Duration>,
}

impl Refusals {
    fn refuse(&mut self, now: Duration) -> Option<u64> {
        self.total += 1;
        self.unlogged += 1;
        self.report(now)
    }

    /// The count to log now, if any.
    fn report(&mut self, now: Duration) -> Option<u64> {
        if self.unlogged == 0
            || self
                .last_line
                .is_some_and(|last| now.saturating_sub(last) < REFUSAL_LOG_INTERVAL)
        {
            return None;
        }
        self.last_line = Some(now);
        Some(std::mem::take(&mut self.unlogged))
    }
}

fn log_refusals(count: Option<u64>) {
    if let Some(count) = count {
        tracing::warn!(
            count,
            "task queue full: submissions refused (engine.task_queue_max)"
        );
    }
}

struct State {
    workers: usize,
    queue_max: usize,
    inflight_limit: u64,
    completion_max: usize,
    next_id: u64,
    queues: Queues,
    places: HashMap<TaskId, (Arc<AtomicBool>, Place)>,
    running: usize,
    running_background: usize,
    groups: HashMap<(Owner, u32), Group>,
    /// Results waiting for F3: `blocking` ones, then the rest, each in completion order (ENG-048).
    done: [VecDeque<Completion>; 2],
    refusals: Refusals,
    /// Worker threads that have not exited.
    alive: usize,
    closing: bool,
}

impl State {
    fn queued(&self) -> usize {
        self.queues.len()
    }

    fn results(&self) -> usize {
        self.done.iter().map(VecDeque::len).sum()
    }

    /// Whether a queued task may start now: one that has not started stays queued while its group is at its cap
    /// (ENG-045).
    fn may_start(&self, pending: &Pending) -> bool {
        pending.started
            || pending.meta.group.is_none_or(|group| {
                self.groups
                    .get(&(pending.meta.owner, group))
                    .is_none_or(|group| group.cap.is_none_or(|cap| group.active < cap))
            })
    }

    /// Takes the stage a free worker starts next: by class, then sort key, then request order (ENG-044), skipping
    /// `normal` and `low` stages while `workers` − 1 of them run, read stages that do not fit under the in-flight
    /// limit (ENG-047), and tasks held back by their group (ENG-045).
    fn take(&mut self, inflight: u64) -> Option<Pending> {
        if self.closing || self.running >= self.workers {
            return None;
        }
        let background_free = self.running_background < self.workers.saturating_sub(1).max(1);
        let mut reads_open = true;
        let mut chosen = None;
        for class in TaskClass::ALL {
            if class.background() && !background_free {
                break;
            }
            let queue = self.queues.class(class);
            let first = |side: &BTreeMap<(u64, TaskId), Pending>| {
                side.iter()
                    .find(|(_, pending)| self.may_start(pending))
                    .map(|(&slot, pending)| (slot, pending.stage.reserve.unwrap_or(0)))
            };
            let other = first(&queue.others).map(|(slot, _)| slot);
            let mut read = None;
            if reads_open && let Some((slot, reserve)) = first(&queue.reads) {
                // A read that does not fit holds back every read after it, so that small reads do not overtake it.
                if inflight == 0 || inflight.saturating_add(reserve) <= self.inflight_limit {
                    read = Some(slot);
                } else {
                    reads_open = false;
                }
            }
            chosen = match (other, read) {
                (Some(other), Some(read)) if read < other => Some((class, true, read)),
                (Some(other), _) => Some((class, false, other)),
                (None, Some(read)) => Some((class, true, read)),
                (None, None) => None,
            };
            if chosen.is_some() {
                break;
            }
        }
        let (class, read, slot) = chosen?;
        self.queues.class_mut(class).side(read).remove(&slot)
    }

    /// A task finished or was dropped: its group has one load fewer running.
    fn release_group(&mut self, meta: &Meta, started: bool) {
        let Some(group) = meta.group.filter(|_| started) else {
            return;
        };
        let key = (meta.owner, group);
        if let Some(entry) = self.groups.get_mut(&key) {
            entry.active = entry.active.saturating_sub(1);
            if entry.active == 0 && entry.cap.is_none() {
                self.groups.remove(&key);
            }
        }
    }

    fn enqueue(&mut self, pending: Pending) {
        let read = pending.stage.reserve.is_some();
        let Meta { id, class, key, .. } = pending.meta;
        self.places.insert(
            id,
            (
                Arc::clone(&pending.meta.cancel),
                Place::Queued { class, key, read },
            ),
        );
        self.queues.class_mut(class).side(read).insert((key, id), pending);
    }

    /// Takes a queued task out of its queue.
    fn unqueue(&mut self, id: TaskId) -> Option<Pending> {
        let Some((_, Place::Queued { class, key, read })) = self.places.remove(&id) else {
            return None;
        };
        self.queues.class_mut(class).side(read).remove(&(key, id))
    }

    /// Pops the next result for F3, `blocking` first; cancelled ones go to `skipped` (ENG-046).
    fn pop(&mut self, skipped: &mut Vec<Completion>) -> Option<Completion> {
        loop {
            let [blocking, other] = &mut self.done;
            let completion = blocking.pop_front().or_else(|| other.pop_front())?;
            self.places.remove(&completion.id);
            if completion.cancel.load(Ordering::Acquire) {
                skipped.push(completion);
                continue;
            }
            return Some(completion);
        }
    }
}

struct Shared {
    state: Mutex<State>,
    /// A stage may have become startable, or the pool closes.
    work: Condvar,
    /// The completion queue has room, a task was cancelled, or the pool closes.
    space: Condvar,
    /// A result arrived, or a worker exited.
    ready: Condvar,
    inflight: AtomicU64,
    clock: Arc<dyn TimeSource>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The figures of [`TaskStats`] from the pool's state.
    fn stats(&self, state: &State) -> TaskStats {
        TaskStats {
            queued: TaskClass::ALL.map(|class| state.queues.class(class).len()),
            busy: state.running,
            results: state.results(),
            inflight_bytes: self.inflight.load(Ordering::Acquire),
            refusals: state.refusals.total,
        }
    }

    /// Queues a task (ENG-047); see [`TaskPool::submit`]. A pool that is quitting takes no new work.
    fn submit(&self, task: Task) -> Result<TaskId, TaskError> {
        let mut state = self.lock();
        if state.closing {
            return Err(TaskError::Internal(format!(
                "{}: the task pool has stopped",
                task.description
            )));
        }
        if state.queued() >= state.queue_max {
            let report = state.refusals.refuse(self.clock.elapsed());
            drop(state);
            log_refusals(report);
            return Err(TaskError::QueueFull);
        }
        let id = TaskId(state.next_id);
        state.next_id += 1;
        state.enqueue(Pending {
            meta: Meta {
                id,
                owner: task.owner,
                class: task.class,
                key: task.key,
                group: task.group,
                description: task.description,
                cancel: Arc::new(AtomicBool::new(false)),
                detached: task.detached,
            },
            started: false,
            stage: task.stage,
            charge: Charge::none(),
        });
        drop(state);
        self.work.notify_one();
        Ok(id)
    }

    /// See [`TaskPool::cancel`].
    fn cancel(&self, id: TaskId) -> bool {
        let mut state = self.lock();
        let Some((cancel, _)) = state.places.get(&id) else {
            return false;
        };
        cancel.store(true, Ordering::Release);
        let removed = state.unqueue(id);
        if let Some(pending) = &removed {
            state.release_group(&pending.meta, pending.started);
        }
        drop(state);
        self.work.notify_all();
        self.space.notify_all();
        drop(removed);
        true
    }

    /// See [`TaskSender::raise`]. The task leaves its queue and comes back under its new class and key, so it is
    /// queued once.
    fn raise(&self, id: TaskId, class: TaskClass, key: u64) -> bool {
        let mut state = self.lock();
        // Only a queued task leaves its queue: unqueueing forgets any other task's place.
        if !matches!(state.places.get(&id), Some((_, Place::Queued { .. }))) {
            return false;
        }
        let Some(mut pending) = state.unqueue(id) else {
            return false;
        };
        let raised = !pending.started;
        if raised {
            pending.meta.class = class;
            pending.meta.key = key;
        }
        state.enqueue(pending);
        drop(state);
        if raised {
            self.work.notify_all();
        }
        raised
    }

    /// See [`TaskPool::set_group_cap`].
    fn set_group_cap(&self, owner: Owner, group: u32, cap: Option<usize>) {
        let mut state = self.lock();
        let entry = state.groups.entry((owner, group)).or_default();
        entry.cap = cap;
        if entry.cap.is_none() && entry.active == 0 {
            state.groups.remove(&(owner, group));
        }
        drop(state);
        self.work.notify_all();
    }

    /// Starts the next stage, if any may start (ENG-044).
    fn begin(self: &Arc<Self>, state: &mut State) -> Option<Running> {
        let pending = state.take(self.inflight.load(Ordering::Acquire))?;
        let Pending {
            meta,
            started,
            stage,
            charge,
        } = pending;
        state.running += 1;
        if meta.class.background() {
            state.running_background += 1;
        }
        if !started && let Some(group) = meta.group {
            state.groups.entry((meta.owner, group)).or_default().active += 1;
        }
        state.places.insert(
            meta.id,
            (Arc::clone(&meta.cancel), Place::Running { rekey: None }),
        );
        let reserved = stage
            .reserve
            .map_or_else(Charge::none, |bytes| Charge::new(self, bytes));
        Some(Running {
            meta,
            stage,
            held: charge,
            reserved,
        })
    }

    /// Ends a stage: queues the next one, or returns the result to deliver. A cancelled task stops here, at its
    /// stage boundary, and its output is dropped (ENG-046).
    fn finish(self: &Arc<Self>, mut meta: Meta, next: Next) -> Option<Completion> {
        let mut state = self.lock();
        state.running -= 1;
        if meta.class.background() {
            state.running_background -= 1;
        }
        let mut discarded = None;
        let mut completion = None;
        if meta.cancel.load(Ordering::Acquire) || state.closing {
            state.places.remove(&meta.id);
            state.release_group(&meta, true);
            discarded = Some(next);
        } else {
            match next.step {
                Step::Stage(stage) => {
                    if let Some((_, Place::Running { rekey: Some(key) })) = state.places.get(&meta.id) {
                        meta.key = *key;
                    }
                    let charge = Charge::new(self, next.holding);
                    state.enqueue(Pending {
                        meta,
                        started: true,
                        stage,
                        charge,
                    });
                }
                Step::Done(result) if meta.detached => {
                    state.release_group(&meta, true);
                    state.places.remove(&meta.id);
                    discarded = Some(Next {
                        step: Step::Done(result),
                        holding: 0,
                    });
                }
                Step::Done(result) => {
                    state.release_group(&meta, true);
                    if let Some((_, place)) = state.places.get_mut(&meta.id) {
                        *place = Place::Delivered;
                    }
                    completion = Some(Completion {
                        id: meta.id,
                        owner: meta.owner,
                        class: meta.class,
                        description: meta.description,
                        result,
                        cancel: meta.cancel,
                        _charge: Charge::new(self, next.holding),
                    });
                }
            }
        }
        drop(state);
        self.work.notify_all();
        drop(discarded);
        completion
    }

    /// Puts a result in the completion queue. When it is full the worker waits for F3 to make room, unless `wait`
    /// is false, when the result comes back (ENG-047). A result cancelled meanwhile is dropped.
    fn deliver(&self, completion: Completion, wait: bool) -> Result<(), Completion> {
        let mut state = self.lock();
        loop {
            if completion.cancel.load(Ordering::Acquire) || state.closing {
                state.places.remove(&completion.id);
                drop(state);
                drop(completion);
                return Ok(());
            }
            if state.results() < state.completion_max {
                let [blocking, other] = &mut state.done;
                let queue = if completion.class == TaskClass::Blocking {
                    blocking
                } else {
                    other
                };
                queue.push_back(completion);
                drop(state);
                self.ready.notify_all();
                return Ok(());
            }
            if !wait {
                return Err(completion);
            }
            state = self.space.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Takes the next result, waiting until `deadline` if one is given.
    fn next(&self, deadline: Option<Instant>) -> Option<Completion> {
        let mut skipped = Vec::new();
        let mut state = self.lock();
        let found = loop {
            if let Some(found) = state.pop(&mut skipped) {
                break Some(found);
            }
            let Some(remaining) = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()))
            else {
                break None;
            };
            if remaining.is_zero() {
                break None;
            }
            state = self
                .ready
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        };
        let report = if state.refusals.unlogged > 0 {
            state.refusals.report(self.clock.elapsed())
        } else {
            None
        };
        drop(state);
        if found.is_some() || !skipped.is_empty() {
            self.space.notify_all();
        }
        drop(skipped);
        log_refusals(report);
        found
    }
}

/// Runs a stage, catching a panic as an `internal` failure logged with the task's description (ENG-049). The crash
/// handler is told the panic is caught, so it writes no crash report and does not end the process (PLAT-061).
fn run(running: Running) -> (Meta, Next, [Charge; 2]) {
    let Running {
        meta,
        stage,
        held,
        reserved,
    } = running;
    let next = crash::catch_panic(AssertUnwindSafe(stage.run)).unwrap_or_else(|payload| {
        let message = panic_message(payload.as_ref());
        tracing::error!(
            owner = meta.owner.0,
            task = %meta.description,
            panic = message,
            "task panicked; its result is an internal failure"
        );
        Next {
            step: Step::Done(Err(TaskError::Internal(format!(
                "{}: panicked: {message}",
                meta.description
            )))),
            holding: 0,
        }
    });
    (meta, next, [held, reserved])
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload")
}

fn work(shared: &Arc<Shared>) {
    loop {
        let running = {
            let mut state = shared.lock();
            loop {
                if state.closing {
                    state.alive -= 1;
                    drop(state);
                    shared.ready.notify_all();
                    return;
                }
                if let Some(running) = shared.begin(&mut state) {
                    break running;
                }
                state = shared.work.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let (meta, next, charges) = run(running);
        let completion = shared.finish(meta, next);
        drop(charges);
        if let Some(completion) = completion {
            // With `wait`, delivery only returns once the result is queued or dropped.
            let _ = shared.deliver(completion, true);
        }
    }
}

/// Submits to the shared pool without owning it, from any thread (ENG-042): what an owner keeps so that its
/// one-shot jobs run as tasks instead of on threads of their own (ENG-040).
#[derive(Clone)]
pub struct TaskSender {
    shared: Weak<Shared>,
}

impl fmt::Debug for TaskSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskSender")
            .field("open", &(self.shared.strong_count() > 0))
            .finish()
    }
}

impl TaskSender {
    /// Queues a task as [`TaskPool::submit`] does. Once the pool has quit (ENG-131) the task is refused with an
    /// `internal` failure.
    pub fn submit(&self, task: Task) -> Result<TaskId, TaskError> {
        match self.shared.upgrade() {
            Some(shared) => shared.submit(task),
            None => Err(TaskError::Internal(format!(
                "{}: the task pool has stopped",
                task.description
            ))),
        }
    }

    /// Cancels a task as [`TaskPool::cancel`] does (ENG-046), so that an owner holding only a sender cancels its own
    /// loads. Once the pool has quit it returns false.
    pub fn cancel(&self, id: TaskId) -> bool {
        self.shared.upgrade().is_some_and(|shared| shared.cancel(id))
    }

    /// Moves a queued task that has not started to `class` with sort key `key` (ENG-044), for an owner that asks
    /// for its work again more urgently. Returns false when a stage of the task has run, when it has finished, when
    /// it is unknown, and once the pool has quit; the task then keeps its class and key.
    pub fn raise(&self, id: TaskId, class: TaskClass, key: u64) -> bool {
        self.shared
            .upgrade()
            .is_some_and(|shared| shared.raise(id, class, key))
    }

    /// Caps a group as [`TaskPool::set_group_cap`] does (ENG-045), so that an owner holding only a sender caps its
    /// own loads. Once the pool has quit it does nothing.
    pub fn set_group_cap(&self, owner: Owner, group: u32, cap: Option<usize>) {
        if let Some(shared) = self.shared.upgrade() {
            shared.set_group_cap(owner, group, cap);
        }
    }

    /// The pool's figures as [`TaskPool::stats`] gives them (ENG-121), without waiting: `None` while another thread
    /// holds the pool's lock, or once the pool has quit. A frame thread that samples them once a frame therefore
    /// never waits for a worker (ENG-120).
    pub fn try_stats(&self) -> Option<TaskStats> {
        let shared = self.shared.upgrade()?;
        let state = match shared.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        let stats = shared.stats(&state);
        drop(state);
        Some(stats)
    }
}

/// The shared worker pool (ENG-040, ENG-042): `engine.workers` threads named `cs-worker-<n>`, n from 0.
pub struct TaskPool {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl fmt::Debug for TaskPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskPool")
            .field("workers", &self.workers())
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl TaskPool {
    /// Starts the pool's threads, sized from the machine's logical processors (ENG-042).
    pub fn start(config: &PoolConfig) -> io::Result<Self> {
        let logical = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        Self::spawn(
            config.worker_threads(logical),
            config,
            COMPLETION_QUEUE_MAX,
            Arc::new(SystemClock),
        )
    }

    fn spawn(
        workers: usize,
        config: &PoolConfig,
        completion_max: usize,
        clock: Arc<dyn TimeSource>,
    ) -> io::Result<Self> {
        let mut pool = Self::idle(workers, config, completion_max, clock);
        for index in 0..workers {
            pool.shared.lock().alive += 1;
            let shared = Arc::clone(&pool.shared);
            let thread = std::thread::Builder::new()
                .name(format!("cs-worker-{index}"))
                .spawn(move || work(&shared));
            match thread {
                Ok(thread) => pool.threads.push(thread),
                Err(error) => {
                    pool.shared.lock().alive -= 1;
                    // Dropping the pool stops the threads already started.
                    return Err(error);
                }
            }
        }
        Ok(pool)
    }

    /// A pool whose stages nothing runs until a worker takes them.
    fn idle(workers: usize, config: &PoolConfig, completion_max: usize, clock: Arc<dyn TimeSource>) -> Self {
        let state = State {
            workers,
            queue_max: config.task_queue_max as usize,
            inflight_limit: config.inflight_bytes(),
            completion_max,
            next_id: 0,
            queues: Default::default(),
            places: HashMap::new(),
            running: 0,
            running_background: 0,
            groups: HashMap::new(),
            done: Default::default(),
            refusals: Refusals::default(),
            alive: 0,
            closing: false,
        };
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                work: Condvar::new(),
                space: Condvar::new(),
                ready: Condvar::new(),
                inflight: AtomicU64::new(0),
                clock,
            }),
            threads: Vec::new(),
        }
    }

    /// The number of worker threads.
    pub fn workers(&self) -> usize {
        self.shared.lock().workers
    }

    /// Queues a task. Over `engine.task_queue_max` waiting tasks it is refused at once with
    /// [`TaskError::QueueFull`], which the owner treats as a failure (ENG-047).
    pub fn submit(&self, task: Task) -> Result<TaskId, TaskError> {
        self.shared.submit(task)
    }

    /// A handle that submits to this pool from any thread without owning it (ENG-042). The pool's owner still
    /// decides when it quits (ENG-131); after that the handle's submissions are refused.
    pub fn sender(&self) -> TaskSender {
        TaskSender {
            shared: Arc::downgrade(&self.shared),
        }
    }

    /// Cancels a task (ENG-046): a queued one is removed with its held data; a running one stops at its next stage
    /// boundary; a finished one is not delivered. Returns false when the task is unknown or already taken at F3.
    pub fn cancel(&self, id: TaskId) -> bool {
        self.shared.cancel(id)
    }

    /// Changes a task's sort key (ENG-044, ENT-022): a queued task moves at once; a running one takes the key into
    /// its next stage. Returns false when the task is no longer queued or running.
    pub fn rekey(&self, id: TaskId, key: u64) -> bool {
        let mut state = self.shared.lock();
        match state.places.get_mut(&id).map(|(_, place)| place) {
            Some(Place::Queued { .. }) => {
                if let Some(mut pending) = state.unqueue(id) {
                    pending.meta.key = key;
                    state.enqueue(pending);
                }
                true
            }
            Some(Place::Running { rekey }) => {
                *rekey = Some(key);
                true
            }
            Some(Place::Delivered) | None => false,
        }
    }

    /// Caps how many of `owner`'s tasks in `group` run at once; `None` lifts the cap (ENG-045). A task counts from
    /// the start of its first stage until it finishes; one beyond the cap stays queued.
    pub fn set_group_cap(&self, owner: Owner, group: u32, cap: Option<usize>) {
        self.shared.set_group_cap(owner, group, cap);
    }

    pub fn stats(&self) -> TaskStats {
        let state = self.shared.lock();
        self.shared.stats(&state)
    }
}

impl CompletionSource for TaskPool {
    type Item = Completion;

    fn try_next(&self) -> Option<Completion> {
        self.shared.next(None)
    }

    fn next_timeout(&self, timeout: Duration) -> Option<Completion> {
        self.shared.next(Some(
            Instant::now().checked_add(timeout).unwrap_or_else(Instant::now),
        ))
    }
}

impl Drop for TaskPool {
    /// Quit (ENG-131): queued tasks and waiting results are dropped; running stages get [`QUIT_GRACE`] to end, and
    /// a worker still busy after that is left behind.
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.closing = true;
        let queues = std::mem::take(&mut state.queues);
        let done = std::mem::take(&mut state.done);
        state.places.clear();
        drop(state);
        self.shared.work.notify_all();
        self.shared.space.notify_all();
        drop((queues, done));

        let deadline = Instant::now() + QUIT_GRACE;
        let mut state = self.shared.lock();
        while state.alive > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            state = self
                .shared
                .ready
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let alive = state.alive;
        drop(state);
        if alive > 0 {
            tracing::warn!(workers = alive, "workers still running at quit were left behind");
            return;
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
impl TaskPool {
    /// A pool with no threads: the test is the workers, through [`Self::begin`] and [`Self::end`].
    fn manual(
        workers: usize,
        config: &PoolConfig,
        completion_max: usize,
        clock: Arc<dyn TimeSource>,
    ) -> Self {
        Self::idle(workers, config, completion_max, clock)
    }

    /// A free worker takes the next stage.
    fn begin(&self) -> Option<Running> {
        let mut state = self.shared.lock();
        self.shared.begin(&mut state)
    }

    /// The worker runs the stage and ends it. A result that does not fit in the completion queue comes back, where a
    /// worker thread would wait.
    fn end(&self, running: Running) -> Result<(), Completion> {
        let (meta, next, charges) = run(running);
        let completion = self.shared.finish(meta, next);
        drop(charges);
        completion.map_or(Ok(()), |completion| self.shared.deliver(completion, false))
    }

    fn retry(&self, completion: Completion) -> Result<(), Completion> {
        self.shared.deliver(completion, false)
    }

    /// A pool with no threads for other modules' tests, whose stages run one at a time on [`Self::step`].
    pub(crate) fn stepped(workers: usize) -> Self {
        Self::manual(
            workers,
            &PoolConfig::default(),
            COMPLETION_QUEUE_MAX,
            Arc::new(cs_platform::clock::ManualClock::new()),
        )
    }

    /// Runs the next stage as a free worker would; false when none can start.
    pub(crate) fn step(&self) -> bool {
        let Some(running) = self.begin() else {
            return false;
        };
        let _ = self.end(running);
        true
    }
}

mod serial;

pub use serial::Serial;

#[cfg(test)]
mod tests;
