//! Monotonic high-resolution clock and clamped frame timer (PLAT-040, PLAT-041).
//!
//! The entire client shares one monotonic clock backed by [`std::time::Instant`].
//! Wall-clock time (`std::time::SystemTime` / `time::OffsetDateTime`) is reserved for
//! display, log timestamps, and file names.

use std::fmt;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Default maximum simulation/animation step per frame (100 ms, PLAT-041).
pub const DEFAULT_MAX_STEP: Duration = Duration::from_millis(100);

static PROCESS_EPOCH: OnceLock<Instant> = OnceLock::new();

/// Returns the elapsed monotonic duration since the process-wide clock epoch (PLAT-040).
///
/// The returned duration is guaranteed never to decrease across calls within a process.
#[must_use]
pub fn monotonic_now() -> Duration {
    let epoch = PROCESS_EPOCH.get_or_init(Instant::now);
    epoch.elapsed()
}

/// Source of monotonically increasing elapsed durations.
///
/// Production code uses [`SystemClock`]; tests inject [`ManualClock`] to simulate
/// arbitrary frame intervals and stalls deterministically.
pub trait TimeSource: fmt::Debug + Send + Sync {
    /// Returns the monotonic elapsed duration since this clock's epoch.
    fn elapsed(&self) -> Duration;

    /// Blocks the calling thread for about `duration` with the OS's high-resolution timer (ENG-030's pacing
    /// sleep). A test clock advances itself instead.
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    /// One turn of a busy wait (ENG-030's final wait of at most 0.5 ms). A test clock advances itself instead.
    fn spin(&self) {
        std::hint::spin_loop();
    }
}

impl<T: TimeSource + ?Sized> TimeSource for &T {
    fn elapsed(&self) -> Duration {
        (**self).elapsed()
    }

    fn sleep(&self, duration: Duration) {
        (**self).sleep(duration);
    }

    fn spin(&self) {
        (**self).spin();
    }
}

impl<T: TimeSource + ?Sized> TimeSource for Arc<T> {
    fn elapsed(&self) -> Duration {
        (**self).elapsed()
    }

    fn sleep(&self, duration: Duration) {
        (**self).sleep(duration);
    }

    fn spin(&self) {
        (**self).spin();
    }
}

impl<T: TimeSource + ?Sized> TimeSource for Box<T> {
    fn elapsed(&self) -> Duration {
        (**self).elapsed()
    }

    fn sleep(&self, duration: Duration) {
        (**self).sleep(duration);
    }

    fn spin(&self) {
        (**self).spin();
    }
}

/// Handle to the process-wide monotonic high-resolution clock (PLAT-040).
///
/// All `SystemClock` instances share the exact same [`Instant`] epoch.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl SystemClock {
    /// Returns a handle to the shared process-wide monotonic clock.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Returns the elapsed monotonic duration since the process-wide epoch.
    #[must_use]
    pub fn now(&self) -> Duration {
        monotonic_now()
    }
}

impl TimeSource for SystemClock {
    fn elapsed(&self) -> Duration {
        monotonic_now()
    }
}

/// Injectable manual clock for deterministic tests and simulations.
///
/// Cloning a `ManualClock` returns a handle sharing the same underlying clock value,
/// so a test can pass one handle to [`FrameTimer`] and advance the clock through another.
#[derive(Debug, Clone)]
pub struct ManualClock {
    elapsed: Arc<Mutex<Duration>>,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualClock {
    /// Creates a manual clock starting at `Duration::ZERO`.
    #[must_use]
    pub fn new() -> Self {
        Self::at(Duration::ZERO)
    }

    /// Creates a manual clock starting at `initial`.
    #[must_use]
    pub fn at(initial: Duration) -> Self {
        Self {
            elapsed: Arc::new(Mutex::new(initial)),
        }
    }

    /// Advances the clock by `delta` (saturating on overflow).
    pub fn advance(&self, delta: Duration) {
        let mut guard = self
            .elapsed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = guard.saturating_add(delta);
    }

    /// Sets the clock to an exact elapsed duration.
    pub fn set(&self, elapsed: Duration) {
        let mut guard = self
            .elapsed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = elapsed;
    }

    /// Reads the current elapsed duration of this clock.
    #[must_use]
    pub fn now(&self) -> Duration {
        *self
            .elapsed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl ManualClock {
    /// How far one [`TimeSource::spin`] turn advances a manual clock.
    pub const SPIN_STEP: Duration = Duration::from_micros(1);
}

impl TimeSource for ManualClock {
    fn elapsed(&self) -> Duration {
        self.now()
    }

    /// Advances the clock by `duration` without blocking.
    fn sleep(&self, duration: Duration) {
        self.advance(duration);
    }

    /// Advances the clock by [`Self::SPIN_STEP`] without blocking.
    fn spin(&self) {
        self.advance(Self::SPIN_STEP);
    }
}

/// Measured and clamped duration for one frame (PLAT-041).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameStep {
    /// Actual measured monotonic duration since the previous tick.
    pub raw: Duration,
    /// Clamped step (`raw.min(max_step)`) to feed into simulation and animation.
    pub dt: Duration,
    /// `true` when `raw` exceeded `max_step` and was clamped.
    pub clamped: bool,
}

impl FrameStep {
    /// Clamped frame step in seconds as `f32`.
    #[must_use]
    pub fn dt_secs_f32(&self) -> f32 {
        self.dt.as_secs_f32()
    }

    /// Clamped frame step in seconds as `f64`.
    #[must_use]
    pub fn dt_secs_f64(&self) -> f64 {
        self.dt.as_secs_f64()
    }

    /// Raw measured frame duration in seconds as `f64`.
    #[must_use]
    pub fn raw_secs_f64(&self) -> f64 {
        self.raw.as_secs_f64()
    }
}

/// Optional frame-rate cap setting (PLAT-041).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrameRateCap {
    /// No artificial frame-rate cap.
    #[default]
    Unlimited,
    /// Target maximum frames per second.
    Hz(NonZeroU32),
}

impl FrameRateCap {
    /// Minimum target duration per frame for this cap, or `None` when unlimited.
    #[must_use]
    pub fn min_frame_duration(&self) -> Option<Duration> {
        match *self {
            Self::Unlimited => None,
            Self::Hz(hz) => {
                let nanos = 1_000_000_000u64 / u64::from(hz.get());
                Some(Duration::from_nanos(nanos))
            }
        }
    }

