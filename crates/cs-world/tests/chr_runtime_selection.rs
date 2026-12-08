use cs_formats::character::descriptor::{CharacterSet, LodThresholds, parse};
use cs_formats::character::part::{PartData, PartJoint, PartPrimitive};
use cs_formats::character::skeleton::{IDENTITY, Joint, JointTransform, Mat4, Skeleton, transform_point};
use cs_formats::mesh::Indices;
use cs_world::character_runtime::layers::{PoseLengthMismatch, apply_layers};
use cs_world::character_runtime::lod::{Culling, LodInput, LodPass, part_primitives, select_lod};

const CHARACTER: &[u8] = br#"
skeleton = "figures/figure.skel.glb"
timeline = "figures/figure.timeline.glb"
clips = "figures/figure.csclips"

[parts]
boots = "figures/boots.part.glb"
coat = "figures/coat.part.glb"

[layers]
lower = { first = 1, last = 2 }
upper = { first = "shoulder", last = "hand" }
"#;

// T-CHR-06
#[test]
fn t_chr_06_lod_thresholds_apply_to_distance_crowding_and_detail() {
    let mut character = parse(CHARACTER).unwrap();
    let profile = LodThresholds::new(vec![
        vec![1.0, 3.0, 6.0, 12.0],
        vec![0.5, 2.0, 4.0, 8.0],
        vec![0.25, 1.0, 2.0, 4.0],
    ])
    .unwrap();
    let mut input = LodInput {
        vertical_fov: 0.5,
        distance: 0.0,
        horizontal_scale: 0.5,
        radius: 2.0,
    };
    let draw = |nearby, reduced_detail| LodPass::Draw {
        nearby,
        reduced_detail,
    };
    let cases = [
        (0.0, [Some(0), Some(0), Some(0)]),
        (0.25, [Some(0), Some(0), Some(1)]),
        (0.5, [Some(0), Some(1), Some(1)]),
        (1.0, [Some(1), Some(1), Some(2)]),
        (2.0, [Some(1), Some(2), Some(3)]),
        (3.0, [Some(2), Some(2), Some(3)]),
        (4.0, [Some(2), Some(3), None]),
        (6.0, [Some(3), Some(3), None]),
        (8.0, [Some(3), None, None]),
        (12.0, [None, None, None]),
    ];
    for (value, [a, b, c]) in cases {
        input.distance = value * 2.0;
        for (pass, expected) in [
            (LodPass::Update, a),
            (draw(0, false), a),
            (draw(4, false), a),
            (draw(5, false), b),
            (draw(9, false), b),
            (draw(10, false), c),
            (draw(15, false), c),
            (draw(usize::MAX, false), c),
            (draw(0, true), b),
            (draw(5, true), c),
            (draw(usize::MAX, true), c),
        ] {
            let selection = select_lod(&character, &profile, &[5, 10, 15], pass, input);
            assert_eq!(
                selection.map(|lod| lod.index),
                expected,
                "value {value}, {pass:?}"
            );
            if let Some(lod) = selection {
                assert_eq!(lod.value, value);
            }
        }
    }
    input.distance = 2.0;
    character.lod = Some(LodThresholds::new(vec![vec![0.2, 0.4]]).unwrap());
    assert_eq!(
        select_lod(&character, &profile, &[], LodPass::Update, input),
        None
    );
    input.distance = 0.2;
    assert_eq!(
        select_lod(&character, &profile, &[], draw(0, true), input)
            .unwrap()
            .index,
        0
    );
    assert_eq!(
        select_lod(
            &character,
            &profile,
            &[],
            LodPass::Update,
            LodInput { radius: 0.0, ..input }
        ),
        None
    );
}

// CHR-051 (Q-1587): the own entity uses row 0 whatever the crowding, one LOD finer with
// `lod.own_finer` 1, and LOD 4 − 1 where a remote character matches no threshold.
#[test]
fn chr_051_own_entity_is_drawn_finer_with_row_zero_at_any_crowding() {
    let character = parse(CHARACTER).unwrap();
    // Synthetic thresholds shaped like a four-row table; v = distance with these inputs.
    let profile = LodThresholds::new(vec![
        vec![6.0, 18.0, 32.0, 128.0],
        vec![4.0, 12.0, 21.0, 85.0],
        vec![2.5, 8.0, 14.0, 56.0],
        vec![1.5, 5.0, 9.5, 38.0],
    ])
    .unwrap();
    let crowding = [30, 60, 100];
    let at = |distance| LodInput {
        vertical_fov: 1.0,
        distance,
        horizontal_scale: 1.0,
        radius: 1.0,
    };
    let lod =
        |pass, distance| select_lod(&character, &profile, &crowding, pass, at(distance)).map(|lod| lod.index);
    let crowded = LodPass::Draw {
        nearby: 60,
        reduced_detail: false,
    };
    let own = LodPass::Own { finer: 1 };
    assert_eq!(lod(crowded, 10.0), Some(2));
    assert_eq!(lod(own, 10.0), Some(0));
    assert_eq!(lod(own, 3.0), Some(0));
    assert_eq!(lod(own, 20.0), Some(1));
    assert_eq!(lod(crowded, 200.0), None);
    assert_eq!(lod(own, 200.0), Some(3));
    assert_eq!(lod(LodPass::Own { finer: 3 }, 200.0), Some(1));
    assert_eq!(lod(LodPass::Own { finer: 0 }, 20.0), Some(2));
    assert_eq!(lod(LodPass::Own { finer: 0 }, 200.0), None);
    assert_eq!(
        select_lod(&character, &profile, &crowding, own, at(200.0)).map(|lod| lod.value),
        Some(200.0)
    );
}

