//! GST-197 harness coverage for the headless T-INP, T-ENT and T-HUD suites.

#![allow(clippy::unwrap_used)]

use std::time::Duration;

use cs_client::{
    front::{
        FrontOptions, FrontRuntime, Screen, ScreenAction, StartupChecks,
        messages::{ClientMessage as FrontRequest, Credential, SessionRole},
        roles::FrontContent,
        session::{SessionEvent, SessionPort},
        stub::{StubConfig, StubPort},
    },
    session::{
        messages::{
            AttackOutcome, ChatChannel, ChatSender, ClientMessage, EntityKind, MoveMode, ServerMessage,
        },
        stub::{RecordedMessage, WorldScript},
    },
};
use cs_engine::{clock::FrameClock, frame::FrameLoop};
use cs_profile::{
    Profile,
    engine::{engine_tables, profile_schema},
};
use cs_testdata::front::login as fixture;

const WORLD: SessionRole = SessionRole::World;
const OWN: u32 = 10;
const OTHER: u32 = 11;
const CHARACTERS: &str = r#"
[[characters]]
slot = 0
id = 42
name = "Test Player"
nation = 1
race = 1
class = 1
level = 7
zone = 14
"#;

fn stub(script: WorldScript, answers: &str) -> StubPort {
    StubConfig::parse(fixture::stub(CHARACTERS, answers).as_bytes())
        .unwrap()
        .into_port(3, "|")
        .unwrap()
        .with_world_script(script)
}

fn select(port: &mut StubPort) {
    port.send(WORLD, FrontRequest::SelectCharacter { id: 42 })
        .unwrap();
}

fn world_event(message: ServerMessage) -> Option<SessionEvent> {
    Some(SessionEvent::WorldMessage(message))
}

// Transport round trip supporting T-INP-09 and T-INP-10.
#[test]
fn world_move_round_trip_records_the_stub_tick() {
    let input = ClientMessage::MoveInput {
        seq: 127,
        tick: 400,
        position: [10.0, 2.0, -4.5],
        heading: 0.5,
        mode: MoveMode::Back,
        speed: Some(-2.0),
    };
    let correction = ServerMessage::MoveCorrection {
        seq: 127,
        position: [9.5, 2.0, -4.5],
        heading: 0.5,
    };
    let script = WorldScript::new(OWN).on_send(input.clone(), [(2, correction.clone())]);
    let mut port = stub(script, "[answers.select]\ndelay = 0.5");

    port.advance(10.0);
    port.connect(WORLD, "fixture", 1).unwrap();
    assert_eq!(port.poll(), Some(SessionEvent::Connected(WORLD)));
    select(&mut port);
    assert!(port.send_world(input.clone()).is_err());
    assert_eq!(port.poll(), None);

    let start = 10.5;
    port.advance(start);
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(ServerMessage::EnterWorld {
            entity: OWN,
            character,
            tick: 0,
            tick_rate: 30,
            ..
        })) if character.id == 42 && character.zone == 14
    ));
    port.advance(start + 4.0 / 30.0);
    port.send_world(input.clone()).unwrap();
    assert_eq!(
        port.world_recording().messages(),
        [RecordedMessage {
            tick: 4,
            message: input
        }]
    );
    port.advance(start + 5.0 / 30.0);
    assert_eq!(port.poll(), None);
    port.advance(start + 6.0 / 30.0);
    assert_eq!(port.poll(), world_event(correction));
    assert_eq!(port.poll(), None);
}

fn hp(change: i32) -> ServerMessage {
    ServerMessage::TargetHp {
        id: OTHER,
        hp: 10,
        hp_max: 10,
        change,
    }
}

// Ordering and repeated polls support T-ENT-07 and T-HUD-05.
#[test]
fn world_events_share_stable_tick_order_and_replies_are_consumed_once() {
    let request = ClientMessage::TargetHpRequest { target: OTHER };
    let unmatched = ClientMessage::TargetHpRequest { target: OWN };
    let script = WorldScript::new(OWN)
        .at(5, hp(50))
        .at(2, hp(20))
        .at(2, hp(21))
        .at(40, hp(400))
        .on_send(request.clone(), [(3, hp(51)), (0, hp(22)), (3, hp(52))])
        .on_send(request.clone(), [(0, hp(53))]);
    let mut port = stub(script, "");
    port.connect(WORLD, "fixture", 1).unwrap();
    assert_eq!(port.poll(), Some(SessionEvent::Connected(WORLD)));
    select(&mut port);
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(ServerMessage::EnterWorld { .. }))
    ));
    assert_eq!(port.poll(), None);

    port.advance(2.0 / 30.0);
    port.send_world(unmatched.clone()).unwrap();
    port.send_world(request.clone()).unwrap();
    assert_eq!(port.poll(), world_event(hp(20)));
    assert_eq!(port.poll(), world_event(hp(21)));
    assert_eq!(port.poll(), world_event(hp(22)));
    assert_eq!(port.poll(), None);

    port.advance(5.0 / 30.0);
    port.send_world(request.clone()).unwrap();
    port.send_world(request.clone()).unwrap();
    for change in 50..=53 {
        assert_eq!(port.poll(), world_event(hp(change)));
    }
    assert_eq!(port.poll(), None);
    assert_eq!(
        port.world_recording().messages(),
        [
            RecordedMessage {
                tick: 2,
                message: unmatched
            },
            RecordedMessage {
                tick: 2,
                message: request.clone()
            },
            RecordedMessage {
                tick: 5,
                message: request.clone()
            },
            RecordedMessage {
                tick: 5,
                message: request.clone()
            },
        ]
    );

    port.send(WORLD, FrontRequest::ReturnToCharacterSelect).unwrap();
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::Message {
            message: cs_client::front::messages::ServerMessage::CharacterList { .. },
            ..
        })
    ));
    assert!(port.send_world(request.clone()).is_err());
    port.advance(2.0);
    assert_eq!(port.poll(), None);
    select(&mut port);
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(ServerMessage::EnterWorld { .. }))
    ));
    port.send_world(request.clone()).unwrap();
    assert_eq!(
        port.world_recording().messages().last(),
        Some(&RecordedMessage {
            tick: 0,
            message: request
        })
    );
    assert_eq!(port.poll(), world_event(hp(22)));
}

fn run_until(front: &mut FrontRuntime, clock: &mut FrameLoop, ready: impl Fn(&FrontRuntime) -> bool) {
    for _ in 0..200 {
        if ready(front) {
            return;
        }
        clock.run(front);
    }
    assert!(ready(front), "condition not reached: {:?}", front.state());
}

fn drain_world(front: &mut FrontRuntime) -> Vec<ServerMessage> {
    std::iter::from_fn(|| front.poll_world()).collect()
}

// Headless transport exercise supporting T-ENT-01, T-HUD-05, T-HUD-12 and T-HUD-16.
#[test]
fn world_screen_drives_a_scripted_chat_fight_and_respawn() {
    let spawn = ServerMessage::EntitySpawn {
        id: OTHER,
        kind: EntityKind::Monster,
        template: 3,
        name: String::new(),
        position: [4.0, 0.0, 2.0],
        heading: 0.0,
        nation: 0,
        level: 7,
        hp_pct: 100,
        state: 0,
        appearance: Vec::new(),
        equipment: Vec::new(),
        zone_object: None,
        form: None,
        player: None,
        wear: None,
        social: None,
        standing: None,
        companion: None,
        reach_radius: None,
        arrival: None,
        npc_type: None,
    };
    let chat = ClientMessage::ChatSend {
        channel: ChatChannel::Say,
        to: None,
        text: "Ready".into(),
    };
    let echo = ServerMessage::ChatReceive {
        channel: ChatChannel::Say,
        from_id: Some(OWN),
        from: "Test Player".into(),
        text: "Ready".into(),
        sender: Some(ChatSender { nation: 1, gm: false }),
        to: None,
    };
    let target = ClientMessage::Target { target: Some(OTHER) };
    let hp_request = ClientMessage::TargetHpRequest { target: OTHER };
    let start = ClientMessage::AttackStart { target: OTHER };
    let strike = ServerMessage::AttackResult {
        attacker: OWN,
        target: OTHER,
        result: AttackOutcome::Hit,
        damage: 3,
        target_hp_pct: 70,
        kind: None,
    };
    let counter = ServerMessage::AttackResult {
        attacker: OTHER,
        target: OWN,
        result: AttackOutcome::Critical,
        damage: 1,
        target_hp_pct: 0,
        kind: None,
    };
    let death = ServerMessage::Death {
        id: OWN,
        killer: Some(OTHER),
    };
    let respawn = ServerMessage::Respawn {
        zone: 14,
        position: [3.0, 0.0, 0.0],
        heading: 0.0,
        hp: 1,
        mp: 0,
    };
    let script = WorldScript::new(OWN)
        .at(0, spawn.clone())
        .on_send(chat.clone(), [(0, echo.clone())])
        .on_send(hp_request.clone(), [(0, hp(0))])
        .on_send(
            start.clone(),
            [(0, strike.clone()), (1, counter.clone()), (1, death.clone())],
        )
        .on_send(ClientMessage::RespawnRequest, [(0, respawn.clone())]);
    let port = stub(script, "");
    let recording = port.world_recording();

    let source = fixture::source(false, false).unwrap();
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    let options = FrontOptions {
        loading_wait: Duration::ZERO,
        startup: StartupChecks {
            developer: true,
            ..FrontOptions::default().startup
        },
        ..FrontOptions::default()
    };
    let mut front = FrontRuntime::new(
        options,
        Profile::defaults(&schema, &tables),
        FrontContent::load(profile, &source),
        Box::new(port),
    )
    .unwrap();
    let mut clock = FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
        true,
    );
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::Login);
    front.queue_action(ScreenAction::LoginSubmit {
        account: Credential(fixture::ACCOUNT.into()),
        password: Credential(fixture::PASSWORD.into()),
    });
    run_until(&mut front, &mut clock, |front| !front.worlds().is_empty());
    front.queue_action(ScreenAction::WorldListConnect { world: 1 });
    run_until(&mut front, &mut clock, |front| {
        front.screen() == Screen::CharacterSelect
    });
    assert!(front.send_world(chat.clone()).is_err());
    front.queue_action(ScreenAction::SelectStart);
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
    assert!(matches!(
        front.poll_world(),
        Some(ServerMessage::EnterWorld { entity: OWN, character, .. }) if character.id == 42
    ));
    assert_eq!(
        drain_world(&mut front),
        [spawn, ServerMessage::ZoneEntered { zone: 14 }]
    );

    front.send_world(chat.clone()).unwrap();
    clock.run(&mut front);
    assert_eq!(drain_world(&mut front), [echo]);

    for request in [&target, &hp_request, &start] {
        front.send_world(request.clone()).unwrap();
    }
    clock.run(&mut front);
    assert_eq!(drain_world(&mut front), [hp(0), strike, counter, death]);

    front.send_world(ClientMessage::RespawnRequest).unwrap();
    clock.run(&mut front);
    assert_eq!(drain_world(&mut front), [respawn]);

    let recorded = recording.messages();
    assert_eq!(
        recorded.iter().map(|entry| &entry.message).collect::<Vec<_>>(),
        [
            &chat,
            &target,
            &hp_request,
            &start,
            &ClientMessage::RespawnRequest
        ]
    );
    assert!(matches!(recorded.as_slice(), [chat, target, hp, attack, respawn]
        if chat.tick < target.tick && target.tick == hp.tick && hp.tick == attack.tick && attack.tick < respawn.tick));
}

#[derive(Debug)]
struct FlatWorld;

impl cs_world::movement::MovementWorld for FlatWorld {
    fn inside(&self, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn terrain_height(&self, _: cs_world::movement::Vec2) -> Option<f32> {
        Some(0.0)
    }
    fn terrain_allows(&self, _: cs_world::movement::Vec2, _: cs_world::movement::Vec2) -> bool {
        true
    }
    fn surface(&self, _: cs_world::movement::Vec2, _: f32) -> Option<cs_world::collision::Hit> {
        None
    }
    fn probe(
        &self,
        _: cs_world::movement::Vec3,
        _: cs_world::movement::Vec3,
        _: f32,
        _: Option<f32>,
    ) -> Option<cs_world::collision::Hit> {
        None
    }
}

type Recording = cs_client::session::stub::WorldRecording;

fn movement_session(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording) {
    movement_session_with(script, "", |_| {})
}

fn movement_session_with(
    script: WorldScript,
    entity_settings: &str,
    configure: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    let mut source = fixture::source(false, false).unwrap();
    if !entity_settings.is_empty() {
        source.insert(
            cs_profile::MANIFEST_ID,
            "name = 'test-front'
version = '1.0.0'
profile_api = '3.0'
[parts]
values = ['entities']",
        );
        source.insert("profile/entities/entities.toml", entity_settings);
    }
    movement_session_from(script, &source, configure)
}

fn movement_session_from(
    script: WorldScript,
    source: &cs_profile::MemorySource,
    configure: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    movement_session_at_step(script, source, "0.05", configure)
}

fn movement_session_at_step(
    script: WorldScript,
    source: &cs_profile::MemorySource,
    step: &str,
    configure: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    movement_session_with_port(stub(script, ""), source, step, configure)
}

fn movement_session_with_port(
    port: StubPort,
    source: &cs_profile::MemorySource,
    step: &str,
    configure: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    let (mut front, mut clock, recording) = prepare_movement_session(port, source, step, configure);
    enter_stub_world(&mut front, &mut clock);
    (front, clock, recording)
}

fn prepare_movement_session(
    port: StubPort,
    source: &cs_profile::MemorySource,
    step: &str,
    configure: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    prepare_movement_session_with_language(port, source, step, "", configure)
}

fn prepare_movement_session_with_language(
    port: StubPort,
    source: &cs_profile::MemorySource,
    step: &str,
    language: &str,
    configure: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    let recording = port.world_recording();
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let (profile, _) = cs_engine::assets::load_item_profile(source, &schema, &tables).unwrap();
    let profile = profile.profile().clone();
    let options = FrontOptions {
        language: language.into(),
        loading_wait: Duration::ZERO,
        startup: StartupChecks {
            developer: true,
            ..FrontOptions::default().startup
        },
        ..FrontOptions::default()
    };
    let mut content = FrontContent::load(profile, source).unwrap();
    configure(&mut content);
    let front = FrontRuntime::new(
        options,
        Profile::defaults(&schema, &tables),
        Ok(content),
        Box::new(port),
    )
    .unwrap();
    let clock = FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some(step.parse().unwrap())),
        true,
    );
    (front, clock, recording)
}

fn enter_stub_world(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    select_stub_character(front, clock);
    run_until(front, clock, |front| front.screen() == Screen::World);
}

fn select_stub_character(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    run_until(front, clock, |front| front.screen() == Screen::Login);
    front.queue_action(ScreenAction::LoginSubmit {
        account: Credential(fixture::ACCOUNT.into()),
        password: Credential(fixture::PASSWORD.into()),
    });
    run_until(front, clock, |front| !front.worlds().is_empty());
    front.queue_action(ScreenAction::WorldListConnect { world: 1 });
    run_until(front, clock, |front| front.screen() == Screen::CharacterSelect);
    front.queue_action(ScreenAction::SelectStart);
}

fn step_player(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    clock.run(front);
    let _ = front.step_world(
        &FlatWorld,
        cs_platform::window::PixelSize {
            width: 800,
            height: 600,
        },
    );
}

fn key(front: &mut FrontRuntime, key: cs_platform::input::KeyCode, down: bool) {
    use cs_platform::input::{ButtonState, InputEvent, KeyEvent, LogicalKey, PhysicalKey};
    front.queue_input(InputEvent::Key(KeyEvent {
        physical: PhysicalKey::Code(key),
        logical: if key == cs_platform::input::KeyCode::Escape {
            LogicalKey::Named(cs_platform::input::NamedKey::Escape)
        } else {
            LogicalKey::Character("fixture".into())
        },
        location: Default::default(),
        state: if down {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        },
        repeat: false,
        synthetic: false,
    }));
}

