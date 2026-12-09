//! ENG-094, ENG-095: the network thread hands each connection's waiting messages to the transport in one batch.

use std::{
    cell::{Cell, RefCell},
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError, atomic::AtomicU64},
    task::{Context, Poll},
    time::{Duration, Instant},
};

use cs_net::{BatchError, BatchFull, BatchSent, ConnectionConfig, Event, PeerAddresses, testing};
use cs_proto::{
    CharacterList, ClientMessage, Logout, ReturnToCharacterSelect, Role, ServerListRequest, ServerMessage,
    SessionState, Target,
};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};

use super::{BatchTransport, State, transport_config};
use crate::net::queues::{Forward, NetConfig, SendQueue};

/// The frame bytes the tests give every message.
const BYTES: usize = 16;

fn target(id: u32) -> ClientMessage {
    ClientMessage::Target(Target { target: Some(id) })
}

fn logout() -> ClientMessage {
    ClientMessage::Logout(Logout {})
}

/// Refused in play: it belongs to the login and server-select states.
fn server_list() -> ClientMessage {
    ClientMessage::ServerListRequest(ServerListRequest {})
}

/// A stand-in transport queue with NET-032's rules: above half its capacity an unreliable message is dropped and
/// counted; at its capacity the rest of the batch is given back; once closing it takes nothing. Each batch reports
/// its own queued and dropped counts.
struct FakeTransport {
    /// Every batch handed over, in order.
    batches: RefCell<Vec<Vec<ClientMessage>>>,
    capacity: usize,
    queued: Cell<usize>,
    /// Every unreliable message dropped so far, across batches.
    dropped: Cell<usize>,
    closed: bool,
    /// Message IDs that count as unreliable.
    unreliable: Vec<u16>,
}

impl FakeTransport {
    fn new(capacity: usize) -> Self {
        Self {
            batches: RefCell::default(),
            capacity,
            queued: Cell::new(0),
            dropped: Cell::new(0),
            closed: false,
            unreliable: Vec::new(),
        }
    }
}

impl BatchTransport for FakeTransport {
    fn take_batch(&self, messages: Vec<ClientMessage>) -> Result<BatchSent, BatchError<ClientMessage>> {
        self.batches.borrow_mut().push(messages.clone());
        if self.closed {
            return Err(BatchError::Closed(messages));
        }
        let mut sent = BatchSent {
            queued: 0,
            dropped: 0,
        };
        let mut messages = messages.into_iter();
        for message in messages.by_ref() {
            if !self.is_reliable(&message) && self.queued.get() > self.capacity / 2 {
                self.dropped.set(self.dropped.get() + 1);
                sent.dropped += 1;
                continue;
            }
            if self.queued.get() >= self.capacity {
                return Err(BatchError::Full(BatchFull {
                    rest: std::iter::once(message).chain(messages).collect(),
                    queued: sent.queued,
                    dropped: sent.dropped,
                }));
            }
            self.queued.set(self.queued.get() + 1);
            sent.queued += 1;
        }
        Ok(sent)
    }

    fn is_reliable(&self, message: &ClientMessage) -> bool {
        !self.unreliable.contains(&message.id())
    }
}

fn in_world(wrong_state: &AtomicU64) -> State<'_> {
    let mut state = State::new(Role::World, wrong_state);
    state.phase = SessionState::InWorld;
    state
}

fn offer_all(queue: &mut SendQueue<ClientMessage>, messages: impl IntoIterator<Item = ClientMessage>) {
    for message in messages {
        queue.offer(message, BYTES, Instant::now()).unwrap();
    }
}

fn wrong_state_count(counter: &AtomicU64) -> u64 {
    counter.load(std::sync::atomic::Ordering::Relaxed)
}

