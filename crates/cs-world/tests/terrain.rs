#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use cs_formats::terrain::{Cell, Header, LayerBlend, NO_TILE, Terrain as TerrainAsset};
use cs_world::terrain::{Corner, Terrain, TerrainSettings, cell_triangles};
use glam::{DVec3, Vec2, Vec3};

const SIDE: usize = 33;
const CELL: f32 = 4.0;
const ORIGIN: Vec2 = Vec2::new(-16.0, 8.0);

fn asset(height: impl Fn(usize, usize) -> f32) -> TerrainAsset {
    let heights = (0..SIDE)
        .flat_map(|j| (0..SIDE).map(move |i| (i, j)))
        .map(|(i, j)| height(i, j));
    TerrainAsset {
        header: Header {
            samples_per_side: SIDE as u32,
            cell_size: CELL,
            origin: ORIGIN.to_array(),
            layer_blend: LayerBlend::Add,
            colour_map_double_inset: false,
        },
        heights: heights.collect(),
        normals: None,
        cells: vec![
            Cell {
                tiles: [NO_TILE; 2],
                orientations: [0; 2],
                colour_map_cell: false,
            };
            (SIDE - 1) * (SIDE - 1)
        ],
        tiles: None,
        colour_map: None,
        light_map: None,
        water: None,
    }
}

fn grid(x: f32, z: f32) -> Vec2 {
    ORIGIN + CELL * Vec2::new(x, z)
}

/// TER-036 marches one cell at a time and only while the point is inside, so every pick ends
/// promptly. A pick that is still marching after the deadline fails the test instead of hanging it.
fn pick(map: &Arc<Terrain>, camera: Vec3, direction: Vec3) -> Option<DVec3> {
    let (sender, receiver) = mpsc::channel();
    let map = Arc::clone(map);
    thread::spawn(move || sender.send(map.pick(camera, direction)));
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("the pick march ends")
}

#[test]
fn t_ter_02_parity_heights_normals_and_edges() {
    use Corner::*;
    assert_eq!(cell_triangles(10, 10), [[A, C, D], [A, D, B]]);
    assert_eq!(cell_triangles(11, 10), [[A, C, B], [D, B, C]]);
    let mut asset = asset(|i, j| match (i, j) {
        (10, 10) => 1.0,
        (11, 10) => 5.0,
        (10, 11) => 9.0,
        (11, 11) => 17.0,
        (12, 10) => 3.0,
        (12, 11) => 7.0,
        _ => 0.0,
    });
    let component = 8192.0_f32 / 32767.0;
    let stored = DVec3::new(f64::from(component), 0.0, 0.0);
    let mut normals = vec![[8192, 0, 0]; SIDE * SIDE];
    normals[10 * SIDE + 12] = [0; 3];
    asset.normals = Some(normals);
    let map = Terrain::new(asset, TerrainSettings::default()).unwrap();
    for (point, expected_height, expected_normal) in [
        (grid(10.0, 10.0), 1.0, stored),
        (grid(11.0, 11.0), 17.0, stored),
        (grid(12.0, 10.0), 3.0, DVec3::ZERO),
        (grid(10.25, 10.75), 9.0, DVec3::new(-32.0, 16.0, -32.0)),
        (grid(10.75, 10.25), 7.0, DVec3::new(-16.0, 16.0, -48.0)),
        (grid(10.5, 10.5), 9.0, DVec3::new(-32.0, 16.0, -32.0)),
        (grid(11.25, 10.25), 7.5, DVec3::new(8.0, 16.0, -48.0)),
        (grid(11.75, 10.75), 8.5, DVec3::new(40.0, 16.0, -16.0)),
        (grid(11.5, 10.5), 10.0, DVec3::new(8.0, 16.0, -48.0)),
        (grid(2.5, 10.25), 0.0, DVec3::Y),
        (grid(0.0, 10.0), 0.0, DVec3::Y),
    ] {
        assert_eq!(map.height_at(point), Some(expected_height), "{point}");
        assert_eq!(map.normal_at(point), Some(expected_normal), "{point}");
        let eye = Vec3::new(point.x, 32.0, point.y);
        if map.is_inside(point) {
            let hit = map.pick(eye, Vec3::NEG_Y).unwrap();
            assert_eq!(hit.y, f64::from(expected_height), "{point}");
        }
    }
    for (start, step, allowed) in [
        (grid(10.25, 10.75), Vec2::new(1.0, -1.0), false),
        (grid(10.75, 10.25), Vec2::new(1.0, -1.0), true),
        (grid(11.25, 10.25), Vec2::ONE, false),
        (grid(11.75, 10.75), Vec2::ONE, true),
        (grid(12.0, 10.0), Vec2::ONE, true),
    ] {
        assert_eq!(map.allows_move(start, start + step, true, false), allowed);
    }
    let far_edge = grid(32.0, 10.5);
    assert_eq!(map.height_at(far_edge), None);
    assert_eq!(map.normal_at(far_edge), Some(DVec3::Y));
    for point in [grid(-0.25, 10.0), grid(32.25, 10.0), Vec2::new(f32::NAN, 0.0)] {
        assert_eq!(map.height_at(point), None);
        assert_eq!(map.normal_at(point), None);
    }
}

