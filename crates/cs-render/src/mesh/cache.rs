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

use super::{GpuIndices, GpuMesh, GpuMeshAsset, GpuPrimitive, MeshVertexLayout, layout::pack_vertices};
use crate::resources::{AssetId, ResourceCache, UploadBudget, UploadQueue, UploadSizeError};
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
struct MeshSlot {
    id: AssetId,
    gpu: GpuDevice,
    pending: Mutex<Option<PendingUpload>>,
    result: OnceLock<Result<GpuMeshAsset, MeshLoadError>>,
}

impl MeshSlot {
    fn fail(&self, error: MeshLoadError) {
        tracing::error!(asset = %self.id, %error, "mesh load failed");
        let _ = self.result.set(Err(error));
    }
}

/// A live user of a mesh asset. Cache entries and queued work hold weak references.
#[derive(Debug, Clone)]
pub struct MeshHandle(Arc<MeshSlot>);

impl MeshHandle {
    pub(super) fn gpu(&self) -> &GpuDevice {
        &self.0.gpu
    }

    pub fn id(&self) -> &AssetId {
        &self.0.id
    }

    pub fn shares_resource(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn state(&self) -> MeshLoadState {
        match self.0.result.get() {
            None => MeshLoadState::Loading,
            Some(Ok(_)) => MeshLoadState::Ready,
            Some(Err(_)) => MeshLoadState::Failed,
        }
    }

    /// Borrows the shared geometry once all of its bytes have been uploaded.
    pub fn asset(&self) -> Option<&GpuMeshAsset> {
        self.0.result.get()?.as_ref().ok()
    }

    pub fn error(&self) -> Option<&MeshLoadError> {
        self.0.result.get()?.as_ref().err()
    }
}

/// Asset-ID resource cache with worker-thread decoding and budgeted GPU uploads.
#[derive(Debug)]
pub struct MeshCache {
    gpu: GpuDevice,
    config: MeshCacheConfig,
    slots: ResourceCache<MeshSlot>,
    waiting: VecDeque<Weak<MeshSlot>>,
    requests: Sender<AssetId>,
    results: Receiver<Result<PreparedAsset, MeshLoadError>>,
    /// A worker result received by [`MeshCache::wait_for_worker`] and not yet applied.
    received: Option<Result<PreparedAsset, MeshLoadError>>,
    decoding: Option<Weak<MeshSlot>>,
    uploading: Option<Weak<MeshSlot>>,
    worker_disconnected: bool,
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
        let (requests, work) = mpsc::channel();
        let (result, results) = mpsc::channel();
        // The worker exits when the cache drops. A blocked caller-supplied loader
        // cannot hold up cache destruction or keep a mesh handle alive.
        thread::Builder::new()
            .name("mesh-worker".into())
            .spawn(move || {
                while let Ok(id) = work.recv() {
                    // A panicking loader or decoder still reports back, so the cache never
                    // waits on a job that cannot finish.
                    let prepared = catch_unwind(AssertUnwindSafe(|| {
                        loader(&id)
                            .map_err(|error| MeshLoadError::Loader(error.to_string()))
                            .and_then(|bytes| PreparedAsset::new(&bytes, max_buffer_size, colour_pipeline))
                    }))
                    .unwrap_or_else(|panic| {
                        Err(MeshLoadError::Loader(crate::texture::panic_message(
                            panic.as_ref(),
                        )))
                    });
                    if result.send(prepared).is_err() {
                        break;
                    }
                }
            })
            .map_err(MeshLoadError::Worker)?;
        Ok(Self {
            gpu,
            config,
            slots: ResourceCache::default(),
            waiting: VecDeque::new(),
            requests,
            results,
            received: None,
            decoding: None,
            uploading: None,
            worker_disconnected: false,
        })
    }

    pub fn config(&self) -> MeshCacheConfig {
        self.config
    }

