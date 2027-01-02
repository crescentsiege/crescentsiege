//! Q-2645 (REF-020A): a `monster` or `npc` placement's `walk`, the timed points `[t, x, z]` where the recording's own
//! movement rows put the entity. The placement goes straight from point to point at the even speed that arrives at
//! each `t`, facing the way it goes; two points at the same place are a stop, and after the last point it stands. The
//! first leg runs from the placement's own position at the capture's t = 0 to the first point, so a first point at
//! that position stands there until its `t`. The replay's server sends each leg as the NPC's own steps are sent: one
//! move every `npc.step_time` seconds to where the leg is at the step's end, at the leg's speed.
//!
//! Q-2681 (REF-020A): instead of a `walk`, a placement may have `moves`, the recording's own movement messages
//! `[t, x, z, speed]`. Each is sent as it was, at its own `t` to its own point with its own speed, with no steps of
//! ours between them; a speed of 0 is a `stop` sample. They become the same [`WalkStep`]s, not resampled.

use cs_engine::assets::Result;

/// Q-2645: the most points a `walk` may give.
pub(super) const MAX_POINTS: usize = 512;

/// The highest speed, in m/s, a replay NPC's move takes (`npc_step_for_test`).
const MAX_SPEED: f64 = 100.0;

/// One point of a placement's `walk`: the capture time `t` at which the placement is at `at` = [x, z].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WalkPoint {
    pub t: f64,
    pub at: [f32; 2],
}

/// One step of a walk as the replay's server sends it: at capture time `t`, a move to `to` at `speed` m/s; `stop`
/// when the placement stands once it is there (a stop or the walk's end follows).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WalkStep {
    pub t: f64,
    pub to: [f32; 3],
    pub speed: f32,
    pub stop: bool,
}

/// Q-2645: the points of placement `id`'s `walk` as the setup gives them: at least one and at most [`MAX_POINTS`], each
/// `[t, x, z]` of finite numbers, `t` above 0 and above the point before's.
pub(super) fn points(id: &str, raw: &[Vec<f64>]) -> std::result::Result<Vec<WalkPoint>, String> {
    let walk = |problem: String| format!("placement {id:?}: walk {problem} (Q-2645)");
    if raw.is_empty() {
        return Err(walk("needs at least one [t, x, z] point".into()));
    }
    if raw.len() > MAX_POINTS {
        return Err(walk(format!("has {} points, more than {MAX_POINTS}", raw.len())));
    }
    let mut points = Vec::with_capacity(raw.len());
    let mut before = 0.0;
    for (index, point) in raw.iter().enumerate() {
        let number = index + 1;
        let &[t, x, z] = point.as_slice() else {
            return Err(walk(format!(
                "point {number} has {} numbers; each point is [t, x, z]",
                point.len()
            )));
        };
        if ![t, x, z].iter().all(|value| value.is_finite()) {
            return Err(walk(format!("point {number} is not three finite numbers")));
        }
        if t <= before {
            return Err(walk(if index == 0 {
                format!("point 1's t {t} is not above 0")
            } else {
                format!("point {number}'s t {t} is not above point {index}'s t {before}")
            }));
        }
        before = t;
        points.push(WalkPoint {
            t,
            at: [x as f32, z as f32],
        });
    }
    Ok(points)
}

/// Q-2681: one row of a placement's `moves`: the recorded message sent at capture time `t`, to `at` = [x, z] at
/// `speed` m/s (0: a `stop` sample).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MoveRow {
    pub t: f64,
    pub at: [f32; 2],
    pub speed: f32,
}

