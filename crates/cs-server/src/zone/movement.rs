//! Server-side movement validation. All elapsed time comes from the zone clock.
use std::collections::VecDeque;

use cs_profile::Profile;
use cs_proto::{MoveInput, MoveMode};
use tokio::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub(super) struct Settings {
    walk: f64,
    run: f64,
    back: f64,
    turbo: f64,
    gm_level: u8,
    tolerance: f64,
    slack: f64,
    report: f64,
    pub(super) height: f32,
    fall_time: f64,
    pub(super) broadcast_rate: u32,
    suspect_count: usize,
    suspect_window: f64,
    suspect_grace: f64,
    pub(super) suspect_kick: bool,
    window: f64,
    window_tolerance: f64,
    jitter: f64,
    speed_grace: f64,
    stall_allowance: f64,
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Self {
        let number = |key, fallback| profile.float(key).unwrap_or(fallback);
        let integer = |key, fallback| profile.int(key).unwrap_or(fallback);
        Self {
            walk: number("move.walk_speed", 1.5),
            run: number("move.run_speed", 4.5),
            back: number("move.back_speed", 1.5).abs(),
            turbo: number("move.gm_turbo", 10.0),
            gm_level: u8::try_from(integer("controls.gm_level", 1).clamp(0, i64::from(u8::MAX))).unwrap_or(1),
            tolerance: number("move.tolerance", 1.2),
            slack: number("move.slack", 0.5),
            report: number("move.report_interval", 0.1),
            height: number("move.height_tolerance", 2.0) as f32,
            fall_time: number("move.fall_time", 3.0),
            broadcast_rate: integer("move.broadcast_rate", 10) as u32,
            suspect_count: integer("move.suspect_count", 5) as usize,
            suspect_window: number("move.suspect_window", 10.0),
            suspect_grace: number("move.suspect_grace", 1.0),
            suspect_kick: profile.bool("move.suspect_kick").unwrap_or(false),
            window: number("move.window", 3.0),
            window_tolerance: number("move.window_tolerance", 1.1),
            jitter: number("move.window_jitter", 0.25),
            speed_grace: number("move.speed_grace", 1.0),
            stall_allowance: number("move.stall_allowance", 2.0).max(0.0),
        }
    }

    pub(super) fn gm(&self, level: u8) -> bool {
        level >= self.gm_level
    }

    /// WLD-010 (Q-1592): whether a movement lock that began at tick `started` refuses an input
    /// applied at `tick`. An input applied within `move.speed_grace` of the lock's start is
    /// checked as any other: the client keeps moving until it learns of the lock. A lock whose
    /// start was not recorded refuses at once.
    pub(super) fn lock_applies(&self, started: Option<u64>, tick: u64, hz: u16) -> bool {
        started.is_none_or(|start| seconds(tick.saturating_sub(start), hz) > self.speed_grace)
    }

    fn speed(&self, mode: MoveMode) -> f64 {
        match mode {
            MoveMode::Walk => self.walk,
            MoveMode::Run => self.run,
            MoveMode::Back => self.back,
            MoveMode::Stop => 0.0,
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    tick: u64,
    ground: f64,
    allowance: f64,
    max_speed: f64,
}

pub(super) enum Outcome {
    Stale,
    Accepted,
    Correct { suspect: bool, refusal: Refusal },
}

/// Why a report was corrected, with the distance it claimed and the distance this report allowed
/// (Q-1560 diagnostics).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Refusal {
    /// `first_report` (none accepted since placement), `locked`, `too_far`, `sustained_speed` or
    /// `not_walkable` (the walkability test refused it).
    pub(super) reason: &'static str,
    pub(super) allowed: f64,
}

/// Factor samples use a monotonic clock so their age survives a zone's tick origin.
#[derive(Clone, Debug)]
pub(crate) struct SpeedHistory {
    current: f32,
    // Each sample's previous factor was active through that instant, inclusive.
    ended: VecDeque<(Instant, f32)>,
    earlier_peak: f32,
}

impl SpeedHistory {
    pub(crate) fn new(current: f32) -> Self {
        Self {
            current,
            ended: VecDeque::new(),
            earlier_peak: 0.0,
        }
    }

    fn trim(&mut self, now: Instant, last: Instant, grace: Duration) {
        // Before the current grace interval, only the maximum since the last accepted move can matter.
        while let Some(&(end, peak)) = self
            .ended
            .front()
            .filter(|(end, _)| now.saturating_duration_since(*end) > grace)
        {
            self.ended.pop_front();
            if last.saturating_duration_since(end) <= grace {
                self.earlier_peak = self.earlier_peak.max(peak);
            }
        }
    }

    fn sustained_factor(&self) -> f32 {
        self.ended
            .iter()
            .fold(self.current.max(self.earlier_peak), |max, &(_, value)| {
                max.max(value)
            })
    }
}

pub(super) struct Movement {
    seq: Option<u16>,
    mode: MoveMode,
    last_tick: u64,
    last_grounded: u64,
    last_at: Instant,
    placed: u64,
    carry: f64,
    entries: VecDeque<Entry>,
    corrections: VecDeque<u64>,
    last_counted_correction: Option<u64>,
    speed: SpeedHistory,
    factor_tick: Option<u64>,
    /// Q-1560: rate limit of the `info` line for each `MoveCorrection`.
    pub(super) correction_log: super::log_gate::LogGate,
}

impl Movement {
    /// The mode of the last accepted input (`stop` after a placement).
    pub(super) fn mode(&self) -> MoveMode {
        self.mode
    }

    pub(super) fn current_speed(&self, settings: &Settings) -> f64 {
        settings.speed(self.mode) * f64::from(self.speed.current)
    }

    pub(super) fn new(tick: u64, now: Instant, speed: SpeedHistory) -> Self {
        let mut movement = Self {
            seq: None,
            mode: MoveMode::Stop,
            last_tick: tick,
            last_grounded: tick,
            last_at: now,
            placed: tick,
            carry: 0.0,
            entries: VecDeque::new(),
            corrections: VecDeque::new(),
            last_counted_correction: None,
            speed,
            factor_tick: None,
            correction_log: Default::default(),
        };
        movement.place(tick, now);
        movement
    }

    pub(super) fn place(&mut self, tick: u64, now: Instant) {
        self.placed = tick;
        self.last_tick = tick;
        self.last_grounded = tick;
        self.last_at = now;
        self.seq = None;
        self.mode = MoveMode::Stop;
        self.carry = 0.0;
        self.entries.clear();
        self.entries.push_back(Entry {
            tick,
            ground: 0.0,
            allowance: 0.0,
            max_speed: 0.0,
        });
        self.speed.earlier_peak = 0.0;
    }

    /// Revoked GM allowances must not survive as movement grace.
    pub(super) fn revoke_speed(&mut self, tick: u64, now: Instant, factor: f32) {
        self.speed = SpeedHistory::new(factor);
        self.factor_tick = None;
        let sequence = self.seq;
        self.place(tick, now);
        self.seq = sequence;
    }

    pub(super) fn into_speed(self) -> SpeedHistory {
        self.speed
    }

    pub(super) fn moving(&self) -> bool {
        self.mode != MoveMode::Stop
    }

    pub(super) fn set_factor(&mut self, tick: u64, now: Instant, factor: f32, settings: &Settings) {
        if factor == self.speed.current {
            return;
        }
        self.speed
            .trim(now, self.last_at, Duration::from_secs_f64(settings.speed_grace));
        if self.factor_tick == Some(tick)
            && let Some((last, peak)) = self.speed.ended.back_mut()
        {
            *last = now;
            *peak = peak.max(self.speed.current);
        } else {
            self.speed.ended.push_back((now, self.speed.current));
        }
        self.speed.current = factor;
        self.factor_tick = Some(tick);
    }

    pub(super) fn apply(&mut self, step: Step<'_>, walkable: impl FnOnce(bool) -> Option<bool>) -> Outcome {
        let Step {
            settings,
            tick,
            now,
            hz,
            input,
            distance,
            gm,
            locked,
        } = step;
        if self
            .seq
            .is_some_and(|last| !(1..=32767).contains(&input.seq.wrapping_sub(last)))
        {
            return Outcome::Stale;
        }

        self.speed
            .trim(now, self.last_at, Duration::from_secs_f64(settings.speed_grace));
        let mode_speed =
            settings.speed(input.mode).max(settings.speed(self.mode)) * if gm { settings.turbo } else { 1.0 };
        let speed = mode_speed * f64::from(self.speed.current);
        let sustained_speed = mode_speed * f64::from(self.speed.sustained_factor());
        let elapsed = self.elapsed(tick, now, hz, settings);
        let base = speed * elapsed * settings.tolerance + self.carry.min(speed * settings.report);
        self.trim_entries(tick, settings, hz);
        let allowed = base + settings.slack;
        let refuse = |reason| Refusal { reason, allowed };
        let Some(previous) = self.entries.back().copied() else {
            return self.correct(tick, input.seq, settings, hz, refuse("first_report"));
        };
        let candidate = Entry {
            tick,
            ground: previous.ground + distance,
            allowance: previous.allowance + sustained_speed * elapsed,
            max_speed: sustained_speed,
        };
        let sustained = settings.window == 0.0 || self.sustained(candidate, settings);
        if locked || distance > allowed || !sustained {
            let reason = if locked {
                "locked"
            } else if distance > allowed {
                "too_far"
            } else {
                "sustained_speed"
            };
            return self.correct(tick, input.seq, settings, hz, refuse(reason));
        }
        let fall_window_open =
            settings.fall_time > 0.0 && seconds(tick - self.last_grounded, hz) <= settings.fall_time;
        let Some(grounded) = walkable(fall_window_open) else {
            return self.correct(tick, input.seq, settings, hz, refuse("not_walkable"));
        };
        if grounded {
            self.last_grounded = tick;
        }

        if let Some(last) = self.entries.back_mut().filter(|entry| entry.tick == tick) {
            *last = Entry {
                max_speed: last.max_speed.max(speed),
                ..candidate
            };
        } else {
            self.entries.push_back(candidate);
        }
        self.seq = Some(input.seq);
        self.mode = input.mode;
        self.last_tick = tick;
        self.last_at = now;
        self.carry = (base - distance).max(0.0);
        self.speed.earlier_peak = 0.0;
        Outcome::Accepted
    }

    /// WLD-010 (Q-1668): seconds since the last accepted input (or placement): the ticks between the
    /// two applications ÷ the tick rate or, when larger, the zone clock's time between them, that part
    /// capped at `move.stall_allowance`, so a stalled tick does not refuse the walking done meanwhile.
    fn elapsed(&self, tick: u64, now: Instant, hz: u16, settings: &Settings) -> f64 {
        let ticks = seconds(tick.saturating_sub(self.last_tick), hz);
        let real = now
            .saturating_duration_since(self.last_at)
            .as_secs_f64()
            .min(settings.stall_allowance);
        ticks.max(real)
    }

    fn trim_entries(&mut self, tick: u64, settings: &Settings, hz: u16) {
        let start = tick.saturating_sub((settings.window * f64::from(hz)).ceil() as u64);
        while self.entries.get(1).is_some_and(|entry| entry.tick <= start) {
            self.entries.pop_front();
        }
    }

    fn sustained(&self, input: Entry, settings: &Settings) -> bool {
        self.entries.front().is_none_or(|anchor| {
            let speed = self
                .entries
                .iter()
                .skip(1)
                .fold(input.max_speed, |max, entry| max.max(entry.max_speed));
            input.ground - anchor.ground
                <= settings.window_tolerance * (input.allowance - anchor.allowance)
                    + settings.jitter * speed
                    + settings.slack
        })
    }

    fn correct(&mut self, tick: u64, seq: u16, settings: &Settings, hz: u16, refusal: Refusal) -> Outcome {
        // Only the first report after placement is exempt from sequence ordering.
        self.seq.get_or_insert(seq);
        let grace_start = self
            .last_counted_correction
            .unwrap_or(self.placed)
            .max(self.placed);
        while self
            .corrections
            .front()
            .is_some_and(|&previous| seconds(tick - previous, hz) > settings.suspect_window)
        {
            self.corrections.pop_front();
        }
        if seconds(tick - grace_start, hz) < settings.suspect_grace {
            return Outcome::Correct {
                suspect: false,
                refusal,
            };
        }
        self.last_counted_correction = Some(tick);
        self.corrections.push_back(tick);
        let suspect = self.corrections.len() >= settings.suspect_count;
        if suspect {
            self.corrections.clear();
        }
        Outcome::Correct { suspect, refusal }
    }
}

fn seconds(ticks: u64, hz: u16) -> f64 {
    ticks as f64 / f64::from(hz)
}

pub(super) struct Step<'a> {
    pub(super) settings: &'a Settings,
    pub(super) tick: u64,
    pub(super) now: Instant,
    pub(super) hz: u16,
    pub(super) input: &'a MoveInput,
    pub(super) distance: f64,
    pub(super) gm: bool,
    pub(super) locked: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_profile::engine::{engine_tables, profile_schema};

    pub(super) fn at(tick: u64) -> Instant {
        static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *EPOCH.get_or_init(Instant::now) + Duration::from_millis(50 * tick)
    }

    pub(super) fn settings() -> Settings {
        Settings::load(&Profile::defaults(
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        ))
    }

    fn report(
        movement: &mut Movement,
        settings: &Settings,
        tick: u64,
        seq: u16,
        mode: MoveMode,
        metres: f64,
        gm: bool,
    ) -> Outcome {
        report_at(movement, settings, tick, at(tick), seq, mode, metres, gm)
    }

    /// As [`report`], applied when the zone clock reads `now` (a stalled tick when it is later
    /// than `at(tick)`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn report_at(
        movement: &mut Movement,
        settings: &Settings,
        tick: u64,
        now: Instant,
        seq: u16,
        mode: MoveMode,
        metres: f64,
        gm: bool,
    ) -> Outcome {
        let input = MoveInput {
            seq,
            tick: u32::MAX,
            position: [0.0; 3],
            heading: 0.0,
            mode,
            speed: Some(99.0),
        };
        movement.apply(
            Step {
                settings,
                tick,
                now,
                hz: 20,
                input: &input,
                distance: metres,
                gm,
                locked: false,
            },
            |_| Some(true),
        )
    }

    /// WLD-013: factor changes at different ticks keep their own ends. Factor 3 ended at tick 1
    /// and factor 2 at tick 10; for inputs after a placement at tick 22 only factor 2 is within
    /// `move.speed_grace`, so v is the run speed × 2 and two slack-sized steps in two ticks
    /// break the sustained bound.
    #[test]
    fn wld_013_factor_changes_at_different_ticks_keep_their_own_ends() {
        let mut settings = settings();
        settings.jitter = 0.0;
        let mut origin = Movement::new(0, at(0), SpeedHistory::new(3.0));
        origin.set_factor(1, at(1), 2.0, &settings);
        origin.set_factor(10, at(10), 1.0, &settings);
        let mut movement = Movement::new(22, at(22), origin.into_speed());
        // WLD-010 allows 4.5 × 0.05 × 1.2 + 0.5 = 0.77 m a tick with no carry left.
        assert!(matches!(
            report(&mut movement, &settings, 23, 1, MoveMode::Run, 0.76, false),
            Outcome::Accepted
        ));
        // WLD-013: 1.52 m > 1.1 × (2 × 9 m/s × 0.05 s) + 0.5 = 1.49 m (factor 3 would allow 1.99).
        let Outcome::Correct { refusal, .. } =
            report(&mut movement, &settings, 24, 2, MoveMode::Run, 0.76, false)
        else {
            panic!("the second step breaks the sustained bound");
        };
        assert_eq!(refusal.reason, "sustained_speed");
        // A step of exactly WLD-010's allowance is within it, so the sustained bound names it.
        let Outcome::Correct { refusal, .. } = report(
            &mut movement,
            &settings,
            24,
            2,
            MoveMode::Run,
            refusal.allowed,
            false,
        ) else {
            panic!("the step at the allowance still breaks the sustained bound");
        };
        assert_eq!(refusal.reason, "sustained_speed");
    }

    /// WLD-010: a report of exactly the allowed distance is accepted; only a longer one is
    /// `too_far`.
    #[test]
    fn wld_010_a_report_of_exactly_the_allowed_distance_is_accepted() {
        let settings = settings();
        let fresh = || Movement::new(0, at(0), SpeedHistory::new(1.0));
        let Outcome::Correct { refusal, .. } =
            report(&mut fresh(), &settings, 2, 1, MoveMode::Run, 2.0, false)
        else {
            panic!("2 m in 0.1 s is too far");
        };
        assert_eq!(refusal.reason, "too_far");
        let mut movement = fresh();
        assert!(matches!(
            report(
                &mut movement,
                &settings,
                2,
                1,
                MoveMode::Run,
                refusal.allowed,
                false
            ),
            Outcome::Accepted
        ));
        // That move used its whole bound, so it leaves no carry: the next tick allows only
        // 4.5 × 0.05 × 1.2 + 0.5 = 0.77 m.
        let Outcome::Correct { refusal, .. } =
            report(&mut movement, &settings, 3, 2, MoveMode::Run, 2.0, false)
        else {
            panic!("2 m in one tick is too far");
        };
        assert!((refusal.allowed - 0.77).abs() < 1e-9, "{refusal:?}");
    }

    /// WLD-013: an entry keeps the highest v of its tick's inputs. The first input of tick 22
    /// still has the doubled factor that ended at tick 1 (within `move.speed_grace` of the
    /// placement at tick 20), the second in the same tick no longer does; the entry keeps 9 m/s
    /// for V, so its jitter term (0.25 s × 9 m/s) lets five 0.75 m steps through where 4.5 m/s
    /// would stop the fifth.
    #[test]
    fn wld_013_an_entry_keeps_the_highest_speed_of_its_ticks_inputs() {
        let settings = settings();
        let mut origin = Movement::new(0, at(0), SpeedHistory::new(2.0));
        origin.set_factor(1, at(1), 1.0, &settings);
        let mut movement = Movement::new(20, at(20), origin.into_speed());
        for (tick, seq, metres) in [(22, 1, 0.3), (22, 2, 0.1)] {
            assert!(matches!(
                report(&mut movement, &settings, tick, seq, MoveMode::Run, metres, false),
                Outcome::Accepted
            ));
        }
        assert_eq!(movement.entries.back().map(|entry| entry.max_speed), Some(9.0));
        for n in 1..=5u16 {
            let outcome = report(
                &mut movement,
                &settings,
                22 + u64::from(n),
                2 + n,
                MoveMode::Run,
                0.75,
                false,
            );
            assert!(matches!(outcome, Outcome::Accepted), "step {n}");
        }
    }

    /// FMS-031, WLD-010: the owner's current speed a companion keeps up with is the last accepted
    /// input's mode speed × the current speed factor: 0 standing, 9 m/s running and 3 m/s
    /// walking at factor 2.
    #[test]
    fn fms_031_current_speed_is_the_mode_speed_times_the_factor() {
        let settings = settings();
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(2.0));
        assert_eq!(movement.current_speed(&settings), 0.0);
        for (tick, seq, mode, expected) in [(2, 1, MoveMode::Run, 9.0), (4, 2, MoveMode::Walk, 3.0)] {
            assert!(matches!(
                report(&mut movement, &settings, tick, seq, mode, 0.1, false),
                Outcome::Accepted
            ));
            assert_eq!(movement.current_speed(&settings), expected, "{mode:?}");
        }
    }

    /// WLD-012: a counted correction stays in the count for `move.suspect_window` (10 s): one
    /// exactly 10 s after the first still makes two, one later than that starts again.
    #[test]
    fn wld_012_corrections_count_within_the_suspect_window() {
        let mut settings = settings();
        settings.suspect_count = 2;
        assert_eq!(settings.suspect_window, 10.0);
        for (second, suspect) in [(300, true), (301, false)] {
            let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
            assert!(matches!(
                report(&mut movement, &settings, 100, 1, MoveMode::Run, 1000.0, false),
                Outcome::Correct { suspect: false, .. }
            ));
            let outcome = report(&mut movement, &settings, second, 2, MoveMode::Run, 1000.0, false);
            assert!(
                matches!(outcome, Outcome::Correct { suspect: actual, .. } if actual == suspect),
                "second correction at tick {second}"
            );
        }
    }

    /// WLD-013: the anchor is the latest entry at or before the current tick − `move.window`
    /// (3 s), and older entries are dropped (at most window × tick rate + 2 are kept). An
    /// allowance earned more than a window ago (a 2 s pause, then standing) no longer covers a
    /// burst of slack-sized steps: the fourth 0.75 m step in four ticks breaks the bound.
    #[test]
    fn wld_013_the_anchor_follows_the_window() {
        let settings = settings();
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
        let mut seq = 0;
        let mut step = |movement: &mut Movement, tick: u64, mode, metres| {
            seq += 1;
            report(movement, &settings, tick, seq, mode, metres, false)
        };
        assert!(matches!(
            step(&mut movement, 40, MoveMode::Run, 0.0),
            Outcome::Accepted
        ));
        for tick in 41..=110 {
            assert!(matches!(
                step(&mut movement, tick, MoveMode::Stop, 0.0),
                Outcome::Accepted
            ));
        }
        assert!(movement.entries.len() <= 62, "{} entries", movement.entries.len());
        for tick in 111..=113 {
            assert!(
                matches!(step(&mut movement, tick, MoveMode::Run, 0.75), Outcome::Accepted),
                "tick {tick}"
            );
        }
        // 3 m > 1.1 × (4 × 4.5 m/s × 0.05 s) + 0.25 s × 4.5 m/s + 0.5 m = 2.615 m.
        let Outcome::Correct { refusal, .. } = step(&mut movement, 114, MoveMode::Run, 0.75) else {
            panic!("the fourth step breaks the sustained bound");
        };
        assert_eq!(refusal.reason, "sustained_speed");
    }

    /// WLD-010, ZON-102 (Q-1071, Q-1740): the walkability test may accept a fall only within
    /// `move.fall_time` (default 3 s) of the last grounded input or placement, inclusive; with 0
    /// there is no window at all, not even at the same server tick.
    #[test]
    fn wld_010_zon_102_the_fall_window_lasts_fall_time_after_the_last_grounded_input() {
        let mut settings = settings();
        assert_eq!(settings.fall_time, 3.0);
        // Each input is applied in the air (walkable but not grounded); returns the window flag.
        let airborne = |movement: &mut Movement, settings: &Settings, tick: u64, seq: u16| {
            let input = MoveInput {
                seq,
                tick: 0,
                position: [0.0; 3],
                heading: 0.0,
                mode: MoveMode::Stop,
                speed: None,
            };
            let mut open = None;
            let outcome = movement.apply(
                Step {
                    settings,
                    tick,
                    now: at(tick),
                    hz: 20,
                    input: &input,
                    distance: 0.0,
                    gm: false,
                    locked: false,
                },
                |window| {
                    open = Some(window);
                    Some(false)
                },
            );
            assert!(matches!(outcome, Outcome::Accepted));
            open.unwrap()
        };
        let mut movement = Movement::new(100, at(100), SpeedHistory::new(1.0));
        assert!(airborne(&mut movement, &settings, 102, 1));
        assert!(
            airborne(&mut movement, &settings, 160, 2),
            "3 s after the placement"
        );
        assert!(!airborne(&mut movement, &settings, 161, 3), "past 3 s");
        settings.fall_time = 0.0;
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
        assert!(!airborne(&mut movement, &settings, 2, 1));
        // Q-1740: a fall time of 0 turns the window off, even at the tick of the placement.
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
        assert!(
            !airborne(&mut movement, &settings, 0, 1),
            "the same tick as the placement"
        );
    }

    /// WLD-010: a GM demoted below the GM level loses its speed factor at once, without the
    /// speed grace or the carry of its earlier moves, and keeps its sequence order.
    #[test]
    fn wld_010_a_revoked_gm_speed_leaves_no_grace_and_keeps_the_sequence() {
        let settings = settings();
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(10.0));
        assert!(matches!(
            report(&mut movement, &settings, 2, 5, MoveMode::Run, 4.0, false),
            Outcome::Accepted
        ));
        movement.revoke_speed(3, at(3), 1.0);
        assert!(matches!(
            report(&mut movement, &settings, 4, 5, MoveMode::Run, 0.0, false),
            Outcome::Stale
        ));
        // One tick at run speed from the placement: 4.5 × 0.05 × 1.2 + 0.5 = 0.77 m.
        let Outcome::Correct { refusal, .. } =
            report(&mut movement, &settings, 4, 6, MoveMode::Run, 2.0, false)
        else {
            panic!("2 m in one tick is too far for factor 1");
        };
        assert_eq!(refusal.reason, "too_far");
        assert!((refusal.allowed - 0.77).abs() < 1e-9, "{refusal:?}");
    }

    /// Q-1560: each correction says why, with the distance the report was allowed, for the log.
    #[test]
    fn q_1560_corrections_carry_their_reason_and_allowance() {
        let settings = settings();
        // A run report 0.1 s after placement may cover run speed × 0.1 s × tolerance, plus slack.
        let allowed = settings.run * 0.1 * settings.tolerance + settings.slack;
        let attempt = |metres: f64, locked: bool, walkable: Option<bool>| {
            let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
            let input = MoveInput {
                seq: 1,
                tick: u32::MAX,
                position: [0.0; 3],
                heading: 0.0,
                mode: MoveMode::Run,
                speed: None,
            };
            let step = Step {
                settings: &settings,
                tick: 2,
                now: at(2),
                hz: 20,
                input: &input,
                distance: metres,
                gm: false,
                locked,
            };
            match movement.apply(step, |_| walkable) {
                Outcome::Correct { refusal, .. } => Some(refusal),
                _ => None,
            }
        };
        assert_eq!(attempt(0.2, false, Some(true)), None);
        for (metres, locked, walkable, reason) in [
            (allowed + 0.01, false, Some(true), "too_far"),
            (0.2, true, Some(true), "locked"),
            (0.2, false, None, "not_walkable"),
        ] {
            let refusal = attempt(metres, locked, walkable).unwrap();
            assert_eq!(refusal.reason, reason);
            assert!((refusal.allowed - allowed).abs() < 1e-9, "{refusal:?}");
        }
    }

    /// WLD-010, INP-003: a character is a GM for `move.gm_turbo` when its GM level is at least
    /// `controls.gm_level` (default 1), and the turbo then multiplies the mode's speed.
    #[test]
    fn wld_010_inp_003_turbo_applies_from_the_gm_level() {
        let settings = settings();
        assert_eq!(settings.gm_level, 1);
        assert!(!settings.gm(0));
        assert!(settings.gm(1));
        assert!(settings.gm(3));
        let raised = Settings {
            gm_level: 3,
            ..settings.clone()
        };
        assert!(!raised.gm(2));
        assert!(raised.gm(3));
        // Ten run reports' worth in one: only a GM's turbo covers it.
        let distance = settings.run * 0.1 * settings.turbo;
        for (gm, accepted) in [(false, false), (true, true)] {
            let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
            let outcome = report(&mut movement, &settings, 2, 1, MoveMode::Run, distance, gm);
            assert_eq!(matches!(outcome, Outcome::Accepted), accepted, "gm {gm}");
        }
    }

    /// WLD-013: v's speed factor is the highest the character had from `move.speed_grace` before
    /// the previous accepted input up to this one. A factor that ended exactly one grace before
    /// an accepted input is still inside the window of the input after it.
    #[test]
    fn wld_013_a_factor_ending_one_grace_before_the_previous_input_still_counts() {
        let mut settings = settings();
        settings.jitter = 0.0;
        assert_eq!(settings.speed_grace, 1.0);
        let mut origin = Movement::new(0, at(0), SpeedHistory::new(2.0));
        // The doubled factor ends at tick 1; tick 21 is one grace (20 ticks at 20 Hz) later.
        origin.set_factor(1, at(1), 1.0, &settings);
        let attempt = |distance| {
            let mut movement = Movement::new(20, at(20), origin.speed.clone());
            assert!(matches!(
                report(&mut movement, &settings, 21, 1, MoveMode::Run, 0.0, false),
                Outcome::Accepted
            ));
            match report(&mut movement, &settings, 41, 2, MoveMode::Run, distance, false) {
                Outcome::Accepted => Ok(()),
                Outcome::Correct { refusal, .. } => Err(refusal.reason),
                Outcome::Stale => panic!("sequence 2 is newer"),
            }
        };
        // WLD-010 allows 4.5 × 1 s × 1.2 + 0.27 carry + 0.5 = 6.17 m. With v at the doubled
        // 9 m/s WLD-013 allows 1.1 × (0.45 + 9) + 0.5 = 10.9 m; at 4.5 m/s it would be 5.9 m.
        assert_eq!(attempt(6.05), Ok(()));
        assert_eq!(attempt(6.3), Err("too_far"));
    }

    /// WLD-010 (Q-1592): a lock refuses only inputs applied more than `move.speed_grace`
    /// (default 1 s) after its recorded start; an unrecorded start refuses at once.
    #[test]
    fn wld_010_lock_applies_only_after_the_speed_grace() {
        let settings = settings();
        assert!(settings.lock_applies(None, 100, 20));
        for (tick, applies) in [(100, false), (105, false), (120, false), (121, true), (130, true)] {
            assert_eq!(settings.lock_applies(Some(100), tick, 20), applies, "tick {tick}");
        }
        // A start recorded after the input's tick (never in practice) is inside the grace.
        assert!(!settings.lock_applies(Some(100), 90, 20));
        let none = Settings {
            speed_grace: 0.0,
            ..settings
        };
        assert!(!none.lock_applies(Some(100), 100, 20));
        assert!(none.lock_applies(Some(100), 101, 20));
    }

    #[test]
    fn t_wld_01_legal_speed_sequences_and_bunched_reports() {
        let settings = settings();
        // 60 simulation seconds for each legal-speed scenario. A seeded schedule
        // delivers in order at 0..100 ms after each report, including same-tick batches.
        for (base, factor, gm) in [(4.5, 1.0, false), (9.0, 2.0, false), (45.0, 1.0, true)] {
            let mut movement = Movement::new(0, at(0), SpeedHistory::new(factor));
            let mut rng = 94u64;
            for n in 1..=600u64 {
                let jitter = super::super::warp::offset(&mut rng, 1.0).abs();
                let tick = n * 2 + (jitter * 3.0) as u64;
                let seq = (n as u16).wrapping_add(65530);
                let result = report(
                    &mut movement,
                    &settings,
                    tick,
                    seq,
                    MoveMode::Run,
                    base / 10.0,
                    gm,
                );
                assert!(
                    matches!(result, Outcome::Accepted),
                    "n={n}, speed={base}, tick={tick}"
                );
                assert!(matches!(
                    report(&mut movement, &settings, tick, seq, MoveMode::Run, 0.0, gm),
                    Outcome::Stale
                ));
            }
            assert!(matches!(
                report(
                    &mut movement,
                    &settings,
                    1205,
                    595,
                    MoveMode::Stop,
                    base / 10.0,
                    gm
                ),
                Outcome::Accepted
            ));
        }
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(2.0));
        for (tick, seq) in [(4, 0), (4, 1)] {
            assert!(matches!(
                report(&mut movement, &settings, tick, seq, MoveMode::Run, 0.9, false),
                Outcome::Accepted
            ));
        }
        for n in 1..=600u64 {
            let tick = 4 + n * 2;
            if n == 3 {
                movement.set_factor(tick - 1, at(tick - 1), 1.0, &settings);
            }
            let distance = if n < 5 { 0.9 } else { 0.45 };
            assert!(matches!(
                report(
                    &mut movement,
                    &settings,
                    tick,
                    (n + 1) as u16,
                    MoveMode::Run,
                    distance,
                    false
                ),
                Outcome::Accepted
            ));
        }
    }

    #[test]
    fn t_wld_01_sustained_bound_flags_speeders_and_zero_window_disables_it() {
        let mut settings = settings();
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
        let mut last_position = 0.0;
        let mut first = None;
        let mut rejected = 0;
        for n in 1..=60u16 {
            let target = 0.585 * f64::from(n);
            match report(
                &mut movement,
                &settings,
                u64::from(n) * 2,
                n,
                MoveMode::Run,
                target - last_position,
                false,
            ) {
                Outcome::Accepted => last_position = target,
                Outcome::Correct { .. } => {
                    first.get_or_insert(n);
                    rejected += 1;
                }
                Outcome::Stale => panic!("strictly increasing sequence"),
            }
        }
        assert!(first.unwrap() <= 30);
        assert!(rejected > 10);
        settings.window = 0.0;
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
        for n in 1..=600u16 {
            assert!(matches!(
                report(
                    &mut movement,
                    &settings,
                    u64::from(n) * 2,
                    n,
                    MoveMode::Run,
                    0.585,
                    false
                ),
                Outcome::Accepted
            ));
        }
    }

    #[test]
    fn correction_grace_after_placement_and_previous_correction() {
        let mut settings = settings();
        settings.suspect_count = 2;
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
        for (seq, (tick, suspect)) in [(1, false), (21, false), (22, false), (41, true)]
            .into_iter()
            .enumerate()
        {
            assert!(
                matches!(report(&mut movement, &settings, tick, seq as u16, MoveMode::Run, 1000.0, false),
                Outcome::Correct { suspect: actual, .. } if actual == suspect)
            );
        }
        movement.place(50, at(50));
        assert!(matches!(
            report(&mut movement, &settings, 51, 65535, MoveMode::Run, 1000.0, false),
            Outcome::Correct { suspect: false, .. }
        ));
        assert!(matches!(
            report(&mut movement, &settings, 52, 9, MoveMode::Stop, 0.0, false),
            Outcome::Accepted
        ));
    }

    #[test]
    fn first_corrected_sequence_after_placement_becomes_the_ordering_anchor() {
        let settings = settings();
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
        assert!(matches!(
            report(&mut movement, &settings, 1, 65535, MoveMode::Run, 25.0, false),
            Outcome::Correct { .. }
        ));
        for seq in [65535, 65534, 32767] {
            assert!(matches!(
                report(&mut movement, &settings, 2, seq, MoveMode::Stop, 0.0, false),
                Outcome::Stale
            ));
        }
        assert!(matches!(
            report(&mut movement, &settings, 2, 0, MoveMode::Stop, 0.0, false),
            Outcome::Accepted
        ));
    }

    #[test]
    fn speed_grace_preserves_sustained_allowance_across_zones_only_while_fresh() {
        let mut settings = settings();
        settings.jitter = 0.0;
        let mut origin = Movement::new(0, at(0), SpeedHistory::new(2.0));
        origin.set_factor(1, at(1), 1.0, &settings);

        let effect = origin.into_speed();
        // At 20 Hz the current-factor WLD-010 bound is 0.77 m. Without history
        // WLD-013 limits this first report to 0.7475 m.
        let attempt = |admit, distance, effect| {
            let mut destination = Movement::new(1, at(admit), effect);
            let input = MoveInput {
                seq: 10,
                tick: 0,
                position: [0.0; 3],
                heading: 0.0,
                mode: MoveMode::Run,
                speed: None,
            };
            destination.apply(
                Step {
                    settings: &settings,
                    tick: 2,
                    now: at(admit + 1),
                    hz: 20,
                    input: &input,
                    distance,
                    gm: false,
                    locked: false,
                },
                |_| Some(true),
            )
        };
        assert!(matches!(attempt(2, 0.76, effect.clone()), Outcome::Accepted));
        assert!(matches!(attempt(2, 0.9, effect.clone()), Outcome::Correct { .. }));
        assert!(matches!(attempt(40, 0.76, effect), Outcome::Correct { .. }));
    }
}

