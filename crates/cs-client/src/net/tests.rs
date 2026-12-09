#![allow(clippy::unwrap_used)]

use std::time::Duration;

use cs_net::{ConnectError, Listener, ListenerConfig, ServerTls, connect};
use rcgen::{CertifiedKey, KeyPair, PublicKeyData, generate_simple_self_signed};
use ring::digest::{SHA256, digest};
use tokio::time::timeout;

use super::realm_tls;

fn spki_pin(identity: &CertifiedKey<KeyPair>) -> [u8; 32] {
    let spki = identity.signing_key.subject_public_key_info();
    digest(&SHA256, &spki).as_ref().try_into().unwrap()
}

#[tokio::test]
async fn realm_tls_accepts_only_the_pinned_key() {
    let host = "127.0.0.1";
    let identity = generate_simple_self_signed(vec![host.into()]).unwrap();
    let other = generate_simple_self_signed(vec![host.into()]).unwrap();
    let tls = ServerTls::from_der(
        vec![identity.cert.der().clone()],
        identity.signing_key.serialize_der().try_into().unwrap(),
    )
    .unwrap();
    let listener = Listener::bind(ListenerConfig::new("127.0.0.1:0".parse().unwrap(), tls))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();

    timeout(Duration::from_secs(5), async {
        // Pins still require TLS when the developer build could use loopback plaintext.
        let matching = realm_tls(&[spki_pin(&identity)], true, host).unwrap();
        let _client = connect(address, host, matching).await.unwrap();
        let _server = listener.accept().await.unwrap();

        let different = realm_tls(&[spki_pin(&other)], true, host).unwrap();
        assert!(matches!(
            connect(address, host, different).await,
            Err(ConnectError::Tls(_))
        ));
    })
    .await
    .unwrap();
}

/// The network thread's session panics here when a test asked for it (ENG-049).
pub(super) fn panic_if_asked(shared: &super::Shared) {
    if shared
        .panic_when_connected
        .load(std::sync::atomic::Ordering::Acquire)
    {
        panic!("synthetic panic on the network thread");
    }
}

/// ENG-040: the client's network thread is `cs-net`.
#[test]
fn eng_040_the_network_thread_is_named_cs_net() {
    let mut port = super::NetSessionPort::new(realm_tls(&[[7; 32]], false, "127.0.0.1").unwrap()).unwrap();
    let name = port
        .thread
        .as_ref()
        .and_then(|thread| thread.thread().name().map(str::to_owned));
    assert_eq!(name.as_deref(), Some("cs-net"));
    port.shutdown();
}

/// ENG-049, GST-170: a panic on the network thread closes that connection, and the frame thread gets `Closed`, which
/// the screens treat as lost; the thread goes on and makes the next connection.
#[tokio::test]
async fn eng_049_a_panic_on_the_network_thread_closes_the_connection_as_lost() {
    use crate::front::{
        messages::SessionRole,
        session::{SessionEvent, SessionPort as _},
    };

    let host = "127.0.0.1";
    let identity = generate_simple_self_signed(vec![host.into()]).unwrap();
    let tls = ServerTls::from_der(
        vec![identity.cert.der().clone()],
        identity.signing_key.serialize_der().try_into().unwrap(),
    )
    .unwrap();
    let listener = Listener::bind(ListenerConfig::new("127.0.0.1:0".parse().unwrap(), tls))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let mut port =
        super::NetSessionPort::new(realm_tls(&[spki_pin(&identity)], true, host).unwrap()).unwrap();

    async fn next(port: &mut super::NetSessionPort) -> SessionEvent {
        loop {
            if let Some(event) = port.poll() {
                return event;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    timeout(Duration::from_secs(10), async {
        port.connect(SessionRole::World, host, address.port()).unwrap();
        // Set before the server's side of the handshake, so the session cannot start without it.
        port.world
            .as_ref()
            .unwrap()
            .shared
            .panic_when_connected
            .store(true, std::sync::atomic::Ordering::Release);
        let _world = listener.accept().await.unwrap();
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::Connected(SessionRole::World)
        ));
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::Closed(SessionRole::World)
        ));
        assert!(port.world.is_none());

        port.connect(SessionRole::Login, host, address.port()).unwrap();
        let _login = listener.accept().await.unwrap();
        assert!(matches!(
            next(&mut port).await,
            SessionEvent::Connected(SessionRole::Login)
        ));
    })
    .await
    .unwrap();
    port.shutdown();
}

