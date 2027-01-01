//! Q-2645 (REF-020A): a start's `clear_spawns`, circles `[x, z, radius]` in the start zone that the zone's own
//! monsters stay out of for the capture. A spawn row of kind `monster` whose area, widened by its roaming distance,
//! touches a circle creates nothing: the replay's server removes that row's NPCs before anyone enters
//! (`clear_zone_spawns_for_test`), so no client is ever shown them and they never respawn. NPCs, objects and
//! placements are not affected.

use cs_formats::zone_server::{Spawn, SpawnArea, SpawnMove};

/// Q-2645: the most circles a start may give.
pub(super) const MAX_CIRCLES: usize = 8;

/// Q-2645: the largest radius, in metres, a circle may have.
pub(super) const MAX_RADIUS: f64 = 200.0;

/// One `clear_spawns` circle: its centre [x, z] and radius in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ClearCircle {
    pub at: [f32; 2],
    pub radius: f32,
}

/// Q-2645: the start's `clear_spawns` as it gives them: at most [`MAX_CIRCLES`], each `[x, z, radius]` of finite
/// numbers with a radius above 0 and at most [`MAX_RADIUS`].
pub(super) fn circles(raw: &[Vec<f64>]) -> Result<Vec<ClearCircle>, String> {
    let refusal = |problem: String| format!("session.start.clear_spawns {problem} (Q-2645)");
    if raw.len() > MAX_CIRCLES {
        return Err(refusal(format!(
            "has {} circles, more than {MAX_CIRCLES}",
            raw.len()
        )));
    }
    raw.iter()
        .enumerate()
        .map(|(index, circle)| {
            let number = index + 1;
            let &[x, z, radius] = circle.as_slice() else {
                return Err(refusal(format!(
                    "entry {number} has {} numbers; each is [x, z, radius]",
                    circle.len()
                )));
            };
            if ![x, z, radius].iter().all(|value| value.is_finite()) {
                return Err(refusal(format!("entry {number} is not three finite numbers")));
            }
            if radius <= 0.0 || radius > MAX_RADIUS {
                return Err(refusal(format!(
                    "entry {number}'s radius {radius} is not above 0 and at most {MAX_RADIUS} m"
                )));
            }
            Ok(ClearCircle {
                at: [x as f32, z as f32],
                radius: radius as f32,
            })
        })
        .collect()
}

/// The horizontal distance from `point` to a spawn row's area: its fixed point, its rectangle or its circle, or the
/// zone's start point `start` for a row with neither (where the server places such a row's NPCs).
fn area_distance(spawn: &Spawn, start: [f32; 2], [px, pz]: [f32; 2]) -> f32 {
    let from = |[x, z]: [f32; 2]| (px - x).hypot(pz - z);
    if let Some([x, _, z]) = spawn.position {
        return from([x, z]);
    }
    match spawn.area {
        Some(SpawnArea::Rect {
            rect: [x1, z1, x2, z2],
        }) => from([px.clamp(x1.min(x2), x1.max(x2)), pz.clamp(z1.min(z2), z1.max(z2))]),
        Some(SpawnArea::Circle {
            circle: [x, z, radius],
        }) => (from([x, z]) - radius).max(0.0),
        None => from(start),
    }
}

/// How far a spawn row's NPCs go from their area: nothing for a `stand` row, `wander` (the profile's
/// `wander.max_from_home`) for a wandering one, and for a path the farthest of its waypoints from the area.
fn roaming(spawn: &Spawn, start: [f32; 2], wander: f32) -> f32 {
    match spawn.movement {
        SpawnMove::Stand => 0.0,
        SpawnMove::Wander => wander,
        SpawnMove::PathLoop | SpawnMove::PathOnce => spawn
            .path
            .iter()
            .map(|&point| area_distance(spawn, start, point))
            .fold(0.0, f32::max),
    }
}

/// Q-2645: whether the spawn row's area, widened by its roaming distance, touches `circle`.
fn touches(spawn: &Spawn, start: [f32; 2], wander: f32, circle: ClearCircle) -> bool {
    area_distance(spawn, start, circle.at) <= roaming(spawn, start, wander) + circle.radius
}

