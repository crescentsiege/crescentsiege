use std::future::Future;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use cs_bot::{
    Bot, BotError,
    proto::{EntityId, ServerMessage},
};
use cs_server::server::Server;
use tokio::time::{sleep, timeout};
use tracing_subscriber::{Layer, filter::filter_fn, layer::SubscriberExt};

use super::WAIT;

pub const BARRIER_COMMAND: &str = "network-test-barrier";

pub fn is_server_clock(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::ServerClock(_))
}

/// Wall-clock packets can arrive between any two messages in a seeded session.
pub async fn recv_without_server_clock(bot: &mut Bot) -> Result<ServerMessage, BotError> {
    loop {
        let message = bot.recv().await?;
        if !is_server_clock(&message) {
            return Ok(message);
        }
    }
}

/// Read the next packet in an ordered world test that also ignores social notices.
pub async fn recv_without_social_notices_or_clock(bot: &mut Bot) -> Result<ServerMessage, BotError> {
    loop {
        let message = bot.recv_without_social_notices().await?;
        if !is_server_clock(&message) {
            return Ok(message);
        }
    }
}

/// Drive Tokio deadlines explicitly while waiting for real sockets and storage.
pub async fn with_paused_time(test: impl Future<Output = ()>) {
    // A blocking task prevents Tokio from auto-advancing while I/O is pending.
    // The watchdog also bounds waits whose Tokio timeout cannot advance.
    let (done, wait_for_done) = std::sync::mpsc::channel();
    let mut watchdog = tokio::task::spawn_blocking(move || wait_for_done.recv_timeout(WAIT));
    tokio::time::pause();
    tokio::select! {
        () = test => {}
        result = &mut watchdog => unreachable!("paused network test watchdog expired: {result:?}"),
    }
    tokio::time::resume();
    done.send(()).unwrap();
    watchdog.await.unwrap().unwrap();
}

/// Wait for a matching server packet and retain recent traffic for timeout diagnostics.
pub async fn receive_matching(
    bot: &mut Bot,
    expected: &str,
    mut matches: impl FnMut(&ServerMessage) -> bool,
) -> ServerMessage {
    let mut observed = std::collections::VecDeque::with_capacity(16);
    timeout(WAIT, async {
        loop {
            let message = bot.recv_without_social_notices().await.unwrap();
            if matches(&message) {
                return message;
            }
            if observed.len() == 16 {
                observed.pop_front();
            }
            observed.push_back(message);
        }
    })
    .await
    .unwrap_or_else(|_| unreachable!("expected {expected}, received {observed:?}"))
}

/// The `seq` and code of an items-class reply (MSG-022): `ItemResult`, or `ServiceResult`.
#[cfg(feature = "test-hooks")]
pub fn item_class_reply(message: &ServerMessage) -> Option<(u16, cs_bot::proto::ItemCode)> {
    match message {
        ServerMessage::ItemResult(reply) => Some((reply.seq, reply.code)),
        ServerMessage::ServiceResult(reply) => Some((reply.seq, reply.code)),
        _ => None,
    }
}

/// Read a burst's replies (MSG-022, T-MSG-13). The replies must arrive exactly in `expected` order,
/// each once. Returns, for each reply, the packets received since the previous reply.
#[cfg(feature = "test-hooks")]
pub async fn burst_replies(
    bot: &mut Bot,
    expected: &[(u16, cs_bot::proto::ItemCode)],
) -> Vec<Vec<ServerMessage>> {
    let mut received = Vec::with_capacity(expected.len());
    let mut before = Vec::new();
    timeout(WAIT, async {
        while received.len() < expected.len() {
            let message = recv_without_social_notices_or_clock(bot).await.unwrap();
            if let Some(reply) = item_class_reply(&message) {
                let index = received.len();
                assert_eq!(
                    Some(&reply),
                    expected.get(index),
                    "reply {index} out of order; earlier packets: {before:?}"
                );
                received.push(std::mem::take(&mut before));
            } else {
                before.push(message);
            }
        }
    })
    .await
    .unwrap_or_else(|_| unreachable!("burst replies {received:?} of {expected:?}"));
    received
}

/// Serial reservations and item audit writes use the same storage ordering key as this read.
pub async fn item_storage_barrier(server: &Server) {
    timeout(WAIT, server.storage().list_accounts().unwrap())
        .await
        .expect("item storage queue did not reach the barrier")
        .unwrap();
}

/// Keep tracing on its multi-dispatch registration path. With a single registered dispatch, another
/// test can register a callsite under its no-op thread default and cache "never", so a subscriber
/// scoped to one test (`with_subscriber`, `set_default`) would miss the event. Call this before
/// building such a subscriber.
pub fn keep_multi_dispatch() {
    static NOOP: OnceLock<tracing::Dispatch> = OnceLock::new();
    NOOP.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new()));
}

#[derive(Clone, Default)]
pub struct Audit(pub Arc<Mutex<Vec<u8>>>);

impl Write for Audit {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Audit {
    pub fn subscriber(&self, target: &'static str) -> impl tracing::Subscriber + use<> {
        keep_multi_dispatch();
        let writer = self.clone();
        tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .with_filter(filter_fn(move |metadata| metadata.target() == target)),
        )
    }

    pub async fn wait_for(&self, text: &str) {
        let result = timeout(WAIT, async {
            while !self.contains(text) {
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        assert!(result.is_ok(), "missing log entry: {text}");
    }

    pub fn contains(&self, text: &str) -> bool {
        std::str::from_utf8(&self.0.lock().unwrap())
            .unwrap()
            .contains(text)
    }
}

/// A no-op round trip through an in-world session.
pub async fn session_barrier(bot: &mut Bot, unwanted: impl Fn(&ServerMessage) -> bool) {
    bot.gm_command(BARRIER_COMMAND).unwrap();
    timeout(WAIT, async {
        loop {
            let message = bot.recv_without_social_notices().await.unwrap();
            if let ServerMessage::GmResult(result) = &message {
                assert!(!result.ok, "{result:?}");
                break;
            }
            assert!(
                !unwanted(&message),
                "unexpected message before session barrier: {message:?}"
            );
        }
    })
    .await
    .expect("session barrier did not receive a GM reply");
}

/// A read-only zone mailbox command. Inspect all packets queued before its reply.
pub async fn zone_barrier(bot: &mut Bot, entity: EntityId, unwanted: impl Fn(&ServerMessage) -> bool) {
    bot.target_hp(entity).unwrap();
    timeout(WAIT, async {
        loop {
            let message = bot.recv_without_social_notices().await.unwrap();
            if matches!(&message, ServerMessage::TargetHp(reply) if reply.id == entity) {
                break;
            }
            assert!(
                !unwanted(&message),
                "unexpected message before zone barrier: {message:?}"
            );
        }
    })
    .await
    .expect("zone barrier did not receive a TargetHp reply");
}
