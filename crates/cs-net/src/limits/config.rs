use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use cs_proto::{FrameLimits, MessageClass};

use crate::{ConnectionConfig, ListenerConfig};

/// `SymbolUpload` (MSG-051), whose upload costs 10 social tokens (LIM-011).
pub const SYMBOL_UPLOAD_ID: u16 = 0x0B42;

/// A per-class token bucket: refill rate and capacity, in messages of cost 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassRate {
    pub per_sec: u32,
    pub burst: u32,
}

impl ClassRate {
    /// The number of messages of the class within any 10 s that disconnects:
    /// strictly more than 5 × (10 × rate + burst) (LIM-011).
    pub fn flood_limit(self) -> u64 {
        5 * (10 * u64::from(self.per_sec) + u64::from(self.burst))
    }
}

/// A rejected limits configuration field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid limits configuration field {0}")]
pub struct InvalidLimitsConfig(pub &'static str);

/// Every `[limits]` setting of spec 45, with its defaults. Field names match the
/// server's `[limits]` keys. Fields marked "not enforced here" belong to other
/// layers and are carried so that the section maps onto one struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitsConfig {
    /// LIM-001: concurrent connections per canonical client address.
    pub max_connections_per_ip: u32,
    /// LIM-001: admitted connections per canonical client address in any 60 s.
    pub new_connections_per_ip_per_minute: u32,
    /// LIM-002: concurrent connections server-wide, counted per TCP connection.
    pub max_connections: u32,
    /// LIM-002: concurrent PROXY prefaces and TLS handshakes (the listener's semaphore).
    pub max_tls_handshakes: u32,
    /// LIM-003, NET-031.
    pub tls_handshake_timeout: Duration,
    pub first_message_timeout: Duration,
    pub login_timeout: Duration,
    /// NET-030.
    pub ping_interval: Duration,
    pub idle_timeout: Duration,
    /// NET-032.
    pub outbound_queue_full_timeout: Duration,
    /// LIM-004: block list file; `None` disables it.
    pub blocklist_file: Option<PathBuf>,
    /// LIM-004: how often the block list's modification time and length are checked.
    pub blocklist_poll_interval: Duration,
    /// LIM-004: strikes within `auto_block_window` that block an address.
    pub auto_block_violations: u32,
    pub auto_block_window: Duration,
    pub auto_block_duration: Duration,
    /// LIM-010, NET-011.
    pub frame_max_pre_login_bytes: u32,
    pub frame_max_client_bytes: u32,
    pub frame_max_server_bytes: u32,
    pub compress_threshold_bytes: u32,
    /// LIM-011 buckets by message class.
    pub rate_movement_per_sec: u32,
    pub rate_movement_burst: u32,
    pub rate_chat_per_sec: u32,
    pub rate_chat_burst: u32,
    pub rate_combat_per_sec: u32,
    pub rate_combat_burst: u32,
    pub rate_gm_per_sec: u32,
    pub rate_gm_burst: u32,
    pub rate_items_per_sec: u32,
    pub rate_items_burst: u32,
    pub rate_social_per_sec: u32,
    pub rate_social_burst: u32,
    pub rate_war_per_sec: u32,
    pub rate_war_burst: u32,
    pub rate_other_per_sec: u32,
    pub rate_other_burst: u32,
    /// LIM-011: token cost by client message ID. Unlisted messages cost 1.
    pub message_costs: BTreeMap<u16, u32>,
    /// LIM-012 (not enforced here).
    pub max_inputs_per_tick: u32,
    /// LIM-013 (not enforced here).
    pub chat_duplicate_window: Duration,
    /// LIM-020: at most one violation line per address per interval.
    pub violation_log_interval: Duration,
    /// LIM-020: the per-address table's cap, also the cap of the per-address log
    /// state. Must be at least `max_connections`.
    pub max_tracked_addresses: u32,
    /// LIM-004: the most automatic blocks in force at once. At the cap, new automatic
    /// blocks are not recorded (and logged) rather than evicting existing ones.
    pub max_auto_blocks: u32,
    /// LIM-001, LIM-004: IPv6 addresses are counted and blocked per prefix of this
    /// length (default /64). IPv4 addresses are always counted individually.
    pub ipv6_prefix_len: u32,
}

/// Largest configurable rate (per second) and burst: keeps each class's 10 s
/// flood window at most 5 × (10 × 10,000 + 10,000) entries.
pub const MAX_RATE: u32 = 10_000;

