use std::collections::VecDeque;
use std::convert::Infallible;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use cs_formats::gltf::Document;
use cs_formats::mesh::{Bounds, Indices, Material, MeshAsset, MeshError, ProgressiveMesh};

use crate::ColourPipeline;

use super::ledger::{MeshHold, MeshKeeper, MeshLedger};
use super::{GpuIndices, GpuMesh, GpuMeshAsset, GpuPrimitive, MeshVertexLayout, layout::pack_vertices};
use crate::resources::{
    AssetId, LoadJob, ResourceCache, Scheduled, UploadBudget, UploadQueue, UploadSizeError,
};
use crate::settings::DEFAULT_UPLOAD_BUDGET;
use crate::{GpuDevice, RenderError, RenderSettings};

const ALIGNMENT: usize = wgpu::COPY_BUFFER_ALIGNMENT as usize;

/// Per-cache streaming configuration (REN-003).
#[derive(Debug, Clone, Copy)]
pub struct MeshCacheConfig {
    pub upload_budget: usize,
}

impl Default for MeshCacheConfig {
    fn default() -> Self {
        Self {
            upload_budget: DEFAULT_UPLOAD_BUDGET,
        }
    }
}

impl MeshCacheConfig {
    pub fn from_settings(settings: &RenderSettings) -> Self {
        Self {
            upload_budget: settings.upload_budget,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MeshLoadError {
    #[error("mesh upload budget must be at least {ALIGNMENT} bytes")]
    Budget,
    #[error("cannot start mesh worker: {0}")]
    Worker(#[source] std::io::Error),
    #[error("mesh worker disconnected")]
    Disconnected,
    /// The mesh's job was dropped before it ran: a held load released, a cancelled task, a pool that has quit
    /// (ENG-046, ENG-131).
    #[error("the mesh's load was dropped before it ran")]
    Dropped,
    /// The host refused the mesh's request: it has no entry (ENG-065's `limit`), so it is never read.
    #[error("the mesh's request was refused")]
    Refused,
    #[error("mesh {0} is still loading but nothing is pending for it")]
    Stalled(AssetId),
    #[error("{operation} did not finish within {timeout:?}")]
    Timeout {
        operation: &'static str,
        timeout: Duration,
    },
    #[error("mesh byte loader: {0}")]
    Loader(String),
    #[error("invalid mesh: {0}")]
    Format(#[from] MeshError),
    #[error("mesh buffer size {bytes} exceeds the GPU limit of {max} bytes")]
    BufferSize { bytes: u64, max: u64 },
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error(transparent)]
    Upload(#[from] UploadSizeError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshLoadState {
    Loading,
    Ready,
    Failed,
}

#[derive(Debug)]
pub(super) struct MeshSlot {
    pub(super) id: AssetId,
    gpu: GpuDevice,
    pending: Mutex<Option<PendingUpload>>,
    result: OnceLock<Result<GpuMeshAsset, MeshLoadError>>,
}

impl MeshSlot {
    fn state(&self) -> MeshLoadState {
        match self.result.get() {
            None => MeshLoadState::Loading,
            Some(Ok(_)) => MeshLoadState::Ready,
            Some(Err(_)) => MeshLoadState::Failed,
        }
    }
}

/// A live user of a mesh asset. Cache entries and queued work hold weak references; in a cache with a
/// [`MeshLedger`], dropping the last handle makes the mesh's asset entry unreferenced, and the mesh stays for the
/// entry's keep time (ENG-062).
#[derive(Debug, Clone)]
pub struct MeshHandle {
    slot: Arc<MeshSlot>,
    /// The request's hold on the mesh's asset entry, in a cache with a ledger: kept, never read.
    _hold: Option<MeshHold>,
}

impl MeshHandle {
    pub(super) fn gpu(&self) -> &GpuDevice {
        &self.slot.gpu
    }

    pub fn id(&self) -> &AssetId {
        &self.slot.id
    }

    pub fn shares_resource(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.slot, &other.slot)
    }

    pub fn state(&self) -> MeshLoadState {
        self.slot.state()
    }

    /// Borrows the shared geometry once all of its bytes have been uploaded.
    pub fn asset(&self) -> Option<&GpuMeshAsset> {
        self.slot.result.get()?.as_ref().ok()
    }

    pub fn error(&self) -> Option<&MeshLoadError> {
        self.slot.result.get()?.as_ref().err()
    }
}

/// The host's asset manager, whose entries a cache's meshes are (ENG-050).
struct Ledger(Box<dyn MeshLedger>);

impl fmt::Debug for Ledger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MeshLedger")
    }
}

/// A mesh's decoded asset or its failure, for its slot.
type MeshResult = (Weak<MeshSlot>, Result<PreparedAsset, MeshLoadError>);

type MeshLoader = Arc<dyn Fn(&AssetId) -> Result<Vec<u8>, String> + Send + Sync>;

/// What a mesh job needs besides its slot: the byte loader, the device's buffer limit and the colour pipeline.
#[derive(Clone)]
struct Decoder {
    loader: MeshLoader,
    max_buffer_size: u64,
    colour_pipeline: ColourPipeline,
}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("max_buffer_size", &self.max_buffer_size)
            .finish_non_exhaustive()
    }
}

