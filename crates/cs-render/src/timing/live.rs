//! REN-051 GPU time per pass for every presented frame, read back a few frames later without stalling.
//!
//! A [`PassTimer`] belongs to a device and starts when [`GpuDevice::pass_timer`] is first called. From then on:
//! - a classic scene writes a timestamp at each REN-030 stage boundary inside its pass (this needs
//!   `TIMESTAMP_QUERY_INSIDE_PASSES`) and resolves them in its own command buffer;
//! - the window or off-screen frame that presents the scene times its scene pass (the classic copy and the screen
//!   UI) and its display pass with pass timestamps (`TIMESTAMP_QUERY`), resolves them, submits, and maps both
//!   readback buffers;
//! - [`PassTimer::drain`] hands over the frames whose buffers have mapped since, in submission order.
//!
//! Query sets and buffers come from a small pool. A frame that finds the pool empty, because the GPU is that far
//! behind, is not timed; nothing waits.
//!
//! [`GpuDevice::pass_timer`]: crate::GpuDevice::pass_timer

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::passes::ScenePass;
use crate::wgpu;

/// The passes REN-051 times, in REN-030's order: its draw steps, with world-space UI and the screen UI apart, then
/// the display pass that writes the frame to its output.
pub const GPU_PASS_NAMES: [&str; GPU_PASSES] = [
    "sky",
    "terrain",
    "shapes",
    "characters",
    "water",
    "transparent",
    "effects",
    "weather",
    "world UI",
    "screen UI",
    "display",
];

/// The number of passes in [`GpuPassTimes`].
pub const GPU_PASSES: usize = 11;

/// GPU milliseconds per pass of one frame, by [`GPU_PASS_NAMES`]. A pass the frame did not time is `None`: the
/// classic stages without `TIMESTAMP_QUERY_INSIDE_PASSES`, or with no classic scene presented.
pub type GpuPassTimes = [Option<f64>; GPU_PASSES];

/// The classic `ScreenUi` stage and the frame's scene pass both count as the screen UI.
const SCREEN_UI: usize = 9;
const DISPLAY: usize = 10;

/// A boundary before each stage and one after the last.
const QUERIES: u32 = ScenePass::COUNT as u32 + 1;

/// Query sets in the pool: two a frame, for several frames in flight.
const MAX_SLOTS: usize = 16;

const WAITING: u8 = 0;
const MAPPED: u8 = 1;
const FAILED: u8 = 2;

/// One query set with its resolve and readback buffers.
#[derive(Debug)]
struct Slot {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    /// Queries written this use.
    used: u32,
    /// The stage each classic boundary but the last opened.
    stages: Vec<ScenePass>,
}

impl Slot {
    fn new(device: &wgpu::Device) -> Self {
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes(QUERIES),
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("pass timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: QUERIES,
            }),
            resolve: buffer(
                "resolve pass timestamps",
                wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            ),
            read: buffer(
                "read pass timestamps",
                wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            ),
            used: 0,
            stages: Vec::with_capacity(ScenePass::COUNT),
        }
    }

    fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        if self.used > 0 {
            encoder.resolve_query_set(&self.queries, 0..self.used, &self.resolve, 0);
            encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.read, 0, bytes(self.used));
        }
    }

    /// The resolved ticks; call only while mapped.
    fn ticks(&self) -> [Option<u64>; QUERIES as usize] {
        let mut ticks = [None; QUERIES as usize];
        if let Ok(view) = self.read.get_mapped_range(..bytes(self.used)) {
            for (tick, chunk) in ticks.iter_mut().zip(view.as_chunks::<8>().0) {
                *tick = Some(u64::from_le_bytes(*chunk));
            }
        }
        ticks
    }
}

fn bytes(queries: u32) -> u64 {
    u64::from(queries) * u64::from(wgpu::QUERY_SIZE)
}

/// A presented frame waiting for its readback buffers to map.
#[derive(Debug)]
struct Pending {
    window: Slot,
    classic: Option<Slot>,
    /// The map state of the window slot and of the classic slot.
    maps: Arc<[AtomicU8; 2]>,
}

#[derive(Debug)]
struct Shared {
    device: wgpu::Device,
    /// Milliseconds per timestamp tick.
    period_ms: f64,
    /// Whether the device can write timestamps inside a pass, which the classic stages need.
    stages: bool,
    /// Free slots and the number created.
    pool: Mutex<(Vec<Slot>, usize)>,
    /// The classic scene presented into the frame being recorded.
    presented: Mutex<Option<Slot>>,
    pending: Mutex<VecDeque<Pending>>,
}