/// ZON-091, MSG-003 (Q-1684, Q-1686): a zone that failed to load is left from `zone_loading`, or from `entering` when
/// it is the first zone after `EnterWorld`. `ReturnToCharacterSelect` goes out in both, as in play, and the
/// `CharacterList` answering it is accepted; after `entering` only once the request went out there. `Logout` stays a
/// request of play only.
#[test]
fn zon_091_return_to_character_select_goes_out_in_zone_loading_and_its_list_is_accepted() {
    let wrong_state = AtomicU64::new(0);
    let back = ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {});
    let mut state = State::new(Role::World, &wrong_state);
    for (phase, admitted) in [
        (SessionState::InWorld, true),
        (SessionState::ZoneLoading, true),
        (SessionState::Entering, true),
        (SessionState::CharacterSelect, false),
    ] {
        state.phase = phase;
        assert_eq!(state.admits(&back, false), admitted, "{phase:?}");
    }
    for phase in [SessionState::ZoneLoading, SessionState::Entering] {
        state.phase = phase;
        assert!(!state.admits(&logout(), false), "{phase:?}");
    }

    let list = ServerMessage::CharacterList(CharacterList { slots: Vec::new() });
    // The list moves the connection to `character_select` before it is checked (SES-030).
    state.phase = SessionState::CharacterSelect;
    for (previous, valid) in [
        (SessionState::InWorld, true),
        (SessionState::ZoneLoading, true),
        (SessionState::Entering, false),
    ] {
        assert_eq!(state.valid_message(&list, previous), valid, "{previous:?}");
    }

    // In `entering`, the list is accepted once the request went out there, and only for that request.
    let transport = FakeTransport::new(8);
    state.phase = SessionState::Entering;
    assert!(!state.advance(&list), "a list nothing asked for in entering");
    state.phase = SessionState::Entering;
    let handed = state.send_batch(&transport, vec![back.clone()]);
    assert_eq!(handed.taken, [Forward::Queued]);
    assert!(
        state.advance(&list),
        "the list answering the return from entering"
    );
    assert_eq!(state.phase, SessionState::CharacterSelect);
    state.phase = SessionState::Entering;
    assert!(!state.advance(&list), "a second list after the answered return");
    assert_eq!(wrong_state_count(&wrong_state), 0);
}

/// ENG-094: everything waiting for a connection goes to the transport in one call, in the order it was produced;
/// a request the session's state refuses is left out and counted, and nothing waiting means no call.
#[test]
fn eng_094_waiting_messages_reach_the_transport_as_one_batch_in_order() {
    let wrong_state = AtomicU64::new(0);
    let mut state = in_world(&wrong_state);
    let transport = FakeTransport::new(64);
    let mut queue = SendQueue::new(&NetConfig::default());
    offer_all(
        &mut queue,
        [target(1), target(2), server_list(), target(3), logout()],
    );

    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(
        *transport.batches.borrow(),
        [vec![target(1), target(2), target(3), logout()]]
    );
    assert_eq!(wrong_state_count(&wrong_state), 1);
    // The four handed over still count until written; the refused one freed its bytes.
    assert_eq!(queue.bytes(), 4 * BYTES);
    queue.written(0);
    assert_eq!(queue.bytes(), 0);

    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(transport.batches.borrow().len(), 1, "nothing waiting, no call");
}

/// ENG-094, ENG-095: when the transport's queue fills, the first message that did not fit and everything after it
/// stay at the front of the outbound queue, in order and still counted, and go out first next time, ahead of what
/// a later frame added. A refused request behind that point is judged when it is reached, not before.
#[test]
fn eng_094_on_full_the_rest_stays_at_the_front_in_order_and_goes_out_next() {
    let wrong_state = AtomicU64::new(0);
    let mut state = in_world(&wrong_state);
    let transport = FakeTransport::new(2);
    let mut queue = SendQueue::new(&NetConfig::default());
    offer_all(
        &mut queue,
        [
            target(1),
            target(2),
            server_list(),
            target(3),
            server_list(),
            target(4),
        ],
    );

    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(
        *transport.batches.borrow(),
        [vec![target(1), target(2), target(3), target(4)]]
    );
    assert_eq!(wrong_state_count(&wrong_state), 1, "only the refusal it reached");
    // Two handed over, three waiting; the reached refusal freed its bytes.
    assert_eq!(queue.bytes(), 5 * BYTES);
    assert!(queue.is_busy());

    // The transport writes what it holds; a later frame adds a message.
    transport.queued.set(0);
    queue.written(0);
    offer_all(&mut queue, [target(5)]);
    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(transport.batches.borrow()[1], [target(3), target(4), target(5)]);
    // The transport took two before it filled again.
    assert_eq!(wrong_state_count(&wrong_state), 2);
    assert_eq!(queue.bytes(), 3 * BYTES);
    transport.queued.set(0);
    queue.written(0);
    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(transport.batches.borrow()[2], [target(5)]);
}

