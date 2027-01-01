mod session;

use std::fs::File;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use cs_net::limits::{Limits, MaintenanceTask};
use cs_net::{AdmissionCheck, Listener, ListenerConfig, ServerTls};
use cs_pack_core::{BlobHash, MAX_REALM_FILE_BYTES, Realm, ReleaseError, ReleaseManifest};
use cs_proto::{HelloOk, PROTOCOL_VERSION, WorldPopulation};
#[cfg(feature = "test-hooks")]
use cs_storage::{CharId, ZoneId};
use cs_storage::{StorageHandle, WorldId};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use tokio::sync::{Notify, Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tracing::instrument::WithSubscriber as _;
use tracing::{debug, error, info, warn};

use crate::config::{ContentConfig, RedactedBytes, ServerConfig, TlsConfig, WorldConfig, WorldStatus};
use crate::content::ContentBundle;
use crate::login::LoginService;
use crate::ops::Connections;
use crate::world::WorldData;
#[cfg(feature = "test-hooks")]
use crate::zone::{CombatEvent, ZoneHandle};
use crate::zone::{Population, ZoneSupervisor, Zones};
use crate::{chat, clock};

pub(crate) use session::{LandingReplies, SessionOutput};

#[derive(Debug, thiserror::Error)]
pub enum NetworkError {
    #[error("could not read TLS key file: {0}")]
    TlsKey(#[source] io::Error),
    #[error("could not load TLS certificate chain")]
    Certificates(#[source] rustls_pki_types::pem::Error),
    #[error("could not decode TLS private key")]
    PrivateKey,
    #[error("could not configure the TLS listener")]
    Tls,
    #[error("could not load the display name from the configured realm file")]
    RealmName,
    #[error(transparent)]
    Release(#[from] ReleaseError),
    #[error("invalid network configuration: {0}")]
    Config(&'static str),
    #[error("could not start zones for world {world}: {reason}")]
    ZoneStart { world: WorldId, reason: String },
    #[error("invalid limits configuration key limits.{0}")]
    LimitsConfig(&'static str),
    #[error(transparent)]
    LimitsMaintenance(#[from] cs_net::limits::NoRuntime),
    #[error("could not start the password hashing pool: {0}")]
    HashPool(#[source] io::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Transport(#[from] cs_net::ConnectError),
    /// A listener could not be opened; the source names the address and the OS's reason.
    #[error("could not open the {listener} listener")]
    Listen {
        listener: String,
        #[source]
        source: cs_net::ConnectError,
    },
    #[error(transparent)]
    Clock(#[from] clock::Error),
    #[error("network task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

/// What carries the listeners' connections.
enum Transport {
    Tls(ServerTls),
    /// No socket or TLS: the in-process harness dials the listeners through the hub (TST-007).
    #[cfg(feature = "test-hooks")]
    Memory(MemoryHub),
}

/// The in-memory listeners of one server started by [`crate::server::Harness`], by address.
#[cfg(feature = "test-hooks")]
#[derive(Clone, Debug, Default)]
pub(crate) struct MemoryHub(Arc<std::sync::Mutex<Vec<MemoryListener>>>);

/// One in-memory listener: its connector, and a side door that hands the listener's session
/// loop a server end whose client side is a raw byte stream ([`MemoryHub::raw`]).
#[cfg(feature = "test-hooks")]
struct MemoryListener {
    connector: cs_net::testing::MemoryConnector,
    connection: cs_net::ConnectionConfig,
    raw: tokio::sync::mpsc::UnboundedSender<cs_net::Incoming>,
    accepts: Option<tokio::sync::mpsc::UnboundedReceiver<cs_net::Incoming>>,
}

#[cfg(feature = "test-hooks")]
impl std::fmt::Debug for MemoryListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryListener")
            .field("connector", &self.connector)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "test-hooks")]
impl MemoryHub {
    fn register(&self, connector: cs_net::testing::MemoryConnector, connection: cs_net::ConnectionConfig) {
        let (raw, accepts) = tokio::sync::mpsc::unbounded_channel();
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(MemoryListener {
                connector,
                connection,
                raw,
                accepts: Some(accepts),
            });
    }

    /// The connector of the listener at `addr`.
    pub(crate) fn connector(&self, addr: SocketAddr) -> Option<cs_net::testing::MemoryConnector> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|listener| listener.connector.addr() == addr)
            .map(|listener| listener.connector.clone())
    }

    /// The raw side door of the listener at `addr`, for its session loop. Taken once.
    fn take_accepts(&self, addr: SocketAddr) -> RawAccepts {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .find(|listener| listener.connector.addr() == addr)
            .and_then(|listener| listener.accepts.take())
    }

    /// A connection to the listener at `addr` from `from` whose client side is the returned
    /// byte stream, so a test can write frames the client codec would never encode. The server
    /// end is the real connection with the listener's settings; only the admission check is
    /// skipped.
    pub(crate) fn raw(&self, addr: SocketAddr, from: SocketAddr) -> Option<tokio::io::DuplexStream> {
        let listeners = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let listener = listeners
            .iter()
            .find(|listener| listener.connector.addr() == addr)?;
        let (client, server) = tokio::io::duplex(cs_net::testing::DEFAULT_PIPE_BYTES);
        let peer = cs_net::PeerAddresses {
            client: from,
            transport: from,
        };
        let incoming = cs_net::testing::incoming_over(server, listener.connection.clone(), peer).ok()?;
        listener.raw.send(incoming).ok()?;
        Some(client)
    }
}

/// The harness's raw connections to one listener ([`MemoryHub::raw`]); nothing outside it.
#[cfg(feature = "test-hooks")]
type RawAccepts = Option<tokio::sync::mpsc::UnboundedReceiver<cs_net::Incoming>>;
#[cfg(not(feature = "test-hooks"))]
type RawAccepts = ();

/// The next raw connection of [`RawAccepts`]; never, outside the harness.
#[cfg(feature = "test-hooks")]
async fn next_raw(accepts: &mut RawAccepts) -> Option<cs_net::Incoming> {
    match accepts {
        Some(accepts) => accepts.recv().await,
        None => std::future::pending().await,
    }
}

#[cfg(not(feature = "test-hooks"))]
async fn next_raw(_: &mut RawAccepts) -> Option<cs_net::Incoming> {
    std::future::pending().await
}

pub(crate) struct NetworkSettings {
    transport: Transport,
    pub(crate) tls_key: Option<RedactedBytes>,
    hello: HelloOk,
    realm: String,
    min_client_build: String,
    limits: Limits,
    chat_bucket: bool,
}

impl NetworkSettings {
    pub(crate) fn load(config: &ServerConfig, content: &ContentBundle) -> Result<Self, NetworkError> {
        Self::load_with(config, content, || {
            let (tls, tls_key) = load_tls(&config.tls)?;
            Ok((Transport::Tls(tls), tls_key))
        })
    }

    /// Settings for listeners without a socket: no TLS identity is read, and each listener
    /// registers its connector in `hub`.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn load_in_memory(
        config: &ServerConfig,
        content: &ContentBundle,
        hub: MemoryHub,
    ) -> Result<Self, NetworkError> {
        Self::load_with(config, content, || Ok((Transport::Memory(hub), None)))
    }

    fn load_with(
        config: &ServerConfig,
        content: &ContentBundle,
        transport: impl FnOnce() -> Result<(Transport, Option<RedactedBytes>), NetworkError>,
    ) -> Result<Self, NetworkError> {
        let (hello, realm, min_client_build) =
            release_hello(&config.content, &content.release, content.release_hash)?;
        #[cfg(feature = "test-hooks")]
        let hello = match config.protocol_minor_for_test {
            Some(minor) => HelloOk {
                protocol: cs_proto::ProtocolVersion {
                    minor,
                    ..hello.protocol
                },
                ..hello
            },
            None => hello,
        };
        let (transport, tls_key) = transport()?;
        #[cfg(feature = "test-hooks")]
        let limits = match &config.limits_clock_for_test.0 {
            Some(clock) => Limits::with_clock(config.limits.clone(), std::sync::Arc::new(clock.clone())),
            None => Limits::new(config.limits.clone()),
        };
        #[cfg(not(feature = "test-hooks"))]
        let limits = Limits::new(config.limits.clone());
        let limits = limits.map_err(|error| NetworkError::LimitsConfig(error.0))?;
        Ok(Self {
            transport,
            tls_key,
            hello,
            realm,
            min_client_build,
            limits,
            chat_bucket: config.chat_bucket,
        })
    }
}

pub(crate) fn release_hello(
    config: &ContentConfig,
    release: &ReleaseManifest,
    release_hash: BlobHash,
) -> Result<(HelloOk, String, String), NetworkError> {
    let realm = release.identity().realm.to_string();
    let realm_name = match &config.realm_file {
        Some(path) => {
            let mut bytes = Vec::new();
            File::open(path)?
                .take((MAX_REALM_FILE_BYTES + 1) as u64)
                .read_to_end(&mut bytes)?;
            Realm::parse(&bytes, false)
                .map_err(|_| NetworkError::RealmName)?
                .name()
                .to_owned()
        }
        None => realm.clone(),
    };
    let min_client_build = release.client().minimum.to_string();
    if realm_name.len() > 64 || min_client_build.len() > 32 {
        return Err(NetworkError::Config(
            "release realm name or minimum client build exceeds its wire bound",
        ));
    }
    Ok((
        HelloOk {
            protocol: PROTOCOL_VERSION,
            realm_name,
            content_release: release.identity().release.get(),
            release_hash: release_hash.as_bytes().to_vec(),
            motd: None,
            extensions: Vec::new(),
            registration: false,
        },
        realm,
        min_client_build,
    ))
}

fn load_tls(config: &TlsConfig) -> Result<(ServerTls, Option<RedactedBytes>), NetworkError> {
    #[cfg(feature = "dev-plaintext")]
    if config.dev_plaintext {
        return Ok((ServerTls::dev_plaintext(), None));
    }
    let key_bytes = config.read_key().map_err(NetworkError::TlsKey)?;
    let key =
        PrivateKeyDer::from_pem_slice(key_bytes.expose_bytes()).map_err(|_| NetworkError::PrivateKey)?;
    let chain = CertificateDer::pem_file_iter(&config.cert_path)
        .and_then(Iterator::collect)
        .map_err(NetworkError::Certificates)?;
    let tls = ServerTls::from_der(chain, key).map_err(|_| NetworkError::Tls)?;
    Ok((tls, Some(key_bytes)))
}

/// A shared shutdown decision for GM commands, signals and the runtime owner.
#[derive(Clone, Copy, Default)]
pub(crate) enum ShutdownState {
    #[default]
    Idle,
    Requested(Duration),
    InProgress(Instant),
}

impl ShutdownState {
    pub(crate) fn remaining(self) -> Option<u64> {
        let remaining = match self {
            Self::Idle => return None,
            Self::Requested(duration) => duration,
            Self::InProgress(deadline) => deadline.saturating_duration_since(Instant::now()),
        };
        Some(remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0))
    }
}

/// What `cs-server shutdown` did (SRV-002, SRV-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OperatorShutdown {
    /// No shutdown was running: one starts with this countdown.
    Scheduled(Duration),
    /// A shutdown was already running, with this many whole seconds of its countdown left: the
    /// rest of the countdown is skipped, as a second signal or stop file skips it.
    Skipped(u64),
}

/// The operator's way into the shared shutdown decision: the status socket's `shutdown`
/// starts SRV-003's shutdown, or skips the countdown of one already running.
#[derive(Clone)]
pub(crate) struct ShutdownControl {
    state: watch::Sender<ShutdownState>,
    skip: Arc<Notify>,
}

impl ShutdownControl {
    /// Starts a shutdown with `countdown`, or skips the rest of the running one's countdown.
    pub(crate) fn request(&self, countdown: Duration) -> OperatorShutdown {
        let mut outcome = OperatorShutdown::Scheduled(countdown);
        self.state.send_if_modified(|state| {
            if let Some(left) = state.remaining() {
                outcome = OperatorShutdown::Skipped(left);
                return false;
            }
            *state = ShutdownState::Requested(countdown);
            true
        });
        if matches!(outcome, OperatorShutdown::Skipped(_)) {
            // Stored when nothing waits yet, so a countdown that starts later skips at once.
            self.skip.notify_one();
        }
        outcome
    }
}

pub(crate) struct HostedWorld {
    pub(crate) config: WorldConfig,
    /// Room 0 of every hosted zone, fixed for the life of the world; event rooms are in `zone_rooms`.
    pub(crate) zones: Zones,
    /// Where the world's event rooms are registered (ROM-001, ROM-003).
    zone_rooms: Arc<crate::zone::Simulation>,
    pub(crate) clock: Arc<clock::WorldClock>,
    pub(crate) schedules: crate::world::schedules::Schedules,
    pub(crate) chat: chat::WorldChat,
    pub(crate) gm_shutdown: watch::Sender<ShutdownState>,
    address: SocketAddr,
    population: Arc<Population>,
    /// The world's status (SRV-001): the configured one at start, which `cs-server world status`
    /// changes while the server runs, until the next restart (SRV-031, Q-1695). Only new
    /// selections (SES-006) and entries (SES-001) read it; characters already in stay.
    status: StdMutex<WorldStatus>,
}

#[derive(Clone)]
enum Route {
    Login(Option<Arc<HostedWorld>>),
    World(Arc<HostedWorld>),
}

impl HostedWorld {
    /// Every running zone task of this world, room 0 of each zone and the open event rooms, in key order (ROM-043).
    pub(crate) fn running_zones(&self) -> Vec<(crate::zone::ZoneKey, crate::zone::ZoneHandle)> {
        let mut zones: Vec<_> = self
            .zones
            .iter()
            .map(|(&zone, handle)| (crate::zone::ZoneKey::base(zone), handle.clone()))
            .chain(self.zone_rooms.event_rooms(self.config.id))
            .collect();
        zones.sort_by_key(|(key, _)| *key);
        zones
    }

    /// What the room registry needs to start this world's event rooms (ROM-003).
    pub(crate) fn room_parts<'a>(
        &'a self,
        data: &'a crate::world::WorldData,
    ) -> crate::event_rooms::WorldParts<'a> {
        crate::event_rooms::WorldParts {
            world: self.config.id,
            simulation: &data.simulation,
            maps: &data.maps,
            population: &self.population,
            clock: &self.clock,
        }
    }

    /// One running zone task of this world: room 0 of a zone, or one of its event rooms (ROM-001).
    pub(crate) fn zone(&self, key: crate::zone::ZoneKey) -> Option<crate::zone::ZoneHandle> {
        if key.is_room() {
            self.zone_rooms.zone_at(self.config.id, key)
        } else {
            self.zones.get(&key.zone).cloned()
        }
    }

    /// The world's status now (SRV-001, SES-005, SES-006).
    pub(crate) fn status(&self) -> WorldStatus {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the world's status while the server runs (SRV-031) and returns the one before.
    pub(crate) fn set_status(&self, status: WorldStatus) -> WorldStatus {
        std::mem::replace(
            &mut *self.status.lock().unwrap_or_else(PoisonError::into_inner),
            status,
        )
    }

    /// Characters admitted to this world's zones (SRV-030 status hook).
    pub(crate) fn characters(&self) -> u32 {
        self.population.count()
    }

    /// A free player entity id (SVD-012), held until the guard drops.
    pub(crate) fn entity(&self) -> Option<crate::zone::PlayerEntity> {
        self.population.allocate_player()
    }

    fn population(&self) -> WorldPopulation {
        let online = self.population.count();
        let capacity = self.config.capacity;
        if online >= capacity {
            WorldPopulation::Full
        } else if u64::from(online) * 3 < u64::from(capacity) {
            WorldPopulation::Low
        } else if u64::from(online) * 3 < u64::from(capacity) * 2 {
            WorldPopulation::Medium
        } else {
            WorldPopulation::High
        }
    }
}

struct Service {
    login: LoginService,
    hello: HelloOk,
    realm: String,
    min_client_build: String,
    worlds: Vec<Arc<HostedWorld>>,
    world_data: WorldData,
    storage: StorageHandle,
    takeover_timeout: Duration,
    world_drops: Arc<AtomicU64>,
    /// Every live session's output, for the status line and shutdown notices (SRV-003, SRV-030 hook).
    connections: Arc<Connections>,
    limits: Limits,
    /// The operator extensions offered in `HelloOk` (VER-007).
    extensions: crate::extensions::ExtensionRegistry,
    /// LIM-011 (Q-1402): false when `[limits] chat_rate` is 0.
    chat_bucket: bool,
    /// OPS-033: the audit files the daily pass prunes, with `[log] dir` set.
    audit_files: Option<crate::logging::AuditFiles>,
    /// The war tick runs only from [`Network::war_tick_for_test`].
    #[cfg(feature = "test-hooks")]
    manual_war_ticks: bool,
}

impl Service {
    /// Whether the war tick runs on its own interval (always, outside tests).
    const fn war_ticks_in_background(&self) -> bool {
        #[cfg(feature = "test-hooks")]
        {
            !self.manual_war_ticks
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            true
        }
    }

    /// One war tick in every hosted world, in world order.
    async fn war_tick(&self) {
        for world in &self.worlds {
            self.world_data
                .simulation
                .wars
                .tick(&crate::war::Context {
                    world: world.config.id,
                    storage: &self.storage,
                    simulation: &self.world_data.simulation,
                    maps: &self.world_data.maps,
                })
                .await;
            crate::event_rooms::pump(&world.room_parts(&self.world_data)).await;
        }
    }
}

pub(crate) struct Network {
    service: Arc<Service>,
    local_addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    gm_shutdown: watch::Sender<ShutdownState>,
    /// An operator's second `cs-server shutdown`: skip the rest of the countdown.
    operator_skip: Arc<Notify>,
    task: Option<JoinHandle<Result<(), NetworkError>>>,
}

impl std::fmt::Debug for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Network")
            .field("local_addr", &self.local_addr)
            .finish_non_exhaustive()
    }
}

