use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::io::{self, Read};
use std::net::{IpAddr, Ipv6Addr};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use cs_platform::crash::PanicsHandled;
use tokio::task::JoinHandle;
use tracing::instrument::WithSubscriber;

use super::blocklist::{Blocklist, ParsedBlocklist};
use super::clock::{Clock, SystemClock};
use super::config::{InvalidLimitsConfig, LimitsConfig};
use super::messages::MessageLimiter;
use super::{nanos, ticks};
use crate::{
    AdmissionCheck, AdmissionPermit, AdmissionRejected, AdmissionStage, ListenerConfig, PeerAddresses,
    PeerHook,
};

/// LIM-001's window for new connections.
const NEW_CONNECTION_WINDOW: Duration = Duration::from_secs(60);
/// Block list files larger than this are refused and the previous list stays in force.
const MAX_BLOCKLIST_BYTES: u64 = 16 * 1024 * 1024;
/// Expiry and log steps done by each admission or report; maintenance does the rest.
const HOUSEKEEPING_BUDGET: usize = 16;
/// Steps done by [`Limits::maintain`] per acquisition of the lock.
const MAINTENANCE_BATCH: usize = 1024;

/// Why a connection was refused at admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The address is in the block list file (LIM-004).
    Blocked,
    /// The address is blocked automatically after repeated violations (LIM-004).
    AutoBlocked,
    /// The server-wide connection limit is reached (LIM-002).
    ServerFull,
    /// The address table is full of addresses that must not be forgotten
    /// (connected, struck or blocked), so a new address cannot be tracked (fail closed).
    TableFull,
    /// The address has its maximum of concurrent connections (LIM-001).
    TooManyConnections,
    /// The address has used its new connections for the last minute (LIM-001).
    TooManyNewConnections,
}

/// A violation reported by another layer for an address (LIM-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Violation {
    /// A connection was closed for exceeding a 10 s message threshold (LIM-011).
    /// Counts as a strike towards an automatic block.
    FloodDisconnect,
    /// Messages were dropped by a token bucket (LIM-011). Logged, but not a strike.
    MessagesDropped(u64),
    /// A connection from the address ran past a NET-031 timeout (LIM-003) before its login
    /// completed: the TLS handshake, the first message or the login deadline. A slow or stalled
    /// client (slowloris) is cut at the timeout and this counts it as a strike towards an
    /// automatic block (LIM-004).
    Timeout,
    /// The address sent a frame over the frame limit or one that does not decode (NET-011,
    /// LIM-010), before or after login. Clients never send one, so it is a strike (LIM-004).
    MalformedFrame,
}

/// A snapshot of the shared limits state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitsStats {
    /// Admitted TCP connections still open (LIM-002).
    pub connections: u32,
    /// Entries in the per-address table (at most `max_tracked_addresses`).
    pub tracked_addresses: usize,
    /// Automatic blocks in force or not yet swept (at most `max_auto_blocks`).
    pub auto_blocks: usize,
    /// Addresses with logging state (at most `max_tracked_addresses`).
    pub logged_addresses: usize,
    /// Table entries evicted because the table was at its cap.
    pub evicted_addresses: u64,
    /// Entries in the block list currently in force.
    pub blocklist_entries: usize,
}

/// The outcome of a block list check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlocklistReload {
    /// No block list file is configured.
    NotConfigured,
    /// The file's modification time and length are unchanged since the last load.
    Unchanged,
    /// The file was read; malformed lines were skipped.
    Loaded { entries: usize, skipped: usize },
    /// The file no longer exists, so the list is now empty.
    Missing,
    /// The file could not be read; the previous list stays in force and the next
    /// check tries again.
    Failed,
}

/// [`Limits::spawn_maintenance`] was called outside a Tokio runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("limits maintenance needs a Tokio runtime")]
pub struct NoRuntime;

/// An address as the limits count it: an IPv4 address, or an IPv6 prefix of
/// `ipv6_prefix_len` bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Key {
    network: IpAddr,
    prefix: u8,
}