#[cfg(test)]
mod stall_tests {
    //! WLD-010 (Q-1668): a move's elapsed time is the larger of the ticks between the two
    //! applications ÷ the tick rate and the zone clock's time between them, that clock part capped
    //! at `move.stall_allowance` (default 2 s).
    use super::tests::{at, report_at, settings};
    use super::*;

    const WALK: f64 = 1.5;
    const STEP: f64 = 0.15;

    /// A walker placed at tick 0 who reported 0.15 m every second tick (walk speed) for 3 s; its
    /// last report was applied at tick 60. Its carry is at its cap, walk speed × 0.1 s.
    fn walked(settings: &Settings) -> Movement {
        let mut movement = Movement::new(0, at(0), SpeedHistory::new(1.0));
        for n in 1..=30u16 {
            let tick = u64::from(n) * 2;
            let outcome = report_at(
                &mut movement,
                settings,
                tick,
                at(tick),
                n,
                MoveMode::Walk,
                STEP,
                false,
            );
            assert!(matches!(outcome, Outcome::Accepted), "report {n}");
        }
        movement
    }

    /// The walker's next report, applied at `tick` with the zone clock `clock` past tick 60's.
    fn next(settings: &Settings, tick: u64, clock: Duration, metres: f64) -> Result<(), Refusal> {
        let mut movement = walked(settings);
        match report_at(
            &mut movement,
            settings,
            tick,
            at(60) + clock,
            31,
            MoveMode::Walk,
            metres,
            false,
        ) {
            Outcome::Accepted => Ok(()),
            Outcome::Correct { refusal, .. } => Err(refusal),
            Outcome::Stale => panic!("sequence 31 is newer"),
        }
    }