/// Asset-ID resource cache with worker-thread decoding and budgeted GPU uploads. Its loads run on the host's pool
/// when its ledger takes them (ENG-040), else on a worker thread of its own, `mesh-worker`, started by its first
/// load.
#[derive(Debug)]
pub struct MeshCache {
    gpu: GpuDevice,
    config: MeshCacheConfig,
    slots: ResourceCache<MeshSlot>,
    decoder: Decoder,
    /// The cache's own worker, which runs its jobs in request order; `None` until a job first needs it.
    worker: Option<Sender<LoadJob>>,
    /// Where every job reports, whichever thread runs it.
    events: Sender<MeshResult>,
    results: Receiver<MeshResult>,
    /// A worker result received by [`MeshCache::wait_for_worker`] and not yet applied.
    received: Option<MeshResult>,
    /// Jobs whose results the cache has not applied yet, the one in `received` included.
    in_flight: usize,
    uploading: Option<Weak<MeshSlot>>,
    /// Bytes written by [`Self::upload_frame`], with the cache's own budget rather than the frame's, since
    /// [`Self::take_unbudgeted_bytes`] (ENG-121).
    unbudgeted: usize,
    /// The host's asset manager, whose entries the meshes are (ENG-050); `None` for a cache of its own, whose meshes
    /// go when their last handle does.
    ledger: Option<Ledger>,
}

impl MeshCache {
    /// Starts a worker with a caller-supplied asset byte loader, e.g. a package resolver.
    pub fn new<F, E>(gpu: GpuDevice, config: MeshCacheConfig, loader: F) -> Result<Self, MeshLoadError>
    where
        F: Fn(&AssetId) -> Result<Vec<u8>, E> + Send + Sync + 'static,
        E: fmt::Display,
    {
        Self::with_colour_pipeline(gpu, config, ColourPipeline::Gamma, loader)
    }

    pub fn with_colour_pipeline<F, E>(
        gpu: GpuDevice,
        config: MeshCacheConfig,
        colour_pipeline: ColourPipeline,
        loader: F,
    ) -> Result<Self, MeshLoadError>
    where
        F: Fn(&AssetId) -> Result<Vec<u8>, E> + Send + Sync + 'static,
        E: fmt::Display,
    {
        if config.upload_budget < ALIGNMENT {
            return Err(MeshLoadError::Budget);
        }
        gpu.check_health()?;
        let max_buffer_size = gpu.device().limits().max_buffer_size;
        let (events, results) = mpsc::channel();
        Ok(Self {
            gpu,
            config,
            slots: ResourceCache::default(),
            decoder: Decoder {
                loader: Arc::new(move |id: &AssetId| loader(id).map_err(|error| error.to_string())),
                max_buffer_size,
                colour_pipeline,
            },
            worker: None,
            events,
            results,
            received: None,
            in_flight: 0,
            uploading: None,
            unbudgeted: 0,
            ledger: None,
        })
    }

    /// Makes every mesh requested from now on an entry of the host's asset manager (ENG-050): its handles hold the
    /// entry, the entry keeps the mesh resident for its keep time once unreferenced (ENG-062) and frees its GPU
    /// buffers when released, and each mesh's end is reported, resident with its GPU bytes (ENG-060) or failed. A
    /// mesh requested before keeps going when its last handle does until it is requested again.
    pub fn set_ledger(&mut self, ledger: Box<dyn MeshLedger>) {
        self.ledger = Some(Ledger(ledger));
    }

