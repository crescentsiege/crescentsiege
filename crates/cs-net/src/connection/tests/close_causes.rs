//! What ended a connection ([`CloseInfo::cause`]) and whether its `Disconnect` was written
//! ([`CloseInfo::goodbye`]), for the application's log (NET-030 to NET-033). On Tokio's paused
//! clock, so no test waits for a timer.

use super::*;

/// The terminal event, after any messages still queued for the application.
async fn close_info(inbound: &mut Inbound<ClientMessage>) -> CloseInfo {
    loop {
        match inbound.recv_with_close_info().await {
            Some(Event::Message(_)) => {}
            Some(Event::Closed { reason }) => return reason,
            None => panic!("the terminal event was already taken"),
        }
    }
}

fn summary(close: &CloseInfo) -> (CloseCause, DisconnectReason, bool) {
    (close.cause, close.reason, close.goodbye)
}

/// NET-032: a connection whose outbound queue stays full past `queue_full_timeout` names the
/// full queue, not a timeout of the peer, though both close with `Timeout`. A peer that reads
/// nothing gets no `Disconnect`: it is written to the stream, not queued, and the stream is full.
#[tokio::test(start_paused = true)]
async fn net_032_a_full_outbound_queue_past_its_time_is_named_and_says_no_goodbye_was_written() {
    let config = ConnectionConfig {
        outbound_capacity: 2,
        queue_full_timeout: Duration::from_millis(50),
        ..ConnectionConfig::default()
    };
    let (handle, mut inbound, mut peer) = local_transport(config, 1);
    peer.write_all(&encode_client(&hello()).unwrap()).await.unwrap();
    let reply = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    // One frame blocks in the writer on the one-byte pipe; the rest fill the queue.
    while !matches!(handle.try_send(reply.clone()), Err(TrySendError::Full(_))) {
        yield_now().await;
    }
    let started = Instant::now();
    let close = close_info(&mut inbound).await;
    assert_eq!(
        summary(&close),
        (CloseCause::QueueFull, DisconnectReason::Timeout, false)
    );
    assert!(close.peer_disconnect.is_none());
    assert!(started.elapsed() >= Duration::from_millis(50));
    assert_eq!(close.cause.as_str(), "queue_full");
}

/// A peer that closes between frames, one that sends `Disconnect`, and one that sends a frame
/// that does not decode are told apart; only the protocol error gets this side's `Disconnect`.
#[tokio::test(start_paused = true)]
async fn net_022_net_033_peer_close_peer_disconnect_and_protocol_error_are_told_apart() {
    // EOF after a whole frame.
    let (_handle, mut inbound, mut peer) = local_transport(ConnectionConfig::default(), 4096);
    peer.write_all(&encode_client(&hello()).unwrap()).await.unwrap();
    drop(peer);
    let close = close_info(&mut inbound).await;
    assert_eq!(
        summary(&close),
        (CloseCause::PeerClosed, DisconnectReason::Other, false)
    );
    assert_eq!(close.cause.as_str(), "peer_closed");

    // The peer's own Disconnect.
    let (_handle, mut inbound, mut peer) = local_transport(ConnectionConfig::default(), 4096);
    let goodbye = ClientMessage::Disconnect(Disconnect {
        reason: DisconnectReason::Shutdown,
        detail: None,
    });
    peer.write_all(&encode_client(&goodbye).unwrap()).await.unwrap();
    let close = close_info(&mut inbound).await;
    assert_eq!(
        summary(&close),
        (CloseCause::PeerDisconnect, DisconnectReason::Shutdown, false)
    );
    assert!(close.peer_disconnect.is_some());

    // A frame with an ID no message has: this side says why before it closes.
    let (_handle, mut inbound, mut peer) = local_transport(ConnectionConfig::default(), 4096);
    peer.write_all(&[3, 0, 0, 0, 0, 0xff, 0xfe]).await.unwrap();
    let close = close_info(&mut inbound).await;
    assert_eq!(
        summary(&close),
        (CloseCause::ProtocolError, DisconnectReason::ProtocolError, true)
    );
    assert_eq!(
        read_server(&mut peer).await,
        disconnect(DisconnectReason::ProtocolError)
    );
}

/// NET-030, NET-031: the first-message time and the idle time both close with `Timeout`, and each
/// is named; the `Disconnect` reaches a peer whose pipe has room.
#[tokio::test(start_paused = true)]
async fn net_030_net_031_first_message_and_idle_timeouts_are_named_apart() {
    let (_handle, mut inbound, _peer) = local_transport(ConnectionConfig::default(), 4096);
    assert_eq!(
        summary(&close_info(&mut inbound).await),
        (CloseCause::FirstMessageTimeout, DisconnectReason::Timeout, true)
    );

    let (_handle, mut inbound, mut peer) = local_transport(ConnectionConfig::default(), 4096);
    peer.write_all(&encode_client(&hello()).unwrap()).await.unwrap();
    assert_eq!(
        summary(&close_info(&mut inbound).await),
        (CloseCause::IdleTimeout, DisconnectReason::Timeout, true)
    );
}

