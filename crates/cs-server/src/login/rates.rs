use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use cs_storage::SECS_PER_DAY;
use tokio::time::Instant;

use crate::config::LoginConfig;

#[derive(Clone, Copy)]
struct Rule {
    limit: usize,
    window: Duration,
    lockout: Duration,
}

#[derive(Default)]
struct Failures {
    times: VecDeque<Instant>,
    pending: usize,
    locked_until: Option<Instant>,
}

impl Failures {
    fn prune(&mut self, rule: Rule, now: Instant) -> bool {
        if self.locked_until.is_some_and(|until| until <= now) {
            self.locked_until = None;
        }
        while self.times.front().is_some_and(|&time| now - time >= rule.window) {
            self.times.pop_front();
        }
        self.pending > 0 || !self.times.is_empty() || self.locked_until.is_some()
    }

    fn retry_after(&mut self, rule: Rule, now: Instant) -> Duration {
        self.prune(rule, now);
        if let Some(until) = self.locked_until {
            until - now
        } else if self.times.len() + self.pending >= rule.limit {
            // A concurrent verification is using the remaining failure budget.
            Duration::from_secs(1)
        } else {
            Duration::ZERO
        }
    }

    fn fail(&mut self, rule: Rule, now: Instant) {
        self.prune(rule, now);
        self.times.push_back(now);
        if self.times.len() >= rule.limit {
            self.locked_until = Some(now + rule.lockout);
            self.times.clear();
        }
    }
}

#[derive(Default)]
struct DailyRegistrations {
    charged: u32,
    pending: u32,
}

struct Counts {
    accounts: HashMap<String, Failures>,
    ips: HashMap<IpAddr, Failures>,
    registrations: HashMap<(IpAddr, i64), DailyRegistrations>,
    registration_day: Option<i64>,
    next_prune: Instant,
}

pub(super) struct Rates {
    account: Rule,
    ip: Rule,
    registration_limit: u32,
    ipv6_prefix_len: u16,
    counts: Mutex<Counts>,
}

impl Rates {
    pub(super) fn new(config: &LoginConfig) -> Self {
        Self {
            account: Rule {
                limit: config.account_fail_limit as usize,
                window: config.account_fail_window,
                lockout: config.account_lockout,
            },
            ip: Rule {
                limit: config.ip_fail_limit as usize,
                window: config.ip_fail_window,
                lockout: config.ip_lockout,
            },
            registration_limit: config.registration_per_ip_per_day,
            ipv6_prefix_len: config.ipv6_prefix_len,
            counts: Mutex::new(Counts {
                accounts: HashMap::new(),
                ips: HashMap::new(),
                registrations: HashMap::new(),
                registration_day: None,
                next_prune: Instant::now(),
            }),
        }
    }

    pub(super) fn ip_group(&self, ip: IpAddr) -> IpAddr {
        match ip.to_canonical() {
            IpAddr::V4(ip) => IpAddr::V4(ip),
            IpAddr::V6(ip) => {
                let mask = u128::MAX
                    .checked_shl(128_u32.saturating_sub(u32::from(self.ipv6_prefix_len)))
                    .unwrap_or(0);
                IpAddr::V6(Ipv6Addr::from(ip.to_bits() & mask))
            }
        }
    }

    pub(super) fn login(&self, name: String, ip: IpAddr) -> Result<LoginAttempt<'_>, Duration> {
        let ip = self.ip_group(ip);
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if now >= counts.next_prune {
            counts
                .accounts
                .retain(|_, failures| failures.prune(self.account, now));
            counts.ips.retain(|_, failures| failures.prune(self.ip, now));
            counts.next_prune = now + Duration::from_secs(60);
        }

