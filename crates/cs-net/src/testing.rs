//! In-memory transport doubles for unit tests (specs/60 TST-007).
//!
//! These replace only the socket and TLS. Each end is the real connection: the same reader and
//! writer tasks, frame encoding and compression, frame limits, timeouts, pings, pre-decode and
//! extension hooks, and outbound queue as a TCP connection has. The bytes between the two ends
//! are the real encoded frames, carried by a [`tokio::io::duplex`] pipe.
//!
//! - [`memory_pair`] makes one connected client and server end.
//! - [`Listener::in_memory`] makes a [`Listener`] with no socket and the [`MemoryConnector`] that
//!   dials it, admission check included. A server that serves a [`Listener`] runs unchanged.
//!   [`MemoryConnector::connect_through_proxy`] dials it as a listed proxy (NET-005): the bound
//!   listener's own PROXY v2 reader and admission stages run on the pipe before the connection.
//! - [`client_over`] and [`incoming_over`] start an end on any byte stream.
//! - [`connect_with_preface`] and [`tls_stream_with_preface`] stand in for a TCP forwarder in
//!   front of a bound listener (NET-005): a real socket from a chosen source address, the
//!   forwarder's PROXY v2 header, then the client's TLS handshake. The first is a client
//!   connection; the second is the raw TLS stream, for bytes no client codec would write (slow,
//!   partial or oversized frames).
//!
//! Every function here spawns the connection's tasks, so call them inside a Tokio runtime.
//! The connection's timers read Tokio's clock: a test that pauses it (`start_paused`,
//! [`tokio::time::pause`]) steps them with [`tokio::time::advance`].
//!
//! Compiled with the `testing` feature, and in this crate's own tests.

use std::io;
use std::net::{IpAddr, SocketAddr};

use cs_proto::{ClientMessage, ServerMessage};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, duplex};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::listener::{is_listed, read_forwarded, run_check};
use crate::proxy::ProxyError;
use crate::{
    AdmissionCheck, AdmissionPermit, AdmissionStage, ClientConnection, ClientTls, ConnectError,
    ConnectionConfig, Incoming, Listener, PeerAddresses, canonical_addr, connection, validate_capacity,
};

/// Bytes each direction of an in-memory pipe holds before the writer waits, as a socket buffer does.
pub const DEFAULT_PIPE_BYTES: usize = 64 * 1024;

/// The settings of one in-memory connection made by [`memory_pair`].
#[derive(Debug, Clone)]
pub struct MemoryPair {
    /// The address the server end reports as its peer: [`Incoming::peer`], both fields.
    pub client_addr: SocketAddr,
    /// The address the client end reports as its peer: [`ClientConnection::peer`].
    pub server_addr: SocketAddr,
    pub client: ConnectionConfig,
    pub server: ConnectionConfig,
    /// Capacity of each direction of the pipe, in bytes.
    pub pipe_bytes: usize,
}

impl Default for MemoryPair {
    fn default() -> Self {
        Self {
            client_addr: SocketAddr::from(([127, 0, 0, 1], 50000)),
            server_addr: SocketAddr::from(([127, 0, 0, 1], 15100)),
            client: ConnectionConfig::default(),
            server: ConnectionConfig::default(),
            pipe_bytes: DEFAULT_PIPE_BYTES,
        }
    }
}

/// A connected client end and server end with no socket or TLS between them.
pub fn memory_pair(pair: MemoryPair) -> Result<(ClientConnection, Incoming), ConnectError> {
    pair.client.validate()?;
    pair.server.validate()?;
    let (client, server) = duplex(pair.pipe_bytes.max(1));
    let peer = peer_of(pair.client_addr);
    Ok((
        client_over(client, pair.client, pair.server_addr)?,
        incoming_over(server, pair.server, peer)?,
    ))
}

/// Start the client end of a connection on an established byte stream, behind
/// [`ConnectionConfig::link_delay`] when it is set. `server` is reported as
/// [`ClientConnection::peer`]; nothing connects to it.
pub fn client_over<S>(
    stream: S,
    config: ConnectionConfig,
    server: SocketAddr,
) -> Result<ClientConnection, ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    config.validate()?;
    let peer = peer_of(server);
    Ok(ClientConnection {
        peer: peer.client,
        connection: crate::start_client(stream, config, peer),
        #[cfg(test)]
        socket_options: Err(io::ErrorKind::Unsupported.into()),
    })
}

