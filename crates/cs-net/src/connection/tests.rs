use std::mem::size_of;

use cs_proto::{
    Direction, FrameReader, Hello, Login, LoginFail, LoginFailReason, PROTOCOL_VERSION, Ping, Platform, Pong,
    Role, ServerListRequest,
};
use tokio::io::{AsyncReadExt, DuplexStream, duplex};
use tokio::task::yield_now;
use tokio::time::advance;

use super::*;

mod batch;
mod close_causes;
mod drain;

#[test]
fn outbound_pressure_drops_only_unreliable_and_counts_drops() {
    let outbox = Outbox::new(4, Duration::from_secs(5));
    let counters = Counters::default();
    assert_eq!(
        outbox.try_send(1, true, &counters, 0).unwrap(),
        SendOutcome::Queued
    );
    assert_eq!(
        outbox.try_send(2, true, &counters, 0).unwrap(),
        SendOutcome::Queued
    );
    assert_eq!(
        outbox.try_send(3, false, &counters, 0).unwrap(),
        SendOutcome::Queued
    );
    assert_eq!(
        outbox.try_send(4, false, &counters, 0).unwrap(),
        SendOutcome::Dropped
    );
    assert_eq!(
        outbox.try_send(5, true, &counters, 0).unwrap(),
        SendOutcome::Queued
    );
    assert!(matches!(
        outbox.try_send(6, true, &counters, 0),
        Err(TrySendError::Full(message)) if *message == 6
    ));
    let since = outbox.status.borrow().full_since;
    assert!(since.is_some());
    assert_eq!(outbox.pop(), Some(1));
    assert_eq!(outbox.status.borrow().full_since, since);
    assert_eq!(outbox.pop(), Some(2));
    assert!(outbox.status.borrow().full_since.is_none());
    assert_eq!(outbox.pop(), Some(3));
    assert_eq!(outbox.pop(), Some(5));
    assert_eq!(counters.outbound_dropped.load(Ordering::Relaxed), 1);
}

fn local_transport(
    config: ConnectionConfig,
    bytes: usize,
) -> (
    ConnectionHandle<ServerMessage>,
    Inbound<ClientMessage>,
    DuplexStream,
) {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10000));
    let peer = PeerAddresses {
        client: addr,
        transport: addr,
    };
    let (stream, other) = duplex(bytes);
    let (handle, inbound) = start(stream, config, peer, None, [None, None], false).split(None);
    (handle, inbound, other)
}

fn encode_client(message: &ClientMessage) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(FrameWriter::new(Direction::ClientToServer, 4096).write(message.id(), &message.encode(0)?)?)
}

#[tokio::test(start_paused = true)]
async fn boxed_errors_return_typed_m5_messages() {
    let options = ConnectionConfig {
        outbound_capacity: 1,
        ..ConnectionConfig::default()
    };
    let (handle, _inbound, _peer) = local_transport(options, 32);
    let message = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    assert_eq!(handle.try_send(message.clone()).unwrap(), SendOutcome::Queued);
    assert!(
        matches!(handle.try_send(message.clone()), Err(TrySendError::Full(original)) if *original == message)
    );
    assert!(handle.close(DisconnectReason::Other));
    assert!(
        matches!(handle.try_send(message.clone()), Err(TrySendError::Closed(original)) if *original == message)
    );
    assert!(size_of::<TrySendError<ServerMessage>>() <= 2 * size_of::<usize>());
}

#[tokio::test(start_paused = true)]
async fn idle_timeout_ignores_a_peer_sending_one_byte_per_second() {
    let options = ConnectionConfig {
        idle_timeout: Duration::from_millis(3250),
        ..ConnectionConfig::default()
    };
    let (handle, mut inbound, mut peer) = local_transport(options, 64);
    let frame = encode_client(&ClientMessage::Pong(Pong { value: 12 })).unwrap();
    assert!(frame.len() > 3);
    peer.write_all(&frame).await.unwrap();
    yield_now().await;
    assert_eq!(handle.stats().frames_received, 1);
    for byte in frame.iter().take(3) {
        advance(Duration::from_secs(1)).await;
        peer.write_all(std::slice::from_ref(byte)).await.unwrap();
        yield_now().await;
    }
    advance(Duration::from_millis(250)).await;
    assert!(matches!(
        timeout(Duration::from_millis(10), inbound.recv()).await,
        Ok(Some(Event::Closed {
            reason: DisconnectReason::Timeout
        }))
    ));
}

