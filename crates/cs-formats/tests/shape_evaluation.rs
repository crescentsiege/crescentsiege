#![cfg(test)]

#[path = "../fuzz/fuzz_targets/shape_seed.rs"]
mod fixture;

use cs_formats::mesh::collision::CollisionKind;
use cs_formats::mesh::{FrameClock, Pass, Target, TextureSource};
use cs_formats::shape::{
    self, CullSettings, CullView, EvaluationError, FaceAxis, PartBehavior, ShapeAsset, ShapeSphereScale,
    Sway, SwayState, Transform,
};

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 5e-6, "{a} != {b}");
}

fn point(a: [f64; 3], b: [f64; 3]) {
    for (a, b) in a.into_iter().zip(b) {
        close(a, b);
    }
}

fn subtract([x, y, z]: [f64; 3], [a, b, c]: [f64; 3]) -> [f64; 3] {
    [x - a, y - b, z - c]
}

fn shape() -> ShapeAsset {
    ShapeAsset::from_slice(&shape::finish_glb(fixture::builder(false)).unwrap()).unwrap()
}

#[test]
fn t_mesh_042_selected_local_axis_faces_camera_and_sway_preserves_signs() {
    let default_shape = shape();
    assert_eq!(default_shape.parts()[1].face_axis, FaceAxis::PlusZ);
    let mut builder = fixture::builder(false);
    let nodes = &mut builder.document_mut().nodes;
    nodes[2].extensions.insert(
        cs_formats::gltf::CS_PART.into(),
        PartBehavior {
            face_camera_y: true,
            sway: None,
        }
        .to_json_with_face_axis(FaceAxis::MinusZ),
    );
    let angles = [0.4, -0.6, -0.8];
    nodes[3].extensions.insert(
        cs_formats::gltf::CS_PART.into(),
        PartBehavior {
            sway: Some(Sway {
                angles,
                retarget_max: 3.0,
            }),
            ..PartBehavior::default()
        }
        .to_json(),
    );
    let shape = ShapeAsset::from_slice(&shape::finish_glb(builder).unwrap()).unwrap();
    assert_eq!(shape.parts()[1].face_axis, FaceAxis::MinusZ);
    assert_eq!(shape.parts()[2].behavior.sway.unwrap().angles, angles);
    let pose = shape
        .evaluate(0.0, Transform::default(), [20.0, 2.0, 0.0], |_| 0.5)
        .unwrap();
    let billboard = pose.parts()[1].matrix;
    point(billboard.transform_point([0., 0., 0.]), [12.0, 0.0, 0.0]);
    point(billboard.transform_point([0., 0., -1.]), [13.0, 0.0, 0.0]);

    let sway = pose.parts()[2].matrix;
    let [x, y, z] = angles.map(|angle| f64::from(angle) * 0.5);
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    point(
        subtract(sway.transform_point([0., 1., 0.]), sway.transform_point([0.; 3])),
        [cz * sy * sx - sz * cx, sz * sy * sx + cz * cx, cy * sx],
    );
}

#[test]
fn mesh_045_distance_follows_keyed_root_under_identity_placement() {
    let shape = shape();
    let view = CullView {
        far_distance: 11.0,
        vertical_fov: 1.0,
        frustum: &[],
    };
    let settings = CullSettings {
        shape_far_factor: 0.0,
        ..CullSettings::default()
    };
    for (time, expected) in [(0.0, true), (1.0, false), (2.0, true)] {
        let pose = shape
            .evaluate(time, Transform::default(), [0.0; 3], |_| 0.0)
            .unwrap();
        assert_eq!(!pose.visible_parts(view, settings).unwrap().is_empty(), expected);
    }
}

#[test]
fn mesh_045_frustum_sphere_can_use_the_root_y_scale() {
    let placement = Transform {
        scale: [3.0, 0.25, 1.0],
        ..Transform::default()
    };
    let pose = shape().evaluate(0.0, placement, [0.0; 3], |_| 0.0).unwrap();
    let plane = [[1.0, 0.0, 0.0, -39.0]];
    let view = CullView {
        far_distance: 80.0,
        vertical_fov: 1.0,
        frustum: &plane,
    };
    let max = CullSettings::default();
    let y = CullSettings {
        shape_sphere_scale: ShapeSphereScale::Y,
        ..max
    };
    close(pose.frustum_radius(max), 6.0 * 6.0_f64.sqrt());
    close(pose.frustum_radius(y), 0.5 * 6.0_f64.sqrt());
    assert!(pose.shape_visible(view, max).unwrap());
    assert!(!pose.shape_visible(view, y).unwrap());
    assert!(
        pose.shape_visible(
            view,
            CullSettings {
                never_culled: true,
                ..y
            }
        )
        .unwrap()
    );
}

