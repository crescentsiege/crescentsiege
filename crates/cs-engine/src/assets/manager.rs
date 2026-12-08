//! The asset manager: requests and handles, states, the load pipeline, failure reasons and charges (ENG-050 to
//! ENG-052, ENG-055, ENG-060).
//!
//! A [`Request`] names an asset ID, the kind the caller expects, a priority class, a sort key and optionally a
//! group, and returns a [`Handle`]: a counted reference to the asset's entry. Requests for the same ID and kind share
//! one entry. The entry's load is one pool task (ENG-043): resolving through the current release happens on the
//! frame thread from its in-memory index; a read stage reads, decompresses and verifies the stored blob; a prepare
//! stage runs the kind's [`Reader`]; and at F3 [`AssetManager::apply`] makes the entry `ready` or `failed`.
//!
//! The manager is frame-thread state (ENG-001): workers never touch an entry. They report through the pool's
//! completion queue, whose results the host passes to [`AssetManager::accept`], and through a channel that marks an
//! entry `loading` when its read starts. Every state change is applied, and listed, at F3 (ENG-051).
//!
//! A load can also fail outside a completion: a request that fails at once, or a held load whose submission is
//! refused at F3 or when a request raises it. Every entry that becomes `ready` or `failed`, however it does, is
//! queued once in the order it finished, and the next F3 tells its [`Handle::on_finish`] waiters after the
//! manager's lock is dropped, in that order. Waiters therefore run only on the frame thread, from F3 or from
//! `on_finish` itself for an entry already finished, and never inside a request.
//!
//! An entry whose last handle is dropped is unreferenced, and stays for its keep time: `assets.keep_s`, or longer
//! when a holder asked for longer ([`Request::keep_for`]); a failed entry has none (ENG-057). A new request in that
//! time takes it back without loading again; when the keep time ends the entry is released at F3 (ENG-062), and a
//! load released before it is ready is cancelled (ENG-046).
//!
//! Each budget has a size ([`AssetConfig`], ENG-061). At F3, when a budget's charge exceeds it, its unreferenced
//! entries are released, the longest unreferenced first, until it fits or none remain (ENG-064). When its referenced
//! charge alone exceeds it, its over-budget flag is set and a warning names it; while its charge is above 1.5 × the
//! budget, its `normal` and `low` loads stay queued. The manager holds at most `assets.max_entries` entries; a
//! request for a new entry beyond that fails with `limit` (ENG-065).
//!
//! A later request for an entry whose load has not started, more urgent than that load, raises the load to the
//! request's class and sort key; a load whose read has started keeps its own (Q-1648). A held load raised to
//! `blocking` or `high` goes ahead at once (ENG-065, Q-1652).

use std::{
    any::Any,
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fmt,
    marker::PhantomData,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use cs_pack_core::{AssetId, AssetKind, ReadAssetError, Resolver, Role};

use crate::tasks::{Completion, Next, Owner, Stage, Task, TaskClass, TaskError, TaskId, TaskSender};

/// The owner of asset loads in the pool (ENG-043).
pub const OWNER: Owner = Owner("assets");

/// How many failed asset IDs the statistics keep (ENG-121).
pub const FAILED_IDS: usize = 32;

/// Bytes in a MiB, the unit of the `memory.*_mib` keys.
pub const MIB: u64 = 1 << 20;

/// The shortest gap between two over-budget warnings of one budget, and between two `limit` lines (ENG-065).
pub const WARN_INTERVAL: Duration = Duration::from_secs(60);

/// An entry's state (ENG-051).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetState {
    Queued,
    Loading,
    Ready,
    Failed,
}

impl AssetState {
    pub const ALL: [Self; 4] = [Self::Queued, Self::Loading, Self::Ready, Self::Failed];

    pub fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    fn from_index(index: u8) -> Self {
        match index {
            0 => Self::Queued,
            1 => Self::Loading,
            2 => Self::Ready,
            _ => Self::Failed,
        }
    }

    fn finished(self) -> bool {
        matches!(self, Self::Ready | Self::Failed)
    }
}

/// Why a load failed (ENG-055).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reason {
    /// The ID is not in the release.
    Missing,
    /// The request's kind differs from the manifest's.
    Kind,
    /// An I/O error.
    Read,
    /// The stored or decompressed size is not the manifest's, or the stored size is over the limit.
    Size,
    /// The blob's hash is not the manifest's.
    Hash,
    /// The kind's reader refused the bytes.
    Invalid,
    /// A dependency cycle or a chain deeper than 16 (ENG-053).
    Dependency,
    /// The manager holds `assets.max_entries` entries (ENG-065).
    Limit,
    /// The task queue was full (ENG-047).
    QueueFull,
    /// A panic in a stage, or a result of the wrong type (ENG-049).
    Internal,
}

impl Reason {
    pub const ALL: [Self; 10] = [
        Self::Missing,
        Self::Kind,
        Self::Read,
        Self::Size,
        Self::Hash,
        Self::Invalid,
        Self::Dependency,
        Self::Limit,
        Self::QueueFull,
        Self::Internal,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Kind => "kind",
            Self::Read => "read",
            Self::Size => "size",
            Self::Hash => "hash",
            Self::Invalid => "invalid",
            Self::Dependency => "dependency",
            Self::Limit => "limit",
            Self::QueueFull => "queue_full",
            Self::Internal => "internal",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A load's failure: its reason and a detail naming what went wrong (ENG-055).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}: {detail}")]
pub struct Failure {
    pub reason: Reason,
    pub detail: String,
}

impl Failure {
    pub fn new(reason: Reason, detail: impl Into<String>) -> Self {
        Self {
            reason,
            detail: detail.into(),
        }
    }
}

impl From<TaskError> for Failure {
    fn from(error: TaskError) -> Self {
        let reason = match error {
            TaskError::QueueFull => Reason::QueueFull,
            TaskError::Internal(_) => Reason::Internal,
        };
        Self::new(reason, error.to_string())
    }
}

/// The memory budget an entry's charge counts against (ENG-060, ENG-061).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Budget {
    Texture,
    Mesh,
    Character,
    Terrain,
    Zone,
    Effect,
    Sound,
    Stream,
    Ui,
    Data,
    Renderer,
}

impl Budget {
    pub const ALL: [Self; 11] = [
        Self::Texture,
        Self::Mesh,
        Self::Character,
        Self::Terrain,
        Self::Zone,
        Self::Effect,
        Self::Sound,
        Self::Stream,
        Self::Ui,
        Self::Data,
        Self::Renderer,
    ];

