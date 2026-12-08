//! T-CHR-02 (CHR-010, CHR-011, CHR-013): a synthetic timeline with evenly spaced keys at 15 and 30 per
//! second samples exactly at key times and between them, and at both ends; events fire once per pass, at
//! the right update, and not when outside the clip. Also the timeline writer's determinism and round
//! trip, the skeleton structure check and the refusals of the timeline reader.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::character::clips::{Clip, ClipEvent, EventKind};
use cs_formats::character::skeleton::{IDENTITY, Joint, JointTransform, Skeleton};
use cs_formats::character::timeline::{
    self, Channel, ChannelKeys, ChannelPath, Sample, Timeline, TimelineError, TimelineNode, sample,
    sample_channel, sample_pose, sample_pose_into, slerp,
};
use cs_formats::character::{AnimationInfo, validate_animation};
use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::{CS_TIMELINE, Gltf, Interpolation, write_glb};

const FRAME_RATE: f32 = 30.0;

fn skeleton() -> Skeleton {
    let j = |name: &str, parent, y: f32| Joint {
        name: Some(name.into()),
        parent,
        rest: JointTransform {
            translation: [0.0, y, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
        scale_in_parent_space: false,
        inverse_bind: IDENTITY,
    };
    Skeleton::new(vec![
        j("root", None, 0.0),
        j("arm", Some(0), 1.0),
        j("hand", Some(1), 0.5),
    ])
    .unwrap()
}

/// A rotation of `deg` degrees about y.
fn yaw(deg: f32) -> [f32; 4] {
    let h = deg.to_radians() * 0.5;
    [0.0, h.sin(), 0.0, h.cos()]
}

/// Root translation keyed at 15 per second (5 keys over 4/15 s = 8 frames); arm rotation at 30 per second
/// (9 keys, 10° apart); arm scale searched, starting after time 0.
fn channels() -> Vec<Channel> {
    vec![
        Channel {
            node: 0,
            times: (0..5).map(|i| i as f32 / 15.0).collect(),
            keys: ChannelKeys::Translation((0..5).map(|i| [i as f32, (i * i) as f32, -(i as f32)]).collect()),
            keys_per_second: Some(15.0),
        },
        Channel {
            node: 1,
            times: (0..9).map(|i| i as f32 / 30.0).collect(),
            keys: ChannelKeys::Rotation((0..9).map(|i| yaw(10.0 * i as f32)).collect()),
            keys_per_second: Some(30.0),
        },
        Channel {
            node: 1,
            times: vec![0.1, 0.2],
            keys: ChannelKeys::Scale(vec![[1.0, 1.0, 1.0], [3.0, 2.0, 1.0]]),
            keys_per_second: None,
        },
    ]
}

fn timeline() -> Timeline {
    Timeline::for_skeleton(&skeleton(), FRAME_RATE, channels()).unwrap()
}

fn close(a: &[f32], b: &[f32], tol: f32) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
}

/// Same rotation (either sign).
fn same_rotation(a: [f32; 4], b: [f32; 4]) -> bool {
    let dot: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    (dot.abs() - 1.0).abs() < 1e-6
}

#[test]
fn t_chr_02_keys_at_15_per_second() {
    let tl = Timeline::from_slice(&timeline().to_glb().unwrap()).unwrap();
    assert_eq!(tl.frame_rate(), FRAME_RATE);
    // At key times (key i is frame 2i): exactly the key.
    for i in 0..5 {
        let s = sample(&tl, 0, 2.0 * i as f32);
        assert_eq!(
            s.translation,
            Some([i as f32, (i * i) as f32, -(i as f32)]),
            "key {i}"
        );
        assert_eq!((s.rotation, s.scale), (None, None));
    }
    // Between keys: linear. Frame 1 is half-way from key 0 to key 1, frame 4.5 a quarter from 2 to 3.
    assert_eq!(sample(&tl, 0, 1.0).translation, Some([0.5, 0.5, -0.5]));
    let t = sample(&tl, 0, 4.5).translation.unwrap();
    assert!(close(&t, &[2.25, 4.0 + 5.0 * 0.25, -2.25], 1e-6));
    // Before the first key (frame < 0): no value. After the last key (frame 8): the last value.
    assert_eq!(sample(&tl, 0, -0.01).translation, None);
    assert_eq!(sample(&tl, 0, 8.0).translation, Some([4.0, 16.0, -4.0]));
    assert_eq!(sample(&tl, 0, 1000.0).translation, Some([4.0, 16.0, -4.0]));
    assert_eq!(sample(&tl, 0, f32::INFINITY).translation, Some([4.0, 16.0, -4.0]));
    assert_eq!(sample(&tl, 0, f32::NAN).translation, None);
}

#[test]
fn t_chr_02_keys_at_30_per_second() {
    let tl = timeline();
    // Key i is frame i.
    for i in 0..9 {
        let r = sample(&tl, 1, i as f32).rotation.unwrap();
        assert!(same_rotation(r, yaw(10.0 * i as f32)), "key {i}");
    }
    // Between keys: spherical, so the angle moves linearly: frame 2.5 is 25°, frame 6.2 is 62°.
    assert!(same_rotation(sample(&tl, 1, 2.5).rotation.unwrap(), yaw(25.0)));
    assert!(same_rotation(sample(&tl, 1, 6.2).rotation.unwrap(), yaw(62.0)));
    assert_eq!(sample(&tl, 1, -1.0).rotation, None);
    assert!(same_rotation(sample(&tl, 1, 9.5).rotation.unwrap(), yaw(80.0)));
    // Unit length out.
    let r = sample(&tl, 1, 3.3).rotation.unwrap();
    assert!((r.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-6);
}

#[test]
fn t_chr_02_holds_last_value_from_the_stored_end_of_an_even_channel() {
    let tl = Timeline::for_skeleton(
        &skeleton(),
        FRAME_RATE,
        vec![Channel {
            node: 0,
            times: vec![0.0, 0.033_25],
            keys: ChannelKeys::Translation(vec![[0.0; 3], [10.0, 0.0, 0.0]]),
            keys_per_second: Some(30.0),
        }],
    )
    .unwrap();
    let end = tl.length_frames();
    let past_end = end + 0.0015;
    assert!(past_end < 1.0); // The declared spacing places the last key at frame 1.
    for frame in [end, past_end] {
        assert_eq!(sample(&tl, 0, frame).translation, Some([10.0, 0.0, 0.0]));
    }
}

#[test]
fn t_chr_02_evenly_spaced_matches_searched_keys() {
    // The arithmetic lookup of keys_per_second gives what searching the key times gives.
    let even = timeline();
    let searched_channels: Vec<Channel> = channels()
        .into_iter()
        .map(|c| Channel {
            keys_per_second: None,
            ..c
        })
        .collect();
    let searched = Timeline::for_skeleton(&skeleton(), FRAME_RATE, searched_channels).unwrap();
    for step in -10..=200 {
        let f = step as f32 * 0.05;
        for node in 0..3 {
            let (a, b) = (sample(&even, node, f), sample(&searched, node, f));
            assert_eq!(a.translation.is_some(), b.translation.is_some(), "frame {f}");
            if let (Some(x), Some(y)) = (a.translation, b.translation) {
                assert!(close(&x, &y, 1e-4), "frame {f}: {x:?} vs {y:?}");
            }
            if let (Some(x), Some(y)) = (a.rotation, b.rotation) {
                assert!(close(&x, &y, 1e-5), "frame {f}");
            }
        }
    }
}

#[test]
fn t_chr_02_searched_channel_and_pose() {
    let tl = timeline();
    let skel = skeleton();
    tl.check_skeleton(&skel).unwrap();
    // Scale keys at 0.1 s (frame 3) and 0.2 s (frame 6).
    assert_eq!(sample(&tl, 1, 2.9).scale, None);
    assert_eq!(sample(&tl, 1, 3.0).scale, Some([1.0, 1.0, 1.0]));
    assert!(close(&sample(&tl, 1, 4.5).scale.unwrap(), &[2.0, 1.5, 1.0], 1e-5));
    assert_eq!(sample(&tl, 1, 7.0).scale, Some([3.0, 2.0, 1.0]));

    // The pose: rest values where nothing is sampled (the hand has no channels; the arm's scale before
    // frame 3).
    let pose = sample_pose(&tl, &skel, 1.0);
    assert_eq!(pose[0].translation, [0.5, 0.5, -0.5]);
    assert_eq!(pose[0].rotation, [0.0, 0.0, 0.0, 1.0]);
    assert!(same_rotation(pose[1].rotation, yaw(10.0)));
    assert_eq!(pose[1].translation, [0.0, 1.0, 0.0]);
    assert_eq!(pose[1].scale, [1.0; 3]);
    assert_eq!(pose[2], skel.joints()[2].rest);

    // sample_pose_into keeps the previous value of a component without a value (CHR-011).
    let mut prev = sample_pose(&tl, &skel, 7.0);
    assert_eq!(prev[1].scale, [3.0, 2.0, 1.0]);
    sample_pose_into(&tl, &skel, 1.0, &mut prev);
    assert_eq!(prev[1].scale, [3.0, 2.0, 1.0]);
    assert_eq!(prev[0].translation, [0.5, 0.5, -0.5]);

    // Joint matrices follow from the pose.
    let m = skel.pose_matrices(&sample_pose(&tl, &skel, 8.0));
    let hand = cs_formats::character::skeleton::transform_point(&m[2], [0.0; 3]);
    assert!(close(&hand, &[4.0, 16.0 + 1.0 + 0.5 * 2.0, -4.0], 1e-5));
}

#[test]
fn slerp_takes_the_shortest_arc_and_normalises() {
    let a = yaw(0.0);
    let b = yaw(90.0);
    let neg_b = b.map(|v| -v);
    assert!(close(&slerp(a, b, 0.5), &slerp(a, neg_b, 0.5), 1e-6));
    assert!(same_rotation(slerp(a, b, 0.5), yaw(45.0)));
    // Not unit length, or all zero (no rotation), before use (CHR-003).
    assert!(same_rotation(
        slerp(a.map(|v| v * 3.0), b.map(|v| v * 0.5), 0.5),
        yaw(45.0)
    ));
    assert!(same_rotation(slerp([0.0; 4], b, 0.5), yaw(45.0)));
    let c = Channel {
        node: 0,
        times: vec![0.0, 1.0],
        keys: ChannelKeys::Rotation(vec![[0.0; 4], [0.0, 0.0, 0.0, 2.0]]),
        keys_per_second: None,
    };
    assert_eq!(
        sample_channel(&c, 30.0, 0.0),
        Some(Sample::Rotation([0.0, 0.0, 0.0, 1.0]))
    );
}

/// Advances a clip as the main controller does without holds or blends (ANI-004, `wrap`) and collects the
/// events fired on each update (CHR-013).
fn run(clip: &Clip, updates: usize, dt: f32) -> Vec<(usize, EventKind)> {
    let mut frame = clip.start;
    let mut fired = Vec::new();
    for u in 0..updates {
        let previous = frame;
        frame += clip.rate * dt;
        if frame > clip.end {
            frame -= clip.end - clip.start;
        }
        fired.extend(clip.fired_events(previous, frame).map(|e| (u, e.kind)));
    }
    fired
}

#[test]
fn t_chr_02_events_fire_once_per_pass() {
    let mut clip = Clip::new("swing", 2.0, 8.0);
    clip.rate = 30.0;
    clip.events = vec![
        ClipEvent {
            kind: EventKind::Hit0,
            frame: 5.0,
        },
        ClipEvent {
            kind: EventKind::Sound0,
            frame: 8.0,
        },
        ClipEvent {
            kind: EventKind::Hit1,
            frame: 9.0, // outside the clip: never fires
        },
        ClipEvent {
            kind: EventKind::Sound1,
            frame: 1.0, // outside the clip: never fires
        },
    ];
    // 0.75 frames per update; a pass is 6 frames, so 8 updates per pass. Frames after update u: 2.75,
    // 3.5, 4.25, 5.0 (hit0, u = 3), 5.75, 6.5, 7.25, 8.0 (sound0, u = 7), then 2.75 again (wrap).
    let fired = run(&clip, 24, 0.75 / 30.0);
    assert_eq!(
        fired,
        vec![
            (3, EventKind::Hit0),
            (7, EventKind::Sound0),
            (11, EventKind::Hit0),
            (15, EventKind::Sound0),
            (19, EventKind::Hit0),
            (23, EventKind::Sound0),
        ]
    );
    // The rule itself: previous below, current at or above; a backwards move fires nothing.
    assert_eq!(clip.fired_events(4.9, 5.0).count(), 1);
    assert_eq!(clip.fired_events(5.0, 5.5).count(), 0);
    assert_eq!(clip.fired_events(8.0, 2.75).count(), 0);
    assert_eq!(clip.fired_events(0.0, 100.0).count(), 2);
    // A clip whose end precedes its start still bounds its events.
    let mut rev = clip.clone();
    (rev.start, rev.end) = (8.0, 2.0);
    assert_eq!(rev.fired_events(0.0, 100.0).count(), 2);
}

#[test]
fn writer_is_deterministic_and_round_trips() {
    let tl = timeline();
    let a = tl.to_glb().unwrap();
    assert_eq!(a, tl.to_glb().unwrap());
    let back = Timeline::from_slice(&a).unwrap();
    assert_eq!(back, tl);
    assert_eq!(back.to_glb().unwrap(), a);
    let info = timeline::validate(&a).unwrap();
    assert_eq!(
        (info.format_version, info.nodes, info.channels, info.keys),
        (1, 3, 3, 16)
    );
    assert!((info.length_frames - 8.0).abs() < 1e-4);
    assert!(matches!(validate_animation(&a), Ok(AnimationInfo::Timeline(_))));
    // Channels share an input accessor when their key times are identical.
    let shared = Timeline::for_skeleton(
        &skeleton(),
        24.0,
        vec![
            Channel {
                node: 2,
                times: vec![0.0, 0.5],
                keys: ChannelKeys::Translation(vec![[0.0; 3], [1.0; 3]]),
                keys_per_second: Some(2.0),
            },
            Channel {
                node: 2,
                times: vec![0.0, 0.5],
                keys: ChannelKeys::Rotation(vec![yaw(0.0), yaw(30.0)]),
                keys_per_second: Some(2.0),
            },
        ],
    )
    .unwrap();
    let bytes = shared.to_glb().unwrap();
    let g = Gltf::from_slice(&bytes).unwrap();
    let s = &g.document().animations[0].samplers;
    assert_eq!(s[0].input, s[1].input);
    assert_eq!(Timeline::from_slice(&bytes).unwrap(), shared);
    assert_eq!(shared.channel(2, ChannelPath::Rotation).unwrap().keys.len(), 2);
}

#[test]
fn default_frame_rate_is_30() {
    let g = Gltf::from_slice(&timeline().to_glb().unwrap()).unwrap();
    let mut doc = g.document().clone();
    doc.animations[0].extensions.clear();
    let bin = g.bin()[..doc.buffers[0].byte_length as usize].to_vec();
    let tl = Timeline::from_slice(&write_glb(&doc, &bin).unwrap()).unwrap();
    assert_eq!(tl.frame_rate(), timeline::DEFAULT_FRAME_RATE);
    // A different frame rate rescales frames: at 15 frames per second, frame 1 is key 1 of a 15/s channel.
    let tl15 = Timeline::for_skeleton(&skeleton(), 15.0, channels()).unwrap();
    assert_eq!(sample(&tl15, 0, 1.0).translation, Some([1.0, 1.0, -1.0]));
    assert!((tl15.length_frames() - 4.0).abs() < 1e-5);
}

#[test]
fn structure_check() {
    let tl = timeline();
    let other = Skeleton::new(vec![
        Joint {
            name: None,
            parent: None,
            rest: JointTransform::IDENTITY,
            scale_in_parent_space: false,
            inverse_bind: IDENTITY,
        };
        3
    ])
    .unwrap();
    let e = tl.check_skeleton(&other).unwrap_err().to_string();
    assert!(e.contains("children"), "{e}");
    let two = Skeleton::new(skeleton().joints()[..2].to_vec()).unwrap();
    let e = tl.check_skeleton(&two).unwrap_err().to_string();
    assert!(e.contains("same structure"), "{e}");
}

fn expect_invalid(r: Result<Timeline, TimelineError>, needle: &str) {
    match r {
        Err(e @ TimelineError::Invalid { .. }) => {
            let msg = e.to_string();
            assert!(msg.contains(needle), "`{msg}` does not mention `{needle}`");
        }
        other => panic!("expected a timeline rule error mentioning `{needle}`, got {other:?}"),
    }
}

#[test]
fn new_refuses_broken_timelines() {
    let nodes = || vec![TimelineNode::default(); 2];
    let ch = |node, times: Vec<f32>, kps| Channel {
        node,
        keys: ChannelKeys::Scale(vec![[1.0; 3]; times.len()]),
        times,
        keys_per_second: kps,
    };
    let ok = || ch(0, vec![0.0, 0.5], None);
    Timeline::new(nodes(), 30.0, vec![ok()]).unwrap();
    expect_invalid(Timeline::new(vec![], 30.0, vec![ok()]), "nodes");
    expect_invalid(Timeline::new(nodes(), 0.0, vec![ok()]), "frame_rate");
    expect_invalid(Timeline::new(nodes(), f32::NAN, vec![ok()]), "frame_rate");
    expect_invalid(Timeline::new(nodes(), 2000.0, vec![ok()]), "frame_rate");
    expect_invalid(Timeline::new(nodes(), 30.0, vec![]), "channels");
    expect_invalid(Timeline::new(nodes(), 30.0, vec![ok(), ok()]), "already has");
    expect_invalid(
        Timeline::new(nodes(), 30.0, vec![ch(2, vec![0.0], None)]),
        "does not exist",
    );
    expect_invalid(Timeline::new(nodes(), 30.0, vec![ch(0, vec![], None)]), "keys");
    expect_invalid(
        Timeline::new(nodes(), 30.0, vec![ch(0, vec![0.5, 0.5], None)]),
        "does not increase",
    );
    expect_invalid(
        Timeline::new(nodes(), 30.0, vec![ch(0, vec![-0.5, 0.5], None)]),
        "from 0",
    );
    expect_invalid(
        Timeline::new(nodes(), 30.0, vec![ch(0, vec![0.0, f32::INFINITY], None)]),
        "from 0",
    );
    expect_invalid(
        Timeline::new(nodes(), 30.0, vec![ch(0, vec![0.0, 0.1], Some(15.0))]),
        "keys_per_second",
    );
    expect_invalid(
        Timeline::new(nodes(), 30.0, vec![ch(0, vec![0.1, 0.2], Some(10.0))]),
        "keys_per_second",
    );
    expect_invalid(
        Timeline::new(nodes(), 30.0, vec![ch(0, vec![0.0], Some(0.0))]),
        "keys_per_second",
    );
    let mut c = ok();
    c.keys = ChannelKeys::Scale(vec![[1.0; 3]]);
    expect_invalid(Timeline::new(nodes(), 30.0, vec![c]), "key values");
    let mut c = ok();
    c.keys = ChannelKeys::Scale(vec![[1.0; 3], [f32::NAN, 1.0, 1.0]]);
    expect_invalid(Timeline::new(nodes(), 30.0, vec![c]), "finite");
    let cyclic = vec![
        TimelineNode {
            name: None,
            children: vec![1],
        },
        TimelineNode {
            name: None,
            children: vec![0],
        },
    ];
    expect_invalid(Timeline::new(cyclic, 30.0, vec![ok()]), "cycle");
    let two_parents = vec![
        TimelineNode {
            name: None,
            children: vec![2],
        },
        TimelineNode {
            name: None,
            children: vec![2],
        },
        TimelineNode::default(),
    ];
    expect_invalid(Timeline::new(two_parents, 30.0, vec![ok()]), "two parents");
}

/// Reads a valid timeline file, lets `edit` change its document, and writes it again.
fn edited(edit: impl FnOnce(&mut cs_formats::gltf::Document)) -> Vec<u8> {
    let g = Gltf::from_slice(&timeline().to_glb().unwrap()).unwrap();
    let mut doc = g.document().clone();
    edit(&mut doc);
    let bin = g.bin()[..doc.buffers[0].byte_length as usize].to_vec();
    write_glb(&doc, &bin).unwrap()
}

#[test]
fn reader_refuses_files_that_break_the_rules() {
    Timeline::from_slice(&edited(|_| {})).unwrap();
    expect_invalid(
        Timeline::from_slice(&edited(|d| {
            let a = d.animations[0].clone();
            d.animations.push(a);
        })),
        "exactly one animation",
    );
    expect_invalid(
        Timeline::from_slice(&edited(|d| {
            d.animations[0].samplers[0].interpolation = Interpolation::Step
        })),
        "LINEAR",
    );
    expect_invalid(
        Timeline::from_slice(&edited(|d| {
            let mut o = Object::new();
            o.insert("keys_per_second".into(), Value::float(10.0));
            d.animations[0].samplers[0]
                .extensions
                .insert(CS_TIMELINE.into(), Value::Object(o));
        })),
        "keys_per_second",
    );
    expect_invalid(
        Timeline::from_slice(&edited(|d| {
            let mut o = Object::new();
            o.insert("frame_rate".into(), Value::float(30.0));
            o.insert("speed".into(), Value::float(1.0));
            d.animations[0]
                .extensions
                .insert(CS_TIMELINE.into(), Value::Object(o));
        })),
        "unknown field `speed`",
    );
    expect_invalid(
        Timeline::from_slice(&edited(|d| {
            let mut o = Object::new();
            o.insert("frame_rate".into(), Value::string("fast"));
            d.animations[0]
                .extensions
                .insert(CS_TIMELINE.into(), Value::Object(o));
        })),
        "must be a number",
    );
    expect_invalid(
        Timeline::from_slice(&edited(|d| {
            let mut o = Object::new();
            o.insert("frame_rate".into(), Value::float(-1.0));
            d.animations[0]
                .extensions
                .insert(CS_TIMELINE.into(), Value::Object(o));
        })),
        "frame_rate",
    );
    // CS_timeline must be an object (the shared layer or the timeline reader refuses it).
    assert!(
        Timeline::from_slice(&edited(|d| {
            d.animations[0]
                .extensions
                .insert(CS_TIMELINE.into(), Value::Bool(true));
        }))
        .is_err()
    );
    expect_invalid(
        Timeline::from_slice(&edited(|d| d.nodes[1].matrix = Some(IDENTITY))),
        "no matrix",
    );
    // A skeleton is not a timeline, and a timeline is not a skeleton.
    expect_invalid(
        Timeline::from_slice(&skeleton().to_glb().unwrap()),
        "exactly one animation",
    );
    assert!(Skeleton::from_slice(&timeline().to_glb().unwrap()).is_err());
    assert!(matches!(
        Timeline::from_slice(b"not a glb"),
        Err(TimelineError::Gltf(_))
    ));
}

#[test]
fn t_chr_02_key_times_hit_exactly_at_other_frame_rates() {
    // At 24 frames per second a 30-per-second key i lies at frame 0.8 i, which f32 cannot hold exactly:
    // the key is still sampled exactly.
    let tl = Timeline::for_skeleton(&skeleton(), 24.0, channels()).unwrap();
    for i in 0..9 {
        let f = 0.8 * i as f32;
        assert_eq!(
            sample(&tl, 1, f).rotation,
            Some(cs_formats::character::skeleton::normalize_rotation(yaw(
                10.0 * i as f32
            )))
        );
    }
    // Searched keys too: the scale key at 0.1 s is frame 2.4.
    assert_eq!(sample(&tl, 1, 2.4).scale, Some([1.0, 1.0, 1.0]));
}
