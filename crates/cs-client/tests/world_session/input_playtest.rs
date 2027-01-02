use super::*;
use cs_client::session::messages::DespawnReason;
use cs_profile::engine::controls::CONTROLS_FILE;
use cs_world::movement::Mode;

#[test]
fn t_inp_12_edges_turn_under_the_profile_gate_in_each_view() {
    use cs_client::{
        input::routing::RoutedInput,
        world::controls::{Entry, WorldControls},
    };
    for gate in [true, false] {
        let source = fixture::source(false, false)
            .unwrap()
            .with(CONTROLS_FILE, format!("edge_turn_alive = {gate}"));
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        for view in ["orbit", "behind", "front", "first_person"] {
            for (dead, stunned) in [(false, false), (false, true), (true, false)] {
                let mut controls = WorldControls::new(
                    &profile,
                    Entry {
                        zone: 14,
                        position: [0.0; 3],
                        heading: 0.0,
                        tick: 0,
                        tick_rate: 20,
                        nation: 1,
                    },
                    0.0,
                    Some(view),
                );
                controls.mover.locks.dead = dead;
                controls.mover.locks.stunned = stunned;
                let mut input = RoutedInput {
                    world_handlers: true,
                    ..Default::default()
                };
                input.mouse.cursor = Some(CursorPosition { x: 0.0, y: 200.0 });
                input.mouse.turn_at_edge = true;
                input.mouse.pause_half_turn = true;
                controls.step(
                    &FlatWorld,
                    &profile,
                    &input,
                    camera_frame(0.1, 0.1),
                    VIEWPORT,
                    false,
                );
                if view == "orbit" {
                    let mut camera = cs_engine::scene::camera::Camera::default();
                    controls.build_camera(&FlatWorld, &profile, None, &mut camera);
                    assert_close(camera.yaw, 0.2);
                    assert_close(controls.mover.heading, 0.0);
                } else {
                    assert_close(
                        controls.mover.heading,
                        if !gate || !dead && !stunned { 0.2 } else { 0.0 },
                    );
                }
            }
        }
    }
}

#[test]
fn t_inp_12_blocking_window_allows_wheel_and_an_existing_half_turn() {
    use cs_engine::scene::camera::Camera;
    use cs_platform::input::{WheelSource, WheelSteps};
    use cs_profile::ProfileSource;
    let mut source = fixture::source(false, false).unwrap().with(
        CONTROLS_FILE,
        "blocking_windows = ['panel']\n[camera]\nstart_view = 'behind'",
    );
    let registry = cs_formats::layout::registry::ASSET_ID;
    let mut windows = String::from_utf8(source.read(registry, 32768).unwrap()).unwrap();
    windows.push_str("\n[panel]\n");
    source.insert(registry, windows);
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, |_| {});
    let pose = |front: &FrontRuntime| {
        let mut camera = Camera::default();
        let controls = front.world_controls().unwrap();
        controls.build_camera(&FlatWorld, &front.content.profile, None, &mut camera);
        (controls.mover.heading, camera.distance)
    };
    let middle = |state| InputEvent::MouseButton {
        button: MouseButton::Middle,
        state,
        position: CursorPosition { x: 700.0, y: 400.0 },
        synthetic: false,
    };
    let before = pose(&front);
    front.queue_input(middle(ButtonState::Pressed));
    step_player(&mut front, &mut clock);
    step_player(&mut front, &mut clock);
    assert_eq!(pose(&front), before);
    front.queue_input(middle(ButtonState::Released));
    step_player(&mut front, &mut clock);
    let turning = pose(&front);
    assert!(turning.0 < before.0);

    front.open_window("panel", false, false).unwrap();
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: 1.0,
        source: WheelSource::Lines,
    }));
    step_player(&mut front, &mut clock);
    assert!(!front.input.frame.world_handlers);
    let during = pose(&front);
    assert!(during.0 < turning.0);
    assert!(during.1 < turning.1);
    for _ in 0..12 {
        step_player(&mut front, &mut clock);
    }
    assert_close((pose(&front).0 - before.0).abs(), std::f32::consts::PI);
    front.queue_input(middle(ButtonState::Pressed));
    step_player(&mut front, &mut clock);
    front.queue_input(middle(ButtonState::Released));
    step_player(&mut front, &mut clock);
    assert_close(pose(&front).0, before.0 - std::f32::consts::PI);
}

