//! Server startup, login listener, and shutdown (SRV-001, SRV-003, NET-003).
//!
//! Shutdown (SRV-003) runs in two parts:
//! - [`Server::graceful_shutdown`]: refuse new logins at once (`HelloReject { maintenance }`),
//!   then count `[server] shutdown_countdown` down while every client in the world receives
//!   `Notice { kind: "system", text: "server.shutdown_countdown" }`
//!   ([`crate::ops::shutdown`]). The countdown ends early when a second signal arrives or no
//!   client is left.
//! - [`Server::shutdown`]: every session saves its online character through the world's
//!   departure save, then receives `Disconnect { shutdown }`; this waits at most
//!   `[server] shutdown_save_timeout`. Then the status socket closes and storage drains its
//!   queue and retries.
//!
//! [`Server::run_until_signal`] runs both on `SIGTERM` or Ctrl-C (and Ctrl-Break on Windows), or
//! each time the `--stop-file` appears. A second signal during the countdown skips straight to
//! the saves; a third returns [`ServerError::Forced`] at once. A console close or system shutdown
//! on Windows ([`ShutdownSignal::TerminateNow`]) acts as the second signal at once: no countdown,
//! straight to the saves, and the next signal is the third (Q-1651).
//!
//! A GM's `/shutdown <seconds>` and the operator's `cs-server shutdown [--countdown]` (through
//! the status socket, SRV-002) start the same shutdown with their own countdown. A second
//! `cs-server shutdown` skips the rest of the countdown as a second signal does; it never
//! forces an exit.
//!
//! Exit status of `cs-server run` ([`ServerError::exit_code`]): SRV-003's "exit 0" means a
//! clean shutdown, with every save confirmed and storage drained. A save phase that hits
//! `shutdown_save_timeout` still drains storage but exits 2 and logs the characters not
//! confirmed saved; a forced exit (third signal) exits 3. Supervisors can tell the cases apart.

use std::fs::{self, File};
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(feature = "test-hooks")]
mod harness;
mod reload;
#[cfg(feature = "test-hooks")]
mod replay;
#[cfg(feature = "test-hooks")]
mod replay_state;
#[cfg(feature = "test-hooks")]
pub use harness::{Harness, HarnessError};
#[cfg(feature = "test-hooks")]
pub use replay::{ReplayHookError, ReplayHookErrorKind, ReplayLoot};
#[cfg(feature = "test-hooks")]
mod wire_script;
#[cfg(feature = "test-hooks")]
pub use wire_script::{
    WIRE_SCRIPT_ACCOUNT, WIRE_SCRIPT_EXTENSION, WIRE_SCRIPT_EXTENSION_ID, WIRE_SCRIPT_PASSWORD,
    WIRE_SCRIPT_WORLD, WIRE_VARIANT_ACCOUNT_FAIL_LIMIT, WIRE_VARIANT_IP_FAIL_LIMIT, WireFlags,
    WireScriptOptions, WireTranscript, WireVariant, WireVariantInput, WireVariantServer, WireWorld,
    WorldOccupants,
};

use cs_net::AdmissionCheck;

#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub use crate::zone::{CombatTestCommand, CombatTestReply};
use cs_storage::{
    AccountId, CharId, Clock, DelayedStorage, EnqueueError, ReplyError, SqliteStorage, Storage, StorageError,
    StorageHandle, StorageWorker, SystemClock, WorldId, WriteDelayHandle, ZoneId, spawn_storage_task,
};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::oneshot;
use tracing::instrument::WithSubscriber as _;
use tracing::{error, info, warn};

use crate::config::{RedactedBytes, ServerConfig};
use crate::content::{self, ContentBundle, ContentError};
use crate::database::{DatabaseError, check_database, database_path, lock_database};
use crate::login::{BanEvent, LoginService, SessionRegistry, TicketStore, now};
use crate::net::{Network, NetworkSettings};
use crate::ops::shutdown::{CountdownEnd, countdown};
pub use crate::ops::stop_file::{StopFile, StopFileError};
use crate::ops::{self, Connections, LoginHooks, Ops, OpsError, StatusReport};
use crate::rules_provider::ZoneRulesProvider;
use crate::world;
use crate::zone::{self, Simulation};

pub(crate) use reload::ProfileReload;
pub use reload::ReloadReport;
pub use zone::{TickPhases, ZoneTickStats};

pub use crate::net::NetworkError;

