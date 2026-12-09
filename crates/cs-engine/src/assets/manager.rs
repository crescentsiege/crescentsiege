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
//! A load can also fail outside a completion: a request that fails at once (`limit` included), or a held load whose
//! submission is refused at F3 or when a request raises it. Every entry that becomes `ready` or `failed`, however it
//! does, is queued once in the order it finished, and the next F3 lists it and tells its [`Handle::on_finish`] waiters
//! after the manager's lock is dropped, in that order; a waiter registered before that F3 waits for it (Q-1653).
//! Waiters therefore run only on the frame thread, from F3 or from `on_finish` itself for an entry an F3 has already
//! told, and never inside a request.
//!
//! An entry whose last handle is dropped is unreferenced, and stays for its keep time: `assets.keep_s`, or longer
//! when a holder asked for longer ([`Request::keep_for`]); a failed entry has none, except a failed `sound` entry
//! (ENG-057). A new request in that time takes it back without loading again; when the keep time ends the entry is
//! released at F3 (ENG-062), and a load released before it is ready is cancelled (ENG-046).
//!
//! An entry's charge counts against its kind's budget, except an asset prepared for streaming ([`Request::streamed`]:
//! music and ambience streams), which is an entry of its own, apart from the whole asset of the same ID and kind, and
//! counts against `stream` whatever its kind (ENG-060).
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
//!
//! An **external** entry ([`AssetManager::request_external`]) is one whose result its holder applies: cs-render's
//! texture and mesh caches upload textures and meshes within the frame's upload budget and report each one's end
//! ([`AssetManager::finish_external`]), applied at the next F3. Such an entry is shared, held, kept, charged, evicted
//! and counted as any other; what keeps its resources alive (a [`Keeper`]: the texture's slot, with its GPU texture,
//! or the mesh's, with its GPU buffers) is dropped on the frame thread when the entry is released (ENG-062). Its
//! load, the cache's job that reads and prepares it, is handed to the manager ([`AssetManager::load_external`]) and
//! runs as a pool task of the entry's class and sort key like any other load (ENG-042): it marks the entry `loading`
//! when its read starts (ENG-051), is held back over 1.5 × its budget and raised by a more urgent request (ENG-065,
//! Q-1648, Q-1652), and is cancelled when its entry is released before it starts (ENG-046). A request refused with
//! `limit` has no entry, so its load is never handed over: the cache fails it unread. A more urgent request records
//! its class on the entry whether or not its load has started (ENG-067).
//!
//! An asset that names other assets requests them as its dependencies ([`Request::dependency_of`], ENG-053): each
//! such request has the parent entry's class, and the manager records which entry names which until either is
//! released. A request that would close a dependency cycle (an asset naming itself, directly or through its
//! dependencies) or put an asset deeper than [`MAX_DEPENDENCY_DEPTH`] below a root is refused: its handle fails with
//! `dependency` and has no entry, so no entry ever holds itself. Every entry on such a cycle that has not finished
//! fails with `dependency` too; a chain too deep fails only the refused request. Any other failure of a dependency
//! does not fail its parent: the parent's holder shows the dependency's stand-in (ENG-056).
//!
//! [`AssetManager::release_unreferenced`] releases every unreferenced entry at once, whatever its keep time: the
//! client calls it on entering a zone, once the new zone set is requested, and on leaving the world (ENG-075,
//! ENG-076).

use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fmt,
    marker::PhantomData,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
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

/// The deepest chain of dependencies an asset may have (ENG-053): a root asset, its dependencies at depth 1, theirs
/// at depth 2, and so on to depth 16. A request that would put a dependency at depth 17 is refused with `dependency`.
pub const MAX_DEPENDENCY_DEPTH: usize = 16;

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
    /// The stored or decompressed size is not the manifest's.
    Size,
    /// The blob's hash is not the manifest's.
    Hash,
    /// The kind's reader refused the bytes.
    Invalid,
    /// A dependency cycle or a chain deeper than 16 (ENG-053).
    Dependency,
    /// The manager holds `assets.max_entries` entries (ENG-065), or the asset is over PKG-073's largest-asset size
    /// ([`AssetConfig::max_asset_bytes`]), whatever its kind (Q-1657).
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

    /// The budget a kind's entries count against (ENG-060). `music` is a stream, and so is any asset requested
    /// for streaming ([`Request::budget`]); the renderer's own memory has no kind. `events` is a server kind the client never loads; as parsed data it would count as data.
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
/// (`assets.max_entries`, ENG-065), each budget's size (`memory.<budget>_mib`, ENG-061) and the largest asset read
/// (`assets.max_asset_mib`, PKG-073, Q-1657). The configuration's ranges are checked where the keys are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetConfig {
    keep: Duration,
    max_entries: usize,
    budgets: [u64; 11],
    max_asset_bytes: u64,
}

impl Default for AssetConfig {
    fn default() -> Self {
        Self {
            keep: Self::DEFAULT_KEEP,
            max_entries: Self::DEFAULT_MAX_ENTRIES,
            budgets: Budget::ALL.map(|budget| u64::from(budget.default_mib()) * MIB),
            max_asset_bytes: Self::DEFAULT_MAX_ASSET_BYTES,
        }
    }
}

impl AssetConfig {
    /// `assets.keep_s`'s default (ENG-062).
    pub const DEFAULT_KEEP: Duration = Duration::from_secs(10);
    /// `assets.max_entries`'s default (ENG-065).
    pub const DEFAULT_MAX_ENTRIES: usize = 131_072;
    /// PKG-073's default largest asset, 256 MiB uncompressed: the release's own limit (cs-pack-core's `Limits`).
    pub const DEFAULT_MAX_ASSET_BYTES: u64 = 256 * MIB;

    /// The largest asset any kind reads (PKG-073, Q-1657): a larger one fails with `limit` before it is read
    /// (ENG-055).
    pub fn max_asset_bytes(&self) -> u64 {
        self.max_asset_bytes
    }

    pub fn with_max_asset_bytes(mut self, bytes: u64) -> Self {
        self.max_asset_bytes = bytes;
        self
    }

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
    /// refusing an asset over `max_bytes` (PKG-073's largest asset, [`ReadLimit`]) with [`Reason::Limit`] before
    /// reading it. Runs on a worker.
    fn read_asset(&self, id: &AssetId, max_bytes: u64) -> Result<Vec<u8>, Failure>;
}

/// PKG-073's largest asset as the readers that run outside the manager's pool see it (Q-1657): the texture and mesh
/// caches' byte loaders and the parts' reads, which share it with the manager's own reads. A host whose manager is
/// attached later sets it then ([`AssetManager::read_limit`]); until then it is PKG-073's default. Read on workers
/// without a lock.
#[derive(Debug, Clone)]
pub struct ReadLimit(Arc<AtomicU64>);

impl Default for ReadLimit {
    fn default() -> Self {
        Self::new(AssetConfig::DEFAULT_MAX_ASSET_BYTES)
    }
}

impl ReadLimit {
    pub fn new(bytes: u64) -> Self {
        Self(Arc::new(AtomicU64::new(bytes)))
    }

