use std::io;
use std::net::{IpAddr, SocketAddr};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use cs_platform::crash::catch_panic;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep, sleep_until, timeout_at};
use tokio_rustls::TlsAcceptor;
use tracing::instrument::WithSubscriber;

use crate::proxy::ProxyCommand;
use crate::tls::ServerMode;
use crate::{
    AdmissionCheck, AdmissionPermit, AdmissionRejected, AdmissionStage, ConnectError, ConnectionConfig,
    Incoming, ListenerConfig, PeerAddresses, canonical_addr, connection, proxy, tune_socket,
    validate_capacity,
};

/// A bound TCP listener with a shared connection establishment budget.
#[derive(Debug)]
pub struct Listener {
    addr: SocketAddr,
    results: Mutex<AcceptResults>,
    /// The accept loop. `None` for an in-memory listener, which has no socket to accept from.
    task: Option<JoinHandle<()>>,
}

#[derive(Debug)]
struct AcceptResults {
    established: mpsc::Receiver<Incoming>,
    errors: mpsc::Receiver<ConnectError>,
}

impl Listener {
    /// Bind to a configured address and start accepting TCP peers.
    /// Use port zero to let the OS choose the port.
    pub async fn bind(config: ListenerConfig) -> Result<Self, ConnectError> {
        config.connection.validate()?;
        let capacity = config.max_concurrent_handshakes;
        validate_capacity(capacity, "max_concurrent_handshakes")?;
        #[cfg(feature = "dev-plaintext")]
        if matches!(config.tls.0, ServerMode::Plaintext) {
            crate::require_loopback(config.addr)?;
        }

        let socket = bind_named(config.addr, TcpListener::bind).await?;
        let addr = socket.local_addr()?;
        let (deliver, established) = mpsc::channel(capacity);
        let (report, errors) = mpsc::channel(capacity);
        let task = tokio::spawn(run(socket, Arc::new(config), deliver, report).with_current_subscriber());
        Ok(Self {
            addr,
            results: Mutex::new(AcceptResults { established, errors }),
            task: Some(task),
        })
    }

    /// A listener fed by the given queues instead of a socket (the in-memory transport of
    /// [`crate::testing`]). `accept` behaves as it does for a bound listener.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn from_queues(
        addr: SocketAddr,
        established: mpsc::Receiver<Incoming>,
        errors: mpsc::Receiver<ConnectError>,
    ) -> Self {
        Self {
            addr,
            results: Mutex::new(AcceptResults { established, errors }),
            task: None,
        }
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.addr)
    }

    /// Receive a completed connection or an establishment error. Calls can run
    /// concurrently. Under overload, successful connections take precedence and
    /// notifications that exceed the bounded error queue are discarded.
    pub async fn accept(&self) -> Result<Incoming, ConnectError> {
        let AcceptResults { established, errors } = &mut *self.results.lock().await;
        tokio::select! {
            biased;
            Some(incoming) = established.recv() => Ok(incoming),
            Some(error) = errors.recv() => Err(error),
            else => Err(ConnectError::ListenerClosed),
        }
    }
}