#[test]
fn mesh_041_unpivoted_collision_child_follows_placed_animated_root() {
    let mut builder = fixture::builder(false);
    builder.document_mut().nodes[4].translation = None;
    let shape = ShapeAsset::from_slice(&shape::finish_glb(builder).unwrap()).unwrap();
    let placement = Transform {
        translation: [3.0, 5.0, 7.0],
        ..Transform::default()
    };
    let collision = shape.collision(CollisionKind::Solid).unwrap();
    for (time, expected) in [(0.0, [13.0, 5.0, 7.0]), (1.0, [15.0, 7.0, 7.0])] {
        let pose = shape.evaluate(time, placement, [0.0; 3], |_| 0.0).unwrap();
        assert_eq!(collision.world_matrix(&pose), pose.root_matrix());
        point(collision.world_matrix(&pose).transform_point([0.0; 3]), expected);
    }
}

#[test]
fn t_zon_081_flight_replaces_root_translation_and_rotation_but_keeps_keyed_scale() {
    let shape = shape();
    let placement = Transform {
        translation: [3.0, 5.0, 7.0],
        rotation: [0.0, 1.0, 0.0, 0.0],
        ..Transform::default()
    };
    for (time, scale) in [(0.0, 1.0), (1.0, 2.0), (1.75, 3.0)] {
        let pose = shape
            .evaluate_with_root_placement(time, placement, [0.0; 3], |_| 0.0)
            .unwrap();
        let matrix = pose.parts()[0].matrix;
        point(matrix.transform_point([0.0; 3]), [3.0, 5.0, 7.0]);
        point(matrix.transform_point([1.0, 0.0, 0.0]), [3.0 - scale, 5.0, 7.0]);
        point(matrix.transform_point([0.0, 0.0, 1.0]), [3.0, 5.0, 6.0]);
    }
}

