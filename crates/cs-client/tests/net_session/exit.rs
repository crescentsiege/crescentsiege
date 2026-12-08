use std::{net::SocketAddr, time::Duration};

use cs_client::{
    front::{
        messages::{ClientMessage, Credential, ServerMessage, SessionRole},
        session::{SessionEvent, SessionPort},
    },
    net::NetSessionPort,
    session::messages::{
        ChatChannel, ClientMessage as WorldRequest, DespawnReason, EntityId, EntityKind, MoveMode,
        ServerMessage as WorldMessage,
    },
};
use cs_net::ClientTls;
use cs_server::server::Server;
use tokio::time::{sleep, timeout};

use super::{
    fixture::{FIRST_ZONE, PASSWORD, REALM, WAIT, WORLD, seed, server},
    hello,
};

const LOGIN: SessionRole = SessionRole::Login;
const WORLD_ROLE: SessionRole = SessionRole::World;
const SECOND_ZONE: u16 = 2;
const ARRIVAL: [f32; 3] = [16.0, 0.875, 16.0];

async fn next(port: &mut NetSessionPort) -> SessionEvent {
    timeout(WAIT, async {
        loop {
            if let Some(event) = port.poll() {
                return event;
            }
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("timed out waiting for a session event")
}

async fn front(port: &mut NetSessionPort, role: SessionRole) -> ServerMessage {
    match next(port).await {
        SessionEvent::Message {
            role: actual,
            message,
        } if actual == role => message,
        event => panic!("expected a front-end message for {role:?}, received {event:?}"),
    }
}

async fn connect_with_hello(port: &mut NetSessionPort, role: SessionRole, host: &str, number: u16) {
    port.connect(role, host, number).unwrap();
    assert_eq!(next(port).await, SessionEvent::Connected(role));
    port.send(role, hello(role, REALM, [1, 0])).unwrap();
    assert!(matches!(
        front(port, role).await,
        ServerMessage::HelloOk {
            protocol: [1, 0],
            content_release: 1,
            ..
        }
    ));
}

struct Player {
    port: NetSessionPort,
    entity: EntityId,
    tick: u32,
}

async fn enter(server: &Server, account: &str, character_id: u64, name: &str, start: [f32; 3]) -> Player {
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    let login = server.login_addr().unwrap();
    connect_with_hello(&mut port, LOGIN, &login.ip().to_string(), login.port()).await;
    port.send(
        LOGIN,
        ClientMessage::Login {
            account: Credential(account.into()),
            password: Credential(PASSWORD.into()),
        },
    )
    .unwrap();
    assert!(matches!(
        front(&mut port, LOGIN).await,
        ServerMessage::LoginOk { .. }
    ));
    port.send(LOGIN, ClientMessage::ServerListRequest).unwrap();
    let ServerMessage::ServerList { worlds, .. } = front(&mut port, LOGIN).await else {
        panic!("expected the world list");
    };
    assert!(
        worlds
            .iter()
            .any(|entry| entry.id == WORLD && entry.characters == 1)
    );
    port.send(LOGIN, ClientMessage::SelectServer { world: WORLD })
        .unwrap();
    let ServerMessage::WorldTicket {
        ticket,
        host,
        port: number,
        expires_in,
    } = front(&mut port, LOGIN).await
    else {
        panic!("expected the world ticket");
    };
    assert!(expires_in > 0);
    assert_eq!(
        SocketAddr::new(host.parse().unwrap(), number),
        server.world_addr(WORLD).unwrap()
    );
    port.close(LOGIN);

    connect_with_hello(&mut port, WORLD_ROLE, &host, number).await;
    port.send(WORLD_ROLE, ClientMessage::Ticket { ticket }).unwrap();
    let ServerMessage::CharacterList { slots } = front(&mut port, WORLD_ROLE).await else {
        panic!("expected the character list");
    };
    let mut characters = slots.iter().flatten();
    let character = characters.next().expect("expected one character");
    assert_eq!(
        (character.id, character.name.as_str(), character.zone),
        (character_id, name, FIRST_ZONE)
    );
    assert!(characters.next().is_none());
    port.send(WORLD_ROLE, ClientMessage::SelectCharacter { id: character.id })
        .unwrap();
    let SessionEvent::WorldMessage(WorldMessage::EnterWorld {
        zone,
        tick,
        entity,
        position,
        character,
        ..
    }) = next(&mut port).await
    else {
        panic!("expected EnterWorld for {name}");
    };
    assert_eq!((zone, position, character.id), (FIRST_ZONE, start, character_id));
    port.send(WORLD_ROLE, ClientMessage::ZoneReady { zone }).unwrap();
    Player { port, entity, tick }
}

async fn world_message(
    port: &mut NetSessionPort,
    expected: &str,
    matches: impl Fn(&WorldMessage) -> bool,
) -> WorldMessage {
    timeout(WAIT, async {
        loop {
            match next(port).await {
                SessionEvent::WorldMessage(message) if matches(&message) => return message,
                SessionEvent::WorldMessage(_) => {}
                event => panic!("expected {expected}, received {event:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {expected}"))
}

async fn zone_entered(player: &mut Player, zone: u16) {
    let entered = world_message(&mut player.port, "ZoneEntered", |message| {
        matches!(message, WorldMessage::ZoneEntered { .. })
    })
    .await;
    assert_eq!(entered, WorldMessage::ZoneEntered { zone });
}

async fn expect_spawn(observer: &mut Player, entity: EntityId, name: &str, position: [f32; 3]) {
    let spawn = world_message(
        &mut observer.port,
        "peer EntitySpawn",
        |message| matches!(message, WorldMessage::EntitySpawn { id, .. } if *id == entity),
    )
    .await;
    assert!(
        matches!(
            spawn,
            WorldMessage::EntitySpawn { kind: EntityKind::Player, name: ref actual_name, position: actual_position, .. }
                if actual_name == name && actual_position == position
        ),
        "unexpected spawn: {spawn:?}"
    );
}

fn walk(player: &mut Player, seq: u16, position: [f32; 3]) {
    player
        .port
        .send_world(WorldRequest::MoveInput {
            seq,
            tick: player.tick,
            position,
            heading: 0.0,
            mode: MoveMode::Walk,
            speed: None,
        })
        .unwrap();
}

async fn expect_move(observer: &mut Player, entity: EntityId, position: [f32; 3]) {
    let movement = world_message(
        &mut observer.port,
        "peer EntityMove",
        |message| matches!(message, WorldMessage::EntityMove { id, .. } if *id == entity),
    )
    .await;
    assert!(
        matches!(
            movement,
            WorldMessage::EntityMove { position: actual, mode: MoveMode::Walk, .. } if actual == position
        ),
        "unexpected movement: {movement:?}"
    );
}

fn chat(player: &mut Player, channel: ChatChannel, to: Option<&str>, text: &str) {
    player
        .port
        .send_world(WorldRequest::ChatSend {
            channel,
            to: to.map(str::to_owned),
            text: text.into(),
        })
        .unwrap();
}

async fn expect_chat(
    player: &mut Player,
    channel: ChatChannel,
    entity: EntityId,
    name: &str,
    text: &str,
    to: Option<&str>,
) {
    let line = world_message(&mut player.port, "chat delivery", |message| {
        matches!(message, WorldMessage::ChatReceive { channel: actual, .. } if *actual == channel)
            || matches!(message, WorldMessage::ChatFail { .. })
    })
    .await;
    assert!(
        matches!(
            line,
            WorldMessage::ChatReceive { from_id: Some(id), ref from, text: ref actual, to: ref recipient, .. }
                if id == entity && from == name && actual == text && recipient.as_deref() == to
        ),
        "unexpected chat delivery: {line:?}"
    );
}

async fn ready_after_warp(player: &mut Player) {
    let change = world_message(&mut player.port, "warp ZoneChange", |message| {
        matches!(
            message,
            WorldMessage::ZoneChange { .. } | WorldMessage::MoveCorrection { .. }
        )
    })
    .await;
    assert!(
        matches!(
            change,
            WorldMessage::ZoneChange {
                zone: SECOND_ZONE,
                position: ARRIVAL,
                ..
            }
        ),
        "unexpected warp result: {change:?}"
    );
    player
        .port
        .send(WORLD_ROLE, ClientMessage::ZoneReady { zone: SECOND_ZONE })
        .unwrap();
}

#[tokio::test]
async fn m5_exit_two_clients_move_chat_and_change_zone() {
    let (_dir, server) = timeout(WAIT, server()).await.unwrap();
    // The fixture's zone 1 has a rectangular warp at x 10–12, z 9–11.
    let a_start = [9.5, 0.0, 9.5];
    let b_start = [9.625, 0.0, 10.5];
    let a_id = seed(&server, "First", "FirstHero", a_start, 1).await;
    let b_id = seed(&server, "Second", "SecondHero", b_start, 1).await;
    let mut a = enter(&server, "First", a_id, "FirstHero", a_start).await;
    zone_entered(&mut a, FIRST_ZONE).await;
    let mut b = enter(&server, "Second", b_id, "SecondHero", b_start).await;
    expect_spawn(&mut b, a.entity, "FirstHero", a_start).await;
    zone_entered(&mut b, FIRST_ZONE).await;
    expect_spawn(&mut a, b.entity, "SecondHero", b_start).await;

    for (seq, position) in [(1, [9.75, 0.0, 9.5]), (2, [9.875, 0.0, 9.5])] {
        walk(&mut a, seq, position);
        expect_move(&mut b, a.entity, position).await;
    }
    let b_moved = [9.875, 0.0, 10.5];
    walk(&mut b, 1, b_moved);
    expect_move(&mut a, b.entity, b_moved).await;

    let say = "Meet me at the gate.";
    chat(&mut a, ChatChannel::Say, None, say);
    expect_chat(&mut b, ChatChannel::Say, a.entity, "FirstHero", say, None).await;
    let whisper = "The gate is open.";
    chat(&mut a, ChatChannel::Whisper, Some("SecondHero"), whisper);
    expect_chat(&mut b, ChatChannel::Whisper, a.entity, "FirstHero", whisper, None).await;
    // A whisper echo names its recipient. An incoming whisper has no `to` field.
    let a_entity = a.entity;
    expect_chat(
        &mut a,
        ChatChannel::Whisper,
        a_entity,
        "FirstHero",
        whisper,
        Some("SecondHero"),
    )
    .await;
    assert!(
        timeout(
            Duration::from_millis(250),
            world_message(&mut a.port, "incoming whisper", |message| {
                matches!(
                    message,
                    WorldMessage::ChatReceive {
                        channel: ChatChannel::Whisper,
                        to: None,
                        ..
                    }
                )
            })
        )
        .await
        .is_err(),
        "sender received an incoming whisper"
    );

    walk(&mut a, 3, [10.125, 0.0, 9.5]);
    let despawn = world_message(
        &mut b.port,
        "peer EntityDespawn",
        |message| matches!(message, WorldMessage::EntityDespawn { id, .. } if *id == a.entity),
    )
    .await;
    assert_eq!(
        despawn,
        WorldMessage::EntityDespawn {
            id: a.entity,
            reason: DespawnReason::Zone
        }
    );
    ready_after_warp(&mut a).await;
    zone_entered(&mut a, SECOND_ZONE).await;

    walk(&mut b, 2, [10.125, 0.0, 10.5]);
    ready_after_warp(&mut b).await;
    expect_spawn(&mut b, a.entity, "FirstHero", ARRIVAL).await;
    zone_entered(&mut b, SECOND_ZONE).await;
    expect_spawn(&mut a, b.entity, "SecondHero", ARRIVAL).await;

    a.port.close(WORLD_ROLE);
    b.port.close(WORLD_ROLE);
    timeout(WAIT, server.shutdown()).await.unwrap().unwrap();
}
