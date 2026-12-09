//! The sources with a recent successful login, for the reserved hash slots (ACC-003, Q-1685).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::hash_pool::Source;

/// How long a successful login keeps its source returning (ACC-003).
pub(super) const RETURNING_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);
/// Sources remembered at once. Past it, expired sources go first, then the oldest login.
pub(super) const RETURNING_CAPACITY: usize = 65_536;

/// IP groups (PROXY v2 source addresses, IPv6 by prefix) with a successful login within the
/// window, in memory only: a restart forgets them.
pub(super) struct ReturningSources {
    last_login: Mutex<HashMap<IpAddr, Instant>>,
    window: Duration,
    capacity: usize,
}

impl ReturningSources {
    pub(super) fn new(window: Duration, capacity: usize) -> Self {
        Self {
            last_login: Mutex::default(),
            window,
            capacity: capacity.max(1),
        }
    }

    /// Records a successful login from `group` at `now`.
    pub(super) fn record(&self, group: IpAddr, now: Instant) {
        let mut sources = self.last_login.lock().unwrap_or_else(PoisonError::into_inner);
        if !sources.contains_key(&group) && sources.len() >= self.capacity {
            let window = self.window;
            sources.retain(|_, at| now.saturating_duration_since(*at) < window);
            if sources.len() >= self.capacity
                && let Some(oldest) = sources.iter().min_by_key(|(_, at)| **at).map(|(group, _)| *group)
            {
                sources.remove(&oldest);
            }
        }
        sources.insert(group, now);
    }

    /// Forgets every source, as a restart does (`hello_login_variants`: each input starts alike).
    #[cfg(feature = "test-hooks")]
    pub(super) fn forget_for_test(&self) {
        let mut sources = self.last_login.lock().unwrap_or_else(PoisonError::into_inner);
        sources.clear();
        sources.shrink_to_fit();
    }

    /// Whether `group` may take a reserved hash slot at `now`.
    pub(super) fn source(&self, group: IpAddr, now: Instant) -> Source {
        let sources = self.last_login.lock().unwrap_or_else(PoisonError::into_inner);
        match sources.get(&group) {
            Some(at) if now.saturating_duration_since(*at) < self.window => Source::Returning,
            _ => Source::New,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::net::Ipv4Addr;

    fn source(last: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(198, 51, 100, last))
    }

    /// ACC-003 (Q-1685): a successful login makes its source returning for 24 h, and no longer.
    #[test]
    fn acc_003_a_successful_login_keeps_its_source_returning_for_24_hours() {
        let sources = ReturningSources::new(RETURNING_WINDOW, RETURNING_CAPACITY);
        let start = Instant::now();
        assert_eq!(sources.source(source(1), start), Source::New);
        sources.record(source(1), start);
        assert_eq!(sources.source(source(1), start), Source::Returning);
        assert_eq!(sources.source(source(2), start), Source::New);
        let almost = start + RETURNING_WINDOW - Duration::from_secs(1);
        assert_eq!(sources.source(source(1), almost), Source::Returning);
        assert_eq!(sources.source(source(1), start + RETURNING_WINDOW), Source::New);
        // Another login renews the window.
        sources.record(source(1), almost);
        assert_eq!(
            sources.source(source(1), start + RETURNING_WINDOW),
            Source::Returning
        );
    }

    /// ACC-003: the set is bounded. When full, expired sources go first, then the oldest login.
    #[test]
    fn acc_003_returning_sources_are_bounded_and_drop_the_oldest() {
        let sources = ReturningSources::new(Duration::from_secs(60), 3);
        let start = Instant::now();
        for last in 1..=3 {
            sources.record(source(last), start + Duration::from_secs(u64::from(last)));
        }
        // All three are inside the window: the oldest makes room.
        let now = start + Duration::from_secs(20);
        sources.record(source(4), now);
        assert_eq!(sources.source(source(1), now), Source::New);
        for last in 2..=4 {
            assert_eq!(sources.source(source(last), now), Source::Returning, "{last}");
        }
        // Later, the expired ones go and the fresh one stays.
        let later = start + Duration::from_secs(70);
        sources.record(source(5), later);
        sources.record(source(6), later);
        assert_eq!(sources.source(source(4), later), Source::Returning);
        assert_eq!(sources.source(source(5), later), Source::Returning);
        assert_eq!(sources.source(source(6), later), Source::Returning);
        assert_eq!(sources.last_login.lock().unwrap().len(), 3);
    }
}
