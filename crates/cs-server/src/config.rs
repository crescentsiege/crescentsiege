//! Layered, schema-checked configuration for `cs-server` (ARCH-060 to ARCH-063, SRV-001).
//!
//! All M5 configuration keys are declared once through [`cs_platform::config::Registry`].
//!
//! Multi-world note: `cs_platform::config::Registry` currently supports flat `[section]` tables
//! only and cannot express TOML `[[world]]` array-of-tables. Phase 1 runs a single world per
//! process (40-server.md), so `[world]` is registered as one flat section while [`ServerConfig`]
//! exposes `worlds: Vec<WorldConfig>` so downstream modules remain multi-world ready.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use cs_net::limits::LimitsConfig;
use cs_pack_core::{Channel, Limits as ContentLimits, RealmId};
use cs_platform::config::{self, Config, Key, Kind, LoadOptions, Registry, Source, Value};
use cs_platform::log::LogSettings;
use cs_script::{ScriptConfig, config_keys as script_config_keys};
use cs_storage::{
    AccountNameRule, AccountRules, CharacterRetentionConfig, DEFAULT_MAX_KV_KEY_BYTES,
    DEFAULT_MAX_NAME_BYTES, DEFAULT_MAX_PASSWORD_HASH_BYTES, PasswordHashConfig, PasswordRule, StorageConfig,
    StorageLimits, StorageTaskConfig, WorldId,
};
use thiserror::Error;
use zeroize::Zeroizing;

/// Errors raised while loading or validating `cs-server` configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error(transparent)]
    Platform(#[from] config::Error),
    #[error("configuration validation error: {0}")]
    Validation(String),
}

