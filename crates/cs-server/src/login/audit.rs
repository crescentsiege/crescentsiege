//! Failed-login audit (ACC-008).
//!
//! Every failed login is logged with its account name, IP address and time, but a flood must
//! not turn into one log line per attempt (ACC-003, ACC-004). Failures are gathered per IP group
//! and written once a minute (and at shutdown): one line per (address, account) with the count
//! and the first and last times. A group keeps at most [`ENTRIES_PER_GROUP`] such lines; further
//! names in the same minute are only counted, in one overflow line for the group.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};

use cs_proto::LoginFail;
use tracing::info;

/// Distinct (address, account) pairs kept per IP group between flushes.
pub(super) const ENTRIES_PER_GROUP: usize = 64;

#[derive(Default)]
pub(super) struct LoginAudit {
    failures: Mutex<HashMap<IpAddr, Group>>,
}

#[derive(Default)]
struct Group {
    entries: BTreeMap<(IpAddr, String), Failures>,
    /// Failures whose (address, account) pair did not fit in `entries`.
    overflow: u64,
    overflow_first_time: i64,
    overflow_last_time: i64,
}

struct Failures {
    count: u64,
    first_time: i64,
    first_failure: LoginFail,
    last_time: i64,
}

impl LoginAudit {
    pub(super) fn failure(&self, group: IpAddr, ip: IpAddr, name: &str, failure: &LoginFail, time: i64) {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        let group = failures.entry(group).or_default();
        let key = (ip, name.to_owned());
        if let Some(entry) = group.entries.get_mut(&key) {
            entry.count = entry.count.saturating_add(1);
            entry.last_time = time;
        } else if group.entries.len() < ENTRIES_PER_GROUP {
            group.entries.insert(
                key,
                Failures {
                    count: 1,
                    first_time: time,
                    first_failure: failure.clone(),
                    last_time: time,
                },
            );
        } else {
            if group.overflow == 0 {
                group.overflow_first_time = time;
            }
            group.overflow = group.overflow.saturating_add(1);
            group.overflow_last_time = time;
        }
    }

    fn drain(&self) -> HashMap<IpAddr, Group> {
        std::mem::take(&mut *self.failures.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn flush(&self) {
        for (group, failures) in self.drain() {
            for ((ip, account), entry) in failures.entries {
                info!(
                    event = "login_failure",
                    ip_group = %group,
                    %ip,
                    account = ?account,
                    first_reason = ?entry.first_failure.reason,
                    first_until = ?entry.first_failure.until,
                    time = entry.first_time,
                    last_time = entry.last_time,
                    count = entry.count,
                    "account login failures"
                );
            }
            if failures.overflow > 0 {
                info!(
                    event = "login_failure",
                    ip_group = %group,
                    time = failures.overflow_first_time,
                    last_time = failures.overflow_last_time,
                    count = failures.overflow,
                    "further login failures from this address group, beyond {ENTRIES_PER_GROUP} account and address pairs"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::login::login_failure;
    use cs_proto::LoginFailReason;

    #[test]
    fn failed_login_summary_counts_every_failure_per_ip_group() {
        let audit = LoginAudit::default();
        let group = "2001:db8::".parse().unwrap();
        let other = "127.0.0.1".parse().unwrap();
        let fail = login_failure(LoginFailReason::BadCredentials);
        let first_ip = "2001:db8::1".parse().unwrap();
        let second_ip = "2001:db8::2".parse().unwrap();
        audit.failure(group, first_ip, "First", &fail, 1);
        audit.failure(group, second_ip, "Second", &fail, 2);
        audit.failure(group, first_ip, "First", &fail, 4);
        audit.failure(other, other, "First", &fail, 3);
        let entries = audit.drain();
        let summary = entries.get(&group).unwrap();
        assert_eq!(summary.entries.len(), 2);
        let first = summary.entries.get(&(first_ip, "First".to_owned())).unwrap();
        assert_eq!((first.count, first.first_time, first.last_time), (2, 1, 4));
        let second = summary.entries.get(&(second_ip, "Second".to_owned())).unwrap();
        assert_eq!((second.count, second.first_time, second.last_time), (1, 2, 2));
        assert_eq!(summary.overflow, 0);
        assert_eq!(entries.get(&other).unwrap().entries.len(), 1);
        assert!(audit.drain().is_empty());
    }

    /// ACC-008: every account a group fails on is kept, up to the per-group bound; the rest
    /// are counted so a flood stays one bounded set of lines.
    #[test]
    fn acc_008_failed_logins_keep_each_account_and_address_up_to_the_bound() {
        let audit = LoginAudit::default();
        let ip: IpAddr = "192.0.2.9".parse().unwrap();
        let fail = login_failure(LoginFailReason::BadCredentials);
        let extra = 10_i64;
        let total = i64::try_from(ENTRIES_PER_GROUP).unwrap() + extra;
        for n in 0..total {
            audit.failure(ip, ip, &format!("Name{n}"), &fail, 100 + n);
        }
        let entries = audit.drain();
        let group = entries.get(&ip).unwrap();
        assert_eq!(group.entries.len(), ENTRIES_PER_GROUP);
        for n in 0..i64::try_from(ENTRIES_PER_GROUP).unwrap() {
            let entry = group.entries.get(&(ip, format!("Name{n}"))).unwrap();
            assert_eq!((entry.count, entry.first_time), (1, 100 + n));
        }
        assert_eq!(group.overflow, u64::try_from(extra).unwrap());
        assert_eq!(group.overflow_first_time, 100 + total - extra);
        assert_eq!(group.overflow_last_time, 100 + total - 1);
    }
}
