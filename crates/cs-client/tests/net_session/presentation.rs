use cs_client::{
    front::{Screen, ScreenAction, session::SessionEvent},
    session::messages::{ClientMessage, DespawnReason, EntityId, ServerMessage},
};
use cs_engine::{
    loading::{LoadState, LoadingPhase},
    sets::LoadClass,
};
use cs_platform::input::{
    ButtonState::{Pressed, Released},
    KeyCode::{KeyA, KeyC, KeyT, KeyW},
};
use cs_profile::engine::hud::HudSettings;
use cs_server::server::Server;
use cs_storage::GmLevel;
use cs_world::{
    entities::Life,
    movement::{Mode, Vec3, angle_delta},
};
use tokio::time::timeout;

use super::{
    fixture::{FIRST_ZONE, WAIT, seed, seed_with_gm, server},
    harness::{LiveSession, Presentation, client_source, step_until},
};

const WARP_ZONE: u16 = 2;

async fn zone_clients<'a>(server: &Server, presentation: &'a Presentation) -> [LiveSession<'a>; 2] {
    seed(server, "Walker", "Walker", [10.5, 0.0, 8.5], 1).await;
    seed_with_gm(
        server,
        "Helper",
        "Helper",
        [25.0, 0.0, 25.0],
        [1, 0],
        GmLevel::GameMaster,
    )
    .await;
    let source = client_source("", "");
    [
        LiveSession::enter(server, &source, presentation, "Walker").await,
        LiveSession::enter(server, &source, presentation, "Helper").await,
    ]
}

async fn zone_entered(client: &mut LiveSession<'_>, zone: u16) {
    step_until(&mut [client], "ZoneReady and destination world", |[client]| {
        client.zone_ready.borrow().last() == Some(&zone)
            && client.front.screen() == Screen::World
            && client.front.world_player().unwrap().zone == zone
            && !client.front.world_entities().unwrap().loading()
    })
    .await;
}

async fn gm_command(client: &mut LiveSession<'_>, line: &str) -> String {
    let before = client.received.len();
    client
        .front
        .send_world(ClientMessage::GmCommand { line: line.into() })
        .unwrap();
    step_until(&mut [client], "GM result", |[client]| {
        client
            .received
            .iter()
            .skip(before)
            .any(|event| matches!(event, ServerMessage::GmResult { .. }))
    })
    .await;
    client
        .received
        .iter()
        .skip(before)
        .find_map(|event| match event {
            ServerMessage::GmResult { ok, text } => {
                assert!(*ok, "{line}: {text}");
                Some(text.clone())
            }
            _ => None,
        })
        .unwrap()
}

async fn walk_into_warp(client: &mut LiveSession<'_>) {
    client.letter(KeyW, Pressed);
    step_until(&mut [client], "warp starts loading", |[client]| {
        client.front.screen() == Screen::Loading && client.front.world_player().unwrap().zone == WARP_ZONE
    })
    .await;
    client.letter(KeyW, Released);
}

async fn peer_moves<'a>(viewer: &mut LiveSession<'a>, peer: &mut LiveSession<'a>, id: EntityId) {
    step_until(
        &mut [viewer, peer],
        "destination peer presented",
        |[viewer, _]| viewer.clip(id) == Some("idle"),
    )
    .await;
    let initial = viewer.entity(id).motion.displayed.position;
    let frames = viewer.presented_frames;
    let updates = viewer.front.front_time().number;
    let zone = peer.front.world_player().unwrap().zone;
    let settings = HudSettings::from_profile(&peer.front.content.profile);
    let displayed_z = initial.z * f32::from(settings.coords_z_sign);
    gm_command(peer, &format!("goto {zone} {} {displayed_z}", initial.x + 3.0)).await;
    step_until(
        &mut [viewer, peer],
        "new world continues updating and drawing",
        |[viewer, _]| {
            viewer.front.front_time().number > updates
                && viewer.presented_frames > frames
                && viewer.entity(id).motion.displayed.position.distance(initial) > 0.15
        },
    )
    .await;
}

