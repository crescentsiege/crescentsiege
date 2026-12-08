//! Frame pacing and long frames (ENG-030, ENG-033).
//!
//! The decisions are plain functions over a steppable clock ([`TimeSource`]): which rate applies in which window
//! state, the next frame's target start, sleep or spin, and whether a frame was long. [`crate::frame::FrameLoop`]
//! calls them at F10.

use std::{fmt::Write as _, ops::RangeInclusive, time::Duration};

use cs_platform::clock::TimeSource;

use crate::frame::FrameStep;

/// The range of `engine.headless_hz` (ENG-140).
pub const HEADLESS_HZ_RANGE: RangeInclusive<u16> = 1..=1_000;

/// The default of `engine.headless_hz` (ENG-140).
pub const DEFAULT_HEADLESS_HZ: u16 = 30;

/// The range of `engine.long_frame_ms` (ENG-140).
pub const LONG_FRAME_MS_RANGE: RangeInclusive<u32> = 20..=10_000;

/// The default of `engine.long_frame_ms` (ENG-140).
pub const DEFAULT_LONG_FRAME_MS: u32 = 100;

/// The longest busy wait after the pacing sleep (ENG-030: "then waiting at most 0.5 ms more").
pub const SPIN_MAX: Duration = Duration::from_micros(500);

/// At most one long-frame warning per this long (ENG-033).
pub const LONG_FRAME_WARNING_INTERVAL: Duration = Duration::from_secs(10);

/// The longest F10 waits for the present of the frame's own F9 while vertical sync is on: one frame at 20 Hz,
/// the slowest rate the loop otherwise runs at by default (ENG-032, REN-002: never longer than one frame).
pub const PRESENT_WAIT_MAX: Duration = Duration::from_millis(50);

/// Why an `engine.headless_hz` value is refused at start-up (ENG-140, ARCH-062).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("engine.headless_hz {0} is outside 1 to 1000")]
pub struct HeadlessRateError(pub u16);

/// The update interval with no window: 1 / `headless_hz` (ENG-030).
pub fn headless_interval(headless_hz: u16) -> Result<Duration, HeadlessRateError> {
    if !HEADLESS_HZ_RANGE.contains(&headless_hz) {
        return Err(HeadlessRateError(headless_hz));
    }
    Ok(Duration::from_secs(1) / u32::from(headless_hz))
}

/// Why an `engine.long_frame_ms` value is refused at start-up (ENG-140, ARCH-062).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("engine.long_frame_ms {0} is outside 20 to 10000")]
pub struct LongFrameError(pub u32);

/// The long-frame threshold, `engine.long_frame_ms` (ENG-033).
pub fn long_frame_threshold(long_frame_ms: u32) -> Result<Duration, LongFrameError> {
    if !LONG_FRAME_MS_RANGE.contains(&long_frame_ms) {
        return Err(LongFrameError(long_frame_ms));
    }
    Ok(Duration::from_millis(u64::from(long_frame_ms)))
}

/// The window state that picks the loop's rate (ENG-030).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopState {
    /// Visible and focused.
    Focused,
    /// Visible, not focused.
    Background,
    /// Minimised, hidden or occluded (ENG-031).
    Hidden,
    /// No window (ENG-014).
    Headless,
}

/// The player settings of ENG-141 that pace the loop. They apply from the next frame (SET-003 `frame`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerPacing {
    /// `video.vsync`.
    pub vsync: bool,
    /// `video.frame_cap` in frames per second; 0 is no cap.
    pub frame_cap: u16,
    /// `video.background_fps` in frames per second; 0 is no extra cap.
    pub background_fps: u16,
}

impl Default for PlayerPacing {
    /// The schema defaults (ENG-141).
    fn default() -> Self {
        Self {
            vsync: true,
            frame_cap: 0,
            background_fps: 30,
        }
    }
}