#[test] // T-MESH-05: root animation, plain parts, billboards and XYZ sway.
fn t_mesh_05_world_transforms() {
    let shape = shape();
    assert_eq!(shape.animation().unwrap().duration(), 2.0);
    assert_eq!(shape.bind_transform().translation, [-5., -6., -7.]);
    assert_eq!(shape.root_at(0.0).unwrap().scale, [1., 1., 1.]);
    assert_eq!(shape.root_at(1.0).unwrap().scale, [2., 1., 1.]);
    assert_eq!(shape.root_at(1.75).unwrap().scale, [3., 1., 1.]);
    assert_eq!(shape.root_at(2.0).unwrap(), shape.root_at(0.0).unwrap());
    assert_eq!(shape.root_at(-1.0).unwrap(), shape.root_at(1.0).unwrap());
    assert_eq!(shape.root_at(5.0).unwrap(), shape.root_at(1.0).unwrap());
    let quarter = shape.root_at(0.5).unwrap().matrix().unwrap();
    point(
        quarter.transform_point([0., 0., 1.]),
        [11.5, 1., 3.0_f64.sqrt() / 2.],
    );

    let placement = Transform {
        translation: [1., 2., 3.],
        ..Transform::default()
    };
    let front = [15., 7., 20.];
    let t = 1.0;
    let pose = shape
        .evaluate(t, placement, front, |part| {
            assert_eq!(part, 2);
            0.5
        })
        .unwrap();
    let sqrt3 = 3.0_f64.sqrt();
    let sin60 = sqrt3 / 2.0;
    assert_eq!(pose.parts().len(), 3);
    close(pose.largest_scale(), 2.0);
    point(pose.root_matrix().transform_point([0.; 3]), [13., 4., 3.]);
    point(
        pose.parts()[0].matrix.transform_point([1., 1., 1.]),
        [14. + sin60, 5., 3.5 - sqrt3],
    );

    let matrix = pose.parts()[1].matrix;
    let pivot = matrix.transform_point([0.; 3]);
    point(pivot, [15., 4., 3. - 2. * sqrt3]);
    point(
        subtract(matrix.transform_point([0., 0., 1.]), pivot),
        [0., 0., 1.],
    );
    point(
        subtract(matrix.transform_point([1., 0., 0.]), pivot),
        [2., 0., 0.],
    );

    let rear = shape
        .evaluate(t, placement, [15., -8., -20.], |_| 0.5)
        .unwrap()
        .parts()[1]
        .matrix;
    point(rear.transform_point([0.; 3]), pivot);
    point(subtract(rear.transform_point([0., 0., 1.]), pivot), [0., 0., -1.]);

    let side = shape
        .evaluate(0., Transform::default(), [20., 2., 0.], |_| 0.)
        .unwrap()
        .parts()[1]
        .matrix;
    point(side.transform_point([0., 0., 1.]), [13., 0., 0.]);
    let above = shape
        .evaluate(0., Transform::default(), [12., 2., 0.], |_| 0.)
        .unwrap()
        .parts()[1]
        .matrix;
    point(above.transform_point([0., 0., 1.]), [12., 0., 1.]);

    let sway = pose.parts()[2].matrix;
    let pivot = sway.transform_point([0.; 3]);
    point(pivot, [13. + sqrt3, 4., 4.]);
    point(subtract(sway.transform_point([0., 1., 0.]), pivot), [0., 1., 0.]);
    point(
        subtract(sway.transform_point([1., 0., 0.]), pivot),
        [-sin60, 0., -0.5],
    );

    assert_eq!(shape.bounds().min, [0., 0., 0.]);
    assert_eq!(shape.bounds().max, [4., 2., 2.]);
    point(pose.bounds_center(), [15. + sin60, 5., 3.5 - 2. * sqrt3]);
    let solid = shape.collision(CollisionKind::Solid).unwrap();
    let climb = shape.collision(CollisionKind::Climb).unwrap();
    assert_eq!(solid.node, 4);
    assert_eq!(climb.node, 5);
    assert_eq!(
        shape.collision_mesh(climb.mesh).unwrap().kind,
        CollisionKind::Climb
    );
    point(
        solid.world_matrix(&pose).transform_point([0.; 3]),
        [113., 4., 3. - 100. * sqrt3],
    );
    assert_eq!(climb.world_matrix(&pose), pose.root_matrix());
}