impl Key {
    fn new(ip: IpAddr, v6_prefix: u8) -> Self {
        match ip.to_canonical() {
            IpAddr::V4(v4) => Self {
                network: IpAddr::V4(v4),
                prefix: 32,
            },
            IpAddr::V6(v6) => {
                let mask = u128::MAX
                    .checked_shl(128u32.saturating_sub(u32::from(v6_prefix)))
                    .unwrap_or(0);
                Self {
                    network: IpAddr::V6(Ipv6Addr::from(u128::from(v6) & mask)),
                    prefix: v6_prefix,
                }
            }
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.network {
            IpAddr::V6(_) if self.prefix < 128 => write!(f, "{}/{}", self.network, self.prefix),
            network => write!(f, "{network}"),
        }
    }
}

/// The shared connection limits. Clones share state.
#[derive(Clone)]
pub struct Limits {
    shared: Arc<Shared>,
}

struct Shared {
    config: LimitsConfig,
    clock: Arc<dyn Clock>,
    epoch: Instant,
    costs: Arc<[(u16, u32)]>,
    v6_prefix: u8,
    state: Mutex<State>,
    blocklist_file: Mutex<FileState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileState {
    Unread,
    /// The version that was last read and parsed successfully.
    Loaded {
        modified: Option<SystemTime>,
        len: u64,
    },
    Missing,
    /// The last check failed; the next one retries.
    Failed,
}

/// Holds an admitted connection's counts until it is dropped. The listener keeps
/// it for the connection's lifetime, including the handshake.
pub struct AdmissionGuard {
    shared: Arc<Shared>,
    server_slot: bool,
    address: Option<Key>,
}

impl fmt::Debug for AdmissionGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdmissionGuard")
            .field("server_slot", &self.server_slot)
            .field("address", &self.address.map(|key| key.to_string()))
            .finish_non_exhaustive()
    }
}

impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        let now = self.shared.now();
        let mut state = self.shared.lock();
        if self.server_slot {
            state.connections = state.connections.saturating_sub(1);
        }
        if let Some(key) = self.address {
            state.release(key, now);
        }
    }
}

/// Runs block list polling and table maintenance until dropped.
#[derive(Debug)]
pub struct MaintenanceTask(JoinHandle<()>);