    /// The largest asset read now.
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Makes `bytes` the largest asset read from now on, for every reader sharing this limit.
    pub fn set(&self, bytes: u64) {
        self.0.store(bytes, Ordering::Relaxed);
    }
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

/// The refusal of an asset over PKG-073's largest-asset size, the same for every kind (ENG-055 `limit`, Q-1657).
pub fn too_large(id: &AssetId, size: u64, max_bytes: u64) -> Failure {
    Failure::new(
        Reason::Limit,
        format!("{id} is {size} bytes; the largest asset read is {max_bytes}"),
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
            // PKG-073's largest asset, refused by the store before it is read (Q-1657).
            Error::LimitExceeded {
                limit: cs_pack_core::Limit::AssetSize,
                ..
            } => Reason::Limit,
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
/// validator's message, which fails the load with `invalid`. Every request of one kind uses one reader type. What it
/// reads is bounded by the manager's largest asset ([`AssetConfig::max_asset_bytes`]), the same for every kind
/// (Q-1657); a format's own limits are its validator's.
pub struct Reader<T> {
    prepare: Arc<Prepare<T>>,
}

impl<T> Clone for Reader<T> {
    fn clone(&self) -> Self {
        Self {
            prepare: Arc::clone(&self.prepare),
        }
    }
}

impl<T> fmt::Debug for Reader<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader").finish_non_exhaustive()
    }
}

impl<T> Reader<T> {
    /// A reader that prepares an asset's bytes with `prepare`.
    pub fn new(
        prepare: impl Fn(&AssetId, Vec<u8>) -> Result<Prepared<T>, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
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
    /// The asset prepared for streaming (ENG-060: `music` and streamed ambience): an entry of its own, charged to
    /// the `stream` budget whatever its kind ([`Self::budget`]).
    pub streamed: bool,
    /// The asset that names this one, when it is requested as that asset's dependency ([`Self::dependency_of`],
    /// ENG-053).
    pub parent: Option<(AssetId, AssetKind)>,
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
            streamed: false,
            parent: None,
        }
    }

    /// Asks for the asset as a dependency of `parent` as `parent_kind`, the asset that names it (ENG-053): while the
    /// parent has an entry, the request has the parent entry's class, and the manager records that the parent names
    /// it. A request that would close a dependency cycle (an asset naming itself, directly or through its
    /// dependencies) or put the asset deeper than [`MAX_DEPENDENCY_DEPTH`] below a root is refused with
    /// `dependency` ([`AssetManager::request`]).
    pub fn dependency_of(mut self, parent: AssetId, parent_kind: AssetKind) -> Self {
        self.parent = Some((parent, parent_kind));
        self
    }

    /// Asks for the asset prepared for streaming (ENG-060): music and ambience streams. Its entry is not the one a
    /// request for the whole asset of the same ID and kind shares, and its charge counts against `stream`.
    pub fn streamed(mut self) -> Self {
        self.streamed = true;
        self
    }

