//! Texture parsing and preparation jobs (TEX-014), and the cache's own bounded worker threads that run them when its
//! host does not (ENG-040).

use std::collections::VecDeque;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::{self, JoinHandle};

use cs_formats::texture::sequence::Sequence;
use cs_formats::texture::{ColorSpace, DeviceCaps, Quality as FormatQuality, TextureShape};

use crate::ColourPipeline;
use crate::resources::{AssetId, LoadJob};
use crate::texture::TextureSlot;
use crate::texture::format::{PreparedTexture, TextureError, build_prepared_texture};
use crate::texture::sequence::SequenceSlot;

/// Type-erased asset byte loader supplied by the caller (e.g. wrapping `cs_pack_core::Resolver`).
pub(crate) type AssetLoader = Arc<dyn Fn(&AssetId) -> Result<Vec<u8>, String> + Send + Sync>;

pub(crate) enum WorkItem {
    /// A texture prepared at `quality`; `generation` tells its result from an older or newer
    /// preparation of the same slot (ENG-066).
    Texture {
        id: AssetId,
        slot: Weak<TextureSlot>,
        quality: FormatQuality,
        generation: u64,
    },
    Sequence {
        id: AssetId,
        slot: Weak<SequenceSlot>,
    },
}

pub(crate) enum WorkerEvent {
    Placeholder {
        slot: Weak<TextureSlot>,
        rgba: [u8; 4],
        color_space: ColorSpace,
        shape: TextureShape,
    },
    TextureReady {
        id: AssetId,
        slot: Weak<TextureSlot>,
        prepared: PreparedTexture,
        generation: u64,
    },
    TextureFailed {
        id: AssetId,
        slot: Weak<TextureSlot>,
        error: String,
        generation: u64,
    },
    SequenceReady {
        id: AssetId,
        slot: Weak<SequenceSlot>,
        sequence: Sequence,
        frame_ids: Vec<AssetId>,
    },
    SequenceFailed {
        id: AssetId,
        slot: Weak<SequenceSlot>,
        error: String,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct WorkerContext {
    pub device_caps: DeviceCaps,
    pub reduce_min_side: u16,
    pub color_pipeline: ColourPipeline,
    pub max_dimension_2d: u32,
    pub max_array_layers: u32,
}

struct QueueState {
    jobs: VecDeque<LoadJob>,
    shutdown: bool,
}

struct PoolShared {
    queue: Mutex<QueueState>,
    wake: Condvar,
}

/// The cache's own worker threads, `cs-tex-worker-<n>`: started when its first job is not taken by a ledger, so a
/// cache whose host runs its loads on the host's pool starts none (ENG-040).
pub(crate) struct WorkerPool {
    shared: Arc<PoolShared>,
    workers: Vec<JoinHandle<()>>,
}

impl fmt::Debug for WorkerPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerPool")
            .field("worker_count", &self.workers.len())
            .finish()
    }
}

impl WorkerPool {
    pub(crate) fn new(worker_threads: usize) -> Result<Self, TextureError> {
        if worker_threads == 0 {
            return Err(TextureError::InvalidConfig("worker_threads must be at least 1"));
        }
        let shared = Arc::new(PoolShared {
            queue: Mutex::new(QueueState {
                jobs: VecDeque::new(),
                shutdown: false,
            }),
            wake: Condvar::new(),
        });
        let mut pool = Self {
            shared,
            workers: Vec::with_capacity(worker_threads),
        };
        for index in 0..worker_threads {
            let pool_shared = pool.shared.clone();
            // A thread that cannot start leaves the pool's drop to stop the threads already started.
            let handle = thread::Builder::new()
                .name(format!("cs-tex-worker-{index}"))
                .spawn(move || worker_loop(&pool_shared))
                .map_err(TextureError::WorkerThread)?;
            pool.workers.push(handle);
        }
        Ok(pool)
    }

    pub(crate) fn submit(&self, job: LoadJob) {
        let mut state = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            drop(state);
            drop(job);
            return;
        }
        state.jobs.push_back(job);
        self.shared.wake.notify_one();
    }

    pub(crate) fn worker_count(&self) -> usize {
        self.workers.len()
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        let queued = {
            let mut state = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
            self.shared.wake.notify_all();
            std::mem::take(&mut state.jobs)
        };
        // Dropped unrun, each tells its cache, if it is still there.
        drop(queued);
        for worker in self.workers.drain(..) {
            if worker.join().is_err() {
                tracing::error!("texture worker thread panicked during shutdown");
            }
        }
    }
}

