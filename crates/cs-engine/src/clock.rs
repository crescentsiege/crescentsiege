//! The sampled client clock, fixed time steps and the minimised update rate (ENG-020, ENG-021, ENG-024,
//! ENG-031).

use std::{num::ParseFloatError, ops::RangeInclusive, str::FromStr, time::Duration};

use cs_platform::clock::{SystemClock, TimeSource};

/// The range of `engine.hidden_hz` (ENG-140).
pub const HIDDEN_HZ_RANGE: RangeInclusive<u16> = 10..=60;

/// The default of `engine.hidden_hz` (ENG-140).
pub const DEFAULT_HIDDEN_HZ: u16 = 20;

/// Why an `engine.hidden_hz` value is refused at start-up (ENG-031, ENG-140, ARCH-062).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HiddenRateError {
    #[error("engine.hidden_hz {0} is outside 10 to 60")]
    Range(u16),
    #[error("engine.hidden_hz {hz}: 1 / {hz} s is longer than the maximum step {max_step:?}")]
    AboveMaxStep { hz: u16, max_step: Duration },
}

/// The update interval while the window is minimised or hidden: 1 / `hidden_hz` (ENG-030, ENG-031).
///
/// Refused when `hidden_hz` is out of range or when the interval exceeds `max_step`, so a minimised client never
/// loses game time to the clamp.
pub fn hidden_interval(hidden_hz: u16, max_step: Duration) -> Result<Duration, HiddenRateError> {
    if !HIDDEN_HZ_RANGE.contains(&hidden_hz) {
        return Err(HiddenRateError::Range(hidden_hz));
    }
    // 1 / hz ≤ max_step, compared exactly in nanoseconds: max_step × hz ≥ 1 s.
    if max_step.as_nanos() * u128::from(hidden_hz) < Duration::from_secs(1).as_nanos() {
        return Err(HiddenRateError::AboveMaxStep {
            hz: hidden_hz,
            max_step,
        });
    }
    Ok(Duration::from_secs(1) / u32::from(hidden_hz))
}

/// The representable f32 step used by virtual frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FixedStep(f32);

#[derive(Debug, thiserror::Error)]
pub enum FixedStepError {
    #[error("invalid fixed step: {0}")]
    Number(#[from] ParseFloatError),
    #[error("fixed step must be between 0.001 and 0.1 seconds")]
    Range,
}

impl FromStr for FixedStep {
    type Err = FixedStepError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let seconds = value.parse::<f64>()?;
        if !(0.001..=0.1).contains(&seconds) {
            return Err(FixedStepError::Range);
        }
        Ok(Self(value.parse()?))
    }
}

/// The time shared by every step of one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameTime {
    pub number: u64,
    pub now: f64,
    pub dt: f32,
    pub clamped: bool,
    pub fixed: bool,
}

#[derive(Debug)]
pub struct FrameClock<C = SystemClock> {
    source: C,
    max_step: Duration,
    fixed: Option<FixedStep>,
    previous: Option<Duration>,
    frame: u64,
}

impl FrameClock {
    pub fn new(max_step: Duration, fixed: Option<FixedStep>) -> Self {
        Self::with_source(SystemClock::new(), max_step, fixed)
    }
}

impl<C: TimeSource> FrameClock<C> {
    pub fn with_source(source: C, max_step: Duration, fixed: Option<FixedStep>) -> Self {
        Self {
            source,
            max_step,
            fixed,
            previous: None,
            frame: 0,
        }
    }

    /// The clock the frame time stamps are read from; ENG-030's pacing waits on it.
    pub fn source(&self) -> &C {
        &self.source
    }

    /// The monotonic reading behind the last frame's time stamp t_f, or `None` before the first frame and on a
    /// virtual clock (ENG-024).
    pub fn stamp(&self) -> Option<Duration> {
        self.previous
    }

