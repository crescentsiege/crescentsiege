//! Spec 45 connection limits over loopback (T-LIM-01) and their state bounds.
//! Client sockets bind to distinct 127.0.0.0/8 addresses to act as distinct IPs.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use cs_net::limits::{Limits, LimitsConfig, ManualClock, Refusal, chain};
use cs_net::{
    AdmissionRejected, AdmissionStage, ConnectError, DisconnectReason, Event, Inbound, Incoming, Listener,
    ListenerConfig, PeerAddresses, PreDecodeDecision, PreDecodeHook, ServerTls,
};
use cs_proto::{
    ClientMessage, Direction, Disconnect, FrameReader, FrameWriter, Hello, LoginFail, LoginFailReason,
    MessageClass, PROTOCOL_VERSION, Platform, Role, ServerListRequest, ServerMessage,
};
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};
use tokio_rustls::{TlsConnector, client::TlsStream};

#[path = "common/log_capture.rs"]
mod log_capture;

use log_capture::{Log, capture};

const HOST: &str = "crescent.test";
const SIGNATURE: &[u8] = b"\r\n\r\n\0\r\nQUIT\n";
const BOUND: Duration = Duration::from_secs(5);

type Identity = CertifiedKey<rcgen::KeyPair>;

fn certificate() -> Identity {
    generate_simple_self_signed(vec![HOST.to_owned()]).unwrap()
}

fn listener_config(identity: &Identity) -> ListenerConfig {
    let pkcs8 = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let tls = ServerTls::from_der(vec![identity.cert.der().clone()], PrivateKeyDer::from(pkcs8)).unwrap();
    ListenerConfig::new(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), tls)
}

async fn within<T>(op: impl Future<Output = T>) -> T {
    timeout(BOUND, op).await.expect("loopback operation timed out")
}

/// A listener whose established connections are kept alive by a background
/// task until handed to the test, and whose establishment errors are counted.
struct Server {
    addr: SocketAddr,
    identity: Identity,
    established: mpsc::UnboundedReceiver<Incoming>,
    refused: mpsc::UnboundedReceiver<ConnectError>,
    limits: Limits,
    _task: tokio::task::JoinHandle<()>,
}

async fn server(config: LimitsConfig, clock: &ManualClock, proxies: Vec<IpAddr>) -> Server {
    let identity = certificate();
    let limits = Limits::with_clock(config, Arc::new(clock.clone())).unwrap();
    let mut settings = listener_config(&identity);
    limits.install(&mut settings);
    settings.trusted_proxies = proxies;
    let listener = Listener::bind(settings).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (deliver, established) = mpsc::unbounded_channel();
    let (report, refused) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok(incoming) => {
                    let _ = deliver.send(incoming);
                }
                Err(error) => {
                    let _ = report.send(error);
                }
            }
        }
    });
    Server {
        addr,
        identity,
        established,
        refused,
        limits,
        _task: task,
    }
}

impl Server {
    /// Connect from a source address, optionally with a PROXY preface, and complete TLS.
    async fn connect(&self, source: Ipv4Addr, preface: &[u8]) -> Option<TlsStream<TcpStream>> {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::from((source, 0))).unwrap();
        let mut stream = within(socket.connect(self.addr)).await.unwrap();
        if !preface.is_empty() && stream.write_all(preface).await.is_err() {
            return None;
        }
        within(tls(stream, &self.identity)).await
    }

    async fn next_incoming(&mut self) -> Incoming {
        within(self.established.recv()).await.unwrap()
    }

    async fn next_refusal(&mut self) -> ConnectError {
        within(self.refused.recv()).await.unwrap()
    }

    async fn wait_for_connections(&self, expected: u32) {
        within(async {
            while self.limits.stats().connections != expected {
                sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
    }
}

async fn tls(socket: TcpStream, identity: &Identity) -> Option<TlsStream<TcpStream>> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(identity.cert.der().clone()).unwrap();
    let config =
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from(HOST).unwrap(), socket)
        .await
        .ok()
}

fn proxy_header(source: Ipv4Addr) -> Vec<u8> {
    let mut bytes = SIGNATURE.to_vec();
    bytes.extend_from_slice(&[0x21, 0x11, 0, 12]);
    bytes.extend_from_slice(&source.octets());
    bytes.extend_from_slice(&[127, 0, 0, 1, 0x12, 0x34, 0, 1]);
    bytes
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

fn reply() -> ServerMessage {
    ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    })
}