#[test]
fn t_ter_02_generates_a_sum_of_unit_face_normals() {
    let asset = asset(|i, j| match (i, j) {
        (11, 10) => 4.0,
        (10, 11) => 8.0,
        _ => 0.0,
    });
    let map = Terrain::new(asset, TerrainSettings::default()).unwrap();
    // The sample lies at the end of all four diagonals and touches eight faces.
    let expected = (4.0 * DVec3::Y
        + DVec3::new(-1.0, 1.0, -1.0).normalize()
        + DVec3::new(-2.0, 1.0, -2.0).normalize()
        + DVec3::new(2.0, 1.0, -2.0).normalize()
        + DVec3::new(-1.0, 1.0, 1.0).normalize())
    .normalize();
    assert!(
        map.normal_at(grid(10.0, 10.0))
            .unwrap()
            .abs_diff_eq(expected, 1e-7)
    );
    assert_eq!(map.sample_normals()[10 * SIDE], Vec3::Y.to_array());
    assert_eq!(map.sample_normals()[10 * SIDE + 32], Vec3::Y.to_array());
    assert_eq!(map.sample_normals()[10], Vec3::Y.to_array());
    assert_eq!(map.sample_normals()[32 * SIDE + 10], Vec3::Y.to_array());
}

#[test]
fn t_ter_04_movement_inside_uphill_downhill_and_exemptions() {
    for (angle, allowed) in [(35.0f32, true), (45.0, false)] {
        let map = Terrain::new(
            asset(|i, _| i as f32 * CELL * angle.to_radians().tan()),
            TerrainSettings::default(),
        )
        .unwrap();
        let start = grid(12.25, 10.25);
        let uphill = start + Vec2::X;
        let downhill = start - Vec2::X;
        let across = start + Vec2::Y;
        assert_eq!(map.allows_move(start, uphill, true, false), allowed);
        assert_eq!(map.allows_move(start, across, true, false), allowed);
        assert!(map.allows_move(start, downhill, true, false));
        assert!(map.allows_move(start, uphill, true, true));
        assert!(map.allows_move(start, uphill, false, false));
        for point in [grid(1.0, 5.0), grid(31.0, 5.0), grid(5.0, 1.0), grid(5.0, 31.0)] {
            assert!(map.is_inside(point));
        }
        for point in [
            grid(0.75, 5.0),
            grid(31.25, 5.0),
            grid(5.0, 0.75),
            grid(5.0, 31.25),
        ] {
            assert!(!map.is_inside(point));
            assert!(!map.allows_move(start, point, false, true));
        }
        // The flatter edge normal also applies to uphill movement.
        assert!(map.allows_move(grid(2.0, 5.0), grid(2.5, 5.0), true, false));
    }
}