/// Errors returned while starting, running, or shutting down [`Server`].
#[derive(Debug, Error)]
pub enum ServerError {
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
    #[error(transparent)]
    Content(#[from] ContentError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    Network(#[from] NetworkError),
    #[error(transparent)]
    StorageEnqueue(#[from] EnqueueError),
    #[error(transparent)]
    StorageReply(#[from] ReplyError),
    #[error("account ban task failed: {0}")]
    BanTask(#[source] tokio::task::JoinError),
    #[error("server startup task failed: {0}")]
    StartupTask(#[from] tokio::task::JoinError),
    #[error("profile reload task failed: {0}")]
    ReloadTask(#[source] tokio::task::JoinError),
    #[error("profile reload requires a running world server")]
    ReloadUnavailable,
    #[error("cannot write ready file {}: {source}", path.display())]
    ReadyFile { path: PathBuf, source: io::Error },
    #[error(transparent)]
    StopFile(#[from] StopFileError),
    #[error(transparent)]
    Ops(#[from] OpsError),
    #[error(
        "shutdown saves did not finish within [server] shutdown_save_timeout ({timeout:?}); not confirmed saved: {}",
        format_ids(unsaved)
    )]
    SavesTimedOut { timeout: Duration, unsaved: Vec<CharId> },
    #[error("a third shutdown signal stopped the server at once; saves in progress may be lost")]
    Forced,
}

/// Resolves when an operator asks to skip the countdown; never without a network.
async fn skip_requested(operator_skip: Option<&tokio::sync::Notify>) {
    match operator_skip {
        Some(notify) => notify.notified().await,
        None => std::future::pending().await,
    }
}

fn format_ids(ids: &[CharId]) -> String {
    if ids.is_empty() {
        return "no character was still saving (sessions were still closing)".to_owned();
    }
    ids.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

impl ServerError {
    /// The process exit status for this error (SRV-003):
    /// - 0 (no error): a clean shutdown; every save confirmed and storage drained.
    /// - 2: the shutdown saves timed out; storage still drained what was queued, but some
    ///   characters were not confirmed saved.
    /// - 3: a third signal forced an immediate exit; saves may be lost.
    /// - 4: the database failed its start-up check
    ///   ([`crate::database::DAMAGED_DATABASE_EXIT`]); nothing was started or written.
    /// - 1: any other failure.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::SavesTimedOut { .. } => 2,
            Self::Forced => 3,
            Self::Database(error) => error.exit_code(),
            _ => 1,
        }
    }

    /// Whether the start was refused because another process holds the database's run lock
    /// (SRV-002): a running server or an admin command.
    #[must_use]
    pub const fn is_locked(&self) -> bool {
        matches!(self, Self::Database(DatabaseError::Locked(_)))
    }
}

/// Server runtime holding validated configuration, verified content, the storage worker,
/// and the live login listener when started from disk.
#[derive(Debug)]
pub struct Server {
    config: ServerConfig,
    content: Arc<ContentBundle>,
    network: Option<Network>,
    simulation: Option<Arc<Simulation>>,
    profile_reload: Option<Arc<ProfileReload>>,
    /// Status line, status socket and shutdown state (SRV-003, SRV-030, SRV-031).
    ops: Option<Ops>,
    // Field order matters: dropping `storage` closes the bounded queue before `storage_worker`.
    storage: StorageHandle,
    storage_worker: StorageWorker,
    tls_key: Option<RedactedBytes>,
    _database_lock: Option<File>,
}

impl Server {
    /// Returns the world-scoped M11 clan service when the server is hosting this world.
    pub fn clans(&self, world: cs_storage::WorldId) -> Option<crate::clans::api::ClanService> {
        self.simulation.as_ref()?.clans(world).cloned()
    }

    /// Runs CSS-114 expiry with an injected UTC clock in acceptance tests.
    #[cfg(feature = "test-hooks")]
    pub async fn expire_mail_for_test(&self, world: cs_storage::WorldId, now: i64) {
        if let Some(social) = self.simulation.as_ref().and_then(|s| s.social(world)) {
            let _ = social.expire(now).await;
        }
    }

    /// Sets the UTC clock used for fortune draws in headless acceptance tests.
    #[cfg(feature = "test-hooks")]
    pub fn set_fortune_time_for_test(&self, time: i64) {
        if let Some(simulation) = &self.simulation {
            simulation
                .fortune_test_time
                .store(time, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Sets the UTC clock used to check carried item expiry in headless acceptance tests.
    #[cfg(feature = "test-hooks")]
    pub fn set_item_expiry_time_for_test(&self, time: i64) {
        if let Some(simulation) = &self.simulation {
            simulation
                .item_expiry_test_time
                .store(time, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Sets the running `mall.enabled` (MCS-081's `mall_shown`) without a profile change, as a profile
    /// reload sets it, for an embedded reference replay server (REF-020A, Q-1770). Call it before
    /// any character enters: open mall windows are not closed. `false` when not serving.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn set_mall_enabled_for_test(&self, enabled: bool) -> bool {
        let Some(simulation) = &self.simulation else {
            return false;
        };
        simulation.mall.set_enabled(enabled);
        true
    }

    /// Subscribes to each NPC kill's drop outcome in every zone (Q-1240: TST-042 step 3 reads it
    /// from the embedded server). Outcomes sent before the call are not replayed.
    #[cfg(feature = "test-hooks")]
    pub fn subscribe_drop_outcomes(&self) -> Option<tokio::sync::broadcast::Receiver<DropOutcome>> {
        self.simulation
            .as_ref()
            .map(|simulation| simulation.drop_outcomes.subscribe())
    }

    /// Loads content, opens and migrates SQLite, and binds the configured login listener.
    pub async fn start(config: ServerConfig) -> Result<Self, ServerError> {
        Self::start_with_admission(config, None).await
    }

    /// Start the server with an optional transport admission policy (LIM-001 to LIM-004).
    pub async fn start_with_admission(
        config: ServerConfig,
        admission: Option<AdmissionCheck>,
    ) -> Result<Self, ServerError> {
        Self::start_file_backed(config, admission, None).await
    }

    #[cfg(feature = "test-hooks")]
    pub async fn start_with_write_delay(
        config: ServerConfig,
        delay: WriteDelayHandle,
    ) -> Result<Self, ServerError> {
        Self::start_file_backed(config, None, Some(delay)).await
    }

    async fn start_file_backed(
        config: ServerConfig,
        admission: Option<AdmissionCheck>,
        delay: Option<WriteDelayHandle>,
    ) -> Result<Self, ServerError> {
        config.check_auto_register()?;
        config.check_war_config()?;
        let (server, settings, world_data) = tokio::task::spawn_blocking(move || {
            let content = content::load_content(&config.content)?;
            let settings = NetworkSettings::load(&config, &content)?;
            let db = database_path(&config.storage.path, true)?;
            let lock = lock_database(&db)?;
            // OPS-031: a damaged file is refused before migrations or the server write to it.
            check_database(&db, config.storage.busy_timeout)?;
            let storage_cfg = config.storage_config(content.retention_config());
            let sqlite = SqliteStorage::open(&db, storage_cfg, Arc::new(SystemClock))?;
            sqlite.discard_ground_familiars()?;
            let server = if let Some(delay) = delay {
                Self::from_storage(
                    config,
                    content,
                    DelayedStorage::with_handle(sqlite, delay),
                    Some(lock),
                )?
            } else {
                Self::from_storage(config, content, sqlite, Some(lock))?
            };
            let world_data =
                world::WorldData::load(&server.content, &server.config, server.storage.clone(), db)?;
            Ok::<_, ServerError>((server, settings, world_data))
        })
        .await??;
        server.start_network(settings, world_data, admission).await
    }

    /// The part of start-up after content and storage are open: the world services, the status
    /// socket and the listeners. Every way of starting a serving server ends here.
    async fn start_network(
        self,
        mut settings: NetworkSettings,
        world_data: world::WorldData,
        admission: Option<AdmissionCheck>,
    ) -> Result<Self, ServerError> {
        let mut server = self;
        server.tls_key = settings.tls_key.take();
        server.simulation = Some(world_data.simulation.clone());
        let reload = Arc::new(ProfileReload::new(
            server.config.clone(),
            server.content.clone(),
            world_data.simulation.clone(),
            server.storage.clone(),
        ));
        server.profile_reload = Some(reload.clone());
        // Bind the status socket before the listeners so that a bad path fails start-up early.
        let bound = ops::bind(&server.config)?;
        let login = LoginService::new(server.config.login.clone(), server.storage.clone())
            .map_err(NetworkError::HashPool)?;
        let (sessions, bans, lockouts) = (login.sessions.clone(), login.bans.clone(), login.lockouts());
        let (simulation, maps) = (world_data.simulation.clone(), world_data.maps.clone());
        let connections = Arc::new(Connections::default());
        let network = Network::start(
            &server.config,
            login,
            settings,
            world_data,
            server.storage.clone(),
            admission,
            connections.clone(),
        )
        .await?;
        let hooks = LoginHooks {
            sessions,
            bans,
            lockouts,
            simulation,
            maps,
            reload,
            shutdown: network.shutdown_control(),
        };
        server.ops = Some(Ops::start(
            bound,
            &server.config,
            connections,
            network.worlds().to_vec(),
            server.storage.clone(),
            hooks,
        ));
        server.network = Some(network);
        Ok(server)
    }

    /// Starts the server with in-memory SQLite storage for headless tests (ARCH-003).
    pub fn start_in_memory(config: ServerConfig) -> Result<Self, ServerError> {
        config.check_war_config()?;
        let content = content::load_content(&config.content)?;
        let storage_cfg = config.storage_config(content.retention_config());
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let sqlite = SqliteStorage::open_in_memory(storage_cfg, clock)?;
        Self::from_storage(config, content, sqlite, None)
    }

    fn from_storage(
        config: ServerConfig,
        content: ContentBundle,
        sqlite: impl Storage + 'static,
        database_lock: Option<File>,
    ) -> Result<Self, ServerError> {
        if let cs_storage::world::WorldResponse::Seal(cs_storage::seals::Response::Consistency(issues)) =
            sqlite.world_request(&cs_storage::world::WorldRequest::Seal(
                cs_storage::seals::Request::Check,
            ))?
        {
            for issue in issues {
                tracing::warn!(?issue, "character seal consistency check");
            }
        }
        let (handle, worker) = spawn_storage_task(sqlite, config.storage.task.clone())?;
        Ok(Self {
            config,
            content: Arc::new(content),
            network: None,
            simulation: None,
            profile_reload: None,
            ops: None,
            storage: handle,
            storage_worker: worker,
            tls_key: None,
            _database_lock: database_lock,
        })
    }

    /// Validated server configuration.
    #[must_use]
    pub const fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Verified release, profile, tables and hosted zones.
    #[must_use]
    pub const fn content(&self) -> &Arc<ContentBundle> {
        &self.content
    }

    /// Non-blocking handle to the bounded storage worker thread (ARCH-081).
    #[must_use]
    pub const fn storage(&self) -> &StorageHandle {
        &self.storage
    }

    /// Tick work time and dropped movement inputs, by world and zone.
    #[must_use]
    pub fn zone_tick_stats(&self) -> Vec<ZoneTickStats> {
        self.simulation
            .as_ref()
            .map_or_else(Vec::new, |simulation| simulation.tick_stats())
    }

    /// Installs the provider used for subsequent entries and refreshes. Call
    /// [`Self::rules_changed`] for affected zones if players are already present.
    /// Returns `false` when the server has no running simulation.
    pub fn register_zone_rules_provider(&self, provider: Arc<dyn ZoneRulesProvider>) -> bool {
        let Some(simulation) = &self.simulation else {
            return false;
        };
        simulation.register_zone_rules_provider(provider);
        true
    }

    /// Refreshes the rules of every resident in this zone across hosted worlds.
    /// Publish provider state before calling this. Players still loading get the
    /// current rules as part of their entry sequence.
    pub async fn rules_changed(&self, zone: ZoneId) {
        if let Some(simulation) = &self.simulation {
            simulation.rules_changed(zone).await;
        }
    }

    /// Refreshes the rules of one character if they are resident in this zone.
    pub async fn player_rules_changed(&self, zone: ZoneId, player: CharId) {
        if let Some(simulation) = &self.simulation {
            simulation.player_rules_changed(zone, player).await;
        }
    }

    #[cfg(feature = "test-hooks")]
    pub async fn set_character_speed_factor(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        factor: f32,
    ) -> bool {
        match self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        {
            Some(zone) => zone.set_speed_factor(character, factor).await.is_ok(),
            None => false,
        }
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn set_character_movement_locks_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        [stunned, rooted, in_room]: [bool; 3],
    ) -> bool {
        let Some(zone) = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        else {
            return false;
        };
        zone.set_movement_locks(
            character,
            zone::MovementLocks {
                stunned,
                rooted,
                in_room,
            },
        )
        .await
        .is_ok()
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn set_character_gm_level_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        level: cs_storage::GmLevel,
    ) -> bool {
        let Some(simulation) = &self.simulation else {
            return false;
        };
        let Some(session) = simulation
            .world_sessions(world)
            .into_iter()
            .find(|entry| entry.char_id == character && entry.state.borrow().zone == zone)
        else {
            return false;
        };
        simulation.update_gm_level(world, &session, level).await
    }

    /// Simulates a full (`full`) or drained outbound queue for the world session of `character`:
    /// while full, its unreliable messages (NET-032: far `EntityMove`, `PartyVitals`,
    /// `PartyPositions`) are dropped and its reliable ones are sent as before. False when the
    /// character has no world session.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn set_outbound_full_for_test(&self, world: WorldId, character: CharId, full: bool) -> bool {
        let Some(simulation) = &self.simulation else {
            return false;
        };
        let Some(session) = simulation
            .world_sessions(world)
            .into_iter()
            .find(|entry| entry.char_id == character)
        else {
            return false;
        };
        session.set_outbound_full_for_test(full);
        true
    }

    /// The counters of `character`'s world connection: how often sends woke its writer
    /// (SRV-010A: once per batch), whether its reliable reserve ran out. `None` when the
    /// character has no world session.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn connection_stats_for_test(
        &self,
        world: WorldId,
        character: CharId,
    ) -> Option<cs_net::ConnectionStats> {
        self.simulation
            .as_ref()?
            .world_sessions(world)
            .into_iter()
            .find(|entry| entry.char_id == character)
            .map(|session| session.connection_stats_for_test())
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn zone_identity_for_test(
        &self,
        world: WorldId,
        name: &str,
    ) -> Option<(CharId, cs_proto::EntityId, ZoneId)> {
        let session = self.simulation.as_ref()?.session_by_name(world, name)?;
        Some((session.char_id, session.entity, session.resident_zone()?))
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn interest_output_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        observer: CharId,
        recipient: CharId,
    ) -> Option<(
        cs_proto::EntityId,
        impl Fn(cs_proto::ServerMessage) -> bool + use<>,
    )> {
        let zone = self.simulation.as_ref()?.zone(world, zone)?;
        let peer = zone
            .entities_in_interest(observer)
            .await
            .ok()?
            .into_iter()
            .find(|peer| peer.char_id == recipient)?;
        let id = zone.entity_id(recipient).await.ok()?;
        (id == peer.entity).then_some((id, move |message| peer.output.send(message)))
    }

    /// Apply a live administrative ban. Ban writers use this method so the storage
    /// commit and subscriber notification complete together even if the caller stops waiting.
    pub async fn ban_account(
        &self,
        account: AccountId,
        until: Option<i64>,
        reason: Option<String>,
    ) -> Result<(), ServerError> {
        let bans = self.network.as_ref().map(|network| network.login().bans.clone());
        let storage = self.storage.clone();
        tokio::spawn(crate::panics::handled(async move {
            storage.ban_account(account, until, reason)?.await?;
            if let Some(bans) = bans {
                // No receivers means there are no login transports to notify.
                let _ = bans.send(BanEvent { account, until });
            }
            info!(event = "account_ban", account_id = %account, ?until, time = now(), "applied live account ban");
            Ok(())
        }.with_current_subscriber())).await.map_err(ServerError::BanTask)?
    }

    /// Loaded TLS key for the file-backed server's transport.
    #[must_use]
    pub fn tls_key(&self) -> Option<&RedactedBytes> {
        self.tls_key.as_ref()
    }

    /// The bound login address, including the assigned port if configured as zero.
    #[must_use]
    pub fn login_addr(&self) -> Option<SocketAddr> {
        self.network.as_ref().map(Network::local_addr)
    }

    /// Actual endpoint for the world, including a port assigned by the OS.
    #[must_use]
    pub fn world_addr(&self, world: WorldId) -> Option<SocketAddr> {
        self.network.as_ref()?.world_addr(world)
    }

    /// Silently discarded world requests, including stale requests and ineligible stall adverts.
    #[must_use]
    pub fn stale_world_requests(&self) -> u64 {
        self.network.as_ref().map_or(0, Network::world_drops)
    }

    /// The shared connection limits of the running listeners (spec 45), for tests that check
    /// which address a limit counted: `is_blocked` and `stats`.
    #[cfg(feature = "test-hooks")]
    #[must_use]
    pub fn limits_for_test(&self) -> Option<cs_net::limits::Limits> {
        self.network.as_ref().map(|network| network.limits().clone())
    }

    /// Hold or release the password hashing threads: while held, admitted logins wait in their
    /// hash slots, so a test can fill the queue (ACC-003). Release before shutting down.
    #[cfg(feature = "test-hooks")]
    pub fn hold_password_hashing_for_test(&self, held: bool) {
        if let Some(network) = &self.network {
            network.login().hold_hashing_for_test(held);
        }
    }

    /// Password jobs admitted to the hashing pool and not yet finished (ACC-003).
    #[cfg(feature = "test-hooks")]
    #[must_use]
    pub fn password_jobs_for_test(&self) -> usize {
        self.network
            .as_ref()
            .map_or(0, |network| network.login().hash_jobs_for_test())
    }

    /// Takes every free place in world `world`, as admitted characters would, until the slots
    /// drop: the world is full (SES-001, SES-005).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn fill_world_for_test(&self, world: WorldId) -> Option<Vec<crate::zone::PopulationSlot>> {
        self.network.as_ref()?.fill_world_for_test(world)
    }

    /// Changes the status of world `world` while the server runs (SES-005, SES-006); `false`
    /// when the server does not host it.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn set_world_status_for_test(
        &self,
        world: WorldId,
        status: crate::config::WorldStatus,
    ) -> bool {
        self.network
            .as_ref()
            .is_some_and(|network| network.set_world_status_for_test(world, status))
    }

    /// Takes the password hashing slots new sources may take until the guard drops, so only
    /// returning sources are admitted (ACC-003, Q-1685).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn fill_new_source_hash_slots_for_test(&self) -> Option<crate::login::FilledSlots> {
        self.network
            .as_ref()
            .map(|network| network.login().fill_new_source_hash_slots_for_test())
    }

    /// Forgets the login failure counts, lockouts, registration charges and returning sources,
    /// as a restart does (ACC-003 to ACC-005).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn forget_login_limits_for_test(&self) {
        if let Some(network) = &self.network {
            network.login().forget_limits_for_test();
        }
    }

    /// Update the combat flag of a resident for the M5 test hook and future combat simulation.
    #[cfg(feature = "test-hooks")]
    pub async fn set_character_combat(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        active: bool,
    ) -> bool {
        match &self.network {
            Some(network) => {
                network
                    .combat(world, zone, character, zone::CombatEvent::Set(active))
                    .await
            }
            None => false,
        }
    }

    /// Notify the resident's session that a hit cancels any logout countdown.
    #[cfg(feature = "test-hooks")]
    pub async fn interrupt_character_logout(&self, world: WorldId, zone: ZoneId, character: CharId) -> bool {
        match &self.network {
            Some(network) => {
                network
                    .combat(world, zone, character, zone::CombatEvent::Hit)
                    .await
            }
            None => false,
        }
    }

    /// Run one war tick (`war::TICK`) in every hosted world now: schedules, closing steps,
    /// head counts, waves and the other timed war work at the war clock's current time. Returns
    /// false when the server is not serving.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn war_tick_for_test(&self) -> bool {
        match &self.network {
            Some(network) => {
                network.war_tick_for_test().await;
                true
            }
            None => false,
        }
    }

    /// Runs one status-socket request line (SRV-031) on the world command path (`notice`,
    /// `reload-notices`, `war open|close|list`) without the socket: the output, or the error.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn operator_for_test(&self, line: &str) -> Result<String, String> {
        match &self.network {
            Some(network) => network.operator_for_test(line.as_bytes()).await,
            None => Err("the server is not serving".into()),
        }
    }

    /// Runs one status-socket request line (SRV-031) as the socket does once it has read it:
    /// every live admin command (`account`, `character`, `clan`, `mail`, `mall`, `notice`,
    /// `war`, `reload`) and `status`, without the socket. The output, or the error.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn admin_for_test(&self, line: &str) -> Result<String, String> {
        match &self.ops {
            Some(ops) => ops.admin_lines().run(line).await,
            None => Err("the server is not serving".into()),
        }
    }

    /// [`Self::admin_for_test`] as a handle that outlives the borrow, for request lines sent
    /// while the server runs until a signal (`shutdown` among them). None when not serving.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn admin_lines_for_test(&self) -> Option<crate::ops::AdminLines> {
        self.ops.as_ref().map(crate::ops::Ops::admin_lines)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn test_combat(
        &self,
        world: WorldId,
        zone: ZoneId,
        command: CombatTestCommand,
    ) -> Option<CombatTestReply> {
        self.test_combat_in_room(world, zone, 0, command).await
    }

    /// Opens an event room of `zone` in `world` (ROM-003), the lowest free number or `room`, through the registry's
    /// pacing, and waits until its zone is ready: its number.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn open_room_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        room: Option<u16>,
    ) -> Result<u16, String> {
        let simulation = self.simulation.as_ref().ok_or("no simulation")?;
        let network = self.network.as_ref().ok_or("the server is not serving")?;
        let rooms = simulation.rooms(world).ok_or("no such world")?;
        let key = crate::event_rooms::moves::request(simulation, world, zone, room)
            .map_err(|error| error.to_string())?;
        loop {
            let seen = rooms.change_count();
            network.pump_rooms_for_test().await;
            if rooms.handle(key).is_some() {
                return Ok(key.room);
            }
            if !rooms.is_open(key) {
                return Err(crate::event_rooms::RoomError::Failed.to_string());
            }
            rooms.changed_since(seen).await;
        }
    }

    /// One turn of every world's event rooms (ROM-003) at the war clock's time, as the war tick takes it.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn pump_rooms_for_test(&self) -> bool {
        match &self.network {
            Some(network) => {
                network.pump_rooms_for_test().await;
                true
            }
            None => false,
        }
    }

    /// Moves the online character `name` into an open event room (ROM-014) as a member of `nation`'s team (0: an
    /// onlooker), storing its return place (ROM-005).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn enter_room_for_test(
        &self,
        world: WorldId,
        name: &str,
        zone: ZoneId,
        room: u16,
        nation: u8,
    ) -> Result<(), String> {
        let simulation = self.simulation.as_ref().ok_or("no simulation")?;
        let player = simulation.session_by_name(world, name).ok_or("no such player")?;
        let entry = crate::zone::RoomEntry {
            key: crate::zone::ZoneKey::new(zone, room),
            event: 0,
            run: 0,
            nation,
            rejoin: true,
            at: None,
        };
        crate::event_rooms::moves::enter(simulation, world, &player, entry)
            .await
            .map_err(|error| error.to_string())
    }

