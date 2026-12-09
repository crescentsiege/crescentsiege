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
use cs_proto::{ClientMessage, Logout, Role, ServerListRequest, SessionState, Target};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};

use super::{BatchTransport, State, transport_config};
use crate::net::queues::{NetConfig, SendQueue};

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
