#![cfg(test)]

#[path = "../../cs-formats/fuzz/fuzz_targets/shape_seed.rs"]
mod fixture;

use cs_formats::{
    shape::{ShapeAsset, finish_glb},
    terrain::{Cell, Header, LayerBlend, NO_TILE, Terrain as TerrainAsset},
    zone::{ObjectEffect, Zone},
};
use cs_world::{
    collision::{CollisionSettings, Grid, ZoneCollision},
    movement::{MovementWorld, ZoneGeometry},
    terrain::Terrain,
    zone::{ObjectMotion, PartTarget, PlacedObjects},
};
use glam::{Quat, Vec2, Vec3};

const ZONE: &[u8] = include_bytes!("../../cs-formats/fuzz/corpus/zone_parse/all_sections.cszone");

fn close(a: Vec3, b: Vec3) {
    assert!(a.abs_diff_eq(b, 1e-5), "{a} != {b}");
}

#[test]
fn t_zon_05_camera_falls_back_to_visible_part_collision() {
    let mut builder = fixture::builder(false);
    builder.document_mut().animations.clear();
    builder.document_mut().nodes.first_mut().unwrap().translation = Some([0.0; 3]);
    let shape = ShapeAsset::from_slice(&finish_glb(builder).unwrap()).unwrap();
    let zone = Zone::from_slice(ZONE).unwrap();
    let terrain = Terrain::new(
        TerrainAsset {
            header: Header {
                samples_per_side: 33,
                cell_size: 4.0,
                origin: [-64.0; 2],
                layer_blend: LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: vec![0.0; 33 * 33],
            normals: None,
            cells: vec![
                Cell {
                    tiles: [NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                32 * 32
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        },
        Default::default(),
    )
    .unwrap();
    let collision = ZoneCollision {
        grid: Grid {
            origin: Vec2::splat(-64.0),
            sub_cell_size: 4.0,
            sub_cells_per_cell: 1,
            cells_x: 1,
            cells_z: 1,
        },
        ray_top: 50.0,
        cells: Vec::new(),
        faces: Vec::new(),
        arrival_faces: None,
    };
    let profile = cs_profile::Profile::defaults(
        &cs_profile::engine::profile_schema().unwrap(),
        &cs_profile::engine::engine_tables().unwrap(),
    );
    let settings = CollisionSettings::from_profile(&profile).unwrap();
    let mut objects = PlacedObjects::new(&zone, |_| Some(&shape)).unwrap();
    let [a, b, c] = objects.collision_triangles(0).next().unwrap();
    let hit = a + (b - a) / 8.0 + (c - a) / 8.0;
    let normal = (b - a).cross(c - a).normalize();
    let look = hit + 0.1 * normal;
    let eye = hit - 4.0 * normal;
    let object = &objects.objects()[0];
    assert!(look.distance(Vec3::from_array(object.placement().position)) <= object.bounding_radius());
    let query = |objects: &PlacedObjects<'_>, eye| {
        ZoneGeometry {
            terrain: &terrain,
            collision: &collision,
            settings: &settings,
            objects,
            camera: eye,
            characters: &[],
            npc_other_nation_only: false,
        }
        .camera_eye(look, eye, 0.5)
    };
    close(query(&objects, eye), hit);
    let close_eye = hit - 0.5 * normal;
    close(query(&objects, close_eye), close_eye);
    objects
        .link(7, 50, 1, |_, _| {
            Some(ObjectMotion {
                visible: false,
                rate: 1.0,
                parts: &[],
            })
        })
        .unwrap();
    close(query(&objects, eye), eye);
}

#[test] // ZON-030, ZON-031 and ZON-034.
fn placement_root_animation_and_full_detail_part_triangles() {
    let shape = ShapeAsset::from_slice(&finish_glb(fixture::builder(false)).unwrap()).unwrap();
    let zone = Zone::from_slice(ZONE).unwrap();
    let mut objects = PlacedObjects::new(&zone, |_| Some(&shape)).unwrap();

    let object = &objects.objects()[0];
    assert!(object.is_visible());
    assert!(!objects.objects()[1].is_visible());
    assert_eq!(objects.collision_triangles(1).count(), 0);
    let world = object.world_matrix();
    assert_eq!(world.transform_point3(Vec3::ONE), Vec3::new(1.0, 5.0, -3.0));
    let pivot = object.part_matrix(1).unwrap().transform_point3(Vec3::ZERO);
    assert_eq!(pivot, Vec3::new(12.0, 3.0, -6.0));
    let collision: Vec<_> = objects.collision_triangles(0).collect();
    // Three parts, each with one base triangle and one added by refinement.
    assert_eq!(collision.len(), 6);
    assert_eq!(
        collision[1],
        [
            Vec3::new(10., 3., -6.),
            Vec3::new(10., 7., -6.),
            Vec3::new(12., 7., -6.)
        ]
    );

    objects.advance(0, 0.5).unwrap();
    let transformed = objects.objects()[0]
        .part_matrix(0)
        .unwrap()
        .transform_point3(Vec3::Z);
    close(
        transformed,
        Vec3::new(11.5, 5.0, -6.0 + 3.0 * 3.0f32.sqrt() / 2.0),
    );
    assert_ne!(objects.collision_triangles(0).next().unwrap(), collision[0]);
}

#[test] // ZON-032, ZON-033, ZON-034 and ZON-035.
fn shared_links_movement_collision_snap_visibility_and_one_shot_effects() {
    let mut fixture = fixture::builder(false);
    fixture.document_mut().animations.clear();
    fixture.document_mut().nodes[0].translation = Some([1.0, 0.0, 0.0]);
    let shape = ShapeAsset::from_slice(&finish_glb(fixture).unwrap()).unwrap();

    let mut zone = Zone::from_slice(ZONE).unwrap();
    zone.objects[1].event_kind = 4;
    zone.objects[1].flags.part_collision = true;
    zone.object_effects.insert(
        0,
        ObjectEffect {
            object: 0,
            effect: "effects/visible.csfx".to_owned(),
            offset: [2.0, -1.0, 4.0],
            scale: 1.5,
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array(),
        },
    );
    let mut objects = PlacedObjects::new(&zone, |_| Some(&shape)).unwrap();
    let load_effect = objects.drain_effect_starts().next().unwrap();
    assert_eq!(load_effect.effect, "effects/visible.csfx");
    // Both effects start at the placed shape root, which is one metre along +X.
    assert_eq!(load_effect.position, Vec3::new(3.0, 2.0, -2.0));
    assert_eq!(load_effect.scale, 1.5);
    close(load_effect.direction(Vec3::Z), Vec3::X);
    assert_eq!(objects.objects()[1].link_state(), 11);
    assert_eq!(objects.collision_triangles(1).count(), 0);

    let angle = std::f32::consts::FRAC_PI_2;
    let targets = [PartTarget {
        part: 0,
        axis: Vec3::Y,
        angle,
    }];
    let resolve = |kind, state| {
        assert!(state == 1 || state == 2);
        Some(ObjectMotion {
            visible: kind == 3 || state == 2,
            rate: angle,
            parts: &targets,
        })
    };
    let bad = [PartTarget {
        part: 99,
        axis: Vec3::Y,
        angle,
    }];
    assert!(
        objects
            .link(7, 50, 1, |kind, _| Some(ObjectMotion {
                visible: true,
                rate: angle,
                parts: if kind == 3 { &bad } else { &targets },
            }))
            .is_err()
    );
    assert!(objects.objects().iter().all(|object| object.link().is_none()));

    assert_eq!(objects.link(0, 50, 1, resolve).unwrap(), 0);
    assert_eq!(objects.link(7, 50, 1, resolve).unwrap(), 2);
    assert!(objects.objects()[0].is_visible());
    assert!(!objects.objects()[1].is_visible());
    assert_eq!(objects.drain_effect_starts().count(), 0);
    let old = objects.collision_triangles(0).next().unwrap();
    assert_eq!(old[1], Vec3::new(3.0, 3.0, -6.0));
    objects.advance(0, 0.25).unwrap();
    let part = objects.objects()[0].part_rotation(0).unwrap();
    assert_eq!(part.angle, f64::from(angle) / 4.0);
    assert_eq!(objects.collision_triangles(0).next().unwrap(), old);
    assert_ne!(
        objects.objects()[0]
            .part_matrix(0)
            .unwrap()
            .transform_point3(Vec3::X * 2.0),
        old[1]
    );
    objects.advance(0, 1.0).unwrap();
    assert_eq!(
        objects.objects()[0].part_rotation(0).unwrap().angle,
        f64::from(angle)
    );
    close(
        objects.collision_triangles(0).next().unwrap()[1],
        Vec3::new(1.0, 3.0, -12.0),
    );

    assert_eq!(objects.link(7, 51, 2, resolve).unwrap(), 2);
    let effect = objects.drain_effect_starts().next().unwrap();
    assert_eq!(effect.object, 1);
    assert_eq!(effect.effect, "effects/seed.csfx");
    assert_eq!(effect.position, Vec3::new(0.0, 5.0, -1.0));
    assert_eq!(objects.collision_triangles(1).count(), 6);
    objects.unlink(7, 50);
    assert!(objects.objects()[1].is_visible());
    objects.unlink(7, 51);
    assert!(!objects.objects()[1].is_visible());
    assert_eq!(objects.objects()[0].part_rotation(0).unwrap().angle, 0.0);
    assert_eq!(objects.objects()[1].link_state(), 11);
    assert_eq!(objects.collision_triangles(0).next().unwrap(), old);

    assert_eq!(objects.link(7, 52, 2, |_, _| None).unwrap(), 2);
    assert!(objects.objects()[1].is_visible());
    assert_eq!(objects.drain_effect_starts().count(), 0);
}