#[tokio::test(start_paused = true)]
async fn queue_timeout_closes_a_reader_that_makes_progress_every_4_9_seconds() {
    let options = ConnectionConfig {
        outbound_capacity: 4,
        first_message_timeout: Duration::from_secs(30),
        ..ConnectionConfig::default()
    };
    let message = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    let frame_len = FRAME_HEADER_LEN + message.encode(0).unwrap().len();
    let (handle, mut inbound, mut peer) = local_transport(options, frame_len);

    // One frame fills the wire buffer and the next blocks in the writer.
    for _ in 0..2 {
        assert_eq!(handle.try_send(message.clone()).unwrap(), SendOutcome::Queued);
        yield_now().await;
    }
    assert_eq!(handle.stats().frames_sent, 1);
    assert_eq!(handle.stats().outbound_queued, 0);
    for _ in 0..4 {
        assert_eq!(handle.try_send(message.clone()).unwrap(), SendOutcome::Queued);
    }

    advance(Duration::from_millis(4900)).await;
    let mut frame = vec![0; frame_len];
    peer.read_exact(&mut frame).await.unwrap();
    yield_now().await;
    assert_eq!(handle.stats().frames_sent, 2);
    assert_eq!(handle.stats().outbound_queued, 3);
    // Refill while the live queue is still above its recovery threshold.
    assert_eq!(handle.try_send(message).unwrap(), SendOutcome::Queued);
    advance(Duration::from_millis(100)).await;
    assert!(matches!(
        timeout(Duration::from_millis(300), inbound.recv()).await,
        Ok(Some(Event::Closed {
            reason: DisconnectReason::Timeout
        }))
    ));
}

#[tokio::test(start_paused = true)]
async fn net_032_reliable_server_publications_survive_pressure_in_order() {
    let options = ConnectionConfig {
        outbound_capacity: 1,
        first_message_timeout: Duration::from_secs(30),
        queue_full_timeout: Duration::from_secs(2),
        ..ConnectionConfig::default()
    };
    let (handle, _inbound, mut peer) = local_transport(options, 1);
    let messages = [
        LoginFailReason::BadCredentials,
        LoginFailReason::Maintenance,
        LoginFailReason::AlreadyOnline,
    ]
    .map(|reason| {
        ServerMessage::LoginFail(LoginFail {
            reason,
            until: None,
            retry_after: None,
        })
    });
    for message in &messages {
        assert_eq!(
            handle.try_send_with_grace(message.clone()).unwrap(),
            SendOutcome::Queued
        );
    }
    advance(Duration::from_millis(1999)).await;
    let frames = FrameWriter::new(Direction::ServerToClient, 4096);
    for message in messages {
        let expected = frames.write(message.id(), &message.encode(0).unwrap()).unwrap();
        let mut actual = vec![0; expected.len()];
        peer.read_exact(&mut actual).await.unwrap();
        assert_eq!(actual, expected);
    }
    assert!(handle.outbox.status.borrow().full_since.is_none());
    assert!(handle.outbox.status.borrow().closing.is_none());
}

#[tokio::test(start_paused = true)]
async fn net_032_exhausted_reliable_reserve_waits_for_the_configured_deadline() {
    let options = ConnectionConfig {
        outbound_capacity: 1,
        first_message_timeout: Duration::from_secs(30),
        queue_full_timeout: Duration::from_secs(2),
        ..ConnectionConfig::default()
    };
    let (handle, mut inbound, _peer) = local_transport(options, 1);
    let message = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    for _ in 0..129 {
        assert_eq!(
            handle.try_send_with_grace(message.clone()).unwrap(),
            SendOutcome::Queued
        );
    }
    assert!(matches!(
        handle.try_send_with_grace(message),
        Err(TrySendError::Full(_))
    ));
    assert_eq!(handle.stats().outbound_queued, 129);
    assert!(!handle.close_on_output_failure());
    advance(Duration::from_millis(1999)).await;
    assert!(handle.outbox.status.borrow().closing.is_none());
    advance(Duration::from_millis(1)).await;
    assert!(matches!(
        timeout(Duration::from_millis(300), inbound.recv()).await,
        Ok(Some(Event::Closed {
            reason: DisconnectReason::Timeout
        }))
    ));
}

/// SRV-010A: a graced batch admits each message as `try_send_with_grace` would, in order: the
/// reliable ones into the reserve past the capacity, and it stops at the first that does not fit.
#[tokio::test(start_paused = true)]
async fn srv_010a_a_graced_batch_admits_as_graced_sends_one_by_one() {
    let options = ConnectionConfig {
        outbound_capacity: 1,
        first_message_timeout: Duration::from_secs(30),
        queue_full_timeout: Duration::from_secs(2),
        ..ConnectionConfig::default()
    };
    let (handle, _inbound, _peer) = local_transport(options, 1);
    let message = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    let sent = handle
        .try_send_batch_with_grace(std::iter::repeat_n(message.clone(), 100))
        .unwrap();
    assert_eq!((sent.queued, sent.dropped), (100, 0));
    assert_eq!(handle.stats().outbound_wakes, 1);
    assert!(!handle.stats().overflowed);
    let Err(BatchError::Full(full)) = handle.try_send_batch_with_grace(std::iter::repeat_n(message, 40))
    else {
        panic!("the reserve took more than 129");
    };
    assert_eq!((full.queued, full.dropped, full.rest.len()), (29, 0, 11));
    assert_eq!(handle.stats().outbound_queued, 129);
    assert_eq!(handle.stats().outbound_wakes, 2);
    assert!(handle.stats().overflowed);
}