    /// Moves everyone out of an event room and closes it (ROM-041 `room end`); how many were moved.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn end_room_for_test(&self, world: WorldId, zone: ZoneId, room: u16) -> Result<usize, String> {
        let simulation = self.simulation.as_ref().ok_or("no simulation")?;
        let rooms = simulation.rooms(world).ok_or("no such world")?;
        let key = crate::zone::ZoneKey::new(zone, room);
        let mut seen = rooms.change_count();
        let moved = crate::event_rooms::moves::end(simulation, world, key)
            .await
            .map_err(|error| error.to_string())?;
        // The number is free once the room's task has ended.
        while rooms.is_numbered(key) {
            seen = rooms.changed_since(seen).await;
        }
        Ok(moved)
    }

    /// ROM-004: the zones whose room 0 refuses ordinary entry, as events with `only_rooms` would set them.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn set_only_rooms_for_test(&self, world: WorldId, zones: &[ZoneId]) -> bool {
        self.simulation
            .as_ref()
            .and_then(|simulation| simulation.rooms(world))
            .map(|rooms| rooms.set_only_rooms(zones.iter().copied().collect()))
            .is_some()
    }

    /// The zone and event room the online character `name` is resident in (room 0: the ordinary zone).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn resident_room_for_test(&self, world: WorldId, name: &str) -> Option<(ZoneId, u16)> {
        let key = self
            .simulation
            .as_ref()?
            .session_by_name(world, name)?
            .resident_key()?;
        Some((key.zone, key.room))
    }

    /// T-ROM-05: pays a decided event room's rewards again: how many were paid now and how many had been paid before.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn pay_room_again_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        room: u16,
    ) -> Option<(usize, usize)> {
        let simulation = self.simulation.as_ref()?;
        crate::event_rooms::results::pay_again_for_test(
            simulation,
            world,
            crate::zone::ZoneKey::new(zone, room),
        )
        .await
    }

    /// Holds (or releases) the payments of event room `room`'s result, so that a test sees the room while it pays.
    /// False when the room plays no event.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn hold_room_pay_for_test(&self, world: WorldId, zone: ZoneId, room: u16, hold: bool) -> bool {
        self.simulation
            .as_ref()
            .and_then(|simulation| simulation.rooms(world))
            .and_then(|rooms| {
                rooms
                    .signups()
                    .plays
                    .get_mut(&crate::zone::ZoneKey::new(zone, room))
                    .map(|play| play.hold_pay = hold)
            })
            .is_some()
    }

    /// Whether event room `room` of `zone` is open (numbered and not closing).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn room_open_for_test(&self, world: WorldId, zone: ZoneId, room: u16) -> bool {
        self.simulation
            .as_ref()
            .and_then(|simulation| simulation.rooms(world))
            .is_some_and(|rooms| rooms.is_open(crate::zone::ZoneKey::new(zone, room)))
    }

    /// Stops an event room's zone task as a failure would (ROM-006), and waits until the registry has heard.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn fail_room_for_test(&self, world: WorldId, zone: ZoneId, room: u16) -> bool {
        let Some(simulation) = self.simulation.as_ref() else {
            return false;
        };
        let Some(rooms) = simulation.rooms(world) else {
            return false;
        };
        let key = crate::zone::ZoneKey::new(zone, room);
        let Some(handle) = simulation.zone_at(world, key) else {
            return false;
        };
        let mut seen = rooms.change_count();
        if !handle.panic_for_test().await {
            return false;
        }
        while rooms.is_numbered(key) {
            seen = rooms.changed_since(seen).await;
        }
        true
    }

    /// [`Self::test_combat`] in one event room of a zone (ROM-001); room 0 is the ordinary zone.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn test_combat_in_room(
        &self,
        world: WorldId,
        zone: ZoneId,
        room: u16,
        command: CombatTestCommand,
    ) -> Option<CombatTestReply> {
        self.simulation
            .as_ref()?
            .zone_at(world, crate::zone::ZoneKey::new(zone, room))?
            .test_combat(command)
            .await
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn put_items_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        item: u32,
        count: u32,
        check_capacity: bool,
    ) -> cs_proto::ItemCode {
        let Some(handle) = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        else {
            return cs_proto::ItemCode::Stale;
        };
        handle
            .give_items(character, item, count, None, check_capacity)
            .await
            .map_or_else(Into::into, |()| cs_proto::ItemCode::Ok)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn take_items_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        serial: u64,
        count: u32,
        seq: Option<u16>,
    ) -> cs_proto::ItemCode {
        let Some(handle) = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        else {
            return cs_proto::ItemCode::Stale;
        };
        handle
            .edit_inventory(character, zone::inventory::Edit::Take { serial, count }, seq)
            .await
            .map_or_else(Into::into, |()| cs_proto::ItemCode::Ok)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn consume_items_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        item: u32,
        count: u32,
        skill: bool,
    ) -> cs_proto::ItemCode {
        let Some(handle) = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        else {
            return cs_proto::ItemCode::Stale;
        };
        let source = if skill {
            zone::inventory::ConsumeSource::Skill
        } else {
            zone::inventory::ConsumeSource::Script
        };
        handle
            .take_item_number(character, item, count, source)
            .await
            .map_or_else(Into::into, |()| cs_proto::ItemCode::Ok)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn has_items_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        item: u32,
        count: u32,
    ) -> bool {
        let Some(handle) = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        else {
            return false;
        };
        handle.has_items(character, item, count).await
    }

    /// Holds (`Some(true)`) or releases item writes' replies and the zone's queued warps (a
    /// warp's own write, Q-2417); gives whether the character has an item write pending or a
    /// warp queued, and whether it is frozen.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn test_item_transfers(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        hold_replies: Option<bool>,
    ) -> Option<(bool, bool)> {
        self.simulation
            .as_ref()?
            .zone(world, zone)?
            .test_item_transfers(character, hold_replies)
            .await
    }

    /// Holds (`true`) or releases (`false`) the announcement of zone changes: while held, a
    /// world session leaves a zone change its zone has made unannounced, so the character stays
    /// between zones (no `ZoneChange` sent) until the next request after the release. Gives
    /// the previous setting; false without a simulation.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn test_hold_zone_changes(&self, held: bool) -> bool {
        self.simulation.as_ref().is_some_and(|simulation| {
            simulation
                .hold_zone_changes
                .swap(held, std::sync::atomic::Ordering::SeqCst)
        })
    }

    /// WAR-042 (Q-1671) race gates: closes or opens (`Some`) the gate that holds war kill
    /// awards' offline writes and the gate that holds character selections, then gives the
    /// offline writes waiting, the offline writes finished and the selections waiting.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn test_award_race(
        &self,
        offline: Option<bool>,
        selection: Option<bool>,
    ) -> Option<(usize, usize, usize)> {
        let gates = &self.simulation.as_ref()?.award_race;
        let offline = gates.offline.set(offline);
        let selection = gates.selection.set(selection);
        Some((offline.waiting, offline.finished, selection.waiting))
    }

    /// WAR-042 (Q-1671) offline write rounds: closes or opens (`Some`) the gate that holds an
    /// offline write which found its character selected or present before it hands the awards
    /// back, then gives the offline writes waiting there and the character selections that
    /// ended without registering a session.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn test_award_hand_back(&self, held: Option<bool>) -> Option<(usize, usize)> {
        let gates = &self.simulation.as_ref()?.award_race;
        let hand_back = gates.hand_back.set(held);
        Some((hand_back.waiting, gates.selection.set(None).finished))
    }

    /// WAR-042 (Q-1671): makes the next selection of `character` fail once it is listed as
    /// selecting and its stored character is loaded (the connection is closed with
    /// `Disconnect { other }`), so that it ends without registering a session. False without a
    /// simulation.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn test_fail_next_selection(&self, character: CharId) -> bool {
        self.simulation.as_ref().is_some_and(|simulation| {
            *simulation
                .award_race
                .failing_selection
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(character);
            true
        })
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn open_storage_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        npc: cs_proto::EntityId,
    ) -> bool {
        self.simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
            .is_some_and(|handle| handle.open_storage(character, npc))
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn install_storage_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        npc: cs_proto::EntityId,
        owner: cs_storage::StorageOwner,
        area: u8,
    ) -> cs_proto::ItemCode {
        let Some(handle) = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        else {
            return cs_proto::ItemCode::Stale;
        };
        let Ok(load) = self.storage().open_item_storage(owner, area, zone) else {
            return cs_proto::ItemCode::Other;
        };
        let Ok(holdings) = load.await else {
            return cs_proto::ItemCode::Other;
        };
        handle
            .install_item_storage(
                character,
                zone::inventory::StorageSession {
                    npc,
                    owner,
                    area,
                    holdings,
                    records: Vec::new(),
                    skip_range_check: true,
                },
            )
            .await
            .map_or_else(Into::into, |()| cs_proto::ItemCode::Ok)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn open_service_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        npc: cs_proto::EntityId,
        service: u16,
    ) -> cs_proto::ItemCode {
        self.open_service_hook(world, zone, character, npc, service, true)
            .await
    }

    /// As `open_service_for_test`, but without the NPC range check: the window opens the way an
    /// operator would open it for a character standing anywhere in the zone. The other checks
    /// (alive, not trading, no pending transfer, a live NPC, a known service) still apply. The
    /// window stays open at any distance from the NPC, as a client window opened with
    /// no NPC did: the periodic range check and the window's service requests skip the NPC's
    /// distance, for this window only (Q-2248, REF-030). It still closes as any other window
    /// does (death, trade, the NPC gone, a new window, the client's close).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn open_service_anywhere_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        npc: cs_proto::EntityId,
        service: u16,
    ) -> cs_proto::ItemCode {
        self.open_service_hook(world, zone, character, npc, service, false)
            .await
    }

    #[cfg(feature = "test-hooks")]
    async fn open_service_hook(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        npc: cs_proto::EntityId,
        service: u16,
        check_range: bool,
    ) -> cs_proto::ItemCode {
        let Some(handle) = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        else {
            return cs_proto::ItemCode::Stale;
        };
        handle
            .open_service(character, npc, service, check_range)
            .await
            .map_or_else(Into::into, |()| cs_proto::ItemCode::Ok)
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub async fn transfer_items_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        plan: cs_storage::ItemTransfer,
    ) -> cs_proto::ItemCode {
        let Some(handle) = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
        else {
            return cs_proto::ItemCode::Stale;
        };
        handle
            .commit_item_transfer(plan)
            .await
            .map_or_else(Into::into, |()| cs_proto::ItemCode::Ok)
    }

    /// Inject a failure and wait for the supervisor to mark the zone unavailable.
    #[cfg(feature = "test-hooks")]
    pub async fn panic_zone(&self, world: WorldId, zone: ZoneId) -> bool {
        match &self.network {
            Some(network) => network.panic_zone(world, zone).await,
            None => false,
        }
    }

    /// Enable or disable maintenance for new Hello and Login requests.
    pub fn set_login_maintenance(&self, active: bool) {
        if let Some(network) = &self.network {
            network.login().set_maintenance(active);
        }
    }

    /// The ticket store used to hand off authenticated accounts to the world role.
    #[must_use]
    pub fn tickets(&self) -> Option<Arc<TicketStore>> {
        self.network
            .as_ref()
            .map(|network| network.login().tickets.clone())
    }

    /// Registry shared by authenticated login sessions and future world sessions.
    #[must_use]
    pub fn sessions(&self) -> Option<Arc<SessionRegistry>> {
        self.network
            .as_ref()
            .map(|network| network.login().sessions.clone())
    }

    /// The status numbers of SRV-030, as logged and as `cs-server status` prints them.
    /// `None` for a server without listeners ([`Self::start_in_memory`]).
    #[must_use]
    pub fn status(&self) -> Option<StatusReport> {
        self.ops.as_ref().map(Ops::report)
    }

    /// Waits for a shutdown signal or an administrator request, then shuts down gracefully
    /// (SRV-003). The signals are `SIGTERM` and `SIGINT` (Ctrl-C) on Unix; Ctrl-C, Ctrl-Break,
    /// closing the console and system shutdown on Windows; and, on every platform, `stop_file`
    /// appearing ([`StopFile`]). A second signal during the countdown skips to the saves; a
    /// third returns [`ServerError::Forced`] at once (the caller exits without waiting for
    /// saves). Closing the console or shutting Windows down skips the countdown at once, as a
    /// second signal would, since Windows ends the process a few seconds later; the next
    /// signal is the third (Q-1651). `SIGHUP` reloads the profile (SRV-032; Unix only,
    /// `cs-server reload` everywhere).
    ///
    /// When `ready_file` is given, it is written once the signal handlers are installed (so a
    /// supervisor or test may send `SIGTERM` or create the stop file from then on) and removed
    /// when the server exits: after the saves, the status socket's close and the database's
    /// close, so its removal means the server is gone.
    pub async fn run_until_signal(
        self,
        ready_file: Option<&Path>,
        stop_file: Option<StopFile>,
    ) -> Result<(), ServerError> {
        let signals = Signals::install(stop_file);
        let reload = ReloadSignal::install();
        self.run_until_stopped(signals, reload, ready_file).await
    }

    /// [`Self::run_until_signal`] with the stop file as the only signal: no process signal
    /// handler is installed, so tests can drive a whole run in process (TST-007).
    #[cfg(feature = "test-hooks")]
    pub async fn run_until_stop_file(
        self,
        ready_file: Option<&Path>,
        stop_file: StopFile,
    ) -> Result<(), ServerError> {
        let signals = Signals {
            os: None,
            stop_file: Some(stop_file),
            injected: None,
        };
        self.run_until_stopped(signals, ReloadSignal::none(), ready_file)
            .await
    }

    /// [`Self::run_until_signal`] with `signals` in place of the process's signals, and the
    /// stop file when given: tests send [`ShutdownSignal`]s, such as a Windows console close,
    /// without a real console event (TST-007).
    #[cfg(feature = "test-hooks")]
    pub async fn run_until_signal_for_test(
        self,
        ready_file: Option<&Path>,
        stop_file: Option<StopFile>,
        signals: tokio::sync::mpsc::UnboundedReceiver<ShutdownSignal>,
    ) -> Result<(), ServerError> {
        let signals = Signals {
            os: None,
            stop_file,
            injected: Some(signals),
        };
        self.run_until_stopped(signals, ReloadSignal::none(), ready_file)
            .await
    }

    async fn run_until_stopped(
        self,
        mut signals: Signals,
        mut reload: ReloadSignal,
        ready_file: Option<&Path>,
    ) -> Result<(), ServerError> {
        // Declared before the shutdown future, so it is dropped (removed) after it.
        let _ready = ReadyFile::create(ready_file)?;
        self.log_ready();
        let (total, at_once) = loop {
            tokio::select! {
                signal = signals.next() => match signal {
                    ShutdownSignal::Terminate => {
                        info!("shutdown signal received; a second signal skips the countdown, a third exits at once");
                        break (self.config.server.shutdown_countdown, false);
                    }
                    ShutdownSignal::TerminateNow => {
                        warn!(event = "shutdown",
                            "console closed or system shutting down; skipping the countdown and saving at once; another signal exits at once");
                        break (Duration::ZERO, true);
                    }
                },
                total = self.gm_shutdown() => {
                    info!(?total, "GM shutdown requested");
                    break (total, false);
                }
                () = reload.next() => {
                    let _ = self.reload_profile().await;
                }
            }
        };
        let (skip, skipped) = oneshot::channel::<()>();
        // An operator's second `cs-server shutdown` skips the countdown too, but never forces.
        let operator_skip = self.operator_skip();
        // A console close or system shutdown is the second signal too (Q-1651): it skips any
        // countdown (even a GM's that `total` gives way to) and leaves the third.
        let mut skip = Some(skip);
        if at_once && let Some(skip) = skip.take() {
            let _ = skip.send(());
        }
        let shutdown = self.graceful_shutdown_for(total, async move {
            let _ = skipped.await;
        });
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                result = &mut shutdown => return result,
                () = skip_requested(operator_skip.as_deref()) => {
                    if let Some(skip) = skip.take() {
                        let _ = skip.send(());
                    }
                }
                _ = signals.next() => {
                    if let Some(skip) = skip.take() {
                        let _ = skip.send(());
                    } else {
                        error!(event = "shutdown",
                            "third shutdown signal received; exiting now, saves in progress may be lost");
                        return Err(ServerError::Forced);
                    }
                }
            }
        }
    }

    /// Revalidates the running release and applies its reloadable profile keys (SRV-032).
    pub async fn reload_profile(&self) -> Result<ReloadReport, ServerError> {
        self.profile_reload
            .as_ref()
            .ok_or(ServerError::ReloadUnavailable)?
            .run()
            .await
    }

    /// Runs until `shutdown` resolves or a GM requests shutdown, then shuts down gracefully (SRV-003).
    pub async fn run_until(self, shutdown: impl Future<Output = ()>) -> Result<(), ServerError> {
        self.log_ready();
        let total = tokio::select! {
            () = shutdown => self.config.server.shutdown_countdown,
            total = self.gm_shutdown() => total,
        };
        info!(?total, "shutdown requested");
        let operator_skip = self.operator_skip();
        self.graceful_shutdown_for(total, async move {
            skip_requested(operator_skip.as_deref()).await;
        })
        .await
    }

    /// The operator's request to skip a running countdown (`cs-server shutdown` again).
    fn operator_skip(&self) -> Option<Arc<tokio::sync::Notify>> {
        self.network.as_ref().map(Network::operator_skip)
    }

    /// Waits for a GM's `/shutdown` or an operator's `cs-server shutdown`.
    async fn gm_shutdown(&self) -> Duration {
        match &self.network {
            Some(network) => network.gm_shutdown().await,
            None => std::future::pending().await,
        }
    }

    fn log_ready(&self) {
        let identity = self.content.release_identity();
        info!(
            realm = %identity.realm,
            channel = %identity.channel,
            release = identity.release.get(),
            worlds = self.config.worlds.len(),
            hosted_zones = self.content.hosted_zones.len(),
            login_address = ?self.login_addr(),
            status_socket = ?self.ops.as_ref().and(self.config.server.status_socket.as_deref()),
            "cs-server ready"
        );
    }

    /// Graceful shutdown (SRV-003): refuse new logins at once, announce the countdown to every
    /// connected client and repeat it until it ends (or `skip` resolves, or no client is
    /// left), then [`Self::shutdown`].
    pub async fn graceful_shutdown(self, skip: impl Future<Output = ()>) -> Result<(), ServerError> {
        let total = self.config.server.shutdown_countdown;
        self.graceful_shutdown_for(total, skip).await
    }

    async fn graceful_shutdown_for(
        self,
        total: Duration,
        skip: impl Future<Output = ()>,
    ) -> Result<(), ServerError> {
        let total = self
            .network
            .as_ref()
            .map_or(total, |network| network.begin_shutdown(total));
        self.set_login_maintenance(true);
        if let Some(ops) = &self.ops {
            ops.begin_shutdown();
            info!(event = "shutdown", countdown = ?total, clients = ops.connections().len(),
                "refusing new logins; shutdown countdown started");
            match countdown(ops.connections(), total, skip).await {
                CountdownEnd::Elapsed => info!(event = "shutdown", "shutdown countdown ended"),
                CountdownEnd::Skipped => {
                    info!(
                        event = "shutdown",
                        "second signal received; skipping the rest of the countdown"
                    );
                }
                CountdownEnd::Empty => {
                    info!(
                        event = "shutdown",
                        "no client left to warn; ending the countdown early"
                    );
                }
            }
        }
        self.shutdown().await
    }

    /// Saves every online character, disconnects every client with `Disconnect { shutdown }`,
    /// closes the status socket and drains queued storage writes and retries (SRV-003,
    /// SRV-011). The saves and disconnects wait at most `[server] shutdown_save_timeout`.
    pub async fn shutdown(mut self) -> Result<(), ServerError> {
        self.set_login_maintenance(true);
        if let Some(ops) = &self.ops {
            ops.begin_shutdown();
        }
        let network_result = match self.network.take() {
            Some(network) => {
                let bound = self.config.server.shutdown_save_timeout;
                info!(
                    event = "shutdown",
                    "saving online characters and disconnecting clients"
                );
                let stop = network.stop();
                tokio::pin!(stop);
                let mut deadline = RealTimeDeadline::start(bound);
                let finished = tokio::select! {
                    result = &mut stop => Some(result),
                    () = deadline.elapsed() => None,
                };
                match finished {
                    Some(result) => result.map_err(ServerError::from),
                    None => {
                        // Read who is still saving before dropping the network aborts those
                        // sessions; their storage requests already queued still drain below.
                        let unsaved = self
                            .ops
                            .as_ref()
                            .map(|ops| ops.connections().unsaved())
                            .unwrap_or_default();
                        let ids = format_ids(&unsaved);
                        error!(event = "shutdown", timeout = ?bound, unsaved = %ids,
                            "saves and disconnects did not finish in time; dropping the remaining sessions; these characters were not confirmed saved");
                        Err(ServerError::SavesTimedOut {
                            timeout: bound,
                            unsaved,
                        })
                    }
                }
            }
            None => Ok(()),
        };
        if let Some(ops) = self.ops.take() {
            ops.stop().await;
        }
        drop(self.profile_reload.take());
        drop(self.simulation.take());
        drop(self.storage);
        let worker = self.storage_worker;
        tokio::task::spawn_blocking(move || worker.join()).await??;
        network_result?;
        info!("cs-server stopped cleanly");
        Ok(())
    }
}