#[test]
fn t_ter_04_unspecified_margin_uses_the_active_terrain_cell_size() {
    let mut asset = asset(|_, _| 0.0);
    asset.header.cell_size = 8.0;
    let point = ORIGIN + Vec2::new(6.0, 20.0);
    let explicit = TerrainSettings {
        edge_margin: Some(4.0),
        ..TerrainSettings::default()
    };
    assert!(Terrain::new(asset.clone(), explicit).unwrap().is_inside(point));
    assert!(
        !Terrain::new(asset, TerrainSettings::default())
            .unwrap()
            .is_inside(point)
    );
}

#[test]
fn t_ter_05_picks_march_to_triangles_or_intersect_the_box() {
    let map = Arc::new(Terrain::new(asset(|_, _| 3.0), TerrainSettings::default()).unwrap());
    let eye = Vec3::new(40.0, 23.0, 44.0);
    let close = pick(&map, eye, Vec3::NEG_Y).unwrap();
    assert!(close.abs_diff_eq(DVec3::new(40.0, 3.0, 44.0), 1e-10));
    let far = pick(&map, eye, Vec3::new(4.0, -5.0, 0.0)).unwrap();
    assert!(far.abs_diff_eq(DVec3::new(56.0, 3.0, 44.0), 1e-10));
    let west = pick(&map, eye, Vec3::new(-4.0, -5.0, 0.0)).unwrap();
    assert!(west.abs_diff_eq(DVec3::new(24.0, 3.0, 44.0), 1e-10));
    // A zero component is the same ray whatever its sign.
    for (signed, unsigned) in [
        (Vec3::new(4.0, -5.0, -0.0), Vec3::new(4.0, -5.0, 0.0)),
        (Vec3::new(-0.0, -5.0, 4.0), Vec3::new(0.0, -5.0, 4.0)),
    ] {
        let hit = pick(&map, eye, signed).unwrap();
        assert_eq!(Some(hit), pick(&map, eye, unsigned), "{signed}");
        assert_eq!(hit.y, 3.0, "{signed}");
    }
    assert_eq!(pick(&map, eye, Vec3::X), Some(DVec3::new(2040.0, 23.0, 44.0)));
    assert_eq!(pick(&map, eye, Vec3::Y), Some(DVec3::new(40.0, 2023.0, 44.0)));
    let grazing = pick(&map, eye, Vec3::new(-f32::MIN_POSITIVE, 1.0, 0.0)).unwrap();
    assert_eq!(grazing, DVec3::new(40.0, 2023.0, 44.0));
    let outside = Vec3::new(-28.0, 23.0, 44.0);
    let miss = pick(&map, outside, Vec3::new(1.0, -0.5, 0.25)).unwrap();
    assert!(miss.abs_diff_eq(DVec3::new(1972.0, -977.0, 544.0), 1e-10));
    assert_eq!(pick(&map, eye, Vec3::ZERO), None);
    // A camera on the surface hits it where the ray starts.
    let on_ground = Vec3::new(40.0, 3.0, 44.0);
    assert_eq!(pick(&map, on_ground, Vec3::NEG_Y), Some(on_ground.as_dvec3()));
}

#[test]
fn t_ter_05_grazing_ray_departing_the_far_edge() {
    let settings = TerrainSettings {
        edge_margin: Some(0.0),
        ..TerrainSettings::default()
    };
    let map = Arc::new(Terrain::new(asset(|_, _| 3.0), settings).unwrap());
    let Vec2 { x, y: z } = grid(32.0, 10.0);
    let eye = Vec3::new(x, 23.0, z);
    assert_eq!(
        pick(&map, eye, Vec3::new(f32::MIN_POSITIVE, 1.0, 0.0)),
        Some(DVec3::new(f64::from(x), 2023.0, f64::from(z)))
    );
}

