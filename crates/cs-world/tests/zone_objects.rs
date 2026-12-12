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
    zone::{ObjectMotion, PartRotation, PartTarget, PlacedObjects},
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

/// Collects the fields of each warning logged while it is the thread's subscriber, as `name=value` text.
#[derive(Default)]
struct Warnings(std::sync::Mutex<Vec<String>>);

struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={value:?} ", field.name()));
    }
}

impl tracing::Subscriber for Warnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::WARN
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Event 7 links a movable kind-3 placement whose shape has a single part and a movable kind-1 placement with the
/// three-part fixture shape, with `kind3` and `kind1` as their motions. Links entity 50 in state 1 three times and
/// advances both placements well past their targets; returns the logged warnings and each placement's part rotations.
fn link_gate_motions(kind3: &[PartTarget], kind1: &[PartTarget]) -> (Vec<String>, [Vec<PartRotation>; 2]) {
    let mut fixture = fixture::builder(false);
    fixture.document_mut().animations.clear();
    let shape = ShapeAsset::from_slice(&finish_glb(fixture).unwrap()).unwrap();
    let mut single = fixture::builder(false);
    single.document_mut().animations.clear();
    // The root keeps its first part node and the collision node only.
    single.document_mut().nodes[0].children = vec![1, 4];
    let single = ShapeAsset::from_slice(&finish_glb(single).unwrap()).unwrap();
    assert_eq!(single.parts().len(), 1);
    assert_eq!(shape.parts().len(), 3);

    let mut zone = Zone::from_slice(ZONE).unwrap();
    zone.shapes.push("shapes/single.csshape".to_owned());
    let single_index = u32::try_from(zone.shapes.len() - 1).unwrap();
    for (object, kind) in zone.objects.iter_mut().zip([3, 1]) {
        object.event_id = 7;
        object.event_kind = kind;
        object.flags.movable = true;
        object.flags.server_owned = false;
    }
    zone.objects[0].shape = single_index;
    let mut objects = PlacedObjects::new(&zone, |id| {
        Some(if id == "shapes/single.csshape" {
            &single
        } else {
            &shape
        })
    })
    .unwrap();
    let warnings = std::sync::Arc::new(Warnings::default());
    tracing::subscriber::with_default(warnings.clone(), || {
        for _ in 0..3 {
            let linked = objects.link(7, 50, 1, |kind, state| {
                assert_eq!(state, 1);
                Some(ObjectMotion {
                    visible: true,
                    rate: 1.0,
                    parts: if kind == 3 { kind3 } else { kind1 },
                })
            });
            assert_eq!(linked.unwrap(), 2);
        }
        for _ in 0..10 {
            objects.advance(0, 0.25).unwrap();
            objects.advance(1, 0.25).unwrap();
        }
    });
    let parts = [0, 1].map(|index| {
        let object = &objects.objects()[index];
        assert_eq!(object.link().map(|link| (link.entity, link.state)), Some((50, 1)));
        assert!(object.is_visible());
        (0..4).map_while(|part| object.part_rotation(part)).collect()
    });
    let warnings = warnings.0.lock().unwrap().clone();
    (warnings, parts)
}

fn target(part: usize, axis: Vec3, angle: f32) -> PartTarget {
    PartTarget { part, axis, angle }
}

fn turned(axis: Vec3, angle: f32) -> PartRotation {
    PartRotation {
        axis,
        angle: f64::from(angle),
        target: f64::from(angle),
        rate: 1.0,
    }
}

// ZON-033 with NQP-013: a motion row naming parts 0 and 1 links a movable placement whose shape has one part. Part 0
// turns, part 1 is skipped with one warning however often the link repeats, and the placement's link and the other
// placement under the same event ID still apply.
#[test]
fn zon_033_a_motion_part_past_the_shapes_parts_is_skipped_and_logged_once() {
    let kind3 = [target(0, Vec3::X, 0.785), target(1, Vec3::X, -0.785)];
    let kind1 = [target(1, Vec3::Z, -0.5)];
    let (warnings, [single, other]) = link_gate_motions(&kind3, &kind1);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    for field in ["event_id=7 ", "object=0 ", "event_kind=3 ", "state=1 ", "part=1 "] {
        assert!(warnings[0].contains(field), "{field} in {}", warnings[0]);
    }
    assert_eq!(single, [turned(Vec3::X, 0.785)]);
    assert_eq!(
        other,
        [
            PartRotation::default(),
            turned(Vec3::Z, -0.5),
            PartRotation::default()
        ]
    );
}

/// The zone fixture's two placements, both linked by event 7 (kinds 3 and 1), movable, shown from the start, and
/// with the three-part fixture shape.
fn movable_fixture() -> (ShapeAsset, Zone) {
    let mut fixture = fixture::builder(false);
    fixture.document_mut().animations.clear();
    let shape = ShapeAsset::from_slice(&finish_glb(fixture).unwrap()).unwrap();
    assert_eq!(shape.parts().len(), 3);
    let mut zone = Zone::from_slice(ZONE).unwrap();
    for (object, kind) in zone.objects.iter_mut().zip([3, 1]) {
        object.event_id = 7;
        object.event_kind = kind;
        object.flags.movable = true;
        object.flags.server_owned = false;
    }
    (shape, zone)
}

fn rotations(objects: &PlacedObjects<'_>, index: usize) -> Vec<PartRotation> {
    let object = &objects.objects()[index];
    (0..4).map_while(|part| object.part_rotation(part)).collect()
}

