//! Opt-in REN-051 timing for classic and off-screen passes. CPU pass measurements cover
//! command recording. GPU timestamps preserve the classic pass's shared depth and MSAA state.
//!
//! [`FrameTimer`] times one frame and waits for it (benchmarks); [`PassTimer`] times every presented frame and
//! reads the times back later without waiting (the statistics, ENG-121).

mod live;

pub(crate) use live::{ClassicQueries, FrameQueries};
pub use live::{GPU_PASS_NAMES, GPU_PASSES, GpuPassTimes, PassTimer};

use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::passes::ScenePass;
use crate::{GpuDevice, RenderError, wgpu};

const STAGES: usize = 10;
const PHYSICAL_QUERIES: u32 = 6;
const ALL_QUERIES: u32 = PHYSICAL_QUERIES + STAGES as u32 + 1;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(crate) enum PhysicalPass {
    Classic = 0,
    SceneCopy = 2,
    Display = 4,
}

/// CPU and GPU time in milliseconds. GPU stage times require in-pass timestamp support.
#[derive(Clone, Copy, Debug)]
pub struct PassTime {
    pub name: &'static str,
    pub cpu_ms: f64,
    pub gpu_ms: Option<f64>,
}

#[derive(Debug)]
pub struct FrameTime {
    pub passes: Vec<PassTime>,
    pub skinned_instances: u32,
    /// Elapsed CPU time through command submission, including scene updates.
    pub cpu_ms: f64,
    /// Wall time through completion of the submitted frame.
    pub frame_ms: f64,
    /// GPU skinning time plus the interval from the classic pass through the display pass.
    pub gpu_ms: Option<f64>,
}

/// Times one frame at a time on the device that records it. Call `begin` before preparing
/// the world and `finish` after submitting the timed off-screen frame.
#[derive(Debug)]
pub struct FrameTimer {
    gpu: GpuDevice,
    timestamps: Option<Timestamps>,
    stages: Vec<(ScenePass, f64)>,
    physical: [f64; 3],
    skin_ms: f64,
    skin_passes: u32,
    start: Instant,
}

#[derive(Debug)]
struct Timestamps {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    count: u32,
}

