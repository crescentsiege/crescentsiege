//! Spec 45 through a TCP forwarder (NET-005, Q-1658): every connection reaches the server's TLS
//! listener from one listed forwarder address (127.0.0.2) and starts with the forwarder's PROXY
//! v2 header, which names the player's own address (TEST-NET-2 and TEST-NET-3 sources). The
//! forwarder is stood in for by `cs_net::testing`: a real socket from the forwarder's address, the
//! header, then the client's TLS handshake, or raw bytes where a test stalls or writes frames no
//! client would.
//!
//! - T-LIM-01 (LIM-001, LIM-002): floods from one source and from many are cut at the per-source
//!   and the server-wide caps, while a well-behaved player behind the same forwarder logs in,
//!   enters the world and moves.
//! - LIM-003 (NET-031): slowloris on the TLS handshake, on the first frame and mid-frame is cut at
//!   its timeout and counts against its source (LIM-004 strikes, LIM-020 lines).
//! - LIM-010 (NET-011): an oversized length is refused at once; a frame dribbled a byte at a time
//!   or in many small fragments is bounded by the timeouts.
//! - ACC-003, ACC-004: login floods lock out by account and by the PROXY source, and do not starve
//!   another player's login or the zone ticks.
//! - LIM-004, LIM-011, LIM-020, NET-005: every limit keys on the PROXY source, never on the
//!   forwarder; a PROXY header from an address that is not listed is refused.
//!
//! The server-wide caps are scaled down through `[limits]` (2,000 connections to 12, 200 TLS
//! handshakes to 4) so that a test opens tens of sockets, not thousands.
#![allow(clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cs_bot::Bot;
use cs_net::limits::Limits;
use cs_net::{AdmissionStage, ClientTls, ConnectError, ConnectionConfig};
use cs_platform::log::{LogGuard, LogRingBuffer, LogSettings};
use cs_proto::{
    ClientMessage, Direction, DisconnectReason, EnterWorld, FrameReader, FrameWriter, Hello, LoginFailReason,
    MoveInput, MoveMode, PROTOCOL_VERSION, Ping, Platform, Posture, Role, ServerMessage, server_message_info,
};
use cs_server::server::Server;
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::limits_fixture::{HOST, PASSWORD, REALM, fixture_with_pin, seed};
use crate::waits::WAIT;

/// The listed forwarder (`proxy.trusted_addresses`): the TCP peer of every forwarded connection.
const FORWARDER: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
/// An address that is not listed.
const STRANGER: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 9);
const PROXY_TOML: &str = "[proxy]\ntrusted_addresses = ['127.0.0.2']\n";
/// The first bytes of a TLS record carrying a ClientHello, and nothing more.
const PARTIAL_HELLO: &[u8] = &[0x16, 0x03, 0x01, 0x00, 0xC8, 0x01];

/// A player's address as the forwarder's header names it.
fn source(last: u8) -> Ipv4Addr {
    Ipv4Addr::new(198, 51, 100, last)
}

/// A second block of player addresses.
fn other_source(last: u8) -> Ipv4Addr {
    Ipv4Addr::new(203, 0, 113, last)
}

/// The process-wide log ring, at `warn`, where the limits write their LIM-020 lines.
fn log() -> LogRingBuffer {
    static LOG: OnceLock<LogGuard> = OnceLock::new();
    LOG.get_or_init(|| {
        cs_platform::log::init(LogSettings {
            level: "warn".into(),
            console: false,
            ring_buffer_lines: 1 << 16,
            ..LogSettings::default()
        })
        .unwrap()
    })
    .ring_buffer()
}

/// LIM-020 lines of the limits for one address.
fn violation_lines(logs: &LogRingBuffer, address: Ipv4Addr) -> Vec<String> {
    let field = format!("address={address} ");
    logs.snapshot()
        .into_iter()
        .filter(|line| line.contains("limit violations") && line.contains(&field))
        .collect()
}

fn hello(role: Role) -> Hello {
    Hello {
        protocol: PROTOCOL_VERSION,
        client_build: "0.1.0".into(),
        platform: Platform::Linux,
        realm: REALM.into(),
        role,
        extensions: Vec::new(),
    }
}

/// A client frame as a raw byte string, encoded as before version negotiation (VER-004).
fn frame(message: &ClientMessage) -> Vec<u8> {
    FrameWriter::new(Direction::ClientToServer, 4096)
        .write(message.id(), &message.encode(0).unwrap())
        .unwrap()
}

/// The server's messages in `bytes` that this test can name: the frame IDs, and the reason of a
/// `Disconnect` if one was sent.
fn server_frames(bytes: &[u8]) -> (Vec<&'static str>, Option<DisconnectReason>) {
    let mut reader = FrameReader::new(Direction::ServerToClient, 1 << 20);
    let mut input = bytes;
    let mut names = Vec::new();
    let mut disconnect = None;
    while let Ok(Some(frame)) = reader.read(&mut input) {
        names.push(server_message_info(frame.id).map_or("unknown", |info| info.name));
        if let Ok(ServerMessage::Disconnect(message)) = ServerMessage::decode(frame.id, &frame.body, 0) {
            disconnect = Some(message.reason);
        }
    }
    (names, disconnect)
}

