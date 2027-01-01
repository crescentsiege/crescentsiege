//! The in-process server harness for fast unit tests (specs/60 TST-007, Q-1545).
//!
//! [`Harness`] starts the real server with only its I/O and time replaced:
//!
//! | Replaced | By |
//! |---|---|
//! | TCP listeners and TLS | `cs_net::testing` in-memory listeners: real frames, connection code, limits, PROXY v2 reader |
//! | the SQLite file | `SqliteStorage::open_in_memory` behind the real storage task |
//! | the zone tick timer | manual ticks ([`Harness::tick`]) |
//! | the world clock, limits clock and storage clock | stepped clocks ([`Harness::advance`]) |
//! | the status socket | none |
//!
//! Content is not replaced: the server loads a release folder through the real readers, exactly
//! as `cs-server run` does, so a test builds a small synthetic release with the real writers.
//! After accept, a session runs the same code as one from a socket (`net::session::run`).
//!
//! The war tick is manual too ([`Harness::war_tick`]; `config.background_war_ticks_for_test` keeps
//! it on Tokio's clock instead; `config.background_zone_ticks_for_test` does so for the zones'
//! ticks), and the war clock is the storage clock
//! (so [`Harness::advance`] moves it) unless the configuration already sets one with
//! `config.war.set_clock_for_test`. Quest times (`started_at`, `completed_at`, repeat cooldowns)
//! are on the storage clock too.
//!
//! What stays on Tokio's clock: the transport timers (first message, login deadline, ping, idle)
//! and the server's other background intervals (world clock broadcast, party and board sweeps,
//! the audit flush). They do not make a test wait. A test that needs one of them to fire pauses
//! Tokio's clock itself.
//!
//! A harness started with [`Harness::start_on_file`] uses a real SQLite file instead, locked as
//! `cs-server run` locks it, and [`Harness::run_until_stop_file`] runs it to its end as
//! `cs-server run --ready-file --stop-file` does ([`Harness::run_until_signal_for_test`] with
//! shutdown signals the test sends, such as a Windows console close).
//!
//! A harness started with [`Harness::start_restartable`] keeps its in-memory database between
//! servers: [`Harness::restart`] stops the server and starts a new one on the same data and
//! clocks, as a process restart over the same database file would.
//!
//! Limits of the harness: the GM item-log command reads the database file directly, so it finds
//! no rows here; profile reload reads the release folder again.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cs_bot::Bot;
use cs_storage::{Clock, SqliteStorage, StorageHandle, WorldId, ZoneId};
use thiserror::Error;

use super::{CombatTestCommand, CombatTestReply, Server, ServerError};
use crate::config::{ConfigError, LimitsClockForTest, QuestClockForTest, ServerConfig};
use crate::content;
use crate::database::{check_database, database_path, lock_database};
use crate::net::{MemoryHub, NetworkSettings};
use crate::world;