    /// WLD-010's allowed distance for a walk report after `elapsed` seconds, with a full carry.
    fn allowed(settings: &Settings, elapsed: f64) -> f64 {
        WALK * elapsed * settings.tolerance + WALK * settings.report + settings.slack
    }

    fn too_far(result: Result<(), Refusal>, expected: f64) {
        let refusal = result.unwrap_err();
        assert_eq!(refusal.reason, "too_far");
        assert!(
            (refusal.allowed - expected).abs() < 1e-9,
            "{refusal:?}, expected {expected}"
        );
    }

    /// The client's reproduction: the zone clock moves 1.5 s across one tick, and the 2.5 m walked
    /// meanwhile is accepted (WLD-013 counts the same elapsed time, so its bound holds too). The
    /// same report after a tick that took its usual 50 ms is still refused.
    #[test]
    fn wld_010_stalled_tick_accepts_the_walk_done_meanwhile() {
        let settings = settings();
        assert_eq!(settings.stall_allowance, 2.0);
        assert_eq!(next(&settings, 61, Duration::from_millis(1500), 2.5), Ok(()));
        too_far(
            next(&settings, 61, Duration::from_millis(1500), 3.5),
            allowed(&settings, 1.5),
        );
        too_far(
            next(&settings, 61, Duration::from_millis(50), 2.5),
            allowed(&settings, 0.05),
        );
    }