impl Drop for MaintenanceTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl fmt::Debug for Limits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Limits")
            .field("config", &self.shared.config)
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl Limits {
    /// Validate the configuration and load the block list file, if any.
    pub fn new(config: LimitsConfig) -> Result<Self, InvalidLimitsConfig> {
        Self::with_clock(config, Arc::new(SystemClock))
    }

    /// As [`Limits::new`], reading time from `clock`.
    pub fn with_clock(config: LimitsConfig, clock: Arc<dyn Clock>) -> Result<Self, InvalidLimitsConfig> {
        config.validate()?;
        let epoch = clock.now();
        let costs: Arc<[(u16, u32)]> = config
            .message_costs
            .iter()
            .map(|(&id, &cost)| (id, cost))
            .collect();
        let limits = Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State::new(&config)),
                v6_prefix: u8::try_from(config.ipv6_prefix_len).unwrap_or(128),
                config,
                clock,
                epoch,
                costs,
                blocklist_file: Mutex::new(FileState::Unread),
            }),
        };
        limits.reload_blocklist();
        Ok(limits)
    }

    pub fn config(&self) -> &LimitsConfig {
        &self.shared.config
    }

    /// Apply the transport settings to `listener` and install the admission check and the
    /// handshake timeout report.
    pub fn install(&self, listener: &mut ListenerConfig) {
        self.shared.config.apply_to(listener);
        listener.admission = Some(self.admission_check());
        listener.on_handshake_timeout = Some(self.timeout_hook());
        listener.connection.on_malformed_frame = Some(self.malformed_frame_hook());
    }

    /// The listener's handshake timeout hook: a connection whose PROXY preface and TLS handshake
    /// ran past the handshake timeout counts as a [`Violation::Timeout`] for its client address,
    /// the forwarded client behind a listed proxy (LIM-003, LIM-004, LIM-020).
    pub fn timeout_hook(&self) -> PeerHook {
        let limits = self.clone();
        Arc::new(move |peer: PeerAddresses| limits.report(peer.client.ip(), Violation::Timeout))
    }

    /// The connections' malformed frame hook: an oversized or undecodable frame counts as a
    /// [`Violation::MalformedFrame`] for the connection's client address, the forwarded client
    /// behind a listed proxy (LIM-004, LIM-010, LIM-020).
    pub fn malformed_frame_hook(&self) -> PeerHook {
        let limits = self.clone();
        Arc::new(move |peer: PeerAddresses| limits.report(peer.client.ip(), Violation::MalformedFrame))
    }

    /// The listener's admission hook. It returns an [`AdmissionGuard`] as the permit.
    pub fn admission_check(&self) -> AdmissionCheck {
        let limits = self.clone();
        Arc::new(move |stage, peer| match limits.admit(stage, peer) {
            Ok(guard) => Ok(Some(Box::new(guard) as AdmissionPermit)),
            Err(_) => Err(AdmissionRejected),
        })
    }

    /// Check one admission stage (LIM-001, LIM-002, LIM-004).
    ///
    /// - `TcpPeer { trusted_proxy: false }`: the peer is the canonical client. It takes a
    ///   server-wide slot and a per-address slot.
    /// - `TcpPeer { trusted_proxy: true }`: a listed proxy. It takes only a server-wide
    ///   slot; it is checked against the block list file but never limited per address.
    /// - `ForwardedClient`: the client behind a listed proxy. It takes a per-address slot,
    ///   unless the proxy names its own address (a connection of the proxy's own, such as a
    ///   health check that carries its addresses), which takes nothing more.
    ///
    /// Refusals because of the block list, an automatic block, the server-wide limit
    /// or a full table do not create table entries; they are counted in one
    /// aggregate line per `violation_log_interval`.
    pub fn admit(&self, stage: AdmissionStage, peer: PeerAddresses) -> Result<AdmissionGuard, Refusal> {
        let now = self.shared.now();
        let mut lines = Vec::new();
        let result = {
            let mut state = self.shared.lock();
            state.housekeeping(now, HOUSEKEEPING_BUDGET, &mut lines);
            let result = match stage {
                AdmissionStage::TcpPeer { trusted_proxy: true } => {
                    let ip = peer.transport.ip().to_canonical();
                    if state.blocklist.contains(ip) {
                        state.totals.refused_blocklist += 1;
                        Err(Refusal::Blocked)
                    } else if state.connections >= state.params.max_connections {
                        state.totals.refused_server_full += 1;
                        Err(Refusal::ServerFull)
                    } else {
                        state.connections += 1;
                        Ok((true, None))
                    }
                }
                AdmissionStage::TcpPeer { trusted_proxy: false } => {
                    let ip = peer.client.ip().to_canonical();
                    let key = self.shared.key(ip);
                    state
                        .admit_address(ip, key, true, now, &mut lines)
                        .map(|()| (true, Some(key)))
                }
                // The listed proxy names itself: a connection of its own, such as a health
                // check that carries the check connection's addresses. It was admitted as the
                // proxy at `TcpPeer`, and a listed proxy is never limited per address.
                AdmissionStage::ForwardedClient
                    if peer.client.ip().to_canonical() == peer.transport.ip().to_canonical() =>
                {
                    Ok((false, None))
                }
                AdmissionStage::ForwardedClient => {
                    let ip = peer.client.ip().to_canonical();
                    let key = self.shared.key(ip);
                    state
                        .admit_address(ip, key, false, now, &mut lines)
                        .map(|()| (false, Some(key)))
                }
            };
            state.flush_totals(now, &mut lines);
            result
        };
        emit(&lines);
        result.map(|(server_slot, address)| AdmissionGuard {
            shared: self.shared.clone(),
            server_slot,
            address,
        })
    }

    /// A per-connection message limiter that reports its violations for the
    /// connection's canonical client address.
    pub fn message_limiter(&self, peer: PeerAddresses) -> MessageLimiter {
        let limits = self.clone();
        let ip = peer.client.ip().to_canonical();
        MessageLimiter::build(
            &self.shared.config,
            self.shared.clock.clone(),
            self.shared.costs.clone(),
            Some(Box::new(move |violation| limits.report(ip, violation))),
        )
    }

    /// Count a violation for an address (LIM-020) and, for strikes, towards an
    /// automatic block (LIM-004).
    pub fn report(&self, ip: IpAddr, violation: Violation) {
        let kind = match violation {
            Violation::FloodDisconnect => Kind::Flood,
            Violation::Timeout => Kind::Timeout,
            Violation::MalformedFrame => Kind::Malformed,
            Violation::MessagesDropped(0) => return,
            Violation::MessagesDropped(count) => Kind::Dropped(count),
        };
        let now = self.shared.now();
        let key = self.shared.key(ip);
        let mut lines = Vec::new();
        {
            let mut state = self.shared.lock();
            state.housekeeping(now, HOUSEKEEPING_BUDGET, &mut lines);
            state.violate(key, kind, now, &mut lines);
            state.flush_totals(now, &mut lines);
        }
        emit(&lines);
    }

    /// Whether the address is refused by the block list or an automatic block.
    pub fn is_blocked(&self, ip: IpAddr) -> bool {
        let now = self.shared.now();
        let ip = ip.to_canonical();
        let key = self.shared.key(ip);
        let state = self.shared.lock();
        state.blocklist.contains(ip) || state.auto_blocked(key, now)
    }

    /// Expire idle entries and blocks and write violation lines that are due. The
    /// work is done in batches, releasing the lock between them, so a large expiry
    /// does not stall admission. Admissions and reports only do a little of it;
    /// run this periodically ([`Limits::spawn_maintenance`] does).
    pub fn maintain(&self) {
        loop {
            let now = self.shared.now();
            let mut lines = Vec::new();
            let more = self
                .shared
                .lock()
                .housekeeping(now, MAINTENANCE_BATCH, &mut lines);
            emit(&lines);
            if !more {
                break;
            }
        }
    }

    pub fn stats(&self) -> LimitsStats {
        let state = self.shared.lock();
        LimitsStats {
            connections: state.connections,
            tracked_addresses: state.table.len(),
            auto_blocks: state.blocks.len(),
            logged_addresses: state.log.states.len(),
            evicted_addresses: state.evicted,
            blocklist_entries: state.blocklist.len(),
        }
    }

    /// Reload the block list file if its modification time or length changed since
    /// the last successful load, or if the last attempt failed. This reads the file
    /// synchronously.
    pub fn reload_blocklist(&self) -> BlocklistReload {
        let Some(path) = &self.shared.config.blocklist_file else {
            return BlocklistReload::NotConfigured;
        };
        let mut file_state = self
            .shared
            .blocklist_file
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if *file_state != FileState::Missing {
                    tracing::warn!(path = %path.display(), "block list file not found; no addresses are blocked by it");
                    *file_state = FileState::Missing;
                    self.shared.lock().blocklist = Arc::new(Blocklist::default());
                }
                return BlocklistReload::Missing;
            }
            Err(error) => return fail(&mut file_state, path, &error),
        };
        let version = FileState::Loaded {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        };
        if *file_state == version {
            return BlocklistReload::Unchanged;
        }
        if metadata.len() > MAX_BLOCKLIST_BYTES {
            return fail(&mut file_state, path, &io::Error::other("file exceeds 16 MiB"));
        }
        match read_bounded(path) {
            Ok(bytes) => {
                let parsed = Blocklist::parse(&bytes);
                log_issues(path, &parsed);
                let reload = BlocklistReload::Loaded {
                    entries: parsed.list.len(),
                    skipped: parsed.skipped,
                };
                self.shared.lock().blocklist = Arc::new(parsed.list);
                // Recorded only now, so a failed read is retried at the next check.
                *file_state = version;
                reload
            }
            Err(error) => fail(&mut file_state, path, &error),
        }
    }

    /// Spawn a task on the current Tokio runtime that polls the block list at
    /// `blocklist_poll_interval` and runs [`Limits::maintain`]. The task stops when
    /// the returned value is dropped.
    pub fn spawn_maintenance(&self) -> Result<MaintenanceTask, NoRuntime> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| NoRuntime)?;
        let limits = self.clone();
        let period = self.shared.config.blocklist_poll_interval;
        let blocking = runtime.clone();
        Ok(MaintenanceTask(
            runtime.spawn(
                async move {
                    let mut ticker = tokio::time::interval(period);
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    ticker.tick().await;
                    loop {
                        ticker.tick().await;
                        let reload = limits.clone();
                        let dispatch = tracing::dispatcher::get_default(Clone::clone);
                        let read = move || {
                            // A panic fails this reload only, logged below (ENG-049).
                            let _handled = PanicsHandled::enter();
                            tracing::dispatcher::with_default(&dispatch, || reload.reload_blocklist())
                        };
                        if let Err(error) = blocking.spawn_blocking(read).await {
                            tracing::error!(%error, "block list reload failed");
                        }
                        limits.maintain();
                    }
                }
                .with_current_subscriber(),
            ),
        ))
    }
}