/// Why a [`Harness`] call failed.
#[derive(Debug, Error)]
pub enum HarnessError {
    #[error(transparent)]
    Server(#[from] ServerError),
    #[error(transparent)]
    Bot(#[from] cs_bot::BotError),
    #[error("the server is not serving connections")]
    NotServing,
    #[error("the server has no listener at {0}")]
    NoListener(SocketAddr),
    #[error("the server does not host world {0}")]
    NoWorld(WorldId),
    #[error("zone {zone} of world {world} did not run its ticks")]
    Tick { world: WorldId, zone: ZoneId },
    #[error("the world clock of world {0} did not advance")]
    Clock(WorldId),
    #[error("the harness was not started with `start_restartable`")]
    NotRestartable,
    #[error("could not seed the storage: {0}")]
    Seed(String),
    #[error("a wire script needs at least one source address")]
    NoSource,
}

/// A running in-process server and the doubles that drive it. See the module documentation.
#[derive(Debug)]
pub struct Harness {
    server: Server,
    hub: MemoryHub,
    limits_clock: cs_net::limits::ManualClock,
    storage_clock: cs_storage::ManualClock,
    /// The part of [`Self::advance`] under one second that the storage clock has not shown yet.
    storage_carry: Mutex<Duration>,
    next_port: AtomicU16,
    /// The database and configuration a restart reuses ([`Self::start_restartable`]).
    durable: Option<Durable>,
}

/// What a restartable harness keeps between servers.
#[derive(Debug)]
struct Durable {
    /// The configuration as the harness started the server.
    config: ServerConfig,
    /// The shared in-memory database's name.
    database: String,
    /// An idle storage on the database that keeps it alive while no server has it open.
    _keeper: SqliteStorage,
}

impl Harness {
    /// A configuration for the release folder `content` of realm `realm`, channel `live`: one
    /// world (id 1) on the login listener, a cheap password hash, and defaults elsewhere. Change
    /// any field before [`Self::start`]. Nothing in it names a file the harness opens except
    /// the content folder.
    pub fn config(content: &Path, realm: &str) -> Result<ServerConfig, ConfigError> {
        let mut config = ServerConfig::load_with_env(None, &BTreeMap::new(), &[])?;
        config.content.path = content.to_path_buf();
        config.content.realm = realm
            .parse()
            .map_err(|_| ConfigError::Validation(format!("content.realm {realm:?} is not a realm id")))?;
        config.content.realm_file = None;
        config.content.release_dir = None;
        config.login.address = "127.0.0.1".to_owned();
        config.login.port = 0;
        // The cheapest Argon2id the validation accepts: tests are not measuring the hash.
        config.login.password_hash.memory_kib = 64;
        config.login.password_hash.iterations = 1;
        config.login.password_hash.parallelism = 1;
        for world in &mut config.worlds {
            world.address.clone_from(&config.login.address);
            world.port = 0;
        }
        Ok(config)
    }

    /// Start the server on `config` with every double in place. The harness overrides only what
    /// the doubles need: manual zone ticks, the limits clock, and no status socket. `[tls]` and
    /// `[storage] path` are not read.
    ///
    /// Give each world that does not share the login listener its own address or port: with no
    /// socket, port 0 stays 0, and a listener is found by its address.
    pub async fn start(config: ServerConfig) -> Result<Self, HarnessError> {
        Self::start_seeded(config, |_| Ok(())).await
    }

    /// As [`Self::start`], with `seed` writing to the in-memory storage after it is migrated and
    /// before the server loads its world state from it: the records a running server finds at
    /// start (clans and their members, contacts, letters), written by the storage's own writers.
    pub async fn start_seeded(
        config: ServerConfig,
        seed: impl FnOnce(&SqliteStorage) -> Result<(), cs_storage::StorageError> + Send + 'static,
    ) -> Result<Self, HarnessError> {
        Self::start_on(config, None, seed).await
    }

    /// As [`Self::start`], on a shared in-memory database that [`Self::restart`] can start the
    /// next server on.
    pub async fn start_restartable(config: ServerConfig) -> Result<Self, HarnessError> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let database = format!(
            "cs_server_harness_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        Self::start_on(config, Some(database), |_| Ok(())).await
    }

    /// As [`Self::start`], on the SQLite database file `db` (created and migrated if missing)
    /// with its run lock held, as `cs-server run` opens it: for tests of how a run ends with
    /// its database (a temporary file is local I/O, which TST-007 allows).
    pub async fn start_on_file(config: ServerConfig, db: &Path) -> Result<Self, HarnessError> {
        let (mut config, limits_clock, storage_clock) = Self::doubles(config);
        // As `cs-server run` has it: the configured database is the one opened, which the item
        // log readers (GM-010, GM-012) and a profile reload open by its path.
        config.storage.path = db.to_path_buf();
        let hub = MemoryHub::default();
        let server = Server::start_in_process(
            config,
            hub.clone(),
            Arc::new(storage_clock.clone()),
            Store::File(db.to_path_buf()),
            |_| Ok(()),
        )
        .await?;
        Ok(Self::assemble(server, hub, limits_clock, storage_clock, None))
    }

    /// Runs the server as `cs-server run --ready-file --stop-file` does, with the stop file as
    /// its only shutdown signal ([`Server::run_until_stop_file`]): writes `ready_file`, waits
    /// for the stop file, shuts down gracefully and removes `ready_file` last.
    ///
    /// # Errors
    ///
    /// As [`Server::run_until_signal`].
    pub async fn run_until_stop_file(
        self,
        ready_file: Option<&Path>,
        stop_file: super::StopFile,
    ) -> Result<(), HarnessError> {
        Ok(self.server.run_until_stop_file(ready_file, stop_file).await?)
    }

    /// As [`Self::run_until_stop_file`], with the shutdown signals a test sends on `signals`
    /// in place of the process's ones ([`Server::run_until_signal_for_test`]), such as a
    /// Windows console close; the stop file is optional.
    ///
    /// # Errors
    ///
    /// As [`Server::run_until_signal`].
    pub async fn run_until_signal_for_test(
        self,
        ready_file: Option<&Path>,
        stop_file: Option<super::StopFile>,
        signals: tokio::sync::mpsc::UnboundedReceiver<super::ShutdownSignal>,
    ) -> Result<(), HarnessError> {
        Ok(self
            .server
            .run_until_signal_for_test(ready_file, stop_file, signals)
            .await?)
    }

    /// The harness's clocks, and `config` with the settings its doubles need.
    fn doubles(
        mut config: ServerConfig,
    ) -> (ServerConfig, cs_net::limits::ManualClock, cs_storage::ManualClock) {
        let limits_clock = cs_net::limits::ManualClock::new();
        let storage_clock = cs_storage::ManualClock::new(crate::login::now());
        config.manual_zone_ticks_for_test = !config.background_zone_ticks_for_test;
        config.manual_war_ticks_for_test = !config.background_war_ticks_for_test;
        config.limits_clock_for_test = LimitsClockForTest(Some(limits_clock.clone()));
        config.quest_clock_for_test = QuestClockForTest(Some(storage_clock.clone()));
        config.server.status_socket = None;
        config.war.default_clock_for_test(storage_clock.clone());
        (config, limits_clock, storage_clock)
    }

    async fn start_on(
        config: ServerConfig,
        database: Option<String>,
        seed: impl FnOnce(&SqliteStorage) -> Result<(), cs_storage::StorageError> + Send + 'static,
    ) -> Result<Self, HarnessError> {
        let (config, limits_clock, storage_clock) = Self::doubles(config);
        let durable = match database {
            Some(database) => {
                let keeper = SqliteStorage::open_shared_in_memory(
                    &database,
                    cs_storage::StorageConfig::default(),
                    Arc::new(storage_clock.clone()),
                )
                .map_err(ServerError::from)?;
                Some(Durable {
                    config: config.clone(),
                    database,
                    _keeper: keeper,
                })
            }
            None => None,
        };
        Self::launch(config, limits_clock, storage_clock, durable, seed).await
    }

    /// Start a server on the harness's doubles. `seed` runs once, on this server's storage; a
    /// restart passes none, as the data is already in the shared database.
    async fn launch(
        config: ServerConfig,
        limits_clock: cs_net::limits::ManualClock,
        storage_clock: cs_storage::ManualClock,
        durable: Option<Durable>,
        seed: impl FnOnce(&SqliteStorage) -> Result<(), cs_storage::StorageError> + Send + 'static,
    ) -> Result<Self, HarnessError> {
        let hub = MemoryHub::default();
        let server = Server::start_in_process(
            config,
            hub.clone(),
            Arc::new(storage_clock.clone()),
            durable
                .as_ref()
                .map_or(Store::Private, |durable| Store::Shared(durable.database.clone())),
            seed,
        )
        .await?;
        Ok(Self::assemble(server, hub, limits_clock, storage_clock, durable))
    }

    fn assemble(
        server: Server,
        hub: MemoryHub,
        limits_clock: cs_net::limits::ManualClock,
        storage_clock: cs_storage::ManualClock,
        durable: Option<Durable>,
    ) -> Self {
        Self {
            server,
            hub,
            limits_clock,
            storage_clock,
            storage_carry: Mutex::default(),
            next_port: AtomicU16::new(40_000),
            durable,
        }
    }

    /// Stop the server as [`Self::shutdown`] does and start a new one on the same configuration,
    /// in-memory database and clocks: what a server restart over the same database file sees.
    /// Every connection of the old server is closed.
    pub async fn restart(self) -> Result<Self, HarnessError> {
        let Self {
            server,
            limits_clock,
            storage_clock,
            durable,
            ..
        } = self;
        let durable = durable.ok_or(HarnessError::NotRestartable)?;
        server.shutdown().await?;
        let config = durable.config.clone();
        Self::launch(config, limits_clock, storage_clock, Some(durable), |_| Ok(())).await
    }

    /// Run one war tick in every hosted world at the war clock's current time: what the
    /// server's background war interval does (`war::TICK`), which the harness turns off.
    pub async fn war_tick(&self) -> Result<(), HarnessError> {
        if self.server.war_tick_for_test().await {
            Ok(())
        } else {
            Err(HarnessError::NotServing)
        }
    }

    /// The running server, for its test hooks and its services.
    pub const fn server(&self) -> &Server {
        &self.server
    }

    /// The in-memory storage, through the real bounded storage task.
    pub const fn storage(&self) -> &StorageHandle {
        self.server.storage()
    }

    /// A bot connected to the login listener from a loopback address the harness picks.
    pub fn connect(&self) -> Result<Bot, HarnessError> {
        self.connect_from(self.next_peer())
    }

    /// A bot connected to the login listener as the peer `from`, which the admission limits,
    /// the login throttles and the logs see as the client's address.
    pub fn connect_from(&self, from: SocketAddr) -> Result<Bot, HarnessError> {
        Ok(Bot::from_connection(self.connection(None, from)?))
    }

    /// A bot connected to the listener of `world` (the login listener when they share one).
    pub fn connect_world(&self, world: WorldId) -> Result<Bot, HarnessError> {
        self.connect_world_from(world, self.next_peer())
    }

    /// As [`Self::connect_world`], as the peer `from`.
    pub fn connect_world_from(&self, world: WorldId, from: SocketAddr) -> Result<Bot, HarnessError> {
        Ok(Bot::from_connection(self.connection(Some(world), from)?))
    }

    /// The client end of a new in-memory connection to the login listener (`world` is `None`) or
    /// to a world's listener, for a client that is not cs-bot. Split it as any
    /// [`cs_net::ClientConnection`].
    pub fn connection(
        &self,
        world: Option<WorldId>,
        from: SocketAddr,
    ) -> Result<cs_net::ClientConnection, HarnessError> {
        let addr = match world {
            Some(world) => self
                .server
                .world_addr(world)
                .ok_or(HarnessError::NoWorld(world))?,
            None => self.server.login_addr().ok_or(HarnessError::NotServing)?,
        };
        let connector = self.hub.connector(addr).ok_or(HarnessError::NoListener(addr))?;
        Ok(connector.connect(from).map_err(cs_bot::BotError::Connect)?)
    }

    /// The client end of a new in-memory connection to the login listener (`world` is `None`) or
    /// to a world's listener from `proxy`, a listed proxy (`proxy.trusted_addresses`) that writes
    /// `preface`, a PROXY v2 header, first (NET-005). The listener reads it as a bound listener
    /// does and admits the client it names, which the server then sees as the connection's
    /// address. `None` is a LOCAL command, which makes no connection.
    pub async fn connect_through_proxy(
        &self,
        world: Option<WorldId>,
        proxy: SocketAddr,
        preface: &[u8],
    ) -> Result<Option<cs_net::ClientConnection>, HarnessError> {
        let addr = match world {
            Some(world) => self
                .server
                .world_addr(world)
                .ok_or(HarnessError::NoWorld(world))?,
            None => self.server.login_addr().ok_or(HarnessError::NotServing)?,
        };
        let connector = self.hub.connector(addr).ok_or(HarnessError::NoListener(addr))?;
        Ok(connector
            .connect_through_proxy(proxy, preface, cs_net::ConnectionConfig::default())
            .await
            .map_err(cs_bot::BotError::Connect)?)
    }

    /// The client side of a new in-memory connection to the login listener (`world` is `None`)
    /// or to a world's listener, as raw bytes: a test writes frames on it that no client codec
    /// would encode (`cs_proto::FrameWriter`), or runs a client over it
    /// (`cs_net::testing::client_over`) and writes such frames between that client's own. The
    /// server end is the real connection with the listener's settings and runs the same session
    /// code; only the listener's admission check is skipped.
    pub fn raw_connection(
        &self,
        world: Option<WorldId>,
        from: SocketAddr,
    ) -> Result<tokio::io::DuplexStream, HarnessError> {
        let addr = match world {
            Some(world) => self
                .server
                .world_addr(world)
                .ok_or(HarnessError::NoWorld(world))?,
            None => self.server.login_addr().ok_or(HarnessError::NotServing)?,
        };
        self.hub.raw(addr, from).ok_or(HarnessError::NoListener(addr))
    }

    fn next_peer(&self) -> SocketAddr {
        let port = self.next_port.fetch_add(1, Ordering::Relaxed).max(40_000);
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    /// Run `count` simulation ticks in every hosted zone of every world: one tick in each zone,
    /// in world and zone order, then the next. Returns when the ticks have run.
    pub async fn tick(&self, count: u64) -> Result<(), HarnessError> {
        for _ in 0..count {
            // Event rooms open and close between ticks (ROM-003): each turn ticks the zones running now.
            for (world, zone, room) in self.zones() {
                match self.tick_room(world, zone, room, 1).await {
                    Err(_) if room != 0 => {} // closed meanwhile
                    result => result?,
                }
            }
        }
        Ok(())
    }

    /// Run `count` simulation ticks in one zone (at most 10 000 a call).
    pub async fn tick_zone(&self, world: WorldId, zone: ZoneId, count: u64) -> Result<(), HarnessError> {
        self.tick_room(world, zone, 0, count).await
    }

    /// Run `count` simulation ticks in one event room of a zone (ROM-001), room 0 being the ordinary zone.
    pub async fn tick_room(
        &self,
        world: WorldId,
        zone: ZoneId,
        room: u16,
        count: u64,
    ) -> Result<(), HarnessError> {
        if count == 0 {
            return Ok(());
        }
        match self
            .server
            .test_combat_in_room(world, zone, room, CombatTestCommand::AdvanceTicks(count))
            .await
        {
            Some(CombatTestReply::TickTimes { .. }) => Ok(()),
            _ => Err(HarnessError::Tick { world, zone }),
        }
    }

    /// Step only the limits clock and the storage clock by `by` (whole seconds; the rest carries to the next call),
    /// and with the storage clock the war clock and what paces on it (war timings, event room starts and closes,
    /// ROM-003). The worlds' clocks and the zones' stay: for zones that tick on Tokio's clock
    /// (`config.background_zone_ticks_for_test`), which [`Self::advance`] cannot step.
    pub fn advance_storage_clock(&self, by: Duration) {
        self.limits_clock.advance(by);
        let seconds = {
            let mut carry = self.storage_carry.lock().unwrap_or_else(PoisonError::into_inner);
            let total = carry.saturating_add(by);
            *carry = Duration::from_nanos(u64::from(total.subsec_nanos()));
            total.as_secs()
        };
        self.storage_clock
            .advance_secs(i64::try_from(seconds).unwrap_or(i64::MAX));
    }

    /// Step the clocks by `by` without running a tick: each world's clock (elapsed and game
    /// time), the limits clock (token buckets, connection rates, automatic blocks) and the
    /// storage clock (whole seconds; the rest carries to the next call). Tokio's clock and the
    /// zones' tick counters do not move.
    pub async fn advance(&self, by: Duration) -> Result<(), HarnessError> {
        self.advance_storage_clock(by);
        let mut advanced = Vec::new();
        for (world, zone, _) in self.zones() {
            if advanced.contains(&world) {
                continue;
            }
            advanced.push(world);
            let command = CombatTestCommand::AdvanceClock {
                elapsed: by,
                game: by,
            };
            match self.server.test_combat(world, zone, command).await {
                Some(CombatTestReply::ClockAdvanced(_)) => {}
                _ => return Err(HarnessError::Clock(world)),
            }
        }
        Ok(())
    }

    /// The storage clock's current UTC time, in Unix seconds.
    pub fn storage_now(&self) -> i64 {
        self.storage_clock.now()
    }

    /// The running zones, event rooms included, in world, zone and room order.
    fn zones(&self) -> Vec<(WorldId, ZoneId, u16)> {
        let mut zones: Vec<_> = self
            .server
            .zone_tick_stats()
            .into_iter()
            .map(|stats| (stats.world, stats.zone, stats.room))
            .collect();
        zones.sort_unstable();
        zones
    }

    /// Stop the server as [`Server::shutdown`] does: save and disconnect every session, then
    /// drain storage.
    pub async fn shutdown(self) -> Result<(), HarnessError> {
        Ok(self.server.shutdown().await?)
    }
}

/// The storage a harness server opens.
enum Store {
    /// A private in-memory database.
    Private,
    /// The shared in-memory database of this name.
    Shared(String),
    /// A database file, locked as `cs-server run` locks it.
    File(PathBuf),
}

impl Server {
    /// [`Server::start`] with the harness's doubles: storage on `clock` as `store` says, and
    /// listeners in `hub` instead of sockets. `seed` writes to the storage after migration and before the world state loads.
    /// Content loads through the same reader, and the rest of start-up is the shared
    /// [`Server::start_network`].
    async fn start_in_process(
        config: ServerConfig,
        hub: MemoryHub,
        clock: Arc<dyn Clock>,
        store: Store,
        seed: impl FnOnce(&SqliteStorage) -> Result<(), cs_storage::StorageError> + Send + 'static,
    ) -> Result<Self, ServerError> {
        config.check_auto_register()?;
        config.check_war_config()?;
        let (server, settings, world_data) = tokio::task::spawn_blocking(move || {
            let content = content::load_content(&config.content)?;
            let settings = NetworkSettings::load_in_memory(&config, &content, hub)?;
            let storage_cfg = config.storage_config(content.retention_config());
            let (sqlite, lock, file) = match store {
                Store::Shared(name) => (
                    SqliteStorage::open_shared_in_memory(&name, storage_cfg, clock)?,
                    None,
                    None,
                ),
                Store::Private => (SqliteStorage::open_in_memory(storage_cfg, clock)?, None, None),
                Store::File(path) => {
                    let db = database_path(&path, true)?;
                    let lock = lock_database(&db)?;
                    // As `cs-server run` (OPS-031).
                    check_database(&db, config.storage.busy_timeout)?;
                    (
                        SqliteStorage::open(&db, storage_cfg, clock)?,
                        Some(lock),
                        Some(db),
                    )
                }
            };
            sqlite.discard_ground_familiars()?;
            seed(&sqlite)?;
            let server = Self::from_storage(config, content, sqlite, lock)?;
            // Without a database file the GM item-log reader, which opens the file itself,
            // finds nothing.
            let world_data = world::WorldData::load(
                &server.content,
                &server.config,
                server.storage.clone(),
                file.unwrap_or_default(),
            )?;
            Ok::<_, ServerError>((server, settings, world_data))
        })
        .await??;
        server.start_network(settings, world_data, None).await
    }
}
