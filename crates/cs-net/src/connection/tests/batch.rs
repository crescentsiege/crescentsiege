//! ENG-094 send batching: `try_send_batch_counted` and the writer's coalesced writes.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use cs_proto::{PartyVitals, StoryScene};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::*;

/// What the connection's writer did to its byte stream.
#[derive(Debug, Default)]
struct WriteLog {
    /// One entry per `poll_write` call: the bytes it took, or `None` when it was pending.
    writes: Vec<Option<usize>>,
    flushes: usize,
}

impl WriteLog {
    fn accepted(&self) -> Vec<usize> {
        self.writes.iter().flatten().copied().collect()
    }
}

/// A duplex end that counts the writer's `poll_write` and `poll_flush` calls.
struct CountingStream {
    inner: DuplexStream,
    log: Arc<Mutex<WriteLog>>,
}

impl CountingStream {
    fn log(&self) -> MutexGuard<'_, WriteLog> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }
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
        let taken = match &poll {
            Poll::Ready(Ok(written)) => Some(*written),
            _ => None,
        };
        self.log().writes.push(taken);
        poll
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.log().flushes += 1;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn counting_transport(
    config: ConnectionConfig,
) -> (
    ConnectionHandle<ServerMessage>,
    Inbound<ClientMessage>,
    DuplexStream,
    Arc<Mutex<WriteLog>>,
) {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10000));
    let peer = PeerAddresses {
        client: addr,
        transport: addr,
    };
    let (inner, other) = duplex(crate::testing::DEFAULT_PIPE_BYTES);
    let log = Arc::new(Mutex::new(WriteLog::default()));
    let stream = CountingStream {
        inner,
        log: log.clone(),
    };
    let (handle, inbound) = start(stream, config, peer, None, [None, None], false).split(None);
    (handle, inbound, other, log)
}

fn scene(scene: u32) -> ServerMessage {
    ServerMessage::StoryScene(StoryScene { scene })
}

/// An unreliable message (NET-032).
fn vitals() -> ServerMessage {
    ServerMessage::PartyVitals(PartyVitals { vitals: Vec::new() })
}

fn frame_len(message: &ServerMessage) -> usize {
    FRAME_HEADER_LEN + message.encode(0).unwrap().len()
}

fn log_of(log: &Arc<Mutex<WriteLog>>) -> MutexGuard<'_, WriteLog> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

#[tokio::test(start_paused = true)]
async fn eng_094_a_batch_reaches_the_socket_in_one_write_in_order() {
    let (handle, _inbound, mut peer, log) = counting_transport(ConnectionConfig::default());
    let messages: Vec<_> = (0..20).map(scene).collect();
    let total: usize = messages.iter().map(frame_len).sum();
    assert_eq!(
        handle.try_send_batch_counted(messages.clone()).unwrap().queued,
        20
    );

    for expected in &messages {
        assert_eq!(&read_server(&mut peer).await, expected);
    }
    yield_now().await;
    let log = log_of(&log);
    assert_eq!(log.writes, [Some(total)]);
    assert_eq!(log.flushes, 1);
    assert_eq!(handle.stats().frames_sent, 20);
    assert_eq!(handle.stats().outbound_queued, 0);
}

/// A server tick that queues several messages to one connection before the writer runs
/// gets the same single write as a batch.
#[tokio::test(start_paused = true)]
async fn eng_094_messages_queued_before_the_writer_runs_share_one_write() {
    let (handle, _inbound, mut peer, log) = counting_transport(ConnectionConfig::default());
    let messages: Vec<_> = (0..8).map(scene).collect();
    for message in &messages {
        assert_eq!(handle.try_send(message.clone()).unwrap(), SendOutcome::Queued);
    }
    for expected in &messages {
        assert_eq!(&read_server(&mut peer).await, expected);
    }
    yield_now().await;
    assert_eq!(log_of(&log).accepted().len(), 1);
    assert_eq!(log_of(&log).flushes, 1);
    assert_eq!(handle.stats().frames_sent, 8);
}

