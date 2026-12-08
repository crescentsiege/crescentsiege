//! Injectable wall-clock UTC time source (ARCH-112).

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

/// Seconds in one UTC day (for `name_hold_days` and `purge_days`).
pub const SECS_PER_DAY: i64 = 86_400;

/// Wall-clock UTC timestamp provider in whole seconds since the Unix epoch.
pub trait Clock: Send + Sync + fmt::Debug {
    /// Returns the current UTC Unix timestamp in seconds.
    fn now_unix_secs(&self) -> i64;
}

/// Real wall-clock UTC time backed by [`SystemTime::now`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix_secs(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(dur) => i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
            Err(err) => {
                let secs = i64::try_from(err.duration().as_secs()).unwrap_or(i64::MAX);
                secs.saturating_neg()
            }
        }
    }
}

/// Deterministic, manually controlled clock for tests.
#[derive(Debug, Clone)]
pub struct ManualClock {
    now: Arc<AtomicI64>,
}

impl ManualClock {
    /// Creates a clock starting at `unix_secs`.
    #[must_use]
    pub fn new(unix_secs: i64) -> Self {
        Self {
            now: Arc::new(AtomicI64::new(unix_secs)),
        }
    }

    /// Reads the current timestamp.
    #[must_use]
    pub fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    /// Sets the clock to an exact UTC Unix timestamp.
    pub fn set(&self, unix_secs: i64) {
        self.now.store(unix_secs, Ordering::SeqCst);
    }

    /// Advances the clock by `secs` seconds.
    pub fn advance_secs(&self, secs: i64) {
        self.now.fetch_add(secs, Ordering::SeqCst);
    }

    /// Advances the clock by `days` 24-hour days.
    pub fn advance_days(&self, days: i64) {
        self.advance_secs(days.saturating_mul(SECS_PER_DAY));
    }
}

impl Clock for ManualClock {
    fn now_unix_secs(&self) -> i64 {
        self.now()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{PasswordHashConfig, SqliteStorage, Storage, StorageConfig, password};

    /// ARCH-112: persistence stamps its records with wall-clock UTC seconds read from the
    /// storage clock, never from a tick counter.
    #[test]
    fn arch_112_persistence_timestamps_are_utc_seconds_from_the_storage_clock() {
        // The real clock is UTC seconds since the Unix epoch.
        let before = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        let now = SystemClock.now_unix_secs();
        let after = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        assert!((before..=after).contains(&now), "{before} {now} {after}");

        // 2026-01-01T00:00:00Z.
        let clock = ManualClock::new(1_767_225_600);
        let storage =
            SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
        let hash = password::hash(
            "a long password",
            &PasswordHashConfig {
                memory_kib: 64,
                iterations: 1,
                ..PasswordHashConfig::default()
            },
        )
        .unwrap();
        let account = storage.create_account("Stamped", &hash).unwrap();
        assert_eq!(account.created_at, 1_767_225_600);
        assert_eq!(account.last_login_at, None);

        clock.advance_secs(90);
        let login = storage
            .record_last_login(account.id, "203.0.113.4".parse().unwrap())
            .unwrap();
        assert_eq!(login, 1_767_225_690);
        clock.advance_days(2);
        assert_eq!(clock.now(), 1_767_225_690 + 2 * SECS_PER_DAY);
        // A ban's end is a UTC second too, compared with the same clock.
        storage
            .ban_account(account.id, Some(clock.now() + 60), Some("test"))
            .unwrap();
        let stored = storage.get_account_by_id(account.id).unwrap().unwrap();
        assert_eq!(stored.last_login_at, Some(1_767_225_690));
        let ban = stored.ban.unwrap();
        assert!(ban.is_active_at(clock.now()));
        clock.advance_secs(60);
        assert!(!ban.is_active_at(clock.now()));
    }
}