impl Network {
    pub(crate) async fn start(
        config: &ServerConfig,
        login: LoginService,
        settings: NetworkSettings,
        world_data: WorldData,
        storage: StorageHandle,
        admission: Option<AdmissionCheck>,
        connections: Arc<Connections>,
    ) -> Result<Self, NetworkError> {
        let addr = resolve(&config.login.address, config.login.port).await?;

        if config.worlds.len() > 64
            || config
                .worlds
                .iter()
                .any(|world| world.name.len() > 32 || world.address.len() > 253 || world.capacity == 0)
        {
            return Err(NetworkError::Config(
                "configured worlds exceed the server list or ticket bounds",
            ));
        }
        let check = settings.limits.admission_check();
        let check: AdmissionCheck = match admission {
            Some(additional) => Arc::new(move |stage, peer| {
                let limits_permit = check(stage, peer)?;
                let additional_permit = additional(stage, peer)?;
                Ok(Some(Box::new((limits_permit, additional_permit))))
            }),
            None => check,
        };
        let max_handshakes = usize::try_from(settings.limits.config().max_tls_handshakes)
            .ok()
            .filter(|&capacity| capacity <= Semaphore::MAX_PERMITS)
            .ok_or(NetworkError::LimitsConfig("max_tls_handshakes"))?;
        let handshake_permits = Arc::new(Semaphore::new(max_handshakes));
        let binder = Binder {
            transport: &settings.transport,
            limits: &settings.limits,
            handshake_permits: &handshake_permits,
            #[cfg(feature = "test-hooks")]
            max_handshakes,
            check: &check,
            trusted_proxies: &config.trusted_proxies,
        };

        let startup_npcs = world_data.max_startup_npcs();
        let mut resolved = Vec::with_capacity(config.worlds.len());
        let mut shared_capacity = None;
        for world in config.worlds.iter().cloned() {
            let world_addr = resolve(&world.address, world.port).await?;
            if world_addr == addr
                && shared_capacity
                    .replace(world_queue_capacity(&world, startup_npcs))
                    .is_some()
            {
                return Err(NetworkError::Config(
                    "only one world can share the login listener",
                ));
            }
            resolved.push((world, world_addr));
        }
        let login_capacity = config.login.outbound_capacity.max(shared_capacity.unwrap_or(0));
        let login_listener =
            binder
                .bind(addr, login_capacity)
                .await
                .map_err(|source| NetworkError::Listen {
                    listener: "login".to_owned(),
                    source,
                })?;
        let local_addr = login_listener.local_addr()?;
        let mut supervisor = ZoneSupervisor::default();
        // ROM-003: event rooms are started by the supervisor, which owns every zone task.
        world_data.simulation.set_room_starter(supervisor.room_starter());
        let mut listeners = Vec::new();
        let mut shared = None;
        let mut worlds: Vec<Arc<HostedWorld>> = Vec::new();
        let (gm_shutdown, _) = watch::channel(ShutdownState::Idle);
        for (mut world, world_addr) in resolved {
            if worlds.iter().any(|existing| existing.config.id == world.id) {
                return Err(NetworkError::Config("duplicate world id"));
            }
            let is_shared = world_addr == addr;
            let (address, listener) = if is_shared {
                (local_addr, None)
            } else {
                let listener = binder
                    .bind(world_addr, world_queue_capacity(&world, startup_npcs))
                    .await
                    .map_err(|source| NetworkError::Listen {
                        listener: format!("world {}", world.id),
                        source,
                    })?;
                (listener.local_addr()?, Some(listener))
            };
            world.port = address.port();
            let population = Arc::new(Population::new(world.capacity));
            // ROM-005: a server start ends every run of the world; the stored locations already are the return
            // places.
            match storage.end_room_returns(world.id) {
                Ok(reply) => match reply.await {
                    Ok(0) => {}
                    Ok(ended) => info!(world = world.id, ended, "event room runs ended by the restart"),
                    Err(error) => warn!(world = world.id, %error, "could not end stored event room runs"),
                },
                Err(error) => warn!(world = world.id, %error, "could not end stored event room runs"),
            }
            let seed = world_data.simulation.seed(world.id);
            let clock =
                clock::WorldClock::restore(&world_data.clock, &storage, world.id, seed ^ u64::from(world.id))
                    .await?;
            #[cfg(feature = "test-hooks")]
            let clock = {
                let mut clock = clock;
                if config.manual_zone_ticks_for_test {
                    clock.freeze_for_test();
                }
                clock
            };
            let clock = Arc::new(clock);
            if let Some(clans) = world_data.simulation.clans(world.id) {
                clans.restore().await.map_err(|reason| NetworkError::ZoneStart {
                    world: world.id,
                    reason,
                })?;
                crate::social::Social::start_expiry(clans.social(), &world_data.simulation);
            }
            world_data
                .simulation
                .wars
                .restore(&crate::war::Context {
                    world: world.id,
                    storage: &storage,
                    simulation: &world_data.simulation,
                    maps: &world_data.maps,
                })
                .await
                .map_err(|error| NetworkError::ZoneStart {
                    world: world.id,
                    reason: error.to_string(),
                })?;
            let zones = world_data
                .start_zones(world.id, &population, &clock, &mut supervisor)
                .map_err(|error| NetworkError::ZoneStart {
                    world: world.id,
                    reason: error.to_string(),
                })?;
            info!(world = world.id, seed, "world simulation seed");
            let mutes = world_data.simulation.wars.mute_book(world.id);
            let world = Arc::new(HostedWorld {
                status: StdMutex::new(world.status),
                config: world,
                zones,
                zone_rooms: world_data.simulation.clone(),
                schedules: crate::world::schedules::Schedules::new(
                    world_data.schedule_rows.as_deref(),
                    &clock,
                ),
                clock,
                chat: chat::WorldChat::new(settings.limits.config().chat_duplicate_window, mutes),
                gm_shutdown: gm_shutdown.clone(),
                address,
                population,
            });
            if let Some(listener) = listener {
                listeners.push((listener, Route::World(world.clone()), binder.raw_accepts(address)));
            } else {
                shared = Some(world.clone());
            }
            worlds.push(world);
        }
        listeners.push((
            login_listener,
            Route::Login(shared),
            binder.raw_accepts(local_addr),
        ));
        let maintenance = settings.limits.spawn_maintenance()?;
        let mut world_data = world_data;
        world_data.bans = Some(login.bans.clone());
        let service = Arc::new(Service {
            login,
            hello: settings.hello,
            realm: settings.realm,
            min_client_build: settings.min_client_build,
            worlds,
            world_data,
            storage,
            takeover_timeout: settings.limits.config().login_timeout,
            world_drops: Arc::default(),
            connections,
            limits: settings.limits,
            extensions: config.extensions.clone(),
            chat_bucket: settings.chat_bucket,
            audit_files: config.log.audit().files,
            #[cfg(feature = "test-hooks")]
            manual_war_ticks: config.manual_war_ticks_for_test,
        });
        let (shutdown, stop) = watch::channel(false);
        let task = tokio::spawn(
            serve_all(
                listeners,
                service.clone(),
                shutdown.clone(),
                stop,
                supervisor,
                maintenance,
            )
            .with_current_subscriber(),
        );
        Ok(Self {
            service,
            local_addr,
            shutdown,
            gm_shutdown,
            operator_skip: Arc::new(Notify::new()),
            task: Some(task),
        })
    }