/// SRV-010A: `closing` resolves when the connection begins to close, and not before.
#[tokio::test(start_paused = true)]
async fn srv_010a_closing_resolves_once_the_connection_closes() {
    let (handle, _inbound, _peer) = local_transport(ConnectionConfig::default(), 64);
    let waiting = handle.clone();
    let mut closing = tokio::spawn(async move { waiting.closing().await });
    assert!(timeout(Duration::from_secs(1), &mut closing).await.is_err());
    assert!(handle.close(DisconnectReason::Kicked));
    timeout(Duration::from_secs(1), closing).await.unwrap().unwrap();
    timeout(Duration::from_secs(1), handle.closing()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn slow_application_can_resume_after_the_peer_idle_time() {
    let options = ConnectionConfig {
        inbound_capacity: 1,
        idle_timeout: Duration::from_secs(2),
        application_stall_timeout: Duration::from_secs(10),
        ..ConnectionConfig::default()
    };
    let (handle, mut inbound, mut peer) = local_transport(options, 64);
    let message = ClientMessage::ServerListRequest(ServerListRequest {});
    let frame = encode_client(&message).unwrap();
    assert!(!frame.is_empty());
    peer.write_all(&frame).await.unwrap();
    peer.write_all(&frame).await.unwrap();
    yield_now().await;
    assert_eq!(handle.stats().frames_received, 2);
    advance(Duration::from_secs(4)).await;

    for _ in 0..2 {
        assert!(matches!(inbound.recv().await, Some(Event::Message(actual)) if actual == message));
    }
    peer.write_all(&frame).await.unwrap();
    assert!(matches!(inbound.recv().await, Some(Event::Message(actual)) if actual == message));
}

/// ARCH-071: both queues of a connection are bounded, and a connection whose outbound queue
/// stays full beyond the configured time is dropped.
#[tokio::test(start_paused = true)]
async fn arch_071_queues_are_bounded_and_a_full_outbound_queue_drops_the_connection_after_its_time() {
    let options = ConnectionConfig {
        inbound_capacity: 2,
        outbound_capacity: 3,
        queue_full_timeout: Duration::from_secs(7),
        first_message_timeout: Duration::from_secs(60),
        idle_timeout: Duration::from_secs(60),
        application_stall_timeout: Duration::from_secs(60),
        ..ConnectionConfig::default()
    };
    let reply = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    let reply_len = FRAME_HEADER_LEN + reply.encode(0).unwrap().len();
    let (handle, mut inbound, mut peer) = local_transport(options, reply_len);

    // Inbound: the application reads nothing, so the reader stops after the queue's two
    // messages and the one it holds; the rest wait in the transport, unread.
    let request = ClientMessage::ServerListRequest(ServerListRequest {});
    let frame = encode_client(&request).unwrap();
    for _ in 0..3 {
        peer.write_all(&frame).await.unwrap();
        yield_now().await;
    }
    assert_eq!(handle.stats().frames_received, 3);
    assert!(frame.len() <= reply_len);
    peer.write_all(&frame).await.unwrap();
    for _ in 0..8 {
        yield_now().await;
    }
    assert_eq!(handle.stats().frames_received, 3);

    // Outbound: one frame fills the peer's pipe, one blocks in the writer, three fill the queue.
    for _ in 0..2 {
        assert_eq!(handle.try_send(reply.clone()).unwrap(), SendOutcome::Queued);
        yield_now().await;
    }
    for _ in 0..3 {
        assert_eq!(handle.try_send(reply.clone()).unwrap(), SendOutcome::Queued);
    }
    assert_eq!(handle.stats().outbound_queued, 3);
    assert!(matches!(
        handle.try_send(reply.clone()),
        Err(TrySendError::Full(message)) if *message == reply
    ));
    assert_eq!(handle.stats().outbound_queued, 3);

    // Just inside the configured time the connection is still open.
    advance(Duration::from_millis(6900)).await;
    yield_now().await;
    assert!(matches!(
        handle.try_send(reply.clone()),
        Err(TrySendError::Full(_))
    ));
    // Past it, the connection is dropped.
    advance(Duration::from_millis(200)).await;
    let closed = timeout(Duration::from_millis(300), async {
        loop {
            match inbound.recv().await {
                Some(Event::Message(message)) => assert_eq!(message, request),
                other => return other,
            }
        }
    })
    .await;
    assert!(matches!(
        closed,
        Ok(Some(Event::Closed {
            reason: DisconnectReason::Timeout
        }))
    ));
    assert!(matches!(handle.try_send(reply), Err(TrySendError::Closed(_))));
}

#[tokio::test(start_paused = true)]
async fn close_after_flush_is_bounded_when_the_peer_does_not_read() {
    let options = ConnectionConfig::default();
    let disconnect_timeout = options.disconnect_timeout;
    let (handle, mut inbound, _peer) = local_transport(options, 1);
    let message = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    assert_eq!(handle.try_send(message).unwrap(), SendOutcome::Queued);
    yield_now().await;
    assert_eq!(handle.stats().frames_sent, 0);
    assert!(handle.close_after_flush(DisconnectReason::Kicked));
    let requested = Instant::now();
    assert!(matches!(
        timeout(Duration::from_millis(300), inbound.recv()).await,
        Ok(Some(Event::Closed {
            reason: DisconnectReason::Kicked
        }))
    ));
    assert!(requested.elapsed() >= disconnect_timeout);
}

#[test]
fn internal_and_application_closes_use_the_first_committed_reason() {
    let outbox = Outbox::<ServerMessage>::new(1, Duration::from_secs(5));
    assert!(outbox.begin_close(End::timeout(CloseCause::QueueFull)).is_ok());
    assert!(matches!(
        outbox.begin_close(End {
            reason: DisconnectReason::Kicked,
            shutdown: Shutdown::Drain,
            cause: CloseCause::LocalClose,
        }),
        Err(End {
            reason: DisconnectReason::Timeout,
            ..
        })
    ));

    let outbox = Outbox::<ServerMessage>::new(1, Duration::from_secs(5));
    assert!(
        outbox
            .begin_close(End {
                reason: DisconnectReason::Kicked,
                shutdown: Shutdown::Drain,
                cause: CloseCause::LocalClose,
            })
            .is_ok()
    );
    assert!(matches!(
        outbox.begin_close(End::timeout(CloseCause::QueueFull)),
        Err(End {
            reason: DisconnectReason::Kicked,
            shutdown: Shutdown::Drain,
            cause: CloseCause::LocalClose,
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn close_after_flush_returns_false_while_timeout_disconnect_is_writing() {
    let config = ConnectionConfig {
        idle_timeout: Duration::from_secs(1),
        ..ConnectionConfig::default()
    };
    let (handle, mut inbound, mut peer) = local_transport(config, 1);
    // A byte of the timeout Disconnect fills the tiny wire buffer and leaves
    // the close in progress until more bytes are read or the close timer expires.
    timeout(Duration::from_millis(1100), peer.read_exact(&mut [0]))
        .await
        .unwrap()
        .unwrap();
    assert!(!handle.close_after_flush(DisconnectReason::Kicked));
    assert!(matches!(
        timeout(Duration::from_millis(300), inbound.recv()).await,
        Ok(Some(Event::Closed {
            reason: DisconnectReason::Timeout
        }))
    ));
}

#[tokio::test(start_paused = true)]
async fn dropped_complete_frames_do_not_refresh_idle_time() {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10000));
    let addresses = PeerAddresses {
        client: addr,
        transport: addr,
    };
    let options = ConnectionConfig {
        idle_timeout: Duration::from_millis(3250),
        ..ConnectionConfig::default()
    };
    let request = ClientMessage::ServerListRequest(ServerListRequest {});
    let dropped_id = request.id();
    let (transport, mut peer) = duplex(64);
    let (handle, mut inbound) =
        start::<_, ClientMessage, ServerMessage>(transport, options, addresses, None, [None, None], false)
            .split(Some(Box::new(move |id, _| {
                if id == dropped_id {
                    crate::PreDecodeDecision::Drop
                } else {
                    crate::PreDecodeDecision::Accept
                }
            })));

    peer.write_all(&encode_client(&ClientMessage::Pong(Pong { value: 12 })).unwrap())
        .await
        .unwrap();
    yield_now().await;
    assert_eq!(handle.stats().frames_received, 1);
    let frame = encode_client(&request).unwrap();
    for _ in 0..3 {
        advance(Duration::from_secs(1)).await;
        peer.write_all(&frame).await.unwrap();
        yield_now().await;
    }
    assert_eq!(handle.stats().pre_decode_dropped, 3);
    advance(Duration::from_millis(250)).await;
    assert!(matches!(
        timeout(Duration::from_millis(10), inbound.recv()).await,
        Ok(Some(Event::Closed {
            reason: DisconnectReason::Timeout
        }))
    ));
}

fn extension_transport(
    hook: Option<crate::ExtensionHook>,
) -> (
    ConnectionHandle<ServerMessage>,
    Inbound<ClientMessage>,
    DuplexStream,
) {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10000));
    let peer = PeerAddresses {
        client: addr,
        transport: addr,
    };
    let (stream, other) = duplex(4096);
    let unsplit = start(
        stream,
        ConnectionConfig::default(),
        peer,
        None,
        [None, None],
        false,
    );
    let (handle, inbound) = unsplit.split_hooks(None, hook);
    (handle, inbound, other)
}

fn client_frame(id: u16, body: &[u8]) -> Vec<u8> {
    FrameWriter::new(Direction::ClientToServer, 4096)
        .write(id, body)
        .unwrap()
}

#[test]
fn ver_007_extension_frames_take_only_unused_operator_ids() {
    assert!(crate::ExtensionFrame::new(0x7000, vec![1]).is_some());
    assert!(crate::ExtensionFrame::new(0x7fff, vec![]).is_some());
    for id in [0x6fff, 0x8000, 0x0001, ClientMessage::IDS[0]] {
        assert!(crate::ExtensionFrame::new(id, vec![]).is_none(), "{id:#06x}");
    }
}

#[tokio::test(start_paused = true)]
async fn ver_007_extension_hook_sees_operator_frames_in_order_with_messages() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let hook: crate::ExtensionHook = Box::new(move |frame| {
        let decision = match frame.body() {
            [0] => crate::PreDecodeDecision::Drop,
            [9] => crate::PreDecodeDecision::ProtocolError,
            _ => crate::PreDecodeDecision::Accept,
        };
        record.lock().unwrap().push((frame.id(), frame.into_body()));
        decision
    });
    let (handle, mut inbound, mut peer) = extension_transport(Some(hook));
    peer.write_all(&client_frame(0x7001, &[1, 2])).await.unwrap();
    peer.write_all(&client_frame(0x7002, &[0])).await.unwrap();
    let request = ClientMessage::ServerListRequest(ServerListRequest {});
    peer.write_all(&encode_client(&request).unwrap()).await.unwrap();
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Message(ClientMessage::ServerListRequest(_)))
    ));
    // Both frames were offered before the later message was delivered.
    assert_eq!(*seen.lock().unwrap(), [(0x7001, vec![1, 2]), (0x7002, vec![0])]);
    let stats = handle.stats();
    assert_eq!((stats.frames_received, stats.pre_decode_dropped), (2, 1));

    peer.write_all(&client_frame(0x7003, &[9])).await.unwrap();
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::ProtocolError
        })
    ));
}

