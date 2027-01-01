use std::{net::SocketAddr, time::Duration};

use cs_bot::{Bot, BotTls, proto};
use cs_client::{
    front::{
        messages::{
            ClientMessage, CreateResult, Credential, DeleteResult, DisconnectReason, HelloRejectReason,
            LoginFailReason, ServerMessage, SessionRole,
        },
        session::{SessionEvent, SessionPort},
    },
    net::{NetSessionPort, realm_tls},
    session::{
        helper::TownCode,
        m10::ClientMessage as M10Request,
        m11::ClientMessage as M11Request,
        messages::{ClientMessage as WorldRequest, MoveMode, ServerMessage as WorldMessage},
        scenes::{StripItem, StripOp, Text, WkcCode},
        war::{self, ClientMessage as WarRequest},
    },
};
use cs_net::{ClientTls, CloseInfo, Event, Listener, ListenerConfig, SendOutcome, ServerTls};
use cs_server::server::Server;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

use super::{
    fixture::{PASSWORD, REALM, WORLD, server},
    hello,
};

const WAIT: Duration = Duration::from_secs(5);
const LOGIN: SessionRole = SessionRole::Login;
const WORLD_ROLE: SessionRole = SessionRole::World;

async fn next(port: &mut dyn SessionPort) -> SessionEvent {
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

async fn front(port: &mut dyn SessionPort, role: SessionRole) -> ServerMessage {
    loop {
        match next(port).await {
            SessionEvent::Message {
                role: actual,
                message,
            } if actual == role => return message,
            // World traffic interleaves with front-end replies once in a zone (for example CSS-101's BlockList
            // after ZoneEntered).
            SessionEvent::WorldMessage(_) => {}
            event => panic!("expected a front-end message for {role:?}, received {event:?}"),
        }
    }
}

async fn connect(port: &mut dyn SessionPort, role: SessionRole, host: &str, number: u16) {
    port.connect(role, host, number).unwrap();
    assert_eq!(next(port).await, SessionEvent::Connected(role));
}

async fn wire_listener() -> Listener {
    Listener::bind(ListenerConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        ServerTls::dev_plaintext(),
    ))
    .await
    .unwrap()
}

async fn register(server: &Server, names: &[&str]) {
    let address = server.login_addr().unwrap();
    let mut bot = Bot::connect(address, "localhost", BotTls::dev_plaintext())
        .await
        .unwrap();
    timeout(
        WAIT,
        bot.hello(proto::Hello {
            protocol: proto::PROTOCOL_VERSION,
            client_build: env!("CARGO_PKG_VERSION").into(),
            platform: proto::Platform::Other,
            realm: REALM.into(),
            role: proto::Role::Login,
            extensions: Vec::new(),
        }),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    for name in names {
        let answer = timeout(WAIT, bot.create_account(name, PASSWORD))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer.result, proto::CreateAccountReason::Ok);
    }
    bot.close(proto::DisconnectReason::Other);
}

async fn login_hello(port: &mut dyn SessionPort, address: SocketAddr) {
    connect(port, LOGIN, &address.ip().to_string(), address.port()).await;
    port.send(LOGIN, hello(LOGIN, REALM, [1, 0])).unwrap();
    assert!(matches!(
        front(port, LOGIN).await,
        ServerMessage::HelloOk {
            protocol: [1, 0],
            content_release: 1,
            ..
        }
    ));
}

fn credentials(account: &str, password: &str) -> ClientMessage {
    ClientMessage::Login {
        account: Credential(account.into()),
        password: Credential(password.into()),
    }
}

async fn world(port: &mut dyn SessionPort, server: &Server, account: &str) {
    assert!(
        world_slots(port, server, account)
            .await
            .iter()
            .all(Option::is_none)
    );
}

async fn world_slots(
    port: &mut dyn SessionPort,
    server: &Server,
    account: &str,
) -> Vec<Option<cs_client::front::messages::CharacterSummary>> {
    login_hello(port, server.login_addr().unwrap()).await;
    port.send(LOGIN, credentials(account, PASSWORD)).unwrap();
    assert!(matches!(front(port, LOGIN).await, ServerMessage::LoginOk { .. }));
    port.send(LOGIN, ClientMessage::ServerListRequest).unwrap();
    let ServerMessage::ServerList { worlds, .. } = front(port, LOGIN).await else {
        panic!("expected the world list");
    };
    let listed = worlds.iter().find(|entry| entry.id == WORLD).unwrap().characters;
    port.send(LOGIN, ClientMessage::SelectServer { world: WORLD })
        .unwrap();
    let ServerMessage::WorldTicket {
        ticket,
        host,
        port: number,
        expires_in,
    } = front(port, LOGIN).await
    else {
        panic!("expected the world ticket");
    };
    assert!(expires_in > 0);
    assert_eq!(number, server.world_addr(WORLD).unwrap().port());
    port.close(LOGIN);
    connect(port, WORLD_ROLE, &host, number).await;
    port.send(WORLD_ROLE, hello(WORLD_ROLE, REALM, [1, 0])).unwrap();
    assert!(matches!(
        front(port, WORLD_ROLE).await,
        ServerMessage::HelloOk { .. }
    ));
    port.send(WORLD_ROLE, ClientMessage::Ticket { ticket }).unwrap();
    let ServerMessage::CharacterList { slots, .. } = front(port, WORLD_ROLE).await else {
        panic!("expected the character list");
    };
    assert!(!slots.is_empty());
    assert_eq!(usize::from(listed), slots.iter().flatten().count());
    slots
}

