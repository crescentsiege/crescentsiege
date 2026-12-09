//! The countdown of a graceful shutdown (SRV-003).
//!
//! Every client in the world (states `entering`, `in_world` and `zone_loading`, where
//! `Notice` is valid) receives `Notice { kind: "system", text: "server.shutdown_countdown",
//! args: [seconds left] }` when the countdown starts and again at each of 60, 30, 10 and 5
//! seconds left that falls inside the countdown (Q-1676). A start that is itself one of those
//! marks is announced once. A countdown of 0 is immediate and announces nothing. Clients
//! still at login, server select or character select get no notice, only the final
//! `Disconnect { shutdown }`. The string's one placeholder is `{seconds}`; `Args` are
//! positional, so it travels as the notice's only argument (OPS-030A has every package set
//! define the string).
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

/// Seconds left at which the notice repeats (SRV-003).
const MARKS: [u64; 4] = [60, 30, 10, 5];

/// Longest countdown an operator may ask for, as `[server] shutdown_countdown` allows.
pub const MAX_COUNTDOWN: Duration = Duration::from_secs(3_600);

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

/// The countdown's length in whole seconds, rounded up: what its first notice says.
fn whole_seconds(total: Duration) -> u64 {
    total.as_secs() + u64::from(total.subsec_nanos() > 0)
}

/// The seconds-left marks after the first notice, for a countdown announced as `first`.
fn marks(first: u64) -> impl Iterator<Item = u64> {
    MARKS.into_iter().filter(move |&left| left < first)
}

/// The seconds-left values a countdown of `total` announces, in order, when it runs to its
/// end: its start, then each mark inside it. None for an immediate shutdown.
#[must_use]
pub fn announcements(total: Duration) -> Vec<u64> {
    let first = whole_seconds(total);
    if first == 0 {
        return Vec::new();
    }
    std::iter::once(first).chain(marks(first)).collect()
}

/// Parses `cs-server shutdown --countdown <duration>` (SRV-002): whole seconds, bare or with
/// `s`, or a number of minutes (`m`) or hours (`h`), at most [`MAX_COUNTDOWN`].
pub fn parse_countdown(text: &str) -> Result<Duration, String> {
    let invalid = || {
        format!(
            "invalid countdown {text:?}: expected seconds such as 30 or 30s, or minutes such as 2m, at most 1h"
        )
    };
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (count, unit) = text.split_at_checked(digits).ok_or_else(invalid)?;
    let count: u64 = count.parse().map_err(|_| invalid())?;
    let unit = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3_600,
        _ => return Err(invalid()),
    };
    let seconds = count.checked_mul(unit).ok_or_else(invalid)?;
    let countdown = Duration::from_secs(seconds);
    if countdown > MAX_COUNTDOWN {
        return Err(invalid());
    }
    Ok(countdown)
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
    let mut plan = announcements(total).into_iter();
    let Some(first) = plan.next() else {
        return CountdownEnd::Elapsed;
    };
    announce(connections, first);
    tokio::pin!(skip);
    // Each mark inside the countdown is announced when it is reached; the last wait is for
    // the end itself (0 s left), which is not announced.
    for left in plan.map(Some).chain([None]) {
        let at = left.map_or(deadline, |left| {
            deadline
                .checked_sub(Duration::from_secs(left))
                .unwrap_or(deadline)
        });
        tokio::select! {
            biased;
            () = &mut skip => return CountdownEnd::Skipped,
            () = connections.wait_empty() => return CountdownEnd::Empty,
            () = sleep_until(at) => {}
        }
        if let Some(left) = left {
            announce(connections, left);
        }
    }
    CountdownEnd::Elapsed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SRV-003, Q-1676: the notice goes out at the start and at each of 60, 30, 10 and 5 s
    /// left that fits in the countdown, once each; a start on a mark is one notice, and an
    /// immediate shutdown sends none.
    #[test]
    fn srv_003_the_countdown_announces_its_start_and_the_marks_that_fit() {
        let secs = Duration::from_secs;
        assert_eq!(announcements(secs(60)), [60, 30, 10, 5]);
        assert_eq!(announcements(secs(30)), [30, 10, 5]);
        assert_eq!(announcements(secs(7)), [7, 5]);
        assert_eq!(announcements(secs(0)), [] as [u64; 0]);
        assert_eq!(announcements(secs(90)), [90, 60, 30, 10, 5]);
        assert_eq!(announcements(secs(5)), [5]);
        assert_eq!(announcements(secs(3)), [3]);
        // A part of a second counts as a whole one.
        assert_eq!(announcements(Duration::from_millis(5_500)), [6, 5]);
        assert_eq!(announcements(Duration::from_millis(1)), [1]);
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

    /// SRV-002: `cs-server shutdown --countdown` takes whole seconds, minutes or hours up to the
    /// longest configurable countdown, and refuses anything else.
    #[test]
    fn srv_002_shutdown_countdown_argument_parses_seconds_minutes_and_hours() {
        let secs = Duration::from_secs;
        for (text, countdown) in [
            ("0", secs(0)),
            ("30", secs(30)),
            ("30s", secs(30)),
            ("2m", secs(120)),
            ("1h", secs(3_600)),
            ("60m", secs(3_600)),
        ] {
            assert_eq!(parse_countdown(text), Ok(countdown), "{text}");
        }
        for text in [
            "",
            "s",
            "-5",
            "1.5s",
            "500ms",
            "3601",
            "61m",
            "2h",
            "1d",
            "30 s",
            "99999999999999999999",
        ] {
            assert!(parse_countdown(text).is_err(), "{text}");
        }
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
