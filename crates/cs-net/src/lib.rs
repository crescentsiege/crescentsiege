//! Role-neutral TCP transport for typed Crescent Siege protocol messages.
//!
//! A listener or connector completes TLS before returning a connection. Split the
//! connection into a nonblocking send handle and a bounded inbound receiver. The
//! session layer owns version negotiation and decides when to switch frame limits.
//! [`Inbound::recv_with_close_info`] preserves an explicit peer disconnect and
//! its optional detail in the terminal event.

mod connection;
mod delay;
pub mod limits;
mod listener;
mod message;
mod panics;
pub mod proxy;
#[cfg(test)]
mod test_process;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod tls;

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use cs_proto::{ClientMessage, DEFAULT_COMPRESSION_THRESHOLD, FrameLimits, MessageInfo, ServerMessage};
use socket2::SockRef;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpSocket, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout_at};
use tokio_rustls::TlsConnector;

pub use connection::{
    BatchError, BatchFull, BatchSent, CLOSE_DRAIN_BYTES, CLOSE_DRAIN_TIME, CloseCause, CloseInfo,
    ConnectionHandle, ConnectionStats, Event, Inbound, LimitsPhase, SendOutcome, TrySendError,
};
pub use cs_proto::DisconnectReason;
pub use delay::{LinkDelay, MAX_LINK_DELAY};
pub use listener::Listener;
use tls::ClientMode;
pub use tls::{ClientTls, InvalidPin, ServerTls};

/// Transport settings for each endpoint.
#[derive(Clone)]
pub struct ConnectionConfig {
    /// Client-only source address to bind before connecting. Use port zero for an ephemeral port.
    /// With `None` (the default), the OS chooses the source address and port.
    pub local_bind: Option<SocketAddr>,
    pub frame_limits: FrameLimits,
    /// Server bodies strictly larger than this many bytes are candidates for compression.
    pub compression_threshold: usize,
    /// Time allowed for TLS, including any PROXY preface on the server or TCP connect on the client.
    pub handshake_timeout: Duration,
    pub first_message_timeout: Duration,
    /// Server-only deadline, measured from TCP accept. The session layer clears it after login.
    pub authenticated_by: Duration,
    pub ping_after: Duration,
    /// Maximum receive inactivity, measured between complete frames.
    pub idle_timeout: Duration,
    /// Maximum time the application may block delivery into its inbound queue.
    pub application_stall_timeout: Duration,
    /// Time allowed after the outbound queue fills without draining to half capacity.
    pub queue_full_timeout: Duration,
    /// Total time allowed for close writes and stream shutdown.
    pub disconnect_timeout: Duration,
    /// Number of application messages held in the outbound queue, excluding the first message of a
    /// write in progress. Messages the writer has coalesced behind it (ENG-094) count until written.
    pub outbound_capacity: usize,
    /// Number of decoded application messages buffered for the receiver.
    pub inbound_capacity: usize,
    /// Server-only: told when the peer sends a frame over the frame limit or one that does not
    /// decode, before the connection closes with `ProtocolError` (LIM-004, LIM-010). Not called
    /// for a frame cut short by the peer closing, nor for a hook's own `ProtocolError` decision.
    pub on_malformed_frame: Option<PeerHook>,
    /// Client-only, for tests (TST-053): hold each frame in both directions for a simulated link
    /// delay with jitter, keeping each direction's order. `None` (the default) adds nothing. The
    /// listener ignores it.
    pub link_delay: Option<LinkDelay>,
}

impl Default for ConnectionConfig {
    fn default() -> Self {
        Self {
            local_bind: None,
            frame_limits: FrameLimits::default(),
            compression_threshold: DEFAULT_COMPRESSION_THRESHOLD,
            handshake_timeout: Duration::from_secs(5),
            first_message_timeout: Duration::from_secs(5),
            authenticated_by: Duration::from_secs(30),
            ping_after: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
            application_stall_timeout: Duration::from_secs(30),
            queue_full_timeout: Duration::from_secs(5),
            disconnect_timeout: Duration::from_millis(250),
            outbound_capacity: 128,
            inbound_capacity: 128,
            on_malformed_frame: None,
            link_delay: None,
        }
    }
}