/// ENG-095, NET-032: messages the transport dropped, and every message once the connection is closing, free their
/// bytes at once; the ones it queued count until written.
#[test]
fn eng_095_dropped_and_closed_messages_free_their_bytes() {
    let wrong_state = AtomicU64::new(0);
    let mut state = in_world(&wrong_state);
    let mut transport = FakeTransport::new(4);
    transport.unreliable = vec![target(0).id()];
    // Above half the transport's capacity: the unreliable targets are dropped, the reliable logout is queued.
    transport.queued.set(3);
    let mut queue = SendQueue::new(&NetConfig::default());
    offer_all(&mut queue, [target(1), logout(), target(2)]);
    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(transport.dropped.get(), 2);
    assert_eq!(queue.bytes(), BYTES, "only the queued logout still counts");
    queue.written(1);
    assert_eq!(queue.bytes(), BYTES, "the transport still holds it");
    queue.written(0);
    assert_eq!(queue.bytes(), 0);

    transport.closed = true;
    offer_all(&mut queue, [target(3), logout()]);
    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(queue.bytes(), 0);
    assert!(!queue.is_busy());
}

/// ENG-095, NET-032: when the transport's queue fills part-way through a batch, the drops the batch reports free
/// exactly the bytes of the last unreliable messages it took, earlier drops on the connection aside; the messages it
/// queued count until written and the rest wait, in order.
#[test]
fn eng_095_a_batchs_own_drops_free_exactly_those_messages_bytes() {
    let wrong_state = AtomicU64::new(0);
    let mut state = in_world(&wrong_state);
    let mut transport = FakeTransport::new(4);
    transport.unreliable = vec![target(0).id()];
    // Drops from an earlier batch are not this batch's.
    transport.dropped.set(5);
    // At half the transport's capacity: the first unreliable target is still queued, later ones are dropped.
    transport.queued.set(2);
    let mut queue = SendQueue::new(&NetConfig::default());
    // A distinct size for each message, so the bytes left say which ones still count.
    let batch = [
        (target(1), 1),
        (target(2), 10),
        (logout(), 100),
        (target(3), 1_000),
        (logout(), 10_000),
        (target(4), 100_000),
    ];
    for (message, bytes) in batch {
        queue.offer(message, bytes, Instant::now()).unwrap();
    }

    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(transport.dropped.get(), 7, "this batch dropped two");
    // Queued: target 1 and the first logout. Dropped: targets 2 and 3. Waiting: the second logout and target 4.
    assert_eq!(queue.bytes(), 1 + 100 + 10_000 + 100_000);
    assert!(queue.is_busy());
    queue.written(0);
    assert_eq!(queue.bytes(), 10_000 + 100_000, "only the waiting ones count");

    transport.queued.set(0);
    queue.forward(|batch| state.send_batch(&transport, batch));
    assert_eq!(transport.batches.borrow()[1], [logout(), target(4)]);
    assert_eq!(queue.bytes(), 10_000 + 100_000);
    queue.written(0);
    assert_eq!(queue.bytes(), 0);
    assert_eq!(wrong_state_count(&wrong_state), 0);
}

/// A byte stream that logs the bytes each accepted `poll_write` took.
struct CountingStream {
    inner: DuplexStream,
    writes: Arc<Mutex<Vec<usize>>>,
}