/// Q-2681: the rows of placement `id`'s `moves` as the setup gives them: at least one and at most [`MAX_POINTS`], each
/// `[t, x, z, speed]` of finite numbers, `t` from 0 and above the row before's, `speed` from 0 to the 100 m/s a move
/// takes.
pub(super) fn move_rows(id: &str, raw: &[Vec<f64>]) -> std::result::Result<Vec<MoveRow>, String> {
    let moves = |problem: String| format!("placement {id:?}: moves {problem} (Q-2681)");
    if raw.is_empty() {
        return Err(moves("needs at least one [t, x, z, speed] row".into()));
    }
    if raw.len() > MAX_POINTS {
        return Err(moves(format!("has {} rows, more than {MAX_POINTS}", raw.len())));
    }
    let mut rows = Vec::with_capacity(raw.len());
    let mut before = None;
    for (index, row) in raw.iter().enumerate() {
        let number = index + 1;
        let &[t, x, z, speed] = row.as_slice() else {
            return Err(moves(format!(
                "row {number} has {} numbers; each row is [t, x, z, speed]",
                row.len()
            )));
        };
        if ![t, x, z, speed].iter().all(|value| value.is_finite()) {
            return Err(moves(format!("row {number} is not four finite numbers")));
        }
        match before {
            None if t < 0.0 => return Err(moves(format!("row 1's t {t} is below 0"))),
            Some(before) if t <= before => {
                return Err(moves(format!(
                    "row {number}'s t {t} is not above row {index}'s t {before}"
                )));
            }
            _ => {}
        }
        if speed < 0.0 {
            return Err(moves(format!("row {number}'s speed {speed} is below 0")));
        }
        if speed > MAX_SPEED {
            return Err(moves(format!(
                "row {number}'s speed {speed} is above the {MAX_SPEED} m/s a move takes"
            )));
        }
        before = Some(t);
        rows.push(MoveRow {
            t,
            at: [x as f32, z as f32],
            speed: speed as f32,
        });
    }
    Ok(rows)
}

/// Q-2681 (REF-020A): the steps the replay's server sends for a placement's `moves`: one per row, at the row's `t`, to
/// its point at the ground height `height` gives (None off the terrain) and at its speed, a `stop` for speed 0. A row
/// off the terrain is an error naming placement `id`.
pub(super) fn move_steps(
    id: &str,
    rows: &[MoveRow],
    height: impl Fn([f32; 2]) -> Option<f32>,
) -> Result<Vec<WalkStep>> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let [x, z] = row.at;
            let y = height(row.at).ok_or_else(|| {
                format!(
                    "placement {id:?}: moves row {}'s point [{x}, {z}] is outside the replay zone terrain (Q-2681)",
                    index + 1
                )
            })?;
            Ok(WalkStep {
                t: row.t,
                to: [x, y, z],
                speed: row.speed,
                stop: row.speed == 0.0,
            })
        })
        .collect()
}

/// The legs of a walk from `from` (the placement's position at t = 0): each its start and end point and times.
fn legs(from: [f32; 2], points: &[WalkPoint]) -> impl Iterator<Item = (WalkPoint, WalkPoint)> + '_ {
    std::iter::once(WalkPoint { t: 0.0, at: from })
        .chain(points.iter().copied())
        .zip(points.iter().copied())
}

/// Whether a leg moves the placement at all (two points at the same place are a stop).
fn moves(start: WalkPoint, end: WalkPoint) -> bool {
    start.at != end.at
}

fn lerp([ax, az]: [f32; 2], [bx, bz]: [f32; 2], share: f64) -> [f32; 2] {
    let along = |a: f32, b: f32| (f64::from(a) + (f64::from(b) - f64::from(a)) * share) as f32;
    [along(ax, bx), along(az, bz)]
}

