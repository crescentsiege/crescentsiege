#![allow(clippy::unwrap_used)]

use std::f64::consts::FRAC_PI_6;

use cs_profile::{MemorySource, Profile, engine};
use cs_world::collision::{
    ArrivalSettings, CellKind, CollisionSettings, DrawnObject, DrawnTriangle, Face, FaceTest, Grid,
    GroundHeight, GroundPick, HIT_EPSILON, MainCell, MovementObject, MovementObjects, Ray, SightSource,
    SubCell, Surfaces, ZoneCollision, object_pick, segment_hit,
};
use glam::{Vec2, Vec3};

fn settings() -> CollisionSettings {
    let profile = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    CollisionSettings::from_profile(&profile).unwrap()
}

fn loaded_settings(collision: &str, arrival: &str) -> Profile {
    let source = MemorySource::new()
        .with("profile/profile.toml", "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['collision', 'arrival']\n")
        .with("profile/collision.toml", collision)
        .with("profile/arrival.toml", arrival);
    Profile::load(
        &source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
    .unwrap()
}

fn zone(grid: Grid) -> ZoneCollision {
    let lists = usize::from(grid.sub_cells_per_cell).pow(2);
    ZoneCollision {
        grid,
        ray_top: 16.0,
        cells: vec![
            MainCell {
                kind: CellKind::Normal,
                face_lists: vec![Vec::new(); lists],
                arrival_face_lists: Vec::new(),
            };
            usize::from(grid.cells_x) * usize::from(grid.cells_z)
        ],
        faces: Vec::new(),
        arrival_faces: None,
    }
}

fn single_cell() -> ZoneCollision {
    zone(Grid {
        origin: Vec2::splat(-4.0),
        sub_cell_size: 16.0,
        sub_cells_per_cell: 1,
        cells_x: 1,
        cells_z: 1,
    })
}

fn set_faces(zone: &mut ZoneCollision, faces: Vec<Face>) {
    let cell = zone.cells.first_mut().unwrap();
    *cell.face_lists.first_mut().unwrap() = (0..faces.len() as u32).collect();
    zone.faces = faces;
}

fn set_arrival_faces(zone: &mut ZoneCollision, faces: Vec<Face>) {
    zone.cells.first_mut().unwrap().arrival_face_lists = vec![(0..faces.len() as u32).collect()];
    zone.arrival_faces = Some(faces);
}

fn floor(y: f32, slope: f32) -> Face {
    Face {
        vertices: [
            Vec3::new(-2.0, y - 2.0 * slope, -2.0),
            Vec3::new(-2.0, y - 2.0 * slope, 6.0),
            Vec3::new(6.0, y + 6.0 * slope, -2.0),
        ],
        flags: 0,
    }
}

fn wall(point: Vec3, normal: Vec3, flags: u8) -> Face {
    let up = 4.0 * Vec3::Y;
    let side = 4.0 * normal.cross(Vec3::Y);
    Face {
        vertices: [
            point - up - side,
            point + 2.0 * up - side,
            point - up + 2.0 * side,
        ],
        flags,
    }
}

fn assert_point(got: Vec3, expected: Vec3) {
    assert!(got.abs_diff_eq(expected, 1e-5), "expected {expected}, got {got}");
}

#[test]
fn profile_defaults_and_overrides() {
    assert_eq!(
        settings(),
        CollisionSettings {
            max_cells: 128,
            step_up: Some(1.0),
            probe_height: 0.5,
            move_min_search: 4.0,
            move_margin: 0.3,
            camera_gap: 2.0,
            pick_length: 50.0,
            pick_steep: 0.643,
            arrival: ArrivalSettings {
                check: true,
                directions: 12,
                angle_step: FRAC_PI_6,
                lift: 0.5,
                back: 1.0,
                push: 1.0,
                first_length: 1.2,
                length: 1.5,
            },
        }
    );
    let profile = loaded_settings(
        "step_up = 'none'\nmax_cells = 64\n",
        "angle_step = -0.5\ncheck = false\n",
    );
    let loaded = CollisionSettings::from_profile(&profile).unwrap();
    assert_eq!(loaded.step_up, None);
    assert_eq!(loaded.max_cells, 64);
    assert_eq!(loaded.arrival.angle_step, -0.5);
    assert!(!loaded.arrival.check);
    let profile = loaded_settings("step_up = '2.5'\n", "");
    assert_eq!(
        CollisionSettings::from_profile(&profile).unwrap().step_up,
        Some(2.5)
    );
    let profile = loaded_settings("step_up = '-2.5'\n", "");
    assert_eq!(
        CollisionSettings::from_profile(&profile).unwrap_err().key,
        "collision.step_up"
    );
}

#[test]
fn t_zon_03_ray_and_segment_thresholds() {
    let triangle = [Vec3::ZERO, 2.0 * Vec3::Z, 2.0 * Vec3::X];
    let above = Ray {
        origin: Vec3::new(0.5, 1.0, 0.5),
        direction: Vec3::NEG_Y,
    };
    let below = Ray {
        origin: Vec3::new(0.5, -1.0, 0.5),
        direction: Vec3::Y,
    };
    for (ray, front, reversed) in [(above, true, false), (below, false, true)] {
        assert_eq!(ray.hit(triangle, FaceTest::Front, 0.0).is_some(), front);
        assert_eq!(ray.hit(triangle, FaceTest::Reversed, 0.0).is_some(), reversed);
        let hit = ray.hit(triangle, FaceTest::TwoSided, 0.0).unwrap();
        assert_eq!(hit.t, 1.0);
        assert_point(hit.normal, Vec3::Y);
        assert_point(hit.point, Vec3::new(0.5, 0.0, 0.5));
    }
    assert_point(
        below.hit(triangle, FaceTest::Reversed, 0.0).unwrap().normal,
        Vec3::NEG_Y,
    );
    for point in [
        Vec3::ZERO,
        2.0 * Vec3::Z,
        2.0 * Vec3::X,
        Vec3::X + Vec3::Z,
        Vec3::X,
        Vec3::Z,
    ] {
        let ray = Ray {
            origin: point + Vec3::Y,
            direction: Vec3::NEG_Y,
        };
        assert_point(ray.hit(triangle, FaceTest::Front, 0.0).unwrap().point, point);
    }
    let outside = Ray {
        origin: Vec3::new(1.001, 1.0, 1.0),
        ..above
    };
    assert!(outside.hit(triangle, FaceTest::Front, 0.0).is_none());
    let parallel = Ray {
        direction: Vec3::X,
        ..above
    };
    assert!(parallel.hit(triangle, FaceTest::TwoSided, 0.0).is_none());

    let cutoff = HIT_EPSILON as f32;
    for (width, accepted) in [
        (cutoff.next_down(), false),
        (cutoff, true),
        (cutoff.next_up(), true),
    ] {
        let tiny = [Vec3::ZERO, Vec3::Z, width * Vec3::X];
        let top = Ray {
            origin: Vec3::Y,
            direction: Vec3::NEG_Y,
        };
        let bottom = Ray {
            origin: Vec3::NEG_Y,
            direction: Vec3::Y,
        };
        assert_eq!(top.hit(tiny, FaceTest::Front, 0.0).is_some(), accepted);
        assert_eq!(top.hit(tiny, FaceTest::TwoSided, 0.0).is_some(), accepted);
        assert_eq!(bottom.hit(tiny, FaceTest::Reversed, 0.0).is_some(), accepted);
        assert_eq!(bottom.hit(tiny, FaceTest::TwoSided, 0.0).is_some(), accepted);
    }
    let near = Ray {
        origin: cutoff * Vec3::Y,
        direction: Vec3::NEG_Y,
    };
    assert!(near.hit(triangle, FaceTest::Front, HIT_EPSILON).is_some());
    assert!(
        near.hit(triangle, FaceTest::Front, HIT_EPSILON.next_up())
            .is_none()
    );
    let on_face = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::NEG_Y,
    };
    assert!(on_face.hit(triangle, FaceTest::Front, 0.0).is_some());
    assert!(on_face.hit(triangle, FaceTest::Front, HIT_EPSILON).is_none());

    let face = wall(Vec3::X, Vec3::NEG_X, 0).vertices;
    for (end_x, t_min, expected) in [
        (0.0, 0.0, false),
        (0.9, 0.0, false),
        (1.0, 0.0, false),
        (1.1, 0.0, true),
        (1.0, HIT_EPSILON, true),
        (1.0 - cutoff * 0.5, HIT_EPSILON, true),
        (1.0 - cutoff * 2.0, HIT_EPSILON, false),
        (0.75, 0.25, false), // t - L equals t_min.
    ] {
        assert_eq!(
            segment_hit(Vec3::ZERO, end_x * Vec3::X, face, FaceTest::Front, t_min).is_some(),
            expected
        );
    }
}