    /// The budget's name, as its `memory.<name>_mib` key spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Texture => "texture",
            Self::Mesh => "mesh",
            Self::Character => "character",
            Self::Terrain => "terrain",
            Self::Zone => "zone",
            Self::Effect => "effect",
            Self::Sound => "sound",
            Self::Stream => "stream",
            Self::Ui => "ui",
            Self::Data => "data",
            Self::Renderer => "renderer",
        }
    }

    /// The budget a kind's entries count against (ENG-060). `music` is a stream; the renderer's own memory has no
    /// kind. `events` is a server kind the client never loads; as parsed data it would count as data.
    pub fn for_kind(kind: AssetKind) -> Self {
        match kind {
            AssetKind::Texture => Self::Texture,
            AssetKind::Mesh | AssetKind::Part => Self::Mesh,
            AssetKind::Skeleton | AssetKind::Animation | AssetKind::Character | AssetKind::Plug => {
                Self::Character
            }
            AssetKind::Terrain => Self::Terrain,
            AssetKind::Zone => Self::Zone,
            AssetKind::Effect => Self::Effect,
            AssetKind::Sound => Self::Sound,
            AssetKind::Music => Self::Stream,
            AssetKind::Layout | AssetKind::Font => Self::Ui,
            AssetKind::Table
            | AssetKind::Strings
            | AssetKind::Profile
            | AssetKind::Script
            | AssetKind::Environment
            | AssetKind::Raw
            | AssetKind::Events => Self::Data,
        }
    }

    /// The budget's default size in MiB (ENG-061); they add up to 4,000 MiB.
    pub fn default_mib(self) -> u32 {
        match self {
            Self::Texture => 1_536,
            Self::Mesh | Self::Renderer => 512,
            Self::Character | Self::Terrain | Self::Sound | Self::Data => 256,
            Self::Zone | Self::Effect | Self::Ui => 128,
            Self::Stream => 32,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// The manager's limits (ENG-140): the keep time (`assets.keep_s`, ENG-062), the entry limit
/// (`assets.max_entries`, ENG-065) and each budget's size (`memory.<budget>_mib`, ENG-061). The configuration's
/// ranges are checked where the keys are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetConfig {
    keep: Duration,
    max_entries: usize,
    budgets: [u64; 11],
}

impl Default for AssetConfig {
    fn default() -> Self {
        Self {
            keep: Self::DEFAULT_KEEP,
            max_entries: Self::DEFAULT_MAX_ENTRIES,
            budgets: Budget::ALL.map(|budget| u64::from(budget.default_mib()) * MIB),
        }
    }
}

impl AssetConfig {
    /// `assets.keep_s`'s default (ENG-062).
    pub const DEFAULT_KEEP: Duration = Duration::from_secs(10);
    /// `assets.max_entries`'s default (ENG-065).
    pub const DEFAULT_MAX_ENTRIES: usize = 131_072;

    /// How long an unreferenced entry stays at least (ENG-062).
    pub fn keep(&self) -> Duration {
        self.keep
    }

    pub fn with_keep(mut self, keep: Duration) -> Self {
        self.keep = keep;
        self
    }

    /// The most entries the manager holds (ENG-065).
    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    pub fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries;
        self
    }

    /// `budget`'s size in bytes (ENG-061).
    pub fn budget(&self, budget: Budget) -> u64 {
        self.budgets.get(budget.index()).copied().unwrap_or_default()
    }

    /// Sets `budget`'s size to `bytes`.
    pub fn with_budget(mut self, budget: Budget, bytes: u64) -> Self {
        if let Some(size) = self.budgets.get_mut(budget.index()) {
            *size = bytes;
        }
        self
    }
}

/// Every asset kind, in the manifest format's order (PKG-031).
pub const KINDS: [AssetKind; 21] = [
    AssetKind::Table,
    AssetKind::Strings,
    AssetKind::Font,
    AssetKind::Texture,
    AssetKind::Mesh,
    AssetKind::Skeleton,
    AssetKind::Animation,
    AssetKind::Character,
    AssetKind::Part,
    AssetKind::Plug,
    AssetKind::Terrain,
    AssetKind::Zone,
    AssetKind::Environment,
    AssetKind::Effect,
    AssetKind::Layout,
    AssetKind::Sound,
    AssetKind::Music,
    AssetKind::Profile,
    AssetKind::Script,
    AssetKind::Events,
    AssetKind::Raw,
];

/// A kind's place in [`KINDS`]. The match is exhaustive, so a kind added to the manifest format fails to compile
/// here until it is listed.
fn kind_index(kind: AssetKind) -> usize {
    match kind {
        AssetKind::Table => 0,
        AssetKind::Strings => 1,
        AssetKind::Font => 2,
        AssetKind::Texture => 3,
        AssetKind::Mesh => 4,
        AssetKind::Skeleton => 5,
        AssetKind::Animation => 6,
        AssetKind::Character => 7,
        AssetKind::Part => 8,
        AssetKind::Plug => 9,
        AssetKind::Terrain => 10,
        AssetKind::Zone => 11,
        AssetKind::Environment => 12,
        AssetKind::Effect => 13,
        AssetKind::Layout => 14,
        AssetKind::Sound => 15,
        AssetKind::Music => 16,
        AssetKind::Profile => 17,
        AssetKind::Script => 18,
        AssetKind::Events => 19,
        AssetKind::Raw => 20,
    }
}

/// Entry counts per kind and state, indexed by [`kind_index`] and [`AssetState`].
type KindCounts = [[usize; 4]; 21];

/// What resolving an ID through the current release gives (ENG-052).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    /// The manifest's kind; `None` for a source without a manifest (loose developer content), whose kinds are
    /// not checked.
    pub kind: Option<AssetKind>,
    /// The manifest `size`, when known before the read.
    pub size: Option<u64>,
}

/// The current release, as the manager resolves and reads it (ENG-052).
pub trait AssetSource: Send + Sync {
    /// The manifest's kind and size for `id`, from an in-memory index: no I/O. An ID the release does not have
    /// fails with [`Reason::Missing`].
    fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure>;