/// The message ID of `Login`.
fn login_id() -> u16 {
    ClientMessage::Login(cs_proto::Login {
        account: String::new(),
        password: String::new(),
    })
    .id()
}

/// Read one whole frame from the server; its message name. A test that writes raw frames waits
/// for `HelloOk` before its next frame, as a client does: until the session has taken `Hello`,
/// any other message is out of state (MSG-003) and closes the connection.
async fn next_frame_name<S: AsyncRead + Unpin>(stream: &mut S) -> &'static str {
    timeout(WAIT, async {
        let mut length = [0; 4];
        stream.read_exact(&mut length).await.unwrap();
        let mut bytes = length.to_vec();
        bytes.resize(4 + u32::from_le_bytes(length) as usize, 0);
        stream.read_exact(&mut bytes[4..]).await.unwrap();
        server_frames(&bytes).0.first().copied().unwrap()
    })
    .await
    .expect("the server sent no frame")
}

/// Read until the server closes; what it sent before closing.
async fn until_closed<S: AsyncRead + Unpin>(stream: &mut S) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    timeout(WAIT, async {
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            }
        }
    })
    .await
    .expect("the server never closed the connection");
    bytes
}

fn assert_between(elapsed: Duration, low: Duration, high: Duration, what: &str) {
    assert!(
        (low..=high).contains(&elapsed),
        "{what}: closed after {elapsed:?}, expected {low:?} to {high:?}"
    );
}

/// A server behind the forwarder, with the clients that reach it through the forwarder.
struct Realm {
    temp: TempDir,
    server: Server,
    addr: SocketAddr,
    tls: ClientTls,
    limits: Limits,
    next_port: AtomicU16,
}

/// What the realm's admission check saw: each stage, with the client address it was for.
type Admissions = Arc<Mutex<Vec<(AdmissionStage, SocketAddr)>>>;

impl Realm {
    async fn start(settings: &[&str], extra_toml: &str, accounts: &[&str]) -> Self {
        Self::start_watched(settings, extra_toml, accounts, None).await
    }

    /// As [`Self::start`]; `before_start` runs on the realm's folder once its configuration is
    /// written, and `admissions`, if any, records every admission the listeners make.
    async fn start_watched(
        settings: &[&str],
        extra_toml: &str,
        accounts: &[&str],
        admissions: Option<Admissions>,
    ) -> Self {
        let (temp, config, _bot_tls, pin) = fixture_with_pin(settings, &format!("{PROXY_TOML}{extra_toml}"));
        assert_eq!(config.trusted_proxies, [IpAddr::V4(FORWARDER)]);
        seed(&config, accounts);
        let check: Option<cs_net::AdmissionCheck> = admissions.map(|seen| {
            Arc::new(move |stage, peer: cs_net::PeerAddresses| {
                seen.lock().unwrap().push((stage, peer.client));
                Ok(None)
            }) as cs_net::AdmissionCheck
        });
        let server = Server::start_with_admission(config, check).await.unwrap();
        let addr = server.login_addr().unwrap();
        // World 1 shares the login listener, so every connection goes through the same forwarder.
        assert_eq!(server.world_addr(1), Some(addr));
        let limits = server.limits_for_test().unwrap();
        Self {
            temp,
            server,
            addr,
            tls: ClientTls::from_pins([pin.as_str()]).unwrap(),
            limits,
            next_port: AtomicU16::new(40_000),
        }
    }

    /// The forwarder's PROXY v2 header for a connection from the player at `source`, on a source
    /// port of its own.
    fn header(&self, source: Ipv4Addr) -> Vec<u8> {
        let IpAddr::V4(destination) = self.addr.ip() else {
            panic!("the realm listens on IPv4 loopback");
        };
        let port = self.next_port.fetch_add(1, Ordering::Relaxed);
        let mut bytes = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
        bytes.extend_from_slice(&[0x21, 0x11, 0, 12]);
        bytes.extend_from_slice(&source.octets());
        bytes.extend_from_slice(&destination.octets());
        bytes.extend_from_slice(&port.to_be_bytes());
        bytes.extend_from_slice(&self.addr.port().to_be_bytes());
        bytes
    }

    /// A client connection from `from` that writes `preface` before its TLS handshake.
    async fn connect_with(&self, from: Ipv4Addr, preface: &[u8]) -> Result<Bot, ConnectError> {
        let config = ConnectionConfig {
            local_bind: Some(SocketAddr::from((from, 0))),
            ..ConnectionConfig::default()
        };
        timeout(
            WAIT,
            cs_net::testing::connect_with_preface(self.addr, HOST, self.tls.clone(), config, preface),
        )
        .await
        .expect("the server neither finished nor refused the handshake")
        .map(Bot::from_connection)
    }

    /// The player at `source`, through the forwarder.
    async fn connect(&self, source: Ipv4Addr) -> Result<Bot, ConnectError> {
        self.connect_with(FORWARDER, &self.header(source)).await
    }

    /// The player at `source` is closed after accept, before TLS.
    async fn refused(&self, source: Ipv4Addr) {
        let result = self.connect(source).await;
        assert!(
            matches!(result, Err(ConnectError::Tls(_) | ConnectError::Io(_))),
            "expected {source} to be refused before TLS, got {:?}",
            result.map(|_| ())
        );
    }