    pub fn begin(&mut self) -> FrameTime {
        let number = self.frame;
        self.frame = self.frame.saturating_add(1);
        if let Some(FixedStep(step)) = self.fixed {
            return FrameTime {
                number,
                now: number as f64 * f64::from(step),
                dt: step,
                clamped: false,
                fixed: true,
            };
        }
        let now = self.source.elapsed();
        let raw = self
            .previous
            .replace(now)
            .map_or(Duration::ZERO, |last| now.saturating_sub(last));
        FrameTime {
            number,
            now: now.as_secs_f64(),
            dt: raw.min(self.max_step).as_secs_f32(),
            clamped: raw > self.max_step,
            fixed: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_platform::clock::ManualClock;

    #[test]
    fn eng_021_first_step_is_zero_and_only_an_excess_step_is_clamped() {
        let source = ManualClock::at(Duration::from_secs(1));
        let max_step = Duration::from_millis(100);
        let mut clock = FrameClock::with_source(&source, max_step, None);
        let first = clock.begin();
        assert_eq!(first.dt, 0.0);
        assert!(!first.clamped);

        source.advance(max_step);
        let at_limit = clock.begin();
        assert_eq!(at_limit.dt, 0.1);
        assert!(!at_limit.clamped);

        source.advance(Duration::from_secs(2));
        let stalled = clock.begin();
        assert_eq!(stalled.now, 3.1);
        assert_eq!(stalled.dt, 0.1);
        assert!(stalled.clamped);

        source.advance(Duration::from_millis(25));
        let next = clock.begin();
        assert_eq!(next.dt, 0.025);
        assert!(!next.clamped);
    }

    #[test] // ENG-024: the step is the nearest f32 to the given value and the wall clock is ignored.
    fn eng_024_fixed_step_is_the_nearest_f32_and_ignores_the_wall_clock() -> Result<(), FixedStepError> {
        let step: FixedStep = "0.033333333".parse()?;
        let thirtieth = 1.0_f32 / 30.0;
        assert_eq!(step.0, 0.033_333_333_f64 as f32);
        assert_eq!(step.0.to_bits() + 1, thirtieth.to_bits());
        for bad in ["0.0009", "0.11", "-0.01", "NaN", "fast"] {
            assert!(bad.parse::<FixedStep>().is_err(), "accepted {bad}");
        }
        assert!("0.001".parse::<FixedStep>().is_ok() && "0.1".parse::<FixedStep>().is_ok());

        let source = ManualClock::at(Duration::from_secs(5));
        let mut clock = FrameClock::with_source(&source, Duration::from_millis(100), Some(step));
        for number in 0..4_u64 {
            let time = clock.begin();
            assert_eq!(time.number, number);
            assert_eq!(time.dt, step.0);
            assert_eq!(time.now, number as f64 * f64::from(step.0));
            assert!(time.fixed && !time.clamped);
            source.advance(Duration::from_secs(3));
        }
        Ok(())
    }

    #[test]
    fn t_eng_04_hidden_hz_above_the_maximum_step_is_refused() {
        let max_step = Duration::from_millis(50);
        assert_eq!(
            hidden_interval(10, max_step),
            Err(HiddenRateError::AboveMaxStep { hz: 10, max_step })
        );
        let message = hidden_interval(10, max_step).unwrap_err().to_string();
        assert!(message.contains("engine.hidden_hz 10"), "{message}");

        // 1 / 20 = 0.05 equals the maximum step, which is allowed.
        assert_eq!(hidden_interval(20, max_step), Ok(max_step));
        assert_eq!(
            hidden_interval(19, max_step),
            Err(HiddenRateError::AboveMaxStep { hz: 19, max_step })
        );
    }

    #[test]
    fn eng_031_hidden_interval_is_one_over_hidden_hz_within_its_range() {
        let max_step = Duration::from_millis(100);
        assert_eq!(
            hidden_interval(DEFAULT_HIDDEN_HZ, max_step),
            Ok(Duration::from_millis(50))
        );
        assert_eq!(hidden_interval(10, max_step), Ok(Duration::from_millis(100)));
        assert_eq!(hidden_interval(25, max_step), Ok(Duration::from_millis(40)));
        assert_eq!(
            hidden_interval(60, max_step),
            Ok(Duration::from_nanos(16_666_666))
        );
        for hz in [0, 9, 61, u16::MAX] {
            assert_eq!(
                hidden_interval(hz, Duration::from_secs(1)),
                Err(HiddenRateError::Range(hz))
            );
        }
    }
}