/// Declares every M5 configuration key for `cs-server` (ARCH-060 to ARCH-063).
pub fn registry() -> Result<Registry, config::Error> {
    let sec = Duration::from_secs;
    let ms = Duration::from_millis;

    Registry::new([
        // --- [login] ---
        Key::new(
            "login",
            "address",
            Kind::String,
            "127.0.0.1",
            "Bind IP address for the login listener (NET-003).",
        ),
        Key::new(
            "login",
            "port",
            Kind::Integer(0..=65_535),
            "15100",
            "TCP port for the login listener. Zero picks an available port (NET-003).",
        ),
        Key::new(
            "login",
            "outbound_capacity",
            Kind::Integer(1..=100_004),
            "128",
            "Maximum queued messages per connection on the login listener (NET-032).",
        ),
        Key::new(
            "login",
            "open_registration",
            Kind::Bool,
            "false",
            "Allow clients to register new accounts over the protocol (ACC-005).",
        ),
        Key::new(
            "accounts",
            "auto_register",
            Kind::Bool,
            "false",
            "Playtest aid: a login with an unknown account name creates the account (ACC-005A). Refused unless every listener is loopback.",
        ),
        Key::new(
            "accounts",
            "hash_reserved",
            Kind::Integer(0..=10_000),
            "16",
            "Password hashing queue slots kept for sources with a successful login in the last 24 h, so a flood from new sources cannot lock out returning players (ACC-003). At most login.hash_queue_capacity.",
        ),
        Key::new(
            "login",
            "registration_per_ip_per_day",
            Kind::Integer(1..=10_000),
            "3",
            "Maximum open-registration attempts admitted to hashing per IP group per UTC day (ACC-005).",
        ),
        Key::new(
            "login",
            "account_name_min_chars",
            Kind::Integer(1..=256),
            "3",
            "Minimum account name length in characters (ACC-001).",
        ),
        Key::new(
            "login",
            "account_name_max_chars",
            Kind::Integer(1..=256),
            "20",
            "Maximum account name length in characters (ACC-001).",
        ),
        Key::new(
            "login",
            "account_name_allow_ascii_letters",
            Kind::Bool,
            "true",
            "Allow ASCII letters A-Z and a-z in account names (ACC-001).",
        ),
        Key::new(
            "login",
            "account_name_allow_ascii_digits",
            Kind::Bool,
            "true",
            "Allow ASCII digits 0-9 in account names (ACC-001).",
        ),
        Key::new(
            "login",
            "account_name_extra_allowed",
            Kind::String,
            "_",
            "Extra individual characters permitted in account names (ACC-001).",
        ),
        Key::new(
            "login",
            "password_min_bytes",
            Kind::Integer(1..=1024),
            "8",
            "Minimum password length in UTF-8 bytes (ACC-001).",
        ),
        Key::new(
            "login",
            "password_max_bytes",
            Kind::Integer(1..=1024),
            "128",
            "Maximum password length in UTF-8 bytes (ACC-001).",
        ),
        Key::new(
            "login",
            "password_require_uppercase",
            Kind::Bool,
            "false",
            "Require at least one uppercase character in passwords (ACC-001).",
        ),
        Key::new(
            "login",
            "password_require_lowercase",
            Kind::Bool,
            "false",
            "Require at least one lowercase character in passwords (ACC-001).",
        ),
        Key::new(
            "login",
            "password_require_digit",
            Kind::Bool,
            "false",
            "Require at least one ASCII digit in passwords (ACC-001).",
        ),
        Key::new(
            "login",
            "password_require_symbol",
            Kind::Bool,
            "false",
            "Require at least one symbol character in passwords (ACC-001).",
        ),
        Key::new(
            "login",
            "argon2_memory_kib",
            Kind::Integer(19_456..=1_048_576),
            "65536",
            "Argon2id memory cost in KiB (default 64 MiB, ACC-002).",
        ),
        Key::new(
            "login",
            "argon2_iterations",
            Kind::Integer(1..=100),
            "3",
            "Argon2id pass count / time cost (ACC-002).",
        ),
        Key::new(
            "login",
            "argon2_parallelism",
            Kind::Integer(1..=64),
            "1",
            "Argon2id parallelism (ACC-002).",
        ),
        Key::new(
            "login",
            "argon2_salt_bytes",
            Kind::Integer(8..=64),
            "16",
            "Argon2id random salt length in bytes (ACC-002).",
        ),
        Key::new(
            "login",
            "hash_threads",
            Kind::Integer(1..=64),
            "2",
            "Bounded blocking thread pool size for password hashing (ACC-003).",
        ),
        Key::new(
            "login",
            "hash_queue_capacity",
            Kind::Integer(1..=10_000),
            "64",
            "Maximum queued login attempts waiting on the hashing pool (ACC-003).",
        ),
        Key::new(
            "login",
            "hash_jobs_per_ip",
            Kind::Integer(1..=10_000),
            "2",
            "Maximum queued and running password jobs per IP group across login and registration (ACC-003).",
        ),
        Key::new(
            "login",
            "ipv6_prefix_len",
            Kind::Integer(0..=128),
            "64",
            "IPv6 prefix length for grouping login and registration limits (ACC-003 to ACC-005).",
        ),
        Key::new(
            "login",
            "account_fail_limit",
            Kind::Integer(1..=1000),
            "5",
            "Failed logins per account before lockout (ACC-004).",
        ),
        Key::new(
            "login",
            "account_fail_window",
            Kind::Duration(sec(1)..=sec(86_400)),
            "5m",
            "Rolling window for per-account login failures (ACC-004).",
        ),
        Key::new(
            "login",
            "account_lockout",
            Kind::Duration(sec(1)..=sec(86_400)),
            "15m",
            "Lockout duration after exceeding per-account login failures (ACC-004).",
        ),
        Key::new(
            "login",
            "ip_fail_limit",
            Kind::Integer(1..=10_000),
            "20",
            "Failed logins per IP address before refusal (ACC-004).",
        ),
        Key::new(
            "login",
            "ip_fail_window",
            Kind::Duration(sec(1)..=sec(86_400)),
            "5m",
            "Rolling window for per-IP login failures (ACC-004).",
        ),
        Key::new(
            "login",
            "ip_lockout",
            Kind::Duration(sec(1)..=sec(86_400)),
            "15m",
            "Refusal duration after exceeding per-IP login failures (ACC-004).",
        ),
        Key::new(
            "login",
            "maintenance",
            Kind::Bool,
            "false",
            "Refuse new connections and logins for maintenance (SES-001, SES-003).",
        ),
        Key::new(
            "login",
            "ticket_lifetime",
            Kind::Duration(sec(1)..=sec(65_535)),
            "30s",
            "Lifetime of a world ticket (SES-006).",
        ),
        Key::new(
            "login",
            "ticket_capacity",
            Kind::Integer(1..=1_000_000),
            "10000",
            "Maximum total in-memory world ticket records (SES-006).",
        ),
        // --- [world] ---
        Key::new(
            "world",
            "id",
            Kind::Integer(0..=65_535),
            "1",
            "Numeric world identifier (SRV-001).",
        ),
        Key::new(
            "world",
            "name",
            Kind::String,
            "World 1",
            "Display name of the world (SRV-001).",
        ),
        Key::new(
            "world",
            "address",
            Kind::String,
            "127.0.0.1",
            "Bind IP address for the world listener (NET-003).",
        ),
        Key::new(
            "world",
            "port",
            Kind::Integer(0..=65_535),
            "15101",
            "TCP port for the world listener (NET-003).",
        ),
        Key::new(
            "world",
            "public_host",
            Kind::String,
            "",
            "Host name or IP address players connect to, sent in the world ticket instead of \
             address, for a world reached through a TCP forwarder or NAT. Empty sends address \
             (SRV-001, SES-006).",
        ),
        Key::new(
            "world",
            "public_port",
            Kind::Integer(0..=65_535),
            "0",
            "TCP port players connect to, sent in the world ticket instead of port, for a world \
             reached through a TCP forwarder or NAT. 0 sends port (SRV-001, SES-006).",
        ),
        Key::new(
            "world",
            "capacity",
            Kind::Integer(1..=9_999),
            "1000",
            "Maximum characters allowed online in the world (SRV-001); players take entity ids \
             1 to 9999 (SVD-012).",
        ),
        Key::new(
            "world",
            "outbound_capacity",
            Kind::Integer(0..=100_004),
            "0",
            "Maximum queued messages per connection on this world listener. Zero allows a full entry snapshot (NET-032).",
        ),
        Key::new(
            "world",
            "save_retry_initial",
            Kind::Duration(ms(1)..=sec(3600)),
            "1s",
            "Initial retry interval after a storage save fails (SRV-011).",
        ),
        Key::new(
            "world",
            "save_retry_max",
            Kind::Duration(ms(1)..=sec(3600)),
            "30s",
            "Maximum retry interval after a storage save fails (SRV-011).",
        ),
        Key::new(
            "world",
            "save_retry_budget",
            Kind::Duration(ms(1)..=sec(3600)),
            "60s",
            "Total time allowed for a required departure save (SRV-011).",
        ),
        Key::new(
            "world",
            "status",
            Kind::Enum(&["open", "locked", "maintenance"]),
            "open",
            "World availability status (SRV-001).",
        ),
        Key::new(
            "world",
            "tick_rate_hz",
            Kind::Integer(1..=120),
            "20",
            "Fixed simulation tick rate in Hz (ARCH-080).",
        ),
        Key::new(
            "world",
            "simulation_seed",
            Kind::Integer(-1..=i64::MAX),
            "-1",
            "Seed for reproducible zone simulation. -1 draws a seed at startup (WLD-024).",
        ),
        Key::new(
            "world",
            "load_timeout",
            Kind::Duration(sec(1)..=sec(3600)),
            "120s",
            "Time allowed for a client to acknowledge a zone load (SES-021).",
        ),
        Key::new(
            "world",
            "save_interval",
            Kind::Duration(sec(1)..=sec(3_600)),
            "60s",
            "Periodic character save interval while online (SRV-011).",
        ),
        // --- [server] (process operations: SRV-003, SRV-030, SRV-031) ---
        Key::new(
            "server",
            "shutdown_countdown",
            Kind::Duration(sec(0)..=sec(3_600)),
            "60s",
            "Countdown announced to connected clients before a graceful shutdown saves and \
             disconnects them; 0s for immediate. A second signal skips the rest (SRV-003).",
        ),
        Key::new(
            "server",
            "shutdown_save_timeout",
            Kind::Duration(sec(1)..=sec(3_600)),
            "120s",
            "Upper bound on saving every online character and closing every connection at \
             shutdown; sessions still running after it are dropped (SRV-003, SRV-011).",
        ),
        Key::new(
            "server",
            "status_interval",
            Kind::Duration(sec(1)..=sec(3_600)),
            "60s",
            "Interval of the status line in the log (SRV-030).",
        ),
        Key::new(
            "server",
            "status_socket",
            Kind::String,
            "run/cs-server.sock",
            "Local status and live admin socket. A relative path set in a file is taken from that \
             file's directory; the default sits in a run/ directory next to the database. The \
             server creates its directory owner-only (0700) and the socket 0600. On Windows the \
             server answers on a local named pipe named after this path instead, and creates \
             nothing at the path. Empty disables it (SRV-031; specs/45 section 4).",
        ),
        Key::new(
            "server",
            "status_socket_timeout",
            Kind::Duration(ms(100)..=sec(600)),
            "10s",
            "Time a status socket client has to send its request line and to read the reply (SRV-031).",
        ),
        Key::new(
            "server",
            "status_command_timeout",
            Kind::Duration(sec(1)..=sec(3_600)),
            "60s",
            "Time a live admin command may run before the socket answers with a time-out (SRV-031).",
        ),
        // --- [tls] ---
        Key::new(
            "tls",
            "cert",
            Kind::Path,
            "server.crt",
            "Path to the TLS certificate chain PEM file (NET-001).",
        ),
        Key::new(
            "tls",
            "key_file",
            Kind::Path,
            "server.key",
            "Path to the TLS private key PEM file (ARCH-063).",
        ),
        #[cfg(feature = "dev-plaintext")]
        Key::new(
            "tls",
            "dev_plaintext",
            Kind::Bool,
            "false",
            "Use plaintext for loopback-only development (NET-001).",
        ),
        // --- [content] ---
        Key::new(
            "content",
            "path",
            Kind::Path,
            "content",
            "Path to the content release cache folder or .release file (SRV-001).",
        ),
        Key::new(
            "content",
            "release_dir",
            Kind::String,
            "",
            "Complete signed release output directory. Uses the realm file's ID, channel and keys (OPS-012).",
        ),
        Key::new(
            "content",
            "realm",
            Kind::String,
            "local",
            "Expected realm ID that the loaded release must match (PKG-040, SRV-004).",
        ),
        Key::new(
            "content",
            "channel",
            Kind::String,
            "live",
            "Release channel name inside a cache folder (PKG-040).",
        ),
        Key::new(
            "content",
            "realm_file",
            Kind::String,
            "",
            "Optional path to a .csrealm file for release signature verification (PKG-041).",
        ),
        Key::new(
            "content",
            "max_asset_bytes",
            Kind::Integer(1..=2_147_483_648),
            "268435456",
            "Largest uncompressed asset in bytes (default 256 MiB, PKG-073).",
        ),
        Key::new(
            "content",
            "max_manifest_bytes",
            Kind::Integer(1..=536_870_912),
            "67108864",
            "Largest uncompressed manifest in bytes (default 64 MiB, PKG-073).",
        ),
        Key::new(
            "content",
            "max_assets_per_package",
            Kind::Integer(1..=10_000_000),
            "1000000",
            "Maximum assets allowed in one package (PKG-073).",
        ),
        Key::new(
            "content",
            "max_packages_per_release",
            Kind::Integer(1..=1024),
            "64",
            "Maximum packages allowed in one release (PKG-073).",
        ),
        // --- [storage] ---
        Key::new(
            "storage",
            "path",
            Kind::Path,
            "server.sqlite",
            "Path to the SQLite database file (ARCH-090).",
        ),
        Key::new(
            "storage",
            "busy_timeout",
            Kind::Duration(ms(1)..=sec(60)),
            "250ms",
            "SQLite busy timeout per lock attempt.",
        ),
        Key::new(
            "storage",
            "queue_capacity",
            Kind::Integer(1..=1_000_000),
            "1024",
            "Bounded inbound queue capacity for the storage task (ARCH-081).",
        ),
        Key::new(
            "storage",
            "max_pending_retries",
            Kind::Integer(0..=1_000_000),
            "256",
            "Maximum pending write retries plus per-key waiters before backpressure.",
        ),
        Key::new(
            "storage",
            "max_write_retries",
            Kind::Integer(0..=100),
            "3",
            "Retry attempts after a transient storage write failure (SRV-011).",
        ),
        Key::new(
            "storage",
            "initial_retry_backoff",
            Kind::Duration(ms(1)..=sec(60)),
            "50ms",
            "Initial backoff before retrying a failed storage write (SRV-011).",
        ),
        Key::new(
            "storage",
            "max_retry_backoff",
            Kind::Duration(ms(1)..=sec(300)),
            "2s",
            "Maximum backoff between storage write retries (SRV-011).",
        ),
        Key::new(
            "storage",
            "max_kv_value_bytes",
            Kind::Integer(1..=16_777_216),
            "65536",
            "Maximum byte length for key-value table entries.",
        ),
        Key::new(
            "storage",
            "max_ban_reason_bytes",
            Kind::Integer(1..=65_536),
            "1024",
            "Maximum byte length for account ban reasons.",
        ),
        // --- [limits] (spec 45) ---
        Key::new(
            "limits",
            "max_connections_per_ip",
            Kind::Integer(1..=10_000),
            "5",
            "Maximum concurrent connections per IP address (LIM-001).",
        ),
        Key::new(
            "limits",
            "new_connections_per_ip_per_minute",
            Kind::Integer(1..=10_000),
            "10",
            "Maximum new connections per IP address per minute (LIM-001).",
        ),
        Key::new(
            "limits",
            "max_connections",
            Kind::Integer(1..=1_000_000),
            "2000",
            "Maximum concurrent connections server-wide (LIM-002).",
        ),
        Key::new(
            "limits",
            "max_tls_handshakes",
            Kind::Integer(1..=100_000),
            "200",
            "Maximum concurrent TLS handshakes server-wide (LIM-002).",
        ),
        Key::new(
            "limits",
            "tls_handshake_timeout",
            Kind::Duration(sec(1)..=sec(300)),
            "5s",
            "Maximum duration for a TLS handshake (LIM-003, NET-031).",
        ),
        Key::new(
            "limits",
            "first_message_timeout",
            Kind::Duration(sec(1)..=sec(300)),
            "5s",
            "Timeout for the first message after TLS handshake (LIM-003, NET-031).",
        ),
        Key::new(
            "limits",
            "login_timeout",
            Kind::Duration(sec(1)..=sec(600)),
            "30s",
            "Maximum time to complete login after connecting (LIM-003, NET-031).",
        ),
        Key::new(
            "limits",
            "ping_interval",
            Kind::Duration(sec(1)..=sec(600)),
            "10s",
            "Idle send interval before sending a Ping message (NET-030).",
        ),
        Key::new(
            "limits",
            "idle_timeout",
            Kind::Duration(sec(1)..=sec(3_600)),
            "30s",
            "Time without receiving any message before closing a connection (NET-030).",
        ),
        Key::new(
            "limits",
            "outbound_queue_full_timeout",
            Kind::Duration(sec(1)..=sec(300)),
            "5s",
            "Time a connection's outbound queue may stay full before disconnect (NET-032).",
        ),
        Key::new(
            "limits",
            "blocklist_file",
            Kind::String,
            "",
            "Optional path to a file of blocked IPs and CIDR ranges (LIM-004).",
        ),
        Key::new(
            "limits",
            "blocklist_poll_interval",
            Kind::Duration(ms(1)..=sec(366 * 86_400)),
            "5s",
            "Interval between checks for changes to the block list file (LIM-004).",
        ),
        Key::new(
            "limits",
            "auto_block_violations",
            Kind::Integer(1..=10_000),
            "5",
            "Limit violations within the window that trigger an automatic IP block (LIM-004).",
        ),
        Key::new(
            "limits",
            "auto_block_window",
            Kind::Duration(sec(1)..=sec(86_400)),
            "10m",
            "Window for counting repeated limit violations per IP (LIM-004).",
        ),
        Key::new(
            "limits",
            "auto_block_duration",
            Kind::Duration(sec(1)..=sec(86_400)),
            "10m",
            "Duration of an automatic IP block (LIM-004).",
        ),
        Key::new(
            "limits",
            "frame_max_pre_login_bytes",
            Kind::Integer(256..=1_048_576),
            "4096",
            "Maximum frame size in bytes before login (4 KiB, LIM-010, NET-011).",
        ),
        Key::new(
            "limits",
            "frame_max_client_bytes",
            Kind::Integer(256..=16_777_216),
            "65536",
            "Maximum client-to-server frame size after login (64 KiB, LIM-010, NET-011).",
        ),
        Key::new(
            "limits",
            "frame_max_server_bytes",
            Kind::Integer(256..=67_108_864),
            "1048576",
            "Maximum server-to-client frame size after login (1 MiB, LIM-010, NET-011).",
        ),
        Key::new(
            "limits",
            "compress_threshold_bytes",
            Kind::Integer(64..=16_777_216),
            "1024",
            "Minimum server-to-client body size to compress (1 KiB, NET-012).",
        ),
        Key::new(
            "limits",
            "rate_movement_per_sec",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "20",
            "Token bucket refill rate per second for movement messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_movement_burst",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "40",
            "Token bucket burst capacity for movement messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "chat_rate",
            Kind::Integer(0..=i64::from(cs_net::limits::MAX_RATE)),
            "2",
            "Token bucket refill rate per second for chat messages; 0 turns the chat bucket off (LIM-011, Q-1402).",
        ),
        Key::new(
            "limits",
            "chat_burst",
            Kind::Integer(0..=i64::from(cs_net::limits::MAX_RATE)),
            "5",
            "Token bucket burst capacity for chat messages; 0 turns the chat bucket off (LIM-011, Q-1402).",
        ),
        Key::new(
            "limits",
            "rate_combat_per_sec",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "10",
            "Token bucket refill rate per second for combat messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_combat_burst",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "20",
            "Token bucket burst capacity for combat messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_gm_per_sec",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "5",
            "Token bucket refill rate per second for GM command messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_gm_burst",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "5",
            "Token bucket burst capacity for GM command messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_items_per_sec",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "10",
            "Token bucket refill rate per second for item messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_items_burst",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "20",
            "Token bucket burst capacity for item messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_social_per_sec",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "5",
            "Token bucket refill rate per second for social messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_social_burst",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "10",
            "Token bucket burst capacity for social messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_war_per_sec",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "5",
            "Token bucket refill rate per second for war messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_war_burst",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "10",
            "Token bucket burst capacity for war messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_other_per_sec",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "30",
            "Token bucket refill rate per second for other messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "rate_other_burst",
            Kind::Integer(1..=i64::from(cs_net::limits::MAX_RATE)),
            "60",
            "Token bucket burst capacity for other messages (LIM-011).",
        ),
        Key::new(
            "limits",
            "message_costs",
            Kind::Strings,
            r#"["0x0B42=5"]"#,
            "Token costs as ID=cost strings. IDs are decimal or 0x-prefixed, and unlisted IDs cost 1 (LIM-011).",
        ),
        Key::new(
            "limits",
            "max_inputs_per_tick",
            Kind::Integer(1..=1000),
            "4",
            "Maximum player inputs applied per simulation tick (LIM-012, ARCH-082).",
        ),
        Key::new(
            "limits",
            "chat_duplicate_window",
            Kind::Duration(sec(0)..=sec(60)),
            "3s",
            "Window during which duplicate chat messages are dropped; 0 turns the check off (LIM-013, Q-1402).",
        ),
        Key::new(
            "limits",
            "violation_log_interval",
            Kind::Duration(sec(1)..=sec(3_600)),
            "60s",
            "Minimum interval between limit-violation log lines per IP (LIM-020).",
        ),
        Key::new(
            "limits",
            "max_tracked_addresses",
            Kind::Integer(1..=i64::from(u32::MAX)),
            "100000",
            "Maximum tracked addresses, at least max_connections (LIM-001, LIM-020).",
        ),
        Key::new(
            "limits",
            "max_auto_blocks",
            Kind::Integer(1..=i64::from(u32::MAX)),
            "100000",
            "Maximum simultaneous automatic blocks (LIM-004).",
        ),
        Key::new(
            "limits",
            "ipv6_prefix_len",
            Kind::Integer(1..=128),
            "64",
            "IPv6 prefix length used for connection limits and automatic blocks (LIM-001, LIM-004).",
        ),
        // --- [proxy] ---
        Key::new(
            "proxy",
            "trusted_addresses",
            Kind::Strings,
            "[]",
            "IP addresses expected to send a PROXY v2 header on any listener (NET-005).",
        ),
        // --- [war] ---
        Key::new(
            "war",
            "utc_offset_minutes",
            Kind::Integer(-720..=840),
            "0",
            "Realm offset from UTC for war schedules (WAR-113).",
        ),
        Key::new(
            "war",
            "schedule",
            Kind::Table,
            "{}",
            "Recurring realm-time wars in the entries array (WAR-113).",
        ),
        Key::new(
            "war",
            "siege",
            Kind::Table,
            "{}",
            "Weekly registration and start times by castle ID (WAR-101).",
        ),
        Key::new(
            "war",
            "election",
            Kind::Table,
            "{}",
            "Ruler election schedule in realm time (WAR-091).",
        ),
        // --- [log] ---
        Key::new(
            "log",
            "level",
            Kind::Enum(&["error", "warn", "info", "debug", "trace"]),
            "info",
            "Base log level (ARCH-120).",
        ),
        Key::new(
            "log",
            "filter",
            Kind::String,
            "",
            "Optional per-module tracing filter directives in EnvFilter syntax (ARCH-120).",
        ),
        Key::new(
            "log",
            "console",
            Kind::Bool,
            "true",
            "Write formatted logs to stderr.",
        ),
        Key::new(
            "log",
            "dir",
            Kind::String,
            "",
            "Optional directory for size- and count-rotated log files; empty disables file logs (ARCH-120).",
        ),
        Key::new(
            "log",
            "file_prefix",
            Kind::String,
            "cs-server",
            "File name prefix for rotated log files (PLAT-033).",
        ),
        Key::new(
            "log",
            "max_file_mib",
            Kind::Integer(1..=1024),
            "10",
            "Maximum size of each log file in MiB before rotation (ARCH-120).",
        ),
        Key::new(
            "log",
            "max_files",
            Kind::Integer(1..=100),
            "5",
            "Maximum number of log files to retain across sessions (ARCH-120).",
        ),
        Key::new(
            "log",
            "queue_lines",
            Kind::Integer(256..=1_048_576),
            "65536",
            "Log lines waiting for the log writer thread; when it is full new lines are dropped and counted, so no \
             zone or connection task ever waits for the log file (SRV-010, ARCH-120).",
        ),
        Key::new(
            "log",
            "audit_queue_lines",
            Kind::Integer(256..=1_048_576),
            "4096",
            "Audit lines (GM, account, character and operator commands) waiting for the log writer thread; when \
             it is full the logging task waits, so none is dropped (SRV-010, ARCH-123, Q-1682).",
        ),
        Key::new(
            "log",
            "audit_days",
            Kind::Integer(1..=36_500),
            "365",
            "Days the <file_prefix>-audit files keep audit lines, whatever their size; older files are deleted at \
             start-up and daily (OPS-033).",
        ),
    ].into_iter().chain(script_config_keys()))
}