/// The bound on the shutdown saves, in real time (SRV-003, OPS-030): it must fit inside the
/// service manager's stop timeout, which counts real seconds. Tokio's clock is not used for
/// it: a paused or auto-advancing test clock would otherwise end the wait while the storage
/// thread, which that clock does not wait for, is still writing the saves. The timer thread
/// ends as soon as the deadline is dropped.
struct RealTimeDeadline {
    expired: Option<oneshot::Receiver<()>>,
    /// Dropping it wakes the timer thread, which then exits without firing.
    _cancel: Option<std::sync::mpsc::Sender<()>>,
    bound: Duration,
}

impl RealTimeDeadline {
    fn start(bound: Duration) -> Self {
        let (cancel, cancelled) = std::sync::mpsc::channel::<()>();
        let (expire, expired) = oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("cs-shutdown-bound".into())
            .spawn(move || {
                if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = cancelled.recv_timeout(bound) {
                    let _ = expire.send(());
                }
            });
        match spawned {
            Ok(_) => Self {
                expired: Some(expired),
                _cancel: Some(cancel),
                bound,
            },
            Err(error) => {
                warn!(event = "shutdown", %error, "no timer thread for the shutdown save bound; using the runtime clock");
                Self {
                    expired: None,
                    _cancel: None,
                    bound,
                }
            }
        }
    }