/// Record a failed check. It is logged once until a check succeeds, and retried.
fn fail(file_state: &mut FileState, path: &Path, error: &io::Error) -> BlocklistReload {
    if *file_state != FileState::Failed {
        tracing::warn!(path = %path.display(), %error, "block list file cannot be read; keeping the previous list");
        *file_state = FileState::Failed;
    }
    BlocklistReload::Failed
}

impl Shared {
    fn now(&self) -> u64 {
        ticks(self.clock.now(), self.epoch)
    }

    fn key(&self, ip: IpAddr) -> Key {
        Key::new(ip, self.v6_prefix)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_BLOCKLIST_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BLOCKLIST_BYTES {
        return Err(io::Error::other("file exceeds 16 MiB"));
    }
    Ok(bytes)
}

fn log_issues(path: &Path, parsed: &ParsedBlocklist) {
    for issue in &parsed.issues {
        tracing::warn!(path = %path.display(), line = issue.line, reason = issue.reason, "block list line skipped");
    }
    if parsed.skipped > parsed.issues.len() {
        tracing::warn!(
            path = %path.display(),
            more = parsed.skipped - parsed.issues.len(),
            "further malformed block list lines skipped"
        );
    }
    tracing::info!(
        path = %path.display(),
        entries = parsed.list.len(),
        skipped = parsed.skipped,
        "block list loaded"
    );
}

/// Counts since an address's last violation line (LIM-020).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    refused_concurrent: u64,
    refused_rate: u64,
    flood_disconnects: u64,
    messages_dropped: u64,
    timeouts: u64,
    malformed_frames: u64,
    auto_blocks: u64,
}