const RATE_KEYS: [(MessageClass, &str, &str); 8] = [
    (
        MessageClass::Movement,
        "rate_movement_per_sec",
        "rate_movement_burst",
    ),
    (MessageClass::Chat, "rate_chat_per_sec", "rate_chat_burst"),
    (MessageClass::Combat, "rate_combat_per_sec", "rate_combat_burst"),
    (MessageClass::Gm, "rate_gm_per_sec", "rate_gm_burst"),
    (MessageClass::Items, "rate_items_per_sec", "rate_items_burst"),
    (MessageClass::Social, "rate_social_per_sec", "rate_social_burst"),
    (MessageClass::War, "rate_war_per_sec", "rate_war_burst"),
    (MessageClass::Other, "rate_other_per_sec", "rate_other_burst"),
];

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_connections_per_ip: 5,
            new_connections_per_ip_per_minute: 10,
            max_connections: 2000,
            max_tls_handshakes: 200,
            tls_handshake_timeout: Duration::from_secs(5),
            first_message_timeout: Duration::from_secs(5),
            login_timeout: Duration::from_secs(30),
            ping_interval: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
            outbound_queue_full_timeout: Duration::from_secs(5),
            blocklist_file: None,
            blocklist_poll_interval: Duration::from_secs(5),
            auto_block_violations: 5,
            auto_block_window: Duration::from_secs(600),
            auto_block_duration: Duration::from_secs(600),
            frame_max_pre_login_bytes: cs_proto::DEFAULT_PRE_LOGIN_FRAME_LIMIT,
            frame_max_client_bytes: cs_proto::DEFAULT_CLIENT_FRAME_LIMIT,
            frame_max_server_bytes: cs_proto::DEFAULT_SERVER_FRAME_LIMIT,
            compress_threshold_bytes: u32::try_from(cs_proto::DEFAULT_COMPRESSION_THRESHOLD)
                .unwrap_or(u32::MAX),
            rate_movement_per_sec: 20,
            rate_movement_burst: 40,
            rate_chat_per_sec: 2,
            rate_chat_burst: 5,
            rate_combat_per_sec: 10,
            rate_combat_burst: 20,
            rate_gm_per_sec: 5,
            rate_gm_burst: 5,
            rate_items_per_sec: 10,
            rate_items_burst: 20,
            rate_social_per_sec: 5,
            rate_social_burst: 10,
            rate_war_per_sec: 5,
            rate_war_burst: 10,
            rate_other_per_sec: 30,
            rate_other_burst: 60,
            message_costs: BTreeMap::from([(SYMBOL_UPLOAD_ID, 10)]),
            max_inputs_per_tick: 4,
            chat_duplicate_window: Duration::from_secs(3),
            violation_log_interval: Duration::from_secs(60),
            max_tracked_addresses: 100_000,
            max_auto_blocks: 100_000,
            ipv6_prefix_len: 64,
        }
    }
}

impl LimitsConfig {
    /// The bucket for a message class.
    pub fn rate(&self, class: MessageClass) -> ClassRate {
        let (per_sec, burst) = match class {
            MessageClass::Movement => (self.rate_movement_per_sec, self.rate_movement_burst),
            MessageClass::Chat => (self.rate_chat_per_sec, self.rate_chat_burst),
            MessageClass::Combat => (self.rate_combat_per_sec, self.rate_combat_burst),
            MessageClass::Gm => (self.rate_gm_per_sec, self.rate_gm_burst),
            MessageClass::Items => (self.rate_items_per_sec, self.rate_items_burst),
            MessageClass::Social => (self.rate_social_per_sec, self.rate_social_burst),
            MessageClass::War => (self.rate_war_per_sec, self.rate_war_burst),
            MessageClass::Other => (self.rate_other_per_sec, self.rate_other_burst),
        };
        ClassRate { per_sec, burst }
    }