#[test]
fn gst_195_login_world_handoff_and_quit_use_encoded_messages() {
    use std::{cell::RefCell, collections::VecDeque, rc::Rc};

    use cs_engine::{clock::FrameClock, frame::FrameLoop};
    use cs_profile::{
        MemorySource, Profile,
        engine::{engine_tables, profile_schema},
    };
    use cs_proto as wire;

    use super::mapping::{DroppedMessages, front_request, received};
    use crate::front::{
        FrontCommand, FrontOptions, FrontRuntime, Screen, ScreenAction, StartupChecks,
        messages::{ClientMessage, Credential, SessionRole},
        roles::FrontContent,
        session::{SessionError, SessionEvent, SessionPort},
    };

    #[derive(Default)]
    struct Traffic {
        events: VecDeque<SessionEvent>,
        opened: Vec<(SessionRole, String, u16)>,
        closed: Vec<SessionRole>,
        sent: Vec<(SessionRole, wire::ClientMessage)>,
    }

    struct MemoryPort(Rc<RefCell<Traffic>>);

    impl SessionPort for MemoryPort {
        fn connect(&mut self, role: SessionRole, host: &str, port: u16) -> Result<(), SessionError> {
            let mut traffic = self.0.borrow_mut();
            traffic.opened.push((role, host.into(), port));
            traffic.events.push_back(SessionEvent::Connected(role));
            Ok(())
        }

        fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError> {
            let message = front_request(message, &mut DroppedMessages::default()).unwrap();
            let minor = wire::PROTOCOL_VERSION.minor;
            let bytes = message.encode(minor).unwrap();
            let decoded = wire::ClientMessage::decode(message.id(), &bytes, minor).unwrap();
            self.0.borrow_mut().sent.push((role, decoded));
            Ok(())
        }

        fn close(&mut self, role: SessionRole) {
            self.0.borrow_mut().closed.push(role);
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            self.0.borrow_mut().events.pop_front()
        }
    }

    let traffic = Rc::new(RefCell::new(Traffic::default()));
    let deliver = |role, message: wire::ServerMessage| {
        let minor = wire::PROTOCOL_VERSION.minor;
        let bytes = message.encode(minor).unwrap();
        let decoded = wire::ServerMessage::decode(message.id(), &bytes, minor).unwrap();
        let event = received(role, decoded).unwrap().unwrap();
        traffic.borrow_mut().events.push_back(event);
    };
    let source = MemorySource::new()
        .with(
            cs_profile::MANIFEST_ID,
            "name='fixture'\nversion='1.0.0'\nprofile_api='1.0'",
        )
        .with("profile/front/front.toml", "nation_select='always'")
        .with("profile/ui/windows.toml", "[end_screen]");
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    let mut front = FrontRuntime::new(
        FrontOptions {
            startup: StartupChecks {
                developer: true,
                manifests_match: true,
                launch_token_valid: true,
            },
            login_host: "login.fixture".into(),
            login_port: 4001,
            content_release: 42,
            release_hash: [0x1a; 32],
            ..FrontOptions::default()
        },
        Profile::defaults(&schema, &tables),
        FrontContent::load(profile, &source),
        Box::new(MemoryPort(Rc::clone(&traffic))),
    )
    .unwrap();
    let mut frames = FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
        true,
    );
    let hello = || {
        wire::ServerMessage::HelloOk(wire::HelloOk {
            protocol: wire::PROTOCOL_VERSION,
            realm_name: "Fixture".into(),
            content_release: 42,
            release_hash: vec![0x1a; 32],
            motd: None,
            extensions: vec![],
            registration: true,
        })
    };
    use SessionRole::{Login, World};
    use wire::ClientMessage as Request;
    use wire::ServerMessage as Reply;

    frames.run(&mut front);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::Login);
    assert!(traffic.borrow().opened.is_empty());
    front.queue_action(ScreenAction::LoginSubmit {
        account: Credential("sample".into()),
        password: Credential("fixture".into()),
    });
    frames.run(&mut front);
    assert_eq!(front.state().boxes.first().unwrap().role, "login.connecting");
    frames.run(&mut front);
    assert!(matches!(
        traffic.borrow().sent.as_slice(),
        [(
            Login,
            Request::Hello(wire::Hello {
                role: wire::Role::Login,
                ..
            })
        )]
    ));
    deliver(Login, hello());
    frames.run(&mut front);
    assert!(matches!(traffic.borrow().sent.last(),
        Some((Login, Request::Login(request))) if request.account == "sample" && request.password == "fixture"));
    deliver(
        Login,
        Reply::LoginOk(wire::LoginOk {
            account_id: 51,
            gm_level: 0,
        }),
    );
    frames.run(&mut front);
    assert!(front.state().boxes.is_empty());
    assert!(matches!(
        traffic.borrow().sent.last(),
        Some((Login, Request::ServerListRequest(_)))
    ));
    deliver(
        Login,
        Reply::ServerList(wire::ServerList {
            worlds: vec![wire::WorldSummary {
                id: 7,
                name: "Fixture world".into(),
                population: wire::WorldPopulation::Low,
                status: wire::WorldStatus::Open,
                characters: 0,
            }],
            rulers: None,
        }),
    );
    frames.run(&mut front);
    assert_eq!(front.worlds().first().unwrap().id, 7);
    for _ in 0..4 {
        frames.run(&mut front);
    }
    assert!(traffic.borrow().closed.is_empty());

    front.queue_action(ScreenAction::WorldListConnect { world: 7 });
    frames.run(&mut front);
    assert!(
        matches!(traffic.borrow().sent.last(), Some((Login, Request::SelectServer(request))) if request.world == 7)
    );
    deliver(
        Login,
        Reply::WorldTicket(wire::WorldTicket {
            ticket: vec![0x2b; 32],
            host: "world.fixture".into(),
            port: 4002,
            expires_in: 5,
        }),
    );
    frames.run(&mut front);
    assert_eq!(traffic.borrow().closed, [Login]);
    assert_eq!(
        traffic.borrow().opened,
        [
            (Login, "login.fixture".into(), 4001),
            (World, "world.fixture".into(), 4002)
        ]
    );
    assert!(matches!(
        traffic.borrow().sent.last(),
        Some((
            World,
            Request::Hello(wire::Hello {
                role: wire::Role::World,
                ..
            })
        ))
    ));
    deliver(World, hello());
    frames.run(&mut front);
    assert!(matches!(traffic.borrow().sent.last(),
        Some((World, Request::Ticket(ticket))) if ticket.ticket == [0x2b; 32]));
    deliver(
        World,
        Reply::CharacterList(wire::CharacterList { slots: vec![None; 3] }),
    );
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::Login);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::NationSelect);
    let sent = traffic.borrow().sent.len();
    front.queue_action(ScreenAction::NationChoose { nation: 1 });
    frames.run(&mut front);
    front.queue_action(ScreenAction::BoxAnswer {
        role: "nation.confirm".into(),
        answer: cs_ui::BoxAnswer::Yes,
        text: None,
    });
    frames.run(&mut front);
    frames.run(&mut front);
    assert_eq!(front.screen(), Screen::CharacterSelect);
    assert_eq!(front.state().nation, Some(1));
    assert_eq!(traffic.borrow().sent.len(), sent);
    assert_eq!(front.take_commands(), [FrontCommand::SaveWorldGroup(0)]);

    for action in [
        ScreenAction::SelectCreate,
        ScreenAction::CreateSet {
            race: 1,
            class: 1,
            face: 0,
            hair: 0,
            points: vec![],
            name: "Sample".into(),
        },
        ScreenAction::CreateSubmit,
    ] {
        front.queue_action(action);
        frames.run(&mut front);
    }
    assert!(matches!(traffic.borrow().sent.last(),
        Some((World, Request::CreateCharacter(request))) if request.slot == 0
            && request.nation == 1 && request.race == 1 && request.class == 1
            && request.name == "Sample" && request.appearance == [0, 0] && request.stats.is_empty()));
    assert!(!front.state().ui_input_enabled);
    deliver(
        World,
        Reply::CreateCharacterResult(wire::CreateCharacterResult {
            result: wire::CreateCharacterReason::Ok,
            summary: Some(wire::CharSummary {
                id: 91,
                name: "Sample".into(),
                nation: 1,
                race: 1,
                class: 1,
                level: 2,
                zone: 5,
                appearance: vec![0, 0],
                equipment: vec![],
            }),
        }),
    );
    frames.run(&mut front);
    assert!(front.state().ui_input_enabled);
    front.queue_action(ScreenAction::SelectDelete);
    frames.run(&mut front);
    front.queue_action(ScreenAction::BoxAnswer {
        role: "select.delete_prompt".into(),
        answer: cs_ui::BoxAnswer::Yes,
        text: Some("Sample".into()),
    });
    frames.run(&mut front);
    assert!(matches!(traffic.borrow().sent.last(),
        Some((World, Request::DeleteCharacter(request))) if request.id == 91 && request.confirm_name == "Sample"));
    deliver(
        World,
        Reply::DeleteCharacterResult(wire::DeleteCharacterResult {
            result: wire::DeleteCharacterReason::Ok,
        }),
    );
    frames.run(&mut front);
    assert!(front.state().slots.iter().all(Option::is_none));

    front.quit();
    assert!(matches!(
        traffic.borrow().sent.last(),
        Some((
            World,
            Request::Disconnect(wire::Disconnect {
                reason: wire::DisconnectReason::Other,
                detail: None
            })
        ))
    ));
    assert_eq!(traffic.borrow().closed.last(), Some(&World));
    assert_eq!(
        front.take_commands(),
        [
            FrontCommand::SaveSettings,
            FrontCommand::ShowEndScreen,
            FrontCommand::Exit(0)
        ]
    );
    assert_eq!(front.state().exit_code, Some(0));
}