/// Q-2645: the indexes of the rows of `spawns` (a zone server file's spawn list, whose start point is `start`) that
/// `circles` clear: each of kind monster (`is_monster` of its template) whose area, widened by its roaming distance
/// (`wander` for a wandering row), touches a circle.
pub(super) fn cleared_rows(
    spawns: &[Spawn],
    start: [f32; 2],
    wander: f32,
    is_monster: impl Fn(u32) -> bool,
    circles: &[ClearCircle],
) -> Vec<usize> {
    spawns
        .iter()
        .enumerate()
        .filter(|(_, spawn)| is_monster(spawn.template))
        .filter(|(_, spawn)| {
            circles
                .iter()
                .any(|&circle| touches(spawn, start, wander, circle))
        })
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use cs_formats::zone_server::ZoneServer;

    use super::*;

    /// Q-2645 (REF-020A): `clear_spawns` takes at most 8 circles `[x, z, radius]` of finite numbers with a radius above
    /// 0 and up to 200 m; each other form is refused naming the entry and the rule.
    #[test]
    fn ref_020a_q2645_clear_spawns_are_at_most_8_circles_up_to_200_m() {
        let circle = |x: f64, z: f64, radius: f64| vec![x, z, radius];
        assert_eq!(
            circles(&[circle(1.0, 2.0, 200.0)]).unwrap(),
            [ClearCircle {
                at: [1.0, 2.0],
                radius: 200.0
            }]
        );
        let eight: Vec<_> = (0..MAX_CIRCLES).map(|_| circle(0.0, 0.0, 1.0)).collect();
        assert!(circles(&eight).is_ok());
        for (raw, message) in [
            (vec![circle(0.0, 0.0, 1.0); 9], "has 9 circles, more than 8"),
            (
                vec![vec![0.0, 0.0]],
                "entry 1 has 2 numbers; each is [x, z, radius]",
            ),
            (
                vec![circle(0.0, 0.0, 1.0), circle(0.0, 0.0, 200.5)],
                "entry 2's radius 200.5 is not above 0 and at most 200 m",
            ),
            (
                vec![circle(0.0, 0.0, 0.0)],
                "entry 1's radius 0 is not above 0 and at most 200 m",
            ),
            (
                vec![circle(f64::INFINITY, 0.0, 1.0)],
                "entry 1 is not three finite numbers",
            ),
        ] {
            assert_eq!(
                circles(&raw).unwrap_err(),
                format!("session.start.clear_spawns {message} (Q-2645)")
            );
        }
    }

    /// Q-2645 (REF-020A): a monster row is cleared when its fixed point, rectangle or circle, widened by its roaming
    /// distance (the wander distance for a wandering row, its farthest waypoint for a path, nothing for a standing
    /// one), touches a circle; a row farther off and a row of another kind are kept.
    #[test]
    fn ref_020a_q2645_a_monster_spawn_whose_reach_touches_a_circle_is_cleared() {
        let zone = ZoneServer::from_slice(
            br#"format = 1
[start]
position = [0.0, 0.0, 0.0]
heading = 0.0

[[spawn]]
template = 2
position = [10.0, 0.0, 0.0]

[[spawn]]
template = 2
position = [16.0, 0.0, 0.0]

[[spawn]]
template = 2
position = [16.0, 0.0, 0.0]
move = "wander"

[[spawn]]
template = 2
area = { rect = [11.0, -5.0, 20.0, 5.0] }

[[spawn]]
template = 2
area = { circle = [20.0, 0.0, 9.0] }

[[spawn]]
template = 2
position = [40.0, 0.0, 0.0]
move = "path_loop"
path = [[40.0, 0.0], [11.0, 0.0]]

[[spawn]]
template = 1
position = [10.0, 0.0, 0.0]

[[spawn]]
template = 2
position = [30.0, 0.0, 0.0]
move = "wander"
"#,
        )
        .unwrap();
        let circle = [ClearCircle {
            at: [0.0, 0.0],
            radius: 12.0,
        }];
        let rows = cleared_rows(&zone.spawns, [0.0, 0.0], 5.0, |template| template == 2, &circle);
        assert_eq!(rows, [0, 2, 3, 4, 5]);
        // No circle clears nothing.
        assert!(cleared_rows(&zone.spawns, [0.0, 0.0], 5.0, |_| true, &[]).is_empty());
    }
}