impl fmt::Debug for ConnectionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionConfig")
            .field("local_bind", &self.local_bind)
            .field("frame_limits", &self.frame_limits)
            .field("compression_threshold", &self.compression_threshold)
            .field("handshake_timeout", &self.handshake_timeout)
            .field("first_message_timeout", &self.first_message_timeout)
            .field("authenticated_by", &self.authenticated_by)
            .field("ping_after", &self.ping_after)
            .field("idle_timeout", &self.idle_timeout)
            .field("application_stall_timeout", &self.application_stall_timeout)
            .field("queue_full_timeout", &self.queue_full_timeout)
            .field("disconnect_timeout", &self.disconnect_timeout)
            .field("outbound_capacity", &self.outbound_capacity)
            .field("inbound_capacity", &self.inbound_capacity)
            .field("on_malformed_frame", &self.on_malformed_frame.is_some())
            .field("link_delay", &self.link_delay)
            .finish()
    }
}

impl ConnectionConfig {
    fn validate(&self) -> Result<(), ConnectError> {
        for (duration, name) in [
            (self.handshake_timeout, "handshake_timeout"),
            (self.first_message_timeout, "first_message_timeout"),
            (self.authenticated_by, "authenticated_by"),
            (self.ping_after, "ping_after"),
            (self.idle_timeout, "idle_timeout"),
            (self.application_stall_timeout, "application_stall_timeout"),
            (self.queue_full_timeout, "queue_full_timeout"),
            (self.disconnect_timeout, "disconnect_timeout"),
        ] {
            if duration.is_zero()
                || Instant::now()
                    .checked_add(duration.saturating_add(Duration::from_secs(86400)))
                    .is_none()
            {
                return Err(ConnectError::InvalidConfig(name));
            }
        }
        validate_capacity(self.outbound_capacity, "outbound_capacity")?;
        validate_capacity(self.inbound_capacity, "inbound_capacity")?;
        if self.link_delay.is_some_and(|delay| !delay.is_valid()) {
            return Err(ConnectError::InvalidConfig("link_delay"));
        }
        let limits = self.frame_limits;
        // A Ping has four body bytes in addition to the three frame metadata bytes.
        if [
            limits.before_login,
            limits.client_to_server,
            limits.server_to_client,
        ]
        .into_iter()
        .any(|limit| limit < 7)
        {
            return Err(ConnectError::InvalidConfig("frame_limits"));
        }
        Ok(())
    }
}

fn validate_capacity(capacity: usize, name: &'static str) -> Result<(), ConnectError> {
    if (1..=Semaphore::MAX_PERMITS).contains(&capacity) {
        Ok(())
    } else {
        Err(ConnectError::InvalidConfig(name))
    }
}

/// The logical client address and the address of the immediate TCP peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerAddresses {
    /// Forwarded source if the TCP peer is a trusted proxy, or the TCP peer itself.
    /// At TCP admission this is the immediate peer. On the client it is the server address.
    /// IPv4-mapped IPv6 addresses are represented as IPv4.
    pub client: SocketAddr,
    pub transport: SocketAddr,
}

/// Action taken after frame header validation and before parsing the message body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreDecodeDecision {
    Accept,
    Drop,
    ProtocolError,
}

/// A synchronous per-connection hook for known message IDs, including controls.
/// The reader owns it, so it can maintain state without sharing it across threads.
/// Keep it short and nonblocking. Unknown IDs always close with a protocol error.
pub type PreDecodeHook = Box<dyn FnMut(u16, MessageInfo) -> PreDecodeDecision + Send + 'static>;

/// A message of an operator extension (MSG-002 range `0x7000`–`0x7FFF`, VER-007), carried as its
/// undecoded body. The CS schema defines no message in that range, so the transport cannot decode
/// one; the session layer gives the body to the extension that defines the ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionFrame {
    id: u16,
    body: Vec<u8>,
}

impl ExtensionFrame {
    /// A frame for an ID of the operator range that the CS schema does not define, else `None`.
    pub fn new(id: u16, body: Vec<u8>) -> Option<Self> {
        is_extension_id(id).then_some(Self { id, body })
    }

    pub fn id(&self) -> u16 {
        self.id
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn into_body(self) -> Vec<u8> {
        self.body
    }
}

/// Whether `id` is an operator extension ID (MSG-002) that no CS message uses in either direction.
pub fn is_extension_id(id: u16) -> bool {
    cs_proto::OPERATOR_EXTENSION_IDS.contains(&id)
        && cs_proto::client_message_info(id).is_none()
        && cs_proto::server_message_info(id).is_none()
}

/// A synchronous per-connection hook for inbound operator extension frames (VER-007). The reader
/// calls it, in order with the other messages, for each frame whose ID [`is_extension_id`];
/// `Accept` means the hook took the frame, `Drop` discards and counts it, and `ProtocolError`
/// closes the connection. Without a hook such frames close with a protocol error, as any unknown
/// ID does. Keep it short and nonblocking.
pub type ExtensionHook = Box<dyn FnMut(ExtensionFrame) -> PreDecodeDecision + Send + 'static>;

/// Opaque admission token retained for the connection lifetime, including its handshake.
pub type AdmissionPermit = Box<dyn Send + 'static>;

/// Rejection from a caller-supplied admission check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("connection rejected by the admission check")]
pub struct AdmissionRejected;

/// The address being checked at admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionStage {
    /// The immediate peer, before any network reads.
    TcpPeer { trusted_proxy: bool },
    /// The canonical client address supplied by a listed proxy, before TLS.
    ForwardedClient,
}