impl AsyncRead for CountingStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for CountingStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let poll = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(written)) = &poll {
            self.writes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(*written);
        }
        poll
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// ENG-094: a frame's outbox, handed to a real connection by the network thread, reaches the byte stream in one
/// write, and the far end reads its messages in order.
#[tokio::test]
async fn eng_094_a_frames_outbox_reaches_the_stream_in_one_write() {
    let (client_end, server_end) = tokio::io::duplex(testing::DEFAULT_PIPE_BYTES);
    let writes = Arc::new(Mutex::new(Vec::new()));
    let server: SocketAddr = ([127, 0, 0, 1], 15100).into();
    let client: SocketAddr = ([127, 0, 0, 1], 50000).into();
    let connection = testing::client_over(
        CountingStream {
            inner: client_end,
            writes: Arc::clone(&writes),
        },
        transport_config(),
        server,
    )
    .unwrap();
    let (handle, _from_server) = connection.split();
    let (_to_client, mut from_client) = testing::incoming_over(
        server_end,
        ConnectionConfig::default(),
        PeerAddresses {
            client,
            transport: client,
        },
    )
    .unwrap()
    .split();

    let wrong_state = AtomicU64::new(0);
    let mut state = in_world(&wrong_state);
    let mut queue = SendQueue::new(&NetConfig::default());
    let frame: Vec<ClientMessage> = (1..=6).map(target).chain([logout()]).collect();
    offer_all(&mut queue, frame.clone());
    queue.forward(|batch| state.send_batch(&handle, batch));

    let mut received = Vec::new();
    while received.len() < frame.len() {
        let event = tokio::time::timeout(Duration::from_secs(5), from_client.recv())
            .await
            .expect("the far end reads the frame's messages");
        let Some(Event::Message(message)) = event else {
            panic!("the connection closed after {received:?}");
        };
        received.push(message);
    }
    assert_eq!(received, frame);
    let writes = writes.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(writes.len(), 1, "one write for the whole frame: {writes:?}");
}

/// The address the client end reports as its server, and the one the server end reports as its peer.
fn addresses() -> (SocketAddr, PeerAddresses) {
    let client: SocketAddr = ([127, 0, 0, 1], 50000).into();
    (
        ([127, 0, 0, 1], 15100).into(),
        PeerAddresses {
            client,
            transport: client,
        },
    )
}

/// A server end over `stream` with `config`.
fn server_over(stream: DuplexStream, config: ConnectionConfig) -> cs_net::Incoming {
    testing::incoming_over(stream, config, addresses().1).unwrap()
}

/// A world message numbered `n`, for checking order.
fn numbered(n: u32) -> cs_proto::ServerMessage {
    cs_proto::ServerMessage::SystemMessage(cs_proto::SystemMessage {
        text: format!("queue.{n}"),
        args: Vec::new(),
        style: cs_proto::SystemMessageStyle::Chat,
    })
}

/// Takes every event in the receive queue, as the frame thread's F4 does: the numbers of the numbered messages and
/// any other event.
fn take_events(shared: &crate::net::Shared) -> (Vec<u32>, Vec<crate::front::session::SessionEvent>) {
    use crate::{front::session::SessionEvent, session::messages::ServerMessage as WorldMessage};

    let mut numbers = Vec::new();
    let mut others = Vec::new();
    while let Some((event, _)) = shared.recv().pop(Instant::now()) {
        shared.recv_space.notify_one();
        match event {
            SessionEvent::WorldMessage(WorldMessage::SystemMessage { text, .. }) => {
                numbers.push(text.0.strip_prefix("queue.").unwrap().parse().unwrap());
            }
            event => others.push(event),
        }
    }
    (numbers, others)
}

