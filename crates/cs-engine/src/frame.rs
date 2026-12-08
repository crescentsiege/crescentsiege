//! Client and viewer frame orchestration (ENG-010 to ENG-014, ENG-030, ENG-033).

use std::time::Duration;

use cs_audio::mixer::{Mixer, SAMPLE_RATE, Settings, StereoFrame};
use cs_platform::clock::{SystemClock, TimeSource};
use cs_profile::Profile;

use crate::clock::{FrameClock, FrameTime};
use crate::pacing::{
    LongFrame, LongFrames, LoopState, PRESENT_WAIT_MAX, Pacer, PacingConfig, PlayerPacing, StepTimes,
    frame_interval, vsync_applies,
};
use crate::stats::LoopMeasure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStep {
    Begin,
    Platform,
    Completions,
    Network,
    Ui,
    Screen,
    Audio,
    Send,
    Render,
    End,
}

/// The world screen's sub-steps of F6 (ENG-011), in the order the world tick runs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorldStep {
    /// F6.1: world input handlers, the local player's movement and its reports.
    Player,
    /// F6.2: the camera, with shake.
    Camera,
    /// F6.3: entities.
    Entities,
    /// F6.4: the zone in ZON-092's order and the music rules.
    Zone,
    /// F6.5: effects (FXR-072).
    Effects,
    /// F6.6: the HUD.
    Hud,
}

impl WorldStep {
    /// Every sub-step, in ENG-011's order.
    pub const ALL: [Self; 6] = [
        Self::Player,
        Self::Camera,
        Self::Entities,
        Self::Zone,
        Self::Effects,
        Self::Hud,
    ];

    /// The position in [`Self::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    /// The spec's label: `F6.1` to `F6.6`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Player => "F6.1",
            Self::Camera => "F6.2",
            Self::Entities => "F6.3",
            Self::Zone => "F6.4",
            Self::Effects => "F6.5",
            Self::Hud => "F6.6",
        }
    }

    /// A short lower-case name, for statistics file columns.
    pub fn name(self) -> &'static str {
        match self {
            Self::Player => "player",
            Self::Camera => "camera",
            Self::Entities => "entities",
            Self::Zone => "zone",
            Self::Effects => "effects",
            Self::Hud => "hud",
        }
    }
}

/// The host owns the state used by each step. A frame always runs to End.
pub trait FrameHost {
    fn step(&mut self, step: FrameStep, time: FrameTime);

    fn minimised(&self) -> bool {
        false
    }

    /// Whether the visible window has focus (ENG-030).
    fn focused(&self) -> bool {
        true
    }

    /// Whether this frame is play rather than a loading context (ENG-003); only play frames can be long
    /// (ENG-033).
    fn in_play(&self) -> bool {
        true
    }

    /// The pacing settings in use this frame (ENG-030, ENG-141).
    fn player_pacing(&self) -> PlayerPacing {
        PlayerPacing::default()
    }

    /// Waits at most `max` for the present of this frame's F9 when vertical sync paces the loop (ENG-030, ENG-032).
    /// Called only by a paced loop.
    fn wait_present(&mut self, _max: Duration) {}

    /// Called only for a windowed, real-time frame.
    fn pace(&mut self, _time: FrameTime) {}
}

#[derive(Debug)]
pub struct FrameLoop<C = SystemClock> {
    clock: FrameClock<C>,
    headless: bool,
    /// `None`: the loop never waits (tests and tools).
    pacing: Option<PacingConfig>,
    pacer: Pacer,
    long_frames: LongFrames,
    /// Profiling reads for the step times (ENG-020: only profiling reads the clock again within a frame).
    profiler: Box<dyn TimeSource>,
    /// The last frame's measure for the statistics (ENG-121); `long_frames` is read from `long_frames`.
    measure: LoopMeasure,
}

impl<C: TimeSource> FrameLoop<C> {
    /// A loop that does not pace and checks long frames against the default `engine.long_frame_ms`.
    pub fn new(clock: FrameClock<C>, headless: bool) -> Self {
        Self {
            clock,
            headless,
            pacing: None,
            pacer: Pacer::default(),
            long_frames: LongFrames::default(),
            profiler: Box::new(SystemClock),
            measure: LoopMeasure::default(),
        }
    }