async fn send_raw(stream: &mut TlsStream<TcpStream>, message: &ClientMessage) {
    let frame = FrameWriter::new(Direction::ClientToServer, 4096)
        .write(message.id(), &message.encode(0).unwrap())
        .unwrap();
    stream.write_all(&frame).await.unwrap();
    stream.flush().await.unwrap();
}

async fn read_raw(stream: &mut TlsStream<TcpStream>) -> ServerMessage {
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
        ServerMessage::decode(frame.id, &frame.body, 0).unwrap()
    })
    .await
}

async fn next_message(inbound: &mut Inbound<ClientMessage>) -> ClientMessage {
    match within(inbound.recv()).await {
        Some(Event::Message(message)) => message,
        other => panic!("expected a message, got {other:?}"),
    }
}

/// A well-behaved client: connects from `source`, says hello and reads a reply.
async fn plays(server: &mut Server, source: Ipv4Addr) {
    let mut client = server
        .connect(source, &[])
        .await
        .expect("well-behaved client refused");
    let incoming = server.next_incoming().await;
    assert_eq!(incoming.peer.client.ip(), IpAddr::V4(source));
    let (handle, mut inbound) = incoming.split();
    send_raw(&mut client, &hello()).await;
    assert_eq!(next_message(&mut inbound).await, hello());
    handle.try_send(reply()).unwrap();
    assert_eq!(read_raw(&mut client).await, reply());
}

fn v4(last: u8) -> Ipv4Addr {
    Ipv4Addr::new(127, 0, 0, last)
}

#[tokio::test]
async fn t_lim_01_flood_from_one_address_is_cut_while_another_address_plays() {
    let clock = ManualClock::new();
    let mut server = server(LimitsConfig::default(), &clock, Vec::new()).await;
    let flooder = v4(2);

    // LIM-001: five concurrent connections, the sixth is closed before TLS.
    let mut held = Vec::new();
    for _ in 0..5 {
        let client = server
            .connect(flooder, &[])
            .await
            .expect("within the per-address limit");
        held.push((client, server.next_incoming().await));
    }
    for _ in 0..3 {
        assert!(server.connect(flooder, &[]).await.is_none());
    }
    // The listener forwards only the first refusal of the minute to `accept`.
    assert!(matches!(server.next_refusal().await, ConnectError::Admission(_)));
    sleep(Duration::from_millis(50)).await;
    assert!(server.refused.try_recv().is_err());
    assert_eq!(server.limits.stats().connections, 5);

    // Another address still connects and exchanges messages during the flood.
    plays(&mut server, v4(3)).await;

    // Closing connections releases the concurrent count, but not the per-minute count:
    // ten admitted connections per minute, refusals not included.
    held.clear();
    server.wait_for_connections(0).await;
    for _ in 0..5 {
        let client = server
            .connect(flooder, &[])
            .await
            .expect("within the per-minute limit");
        held.push((client, server.next_incoming().await));
    }
    held.clear();
    server.wait_for_connections(0).await;
    assert!(server.connect(flooder, &[]).await.is_none());

    // A minute later the address may connect again.
    clock.advance(Duration::from_secs(60));
    assert!(server.connect(flooder, &[]).await.is_some());
    server.next_incoming().await;
}

#[tokio::test]
async fn t_lim_01_flood_from_many_addresses_is_cut_per_address_and_server_wide() {
    let clock = ManualClock::new();
    let mut server = server(LimitsConfig::default(), &clock, Vec::new()).await;
    let mut held = Vec::new();
    let mut refused = 0;
    for last in 10..18 {
        for _ in 0..7 {
            match server.connect(v4(last), &[]).await {
                Some(client) => held.push((client, server.next_incoming().await)),
                None => refused += 1,
            }
        }
    }
    assert_eq!(held.len(), 8 * 5);
    assert_eq!(refused, 8 * 2);
    assert_eq!(server.limits.stats().connections, 40);
    plays(&mut server, v4(100)).await;
    drop(held);
    server.wait_for_connections(0).await;

    // LIM-002: the server-wide limit, here lowered to 20.
    let config = LimitsConfig {
        max_connections: 20,
        ..LimitsConfig::default()
    };
    let mut server = self::server(config, &clock, Vec::new()).await;
    let mut held = Vec::new();
    for last in 20..30 {
        for _ in 0..3 {
            if let Some(client) = server.connect(v4(last), &[]).await {
                held.push((client, server.next_incoming().await));
            }
        }
    }
    assert_eq!(held.len(), 20);
    assert_eq!(server.limits.stats().connections, 20);
    assert!(server.connect(v4(101), &[]).await.is_none());
    // Once the flood's connections close, a well-behaved client connects and plays.
    drop(held);
    server.wait_for_connections(0).await;
    plays(&mut server, v4(101)).await;
}

