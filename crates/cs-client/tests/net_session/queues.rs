//! ENG-090, ENG-091: against a real transport, a full receive queue pauses reading without losing or reordering
//! anything, and the client's own pings measure the round trip. T-ENG-14: a flood of messages under a front
//! runtime's frames.

use std::time::Duration;

use cs_bot::proto;
use cs_client::{
    front::{
        messages::{ClientMessage, ServerMessage, SessionRole},
        session::{Destination, OutboxMessage, SessionError, SessionEvent, SessionPort},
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

    // The receive queue fills to its bound, the Connected event included, and goes no further. Waiting on the
    // condition rather than a fixed window keeps a slow reader thread on a loaded machine from failing the test.
    timeout(WAIT, async {
        loop {
            let stats = port.stats(LOGIN).unwrap();
            assert!(stats.recv_depth <= 4, "{stats:?}");
            if stats.recv_depth == 4 {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the receive queue fills to its bound");
    // Once full, it stays at the bound for as long as the frame thread takes nothing.
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        let stats = port.stats(LOGIN).unwrap();
        assert_eq!(stats.recv_depth, 4, "{stats:?}");
        assert!(stats.recv_bytes > 0, "{stats:?}");
        sleep(Duration::from_millis(10)).await;
    }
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

/// What the frame thread's F4 took from a [`Recording`] port: the numbered messages in order, the most it took in one
/// frame, and the most bytes the receive queue held whenever it looked.
#[derive(Default)]
struct Record {
    numbers: Vec<usize>,
    frame: usize,
    most_in_a_frame: usize,
    most_bytes: usize,
}

/// The real session port under a front runtime, recording what F4 takes and the receive queue's bytes before each
/// take. The front's own connect is left out: the test connects the port to its server.
struct Recording {
    port: NetSessionPort,
    record: std::rc::Rc<std::cell::RefCell<Record>>,
}

impl SessionPort for Recording {
    fn connect(&mut self, _: SessionRole, _: &str, _: u16) -> Result<(), SessionError> {
        Ok(())
    }

    fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError> {
        self.port.send(role, message)
    }

    fn send_batch(&mut self, batch: Vec<OutboxMessage>) -> Vec<(Destination, Result<(), SessionError>)> {
        self.port.send_batch(batch)
    }

    fn close(&mut self, role: SessionRole) {
        self.port.close(role);
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        let stats = self.port.stats(LOGIN);
        let event = self.port.poll()?;
        let mut record = self.record.borrow_mut();
        if let Some(stats) = stats {
            record.most_bytes = record.most_bytes.max(stats.recv_bytes);
        }
        record.frame += 1;
        if let SessionEvent::Message {
            message: ServerMessage::SystemMessage { text, .. },
            ..
        } = &event
        {
            record
                .numbers
                .push(text.0.strip_prefix("queue.").unwrap().parse().unwrap());
        }
        Some(event)
    }

    fn stats(&self, role: SessionRole) -> Option<cs_client::net::NetStats> {
        self.port.stats(role)
    }
}

/// T-ENG-14 (ENG-091, ENG-092): a server sends 100,000 numbered messages at once to a client whose frames run F4
/// with `engine.dispatch_max` (2,000). The receive queue never holds more than its byte bound, here 64 KiB of
/// frames, which binds before its 4,096 messages and which it reaches; every message arrives once, in order; the
/// frames dispatch up to `engine.dispatch_max` and never more. The message bound is
/// `eng_090_091_full_receive_queue_pauses_reading_and_pings_measure_the_round_trip`'s; F4's time limit, which the
/// virtual clock of tests leaves out, is `eng_092_140_dispatch_time_follows_the_loading_context`'s.
#[test]
fn t_eng_14_100000_messages_at_once_stay_within_the_queue_bounds_in_order_and_the_dispatch_limit() {
    use cs_client::front::{FrameLimits, FrontOptions, FrontRuntime, roles::FrontContent};
    use cs_engine::{clock::FrameClock, frame::FrameLoop};
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };

    const MESSAGES: usize = 100_000;
    const QUEUE_BYTES: usize = 64 * 1024;
    let (address, stop) = flood_server(MESSAGES);
    let host = address.ip().to_string();
    let config = NetConfig {
        recv_queue_bytes: QUEUE_BYTES,
        ..NetConfig::default()
    };
    let mut port = NetSessionPort::with_config(realm_tls(&[], true, &host).unwrap(), config).unwrap();
    port.connect(LOGIN, &host, address.port()).unwrap();
    // The server's messages wait in the socket and the receive queue before the first frame.
    std::thread::sleep(Duration::from_millis(500));
    let record = std::rc::Rc::default();
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = Profile::defaults(&schema, &tables);
    let limits = FrameLimits::DEFAULT;
    let mut front = FrontRuntime::new(
        FrontOptions {
            limits,
            ..FrontOptions::default()
        },
        defaults.clone(),
        Ok(FrontContent::empty(defaults).unwrap()),
        Box::new(Recording {
            port,
            record: std::rc::Rc::clone(&record),
        }),
    )
    .unwrap();
    let mut frames = FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some("0.016666667".parse().unwrap())),
        true,
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut count = 0;
    while record.borrow().numbers.len() < MESSAGES {
        assert!(
            std::time::Instant::now() < deadline,
            "{} of {MESSAGES} messages after {count} frames",
            record.borrow().numbers.len()
        );
        record.borrow_mut().frame = 0;
        frames.run(&mut front);
        let mut record = record.borrow_mut();
        record.most_in_a_frame = record.most_in_a_frame.max(record.frame);
        count += 1;
    }
    stop.send(()).unwrap();
    let record = record.borrow();
    assert!(
        record.most_bytes <= QUEUE_BYTES,
        "{} bytes queued",
        record.most_bytes
    );
    assert!(
        record.most_bytes > QUEUE_BYTES - 64,
        "the byte bound is reached: {} bytes",
        record.most_bytes
    );
    assert!(
        record.numbers.iter().copied().eq(0..MESSAGES),
        "lost or reordered"
    );
    assert_eq!(
        record.most_in_a_frame, limits.dispatch_max as usize,
        "the most dispatched in one frame"
    );
}

/// A server on its own thread that sends `count` numbered messages as fast as its transport takes them to the
/// first client, then holds the connection until told to stop.
fn flood_server(count: usize) -> (std::net::SocketAddr, std::sync::mpsc::Sender<()>) {
    let (address_tx, address_rx) = std::sync::mpsc::channel();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = Listener::bind(ListenerConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                ServerTls::dev_plaintext(),
            ))
            .await
            .unwrap();
            address_tx.send(listener.local_addr().unwrap()).unwrap();
            let (server, _requests) = listener.accept().await.unwrap().split();
            server.clear_login_deadline();
            for n in 0..count {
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
            while stop_rx.try_recv().is_err() {
                sleep(Duration::from_millis(10)).await;
            }
        });
    });
    (address_rx.recv().unwrap(), stop_tx)
}