    pub(crate) const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub(crate) fn login(&self) -> &LoginService {
        &self.service.login
    }

    pub(crate) fn world_addr(&self, id: WorldId) -> Option<SocketAddr> {
        self.service
            .worlds
            .iter()
            .find(|world| world.config.id == id)
            .map(|world| world.address)
    }

    /// One turn of every world's event rooms (ROM-003), as the war tick takes it.
    #[cfg(feature = "test-hooks")]
    pub(crate) async fn pump_rooms_for_test(&self) {
        for world in &self.service.worlds {
            crate::event_rooms::pump(&world.room_parts(&self.service.world_data)).await;
        }
    }

    /// Takes every free place in world `id` until the slots drop (SES-001 `full` tests).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn fill_world_for_test(&self, id: WorldId) -> Option<Vec<crate::zone::PopulationSlot>> {
        self.service
            .worlds
            .iter()
            .find(|world| world.config.id == id)
            .map(|world| world.population.fill_for_test())
    }

    /// Changes the status of world `id` while the server runs, as `cs-server world status` does
    /// (SRV-031); `false` when it is not hosted.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn set_world_status_for_test(&self, id: WorldId, status: WorldStatus) -> bool {
        crate::ops::live::set_world_status(&self.service.worlds, id, status).is_ok()
    }

    /// Hosted worlds, for the status line (SRV-030 hook).
    pub(crate) fn worlds(&self) -> &[Arc<HostedWorld>] {
        &self.service.worlds
    }

    pub(crate) fn world_drops(&self) -> u64 {
        self.service.world_drops.load(Ordering::Relaxed)
    }

    /// The shared connection limits every listener admits through (spec 45).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn limits(&self) -> &Limits {
        &self.service.limits
    }

    /// One war tick in every hosted world, as the background interval runs it.
    #[cfg(feature = "test-hooks")]
    pub(crate) async fn war_tick_for_test(&self) {
        self.service.war_tick().await;
    }

    /// Runs one status-socket request line on the world command path, as the socket does.
    #[cfg(feature = "test-hooks")]
    pub(crate) async fn operator_for_test(&self, line: &[u8]) -> Result<String, String> {
        let request = crate::ops::protocol::Request::parse(line).map_err(|error| error.to_string())?;
        let worlds: Vec<_> = self.service.worlds.iter().map(|world| world.config.id).collect();
        crate::ops::live::run_world(
            &worlds,
            &self.service.storage,
            &self.service.world_data.simulation,
            &self.service.world_data.maps,
            request,
        )
        .await
    }

    /// Opens `war` in `world` as the GM command `war open <war> [minutes]` does (WAR-011, §12),
    /// with `max_minutes` in place of the war's own when given: the command's result, or its
    /// refusal (`not_found`, `busy`, `failed`, an unknown world).
    #[cfg(feature = "test-hooks")]
    pub(crate) async fn open_war_for_test(
        &self,
        world: WorldId,
        war: u16,
        max_minutes: Option<u32>,
    ) -> Result<String, String> {
        let simulation = &self.service.world_data.simulation;
        let ctx = crate::war::Context {
            world,
            storage: &self.service.storage,
            simulation,
            maps: &self.service.world_data.maps,
        };
        let (ok, result) = simulation
            .wars
            .change_command(&ctx, "open", war, max_minutes)
            .await;
        if ok { Ok(result) } else { Err(result) }
    }

    #[cfg(feature = "test-hooks")]
    fn test_zone(&self, world: WorldId, zone: ZoneId) -> Option<&ZoneHandle> {
        self.service
            .worlds
            .iter()
            .find(|entry| entry.config.id == world)?
            .zones
            .get(&zone)
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) async fn combat(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        event: CombatEvent,
    ) -> bool {
        match self.test_zone(world, zone) {
            Some(zone) => zone.combat(character, event).await,
            None => false,
        }
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) async fn panic_zone(&self, world: WorldId, zone: ZoneId) -> bool {
        match self.test_zone(world, zone) {
            Some(zone) => zone.panic_for_test().await,
            None => false,
        }
    }

    /// Wait for an administrator's request to run the existing graceful shutdown.
    pub(crate) async fn gm_shutdown(&self) -> Duration {
        let mut requests = self.gm_shutdown.subscribe();
        let duration = requests
            .wait_for(|state| matches!(state, ShutdownState::Requested(_)))
            .await
            .ok()
            .and_then(|request| match *request {
                ShutdownState::Requested(duration) => Some(duration),
                _ => None,
            });
        match duration {
            Some(duration) => duration,
            None => std::future::pending().await,
        }
    }

    /// The operator's handle on the shutdown decision, for the status socket.
    pub(crate) fn shutdown_control(&self) -> ShutdownControl {
        ShutdownControl {
            state: self.gm_shutdown.clone(),
            skip: self.operator_skip.clone(),
        }
    }

    /// Resolves each time an operator asks to skip the countdown of a running shutdown.
    pub(crate) fn operator_skip(&self) -> Arc<Notify> {
        self.operator_skip.clone()
    }

    pub(crate) fn begin_shutdown(&self, mut duration: Duration) -> Duration {
        self.gm_shutdown.send_modify(|request| {
            if let ShutdownState::Requested(requested) = *request {
                duration = requested;
            }
            *request = ShutdownState::InProgress(Instant::now() + duration);
        });
        duration
    }

    pub(crate) async fn stop(mut self) -> Result<(), NetworkError> {
        // Before any session is told to save and leave, so no war tick reads those departures.
        self.service.world_data.simulation.wars.begin_stop();
        self.gm_shutdown
            .send_replace(ShutdownState::InProgress(Instant::now()));
        self.shutdown.send_replace(true);
        if let Some(task) = self.task.as_mut() {
            let result = task.await;
            self.task.take();
            result??;
        }
        Ok(())
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Makes each listener of one server: bound to a socket, or in memory for the harness.
struct Binder<'a> {
    transport: &'a Transport,
    limits: &'a Limits,
    handshake_permits: &'a Arc<Semaphore>,
    #[cfg(feature = "test-hooks")]
    max_handshakes: usize,
    check: &'a AdmissionCheck,
    trusted_proxies: &'a [std::net::IpAddr],
}