#[test]
fn t_inp_11_camera_adjustments_survive_character_selection() {
    use cs_client::settings::store::SettingsStore;
    use cs_engine::scene::camera::Camera;
    use cs_platform::input::{WheelSource, WheelSteps};
    use cs_profile::ProfileSource;

    let mut source = fixture::source(false, false).unwrap();
    let registry = cs_formats::layout::registry::ASSET_ID;
    let mut windows = String::from_utf8(source.read(registry, 32768).unwrap()).unwrap();
    windows.push_str("\n[exit_menu]\n");
    source.insert(registry, windows);
    let change_zone = ClientMessage::Emote { action: 8 };
    let script = WorldScript::new(OWN).on_send(
        change_zone.clone(),
        [(
            0,
            ServerMessage::ZoneChange {
                zone: 15,
                position: [12.0, 0.0, 8.0],
                heading: 0.0,
            },
        )],
    );
    let second = CHARACTERS
        .replace("slot = 0", "slot = 1")
        .replace("id = 42", "id = 43")
        .replace("Test Player", "Second Player");
    let port = StubConfig::parse(fixture::stub(&format!("{CHARACTERS}{second}"), "").as_bytes())
        .unwrap()
        .into_port(3, "|")
        .unwrap()
        .with_world_script(script);
    let (mut front, mut clock, _) = prepare_movement_session(port, &source, "0.05", |_| {});
    let settings_dir = tempfile::tempdir().unwrap();
    front.install_settings_store(
        SettingsStore::open(settings_dir.path(), &front.content.profile, true).unwrap(),
    );
    enter_stub_world(&mut front, &mut clock);
    front.settings_store().wait_for_worker().unwrap();
    let pose = |front: &FrontRuntime| {
        let mut camera = Camera::default();
        front
            .world_controls()
            .unwrap()
            .build_camera(&FlatWorld, &front.content.profile, None, &mut camera);
        (camera.yaw, camera.pitch, camera.distance)
    };
    let adjust = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        let position = CursorPosition { x: 700.0, y: 400.0 };
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Right,
            state: ButtonState::Pressed,
            position,
            synthetic: false,
        });
        front.queue_input(InputEvent::RawMotion { dx: 45.0, dy: 20.0 });
        front.queue_input(InputEvent::Wheel(WheelSteps {
            x: 0.0,
            y: 2.0,
            source: WheelSource::Lines,
        }));
        step_player(front, clock);
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Right,
            state: ButtonState::Released,
            position,
            synthetic: false,
        });
        step_player(front, clock);
    };
    let next = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        key(front, KeyCode::F9, true);
        step_player(front, clock);
        key(front, KeyCode::F9, false);
        step_player(front, clock);
    };
    step_player(&mut front, &mut clock);
    let default_orbit = pose(&front);
    key(&mut front, KeyCode::Home, true);
    adjust(&mut front, &mut clock);
    key(&mut front, KeyCode::Home, false);
    step_player(&mut front, &mut clock);
    let orbit = pose(&front);
    assert_ne!(orbit.0, default_orbit.0);
    assert_ne!(orbit.1, default_orbit.1);
    assert_ne!(orbit.2, default_orbit.2);

    next(&mut front, &mut clock);
    let default_behind = pose(&front);
    adjust(&mut front, &mut clock);
    let behind = pose(&front);
    assert_ne!(behind.1, default_behind.1);
    assert_ne!(behind.2, default_behind.2);
    front.send_world(change_zone).unwrap();
    for _ in 0..60 {
        step_player(&mut front, &mut clock);
        if front.screen() == Screen::World && front.world_player().unwrap().zone == 15 {
            break;
        }
    }
    assert_eq!(front.world_player().unwrap().zone, 15);
    let same_view = pose(&front);
    assert_close(same_view.1, behind.1);
    assert_close(same_view.2, behind.2);

    let leave = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        front.queue_action(ScreenAction::ExitMenuOpen);
        clock.run(front);
        front.queue_action(ScreenAction::ExitMenuReturnToCharacterSelect);
        run_until(front, clock, |front| front.screen() == Screen::CharacterSelect);
        assert!(front.world_controls().is_none());
        for _ in 0..4 {
            clock.run(front);
        }
    };
    leave(&mut front, &mut clock);
    front.queue_action(ScreenAction::SelectStart);
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
    front.settings_store().wait_for_worker().unwrap();
    step_player(&mut front, &mut clock);
    assert_eq!(front.world_controls().unwrap().camera.view().name(), "behind");
    let resumed = pose(&front);
    assert_close(resumed.1, behind.1);
    assert_close(resumed.2, behind.2);
    for _ in 0..3 {
        next(&mut front, &mut clock);
    }
    let resumed_orbit = pose(&front);
    assert_close(resumed_orbit.0, orbit.0);
    assert_close(resumed_orbit.1, orbit.1);
    assert_close(resumed_orbit.2, orbit.2);

    next(&mut front, &mut clock);
    leave(&mut front, &mut clock);
    front.queue_action(ScreenAction::SelectMove { slot: 1 });
    for _ in 0..4 {
        clock.run(&mut front);
    }
    front.queue_action(ScreenAction::SelectStart);
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
    front.settings_store().wait_for_worker().unwrap();
    step_player(&mut front, &mut clock);
    assert_eq!(front.world_player().unwrap().character.summary.id, 43);
    assert_eq!(front.world_controls().unwrap().camera.view().name(), "orbit");
    let other_character = pose(&front);
    assert_close(other_character.0, orbit.0);
    assert_close(other_character.1, orbit.1);
    assert_close(other_character.2, orbit.2);
}