/// World availability status (SRV-001): the configured one at start, changed live by
/// `cs-server world status` (SRV-031) until the next restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum WorldStatus {
    Open,
    Locked,
    Maintenance,
}

impl WorldStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Locked => "locked",
            Self::Maintenance => "maintenance",
        }
    }
}

/// Secret bytes that redact in `Debug`/`Display` and zeroize on drop (ARCH-063, ARCH-123).
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedBytes(Zeroizing<Vec<u8>>);

impl RedactedBytes {
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }

    #[must_use]
    pub fn expose_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for RedactedBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl fmt::Display for RedactedBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Typed `[login]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginConfig {
    pub address: String,
    pub port: u16,
    pub outbound_capacity: usize,
    pub maintenance: bool,
    pub ticket_lifetime: Duration,
    pub ticket_capacity: usize,
    pub open_registration: bool,
    /// ACC-005A: a login with an unknown account name creates it (loopback-only playtests).
    pub auto_register: bool,
    pub registration_per_ip_per_day: u32,
    pub account_rules: AccountRules,
    pub password_hash: PasswordHashConfig,
    pub hash_threads: usize,
    pub hash_queue_capacity: usize,
    /// ACC-003: queue slots only sources with a successful login in the last 24 h may take.
    pub hash_reserved: usize,
    pub hash_jobs_per_ip: usize,
    pub ipv6_prefix_len: u16,
    pub account_fail_limit: u32,
    pub account_fail_window: Duration,
    pub account_lockout: Duration,
    pub ip_fail_limit: u32,
    pub ip_fail_window: Duration,
    pub ip_lockout: Duration,
}

/// Timings for character save retries after the storage worker's own retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveRetryConfig {
    pub initial: Duration,
    pub max: Duration,
    pub budget: Duration,
}

/// Typed `[world]` settings for one configured world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldConfig {
    pub id: WorldId,
    pub name: String,
    pub address: String,
    pub port: u16,
    /// Host name or IP address sent in `WorldTicket` instead of `address` (Q-1658).
    pub public_host: Option<String>,
    /// Port sent in `WorldTicket` instead of `port` (Q-1658).
    pub public_port: Option<u16>,
    pub capacity: u32,
    pub outbound_capacity: usize,
    pub save_retry: SaveRetryConfig,
    pub status: WorldStatus,
    pub tick_rate_hz: u16,
    pub simulation_seed: Option<u64>,
    pub save_interval: Duration,
    pub load_timeout: Duration,
}

impl WorldConfig {
    /// The host players are sent to in `WorldTicket`: `public_host` when set, else the bind address (SES-006).
    pub fn ticket_host(&self) -> &str {
        self.public_host.as_deref().unwrap_or(&self.address)
    }

    /// The port players are sent to in `WorldTicket`: `public_port` when set, else the bind port (SES-006).
    pub fn ticket_port(&self) -> u16 {
        self.public_port.unwrap_or(self.port)
    }
}

/// Typed `[tls]` settings (ARCH-063).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsConfig {
    pub cert_path: PathBuf,
    pub key_file: PathBuf,
    #[cfg(feature = "dev-plaintext")]
    pub dev_plaintext: bool,
}

impl TlsConfig {
    /// Reads the TLS key for server startup without exposing its bytes in diagnostics.
    pub fn read_key(&self) -> io::Result<RedactedBytes> {
        fs::read(&self.key_file).map(RedactedBytes::new)
    }
}

/// Typed `[content]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentConfig {
    pub path: PathBuf,
    pub release_dir: Option<PathBuf>,
    pub realm: RealmId,
    pub channel: Channel,
    pub realm_file: Option<PathBuf>,
    pub limits: ContentLimits,
    pub script: ScriptConfig,
}

/// Typed `[storage]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageSectionConfig {
    pub path: PathBuf,
    pub busy_timeout: Duration,
    pub task: StorageTaskConfig,
    pub limits: StorageLimits,
}

/// Typed `[log]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogConfig {
    pub level: String,
    pub filter: Option<String>,
    pub console: bool,
    pub dir: Option<PathBuf>,
    pub file_prefix: String,
    pub max_file_mib: u64,
    pub max_files: usize,
    /// Lines the log writer thread's queue holds ([`DEFAULT_LOG_QUEUE_LINES`] by default). Every
    /// thread hands its lines to the queue and none waits for the file or the console; a full
    /// queue drops lines and counts them (SRV-010, ARCH-120).
    pub queue_lines: usize,
    /// Lines the audit queue holds ([`DEFAULT_AUDIT_QUEUE_LINES`] by default): a full one makes
    /// the logging thread wait, so audit lines are never dropped (Q-1682, ARCH-123).
    pub audit_queue_lines: usize,
    /// Days the `<file_prefix>-audit` files are kept, whatever their size (OPS-033).
    pub audit_days: u32,
}

impl LogConfig {
    /// Converts these settings into [`cs_platform::log::LogSettings`].
    #[must_use]
    pub fn to_platform(&self) -> LogSettings {
        LogSettings {
            level: self.level.clone(),
            filter: self.filter.clone(),
            console: self.console,
            file_dir: self.dir.clone(),
            file_prefix: self.file_prefix.clone(),
            max_file_bytes: self.max_file_mib.saturating_mul(1024 * 1024),
            max_files: self.max_files,
            queue_lines: self.queue_lines,
            ..LogSettings::default()
        }
    }

    /// The audit log of this configuration (OPS-033): its queue, and with `dir` set its files,
    /// `<file_prefix>-audit`, shared by the server and the administrative commands.
    #[must_use]
    pub fn audit(&self) -> crate::logging::AuditSettings {
        crate::logging::AuditSettings {
            queue_lines: self.audit_queue_lines,
            files: self.dir.clone().map(|dir| crate::logging::AuditFiles {
                dir,
                prefix: format!("{}{AUDIT_LOG_SUFFIX}", self.file_prefix),
                max_file_bytes: self.max_file_mib.saturating_mul(1024 * 1024),
                days: self.audit_days,
            }),
        }
    }

    /// The settings of an administrative command's own process (`cs-server account`,
    /// `character`, `clan`, `mail`, `mall`, `migrate`, `check-content`): the server's, with
    /// `-admin` after the file prefix. Its files rotate and count against `max_files` on their
    /// own, so a run of commands never deletes the server's log files (ARCH-120).
    #[must_use]
    pub fn to_platform_for_admin(&self) -> LogSettings {
        LogSettings {
            file_prefix: format!("{}{ADMIN_LOG_SUFFIX}", self.file_prefix),
            ..self.to_platform()
        }
    }
}

/// What an administrative command's log file prefix adds to `[log] file_prefix` (ARCH-120).
pub const ADMIN_LOG_SUFFIX: &str = "-admin";

/// What the audit files' prefix adds to `[log] file_prefix` (OPS-033).
pub const AUDIT_LOG_SUFFIX: &str = "-audit";

/// The default `[log] audit_days` (OPS-033).
pub const DEFAULT_AUDIT_DAYS: u32 = 365;

/// The default `[log] queue_lines`: eight times the client's queue
/// ([`cs_platform::log::DEFAULT_LOG_QUEUE_LINES`]). A server logs for many players at once: a
/// mass disconnect or a burst of refused logins writes a few lines per connection, and the queue
/// should ride out a log disk that stalls for seconds (3.3 s was seen) without dropping them.
/// At a typical 200 bytes a line a full queue holds about 13 MiB.
pub const DEFAULT_LOG_QUEUE_LINES: usize = 65_536;
const _: () = assert!(DEFAULT_LOG_QUEUE_LINES >= cs_platform::log::DEFAULT_LOG_QUEUE_LINES);

/// The default `[log] audit_queue_lines` (Q-1682). Audit lines come one per operator or GM
/// command, so 4,096 rides out a long stall of the log disk before a command waits.
pub const DEFAULT_AUDIT_QUEUE_LINES: usize = 4_096;

/// `[server]`: process operations (SRV-003, SRV-030, SRV-031).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSection {
    /// Countdown announced before a graceful shutdown; zero for immediate (SRV-003).
    pub shutdown_countdown: Duration,
    /// Bound on the final saves and disconnects at shutdown (SRV-003, SRV-011).
    pub shutdown_save_timeout: Duration,
    /// Interval of the status log line (SRV-030).
    pub status_interval: Duration,
    /// Path of the local status socket, `None` when disabled (SRV-031).
    pub status_socket: Option<PathBuf>,
    /// The socket is the default one next to the database, so it moves with
    /// [`ServerConfig::set_storage_path`].
    pub status_socket_follows_storage: bool,
    /// Per-request I/O time-out on the status socket (SRV-031).
    pub status_socket_timeout: Duration,
    /// Time a live admin command may take (SRV-031).
    pub status_command_timeout: Duration,
}

pub use crate::war::{ElectionSchedule, Schedule as WarSchedule, Settings as WarSettings, SiegeSchedule};

/// Validated, typed configuration for `cs-server`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub war: WarSettings,
    pub login: LoginConfig,
    pub worlds: Vec<WorldConfig>,
    pub server: ServerSection,
    pub tls: TlsConfig,
    pub content: ContentConfig,
    pub storage: StorageSectionConfig,
    pub limits: LimitsConfig,
    /// LIM-011: whether the chat class has a token bucket. `[limits] chat_rate` = 0 turns it off
    /// (Q-1402): chat messages then skip the bucket and its flood count, and the chat rate fields of
    /// `limits` hold only valid placeholders.
    pub chat_bucket: bool,
    /// TCP peers required to send a PROXY v2 header on each listener (NET-005).
    pub trusted_proxies: Vec<IpAddr>,
    pub log: LogConfig,
    /// The operator extensions this server supports (specs/33 VER-007). No configuration file
    /// entry declares them: an operator's build registers them in code before starting the server.
    pub extensions: crate::extensions::ExtensionRegistry,
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub manual_zone_ticks_for_test: bool,
    /// Under manual zone ticks, each manual tick's boundary is Tokio's clock when it runs, and a
    /// request arrives as far into its tick as that clock has moved since, for a test that runs
    /// manual ticks on a paused clock at the tick period (WLD-080, Q-2553): without it a request
    /// between manual ticks arrives on the boundary unless the test sets its offset.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub clocked_manual_zone_ticks_for_test: bool,
    /// The world war tick (`war::TICK`) runs only when a test calls
    /// [`crate::server::Harness::war_tick`], not on Tokio's clock.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub manual_war_ticks_for_test: bool,
    /// Under [`crate::server::Harness`], keeps the war tick on its background interval instead of
    /// [`crate::server::Harness::war_tick`], for tests of when that interval first runs (ARCH-112).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub background_war_ticks_for_test: bool,
    /// Under [`crate::server::Harness`], keeps the zones' ticks and their fires between ticks on
    /// Tokio's clock instead of the harness's manual ticks, for tests on a paused clock of what a
    /// zone's own timers do (SKS-034, Q-2553).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub background_zone_ticks_for_test: bool,
    /// The time source of the connection and message limits (LIM-011); the system clock when unset.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub limits_clock_for_test: LimitsClockForTest,
    /// The UTC clock of quest times (`started_at`, `completed_at`, repeat cooldowns); the system
    /// clock when unset. The harness sets its storage clock.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub quest_clock_for_test: QuestClockForTest,
    /// Advertise this minor in `HelloOk` instead of the schema's, so a test can stand for a newer
    /// server (T-VER-01). Sessions still negotiate the lower minor (VER-004).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub protocol_minor_for_test: Option<u16>,
}

/// A manual time source for the limits in tests. Two settings are equal when both are set or both
/// are unset: a clock has no other identity a configuration could compare.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct LimitsClockForTest(pub Option<cs_net::limits::ManualClock>);

#[cfg(feature = "test-hooks")]
impl PartialEq for LimitsClockForTest {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

#[cfg(feature = "test-hooks")]
impl Eq for LimitsClockForTest {}

/// A manual UTC clock for quest times in tests, compared as [`LimitsClockForTest`] is.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct QuestClockForTest(pub Option<cs_storage::ManualClock>);

#[cfg(feature = "test-hooks")]
impl PartialEq for QuestClockForTest {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

#[cfg(feature = "test-hooks")]
impl Eq for QuestClockForTest {}

impl ServerConfig {
    /// Loads and validates configuration from optional TOML file, process environment, and `--set` overrides.
    pub fn load(file: Option<&Path>, overrides: &[&OsStr]) -> Result<Self, ConfigError> {
        Self::from_config(&Self::load_raw(file, overrides)?)
    }