#[test]
fn t_zon_03_twenty_hand_computed_walks() {
    let long = zone(Grid {
        origin: Vec2::ZERO,
        sub_cell_size: 1.0,
        sub_cells_per_cell: 1,
        cells_x: 130,
        cells_z: 1,
    });
    let mut zone = zone(Grid {
        origin: Vec2::new(10.0, -4.0),
        sub_cell_size: 1.0,
        sub_cells_per_cell: 2,
        cells_x: 2,
        cells_z: 2,
    });
    let world = |(x, z)| Vec3::new(10.0 + x, 0.0, -4.0 + z);
    let default_cap = settings().max_cells;
    type Case = ((f32, f32), (f32, f32), usize, &'static [(u32, u32)]);
    let cases: [Case; 20] = [
        (
            (0.25, 0.25),
            (3.75, 0.25),
            default_cap,
            &[(0, 0), (1, 0), (2, 0), (3, 0)],
        ),
        (
            (3.75, 0.25),
            (0.25, 0.25),
            default_cap,
            &[(3, 0), (2, 0), (1, 0), (0, 0)],
        ),
        (
            (0.25, 0.25),
            (0.25, 3.75),
            default_cap,
            &[(0, 0), (0, 1), (0, 2), (0, 3)],
        ),
        (
            (0.25, 3.75),
            (0.25, 0.25),
            default_cap,
            &[(0, 3), (0, 2), (0, 1), (0, 0)],
        ),
        (
            (0.5, 0.5),
            (3.5, 3.5),
            default_cap,
            &[
                (0, 0),
                (1, 0),
                (0, 1),
                (1, 1),
                (2, 1),
                (1, 2),
                (2, 2),
                (3, 2),
                (2, 3),
                (3, 3),
            ],
        ),
        (
            (3.5, 3.5),
            (0.5, 0.5),
            default_cap,
            &[
                (3, 3),
                (2, 2),
                (3, 2),
                (2, 3),
                (1, 1),
                (2, 1),
                (1, 2),
                (0, 0),
                (1, 0),
                (0, 1),
            ],
        ),
        (
            (0.5, 3.5),
            (3.5, 0.5),
            default_cap,
            &[
                (0, 3),
                (0, 2),
                (1, 2),
                (1, 3),
                (1, 1),
                (2, 1),
                (2, 2),
                (2, 0),
                (3, 0),
                (3, 1),
            ],
        ),
        (
            (3.5, 0.5),
            (0.5, 3.5),
            default_cap,
            &[
                (3, 0),
                (2, 0),
                (2, 1),
                (3, 1),
                (1, 1),
                (1, 2),
                (2, 2),
                (0, 2),
                (0, 3),
                (1, 3),
            ],
        ),
        (
            (1.0, 1.0),
            (0.25, 0.25),
            default_cap,
            &[(0, 0), (1, 0), (0, 1), (1, 1)],
        ),
        ((1.0, 1.0), (1.75, 1.75), default_cap, &[(1, 1)]),
        (
            (0.25, 0.25),
            (1.0, 1.0),
            default_cap,
            &[(0, 0), (1, 0), (0, 1), (1, 1)],
        ),
        (
            (0.25, 2.0),
            (3.75, 2.0),
            default_cap,
            &[(0, 2), (1, 2), (2, 2), (3, 2)],
        ),
        (
            (2.0, 3.75),
            (2.0, 0.25),
            default_cap,
            &[(2, 3), (2, 2), (2, 1), (2, 0)],
        ),
        ((2.0, 2.0), (2.0, 2.0), default_cap, &[(2, 2)]),
        ((4.0, 2.0), (4.0, 2.0), default_cap, &[]),
        (
            (-2.0, 0.5),
            (6.0, 0.5),
            default_cap,
            &[(0, 0), (1, 0), (2, 0), (3, 0)],
        ),
        ((-1.0, 1.0), (1.0, -1.0), default_cap, &[(0, 0)]),
        ((-2.0, -1.0), (6.0, -0.25), default_cap, &[]),
        ((0.5, 0.5), (3.5, 3.5), 3, &[(0, 0), (1, 0), (0, 1)]),
        ((4.0, 0.25), (4.0, 3.75), default_cap, &[]),
    ];
    for (number, (a, b, cap, expected)) in cases.into_iter().enumerate() {
        let actual: Vec<_> = zone
            .walk_sub_cells(world(a), world(b), false, cap)
            .into_iter()
            .map(|cell| (cell.i, cell.j))
            .collect();
        assert_eq!(actual, expected, "segment {}: {a:?} to {b:?}", number + 1);
    }
    let origin = world((2.0, 2.0));
    assert_eq!(
        zone.walk_sub_cells(origin, origin + Vec3::Y, false, default_cap),
        [SubCell { i: 2, j: 2 }]
    );
    zone.cells.get_mut(0).unwrap().kind = CellKind::Absent;
    zone.cells.get_mut(1).unwrap().kind = CellKind::NoCamera;
    let (start, end) = (world((0.5, 0.5)), world((3.5, 3.5)));
    assert_eq!(
        zone.walk_sub_cells(start, end, false, 1),
        [SubCell { i: 2, j: 1 }]
    );
    assert_eq!(zone.walk_sub_cells(start, end, true, 1), [SubCell { i: 1, j: 2 }]);
    assert!(zone.walk_sub_cells(start, end, false, 0).is_empty());
    assert!(zone.walk_sub_cells(start, start, false, default_cap).is_empty());

    assert_eq!(
        long.walk_sub_cells(Vec3::ZERO, 130.0 * Vec3::X, false, default_cap),
        (0..128).map(|i| SubCell { i, j: 0 }).collect::<Vec<_>>()
    );
}

#[test]
fn t_zon_04_surfaces_and_ground_height() {
    let mut zone = single_cell();
    let mut ceiling = floor(7.0, 0.0);
    ceiling.vertices.swap(1, 2);
    set_faces(
        &mut zone,
        vec![floor(1.0, 0.0), floor(5.0, 0.0), ceiling, floor(17.0, 0.0)],
    );
    let mut settings = settings();
    let xz = Vec2::ZERO;
    for (reference, step_up, nearest) in [
        (3.75, Some(1.0), Some(1.0)),
        (3.75, None, Some(5.0)),
        (4.0, Some(1.0), Some(5.0)),
        (3.0, None, Some(5.0)),
        (-0.25, Some(1.0), None),
    ] {
        assert_eq!(
            zone.surfaces(xz, reference, step_up),
            Surfaces {
                highest: Some(5.0),
                nearest
            }
        );
    }
    assert_eq!(
        zone.ground_height(xz, 3.75, &settings, |_| Some(2.0)),
        Some(GroundHeight {
            height: 2.0,
            on_object: false
        })
    );
    assert_eq!(
        zone.ground_height(xz, 3.75, &settings, |_| Some(1.0)),
        Some(GroundHeight {
            height: 1.0,
            on_object: false
        })
    );
    settings.step_up = None;
    assert_eq!(
        zone.ground_height(xz, 3.75, &settings, |_| Some(2.0)),
        Some(GroundHeight {
            height: 5.0,
            on_object: true
        })
    );
    assert_eq!(
        zone.ground_height(xz, 3.75, &settings, |_| None),
        Some(GroundHeight {
            height: 5.0,
            on_object: true
        })
    );
    assert_eq!(
        zone.ground_height(Vec2::splat(-8.0), 3.75, &settings, |_| None),
        None
    );
}

#[test]
fn t_zon_05_probe_camera_and_line_of_sight() {
    let mut zone = single_cell();
    let mut settings = settings();
    set_faces(&mut zone, vec![wall(Vec3::X, Vec3::NEG_X, Face::WALL)]);
    let probe = zone.movement_probe(Vec3::ZERO, Vec3::X, 0.75, &settings, None);
    assert!(probe.blocked);
    let hit = probe.hit.unwrap();
    assert_eq!(hit.t, 1.0);
    assert_point(hit.normal, Vec3::NEG_X);
    assert!(
        !zone
            .movement_probe(Vec3::ZERO, Vec3::X, 0.5, &settings, None)
            .blocked
    );
    settings.move_margin = 0.25;
    assert!(
        !zone
            .movement_probe(Vec3::ZERO, Vec3::X, 0.75, &settings, None)
            .blocked
    );
    assert!(
        zone.movement_probe(Vec3::ZERO, Vec3::Z, 2.0, &settings, None)
            .hit
            .is_none()
    );
    settings.move_min_search = 1.0;
    assert!(
        zone.movement_probe(Vec3::ZERO, Vec3::X, 1.0, &settings, None)
            .hit
            .is_none()
    );

    let look = Vec3::Y * 0.5;
    let close = look + 2.0 * Vec3::X;
    let far = look + 3.0 * Vec3::X;
    assert_point(zone.camera_eye(look, close, 0.5, &settings, |_| None), close);
    assert_point(
        zone.camera_eye(look, far, 0.5, &settings, |_| None),
        look + Vec3::X,
    );
    let raised = zone.camera_eye(look, far, 0.5, &settings, |xz| {
        assert_eq!(xz, Vec2::new(3.0, 0.0));
        Some(2.0)
    });
    assert_point(raised, Vec3::new(1.0, 0.5 + 2.0 / 3.0, 0.0));
    zone.cells.first_mut().unwrap().kind = CellKind::NoCamera;
    assert_point(zone.camera_eye(look, far, 0.5, &settings, |_| None), far);
    assert!(zone.line_of_sight_blocked(look, far, &settings));
    // Q-2646: a front test, so the wall's back lets the line through.
    assert!(!zone.line_of_sight_blocked(far, look, &settings));
    assert!(!zone.line_of_sight_blocked(look, look + Vec3::X, &settings));
    assert!(!zone.line_of_sight_blocked(look, look, &settings));
}

/// ZON-049 (Q-2646): a wall's front blocks the line of sight, `no_camera` cells included, and names its face; with no
/// face on the segment, a part-collision object counts only when the line starts within its world bounding radius
/// (ZON-045's fallback with c = a), the nearest hit of all such objects whatever their order; a face beyond the
/// segment's end does not keep the objects from being tested, and objects left out never block.
#[test]
fn t_zon_05_q2646_line_of_sight_faces_then_part_collision_beside_the_caster() {
    let mut zone = single_cell();
    let settings = settings();
    let a = Vec3::Y * 0.5;
    let b = a + 3.0 * Vec3::X;
    set_faces(&mut zone, vec![wall(Vec3::X, Vec3::NEG_X, Face::WALL)]);
    zone.cells.first_mut().unwrap().kind = CellKind::NoCamera;
    let (hit, source) = zone.line_of_sight(a, b, &settings, &[]).unwrap();
    assert_eq!(hit.t, 1.0);
    assert_eq!(
        source,
        SightSource::ZoneFace {
            index: 0,
            flags: Face::WALL
        }
    );
    assert!(
        zone.line_of_sight(b, a, &settings, &[]).is_none(),
        "the wall's back"
    );

    // Part collision: a triangle 2 m along the line, of an object centred 0.5 m from a (radius 1) or 5 m away.
    set_faces(&mut zone, Vec::new());
    let post = [wall(2.0 * Vec3::X, Vec3::NEG_X, 0).vertices];
    let object = |x: f32| MovementObject {
        position: Vec3::new(x, 0.5, 0.0),
        world_radius: 1.0,
        triangles: &post,
    };
    let (hit, source) = zone.line_of_sight(a, b, &settings, &[object(0.5)]).unwrap();
    assert_eq!(hit.t, 2.0);
    assert_eq!(
        source,
        SightSource::Object {
            object: 0,
            triangle: 0
        }
    );
    assert!(
        zone.line_of_sight(a, b, &settings, &[object(5.0)]).is_none(),
        "the caster outside the object's radius"
    );
    assert!(
        zone.line_of_sight(a, b, &settings, &[]).is_none(),
        "objects left out"
    );

    // The nearest hit of all the objects within reach, whatever their order.
    let near = [wall(1.2 * Vec3::X, Vec3::NEG_X, 0).vertices];
    let far = [wall(1.8 * Vec3::X, Vec3::NEG_X, 0).vertices];
    let objects = [
        MovementObject {
            position: a,
            world_radius: 2.0,
            triangles: &far,
        },
        MovementObject {
            position: a,
            world_radius: 2.0,
            triangles: &near,
        },
    ];
    let (hit, source) = zone.line_of_sight(a, b, &settings, &objects).unwrap();
    assert!((hit.t - 1.2).abs() < 1e-6, "{}", hit.t);
    assert_eq!(
        source,
        SightSource::Object {
            object: 1,
            triangle: 0
        }
    );

    // A face beyond the segment's end is no hit, so the objects are still tested.
    set_faces(&mut zone, vec![wall(2.5 * Vec3::X, Vec3::NEG_X, Face::WALL)]);
    let short = a + 2.2 * Vec3::X;
    let (hit, source) = zone.line_of_sight(a, short, &settings, &[object(0.5)]).unwrap();
    assert_eq!(hit.t, 2.0);
    assert!(
        matches!(source, SightSource::Object { object: 0, .. }),
        "{source:?}"
    );
    assert!(zone.line_of_sight(a, short, &settings, &[]).is_none());
}

#[test]
fn t_zon_05_movement_object_fallback_uses_camera_order() {
    let mut zone = single_cell();
    let settings = settings();
    let nearest = [wall(Vec3::X, Vec3::NEG_X, 0).vertices];
    let first = [
        wall(3.0 * Vec3::X, Vec3::NEG_X, 0).vertices,
        wall(2.0 * Vec3::X, Vec3::NEG_X, 0).vertices,
    ];
    let back = [wall(Vec3::X, Vec3::X, 0).vertices];
    let objects = [
        MovementObject {
            position: Vec3::ZERO,
            world_radius: 1.0,
            triangles: &nearest,
        },
        MovementObject {
            position: 3.0 * Vec3::Z,
            world_radius: 3.0,
            triangles: &first,
        },
        MovementObject {
            position: 4.0 * Vec3::Z,
            world_radius: 4.0,
            triangles: &back,
        },
        MovementObject {
            position: 5.0 * Vec3::Z,
            world_radius: 4.0,
            triangles: &nearest,
        },
    ];
    let objects = Some(MovementObjects {
        camera: 5.0 * Vec3::Z,
        objects: &objects,
    });
    let probe = zone.movement_probe(Vec3::ZERO, Vec3::X, 1.0, &settings, objects);
    assert_eq!(probe.hit.unwrap().t, 2.0);
    assert!(!probe.blocked);
    set_faces(&mut zone, vec![wall(3.5 * Vec3::X, Vec3::NEG_X, 0)]);
    zone.cells.first_mut().unwrap().kind = CellKind::NoCamera;
    assert_eq!(
        zone.movement_probe(Vec3::ZERO, Vec3::X, 1.0, &settings, objects)
            .hit
            .unwrap()
            .t,
        3.5
    );
}

#[test]
fn t_zon_06_ground_pick() {
    let mut zone = single_cell();
    let mut settings = settings();
    let top = Ray {
        origin: 2.0 * Vec3::Y,
        direction: Vec3::NEG_Y,
    };
    let bottom = Ray {
        origin: -2.0 * Vec3::Y,
        direction: Vec3::Y,
    };
    // Every face gets a front test, so the back of either face is never picked. A straight-down ray has no
    // horizontal direction, so it picks the steep face only once `pick_steep` admits it.
    for (slope, pick_steep, top_hit) in [(0.5, 0.643, true), (2.0, 0.643, false), (2.0, 0.9, true)] {
        settings.pick_steep = pick_steep;
        set_faces(&mut zone, vec![floor(0.0, slope)]);
        for (ray, expect_hit) in [(top, top_hit), (bottom, false)] {
            let result = zone.ground_pick(ray, &settings, || None);
            assert_eq!(result.is_some(), expect_hit, "slope {slope}, {ray:?}");
            if let Some(GroundPick::Zone(hit)) = result {
                assert_point(hit.point, Vec3::ZERO);
            }
        }
    }
    settings.pick_steep = 0.643;
    set_faces(&mut zone, vec![floor(0.0, 0.5)]);
    assert_eq!(
        zone.ground_pick(top, &settings, || Some(Vec3::Y)),
        Some(GroundPick::Terrain(Vec3::Y))
    );
    assert!(matches!(
        zone.ground_pick(top, &settings, || Some(Vec3::NEG_Y)),
        Some(GroundPick::Zone(_))
    ));
    assert_eq!(
        zone.ground_pick(bottom, &settings, || Some(Vec3::Y)),
        Some(GroundPick::Terrain(Vec3::Y))
    );
    settings.pick_length = 2.0;
    assert!(zone.ground_pick(top, &settings, || None).is_some());
    settings.pick_length = 1.5;
    assert!(zone.ground_pick(top, &settings, || None).is_none());
}

#[test]
fn t_zon_06_object_pick() {
    let ray = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::X,
    };
    let triangle = |x: f32, normal, two_sided| DrawnTriangle {
        vertices: wall(x * Vec3::X, normal, 0).vertices,
        two_sided,
    };
    let near = [triangle(1.0, Vec3::NEG_X, false)];
    let event = [triangle(0.5, Vec3::X, false), triangle(2.0, Vec3::X, true)];
    let clipped = [
        triangle(-1.0, Vec3::NEG_X, false),
        triangle(0.0, Vec3::NEG_X, false),
    ];
    let tied = [triangle(1.0, Vec3::NEG_X, false)];
    let objects = [
        DrawnObject {
            position: 2.0 * Vec3::X,
            event_id: 17,
            triangles: &event,
        },
        DrawnObject {
            position: Vec3::ZERO,
            event_id: 19,
            triangles: &clipped,
        },
        DrawnObject {
            position: 4.0 * Vec3::X,
            event_id: 0,
            triangles: &tied,
        },
        DrawnObject {
            position: 3.0 * Vec3::X,
            event_id: 0,
            triangles: &near,
        },
    ];
    let hit = object_pick(ray, Vec3::NEG_X, &objects, false).unwrap();
    assert_eq!((hit.object_index, hit.hit.t), (3, 1.0));
    let hit = object_pick(ray, Vec3::NEG_X, &objects, true).unwrap();
    assert_eq!((hit.object_index, hit.hit.t), (0, 2.0));
    assert!(object_pick(ray, Vec3::NEG_X, objects.get(1..2).unwrap(), true).is_none());
}