    /// Reject values that would disable a limit or overflow internal arithmetic.
    pub fn validate(&self) -> Result<(), InvalidLimitsConfig> {
        for (value, name) in [
            (self.max_connections_per_ip, "max_connections_per_ip"),
            (
                self.new_connections_per_ip_per_minute,
                "new_connections_per_ip_per_minute",
            ),
            (self.max_connections, "max_connections"),
            (self.max_tls_handshakes, "max_tls_handshakes"),
            (self.auto_block_violations, "auto_block_violations"),
            (self.frame_max_pre_login_bytes, "frame_max_pre_login_bytes"),
            (self.frame_max_client_bytes, "frame_max_client_bytes"),
            (self.frame_max_server_bytes, "frame_max_server_bytes"),
            (self.max_inputs_per_tick, "max_inputs_per_tick"),
            (self.max_tracked_addresses, "max_tracked_addresses"),
            (self.max_auto_blocks, "max_auto_blocks"),
        ] {
            if value == 0 {
                return Err(InvalidLimitsConfig(name));
            }
        }
        if !(1..=128).contains(&self.ipv6_prefix_len) {
            return Err(InvalidLimitsConfig("ipv6_prefix_len"));
        }
        for (class, rate_name, burst_name) in RATE_KEYS {
            // The flood window keeps one entry per message, so bound it to a small size.
            let rate = self.rate(class);
            if !(1..=MAX_RATE).contains(&rate.per_sec) {
                return Err(InvalidLimitsConfig(rate_name));
            }
            if !(1..=MAX_RATE).contains(&rate.burst) {
                return Err(InvalidLimitsConfig(burst_name));
            }
        }
        // A cost above its class's burst could never be paid. Messages not yet in the
        // catalogue are only bounded by the largest burst.
        let largest_burst = RATE_KEYS
            .iter()
            .map(|&(class, _, _)| self.rate(class).burst)
            .max()
            .unwrap_or(0);
        for (&id, &cost) in &self.message_costs {
            let burst =
                cs_proto::client_message_info(id).map_or(largest_burst, |info| self.rate(info.class).burst);
            if cost == 0 || cost > burst {
                return Err(InvalidLimitsConfig("message_costs"));
            }
        }
        for (duration, name) in [
            (self.tls_handshake_timeout, "tls_handshake_timeout"),
            (self.first_message_timeout, "first_message_timeout"),
            (self.login_timeout, "login_timeout"),
            (self.ping_interval, "ping_interval"),
            (self.idle_timeout, "idle_timeout"),
            (self.outbound_queue_full_timeout, "outbound_queue_full_timeout"),
            (self.blocklist_poll_interval, "blocklist_poll_interval"),
            (self.auto_block_window, "auto_block_window"),
            (self.auto_block_duration, "auto_block_duration"),
            (self.violation_log_interval, "violation_log_interval"),
        ] {
            // Bounded well inside the nanosecond counters used internally.
            if duration.is_zero() || duration > Duration::from_secs(366 * 86_400) {
                return Err(InvalidLimitsConfig(name));
            }
        }
        if self.chat_duplicate_window > Duration::from_secs(366 * 86_400) {
            return Err(InvalidLimitsConfig("chat_duplicate_window"));
        }
        // Each live address holds one table entry, which is never evicted, so the
        // table can only stay within its cap if every live connection fits.
        if self.max_tracked_addresses < self.max_connections {
            return Err(InvalidLimitsConfig("max_tracked_addresses"));
        }
        Ok(())
    }

    /// Copy the transport settings onto a listener: handshake concurrency (LIM-002),
    /// timeouts (LIM-003), frame limits (LIM-010) and the compression threshold.
    /// It does not install the admission check; see [`super::Limits::install`].
    pub fn apply_to(&self, listener: &mut ListenerConfig) {
        listener.max_concurrent_handshakes = usize::try_from(self.max_tls_handshakes).unwrap_or(usize::MAX);
        self.apply_to_connection(&mut listener.connection);
    }

    /// The per-connection part of [`Self::apply_to`]: timeouts (LIM-003), frame limits (LIM-010)
    /// and the compression threshold. A listener without a socket (the in-memory transport)
    /// takes its connection settings from here.
    pub fn apply_to_connection(&self, connection: &mut ConnectionConfig) {
        connection.handshake_timeout = self.tls_handshake_timeout;
        connection.first_message_timeout = self.first_message_timeout;
        connection.authenticated_by = self.login_timeout;
        connection.ping_after = self.ping_interval;
        connection.idle_timeout = self.idle_timeout;
        connection.queue_full_timeout = self.outbound_queue_full_timeout;
        connection.frame_limits = FrameLimits {
            before_login: self.frame_max_pre_login_bytes,
            client_to_server: self.frame_max_client_bytes,
            server_to_client: self.frame_max_server_bytes,
        };
        connection.compression_threshold =
            usize::try_from(self.compress_threshold_bytes).unwrap_or(usize::MAX);
    }
}