    /// Loads configuration for `check-content`, which reports schedule errors with release problems.
    pub fn load_for_content_check(file: &Path, overrides: &[&OsStr]) -> Result<Self, ConfigError> {
        Self::from_config_for_content_check(&Self::load_raw(Some(file), overrides)?)
    }

    fn load_raw(file: Option<&Path>, overrides: &[&OsStr]) -> Result<Config, ConfigError> {
        let reg = registry()?;
        let options = LoadOptions {
            file,
            ..LoadOptions::default()
        };
        reg.load(options, overrides).map_err(moved_key)
    }

    /// Loads and validates configuration with an injected environment map (for deterministic tests).
    pub fn load_with_env(
        file: Option<&Path>,
        environment: &BTreeMap<OsString, OsString>,
        overrides: &[&OsStr],
    ) -> Result<Self, ConfigError> {
        let reg = registry()?;
        let options = LoadOptions {
            file,
            ..LoadOptions::default()
        };
        let raw = reg
            .load_with_env(options, environment, overrides)
            .map_err(moved_key)?;
        Self::from_config(&raw)
    }

    /// Extracts typed server configuration from a validated platform [`Config`].
    pub fn from_config(cfg: &Config) -> Result<Self, ConfigError> {
        let config = Self::from_config_for_content_check(cfg)?;
        config.check_war_config()?;
        Ok(config)
    }

    fn from_config_for_content_check(cfg: &Config) -> Result<Self, ConfigError> {
        let login = LoginConfig {
            address: get_non_empty_string(cfg, "login.address")?,
            port: get_u16(cfg, "login.port")?,
            outbound_capacity: get_usize(cfg, "login.outbound_capacity")?,
            maintenance: get_bool(cfg, "login.maintenance")?,
            ticket_lifetime: get_duration(cfg, "login.ticket_lifetime")?,
            ticket_capacity: get_usize(cfg, "login.ticket_capacity")?,
            open_registration: get_bool(cfg, "login.open_registration")?,
            auto_register: get_bool(cfg, "accounts.auto_register")?,
            registration_per_ip_per_day: get_u32(cfg, "login.registration_per_ip_per_day")?,
            account_rules: AccountRules {
                name: AccountNameRule {
                    min_chars: get_usize(cfg, "login.account_name_min_chars")?,
                    max_chars: get_usize(cfg, "login.account_name_max_chars")?,
                    allow_ascii_letters: get_bool(cfg, "login.account_name_allow_ascii_letters")?,
                    allow_ascii_digits: get_bool(cfg, "login.account_name_allow_ascii_digits")?,
                    extra_allowed: get_string(cfg, "login.account_name_extra_allowed")?,
                },
                password: PasswordRule {
                    min_bytes: get_usize(cfg, "login.password_min_bytes")?,
                    max_bytes: get_usize(cfg, "login.password_max_bytes")?,
                    require_uppercase: get_bool(cfg, "login.password_require_uppercase")?,
                    require_lowercase: get_bool(cfg, "login.password_require_lowercase")?,
                    require_digit: get_bool(cfg, "login.password_require_digit")?,
                    require_symbol: get_bool(cfg, "login.password_require_symbol")?,
                },
            },
            password_hash: PasswordHashConfig {
                memory_kib: get_u32(cfg, "login.argon2_memory_kib")?,
                iterations: get_u32(cfg, "login.argon2_iterations")?,
                parallelism: get_u32(cfg, "login.argon2_parallelism")?,
                salt_len: get_usize(cfg, "login.argon2_salt_bytes")?,
                ..PasswordHashConfig::default()
            },
            hash_threads: get_usize(cfg, "login.hash_threads")?,
            hash_queue_capacity: get_usize(cfg, "login.hash_queue_capacity")?,
            hash_reserved: get_usize(cfg, "accounts.hash_reserved")?,
            hash_jobs_per_ip: get_usize(cfg, "login.hash_jobs_per_ip")?,
            ipv6_prefix_len: get_u16(cfg, "login.ipv6_prefix_len")?,
            account_fail_limit: get_u32(cfg, "login.account_fail_limit")?,
            account_fail_window: get_duration(cfg, "login.account_fail_window")?,
            account_lockout: get_duration(cfg, "login.account_lockout")?,
            ip_fail_limit: get_u32(cfg, "login.ip_fail_limit")?,
            ip_fail_window: get_duration(cfg, "login.ip_fail_window")?,
            ip_lockout: get_duration(cfg, "login.ip_lockout")?,
        };

        let status = match get_enum(cfg, "world.status")? {
            "open" => WorldStatus::Open,
            "locked" => WorldStatus::Locked,
            "maintenance" => WorldStatus::Maintenance,
            other => {
                return Err(ConfigError::Validation(format!(
                    "unexpected world.status {other:?}"
                )));
            }
        };
        let world = WorldConfig {
            id: get_u16(cfg, "world.id")?,
            name: get_non_empty_string(cfg, "world.name")?,
            address: get_non_empty_string(cfg, "world.address")?,
            port: get_u16(cfg, "world.port")?,
            public_host: get_public_host(cfg)?,
            public_port: Some(get_u16(cfg, "world.public_port")?).filter(|&port| port != 0),
            capacity: get_u32(cfg, "world.capacity")?,
            outbound_capacity: get_usize(cfg, "world.outbound_capacity")?,
            save_retry: SaveRetryConfig {
                initial: get_duration(cfg, "world.save_retry_initial")?,
                max: get_duration(cfg, "world.save_retry_max")?,
                budget: get_duration(cfg, "world.save_retry_budget")?,
            },
            status,
            tick_rate_hz: get_u16(cfg, "world.tick_rate_hz")?,
            simulation_seed: u64::try_from(get_i64(cfg, "world.simulation_seed")?).ok(),
            save_interval: get_duration(cfg, "world.save_interval")?,
            load_timeout: get_duration(cfg, "world.load_timeout")?,
        };

        let tls = TlsConfig {
            cert_path: get_tls_path(cfg, "tls.cert")?,
            key_file: get_tls_path(cfg, "tls.key_file")?,
            #[cfg(feature = "dev-plaintext")]
            dev_plaintext: get_bool(cfg, "tls.dev_plaintext")?,
        };

        let realm_str = get_string(cfg, "content.realm")?;
        let realm: RealmId = realm_str
            .parse()
            .map_err(|err| ConfigError::Validation(format!("content.realm {realm_str:?}: {err}")))?;
        let channel_str = get_string(cfg, "content.channel")?;
        let channel: Channel = channel_str
            .parse()
            .map_err(|err| ConfigError::Validation(format!("content.channel {channel_str:?}: {err}")))?;
        let realm_file = get_optional_resolved_path(cfg, "content.realm_file")?;
        let release_dir = get_optional_resolved_path(cfg, "content.release_dir")?;
        if release_dir.is_some() && realm_file.is_none() {
            return Err(ConfigError::Validation(
                "content.release_dir requires content.realm_file (OPS-012)".to_owned(),
            ));
        }
        let content = ContentConfig {
            path: get_resolved_path(cfg, "content.path")?,
            release_dir,
            realm,
            channel,
            realm_file,
            script: ScriptConfig::from_config(cfg)
                .map_err(|error| ConfigError::Validation(error.to_string()))?,
            limits: ContentLimits {
                max_asset_size: get_u64(cfg, "content.max_asset_bytes")?,
                max_manifest_size: get_u64(cfg, "content.max_manifest_bytes")?,
                max_assets_per_package: get_usize(cfg, "content.max_assets_per_package")?,
                max_packages_per_release: get_usize(cfg, "content.max_packages_per_release")?,
            },
        };

        let storage = StorageSectionConfig {
            path: get_resolved_path(cfg, "storage.path")?,
            busy_timeout: get_duration(cfg, "storage.busy_timeout")?,
            task: StorageTaskConfig {
                queue_capacity: get_usize(cfg, "storage.queue_capacity")?,
                max_pending_retries: get_usize(cfg, "storage.max_pending_retries")?,
                max_write_retries: get_u32(cfg, "storage.max_write_retries")?,
                initial_retry_backoff: get_duration(cfg, "storage.initial_retry_backoff")?,
                max_retry_backoff: get_duration(cfg, "storage.max_retry_backoff")?,
            },
            limits: StorageLimits {
                max_name_bytes: DEFAULT_MAX_NAME_BYTES,
                max_password_hash_bytes: DEFAULT_MAX_PASSWORD_HASH_BYTES,
                max_kv_key_bytes: DEFAULT_MAX_KV_KEY_BYTES,
                max_kv_value_bytes: get_usize(cfg, "storage.max_kv_value_bytes")?,
                max_ban_reason_bytes: get_usize(cfg, "storage.max_ban_reason_bytes")?,
            },
        };

        let chat_bucket = chat_bucket(cfg)?;
        let limits = LimitsConfig {
            max_connections_per_ip: get_u32(cfg, "limits.max_connections_per_ip")?,
            new_connections_per_ip_per_minute: get_u32(cfg, "limits.new_connections_per_ip_per_minute")?,
            max_connections: get_u32(cfg, "limits.max_connections")?,
            max_tls_handshakes: get_u32(cfg, "limits.max_tls_handshakes")?,
            tls_handshake_timeout: get_duration(cfg, "limits.tls_handshake_timeout")?,
            first_message_timeout: get_duration(cfg, "limits.first_message_timeout")?,
            login_timeout: get_duration(cfg, "limits.login_timeout")?,
            ping_interval: get_duration(cfg, "limits.ping_interval")?,
            idle_timeout: get_duration(cfg, "limits.idle_timeout")?,
            outbound_queue_full_timeout: get_duration(cfg, "limits.outbound_queue_full_timeout")?,
            blocklist_file: get_optional_resolved_path(cfg, "limits.blocklist_file")?,
            blocklist_poll_interval: get_duration(cfg, "limits.blocklist_poll_interval")?,
            auto_block_violations: get_u32(cfg, "limits.auto_block_violations")?,
            auto_block_window: get_duration(cfg, "limits.auto_block_window")?,
            auto_block_duration: get_duration(cfg, "limits.auto_block_duration")?,
            frame_max_pre_login_bytes: get_u32(cfg, "limits.frame_max_pre_login_bytes")?,
            frame_max_client_bytes: get_u32(cfg, "limits.frame_max_client_bytes")?,
            frame_max_server_bytes: get_u32(cfg, "limits.frame_max_server_bytes")?,
            compress_threshold_bytes: get_u32(cfg, "limits.compress_threshold_bytes")?,
            rate_movement_per_sec: get_u32(cfg, "limits.rate_movement_per_sec")?,
            rate_movement_burst: get_u32(cfg, "limits.rate_movement_burst")?,
            rate_chat_per_sec: chat_bucket.map_or(cs_net::limits::MAX_RATE, |(rate, _)| rate),
            rate_chat_burst: chat_bucket.map_or(cs_net::limits::MAX_RATE, |(_, burst)| burst),
            rate_combat_per_sec: get_u32(cfg, "limits.rate_combat_per_sec")?,
            rate_combat_burst: get_u32(cfg, "limits.rate_combat_burst")?,
            rate_gm_per_sec: get_u32(cfg, "limits.rate_gm_per_sec")?,
            rate_gm_burst: get_u32(cfg, "limits.rate_gm_burst")?,
            rate_items_per_sec: get_u32(cfg, "limits.rate_items_per_sec")?,
            rate_items_burst: get_u32(cfg, "limits.rate_items_burst")?,
            rate_social_per_sec: get_u32(cfg, "limits.rate_social_per_sec")?,
            rate_social_burst: get_u32(cfg, "limits.rate_social_burst")?,
            rate_war_per_sec: get_u32(cfg, "limits.rate_war_per_sec")?,
            rate_war_burst: get_u32(cfg, "limits.rate_war_burst")?,
            rate_other_per_sec: get_u32(cfg, "limits.rate_other_per_sec")?,
            rate_other_burst: get_u32(cfg, "limits.rate_other_burst")?,
            message_costs: get_message_costs(cfg)?,
            max_inputs_per_tick: get_u32(cfg, "limits.max_inputs_per_tick")?,
            chat_duplicate_window: get_duration(cfg, "limits.chat_duplicate_window")?,
            violation_log_interval: get_duration(cfg, "limits.violation_log_interval")?,
            max_tracked_addresses: get_u32(cfg, "limits.max_tracked_addresses")?,
            max_auto_blocks: get_u32(cfg, "limits.max_auto_blocks")?,
            ipv6_prefix_len: get_u32(cfg, "limits.ipv6_prefix_len")?,
        };

        let raw_filter = get_string(cfg, "log.filter")?;
        let log = LogConfig {
            level: get_enum(cfg, "log.level")?.to_owned(),
            filter: (!raw_filter.trim().is_empty()).then_some(raw_filter),
            console: get_bool(cfg, "log.console")?,
            dir: get_optional_resolved_path(cfg, "log.dir")?,
            file_prefix: get_non_empty_string(cfg, "log.file_prefix")?,
            max_file_mib: get_u64(cfg, "log.max_file_mib")?,
            max_files: get_usize(cfg, "log.max_files")?,
            queue_lines: get_usize(cfg, "log.queue_lines")?,
            audit_queue_lines: get_usize(cfg, "log.audit_queue_lines")?,
            audit_days: get_u32(cfg, "log.audit_days")?,
        };

        // The default socket belongs to this server's database, so servers with different
        // databases never share one, and admin commands find it from the same configuration.
        let status_socket_follows_storage =
            matches!(get_entry(cfg, "server.status_socket")?.source(), Source::Default);
        let status_socket = if status_socket_follows_storage {
            Some(default_status_socket(&storage.path))
        } else {
            get_optional_resolved_path(cfg, "server.status_socket")?
        };
        let server = ServerSection {
            shutdown_countdown: get_duration(cfg, "server.shutdown_countdown")?,
            shutdown_save_timeout: get_duration(cfg, "server.shutdown_save_timeout")?,
            status_interval: get_duration(cfg, "server.status_interval")?,
            status_socket,
            status_socket_follows_storage,
            status_socket_timeout: get_duration(cfg, "server.status_socket_timeout")?,
            status_command_timeout: get_duration(cfg, "server.status_command_timeout")?,
        };

        let config = Self {
            war: WarSettings::from_config(cfg).map_err(ConfigError::Validation)?,
            login,
            worlds: vec![world],
            server,
            tls,
            content,
            storage,
            limits,
            chat_bucket: chat_bucket.is_some(),
            trusted_proxies: get_trusted_proxies(cfg)?,
            log,
            extensions: crate::extensions::ExtensionRegistry::default(),
            #[cfg(feature = "test-hooks")]
            manual_zone_ticks_for_test: false,
            #[cfg(feature = "test-hooks")]
            clocked_manual_zone_ticks_for_test: false,
            #[cfg(feature = "test-hooks")]
            manual_war_ticks_for_test: false,
            #[cfg(feature = "test-hooks")]
            background_war_ticks_for_test: false,
            #[cfg(feature = "test-hooks")]
            background_zone_ticks_for_test: false,
            #[cfg(feature = "test-hooks")]
            limits_clock_for_test: LimitsClockForTest::default(),
            #[cfg(feature = "test-hooks")]
            quest_clock_for_test: QuestClockForTest::default(),
            #[cfg(feature = "test-hooks")]
            protocol_minor_for_test: None,
        };
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let name = &self.login.account_rules.name;
        if name.min_chars > name.max_chars {
            return Err(ConfigError::Validation(format!(
                "login.account_name_min_chars ({}) exceeds login.account_name_max_chars ({})",
                name.min_chars, name.max_chars,
            )));
        }
        let password = &self.login.account_rules.password;
        if password.min_bytes > password.max_bytes {
            return Err(ConfigError::Validation(format!(
                "login.password_min_bytes ({}) exceeds login.password_max_bytes ({})",
                password.min_bytes, password.max_bytes,
            )));
        }
        if self.login.hash_reserved > self.login.hash_queue_capacity {
            return Err(ConfigError::Validation(format!(
                "accounts.hash_reserved ({}) exceeds login.hash_queue_capacity ({})",
                self.login.hash_reserved, self.login.hash_queue_capacity,
            )));
        }
        let task = &self.storage.task;
        if task.initial_retry_backoff > task.max_retry_backoff {
            return Err(ConfigError::Validation(format!(
                "storage.initial_retry_backoff ({:?}) exceeds storage.max_retry_backoff ({:?})",
                task.initial_retry_backoff, task.max_retry_backoff,
            )));
        }
        socket_address("login.address", &self.login.address, self.login.port)?;
        self.check_auto_register()?;
        for world in &self.worlds {
            socket_address("world.address", &world.address, world.port)?;
            if world.save_retry.initial > world.save_retry.max {
                return Err(ConfigError::Validation(
                    "world.save_retry_initial exceeds world.save_retry_max".into(),
                ));
            }
        }
        self.limits.validate().map_err(|error| {
            ConfigError::Validation(format!("invalid configuration key limits.{}", error.0))
        })?;
        validate_argon2(&self.login.password_hash)
    }

