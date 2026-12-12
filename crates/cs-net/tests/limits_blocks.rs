//! LIM-004 block list and automatic blocks, and LIM-020 violation logs (T-LIM-03).
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cs_net::limits::{
    BlocklistReload, Limits, LimitsConfig, MAX_RATE, ManualClock, NoRuntime, Refusal, Violation,
};
use cs_net::{AdmissionStage, PeerAddresses};
use cs_proto::{ClientMessage, MessageClass, ServerListRequest, client_message_info};
use tokio::time::{sleep, timeout};

#[path = "common/log_capture.rs"]
mod log_capture;

use log_capture::{Log, capture};

const DIRECT: AdmissionStage = AdmissionStage::TcpPeer { trusted_proxy: false };

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

fn peer(ip: IpAddr) -> PeerAddresses {
    let addr = SocketAddr::new(ip, 40_000);
    PeerAddresses {
        client: addr,
        transport: addr,
    }
}

fn limits(config: LimitsConfig) -> (Limits, ManualClock) {
    let clock = ManualClock::new();
    (
        Limits::with_clock(config, Arc::new(clock.clone())).unwrap(),
        clock,
    )
}

impl Log {
    fn text(&self) -> String {
        String::from_utf8(self.bytes().clone()).unwrap()
    }

    /// Violation lines for one address: an IPv4 address or its IPv6 /64.
    fn violations(&self, address: IpAddr) -> Vec<String> {
        let needle = format!("address={} ", shown(address));
        self.text()
            .lines()
            .filter(|line| line.contains("limit violations") && line.contains(&needle))
            .map(str::to_owned)
            .collect()
    }

    fn lines(&self, needle: &str) -> Vec<String> {
        self.text()
            .lines()
            .filter(|line| line.contains(needle))
            .map(str::to_owned)
            .collect()
    }
}

/// How the limits name an address in logs: IPv4 as is, IPv6 as its /64.
fn shown(address: IpAddr) -> String {
    match address {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("{}/64", Ipv6Addr::from(u128::from(v6) & !((1u128 << 64) - 1))),
    }
}

fn field(line: &str, name: &str) -> u64 {
    let prefix = format!("{name}=");
    line.split_whitespace()
        .find_map(|token| token.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("no {name} in {line}"))
        .parse()
        .unwrap()
}

fn temp_file(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("cs-net-{name}-{}.txt", std::process::id()))
}

#[test]
fn t_lim_03_automatic_block_starts_at_the_threshold_and_expires() {
    let (limits, clock) = limits(LimitsConfig::default());
    let flooder = ip("198.51.100.1");
    let held: Vec<_> = (0..5)
        .map(|_| limits.admit(DIRECT, peer(flooder)).unwrap())
        .collect();
    for _ in 0..4 {
        assert_eq!(
            limits.admit(DIRECT, peer(flooder)).unwrap_err(),
            Refusal::TooManyConnections
        );
        assert!(!limits.is_blocked(flooder));
    }
    // The fifth violation within ten minutes blocks the address.
    assert_eq!(
        limits.admit(DIRECT, peer(flooder)).unwrap_err(),
        Refusal::TooManyConnections
    );
    assert!(limits.is_blocked(flooder));
    drop(held);
    assert_eq!(
        limits.admit(DIRECT, peer(flooder)).unwrap_err(),
        Refusal::AutoBlocked
    );
    // Others are unaffected.
    drop(limits.admit(DIRECT, peer(ip("198.51.100.2"))).unwrap());

    // Refusals while blocked do not extend the block; it ends after ten minutes.
    clock.advance(Duration::from_secs(600) - Duration::from_nanos(1));
    assert_eq!(
        limits.admit(DIRECT, peer(flooder)).unwrap_err(),
        Refusal::AutoBlocked
    );
    clock.advance(Duration::from_nanos(1));
    assert!(!limits.is_blocked(flooder));
    drop(limits.admit(DIRECT, peer(flooder)).unwrap());
}

#[test]
fn t_lim_03_strikes_outside_the_window_do_not_block() {
    let (limits, clock) = limits(LimitsConfig::default());
    let address = ip("2001:db8::7");
    for _ in 0..4 {
        limits.report(address, Violation::FloodDisconnect);
    }
    // Dropped messages are counted and logged but are not strikes.
    for _ in 0..100 {
        limits.report(address, Violation::MessagesDropped(5));
    }
    assert!(!limits.is_blocked(address));
    clock.advance(Duration::from_secs(600));
    limits.report(address, Violation::FloodDisconnect);
    assert!(!limits.is_blocked(address));
    clock.advance(Duration::from_secs(599));
    for _ in 0..3 {
        limits.report(address, Violation::FloodDisconnect);
    }
    assert!(!limits.is_blocked(address));
    limits.report(address, Violation::FloodDisconnect);
    assert!(limits.is_blocked(address));
    assert_eq!(
        limits.admit(DIRECT, peer(address)).unwrap_err(),
        Refusal::AutoBlocked
    );
    // A forwarded client is blocked the same way.
    let forwarded = PeerAddresses {
        transport: SocketAddr::new(ip("10.77.0.1"), 40_000),
        ..peer(address)
    };
    assert_eq!(
        limits
            .admit(AdmissionStage::ForwardedClient, forwarded)
            .unwrap_err(),
        Refusal::AutoBlocked
    );
}

