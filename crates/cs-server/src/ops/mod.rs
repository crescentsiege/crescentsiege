//! Operating a running server: graceful shutdown (SRV-003), the status line (SRV-030) and the
//! local status socket with its live admin commands (SRV-031).
//!
//! - [`Connections`] lists every live session's output. The network layer registers each
//!   session (a narrow hook in `net/session.rs`); the status line counts them by protocol state
//!   and the shutdown countdown sends its notices through them.
//! - [`status`] gathers the numbers of SRV-030 into a [`StatusReport`], logs it every
//!   `[server] status_interval`, and answers `cs-server status` with the same report.
//! - [`protocol`] is the status socket's line protocol: one JSON request line, one JSON
//!   response line. [`client`] is the `cs-server` side of it.
//! - On Unix the socket lives in a directory that must be owner-only (created so if
//!   missing, checked before the socket is touched), is itself `0600`, refuses peers of
//!   another user and peers whose uid cannot be read, bounds each request's size and time, and
//!   logs every command with its caller's uid and pid from `SO_PEERCRED`, never with a
//!   password. The file is removed when the server stops or fails to start.
//! - On Windows the same requests go through a local named pipe named after the socket path
//!   ([`endpoint`], [`pipe`]); [`serve`] answers a connection on either.
//! - Live admin commands run the same functions as `cs-server account|character` against the
//!   running server's storage queue; see [`crate::admin`].
//! - [`shutdown`] is the countdown of SRV-003. [`crate::server::Server`] runs it, then saves,
//!   disconnects and drains storage.

pub mod client;
pub mod endpoint;
pub(crate) mod live;
#[cfg(windows)]
mod pipe;
pub mod protocol;
mod registry;
#[cfg(any(unix, windows))]
mod serve;
pub mod shutdown;
#[cfg(unix)]
mod socket;
pub mod status;
pub mod stop_file;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cs_storage::StorageHandle;
use thiserror::Error;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tracing::instrument::WithSubscriber as _;
use tracing::{info, warn};

use crate::config::ServerConfig;
use crate::login::{AccountLockouts, BanEvent, SessionRegistry};
use crate::net::HostedWorld;

#[cfg(windows)]
use self::pipe::{BoundPipe as BoundStatus, PipeServer as StatusServer};
pub(crate) use self::registry::Connections;
#[cfg(unix)]
use self::socket::{BoundSocket as BoundStatus, SocketServer as StatusServer};
pub use self::status::StatusReport;

/// Errors raised while opening the status socket (SRV-031).
#[derive(Debug, Error)]
pub enum OpsError {
    #[error("status socket {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "status socket {}: another server is answering on it; stop that server or configure another [server] status_socket",
        .0.display()
    )]
    InUse(PathBuf),
    #[error("status socket {}: the path exists and is not a socket; remove it or configure another [server] status_socket", .0.display())]
    NotASocket(PathBuf),
    #[error(
        "status socket directory {}: {reason}; it must be a real directory that belongs to the server's user and is closed to group and others (chmod 700), or configure another [server] status_socket",
        path.display()
    )]
    UnsafeDirectory { path: PathBuf, reason: &'static str },
    #[error(
        "status socket {}: the path is {len} bytes, over this platform's limit of {limit} bytes for a Unix socket path; configure a shorter [server] status_socket",
        path.display()
    )]
    PathTooLong { path: PathBuf, len: usize, limit: usize },
    #[error(
        "status pipe {name} (for status socket {}): another server, or another program, already holds it; stop that server or configure another [server] status_socket",
        path.display()
    )]
    PipeInUse { path: PathBuf, name: String },
}

/// The running server's operations: status line task, status socket and shutdown state.
pub(crate) struct Ops {
    connections: Arc<Connections>,
    status: Arc<status::StatusSource>,
    shutting_down: Arc<AtomicBool>,
    stop: watch::Sender<bool>,
    status_line: Option<JoinHandle<()>>,
    #[cfg(any(unix, windows))]
    socket: Option<StatusServer>,
    /// The live admin commands, for [`Self::admin_lines`].
    #[cfg(feature = "test-hooks")]
    live: Arc<live::LiveAdmin>,
}