#[test]
fn t_zon_07_arrival_walls_ordinary_corner_and_open() {
    let mut settings = settings();
    let position = 0.25 * Vec3::Y;
    let terrain = |_| Some(2.0);
    let mut extra = single_cell();
    set_arrival_faces(&mut extra, vec![wall(0.8 * Vec3::X, Vec3::X, 0)]);
    let mut ordinary = single_cell();
    set_faces(&mut ordinary, vec![wall(-0.25 * Vec3::X, Vec3::X, Face::ARRIVAL)]);
    let mut corner = single_cell();
    set_arrival_faces(
        &mut corner,
        vec![
            wall(0.5 * Vec3::X, Vec3::X, Face::WALL),
            wall(-0.5 * Vec3::Z, Vec3::NEG_Z, Face::WALL),
        ],
    );
    let mut open = single_cell();
    set_faces(&mut open, vec![wall(-0.25 * Vec3::X, Vec3::X, Face::WALL)]);
    for (angle, corner_push) in [(FRAC_PI_6, Vec3::NEG_X), (-FRAC_PI_6, Vec3::Z)] {
        settings.arrival.angle_step = angle;
        assert_point(
            extra.check_arrival(position, Vec3::X, &settings, terrain),
            2.0 * Vec3::Y - Vec3::X,
        );
        assert_point(
            ordinary.check_arrival(position, Vec3::X, &settings, terrain),
            2.0 * Vec3::Y - Vec3::X,
        );
        assert_point(
            corner.check_arrival(position, Vec3::Z, &settings, terrain),
            2.0 * Vec3::Y + corner_push,
        );
        assert_point(
            open.check_arrival(position, Vec3::X, &settings, terrain),
            position,
        );
    }
    assert_point(
        extra.check_arrival(position, Vec3::X, &settings, |_| None),
        position - Vec3::X,
    );
    set_faces(&mut extra, vec![floor(1.0, 0.0)]);
    assert_point(
        extra.check_arrival(position, Vec3::X, &settings, |_| Some(0.0)),
        Vec3::Y - Vec3::X,
    );
    settings.arrival.check = false;
    assert_point(
        extra.check_arrival(position, Vec3::X, &settings, terrain),
        position,
    );
}