#[test]
fn t_inp_07_and_10_bound_keys_report_gaits_at_the_profile_interval() {
    use cs_platform::input::KeyCode::{KeyA, KeyC, KeyS, KeyT, KeyW};
    let (mut front, mut clock, recording) = movement_session(WorldScript::new(OWN));
    let start = front.world_player().unwrap().position;
    key(&mut front, KeyC, true);
    step_player(&mut front, &mut clock);
    assert!(front.world_controls().unwrap().mover.sitting);
    key(&mut front, KeyC, false);
    key(&mut front, KeyW, true);
    step_player(&mut front, &mut clock);
    assert_eq!(front.world_controls().unwrap().animation().1, "run");
    for _ in 0..4 {
        step_player(&mut front, &mut clock);
    }
    key(&mut front, KeyT, true);
    step_player(&mut front, &mut clock);
    assert_eq!(front.world_controls().unwrap().animation().1, "walk");
    key(&mut front, KeyW, false);
    key(&mut front, KeyS, true);
    step_player(&mut front, &mut clock);
    assert_eq!(front.world_controls().unwrap().animation().1, "walk_back");
    key(&mut front, KeyS, false);
    step_player(&mut front, &mut clock);
    for _ in 0..8 {
        step_player(&mut front, &mut clock);
    }

    let records = recording.messages();
    assert!(matches!(records.as_slice(), [a, b, ..]
        if a.message == ClientMessage::Posture { sitting: true }
        && b.message == ClientMessage::Posture { sitting: false }));
    let moves: Vec<_> = records
        .iter()
        .filter_map(|entry| match entry.message {
            ClientMessage::MoveInput {
                seq,
                tick,
                position,
                heading,
                mode,
                speed,
            } => {
                assert!(
                    entry.tick.abs_diff(tick) <= 2,
                    "stub tick {}, estimated tick {tick}",
                    entry.tick
                );
                Some((seq, tick, position, heading, mode, speed.unwrap()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        moves.iter().map(|m| (m.0, m.4, m.5)).collect::<Vec<_>>(),
        [
            (0, MoveMode::Run, 4.5),
            (1, MoveMode::Run, 4.5),
            (2, MoveMode::Run, 4.5),
            (3, MoveMode::Walk, 1.5),
            (4, MoveMode::Back, -1.5),
            (5, MoveMode::Stop, 0.0),
        ]
    );
    assert_eq!(moves[0].2, start);
    assert_eq!(moves[1].1 - moves[0].1, 3);
    assert_eq!(moves[2].1 - moves[1].1, 3);
    let origin = cs_world::movement::Vec3::from_array(start);
    let direction = cs_world::movement::facing(moves[0].3);
    for (report, displacement) in moves.iter().zip([0.0, 0.45, 0.9, 1.125, 1.2, 1.125]) {
        let actual = cs_world::movement::Vec3::from_array(report.2);
        assert!(cs_world::movement::xz(actual - origin - direction * displacement).length() < 0.0001);
    }
    assert!(
        !drain_world(&mut front)
            .iter()
            .any(|message| matches!(message, ServerMessage::MoveCorrection { .. }))
    );

    key(&mut front, KeyA, true);
    step_player(&mut front, &mut clock);
    let standing = recording.messages().last().unwrap().clone();
    assert!(matches!(standing.message,
        ClientMessage::MoveInput { mode: MoveMode::Stop, position, heading, .. }
        if position == moves[5].2 && heading > moves[5].3));
    for _ in 0..3 {
        step_player(&mut front, &mut clock);
    }
    assert_eq!(recording.messages().last(), Some(&standing));
    step_player(&mut front, &mut clock);
    assert_eq!(recording.messages().last().unwrap().tick - standing.tick, 6);
}

#[test]
fn t_inp_10_placement_and_newer_corrections_apply_once() {
    let correction = |seq, position| ServerMessage::MoveCorrection {
        seq,
        position,
        heading: 0.75,
    };
    let script = WorldScript::new(OWN)
        .at(90, correction(65535, [8.0, 3.0, 2.0]))
        .at(91, correction(65534, [99.0; 3]))
        .at(95, correction(0, [7.0, 3.0, 2.0]))
        .at(96, correction(0, [98.0; 3]))
        .at(
            103,
            ServerMessage::EntityMove {
                id: OWN,
                tick: 103,
                position: [97.0; 3],
                heading: 0.0,
                mode: MoveMode::Run,
                speed: Some(4.5),
            },
        )
        .at(
            110,
            ServerMessage::Teleport {
                position: [2.0, 1.0, 3.0],
                heading: 0.5,
            },
        )
        .at(
            132,
            ServerMessage::ZoneChange {
                zone: 15,
                position: [4.0, 5.0, 6.0],
                heading: 1.0,
            },
        );
    let (mut front, mut clock, recording) = movement_session(script);
    use cs_platform::input::KeyCode::KeyE;
    key(&mut front, KeyE, true);
    step_player(&mut front, &mut clock);
    assert!(front.world_controls().unwrap().mover.auto_run);
    let mut saw_first = false;
    let mut saw_second = false;
    let mut saw_teleport = false;
    let mut saw_loading = false;
    for _ in 0..150 {
        step_player(&mut front, &mut clock);
        let player = front.world_player().unwrap();
        assert!(!matches!(player.position[0], 97.0 | 98.0 | 99.0));
        saw_first |= player.position == [8.0, 3.0, 2.0];
        saw_second |= player.position == [7.0, 3.0, 2.0];
        saw_teleport |= player.position == [2.0, 0.0, 3.0];
        saw_loading |= front.screen() == Screen::Loading;
        if saw_loading && front.screen() == Screen::World && player.zone == 15 {
            assert_eq!(player.position, [4.0, 0.0, 6.0]);
            assert_eq!(player.heading, 1.0);
            break;
        }
    }
    assert!(saw_first && saw_second && saw_teleport && saw_loading);
    assert_eq!(front.world_player().unwrap().zone, 15);
    let controls = front.world_controls().unwrap();
    assert!(!controls.mover.auto_run);
    assert_eq!(controls.mover.mode, cs_world::movement::Mode::Stopped);
    assert!(
        !drain_world(&mut front)
            .iter()
            .any(|message| matches!(message, ServerMessage::EntityMove { id: OWN, .. }))
    );
    let records = recording.messages();
    assert_eq!(
        records
            .iter()
            .filter(|entry| entry.message == ClientMessage::Target { target: None })
            .count(),
        1
    );
    assert!(!records.iter().any(|entry| matches!(
        entry.message,
        ClientMessage::MoveInput {
            mode: MoveMode::Stop,
            ..
        }
    )));
}

// ENV-001, ENV-002, ENV-003 and ENV-004. The scripted server's TimeOfDay sets the game clock the
// live environment applies; the clock runs on at `time.scale` (1 here) and rolls the date; a
// zone change keeps the time and drops the old zone's weather.
#[test]
fn env_003_time_of_day_sets_the_live_world_clock_and_survives_a_zone_change() {
    use cs_world::environment::{Date, WeatherState};

    let script = WorldScript::new(OWN)
        .at(
            60,
            ServerMessage::TimeOfDay {
                time: 86_399,
                year: 5,
                month: 2,
                day: 30,
                weather: 3,
                intensity: 40,
            },
        )
        .at(
            150,
            ServerMessage::ZoneChange {
                zone: 15,
                position: [4.0, 5.0, 6.0],
                heading: 1.0,
            },
        );
    let (mut front, mut clock, _) = movement_session(script);
    // ENV-004: no server time yet, so a zone loading now starts at `time.initial`.
    assert_eq!(front.world_clock(), None);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.world_clock().is_some()
    });
    let received = front.front_time().now;
    let sample = front.world_clock().unwrap();
    assert_eq!(sample.time, 86_399.0);
    assert_eq!(
        sample.date,
        Date {
            year: 5,
            month: 2,
            day: 30
        }
    );
    let rain = Some(WeatherState {
        preset: 3,
        intensity: 40.0,
    });
    assert_eq!(sample.weather, rain);

    // ENV-001 and ENV-002: T = T₀ + (now − t₀) × scale, past midnight into the next month.
    for _ in 0..30 {
        step_player(&mut front, &mut clock);
    }
    let elapsed = front.front_time().now - received;
    assert!(elapsed > 1.0);
    let running = front.world_clock().unwrap();
    assert!((running.time - (86_399.0 + elapsed - 86_400.0)).abs() < 1e-6);
    assert_eq!(
        running.date,
        Date {
            year: 5,
            month: 3,
            day: 0
        }
    );
    assert_eq!((running.serial, running.weather), (sample.serial, rain));

    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.screen() == Screen::World && front.world_player().unwrap().zone == 15
    });
    let after = front.world_clock().unwrap();
    let elapsed = front.front_time().now - received;
    assert!((after.time - (86_399.0 + elapsed - 86_400.0)).abs() < 1e-6);
    // The new zone gets the time once; its weather waits for the zone's own TimeOfDay.
    assert_eq!((after.serial, after.weather), (sample.serial, None));
}

fn default_profile() -> Profile {
    Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap())
}

fn camera_frame(now: f64, dt: f32) -> cs_engine::clock::FrameTime {
    cs_engine::clock::FrameTime {
        number: 0,
        now,
        dt,
        clamped: false,
        fixed: true,
    }
}

const VIEWPORT: cs_platform::window::PixelSize = cs_platform::window::PixelSize {
    width: 800,
    height: 600,
};

#[test]
fn t_inp_08_open_ground_click_hold_view_conversion_and_follow() {
    use cs_client::{
        input::routing::RoutedInput,
        world::controls::{Entry, WorldControls},
    };
    use cs_platform::input::CursorPosition;
    use cs_world::movement::{CharacterContact, Vec3};
    let profile = default_profile();
    let mut controls = WorldControls::new(
        &profile,
        Entry {
            zone: 14,
            position: [0.0; 3],
            heading: 0.0,
            tick: 0,
            tick_rate: 30,
            nation: 1,
        },
        0.0,
        None,
    );
    let mut input = RoutedInput {
        world_handlers: true,
        ..RoutedInput::default()
    };
    input.mouse.cursor = Some(CursorPosition { x: 400.0, y: 300.0 });
    input.mouse.left.press = true;
    input.mouse.left.held = true;
    let result = controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.05, 0.05),
        VIEWPORT,
        false,
    );
    assert!(result.cancel_auto_attack);
    let first_destination = controls.mover.destination.unwrap();
    input.mouse.left.press = false;
    input.mouse.cursor = Some(CursorPosition { x: 600.0, y: 300.0 });
    controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.1, 0.05),
        VIEWPORT,
        false,
    );
    assert_eq!(controls.mover.destination, Some(first_destination));
    controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.15, 0.05),
        VIEWPORT,
        false,
    );
    assert_ne!(controls.mover.destination, Some(first_destination));

    input.mouse.left.held = false;
    input.mouse.left.release = true;
    input.actions = vec!["next_view".into()];
    controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.2, 0.05),
        VIEWPORT,
        false,
    );
    assert!(controls.mover.auto_run);
    assert!(controls.mover.destination.is_none());
    input.actions = vec!["auto_run".into()];
    controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.25, 0.05),
        VIEWPORT,
        false,
    );
    assert!(!controls.mover.auto_run);

    let target = CharacterContact {
        position: controls.mover.position + Vec3::Z * 1.2,
        height: 1.8,
        nation: 1,
        look: 0,
        player: false,
        gm: false,
        alive: true,
        hostile: false,
        linked_to_object: false,
        walk_on: false,
        platform: false,
        triangles: &[],
    };
    controls.set_entity_contacts(std::iter::once((OTHER, target)));
    controls.follow(OTHER, 0.8);
    input.actions.clear();
    let a = controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.3, 0.05),
        VIEWPORT,
        false,
    );
    assert_eq!(a.reached_follow_target, None);
    let b = controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.35, 0.05),
        VIEWPORT,
        false,
    );
    assert_eq!(b.reached_follow_target, Some(OTHER));
    assert_eq!(controls.mover.mode, cs_world::movement::Mode::Stopped);
}

#[test]
fn t_inp_11_formulas_lens_zoom_form_end_and_terrain_collision() {
    use cs_client::{
        input::routing::RoutedInput,
        world::camera::{Anchor, FollowCamera},
    };
    use cs_engine::scene::camera::Camera;
    use cs_world::movement::Vec3;
    let profile = default_profile();
    let anchor = Anchor {
        position: Vec3::new(5.0, 0.0, 9.0),
        heading: 0.5,
        height: 2.0,
        sitting_root_y: Some(0.8),
    };
    let target = anchor.position + Vec3::Y * 1.4;
    let facing = cs_world::movement::facing(anchor.heading);
    let mut camera = Camera::default();
    let near = cs_render::shading::CameraSettings::from_profile(&profile).near;
    let close = |actual: Vec3, expected: Vec3| {
        assert!(actual.distance(expected) < 0.0001, "{actual:?} != {expected:?}");
    };
    for name in ["behind", "first_person", "front", "orbit"] {
        let view = FollowCamera::new(&profile, Some(name));
        view.build(&FlatWorld, &profile, anchor, &mut camera);
        let eye = match name {
            "behind" => target - facing * 4.0 / camera.fov_y_deg.to_radians(),
            "front" => target + facing * 4.0,
            "first_person" => anchor.position + Vec3::Y * 1.7,
            _ => target + 7.0 * Vec3::new(0.0, 0.4363_f32.sin(), -0.4363_f32.cos()),
        };
        close(camera.eye(), eye);
        close(
            camera.look_target(),
            if name == "first_person" {
                eye + facing
            } else {
                target
            },
        );
        assert_eq!(camera.near, near);
    }

    let mut short = FollowCamera::new(&profile, Some("orbit"));
    short.update_form(&profile, 20.0, 0.0);
    short.update_form(&profile, 0.0, 0.5);
    short.build(&FlatWorld, &profile, anchor, &mut camera);
    assert!((camera.distance - 9.0).abs() < 0.0001);

    let mut view = FollowCamera::new(&profile, Some("orbit"));
    view.update_form(&profile, 20.0, 0.0);
    let mut input = RoutedInput {
        world_handlers: true,
        ..RoutedInput::default()
    };
    input.mouse.wheel[1] = -100.0;
    view.input(&profile, &input, VIEWPORT, camera_frame(0.0, 0.1), true, false);
    view.build(&FlatWorld, &profile, anchor, &mut camera);
    assert!((camera.distance - 20.0).abs() < 0.0001);
    view.update_form(&profile, 0.0, 0.5);
    view.build(&FlatWorld, &profile, anchor, &mut camera);
    assert!((camera.distance - 13.0).abs() < 0.0001);
    view.update_form(&profile, 0.0, 0.3);
    view.build(&FlatWorld, &profile, anchor, &mut camera);
    assert!((camera.distance - 9.0).abs() < 0.0001);
    input.mouse.wheel[1] = 100.0;
    view.input(&profile, &input, VIEWPORT, camera_frame(0.9, 0.1), true, false);
    view.build(&FlatWorld, &profile, anchor, &mut camera);
    assert!((camera.distance - 2.0).abs() < 0.0001);
    let below = Anchor {
        position: anchor.position - 10.0 * Vec3::Y,
        ..anchor
    };
    view.build(&FlatWorld, &profile, below, &mut camera);
    assert_eq!(camera.eye().y, near);
    view.set_free(true, true);
    assert!(!view.draw_player(&profile));
    view.build(&FlatWorld, &profile, below, &mut camera);
    assert!(camera.eye().y < 0.0);
}

#[test]
fn t_inp_106_wheel_over_the_world_zooms_with_a_focused_window() {
    use cs_engine::scene::camera::Camera;
    use cs_platform::input::{CursorPosition, InputEvent, WheelSource, WheelSteps};

    let (mut front, mut clock, _) = movement_session(WorldScript::new(OWN));
    let window = front.ui.windows.instantiate("world_entry", 1).unwrap();
    front.ui.windows.show(window, true);
    assert_eq!(front.ui.windows.focused_target(), Some(window));
    let [left, top, right, bottom] = front.ui.windows.window(window).unwrap().rect();
    let distance = |front: &FrontRuntime| {
        let mut camera = Camera::default();
        front
            .world_controls()
            .unwrap()
            .build_camera(&FlatWorld, &front.content.profile, None, &mut camera);
        camera.distance
    };
    let wheel = InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: 1.0,
        source: WheelSource::Lines,
    });
    assert!((distance(&front) - 7.0).abs() < 1e-5);
    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: f64::from(left + right) * 0.5,
        y: f64::from(top + bottom) * 0.5,
    }));
    front.queue_input(wheel.clone());
    step_player(&mut front, &mut clock);
    assert!((distance(&front) - 7.0).abs() < 1e-5);

    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: f64::from(right + 20),
        y: f64::from(bottom + 20),
    }));
    front.queue_input(wheel);
    step_player(&mut front, &mut clock);
    assert_eq!(front.ui.windows.focused_target(), Some(window));
    assert!((distance(&front) - 6.6).abs() < 1e-5);
    step_player(&mut front, &mut clock);
    assert!((distance(&front) - 6.6).abs() < 1e-5);
}

#[test]
fn t_inp_12_drag_edges_pitch_keys_and_half_turn() {
    use cs_client::{
        input::routing::RoutedInput,
        world::camera::{Anchor, FollowCamera},
    };
    use cs_engine::scene::camera::Camera;
    use cs_platform::input::CursorPosition;
    use cs_world::movement::{Vec3, angle_delta};
    let profile = default_profile();
    let frame = camera_frame(0.0, 0.1);
    let anchor = Anchor {
        position: Vec3::Y,
        heading: 0.0,
        height: 2.0,
        sitting_root_y: None,
    };
    let mut renderer = Camera::default();
    let mut input = RoutedInput {
        world_handlers: true,
        ..RoutedInput::default()
    };
    input.mouse.right.held = true;
    input.mouse.drag_delta = [100.0, 50.0];
    let gain = profile.float("controls.mouse_gain").unwrap() as f32;
    let close =
        |actual: f32, expected: f32| assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
    for name in ["behind", "first_person", "front"] {
        let mut view = FollowCamera::new(&profile, Some(name));
        close(
            view.input(&profile, &input, VIEWPORT, frame, true, false),
            -100.0 * gain,
        );
        view.build(&FlatWorld, &profile, anchor, &mut renderer);
        close(renderer.pitch, -50.0 * gain);
        close(view.input(&profile, &input, VIEWPORT, frame, false, false), 0.0);
        view.build(&FlatWorld, &profile, anchor, &mut renderer);
        close(renderer.pitch, -100.0 * gain);
        close(view.input(&profile, &input, VIEWPORT, frame, true, true), 0.0);
    }
    let mut view = FollowCamera::new(&profile, Some("orbit"));
    input.actions = vec!["pitch_down".into()];
    view.input(&profile, &input, VIEWPORT, frame, true, false);
    view.build(&FlatWorld, &profile, anchor, &mut renderer);
    close(renderer.yaw, -100.0 * gain);
    close(renderer.pitch, -0.4363 - 0.07854);
    assert!(renderer.distance > 7.0);

    input.actions.clear();
    input.mouse.right.held = false;
    input.mouse.turn_at_edge = true;
    input.mouse.cursor = Some(CursorPosition { x: 0.0, y: 300.0 });
    view.input(&profile, &input, VIEWPORT, frame, false, false);
    view.build(&FlatWorld, &profile, anchor, &mut renderer);
    close(renderer.yaw, -100.0 * gain + 0.2);

    input.mouse.turn_at_edge = false;
    input.mouse.middle.press = true;
    input.mouse.middle.held = true;
    let previous = renderer.yaw;
    view.input(&profile, &input, VIEWPORT, frame, true, false);
    input.mouse.middle.press = false;
    view.input(&profile, &input, VIEWPORT, frame, true, false);
    view.build(&FlatWorld, &profile, anchor, &mut renderer);
    close(renderer.yaw, previous);

    input.mouse.middle.held = false;
    input.mouse.middle.release = true;
    input.mouse.pause_half_turn = true;
    view.input(&profile, &input, VIEWPORT, frame, true, false);
    view.build(&FlatWorld, &profile, anchor, &mut renderer);
    close(renderer.yaw, previous);
    input.mouse.middle.release = false;
    input.mouse.pause_half_turn = false;
    view.input(&profile, &input, VIEWPORT, frame, true, false);
    view.build(&FlatWorld, &profile, anchor, &mut renderer);
    let restart_heading = renderer.yaw;
    input.mouse.middle.release = true;
    view.input(&profile, &input, VIEWPORT, frame, true, false);
    input.mouse.middle.release = false;
    for _ in 0..6 {
        view.input(&profile, &input, VIEWPORT, frame, true, false);
    }
    view.build(&FlatWorld, &profile, anchor, &mut renderer);
    close(
        angle_delta(renderer.yaw, restart_heading).abs(),
        std::f32::consts::PI,
    );

    view.set_free(true, false);
    assert!(!view.is_free());
    view.set_free(true, true);
    input.actions = vec![
        "free_move_up".into(),
        "free_turn_up".into(),
        "free_zoom_up".into(),
    ];
    view.input(&profile, &input, VIEWPORT, frame, true, false);
    let factors = view.factors();
    close(factors.movement, 4.0);
    close(factors.turn, 1.6);
    close(factors.zoom, 4.0);
    view.set_free(false, true);
    close(view.factors().movement, factors.movement);
}

