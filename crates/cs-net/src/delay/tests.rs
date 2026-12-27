use std::time::Duration;

use cs_proto::{
    ClientMessage, Direction, FrameWriter, LoginFail, LoginFailReason, ServerListRequest, ServerMessage,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio::time::Instant;

use super::*;
use crate::{ConnectError, ConnectionConfig, Event, PeerAddresses};

const MAX_FRAME: u32 = 64 * 1024;

fn delay(one_way_ms: u64, jitter_ms: u64, seed: u64) -> LinkDelay {
    LinkDelay {
        one_way: Duration::from_millis(one_way_ms),
        jitter: Duration::from_millis(jitter_ms),
        seed,
    }
}

/// A frame of `body.len()` body bytes whose first body byte numbers it.
fn frame(number: u8, body_len: usize) -> Vec<u8> {
    let length = u32::try_from(body_len + 3).unwrap();
    let mut bytes = length.to_le_bytes().to_vec();
    bytes.extend_from_slice(&[0, 1, 0]);
    bytes.push(number);
    bytes.resize(4 + length as usize, 0xAA);
    bytes
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Vec<u8> {
    let mut prefix = [0_u8; 4];
    reader.read_exact(&mut prefix).await.unwrap();
    let mut bytes = prefix.to_vec();
    bytes.resize(4 + u32::from_le_bytes(prefix) as usize, 0);
    reader.read_exact(&mut bytes[4..]).await.unwrap();
    bytes
}

#[test]
fn tst_053_link_delay_round_trip_halves_and_is_bounded() {
    let link = LinkDelay::round_trip(Duration::from_millis(250), Duration::from_millis(30), 7);
    assert_eq!(link.one_way, Duration::from_millis(125));
    assert!(link.is_valid());
    assert!(!LinkDelay::round_trip(Duration::from_secs(20), Duration::from_millis(1), 0).is_valid());
    assert!(
        !LinkDelay {
            one_way: Duration::MAX,
            jitter: Duration::from_secs(1),
            seed: 0
        }
        .is_valid()
    );
    assert!(ConnectionConfig::default().link_delay.is_none());
    let config = ConnectionConfig {
        link_delay: Some(delay(9_000, 2_000, 0)),
        ..ConnectionConfig::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConnectError::InvalidConfig("link_delay"))
    ));
}

#[test]
fn tst_053_samples_stay_within_bounds_keep_order_and_repeat_by_seed() {
    let start = Instant::now();
    let mut first = DelaySampler::new(delay(50, 40, 11), 1);
    let mut again = DelaySampler::new(delay(50, 40, 11), 1);
    let mut other = DelaySampler::new(delay(50, 40, 12), 1);
    let mut previous = start;
    let mut differs = false;
    let mut distinct = std::collections::BTreeSet::new();
    for step in 0..2_000_u64 {
        let arrived = start + Duration::from_micros(step * 700);
        let due = first.due(arrived);
        assert!(due >= arrived + Duration::from_millis(50), "step {step}");
        assert!(due <= arrived + Duration::from_millis(90), "step {step}");
        assert!(due >= previous, "step {step} overtook");
        previous = due;
        assert_eq!(again.due(arrived), due);
        differs |= other.due(arrived) != due;
        distinct.insert(due - arrived);
    }
    assert!(differs, "another seed draws other delays");
    assert!(distinct.len() > 100, "the jitter varies: {}", distinct.len());
    let mut fixed = DelaySampler::new(delay(20, 0, 3), 2);
    assert_eq!(fixed.due(start), start + Duration::from_millis(20));
}

#[tokio::test(start_paused = true)]
async fn tst_053_relay_delays_frames_both_ways_within_bounds_in_order() {
    let (network, mut server) = duplex(1 << 20);
    let mut connection = relay(network, delay(50, 20, 5), MAX_FRAME);
    let sent = Instant::now();
    let mut outgoing = Vec::new();
    for number in 0..40_u8 {
        outgoing.extend(frame(number, usize::from(number) * 37));
    }
    connection.write_all(&outgoing).await.unwrap();
    server.write_all(&outgoing).await.unwrap();
    for number in 0..40_u8 {
        let up = read_frame(&mut server).await;
        assert_eq!(up, frame(number, usize::from(number) * 37));
        let elapsed = sent.elapsed();
        assert!(elapsed >= Duration::from_millis(50), "{number}: {elapsed:?}");
        assert!(elapsed <= Duration::from_millis(71), "{number}: {elapsed:?}");
    }
    for number in 0..40_u8 {
        let down = read_frame(&mut connection).await;
        assert_eq!(down, frame(number, usize::from(number) * 37));
        assert!(sent.elapsed() <= Duration::from_millis(71));
    }
}

