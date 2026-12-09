//! GPU texture streaming cache, placeholders, quality levels, and texture sequences
//! (TEX-010..014, TEX-020..021, REN-003).

mod format;
mod ledger;
mod placeholder;
mod pool;
mod quality;
mod sequence;

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use cs_formats::texture::{ColorSpace, TextureShape};

use crate::resources::{AssetId, LoadJob, ResourceCache, Scheduled, UploadBudget, UploadQueue};
use crate::settings::{DEFAULT_UPLOAD_BUDGET, Quality, RenderSettings};
use crate::{ColourPipeline, GpuDevice, RenderError};

pub use format::{LoadedTextureInfo, TextureError, TextureViewKind, map_gpu_format};
pub use ledger::{TextureEntry, TextureHold, TextureKeeper, TextureLedger};
pub use placeholder::DEFAULT_PLACEHOLDER_RGBA;
pub use quality::{GroupSet, TextureGroup, TextureGroups, TextureQualities};
pub use sequence::{TextureAsset, TextureSequenceHandle};

use format::{MipChunkData, PreparedTexture, device_caps, split_level_chunks, to_format_quality};
use placeholder::{DefaultPlaceholders, create_solid_placeholder, placeholder_upload_bytes};
pub use pool::DROPPED as LOAD_DROPPED;
pub(crate) use pool::panic_message;
use pool::{AssetLoader, WorkItem, WorkerContext, WorkerEvent, WorkerPool};
use sequence::{SequenceSlot, SequenceState, held_bytes as sequence_bytes};

const DEFAULT_MAX_WORKERS: usize = 4;
const DEFAULT_MAX_IN_FLIGHT: usize = 32;

/// Current asynchronous load state of a texture or texture sequence handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadState {
    Loading,
    Ready,
    Failed,
}

/// Configuration for [`TextureCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureCacheConfig {
    pub color_pipeline: ColourPipeline,
    pub quality: Quality,
    pub reduce_min_side: u16,
    pub upload_budget: usize,
    pub worker_threads: usize,
    pub max_in_flight: usize,
    pub extra_usage: wgpu::TextureUsages,
}

impl Default for TextureCacheConfig {
    fn default() -> Self {
        let worker_threads =
            std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, DEFAULT_MAX_WORKERS));
        Self {
            color_pipeline: ColourPipeline::default(),
            quality: Quality::High,
            reduce_min_side: 1,
            upload_budget: DEFAULT_UPLOAD_BUDGET,
            worker_threads,
            max_in_flight: DEFAULT_MAX_IN_FLIGHT,
            extra_usage: wgpu::TextureUsages::empty(),
        }
    }
}

impl TextureCacheConfig {
    /// Builds a cache configuration from player [`RenderSettings`] and the profile's colour pipeline
    /// (TEX-012, REN-003).
    pub fn from_settings(settings: &RenderSettings, color_pipeline: ColourPipeline) -> Self {
        Self {
            color_pipeline,
            quality: settings.texture_quality,
            upload_budget: settings.upload_budget,
            ..Self::default()
        }
    }
}

#[derive(Debug)]
struct GpuTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    info: LoadedTextureInfo,
    /// The GPU memory the texture was allocated with: every level it keeps (ENG-060).
    bytes: u64,
    live_counter: Arc<AtomicUsize>,
}

impl GpuTexture {
    fn new(
        texture: wgpu::Texture,
        view: wgpu::TextureView,
        info: LoadedTextureInfo,
        bytes: u64,
        live_counter: Arc<AtomicUsize>,
    ) -> Self {
        live_counter.fetch_add(1, Ordering::AcqRel);
        Self {
            texture,
            view,
            info,
            bytes,
            live_counter,
        }
    }
}

impl Drop for GpuTexture {
    fn drop(&mut self) {
        self.live_counter.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug)]
enum SlotState {
    Loading {
        placeholder: Option<wgpu::TextureView>,
        placeholder_queued: bool,
        in_progress: Option<GpuTexture>,
    },
    /// The current version, and the version being uploaded to replace it when its quality
    /// changed (ENG-066). The current version stays bound until the new one is complete.
    Ready(GpuTexture, Option<GpuTexture>),
    Failed {
        placeholder: Option<wgpu::TextureView>,
    },
}

/// Which groups requested a texture, the quality its newest preparation uses, and that
/// preparation's generation. Results and uploads of an older generation are dropped.
#[derive(Debug, Clone, Copy)]
struct SlotQuality {
    requests: GroupSet,
    prepared: Quality,
    generation: u64,
}

#[derive(Debug)]
pub(crate) struct TextureSlot {
    id: AssetId,
    defaults: Arc<DefaultPlaceholders>,
    state: Mutex<SlotState>,
    quality: Mutex<SlotQuality>,
}

impl TextureSlot {
    fn quality(&self) -> SlotQuality {
        *self.quality.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_current(&self, generation: u64) -> bool {
        self.quality().generation == generation
    }
}

/// Shared handle to a GPU texture keyed by [`AssetId`] (REN-003).
///
/// Serves a 1×1 placeholder view until every mip level has been uploaded within the frame budget,
/// then switches atomically to the real GPU texture. Dropping the last handle releases the GPU
/// texture, or, in a cache with a [`TextureLedger`], makes its asset entry unreferenced: the texture
/// stays for the entry's keep time (ENG-062).
#[derive(Debug, Clone)]
pub struct TextureHandle {
    slot: Arc<TextureSlot>,
    expected_kind: TextureViewKind,
    /// The request's hold on the texture's asset entry, in a cache with a ledger: kept, never read.
    _hold: Option<TextureHold>,
}

impl TextureHandle {
    pub fn id(&self) -> &AssetId {
        &self.slot.id
    }

    /// Returns whether two handles refer to the same cached GPU texture slot.
    pub fn shares_resource(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.slot, &other.slot)
    }