#[test]
fn t_inp_08_and_10_ground_direction_custom_report_interval_and_speed_update() {
    use cs_client::{
        input::routing::RoutedInput,
        world::controls::{Entry, WorldControls},
    };
    use cs_platform::input::CursorPosition;
    use cs_profile::{MANIFEST_ID, MemorySource, engine::controls::CONTROLS_FILE};
    use cs_world::movement::{Vec3, xz};
    let source = MemorySource::new()
        .with(
            MANIFEST_ID,
            "name='movement-fixture'\nversion='1.0.0'\nprofile_api='3.0'",
        )
        .with(
            CONTROLS_FILE,
            "[move]\nclick_direction='ground'\nreport_interval=0.25",
        );
    let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    let mut controls = WorldControls::new(
        &profile,
        Entry {
            zone: 14,
            position: [0.0; 3],
            heading: 0.0,
            tick: u32::MAX - 2,
            tick_rate: 20,
            nation: 1,
        },
        0.0,
        None,
    );
    let mut input = RoutedInput {
        world_handlers: true,
        ..RoutedInput::default()
    };
    input.mouse.cursor = Some(CursorPosition { x: 500.0, y: 280.0 });
    input.mouse.left.press = true;
    input.mouse.left.held = true;
    let run = controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.05, 0.05),
        VIEWPORT,
        false,
    );
    let point = controls.mover.destination.unwrap();
    let first_step = controls.mover.position;
    assert!((xz(point).normalize() - xz(first_step).normalize()).length() < 0.0001);
    assert_eq!(run.marker.unwrap().position, point);
    assert!(
        matches!(run.messages.as_slice(), [ClientMessage::MoveInput { seq: 0, tick, speed: Some(4.5), .. }] if *tick == u32::MAX - 1)
    );

    input.mouse.left.press = false;
    input.mouse.left.held = false;
    input.mouse.left.release = true;
    for now in [0.1, 0.15, 0.2, 0.25] {
        let step = controls.step(
            &FlatWorld,
            &profile,
            &input,
            camera_frame(now, 0.05),
            VIEWPORT,
            false,
        );
        assert!(step.messages.is_empty());
    }
    let step = controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.3, 0.05),
        VIEWPORT,
        false,
    );
    assert!(matches!(
        step.messages.as_slice(),
        [ClientMessage::MoveInput { seq: 1, tick: 3, .. }]
    ));
    controls.set_move_speed_stat(7);
    controls.observe(
        &ServerMessage::SelfStats {
            hp: 1,
            hp_max: 1,
            mp: 0,
            mp_max: 0,
            experience: 0,
            hp_source: None,
            attack_interval: None,
            attack_reach: None,
            attack_centre_limit: None,
            stats: vec![cs_client::session::messages::StatValue { id: 7, value: 200 }],
        },
        0.35,
    );
    let before = controls.mover.position;
    let step = controls.step(
        &FlatWorld,
        &profile,
        &input,
        camera_frame(0.35, 0.05),
        VIEWPORT,
        false,
    );
    assert_eq!(controls.animation().2, 2.0);
    assert!(
        matches!(step.messages.as_slice(), [ClientMessage::MoveInput { seq: 2, tick: 4, position, speed: Some(9.0), .. }] if Vec3::from_array(*position) == before)
    );
}

fn entity_spawn(id: u32, kind: EntityKind, position: [f32; 3]) -> ServerMessage {
    use cs_client::session::messages::{SocialTag, SpawnPlayer};
    let player = kind == EntityKind::Player;
    ServerMessage::EntitySpawn {
        id,
        kind,
        template: 7,
        name: if player {
            format!("Entity {id}")
        } else {
            String::new()
        },
        position,
        heading: 0.0,
        nation: 2,
        level: 9,
        hp_pct: 78,
        state: 0,
        appearance: vec![1, 2],
        equipment: vec![cs_client::session::messages::EquippedItem { slot: 5, item: 123 }],
        zone_object: None,
        form: None,
        player: player.then_some(SpawnPlayer { race: 3, class: 4 }),
        wear: None,
        social: player.then_some(SocialTag {
            clan: None,
            mark: 3,
            room: None,
        }),
        standing: None,
        companion: None,
        reach_radius: None,
        arrival: None,
        npc_type: None,
    }
}

#[test]
fn t_ent_08_remote_arrival_plays_the_nation_respawn_effect() {
    use cs_client::{
        hud::Event,
        session::messages::{ArrivalKind, DespawnReason, state_bits},
    };
    use cs_world::effects::request::{Destination, EntityJoint};

    let player = |id, arrival_kind, flags| {
        let mut spawn = entity_spawn(id, EntityKind::Player, [1.0, 0.0, 2.0]);
        if let ServerMessage::EntitySpawn { arrival, state, .. } = &mut spawn {
            *arrival = arrival_kind;
            *state = flags;
        }
        spawn
    };
    for enabled in [false, true] {
        let source = cs_testdata::hud::source("", false)
            .unwrap()
            .with(cs_profile::MANIFEST_ID, "name='test-hud'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','entities']")
            .with(cs_profile::engine::entities::FILE, format!("arrival_effect={enabled}"))
            .with("profile/effects.toml", "[events.respawn]\nids=[70,71]\nchoice='nation'");
        let script = WorldScript::new(OWN)
            .at(0, player(12, Some(ArrivalKind::Enter), 0))
            .at(0, player(13, None, state_bits::DEAD))
            .on_send(
                ClientMessage::Emote { action: 8 },
                [
                    (
                        0,
                        ServerMessage::EntityDespawn {
                            id: 13,
                            reason: DespawnReason::Left,
                        },
                    ),
                    (0, player(13, Some(ArrivalKind::Respawn), 0)),
                    (0, player(14, Some(ArrivalKind::Enter), state_bits::GM)),
                    (0, player(15, None, 0)),
                    (0, player(OWN, Some(ArrivalKind::Enter), 0)),
                ],
            );
        let (mut front, mut clock, _) = movement_session_from(script, &source, |_| {});
        assert!(store(&front).get(12).is_some());
        front.send_world(ClientMessage::Emote { action: 8 }).unwrap();
        run_until(&mut front, &mut clock, |front| store(front).get(15).is_some());
        assert_eq!(
            store(&front).get(13).unwrap().life,
            cs_world::entities::Life::Alive
        );
        let effects: Vec<_> = front
            .take_hud_events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Effect(request) => Some((request.effect_id, request.destination)),
                _ => None,
            })
            .collect();
        let endpoint = |entity| Destination::Entity(EntityJoint { entity, joint: -1 });
        let expected = if enabled {
            vec![(71, endpoint(12)), (71, endpoint(13))]
        } else {
            vec![]
        };
        assert_eq!(effects, expected);
    }
}

fn entity_move(
    id: u32,
    tick: u32,
    position: [f32; 3],
    heading: f32,
    mode: MoveMode,
    speed: Option<f32>,
) -> ServerMessage {
    ServerMessage::EntityMove {
        id,
        tick,
        position,
        heading,
        mode,
        speed,
    }
}

fn fixture_entity_table(toml: &str, rows: Vec<cs_formats::table::RowInput<()>>) -> cs_formats::table::Table {
    use cs_formats::table::{NoResolver, Schema, Table, TableBuilder};
    let schema = Schema::from_toml(toml).unwrap();
    let mut builder = TableBuilder::new(&schema);
    for row in rows {
        assert!(builder.push_row(row));
    }
    Table::from_bytes(builder.finish(&NoResolver).unwrap().bytes()).unwrap()
}

fn npc_templates(content: &mut FrontContent) {
    use cs_formats::table::{KeyRef, Lookup, RowInput, Table, TableBuilder};
    use cs_profile::engine::{looks::LOOKS, npcs::NPC_TEMPLATES};

    let engine = engine_tables().unwrap();
    let schema = engine.get(NPC_TEMPLATES).unwrap();
    let mut templates = TableBuilder::new(schema);
    assert!(
        templates.push_row(
            RowInput::new(())
                .with("id", 7u32)
                .with("look", 91u32)
                .with("name", "npc.fixture.creature")
        )
    );
    assert!(
        templates.push_row(
            RowInput::new(())
                .with("id", 8u32)
                .with("look", 90u32)
                .with("zone_object", 51u32)
        )
    );
    assert!(templates.push_row(RowInput::new(()).with("id", 9u32).with("look", 91u32)));
    // An object NPC (MAP-553): no look, drawn and picked through the zone object its spawn links.
    assert!(
        templates.push_row(
            RowInput::new(())
                .with("id", object_npcs::TEMPLATE)
                .with("name", "npc.fixture.object_gate")
        )
    );
    for (id, attackable) in [(10u32, false), (11u32, true)] {
        assert!(
            templates.push_row(
                RowInput::new(())
                    .with("id", id)
                    .with("look", 91u32)
                    .with("type", 42u32)
                    .with("attackable", attackable)
            )
        );
    }
    let compiled = templates
        .finish(&|target: &str, key: KeyRef<'_>| {
            if target == LOOKS && matches!(key, KeyRef::U32(90 | 91)) {
                Lookup::Found
            } else {
                Lookup::Missing
            }
        })
        .unwrap();
    content.tables.insert(
        NPC_TEMPLATES.into(),
        Table::from_bytes_expecting(compiled.bytes(), schema).unwrap(),
    );
    content.tables.insert(
        LOOKS.into(),
        fixture_entity_table(
            r#"
[[column]]
name = "id"
type = "u32"
key = true
[[column]]
name = "turns"
type = "bool"
"#,
            vec![
                RowInput::new(()).with("id", 90u32).with("turns", false),
                RowInput::new(()).with("id", 91u32).with("turns", true),
            ],
        ),
    );
}

fn step_until(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    world: &impl cs_world::movement::MovementWorld,
    done: impl Fn(&FrontRuntime) -> bool,
) {
    for _ in 0..250 {
        if done(front) {
            return;
        }
        clock.run(front);
        front.step_world(world, VIEWPORT);
    }
    assert!(
        done(front),
        "entity test condition not reached: {:?}",
        front.screen()
    );
}

fn store(front: &FrontRuntime) -> &cs_world::entities::EntityStore {
    front.world_entities().unwrap()
}

fn assert_close(value: f32, expected: f32) {
    assert!((value - expected).abs() < 0.011, "{value} != {expected}");
}

#[test]
fn t_ent_01_scripted_spawns_state_interest_limit_and_zone_lifetime() {
    use cs_client::session::messages::{DespawnReason as Reason, SlotWear, Standing, state_bits};
    use cs_world::entities::Life;

    let mut bad = entity_spawn(88, EntityKind::Monster, [0.0; 3]);
    if let ServerMessage::EntitySpawn { standing, .. } = &mut bad {
        *standing = Some(Standing { title: 1, flags: 0 });
    }
    let mut replacement = entity_spawn(OTHER, EntityKind::Player, [1.0, 2.0, 3.0]);
    if let ServerMessage::EntitySpawn {
        standing,
        heading,
        state,
        ..
    } = &mut replacement
    {
        *standing = Some(Standing { title: 9, flags: 3 });
        *heading = 1.25;
        *state = state_bits::SITTING;
    }
    let script = WorldScript::new(OWN)
        .at(0, entity_spawn(OTHER, EntityKind::Npc, [2.0, 3.0, 4.0]))
        .at(0, entity_spawn(OWN, EntityKind::Item, [90.0; 3]))
        .at(0, bad)
        .at(45, entity_spawn(12, EntityKind::Monster, [6.0, 0.0, 4.0]))
        .at(45, entity_spawn(13, EntityKind::Item, [4.0, 0.0, 4.0]))
        .at(45, entity_spawn(14, EntityKind::Player, [8.0, 0.0, 4.0]))
        .at(
            53,
            ServerMessage::EntityDespawn {
                id: OTHER,
                reason: Reason::OutOfRange,
            },
        )
        .at(
            53,
            ServerMessage::EntityDespawn {
                id: 12,
                reason: Reason::Left,
            },
        )
        .at(
            53,
            ServerMessage::EntityDespawn {
                id: 13,
                reason: Reason::Zone,
            },
        )
        .at(
            53,
            ServerMessage::EntityDespawn {
                id: 14,
                reason: Reason::Died,
            },
        )
        .at(55, replacement)
        .at(
            57,
            ServerMessage::EntityState {
                id: OTHER,
                hp_pct: 49,
                state: state_bits::SITTING | (1 << 20),
            },
        )
        .at(
            57,
            ServerMessage::EntityLooks {
                id: OTHER,
                appearance: vec![5],
                equipment: vec![],
                form: 19,
                wear: Some(vec![SlotWear { slot: 2, percent: 11 }]),
            },
        )
        .at(57, entity_move(OWN, 18, [90.0; 3], 1.0, MoveMode::Run, None))
        .at(
            59,
            ServerMessage::EntityDespawn {
                id: 99,
                reason: Reason::Left,
            },
        )
        .at(59, ServerMessage::Death { id: 99, killer: None })
        .at(
            62,
            ServerMessage::Teleport {
                position: [5.0, 1.0, 4.0],
                heading: 2.0,
            },
        )
        .at(
            102,
            ServerMessage::ZoneChange {
                zone: 15,
                position: [0.0; 3],
                heading: 0.0,
            },
        );
    let script = (100..162)
        .fold(script, |script, id| {
            script.at(91, entity_spawn(id, EntityKind::Item, [0.0; 3]))
        })
        .at(91, entity_spawn(162, EntityKind::Item, [0.0; 3]))
        .at(91, entity_spawn(163, EntityKind::Item, [0.0; 3]))
        .at(91, entity_move(163, 61, [0.0; 3], 0.0, MoveMode::Stop, None));

    let (mut front, mut clock, _) = movement_session_with(script, "max = 64\ndie_max = 0.1", |_| {});
    let early = store(&front).get(OTHER).unwrap();
    assert_eq!(early.opacity(front.front_time().now), 1.0);
    assert_eq!(early.motion.displayed.position.to_array(), [2.0, 3.0, 4.0]);
    assert_eq!(early.outfit.equipment, [(5, 123)]);
    assert_eq!(early.hp_pct, 78);
    assert_eq!(store(&front).get(OWN).unwrap().name, "Test Player");
    assert!(store(&front).get(88).is_none());

    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(12).is_some()
    });
    let now = front.front_time().now;
    assert_close(store(&front).get(12).unwrap().opacity(now), 0.0);
    assert_close(store(&front).get(12).unwrap().opacity(now + 0.125), 0.5);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(12).unwrap().life == Life::Removing
    });
    let now = front.front_time().now;
    assert_close(store(&front).get(12).unwrap().opacity(now + 0.125), 0.5);
    assert_eq!(store(&front).get(14).unwrap().life, Life::Dying);
    assert_close(store(&front).get(14).unwrap().opacity(now + 0.125), 1.0);
    assert!(store(&front).get(OTHER).unwrap().contact().is_none());

    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).unwrap().hp_pct == 49
    });
    let remote = store(&front).get(OTHER).unwrap();
    assert_eq!(remote.motion.displayed.position.to_array(), [1.0, 0.0, 3.0]);
    assert_eq!(remote.motion.displayed.heading, 1.25);
    assert_eq!(remote.opacity(front.front_time().now), 1.0);
    assert_eq!(remote.life, Life::Alive);
    assert!(remote.sitting());
    assert_eq!(remote.state, state_bits::SITTING | (1 << 20));
    assert_eq!(remote.player.unwrap().race, 3);
    assert_eq!(remote.standing.unwrap().title, 9);
    assert_eq!(remote.social.as_ref().unwrap().mark, 3);
    assert_eq!(remote.outfit.form, Some(19));
    assert_eq!(remote.outfit.wear, Some(vec![(2, 11)]));
    assert_eq!(
        store(&front)
            .get(OWN)
            .unwrap()
            .motion
            .displayed
            .position
            .to_array(),
        [0.0; 3]
    );

    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.world_player().unwrap().heading == 2.0
    });
    assert_eq!(
        store(&front)
            .get(OWN)
            .unwrap()
            .motion
            .displayed
            .position
            .to_array(),
        [5.0, 0.0, 4.0]
    );
    assert!(store(&front).get(OTHER).is_some());
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(12).is_none()
    });
    assert!(store(&front).get(13).is_none());
    assert!(store(&front).get(14).is_some());
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).counts().full > 0
    });
    assert_eq!(store(&front).remote().count(), 64);
    assert_eq!(store(&front).counts().full, 1);
    assert_eq!(store(&front).counts().unknown, 3);
    assert!(store(&front).get(14).is_none());
    assert!(store(&front).get(163).is_none());

    step_until(&mut front, &mut clock, &FlatWorld, |front| store(front).loading());
    assert_eq!(store(&front).remote().count(), 0);
    assert_eq!(store(&front).own(), Some(OWN));
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.screen() == Screen::World && !store(front).loading()
    });
    front.request_screen(Screen::CharacterSelect);
    run_until(&mut front, &mut clock, |front| {
        front.screen() == Screen::CharacterSelect
    });
    assert!(front.world_entities().is_none());
}