/// A synchronous check of the canonical TCP peer and, for a forwarded
/// connection, the canonical client after PROXY validation. Each successful check
/// can return a permit retained through handshake and connection shutdown.
pub type AdmissionCheck = Arc<
    dyn Fn(AdmissionStage, PeerAddresses) -> Result<Option<AdmissionPermit>, AdmissionRejected> + Send + Sync,
>;

/// Told about one connection's misbehaviour (LIM-004 strikes), with the connection's addresses:
/// the client is the forwarded client once a listed proxy's PROXY header has named it, or the
/// TCP peer of a connection without one. Keep it short and nonblocking.
///
/// [`ListenerConfig::on_handshake_timeout`] is called when establishment (the PROXY preface and
/// the TLS handshake) runs past the handshake timeout (NET-031, LIM-003). It is not called when a
/// listed proxy's own PROXY header stalls, since no client is known then.
/// [`ConnectionConfig::on_malformed_frame`] is called when an inbound frame is oversized or does
/// not decode (NET-011, LIM-010).
pub type PeerHook = Arc<dyn Fn(PeerAddresses) + Send + Sync>;

/// Configuration of one listener. A listener can serve any number of session roles.
#[derive(Clone)]
pub struct ListenerConfig {
    pub addr: SocketAddr,
    pub tls: ServerTls,
    pub connection: ConnectionConfig,
    /// The IP addresses whose connections must start with a PROXY v2 header.
    pub trusted_proxies: Vec<IpAddr>,
    /// Capacity of this listener's result queues and its handshake budget when
    /// no shared budget is configured.
    pub max_concurrent_handshakes: usize,
    /// Optional budget shared across listeners. Each permit covers connection
    /// establishment, including the PROXY preface and TLS handshake.
    pub shared_handshake_permits: Option<Arc<Semaphore>>,
    pub admission: Option<AdmissionCheck>,
    /// Told about each establishment that times out, with the client it was for (LIM-003).
    pub on_handshake_timeout: Option<PeerHook>,
}

impl ListenerConfig {
    pub fn new(addr: SocketAddr, tls: ServerTls) -> Self {
        Self {
            addr,
            tls,
            connection: ConnectionConfig::default(),
            trusted_proxies: Vec::new(),
            max_concurrent_handshakes: 200,
            shared_handshake_permits: None,
            admission: None,
            on_handshake_timeout: None,
        }
    }
}

impl fmt::Debug for ListenerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListenerConfig")
            .field("addr", &self.addr)
            .field("tls", &self.tls)
            .field("connection", &self.connection)
            .field("trusted_proxies", &self.trusted_proxies)
            .field("max_concurrent_handshakes", &self.max_concurrent_handshakes)
            .field(
                "shared_handshake_permits",
                &self.shared_handshake_permits.is_some(),
            )
            .field("admission", &self.admission.is_some())
            .field("on_handshake_timeout", &self.on_handshake_timeout.is_some())
            .finish()
    }
}