fn create(name: &str) -> ClientMessage {
    ClientMessage::CreateCharacter {
        slot: 0,
        name: name.into(),
        nation: 1,
        race: 1,
        class: 1,
        appearance: vec![0, 0],
        stats: vec![],
    }
}

async fn create_character(port: &mut dyn SessionPort, name: &str) -> u64 {
    port.send(WORLD_ROLE, create(name)).unwrap();
    match front(port, WORLD_ROLE).await {
        ServerMessage::CreateCharacterResult {
            result: CreateResult::Ok,
            summary: Some(summary),
        } => {
            assert_eq!(summary.name, name);
            summary.id
        }
        message => panic!("failed to create character: {message:?}"),
    }
}

struct Entry {
    character: u64,
    entity: u32,
    tick: u32,
    zone: u16,
    position: [f32; 3],
}

async fn enter(port: &mut dyn SessionPort, name: &str) -> Entry {
    let id = create_character(port, name).await;
    enter_existing(port, id).await
}

async fn enter_existing(port: &mut dyn SessionPort, id: u64) -> Entry {
    port.send(WORLD_ROLE, ClientMessage::SelectCharacter { id })
        .unwrap();
    match next(port).await {
        SessionEvent::WorldMessage(WorldMessage::EnterWorld {
            zone,
            tick,
            entity,
            position,
            character,
            ..
        }) => {
            assert_eq!(character.id, id);
            port.send(WORLD_ROLE, ClientMessage::ZoneReady { zone }).unwrap();
            Entry {
                character: id,
                entity,
                tick,
                zone,
                position,
            }
        }
        event => panic!("expected EnterWorld, received {event:?}"),
    }
}

async fn zone_entered(port: &mut dyn SessionPort, zone: u16) -> Vec<WorldMessage> {
    let mut messages = Vec::new();
    loop {
        match next(port).await {
            SessionEvent::WorldMessage(WorldMessage::ZoneEntered { zone: actual }) => {
                assert_eq!(actual, zone);
                return messages;
            }
            SessionEvent::WorldMessage(message) => messages.push(message),
            event => panic!("expected world loading data, received {event:?}"),
        }
    }
}

async fn wait_for_world_message(
    port: &mut dyn SessionPort,
    matches: impl Fn(&WorldMessage) -> bool,
) -> WorldMessage {
    timeout(WAIT, async {
        loop {
            match next(port).await {
                SessionEvent::WorldMessage(message) if matches(&message) => return message,
                SessionEvent::WorldMessage(_) => {}
                event => panic!("world session ended while waiting for an update: {event:?}"),
            }
        }
    })
    .await
    .expect("timed out waiting for the matching world update")
}