/// VER-007: an extension hook sees only operator IDs. A client frame whose ID is neither a
/// message nor an operator ID (0x0a0d, the ID bytes of a PROXY v2 preface) is a protocol error
/// with a hook as without one, at once, before its body has come; the hook never sees it.
#[tokio::test(start_paused = true)]
async fn ver_007_a_hook_never_sees_an_id_that_is_neither_a_message_nor_an_operator_id() {
    assert!(!crate::is_extension_id(0x0a0d));
    assert!(ClientMessage::IDS.iter().all(|&id| id != 0x0a0d));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let hook: crate::ExtensionHook = Box::new(move |frame| {
        record.lock().unwrap().push(frame.id());
        crate::PreDecodeDecision::Accept
    });
    let (_handle, mut inbound, mut peer) = extension_transport(Some(hook));
    // Only the frame's header: the ID is refused before its body is waited for.
    let frame = client_frame(0x0a0d, b"QUIT\nmore");
    peer.write_all(&frame[..7]).await.unwrap();
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::ProtocolError
        })
    ));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn ver_007_operator_frames_without_a_hook_are_protocol_errors() {
    // VER-007 (Q-1528): the same in both directions. A server reading a client's frame...
    let (_handle, mut inbound, mut peer) = extension_transport(None);
    peer.write_all(&client_frame(0x7001, &[1])).await.unwrap();
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::ProtocolError
        })
    ));

    // ...and a client reading a server's frame.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10001));
    let (stream, mut server) = duplex(4096);
    let unsplit: Unsplit<ServerMessage, ClientMessage> = start(
        stream,
        ConnectionConfig::default(),
        PeerAddresses {
            client: addr,
            transport: addr,
        },
        None,
        [None, None],
        false,
    );
    let (_handle, mut inbound) = unsplit.split_hooks(None, None);
    let frame = FrameWriter::new(Direction::ServerToClient, 4096)
        .write(0x7001, &[1])
        .unwrap();
    server.write_all(&frame).await.unwrap();
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::ProtocolError
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn ver_007_extension_frames_are_sent_in_queue_order() {
    let (handle, _inbound, mut peer) = extension_transport(None);
    let message = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    let frame = crate::ExtensionFrame::new(0x7010, vec![5, 6, 7]).unwrap();
    assert_eq!(handle.try_send_extension(frame).unwrap(), SendOutcome::Queued);
    assert_eq!(handle.try_send(message.clone()).unwrap(), SendOutcome::Queued);
    // A body over the frame limit is dropped and counted; the connection stays open.
    let oversized = crate::ExtensionFrame::new(0x7011, vec![0; 1 << 20]).unwrap();
    assert_eq!(handle.try_send_extension(oversized).unwrap(), SendOutcome::Queued);
    assert_eq!(handle.try_send(message.clone()).unwrap(), SendOutcome::Queued);
    let frames = FrameWriter::new(Direction::ServerToClient, 4096);
    let body = message.encode(0).unwrap();
    for expected in [
        frames.write(0x7010, &[5, 6, 7]).unwrap(),
        frames.write(message.id(), &body).unwrap(),
        frames.write(message.id(), &body).unwrap(),
    ] {
        let mut actual = vec![0; expected.len()];
        peer.read_exact(&mut actual).await.unwrap();
        assert_eq!(actual, expected);
    }
    assert_eq!(handle.stats().outbound_dropped, 1);
    assert!(handle.outbox.status.borrow().closing.is_none());
}

