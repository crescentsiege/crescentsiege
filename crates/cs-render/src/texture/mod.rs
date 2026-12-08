//! GPU texture streaming cache, placeholders, quality levels, and texture sequences
//! (TEX-010..014, TEX-020..021, REN-003).

mod format;
mod placeholder;
mod pool;
mod quality;
mod sequence;

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use cs_formats::texture::{ColorSpace, TextureShape};

use crate::resources::{AssetId, ResourceCache, UploadBudget, UploadQueue};
use crate::settings::{DEFAULT_UPLOAD_BUDGET, Quality, RenderSettings};
use crate::{ColourPipeline, GpuDevice, RenderError};

pub use format::{LoadedTextureInfo, TextureError, TextureViewKind, map_gpu_format};
pub use placeholder::DEFAULT_PLACEHOLDER_RGBA;
pub use quality::{GroupSet, TextureGroup, TextureGroups, TextureQualities};
pub use sequence::{TextureAsset, TextureSequenceHandle};

use format::{MipChunkData, PreparedTexture, device_caps, split_level_chunks, to_format_quality};
use placeholder::{DefaultPlaceholders, create_solid_placeholder, placeholder_upload_bytes};
pub(crate) use pool::panic_message;
use pool::{AssetLoader, WorkItem, WorkerContext, WorkerEvent, WorkerPool};
use sequence::{SequenceSlot, SequenceState};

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
    live_counter: Arc<AtomicUsize>,
}

impl GpuTexture {
    fn new(
        texture: wgpu::Texture,
        view: wgpu::TextureView,
        info: LoadedTextureInfo,
        live_counter: Arc<AtomicUsize>,
    ) -> Self {
        live_counter.fetch_add(1, Ordering::AcqRel);
        Self {
            texture,
            view,
            info,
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
/// texture.
#[derive(Debug, Clone)]
pub struct TextureHandle {
    slot: Arc<TextureSlot>,
    expected_kind: TextureViewKind,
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
    pool: WorkerPool,
    results: Receiver<WorkerEvent>,
    pending_loads: VecDeque<WorkItem>,
    in_flight: usize,
    workers_disconnected: bool,
    logged_errors: HashSet<AssetId>,
    live_gpu_textures: Arc<AtomicUsize>,
    qualities: TextureQualities,
    /// The group that new requests come from (SET-021); `None` for textures in no group.
    group: Option<TextureGroup>,
    /// Handles requested since [`Self::start_recording`], in request order (ENG-077).
    recording: Option<Vec<TextureAsset>>,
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
        let (tx, results) = mpsc::channel();
        let pool = WorkerPool::new(config.worker_threads, loader, context, tx)?;
        let defaults = Arc::new(DefaultPlaceholders::new(&gpu, config.color_pipeline));
        gpu.check_health()?;
        Ok(Self {
            gpu,
            config,
            defaults,
            textures: ResourceCache::default(),
            sequences: ResourceCache::default(),
            uploads: UploadQueue::new(config.upload_budget),
            pool,
            results,
            pending_loads: VecDeque::new(),
            in_flight: 0,
            workers_disconnected: false,
            logged_errors: HashSet::new(),
            live_gpu_textures: Arc::new(AtomicUsize::new(0)),
            qualities: TextureQualities::uniform(config.quality),
            group: None,
            recording: None,
        })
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

    pub fn worker_count(&self) -> usize {
        self.pool.worker_count()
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
            Err(RecvTimeoutError::Disconnected) => self.workers_lost().map(|()| false),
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
        let handle = self.request_texture(id, expected_kind);
        self.record(|| TextureAsset::Static(handle.clone()));
        handle
    }

    fn request_texture(&mut self, id: AssetId, expected_kind: TextureViewKind) -> TextureHandle {
        if let Some(slot) = self.textures.get(&id) {
            // SET-021: a texture a further group requests rises to that group's quality.
            self.prepare_again(&slot, Some(self.group));
            return TextureHandle { slot, expected_kind };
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
        self.schedule_work(WorkItem::Texture {
            id,
            slot: Arc::downgrade(&slot),
            quality: to_format_quality(prepared),
            generation: 0,
        });
        TextureHandle { slot, expected_kind }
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

    fn request_sequence(&mut self, id: AssetId, expected_kind: TextureViewKind) -> TextureSequenceHandle {
        if let Some(slot) = self.sequences.get(&id) {
            let frames = match &*slot.state.lock().unwrap_or_else(|e| e.into_inner()) {
                SequenceState::Ready { frames, .. } => {
                    frames.iter().map(|frame| frame.slot.clone()).collect()
                }
                _ => Vec::new(),
            };
            for frame in &frames {
                self.prepare_again(frame, Some(self.group));
            }
            return TextureSequenceHandle::new(slot, expected_kind);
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
        self.schedule_work(WorkItem::Sequence {
            id,
            slot: Arc::downgrade(&slot),
        });
        TextureSequenceHandle::new(slot, expected_kind)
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
        self.upload_frame_within(&mut UploadBudget::new(self.config.upload_budget))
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
                            | SlotState::Ready(_, Some(gpu_tex)) => SlotState::Ready(gpu_tex, None),
                            previous => previous,
                        };
                    }
                }
                Ok(())
            }
        };
        self.uploads.upload_within(frame, write)?;
        self.gpu.check_health()?;
        Ok(uploaded_bytes)
    }

    /// Reclaims cache keys whose last handles have been dropped (REN-003).
    pub fn prune(&mut self) {
        self.textures.prune();
        self.sequences.prune();
    }

    fn schedule_work(&mut self, item: WorkItem) {
        if self.workers_disconnected {
            match item {
                WorkItem::Texture { slot, .. } => {
                    if let Some(slot) = slot.upgrade() {
                        let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                        // A ready texture keeps its current version.
                        if !matches!(*state, SlotState::Ready(..)) {
                            *state = SlotState::Failed { placeholder: None };
                        }
                    }
                }
                WorkItem::Sequence { slot, .. } => {
                    if let Some(slot) = slot.upgrade() {
                        *slot.state.lock().unwrap_or_else(|e| e.into_inner()) = SequenceState::Failed;
                    }
                }
            }
            return;
        }
        if self.in_flight < self.config.max_in_flight {
            self.in_flight += 1;
            self.pool.submit(item);
        } else {
            self.pending_loads.push_back(item);
        }
    }

    fn dispatch_pending(&mut self) {
        while self.in_flight < self.config.max_in_flight {
            let Some(item) = self.pending_loads.pop_front() else {
                break;
            };
            let alive = match &item {
                WorkItem::Texture { slot, .. } => slot.strong_count() > 0,
                WorkItem::Sequence { slot, .. } => slot.strong_count() > 0,
            };
            if !alive {
                continue;
            }
            self.in_flight += 1;
            self.pool.submit(item);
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
                Err(TryRecvError::Disconnected) => return self.workers_lost().map(|()| applied),
            }
        }
    }