/// Q-2645: the steps the replay's server sends for the walk from `from` (the placement's position at t = 0): each
/// moving leg cut into steps of `step_time` seconds from the leg's start, each a move to where the leg is at the
/// step's end (the last one to the leg's end point) at the leg's speed, the last one marked `stop` when a stop or the
/// walk's end follows. `height` gives the ground height at a point (None off the terrain). A leg too fast for a move
/// (above 100 m/s) or a step off the terrain is an error naming placement `id`.
pub(super) fn steps(
    id: &str,
    from: [f32; 2],
    points: &[WalkPoint],
    step_time: f64,
    height: impl Fn([f32; 2]) -> Option<f32>,
) -> Result<Vec<WalkStep>> {
    if !(step_time.is_finite() && step_time > 0.0) {
        return Err(format!("the server's npc.step_time {step_time} is not a positive time (Q-2645)").into());
    }
    let legs: Vec<_> = legs(from, points).collect();
    let mut steps = Vec::new();
    for (index, &(start, end)) in legs.iter().enumerate() {
        if !moves(start, end) {
            continue;
        }
        let duration = end.t - start.t;
        let [sx, sz] = start.at.map(f64::from);
        let [ex, ez] = end.at.map(f64::from);
        let speed = (ex - sx).hypot(ez - sz) / duration;
        if speed > MAX_SPEED {
            return Err(format!(
                "placement {id:?}: walk point {} is {speed:.1} m/s from the point before, above the {MAX_SPEED} m/s a \
                 move takes (Q-2645)",
                index + 1
            )
            .into());
        }
        // Float error in the division adds no step.
        let count = ((duration / step_time) - 1e-9).ceil().max(1.0) as usize;
        let stop = legs
            .get(index + 1)
            .is_none_or(|&(next, after)| !moves(next, after));
        for step in 0..count {
            let last = step + 1 == count;
            let at = if last {
                end.at
            } else {
                lerp(start.at, end.at, (step + 1) as f64 * step_time / duration)
            };
            let y = height(at).ok_or_else(|| {
                format!(
                    "placement {id:?}: walk point {}'s leg crosses [{}, {}], outside the replay zone terrain (Q-2645)",
                    index + 1,
                    at[0],
                    at[1]
                )
            })?;
            steps.push(WalkStep {
                t: start.t + step as f64 * step_time,
                to: [at[0], y, at[1]],
                speed: speed as f32,
                stop: stop && last,
            });
        }
    }
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(raw: &[&[f64]]) -> std::result::Result<Vec<WalkPoint>, String> {
        points("mob", &raw.iter().map(|point| point.to_vec()).collect::<Vec<_>>())
    }

    /// Q-2645 (REF-020A): a `walk` is one to 512 points `[t, x, z]` of finite numbers whose `t` is above 0 and rises;
    /// each other form is refused with a message naming the placement, the point and the rule.
    #[test]
    fn ref_020a_q2645_walk_points_need_three_numbers_and_rising_times() {
        assert_eq!(
            walk(&[&[1.0, 5.0, 6.0], &[2.5, 7.0, 6.0]]).unwrap(),
            [
                WalkPoint {
                    t: 1.0,
                    at: [5.0, 6.0]
                },
                WalkPoint {
                    t: 2.5,
                    at: [7.0, 6.0]
                }
            ]
        );
        let many: Vec<Vec<f64>> = (1..=MAX_POINTS + 1).map(|t| vec![t as f64, 0.0, 0.0]).collect();
        assert!(points("mob", &many[..MAX_POINTS]).is_ok());
        for (raw, message) in [
            (&[][..], "walk needs at least one [t, x, z] point"),
            (
                &[&[1.0, 5.0][..]][..],
                "walk point 1 has 2 numbers; each point is [t, x, z]",
            ),
            (
                &[&[1.0, 5.0, 6.0][..], &[2.0, 5.0, 6.0, 0.0][..]][..],
                "walk point 2 has 4 numbers; each point is [t, x, z]",
            ),
            (&[&[0.0, 5.0, 6.0][..]][..], "walk point 1's t 0 is not above 0"),
            (
                &[&[2.0, 5.0, 6.0][..], &[2.0, 6.0, 6.0][..]][..],
                "walk point 2's t 2 is not above point 1's t 2",
            ),
            (
                &[&[2.0, 5.0, 6.0][..], &[3.0, 6.0, 6.0][..], &[1.5, 6.0, 7.0][..]][..],
                "walk point 3's t 1.5 is not above point 2's t 3",
            ),
            (
                &[&[1.0, f64::NAN, 6.0][..]][..],
                "walk point 1 is not three finite numbers",
            ),
        ] {
            assert_eq!(
                walk(raw).unwrap_err(),
                format!("placement \"mob\": {message} (Q-2645)")
            );
        }
        assert_eq!(
            points("mob", &many).unwrap_err(),
            "placement \"mob\": walk has 513 points, more than 512 (Q-2645)"
        );
    }

    /// Where a client draws the placement at time `t` from the steps it was sent, starting at `from`: each step moves
    /// it straight from where the last one ended to the step's end, from the step's time at the step's speed.
    fn drawn_at(from: [f32; 2], steps: &[WalkStep], t: f64) -> [f32; 2] {
        let mut at = from;
        for step in steps.iter().take_while(|step| step.t <= t) {
            let to = [step.to[0], step.to[2]];
            let distance = f64::from((to[0] - at[0]).hypot(to[1] - at[1]));
            let takes = distance / f64::from(step.speed);
            at = if t - step.t >= takes {
                to
            } else {
                lerp(at, to, (t - step.t) / takes)
            };
        }
        at
    }

    /// Q-2645 (REF-020A): drawn from the steps the replay sends, the walk puts the placement at each point at its `t`,
    /// on a straight line at an even speed between them, with steps of a step time that does not divide the legs: the
    /// first leg starts from its own position at t = 0, two points at one place are a stop that sends nothing, and
    /// after the last point it stands there.
    #[test]
    fn ref_020a_q2645_a_walk_reaches_each_point_at_its_time() {
        let points = walk(&[&[2.0, 4.0, 0.0], &[3.0, 4.0, 0.0], &[5.0, 4.0, 6.0]]).unwrap();
        let from = [0.0, 0.0];
        let steps = steps("mob", from, &points, 0.75, |_| Some(0.0)).unwrap();
        assert!(
            !steps.iter().any(|step| step.t > 2.0 && step.t < 3.0),
            "{steps:?}"
        );
        for (t, at) in [
            (0.0, [0.0, 0.0]),
            (1.0, [2.0, 0.0]),
            (1.6, [3.2, 0.0]),
            (2.0, [4.0, 0.0]),
            (2.5, [4.0, 0.0]),
            (3.0, [4.0, 0.0]),
            (4.0, [4.0, 3.0]),
            (4.6, [4.0, 4.8]),
            (5.0, [4.0, 6.0]),
            (9.0, [4.0, 6.0]),
        ] {
            let [x, z] = drawn_at(from, &steps, t);
            assert!(
                (x - at[0]).abs() < 1e-4 && (z - at[1]).abs() < 1e-4,
                "t = {t}: drawn at {:?}, not {at:?} ({steps:?})",
                [x, z]
            );
        }
    }

    /// Q-2645 (REF-020A): each moving leg is sent as steps of the server's step time from the leg's start, each to
    /// where the leg is at the step's end and at the leg's speed; the step that ends a leg followed by a stop, or the
    /// walk's last, stops. A stop sends nothing; every step stands on the ground the height function gives.
    #[test]
    fn ref_020a_q2645_a_walk_is_sent_as_steps_of_the_step_time() {
        let points = walk(&[&[2.0, 4.0, 0.0], &[3.0, 4.0, 0.0], &[4.5, 4.0, 6.0]]).unwrap();
        let steps = steps("mob", [0.0, 0.0], &points, 1.0, |[x, _]| Some(x / 2.0)).unwrap();
        let step = |t: f64, [x, z]: [f32; 2], speed: f32, stop: bool| WalkStep {
            t,
            to: [x, x / 2.0, z],
            speed,
            stop,
        };
        assert_eq!(
            steps,
            [
                step(0.0, [2.0, 0.0], 2.0, false),
                step(1.0, [4.0, 0.0], 2.0, true),
                step(3.0, [4.0, 4.0], 4.0, false),
                step(4.0, [4.0, 6.0], 4.0, true),
            ]
        );
        // A step that does not stop is drawn to its end when the next one is sent.
        for pair in steps.windows(2).filter(|pair| !pair[0].stop) {
            let [x, _, z] = pair[0].to;
            assert_eq!(drawn_at([0.0, 0.0], &steps, pair[1].t), [x, z]);
        }
        // A point off the terrain and a leg faster than a move are refused.
        let message = steps_error(&points, |[_, z]| (z < 5.0).then_some(0.0));
        assert_eq!(
            message,
            "placement \"mob\": walk point 3's leg crosses [4, 6], outside the replay zone terrain (Q-2645)"
        );
        let fast = walk(&[&[0.5, 80.0, 0.0]]).unwrap();
        assert_eq!(
            steps_error(&fast, |_| Some(0.0)),
            "placement \"mob\": walk point 1 is 160.0 m/s from the point before, above the 100 m/s a move takes \
             (Q-2645)"
        );
    }

    fn rows(raw: &[&[f64]]) -> std::result::Result<Vec<MoveRow>, String> {
        move_rows("mob", &raw.iter().map(|row| row.to_vec()).collect::<Vec<_>>())
    }

    /// Q-2681 (REF-020A): `moves` is one to 512 rows `[t, x, z, speed]` of finite numbers whose `t` starts from 0
    /// and rises and whose speed is from 0 to the 100 m/s a move takes; each other form is refused with a message
    /// naming the placement, the row and the rule.
    #[test]
    fn ref_020a_q2681_move_rows_need_four_numbers_rising_times_and_a_speed() {
        assert_eq!(
            rows(&[
                &[0.0, 5.0, 6.0, 0.0],
                &[0.4, 7.0, 6.0, 3.5],
                &[0.5, 7.5, 6.0, 100.0]
            ])
            .unwrap(),
            [
                MoveRow {
                    t: 0.0,
                    at: [5.0, 6.0],
                    speed: 0.0
                },
                MoveRow {
                    t: 0.4,
                    at: [7.0, 6.0],
                    speed: 3.5
                },
                MoveRow {
                    t: 0.5,
                    at: [7.5, 6.0],
                    speed: 100.0
                },
            ]
        );
        let many: Vec<Vec<f64>> = (0..=MAX_POINTS).map(|t| vec![t as f64, 0.0, 0.0, 1.0]).collect();
        assert!(move_rows("mob", &many[..MAX_POINTS]).is_ok());
        for (raw, message) in [
            (&[][..], "moves needs at least one [t, x, z, speed] row"),
            (
                &[&[1.0, 5.0, 6.0][..]][..],
                "moves row 1 has 3 numbers; each row is [t, x, z, speed]",
            ),
            (
                &[&[1.0, 5.0, 6.0, 1.0][..], &[2.0, 5.0, 6.0, 1.0, 0.0][..]][..],
                "moves row 2 has 5 numbers; each row is [t, x, z, speed]",
            ),
            (
                &[&[-0.5, 5.0, 6.0, 1.0][..]][..],
                "moves row 1's t -0.5 is below 0",
            ),
            (
                &[&[2.0, 5.0, 6.0, 1.0][..], &[2.0, 6.0, 6.0, 1.0][..]][..],
                "moves row 2's t 2 is not above row 1's t 2",
            ),
            (
                &[
                    &[2.0, 5.0, 6.0, 1.0][..],
                    &[3.0, 6.0, 6.0, 1.0][..],
                    &[1.5, 6.0, 7.0, 1.0][..],
                ][..],
                "moves row 3's t 1.5 is not above row 2's t 3",
            ),
            (
                &[&[1.0, 5.0, 6.0, -2.0][..]][..],
                "moves row 1's speed -2 is below 0",
            ),
            (
                &[&[1.0, 5.0, 6.0, 0.0][..], &[2.0, 5.0, 6.0, 100.5][..]][..],
                "moves row 2's speed 100.5 is above the 100 m/s a move takes",
            ),
            (
                &[&[1.0, 5.0, f64::INFINITY, 1.0][..]][..],
                "moves row 1 is not four finite numbers",
            ),
        ] {
            assert_eq!(
                rows(raw).unwrap_err(),
                format!("placement \"mob\": {message} (Q-2681)")
            );
        }
        assert_eq!(
            move_rows("mob", &many).unwrap_err(),
            "placement \"mob\": moves has 513 rows, more than 512 (Q-2681)"
        );
    }

    /// Q-2681 (REF-020A): each row of `moves` is sent as it was: one step at its own `t`, to its own point on the
    /// ground the height function gives, at its own speed, with no steps between rows and none added after the last;
    /// a speed of 0 is a stop and any other speed is not, even at the point before's place. A row off the terrain is
    /// refused.
    #[test]
    fn ref_020a_q2681_moves_are_sent_at_their_own_times_points_and_speeds() {
        let rows = rows(&[
            &[0.0, 5.0, 6.0, 0.0],
            &[0.35, 6.0, 6.0, 2.5],
            &[3.0, 9.0, 6.0, 6.0],
            &[3.1, 9.5, 6.0, 0.0],
            &[7.25, 9.5, 6.0, 1.0],
        ])
        .unwrap();
        let steps = move_steps("mob", &rows, |[x, _]| Some(x / 2.0)).unwrap();
        let step = |t: f64, [x, z]: [f32; 2], speed: f32, stop: bool| WalkStep {
            t,
            to: [x, x / 2.0, z],
            speed,
            stop,
        };
        assert_eq!(
            steps,
            [
                step(0.0, [5.0, 6.0], 0.0, true),
                step(0.35, [6.0, 6.0], 2.5, false),
                step(3.0, [9.0, 6.0], 6.0, false),
                step(3.1, [9.5, 6.0], 0.0, true),
                step(7.25, [9.5, 6.0], 1.0, false),
            ]
        );
        assert_eq!(
            move_steps("mob", &rows, |[x, _]| (x < 9.0).then_some(0.0))
                .unwrap_err()
                .to_string(),
            "placement \"mob\": moves row 3's point [9, 6] is outside the replay zone terrain (Q-2681)"
        );
    }

    fn steps_error(points: &[WalkPoint], height: impl Fn([f32; 2]) -> Option<f32>) -> String {
        steps("mob", [0.0, 0.0], points, 1.0, height)
            .unwrap_err()
            .to_string()
    }
}