    pub(crate) fn check_war_config(&self) -> Result<(), ConfigError> {
        self.war
            .validate_election()
            .map_err(|error| ConfigError::Validation(error.into()))?;
        self.war
            .validate_schedule_fields()
            .map_err(|error| ConfigError::Validation(error.to_owned()))
    }

    /// ACC-005A: `accounts.auto_register` is refused unless every listener is bound to a loopback address.
    /// Checked when the configuration is read and again at start-up.
    pub fn check_auto_register(&self) -> Result<(), ConfigError> {
        if !self.login.auto_register {
            return Ok(());
        }
        let listeners = std::iter::once(("login.address", &self.login.address, self.login.port)).chain(
            self.worlds
                .iter()
                .map(|world| ("world.address", &world.address, world.port)),
        );
        for (key, address, port) in listeners {
            let address = socket_address(key, address, port)?;
            if !address.ip().to_canonical().is_loopback() {
                return Err(ConfigError::Validation(format!(
                    "accounts.auto_register requires every listener on a loopback address (ACC-005A); {key} is {}",
                    address.ip()
                )));
            }
        }
        Ok(())
    }

    /// Overrides the database path (`--db`); a default status socket moves with it (SRV-031).
    pub fn set_storage_path(&mut self, path: PathBuf) {
        if self.server.status_socket_follows_storage {
            self.server.status_socket = Some(default_status_socket(&path));
        }
        self.storage.path = path;
    }

    /// Returns the first configured world's ID (default for `--world` in admin commands).
    #[must_use]
    pub fn default_world_id(&self) -> WorldId {
        self.worlds.first().map_or(1, |world| world.id)
    }

    /// Builds a [`cs_storage::StorageConfig`] from this configuration and optional profile retention.
    #[must_use]
    pub fn storage_config(&self, retention: CharacterRetentionConfig) -> StorageConfig {
        StorageConfig {
            account_rules: self.login.account_rules.clone(),
            retention,
            busy_timeout: self.storage.busy_timeout,
            limits: self.storage.limits,
        }
    }
}

/// Displays the registry's schema or the effective, validated configuration and its sources.
pub fn handle_config_command(
    action: &str,
    file: Option<&Path>,
    overrides: &[OsString],
    out: &mut impl Write,
) -> Result<(), ConfigError> {
    let reg = registry()?;
    let options = LoadOptions {
        file,
        ..LoadOptions::default()
    };
    match action {
        "schema" => reg.write_schema(out)?,
        "dump" => {
            let overrides: Vec<_> = overrides.iter().map(OsString::as_os_str).collect();
            let raw = reg.load(options, &overrides).map_err(moved_key)?;
            ServerConfig::from_config(&raw)?;
            raw.write_dump(out)?;
        }
        _ => {
            return Err(ConfigError::Platform(config::Error::Usage(
                "expected config dump [--set section.key=value ...] or config schema",
            )));
        }
    }
    Ok(())
}

/// The default status socket of the server whose database is `db`: `run/cs-server.sock` in
/// the database's directory (SRV-031).
#[must_use]
pub fn default_status_socket(db: &Path) -> PathBuf {
    db.parent()
        .unwrap_or(Path::new(""))
        .join("run")
        .join("cs-server.sock")
}

/// LIM-011 (Q-1402): the chat bucket's rate and burst, or `None` when `chat_rate` or `chat_burst`
/// is 0 (Q-1402 gives all three chat keys "0 = off").
fn chat_bucket(cfg: &Config) -> Result<Option<(u32, u32)>, ConfigError> {
    let rate = get_u32(cfg, "limits.chat_rate")?;
    let burst = get_u32(cfg, "limits.chat_burst")?;
    Ok((rate != 0 && burst != 0).then_some((rate, burst)))
}

/// `[world] shutdown_countdown` moved to `[server]`, and the chat bucket keys were renamed (Q-1402);
/// name the new key instead of only refusing the old one as unknown (ARCH-062).
fn moved_key(error: config::Error) -> ConfigError {
    match error {
        config::Error::UnknownKey { key, origin }
            if key == "limits.rate_chat_per_sec" || key == "limits.rate_chat_burst" =>
        {
            let new = if key.ends_with("per_sec") {
                "chat_rate"
            } else {
                "chat_burst"
            };
            ConfigError::Validation(format!(
                "{origin}: unknown configuration key \"{key}\"; the chat limit is now [limits] {new} (LIM-011, Q-1402)"
            ))
        }
        config::Error::UnknownKey { key, origin } if key == "world.shutdown_countdown" => {
            ConfigError::Validation(format!(
                "{origin}: unknown configuration key \"world.shutdown_countdown\"; the shutdown countdown is now [server] shutdown_countdown (SRV-003)"
            ))
        }
        other => ConfigError::Platform(other),
    }
}

fn get_entry<'a>(cfg: &'a Config, key: &str) -> Result<&'a config::Entry, ConfigError> {
    cfg.get(key)
        .ok_or_else(|| ConfigError::Validation(format!("missing configuration key {key:?}")))
}

fn get_bool(cfg: &Config, key: &str) -> Result<bool, ConfigError> {
    match get_entry(cfg, key)?.value() {
        Value::Bool(v) => Ok(*v),
        _ => Err(ConfigError::Validation(format!("expected bool for key {key:?}"))),
    }
}

fn get_i64(cfg: &Config, key: &str) -> Result<i64, ConfigError> {
    match get_entry(cfg, key)?.value() {
        Value::Integer(v) => Ok(*v),
        _ => Err(ConfigError::Validation(format!(
            "expected integer for key {key:?}"
        ))),
    }
}

fn get_u16(cfg: &Config, key: &str) -> Result<u16, ConfigError> {
    let value = get_i64(cfg, key)?;
    u16::try_from(value)
        .map_err(|_| ConfigError::Validation(format!("key {key:?} value {value} out of u16 range")))
}

fn get_u32(cfg: &Config, key: &str) -> Result<u32, ConfigError> {
    let value = get_i64(cfg, key)?;
    u32::try_from(value)
        .map_err(|_| ConfigError::Validation(format!("key {key:?} value {value} out of u32 range")))
}

fn get_u64(cfg: &Config, key: &str) -> Result<u64, ConfigError> {
    let value = get_i64(cfg, key)?;
    u64::try_from(value)
        .map_err(|_| ConfigError::Validation(format!("key {key:?} value {value} out of u64 range")))
}

fn get_usize(cfg: &Config, key: &str) -> Result<usize, ConfigError> {
    let value = get_i64(cfg, key)?;
    usize::try_from(value)
        .map_err(|_| ConfigError::Validation(format!("key {key:?} value {value} out of usize range")))
}

fn get_string(cfg: &Config, key: &str) -> Result<String, ConfigError> {
    match get_entry(cfg, key)?.value() {
        Value::String(s) => Ok(s.clone()),
        _ => Err(ConfigError::Validation(format!(
            "expected string for key {key:?}"
        ))),
    }
}

fn get_non_empty_string(cfg: &Config, key: &str) -> Result<String, ConfigError> {
    let value = get_string(cfg, key)?;
    if value.trim().is_empty() {
        return Err(ConfigError::Validation(format!("key {key:?} must not be empty")));
    }
    Ok(value)
}

/// `world.public_host`: empty for none, else an IP address or a DNS host name (Q-1658).
fn get_public_host(cfg: &Config) -> Result<Option<String>, ConfigError> {
    let value = get_string(cfg, "world.public_host")?;
    if value.is_empty() {
        return Ok(None);
    }
    if value.parse::<IpAddr>().is_ok() || is_host_name(&value) {
        return Ok(Some(value));
    }
    Err(ConfigError::Validation(format!(
        "world.public_host must be a host name or an IP address, got {value:?}"
    )))
}

/// A DNS host name: at most 253 bytes of dot-separated labels, each 1 to 63 ASCII letters, digits
/// and hyphens, not starting or ending with a hyphen. A trailing dot is not accepted.
fn is_host_name(value: &str) -> bool {
    value.len() <= 253
        && value.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

fn get_strings<'a>(cfg: &'a Config, key: &str) -> Result<&'a [String], ConfigError> {
    match get_entry(cfg, key)?.value() {
        Value::Strings(values) => Ok(values),
        _ => Err(ConfigError::Validation(format!(
            "expected list of strings for key {key:?}"
        ))),
    }
}

fn get_message_costs(cfg: &Config) -> Result<BTreeMap<u16, u32>, ConfigError> {
    let mut costs = BTreeMap::new();
    for entry in get_strings(cfg, "limits.message_costs")? {
        let invalid = || {
            ConfigError::Validation(
            "limits.message_costs entries must be ID=cost with a decimal or 0x-prefixed u16 ID and a decimal u32 cost".into(),
        )
        };
        let (id, cost) = entry.split_once('=').ok_or_else(invalid)?;
        let id = id
            .strip_prefix("0x")
            .map_or_else(|| id.parse(), |hex| u16::from_str_radix(hex, 16));
        let id = id.map_err(|_| invalid())?;
        let cost = cost.parse().map_err(|_| invalid())?;
        if costs.insert(id, cost).is_some() {
            return Err(ConfigError::Validation(format!(
                "duplicate ID {id:#06x} in limits.message_costs"
            )));
        }
    }
    Ok(costs)
}

