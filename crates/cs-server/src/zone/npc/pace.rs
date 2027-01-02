//! WLD-080 (Q-1129, Q-1560): the point clients draw for an NPC on a step, which both strike reach
//! tests measure instead of the server position (already the step's end).
//!
//! Under `entities.npc_pace = reported` (WLD-080's `linear`) the point moves from the step's start
//! to its end at the step's sent speed. Under `distance` the server reproduces the clients' pacing
//! recurrence (ENT-031, ENT-032, `cs_world::entities` `RemoteMotion::receive` and `advance`) with
//! the same `entities.*` keys read the same way (`EntitySettings::from_profile`): each moving
//! sample sets v = `pace_factor` ÷ `pace_interval` × the horizontal distance from the drawn point
//! to the new goal (a `stop` sample keeps the last moving v, else the distance ÷ 1 s, Q-2681); each
//! frame snaps when v = 0 or the distance exceeds max(`snap_min`, v × `snap_time`), else moves
//! min(d, speed × dt) toward the goal, the speed being v × `catch_up` while d > v × `lag_time`.
//! The server runs that per-frame update once per tick (dt = 1 ÷ tick rate), evaluated in
//! closed form so a query costs the same however long the step lasts.

use cs_profile::Profile;
use cs_profile::engine::entities::{EntitySettings, NpcPace};
use cs_proto::{EntityMove, MoveMode};

use super::navigation::{horizontal, xz};

/// How NPC steps are drawn, from the `entities.*` keys the clients read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::zone) enum Pace {
    /// `entities.npc_pace = reported`: linear over the step at its sent speed.
    Linear,
    /// `entities.npc_pace = distance` (ENT-031, ENT-032).
    Distance(DistancePace),
}

/// The ENT-031 and ENT-032 constants, as the client store holds them (f32 profile values).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::zone) struct DistancePace {
    /// `pace_factor` ÷ `pace_interval`, computed in f32 as `EntityStore::move_remote` does.
    rate: f32,
    catch_up: f32,
    lag_time: f32,
    snap_min: f32,
    snap_time: f32,
}

impl Pace {
    pub(in crate::zone) fn load(profile: &Profile) -> Self {
        Self::from_settings(&EntitySettings::from_profile(profile))
    }

    pub(in crate::zone) fn from_settings(settings: &EntitySettings) -> Self {
        match settings.npc_pace {
            NpcPace::Reported => Self::Linear,
            NpcPace::Distance => Self::Distance(DistancePace {
                rate: settings.pace_factor / settings.pace_interval,
                catch_up: settings.catch_up,
                lag_time: settings.lag_time,
                snap_min: settings.snap_min,
                snap_time: settings.snap_time,
            }),
        }
    }
}

/// The step an NPC is drawn on: from `start` (the point drawn when the step's sample was sent)
/// toward the server position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MotionStep {
    start: [f32; 3],
    tick: u64,
    kind: StepKind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum StepKind {
    /// Linear at the sent speed, over this many seconds.
    Linear { seconds: f64 },
    /// ENT-031's paced speed v, m/s.
    Distance { speed: f64 },
}

/// What an NPC needs to know to draw its steps.
#[derive(Debug, Default)]
pub(super) struct Drawn {
    step: Option<MotionStep>,
    /// ENT-031: the speed of the last moving sample, kept by `stop` samples.
    last_moving_speed: Option<f32>,
}

impl Drawn {
    /// A step that has not started drawing yet ends now (test placements).
    #[cfg(feature = "test-hooks")]
    pub(super) fn clear_step(&mut self) {
        self.step = None;
    }

