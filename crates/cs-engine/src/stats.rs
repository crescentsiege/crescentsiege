//! The core's statistics (ENG-120, ENG-121's frame group): rolling windows of 1 s and 10 s over per-frame samples,
//! cheap enough to update every frame.
//!
//! Every window is driven by the frame stamps it is given, never by a clock of its own, so tests step it like any
//! other frame-clock consumer (ENG-024). A push and its evictions are amortised O(1); a percentile walks a fixed
//! histogram of [`BINS`] counters.

use std::{collections::VecDeque, time::Duration};

use cs_platform::clock::{SystemClock, TimeSource};

use crate::{
    clock::FrameTime,
    frame::{FrameStep, WorldStep},
    pacing::{LoopState, StepTimes, TIMED_STEPS},
};

/// The short rolling window, in seconds (ENG-120).
pub const SHORT_WINDOW: f64 = 1.0;

/// The long rolling window, in seconds (ENG-120).
pub const LONG_WINDOW: f64 = 10.0;

/// The smallest value the percentile histogram resolves; smaller values share its first bin.
const BIN_MIN: f64 = 0.01;

/// Each bin's upper edge is this much above the previous one, so a percentile is within 1 % of the exact value.
const BIN_GROWTH: f64 = 1.01;

/// Bins up to 0.01 × 1.01¹⁶⁰⁰ ≈ 84,000: frame times to 84 s in milliseconds; larger values share the last bin.
pub const BINS: usize = 1_600;

/// A rolling window of samples over the last `span` seconds: a sample stamped `at` is in the window at `now` while
/// `at > now − span`.
#[derive(Debug, Clone)]
pub struct Rolling {
    span: f64,
    samples: VecDeque<(f64, f64)>,
    sum: f64,
    /// Decreasing values, so the front is the window's maximum.
    maxima: VecDeque<(f64, f64)>,
    histogram: Option<Box<[u32; BINS]>>,
}

impl Rolling {
    /// A window with count, sum, mean and maximum.
    pub fn new(span: f64) -> Self {
        Self {
            span,
            samples: VecDeque::new(),
            sum: 0.0,
            maxima: VecDeque::new(),
            histogram: None,
        }
    }

    /// A window that also answers percentiles.
    pub fn with_percentiles(span: f64) -> Self {
        Self {
            histogram: Some(Box::new([0; BINS])),
            ..Self::new(span)
        }
    }

    /// Adds a sample stamped `at` and drops those that left the window. A value that is not finite is ignored.
    pub fn push(&mut self, at: f64, value: f64) {
        self.advance(at);
        if !value.is_finite() {
            return;
        }
        self.samples.push_back((at, value));
        self.sum += value;
        while self.maxima.back().is_some_and(|&(_, back)| back <= value) {
            self.maxima.pop_back();
        }
        self.maxima.push_back((at, value));
        if let Some(bins) = &mut self.histogram
            && let Some(count) = bins.get_mut(bin(value))
        {
            *count = count.saturating_add(1);
        }
    }

    /// Drops the samples that left the window at `now`.
    pub fn advance(&mut self, now: f64) {
        let oldest = now - self.span;
        while let Some(&(at, value)) = self.samples.front() {
            if at > oldest {
                break;
            }
            self.samples.pop_front();
            self.sum -= value;
            if let Some(bins) = &mut self.histogram
                && let Some(count) = bins.get_mut(bin(value))
            {
                *count = count.saturating_sub(1);
            }
        }
        while self.maxima.front().is_some_and(|&(at, _)| at <= oldest) {
            self.maxima.pop_front();
        }
        if self.samples.is_empty() {
            // Keeps rounding from accumulating across an empty window.
            self.sum = 0.0;
        }
    }

    pub fn count(&self) -> usize {
        self.samples.len()
    }

    pub fn sum(&self) -> f64 {
        self.sum
    }

    pub fn mean(&self) -> Option<f64> {
        (!self.samples.is_empty()).then(|| self.sum / self.samples.len() as f64)
    }

    pub fn max(&self) -> Option<f64> {
        self.maxima.front().map(|&(_, value)| value)
    }