impl FrameTimer {
    pub fn new(gpu: &GpuDevice) -> Self {
        let device = gpu.device();
        let features = device.features();
        let timestamps = features.contains(wgpu::Features::TIMESTAMP_QUERY).then(|| {
            let count = if features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES) {
                ALL_QUERIES
            } else {
                PHYSICAL_QUERIES
            };
            let size = u64::from(wgpu::QUERY_SET_MAX_QUERIES) * u64::from(wgpu::QUERY_SIZE);
            let buffer = |label, usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            Timestamps {
                queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some("frame timestamps"),
                    ty: wgpu::QueryType::Timestamp,
                    count: wgpu::QUERY_SET_MAX_QUERIES,
                }),
                resolve: buffer(
                    "resolve frame timestamps",
                    wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                ),
                read: buffer(
                    "read frame timestamps",
                    wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                ),
                count,
            }
        });
        Self {
            gpu: gpu.clone(),
            timestamps,
            stages: Vec::with_capacity(STAGES),
            physical: [0.0; 3],
            skin_ms: 0.0,
            skin_passes: 0,
            start: Instant::now(),
        }
    }

    pub fn begin(&mut self) {
        self.stages.clear();
        self.physical = [0.0; 3];
        self.skin_ms = 0.0;
        self.skin_passes = 0;
        self.start = Instant::now();
    }

    pub(crate) fn writes(&self, pass: PhysicalPass) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let index = pass as u32;
        self.timestamps
            .as_ref()
            .map(|gpu| wgpu::RenderPassTimestampWrites {
                query_set: &gpu.queries,
                beginning_of_pass_write_index: Some(index),
                end_of_pass_write_index: Some(index + 1),
            })
    }

    pub(crate) fn physical(&mut self, pass: PhysicalPass, start: Instant) {
        if let Some(ms) = self.physical.get_mut(pass as usize / 2) {
            *ms = milliseconds(start.elapsed());
        }
    }

    pub(crate) fn stage_boundary(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(gpu) = &self.timestamps
            && gpu.count == ALL_QUERIES
        {
            pass.write_timestamp(&gpu.queries, PHYSICAL_QUERIES + self.stages.len() as u32);
        }
    }

    pub(crate) fn stage(&mut self, stage: ScenePass, start: Instant) {
        self.stages.push((stage, milliseconds(start.elapsed())));
    }

    pub(crate) fn skin_writes(&self) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let gpu = self.timestamps.as_ref()?;
        let index = gpu.count + self.skin_passes.saturating_mul(2);
        (index + 1 < wgpu::QUERY_SET_MAX_QUERIES).then_some(wgpu::ComputePassTimestampWrites {
            query_set: &gpu.queries,
            beginning_of_pass_write_index: Some(index),
            end_of_pass_write_index: Some(index + 1),
        })
    }

    pub(crate) fn skin(&mut self, start: Instant) {
        self.skin_passes += 1;
        self.skin_ms += milliseconds(start.elapsed());
    }

    fn query_count(&self, gpu: &Timestamps) -> u32 {
        gpu.count + (self.skin_passes * 2).min((wgpu::QUERY_SET_MAX_QUERIES - gpu.count) & !1)
    }

    pub(crate) fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(gpu) = &self.timestamps {
            let count = self.query_count(gpu);
            encoder.resolve_query_set(&gpu.queries, 0..count, &gpu.resolve, 0);
            encoder.copy_buffer_to_buffer(
                &gpu.resolve,
                0,
                &gpu.read,
                0,
                u64::from(count) * u64::from(wgpu::QUERY_SIZE),
            );
        }
    }

    pub fn finish(&self, submission: wgpu::SubmissionIndex) -> Result<FrameTime, RenderError> {
        let cpu_ms = milliseconds(self.start.elapsed());
        let mapped = self.timestamps.as_ref().map(|gpu| {
            let (send, receive) = mpsc::channel();
            let size = u64::from(self.query_count(gpu)) * u64::from(wgpu::QUERY_SIZE);
            gpu.read
                .slice(..size)
                .map_async(wgpu::MapMode::Read, move |status| {
                    let _ = send.send(status);
                });
            receive
        });
        self.gpu.device().poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(TIMEOUT),
        })?;
        let frame_ms = milliseconds(self.start.elapsed());
        self.gpu.check_health()?;
        let mut ticks = Vec::new();
        if let (Some(gpu), Some(mapped)) = (&self.timestamps, mapped) {
            mapped
                .recv_timeout(TIMEOUT)
                .map_err(|_| RenderError::ReadbackIncomplete)??;
            let size = u64::from(self.query_count(gpu)) * u64::from(wgpu::QUERY_SIZE);
            let bytes = gpu
                .read
                .slice(..size)
                .get_mapped_range()
                .map_err(|_| RenderError::ReadbackIncomplete)?;
            ticks.extend(bytes.as_chunks::<8>().0.iter().copied().map(u64::from_le_bytes));
            drop(bytes);
            gpu.read.unmap();
        }
        let period = f64::from(self.gpu.queue().get_timestamp_period()) / 1_000_000.0;
        let gpu_ms = |start, end| {
            let (start, end): (&u64, &u64) = (ticks.get(start)?, ticks.get(end)?);
            Some(end.saturating_sub(*start) as f64 * period)
        };
        let physical = ["Classic", "SceneCopy", "Display"]
            .into_iter()
            .zip(self.physical)
            .enumerate()
            .map(|(i, (name, cpu_ms))| PassTime {
                name,
                cpu_ms,
                gpu_ms: gpu_ms(i * 2, i * 2 + 1),
            });
        let stages = self.stages.iter().enumerate().map(|(i, &(stage, cpu_ms))| {
            let start = PHYSICAL_QUERIES as usize + i;
            PassTime {
                name: stage.name(),
                cpu_ms,
                gpu_ms: self
                    .timestamps
                    .as_ref()
                    .filter(|gpu| gpu.count == ALL_QUERIES)
                    .and_then(|_| gpu_ms(start, start + 1)),
            }
        });
        let skin_gpu = self.timestamps.as_ref().and_then(|gpu| {
            (0..self.skin_passes).try_fold(0.0, |ms, pass| {
                let start = (gpu.count + 2 * pass) as usize;
                Some(ms + gpu_ms(start, start + 1)?)
            })
        });
        let skin = PassTime {
            name: "Skinning",
            cpu_ms: self.skin_ms,
            gpu_ms: skin_gpu,
        };
        Ok(FrameTime {
            passes: stages.chain(physical).chain([skin]).collect(),
            skinned_instances: self.skin_passes,
            cpu_ms,
            frame_ms,
            gpu_ms: gpu_ms(0, 5).zip(skin_gpu).map(|(graphics, skin)| graphics + skin),
        })
    }
}

fn milliseconds(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}