impl Binder<'_> {
    /// The harness's raw connections to the listener at `addr`.
    #[cfg(feature = "test-hooks")]
    fn raw_accepts(&self, addr: SocketAddr) -> RawAccepts {
        match self.transport {
            Transport::Memory(hub) => hub.take_accepts(addr),
            Transport::Tls(_) => None,
        }
    }

    #[cfg(not(feature = "test-hooks"))]
    fn raw_accepts(&self, _: SocketAddr) -> RawAccepts {}

    async fn bind(&self, addr: SocketAddr, capacity: usize) -> Result<Listener, cs_net::ConnectError> {
        match self.transport {
            Transport::Tls(tls) => {
                let mut listener_config = ListenerConfig::new(addr, tls.clone());
                self.limits.config().apply_to(&mut listener_config);
                listener_config.shared_handshake_permits = Some(self.handshake_permits.clone());
                listener_config.admission = Some(self.check.clone());
                // LIM-003: a handshake cut at its timeout strikes its client, the PROXY source.
                listener_config.on_handshake_timeout = Some(self.limits.timeout_hook());
                // LIM-004 (Q-1685): an oversized or undecodable frame strikes its client too.
                listener_config.connection.on_malformed_frame = Some(self.limits.malformed_frame_hook());
                listener_config.trusted_proxies = self.trusted_proxies.to_vec();
                listener_config.connection.outbound_capacity = capacity;
                Listener::bind(listener_config).await
            }
            // The same connection settings, admission check and listed proxies, with no socket or
            // TLS handshake in front of them.
            #[cfg(feature = "test-hooks")]
            Transport::Memory(hub) => {
                let mut listener_config = cs_net::testing::MemoryListenerConfig::new(addr);
                self.limits
                    .config()
                    .apply_to_connection(&mut listener_config.connection);
                listener_config.accept_capacity = self.max_handshakes;
                listener_config.admission = Some(self.check.clone());
                listener_config.trusted_proxies = self.trusted_proxies.to_vec();
                listener_config.connection.outbound_capacity = capacity;
                listener_config.connection.on_malformed_frame = Some(self.limits.malformed_frame_hook());
                let connection = listener_config.connection.clone();
                let (listener, connector) = Listener::in_memory(listener_config)?;
                hub.register(connector, connection);
                Ok(listener)
            }
        }
    }
}