/// Binds `addr` with `bind`. A failure names the address and keeps the OS error as its source,
/// so `cs-server run` can show the operator why the listener could not open.
async fn bind_named<T, F, Bound>(addr: SocketAddr, bind: F) -> Result<T, ConnectError>
where
    F: FnOnce(SocketAddr) -> Bound,
    Bound: Future<Output = io::Result<T>>,
{
    bind(addr)
        .await
        .map_err(|source| ConnectError::Bind { addr, source })
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn run(
    listener: TcpListener,
    config: Arc<ListenerConfig>,
    deliver: mpsc::Sender<Incoming>,
    report: mpsc::Sender<ConnectError>,
) {
    let permits = handshake_permits(&config);
    let mut handshakes = JoinSet::new();
    let next_overload_warning = Arc::new(StdMutex::new(Instant::now()));
    let refusals = Arc::new(StdMutex::new(Refusals::new(Instant::now())));
    loop {
        let flush_at = refusals.lock().unwrap_or_else(PoisonError::into_inner).due();
        let accepted = tokio::select! {
            biased;
            Some(result) = handshakes.join_next() => {
                if let Err(error) = result {
                    tracing::error!(reason = %error, "transport handshake task failed");
                }
                continue;
            }
            () = wait_until(flush_at) => {
                let line = refusals.lock().unwrap_or_else(PoisonError::into_inner).flush(Instant::now());
                log_refusals(line);
                continue;
            }
            accepted = listener.accept() => accepted,
        };
        let (socket, remote) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                let backoff = accept_backoff(&error);
                let _ = report.try_send(error.into());
                if let Some(backoff) = backoff {
                    sleep(backoff).await;
                }
                continue;
            }
        };
        let accepted = Instant::now();
        let transport = canonical_addr(remote);
        let peer = PeerAddresses {
            client: transport,
            transport,
        };

        let trusted_proxy = is_trusted_proxy(&config, transport);
        let (permit, admission) = match reserve(&permits, &config, trusted_proxy, peer) {
            Ok(reserved) => reserved,
            Err(error) => {
                refused(&refusals, &report, error);
                continue;
            }
        };
        let config = config.clone();
        let deliver = deliver.clone();
        let report = report.clone();
        let refusals = refusals.clone();
        let next_overload_warning = next_overload_warning.clone();
        // A panic in the handshake task fails that handshake only; the loop logs it.
        handshakes.spawn(crate::panics::handled(
            async move {
                let deadline = accepted + config.connection.handshake_timeout;
                let result = match tune_socket(&socket) {
                    Ok(()) => establish_by(deadline, socket, peer, &config, trusted_proxy).await,
                    Err(error) => Err(error.into()),
                };
                let Established {
                    stream,
                    peer,
                    forwarded_admission,
                } = match result {
                    Ok(Some(connection)) => connection,
                    Ok(None) => return, // PROXY LOCAL health check.
                    Err(error) => {
                        // A timeout is reported as is: `refused` aggregates only refusals.
                        refused(&refusals, &report, error);
                        return;
                    }
                };
                let slot = match deliver.try_reserve() {
                    Ok(slot) => slot,
                    Err(mpsc::error::TrySendError::Full(())) => {
                        warn_overload(&next_overload_warning, peer);
                        match stream {
                            Stream::Tls(mut stream) => {
                                reject(&mut *stream, &config.connection, peer, permit).await;
                            }
                            #[cfg(feature = "dev-plaintext")]
                            Stream::Plaintext(mut socket) => {
                                reject(&mut socket, &config.connection, peer, permit).await;
                            }
                        }
                        return;
                    }
                    Err(mpsc::error::TrySendError::Closed(())) => return,
                };
                let options = config.connection.clone();
                let login_deadline = Some(accepted + options.authenticated_by);
                let admission = [admission, forwarded_admission];
                #[cfg(test)]
                let socket_options = crate::socket_options(match &stream {
                    Stream::Tls(stream) => stream.get_ref().0,
                    #[cfg(feature = "dev-plaintext")]
                    Stream::Plaintext(socket) => socket,
                });
                let connection = match stream {
                    Stream::Tls(stream) => {
                        connection::start(*stream, options, peer, login_deadline, admission, false)
                    }
                    #[cfg(feature = "dev-plaintext")]
                    Stream::Plaintext(socket) => {
                        connection::start(socket, options, peer, login_deadline, admission, true)
                    }
                };
                drop(permit);
                slot.send(Incoming {
                    peer,
                    connection,
                    #[cfg(test)]
                    socket_options,
                });
            }
            .with_current_subscriber(),
        ));
    }
}

/// Refuse an established connection the server cannot take (`Disconnect { other }`), then drain
/// it (NET-033). The handshake permit goes back before the drain, which is no handshake; the
/// caller still holds the admission permits, so the drain counts against the connection caps
/// (LIM-001, LIM-002) until it ends.
async fn reject<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    config: &ConnectionConfig,
    peer: PeerAddresses,
    handshake: OwnedSemaphorePermit,
) {
    let said_goodbye = connection::reject_server(stream, config, peer).await;
    drop(handshake);
    if said_goodbye {
        connection::drain_after_goodbye(stream, 0).await;
    }
}

fn accept_backoff(error: &io::Error) -> Option<Duration> {
    #[cfg(unix)]
    let resource_error = matches!(
        error.raw_os_error(),
        Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM)
    );
    #[cfg(windows)]
    let resource_error = {
        use windows_sys::Win32::Networking::WinSock::{WSA_NOT_ENOUGH_MEMORY, WSAEMFILE, WSAENOBUFS};
        matches!(
            error.raw_os_error(),
            Some(WSAEMFILE | WSAENOBUFS | WSA_NOT_ENOUGH_MEMORY)
        )
    };
    #[cfg(not(any(unix, windows)))]
    let resource_error = false;
    (resource_error || error.kind() == io::ErrorKind::OutOfMemory).then_some(Duration::from_millis(100))
}

/// Interval for forwarding and logging refusals (LIM-020).
const REFUSAL_INTERVAL: Duration = Duration::from_secs(60);

/// Admission and handshake-limit refusals. Each kind reaches `accept` at most once
/// per interval, and all of them are counted in one log line per interval, so a
/// connection flood cannot turn into one notification or log line per refusal.
#[derive(Debug)]
struct Refusals {
    /// Admission refusals and handshake-limit refusals since the last line.
    counts: [u64; 2],
    next_forward: [Instant; 2],
    next_log: Instant,
}

impl Refusals {
    fn new(now: Instant) -> Self {
        Self {
            counts: [0; 2],
            next_forward: [now; 2],
            next_log: now,
        }
    }

    /// Count a refusal; return whether to forward it, and a line to log now.
    fn refuse(&mut self, kind: usize, now: Instant) -> (bool, Option<[u64; 2]>) {
        if let Some(count) = self.counts.get_mut(kind) {
            *count += 1;
        }
        let forward = match self.next_forward.get_mut(kind) {
            Some(next) if now >= *next => {
                *next = now + REFUSAL_INTERVAL;
                true
            }
            _ => false,
        };
        (forward, self.flush(now))
    }

    /// Take the counts for a line if the interval allows.
    fn flush(&mut self, now: Instant) -> Option<[u64; 2]> {
        if self.counts == [0; 2] || now < self.next_log {
            return None;
        }
        self.next_log = now + REFUSAL_INTERVAL;
        Some(std::mem::take(&mut self.counts))
    }