impl Counts {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Server-wide counts since the last aggregate line (LIM-020).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Totals {
    refused_blocklist: u64,
    refused_auto_blocked: u64,
    refused_server_full: u64,
    refused_table_full: u64,
    /// Automatic blocks not recorded because `max_auto_blocks` was reached.
    auto_blocks_not_recorded: u64,
    /// Strikes for addresses that could not be tracked because the table was full.
    untracked_strikes: u64,
    /// Violations not logged per address because the log state was full.
    unlogged_violations: u64,
}

impl Totals {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Concurrent,
    Rate,
    Flood,
    Dropped(u64),
    Timeout,
    Malformed,
}

impl Kind {
    fn is_strike(self) -> bool {
        matches!(
            self,
            Self::Concurrent | Self::Rate | Self::Flood | Self::Timeout | Self::Malformed
        )
    }
}

enum Line {
    Address(Key, Counts),
    Totals(Totals),
}

fn emit(lines: &[Line]) {
    for line in lines {
        match *line {
            Line::Address(key, counts) => tracing::warn!(
                address = %key,
                refused_concurrent = counts.refused_concurrent,
                refused_rate = counts.refused_rate,
                flood_disconnects = counts.flood_disconnects,
                messages_dropped = counts.messages_dropped,
                timeouts = counts.timeouts,
                malformed_frames = counts.malformed_frames,
                auto_blocks = counts.auto_blocks,
                "limit violations"
            ),
            Line::Totals(totals) => tracing::warn!(
                refused_blocklist = totals.refused_blocklist,
                refused_auto_blocked = totals.refused_auto_blocked,
                refused_server_full = totals.refused_server_full,
                refused_table_full = totals.refused_table_full,
                auto_blocks_not_recorded = totals.auto_blocks_not_recorded,
                untracked_strikes = totals.untracked_strikes,
                unlogged_violations = totals.unlogged_violations,
                "limit refusals"
            ),
        }
    }
}

/// Where a table entry sits in the eviction order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// Has live connections: never evicted.
    Live,
    /// Has strikes inside their window: never evicted before this time.
    Struck(u64),
    /// Evictable, in least-recently-touched order.
    Idle(u64),
}

#[derive(Debug)]
struct Entry {
    /// Admitted connections still open.
    live: u32,
    /// Admission times within the last minute, oldest first, at most the limit.
    admitted: VecDeque<u64>,
    /// Strike times within the auto-block window, oldest first.
    strikes: VecDeque<u64>,
    last_touch: u64,
    slot: Slot,
}

/// Per-address log state, kept apart from the table so that evicting and
/// re-creating an entry cannot reset an address's log interval.
#[derive(Debug, Default)]
struct LogState {
    next_log_at: u64,
    counts: Counts,
}

struct Logger {
    states: HashMap<Key, LogState>,
    /// Every state, by the time its interval ends.
    due: BTreeSet<(u64, Key)>,
    cap: usize,
    interval: u64,
}

