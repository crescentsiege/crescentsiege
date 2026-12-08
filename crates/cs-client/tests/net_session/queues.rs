//! ENG-090, ENG-091: against a real transport, a full receive queue pauses reading without losing or reordering
//! anything, and the client's own pings measure the round trip.

use std::time::Duration;

use cs_bot::proto;
use cs_client::{
    front::{
        messages::{ServerMessage, SessionRole},
        session::{SessionEvent, SessionPort},
    },
    net::{NetConfig, NetSessionPort, realm_tls},
};
use cs_formats::strings::StringId;
use cs_net::{Listener, ListenerConfig, SendOutcome, ServerTls, TrySendError};
use tokio::time::{Instant, sleep, timeout};

const WAIT: Duration = Duration::from_secs(5);
const LOGIN: SessionRole = SessionRole::Login;
const COUNT: usize = 300;

fn numbered(n: usize) -> proto::ServerMessage {
    proto::ServerMessage::SystemMessage(proto::SystemMessage {
        text: format!("queue.{n}"),
        args: Vec::new(),
        style: proto::SystemMessageStyle::Chat,
    })
}

#[tokio::test]
async fn eng_090_091_full_receive_queue_pauses_reading_and_pings_measure_the_round_trip() {
    let listener = Listener::bind(ListenerConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        ServerTls::dev_plaintext(),
    ))
    .await
    .unwrap();
    let address = listener.local_addr().unwrap();
    let host = address.ip().to_string();
    let config = NetConfig {
        recv_queue_max: 4,
        rtt_interval: Duration::from_millis(100),
        ..NetConfig::default()
    };
    let mut port = NetSessionPort::with_config(realm_tls(&[], true, &host).unwrap(), config).unwrap();
    port.connect(LOGIN, &host, address.port()).unwrap();
    let (server, _requests) = timeout(WAIT, listener.accept()).await.unwrap().unwrap().split();

    // The server sends more than the queue holds while the frame thread takes nothing.
    timeout(WAIT, async {
        for n in 0..COUNT {
            let mut message = numbered(n);
            loop {
                match server.try_send(message) {
                    Ok(SendOutcome::Queued) => break,
                    Err(TrySendError::Full(returned)) => {
                        message = *returned;
                        sleep(Duration::from_millis(1)).await;
                    }
                    other => panic!("server send {n}: {other:?}"),
                }
            }
        }
    })
    .await
    .expect("the server's messages fit in the socket buffers");

    // The receive queue fills to its bound, the Connected event included, and goes no further.
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut deepest = 0;
    while Instant::now() < deadline {
        let stats = port.stats(LOGIN).unwrap();
        assert!(stats.recv_depth <= 4, "{stats:?}");
        assert!(stats.recv_bytes > 0, "{stats:?}");
        deepest = deepest.max(stats.recv_depth);
        sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(deepest, 4);
    let stats = port.stats(LOGIN).unwrap();
    assert!(
        stats.oldest_age.unwrap() >= Duration::from_millis(500),
        "{stats:?}"
    );

    // Draining it resumes reading: every message arrives, in order.
    let mut texts = Vec::new();
    timeout(WAIT, async {
        assert_eq!(next(&mut port).await, SessionEvent::Connected(LOGIN));
        while texts.len() < COUNT {
            match next(&mut port).await {
                SessionEvent::Message {
                    role: LOGIN,
                    message: ServerMessage::SystemMessage { text, .. },
                } => texts.push(text),
                event => panic!("unexpected {event:?}"),
            }
        }
    })
    .await
    .unwrap();
    let expected: Vec<_> = (0..COUNT).map(|n| StringId(format!("queue.{n}"))).collect();
    assert_eq!(texts, expected);

    // The server's transport answers the client's pings; their Pongs give the round-trip time.
    timeout(WAIT, async {
        while port.stats(LOGIN).unwrap().rtt_last.is_none() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a round trip was measured");
    let stats = port.stats(LOGIN).unwrap();
    assert!(stats.rtt_last.unwrap() < WAIT, "{stats:?}");
    assert!(stats.rtt_mean.is_some(), "{stats:?}");
    drop(server);
}

async fn next(port: &mut NetSessionPort) -> SessionEvent {
    loop {
        if let Some(event) = port.poll() {
            return event;
        }
        sleep(Duration::from_millis(1)).await;
    }
}