#[test]
fn inp_063_approaches_a_moving_target_and_stops_in_reach() {
    let target = Vec3::Z * 6.0;
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 9.0, 0.0, 2, 0))
        .at(0, target_equipment(&[(6, 500)]))
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(
                0,
                entity_move(OTHER, 12, target.to_array(), 0.0, MoveMode::Stop, None),
            )],
        );
    let source = fixture::source(false, false).unwrap().with(
        CONTROLS_FILE,
        "[camera]\nstart_view = 'behind'\nclick_to_move = ['behind']\n[move]\nrun_on_enter = true",
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
    });
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert!(attack_messages(&recording).is_empty());
    let controls = front.world_controls().unwrap();
    assert_eq!(controls.mover.mode, Mode::Run);
    assert!(controls.mover.running);
    assert!(controls.mover.position.x > 0.0);
    assert!(recording.messages().iter().any(|entry| matches!(
        entry.message,
        // INP-084 (Q-1560): the chase heads straight for the target from its first report.
        ClientMessage::MoveInput { mode: MoveMode::Run, heading, .. } if (heading - std::f32::consts::FRAC_PI_2).abs() < 0.001
    )));

    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    for _ in 0..90 {
        target_step(&mut front, &mut clock, &mut picks);
        if !attack_messages(&recording).is_empty() {
            break;
        }
    }
    let controls = front.world_controls().unwrap();
    assert_eq!(controls.mover.mode, Mode::Stopped);
    assert!((2.0..=2.5).contains(&controls.mover.position.distance(target)));
    assert!(front.world_auto_attack());
    let messages = recording.messages();
    assert!(messages.iter().any(|entry| matches!(
        entry.message,
        ClientMessage::MoveInput {
            mode: MoveMode::Stop,
            ..
        }
    )));
    assert_eq!(
        attack_messages(&recording)
            .into_iter()
            .map(|entry| entry.message)
            .collect::<Vec<_>>(),
        [ClientMessage::AttackStart { target: OTHER }]
    );
}

// TST-044, INP-084 (Q-2055): after a correction mid-approach the chase arrives within reach and swings; every
// step is the frame's whole step, the last one not cut to the reach boundary, so it stops at most one step inside.
#[test]
fn t_tst_044_fast_approach_stops_at_reach_after_a_correction() {
    let mut spawn = target_spawn(OTHER, EntityKind::Monster, 7.0, 0.0, 2, 0);
    let ServerMessage::EntitySpawn { reach_radius, .. } = &mut spawn else {
        unreachable!()
    };
    *reach_radius = Some(6.0);
    let script = WorldScript::new(OWN).at(0, spawn).on_send(
        ClientMessage::Emote { action: 1 },
        [(
            0,
            ServerMessage::MoveCorrection {
                seq: 0,
                position: [4.5, 0.0, 0.0],
                heading: std::f32::consts::FRAC_PI_2,
            },
        )],
    );
    let source = fixture::source(false, false).unwrap().with(
        CONTROLS_FILE,
        "[camera]\nstart_view='orbit'\n[move]\nrun_speed=7.0\nsmooth_turn_rate=100.0\nblock_factor=0.0",
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    // Press without stepping the release frame so the correction applies during the approach.
    key(&mut front, KeyCode::KeyR, true);
    target_step(&mut front, &mut clock, &mut picks);
    // One whole step: 7 m/s over the test clock's 0.05 s frame. The target does not block (INP-090), which would
    // otherwise hold the player about 1.1 m off, outside this fixture's 0.5 m attack distance.
    let full = 0.35;
    assert_close(front.world_controls().unwrap().mover.position.x, full);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    key(&mut front, KeyCode::KeyR, false);
    let mut last_travel = 0.0;
    for _ in 0..40 {
        let before = front.world_controls().unwrap().mover.position;
        target_step(&mut front, &mut clock, &mut picks);
        let travel = (front.world_controls().unwrap().mover.position - before).length();
        if travel > 0.0 {
            last_travel = travel;
        }
    }

    let mover = &front.world_controls().unwrap().mover;
    assert_eq!(mover.mode, Mode::Stopped);
    assert!(
        (last_travel - full).abs() < 0.0001,
        "the last step was cut to {last_travel} m, not the whole {full} m"
    );
    // Reach ends 0.5 m short of the target at x = 7; the stop lies past that boundary by less than one step.
    assert!(
        (6.5..6.5 + full).contains(&mover.position.x),
        "approach stopped at {:?} with {full} m steps",
        mover.position
    );
    assert!(front.world_auto_attack());
    let messages: Vec<_> = recording
        .messages()
        .into_iter()
        .map(|entry| entry.message)
        .collect();
    let Some(attack) = messages
        .iter()
        .position(|message| *message == (ClientMessage::AttackStart { target: OTHER }))
    else {
        panic!("no attack after arrival: {messages:?}");
    };
    assert!(messages[..attack].iter().any(|message| matches!(
        message,
        ClientMessage::MoveInput { mode: MoveMode::Stop, position, .. }
            if (6.5..6.5 + full).contains(&position[0])
    )));
    assert!(!messages[attack + 1..].iter().any(|message| matches!(
        message,
        ClientMessage::MoveInput {
            mode: MoveMode::Run | MoveMode::Walk,
            ..
        } | ClientMessage::AttackStop
            | ClientMessage::AttackStart { .. }
    )));
}

#[test]
fn q_1540_move_back_cancels_auto_attack_and_its_chase() {
    let script = WorldScript::new(OWN).at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 12.0, 2, 0));
    let source = fixture::source(false, false)
        .unwrap()
        .with(CONTROLS_FILE, "[camera]\nstart_view='orbit'");
    let (mut front, mut clock, recording) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert_ne!(front.world_controls().unwrap().mover.mode, Mode::Stopped);
    key(&mut front, KeyCode::KeyS, true);
    target_step(&mut front, &mut clock, &mut picks);
    assert!(!front.world_auto_attack());
    assert_eq!(front.world_controls().unwrap().mover.mode, Mode::Back);
    assert_eq!(
        attack_messages(&recording).last().unwrap().message,
        ClientMessage::AttackStop
    );
    key(&mut front, KeyCode::KeyS, false);
    target_step(&mut front, &mut clock, &mut picks);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(front.world_controls().unwrap().mover.mode, Mode::Stopped);
}