#[test]
fn t_zon_07_arrival_list_order_and_fixed_probe_per_direction() {
    let mut settings = settings();
    settings.arrival.directions = 1;
    let mut ordinary = single_cell();
    let diagonal = Vec3::new(0.2, 0.0, 0.96_f32.sqrt());
    let x_wall = wall(0.1 * Vec3::X, Vec3::X, Face::ARRIVAL);
    let diagonal_wall = wall(0.3 * Vec3::X, diagonal, Face::ARRIVAL);
    set_faces(&mut ordinary, vec![x_wall, diagonal_wall]);
    assert_point(
        ordinary.check_arrival(Vec3::ZERO, Vec3::X, &settings, |_| None),
        Vec3::NEG_X,
    );
    ordinary
        .cells
        .first_mut()
        .unwrap()
        .face_lists
        .first_mut()
        .unwrap()
        .reverse();
    assert_point(
        ordinary.check_arrival(Vec3::ZERO, Vec3::X, &settings, |_| None),
        -diagonal,
    );

    let mut split = zone(Grid {
        origin: Vec2::new(-0.875, -0.5),
        sub_cell_size: 1.0,
        sub_cells_per_cell: 1,
        cells_x: 2,
        cells_z: 1,
    });
    set_faces(&mut split, vec![x_wall, diagonal_wall]);
    split.cells.get_mut(0).unwrap().face_lists = vec![vec![0]];
    split.cells.get_mut(1).unwrap().face_lists = vec![vec![1, 0]];
    assert_point(
        split.check_arrival(Vec3::ZERO, Vec3::X, &settings, |_| None),
        -Vec3::X - diagonal,
    );

    // The second signed distance is -0.5, below the first distance of -0.15.
    split.grid.origin.x = -1.625;
    split.faces = vec![
        wall(-0.75 * Vec3::X, diagonal, Face::ARRIVAL),
        wall(-0.5 * Vec3::X, Vec3::X, Face::ARRIVAL),
    ];
    assert_point(
        split.check_arrival(Vec3::ZERO, Vec3::X, &settings, |_| None),
        -diagonal - Vec3::X,
    );
}

