//! The countdown of a graceful shutdown (SRV-003).
//!
//! Every client in the world (states `entering`, `in_world` and `zone_loading`, where
//! `Notice` is valid) receives `Notice { kind: "system", text: "server.shutdown_countdown",
//! args: [seconds left] }` when the countdown starts and again at 60, 30, 10 and 5 seconds left
//! and every second after (longer countdowns also at 1 h, 30, 15, 10, 5 and 2 min). Clients
//! still at login, server select or character select get no notice, only the final
//! `Disconnect { shutdown }`. Neither the spec nor the profiles name a string for this notice,
//! so the engine defines `server.shutdown_countdown`, whose one argument is the number of
//! seconds left; a profile provides its text.
//!
//! The countdown ends early when a second signal arrives or when no client is left to warn.

use std::future::Future;
use std::time::Duration;

use cs_proto::{Notice, ServerMessage};
use tokio::time::{Instant, sleep_until};
use tracing::info;

use super::Connections;

/// String ID of the shutdown notice; its one argument is the number of seconds left.
pub const SHUTDOWN_NOTICE: &str = "server.shutdown_countdown";

/// Seconds left at which the notice repeats.
const STEPS: [u64; 15] = [3_600, 1_800, 900, 600, 300, 120, 60, 30, 10, 5, 4, 3, 2, 1, 0];

/// How a countdown ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CountdownEnd {
    /// The full countdown ran.
    Elapsed,
    /// A second signal asked to skip the rest.
    Skipped,
    /// No client was left to warn.
    Empty,
}

/// Notice kind of the shutdown notice.
pub const SHUTDOWN_NOTICE_KIND: &str = "system";

/// The notice for `seconds` left.
pub(crate) fn notice(seconds: u64) -> ServerMessage {
    ServerMessage::Notice(Notice {
        kind: SHUTDOWN_NOTICE_KIND.to_owned(),
        text: Some(SHUTDOWN_NOTICE.to_owned()),
        args: vec![seconds.to_string()],
        literal: None,
        from: None,
    })
}

/// The seconds-left marks after the first notice, for a countdown announced as `first`.
fn marks(first: u64) -> impl Iterator<Item = u64> {
    STEPS.into_iter().filter(move |&left| left < first)
}

fn announce(connections: &Connections, seconds: u64) {
    let sent = connections.broadcast_notice(&notice(seconds));
    info!(
        event = "shutdown_notice",
        seconds,
        clients = sent,
        "announced shutdown"
    );
}

/// Announces the shutdown, then waits out `total`, repeating the notice at each step.
pub(crate) async fn countdown(
    connections: &Connections,
    total: Duration,
    skip: impl Future<Output = ()>,
) -> CountdownEnd {
    let deadline = Instant::now() + total;
    let first = total.as_secs() + u64::from(total.subsec_nanos() > 0);
    announce(connections, first);
    if first == 0 {
        return CountdownEnd::Elapsed;
    }
    tokio::pin!(skip);
    for left in marks(first) {
        let at = deadline
            .checked_sub(Duration::from_secs(left))
            .unwrap_or(deadline);
        tokio::select! {
            biased;
            () = &mut skip => return CountdownEnd::Skipped,
            () = connections.wait_empty() => return CountdownEnd::Empty,
            () = sleep_until(at) => {}
        }
        if left > 0 {
            announce(connections, left);
        }
    }
    CountdownEnd::Elapsed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_steps_follow_the_countdown() {
        assert_eq!(marks(60).collect::<Vec<_>>(), [30, 10, 5, 4, 3, 2, 1, 0]);
        assert_eq!(marks(90).collect::<Vec<_>>(), [60, 30, 10, 5, 4, 3, 2, 1, 0]);
        assert_eq!(marks(3).collect::<Vec<_>>(), [2, 1, 0]);
        assert_eq!(marks(1).collect::<Vec<_>>(), [0]);
        let message = notice(5);
        assert!(
            matches!(&message, ServerMessage::Notice(notice)
                if notice.kind == "system"
                    && notice.text.as_deref() == Some(SHUTDOWN_NOTICE)
                    && notice.args == ["5"]
                    && notice.literal.is_none()
                    && notice.from.is_none()),
            "{message:?}"
        );
        // The notice is valid on the wire.
        assert!(message.encode(0).is_ok());
    }

    #[tokio::test]
    async fn countdown_ends_early_without_clients_or_on_a_second_signal() {
        let connections = Connections::default();
        let start = Instant::now();
        assert_eq!(
            countdown(&connections, Duration::from_secs(60), std::future::pending()).await,
            CountdownEnd::Empty
        );
        assert_eq!(
            countdown(&connections, Duration::ZERO, std::future::pending()).await,
            CountdownEnd::Elapsed
        );
        assert_eq!(
            countdown(&connections, Duration::from_secs(60), std::future::ready(())).await,
            CountdownEnd::Skipped
        );
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