fn world_queue_capacity(world: &WorldConfig, startup_npcs: usize) -> usize {
    if world.outbound_capacity == 0 {
        // Leave room for ZoneRules alongside the existing entry packets.
        world.capacity as usize + startup_npcs + 5
    } else {
        world.outbound_capacity
    }
}

async fn resolve(host: &str, port: u16) -> Result<SocketAddr, NetworkError> {
    tokio::net::lookup_host((host, port))
        .await?
        .next()
        .ok_or(NetworkError::Config("listener address resolved to no addresses"))
}

async fn serve_all(
    listeners: Vec<(Listener, Route, RawAccepts)>,
    service: Arc<Service>,
    shutdown: watch::Sender<bool>,
    stop: watch::Receiver<bool>,
    mut supervisor: ZoneSupervisor,
    _maintenance: MaintenanceTask,
) -> Result<(), NetworkError> {
    let mut workers = JoinSet::new();
    for (listener, route, raw) in listeners {
        workers.spawn(
            serve(
                listener,
                raw,
                route,
                service.clone(),
                shutdown.clone(),
                stop.clone(),
            )
            .with_current_subscriber(),
        );
    }
    let (finish_checkpoints, checkpoint_stop) = watch::channel(false);
    let mut checkpoints = JoinSet::new();
    for world in &service.worlds {
        let clock = world.clock.clone();
        let storage = service.storage.clone();
        let stop = checkpoint_stop.clone();
        checkpoints
            .spawn(async move { clock.checkpoint_worker(&storage, stop).await }.with_current_subscriber());
    }
    let mut result = Ok(());
    let interval = Duration::from_secs(60);
    let mut audit = interval_at(Instant::now() + interval, interval);
    audit.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut weather = interval_at(Instant::now() + clock::TICK, clock::TICK);
    weather.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let party_interval = Duration::from_millis(50);
    let mut party = interval_at(Instant::now() + party_interval, party_interval);
    party.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut war_tick = interval_at(Instant::now() + crate::war::TICK, crate::war::TICK);
    war_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let board_settings = &service.world_data.simulation.board_settings;
    let mut boards = interval_at(Instant::now() + board_settings.sweep, board_settings.sweep);
    boards.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut next_prune = Instant::now();
    // ISV-110, CHA-004, OPS-033: the daily pass, in bounded batches on a task of its own.
    let mut daily_pass: Option<JoinHandle<()>> = None;
    while !workers.is_empty() {
        tokio::select! {
            _ = audit.tick() => {
                service.login.flush_audit();
                if Instant::now() >= next_prune {
                    let days = service.world_data.simulation.inventory.log_days;
                    let cutoff = crate::login::now() - i64::from(days) * cs_storage::SECS_PER_DAY;
                    let script_cutoff = crate::login::now() - service.world_data.script_log_days * cs_storage::SECS_PER_DAY;
                    let mall_days = service.world_data.simulation.mall.log_days;
                    let mall_prune = mall_days == 0 || service.storage.mall_request(cs_storage::mall::Request::Prune(
                        crate::login::now() - i64::from(mall_days) * cs_storage::SECS_PER_DAY,
                    )).is_ok();
                    // A pass still deleting a large backlog goes on; the next starts after it.
                    if daily_pass.as_ref().is_none_or(JoinHandle::is_finished) {
                        let pass = crate::retention::DailyPass {
                            item_log_before: cutoff,
                            social_pending_before: crate::retention::social_pending_cutoff(
                                crate::login::now(),
                                service.world_data.social_pending_days,
                            ),
                            audit: service.audit_files.clone(),
                        };
                        daily_pass = Some(tokio::spawn(
                            crate::retention::daily_pass(service.storage.clone(), pass).with_current_subscriber(),
                        ));
                    }
                    if mall_prune
                        && service.storage.world_request(cs_storage::world::WorldRequest::PruneScriptLog(script_cutoff)).is_ok()
                        && service.storage.world_request(cs_storage::world::WorldRequest::PruneFortunes(
                            crate::login::now().div_euclid(cs_storage::SECS_PER_DAY) - 7,
                        )).is_ok()
                    {
                        next_prune = Instant::now() + Duration::from_secs(86_400);
                    }
                }
            }
            _ = boards.tick(), if board_settings.enabled => {
                let now = Instant::now();
                for world in &service.worlds {
                    if let Some(board) = service.world_data.simulation.board(world.config.id) {
                        board.posts().sweep(now, board_settings);
                    }
                }
            }
            _ = party.tick() => {
                for world in &service.worlds {
                    if let Some(parties) = service.world_data.simulation.parties(world.config.id) {
                        parties.tick();
                    }
                }
            }
            _ = war_tick.tick(), if service.war_ticks_in_background() => service.war_tick().await,
            _ = weather.tick() => {
                for world in &service.worlds {
                    if let Err(error) = world.clock.tick(&world.zones) {
                        error!(world = world.config.id, %error, "world clock update failed");
                    }
                    world.schedules.tick(world).await;
                }
            }
            () = supervisor.observe_exit(), if !supervisor.is_empty() => {},
            Some(completed) = workers.join_next() => {
                if let Err(error) = completed.map_err(NetworkError::Task).and_then(|value| value) {
                    shutdown.send_replace(true);
                    result = Err(error);
                }
            }
        }
    }
    // The pass holds a storage handle; stop it so storage can drain and close.
    if let Some(pass) = daily_pass {
        pass.abort();
    }
    supervisor.shutdown().await;
    finish_checkpoints.send_replace(true);
    while let Some(saved) = checkpoints.join_next().await {
        if let Err(error) = saved
            .map_err(NetworkError::Task)
            .and_then(|value| value.map_err(Into::into))
            && result.is_ok()
        {
            result = Err(error);
        }
    }
    service.login.flush_audit();
    result
}