#[test]
fn t_ent_03_scripted_steps_jitter_turns_and_snap() {
    use cs_world::movement::Mode;
    let mut fixed = entity_spawn(15, EntityKind::Npc, [3.0, 0.0, 0.0]);
    if let ServerMessage::EntitySpawn {
        template, heading, ..
    } = &mut fixed
    {
        *template = 8;
        *heading = 0.4;
    }
    let script = WorldScript::new(OWN)
        .at(0, entity_spawn(OTHER, EntityKind::Npc, [1.0, 0.0, 0.0]))
        .at(0, fixed)
        .at(0, entity_spawn(12, EntityKind::Player, [5.0, 0.0, 0.0]))
        .at(
            30,
            entity_move(OTHER, u32::MAX, [1.0, 0.0, 3.0], 1.0, MoveMode::Walk, None),
        )
        .at(
            30,
            entity_move(15, 30, [3.0, 0.0, 1.5], 1.0, MoveMode::Walk, None),
        )
        .at(
            31,
            entity_move(OTHER, u32::MAX - 1, [18.0, 0.0, 18.0], 5.0, MoveMode::Run, None),
        )
        .at(
            75,
            entity_move(OTHER, 0, [1.0, 0.0, 6.0], 1.0, MoveMode::Walk, None),
        )
        .at(
            120,
            entity_move(OTHER, 1, [21.0, 2.5, 6.0], 0.5, MoveMode::Walk, Some(2.0)),
        );
    let script = (0..15).fold(script, |script, n| {
        let offset = [0, 2, 7][n as usize % 3];
        let at = 30 + n / 3 * 9 + offset;
        script.at(
            at,
            entity_move(
                12,
                n,
                [5.0, 0.0, (n + 1) as f32 * 0.15],
                0.0,
                MoveMode::Walk,
                None,
            ),
        )
    });
    let (mut front, mut clock, _) = movement_session_with(script, "", npc_templates);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).unwrap().motion.tick.is_some()
    });
    let first = &store(&front).get(OTHER).unwrap().motion.displayed;
    assert_close(first.position.z, 1.5 * 2.0 * 0.05);
    assert_close(first.heading, 4.7124 * 0.05);
    assert_eq!(first.animation_rate, 1.0);
    assert_eq!(first.movement, Mode::Walk);
    let start = front.front_time().now;
    for _ in 0..27 {
        step_player(&mut front, &mut clock);
        let motion = &store(&front).get(12).unwrap().motion;
        if front.front_time().now < start + 1.30 {
            assert_eq!(motion.displayed.movement, Mode::Walk);
            let expected = (front.front_time().now - start) as f32 * 1.5;
            assert!((motion.displayed.position.z - expected).abs() <= 0.30);
        }
    }
    let motion = &store(&front).get(OTHER).unwrap().motion;
    assert_eq!(motion.tick, Some(u32::MAX));
    assert_close(motion.displayed.position.z, 3.0);
    assert_close(motion.displayed.heading, 1.0);
    assert_close(store(&front).get(15).unwrap().motion.displayed.heading, 0.4);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).unwrap().motion.tick == Some(0)
    });
    assert_close(
        store(&front).get(OTHER).unwrap().motion.displayed.position.z,
        3.15,
    );
    for _ in 0..28 {
        step_player(&mut front, &mut clock);
    }
    assert_close(store(&front).get(OTHER).unwrap().motion.displayed.position.z, 6.0);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).unwrap().motion.tick == Some(1)
    });
    let pose = store(&front).get(OTHER).unwrap().motion.displayed;
    assert_eq!(pose.position.to_array(), [21.0, 2.5, 6.0]);
    assert_eq!(pose.heading, 0.5);
}

#[test]
fn t_ent_04_scripted_hill_bridge_cave_and_server_heights() {
    use cs_world::{
        collision::Hit,
        movement::{MovementWorld, Vec2, Vec3},
    };
    struct Ground;
    impl MovementWorld for Ground {
        fn inside(&self, _: Vec2) -> bool {
            true
        }
        fn terrain_height(&self, point: Vec2) -> Option<f32> {
            (point.x < 5.0).then_some(point.y * point.y * 0.25)
        }
        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }
        fn surface(&self, point: Vec2, reference_y: f32) -> Option<Hit> {
            matches!(point.x, 2.0 | 3.0).then(|| {
                let height = if reference_y > 5.0 { 8.0 } else { 2.0 } + point.y * point.y * 0.25;
                Hit {
                    t: f64::from((reference_y - height).abs()),
                    point: Vec3::new(point.x, height, point.y),
                    normal: Vec3::Y,
                }
            })
        }
        fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
            None
        }
    }

    for server in [false, true] {
        let script = [
            (1.0, 0.0, 1.0),
            (2.0, 8.0, 9.0),
            (3.0, 2.0, 3.0),
            (4.0, 1.0, 5.0),
            (5.0, 1.0, 3.0),
        ]
        .into_iter()
        .enumerate()
        .fold(WorldScript::new(OWN), |script, (n, (x, base, goal))| {
            let id = OTHER + n as u32;
            script
                .at(0, entity_spawn(id, EntityKind::Npc, [x, base, 0.0]))
                .at(
                    30,
                    entity_move(id, 30, [x, goal, 2.0], 0.0, MoveMode::Walk, Some(2.0)),
                )
        });
        let (mut front, mut clock, _) =
            movement_session_with(script, if server { "ground = 'server'" } else { "" }, |_| {});
        step_until(&mut front, &mut clock, &Ground, |front| {
            store(front).get(OTHER).unwrap().motion.displayed.position.z >= 0.5
        });
        for (n, (base, goal)) in [(0.0, 1.0), (8.0, 9.0), (2.0, 3.0), (1.0, 5.0), (1.0, 3.0)]
            .into_iter()
            .enumerate()
        {
            let pos = store(&front)
                .get(OTHER + n as u32)
                .unwrap()
                .motion
                .displayed
                .position;
            assert!(pos.z < 2.0);
            let expected = if server || n >= 3 {
                let start = if !server && n == 3 { 0.0 } else { base };
                start + (goal - start) * pos.z / 2.0
            } else {
                base + pos.z * pos.z / 4.0
            };
            assert_close(pos.y, expected);
        }
        step_until(&mut front, &mut clock, &Ground, |front| {
            store(front).get(OTHER).unwrap().motion.displayed.position.z == 2.0
        });
        assert_close(
            store(&front).get(OTHER + 3).unwrap().motion.displayed.position.y,
            5.0,
        );
        assert_close(
            store(&front).get(OTHER + 4).unwrap().motion.displayed.position.y,
            3.0,
        );
    }
}

#[test]
fn t_ent_05_scripted_collision_uses_displayed_character_and_exclusions() {
    use cs_client::session::messages::{DespawnReason, state_bits};
    use cs_world::{
        collision::Hit,
        movement::{MovementWorld, Vec2, Vec3},
    };
    use std::cell::Cell;

    #[derive(Default)]
    struct ProbeWorld {
        length: Cell<f32>,
    }
    impl MovementWorld for ProbeWorld {
        fn inside(&self, _: Vec2) -> bool {
            true
        }
        fn terrain_height(&self, _: Vec2) -> Option<f32> {
            Some(0.0)
        }
        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }
        fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
            None
        }
        fn probe(&self, _: Vec3, _: Vec3, metres: f32, _: Option<f32>) -> Option<Hit> {
            self.length.set(metres);
            None
        }
    }

    let mut linked = entity_spawn(15, EntityKind::Npc, [0.0, 0.0, 1.0]);
    if let ServerMessage::EntitySpawn { zone_object, .. } = &mut linked {
        *zone_object = Some(51);
    }
    let script = WorldScript::new(OWN)
        .at(0, entity_spawn(OTHER, EntityKind::Player, [0.0, 0.0, 0.9]))
        .at(0, entity_spawn(12, EntityKind::Player, [0.0, 0.0, 1.0]))
        .at(0, entity_spawn(13, EntityKind::Player, [0.0, 0.0, 1.0]))
        .at(0, entity_spawn(14, EntityKind::Player, [0.0, 0.0, 1.0]))
        .at(0, linked)
        .at(0, ServerMessage::Death { id: 12, killer: None })
        .at(
            0,
            ServerMessage::EntityState {
                id: 13,
                hp_pct: 100,
                state: state_bits::HIDDEN,
            },
        )
        .at(
            25,
            ServerMessage::EntityDespawn {
                id: 14,
                reason: DespawnReason::Left,
            },
        )
        .at(
            25,
            entity_move(OTHER, 25, [0.0, 0.0, 3.9], 0.0, MoveMode::Walk, Some(0.5)),
        )
        .at(
            55,
            ServerMessage::EntityState {
                id: OTHER,
                hp_pct: 80,
                state: state_bits::HIDDEN,
            },
        );
    let (mut front, mut clock, _) = movement_session_with(script, "", targeting_zones);
    let geometry = ProbeWorld::default();
    step_until(&mut front, &mut clock, &geometry, |front| {
        store(front).get(OTHER).unwrap().motion.tick.is_some()
    });
    let contact = store(&front).get(OTHER).unwrap().contact().unwrap();
    assert_close(contact.height, 1.8);
    assert!(contact.position.z < 1.1);
    for id in [12, 13, 14, 15] {
        assert!(store(&front).get(id).unwrap().contact().is_none());
    }
    key(&mut front, cs_platform::input::KeyCode::KeyW, true);
    for _ in 0..3 {
        clock.run(&mut front);
        front.step_world(&geometry, VIEWPORT);
    }
    assert_eq!(front.world_player().unwrap().position, [0.0; 3]);
    step_until(&mut front, &mut clock, &geometry, |front| {
        store(front).get(OTHER).unwrap().hidden_enemy()
    });
    for _ in 0..3 {
        clock.run(&mut front);
        front.step_world(&geometry, VIEWPORT);
    }
    assert!(front.world_player().unwrap().position[2] > 0.0);
    assert_close(geometry.length.get(), 4.5 * 0.05 + 0.0016667);
}

#[test]
fn t_ent_13_scripted_template_and_override_links_and_inert_items() {
    use cs_client::session::messages::{DespawnReason, state_bits};
    use cs_world::entities::Pick;
    let mut template = entity_spawn(OTHER, EntityKind::Npc, [1.0, 0.0, 0.0]);
    if let ServerMessage::EntitySpawn {
        template, companion, ..
    } = &mut template
    {
        *template = 8;
        *companion = Some(cs_client::session::messages::SpawnCompanion {
            owner: OWN,
            role: cs_client::session::messages::CompanionRole::Familiar,
            kind: 12,
        });
    }
    let mut override_link = template.clone();
    if let ServerMessage::EntitySpawn { id, zone_object, .. } = &mut override_link {
        *id = 12;
        *zone_object = Some(52);
    }
    let script = WorldScript::new(OWN)
        .at(0, template)
        .at(0, override_link)
        .at(0, entity_spawn(13, EntityKind::Item, [2.0, 0.0, 3.0]))
        .at(
            60,
            ServerMessage::EntityState {
                id: OTHER,
                hp_pct: 100,
                state: state_bits::OPEN,
            },
        )
        .at(
            60,
            entity_move(13, 60, [2.0, 0.0, 4.0], 0.0, MoveMode::Walk, Some(1.0)),
        )
        .at(
            63,
            ServerMessage::EntityDespawn {
                id: OTHER,
                reason: DespawnReason::OutOfRange,
            },
        );
    let (mut front, mut clock, _) = movement_session_with(script, "", npc_templates);
    let files = cs_testdata::build_files().unwrap();
    let shape_path = "meshes/shape_banner.glb";
    let shape = cs_formats::shape::ShapeAsset::from_slice(&files[shape_path]).unwrap();
    let zone = linked_zone(shape_path);
    let mut objects = cs_world::zone::PlacedObjects::new(&zone, |_| Some(&shape)).unwrap();
    assert!(objects.objects().iter().all(|object| !object.is_visible()));
    for (event, link) in store(&front).object_links() {
        objects.link(event, link.entity, link.state, |_, _| None).unwrap();
    }
    assert!(objects.objects().iter().all(|object| object.is_visible()));
    assert_eq!(store(&front).object_entity(51), Some(OTHER));
    assert_eq!(store(&front).object_entity(52), Some(12));
    let entity = store(&front).get(OTHER).unwrap();
    assert_eq!(entity.pick(), Some(Pick::Object(51)));
    assert_eq!(entity.companion.unwrap().owner, OWN);
    assert!(entity.contact().is_none());
    assert!(store(&front).get(13).unwrap().pick().is_none());
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).object_links()[&51].state == state_bits::OPEN
    });
    let open = store(&front).object_links()[&51];
    objects.link(51, open.entity, open.state, |_, _| None).unwrap();
    assert_eq!(objects.objects()[0].link_state(), state_bits::OPEN);
    assert!(store(&front).get(13).unwrap().motion.displayed.position.z > 3.0);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).object_entity(51).is_none()
    });
    assert!(store(&front).object_links().contains_key(&51));
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        !store(front).object_links().contains_key(&51)
    });
    objects.unlink(51, open.entity);
    assert!(!objects.objects()[0].is_visible());
    assert!(!objects.objects()[1].is_visible());
    assert!(objects.objects()[2].is_visible());
    assert_eq!(store(&front).object_entity(52), Some(12));
}

fn linked_zone(shape: &str) -> cs_formats::zone::Zone {
    use cs_formats::zone::{CellType, Grid, GridLists, Header, Object, ObjectFlags, Zone};
    let cell_types = vec![CellType::Normal];
    let lists = GridLists::from_lists(&cell_types, 1, [[]]).unwrap();
    Zone {
        header: Header {
            grid_origin: [-32.0; 2],
            sub_cell_size: 64.0,
            sub_cells_per_cell: 1,
            cells_x: 1,
            cells_z: 1,
            map_min: [-32.0; 2],
            map_max: [32.0; 2],
            ray_top: 64.0,
            terrain: "terrain/fixture.csterrain".into(),
        },
        shapes: vec![shape.into()],
        objects: [51, 51, 52]
            .into_iter()
            .enumerate()
            .map(|(index, event_id)| Object {
                shape: 0,
                home_cell: [0, 0],
                position: [index as f32, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
                flags: ObjectFlags {
                    server_owned: true,
                    ..Default::default()
                },
                event_id,
                event_kind: 0,
                nation: 0,
                link_id: 0,
                link_state: 0,
            })
            .collect(),
        object_effects: vec![],
        grid: Grid { cell_types, lists },
        faces: vec![],
        arrival: None,
        areas: vec![],
        sound_sets: vec![],
        sound_areas: vec![],
        lights: vec![],
        flags: vec![],
        birds: vec![],
    }
}

use cs_client::world::pick::{EventObject, EventObjectHit, PickHits, PickScene, Selection, cursor_ray};
use cs_engine::scene::camera::Camera;
use cs_platform::input::{ButtonState, CursorPosition, InputEvent, KeyCode, MouseButton, NamedKey};
use cs_world::{collision::Ray, entities::Entity, movement::Vec3};

#[derive(Default)]
struct PickFixture {
    bodies: std::collections::BTreeMap<u32, PickHits>,
    object: Option<EventObjectHit>,
    last_ray: Option<Ray>,
    corpse_queried: bool,
}

impl PickScene for PickFixture {
    fn character(&mut self, entity: &Entity, ray: Ray, _: bool) -> Option<PickHits> {
        self.last_ray = Some(ray);
        self.corpse_queried |= entity.kind.is_character() && entity.life != cs_world::entities::Life::Alive;
        self.bodies.get(&entity.id).copied()
    }

    fn object(&self, _: Ray, event: Option<u32>, _: bool) -> Option<EventObjectHit> {
        self.object
            .filter(|hit| event.is_none_or(|event| event == hit.object.id))
    }

    fn radius(&self, _: &Entity) -> Option<f32> {
        Some(0.5)
    }
}

impl PickFixture {
    fn body(&mut self, id: u32, detail: bool, base_only: bool) {
        self.bodies.insert(
            id,
            PickHits {
                collision: Some(Vec3::ONE),
                bounds: Some(Vec3::ONE),
                has_collision: true,
                detail: detail.then_some(Vec3::ONE),
                base_only,
            },
        );
    }

    fn object_at(&mut self, id: u32, x: f32) {
        self.object = Some(EventObjectHit {
            point: Vec3::new(x, 0.8, 0.0),
            object: EventObject {
                id,
                kind: 1,
                nation: 0,
                position: Vec3::new(x, 0.0, 0.0),
                size: Vec3::ONE,
                radius: 0.5,
            },
        });
    }
}

fn target_step(front: &mut FrontRuntime, clock: &mut FrameLoop, picks: &mut PickFixture) {
    clock.run(front);
    let camera = Camera {
        target: Vec3::new(0.0, 0.0, 2.0),
        distance: 7.0,
        yaw: 0.0,
        pitch: -0.4,
        ..Camera::default()
    };
    front.step_world_with_picks(&FlatWorld, picks, VIEWPORT, Some(&camera));
}

fn mouse_target(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    button: MouseButton,
    state: ButtonState,
    x: f64,
) {
    front.queue_input(InputEvent::MouseButton {
        button,
        state,
        position: CursorPosition { x, y: 400.0 },
        synthetic: false,
    });
    target_step(front, clock, picks);
}

fn click_target(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    button: MouseButton,
    x: f64,
) {
    mouse_target(front, clock, picks, button, ButtonState::Pressed, x);
    mouse_target(front, clock, picks, button, ButtonState::Released, x);
}

fn press_target(front: &mut FrontRuntime, clock: &mut FrameLoop, picks: &mut PickFixture, code: KeyCode) {
    key(front, code, true);
    target_step(front, clock, picks);
    key(front, code, false);
    target_step(front, clock, picks);
}

fn target_spawn(id: u32, kind: EntityKind, x: f32, z: f32, nation_id: u8, bits: u32) -> ServerMessage {
    let mut spawn = entity_spawn(id, kind, [x, 0.0, z]);
    if let ServerMessage::EntitySpawn {
        nation,
        state,
        equipment,
        reach_radius,
        ..
    } = &mut spawn
    {
        *nation = nation_id;
        *state = bits;
        equipment.clear();
        // Match the default half-metre attack distance after the reach margin.
        *reach_radius = matches!(kind, EntityKind::Npc | EntityKind::Monster).then_some(1.0);
    }
    spawn
}

fn target_messages(recording: &Recording) -> Vec<ClientMessage> {
    recording
        .messages()
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| {
            matches!(
                message,
                ClientMessage::Target { .. }
                    | ClientMessage::AttackStart { .. }
                    | ClientMessage::AttackStop
                    | ClientMessage::TargetHpRequest { .. }
                    | ClientMessage::Interact { .. }
                    | ClientMessage::ObjectUse { .. }
                    | ClientMessage::LootOpen { .. }
            )
        })
        .collect()
}

