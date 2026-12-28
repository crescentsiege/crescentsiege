#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::cell::Cell;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine;
use cs_net::proxy::{MAX_HEADER_LEN, ProxyCommand, ProxyError, parse_v2, parse_v2_command};
use cs_net::{
    AdmissionRejected, AdmissionStage, CLOSE_DRAIN_TIME, ClientTls, CloseInfo, ConnectError,
    ConnectionConfig, DisconnectReason, Event, Inbound, Incoming, LimitsPhase, Listener, ListenerConfig,
    PreDecodeDecision, PreDecodeHook, SendOutcome, ServerTls, TrySendError, connect, connect_with_config,
};
use cs_proto::{
    ClientMessage, Direction, Disconnect, FrameReader, FrameWriter, Hello, HelloReject, HelloRejectReason,
    Login, LoginFail, LoginFailReason, PROTOCOL_VERSION, Ping, Platform, Pong, Role, RulerSummary,
    ServerList, ServerListRequest, ServerMessage,
};
use rcgen::{CertifiedKey, PublicKeyData, generate_simple_self_signed};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use socket2::SockRef;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep, timeout};
use tokio_rustls::{TlsConnector, client::TlsStream};

#[path = "common/log_capture.rs"]
mod log_capture;

use log_capture::capture;

const IP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const HOST: &str = "crescent.test";
const SIGNATURE: &[u8] = b"\r\n\r\n\0\r\nQUIT\n";
const BOUND: Duration = Duration::from_secs(3);

fn certificate() -> CertifiedKey<rcgen::KeyPair> {
    generate_simple_self_signed(vec![HOST.to_owned()]).unwrap()
}

fn pin(identity: &CertifiedKey<rcgen::KeyPair>) -> String {
    let spki = identity.signing_key.subject_public_key_info();
    let digest = ring::digest::digest(&ring::digest::SHA256, &spki);
    base64::engine::general_purpose::STANDARD.encode(digest.as_ref())
}

fn config(identity: &CertifiedKey<rcgen::KeyPair>) -> ListenerConfig {
    let pkcs8 = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let tls = ServerTls::from_der(vec![identity.cert.der().clone()], PrivateKeyDer::from(pkcs8)).unwrap();
    ListenerConfig::new(SocketAddr::new(IP, 0), tls)
}

async fn within<T>(op: impl Future<Output = T>) -> T {
    timeout(BOUND, op).await.expect("loopback operation timed out")
}

async fn raw_tls(socket: TcpStream, identity: &CertifiedKey<rcgen::KeyPair>) -> TlsStream<TcpStream> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(identity.cert.der().clone()).unwrap();
    let config =
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    let stream = TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from(HOST).unwrap(), socket)
        .await
        .unwrap();
    assert_eq!(
        stream.get_ref().1.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    stream
}

async fn raw_peer(
    listener: &Listener,
    identity: &CertifiedKey<rcgen::KeyPair>,
    preface: &[u8],
    receive_buffer: Option<usize>,
) -> (Incoming, TlsStream<TcpStream>) {
    let addr = listener.local_addr().unwrap();
    let connect = async {
        let mut socket = TcpStream::connect(addr).await.unwrap();
        if let Some(size) = receive_buffer {
            SockRef::from(&socket).set_recv_buffer_size(size).unwrap();
        }
        if !preface.is_empty() {
            socket.write_all(preface).await.unwrap();
        }
        raw_tls(socket, identity).await
    };
    let (accepted, peer) = within(async { tokio::join!(listener.accept(), connect) }).await;
    (accepted.unwrap(), peer)
}

async fn closed<M>(incoming: &mut Inbound<M>) -> DisconnectReason {
    match within(incoming.recv()).await {
        Some(Event::Closed { reason }) => {
            assert!(incoming.recv().await.is_none());
            reason
        }
        event => panic!("expected terminal event, got {event:?}"),
    }
}

async fn send_raw(stream: &mut TlsStream<TcpStream>, message: ClientMessage) {
    let frame = FrameWriter::new(Direction::ClientToServer, 4096)
        .write(message.id(), &message.encode(0).unwrap())
        .unwrap();
    stream.write_all(&frame).await.unwrap();
    stream.flush().await.unwrap();
}

