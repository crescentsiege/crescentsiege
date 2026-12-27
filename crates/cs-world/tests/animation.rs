#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use cs_formats::character::descriptor::{JointRange, Layers, LodThresholds};
use cs_formats::character::plug::JointRef;
use cs_formats::character::skeleton::IDENTITY;
use cs_formats::character::{
    Channel, ChannelKeys, Clip, ClipEvent, ClipTable, EventKind, Joint, JointTransform, LoopMode, Skeleton,
    Timeline,
};
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema};
use cs_world::animation::{
    Action, ActionBindings, ActionTarget, Animation, AnimationError, CharacterKind, Controller, ControllerId,
    DrawFrame, DrawStages, Opacity, Playback, Pose, SpeedLimits, StartOptions, TrailWindow, UpdateStages,
    UpperClosing, layers_for_skeleton, layers_from_profile, register_profile,
};
use glam::{Mat4, Quat, Vec3};
use proptest::prelude::*;

struct Assets {
    skeleton: Skeleton,
    timeline: Timeline,
    clips: ClipTable,
}

impl Assets {
    fn new(clips: Vec<Clip>) -> Self {
        let skeleton = Skeleton::new(
            ["root", "leg", "arm", "unmasked"]
                .into_iter()
                .enumerate()
                .map(|(index, name)| Joint {
                    name: Some(name.to_owned()),
                    parent: (index > 0).then_some(0),
                    rest: JointTransform::IDENTITY,
                    scale_in_parent_space: false,
                    inverse_bind: if index == 2 {
                        Mat4::from_translation(Vec3::NEG_Z).to_cols_array()
                    } else {
                        IDENTITY
                    },
                })
                .collect(),
        )
        .unwrap();

        let mut channels: Vec<_> = (0..4)
            .map(|node| Channel {
                node,
                times: vec![0.0, 64.0],
                keys: ChannelKeys::Translation(vec![[0.0; 3], [64.0, 0.0, 0.0]]),
                keys_per_second: None,
            })
            .collect();
        channels.extend([
            Channel {
                node: 0,
                times: vec![2.0, 10.0],
                keys: ChannelKeys::Rotation(vec![
                    Quat::IDENTITY.to_array(),
                    Quat::from_rotation_y(core::f32::consts::FRAC_PI_2).to_array(),
                ]),
                keys_per_second: None,
            },
            Channel {
                node: 0,
                times: vec![2.0, 10.0],
                keys: ChannelKeys::Scale(vec![[1.0; 3], [3.0; 3]]),
                keys_per_second: None,
            },
            Channel {
                node: 2,
                times: vec![10.0],
                keys: ChannelKeys::Scale(vec![[4.0; 3]]),
                keys_per_second: None,
            },
        ]);
        let timeline = Timeline::for_skeleton(&skeleton, 1.0, channels).unwrap();
        Self {
            skeleton,
            timeline,
            clips: ClipTable::new(clips).unwrap(),
        }
    }

    fn play(&self) -> Animation<'_> {
        Animation::new(
            &self.skeleton,
            &self.timeline,
            &self.clips,
            0,
            &Layers {
                lower: Some(JointRange {
                    first: JointRef::Index(1),
                    last: JointRef::Index(1),
                }),
                upper: Some(JointRange {
                    first: JointRef::Name("arm".into()),
                    last: JointRef::Name("arm".into()),
                }),
            },
            SpeedLimits::default(),
        )
        .unwrap()
    }
}

fn clip(name: &str, start: f32, end: f32, rate: f32) -> Clip {
    Clip {
        rate,
        ..Clip::new(name, start, end)
    }
}

fn step(seconds: f32) -> Playback {
    Playback::Step { seconds, speed: 1.0 }
}

fn tick(animation: &mut Animation<'_>, seconds: f32) {
    animation.advance(step(seconds)).unwrap();
}

fn no_blend() -> StartOptions {
    StartOptions {
        blend_time: Some(0.0),
        ..Default::default()
    }
}