    /// Current bindable [`wgpu::TextureView`]: the loaded GPU texture once ready, or a 1×1
    /// placeholder while loading or after an error (TEX-014).
    pub fn view(&self) -> wgpu::TextureView {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        self.slot_view(&state)
    }

    /// A ready view and its metadata, or the TEX-014 placeholder during loading.
    pub(crate) fn view_for_material(&self) -> Option<(wgpu::TextureView, Option<LoadedTextureInfo>)> {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*state {
            SlotState::Ready(gpu, _) => Some((gpu.view.clone(), Some(gpu.info))),
            SlotState::Loading { .. } => Some((self.slot_view(&state), None)),
            SlotState::Failed { .. } => None,
        }
    }

    fn slot_view(&self, state: &SlotState) -> wgpu::TextureView {
        match state {
            SlotState::Ready(gpu, _) => gpu.view.clone(),
            SlotState::Loading {
                placeholder: Some(view),
                ..
            }
            | SlotState::Failed {
                placeholder: Some(view),
            } => view.clone(),
            SlotState::Loading {
                placeholder: None, ..
            }
            | SlotState::Failed { placeholder: None } => self.slot.defaults.view(self.expected_kind),
        }
    }

    pub fn is_ready(&self) -> bool {
        self.state() == LoadState::Ready
    }

    pub fn state(&self) -> LoadState {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*state {
            SlotState::Loading { .. } => LoadState::Loading,
            SlotState::Ready(..) => LoadState::Ready,
            SlotState::Failed { .. } => LoadState::Failed,
        }
    }

    /// Metadata of the loaded GPU texture once ready.
    pub fn info(&self) -> Option<LoadedTextureInfo> {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if let SlotState::Ready(gpu, _) = &*state {
            return Some(gpu.info);
        }
        None
    }

    /// Underlying [`wgpu::Texture`] handle once all mip levels are uploaded and ready.
    pub fn texture(&self) -> Option<wgpu::Texture> {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if let SlotState::Ready(gpu, _) = &*state {
            return Some(gpu.texture.clone());
        }
        None
    }
}

/// The slot whose new entry's load a job is (ENG-052): a texture's, or a sequence's descriptor's (TEX-020).
enum Load {
    Texture(Weak<TextureSlot>),
    Sequence(Weak<SequenceSlot>),
}

impl Load {
    /// The load was refused (a request without an entry, ENG-065's `limit`): its slot fails at once, unread, a
    /// texture keeping its placeholder.
    fn fail_unread(self) {
        match self {
            Self::Texture(slot) => {
                if let Some(slot) = slot.upgrade() {
                    let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let SlotState::Loading { placeholder, .. } = &mut *state {
                        let placeholder = placeholder.take();
                        *state = SlotState::Failed { placeholder };
                    }
                }
            }
            Self::Sequence(slot) => {
                if let Some(slot) = slot.upgrade() {
                    *slot.state.lock().unwrap_or_else(|e| e.into_inner()) = SequenceState::Failed;
                }
            }
        }
    }
}

enum UploadJob {
    AveragePlaceholder {
        slot: Weak<TextureSlot>,
        rgba: [u8; 4],
        color_space: ColorSpace,
        shape: TextureShape,
    },
    MipChunk {
        slot: Weak<TextureSlot>,
        generation: u64,
        chunk: MipChunkData,
        finalize: bool,
    },
}

/// Asset-ID-keyed GPU texture cache with worker-thread decoding and budgeted uploads.
pub struct TextureCache {
    gpu: GpuDevice,
    config: TextureCacheConfig,
    defaults: Arc<DefaultPlaceholders>,
    textures: ResourceCache<TextureSlot>,
    sequences: ResourceCache<SequenceSlot>,
    uploads: UploadQueue<UploadJob>,
    /// The cache's own workers, started when a job first needs them: never in a cache whose ledger takes its jobs
    /// to the host's pool (ENG-040).
    pool: Option<WorkerPool>,
    loader: AssetLoader,
    context: WorkerContext,
    /// Where every job reports, whichever thread runs it.
    events: Sender<WorkerEvent>,
    results: Receiver<WorkerEvent>,
    /// Jobs for the cache's own workers beyond `max_in_flight`, in request order.
    pending_loads: VecDeque<LoadJob>,
    /// Jobs that have not reported yet, on the host's pool or the cache's own workers.
    in_flight: usize,
    logged_errors: HashSet<AssetId>,
    live_gpu_textures: Arc<AtomicUsize>,
    qualities: TextureQualities,
    /// The group that new requests come from (SET-021); `None` for textures in no group.
    group: Option<TextureGroup>,
    /// Handles requested since [`Self::start_recording`], in request order (ENG-077).
    recording: Option<Vec<TextureAsset>>,
    /// The host's asset manager, whose entries the textures are (ENG-050); `None` for a cache of its own, whose
    /// textures go when their last handle does.
    ledger: Option<Box<dyn TextureLedger>>,
    /// Bytes written by [`Self::upload_frame`], with the cache's own budget rather than the frame's, since
    /// [`Self::take_unbudgeted_bytes`] (ENG-121).
    unbudgeted: usize,
}

impl fmt::Debug for TextureCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextureCache")
            .field("config", &self.config)
            .field("qualities", &self.qualities)
            .field("group", &self.group)
            .field("in_flight", &self.in_flight)
            .field("pending_loads", &self.pending_loads.len())
            .field("pending_upload_jobs", &self.uploads.len())
            .field("live_gpu_textures", &self.live_gpu_textures())
            .field("managed", &self.ledger.is_some())
            .finish()
    }
}

