//! Nonblocking client session adapter over cs-net (GST-195, GST-197, SES-030), with the network thread's queues
//! and round-trip pings (ENG-090, ENG-091, ENG-093, ENG-095).

mod mapping;
mod queues;
mod runtime;
#[cfg(test)]
pub(crate) use mapping::test_wire;
#[cfg(test)]
mod tests;

use std::{
    fmt, io,
    net::IpAddr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU16, AtomicU64, Ordering},
        mpsc as thread_channel,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_net::ClientTls;
use tokio::sync::{Notify, mpsc, oneshot};

use queues::{BacklogWarning, RecvQueue, RttProbe, SendQueue};
pub use queues::{MIB, NetConfig, NetStats};

use crate::{
    front::{
        messages::{ClientMessage, SessionRole},
        session::{Destination, OutboxMessage, SessionError, SessionEvent, SessionPort},
    },
    session::messages::ClientMessage as WorldRequest,
};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

type WireRequest = cs_proto::ClientMessage;

/// The frame-loop end of the network session. The runtime thread owns all sockets.
///
/// The front end drives Hello, ticket redemption and loading through the same
/// session interface it uses with the offline stub.
#[derive(Debug)]
pub struct NetSessionPort {
    start: Option<mpsc::Sender<runtime::Connect>>,
    thread: Option<JoinHandle<()>>,
    finished: thread_channel::Receiver<()>,
    login: Option<RolePort>,
    world: Option<RolePort>,
    poll_first: SessionRole,
    dropped: mapping::DroppedMessages,
    wrong_state_requests: Arc<AtomicU64>,
    config: NetConfig,
    backlog: BacklogWarning,
    /// Reused to measure the frame bytes of outbound messages.
    scratch: Vec<u8>,
}

#[derive(Debug)]
struct RolePort {
    shared: Arc<Shared>,
    // Dropping this requests a flush and close, even when the queues are full.
    _cancel: oneshot::Sender<()>,
}

/// One connection's queues between the frame thread and the network thread. Each lock is held briefly and never
/// while waiting; the notifications wake the network thread.
struct Shared {
    /// The receive queue (ENG-091). The network thread closes it when it has finished with the connection.
    recv: Mutex<RecvQueue<SessionEvent>>,
    /// The outbound queue (ENG-095).
    send: Mutex<SendQueue<WireRequest>>,
    /// Round-trip times (ENG-090). The transport's reader records `Pong`s here.
    rtt: Mutex<RttProbe>,
    /// The frame thread took an entry from the receive queue.
    recv_space: Notify,
    /// The frame thread queued an outbound message.
    send_ready: Notify,
    /// The negotiated protocol minor version, for measuring outbound frames.
    minor: AtomicU16,
    /// Tests of ENG-049: the network thread panics once the connection is up.
    #[cfg(test)]
    panic_when_connected: std::sync::atomic::AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn new(config: &NetConfig) -> Self {
        Self {
            recv: Mutex::new(RecvQueue::new(config)),
            send: Mutex::new(SendQueue::new(config)),
            rtt: Mutex::default(),
            recv_space: Notify::new(),
            send_ready: Notify::new(),
            minor: AtomicU16::new(0),
            #[cfg(test)]
            panic_when_connected: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn recv(&self) -> MutexGuard<'_, RecvQueue<SessionEvent>> {
        lock(&self.recv)
    }

    fn send(&self) -> MutexGuard<'_, SendQueue<WireRequest>> {
        lock(&self.send)
    }

    fn rtt(&self) -> MutexGuard<'_, RttProbe> {
        lock(&self.rtt)
    }
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

/// The frame bytes of an outbound message encoded at `minor` (ENG-095).
fn request_bytes(request: &WireRequest, minor: u16, scratch: &mut Vec<u8>) -> usize {
    scratch.clear();
    // A message that does not encode is refused by the transport; count its header.
    let _ = request.encode_into(scratch, minor);
    queues::frame_bytes(scratch.len())
}

impl NetSessionPort {
    /// Start the runtime thread with one trust policy for both role connections and the default network settings.
    pub fn new(tls: ClientTls) -> io::Result<Self> {
        Self::with_config(tls, NetConfig::default())
    }