// T-SES-04 / ENG-031: a warp on a visible display with no window manager,
// then a GM summon with the window system reporting the target as minimised.
#[tokio::test]
async fn t_ses_04_live_warp_and_minimised_summon() {
    let (_dir, server) = timeout(WAIT, server()).await.unwrap();
    let presentation = Presentation::new();
    let [mut walker, mut helper] = zone_clients(&server, &presentation).await;
    let helper_id = helper.own();
    let frames = walker.presented_frames;
    walk_into_warp(&mut walker).await;
    zone_entered(&mut walker, WARP_ZONE).await;
    assert!(walker.presented_frames > frames);
    assert!(walker.front.world_entities().unwrap().get(helper_id).is_none());

    // The helper enters the destination separately. Observe movement through the new store.
    gm_command(&mut helper, "zone 2").await;
    zone_entered(&mut helper, WARP_ZONE).await;
    peer_moves(&mut walker, &mut helper, helper_id).await;
    gm_command(&mut helper, "zone 1").await;
    zone_entered(&mut helper, FIRST_ZONE).await;

    walker.window_minimised = Some(true);
    let frames = walker.presented_frames;
    gm_command(&mut helper, "summon Walker").await;
    step_until(
        &mut [&mut walker],
        "minimised destination starts loading",
        |[walker]| walker.front.screen() == Screen::Loading,
    )
    .await;
    assert!(
        walker
            .front
            .loading
            .request(1, LoadClass::Blocking(LoadingPhase::Zone), 1)
    );
    let completion = walker.front.completion_sender();
    step_until(&mut [&mut walker], "zone phase waits for assets", |[walker]| {
        walker.front.loading_phase() == Some(LoadingPhase::Zone)
    })
    .await;
    assert_eq!(&*walker.zone_ready.borrow(), &[FIRST_ZONE, WARP_ZONE]);
    completion.send((1, LoadState::Ready)).unwrap();
    zone_entered(&mut walker, FIRST_ZONE).await;
    assert_eq!(&*walker.zone_ready.borrow(), &[FIRST_ZONE, WARP_ZONE, FIRST_ZONE]);
    assert_eq!(walker.presented_frames, frames);
    walker.window_minimised = None;
    peer_moves(&mut walker, &mut helper, helper_id).await;
    drop((walker, helper));
    timeout(WAIT, server.shutdown()).await.unwrap().unwrap();
}

// T-SES-04: ZoneEntered and the next ZoneChange can reach the front end in the same frame.
#[tokio::test]
async fn t_ses_04_live_summon_before_loading_screen_closes() {
    let (_dir, server) = timeout(WAIT, server()).await.unwrap();
    let presentation = Presentation::new();
    let [mut walker, mut helper] = zone_clients(&server, &presentation).await;
    walk_into_warp(&mut walker).await;
    walker.hold_zone_entered.set(true);
    step_until(&mut [&mut walker], "warp ZoneEntered is buffered", |[walker]| {
        matches!(
            walker.held.borrow().front(),
            Some(SessionEvent::WorldMessage(ServerMessage::ZoneEntered {
                zone: WARP_ZONE
            }))
        )
    })
    .await;
    gm_command(&mut helper, "summon Walker").await;
    step_until(&mut [&mut walker], "summon ZoneChange is buffered", |[walker]| {
        walker.held.borrow().iter().any(|event| {
            matches!(
                event,
                SessionEvent::WorldMessage(ServerMessage::ZoneChange { zone: FIRST_ZONE, .. })
            )
        })
    })
    .await;
    assert_eq!(walker.front.screen(), Screen::Loading);
    walker.hold_zone_entered.set(false);
    walker.step();
    assert!(
        walker
            .received
            .iter()
            .any(|message| matches!(message, ServerMessage::ZoneChange { zone: FIRST_ZONE, .. }))
    );
    zone_entered(&mut walker, FIRST_ZONE).await;
    assert_eq!(&*walker.zone_ready.borrow(), &[FIRST_ZONE, WARP_ZONE, FIRST_ZONE]);
    drop((walker, helper));
    timeout(WAIT, server.shutdown()).await.unwrap().unwrap();
}