        let Counts { accounts, ips, .. } = &mut *counts;
        let address = ips.entry(ip).or_default();
        let ip_retry = address.retry_after(self.ip, now);
        if !ip_retry.is_zero() {
            // Look up an existing account lock without allocating names for a blocked address.
            let account_retry = accounts
                .get_mut(&name)
                .map_or(Duration::ZERO, |account| account.retry_after(self.account, now));
            return Err(ip_retry.max(account_retry));
        }
        let account = accounts.entry(name.clone()).or_default();
        let retry = account.retry_after(self.account, now);
        if !retry.is_zero() {
            return Err(retry);
        }
        account.pending += 1;
        address.pending += 1;
        Ok(LoginAttempt {
            rates: self,
            name,
            ip,
            failed: false,
        })
    }

    pub(super) fn reset_account(&self, name: &str) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(account) = counts.accounts.get_mut(name) {
            account.locked_until = None;
            account.times.clear();
        }
    }

    /// Forgets every failure count, lockout and registration charge, keeping only the attempts
    /// still under way, as a restart would (`hello_login_variants`: each input starts alike).
    #[cfg(feature = "test-hooks")]
    pub(super) fn forget_for_test(&self) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let Counts { accounts, ips, .. } = &mut *counts;
        for failures in accounts.values_mut().chain(ips.values_mut()) {
            failures.times.clear();
            failures.locked_until = None;
        }
        accounts.retain(|_, failures| failures.pending > 0);
        ips.retain(|_, failures| failures.pending > 0);
        accounts.shrink_to_fit();
        ips.shrink_to_fit();
        counts.registrations.retain(|_, slots| {
            slots.charged = 0;
            slots.pending > 0
        });
        counts.registrations.shrink_to_fit();
    }

    pub(super) fn registration(&self, ip: IpAddr, now: i64) -> Option<Registration<'_>> {
        let day = now.div_euclid(SECS_PER_DAY);
        let key = (self.ip_group(ip), day);
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if counts.registration_day != Some(day) {
            counts
                .registrations
                .retain(|&(_, date), entries| date >= day || entries.pending > 0);
            counts.registration_day = Some(day);
        }
        let slots = counts.registrations.entry(key).or_default();
        if slots.pending + slots.charged >= self.registration_limit {
            return None;
        }
        slots.pending += 1;
        Some(Registration {
            rates: self,
            key,
            charged: false,
        })
    }
}

pub(super) struct LoginAttempt<'a> {
    rates: &'a Rates,
    name: String,
    ip: IpAddr,
    failed: bool,
}

impl LoginAttempt<'_> {
    pub(super) fn fail(mut self) {
        self.failed = true;
    }
}

impl Drop for LoginAttempt<'_> {
    fn drop(&mut self) {
        let mut counts = self.rates.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if let Some(account) = counts.accounts.get_mut(&self.name) {
            account.pending -= 1;
            if self.failed {
                account.fail(self.rates.account, now);
            }
            if !account.prune(self.rates.account, now) {
                counts.accounts.remove(&self.name);
            }
        }
        if let Some(address) = counts.ips.get_mut(&self.ip) {
            address.pending -= 1;
            if self.failed {
                address.fail(self.rates.ip, now);
            }
            if !address.prune(self.rates.ip, now) {
                counts.ips.remove(&self.ip);
            }
        }
    }
}

pub(super) struct Registration<'a> {
    rates: &'a Rates,
    key: (IpAddr, i64),
    charged: bool,
}