    /// Paces the loop by ENG-030 and checks long frames against `config.long_frame` (ENG-033). A virtual clock
    /// still never waits (ENG-024).
    pub fn with_pacing(mut self, config: PacingConfig) -> Self {
        self.long_frames = LongFrames::new(config.long_frame);
        self.pacing = Some(config);
        self
    }

    /// Times the steps with `profiler` instead of the process clock.
    pub fn with_profiler(mut self, profiler: impl TimeSource + 'static) -> Self {
        self.profiler = Box::new(profiler);
        self
    }

    /// Long frames in play since start (ENG-033), for ENG-121's frame statistics.
    pub fn long_frames(&self) -> u64 {
        self.long_frames.count()
    }

    /// What the last frame measured: step times, F10's own time and pacing wait, long frames and window state
    /// (ENG-111, ENG-121).
    pub fn measure(&self) -> LoopMeasure {
        LoopMeasure {
            long_frames: self.long_frames.count(),
            ..self.measure
        }
    }

    /// The next frame's target start on the frame clock, while a cap applies (ENG-030).
    pub fn next_target(&self) -> Option<Duration> {
        self.pacer.target()
    }

    pub fn run<H: FrameHost>(&mut self, host: &mut H) -> FrameTime {
        use FrameStep::*;

        let profiler = &*self.profiler;
        let mut steps = StepTimes::default();
        let mut mark = profiler.elapsed();
        let mut run = |host: &mut H, step: FrameStep, time: FrameTime| {
            host.step(step, time);
            let now = profiler.elapsed();
            steps.set(step, now.saturating_sub(mark));
            mark = now;
        };
        let time = self.clock.begin();
        run(host, Begin, time);
        if !self.headless {
            run(host, Platform, time);
        }
        for step in [Completions, Network, Ui, Screen, Audio, Send] {
            run(host, step, time);
        }
        if !self.headless && !host.minimised() {
            run(host, Render, time);
        }
        host.step(End, time);
        self.check_long_frame(&steps, mark, host.in_play());
        self.measure.steps = steps;
        self.measure.end = self.profiler.elapsed().saturating_sub(mark);
        self.measure.wait = Duration::ZERO;
        if !time.fixed {
            if !self.headless {
                host.pace(time);
            }
            self.pace(host);
        }
        time
    }

    /// F10's long-frame check (ENG-033).
    fn check_long_frame(&mut self, steps: &StepTimes, now: Duration, in_play: bool) {
        match self.long_frames.check(now, steps, in_play) {
            LongFrame::Warn => tracing::warn!(
                threshold_ms = self.long_frames.threshold().as_millis(),
                long_frames = self.long_frames.count(),
                "long frame: F1 to F9 took {}",
                steps.describe()
            ),
            LongFrame::Counted | LongFrame::No => {}
        }
    }

    /// F10's pacing wait (ENG-030): the present under vertical sync, then the cap of the window state.
    fn pace(&mut self, host: &mut impl FrameHost) {
        let Some(config) = self.pacing else {
            return;
        };
        let state = if self.headless {
            LoopState::Headless
        } else if host.minimised() {
            LoopState::Hidden
        } else if host.focused() {
            LoopState::Focused
        } else {
            LoopState::Background
        };
        self.measure.state = Some(state);
        let player = host.player_pacing();
        if vsync_applies(state, player) {
            let before = self.profiler.elapsed();
            host.wait_present(PRESENT_WAIT_MAX);
            self.measure.wait = self.profiler.elapsed().saturating_sub(before);
        }
        let Some(start) = self.clock.stamp() else {
            return;
        };
        self.pacer.schedule(start, frame_interval(state, player, &config));
        self.measure.wait += self.pacer.wait(self.clock.source());
    }
}

/// Advances the real mixer without an output device, preserving fractional samples between frames.
#[derive(Debug)]
pub struct HeadlessAudio {
    pub mixer: Mixer,
    samples: f64,
}