fn swing_stats(attack_interval: Option<f32>) -> ServerMessage {
    ServerMessage::SelfStats {
        hp: 100,
        hp_max: 100,
        mp: 0,
        mp_max: 0,
        stats: vec![],
        experience: 0,
        hp_source: None,
        attack_interval,
        attack_reach: None,
        attack_centre_limit: None,
    }
}

#[test]
fn q_1541_chase_waits_for_the_last_own_swing_when_enabled() {
    for (wait, policy, interval) in [
        (false, "on_result", Some(1.0)),
        (true, "on_result", None),
        (true, "on_result", Some(1.0)),
        (true, "predicted", Some(1.0)),
    ] {
        let result = ServerMessage::AttackResult {
            attacker: OWN,
            target: OTHER,
            damage: 1,
            target_hp_pct: 99,
            result: AttackOutcome::Hit,
            kind: None,
        };
        let start = ClientMessage::AttackStart { target: OTHER };
        let mut script = WorldScript::new(OWN)
            .at(0, swing_stats(interval))
            .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 0.3, 2, 0))
            .on_send(
                ClientMessage::Emote { action: 1 },
                [
                    (0, swing_stats(None)),
                    (
                        0,
                        entity_move(OTHER, 12, [3.0, 0.0, 12.0], 0.0, MoveMode::Stop, Some(0.0)),
                    ),
                ],
            );
        if policy == "on_result" {
            script = script.on_send(start, [(0, result)]);
        }
        let source = fixture::source(false, false)
            .unwrap()
            .with(
                cs_profile::MANIFEST_ID,
                "name='test-front'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['entities']",
            )
            .with(
                CONTROLS_FILE,
                format!("[camera]\nstart_view='orbit'\n[controls]\nchase_after_swing={wait}"),
            )
            .with("profile/entities/entities.toml", format!("own_swing='{policy}'"));
        let (mut front, mut clock, _) = movement_session_from(script, &source, npc_templates);
        let mut picks = PickFixture::default();
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
        assert!(front.world_auto_attack());
        let start = front.front_time().now;
        let position = front.world_controls().unwrap().mover.position;
        let heading = front.world_controls().unwrap().mover.heading;
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        if wait && interval.is_some() {
            for _ in 0..17 {
                target_step(&mut front, &mut clock, &mut picks);
                let mover = &front.world_controls().unwrap().mover;
                assert_eq!(
                    mover.mode,
                    Mode::Stopped,
                    "{policy} at {}",
                    front.front_time().now - start
                );
                assert_eq!(mover.position, position);
                assert_eq!(mover.heading, heading);
            }
        }
        for _ in 0..5 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        assert!(front.world_auto_attack());
        assert_ne!(
            front.world_controls().unwrap().mover.mode,
            Mode::Stopped,
            "chase did not start with {policy}, wait={wait}, interval={interval:?}"
        );
    }
}

#[test]
fn inp_085_starts_chasing_during_auto_run() {
    let script = WorldScript::new(OWN).at(0, target_spawn(OTHER, EntityKind::Monster, 9.0, 0.0, 2, 0));
    let source = fixture::source(false, false)
        .unwrap()
        .with(CONTROLS_FILE, "[camera]\nstart_view = 'orbit'");
    let (mut front, mut clock, _) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    picks.body(OTHER, true, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyE);
    let before = front.world_controls().unwrap().mover.position;
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);

    assert!(front.world_auto_attack());
    let mover = &front.world_controls().unwrap().mover;
    assert!(!mover.auto_run);
    // The chase takes over the auto-run and heads straight for the target (INP-084, Q-1560).
    let to_target = Vec3::new(9.0, 0.0, 0.0) - mover.position;
    assert_close(mover.heading, to_target.x.atan2(to_target.z));
    assert!(mover.position.x > before.x);
}

#[test]
fn inp_085_chases_at_a_walk_with_the_walk_preference() {
    let script = WorldScript::new(OWN).at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 12.0, 2, 0));
    let source = fixture::source(false, false).unwrap().with(
        CONTROLS_FILE,
        "[camera]\nstart_view = 'orbit'\n[move]\nrun_on_enter = false",
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    let start = front.world_controls().unwrap().mover.position;
    for _ in 0..4 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    let mover = &front.world_controls().unwrap().mover;
    assert_eq!(mover.mode, Mode::Walk);
    assert!(mover.position.z > start.z);
    assert!(recording.messages().iter().any(|entry| matches!(
        entry.message,
        ClientMessage::MoveInput {
            mode: MoveMode::Walk,
            ..
        }
    )));
    assert!(attack_messages(&recording).is_empty());
}

#[test]
fn inp_063_stops_approaching_when_the_target_is_lost() {
    for loss in [
        ServerMessage::EntityDespawn {
            id: OTHER,
            reason: DespawnReason::OutOfRange,
        },
        ServerMessage::Death {
            id: OTHER,
            killer: None,
        },
    ] {
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 12.0, 2, 0))
            .on_send(ClientMessage::Emote { action: 1 }, [(0, loss)]);
        let source = fixture::source(false, false).unwrap().with(
            CONTROLS_FILE,
            "[camera]\nstart_view = 'orbit'\n[move]\nrun_on_enter = true",
        );
        let (mut front, mut clock, recording) = movement_session_from(script, &source, npc_templates);
        let mut picks = PickFixture::default();
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
        assert_eq!(front.world_controls().unwrap().mover.mode, Mode::Run);
        let before = front.world_controls().unwrap().mover.position;
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        target_step(&mut front, &mut clock, &mut picks);

        assert!(!front.world_auto_attack());
        let mover = &front.world_controls().unwrap().mover;
        assert_eq!(mover.mode, Mode::Stopped);
        assert_eq!(mover.position, before);
        assert!(matches!(
            recording.messages().last().unwrap().message,
            ClientMessage::MoveInput {
                mode: MoveMode::Stop,
                ..
            }
        ));
    }
}