    /// The player at `source`, through the forwarder, past `Hello`.
    async fn begin(&self, source: Ipv4Addr, role: Role) -> Bot {
        let mut bot = self.connect(source).await.unwrap();
        timeout(WAIT, bot.hello(hello(role)))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        bot
    }

    /// A raw TCP connection from the forwarder that has written `preface` and nothing else.
    async fn raw(&self, preface: &[u8]) -> TcpStream {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::from((FORWARDER, 0))).unwrap();
        let mut stream = timeout(WAIT, socket.connect(self.addr)).await.unwrap().unwrap();
        stream.write_all(preface).await.unwrap();
        stream
    }

    /// The player at `source`, through the forwarder, as a raw TLS stream with nothing written.
    async fn raw_tls(&self, source: Ipv4Addr) -> impl AsyncRead + AsyncWrite + Unpin + Send + use<> {
        cs_net::testing::tls_stream_with_preface(
            self.addr,
            HOST,
            self.tls.clone(),
            Some(SocketAddr::from((FORWARDER, 0))),
            &self.header(source),
            WAIT,
        )
        .await
        .unwrap()
    }

    /// The player at `source` logs in to `account`, takes a ticket to world 1, redeems it on a
    /// second connection from the same source, and enters the zone (SES-006: the ticket is
    /// bound to the PROXY source, so both connections must carry it).
    async fn enter(&self, source: Ipv4Addr, account: &str) -> (Bot, EnterWorld) {
        timeout(WAIT, async {
            let mut login = self.begin(source, Role::Login).await;
            login.login(account, PASSWORD).await.unwrap().unwrap();
            let ticket = login.select_server(1).await.unwrap();
            assert_eq!(ticket.port, self.addr.port());
            let mut bot = self.begin(source, Role::World).await;
            let list = bot.ticket(&ticket.ticket).await.unwrap();
            let character = list.slots.into_iter().flatten().next().unwrap();
            let enter = bot.select_character(character.id).await.unwrap();
            assert_eq!(bot.zone_ready(enter.zone).await.unwrap().entered.zone, enter.zone);
            (bot, enter)
        })
        .await
        .expect("the player did not enter the world")
    }

    /// A well-behaved pair of players behind the forwarder: `watcher` enters, then `mover` enters
    /// and walks until the watcher is shown the walk.
    async fn plays(&self, mover: (Ipv4Addr, &str), watcher: (Ipv4Addr, &str)) {
        let (mut seen, _) = self.enter(watcher.0, watcher.1).await;
        let (walker, enter) = self.enter(mover.0, mover.1).await;
        walks(&walker, &mut seen, &enter).await;
        drop(walker);
        drop(seen);
    }

    async fn wait_for_connections(&self, expected: u32) {
        timeout(WAIT, async {
            while self.limits.stats().connections != expected {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "expected {expected} connections, have {}",
                self.limits.stats().connections
            )
        });
    }

    /// Wait until the limits block `address`: a strike reported as its connection closes can
    /// land just after the client sees the close.
    async fn wait_blocked(&self, address: Ipv4Addr) {
        eventually(
            || self.limits.is_blocked(IpAddr::V4(address)),
            "an automatic block",
        )
        .await;
    }

    async fn shutdown(self) {
        self.server.shutdown().await.unwrap();
    }
}