/// The application's own closes are named as such, with the reason it gave, and with whether its
/// `Disconnect` was written: at once on a pipe with room, never on one the peer does not read.
#[tokio::test(start_paused = true)]
async fn net_033_application_closes_are_local_and_say_whether_the_goodbye_was_written() {
    for (room, goodbye) in [(4096, true), (1, false)] {
        let (handle, mut inbound, mut peer) = local_transport(ConnectionConfig::default(), room);
        peer.write_all(&encode_client(&hello()).unwrap()).await.unwrap();
        assert!(handle.close(DisconnectReason::Kicked));
        assert_eq!(
            summary(&close_info(&mut inbound).await),
            (CloseCause::LocalClose, DisconnectReason::Kicked, goodbye),
            "room {room}"
        );
    }

    let (handle, mut inbound, mut peer) = local_transport(ConnectionConfig::default(), 4096);
    peer.write_all(&encode_client(&hello()).unwrap()).await.unwrap();
    assert!(handle.close_on_output_failure());
    assert_eq!(
        summary(&close_info(&mut inbound).await),
        (CloseCause::OutputFailure, DisconnectReason::Other, true)
    );
}

#[test]
fn close_causes_are_named_in_snake_case() {
    for (cause, name) in [
        (CloseCause::PeerDisconnect, "peer_disconnect"),
        (CloseCause::ReadError, "read_error"),
        (CloseCause::WriteError, "write_error"),
        (CloseCause::LoginTimeout, "login_timeout"),
        (CloseCause::ApplicationStalled, "application_stalled"),
        (CloseCause::ApplicationClosed, "application_closed"),
        (CloseCause::HookPanicked, "hook_panicked"),
        (CloseCause::LocalClose, "local_close"),
        (CloseCause::OutputFailure, "output_failure"),
        (CloseCause::Internal, "internal"),
    ] {
        assert_eq!(cause.as_str(), name);
        assert_eq!(cause.to_string(), name);
    }
    assert_eq!(CloseInfo::default().cause, CloseCause::Internal);
}

/// A connection with a one-byte pipe whose writer holds one `LoginFail` and whose queue of
/// `capacity` is full, its NET-032 timer running.
async fn backed_up(
    capacity: usize,
    queue_full_timeout: Duration,
) -> (
    ConnectionHandle<ServerMessage>,
    Inbound<ClientMessage>,
    DuplexStream,
    ServerMessage,
) {
    let config = ConnectionConfig {
        outbound_capacity: capacity,
        queue_full_timeout,
        ..ConnectionConfig::default()
    };
    let (handle, inbound, mut peer) = local_transport(config, 1);
    peer.write_all(&encode_client(&hello()).unwrap()).await.unwrap();
    let reply = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    assert_eq!(handle.try_send(reply.clone()).unwrap(), SendOutcome::Queued);
    yield_now().await;
    while !matches!(handle.try_send(reply.clone()), Err(TrySendError::Full(_))) {}
    assert_eq!(handle.stats().outbound_queued, capacity);
    assert!(handle.outbox.status.borrow().full_since.is_some());
    (handle, inbound, peer, reply)
}

/// SRV-010A (Q-2454), NET-032: a client that still reads, behind a queue that stays full past its
/// time, gets the close's `Disconnect { timeout }` right after the frame being written, not
/// after the queue.
#[tokio::test(start_paused = true)]
async fn srv_010a_net_032_a_full_queue_close_says_goodbye_to_a_client_that_reads() {
    let (_handle, mut inbound, mut peer, reply) = backed_up(2, Duration::from_millis(50)).await;
    // Past the timer the close begins; then the client reads.
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(read_server(&mut peer).await, reply);
    assert_eq!(
        read_server(&mut peer).await,
        disconnect(DisconnectReason::Timeout)
    );
    assert_eq!(
        summary(&close_info(&mut inbound).await),
        (CloseCause::QueueFull, DisconnectReason::Timeout, true)
    );
}