fn moving(axis: Vec3, angle: f64, target: f64, rate: f64) -> PartRotation {
    PartRotation {
        axis,
        angle,
        target,
        rate,
    }
}

// ZON-033 with NQP-013 (Q-1744): the new state's row lists part 0 only. Part 0 takes the new target and rate; part 1,
// half-way to its old target, keeps its angle, target and rate and goes on turning, and part 2 stays at angle 0.
#[test]
fn zon_033_a_part_the_new_states_row_does_not_list_keeps_its_rotation_state() {
    let (shape, zone) = movable_fixture();
    let mut objects = PlacedObjects::new(&zone, |_| Some(&shape)).unwrap();
    let closed = [target(0, Vec3::X, 1.0), target(1, Vec3::Z, -1.0)];
    let open = [target(0, Vec3::Y, 0.5)];
    let resolve = |_, state| {
        Some(ObjectMotion {
            visible: true,
            rate: if state == 1 { 1.0 } else { 2.0 },
            parts: if state == 1 { &closed[..] } else { &open[..] },
        })
    };
    assert_eq!(objects.link(7, 50, 1, resolve).unwrap(), 2);
    objects.advance(0, 0.25).unwrap();
    let half_way = moving(Vec3::Z, -0.25, -1.0, 1.0);
    assert_eq!(rotations(&objects, 0)[1], half_way);

    assert_eq!(objects.link(7, 50, 2, resolve).unwrap(), 2);
    assert_eq!(
        rotations(&objects, 0),
        [moving(Vec3::Y, 0.25, 0.5, 2.0), half_way, PartRotation::default()]
    );
    objects.advance(0, 1.0).unwrap();
    assert_eq!(
        rotations(&objects, 0),
        [
            moving(Vec3::Y, 0.5, 0.5, 2.0),
            moving(Vec3::Z, -1.0, -1.0, 1.0),
            PartRotation::default()
        ]
    );
}

// ZON-033 with NQP-013 (Q-1744): the new state has no row. The link takes the new state and the object stays shown,
// and every part keeps its angle, target and rate, so a part still turning reaches its old target.
#[test]
fn zon_033_a_state_without_a_row_keeps_every_part_as_it_is() {
    let (shape, zone) = movable_fixture();
    let mut objects = PlacedObjects::new(&zone, |_| Some(&shape)).unwrap();
    let closed = [target(0, Vec3::X, 1.0), target(2, Vec3::Y, 0.25)];
    let resolve = |_, state| {
        (state == 1).then_some(ObjectMotion {
            visible: true,
            rate: 1.0,
            parts: &closed,
        })
    };
    objects.link(7, 50, 1, resolve).unwrap();
    objects.advance(0, 0.5).unwrap();
    let before = [
        moving(Vec3::X, 0.5, 1.0, 1.0),
        PartRotation::default(),
        moving(Vec3::Y, 0.25, 0.25, 1.0),
    ];
    assert_eq!(rotations(&objects, 0), before);

    objects.link(7, 50, 2, resolve).unwrap();
    let object = &objects.objects()[0];
    assert_eq!(object.link().map(|link| (link.entity, link.state)), Some((50, 2)));
    assert!(object.is_visible());
    assert_eq!(rotations(&objects, 0), before);
    objects.advance(0, 1.0).unwrap();
    assert_eq!(rotations(&objects, 0)[0], moving(Vec3::X, 1.0, 1.0, 1.0));

    // ZON-032: releasing the link returns the object to its initial state.
    objects.unlink(7, 50);
    assert_eq!(rotations(&objects, 0), [PartRotation::default(); 3]);
}

// ZON-033: rows with a bad rate are rejected at load (NQP-013), but a caller passing a motion with one, or with a
// target that has a non-finite angle or a zero axis, gets no error and no panic; those targets set nothing.
#[test]
fn zon_033_an_invalid_motion_from_a_caller_sets_no_part() {
    let (shape, zone) = movable_fixture();
    let mut objects = PlacedObjects::new(&zone, |_| Some(&shape)).unwrap();
    let start = [target(0, Vec3::X, 1.0)];
    objects
        .link(7, 50, 1, |_, _| {
            Some(ObjectMotion {
                visible: true,
                rate: 1.0,
                parts: &start,
            })
        })
        .unwrap();
    objects.advance(0, 0.5).unwrap();
    let before = rotations(&objects, 0);
    let all = [target(0, Vec3::Y, 0.25), target(1, Vec3::Z, 0.5)];
    let bad_targets = [target(0, Vec3::ZERO, 0.25), target(1, Vec3::Z, f32::NAN)];
    let warnings = std::sync::Arc::new(Warnings::default());
    tracing::subscriber::with_default(warnings.clone(), || {
        for (state, rate, parts) in [
            (2, 0.0, &all[..]),
            (3, -1.0, &all[..]),
            (4, f32::NAN, &all[..]),
            (5, f32::INFINITY, &all[..]),
            (6, 1.0, &bad_targets[..]),
        ] {
            let linked = objects.link(7, 50, state, |_, _| {
                Some(ObjectMotion {
                    visible: true,
                    rate,
                    parts,
                })
            });
            assert_eq!(linked.unwrap(), 2, "state {state}");
            assert_eq!(rotations(&objects, 0), before, "state {state}");
        }
        objects.advance(0, 0.25).unwrap();
    });
    assert!(warnings.0.lock().unwrap().is_empty());
    assert_eq!(rotations(&objects, 0)[0], moving(Vec3::X, 0.75, 1.0, 1.0));
}