/// Wait for `condition`, for at most [`WAIT`].
async fn eventually(condition: impl Fn() -> bool, what: &str) {
    timeout(WAIT, async {
        while !condition() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} never happened"));
}

/// `walker` steps a little at a time until `watcher` is sent its movement (the zone ticked it).
async fn walks(walker: &Bot, watcher: &mut Bot, enter: &EnterWorld) {
    let [x, y, z] = enter.position;
    timeout(WAIT, async {
        for seq in 1u16.. {
            walker
                .move_input(MoveInput {
                    seq,
                    tick: u32::MAX,
                    position: [x + 0.1 * f32::from(seq.min(20)), y, z],
                    heading: 0.0,
                    mode: MoveMode::Walk,
                    speed: None,
                })
                .unwrap();
            let shown = timeout(Duration::from_millis(250), async {
                loop {
                    if let ServerMessage::EntityMove(movement) = watcher.recv().await.unwrap()
                        && movement.id == enter.entity
                    {
                        break;
                    }
                }
            })
            .await;
            if shown.is_ok() {
                return;
            }
        }
    })
    .await
    .expect("the watcher was never shown the walk");
}

/// T-LIM-01, LIM-001: through one forwarder, one source floods connections. Its sixth concurrent
/// connection is closed before TLS, and once five have come and gone its eleventh within the
/// minute is too; meanwhile two players from other sources behind the same forwarder log in,
/// enter the world and walk. The forwarder carries more than five connections at once: it is
/// never limited as an address.
#[tokio::test]
async fn t_lim_01_forwarded_flood_from_one_source_is_cut_while_another_source_plays() {
    let realm = Realm::start(&["limits.login_timeout=120s"], "", &["Mover", "Watcher"]).await;
    let flooder = source(1);
    let mut held = Vec::new();
    for _ in 0..5 {
        held.push(realm.begin(flooder, Role::Login).await);
    }
    for _ in 0..3 {
        realm.refused(flooder).await;
    }
    assert_eq!(realm.limits.stats().connections, 5);

    // Two other players through the same forwarder: five plus their connections at once.
    let (mut seen, _) = realm.enter(other_source(10), "Watcher").await;
    let (walker, enter) = realm.enter(other_source(11), "Mover").await;
    assert!(realm.limits.stats().connections >= 7);
    walks(&walker, &mut seen, &enter).await;
    drop((walker, seen));

    // Closing frees the concurrent count, not the per-minute one: five more, then none.
    held.clear();
    realm.wait_for_connections(0).await;
    for _ in 0..5 {
        held.push(realm.begin(flooder, Role::Login).await);
    }
    held.clear();
    realm.wait_for_connections(0).await;
    realm.refused(flooder).await;
    // Four refusals are four strikes: no automatic block yet, and none for the forwarder.
    assert!(!realm.limits.is_blocked(IpAddr::V4(flooder)));
    assert!(!realm.limits.is_blocked(IpAddr::V4(FORWARDER)));
    realm.shutdown().await;
}

/// T-LIM-01, LIM-002 (scaled to 12 connections and 4 TLS handshakes): floods from many sources
/// through the forwarder fill the server-wide connection cap, and stalled handshakes the
/// handshake cap; a new source is closed after accept at either cap. Once the flood's
/// connections close, or its stalled handshakes are cut at the handshake timeout, a legitimate
/// player gets in and plays.
#[tokio::test]
async fn t_lim_01_forwarded_floods_from_many_sources_hold_the_server_wide_caps() {
    let realm = Realm::start(
        &[
            "limits.max_connections=12",
            "limits.max_tls_handshakes=4",
            "limits.tls_handshake_timeout=1s",
            "limits.login_timeout=120s",
        ],
        "",
        &["Mover", "Watcher", "Late", "Looker"],
    )
    .await;
    // Six sources, two connections each: the server is full.
    let mut held = Vec::new();
    for last in 20..26 {
        for _ in 0..2 {
            held.push(realm.begin(source(last), Role::Login).await);
        }
    }
    assert_eq!(realm.limits.stats().connections, 12);
    realm.refused(source(26)).await;
    realm.refused(source(27)).await;
    // Below the cap again, a legitimate pair gets in and plays.
    held.truncate(8);
    realm.wait_for_connections(8).await;
    realm
        .plays((other_source(20), "Mover"), (other_source(21), "Watcher"))
        .await;
    held.clear();
    realm.wait_for_connections(0).await;

    // Four stalled handshakes from four sources hold the four handshake permits.
    let started = Instant::now();
    let mut stalled = Vec::new();
    for last in 30..34 {
        let mut preface = realm.header(source(last));
        preface.extend_from_slice(PARTIAL_HELLO);
        stalled.push(realm.raw(&preface).await);
    }
    realm.wait_for_connections(4).await;
    realm.refused(source(34)).await;
    // The handshake timeout cuts them, and the permits return.
    for stream in &mut stalled {
        until_closed(stream).await;
    }
    assert_between(
        started.elapsed(),
        Duration::from_millis(900),
        Duration::from_secs(5),
        "stalled handshakes",
    );
    realm.wait_for_connections(0).await;
    realm
        .plays((other_source(22), "Late"), (other_source(23), "Looker"))
        .await;
    // Each stalled source took one strike for its timeout, the forwarder none.
    for last in 30..34 {
        assert!(!realm.limits.is_blocked(IpAddr::V4(source(last))));
    }
    assert!(!realm.limits.is_blocked(IpAddr::V4(FORWARDER)));
    realm.shutdown().await;
}

/// LIM-003, NET-031, LIM-004, LIM-020: slowloris through the forwarder. A handshake stalled after
/// the PROXY header and part of a ClientHello is cut at the handshake timeout; a connection that
/// sends half a frame length after TLS is cut at the first-message timeout; one that says
/// `Hello` and then stalls mid-frame is cut at the login deadline. While stalled, the
/// connections hold their source's LIM-001 slots, not the forwarder's; each cut is a strike
/// against the source, so the third blocks it (and is logged for it), while the forwarder and
/// the other sources behind it carry on.
#[tokio::test]
async fn t_lim_03_forwarded_slowloris_is_cut_at_each_timeout_and_counts_against_its_source() {
    // Reads the global log, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_lim_03_forwarded_slowloris_is_cut_at_each_timeout_and_counts_against_its_source"
    )) {
        return;
    }
    let logs = log();
    let realm = Realm::start(
        &[
            "limits.tls_handshake_timeout=1s",
            "limits.first_message_timeout=1s",
            "limits.login_timeout=2s",
            "limits.auto_block_violations=3",
        ],
        "",
        &[],
    )
    .await;
    let slow = source(50);

    // On the TLS handshake.
    let mut preface = realm.header(slow);
    preface.extend_from_slice(PARTIAL_HELLO);
    let started = Instant::now();
    let mut stalled = realm.raw(&preface).await;
    assert!(until_closed(&mut stalled).await.is_empty());
    assert_between(
        started.elapsed(),
        Duration::from_millis(900),
        Duration::from_secs(4),
        "stalled TLS handshake",
    );

    // On the first frame after TLS: half its length field.
    let mut stream = realm.raw_tls(slow).await;
    let started = Instant::now();
    stream.write_all(&[0x20, 0x00]).await.unwrap();
    stream.flush().await.unwrap();
    let (_, reason) = server_frames(&until_closed(&mut stream).await);
    assert_eq!(reason, Some(DisconnectReason::Timeout));
    assert_between(
        started.elapsed(),
        Duration::from_millis(900),
        Duration::from_secs(4),
        "stalled first frame",
    );

    // Mid-frame later: a `Hello`, then a `Login` frame cut off in its body.
    let started = Instant::now();
    let mut stream = realm.raw_tls(slow).await;
    stream
        .write_all(&frame(&ClientMessage::Hello(hello(Role::Login))))
        .await
        .unwrap();
    stream.flush().await.unwrap();
    assert_eq!(next_frame_name(&mut stream).await, "HelloOk");
    let mut login = frame(&ClientMessage::Login(cs_proto::Login {
        account: "Nobody".into(),
        password: "not a real password".into(),
    }));
    login.truncate(login.len() / 2);
    stream.write_all(&login).await.unwrap();
    stream.flush().await.unwrap();
    let (names, reason) = server_frames(&until_closed(&mut stream).await);
    assert_eq!(names, ["Disconnect"]);
    assert_eq!(reason, Some(DisconnectReason::Timeout));
    assert_between(
        started.elapsed(),
        Duration::from_millis(1800),
        Duration::from_secs(5),
        "stalled mid-frame",
    );

    // Three timeouts, three strikes: the source is blocked, and the line names it.
    realm.wait_blocked(slow).await;
    realm.refused(slow).await;
    eventually(
        || {
            violation_lines(&logs, slow)
                .iter()
                .any(|line| line.contains("timeouts=1"))
        },
        "a LIM-020 line counting the source's timeout",
    )
    .await;
    assert!(violation_lines(&logs, FORWARDER).is_empty());
    assert!(!realm.limits.is_blocked(IpAddr::V4(FORWARDER)));

    // While five handshakes from one source stall, they are that source's five connections: its
    // sixth is refused, and another source behind the same forwarder still connects.
    let crowd = source(51);
    let mut stalled = Vec::new();
    for _ in 0..5 {
        let mut preface = realm.header(crowd);
        preface.extend_from_slice(PARTIAL_HELLO);
        stalled.push(realm.raw(&preface).await);
    }
    realm.wait_for_connections(5).await;
    realm.refused(crowd).await;
    drop(realm.begin(source(52), Role::Login).await);
    for stream in &mut stalled {
        until_closed(stream).await;
    }
    realm.wait_for_connections(0).await;
    realm.wait_blocked(crowd).await;
    assert!(!realm.limits.is_blocked(IpAddr::V4(source(52))));
    assert!(!realm.limits.is_blocked(IpAddr::V4(FORWARDER)));
    realm.shutdown().await;
}