#[tokio::test]
async fn t_lim_01_forwarded_addresses_are_limited_and_the_listed_proxy_is_not() {
    let clock = ManualClock::new();
    let proxy = v4(1);
    let mut server = server(LimitsConfig::default(), &clock, vec![IpAddr::V4(proxy)]).await;
    let forwarded = Ipv4Addr::new(192, 0, 2, 1);
    let mut held = Vec::new();
    for _ in 0..5 {
        let client = server
            .connect(proxy, &proxy_header(forwarded))
            .await
            .expect("within the forwarded address's limit");
        let incoming = server.next_incoming().await;
        assert_eq!(incoming.peer.client.ip(), IpAddr::V4(forwarded));
        held.push((client, incoming));
    }
    assert!(server.connect(proxy, &proxy_header(forwarded)).await.is_none());
    assert!(matches!(server.next_refusal().await, ConnectError::Admission(_)));
    // Other clients behind the same proxy are not throttled with it: the proxy
    // address now carries ten connections.
    for last in 2..=3 {
        for _ in 0..5 {
            let source = Ipv4Addr::new(192, 0, 2, last);
            let client = server
                .connect(proxy, &proxy_header(source))
                .await
                .expect("other client");
            held.push((client, server.next_incoming().await));
        }
    }
    assert_eq!(server.limits.stats().connections, 15);
    assert!(!server.limits.is_blocked(IpAddr::V4(proxy)));
    drop(held);
    server.wait_for_connections(0).await;
}

#[tokio::test]
async fn t_lim_03_block_list_refuses_listed_addresses_before_tls() {
    let path = std::env::temp_dir().join(format!("cs-net-limits-loopback-{}.txt", std::process::id()));
    std::fs::write(&path, "127.0.0.5\n127.0.1.0/24\n").unwrap();
    let config = LimitsConfig {
        blocklist_file: Some(path.clone()),
        ..LimitsConfig::default()
    };
    let clock = ManualClock::new();
    let mut server = server(config, &clock, Vec::new()).await;
    assert!(server.connect(v4(5), &[]).await.is_none());
    assert!(matches!(server.next_refusal().await, ConnectError::Admission(_)));
    assert!(server.connect(Ipv4Addr::new(127, 0, 1, 9), &[]).await.is_none());
    plays(&mut server, v4(6)).await;
    std::fs::remove_file(&path).unwrap();
}