/// A face of the given normal whose height range at `point`'s own side offset is `bottom..=top`.
fn band(point: Vec3, normal: Vec3, bottom: f32, top: f32, flags: u8) -> Face {
    let side = 4.0 * normal.cross(Vec3::Y);
    let low = point + bottom * Vec3::Y;
    Face {
        vertices: [
            low - side,
            low + 2.0 * (top - bottom) * Vec3::Y - side,
            low + side,
        ],
        flags,
    }
}

/// Four sub-cells along x, centred on x = 0, 1, 2 and 3, with faces listed only in the last one.
fn row_with_faces_in_last_cell(faces: Vec<Face>) -> ZoneCollision {
    let mut row = zone(Grid {
        origin: Vec2::splat(-0.5),
        sub_cell_size: 1.0,
        sub_cells_per_cell: 1,
        cells_x: 4,
        cells_z: 1,
    });
    row.cells.last_mut().unwrap().face_lists = vec![(0..faces.len() as u32).collect()];
    row.faces = faces;
    row
}

#[test]
fn t_zon_04_equal_distances_prefer_the_higher_surface() {
    let mut zone = single_cell();
    let xz = Vec2::ZERO;
    // Both faces are 2 m from the reference: the higher one wins in either list order.
    for faces in [
        vec![floor(5.0, 0.0), floor(1.0, 0.0)],
        vec![floor(1.0, 0.0), floor(5.0, 0.0)],
    ] {
        set_faces(&mut zone, faces);
        assert_eq!(zone.surfaces(xz, 3.0, None).nearest, Some(5.0));
        // A higher face farther from the reference never replaces a nearer one.
        assert_eq!(zone.surfaces(xz, 1.25, None).nearest, Some(1.0));
        assert_eq!(zone.surfaces(xz, 4.5, None).nearest, Some(5.0));
    }
}