impl Logger {
    fn record(&mut self, key: Key, kind: Kind, auto_block: bool, now: u64, lines: &mut Vec<Line>) -> bool {
        if !self.states.contains_key(&key) {
            if self.states.len() >= self.cap {
                self.sweep(now, HOUSEKEEPING_BUDGET, lines);
            }
            if self.states.len() >= self.cap {
                return false;
            }
            self.states.insert(key, LogState::default());
        }
        let Some(state) = self.states.get_mut(&key) else {
            return false;
        };
        let counts = &mut state.counts;
        match kind {
            Kind::Concurrent => counts.refused_concurrent += 1,
            Kind::Rate => counts.refused_rate += 1,
            Kind::Flood => counts.flood_disconnects += 1,
            Kind::Dropped(count) => counts.messages_dropped = counts.messages_dropped.saturating_add(count),
            Kind::Timeout => counts.timeouts += 1,
            Kind::Malformed => counts.malformed_frames += 1,
        }
        if auto_block {
            counts.auto_blocks += 1;
        }
        if now >= state.next_log_at {
            self.due.remove(&(state.next_log_at, key));
            lines.push(Line::Address(key, state.counts));
            state.counts = Counts::default();
            state.next_log_at = now.saturating_add(self.interval);
            self.due.insert((state.next_log_at, key));
        }
        true
    }

    /// Write pending counts whose interval ended and drop quiet states. Returns
    /// whether the budget ran out before the work did.
    fn sweep(&mut self, now: u64, budget: usize, lines: &mut Vec<Line>) -> bool {
        for _ in 0..budget {
            let Some(&(due, key)) = self.due.first() else {
                return false;
            };
            if due > now {
                return false;
            }
            self.due.pop_first();
            match self.states.get_mut(&key) {
                Some(state) if !state.counts.is_empty() => {
                    lines.push(Line::Address(key, state.counts));
                    state.counts = Counts::default();
                    state.next_log_at = now.saturating_add(self.interval);
                    self.due.insert((state.next_log_at, key));
                }
                _ => {
                    self.states.remove(&key);
                }
            }
        }
        true
    }
}

/// Configuration in the units the state uses.
struct Params {
    max_connections: u32,
    max_per_address: u32,
    max_new_per_minute: usize,
    strike_threshold: usize,
    strike_window: u64,
    block_duration: u64,
    interval: u64,
    table_cap: usize,
    block_cap: usize,
}

struct State {
    params: Params,
    connections: u32,
    table: HashMap<Key, Entry>,
    idle: BTreeMap<u64, Key>,
    struck: BTreeSet<(u64, Key)>,
    next_seq: u64,
    /// Automatic blocks, by end time, in their own bounded set.
    blocks: HashMap<Key, u64>,
    block_expiry: BTreeSet<(u64, Key)>,
    log: Logger,
    totals: Totals,
    totals_next_log: u64,
    blocklist: Arc<Blocklist>,
    evicted: u64,
}