    /// When pending counts can be logged.
    fn due(&self) -> Option<Instant> {
        (self.counts != [0; 2]).then_some(self.next_log)
    }
}

/// Report an establishment error, aggregating refusals.
fn refused(refusals: &StdMutex<Refusals>, report: &mpsc::Sender<ConnectError>, error: ConnectError) {
    let kind = match error {
        ConnectError::Admission(_) => 0,
        ConnectError::HandshakeLimit => 1,
        error => {
            let _ = report.try_send(error);
            return;
        }
    };
    let (forward, line) = refusals
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .refuse(kind, Instant::now());
    if forward {
        let _ = report.try_send(error);
    }
    log_refusals(line);
}

fn log_refusals(line: Option<[u64; 2]>) {
    if let Some([admission, handshake_limit]) = line {
        tracing::warn!(admission, handshake_limit, "transport refused connections");
    }
}

async fn wait_until(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn warn_overload(next_warning: &StdMutex<Instant>, peer: PeerAddresses) {
    let mut next = next_warning.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    if now < *next {
        return;
    }
    *next = now + Duration::from_secs(60);
    drop(next);
    tracing::warn!(peer = %peer.client, "transport delivery queue full");
}

fn admit(
    config: &ListenerConfig,
    stage: AdmissionStage,
    peer: PeerAddresses,
) -> Result<Option<AdmissionPermit>, ConnectError> {
    #[cfg(feature = "dev-plaintext")]
    if matches!(config.tls.0, ServerMode::Plaintext) {
        crate::require_loopback(peer.client)?;
    }
    Ok(run_check(config.admission.as_ref(), stage, peer)?)
}

/// Run an admission check, if there is one. A panicking check refuses the peer.
pub(crate) fn run_check(
    check: Option<&AdmissionCheck>,
    stage: AdmissionStage,
    peer: PeerAddresses,
) -> Result<Option<AdmissionPermit>, AdmissionRejected> {
    match check {
        Some(check) => match catch_panic(AssertUnwindSafe(|| check(stage, peer))) {
            Ok(result) => result,
            Err(_) => {
                tracing::error!(peer = %peer.client, "transport admission check panicked");
                Err(AdmissionRejected)
            }
        },
        None => Ok(None),
    }
}

/// The handshake budget of a listener (LIM-002): its own, or the one it shares with others.
fn handshake_permits(config: &ListenerConfig) -> Arc<Semaphore> {
    config
        .shared_handshake_permits
        .clone()
        .unwrap_or_else(|| Arc::new(Semaphore::new(config.max_concurrent_handshakes)))
}

/// Whether the immediate TCP peer is a listed proxy, whose connections start with a PROXY
/// v2 header (NET-005).
fn is_trusted_proxy(config: &ListenerConfig, transport: SocketAddr) -> bool {
    is_listed(&config.trusted_proxies, transport)
}

/// Whether `transport` (canonical) is one of the listed proxy addresses.
pub(crate) fn is_listed(trusted_proxies: &[IpAddr], transport: SocketAddr) -> bool {
    trusted_proxies
        .iter()
        .any(|ip| ip.to_canonical() == transport.ip())
}

/// Take a handshake permit, then check admission of the TCP peer. The permit comes first, so
/// that a connection refused for lack of one never reaches the admission check and its
/// per-address counters (LIM-002).
fn reserve(
    permits: &Arc<Semaphore>,
    config: &ListenerConfig,
    trusted_proxy: bool,
    peer: PeerAddresses,
) -> Result<(OwnedSemaphorePermit, Option<AdmissionPermit>), ConnectError> {
    let permit = permits
        .clone()
        .try_acquire_owned()
        .map_err(|_| ConnectError::HandshakeLimit)?;
    let admission = admit(config, AdmissionStage::TcpPeer { trusted_proxy }, peer)?;
    Ok((permit, admission))
}

enum Stream<S> {
    Tls(Box<tokio_rustls::server::TlsStream<S>>),
    #[cfg(feature = "dev-plaintext")]
    Plaintext(S),
}

struct Established<S> {
    stream: Stream<S>,
    peer: PeerAddresses,
    forwarded_admission: Option<AdmissionPermit>,
}

/// [`establish`] within the handshake deadline (NET-031): the PROXY preface and TLS together.
/// A connection that runs past it is reported to the listener's timeout hook for its client
/// (LIM-003): the forwarded client once a listed proxy's header has named it, or the TCP peer of
/// a connection without a header. A listed proxy whose own header stalls names no client, and a
/// listed proxy is never limited per address, so neither that nor a header naming the proxy
/// itself is reported.
async fn establish_by<S: AsyncRead + AsyncWrite + Unpin>(
    deadline: Instant,
    socket: S,
    peer: PeerAddresses,
    config: &ListenerConfig,
    trusted_proxy: bool,
) -> Result<Option<Established<S>>, ConnectError> {
    let mut client = (!trusted_proxy).then_some(peer);
    match timeout_at(
        deadline,
        establish(socket, peer, &mut client, config, trusted_proxy),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            if let (Some(client), Some(hook)) = (client, &config.on_handshake_timeout) {
                hook(client);
            }
            Err(ConnectError::HandshakeTimeout)
        }
    }
}

