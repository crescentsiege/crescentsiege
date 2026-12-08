//! The client's statistics snapshot (ENG-120, ENG-121) and the statistics overlay (SET-070, SET-071).
//!
//! The front runtime publishes a [`StatsSnapshot`] at F10 of every frame from cheap counters and timers. The core's
//! frame group comes from [`cs_engine::stats::FrameStats`]; the other groups are filled from the sources the
//! client has today. A figure whose source does not exist yet stays `None` and shows as `n/a`; nothing is
//! estimated in its place.

pub mod file;
pub mod overlay;

use cs_engine::{
    clock::FrameTime,
    stats::{FrameFigures, FrameStats, LoopMeasure, Rolling, SHORT_WINDOW, WorldStepTimes},
};
use cs_render::timing::{GPU_PASSES, GpuPassTimes};

use crate::net::NetStats;

/// The render group's per-frame counts (ENG-121; cs-render's `FrameStats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderFigures {
    pub draw_calls: usize,
    pub triangles: usize,
    pub characters_by_lod: [usize; 4],
    /// Sorted-pass primitives dropped (FXR-073).
    pub sorted_dropped: usize,
}

impl RenderFigures {
    pub fn characters(&self) -> usize {
        self.characters_by_lod.iter().sum()
    }
}

/// Texture cache entries by state (ENG-121 assets group).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntryCounts {
    pub loading: usize,
    pub ready: usize,
    pub failed: usize,
}

/// Values a window host samples a few times a second rather than every frame, because reading them walks a cache
/// or asks the device ([`ClientStats::gauges_due`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gauges {
    /// Texture cache entries by state.
    pub textures: Option<EntryCounts>,
    /// Texture bytes queued for upload.
    pub upload_pending: Option<u64>,
    /// GPU memory allocated, as the device reports it.
    pub gpu_memory: Option<u64>,
}

/// How long sampled gauges stay current: the overlay's reformat interval (SET-071).
pub const GAUGE_INTERVAL: f64 = 0.25;

/// The connection the network group describes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Offline,
    Login,
    World,
}

impl Connection {
    pub fn name(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Login => "login",
            Self::World => "world",
        }
    }
}

/// The network group (ENG-121).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkFigures {
    /// The world connection when it is open, else the login connection, else offline.
    pub connection: Connection,
    /// The transport's figures for that connection, when the session port has a transport (ENG-093).
    pub transport: Option<NetStats>,
    /// Messages received and handed to the transport over the last second.
    pub messages_in: u64,
    pub messages_out: u64,
}

/// The entities group (ENG-121, ENT-011, ENT-012).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntityFigures {
    pub store: usize,
    /// Messages ignored for unknown ids (ENT-012).
    pub unknown: u64,
    /// Spawns refused by a full store (ENT-011).
    pub refused: u64,
}

/// ENG-121's snapshot, published at F10 (ENG-120). `None` is a figure the client has no source for yet, or one
/// not measured this session (no scene drawn, no transport).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatsSnapshot {
    pub frame: FrameFigures,
    pub render: Option<RenderFigures>,
    /// Texture bytes written to the GPU this frame (TEX-014).
    pub upload_frame: Option<u64>,
    /// GPU milliseconds per pass, the mean over the 1 s window, in `cs_render::timing::GPU_PASS_NAMES` order
    /// (REN-051). `None` where the device has no timestamp queries; a pass not timed in the window is `None`.
    pub gpu_passes: Option<GpuPassTimes>,
    pub gauges: Gauges,
    pub network: NetworkFigures,
    pub entities: Option<EntityFigures>,
    /// Playing voices and voices stolen since start (AUD-013).
    pub voices: Option<(usize, u64)>,
}