    pub fn counts(&self) -> crate::resources::CacheCounts {
        let mut counts = crate::resources::CacheCounts::default();
        for slot in self.slots.live() {
            match MeshHandle(slot).state() {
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
        self.waiting.retain(|slot| slot.strong_count() > 0);
    }

    pub fn load(&mut self, id: AssetId) -> MeshHandle {
        if let Some(slot) = self.slots.get(&id) {
            return MeshHandle(slot);
        }
        let Ok(slot) = self.slots.get_or_try_insert_with(id.clone(), || {
            Ok::<_, Infallible>(MeshSlot {
                id,
                gpu: self.gpu.clone(),
                pending: Mutex::default(),
                result: OnceLock::new(),
            })
        });
        self.waiting.push_back(Arc::downgrade(&slot));
        self.dispatch();
        MeshHandle(slot)
    }

    /// True while a load is being decoded, waiting for the worker or uploading.
    pub fn has_pending_work(&self) -> bool {
        self.decoding.is_some()
            || self.received.is_some()
            || self
                .uploading
                .as_ref()
                .is_some_and(|slot| slot.strong_count() > 0)
            || self.waiting.iter().any(|slot| slot.strong_count() > 0)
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
        if self.decoding.is_none() {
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
            Err(RecvTimeoutError::Disconnected) => {
                self.received = Some(Err(MeshLoadError::Disconnected));
                Ok(true)
            }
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
        self.upload_frame_within(&mut UploadBudget::new(self.config.upload_budget))
    }

    /// As [`Self::upload_frame`], drawing from `frame`, the frame's one upload budget that the frame's other uploads
    /// share (REN-003, ENG-048, Q-1650). A mesh is written in aligned parts, each cut to what the frame has left, so
    /// every part fits whole and the rest of the mesh waits for the next frame; below one aligned write it collects
    /// nothing, and the next frame does.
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
                remaining -= upload.write_frame(self.gpu.queue(), remaining)?;
                if !upload.buffers.is_empty() {
                    break;
                }
            }
            if let Some(upload) = pending.take() {
                let _ = slot.result.set(Ok(upload.asset));
            }
            self.uploading = None;
        }
        frame.spend(limit - remaining);
        self.gpu.check_health()?;
        Ok(limit - remaining)
    }

    fn dispatch(&mut self) {
        while self.decoding.is_none()
            && let Some(pending) = self.waiting.pop_front()
        {
            let Some(slot) = pending.upgrade() else { continue };
            if self.worker_disconnected || self.requests.send(slot.id.clone()).is_err() {
                self.worker_disconnected = true;
                slot.fail(MeshLoadError::Disconnected);
            } else {
                self.decoding = Some(pending);
            }
        }
    }

    fn collect_result(&mut self) -> Option<Arc<MeshSlot>> {
        self.uploading = None;
        while self.decoding.is_some() {
            let received = self.received.take().map_or_else(|| self.results.try_recv(), Ok);
            let result = match received {
                Ok(prepared) => prepared,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    self.worker_disconnected = true;
                    Err(MeshLoadError::Disconnected)
                }
            };
            let slot = self.decoding.take().and_then(|slot| slot.upgrade());
            self.dispatch();
            if let Some(slot) = slot {
                match result {
                    Ok(asset) => {
                        let upload = asset.allocate(self.gpu.device());
                        *slot.pending.lock().unwrap_or_else(|err| err.into_inner()) = Some(upload);
                        self.uploading = Some(Arc::downgrade(&slot));
                        return Some(slot);
                    }
                    Err(error) => slot.fail(error),
                }
            }
        }
        None
    }
}

#[derive(Debug)]
struct PreparedAsset {
    document: Document,
    materials: Vec<Material>,
    meshes: Vec<(Bounds, Vec<PreparedPrimitive>)>,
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
        Ok(Self {
            document: asset.gltf().document().clone(),
            materials: asset.materials().to_vec(),
            meshes,
        })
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
