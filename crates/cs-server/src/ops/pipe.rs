//! The status socket's server side on Windows (SRV-031; specs/45 section 4): a local named pipe
//! named after `[server] status_socket` ([`super::endpoint::pipe_name`]), one bounded request
//! per connection, as on Unix.
//!
//! - The first instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so the server refuses
//!   to start when another process (another server, or a program squatting on the name) already
//!   holds the pipe, instead of sharing it.
//! - Remote clients are rejected (`PIPE_REJECT_REMOTE_CLIENTS`): only processes on this machine
//!   connect.
//! - Access is the pipe's default security descriptor: full control for the server's own user,
//!   `SYSTEM` and Administrators, and read-only access for everyone else. A request has to be
//!   written, so another ordinary user can open the pipe but never send a command. Setting an
//!   owner-only descriptor, or reading the client's process ID for the log, needs `unsafe`
//!   Win32 calls that this crate does not make; the log carries no uid or pid on Windows.
//! - Nothing is created on disk, so there is nothing to remove when the server stops: the pipe
//!   goes with its last handle.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::sleep;
use tracing::instrument::WithSubscriber as _;
use tracing::warn;

use super::OpsError;
use super::endpoint::pipe_name;
use super::serve::{Caller, Handler, MAX_CLIENTS, drain};

/// `ERROR_ACCESS_DENIED`: what creating a first instance returns when the name is taken.
const ERROR_ACCESS_DENIED: i32 = 5;

/// The first pipe instance, created before the network starts so a taken name fails start-up.
pub(crate) struct BoundPipe {
    name: String,
    first: NamedPipeServer,
}

impl BoundPipe {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

fn instance(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    ServerOptions::new()
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .create(name)
}

/// Creates the first instance of the status pipe for the socket path `path`.
pub(crate) fn bind(path: &Path) -> Result<BoundPipe, OpsError> {
    let io_error = |source| OpsError::Io {
        path: path.to_owned(),
        source,
    };
    let name = pipe_name(path).map_err(io_error)?;
    match instance(&name, true) {
        Ok(first) => Ok(BoundPipe { name, first }),
        Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED) => Err(OpsError::PipeInUse {
            path: PathBuf::from(path),
            name,
        }),
        Err(error) => Err(io_error(error)),
    }
}

/// The running pipe server.
pub(crate) struct PipeServer {
    task: Option<JoinHandle<()>>,
}

impl PipeServer {
    pub(crate) fn spawn(bound: BoundPipe, handler: Arc<Handler>, stop: watch::Receiver<bool>) -> Self {
        let task = tokio::spawn(accept(bound, handler, stop).with_current_subscriber());
        Self { task: Some(task) }
    }

    /// Waits for the accept loop to end (after the stop signal); the pipe closes with it.
    pub(crate) async fn stop(mut self) {
        if let Some(task) = self.task.take()
            && let Err(error) = task.await
            && !error.is_cancelled()
        {
            warn!(%error, "status pipe task failed");
        }
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

enum Event {
    Stop,
    Joined,
    Connected(io::Result<()>),
}

async fn accept(bound: BoundPipe, handler: Arc<Handler>, mut stop: watch::Receiver<bool>) {
    let BoundPipe { name, first } = bound;
    let mut listening = first;
    let permits = Arc::new(Semaphore::new(MAX_CLIENTS));
    let mut clients = JoinSet::new();
    loop {
        let event = tokio::select! {
            biased;
            () = async { let _ = stop.wait_for(|stopping| *stopping).await; } => Event::Stop,
            Some(_) = clients.join_next() => Event::Joined,
            connected = listening.connect() => Event::Connected(connected),
        };
        match event {
            Event::Stop => break,
            Event::Joined => {}
            Event::Connected(Ok(())) => {
                // The next client needs a listening instance before this one is handed off.
                let next = match instance(&name, false) {
                    Ok(next) => next,
                    Err(error) => {
                        warn!(%error, pipe = %name, "could not open another status pipe instance; closing a connection");
                        let _ = listening.disconnect();
                        sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let stream = std::mem::replace(&mut listening, next);
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    warn!("status pipe busy; closing a connection");
                    let _ = stream.disconnect();
                    continue;
                };
                let handler = handler.clone();
                // A client's panic ends that client only (ARCH-121), handled (ENG-049).
                clients.spawn(crate::panics::handled(
                    async move {
                        let caller = Caller { uid: None, pid: None };
                        handler.respond(stream, caller, permit).await;
                    }
                    .with_current_subscriber(),
                ));
            }
            Event::Connected(Err(error)) => {
                warn!(%error, pipe = %name, "status pipe accept failed");
                let _ = listening.disconnect();
                sleep(Duration::from_millis(100)).await;
            }
        }
    }
    drop(listening);
    drain(clients, handler.io_timeout).await;
}