    /// Resolves once the bound has passed.
    async fn elapsed(&mut self) {
        match self.expired.as_mut() {
            // An error means the timer thread ended without firing, so it never will.
            Some(expired) => {
                if expired.await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
            None => tokio::time::sleep(self.bound).await,
        }
    }
}

/// One shutdown request from a signal source (SRV-003, Q-1651).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownSignal {
    /// `SIGTERM`, `SIGINT` (Ctrl-C), Ctrl-Break on Windows, or a new stop file: the first starts
    /// the countdown, a second skips the rest of it, a third forces exit 3.
    Terminate,
    /// A console close or system shutdown on Windows, which ends the process a few seconds
    /// later: skips the countdown and saves at once, as a second [`Self::Terminate`] would. Any
    /// signal after it forces exit 3, as a third would.
    TerminateNow,
}

/// The shutdown signals (SRV-003): the process signals of [`OsSignals`] and the stop file. Each
/// [`Self::next`] waits for one more of either and says which kind it is.
struct Signals {
    os: Option<OsSignals>,
    stop_file: Option<StopFile>,
    /// Signals a test sends in place of the process's ones.
    #[cfg(feature = "test-hooks")]
    injected: Option<tokio::sync::mpsc::UnboundedReceiver<ShutdownSignal>>,
}