/// A device's REN-051 pass timer. Clones share it.
#[derive(Debug, Clone)]
pub struct PassTimer(Arc<Shared>);

impl PassTimer {
    /// `None` when the device was opened without `TIMESTAMP_QUERY`.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        let features = device.features();
        features.contains(wgpu::Features::TIMESTAMP_QUERY).then(|| {
            Self(Arc::new(Shared {
                device: device.clone(),
                period_ms: f64::from(queue.get_timestamp_period()) / 1_000_000.0,
                stages: features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES),
                pool: Mutex::new((Vec::new(), 0)),
                presented: Mutex::new(None),
                pending: Mutex::new(VecDeque::new()),
            }))
        })
    }

    /// Whether the classic stages are timed (`TIMESTAMP_QUERY_INSIDE_PASSES`); the screen UI and display passes
    /// always are.
    pub fn times_stages(&self) -> bool {
        self.0.stages
    }

    /// Calls `sink` with each frame whose timestamps have been read back since the last call, oldest first. Only
    /// buffers that have already mapped are read; the device is not polled or waited on.
    pub fn drain(&self, mut sink: impl FnMut(GpuPassTimes)) {
        loop {
            let pending = {
                let mut pending = self.0.pending.lock().unwrap_or_else(PoisonError::into_inner);
                let done = pending.front().is_some_and(|frame| {
                    frame
                        .maps
                        .iter()
                        .all(|state| state.load(Ordering::Acquire) != WAITING)
                });
                if !done {
                    return;
                }
                pending.pop_front()
            };
            let Some(Pending {
                window,
                classic,
                maps,
            }) = pending
            else {
                return;
            };
            let states = maps.each_ref().map(|state| state.load(Ordering::Acquire));
            if states.contains(&FAILED) {
                // Slots whose buffer failed to map are not reused; new ones replace them.
                for (slot, state) in [Some(window), classic].into_iter().zip(states) {
                    if let Some(slot) = slot {
                        if state == MAPPED {
                            slot.read.unmap();
                        }
                        self.forget(slot);
                    }
                }
                continue;
            }
            sink(self.times(&window, classic.as_ref()));
            window.read.unmap();
            self.give_back(window);
            if let Some(classic) = classic {
                classic.read.unmap();
                self.give_back(classic);
            }
        }
    }

    fn times(&self, window: &Slot, classic: Option<&Slot>) -> GpuPassTimes {
        let period = self.0.period_ms;
        let elapsed = |ticks: &[Option<u64>], start: usize| match (ticks.get(start), ticks.get(start + 1)) {
            (Some(Some(start)), Some(Some(end))) => Some(end.saturating_sub(*start) as f64 * period),
            _ => None,
        };
        let add = |time: &mut Option<f64>, ms: Option<f64>| {
            if let Some(ms) = ms {
                *time = Some(time.unwrap_or(0.0) + ms);
            }
        };
        let mut times = [None; GPU_PASSES];
        if let Some(classic) = classic {
            let ticks = classic.ticks();
            let ticks = ticks.get(..classic.used as usize).unwrap_or_default();
            for (index, stage) in classic.stages.iter().enumerate() {
                // `ScenePass` is declared in REN-030's order, as the passes are named; `ScreenUi` is SCREEN_UI.
                if let Some(time) = times.get_mut(*stage as usize) {
                    add(time, elapsed(ticks, index));
                }
            }
        }
        let ticks = window.ticks();
        if let Some(time) = times.get_mut(SCREEN_UI) {
            add(time, elapsed(&ticks, 0));
        }
        if let Some(time) = times.get_mut(DISPLAY) {
            *time = elapsed(&ticks, 2);
        }
        times
    }

    fn take(&self) -> Option<Slot> {
        let mut pool = self.0.pool.lock().unwrap_or_else(PoisonError::into_inner);
        let (free, created) = &mut *pool;
        let mut slot = match free.pop() {
            Some(slot) => slot,
            None if *created < MAX_SLOTS => {
                *created += 1;
                Slot::new(&self.0.device)
            }
            None => return None,
        };
        slot.used = 0;
        slot.stages.clear();
        Some(slot)
    }

    /// Drops a slot that cannot be reused, so that the pool may create another.
    fn forget(&self, slot: Slot) {
        drop(slot);
        let mut pool = self.0.pool.lock().unwrap_or_else(PoisonError::into_inner);
        pool.1 = pool.1.saturating_sub(1);
    }

    fn give_back(&self, slot: Slot) {
        self.0
            .pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .push(slot);
    }

    /// Stage timestamps for a classic scene, when the device can write them inside its pass.
    pub(crate) fn classic(&self) -> Option<ClassicQueries> {
        if !self.0.stages {
            return None;
        }
        Some(ClassicQueries {
            timer: self.clone(),
            slot: Some(self.take()?),
        })
    }

    /// Pass timestamps for the frame being recorded, or `None` when it is not `timed` or the pool is empty. A
    /// classic scene presented into an untimed frame is dropped with it.
    pub(crate) fn frame(&self, timed: bool) -> Option<FrameQueries> {
        let slot = timed.then(|| self.take()).flatten();
        if slot.is_none()
            && let Some(presented) = self.take_presented()
        {
            self.give_back(presented);
        }
        Some(FrameQueries {
            timer: self.clone(),
            slot: Some(slot?),
        })
    }

    fn take_presented(&self) -> Option<Slot> {
        self.0
            .presented
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// A classic scene's stage timestamps (REN-030 order), from recording to presentation.
#[derive(Debug)]
pub(crate) struct ClassicQueries {
    timer: PassTimer,
    slot: Option<Slot>,
}

impl ClassicQueries {
    /// Writes the boundary before `next`, or after the last stage when `next` is `None`.
    pub(crate) fn boundary(&mut self, pass: &mut wgpu::RenderPass<'_>, next: Option<ScenePass>) {
        if let Some(slot) = &mut self.slot
            && slot.used < QUERIES
        {
            pass.write_timestamp(&slot.queries, slot.used);
            slot.used += 1;
            if let Some(stage) = next {
                slot.stages.push(stage);
            }
        }
    }

    pub(crate) fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(slot) = &self.slot {
            slot.resolve(encoder);
        }
    }

    /// The scene's commands were submitted into the frame being recorded: its timestamps join that frame's.
    pub(crate) fn presented(mut self) {
        let Some(slot) = self.slot.take() else {
            return;
        };
        if slot.used < 2 {
            self.timer.give_back(slot);
        } else {
            let replaced = self
                .timer
                .0
                .presented
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .replace(slot);
            if let Some(replaced) = replaced {
                self.timer.give_back(replaced);
            }
        }
    }
}