impl TextureCache {
    /// Creates a new texture cache on `gpu` backed by a caller-supplied asset byte loader
    /// (for example wrapping `cs_pack_core::Resolver::read`, PKG-072).
    pub fn new<F, E>(gpu: GpuDevice, config: TextureCacheConfig, loader: F) -> Result<Self, TextureError>
    where
        F: Fn(&AssetId) -> Result<Vec<u8>, E> + Send + Sync + 'static,
        E: fmt::Display + Send + Sync + 'static,
    {
        if config.upload_budget == 0 {
            return Err(TextureError::InvalidConfig(
                "upload_budget must be greater than zero",
            ));
        }
        if config.worker_threads == 0 {
            return Err(TextureError::InvalidConfig("worker_threads must be at least 1"));
        }
        if config.max_in_flight == 0 {
            return Err(TextureError::InvalidConfig("max_in_flight must be at least 1"));
        }
        gpu.check_health()?;
        let limits = gpu.device().limits();
        let context = WorkerContext {
            device_caps: device_caps(&gpu),
            reduce_min_side: config.reduce_min_side,
            color_pipeline: config.color_pipeline,
            max_dimension_2d: limits.max_texture_dimension_2d,
            max_array_layers: limits.max_texture_array_layers,
        };
        let loader: AssetLoader = Arc::new(move |id: &AssetId| loader(id).map_err(|err| err.to_string()));
        let (events, results) = mpsc::channel();
        let defaults = Arc::new(DefaultPlaceholders::new(&gpu, config.color_pipeline));
        gpu.check_health()?;
        Ok(Self {
            gpu,
            config,
            defaults,
            textures: ResourceCache::default(),
            sequences: ResourceCache::default(),
            uploads: UploadQueue::new(config.upload_budget),
            pool: None,
            loader,
            context,
            events,
            results,
            pending_loads: VecDeque::new(),
            in_flight: 0,
            logged_errors: HashSet::new(),
            live_gpu_textures: Arc::new(AtomicUsize::new(0)),
            qualities: TextureQualities::uniform(config.quality),
            group: None,
            recording: None,
            ledger: None,
            unbudgeted: 0,
        })
    }

    /// Makes every texture requested from now on an entry of the host's asset manager (ENG-050): its handles hold
    /// the entry, the entry keeps the texture resident for its keep time once unreferenced (ENG-062) and frees it
    /// when released, and each texture's end is reported, resident with its GPU bytes (ENG-060) or failed. A texture
    /// requested before keeps going when its last handle does until it is requested again.
    pub fn set_ledger(&mut self, ledger: Box<dyn TextureLedger>) {
        self.ledger = Some(ledger);
    }

    /// Whether the textures are entries of the host's asset manager ([`Self::set_ledger`]).
    pub fn is_managed(&self) -> bool {
        self.ledger.is_some()
    }

    /// The request's hold on `slot`'s entry, in a cache with a ledger: a frame of texture sequence `sequence` is
    /// requested as its dependency (ENG-053). A new entry for a slot that has already finished (one requested before
    /// the ledger, or one whose entry was released while a handle kept it) is told at once how it ended.
    fn enter(&mut self, slot: &Arc<TextureSlot>, sequence: Option<&AssetId>) -> Option<TextureHold> {
        let ledger = self.ledger.as_mut()?;
        let keeper = TextureKeeper::new(slot);
        let entry = match sequence {
            Some(sequence) => ledger.request_frame(sequence, &slot.id, keeper),
            None => ledger.request(&slot.id, keeper),
        };
        if entry.new {
            match &*slot.state.lock().unwrap_or_else(|e| e.into_inner()) {
                SlotState::Ready(gpu, _) => ledger.resident(&slot.id, gpu.bytes),
                SlotState::Failed { .. } => ledger.failed(&slot.id, "the texture failed to load earlier"),
                SlotState::Loading { .. } => {}
            }
        }
        Some(entry.hold)
    }

    /// The request's hold on sequence `slot`'s entry (TEX-020), in a cache with a ledger; a new entry for a sequence
    /// that has already finished is told at once how it ended, as [`Self::enter`] does for a texture.
    fn enter_sequence(&mut self, slot: &Arc<SequenceSlot>) -> Option<TextureHold> {
        let ledger = self.ledger.as_mut()?;
        let entry = ledger.request(&slot.id, TextureKeeper::sequence(slot));
        if entry.new {
            match &*slot.state.lock().unwrap_or_else(|e| e.into_inner()) {
                SequenceState::Ready { sequence, frames } => {
                    ledger.resident(&slot.id, sequence_bytes(sequence, frames));
                }
                SequenceState::Failed => ledger.failed(&slot.id, "the sequence failed to load earlier"),
                SequenceState::Loading => {}
            }
        }
        Some(entry.hold)
    }

    /// Starts recording every texture and sequence requested from now on, including requests that share a
    /// cached entry, so a caller can learn which textures a load asked for (ENG-077's zone entry). Restarting
    /// discards what was recorded.
    pub fn start_recording(&mut self) {
        self.recording = Some(Vec::new());
    }

    /// Stops recording and returns a handle for each request made since [`Self::start_recording`], in request
    /// order and with repeats; empty when not recording.
    pub fn finish_recording(&mut self) -> Vec<TextureAsset> {
        self.recording.take().unwrap_or_default()
    }

    fn record(&mut self, asset: impl FnOnce() -> TextureAsset) {
        if let Some(recording) = &mut self.recording {
            recording.push(asset());
        }
    }

    pub fn config(&self) -> TextureCacheConfig {
        self.config
    }

    /// The overall quality (`video.texture_quality`), used by textures in no group.
    pub fn quality(&self) -> Quality {
        self.qualities.overall
    }

    pub fn qualities(&self) -> TextureQualities {
        self.qualities
    }

    /// The group that the following requests come from (SET-021).
    pub fn request_group(&self) -> Option<TextureGroup> {
        self.group
    }

    /// Sets the group that the following requests come from and returns the previous one.
    pub fn set_request_group(&mut self, group: Option<TextureGroup>) -> Option<TextureGroup> {
        std::mem::replace(&mut self.group, group)
    }