impl Signals {
    /// Installs the handlers now, so a signal sent after this returns is never missed.
    fn install(stop_file: Option<StopFile>) -> Self {
        Self {
            os: Some(OsSignals::install()),
            stop_file,
            #[cfg(feature = "test-hooks")]
            injected: None,
        }
    }

    async fn next(&mut self) -> ShutdownSignal {
        #[cfg(feature = "test-hooks")]
        let Self {
            os,
            stop_file,
            injected,
        } = self;
        #[cfg(not(feature = "test-hooks"))]
        let Self { os, stop_file } = self;
        let os = async {
            match os {
                Some(os) => os.next().await,
                None => std::future::pending().await,
            }
        };
        let stop_file = async {
            match stop_file {
                Some(stop_file) => stop_file.next().await,
                None => std::future::pending().await,
            }
        };
        #[cfg(feature = "test-hooks")]
        let injected = async {
            match injected {
                Some(injected) => match injected.recv().await {
                    Some(signal) => signal,
                    None => std::future::pending().await,
                },
                None => std::future::pending().await,
            }
        };
        #[cfg(not(feature = "test-hooks"))]
        let injected = std::future::pending::<ShutdownSignal>();
        tokio::select! {
            signal = os => signal,
            () = stop_file => ShutdownSignal::Terminate,
            signal = injected => signal,
        }
    }
}