fn get_trusted_proxies(cfg: &Config) -> Result<Vec<IpAddr>, ConfigError> {
    get_strings(cfg, "proxy.trusted_addresses")?
        .iter()
        .map(|address| {
            address.parse().map_err(|_| {
                ConfigError::Validation(format!(
                    "proxy.trusted_addresses requires IP addresses, got {address:?}"
                ))
            })
        })
        .collect()
}

fn get_enum(cfg: &Config, key: &str) -> Result<&'static str, ConfigError> {
    match get_entry(cfg, key)?.value() {
        Value::Enum(v) => Ok(*v),
        _ => Err(ConfigError::Validation(format!("expected enum for key {key:?}"))),
    }
}

fn get_duration(cfg: &Config, key: &str) -> Result<Duration, ConfigError> {
    match get_entry(cfg, key)?.value() {
        Value::Duration(d) => Ok(*d),
        _ => Err(ConfigError::Validation(format!(
            "expected duration for key {key:?}"
        ))),
    }
}

fn validate_argon2(params: &PasswordHashConfig) -> Result<(), ConfigError> {
    if u64::from(params.memory_kib) < 8 * u64::from(params.parallelism) {
        return Err(ConfigError::Validation(
            "login.argon2_memory_kib must be at least 8 times login.argon2_parallelism".to_owned(),
        ));
    }
    Ok(())
}

fn socket_address(key: &str, address: &str, port: u16) -> Result<SocketAddr, ConfigError> {
    address
        .parse::<IpAddr>()
        .map(|ip| SocketAddr::new(ip, port))
        .or_else(|_| format!("{address}:{port}").parse())
        .map_err(|_| ConfigError::Validation(format!("{key} must be an IP address, got {address:?}")))
}

fn get_tls_path(cfg: &Config, key: &str) -> Result<PathBuf, ConfigError> {
    let path = get_resolved_path(cfg, key)?;
    let text = path.to_string_lossy();
    if text.contains("-----BEGIN") || text.contains(['\n', '\r']) {
        return Err(ConfigError::Validation(format!(
            "{key} must name a PEM file (ARCH-063)"
        )));
    }
    Ok(path)
}

fn resolve_relative_to_origin(path: PathBuf, source: &Source) -> PathBuf {
    match source {
        Source::File(config_file) if path.is_relative() => config_file
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| path.clone(), |parent| parent.join(&path)),
        _ => path,
    }
}

fn get_resolved_path(cfg: &Config, key: &str) -> Result<PathBuf, ConfigError> {
    let entry = get_entry(cfg, key)?;
    match entry.value() {
        Value::Path(path) => Ok(resolve_relative_to_origin(path.clone(), entry.source())),
        _ => Err(ConfigError::Validation(format!("expected path for key {key:?}"))),
    }
}

fn get_optional_resolved_path(cfg: &Config, key: &str) -> Result<Option<PathBuf>, ConfigError> {
    let entry = get_entry(cfg, key)?;
    match entry.value() {
        Value::String(raw) => {
            if raw.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(resolve_relative_to_origin(
                    PathBuf::from(raw),
                    entry.source(),
                )))
            }
        }
        _ => Err(ConfigError::Validation(format!(
            "expected string path for key {key:?}"
        ))),
    }
}

#[cfg(test)]
mod key_checks;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srv_001_the_shipped_example_configuration_loads_and_resolves_beside_itself() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/server.example.toml");
        let dir = file.parent().unwrap().to_path_buf();
        let cfg = ServerConfig::load_with_env(Some(&file), &BTreeMap::new(), &[]).unwrap();
        assert_eq!((cfg.login.address.as_str(), cfg.login.port), ("0.0.0.0", 15100));
        assert!(!cfg.login.open_registration);
        let world = &cfg.worlds[0];
        assert_eq!((world.name.as_str(), world.port), ("My Realm", 15101));
        assert_eq!(world.public_host.as_deref(), Some("play.example.org"));
        assert_eq!(
            cfg.content.release_dir.as_deref(),
            Some(dir.join("release").as_path())
        );
        assert_eq!(cfg.storage.path, dir.join("state/realm.sqlite"));
        assert_eq!(cfg.log.dir.as_deref(), Some(dir.join("state/logs").as_path()));
    }

    #[test]
    fn schema_declares_server_sections() {
        let reg = registry().unwrap();
        let mut out = Vec::new();
        reg.write_schema(&mut out).unwrap();
        let schema = String::from_utf8(out).unwrap();
        for required in [
            "login.address",
            "login.port",
            "login.open_registration",
            "login.account_name_min_chars",
            "login.password_min_bytes",
            "world.id",
            "world.name",
            "world.address",
            "world.port",
            "world.capacity",
            "world.status",
            "tls.cert",
            "tls.key_file",
            "content.path",
            "content.realm",
            "storage.path",
            "storage.queue_capacity",
            "limits.max_connections_per_ip",
            "limits.max_connections",
            "limits.rate_movement_per_sec",
            "log.level",
            "war.utc_offset_minutes",
        ] {
            assert!(schema.contains(required), "schema missing {required}");
        }
    }

    #[test]
    fn war_101_loads_nested_siege_schedule_and_rejects_bad_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.toml");
        let settings = r#"