    /// Remaining sleep duration needed to respect the cap after `frame_elapsed` work.
    #[must_use]
    pub fn remaining_sleep(&self, frame_elapsed: Duration) -> Option<Duration> {
        let min_dur = self.min_frame_duration()?;
        min_dur.checked_sub(frame_elapsed).filter(|d| !d.is_zero())
    }
}

/// Frame timer measuring elapsed monotonic time and clamping long stalls (PLAT-041).
#[derive(Debug, Clone)]
pub struct FrameTimer<C = SystemClock> {
    clock: C,
    last_tick: Duration,
    max_step: Duration,
    total_game_time: Duration,
}

impl FrameTimer<SystemClock> {
    /// Creates a frame timer using the shared [`SystemClock`] and [`DEFAULT_MAX_STEP`] (100 ms).
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock(SystemClock::new(), DEFAULT_MAX_STEP)
    }

    /// Creates a frame timer using the shared [`SystemClock`] and a custom `max_step`.
    #[must_use]
    pub fn with_max_step(max_step: Duration) -> Self {
        Self::with_clock(SystemClock::new(), max_step)
    }
}

impl Default for FrameTimer<SystemClock> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: TimeSource> FrameTimer<C> {
    /// Creates a frame timer backed by an arbitrary [`TimeSource`] and `max_step`.
    #[must_use]
    pub fn with_clock(clock: C, max_step: Duration) -> Self {
        let last_tick = clock.elapsed();
        Self {
            clock,
            last_tick,
            max_step,
            total_game_time: Duration::ZERO,
        }
    }

    /// Creates a frame timer backed by `clock` using [`DEFAULT_MAX_STEP`] (100 ms).
    #[must_use]
    pub fn with_clock_default_max_step(clock: C) -> Self {
        Self::with_clock(clock, DEFAULT_MAX_STEP)
    }

    /// Advances the timer to the current clock reading and returns the clamped [`FrameStep`].
    pub fn tick(&mut self) -> FrameStep {
        let now = self.clock.elapsed();
        let raw = now.saturating_sub(self.last_tick);
        self.last_tick = now;

        let clamped = raw > self.max_step;
        let dt = if clamped { self.max_step } else { raw };
        self.total_game_time = self.total_game_time.saturating_add(dt);

        FrameStep { raw, dt, clamped }
    }

    /// Returns the configured maximum step per frame.
    #[must_use]
    pub const fn max_step(&self) -> Duration {
        self.max_step
    }

    /// Updates the maximum step per frame.
    pub fn set_max_step(&mut self, max_step: Duration) {
        self.max_step = max_step;
    }

    /// Returns the accumulated clamped game time since this timer was created.
    #[must_use]
    pub const fn total_game_time(&self) -> Duration {
        self.total_game_time
    }

    /// Returns a reference to the underlying [`TimeSource`].
    #[must_use]
    pub const fn clock(&self) -> &C {
        &self.clock
    }

    /// Resets the baseline tick timestamp to the current clock value without advancing game time.
    pub fn reset(&mut self) {
        self.last_tick = self.clock.elapsed();
    }
}