/// The next server frame a raw peer reads, decoded.
async fn read_server(peer: &mut DuplexStream) -> ServerMessage {
    let len = peer.read_u32_le().await.unwrap();
    let mut bytes = len.to_le_bytes().to_vec();
    bytes.resize(4 + len as usize, 0);
    peer.read_exact(&mut bytes[4..]).await.unwrap();
    let frame = FrameReader::new(Direction::ServerToClient, 1024 * 1024)
        .read(&mut bytes.as_slice())
        .unwrap()
        .unwrap();
    ServerMessage::decode(frame.id, &frame.body, 0).unwrap()
}

fn disconnect(reason: DisconnectReason) -> ServerMessage {
    ServerMessage::Disconnect(Disconnect { reason, detail: None })
}

fn hello() -> ClientMessage {
    ClientMessage::Hello(Hello {
        protocol: PROTOCOL_VERSION,
        client_build: "0.1.0".into(),
        platform: Platform::Linux,
        realm: "synthetic-test".into(),
        role: Role::World,
        extensions: Vec::new(),
    })
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn net_022_an_undecodable_message_closes_logs_its_id_and_reason_and_tells_only_protocol_error() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::net_022_an_undecodable_message_closes_logs_its_id_and_reason_and_tells_only_protocol_error"
    )) {
        return;
    }
    let output = LogBuffer::default();
    let writer = output.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _log = tracing::subscriber::set_default(subscriber);
    // An address of its own: the reader logs at most one rejection per address per minute.
    let addr = std::net::SocketAddr::from(([192, 0, 2, 222], 10000));
    let (stream, mut peer) = duplex(4096);
    let (_handle, mut inbound) = start::<_, ClientMessage, ServerMessage>(
        stream,
        ConnectionConfig::default(),
        PeerAddresses {
            client: addr,
            transport: addr,
        },
        None,
        [None, None],
        false,
    )
    .split(None);

    // A Login whose password claims 255 bytes where 13 follow.
    let id = ClientMessage::Login(Login {
        account: String::new(),
        password: String::new(),
    })
    .id();
    let frame = FrameWriter::new(Direction::ClientToServer, 4096)
        .write(id, b"\x00\x00\xff\x00hidden-marker")
        .unwrap();
    peer.write_all(&frame).await.unwrap();

    // The sender is told only that it broke the protocol, then the stream ends.
    assert_eq!(
        read_server(&mut peer).await,
        disconnect(DisconnectReason::ProtocolError)
    );
    let mut rest = Vec::new();
    peer.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty());
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::ProtocolError
        })
    ));
    assert!(inbound.recv().await.is_none());

    // The server's log names the peer, the message ID and the reason, never the body.
    let bytes = output.0.lock().unwrap().clone();
    let logged = String::from_utf8(bytes).unwrap();
    let line = logged
        .lines()
        .find(|line| line.contains("inbound frame rejected"))
        .unwrap_or_else(|| panic!("no rejection line in {logged}"));
    assert!(line.contains(&format!("peer={addr}")), "{line}");
    assert!(line.contains(&format!("message_id=Some({id})")), "{line}");
    assert!(line.contains("length or count"), "{line}");
    assert!(!logged.contains("hidden-marker"));

    // A frame over the limit is refused from its length alone; the line still names the message
    // when its ID arrived with the length.
    let oversized_from = std::net::SocketAddr::from(([192, 0, 2, 223], 10000));
    let (stream, mut peer) = duplex(4096);
    let (_handle, mut inbound) = start::<_, ClientMessage, ServerMessage>(
        stream,
        ConnectionConfig::default(),
        PeerAddresses {
            client: oversized_from,
            transport: oversized_from,
        },
        None,
        [None, None],
        false,
    )
    .split(None);
    let mut oversized = 1_000_000_u32.to_le_bytes().to_vec();
    oversized.extend_from_slice(&[0]);
    oversized.extend_from_slice(&id.to_le_bytes());
    peer.write_all(&oversized).await.unwrap();
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::ProtocolError
        })
    ));
    let bytes = output.0.lock().unwrap().clone();
    let logged = String::from_utf8(bytes).unwrap();
    let line = logged
        .lines()
        .find(|line| {
            line.contains("inbound frame rejected") && line.contains(&format!("peer={oversized_from}"))
        })
        .unwrap_or_else(|| panic!("no rejection line for the oversized frame in {logged}"));
    assert!(line.contains(&format!("message_id=Some({id})")), "{line}");
    assert!(line.contains("exceeds"), "{line}");
}

