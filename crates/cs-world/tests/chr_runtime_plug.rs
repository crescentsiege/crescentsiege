use std::f32::consts::FRAC_PI_2;

use cs_formats::character::clips::{Clip, ClipEvent, EventKind};
use cs_formats::character::plug::{JointRef, Plug, Trail};
use cs_formats::character::skeleton::{IDENTITY, JointTransform, Mat4, local_matrix, transform_point};
use cs_world::character_runtime::plug::{TrailSettings, trail_vertices, world_matrix};
use proptest::prelude::*;

// T-CHR-04
#[test]
fn t_chr_04_plug_follows_the_current_joint_through_placement() {
    let mut plug = Plug::new("props/sword.glb", JointRef::Index(1));
    plug.offset = [1.0, 2.0, 3.0];
    plug.scale = [2.0, 3.0, 4.0];
    plug.rotation = [0.0, 0.0, 1.0, 0.0];
    let hand = [
        0.0, 0.0, -1.0, 0.0, // +X rotates to -Z
        0.0, 1.0, 0.0, 0.0, // +Y stays +Y
        1.0, 0.0, 0.0, 0.0, // +Z rotates to +X
        5.0, 6.0, 7.0, 1.0,
    ];
    let placement = local_matrix(
        &JointTransform {
            translation: [7.0, 8.0, 9.0],
            scale: [2.0, 3.0, 4.0],
            ..JointTransform::IDENTITY
        },
        false,
    );
    let mut pose = [IDENTITY, hand];
    let point = [0.0, 1.0, 0.0];
    let world = world_matrix(&plug, 1, &pose, &placement).unwrap();
    assert_eq!(transform_point(&world, point), [41.0, 35.0, 29.0]);

    pose[1][12] += 3.0;
    let world = world_matrix(&plug, 1, &pose, &placement).unwrap();
    assert_eq!(transform_point(&world, point), [47.0, 35.0, 29.0]);
    assert_eq!(world_matrix(&plug, 2, &pose, &placement), None);
}

fn swing() -> (Plug, Clip) {
    let mut plug = Plug::new("props/sword.glb", JointRef::Index(1));
    plug.offset = [0.0, 0.5, 0.0];
    plug.scale = [1.0, 2.0, 1.0];
    plug.trail = Some(Trail {
        steps: 8,
        point_a: 0.5,
        point_b: 1.5,
        colour: [255, 130, 63, 191],
    });
    let mut clip = Clip::new("swing", 2.0, 6.0);
    clip.events = [
        (EventKind::TrailEnd, 5.0),
        (EventKind::TrailStart, 3.5),
        (EventKind::TrailStart, 1.0),
        (EventKind::TrailEnd, 2.5),
    ]
    .map(|(kind, frame)| ClipEvent { kind, frame })
    .to_vec();
    (plug, clip)
}

fn sample_swing(frame: f32, joint: usize) -> Option<Mat4> {
    if joint != 1 {
        return None;
    }
    let (sin, cos) = ((frame - 2.0) * FRAC_PI_2).sin_cos();
    Some([
        cos, sin, 0.0, 0.0, -sin, cos, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, frame, 0.0, 3.0, 1.0,
    ])
}