#[test]
fn chr_012_empty_table_leaves_animation_in_the_rest_pose() {
    let assets = Assets::new(vec![]);
    let mut animation = assets.play();
    let rest = assets.skeleton.rest_pose();
    let joints = assets.skeleton.pose_matrices(&rest);
    let skin = assets.skeleton.skin_matrices(&joints);
    let joints = joints.iter().map(Mat4::from_cols_array).collect::<Vec<_>>();
    let skin = skin.iter().map(Mat4::from_cols_array).collect::<Vec<_>>();

    assert!(matches!(
        animation.start_main(0, StartOptions::default()),
        Err(AnimationError::ClipIndex(0))
    ));
    assert!(matches!(
        animation.start_upper(0, 0.0),
        Err(AnimationError::ClipIndex(0))
    ));
    animation.hold_last_frame().unwrap();
    let profile = profile("bindings = [\"player idle - 0 index:0\"]");
    let mut bindings = ActionBindings::from_profile(&profile).unwrap();
    let idle = Action {
        kind: CharacterKind::Player,
        name: "idle",
        weapon: None,
        variant: 0,
    };
    let outcome = animation
        .play_action(&mut bindings, idle, ActionTarget::Main(no_blend()))
        .unwrap();
    assert!(!outcome.started);
    assert!(!outcome.report_unknown);

    for playback in [step(0.0), step(5.0), Playback::PoseAt(10.0), step(1.0)] {
        animation.advance(playback).unwrap();
        assert_eq!(animation.main().clip, Controller::NO_CLIP);
        assert!(animation.upper().is_none());
        assert!(animation.events().is_empty());
        assert_eq!(animation.trail_window(), None);
        let pose = animation.pose();
        assert_eq!(pose.local(), rest);
        assert_eq!(pose.joint_matrices(), joints);
        assert_eq!(pose.skin_matrices(), skin);
    }
}

#[test]
fn t_chr_02_clip_playback_holds_the_last_key_past_the_timeline() {
    let assets = Assets::new(vec![Clip {
        events: vec![ClipEvent {
            kind: EventKind::Sound0,
            frame: 66.0,
        }],
        ..clip("long", 60.0, 70.0, 1.0)
    }]);
    let mut animation = assets.play();
    assert_eq!(animation.pose().local()[0].translation, [60.0, 0.0, 0.0]);
    tick(&mut animation, 4.0);
    let last_key = animation.pose().local().to_vec();
    assert_eq!(last_key[0].translation, [64.0, 0.0, 0.0]);
    tick(&mut animation, 2.0);
    assert_eq!(animation.main().frame, 66.0);
    assert_eq!(animation.events()[0].event.frame, 66.0);
    assert_eq!(animation.pose().local(), last_key);
    animation.hold_last_frame().unwrap();
    assert_eq!(animation.main().frame, 70.0);
    assert_eq!(animation.pose().local(), last_key);
}

#[test]
fn t_ani_01_main_clip_script() {
    let assets = Assets::new(vec![
        clip("cycle", 2.0, 6.0, 4.0),
        Clip {
            blend_time: 0.5,
            loop_mode: LoopMode::PauseBlend,
            ..clip("pause", 10.0, 12.0, 4.0)
        },
        clip("still", 5.0, 8.0, 0.0),
        clip("single", 6.0, 6.0, 4.0),
        clip("reversed", 8.0, 6.0, 4.0),
    ]);
    let mut a = assets.play();
    assert_eq!(a.main().previous_frame, 6.0);
    tick(&mut a, 0.75);
    assert_eq!(a.main().frame, 5.0);
    assert!(!a.start_main(0, StartOptions::default()).unwrap());
    tick(&mut a, 0.5);
    assert_eq!((a.main().previous_frame, a.main().frame), (5.0, 3.0));
    assert!(a.main().has_ended());
    assert!(a.main().looped_again());
    a.start_main(
        0,
        StartOptions {
            force: true,
            ..no_blend()
        },
    )
    .unwrap();
    assert_eq!((a.main().frame, a.main().loop_count), (2.0, 0));
    tick(&mut a, 3.0);
    assert_eq!((a.main().frame, a.main().loop_count), (10.0, 1));

    a.start_main(1, no_blend()).unwrap();
    tick(&mut a, 0.5);
    assert_eq!(a.main().frame, 12.0);
    assert!(!a.main().has_ended());
    tick(&mut a, 0.25);
    assert!(a.main().pausing);
    assert_eq!((a.main().frame, a.main().loop_count), (12.0, 1));
    tick(&mut a, 0.25);
    assert_eq!((a.main().frame, a.main().loop_count), (10.0, 0));
    let blend = a.main().blend.unwrap();
    assert_eq!((blend.source_frame, blend.weight()), (12.0, 0.5));
    assert!(!a.main().looped_again());
    tick(&mut a, 0.25);
    assert_eq!(a.main().blend.unwrap().weight(), 1.0);
    tick(&mut a, 0.25);
    assert_eq!(a.main().frame, 10.0);
    assert!(a.main().blend.is_none());
    assert!(!a.main().pausing);

    a.start_main(
        0,
        StartOptions {
            hold_time: 0.75,
            ..no_blend()
        },
    )
    .unwrap();
    tick(&mut a, 1.5);
    assert_eq!((a.main().frame, a.main().hold_time), (6.0, 0.0));
    assert_eq!(a.main().loop_count, 1);
    a.hold_last_frame().unwrap();
    assert!(a.main().once_and_hold);
    assert_eq!((a.main().frame, a.main().hold_time), (6.0, 1000.0));
    assert!(a.main().blend.is_none());
    tick(&mut a, 1001.0);
    assert_eq!((a.main().frame, a.main().hold_time), (6.0, 0.0));
    assert_eq!(a.main().loop_count, 2);
    tick(&mut a, 0.25);
    assert_eq!((a.main().frame, a.main().loop_count), (6.0, 3));

    for (index, frame, loops) in [(2, 5.0, 0), (3, 6.0, 1), (4, 8.0, 1)] {
        a.start_main(index, no_blend()).unwrap();
        tick(&mut a, 0.25);
        assert_eq!((a.main().frame, a.main().loop_count), (frame, loops));
        assert!(!a.main().looped_again());
    }
}