impl Drop for ClassicQueries {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            self.timer.give_back(slot);
        }
    }
}

/// A frame's scene-pass and display-pass timestamps.
#[derive(Debug)]
pub(crate) struct FrameQueries {
    timer: PassTimer,
    slot: Option<Slot>,
}

impl FrameQueries {
    fn writes(&self, first: u32) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        self.slot.as_ref().map(|slot| wgpu::RenderPassTimestampWrites {
            query_set: &slot.queries,
            beginning_of_pass_write_index: Some(first),
            end_of_pass_write_index: Some(first + 1),
        })
    }

    /// For the scene pass: the classic scene's copy and the screen UI.
    pub(crate) fn scene_writes(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        self.writes(0)
    }

    pub(crate) fn display_writes(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        self.writes(2)
    }

    /// Resolves both passes' timestamps at the end of the frame's commands.
    pub(crate) fn resolve(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(slot) = &mut self.slot {
            slot.used = 4;
            slot.resolve(encoder);
        }
    }

    /// The frame was submitted: maps its readback buffers, and those of the classic scene presented into it.
    pub(crate) fn submitted(mut self) {
        let Some(window) = self.slot.take() else {
            return;
        };
        if window.used != 4 {
            self.timer.give_back(window);
            return;
        }
        let classic = self.timer.take_presented();
        let maps = Arc::new([AtomicU8::new(WAITING), AtomicU8::new(MAPPED)]);
        for (index, slot) in [Some(&window), classic.as_ref()].into_iter().enumerate() {
            let Some(slot) = slot else {
                continue;
            };
            if let Some(state) = maps.get(index) {
                state.store(WAITING, Ordering::Release);
            }
            let maps = Arc::clone(&maps);
            slot.read
                .map_async(wgpu::MapMode::Read, ..bytes(slot.used), move |result| {
                    if let Some(state) = maps.get(index) {
                        state.store(if result.is_ok() { MAPPED } else { FAILED }, Ordering::Release);
                    }
                });
        }
        self.timer
            .0
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Pending {
                window,
                classic,
                maps,
            });
    }
}

impl Drop for FrameQueries {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            self.timer.give_back(slot);
        }
    }
}