#[tokio::test(start_paused = true)]
async fn net_030_pings_after_10_s_unsent_answers_pings_and_closes_after_30_s_unreceived() {
    let config = ConnectionConfig::default();
    assert_eq!(config.ping_after, Duration::from_secs(10));
    assert_eq!(config.idle_timeout, Duration::from_secs(30));
    let (_handle, mut inbound, mut peer) = local_transport(config, 4096);
    let started = Instant::now();

    // A Ping from the peer is answered at once with the same value.
    peer.write_all(&encode_client(&ClientMessage::Ping(Ping { value: 4242 })).unwrap())
        .await
        .unwrap();
    assert_eq!(
        read_server(&mut peer).await,
        ServerMessage::Pong(Pong { value: 4242 })
    );
    assert_eq!(started.elapsed(), Duration::ZERO);

    // 10 s after its last frame the end sends a Ping of its own; the peer answers it.
    let ServerMessage::Ping(Ping { value }) = read_server(&mut peer).await else {
        panic!("expected the idle Ping");
    };
    assert_eq!(started.elapsed(), Duration::from_secs(10));
    peer.write_all(&encode_client(&ClientMessage::Pong(Pong { value })).unwrap())
        .await
        .unwrap();

    // Then the peer falls silent: Pings every 10 s, and the close 30 s after its last frame.
    let mut pings = Vec::new();
    let end = loop {
        match read_server(&mut peer).await {
            ServerMessage::Ping(_) => pings.push(started.elapsed()),
            other => break other,
        }
    };
    assert_eq!(pings, [Duration::from_secs(20), Duration::from_secs(30)]);
    assert_eq!(end, disconnect(DisconnectReason::Timeout));
    assert_eq!(started.elapsed(), Duration::from_secs(40));
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::Timeout
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn net_031_first_message_within_5_s_and_login_within_30_s_of_connecting() {
    let config = ConnectionConfig::default();
    assert_eq!(config.first_message_timeout, Duration::from_secs(5));
    assert_eq!(config.authenticated_by, Duration::from_secs(30));
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10000));
    let peer_addresses = PeerAddresses {
        client: addr,
        transport: addr,
    };

    // No first message: closed 5 s after the connection was established.
    let (stream, mut peer) = duplex(4096);
    let started = Instant::now();
    let incoming = crate::testing::incoming_over(stream, config.clone(), peer_addresses).unwrap();
    let (_handle, mut inbound) = incoming.split();
    assert_eq!(
        read_server(&mut peer).await,
        disconnect(DisconnectReason::Timeout)
    );
    assert_eq!(started.elapsed(), Duration::from_secs(5));
    assert!(matches!(
        inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::Timeout
        })
    ));

    // A peer that says hello and answers every Ping, but never logs in: closed 30 s after
    // connecting. The same peer stays connected once the session layer records the login.
    for logs_in in [false, true] {
        let (stream, mut peer) = duplex(4096);
        let started = Instant::now();
        let incoming = crate::testing::incoming_over(stream, config.clone(), peer_addresses).unwrap();
        let (handle, mut inbound) = incoming.split();
        peer.write_all(&encode_client(&hello()).unwrap()).await.unwrap();
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(ClientMessage::Hello(_)))
        ));
        if logs_in {
            handle.clear_login_deadline();
        }
        let end = loop {
            match read_server(&mut peer).await {
                ServerMessage::Ping(Ping { value }) if started.elapsed() < Duration::from_secs(60) => {
                    peer.write_all(&encode_client(&ClientMessage::Pong(Pong { value })).unwrap())
                        .await
                        .unwrap();
                }
                other => break other,
            }
        };
        if logs_in {
            assert!(matches!(end, ServerMessage::Ping(_)));
            assert_eq!(started.elapsed(), Duration::from_secs(60));
            assert_eq!(
                handle.try_send(ServerMessage::Pong(Pong { value: 1 })).unwrap(),
                SendOutcome::Queued
            );
        } else {
            assert_eq!(end, disconnect(DisconnectReason::Timeout));
            assert_eq!(started.elapsed(), Duration::from_secs(30));
            assert!(matches!(
                inbound.recv().await,
                Some(Event::Closed {
                    reason: DisconnectReason::Timeout
                })
            ));
        }
    }
}