/// Failure before an established connection can be handed to the caller.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConnectError {
    #[error("invalid transport configuration field {0}")]
    InvalidConfig(&'static str),
    #[error("plaintext transport requires loopback addresses")]
    LoopbackRequired,
    #[error("invalid TLS server name")]
    InvalidServerName,
    #[error("no usable platform trust roots could be loaded")]
    TrustStore,
    #[error("TLS configuration failed")]
    TlsConfig(#[from] rustls::Error),
    #[error("TLS handshake failed")]
    Tls(#[source] io::Error),
    #[error("connection establishment timed out")]
    HandshakeTimeout,
    #[error("all TLS handshake permits are in use")]
    HandshakeLimit,
    #[error(transparent)]
    Admission(#[from] AdmissionRejected),
    #[error(transparent)]
    Proxy(#[from] proxy::ProxyError),
    #[error("TCP I/O failed")]
    Io(#[from] io::Error),
    /// [`Listener::bind`] could not open its socket at `addr`; `source` is the OS's reason
    /// (an address still in use after the retry window, an address that is not local, or no
    /// usable network stack).
    #[error("could not listen on {addr}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: io::Error,
    },
    /// The listener has stopped accepting: no connection or error follows. This is the
    /// listener's own end, never a per-connection error, whatever I/O kind a connection
    /// failed with (on Windows a reset peer can surface as a broken pipe).
    #[error("the listener has closed")]
    ListenerClosed,
}

/// An accepted server-side connection. The caller selects the role using inbound messages.
#[derive(Debug)]
pub struct Incoming {
    /// Logical client address and immediate TCP peer.
    pub peer: PeerAddresses,
    connection: connection::Unsplit<ClientMessage, ServerMessage>,
    #[cfg(test)]
    socket_options: io::Result<(bool, bool)>,
}

impl Incoming {
    /// Start reading with the default policy, which accepts known message IDs.
    pub fn split(self) -> (ConnectionHandle<ServerMessage>, Inbound<ClientMessage>) {
        self.connection.split(None)
    }

    /// Install the session's hook before reading the first frame.
    pub fn split_with(
        self,
        hook: PreDecodeHook,
    ) -> (ConnectionHandle<ServerMessage>, Inbound<ClientMessage>) {
        self.connection.split(Some(hook))
    }

    /// Install the session's hooks, including the operator extension hook (VER-007), before
    /// reading the first frame.
    pub fn split_with_extensions(
        self,
        hook: Option<PreDecodeHook>,
        extensions: ExtensionHook,
    ) -> (ConnectionHandle<ServerMessage>, Inbound<ClientMessage>) {
        self.connection.split_hooks(hook, Some(extensions))
    }
}

/// An established client-side connection.
#[derive(Debug)]
pub struct ClientConnection {
    pub peer: SocketAddr,
    connection: connection::Unsplit<ServerMessage, ClientMessage>,
    #[cfg(test)]
    socket_options: io::Result<(bool, bool)>,
}

impl ClientConnection {
    /// Start reading with the default policy, which accepts known message IDs.
    pub fn split(self) -> (ConnectionHandle<ClientMessage>, Inbound<ServerMessage>) {
        self.connection.split(None)
    }

    /// Install the session's hook before reading the first frame.
    pub fn split_with(
        self,
        hook: PreDecodeHook,
    ) -> (ConnectionHandle<ClientMessage>, Inbound<ServerMessage>) {
        self.connection.split(Some(hook))
    }

    /// Install the session's hooks, including the operator extension hook (VER-007), before
    /// reading the first frame.
    pub fn split_with_extensions(
        self,
        hook: Option<PreDecodeHook>,
        extensions: ExtensionHook,
    ) -> (ConnectionHandle<ClientMessage>, Inbound<ServerMessage>) {
        self.connection.split_hooks(hook, Some(extensions))
    }
}

/// Connect and verify the server using default timing and queue bounds.
pub async fn connect(addr: SocketAddr, host: &str, tls: ClientTls) -> Result<ClientConnection, ConnectError> {
    connect_with_config(addr, host, tls, ConnectionConfig::default()).await
}

/// Connect with custom transport settings, including an optional local bind address.
/// The host identifies the server for TLS verification and SNI even when the supplied address is an IP.
pub async fn connect_with_config(
    addr: SocketAddr,
    host: &str,
    tls: ClientTls,
    config: ConnectionConfig,
) -> Result<ClientConnection, ConnectError> {
    connect_with_preface(addr, host, tls, config, &[]).await
}

/// As [`connect_with_config`], writing `preface` on the TCP stream before the TLS handshake
/// (within the handshake timeout): a forwarder's PROXY v2 header (NET-005), for tests that stand
/// in for one ([`testing::connect_with_preface`]).
async fn connect_with_preface(
    addr: SocketAddr,
    host: &str,
    tls: ClientTls,
    config: ConnectionConfig,
    preface: &[u8],
) -> Result<ClientConnection, ConnectError> {
    config.validate()?;
    let tls = tls.into_config(host).await?;
    #[cfg(feature = "dev-plaintext")]
    if matches!(tls, ClientMode::Plaintext) {
        require_loopback(addr)?;
        if let Some(local) = config.local_bind {
            require_loopback(local)?;
        }
    }
    let deadline = Instant::now() + config.handshake_timeout;
    let socket = timeout_at(deadline, connect_socket(addr, config.local_bind))
        .await
        .map_err(|_| ConnectError::HandshakeTimeout)??;
    tune_socket(&socket)?;
    #[cfg(test)]
    let socket_options = socket_options(&socket);
    let mut socket = socket;
    write_preface(&mut socket, preface, deadline).await?;
    let peer = PeerAddresses {
        client: canonical_addr(addr),
        transport: canonical_addr(addr),
    };
    let connection = match tls {
        ClientMode::Tls(tls, server_name) => {
            let stream = timeout_at(deadline, TlsConnector::from(tls).connect(server_name, socket))
                .await
                .map_err(|_| ConnectError::HandshakeTimeout)?
                .map_err(ConnectError::Tls)?;
            start_client(stream, config, peer)
        }
        #[cfg(feature = "dev-plaintext")]
        ClientMode::Plaintext => start_client(socket, config, peer),
    };
    Ok(ClientConnection {
        peer: peer.client,
        connection,
        #[cfg(test)]
        socket_options,
    })
}

/// Start a client connection on `stream`, behind the simulated link delay when one is set.
fn start_client<S>(
    stream: S,
    config: ConnectionConfig,
    peer: PeerAddresses,
) -> connection::Unsplit<ServerMessage, ClientMessage>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    match config.link_delay {
        Some(delay) => {
            let limits = config.frame_limits;
            let max_frame = limits
                .before_login
                .max(limits.client_to_server)
                .max(limits.server_to_client);
            let stream = delay::relay(stream, delay, max_frame);
            connection::start(stream, config, peer, None, [None, None], false)
        }
        None => connection::start(stream, config, peer, None, [None, None], false),
    }
}

/// Write the bytes a forwarder sends before the client's own (nothing, for a direct client).
async fn write_preface(
    socket: &mut TcpStream,
    preface: &[u8],
    deadline: Instant,
) -> Result<(), ConnectError> {
    if preface.is_empty() {
        return Ok(());
    }
    timeout_at(deadline, socket.write_all(preface))
        .await
        .map_err(|_| ConnectError::HandshakeTimeout)??;
    Ok(())
}

async fn connect_socket(addr: SocketAddr, local_bind: Option<SocketAddr>) -> io::Result<TcpStream> {
    let Some(local) = local_bind else {
        return TcpStream::connect(addr).await;
    };
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.bind(local)?;
    socket.connect(addr).await
}

fn canonical_addr(addr: SocketAddr) -> SocketAddr {
    if let SocketAddr::V6(v6) = addr
        && let Some(ip) = v6.ip().to_ipv4_mapped()
    {
        return SocketAddr::from((ip, v6.port()));
    }
    addr
}

#[cfg(feature = "dev-plaintext")]
fn require_loopback(addr: SocketAddr) -> Result<(), ConnectError> {
    if addr.ip().to_canonical().is_loopback() {
        Ok(())
    } else {
        Err(ConnectError::LoopbackRequired)
    }
}

fn tune_socket(socket: &TcpStream) -> io::Result<()> {
    socket.set_nodelay(true)?;
    SockRef::from(socket).set_keepalive(true)
}

#[cfg(test)]
fn socket_options(socket: &TcpStream) -> io::Result<(bool, bool)> {
    Ok((socket.nodelay()?, SockRef::from(socket).keepalive()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use rcgen::PublicKeyData as _;
    use rustls::pki_types::PrivatePkcs8KeyDer;

    #[tokio::test]
    async fn net_004_connected_and_accepted_tcp_sockets_use_nodelay_and_keepalive() {
        let host = "loopback.test";
        let identity = rcgen::generate_simple_self_signed(vec![host.into()]).unwrap();
        let key = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
        let server_tls = ServerTls::from_der(vec![identity.cert.der().clone()], key.into()).unwrap();
        let listener = Listener::bind(ListenerConfig::new(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            server_tls,
        ))
        .await
        .unwrap();
        let spki = identity.signing_key.subject_public_key_info();
        let digest = ring::digest::digest(&ring::digest::SHA256, &spki);
        let pin = base64::engine::general_purpose::STANDARD.encode(digest.as_ref());
        let client_tls = ClientTls::from_pins([&pin]).unwrap();
        let (accepted, connected) = tokio::join!(
            listener.accept(),
            connect(listener.local_addr().unwrap(), host, client_tls)
        );
        assert_eq!(accepted.unwrap().socket_options.unwrap(), (true, true));
        assert_eq!(connected.unwrap().socket_options.unwrap(), (true, true));
    }
}