async fn serve(
    listener: Listener,
    mut raw: RawAccepts,
    route: Route,
    service: Arc<Service>,
    stop: watch::Sender<bool>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), NetworkError> {
    let mut sessions = JoinSet::new();
    let result = loop {
        tokio::select! {
            biased;
            () = async { let _ = shutdown.wait_for(|stopping| *stopping).await; } => break Ok(()),
            // A session's panic ends that session only (ARCH-121), handled (ENG-049).
            Some(result) = sessions.join_next() => log_session_exit(result),
            accepted = listener.accept() => match accepted {
                Ok(incoming) => {
                    sessions.spawn(crate::panics::handled(session::run(incoming, route.clone(), service.clone(), shutdown.clone()).with_current_subscriber()));
                }
                Err(error) => if let Some(closed) = rejected(error) {
                    break Err(closed);
                },
            },
            Some(incoming) = next_raw(&mut raw) => {
                sessions.spawn(crate::panics::handled(session::run(incoming, route.clone(), service.clone(), shutdown.clone()).with_current_subscriber()));
            }
        }
    };
    drop(listener);
    if result.is_err() {
        stop.send_replace(true);
    }
    while let Some(result) = sessions.join_next().await {
        log_session_exit(result);
    }
    result
}

/// A connection that failed before it was established, as `accept` reports it: the listener's
/// own end ([`cs_net::ConnectError::ListenerClosed`]) is returned. Anything else is logged at
/// `debug` only: a forwarder's health check that closed at or before TLS (NET-005), a failed
/// TLS handshake, a connection's I/O error of any kind (a reset peer is a broken pipe on
/// Windows), or a refusal that the transport and the limits already counted and log at most
/// once a minute (LIM-020).
fn rejected(error: cs_net::ConnectError) -> Option<NetworkError> {
    match error {
        cs_net::ConnectError::ListenerClosed => Some(cs_net::ConnectError::ListenerClosed.into()),
        error => {
            debug!(%error, "transport rejected a connection");
            None
        }
    }
}