#[test]
fn t_inp_05_cursor_pick_order_and_exclusions() {
    use cs_client::session::messages::state_bits::{GM, HIDDEN};
    use cs_formats::table::RowInput;
    use cs_profile::engine::controls::CONTROLS_FILE;

    let ray = cursor_ray(
        &Camera::default(),
        CursorPosition { x: 0.0, y: 0.0 },
        cs_platform::window::PixelSize { width: 1, height: 1 },
        0.0,
    )
    .unwrap();
    assert!(ray.direction.distance(Camera::default().forward()) < 1e-6);

    for (order, npc_wins) in [("npcs_first", true), ("distance", false)] {
        let source = fixture::source(false, false)
            .unwrap()
            .with(CONTROLS_FILE, format!("[pick]\ncoarse_order = '{order}'"));
        let mut linked = target_spawn(14, EntityKind::Npc, 0.0, 2.0, 1, 0);
        if let ServerMessage::EntitySpawn { zone_object, .. } = &mut linked {
            *zone_object = Some(51);
        }
        let mut excluded = target_spawn(15, EntityKind::Npc, 0.0, 0.0, 1, 0);
        if let ServerMessage::EntitySpawn { template, .. } = &mut excluded {
            *template = 8;
        }
        let mut missing = target_spawn(18, EntityKind::Npc, 0.0, 0.1, 2, 0);
        if let ServerMessage::EntitySpawn { template, .. } = &mut missing {
            *template = 99;
        }
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(11, EntityKind::Player, 0.0, 1.0, 1, 0))
            .at(0, target_spawn(19, EntityKind::Npc, 0.0, 2.0, 1, 0))
            .at(0, target_spawn(12, EntityKind::Npc, 0.0, 2.0, 1, 0))
            .at(0, target_spawn(13, EntityKind::Player, 0.0, 0.2, 1, GM))
            .at(0, linked)
            .at(0, excluded)
            .at(0, target_spawn(17, EntityKind::Player, 0.0, 0.05, 2, HIDDEN))
            .at(0, missing)
            .at(0, target_spawn(16, EntityKind::Npc, 0.0, 3.0, 1, 0))
            .at(0, ServerMessage::Death { id: 16, killer: None });
        let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
            npc_templates(content);
            content.tables.insert("looks".into(), fixture_entity_table(
                "[[column]]\nname = 'id'\ntype = 'u32'\nkey = true\n[[column]]\nname = 'selectable'\ntype = 'bool'",
                vec![
                    RowInput::new(()).with("id", 90u32).with("selectable", false),
                    RowInput::new(()).with("id", 91u32).with("selectable", true),
                ],
            ));
        });
        let mut picks = PickFixture::default();
        picks.body(11, false, false);
        picks.body(12, true, false);
        picks.body(19, true, false);
        picks.body(15, true, true);
        picks.body(17, true, true);
        picks.body(18, true, true);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 715.0);
        assert_eq!(
            front.world_target(),
            Some(Selection::Entity(12)),
            "equal-distance cursor hits use the smaller ID"
        );
        assert!(picks.last_ray.is_some_and(|ray| ray.direction.is_normalized()));
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 715.0);
        assert_eq!(
            target_messages(&log).contains(&ClientMessage::Interact { target: 12 }),
            npc_wins
        );

        picks.bodies.insert(
            11,
            PickHits {
                base_only: true,
                bounds: Some(Vec3::ONE),
                ..Default::default()
            },
        );
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 725.0);
        assert_eq!(
            front.world_target(),
            Some(Selection::Entity(11)),
            "base-body pass wins by its bounding box"
        );
        picks.bodies.clear();
        picks.body(13, true, true);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 735.0);
        assert_eq!(front.world_target(), None);
        picks.bodies.clear();
        picks.object_at(51, 1.0);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 745.0);
        assert_eq!(front.world_target(), Some(Selection::Entity(14)));
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 745.0);
        assert!(target_messages(&log).contains(&ClientMessage::Interact { target: 14 }));
        picks.object = None;
        picks.body(16, true, true);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 755.0);
        assert_eq!(front.world_target(), None);
        assert!(matches!(
            target_messages(&log).last(),
            Some(ClientMessage::Target { target: None })
        ));
    }
}

#[test]
fn t_inp_06_activation_in_each_view_aiming_and_lifecycle() {
    use cs_formats::cursor::CursorState;
    use cs_profile::engine::controls::CONTROLS_FILE;

    for view in ["behind", "front", "first_person", "orbit"] {
        let source = fixture::source(false, false)
            .unwrap()
            .with(CONTROLS_FILE, format!("[camera]\nstart_view = '{view}'"))
            .with(
                "strings/en/controls.toml",
                r#"
"controls.attack_start" = "Attacking {name}"
"controls.attack_stop" = "Attack stopped"
"#,
            );
        let source = source.with(
            "strings/en/npc.toml",
            "'npc.fixture.creature' = 'Training Creature'",
        );
        let attack = ClientMessage::AttackStart { target: 12 };
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(12, EntityKind::Monster, 0.0, 0.3, 2, 0))
            .at(0, target_spawn(13, EntityKind::Player, 0.0, 3.0, 1, 0))
            .at(0, target_spawn(14, EntityKind::Player, 0.0, 4.0, 1, 0))
            .on_send(
                ClientMessage::Emote { action: 8 },
                [(
                    0,
                    ServerMessage::Death {
                        id: 12,
                        killer: Some(OWN),
                    },
                )],
            );
        let (mut front, mut clock, log) = movement_session_from(script, &source, npc_templates);
        assert_eq!(front.world_controls().unwrap().camera.view().name(), view);
        let mut picks = PickFixture::default();
        picks.body(12, true, true);
        mouse_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            ButtonState::Pressed,
            700.0,
        );
        assert_eq!(front.world_cursor(), CursorState::Click);
        assert_eq!(front.world_target(), Some(Selection::Entity(12)));
        mouse_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            ButtonState::Released,
            700.0,
        );
        assert_eq!(front.world_cursor(), CursorState::Normal);
        assert!(!front.world_auto_attack());
        key(&mut front, KeyCode::ControlLeft, true);
        mouse_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            ButtonState::Pressed,
            720.0,
        );
        assert!(front.world_auto_attack());
        assert_eq!(front.world_cursor(), CursorState::Attack);
        key(&mut front, KeyCode::ControlLeft, false);
        mouse_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            ButtonState::Released,
            720.0,
        );
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 720.0);
        assert_eq!(front.world_cursor(), CursorState::Attack);
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
        assert!(!front.world_auto_attack());
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 730.0);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 730.0);
        assert!(front.world_auto_attack(), "double click in {view}");
        assert_eq!(attack_messages(&log).len(), 3);
        assert_eq!(
            target_messages(&log),
            [
                ClientMessage::Target { target: Some(12) },
                ClientMessage::TargetHpRequest { target: 12 },
                attack.clone(),
                ClientMessage::AttackStop,
                attack,
            ]
        );
        let lines = front.hud().unwrap().lines();
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.text == "Attacking Training Creature")
                .count(),
            2
        );
        assert!(lines.iter().any(|line| line.text == "Attack stopped"));
        front.send_world(ClientMessage::Emote { action: 8 }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(front.world_target(), None);
        assert!(!front.world_auto_attack());
        assert!(matches!(
            target_messages(&log).last(),
            Some(ClientMessage::AttackStart { target: 12 })
        ));

        front.set_world_party(vec![OWN, 14, 13]);
        press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyX);
        assert_eq!(front.world_target(), Some(Selection::Entity(13)));
        press_target(&mut front, &mut clock, &mut picks, KeyCode::Tab);
        assert_eq!(front.world_target(), Some(Selection::Entity(14)));

        picks.bodies.clear();
        picks.body(13, true, true);
        front.set_main_cast_pending(true);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 750.0);
        // SKC-057 (Q-2328): under the cast lock a press neither selects nor clears the selection.
        assert_eq!(front.world_target(), Some(Selection::Entity(14)));
        front.set_main_cast_pending(false);

        front.aim_at_ground(Some(22), 1.5);
        picks.bodies.clear();
        front.queue_input(InputEvent::CursorMoved(CursorPosition { x: 730.0, y: 570.0 }));
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(front.world_cursor(), CursorState::SkillTarget);
        let ground = front.ground_aim().unwrap().point.unwrap();
        assert_eq!(ground.y, 0.0);
        let position = front.world_player().unwrap().position;
        mouse_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            ButtonState::Pressed,
            730.0,
        );
        assert!(front.ground_aim().unwrap().fixed_at.is_some());
        assert_eq!(front.world_player().unwrap().position, position);
        front.queue_input(InputEvent::Key(cs_platform::input::KeyEvent {
            physical: cs_platform::input::PhysicalKey::Code(KeyCode::Escape),
            logical: cs_platform::input::LogicalKey::Named(NamedKey::Escape),
            location: Default::default(),
            state: ButtonState::Pressed,
            repeat: false,
            synthetic: false,
        }));
        target_step(&mut front, &mut clock, &mut picks);
        assert!(front.ground_aim().is_none());
    }
}

fn targeting_zones(content: &mut FrontContent) {
    use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};
    use cs_profile::engine::zone::{HOSTILITY, ZONES};

    let engine = engine_tables().unwrap();
    let schema = engine.get(HOSTILITY).unwrap();
    let mut policies = TableBuilder::new(schema);
    assert!(
        policies.push_row(
            RowInput::new(())
                .with("id", 0u32)
                .with("players", "other_nation")
                .with("npcs", "all")
                .with("neutral_nations", vec![3u32])
        )
    );
    let policies = policies.finish(&NoResolver).unwrap();
    content.tables.insert(
        HOSTILITY.into(),
        Table::from_bytes_expecting(policies.bytes(), schema).unwrap(),
    );
    content.tables.insert(
        ZONES.into(),
        fixture_entity_table(
            "[[column]]\nname = 'id'\ntype = 'u32'\nkey = true\n\
         [[column]]\nname = 'hostility'\ntype = 'u8'\nnullable = true\n\
         [[column]]\nname = 'trade_other_nations'\ntype = 'bool'\n\
         [[column]]\nname = 'talk_other_nations'\ntype = 'bool'",
            vec![
                RowInput::new(())
                    .with("id", 14u32)
                    .with("hostility", 0u32)
                    .with("trade_other_nations", true)
                    .with("talk_other_nations", false),
                RowInput::new(())
                    .with("id", 15u32)
                    .with("trade_other_nations", false)
                    .with("talk_other_nations", true),
            ],
        ),
    );
}

#[test]
fn t_inp_06_target_key_ties_and_wkc_060_zone_fallback() {
    use cs_client::world::pick::ZoneRules;

    let mut high = target_spawn(9, EntityKind::Npc, 0.0, 0.1, 1, 0);
    if let ServerMessage::EntitySpawn { position, .. } = &mut high {
        position[1] = 20.0;
    }
    let script = WorldScript::new(OWN)
        .at(0, high)
        .at(0, target_spawn(12, EntityKind::Npc, 0.0, 0.4, 1, 0))
        .at(0, target_spawn(11, EntityKind::Npc, 0.0, 0.4, 1, 0))
        .at(0, target_spawn(21, EntityKind::Player, 0.0, 0.4, 2, 0))
        .at(0, target_spawn(20, EntityKind::Player, 0.0, 0.4, 2, 0))
        .at(0, target_spawn(22, EntityKind::Player, 0.0, 0.1, 3, 0))
        .on_send(
            ClientMessage::Emote { action: 8 },
            [
                (
                    0,
                    ServerMessage::ZoneChange {
                        zone: 15,
                        position: [0.0; 3],
                        heading: 0.0,
                    },
                ),
                (4, target_spawn(30, EntityKind::Player, 0.0, 0.1, 2, 0)),
                (4, target_spawn(31, EntityKind::Npc, 0.0, 0.2, 1, 0)),
                (4, target_spawn(32, EntityKind::Npc, 0.0, 0.3, 2, 0)),
                (4, ServerMessage::ZoneEntered { zone: 15 }),
            ],
        );
    let source = fixture::source(false, false).unwrap();
    let (mut front, mut clock, recording) = movement_session_from(script, &source, |content| {
        targeting_zones(content);
        npc_templates(content);
    });
    let mut picks = PickFixture::default();
    assert_eq!(
        front.world_zone_rules(),
        Some(ZoneRules {
            hostility: Some(0),
            trade_other_nations: true,
            ..ZoneRules::default()
        })
    );
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    assert_eq!(front.world_target(), Some(Selection::Entity(20)));
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyB);
    assert_eq!(front.world_target(), Some(Selection::Entity(11)));
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(target_messages(&recording).contains(&ClientMessage::AttackStart { target: 11 }));
    front.set_world_party(vec![OWN, 21, 20]);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyX);
    assert_eq!(front.world_target(), Some(Selection::Entity(21)));
    press_target(&mut front, &mut clock, &mut picks, KeyCode::Tab);
    assert_eq!(front.world_target(), Some(Selection::Entity(20)));

    front.send_world(ClientMessage::Emote { action: 8 }).unwrap();
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.screen() == Screen::World
            && front.world_player().is_some_and(|player| player.zone == 15)
            && store(front).get(32).is_some()
    });
    assert_eq!(
        front.world_zone_rules(),
        Some(ZoneRules {
            talk_other_nations: true,
            ..ZoneRules::default()
        })
    );
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    assert_eq!(front.world_target(), Some(Selection::Entity(32)));
}

#[test]
fn t_inp_06_each_missed_target_key_can_keep_or_clear_selection() {
    use cs_profile::engine::controls::{CONTROLS_FILE, TARGET_ACTIONS};

    for listed in [false, true] {
        let actions = if listed { TARGET_ACTIONS } else { &[] };
        let source = fixture::source(false, false).unwrap().with(
            CONTROLS_FILE,
            format!("[camera]\nstart_view = 'behind'\n[targeting]\nmiss_clears = {actions:?}"),
        );
        let script = WorldScript::new(OWN).at(0, target_spawn(11, EntityKind::Player, 0.0, 1.0, 1, 0));
        let (mut front, mut clock, recording) = movement_session_from(script, &source, |_| {});
        let mut picks = PickFixture::default();
        picks.body(11, true, false);
        for (index, key) in [KeyCode::KeyZ, KeyCode::KeyX, KeyCode::KeyB, KeyCode::Tab]
            .into_iter()
            .enumerate()
        {
            click_target(
                &mut front,
                &mut clock,
                &mut picks,
                MouseButton::Left,
                700.0 + 15.0 * index as f64,
            );
            assert_eq!(front.world_target(), Some(Selection::Entity(11)));
            let before = target_messages(&recording).len();
            press_target(&mut front, &mut clock, &mut picks, key);
            let messages = target_messages(&recording);
            if listed {
                assert_eq!(front.world_target(), None);
                assert_eq!(&messages[before..], &[ClientMessage::Target { target: None }]);
            } else {
                assert_eq!(front.world_target(), Some(Selection::Entity(11)));
                assert_eq!(messages.len(), before);
            }
        }
    }
}

fn targeting_items(content: &mut FrontContent) {
    use cs_formats::table::RowInput;
    use cs_profile::engine::items::{EQUIPMENT_SLOTS, ITEM_VARIANTS, ITEMS};

    content.tables.insert(
        EQUIPMENT_SLOTS.into(),
        fixture_entity_table(
            "[[column]]\nname = 'id'\ntype = 'u32'\nkey = true\n\
         [[column]]\nname = 'role'\ntype = 'enum'\nvalues = ['right_hand', 'left_hand']",
            vec![
                RowInput::new(()).with("id", 6u32).with("role", "right_hand"),
                RowInput::new(()).with("id", 9u32).with("role", "left_hand"),
            ],
        ),
    );
    content.tables.insert(
        ITEMS.into(),
        fixture_entity_table(
            "[[column]]\nname = 'id'\ntype = 'u32'\nkey = true\n\
         [[column]]\nname = 'category'\ntype = 'enum'\nvalues = ['weapon', 'shield']\n\
         [[column]]\nname = 'reach'\ntype = 'f32'\n\
         [[column]]\nname = 'kind'\ntype = 'u16'\n\
         [[column]]\nname = 'attack_interval'\ntype = 'f32'\n\
         [[column]]\nname = 'variant_set'\ntype = 'u16'\nnullable = true\n\
         [[column]]\nname = 'blocks'\ntype = 'list<u8>'\nmax_items = 8",
            [
                (100, "shield", 8.0, 0.0, vec![6u32]),
                (200, "weapon", 8.0, 0.0, vec![]),
                (300, "weapon", 2.0, 1.0, vec![6u32]),
                (400, "weapon", 1.0, 1.0, vec![]),
                (500, "weapon", 2.0, 4.0, vec![]),
            ]
            .into_iter()
            .map(|(id, category, reach, interval, blocks)| {
                let row = RowInput::new(())
                    .with("id", id as u32)
                    .with("category", category)
                    .with("reach", reach)
                    .with("kind", 7u32)
                    .with("attack_interval", interval)
                    .with("blocks", blocks);
                if id == 500 {
                    row.with("variant_set", 7u32)
                } else {
                    row
                }
            })
            .collect(),
        ),
    );
    content.tables.insert(
        ITEM_VARIANTS.into(),
        fixture_entity_table(
            "[[column]]\nname = 'id'\ntype = 'u32'\nkey = true\n\
         [[column]]\nname = 'interval_percent'\ntype = 'u16'",
            vec![
                RowInput::new(())
                    .with("id", 701u32)
                    .with("interval_percent", 50u32),
            ],
        ),
    );
}

fn target_equipment(slots: &[(u8, u32)]) -> ServerMessage {
    use cs_client::session::messages::EquippedItem;

    ServerMessage::EntityLooks {
        id: OWN,
        appearance: vec![],
        equipment: slots
            .iter()
            .map(|&(slot, item)| EquippedItem { slot, item })
            .collect(),
        form: 0,
        wear: None,
    }
}

fn attack_messages(log: &Recording) -> Vec<RecordedMessage> {
    log.messages()
        .into_iter()
        .filter(|entry| {
            matches!(
                entry.message,
                ClientMessage::AttackStart { .. } | ClientMessage::AttackStop
            )
        })
        .collect()
}

