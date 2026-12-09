#![no_main]

//! The server end of a real connection fed a stranger's bytes: the transport's first-frame
//! reader with the pre-login and after-login frame limits, the pre-decode hooks (the message rate
//! limiter and a drop or refuse policy), the operator extension hook, control messages, and,
//! from a listed proxy, the listener's PROXY v2 stream reader before them (NET-005, NET-010,
//! NET-011, NET-020, LIM-011). Only the socket and TLS are replaced (`cs_net::testing`).
//!
//! Input: one configuration byte, then the bytes the peer writes.
//! - bit 0: the peer is a listed proxy, so the bytes start with a PROXY v2 preface;
//! - bit 1: the session installs an extension hook that accepts even IDs;
//! - bits 2-3: pre-decode policy: accept, drop odd IDs, refuse IDs with bit 2 set, drop all;
//! - bits 4-7: the peer writes in chunks of 2^n bytes.
//!
//! The session side does what a server session does to the transport: `Hello` sets the
//! negotiated minor, `Login` switches to the after-login limits.

use std::net::SocketAddr;
use std::sync::LazyLock;

use cs_net::limits::{LimitsConfig, MessageLimiter, chain};
use cs_net::testing::{DEFAULT_PIPE_BYTES, incoming_over, incoming_through_proxy};
use cs_net::{ConnectionConfig, Event, ExtensionFrame, LimitsPhase, PeerAddresses, PreDecodeDecision};
use cs_proto::{ClientMessage, PROTOCOL_VERSION};
use libfuzzer_sys::fuzz_target;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::Runtime;

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("a current-thread runtime")
});

static LIMITS: LazyLock<LimitsConfig> = LazyLock::new(LimitsConfig::default);

fuzz_target!(|data: &[u8]| {
    let Some((&config, bytes)) = data.split_first() else {
        return;
    };
    RUNTIME.block_on(run(config, bytes));
});

async fn run(config: u8, bytes: &[u8]) {
    let proxy = SocketAddr::from(([10, 77, 0, 1], 41000));
    let (mut client, server) = tokio::io::duplex(DEFAULT_PIPE_BYTES);
    let chunk = 1usize << (config >> 4);
    let input = bytes.to_vec();
    // The peer writes everything, then closes its side; it reads whatever the server sends so
    // the server's writes never wait.
    let peer = tokio::spawn(async move {
        let (mut read, mut write) = tokio::io::split(&mut client);
        let writer = async {
            for piece in input.chunks(chunk) {
                if write.write_all(piece).await.is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let _ = write.shutdown().await;
        };
        let reader = async {
            let mut sink = [0u8; 4096];
            while matches!(read.read(&mut sink).await, Ok(n) if n > 0) {}
        };
        tokio::join!(writer, reader);
    });

    let connection = ConnectionConfig::default();
    let incoming = if config & 1 != 0 {
        match incoming_through_proxy(server, connection, proxy).await {
            Ok(Some(incoming)) => incoming,
            Ok(None) | Err(_) => {
                let _ = peer.await;
                return;
            }
        }
    } else {
        let peer_addr = PeerAddresses {
            client: SocketAddr::from(([192, 0, 2, 7], 50000)),
            transport: SocketAddr::from(([192, 0, 2, 7], 50000)),
        };
        incoming_over(server, connection, peer_addr).expect("a valid configuration")
    };

    let limiter = MessageLimiter::new(&LIMITS).into_hook();
    let policy = config >> 2 & 3;
    let pre_decode = chain([
        limiter,
        Box::new(move |id: u16, _| match policy {
            1 if id & 1 == 1 => PreDecodeDecision::Drop,
            2 if id & 4 == 4 => PreDecodeDecision::ProtocolError,
            3 => PreDecodeDecision::Drop,
            _ => PreDecodeDecision::Accept,
        }),
    ]);
    let (handle, mut inbound) = if config & 2 != 0 {
        incoming.split_with_extensions(
            Some(pre_decode),
            Box::new(|frame: ExtensionFrame| {
                if frame.id() % 2 == 0 {
                    PreDecodeDecision::Accept
                } else {
                    PreDecodeDecision::ProtocolError
                }
            }),
        )
    } else {
        incoming.split_with(pre_decode)
    };
    while let Some(event) = inbound.recv().await {
        let Event::Message(message) = event else {
            break;
        };
        match message {
            ClientMessage::Hello(hello) => match PROTOCOL_VERSION.negotiate(hello.protocol) {
                Ok(version) => handle.set_protocol_version(version),
                Err(_) => {
                    handle.close(cs_net::DisconnectReason::Version);
                }
            },
            ClientMessage::Login(_) => {
                handle.set_limits_phase(LimitsPhase::AfterLogin);
                handle.clear_login_deadline();
            }
            _ => {}
        }
    }
    drop(handle);
    let _ = peer.await;
}
