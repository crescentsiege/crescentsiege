//! Nonblocking client session adapter over cs-net (GST-195, GST-197, SES-030), with the network thread's queues
//! and round-trip pings (ENG-090, ENG-091, ENG-093, ENG-095).

#[cfg(feature = "dev")]
pub(crate) mod idle;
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

/// TST-050: the `tracing` target of a played sequence's message times, at debug level
/// (`CS_CAPTURE_LOG=sequence_trace=debug`): the requests the client sends and the frame that takes each server
/// message, on the sequence's clock, and each server message the network thread receives, on the network clock
/// ([`NetSessionPort::trace_clock`]), which the replay's lines put beside the sequence's clock at each frame.
pub const SEQUENCE_TRACE: &str = "sequence_trace";

/// TST-050: an event as the sequence trace shows it: a login-role message by name only (it may carry a ticket), a world
/// message whole.
pub(crate) fn traced(event: &SessionEvent) -> String {
    match event {
        SessionEvent::Message { message, .. } => format!("{message:?}")
            .split([' ', '(', '{'])
            .next()
            .unwrap_or_default()
            .to_owned(),
        SessionEvent::WorldMessage(message) => format!("{message:?}"),
        event => format!("{event:?}"),
    }
}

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
    /// The network thread's runtime and its parks, for [`Self::settle`].
    #[cfg(feature = "dev")]
    idle: (tokio::runtime::Handle, Arc<idle::Parks>),
    /// A capture replay's virtual clock, which the network thread keeps in place of the wall clock (Q-2028).
    #[cfg(feature = "dev")]
    clock: Option<VirtualClock>,
    /// TST-050: the start of the network clock of the sequence trace ([`Self::trace_clock`]): the virtual clock's start
    /// in a capture replay, so the clock reads the embedded server's time, else the port's start.
    epoch: Instant,
}

/// Q-2028 (REF-030, NET-031): the network thread's clock in a capture replay. Its runtime's Tokio clock is paused and
/// moves only when the replay moves it ([`NetSessionPort::advance_clock`]) to the time on the replay's clock, so the
/// round-trip pings, the send stall and the transport's own pings and timeouts all count the replay's virtual time, as
/// the embedded server's timers do. The frame thread's stamps on the queues read the same clock.
#[cfg(feature = "dev")]
#[derive(Debug)]
struct VirtualClock {
    handle: tokio::runtime::Handle,
    /// The clock when the runtime started.
    origin: tokio::time::Instant,
    /// While held, a blocking task keeps Tokio from advancing the paused clock by itself whenever the thread is idle;
    /// dropping it lets the clock run freely again, for the thread's shutdown, whose waits must end.
    hold: Option<thread_channel::Sender<()>>,
}

#[cfg(feature = "dev")]
impl VirtualClock {
    fn now(&self) -> Instant {
        let _context = self.handle.enter();
        tokio::time::Instant::now().into_std()
    }