    /// The cache's own worker threads, `mesh-worker`: 1 once a job has needed it, 0 until then, and for good in a cache
    /// whose ledger runs its jobs on the host's pool (ENG-040).
    pub fn worker_count(&self) -> usize {
        usize::from(self.worker.is_some())
    }

    /// Whether the meshes are entries of the host's asset manager ([`Self::set_ledger`]).
    pub fn is_managed(&self) -> bool {
        self.ledger.is_some()
    }

    /// The request's hold on `slot`'s entry, in a cache with a ledger. A new entry for a slot that has already
    /// finished (one requested before the ledger, or one whose entry was released while a handle kept it) is told at
    /// once how it ended.
    fn enter(&mut self, slot: &Arc<MeshSlot>) -> Option<MeshHold> {
        let Ledger(ledger) = self.ledger.as_mut()?;
        let entry = ledger.request(&slot.id, MeshKeeper::new(slot));
        if entry.new {
            match slot.result.get() {
                Some(Ok(asset)) => ledger.resident(&slot.id, asset),
                Some(Err(error)) => ledger.failed(&slot.id, error),
                None => {}
            }
        }
        Some(entry.hold)
    }

    /// `slot`'s load failed with `error`: its holders draw nothing (ENG-056). A managed mesh's failure is told to its
    /// entry and logged by the asset manager, once per ID with its reason (ENG-055); a mesh of a cache of its own is
    /// logged here.
    fn fail(&mut self, slot: &MeshSlot, error: MeshLoadError) {
        if let Some(Ledger(ledger)) = &mut self.ledger {
            ledger.failed(&slot.id, &error);
        } else {
            tracing::error!(asset = %slot.id, %error, "mesh load failed");
        }
        let _ = slot.result.set(Err(error));
    }

    pub fn config(&self) -> MeshCacheConfig {
        self.config
    }

    pub fn counts(&self) -> crate::resources::CacheCounts {
        let mut counts = crate::resources::CacheCounts::default();
        for slot in self.slots.live() {
            match slot.state() {
                MeshLoadState::Loading => counts.loading += 1,
                MeshLoadState::Ready => counts.ready += 1,
                MeshLoadState::Failed => counts.failed += 1,
            }
        }
        counts
    }