#[test]
fn t_zon_04_nearest_surface_measures_from_the_reference_height() {
    let mut zone = single_cell();
    let xz = Vec2::ZERO;
    set_faces(&mut zone, vec![floor(1.0, 0.0), floor(5.0, 0.0)]);
    assert_eq!(zone.nearest_surface(xz, 3.75).unwrap().point.y, 5.0);
    assert_eq!(zone.nearest_surface(xz, 2.75).unwrap().point.y, 1.0);
    assert_eq!(zone.nearest_surface(xz, 3.0).unwrap().point.y, 5.0);
    assert!(zone.nearest_surface(Vec2::splat(-8.0), 3.0).is_none());
}

#[test]
fn t_zon_05_movement_probe_starts_at_probe_height_and_walks_to_its_end() {
    // A low face covers only 0.25 to 1.0 m above the ground, so only a probe at 0.5 m meets it.
    let mut zone = single_cell();
    let settings = settings();
    set_faces(&mut zone, vec![band(Vec3::X, Vec3::NEG_X, 0.25, 1.0, Face::WALL)]);
    let probe = zone.movement_probe(Vec3::ZERO, Vec3::X, 0.75, &settings, None);
    assert!(probe.blocked);
    assert_point(probe.hit.unwrap().point, Vec3::new(1.0, 0.5, 0.0));
    let raised = zone.movement_probe(Vec3::Y, Vec3::X, 0.75, &settings, None);
    assert!(raised.hit.is_none());

    // The face sits only in the fourth cell, which the walk reaches at the far end of the search.
    let row = row_with_faces_in_last_cell(vec![wall(3.0 * Vec3::X, Vec3::NEG_X, Face::WALL)]);
    let probe = row.movement_probe(Vec3::ZERO, Vec3::X, 3.0, &settings, None);
    assert_eq!(probe.hit.unwrap().t, 3.0);
    assert!(probe.blocked);
}

#[test]
fn t_zon_06_ground_pick_walks_to_the_pick_length() {
    let settings = settings();
    // A gentle ramp rising through (3, 0, 0), facing back along the ray.
    let ramp = Face {
        vertices: [
            Vec3::new(1.0, -1.0, -2.0),
            Vec3::new(1.0, -1.0, 6.0),
            Vec3::new(9.0, 3.0, -2.0),
        ],
        flags: 0,
    };
    let row = row_with_faces_in_last_cell(vec![ramp]);
    let ray = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::X,
    };
    let pick = row.ground_pick(ray, &settings, || None);
    assert!(
        matches!(pick, Some(GroundPick::Zone(hit)) if hit.t == 3.0),
        "{pick:?}"
    );
}

#[test]
fn t_zon_06_ground_pick_steepness_uses_the_face_normal() {
    // A level face away from the grid origin, with vertices that do not share the ray origin's height,
    // is gentle, so a straight-down ray (no horizontal direction) still picks it.
    let mut zone = single_cell();
    let settings = settings();
    set_faces(
        &mut zone,
        vec![Face {
            vertices: [
                Vec3::new(-2.0, 4.0, -4.0),
                Vec3::new(-2.0, 4.0, 4.0),
                Vec3::new(6.0, 4.0, -4.0),
            ],
            flags: 0,
        }],
    );
    let above = Ray {
        origin: 8.0 * Vec3::Y,
        direction: Vec3::NEG_Y,
    };
    let pick = zone.ground_pick(above, &settings, || None);
    assert!(
        matches!(pick, Some(GroundPick::Zone(hit)) if hit.point.abs_diff_eq(4.0 * Vec3::Y, 1e-5)),
        "{pick:?}"
    );
}