[war.siege.1]
register_from = { day = 6, time = "23:00" }
register_until = { day = 0, time = "01:00" }
start = { day = 0, time = "02:00" }
"#;
        fs::write(&path, settings).unwrap();
        let cfg = ServerConfig::load_with_env(Some(&path), &BTreeMap::new(), &[]).unwrap();
        assert_eq!(
            cfg.war.siege.get(&1),
            Some(&SiegeSchedule::new((6, "23:00"), (0, "01:00"), (0, "02:00"),).unwrap())
        );
        fs::write(&path, settings.replace("02:00", "24:00")).unwrap();
        let error = ServerConfig::load_with_env(Some(&path), &BTreeMap::new(), &[]).unwrap_err();
        assert!(error.to_string().contains("[war.siege.1]"));
    }

    #[test]
    fn defaults_extract_into_typed_server_config() {
        let cfg = ServerConfig::load_with_env(None, &BTreeMap::new(), &[]).unwrap();

        assert_eq!(cfg.login.port, 15100);
        assert!(!cfg.login.open_registration);
        assert_eq!(cfg.login.hash_jobs_per_ip, 2);
        assert_eq!((cfg.login.hash_reserved, cfg.login.hash_queue_capacity), (16, 64));
        assert_eq!(cfg.login.ipv6_prefix_len, 64);
        assert_eq!(cfg.login.ticket_capacity, 10_000);
        assert_eq!(cfg.login.account_rules, AccountRules::default());
        assert_eq!(cfg.login.password_hash, PasswordHashConfig::default());
        assert_eq!(cfg.worlds.len(), 1);
        assert_eq!(cfg.worlds[0].id, 1);
        assert_eq!(cfg.worlds[0].port, 15101);
        assert_eq!(cfg.worlds[0].capacity, 1000);
        assert_eq!(cfg.worlds[0].status, WorldStatus::Open);
        assert_eq!(cfg.storage.task, StorageTaskConfig::default());
        assert_eq!(cfg.limits, LimitsConfig::default());
        assert!(cfg.trusted_proxies.is_empty());
        assert_eq!(cfg.tls.key_file, Path::new("server.key"));
        assert_eq!(cfg.server.shutdown_countdown, Duration::from_secs(60));
        assert_eq!(cfg.server.status_interval, Duration::from_secs(60));
        assert_eq!(
            cfg.server.status_socket.as_deref(),
            Some(Path::new("run/cs-server.sock"))
        );
    }

    #[test]
    fn empty_status_socket_disables_it() {
        let cfg = ServerConfig::load_with_env(None, &BTreeMap::new(), &[OsStr::new("server.status_socket=")])
            .unwrap();
        assert_eq!(cfg.server.status_socket, None);
    }

    #[test]
    fn world_shutdown_countdown_is_unknown_and_names_the_server_key() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("server.toml");
        std::fs::write(&file, "[world]\nshutdown_countdown = \"30s\"\n").unwrap();
        let error = ServerConfig::load(Some(&file), &[]).unwrap_err().to_string();
        assert!(error.contains("unknown configuration key"), "{error}");
        assert!(error.contains("world.shutdown_countdown"), "{error}");
        assert!(error.contains("[server] shutdown_countdown"), "{error}");

        let error = ServerConfig::load(None, &[OsStr::new("world.shutdown_countdown=30s")])
            .unwrap_err()
            .to_string();
        assert!(error.contains("[server] shutdown_countdown"), "{error}");
    }

    #[test]
    fn lim_011_q_1402_chat_keys_are_named_and_zero_turns_the_bucket_off() {
        let defaults = ServerConfig::load(None, &[]).unwrap();
        assert!(defaults.chat_bucket);
        assert_eq!(
            (defaults.limits.rate_chat_per_sec, defaults.limits.rate_chat_burst),
            (2, 5)
        );
        assert_eq!(defaults.limits.chat_duplicate_window, Duration::from_secs(3));

        let tuned = ServerConfig::load(
            None,
            &[
                OsStr::new("limits.chat_rate=7"),
                OsStr::new("limits.chat_burst=9"),
                OsStr::new("limits.chat_duplicate_window=0s"),
            ],
        )
        .unwrap();
        assert!(tuned.chat_bucket);
        assert_eq!(
            (tuned.limits.rate_chat_per_sec, tuned.limits.rate_chat_burst),
            (7, 9)
        );
        assert_eq!(tuned.limits.chat_duplicate_window, Duration::ZERO);

        for zero in ["limits.chat_rate=0", "limits.chat_burst=0"] {
            let off = ServerConfig::load(None, &[OsStr::new(zero)]).unwrap();
            assert!(!off.chat_bucket, "{zero}");
            off.limits.validate().unwrap();
        }

        for (old, new) in [
            ("rate_chat_per_sec", "[limits] chat_rate"),
            ("rate_chat_burst", "[limits] chat_burst"),
        ] {
            let error = ServerConfig::load(None, &[OsStr::new(&format!("limits.{old}=3"))])
                .unwrap_err()
                .to_string();
            assert!(error.contains(old) && error.contains(new), "{error}");
        }
    }

    #[test]
    fn default_status_socket_follows_the_database() {
        let mut cfg = ServerConfig::load_with_env(None, &BTreeMap::new(), &[]).unwrap();
        cfg.set_storage_path(PathBuf::from("/srv/cs/data/cs.db"));
        assert_eq!(
            cfg.server.status_socket.as_deref(),
            Some(Path::new("/srv/cs/data/run/cs-server.sock"))
        );

        let mut cfg = ServerConfig::load_with_env(
            None,
            &BTreeMap::new(),
            &[OsStr::new("server.status_socket=/tmp/explicit.sock")],
        )
        .unwrap();
        cfg.set_storage_path(PathBuf::from("/srv/cs/data/cs.db"));
        assert_eq!(
            cfg.server.status_socket.as_deref(),
            Some(Path::new("/tmp/explicit.sock"))
        );
    }

    /// SRV-001: the configuration file's sections become the typed configuration `run` starts
    /// from; a world has its ID, name, address, capacity (default 1,000) and status (default
    /// `open`).
    /// Q-1658: `public_host` and `public_port` are unset by default, so the ticket carries the bind
    /// address and port; set, they replace them; a value that is neither a host name nor an IP
    /// address is refused.
    #[test]
    fn srv_001_ses_006_world_public_host_and_port_replace_the_ticket_address() {
        let load = |sets: &[&str]| {
            let sets: Vec<&OsStr> = sets.iter().map(OsStr::new).collect();
            ServerConfig::load_with_env(None, &BTreeMap::new(), &sets)
        };
        let world = &load(&["world.address=10.77.0.2", "world.port=15101"])
            .unwrap()
            .worlds[0];
        assert_eq!((world.public_host.as_deref(), world.public_port), (None, None));
        assert_eq!((world.ticket_host(), world.ticket_port()), ("10.77.0.2", 15101));

        for (host, port) in [
            ("realm.example.org", "25101"),
            ("203.0.113.9", "15101"),
            ("2001:db8::9", "443"),
        ] {
            let cfg = load(&[
                "world.address=10.77.0.2",
                "world.port=15101",
                &format!("world.public_host={host}"),
                &format!("world.public_port={port}"),
            ])
            .unwrap();
            let world = &cfg.worlds[0];
            assert_eq!((world.address.as_str(), world.port), ("10.77.0.2", 15101));
            assert_eq!(
                (world.ticket_host(), world.ticket_port()),
                (host, port.parse().unwrap())
            );
        }
        // Each key stands alone: only the one that is set changes.
        let world = &load(&["world.port=15101", "world.public_port=25101"])
            .unwrap()
            .worlds[0];
        assert_eq!((world.ticket_host(), world.ticket_port()), ("127.0.0.1", 25101));

        let long = format!("{}.example", "a".repeat(250));
        for refused in [
            "-realm.example.org",
            "realm..example",
            "realm.example.org.",
            "realm_1.example",
            "realm example",
            "a.b:15101",
            long.as_str(),
        ] {
            let set = format!("world.public_host={refused}");
            let error = load(&[&set]).unwrap_err().to_string();
            assert!(error.contains("world.public_host"), "{refused:?}: {error}");
        }
        assert!(load(&["world.public_port=65536"]).is_err());
    }

    #[test]
    fn srv_001_configuration_sections_load_with_world_capacity_and_status_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.toml");
        fs::write(
            &path,
            r#"
[login]
address = "127.0.0.1"
port = 4100

[world]
id = 7
name = "Seven"
address = "127.0.0.1"
port = 4107

[tls]
cert = "certs/realm.crt"
key_file = "certs/realm.key"

[content]
path = "release"
realm = "example-realm"
channel = "beta"

[storage]
path = "data/cs.db"

[limits]
max_connections = 300

[war]
utc_offset_minutes = 120

[log]
level = "debug"
"#,
        )
        .unwrap();
        let cfg = ServerConfig::load_with_env(Some(&path), &BTreeMap::new(), &[]).unwrap();
        assert_eq!((cfg.login.address.as_str(), cfg.login.port), ("127.0.0.1", 4100));
        assert_eq!(cfg.worlds.len(), 1);
        let world = &cfg.worlds[0];
        assert_eq!(
            (world.id, world.name.as_str(), world.address.as_str(), world.port),
            (7, "Seven", "127.0.0.1", 4107)
        );
        assert_eq!((world.capacity, world.status), (1000, WorldStatus::Open));
        assert!(cfg.tls.cert_path.ends_with("certs/realm.crt"));
        assert!(cfg.tls.key_file.ends_with("certs/realm.key"));
        assert!(cfg.content.path.ends_with("release"));
        assert_eq!(cfg.content.realm.as_str(), "example-realm");
        assert_eq!(cfg.content.channel.as_str(), "beta");
        assert!(cfg.storage.path.ends_with("data/cs.db"));
        assert_eq!(cfg.limits.max_connections, 300);
        assert_eq!(cfg.war.utc_offset_minutes, 120);
        assert_eq!(cfg.log.level, "debug");

        for (status, expected) in [
            ("open", WorldStatus::Open),
            ("locked", WorldStatus::Locked),
            ("maintenance", WorldStatus::Maintenance),
        ] {
            let set = format!("world.status={status}");
            let cfg = ServerConfig::load_with_env(
                Some(&path),
                &BTreeMap::new(),
                &[OsStr::new(&set), OsStr::new("world.capacity=25")],
            )
            .unwrap();
            assert_eq!((cfg.worlds[0].status, cfg.worlds[0].capacity), (expected, 25));
        }
        // A status outside the three, and a section the server does not have, are refused.
        assert!(
            ServerConfig::load_with_env(
                Some(&path),
                &BTreeMap::new(),
                &[OsStr::new("world.status=closed")]
            )
            .is_err()
        );
        fs::write(&path, "[lobby]\nport = 1\n").unwrap();
        assert!(ServerConfig::load_with_env(Some(&path), &BTreeMap::new(), &[]).is_err());
    }

    /// ARCH-080: the world runs in fixed ticks at a configured rate, 20 Hz unless set.
    #[test]
    fn arch_080_tick_rate_is_configuration_and_defaults_to_20_hz() {
        let cfg = ServerConfig::load_with_env(None, &BTreeMap::new(), &[]).unwrap();
        assert_eq!(cfg.worlds[0].tick_rate_hz, 20);
        let cfg = ServerConfig::load_with_env(None, &BTreeMap::new(), &[OsStr::new("world.tick_rate_hz=30")])
            .unwrap();
        assert_eq!(cfg.worlds[0].tick_rate_hz, 30);
        for refused in ["world.tick_rate_hz=0", "world.tick_rate_hz=121"] {
            assert!(
                ServerConfig::load_with_env(None, &BTreeMap::new(), &[OsStr::new(refused)]).is_err(),
                "{refused}"
            );
        }
    }

    /// ACC-003 (Q-1685): `accounts.hash_reserved` defaults to a quarter of the hashing queue and
    /// may not exceed it.
    #[test]
    fn acc_003_hash_reserved_defaults_to_16_of_64_and_may_not_exceed_the_queue() {
        let load = |sets: &[&str]| {
            let sets: Vec<&OsStr> = sets.iter().map(OsStr::new).collect();
            ServerConfig::load_with_env(None, &BTreeMap::new(), &sets)
        };
        let defaults = load(&[]).unwrap();
        assert_eq!(
            defaults.login.hash_reserved * 4,
            defaults.login.hash_queue_capacity
        );
        let cfg = load(&["accounts.hash_reserved=8", "login.hash_queue_capacity=8"]).unwrap();
        assert_eq!(cfg.login.hash_reserved, 8);
        assert_eq!(
            load(&["accounts.hash_reserved=0"]).unwrap().login.hash_reserved,
            0
        );
        let error = load(&["accounts.hash_reserved=9", "login.hash_queue_capacity=8"])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("accounts.hash_reserved (9) exceeds login.hash_queue_capacity (8)"),
            "{error}"
        );
    }

    /// ACC-005A: `accounts.auto_register` is off by default and refused unless every listener
    /// is bound to a loopback address.
    #[test]
    fn acc_005a_auto_register_defaults_off_and_is_refused_unless_every_listener_is_loopback() {
        let load = |sets: &[&str]| {
            let sets: Vec<&OsStr> = sets.iter().map(OsStr::new).collect();
            ServerConfig::load_with_env(None, &BTreeMap::new(), &sets)
        };
        let defaults = load(&[]).unwrap();
        assert!(!defaults.login.auto_register);
        defaults.check_auto_register().unwrap();

        const ON: &str = "accounts.auto_register=true";
        for (login, world) in [
            ("127.0.0.1", "127.0.0.1"),
            ("127.0.0.1", "127.9.9.9"),
            ("::1", "127.0.0.1"),
            ("::ffff:127.0.0.1", "::1"),
        ] {
            let cfg = load(&[
                ON,
                &format!("login.address={login}"),
                &format!("world.address={world}"),
            ])
            .unwrap_or_else(|error| panic!("{login} {world}: {error}"));
            assert!(cfg.login.auto_register);
            cfg.check_auto_register().unwrap();
        }
        for (login, world, named) in [
            ("0.0.0.0", "127.0.0.1", "login.address"),
            ("127.0.0.1", "0.0.0.0", "world.address"),
            ("127.0.0.1", "192.0.2.7", "world.address"),
            ("::", "::1", "login.address"),
        ] {
            let sets = [format!("login.address={login}"), format!("world.address={world}")];
            // Refused when the configuration is read …
            let error = load(&[ON, &sets[0], &sets[1]]).unwrap_err().to_string();
            assert!(
                error.contains("ACC-005A") && error.contains(named),
                "{login} {world}: {error}"
            );
            // … and again at start-up, should the option be switched on later.
            let mut cfg = load(&[&sets[0], &sets[1]]).unwrap();
            cfg.login.auto_register = true;
            let error = cfg.check_auto_register().unwrap_err().to_string();
            assert!(error.contains(named), "{error}");
        }
    }

    /// OPS-032: a configuration that says nothing about `[limits]` runs with every abuse limit
    /// of specs/45 on, and the hosting guide names each limit and the key that changes it.
    #[test]
    fn ops_032_abuse_limits_are_on_by_default_and_the_hosting_guide_explains_each() {
        let cfg = ServerConfig::load_with_env(None, &BTreeMap::new(), &[]).unwrap();
        assert_eq!(cfg.limits, LimitsConfig::default());
        assert!(cfg.chat_bucket);
        cfg.limits.validate().unwrap();
        let limits = &cfg.limits;
        // LIM-001 to LIM-004.
        assert_eq!(
            (
                limits.max_connections_per_ip,
                limits.new_connections_per_ip_per_minute
            ),
            (5, 10)
        );
        assert_eq!((limits.max_connections, limits.max_tls_handshakes), (2000, 200));
        assert_eq!(
            (
                limits.tls_handshake_timeout,
                limits.first_message_timeout,
                limits.login_timeout
            ),
            (
                Duration::from_secs(5),
                Duration::from_secs(5),
                Duration::from_secs(30)
            )
        );
        assert_eq!(
            (
                limits.auto_block_violations,
                limits.auto_block_window,
                limits.auto_block_duration
            ),
            (5, Duration::from_secs(600), Duration::from_secs(600))
        );
        // LIM-010 to LIM-013.
        assert_eq!(
            (
                limits.frame_max_pre_login_bytes,
                limits.frame_max_client_bytes,
                limits.frame_max_server_bytes
            ),
            (4 * 1024, 64 * 1024, 1024 * 1024)
        );
        for class in [
            cs_proto::MessageClass::Movement,
            cs_proto::MessageClass::Chat,
            cs_proto::MessageClass::Combat,
            cs_proto::MessageClass::Gm,
            cs_proto::MessageClass::Items,
            cs_proto::MessageClass::Social,
            cs_proto::MessageClass::War,
            cs_proto::MessageClass::Other,
        ] {
            let rate = limits.rate(class);
            assert!(rate.per_sec > 0 && rate.burst >= rate.per_sec, "{class:?}");
        }
        assert_eq!(limits.max_inputs_per_tick, 4);
        assert_eq!(limits.chat_duplicate_window, Duration::from_secs(3));

        let guide = include_str!("../../../docs/hosting.md");
        for requirement in [
            "LIM-001", "LIM-002", "LIM-003", "LIM-004", "LIM-010", "LIM-011", "LIM-012", "LIM-013", "LIM-020",
        ] {
            let row = guide
                .lines()
                .find(|line| line.starts_with(&format!("| {requirement} |")))
                .unwrap_or_else(|| panic!("the hosting guide has no row for {requirement}"));
            // Each row says what the limit is and when to change it.
            assert_eq!(row.matches(" | ").count(), 2, "{row}");
        }
        // Every key the guide's limits section names is a `[limits]` key of this server.
        let mut schema = Vec::new();
        registry().unwrap().write_schema(&mut schema).unwrap();
        let schema = String::from_utf8(schema).unwrap();
        for key in [
            "max_connections_per_ip",
            "new_connections_per_ip_per_minute",
            "ipv6_prefix_len",
            "max_connections",
            "max_tls_handshakes",
            "tls_handshake_timeout",
            "first_message_timeout",
            "login_timeout",
            "auto_block_violations",
            "auto_block_window",
            "auto_block_duration",
            "blocklist_file",
            "blocklist_poll_interval",
            "frame_max_pre_login_bytes",
            "frame_max_client_bytes",
            "frame_max_server_bytes",
            "max_inputs_per_tick",
            "chat_duplicate_window",
            "chat_rate",
            "chat_burst",
            "violation_log_interval",
            "max_tracked_addresses",
            "max_auto_blocks",
            "message_costs",
        ] {
            assert!(
                guide.contains(&format!("`{key}`")),
                "the guide does not name {key}"
            );
            assert!(
                schema.contains(&format!("limits.{key}")),
                "limits.{key} is not a key"
            );
        }
    }

    /// The log files in `dir` whose names are `prefix`'s rotated log files, with their sizes.
    fn log_files(dir: &Path, prefix: &str) -> Vec<(String, u64)> {
        let mut files: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter_map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                cs_platform::log::parse_log_file_name(prefix, &name)
                    .map(|_| (name, entry.metadata().unwrap().len()))
            })
            .collect();
        files.sort();
        files
    }

    /// Writes `lines` log lines of about 200 bytes through the subscriber `settings` build, as
    /// one process run (`cs-server run`, or an administrative command) logs.
    fn log_session(settings: &LogSettings, lines: usize) {
        let (subscriber, guard) = crate::logging::build(
            settings,
            &crate::logging::AuditSettings::queue_only(DEFAULT_AUDIT_QUEUE_LINES),
        )
        .unwrap();
        let filler = "x".repeat(160);
        tracing::subscriber::with_default(subscriber, || {
            for line in 0..lines {
                tracing::info!(line, "{filler}");
            }
        });
        drop(guard);
    }

    /// ARCH-120 on a realm: `[log] max_files` files of at most `[log] max_file_mib` each is the
    /// most the server's log directory holds, whatever is written, across restarts. An
    /// administrative command run on the same configuration logs under its own prefix, so a run
    /// of commands neither deletes the server's files nor grows past its own `max_files`.
    #[test]
    fn ops_arch_120_log_files_stay_within_max_files_of_max_file_mib() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.toml");
        fs::write(
            &path,
            "[log]\ndir = \"logs\"\nconsole = false\nmax_file_mib = 1\nmax_files = 3\n",
        )
        .unwrap();
        let cfg = ServerConfig::load_with_env(Some(&path), &BTreeMap::new(), &[]).unwrap();
        let logs = dir.path().join("logs");
        assert_eq!(cfg.log.dir.as_deref(), Some(logs.as_path()));
        let server = cfg.log.to_platform();
        let admin = cfg.log.to_platform_for_admin();
        assert_eq!(server.max_file_bytes, 1024 * 1024);
        assert_eq!(server.max_files, 3);
        assert_eq!(admin.file_prefix, "cs-server-admin");
        assert_eq!(
            (admin.file_dir.as_deref(), admin.max_file_bytes, admin.max_files),
            (
                server.file_dir.as_deref(),
                server.max_file_bytes,
                server.max_files
            )
        );

        let within = |prefix: &str| {
            let files = log_files(&logs, prefix);
            assert!(files.len() <= 3, "{prefix}: {files:?}");
            for (name, size) in &files {
                assert!(*size <= 1024 * 1024, "{name} is {size} bytes");
            }
            files
        };
        // Two runs of the server, each writing about twice the whole bound, with operator
        // commands before, between and after them.
        for _ in 0..2 {
            for _ in 0..4 {
                log_session(&admin, 1);
                within("cs-server-admin");
            }
            log_session(&server, 12_000);
            let files = within("cs-server");
            assert_eq!(
                files.len(),
                3,
                "the server's newest files are all kept: {files:?}"
            );
        }
        for _ in 0..4 {
            log_session(&admin, 1);
        }
        assert_eq!(
            within("cs-server").len(),
            3,
            "the commands deleted server log files"
        );
        assert_eq!(within("cs-server-admin").len(), 3);
        let total: u64 = log_files(&logs, "cs-server").iter().map(|(_, size)| size).sum();
        assert!(total > 2 * 1024 * 1024, "the test wrote past the bound: {total}");
        // Q-1694: the bound counts log bytes. Beside them the directory keeps only empty lock
        // files: one per retained part, pruned with it, and one retention lock per prefix.
        let retained: std::collections::BTreeSet<String> = ["cs-server", "cs-server-admin"]
            .into_iter()
            .flat_map(|prefix| log_files(&logs, prefix))
            .map(|(name, _)| name)
            .collect();
        for entry in fs::read_dir(&logs).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            if retained.contains(&name) {
                assert!(
                    logs.join(format!(".{name}.lock")).is_file(),
                    "{name} has no lock file"
                );
                continue;
            }
            let locked = name
                .strip_prefix('.')
                .and_then(|name| name.strip_suffix(".lock"))
                .is_some_and(|log| {
                    retained.contains(log)
                        || log == "cs-server.log-retention"
                        || log == "cs-server-admin.log-retention"
                });
            assert!(locked, "{name} is neither a retained part nor its lock");
            assert_eq!(entry.metadata().unwrap().len(), 0, "{name} is not empty");
        }

        // The hosting guide states the bound, the keys and the container runtime's own limit.
        let guide = include_str!("../../../docs/hosting.md");
        for statement in [
            "`log.max_file_mib`",
            "`log.max_files`",
            "`<file_prefix>-admin`",
            "--log-opt max-size=",
            "SystemMaxUse",
            "empty lock file",
        ] {
            assert!(
                guide.contains(statement),
                "the hosting guide does not say {statement}"
            );
        }
    }

    /// SRV-010, ARCH-120, Q-1682: `[log] queue_lines` is 256 to 1,048,576 lines, by default
    /// 65,536 (at least the client's queue), and sizes the ordinary log queue of the server and of
    /// each administrative command; `[log] audit_queue_lines` sizes the audit queue the same way,
    /// by default 4,096. Out of range either is refused at start-up (ARCH-062).
    #[test]
    fn ops_srv_010_q_1682_log_queue_keys_have_their_defaults_and_ranges() {
        let load = |set: &str| {
            let overrides: Vec<&OsStr> = [set]
                .into_iter()
                .filter(|set| !set.is_empty())
                .map(OsStr::new)
                .collect();
            ServerConfig::load_with_env(None, &BTreeMap::new(), &overrides)
        };
        let cfg = load("").unwrap();
        assert_eq!(cfg.log.queue_lines, DEFAULT_LOG_QUEUE_LINES);
        assert_eq!(cfg.log.to_platform().queue_lines, DEFAULT_LOG_QUEUE_LINES);
        assert_eq!(
            cfg.log.to_platform_for_admin().queue_lines,
            DEFAULT_LOG_QUEUE_LINES
        );
        for (value, lines) in [("256", 256), ("1048576", 1_048_576)] {
            let cfg = load(&format!("log.queue_lines={value}")).unwrap();
            assert_eq!(cfg.log.to_platform().queue_lines, lines, "{value}");
            assert_eq!(cfg.log.to_platform_for_admin().queue_lines, lines, "{value}");
        }
        for value in ["255", "1048577", "0", "-1", "8192.5", "\"many\""] {
            let error = load(&format!("log.queue_lines={value}")).unwrap_err().to_string();
            assert!(error.contains("log.queue_lines"), "{value}: {error}");
        }
        // Q-1682: the audit queue has its own key, 256 to 1,048,576 lines, by default 4,096.
        assert_eq!(cfg.log.audit_queue_lines, DEFAULT_AUDIT_QUEUE_LINES);
        assert_eq!(DEFAULT_AUDIT_QUEUE_LINES, 4_096);
        for value in ["256", "1048576"] {
            let cfg = load(&format!("log.audit_queue_lines={value}")).unwrap();
            assert_eq!(cfg.log.audit_queue_lines.to_string(), value);
        }
        for value in ["255", "1048577", "0", "-1", "4096.5", "\"many\""] {
            let error = load(&format!("log.audit_queue_lines={value}"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("log.audit_queue_lines"), "{value}: {error}");
        }
        let guide = include_str!("../../../docs/hosting.md");
        for key in ["`log.queue_lines`", "`log.audit_queue_lines`"] {
            assert!(guide.contains(key), "the hosting guide does not name {key}");
        }
        assert!(
            guide.contains("`log.queue_lines`"),
            "the hosting guide does not name log.queue_lines"
        );
    }

    /// OPS-033 (Q-1698): `[log] audit_days` is 1 to 36,500 days, by default 365, and out of range
    /// is refused at start-up. With `log.dir` set, the server's and the administrative commands'
    /// audit lines share the `<file_prefix>-audit` files, whose parts end at `max_file_mib`; without
    /// it there are none.
    #[test]
    fn ops_033_audit_days_and_the_shared_audit_files() {
        let load = |sets: &[&str]| {
            let overrides: Vec<&OsStr> = sets.iter().map(OsStr::new).collect();
            ServerConfig::load_with_env(None, &BTreeMap::new(), &overrides)
        };
        let cfg = load(&[]).unwrap();
        assert_eq!(cfg.log.audit_days, DEFAULT_AUDIT_DAYS);
        assert_eq!(DEFAULT_AUDIT_DAYS, 365);
        assert_eq!(cfg.log.audit().files, None);
        assert_eq!(cfg.log.audit().queue_lines, DEFAULT_AUDIT_QUEUE_LINES);
        for (value, days) in [("1", 1), ("36500", 36_500)] {
            assert_eq!(
                load(&[&format!("log.audit_days={value}")])
                    .unwrap()
                    .log
                    .audit_days,
                days
            );
        }
        for value in ["0", "36501", "-1", "\"year\""] {
            let error = load(&[&format!("log.audit_days={value}")])
                .unwrap_err()
                .to_string();
            assert!(error.contains("log.audit_days"), "{value}: {error}");
        }
        let cfg = load(&[
            "log.dir=/var/log/cs",
            "log.file_prefix=realm",
            "log.max_file_mib=3",
            "log.audit_days=400",
        ])
        .unwrap();
        let files = cfg.log.audit().files.unwrap();
        assert_eq!(
            (
                files.dir.as_path(),
                files.prefix.as_str(),
                files.max_file_bytes,
                files.days
            ),
            (Path::new("/var/log/cs"), "realm-audit", 3 * 1024 * 1024, 400)
        );
        assert_eq!(cfg.log.to_platform_for_admin().file_prefix, "realm-admin");
        let guide = include_str!("../../../docs/hosting.md");
        assert!(
            guide.contains("`log.audit_days`"),
            "the hosting guide does not name log.audit_days"
        );
    }

    /// The text of every `prefix` log file in `dir`, oldest part first.
    fn log_text(dir: &Path, prefix: &str) -> String {
        let mut parts: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter_map(|path| {
                let name = path.file_name()?.to_str()?;
                cs_platform::log::parse_log_file_name(prefix, name).map(|key| (key, path.clone()))
            })
            .collect();
        parts.sort();
        parts
            .into_iter()
            .map(|(_, path)| fs::read_to_string(path).unwrap())
            .collect()
    }

    /// An administrative command that logs its audit line and fails, as `cs-server account ban`
    /// on an unknown account does: its guard lives until the command returns.
    fn failing_command(settings: &LogSettings) -> Result<(), String> {
        let (subscriber, _log_guard) = crate::logging::build(
            settings,
            &crate::logging::AuditSettings::queue_only(DEFAULT_AUDIT_QUEUE_LINES),
        )
        .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                event = "account_ban",
                actor = "local operator",
                ok = false,
                "account banned"
            );
        });
        Err("no such account".to_owned())
    }

    /// SRV-003, SRV-010, ARCH-120: the server and each administrative command log through the
    /// queue, and the last lines logged before the process exits are in the file: `cs-server
    /// run` flushes its guard once the runtime is gone, whatever its exit status (0, 2, 3 or 1),
    /// a command's guard is dropped when its arm returns, failed or not, and a panic unwinds
    /// through the guard, whose drop writes the queue out too.
    #[test]
    fn ops_srv_003_the_last_lines_before_exit_are_in_the_log_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.toml");
        fs::write(&path, "[log]\ndir = \"logs\"\nconsole = false\n").unwrap();
        let cfg = ServerConfig::load_with_env(Some(&path), &BTreeMap::new(), &[]).unwrap();
        let logs = dir.path().join("logs");

        // `cs-server run`: the last line is the one logged just before the exit; the guard's
        // flush returns once it is written.
        let server = cfg.log.to_platform();
        assert!(server.queue_lines > 0);
        let (subscriber, guard) = crate::logging::build(&server, &cfg.log.audit()).unwrap();
        tracing::subscriber::with_default(subscriber, || {
            for line in 0..2_000 {
                tracing::info!(line, "running");
            }
            tracing::warn!(code = 2, "the shutdown saves timed out");
        });
        guard.flush().unwrap();
        let text = log_text(&logs, "cs-server");
        assert_eq!(
            text.lines()
                .filter(|line| line.contains(" running line="))
                .count(),
            2_000
        );
        assert!(
            text.lines()
                .last()
                .unwrap()
                .ends_with("the shutdown saves timed out code=2"),
            "{:?}",
            text.lines().last()
        );
        assert_eq!(guard.dropped_lines(), 0);
        drop(guard);

        // An administrative command that fails: its audit line is written as the guard drops.
        let admin = cfg.log.to_platform_for_admin();
        assert!(admin.queue_lines > 0);
        let failed = failing_command(&admin);
        assert!(failed.is_err());
        assert!(
            log_text(&logs, "cs-server-admin")
                .contains(" account banned event=\"account_ban\" actor=\"local operator\" ok=false")
        );

        // A panic on the thread that holds the guard (`cs-server run`'s main thread, or a
        // command's): the line before it is written as the panic unwinds.
        let panicked = std::panic::catch_unwind(|| {
            let (subscriber, _log_guard) = crate::logging::build(&admin, &cfg.log.audit()).unwrap();
            tracing::subscriber::with_default(subscriber, || {
                tracing::error!("the last line before the panic");
                std::panic::resume_unwind(Box::new("a deliberate panic"));
            });
        });
        assert!(panicked.is_err());
        assert!(log_text(&logs, "cs-server-admin").contains(" the last line before the panic"));
    }

    /// SRV-003 on a realm: the stop timeout of the shipped systemd unit and of the guide's
    /// container command covers the default countdown and save timeout with room to spare for
    /// closing the status socket and draining storage, and the guide says to raise it with them.
    #[test]
    fn ops_srv_003_the_stop_timeouts_cover_the_countdown_and_the_save_timeout() {
        let cfg = ServerConfig::load_with_env(None, &BTreeMap::new(), &[]).unwrap();
        let needed = cfg.server.shutdown_countdown + cfg.server.shutdown_save_timeout;
        assert_eq!(needed, Duration::from_secs(180));

        let unit = include_str!("../../../deploy/systemd/cs-server.service");
        let unit_timeout = unit
            .lines()
            .find_map(|line| line.strip_prefix("TimeoutStopSec="))
            .and_then(|value| value.strip_suffix('s'))
            .and_then(|secs| secs.parse::<u64>().ok())
            .expect("the unit sets TimeoutStopSec in seconds");
        assert!(unit.contains("KillSignal=SIGTERM"));

        let guide = include_str!("../../../docs/hosting.md");
        let container_timeout = guide
            .split("--stop-timeout ")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|secs| secs.parse::<u64>().ok())
            .expect("the guide's container command sets --stop-timeout");
        let containerfile = include_str!("../../../deploy/container/Containerfile");
        assert!(containerfile.contains("STOPSIGNAL SIGTERM"));
        // The exec form: the server is the container's first process and gets the signal.
        assert!(containerfile.contains("ENTRYPOINT [\"/usr/local/bin/cs-server\"]"));

        for timeout in [unit_timeout, container_timeout] {
            assert!(
                Duration::from_secs(timeout) >= needed + Duration::from_secs(30),
                "a stop timeout of {timeout}s cuts the shutdown short"
            );
        }
        assert!(guide.contains(&format!("{unit_timeout}-second stop timeout")));
        assert!(guide.contains("`server.shutdown_countdown` + `server.shutdown_save_timeout` + 30 s"));
    }

    #[test]
    fn argon2_memory_must_cover_the_parallelism() {
        let mut params = PasswordHashConfig {
            memory_kib: 23,
            parallelism: 3,
            ..PasswordHashConfig::default()
        };
        assert!(validate_argon2(&params).is_err());
        params.memory_kib = 24;
        assert!(validate_argon2(&params).is_ok());
    }
}