#[test]
fn inp_063_does_not_approach_outside_click_to_move() {
    let script = WorldScript::new(OWN).at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 9.0, 2, 0));
    let source = fixture::source(false, false)
        .unwrap()
        .with(CONTROLS_FILE, "[camera]\nstart_view = 'behind'");
    let (mut front, mut clock, recording) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert_eq!(front.world_controls().unwrap().mover.mode, Mode::Stopped);
    assert!(!recording.messages().iter().any(|entry| matches!(
        entry.message,
        ClientMessage::MoveInput {
            mode: MoveMode::Run | MoveMode::Walk,
            ..
        }
    )));
}

#[test]
fn t_inp_12_right_drag_uses_the_configured_motion_and_cursor_hold() {
    for (hold, raw) in [(true, true), (true, false), (false, true), (false, false)] {
        let source = fixture::source(false, false)
            .unwrap()
            .with(CONTROLS_FILE, "[camera]\nstart_view = 'behind'");
        let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, |_| {});
        let setting = "input.hold_cursor_on_drag";
        assert!(front.input.settings.hold_cursor_on_drag);
        front
            .settings_store()
            .commit(setting, toml::Value::Boolean(hold))
            .unwrap();
        front
            .settings_store()
            .commit(
                "input.drag_motion",
                toml::Value::String(if raw { "raw" } else { "cursor" }.into()),
            )
            .unwrap();
        assert!(front.input.settings.hold_cursor_on_drag);

        let press = CursorPosition { x: 650.0, y: 400.0 };
        let moved = CursorPosition { x: 685.0, y: 389.0 };
        let button = |state, position| InputEvent::MouseButton {
            button: MouseButton::Right,
            state,
            position,
            synthetic: false,
        };
        front.queue_input(button(ButtonState::Pressed, press));
        step_player(&mut front, &mut clock);
        assert_eq!(front.input.settings.hold_cursor_on_drag, hold);
        assert_eq!(front.input.cursor_hold(), None);
        assert!(!front.ui.cursor.hidden);
        let heading = front.world_controls().unwrap().mover.heading;

        front.queue_input(InputEvent::CursorMoved(moved));
        front.queue_input(InputEvent::RawMotion { dx: 12.0, dy: -7.0 });
        step_player(&mut front, &mut clock);
        assert_eq!(front.input.cursor_hold(), hold.then_some(press));
        assert_eq!(
            front.input.frame.mouse.cursor,
            Some(if hold { press } else { moved })
        );
        let dx = if raw { 12.0 } else { 35.0 };
        assert_eq!(
            front.input.frame.mouse.drag_delta,
            [dx, if raw { -7.0 } else { -11.0 }]
        );
        assert_close(
            front.world_controls().unwrap().mover.heading,
            heading - 0.0010472 * dx as f32,
        );
        assert_eq!(front.ui.cursor.hidden, hold);
        step_player(&mut front, &mut clock);
        assert_eq!(front.ui.cursor.hidden, hold);
        assert_eq!(front.input.cursor_hold(), hold.then_some(press));
        assert_eq!(front.input.frame.mouse.drag_delta, [0.0; 2]);

        // A frame without raw motion reads the cursor in either mode (PLAT-022): devices such as touchpads send
        // none, and some backends stop it during the hold.
        let next = CursorPosition { x: 690.0, y: 390.0 };
        front.queue_input(InputEvent::CursorMoved(next));
        step_player(&mut front, &mut clock);
        let expected = if hold { [40.0, -10.0] } else { [5.0, 1.0] };
        assert_eq!(front.input.frame.mouse.drag_delta, expected);

        front.queue_input(button(ButtonState::Released, moved));
        step_player(&mut front, &mut clock);
        assert_eq!(front.input.cursor_hold(), None);
        assert_eq!(
            front.input.frame.mouse.cursor,
            Some(if hold { press } else { moved })
        );
        if !hold {
            step_player(&mut front, &mut clock);
        }
        assert!(!front.ui.cursor.hidden);
    }
}

fn attack_source(view: &str) -> cs_profile::MemorySource {
    fixture::source(false, false)
        .unwrap()
        .with(
            CONTROLS_FILE,
            format!("[controls]\nattack_facing_dot = 0.7\n[camera]\nstart_view = '{view}'"),
        )
        .with(
            "strings/en/controls.toml",
            r#"
"controls.attack_start" = "Attack {name}"
"controls.attack_stop" = "Attack stopped"
"controls.attack_unreachable" = "Target unreachable"
"#,
        )
}