/// LIM-004, LIM-010 (Q-1685): a frame over the limit, a frame that does not decode and an unknown
/// message ID each tell the malformed frame hook once, with the connection's addresses, so the
/// forwarded client takes the strike. A frame cut short by the peer closing and a pre-decode
/// hook's own protocol error (the session's state check) do not.
#[tokio::test(start_paused = true)]
async fn lim_004_oversized_and_undecodable_frames_call_the_malformed_frame_hook_and_nothing_else_does() {
    let forwarded = PeerAddresses {
        client: std::net::SocketAddr::from(([198, 51, 100, 7], 40000)),
        transport: std::net::SocketAddr::from(([127, 0, 0, 2], 50000)),
    };
    let login = ClientMessage::Login(Login {
        account: String::new(),
        password: String::new(),
    })
    .id();
    let refused = ClientMessage::ServerListRequest(ServerListRequest {});
    let refused_id = refused.id();
    let unknown = (1..=u16::MAX)
        .find(|id| !ClientMessage::IDS.contains(id) && !crate::is_extension_id(*id))
        .unwrap();
    let mut oversized = 1_000_000_u32.to_le_bytes().to_vec();
    oversized.extend_from_slice(&[0, 1, 2, 3]);
    let whole = encode_client(&hello()).unwrap();
    let cut_short = whole[..whole.len() - 2].to_vec();
    let cases = [
        ("oversized", oversized, false, 1),
        (
            "undecodable",
            client_frame(login, b"\x00\x00\xff\x00short"),
            false,
            1,
        ),
        ("unknown message ID", client_frame(unknown, &[]), false, 1),
        (
            "refused by the pre-decode hook",
            encode_client(&refused).unwrap(),
            false,
            0,
        ),
        ("cut short by the peer", cut_short, true, 0),
    ];
    for (name, bytes, then_close, calls) in cases {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let config = ConnectionConfig {
            on_malformed_frame: Some(Arc::new(move |peer| record.lock().unwrap().push(peer))),
            ..ConnectionConfig::default()
        };
        let (stream, peer) = duplex(4096);
        let mut peer = Some(peer);
        let (_handle, mut inbound) =
            start::<_, ClientMessage, ServerMessage>(stream, config, forwarded, None, [None, None], false)
                .split_hooks(
                    Some(Box::new(move |id, _| {
                        if id == refused_id {
                            crate::PreDecodeDecision::ProtocolError
                        } else {
                            crate::PreDecodeDecision::Accept
                        }
                    })),
                    None,
                );
        peer.as_mut().unwrap().write_all(&bytes).await.unwrap();
        if then_close {
            peer = None;
        }
        assert!(
            matches!(
                inbound.recv().await,
                Some(Event::Closed {
                    reason: DisconnectReason::ProtocolError
                })
            ),
            "{name}"
        );
        assert_eq!(*seen.lock().unwrap(), vec![forwarded; calls], "{name}");
        drop(peer);
    }
}