#[test]
fn t_ter_05_projectile_hits_and_camera_follow_height() {
    let map = Terrain::new(asset(|i, _| i as f32), TerrainSettings::default()).unwrap();
    let Vec2 { x, y: z } = grid(10.0, 10.0);
    let position = Vec3::new(x, 12.0, z);
    let ground_hit = Vec3::new(x, 10.1, z);
    assert_eq!(
        map.projectile_hit(position, Vec3::new(16.0, 0.0, 0.0), 0.5),
        Some(ground_hit)
    );
    assert_eq!(
        map.projectile_hit(position, Vec3::new(0.0, -4.0, 0.0), 1.0),
        Some(ground_hit)
    );
    assert_eq!(map.projectile_hit(position, Vec3::ZERO, 1.0), None);
    assert_eq!(
        map.projectile_hit(Vec3::new(x, 10.0, z), Vec3::Y, 1.0),
        Some(ground_hit)
    );
    assert_eq!(
        map.projectile_hit(position, Vec3::new(-100.0, -30.0, 0.0), 1.0),
        None
    );
    let outside = Vec3::new(x - 100.0, 0.0, z);
    assert_eq!(map.projectile_hit(outside, Vec3::X, 1.0), None);
    assert_eq!(
        map.constrain_camera(Vec3::new(x, 5.0, z), 0.5),
        Vec3::new(x, 10.5, z)
    );
    assert_eq!(map.constrain_camera(position, 0.5), position);
    assert_eq!(map.constrain_camera(outside, 0.5), outside);
}

#[test]
fn t_ter_02_generated_border_normals_point_up_on_a_slope() {
    // A plane rising 1 m per metre along x and 0.5 m per metre along z.
    let map = Terrain::new(
        asset(|i, j| i as f32 * CELL + j as f32 * CELL / 2.0),
        TerrainSettings::default(),
    )
    .unwrap();
    let slope = Vec3::new(-1.0, 1.0, -0.5).normalize();
    for j in 0..SIDE {
        for i in 0..SIDE {
            let normal = Vec3::from_array(map.sample_normals()[j * SIDE + i]);
            if i == 0 || j == 0 || i == SIDE - 1 || j == SIDE - 1 {
                assert_eq!(normal, Vec3::Y, "border sample ({i}, {j})");
            } else {
                assert!(normal.abs_diff_eq(slope, 1e-6), "sample ({i}, {j}): {normal}");
            }
        }
    }
}

#[test]
fn t_ter_05_pick_tests_the_neighbour_cells_at_the_far_edges() {
    let map = Arc::new(Terrain::new(asset(|_, _| 3.0), TerrainSettings::default()).unwrap());
    for (start, direction, ground) in [
        // The ray lands one cell on, in the last row or column, and the next march step is no
        // longer inside: only the neighbour test at the first step finds the hit.
        (grid(10.5, 30.5), Vec3::new(0.0, -20.0, 4.0), grid(10.5, 31.5)),
        (grid(30.5, 10.5), Vec3::new(4.0, -20.0, 0.0), grid(31.5, 10.5)),
        // Points one cell from the far edges are still inside.
        (grid(10.5, 31.0), Vec3::NEG_Y, grid(10.5, 31.0)),
        (grid(31.0, 10.5), Vec3::NEG_Y, grid(31.0, 10.5)),
        (grid(31.0, 31.0), Vec3::NEG_Y, grid(31.0, 31.0)),
    ] {
        let eye = Vec3::new(start.x, 23.0, start.y);
        let expected = DVec3::new(f64::from(ground.x), 3.0, f64::from(ground.y));
        let hit = pick(&map, eye, direction).unwrap();
        assert!(hit.abs_diff_eq(expected, 1e-9), "{start} {direction}: {hit}");
    }
}