fn check_blend_pose(pose: &Pose, x: f32, scale: f32, angle: f32) {
    let root = pose.local()[0];
    assert_eq!(root.translation, [x, 0.0, 0.0]);
    assert_eq!(root.scale, [scale; 3]);
    let rotation = Quat::from_array(root.rotation);
    assert!(rotation.abs_diff_eq(Quat::from_rotation_y(angle), 1e-6));
    let joint = pose.joint_matrices()[2];
    assert_eq!(
        pose.skin_matrices()[2],
        joint * Mat4::from_translation(Vec3::NEG_Z)
    );
}

#[test]
fn t_ani_02_blends_freeze_frames_and_keep_components_without_both_samples() {
    let assets = Assets::new(vec![
        clip("first", 0.0, 4.0, 4.0),
        clip("second", 10.0, 14.0, 4.0),
    ]);
    let mut a = assets.play();
    tick(&mut a, 0.5);
    a.pose();
    a.start_main(
        1,
        StartOptions {
            blend_time: Some(0.5),
            ..no_blend()
        },
    )
    .unwrap();

    for (dt, x, scale, angle) in [
        (0.0, 2.0, 1.0, 0.0),
        (0.25, 6.0, 2.0, core::f32::consts::FRAC_PI_4),
        (0.25, 10.0, 3.0, core::f32::consts::FRAC_PI_2),
    ] {
        tick(&mut a, dt);
        assert_eq!(a.main().frame, 10.0);
        assert_eq!(a.main().blend.unwrap().weight(), (x - 2.0) / 8.0);
        let pose = a.pose();
        check_blend_pose(pose, x, scale, angle);
        assert_eq!(pose.local()[2].scale, [1.0; 3]);
    }
    tick(&mut a, 0.25);
    assert_eq!(a.main().frame, 10.0);
    assert_eq!(a.pose().local()[2].scale, [4.0; 3]);
    tick(&mut a, 0.25);
    assert_eq!(a.main().frame, 11.0);
}

/// SKC-051, ANI-004 (Q-2390): a rate scale multiplies only the clip's rate. The opening blend keeps its own 0.5 s
/// and the frame stands still in it, and then the frame moves at rate × scale. A speed factor would also have
/// shortened the blend. Starting a clip, a new upper clip and clearing the upper controller each set the scale back
/// to 1; a base change under an upper clip keeps the upper one's.
#[test]
fn skc_051_q_2390_a_rate_scale_stretches_the_frames_and_not_the_blend() {
    let assets = Assets::new(vec![
        clip("first", 0.0, 4.0, 4.0),
        Clip {
            blend_time: 0.5,
            ..clip("second", 10.0, 30.0, 4.0)
        },
    ]);
    let mut a = assets.play();
    a.start_main(1, StartOptions::default()).unwrap();
    a.set_rate_scale(ControllerId::Main, 2.0).unwrap();
    tick(&mut a, 0.25);
    assert_eq!(a.main().frame, 10.0);
    assert_eq!(
        a.main().blend.unwrap().weight(),
        0.5,
        "the blend runs at its own time"
    );
    tick(&mut a, 0.25);
    tick(&mut a, 0.25);
    assert_eq!(
        a.main().frame,
        10.0,
        "the tick that ends the blend does not advance the clip"
    );
    assert!(a.main().blend.is_none());
    tick(&mut a, 0.25);
    assert_eq!(a.main().frame, 12.0, "rate 4 × scale 2 × 0.25 s");
    assert_eq!(a.rate_scale(ControllerId::Main), 2.0);
    a.start_main(0, no_blend()).unwrap();
    assert_eq!(
        a.rate_scale(ControllerId::Main),
        1.0,
        "a new clip plays at its rate"
    );
    assert!(matches!(
        a.set_rate_scale(ControllerId::Main, f32::NAN),
        Err(AnimationError::Nonnegative("rate scale"))
    ));

    a.start_upper(1, 0.0).unwrap();
    a.set_rate_scale(ControllerId::Upper, 3.0).unwrap();
    a.start_base(0, no_blend()).unwrap();
    assert_eq!(
        a.rate_scale(ControllerId::Upper),
        3.0,
        "the base change keeps the upper clip's"
    );
    a.start_upper(1, 0.0).unwrap();
    assert_eq!(a.rate_scale(ControllerId::Upper), 1.0);
    a.set_rate_scale(ControllerId::Upper, 3.0).unwrap();
    a.clear_upper();
    assert_eq!(a.rate_scale(ControllerId::Upper), 1.0);
}