    /// The nearest-rank `percent` percentile, within 1 % above the exact value and never above the maximum; `None`
    /// when the window is empty or was made without percentiles.
    pub fn percentile(&self, percent: f64) -> Option<f64> {
        let bins = self.histogram.as_deref()?;
        let count = self.samples.len();
        if count == 0 {
            return None;
        }
        let rank = ((percent.clamp(0.0, 100.0) / 100.0 * count as f64).ceil() as usize).max(1);
        // Walk down from the top: the rank's bin is the first whose samples, with those above it, reach past it.
        let mut above = 0usize;
        for (index, &in_bin) in bins.iter().enumerate().rev() {
            above += in_bin as usize;
            if count - above < rank {
                return Some(upper_edge(index).min(self.max()?));
            }
        }
        self.max()
    }
}

fn bin(value: f64) -> usize {
    if value <= BIN_MIN {
        return 0;
    }
    let index = ((value / BIN_MIN).ln() / BIN_GROWTH.ln()).ceil();
    if index >= (BINS - 1) as f64 {
        BINS - 1
    } else {
        index as usize
    }
}

fn upper_edge(index: usize) -> f64 {
    if index >= BINS - 1 {
        return f64::INFINITY;
    }
    BIN_MIN * BIN_GROWTH.powi(index as i32)
}

/// One window's frame figures (ENG-121 frame group; SET-063 and SET-070 read them).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WindowFigures {
    /// Frames whose frame time is in the window.
    pub frames: usize,
    /// Frames per second: one over the mean frame time; 0 with no frame.
    pub fps: f64,
    pub mean_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub max_ms: Option<f64>,
}

/// The F1 to F10 steps, in the order of [`FrameFigures::steps_ms`].
pub const STEPS: [FrameStep; 10] = [
    FrameStep::Begin,
    FrameStep::Platform,
    FrameStep::Completions,
    FrameStep::Network,
    FrameStep::Ui,
    FrameStep::Screen,
    FrameStep::Audio,
    FrameStep::Send,
    FrameStep::Render,
    FrameStep::End,
];

/// What a frame loop measured about its last frame, for the frame group (ENG-033, ENG-111, ENG-121). A host that
/// owns the [`crate::frame::FrameLoop`] reads it after each frame with [`crate::frame::FrameLoop::measure`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoopMeasure {
    /// CPU time of F1 to F9.
    pub steps: StepTimes,
    /// CPU time of F10 without its pacing wait.
    pub end: Duration,
    /// F10's pacing wait (ENG-030).
    pub wait: Duration,
    /// Long frames in play since start (ENG-033).
    pub long_frames: u64,
    /// The window state that paced the frame; `None` for a loop that does not pace.
    pub state: Option<LoopState>,
}

/// The frame group of the snapshot (ENG-121).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameFigures {
    /// The last frame's time.
    pub last_ms: Option<f64>,
    pub short: WindowFigures,
    pub long: WindowFigures,
    /// Mean CPU time per step F1 to F10 over the short window (ENG-111); `None` before a loop measured one.
    pub steps_ms: [Option<f64>; 10],
    /// Mean CPU time per world sub-step F6.1 to F6.6 (ENG-011), in [`WorldStep::ALL`]'s order, over the frames of
    /// the short window that ran it; `None` for a sub-step no frame in the window ran (no world on screen).
    pub world_ms: [Option<f64>; 6],
    /// Frames whose step was clamped by `engine.max_step` since start (ENG-021).
    pub clamped: u64,
    /// Long frames in play since start (ENG-033); `None` before a loop measured one.
    pub long_frames: Option<u64>,
    /// Mean pacing wait over the short window.
    pub wait_ms: Option<f64>,
    pub state: Option<LoopState>,
}

/// Collects the frame group: frame times from the F10 stamps, and the steps a loop measured (ENG-120).
#[derive(Debug, Clone)]
pub struct FrameStats {
    previous: Option<f64>,
    now: f64,
    last_ms: Option<f64>,
    short: Rolling,
    long: Rolling,
    steps: [Rolling; 10],
    /// One window per world sub-step (ENG-011).
    world: [Rolling; 6],
    /// The sub-step times recorded during this frame's F6, pushed at its F10.
    world_frame: Option<WorldStepTimes>,
    wait: Rolling,
    clamped: u64,
    long_frames: Option<u64>,
    state: Option<LoopState>,
}