/// LIM-011 and NET-010: a message the pre-decode hook drops is skipped to the end of its frame,
/// however its body arrives, and the next frame is read from its own length prefix.
#[tokio::test(start_paused = true)]
async fn lim_011_a_dropped_message_is_skipped_to_its_frame_end_and_the_next_is_delivered() {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10000));
    let addresses = PeerAddresses {
        client: addr,
        transport: addr,
    };
    let dropped = ClientMessage::Login(Login {
        account: "dropped".into(),
        password: "p".repeat(40),
    });
    let dropped_id = dropped.id();
    let kept = ClientMessage::ServerListRequest(ServerListRequest {});
    // A pipe far smaller than the dropped body, so the body is skipped across several reads.
    let (transport, mut peer) = duplex(16);
    let (handle, mut inbound) = start::<_, ClientMessage, ServerMessage>(
        transport,
        ConnectionConfig::default(),
        addresses,
        None,
        [None, None],
        false,
    )
    .split(Some(Box::new(move |id, _| {
        if id == dropped_id {
            crate::PreDecodeDecision::Drop
        } else {
            crate::PreDecodeDecision::Accept
        }
    })));
    let bytes = [
        encode_client(&dropped).unwrap(),
        encode_client(&kept).unwrap(),
        encode_client(&dropped).unwrap(),
        encode_client(&kept).unwrap(),
    ]
    .concat();
    let writer = tokio::spawn(async move {
        peer.write_all(&bytes).await.unwrap();
        peer
    });
    for _ in 0..2 {
        assert!(matches!(inbound.recv().await, Some(Event::Message(message)) if message == kept));
    }
    assert_eq!(handle.stats().pre_decode_dropped, 2);
    drop(writer.await.unwrap());
}

/// NET-033 and NET-022: a peer that closes between frames ends the connection quietly, as a
/// disconnection and not as a protocol error; one that closes inside a frame's length prefix is a
/// protocol error.
#[tokio::test(start_paused = true)]
async fn net_022_a_close_between_frames_is_a_disconnection_and_inside_a_length_a_protocol_error() {
    for (cut, reason) in [(0, DisconnectReason::Other), (2, DisconnectReason::ProtocolError)] {
        let (_handle, mut inbound, mut peer) = local_transport(ConnectionConfig::default(), 4096);
        let hello = encode_client(&hello()).unwrap();
        let next = encode_client(&ClientMessage::ServerListRequest(ServerListRequest {})).unwrap();
        peer.write_all(&[&hello[..], &next[..cut]].concat())
            .await
            .unwrap();
        drop(peer);
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Message(ClientMessage::Hello(_)))
        ));
        assert!(
            matches!(inbound.recv().await, Some(Event::Closed { reason: closed }) if closed == reason),
            "cut {cut}"
        );
    }
}

/// NET-010: a frame is read whatever the socket reads cut it into, its length prefix included,
/// and the bytes after it stay for the next frame.
#[tokio::test(start_paused = true)]
async fn net_010_frames_cut_anywhere_by_the_socket_are_read_whole() {
    let first = ClientMessage::Login(Login {
        account: "split".into(),
        password: "p".repeat(40),
    });
    let second = ClientMessage::ServerListRequest(ServerListRequest {});
    let bytes = [encode_client(&first).unwrap(), encode_client(&second).unwrap()].concat();
    for cut in 1..bytes.len() {
        let (_handle, mut inbound, mut peer) = local_transport(ConnectionConfig::default(), 4096);
        peer.write_all(&bytes[..cut]).await.unwrap();
        yield_now().await;
        peer.write_all(&bytes[cut..]).await.unwrap();
        assert!(
            matches!(inbound.recv().await, Some(Event::Message(message)) if message == first),
            "cut {cut}"
        );
        assert!(
            matches!(inbound.recv().await, Some(Event::Message(message)) if message == second),
            "cut {cut}"
        );
    }
}