#[tokio::test]
async fn t_net_033_peer_disconnect_preserves_detail_after_queued_messages() {
    let identity = certificate();
    let mut config = config(&identity);
    config.connection.inbound_capacity = 1;
    let listener = Listener::bind(config).await.unwrap();
    let (accepted, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let (_outbound, mut inbound) = accepted.split();
    let disconnect = Disconnect {
        reason: DisconnectReason::Other,
        detail: Some("disconnect.test_detail".into()),
    };
    send_raw(&mut peer, hello()).await;
    send_raw(&mut peer, ClientMessage::Disconnect(disconnect.clone())).await;

    assert!(matches!(
        within(inbound.recv()).await,
        Some(Event::Message(ClientMessage::Hello(_)))
    ));
    assert!(
        matches!(within(inbound.recv_with_close_info()).await, Some(Event::Closed {
        reason: CloseInfo { reason: DisconnectReason::Other, peer_disconnect: Some(message), .. },
    }) if message == disconnect)
    );
    assert!(inbound.recv().await.is_none());

    let (accepted, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let (_outbound, mut inbound) = accepted.split();
    peer.shutdown().await.unwrap();
    assert!(matches!(
        within(inbound.recv_with_close_info()).await,
        Some(Event::Closed {
            reason: CloseInfo {
                reason: DisconnectReason::Other,
                peer_disconnect: None,
                ..
            },
        })
    ));
}

async fn read_raw(stream: &mut TlsStream<TcpStream>) -> (u8, ServerMessage) {
    within(async {
        let len = stream.read_u32_le().await.unwrap();
        assert!(len <= 1024 * 1024);
        let mut bytes = len.to_le_bytes().to_vec();
        bytes.resize(4 + len as usize, 0);
        stream.read_exact(&mut bytes[4..]).await.unwrap();
        let frame = FrameReader::new(Direction::ServerToClient, 1024 * 1024)
            .read(&mut bytes.as_slice())
            .unwrap()
            .unwrap();
        (bytes[4], ServerMessage::decode(frame.id, &frame.body, 0).unwrap())
    })
    .await
}

async fn raw_disconnect(stream: &mut TlsStream<TcpStream>, reason: DisconnectReason) {
    assert_eq!(
        read_raw(stream).await.1,
        ServerMessage::Disconnect(Disconnect { reason, detail: None }),
    );
}

fn hello() -> ClientMessage {
    ClientMessage::Hello(Hello {
        protocol: PROTOCOL_VERSION,
        client_build: "tests".into(),
        platform: Platform::Linux,
        realm: "crescent".into(),
        role: Role::World,
        extensions: Vec::new(),
    })
}

fn server_list(count: u16) -> ServerMessage {
    ServerMessage::ServerList(ServerList {
        worlds: Vec::new(),
        rulers: Some(
            (0..count)
                .map(|world| RulerSummary {
                    world,
                    nation: 1,
                    name: "Headless test".into(),
                    introduction: "Testing the Crescent Siege transport. ".repeat(6),
                })
                .collect(),
        ),
    })
}

#[tokio::test]
async fn t_net_01_verifies_trusted_roots_and_leaf_spki_pins() {
    let identity = certificate();
    let wrong_identity = certificate();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    for tls in [
        ClientTls::trusted_roots(),
        ClientTls::from_pins([pin(&wrong_identity)]).unwrap(),
    ] {
        let (server, client) =
            within(async { tokio::join!(listener.accept(), connect(addr, HOST, tls)) }).await;
        assert!(matches!(server, Err(ConnectError::Tls(_))), "{server:?}");
        assert!(matches!(client, Err(ConnectError::Tls(_))), "{client:?}");
    }
    assert!(ClientTls::from_pins(["invalid"]).is_err());
    let tls = ClientTls::from_pins([pin(&wrong_identity), pin(&identity)]).unwrap();
    let (server, client) = within(async { tokio::join!(listener.accept(), connect(addr, HOST, tls)) }).await;
    server.unwrap();
    client.unwrap();
}

#[tokio::test]
async fn client_local_bind_is_visible_as_the_server_peer() {
    let identity = certificate();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let tls = ClientTls::from_pins([pin(&identity)]).unwrap();
    let addr = listener.local_addr().unwrap();
    let local_ip = Ipv4Addr::new(127, 0, 0, 2);
    let options = ConnectionConfig {
        local_bind: Some((local_ip, 0).into()),
        ..ConnectionConfig::default()
    };
    let client = connect_with_config(addr, HOST, tls, options);
    let (server, client) = within(async { tokio::join!(listener.accept(), client) }).await;
    assert_eq!(client.unwrap().peer, addr);
    let peer = server.unwrap().peer;
    assert_eq!(peer.transport.ip(), local_ip);
    assert_ne!(peer.transport.port(), 0);
    assert_eq!(peer.client, peer.transport);
}

#[tokio::test]
async fn round_trip_typed_messages_with_phase_switch_and_peer_disconnect() {
    let identity = certificate();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let tls = ClientTls::from_pins([pin(&identity)]).unwrap();
    let addr = listener.local_addr().unwrap();
    let (server, client) = within(async { tokio::join!(listener.accept(), connect(addr, HOST, tls)) }).await;
    let (server, mut server_in) = server.unwrap().split();
    let (client, mut client_in) = client.unwrap().split();
    assert_eq!(client.try_send(hello()).unwrap(), SendOutcome::Queued);
    assert!(matches!(within(server_in.recv()).await, Some(Event::Message(message)) if message == hello()));
    server.clear_login_deadline();
    server.set_limits_phase(LimitsPhase::AfterLogin);
    client.set_limits_phase(LimitsPhase::AfterLogin);
    let response = server_list(32);
    assert!(response.encode(0).unwrap().len() > 4096);
    assert_eq!(server.try_send(response.clone()).unwrap(), SendOutcome::Queued);
    assert!(matches!(within(client_in.recv()).await, Some(Event::Message(message)) if message == response));
    assert!(client.close(DisconnectReason::Maintenance));
    assert!(!client.close(DisconnectReason::Other));
    assert!(matches!(client.try_send(hello()), Err(TrySendError::Closed(_))));
    assert_eq!(closed(&mut server_in).await, DisconnectReason::Maintenance);
    assert_eq!(closed(&mut client_in).await, DisconnectReason::Maintenance);
}

#[tokio::test]
async fn pre_login_client_rejects_a_compressed_body_over_its_limit() {
    let identity = certificate();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let tls = ClientTls::from_pins([pin(&identity)]).unwrap();
    let addr = listener.local_addr().unwrap();
    let (server, client) = within(async { tokio::join!(listener.accept(), connect(addr, HOST, tls)) }).await;
    let (server, mut server_in) = server.unwrap().split();
    let (_, mut client_in) = client.unwrap().split();

    server.set_limits_phase(LimitsPhase::AfterLogin);
    let response = server_list(32);
    assert!(response.encode(0).unwrap().len() > 4096);
    server.try_send(response).unwrap();

    assert_eq!(closed(&mut client_in).await, DisconnectReason::ProtocolError);
    assert_eq!(closed(&mut server_in).await, DisconnectReason::ProtocolError);
}

#[tokio::test]
async fn wire_compression_ping_pong_and_disconnect() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.connection.ping_after = Duration::from_millis(80);
    let listener = Listener::bind(settings).await.unwrap();
    let (incoming, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let (server, mut inbound) = incoming.split();
    let (_, ping) = read_raw(&mut peer).await;
    let ServerMessage::Ping(Ping { value }) = ping else {
        panic!("expected idle Ping");
    };
    send_raw(&mut peer, ClientMessage::Pong(Pong { value })).await;
    send_raw(&mut peer, ClientMessage::Ping(Ping { value: 4242 })).await;
    assert_eq!(
        read_raw(&mut peer).await.1,
        ServerMessage::Pong(Pong { value: 4242 })
    );
    server.set_limits_phase(LimitsPhase::AfterLogin);
    let message = server_list(32);
    server.try_send(message.clone()).unwrap();
    assert_eq!(read_raw(&mut peer).await, (1, message));
    server.close(DisconnectReason::Shutdown);
    raw_disconnect(&mut peer, DisconnectReason::Shutdown).await;
    assert_eq!(closed(&mut inbound).await, DisconnectReason::Shutdown);
}

#[tokio::test]
async fn t_net_04_silent_peer_hits_idle_timeout() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.connection.idle_timeout = Duration::from_millis(90);
    let listener = Listener::bind(settings).await.unwrap();
    let (incoming, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let (handle, mut inbound) = incoming.split();
    send_raw(&mut peer, hello()).await;
    assert!(matches!(within(inbound.recv()).await, Some(Event::Message(_))));
    handle.clear_login_deadline();
    raw_disconnect(&mut peer, DisconnectReason::Timeout).await;
    assert_eq!(closed(&mut inbound).await, DisconnectReason::Timeout);
}

#[tokio::test]
async fn t_net_04_slow_tls_hits_handshake_timeout() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.connection.handshake_timeout = Duration::from_millis(90);
    let listener = Listener::bind(settings).await.unwrap();
    let mut socket = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    socket.write_all(&[22, 3, 1]).await.unwrap();
    assert!(matches!(
        within(listener.accept()).await,
        Err(ConnectError::HandshakeTimeout)
    ));
}

#[tokio::test]
async fn t_net_04_missing_first_message_hits_first_message_timeout() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.connection.first_message_timeout = Duration::from_millis(90);
    let listener = Listener::bind(settings).await.unwrap();
    let (incoming, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let (_, mut inbound) = incoming.split();
    raw_disconnect(&mut peer, DisconnectReason::Timeout).await;
    assert_eq!(closed(&mut inbound).await, DisconnectReason::Timeout);
}

#[tokio::test]
async fn t_net_04_missing_login_hits_authentication_deadline() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.connection.authenticated_by = Duration::from_millis(150);
    let listener = Listener::bind(settings).await.unwrap();
    let (incoming, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let (_, mut inbound) = incoming.split();
    send_raw(&mut peer, hello()).await;
    assert!(matches!(within(inbound.recv()).await, Some(Event::Message(_))));
    raw_disconnect(&mut peer, DisconnectReason::Timeout).await;
    assert_eq!(closed(&mut inbound).await, DisconnectReason::Timeout);
}

#[tokio::test]
async fn t_net_04_nonreading_peer_saturates_outbound_queue() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.connection.compression_threshold = usize::MAX;
    settings.connection.outbound_capacity = 2;
    settings.connection.queue_full_timeout = Duration::from_millis(90);
    settings.connection.disconnect_timeout = Duration::from_millis(40);
    let listener = Listener::bind(settings).await.unwrap();
    let (incoming, mut peer) = raw_peer(&listener, &identity, &[], Some(1024)).await;
    let (handle, mut inbound) = incoming.split();
    send_raw(&mut peer, hello()).await;
    assert!(matches!(within(inbound.recv()).await, Some(Event::Message(_))));
    handle.clear_login_deadline();
    handle.set_limits_phase(LimitsPhase::AfterLogin);
    let message = server_list(512);
    let started = Instant::now();
    let mut observed_full = false;
    within(async {
        loop {
            match handle.try_send(message.clone()) {
                Err(TrySendError::Closed(_)) => break,
                Err(TrySendError::Full(_)) => observed_full = true,
                Ok(SendOutcome::Queued) => {}
                Ok(SendOutcome::Dropped) => panic!("reliable message dropped"),
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(observed_full);
    assert!(started.elapsed() >= Duration::from_millis(90));
    assert_eq!(closed(&mut inbound).await, DisconnectReason::Timeout);
    drop(peer);
}

fn ipv4_header() -> Vec<u8> {
    let mut bytes = SIGNATURE.to_vec();
    bytes.extend_from_slice(&[0x21, 0x11, 0, 12, 192, 0, 2, 1, 127, 0, 0, 1, 0x12, 0x34, 0, 1]);
    bytes
}

#[tokio::test]
async fn t_net_05_honors_listed_proxy_and_refuses_unlisted_proxy() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.trusted_proxies.push(IP);
    let listener = Listener::bind(settings).await.unwrap();
    let header = ipv4_header();
    let (incoming, _peer) = raw_peer(&listener, &identity, &header, None).await;
    assert_eq!(incoming.peer.client, "192.0.2.1:4660".parse().unwrap());
    assert_eq!(incoming.peer.transport.ip(), IP);

    let unlisted = Listener::bind(config(&identity)).await.unwrap();
    let mut socket = TcpStream::connect(unlisted.local_addr().unwrap()).await.unwrap();
    socket.write_all(&header).await.unwrap();
    assert!(matches!(
        within(unlisted.accept()).await,
        Err(ConnectError::Tls(_))
    ));
}

#[tokio::test]
async fn t_net_05_refuses_missing_malformed_and_oversized_prefaces() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.trusted_proxies.push(IP);
    let listener = Listener::bind(settings).await.unwrap();
    let mut malformed = ipv4_header();
    malformed[15] += 3;
    malformed.extend_from_slice(&[0x04, 0, 8]);
    let mut oversized = ipv4_header();
    oversized[14..16].copy_from_slice(&(MAX_HEADER_LEN as u16).to_be_bytes());
    oversized.truncate(16);
    for (header, expected) in [
        (vec![22; 16], ProxyError::Signature),
        (malformed, ProxyError::Tlv),
        (oversized, ProxyError::TooLarge),
        (ipv4_header()[..23].to_vec(), ProxyError::Truncated),
    ] {
        let mut socket = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        socket.write_all(&header).await.unwrap();
        socket.shutdown().await.unwrap();
        assert!(
            matches!(within(listener.accept()).await, Err(ConnectError::Proxy(actual)) if actual == expected)
        );
    }
}

#[test]
fn proxy_parser_accepts_ipv6_and_preserves_trailing_stream_bytes() {
    let mut bytes = SIGNATURE.to_vec();
    bytes.extend_from_slice(&[0x21, 0x21, 0, 39]);
    bytes.extend_from_slice(&"2001:db8::1".parse::<std::net::Ipv6Addr>().unwrap().octets());
    bytes.extend_from_slice(&[0; 16]);
    bytes.extend_from_slice(&[0, 80, 0, 90, 4, 0, 0]);
    for length in 0..bytes.len() {
        assert_eq!(parse_v2(&bytes[..length]), Err(ProxyError::Truncated));
    }
    bytes.extend_from_slice(b"next");
    assert_eq!(parse_v2(&bytes), Ok(("[2001:db8::1]:80".parse().unwrap(), 55)));
}

#[tokio::test]
async fn net_022_protocol_errors_log_id_and_hide_body() {
    let (log, _guard) = capture();
    let identity = certificate();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let id = ClientMessage::Login(Login {
        account: String::new(),
        password: String::new(),
    })
    .id();
    let invalid_body = b"\x00\x00\xff\x00hidden-marker";
    let normal_header = FrameWriter::new(Direction::ClientToServer, 4096)
        .write(id, invalid_body)
        .unwrap();
    let mut invalid_header = normal_header.clone();
    invalid_header[4] = 0b10;

    let mut peers = Vec::new();
    // Distinct source addresses: the reader logs at most one rejection per address
    // per minute (LIM-020).
    for (source, invalid_frame) in [(122, normal_header), (123, invalid_header)] {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket
            .bind(SocketAddr::from((Ipv4Addr::new(127, 0, 0, source), 0)))
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let connect = async { raw_tls(socket.connect(addr).await.unwrap(), &identity).await };
        let (incoming, mut peer) = within(async { tokio::join!(listener.accept(), connect) }).await;
        let incoming = incoming.unwrap();
        peers.push(format!("peer={}", incoming.peer.client));
        let (_, mut inbound) = incoming.split();
        peer.write_all(&invalid_frame).await.unwrap();
        peer.flush().await.unwrap();
        raw_disconnect(&mut peer, DisconnectReason::ProtocolError).await;
        assert_eq!(closed(&mut inbound).await, DisconnectReason::ProtocolError);
    }
    let bytes = log.bytes();
    let logged = std::str::from_utf8(&bytes).unwrap();
    let events: Vec<_> = logged
        .lines()
        .filter(|line| peers.iter().any(|peer| line.contains(peer)))
        .collect();
    assert_eq!(events.len(), 2, "{logged}");
    assert!(
        events
            .iter()
            .all(|line| line.contains(&format!("message_id=Some({id})")))
    );
    assert!(events.iter().any(|line| line.contains("unknown frame flags")));
    assert!(events.iter().any(|line| line.contains("length or count")));
    assert!(!logged.contains("hidden-marker"));
}

#[tokio::test]
async fn pre_decode_drops_an_invalid_body_and_can_close() {
    let identity = certificate();
    let login_id = ClientMessage::Login(Login {
        account: String::new(),
        password: String::new(),
    })
    .id();
    let list_id = ClientMessage::ServerListRequest(ServerListRequest {}).id();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let (incoming, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let (handle, mut inbound) = incoming.split_with(Box::new(move |id, info| {
        assert_eq!(id, info.id);
        if id == login_id {
            assert_eq!(info.name, "Login");
            PreDecodeDecision::Drop
        } else if id == list_id {
            PreDecodeDecision::ProtocolError
        } else {
            PreDecodeDecision::Accept
        }
    }));
    let invalid = FrameWriter::new(Direction::ClientToServer, 4096)
        .write(login_id, &[])
        .unwrap();
    peer.write_all(&invalid).await.unwrap();
    send_raw(&mut peer, hello()).await;
    assert!(matches!(within(inbound.recv()).await, Some(Event::Message(message)) if message == hello()));
    assert_eq!(handle.stats().pre_decode_dropped, 1);
    send_raw(&mut peer, ClientMessage::ServerListRequest(ServerListRequest {})).await;
    raw_disconnect(&mut peer, DisconnectReason::ProtocolError).await;
    assert_eq!(closed(&mut inbound).await, DisconnectReason::ProtocolError);
}

#[tokio::test]
async fn first_frames_wait_for_independent_per_connection_hooks() {
    let identity = certificate();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let (first, mut first_peer) = raw_peer(&listener, &identity, &[], None).await;
    let (second, mut second_peer) = raw_peer(&listener, &identity, &[], None).await;
    assert_eq!(first.peer.client.ip(), second.peer.client.ip());
    send_raw(&mut first_peer, hello()).await;
    send_raw(&mut second_peer, hello()).await;
    // Give the transport a chance to receive the frames before the session splits.
    sleep(Duration::from_millis(25)).await;

    let hook = || -> PreDecodeHook {
        let expected_first = Cell::new(Some(hello().id()));
        let mut remaining = 1;
        Box::new(move |id, info| {
            assert_eq!(id, info.id);
            if let Some(expected) = expected_first.take() {
                assert_eq!(id, expected);
            }
            if remaining > 0 {
                remaining -= 1;
                PreDecodeDecision::Accept
            } else {
                PreDecodeDecision::ProtocolError
            }
        })
    };
    let (_, mut first_in) = first.split_with(hook());
    let (_, mut second_in) = second.split_with(hook());
    for (peer, inbound) in [
        (&mut first_peer, &mut first_in),
        (&mut second_peer, &mut second_in),
    ] {
        assert!(matches!(within(inbound.recv()).await, Some(Event::Message(message)) if message == hello()));
        send_raw(peer, ClientMessage::ServerListRequest(ServerListRequest {})).await;
        raw_disconnect(peer, DisconnectReason::ProtocolError).await;
        assert_eq!(closed(inbound).await, DisconnectReason::ProtocolError);
    }
}

#[tokio::test]
async fn client_split_with_sees_a_server_frame_sent_before_split() {
    let identity = certificate();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let tls = ClientTls::from_pins([pin(&identity)]).unwrap();
    let addr = listener.local_addr().unwrap();
    let (server, client) = within(async { tokio::join!(listener.accept(), connect(addr, HOST, tls)) }).await;
    let (server, mut server_in) = server.unwrap().split();
    let client = client.unwrap();
    let reply = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    let expected = reply.id();
    server.try_send(reply).unwrap();
    within(async {
        while server.stats().frames_sent == 0 {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await;

    let (seen, mut reported) = tokio::sync::mpsc::channel(1);
    let (_, mut client_in) = client.split_with(Box::new(move |id, info| {
        seen.try_send((id, info.id)).unwrap();
        PreDecodeDecision::ProtocolError
    }));
    assert_eq!(within(reported.recv()).await, Some((expected, expected)));
    assert_eq!(closed(&mut client_in).await, DisconnectReason::ProtocolError);
    assert_eq!(closed(&mut server_in).await, DisconnectReason::ProtocolError);
}

#[tokio::test]
async fn fifty_silent_sockets_do_not_delay_a_valid_handshake() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.trusted_proxies.push(IP);
    settings.max_concurrent_handshakes = 64;
    settings.connection.handshake_timeout = Duration::from_secs(5);
    let calls = Arc::new(AtomicUsize::new(0));
    let admission_calls = calls.clone();
    settings.admission = Some(Arc::new(move |stage, _| {
        if stage == (AdmissionStage::TcpPeer { trusted_proxy: true }) {
            admission_calls.fetch_add(1, Ordering::Relaxed);
        }
        Ok(None)
    }));
    let listener = Listener::bind(settings).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut silent = Vec::new();
    for _ in 0..50 {
        silent.push(TcpStream::connect(addr).await.unwrap());
    }
    within(async {
        while calls.load(Ordering::Relaxed) < 50 {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await;

    let (incoming, _peer) = raw_peer(&listener, &identity, &ipv4_header(), None).await;
    assert_eq!(incoming.peer.client, "192.0.2.1:4660".parse().unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 51);
    drop(silent);
}

#[tokio::test]
async fn admission_precedes_reads_and_excess_handshakes_close_immediately() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.trusted_proxies.push(IP);
    settings.max_concurrent_handshakes = 1;
    settings.connection.handshake_timeout = Duration::from_secs(5);
    let calls = Arc::new(AtomicUsize::new(0));
    let admitted = calls.clone();
    settings.admission = Some(Arc::new(move |stage, peer| {
        if stage == AdmissionStage::ForwardedClient {
            return Ok(None);
        }
        assert_eq!(stage, AdmissionStage::TcpPeer { trusted_proxy: true });
        assert_eq!(peer.transport, peer.client);
        let call = admitted.fetch_add(1, Ordering::Relaxed);
        if call == 0 {
            Err(AdmissionRejected)
        } else {
            Ok(None)
        }
    }));
    let listener = Listener::bind(settings).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut blocked = TcpStream::connect(addr).await.unwrap();
    let mut byte = [0];
    assert!(matches!(
        within(listener.accept()).await,
        Err(ConnectError::Admission(_))
    ));
    assert_eq!(within(blocked.read(&mut byte)).await.unwrap(), 0);

    let slow = TcpStream::connect(addr).await.unwrap();
    within(async {
        while calls.load(Ordering::Relaxed) < 2 {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    let mut excess = TcpStream::connect(addr).await.unwrap();
    assert_eq!(
        timeout(Duration::from_millis(500), excess.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert!(matches!(
        within(listener.accept()).await,
        Err(ConnectError::HandshakeLimit)
    ));

    drop(slow);
    assert!(matches!(
        within(listener.accept()).await,
        Err(ConnectError::Proxy(ProxyError::Truncated))
    ));
    let (incoming, _peer) = raw_peer(&listener, &identity, &ipv4_header(), None).await;
    assert_eq!(incoming.peer.client, "192.0.2.1:4660".parse().unwrap());
}

#[tokio::test]
async fn refused_forwarded_client_is_closed_before_tls() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.trusted_proxies.push(IP);
    let (report, mut checks) = tokio::sync::mpsc::channel(2);
    settings.admission = Some(Arc::new(move |stage, peer| {
        report.try_send((stage, peer)).unwrap();
        match stage {
            AdmissionStage::TcpPeer { trusted_proxy: true } => Ok(None),
            AdmissionStage::ForwardedClient => Err(AdmissionRejected),
            other => panic!("unexpected admission stage {other:?}"),
        }
    }));
    let listener = Listener::bind(settings).await.unwrap();
    let mut proxy = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    let (stage, immediate) = within(checks.recv()).await.unwrap();
    assert_eq!(stage, AdmissionStage::TcpPeer { trusted_proxy: true });
    assert_eq!(immediate.client, proxy.local_addr().unwrap());
    assert_eq!(immediate.transport, immediate.client);
    let header = ipv6_proxy_header("::ffff:192.0.2.1".parse().unwrap());
    proxy.write_all(&header).await.unwrap();

    let (stage, forwarded) = within(checks.recv()).await.unwrap();
    assert_eq!(stage, AdmissionStage::ForwardedClient);
    assert_eq!(forwarded.client, "192.0.2.1:4660".parse().unwrap());
    assert_eq!(forwarded.transport, immediate.client);
    assert!(matches!(
        within(listener.accept()).await,
        Err(ConnectError::Admission(_))
    ));
    assert_eq!(
        timeout(Duration::from_millis(500), proxy.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn delivery_overflow_sends_disconnect_and_rate_limits_warnings() {
    let (log, _guard) = capture();
    let identity = certificate();
    let mut settings = config(&identity);
    settings.max_concurrent_handshakes = 1;
    settings.connection.ping_after = Duration::from_millis(30);
    let listener = Listener::bind(settings).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut queued = within(raw_tls(TcpStream::connect(addr).await.unwrap(), &identity)).await;
    // Waiting for Ping proves the first connection finished establishment.
    assert!(matches!(read_raw(&mut queued).await.1, ServerMessage::Ping(_)));
    for _ in 0..2 {
        let mut overflow = within(raw_tls(TcpStream::connect(addr).await.unwrap(), &identity)).await;
        raw_disconnect(&mut overflow, DisconnectReason::Other).await;
        assert_eq!(within(overflow.read(&mut [0])).await.unwrap(), 0);
        tokio::task::yield_now().await;
    }

    let incoming = within(listener.accept()).await.unwrap();
    assert_eq!(incoming.peer.transport, queued.get_ref().0.local_addr().unwrap());
    let bytes = log.bytes();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert_eq!(text.matches("transport delivery queue full").count(), 1, "{text}");
}

#[tokio::test]
async fn dropping_listener_cancels_inflight_prefaces() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.trusted_proxies.push(IP);
    let (admitted, mut admission) = tokio::sync::mpsc::channel(1);
    settings.admission = Some(Arc::new(move |_, _| {
        admitted.try_send(()).unwrap();
        Ok(None)
    }));
    let listener = Listener::bind(settings).await.unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    assert_eq!(within(admission.recv()).await, Some(()));
    drop(listener);
    assert_eq!(
        timeout(Duration::from_millis(500), peer.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn close_after_flush_delivers_login_fail_before_disconnect() {
    let identity = certificate();
    let listener = Listener::bind(config(&identity)).await.unwrap();
    let (incoming, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let (server, mut inbound) = incoming.split();
    let reply = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    assert_eq!(server.try_send(reply.clone()).unwrap(), SendOutcome::Queued);
    assert!(server.close_after_flush(DisconnectReason::Kicked));
    assert!(
        matches!(server.try_send(reply.clone()), Err(TrySendError::Closed(original)) if *original == reply)
    );
    assert_eq!(read_raw(&mut peer).await.1, reply);
    raw_disconnect(&mut peer, DisconnectReason::Kicked).await;
    assert_eq!(closed(&mut inbound).await, DisconnectReason::Kicked);
}

#[tokio::test]
async fn application_stall_uses_its_own_deadline_and_logs_other() {
    let (log, _guard) = capture();
    let identity = certificate();
    let mut settings = config(&identity);
    settings.connection.idle_timeout = Duration::from_millis(100);
    settings.connection.inbound_capacity = 1;
    settings.connection.application_stall_timeout = Duration::from_millis(300);
    let listener = Listener::bind(settings).await.unwrap();
    let (incoming, mut peer) = raw_peer(&listener, &identity, &[], None).await;
    let peer_field = format!("peer={}", incoming.peer.client);
    let (_, mut inbound) = incoming.split();
    send_raw(&mut peer, hello()).await;
    send_raw(&mut peer, hello()).await;
    raw_disconnect(&mut peer, DisconnectReason::Other).await;
    assert!(matches!(inbound.recv().await, Some(Event::Message(message)) if message == hello()));
    assert_eq!(closed(&mut inbound).await, DisconnectReason::Other);
    let bytes = log.bytes();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(
        text.lines()
            .any(|line| line.contains(&peer_field) && line.contains("application stalled"))
    );
}

#[test]
fn proxy_parser_canonicalizes_ipv4_mapped_ipv6() {
    let bytes = ipv6_proxy_header("::ffff:192.0.2.1".parse().unwrap());
    assert_eq!(parse_v2(&bytes), Ok(("192.0.2.1:4660".parse().unwrap(), 52)));
}

fn ipv6_proxy_header(source: std::net::Ipv6Addr) -> Vec<u8> {
    let mut bytes = SIGNATURE.to_vec();
    bytes.extend_from_slice(&[0x21, 0x21, 0, 36]);
    bytes.extend_from_slice(&source.octets());
    bytes.extend_from_slice(&[0; 16]);
    bytes.extend_from_slice(&[0x12, 0x34, 0, 1]);
    bytes
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn canonical_addresses_reach_admission_and_the_established_connection() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.addr = "[::ffff:127.0.0.1]:0".parse().unwrap();
    settings.trusted_proxies.push(IP);
    let (report, mut admission) = tokio::sync::mpsc::channel(2);
    settings.admission = Some(Arc::new(move |stage, peer| {
        report.try_send((stage, peer)).unwrap();
        Ok(None)
    }));
    let listener = Listener::bind(settings).await.unwrap();
    let header = ipv6_proxy_header("::ffff:192.0.2.1".parse().unwrap());
    let (incoming, _peer) = raw_peer(&listener, &identity, &header, None).await;
    let (stage, admitted) = within(admission.recv()).await.unwrap();
    assert_eq!(stage, AdmissionStage::TcpPeer { trusted_proxy: true });
    assert_eq!(admitted.client.ip(), IP);
    assert_eq!(admitted.client, admitted.transport);
    assert_eq!(incoming.peer.transport, admitted.transport);
    assert_eq!(incoming.peer.client, "192.0.2.1:4660".parse().unwrap());
    assert_eq!(
        within(admission.recv()).await,
        Some((AdmissionStage::ForwardedClient, incoming.peer))
    );
}

#[tokio::test]
async fn trusted_proxy_local_closes_quietly_without_an_accept_result() {
    let (log, _guard) = capture();
    let identity = certificate();
    let mut settings = config(&identity);
    settings.trusted_proxies.push(IP);
    let listener = Listener::bind(settings).await.unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    let peer_field = format!("peer={}", peer.local_addr().unwrap());
    let mut local = SIGNATURE.to_vec();
    local.extend_from_slice(&[0x20, 0xff, 0, 2, 0xaa, 0xbb]);
    assert_eq!(parse_v2_command(&local), Ok((ProxyCommand::Local, 18)));
    assert_eq!(parse_v2_command(&local[..17]), Err(ProxyError::Truncated));
    peer.write_all(&local).await.unwrap();
    assert_eq!(within(peer.read(&mut [0])).await.unwrap(), 0);
    assert!(
        timeout(Duration::from_millis(40), listener.accept())
            .await
            .is_err()
    );
    // The only line naming the peer is one a task of this runtime writes for it now: the needle matches this
    // capture's lines, and the quiet close wrote none.
    let client = peer.local_addr().unwrap();
    tokio::spawn(async move { tracing::warn!(peer = %client, "capture probe") })
        .await
        .unwrap();
    let bytes = log.bytes();
    let text = std::str::from_utf8(&bytes).unwrap();
    let lines: Vec<_> = text.lines().filter(|line| line.contains(&peer_field)).collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(lines[0].contains("capture probe"), "{text}");
}

#[cfg(feature = "dev-plaintext")]
#[tokio::test]
async fn dev_plaintext_enforces_loopback_and_refuses_forwarded_nonloopback() {
    let tls = ServerTls::dev_plaintext();
    let nonloopback = "0.0.0.0:0".parse().unwrap();
    assert!(matches!(
        Listener::bind(ListenerConfig::new(nonloopback, tls.clone())).await,
        Err(ConnectError::LoopbackRequired)
    ));
    assert!(matches!(
        connect("192.0.2.1:1".parse().unwrap(), HOST, ClientTls::dev_plaintext()).await,
        Err(ConnectError::LoopbackRequired)
    ));
    let options = ConnectionConfig {
        local_bind: Some(nonloopback),
        ..ConnectionConfig::default()
    };
    assert!(matches!(
        connect_with_config((IP, 1).into(), HOST, ClientTls::dev_plaintext(), options).await,
        Err(ConnectError::LoopbackRequired)
    ));

    let mut settings = ListenerConfig::new(SocketAddr::new(IP, 0), tls.clone());
    settings.trusted_proxies.push(IP);
    let listener = Listener::bind(settings).await.unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    peer.write_all(&ipv4_header()).await.unwrap();
    assert!(matches!(
        listener.accept().await,
        Err(ConnectError::LoopbackRequired)
    ));

    let listener = Listener::bind(ListenerConfig::new(SocketAddr::new(IP, 0), tls))
        .await
        .unwrap();
    let mut unlisted = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    unlisted.write_all(&ipv4_header()).await.unwrap();
    let (_, mut inbound) = listener.accept().await.unwrap().split();
    assert_eq!(closed(&mut inbound).await, DisconnectReason::ProtocolError);

    let (server, client) = tokio::join!(
        listener.accept(),
        connect(listener.local_addr().unwrap(), HOST, ClientTls::dev_plaintext())
    );
    let (_, mut server_in) = server.unwrap().split();
    let (client, _client_in) = client.unwrap().split();
    client.try_send(hello()).unwrap();
    assert!(matches!(within(server_in.recv()).await, Some(Event::Message(message)) if message == hello()));
}

/// What a client that does not wait for answers sends after its `Hello`.
fn pipelined_login() -> Vec<u8> {
    let message = ClientMessage::Login(Login {
        account: "Pipelined".into(),
        password: "pipelined password".into(),
    });
    FrameWriter::new(Direction::ClientToServer, 4096)
        .write(message.id(), &message.encode(0).unwrap())
        .unwrap()
}

/// The server's side of a refused `Hello`: `HelloReject { maintenance }`, then the close.
async fn refuse_hello(incoming: Incoming) -> Inbound<ClientMessage> {
    let (server, mut inbound) = incoming.split();
    assert!(matches!(
        within(inbound.recv()).await,
        Some(Event::Message(ClientMessage::Hello(_)))
    ));
    server
        .try_send(ServerMessage::HelloReject(HelloReject {
            reason: HelloRejectReason::Maintenance,
            min_client_build: None,
        }))
        .unwrap();
    assert!(server.close_after_flush(DisconnectReason::Maintenance));
    inbound
}

/// The three ways a round of the test below meets the server.
#[derive(Debug, Clone, Copy)]
enum Round {
    /// A direct connection.
    Direct,
    /// Through a listed PROXY v2 forwarder (NET-005).
    Forwarded,
    /// Direct, with a small receive buffer, behind replies the client has not read yet: when the
    /// server lets go, the end of what it sent, the reason with it, is still in its send queue.
    BehindReplies,
}

/// NET-033 (Q-1693), over loopback TLS: a client that keeps sending after the server's
/// `HelloReject` still reads the reject and the `Disconnect` reason, because the server drains
/// what it sends instead of closing a connection with unread bytes, which resets it and drops
/// what the server had not sent yet. Fifty rounds of each kind, as this was intermittent before
/// the drain.
#[tokio::test]
async fn net_033_a_client_that_sends_after_hello_reject_still_reads_the_reject_and_the_reason() {
    let identity = certificate();
    // The reason is written within the close's own time limit, generous here for loaded runs.
    let settings = || {
        let mut settings = config(&identity);
        settings.connection.disconnect_timeout = Duration::from_secs(5);
        settings
    };
    let direct = Listener::bind(settings()).await.unwrap();
    let mut forwarding = settings();
    forwarding.trusted_proxies.push(IP);
    let forwarded = Listener::bind(forwarding).await.unwrap();
    let mut uncompressed = settings();
    uncompressed.connection.compression_threshold = usize::MAX;
    let replies = Listener::bind(uncompressed).await.unwrap();
    let header = ipv4_header();
    let reject = ServerMessage::HelloReject(HelloReject {
        reason: HelloRejectReason::Maintenance,
        min_client_build: None,
    });
    let more = pipelined_login().repeat(16);
    for round in 0..150 {
        let kind = [Round::Direct, Round::Forwarded, Round::BehindReplies][round % 3];
        let (incoming, mut peer) = match kind {
            Round::Direct => raw_peer(&direct, &identity, &[], None).await,
            Round::Forwarded => raw_peer(&forwarded, &identity, &header, None).await,
            Round::BehindReplies => raw_peer(&replies, &identity, &[], Some(4096)).await,
        };
        send_raw(&mut peer, hello()).await;
        let (server, mut inbound) = incoming.split();
        assert!(matches!(
            within(inbound.recv()).await,
            Some(Event::Message(ClientMessage::Hello(_)))
        ));
        let mut expected = Vec::new();
        if let Round::BehindReplies = kind {
            expected.resize(6, server_list(10));
        }
        expected.push(reject.clone());
        for message in &expected {
            server.try_send(message.clone()).unwrap();
        }
        assert!(server.close_after_flush(DisconnectReason::Maintenance));
        if let Round::BehindReplies = kind {
            // The server has written everything and let go before the client sends more.
            assert_eq!(closed(&mut inbound).await, DisconnectReason::Maintenance);
        }
        // More frames, written while the reject is on its way or after the server let go.
        let _ = peer.write_all(&more).await;
        let _ = peer.flush().await;
        for message in &expected {
            assert_eq!(&read_raw(&mut peer).await.1, message, "round {round} ({kind:?})");
        }
        let _ = peer.write_all(&more).await;
        let _ = peer.flush().await;
        raw_disconnect(&mut peer, DisconnectReason::Maintenance).await;
        if !matches!(kind, Round::BehindReplies) {
            assert_eq!(closed(&mut inbound).await, DisconnectReason::Maintenance);
        }
    }
}

/// How long a peer that keeps sending may take to see the server close, beyond the drain's own
/// bound: generous, as the suite runs on loaded machines. The exact bounds are checked on Tokio's
/// paused clock (`cs-net` unit tests `net_033_*`).
const DRAIN_MARGIN: Duration = Duration::from_secs(10);

/// Writes `chunk` every `every` until the server's close refuses a write; returns how long that
/// took.
async fn send_until_refused(peer: &mut TlsStream<TcpStream>, chunk: &[u8], every: Duration) -> Duration {
    let started = Instant::now();
    timeout(CLOSE_DRAIN_TIME + DRAIN_MARGIN, async {
        loop {
            if peer.write_all(chunk).await.is_err() || peer.flush().await.is_err() {
                return;
            }
            if !every.is_zero() {
                sleep(every).await;
            }
        }
    })
    .await
    .expect("the server kept a draining connection open past its bound");
    started.elapsed()
}

/// NET-033 (Q-1693): a peer that keeps sending after the reason is closed within the drain's
/// bound: at 64 KiB when it sends fast, at 1 s when it trickles.
#[tokio::test]
async fn net_033_a_peer_that_keeps_sending_is_closed_at_64_kib_or_1_s() {
    let identity = certificate();
    let mut settings = config(&identity);
    settings.connection.disconnect_timeout = Duration::from_secs(5);
    let listener = Listener::bind(settings).await.unwrap();
    for (chunk, every) in [
        (vec![0x5a; 4096], Duration::ZERO),
        (pipelined_login(), Duration::from_millis(50)),
    ] {
        let (incoming, mut peer) = raw_peer(&listener, &identity, &[], None).await;
        send_raw(&mut peer, hello()).await;
        let mut inbound = refuse_hello(incoming).await;
        let _ = read_raw(&mut peer).await;
        raw_disconnect(&mut peer, DisconnectReason::Maintenance).await;
        assert_eq!(within(peer.read(&mut [0])).await.unwrap(), 0);
        assert_eq!(closed(&mut inbound).await, DisconnectReason::Maintenance);
        let took = send_until_refused(&mut peer, &chunk, every).await;
        assert!(took <= CLOSE_DRAIN_TIME + DRAIN_MARGIN, "{took:?}");
    }
}