    /// Applies new texture qualities (TEX-012, SET-021). Every resident texture whose effective
    /// quality changed is prepared again, queued behind the loads already waiting; each keeps its
    /// current version until the new one is uploaded (ENG-066). Returns how many were queued.
    pub fn set_qualities(&mut self, qualities: TextureQualities) -> usize {
        if qualities == self.qualities {
            return 0;
        }
        self.qualities = qualities;
        self.config.quality = qualities.overall;
        let slots: Vec<_> = self.textures.live().collect();
        slots.iter().filter(|slot| self.prepare_again(slot, None)).count()
    }

    /// Adds `request` to the slot's groups, then queues a new preparation when the slot's
    /// effective quality differs from the one it was prepared at. Failed slots stay failed.
    fn prepare_again(&mut self, slot: &Arc<TextureSlot>, request: Option<Option<TextureGroup>>) -> bool {
        if matches!(
            *slot.state.lock().unwrap_or_else(|e| e.into_inner()),
            SlotState::Failed { .. }
        ) {
            return false;
        }
        let item = {
            let mut quality = slot.quality.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(group) = request {
                quality.requests = quality.requests.with(group);
            }
            let Some(next) = self.qualities.reprepare(quality.prepared, quality.requests) else {
                return false;
            };
            quality.prepared = next;
            quality.generation += 1;
            WorkItem::Texture {
                id: slot.id.clone(),
                slot: Arc::downgrade(slot),
                quality: to_format_quality(next),
                generation: quality.generation,
            }
        };
        self.schedule_work(item);
        true
    }

    /// ENG-085: texture or texture sequence `id`'s file changed. A texture is read and prepared again at the quality
    /// it has; it keeps its current version, bound by every handle, until the new one is uploaded, and then every
    /// handle draws the new one, so it shows from the frame that uploads it. A new version that fails keeps the
    /// current one. A sequence's descriptor is read again and its frames requested from it. A failed texture stays
    /// failed until it is released and requested again (ENG-057). Returns whether anything was queued: false when
    /// the cache has no live texture or sequence `id`.
    pub fn reload(&mut self, id: &AssetId) -> bool {
        let mut queued = false;
        if let Some(slot) = self.textures.get(id)
            && !matches!(
                *slot.state.lock().unwrap_or_else(|e| e.into_inner()),
                SlotState::Failed { .. }
            )
        {
            let item = {
                let mut quality = slot.quality.lock().unwrap_or_else(|e| e.into_inner());
                quality.generation += 1;
                WorkItem::Texture {
                    id: id.clone(),
                    slot: Arc::downgrade(&slot),
                    quality: to_format_quality(quality.prepared),
                    generation: quality.generation,
                }
            };
            self.schedule_reload(id, item);
            queued = true;
        }
        if let Some(slot) = self.sequences.get(id)
            && matches!(
                *slot.state.lock().unwrap_or_else(|e| e.into_inner()),
                SequenceState::Ready { .. }
            )
        {
            let item = WorkItem::Sequence {
                id: id.clone(),
                slot: Arc::downgrade(&slot),
            };
            self.schedule_reload(id, item);
            queued = true;
        }
        queued
    }

    /// ENG-085: texture `id`'s file was deleted. Its handles keep what they have; the next request for `id` makes a
    /// new slot, which asks the host's manager again (and fails `missing` there).
    pub fn forget(&mut self, id: &AssetId) {
        self.textures.forget(id);
        self.sequences.forget(id);
    }

    /// Runs a reload's job on the host's pool when the ledger takes it, else on the cache's own workers.
    fn schedule_reload(&mut self, id: &AssetId, item: WorkItem) {
        let job = pool::job(item, Arc::clone(&self.loader), self.context, self.events.clone());
        let job = match &mut self.ledger {
            Some(ledger) => ledger.reload(id, job),
            None => Some(job),
        };
        match job {
            Some(job) if self.in_flight >= self.config.max_in_flight => self.pending_loads.push_back(job),
            Some(job) => self.submit_own(job),
            None => self.in_flight += 1,
        }
    }

    /// The cache's own worker threads (`cs-tex-worker-<n>`, `worker_threads` of them), started when a job first needs
    /// them; 0 until then, and for good in a cache whose ledger runs its jobs on the host's pool (ENG-040).
    pub fn worker_count(&self) -> usize {
        self.pool.as_ref().map_or(0, WorkerPool::worker_count)
    }

    /// Number of live real GPU `wgpu::Texture` allocations currently owned by active handles
    /// (excluding shared default placeholders).
    pub fn live_gpu_textures(&self) -> usize {
        self.live_gpu_textures.load(Ordering::Acquire)
    }

    /// Returns whether a live texture handle for `id` is currently in the cache.
    pub fn counts(&self) -> crate::resources::CacheCounts {
        let mut counts = crate::resources::CacheCounts::default();
        for slot in self.textures.live() {
            match &*slot.state.lock().unwrap_or_else(|e| e.into_inner()) {
                SlotState::Loading { .. } => counts.loading += 1,
                SlotState::Ready(..) => counts.ready += 1,
                SlotState::Failed { .. } => counts.failed += 1,
            }
        }
        counts
    }