/// Start the server end of a connection on an established byte stream, as [`Listener::accept`]
/// returns it. The login deadline (`authenticated_by`) starts now.
pub fn incoming_over<S>(
    stream: S,
    config: ConnectionConfig,
    peer: PeerAddresses,
) -> Result<Incoming, ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    config.validate()?;
    Ok(start_incoming(stream, config, peer, [None, None]))
}

/// Start the server end of a connection that a listed proxy at `proxy` opened on `stream`, as a
/// bound listener does after accepting it: the listener's own PROXY v2 reader (NET-005) reads the
/// preface within the handshake timeout (NET-031), and the connection's client is the address it
/// names. `Ok(None)` is a LOCAL command, which a listener closes without a connection. Only TLS
/// and the admission check are left out, so a test or fuzz target can write any preface and any
/// bytes after it on the other end of `stream`.
pub async fn incoming_through_proxy<S>(
    mut stream: S,
    config: ConnectionConfig,
    proxy: SocketAddr,
) -> Result<Option<Incoming>, ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    config.validate()?;
    let forwarded = tokio::time::timeout(
        config.handshake_timeout,
        read_forwarded(&mut stream, peer_of(proxy), |_| Ok(None)),
    )
    .await
    .unwrap_or(Err(ConnectError::HandshakeTimeout))?;
    Ok(forwarded.map(|(peer, _)| start_incoming(stream, config, peer, [None, None])))
}

fn start_incoming<S>(
    stream: S,
    config: ConnectionConfig,
    peer: PeerAddresses,
    admission: [Option<AdmissionPermit>; 2],
) -> Incoming
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let login_deadline = Some(Instant::now() + config.authenticated_by);
    Incoming {
        peer,
        connection: connection::start::<_, ClientMessage, ServerMessage>(
            stream,
            config,
            peer,
            login_deadline,
            admission,
            false,
        ),
        #[cfg(test)]
        socket_options: Err(io::ErrorKind::Unsupported.into()),
    }
}

fn peer_of(addr: SocketAddr) -> PeerAddresses {
    let addr = canonical_addr(addr);
    PeerAddresses {
        client: addr,
        transport: addr,
    }
}

/// Connect to the bound listener at `addr` over TCP and TLS as [`crate::connect_with_config`]
/// does, writing `preface` first: a forwarder's PROXY v2 header (NET-005) when the source
/// (`config.local_bind`) is one of the listener's listed proxies. The connection is the real
/// client connection; its peer is `addr`.
pub async fn connect_with_preface(
    addr: SocketAddr,
    host: &str,
    tls: ClientTls,
    config: ConnectionConfig,
    preface: &[u8],
) -> Result<ClientConnection, ConnectError> {
    crate::connect_with_preface(addr, host, tls, config, preface).await
}

/// A raw client stream to the bound listener at `addr`: TCP from `local` (any source when
/// `None`), `preface` (a forwarder's PROXY v2 header, or nothing), then the client's TLS 1.3
/// handshake for `host`, all within `handshake_timeout`. Nothing else is written: the test writes
/// and reads the frames itself. The developer build's plaintext policy has no TLS stream to give,
/// so it is refused as [`ConnectError::InvalidConfig`].
pub async fn tls_stream_with_preface(
    addr: SocketAddr,
    host: &str,
    tls: ClientTls,
    local: Option<SocketAddr>,
    preface: &[u8],
    handshake_timeout: std::time::Duration,
) -> Result<impl AsyncRead + AsyncWrite + Unpin + Send + use<>, ConnectError> {
    let deadline = Instant::now() + handshake_timeout;
    let (tls, server_name) = match tls.into_config(host).await? {
        crate::ClientMode::Tls(tls, server_name) => (tls, server_name),
        #[cfg(feature = "dev-plaintext")]
        crate::ClientMode::Plaintext => return Err(ConnectError::InvalidConfig("tls")),
    };
    let mut socket = tokio::time::timeout_at(deadline, crate::connect_socket(addr, local))
        .await
        .map_err(|_| ConnectError::HandshakeTimeout)??;
    crate::tune_socket(&socket)?;
    crate::write_preface(&mut socket, preface, deadline).await?;
    tokio::time::timeout_at(
        deadline,
        tokio_rustls::TlsConnector::from(tls).connect(server_name, socket),
    )
    .await
    .map_err(|_| ConnectError::HandshakeTimeout)?
    .map_err(ConnectError::Tls)
}