#[test]
fn t_inp_06_facing_changes_stop_and_resume_silently_after_a_smooth_turn() {
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 0.3, 2, 0))
        // The target steps to the side within the frame: a fast move there, then the stop (a stop alone keeps the
        // last pace, ENT-031, Q-2683).
        .on_send(
            ClientMessage::Emote { action: 1 },
            [
                (
                    0,
                    entity_move(OTHER, 11, [0.3, 0.0, 0.0], 0.0, MoveMode::Run, Some(100.0)),
                ),
                (
                    0,
                    entity_move(OTHER, 12, [0.3, 0.0, 0.0], 0.0, MoveMode::Stop, Some(0.0)),
                ),
            ],
        );
    let (mut front, mut clock, log) = movement_session_from(script, &attack_source("orbit"), npc_templates);
    let mut picks = PickFixture::default();
    picks.body(OTHER, true, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    for _ in 0..5 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    let line_count = front.hud().unwrap().lines().len();
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    let heading = front.world_controls().unwrap().mover.heading;
    assert!((0.0..0.4).contains(&heading) && heading > 0.0);
    let start = ClientMessage::AttackStart { target: OTHER };
    let packets = |log: &Recording| {
        attack_messages(log)
            .into_iter()
            .map(|entry| entry.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(packets(&log), [start.clone(), ClientMessage::AttackStop]);
    for _ in 0..8 {
        target_step(&mut front, &mut clock, &mut picks);
        let mover = &front.world_controls().unwrap().mover;
        assert_eq!(mover.position, Vec3::ZERO);
        if mover.heading.sin() <= 0.7 {
            assert_eq!(attack_messages(&log).len(), 2);
        }
    }
    assert_eq!(packets(&log), [start.clone(), ClientMessage::AttackStop, start]);
    assert_eq!(front.hud().unwrap().lines().len(), line_count);
    assert!(front.world_auto_attack());
}

#[test]
fn t_inp_06_switch_on_prints_unreachable_after_attack_start() {
    for (x, z, protected) in [(0.0, -0.3, false), (0.0, 9.0, false), (0.0, 0.3, true)] {
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(OTHER, EntityKind::Monster, x, z, 2, 0))
            .at(
                0,
                ServerMessage::EntityState {
                    id: OWN,
                    hp_pct: 100,
                    state: if protected {
                        cs_client::session::messages::state_bits::PROTECTED
                    } else {
                        0
                    },
                },
            )
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(
                    0,
                    ServerMessage::EntityState {
                        id: OWN,
                        hp_pct: 100,
                        state: 0,
                    },
                )],
            );
        let (mut front, mut clock, log) =
            movement_session_from(script, &attack_source("behind"), npc_templates);
        let mut picks = PickFixture::default();
        picks.body(OTHER, true, true);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
        let lines = front.hud().unwrap().lines();
        let mut lines = lines.iter().rev();
        assert_eq!(lines.next().unwrap().text, "Target unreachable");
        assert!(lines.next().unwrap().text.starts_with("Attack "));
        assert!(attack_messages(&log).is_empty());
        assert_close(front.world_controls().unwrap().mover.heading, 0.0);
        if protected {
            front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
            target_step(&mut front, &mut clock, &mut picks);
            assert_eq!(
                attack_messages(&log)[0].message,
                ClientMessage::AttackStart { target: OTHER }
            );
        }
    }
}

#[test]
fn t_inp_06_matching_automatic_skill_sends_one_start_and_never_approaches() {
    for (slot, should_match) in [(6, false), (9, true)] {
        let start = ClientMessage::AttackStart { target: OTHER };
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(OTHER, EntityKind::Monster, 10.0, 0.0, 2, 0))
            .at(0, target_equipment(&[(slot, 500)]))
            .on_send(
                start.clone(),
                [(
                    0,
                    ServerMessage::SkillFailed {
                        seq: None,
                        cast: None,
                        skill: 17,
                        code: cs_client::session::messages::SkillCode::TooFar,
                        detail: None,
                        caster: None,
                    },
                )],
            );
        let source = attack_source("orbit")
            .with(cs_profile::MANIFEST_ID, "name = 'attack-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['skills']")
            .with(
            "profile/skills.toml",
            "auto_attack = [{classes = [1], weapon_kinds = [7], hand = 'left', skill = 17}]\nauto_attack_on_fail = 'continue'",
        )
            // SKC-090: a profile with a skills file supplies the class offer in its default language.
            .with("strings/en/skills.toml", "'skills.class.offer'='Change class?'");
        let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
            npc_templates(content);
            targeting_items(content);
        });
        let mut picks = PickFixture::default();
        picks.body(OTHER, true, true);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        key(&mut front, KeyCode::KeyR, true);
        target_step(&mut front, &mut clock, &mut picks);
        key(&mut front, KeyCode::KeyR, false);
        assert_eq!(attack_messages(&log).len(), usize::from(should_match));
        for _ in 0..10 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        let mover = &front.world_controls().unwrap().mover;
        if should_match {
            assert_eq!(mover.mode, Mode::Stopped);
            assert_eq!(mover.position, Vec3::ZERO);
            assert_close(mover.heading, 0.0);
            assert_eq!(attack_messages(&log).len(), 1);
            assert_eq!(attack_messages(&log)[0].message, start);
            assert!(front.world_auto_attack());
        } else {
            assert!(mover.position.x > 0.0);
            assert!(attack_messages(&log).is_empty());
        }
    }
}

