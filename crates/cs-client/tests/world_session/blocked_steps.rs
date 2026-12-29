//! INP-093, INP-081, INP-085 (Q-2330, Q-2339, Q-2336): a movement key held, or a run-up, against an obstacle, its pose
//! and the move marker, through the real input path with fixed frames and synthetic clips.

use super::casting::{
    FenceWorld, RUN_CURSOR, SECOND_RUN_CURSOR, animate_step_in, attach_with_upper, click_button, fixture_rig,
    own_mode, own_position,
};
use super::*;
use cs_client::world::controls::ShownMarker;
use cs_formats::character::{Clip, ClipTable, descriptor::Layers};
use cs_world::{animation::Animation, movement::Mode};

/// The standing clip's blend time.
const STAND_BLEND: f32 = 0.25;

/// The base clips, each blending in from the frame that showed: the standing clip in [`STAND_BLEND`], the moving
/// clips in 0.1 s.
fn base_clips() -> ClipTable {
    let clip = |name: &str, start: f32, end: f32, blend: f32| {
        let mut clip = Clip::new(name, start, end);
        clip.blend_time = blend;
        clip
    };
    ClipTable::new(vec![
        clip("idle", 0.0, 1.0, STAND_BLEND),
        clip("run", 2.0, 62.0, 0.1),
        clip("walk", 64.0, 84.0, 0.1),
        clip("walk_back", 86.0, 106.0, 0.1),
    ])
    .unwrap()
}

/// A world session with fixed frames of `1 / fps` seconds, in the default view (`orbit`, the click-to-move view).
fn session(fps: u32) -> (FrontRuntime, FrameLoop, Recording) {
    session_in(fps, None)
}

/// [`session`] starting in the camera view `view`, or the default one.
fn session_in(fps: u32, view: Option<&str>) -> (FrontRuntime, FrameLoop, Recording) {
    let step = format!("{}", 1.0 / f64::from(fps));
    let mut source = fixture::source(false, false).unwrap();
    if let Some(view) = view {
        source = source.with(
            cs_profile::engine::controls::CONTROLS_FILE,
            format!("[camera]\nstart_view = '{view}'"),
        );
    }
    movement_session_at_step(WorldScript::new(OWN), &source, &step, |_| {})
}

#[derive(Debug, Clone, Copy)]
enum Drive {
    Run,
    Walk,
    Back,
}

impl Drive {
    fn key(self) -> KeyCode {
        match self {
            Self::Run | Self::Walk => KeyCode::KeyW,
            Self::Back => KeyCode::KeyS,
        }
    }

    fn mode(self) -> Mode {
        match self {
            Self::Run => Mode::Run,
            Self::Walk => Mode::Walk,
            Self::Back => Mode::Back,
        }
    }

    fn clip(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Walk => "walk",
            Self::Back => "walk_back",
        }
    }
}

fn stop_reports(log: &Recording) -> usize {
    log.messages()
        .iter()
        .filter(|entry| {
            matches!(
                entry.message,
                ClientMessage::MoveInput {
                    mode: MoveMode::Stop,
                    ..
                }
            )
        })
        .count()
}

fn move_reports(log: &Recording) -> usize {
    log.messages()
        .iter()
        .filter(|entry| matches!(entry.message, ClientMessage::MoveInput { .. }))
        .count()
}