// T-ENG-04 / Q-962: the native X11 window presents on a display without a window manager.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Xvfb and a Vulkan adapter"]
fn t_eng_04_xvfb_without_window_manager_presents_frames() {
    let temp = tempfile::tempdir().unwrap();
    let output = std::process::Command::new("xvfb-run")
        .args([
            "-a",
            "-s",
            "-screen 0 1280x720x24 -extension GLX",
            env!("CARGO_BIN_EXE_cs-client"),
            "--smoke-test",
            "12",
        ])
        .env("XDG_CONFIG_HOME", temp.path().join("config"))
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .env("XDG_DATA_HOME", temp.path().join("data"))
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .env("XDG_RUNTIME_DIR", temp.path())
        .env("WGPU_BACKEND", "vulkan")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("smoke test passed: 12 frames rendered"),
        "{}\n{}",
        stdout,
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn leave<'a>(leaving: &mut LiveSession<'a>, observer: &mut LiveSession<'a>) {
    let peer = leaving.own();
    let before = observer.received.len();
    leaving.action(ScreenAction::ExitMenuOpen);
    leaving.step();
    leaving.action(ScreenAction::ExitMenuReturnToCharacterSelect);
    step_until(
        &mut [leaving, observer],
        "departing peer no longer presented",
        |[leaving, observer]| {
            leaving.front.screen() == Screen::CharacterSelect
                && leaving.front.state().slots.iter().any(Option::is_some)
                && observer.front.world_entities().unwrap().get(peer).is_none()
                && observer.clip(peer).is_none()
        },
    )
    .await;
    assert!(observer.received.iter().skip(before).any(|message| matches!(
        message, ServerMessage::EntityDespawn { id, reason: DespawnReason::Left } if *id == peer
    )));
    assert_eq!(observer.front.screen(), Screen::World);
}

