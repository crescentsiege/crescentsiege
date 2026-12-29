//! Socket ownership, transport state, send batches and backpressure on the runtime thread (ENG-090, ENG-091, ENG-094,
//! ENG-095).

use std::{
    io,
    net::Ipv6Addr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use cs_net::{
    BatchError, BatchFull, BatchSent, ClientConnection, ClientTls, ConnectError, ConnectionConfig,
    ConnectionHandle, Event, Inbound, LimitsPhase, PreDecodeDecision, SendOutcome, connect_with_config,
};
use cs_proto::{
    ClientMessage, DisconnectReason, Ping, Pong, ProtocolVersion, Role, ServerMessage, SessionState,
    StateCheck, check_client_state, state_after_server_message,
};
use tokio::{
    net::lookup_host,
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::{sleep, sleep_until, timeout},
};

use crate::front::{
    messages::SessionRole,
    session::{SessionError, SessionEvent},
};

use super::{
    NetConfig, Shared, mapping,
    queues::{self, Forward, Handed, PING_FRAME_BYTES, PingSchedule, rtt_period},
};

/// How long cs-net lets the application leave a decoded message undelivered, or its outbound queue full, before
/// it closes. The client's own queues decide instead: a full receive queue pauses reading until space frees
/// (ENG-091) and a full outbound queue closes after `engine.send_stall_s` (ENG-095), so cs-net's limits are set
/// far beyond any session.
const TRANSPORT_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// Decoded messages cs-net buffers ahead of the receive queue. Small, so that the receive queue's bounds hold
/// nearly all of what the network thread has read.
const TRANSPORT_INBOUND: usize = 8;

/// How often the network thread looks at an outbound queue that is not empty or is full.
const SEND_POLL: Duration = Duration::from_millis(10);

/// The network thread's clock: Tokio's, which reads the monotonic clock unless a test pauses it, or a capture replay
/// keeps it on the replay's virtual clock (Q-2028). Its round-trip pings, receive-queue stamps and send stall
/// (ENG-090, ENG-091, ENG-095) then step with the transport's own timers.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

pub(super) struct Connect {
    pub role: SessionRole,
    pub host: String,
    pub port: u16,
    pub shared: Arc<Shared>,
    pub config: NetConfig,
    pub cancelled: oneshot::Receiver<()>,
}

/// The transport settings of client connections: NET-030 liveness, with cs-net's application limits left to the
/// client's queues.
fn transport_config() -> ConnectionConfig {
    ConnectionConfig {
        application_stall_timeout: TRANSPORT_WAIT,
        queue_full_timeout: TRANSPORT_WAIT,
        inbound_capacity: TRANSPORT_INBOUND,
        ..ConnectionConfig::default()
    }
}

/// Closes the receive queue when the network thread has finished with the connection, however it ends.
struct Finished(Arc<Shared>);

impl Drop for Finished {
    fn drop(&mut self) {
        self.0.recv().close();
    }
}

pub(super) async fn run(
    mut connections: mpsc::Receiver<Connect>,
    tls: ClientTls,
    wrong_state_requests: Arc<AtomicU64>,
) {
    let mut sessions = JoinSet::new();
    loop {
        tokio::select! {
            request = connections.recv() => {
                let Some(request) = request else { break };
                sessions.spawn(connect(request, tls.clone(), Arc::clone(&wrong_state_requests)));
            }
            result = sessions.join_next(), if !sessions.is_empty() => {
                if let Some(Err(error)) = result {
                    tracing::error!(%error, "client network task failed");
                }
            }
        }
    }
    while sessions.join_next().await.is_some() {}
}

async fn dial(host: &str, port: u16, tls: ClientTls) -> Result<ClientConnection, ConnectError> {
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .filter(|host| host.parse::<Ipv6Addr>().is_ok())
        .unwrap_or(host);
    let config = transport_config();
    let addresses = timeout(config.handshake_timeout, lookup_host((host, port)))
        .await
        .map_err(|_| ConnectError::HandshakeTimeout)??;
    let mut last = ConnectError::Io(io::Error::from(io::ErrorKind::AddrNotAvailable));
    for addr in addresses {
        match connect_with_config(addr, host, tls.clone(), config.clone()).await {
            Ok(connection) => return Ok(connection),
            Err(
                error @ (ConnectError::Io(_)
                | ConnectError::HandshakeTimeout
                | ConnectError::LoopbackRequired),
            ) => {
                last = error;
            }
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

fn connection_error(error: &ConnectError) -> SessionError {
    match error {
        ConnectError::InvalidServerName
        | ConnectError::TrustStore
        | ConnectError::TlsConfig(_)
        | ConnectError::Tls(_) => SessionError::tls(),
        ConnectError::Io(error) => SessionError::socket(error.raw_os_error().unwrap_or_default()),
        _ => SessionError::socket(0),
    }
}

async fn connect(request: Connect, tls: ClientTls, wrong_state_requests: Arc<AtomicU64>) {
    let Connect {
        role,
        host,
        port,
        shared,
        config,
        mut cancelled,
    } = request;
    let _finished = Finished(Arc::clone(&shared));
    let connection = tokio::select! {
        biased;
        _ = &mut cancelled => return,
        result = dial(&host, port, tls) => result,
    };
    match connection {
        Ok(connection) => {
            let (handle, mut incoming) = split(connection, &shared);
            let mut state = State::new(role.into(), &wrong_state_requests);
            tokio::select! {
                biased;
                _ = &mut cancelled => {}
                () = session(role, &handle, &mut incoming, &shared, &config, &mut state) => {}
            }
            // Requests queued before the close still go out ahead of it, as far as the transport takes them.
            shared.send().forward(|batch| state.send_batch(&handle, batch));
            handle.close_after_flush(DisconnectReason::Other);
            // Receiving the terminal event means cs-net finished writing and shut down the stream.
            while let Some(Event::Message(_)) = incoming.recv().await {}
        }
        Err(error) => {
            tracing::debug!(?role, %error, "client connection failed");
            let failed = SessionEvent::ConnectionFailed {
                role,
                error: connection_error(&error),
            };
            // The queue is empty, so the event fits.
            let _ = shared.recv().push(failed, 0, now());
        }
    }
}

/// The two halves of a connection, with the round-trip probe on its reader: the transport answers and consumes
/// `Pong`s itself, and the hook sees each one arrive (ENG-090).
fn split(
    connection: ClientConnection,
    shared: &Arc<Shared>,
) -> (ConnectionHandle<ClientMessage>, Inbound<ServerMessage>) {
    let pong = ServerMessage::Pong(Pong { value: 0 }).id();
    let probe = Arc::clone(shared);
    connection.split_with(Box::new(move |id, _| {
        if id == pong {
            probe.rtt().pong(now());
        }
        PreDecodeDecision::Accept
    }))
}

/// Queue `event` for the frame thread, or give it back while the receive queue is full (ENG-091).
fn offer(shared: &Shared, event: SessionEvent, bytes: usize) -> Option<(SessionEvent, usize)> {
    shared
        .recv()
        .push(event, bytes, now())
        .err()
        .map(|event| (event, bytes))
}

/// Queue `event` for the frame thread, waiting for space.
async fn deliver(shared: &Shared, event: SessionEvent, bytes: usize) {
    let mut held = offer(shared, event, bytes);
    while let Some((event, bytes)) = held {
        shared.recv_space.notified().await;
        held = offer(shared, event, bytes);
    }
}

/// The frame bytes of a decoded server message (ENG-091), measured by encoding it again.
fn message_bytes(message: &ServerMessage, minor: u16, scratch: &mut Vec<u8>) -> usize {
    scratch.clear();
    let _ = message.encode_into(scratch, minor);
    queues::frame_bytes(scratch.len())
}

async fn session(
    role: SessionRole,
    handle: &ConnectionHandle<ClientMessage>,
    incoming: &mut Inbound<ServerMessage>,
    shared: &Shared,
    config: &NetConfig,
    state: &mut State<'_>,
) {
    deliver(shared, SessionEvent::Connected(role), 0).await;
    #[cfg(test)]
    super::tests::panic_if_asked(shared);
    let mut scratch = Vec::new();
    let mut ping = PingSchedule::new(
        rtt_period(config.rtt_interval, transport_config().ping_after),
        now(),
    );
    // A message the receive queue had no room for. While one is held the socket is not read (ENG-091).
    let mut held: Option<(SessionEvent, usize)> = None;
    let mut stalled = false;
    loop {
        // Hand the frame thread's requests to the transport, and close if the queue stayed full (ENG-095).
        let busy = {
            let mut send = shared.send();
            send.written(handle.stats().outbound_queued);
            send.forward(|batch| state.send_batch(handle, batch));
            if !stalled && send.stalled(now(), config.send_stall) {
                stalled = true;
                tracing::warn!(
                    ?role,
                    stall_s = config.send_stall.as_secs_f32(),
                    "outbound queue stayed full"
                );
                handle.close(DisconnectReason::Timeout);
            }
            send.is_busy()
        };
        shared.minor.store(handle.protocol_minor(), Ordering::Release);
        tokio::select! {
            received = incoming.recv_with_close_info(), if held.is_none() => {
                match received {
                    Some(Event::Message(message)) => {
                        #[cfg(feature = "dev")]
                        test_hold();
                        let bytes = message_bytes(&message, handle.protocol_minor(), &mut scratch);
                        match state.receive(role, handle, message) {
                            Ok(Some(event)) => {
                                // TST-050: when the network thread received it, on the trace's network clock.
                                if tracing::enabled!(target: super::SEQUENCE_TRACE, tracing::Level::DEBUG) {
                                    tracing::debug!(
                                        target: super::SEQUENCE_TRACE,
                                        "network {:.4} s: received {}",
                                        shared.trace_clock(now()),
                                        super::traced(&event),
                                    );
                                }
                                held = offer(shared, event, bytes);
                            }
                            Ok(None) => {}
                            Err(reason) => {
                                handle.close(reason);
                            }
                        }
                    }
                    Some(Event::Closed { reason: closed }) => {
                        let reason = closed.reason;
                        let disconnect = closed.peer_disconnect.or_else(|| {
                            (reason != DisconnectReason::Other)
                                .then_some(cs_proto::Disconnect { reason, detail: None })
                        });
                        if let Some(disconnect) = disconnect {
                            deliver(shared, mapping::disconnect(role, disconnect), 0).await;
                        }
                        break;
                    }
                    None => break,
                }
            }
            () = shared.recv_space.notified(), if held.is_some() => {
                if let Some((event, bytes)) = held.take() {
                    held = offer(shared, event, bytes);
                }
            }
            () = shared.send_ready.notified() => {}
            () = sleep_until(ping.next_due().into()) => {
                let at = now();
                match handle.try_send(ClientMessage::Ping(Ping { value: ping.value() })) {
                    Ok(SendOutcome::Queued) => {
                        shared.rtt().sent(at);
                        shared.send().handed_own(PING_FRAME_BYTES);
                        ping.sent(at);
                    }
                    Ok(SendOutcome::Dropped) | Err(_) => ping.refused(at),
                }
            }
            () = sleep(SEND_POLL), if busy => {}
        }
    }
}

/// A test hook of the developer build (Q-2023, REF-030): with `CS_NET_TEST_HOLD_MS=<n>` the network thread stops for
/// n ms before it hands on each message it received, a blocking pause as a busy machine's scheduler gives it, so a test
/// can show that a capture replay's handoffs do not depend on how promptly the thread runs.
#[cfg(feature = "dev")]
fn test_hold() {
    static HOLD: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    let hold = HOLD.get_or_init(|| {
        std::env::var("CS_NET_TEST_HOLD_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .filter(|hold| *hold > 0)
            .map(Duration::from_millis)
    });
    if let Some(hold) = *hold {
        std::thread::sleep(hold);
    }
}

/// The transport's counted batch send, apart from the connection so tests can stand in for it (ENG-094).
trait BatchTransport {
    /// [`ConnectionHandle::try_send_batch_counted`]: how many of the taken messages were queued, and how many
    /// unreliable ones this batch dropped.
    fn take_batch(&self, messages: Vec<ClientMessage>) -> Result<BatchSent, BatchError<ClientMessage>>;
    /// Whether the transport never drops `message`: the schema marks it reliable, or does not know it (NET-032).
    fn is_reliable(&self, message: &ClientMessage) -> bool {
        cs_proto::client_message_info(message.id()).is_none_or(|info| info.reliable)
    }
}

impl BatchTransport for ConnectionHandle<ClientMessage> {
    fn take_batch(&self, messages: Vec<ClientMessage>) -> Result<BatchSent, BatchError<ClientMessage>> {
        self.try_send_batch_counted(messages)
    }
}

struct State<'a> {
    role: Role,
    phase: SessionState,
    advertised: Option<ProtocolVersion>,
    wrong_state_requests: &'a AtomicU64,
    /// Whether `ReturnToCharacterSelect` went out in `entering` (a first zone that failed to load, ZON-091), so the
    /// `CharacterList` answering it is accepted there. Cleared once the connection leaves `entering`.
    entering_return: bool,
}

impl<'a> State<'a> {
    fn new(role: Role, wrong_state_requests: &'a AtomicU64) -> Self {
        Self {
            role,
            phase: SessionState::Hello,
            advertised: None,
            wrong_state_requests,
            entering_return: false,
        }
    }

    /// Whether `message` may go out in the session's state: a request for another state, or a second `Hello` or
    /// one for another role, is discarded (`hello` says a `Hello` already goes out ahead of it). Counts nothing.
    fn admits(&self, message: &ClientMessage, hello: bool) -> bool {
        // Both stale in-world inputs and other UI races have the same disposition here.
        if !matches!(
            check_client_state(message.id(), self.phase, false),
            StateCheck::Accept
        ) {
            return false;
        }
        match message {
            ClientMessage::Hello(message) => message.role == self.role && self.advertised.is_none() && !hello,
            _ => true,
        }
    }

    /// Hand a connection's waiting messages to the transport in one call, in order (ENG-094, ENG-095).
    ///
    /// A message the session's state refuses is discarded and counted, as are the transport's drops (an
    /// unreliable message above half its queue, NET-032) and every message once the connection is closing. If the
    /// transport's queue fills, the first message that did not fit and everything after it, refused ones included,
    /// are given back in order and judged again next time.
    fn send_batch(
        &mut self,
        transport: &impl BatchTransport,
        messages: Vec<ClientMessage>,
    ) -> Handed<ClientMessage> {
        // `None` for a message handed to the transport, at its place in `batch`; a refused one is kept until it is
        // known whether the transport reached its place.
        let mut slots: Vec<Option<ClientMessage>> = Vec::with_capacity(messages.len());
        let mut batch = Vec::with_capacity(messages.len());
        let mut reliable = Vec::with_capacity(messages.len());
        let mut hello = None;
        for message in messages {
            if !self.admits(&message, hello.is_some()) {
                slots.push(Some(message));
                continue;
            }
            if let ClientMessage::Hello(message) = &message {
                hello = Some((batch.len(), message.protocol));
            }
            if matches!(message, ClientMessage::ReturnToCharacterSelect(_))
                && self.phase == SessionState::Entering
            {
                self.entering_return = true;
            }
            reliable.push(transport.is_reliable(&message));
            batch.push(message);
            slots.push(None);
        }
        // Every message the transport took is queued or dropped; once the connection is closing, all are discarded.
        let (outcome, taken, dropped, rest) = match transport.take_batch(batch) {
            Ok(BatchSent { queued, dropped }) => (Forward::Queued, queued + dropped, dropped, Vec::new()),
            Err(BatchError::Full(BatchFull {
                rest,
                queued,
                dropped,
            })) => (Forward::Queued, queued + dropped, dropped, rest),
            Err(BatchError::Closed(all)) => (Forward::Discarded, all.len(), 0, Vec::new()),
        };
        if let Some((index, protocol)) = hello
            && index < taken
            && outcome == Forward::Queued
        {
            self.advertised = Some(protocol);
        }
        // The transport's queue only grows while it takes a batch, so once it drops an unreliable message it drops
        // every later one: this batch's drops are the last unreliable messages it took.
        let mut outcomes = vec![outcome; taken];
        outcomes
            .iter_mut()
            .zip(&reliable)
            .rev()
            .filter(|(_, reliable)| !**reliable)
            .take(dropped)
            .for_each(|(outcome, _)| *outcome = Forward::Discarded);
        let mut outcomes = outcomes.into_iter();
        let mut rest = rest.into_iter();
        let mut handed = Handed {
            taken: Vec::with_capacity(slots.len()),
            rest: Vec::new(),
        };
        for slot in slots {
            let reached = handed.rest.is_empty();
            match slot {
                Some(_) if reached => {
                    self.wrong_state_requests.fetch_add(1, Ordering::Relaxed);
                    handed.taken.push(Forward::Discarded);
                }
                Some(refused) => handed.rest.push(refused),
                None => match outcomes.next() {
                    Some(outcome) if reached => handed.taken.push(outcome),
                    _ => handed.rest.extend(rest.next()),
                },
            }
        }
        handed
    }

    fn receive(
        &mut self,
        role: SessionRole,
        handle: &ConnectionHandle<ClientMessage>,
        message: ServerMessage,
    ) -> Result<Option<SessionEvent>, DisconnectReason> {
        if !self.advance(&message) {
            tracing::debug!(message_id = message.id(), state = ?self.phase, "server message in wrong state");
            return Err(DisconnectReason::ProtocolError);
        }
        match &message {
            ServerMessage::HelloOk(hello) => {
                let local = self.advertised.ok_or(DisconnectReason::ProtocolError)?;
                let version = local
                    .negotiate(hello.protocol)
                    .map_err(|_| DisconnectReason::Version)?;
                handle.set_protocol_version(version);
            }
            ServerMessage::LoginOk(_) | ServerMessage::CharacterList(_) => {
                handle.set_limits_phase(LimitsPhase::AfterLogin);
            }
            _ => {}
        }
        mapping::received(role, message).map_err(|field| {
            tracing::debug!(field, "server message has an invalid field");
            DisconnectReason::ProtocolError
        })
    }

    /// Moves the connection to the state `message` starts (SES-030), then checks the message against it: whether it
    /// is valid there and after the state it left (MSG-003).
    fn advance(&mut self, message: &ServerMessage) -> bool {
        let previous = self.phase;
        if let Some(next) = state_after_server_message(message.id(), self.role) {
            self.phase = next;
        }
        let valid = self.valid_message(message, previous);
        if self.phase != SessionState::Entering {
            self.entering_return = false;
        }
        valid
    }

    fn valid_message(&self, message: &ServerMessage, previous: SessionState) -> bool {
        use SessionState::*;
        if !cs_proto::server_message_info(message.id()).is_some_and(|info| info.states.contains(&self.phase))
        {
            return false;
        }
        match message {
            ServerMessage::HelloOk(_) => previous == Hello,
            ServerMessage::LoginOk(_) => previous == Login,
            // A return from `zone_loading` or `entering` answers a zone that failed to load (ZON-091, MSG-003, Q-1684,
            // Q-1686); from `entering` only once the client sent it there.
            ServerMessage::CharacterList(_) => {
                matches!(previous, Ticket | CharacterSelect | InWorld | ZoneLoading)
                    || previous == Entering && self.entering_return
            }
            ServerMessage::EnterWorld(_) => previous == CharacterSelect,
            ServerMessage::ZoneEntered(_) => matches!(previous, Entering | ZoneLoading),
            ServerMessage::ZoneChange(_) => previous == InWorld,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests;