impl HeadlessAudio {
    pub fn from_profile(profile: &Profile) -> std::io::Result<Self> {
        Mixer::new(crate::assets::audio_config(profile), Settings::default()).map(Self::new)
    }

    pub fn new(mixer: Mixer) -> Self {
        Self { mixer, samples: 0.0 }
    }

    pub fn advance(&mut self, time: FrameTime) {
        self.samples += f64::from(time.dt) * f64::from(SAMPLE_RATE);
        let mut remaining = self.samples as usize;
        self.samples -= remaining as f64;
        let mut buffer: [StereoFrame; 512] = [[0.0; 2]; 512];
        while remaining > 0 {
            let count = remaining.min(buffer.len());
            self.mixer.render(buffer.split_at_mut(count).0);
            remaining -= count;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicU64, Ordering},
        time::Duration,
    };

    use super::*;
    use crate::clock::FixedStepError;
    use cs_platform::clock::ManualClock;

    #[derive(Debug, Default)]
    struct CountingClock(AtomicU64);

    impl TimeSource for CountingClock {
        fn elapsed(&self) -> Duration {
            Duration::from_millis(250 + self.0.fetch_add(1, Ordering::Relaxed) * 25)
        }
    }

    #[derive(Default)]
    struct Steps {
        calls: Vec<(FrameStep, FrameTime)>,
        pacing: Vec<FrameTime>,
        minimised: bool,
    }

    impl FrameHost for Steps {
        fn step(&mut self, step: FrameStep, time: FrameTime) {
            self.calls.push((step, time));
        }

        fn minimised(&self) -> bool {
            self.minimised
        }

        fn pace(&mut self, time: FrameTime) {
            self.pacing.push(time);
        }
    }

    #[test]
    fn eng_002_010_020_samples_once_and_runs_each_step_in_order() {
        use FrameStep::*;
        use std::sync::atomic::Ordering::Relaxed;

        let clock = CountingClock::default();
        let mut frames = FrameLoop::new(
            FrameClock::with_source(&clock, Duration::from_millis(100), None),
            false,
        );
        let mut host = Steps::default();
        let order = [
            Begin,
            Platform,
            Completions,
            Network,
            Ui,
            Screen,
            Audio,
            Send,
            Render,
            End,
        ];

        let first = frames.run(&mut host);
        assert_eq!(first.number, 0);
        assert_eq!(first.now, 0.25);
        assert_eq!(host.calls, order.map(|step| (step, first)));
        assert_eq!(host.pacing, [first]);
        assert_eq!(clock.0.load(Relaxed), 1);

        host.calls.clear();
        host.minimised = true;
        let second = frames.run(&mut host);
        assert_eq!(second.number, 1);
        assert_eq!(second.now, 0.275);
        assert_eq!(
            host.calls,
            order
                .into_iter()
                .filter(|step| *step != Render)
                .map(|step| (step, second))
                .collect::<Vec<_>>(),
        );
        assert_eq!(host.pacing, [first, second]);
        assert_eq!(clock.0.load(Relaxed), 2);

        host.calls.clear();
        host.minimised = false;
        let third = frames.run(&mut host);
        assert_eq!(third.number, 2);
        assert_eq!(host.calls, order.map(|step| (step, third)));
    }