/// The own figure's pose is `clip`'s first frame to within one frame's blend toward the standing clip: the standing
/// clip blends from that frame and has blended no longer than `dt`.
fn assert_leaning(actor: &[(u32, Animation<'_>); 1], clips: &ClipTable, clip: &str, dt: f32, context: &str) {
    let main = actor[0].1.main();
    let first = clips.get(clips.index_of(clip).unwrap()).unwrap().start;
    assert_eq!(
        main.clip,
        clips.index_of("idle").unwrap(),
        "{context}: the standing clip was started last"
    );
    assert!(
        main.blend.is_some(),
        "{context}: the standing clip blends in, {main:?}"
    );
    let blend = main.blend.unwrap();
    assert_eq!(
        blend.source_frame, first,
        "{context}: it blends from the first frame of `{clip}`"
    );
    assert!(
        blend.elapsed <= dt * 1.001,
        "{context}: blended {} s, more than one frame's {dt} s",
        blend.elapsed
    );
}

/// Moves by `drive` in the open for a few frames, closes a fence just ahead of the next step and steps until the
/// player has stopped against it. `Walk` toggles the run mode first.
fn into_fence(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    world: &FenceWorld,
    actor: &mut [(u32, Animation<'_>)],
    drive: Drive,
) {
    if matches!(drive, Drive::Walk) {
        key(front, KeyCode::KeyT, true);
        animate_step_in(world, front, clock, actor);
        key(front, KeyCode::KeyT, false);
        animate_step_in(world, front, clock, actor);
    }
    let centre = own_position(front);
    key(front, drive.key(), true);
    let mut previous = own_position(front);
    for _ in 0..6 {
        previous = own_position(front);
        animate_step_in(world, front, clock, actor);
    }
    assert_eq!(own_mode(front), drive.mode(), "{drive:?}: moving in the open");
    let position = own_position(front);
    world.close(centre, position, position.distance(previous));
    animate_step_in(world, front, clock, actor);
    assert_eq!(
        own_mode(front),
        Mode::Stopped,
        "{drive:?}: the fence stops the player"
    );
}

/// INP-093, ANI-002, ENT-051 (Q-2330; crescentsiege#156): `move_forward` (running and walking) or `move_back` held
/// against a fence for 1 s, at 30, 60 and 144 frames a second, in the click-to-move view and in the follow view: on
/// every frame after the contact the held key's command sets the moving state again and its blocked start takes it
/// back to `stopped`, so the figure starts the moving clip and then the standing clip and shows the moving clip's
/// first frame, blended toward the standing clip by one frame's time at most. Exactly one stop is reported, and nothing
/// after it. After the release the standing clip has blended in fully once its blend time has passed.
#[test]
fn inp_093_held_key_against_an_obstacle_leans_into_it() {
    for (view, click_to_move) in [(None, true), (Some("behind"), false)] {
        for fps in [30, 60, 144] {
            for drive in [Drive::Run, Drive::Walk, Drive::Back] {
                held_against_a_fence(view, click_to_move, fps, drive);
            }
        }
    }
}

/// One case of [`inp_093_held_key_against_an_obstacle_leans_into_it`].
fn held_against_a_fence(view: Option<&str>, click_to_move: bool, fps: u32, drive: Drive) {
    let context = format!("{view:?} view, {fps} fps, {drive:?}");
    let (mut front, mut clock, log) = session_in(fps, view);
    assert_eq!(
        front
            .world_controls()
            .unwrap()
            .camera
            .click_to_move(&front.content.profile),
        click_to_move,
        "{context}"
    );
    let rig = fixture_rig();
    let clips = base_clips();
    let layers = Layers::default();
    let world = FenceWorld::default();
    step_player(&mut front, &mut clock);
    let mut actor = attach_with_upper(&mut front, &rig, &clips, &layers);
    let dt = 1.0 / fps as f32;
    into_fence(&mut front, &mut clock, &world, &mut actor, drive);
    assert_eq!(stop_reports(&log), 1, "{context}: the contact's stop is reported");
    let reports = move_reports(&log);
    let leaning = own_position(&front);
    for frame in 1..=fps {
        animate_step_in(&world, &mut front, &mut clock, &mut actor);
        let context = format!("{context}, frame {frame} after the contact");
        assert_eq!(own_mode(&front), Mode::Stopped, "{context}");
        assert_eq!(
            front.world_controls().unwrap().passed_moving(),
            Some(drive.mode()),
            "{context}: the held key's command set the moving state, its blocked start stopped it"
        );
        assert_eq!(own_position(&front), leaning, "{context}: the player stays");
        assert_leaning(&actor, &clips, drive.clip(), dt, &context);
    }
    assert_eq!(
        move_reports(&log),
        reports,
        "{context}: nothing further is reported"
    );
    key(&mut front, drive.key(), false);
    let frames = (STAND_BLEND / dt).ceil() as u32 + 1;
    for _ in 0..frames {
        animate_step_in(&world, &mut front, &mut clock, &mut actor);
    }
    let main = actor[0].1.main();
    assert_eq!(main.clip, clips.index_of("idle").unwrap(), "{context}: released");
    assert_eq!(main.blend, None, "{context}: the standing clip has blended in");
    assert_eq!(
        stop_reports(&log),
        1,
        "{context}: the release reports no second stop"
    );
    assert_eq!(move_reports(&log), reports, "{context}: nor anything else");
}

fn marker(front: &FrontRuntime) -> Option<ShownMarker> {
    front.world_controls().unwrap().marker()
}

fn now(front: &FrontRuntime) -> f64 {
    front.front_time().now
}

/// The frame of 0.05 s, and a margin for the clock's rounding.
const DT: f64 = 0.05;
const EPS: f64 = 0.000_1;

/// INP-093 (Q-2334; crescentsiege#156): in the click-to-move view `move_forward` held against a fence for 3 s, then
/// released. The feet marker shows at the contact for `controls.marker_feet_time` (2 s); the held key's blocked frames
/// do not restart it, and when it goes the step, still blocked, shows a new one on the same frame, so the marker is on
/// from the contact to 4 s after it. After the release, with no further block, it is not restarted.
#[test]
fn inp_093_feet_marker_shows_again_once_gone_while_still_blocked() {
    let (mut front, mut clock, _log) = session(20);
    let world = FenceWorld::default();
    step_player(&mut front, &mut clock);
    let mut actors: [(u32, Animation<'_>); 0] = [];
    into_fence(&mut front, &mut clock, &world, &mut actors, Drive::Run);
    let contact = now(&front);
    let first = marker(&front).expect("the blocked stop shows the feet marker");
    assert_eq!(first.position, own_position(&front), "at the player's feet");
    assert!((first.until.unwrap() - contact - 2.0).abs() < EPS, "{first:?}");
    let mut second = None;
    while now(&front) < contact + 3.0 - EPS {
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
        let at = now(&front) - contact;
        let shown = marker(&front).unwrap_or_else(|| panic!("{at:.2} s after the contact: the marker is on"));
        if at < 2.0 - EPS {
            assert_eq!(shown, first, "{at:.2} s: the blocked frames do not restart it");
        } else {
            let second = *second.get_or_insert_with(|| {
                assert!(at < 2.0 + DT - EPS, "{at:.2} s: shown again at once");
                shown
            });
            assert_ne!(second.serial, first.serial, "{at:.2} s: a new feet marker");
            assert_eq!(shown, second, "{at:.2} s");
        }
    }
    let second = second.expect("the step still blocked showed the marker again");
    key(&mut front, KeyCode::KeyW, false);
    while now(&front) < contact + 5.0 - EPS {
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
        let at = now(&front) - contact;
        assert_eq!(own_mode(&front), Mode::Stopped, "{at:.2} s");
        if at < 4.0 - EPS {
            assert_eq!(
                marker(&front),
                Some(second),
                "{at:.2} s: on until 4 s after the contact"
            );
        } else {
            assert_eq!(
                marker(&front),
                None,
                "{at:.2} s: gone, and not restarted after the release"
            );
        }
    }
}

/// INP-085, INP-078, INP-093 (Q-2336): in the click-to-move view auto-attack on a monster 6 m ahead runs up to it, and
/// a fence closing ahead stops the run-up and shows the feet marker. For 3 s after it,
/// with auto-attack still on and the way still blocked, the player stands in its stance and does not run against the
/// fence again: it stays where it stopped, no moving state is set and taken back (no lean), nothing further is
/// reported, and the marker goes 2 s after the contact without showing again. R off and on starts a run-up blocked
/// from its first frame, and the player still stands, with no new marker.
#[test]
fn q_2336_a_blocked_run_up_stands_while_the_way_stays_blocked() {
    let script = WorldScript::new(OWN).at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 6.0, 2, 0));
    let source = fixture::source(false, false).unwrap().with(
        cs_profile::engine::controls::CONTROLS_FILE,
        "[camera]\nstart_view = 'orbit'",
    );
    let (mut front, mut clock, log) =
        movement_session_at_step(script, &source, &format!("{DT}"), npc_templates);
    let world = FenceWorld::default();
    let mut actors: [(u32, Animation<'_>); 0] = [];
    step_player(&mut front, &mut clock);
    for code in [KeyCode::KeyZ, KeyCode::KeyR] {
        key(&mut front, code, true);
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
        key(&mut front, code, false);
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
    }
    assert!(front.world_auto_attack(), "auto-attack is on");
    let centre = own_position(&front);
    let mut frames = 0;
    while own_mode(&front) != Mode::Run {
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
        frames += 1;
        assert!(frames < 10, "the run-up starts");
    }
    let mut previous = own_position(&front);
    for _ in 0..4 {
        previous = own_position(&front);
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
    }
    assert_eq!(own_mode(&front), Mode::Run, "running up");
    let position = own_position(&front);
    world.close(centre, position, position.distance(previous));
    animate_step_in(&world, &mut front, &mut clock, &mut actors);
    assert_eq!(own_mode(&front), Mode::Stopped, "the fence stops the run-up");
    let contact = now(&front);
    let stood = own_position(&front);
    let reports = move_reports(&log);
    let first = marker(&front).expect("the blocked stop shows the feet marker");
    while now(&front) < contact + 3.0 - EPS {
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
        let at = now(&front) - contact;
        assert!(front.world_auto_attack(), "{at:.2} s: auto-attack stays on");
        assert_eq!(own_mode(&front), Mode::Stopped, "{at:.2} s: standing");
        assert_eq!(own_position(&front), stood, "{at:.2} s: the player stays");
        assert_eq!(
            front.world_controls().unwrap().passed_moving(),
            None,
            "{at:.2} s: no run-up against the fence sets the moving state"
        );
        if at < 2.0 - EPS {
            assert_eq!(marker(&front), Some(first), "{at:.2} s: the contact's marker");
        } else {
            assert_eq!(marker(&front), None, "{at:.2} s: gone, and not shown again");
        }
    }
    assert_eq!(move_reports(&log), reports, "nothing further is reported");
    // R off and on again: the new run-up is blocked from its first frame, and the player still stands.
    for on in [false, true] {
        key(&mut front, KeyCode::KeyR, true);
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
        key(&mut front, KeyCode::KeyR, false);
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
        assert_eq!(front.world_auto_attack(), on, "R switches auto-attack");
    }
    for frame in 1..=20 {
        animate_step_in(&world, &mut front, &mut clock, &mut actors);
        assert_eq!(own_mode(&front), Mode::Stopped, "frame {frame} after R: standing");
        assert_eq!(
            own_position(&front),
            stood,
            "frame {frame} after R: the player stays"
        );
        assert_eq!(
            front.world_controls().unwrap().passed_moving(),
            None,
            "frame {frame} after R: the run-up blocked from its first frame sets no moving state"
        );
        assert_eq!(marker(&front), None, "frame {frame} after R: no new marker");
    }
    assert_eq!(move_reports(&log), reports, "the new run-up reports nothing");
}

/// Clicks the ground at `cursor` (press, then release on the next frame) and returns the marker it shows.
fn click_ground(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    world: &FenceWorld,
    cursor: CursorPosition,
) -> ShownMarker {
    click_button(front, cursor, ButtonState::Pressed);
    animate_step_in(world, front, clock, &mut []);
    click_button(front, cursor, ButtonState::Released);
    animate_step_in(world, front, clock, &mut []);
    assert_eq!(own_mode(front), Mode::Run, "the click runs to its point");
    assert!(marker(front).is_some(), "the click shows the move marker");
    let shown = marker(front).unwrap();
    assert_eq!(shown.until, None, "it stays while the player runs to it");
    shown
}

/// Steps from a stop at `stopped` for 2.5 s: the marker `shown` stays for 2 s after the stop and then goes.
fn marker_goes_two_seconds_after(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    world: &FenceWorld,
    shown: ShownMarker,
    stopped: f64,
    context: &str,
) {
    while now(front) < stopped + 2.5 - EPS {
        animate_step_in(world, front, clock, &mut []);
        let at = now(front) - stopped;
        if at < 2.0 - EPS {
            assert_eq!(
                marker(front).map(|marker| marker.serial),
                Some(shown.serial),
                "{context}, {at:.2} s after the stop: it stays"
            );
        } else {
            assert_eq!(
                marker(front),
                None,
                "{context}, {at:.2} s after the stop: it has gone"
            );
        }
    }
}

/// INP-081 (Q-2339; crescentsiege#156): the click-to-move marker stays while the player runs to it and for
/// `controls.marker_feet_time` (2 s) after the stop, by arriving or by another stop (here `move_forward` pressed and
/// released on the way); a new click replaces it, while running or during its 2 s, and its time starts anew at the
/// next stop.
#[test]
fn q2339_click_marker_stays_while_running_and_two_seconds_after_the_stop() {
    let (mut front, mut clock, _log) = session(20);
    let world = FenceWorld::default();
    step_player(&mut front, &mut clock);
    // Arriving.
    let shown = click_ground(&mut front, &mut clock, &world, RUN_CURSOR);
    let mut frames = 0;
    while own_mode(&front) != Mode::Stopped {
        assert_eq!(
            marker(&front),
            Some(shown),
            "frame {frames}: on, with no end, while running to it"
        );
        animate_step_in(&world, &mut front, &mut clock, &mut []);
        frames += 1;
        assert!(frames < 400, "the player arrives");
    }
    let arrived = now(&front);
    let counting = marker(&front).expect("on at the arrival");
    assert_eq!(counting.serial, shown.serial);
    assert!(
        (counting.until.unwrap() - arrived - 2.0).abs() < EPS,
        "{counting:?}"
    );
    // A new click during the 2 s replaces it; a click while running replaces that one.
    animate_step_in(&world, &mut front, &mut clock, &mut []);
    let replaced = click_ground(&mut front, &mut clock, &world, SECOND_RUN_CURSOR);
    assert_ne!(
        replaced.serial, shown.serial,
        "the new click's marker replaces it"
    );
    assert_ne!(replaced.position, shown.position);
    for _ in 0..5 {
        animate_step_in(&world, &mut front, &mut clock, &mut []);
    }
    let running = click_ground(&mut front, &mut clock, &world, RUN_CURSOR);
    assert_ne!(
        running.serial, replaced.serial,
        "a click while running replaces it too"
    );
    // Another stop: `move_forward` pressed on the way and released.
    for _ in 0..5 {
        animate_step_in(&world, &mut front, &mut clock, &mut []);
        assert_eq!(marker(&front), Some(running));
    }
    key(&mut front, KeyCode::KeyW, true);
    animate_step_in(&world, &mut front, &mut clock, &mut []);
    key(&mut front, KeyCode::KeyW, false);
    animate_step_in(&world, &mut front, &mut clock, &mut []);
    assert_eq!(own_mode(&front), Mode::Stopped, "the release stops the player");
    let stopped = now(&front);
    assert_eq!(marker(&front).map(|marker| marker.serial), Some(running.serial));
    marker_goes_two_seconds_after(&mut front, &mut clock, &world, running, stopped, "a key's stop");
    // Arriving, from a fresh click.
    let last = click_ground(&mut front, &mut clock, &world, SECOND_RUN_CURSOR);
    while own_mode(&front) != Mode::Stopped {
        assert_eq!(marker(&front), Some(last));
        animate_step_in(&world, &mut front, &mut clock, &mut []);
    }
    let arrived = now(&front);
    marker_goes_two_seconds_after(&mut front, &mut clock, &world, last, arrived, "an arrival");
}
