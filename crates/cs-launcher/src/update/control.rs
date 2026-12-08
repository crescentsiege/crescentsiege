use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use cs_platform::clock::{ManualClock, SystemClock, TimeSource};

use super::UpdateError;

/// The updater's time: progress speed, retry delays (PKG-076) and the
/// bandwidth schedule (LCH-023). [`SystemClock`] is the production clock.
/// A [`ManualClock`] is a stepped test clock (TST-007): each wait moves it
/// forward by the wait instead of blocking.
pub trait UpdateClock: fmt::Debug + Send + Sync {
    /// The monotonic time since the clock's epoch.
    fn elapsed(&self) -> Duration;
    /// Called before the updater blocks for up to `timeout`, waking early for
    /// a pause, resume or cancel. Returns `true` when the clock has itself
    /// moved forward by `timeout`, so that the updater does not block.
    fn wait(&self, timeout: Duration) -> bool;
}

impl UpdateClock for SystemClock {
    fn elapsed(&self) -> Duration {
        TimeSource::elapsed(self)
    }

    fn wait(&self, _: Duration) -> bool {
        false
    }
}

impl UpdateClock for ManualClock {
    fn elapsed(&self) -> Duration {
        TimeSource::elapsed(self)
    }

    fn wait(&self, timeout: Duration) -> bool {
        self.advance(timeout);
        true
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum UpdateStep {
    #[default]
    Content,
    Client,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum UpdatePhase {
    #[default]
    Checking,
    Downloading,
    Installing,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub phase: UpdatePhase,
    pub paused: bool,
    pub total_bytes: Option<u64>,
    pub completed_bytes: u64,
    pub bytes_per_second: f64,
    pub time_left: Option<Duration>,
}

#[derive(Clone, Debug)]
pub struct UpdateControl(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    clock: Arc<dyn UpdateClock>,
}

impl Default for UpdateControl {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock))
    }
}

#[derive(Debug, Default)]
struct State {
    phase: UpdatePhase,
    step: UpdateStep,
    paused: bool,
    generation: u64,
    cancelled: bool,
    total: Option<u64>,
    completed: u64,
    previous: Option<(Duration, u64)>,
    sample: Option<(Duration, u64)>,
    next_read: Option<Duration>,
}

impl UpdateControl {
    pub(crate) fn new(clock: Arc<dyn UpdateClock>) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::default(),
            changed: Condvar::new(),
            clock,
        }))
    }

    fn now(&self) -> Duration {
        self.0.clock.elapsed()
    }

    pub fn pause(&self) {
        let mut state = self.state();
        state.paused = true;
        state.generation = state.generation.wrapping_add(1);
        state.next_read = None;
        self.0.changed.notify_all();
    }

    pub fn resume(&self) {
        let mut state = self.state();
        state.paused = false;
        state.previous = None;
        state.sample = state.total.map(|_| (self.now(), state.completed));
        self.0.changed.notify_all();
    }

    pub fn cancel(&self) {
        self.state().cancelled = true;
        self.0.changed.notify_all();
    }

    pub fn progress(&self) -> Progress {
        let state = self.state();
        let now = self.now();
        let speed = state
            .previous
            .or(state.sample)
            .filter(|_| !state.paused && !state.cancelled && state.phase == UpdatePhase::Downloading)
            .map_or(0.0, |(start, bytes)| {
                state.completed.saturating_sub(bytes) as f64
                    / now.saturating_sub(start).as_secs_f64().max(0.001)
            });
        let time_left = state.total.and_then(|total| {
            let remaining = total.saturating_sub(state.completed);
            if remaining == 0 {
                Some(Duration::ZERO)
            } else if speed > 0.0 {
                Duration::try_from_secs_f64(remaining as f64 / speed).ok()
            } else {
                None
            }
        });
        Progress {
            phase: state.phase,
            paused: state.paused,
            total_bytes: state.total,
            completed_bytes: state.completed,
            bytes_per_second: speed,
            time_left,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn phase(&self, phase: UpdatePhase) {
        self.state().phase = phase;
    }

    pub(super) fn step(&self, step: UpdateStep) {
        self.state().step = step;
    }

    pub(crate) fn current_step(&self) -> UpdateStep {
        self.state().step
    }

    pub(super) fn plan(&self, bytes: u64, resumed: u64) {
        let mut state = self.state();
        state.total = Some(bytes);
        state.completed = resumed;
        state.sample = Some((self.now(), resumed));
        state.phase = UpdatePhase::Downloading;
    }

    pub(super) fn record(&self, added: u64, removed: u64) {
        let mut state = self.state();
        state.completed = state.completed.saturating_sub(removed).saturating_add(added);
        let now = self.now();
        if state
            .sample
            .is_some_and(|(start, _)| now.saturating_sub(start) >= Duration::from_secs(2))
        {
            state.previous = state.sample;
            state.sample = Some((now, state.completed));
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.state().generation
    }

    pub(super) fn interrupted(&self, generation: u64) -> bool {
        let state = self.state();
        state.paused || state.cancelled || state.generation != generation
    }

    pub(super) fn wait(&self) -> Result<(), UpdateError> {
        let mut state = self.state();
        while state.paused && !state.cancelled {
            state = self
                .0
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if state.cancelled {
            Err(UpdateError::Cancelled)
        } else {
            Ok(())
        }
    }

    pub(super) fn delay(&self, duration: Duration) -> Result<(), UpdateError> {
        let deadline = self.now().saturating_add(duration);
        let mut state = self.state();
        while !state.cancelled && self.now() < deadline {
            state = self.wait_until(state, deadline);
        }
        drop(state);
        self.wait()
    }

    fn wait_until<'a>(&self, state: MutexGuard<'a, State>, deadline: Duration) -> MutexGuard<'a, State> {
        let timeout = deadline.saturating_sub(self.now());
        if self.0.clock.wait(timeout) {
            return state;
        }
        self.0
            .changed
            .wait_timeout(state, timeout)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
    }

    /// Reserve time on one shared schedule, charging all concurrent response bodies.
    pub(super) fn pace(&self, bytes: usize, bandwidth_kib: u32, generation: u64) -> bool {
        if bandwidth_kib == 0 || bytes == 0 {
            return !self.interrupted(generation);
        }
        let mut state = self.state();
        if state.paused || state.cancelled || state.generation != generation {
            return false;
        }
        let now = self.now();
        let deadline = state.next_read.map_or(now, |next| next.max(now))
            + Duration::from_secs_f64(bytes as f64 / (f64::from(bandwidth_kib) * 1024.0));
        state.next_read = Some(deadline);
        while !state.paused && !state.cancelled && state.generation == generation && self.now() < deadline {
            state = self.wait_until(state, deadline);
        }
        !state.paused && !state.cancelled && state.generation == generation
    }
}