#[tokio::test]
async fn t_lim_02_limiter_hook_drops_excess_and_disconnects_a_flood() {
    let clock = ManualClock::new();
    let config = LimitsConfig {
        rate_other_per_sec: 1,
        rate_other_burst: 2,
        ..LimitsConfig::default()
    };
    // 5 × (10 × 1 + 2) = 60 messages within 10 s are allowed; the 61st disconnects.
    let mut server = server(config, &clock, Vec::new()).await;
    let mut client = server.connect(v4(7), &[]).await.unwrap();
    let incoming = server.next_incoming().await;
    let limiter = server.limits.message_limiter(incoming.peer);
    let counters = limiter.counters();
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = seen.clone();
    let (handle, mut inbound) = incoming.split_with(chain([
        limiter.into_hook(),
        Box::new(move |_, _| {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            PreDecodeDecision::Accept
        }) as PreDecodeHook,
    ]));
    let request = ClientMessage::ServerListRequest(ServerListRequest {});
    for _ in 0..3 {
        send_raw(&mut client, &request).await;
    }
    send_raw(&mut client, &hello()).await;
    assert_eq!(next_message(&mut inbound).await, request);
    assert_eq!(next_message(&mut inbound).await, request);
    // The third request and the hello are dropped before decoding.
    within(async {
        while handle.stats().pre_decode_dropped < 2 {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    // The next message arrives once a token refills.
    clock.advance(Duration::from_secs(1));
    send_raw(&mut client, &hello()).await;
    let next = next_message(&mut inbound).await;
    assert_eq!(next, hello());
    assert_eq!(counters.dropped(MessageClass::Other), 2);
    assert_eq!(handle.stats().pre_decode_dropped, 2);
    assert_eq!(seen.load(std::sync::atomic::Ordering::Relaxed), 3);

    // 5 messages so far, all within one window; 55 more reach the threshold
    // and one more exceeds it.
    for _ in 0..56 {
        send_raw(&mut client, &request).await;
    }
    assert_eq!(
        read_raw(&mut client).await,
        ServerMessage::Disconnect(Disconnect {
            reason: DisconnectReason::ProtocolError,
            detail: None,
        })
    );
    loop {
        match within(inbound.recv()).await {
            Some(Event::Message(_)) => {}
            Some(Event::Closed { reason }) => {
                assert_eq!(reason, DisconnectReason::ProtocolError);
                break;
            }
            None => panic!("closed without a reason"),
        }
    }
}

#[test]
fn limits_state_stays_within_its_cap_under_a_flood_from_many_addresses() {
    let clock = ManualClock::new();
    let config = LimitsConfig {
        max_connections: 100,
        max_tracked_addresses: 1000,
        ..LimitsConfig::default()
    };
    let limits = Limits::with_clock(config, Arc::new(clock.clone())).unwrap();
    let peer = |ip: IpAddr| {
        let addr = SocketAddr::new(ip, 4000);
        PeerAddresses {
            client: addr,
            transport: addr,
        }
    };
    let stage = AdmissionStage::TcpPeer { trusted_proxy: false };
    // Distinct /64s, since IPv6 is counted per /64.
    let live_address = |n: u16| IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, n, 0, 0, 0, 1));
    // Fifty long-lived connections from distinct addresses.
    let live: Vec<_> = (0..50)
        .map(|n| limits.admit(stage, peer(live_address(n))).unwrap())
        .collect();
    for n in 0..20_000u32 {
        let ip = IpAddr::V6(Ipv6Addr::from(
            (0x2001_0db8_0002_u128 << 80) | (u128::from(n) << 64),
        ));
        let guard = limits.admit(stage, peer(ip)).unwrap();
        drop(guard);
        limits.report(ip, cs_net::limits::Violation::MessagesDropped(1));
        if n % 1000 == 0 {
            clock.advance(Duration::from_millis(1));
        }
        assert!(limits.stats().tracked_addresses <= 1000);
    }
    let stats = limits.stats();
    assert_eq!(stats.connections, 50);
    assert!(stats.evicted_addresses >= 19_000, "{stats:?}");
    // Live addresses are never evicted: their per-address count still applies.
    let extra: Vec<_> = (0..4)
        .map(|_| limits.admit(stage, peer(live_address(0))).unwrap())
        .collect();
    assert_eq!(
        limits.admit(stage, peer(live_address(0))).unwrap_err(),
        Refusal::TooManyConnections
    );
    // Idle entries expire once every window they could matter for has passed.
    clock.advance(Duration::from_secs(600));
    limits.maintain();
    assert_eq!(limits.stats().tracked_addresses, 50);
    drop(live);
    assert_eq!(limits.stats().connections, 4);
    drop(extra);
    assert_eq!(limits.stats().connections, 0);
    clock.advance(Duration::from_secs(600));
    limits.maintain();
    assert_eq!(limits.stats().tracked_addresses, 0);
}

#[test]
fn limits_config_names_match_the_server_limits_section() {
    // The server's `[limits]` keys are the field names of `LimitsConfig`.
    let source =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../cs-server/src/config.rs")).unwrap();
    let fields = format!("{:?}", LimitsConfig::default());
    let mut keys = 0;
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if line.trim() == "\"limits\"," {
            let key = lines
                .next()
                .unwrap()
                .trim()
                .trim_end_matches(',')
                .trim_matches('"');
            // Q-1402 renamed the chat bucket keys in the server config; the server maps them onto these fields.
            let field = match key {
                "chat_rate" => "rate_chat_per_sec",
                "chat_burst" => "rate_chat_burst",
                key => key,
            };
            assert!(
                fields.contains(&format!(" {field}: ")),
                "no LimitsConfig field for [limits] {key}"
            );
            keys += 1;
        }
    }
    assert!(keys >= 29, "found {keys} [limits] keys");
    LimitsConfig::default().validate().unwrap();
}