    /// The IDs of live meshes whose load failed, sorted: each draws nothing (ENG-056).
    pub fn failed_ids(&self) -> Vec<AssetId> {
        let mut ids: Vec<_> = self
            .slots
            .live()
            .filter(|slot| matches!(slot.result.get(), Some(Err(_))))
            .map(|slot| slot.id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub fn is_cached(&self, id: &AssetId) -> bool {
        self.slots.get(id).is_some()
    }

    pub fn prune(&mut self) {
        self.slots.prune();
    }

    pub fn load(&mut self, id: AssetId) -> MeshHandle {
        if let Some(slot) = self.slots.get(&id) {
            let hold = self.enter(&slot);
            return MeshHandle { slot, _hold: hold };
        }
        let Ok(slot) = self.slots.get_or_try_insert_with(id.clone(), || {
            Ok::<_, Infallible>(MeshSlot {
                id,
                gpu: self.gpu.clone(),
                pending: Mutex::default(),
                result: OnceLock::new(),
            })
        });
        let hold = self.enter(&slot);
        self.schedule(&slot);
        MeshHandle { slot, _hold: hold }
    }

    /// True while a load is waiting for a worker, being decoded, or uploading.
    pub fn has_pending_work(&self) -> bool {
        self.in_flight > 0
            || self
                .uploading
                .as_ref()
                .is_some_and(|slot| slot.strong_count() > 0)
    }

    /// Blocks the calling thread, without spinning, until the worker finishes the asset it is
    /// decoding; at most `timeout`. Returns immediately when an upload is in progress (the next
    /// [`Self::upload_frame`] makes progress) or when nothing is being decoded.
    ///
    /// Returns `Ok(true)` if the next frame has work, `Ok(false)` when idle, and
    /// [`MeshLoadError::Timeout`] when the worker is still busy after `timeout`.
    pub fn wait_for_worker(&mut self, timeout: Duration) -> Result<bool, MeshLoadError> {
        if self.received.is_some()
            || self
                .uploading
                .as_ref()
                .is_some_and(|slot| slot.strong_count() > 0)
        {
            return Ok(true);
        }
        if self.in_flight == 0 {
            return Ok(false);
        }
        match self.results.recv_timeout(timeout) {
            Ok(result) => {
                self.received = Some(result);
                Ok(true)
            }
            Err(RecvTimeoutError::Timeout) => Err(MeshLoadError::Timeout {
                operation: "waiting for the mesh worker",
                timeout,
            }),
            // The cache holds a sender, so this never happens.
            Err(RecvTimeoutError::Disconnected) => Err(MeshLoadError::Disconnected),
        }
    }

    /// Runs upload frames until `handle` is ready or failed, blocking on the worker between
    /// frames instead of polling. Fails with [`MeshLoadError::Timeout`] after `timeout`.
    /// Returns the bytes uploaded. Intended for loading screens, tools and tests.
    pub fn finish(&mut self, handle: &MeshHandle, timeout: Duration) -> Result<usize, MeshLoadError> {
        let deadline = Instant::now() + timeout;
        let mut uploaded = 0usize;
        loop {
            if handle.state() != MeshLoadState::Loading {
                return Ok(uploaded);
            }
            uploaded = uploaded.saturating_add(self.upload_frame()?);
            if handle.state() != MeshLoadState::Loading {
                return Ok(uploaded);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let timed_out = MeshLoadError::Timeout {
                operation: "loading a mesh",
                timeout,
            };
            if remaining.is_zero() {
                return Err(timed_out);
            }
            match self.wait_for_worker(remaining) {
                Ok(true) => {}
                // Idle while the handle still loads: it was never dispatched or its result was
                // lost. Report it instead of waiting forever.
                Ok(false) => {
                    if handle.state() == MeshLoadState::Loading {
                        return Err(MeshLoadError::Stalled(handle.id().clone()));
                    }
                }
                Err(MeshLoadError::Timeout { .. }) => return Err(timed_out),
                Err(error) => return Err(error),
            }
        }
    }

    /// Collects worker results and writes at most one frame's budget. Call before
    /// recording the frame and submit the frame on the same queue. Never blocks; see
    /// [`Self::wait_for_worker`] for waiting between frames without spinning.
    pub fn upload_frame(&mut self) -> Result<usize, MeshLoadError> {
        let written = self.upload_frame_within(&mut UploadBudget::new(self.config.upload_budget))?;
        self.unbudgeted = self.unbudgeted.saturating_add(written);
        Ok(written)
    }

    /// The bytes [`Self::upload_frame`] wrote since the last call, outside any frame's shared budget: a blocking
    /// load's uploads ([`Self::finish`]). A host that counts its frames' uploads adds them to the frame's figure
    /// (ENG-121, Q-1653).
    pub fn take_unbudgeted_bytes(&mut self) -> usize {
        std::mem::take(&mut self.unbudgeted)
    }

    /// Bytes waiting to be written to the GPU: what is left of the mesh being uploaded and the whole of a decoded
    /// mesh the cache has received from its worker and not yet started (ENG-121's pending upload bytes). A mesh the
    /// worker has not handed over yet is not counted.
    pub fn upload_pending_bytes(&self) -> usize {
        let uploading = self.uploading.as_ref().and_then(Weak::upgrade).map_or(0, |slot| {
            slot.pending
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .as_ref()
                .map_or(0, PendingUpload::remaining_bytes)
        });
        let received = match &self.received {
            Some((_, Ok(prepared))) => prepared.upload_bytes(),
            _ => 0,
        };
        uploading.saturating_add(received)
    }

    /// As [`Self::upload_frame`], drawing from `frame`, the frame's one upload budget that the frame's other uploads
    /// share (REN-003, ENG-048, Q-1650). A mesh is written in aligned parts, each cut to what the frame has left, so
    /// every part fits whole and the rest of the mesh waits for the next frame; below one aligned write it collects
    /// nothing, and the next frame does. A mesh whose write fails fails with [`MeshLoadError::Upload`], and the frame
    /// goes on with the next mesh; only a lost device ends the frame with an error.
    pub fn upload_frame_within(&mut self, frame: &mut UploadBudget) -> Result<usize, MeshLoadError> {
        self.gpu.check_health()?;
        let limit = frame.left();
        let mut remaining = limit;
        while remaining >= ALIGNMENT {
            let slot = self.uploading.as_ref().and_then(Weak::upgrade);
            let Some(slot) = slot.or_else(|| self.collect_result()) else {
                break;
            };
            let mut pending = slot.pending.lock().unwrap_or_else(|err| err.into_inner());
            if let Some(upload) = pending.as_mut() {
                match upload.write_frame(self.gpu.queue(), remaining) {
                    Ok(written) => {
                        remaining -= written;
                        if !upload.buffers.is_empty() {
                            break;
                        }
                    }
                    Err(error) => {
                        // A write the upload refuses fails the mesh, which writes nothing more: its buffers are
                        // freed, its holders draw nothing and its entry is told (ENG-051, ENG-055, ENG-056). The
                        // frame's other uploads go on.
                        *pending = None;
                        drop(pending);
                        self.uploading = None;
                        self.fail(&slot, MeshLoadError::Upload(error));
                        continue;
                    }
                }
            }
            if let Some(upload) = pending.take() {
                // ENG-060, Q-1657: the entry is charged its GPU buffers and the CPU data the asset keeps.
                let ready = slot.result.get_or_init(|| Ok(upload.asset));
                if let (Some(Ledger(ledger)), Ok(asset)) = (&mut self.ledger, ready) {
                    ledger.resident(&slot.id, asset);
                }
            }
            self.uploading = None;
        }
        frame.spend(limit - remaining);
        self.gpu.check_health()?;
        Ok(limit - remaining)
    }

    /// Runs `slot`'s load: on the host's pool when the ledger takes it (ENG-040, ENG-042), else on the cache's own
    /// worker. A load the ledger refuses (a request without an entry, ENG-065's `limit`) fails at once, unread.
    fn schedule(&mut self, slot: &Arc<MeshSlot>) {
        let job = self.job(slot);
        let job = match &mut self.ledger {
            Some(Ledger(ledger)) => match ledger.load(&slot.id, job) {
                Scheduled::Taken => {
                    self.in_flight += 1;
                    return;
                }
                Scheduled::Refused(job) => {
                    job.forget();
                    let _ = slot.result.set(Err(MeshLoadError::Refused));
                    return;
                }
                Scheduled::Own(job) => job,
            },
            None => job,
        };
        self.in_flight += 1;
        if self.worker.is_none() {
            match Self::start_worker() {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    // Dropped unrun, the job fails its mesh.
                    tracing::error!(%error, "the mesh worker could not start");
                    return;
                }
            }
        }
        if let Some(worker) = &self.worker
            && let Err(mpsc::SendError(job)) = worker.send(job)
        {
            self.worker = None;
            drop(job);
        }
    }

    /// The cache's own worker, which runs its jobs in request order until the cache drops. A blocked caller-supplied
    /// loader cannot hold up cache destruction or keep a mesh handle alive.
    fn start_worker() -> std::io::Result<Sender<LoadJob>> {
        let (jobs, work) = mpsc::channel::<LoadJob>();
        thread::Builder::new().name("mesh-worker".into()).spawn(move || {
            while let Ok(job) = work.recv() {
                job.run();
            }
        })?;
        Ok(jobs)
    }

    /// `slot`'s load as a job that reports to the cache: read and decode on whichever thread runs it, the host's pool
    /// or the cache's own worker; never read when the slot's last handle is gone (ENG-046); a panic is caught and
    /// fails the mesh; dropped unrun, it fails the mesh with [`MeshLoadError::Dropped`].
    fn job(&self, slot: &Arc<MeshSlot>) -> LoadJob {
        let weak = Arc::downgrade(slot);
        let id = slot.id.clone();
        let decoder = self.decoder.clone();
        let events = self.events.clone();
        LoadJob::new(move |run| {
            // Dropped unrun, or every handle gone before it started: never read (ENG-046).
            let result = if !run || weak.strong_count() == 0 {
                Err(MeshLoadError::Dropped)
            } else {
                catch_unwind(AssertUnwindSafe(|| {
                    (decoder.loader)(&id)
                        .map_err(MeshLoadError::Loader)
                        .and_then(|bytes| {
                            PreparedAsset::new(&bytes, decoder.max_buffer_size, decoder.colour_pipeline)
                        })
                }))
                .unwrap_or_else(|panic| {
                    Err(MeshLoadError::Loader(crate::texture::panic_message(
                        panic.as_ref(),
                    )))
                })
            };
            let _ = events.send((weak, result));
        })
    }

    /// The next decoded mesh, its buffers allocated and its upload started; a failed one fails its slot.
    fn collect_result(&mut self) -> Option<Arc<MeshSlot>> {
        self.uploading = None;
        loop {
            let (slot, result) = match self.received.take() {
                Some(received) => received,
                None => match self.results.try_recv() {
                    Ok(received) => received,
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => return None,
                },
            };
            self.in_flight = self.in_flight.saturating_sub(1);
            let Some(slot) = slot.upgrade() else {
                continue;
            };
            match result {
                Ok(asset) => {
                    let upload = asset.allocate(self.gpu.device());
                    *slot.pending.lock().unwrap_or_else(|err| err.into_inner()) = Some(upload);
                    self.uploading = Some(Arc::downgrade(&slot));
                    return Some(slot);
                }
                Err(error) => self.fail(&slot, error),
            }
        }
    }
}

#[derive(Debug)]
struct PreparedAsset {
    document: Document,
    materials: Vec<Material>,
    meshes: Vec<(Bounds, Vec<PreparedPrimitive>)>,
    /// The CPU memory the ready asset keeps ([`GpuMeshAsset::cpu_bytes`]).
    cpu_bytes: u64,
}

#[derive(Debug)]
struct PreparedPrimitive {
    bounds: Bounds,
    material: Option<usize>,
    vertex_count: u32,
    vertices: Vec<u8>,
    indices: Option<PreparedIndices>,
    progressive: Option<ProgressiveMesh>,
}

#[derive(Debug)]
struct PreparedIndices {
    format: wgpu::IndexFormat,
    count: u32,
    bytes: Vec<u8>,
}

impl PreparedAsset {
    fn new(bytes: &[u8], max: u64, colour_pipeline: ColourPipeline) -> Result<Self, MeshLoadError> {
        let asset = MeshAsset::from_slice(bytes)?;
        let mut meshes = Vec::with_capacity(asset.meshes().len());
        for mesh in asset.meshes() {
            let mut primitives = Vec::with_capacity(mesh.primitives.len());
            for primitive in &mesh.primitives {
                let vertex_count = primitive.positions.len() as u32;
                let size = u64::from(vertex_count) * MeshVertexLayout::STRIDE as u64;
                check_buffer_size(size, max)?;
                let indices = match &primitive.indices {
                    Indices::None => None,
                    Indices::U16(indices) => Some(PreparedIndices::new(
                        indices,
                        wgpu::IndexFormat::Uint16,
                        u16::to_le_bytes,
                        max,
                    )?),
                    Indices::U32(indices) => Some(PreparedIndices::new(
                        indices,
                        wgpu::IndexFormat::Uint32,
                        u32::to_le_bytes,
                        max,
                    )?),
                };
                primitives.push(PreparedPrimitive {
                    bounds: primitive.bounds,
                    material: primitive.material,
                    vertex_count,
                    vertices: pack_vertices(primitive, colour_pipeline),
                    indices,
                    progressive: primitive.progressive.clone(),
                });
            }
            meshes.push((mesh.bounds, primitives));
        }
        let document = asset.gltf().document().clone();
        let materials = asset.materials().to_vec();
        let cpu_bytes = kept_bytes(&document, &materials, &meshes);
        Ok(Self {
            document,
            materials,
            meshes,
            cpu_bytes,
        })
    }

    /// The bytes its buffers will write: each primitive's vertices and padded indices.
    fn upload_bytes(&self) -> usize {
        self.meshes
            .iter()
            .flat_map(|(_, primitives)| primitives)
            .map(|primitive| {
                primitive.vertices.len()
                    + primitive
                        .indices
                        .as_ref()
                        .map_or(0, |indices| indices.bytes.len())
            })
            .sum()
    }

    fn allocate(self, device: &wgpu::Device) -> PendingUpload {
        let mut buffers = VecDeque::new();
        let meshes = self
            .meshes
            .into_iter()
            .map(|(bounds, primitives)| GpuMesh {
                bounds,
                primitives: primitives
                    .into_iter()
                    .map(|primitive| {
                        let vertex_buffer = allocate_buffer(
                            &mut buffers,
                            device,
                            wgpu::BufferUsages::VERTEX,
                            primitive.vertices,
                        );
                        let indices = primitive.indices.map(|indices| GpuIndices {
                            buffer: allocate_buffer(
                                &mut buffers,
                                device,
                                wgpu::BufferUsages::INDEX,
                                indices.bytes,
                            ),
                            format: indices.format,
                            count: indices.count,
                        });
                        GpuPrimitive {
                            bounds: primitive.bounds,
                            material: primitive.material,
                            vertex_buffer,
                            vertex_count: primitive.vertex_count,
                            indices,
                            progressive: primitive.progressive.map(Arc::new),
                        }
                    })
                    .collect(),
            })
            .collect();
        let asset = GpuMeshAsset {
            document: self.document,
            meshes,
            materials: self.materials,
            cpu_bytes: self.cpu_bytes,
        };
        PendingUpload { asset, buffers }
    }
}

impl PreparedIndices {
    fn new<T: Copy, const N: usize>(
        indices: &[T],
        format: wgpu::IndexFormat,
        encode: impl Fn(T) -> [u8; N],
        max: u64,
    ) -> Result<Self, MeshLoadError> {
        let count = indices.len() as u32;
        let size = (indices.len() * N).next_multiple_of(ALIGNMENT);
        check_buffer_size(size as u64, max)?;
        let mut bytes = Vec::with_capacity(size);
        bytes.extend(indices.iter().copied().flat_map(encode));
        bytes.resize(size, 0);
        Ok(Self { format, count, bytes })
    }
}

/// The CPU memory a ready asset keeps (ENG-060, Q-1657): the asset's value, its document and materials, a record per
/// mesh and primitive, and each primitive's progressive records. The packed vertices and encoded indices are staging
/// data, freed once written, and not counted.
fn kept_bytes(
    document: &Document,
    materials: &[Material],
    meshes: &[(Bounds, Vec<PreparedPrimitive>)],
) -> u64 {
    let records = meshes.iter().map(|(_, primitives)| {
        let primitives = primitives
            .iter()
            .map(|primitive| {
                let progressive = primitive.progressive.as_ref().map_or(0, super::progressive_bytes);
                (size_of::<GpuPrimitive>() as u64).saturating_add(progressive)
            })
            .fold(0, u64::saturating_add);
        (size_of::<GpuMesh>() as u64).saturating_add(primitives)
    });
    [
        size_of::<GpuMeshAsset>() as u64,
        super::document_bytes(document),
        super::materials_bytes(materials),
    ]
    .into_iter()
    .chain(records)
    .fold(0, u64::saturating_add)
}

fn check_buffer_size(bytes: u64, max: u64) -> Result<(), MeshLoadError> {
    if bytes > max {
        Err(MeshLoadError::BufferSize { bytes, max })
    } else {
        Ok(())
    }
}

#[derive(Debug)]
struct BufferUpload {
    buffer: wgpu::Buffer,
    bytes: Vec<u8>,
    offset: usize,
}

#[derive(Debug)]
struct PendingUpload {
    asset: GpuMeshAsset,
    buffers: VecDeque<BufferUpload>,
}

impl PendingUpload {
    /// The bytes its buffers have still to write.
    fn remaining_bytes(&self) -> usize {
        self.buffers
            .iter()
            .map(|upload| upload.bytes.len() - upload.offset)
            .sum()
    }

    fn write_frame(&mut self, queue: &wgpu::Queue, budget: usize) -> Result<usize, UploadSizeError> {
        let mut remaining = budget - budget % ALIGNMENT;
        let mut uploads = UploadQueue::new(budget);
        for buffer in &mut self.buffers {
            if remaining == 0 {
                break;
            }
            let len = (buffer.bytes.len() - buffer.offset).min(remaining);
            uploads.enqueue(len, (buffer, len))?;
            remaining -= len;
        }
        let written = uploads.upload_frame(|(upload, len)| {
            let end = upload.offset + len;
            if let Some(bytes) = upload.bytes.get(upload.offset..end) {
                queue.write_buffer(&upload.buffer, upload.offset as u64, bytes);
            }
            upload.offset = end;
            Ok::<_, UploadSizeError>(())
        })?;
        while self
            .buffers
            .front()
            .is_some_and(|upload| upload.offset == upload.bytes.len())
        {
            self.buffers.pop_front();
        }
        Ok(written)
    }
}

fn allocate_buffer(
    buffers: &mut VecDeque<BufferUpload>,
    device: &wgpu::Device,
    usage: wgpu::BufferUsages,
    bytes: Vec<u8>,
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shared mesh buffer"),
        size: bytes.len() as u64,
        usage: usage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    buffers.push_back(BufferUpload {
        buffer: buffer.clone(),
        bytes,
        offset: 0,
    });
    buffer
}

#[cfg(test)]
#[cfg(feature = "gpu")]
mod tests;