#[test]
fn t_ani_03_overlay_drives_its_range_and_blends_back_to_main() {
    let assets = Assets::new(vec![
        clip("walk", 0.0, 9.0, 2.0),
        Clip {
            blend_time: 0.5,
            ..clip("attack", 10.0, 14.0, 4.0)
        },
    ]);
    let mut a = assets.play();
    tick(&mut a, 1.0);
    let unmasked = a.pose().joint_matrices()[3];
    a.start_upper(1, 0.375).unwrap();
    assert_eq!(a.upper().unwrap().blend.unwrap().source_frame, 2.0);
    tick(&mut a, 0.25);
    let pose = a.pose();
    let x = |pose: &Pose, index: usize| pose.local()[index].translation[0];
    assert_eq!(
        (x(pose, 0), x(pose, 1), x(pose, 2), x(pose, 3)),
        (2.5, 2.5, 6.0, 2.0)
    );
    assert_eq!(pose.joint_matrices()[3], unmasked);
    tick(&mut a, 0.25);
    tick(&mut a, 0.25);
    tick(&mut a, 1.0);
    assert_eq!(a.upper().unwrap().frame, 14.0);
    tick(&mut a, 0.25);
    assert_eq!(a.upper().unwrap().hold_time, 0.125);
    assert!(!a.upper().unwrap().has_ended());
    tick(&mut a, 0.25);
    assert!(a.upper().unwrap().has_ended());
    assert_eq!(x(a.pose(), 2), 14.0);
    tick(&mut a, 0.25);
    assert_eq!(x(a.pose(), 2), 10.5);
    tick(&mut a, 0.25);
    assert_eq!(x(a.pose(), 2), 7.5);
    tick(&mut a, 0.25);
    assert!(a.upper().is_none());
    assert_eq!((x(a.pose(), 2), x(a.pose(), 3)), (8.0, 8.0));

    a.start_upper(1, 0.0).unwrap();
    assert!(!a.start_main(0, no_blend()).unwrap());
    assert!(a.upper().is_some());
    a.start_main(
        0,
        StartOptions {
            force: true,
            ..no_blend()
        },
    )
    .unwrap();
    assert!(a.upper().is_none());
}

/// ANI-022 (Q-2293): the closing of an upper-body clip. Under `hold` the upper range keeps the end frame's pose
/// for the clip's whole blend time while the main clip runs on, and takes the main controller's pose on the first
/// update after the controller is cleared; under `blend` (the default) it blends there from the end frame.
#[test]
fn t_ani_03_q_2293_the_upper_closing_holds_the_end_frame_or_blends() {
    let assets = Assets::new(vec![
        clip("walk", 0.0, 9.0, 2.0),
        Clip {
            blend_time: 0.5,
            ..clip("attack", 10.0, 14.0, 4.0)
        },
    ]);
    let x = |pose: &Pose, index: usize| pose.local()[index].translation[0];
    for closing in [UpperClosing::Blend, UpperClosing::Hold] {
        let mut a = assets.play();
        assert_eq!(a.upper_closing(), UpperClosing::Blend, "the default");
        a.set_upper_closing(closing);
        a.start_upper(1, 0.0).unwrap();
        // Three steps blend in, four more reach the end frame, and the next passes it.
        for _ in 0..8 {
            tick(&mut a, 0.25);
        }
        assert!(a.upper().unwrap().has_ended(), "{closing:?}");
        let mut arm = Vec::new();
        while a.upper().is_some() {
            let pose = a.pose();
            // The leg follows the main controller, which runs on through the closing.
            arm.push((x(pose, 2), x(pose, 1)));
            tick(&mut a, 0.25);
        }
        assert_eq!(
            arm.len(),
            3,
            "{closing:?}: the closing lasts the blend time: {arm:?}"
        );
        assert_eq!(arm[0], (14.0, 4.0), "{closing:?}: it starts at the end frame");
        match closing {
            UpperClosing::Hold => assert_eq!(
                arm,
                [(14.0, 4.0), (14.0, 4.5), (14.0, 5.0)],
                "the end frame is held"
            ),
            UpperClosing::Blend => assert_eq!(
                arm,
                [(14.0, 4.0), (9.25, 4.5), (5.0, 5.0)],
                "it blends to the main pose"
            ),
        }
        let pose = a.pose();
        assert_eq!(
            (x(pose, 2), x(pose, 1)),
            (5.5, 5.5),
            "{closing:?}: once cleared the upper body takes the main pose"
        );
    }
}