impl Default for FrameStats {
    fn default() -> Self {
        Self {
            previous: None,
            now: 0.0,
            last_ms: None,
            short: Rolling::with_percentiles(SHORT_WINDOW),
            long: Rolling::with_percentiles(LONG_WINDOW),
            steps: std::array::from_fn(|_| Rolling::new(SHORT_WINDOW)),
            world: std::array::from_fn(|_| Rolling::new(SHORT_WINDOW)),
            world_frame: None,
            wait: Rolling::new(SHORT_WINDOW),
            clamped: 0,
            long_frames: None,
            state: None,
        }
    }
}

impl FrameStats {
    /// Records the frame stamped `time`, at its F10. The frame time is the time since the previous frame's stamp; the
    /// first frame uses its step, and no time when that is zero (ENG-021).
    pub fn record(&mut self, time: FrameTime) {
        let elapsed = self
            .previous
            .replace(time.now)
            .map_or(f64::from(time.dt), |previous| time.now - previous);
        self.now = time.now;
        if time.clamped {
            self.clamped = self.clamped.saturating_add(1);
        }
        if elapsed > 0.0 {
            let ms = elapsed * 1_000.0;
            self.last_ms = Some(ms);
            self.short.push(time.now, ms);
            self.long.push(time.now, ms);
        } else {
            self.short.advance(time.now);
            self.long.advance(time.now);
        }
        for window in self.steps.iter_mut().chain([&mut self.wait]) {
            window.advance(time.now);
        }
        let world = self.world_frame.take().unwrap_or_default();
        for (window, sample) in self.world.iter_mut().zip(world.0) {
            match sample {
                Some(spent) => window.push(time.now, spent.as_secs_f64() * 1_000.0),
                None => window.advance(time.now),
            }
        }
    }

    /// Records the world sub-step times of this frame's F6 (ENG-011, ENG-111); they join the windows at this frame's
    /// F10 ([`Self::record`]). A frame that ticks no world records none.
    pub fn record_world(&mut self, times: &WorldStepTimes) {
        let frame = self.world_frame.get_or_insert_with(WorldStepTimes::default);
        for (total, time) in frame.0.iter_mut().zip(times.0) {
            if let Some(time) = time {
                *total = Some(total.unwrap_or_default() + time);
            }
        }
    }

    /// Records what the loop measured about the frame last recorded.
    pub fn record_loop(&mut self, measure: &LoopMeasure) {
        let ms = |time: Duration| time.as_secs_f64() * 1_000.0;
        for (window, step) in self.steps.iter_mut().zip(STEPS) {
            let time = if step == FrameStep::End {
                measure.end
            } else {
                measure.steps.get(step)
            };
            window.push(self.now, ms(time));
        }
        self.wait.push(self.now, ms(measure.wait));
        self.long_frames = Some(measure.long_frames);
        self.state = measure.state;
    }

    pub fn figures(&self) -> FrameFigures {
        let window = |rolling: &Rolling| {
            let mean_ms = rolling.mean();
            WindowFigures {
                frames: rolling.count(),
                fps: mean_ms
                    .filter(|mean| *mean > 0.0)
                    .map_or(0.0, |mean| 1_000.0 / mean),
                mean_ms,
                p99_ms: rolling.percentile(99.0),
                max_ms: rolling.max(),
            }
        };
        FrameFigures {
            last_ms: self.last_ms,
            short: window(&self.short),
            long: window(&self.long),
            steps_ms: std::array::from_fn(|index| self.steps.get(index).and_then(Rolling::mean)),
            world_ms: self.world.each_ref().map(Rolling::mean),
            clamped: self.clamped,
            long_frames: self.long_frames,
            wait_ms: self.wait.mean(),
            state: self.state,
        }
    }
}