impl Registration<'_> {
    pub(super) fn charge(mut self) {
        self.charged = true;
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let mut counts = self.rates.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slots) = counts.registrations.get_mut(&self.key) {
            slots.pending -= 1;
            slots.charged += u32::from(self.charged);
            if slots.pending == 0 && slots.charged == 0 {
                counts.registrations.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;

    use super::*;
    use crate::config::ServerConfig;

    #[test]
    fn ipv6_rotation_shares_login_failures_registration_quota_and_hash_group() {
        let mut config = ServerConfig::load_with_env(None, &BTreeMap::new(), &[])
            .unwrap()
            .login;
        config.ip_fail_limit = 2;
        config.registration_per_ip_per_day = 1;
        let rates = Rates::new(&config);
        let a = "2001:db8:1:2::1".parse().unwrap();
        let b = "2001:db8:1:2::beef".parse().unwrap();
        let outsider = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(rates.ip_group(a), rates.ip_group(b));
        assert_ne!(rates.ip_group(a), rates.ip_group(outsider));
        rates.login("one".into(), a).unwrap().fail();
        rates.login("two".into(), b).unwrap().fail();
        assert!(matches!(rates.login("three".into(), a), Err(retry) if retry > Duration::from_secs(899)));
        assert!(rates.login("three".into(), outsider).is_ok());

        rates.registration(a, 1).unwrap().charge();
        assert!(rates.registration(b, 1).is_none());
        assert!(rates.registration(outsider, 1).is_some());
        let mapped = "::ffff:127.0.0.1".parse().unwrap();
        assert_eq!(rates.ip_group(mapped), "127.0.0.1".parse::<IpAddr>().unwrap());
        assert_ne!(
            rates.ip_group(mapped),
            rates.ip_group("127.0.0.2".parse().unwrap())
        );

        config.ipv6_prefix_len = 128;
        let distinct = Rates::new(&config);
        distinct.registration(a, 1).unwrap().charge();
        assert!(distinct.registration(b, 1).is_some());
    }

    #[test]
    fn daily_quota_charges_hash_admission_without_waiting_for_storage_success() {
        let mut config = ServerConfig::load_with_env(None, &BTreeMap::new(), &[])
            .unwrap()
            .login;
        config.registration_per_ip_per_day = 1;
        let rates = Rates::new(&config);
        let ip = "127.0.0.1".parse().unwrap();
        let unadmitted = rates.registration(ip, 1).unwrap();
        assert!(rates.registration(ip, 1).is_none());
        drop(unadmitted);
        let admitted = rates.registration(ip, 1).unwrap();
        admitted.charge();
        assert!(rates.registration(ip, 1).is_none());
        assert!(rates.registration(ip, SECS_PER_DAY).is_some());
    }

    fn address(last: u8) -> IpAddr {
        IpAddr::from([198, 51, 100, last])
    }

    /// ACC-004: five failures in five minutes lock an account for fifteen minutes, twenty lock
    /// an address, the refusal carries the time left, and a successful login resets the
    /// account's count.
    #[tokio::test(start_paused = true)]
    async fn acc_004_default_limits_lock_account_and_address_with_time_left_and_success_resets() {
        let config = ServerConfig::load_with_env(None, &BTreeMap::new(), &[])
            .unwrap()
            .login;
        let minutes = |count: u64| Duration::from_secs(60 * count);
        assert_eq!(
            (
                config.account_fail_limit,
                config.account_fail_window,
                config.account_lockout
            ),
            (5, minutes(5), minutes(15))
        );
        assert_eq!(
            (config.ip_fail_limit, config.ip_fail_window, config.ip_lockout),
            (20, minutes(5), minutes(15))
        );
        let rates = Rates::new(&config);

        // The account: four failures leave it open, the fifth locks it for 15 minutes, whatever
        // address asks.
        for attempt in 0..5 {
            rates.login("victim".into(), address(attempt)).unwrap().fail();
        }
        assert_eq!(rates.login("victim".into(), address(9)).err(), Some(minutes(15)));
        // An attempt that does not fail is not counted, and other accounts are not locked.
        drop(rates.login("bystander".into(), address(0)).unwrap());
        tokio::time::advance(minutes(10)).await;
        assert_eq!(rates.login("victim".into(), address(9)).err(), Some(minutes(5)));
        tokio::time::advance(minutes(5)).await;
        drop(rates.login("victim".into(), address(9)).unwrap());

        // Failures leave the count when they are five minutes old.
        for attempt in 0..4 {
            rates.login("slow".into(), address(attempt)).unwrap().fail();
        }
        tokio::time::advance(minutes(5)).await;
        for attempt in 0..4 {
            rates.login("slow".into(), address(attempt)).unwrap().fail();
        }
        drop(rates.login("slow".into(), address(0)).unwrap());

        // A successful login resets the account's count.
        tokio::time::advance(minutes(5)).await;
        for attempt in 0..4 {
            rates.login("owner".into(), address(attempt)).unwrap().fail();
        }
        rates.reset_account("owner");
        for attempt in 0..4 {
            rates.login("owner".into(), address(attempt)).unwrap().fail();
        }
        drop(rates.login("owner".into(), address(0)).unwrap());

        // The address: twenty failures on twenty accounts refuse it for 15 minutes.
        tokio::time::advance(minutes(5)).await;
        for attempt in 0..20 {
            rates
                .login(format!("guess{attempt}"), address(200))
                .unwrap()
                .fail();
        }
        assert_eq!(rates.login("fresh".into(), address(200)).err(), Some(minutes(15)));
        drop(rates.login("fresh".into(), address(201)).unwrap());
        tokio::time::advance(minutes(15)).await;
        drop(rates.login("fresh".into(), address(200)).unwrap());
    }

    /// ACC-005: open registration is off by default, and when on an address may create three
    /// accounts a day.
    #[test]
    fn acc_005_registration_is_off_by_default_and_limited_to_three_accounts_per_address_per_day() {
        let config = ServerConfig::load_with_env(None, &BTreeMap::new(), &[])
            .unwrap()
            .login;
        assert!(!config.open_registration);
        assert_eq!(config.registration_per_ip_per_day, 3);

        let rates = Rates::new(&config);
        let day = 20_000 * SECS_PER_DAY;
        for second in 0..3 {
            rates.registration(address(1), day + second).unwrap().charge();
        }
        // The fourth of the day is refused, to the day's last second.
        assert!(rates.registration(address(1), day + 3).is_none());
        assert!(rates.registration(address(1), day + SECS_PER_DAY - 1).is_none());
        // Another address has its own count, and the next day starts a new one.
        assert!(rates.registration(address(2), day + 3).is_some());
        rates
            .registration(address(1), day + SECS_PER_DAY)
            .unwrap()
            .charge();
    }
}