#[test]
fn t_lim_03_block_list_file_changes_are_picked_up() {
    let (log, _guard) = capture();
    // Reloads run on the runtime's blocking threads.
    let worker_log = log.clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .on_thread_start(move || worker_log.attach_to_thread())
        .build()
        .unwrap();
    runtime.block_on(async {
        let path = temp_file("blocklist-reload");
        std::fs::write(&path, "192.0.2.0/24\nnot an address\n# comment\n").unwrap();
        let config = LimitsConfig {
            blocklist_file: Some(path.clone()),
            blocklist_poll_interval: Duration::from_millis(20),
            ..LimitsConfig::default()
        };
        let (limits, _clock) = limits(config);
        // The malformed line is logged and skipped; the rest applies.
        assert!(log.text().contains("block list line skipped"), "{}", log.text());
        assert!(log.text().contains("line=2"));
        assert_eq!(limits.stats().blocklist_entries, 1);
        assert!(limits.is_blocked(ip("192.0.2.9")));
        assert_eq!(
            limits.admit(DIRECT, peer(ip("192.0.2.9"))).unwrap_err(),
            Refusal::Blocked
        );
        assert_eq!(limits.reload_blocklist(), BlocklistReload::Unchanged);

        let _task = limits.spawn_maintenance().unwrap();
        std::fs::write(&path, "2001:db8::/32\n10.0.0.0/8\n").unwrap();
        let wait = |address: IpAddr, blocked: bool| {
            let limits = limits.clone();
            async move {
                timeout(Duration::from_secs(3), async {
                    while limits.is_blocked(address) != blocked {
                        sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("block list change not picked up");
            }
        };
        wait(ip("2001:db8::1"), true).await;
        assert!(!limits.is_blocked(ip("192.0.2.9")));
        assert!(limits.is_blocked(ip("10.1.1.1")));
        assert!(limits.is_blocked(ip("::ffff:10.1.1.1")));
        assert_eq!(
            limits.admit(DIRECT, peer(ip("10.1.1.1"))).unwrap_err(),
            Refusal::Blocked
        );
        // Blocked refusals are violations, not strikes.
        for _ in 0..10 {
            assert_eq!(
                limits.admit(DIRECT, peer(ip("10.1.1.1"))).unwrap_err(),
                Refusal::Blocked
            );
        }

        // Removing the file lifts its blocks.
        std::fs::remove_file(&path).unwrap();
        wait(ip("10.1.1.1"), false).await;
        drop(limits.admit(DIRECT, peer(ip("10.1.1.1"))).unwrap());
        assert!(log.text().contains("block list file not found"));
    });
}

#[test]
fn t_lim_03_flood_logs_one_line_per_address_per_minute() {
    let (log, _guard) = capture();
    let (limits, clock) = limits(LimitsConfig::default());
    let addresses = [ip("198.51.100.10"), ip("198.51.100.11"), ip("2001:db8::10")];
    let _held: Vec<_> = addresses
        .iter()
        .flat_map(|&address| (0..5).map(move |_| address))
        .map(|address| limits.admit(DIRECT, peer(address)).unwrap())
        .collect();
    // Every 100 ms for three minutes, each address is refused a connection and
    // has messages dropped.
    for step in 0..1800u32 {
        for &address in &addresses {
            assert!(limits.admit(DIRECT, peer(address)).is_err());
            limits.report(address, Violation::MessagesDropped(2));
        }
        let expected = match step {
            0..600 => 1,
            600..1200 => 2,
            _ => 3,
        };
        for &address in &addresses {
            assert_eq!(log.violations(address).len(), expected, "step {step}");
        }
        clock.advance(Duration::from_millis(100));
    }
    // The counts since the last line are written once the minute is up.
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    for &address in &addresses {
        let lines = log.violations(address);
        assert_eq!(lines.len(), 4, "{lines:#?}");
        let sum = |name| lines.iter().map(|line| field(line, name)).sum::<u64>();
        assert_eq!(sum("refused_concurrent"), 5);
        assert_eq!(sum("auto_blocks"), 1);
        assert_eq!(sum("refused_rate"), 0);
        assert_eq!(sum("messages_dropped"), 3600);
    }
    // Refusals of blocked addresses are counted in the aggregate line, at most
    // once per minute.
    let totals = log.lines("limit refusals");
    assert!(totals.len() <= 4, "{totals:#?}");
    let blocked: u64 = totals
        .iter()
        .map(|line| field(line, "refused_auto_blocked"))
        .sum();
    assert_eq!(blocked, 3 * 1795);
    // Nothing further to report: maintenance stays quiet.
    clock.advance(Duration::from_secs(120));
    limits.maintain();
    for &address in &addresses {
        assert_eq!(log.violations(address).len(), 4);
    }
    assert_eq!(log.lines("limit refusals").len(), totals.len());
}

/// LIM-003, LIM-004, LIM-020: a connection cut at a NET-031 timeout before login (a slowloris)
/// is counted for its address as `timeouts` in the address's one line a minute, and is a strike:
/// the fifth within ten minutes blocks the address. Other addresses are untouched.
#[test]
fn lim_003_timeouts_are_counted_per_address_and_strike_towards_a_block() {
    let (log, _guard) = capture();
    let (limits, clock) = limits(LimitsConfig::default());
    let slow = ip("198.51.100.40");
    for count in 1..=4 {
        limits.report(slow, Violation::Timeout);
        assert!(!limits.is_blocked(slow), "blocked after {count}");
        clock.advance(Duration::from_secs(1));
    }
    let lines = log.violations(slow);
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert_eq!(field(&lines[0], "timeouts"), 1);
    limits.report(slow, Violation::Timeout);
    assert!(limits.is_blocked(slow));
    assert_eq!(
        limits.admit(DIRECT, peer(slow)).unwrap_err(),
        Refusal::AutoBlocked
    );
    drop(limits.admit(DIRECT, peer(ip("198.51.100.41"))).unwrap());
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let lines = log.violations(slow);
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert_eq!(field(&lines[1], "timeouts"), 4);
    assert_eq!(field(&lines[1], "auto_blocks"), 1);
    assert!(log.violations(ip("198.51.100.41")).is_empty());
}

#[test]
fn server_wide_refusals_are_logged_once_per_interval() {
    let (log, _guard) = capture();
    let config = LimitsConfig {
        max_connections: 1,
        max_tracked_addresses: 10,
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    let _held = limits.admit(DIRECT, peer(ip("192.0.2.1"))).unwrap();
    for n in 0..50u8 {
        let address = IpAddr::from([198, 51, 100, n]);
        assert_eq!(
            limits.admit(DIRECT, peer(address)).unwrap_err(),
            Refusal::ServerFull
        );
    }
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let lines = log.lines("limit refusals");
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert_eq!(field(&lines[0], "refused_server_full"), 1);
    assert_eq!(field(&lines[1], "refused_server_full"), 49);
    // Server-wide refusals are not held against the addresses.
    assert_eq!(limits.stats().tracked_addresses, 1);
}

fn admit_and_leave(limits: &Limits, address: IpAddr) {
    drop(limits.admit(DIRECT, peer(address)).unwrap());
}

/// The `n`th address of 10.0.0.0/8.
fn v4_n(n: u32) -> IpAddr {
    IpAddr::from((0x0A00_0000u32 + n).to_be_bytes())
}

/// An address in the `n`th /64 of 2001:db8::/32.
fn v6_net(n: u32) -> IpAddr {
    IpAddr::V6(Ipv6Addr::from(
        (0x2001_0db8_u128 << 96) | (u128::from(n) << 64) | 1,
    ))
}

#[test]
fn t_lim_03_flooding_the_table_cannot_evict_a_block_or_strikes() {
    let config = LimitsConfig {
        max_connections: 100,
        max_tracked_addresses: 1000,
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    let blocked = ip("198.51.100.1");
    let struck = ip("198.51.100.2");
    for _ in 0..5 {
        limits.report(blocked, Violation::FloodDisconnect);
    }
    for _ in 0..3 {
        limits.report(struck, Violation::FloodDisconnect);
    }
    assert!(limits.is_blocked(blocked));
    // The attacker cycles through 50,000 fresh IPv6 /64s, connecting once from each.
    for n in 0..50_000 {
        admit_and_leave(&limits, v6_net(n));
        if n % 5000 == 0 {
            clock.advance(Duration::from_secs(1));
        }
        assert!(limits.stats().tracked_addresses <= 1000);
    }
    assert!(limits.stats().evicted_addresses >= 49_000, "{:?}", limits.stats());
    // The block holds.
    assert!(limits.is_blocked(blocked));
    assert_eq!(
        limits.admit(DIRECT, peer(blocked)).unwrap_err(),
        Refusal::AutoBlocked
    );
    // The other address's strikes survived: two more block it.
    limits.report(struck, Violation::FloodDisconnect);
    assert!(!limits.is_blocked(struck));
    limits.report(struck, Violation::FloodDisconnect);
    assert!(limits.is_blocked(struck));
}

#[test]
fn t_lim_03_a_table_full_of_protected_entries_fails_closed() {
    let (log, _guard) = capture();
    let config = LimitsConfig {
        max_connections: 10,
        max_tracked_addresses: 20,
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    // Every entry has a strike inside its window, so none may be evicted.
    for n in 0..20 {
        limits.report(v4_n(n), Violation::FloodDisconnect);
    }
    assert_eq!(limits.stats().tracked_addresses, 20);
    for _ in 0..51 {
        assert_eq!(
            limits.admit(DIRECT, peer(v4_n(100))).unwrap_err(),
            Refusal::TableFull
        );
    }
    // Addresses already in the table are still served.
    admit_and_leave(&limits, v4_n(0));
    // A strike that cannot be tracked is counted rather than lost silently.
    limits.report(v4_n(101), Violation::FloodDisconnect);
    assert_eq!(limits.stats().tracked_addresses, 20);
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let lines = log.lines("limit refusals");
    assert_eq!(lines.len(), 2, "{lines:#?}");
    let sum = |name| lines.iter().map(|line| field(line, name)).sum::<u64>();
    assert_eq!(sum("refused_table_full"), 51);
    assert_eq!(sum("untracked_strikes"), 1);
    // Once the strikes leave their window, those entries can be evicted again.
    clock.advance(Duration::from_secs(600));
    admit_and_leave(&limits, v4_n(100));
}

#[test]
fn t_lim_03_automatic_blocks_beyond_their_cap_are_not_recorded_and_are_logged() {
    let (log, _guard) = capture();
    let config = LimitsConfig {
        max_auto_blocks: 2,
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    for n in 0..3 {
        for _ in 0..5 {
            limits.report(v4_n(n), Violation::FloodDisconnect);
        }
    }
    // The existing blocks are kept; the third is refused.
    assert!(limits.is_blocked(v4_n(0)));
    assert!(limits.is_blocked(v4_n(1)));
    assert!(!limits.is_blocked(v4_n(2)));
    assert_eq!(limits.stats().auto_blocks, 2);
    let lines = log.lines("limit refusals");
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert_eq!(field(&lines[0], "auto_blocks_not_recorded"), 1);
    // When they expire, new blocks are recorded again.
    clock.advance(Duration::from_secs(600));
    limits.maintain();
    assert_eq!(limits.stats().auto_blocks, 0);
    for _ in 0..5 {
        limits.report(v4_n(2), Violation::FloodDisconnect);
    }
    assert!(limits.is_blocked(v4_n(2)));
}

#[test]
fn t_lim_01_ipv6_is_counted_per_64_by_default() {
    let (limits, _clock) = limits(LimitsConfig::default());
    let held: Vec<_> = (1..=5)
        .map(|n| {
            limits
                .admit(DIRECT, peer(ip(&format!("2001:db8:0:1::{n}"))))
                .unwrap()
        })
        .collect();
    // Another address in the same /64 shares its count.
    let neighbour = ip("2001:db8:0:1:abcd::1");
    assert_eq!(
        limits.admit(DIRECT, peer(neighbour)).unwrap_err(),
        Refusal::TooManyConnections
    );
    admit_and_leave(&limits, ip("2001:db8:0:2::1"));
    // Strikes and the automatic block apply to the whole /64.
    for _ in 0..4 {
        assert!(limits.admit(DIRECT, peer(neighbour)).is_err());
    }
    assert!(limits.is_blocked(ip("2001:db8:0:1:ffff:ffff:ffff:ffff")));
    assert!(!limits.is_blocked(ip("2001:db8:0:2::1")));
    drop(held);

    // With a /128 prefix, IPv6 addresses are counted individually.
    let config = LimitsConfig {
        ipv6_prefix_len: 128,
        ..LimitsConfig::default()
    };
    let (limits, _clock) = self::limits(config);
    let held: Vec<_> = (1..=10)
        .map(|n| {
            limits
                .admit(DIRECT, peer(ip(&format!("2001:db8:0:1::{n}"))))
                .unwrap()
        })
        .collect();
    assert_eq!(held.len(), 10);
}

#[test]
fn t_lim_03_block_list_refusals_create_no_entries() {
    let (log, _guard) = capture();
    let path = temp_file("blocklist-no-entries");
    std::fs::write(&path, "10.0.0.0/8\n").unwrap();
    let config = LimitsConfig {
        blocklist_file: Some(path.clone()),
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    for n in 0..1000 {
        assert_eq!(limits.admit(DIRECT, peer(v4_n(n))).unwrap_err(), Refusal::Blocked);
    }
    assert_eq!(limits.stats().tracked_addresses, 0);
    assert_eq!(limits.stats().logged_addresses, 0);
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let lines = log.lines("limit refusals");
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert_eq!(field(&lines[0], "refused_blocklist"), 1);
    assert_eq!(field(&lines[1], "refused_blocklist"), 999);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn t_lim_03_a_recreated_entry_keeps_its_log_interval() {
    let (log, _guard) = capture();
    let config = LimitsConfig {
        max_connections: 10,
        max_tracked_addresses: 50,
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    let address = ip("192.0.2.200");
    admit_and_leave(&limits, address);
    limits.report(address, Violation::MessagesDropped(1));
    assert_eq!(log.violations(address).len(), 1);
    // Other addresses push the entry out of the table.
    for n in 0..200 {
        admit_and_leave(&limits, v4_n(n));
    }
    assert!(limits.stats().evicted_addresses >= 150);
    // Re-created, it still logs at most once per minute.
    admit_and_leave(&limits, address);
    limits.report(address, Violation::MessagesDropped(1));
    assert_eq!(log.violations(address).len(), 1);
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let lines = log.violations(address);
    assert_eq!(lines.len(), 2);
    assert_eq!(field(&lines[1], "messages_dropped"), 1);
}

#[cfg(unix)]
#[test]
fn t_lim_03_a_failed_block_list_read_is_retried() {
    use std::os::unix::fs::PermissionsExt;

    let (log, _guard) = capture();
    let path = temp_file("blocklist-retry");
    std::fs::write(&path, "192.0.2.0/24\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&path).is_ok() {
        eprintln!("SKIPPED: file permissions are not enforced for this user");
        std::fs::remove_file(&path).unwrap();
        return;
    }
    let config = LimitsConfig {
        blocklist_file: Some(path.clone()),
        ..LimitsConfig::default()
    };
    let (limits, _clock) = limits(config);
    assert!(!limits.is_blocked(ip("192.0.2.1")));
    // Retried at every check, but logged once.
    assert_eq!(limits.reload_blocklist(), BlocklistReload::Failed);
    assert_eq!(log.lines("block list file cannot be read").len(), 1);
    // The error clears without changing the file's modification time or length.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        limits.reload_blocklist(),
        BlocklistReload::Loaded {
            entries: 1,
            skipped: 0
        }
    );
    assert!(limits.is_blocked(ip("192.0.2.1")));
    assert_eq!(limits.reload_blocklist(), BlocklistReload::Unchanged);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn admission_does_bounded_expiry_work_and_maintenance_finishes_it() {
    let (limits, clock) = limits(LimitsConfig::default());
    for n in 0..5000 {
        admit_and_leave(&limits, v4_n(n));
    }
    assert_eq!(limits.stats().tracked_addresses, 5000);
    clock.advance(Duration::from_secs(61));
    admit_and_leave(&limits, ip("192.0.2.1"));
    // At most 16 expiry steps per admission, plus the new entry.
    assert!(limits.stats().tracked_addresses > 5000 - 16);
    limits.maintain();
    assert_eq!(limits.stats().tracked_addresses, 1);
}

#[test]
fn config_validation_bounds_rates_costs_and_prefix() {
    let valid = LimitsConfig::default();
    valid.validate().unwrap();
    let invalid = |change: fn(&mut LimitsConfig)| {
        let mut config = LimitsConfig::default();
        change(&mut config);
        config.validate().unwrap_err().0
    };
    assert_eq!(invalid(|c| c.rate_chat_burst = MAX_RATE + 1), "rate_chat_burst");
    assert_eq!(
        invalid(|c| c.rate_other_per_sec = MAX_RATE + 1),
        "rate_other_per_sec"
    );
    assert_eq!(invalid(|c| c.ipv6_prefix_len = 0), "ipv6_prefix_len");
    assert_eq!(invalid(|c| c.ipv6_prefix_len = 129), "ipv6_prefix_len");
    assert_eq!(invalid(|c| c.max_auto_blocks = 0), "max_auto_blocks");
    let mut config = LimitsConfig {
        rate_other_per_sec: MAX_RATE,
        rate_other_burst: MAX_RATE,
        ..LimitsConfig::default()
    };
    config.validate().unwrap();

    // Costs: at least 1, and at most the burst of the message's class.
    let list = ClientMessage::ServerListRequest(ServerListRequest {}).id();
    assert_eq!(client_message_info(list).unwrap().class, MessageClass::Other);
    config.rate_other_burst = 60;
    config.message_costs.insert(list, 60);
    config.validate().unwrap();
    config.message_costs.insert(list, 61);
    assert_eq!(config.validate().unwrap_err().0, "message_costs");
    config.message_costs.insert(list, 0);
    assert_eq!(config.validate().unwrap_err().0, "message_costs");
    config.message_costs.remove(&list);
    // A chat message (burst 5) cannot cost 6, though other classes' bursts are larger.
    let chat = (0..=u16::MAX)
        .find(|&id| client_message_info(id).is_some_and(|info| info.class == MessageClass::Chat))
        .unwrap();
    config.message_costs.insert(chat, 6);
    assert_eq!(config.validate().unwrap_err().0, "message_costs");
    config.message_costs.remove(&chat);
    // An ID outside the catalogue is bounded by the largest burst (here 60).
    config.message_costs.insert(0x7FF0, 60);
    config.validate().unwrap();
    config.message_costs.insert(0x7FF0, 61);
    assert_eq!(config.validate().unwrap_err().0, "message_costs");
}

#[test]
fn maintenance_outside_a_runtime_is_an_error() {
    let (limits, _clock) = limits(LimitsConfig::default());
    assert_eq!(limits.spawn_maintenance().unwrap_err(), NoRuntime);
}

/// LIM-004, LIM-010, LIM-020 (Q-1685): an oversized or undecodable frame is counted for its
/// address as `malformed_frames` and is a strike: the fifth within ten minutes blocks the address.
#[test]
fn lim_004_malformed_frames_are_counted_per_address_and_strike_towards_a_block() {
    let (log, _guard) = capture();
    let (limits, clock) = limits(LimitsConfig::default());
    let sender = ip("198.51.100.42");
    for count in 1..=4 {
        limits.report(sender, Violation::MalformedFrame);
        assert!(!limits.is_blocked(sender), "blocked after {count}");
        clock.advance(Duration::from_secs(1));
    }
    let lines = log.violations(sender);
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert_eq!(field(&lines[0], "malformed_frames"), 1);
    assert_eq!(field(&lines[0], "timeouts"), 0);
    limits.report(sender, Violation::MalformedFrame);
    assert!(limits.is_blocked(sender));
    assert_eq!(
        limits.admit(DIRECT, peer(sender)).unwrap_err(),
        Refusal::AutoBlocked
    );
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let lines = log.violations(sender);
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert_eq!(field(&lines[1], "malformed_frames"), 4);
    assert_eq!(field(&lines[1], "auto_blocks"), 1);
}

const PROXY: AdmissionStage = AdmissionStage::TcpPeer { trusted_proxy: true };

/// LIM-002, LIM-004, LIM-020: a listed proxy takes a server-wide slot, which its guard gives
/// back; it is refused when the server is full or when the block list names it, and both
/// refusals are counted in the aggregate line. It is never limited per address.
#[test]
fn lim_002_lim_004_a_listed_proxy_takes_a_server_slot_and_is_refused_when_full_or_listed() {
    let (log, _guard) = capture();
    let path = temp_file("blocklist-proxy");
    std::fs::write(&path, "203.0.113.9\n").unwrap();
    let config = LimitsConfig {
        max_connections: 2,
        max_tracked_addresses: 10,
        blocklist_file: Some(path.clone()),
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    let proxy = ip("10.77.0.1");
    let first = limits.admit(PROXY, peer(proxy)).unwrap();
    assert_eq!(limits.stats().connections, 1);
    // A proxy is not limited per address and leaves no table entry.
    assert_eq!(limits.stats().tracked_addresses, 0);
    let second = limits.admit(PROXY, peer(proxy)).unwrap();
    assert_eq!(limits.stats().connections, 2);
    assert_eq!(limits.admit(PROXY, peer(proxy)).unwrap_err(), Refusal::ServerFull);
    assert_eq!(
        limits.admit(DIRECT, peer(ip("192.0.2.1"))).unwrap_err(),
        Refusal::ServerFull
    );
    drop(first);
    assert_eq!(limits.stats().connections, 1);
    assert_eq!(
        limits.admit(PROXY, peer(ip("203.0.113.9"))).unwrap_err(),
        Refusal::Blocked
    );
    drop(second);
    assert_eq!(limits.stats().connections, 0);
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let lines = log.lines("limit refusals");
    let sum = |name| lines.iter().map(|line| field(line, name)).sum::<u64>();
    assert_eq!(sum("refused_server_full"), 2, "{lines:#?}");
    assert_eq!(sum("refused_blocklist"), 1, "{lines:#?}");
    assert_eq!(limits.config().max_connections, 2);
    std::fs::remove_file(&path).unwrap();
}

/// LIM-004: a block list file of exactly 16 MiB is read whole, its last line included; one byte
/// more and it is refused, and the list already in force stays.
#[test]
fn lim_004_a_block_list_of_16_mib_loads_and_a_larger_one_keeps_the_previous_list() {
    const LIMIT: usize = 16 * 1024 * 1024;
    let path = temp_file("blocklist-size");
    // The last line has no newline, so a read one byte short would name another address.
    let last = "192.0.2.77";
    let mut text = Vec::with_capacity(LIMIT + 1);
    text.push(b'#');
    text.resize(LIMIT - last.len() - 1, b'x');
    text.push(b'\n');
    text.extend_from_slice(last.as_bytes());
    assert_eq!(text.len(), LIMIT);
    std::fs::write(&path, &text).unwrap();
    let config = LimitsConfig {
        blocklist_file: Some(path.clone()),
        ..LimitsConfig::default()
    };
    let (limits, _clock) = limits(config);
    assert_eq!(limits.stats().blocklist_entries, 1);
    assert!(limits.is_blocked(ip("192.0.2.77")));
    assert!(!limits.is_blocked(ip("192.0.2.7")));
    assert!(!cs_net::limits::Blocklist::parse(last.as_bytes()).list.is_empty());
    // One byte over: refused, and the previous list stays in force.
    text.push(b'\n');
    std::fs::write(&path, &text).unwrap();
    assert_eq!(limits.reload_blocklist(), BlocklistReload::Failed);
    assert!(limits.is_blocked(ip("192.0.2.77")));
    std::fs::remove_file(&path).unwrap();
}

/// LIM-004: a block list path that cannot be read for a reason other than its absence (here a
/// directory) is a failed check, retried later; it does not read as a missing file, which would
/// empty the list.
#[test]
fn lim_004_an_unreadable_block_list_path_fails_and_is_not_taken_as_missing() {
    let (log, _guard) = capture();
    // A directory exists but cannot be read as a file on any platform: opening it is refused on
    // Windows and reading it fails elsewhere. (A path under a regular file is reported as not
    // found on Windows, so it cannot stand for an unreadable file there.)
    let directory = temp_file("blocklist-directory");
    std::fs::create_dir_all(&directory).unwrap();
    let config = LimitsConfig {
        blocklist_file: Some(directory.clone()),
        ..LimitsConfig::default()
    };
    let (limits, _clock) = limits(config);
    assert_eq!(limits.reload_blocklist(), BlocklistReload::Failed);
    assert_eq!(log.lines("block list file cannot be read").len(), 1);
    assert!(log.lines("block list file not found").is_empty());
    std::fs::remove_dir(&directory).unwrap();
}

/// LIM-004: a block list path whose state cannot even be read (here a name with a NUL byte, which
/// every platform refuses as invalid input) is a failed check, not a missing file: the failure is
/// logged and nothing says the file was not found.
#[test]
fn lim_004_a_block_list_path_that_cannot_be_checked_fails_and_is_not_taken_as_missing() {
    let (log, _guard) = capture();
    let config = LimitsConfig {
        blocklist_file: Some(PathBuf::from("cs-net-blocklist\0name.txt")),
        ..LimitsConfig::default()
    };
    let (limits, _clock) = limits(config);
    assert_eq!(limits.reload_blocklist(), BlocklistReload::Failed);
    assert_eq!(log.lines("block list file cannot be read").len(), 1);
    assert!(log.lines("block list file not found").is_empty());
}

/// LIM-004: the first 32 malformed lines are logged one by one, and the rest in one line that
/// counts them; a file with fewer has no such line.
#[test]
fn lim_004_malformed_lines_past_the_first_32_are_logged_as_one_count() {
    let (log, _guard) = capture();
    let path = temp_file("blocklist-issues");
    std::fs::write(&path, "x\n".repeat(40)).unwrap();
    let config = LimitsConfig {
        blocklist_file: Some(path.clone()),
        ..LimitsConfig::default()
    };
    let (limits, _clock) = limits(config);
    assert_eq!(log.lines("block list line skipped").len(), 32);
    let further = log.lines("further malformed block list lines skipped");
    assert_eq!(further.len(), 1, "{further:#?}");
    assert_eq!(field(&further[0], "more"), 8);
    // One malformed line is reported alone.
    std::fs::write(&path, "x\n192.0.2.1\n").unwrap();
    assert_eq!(
        limits.reload_blocklist(),
        BlocklistReload::Loaded {
            entries: 1,
            skipped: 1
        }
    );
    assert_eq!(log.lines("further malformed block list lines skipped").len(), 1);
    std::fs::remove_file(&path).unwrap();
}

/// LIM-020: an address's violation line counts each kind: new connections refused over the
/// per-minute limit, flood disconnects, and an IPv6 address counted per /128 is named without a
/// prefix.
#[test]
fn lim_020_violation_lines_count_rate_refusals_and_floods_and_name_a_whole_address_plainly() {
    let (log, _guard) = capture();
    let config = LimitsConfig {
        ipv6_prefix_len: 128,
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    let address = ip("2001:db8::5");
    for _ in 0..10 {
        admit_and_leave(&limits, address);
    }
    assert_eq!(
        limits.admit(DIRECT, peer(address)).unwrap_err(),
        Refusal::TooManyNewConnections
    );
    assert_eq!(
        limits.admit(DIRECT, peer(address)).unwrap_err(),
        Refusal::TooManyNewConnections
    );
    limits.report(address, Violation::FloodDisconnect);
    limits.report(address, Violation::FloodDisconnect);
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let lines: Vec<String> = log
        .lines("limit violations")
        .into_iter()
        .filter(|line| line.contains("address=2001:db8::5 "))
        .collect();
    assert_eq!(lines.len(), 2, "{}", log.text());
    let sum = |name| lines.iter().map(|line| field(line, name)).sum::<u64>();
    assert_eq!(sum("refused_rate"), 2);
    assert_eq!(sum("flood_disconnects"), 2);
    assert_eq!(sum("refused_concurrent"), 0);
}

/// LIM-020: when the per-address log state is full, a new address's violation first ends quiet
/// states whose interval is over, so it is still logged.
#[test]
fn lim_020_a_full_log_state_makes_room_from_quiet_addresses_for_a_new_one() {
    let (log, _guard) = capture();
    let config = LimitsConfig {
        max_connections: 10,
        max_tracked_addresses: 20,
        ..LimitsConfig::default()
    };
    let (limits, clock) = limits(config);
    // The first 16 addresses (first in the log order) have counts pending; the last 4 are quiet.
    for n in 0..20 {
        limits.report(v4_n(n), Violation::MessagesDropped(1));
        if n < 16 {
            limits.report(v4_n(n), Violation::MessagesDropped(1));
        }
    }
    assert_eq!(limits.stats().logged_addresses, 20);
    clock.advance(Duration::from_secs(60));
    // Housekeeping writes the 16 pending lines and keeps those states; the quiet ones go when
    // the new address needs room.
    let newcomer = ip("192.0.2.77");
    limits.report(newcomer, Violation::MessagesDropped(3));
    let lines = log.violations(newcomer);
    assert_eq!(lines.len(), 1, "{}", log.text());
    assert_eq!(field(&lines[0], "messages_dropped"), 3);
    assert!(log.lines("limit refusals").is_empty(), "{}", log.text());

    // Filled again with states whose interval has not ended, there is no room: the violation is
    // counted in the aggregate line instead.
    for n in 16..19 {
        limits.report(v4_n(n), Violation::MessagesDropped(1));
    }
    assert_eq!(limits.stats().logged_addresses, 20);
    let stranger = ip("192.0.2.78");
    limits.report(stranger, Violation::MessagesDropped(1));
    assert!(log.violations(stranger).is_empty(), "{}", log.text());
    clock.advance(Duration::from_secs(60));
    limits.maintain();
    let totals = log.lines("limit refusals");
    let sum = |name| totals.iter().map(|line| field(line, name)).sum::<u64>();
    assert_eq!(sum("unlogged_violations"), 1, "{totals:#?}");
}

/// LIM-004, LIM-020: maintenance ends every expired automatic block, past its batch of 1024, and
/// forgets an address whose strikes have left their window.
#[test]
fn lim_004_maintenance_ends_every_expired_block_and_forgets_old_strikes() {
    let (limits, clock) = limits(LimitsConfig::default());
    for n in 0..1100 {
        for _ in 0..5 {
            limits.report(v4_n(n), Violation::FloodDisconnect);
        }
    }
    assert_eq!(limits.stats().auto_blocks, 1100);
    let struck = ip("192.0.2.90");
    limits.report(struck, Violation::Timeout);
    // The violation lines are written and their quiet states dropped first, so only the blocks
    // are left to expire in more than one batch.
    for _ in 0..2 {
        clock.advance(Duration::from_secs(61));
        limits.maintain();
    }
    assert_eq!(limits.stats().logged_addresses, 0);
    assert_eq!(limits.stats().auto_blocks, 1100);
    clock.advance(Duration::from_secs(538));
    limits.maintain();
    assert_eq!(limits.stats().auto_blocks, 0);
    assert_eq!(limits.stats().tracked_addresses, 0);
    assert!(!limits.is_blocked(v4_n(1099)));
}

/// LIM-003, LIM-004, LIM-010, LIM-020: durations must be above zero and within a year, the
/// address table must hold every connection, and the transport settings reach the listener and
/// its connections.
#[test]
fn lim_003_lim_010_config_bounds_durations_and_the_table_and_reaches_the_listener() {
    let invalid = |change: &dyn Fn(&mut LimitsConfig)| {
        let mut config = LimitsConfig::default();
        change(&mut config);
        config.validate().err().map(|error| error.0)
    };
    let year = Duration::from_secs(366 * 86_400);
    assert_eq!(
        invalid(&|c| c.idle_timeout = Duration::ZERO),
        Some("idle_timeout")
    );
    assert_eq!(
        invalid(&|c| c.auto_block_window = year + Duration::from_secs(1)),
        Some("auto_block_window")
    );
    assert_eq!(invalid(&|c| c.auto_block_window = year), None);
    assert_eq!(
        invalid(&|c| c.chat_duplicate_window = year + Duration::from_secs(1)),
        Some("chat_duplicate_window")
    );
    assert_eq!(invalid(&|c| c.chat_duplicate_window = year), None);
    assert_eq!(invalid(&|c| c.chat_duplicate_window = Duration::ZERO), None);
    assert_eq!(
        invalid(&|c| c.max_tracked_addresses = c.max_connections - 1),
        Some("max_tracked_addresses")
    );
    assert_eq!(invalid(&|c| c.max_tracked_addresses = c.max_connections), None);

    let config = LimitsConfig {
        max_tls_handshakes: 7,
        tls_handshake_timeout: Duration::from_secs(2),
        first_message_timeout: Duration::from_secs(3),
        login_timeout: Duration::from_secs(4),
        ping_interval: Duration::from_secs(6),
        idle_timeout: Duration::from_secs(8),
        outbound_queue_full_timeout: Duration::from_secs(9),
        frame_max_pre_login_bytes: 1_000,
        frame_max_client_bytes: 2_000,
        frame_max_server_bytes: 3_000,
        compress_threshold_bytes: 444,
        ..LimitsConfig::default()
    };
    let identity = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let tls = cs_net::ServerTls::from_der(vec![identity.cert.der().clone()], key.into()).unwrap();
    let mut listener = cs_net::ListenerConfig::new(SocketAddr::from(([127, 0, 0, 1], 0)), tls);
    let (limits, _clock) = limits(config);
    limits.install(&mut listener);
    assert_eq!(listener.max_concurrent_handshakes, 7);
    assert!(listener.admission.is_some() && listener.on_handshake_timeout.is_some());
    let connection = &listener.connection;
    assert!(connection.on_malformed_frame.is_some());
    assert_eq!(
        (
            connection.handshake_timeout,
            connection.first_message_timeout,
            connection.authenticated_by,
            connection.ping_after,
            connection.idle_timeout,
            connection.queue_full_timeout,
        ),
        (
            Duration::from_secs(2),
            Duration::from_secs(3),
            Duration::from_secs(4),
            Duration::from_secs(6),
            Duration::from_secs(8),
            Duration::from_secs(9),
        )
    );
    assert_eq!(
        (
            connection.frame_limits.before_login,
            connection.frame_limits.client_to_server,
            connection.frame_limits.server_to_client,
            connection.compression_threshold,
        ),
        (1_000, 2_000, 3_000, 444)
    );
}

/// LIM-004, LIM-020: dropping the maintenance task stops its polling; a running one goes on
/// expiring entries at every poll (tokio's paused clock, no real wait).
#[test]
fn lim_004_dropping_the_maintenance_task_stops_its_polling() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    runtime.block_on(async {
        let clock = ManualClock::new();
        let config = LimitsConfig {
            blocklist_poll_interval: Duration::from_secs(5),
            ..LimitsConfig::default()
        };
        let make = || Limits::with_clock(config.clone(), Arc::new(clock.clone())).unwrap();
        let (stopped, running) = (make(), make());
        admit_and_leave(&stopped, v4_n(0));
        drop(stopped.spawn_maintenance().unwrap());
        let _task = running.spawn_maintenance().unwrap();
        for round in 0..3u32 {
            admit_and_leave(&running, v4_n(round));
            clock.advance(Duration::from_secs(61));
            // Each poll of the running task expires its idle entry.
            while running.stats().tracked_addresses != 0 {
                sleep(Duration::from_secs(5)).await;
            }
        }
        // Nothing has touched the stopped one's idle entry since.
        assert_eq!(stopped.stats().tracked_addresses, 1);
    });
}

/// LIM-001: a guard and the limits print their state for diagnostics.
#[test]
fn lim_001_guards_and_limits_print_their_state() {
    let (limits, _clock) = limits(LimitsConfig::default());
    let guard = limits.admit(DIRECT, peer(ip("192.0.2.3"))).unwrap();
    let shown = format!("{guard:?}");
    assert!(shown.contains("server_slot: true"), "{shown}");
    assert!(shown.contains("192.0.2.3"), "{shown}");
    let shown = format!("{limits:?}");
    assert!(shown.contains("max_connections: 2000"), "{shown}");
    assert!(shown.contains("connections: 1"), "{shown}");
}
