//! Deterministic ENT-030 to ENT-036 seek and turn.

use cs_profile::engine::entities::{EntitySettings, Facing, Ground, MoveAction};
use glam::Vec3;

use crate::{
    animation::SpeedLimits,
    movement::{Mode, angle_delta, xz},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveSample {
    pub tick: u32,
    pub position: Vec3,
    pub heading: f32,
    pub mode: Mode,
    pub speed: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Displayed {
    pub position: Vec3,
    pub heading: f32,
    pub movement: Mode,
    pub animation_rate: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Speeds {
    pub walk: f32,
    pub run: f32,
    pub back: f32,
}

#[derive(Debug, Clone, Copy)]
struct Segment {
    start: Vec3,
    query: bool,
}

#[derive(Debug)]
pub struct RemoteMotion {
    pub displayed: Displayed,
    pub goal: Vec3,
    pub goal_heading: f32,
    pub mode: Mode,
    pub tick: Option<u32>,
    speed: f32,
    base_speed: f32,
    last_moving: Option<(Mode, f32, f32)>,
    segment: Option<Segment>,
    hold: f32,
    requested_heading: Option<f32>,
    pub(super) snapped: bool,
    spawn_ground: bool,
}

impl RemoteMotion {
    pub fn new(position: Vec3, heading: f32) -> Self {
        Self {
            displayed: Displayed {
                position,
                heading,
                movement: Mode::Stopped,
                animation_rate: 1.0,
            },
            goal: position,
            goal_heading: heading,
            mode: Mode::Stopped,
            tick: None,
            speed: 0.0,
            base_speed: 0.0,
            last_moving: None,
            segment: None,
            hold: 0.0,
            requested_heading: None,
            snapped: false,
            spawn_ground: true,
        }
    }

    pub fn request_heading(&mut self, heading: f32) {
        if heading.is_finite() {
            self.requested_heading = Some(heading);
        }
    }

    pub(super) fn stop(&mut self) {
        self.mode = Mode::Stopped;
        self.goal = self.displayed.position;
        self.goal_heading = self.displayed.heading;
        self.requested_heading = None;
        self.displayed.movement = Mode::Stopped;
        self.displayed.animation_rate = 1.0;
        self.hold = 0.0;
        self.segment = None;
    }

    pub(super) fn receive(
        &mut self,
        sample: MoveSample,
        speeds: Speeds,
        alive: bool,
        distance_pace: Option<f32>,
    ) {
        if self
            .tick
            .is_some_and(|tick| (sample.tick.wrapping_sub(tick) as i32) < 0)
        {
            return;
        }
        self.tick = Some(sample.tick);
        self.goal = sample.position;
        self.goal_heading = sample.heading;
        self.requested_heading = None;
        if !alive {
            self.displayed.position = sample.position;
            self.displayed.heading = sample.heading;
            return;
        }

        let base = match sample.mode {
            Mode::Walk => speeds.walk,
            Mode::Run => speeds.run,
            Mode::Back => speeds.back,
            Mode::Stopped => self.last_moving.map_or(speeds.walk, |(_, _, base)| base),
        };
        // Q-2683: a `stop` never takes its own `speed` field (a stopping player's says 0), in either pacing: it keeps
        // the last moving v, so the entity walks the rest of the way instead of snapping.
        let speed = match (sample.mode, distance_pace, sample.speed) {
            // Q-2681: a distance-paced `stop` before any moving sample takes the way from P to the new G in 1 s.
            (Mode::Stopped, Some(_), _) => self.last_moving.map_or_else(
                || xz(self.goal - self.displayed.position).length(),
                |(_, speed, _)| speed,
            ),
            (Mode::Stopped, None, _) => self.last_moving.map_or(base, |(_, speed, _)| speed),
            (_, Some(pace), _) => pace * xz(self.goal - self.displayed.position).length(),
            (_, None, reported) => reported.map_or(base, f32::abs),
        };
        if sample.mode != Mode::Stopped {
            self.last_moving = Some((sample.mode, speed, base));
        }
        self.mode = sample.mode;
        self.speed = speed;
        self.base_speed = base;
        self.segment = None;
    }

    pub(super) fn advance(
        &mut self,
        dt: f32,
        turns: bool,
        settings: &EntitySettings,
        limits: SpeedLimits,
        run_threshold: f32,
        ground: &impl Fn(Vec3) -> Option<f32>,
    ) {
        let pose = &mut self.displayed;
        if std::mem::take(&mut self.spawn_ground)
            && settings.ground == Ground::Query
            && let Some(height) = ground(pose.position)
            && (height - pose.position.y).abs() <= settings.ground_tolerance
        {
            pose.position.y = height;
        }
        let delta = xz(self.goal) - xz(pose.position);
        let distance = delta.length();
        let snap = distance > 0.0
            && (self.speed == 0.0 || distance > settings.snap_min.max(self.speed * settings.snap_time));
        self.snapped = snap;
        let mut moving = Mode::Stopped;
        if snap {
            pose.position = self.goal;
            if turns {
                pose.heading = self.goal_heading;
            }
            self.hold = if pose.movement != Mode::Stopped && self.mode != Mode::Stopped {
                settings.hold_time
            } else {
                0.0
            };
            // Keep the exact server height at the snap.
            self.segment = Some(Segment {
                start: self.goal,
                query: false,
            });
        } else {
            let segment = self.segment.get_or_insert_with(|| Segment {
                start: pose.position,
                query: settings.ground == Ground::Query
                    && ground(self.goal)
                        .is_some_and(|height| (height - self.goal.y).abs() <= settings.ground_tolerance),
            });
            let speed = if distance > self.speed * settings.lag_time {
                self.speed * settings.catch_up
            } else {
                self.speed
            };
            let travel = speed * dt;
            let reached = distance <= travel;
            if distance > 0.0 {
                let horizontal = if reached {
                    xz(self.goal)
                } else {
                    xz(pose.position) + delta * (travel / distance)
                };
                pose.position.x = horizontal.x;
                pose.position.z = horizontal.y;
                if reached && self.mode != Mode::Stopped {
                    self.hold = (settings.hold_time - (dt - distance / speed)).max(0.0);
                }
            } else {
                self.hold = (self.hold - dt).max(0.0);
            }
            let total = xz(self.goal - segment.start).length();
            let progress = if reached || total == 0.0 {
                1.0
            } else {
                (xz(pose.position - segment.start).length() / total).min(1.0)
            };
            pose.position.y = segment
                .query
                .then(|| ground(pose.position))
                .flatten()
                .unwrap_or(segment.start.y * (1.0 - progress) + self.goal.y * progress);
            if !reached || (self.mode != Mode::Stopped && self.hold > 0.0) {
                moving = self.last_moving.map_or(Mode::Stopped, |(mode, _, _)| mode);
            }
        }
        if snap && self.hold > 0.0 {
            moving = self.mode;
        }
        if settings.move_action == MoveAction::Speed && matches!(moving, Mode::Walk | Mode::Run) {
            moving = if self.speed < run_threshold {
                Mode::Walk
            } else {
                Mode::Run
            };
        }
        if turns && !snap {
            let target = self.requested_heading.unwrap_or_else(|| {
                if settings.face == Facing::Travel && moving != Mode::Stopped && distance > 0.01 {
                    let direction = if moving == Mode::Back { -delta } else { delta };
                    direction.x.atan2(direction.y)
                } else {
                    self.goal_heading
                }
            });
            let remaining = angle_delta(
                target.rem_euclid(std::f32::consts::TAU),
                pose.heading.rem_euclid(std::f32::consts::TAU),
            );
            let turn = settings.turn_rate * dt;
            pose.heading = if remaining.abs() <= turn {
                target
            } else {
                pose.heading + remaining.signum() * turn
            };
        }
        pose.movement = moving;
        pose.animation_rate = if moving == Mode::Stopped {
            1.0
        } else {
            limits.clamp(if self.base_speed > 0.0 {
                self.speed / self.base_speed
            } else {
                1.0
            })
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{PI, TAU};

    fn close(value: f32, expected: f32) {
        assert!((value - expected).abs() < 0.0001, "{value} != {expected}");
    }

    fn sample(tick: u32, position: Vec3, heading: f32, mode: Mode, speed: Option<f32>) -> MoveSample {
        MoveSample {
            tick,
            position,
            heading,
            mode,
            speed,
        }
    }

    const SPEEDS: Speeds = Speeds {
        walk: 2.0,
        back: 1.0,
        run: 5.0,
    };

    #[test]
    fn t_ent_03_seek_catch_up_stop_hold_and_animation_rate() {
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        let settings = EntitySettings::default();
        let limits = SpeedLimits::new(0.25, 1.5).unwrap();
        motion.receive(
            sample(0, Vec3::Z * 3.0, 0.0, Mode::Walk, Some(-4.0)),
            SPEEDS,
            true,
            None,
        );
        motion.advance(0.1, true, &settings, limits, settings.run_threshold, &|_| None);
        close(motion.displayed.position.z, 0.6);
        close(motion.displayed.animation_rate, 1.5);
        motion.receive(
            sample(1, Vec3::Z * 3.0, 0.0, Mode::Stopped, None),
            SPEEDS,
            true,
            None,
        );
        motion.advance(0.1, true, &settings, limits, settings.run_threshold, &|_| None);
        close(motion.displayed.position.z, 1.2);
        assert_eq!(motion.displayed.movement, Mode::Walk);
        motion.advance(0.5, true, &settings, limits, settings.run_threshold, &|_| None);
        assert_eq!(motion.displayed.position, Vec3::Z * 3.0);
        assert_eq!(motion.displayed.movement, Mode::Stopped);
        motion.receive(
            sample(2, Vec3::Z * 3.25, 0.0, Mode::Walk, None),
            SPEEDS,
            true,
            None,
        );
        motion.advance(0.2, true, &settings, limits, settings.run_threshold, &|_| None);
        assert_eq!(motion.displayed.position.z, 3.25);
        assert_eq!(motion.displayed.movement, Mode::Walk);
        motion.advance(0.25, true, &settings, limits, settings.run_threshold, &|_| None);
        assert_eq!(motion.displayed.position.z, 3.25);
        assert_eq!(motion.displayed.movement, Mode::Stopped);
    }

    // INP-096: another player is animated at its reported speed ÷ the base speed of the reported state, and the
    // factor does not depend on how often reports arrive.
    #[test]
    fn inp_096_remote_animation_rate_is_the_reported_speed_over_the_state_base_speed() {
        let settings = EntitySettings::default();
        let limits = SpeedLimits::new(0.1, 10.0).unwrap();
        for (mode, reported, expected) in [
            (Mode::Walk, Some(3.0), 1.5),
            (Mode::Run, Some(4.0), 0.8),
            (Mode::Run, Some(7.5), 1.5),
            (Mode::Back, Some(-0.5), 0.5),
            (Mode::Walk, None, 1.0),
        ] {
            let speed = reported.map_or(SPEEDS.walk, f32::abs);
            for interval in [0.1_f32, 0.5, 1.5] {
                let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
                let reports = (3.0 / interval).round() as u32;
                let mut moving = 0;
                for tick in 0..reports {
                    let goal = Vec3::Z * speed * interval * (tick + 1) as f32;
                    motion.receive(sample(tick, goal, 0.0, mode, reported), SPEEDS, true, None);
                    for _ in 0..(interval / 0.05).round() as u32 {
                        motion.advance(0.05, true, &settings, limits, settings.run_threshold, &|_| None);
                        // Sparse reports may let the character arrive and stop before the next one.
                        if motion.displayed.movement != Mode::Stopped {
                            assert_eq!(motion.displayed.movement, mode, "{mode:?} every {interval} s");
                            close(motion.displayed.animation_rate, expected);
                            moving += 1;
                        }
                    }
                }
                assert!(moving >= reports, "{mode:?} every {interval} s moved");
            }
        }
    }

    #[test]
    fn t_ent_031_distance_paced_stop_keeps_the_previous_speed() {
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        let goal = Vec3::Z * 3.0;
        motion.receive(
            sample(1, goal, 0.0, Mode::Run, Some(7.0)),
            SPEEDS,
            true,
            Some(0.5),
        );
        motion.receive(
            sample(2, goal, 0.0, Mode::Stopped, Some(0.0)),
            SPEEDS,
            true,
            Some(0.5),
        );
        close(motion.speed, 1.5);
    }

    /// ENT-031 (Q-2681): with distance pacing, a `stop` sample before any moving one sets v to the horizontal
    /// distance from P to its G ÷ 1 s, whatever its `speed` and the pace factor, each such stop for its own way; a
    /// stop after a moving sample keeps the moving sample's v. Seeking at that v (ENT-032), the entity is still on
    /// the way after a short step and reaches G, which a snap or the template's walk speed would not show.
    #[test]
    fn t_ent_031_q2681_distance_paced_first_stop_takes_the_way_in_one_second() {
        let settings = EntitySettings::default();
        let limits = SpeedLimits::new(0.25, 1.5).unwrap();
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        let goal = Vec3::new(3.0, 7.0, 4.0);
        for speed in [Some(0.0), None, Some(7.0)] {
            motion.receive(
                sample(1, goal, 0.0, Mode::Stopped, speed),
                SPEEDS,
                true,
                Some(0.5),
            );
            close(motion.speed, 5.0);
        }
        // A later stop, still before any moving sample, takes its own way in 1 s too.
        motion.receive(
            sample(2, Vec3::new(6.0, 0.0, 8.0), 0.0, Mode::Stopped, Some(0.0)),
            SPEEDS,
            true,
            Some(0.5),
        );
        close(motion.speed, 10.0);
        // Seeking from P at 5 m/s: not snapped, and short of G after 0.1 s.
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        motion.receive(
            sample(1, goal, 0.0, Mode::Stopped, Some(0.0)),
            SPEEDS,
            true,
            Some(0.5),
        );
        motion.advance(0.1, true, &settings, limits, settings.run_threshold, &|_| None);
        let travelled = xz(motion.displayed.position).length();
        assert!(travelled > 0.0 && travelled < 5.0, "{travelled}");
        for _ in 0..40 {
            motion.advance(0.05, true, &settings, limits, settings.run_threshold, &|_| None);
        }
        assert_eq!(xz(motion.displayed.position), xz(goal));
        // After a moving sample, a stop keeps that sample's v, not the way's length.
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        motion.receive(
            sample(1, Vec3::Z * 3.0, 0.0, Mode::Walk, Some(2.0)),
            SPEEDS,
            true,
            Some(0.5),
        );
        motion.receive(
            sample(2, goal, 0.0, Mode::Stopped, Some(0.0)),
            SPEEDS,
            true,
            Some(0.5),
        );
        close(motion.speed, 1.5);
        // Reported pacing keeps ENT-031's stop rule: the walk speed with no moving sample before it, whatever the
        // stop's own `speed` (Q-2683).
        for speed in [None, Some(0.0), Some(7.0)] {
            let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
            motion.receive(sample(1, goal, 0.0, Mode::Stopped, speed), SPEEDS, true, None);
            close(motion.speed, SPEEDS.walk);
        }
    }

    /// T-ENT-03 (ENT-031, ENT-032, Q-2683): a player runs at 5 m/s and sends a stop 0.4 m ahead of its shown place
    /// with `speed` 0: it runs on and reaches the point after 0.08 s, with no snap. A stop's own `speed` never counts,
    /// in either pacing.
    #[test]
    fn t_ent_03_q2683_a_stop_with_speed_0_is_reached_at_the_last_pace_without_a_snap() {
        let settings = EntitySettings::default();
        let limits = SpeedLimits::new(0.25, 1.5).unwrap();
        let dt = 0.01;
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        motion.receive(
            sample(1, Vec3::Z * 2.0, 0.0, Mode::Run, Some(5.0)),
            SPEEDS,
            true,
            None,
        );
        motion.advance(dt, true, &settings, limits, settings.run_threshold, &|_| None);
        let shown = motion.displayed.position.z;
        close(shown, 0.05);
        motion.receive(
            sample(2, Vec3::Z * (shown + 0.4), 0.0, Mode::Stopped, Some(0.0)),
            SPEEDS,
            true,
            None,
        );
        close(motion.speed, 5.0);
        // 0.07 s on it is still 0.05 m short: no snap.
        for _ in 0..7 {
            motion.advance(dt, true, &settings, limits, settings.run_threshold, &|_| None);
        }
        close(motion.displayed.position.z, shown + 0.35);
        assert!(!motion.snapped);
        assert_eq!(motion.displayed.movement, Mode::Run);
        // At 0.08 s it is there.
        motion.advance(dt, true, &settings, limits, settings.run_threshold, &|_| None);
        close(motion.displayed.position.z, shown + 0.4);
        assert!(!motion.snapped);
        // The same under distance pacing: the stop keeps the moving sample's v.
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        motion.receive(
            sample(1, Vec3::Z * 3.0, 0.0, Mode::Run, Some(5.0)),
            SPEEDS,
            true,
            Some(0.5),
        );
        motion.receive(
            sample(2, Vec3::Z * 3.4, 0.0, Mode::Stopped, Some(0.0)),
            SPEEDS,
            true,
            Some(0.5),
        );
        close(motion.speed, 1.5);
    }

    #[test]
    fn t_ent_03_rate_limits_apply_without_a_base_speed() {
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        motion.receive(
            sample(0, Vec3::Z, 0.0, Mode::Walk, Some(2.0)),
            Speeds::default(),
            true,
            None,
        );
        motion.advance(
            0.1,
            true,
            &EntitySettings::default(),
            SpeedLimits::new(0.1, 0.5).unwrap(),
            EntitySettings::default().run_threshold,
            &|_| None,
        );
        close(motion.displayed.animation_rate, 0.5);
    }

    #[test]
    fn t_ent_03_turn_wraps_travel_reverses_and_correction_respects_turns() {
        let mut motion = RemoteMotion::new(Vec3::ZERO, TAU - 0.1);
        let mut settings = EntitySettings {
            turn_rate: 1.0,
            ..EntitySettings::default()
        };
        let limits = SpeedLimits::default();
        motion.receive(
            sample(u32::MAX, Vec3::ZERO, 0.2, Mode::Stopped, None),
            SPEEDS,
            true,
            None,
        );
        motion.advance(0.15, true, &settings, limits, settings.run_threshold, &|_| None);
        close(angle_delta(motion.displayed.heading, 0.0), 0.05);
        motion.receive(sample(0, Vec3::Z, 0.0, Mode::Back, None), SPEEDS, true, None);
        motion.receive(
            sample(u32::MAX, Vec3::X * 20.0, 2.0, Mode::Walk, None),
            SPEEDS,
            true,
            None,
        );
        assert_eq!(motion.tick, Some(0));
        settings.face = Facing::Travel;
        settings.turn_rate = 50.0;
        motion.advance(0.1, true, &settings, limits, settings.run_threshold, &|_| None);
        close(angle_delta(motion.displayed.heading, PI), 0.0);
        motion.request_heading(0.5);
        motion.advance(0.1, true, &settings, limits, settings.run_threshold, &|_| None);
        close(motion.displayed.heading, 0.5);
        motion.receive(
            sample(1, Vec3::splat(30.0), 1.0, Mode::Walk, None),
            SPEEDS,
            true,
            None,
        );
        motion.advance(0.1, false, &settings, limits, settings.run_threshold, &|_| {
            Some(0.0)
        });
        assert_eq!(motion.displayed.position, Vec3::splat(30.0));
        close(motion.displayed.heading, 0.5);
    }

    #[test]
    fn t_ent_04_zero_horizontal_distance_and_missing_intermediate_ground() {
        let settings = EntitySettings::default();
        let limits = SpeedLimits::default();
        let mut motion = RemoteMotion::new(Vec3::ZERO, 0.0);
        motion.receive(
            sample(0, Vec3::Y * 3.0, 0.0, Mode::Stopped, None),
            SPEEDS,
            true,
            None,
        );
        motion.advance(0.1, true, &settings, limits, settings.run_threshold, &|_| None);
        assert_eq!(motion.displayed.position, Vec3::Y * 3.0);

        motion.receive(
            sample(1, Vec3::new(0.0, 5.0, 1.0), 0.0, Mode::Walk, None),
            SPEEDS,
            true,
            None,
        );
        motion.advance(
            0.25,
            true,
            &settings,
            limits,
            settings.run_threshold,
            &|position| (position.z == 1.0).then_some(5.0),
        );
        close(motion.displayed.position.y, 4.0);
        motion.advance(0.25, true, &settings, limits, settings.run_threshold, &|_| {
            Some(5.0)
        });
        assert_eq!(motion.displayed.position, motion.goal);
    }
}