/// Queues `message` for the network thread at the network thread's time, as the frame thread's F8 does
/// (ENG-094); `false` when the outbound queue refuses it (ENG-095).
fn offer(shared: &crate::net::Shared, message: ClientMessage) -> bool {
    let bytes = crate::net::request_bytes(&message, 0, &mut Vec::new());
    let queued = shared.send().offer(message, bytes, super::now()).is_ok();
    shared.send_ready.notify_one();
    queued
}

/// T-ENG-14 (ENG-095, GST-170): a server that stops reading leaves the client's outbound queue full; once it has
/// stayed full for `engine.send_stall_s` the network thread closes the connection, and the frame thread gets the
/// close as a lost connection. Not before: the queue had been full for less than that until then.
#[tokio::test(start_paused = true)]
async fn t_eng_14_a_server_that_stops_reading_closes_the_connection_after_send_stall_s() {
    use crate::front::{
        messages::{DisconnectReason, ServerMessage as FrontMessage, SessionRole},
        session::SessionEvent,
    };

    let config = NetConfig {
        send_queue_bytes: 4096,
        ..NetConfig::default()
    };
    assert_eq!(config.send_stall, Duration::from_secs(5));
    let (client_end, server_end) = tokio::io::duplex(1024);
    let shared = Arc::new(crate::net::Shared::new(&config));
    let (handle, mut incoming) = super::split(
        testing::client_over(client_end, transport_config(), addresses().0).unwrap(),
        &shared,
    );
    // The server's application never takes a message, and its transport waits for it rather than closing.
    let (server, _never_read) = server_over(
        server_end,
        ConnectionConfig {
            application_stall_timeout: Duration::from_secs(3_600),
            ..ConnectionConfig::default()
        },
    )
    .split();
    server.clear_login_deadline();
    assert!(matches!(
        server.try_send(numbered(0)),
        Ok(cs_net::SendOutcome::Queued)
    ));
    let wrong_state = AtomicU64::new(0);
    let mut state = in_world(&wrong_state);

    // The frame thread produces requests every frame while the outbound queue takes them. `full_since` is the frame of
    // the first refusal with no request taken after it. Once the connection closes the queue takes requests again
    // (the transport discards them), so the frame thread stops at the first request taken after a full
    // `send_stall_s`.
    let full_since = Cell::new(None);
    let frames = async {
        let mut n = 0;
        loop {
            let at = super::now();
            while offer(&shared, target(n)) {
                n += 1;
                if full_since
                    .get()
                    .is_some_and(|since| at.duration_since(since) >= config.send_stall)
                {
                    std::future::pending::<()>().await;
                }
                full_since.set(None);
            }
            if full_since.get().is_none() {
                full_since.set(Some(at));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let session = super::session(
        SessionRole::World,
        &handle,
        &mut incoming,
        &shared,
        &config,
        &mut state,
    );
    tokio::select! {
        () = session => {}
        () = frames => unreachable!(),
        () = tokio::time::sleep(Duration::from_secs(60)) => panic!("the connection stayed open"),
    }
    let closed = super::now();
    let since = full_since.get().expect("the outbound queue filled");
    let stalled = closed.duration_since(since);
    let (_, events) = take_events(&shared);
    assert!(
        stalled >= config.send_stall,
        "closed after {stalled:?} full: {events:?}, {:?}",
        handle.stats()
    );
    assert!(
        stalled < config.send_stall + Duration::from_millis(500),
        "closed after {stalled:?} full"
    );
    assert_eq!(
        events.last(),
        Some(&SessionEvent::Message {
            role: SessionRole::World,
            message: FrontMessage::Disconnect {
                reason: DisconnectReason::Timeout,
                detail: None,
            },
        })
    );
}

/// The client `Ping`s and `Pong`s a server's transport received, seen by its pre-decode hook.
#[derive(Default)]
struct Liveness {
    pings: std::sync::atomic::AtomicUsize,
    pongs: std::sync::atomic::AtomicUsize,
}

/// T-ENG-14, T-ENG-11 (ENG-090, NET-030): liveness is the network thread's, apart from the frame rate. Through 60 s
/// minimised, the frame thread taking messages at `engine.hidden_hz`, then 60 s of a loading wait in which it takes
/// nothing at all, the client answers every `Ping` the server sends, sends its own round-trip `Ping` at least every
/// `engine.rtt_interval` and measures the round trip, and the connection stays open. The messages the server sent
/// meanwhile all arrive afterwards, in order.
#[tokio::test(start_paused = true)]
async fn t_eng_14_liveness_holds_through_60_s_minimised_and_a_60_s_loading_wait() {
    use std::sync::atomic::Ordering::Relaxed;

    use cs_net::PreDecodeDecision;

    use crate::front::{messages::SessionRole, session::SessionEvent};

    const PHASE: Duration = Duration::from_secs(60);
    let config = NetConfig::default();
    assert_eq!(config.rtt_interval, Duration::from_secs(5));
    let (client_end, server_end) = tokio::io::duplex(testing::DEFAULT_PIPE_BYTES);
    let shared = Arc::new(crate::net::Shared::new(&config));
    let (handle, mut incoming) = super::split(
        testing::client_over(client_end, transport_config(), addresses().0).unwrap(),
        &shared,
    );
    // The server's transport closes a connection that sends it nothing for `idle_timeout` (NET-030).
    let server_config = ConnectionConfig::default();
    assert!(server_config.idle_timeout < PHASE);
    let seen = Arc::new(Liveness::default());
    let hook = Arc::clone(&seen);
    let (ping, pong) = (
        ClientMessage::Ping(cs_proto::Ping { value: 0 }).id(),
        ClientMessage::Pong(cs_proto::Pong { value: 0 }).id(),
    );
    let (server, mut from_client) =
        server_over(server_end, server_config).split_with(Box::new(move |id, _| {
            if id == ping {
                hook.pings.fetch_add(1, Relaxed);
            } else if id == pong {
                hook.pongs.fetch_add(1, Relaxed);
            }
            PreDecodeDecision::Accept
        }));
    server.clear_login_deadline();
    let wrong_state = AtomicU64::new(0);
    let mut state = in_world(&wrong_state);

    // Each second the server sends a numbered message and a `Ping` of its own.
    let sent = Cell::new(0);
    let server_side = async {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let n = sent.get();
            for message in [
                numbered(n),
                cs_proto::ServerMessage::Ping(cs_proto::Ping { value: n }),
            ] {
                assert!(matches!(
                    server.try_send(message),
                    Ok(cs_net::SendOutcome::Queued)
                ));
            }
            sent.set(n + 1);
        }
    };
    let received = RefCell::new(Vec::new());
    let other_events = RefCell::new(Vec::new());
    let checkpoints = RefCell::new(Vec::new());
    let frames = async {
        // The client's first request, as a frame sends one.
        assert!(offer(&shared, target(1)));
        // Minimised: frames at `engine.hidden_hz` (20) still take what arrived (ENG-031).
        let start = tokio::time::Instant::now();
        while start.elapsed() < PHASE {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let (numbers, others) = take_events(&shared);
            received.borrow_mut().extend(numbers);
            other_events.borrow_mut().extend(others);
        }
        checkpoints.borrow_mut().push((
            seen.pings.load(Relaxed),
            seen.pongs.load(Relaxed),
            sent.get() as usize,
        ));
        // A loading wait whose frames take nothing.
        tokio::time::sleep(PHASE).await;
        checkpoints.borrow_mut().push((
            seen.pings.load(Relaxed),
            seen.pongs.load(Relaxed),
            sent.get() as usize,
        ));
    };
    let session = super::session(
        SessionRole::World,
        &handle,
        &mut incoming,
        &shared,
        &config,
        &mut state,
    );
    tokio::select! {
        () = session => panic!("the connection closed: {:?}", take_events(&shared)),
        () = server_side => unreachable!(),
        () = frames => {}
    }

    let checkpoints = checkpoints.take();
    let mut before = (0, 0, 0);
    for (phase, &(pings, pongs, sent)) in ["minimised", "loading wait"].iter().zip(&checkpoints) {
        // A round-trip ping at least every `engine.rtt_interval`.
        assert!(pings - before.0 >= 11, "{phase}: {} pings", pings - before.0);
        // Every server `Ping` answered, but for the one of the last second still in flight.
        assert!(sent - before.2 >= 59, "{phase}: {sent}");
        assert!(sent - pongs <= 1, "{phase}: {pongs} of {sent} pings answered");
        before = (pings, pongs, sent);
    }
    assert!(shared.rtt().last().is_some(), "the round trip is measured");
    // The server's transport is still open: it holds the client's first request and nothing else.
    assert!(matches!(
        from_client.recv().await,
        Some(Event::Message(message)) if message == target(1)
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(10), from_client.recv())
            .await
            .is_err()
    );
    // Afterwards every message sent meanwhile arrives, in order.
    let (numbers, others) = take_events(&shared);
    received.borrow_mut().extend(numbers);
    other_events.borrow_mut().extend(others);
    let received = received.take();
    assert!(received.len() >= 118, "{} messages", received.len());
    assert_eq!(received, (0..received.len() as u32).collect::<Vec<_>>());
    assert_eq!(other_events.take(), [SessionEvent::Connected(SessionRole::World)]);
    drop(server);
}

/// T-ENG-14 (ENG-094): a frame that produces 20 requests hands them to the network thread at F8 as one batch
/// (`NetSessionPort::send_batch`), and the network thread's loop writes all 20 to the stream in one write, in order.
#[tokio::test]
async fn t_eng_14_a_frames_20_requests_reach_the_stream_in_one_write() {
    use crate::{
        front::{messages::SessionRole, session::OutboxMessage, session::SessionPort as _},
        session::messages::ClientMessage as WorldRequest,
    };

    let (client_end, server_end) = tokio::io::duplex(testing::DEFAULT_PIPE_BYTES);
    let writes = Arc::new(Mutex::new(Vec::new()));
    let config = NetConfig::default();
    let shared = Arc::new(crate::net::Shared::new(&config));
    let (handle, mut incoming) = super::split(
        testing::client_over(
            CountingStream {
                inner: client_end,
                writes: Arc::clone(&writes),
            },
            transport_config(),
            addresses().0,
        )
        .unwrap(),
        &shared,
    );
    let (_server, mut from_client) = server_over(server_end, ConnectionConfig::default()).split();
    let mut port =
        crate::net::NetSessionPort::new(crate::net::realm_tls(&[[7; 32]], false, "127.0.0.1").unwrap())
            .unwrap();
    let (cancel, _cancelled) = tokio::sync::oneshot::channel();
    port.world = Some(crate::net::RolePort {
        shared: Arc::clone(&shared),
        _cancel: cancel,
    });
    let wrong_state = AtomicU64::new(0);
    let mut state = in_world(&wrong_state);

    let frame: Vec<_> = (1..=20)
        .map(|n| OutboxMessage::World(WorldRequest::Target { target: Some(n) }))
        .collect();
    let session = super::session(
        SessionRole::World,
        &handle,
        &mut incoming,
        &shared,
        &config,
        &mut state,
    );
    let received = async {
        let results = port.send_batch(frame);
        assert!(results.iter().all(|(_, result)| result.is_ok()), "{results:?}");
        let mut received = Vec::new();
        while received.len() < 20 {
            let Some(Event::Message(message)) = from_client.recv().await else {
                panic!("the connection closed after {received:?}");
            };
            received.push(message);
        }
        received
    };
    let received = tokio::select! {
        () = session => panic!("the session ended"),
        received = tokio::time::timeout(Duration::from_secs(5), received) => received.unwrap(),
    };
    assert_eq!(received, (1..=20).map(target).collect::<Vec<_>>());
    let writes = writes.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(
        writes.len(),
        1,
        "one write for the frame's 20 requests: {writes:?}"
    );
    port.shutdown();
}