    /// Start the runtime thread with one trust policy for both role connections and the `engine.*` network
    /// settings (ENG-140).
    pub fn with_config(tls: ClientTls, config: NetConfig) -> io::Result<Self> {
        // Construct the runtime first so startup errors reach the caller synchronously.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (start, connections) = mpsc::channel(4);
        let (notify_finished, finished) = thread_channel::channel();
        let wrong_state_requests = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&wrong_state_requests);
        let thread = thread::Builder::new().name("cs-net".into()).spawn(move || {
            // ENG-049: a panic here closes the connection (the session's task is caught and its queue closed),
            // which the screens treat as lost; it is not a crash (PLAT-061).
            let _handled = cs_platform::crash::PanicsHandled::enter();
            runtime.block_on(runtime::run(connections, tls, counter));
            // Outstanding OS lookups may outlive a cancelled dial.
            runtime.shutdown_background();
            let _ = notify_finished.send(());
        })?;
        Ok(Self {
            start: Some(start),
            thread: Some(thread),
            finished,
            login: None,
            world: None,
            poll_first: SessionRole::Login,
            dropped: mapping::DroppedMessages::default(),
            wrong_state_requests,
            config,
            backlog: BacklogWarning::new(config.backlog_warn),
            scratch: Vec::new(),
        })
    }

    /// The network statistics of the role's connection, if it has one (ENG-121): receive-queue depth and oldest
    /// age, the backlog (ENG-093), outbound bytes and round-trip times.
    pub fn stats(&self, role: SessionRole) -> Option<NetStats> {
        let port = match role {
            SessionRole::Login => self.login.as_ref(),
            SessionRole::World => self.world.as_ref(),
        }?;
        let now = Instant::now();
        let (recv_depth, recv_bytes, oldest_age) = {
            let recv = port.shared.recv();
            (recv.len(), recv.bytes(), recv.oldest_age(now))
        };
        let send_bytes = port.shared.send().bytes();
        let rtt = port.shared.rtt();
        Some(NetStats {
            recv_depth,
            recv_bytes,
            oldest_age,
            backlog: oldest_age.is_some_and(|age| self.backlog.is_backlog(age)),
            send_bytes,
            rtt_last: rtt.last(),
            rtt_mean: rtt.mean(),
        })
    }

    /// Number of outbound requests discarded because of their session state, across both roles.
    pub fn wrong_state_requests(&self) -> u64 {
        self.wrong_state_requests.load(Ordering::Relaxed)
    }

    /// Close both roles and stop the network thread. Call during teardown, outside the frame loop.
    pub fn shutdown(&mut self) {
        self.close(SessionRole::Login);
        self.close(SessionRole::World);
        self.start = None;
        let Some(thread) = self.thread.take() else { return };
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let _ = self.finished.recv_timeout(SHUTDOWN_TIMEOUT);
        while !thread.is_finished() && Instant::now() < deadline {
            thread::yield_now();
        }
        if thread.is_finished() {
            if thread.join().is_err() {
                tracing::error!("client network thread failed");
            }
        } else {
            tracing::warn!("client network shutdown timed out");
        }
    }

    fn role(&mut self, role: SessionRole) -> &mut Option<RolePort> {
        match role {
            SessionRole::Login => &mut self.login,
            SessionRole::World => &mut self.world,
        }
    }

    /// Queue a request for the network thread. A full outbound queue refuses it (ENG-095).
    fn send_request(&mut self, role: SessionRole, request: Option<WireRequest>) -> Result<(), SessionError> {
        let Some(request) = request else { return Ok(()) };
        let port = match role {
            SessionRole::Login => self.login.as_ref(),
            SessionRole::World => self.world.as_ref(),
        }
        .ok_or_else(|| SessionError::socket(0))?;
        let shared = &port.shared;
        if shared.recv().is_closed() {
            return Err(SessionError::socket(0));
        }
        let bytes = request_bytes(&request, shared.minor.load(Ordering::Acquire), &mut self.scratch);
        shared
            .send()
            .offer(request, bytes, Instant::now())
            .map_err(|_| SessionError::socket(0))?;
        shared.send_ready.notify_one();
        Ok(())
    }

    /// The wire request of an outbox message; `None` for one the network session does not support.
    fn wire_request(&mut self, message: OutboxMessage) -> Option<WireRequest> {
        match message {
            OutboxMessage::Front(_, message) => mapping::front_request(message, &mut self.dropped),
            OutboxMessage::World(message) => mapping::world_request(message, &mut self.dropped),
            OutboxMessage::M10(message) => Some(mapping::m10_request(message)),
            OutboxMessage::M11(message) => Some(mapping::m11_request(message)),
            OutboxMessage::M12(message) => Some(mapping::war_request(message)),
            OutboxMessage::M13(message) => mapping::m13_request(message, &mut self.dropped),
        }
    }

    /// Queues one connection's part of an F8 batch (ENG-094) under one lock of its outbound queue and wakes the
    /// network thread once, so that it takes the part whole. Each message is answered as `send_request` answers it.
    fn send_part(
        &mut self,
        role: SessionRole,
        part: Vec<OutboxMessage>,
        results: &mut Vec<(Destination, Result<(), SessionError>)>,
    ) {
        let shared = match role {
            SessionRole::Login => self.login.as_ref(),
            SessionRole::World => self.world.as_ref(),
        }
        .map(|port| Arc::clone(&port.shared))
        .filter(|shared| !shared.recv().is_closed());
        let minor = shared
            .as_ref()
            .map_or(0, |shared| shared.minor.load(Ordering::Acquire));
        let requests: Vec<_> = part
            .into_iter()
            .map(|message| {
                let destination = message.destination();
                let request = self.wire_request(message).map(|request| {
                    let bytes = request_bytes(&request, minor, &mut self.scratch);
                    (request, bytes)
                });
                (destination, request)
            })
            .collect();
        let Some(shared) = shared else {
            results.extend(requests.into_iter().map(|(destination, request)| {
                (
                    destination,
                    request.map_or(Ok(()), |_| Err(SessionError::socket(0))),
                )
            }));
            return;
        };
        let now = Instant::now();
        let mut queued = false;
        {
            let mut send = shared.send();
            for (destination, request) in requests {
                let result = request.map_or(Ok(()), |(request, bytes)| {
                    send.offer(request, bytes, now)
                        .map_err(|_| SessionError::socket(0))
                });
                queued |= result.is_ok();
                results.push((destination, result));
            }
        }
        if queued {
            shared.send_ready.notify_one();
        }
    }

    fn poll_role(&mut self, role: SessionRole) -> Option<SessionEvent> {
        let now = Instant::now();
        let slot = match role {
            SessionRole::Login => &mut self.login,
            SessionRole::World => &mut self.world,
        };
        let shared = &slot.as_ref()?.shared;
        let (popped, closed) = {
            let mut recv = shared.recv();
            (recv.pop(now), recv.is_closed())
        };
        let Some((event, waited)) = popped else {
            if closed {
                *slot = None;
                return Some(SessionEvent::Closed(role));
            }
            return None;
        };
        shared.recv_space.notify_one();
        // The entry taken was the oldest queued (ENG-093).
        if let Some(suppressed) = self.backlog.check(waited, now) {
            tracing::warn!(
                ?role,
                waited_ms = waited.as_millis(),
                warn_after_ms = self.config.backlog_warn.as_millis(),
                suppressed,
                "network receive backlog"
            );
        }
        if matches!(event, SessionEvent::ConnectionFailed { .. }) {
            *slot = None;
        }
        Some(event)
    }
}