/// The client configuration of ENG-140 that paces the loop and finds long frames, checked at start-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacingConfig {
    /// 1 / `engine.hidden_hz` (ENG-031).
    pub hidden: Duration,
    /// 1 / `engine.headless_hz`.
    pub headless: Duration,
    /// `engine.long_frame_ms` (ENG-033).
    pub long_frame: Duration,
}

impl Default for PacingConfig {
    fn default() -> Self {
        Self {
            hidden: Duration::from_secs(1) / u32::from(crate::clock::DEFAULT_HIDDEN_HZ),
            headless: Duration::from_secs(1) / u32::from(DEFAULT_HEADLESS_HZ),
            long_frame: Duration::from_millis(u64::from(DEFAULT_LONG_FRAME_MS)),
        }
    }
}

fn rate_interval(rate: u16) -> Option<Duration> {
    (rate != 0).then(|| Duration::from_secs(1) / u32::from(rate))
}

/// The shortest frame interval the loop may run at in `state`, or `None` for no cap (ENG-030). When several limits
/// apply, the lowest rate (the longest interval) wins.
pub fn frame_interval(state: LoopState, player: PlayerPacing, config: &PacingConfig) -> Option<Duration> {
    match state {
        LoopState::Focused => rate_interval(player.frame_cap),
        LoopState::Background => rate_interval(player.frame_cap).max(rate_interval(player.background_fps)),
        LoopState::Hidden => Some(config.hidden),
        LoopState::Headless => Some(config.headless),
    }
}

/// Whether F10 waits for the frame's present: vertical sync is on and the window is visible (ENG-030). Minimised
/// and headless frames present nothing (ENG-031, ENG-014).
pub fn vsync_applies(state: LoopState, player: PlayerPacing) -> bool {
    player.vsync && matches!(state, LoopState::Focused | LoopState::Background)
}

/// The next frame's target start (ENG-030). Targets follow each other by exactly `interval`, so sleep overshoot
/// does not add up and the mean interval stays on the cap. A frame that started an interval or more behind its
/// target starts a new schedule rather than running a burst of short frames to catch up.
pub fn next_target(previous: Option<Duration>, frame_start: Duration, interval: Duration) -> Duration {
    match previous {
        Some(target) if target.saturating_add(interval) > frame_start => target.saturating_add(interval),
        _ => frame_start.saturating_add(interval),
    }
}

/// What to do now to reach a target start (ENG-030).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// The target has passed: start the frame.
    Ready,
    /// Sleep this long with the OS's timer: until [`SPIN_MAX`] before the target.
    Sleep(Duration),
    /// Within [`SPIN_MAX`] of the target: busy-wait.
    Spin,
}

/// Sleep until shortly before `target`, then spin (ENG-030).
pub fn plan_wait(target: Duration, now: Duration) -> Wait {
    match target.checked_sub(now) {
        None => Wait::Ready,
        Some(left) if left.is_zero() => Wait::Ready,
        Some(left) if left > SPIN_MAX => Wait::Sleep(left - SPIN_MAX),
        Some(_) => Wait::Spin,
    }
}

/// Holds the loop to its cap: the schedule of target starts (ENG-030).
#[derive(Debug, Clone, Default)]
pub struct Pacer {
    target: Option<Duration>,
}

impl Pacer {
    /// The next frame's target start, if any.
    pub fn target(&self) -> Option<Duration> {
        self.target
    }

    /// Schedules the next frame after one that started at `frame_start` (its time stamp t_f). With no cap the
    /// schedule is dropped, and the next capped frame starts a new one.
    pub fn schedule(&mut self, frame_start: Duration, interval: Option<Duration>) -> Option<Duration> {
        self.target = interval.map(|interval| next_target(self.target, frame_start, interval));
        self.target
    }

