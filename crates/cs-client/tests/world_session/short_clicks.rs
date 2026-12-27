//! UIS-010, INP-020 (crescentsiege#158): a click or a key tap shorter than one frame, its press and release both
//! arriving between two frames, is a press on the frame that samples it and a release on the next, through the real
//! input path.

use super::casting::{FenceWorld, RUN_CURSOR, SECOND_RUN_CURSOR, animate_step_in, click_button, own_mode};
use super::*;
use cs_formats::cursor::CursorState;
use cs_profile::engine::controls::CONTROLS_FILE;
use cs_world::movement::Mode;

/// Queues a press and its release of `button` at `x` for the same frame and runs that frame.
fn short_click(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    button: MouseButton,
    x: f64,
) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button,
            state,
            position: CursorPosition { x, y: 400.0 },
            synthetic: false,
        });
    }
    target_step(front, clock, picks);
}

fn heading(front: &FrontRuntime) -> f32 {
    front.world_controls().unwrap().mover.heading
}

/// INP-081, INP-082: a short left click on open ground in the click-to-move view turns the player, starts the run to
/// the point and shows the move marker there, on the frame that samples it. Its release on the next frame ends the
/// hold, so moving the cursor afterwards steers nothing: the destination and the marker stay.
#[test]
fn inp_081_a_click_shorter_than_a_frame_on_open_ground_turns_runs_and_marks() {
    let (mut front, mut clock, _log) = movement_session(WorldScript::new(OWN));
    let world = FenceWorld::default();
    step_player(&mut front, &mut clock);
    let before = heading(&front);
    click_button(&mut front, SECOND_RUN_CURSOR, ButtonState::Pressed);
    click_button(&mut front, SECOND_RUN_CURSOR, ButtonState::Released);
    animate_step_in(&world, &mut front, &mut clock, &mut []);
    assert_eq!(own_mode(&front), Mode::Run, "the click starts the run");
    assert!(
        (heading(&front) - before).abs() > 0.01,
        "the click turns the player"
    );
    let controls = front.world_controls().unwrap();
    let destination = controls.mover.destination.expect("the point is the destination");
    let shown = controls.marker().expect("the move marker shows");
    assert_eq!(shown.until, None, "it stays while the player runs to it");
    assert_eq!(
        front.world_cursor(),
        CursorState::Click,
        "held on the frame that samples the click"
    );
    front.queue_input(InputEvent::CursorMoved(RUN_CURSOR));
    // Past `move.click_hold_delay` (0.1 s) from the press.
    for frame in 0..3 {
        animate_step_in(&world, &mut front, &mut clock, &mut []);
        let controls = front.world_controls().unwrap();
        assert_eq!(controls.mover.mode, Mode::Run, "frame {frame}: still running");
        let point = controls.mover.destination.unwrap();
        assert_eq!(
            [point.x, point.z],
            [destination.x, destination.z],
            "frame {frame}: no steering"
        );
        assert_eq!(controls.marker(), Some(shown), "frame {frame}: the marker stays");
        assert_eq!(
            front.world_cursor(),
            CursorState::Normal,
            "frame {frame}: released"
        );
    }
}

/// The monster 12 in front of the player, hostile to it, with its pick body.
fn hostile_session() -> (FrontRuntime, FrameLoop, Recording, PickFixture) {
    let script = WorldScript::new(OWN).at(0, target_spawn(12, EntityKind::Monster, 0.0, 0.3, 2, 0));
    let source = fixture::source(false, false).unwrap();
    let (front, clock, log) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    picks.body(12, true, true);
    (front, clock, log, picks)
}

/// INP-060, INP-083: a short left click on a character selects it on the frame that samples it; the release shows
/// on the next frame.
#[test]
fn inp_060_a_click_shorter_than_a_frame_on_a_character_selects_it() {
    let (mut front, mut clock, log, mut picks) = hostile_session();
    short_click(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    assert_eq!(front.world_target(), Some(Selection::Entity(12)));
    assert_eq!(front.world_cursor(), CursorState::Click);
    assert!(target_messages(&log).contains(&ClientMessage::Target { target: Some(12) }));
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(front.world_cursor(), CursorState::Normal);
    assert_eq!(
        own_mode(&front),
        Mode::Stopped,
        "pressing a character only targets it"
    );
}

/// INP-020, INP-063: `auto_attack` (R) tapped within one frame switches auto-attack on for the hostile target.
#[test]
fn inp_020_a_key_tapped_within_a_frame_acts() {
    let (mut front, mut clock, _log, mut picks) = hostile_session();
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    assert_eq!(front.world_target(), Some(Selection::Entity(12)));
    assert!(!front.world_auto_attack());
    key(&mut front, KeyCode::KeyR, true);
    key(&mut front, KeyCode::KeyR, false);
    target_step(&mut front, &mut clock, &mut picks);
    assert!(front.world_auto_attack(), "the tap switches auto-attack on");
    target_step(&mut front, &mut clock, &mut picks);
    assert!(front.world_auto_attack(), "its release toggles nothing");
}

/// INP-020, INP-076: `move_forward` (W) tapped within one frame starts forward on the frame that samples it, and its
/// release on the next frame stops the player.
#[test]
fn inp_076_a_movement_key_tapped_within_a_frame_starts_and_stops() {
    let (mut front, mut clock, _log) = movement_session(WorldScript::new(OWN));
    step_player(&mut front, &mut clock);
    let start = front.world_player().unwrap().position;
    key(&mut front, KeyCode::KeyW, true);
    key(&mut front, KeyCode::KeyW, false);
    step_player(&mut front, &mut clock);
    assert_eq!(own_mode(&front), Mode::Run, "the tap starts forward");
    step_player(&mut front, &mut clock);
    assert_eq!(own_mode(&front), Mode::Stopped, "its release stops");
    assert_ne!(front.world_player().unwrap().position, start, "one frame's step");
}

/// INP-065: a short right click on an NPC in reach interacts with it.
#[test]
fn inp_065_a_right_click_shorter_than_a_frame_interacts() {
    let source = cs_testdata::hud::source("", false)
        .unwrap()
        .with(CONTROLS_FILE, "[camera]\nstart_view = 'behind'");
    let script = WorldScript::new(OWN).at(0, target_spawn(12, EntityKind::Npc, 0.0, 8.9, 1, 0));
    let (mut front, mut clock, log) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    picks.body(12, true, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 732.0);
    assert_eq!(front.world_target(), Some(Selection::Entity(12)));
    assert!(!target_messages(&log).contains(&ClientMessage::Interact { target: 12 }));
    short_click(&mut front, &mut clock, &mut picks, MouseButton::Right, 732.0);
    assert!(target_messages(&log).contains(&ClientMessage::Interact { target: 12 }));
}

/// INP-113: a short middle click starts the half turn, its release shown on the next frame.
#[test]
fn inp_113_a_middle_click_shorter_than_a_frame_turns_half() {
    let source = fixture::source(false, false)
        .unwrap()
        .with(CONTROLS_FILE, "[camera]\nstart_view = 'behind'");
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, |_| {});
    step_player(&mut front, &mut clock);
    let before = heading(&front);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Middle,
            state,
            position: CursorPosition { x: 700.0, y: 400.0 },
            synthetic: false,
        });
    }
    step_player(&mut front, &mut clock);
    assert_eq!(heading(&front), before, "the press frame");
    step_player(&mut front, &mut clock);
    step_player(&mut front, &mut clock);
    assert!(heading(&front) < before, "the release starts the half turn");
}