// GST-091 step 4 (Q-1588): the frustum test without the far-plane distance test.
#[test]
fn gst_091_frustum_test_ignores_the_far_plane_distance() {
    let culling = Culling::default();
    let position = [1.0, 3.0, 4.0];
    let mut spheres = Vec::new();
    assert!(culling.in_frustum(position, 2.0, |centre, radius| {
        spheres.push((centre, radius));
        centre[1] > position[1]
    }));
    assert_eq!(spheres, [(position, 8.0), ([1.0, 4.8, 4.0], 8.0)]);
    assert!(!culling.is_visible(position, 1000.0, 2.0, 20.0, |_, _| true));
    assert!(culling.in_frustum(position, 2.0, |_, _| true));
    assert!(!culling.in_frustum(position, 2.0, |_, _| false));
    assert!(!culling.in_frustum(position, 0.0, |_, _| true));
}

#[test]
fn t_chr_06_visibility_uses_the_extended_far_plane_and_both_spheres() {
    let culling = Culling::default();
    let position = [1.0, 3.0, 4.0];
    let mut spheres = Vec::new();
    assert!(culling.is_visible(position, 24.0, 2.0, 20.0, |centre, radius| {
        spheres.push((centre, radius));
        centre[1] > position[1]
    }));
    assert_eq!(spheres, [(position, 8.0), ([1.0, 4.8, 4.0], 8.0)]);
    assert!(!culling.is_visible(position, 24.01, 2.0, 20.0, |_, _| unreachable!()));
    assert!(!culling.is_visible(position, 24.0, 2.0, 20.0, |_, _| false));

    let profile = Culling {
        far_radius_factor: 1.0,
        sphere_radius_factor: 0.25,
        sphere_radius_margin: 0.75,
        upper_sphere_height: 2.25,
    };
    let mut tested = Vec::new();
    assert!(!profile.is_visible(position, 22.0, 2.0, 20.0, |centre, radius| {
        tested.push((centre, radius));
        false
    }));
    assert_eq!(tested, [(position, 1.25), ([1.0, 5.25, 4.0], 1.25)]);
}

fn translation(x: f32) -> Mat4 {
    let mut result = IDENTITY;
    result[12] = x;
    result
}

fn triangle(joints: [u16; 4], weights: [f32; 4]) -> PartPrimitive {
    PartPrimitive::new(
        vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        vec![joints; 3],
        vec![weights; 3],
        0,
    )
}

#[allow(clippy::indexing_slicing)] // Synthetic parts have three vertices and valid joint indices.
fn first_vertex_x(primitive: &PartPrimitive, skin: &[Mat4]) -> f32 {
    primitive
        .influences(0)
        .map(|(joint, weight)| weight * transform_point(&skin[usize::from(joint)], primitive.positions[0])[0])
        .sum()
}

// T-CHR-06
#[test]
fn t_chr_06_layers_replace_inclusive_joint_ranges_and_drive_the_weighted_parts() {
    let names = ["root", "leg", "foot", "shoulder", "hand", "accessory"];
    let skeleton = Skeleton::new(
        names
            .into_iter()
            .enumerate()
            .map(|(i, name)| Joint {
                name: Some(name.into()),
                parent: (i > 0).then_some(0),
                rest: JointTransform::IDENTITY,
                scale_in_parent_space: false,
                inverse_bind: IDENTITY,
            })
            .collect(),
    )
    .unwrap();
    let character = parse(CHARACTER).unwrap();
    let report = CharacterSet::new(&character, &skeleton).check();
    assert!(report.is_ok());
    assert_eq!(report.lower, Some(1..=2));
    assert_eq!(report.upper, Some(3..=4));

    let mut current = [-10.0, -11.0, -12.0, -13.0, -14.0, -15.0].map(translation);
    let main = [10.0, 11.0, 12.0, 13.0, 14.0, 15.0].map(translation);
    let upper = [20.0, 21.0, 22.0, 23.0, 24.0, 25.0].map(translation);
    apply_layers(&report, &mut current, &main, Some(&upper)).unwrap();
    let expected = [10.0, 11.0, 12.0, 23.0, 24.0, -15.0].map(translation);
    assert_eq!(current, expected);

    let part_joints: Vec<_> = skeleton
        .joints()
        .iter()
        .map(|joint| PartJoint {
            name: joint.name.clone(),
            parent: joint.parent,
            inverse_bind_matrix: joint.inverse_bind,
        })
        .collect();
    let mut boots = PartData::new(part_joints.clone());
    boots.lods[1] = Some(vec![triangle([2, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])]);
    let mut coat = PartData::new(part_joints);
    let mut empty = triangle([3, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]);
    empty.indices = Indices::U16(vec![]);
    coat.lods[0] = Some(vec![empty]);
    coat.lods[1] = Some(vec![
        triangle([4, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        triangle([1, 3, 5, 0], [0.25, 0.5, 0.25, 0.0]),
    ]);
    coat.lods[2] = Some(vec![]);
    let skin = skeleton.skin_matrices(&current);
    assert_eq!(
        part_primitives(&boots, 1)
            .map(|p| first_vertex_x(p, &skin))
            .collect::<Vec<_>>(),
        [12.0]
    );
    assert_eq!(
        part_primitives(&coat, 1)
            .map(|p| first_vertex_x(p, &skin))
            .collect::<Vec<_>>(),
        [24.0, 10.5]
    );
    assert_eq!(part_primitives(&boots, 0).count(), 0);
    for lod in [0, 2, 3, 4] {
        assert_eq!(part_primitives(&coat, lod).count(), 0);
    }

    assert_eq!(
        apply_layers(&report, &mut current, &main, Some(&upper[..5])),
        Err(PoseLengthMismatch)
    );
    assert_eq!(current, expected);
    apply_layers(&report, &mut current, &main, None).unwrap();
    assert_eq!(current, main);
}