    /// Reads the stored blob, decompresses it into a buffer of exactly the manifest size and verifies its hash,
    /// refusing an asset over `max_bytes` (the kind reader's limit) with [`Reason::Invalid`]. Runs on a worker.
    fn read_asset(&self, id: &AssetId, max_bytes: u64) -> Result<Vec<u8>, Failure>;
}

/// A mounted release as an [`AssetSource`]: client and shared assets, through the resolver's index and its blob
/// store's checks.
#[derive(Debug, Clone)]
pub struct ReleaseSource(pub Arc<Resolver>);

impl AssetSource for ReleaseSource {
    fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
        // Server-only entries stay in the manifest even when their blobs were never downloaded.
        let asset = self
            .0
            .get(id)
            .filter(|asset| asset.entry().role != Role::Server)
            .ok_or_else(|| Failure::new(Reason::Missing, format!("{id} is not in the release")))?;
        Ok(Resolved {
            kind: Some(asset.entry().kind),
            size: Some(asset.entry().size),
        })
    }

    fn read_asset(&self, id: &AssetId, max_bytes: u64) -> Result<Vec<u8>, Failure> {
        let size = self.resolve(id)?.size.unwrap_or_default();
        if size > max_bytes {
            return Err(too_large(id, size, max_bytes));
        }
        self.0.read(id).map_err(|error| read_failure(id, error))
    }
}

/// A kind reader's refusal of an asset over its limit (ENG-055 `invalid`).
pub fn too_large(id: &AssetId, size: u64, max_bytes: u64) -> Failure {
    Failure::new(
        Reason::Invalid,
        format!("{id} is {size} bytes; the limit is {max_bytes}"),
    )
}

/// The reason for a release read's error (ENG-055). A blob whose compressed frame does not decode is damaged on disk
/// as a hash mismatch is, and the same repair (the launcher's "verify files") applies, so it fails with `hash`.
fn read_failure(id: &AssetId, error: ReadAssetError) -> Failure {
    use cs_pack_core::Error;

    let reason = match &error {
        ReadAssetError::NotFound(_) => Reason::Missing,
        ReadAssetError::Blob { source, .. } => match source {
            Error::Io(_) => Reason::Read,
            Error::LimitExceeded { .. } | Error::SizeMismatch { .. } | Error::StoredSizeMismatch { .. } => {
                Reason::Size
            }
            Error::HashMismatch { .. } | Error::InvalidFrame(_) => Reason::Hash,
            Error::Allocation(_) => Reason::Internal,
            _ => Reason::Read,
        },
        _ => Reason::Read,
    };
    Failure::new(reason, format!("{id}: {error}"))
}

/// A kind reader's output: the prepared value and the memory it owns, its charge (ENG-060).
#[derive(Debug)]
pub struct Prepared<T> {
    pub value: T,
    /// Bytes of CPU memory the value owns, plus the GPU memory its resources were allocated with.
    pub charge: u64,
}

type Prepare<T> = dyn Fn(&AssetId, Vec<u8>) -> Result<Prepared<T>, String> + Send + Sync;

/// A kind's reader: parses, validates and prepares an asset's bytes on a worker (ENG-052, ENG-060). Its error is the
/// validator's message, which fails the load with `invalid`. Every request of one kind uses one reader type.
pub struct Reader<T> {
    max_bytes: u64,
    prepare: Arc<Prepare<T>>,
}

impl<T> Clone for Reader<T> {
    fn clone(&self) -> Self {
        Self {
            max_bytes: self.max_bytes,
            prepare: Arc::clone(&self.prepare),
        }
    }
}

impl<T> fmt::Debug for Reader<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl<T> Reader<T> {
    /// A reader that refuses assets over `max_bytes` before reading them.
    pub fn new(
        max_bytes: u64,
        prepare: impl Fn(&AssetId, Vec<u8>) -> Result<Prepared<T>, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            max_bytes,
            prepare: Arc::new(prepare),
        }
    }
}

/// A request for an asset (ENG-050).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: AssetId,
    /// The kind the caller expects.
    pub kind: AssetKind,
    pub class: TaskClass,
    /// Smallest first within the class (ENG-044).
    pub key: u64,
    /// The pool group whose cap the load counts against (ENG-045).
    pub group: Option<u32>,
    /// How long the entry should stay once unreferenced, when longer than `assets.keep_s` (ENG-062).
    pub keep: Duration,
}

impl Request {
    /// A request with sort key 0, no group and the configured keep time.
    pub fn new(id: AssetId, kind: AssetKind, class: TaskClass) -> Self {
        Self {
            id,
            kind,
            class,
            key: 0,
            group: None,
            keep: Duration::ZERO,
        }
    }

    /// Asks for the entry to stay `keep` once unreferenced, if that is longer than `assets.keep_s` (ENG-062:
    /// ENT-026's `entities.keep_assets`, LAY-002's `linger`). The longest asked by the holders of the entry's
    /// referenced span wins.
    pub fn keep_for(mut self, keep: Duration) -> Self {
        self.keep = keep;
        self
    }

    pub fn key(mut self, key: u64) -> Self {
        self.key = key;
        self
    }

    pub fn group(mut self, group: u32) -> Self {
        self.group = Some(group);
        self
    }
}

/// An entry's state change, listed at the F3 that applied it (ENG-051).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: AssetId,
    pub kind: AssetKind,
    pub state: AssetState,
}

type Value = Arc<dyn Any + Send + Sync>;
type Waiter = Box<dyn FnOnce(Result<&Value, &Failure>) + Send>;

/// The part of an entry its handles read. Only the frame thread writes it, at F3 or when a request fails at once.
struct Cell {
    entry: u64,
    id: AssetId,
    kind: AssetKind,
    state: AtomicU8,
    value: OnceLock<Value>,
    failure: OnceLock<Failure>,
    waiters: Mutex<Vec<Waiter>>,
}

impl Cell {
    fn state(&self) -> AssetState {
        AssetState::from_index(self.state.load(Ordering::Acquire))
    }

    fn set_state(&self, state: AssetState) {
        self.state.store(state as u8, Ordering::Release);
    }

    fn waiters(&self) -> MutexGuard<'_, Vec<Waiter>> {
        self.waiters.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Calls the waiters of a finished entry. Called without the manager's lock, so a waiter may request.
    fn notify(&self) {
        let waiters = std::mem::take(&mut *self.waiters());
        for waiter in waiters {
            self.call(waiter);
        }
    }