/// LIM-010, NET-011, LIM-003: frames through the forwarder. A length over the pre-login limit
/// (4 KiB) closes the connection with `protocol_error` as soon as the length is read, before any
/// body arrives; the line that logs it names the PROXY source. A `Hello` dribbled a byte at a
/// time is cut at the first-message timeout though bytes keep arriving. A `Hello` written in
/// one-byte TLS records is reassembled and answered; a frame then dribbled in small fragments
/// can buffer at most its declared size, which the limit bounds, and is cut at the login
/// deadline.
#[tokio::test]
async fn t_lim_02_forwarded_oversized_and_fragmented_frames_are_refused_or_bounded() {
    // Reads the global log, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_lim_02_forwarded_oversized_and_fragmented_frames_are_refused_or_bounded"
    )) {
        return;
    }
    let logs = log();
    let realm = Realm::start(
        &[
            "limits.first_message_timeout=2s",
            "limits.login_timeout=4s",
            "limits.auto_block_violations=100",
        ],
        "",
        &[],
    )
    .await;

    // Over the limit, and far over it: refused with nothing but the length and frame header.
    for (last, length) in [(70, 4097u32), (71, u32::MAX)] {
        let mut stream = realm.raw_tls(source(last)).await;
        let started = Instant::now();
        let mut header = length.to_le_bytes().to_vec();
        header.extend_from_slice(&[0, 0x01, 0x01]);
        stream.write_all(&header).await.unwrap();
        stream.flush().await.unwrap();
        let (_, reason) = server_frames(&until_closed(&mut stream).await);
        assert_eq!(reason, Some(DisconnectReason::ProtocolError));
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "an oversized length waited {:?}",
            started.elapsed()
        );
    }
    // LIM-004 (Q-1685): each is a strike against its source, logged for it, and none against
    // the forwarder.
    for last in [70, 71] {
        eventually(
            || {
                violation_lines(&logs, source(last))
                    .iter()
                    .any(|line| line.contains("malformed_frames=1"))
            },
            "the oversized frame's strike",
        )
        .await;
    }

    // After `Hello`, a `Login` whose password claims more bytes than follow does not decode: a
    // strike against its source too.
    let mut stream = realm.raw_tls(source(74)).await;
    stream
        .write_all(&frame(&ClientMessage::Hello(hello(Role::Login))))
        .await
        .unwrap();
    stream.flush().await.unwrap();
    assert_eq!(next_frame_name(&mut stream).await, "HelloOk");
    let undecodable = FrameWriter::new(Direction::ClientToServer, 4096)
        .write(login_id(), b"\x00\x00\xff\x00short")
        .unwrap();
    stream.write_all(&undecodable).await.unwrap();
    stream.flush().await.unwrap();
    let (_, reason) = server_frames(&until_closed(&mut stream).await);
    assert_eq!(reason, Some(DisconnectReason::ProtocolError));
    eventually(
        || {
            violation_lines(&logs, source(74))
                .iter()
                .any(|line| line.contains("malformed_frames=1"))
        },
        "the undecodable frame's strike",
    )
    .await;
    assert!(violation_lines(&logs, FORWARDER).is_empty());

    let rejected = format!("peer={}:", source(70));
    assert!(
        logs.snapshot()
            .iter()
            .any(|line| line.contains("inbound frame rejected") && line.contains(&rejected)),
        "no rejection line names the PROXY source"
    );
    assert!(
        !logs
            .snapshot()
            .iter()
            .any(|line| line.contains("inbound frame rejected") && line.contains("peer=127.0.0.2:"))
    );

    // A `Hello` one byte every 100 ms: 30-odd bytes would take seconds; the first-message
    // timeout does not wait for them.
    let hello_frame = frame(&ClientMessage::Hello(hello(Role::Login)));
    assert!(hello_frame.len() > 25);
    let stream = realm.raw_tls(source(72)).await;
    let started = Instant::now();
    let (mut read, mut write) = tokio::io::split(stream);
    let dribble = hello_frame.clone();
    let writer = tokio::spawn(async move {
        for byte in dribble {
            if write.write_all(&[byte]).await.is_err() || write.flush().await.is_err() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
    });
    let (names, reason) = server_frames(&until_closed(&mut read).await);
    writer.abort();
    assert!(names.iter().all(|name| *name != "HelloOk"), "{names:?}");
    assert_eq!(reason, Some(DisconnectReason::Timeout));
    assert_between(
        started.elapsed(),
        Duration::from_millis(1800),
        Duration::from_secs(5),
        "dribbled hello",
    );

    // A `Hello` in one-byte TLS records is answered; then a frame declared at the 4 KiB limit
    // arrives eight bytes at a time and is cut at the login deadline, not when it completes.
    let started = Instant::now();
    let stream = realm.raw_tls(source(73)).await;
    let (mut read, mut write) = tokio::io::split(stream);
    for byte in &hello_frame {
        write.write_all(&[*byte]).await.unwrap();
        write.flush().await.unwrap();
    }
    assert_eq!(next_frame_name(&mut read).await, "HelloOk");
    let [low, high] = login_id().to_le_bytes();
    let writer = tokio::spawn(async move {
        let mut fragments = 4096u32.to_le_bytes().to_vec();
        // A `Login` frame header; its body never completes in time.
        fragments.extend_from_slice(&[0, low, high]);
        fragments.resize(4 + 4096, b'x');
        for fragment in fragments.chunks(8) {
            if write.write_all(fragment).await.is_err() || write.flush().await.is_err() {
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
    });
    let (names, reason) = server_frames(&until_closed(&mut read).await);
    writer.abort();
    assert_eq!(names, ["Disconnect"]);
    assert_eq!(reason, Some(DisconnectReason::Timeout));
    assert_between(
        started.elapsed(),
        Duration::from_millis(3800),
        Duration::from_secs(8),
        "fragmented frame",
    );
    realm.shutdown().await;
}

/// ACC-004, ACC-003 through the forwarder: wrong passwords on one account lock the account for
/// every source; wrong logins on many accounts from one source lock that source and no other
/// behind the forwarder; wrong passwords from many sources on one account lock the account and
/// none of the sources. Under a login flood from fifteen sources, another player's login is
/// answered promptly (the hashing runs on its own bounded pool, with at most two jobs per
/// source) and a player in the world keeps being ticked.
#[tokio::test]
async fn t_lim_03_forwarded_login_floods_lock_out_by_account_and_proxy_source() {
    let realm = Realm::start(
        &["login.argon2_memory_kib=19456", "limits.login_timeout=120s"],
        "",
        &[
            "Target",
            "Other",
            "Bystander",
            "Spread",
            "Fresh",
            "Walker",
            "Prompt",
        ],
    )
    .await;
    const WRONG: &str = "not the synthetic password";

    // One source, one account: the fifth failure locks the account, for any source.
    let mut guesser = realm.begin(source(60), Role::Login).await;
    for _ in 0..5 {
        let fail = guesser.login("Target", WRONG).await.unwrap().unwrap_err();
        assert_eq!(fail.reason, LoginFailReason::BadCredentials);
    }
    let fail = guesser.login("Target", WRONG).await.unwrap().unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::RateLimited);
    assert!(fail.retry_after.is_some());
    let mut owner = realm.begin(source(61), Role::Login).await;
    let fail = owner.login("Target", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::RateLimited);
    // The source that guessed is not locked as an address: five failures are under twenty.
    guesser.login("Other", PASSWORD).await.unwrap().unwrap();

    // One source, many accounts: the twentieth failure locks the source, not the forwarder.
    let mut sprayer = realm.begin(source(62), Role::Login).await;
    for attempt in 0..20 {
        let fail = sprayer
            .login(&format!("missing_{attempt}"), WRONG)
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(fail.reason, LoginFailReason::BadCredentials, "attempt {attempt}");
    }
    let fail = sprayer.login("Bystander", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::RateLimited);
    let mut neighbour = realm.begin(source(63), Role::Login).await;
    neighbour.login("Bystander", PASSWORD).await.unwrap().unwrap();

    // Many sources, one account: the account locks, and none of the sources does.
    for last in 64..69 {
        let mut guesser = realm.begin(source(last), Role::Login).await;
        let fail = guesser.login("Spread", WRONG).await.unwrap().unwrap_err();
        assert_eq!(fail.reason, LoginFailReason::BadCredentials);
    }
    let mut owner = realm.begin(source(69), Role::Login).await;
    let fail = owner.login("Spread", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::RateLimited);
    let mut other = realm.begin(source(64), Role::Login).await;
    other.login("Fresh", PASSWORD).await.unwrap().unwrap();
    drop((guesser, owner, sprayer, neighbour, other));

    // A flood from fifteen sources while one player walks and another logs in.
    let (mut walker, enter) = realm.enter(other_source(30), "Walker").await;
    let ticks_before: u64 = realm.server.zone_tick_stats().iter().map(|zone| zone.ticks).sum();
    let mut flood = JoinSet::new();
    let start = Arc::new(tokio::sync::Barrier::new(16));
    for last in 80..95 {
        let mut bot = realm.begin(source(last), Role::Login).await;
        let start = start.clone();
        flood.spawn(async move {
            start.wait().await;
            for attempt in 0..10 {
                let fail = bot
                    .login(&format!("flood_{last}_{attempt}"), WRONG)
                    .await
                    .unwrap()
                    .unwrap_err();
                assert!(matches!(
                    fail.reason,
                    LoginFailReason::BadCredentials | LoginFailReason::RateLimited
                ));
            }
        });
    }
    let mut prompt = realm.begin(other_source(31), Role::Login).await;
    start.wait().await;
    let asked = Instant::now();
    prompt.login("Prompt", PASSWORD).await.unwrap().unwrap();
    let answered = asked.elapsed();
    // The player in the world is answered while the flood runs.
    for sitting in [true, false, true] {
        walker.send(ClientMessage::Posture(Posture { sitting })).unwrap();
        timeout(Duration::from_secs(2), async {
            loop {
                if let ServerMessage::EntityState(state) = walker.recv().await.unwrap()
                    && state.id == enter.entity
                {
                    break;
                }
            }
        })
        .await
        .expect("the zone did not answer during the login flood");
    }
    let flooding = !flood.is_empty();
    timeout(WAIT, async {
        while let Some(done) = flood.join_next().await {
            done.unwrap();
        }
    })
    .await
    .unwrap();
    let ticks_after: u64 = realm.server.zone_tick_stats().iter().map(|zone| zone.ticks).sum();
    assert!(flooding);
    assert!(ticks_after > ticks_before + 5, "{ticks_before} -> {ticks_after}");
    assert!(
        answered < Duration::from_secs(5),
        "a login took {answered:?} during the flood"
    );
    realm.shutdown().await;
}

/// ACC-003 (Q-1685) through the forwarder: a quarter of the hash queue is kept for sources with a
/// successful login in the last 24 h. With one hash thread and four queue slots, two of them
/// reserved, and the hash threads held: a flood of logins from eight new sources fills the three
/// open slots and the other five are answered `rate_limited` at once. A player whose source logged
/// in before still gets a slot; one reserved slot is then left, and a new source is still refused
/// it. Released, every admitted login is answered.
#[tokio::test]
async fn t_lim_03_forwarded_login_flood_from_new_sources_leaves_the_reserved_hash_slots_to_returning_players()
{
    const WRONG: &str = "not the synthetic password";
    let realm = Realm::start(
        &[
            "login.hash_threads=1",
            "login.hash_queue_capacity=4",
            "accounts.hash_reserved=2",
            "limits.login_timeout=120s",
        ],
        "",
        &["Regular"],
    )
    .await;
    let regular = other_source(40);
    let mut first = realm.begin(regular, Role::Login).await;
    first.login("Regular", PASSWORD).await.unwrap().unwrap();
    drop(first);

    realm.server.hold_password_hashing_for_test(true);
    let mut flood = JoinSet::new();
    for last in 100..108 {
        let mut bot = realm.begin(source(last), Role::Login).await;
        flood.spawn(async move {
            let answer = bot.login(&format!("flood_{last}"), WRONG).await.unwrap();
            (bot, answer)
        });
    }
    let mut refused = Vec::new();
    for _ in 0..5 {
        let (bot, answer) = timeout(WAIT, flood.join_next())
            .await
            .expect("a new source over the open slots was not refused at once")
            .unwrap()
            .unwrap();
        assert_eq!(answer.unwrap_err().reason, LoginFailReason::RateLimited);
        refused.push(bot);
    }
    eventually(
        || realm.server.password_jobs_for_test() == 3,
        "three new sources in the open slots",
    )
    .await;

    let mut back = realm.begin(regular, Role::Login).await;
    let returning = tokio::spawn(async move { back.login("Regular", PASSWORD).await.unwrap() });
    eventually(
        || realm.server.password_jobs_for_test() == 4,
        "the returning source in a reserved slot",
    )
    .await;
    let mut late = realm.begin(source(108), Role::Login).await;
    let fail = timeout(WAIT, late.login("flood_108", WRONG))
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::RateLimited);
    assert_eq!(realm.server.password_jobs_for_test(), 4);
    assert_eq!(flood.len(), 3);

    realm.server.hold_password_hashing_for_test(false);
    timeout(WAIT, returning).await.unwrap().unwrap().unwrap();
    while let Some(done) = timeout(WAIT, flood.join_next()).await.unwrap() {
        let (_, answer) = done.unwrap();
        assert_eq!(answer.unwrap_err().reason, LoginFailReason::BadCredentials);
    }
    drop((refused, late));
    realm.shutdown().await;
}