fn to_usize(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

impl State {
    fn new(config: &LimitsConfig) -> Self {
        let interval = nanos(config.violation_log_interval);
        Self {
            params: Params {
                max_connections: config.max_connections,
                max_per_address: config.max_connections_per_ip,
                max_new_per_minute: to_usize(config.new_connections_per_ip_per_minute),
                strike_threshold: to_usize(config.auto_block_violations),
                strike_window: nanos(config.auto_block_window),
                block_duration: nanos(config.auto_block_duration),
                interval,
                table_cap: to_usize(config.max_tracked_addresses),
                block_cap: to_usize(config.max_auto_blocks),
            },
            connections: 0,
            table: HashMap::new(),
            idle: BTreeMap::new(),
            struck: BTreeSet::new(),
            next_seq: 0,
            blocks: HashMap::new(),
            block_expiry: BTreeSet::new(),
            log: Logger {
                states: HashMap::new(),
                due: BTreeSet::new(),
                cap: to_usize(config.max_tracked_addresses),
                interval,
            },
            totals: Totals::default(),
            totals_next_log: 0,
            blocklist: Arc::new(Blocklist::default()),
            evicted: 0,
        }
    }

    fn auto_blocked(&self, key: Key, now: u64) -> bool {
        self.blocks.get(&key).is_some_and(|&until| until > now)
    }

    fn admit_address(
        &mut self,
        ip: IpAddr,
        key: Key,
        server_slot: bool,
        now: u64,
        lines: &mut Vec<Line>,
    ) -> Result<(), Refusal> {
        if self.blocklist.contains(ip) {
            self.totals.refused_blocklist += 1;
            return Err(Refusal::Blocked);
        }
        if self.auto_blocked(key, now) {
            self.totals.refused_auto_blocked += 1;
            return Err(Refusal::AutoBlocked);
        }
        if server_slot && self.connections >= self.params.max_connections {
            self.totals.refused_server_full += 1;
            return Err(Refusal::ServerFull);
        }
        if !self.insert(key, now) {
            self.totals.refused_table_full += 1;
            return Err(Refusal::TableFull);
        }
        let window = nanos(NEW_CONNECTION_WINDOW);
        let (max_live, max_new) = (self.params.max_per_address, self.params.max_new_per_minute);
        let Some(entry) = self.table.get_mut(&key) else {
            return Err(Refusal::TableFull);
        };
        while entry
            .admitted
            .front()
            .is_some_and(|&admitted| now.saturating_sub(admitted) >= window)
        {
            entry.admitted.pop_front();
        }
        let refusal = if entry.live >= max_live {
            Some((Kind::Concurrent, Refusal::TooManyConnections))
        } else if entry.admitted.len() >= max_new {
            Some((Kind::Rate, Refusal::TooManyNewConnections))
        } else {
            None
        };
        if let Some((kind, refusal)) = refusal {
            self.violate(key, kind, now, lines);
            return Err(refusal);
        }
        entry.admitted.push_back(now);
        entry.live += 1;
        entry.last_touch = now;
        self.reindex(key, now);
        if server_slot {
            self.connections += 1;
        }
        Ok(())
    }

    /// Make sure the key has an entry. In a full table this evicts the least
    /// recently touched unprotected entry; if every entry is protected it fails.
    fn insert(&mut self, key: Key, now: u64) -> bool {
        if self.table.contains_key(&key) {
            return true;
        }
        if self.table.len() >= self.params.table_cap {
            let victim = match (self.idle.first_key_value(), self.struck.first()) {
                (Some((_, &oldest)), _) => Some(oldest),
                // A struck entry whose last strike left the window is no longer protected.
                (None, Some(&(until, struck))) if until <= now => Some(struck),
                _ => None,
            };
            let Some(victim) = victim else {
                return false;
            };
            self.remove(victim);
            self.evicted += 1;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.idle.insert(seq, key);
        self.table.insert(
            key,
            Entry {
                live: 0,
                admitted: VecDeque::new(),
                strikes: VecDeque::new(),
                last_touch: now,
                slot: Slot::Idle(seq),
            },
        );
        true
    }

    fn remove(&mut self, key: Key) {
        if let Some(entry) = self.table.remove(&key) {
            match entry.slot {
                Slot::Idle(seq) => {
                    self.idle.remove(&seq);
                }
                Slot::Struck(until) => {
                    self.struck.remove(&(until, key));
                }
                Slot::Live => {}
            }
        }
    }

    /// Recompute the entry's place in the eviction order after a change. An idle
    /// entry moves to the back of the order.
    fn reindex(&mut self, key: Key, now: u64) {
        let window = self.params.strike_window;
        let Some(entry) = self.table.get_mut(&key) else {
            return;
        };
        match entry.slot {
            Slot::Idle(seq) => {
                self.idle.remove(&seq);
            }
            Slot::Struck(until) => {
                self.struck.remove(&(until, key));
            }
            Slot::Live => {}
        }
        while entry
            .strikes
            .front()
            .is_some_and(|&strike| now.saturating_sub(strike) >= window)
        {
            entry.strikes.pop_front();
        }
        entry.slot = if entry.live > 0 {
            Slot::Live
        } else if let Some(&last) = entry.strikes.back() {
            let until = last.saturating_add(window);
            self.struck.insert((until, key));
            Slot::Struck(until)
        } else {
            let seq = self.next_seq;
            self.next_seq += 1;
            self.idle.insert(seq, key);
            Slot::Idle(seq)
        };
    }

    /// Release one live connection of an address.
    fn release(&mut self, key: Key, now: u64) {
        if let Some(entry) = self.table.get_mut(&key) {
            entry.live = entry.live.saturating_sub(1);
            entry.last_touch = now;
            self.reindex(key, now);
        }
    }

    /// Count a violation, apply strikes, and log if the address's interval allows.
    fn violate(&mut self, key: Key, kind: Kind, now: u64, lines: &mut Vec<Line>) {
        let mut auto_block = false;
        if kind.is_strike() {
            if self.insert(key, now)
                && let Some(entry) = self.table.get_mut(&key)
            {
                let window = self.params.strike_window;
                entry.last_touch = now;
                while entry
                    .strikes
                    .front()
                    .is_some_and(|&strike| now.saturating_sub(strike) >= window)
                {
                    entry.strikes.pop_front();
                }
                entry.strikes.push_back(now);
                if entry.strikes.len() >= self.params.strike_threshold {
                    entry.strikes.clear();
                    auto_block = self.block(key, now);
                }
                self.reindex(key, now);
            } else {
                self.totals.untracked_strikes += 1;
            }
        }
        if !self.log.record(key, kind, auto_block, now, lines) {
            self.totals.unlogged_violations += 1;
        }
    }

    /// Start an automatic block. At `max_auto_blocks` it is not recorded.
    fn block(&mut self, key: Key, now: u64) -> bool {
        let until = now.saturating_add(self.params.block_duration);
        if let Some(previous) = self.blocks.get(&key).copied() {
            self.block_expiry.remove(&(previous, key));
        } else {
            if self.blocks.len() >= self.params.block_cap {
                self.expire_blocks(now, HOUSEKEEPING_BUDGET);
            }
            if self.blocks.len() >= self.params.block_cap {
                self.totals.auto_blocks_not_recorded += 1;
                return false;
            }
        }
        self.blocks.insert(key, until);
        self.block_expiry.insert((until, key));
        true
    }

    fn expire_blocks(&mut self, now: u64, budget: usize) -> bool {
        for _ in 0..budget {
            match self.block_expiry.first() {
                Some(&(until, key)) if until <= now => {
                    self.block_expiry.pop_first();
                    self.blocks.remove(&key);
                }
                _ => return false,
            }
        }
        true
    }

    fn flush_totals(&mut self, now: u64, lines: &mut Vec<Line>) {
        if !self.totals.is_empty() && now >= self.totals_next_log {
            lines.push(Line::Totals(self.totals));
            self.totals = Totals::default();
            self.totals_next_log = now.saturating_add(self.params.interval);
        }
    }

    /// Up to `budget` steps of each kind of expiry and of due log lines. Returns
    /// whether any kind ran out of budget with work left.
    fn housekeeping(&mut self, now: u64, budget: usize, lines: &mut Vec<Line>) -> bool {
        let mut more = self.log.sweep(now, budget, lines);
        more |= self.expire_blocks(now, budget);
        // Struck entries whose last strike has left the window become evictable.
        let mut steps = 0;
        while let Some(&(until, key)) = self.struck.first()
            && until <= now
        {
            if steps == budget {
                more = true;
                break;
            }
            if self.table.contains_key(&key) {
                self.reindex(key, now);
            } else {
                self.struck.pop_first();
            }
            steps += 1;
        }
        // Idle entries are forgotten once their new-connection window has passed.
        let window = nanos(NEW_CONNECTION_WINDOW);
        let mut steps = 0;
        while let Some((_, &key)) = self.idle.first_key_value() {
            let expired = self
                .table
                .get(&key)
                .is_none_or(|entry| now.saturating_sub(entry.last_touch) >= window);
            if !expired {
                break;
            }
            if steps == budget {
                more = true;
                break;
            }
            if self.table.contains_key(&key) {
                self.remove(key);
            } else {
                self.idle.pop_first();
            }
            steps += 1;
        }
        self.flush_totals(now, lines);
        more
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// LIM-004: once their strikes leave the window, struck addresses become evictable again, at
    /// most 16 of them per admission or report (the rest wait for the next one or maintenance),
    /// so one call does bounded work however many strikes expire together.
    #[test]
    fn lim_004_one_call_releases_at_most_16_addresses_whose_strikes_expired() {
        let config = LimitsConfig::default();
        let mut state = State::new(&config);
        let mut lines = Vec::new();
        for n in 0..20u8 {
            let key = Key::new(IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, n)), 64);
            state.violate(key, Kind::Timeout, 0, &mut lines);
        }
        assert_eq!(state.struck.len(), 20);
        let expired = nanos(config.auto_block_window);
        assert!(state.housekeeping(expired, HOUSEKEEPING_BUDGET, &mut lines));
        assert_eq!(state.struck.len(), 20 - HOUSEKEEPING_BUDGET);
        state.housekeeping(expired, HOUSEKEEPING_BUDGET, &mut lines);
        assert!(state.struck.is_empty());
    }
}