/// One world tick's CPU time per sub-step (ENG-011), in [`WorldStep::ALL`]'s order; `None` for a sub-step it did not
/// run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorldStepTimes(pub [Option<Duration>; 6]);

impl WorldStepTimes {
    pub fn get(&self, step: WorldStep) -> Option<Duration> {
        self.0.get(step.index()).copied().flatten()
    }
}

/// Times the world tick's sub-steps with the profiling clock (ENG-020: only profiling reads the clock again within a
/// frame), as the frame loop times F1 to F10, and keeps the order they ran in (ENG-011, ENG-111). Each sub-step runs
/// from its [`Self::begin`] to the next one's, or to [`Self::finish`].
#[derive(Debug)]
pub struct WorldStepTimer {
    profiler: Box<dyn TimeSource>,
    current: Option<(WorldStep, Duration)>,
    ran: Vec<(WorldStep, Duration)>,
}

impl Default for WorldStepTimer {
    fn default() -> Self {
        Self::with_profiler(SystemClock)
    }
}

impl WorldStepTimer {
    /// Times the sub-steps with `profiler` instead of the process clock.
    pub fn with_profiler(profiler: impl TimeSource + 'static) -> Self {
        Self {
            profiler: Box::new(profiler),
            current: None,
            ran: Vec::with_capacity(WorldStep::ALL.len()),
        }
    }

    /// Starts a tick, forgetting the last one.
    pub fn start(&mut self) {
        self.current = None;
        self.ran.clear();
    }

    /// Ends the running sub-step, if any, and starts `step`.
    pub fn begin(&mut self, step: WorldStep) {
        let now = self.profiler.elapsed();
        self.close(now);
        self.current = Some((step, now));
    }

    /// Ends the tick's last sub-step and returns the tick's time per sub-step.
    pub fn finish(&mut self) -> WorldStepTimes {
        let now = self.profiler.elapsed();
        self.close(now);
        self.times()
    }

    /// The sub-steps the last tick ran, in the order they ran, each with its time.
    pub fn ran(&self) -> &[(WorldStep, Duration)] {
        &self.ran
    }

    /// The last tick's time per sub-step.
    pub fn times(&self) -> WorldStepTimes {
        let mut times = WorldStepTimes::default();
        for &(step, time) in &self.ran {
            if let Some(total) = times.0.get_mut(step.index()) {
                *total = Some(total.unwrap_or_default() + time);
            }
        }
        times
    }

    fn close(&mut self, now: Duration) {
        if let Some((step, start)) = self.current.take() {
            self.ran.push((step, now.saturating_sub(start)));
        }
    }
}