fn cursor_ray(origin: Vec3, direction: Vec3) -> Ray {
    Ray {
        origin,
        direction: direction.normalize(),
    }
}

fn zone_point(pick: Option<GroundPick>) -> Option<Vec3> {
    match pick {
        Some(GroundPick::Zone(hit)) => Some(hit.point),
        _ => None,
    }
}

#[test]
fn t_zon_06_ground_pick_skips_a_wall_facing_the_camera() {
    let mut zone = single_cell();
    let settings = settings();
    let wall = wall(2.0 * Vec3::X, Vec3::NEG_X, 0);
    set_faces(&mut zone, vec![wall]);
    let ray = cursor_ray(4.0 * Vec3::Y, Vec3::new(1.0, -1.0, 0.0));
    // The ray meets the wall's front at (2, 2, 0) on its way to the ground at (4, 0, 0).
    assert_point(
        ray.hit(wall.vertices, FaceTest::Front, 0.0).unwrap().point,
        Vec3::new(2.0, 2.0, 0.0),
    );
    let ground = Vec3::new(4.0, 0.0, 0.0);
    assert_eq!(
        zone.ground_pick(ray, &settings, || Some(ground)),
        Some(GroundPick::Terrain(ground))
    );
    assert_eq!(zone.ground_pick(ray, &settings, || None), None);
}

#[test]
fn t_zon_06_ground_pick_takes_a_gentle_face_from_above() {
    let mut zone = single_cell();
    let settings = settings();
    // The slope's horizontal normal points back toward the camera; only its gentleness lets it count.
    set_faces(&mut zone, vec![floor(0.0, 0.5)]);
    let ray = cursor_ray(4.0 * Vec3::Y, Vec3::new(1.0, -1.0, 0.0));
    let pick = zone.ground_pick(ray, &settings, || Some(Vec3::new(4.0, 0.0, 0.0)));
    assert_point(zone_point(pick).unwrap(), Vec3::new(8.0 / 3.0, 4.0 / 3.0, 0.0));
}

#[test]
fn t_zon_06_ground_pick_ignores_the_back_of_a_gentle_face() {
    let mut zone = single_cell();
    let settings = settings();
    for face in [floor(0.0, 0.0), floor(0.0, 0.5)] {
        set_faces(&mut zone, vec![face]);
        // From below, straight up and with the horizontal direction along the face's horizontal normal.
        for ray in [
            cursor_ray(-2.0 * Vec3::Y, Vec3::Y),
            cursor_ray(Vec3::new(1.0, -2.0, 0.0), Vec3::new(-1.0, 1.0, 0.0)),
        ] {
            assert!(ray.hit(face.vertices, FaceTest::TwoSided, 0.0).is_some());
            assert_eq!(
                zone.ground_pick(ray, &settings, || None),
                None,
                "{face:?} {ray:?}"
            );
            let terrain = ray.origin + 4.0 * ray.direction;
            assert_eq!(
                zone.ground_pick(ray, &settings, || Some(terrain)),
                Some(GroundPick::Terrain(terrain))
            );
        }
    }
}

#[test]
fn t_zon_06_ground_pick_takes_a_steep_face_turned_along_the_ray() {
    let mut zone = single_cell();
    let settings = settings();
    // Unit normal (0.8, 0.6, 0): a steep slope turned away from the camera, met from above by a steeper ray.
    let away = floor(0.0, -4.0 / 3.0);
    // Unit normal (0.8, -0.6, 0): an overhang's underside, met from below by a steep upward ray.
    let [a, b, c] = floor(0.0, 4.0 / 3.0).vertices;
    let overhang = Face {
        vertices: [a, c, b],
        flags: 0,
    };
    for (face, ray, expected) in [
        (
            away,
            cursor_ray(6.0 * Vec3::Y, Vec3::new(1.0, -3.0, 0.0)),
            Some(Vec3::new(3.6, -4.8, 0.0)),
        ),
        (
            overhang,
            cursor_ray(-6.0 * Vec3::Y, Vec3::new(1.0, 3.0, 0.0)),
            Some(Vec3::new(3.6, 4.8, 0.0)),
        ),
        // The same slope seen from the other side faces the camera and is skipped.
        (
            away,
            cursor_ray(Vec3::new(7.2, 6.0, 0.0), Vec3::new(-1.0, -3.0, 0.0)),
            None,
        ),
    ] {
        set_faces(&mut zone, vec![face]);
        assert!(
            ray.hit(face.vertices, FaceTest::Front, 0.0).is_some(),
            "{face:?} {ray:?}"
        );
        let pick = zone_point(zone.ground_pick(ray, &settings, || None));
        assert_eq!(pick.is_some(), expected.is_some(), "{face:?} {ray:?}");
        if let (Some(pick), Some(expected)) = (pick, expected) {
            assert_point(pick, expected);
        }
    }
}

#[test]
fn t_zon_06_ground_pick_passes_a_skipped_wall_to_a_farther_face() {
    let mut zone = single_cell();
    let settings = settings();
    let near_wall = wall(2.0 * Vec3::X, Vec3::NEG_X, 0);
    let ground = floor(1.0, 0.0);
    let ray = cursor_ray(4.0 * Vec3::Y, Vec3::new(1.0, -1.0, 0.0));
    for faces in [vec![near_wall, ground], vec![ground, near_wall]] {
        set_faces(&mut zone, faces);
        let pick = zone.ground_pick(ray, &settings, || Some(Vec3::new(5.0, -1.0, 0.0)));
        assert_point(zone_point(pick).unwrap(), Vec3::new(3.0, 1.0, 0.0));
    }
}