fn worker_loop(shared: &PoolShared) {
    loop {
        let job = {
            let mut state = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            while state.jobs.is_empty() && !state.shutdown {
                state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            if state.shutdown {
                return;
            }
            state.jobs.pop_front()
        };
        if let Some(job) = job {
            job.run();
        }
    }
}

/// The error of a texture or sequence whose job was dropped before it ran: a held load released, a task cancelled, a
/// pool that has quit (ENG-046, ENG-131).
pub const DROPPED: &str = "the load was dropped before it ran";

/// `item`'s work as a job that reports to `results`: run on whichever thread runs it, the host's pool or the cache's
/// own workers (ENG-040); dropped unrun, it reports [`DROPPED`] so the cache waits for nothing.
pub(crate) fn job(
    item: WorkItem,
    loader: AssetLoader,
    context: WorkerContext,
    results: Sender<WorkerEvent>,
) -> LoadJob {
    LoadJob::new(move |run| {
        if run {
            run_item(item, &loader, context, &results);
        } else {
            dropped(item, &results);
        }
    })
}

fn dropped(item: WorkItem, results: &Sender<WorkerEvent>) {
    let event = match item {
        WorkItem::Texture {
            id, slot, generation, ..
        } => WorkerEvent::TextureFailed {
            id,
            slot,
            error: DROPPED.to_owned(),
            generation,
        },
        WorkItem::Sequence { id, slot } => WorkerEvent::SequenceFailed {
            id,
            slot,
            error: DROPPED.to_owned(),
        },
    };
    let _ = results.send(event);
}

fn run_item(item: WorkItem, loader: &AssetLoader, context: WorkerContext, results: &Sender<WorkerEvent>) {
    match item {
        WorkItem::Texture {
            id,
            slot,
            quality,
            generation,
        } => {
            if slot.strong_count() == 0 {
                // All user handles were already dropped before decoding began (ENG-046).
                let _ = results.send(WorkerEvent::TextureFailed {
                    id,
                    slot,
                    error: String::new(),
                    generation,
                });
                return;
            }
            // A panicking loader or decoder must still report back, or the cache would
            // count the job as in flight forever.
            let job = TextureJob {
                id: &id,
                slot: &slot,
                quality,
                generation,
            };
            let event = catch_unwind(AssertUnwindSafe(|| {
                process_texture(&job, loader, context, results)
            }))
            .unwrap_or_else(|panic| WorkerEvent::TextureFailed {
                id: id.clone(),
                slot: slot.clone(),
                error: panic_message(panic.as_ref()),
                generation,
            });
            let _ = results.send(event);
        }
        WorkItem::Sequence { id, slot } => {
            if slot.strong_count() == 0 {
                let _ = results.send(WorkerEvent::SequenceFailed {
                    id,
                    slot,
                    error: String::new(),
                });
                return;
            }
            let event = catch_unwind(AssertUnwindSafe(|| process_sequence(&id, &slot, loader)))
                .unwrap_or_else(|panic| WorkerEvent::SequenceFailed {
                    id: id.clone(),
                    slot: slot.clone(),
                    error: panic_message(panic.as_ref()),
                });
            let _ = results.send(event);
        }
    }
}

pub(crate) fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    let detail = panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic");
    format!("worker panicked: {detail}")
}

struct TextureJob<'a> {
    id: &'a AssetId,
    slot: &'a Weak<TextureSlot>,
    quality: FormatQuality,
    generation: u64,
}

impl TextureJob<'_> {
    fn failed(&self, error: String) -> WorkerEvent {
        WorkerEvent::TextureFailed {
            id: self.id.clone(),
            slot: self.slot.clone(),
            error,
            generation: self.generation,
        }
    }
}

fn process_texture(
    job: &TextureJob<'_>,
    loader: &AssetLoader,
    context: WorkerContext,
    results: &Sender<WorkerEvent>,
) -> WorkerEvent {
    let TextureJob { id, slot, .. } = *job;
    let bytes = match loader(id) {
        Ok(bytes) => bytes,
        Err(error) => return job.failed(error),
    };
    let texture = match cs_formats::texture::read(&bytes) {
        Ok(texture) => texture,
        Err(error) => return job.failed(error.to_string()),
    };
    let info = texture.info();
    let slow_prepare = texture.supercompression() != cs_formats::texture::Supercompression::None
        || !matches!(info.payload, cs_formats::texture::Payload::Native(_));
    if slow_prepare && let Some(rgba) = info.metadata.average_rgba {
        // Send the average-colour metadata early so it can replace mid-grey while
        // decompression or transcoding is still running (TEX-014).
        let _ = results.send(WorkerEvent::Placeholder {
            slot: slot.clone(),
            rgba,
            color_space: info.color_space,
            shape: info.shape,
        });
    }
    let prepared = cs_formats::texture::prepare_with_min_side(
        &texture,
        context.device_caps,
        job.quality,
        context.reduce_min_side,
    )
    .map_err(TextureError::from)
    .and_then(|levels| {
        build_prepared_texture(
            &texture,
            levels,
            context.color_pipeline,
            context.max_dimension_2d,
            context.max_array_layers,
        )
    });
    match prepared {
        Ok(prepared) => WorkerEvent::TextureReady {
            id: id.clone(),
            slot: slot.clone(),
            prepared,
            generation: job.generation,
        },
        Err(error) => job.failed(error.to_string()),
    }
}

fn process_sequence(id: &AssetId, slot: &Weak<SequenceSlot>, loader: &AssetLoader) -> WorkerEvent {
    let bytes = match loader(id) {
        Ok(bytes) => bytes,
        Err(error) => {
            return WorkerEvent::SequenceFailed {
                id: id.clone(),
                slot: slot.clone(),
                error,
            };
        }
    };
    let sequence = match cs_formats::texture::sequence::parse(&bytes) {
        Ok(sequence) => sequence,
        Err(error) => {
            return WorkerEvent::SequenceFailed {
                id: id.clone(),
                slot: slot.clone(),
                error: error.to_string(),
            };
        }
    };
    let mut frame_ids = Vec::with_capacity(sequence.frames().len());
    for (index, raw_id) in sequence.frames().iter().enumerate() {
        match raw_id.parse::<AssetId>() {
            Ok(asset_id) => frame_ids.push(asset_id),
            Err(source) => {
                let error = TextureError::SequenceFrameId {
                    index,
                    id: raw_id.clone(),
                    source,
                };
                return WorkerEvent::SequenceFailed {
                    id: id.clone(),
                    slot: slot.clone(),
                    error: error.to_string(),
                };
            }
        }
    }
    WorkerEvent::SequenceReady {
        id: id.clone(),
        slot: slot.clone(),
        sequence,
        frame_ids,
    }
}