    /// Starts the step of `movement`, sent at `tick` from the point drawn now (`start`, the
    /// result of [`Self::shown`] at that tick) with the template's walk and run speeds.
    pub(super) fn begin(
        &mut self,
        start: [f32; 3],
        movement: &EntityMove,
        speeds: [f32; 2],
        tick: u64,
        pace: Pace,
    ) {
        let [walk, run] = speeds;
        let length = horizontal(xz(start), xz(movement.position));
        match pace {
            Pace::Linear => {
                // ENT-031 (Q-2683): a `stop` keeps the last moving speed, else the walk speed, whatever its own
                // `speed` field says, so it is drawn to its point instead of jumping there.
                let speed = match movement.mode {
                    MoveMode::Stop => self.last_moving_speed.unwrap_or(walk),
                    MoveMode::Walk | MoveMode::Back => movement.speed.map_or(walk, f32::abs),
                    MoveMode::Run => movement.speed.map_or(run, f32::abs),
                };
                if movement.mode != MoveMode::Stop {
                    self.last_moving_speed = Some(speed);
                }
                self.step = (speed > 0.0 && length > 0.0).then(|| MotionStep {
                    start,
                    tick,
                    kind: StepKind::Linear {
                        seconds: length / f64::from(speed),
                    },
                });
            }
            Pace::Distance(pace) => {
                // ENT-031: a moving sample's v comes from the distance, whatever its `speed`; a `stop` keeps the
                // last moving v, and one before any moving sample takes the way in 1 s (Q-2681).
                let speed = if movement.mode == MoveMode::Stop {
                    self.last_moving_speed.unwrap_or(length as f32)
                } else {
                    let speed = pace.rate * length as f32;
                    self.last_moving_speed = Some(speed);
                    speed
                };
                // A zero speed still draws: ENT-032 snaps it on the next frame.
                self.step = (length > 0.0).then(|| MotionStep {
                    start,
                    tick,
                    kind: StepKind::Distance {
                        speed: f64::from(speed),
                    },
                });
            }
        }
    }

    /// The point clients draw at `tick` for an NPC whose server position (its step's end) is
    /// `end`.
    pub(super) fn shown(&self, end: [f32; 3], tick: u64, hz: u16, pace: Pace) -> [f32; 3] {
        let Some(step) = &self.step else {
            return end;
        };
        let ticks = tick.saturating_sub(step.tick);
        match (step.kind, pace) {
            (StepKind::Linear { seconds }, _) => {
                let elapsed = ticks as f64 / f64::from(hz);
                if elapsed >= seconds {
                    end
                } else {
                    lerp(step.start, end, (elapsed / seconds) as f32)
                }
            }
            (StepKind::Distance { speed }, Pace::Distance(pace)) => {
                let total = horizontal(xz(step.start), xz(end));
                let left = distance_left(total, speed, ticks, 1.0 / f64::from(hz.max(1)), pace);
                if ticks == 0 {
                    step.start
                } else if left <= 0.0 || total <= 0.0 {
                    end
                } else {
                    // ENT-035's fallback height follows the horizontal progress.
                    lerp(step.start, end, (1.0 - left / total) as f32)
                }
            }
            // The pace changed under a running step (a profile reload): draw it at its end.
            (StepKind::Distance { .. }, Pace::Linear) => end,
        }
    }
}

/// ENT-032 steps 1 to 3 run `ticks` times with frame time `dt` from horizontal distance `total`
/// at paced speed `speed`: the distance still to go (0 once arrived or snapped).
fn distance_left(total: f64, speed: f64, ticks: u64, dt: f64, pace: DistancePace) -> f64 {
    if total <= 0.0 || ticks == 0 {
        return total;
    }
    // Step 1, the snap: the distance only shrinks, so only the first frame can snap.
    let snap_min = f64::from(pace.snap_min);
    if speed <= 0.0 || total > snap_min.max(speed * f64::from(pace.snap_time)) {
        return 0.0;
    }
    // Steps 2 and 3: catch-up speed while the distance exceeds v × `lag_time`, then v.
    let fast = speed * f64::from(pace.catch_up) * dt;
    let slow = speed * dt;
    let lag = speed * f64::from(pace.lag_time);
    let frames = ticks as f64;
    let fast_frames = if total > lag {
        ((total - lag) / fast).ceil()
    } else {
        0.0
    };
    if frames <= fast_frames {
        return (total - frames * fast).max(0.0);
    }
    let after_fast = (total - fast_frames * fast).max(0.0);
    (after_fast - (frames - fast_frames) * slow).max(0.0)
}

fn lerp(from: [f32; 3], to: [f32; 3], progress: f32) -> [f32; 3] {
    let [x, y, z] = from;
    let [end_x, end_y, end_z] = to;
    [
        x + (end_x - x) * progress,
        y + (end_y - y) * progress,
        z + (end_z - z) * progress,
    ]
}

#[cfg(test)]
#[path = "pace_tests.rs"]
mod tests;