/// Configuration of a listener without a socket ([`Listener::in_memory`]).
#[derive(Clone)]
pub struct MemoryListenerConfig {
    /// The address [`Listener::local_addr`] reports and clients see as their peer. Nothing binds it.
    pub addr: SocketAddr,
    /// Settings of each accepted (server) end.
    pub connection: ConnectionConfig,
    /// Capacity of the accept queue. A connection that arrives while it is full is told
    /// `Disconnect` and closed, as a bound listener does under overload.
    pub accept_capacity: usize,
    /// Checked for every connection at [`AdmissionStage::TcpPeer`], and for the client a listed
    /// proxy names at [`AdmissionStage::ForwardedClient`], as a bound listener does.
    pub admission: Option<AdmissionCheck>,
    /// The addresses whose connections must start with a PROXY v2 header (NET-005), as
    /// [`crate::ListenerConfig::trusted_proxies`]. Dial as one with
    /// [`MemoryConnector::connect_through_proxy`].
    pub trusted_proxies: Vec<IpAddr>,
    /// Capacity of each direction of each connection's pipe, in bytes.
    pub pipe_bytes: usize,
}

impl MemoryListenerConfig {
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            connection: ConnectionConfig::default(),
            accept_capacity: 200,
            admission: None,
            trusted_proxies: Vec::new(),
            pipe_bytes: DEFAULT_PIPE_BYTES,
        }
    }
}

impl std::fmt::Debug for MemoryListenerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryListenerConfig")
            .field("addr", &self.addr)
            .field("connection", &self.connection)
            .field("accept_capacity", &self.accept_capacity)
            .field("admission", &self.admission.is_some())
            .field("trusted_proxies", &self.trusted_proxies)
            .field("pipe_bytes", &self.pipe_bytes)
            .finish()
    }
}

impl Listener {
    /// A listener that accepts the connections its [`MemoryConnector`] makes, with no socket.
    /// `accept` returns [`Incoming`] values that run the real connection code.
    pub fn in_memory(config: MemoryListenerConfig) -> Result<(Self, MemoryConnector), ConnectError> {
        config.connection.validate()?;
        validate_capacity(config.accept_capacity, "accept_capacity")?;
        let (deliver, established) = mpsc::channel(config.accept_capacity);
        let (report, errors) = mpsc::channel(config.accept_capacity);
        let listener = Self::from_queues(config.addr, established, errors);
        Ok((
            listener,
            MemoryConnector {
                config,
                deliver,
                report,
            },
        ))
    }
}

/// Dials an in-memory [`Listener`]. Clones dial the same listener. While any clone lives the
/// listener's `accept` waits; after the last one drops it reports a broken pipe, as a closed
/// socket does.
#[derive(Clone)]
pub struct MemoryConnector {
    config: MemoryListenerConfig,
    deliver: mpsc::Sender<Incoming>,
    report: mpsc::Sender<ConnectError>,
}