#[test]
fn t_inp_06_itm_041_map_314_client_enforces_horizontal_weapon_reach() {
    let mut elevated = target_spawn(12, EntityKind::Monster, 0.0, 2.5, 2, 0);
    if let ServerMessage::EntitySpawn { position, .. } = &mut elevated {
        position[1] = 20.0;
    }
    let mut script = WorldScript::new(OWN).at(0, elevated);
    for (action, slots) in [
        (1, &[(9, 100)][..]),
        (2, &[(9, 200)]),
        (3, &[(9, 300)]),
        (4, &[(6, 400), (9, 200)]),
        (5, &[(6, 500)]),
    ] {
        script = script.on_send(ClientMessage::Emote { action }, [(0, target_equipment(slots))]);
    }
    let source = fixture::source(false, false).unwrap().with(
        cs_profile::engine::controls::CONTROLS_FILE,
        "[camera]\nstart_view = 'behind'",
    );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
    });
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(front.world_auto_attack());
    assert!(attack_messages(&log).is_empty());
    let start = ClientMessage::AttackStart { target: 12 };
    for (action, expected) in [
        (1, vec![]),
        (2, vec![]),
        (3, vec![start.clone()]),
        (4, vec![start.clone(), ClientMessage::AttackStop]),
        (5, vec![start.clone(), ClientMessage::AttackStop, start]),
    ] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        for _ in 0..4 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        assert_eq!(
            attack_messages(&log)
                .into_iter()
                .map(|entry| entry.message)
                .collect::<Vec<_>>(),
            expected
        );
        assert!(front.world_auto_attack());
    }
}

#[test]
fn t_inp_06_attack_changes_wait_for_the_debounce_and_use_latest_range() {
    let start = ClientMessage::AttackStart { target: OTHER };
    let mut script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 0.3, 2, 0))
        .on_send(
            start.clone(),
            [(
                0,
                ServerMessage::AttackResult {
                    attacker: OWN,
                    target: OTHER,
                    result: AttackOutcome::Hit,
                    damage: 1,
                    target_hp_pct: 99,
                    kind: None,
                },
            )],
        );
    // Each emote puts the target at its new place within the frame: a fast move there, then the stop (a stop alone
    // keeps the last pace, ENT-031, Q-2683).
    for (action, z) in [(1, 0.8), (2, 0.3), (3, 0.8), (4, 0.3)] {
        let tick = 2 * u32::from(action);
        script = script.on_send(
            ClientMessage::Emote { action },
            [
                (
                    0,
                    entity_move(OTHER, tick - 1, [0.0, 0.0, z], 0.0, MoveMode::Run, Some(100.0)),
                ),
                (
                    0,
                    entity_move(OTHER, tick, [0.0, 0.0, z], 0.0, MoveMode::Stop, Some(0.0)),
                ),
            ],
        );
    }
    let source = fixture::source(false, false).unwrap().with(
        cs_profile::engine::controls::CONTROLS_FILE,
        "[camera]\nstart_view = 'behind'",
    );
    let (mut front, mut clock, log) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    key(&mut front, KeyCode::KeyR, true);
    target_step(&mut front, &mut clock, &mut picks);
    key(&mut front, KeyCode::KeyR, false);
    let enabled = front.front_time().now;
    assert_eq!(attack_messages(&log)[0].message, start);
    for action in [1, 2, 3] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(attack_messages(&log).len(), 1);
    }
    target_step(&mut front, &mut clock, &mut picks);
    assert!((front.front_time().now - enabled - 0.2).abs() < 1e-6);
    assert_eq!(attack_messages(&log)[1].message, ClientMessage::AttackStop);
    front.send_world(ClientMessage::Emote { action: 4 }).unwrap();
    for _ in 0..3 {
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(attack_messages(&log).len(), 2);
    }
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(attack_messages(&log)[2].message, start);
    assert!(front.world_auto_attack());
    for _ in 0..30 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    assert_eq!(attack_messages(&log).len(), 3);
}

#[test]
fn t_inp_06_t_ent_08_target_death_corpse_picking_and_bundle_geometry() {
    use cs_world::entities::Life;

    let source = cs_testdata::hud::source("target.keep_dead = true", false)
        .unwrap()
        .with(cs_profile::MANIFEST_ID, "name = 'test-hud'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud', 'effects', 'entities']")
        .with(
            cs_profile::engine::entities::FILE,
            "die_max = 0.5\n[corpse]\nremain = 1.0\nfade = 0.0",
        );
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(12, EntityKind::Monster, 0.0, 2.0, 2, 0))
        .at(0, target_spawn(13, EntityKind::Item, 0.0, 2.0, 0, 0))
        .at(0, target_equipment(&[(6, 500)]))
        .on_send(
            ClientMessage::Emote { action: 8 },
            [(
                0,
                ServerMessage::Death {
                    id: 12,
                    killer: Some(OWN),
                },
            )],
        );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
    });
    let mut picks = PickFixture::default();
    picks.body(12, true, true);
    key(&mut front, KeyCode::ControlLeft, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    key(&mut front, KeyCode::ControlLeft, false);
    assert!(front.world_auto_attack());
    front.send_world(ClientMessage::Emote { action: 8 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(store(&front).get(12).unwrap().life, Life::Dying);
    assert_eq!(front.world_target(), Some(Selection::Entity(12)));
    assert!(!front.world_auto_attack());
    assert!(!target_bar(&front).visible());
    assert!(!target_messages(&log).contains(&ClientMessage::AttackStop));

    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 710.0);
    assert!(!picks.corpse_queried);
    assert!(!target_messages(&log).contains(&ClientMessage::LootOpen { bundle: 13 }));
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(12).unwrap().life == Life::Corpse
    });
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 720.0);
    assert!(picks.corpse_queried);
    assert!(!target_messages(&log).contains(&ClientMessage::LootOpen { bundle: 13 }));
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(12).is_none()
    });
    assert_eq!(front.world_target(), None);

    picks.body(13, true, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 730.0);
    assert!(target_messages(&log).contains(&ClientMessage::LootOpen { bundle: 13 }));
    assert_eq!(front.world_target(), None);
}

/// HUD-050, HUD-052, INP-063 (Q-1606): with `hud.target.clear_dead = corpse` a killed monster
/// stays selected, its bar at 0 %, until it becomes a corpse; then auto-attack switches off with
/// one `attack_stop` line (`controls.attack_stop_on_loss`) and no `AttackStop`.
#[test]
fn q_1606_a_dying_target_keeps_its_bar_until_its_corpse_then_prints_attack_stop() {
    use cs_world::entities::Life;

    let source = cs_testdata::hud::source("target.clear_dead = 'corpse'", false)
        .unwrap()
        .with(cs_profile::MANIFEST_ID, "name = 'test-hud'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud', 'effects', 'entities']")
        .with(cs_profile::engine::entities::FILE, "die_max = 0.5")
        .with(
            cs_profile::engine::controls::CONTROLS_FILE,
            "[controls]\nattack_stop_on_loss = true",
        )
        .with(
            "strings/en/controls.toml",
            "\"controls.attack_stop\" = \"Attack stopped\"",
        );
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(12, EntityKind::Monster, 0.0, 2.0, 2, 0))
        .at(0, target_equipment(&[(6, 500)]))
        .on_send(
            ClientMessage::Emote { action: 8 },
            [(
                0,
                ServerMessage::Death {
                    id: 12,
                    killer: Some(OWN),
                },
            )],
        );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        npc_templates(content);
        targeting_items(content);
    });
    let mut picks = PickFixture::default();
    picks.body(12, true, true);
    key(&mut front, KeyCode::ControlLeft, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    key(&mut front, KeyCode::ControlLeft, false);
    assert!(front.world_auto_attack());
    let stop_lines = |front: &FrontRuntime| {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .filter(|line| line.text == "Attack stopped")
            .count()
    };
    front.send_world(ClientMessage::Emote { action: 8 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    let mut dying_frames = 0;
    while store(&front).get(12).unwrap().life != Life::Corpse {
        assert_eq!(front.world_target(), Some(Selection::Entity(12)));
        assert!(front.world_auto_attack());
        assert!(target_bar(&front).visible(), "the bar stays while it dies");
        assert_eq!(target_value(&front), 0.0);
        assert_eq!(stop_lines(&front), 0);
        dying_frames += 1;
        assert!(dying_frames < 40, "the monster never became a corpse");
        target_step(&mut front, &mut clock, &mut picks);
    }
    assert!(dying_frames > 1);
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(front.world_target(), None);
    assert!(!front.world_auto_attack());
    assert!(!target_bar(&front).visible());
    for _ in 0..5 {
        target_step(&mut front, &mut clock, &mut picks);
    }
    assert_eq!(stop_lines(&front), 1, "one attack_stop line");
    assert!(!target_messages(&log).contains(&ClientMessage::AttackStop));
}

#[test]
fn t_inp_06_npc_and_object_interaction_ranges() {
    let strings = cs_formats::strings::parse_source(
        "en",
        "controls",
        br#"
"controls.too_far_npc" = "NPC is out of range"
"controls.too_far_object" = "Object is out of range"
"controls.confirm" = "Talk to this character?"
"#,
    )
    .unwrap();
    let source = cs_testdata::hud::source("", false).unwrap().with(
        cs_profile::engine::controls::CONTROLS_FILE,
        "[camera]\nstart_view = 'behind'\n[interact]\nconfirm = [{ types = [0], text = 'controls.confirm' }]",
    ).with("strings/en/controls.csstr", cs_formats::strings::write(&strings).unwrap());
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(12, EntityKind::Npc, 0.0, 8.9, 1, 0))
        .at(0, target_spawn(13, EntityKind::Npc, 0.0, 9.1, 1, 0));
    let (mut front, mut clock, log) = movement_session_from(script, &source, npc_templates);
    let mut picks = PickFixture::default();
    for id in [12, 13] {
        picks.bodies.clear();
        picks.body(id, true, true);
        click_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            720.0 + f64::from(id),
        );
        click_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Right,
            720.0 + f64::from(id),
        );
        if id == 12 {
            assert!(!target_messages(&log).contains(&ClientMessage::Interact { target: 12 }));
            front.queue_action(ScreenAction::BoxAnswer {
                role: "controls.interact".into(),
                answer: cs_ui::BoxAnswer::Yes,
                text: None,
            });
            target_step(&mut front, &mut clock, &mut picks);
        }
    }
    let mut object_targets = Vec::new();
    picks.bodies.clear();
    for (id, distance) in [(51, 2.9), (52, 3.1)] {
        picks.object_at(id, distance);
        click_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            680.0 + f64::from(id) * 6.0 % 100.0,
        );
        object_targets.push(front.world_target());
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 750.0);
    }
    assert_eq!(
        object_targets,
        [Some(Selection::Object(51)), Some(Selection::Object(52))]
    );
    let messages = target_messages(&log);
    assert!(messages.contains(&ClientMessage::Interact { target: 12 }));
    assert!(!messages.contains(&ClientMessage::Interact { target: 13 }));
    assert!(messages.contains(&ClientMessage::ObjectUse { event_id: 51 }));
    assert!(!messages.contains(&ClientMessage::ObjectUse { event_id: 52 }));
    let lines = front.hud().unwrap().lines();
    assert!(lines.iter().any(|line| line.text == "NPC is out of range"));
    assert!(lines.iter().any(|line| line.text == "Object is out of range"));
}

// T-HUD-23, HUD-058: an object target whose event kind has a `hud.target.objects` row (the first matching one) shows
// the row's name in the target colour of `npc_ally` (nation 0 or the player's) or `npc_enemy`, a full bar set at
// once, no level and no `TargetHpRequest`; an object without a row shows no bar, and clearing hides it.
#[test]
fn t_hud_23_hud_058_object_targets_show_their_row_name_full_bar_and_no_hp_request() {
    use cs_formats::layout::NodeKind;
    let source = cs_testdata::hud::source_with_strings(
        "[target]\nobjects = [{ kind = 1, nation = 99, name = 'hud.fixture.enemy_gate' }, { kind = 1, name = 'hud.fixture.gate' }]",
        false,
        "\"hud.fixture.enemy_gate\" = \"Enemy Gate\"\n\"hud.fixture.gate\" = \"Gate\"",
    )
    .unwrap();
    let (mut front, mut clock, log) = movement_session_from(WorldScript::new(OWN), &source, npc_templates);
    let mut picks = PickFixture::default();
    for (id, kind, nation, expected) in [
        (51, 1, 0, Some(("Gate", 0xff10_64ff))),
        (52, 1, 99, Some(("Enemy Gate", 0xffff_6060))),
        (53, 7, 0, None),
    ] {
        picks.object_at(id, 1.0);
        if let Some(hit) = &mut picks.object {
            hit.object.kind = kind;
            hit.object.nation = nation;
        }
        click_target(
            &mut front,
            &mut clock,
            &mut picks,
            MouseButton::Left,
            700.0 + f64::from(id),
        );
        let Some((name, colour)) = expected else {
            assert!(!target_bar(&front).visible(), "object {id} has no row");
            continue;
        };
        assert_eq!(front.world_target(), Some(Selection::Object(id)));
        assert!(target_bar(&front).visible(), "object {id}");
        assert_eq!(target_control(&front, "text_target").text.as_deref(), Some(name));
        assert!(
            matches!(&target_control(&front, "text_target").kind, NodeKind::Text(spec) if spec.colour == colour),
            "object {id}"
        );
        assert_eq!(target_control(&front, "text_level").text.as_deref(), Some(""));
        assert_eq!(target_value(&front), 100.0);
    }
    assert!(
        !target_messages(&log)
            .iter()
            .any(|message| matches!(message, ClientMessage::TargetHpRequest { .. }))
    );
    picks.object_at(51, 1.0);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 760.0);
    assert!(target_bar(&front).visible());
    picks.object = None;
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 770.0);
    assert_eq!(front.world_target(), None);
    assert!(
        !target_bar(&front).visible(),
        "clearing the object target hides the bar"
    );
}

fn target_bar(front: &FrontRuntime) -> &cs_ui::windows::UiWindow {
    let ui = &front.ui.windows;
    ui.window(ui.named_window("target_bar").unwrap()).unwrap()
}

fn target_control<'a>(front: &'a FrontRuntime, name: &str) -> &'a cs_ui::tree::UiNode {
    let tree = &target_bar(front).tree;
    tree.node(tree.find([name]).unwrap()).unwrap()
}

fn target_value(front: &FrontRuntime) -> f64 {
    match &target_control(front, "pro_target").control {
        cs_ui::controls::ControlState::Progress(progress) => progress.value(),
        _ => unreachable!(),
    }
}

#[test] // MSG-009A, T-HUD-05.
fn t_hud_05_target_bar_names_npcs_from_templates_and_players_literally() {
    let source = cs_testdata::hud::source("", false)
        .unwrap()
        .with("strings/en/npc.toml", "'npc.fixture.creature' = 'Town Guide'");
    for (kind, template, name, expected) in [
        (EntityKind::Npc, 7, "", "Town Guide"),
        (EntityKind::Npc, 9, "", ""),
        (
            EntityKind::Player,
            7,
            "npc.fixture.creature",
            "npc.fixture.creature",
        ),
    ] {
        let mut actor = target_spawn(12, kind, 0.0, 2.0, 2, 0);
        if let ServerMessage::EntitySpawn {
            template: id,
            name: literal,
            ..
        } = &mut actor
        {
            *id = template;
            *literal = name.into();
        }
        let script = WorldScript::new(OWN).at(0, actor);
        let (mut front, mut clock, _) = movement_session_from(script, &source, npc_templates);
        let mut picks = PickFixture::default();
        picks.body(12, true, true);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 730.0);
        assert_eq!(
            front.world_target(),
            Some(Selection::Entity(12)),
            "{kind:?} {template}"
        );
        assert_eq!(
            target_control(&front, "text_target").text.as_deref(),
            Some(expected)
        );
        assert!(matches!(&target_control(&front, "text_target").control,
            cs_ui::controls::ControlState::Text(state)
            if state.effect_offsets == Some(&[[1.0, 1.0], [2.0, 2.0]])));
    }
}