    /// Waits on `clock` until the target start: sleeps until [`SPIN_MAX`] before it, then spins. Returns the time
    /// waited.
    pub fn wait(&self, clock: &impl TimeSource) -> Duration {
        let Some(target) = self.target else {
            return Duration::ZERO;
        };
        let start = clock.elapsed();
        loop {
            let now = clock.elapsed();
            match plan_wait(target, now) {
                Wait::Ready => return now.saturating_sub(start),
                Wait::Sleep(duration) => clock.sleep(duration),
                Wait::Spin => clock.spin(),
            }
        }
    }
}

/// The steps a long frame is measured over: F1 Begin to F9 Render (ENG-033).
pub const TIMED_STEPS: [FrameStep; 9] = [
    FrameStep::Begin,
    FrameStep::Platform,
    FrameStep::Completions,
    FrameStep::Network,
    FrameStep::Ui,
    FrameStep::Screen,
    FrameStep::Audio,
    FrameStep::Send,
    FrameStep::Render,
];

/// The CPU time of each of F1 to F9 in one frame; a step that did not run took zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StepTimes([Duration; 9]);

impl StepTimes {
    /// Records a step's time. F10 End is not timed here.
    pub fn set(&mut self, step: FrameStep, time: Duration) {
        if let Some(slot) = TIMED_STEPS
            .iter()
            .position(|timed| *timed == step)
            .and_then(|index| self.0.get_mut(index))
        {
            *slot = time;
        }
    }

    pub fn get(&self, step: FrameStep) -> Duration {
        TIMED_STEPS
            .iter()
            .position(|timed| *timed == step)
            .and_then(|index| self.0.get(index).copied())
            .unwrap_or_default()
    }

    /// F1 to F9 together.
    pub fn total(&self) -> Duration {
        self.0.iter().sum()
    }

    /// The warning's text: the total and the time of each step, in milliseconds.
    pub fn describe(&self) -> String {
        let millis = |time: Duration| time.as_secs_f64() * 1_000.0;
        let mut text = format!("{:.1} ms:", millis(self.total()));
        for (index, time) in self.0.iter().enumerate() {
            let _ = write!(text, " F{} {:.1}", index + 1, millis(*time));
        }
        text
    }
}

/// What the long-frame check found (ENG-033).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LongFrame {
    /// Not long, or not in play.
    No,
    /// Long and counted; a warning was logged less than 10 s ago.
    Counted,
    /// Long and counted; log one warning now.
    Warn,
}

/// The long-frame check and counter (ENG-033).
#[derive(Debug, Clone)]
pub struct LongFrames {
    threshold: Duration,
    last_warning: Option<Duration>,
    count: u64,
}

impl Default for LongFrames {
    fn default() -> Self {
        Self::new(PacingConfig::default().long_frame)
    }
}

impl LongFrames {
    pub fn new(threshold: Duration) -> Self {
        Self {
            threshold,
            last_warning: None,
            count: 0,
        }
    }

    pub fn threshold(&self) -> Duration {
        self.threshold
    }