#[test]
fn t_inp_08_distant_ctrl_press_and_double_click_follow_before_attacking() {
    for ctrl in [true, false] {
        // On a ledge 20 m up: the follow arrives on the horizontal distance, like the
        // attackable test, so the ledge is still reached (INP-084, Q-1295, Q-1562).
        let mut spawn = target_spawn(OTHER, EntityKind::Monster, 10.0, 0.0, 2, 0);
        if let ServerMessage::EntitySpawn { position, .. } = &mut spawn {
            position[1] = 20.0;
        }
        let script = WorldScript::new(OWN)
            .at(0, spawn)
            .at(0, target_equipment(&[(6, 500)]));
        let (mut front, mut clock, log) = movement_session_from(script, &attack_source("orbit"), |content| {
            npc_templates(content);
            targeting_items(content);
        });
        let mut picks = PickFixture::default();
        picks.body(OTHER, true, true);
        if ctrl {
            key(&mut front, KeyCode::ControlLeft, true);
        } else {
            click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        }
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        key(&mut front, KeyCode::ControlLeft, false);
        let mover = &front.world_controls().unwrap().mover;
        assert_close(mover.heading, std::f32::consts::FRAC_PI_2);
        assert_eq!(mover.mode, Mode::Run);
        assert!(!front.world_auto_attack());
        assert!(attack_messages(&log).is_empty());
        for _ in 0..50 {
            if !attack_messages(&log).is_empty() {
                break;
            }
            target_step(&mut front, &mut clock, &mut picks);
        }
        let mover = &front.world_controls().unwrap().mover;
        assert_eq!(mover.mode, Mode::Stopped);
        // The 2.5 m reach is measured across: it stops 2.5 m short of the column, or up to one whole
        // run step (4.5 m/s over a 0.05 s frame) further in (Q-2055).
        assert!(
            (7.5..7.5 + 4.5 * 0.05).contains(&mover.position.x),
            "stopped at {}",
            mover.position.x
        );
        assert_eq!(
            attack_messages(&log)[0].message,
            ClientMessage::AttackStart { target: OTHER }
        );
    }
}

#[test]
fn t_inp_08_a_follow_stops_on_death_or_despawn() {
    for loss in [
        ServerMessage::Death {
            id: OTHER,
            killer: None,
        },
        ServerMessage::EntityDespawn {
            id: OTHER,
            reason: DespawnReason::OutOfRange,
        },
    ] {
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 10.0, 2, 0))
            .on_send(ClientMessage::Emote { action: 1 }, [(0, loss)]);
        let (mut front, mut clock, log) =
            movement_session_from(script, &attack_source("orbit"), npc_templates);
        let mut picks = PickFixture::default();
        picks.body(OTHER, true, true);
        key(&mut front, KeyCode::ControlLeft, true);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        key(&mut front, KeyCode::ControlLeft, false);
        let mover = &front.world_controls().unwrap().mover;
        assert_eq!(mover.mode, Mode::Run);
        let before = mover.position;
        assert!(!front.world_auto_attack());
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(front.world_controls().unwrap().mover.position, before);
        assert_eq!(front.world_controls().unwrap().mover.mode, Mode::Stopped);
        assert!(attack_messages(&log).is_empty());
        assert!(matches!(
            log.messages().last().unwrap().message,
            ClientMessage::MoveInput {
                mode: MoveMode::Stop,
                ..
            }
        ));
    }
}

#[test]
fn t_inp_08_main_cast_pauses_chase_and_turning() {
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 10.0, 2, 0))
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(
                0,
                entity_move(OTHER, 18, [10.0, 0.0, 0.0], 0.0, MoveMode::Stop, None),
            )],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &attack_source("orbit"), npc_templates);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    let before = front.world_controls().unwrap().mover.position;
    front.set_main_cast_pending(true);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    for _ in 0..4 {
        target_step(&mut front, &mut clock, &mut picks);
        let mover = &front.world_controls().unwrap().mover;
        assert_eq!(mover.mode, Mode::Stopped);
        assert_eq!(mover.position, before);
        assert_close(mover.heading, 0.0);
    }
    front.set_main_cast_pending(false);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(front.world_controls().unwrap().mover.mode, Mode::Run);
    // The chase turns at once toward the target's drawn position, not smoothly (INP-084, Q-1560).
    let mover = &front.world_controls().unwrap().mover;
    let to_target = store(&front).get(OTHER).unwrap().motion.displayed.position - mover.position;
    assert_close(mover.heading, to_target.x.atan2(to_target.z));
}

/// INP-062, HUD-051, SKC-057 (Q-2644): during the own main cast the nearest-enemy key's selection is refused, so the
/// selection stays as it was and no `Target` goes out, but the character still turns smoothly toward the enemy the key
/// found, as it does when the key selects.
#[test]
fn t_inp_06_q2644_the_nearest_enemy_key_turns_under_the_cast_lock() {
    const NEARER: u32 = 12;
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 6.0, 2, 0))
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(0, target_spawn(NEARER, EntityKind::Monster, 3.0, 0.0, 2, 0))],
        );
    let (mut front, mut clock, recording) =
        movement_session_from(script, &attack_source("orbit"), npc_templates);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    assert_eq!(front.world_target(), Some(Selection::Entity(OTHER)));
    let heading = front.world_controls().unwrap().mover.heading;
    assert_close(heading, 0.0);
    front.set_main_cast_pending(true);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    assert!(store(&front).get(NEARER).is_some());
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    assert_eq!(front.world_target(), Some(Selection::Entity(OTHER)));
    let turning = front.world_controls().unwrap().mover.heading;
    assert!(turning > heading + 0.01, "{turning} after {heading}");
    for _ in 0..20 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    let mover = &front.world_controls().unwrap().mover;
    let to_nearer = store(&front).get(NEARER).unwrap().motion.displayed.position - mover.position;
    assert_close(mover.heading, to_nearer.x.atan2(to_nearer.z));
    assert_eq!(front.world_target(), Some(Selection::Entity(OTHER)));
    assert!(
        !target_messages(&recording).contains(&ClientMessage::Target { target: Some(NEARER) }),
        "{:?}",
        target_messages(&recording)
    );
    front.set_main_cast_pending(false);
}