#[tokio::test]
async fn login_ticket_create_select_and_enter_world() {
    let (_dir, server) = server().await;
    register(&server, &["Player"]).await;
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    world(&mut port, &server, "Player").await;

    let first = create_character(&mut port, "FirstHero").await;
    port.send(WORLD_ROLE, create("AnotherHero")).unwrap();
    assert_eq!(
        front(&mut port, WORLD_ROLE).await,
        ServerMessage::CreateCharacterResult {
            result: CreateResult::SlotUsed,
            summary: None,
        }
    );
    port.send(
        WORLD_ROLE,
        ClientMessage::DeleteCharacter {
            id: first,
            confirm_name: "FirstHero".into(),
        },
    )
    .unwrap();
    assert_eq!(
        front(&mut port, WORLD_ROLE).await,
        ServerMessage::DeleteCharacterResult {
            result: DeleteResult::Ok
        }
    );

    let entry = enter(&mut port, "NewHero").await;
    zone_entered(&mut port, entry.zone).await;
    port.send(WORLD_ROLE, ClientMessage::ReturnToCharacterSelect)
        .unwrap();
    assert!(
        matches!(front(&mut port, WORLD_ROLE).await, ServerMessage::CharacterList { slots, .. }
        if slots.iter().flatten().any(|character| character.name == "NewHero"))
    );
    port.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

async fn two_clients() -> (tempfile::TempDir, Server, NetSessionPort, NetSessionPort, Entry) {
    let (dir, server) = server().await;
    register(&server, &["First", "Second"]).await;
    let mut first = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    let mut second = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    world(&mut first, &server, "First").await;
    let entry = enter(&mut first, "FirstHero").await;
    zone_entered(&mut first, entry.zone).await;
    world(&mut second, &server, "Second").await;
    let other = enter(&mut second, "SecondHero").await;
    assert_eq!(other.zone, entry.zone);
    let messages = zone_entered(&mut second, other.zone).await;
    assert!(messages.iter().any(|message| matches!(message,
        WorldMessage::EntitySpawn { id, name, player: Some(_), social: Some(_), .. }
            if *id == entry.entity && name == "FirstHero")));
    wait_for_world_message(&mut first, |message| {
        matches!(message,
        WorldMessage::EntitySpawn { id, name, .. } if *id == other.entity && name == "SecondHero")
    })
    .await;
    (dir, server, first, second, entry)
}

#[tokio::test]
async fn two_clients_receive_player_spawns() {
    let (_dir, server, mut first, mut second, _) = two_clients().await;
    first.close(WORLD_ROLE);
    second.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn move_input_cancels_the_real_servers_logout_countdown() {
    let (_dir, server) = server().await;
    register(&server, &["Player"]).await;
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    world(&mut port, &server, "Player").await;
    let entry = enter(&mut port, "MovingHero").await;
    zone_entered(&mut port, entry.zone).await;
    assert!(
        server
            .set_character_combat(WORLD, entry.zone, cs_storage::CharId(entry.character), true)
            .await
    );
    port.send(WORLD_ROLE, ClientMessage::Logout).unwrap();
    assert!(
        matches!(front(&mut port, WORLD_ROLE).await, ServerMessage::LogoutCountdown { seconds } if seconds > 0)
    );
    port.send_world(WorldRequest::MoveInput {
        seq: 1,
        tick: entry.tick,
        position: entry.position,
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: None,
    })
    .unwrap();
    assert_eq!(
        front(&mut port, WORLD_ROLE).await,
        ServerMessage::LogoutCountdown { seconds: 0 }
    );
    port.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn move_input_reaches_a_second_client() {
    let (_dir, server, mut first, mut second, entry) = two_clients().await;
    let [x, y, z] = entry.position;
    let destination = [x + 0.1, y, z];
    first
        .send_world(WorldRequest::MoveInput {
            seq: 1,
            tick: entry.tick,
            position: destination,
            heading: 0.0,
            mode: MoveMode::Walk,
            speed: None,
        })
        .unwrap();
    let movement = wait_for_world_message(
        &mut second,
        |message| matches!(message, WorldMessage::EntityMove { id, .. } if *id == entry.entity),
    )
    .await;
    assert!(
        matches!(movement, WorldMessage::EntityMove { position, mode: MoveMode::Walk, .. }
        if position.into_iter().zip(destination).all(|(actual, expected)| (actual - expected).abs() < 0.001))
    );
    first.close(WORLD_ROLE);
    second.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn target_hp_request_reaches_the_server_and_answers() {
    let (_dir, server, mut first, mut second, entry) = two_clients().await;
    second
        .send_world(WorldRequest::Target {
            target: Some(entry.entity),
        })
        .unwrap();
    second
        .send_world(WorldRequest::TargetHpRequest { target: entry.entity })
        .unwrap();
    let answer = wait_for_world_message(
        &mut second,
        |message| matches!(message, WorldMessage::TargetHp { id, .. } if *id == entry.entity),
    )
    .await;
    assert!(
        matches!(answer, WorldMessage::TargetHp { hp, hp_max, .. } if hp_max > 0 && hp <= hp_max),
        "{answer:?}"
    );
    first.close(WORLD_ROLE);
    second.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn unhandled_skill_requests_keep_the_world_session_open() {
    let (_dir, server, mut first, mut second, entry) = two_clients().await;
    for request in [
        WorldRequest::SkillCast {
            seq: 17,
            skill: 41,
            target: Some(entry.entity),
            point: Some(entry.position),
            power: Some(100),
            status: Some(1),
            familiar: Some(false),
        },
        WorldRequest::SkillCancel,
        WorldRequest::ProjectileHit {
            cast: 3,
            target: Some(entry.entity),
            point: entry.position,
            projectile: 1,
        },
        WorldRequest::StatusCancel { instance: 1 },
        WorldRequest::SkillPointSpend {
            page: 15,
            points: 100,
        },
        WorldRequest::SkillReset {
            npc: entry.entity,
            query: true,
            price: 0,
        },
        WorldRequest::ClassChangeQuery { npc: entry.entity },
        WorldRequest::ClassChange {
            npc: entry.entity,
            class: 2,
        },
        WorldRequest::TargetHpRequest { target: entry.entity },
    ] {
        second.send_world(request).unwrap();
    }
    wait_for_world_message(
        &mut second,
        |message| matches!(message, WorldMessage::TargetHp { id, .. } if *id == entry.entity),
    )
    .await;
    first.close(WORLD_ROLE);
    second.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn unhandled_m10_requests_keep_the_world_session_open() {
    let (_dir, server, mut first, mut second, entry) = two_clients().await;
    for request in [
        M10Request::NpcAnswer {
            token: 42,
            choice: 11,
            pick: None,
        },
        M10Request::PartyInvite {
            name: "PartyTarget".into(),
        },
        M10Request::BoardQuery {
            page: u16::MAX,
            kind: cs_client::session::npc::BoardQueryKind::All,
            zone: None,
            level_band: 0,
        },
        M10Request::TownReturn { seq: 18 },
        M10Request::Recommend { target: entry.entity },
    ] {
        second.send_m10(request).unwrap();
    }
    for request in [
        WorldRequest::ObjectUse { event_id: 7 },
        WorldRequest::StatReset {
            npc: entry.entity,
            query: true,
            price: 0,
        },
        WorldRequest::TargetHpRequest { target: entry.entity },
    ] {
        second.send_world(request).unwrap();
    }
    wait_for_world_message(
        &mut second,
        |message| matches!(message, WorldMessage::TargetHp { id, .. } if *id == entry.entity),
    )
    .await;
    first.close(WORLD_ROLE);
    second.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn unhandled_m11_requests_keep_the_world_session_open() {
    let (_dir, server, mut first, mut second, entry) = two_clients().await;
    for request in [
        M11Request::ClanCreate {
            name: "New Clan".into(),
        },
        M11Request::ClanSetDuty {
            name: "Player".into(),
            duty: 254,
        },
        M11Request::ClanWarDeclare {
            kind: cs_client::session::social::ClanWarKind::War,
            target: Some(entry.entity),
            name: None,
        },
        M11Request::FriendAdd {
            name: "Player".into(),
        },
        M11Request::MailSend {
            to: "Player".into(),
            subject: "Subject".into(),
            text: String::new(),
            money: 0,
            item: None,
            postage: u64::MAX,
        },
        M11Request::RoomCreate {
            name: "Room".into(),
            limit: 32,
            password: String::new(),
        },
        M11Request::RoomSay { text: "Hello".into() },
        M11Request::RankingRequest {
            ranking: u8::MAX,
            nation: u8::MAX,
            page: u16::MAX,
        },
    ] {
        second.send_m11(request).unwrap();
    }
    second
        .send_world(WorldRequest::TargetHpRequest { target: entry.entity })
        .unwrap();
    wait_for_world_message(
        &mut second,
        |message| matches!(message, WorldMessage::TargetHp { id, .. } if *id == entry.entity),
    )
    .await;
    first.close(WORLD_ROLE);
    second.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

async fn assert_wire_protocol_error(mut stream: TcpStream) {
    let mut reader = proto::FrameReader::new(proto::Direction::ServerToClient, 4096);
    let mut buffer = [0; 512];
    timeout(WAIT, async {
        loop {
            let count = stream.read(&mut buffer).await.unwrap();
            assert!(count > 0, "closed without a protocol error");
            if let Some(frame) = reader.read(&mut buffer.get(..count).unwrap()).unwrap() {
                assert_eq!(
                    proto::ServerMessage::decode(frame.id, &frame.body, 0).unwrap(),
                    proto::ServerMessage::Disconnect(proto::Disconnect {
                        reason: proto::DisconnectReason::ProtocolError,
                        detail: None,
                    }),
                );
                break;
            }
        }
        assert_eq!(stream.read(&mut buffer).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn t_msg_40_41_m11_wrong_state_and_malformed_requests_close_the_connection() {
    let encoder = proto::FrameWriter::new(proto::Direction::ClientToServer, 4096);
    let (_dir, server) = server().await;
    let mut early = TcpStream::connect(server.world_addr(WORLD).unwrap())
        .await
        .unwrap();
    let request = proto::ClientMessage::ClanCreate(proto::ClanCreate {
        name: "Too Early".into(),
    });
    early
        .write_all(&encoder.write(request.id(), &request.encode(0).unwrap()).unwrap())
        .await
        .unwrap();
    assert_wire_protocol_error(early).await;

    timeout(WAIT, async {
        let character = super::fixture::seed(&server, "Early", "EarlyPlayer", [48.0, 0.0, 48.0], 50).await;
        let mut login = Bot::connect(server.login_addr().unwrap(), "localhost", BotTls::dev_plaintext())
            .await
            .unwrap();
        login
            .hello(Bot::hello_request(
                "fixture",
                proto::Platform::Other,
                REALM,
                proto::Role::Login,
            ))
            .await
            .unwrap()
            .unwrap();
        login.login("Early", PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let mut world = Bot::connect(
            server.world_addr(WORLD).unwrap(),
            "localhost",
            BotTls::dev_plaintext(),
        )
        .await
        .unwrap();
        world
            .hello(Bot::hello_request(
                "fixture",
                proto::Platform::Other,
                REALM,
                proto::Role::World,
            ))
            .await
            .unwrap()
            .unwrap();
        world.ticket(&ticket.ticket).await.unwrap();
        let entry = world.select_character(character).await.unwrap();
        // SES-030 and MSG-003 (Q-1559): an in-world request that arrives in `entering` is dropped and
        // counted, not a protocol error; the session then enters the world.
        let before = server.stale_world_requests();
        world.clan_members_request().unwrap();
        while server.stale_world_requests() == before {
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(server.stale_world_requests() - before, 1);
        world.zone_ready(entry.zone).await.unwrap();
    })
    .await
    .unwrap();
    server.shutdown().await.unwrap();

    let listener = wire_listener().await;
    let invalid_cases = [
        (0x0b08, vec![0, 0, 255]),
        (0x0b42, vec![8, 8, 0, 0]),
        (0x0b42, vec![7, 8, 0, 0]),
        (0x0b43, vec![1, 0, 0, 0, 0, 0]),
        (0x0b43, vec![2, 0, 1, 0, 0, 0, 1, 0, 0, 0]),
        (0x0b50, vec![0, 0, 0]),
        (0x0b50, vec![0, 1, 1, 0, 0, 0, 1, 1, 0, b'x']),
        (0x0c26, vec![0, 0]),
        (0x0c26, vec![2, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
        (
            0x0c27,
            vec![
                1, 0, b'x', 1, 0, b'y', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0,
            ],
        ),
        (0x0c30, vec![1, 0, b'x', 33, 0, 0]),
        (0x0c12, vec![0, 0]),
    ];
    for (id, body) in invalid_cases {
        let mut stream = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (_outbound, mut inbound) = timeout(WAIT, listener.accept()).await.unwrap().unwrap().split();
        stream
            .write_all(&encoder.write(id, &body).unwrap())
            .await
            .unwrap();
        assert_wire_protocol_error(stream).await;
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Closed {
                reason: proto::DisconnectReason::ProtocolError
            })
        ));
    }
}

#[tokio::test]
async fn bad_credentials_and_version_refusal_are_messages() {
    let (_dir, server) = server().await;
    register(&server, &["Player"]).await;
    let address = server.login_addr().unwrap();
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    login_hello(&mut port, address).await;
    port.send(LOGIN, credentials("Player", "wrong password")).unwrap();
    assert!(matches!(
        front(&mut port, LOGIN).await,
        ServerMessage::LoginFail {
            reason: LoginFailReason::BadCredentials,
            ..
        }
    ));
    port.close(LOGIN);

    connect(&mut port, LOGIN, &address.ip().to_string(), address.port()).await;
    port.send(LOGIN, hello(LOGIN, REALM, [2, 0])).unwrap();
    assert!(matches!(
        front(&mut port, LOGIN).await,
        ServerMessage::HelloReject {
            reason: HelloRejectReason::Version,
            min_client_build: Some(_)
        }
    ));
    assert_eq!(
        front(&mut port, LOGIN).await,
        ServerMessage::Disconnect {
            reason: DisconnectReason::Version,
            detail: None
        }
    );
    assert_eq!(next(&mut port).await, SessionEvent::Closed(LOGIN));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn dropped_connection_reports_closed_and_allows_reconnect() {
    let (_dir, server) = server().await;
    let address = server.login_addr().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move {
        let (mut downstream, _) = listener.accept().await.unwrap();
        let mut upstream = TcpStream::connect(address).await.unwrap();
        tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await
    });

    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    login_hello(&mut port, proxy).await;
    relay.abort();
    assert!(relay.await.unwrap_err().is_cancelled());
    assert_eq!(next(&mut port).await, SessionEvent::Closed(LOGIN));
    login_hello(&mut port, address).await;
    server.shutdown().await.unwrap();
    assert_eq!(
        front(&mut port, LOGIN).await,
        ServerMessage::Disconnect {
            reason: DisconnectReason::Shutdown,
            detail: None
        }
    );
    assert_eq!(next(&mut port).await, SessionEvent::Closed(LOGIN));
}

#[tokio::test]
async fn wrong_state_requests_are_counted_and_connection_survives() {
    let (_dir, server) = server().await;
    let address = server.login_addr().unwrap();
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    connect(&mut port, LOGIN, &address.ip().to_string(), address.port()).await;
    port.send(LOGIN, ClientMessage::ServerListRequest).unwrap();
    port.send(LOGIN, hello(LOGIN, REALM, [1, 0])).unwrap();
    assert!(matches!(
        front(&mut port, LOGIN).await,
        ServerMessage::HelloOk { .. }
    ));
    assert_eq!(port.wrong_state_requests(), 1);
    port.send(LOGIN, hello(LOGIN, REALM, [1, 0])).unwrap();
    port.send(LOGIN, credentials("Missing", "wrong password"))
        .unwrap();
    assert!(matches!(
        front(&mut port, LOGIN).await,
        ServerMessage::LoginFail {
            reason: LoginFailReason::BadCredentials,
            ..
        }
    ));
    assert_eq!(port.wrong_state_requests(), 2);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn explicit_close_and_drop_deliver_disconnect_to_server() {
    let listener = wire_listener().await;
    let address = listener.local_addr().unwrap();
    let host = address.ip().to_string();
    let tls = realm_tls(&[], true, &host).unwrap();
    let mut port = NetSessionPort::new(tls).unwrap();
    connect(&mut port, LOGIN, &host, address.port()).await;
    let (_, mut login) = timeout(WAIT, listener.accept()).await.unwrap().unwrap().split();
    connect(&mut port, WORLD_ROLE, &host, address.port()).await;
    let (_, mut world) = timeout(WAIT, listener.accept()).await.unwrap().unwrap().split();

    let expected = proto::Disconnect {
        reason: proto::DisconnectReason::Other,
        detail: None,
    };

    port.close(LOGIN);
    assert!(
        matches!(timeout(WAIT, login.recv_with_close_info()).await.unwrap(), Some(Event::Closed {
        reason: CloseInfo { reason: proto::DisconnectReason::Other, peer_disconnect: Some(message), .. },
    }) if message == expected)
    );
    drop(port);
    assert!(
        matches!(timeout(WAIT, world.recv_with_close_info()).await.unwrap(), Some(Event::Closed {
        reason: CloseInfo { reason: proto::DisconnectReason::Other, peer_disconnect: Some(message), .. },
    }) if message == expected)
    );
}

#[tokio::test]
async fn peer_disconnect_reports_other_and_detail_before_closed() {
    let listener = wire_listener().await;
    let address = listener.local_addr().unwrap();
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    connect(&mut port, LOGIN, &address.ip().to_string(), address.port()).await;
    let (peer, _inbound) = timeout(WAIT, listener.accept()).await.unwrap().unwrap().split();
    let detail = "disconnect.test_detail";
    peer.try_send(proto::ServerMessage::Disconnect(proto::Disconnect {
        reason: proto::DisconnectReason::Other,
        detail: Some(detail.into()),
    }))
    .unwrap();
    assert_eq!(
        front(&mut port, LOGIN).await,
        ServerMessage::Disconnect {
            reason: DisconnectReason::Other,
            detail: Some(cs_formats::strings::StringId(detail.into())),
        }
    );
    assert_eq!(next(&mut port).await, SessionEvent::Closed(LOGIN));
}

#[tokio::test]
async fn t_msg_04_30_43_53_55_62_63_world_loading_delivers_items_skills_m10_war_and_social() {
    use proto::{ClientMessage as Request, ServerMessage as Reply};

    let mut config = ListenerConfig::new("127.0.0.1:0".parse().unwrap(), ServerTls::dev_plaintext());
    config.connection.outbound_capacity = 8;
    let listener = Listener::bind(config).await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();

    let served_hash = *cs_pack_core::BlobHash::digest(b"synthetic wire release").as_bytes();
    let from = cs_client::session::messages::Pos { area: 1, index: 2 };
    let to = cs_client::session::messages::Pos { area: 1, index: 3 };
    let item_move = WorldRequest::ItemMove {
        seq: 17,
        from,
        to,
        serial: u64::MAX,
        count: 0,
    };

    // A scripted wire peer sends the entry inventory and exercises state transitions.
    let peer = async {
        let (outbound, mut inbound) = listener.accept().await.unwrap().split();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::Hello(hello))) if hello.extensions.is_empty()
        ));
        outbound
            .try_send(Reply::HelloOk(proto::HelloOk {
                protocol: proto::PROTOCOL_VERSION,
                realm_name: REALM.into(),
                content_release: 1,
                release_hash: served_hash.to_vec(),
                motd: None,
                extensions: Vec::new(),
                registration: true,
            }))
            .unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::Ticket(_)))
        ));
        outbound
            .try_send(Reply::CharacterList(proto::CharacterList {
                slots: vec![],
                last_winner: 0,
            }))
            .unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::SelectCharacter(_)))
        ));
        outbound
            .try_send(Reply::EnterWorld(proto::EnterWorld {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                self_state: proto::CharState {
                    id: 1,
                    name: "Player".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    level: 1,
                    zone: 1,
                    appearance: vec![],
                    equipment: vec![],
                    hp: 1,
                    hp_max: 1,
                    mp: 0,
                    mp_max: 0,
                    stats: vec![],
                    experience: 0,
                    experience_next: 1,
                    flags: 0,
                    social: None,
                },
                tick: 0,
                tick_rate: 30,
                time_of_day: 0.0,
                entity: 1,
            }))
            .unwrap();
        outbound
            .try_send(Reply::Inventory(proto::Inventory {
                money: u64::MAX,
                weight: 2,
                capacity: 10,
                areas: vec![proto::AreaSize { area: 1, size: 32 }],
                slots: vec![proto::ItemSlot {
                    pos: proto::Pos { area: 1, index: 2 },
                    inst: proto::ItemInst {
                        serial: u64::MAX,
                        item: 70,
                        count: 2,
                        durability: 20,
                        state: 0,
                        expires: None,
                        props: vec![proto::ItemProp { id: 3, value: -1 }],
                    },
                }],
            }))
            .unwrap();
        outbound
            .try_send(Reply::StatusUpdate(proto::StatusUpdate {
                full: true,
                set: vec![proto::StatusEntry {
                    instance: 12,
                    status: 4,
                    skill: Some(17),
                    item: None,
                    beneficial: true,
                    remaining: Some(30.0),
                    total: Some(60.0),
                    cancellable: true,
                    form: None,
                    extended: true,
                }],
                removed: vec![],
            }))
            .unwrap();
        outbound
            .try_send(Reply::QuestList(proto::QuestList {
                part: 0,
                parts: 1,
                records: vec![],
            }))
            .unwrap();
        outbound
            .try_send(Reply::ClanInfo(proto::ClanInfo { duty: 0, clan: None }))
            .unwrap();
        outbound
            .try_send(Reply::ClanRelations(proto::ClanRelations { relations: vec![] }))
            .unwrap();
        outbound
            .try_send(Reply::EntitySocial(proto::EntitySocial {
                id: 1,
                social: proto::SocialTag {
                    clan: None,
                    mark: 5,
                    room: Some(proto::SocialRoom {
                        room: 12,
                        title: "Meeting".into(),
                        locked: true,
                    }),
                },
            }))
            .unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::ZoneReady(proto::ZoneReady { zone: 1 })))
        ));
        outbound
            .try_send(Reply::ZoneRules(proto::ZoneRules {
                zone: 1,
                hostility: Some(3),
                trade_other_nations: true,
                talk_other_nations: false,
                tax_percent: 18,
                flags: 1 << 16,
            }))
            .unwrap();
        outbound
            .try_send(Reply::StripItems(proto::StripItems {
                op: proto::StripOp::Set,
                items: vec![proto::StripItem {
                    key: "timer".into(),
                    style: 1,
                    order: 2,
                    label: proto::Text::Str(proto::TextStr {
                        id: "events.timer".into(),
                        args: vec!["West".into()],
                    }),
                    text: proto::Text::Literal("Starts soon".into()),
                    minutes: Some(5),
                }],
                keys: vec![],
            }))
            .unwrap();
        outbound
            .try_send(Reply::ZoneEntered(proto::ZoneEntered { zone: 1 }))
            .unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::WarInfoRequest(proto::WarInfoRequest {
                war: 6
            }))),
        ));
        outbound
            .try_send(Reply::WarObjectives(proto::WarObjectives {
                war: 6,
                owners: vec![proto::ObjectiveOwner { index: 2, owner: 1 }],
            }))
            .unwrap();
        outbound
            .try_send(Reply::WarScore(proto::WarScore {
                war: 6,
                scores: vec![proto::NationScore { nation: 1, score: -4 }],
            }))
            .unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::EventJoin(proto::EventJoin {
                war: 6,
                join: true
            }))),
        ));
        outbound
            .try_send(Reply::EventJoinResult(proto::EventJoinResult {
                war: 6,
                joined: false,
                code: proto::WkcCode::Unavailable,
            }))
            .unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::LobbyBet(proto::LobbyBet {
                slot: 3,
                op: proto::LobbyBetOp::Place,
                at: Some(proto::Pos { area: 1, index: 2 }),
                serial: Some(u64::MAX),
                count: 7,
            }))),
        ));
        outbound
            .try_send(Reply::LobbyBets(proto::LobbyBets {
                slots: vec![proto::BetSlot {
                    slot: 3,
                    item: 70,
                    count: 7,
                }],
                code: proto::WkcCode::Ok,
            }))
            .unwrap();
        let Some(Event::Message(request)) = inbound.recv().await else {
            panic!("expected ItemMove from the client");
        };
        assert_eq!(
            request,
            Request::ItemMove(proto::ItemMove {
                seq: 17,
                from: proto::Pos { area: 1, index: 2 },
                to: proto::Pos { area: 1, index: 3 },
                serial: u64::MAX,
                count: 0,
            }),
        );
        outbound
            .try_send(Reply::ItemResult(proto::ItemResult {
                seq: 17,
                code: proto::ItemCode::Stale,
                detail: Some(proto::ItemDetail {
                    text: "items.move.stale".into(),
                    args: vec!["bag".into()],
                }),
            }))
            .unwrap();
        let Some(Event::Message(mail)) = inbound.recv().await else {
            panic!("expected MailSend from the client");
        };
        assert_eq!(
            mail,
            Request::MailSend(proto::MailSend {
                to: "Friend".into(),
                subject: "Gift".into(),
                text: String::new(),
                money: u64::MAX,
                item: Some(proto::MailAttachment {
                    pos: proto::Pos { area: 1, index: 2 },
                    count: 2
                }),
                postage: 417,
            })
        );
        outbound
            .try_send(Reply::InventoryUpdate(proto::InventoryUpdate {
                reason: proto::InventoryReason::Mail,
                changes: vec![],
                money: Some(73),
                weight: None,
                areas: None,
                notice: None,
            }))
            .unwrap();
        outbound
            .try_send(Reply::SocialResult(proto::SocialResult {
                action: proto::SocialAction::MailSend,
                code: proto::SocialCode::Ok,
                name: Some("Friend".into()),
                amount: Some(0),
                ids: vec![],
                detail: None,
            }))
            .unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::TownReturn(proto::TownReturn { seq: 23 })))
        ));
        outbound
            .try_send(Reply::ZoneChange(proto::ZoneChange {
                zone: 2,
                position: [1.0; 3],
                heading: 0.0,
            }))
            .unwrap();
        outbound
            .try_send(Reply::TownResult(proto::TownResult {
                seq: 23,
                code: proto::TownCode::Ok,
            }))
            .unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(Request::ZoneReady(proto::ZoneReady { zone: 2 })))
        ));
        outbound
            .try_send(Reply::EntityMove(proto::EntityMove {
                id: 2,
                tick: 7,
                position: [2.0; 3],
                heading: 0.5,
                mode: proto::MoveMode::Back,
                speed: Some(-1.0),
            }))
            .unwrap();
        outbound
            .try_send(Reply::ZoneEntered(proto::ZoneEntered { zone: 2 }))
            .unwrap();
        outbound
            .try_send(Reply::StoryScene(proto::StoryScene { scene: 25 }))
            .unwrap();
        outbound
            .try_send(Reply::PartyInfo(proto::PartyInfo {
                party: 3,
                leader: 4,
                loot: proto::PartyLootMode::RoundRobin,
                max_size: 8,
            }))
            .unwrap();
        outbound
            .try_send(Reply::PartyMember(proto::PartyMember {
                member: proto::Member {
                    id: 4,
                    entity: Some(2),
                    name: "Leader".into(),
                    leader: true,
                    level: 1,
                    class: 2,
                    race: 300,
                    nation: 1,
                    hp: 5,
                    hp_max: 5,
                    mp: 2,
                    mp_max: 2,
                    zone: 2,
                    online: true,
                },
            }))
            .unwrap();
        // Current-thread peer queues these without yielding to the writer.
        assert_eq!(
            outbound
                .try_send(Reply::PartyVitals(proto::PartyVitals {
                    vitals: vec![proto::PartyVital {
                        member: 4,
                        hp: 4,
                        hp_max: 5,
                        mp: 1,
                        mp_max: 2
                    }],
                }))
                .unwrap(),
            SendOutcome::Dropped
        );
        assert_eq!(
            outbound
                .try_send(Reply::PartyPositions(proto::PartyPositions {
                    positions: vec![proto::PartyPosition {
                        member: 4,
                        zone: 2,
                        x: 3.0,
                        z: -2.0
                    }],
                }))
                .unwrap(),
            SendOutcome::Dropped
        );
        outbound
            .try_send(Reply::MoneyBonus(proto::MoneyBonus { id: 1, times: 5 }))
            .unwrap();
        outbound
            .try_send(Reply::InventoryUpdate(proto::InventoryUpdate {
                reason: proto::InventoryReason::PickUp,
                changes: vec![],
                money: Some(50),
                weight: None,
                areas: None,
                notice: None,
            }))
            .unwrap();
        outbound.close_after_flush(proto::DisconnectReason::Other);
    };

    let client = async {
        connect(&mut port, WORLD_ROLE, &address.ip().to_string(), address.port()).await;
        port.send(WORLD_ROLE, hello(WORLD_ROLE, REALM, [1, 0])).unwrap();
        assert!(matches!(
            front(&mut port, WORLD_ROLE).await,
            ServerMessage::HelloOk { release_hash, .. } if release_hash == served_hash
        ));
        port.send(
            WORLD_ROLE,
            ClientMessage::Ticket {
                ticket: cs_client::front::messages::Ticket([0; 32]),
            },
        )
        .unwrap();
        assert!(matches!(
            front(&mut port, WORLD_ROLE).await,
            ServerMessage::CharacterList { .. }
        ));
        port.send(WORLD_ROLE, ClientMessage::SelectCharacter { id: 1 })
            .unwrap();
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::EnterWorld { zone: 1, .. })
        ));
        use cs_client::session::messages::{
            AreaSize, ItemCode, ItemDetail, ItemInst, ItemProp, ItemSlot, StatusEntry,
        };
        // Drain the first burst before asking the peer for the remaining loading messages.
        // This keeps the eight-slot queue used by the later drop assertions.
        let mut opening = Vec::new();
        for _ in 0..6 {
            let SessionEvent::WorldMessage(message) = next(&mut port).await else {
                panic!("expected world loading data");
            };
            opening.push(message);
        }
        assert_eq!(
            opening,
            [
                WorldMessage::Inventory {
                    money: u64::MAX,
                    weight: 2,
                    capacity: 10,
                    areas: vec![AreaSize { area: 1, size: 32 }],
                    slots: vec![ItemSlot {
                        pos: from,
                        inst: ItemInst {
                            serial: u64::MAX,
                            item: 70,
                            count: 2,
                            durability: 20,
                            state: 0,
                            expires: None,
                            props: vec![ItemProp { id: 3, value: -1 }],
                        },
                    }],
                },
                WorldMessage::StatusUpdate {
                    full: true,
                    set: vec![StatusEntry {
                        instance: 12,
                        status: 4,
                        skill: Some(17),
                        item: None,
                        beneficial: true,
                        remaining: Some(30.0),
                        total: Some(60.0),
                        cancellable: true,
                        form: None,
                        extended: true,
                    }],
                    removed: vec![],
                },
                WorldMessage::QuestList {
                    part: 0,
                    parts: 1,
                    records: vec![]
                },
                WorldMessage::ClanInfo { duty: 0, clan: None },
                WorldMessage::ClanRelations { relations: vec![] },
                WorldMessage::EntitySocial {
                    id: 1,
                    social: cs_client::session::messages::SocialTag {
                        clan: None,
                        mark: 5,
                        room: Some(cs_client::session::messages::SocialRoom {
                            room: 12,
                            title: "Meeting".into(),
                            locked: true,
                        }),
                    },
                },
            ],
        );
        port.send(WORLD_ROLE, ClientMessage::ZoneReady { zone: 1 })
            .unwrap();
        assert_eq!(
            zone_entered(&mut port, 1).await,
            [
                WorldMessage::ZoneRules {
                    zone: 1,
                    hostility: Some(3),
                    trade_other_nations: true,
                    talk_other_nations: false,
                    tax_percent: 18,
                    flags: 1 << 16,
                },
                WorldMessage::StripItems {
                    op: StripOp::Set,
                    items: vec![StripItem {
                        key: "timer".into(),
                        style: 1,
                        order: 2,
                        label: Text::Str {
                            id: cs_formats::strings::StringId("events.timer".into()),
                            args: vec!["West".into()],
                        },
                        text: Text::Literal {
                            text: "Starts soon".into()
                        },
                        minutes: Some(5),
                    }],
                    keys: vec![],
                },
            ],
        );
        port.send_m10(M10Request::WarInfoRequest { war: 6 }).unwrap();
        assert_eq!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::WarObjectives {
                war: 6,
                owners: vec![war::ObjectiveOwner { index: 2, owner: 1 }],
            })
        );
        assert_eq!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::WarScore {
                war: 6,
                scores: vec![war::NationScore { nation: 1, score: -4 }],
            })
        );
        port.send_m10(M10Request::EventJoin { war: 6, join: true })
            .unwrap();
        assert_eq!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::EventJoinResult {
                war: 6,
                joined: false,
                code: WkcCode::Unavailable,
            })
        );
        port.send_m12(WarRequest::LobbyBet {
            slot: 3,
            op: war::LobbyBetOp::Place,
            at: Some(from),
            serial: Some(u64::MAX),
            count: 7,
        })
        .unwrap();
        assert_eq!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::LobbyBets {
                slots: vec![war::BetSlot {
                    slot: 3,
                    item: 70,
                    count: 7
                }],
                code: WkcCode::Ok,
            })
        );
        port.send_world(item_move.clone()).unwrap();
        assert_eq!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::ItemResult {
                seq: 17,
                code: ItemCode::Stale,
                detail: Some(ItemDetail {
                    text: cs_formats::strings::StringId("items.move.stale".into()),
                    args: vec!["bag".into()],
                }),
            }),
        );
        port.send_m11(M11Request::MailSend {
            to: "Friend".into(),
            subject: "Gift".into(),
            text: String::new(),
            money: u64::MAX,
            item: Some(cs_client::session::social::MailAttachment { pos: from, count: 2 }),
            postage: 417,
        })
        .unwrap();
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::InventoryUpdate {
                reason: cs_client::session::messages::InventoryReason::Mail,
                money: Some(73),
                ..
            })
        ));
        assert_eq!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::SocialResult {
                action: cs_client::session::social::SocialAction::MailSend,
                code: cs_client::session::social::SocialCode::Ok,
                name: Some("Friend".into()),
                amount: Some(0),
                ids: vec![],
                detail: None,
            })
        );
        port.send_m10(M10Request::TownReturn { seq: 23 }).unwrap();
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::ZoneChange { zone: 2, .. })
        ));
        port.send_world(WorldRequest::AttackStop).unwrap();
        port.send_world(WorldRequest::Emote { action: 1 }).unwrap();
        port.send_world(item_move).unwrap();
        port.send(WORLD_ROLE, ClientMessage::ZoneReady { zone: 2 })
            .unwrap();
        assert_eq!(
            zone_entered(&mut port, 2).await,
            [
                WorldMessage::TownResult {
                    seq: 23,
                    code: TownCode::Ok
                },
                WorldMessage::EntityMove {
                    id: 2,
                    tick: 7,
                    position: [2.0; 3],
                    heading: 0.5,
                    mode: MoveMode::Back,
                    speed: Some(-1.0),
                },
            ]
        );
        assert_eq!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::StoryScene { scene: 25 })
        );
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::PartyInfo {
                party: 3,
                leader: 4,
                ..
            })
        ));
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::PartyMember { member }) if member.id == 4 && member.race == 300
        ));
        assert_eq!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::MoneyBonus { id: 1, times: 5 })
        );
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::WorldMessage(WorldMessage::InventoryUpdate { money: Some(50), .. })
        ));
        // AttackStop, Emote and ItemMove are dropped while the zone loads (MSG-003).
        assert_eq!(port.wrong_state_requests(), 3);
    };
    timeout(WAIT, async { tokio::join!(peer, client) }).await.unwrap();
}

#[path = "m13.rs"]
mod m13;