    fn call(&self, waiter: Waiter) {
        match (self.value.get(), self.failure.get()) {
            (Some(value), _) => waiter(Ok(value)),
            (None, Some(failure)) => waiter(Err(failure)),
            (None, None) => {}
        }
    }
}

/// What every handle of one referenced span of an entry shares: dropping the last one tells the manager.
struct Holder {
    cell: Arc<Cell>,
    dropped: mpsc::Sender<u64>,
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.dropped.send(self.cell.entry);
    }
}

/// A counted reference to an entry (ENG-050). Clones count as one more holder; dropping the last makes the entry
/// unreferenced.
pub struct Handle<T> {
    holder: Arc<Holder>,
    _value: PhantomData<fn() -> T>,
}

impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        Self {
            holder: Arc::clone(&self.holder),
            _value: PhantomData,
        }
    }
}

impl<T> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cell = &self.holder.cell;
        f.debug_struct("Handle")
            .field("id", &cell.id)
            .field("kind", &cell.kind)
            .field("state", &cell.state())
            .finish()
    }
}

impl<T: Any + Send + Sync> Handle<T> {
    pub fn id(&self) -> &AssetId {
        &self.holder.cell.id
    }

    pub fn kind(&self) -> AssetKind {
        self.holder.cell.kind
    }

    /// The entry's state as of the last F3, or of the request when it failed at once (ENG-051).
    pub fn state(&self) -> AssetState {
        self.holder.cell.state()
    }

    /// The prepared asset, once ready.
    pub fn get(&self) -> Option<Arc<T>> {
        self.holder.cell.value.get().cloned()?.downcast::<T>().ok()
    }

    /// Why the load failed, once failed.
    pub fn failure(&self) -> Option<&Failure> {
        self.holder.cell.failure.get()
    }

    /// Calls `then` once, on the frame thread, when the entry becomes ready or fails: at the first F3 after it
    /// does, including when a request or F3 fails it without a completion, or at once when it already has. Nothing
    /// waits for it (ENG-051).
    pub fn on_finish(&self, then: impl FnOnce(Result<Arc<T>, Failure>) + Send + 'static) {
        let waiter: Waiter = Box::new(move |result| {
            then(match result {
                Ok(value) => Arc::clone(value)
                    .downcast::<T>()
                    .map_err(|_| Failure::new(Reason::Internal, "the asset is not of the asked type")),
                Err(failure) => Err(failure.clone()),
            });
        });
        let cell = &self.holder.cell;
        let mut waiters = cell.waiters();
        if cell.state().finished() {
            drop(waiters);
            cell.call(waiter);
        } else {
            waiters.push(waiter);
        }
    }
}

/// One budget's figures (ENG-121's memory group).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Charge {
    /// Bytes charged by the budget's entries that are ready.
    pub charge: u64,
    /// The part of it charged by referenced entries.
    pub referenced: u64,
}

/// The manager's figures for the statistics (ENG-121's assets and memory groups).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetStats {
    entries: KindCounts,
    failures: [u64; 10],
    failed_ids: Arc<[AssetId]>,
    charges: [Charge; 11],
    budgets: [u64; 11],
    over_budget: [bool; 11],
    evictions: u64,
}

impl Default for AssetStats {
    fn default() -> Self {
        Self::new(&AssetConfig::default())
    }
}

impl AssetStats {
    fn new(config: &AssetConfig) -> Self {
        Self {
            entries: [[0; 4]; 21],
            failures: [0; 10],
            failed_ids: Arc::from([]),
            charges: [Charge::default(); 11],
            budgets: config.budgets,
            over_budget: [false; 11],
            evictions: 0,
        }
    }

    /// Entries of `kind` in `state`.
    pub fn entries(&self, kind: AssetKind, state: AssetState) -> usize {
        self.entries
            .get(kind_index(kind))
            .and_then(|states| states.get(state.index()))
            .copied()
            .unwrap_or_default()
    }

    /// Loads failed with `reason` since start, later failures of an ID included.
    pub fn failures(&self, reason: Reason) -> u64 {
        self.failures.get(reason.index()).copied().unwrap_or_default()
    }

    /// The last [`FAILED_IDS`] asset IDs that failed, oldest first; an ID that fails again moves to the end.
    pub fn failed_ids(&self) -> &[AssetId] {
        &self.failed_ids
    }

    pub fn charge(&self, budget: Budget) -> Charge {
        self.charges.get(budget.index()).copied().unwrap_or_default()
    }

    /// `budget`'s size in bytes (ENG-061).
    pub fn budget(&self, budget: Budget) -> u64 {
        self.budgets.get(budget.index()).copied().unwrap_or_default()
    }

    /// Whether `budget`'s referenced entries alone exceeded it at the last F3 (ENG-065).
    pub fn over_budget(&self, budget: Budget) -> bool {
        self.over_budget.get(budget.index()).copied().unwrap_or_default()
    }

    /// Entries released over budget since start (ENG-064); entries whose keep time ended are not counted.
    pub fn evictions(&self) -> u64 {
        self.evictions
    }
}

/// The result a load's last stage gives the frame thread.
enum Outcome {
    Ready { value: Value, charge: u64 },
    Failed(Failure),
}

type Key = (AssetId, AssetKind);

/// When an entry became unreferenced: the F3 that noticed it, and its place in the order of drops (ENG-062,
/// ENG-064).
#[derive(Debug, Clone, Copy)]
struct Unreferenced {
    since: Duration,
    order: u64,
}

struct Slot {
    cell: Arc<Cell>,
    holder: Weak<Holder>,
    task: Option<TaskId>,
    charge: u64,
    /// `None` while a handle holds the entry.
    unreferenced: Option<Unreferenced>,
    /// The longest keep time asked by the requests of the entry's current referenced span (ENG-062).
    keep: Duration,
    /// The class and sort key of the entry's load: its first request's, or a later request's that raised it.
    class: TaskClass,
    key: u64,
}

impl Slot {
    fn referenced(&self) -> bool {
        self.unreferenced.is_none()
    }
}

/// A load held back while its budget's charge is above 1.5 × the budget (ENG-065): submitted at the first F3 that
/// finds the charge at or below it, or at once when a later request raises it to `blocking` or `high` (Q-1652).
struct Held {
    entry: u64,
    budget: Budget,
    task: Task,
}

