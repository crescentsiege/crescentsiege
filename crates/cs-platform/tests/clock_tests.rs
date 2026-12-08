//! Acceptance and unit tests for `cs_platform::clock` (PLAT-040, PLAT-041, T-PLAT-05).

use std::num::NonZeroU32;
use std::time::Duration;

use cs_platform::clock::{
    DEFAULT_MAX_STEP, FrameRateCap, FrameTimer, ManualClock, SystemClock, monotonic_now,
};

/// T-PLAT-05 (PLAT-041): with an injected clock, a 2-second stall advances the game
/// by at most the configured maximum step (default 100 ms).
#[test]
fn t_plat_05_two_second_stall_clamps_to_default_max_step() {
    let clock = ManualClock::new();
    let mut timer = FrameTimer::with_clock_default_max_step(clock.clone());

    assert_eq!(timer.max_step(), DEFAULT_MAX_STEP);
    assert_eq!(DEFAULT_MAX_STEP, Duration::from_millis(100));

    // Normal 16 ms frame before the stall.
    clock.advance(Duration::from_millis(16));
    let normal = timer.tick();
    assert_eq!(normal.raw, Duration::from_millis(16));
    assert_eq!(normal.dt, Duration::from_millis(16));
    assert!(!normal.clamped);

    // Simulated 2-second stall.
    clock.advance(Duration::from_secs(2));
    let stalled = timer.tick();
    assert_eq!(stalled.raw, Duration::from_secs(2));
    assert_eq!(stalled.dt, DEFAULT_MAX_STEP);
    assert!(stalled.dt <= timer.max_step());
    assert!(stalled.clamped);

    // Accumulated game time only advanced by 16 ms + 100 ms = 116 ms, not 2016 ms.
    assert_eq!(timer.total_game_time(), Duration::from_millis(116));

    // Next normal frame resumes cleanly without carryover from the stall.
    clock.advance(Duration::from_millis(20));
    let recovery = timer.tick();
    assert_eq!(recovery.raw, Duration::from_millis(20));
    assert_eq!(recovery.dt, Duration::from_millis(20));
    assert!(!recovery.clamped);
    assert_eq!(timer.total_game_time(), Duration::from_millis(136));
}

/// T-PLAT-05 (PLAT-041): custom max step clamps a 2-second stall to the configured limit.
#[test]
fn t_plat_05_custom_max_step_clamps_stall() {
    let clock = ManualClock::new();
    let custom_max = Duration::from_millis(50);
    let mut timer = FrameTimer::with_clock(clock.clone(), custom_max);

    clock.advance(Duration::from_secs(2));
    let step = timer.tick();
    assert_eq!(step.raw, Duration::from_secs(2));
    assert_eq!(step.dt, custom_max);
    assert!(step.clamped);
    assert_eq!(timer.total_game_time(), custom_max);
}

#[test]
fn system_clock_is_monotonic() {
    let clock_a = SystemClock::new();
    let clock_b = SystemClock::new();

    let t0 = monotonic_now();
    let t1 = clock_a.now();
    let t2 = clock_b.now();

    assert!(t1 >= t0);
    assert!(t2 >= t1);
}

#[test]
fn timer_handles_exact_boundary_and_reset() {
    let clock = ManualClock::new();
    let mut timer = FrameTimer::with_clock(clock.clone(), Duration::from_millis(100));

    // Exactly equal to max_step is not clamped.
    clock.advance(Duration::from_millis(100));
    let exact = timer.tick();
    assert_eq!(exact.dt, Duration::from_millis(100));
    assert!(!exact.clamped);

    // Pause / loading screen skipped via reset().
    clock.advance(Duration::from_secs(10));
    timer.reset();
    clock.advance(Duration::from_millis(8));
    let after_reset = timer.tick();
    assert_eq!(after_reset.raw, Duration::from_millis(8));
    assert_eq!(after_reset.dt, Duration::from_millis(8));
    assert!(!after_reset.clamped);
}

#[test]
fn frame_rate_cap_calculations() {
    assert_eq!(FrameRateCap::Unlimited.min_frame_duration(), None);
    assert_eq!(
        FrameRateCap::Unlimited.remaining_sleep(Duration::from_millis(1)),
        None
    );

    let cap60 = FrameRateCap::Hz(NonZeroU32::new(60).unwrap());
    let min_dur = cap60.min_frame_duration().unwrap();
    assert_eq!(min_dur, Duration::from_nanos(16_666_666));
    assert_eq!(
        cap60.remaining_sleep(Duration::from_millis(10)),
        Some(Duration::from_nanos(6_666_666))
    );
    assert_eq!(cap60.remaining_sleep(Duration::from_millis(20)), None);
}