    /// Every worker thread has exited, so queued and in-flight jobs will never report back.
    /// Fails the loads that were waiting on them so that nothing waits forever.
    fn workers_lost(&mut self) -> Result<(), TextureError> {
        let had_work = self.in_flight > 0 || !self.pending_loads.is_empty();
        if !self.workers_disconnected {
            tracing::error!("all texture worker threads exited; failing outstanding loads");
        }
        self.workers_disconnected = true;
        self.in_flight = 0;
        self.pending_loads.clear();
        for slot in self.textures.live() {
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if let SlotState::Loading {
                placeholder,
                in_progress: None,
                ..
            } = &mut *state
            {
                let placeholder = placeholder.take();
                *state = SlotState::Failed { placeholder };
            }
        }
        for slot in self.sequences.live() {
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*state, SequenceState::Loading) {
                *state = SequenceState::Failed;
            }
        }
        if had_work {
            Err(TextureError::WorkersDisconnected)
        } else {
            Ok(())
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
                    self.log_error_once(&id, &error);
                    let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    let placeholder = match &mut *state {
                        SlotState::Loading { placeholder, .. } => placeholder.take(),
                        SlotState::Failed { placeholder } => placeholder.take(),
                        // A failed preparation leaves the current version bound.
                        SlotState::Ready(_, next) => {
                            *next = None;
                            return;
                        }
                    };
                    *state = SlotState::Failed { placeholder };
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
                    // Frames belong to the group that requested the sequence (SET-021).
                    let previous = self.set_request_group(slot.group);
                    let frames = frame_ids
                        .into_iter()
                        .map(|frame_id| self.load(frame_id))
                        .collect();
                    self.set_request_group(previous);
                    let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    *state = SequenceState::Ready { sequence, frames };
                }
            }
            WorkerEvent::SequenceFailed { id, slot, error } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                if let Some(slot) = slot.upgrade() {
                    self.log_error_once(&id, &error);
                    let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    *state = SequenceState::Failed;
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
                    self.log_error_once(&id, &error.to_string());
                    let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    let placeholder = match &mut *state {
                        SlotState::Loading { placeholder, .. } => placeholder.take(),
                        SlotState::Failed { placeholder } => placeholder.take(),
                        // A failed preparation leaves the current version bound.
                        SlotState::Ready(_, next) => {
                            *next = None;
                            return;
                        }
                    };
                    *state = SlotState::Failed { placeholder };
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
            self.log_error_once(&id, &error.to_string());
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            let placeholder = match &mut *state {
                SlotState::Loading { placeholder, .. } => placeholder.take(),
                SlotState::Failed { placeholder } => placeholder.take(),
                // A failed preparation leaves the current version bound.
                SlotState::Ready(_, next) => {
                    *next = None;
                    return;
                }
            };
            *state = SlotState::Failed { placeholder };
            return;
        }

        if chunks.is_empty() {
            self.log_error_once(&id, &TextureError::EmptyMipChain.to_string());
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            let placeholder = match &mut *state {
                SlotState::Loading { placeholder, .. } => placeholder.take(),
                SlotState::Failed { placeholder } => placeholder.take(),
                // A failed preparation leaves the current version bound.
                SlotState::Ready(_, next) => {
                    *next = None;
                    return;
                }
            };
            *state = SlotState::Failed { placeholder };
            return;
        }

        let info = prepared.info;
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
        let gpu_texture = GpuTexture::new(texture, view, info, self.live_gpu_textures.clone());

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
                self.log_error_once(&id, &error.to_string());
                let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                match &mut *state {
                    SlotState::Ready(_, next) => *next = None,
                    state => *state = SlotState::Failed { placeholder: None },
                }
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

    fn log_error_once(&mut self, id: &AssetId, error: &str) {
        if self.logged_errors.insert(id.clone()) {
            tracing::error!(asset_id = %id, error, "failed to load texture asset; keeping placeholder");
        }
    }
}