/// ANI-023 (Q-2293): an upper-body clip that replaces another, while it plays or during its closing, blends in from
/// the main controller's current frame, not from the replaced clip's pose.
#[test]
fn t_ani_03_q_2293_a_replacing_upper_clip_blends_from_the_main_frame() {
    let assets = Assets::new(vec![
        clip("walk", 0.0, 9.0, 2.0),
        Clip {
            blend_time: 0.25,
            ..clip("wave", 20.0, 22.0, 4.0)
        },
        Clip {
            blend_time: 0.5,
            ..clip("attack", 40.0, 44.0, 4.0)
        },
    ]);
    let arm = |a: &mut Animation<'_>| a.pose().local()[2].translation[0];
    for closing in [false, true] {
        let mut a = assets.play();
        tick(&mut a, 1.0);
        a.start_upper_with_blend(1, 0.0, Some(0.0)).unwrap();
        tick(&mut a, 0.25);
        if closing {
            tick(&mut a, 0.5);
            assert!(a.upper().unwrap().has_ended(), "the wave is in its closing");
        }
        let replaced = a.upper().unwrap().frame;
        let main = a.main().frame;
        assert_ne!(replaced, main);
        a.start_upper(2, 0.0).unwrap();
        let upper = a.upper().unwrap();
        assert_eq!((upper.clip, upper.frame), (2, 40.0));
        assert_eq!(upper.blend.unwrap().source_frame, main, "{closing}");
        assert_eq!(
            arm(&mut a),
            main,
            "{closing}: the upper body jumps to the main frame"
        );
        tick(&mut a, 0.25);
        assert_eq!(
            arm(&mut a),
            0.5 * 40.0 + 0.5 * main,
            "{closing}: halfway from the main frame"
        );
    }
}

fn event(kind: EventKind, frame: f32) -> ClipEvent {
    ClipEvent { kind, frame }
}

#[test]
fn t_ani_04_events_use_strict_previous_frame_and_the_active_controller() {
    use EventKind::*;
    let assets = Assets::new(vec![
        Clip {
            events: vec![
                event(Sound0, 0.0),
                event(Sound1, 1.0),
                event(Hit0, 2.0),
                event(Hit1, 3.0),
            ],
            ..clip("main", 0.0, 2.0, 4.0)
        },
        Clip {
            events: vec![event(Sound0, 0.0), event(Hit1, 1.0), event(Hit1, 2.0)],
            ..clip("overlay", 0.0, 2.0, 4.0)
        },
    ]);
    let mut a = assets.play();
    tick(&mut a, 0.0);
    assert!(a.events().is_empty());
    for dt in [0.25, 0.125, 0.125] {
        tick(&mut a, dt);
        assert_eq!(a.events().len(), 1);
        assert_eq!(a.events()[0].controller, ControllerId::Main);
        assert_eq!(a.drain_events().next().unwrap().event, event(Sound1, 1.0));
        assert!(a.events().is_empty());
        tick(&mut a, 0.25);
        assert_eq!(a.events()[0].event, event(Hit0, 2.0));
        tick(&mut a, 0.0);
        assert!(a.events().is_empty());
        tick(&mut a, 0.125);
        assert!(a.main().looped_again());
        assert!(a.events().is_empty());
    }
    a.start_main(
        0,
        StartOptions {
            force: true,
            ..no_blend()
        },
    )
    .unwrap();
    a.start_upper(1, 0.0).unwrap();
    tick(&mut a, 0.25);
    assert_eq!(a.events().len(), 1);
    assert_eq!(a.events()[0].controller, ControllerId::Upper);
    assert_eq!(a.events()[0].event, event(Hit1, 1.0));
    tick(&mut a, 0.5);
    assert!(a.upper().is_none());
    assert_eq!(a.events().len(), 1);
    assert_eq!(a.events()[0].controller, ControllerId::Upper);
    assert_eq!(a.events()[0].event, event(Hit1, 2.0));
    tick(&mut a, 0.25);
    assert_eq!(a.events()[0].controller, ControllerId::Main);
    assert_eq!(a.events()[0].event, event(Hit0, 2.0));
}

fn profile(anim: &str) -> Profile {
    let schema = ProfileSchema::from_registrars(&[register_profile]).unwrap();
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name = \"synthetic\"\nversion = \"1.0.0\"\nprofile_api = \"3.0\"\n[parts]\nvalues = [\"anim\"]\n",
        )
        .with("profile/anim.toml", anim);
    Profile::load(&source, &schema, &EngineTables::new()).unwrap()
}

