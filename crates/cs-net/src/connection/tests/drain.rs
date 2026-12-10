//! NET-033 (Q-1693): after its `HelloReject` or `Disconnect` the server half-closes, then reads and
//! discards what the peer still sends for at most 1 s or 64 KiB before it closes. On Tokio's
//! paused clock, so the 1 s bound is exact and no test waits for it.

use std::sync::atomic::AtomicBool;

use cs_proto::{HelloReject, HelloRejectReason};
use tokio::time::sleep;

use super::*;

/// An admission permit that says when the connection let go of it: the end of the drain.
struct Permit(Arc<AtomicBool>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct Server {
    handle: ConnectionHandle<ServerMessage>,
    inbound: Inbound<ClientMessage>,
    peer: DuplexStream,
    released: Arc<AtomicBool>,
}

impl Server {
    fn start(buffer: usize) -> Self {
        let released = Arc::new(AtomicBool::new(false));
        let permit: AdmissionPermit = Box::new(Permit(released.clone()));
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 10000));
        let peer = PeerAddresses {
            client: addr,
            transport: addr,
        };
        let (stream, other) = duplex(buffer);
        let (handle, inbound) = start(
            stream,
            ConnectionConfig::default(),
            peer,
            None,
            [Some(permit), None],
            false,
        )
        .split(None);
        Self {
            handle,
            inbound,
            peer: other,
            released,
        }
    }

    fn released(&self) -> bool {
        self.released.load(Ordering::SeqCst)
    }

    /// Whether the connection lets go of its permit without the clock moving.
    async fn released_without_waiting(&self) -> bool {
        let at = Instant::now();
        for _ in 0..1000 {
            if self.released() {
                return at.elapsed() == Duration::ZERO;
            }
            yield_now().await;
        }
        false
    }

    /// The peer says `Hello`, and the application has it.
    async fn hello(&mut self) {
        self.peer
            .write_all(&encode_client(&hello()).unwrap())
            .await
            .unwrap();
        assert!(matches!(
            self.inbound.recv().await,
            Some(Event::Message(ClientMessage::Hello(_)))
        ));
    }

    /// The peer reads `expected`, then the end of the server's side: the half-close.
    async fn read_goodbye(&mut self, expected: &[ServerMessage]) {
        for message in expected {
            assert_eq!(&read_server(&mut self.peer).await, message);
        }
        let mut byte = [0; 1];
        assert_eq!(self.peer.read(&mut byte).await.unwrap(), 0);
    }

    /// The application's terminal event comes at once; the drain has not let go yet.
    async fn closed(&mut self, reason: DisconnectReason) {
        assert!(matches!(
            self.inbound.recv().await,
            Some(Event::Closed { reason: closed }) if closed == reason
        ));
        assert!(!self.released());
    }
}

fn reject(reason: HelloRejectReason) -> ServerMessage {
    ServerMessage::HelloReject(HelloReject {
        reason,
        min_client_build: None,
    })
}

/// The ways the server says goodbye: a reject flushed before its `Disconnect` (SES-001), an
/// immediate close, and a `Disconnect` the application queued itself.
#[derive(Debug, Clone, Copy)]
enum Goodbye {
    RejectThenClose,
    Close,
    QueuedDisconnect,
}

impl Goodbye {
    const ALL: [Self; 3] = [Self::RejectThenClose, Self::Close, Self::QueuedDisconnect];