#[tokio::test(start_paused = true)]
async fn eng_094_a_disconnect_inside_a_batch_ends_the_coalesced_write() {
    let (handle, mut inbound, mut peer, log) = counting_transport(ConnectionConfig::default());
    let batch = vec![
        scene(1),
        scene(2),
        disconnect(DisconnectReason::Kicked),
        scene(3),
        scene(4),
    ];
    let written: usize = batch.iter().take(3).map(frame_len).sum();
    assert_eq!(handle.try_send_batch_counted(batch.clone()).unwrap().queued, 5);

    for expected in batch.iter().take(3) {
        assert_eq!(&read_server(&mut peer).await, expected);
    }
    // Nothing after the Disconnect is written: the stream ends.
    let mut rest = Vec::new();
    peer.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty());
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::Kicked
        })
    ));
    let log = log_of(&log);
    assert_eq!(log.writes, [Some(written)]);
    assert_eq!(log.flushes, 1);
    assert_eq!(handle.stats().frames_sent, 3);
}

/// NET-030: a Pong is written ahead of the queue and shares its write.
#[tokio::test(start_paused = true)]
async fn eng_094_net_030_a_pong_goes_first_and_shares_the_write_with_the_queue() {
    let (handle, _inbound, mut peer, log) = counting_transport(ConnectionConfig::default());
    peer.write_all(&encode_client(&ClientMessage::Ping(Ping { value: 77 })).unwrap())
        .await
        .unwrap();
    assert_eq!(
        handle
            .try_send_batch_counted([scene(1), scene(2)])
            .unwrap()
            .queued,
        2
    );

    assert_eq!(
        read_server(&mut peer).await,
        ServerMessage::Pong(Pong { value: 77 })
    );
    assert_eq!(read_server(&mut peer).await, scene(1));
    assert_eq!(read_server(&mut peer).await, scene(2));
    yield_now().await;
    let expected = frame_len(&ServerMessage::Pong(Pong { value: 77 })) + 2 * frame_len(&scene(1));
    assert_eq!(log_of(&log).writes, [Some(expected)]);
    assert_eq!(handle.stats().frames_sent, 3);
}

/// One write carries at most one TLS record's worth of frames (16 KiB, RFC 8446 §5.1) plus the
/// frame that reaches it; the rest of the queue follows in the next write.
#[tokio::test(start_paused = true)]
async fn eng_094_a_coalesced_write_stops_at_one_tls_record() {
    let config = ConnectionConfig {
        compression_threshold: usize::MAX,
        ..ConnectionConfig::default()
    };
    let (handle, _inbound, mut peer, log) = counting_transport(config);
    let bodies: Vec<Vec<u8>> = (0..12u8).map(|index| vec![index; 3000]).collect();
    for body in &bodies {
        let frame = crate::ExtensionFrame::new(0x7010, body.clone()).unwrap();
        assert_eq!(handle.try_send_extension(frame).unwrap(), SendOutcome::Queued);
    }
    let frames = FrameWriter::new(Direction::ServerToClient, 4096).with_compression_threshold(usize::MAX);
    let mut expected = Vec::new();
    for body in &bodies {
        expected.extend(frames.write(0x7010, body).unwrap());
    }
    let mut actual = vec![0; expected.len()];
    peer.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, expected);
    yield_now().await;

    let one_frame = expected.len() / bodies.len();
    // Six frames reach 16 KiB; the other six follow.
    assert_eq!(log_of(&log).accepted(), [6 * one_frame, 6 * one_frame]);
    assert_eq!(log_of(&log).flushes, 2);
    assert_eq!(handle.stats().frames_sent, 12);
}

#[tokio::test(start_paused = true)]
async fn eng_094_try_send_batch_keeps_the_drop_rules_and_returns_the_rest_when_full() {
    let config = ConnectionConfig {
        outbound_capacity: 4,
        ..ConnectionConfig::default()
    };
    let (handle, _inbound, _peer, _log) = counting_transport(config);
    // Below half capacity the unreliable message is queued; above it, dropped and counted.
    let batch = vec![
        scene(1),
        scene(2),
        vitals(),
        scene(3),
        vitals(),
        scene(4),
        vitals(),
        scene(5),
    ];
    let Err(BatchError::Full(full)) = handle.try_send_batch_counted(batch) else {
        panic!("expected Full");
    };
    assert_eq!(full.rest, [scene(4), vitals(), scene(5)]);
    let stats = handle.stats();
    assert_eq!(stats.outbound_queued, 4);
    assert_eq!(stats.outbound_dropped, 1);
    assert!(handle.outbox.status.borrow().full_since.is_some());

    // An empty batch queues nothing.
    assert_eq!(handle.try_send_batch_counted(Vec::new()).unwrap().queued, 0);

    assert!(handle.close(DisconnectReason::Other));
    let Err(BatchError::Closed(all)) = handle.try_send_batch_counted([scene(6), scene(7)]) else {
        panic!("expected Closed");
    };
    assert_eq!(all, [scene(6), scene(7)]);
}