struct Inner {
    tasks: TaskSender,
    source: Option<Arc<dyn AssetSource>>,
    config: AssetConfig,
    /// The frame time of the last F3.
    now: Duration,
    entries: HashMap<Key, Slot>,
    keys: HashMap<u64, Key>,
    loads: HashMap<TaskId, u64>,
    next_entry: u64,
    started: (mpsc::Sender<u64>, mpsc::Receiver<u64>),
    dropped: (mpsc::Sender<u64>, mpsc::Receiver<u64>),
    /// The unreferenced entries by drop order, the longest unreferenced first.
    unreferenced: BTreeMap<u64, u64>,
    next_drop: u64,
    held: Vec<Held>,
    inbox: VecDeque<Completion>,
    /// The entries that became `ready` or `failed` since the last F3, in the order they did, whatever made them:
    /// a completion, a request that failed at once, or a held load whose submission was refused. F3 tells their
    /// waiters once the lock is dropped (ENG-051).
    finished: Vec<Arc<Cell>>,
    pending: Vec<Change>,
    changed: Vec<Change>,
    stats: AssetStats,
    failed_ids: VecDeque<AssetId>,
    logged: HashSet<AssetId>,
    /// Per budget: whether the current crossing was warned about, and when the last warning was (ENG-065).
    warned: [bool; 11],
    last_warning: [Option<Duration>; 11],
    /// Over-budget warnings logged per budget, and `limit` lines logged.
    warnings: [u64; 11],
    limit_lines: u64,
    /// Requests refused with `limit` since the last `limit` line, and when that line was.
    limit_refused: u64,
    last_limit_line: Option<Duration>,
}

impl Inner {
    fn count(&mut self, kind: AssetKind, state: AssetState, add: bool) {
        if let Some(count) = self
            .stats
            .entries
            .get_mut(kind_index(kind))
            .and_then(|states| states.get_mut(state.index()))
        {
            *count = if add {
                count.saturating_add(1)
            } else {
                count.saturating_sub(1)
            };
        }
    }

    fn charge_mut(&mut self, kind: AssetKind) -> Option<&mut Charge> {
        self.stats.charges.get_mut(Budget::for_kind(kind).index())
    }

    /// Moves `entry` to `state`, counting and listing the change.
    fn set_state(&mut self, cell: &Cell, state: AssetState) {
        let before = cell.state();
        if before == state {
            return;
        }
        self.count(cell.kind, before, false);
        self.count(cell.kind, state, true);
        cell.set_state(state);
        self.pending.push(Change {
            id: cell.id.clone(),
            kind: cell.kind,
            state,
        });
    }

    /// Counts a failure and keeps its ID among the last failed (ENG-055, ENG-121).
    fn note_failure(&mut self, id: &AssetId, reason: Reason) {
        if let Some(count) = self.stats.failures.get_mut(reason.index()) {
            *count = count.saturating_add(1);
        }
        self.failed_ids.retain(|failed| failed != id);
        if self.failed_ids.len() == FAILED_IDS {
            self.failed_ids.pop_front();
        }
        self.failed_ids.push_back(id.clone());
        self.stats.failed_ids = self.failed_ids.iter().cloned().collect();
    }

    /// Fails `cell` with `failure`: counted, kept among the last failed IDs, logged the first time its ID fails
    /// this session (ENG-055), and queued so that the next F3 tells its waiters (ENG-051).
    fn fail(&mut self, cell: &Arc<Cell>, failure: Failure) {
        self.note_failure(&cell.id, failure.reason);
        if self.logged.insert(cell.id.clone()) {
            let Failure { reason, detail } = &failure;
            if *reason == Reason::Hash {
                tracing::warn!(
                    asset = %cell.id,
                    kind = %cell.kind,
                    %reason,
                    %detail,
                    "asset could not load; the launcher's verify files can repair damaged content"
                );
            } else {
                tracing::warn!(asset = %cell.id, kind = %cell.kind, %reason, %detail, "asset could not load");
            }
        }
        let _ = cell.failure.set(failure);
        self.set_state(cell, AssetState::Failed);
        self.finished.push(Arc::clone(cell));
    }

    /// A request for a new entry beyond `assets.max_entries` (ENG-065): a failed handle with no entry, counted as a
    /// `limit` failure. Refusals are logged at most once per [`WARN_INTERVAL`], each line with the count since the
    /// last.
    fn refuse_over_limit(&mut self, request: &Request) -> Arc<Cell> {
        let entry = self.next_entry;
        self.next_entry += 1;
        let max_entries = self.config.max_entries;
        let failure = Failure::new(
            Reason::Limit,
            format!(
                "{}: the asset manager holds its limit of {max_entries} entries",
                request.id
            ),
        );
        self.note_failure(&request.id, Reason::Limit);
        self.limit_refused = self.limit_refused.saturating_add(1);
        if self
            .last_limit_line
            .is_none_or(|last| self.now.saturating_sub(last) >= WARN_INTERVAL)
        {
            tracing::warn!(
                refused = self.limit_refused,
                max_entries,
                asset = %request.id,
                "asset requests refused: the manager holds assets.max_entries entries"
            );
            self.limit_refused = 0;
            self.last_limit_line = Some(self.now);
            self.limit_lines += 1;
        }
        let cell = Cell {
            entry,
            id: request.id.clone(),
            kind: request.kind,
            state: AtomicU8::new(AssetState::Failed as u8),
            value: OnceLock::new(),
            failure: OnceLock::new(),
            waiters: Mutex::new(Vec::new()),
        };
        let _ = cell.failure.set(failure);
        Arc::new(cell)
    }

    /// Marks the entries whose last handle was dropped as unreferenced (ENG-050), in the order of the drops.
    fn note_drops(&mut self) {
        while let Ok(entry) = self.dropped.1.try_recv() {
            let Some(key) = self.keys.get(&entry) else {
                continue;
            };
            let Some(slot) = self.entries.get_mut(key) else {
                continue;
            };
            if slot.holder.strong_count() > 0 || !slot.referenced() {
                continue;
            }
            let order = self.next_drop;
            self.next_drop += 1;
            slot.unreferenced = Some(Unreferenced {
                since: self.now,
                order,
            });
            let (kind, charge) = (slot.cell.kind, slot.charge);
            if let Some(budget) = self.charge_mut(kind) {
                budget.referenced = budget.referenced.saturating_sub(charge);
            }
            self.unreferenced.insert(order, entry);
        }
    }