#[test]
fn t_zon_07_arrival_probe_lift_lengths_and_directions() {
    let mut settings = settings();
    let at = Vec3::ZERO;
    let none = |_| None;

    // The ordinary probe runs at the lift height, 0.5 m, where only it meets a low face.
    let mut low = single_cell();
    set_faces(
        &mut low,
        vec![band(-0.25 * Vec3::X, Vec3::X, 0.25, 1.0, Face::ARRIVAL)],
    );
    assert_point(low.check_arrival(at, Vec3::X, &settings, none), Vec3::NEG_X);

    // The ordinary probe ends `length - back` = 0.5 m ahead, short of a face at 1 m.
    let mut ahead = single_cell();
    set_faces(&mut ahead, vec![wall(Vec3::X, Vec3::X, Face::ARRIVAL)]);
    assert_point(ahead.check_arrival(at, Vec3::X, &settings, none), at);

    settings.arrival.directions = 1;
    // The first XFAC probe is `first_length` = 1.2 m long.
    for (x, corrected) in [(1.0, true), (1.35, false)] {
        let mut extra = single_cell();
        set_arrival_faces(&mut extra, vec![wall(x * Vec3::X, Vec3::X, 0)]);
        let expected = if corrected { Vec3::NEG_X } else { at };
        assert_point(extra.check_arrival(at, Vec3::X, &settings, none), expected);
    }

    // With `back` = 0.5 m the ordinary probe runs from 0.5 m behind to 1 m ahead.
    settings.arrival.back = 0.5;
    let mut behind = single_cell();
    set_faces(&mut behind, vec![wall(Vec3::NEG_X, Vec3::X, Face::ARRIVAL)]);
    assert_point(behind.check_arrival(at, Vec3::X, &settings, none), at);
    let mut level = single_cell();
    set_faces(
        &mut level,
        vec![band(0.9 * Vec3::X, Vec3::X, 0.25, 1.0, Face::ARRIVAL)],
    );
    assert_point(level.check_arrival(at, Vec3::X, &settings, none), Vec3::NEG_X);

    // The second XFAC direction turns by `angle_step` from the facing, here 2 rad clockwise seen from above.
    settings.arrival.back = 1.0;
    settings.arrival.directions = 2;
    settings.arrival.angle_step = 2.0;
    let turned = Vec3::new(2.0_f32.cos(), 0.0, -(2.0_f32.sin()));
    let mut extra = single_cell();
    set_arrival_faces(&mut extra, vec![wall(0.8 * turned, turned, 0)]);
    assert_point(extra.check_arrival(at, Vec3::X, &settings, none), -turned);
}

#[test]
fn t_zon_07_an_equal_signed_distance_does_not_push_again() {
    // Both directions probe the same face at the same signed distance; only the first one pushes.
    let mut settings = settings();
    settings.arrival.directions = 2;
    settings.arrival.angle_step = 0.0;
    settings.arrival.push = 0.1;
    let mut ordinary = single_cell();
    set_faces(&mut ordinary, vec![wall(-0.25 * Vec3::X, Vec3::X, Face::ARRIVAL)]);
    assert_point(
        ordinary.check_arrival(Vec3::ZERO, Vec3::X, &settings, |_| None),
        -0.1 * Vec3::X,
    );
}

#[test]
fn t_zon_03_hits_on_the_face_plane_report_positive_zero() {
    let triangle = [Vec3::ZERO, 2.0 * Vec3::Z, 2.0 * Vec3::X];
    for origin in [Vec3::ZERO, Vec3::new(0.5, 0.0, 0.5), 2.0 * Vec3::X, 2.0 * Vec3::Z] {
        for direction in [Vec3::Y, Vec3::NEG_Y] {
            let ray = Ray { origin, direction };
            for test in [FaceTest::Front, FaceTest::TwoSided, FaceTest::Reversed] {
                if let Some(hit) = ray.hit(triangle, test, 0.0) {
                    assert_eq!(
                        hit.t.to_bits(),
                        0.0_f64.to_bits(),
                        "{origin} {direction} {test:?}"
                    );
                }
            }
        }
    }
}

/// A zone with s = 4 m and k = 4 (the ZON-110 defaults) over x 320 … 368 and z −480 … −432 holding
/// one vertical wall across x 340.44 … 351.05 at z ≈ −465.6, from −`half` to +`half` in y, with both
/// facing pairs; the first pair faces +z. Each face is listed in every sub-cell its x-z bounds touch.
fn tall_wall_zone(half: f32) -> ZoneCollision {
    let mut zone = zone(Grid {
        origin: Vec2::new(320.0, -480.0),
        sub_cell_size: 4.0,
        sub_cells_per_cell: 4,
        cells_x: 3,
        cells_z: 3,
    });
    zone.ray_top = 5000.0;
    let corner = |x: f32, z: f32, y: f32| Vec3::new(x, y, z);
    let [a, b, c, d] = [
        corner(340.44, -465.63, -half),
        corner(351.05, -465.54, -half),
        corner(351.05, -465.54, half),
        corner(340.44, -465.63, half),
    ];
    zone.faces = [[a, b, c], [a, c, d], [a, d, c], [a, c, b]]
        .map(|vertices| Face { vertices, flags: 0 })
        .to_vec();
    // Sub-cells i 5 … 7 of row j 3 (z −468 … −464), all in main-cell row 0, hold the wall.
    for i in 5_usize..8 {
        *zone
            .cells
            .get_mut(i / 4)
            .unwrap()
            .face_lists
            .get_mut(3 * 4 + i % 4)
            .unwrap() = (0..4).collect();
    }
    zone
}

#[test]
fn zon_045_a_wall_from_minus_to_plus_ray_top_blocks_like_a_short_one() {
    let settings = settings();
    for half in [5000.0, 50.0] {
        let zone = tall_wall_zone(half);
        // The front face lies 0.5854 m ahead of (345.7, −465.0) along −z.
        let probe =
            |z: f32, m: f32| zone.movement_probe(Vec3::new(345.7, 14.48, z), Vec3::NEG_Z, m, &settings, None);
        let ahead = probe(-465.0, 1.0 / 40.0).hit.unwrap();
        assert!((ahead.t - 0.585_388).abs() < 1e-5, "{half}: {}", ahead.t);
        assert!(
            ahead
                .normal
                .abs_diff_eq(Vec3::new(-0.008_482, 0.0, 0.999_964), 1e-5)
        );
        assert!(probe(-465.0, 1.0).blocked);
        // A walking frame's step (1.5 m/s at 60 Hz plus the probe lead) blocks within 2.5 cm.
        let near = probe(-465.565, 0.0275).hit.unwrap();
        assert!(near.t < 0.0275, "{half}: {}", near.t);
        // Past the wall, only the back pair remains, which the front test skips.
        assert!(probe(-465.6, 1.0).hit.is_none());
    }
}