#[test]
fn t_ani_05_actions_use_profile_bindings_and_fallbacks() {
    let assets = Assets::new(vec![
        clip("standing still", 0.0, 2.0, 0.0),
        clip("swing", 10.0, 12.0, 4.0),
        clip("strike", 20.0, 22.0, 4.0),
    ]);
    let profile = profile(
        r#"
fallback_action = "idle"
lower_range = [1, 1]
upper_range = [2, 2]
bindings = [
    "player idle - 0 name:standing still",
    "player attack blade 1 index:1",
    "player attack - 1 name:strike",
    "npc idle - 0 index:2",
]
"#,
    );
    let mut bindings = ActionBindings::from_profile(&profile).unwrap();
    let action = Action {
        kind: CharacterKind::Player,
        name: "attack",
        weapon: Some("blade"),
        variant: 1,
    };
    assert_eq!(bindings.lookup(&assets.clips, action, false).unwrap(), Some(1));
    let fallback = Action {
        weapon: Some("bow"),
        ..action
    };
    assert_eq!(bindings.lookup(&assets.clips, fallback, false).unwrap(), Some(2));
    assert_eq!(
        bindings
            .lookup(
                &assets.clips,
                Action {
                    weapon: None,
                    ..action
                },
                false
            )
            .unwrap(),
        Some(2)
    );
    let missing = Action { variant: 2, ..action };
    assert_eq!(bindings.lookup(&assets.clips, missing, false).unwrap(), Some(0));
    assert_eq!(bindings.lookup(&assets.clips, missing, true).unwrap(), None);
    assert_eq!(
        bindings
            .lookup(
                &assets.clips,
                Action {
                    kind: CharacterKind::Npc,
                    ..action
                },
                false
            )
            .unwrap(),
        Some(2)
    );

    let layers = layers_from_profile(&profile, CharacterKind::Player, &Layers::default()).unwrap();
    assert_eq!(layers.upper.unwrap().last, JointRef::Index(2));
    assert_eq!(
        layers_from_profile(&profile, CharacterKind::Npc, &Layers::default()).unwrap(),
        Layers::default()
    );
    // ANI-042 (Q-2291): a profile range past the skeleton's last joint is not applied; one that fits is.
    let fitted = layers_for_skeleton(&profile, CharacterKind::Player, &Layers::default(), 3).unwrap();
    assert_eq!(fitted.upper.unwrap().last, JointRef::Index(2));
    let short = layers_for_skeleton(&profile, CharacterKind::Player, &Layers::default(), 2).unwrap();
    assert_eq!(short.upper, None);
    assert_eq!(
        layers_for_skeleton(&profile, CharacterKind::Npc, &Layers::default(), 3).unwrap(),
        Layers::default()
    );

    let mut a = assets.play();
    a.play_action(&mut bindings, action, ActionTarget::Main(no_blend()))
        .unwrap();
    assert_eq!(a.main().clip, 1);
    let unknown = Action {
        name: "unknown",
        ..action
    };
    let request = ActionTarget::Main(no_blend());
    let result = a.play_action(&mut bindings, unknown, request).unwrap();
    assert!(result.report_unknown && result.started);
    assert_eq!(a.main().clip, 0);
    let result = a.play_action(&mut bindings, unknown, request).unwrap();
    assert!(!result.report_unknown && !result.started);
    let result = a
        .play_action(&mut bindings, missing, ActionTarget::Upper { hold_time: 0.0 })
        .unwrap();
    assert!(!result.started);
    assert!(a.upper().is_none());

    let empty = Profile::defaults(
        &ProfileSchema::from_registrars(&[register_profile]).unwrap(),
        &EngineTables::new(),
    );
    assert_eq!(SpeedLimits::from_profile(&empty).unwrap(), SpeedLimits::default());
    assert_eq!(
        ActionBindings::from_profile(&empty)
            .unwrap()
            .lookup(&assets.clips, action, false)
            .unwrap(),
        None
    );
}

/// ANI-022 (Q-2293): `anim.upper_closing` is `blend` or `hold`, `blend` by default.
#[test]
fn q_2293_upper_closing_profile_key_is_blend_or_hold() {
    assert_eq!(UpperClosing::from_profile(&profile("")), UpperClosing::Blend);
    let empty = Profile::defaults(
        &ProfileSchema::from_registrars(&[register_profile]).unwrap(),
        &EngineTables::new(),
    );
    assert_eq!(UpperClosing::from_profile(&empty), UpperClosing::Blend);
    for closing in [UpperClosing::Blend, UpperClosing::Hold] {
        let value = format!("upper_closing = \"{}\"", closing.name());
        assert_eq!(UpperClosing::from_profile(&profile(&value)), closing);
    }
    let schema = ProfileSchema::from_registrars(&[register_profile]).unwrap();
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name = \"synthetic\"\nversion = \"1.0.0\"\nprofile_api = \"3.0\"\n[parts]\nvalues = [\"anim\"]\n",
        )
        .with("profile/anim.toml", "upper_closing = \"fade\"");
    assert!(Profile::load(&source, &schema, &EngineTables::new()).is_err());
}