/// The nearest intersection of a ray with the TER-003 surface, testing every triangle.
fn first_surface_hit(height: impl Fn(usize, usize) -> f32, camera: DVec3, direction: DVec3) -> Option<DVec3> {
    let sample = |i: usize, j: usize| {
        let xz = grid(i as f32, j as f32).as_dvec2();
        DVec3::new(xz.x, f64::from(height(i, j)), xz.y)
    };
    let mut nearest: Option<f64> = None;
    for j in 0..SIDE - 1 {
        for i in 0..SIDE - 1 {
            let [a, b, c, d] = [
                sample(i, j),
                sample(i + 1, j),
                sample(i, j + 1),
                sample(i + 1, j + 1),
            ];
            // Even cells split from (i, j) to (i + 1, j + 1), odd cells from (i, j + 1) to (i + 1, j).
            let triangles = if (i + j) % 2 == 0 {
                [[a, c, d], [a, d, b]]
            } else {
                [[a, c, b], [d, b, c]]
            };
            for [p, q, r] in triangles {
                let (e1, e2) = (q - p, r - p);
                let h = direction.cross(e2);
                let det = e1.dot(h);
                if det.abs() < 1e-12 {
                    continue;
                }
                let s = camera - p;
                let u = s.dot(h) / det;
                let k = s.cross(e1);
                let v = direction.dot(k) / det;
                let t = e2.dot(k) / det;
                if u >= -1e-9 && v >= -1e-9 && u + v <= 1.0 + 1e-9 && t >= 0.0 {
                    nearest = Some(nearest.map_or(t, |current| current.min(t)));
                }
            }
        }
    }
    nearest.map(|t| camera + direction * t)
}

#[test]
fn t_ter_05_pick_returns_the_first_surface_hit_along_the_ray() {
    let height = |i: usize, j: usize| ((i * 7 + j * 13) % 5) as f32 * 1.5;
    let settings = TerrainSettings {
        edge_margin: Some(0.0),
        ..TerrainSettings::default()
    };
    let map = Arc::new(Terrain::new(asset(height), settings).unwrap());
    let mut seed = 0x2545_f491_u32;
    let mut unit = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1 << 24) as f32
    };
    let mut hits = 0;
    for ray in 0..600 {
        // A third of the cameras start within a cell of the low x or z edge.
        let (low_x, low_z) = (ray % 3 == 1, ray % 3 == 2);
        let span = |low: bool| if low { 0.95 } else { 31.9 };
        let start = grid(0.05 + span(low_x) * unit(), 0.05 + span(low_z) * unit());
        let camera = Vec3::new(start.x, 7.0 + 4.0 * unit(), start.y);
        let direction = Vec3::new(2.0 * unit() - 1.0, -0.05 - 0.4 * unit(), 2.0 * unit() - 1.0);
        let got = pick(&map, camera, direction).unwrap();
        let surface = first_surface_hit(height, camera.as_dvec3(), direction.as_dvec3());
        hits += usize::from(surface.is_some());
        // Without a hit, the side of the 4000 m box centred on the camera.
        let expected = surface.unwrap_or_else(|| {
            let ray = direction.as_dvec3();
            camera.as_dvec3() + ray * (2000.0 / ray.abs().max_element())
        });
        assert!(
            got.abs_diff_eq(expected, 1e-6),
            "ray {ray} from {camera} along {direction}: {got}, expected {expected}"
        );
    }
    assert!(hits > 300, "{hits} rays reached the ground");
}

#[test]
fn t_ter_05_projectile_crossing_uses_the_elapsed_time() {
    let map = Terrain::new(asset(|i, _| i as f32), TerrainSettings::default()).unwrap();
    let Vec2 { x, y: z } = grid(10.0, 10.0);
    let position = Vec3::new(x, 12.0, z);
    // The ground is 2 m below the start; falling at 4 m/s for 0.25 s stays 1 m above it.
    assert_eq!(
        map.projectile_hit(position, Vec3::new(0.0, -4.0, 0.0), 0.25),
        None
    );
    // Falling at 1 m/s for 2.5 s ends 0.5 m below it.
    assert_eq!(
        map.projectile_hit(position, Vec3::NEG_Y, 2.5),
        Some(Vec3::new(x, 10.1, z))
    );
}