/// SRV-010A (Q-2454), NET-033: a close after the queue (`close_after_flush`) gives the queue half
/// of `disconnect_timeout`. A client that starts reading only after that gets the frame being
/// written, at most the one queued frame cut short, then the reason in place of the rest of the
/// queue, which it would never have read in time; a client that reads at once gets all of it.
#[tokio::test(start_paused = true)]
async fn srv_010a_a_flushing_close_gives_a_slow_reader_its_goodbye_in_place_of_the_queue() {
    let disconnect_timeout = ConnectionConfig::default().disconnect_timeout;
    for (wait, all) in [(disconnect_timeout * 4 / 5, false), (Duration::ZERO, true)] {
        let (handle, mut inbound, mut peer, reply) = backed_up(8, Duration::from_secs(60)).await;
        assert!(handle.close_after_flush(DisconnectReason::Kicked));
        tokio::time::sleep(wait).await;
        let mut replies = 0;
        let end = loop {
            match read_server(&mut peer).await {
                message if message == reply => replies += 1,
                other => break other,
            }
        };
        assert_eq!(end, disconnect(DisconnectReason::Kicked), "wait {wait:?}");
        if all {
            assert_eq!(replies, 9);
        } else {
            assert!((1..=2).contains(&replies), "{replies} replies after {wait:?}");
        }
        assert_eq!(
            summary(&close_info(&mut inbound).await),
            (CloseCause::LocalClose, DisconnectReason::Kicked, true)
        );
    }
}

/// NET-030, NET-031: a connection that sends nothing ends at whichever of its first-message and
/// idle times comes first, and the close names that one: with an idle time shorter than the
/// first-message time, the idle time.
#[tokio::test(start_paused = true)]
async fn net_030_net_031_the_earlier_of_the_first_message_and_idle_times_names_the_close() {
    let config = ConnectionConfig {
        first_message_timeout: Duration::from_secs(60),
        idle_timeout: Duration::from_secs(5),
        ..ConnectionConfig::default()
    };
    let (_handle, mut inbound, _peer) = local_transport(config, 4096);
    assert_eq!(
        summary(&close_info(&mut inbound).await),
        (CloseCause::IdleTimeout, DisconnectReason::Timeout, true)
    );
}

/// A connection whose pipe one `LoginFail` fills, with four of them sent: the writer has written
/// the first and holds the other three, none of their bytes written yet.
async fn first_frame_fills_the_pipe() -> (
    ConnectionHandle<ServerMessage>,
    Inbound<ClientMessage>,
    DuplexStream,
    ServerMessage,
) {
    let reply = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    let frame = {
        let (handle, _inbound, mut probe) = local_transport(ConnectionConfig::default(), 4096);
        assert_eq!(handle.try_send(reply.clone()).unwrap(), SendOutcome::Queued);
        4 + probe.read_u32_le().await.unwrap() as usize
    };
    let config = ConnectionConfig {
        queue_full_timeout: Duration::from_secs(60),
        ..ConnectionConfig::default()
    };
    let (handle, inbound, mut peer) = local_transport(config, frame);
    peer.write_all(&encode_client(&hello()).unwrap()).await.unwrap();
    // The first fills the pipe; the writer takes the next three as one batch, its first write
    // blocked before any byte.
    for count in [1, 3] {
        for _ in 0..count {
            assert_eq!(handle.try_send(reply.clone()).unwrap(), SendOutcome::Queued);
        }
        for _ in 0..20 {
            yield_now().await;
        }
    }
    (handle, inbound, peer, reply)
}

/// The `LoginFail`s `peer` reads before the message that ends them, and that message.
async fn replies_then(peer: &mut DuplexStream, reply: &ServerMessage) -> (usize, ServerMessage) {
    let mut replies = 0;
    loop {
        match read_server(peer).await {
            message if message == *reply => replies += 1,
            other => return (replies, other),
        }
    }
}

/// SRV-010A (Q-2454), NET-033: a close after the queue keeps the frames its writer had taken but
/// not yet begun to write: a client that reads gets all four replies, then the `Disconnect`.
#[tokio::test(start_paused = true)]
async fn srv_010a_a_flushing_close_keeps_frames_whose_write_had_not_begun() {
    let (handle, mut inbound, mut peer, reply) = first_frame_fills_the_pipe().await;
    assert!(handle.close_after_flush(DisconnectReason::Kicked));
    assert_eq!(
        replies_then(&mut peer, &reply).await,
        (4, disconnect(DisconnectReason::Kicked))
    );
    assert_eq!(
        summary(&close_info(&mut inbound).await),
        (CloseCause::LocalClose, DisconnectReason::Kicked, true)
    );
}

/// SRV-010A (Q-2454), NET-033: a close at once does not wait for frames its writer had taken but
/// not yet begun to write: a client that reads gets the one reply already written, then the
/// `Disconnect`.
#[tokio::test(start_paused = true)]
async fn srv_010a_a_close_at_once_drops_frames_whose_write_had_not_begun() {
    let (handle, mut inbound, mut peer, reply) = first_frame_fills_the_pipe().await;
    assert!(handle.close(DisconnectReason::Kicked));
    assert_eq!(
        replies_then(&mut peer, &reply).await,
        (1, disconnect(DisconnectReason::Kicked))
    );
    assert_eq!(
        summary(&close_info(&mut inbound).await),
        (CloseCause::LocalClose, DisconnectReason::Kicked, true)
    );
}