    /// An unreferenced entry's keep time (ENG-062): the longest of `assets.keep_s` and what its holders asked; a
    /// failed entry has none (ENG-057).
    fn keep_time(&self, slot: &Slot) -> Duration {
        if slot.cell.state() == AssetState::Failed {
            Duration::ZERO
        } else {
            self.config.keep.max(slot.keep)
        }
    }

    /// Releases the unreferenced entries whose keep time has ended (ENG-062).
    fn release_expired(&mut self) {
        let expired: Vec<u64> = self
            .unreferenced
            .values()
            .copied()
            .filter(|entry| {
                self.keys
                    .get(entry)
                    .and_then(|key| self.entries.get(key))
                    .and_then(|slot| Some((slot.unreferenced?, slot)))
                    .is_none_or(|(unreferenced, slot)| {
                        self.now.saturating_sub(unreferenced.since) >= self.keep_time(slot)
                    })
            })
            .collect();
        for entry in expired {
            self.release(entry);
        }
    }

    /// Releases an unreferenced entry, cancelling its load (ENG-046) and dropping it from the held loads. Returns
    /// whether it was released; a referenced entry is not.
    fn release(&mut self, entry: u64) -> bool {
        let Some(key) = self.keys.get(&entry).cloned() else {
            self.unreferenced.retain(|_, unreferenced| *unreferenced != entry);
            return false;
        };
        let Some(unreferenced) = self.entries.get(&key).and_then(|slot| slot.unreferenced) else {
            return false;
        };
        let Some(slot) = self.entries.remove(&key) else {
            return false;
        };
        self.keys.remove(&entry);
        self.unreferenced.remove(&unreferenced.order);
        self.held.retain(|held| held.entry != entry);
        if let Some(task) = slot.task {
            self.loads.remove(&task);
            self.tasks.cancel(task);
        }
        let kind = slot.cell.kind;
        self.count(kind, slot.cell.state(), false);
        if let Some(budget) = self.charge_mut(kind) {
            budget.charge = budget.charge.saturating_sub(slot.charge);
        }
        true
    }

    /// ENG-064: releases each over-budget kind's unreferenced entries, the longest unreferenced first and whatever
    /// their keep times, until it is within its budget or none remain.
    fn evict(&mut self) {
        for budget in Budget::ALL {
            let size = self.config.budget(budget);
            if self.stats.charge(budget).charge <= size {
                continue;
            }
            let candidates: Vec<u64> = self
                .unreferenced
                .values()
                .copied()
                .filter(|entry| {
                    self.keys
                        .get(entry)
                        .is_some_and(|(_, kind)| Budget::for_kind(*kind) == budget)
                })
                .collect();
            for entry in candidates {
                if self.stats.charge(budget).charge <= size {
                    break;
                }
                if self.release(entry) {
                    self.stats.evictions = self.stats.evictions.saturating_add(1);
                }
            }
        }
    }

    /// Whether `budget`'s `normal` and `low` loads stay queued: its charge is above 1.5 × the budget (ENG-065).
    fn holds(&self, budget: Budget) -> bool {
        let charge = u128::from(self.stats.charge(budget).charge);
        charge * 2 > u128::from(self.config.budget(budget)) * 3
    }

    /// Submits the held loads whose budget no longer holds them, in the order they were requested.
    fn submit_held(&mut self) {
        let mut kept = Vec::new();
        for held in std::mem::take(&mut self.held) {
            if self.holds(held.budget) {
                kept.push(held);
                continue;
            }
            match self.tasks.submit(held.task) {
                Ok(task) => self.started_load(held.entry, task),
                Err(error) => {
                    if let Some(cell) = self.cell(held.entry) {
                        self.fail(&cell, error.into());
                    }
                }
            }
        }
        self.held = kept;
    }

    /// Q-1648: a later request more urgent than `entry`'s load (a higher class, or the same class and a smaller sort
    /// key) raises a load that has not started to the request's class and key; a load whose read has started, and a
    /// finished entry, keep their own. A held load raised to `blocking` or `high` is submitted at once, since those
    /// classes are not held (ENG-065, Q-1652); one raised to `normal` stays held, in its place, while its budget holds
    /// it.
    fn raise(&mut self, entry: u64, class: TaskClass, key: u64) {
        let Some(slot_key) = self.keys.get(&entry).cloned() else {
            return;
        };
        let Some((current, task)) = self
            .entries
            .get(&slot_key)
            .map(|slot| ((slot.class, slot.key), slot.task))
        else {
            return;
        };
        if (class, key) >= current {
            return;
        }
        let raised = if let Some(index) = self.held.iter().position(|held| held.entry == entry) {
            let mut held = self.held.remove(index);
            held.task = held.task.class(class).key(key);
            if matches!(class, TaskClass::Normal | TaskClass::Low) && self.holds(held.budget) {
                self.held.insert(index, held);
            } else {
                match self.tasks.submit(held.task) {
                    Ok(task) => self.started_load(entry, task),
                    Err(error) => {
                        if let Some(cell) = self.cell(entry) {
                            self.fail(&cell, error.into());
                        }
                    }
                }
            }
            true
        } else {
            task.is_some_and(|task| self.tasks.raise(task, class, key))
        };
        if raised && let Some(slot) = self.entries.get_mut(&slot_key) {
            slot.class = class;
            slot.key = key;
        }
    }

    fn cell(&self, entry: u64) -> Option<Arc<Cell>> {
        self.keys
            .get(&entry)
            .and_then(|key| self.entries.get(key))
            .map(|slot| Arc::clone(&slot.cell))
    }

    /// Records `task` as `entry`'s load.
    fn started_load(&mut self, entry: u64, task: TaskId) {
        let Some(key) = self.keys.get(&entry) else {
            return;
        };
        if let Some(slot) = self.entries.get_mut(key) {
            slot.task = Some(task);
        }
        self.loads.insert(task, entry);
    }