    /// A stall longer than `move.stall_allowance` counts only the allowance: a 5 s stall allows
    /// what a 2 s one does, and refuses beyond it as `too_far`.
    #[test]
    fn wld_010_stall_past_the_allowance_counts_only_the_allowance() {
        let settings = settings();
        let cap = allowed(&settings, settings.stall_allowance);
        assert_eq!(next(&settings, 61, Duration::from_secs(5), cap - 0.05), Ok(()));
        too_far(next(&settings, 61, Duration::from_secs(5), cap + 0.05), cap);
        too_far(next(&settings, 61, Duration::from_secs(2), cap + 0.05), cap);
    }

    /// Normal ticks behave as before: the tick part decides, and it is never capped by the
    /// allowance (a 3 s pause of 60 ticks allows 3 s of walking, more than the 2 s cap would; 5.5 m
    /// also stays inside WLD-013's window bound). The clock running behind the ticks never shortens
    /// the bound.
    #[test]
    fn wld_010_normal_ticks_keep_the_tick_bound() {
        let settings = settings();
        too_far(
            next(&settings, 62, Duration::from_millis(100), 1.0),
            allowed(&settings, 0.1),
        );
        too_far(next(&settings, 62, Duration::ZERO, 1.0), allowed(&settings, 0.1));
        let three = allowed(&settings, 3.0);
        assert!(5.5 > allowed(&settings, settings.stall_allowance));
        assert_eq!(next(&settings, 120, Duration::from_secs(3), 5.5), Ok(()));
        too_far(next(&settings, 120, Duration::from_secs(3), three + 0.05), three);
    }