/// A seeded source of random words for sway (SplitMix64 from `seed`).
fn words(mut seed: u64) -> impl FnMut() -> u64 {
    move || {
        seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

#[test] // T-MESH-05: seeded retargets and frame-dependent motion.
fn t_mesh_05_sway_clock() {
    let shape = shape();
    let sway = shape.parts()[2].behavior.sway.unwrap();
    assert_eq!(sway.retarget_max, 3.0);
    let initial = SwayState::new();
    let mut random = words(0);
    let first_interval = 3. * 0.8833108082136426;
    let first_target = 0.43152799704850997;
    let second_interval = 3. * 0.026433771592597743;
    let second_target = 0.9708819781538285;
    let before = sway.advance(initial, first_interval - 0.5, &mut random).unwrap();
    assert_eq!(before.factor(), 0.0);
    let at = sway.advance(before, 0.5, &mut random).unwrap();
    close(at.target(), first_target);
    close(at.factor(), 0.0);
    let after = sway.advance(at, 0.025, &mut random).unwrap();
    close(after.factor(), first_target * 0.025);
    let next = sway.advance(after, 0.025, &mut random).unwrap();
    close(
        next.factor(),
        after.factor() + (first_target - after.factor()) * 0.025,
    );

    let across = sway
        .advance(initial, first_interval + second_interval + 0.1, &mut words(0))
        .unwrap();
    let at_boundary = second_interval * first_target;
    close(across.target(), second_target);
    close(across.factor(), at_boundary + 0.1 * (second_target - at_boundary));

    let pose = shape
        .evaluate(0., Transform::default(), [0.; 3], |_| after.factor())
        .unwrap();
    let angle = std::f64::consts::PI * after.factor();
    let (s, c) = angle.sin_cos();
    let tip = pose.parts()[2].matrix.transform_point([1., 0., 0.]);
    point(tip, [10. + c * c, s * c, 2. - s]);

    let zero = Sway {
        retarget_max: 0.0,
        ..sway
    };
    let snapped = zero.advance(initial, 1.25, &mut words(0)).unwrap();
    assert_eq!(snapped.factor(), snapped.target());
    let mut untouched = words(0);
    assert_eq!(zero.advance(initial, 0., &mut untouched).unwrap(), initial);
    assert_eq!(untouched(), words(0)(), "no elapsed time draws nothing");
    assert_eq!(
        sway.advance(initial, -1.0, &mut words(0)),
        Err(EvaluationError::Sway)
    );
    assert_eq!(
        sway.advance(initial, f64::MAX, &mut words(0)),
        Err(EvaluationError::SwayIntervals)
    );
    for retarget_max in [-1.0, f32::INFINITY, f32::NAN] {
        let bad = Sway { retarget_max, ..sway };
        assert_eq!(
            bad.advance(initial, 1.0, &mut words(0)),
            Err(EvaluationError::Sway),
            "retarget_max {retarget_max}"
        );
    }
    let bad = Sway {
        angles: [0.0, f32::NAN, 0.0],
        ..sway
    };
    assert_eq!(
        bad.advance(initial, 1.0, &mut words(0)),
        Err(EvaluationError::Sway)
    );
}

#[test] // T-MESH-05: culling, progressive detail and material texture frames.
fn t_mesh_05_culling_detail_and_frame_textures() {
    let shape = shape();
    let pose = shape
        .evaluate(0., Transform::default(), [10., 0., 10.], |_| 0.)
        .unwrap();
    let frustum = [[2., 0., 0., -26.]];
    let centered = CullView {
        far_distance: 10.,
        vertical_fov: 1.,
        frustum: &[],
    };
    let view = CullView {
        frustum: &frustum,
        ..centered
    };
    let defaults = CullSettings::default();
    let all = pose.visible_parts(centered, defaults).unwrap();
    assert_eq!(all.len(), 3);
    close(f64::from(all[0].detail), 102.0_f64.sqrt());

    let progressive = shape.mesh_asset().meshes()[shape.parts()[0].mesh].primitives[0]
        .progressive
        .as_ref()
        .unwrap();
    // 4 + trunc(-1 × 0.505) = 4 (the scaled difference truncates toward zero, 51a §4.3).
    assert_eq!(progressive.target(all[0].detail), Target::Count(4));
    let visible = pose.visible_parts(view, defaults).unwrap();
    assert_eq!(visible.iter().map(|p| p.part).collect::<Vec<_>>(), [1]);

    let tight = CullSettings {
        shape_sphere_factor: 0.,
        ..defaults
    };
    assert!(pose.visible_parts(view, tight).unwrap().is_empty());
    let bypass = CullSettings {
        never_culled: true,
        ..tight
    };
    assert_eq!(pose.visible_parts(view, bypass).unwrap(), visible);
    assert!(
        pose.visible_parts(
            CullView {
                far_distance: 1.,
                ..view
            },
            bypass
        )
        .unwrap()
        .is_empty()
    );
    let no_padding = CullSettings {
        shape_far_factor: 0.,
        ..defaults
    };
    assert_eq!(pose.visible_parts(centered, no_padding).unwrap(), all);
    assert!(
        pose.visible_parts(
            CullView {
                far_distance: 9.9,
                ..centered
            },
            no_padding
        )
        .unwrap()
        .is_empty()
    );

    let scaled = shape
        .evaluate(
            0.,
            Transform {
                scale: [2., 2., 2.],
                ..Transform::default()
            },
            [20., 0., 10.],
            |_| 0.,
        )
        .unwrap();
    let visible = scaled.visible_parts(centered, defaults).unwrap();
    close(f64::from(visible[0].detail), 108.0_f64.sqrt() / 2.);
    close(scaled.parts()[0].radius, 2. * 2.0_f64.sqrt());

    let material = &shape.mesh_asset().materials()[shape.parts()[0].material];
    assert_eq!(material.pass(), Pass::Opaque);
    let TextureSource::Frames { frames, fps } = &material.texture else {
        panic!("expected frame textures");
    };
    let mut clock = FrameClock::default();
    for (elapsed, expected) in [
        (0.125, Some("textures/a.ktx2")),
        (0.25, None),
        (0.125, Some("textures/c.ktx2")),
        (0.375, Some("textures/a.ktx2")),
    ] {
        clock.advance(elapsed, *fps, frames.len());
        assert_eq!(frames[clock.frame()].as_deref(), expected);
    }
}