impl Drop for NetSessionPort {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl SessionPort for NetSessionPort {
    fn connect(&mut self, role: SessionRole, host: &str, port: u16) -> Result<(), SessionError> {
        let shared = Arc::new(Shared::new(&self.config));
        let (cancel, cancelled) = oneshot::channel();
        self.start
            .as_ref()
            .ok_or_else(|| SessionError::socket(0))?
            .try_send(runtime::Connect {
                role,
                host: host.into(),
                port,
                shared: Arc::clone(&shared),
                config: self.config,
                cancelled,
            })
            .map_err(|_| SessionError::socket(0))?;
        *self.role(role) = Some(RolePort {
            shared,
            _cancel: cancel,
        });
        Ok(())
    }

    fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError> {
        let request = mapping::front_request(message, &mut self.dropped);
        self.send_request(role, request)
    }

    fn send_world(&mut self, message: WorldRequest) -> Result<(), SessionError> {
        let request = mapping::world_request(message, &mut self.dropped);
        self.send_request(SessionRole::World, request)
    }

    fn send_m10(&mut self, message: crate::session::m10::ClientMessage) -> Result<(), SessionError> {
        self.send_request(SessionRole::World, Some(mapping::m10_request(message)))
    }

    fn send_m12(&mut self, message: crate::session::war::ClientMessage) -> Result<(), SessionError> {
        self.send_request(SessionRole::World, Some(mapping::war_request(message)))
    }

    fn send_m11(&mut self, message: crate::session::m11::ClientMessage) -> Result<(), SessionError> {
        self.send_request(SessionRole::World, Some(mapping::m11_request(message)))
    }

    fn send_m13(&mut self, message: crate::session::m13::ClientMessage) -> Result<(), SessionError> {
        let request = mapping::m13_request(message, &mut self.dropped);
        self.send_request(SessionRole::World, request)
    }

    /// F8's batch goes to each connection's outbound queue in one piece, in order (ENG-094).
    fn send_batch(&mut self, batch: Vec<OutboxMessage>) -> Vec<(Destination, Result<(), SessionError>)> {
        let mut results = Vec::with_capacity(batch.len());
        let mut batch = batch.into_iter().peekable();
        while let Some(first) = batch.next() {
            let role = first.role();
            let mut part = vec![first];
            while let Some(next) = batch.next_if(|message| message.role() == role) {
                part.push(next);
            }
            self.send_part(role, part, &mut results);
        }
        results
    }

    fn close(&mut self, role: SessionRole) {
        *self.role(role) = None;
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        let first = self.poll_first;
        self.poll_first = match first {
            SessionRole::Login => SessionRole::World,
            SessionRole::World => SessionRole::Login,
        };
        self.poll_role(first).or_else(|| self.poll_role(self.poll_first))
    }

    fn stats(&self, role: SessionRole) -> Option<NetStats> {
        NetSessionPort::stats(self, role)
    }
}

/// Use supplied SPKI pins or platform roots. Developer plaintext requires a loopback IP literal.
pub fn realm_tls(pins: &[[u8; 32]], developer: bool, host: &str) -> io::Result<ClientTls> {
    if cfg!(feature = "dev-plaintext")
        && developer
        && pins.is_empty()
        && host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
    {
        #[cfg(feature = "dev-plaintext")]
        return Ok(ClientTls::dev_plaintext());
    }
    // cs-net's constructor still takes base64 SPKI hashes. Realm already validated the pins.
    ClientTls::from_pins(pins.iter().map(|pin| STANDARD.encode(pin))).map_err(io::Error::other)
}