    /// Long frames in play since start: ENG-121's "long frames".
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Checks a frame whose F1 to F9 took `steps`, at monotonic time `now`. A frame in a loading context
    /// (ENG-003) is never long. A long frame is always counted, and warned about at most once per
    /// [`LONG_FRAME_WARNING_INTERVAL`].
    pub fn check(&mut self, now: Duration, steps: &StepTimes, in_play: bool) -> LongFrame {
        if !in_play || steps.total() <= self.threshold {
            return LongFrame::No;
        }
        self.count = self.count.saturating_add(1);
        match self.last_warning {
            Some(last) if now.saturating_sub(last) < LONG_FRAME_WARNING_INTERVAL => LongFrame::Counted,
            _ => {
                self.last_warning = Some(now);
                LongFrame::Warn
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_platform::clock::ManualClock;

    const MS: Duration = Duration::from_millis(1);

    fn player(vsync: bool, frame_cap: u16, background_fps: u16) -> PlayerPacing {
        PlayerPacing {
            vsync,
            frame_cap,
            background_fps,
        }
    }

    #[test]
    fn eng_030_each_window_state_has_its_rate_and_the_lowest_rate_wins() {
        let config = PacingConfig {
            hidden: Duration::from_secs(1) / 25,
            headless: Duration::from_secs(1) / 40,
            long_frame: Duration::from_millis(100),
        };
        let hz = |rate: u32| Some(Duration::from_secs(1) / rate);
        // Focused: the frame cap only; 0 is no cap.
        assert_eq!(
            frame_interval(LoopState::Focused, player(false, 0, 30), &config),
            None
        );
        assert_eq!(
            frame_interval(LoopState::Focused, player(false, 60, 30), &config),
            hz(60)
        );
        assert_eq!(
            frame_interval(LoopState::Focused, player(false, 60, 5), &config),
            hz(60)
        );
        // Background: the cap and the background rate, the lower winning; 0 is no extra cap.
        assert_eq!(
            frame_interval(LoopState::Background, player(false, 0, 30), &config),
            hz(30)
        );
        assert_eq!(
            frame_interval(LoopState::Background, player(false, 60, 30), &config),
            hz(30)
        );
        assert_eq!(
            frame_interval(LoopState::Background, player(false, 30, 144), &config),
            hz(30)
        );
        assert_eq!(
            frame_interval(LoopState::Background, player(false, 60, 0), &config),
            hz(60)
        );
        assert_eq!(
            frame_interval(LoopState::Background, player(false, 0, 0), &config),
            None
        );
        // Hidden and headless: the engine rates, whatever the player settings.
        for settings in [player(true, 0, 0), player(false, 500, 5)] {
            assert_eq!(frame_interval(LoopState::Hidden, settings, &config), hz(25));
            assert_eq!(frame_interval(LoopState::Headless, settings, &config), hz(40));
        }
        // The defaults: no cap when focused, 30 in the background, 20 hidden, 30 headless.
        let defaults = PacingConfig::default();
        let player = PlayerPacing::default();
        assert_eq!(frame_interval(LoopState::Focused, player, &defaults), None);
        assert_eq!(frame_interval(LoopState::Background, player, &defaults), hz(30));
        assert_eq!(frame_interval(LoopState::Hidden, player, &defaults), hz(20));
        assert_eq!(frame_interval(LoopState::Headless, player, &defaults), hz(30));
    }

    #[test]
    fn eng_030_vsync_paces_only_visible_frames() {
        for state in [LoopState::Focused, LoopState::Background] {
            assert!(vsync_applies(state, player(true, 0, 30)));
            assert!(!vsync_applies(state, player(false, 0, 30)));
        }
        for state in [LoopState::Hidden, LoopState::Headless] {
            assert!(!vsync_applies(state, player(true, 0, 30)));
        }
    }

    #[test]
    fn eng_030_sleeps_until_half_a_millisecond_before_the_target_then_spins() {
        let target = Duration::from_millis(100);
        assert_eq!(
            plan_wait(target, Duration::from_millis(90)),
            Wait::Sleep(Duration::from_micros(9_500))
        );
        assert_eq!(
            plan_wait(target, target - SPIN_MAX - Duration::from_nanos(1)),
            Wait::Sleep(Duration::from_nanos(1))
        );
        assert_eq!(plan_wait(target, target - SPIN_MAX), Wait::Spin);
        assert_eq!(plan_wait(target, target - Duration::from_nanos(1)), Wait::Spin);
        assert_eq!(plan_wait(target, target), Wait::Ready);
        assert_eq!(plan_wait(target, target + MS), Wait::Ready);
    }

    #[test]
    fn eng_030_targets_follow_by_one_interval_and_a_late_frame_starts_a_new_schedule() {
        let interval = Duration::from_millis(10);
        assert_eq!(next_target(None, 5 * MS, interval), 15 * MS);
        // Started 0.3 ms late: the next target is still one interval after this one.
        assert_eq!(
            next_target(Some(15 * MS), Duration::from_micros(15_300), interval),
            25 * MS
        );
        // A long frame finished after the next target: the following frame starts on time and catches up.
        assert_eq!(next_target(Some(25 * MS), 34 * MS, interval), 35 * MS);
        // A whole interval late: a new schedule from this frame's start, with no burst.
        assert_eq!(next_target(Some(35 * MS), 45 * MS, interval), 55 * MS);
        assert_eq!(next_target(Some(35 * MS), 80 * MS, interval), 90 * MS);

        let mut pacer = Pacer::default();
        assert_eq!(pacer.schedule(Duration::ZERO, Some(interval)), Some(interval));
        assert_eq!(pacer.schedule(10 * MS, None), None);
        assert_eq!(pacer.target(), None);
        assert_eq!(pacer.wait(&ManualClock::new()), Duration::ZERO);
        assert_eq!(pacer.schedule(50 * MS, Some(interval)), Some(60 * MS));
    }

    /// A clock whose sleeps overshoot by a fixed amount and whose spins take 1 µs; records what was done.
    #[derive(Debug, Default)]
    struct OvershootClock {
        clock: ManualClock,
        overshoot: Duration,
        slept: std::sync::Mutex<Vec<Duration>>,
        spins: std::sync::atomic::AtomicU32,
    }

    impl TimeSource for OvershootClock {
        fn elapsed(&self) -> Duration {
            self.clock.now()
        }

        fn sleep(&self, duration: Duration) {
            self.slept.lock().unwrap().push(duration);
            self.clock.advance(duration + self.overshoot);
        }

        fn spin(&self) {
            self.spins.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.clock.advance(Duration::from_micros(1));
        }
    }

    #[test]
    fn eng_030_the_wait_spins_at_most_half_a_millisecond_and_ends_on_the_target() {
        let clock = OvershootClock::default();
        let mut pacer = Pacer::default();
        pacer.schedule(Duration::ZERO, Some(Duration::from_secs(1) / 60));
        clock.clock.set(Duration::from_millis(4));
        let waited = pacer.wait(&clock);
        assert_eq!(clock.elapsed(), Duration::from_nanos(16_666_666));
        assert_eq!(waited, Duration::from_nanos(12_666_666));
        assert_eq!(*clock.slept.lock().unwrap(), [Duration::from_nanos(12_166_666)]);
        // 500 µs in 1 µs turns.
        assert_eq!(clock.spins.load(std::sync::atomic::Ordering::Relaxed), 500);

        // A sleep that overshoots past the target ends the wait without spinning.
        let late = OvershootClock {
            overshoot: Duration::from_millis(2),
            ..OvershootClock::default()
        };
        let mut pacer = Pacer::default();
        pacer.schedule(Duration::ZERO, Some(10 * MS));
        pacer.wait(&late);
        assert_eq!(late.elapsed(), Duration::from_micros(11_500));
        assert_eq!(late.spins.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    /// T-ENG-04: with vertical sync off, a 60 frame cap gives a mean interval within 2 % over 10 s, here with
    /// varying frame work and a sleep that overshoots by 0.8 ms.
    #[test]
    fn t_eng_04_a_60_cap_holds_the_mean_interval_within_2_percent_over_10_s() {
        let clock = OvershootClock {
            overshoot: Duration::from_micros(800),
            ..OvershootClock::default()
        };
        clock.clock.set(Duration::from_secs(3));
        let config = PacingConfig::default();
        let interval = frame_interval(LoopState::Focused, player(false, 60, 30), &config).unwrap();
        let mut pacer = Pacer::default();
        let first = clock.elapsed();
        let mut frames = 0_u32;
        let mut start = first;
        while start - first < Duration::from_secs(10) {
            // F1 to F9 take 1 to 9 ms.
            clock
                .clock
                .advance(Duration::from_millis(u64::from(frames % 9 + 1)));
            pacer.schedule(start, Some(interval));
            pacer.wait(&clock);
            start = clock.elapsed();
            frames += 1;
        }
        let mean = (start - first).as_secs_f64() / f64::from(frames);
        let error = (mean - interval.as_secs_f64()).abs() / interval.as_secs_f64();
        assert!(error < 0.02, "mean {mean} s over {frames} frames");
        assert!((598..=602).contains(&frames), "{frames} frames in 10 s");
    }

    #[test]
    fn eng_033_a_long_frame_in_play_is_counted_and_warned_about_at_most_once_per_10_s() {
        let mut long = LongFrames::new(100 * MS);
        let mut steps = StepTimes::default();
        steps.set(FrameStep::Begin, 30 * MS);
        steps.set(FrameStep::Screen, 70 * MS);
        // Exactly the threshold is not longer than it.
        assert_eq!(long.check(Duration::from_secs(1), &steps, true), LongFrame::No);
        steps.set(FrameStep::Render, Duration::from_micros(1));
        // In a loading context a long frame is neither warned about nor counted.
        assert_eq!(long.check(Duration::from_secs(1), &steps, false), LongFrame::No);
        assert_eq!(long.count(), 0);

        assert_eq!(long.check(Duration::from_secs(1), &steps, true), LongFrame::Warn);
        assert_eq!(
            long.check(Duration::from_secs(2), &steps, true),
            LongFrame::Counted
        );
        assert_eq!(
            long.check(Duration::from_millis(10_999), &steps, true),
            LongFrame::Counted
        );
        assert_eq!(long.check(Duration::from_secs(11), &steps, true), LongFrame::Warn);
        assert_eq!(
            long.check(Duration::from_secs(12), &steps, true),
            LongFrame::Counted
        );
        assert_eq!(long.count(), 5);
    }

    #[test]
    fn eng_033_the_warning_gives_the_time_of_each_step() {
        let mut steps = StepTimes::default();
        for (index, step) in TIMED_STEPS.into_iter().enumerate() {
            steps.set(step, Duration::from_micros(1_000 * index as u64 + 300));
        }
        steps.set(FrameStep::End, Duration::from_secs(5));
        assert_eq!(steps.get(FrameStep::Screen), Duration::from_micros(5_300));
        assert_eq!(steps.get(FrameStep::End), Duration::ZERO);
        assert_eq!(steps.total(), Duration::from_micros(38_700));
        assert_eq!(
            steps.describe(),
            "38.7 ms: F1 0.3 F2 1.3 F3 2.3 F4 3.3 F5 4.3 F6 5.3 F7 6.3 F8 7.3 F9 8.3"
        );
    }

    #[test]
    fn eng_140_headless_hz_and_long_frame_ms_are_checked() {
        assert_eq!(
            headless_interval(DEFAULT_HEADLESS_HZ),
            Ok(Duration::from_nanos(33_333_333))
        );
        assert_eq!(headless_interval(1), Ok(Duration::from_secs(1)));
        assert_eq!(headless_interval(1_000), Ok(MS));
        for hz in [0, 1_001, u16::MAX] {
            assert_eq!(headless_interval(hz), Err(HeadlessRateError(hz)));
        }
        assert_eq!(long_frame_threshold(DEFAULT_LONG_FRAME_MS), Ok(100 * MS));
        assert_eq!(long_frame_threshold(20), Ok(20 * MS));
        assert_eq!(long_frame_threshold(10_000), Ok(Duration::from_secs(10)));
        for ms in [0, 19, 10_001] {
            assert_eq!(long_frame_threshold(ms), Err(LongFrameError(ms)));
        }
        assert!(
            headless_interval(0)
                .unwrap_err()
                .to_string()
                .contains("engine.headless_hz 0")
        );
        assert!(
            long_frame_threshold(5)
                .unwrap_err()
                .to_string()
                .contains("engine.long_frame_ms 5")
        );
    }
}