impl Log {
    fn lines(&self, needle: &str) -> Vec<String> {
        String::from_utf8(self.bytes().clone())
            .unwrap()
            .lines()
            .filter(|line| line.contains(needle))
            .map(str::to_owned)
            .collect()
    }
}

#[tokio::test]
async fn handshake_limit_refusals_do_not_use_per_address_slots() {
    let clock = ManualClock::new();
    let config = LimitsConfig {
        max_tls_handshakes: 1,
        ..LimitsConfig::default()
    };
    let mut server = server(config, &clock, Vec::new()).await;
    // A silent peer holds the only handshake permit.
    let slow = TcpSocket::new_v4().unwrap();
    slow.bind(SocketAddr::from((v4(40), 0))).unwrap();
    let slow = slow.connect(server.addr).await.unwrap();
    within(async {
        while server.limits.stats().connections != 1 {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    let caller = v4(41);
    for _ in 0..20 {
        assert!(server.connect(caller, &[]).await.is_none());
    }
    assert!(matches!(
        server.next_refusal().await,
        ConnectError::HandshakeLimit
    ));
    // None of those reached admission.
    assert_eq!(server.limits.stats().connections, 1);
    assert_eq!(server.limits.stats().tracked_addresses, 1);

    drop(slow);
    while !matches!(server.next_refusal().await, ConnectError::Tls(_)) {}
    // The failed handshake's task reports before it releases its permit; until it
    // does, attempts are refused at the handshake limit, which never reaches admission.
    let first = within(async {
        loop {
            if let Some(client) = server.connect(caller, &[]).await {
                return client;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let mut held = vec![(first, server.next_incoming().await)];
    // The caller still has all ten of its new connections for the minute, in two
    // batches of five concurrent ones.
    for batch in [4, 5] {
        for _ in 0..batch {
            let client = server
                .connect(caller, &[])
                .await
                .expect("per-minute slots intact");
            held.push((client, server.next_incoming().await));
        }
        held.clear();
        server.wait_for_connections(0).await;
    }
    assert!(server.connect(caller, &[]).await.is_none());
}

#[tokio::test]
async fn listener_forwards_one_refusal_per_minute_and_logs_one_line() {
    let (log, _guard) = capture();
    let identity = certificate();
    let mut settings = listener_config(&identity);
    settings.admission = Some(Arc::new(|_, _| Err(AdmissionRejected)));
    let listener = Listener::bind(settings).await.unwrap();
    let addr = listener.local_addr().unwrap();
    for _ in 0..30 {
        let mut socket = TcpStream::connect(addr).await.unwrap();
        assert_eq!(within(socket.read(&mut [0])).await.unwrap_or(0), 0);
    }
    assert!(matches!(
        within(listener.accept()).await,
        Err(ConnectError::Admission(_))
    ));
    assert!(
        timeout(Duration::from_millis(200), listener.accept())
            .await
            .is_err()
    );
    let lines = log.lines("transport refused connections");
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains("admission=1"), "{lines:#?}");
}

#[tokio::test]
async fn reader_rejections_are_logged_once_per_address_per_minute() {
    let (log, _guard) = capture();
    let clock = ManualClock::new();
    let mut server = server(LimitsConfig::default(), &clock, Vec::new()).await;
    let unknown = FrameWriter::new(Direction::ClientToServer, 4096)
        .write(0xFFFF, &[])
        .unwrap();
    for (source, attempts) in [(v4(90), 3), (v4(91), 1)] {
        for _ in 0..attempts {
            let mut client = server.connect(source, &[]).await.unwrap();
            let (_handle, mut inbound) = server.next_incoming().await.split();
            client.write_all(&unknown).await.unwrap();
            client.flush().await.unwrap();
            match within(inbound.recv()).await {
                Some(Event::Closed { reason }) => assert_eq!(reason, DisconnectReason::ProtocolError),
                other => panic!("expected a protocol error, got {other:?}"),
            }
        }
    }
    let rejected = log.lines("inbound frame rejected");
    for source in [v4(90), v4(91)] {
        let peer = format!("peer={source}:");
        let lines: Vec<_> = rejected.iter().filter(|line| line.contains(&peer)).collect();
        assert_eq!(lines.len(), 1, "{rejected:#?}");
        assert!(lines[0].contains("suppressed=0"));
    }
}