    /// A host whose steps take time on a manual clock, with settable window state and pacing settings.
    struct Paced<'a> {
        clock: &'a ManualClock,
        work: Duration,
        minimised: bool,
        focused: bool,
        in_play: bool,
        player: PlayerPacing,
        present_waits: Vec<Duration>,
    }

    impl<'a> Paced<'a> {
        fn new(clock: &'a ManualClock) -> Self {
            Self {
                clock,
                work: Duration::from_millis(2),
                minimised: false,
                focused: true,
                in_play: true,
                player: PlayerPacing {
                    vsync: false,
                    frame_cap: 0,
                    background_fps: 30,
                },
                present_waits: Vec::new(),
            }
        }
    }

    impl FrameHost for Paced<'_> {
        fn step(&mut self, step: FrameStep, _time: FrameTime) {
            if step == FrameStep::Screen {
                self.clock.advance(self.work);
            }
        }

        fn minimised(&self) -> bool {
            self.minimised
        }

        fn focused(&self) -> bool {
            self.focused
        }

        fn in_play(&self) -> bool {
            self.in_play
        }

        fn player_pacing(&self) -> PlayerPacing {
            self.player
        }

        fn wait_present(&mut self, max: Duration) {
            self.present_waits.push(max);
        }
    }

    /// Runs `count` frames and returns the intervals between their time stamps.
    fn intervals(frames: &mut FrameLoop<&ManualClock>, host: &mut Paced<'_>, count: usize) -> Vec<Duration> {
        let mut previous = frames.run(host).now;
        (0..count)
            .map(|_| {
                let now = frames.run(host).now;
                let interval = Duration::from_secs_f64(now - previous);
                previous = now;
                interval
            })
            .collect()
    }

    fn near(actual: &[Duration], expected: Duration) -> bool {
        actual
            .iter()
            .all(|interval| interval.abs_diff(expected) <= Duration::from_micros(1))
    }

    /// ENG-030, T-ENG-04: a paced loop runs at the frame cap when focused, drops to `video.background_fps` when
    /// unfocused, runs at `engine.hidden_hz` when minimised, and takes setting changes from the next frame.
    #[test]
    fn t_eng_04_the_paced_loop_holds_the_rate_of_each_window_state() {
        let clock = ManualClock::at(Duration::from_secs(1));
        let mut frames = FrameLoop::new(
            FrameClock::with_source(&clock, Duration::from_millis(100), None),
            false,
        )
        .with_pacing(PacingConfig::default());
        let mut host = Paced::new(&clock);
        let hz = |rate: u32| Duration::from_secs(1) / rate;

        // Focused with no cap: only the work paces the loop.
        assert!(near(
            &intervals(&mut frames, &mut host, 5),
            Duration::from_millis(2)
        ));
        host.player.frame_cap = 60;
        let capped = intervals(&mut frames, &mut host, 60);
        assert!(near(&capped[1..], hz(60)), "{capped:?}");
        // F10 ends on the next frame's target, one interval after this frame's start.
        let start = clock.now();
        frames.run(&mut host);
        assert_eq!(frames.next_target(), Some(start + hz(60)));
        assert_eq!(clock.now(), start + hz(60));

        host.focused = false;
        assert!(near(&intervals(&mut frames, &mut host, 10)[1..], hz(30)));
        host.player.background_fps = 0;
        assert!(near(&intervals(&mut frames, &mut host, 10)[1..], hz(60)));

        host.minimised = true;
        assert!(near(&intervals(&mut frames, &mut host, 10)[1..], hz(20)));
        // Vertical sync waits on presents of visible frames only.
        assert!(host.present_waits.is_empty());
        host.player.vsync = true;
        intervals(&mut frames, &mut host, 3);
        assert!(host.present_waits.is_empty());
        host.minimised = false;
        intervals(&mut frames, &mut host, 3);
        assert_eq!(host.present_waits, [PRESENT_WAIT_MAX; 4]);
    }

    /// ENG-030, ENG-024: with no window the loop runs at `engine.headless_hz`; a virtual clock never waits.
    #[test]
    fn eng_030_headless_runs_at_headless_hz_and_a_virtual_clock_never_waits() -> Result<(), FixedStepError> {
        let config = PacingConfig {
            headless: Duration::from_millis(40),
            ..PacingConfig::default()
        };
        let clock = ManualClock::at(Duration::from_secs(1));
        let mut frames = FrameLoop::new(
            FrameClock::with_source(&clock, Duration::from_millis(100), None),
            true,
        )
        .with_pacing(config);
        let mut host = Paced::new(&clock);
        host.player.frame_cap = 500;
        host.player.vsync = true;
        assert!(near(
            &intervals(&mut frames, &mut host, 10)[1..],
            Duration::from_millis(40)
        ));
        assert!(host.present_waits.is_empty());

        let virtual_clock = ManualClock::at(Duration::from_secs(1));
        let mut frames = FrameLoop::new(
            FrameClock::with_source(&virtual_clock, Duration::from_millis(100), Some("0.01".parse()?)),
            true,
        )
        .with_pacing(config);
        let mut host = Paced::new(&virtual_clock);
        for _ in 0..5 {
            frames.run(&mut host);
        }
        // Only the steps' work advanced the clock.
        assert_eq!(virtual_clock.now(), Duration::from_millis(1_010));
        assert_eq!(frames.next_target(), None);
        Ok(())
    }

    /// ENG-033: a frame in play whose F1 to F9 take longer than `engine.long_frame_ms` is counted, and frames in a
    /// loading context are not.
    #[test]
    fn eng_033_the_loop_counts_long_frames_in_play() {
        let clock = ManualClock::at(Duration::from_secs(1));
        let mut frames = FrameLoop::new(
            FrameClock::with_source(&clock, Duration::from_millis(100), None),
            true,
        )
        .with_pacing(PacingConfig {
            long_frame: Duration::from_millis(50),
            ..PacingConfig::default()
        })
        .with_profiler(clock.clone());
        let mut host = Paced::new(&clock);
        host.work = Duration::from_millis(50);
        frames.run(&mut host);
        assert_eq!(frames.long_frames(), 0);
        host.work = Duration::from_millis(51);
        for _ in 0..3 {
            frames.run(&mut host);
        }
        assert_eq!(frames.long_frames(), 3);
        host.in_play = false;
        frames.run(&mut host);
        assert_eq!(frames.long_frames(), 3);
        // The pacing wait at F10 is not part of the frame.
        host.in_play = true;
        host.work = Duration::from_millis(1);
        frames.run(&mut host);
        frames.run(&mut host);
        assert_eq!(frames.long_frames(), 3);
    }

    /// ENG-111, ENG-121: the loop's measure gives each step's time, F10's own time apart from its pacing wait, the
    /// wait, the long frames and the window state.
    #[test]
    fn eng_111_the_loop_measures_each_step_and_the_pacing_wait() {
        let clock = ManualClock::at(Duration::from_secs(1));
        let mut frames = FrameLoop::new(
            FrameClock::with_source(&clock, Duration::from_millis(100), None),
            false,
        )
        .with_pacing(PacingConfig {
            long_frame: Duration::from_millis(20),
            ..PacingConfig::default()
        })
        .with_profiler(clock.clone());
        let mut host = Paced::new(&clock);
        host.player.frame_cap = 20;
        host.work = Duration::from_millis(30);
        assert_eq!(frames.measure(), LoopMeasure::default());
        frames.run(&mut host);
        host.work = Duration::from_millis(5);
        frames.run(&mut host);
        let measure = frames.measure();
        assert_eq!(measure.steps.get(FrameStep::Screen), Duration::from_millis(5));
        assert_eq!(measure.steps.total(), Duration::from_millis(5));
        assert_eq!(measure.end, Duration::ZERO);
        // A 20 per second cap: the second frame starts at the first's target and works 5 ms of its 50.
        assert_eq!(measure.wait, Duration::from_millis(45));
        assert_eq!(measure.long_frames, 1);
        assert_eq!(measure.state, Some(LoopState::Focused));
    }

    #[test]
    fn eng_014_headless_keeps_game_steps_and_advances_the_real_mixer()
    -> Result<(), Box<dyn std::error::Error>> {
        use FrameStep::*;

        let clock = CountingClock::default();
        let step = "0.00101".parse()?;
        let mixer = Mixer::new(Default::default(), Settings::default())?;
        let mut audio = HeadlessAudio::new(mixer);
        let mut frames = FrameLoop::new(
            FrameClock::with_source(&clock, Duration::from_millis(100), Some(step)),
            true,
        );
        let mut host = Steps::default();
        let order = [Begin, Completions, Network, Ui, Screen, Audio, Send, End];

        for _ in 0..3 {
            host.calls.clear();
            let time = frames.run(&mut host);
            assert_eq!(host.calls, order.map(|step| (step, time)));
            audio.advance(time);
        }
        assert_eq!(audio.mixer.frame(), 145); // Three 48.48-sample frames.
        assert!(host.pacing.is_empty());
        assert_eq!(clock.0.load(Ordering::Relaxed), 0);
        Ok(())
    }
}