    /// The budget the entry's charge counts against (ENG-060): `stream` for a streamed asset, else its kind's.
    pub fn budget(&self) -> Budget {
        if self.streamed {
            Budget::Stream
        } else {
            Budget::for_kind(self.kind)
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

/// What [`AssetManager::reload`] did for a changed file (ENG-085).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reload {
    /// Entries the manager reads and prepares again, to replace at an F3.
    pub queued: usize,
    /// The kinds of the external entries of the ID, which their holders reload (cs-render's texture and mesh caches).
    pub external: Vec<AssetKind>,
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

/// What keeps an external entry's resources alive while the entry exists ([`AssetManager::request_external`]),
/// dropped on the frame thread when the entry is released (ENG-062).
pub type Keeper = Box<dyn Any + Send + Sync>;

/// The part of an entry its handles read. Only the frame thread writes it, at F3 or when a request fails at once.
struct Cell {
    entry: u64,
    id: AssetId,
    kind: AssetKind,
    state: AtomicU8,
    /// The prepared asset once ready. A hot reload replaces it at F3 (ENG-085), so holders see the new data through
    /// the handles they have.
    value: Mutex<Option<Value>>,
    failure: OnceLock<Failure>,
    waiters: Mutex<Vec<Waiter>>,
    /// Whether an F3 has told the entry's waiters that it finished (ENG-051); written and read under `waiters`' lock.
    /// Only then does a waiter registered later run at once.
    told: AtomicBool,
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

    fn value(&self) -> Option<Value> {
        self.value.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set_value(&self, value: Value) {
        *self.value.lock().unwrap_or_else(PoisonError::into_inner) = Some(value);
    }

    /// Calls the waiters of a finished entry, at F3; later waiters run at once. Called without the manager's lock,
    /// so a waiter may request.
    fn notify(&self) {
        let waiters = {
            let mut waiters = self.waiters();
            self.told.store(true, Ordering::Release);
            std::mem::take(&mut *waiters)
        };
        for waiter in waiters {
            self.call(waiter);
        }
    }

    fn call(&self, waiter: Waiter) {
        match (self.value(), self.failure.get()) {
            (Some(value), _) => waiter(Ok(&value)),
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

    /// The prepared asset, once ready: after a hot reload (ENG-085), the new data.
    pub fn get(&self) -> Option<Arc<T>> {
        self.holder.cell.value()?.downcast::<T>().ok()
    }

    /// Why the load failed, once failed.
    pub fn failure(&self) -> Option<&Failure> {
        self.holder.cell.failure.get()
    }

    /// Calls `then` once, on the frame thread, when the entry becomes ready or fails: at the first F3 after it
    /// does, including when a request or F3 fails it without a completion, or at once when an F3 has already told
    /// it. A handle a request failed at once is told at the next F3, like any other (ENG-051, Q-1653). Nothing waits
    /// for it.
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
        if cell.told.load(Ordering::Acquire) {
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

/// An entry's ID, kind, and whether it is the asset prepared for streaming ([`Request::streamed`]).
type Key = (AssetId, AssetKind, bool);

/// When an entry became unreferenced: the F3 that noticed it, and its place in the order of drops (ENG-062,
/// ENG-064).
#[derive(Debug, Clone, Copy)]
struct Unreferenced {
    since: Duration,
    order: u64,
}

struct Slot {
    cell: Arc<Cell>,
    /// The budget its charge counts against ([`Request::budget`]).
    budget: Budget,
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
    /// For an external entry, what keeps its resources alive until it is released; the first keeper given stays.
    keeper: Option<Keeper>,
    /// The handles of the entry's dependencies (ENG-053: a mesh's material textures), held for the entry's lifetime
    /// and dropped when it is released ([`AssetManager::hold_dependencies`]).
    dependencies: Vec<Keeper>,
    /// Whether the entry's load is its holder's ([`AssetManager::request_external`]).
    external: bool,
    /// The entry's reader, kept to prepare the asset again when its file changes (ENG-085); `None` for an external
    /// entry, whose holder prepares it.
    reprepare: Option<Reprepare>,
    /// A hot reload asked for while the entry's load was reading: the load may have read the old file, so the entry
    /// is reloaded once it is ready.
    reload_after_load: bool,
}

/// An entry's reader as a hot reload runs it again (ENG-085).
type Reprepare = Arc<dyn Fn(&AssetId, Vec<u8>) -> Next + Send + Sync>;

impl Slot {
    fn referenced(&self) -> bool {
        self.unreferenced.is_none()
    }
}

/// A task held back while its budget's charge is above 1.5 × the budget (ENG-065): submitted at the first F3 that
/// finds the charge at or below it, or at once when a later request raises it to `blocking` or `high` (Q-1652).
struct Held {
    entry: u64,
    budget: Budget,
    /// The class and sort key the task has: those it was built with, or a later request's that raised it.
    class: TaskClass,
    key: u64,
    /// Whether the task is the entry's load, or work of the entry's holder outside it
    /// ([`AssetManager::run_external`]: a texture prepared again at another quality, ENG-066).
    load: bool,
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
    /// External loads' ends, as their holders reported them, to apply at the next F3 (ENG-051).
    external: VecDeque<(Key, Result<u64, Failure>)>,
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
    /// ENG-053: the entries each entry names, as its dependencies' requests said ([`Request::dependency_of`]), and
    /// the entries that name each entry. Never a cycle: a request that would close one is refused.
    depends: HashMap<u64, BTreeSet<u64>>,
    dependents: HashMap<u64, BTreeSet<u64>>,
    /// ENG-085: the hot reloads running, by task: the entry and the round of [`AssetManager::reload`] they belong to.
    reloads: HashMap<TaskId, (u64, u64)>,
    reload_round: u64,
    /// The IDs whose refused reload has been logged in their round: one error line per changed file.
    reload_logged: HashSet<(AssetId, u64)>,
    /// Entries replaced by a reload since start.
    reloaded: u64,
    /// ENG-085: IDs whose files were deleted from a folder package. Their entries stay for their holders until
    /// released; a new request fails with `missing`.
    removed: HashSet<AssetId>,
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

    fn charge_mut(&mut self, budget: Budget) -> Option<&mut Charge> {
        self.stats.charges.get_mut(budget.index())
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
        self.log_failure(&cell.id, cell.kind, &failure);
        let _ = cell.failure.set(failure);
        self.set_state(cell, AssetState::Failed);
        self.finished.push(Arc::clone(cell));
    }

    /// Logs `failure` of `id` as `kind` if it is the first failure of `id` this session (ENG-055).
    fn log_failure(&mut self, id: &AssetId, kind: AssetKind, failure: &Failure) {
        if !self.logged.insert(id.clone()) {
            return;
        }
        let Failure { reason, detail } = failure;
        if *reason == Reason::Hash {
            tracing::warn!(
                asset = %id,
                %kind,
                %reason,
                %detail,
                "asset could not load; the launcher's verify files can repair damaged content"
            );
        } else {
            tracing::warn!(asset = %id, %kind, %reason, %detail, "asset could not load");
        }
    }

    /// A failed cell for `request` that has no entry: told to its waiters at the next F3, like any failure found in a
    /// request (ENG-051, Q-1653), but not counted among the entries. It is listed at that F3 too, unless the request's
    /// ID and kind have an entry (a dependency refused for closing a cycle or a chain too deep, ENG-053): the change
    /// list names entries, and that entry did not change by this refusal.
    fn refused(&mut self, request: &Request, failure: Failure) -> Arc<Cell> {
        let entry = self.next_entry;
        self.next_entry += 1;
        let cell = Cell {
            entry,
            id: request.id.clone(),
            kind: request.kind,
            state: AtomicU8::new(AssetState::Failed as u8),
            value: Mutex::new(None),
            failure: OnceLock::new(),
            waiters: Mutex::new(Vec::new()),
            told: AtomicBool::new(false),
        };
        let _ = cell.failure.set(failure);
        let cell = Arc::new(cell);
        let key = (request.id.clone(), request.kind, request.streamed);
        if !self.entries.contains_key(&key) {
            self.pending.push(Change {
                id: cell.id.clone(),
                kind: cell.kind,
                state: AssetState::Failed,
            });
        }
        self.finished.push(Arc::clone(&cell));
        cell
    }

    /// ENG-085: a request for an ID whose file was deleted from its folder package fails with `missing`, as a failed
    /// handle with no entry; the entries loaded before the deletion stay for their holders. `None` for any other ID.
    fn refuse_removed(&mut self, request: &Request) -> Option<Arc<Cell>> {
        if !self.removed.contains(&request.id) {
            return None;
        }
        let failure = Failure::new(
            Reason::Missing,
            format!("{} was deleted from its folder package", request.id),
        );
        self.note_failure(&request.id, Reason::Missing);
        self.log_failure(&request.id, request.kind, &failure);
        Some(self.refused(request, failure))
    }

    /// The holder of a failed cell that has no entry ([`Self::refused`]).
    fn holder_of(&self, cell: Arc<Cell>) -> Arc<Holder> {
        Arc::new(Holder {
            cell,
            dropped: self.dropped.0.clone(),
        })
    }

    /// ENG-053: checks a request made as a dependency of another asset ([`Request::dependency_of`]) before it shares
    /// or makes an entry. While the parent has an entry, the request takes the parent entry's class. `Ok` with the
    /// parent's entry, whose naming of the requested entry [`Self::depend`] records once the request has its entry;
    /// `Ok(None)` for a request with no parent, or whose parent has no entry (nothing to record). `Err` with a failed
    /// cell that has no entry, reason `dependency`, when the request would close a dependency cycle (the asset is the
    /// parent, or names the parent directly or through its dependencies) or make a chain deeper than
    /// [`MAX_DEPENDENCY_DEPTH`]. For a cycle, every entry on it that has not finished fails with `dependency` as
    /// well; an entry already `ready` stays ready (its holders have it), and the refused request makes no handle on
    /// the cycle, so no entry ends up holding itself. A chain too deep fails only the refused request, counted and
    /// logged under the requested ID: the parent keeps a failed dependency (ENG-056) and does not fail.
    fn check_dependency(&mut self, request: &mut Request) -> Result<Option<u64>, Arc<Cell>> {
        let Some((parent_id, parent_kind)) = request.parent.clone() else {
            return Ok(None);
        };
        let parent_key = (parent_id.clone(), parent_kind, false);
        let child_key = (request.id.clone(), request.kind, request.streamed);
        let parent = self
            .entries
            .get(&parent_key)
            .map(|slot| (slot.cell.entry, slot.class));
        let child = self.entries.get(&child_key).map(|slot| slot.cell.entry);
        let cycle = |detail: String| Failure::new(Reason::Dependency, detail);
        if parent_key == child_key {
            let failure = cycle(format!("{parent_id} names itself as a dependency"));
            if let Some((parent, _)) = parent {
                self.fail_unfinished(parent, failure.clone());
            }
            return Err(self.refused(request, failure));
        }
        let Some((parent, class)) = parent else {
            return Ok(None);
        };
        request.class = class;
        if let Some(child) = child {
            if self
                .depends
                .get(&parent)
                .is_some_and(|named| named.contains(&child))
            {
                return Ok(Some(parent));
            }
            let on_cycle = self.between(child, parent);
            if !on_cycle.is_empty() {
                let failure = cycle(format!(
                    "{parent_id} and {} name each other through a dependency cycle of {} assets",
                    request.id,
                    on_cycle.len()
                ));
                for entry in on_cycle {
                    self.fail_unfinished(entry, failure.clone());
                }
                return Err(self.refused(request, failure));
            }
        }
        let depth = self.depth(parent) + 1 + child.map_or(0, |child| self.height(child));
        if depth > MAX_DEPENDENCY_DEPTH {
            let failure = Failure::new(
                Reason::Dependency,
                format!(
                    "{}: requested by {parent_id}, a chain of dependencies {depth} deep, deeper than \
                     {MAX_DEPENDENCY_DEPTH}",
                    request.id
                ),
            );
            self.note_failure(&request.id, Reason::Dependency);
            self.log_failure(&request.id, request.kind, &failure);
            return Err(self.refused(request, failure));
        }
        Ok(Some(parent))
    }

    /// ENG-053: records that `parent`'s entry names `child`'s, once the request made as its dependency has its
    /// entry. A request that has none (refused with `limit`) records nothing.
    fn depend(&mut self, parent: u64, child: u64) {
        if !self.keys.contains_key(&parent) || !self.keys.contains_key(&child) {
            return;
        }
        self.depends.entry(parent).or_default().insert(child);
        self.dependents.entry(child).or_default().insert(parent);
    }

    /// The entries on every chain of recorded dependencies from `from` down to `to`, both included; empty when `from`
    /// does not lead to `to`. With `to` naming `from`, they are the entries of the cycle that naming would close.
    fn between(&self, from: u64, to: u64) -> BTreeSet<u64> {
        let below = Self::closure(&self.depends, from);
        let above = Self::closure(&self.dependents, to);
        below.intersection(&above).copied().collect()
    }

    /// `start` and every entry `links` lead to from it.
    fn closure(links: &HashMap<u64, BTreeSet<u64>>, start: u64) -> BTreeSet<u64> {
        let mut seen = BTreeSet::from([start]);
        let mut next = vec![start];
        while let Some(entry) = next.pop() {
            for &linked in links.get(&entry).into_iter().flatten() {
                if seen.insert(linked) {
                    next.push(linked);
                }
            }
        }
        seen
    }

    /// How deep `entry` is: the longest chain of recorded dependencies from an entry nothing names down to it.
    fn depth(&self, entry: u64) -> usize {
        Self::longest(&self.dependents, entry, &mut HashMap::new())
    }

    /// How deep `entry`'s own dependencies go: the longest chain of recorded dependencies below it.
    fn height(&self, entry: u64) -> usize {
        Self::longest(&self.depends, entry, &mut HashMap::new())
    }

    /// The longest chain of `links` from `entry`, in links. The recorded dependencies have no cycle, so this ends.
    fn longest(links: &HashMap<u64, BTreeSet<u64>>, entry: u64, known: &mut HashMap<u64, usize>) -> usize {
        if let Some(&length) = known.get(&entry) {
            return length;
        }
        let length = links
            .get(&entry)
            .into_iter()
            .flatten()
            .map(|&linked| Self::longest(links, linked, known) + 1)
            .max()
            .unwrap_or(0);
        known.insert(entry, length);
        length
    }

    /// Fails `entry` with `failure` if it has not finished (ENG-053: an entry on a dependency cycle), cancelling its
    /// load. An external entry's load is its holder's and goes on; its end, reported later, changes nothing.
    fn fail_unfinished(&mut self, entry: u64, failure: Failure) {
        let Some(slot) = self.keys.get(&entry).and_then(|key| self.entries.get_mut(key)) else {
            return;
        };
        if !matches!(slot.cell.state(), AssetState::Queued | AssetState::Loading) {
            return;
        }
        let cell = Arc::clone(&slot.cell);
        if !slot.external {
            if let Some(task) = slot.task.take() {
                self.loads.remove(&task);
                self.tasks.cancel(task);
            }
            self.held.retain(|held| held.entry != entry);
        }
        self.fail(&cell, failure);
    }

    /// Forgets the dependencies `entry` names and is named by, when it is released.
    fn forget_dependencies(&mut self, entry: u64) {
        for child in self.depends.remove(&entry).into_iter().flatten() {
            if let Some(parents) = self.dependents.get_mut(&child) {
                parents.remove(&entry);
                if parents.is_empty() {
                    self.dependents.remove(&child);
                }
            }
        }
        for parent in self.dependents.remove(&entry).into_iter().flatten() {
            if let Some(children) = self.depends.get_mut(&parent) {
                children.remove(&entry);
                if children.is_empty() {
                    self.depends.remove(&parent);
                }
            }
        }
    }

    /// A request for a new entry beyond `assets.max_entries` (ENG-065): a failed handle with no entry, counted as a
    /// `limit` failure. Refusals are logged at most once per [`WARN_INTERVAL`], each line with the count since the
    /// last. Like any failure found in a request, the next F3 lists it and tells its waiters (ENG-051, Q-1653).
    fn refuse_over_limit(&mut self, request: &Request) -> Arc<Cell> {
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
        // Listed, not counted among the entries: it has none.
        self.refused(request, failure)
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
            let (budget, charge) = (slot.budget, slot.charge);
            if let Some(budget) = self.charge_mut(budget) {
                budget.referenced = budget.referenced.saturating_sub(charge);
            }
            self.unreferenced.insert(order, entry);
        }
    }

    /// An unreferenced entry's keep time (ENG-062): the longest of `assets.keep_s` and what its holders asked; a
    /// failed entry has none, except a failed `sound` entry, which keeps `assets.keep_s` so that a broken sound is
    /// tried again at most once per keep time (ENG-057, Q-1654).
    fn keep_time(&self, slot: &Slot) -> Duration {
        if slot.cell.state() == AssetState::Failed && slot.cell.kind != AssetKind::Sound {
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
        self.forget_dependencies(entry);
        self.unreferenced.remove(&unreferenced.order);
        self.held.retain(|held| held.entry != entry);
        if let Some(task) = slot.task {
            self.loads.remove(&task);
            self.tasks.cancel(task);
        }
        self.count(slot.cell.kind, slot.cell.state(), false);
        if let Some(budget) = self.charge_mut(slot.budget) {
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
                        .and_then(|key| self.entries.get(key))
                        .is_some_and(|slot| slot.budget == budget)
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

    /// Whether a task of `class` for `budget` stays queued now: a `normal` or `low` one while the budget holds its
    /// loads (ENG-065).
    fn held_back(&self, class: TaskClass, budget: Budget) -> bool {
        matches!(class, TaskClass::Normal | TaskClass::Low) && self.holds(budget)
    }

    /// Submits `held` to the pool. An entry's load is recorded as its task, and a refused one fails the entry with the
    /// refusal's reason, its waiters told at the next F3 (ENG-051). Other work for the entry, refused, is dropped with
    /// its job, which tells the job's holder that it did not run: a texture prepared again keeps its current version
    /// (ENG-066).
    fn submit(&mut self, held: Held) {
        let (entry, load) = (held.entry, held.load);
        match self.tasks.submit(held.task) {
            Ok(task) if load => self.started_load(entry, task),
            Ok(_) => {}
            Err(error) if load => {
                if let Some(cell) = self.cell(entry) {
                    self.fail(&cell, error.into());
                }
            }
            Err(error) => {
                let asset = self
                    .keys
                    .get(&entry)
                    .map(|key| key.0.to_string())
                    .unwrap_or_default();
                tracing::warn!(asset, %error, "an asset job could not be submitted");
            }
        }
    }

    /// Submits the held tasks whose budget no longer holds them, in the order they were queued.
    fn submit_held(&mut self) {
        let mut kept = Vec::new();
        for held in std::mem::take(&mut self.held) {
            if self.holds(held.budget) {
                kept.push(held);
            } else {
                self.submit(held);
            }
        }
        self.held = kept;
    }

    /// Q-1648, Q-1652: raises `entry`'s held tasks, its load when `load` and its other work otherwise, that are less
    /// urgent than `class` and `key` to them; each raised to `blocking` or `high`, or whose budget no longer holds it,
    /// is submitted at once, and the rest stay held in their places. Returns whether the entry had such a held task.
    fn raise_held(&mut self, entry: u64, class: TaskClass, key: u64, load: bool) -> bool {
        if !self
            .held
            .iter()
            .any(|held| held.entry == entry && held.load == load)
        {
            return false;
        }
        let mut kept = Vec::new();
        for mut held in std::mem::take(&mut self.held) {
            if held.entry != entry || held.load != load || (class, key) >= (held.class, held.key) {
                kept.push(held);
                continue;
            }
            held.class = class;
            held.key = key;
            held.task = held.task.class(class).key(key);
            if self.held_back(class, held.budget) {
                kept.push(held);
            } else {
                self.submit(held);
            }
        }
        // Submitting never queues a held task, so nothing was added meanwhile.
        self.held = kept;
        true
    }

    /// Q-1648: a later request more urgent than `entry`'s load (a higher class, or the same class and a smaller sort
    /// key) raises a load that has not started to the request's class and key; a load whose read has started, and a
    /// finished entry, keep their own. A held load raised to `blocking` or `high` is submitted at once, since those
    /// classes are not held (ENG-065, Q-1652); one raised to `normal` stays held, in its place, while its budget
    /// holds it. An external entry's load is raised the same way, and the entry records the request's class and key
    /// even when its load has started or finished (ENG-067). The entry's held work outside its load (a texture
    /// prepared again at another quality, ENG-066) is raised the same way by a request more urgent than that work,
    /// whatever the entry's own class.
    fn raise(&mut self, entry: u64, class: TaskClass, key: u64) {
        let Some(slot_key) = self.keys.get(&entry).cloned() else {
            return;
        };
        let Some((current, task, external)) = self
            .entries
            .get(&slot_key)
            .map(|slot| ((slot.class, slot.key), slot.task, slot.external))
        else {
            return;
        };
        self.raise_held(entry, class, key, false);
        if (class, key) >= current {
            return;
        }
        // An external entry records the most urgent class asked for, whatever its load's state (ENG-067).
        let raised = self.raise_held(entry, class, key, true)
            || task.is_some_and(|task| self.tasks.raise(task, class, key))
            || external;
        if raised && let Some(slot) = self.entries.get_mut(&slot_key) {
            slot.class = class;
            slot.key = key;
        }
    }

    /// A request for an entry that exists: a holder of it, referenced again when it was unreferenced (taken back within
    /// its keep time without a load, ENG-062), its keep time raised to the request's, and its load raised when the
    /// request is more urgent (Q-1648). `None` when there is no entry for `key`.
    fn share(&mut self, key: &Key, request: &Request) -> Option<Arc<Holder>> {
        let dropped = self.dropped.0.clone();
        let slot = self.entries.get_mut(key)?;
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
            (unreferenced.order, slot.budget, slot.charge)
        });
        if taken_back.is_none() {
            slot.keep = slot.keep.max(request.keep);
        }
        if let Some((order, budget, charge)) = taken_back {
            self.unreferenced.remove(&order);
            if let Some(budget) = self.charge_mut(budget) {
                budget.referenced = budget.referenced.saturating_add(charge);
            }
        }
        self.raise(entry, request.class, request.key);
        Some(holder)
    }

    /// A new `queued` entry for `key`, counted, with its first holder; or, beyond `assets.max_entries`, `Err` with
    /// the holder of a failed handle that has no entry (ENG-065).
    fn insert(
        &mut self,
        key: Key,
        request: &Request,
        keeper: Option<Keeper>,
    ) -> Result<Arc<Holder>, Arc<Holder>> {
        let dropped = self.dropped.0.clone();
        if self.entries.len() >= self.config.max_entries {
            let cell = self.refuse_over_limit(request);
            return Err(Arc::new(Holder { cell, dropped }));
        }
        let entry = self.next_entry;
        self.next_entry += 1;
        let cell = Arc::new(Cell {
            entry,
            id: request.id.clone(),
            kind: request.kind,
            state: AtomicU8::new(AssetState::Queued as u8),
            value: Mutex::new(None),
            failure: OnceLock::new(),
            waiters: Mutex::new(Vec::new()),
            told: AtomicBool::new(false),
        });
        let holder = Arc::new(Holder {
            cell: Arc::clone(&cell),
            dropped,
        });
        self.entries.insert(
            key.clone(),
            Slot {
                cell,
                budget: request.budget(),
                holder: Arc::downgrade(&holder),
                task: None,
                charge: 0,
                unreferenced: None,
                keep: request.keep,
                class: request.class,
                key: request.key,
                external: keeper.is_some(),
                keeper,
                dependencies: Vec::new(),
                reprepare: None,
                reload_after_load: false,
            },
        );
        self.keys.insert(entry, key);
        self.count(request.kind, AssetState::Queued, true);
        Ok(holder)
    }

    fn cell(&self, entry: u64) -> Option<Arc<Cell>> {
        self.keys
            .get(&entry)
            .and_then(|key| self.entries.get(key))
            .map(|slot| Arc::clone(&slot.cell))
    }

    /// Records `task` as `entry`'s load. An external entry's task is detached and delivers no completion, so it is
    /// not among the loads whose completions F3 applies.
    fn started_load(&mut self, entry: u64, task: TaskId) {
        let Some(key) = self.keys.get(&entry) else {
            return;
        };
        let mut external = false;
        if let Some(slot) = self.entries.get_mut(key) {
            slot.task = Some(task);
            external = slot.external;
        }
        if !external {
            self.loads.insert(task, entry);
        }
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

    /// Applies an external load's end ([`AssetManager::finish_external`]). An entry that becomes ready is charged
    /// `bytes`; a ready entry reported again (a texture replaced by a version at another quality, ENG-066) is charged
    /// the new figure instead of the old. A failure of a ready entry, or a report for an entry released meanwhile,
    /// changes nothing.
    fn finish_external(&mut self, key: &Key, result: Result<u64, Failure>) {
        let Some(slot) = self.entries.get_mut(key) else {
            return;
        };
        let cell = Arc::clone(&slot.cell);
        let (budget, referenced, before) = (slot.budget, slot.referenced(), slot.charge);
        match (cell.state(), result) {
            (AssetState::Ready, Ok(bytes)) => {
                slot.charge = bytes;
                if let Some(charge) = self.charge_mut(budget) {
                    charge.charge = charge.charge.saturating_sub(before).saturating_add(bytes);
                    if referenced {
                        charge.referenced = charge.referenced.saturating_sub(before).saturating_add(bytes);
                    }
                }
            }
            (AssetState::Queued | AssetState::Loading, Ok(bytes)) => {
                slot.charge = bytes;
                if let Some(charge) = self.charge_mut(budget) {
                    charge.charge = charge.charge.saturating_add(bytes);
                    if referenced {
                        charge.referenced = charge.referenced.saturating_add(bytes);
                    }
                }
                cell.set_value(Arc::new(()));
                self.set_state(&cell, AssetState::Ready);
                self.finished.push(cell);
            }
            (AssetState::Queued | AssetState::Loading, Err(failure)) => self.fail(&cell, failure),
            (AssetState::Ready | AssetState::Failed, _) => {}
        }
    }

    /// Applies one finished load, queueing its entry so that this F3 tells its waiters.
    fn finish(&mut self, completion: Completion) {
        if let Some((entry, round)) = self.reloads.remove(&completion.id()) {
            self.finish_reload(entry, round, completion);
            return;
        }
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
                let budget = slot.budget;
                if let Some(budget) = self.charge_mut(budget) {
                    budget.charge = budget.charge.saturating_add(charge);
                    if referenced {
                        budget.referenced = budget.referenced.saturating_add(charge);
                    }
                }
                cell.set_value(value);
                self.set_state(&cell, AssetState::Ready);
                self.finished.push(cell);
                if let Some(slot) = self.entries.get_mut(&key)
                    && std::mem::take(&mut slot.reload_after_load)
                {
                    self.reload_entry(entry);
                }
            }
            Outcome::Failed(failure) => self.fail(&cell, failure),
        }
    }

    /// ENG-085: queues a `high` task that reads `entry`'s asset again and prepares it with the entry's own reader, to
    /// replace its value at F3 ([`Self::finish_reload`]). An entry without a reader (an external entry, whose holder
    /// reloads it) or that is not ready is left alone. Returns whether a task was queued.
    fn reload_entry(&mut self, entry: u64) -> bool {
        let Some(key) = self.keys.get(&entry).cloned() else {
            return false;
        };
        let Some(slot) = self.entries.get(&key) else {
            return false;
        };
        let Some(reprepare) = slot.reprepare.clone() else {
            return false;
        };
        if slot.cell.state() != AssetState::Ready {
            return false;
        }
        let Some(source) = self.source.clone() else {
            return false;
        };
        let (id, kind, streamed, sort) = (key.0.clone(), key.1, key.2, slot.key);
        let max_bytes = self.config.max_asset_bytes;
        let read_id = id.clone();
        let stage = Stage::read(0, move || match source.read_asset(&read_id, max_bytes) {
            Ok(bytes) => {
                let held = bytes.len() as u64;
                Next::then(Stage::new(move || reprepare(&read_id, bytes))).holding(held)
            }
            Err(failure) => Next::done(Outcome::Failed(failure)),
        });
        let description = if streamed {
            format!("reload {kind} stream {id}")
        } else {
            format!("reload {kind} {id}")
        };
        let task = Task::new(OWNER, TaskClass::High, description, stage).key(sort);
        match self.tasks.submit(task) {
            Ok(task) => {
                self.reloads.insert(task, (entry, self.reload_round));
                true
            }
            Err(error) => {
                tracing::warn!(asset = %id, %kind, %error, "a hot reload could not be submitted; the old data stays");
                false
            }
        }
    }

    /// ENG-085: applies a finished reload of `entry`. A valid one replaces the entry's value and charge in this F3 and
    /// lists the entry as changed (ENG-051), its holders keeping their handles; an invalid one leaves the old data and
    /// logs one error line naming the asset (its file in a folder package) and the validator's message. A reload of
    /// an entry released meanwhile changes nothing.
    fn finish_reload(&mut self, entry: u64, round: u64, completion: Completion) {
        let outcome = completion
            .into_result::<Outcome>()
            .unwrap_or_else(|error| Outcome::Failed(error.into()));
        let Some(key) = self.keys.get(&entry).cloned() else {
            return;
        };
        let Some(slot) = self.entries.get_mut(&key) else {
            return;
        };
        let cell = Arc::clone(&slot.cell);
        match outcome {
            Outcome::Ready { value, charge } => {
                let (budget, referenced, before) = (slot.budget, slot.referenced(), slot.charge);
                slot.charge = charge;
                if let Some(total) = self.charge_mut(budget) {
                    total.charge = total.charge.saturating_sub(before).saturating_add(charge);
                    if referenced {
                        total.referenced = total.referenced.saturating_sub(before).saturating_add(charge);
                    }
                }
                cell.set_value(value);
                self.pending.push(Change {
                    id: cell.id.clone(),
                    kind: cell.kind,
                    state: AssetState::Ready,
                });
                self.reloaded = self.reloaded.saturating_add(1);
            }
            Outcome::Failed(failure) => {
                if self.reload_logged.insert((cell.id.clone(), round)) {
                    tracing::error!(
                        asset = %cell.id,
                        kind = %cell.kind,
                        reason = %failure.reason,
                        detail = %failure.detail,
                        "hot reload refused the changed file; the old data stays"
                    );
                }
            }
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
                external: VecDeque::new(),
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
                depends: HashMap::new(),
                dependents: HashMap::new(),
                reloads: HashMap::new(),
                reload_round: 0,
                reload_logged: HashSet::new(),
                reloaded: 0,
                removed: HashSet::new(),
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

    /// The manager's largest asset (PKG-073, Q-1657) for a reader outside its pool: a texture or mesh cache's byte
    /// loader, which refuses a larger asset with `limit` as the manager's own reads do.
    pub fn read_limit(&self) -> ReadLimit {
        ReadLimit::new(self.config().max_asset_bytes)
    }

    /// The release that new loads resolve and read through (ENG-052). Entries already loaded stay.
    pub fn set_source(&self, source: Arc<dyn AssetSource>) {
        self.lock().source = Some(source);
    }

    /// Requests an asset (ENG-050): the entry for the same ID and kind if there is one, else a new entry whose load
    /// is queued on the pool with the request's class, sort key and group. An ID the release lacks, a kind other
    /// than the manifest's, an asset over the largest asset read (`limit`, Q-1657), a refused submission and a new
    /// entry beyond `assets.max_entries` fail at once. A `normal` or `low` load whose budget's charge is above 1.5 ×
    /// the budget stays queued until it is not (ENG-065). A later request for an entry whose load has not started
    /// raises the load to its class and sort key when it is more urgent; a load that has started keeps its own
    /// (Q-1648), and a held load raised to `blocking` or `high` goes ahead (Q-1652). A failure here is not told to
    /// waiters inside the request: the next F3 lists it and tells the waiters of every handle of the entry, the
    /// returned one's included (ENG-051, Q-1653). A request made as another asset's dependency
    /// ([`Request::dependency_of`]) has the parent entry's class, and one that would close a dependency cycle or make
    /// a chain deeper than [`MAX_DEPENDENCY_DEPTH`] is refused with `dependency`, the entries on such a cycle that
    /// have not finished failing with it too (ENG-053).
    pub fn request<T: Any + Send + Sync>(&self, mut request: Request, reader: &Reader<T>) -> Handle<T> {
        let mut inner = self.lock();
        if let Some(cell) = inner.refuse_removed(&request) {
            return Handle {
                holder: inner.holder_of(cell),
                _value: PhantomData,
            };
        }
        let parent = match inner.check_dependency(&mut request) {
            Ok(parent) => parent,
            Err(cell) => {
                return Handle {
                    holder: inner.holder_of(cell),
                    _value: PhantomData,
                };
            }
        };
        let key = (request.id.clone(), request.kind, request.streamed);
        if let Some(holder) = inner.share(&key, &request) {
            if let Some(parent) = parent {
                inner.depend(parent, holder.cell.entry);
            }
            return Handle {
                holder,
                _value: PhantomData,
            };
        }
        let holder = match inner.insert(key, &request, None) {
            Ok(holder) => holder,
            Err(holder) => {
                return Handle {
                    holder,
                    _value: PhantomData,
                };
            }
        };
        if let Some(parent) = parent {
            inner.depend(parent, holder.cell.entry);
        }
        let cell = Arc::clone(&holder.cell);
        let entry = cell.entry;
        if let Some(slot) = inner
            .entries
            .get_mut(&(request.id.clone(), request.kind, request.streamed))
        {
            let reader = reader.clone();
            slot.reprepare = Some(Arc::new(move |id, bytes| prepare(&reader, id, bytes)));
        }
        let budget = request.budget();
        let held = inner.held_back(request.class, budget);
        let queued = Self::load(&inner, &request, entry, reader).and_then(|task| {
            if held {
                inner.held.push(Held {
                    entry,
                    budget,
                    class: request.class,
                    key: request.key,
                    load: true,
                    task,
                });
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

    /// Requests an asset whose result its holder applies (ENG-050): cs-render's texture and mesh caches, which upload
    /// textures and meshes themselves. The entry is shared with every other request for the same ID and kind, held by
    /// the handles, kept for its keep time once unreferenced and taken back within it (ENG-062), charged when it
    /// becomes ready and evicted over budget (ENG-064) as any other; nothing is resolved or read here: the cache
    /// hands its load over with [`Self::load_external`], which runs it as a pool task and holds it back as any other
    /// load (ENG-065); a more urgent request raises it and records its class (ENG-067). `keeper`, when the entry has
    /// none yet, stays with the entry until it is released and is then dropped on the frame thread: the texture's
    /// slot, which frees its GPU texture, or the mesh's, which frees its GPU buffers. Returns the handle and whether
    /// the request made a new entry, whose end the holder reports with [`Self::finish_external`]. A new entry beyond
    /// `assets.max_entries` fails at once with `limit` (ENG-065) and is not new. A request made as another asset's
    /// dependency is checked as [`Self::request`] checks it (ENG-053); a refused one drops `keeper` and is not new.
    pub fn request_external(&self, mut request: Request, keeper: Keeper) -> (Handle<()>, bool) {
        let mut inner = self.lock();
        if let Some(cell) = inner.refuse_removed(&request) {
            let handle = Handle {
                holder: inner.holder_of(cell),
                _value: PhantomData,
            };
            drop(inner);
            drop(keeper);
            return (handle, false);
        }
        let parent = match inner.check_dependency(&mut request) {
            Ok(parent) => parent,
            Err(cell) => {
                let handle = Handle {
                    holder: inner.holder_of(cell),
                    _value: PhantomData,
                };
                drop(inner);
                drop(keeper);
                return (handle, false);
            }
        };
        let key = (request.id.clone(), request.kind, request.streamed);
        if let Some(holder) = inner.share(&key, &request) {
            if let Some(parent) = parent {
                inner.depend(parent, holder.cell.entry);
            }
            if let Some(slot) = inner.entries.get_mut(&key)
                && slot.keeper.is_none()
            {
                slot.keeper = Some(keeper);
            }
            let handle = Handle {
                holder,
                _value: PhantomData,
            };
            return (handle, false);
        }
        let (holder, new) = match inner.insert(key, &request, Some(keeper)) {
            Ok(holder) => (holder, true),
            Err(holder) => (holder, false),
        };
        if let Some(parent) = parent {
            inner.depend(parent, holder.cell.entry);
        }
        let handle = Handle {
            holder,
            _value: PhantomData,
        };
        (handle, new)
    }

    /// ENG-042, ENG-065: `job`, the load of the external entry for `id` as `kind` (its cache's read and preparation,
    /// which sends its result to the cache), runs as a pool task of the entry's class and sort key: a read stage
    /// reserving the manifest size (ENG-047) that marks the entry `loading` at the next F3 when it starts (ENG-051).
    /// Like any load, a `normal` or `low` one whose budget's charge is above 1.5 × the budget stays queued until it
    /// is not, or until a more urgent request raises it (Q-1648, Q-1652), and releasing the entry first cancels it
    /// (ENG-046). The task is detached ([`Task::detached`]): the cache, not the completion queue, gets the result. A
    /// refused submission fails the entry with its reason, at the next F3 (ENG-051). Returns false, dropping `job`,
    /// when there is no such entry: a request refused with `limit` (ENG-065).
    pub fn load_external(&self, id: &AssetId, kind: AssetKind, job: Box<dyn FnOnce() + Send>) -> bool {
        let mut inner = self.lock();
        let key = (id.clone(), kind, false);
        let Some(slot) = inner.entries.get(&key) else {
            return false;
        };
        let (entry, class, sort, budget) = (slot.cell.entry, slot.class, slot.key, slot.budget);
        let size = inner
            .source
            .as_ref()
            .and_then(|source| source.resolve(id).ok())
            .and_then(|resolved| resolved.size)
            .unwrap_or_default();
        let started = inner.started.0.clone();
        let stage = Stage::read(size, move || {
            let _ = started.send(entry);
            job();
            Next::done(())
        });
        let task = Task::new(OWNER, class, format!("{kind} {id}"), stage)
            .key(sort)
            .detached();
        let held = Held {
            entry,
            budget,
            class,
            key: sort,
            load: true,
            task,
        };
        if inner.held_back(class, budget) {
            inner.held.push(held);
        } else {
            inner.submit(held);
        }
        true
    }

    /// ENG-042, ENG-065: `job`, work of the external entry for `id` as `kind` outside its load (a texture prepared
    /// again at another quality, ENG-066), runs as a detached pool task of `class` and the entry's sort key, held back
    /// as a load is: a `normal` or `low` one stays queued while its budget's charge is above 1.5 × the budget, and is
    /// submitted at the first F3 that finds the charge at or below that, or at once when a later `blocking` or `high`
    /// request for the entry raises it (Q-1648, Q-1652); releasing the entry first drops it. The entry's state does
    /// not change. A refused submission drops `job`, which tells its holder that it did not run, as does a held task
    /// dropped with its entry. Returns false, dropping `job`, when there is no such entry.
    pub fn run_external(
        &self,
        id: &AssetId,
        kind: AssetKind,
        class: TaskClass,
        what: &str,
        job: Box<dyn FnOnce() + Send>,
    ) -> bool {
        let mut inner = self.lock();
        let Some(slot) = inner.entries.get(&(id.clone(), kind, false)) else {
            return false;
        };
        let (entry, key, budget) = (slot.cell.entry, slot.key, slot.budget);
        let stage = Stage::new(move || {
            job();
            Next::done(())
        });
        let task = Task::new(OWNER, class, format!("{kind} {what} {id}"), stage)
            .key(key)
            .detached();
        let held = Held {
            entry,
            budget,
            class,
            key,
            load: false,
            task,
        };
        if inner.held_back(class, budget) {
            inner.held.push(held);
        } else {
            inner.submit(held);
        }
        true
    }

    /// An external load's end (ENG-051): `Ok` with the bytes the asset now holds, its charge (ENG-060), or `Err` with
    /// why it failed (ENG-055). Applied at the next F3, which lists the change and tells the waiters; a ready entry
    /// reported again is charged the new figure (ENG-066's new version); a failure of a ready entry changes nothing.
    pub fn finish_external(&self, id: &AssetId, kind: AssetKind, result: Result<u64, Failure>) {
        self.lock()
            .external
            .push_back(((id.clone(), kind, false), result));
    }

    /// ENG-085: the file of `id` changed and is valid. Each ready entry of `id` that the manager prepared (a sound, a
    /// streamed music or ambience entry) is read and prepared again by a `high` task with its own reader, and its
    /// value replaced at the F3 that applies the task, in that one frame: holders keep their handles and get the new
    /// data from them; an invalid file leaves the old data and logs one error line naming the file and the
    /// validator's message. An entry whose load is reading is reloaded once it is ready; one still queued reads the
    /// new file anyway. An unreferenced failed entry is released, so the next request tries the new file (ENG-057).
    /// External entries are their holders' to reload: their kinds are returned. A deleted ID that came back is
    /// requestable again.
    pub fn reload(&self, id: &AssetId) -> Reload {
        let mut inner = self.lock();
        inner.note_drops();
        inner.removed.remove(id);
        inner.reload_round += 1;
        let entries: Vec<(u64, AssetState, bool, bool, AssetKind)> = inner
            .entries
            .iter()
            .filter(|((entry_id, _, _), _)| entry_id == id)
            .map(|((_, kind, _), slot)| {
                (
                    slot.cell.entry,
                    slot.cell.state(),
                    slot.external,
                    slot.referenced(),
                    *kind,
                )
            })
            .collect();
        let mut reload = Reload::default();
        for (entry, state, external, referenced, kind) in entries {
            if external {
                if !reload.external.contains(&kind) {
                    reload.external.push(kind);
                }
                continue;
            }
            match state {
                AssetState::Ready => {
                    if inner.reload_entry(entry) {
                        reload.queued += 1;
                    }
                }
                AssetState::Loading => {
                    if let Some(slot) = inner
                        .keys
                        .get(&entry)
                        .cloned()
                        .and_then(|key| inner.entries.get_mut(&key))
                    {
                        slot.reload_after_load = true;
                        reload.queued += 1;
                    }
                }
                AssetState::Queued => {}
                AssetState::Failed => {
                    if !referenced {
                        inner.release(entry);
                    }
                }
            }
        }
        reload
    }

    /// ENG-085: the file of `id` was deleted from its folder package. Its entries stay for their holders until
    /// released (ENG-062); every later request fails with `missing`, until the file comes back ([`Self::reload`]).
    pub fn remove(&self, id: &AssetId) {
        self.lock().removed.insert(id.clone());
    }

    /// Entries whose value a hot reload replaced since start (ENG-085).
    pub fn reloaded(&self) -> u64 {
        self.lock().reloaded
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
        // PKG-073's largest asset, the same for every kind (ENG-055 `limit`, Q-1657).
        let max_bytes = inner.config.max_asset_bytes;
        if let Some(size) = resolved.size
            && size > max_bytes
        {
            return Err(too_large(id, size, max_bytes));
        }
        let started = inner.started.0.clone();
        let reader = reader.clone();
        let read_id = id.clone();
        let stage = Stage::read(resolved.size.unwrap_or_default(), move || {
            let _ = started.send(entry);
            match source.read_asset(&read_id, max_bytes) {
                Ok(bytes) => {
                    let held = bytes.len() as u64;
                    Next::then(Stage::new(move || prepare(&reader, &read_id, bytes))).holding(held)
                }
                Err(failure) => Next::done(Outcome::Failed(failure)),
            }
        });
        let description = if request.streamed {
            format!("{} stream {id}", request.kind)
        } else {
            format!("{} {id}", request.kind)
        };
        let mut task = Task::new(OWNER, request.class, description, stage).key(request.key);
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
            while let Some((key, result)) = inner.external.pop_front() {
                inner.finish_external(&key, result);
            }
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
        self.lock().entries.contains_key(&(id.clone(), kind, false))
    }

    /// Whether `id` as `kind` has a streamed entry ([`Request::streamed`]), referenced or unreferenced within its
    /// keep time.
    pub fn contains_stream(&self, id: &AssetId, kind: AssetKind) -> bool {
        self.lock().entries.contains_key(&(id.clone(), kind, true))
    }

    /// Whether the entry for `id` as `kind` is unreferenced: it exists and no handle holds it (ENG-050).
    pub fn is_unreferenced(&self, id: &AssetId, kind: AssetKind) -> bool {
        self.unreferenced((id.clone(), kind, false))
    }

    /// Whether the streamed entry for `id` as `kind` ([`Request::streamed`]) is unreferenced.
    pub fn is_stream_unreferenced(&self, id: &AssetId, kind: AssetKind) -> bool {
        self.unreferenced((id.clone(), kind, true))
    }

    fn unreferenced(&self, key: Key) -> bool {
        let mut inner = self.lock();
        inner.note_drops();
        inner.entries.get(&key).is_some_and(|slot| !slot.referenced())
    }

    /// The kind the current release's manifest gives `id`, from its in-memory index (ENG-052: no I/O); `None`
    /// without a release, for an ID it lacks, or for loose content without a manifest. A caller that may take more
    /// than one kind, as a stream takes `sound` or `music`, asks for the one the manifest has.
    pub fn manifest_kind(&self, id: &AssetId) -> Option<AssetKind> {
        let source = self.lock().source.clone()?;
        source.resolve(id).ok()?.kind
    }

    /// ENG-075 step 3, ENG-076: releases every unreferenced entry at once, whatever its keep time, on the frame thread:
    /// their loads are cancelled and their keepers dropped, so an unreferenced texture's GPU texture is freed now.
    /// The dependencies only a released entry held ([`Self::hold_dependencies`]) are unreferenced then, and are
    /// released in the same call. An entry whose last handle was dropped and which a later request took back is
    /// referenced, and stays. Not counted as evictions. Returns how many entries were released.
    pub fn release_unreferenced(&self) -> usize {
        let mut inner = self.lock();
        let mut released = 0;
        loop {
            inner.note_drops();
            let unreferenced: Vec<u64> = inner.unreferenced.values().copied().collect();
            let count = unreferenced
                .into_iter()
                .filter(|entry| inner.release(*entry))
                .count();
            if count == 0 {
                return released;
            }
            released += count;
        }
    }

    /// ENG-053: makes the entry for `id` as `kind` hold `dependencies` (the handles of the assets it names: a mesh's
    /// material textures) for its lifetime: they are dropped when the entry is released, so they are referenced, and
    /// never evicted, while it exists. Returns whether the entry exists; without one, `dependencies` are dropped at
    /// once.
    pub fn hold_dependencies(&self, id: &AssetId, kind: AssetKind, dependencies: Keeper) -> bool {
        let mut inner = self.lock();
        let Some(slot) = inner.entries.get_mut(&(id.clone(), kind, false)) else {
            return false;
        };
        slot.dependencies.push(dependencies);
        true
    }

    /// The class of the entry for `id` as `kind`: its load's, or for an external entry the most urgent asked for
    /// (ENG-067).
    pub fn entry_class(&self, id: &AssetId, kind: AssetKind) -> Option<TaskClass> {
        self.lock()
            .entries
            .get(&(id.clone(), kind, false))
            .map(|slot| slot.class)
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