/// The process's shutdown signals: `SIGTERM` and `SIGINT` (Ctrl-C) on Unix; Ctrl-C,
/// Ctrl-Break, console close and system shutdown on Windows (a closed console or a shutting
/// down system gives the process only a few seconds, so those two are
/// [`ShutdownSignal::TerminateNow`], see `docs/hosting.md`); Ctrl-C elsewhere.
struct OsSignals {
    #[cfg(unix)]
    unix: Option<(tokio::signal::unix::Signal, tokio::signal::unix::Signal)>,
    #[cfg(windows)]
    windows: windows_signals::WindowsSignals,
}

impl OsSignals {
    fn install() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            match (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) {
                (Ok(term), Ok(interrupt)) => Self {
                    unix: Some((term, interrupt)),
                },
                (Err(err), _) | (_, Err(err)) => {
                    warn!(error = %err, "failed to install SIGTERM or SIGINT handler; waiting for Ctrl-C only");
                    Self { unix: None }
                }
            }
        }
        #[cfg(windows)]
        {
            Self {
                windows: windows_signals::WindowsSignals::install(),
            }
        }
        #[cfg(not(any(unix, windows)))]
        Self {}
    }

    async fn next(&mut self) -> ShutdownSignal {
        #[cfg(unix)]
        if let Some((term, interrupt)) = &mut self.unix {
            tokio::select! {
                _ = term.recv() => {}
                _ = interrupt.recv() => {}
            }
            return ShutdownSignal::Terminate;
        }
        #[cfg(windows)]
        if self.windows.any() {
            return self.windows.next().await;
        }
        wait_for_ctrl_c(tokio::signal::ctrl_c()).await;
        ShutdownSignal::Terminate
    }
}