#[test]
fn animation_rejects_invalid_values_without_advancing() {
    let assets = Assets::new(vec![clip("main", 0.0, 2.0, 4.0)]);
    let mut a = assets.play();
    let saved = *a.main();
    assert!(a.advance(step(f32::NAN)).is_err());
    assert!(a.advance(Playback::PoseAt(-1.0)).is_err());
    assert!(a.start_main(4, no_blend()).is_err());
    assert_eq!(*a.main(), saved);

    assert!(SpeedLimits::from_profile(&profile("speed_min = 3\nspeed_max = 2")).is_err());
    assert!(Opacity::new(-1.0).is_err());
    assert!(matches!(
        ActionBindings::from_profile(&profile(
            "bindings = [\"player act - 0 index:0\", \"player act - 0 index:1\"]"
        )),
        Err(AnimationError::ProfileBinding { index: 1, .. })
    ));
}

proptest! {
    #[test]
    fn updates_are_deterministic_for_identical_inputs(
        sequence in prop::collection::vec((0u8..8, 0u8..25, 0u8..25), 0..100)
    ) {
        let assets = Assets::new(vec![
            clip("main", 0.0, 8.0, 4.0),
            Clip {
                loop_mode: LoopMode::PauseBlend,
                blend_time: 0.5,
                events: vec![event(EventKind::Hit0, 11.0)],
                ..clip("sequence", 10.0, 15.0, 4.0)
            },
            clip("reverse", 20.0, 18.0, 4.0),
        ]);
        let mut a = assets.play();
        let mut b = assets.play();
        for (operation, dt, speed) in sequence {
            for player in [&mut a, &mut b] {
                match operation {
                    0 => { player.start_main(1, StartOptions::default()).unwrap(); }
                    1 => { player.start_main(2, StartOptions::default()).unwrap(); }
                    2 => player.start_upper(1, f32::from(dt) / 8.0).unwrap(),
                    3 => player.hold_last_frame().unwrap(),
                    4 => player.advance(Playback::PoseAt(f32::from(dt))).unwrap(),
                    _ => player.advance(Playback::Step {
                        seconds: f32::from(dt) / 64.0,
                        speed: f32::from(speed) / 2.0,
                    }).unwrap(),
                }
            }
            prop_assert_eq!(a.main(), b.main());
            prop_assert_eq!(a.upper(), b.upper());
            prop_assert_eq!(a.events(), b.events());
            prop_assert_eq!(a.trail_window(), b.trail_window());
            prop_assert_eq!(a.pose(), b.pose());
        }
    }
}

#[derive(Default)]
struct Stages {
    calls: Vec<String>,
    culled: bool,
    window: Option<TrailWindow>,
}

impl UpdateStages for Stages {
    fn cull(&mut self, lod: Option<usize>) -> bool {
        self.calls.push(format!("cull {lod:?}"));
        self.culled
    }

    fn update_plug_detail(&mut self, lod: usize, _: f32) {
        self.calls.push(format!("detail {lod}"));
    }

    fn update_trails(&mut self, _: usize, window: Option<TrailWindow>) {
        self.calls.push("trails".into());
        self.window = window;
    }

    fn update_effect_attachments(&mut self, _: usize) {
        self.calls.push("effects update".into());
    }

    fn update_cloak(&mut self, _: usize) {
        self.calls.push("cloak update".into());
    }
}

impl DrawStages for Stages {
    fn skin_part(&mut self, slot: &str, lod: usize, pose: &Pose) {
        self.calls.push(format!("skin {slot} {lod}"));
        assert_eq!(pose.local()[2].translation[0], 12.0);
        assert_eq!(pose.skin_matrices().len(), 4);
    }

    fn skin_collision_part(&mut self, _: usize, _: &Pose) {
        self.calls.push("skin collision".into());
    }

    fn draw_part(&mut self, slot: &str, _: usize, opacity: Opacity) {
        self.calls.push(format!("part {slot}"));
        assert_eq!(opacity.apply(0.5), 0.125);
    }

    fn draw_plug(&mut self, slot: &str, _: usize, _: &Pose, opacity: Opacity) {
        self.calls.push(format!("plug {slot}"));
        assert_eq!(opacity.apply(0.5), 0.375);
    }

    fn draw_effect_attachments(&mut self, _: usize, _: &Pose) {
        self.calls.push("effects draw".into());
    }

    fn draw_cloak(&mut self, _: usize, _: &Pose) {
        self.calls.push("cloak draw".into());
    }
}

