//! Connection and message limits from spec 45 (LIM-001 to LIM-004, LIM-011, LIM-020).
//!
//! [`Limits`] is the shared, server-wide part. It implements the listener's admission
//! check ([`Limits::admission_check`]): a block list, per-address concurrency and
//! new-connection limits, the server-wide connection limit, automatic blocks, and
//! rate-limited violation logs. Every admitted connection holds an
//! [`AdmissionGuard`] whose drop releases its counts.
//!
//! [`MessageLimiter`] is the per-connection part: one token bucket per message
//! class, used as a stage of the connection's pre-decode hook
//! ([`MessageLimiter::into_hook`], composable with [`chain`]).
//!
//! All timing reads an injectable [`Clock`], so tests can advance time without sleeping.

mod admission;
mod blocklist;
mod clock;
mod config;
mod messages;

pub use admission::{
    AdmissionGuard, BlocklistReload, Limits, LimitsStats, MaintenanceTask, NoRuntime, Refusal, Violation,
};
pub use blocklist::{Blocklist, BlocklistIssue, ParsedBlocklist};
pub use clock::{Clock, ManualClock, SystemClock};
pub use config::{ClassRate, InvalidLimitsConfig, LimitsConfig, MAX_RATE, SYMBOL_UPLOAD_ID};
pub use messages::{CLASSES, FLOOD_WINDOW, MessageLimiter, RateCounters, chain};

use std::time::{Duration, Instant};

/// Nanoseconds since `epoch`, saturating. Internal timestamps use this so that
/// arithmetic on untrusted or extreme configuration never panics.
fn ticks(now: Instant, epoch: Instant) -> u64 {
    nanos(now.saturating_duration_since(epoch))
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}