impl std::fmt::Debug for MemoryConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryConnector")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl MemoryConnector {
    /// The listener's address.
    pub fn addr(&self) -> SocketAddr {
        self.config.addr
    }

    /// Connect as the peer `from` with default client settings.
    pub fn connect(&self, from: SocketAddr) -> Result<ClientConnection, ConnectError> {
        self.connect_with_config(from, ConnectionConfig::default())
    }

    /// Connect as the peer `from`. The listener's admission check sees `from` first; a refusal
    /// returns [`ConnectError::Admission`] here and reaches the listener's `accept` as well.
    /// If the listener is gone the result is a broken pipe. A listed proxy must send a PROXY
    /// header ([`Self::connect_through_proxy`]): without one it is refused as a bound listener
    /// refuses it, with [`ProxyError::Signature`].
    pub fn connect_with_config(
        &self,
        from: SocketAddr,
        client: ConnectionConfig,
    ) -> Result<ClientConnection, ConnectError> {
        client.validate()?;
        let peer = peer_of(from);
        let trusted_proxy = self.open(peer)?;
        let admission = self.admit(AdmissionStage::TcpPeer { trusted_proxy }, peer)?;
        if trusted_proxy {
            return Err(self.refuse(ProxyError::Signature.into()));
        }
        let (client_stream, server_stream) = duplex(self.config.pipe_bytes.max(1));
        self.deliver_pair(client_stream, server_stream, client, peer, [admission, None])
    }

    /// Connect as the listed proxy `proxy`, which writes `preface` (a PROXY v2 header) before
    /// anything else, as a forwarder with `send-proxy-v2` does (NET-005). The listener reads it
    /// with the bound listener's own reader, within the handshake timeout (NET-031), then admits
    /// the client it names; the connection's peer is that client, its transport the proxy.
    /// `Ok(None)` is a LOCAL command, which a bound listener closes without a connection (a
    /// health check). A refusal is returned here and reaches the listener's `accept`, as from
    /// [`Self::connect_with_config`]. An address that is not listed gets its header read as the
    /// start of a TLS hello by a bound listener, so it is refused with [`ConnectError::Tls`].
    pub async fn connect_through_proxy(
        &self,
        proxy: SocketAddr,
        preface: &[u8],
        client: ConnectionConfig,
    ) -> Result<Option<ClientConnection>, ConnectError> {
        client.validate()?;
        let peer = peer_of(proxy);
        let trusted_proxy = self.open(peer)?;
        let proxy_admission = self.admit(AdmissionStage::TcpPeer { trusted_proxy }, peer)?;
        if !trusted_proxy {
            let error = io::Error::new(
                io::ErrorKind::InvalidData,
                "PROXY header from an unlisted address",
            );
            return Err(self.refuse(ConnectError::Tls(error)));
        }
        // The pipe holds the whole preface, so the proxy's write never waits for the reader.
        let (mut client_stream, mut server_stream) = duplex(self.config.pipe_bytes.max(preface.len()).max(1));
        client_stream.write_all(preface).await?;
        // A preface that stops short waits for the rest until the handshake timeout (NET-031).
        let forwarded = tokio::time::timeout(
            self.config.connection.handshake_timeout,
            read_forwarded(&mut server_stream, peer, |peer| {
                Ok(run_check(
                    self.config.admission.as_ref(),
                    AdmissionStage::ForwardedClient,
                    peer,
                )?)
            }),
        )
        .await
        .unwrap_or(Err(ConnectError::HandshakeTimeout));
        let (peer, forwarded_admission) = match forwarded {
            Ok(Some(forwarded)) => forwarded,
            Ok(None) => return Ok(None),
            Err(error) => return Err(self.refuse(error)),
        };
        self.deliver_pair(
            client_stream,
            server_stream,
            client,
            peer,
            [proxy_admission, forwarded_admission],
        )
        .map(Some)
    }

    /// Whether the listener still accepts, and whether `peer` is a listed proxy.
    fn open(&self, peer: PeerAddresses) -> Result<bool, ConnectError> {
        if self.deliver.is_closed() {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe).into());
        }
        Ok(is_listed(&self.config.trusted_proxies, peer.transport))
    }

    /// Report a refusal to the listener's `accept`, as a bound listener reports it, and return it.
    /// I/O errors are not reported: they are this connector's own, such as a closed listener.
    fn refuse(&self, error: ConnectError) -> ConnectError {
        let reported = match &error {
            ConnectError::Admission(rejected) => ConnectError::Admission(*rejected),
            ConnectError::Proxy(proxy) => ConnectError::Proxy(*proxy),
            ConnectError::Tls(tls) => ConnectError::Tls(io::Error::new(tls.kind(), tls.to_string())),
            _ => return error,
        };
        let _ = self.report.try_send(reported);
        error
    }

    /// Start both ends and hand the server end to the listener, or tell the client to go away
    /// when the accept queue is full.
    fn deliver_pair(
        &self,
        client_stream: tokio::io::DuplexStream,
        server_stream: tokio::io::DuplexStream,
        client: ConnectionConfig,
        peer: PeerAddresses,
        admission: [Option<AdmissionPermit>; 2],
    ) -> Result<ClientConnection, ConnectError> {
        let connection = client_over(client_stream, client, self.config.addr)?;
        let server = self.config.connection.clone();
        match self.deliver.try_reserve() {
            Ok(slot) => slot.send(start_incoming(server_stream, server, peer, admission)),
            Err(mpsc::error::TrySendError::Full(())) => {
                tokio::spawn(async move {
                    let _admission = admission;
                    let mut server_stream = server_stream;
                    if connection::reject_server(&mut server_stream, &server, peer).await {
                        connection::drain_after_goodbye(&mut server_stream, 0).await;
                    }
                });
            }
            Err(mpsc::error::TrySendError::Closed(())) => {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe).into());
            }
        }
        Ok(connection)
    }

    fn admit(
        &self,
        stage: AdmissionStage,
        peer: PeerAddresses,
    ) -> Result<Option<AdmissionPermit>, ConnectError> {
        run_check(self.config.admission.as_ref(), stage, peer)
            .map_err(|rejected| self.refuse(rejected.into()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use cs_proto::{
        Disconnect, DisconnectReason, FrameLimits, Hello, HelloOk, PROTOCOL_VERSION, Platform, Role,
        ServerListRequest,
    };

    use super::*;
    use crate::{AdmissionRejected, Event, Inbound, PreDecodeDecision};

    async fn message<M: std::fmt::Debug>(inbound: &mut Inbound<M>) -> M {
        match inbound.recv().await {
            Some(Event::Message(message)) => message,
            other => panic!("expected a message, got {other:?}"),
        }
    }

    async fn closed<M: std::fmt::Debug>(inbound: &mut Inbound<M>) -> DisconnectReason {
        match inbound.recv().await {
            Some(Event::Closed { reason }) => reason,
            other => panic!("expected the close, got {other:?}"),
        }
    }

    async fn close_info<M: std::fmt::Debug>(inbound: &mut Inbound<M>) -> crate::CloseInfo {
        match inbound.recv_with_close_info().await {
            Some(Event::Closed { reason }) => reason,
            other => panic!("expected the close, got {other:?}"),
        }
    }

    fn hello() -> ClientMessage {
        ClientMessage::Hello(Hello {
            protocol: PROTOCOL_VERSION,
            client_build: "0.1.0".into(),
            platform: Platform::Linux,
            realm: "synthetic-test".into(),
            role: Role::Login,
            extensions: Vec::new(),
        })
    }

    fn hello_ok() -> ServerMessage {
        ServerMessage::HelloOk(HelloOk {
            protocol: PROTOCOL_VERSION,
            realm_name: "Synthetic ".repeat(6),
            content_release: 1,
            release_hash: vec![7; 32],
            motd: None,
            extensions: Vec::new(),
            registration: false,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn tst_007_memory_pair_carries_typed_messages_both_ways_with_the_chosen_peers() {
        let client_addr = SocketAddr::from(([203, 0, 113, 9], 4242));
        let server_addr = SocketAddr::from(([198, 51, 100, 1], 15100));
        let (client, incoming) = memory_pair(MemoryPair {
            client_addr,
            server_addr,
            server: ConnectionConfig {
                compression_threshold: 16,
                ..ConnectionConfig::default()
            },
            ..MemoryPair::default()
        })
        .unwrap();
        assert_eq!(client.peer, server_addr);
        assert_eq!(incoming.peer.client, client_addr);
        assert_eq!(incoming.peer.transport, client_addr);
        let (to_server, mut from_server) = client.split();
        let (to_client, mut from_client) = incoming.split();

        to_server.try_send(hello()).unwrap();
        assert_eq!(message(&mut from_client).await, hello());
        // A body over the server's compression threshold goes through the real frame writer
        // and reader, and arrives whole.
        let reply = hello_ok();
        to_client.try_send(reply.clone()).unwrap();
        assert_eq!(message(&mut from_server).await, reply);

        to_client.close_after_flush(DisconnectReason::Kicked);
        assert_eq!(closed(&mut from_server).await, DisconnectReason::Kicked);
    }

    #[tokio::test(start_paused = true)]
    async fn tst_007_memory_pair_runs_the_pre_decode_hook_and_the_frame_limits() {
        let (client, incoming) = memory_pair(MemoryPair {
            server: ConnectionConfig {
                frame_limits: FrameLimits {
                    before_login: 64,
                    ..FrameLimits::default()
                },
                ..ConnectionConfig::default()
            },
            ..MemoryPair::default()
        })
        .unwrap();
        let (to_server, mut from_server) = client.split();
        let seen = Arc::new(AtomicUsize::new(0));
        let counted = seen.clone();
        let (_to_client, mut from_client) = incoming.split_with(Box::new(move |id, _| {
            counted.fetch_add(1, Ordering::Relaxed);
            if id == ClientMessage::ServerListRequest(ServerListRequest {}).id() {
                PreDecodeDecision::Drop
            } else {
                PreDecodeDecision::Accept
            }
        }));

        // The hook drops the first message and passes the second.
        to_server
            .try_send(ClientMessage::ServerListRequest(ServerListRequest {}))
            .unwrap();
        to_server.try_send(hello()).unwrap();
        assert_eq!(message(&mut from_client).await, hello());
        assert_eq!(seen.load(Ordering::Relaxed), 2);

        // A frame over the server's pre-login limit is a protocol error on the real reader.
        let ClientMessage::Hello(mut big) = hello() else {
            panic!("hello is a Hello");
        };
        big.client_build = "b".repeat(32);
        big.realm = "r".repeat(64);
        to_server.try_send(ClientMessage::Hello(big)).unwrap();
        assert_eq!(closed(&mut from_client).await, DisconnectReason::ProtocolError);
        assert_eq!(closed(&mut from_server).await, DisconnectReason::ProtocolError);
    }

    #[tokio::test(start_paused = true)]
    async fn tst_007_memory_pair_keeps_the_transport_timers() {
        let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
        let (_to_server, mut from_server) = client.split();
        let (_to_client, mut from_client) = incoming.split();
        // No first message: the server end closes at its deadline, on Tokio's stepped clock.
        let started = Instant::now();
        assert_eq!(closed(&mut from_client).await, DisconnectReason::Timeout);
        assert_eq!(started.elapsed(), Duration::from_secs(5));
        assert_eq!(closed(&mut from_server).await, DisconnectReason::Timeout);
    }

    #[tokio::test(start_paused = true)]
    async fn net_033_either_side_sends_disconnect_with_its_reason_before_closing() {
        let reasons = [
            DisconnectReason::Shutdown,
            DisconnectReason::Kicked,
            DisconnectReason::Banned,
            DisconnectReason::DuplicateLogin,
            DisconnectReason::ProtocolError,
            DisconnectReason::Timeout,
            DisconnectReason::Version,
            DisconnectReason::Maintenance,
            DisconnectReason::Other,
        ];
        for reason in reasons {
            for server_closes in [true, false] {
                let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
                let (to_server, mut from_server) = client.split();
                let (to_client, mut from_client) = incoming.split();
                to_server.try_send(hello()).unwrap();
                assert_eq!(message(&mut from_client).await, hello());
                let (local, remote) = if server_closes {
                    assert!(to_client.close(reason));
                    (
                        close_info(&mut from_client).await,
                        close_info(&mut from_server).await,
                    )
                } else {
                    assert!(to_server.close(reason));
                    (
                        close_info(&mut from_server).await,
                        close_info(&mut from_client).await,
                    )
                };
                // The closing side ends with its own reason; the other learns it from the Disconnect.
                assert_eq!((local.reason, local.peer_disconnect), (reason, None));
                assert_eq!(
                    (remote.reason, remote.peer_disconnect),
                    (reason, Some(Disconnect { reason, detail: None }))
                );
            }
        }

        // A Disconnect follows the messages queued before it, and keeps its detail.
        let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
        let (to_server, _from_server) = client.split();
        let (_to_client, mut from_client) = incoming.split();
        let goodbye = Disconnect {
            reason: DisconnectReason::Other,
            detail: Some("disconnect.test_detail".into()),
        };
        to_server.try_send(hello()).unwrap();
        to_server
            .try_send(ClientMessage::Disconnect(goodbye.clone()))
            .unwrap();
        assert_eq!(message(&mut from_client).await, hello());
        let info = close_info(&mut from_client).await;
        assert_eq!(
            (info.reason, info.peer_disconnect),
            (DisconnectReason::Other, Some(goodbye))
        );
        assert!(from_client.recv().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn tst_007_in_memory_listener_accepts_admits_and_refuses() {
        let blocked = SocketAddr::from(([203, 0, 113, 66], 1));
        let admitted = Arc::new(AtomicUsize::new(0));
        let count = admitted.clone();
        let mut config = MemoryListenerConfig::new(SocketAddr::from(([127, 0, 0, 1], 15100)));
        config.accept_capacity = 1;
        config.admission = Some(Arc::new(move |stage, peer| {
            assert_eq!(stage, AdmissionStage::TcpPeer { trusted_proxy: false });
            if peer.client == blocked {
                return Err(AdmissionRejected);
            }
            count.fetch_add(1, Ordering::Relaxed);
            Ok(None)
        }));
        let (listener, connector) = Listener::in_memory(config).unwrap();
        assert_eq!(listener.local_addr().unwrap(), connector.addr());

        // A refused peer gets the error, and so does the listener.
        assert!(matches!(
            connector.connect(blocked),
            Err(ConnectError::Admission(_))
        ));
        assert!(matches!(listener.accept().await, Err(ConnectError::Admission(_))));

        let from = SocketAddr::from(([203, 0, 113, 5], 2));
        let first = connector.connect(from).unwrap();
        // The accept queue holds one connection: the next is told to disconnect.
        let second = connector.connect(from).unwrap();
        let (_handle, mut inbound) = second.split();
        assert_eq!(closed(&mut inbound).await, DisconnectReason::Other);
        assert_eq!(admitted.load(Ordering::Relaxed), 2);

        let incoming = listener.accept().await.unwrap();
        assert_eq!(incoming.peer.client, from);
        let (to_server, _from_server) = first.split();
        let (_to_client, mut from_client) = incoming.split();
        to_server.try_send(hello()).unwrap();
        assert_eq!(message(&mut from_client).await, hello());

        // With the last connector gone, accept ends as a closed socket does.
        drop(connector);
        assert!(matches!(
            listener.accept().await,
            Err(ConnectError::ListenerClosed)
        ));
    }

    /// A PROXY v2 PROXY command for the IPv4 TCP client `source`:`port`.
    fn proxy_header(source: [u8; 4], port: u16) -> Vec<u8> {
        let mut bytes = crate::proxy::SIGNATURE.to_vec();
        bytes.extend_from_slice(&[0x21, 0x11, 0, 12]);
        bytes.extend_from_slice(&source);
        bytes.extend_from_slice(&[10, 77, 0, 2]);
        bytes.extend_from_slice(&port.to_be_bytes());
        bytes.extend_from_slice(&15100u16.to_be_bytes());
        bytes
    }

    /// NET-005 on the in-memory listener: a listed proxy's header is read by the bound
    /// listener's reader, and the connection's client is the address it names; a LOCAL command
    /// makes no connection; a listed proxy without a header and an unlisted one with a header
    /// are refused as a bound listener refuses them.
    #[tokio::test(start_paused = true)]
    async fn net_005_in_memory_listener_reads_a_listed_proxys_header() {
        let proxy = SocketAddr::from(([10, 77, 0, 1], 41000));
        let refused = SocketAddr::from(([203, 0, 113, 66], 1));
        let stages = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = stages.clone();
        let mut config = MemoryListenerConfig::new(SocketAddr::from(([10, 77, 0, 2], 15100)));
        config.trusted_proxies = vec!["::ffff:10.77.0.1".parse().unwrap()];
        config.admission = Some(Arc::new(move |stage, peer: PeerAddresses| {
            seen.lock().unwrap().push((stage, peer.client));
            if peer.client.ip() == refused.ip() {
                Err(AdmissionRejected)
            } else {
                Ok(None)
            }
        }));
        let (listener, connector) = Listener::in_memory(config).unwrap();
        let take = || std::mem::take(&mut *stages.lock().unwrap());

        let client = SocketAddr::from(([192, 0, 2, 1], 4660));
        let connection = connector
            .connect_through_proxy(
                proxy,
                &proxy_header([192, 0, 2, 1], 4660),
                ConnectionConfig::default(),
            )
            .await
            .unwrap()
            .expect("a PROXY command makes a connection");
        let incoming = listener.accept().await.unwrap();
        assert_eq!(
            incoming.peer,
            PeerAddresses {
                client,
                transport: proxy
            }
        );
        assert_eq!(
            take(),
            [
                (AdmissionStage::TcpPeer { trusted_proxy: true }, proxy),
                (AdmissionStage::ForwardedClient, client)
            ]
        );
        let (to_server, _from_server) = connection.split();
        let (_to_client, mut from_client) = incoming.split();
        to_server.try_send(hello()).unwrap();
        assert_eq!(message(&mut from_client).await, hello());

        // LOCAL: the proxy's own connection, with no client and no connection.
        let mut local = crate::proxy::SIGNATURE.to_vec();
        local.extend_from_slice(&[0x20, 0x00, 0, 0]);
        let health_check = connector
            .connect_through_proxy(proxy, &local, ConnectionConfig::default())
            .await;
        assert!(matches!(health_check, Ok(None)));
        assert_eq!(take(), [(AdmissionStage::TcpPeer { trusted_proxy: true }, proxy)]);

        // A client the admission check refuses.
        assert!(matches!(
            connector
                .connect_through_proxy(
                    proxy,
                    &proxy_header([203, 0, 113, 66], 1),
                    ConnectionConfig::default()
                )
                .await,
            Err(ConnectError::Admission(_))
        ));
        assert!(matches!(listener.accept().await, Err(ConnectError::Admission(_))));
        // A listed proxy must send the header.
        assert!(matches!(
            connector.connect(proxy),
            Err(ConnectError::Proxy(ProxyError::Signature))
        ));
        assert!(matches!(
            listener.accept().await,
            Err(ConnectError::Proxy(ProxyError::Signature))
        ));
        // Anyone else's header is never read as an address.
        take();
        let stranger = SocketAddr::from(([198, 51, 100, 9], 2));
        assert!(matches!(
            connector
                .connect_through_proxy(
                    stranger,
                    &proxy_header([192, 0, 2, 1], 1),
                    ConnectionConfig::default()
                )
                .await,
            Err(ConnectError::Tls(_))
        ));
        assert!(matches!(listener.accept().await, Err(ConnectError::Tls(_))));
        assert_eq!(
            take(),
            [(AdmissionStage::TcpPeer { trusted_proxy: false }, stranger)]
        );
    }

    /// NET-005, NET-031 through `incoming_through_proxy`: the listener's PROXY v2 reader takes
    /// the preface, the connection's client is the address it names and the bytes after it are
    /// the connection's first frame; a LOCAL command makes no connection; a preface cut short
    /// is refused, and one that never ends times out with the handshake.
    #[tokio::test(start_paused = true)]
    async fn net_005_incoming_through_proxy_reads_the_preface_then_frames() {
        let proxy = SocketAddr::from(([10, 77, 0, 1], 41000));
        let hello_frame = cs_proto::FrameWriter::new(cs_proto::Direction::ClientToServer, 4096)
            .write(hello().id(), &hello().encode(0).unwrap())
            .unwrap();

        let (mut client, server) = duplex(DEFAULT_PIPE_BYTES);
        let mut bytes = proxy_header([192, 0, 2, 1], 4660);
        bytes.extend_from_slice(&hello_frame);
        client.write_all(&bytes).await.unwrap();
        let incoming = incoming_through_proxy(server, ConnectionConfig::default(), proxy)
            .await
            .unwrap()
            .expect("a PROXY command makes a connection");
        assert_eq!(
            incoming.peer,
            PeerAddresses {
                client: SocketAddr::from(([192, 0, 2, 1], 4660)),
                transport: proxy,
            }
        );
        let (_to_client, mut from_client) = incoming.split();
        assert_eq!(message(&mut from_client).await, hello());

        let (mut client, server) = duplex(DEFAULT_PIPE_BYTES);
        let mut local = crate::proxy::SIGNATURE.to_vec();
        local.extend_from_slice(&[0x20, 0x00, 0, 0]);
        client.write_all(&local).await.unwrap();
        let local = incoming_through_proxy(server, ConnectionConfig::default(), proxy).await;
        assert!(matches!(local, Ok(None)));

        let (mut client, server) = duplex(DEFAULT_PIPE_BYTES);
        client
            .write_all(&proxy_header([192, 0, 2, 1], 4660)[..20])
            .await
            .unwrap();
        drop(client);
        let cut = incoming_through_proxy(server, ConnectionConfig::default(), proxy).await;
        assert!(matches!(cut, Err(ConnectError::Proxy(ProxyError::Truncated))));

        let (mut client, server) = duplex(DEFAULT_PIPE_BYTES);
        client
            .write_all(&proxy_header([192, 0, 2, 1], 4660)[..20])
            .await
            .unwrap();
        let stalled = incoming_through_proxy(server, ConnectionConfig::default(), proxy).await;
        assert!(matches!(stalled, Err(ConnectError::HandshakeTimeout)));
        drop(client);
    }

    /// ENG-049, ARCH-121: a panicking pre-decode hook, extension hook or admission check is
    /// handled where it runs (a `PanicsHandled` scope, so a process with the crash hook goes
    /// on): the connection closes, or the peer is refused, as before.
    #[tokio::test(start_paused = true)]
    async fn eng_049_a_panicking_hook_or_admission_check_is_handled() {
        const MARKER: &str = "eng-049 cs-net probe";
        let probe = crate::panics::probe::Probe::install(MARKER);

        // The pre-decode hook.
        let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
        let (to_server, mut from_server) = client.split();
        let (_to_client, mut from_client) =
            incoming.split_with(Box::new(|_, _| std::panic::panic_any(MARKER)));
        to_server.try_send(hello()).unwrap();
        assert_eq!(closed(&mut from_client).await, DisconnectReason::Other);
        assert_eq!(closed(&mut from_server).await, DisconnectReason::Other);

        // The extension hook.
        let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
        let (to_server, mut from_server) = client.split();
        let (_to_client, mut from_client) =
            incoming.split_with_extensions(None, Box::new(|_| std::panic::panic_any(MARKER)));
        let frame = crate::ExtensionFrame::new(0x7001, vec![1]).unwrap();
        to_server.try_send_extension(frame).unwrap();
        assert_eq!(closed(&mut from_client).await, DisconnectReason::Other);
        assert_eq!(closed(&mut from_server).await, DisconnectReason::Other);

        // The in-memory listener's admission check.
        let mut config = MemoryListenerConfig::new(SocketAddr::from(([127, 0, 0, 1], 15100)));
        config.admission = Some(Arc::new(|_, _| std::panic::panic_any(MARKER)));
        let (_listener, connector) = Listener::in_memory(config).unwrap();
        assert!(matches!(
            connector.connect(SocketAddr::from(([203, 0, 113, 5], 2))),
            Err(ConnectError::Admission(_))
        ));

        assert_eq!(probe.seen(), [true; 3]);
    }
}