/// The counters and timers behind the snapshot (ENG-120). Each update is a few additions, so they run in every
/// build whether or not anything shows them.
#[derive(Debug, Clone)]
pub struct ClientStats {
    frame: FrameStats,
    now: f64,
    render: Option<RenderFigures>,
    upload_frame: Option<u64>,
    /// One 1 s window per pass, once the device times its passes (REN-051).
    gpu_passes: Option<Box<[Rolling; GPU_PASSES]>>,
    /// Frames read back since the last publish.
    gpu_frames: Vec<GpuPassTimes>,
    gauges: Gauges,
    gauges_at: Option<f64>,
    received: u64,
    sent: u64,
    messages_in: Rolling,
    messages_out: Rolling,
    snapshot: StatsSnapshot,
}

impl Default for ClientStats {
    fn default() -> Self {
        Self {
            frame: FrameStats::default(),
            now: 0.0,
            render: None,
            upload_frame: None,
            gpu_passes: None,
            gpu_frames: Vec::new(),
            gauges: Gauges::default(),
            gauges_at: None,
            received: 0,
            sent: 0,
            messages_in: Rolling::new(SHORT_WINDOW),
            messages_out: Rolling::new(SHORT_WINDOW),
            snapshot: StatsSnapshot::default(),
        }
    }
}

/// The sources the front runtime reads at F10.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sources {
    pub network: NetworkFigures,
    pub entities: Option<EntityFigures>,
    pub voices: Option<(usize, u64)>,
}

impl ClientStats {
    /// A message taken from the session port this frame.
    pub fn received(&mut self) {
        self.received = self.received.saturating_add(1);
    }

    /// A message handed to the session port this frame.
    pub fn sent(&mut self) {
        self.sent = self.sent.saturating_add(1);
    }

    /// What the frame loop measured about the last frame (ENG-111); hosts that own the loop call it after each run.
    pub fn record_loop(&mut self, measure: &LoopMeasure) {
        self.frame.record_loop(measure);
        self.snapshot.frame = self.frame.figures();
    }

    /// The world tick's time per sub-step at this frame's F6 (ENG-011, ENG-111); published at F10.
    pub fn record_world(&mut self, times: &WorldStepTimes) {
        self.frame.record_world(times);
    }

    /// The scene's counts for the frame drawn at F9.
    pub fn record_render(&mut self, render: RenderFigures) {
        self.render = Some(render);
    }

    /// Texture bytes the cache wrote to the GPU this frame.
    pub fn record_upload(&mut self, bytes: u64) {
        self.upload_frame = Some(bytes);
    }

    /// The device times its passes (REN-051): the snapshot carries per-pass GPU times from now on.
    pub fn gpu_passes_timed(&mut self) {
        self.gpu_passes
            .get_or_insert_with(|| Box::new(std::array::from_fn(|_| Rolling::new(SHORT_WINDOW))));
    }

    /// One frame's GPU time per pass, read back since the last frame; it joins the window at the next publish.
    pub fn record_gpu_passes(&mut self, times: GpuPassTimes) {
        self.gpu_passes_timed();
        self.gpu_frames.push(times);
    }

    /// Whether the gauges are older than [`GAUGE_INTERVAL`] on the frame clock.
    pub fn gauges_due(&self) -> bool {
        self.gauges_at
            .is_none_or(|at| self.now - at >= GAUGE_INTERVAL || self.now < at)
    }

    pub fn record_gauges(&mut self, gauges: Gauges) {
        self.gauges = gauges;
        self.gauges_at = Some(self.now);
    }

    /// F10: publishes the snapshot of the frame stamped `time`.
    pub fn publish(&mut self, time: FrameTime, sources: Sources) {
        self.frame.record(time);
        self.now = time.now;
        let (received, sent) = (std::mem::take(&mut self.received), std::mem::take(&mut self.sent));
        self.messages_in.push(time.now, received as f64);
        self.messages_out.push(time.now, sent as f64);
        let gpu_passes = self.gpu_passes.as_deref_mut().map(|windows| {
            for (index, window) in windows.iter_mut().enumerate() {
                window.advance(time.now);
                for times in &self.gpu_frames {
                    if let Some(Some(ms)) = times.get(index) {
                        window.push(time.now, *ms);
                    }
                }
            }
            windows.each_ref().map(Rolling::mean)
        });
        self.gpu_frames.clear();
        self.snapshot = StatsSnapshot {
            frame: self.frame.figures(),
            render: self.render,
            upload_frame: self.upload_frame,
            gpu_passes,
            gauges: self.gauges,
            network: NetworkFigures {
                messages_in: self.messages_in.sum() as u64,
                messages_out: self.messages_out.sum() as u64,
                ..sources.network
            },
            entities: sources.entities,
            voices: sources.voices,
        };
    }