    fn elapsed(&self) -> Duration {
        let _context = self.handle.enter();
        tokio::time::Instant::now().duration_since(self.origin)
    }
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
    /// TST-050: the start of the sequence trace's network clock, the port's ([`NetSessionPort::trace_clock`]).
    epoch: Instant,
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
            epoch: Instant::now(),
        }
    }

    /// TST-050: seconds on the sequence trace's network clock at `now`, a time on the network thread's clock.
    fn trace_clock(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.epoch).as_secs_f64()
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
        Self::start(
            tls,
            config,
            #[cfg(feature = "dev")]
            false,
        )
    }

    /// Q-2028 (REF-030, NET-031): [`Self::with_config`] for a capture replay, whose network thread keeps the replay's
    /// virtual clock: it stands still until the replay runs it on with [`Self::advance_clock`], and every network
    /// timer of the client counts it.
    #[cfg(feature = "dev")]
    pub fn on_virtual_clock(tls: ClientTls, config: NetConfig) -> io::Result<Self> {
        Self::start(tls, config, true)
    }

    fn start(
        tls: ClientTls,
        config: NetConfig,
        #[cfg(feature = "dev")] virtual_clock: bool,
    ) -> io::Result<Self> {
        // Construct the runtime first so startup errors reach the caller synchronously.
        let mut builder = tokio::runtime::Builder::new_current_thread();
        builder.enable_all();
        #[cfg(feature = "dev")]
        let parks = {
            let parks = Arc::new(idle::Parks::default());
            let parked = Arc::clone(&parks);
            builder.on_thread_park(move || parked.parked());
            parks
        };
        #[cfg(feature = "dev")]
        builder.start_paused(virtual_clock);
        let runtime = builder.build()?;
        #[cfg(feature = "dev")]
        let idle = (runtime.handle().clone(), parks);
        #[cfg(feature = "dev")]
        let (clock, held) = if virtual_clock {
            let handle = runtime.handle().clone();
            let origin = {
                let _context = handle.enter();
                tokio::time::Instant::now()
            };
            let (hold, held) = thread_channel::channel::<()>();
            let clock = VirtualClock {
                handle,
                origin,
                hold: Some(hold),
            };
            (Some(clock), Some(held))
        } else {
            (None, None)
        };
        #[cfg(feature = "dev")]
        let epoch = clock
            .as_ref()
            .map_or_else(Instant::now, |clock| clock.origin.into_std());
        #[cfg(not(feature = "dev"))]
        let epoch = Instant::now();
        let (start, connections) = mpsc::channel(4);
        let (notify_finished, finished) = thread_channel::channel();
        let wrong_state_requests = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&wrong_state_requests);
        let thread = thread::Builder::new().name("cs-net".into()).spawn(move || {
            // ENG-049: a panic here closes the connection (the session's task is caught and its queue closed),
            // which the screens treat as lost; it is not a crash (PLAT-061).
            let _handled = cs_platform::crash::PanicsHandled::enter();
            runtime.block_on(async move {
                // Q-2028: Tokio advances a paused clock by itself only while no blocking task runs, so while this one
                // waits, the virtual clock moves only when the replay advances it. It is spawned before the thread
                // first parks.
                #[cfg(feature = "dev")]
                let _hold = held.map(|held| {
                    tokio::task::spawn_blocking(move || {
                        let _ = held.recv();
                    })
                });
                runtime::run(connections, tls, counter).await;
            });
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
            #[cfg(feature = "dev")]
            idle,
            #[cfg(feature = "dev")]
            clock,
            epoch,
        })
    }

    /// TST-050: the sequence trace's network clock now, in seconds: the network thread's clock from the port's start,
    /// which in a capture replay is the virtual clock (Q-2028), counted as the embedded server's.
    pub fn trace_clock(&self) -> f64 {
        self.now().saturating_duration_since(self.epoch).as_secs_f64()
    }

    /// REF-030 (Q-2023): waits until the network thread has run out of work, so that what reached its sockets is read
    /// and queued for [`SessionPort::poll`], and what it took to send is written. A capture replay calls it at a step
    /// boundary, once its embedded server has settled: the step then takes all the server sent, however promptly the
    /// thread ran. It runs three rounds at least, and more while a round still changed its queues.
    ///
    /// On the virtual clock (Q-2028) the thread's look at a busy outbound queue waits for the clock to move, so each
    /// round also wakes every connection's loop, which counts what the transport has written (ENG-095).
    #[cfg(feature = "dev")]
    pub fn settle(&self) -> io::Result<()> {
        const SETTLE_ROUNDS: usize = 3;
        const MAX_ROUNDS: usize = 64;
        const ROUND_WAIT: Duration = Duration::from_secs(10);
        let (handle, parks) = &self.idle;
        let queued = || {
            [SessionRole::Login, SessionRole::World].map(|role| {
                self.stats(role)
                    .map(|stats| (stats.recv_depth, stats.recv_bytes, stats.send_bytes))
            })
        };
        let mut last = queued();
        for round in 1..=MAX_ROUNDS {
            if self.clock.is_some() {
                for port in [&self.login, &self.world].into_iter().flatten() {
                    port.shared.send_ready.notify_one();
                }
            }
            if !parks.round(handle, ROUND_WAIT) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the client's network thread did not go idle",
                ));
            }
            let now = queued();
            if round >= SETTLE_ROUNDS && now == last {
                return Ok(());
            }
            last = now;
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the client's network thread kept receiving",
        ))
    }

    /// Q-2028 (REF-030, NET-031): runs the network thread's virtual clock on to `to`, the time on the replay's clock
    /// (the embedded server's, counted from its start), so the thread's timers fire as they would have by then: its
    /// round-trip pings, its send stall, and the transport's own pings and timeouts. The thread first takes what
    /// already reached it, at the time its clock stands at ([`Self::settle`]), and afterwards finishes what the timers
    /// started, so a step boundary sees the same traffic however promptly the thread runs. Nothing on the wall clock,
    /// or when `to` is not ahead of the thread's clock.
    #[cfg(feature = "dev")]
    pub fn advance_clock(&self, to: Duration) -> io::Result<()> {
        let Some(clock) = &self.clock else {
            return Ok(());
        };
        let now = clock.elapsed();
        if to <= now {
            return Ok(());
        }
        self.settle()?;
        clock.handle.block_on(tokio::time::advance(to - now));
        self.settle()
    }

    /// The clock of the queues' stamps: the network thread's (Q-2028), which is the wall clock outside a replay.
    fn now(&self) -> Instant {
        #[cfg(feature = "dev")]
        if let Some(clock) = &self.clock {
            return clock.now();
        }
        Instant::now()
    }

    /// The network statistics of the role's connection, if it has one (ENG-121): receive-queue depth and oldest
    /// age, the backlog (ENG-093), outbound bytes and round-trip times.
    pub fn stats(&self, role: SessionRole) -> Option<NetStats> {
        let port = match role {
            SessionRole::Login => self.login.as_ref(),
            SessionRole::World => self.world.as_ref(),
        }?;
        let now = self.now();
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
        // Q-2028: the virtual clock runs freely again, so the closes' waits end.
        #[cfg(feature = "dev")]
        if let Some(clock) = &mut self.clock {
            clock.hold = None;
        }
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
            .offer(request, bytes, self.now())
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
        let now = self.now();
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
        let now = self.now();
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
        let mut shared = Shared::new(&self.config);
        shared.epoch = self.epoch;
        let shared = Arc::new(shared);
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