#[test]
fn frame_order_lod_explicit_frame_trails_and_opacity_ani_050_051() {
    let assets = Assets::new(vec![
        Clip {
            events: vec![event(EventKind::Sound0, 0.5)],
            ..clip("main", 0.0, 6.0, 4.0)
        },
        Clip {
            events: vec![event(EventKind::TrailStart, 1.0), event(EventKind::TrailEnd, 3.0)],
            ..clip("upper", 0.0, 3.0, 1.0)
        },
    ]);
    let thresholds = LodThresholds::new(vec![vec![3.0], vec![2.0, 3.0], vec![1.0, 2.0, 3.0]]).unwrap();
    let lod_value = 2.5;
    let mut a = assets.play();
    let mut stages = Stages {
        culled: true,
        ..Default::default()
    };
    assert_eq!(
        a.update_frame(&thresholds, lod_value, step(0.125), &mut stages)
            .unwrap(),
        None
    );
    assert_eq!(a.events()[0].event, event(EventKind::Sound0, 0.5));
    assert_eq!(stages.calls, ["cull Some(0)"]);

    a.start_upper(1, 0.0).unwrap();
    stages.culled = false;
    stages.calls.clear();
    assert_eq!(
        a.update_frame(&thresholds, lod_value, step(0.125), &mut stages)
            .unwrap(),
        Some(0)
    );
    assert_eq!(
        stages.calls,
        [
            "cull Some(0)",
            "detail 0",
            "trails",
            "effects update",
            "cloak update"
        ]
    );
    assert_eq!(a.upper().unwrap().frame, 0.125);
    assert_eq!(
        stages.window,
        Some(TrailWindow {
            clip: 1,
            clip_start: 0.0,
            frame: 1.0,
            start: 1.0,
            end: 3.0
        })
    );

    assert_eq!(
        a.update_frame(&thresholds, lod_value, Playback::PoseAt(12.0), &mut stages)
            .unwrap(),
        Some(0)
    );
    assert_eq!(a.main().frame, 1.0);
    assert_eq!(a.upper().unwrap().frame, 0.125);
    assert!(a.events().is_empty());

    stages.calls.clear();
    let draw = DrawFrame {
        lod_value,
        crowding_row: 1,
        reduced_detail: true,
        part_slots: &["torso", "leg"],
        has_collision_part: true,
        plug_slots: &["right", "left"],
        parts_opacity: Opacity::new(0.25).unwrap(),
        plugs_opacity: Opacity::new(0.75).unwrap(),
    };
    assert_eq!(a.draw_frame(&thresholds, draw, &mut stages).unwrap(), Some(2));
    assert_eq!(
        stages.calls,
        [
            "skin torso 2",
            "skin leg 2",
            "skin collision",
            "part torso",
            "part leg",
            "plug right",
            "plug left",
            "effects draw",
            "cloak draw"
        ]
    );
}

#[test]
fn t_ani_01_once_and_hold_keeps_a_pause_clip_at_its_end() {
    let assets = Assets::new(vec![Clip {
        blend_time: 0.5,
        loop_mode: LoopMode::PauseBlend,
        ..clip("pause", 10.0, 12.0, 4.0)
    }]);
    let mut a = assets.play();
    a.start_main(
        0,
        StartOptions {
            force: true,
            once_and_hold: true,
            ..no_blend()
        },
    )
    .unwrap();
    tick(&mut a, 0.75);
    assert_eq!((a.main().frame, a.main().loop_count), (12.0, 1));
    assert!(!a.main().pausing);
    // Without a pause the clip never blends back to its start.
    tick(&mut a, 0.25);
    assert_eq!((a.main().frame, a.main().loop_count), (12.0, 2));
    assert!(a.main().blend.is_none());
}

#[test]
fn t_ani_01_hold_time_ends_only_once_it_is_exceeded() {
    let assets = Assets::new(vec![clip("cycle", 2.0, 6.0, 4.0)]);
    let mut a = assets.play();
    a.start_main(
        0,
        StartOptions {
            force: true,
            hold_time: 0.5,
            ..no_blend()
        },
    )
    .unwrap();
    tick(&mut a, 1.0);
    assert_eq!((a.main().frame, a.main().loop_count), (6.0, 0));
    // The step past the end uses up the hold exactly; the clip has not ended yet.
    tick(&mut a, 0.5);
    assert_eq!((a.main().frame, a.main().hold_time), (6.0, 0.0));
    assert!(!a.main().has_ended());
    tick(&mut a, 0.25);
    assert_eq!((a.main().frame, a.main().loop_count), (3.0, 1));
}

#[test]
fn t_ani_03_overlay_without_hold_or_blend_ends_on_a_zero_step() {
    // A reversed range starts past its end, so even a zero step finishes it.
    let assets = Assets::new(vec![clip("walk", 0.0, 9.0, 2.0), clip("reversed", 8.0, 6.0, 4.0)]);
    let mut a = assets.play();
    a.start_upper_with_blend(1, 0.0, Some(0.0)).unwrap();
    assert!(a.upper().unwrap().blend.is_none());
    tick(&mut a, 0.0);
    assert!(a.upper().is_none());
    assert_eq!(a.main().frame, 0.0);
}