#[cfg(windows)]
mod windows_signals {
    use std::future::pending;
    use std::io;

    use tokio::signal::windows::{
        CtrlBreak, CtrlC, CtrlClose, CtrlShutdown, ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown,
    };
    use tracing::warn;

    use super::ShutdownSignal;

    /// The console events that stop the server, each `None` when its handler failed to install.
    pub(super) struct WindowsSignals {
        c: Option<CtrlC>,
        brk: Option<CtrlBreak>,
        close: Option<CtrlClose>,
        shutdown: Option<CtrlShutdown>,
    }

    fn installed<T>(event: &str, listener: io::Result<T>) -> Option<T> {
        listener
            .inspect_err(|error| warn!(%error, event, "failed to install a console event handler"))
            .ok()
    }

    impl WindowsSignals {
        pub(super) fn install() -> Self {
            Self {
                c: installed("Ctrl-C", ctrl_c()),
                brk: installed("Ctrl-Break", ctrl_break()),
                close: installed("console close", ctrl_close()),
                shutdown: installed("system shutdown", ctrl_shutdown()),
            }
        }

        pub(super) fn any(&self) -> bool {
            self.c.is_some() || self.brk.is_some() || self.close.is_some() || self.shutdown.is_some()
        }

        /// Ctrl-C and Ctrl-Break are [`ShutdownSignal::Terminate`]; a console close or system
        /// shutdown is [`ShutdownSignal::TerminateNow`] (Q-1651).
        pub(super) async fn next(&mut self) -> ShutdownSignal {
            let Self {
                c,
                brk,
                close,
                shutdown,
            } = self;
            // A listener whose driver has gone never fires again.
            let c = async {
                if let Some(c) = c
                    && c.recv().await.is_some()
                {
                    return;
                }
                pending().await
            };
            let brk = async {
                if let Some(brk) = brk
                    && brk.recv().await.is_some()
                {
                    return;
                }
                pending().await
            };
            let close = async {
                if let Some(close) = close
                    && close.recv().await.is_some()
                {
                    return;
                }
                pending().await
            };
            let shutdown = async {
                if let Some(shutdown) = shutdown
                    && shutdown.recv().await.is_some()
                {
                    return;
                }
                pending().await
            };
            tokio::select! {
                () = c => ShutdownSignal::Terminate,
                () = brk => ShutdownSignal::Terminate,
                () = close => ShutdownSignal::TerminateNow,
                () = shutdown => ShutdownSignal::TerminateNow,
            }
        }
    }
}

/// `SIGHUP`, which reloads the profile (SRV-032), on Unix; nothing elsewhere.
struct ReloadSignal {
    #[cfg(unix)]
    hangup: Option<tokio::signal::unix::Signal>,
}

impl ReloadSignal {
    fn install() -> Self {
        #[cfg(unix)]
        {
            Self {
                hangup: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
                    .inspect_err(|error| warn!(%error, "could not install profile reload handler"))
                    .ok(),
            }
        }
        #[cfg(not(unix))]
        Self {}
    }

    #[cfg(feature = "test-hooks")]
    fn none() -> Self {
        Self {
            #[cfg(unix)]
            hangup: None,
        }
    }

    async fn next(&mut self) {
        #[cfg(unix)]
        if let Some(signal) = &mut self.hangup {
            let _ = signal.recv().await;
            return;
        }
        std::future::pending().await
    }
}

/// The `--ready-file` marker: created after the shutdown signal handlers are installed, removed on drop.
struct ReadyFile(Option<PathBuf>);

impl ReadyFile {
    fn create(path: Option<&Path>) -> Result<Self, ServerError> {
        let Some(path) = path else { return Ok(Self(None)) };
        fs::write(path, format!("{}\n", std::process::id())).map_err(|source| ServerError::ReadyFile {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(Self(Some(path.to_path_buf())))
    }
}

impl Drop for ReadyFile {
    fn drop(&mut self) {
        if let Some(path) = &self.0
            && let Err(err) = fs::remove_file(path)
        {
            warn!(error = %err, path = %path.display(), "failed to remove ready file");
        }
    }
}

async fn wait_for_ctrl_c(signal: impl Future<Output = io::Result<()>>) {
    if let Err(err) = signal.await {
        warn!(error = %err, "failed to listen for Ctrl-C");
        std::future::pending().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    /// SRV-002: only a refusal for a database lock held elsewhere counts as locked.
    #[test]
    fn srv_002_only_a_held_run_lock_is_locked() {
        let db = PathBuf::from("realm.sqlite");
        assert!(ServerError::Database(DatabaseError::Locked(db.clone())).is_locked());
        assert!(!ServerError::Database(DatabaseError::Missing(db)).is_locked());
        assert!(!ServerError::Forced.is_locked());
    }

    #[tokio::test]
    async fn ctrl_c_listener_failure_does_not_trigger_shutdown() {
        let failed = wait_for_ctrl_c(std::future::ready(Err(io::Error::other(
            "injected listener failure",
        ))));
        tokio::select! {
            biased;
            () = failed => panic!("listener failure ended the shutdown wait"),
            () = std::future::ready(()) => {}
        }
        wait_for_ctrl_c(std::future::ready(Ok(()))).await;
    }

    /// SRV-003, OPS-030: Tokio's clock, paused and auto-advancing whenever the runtime is idle
    /// (as while the storage thread writes the saves), does not end the save bound.
    #[tokio::test(start_paused = true)]
    async fn srv_003_the_save_bound_is_real_time_that_a_paused_clock_cannot_skip() {
        let mut deadline = RealTimeDeadline::start(Duration::from_secs(120));
        let started = tokio::time::Instant::now();
        assert!(
            timeout(Duration::from_secs(600), deadline.elapsed())
                .await
                .is_err()
        );
        assert!(started.elapsed() >= Duration::from_secs(600));
    }

    /// SRV-003: the bound still ends the wait once it has passed.
    #[tokio::test]
    async fn srv_003_the_save_bound_ends_the_wait_once_it_has_passed() {
        let mut deadline = RealTimeDeadline::start(Duration::ZERO);
        timeout(Duration::from_secs(60), deadline.elapsed())
            .await
            .expect("an elapsed bound ended the wait");
    }
}

/// One NPC kill's drop outcome (Q-1240). `bundle` is the ground bundle's entity, or `None` when the
/// kill dropped nothing (no loot owner, nothing rolled, or no room for a bundle).
#[cfg(feature = "test-hooks")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropOutcome {
    pub zone: cs_storage::ZoneId,
    pub victim: cs_proto::EntityId,
    pub template: u32,
    pub bundle: Option<cs_proto::EntityId>,
}