    /// The IDs of live textures and sequences whose load failed, sorted: each draws its stand-in (ENG-056).
    pub fn failed_ids(&self) -> Vec<AssetId> {
        let textures = self
            .textures
            .live()
            .filter(|slot| {
                matches!(
                    *slot.state.lock().unwrap_or_else(|e| e.into_inner()),
                    SlotState::Failed { .. }
                )
            })
            .map(|slot| slot.id.clone());
        let sequences = self
            .sequences
            .live()
            .filter(|slot| {
                matches!(
                    *slot.state.lock().unwrap_or_else(|e| e.into_inner()),
                    SequenceState::Failed
                )
            })
            .map(|slot| slot.id.clone());
        let mut ids: Vec<_> = textures.chain(sequences).collect();
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn upload_pending_bytes(&self) -> usize {
        self.uploads.queued_bytes()
    }

    pub fn is_cached(&self, id: &AssetId) -> bool {
        self.textures.get(id).is_some()
    }

    /// Returns whether a live sequence handle for `id` is currently in the cache.
    pub fn is_sequence_cached(&self, id: &AssetId) -> bool {
        self.sequences.get(id).is_some()
    }

    /// True if any worker loads or budgeted GPU uploads are still pending.
    pub fn has_pending_work(&self) -> bool {
        self.in_flight > 0 || !self.pending_loads.is_empty() || !self.uploads.is_empty()
    }

    /// Blocks the calling thread until a worker result arrives, without spinning, and applies
    /// it; at most `timeout`. Returns immediately when GPU uploads are already queued (the next
    /// [`Self::upload_frame`] makes progress) or when no worker job is in flight.
    ///
    /// Returns `Ok(true)` if a worker result was applied or the next frame has work,
    /// `Ok(false)` when the cache is idle, and [`TextureError::Timeout`] when worker jobs are
    /// still running after `timeout`.
    pub fn wait_for_worker(&mut self, timeout: Duration) -> Result<bool, TextureError> {
        let applied = self.drain_worker_events()?;
        self.dispatch_pending();
        if applied > 0 || !self.uploads.is_empty() {
            return Ok(true);
        }
        if self.in_flight == 0 {
            return Ok(!self.pending_loads.is_empty());
        }
        match self.results.recv_timeout(timeout) {
            Ok(event) => {
                self.handle_event(event);
                self.drain_worker_events()?;
                self.dispatch_pending();
                Ok(true)
            }
            Err(RecvTimeoutError::Timeout) => Err(TextureError::Timeout {
                operation: "waiting for a texture worker result",
                timeout,
            }),
            Err(RecvTimeoutError::Disconnected) => Err(TextureError::WorkersDisconnected),
        }
    }

    /// Runs upload frames until no load or upload is pending, blocking on worker results
    /// between frames instead of polling. Fails with [`TextureError::Timeout`] if work is still
    /// pending after `timeout`. Returns the bytes uploaded. Intended for loading screens,
    /// tools and tests; the frame loop calls [`Self::upload_frame`] once per frame instead.
    pub fn finish_pending(&mut self, timeout: Duration) -> Result<usize, TextureError> {
        let deadline = Instant::now() + timeout;
        let mut uploaded = 0usize;
        loop {
            uploaded = uploaded.saturating_add(self.upload_frame()?);
            if !self.has_pending_work() {
                return Ok(uploaded);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(TextureError::Timeout {
                    operation: "finishing pending texture loads",
                    timeout,
                });
            }
            self.wait_for_worker(remaining).map_err(|error| match error {
                TextureError::Timeout { operation, .. } => TextureError::Timeout { operation, timeout },
                other => other,
            })?;
        }
    }

    /// Requests a 2D texture by asset ID, sharing any live cached entry (REN-003).
    pub fn load(&mut self, id: AssetId) -> TextureHandle {
        self.load_with_kind(id, TextureViewKind::D2)
    }

    /// Requests a texture by asset ID with an explicit placeholder view dimension
    /// (`D2`, `Cube`, or `D2Array`) so callers can bind the placeholder before the KTX2 header loads.
    pub fn load_with_kind(&mut self, id: AssetId, expected_kind: TextureViewKind) -> TextureHandle {
        let handle = self.request_texture(id, expected_kind, None);
        self.record(|| TextureAsset::Static(handle.clone()));
        handle
    }

    /// Frame `id` of texture sequence `sequence`, requested as the sequence's dependency (ENG-053).
    fn load_frame(&mut self, id: AssetId, sequence: &AssetId) -> TextureHandle {
        let handle = self.request_texture(id, TextureViewKind::D2, Some(sequence));
        self.record(|| TextureAsset::Static(handle.clone()));
        handle
    }

    /// A request for texture `id`, for texture sequence `sequence` when it is one of its frames.
    fn request_texture(
        &mut self,
        id: AssetId,
        expected_kind: TextureViewKind,
        sequence: Option<&AssetId>,
    ) -> TextureHandle {
        if let Some(slot) = self.textures.get(&id) {
            // SET-021: a texture a further group requests rises to that group's quality.
            self.prepare_again(&slot, Some(self.group));
            let hold = self.enter(&slot, sequence);
            return TextureHandle {
                slot,
                expected_kind,
                _hold: hold,
            };
        }
        let defaults = self.defaults.clone();
        let slot_id = id.clone();
        let requests = GroupSet::default().with(self.group);
        let prepared = self.qualities.effective(requests);
        let Ok(slot) = self.textures.get_or_try_insert_with(id.clone(), || {
            Ok::<_, std::convert::Infallible>(TextureSlot {
                id: slot_id,
                defaults,
                state: Mutex::new(SlotState::Loading {
                    placeholder: None,
                    placeholder_queued: false,
                    in_progress: None,
                }),
                quality: Mutex::new(SlotQuality {
                    requests,
                    prepared,
                    generation: 0,
                }),
            })
        });
        let hold = self.enter(&slot, sequence);
        self.schedule_work(WorkItem::Texture {
            id,
            slot: Arc::downgrade(&slot),
            quality: to_format_quality(prepared),
            generation: 0,
        });
        TextureHandle {
            slot,
            expected_kind,
            _hold: hold,
        }
    }

    /// Requests a `.cstexseq` texture sequence by asset ID, sharing any live cached entry
    /// (TEX-020, REN-003).
    pub fn load_sequence(&mut self, id: AssetId) -> TextureSequenceHandle {
        self.load_sequence_with_kind(id, TextureViewKind::D2)
    }

    /// Requests a `.cstexseq` texture sequence with an explicit placeholder view dimension.
    pub fn load_sequence_with_kind(
        &mut self,
        id: AssetId,
        expected_kind: TextureViewKind,
    ) -> TextureSequenceHandle {
        let handle = self.request_sequence(id, expected_kind);
        self.record(|| TextureAsset::Sequence(handle.clone()));
        handle
    }

    /// A request for sequence `id`: in a cache with a ledger the sequence is a `texture` entry (TEX-020), whose load is
    /// its descriptor's read. A request for a sequence already requested shares its entry, raising it when more urgent
    /// (Q-1648), and then requests its frames again as its dependencies, so they are raised with it (ENG-053).
    fn request_sequence(&mut self, id: AssetId, expected_kind: TextureViewKind) -> TextureSequenceHandle {
        if let Some(slot) = self.sequences.get(&id) {
            let hold = self.enter_sequence(&slot);
            let frames: Vec<_> = match &*slot.state.lock().unwrap_or_else(|e| e.into_inner()) {
                SequenceState::Ready { frames, .. } => {
                    frames.iter().map(|frame| frame.slot.clone()).collect()
                }
                _ => Vec::new(),
            };
            for frame in &frames {
                self.prepare_again(frame, Some(self.group));
                // The frame's handles in the sequence hold its entry; this request only raises it.
                drop(self.enter(frame, Some(&id)));
            }
            return TextureSequenceHandle::new(slot, expected_kind, hold);
        }
        let defaults = self.defaults.clone();
        let slot_id = id.clone();
        let group = self.group;
        let Ok(slot) = self.sequences.get_or_try_insert_with(id.clone(), || {
            Ok::<_, std::convert::Infallible>(SequenceSlot {
                id: slot_id,
                defaults,
                state: Mutex::new(SequenceState::Loading),
                group,
            })
        });
        let hold = self.enter_sequence(&slot);
        self.schedule_work(WorkItem::Sequence {
            id,
            slot: Arc::downgrade(&slot),
        });
        TextureSequenceHandle::new(slot, expected_kind, hold)
    }

    /// Loads either a `.cstexseq` sequence or a KTX2 texture based on its asset ID extension
    /// (TEX-020, PKG-082).
    pub fn load_asset(&mut self, id: AssetId) -> TextureAsset {
        if id.as_str().ends_with(".cstexseq") {
            TextureAsset::Sequence(self.load_sequence(id))
        } else {
            TextureAsset::Static(self.load(id))
        }
    }

    /// Collects completed worker jobs, dispatches queued loads, and uploads up to one frame's
    /// byte budget to the GPU. Call once before recording each frame (TEX-014, REN-003).
    ///
    /// Returns the number of bytes actually written to the GPU during this frame (always `<= upload_budget`).
    ///
    /// Never blocks: a frame with nothing ready returns `Ok(0)`. Each frame with queued uploads
    /// writes at least one job, so a texture whose chunks are queued finishes within as many
    /// frames as it has chunks. Use [`Self::wait_for_worker`] to sleep until a worker result
    /// arrives instead of calling this in a tight loop.
    pub fn upload_frame(&mut self) -> Result<usize, RenderError> {
        let written = self.upload_frame_within(&mut UploadBudget::new(self.config.upload_budget))?;
        self.unbudgeted = self.unbudgeted.saturating_add(written);
        Ok(written)
    }

    /// The bytes [`Self::upload_frame`] wrote since the last call, outside any frame's shared budget: a blocking
    /// load's uploads ([`Self::finish_pending`]). A host that counts its frames' uploads adds them to the frame's
    /// figure (ENG-121, Q-1653).
    pub fn take_unbudgeted_bytes(&mut self) -> usize {
        std::mem::take(&mut self.unbudgeted)
    }

    /// As [`Self::upload_frame`], drawing from `frame`, the frame's one upload budget that the frame's other uploads
    /// share (REN-003, ENG-048): each job is checked before it is written and waits when it does not fit what is
    /// left, except the frame's first, which is written whole (Q-1650). Worker results are still collected and loads
    /// dispatched. Returns the bytes written to the GPU.
    pub fn upload_frame_within(&mut self, frame: &mut UploadBudget) -> Result<usize, RenderError> {
        self.gpu.check_health()?;
        if let Err(error) = self.drain_worker_events() {
            tracing::error!(%error, "texture worker pool stopped");
        }
        self.dispatch_pending();

        let gpu = &self.gpu;
        let color_pipeline = self.config.color_pipeline;
        let mut uploaded_bytes = 0usize;
        // The textures whose last level this frame uploaded, with their GPU bytes (ENG-060).
        let mut resident = Vec::new();

        let write = |job| match job {
            UploadJob::AveragePlaceholder {
                slot,
                rgba,
                color_space,
                shape,
            } => {
                let cost = placeholder_upload_bytes(shape);
                if let Some(slot) = slot.upgrade() {
                    let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let SlotState::Loading { placeholder, .. } = &mut *state
                        && placeholder.is_none()
                    {
                        let label = format!("placeholder {}", slot.id);
                        *placeholder = Some(create_solid_placeholder(
                            gpu,
                            rgba,
                            color_space,
                            color_pipeline,
                            shape,
                            &label,
                        ));
                        uploaded_bytes += cost;
                    }
                }
                Ok::<_, RenderError>(())
            }
            UploadJob::MipChunk {
                slot,
                generation,
                chunk,
                finalize,
            } => {
                let cost = chunk.bytes.len();
                // A newer preparation replaced this one (ENG-066): its chunks are dropped.
                if let Some(slot) = slot.upgrade().filter(|slot| slot.is_current(generation)) {
                    let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let SlotState::Loading {
                        in_progress: Some(gpu_tex),
                        ..
                    }
                    | SlotState::Ready(_, Some(gpu_tex)) = &*state
                    {
                        gpu.queue().write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &gpu_tex.texture,
                                mip_level: chunk.mip_level,
                                origin: chunk.origin,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &chunk.bytes,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(chunk.bytes_per_row),
                                rows_per_image: Some(chunk.rows_per_image),
                            },
                            chunk.copy_size,
                        );
                        uploaded_bytes += cost;
                    }
                    if finalize {
                        let previous =
                            std::mem::replace(&mut *state, SlotState::Failed { placeholder: None });
                        *state = match previous {
                            SlotState::Loading {
                                in_progress: Some(gpu_tex),
                                ..
                            }
                            | SlotState::Ready(_, Some(gpu_tex)) => {
                                resident.push((slot.id.clone(), gpu_tex.bytes));
                                SlotState::Ready(gpu_tex, None)
                            }
                            previous => previous,
                        };
                    }
                }
                Ok(())
            }
        };
        let written = self.uploads.upload_within(frame, write);
        if let Some(ledger) = &mut self.ledger {
            for (id, bytes) in resident {
                ledger.resident(&id, bytes);
            }
        }
        written?;
        self.gpu.check_health()?;
        Ok(uploaded_bytes)
    }

    /// Reclaims cache keys whose last handles have been dropped (REN-003).
    pub fn prune(&mut self) {
        self.textures.prune();
        self.sequences.prune();
    }

    /// Runs `item`'s work: on the host's pool when the ledger takes it (a new entry's load, a texture's or a
    /// sequence's descriptor's, and a preparation at another quality; ENG-040, ENG-042), else on the cache's own
    /// workers, at most `max_in_flight` at once. A load the ledger refuses (a request without an entry, ENG-065's
    /// `limit`) fails at once, unread.
    fn schedule_work(&mut self, item: WorkItem) {
        let id = match &item {
            WorkItem::Texture { id, .. } | WorkItem::Sequence { id, .. } => id.clone(),
        };
        let load = match &item {
            WorkItem::Texture {
                slot, generation: 0, ..
            } => Some(Load::Texture(slot.clone())),
            WorkItem::Sequence { slot, .. } => Some(Load::Sequence(slot.clone())),
            WorkItem::Texture { .. } => None,
        };
        let job = pool::job(item, Arc::clone(&self.loader), self.context, self.events.clone());
        let job = match (&mut self.ledger, load) {
            (None, _) => Some(job),
            (Some(ledger), Some(load)) => match ledger.load(&id, job) {
                Scheduled::Taken => None,
                Scheduled::Refused(job) => {
                    job.forget();
                    load.fail_unread();
                    return;
                }
                Scheduled::Own(job) => Some(job),
            },
            (Some(ledger), None) => ledger.prepare_again(&id, job),
        };
        match job {
            Some(job) if self.in_flight >= self.config.max_in_flight => self.pending_loads.push_back(job),
            Some(job) => self.submit_own(job),
            // The host's pool runs it; it reports as the cache's own workers do.
            None => self.in_flight += 1,
        }
    }

    /// Runs `job` on the cache's own workers, starting them if they have not started (ENG-040: only a cache whose
    /// host runs none of its jobs starts them). Workers that cannot start drop the job, which fails its load.
    fn submit_own(&mut self, job: LoadJob) {
        self.in_flight += 1;
        if self.pool.is_none() {
            match WorkerPool::new(self.config.worker_threads) {
                Ok(pool) => self.pool = Some(pool),
                Err(error) => {
                    tracing::error!(%error, "the texture workers could not start");
                    return;
                }
            }
        }
        if let Some(pool) = &self.pool {
            pool.submit(job);
        }
    }

    fn dispatch_pending(&mut self) {
        while self.in_flight < self.config.max_in_flight {
            let Some(job) = self.pending_loads.pop_front() else {
                break;
            };
            self.submit_own(job);
        }
    }

    /// Applies every worker result already received, without blocking. Returns how many.
    fn drain_worker_events(&mut self) -> Result<usize, TextureError> {
        let mut applied = 0;
        loop {
            match self.results.try_recv() {
                Ok(event) => {
                    self.handle_event(event);
                    applied += 1;
                }
                Err(TryRecvError::Empty) => return Ok(applied),
                // The cache holds a sender, so this never happens.
                Err(TryRecvError::Disconnected) => return Err(TextureError::WorkersDisconnected),
            }
        }
    }

    fn handle_event(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::Placeholder {
                slot,
                rgba,
                color_space,
                shape,
            } => {
                self.enqueue_average_placeholder(slot, rgba, color_space, shape);
            }
            WorkerEvent::TextureReady {
                id,
                slot,
                prepared,
                generation,
            } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                self.handle_texture_ready(id, slot, prepared, generation);
            }
            WorkerEvent::TextureFailed {
                id,
                slot,
                error,
                generation,
            } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                if let Some(slot) = slot.upgrade().filter(|slot| slot.is_current(generation)) {
                    self.fail_preparation(&id, &slot, &error);
                }
            }
            WorkerEvent::SequenceReady {
                id,
                slot,
                sequence,
                frame_ids,
            } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                self.logged_errors.remove(&id);
                if let Some(slot) = slot.upgrade() {
                    // Frames belong to the group that requested the sequence (SET-021), and are requested with its
                    // class (ENG-053).
                    let previous = self.set_request_group(slot.group);
                    let frames: Vec<_> = frame_ids
                        .into_iter()
                        .map(|frame_id| self.load_frame(frame_id, &id))
                        .collect();
                    self.set_request_group(previous);
                    let bytes = sequence_bytes(&sequence, &frames);
                    *slot.state.lock().unwrap_or_else(|e| e.into_inner()) =
                        SequenceState::Ready { sequence, frames };
                    if let Some(ledger) = &mut self.ledger {
                        ledger.resident(&id, bytes);
                    }
                }
            }
            WorkerEvent::SequenceFailed { id, slot, error } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                if let Some(slot) = slot.upgrade() {
                    *slot.state.lock().unwrap_or_else(|e| e.into_inner()) = SequenceState::Failed;
                    // A managed sequence's failure is logged by the asset manager, once per ID with its reason
                    // (ENG-055).
                    if self.ledger.is_some() {
                        self.report_failed(&id, &error);
                    } else {
                        self.log_error_once(&id, &error);
                    }
                }
            }
        }
    }

    fn handle_texture_ready(
        &mut self,
        id: AssetId,
        weak_slot: Weak<TextureSlot>,
        prepared: PreparedTexture,
        generation: u64,
    ) {
        let Some(slot) = weak_slot.upgrade().filter(|slot| slot.is_current(generation)) else {
            return;
        };

        let mut chunks = Vec::new();
        for level in prepared.levels {
            match split_level_chunks(level, self.config.upload_budget) {
                Ok(mut level_chunks) => chunks.append(&mut level_chunks),
                Err(error) => {
                    self.fail_preparation(&id, &slot, &error.to_string());
                    return;
                }
            }
        }

        // Every chunk must fit an empty frame, or the queue would refuse it and the final chunk
        // that switches the slot to Ready would never arrive (TEX-014).
        if let Some(chunk) = chunks
            .iter()
            .find(|chunk| chunk.bytes.is_empty() || chunk.bytes.len() > self.config.upload_budget)
        {
            let error = TextureError::ChunkOutsideBudget {
                bytes: chunk.bytes.len(),
                budget: self.config.upload_budget,
            };
            self.fail_preparation(&id, &slot, &error.to_string());
            return;
        }

        if chunks.is_empty() {
            self.fail_preparation(&id, &slot, &TextureError::EmptyMipChain.to_string());
            return;
        }

        let info = prepared.info;
        let bytes = u64::try_from(prepared.total_bytes).unwrap_or(u64::MAX);
        let label = id.as_str();
        let texture = self.gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: info.physical_width,
                height: info.physical_height,
                depth_or_array_layers: info.array_layers,
            },
            mip_level_count: info.mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: info.gpu_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | self.config.extra_usage,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some(label),
            dimension: Some(info.view_dimension),
            base_array_layer: 0,
            array_layer_count: Some(info.array_layers),
            ..Default::default()
        });
        let gpu_texture = GpuTexture::new(texture, view, info, bytes, self.live_gpu_textures.clone());

        {
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            match &mut *state {
                SlotState::Loading { in_progress, .. } => *in_progress = Some(gpu_texture),
                // ENG-066: the new version uploads beside the current one, which stays bound.
                SlotState::Ready(_, next) => *next = Some(gpu_texture),
                SlotState::Failed { .. } => return,
            }
        }

        // If the texture will take more than the current frame to finish uploading and has an
        // average colour, queue its 1×1 average placeholder before its mip chunks (TEX-014).
        if let Some(rgba) = prepared.average_rgba
            && (self.uploads.queued_bytes().saturating_add(prepared.total_bytes) > self.config.upload_budget)
        {
            self.enqueue_average_placeholder(weak_slot.clone(), rgba, info.color_space, info.shape);
        }

        let last_index = chunks.len() - 1;
        for (index, chunk) in chunks.into_iter().enumerate() {
            let cost = chunk.bytes.len();
            let job = UploadJob::MipChunk {
                slot: weak_slot.clone(),
                generation,
                chunk,
                finalize: index == last_index,
            };
            if let Err(error) = self.uploads.enqueue(cost, job) {
                // Unreachable after the size check above; fail rather than wait forever.
                self.fail_preparation(&id, &slot, &error.to_string());
                return;
            }
        }
        self.logged_errors.remove(&id);
    }

    fn enqueue_average_placeholder(
        &mut self,
        slot: Weak<TextureSlot>,
        rgba: [u8; 4],
        color_space: ColorSpace,
        shape: TextureShape,
    ) {
        let cost = placeholder_upload_bytes(shape);
        if cost > self.config.upload_budget {
            return;
        }
        if let Some(live) = slot.upgrade() {
            let mut state = live.state.lock().unwrap_or_else(|e| e.into_inner());
            let SlotState::Loading {
                placeholder: None,
                placeholder_queued,
                ..
            } = &mut *state
            else {
                return;
            };
            if *placeholder_queued {
                return;
            }
            *placeholder_queued = true;
        } else {
            return;
        }
        // The cost was checked against the budget above, so the queue accepts it.
        let _ = self.uploads.enqueue(
            cost,
            UploadJob::AveragePlaceholder {
                slot,
                rgba,
                color_space,
                shape,
            },
        );
    }

    /// A preparation of `slot` failed with `error`: a texture not yet resident fails, keeping its placeholder, and
    /// its entry is told (ENG-055, ENG-056); a resident one keeps its current version and drops the new one (ENG-066).
    /// Logged once per ID, by the cache or, for a managed texture that fails, by the asset manager.
    fn fail_preparation(&mut self, id: &AssetId, slot: &TextureSlot, error: &str) {
        {
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            let placeholder = match &mut *state {
                SlotState::Loading { placeholder, .. } | SlotState::Failed { placeholder } => {
                    placeholder.take()
                }
                SlotState::Ready(_, next) => {
                    *next = None;
                    drop(state);
                    self.log_error_once(id, error);
                    return;
                }
            };
            *state = SlotState::Failed { placeholder };
        }
        // A managed texture's failure is logged by the asset manager, once per ID with its reason (ENG-055).
        if self.ledger.is_some() {
            self.report_failed(id, error);
        } else {
            self.log_error_once(id, error);
        }
    }

    fn report_failed(&mut self, id: &AssetId, error: &str) {
        if let Some(ledger) = &mut self.ledger {
            ledger.failed(id, error);
        }
    }

    fn log_error_once(&mut self, id: &AssetId, error: &str) {
        if self.logged_errors.insert(id.clone()) {
            tracing::error!(asset_id = %id, error, "failed to load texture asset; keeping placeholder");
        }
    }
}