#[test]
fn t_hud_05_target_bar_requests_smoothing_and_lines() {
    use cs_client::session::messages::state_bits::{GM, HIDDEN};
    use cs_formats::layout::NodeKind;
    use cs_formats::table::RowInput;

    for (mode, event_hp) in [("target_hp", true), ("attack_result", false)] {
        let source = cs_testdata::hud::source(&format!(r#"
target.hp_from_events = {event_hp}
target.level_colours = [{{ min = 2, max = 2, colour = 0xff123456 }}, {{ min = 2, max = 3, colour = 0xff765432 }}]
combat.damage_lines = '{mode}'
notices.placement = {{ show = 'top', queue = 0 }}
"#), false).unwrap().with(cs_profile::engine::controls::CONTROLS_FILE, "[camera]\nstart_view = 'behind'")
            .with(cs_profile::engine::controls::BINDINGS_FILE, "[[bind]]\naction = 'target_nearest_enemy'\nkeys = ['KeyZ']");
        let source = source.with(
            "strings/en/npc.toml",
            "'npc.fixture.creature' = 'Training Creature'",
        );
        let mut unselectable = target_spawn(22, EntityKind::Npc, 0.0, 0.1, 2, 0);
        if let ServerMessage::EntitySpawn { template, .. } = &mut unselectable {
            *template = 8;
        }
        let mut pick = PickFixture::default();
        let request = ClientMessage::TargetHpRequest { target: 12 };
        let script = WorldScript::new(OWN)
            .on_send(
                ClientMessage::Emote { action: 77 },
                [(
                    0,
                    ServerMessage::Notice {
                        kind: "placement".into(),
                        text: None,
                        args: vec![],
                        literal: Some("READY".into()),
                        from: None,
                    },
                )],
            )
            .at(0, target_spawn(12, EntityKind::Monster, 0.0, 2.0, 2, 0))
            .at(0, target_spawn(20, EntityKind::Npc, 0.0, 0.2, 2, GM))
            .at(0, target_spawn(21, EntityKind::Npc, 0.0, 0.2, 2, HIDDEN))
            .at(0, unselectable)
            .on_send(
                request.clone(),
                [(
                    0,
                    ServerMessage::TargetHp {
                        id: 12,
                        hp: 7,
                        hp_max: 9,
                        change: 0,
                    },
                )],
            )
            .on_send(
                request.clone(),
                [(
                    0,
                    ServerMessage::TargetHp {
                        id: 12,
                        hp: 6,
                        hp_max: 10,
                        change: -1,
                    },
                )],
            )
            .on_send(
                ClientMessage::Emote { action: 1 },
                [(
                    0,
                    ServerMessage::EntityState {
                        id: 12,
                        hp_pct: 30,
                        state: 0,
                    },
                )],
            )
            .on_send(
                ClientMessage::Emote { action: 2 },
                [(
                    0,
                    ServerMessage::AttackResult {
                        attacker: OWN,
                        target: 12,
                        result: AttackOutcome::Hit,
                        damage: 9,
                        target_hp_pct: 5,
                        kind: None,
                    },
                )],
            )
            .on_send(
                ClientMessage::Emote { action: 3 },
                [(
                    0,
                    ServerMessage::TargetHp {
                        id: 12,
                        hp: 7,
                        hp_max: 10,
                        change: 5,
                    },
                )],
            )
            .on_send(
                ClientMessage::Emote { action: 4 },
                [(
                    0,
                    ServerMessage::EntityState {
                        id: 12,
                        hp_pct: 70,
                        state: HIDDEN,
                    },
                )],
            )
            .on_send(
                ClientMessage::Emote { action: 5 },
                [(
                    0,
                    ServerMessage::EntityDespawn {
                        id: 12,
                        reason: cs_client::session::messages::DespawnReason::Left,
                    },
                )],
            );
        let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
            npc_templates(content);
            content.tables.insert("looks".into(), fixture_entity_table(
                "[[column]]\nname = 'id'\ntype = 'u32'\nkey = true\n[[column]]\nname = 'selectable'\ntype = 'bool'",
                vec![RowInput::new(()).with("id", 90u32).with("selectable", false)],
            ));
        });
        front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
        assert!(!target_bar(&front).visible());
        for id in [20, 21, 22] {
            pick.bodies.clear();
            pick.body(id, true, true);
            click_target(
                &mut front,
                &mut clock,
                &mut pick,
                MouseButton::Left,
                680.0 + f64::from(id) * 8.0 % 110.0,
            );
            assert!(target_messages(&log).is_empty(), "refused selection {id}");
            assert!(!target_bar(&front).visible());
        }
        press_target(&mut front, &mut clock, &mut pick, KeyCode::KeyZ);
        assert_eq!(front.world_target(), Some(Selection::Entity(12)));
        assert_eq!(
            target_control(&front, "text_target").text.as_deref(),
            Some("Training Creature")
        );
        assert_eq!(target_control(&front, "text_level").text.as_deref(), Some("9"));
        assert!(
            matches!(&target_control(&front, "text_target").kind, NodeKind::Text(spec)
                if spec.colour == 0xff123456 && spec.font.role == "name_plate" && !spec.font.bold && spec.shadow
            )
        );
        for control in ["Progress_HP_slow", "Progress_HP_drop", "Progress_HP_lasting"] {
            assert!(target_control(&front, control).hidden);
        }
        assert_eq!(target_value(&front), 77.0);
        assert_eq!(target_bar(&front).rect(), [340, 0, 460, 40]);
        front.send_world(ClientMessage::Emote { action: 77 }).unwrap();
        target_step(&mut front, &mut clock, &mut pick);
        assert!(
            front
                .ui
                .windows
                .window(front.ui.windows.named_window("top_notice").unwrap())
                .unwrap()
                .visible()
        );
        assert_eq!(target_bar(&front).rect(), [340, 22, 460, 62]);

        let polls = || {
            log.messages()
                .into_iter()
                .filter(|entry| entry.message == request)
                .collect::<Vec<_>>()
        };
        assert_eq!(polls().len(), 1);
        while polls().len() < 2 {
            target_step(&mut front, &mut clock, &mut pick);
            assert!(front.front_time().now < 10.0, "the periodic poll never arrived");
        }
        assert_eq!(target_value(&front), 77.0);
        target_step(&mut front, &mut clock, &mut pick);
        assert!((target_value(&front) - 74.5).abs() < 0.01);
        let first_periodic = polls().last().unwrap().tick;
        assert_eq!(first_periodic - polls()[0].tick, 60);
        while polls().len() < 3 {
            target_step(&mut front, &mut clock, &mut pick);
            assert!(
                front.front_time().now < 12.0,
                "the next periodic poll never arrived"
            );
        }
        assert_eq!(polls().last().unwrap().tick - first_periodic, 60);
        assert_eq!(target_value(&front), 60.0);
        assert_eq!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == "Training Creature 1"),
            mode == "target_hp"
        );

        for (action, expected) in [(1, 57.5), (2, 55.0)] {
            front.send_world(ClientMessage::Emote { action }).unwrap();
            target_step(&mut front, &mut clock, &mut pick);
            let expected = if event_hp { expected } else { 60.0 };
            assert!((target_value(&front) - expected).abs() < 0.01);
        }
        front.send_world(ClientMessage::Emote { action: 3 }).unwrap();
        target_step(&mut front, &mut clock, &mut pick);
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == "Training Creature 5" && line.colour == 0xff6565ff)
        );
        front.send_world(ClientMessage::Emote { action: 4 }).unwrap();
        target_step(&mut front, &mut clock, &mut pick);
        assert!(!target_bar(&front).visible());
        assert_eq!(front.world_target(), None);
        front.send_world(ClientMessage::Emote { action: 5 }).unwrap();
        target_step(&mut front, &mut clock, &mut pick);
        assert_eq!(front.world_target(), None);
        assert!(matches!(
            target_messages(&log).last(),
            Some(ClientMessage::TargetHpRequest { target: 12 })
        ));
    }
}

/// The monsters of the HUD-057 (Q-2455) sessions, with their literal names: A nearest the player, B and C further.
const Q_2455_MONSTERS: [(u32, &str, f32, f32); 3] = [
    (12, "Alpha", 0.0, 2.0),
    (13, "Bravo", 1.0, 3.0),
    (14, "Charlie", -1.0, 3.5),
];

/// HUD-057 (Q-2455): the player beside monsters A, B and C under `hud.combat.damage_lines = target_hp`, with
/// `hud.target.damaged` = "{name} takes {amount} damage", `hud.target.healed` = "{name} gains {amount}", one hp request
/// at selection (`hud.target.hp_poll = 0`), answered with A at 8/10, and KeyZ selecting the nearest enemy, A.
/// `Emote { action }` makes the server send the `TargetHp` messages of `replies`' row for that action.
fn q_2455_session(replies: Vec<(u16, Vec<ServerMessage>)>) -> (FrontRuntime, FrameLoop, Recording) {
    let source = cs_testdata::hud::source_with_strings(
        "combat.damage_lines = 'target_hp'\ntarget.hp_poll = 0.0",
        false,
        "\"hud.target.damaged\" = \"{name} takes {amount} damage\"\n\"hud.target.healed\" = \"{name} gains {amount}\"",
    )
    .unwrap()
    .with(
        cs_profile::engine::controls::CONTROLS_FILE,
        "[camera]\nstart_view = 'behind'",
    )
    .with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "[[bind]]\naction = 'target_nearest_enemy'\nkeys = ['KeyZ']",
    );
    let mut script = WorldScript::new(OWN).on_send(
        ClientMessage::TargetHpRequest { target: 12 },
        [(
            0,
            ServerMessage::TargetHp {
                id: 12,
                hp: 8,
                hp_max: 10,
                change: 0,
            },
        )],
    );
    for (id, literal, x, z) in Q_2455_MONSTERS {
        let mut spawn = target_spawn(id, EntityKind::Monster, x, z, 2, 0);
        if let ServerMessage::EntitySpawn { name, .. } = &mut spawn {
            *name = literal.into();
        }
        script = script.at(0, spawn);
    }
    for (action, messages) in replies {
        script = script.on_send(
            ClientMessage::Emote { action },
            messages.into_iter().map(|message| (0, message)),
        );
    }
    movement_session_from(script, &source, npc_templates)
}

/// A `TargetHp` about `id`: its hp out of 10 after a change of `change`.
fn q_2455_hp(id: u32, hp: u32, change: i32) -> ServerMessage {
    ServerMessage::TargetHp {
        id,
        hp,
        hp_max: 10,
        change,
    }
}

/// The HUD's hp lines (HUD-057), with their colours.
fn q_2455_lines(front: &FrontRuntime) -> Vec<(String, u32)> {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .filter(|line| line.text.contains(" takes ") || line.text.contains(" gains "))
        .map(|line| (line.text.clone(), line.colour))
        .collect()
}

/// HUD-057 (Q-2455): an area skill's click has left nothing selected, and its hits on three monsters come as three
/// `TargetHp` messages with `change` < 0: each prints its `hud.target.damaged` line with its name and amount, in
/// `hud.target.damaged_colour`; a heal of one prints `hud.target.healed` in its colour. A `TargetHp` about the own
/// entity prints neither. No hp request is sent and the target bar stays hidden, its value untouched.
#[test]
fn t_hud_057_q_2455_area_hits_on_unselected_targets_print_their_lines() {
    let (mut front, mut clock, log) = q_2455_session(vec![
        (
            1,
            vec![q_2455_hp(12, 7, -3), q_2455_hp(13, 6, -4), q_2455_hp(14, 5, -5)],
        ),
        (2, vec![q_2455_hp(14, 9, 4)]),
        (3, vec![q_2455_hp(OWN, 7, -3), q_2455_hp(OWN, 9, 2)]),
    ]);
    let mut pick = PickFixture::default();
    target_step(&mut front, &mut clock, &mut pick);
    assert_eq!(front.world_target(), None);
    let bar = target_value(&front);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    target_step(&mut front, &mut clock, &mut pick);
    let damaged = 0xffffffff;
    assert_eq!(
        q_2455_lines(&front),
        [
            ("Alpha takes 3 damage".to_owned(), damaged),
            ("Bravo takes 4 damage".to_owned(), damaged),
            ("Charlie takes 5 damage".to_owned(), damaged),
        ]
    );
    front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
    target_step(&mut front, &mut clock, &mut pick);
    assert_eq!(
        q_2455_lines(&front).last(),
        Some(&("Charlie gains 4".to_owned(), 0xff6565ff))
    );
    assert_eq!(q_2455_lines(&front).len(), 4);
    // The own entity's hp (a drain, a self-heal) prints no HUD-057 line: HUD-022 prints the character's own.
    front.send_world(ClientMessage::Emote { action: 3 }).unwrap();
    target_step(&mut front, &mut clock, &mut pick);
    assert_eq!(q_2455_lines(&front).len(), 4, "{:?}", q_2455_lines(&front));
    assert_eq!(front.world_target(), None);
    assert!(!target_bar(&front).visible());
    assert_eq!(target_value(&front), bar);
    assert!(target_messages(&log).is_empty(), "{:?}", target_messages(&log));
}

/// HUD-057 (Q-2455): with A selected and its bar at 80 %, a burn on B goes on ticking: each tick's `TargetHp` about B
/// prints B's damage line, while A stays the selection, its name and bar untouched by B's hp.
#[test]
fn t_hud_057_q_2455_a_burn_on_another_entity_prints_and_leaves_the_target_bar() {
    let (mut front, mut clock, _log) = q_2455_session(vec![
        (1, vec![q_2455_hp(13, 4, -3)]),
        (2, vec![q_2455_hp(13, 2, -2)]),
    ]);
    let mut pick = PickFixture::default();
    press_target(&mut front, &mut clock, &mut pick, KeyCode::KeyZ);
    target_step(&mut front, &mut clock, &mut pick);
    assert_eq!(front.world_target(), Some(Selection::Entity(12)));
    assert!(target_bar(&front).visible());
    assert_eq!(target_value(&front), 80.0);
    for action in [1, 2] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        for _ in 0..4 {
            target_step(&mut front, &mut clock, &mut pick);
            assert!(
                (target_value(&front) - 80.0).abs() < 0.01,
                "B's hp moved A's bar: {}",
                target_value(&front)
            );
        }
    }
    let damaged = 0xffffffff;
    assert_eq!(
        q_2455_lines(&front),
        [
            ("Bravo takes 3 damage".to_owned(), damaged),
            ("Bravo takes 2 damage".to_owned(), damaged),
        ]
    );
    assert_eq!(front.world_target(), Some(Selection::Entity(12)));
    assert_eq!(
        target_control(&front, "text_target").text.as_deref(),
        Some("Alpha")
    );
}

/// HUD-057, HUD-056 (Q-2455): a `TargetHp` about the selected target still moves its bar (smoothly, after the first
/// reply) and prints its line once.
#[test]
fn t_hud_057_q_2455_the_selected_target_s_hp_moves_its_bar_and_prints_once() {
    let (mut front, mut clock, _log) = q_2455_session(vec![(1, vec![q_2455_hp(12, 5, -3)])]);
    let mut pick = PickFixture::default();
    press_target(&mut front, &mut clock, &mut pick, KeyCode::KeyZ);
    target_step(&mut front, &mut clock, &mut pick);
    assert_eq!(front.world_target(), Some(Selection::Entity(12)));
    assert_eq!(target_value(&front), 80.0);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    target_step(&mut front, &mut clock, &mut pick);
    assert!(target_value(&front) < 80.0, "{}", target_value(&front));
    for _ in 0..40 {
        target_step(&mut front, &mut clock, &mut pick);
    }
    assert!(
        (target_value(&front) - 50.0).abs() < 0.01,
        "{}",
        target_value(&front)
    );
    assert_eq!(
        q_2455_lines(&front),
        [("Alpha takes 3 damage".to_owned(), 0xffffffff)]
    );
}

#[test]
fn t_hud_05_selection_requests_and_periodic_clock() {
    for interval in [0.0, 2.0] {
        let source = cs_testdata::hud::source(&format!("target.hp_poll = {interval:.1}"), false)
            .unwrap()
            .with(
                cs_profile::engine::controls::CONTROLS_FILE,
                "[camera]\nstart_view = 'behind'",
            );
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(11, EntityKind::Player, 0.0, 1.0, 1, 0))
            .at(0, target_spawn(12, EntityKind::Player, 0.0, 2.0, 1, 0));
        let (mut front, mut clock, log) = movement_session_from(script, &source, |_| {});
        let mut picks = PickFixture::default();
        let requests = || {
            log.messages()
                .into_iter()
                .filter_map(|entry| match entry.message {
                    ClientMessage::TargetHpRequest { target } => Some((entry.tick, target)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for _ in 0..45 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        assert!(requests().is_empty());
        picks.body(11, true, false);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
        let first = requests()[0].0;
        assert_eq!(requests(), [(first, 11)]);
        for _ in 0..30 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        picks.bodies.clear();
        picks.body(12, true, false);
        click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 730.0);
        let second = requests()[1].0;
        assert!((first + 1..first + 60).contains(&second));
        assert_eq!(requests(), [(first, 11), (second, 12)]);
        for _ in 0..30 {
            target_step(&mut front, &mut clock, &mut picks);
        }
        if interval > 0.0 {
            assert_eq!(requests(), [(first, 11), (second, 12), (first + 60, 12)]);
        } else {
            assert_eq!(requests(), [(first, 11), (second, 12)]);
        }
    }
}

#[test]
fn t_ent_04_07_08_09_10_scripted_unloaded_entity_presentation() {
    use cs_client::session::messages::{AttackOutcome, DespawnReason, state_bits};
    use cs_world::entities::Life;

    let mut hostile = entity_spawn(OTHER, EntityKind::Monster, [2.0, 1.0, 0.0]);
    if let ServerMessage::EntitySpawn { nation, .. } = &mut hostile {
        *nation = 2;
    }
    let script = WorldScript::new(OWN)
        .at(0, hostile)
        .at(0, entity_spawn(12, EntityKind::Npc, [4.0, 4.0, 0.0]))
        .at(
            45,
            ServerMessage::EntityLooks {
                id: OTHER,
                appearance: vec![7],
                equipment: vec![],
                form: 0,
                wear: None,
            },
        )
        .at(
            49,
            ServerMessage::EntityState {
                id: OTHER,
                hp_pct: 100,
                state: state_bits::HIDDEN,
            },
        )
        .at(
            65,
            ServerMessage::AttackResult {
                attacker: OWN,
                target: OTHER,
                result: AttackOutcome::Critical,
                damage: 100,
                target_hp_pct: 0,
                kind: None,
            },
        )
        .at(
            65,
            ServerMessage::Death {
                id: OTHER,
                killer: Some(OWN),
            },
        )
        .at(
            66,
            ServerMessage::EntityDespawn {
                id: OTHER,
                reason: DespawnReason::Died,
            },
        );
    let (mut front, mut clock, _) = movement_session_with(
        script,
        "die_max = 0.25\nhidden_fade = 0.5\n[corpse]\nfade = 0.25",
        |_| {},
    );
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).unwrap().looks_revision == 1
    });
    let remote = store(&front).get(OTHER).unwrap();
    assert_eq!(remote.outfit.appearance, [7]);
    assert_close(remote.motion.displayed.position.y, 0.0);
    assert_close(store(&front).get(12).unwrap().motion.displayed.position.y, 4.0);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).unwrap().hidden_enemy()
    });
    let remote = store(&front).get(OTHER).unwrap();
    assert!(remote.contact().is_none() && !remote.can_sound() && remote.pick().is_none());
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).unwrap().life == Life::Dying
    });
    let death = front.front_time().now;
    assert_eq!(store(&front).get(OTHER).unwrap().hp_pct, 0);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front)
            .get(OTHER)
            .is_some_and(|entity| entity.life == Life::Corpse)
    });
    let corpse = front.front_time().now;
    assert!(corpse - death >= 0.25 - 1e-6);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).is_none()
    });
    assert!(front.front_time().now - corpse >= 0.25 - 1e-6);
}