fn log_session_exit(result: Result<(), tokio::task::JoinError>) {
    if let Err(error) = result
        && !error.is_cancelled()
    {
        error!(%error, "session task failed");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::fs;

    use super::*;

    /// NET-005, LIM-020: what reaches the accept loop from a forwarder's health checks (a
    /// trusted peer that closes with no bytes, or after a PROXY header, at the TLS handshake) and
    /// from the other failed handshakes and refusals is logged at `debug`, never at `warn`; only
    /// the listener's own end stops the loop, and a connection's broken pipe (a reset peer on
    /// Windows) is one more rejection.
    #[test]
    fn net_005_rejected_connections_log_at_debug_and_only_a_closed_listener_ends_the_loop() {
        use cs_net::ConnectError;
        use cs_net::proxy::ProxyError;

        // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::net_005_rejected_connections_log_at_debug_and_only_a_closed_listener_ends_the_loop"
        )) {
            return;
        }

        #[derive(Clone, Default)]
        struct Log(Arc<std::sync::Mutex<Vec<u8>>>);
        impl io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let capture = |level| {
            let log = Log::default();
            let writer = log.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            (log, subscriber)
        };
        let errors = || {
            [
                ConnectError::Proxy(ProxyError::Truncated),
                ConnectError::Io(io::ErrorKind::ConnectionReset.into()),
                ConnectError::Io(io::ErrorKind::BrokenPipe.into()),
                ConnectError::Tls(io::ErrorKind::UnexpectedEof.into()),
                ConnectError::Tls(io::ErrorKind::ConnectionReset.into()),
                ConnectError::Tls(io::Error::new(io::ErrorKind::InvalidData, "bad hello")),
                ConnectError::HandshakeTimeout,
                ConnectError::HandshakeLimit,
                ConnectError::Admission(cs_net::AdmissionRejected),
            ]
        };
        // Every captured line is one of the nine rejections, at `debug`: none is at `warn` or above.
        let (debug, subscriber) = capture(tracing::Level::DEBUG);
        tracing::subscriber::with_default(subscriber, || {
            for error in errors() {
                assert!(rejected(error).is_none());
            }
        });
        let debug = String::from_utf8_lossy(&debug.0.lock().unwrap()).into_owned();
        assert_eq!(debug.lines().count(), 9, "{debug}");
        assert!(
            debug
                .lines()
                .all(|line| line.contains(" DEBUG ") && line.contains("transport rejected a connection")),
            "{debug}"
        );

        let closed = rejected(ConnectError::ListenerClosed);
        assert!(matches!(
            closed,
            Some(NetworkError::Transport(ConnectError::ListenerClosed))
        ));
    }

    fn tls_config(dir: &std::path::Path) -> TlsConfig {
        TlsConfig {
            cert_path: dir.join("server.crt"),
            key_file: dir.join("server.key"),
            #[cfg(feature = "dev-plaintext")]
            dev_plaintext: false,
        }
    }

    /// OPS-001, server side: the game host serves TLS with the certificate chain and private key
    /// for its host name from the configured files, and refuses to start without a usable pair.
    /// The hosting guide names everything else a realm needs: the `cs-server` host, the static
    /// HTTPS content host, the content signing key and the realm file.
    #[test]
    fn ops_001_the_game_host_loads_its_tls_certificate_and_key_and_the_guide_names_each_need() {
        let dir = tempfile::TempDir::new().unwrap();
        let config = tls_config(dir.path());
        let identity = rcgen::generate_simple_self_signed(vec!["game.example.net".into()]).unwrap();

        // No key file.
        fs::write(&config.cert_path, identity.cert.pem()).unwrap();
        assert!(matches!(load_tls(&config), Err(NetworkError::TlsKey(_))));
        // A key file that holds no key.
        fs::write(&config.key_file, "not a key").unwrap();
        assert!(matches!(load_tls(&config), Err(NetworkError::PrivateKey)));
        // A key that is not the certificate's.
        let other = rcgen::generate_simple_self_signed(vec!["other.example.net".into()]).unwrap();
        fs::write(&config.key_file, other.signing_key.serialize_pem()).unwrap();
        assert!(matches!(load_tls(&config), Err(NetworkError::Tls)));
        // The pair: loaded; the key bytes are kept in their redacting wrapper.
        let pem = identity.signing_key.serialize_pem();
        fs::write(&config.key_file, &pem).unwrap();
        let (_, key) = load_tls(&config).unwrap();
        assert_eq!(key.unwrap().expose_bytes(), pem.as_bytes());

        let guide = include_str!("../../../../docs/hosting.md");
        let needs = guide
            .lines()
            .find(|line| line.starts_with("A realm needs"))
            .unwrap();
        for need in [
            "`cs-server`",
            "TLS certificate and key",
            "static HTTPS content host",
            "realm file",
            "signing",
        ] {
            assert!(
                needs.contains(need),
                "the guide's first paragraph does not name {need}"
            );
        }
    }

    /// A release of the synthetic realm whose minimum client build is `minimum`.
    fn release_with_minimum(minimum: &str) -> ReleaseManifest {
        ReleaseManifest::new(
            cs_pack_core::ReleaseIdentity {
                realm: "synthetic-realm".parse().unwrap(),
                channel: "live".parse().unwrap(),
                release: std::num::NonZeroU64::MIN,
            },
            time::OffsetDateTime::UNIX_EPOCH,
            Vec::new(),
            cs_pack_core::ClientVersions {
                minimum: minimum.parse().unwrap(),
                recommended: minimum.parse().unwrap(),
            },
        )
        .unwrap()
    }

    /// A realm file of exactly `len` bytes named `name`: the name line comes last, with no
    /// newline after its closing quote, and a comment before it pads the file to `len`.
    fn realm_file_bytes(name: &str, len: usize) -> Vec<u8> {
        use base64::Engine as _;
        let key = cs_pack_core::SecretKey::generate().unwrap().public_key();
        let head = format!(
            concat!(
                "id = \"synthetic-realm\"\n",
                "content_url = \"https://content.example.invalid\"\n",
                "content_keys = [{{ id = \"{}\", key = \"{}\" }}]\n",
                "channel = \"live\"\n",
                "login = {{ host = \"127.0.0.1\", port = 15100 }}\n",
            ),
            key.id(),
            base64::engine::general_purpose::STANDARD.encode(key.as_bytes()),
        );
        let tail = format!("name = \"{name}\"");
        let padding = len - head.len() - tail.len() - 3;
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(b"# ");
        bytes.extend(std::iter::repeat_n(b'x', padding));
        bytes.push(b'\n');
        bytes.extend_from_slice(tail.as_bytes());
        assert_eq!(bytes.len(), len);
        bytes
    }

    fn content_config(realm_file: Option<std::path::PathBuf>) -> ContentConfig {
        let mut config = ServerConfig::load_with_env(None, &std::collections::BTreeMap::new(), &[])
            .unwrap()
            .content;
        config.realm_file = realm_file;
        config
    }

    /// ENG-082, SES-002, MSG-001 (`HelloOk.realm_name string<64>`, `HelloReject.min_client_build
    /// string<32>`): the hello names the realm file's realm and the release's minimum client
    /// build, and a value longer than its wire field refuses the start instead of being cut.
    /// The realm file is read up to its bound (PKG-001's 64 KiB) and one byte more: a file of
    /// exactly the bound is read whole, one byte over it is refused.
    #[test]
    fn eng_082_the_hello_keeps_the_realm_name_and_minimum_build_within_their_wire_fields() {
        let hash = BlobHash::from_bytes([7; 32]);
        let short = release_with_minimum("0.1.0");
        // The release realm names the hello when no realm file is set.
        let (hello, realm, minimum) = release_hello(&content_config(None), &short, hash).unwrap();
        assert_eq!(
            (hello.realm_name.as_str(), realm.as_str()),
            ("synthetic-realm", "synthetic-realm")
        );
        assert_eq!(minimum, "0.1.0");
        assert_eq!(hello.release_hash, [7; 32]);

        // A minimum build of exactly 32 bytes fits; 33 do not, even with a short realm name.
        let fits = format!("0.1.0-{}", "a".repeat(26));
        assert_eq!(fits.len(), 32);
        let (_, _, minimum) =
            release_hello(&content_config(None), &release_with_minimum(&fits), hash).unwrap();
        assert_eq!(minimum, fits);
        let over = format!("{fits}b");
        assert!(matches!(
            release_hello(&content_config(None), &release_with_minimum(&over), hash),
            Err(NetworkError::Config(_))
        ));

        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("synthetic.csrealm");
        let config = content_config(Some(path.clone()));
        // A realm name of exactly 64 bytes fits; 65 do not, with a short minimum build.
        let name = "N".repeat(64);
        fs::write(&path, realm_file_bytes(&name, 1024)).unwrap();
        let (hello, realm, _) = release_hello(&config, &short, hash).unwrap();
        assert_eq!(
            (hello.realm_name, realm.as_str()),
            (name.clone(), "synthetic-realm")
        );
        fs::write(&path, realm_file_bytes(&format!("{name}N"), 1024)).unwrap();
        assert!(matches!(
            release_hello(&config, &short, hash),
            Err(NetworkError::Config(_))
        ));

        // A file of exactly the bound is read to its last byte (the name's closing quote).
        fs::write(&path, realm_file_bytes("Synthetic Test", MAX_REALM_FILE_BYTES)).unwrap();
        let (hello, _, _) = release_hello(&config, &short, hash).unwrap();
        assert_eq!(hello.realm_name, "Synthetic Test");
        // One byte over the bound is refused, though its first 64 KiB parse.
        let mut over = realm_file_bytes("Synthetic Test", MAX_REALM_FILE_BYTES);
        assert!(Realm::parse(&over, false).is_ok());
        over.push(b'\n');
        fs::write(&path, &over).unwrap();
        assert!(matches!(
            release_hello(&config, &short, hash),
            Err(NetworkError::RealmName)
        ));
    }

    /// SRV-002, SRV-003 (Q-1651): the countdown left of a shutdown, in whole seconds rounded up,
    /// as `cs-server shutdown` and the GM command report it to a second request.
    #[tokio::test(start_paused = true)]
    async fn srv_002_a_shutdown_reports_its_countdown_left_in_whole_seconds_rounded_up() {
        assert_eq!(ShutdownState::Idle.remaining(), None);
        assert_eq!(
            ShutdownState::Requested(Duration::from_secs(90)).remaining(),
            Some(90)
        );
        assert_eq!(
            ShutdownState::Requested(Duration::from_millis(1500)).remaining(),
            Some(2)
        );
        assert_eq!(ShutdownState::Requested(Duration::ZERO).remaining(), Some(0));
        // The clock is paused: no time passes between the deadline and the reading.
        let now = Instant::now();
        assert_eq!(
            ShutdownState::InProgress(now + Duration::from_secs(30)).remaining(),
            Some(30)
        );
        assert_eq!(
            ShutdownState::InProgress(now + Duration::from_millis(29_001)).remaining(),
            Some(30)
        );
        assert_eq!(ShutdownState::InProgress(now).remaining(), Some(0));

        // The operator's second request reports what is left and skips the rest.
        let (state, _) = watch::channel(ShutdownState::Idle);
        let control = ShutdownControl {
            state: state.clone(),
            skip: Arc::new(Notify::new()),
        };
        let countdown = Duration::from_millis(2500);
        assert_eq!(control.request(countdown), OperatorShutdown::Scheduled(countdown));
        assert_eq!(control.request(countdown), OperatorShutdown::Skipped(3));
    }
}