#[tokio::test(start_paused = true)]
async fn tst_053_relay_times_each_frame_from_its_own_arrival() {
    let (network, mut server) = duplex(1 << 20);
    let mut connection = relay(network, delay(100, 0, 1), MAX_FRAME);
    let start = Instant::now();
    connection.write_all(&frame(1, 10)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    connection.write_all(&frame(2, 10)).await.unwrap();
    assert_eq!(read_frame(&mut server).await, frame(1, 10));
    assert_eq!(start.elapsed(), Duration::from_millis(100));
    assert_eq!(read_frame(&mut server).await, frame(2, 10));
    assert_eq!(start.elapsed(), Duration::from_millis(130));
}

#[tokio::test(start_paused = true)]
async fn tst_053_relay_passes_close_after_held_frames_and_oversized_frames_through() {
    let (network, mut server) = duplex(1 << 20);
    let mut connection = relay(network, delay(40, 10, 2), 64);
    let start = Instant::now();
    let big = frame(9, 200);
    connection.write_all(&frame(1, 8)).await.unwrap();
    connection.write_all(&big).await.unwrap();
    connection.shutdown().await.unwrap();
    let mut received = Vec::new();
    server.read_to_end(&mut received).await.unwrap();
    assert!(start.elapsed() >= Duration::from_millis(40));
    let mut expected = frame(1, 8);
    expected.extend(big);
    assert_eq!(received, expected);
    drop(server);
    let mut rest = Vec::new();
    assert_eq!(connection.read_to_end(&mut rest).await.unwrap(), 0);
}

#[tokio::test(start_paused = true)]
async fn tst_053_a_delayed_connection_sends_and_receives_messages_late() {
    let (network, mut server) = duplex(1 << 20);
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10000));
    let peer = PeerAddresses {
        client: addr,
        transport: addr,
    };
    let config = ConnectionConfig {
        link_delay: Some(delay(60, 0, 0)),
        ..ConnectionConfig::default()
    };
    let (handle, mut inbound) = crate::start_client(network, config, peer).split(None);
    let start = Instant::now();
    let reply = ServerMessage::LoginFail(LoginFail {
        reason: LoginFailReason::BadCredentials,
        until: None,
        retry_after: None,
    });
    let bytes = FrameWriter::new(Direction::ServerToClient, 4096)
        .write(reply.id(), &reply.encode(0).unwrap())
        .unwrap();
    server.write_all(&bytes).await.unwrap();
    match inbound.recv().await {
        Some(Event::Message(message)) => assert_eq!(message, reply),
        other => panic!("{other:?}"),
    }
    assert_eq!(start.elapsed(), Duration::from_millis(60));
    let request = ClientMessage::ServerListRequest(ServerListRequest {});
    let sent = Instant::now();
    handle.try_send(request.clone()).unwrap();
    let frame = read_frame(&mut server).await;
    assert_eq!(sent.elapsed(), Duration::from_millis(60));
    let expected = FrameWriter::new(Direction::ClientToServer, 4096)
        .write(request.id(), &request.encode(0).unwrap())
        .unwrap();
    assert_eq!(frame, expected);
}

/// The relay follows the clock of the runtime it runs on: on a paused runtime moved only by
/// `tokio::time::advance` from outside (as a replay's network thread is moved, Q-2028), a frame
/// comes out when that clock reaches its time and not before.
#[test]
fn tst_053_q_2028_a_virtual_clock_decides_when_delayed_frames_come_out() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    let settle = |runtime: &tokio::runtime::Runtime| {
        runtime.block_on(async {
            for _ in 0..64 {
                tokio::task::yield_now().await;
            }
        });
    };
    let (out, arrived) = std::sync::mpsc::channel();
    let mut connection = runtime.block_on(async {
        let (network, mut server) = duplex(1 << 16);
        let connection = relay(network, delay(60, 0, 9), MAX_FRAME);
        let start = Instant::now();
        tokio::spawn(async move {
            for _ in 0..2 {
                let bytes = read_frame(&mut server).await;
                out.send((bytes[7], start.elapsed())).unwrap();
            }
        });
        connection
    });
    runtime.block_on(connection.write_all(&frame(1, 4))).unwrap();
    settle(&runtime);
    runtime.block_on(tokio::time::advance(Duration::from_millis(59)));
    settle(&runtime);
    assert!(
        arrived.try_recv().is_err(),
        "out before the virtual clock reached it"
    );
    runtime.block_on(connection.write_all(&frame(2, 4))).unwrap();
    settle(&runtime);
    runtime.block_on(tokio::time::advance(Duration::from_millis(1)));
    settle(&runtime);
    assert_eq!(arrived.try_recv().unwrap(), (1, Duration::from_millis(60)));
    assert!(arrived.try_recv().is_err());
    runtime.block_on(tokio::time::advance(Duration::from_millis(59)));
    settle(&runtime);
    assert_eq!(arrived.try_recv().unwrap(), (2, Duration::from_millis(119)));
}