/// Read a listed proxy's PROXY v2 preface and admit the client it names (NET-005), before any
/// other byte of the stream is read. `None` is a LOCAL command: a connection of the proxy's own,
/// such as a health check, that carries no client; it is closed without further reads, log
/// lines or admission. The bound and the in-memory listeners share this.
pub(crate) async fn read_forwarded<S: AsyncRead + Unpin>(
    socket: &mut S,
    mut peer: PeerAddresses,
    admit: impl FnOnce(PeerAddresses) -> Result<Option<AdmissionPermit>, ConnectError>,
) -> Result<Option<(PeerAddresses, Option<AdmissionPermit>)>, ConnectError> {
    match proxy::read_v2(socket).await? {
        ProxyCommand::Local => Ok(None),
        ProxyCommand::Forwarded(client) => {
            peer.client = client;
            let admission = admit(peer)?;
            Ok(Some((peer, admission)))
        }
    }
}

/// Read a listed proxy's preface, then complete TLS. `client` is set to the connection's
/// addresses as soon as its client is known, so that a timeout can name it.
async fn establish<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: S,
    mut peer: PeerAddresses,
    client: &mut Option<PeerAddresses>,
    config: &ListenerConfig,
    trusted_proxy: bool,
) -> Result<Option<Established<S>>, ConnectError> {
    let forwarded_admission = if trusted_proxy {
        let forwarded = read_forwarded(&mut socket, peer, |peer| {
            admit(config, AdmissionStage::ForwardedClient, peer)
        })
        .await?;
        let Some((forwarded, admission)) = forwarded else {
            return Ok(None);
        };
        peer = forwarded;
        // A header naming the proxy itself is a connection of the proxy's own (a health check),
        // which is never limited per address (`Limits::admit`).
        if peer.client.ip() != peer.transport.ip() {
            *client = Some(peer);
        }
        admission
    } else {
        None
    };
    let stream = match &config.tls.0 {
        ServerMode::Tls(tls) => {
            let stream = TlsAcceptor::from(tls.clone())
                .accept(socket)
                .await
                .map_err(ConnectError::Tls)?;
            Stream::Tls(Box::new(stream))
        }
        #[cfg(feature = "dev-plaintext")]
        ServerMode::Plaintext => Stream::Plaintext(socket),
    };
    Ok(Some(Established {
        stream,
        peer,
        forwarded_admission,
    }))
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use tokio::io::{AsyncWriteExt, DuplexStream, duplex};

    use super::*;
    use crate::ClientTls;
    use crate::limits::{Limits, LimitsConfig, ManualClock};
    use crate::proxy::ProxyError;
    use crate::tls::test_support::{connect, pin, self_signed, server_tls};

    const HOST: &str = "proxy.test";
    const SIGNATURE: &[u8] = b"\r\n\r\n\0\r\nQUIT\n";

    fn peer_at(addr: SocketAddr) -> PeerAddresses {
        PeerAddresses {
            client: addr,
            transport: addr,
        }
    }

    /// A PROXY v2 PROXY command for an IPv4 TCP client `source`:`port`.
    fn ipv4_header(source: [u8; 4], port: u16) -> Vec<u8> {
        let mut bytes = SIGNATURE.to_vec();
        bytes.extend_from_slice(&[0x21, 0x11, 0, 12]);
        bytes.extend_from_slice(&source);
        bytes.extend_from_slice(&[127, 0, 0, 1]);
        bytes.extend_from_slice(&port.to_be_bytes());
        bytes.extend_from_slice(&15100u16.to_be_bytes());
        bytes
    }

    type Stages = Arc<StdMutex<Vec<(AdmissionStage, SocketAddr)>>>;

    /// A listener configuration with a self-signed identity and an admission check that
    /// records every stage it sees; the client's pin for that identity.
    fn listener_config(proxies: &[IpAddr]) -> (ListenerConfig, Stages, String) {
        let identity = self_signed(HOST);
        let mut config = ListenerConfig::new(
            SocketAddr::from(([127, 0, 0, 1], 15100)),
            server_tls(identity.cert.der(), &identity.signing_key),
        );
        config.trusted_proxies = proxies.to_vec();
        let stages = Stages::default();
        let seen = stages.clone();
        config.admission = Some(Arc::new(move |stage, peer: PeerAddresses| {
            seen.lock().unwrap().push((stage, peer.client));
            Ok(None)
        }));
        (config, stages, pin(&identity.signing_key))
    }

    /// One connection from `transport` as the accept loop handles it: the listed-proxy check,
    /// then the PROXY preface and TLS, with a client that writes `preface` before its TLS
    /// handshake.
    async fn connect_from(
        config: &ListenerConfig,
        transport: SocketAddr,
        preface: &[u8],
        pin: &str,
    ) -> Result<Option<Established<DuplexStream>>, ConnectError> {
        let (mut client_end, server_end) = duplex(64 * 1024);
        let trusted_proxy = is_trusted_proxy(config, transport);
        let deadline = Instant::now() + config.connection.handshake_timeout;
        let preface = preface.to_vec();
        let policy = ClientTls::from_pins([pin]).unwrap();
        let client = async move {
            client_end.write_all(&preface).await.unwrap();
            // The server may refuse; the test checks the server's side. A client that
            // connects keeps its end open until the server's handshake is done too.
            connect(client_end, policy, HOST).await.ok()
        };
        let (established, _client) = tokio::join!(
            establish_by(deadline, server_end, peer_at(transport), config, trusted_proxy),
            client
        );
        established
    }

    #[tokio::test]
    async fn net_005_proxy_headers_are_honoured_from_listed_proxies_and_refused_from_others() {
        let proxy = SocketAddr::from(([10, 0, 0, 7], 40000));
        let stranger = SocketAddr::from(([198, 51, 100, 9], 40001));
        // A listed address matches its IPv4-mapped IPv6 form too.
        let mapped_proxy: IpAddr = "::ffff:10.0.0.8".parse().unwrap();
        let (config, stages, pin) = listener_config(&[proxy.ip(), mapped_proxy]);
        assert!(is_trusted_proxy(&config, proxy));
        assert!(is_trusted_proxy(&config, SocketAddr::from(([10, 0, 0, 8], 1))));
        assert!(!is_trusted_proxy(&config, stranger));

        // From a listed proxy, the client address is the header's; the transport stays the proxy.
        let header = ipv4_header([192, 0, 2, 1], 4660);
        let established = connect_from(&config, proxy, &header, &pin).await;
        let Ok(Some(established)) = established else {
            panic!(
                "a listed proxy's connection is established: {:?}",
                established.err()
            );
        };
        assert_eq!(established.peer.client, SocketAddr::from(([192, 0, 2, 1], 4660)));
        assert_eq!(established.peer.transport, proxy);
        assert!(matches!(established.stream, Stream::Tls(_)));
        // The forwarded client is admitted as itself, before TLS.
        assert_eq!(
            std::mem::take(&mut *stages.lock().unwrap()),
            [(
                AdmissionStage::ForwardedClient,
                SocketAddr::from(([192, 0, 2, 1], 4660))
            )]
        );

        // A listed proxy's LOCAL health check ends quietly, with no connection.
        let mut local = SIGNATURE.to_vec();
        local.extend_from_slice(&[0x20, 0x00, 0, 0]);
        assert!(matches!(
            connect_from(&config, proxy, &local, &pin).await,
            Ok(None)
        ));

        // A listed proxy must send the header: a bare TLS hello is refused.
        assert!(matches!(
            connect_from(&config, proxy, &[], &pin).await,
            Err(ConnectError::Proxy(ProxyError::Signature))
        ));

        // Anyone else with a PROXY header is refused, and its header is never read as an address.
        assert!(matches!(
            connect_from(&config, stranger, &header, &pin).await,
            Err(ConnectError::Tls(_))
        ));
        assert!(stages.lock().unwrap().is_empty());
        // Without a header the same address connects as itself.
        let Ok(Some(direct)) = connect_from(&config, stranger, &[], &pin).await else {
            panic!("an unlisted address without a header is established");
        };
        assert_eq!(direct.peer, peer_at(stranger));
    }

    /// A log of everything at `warn` and above written while it is the thread's default.
    #[derive(Clone, Default)]
    struct Warnings(Arc<StdMutex<Vec<u8>>>);

    impl io::Write for Warnings {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Warnings {
        fn capture(&self) -> tracing::subscriber::DefaultGuard {
            let writer = self.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::WARN)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            tracing::subscriber::set_default(subscriber)
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    /// One connection from `transport` as the accept loop runs it: the handshake budget and the
    /// admission of the TCP peer, then the PROXY preface and TLS, from a peer that writes
    /// `preface` and closes. Returns what reaches `accept`: nothing for a connection that ends
    /// quietly, or the establishment error, after `refused` has counted it.
    async fn probe(
        config: &ListenerConfig,
        permits: &Arc<Semaphore>,
        refusals: &StdMutex<Refusals>,
        transport: SocketAddr,
        preface: &[u8],
    ) -> Option<ConnectError> {
        let (report, mut reported) = mpsc::channel(4);
        let peer = peer_at(transport);
        let trusted_proxy = is_trusted_proxy(config, transport);
        let result = match reserve(permits, config, trusted_proxy, peer) {
            Ok((_permit, _admission)) => {
                let (mut client_end, server_end) = duplex(1024);
                client_end.write_all(preface).await.unwrap();
                drop(client_end);
                let deadline = Instant::now() + config.connection.handshake_timeout;
                establish_by(deadline, server_end, peer, config, trusted_proxy).await
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(None) => None,
            Ok(Some(_)) => panic!("a connection that closed after its preface was established"),
            Err(error) => {
                refused(refusals, &report, error);
                reported.try_recv().ok()
            }
        }
    }

    /// The forwarder's health checks (NET-005, LIM-001 to LIM-004, LIM-020): HAProxy's `check`
    /// with `send-proxy-v2` connects from the listed proxy, sends a PROXY v2 header (LOCAL, or a
    /// PROXY command with the check connection's own addresses) or nothing, and closes before
    /// TLS. Two checks a minute on each of a login and five world listeners (twelve a minute
    /// from the proxy, more than LIM-001's ten new connections an address), for two hours,
    /// leave every limit counter where it was, refuse nothing and log nothing at `warn`.
    #[tokio::test]
    async fn net_005_forwarder_health_checks_count_against_no_limit_and_log_below_warn() {
        // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::net_005_forwarder_health_checks_count_against_no_limit_and_log_below_warn"
        )) {
            return;
        }
        let proxy = SocketAddr::from(([10, 77, 0, 1], 41000));
        let clock = ManualClock::new();
        let limits = Limits::with_clock(LimitsConfig::default(), Arc::new(clock.clone())).unwrap();
        let listeners: Vec<ListenerConfig> = (15100..15106)
            .map(|port| {
                let (mut config, _stages, _pin) = listener_config(&[proxy.ip()]);
                config.addr = SocketAddr::from(([10, 77, 0, 2], port));
                limits.install(&mut config);
                config
            })
            .collect();
        let permits = Arc::new(Semaphore::new(200));
        let refusals = StdMutex::new(Refusals::new(Instant::now()));
        let mut local = SIGNATURE.to_vec();
        local.extend_from_slice(&[0x20, 0x00, 0, 0]);
        // LOCAL may carry addresses (and TLVs), which are skipped unread.
        let mut local_with_addresses = SIGNATURE.to_vec();
        local_with_addresses.extend_from_slice(&[
            0x20, 0x11, 0, 12, 10, 77, 0, 1, 10, 77, 0, 2, 0xA0, 0x28, 0x3B, 0x1C,
        ]);
        // A PROXY command naming the check connection itself: the proxy's address and port.
        let mut own = ipv4_header([10, 77, 0, 1], 41000);
        own.truncate(own.len() - 6);
        own.extend_from_slice(&[10, 77, 0, 2, 0xA0, 0x28, 0x3B, 0x1C]);

        let warnings = Warnings::default();
        let _capture = warnings.capture();
        tracing::warn!("capture probe");
        assert!(warnings.text().contains("capture probe"));
        warnings.0.lock().unwrap().clear();

        for _ in 0..240 {
            for config in &listeners {
                for preface in [&local[..], &local_with_addresses] {
                    assert!(probe(config, &permits, &refusals, proxy, preface).await.is_none());
                }
                assert!(matches!(
                    probe(config, &permits, &refusals, proxy, &own).await,
                    Some(ConnectError::Tls(_))
                ));
                assert!(matches!(
                    probe(config, &permits, &refusals, proxy, &[]).await,
                    Some(ConnectError::Proxy(ProxyError::Truncated))
                ));
            }
            clock.advance(Duration::from_secs(30));
            limits.maintain();
        }
        let stats = limits.stats();
        assert_eq!(
            (
                stats.connections,
                stats.tracked_addresses,
                stats.auto_blocks,
                stats.logged_addresses
            ),
            (0, 0, 0, 0)
        );
        assert!(!limits.is_blocked(proxy.ip()));
        assert_eq!(refusals.lock().unwrap().due(), None);
        assert_eq!(permits.available_permits(), 200);
        assert_eq!(warnings.text(), "");

        // A PROXY command naming any other address is that client's connection, and counts as
        // a new connection from it (LIM-001), whether or not anything follows the header.
        let other = ipv4_header([192, 0, 2, 44], 50000);
        assert!(
            probe(&listeners[0], &permits, &refusals, proxy, &other)
                .await
                .is_some()
        );
        assert_eq!(limits.stats().tracked_addresses, 1);
        assert_eq!(limits.stats().connections, 0);
        assert_eq!(warnings.text(), "");

        // The refusal line the checks never wrote reaches this capture when there is one to write.
        log_refusals(Some([1, 0]));
        assert!(
            warnings.text().contains("transport refused connections"),
            "{}",
            warnings.text()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn net_031_tls_and_proxy_prefaces_share_the_5_s_handshake_timeout() {
        let proxy = SocketAddr::from(([10, 0, 0, 7], 40000));
        let (config, _stages, _pin) = listener_config(&[proxy.ip()]);
        assert_eq!(config.connection.handshake_timeout, Duration::from_secs(5));
        // A TLS hello that stops after its first bytes, and half a PROXY header from a listed proxy.
        for (from, stalled) in [
            (SocketAddr::from(([198, 51, 100, 9], 1)), &[22u8, 3, 1][..]),
            (proxy, SIGNATURE),
        ] {
            let (mut client_end, server_end) = duplex(1024);
            client_end.write_all(stalled).await.unwrap();
            let started = Instant::now();
            let result = establish_by(
                started + config.connection.handshake_timeout,
                server_end,
                peer_at(from),
                &config,
                is_trusted_proxy(&config, from),
            )
            .await;
            assert!(matches!(result, Err(ConnectError::HandshakeTimeout)));
            assert_eq!(started.elapsed(), Duration::from_secs(5));
        }
    }

    /// LIM-003, LIM-004, NET-005: a handshake that runs past the timeout is a strike against its
    /// client. Behind a listed proxy that is the client the PROXY header names, never the proxy:
    /// a proxy whose own header stalls, or whose header names itself, strikes no one. A direct
    /// peer that stalls its TLS hello strikes itself.
    #[tokio::test(start_paused = true)]
    async fn lim_003_a_stalled_handshake_strikes_its_forwarded_client_and_never_the_proxy() {
        let proxy = SocketAddr::from(([10, 0, 0, 7], 40000));
        let direct = SocketAddr::from(([203, 0, 113, 30], 40001));
        let forwarded = SocketAddr::from(([198, 51, 100, 20], 50000));
        let limits = Limits::with_clock(
            LimitsConfig {
                auto_block_violations: 2,
                ..LimitsConfig::default()
            },
            Arc::new(ManualClock::new()),
        )
        .unwrap();
        let (mut config, _stages, _pin) = listener_config(&[proxy.ip()]);
        limits.install(&mut config);
        assert!(config.on_handshake_timeout.is_some());
        let stall = |from: SocketAddr, preface: Vec<u8>| {
            let config = config.clone();
            async move {
                let (mut client_end, server_end) = duplex(1024);
                client_end.write_all(&preface).await.unwrap();
                let started = Instant::now();
                let result = establish_by(
                    started + config.connection.handshake_timeout,
                    server_end,
                    peer_at(from),
                    &config,
                    is_trusted_proxy(&config, from),
                )
                .await;
                assert!(matches!(result, Err(ConnectError::HandshakeTimeout)));
                assert_eq!(started.elapsed(), Duration::from_secs(5));
                drop(client_end);
            }
        };
        let mut through_proxy = ipv4_header([198, 51, 100, 20], 50000);
        // The header, then the first bytes of a TLS hello, and nothing more.
        through_proxy.extend_from_slice(&[22, 3, 1]);
        let mut naming_itself = ipv4_header([10, 0, 0, 7], 40000);
        naming_itself.extend_from_slice(&[22, 3, 1]);

        for _ in 0..3 {
            stall(proxy, SIGNATURE.to_vec()).await;
            stall(proxy, naming_itself.clone()).await;
        }
        assert!(!limits.is_blocked(proxy.ip()));
        assert_eq!(limits.stats().logged_addresses, 0);

        stall(proxy, through_proxy.clone()).await;
        assert!(!limits.is_blocked(forwarded.ip()));
        stall(proxy, through_proxy).await;
        assert!(limits.is_blocked(forwarded.ip()));
        assert!(!limits.is_blocked(proxy.ip()));

        stall(direct, vec![22, 3, 1]).await;
        stall(direct, vec![22, 3, 1]).await;
        assert!(limits.is_blocked(direct.ip()));
        assert_eq!(limits.stats().auto_blocks, 2);
    }

    /// The only unencrypted mode is the developer build's loopback plaintext: every peer, a
    /// forwarded client included, must be a loopback address.
    #[cfg(feature = "dev-plaintext")]
    #[test]
    fn net_001_plaintext_admits_loopback_peers_only() {
        let config = ListenerConfig::new(
            SocketAddr::from(([127, 0, 0, 1], 15100)),
            crate::ServerTls::dev_plaintext(),
        );
        for addr in ["127.0.0.1:1", "[::1]:1", "[::ffff:127.0.0.1]:1"] {
            let peer = peer_at(addr.parse().unwrap());
            assert!(admit(&config, AdmissionStage::TcpPeer { trusted_proxy: false }, peer).is_ok());
            assert!(admit(&config, AdmissionStage::ForwardedClient, peer).is_ok());
        }
        for addr in ["192.0.2.1:1", "[2001:db8::1]:1", "[::ffff:192.0.2.1]:1"] {
            let peer = peer_at(addr.parse().unwrap());
            for stage in [
                AdmissionStage::TcpPeer { trusted_proxy: false },
                AdmissionStage::ForwardedClient,
            ] {
                assert!(matches!(
                    admit(&config, stage, peer),
                    Err(ConnectError::LoopbackRequired)
                ));
            }
        }
    }

    #[test]
    fn lim_002_server_wide_connection_and_handshake_budgets() {
        let limits = Limits::with_clock(LimitsConfig::default(), Arc::new(ManualClock::new())).unwrap();
        let (mut config, _stages, _pin) = listener_config(&[]);
        limits.install(&mut config);
        assert_eq!(config.max_concurrent_handshakes, 200);
        let permits = handshake_permits(&config);
        // Each connection from its own address, so only the server-wide limits apply.
        let peer = |n: u32| {
            let [a, b, c, d] = (0x0A00_0000u32 + n).to_be_bytes();
            peer_at(SocketAddr::from(([a, b, c, d], 40000)))
        };

        // 200 handshakes at once; the next connection is closed before its admission check.
        let mut handshakes: Vec<_> = (0..200)
            .map(|n| reserve(&permits, &config, false, peer(n)).unwrap())
            .collect();
        assert!(matches!(
            reserve(&permits, &config, false, peer(200)),
            Err(ConnectError::HandshakeLimit)
        ));
        assert_eq!(limits.stats().connections, 200);

        // A finished handshake returns its permit; the connection keeps its server-wide slot.
        let mut connections: Vec<_> = handshakes
            .drain(..)
            .map(|(_permit, admission)| admission)
            .collect();
        for n in 200..2000 {
            let (_permit, admission) = reserve(&permits, &config, false, peer(n)).unwrap();
            connections.push(admission);
        }
        assert_eq!(limits.stats().connections, 2000);
        assert!(matches!(
            reserve(&permits, &config, false, peer(2000)),
            Err(ConnectError::Admission(_))
        ));
        // A closed connection frees its slot for the next.
        connections.pop();
        assert!(reserve(&permits, &config, false, peer(2001)).is_ok());
        assert_eq!(limits.stats().connections, 1999);
    }

    #[test]
    fn refusals_are_forwarded_once_per_kind_and_logged_once_per_interval() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut refusals = Refusals::new(start);
        assert_eq!(refusals.due(), None);
        assert_eq!(refusals.refuse(0, start), (true, Some([1, 0])));
        assert_eq!(refusals.refuse(0, start), (false, None));
        assert_eq!(refusals.refuse(1, at(1)), (true, None));
        assert_eq!(refusals.refuse(1, at(2)), (false, None));
        assert_eq!(refusals.due(), Some(at(60)));
        assert_eq!(refusals.flush(at(59)), None);
        assert_eq!(refusals.flush(at(60)), Some([1, 2]));
        assert_eq!(refusals.due(), None);
        assert_eq!(refusals.refuse(0, at(61)), (true, None));
        assert_eq!(refusals.due(), Some(at(120)));
    }

    /// SRV-001: a bind failure names the address and keeps the OS's reason (shown by `cs-server
    /// run`); an address in use fails at once.
    #[tokio::test]
    async fn srv_001_a_bind_failure_names_the_address_and_keeps_the_os_reason() {
        let addr = SocketAddr::from(([127, 0, 0, 1], 15100));
        let error = bind_named(addr, |_| async {
            Err::<(), _>(io::Error::new(
                io::ErrorKind::AddrInUse,
                "only one usage of each socket address",
            ))
        })
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "could not listen on 127.0.0.1:15100");
        let source = std::error::Error::source(&error).unwrap();
        assert_eq!(source.to_string(), "only one usage of each socket address");
        assert!(matches!(
            error,
            ConnectError::Bind { addr: at, source } if at == addr && source.kind() == io::ErrorKind::AddrInUse
        ));
    }

    /// NET-005: `accept` reports the listener's own end as its own variant, never as an I/O
    /// error kind a single connection could also produce.
    #[tokio::test]
    async fn net_005_a_closed_listener_is_its_own_signal() {
        let (deliver, established) = mpsc::channel(1);
        let (report, errors) = mpsc::channel(1);
        let listener = Listener::from_queues(SocketAddr::from(([127, 0, 0, 1], 15100)), established, errors);
        report
            .try_send(io::Error::from(io::ErrorKind::BrokenPipe).into())
            .unwrap();
        assert!(matches!(
            listener.accept().await,
            Err(ConnectError::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe
        ));
        drop((deliver, report));
        assert!(matches!(
            listener.accept().await,
            Err(ConnectError::ListenerClosed)
        ));
    }

    #[test]
    fn accept_backoff_is_limited_to_resource_errors() {
        let backoff = Some(Duration::from_millis(100));
        assert_eq!(accept_backoff(&io::ErrorKind::OutOfMemory.into()), backoff);
        for kind in [
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::Interrupted,
            io::ErrorKind::ConnectionReset,
        ] {
            assert_eq!(accept_backoff(&kind.into()), None, "{kind:?}");
        }
        #[cfg(unix)]
        {
            for code in [libc::EMFILE, libc::ENFILE, libc::ENOBUFS, libc::ENOMEM] {
                assert_eq!(
                    accept_backoff(&io::Error::from_raw_os_error(code)),
                    backoff,
                    "{code}"
                );
            }
            assert_eq!(
                accept_backoff(&io::Error::from_raw_os_error(libc::ECONNABORTED)),
                None
            );
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Networking::WinSock::{
                WSA_NOT_ENOUGH_MEMORY, WSAECONNABORTED, WSAEMFILE, WSAENOBUFS,
            };
            for code in [WSAEMFILE, WSAENOBUFS, WSA_NOT_ENOUGH_MEMORY] {
                assert_eq!(
                    accept_backoff(&io::Error::from_raw_os_error(code)),
                    backoff,
                    "{code}"
                );
            }
            assert_eq!(
                accept_backoff(&io::Error::from_raw_os_error(WSAECONNABORTED)),
                None
            );
        }
    }

    /// ENG-049, ARCH-121: a panicking admission check is handled where it runs (a
    /// `PanicsHandled` scope, so a process with the crash hook goes on), and refuses the peer.
    #[test]
    fn eng_049_a_panicking_admission_check_is_handled_and_refuses() {
        const MARKER: &str = "eng-049 cs-net listener probe";
        let probe = crate::panics::probe::Probe::install(MARKER);
        let (mut config, _stages, _pin) = listener_config(&[]);
        config.admission = Some(Arc::new(|_, _| std::panic::panic_any(MARKER)));
        let peer = peer_at(SocketAddr::from(([203, 0, 113, 5], 2)));
        let stage = AdmissionStage::TcpPeer { trusted_proxy: false };
        assert!(matches!(
            admit(&config, stage, peer),
            Err(ConnectError::Admission(_))
        ));
        assert_eq!(probe.seen(), [true]);
    }
}