// T-ENT-16 / ENT-150 (M5 sequence) in both directions through the real world session.
#[tokio::test]
async fn t_ent_16_two_live_clients_present_peer_movement_and_posture() {
    let (_dir, server) = timeout(WAIT, server()).await.unwrap();
    let first_start = [25.0, 0.0, 25.0];
    let second_start = [28.0, 0.0, 25.0];
    seed(&server, "First", "FirstHero", first_start, 1).await;
    seed(&server, "Second", "SecondHero", second_start, 1).await;
    let source = client_source("", "");
    let presentation = Presentation::new();
    let mut first = LiveSession::enter(&server, &source, &presentation, "First").await;
    let mut second = LiveSession::enter(&server, &source, &presentation, "Second").await;
    let ids = [first.own(), second.own()];
    let starts = [Vec3::from_array(first_start), Vec3::from_array(second_start)];
    let mut clients = [&mut first, &mut second];

    step_until(&mut clients, "mutual spawn and idle clips", |clients| {
        clients.iter().zip(ids.into_iter().rev()).all(|(viewer, peer)| {
            viewer.clip(peer) == Some("idle")
                && viewer.entity(peer).opacity(viewer.front.front_time().now) > 0.99
        })
    })
    .await;
    for ((viewer, peer), (name, start)) in clients
        .iter()
        .zip(ids.into_iter().rev())
        .zip([("SecondHero", starts[1]), ("FirstHero", starts[0])])
    {
        let entity = viewer.entity(peer);
        assert_eq!(entity.name, name);
        assert_eq!(entity.life, Life::Alive);
        assert_eq!(entity.motion.displayed.position, start);
        assert_eq!(entity.motion.displayed.heading, 0.0);
        assert_eq!(entity.motion.displayed.movement, Mode::Stopped);
    }

    for client in &mut clients {
        // The default gait is run. Toggle to walk before starting forward.
        client.letter(KeyT, Pressed);
        client.letter(KeyW, Pressed);
    }
    step_until(&mut clients, "walk delivered to both observers", |clients| {
        clients
            .iter()
            .zip(ids.into_iter().zip(starts).rev())
            .all(|(viewer, (peer, start))| {
                let pose = viewer.entity(peer).motion.displayed;
                pose.movement == Mode::Walk
                    && pose.position.distance(start) > 0.15
                    && viewer.clip(peer) == Some("walk")
            })
    })
    .await;
    let walked = [
        clients[1].entity(ids[0]).motion.displayed.position,
        clients[0].entity(ids[1]).motion.displayed.position,
    ];

    for client in &mut clients {
        client.letter(KeyT, Released);
        client.step();
        client.letter(KeyT, Pressed);
    }
    step_until(&mut clients, "run delivered to both observers", |clients| {
        clients
            .iter()
            .zip(ids.into_iter().zip(walked).rev())
            .all(|(viewer, (peer, start))| {
                let pose = viewer.entity(peer).motion.displayed;
                pose.movement == Mode::Run
                    && pose.position.distance(start) > 0.15
                    && viewer.clip(peer) == Some("run")
            })
    })
    .await;

    for client in &mut clients {
        client.letter(KeyW, Released);
        client.letter(KeyT, Released);
    }
    step_until(&mut clients, "stop after running", |clients| {
        clients.iter().zip(ids.into_iter().rev()).all(|(viewer, peer)| {
            viewer.entity(peer).motion.displayed.movement == Mode::Stopped
                && viewer.clip(peer) == Some("idle")
        })
    })
    .await;
    let stopped = [
        clients[1].entity(ids[0]).motion.displayed.position,
        clients[0].entity(ids[1]).motion.displayed.position,
    ];

    for client in &mut clients {
        client.letter(KeyA, Pressed);
    }
    step_until(
        &mut clients,
        "stationary turn delivered to both observers",
        |clients| {
            clients
                .iter()
                .zip(ids.into_iter().zip(stopped).rev())
                .all(|(viewer, (peer, position))| {
                    let pose = viewer.entity(peer).motion.displayed;
                    angle_delta(0.0, pose.heading).abs() > 0.1
                        && pose.position.distance(position) < 0.05
                        && viewer.clip(peer) == Some("idle")
                })
        },
    )
    .await;
    for client in &mut clients {
        client.letter(KeyA, Released);
        client.letter(KeyC, Pressed);
    }
    step_until(&mut clients, "remote sitting pose", |clients| {
        clients.iter().zip(ids.into_iter().rev()).all(|(viewer, peer)| {
            let entity = viewer.entity(peer);
            entity.sitting()
                && entity.has_sitting_pose()
                && viewer.clip(peer) == Some("sitting")
                && entity.opacity(viewer.front.front_time().now) > 0.99
        })
    })
    .await;
    for client in &mut clients {
        client.letter(KeyC, Released);
        client.step();
        client.letter(KeyC, Pressed);
    }
    step_until(&mut clients, "remote standing pose", |clients| {
        clients.iter().zip(ids.into_iter().rev()).all(|(viewer, peer)| {
            let entity = viewer.entity(peer);
            !entity.sitting()
                && !entity.has_sitting_pose()
                && viewer.clip(peer) == Some("idle")
                && entity.opacity(viewer.front.front_time().now) > 0.99
        })
    })
    .await;
    for client in &mut clients {
        client.letter(KeyC, Released);
        assert!(
            !client
                .received
                .iter()
                .any(|message| matches!(message, ServerMessage::MoveCorrection { .. })),
            "{:?}",
            client.received
        );
    }

    leave(&mut first, &mut second).await;
    first.action(ScreenAction::SelectStart);
    step_until(
        &mut [&mut first, &mut second],
        "re-enter before observing the other departure",
        |[first, second]| {
            first.front.screen() == Screen::World
                && first.clip(ids[1]) == Some("idle")
                && second.clip(first.own()) == Some("idle")
        },
    )
    .await;
    leave(&mut second, &mut first).await;
    drop(first);
    drop(second);
    timeout(WAIT, server.shutdown()).await.unwrap().unwrap();
}