    pub fn snapshot(&self) -> &StatsSnapshot {
        &self.snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(number: u64, now: f64) -> FrameTime {
        FrameTime {
            number,
            now,
            dt: 0.125,
            clamped: false,
            fixed: true,
        }
    }

    #[test]
    fn eng_120_snapshot_counts_messages_over_the_last_second() {
        let mut stats = ClientStats::default();
        for number in 0..16 {
            stats.received();
            stats.received();
            if number % 2 == 0 {
                stats.sent();
            }
            stats.publish(time(number, number as f64 * 0.125), Sources::default());
        }
        let network = stats.snapshot().network;
        // 8 frames per second: 16 in and 4 out in the last second.
        assert_eq!((network.messages_in, network.messages_out), (16, 4));
        assert_eq!(stats.snapshot().frame.short.fps, 8.0);
        stats.publish(time(16, 4.0), Sources::default());
        assert_eq!(stats.snapshot().network.messages_in, 0);
    }

    #[test]
    fn eng_120_snapshot_carries_the_sources_and_gauges_refresh_four_times_a_second() {
        let mut stats = ClientStats::default();
        assert!(stats.gauges_due());
        let gauges = Gauges {
            gpu_memory: Some(64 << 20),
            ..Gauges::default()
        };
        stats.publish(time(0, 1.0), Sources::default());
        stats.record_gauges(gauges);
        stats.record_upload(4096);
        stats.record_render(RenderFigures {
            draw_calls: 12,
            characters_by_lod: [1, 2, 0, 0],
            ..RenderFigures::default()
        });
        assert!(!stats.gauges_due());
        let sources = Sources {
            network: NetworkFigures {
                connection: Connection::World,
                ..NetworkFigures::default()
            },
            entities: Some(EntityFigures {
                store: 5,
                unknown: 1,
                refused: 0,
            }),
            voices: Some((3, 1)),
        };
        stats.publish(time(1, 1.125), sources);
        assert!(!stats.gauges_due());
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.gauges, gauges);
        assert_eq!(snapshot.upload_frame, Some(4096));
        assert_eq!(snapshot.render.map(|render| render.characters()), Some(3));
        assert_eq!(snapshot.network.connection, Connection::World);
        assert_eq!(snapshot.entities.map(|entities| entities.store), Some(5));
        assert_eq!(snapshot.voices, Some((3, 1)));
        stats.publish(time(2, 1.25), sources);
        assert!(stats.gauges_due());
    }

    #[test]
    fn eng_121_gpu_time_per_pass_is_absent_without_timestamps_and_a_1_s_mean_with_them() {
        let mut stats = ClientStats::default();
        stats.publish(time(0, 1.0), Sources::default());
        // No timer: the figure is absent, not zero.
        assert_eq!(stats.snapshot().gpu_passes, None);
        stats.gpu_passes_timed();
        stats.publish(time(1, 1.125), Sources::default());
        assert_eq!(stats.snapshot().gpu_passes, Some([None; GPU_PASSES]));
        let mut frame = [None; GPU_PASSES];
        frame[0] = Some(1.0);
        frame[10] = Some(0.25);
        stats.record_gpu_passes(frame);
        frame[0] = Some(3.0);
        stats.record_gpu_passes(frame);
        stats.publish(time(2, 1.25), Sources::default());
        let passes = stats.snapshot().gpu_passes.unwrap();
        assert_eq!((passes[0], passes[1], passes[10]), (Some(2.0), None, Some(0.25)));
        // Frames read back after it leave the 1 s window one second later.
        stats.publish(time(3, 2.25), Sources::default());
        assert_eq!(stats.snapshot().gpu_passes, Some([None; GPU_PASSES]));
    }
}