impl std::fmt::Debug for Ops {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ops")
            .field("connections", &self.connections.len())
            .field("shutting_down", &self.shutting_down.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

/// The status socket bound before the network starts, so a bad path fails start-up early.
pub(crate) struct BoundOps {
    #[cfg(any(unix, windows))]
    socket: Option<BoundStatus>,
}

/// Binds the configured status socket (SRV-031): a Unix domain socket on Unix, a local named
/// pipe named after the socket path on Windows. On other platforms it is not opened and a
/// warning says so.
pub(crate) fn bind(config: &ServerConfig) -> Result<BoundOps, OpsError> {
    let Some(path) = config.server.status_socket.as_deref() else {
        info!("status socket disabled ([server] status_socket is empty)");
        return Ok(BoundOps {
            #[cfg(any(unix, windows))]
            socket: None,
        });
    };
    #[cfg(unix)]
    {
        let socket = socket::bind(path)?;
        info!(path = %path.display(), "status socket listening (SRV-031)");
        Ok(BoundOps { socket: Some(socket) })
    }
    #[cfg(windows)]
    {
        let pipe = pipe::bind(path)?;
        info!(path = %path.display(), pipe = %pipe.name(), "status pipe listening (SRV-031)");
        Ok(BoundOps { socket: Some(pipe) })
    }
    #[cfg(not(any(unix, windows)))]
    {
        warn!(
            path = %path.display(),
            "the status socket is implemented for Unix and Windows only; cs-server status and live admin commands are not available on this platform"
        );
        Ok(BoundOps {})
    }
}

/// Services the live admin commands use from the running server (SRV-031, ACC-006).
pub(crate) struct LoginHooks {
    pub(crate) sessions: Arc<SessionRegistry>,
    pub(crate) bans: broadcast::Sender<BanEvent>,
    pub(crate) lockouts: AccountLockouts,
    pub(crate) simulation: Arc<crate::zone::Simulation>,
    pub(crate) maps: Arc<crate::zone::ZoneMaps>,
    pub(crate) reload: Arc<crate::server::ProfileReload>,
    /// `cs-server shutdown` (SRV-002, SRV-003).
    pub(crate) shutdown: crate::net::ShutdownControl,
}

/// A running server's status socket request lines, run without the socket (test hooks). It
/// shares the server's storage queue: drop it before a shutdown drains storage to its end.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
#[derive(Clone)]
pub struct AdminLines {
    status: Arc<status::StatusSource>,
    live: Arc<live::LiveAdmin>,
}

#[cfg(feature = "test-hooks")]
impl std::fmt::Debug for AdminLines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminLines").finish_non_exhaustive()
    }
}

#[cfg(feature = "test-hooks")]
impl AdminLines {
    /// Runs one status socket request line as the socket's handler does once it has read the
    /// line from an admitted caller (SRV-002, SRV-031): the same parser and the same live admin
    /// commands, without the socket, the caller check or the time-out. The command's output,
    /// or its error.
    pub async fn run(&self, line: &str) -> Result<String, String> {
        let request = protocol::Request::parse(line.as_bytes()).map_err(|error| error.to_string())?;
        if matches!(request, protocol::Request::Status {}) {
            return Ok(self.status.report().to_string());
        }
        let permit = Arc::new(tokio::sync::Semaphore::new(1))
            .acquire_owned()
            .await
            .map_err(|error| error.to_string())?;
        // An admitted caller whose transport reported no ids, as on a named pipe.
        let caller = live::Caller { uid: None, pid: None };
        let response = self.live.run(request, caller, permit).await;
        if response.ok {
            Ok(response.output)
        } else {
            Err(response.error.unwrap_or_default())
        }
    }
}

impl Ops {
    /// Starts the status line and serves the bound socket.
    pub(crate) fn start(
        bound: BoundOps,
        config: &ServerConfig,
        connections: Arc<Connections>,
        worlds: Vec<Arc<HostedWorld>>,
        storage: StorageHandle,
        login: LoginHooks,
    ) -> Self {
        let shutting_down = Arc::new(AtomicBool::new(false));
        let status = Arc::new(status::StatusSource {
            started: Instant::now(),
            connections: connections.clone(),
            worlds: worlds.clone(),
            storage: storage.clone(),
            shutting_down: shutting_down.clone(),
        });
        let (stop, stopped) = watch::channel(false);
        let status_line = tokio::spawn(
            status::log_every(status.clone(), config.server.status_interval, stopped.clone())
                .with_current_subscriber(),
        );
        let live = Arc::new(live::LiveAdmin::new(
            Arc::new(config.clone()),
            storage,
            login,
            worlds,
        ));
        #[cfg(feature = "test-hooks")]
        let kept = live.clone();
        #[cfg(any(unix, windows))]
        let socket = bound.socket.map(|bound| {
            let handler = Arc::new(serve::Handler {
                status: status.clone(),
                live,
                command_timeout: config.server.status_command_timeout,
                io_timeout: config.server.status_socket_timeout,
            });
            StatusServer::spawn(bound, handler, stopped)
        });
        #[cfg(not(any(unix, windows)))]
        let _ = (bound, live, stopped);
        Self {
            connections,
            status,
            shutting_down,
            stop,
            status_line: Some(status_line),
            #[cfg(any(unix, windows))]
            socket,
            #[cfg(feature = "test-hooks")]
            live: kept,
        }
    }

    /// The status socket's request lines without the socket ([`AdminLines`]).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn admin_lines(&self) -> AdminLines {
        AdminLines {
            status: self.status.clone(),
            live: self.live.clone(),
        }
    }

    pub(crate) fn connections(&self) -> &Arc<Connections> {
        &self.connections
    }

    /// Marks the server as shutting down in the status report (SRV-003, SRV-030).
    pub(crate) fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::Relaxed);
    }

    /// The current status numbers (SRV-030).
    pub(crate) fn report(&self) -> StatusReport {
        self.status.report()
    }

    /// Stops the status line and the socket and removes the socket file. Live commands still
    /// running finish against storage before it drains.
    pub(crate) async fn stop(mut self) {
        self.stop.send_replace(true);
        if let Some(task) = self.status_line.take()
            && let Err(error) = task.await
            && !error.is_cancelled()
        {
            warn!(%error, "status line task failed");
        }
        #[cfg(any(unix, windows))]
        if let Some(socket) = self.socket.take() {
            socket.stop().await;
        }
    }
}

/// Wait at most this long for a pending login of the same account before refusing a live
/// rename or move as online.
const CLAIM_WAIT: Duration = Duration::from_secs(2);