    /// Say it; returns what the peer reads and the application's close reason.
    fn say(self, handle: &ConnectionHandle<ServerMessage>) -> (Vec<ServerMessage>, DisconnectReason) {
        match self {
            Self::RejectThenClose => {
                let reject = reject(HelloRejectReason::Maintenance);
                handle.try_send(reject.clone()).unwrap();
                assert!(handle.close_after_flush(DisconnectReason::Maintenance));
                (
                    vec![reject, disconnect(DisconnectReason::Maintenance)],
                    DisconnectReason::Maintenance,
                )
            }
            Self::Close => {
                assert!(handle.close(DisconnectReason::Kicked));
                (
                    vec![disconnect(DisconnectReason::Kicked)],
                    DisconnectReason::Kicked,
                )
            }
            Self::QueuedDisconnect => {
                let bye = disconnect(DisconnectReason::Shutdown);
                handle.try_send(bye.clone()).unwrap();
                (vec![bye], DisconnectReason::Shutdown)
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn net_033_after_every_goodbye_the_server_half_closes_and_drains_a_trickling_peer_for_1_s() {
    let frame = encode_client(&ClientMessage::Pong(Pong { value: 7 })).unwrap();
    for goodbye in Goodbye::ALL {
        let mut server = Server::start(64 * 1024);
        server.hello().await;
        let (expected, reason) = goodbye.say(&server.handle);
        server.read_goodbye(&expected).await;
        let half_closed = Instant::now();
        server.closed(reason).await;
        // A frame every 100 ms is read and discarded until the second is up, never decoded.
        let refused = loop {
            sleep(Duration::from_millis(100)).await;
            if server.peer.write_all(&frame).await.is_err() {
                break Instant::now();
            }
            assert!(
                half_closed.elapsed() <= CLOSE_DRAIN_TIME,
                "{goodbye:?}: still open after {:?}",
                half_closed.elapsed()
            );
        };
        let lingered = refused - half_closed;
        assert!(
            lingered >= CLOSE_DRAIN_TIME && lingered <= CLOSE_DRAIN_TIME + Duration::from_millis(100),
            "{goodbye:?}: {lingered:?}"
        );
        assert!(server.released(), "{goodbye:?}");
        assert_eq!(server.handle.stats().frames_received, 1, "{goodbye:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn net_033_the_drain_ends_at_64_kib_from_a_peer_that_keeps_sending() {
    let mut server = Server::start(4 * CLOSE_DRAIN_BYTES);
    server.hello().await;
    let (expected, reason) = Goodbye::RejectThenClose.say(&server.handle);
    server.read_goodbye(&expected).await;
    server.closed(reason).await;
    // Twice the bound, all at once: the server stops reading at the bound and closes long
    // before its second is up.
    server
        .peer
        .write_all(&vec![0x5a; 2 * CLOSE_DRAIN_BYTES])
        .await
        .unwrap();
    sleep(CLOSE_DRAIN_TIME / 10).await;
    assert!(server.released());
    assert!(server.peer.write_all(&[0]).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn net_033_the_drain_reads_at_most_64_kib_and_stops_at_the_peers_close() {
    // Exactly the bound, with what the frame reader had read ahead counted in it.
    let (mut reader, mut writer) = duplex(4 * CLOSE_DRAIN_BYTES);
    writer.write_all(&vec![1; 3 * CLOSE_DRAIN_BYTES]).await.unwrap();
    let started = Instant::now();
    assert_eq!(drain_after_goodbye(&mut reader, 100).await, CLOSE_DRAIN_BYTES);
    assert_eq!(started.elapsed(), Duration::ZERO);
    let mut rest = Vec::new();
    drop(writer);
    reader.read_to_end(&mut rest).await.unwrap();
    assert_eq!(rest.len(), 3 * CLOSE_DRAIN_BYTES - (CLOSE_DRAIN_BYTES - 100));

    // A peer that closes its side ends the drain at once.
    let (mut reader, mut writer) = duplex(1024);
    writer.write_all(&[2; 10]).await.unwrap();
    writer.shutdown().await.unwrap();
    assert_eq!(drain_after_goodbye(&mut reader, 0).await, 10);
    assert_eq!(started.elapsed(), Duration::ZERO);

    // A silent peer that keeps its side open is let go after the second.
    let (mut reader, _writer) = duplex(1024);
    assert_eq!(drain_after_goodbye(&mut reader, 0).await, 0);
    assert_eq!(started.elapsed(), CLOSE_DRAIN_TIME);
}

#[tokio::test(start_paused = true)]
async fn net_033_a_peer_that_closes_after_the_goodbye_is_let_go_at_once() {
    let mut server = Server::start(1024);
    server.hello().await;
    let (expected, reason) = Goodbye::Close.say(&server.handle);
    server.read_goodbye(&expected).await;
    server.closed(reason).await;
    server.peer.shutdown().await.unwrap();
    assert!(server.released_without_waiting().await);
}

#[tokio::test(start_paused = true)]
async fn net_033_without_a_goodbye_of_its_own_the_server_does_not_linger() {
    // The peer's own `Disconnect` is answered by closing without a frame: nothing to drain for.
    let mut server = Server::start(1024);
    server.hello().await;
    let bye = ClientMessage::Disconnect(Disconnect {
        reason: DisconnectReason::Other,
        detail: None,
    });
    server
        .peer
        .write_all(&encode_client(&bye).unwrap())
        .await
        .unwrap();
    assert!(matches!(
        server.inbound.recv().await,
        Some(Event::Closed {
            reason: DisconnectReason::Other
        })
    ));
    let mut rest = Vec::new();
    server.peer.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty());
    assert!(server.released_without_waiting().await);
}