#[test]
fn t_inp_06_near_presses_ignore_facing_at_activation_but_respect_protection() {
    for (ctrl, protected) in [(true, false), (false, false), (true, true), (false, true)] {
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(OTHER, EntityKind::Monster, 0.3, 0.0, 2, 0))
            .at(
                0,
                ServerMessage::EntityState {
                    id: OWN,
                    hp_pct: 100,
                    state: if protected {
                        cs_client::session::messages::state_bits::PROTECTED
                    } else {
                        0
                    },
                },
            );
        let (mut front, mut clock, log) =
            movement_session_from(script, &attack_source("orbit"), npc_templates);
        let mut picks = PickFixture::default();
        picks.body(OTHER, true, true);
        if ctrl {
            key(&mut front, KeyCode::ControlLeft, true);
        } else {
            click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        }
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        assert_eq!(front.world_auto_attack(), !protected);
        assert!(attack_messages(&log).is_empty());
        assert_eq!(front.world_controls().unwrap().mover.position, Vec3::ZERO);
    }
}

#[test]
fn t_inp_08_chase_keeps_an_existing_click_destination() {
    let script = WorldScript::new(OWN).at(0, target_spawn(OTHER, EntityKind::Monster, 9.0, 0.0, 2, 0));
    let source = fixture::source(false, false).unwrap().with(
        CONTROLS_FILE,
        "[camera]\nstart_view = 'orbit'\n[move]\nclick_min = 0.0",
    );
    let (mut front, mut clock, _) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    let destination = front.world_controls().unwrap().mover.destination.unwrap();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert_eq!(
        front.world_controls().unwrap().mover.destination,
        Some(destination)
    );
}

// REF-033, INP-111: a replayed right `drag` step of 1000 px over 5 s turns the third-person view evenly, by the mouse
// gain × each tick's step, to 1000 × gain at 5 s, in `cursor` and `raw` drag motion alike. Under the client's cursor
// hold the replay puts the cursor at the held position plus each tick's step, as a real pointer warped back to the
// press position moves, so the client reads only that tick's step and never the distance from the press.
#[cfg(feature = "dev")]
#[test]
fn ref_033_replayed_right_drag_turns_the_view_evenly_under_the_cursor_hold() {
    const GAIN: f32 = 0.0010472;
    let press = CursorPosition { x: 12.0, y: 300.0 };
    for (rate, motion) in [(10.0, "cursor"), (30.0, "cursor"), (10.0, "raw")] {
        let source = fixture::source(false, false)
            .unwrap()
            .with(CONTROLS_FILE, "[camera]\nstart_view = 'behind'");
        let (mut front, mut clock, _) =
            movement_session_at_step(WorldScript::new(OWN), &source, &format!("{}", 1.0 / rate), |_| {});
        front
            .settings_store()
            .commit("input.drag_motion", toml::Value::String(motion.into()))
            .unwrap();
        assert!(front.input.settings.hold_cursor_on_drag);
        let start = front.world_controls().unwrap().mover.heading;
        let mut turned = Vec::new();
        let mut holds = Vec::new();
        cs_client::capture::play_step(
            "t = 0\naction = 'drag'\nbutton = 'right'\nx1 = 12\ny1 = 300\nx2 = 1012\ny2 = 300\nduration = 5.0",
            rate,
            |events| {
                for event in events {
                    front.queue_input(event);
                }
                clock.run(&mut front);
                let _ = front.step_world(
                    &FlatWorld,
                    cs_platform::window::PixelSize {
                        width: 1024,
                        height: 768,
                    },
                );
                let heading = front.world_controls().unwrap().mover.heading;
                let delta = (start - heading + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                    - std::f32::consts::PI;
                turned.push(delta);
                holds.push(front.input.cursor_hold());
                front.input.cursor_hold()
            },
        )
        .unwrap();
        // The press, 5 s of movement ticks and the release.
        let moves = (5.0 * rate) as usize;
        assert_eq!(turned.len(), moves + 2, "{rate} {motion}");
        let step = 1000.0 / moves as f32;
        for (tick, &psi) in turned.iter().enumerate() {
            let expected = GAIN * step * tick.min(moves) as f32;
            assert!(
                (psi - expected).abs() < 1e-4,
                "{motion} at rate {rate}: tick {tick} ({:.2} s) turned {psi}, not {expected}; {turned:?}",
                tick as f64 / rate
            );
        }
        // g × 1000 = 1.0472 rad at 5 s.
        assert!(
            (turned[moves] - GAIN * 1000.0).abs() < 1e-4,
            "{motion} at rate {rate}"
        );
        // The client held the cursor at the press position from the first moving tick until the release.
        assert_eq!(holds[0], None);
        assert!(
            holds[1..=moves].iter().all(|&hold| hold == Some(press)),
            "{holds:?}"
        );
        assert_eq!(holds[moves + 1], None);
        assert_eq!(front.input.frame.mouse.cursor, Some(press));
    }
}