/// ENG-094, NET-032: the counted batch says how many of its own messages were queued and how many
/// unreliable ones were dropped, both when every message was taken and when the queue filled.
#[tokio::test]
async fn eng_094_net_032_a_counted_batch_reports_its_queued_and_dropped_messages() {
    let config = ConnectionConfig {
        outbound_capacity: 4,
        ..ConnectionConfig::default()
    };
    let (handle, _inbound, _peer, _log) = counting_transport(config.clone());
    // Three reliable messages pass half the capacity, so both unreliable ones are dropped.
    let sent = handle
        .try_send_batch_counted([scene(1), scene(2), scene(3), vitals(), vitals()])
        .unwrap();
    assert_eq!(
        sent,
        BatchSent {
            queued: 3,
            dropped: 2
        }
    );
    assert_eq!(handle.stats().outbound_dropped, 2);

    let (handle, _inbound, _peer, _log) = counting_transport(config);
    let batch = vec![
        scene(1),
        scene(2),
        vitals(),
        scene(3),
        vitals(),
        scene(4),
        vitals(),
        scene(5),
    ];
    let Err(BatchError::Full(full)) = handle.try_send_batch_counted(batch) else {
        panic!("expected Full");
    };
    assert_eq!(full.rest, [scene(4), vitals(), scene(5)]);
    assert_eq!((full.queued, full.dropped), (4, 1));
    assert_eq!(handle.stats().outbound_dropped, 1);

    assert_eq!(
        handle.try_send_batch_counted(Vec::new()).unwrap(),
        BatchSent {
            queued: 0,
            dropped: 0
        }
    );
    assert!(handle.close(DisconnectReason::Other));
    let Err(BatchError::Closed(all)) = handle.try_send_batch_counted([scene(6)]) else {
        panic!("expected Closed");
    };
    assert_eq!(all, [scene(6)]);
}

/// NET-032: frames the writer has coalesced behind the one in flight still count toward the
/// queue's limit, half-limit drop rule and full timer until they are written.
#[test]
fn eng_094_net_032_coalesced_messages_count_in_the_queue_until_written() {
    let outbox = Outbox::new(4, Duration::from_secs(5));
    let counters = Counters::default();
    for message in 1..=4 {
        assert_eq!(
            outbox.try_send(message, true, &counters, 0).unwrap(),
            SendOutcome::Queued
        );
    }
    let since = outbox.status.borrow().full_since;
    assert!(since.is_some());

    // The first message is in flight; three are coalesced behind it.
    assert_eq!(outbox.pop(), Some(1));
    assert_eq!(outbox.borrow_next(), Some(2));
    assert_eq!(outbox.borrow_next(), Some(3));
    assert_eq!(outbox.borrow_next(), Some(4));
    assert_eq!(outbox.borrow_next(), None);
    assert_eq!(outbox.lock().len(), 3);
    assert_eq!(outbox.status.borrow().full_since, since);
    assert_eq!(
        outbox.try_send(5, false, &counters, 0).unwrap(),
        SendOutcome::Dropped
    );
    assert_eq!(
        outbox.try_send(6, true, &counters, 0).unwrap(),
        SendOutcome::Queued
    );
    assert!(matches!(
        outbox.try_send(7, true, &counters, 0),
        Err(TrySendError::Full(message)) if *message == 7
    ));

    // Written: the queue holds only what is left and the full timer stops.
    outbox.release(3);
    assert_eq!(outbox.lock().len(), 1);
    assert!(outbox.status.borrow().full_since.is_none());
    assert_eq!(outbox.pop(), Some(6));
}