// TIMED_STEPS and STEPS agree on F1 to F9.
const _: () = assert!(TIMED_STEPS.len() + 1 == STEPS.len());

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(number: u64, now: f64, dt: f32) -> FrameTime {
        FrameTime {
            number,
            now,
            dt,
            clamped: false,
            fixed: true,
        }
    }

    #[test]
    fn eng_120_a_sample_leaves_the_window_once_it_is_span_old() {
        let mut window = Rolling::new(1.0);
        window.push(0.0, 4.0);
        window.push(0.5, 2.0);
        assert_eq!((window.count(), window.sum(), window.max()), (2, 6.0, Some(4.0)));
        window.advance(0.999);
        assert_eq!(window.count(), 2);
        // At exactly 1 s the first sample is no longer inside (at > now − span).
        window.advance(1.0);
        assert_eq!(
            (window.count(), window.mean(), window.max()),
            (1, Some(2.0), Some(2.0))
        );
        window.advance(1.5);
        assert_eq!((window.count(), window.mean(), window.max()), (0, None, None));
        assert_eq!(window.sum(), 0.0);
        window.push(2.0, f64::NAN);
        assert_eq!(window.count(), 0);
    }

    #[test]
    fn eng_120_rolling_maximum_follows_evictions() {
        let mut window = Rolling::new(1.0);
        for (at, value) in [(0.0, 9.0), (0.2, 3.0), (0.4, 7.0), (0.6, 1.0)] {
            window.push(at, value);
        }
        assert_eq!(window.max(), Some(9.0));
        window.advance(1.0);
        assert_eq!(window.max(), Some(7.0));
        window.advance(1.5);
        assert_eq!(window.max(), Some(1.0));
    }

    #[test]
    fn eng_120_percentile_is_nearest_rank_within_one_percent() {
        let mut window = Rolling::with_percentiles(10.0);
        // 99 frames of 10 ms and one of 50 ms: the 99th percentile is 10 ms, the maximum 50 ms.
        for index in 0..100 {
            window.push(f64::from(index) * 0.01, if index == 50 { 50.0 } else { 10.0 });
        }
        let p99 = window.percentile(99.0).unwrap();
        assert!((10.0..=10.1).contains(&p99), "{p99}");
        assert_eq!(window.max(), Some(50.0));
        // Two slow frames in 100 put the 99th percentile on the slow ones.
        window.push(1.0, 50.0);
        let p99 = window.percentile(99.0).unwrap();
        assert_eq!(p99, 50.0, "clamped to the maximum");
        // Every value equal: the percentile is that value exactly.
        let mut same = Rolling::with_percentiles(1.0);
        for index in 0..30 {
            same.push(f64::from(index) / 30.0, 33.3);
        }
        assert_eq!(same.percentile(99.0), Some(33.3));
        assert_eq!(Rolling::new(1.0).percentile(99.0), None);
        // Evicted samples leave the histogram as well.
        window.advance(20.0);
        assert_eq!(window.percentile(99.0), None);
        window.push(20.0, 0.001);
        assert_eq!(window.percentile(50.0), Some(0.001));
        window.push(20.1, 1.0e9);
        assert_eq!(window.percentile(100.0), Some(1.0e9));
    }

    #[test]
    fn eng_120_frame_windows_of_1_s_and_10_s() {
        let mut stats = FrameStats::default();
        // 32 frames per second for 2 s, then 8 per second for 1 s (steps exact in binary).
        let mut number = 0;
        for _ in 0..64 {
            stats.record(frame(number, number as f64 / 32.0, 1.0 / 32.0));
            number += 1;
        }
        let figures = stats.figures();
        assert_eq!(figures.short.frames, 32);
        assert_eq!(figures.short.fps, 32.0);
        assert_eq!(figures.short.mean_ms, Some(31.25));
        assert_eq!(figures.long.frames, 64);
        let start = 63.0 / 32.0;
        for step in 1..=8 {
            stats.record(frame(number, start + f64::from(step) * 0.125, 0.125));
            number += 1;
        }
        let figures = stats.figures();
        assert_eq!(figures.short.frames, 8);
        assert_eq!(figures.short.fps, 8.0);
        assert_eq!(figures.last_ms, Some(125.0));
        assert_eq!(figures.long.frames, 72);
        assert_eq!(figures.long.max_ms, Some(125.0));
        // The 72nd of 72 by nearest rank: the slowest frame.
        assert_eq!(figures.long.p99_ms, Some(125.0));
        // 10 s later every earlier frame has left both windows.
        stats.record(frame(number, start + 11.0, 0.1));
        let figures = stats.figures();
        assert_eq!((figures.short.frames, figures.long.frames), (1, 1));
        assert_eq!(figures.short.fps, 0.1);
    }

    #[test]
    fn eng_120_first_frame_and_clamped_frames() {
        let mut stats = FrameStats::default();
        stats.record(FrameTime {
            number: 0,
            now: 5.0,
            dt: 0.0,
            clamped: false,
            fixed: false,
        });
        let figures = stats.figures();
        assert_eq!(
            (figures.last_ms, figures.short.frames, figures.short.fps),
            (None, 0, 0.0)
        );
        stats.record(FrameTime {
            number: 1,
            now: 7.0,
            dt: 0.1,
            clamped: true,
            fixed: false,
        });
        let figures = stats.figures();
        assert_eq!(figures.clamped, 1);
        assert_eq!(figures.last_ms, Some(2_000.0));
    }

    /// ENG-011, ENG-111: the timer keeps the sub-steps in the order they ran, each timed from its begin to the next
    /// one's, and a new tick forgets the last.
    #[test]
    fn eng_011_world_step_timer_keeps_each_sub_step_in_order_with_its_time() {
        use cs_platform::clock::ManualClock;

        let clock = ManualClock::new();
        let mut timer = WorldStepTimer::with_profiler(clock.clone());
        let ms = Duration::from_millis;
        timer.start();
        for (step, spent) in [
            (WorldStep::Player, 1),
            (WorldStep::Camera, 2),
            (WorldStep::Zone, 4),
        ] {
            timer.begin(step);
            clock.advance(ms(spent));
        }
        let times = timer.finish();
        assert_eq!(
            timer.ran(),
            [
                (WorldStep::Player, ms(1)),
                (WorldStep::Camera, ms(2)),
                (WorldStep::Zone, ms(4)),
            ]
        );
        assert_eq!(times.get(WorldStep::Camera), Some(ms(2)));
        assert_eq!(times.get(WorldStep::Entities), None);
        assert_eq!(times, timer.times());
        timer.start();
        assert!(timer.ran().is_empty());
        assert_eq!(timer.finish(), WorldStepTimes::default());
        assert_eq!(
            WorldStep::ALL.map(WorldStep::label),
            ["F6.1", "F6.2", "F6.3", "F6.4", "F6.5", "F6.6"]
        );
    }

    /// ENG-111, ENG-121: the world sub-step times recorded at F6 join the 1 s windows at the frame's F10; a second
    /// without a world tick empties them.
    #[test]
    fn eng_111_world_sub_step_times_are_averaged_over_1_s() {
        let mut stats = FrameStats::default();
        assert_eq!(stats.figures().world_ms, [None; 6]);
        let ms = Duration::from_millis;
        for (index, entities) in [2, 4].into_iter().enumerate() {
            let mut times = WorldStepTimes::default();
            times.0[WorldStep::Player.index()] = Some(ms(1));
            times.0[WorldStep::Entities.index()] = Some(ms(entities));
            stats.record_world(&times);
            stats.record(frame(index as u64, index as f64 * 0.5, 0.5));
        }
        let [player, camera, entities, ..] = stats.figures().world_ms;
        assert_eq!((player, camera, entities), (Some(1.0), None, Some(3.0)));
        // Two records in one frame add up.
        let mut times = WorldStepTimes::default();
        times.0[WorldStep::Hud.index()] = Some(ms(1));
        stats.record_world(&times);
        stats.record_world(&times);
        stats.record(frame(2, 1.0, 0.5));
        assert_eq!(stats.figures().world_ms[WorldStep::Hud.index()], Some(2.0));
        stats.record(frame(3, 2.5, 1.5));
        assert_eq!(stats.figures().world_ms, [None; 6]);
    }

    #[test]
    fn eng_111_step_times_are_averaged_per_step_over_1_s() {
        let mut stats = FrameStats::default();
        assert_eq!(stats.figures().steps_ms, [None; 10]);
        assert_eq!(stats.figures().long_frames, None);
        let ms = Duration::from_millis;
        for (index, render) in [2, 4].into_iter().enumerate() {
            stats.record(frame(index as u64, index as f64 * 0.5, 0.5));
            let mut steps = StepTimes::default();
            steps.set(FrameStep::Begin, ms(1));
            steps.set(FrameStep::Render, ms(render));
            stats.record_loop(&LoopMeasure {
                steps,
                end: Duration::from_micros(100),
                wait: ms(10),
                long_frames: 3,
                state: Some(LoopState::Focused),
            });
        }
        let figures = stats.figures();
        let [f1, f2, .., f9, f10] = figures.steps_ms;
        assert_eq!(f1, Some(1.0));
        assert_eq!(f2, Some(0.0));
        assert_eq!(f9, Some(3.0));
        assert!((f10.unwrap() - 0.1).abs() < 1e-9);
        assert_eq!(figures.wait_ms, Some(10.0));
        assert_eq!(figures.long_frames, Some(3));
        assert_eq!(figures.state, Some(LoopState::Focused));
        // A second without measures empties the step windows.
        stats.record(frame(2, 2.0, 1.0));
        assert_eq!(stats.figures().steps_ms, [None; 10]);
    }
}