/// ENG-094: F8's batch reaches each connection's outbound queue for the network thread in one piece and in the order
/// it was produced; the part for a role without a connection is refused message by message.
#[test]
fn eng_094_a_batch_reaches_the_outbound_queue_whole_and_in_order() {
    use std::sync::Arc;

    use super::{
        Shared,
        mapping::{DroppedMessages, front_request, m10_request, world_request},
        queues::{Forward, Handed, NetConfig},
    };
    use crate::{
        front::{
            messages::{ClientMessage, SessionRole},
            session::{Destination, OutboxMessage, SessionPort as _},
        },
        session::{
            m10,
            messages::{ChatChannel, ClientMessage as WorldRequest},
        },
    };

    let mut port = super::NetSessionPort::new(realm_tls(&[[7; 32]], false, "127.0.0.1").unwrap()).unwrap();
    // A world connection's queues, never handed to the network thread, so that the test reads what was queued.
    let shared = Arc::new(Shared::new(&NetConfig::default()));
    let (cancel, _cancelled) = tokio::sync::oneshot::channel();
    port.world = Some(super::RolePort {
        shared: Arc::clone(&shared),
        _cancel: cancel,
    });
    let chat = WorldRequest::ChatSend {
        channel: ChatChannel::Say,
        to: None,
        text: "hello".into(),
    };
    let answer = m10::ClientMessage::NpcAnswer {
        token: 4,
        choice: 1,
        pick: None,
    };
    let batch = vec![
        OutboxMessage::World(WorldRequest::Target { target: Some(9) }),
        OutboxMessage::M10(answer.clone()),
        OutboxMessage::Front(SessionRole::Login, ClientMessage::ServerListRequest),
        OutboxMessage::World(chat.clone()),
        OutboxMessage::Front(SessionRole::World, ClientMessage::Logout),
    ];
    let results = port.send_batch(batch);
    let answers: Vec<_> = results
        .iter()
        .map(|(destination, result)| (*destination, result.is_ok()))
        .collect();
    assert_eq!(
        answers,
        [
            (Destination::World, true),
            (Destination::World, true),
            (Destination::Front(SessionRole::Login), false),
            (Destination::World, true),
            (Destination::Front(SessionRole::World), true),
        ]
    );
    let mut queued = Vec::new();
    shared.send().forward(|batch| {
        let taken = vec![Forward::Queued; batch.len()];
        queued.extend(batch);
        Handed {
            taken,
            rest: Vec::new(),
        }
    });
    let dropped = &mut DroppedMessages::default();
    let expected = vec![
        world_request(WorldRequest::Target { target: Some(9) }, dropped).unwrap(),
        m10_request(answer),
        world_request(chat, dropped).unwrap(),
        front_request(ClientMessage::Logout, dropped).unwrap(),
    ];
    assert_eq!(queued, expected);
    port.shutdown();
}