    /// `move.stall_allowance = 0` restores the tick-only bound.
    #[test]
    fn wld_010_zero_stall_allowance_restores_the_tick_bound() {
        let settings = Settings {
            stall_allowance: 0.0,
            ..settings()
        };
        too_far(
            next(&settings, 61, Duration::from_millis(1500), 2.5),
            allowed(&settings, 0.05),
        );
    }

    /// A placement (`EnterWorld`, `ZoneChange`, `Teleport`, `Respawn`) restarts the clock part too:
    /// a stall before it grants nothing after it.
    #[test]
    fn wld_010_placement_restarts_the_stall_clock() {
        let settings = settings();
        let mut movement = walked(&settings);
        let placed = at(60) + Duration::from_millis(1500);
        movement.place(61, placed);
        let outcome = report_at(
            &mut movement,
            &settings,
            62,
            placed + Duration::from_millis(50),
            7,
            MoveMode::Walk,
            1.0,
            false,
        );
        let Outcome::Correct { refusal, .. } = outcome else {
            panic!("1 m in one tick after a placement is too far");
        };
        assert_eq!(refusal.reason, "too_far");
        let expected = WALK * 0.05 * settings.tolerance + settings.slack;
        assert!((refusal.allowed - expected).abs() < 1e-9, "{refusal:?}");
    }
}