// T-CHR-04
#[test]
fn t_chr_04_eight_step_swing_has_the_expected_vertices_and_colours() {
    let (plug, clip) = swing();
    let mut frames = Vec::new();
    let vertices = trail_vertices(&plug, 1, &clip, 4.0, TrailSettings::default(), |frame, joint| {
        frames.push(frame);
        sample_swing(frame, joint)
    })
    .unwrap();
    assert_eq!(vertices.len(), 16);
    assert_eq!(frames.len(), 8);

    let expected_frames = [4.0, 11.0 / 3.0, 10.0 / 3.0, 3.0, 8.0 / 3.0, 7.0 / 3.0, 2.0, 2.0];
    let expected_positions = [
        [4.0, -2.0],
        [4.0, -4.0],
        [8.0 / 3.0, -3.0_f32.sqrt()],
        [5.0 / 3.0, -2.0 * 3.0_f32.sqrt()],
        [10.0 / 3.0 - 3.0_f32.sqrt(), -1.0],
        [10.0 / 3.0 - 2.0 * 3.0_f32.sqrt(), -2.0],
        [1.0, 0.0],
        [-1.0, 0.0],
        [8.0 / 3.0 - 3.0_f32.sqrt(), 1.0],
        [8.0 / 3.0 - 2.0 * 3.0_f32.sqrt(), 2.0],
        [4.0 / 3.0, 3.0_f32.sqrt()],
        [1.0 / 3.0, 2.0 * 3.0_f32.sqrt()],
        [2.0, 2.0],
        [2.0, 4.0],
        [2.0, 2.0],
        [2.0, 4.0],
    ];
    let expected_colours = [
        [63, 32, 15],
        [255, 130, 63],
        [55, 28, 13],
        [223, 113, 55],
        [47, 24, 11],
        [191, 97, 47],
        [39, 20, 9],
        [159, 81, 39],
        [31, 16, 7],
        [127, 65, 31],
        [23, 12, 5],
        [95, 48, 23],
        [15, 8, 3],
        [63, 32, 15],
        [7, 4, 1],
        [31, 16, 7],
    ];
    for (frame, expected) in frames.into_iter().zip(expected_frames) {
        assert!((frame - expected).abs() < 1e-6);
    }
    for ((vertex, [x, y]), [r, g, b]) in vertices.iter().zip(expected_positions).zip(expected_colours) {
        for (actual, expected) in vertex.position.into_iter().zip([x, y, 3.0]) {
            assert!((actual - expected).abs() < 1e-5);
        }
        assert_eq!(vertex.colour, [r, g, b, 191]);
    }
}

#[test]
fn t_chr_04_only_complete_active_windows_and_drawable_trails_are_sampled() {
    let (mut plug, mut clip) = swing();
    let settings = TrailSettings::default();
    for frame in [2.1, 3.49, 5.0, 6.5, f32::NAN] {
        assert!(trail_vertices(&plug, 1, &clip, frame, settings, |_, _| unreachable!()).is_none());
    }
    assert!(trail_vertices(&plug, 1, &clip, 3.5, settings, sample_swing).is_some());
    assert!(trail_vertices(&plug, 2, &clip, 4.0, settings, sample_swing).is_none());
    let mut calls = 0;
    let missing_sample = trail_vertices(&plug, 1, &clip, 4.0, settings, |_, _| {
        calls += 1;
        (calls <= 2).then_some(IDENTITY)
    });
    assert!(missing_sample.is_none());
    assert_eq!(calls, 3);

    plug.trail.as_mut().unwrap().steps = 1;
    assert!(trail_vertices(&plug, 1, &clip, 4.0, settings, |_, _| unreachable!()).is_none());
    plug.trail.as_mut().unwrap().steps = 8;
    clip.events.remove(0);
    assert!(trail_vertices(&plug, 1, &clip, 4.0, settings, |_, _| unreachable!()).is_none());
}

proptest! {
    #[test]
    fn trail_resampling_is_deterministic(
        frame in 3.5_f32..5.0,
        step_frames in 0.001_f32..5.0,
        steps in 2_u32..=256,
        colour in any::<[u8; 4]>(),
        inner_divisor in 1_u32..=64,
    ) {
        let (mut plug, clip) = swing();
        let trail = plug.trail.as_mut().unwrap();
        trail.steps = steps;
        trail.colour = colour;
        let settings = TrailSettings { step_frames, inner_divisor };
        let first = trail_vertices(&plug, 1, &clip, frame, settings, sample_swing).unwrap();
        let second = trail_vertices(&plug, 1, &clip, frame, settings, sample_swing).unwrap();
        prop_assert_eq!(first.len(), steps as usize * 2);
        for (a, b) in first.iter().zip(&second) {
            prop_assert_eq!(a.position.map(f32::to_bits), b.position.map(f32::to_bits));
            prop_assert_eq!(a.colour, b.colour);
        }
    }
}