    /// ENG-065: sets each budget's over-budget flag while its referenced entries alone exceed it, and warns once per
    /// crossing, at most once per [`WARN_INTERVAL`].
    fn check_budgets(&mut self) {
        for budget in Budget::ALL {
            let index = budget.index();
            let size = self.config.budget(budget);
            let Charge { charge, referenced } = self.stats.charge(budget);
            let over = referenced > size;
            if let Some(flag) = self.stats.over_budget.get_mut(index) {
                *flag = over;
            }
            let (Some(warned), Some(last)) = (self.warned.get_mut(index), self.last_warning.get_mut(index))
            else {
                continue;
            };
            if !over {
                *warned = false;
                continue;
            }
            if *warned || last.is_some_and(|last| self.now.saturating_sub(last) < WARN_INTERVAL) {
                continue;
            }
            *warned = true;
            *last = Some(self.now);
            if let Some(count) = self.warnings.get_mut(index) {
                *count += 1;
            }
            tracing::warn!(
                budget = budget.name(),
                charge,
                referenced,
                budget_bytes = size,
                "asset memory over budget: the referenced entries alone exceed it"
            );
        }
    }

    fn mark_started(&mut self) {
        while let Ok(entry) = self.started.1.try_recv() {
            let Some(cell) = self.cell(entry) else {
                continue;
            };
            if cell.state() == AssetState::Queued {
                self.set_state(&cell, AssetState::Loading);
            }
        }
    }

    /// Applies one finished load, queueing its entry so that this F3 tells its waiters.
    fn finish(&mut self, completion: Completion) {
        let Some(entry) = self.loads.remove(&completion.id()) else {
            return;
        };
        let Some(key) = self.keys.get(&entry).cloned() else {
            return;
        };
        let outcome = completion
            .into_result::<Outcome>()
            .unwrap_or_else(|error| Outcome::Failed(error.into()));
        let Some(slot) = self.entries.get_mut(&key) else {
            return;
        };
        slot.task = None;
        let cell = Arc::clone(&slot.cell);
        match outcome {
            Outcome::Ready { value, charge } => {
                slot.charge = charge;
                let referenced = slot.referenced();
                if let Some(budget) = self.charge_mut(cell.kind) {
                    budget.charge = budget.charge.saturating_add(charge);
                    if referenced {
                        budget.referenced = budget.referenced.saturating_add(charge);
                    }
                }
                let _ = cell.value.set(value);
                self.set_state(&cell, AssetState::Ready);
                self.finished.push(cell);
            }
            Outcome::Failed(failure) => self.fail(&cell, failure),
        }
    }
}

/// The client's asset manager (ENG-050). Clones share one manager; it lives on the frame thread.
#[derive(Clone)]
pub struct AssetManager {
    inner: Arc<Mutex<Inner>>,
}

impl fmt::Debug for AssetManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock();
        f.debug_struct("AssetManager")
            .field("entries", &inner.entries.len())
            .field("source", &inner.source.is_some())
            .field("config", &inner.config)
            .finish_non_exhaustive()
    }
}

impl AssetManager {
    /// A manager with the default limits whose loads run on `tasks`' pool, with no release mounted yet: requests
    /// fail with `missing` until [`Self::set_source`].
    pub fn new(tasks: TaskSender) -> Self {
        Self::with_config(tasks, AssetConfig::default())
    }