/// All 36 item message names are exercised, including both directions for NpcWindowClose (MSG-020–024).
#[test]
fn item_timeline_round_trips_through_the_world_port() {
    use cs_client::session::messages::{InventoryReason, ItemCode, Pos};

    let pos = "{area=1,index=3}";
    let instance =
        r#"{serial="18446744073709551615",item=902,count=2,durability=30,state=0,props=[{id=2,value=-1}]}"#;
    let slots = format!("[{{pos={pos},inst={instance}}}]");
    let detail = "{text='items.code.failed',args=['an argument']}";
    let server = [
        format!("type='inventory',money='18446744073709551615',weight=30,capacity=100,areas=[{{area=1,size=8}}],slots={slots}"),
        format!("type='inventory_update',reason='seal',changes=[{{pos={pos}}}],money=0,weight={{weight=0,capacity=100}},areas=[],notice={detail}"),
        format!("type='item_result',seq=13,code='failed',detail={detail}"),
        "type='loot_available',bundle=50,corpse=49".into(),
        "type='loot_contents',bundle=50,money=7,entries=[{index=0,item=902,count=2}]".into(),
        "type='loot_closed',bundle=50,reason='empty'".into(),
        "type='loot_notice',taker='One',receiver='Two',item=0,count=7".into(),
        "type='npc_menu',npc=14,menu=7".into(),
        "type='shop_open',npc=14,shop=1,currency=2,tax_percent=-2,entries=[{item=902,page=0,place=2,price=6,stock=1}],grant={state=4,lifetime=600},pages=2,page_size=8".into(),
        "type='repair_open',npc=14,price_percent=70".into(),
        format!("type='npc_window_close',npc=14,window='repair',code='failed',detail={detail}"),
        format!("type='storage_open',npc=14,area=2,size=16,pages=2,money=25,slots={slots}"),
        "type='trade_asked',from=11,name='Two'".into(),
        format!("type='trade_state',state='none',partner={{id=11,name='Two'}},decided_self=false,decided_partner=true,reason='left',detail={detail}"),
        format!("type='trade_offers',side='partner',items=[{{index=2,inst={instance}}}],money=5"),
        "type='service_open',npc=14,service=3".into(),
        format!("type='service_result',seq=16,service=3,action='preview',code='ok',outcome=1,result={{pos={pos},inst={instance}}}"),
    ];
    let client = [
        format!(
            "type='item_move',seq=1,from={pos},to={{area=2,index=0}},serial='18446744073709551615',count=0"
        ),
        format!("type='item_destroy',seq=2,at={pos},serial=7,count=0"),
        format!("type='item_use',seq=3,at={pos},serial=7,target=4,point=[1.0,2.0,3.0],status=6"),
        format!("type='item_drop',seq=4,at={pos},serial=7,count=1"),
        "type='money_move',seq=5,from='carried',to='trade',amount=4".into(),
        "type='inventory_request'".into(),
        "type='loot_open',bundle=50".into(),
        "type='loot_take',seq=6,bundle=50".into(),
        "type='npc_menu_choice',npc=14,menu=7,choice=0".into(),
        format!("type='shop_buy',seq=7,npc=14,shop=1,item=902,count=1,to={pos},price=6,page=0,place=2"),
        format!("type='shop_sell',seq=8,npc=14,at={pos},serial=7,count=2,price=6"),
        format!("type='repair',seq=9,npc=14,at={pos},serial=7,price=6"),
        "type='npc_window_close',npc=14,window='repair'".into(),
        "type='trade_ask',target=11".into(),
        "type='trade_answer',accept=true".into(),
        format!("type='trade_offer',seq=13,at={pos},serial=7,count=0"),
        "type='trade_decide'".into(),
        "type='trade_cancel'".into(),
        format!(
            "type='service_request',seq=16,npc=14,service=3,action='preview',inputs=[{{role=0,pos={pos},serial=7,count=1}}],text='Test'"
        ),
        "type='spend_stat_point',seq=17,stat=2,points=1".into(),
    ];

    let mut fixture = String::from("entity=10\n");
    for message in &server {
        fixture += &format!("[[timeline]]\ntick=2\nmessage={{{message}}}\n");
    }
    for request in &client {
        fixture += &format!(
            "[[replies]]\nrequest={{{request}}}\nmessages=[{{tick=1,message={{type='item_result',seq=0,code='busy'}}}}]\n"
        );
    }
    let script = WorldScript::parse_items(&fixture).unwrap().at(
        3,
        ServerMessage::EntityState {
            id: OTHER,
            hp_pct: 90,
            state: 0,
        },
    );
    let mut port = stub(script, "");
    port.connect(WORLD, "fixture", 1).unwrap();
    assert_eq!(port.poll(), Some(SessionEvent::Connected(WORLD)));
    select(&mut port);
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(ServerMessage::EnterWorld { .. }))
    ));
    port.advance(2.0 / 30.0);
    for message in &server {
        let table: toml::Table = format!("message={{{message}}}").parse().unwrap();
        let decoded: ServerMessage = table.get("message").unwrap().clone().try_into().unwrap();
        if let ServerMessage::InventoryUpdate {
            reason,
            changes,
            notice,
            ..
        } = &decoded
        {
            assert_eq!(*reason, InventoryReason::Seal);
            assert_eq!(changes.first().unwrap().pos, Pos { area: 1, index: 3 });
            assert!(changes.first().unwrap().inst.is_none());
            assert_eq!(notice.as_ref().unwrap().args, ["an argument"]);
        }
        assert_eq!(port.poll(), world_event(decoded));
    }
    assert_eq!(port.poll(), None);
    let requests: Vec<_> = client
        .iter()
        .map(|request| {
            let table: toml::Table = format!("request={{{request}}}").parse().unwrap();
            let request: ClientMessage = table.get("request").unwrap().clone().try_into().unwrap();
            port.send_world(request.clone()).unwrap();
            RecordedMessage {
                tick: 2,
                message: request,
            }
        })
        .collect();
    assert_eq!(port.world_recording().messages(), requests);
    assert_eq!(port.poll(), None);
    port.advance(3.0 / 30.0);
    assert_eq!(
        port.poll(),
        world_event(ServerMessage::EntityState {
            id: OTHER,
            hp_pct: 90,
            state: 0
        })
    );
    for _ in requests {
        assert_eq!(
            port.poll(),
            world_event(ServerMessage::ItemResult {
                seq: 0,
                code: ItemCode::Busy,
                detail: None
            })
        );
    }
    assert_eq!(port.poll(), None);
}

#[test]
fn item_timeline_rejects_wrong_direction_and_unknown_fields() {
    for messages in [
        "timeline=[{tick=0,message={type='item_move'}}]",
        "timeline=[{tick=0,message={type='loot_closed',bundle=1,reason='empty',extra=0}}]",
        "timeline=[{tick=0,message={type='inventory',money='18446744073709551616',weight=1,capacity=1,areas=[],slots=[]}}]",
        "replies=[{request={type='shop_open'},messages=[]}]",
    ] {
        assert!(WorldScript::parse_items(&format!("entity=10\n{messages}")).is_err());
    }
}

// SRV-003 (Q-1676): the shutdown countdown is a `system` Notice whose `{seconds}` argument fills the string
// `server.shutdown_countdown`; the default `system` kind shows it as a banner (HUD-130), and each repeat replaces
// it. A package without the string shows its ID in brackets (STR-004).
#[cfg(feature = "dev")]
#[test]
fn srv_003_shutdown_countdown_notice_shows_seconds() {
    let countdown = |seconds: u32| ServerMessage::Notice {
        kind: "system".into(),
        text: Some("server.shutdown_countdown".parse().unwrap()),
        args: vec![seconds.to_string()],
        literal: None,
        from: None,
    };
    let banner = |front: &FrontRuntime| front.hud().and_then(|hud| hud.banner_text());
    let shows =
        |expected: &'static str| move |front: &FrontRuntime| banner(front).as_deref() == Some(expected);
    // The 60 s notice three seconds in, the 5 s one two seconds later, while the first banner still stands.
    let script = || WorldScript::new(OWN).at(90, countdown(60)).at(150, countdown(5));
    let mut source = fixture::source(false, false).unwrap();
    source.insert(
        "strings/en/server.toml",
        "'server.shutdown_countdown' = 'The realm closes in {seconds} s.'",
    );
    let (mut front, mut clock, _) = movement_session_from(script(), &source, |_| {});
    run_until(&mut front, &mut clock, shows("The realm closes in 60 s."));
    run_until(&mut front, &mut clock, |front| {
        !shows("The realm closes in 60 s.")(front)
    });
    assert_eq!(banner(&front).as_deref(), Some("The realm closes in 5 s."));

    let source = fixture::source(false, false).unwrap();
    let (mut front, mut clock, _) = movement_session_from(script(), &source, |_| {});
    run_until(&mut front, &mut clock, shows("[server.shutdown_countdown]"));
}

#[path = "world_session/child_dialogs.rs"]
mod child_dialogs;
/// UIS-065 (Q-2487): text controls known to lie on a run-time icon without being drawn again over it, as
/// `window/control`, each with its reason. [`texts_under_icons`] leaves them out.
const UNDER_ICON_ALLOWED: &[(&str, &str)] = &[];

/// UIS-065 (Q-2487): the shown text controls of every visible window that lie on a run-time icon (a quad `icon`
/// picks) and are not drawn again after it, as `window/control`, sorted: such a text hides under the icon. A text
/// counts as drawn again when a glyph inside its rectangle follows the last icon over it in the drawing order. An icon
/// where a window in front of the text's window covers the text belongs to that window: it does not count.
fn texts_under_icons(front: &mut FrontRuntime, icon: impl Fn(&cs_ui::draw::UiQuad) -> bool) -> Vec<String> {
    use cs_formats::layout::NodeKind;
    use cs_ui::draw::{UiDrawList, UiTexture};
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let icons: Vec<_> = draw
        .quads
        .iter()
        .enumerate()
        .filter(|(_, quad)| icon(quad))
        .map(|(index, quad)| (index, quad.rect))
        .collect();
    let glyphs: Vec<_> = draw
        .quads
        .iter()
        .enumerate()
        .filter(|(_, quad)| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
        .map(|(index, quad)| {
            let [l, t, r, b] = quad.rect;
            (index, [(l + r) / 2.0, (t + b) / 2.0])
        })
        .collect();
    let overlaps = |[l, t, r, b]: [f32; 4], [x0, y0, x1, y1]: [f32; 4]| l < x1 && x0 < r && t < y1 && y0 < b;
    let clip =
        |[l, t, r, b]: [f32; 4], [x0, y0, x1, y1]: [f32; 4]| [l.max(x0), t.max(y0), r.min(x1), b.min(y1)];
    let mut found = Vec::new();
    let windows: Vec<_> = front.ui.windows.visible().map(|(_, window)| window).collect();
    for (depth, window) in windows.iter().enumerate() {
        let tree = &window.tree;
        let in_front = |[l, t, r, b]: [f32; 4]| {
            let [x, y] = [(l + r) / 2.0, (t + b) / 2.0];
            windows.iter().take(depth).any(|front| {
                let [fl, ft, fr, fb] = front.rect().map(|n| n as f32);
                (fl..fr).contains(&x) && (ft..fb).contains(&y)
            })
        };
        for (_, node) in tree.visible_nodes() {
            let shown = match (&node.kind, node.text.as_deref()) {
                (NodeKind::Text(_), Some(text)) => !text.is_empty(),
                (NodeKind::Text(spec), None) => spec.text.is_some(),
                _ => false,
            };
            if !shown {
                continue;
            }
            let rect = node.rect.map(|n| n as f32);
            let Some(last) = icons
                .iter()
                .filter(|(_, icon)| overlaps(*icon, rect) && !in_front(clip(*icon, rect)))
                .map(|&(index, _)| index)
                .max()
            else {
                continue;
            };
            let [l, t, r, b] = rect;
            if glyphs
                .iter()
                .any(|&(index, [x, y])| index > last && (l..=r).contains(&x) && (t..=b).contains(&y))
            {
                continue;
            }
            let mut path = vec![node.control_id.clone()];
            let mut parent = node.parent();
            while let Some(up) = parent
                .and_then(|up| tree.node(up))
                .filter(|up| up.parent().is_some())
            {
                path.push(up.control_id.clone());
                parent = up.parent();
            }
            path.reverse();
            let name = format!("{}/{}", window.name(), path.join("/"));
            if !UNDER_ICON_ALLOWED.iter().any(|(allowed, _)| *allowed == name) {
                found.push(name);
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

#[path = "world_session/item_windows.rs"]
mod item_windows;

#[path = "world_session/blocked_steps.rs"]
mod blocked_steps;
#[path = "world_session/casting.rs"]
mod casting;
#[path = "world_session/short_clicks.rs"]
mod short_clicks;
#[path = "world_session/skills.rs"]
mod skills;

#[path = "world_session/skill_window.rs"]
mod skill_window;

#[path = "world_session/m10.rs"]
mod m10;

#[path = "world_session/m11.rs"]
mod m11;
#[path = "world_session/m12.rs"]
mod m12;

#[path = "world_session/m13.rs"]
mod m13;

#[path = "world_session/hostility.rs"]
mod hostility;

#[path = "world_session/session_log.rs"]
mod session_log;

#[path = "world_session/input_playtest.rs"]
mod input_playtest;
#[path = "world_session/m11_clans.rs"]
mod m11_clans;
#[path = "world_session/object_npcs.rs"]
mod object_npcs;

#[cfg(feature = "dev")]
#[path = "world_session/familiar_ui.rs"]
mod familiar_ui;

#[cfg(all(feature = "dev", feature = "gpu"))]
#[path = "world_session/model_dimensions.rs"]
mod model_dimensions;

#[cfg(all(feature = "dev", feature = "gpu"))]
#[path = "world_session/linked_pick.rs"]
mod linked_pick;
#[path = "world_session/target_frames.rs"]
mod target_frames;
#[path = "world_session/target_trail.rs"]
mod target_trail;

#[path = "world_session/headless.rs"]
mod headless;

#[path = "world_session/info_lines.rs"]
mod info_lines;

#[test]
fn t_ent_03_reported_npc_step_uses_message_speed_instead_of_template_speed() {
    use cs_world::movement::Mode;

    let script = WorldScript::new(OWN)
        .at(0, entity_spawn(OTHER, EntityKind::Npc, [1.0, 0.0, 0.0]))
        .at(
            30,
            entity_move(OTHER, 1, [1.0, 0.0, 6.0], 0.0, MoveMode::Walk, Some(4.0)),
        );
    let (mut front, mut clock, _) =
        movement_session_with(script, "catch_up = 1\nmove_action = 'speed'", npc_templates);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).get(OTHER).unwrap().motion.tick == Some(1)
    });
    let npc = store(&front).get(OTHER).unwrap();
    assert_eq!(npc.traits.speeds.walk, 2.0);
    assert_close(npc.motion.displayed.position.z, 0.2);
    assert_eq!(npc.motion.displayed.movement, Mode::Run);
    assert_close(npc.motion.displayed.animation_rate, 2.0);
    let files = cs_testdata::build_files().unwrap();
    let asset = |suffix: &str| {
        files
            .iter()
            .find(|(id, _)| id.ends_with(suffix))
            .unwrap()
            .1
            .as_slice()
    };
    let character = cs_formats::character::descriptor::parse(asset("/hero.cschr")).unwrap();
    let skeleton = cs_formats::character::Skeleton::from_slice(asset("/hero.skel.glb")).unwrap();
    let timeline = cs_formats::character::Timeline::from_slice(asset("/hero.timeline.glb")).unwrap();
    let mut clips = cs_formats::character::clips::parse(asset("/hero.csclips"))
        .unwrap()
        .clips()
        .to_vec();
    let run_index = clips.len();
    let mut run = clips[1].clone();
    run.name = "run".into();
    clips.push(run);
    let clips = std::sync::Arc::new(cs_formats::character::ClipTable::new(clips).unwrap());
    let mut runtime = cs_world::animation::Animation::new(
        &skeleton,
        &timeline,
        &clips,
        0,
        &character.layers,
        cs_world::animation::SpeedLimits::default(),
    )
    .unwrap();
    let now = front.front_time().now;
    let entities = front.world_entities_mut().unwrap();
    entities.attach_model(
        OTHER,
        cs_world::entities::anim::Model {
            asset: "synthetic character".into(),
            clips: clips.clone(),
            look: None,
            weapon: "none".into(),
            upper: false,
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        },
        None,
        false,
        now,
    );
    entities.animate(OTHER, &mut runtime, now, 0.0).unwrap();
    assert_eq!(runtime.main().clip, run_index);
    let frame = runtime.main().frame;
    entities.animate(OTHER, &mut runtime, now + 0.1, 0.1).unwrap();
    assert_close(
        runtime.main().frame - frame,
        0.2 * clips.get(run_index).unwrap().rate,
    );
    for _ in 0..29 {
        step_player(&mut front, &mut clock);
    }
    assert_close(store(&front).get(OTHER).unwrap().motion.displayed.position.z, 6.0);
}

#[test]
fn t_ent_08_doomed_own_player_can_only_report_stop() {
    use cs_world::entities::{Life, anim::Model};
    use std::sync::Arc;

    let script = WorldScript::new(OWN)
        .at(0, entity_spawn(OTHER, EntityKind::Monster, [4.0, 0.0, 0.0]))
        .at(
            30,
            ServerMessage::AttackResult {
                attacker: OTHER,
                target: OWN,
                result: AttackOutcome::Hit,
                damage: 20,
                target_hp_pct: 0,
                kind: None,
            },
        )
        .at(
            30,
            ServerMessage::Death {
                id: OWN,
                killer: Some(OTHER),
            },
        );
    let (mut front, mut clock, log) = movement_session_with(script, "death_wait = 3.0", npc_templates);
    let files = cs_testdata::build_files().unwrap();
    let (_, clips) = files
        .iter()
        .find(|(id, _)| id.ends_with("/hero.csclips"))
        .unwrap();
    front.world_entities_mut().unwrap().attach_model(
        OTHER,
        Model {
            asset: Arc::from("synthetic character"),
            clips: Arc::new(cs_formats::character::clips::parse(clips).unwrap()),
            look: None,
            weapon: Arc::from("none"),
            upper: false,
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        },
        None,
        false,
        0.0,
    );
    key(&mut front, KeyCode::KeyW, true);
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        store(front).own_entity().unwrap().life == Life::Doomed
    });
    let before = front.world_player().unwrap().position;
    let heading = front.world_player().unwrap().heading;
    let sent = log.messages().len();
    key(&mut front, KeyCode::KeyA, true);
    front
        .send_world(ClientMessage::AttackStart { target: OTHER })
        .unwrap();
    for _ in 0..4 {
        step_player(&mut front, &mut clock);
    }
    assert_eq!(store(&front).own_entity().unwrap().life, Life::Doomed);
    assert_eq!(front.world_player().unwrap().position, before);
    assert_eq!(front.world_player().unwrap().heading, heading);
    assert!(log.messages()[sent..].iter().all(|entry| !matches!(
        entry.message,
        ClientMessage::MoveInput {
            mode: MoveMode::Walk | MoveMode::Run | MoveMode::Back,
            ..
        } | ClientMessage::AttackStart { .. }
    )));
}