/// LIM-004, LIM-011, LIM-020, NET-005: every limit keys on the PROXY source. The admission check
/// sees the forwarder only as a listed proxy and each forwarded client as itself. A block-list
/// entry for a source refuses that source only. A source that floods messages is disconnected,
/// struck and blocked, and its LIM-020 line names it; the forwarder is never blocked, logged or
/// counted. A PROXY header from an address that is not listed is refused, and the address it
/// names is never admitted, counted or blocked: a stranger cannot spoof a source.
#[tokio::test]
async fn t_lim_03_every_limit_keys_on_the_proxy_source_and_a_stranger_cannot_spoof_one() {
    // Reads the global log, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_lim_03_every_limit_keys_on_the_proxy_source_and_a_stranger_cannot_spoof_one"
    )) {
        return;
    }
    let logs = log();
    let admissions = Admissions::default();
    let listed = source(90);
    let realm = Realm::start_watched(
        &[
            "limits.rate_other_per_sec=1",
            "limits.rate_other_burst=2",
            "limits.auto_block_violations=1",
            "limits.blocklist_poll_interval=20ms",
        ],
        "[limits]\nblocklist_file = 'blocklist.txt'\n",
        &[],
        Some(admissions.clone()),
    )
    .await;
    std::fs::write(realm.temp.path().join("blocklist.txt"), format!("{listed}\n")).unwrap();
    timeout(WAIT, async {
        while realm.limits.stats().blocklist_entries != 1 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // The block list: the listed source is refused, the others behind the forwarder are not.
    realm.refused(listed).await;
    drop(realm.begin(source(91), Role::Login).await);

    // LIM-011: a source that floods `Ping`s past the everything-else threshold (5 × (10 × 1 + 2)
    // in 10 s) is disconnected with `protocol_error`; the strike blocks it.
    let flooder = source(92);
    let mut bot = realm.begin(flooder, Role::Login).await;
    for value in 0..80 {
        if bot.send(ClientMessage::Ping(Ping { value })).is_err() {
            break;
        }
    }
    let closed = timeout(WAIT, async {
        loop {
            match bot.recv().await {
                Ok(_) => {}
                Err(cs_bot::BotError::Disconnected(reason)) => break reason,
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(closed, DisconnectReason::ProtocolError);
    realm.wait_blocked(flooder).await;
    realm.refused(flooder).await;
    eventually(
        || {
            violation_lines(&logs, flooder)
                .iter()
                .any(|line| line.contains("flood_disconnects=1"))
        },
        "a LIM-020 line counting the source's flood",
    )
    .await;
    drop(realm.begin(source(93), Role::Login).await);

    // A stranger's PROXY header is refused, and the source it names is never seen.
    let spoofed = source(94);
    let result = realm.connect_with(STRANGER, &realm.header(spoofed)).await;
    assert!(
        matches!(result, Err(ConnectError::Tls(_) | ConnectError::Io(_))),
        "{:?}",
        result.map(|_| ())
    );
    // Without a header the stranger connects as itself.
    let mut direct = realm.connect_with(STRANGER, &[]).await.unwrap();
    direct.hello(hello(Role::Login)).await.unwrap().unwrap();
    drop(direct);

    let seen = admissions.lock().unwrap().clone();
    for (stage, client) in &seen {
        match stage {
            AdmissionStage::TcpPeer { trusted_proxy: true } => {
                assert_eq!(client.ip(), IpAddr::V4(FORWARDER));
            }
            AdmissionStage::TcpPeer { trusted_proxy: false } => {
                assert_eq!(client.ip(), IpAddr::V4(STRANGER));
            }
            AdmissionStage::ForwardedClient => {
                assert!(matches!(client.ip(), IpAddr::V4(ip) if ip.octets()[..3] == [198, 51, 100]));
            }
        }
        assert_ne!(client.ip(), IpAddr::V4(spoofed), "{stage:?}");
    }
    // (The block-listed source is refused by the limits before this check runs.)
    for address in [flooder, source(91), source(93)] {
        assert!(
            seen.iter()
                .any(|(stage, client)| *stage == AdmissionStage::ForwardedClient
                    && client.ip() == IpAddr::V4(address)),
            "{address} was not admitted as itself"
        );
    }
    assert!(!realm.limits.is_blocked(IpAddr::V4(spoofed)));
    assert!(!realm.limits.is_blocked(IpAddr::V4(FORWARDER)));
    assert!(violation_lines(&logs, FORWARDER).is_empty());
    assert!(violation_lines(&logs, spoofed).is_empty());
    realm.shutdown().await;
}