    /// A manager with `config`'s keep time, entry limit and budgets (ENG-061, ENG-062, ENG-065).
    pub fn with_config(tasks: TaskSender, config: AssetConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                tasks,
                source: None,
                config,
                now: Duration::ZERO,
                entries: HashMap::new(),
                keys: HashMap::new(),
                loads: HashMap::new(),
                next_entry: 0,
                started: mpsc::channel(),
                dropped: mpsc::channel(),
                unreferenced: BTreeMap::new(),
                next_drop: 0,
                held: Vec::new(),
                inbox: VecDeque::new(),
                finished: Vec::new(),
                pending: Vec::new(),
                changed: Vec::new(),
                stats: AssetStats::new(&config),
                failed_ids: VecDeque::new(),
                logged: HashSet::new(),
                warned: [false; 11],
                last_warning: [None; 11],
                warnings: [0; 11],
                limit_lines: 0,
                limit_refused: 0,
                last_limit_line: None,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The manager's limits.
    pub fn config(&self) -> AssetConfig {
        self.lock().config
    }

    /// The release that new loads resolve and read through (ENG-052). Entries already loaded stay.
    pub fn set_source(&self, source: Arc<dyn AssetSource>) {
        self.lock().source = Some(source);
    }

    /// Requests an asset (ENG-050): the entry for the same ID and kind if there is one, else a new entry whose load
    /// is queued on the pool with the request's class, sort key and group. An ID the release lacks, a kind other
    /// than the manifest's, an asset over the reader's limit, a refused submission and a new entry beyond
    /// `assets.max_entries` fail at once. A `normal` or `low` load whose budget's charge is above 1.5 × the budget
    /// stays queued until it is not (ENG-065). A later request for an entry whose load has not started raises the
    /// load to its class and sort key when it is more urgent; a load that has started keeps its own (Q-1648), and a
    /// held load raised to `blocking` or `high` goes ahead (Q-1652). A failure here is not told to waiters inside
    /// the request: the waiters of the entry's other handles are told at the next F3 (ENG-051).
    pub fn request<T: Any + Send + Sync>(&self, request: Request, reader: &Reader<T>) -> Handle<T> {
        let mut inner = self.lock();
        let key = (request.id.clone(), request.kind);
        let dropped = inner.dropped.0.clone();
        if let Some(slot) = inner.entries.get_mut(&key) {
            let entry = slot.cell.entry;
            let holder = slot.holder.upgrade().unwrap_or_else(|| {
                let holder = Arc::new(Holder {
                    cell: Arc::clone(&slot.cell),
                    dropped,
                });
                slot.holder = Arc::downgrade(&holder);
                holder
            });
            // Taken back within its keep time: referenced again, without a load (ENG-062).
            let taken_back = slot.unreferenced.take().map(|unreferenced| {
                slot.keep = request.keep;
                (unreferenced.order, slot.cell.kind, slot.charge)
            });
            if taken_back.is_none() {
                slot.keep = slot.keep.max(request.keep);
            }
            if let Some((order, kind, charge)) = taken_back {
                inner.unreferenced.remove(&order);
                if let Some(budget) = inner.charge_mut(kind) {
                    budget.referenced = budget.referenced.saturating_add(charge);
                }
            }
            inner.raise(entry, request.class, request.key);
            return Handle {
                holder,
                _value: PhantomData,
            };
        }
        if inner.entries.len() >= inner.config.max_entries {
            let cell = inner.refuse_over_limit(&request);
            return Handle {
                holder: Arc::new(Holder { cell, dropped }),
                _value: PhantomData,
            };
        }
        let entry = inner.next_entry;
        inner.next_entry += 1;
        let cell = Arc::new(Cell {
            entry,
            id: request.id.clone(),
            kind: request.kind,
            state: AtomicU8::new(AssetState::Queued as u8),
            value: OnceLock::new(),
            failure: OnceLock::new(),
            waiters: Mutex::new(Vec::new()),
        });
        let holder = Arc::new(Holder {
            cell: Arc::clone(&cell),
            dropped,
        });
        inner.entries.insert(
            key.clone(),
            Slot {
                cell: Arc::clone(&cell),
                holder: Arc::downgrade(&holder),
                task: None,
                charge: 0,
                unreferenced: None,
                keep: request.keep,
                class: request.class,
                key: request.key,
            },
        );
        inner.keys.insert(entry, key);
        inner.count(request.kind, AssetState::Queued, true);
        let budget = Budget::for_kind(request.kind);
        let held = matches!(request.class, TaskClass::Normal | TaskClass::Low) && inner.holds(budget);
        let queued = Self::load(&inner, &request, entry, reader).and_then(|task| {
            if held {
                inner.held.push(Held { entry, budget, task });
                return Ok(None);
            }
            inner.tasks.submit(task).map(Some).map_err(Failure::from)
        });
        match queued {
            Ok(Some(task)) => inner.started_load(entry, task),
            Ok(None) => {}
            Err(failure) => inner.fail(&cell, failure),
        }
        Handle {
            holder,
            _value: PhantomData,
        }
    }

    /// Resolves `request` and builds its load: a read stage, then a prepare stage (ENG-043, ENG-052).
    fn load<T: Any + Send + Sync>(
        inner: &Inner,
        request: &Request,
        entry: u64,
        reader: &Reader<T>,
    ) -> Result<Task, Failure> {
        let id = &request.id;
        let source = inner
            .source
            .clone()
            .ok_or_else(|| Failure::new(Reason::Missing, format!("{id}: no release is mounted")))?;
        let resolved = source.resolve(id)?;
        if let Some(kind) = resolved.kind
            && kind != request.kind
        {
            return Err(Failure::new(
                Reason::Kind,
                format!("{id} is {kind}, expected {}", request.kind),
            ));
        }
        if let Some(size) = resolved.size
            && size > reader.max_bytes
        {
            return Err(too_large(id, size, reader.max_bytes));
        }
        let started = inner.started.0.clone();
        let reader = reader.clone();
        let read_id = id.clone();
        let stage = Stage::read(resolved.size.unwrap_or_default(), move || {
            let _ = started.send(entry);
            match source.read_asset(&read_id, reader.max_bytes) {
                Ok(bytes) => {
                    let held = bytes.len() as u64;
                    Next::then(Stage::new(move || prepare(&reader, &read_id, bytes))).holding(held)
                }
                Err(failure) => Next::done(Outcome::Failed(failure)),
            }
        });
        let mut task =
            Task::new(OWNER, request.class, format!("{} {id}", request.kind), stage).key(request.key);
        if let Some(group) = request.group {
            task = task.group(group);
        }
        Ok(task)
    }

    /// Takes a finished task of the pool if it is one of the manager's loads, to apply at the next F3; any other
    /// owner's completion is returned. The host calls it for each completion it drains.
    pub fn accept(&self, completion: Completion) -> Option<Completion> {
        if completion.owner() != OWNER {
            return Some(completion);
        }
        self.lock().inbox.push_back(completion);
        None
    }

    /// F3 at frame time `now` (ENG-048, ENG-051, ENG-062 to ENG-065): marks the loads whose read started as
    /// `loading`; releases the unreferenced entries whose keep time has ended, cancelling their loads; applies
    /// finished loads in completion order until `budget` has been spent (the first is applied whatever its cost);
    /// evicts over budget; submits the held loads their budgets now allow; sets the over-budget flags; then lists
    /// every change since the last F3 and, once the lock is dropped, tells the waiters of every entry that finished
    /// since the last F3, in the order they finished: by a completion, by a request that failed at once, or by a held
    /// load whose submission was refused (ENG-051).
    pub fn apply(&self, now: Duration, budget: Duration) {
        let start = Instant::now();
        let finished = {
            let mut inner = self.lock();
            inner.now = inner.now.max(now);
            inner.mark_started();
            inner.note_drops();
            inner.release_expired();
            while let Some(completion) = inner.inbox.pop_front() {
                inner.finish(completion);
                if start.elapsed() >= budget {
                    break;
                }
            }
            inner.evict();
            inner.submit_held();
            inner.check_budgets();
            inner.changed = std::mem::take(&mut inner.pending);
            std::mem::take(&mut inner.finished)
        };
        for cell in finished {
            cell.notify();
        }
    }

    /// The entries that changed state up to the last F3, in the order they changed (ENG-051).
    pub fn changed(&self) -> Vec<Change> {
        self.lock().changed.clone()
    }

    /// Whether `id` as `kind` has an entry, referenced or unreferenced within its keep time.
    pub fn contains(&self, id: &AssetId, kind: AssetKind) -> bool {
        self.lock().entries.contains_key(&(id.clone(), kind))
    }

    /// Whether the entry for `id` as `kind` is unreferenced: it exists and no handle holds it (ENG-050).
    pub fn is_unreferenced(&self, id: &AssetId, kind: AssetKind) -> bool {
        let mut inner = self.lock();
        inner.note_drops();
        inner
            .entries
            .get(&(id.clone(), kind))
            .is_some_and(|slot| !slot.referenced())
    }

    /// The figures for the statistics (ENG-121). Never waits for a worker: no worker takes the manager's lock.
    pub fn stats(&self) -> AssetStats {
        let mut inner = self.lock();
        inner.note_drops();
        inner.stats.clone()
    }
}

/// The prepare stage: the kind's reader on the read bytes (ENG-052, ENG-060).
fn prepare<T: Any + Send + Sync>(reader: &Reader<T>, id: &AssetId, bytes: Vec<u8>) -> Next {
    match (reader.prepare)(id, bytes) {
        Ok(Prepared { value, charge }) => {
            let value: Value = Arc::new(value);
            Next::done(Outcome::Ready { value, charge }).holding(charge)
        }
        Err(message) => Next::done(Outcome::Failed(Failure::new(
            Reason::Invalid,
            format!("{id}: {message}"),
        ))),
    }
}

#[cfg(test)]
pub(crate) mod tests;
