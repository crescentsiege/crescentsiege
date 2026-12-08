#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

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
    let map = Terrain::new(asset(|_, _| 3.0), TerrainSettings::default()).unwrap();
    let eye = Vec3::new(40.0, 23.0, 44.0);
    let close = map.pick(eye, Vec3::NEG_Y).unwrap();
    assert!(close.abs_diff_eq(DVec3::new(40.0, 3.0, 44.0), 1e-10));
    let far = map.pick(eye, Vec3::new(4.0, -5.0, 0.0)).unwrap();
    assert!(far.abs_diff_eq(DVec3::new(56.0, 3.0, 44.0), 1e-10));
    let west = map.pick(eye, Vec3::new(-4.0, -5.0, 0.0)).unwrap();
    assert!(west.abs_diff_eq(DVec3::new(24.0, 3.0, 44.0), 1e-10));
    assert_eq!(map.pick(eye, Vec3::X), Some(DVec3::new(2040.0, 23.0, 44.0)));
    assert_eq!(map.pick(eye, Vec3::Y), Some(DVec3::new(40.0, 2023.0, 44.0)));
    let grazing = map.pick(eye, Vec3::new(-f32::MIN_POSITIVE, 1.0, 0.0)).unwrap();
    assert_eq!(grazing, DVec3::new(40.0, 2023.0, 44.0));
    let outside = Vec3::new(-28.0, 23.0, 44.0);
    let miss = map.pick(outside, Vec3::new(1.0, -0.5, 0.25)).unwrap();
    assert!(miss.abs_diff_eq(DVec3::new(1972.0, -977.0, 544.0), 1e-10));
    assert_eq!(map.pick(eye, Vec3::ZERO), None);
}

#[test]
fn t_ter_05_grazing_ray_departing_the_far_edge() {
    let settings = TerrainSettings {
        edge_margin: Some(0.0),
        ..TerrainSettings::default()
    };
    let map = Terrain::new(asset(|_, _| 3.0), settings).unwrap();
    let Vec2 { x, y: z } = grid(32.0, 10.0);
    let eye = Vec3::new(x, 23.0, z);
    assert_eq!(
        map.pick(eye, Vec3::new(f32::MIN_POSITIVE, 1.0, 0.0)),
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