/// T-ENG-14 (ENG-096, ENG-131): quitting with an unresponsive server finishes within 5 s. The server takes the TCP
/// connection and then answers nothing, so the connection never completes; quitting closes the role (as
/// `FrontRuntime::quit` does) and shuts the port down (as the client's teardown does), within ENG-096's 1 s wait; the
/// network thread stops within that wait instead of being left behind.
#[test]
fn t_eng_14_quitting_with_an_unresponsive_server_finishes_within_5_s() {
    use std::{
        net::TcpListener,
        sync::mpsc::TryRecvError,
        time::{Duration, Instant},
    };

    use crate::front::{messages::SessionRole, session::SessionPort as _};

    let host = "127.0.0.1";
    let listener = TcpListener::bind((host, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let mut port = super::NetSessionPort::new(realm_tls(&[[7; 32]], false, host).unwrap()).unwrap();
    port.connect(SessionRole::Login, host, address.port()).unwrap();
    let (_unresponsive, _) = listener.accept().unwrap();
    // Time for the client's handshake to reach the server, which never answers it.
    std::thread::sleep(Duration::from_millis(100));
    assert!(port.poll().is_none(), "nothing arrives from the server");

    let quit = Instant::now();
    port.close(SessionRole::Login);
    port.shutdown();
    // ENG-096's wait of at most 1 s, well inside ENG-131's 5 s for the whole quit.
    let took = quit.elapsed();
    // ENG-131 allows 5 s; 4 s leaves room for a loaded machine and still fails a port that waits out its 10 s shutdown.
    assert!(took < Duration::from_secs(4), "quitting took {took:?}");
    assert_eq!(
        port.finished.try_recv(),
        Err(TryRecvError::Disconnected),
        "the network thread stopped within the wait"
    );
}
