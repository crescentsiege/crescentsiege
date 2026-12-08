//! The status socket's server side (SRV-031; specs/45 section 4): a Unix domain socket in an
//! owner-only directory, one bounded request per connection, every command logged with the
//! caller's uid and pid.
//!
//! Binding never touches a path in a directory it has not checked: the directory (created
//! `0700` if missing) must not be a symlink, must belong to the server's effective uid and must
//! be closed to group and others. The socket is bound under a temporary name in that directory,
//! set to `0600`, and only then renamed into place, so it is never reachable with looser
//! permissions. The file is removed when the server stops, when start-up fails after the bind,
//! and when the bound socket is dropped for any other reason, as long as the path still names
//! the socket this server created.
//!
//! Peers: the server's own uid and root (uid 0) are served. Root is allowed because it can
//! read and change the owner-only directory anyway, and operators commonly run admin commands
//! with `sudo`. A peer whose credentials cannot be read is refused (fail closed).

use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::sleep;
use tracing::instrument::WithSubscriber as _;
use tracing::{info, warn};

use super::OpsError;
use super::serve::{Caller, Handler, MAX_CLIENTS, drain};

/// The longest Unix socket path, in bytes, that `bind` accepts: `sun_path` holds 108 bytes on
/// Linux and 104 on the BSDs and macOS, including the terminating NUL.
pub(crate) const MAX_SOCKET_PATH: usize = if cfg!(any(target_os = "linux", target_os = "android")) {
    107
} else {
    103
};

/// The socket file this server created. Dropping it removes the file if the path still names
/// that socket (same device and inode), so a newer server's socket is never removed.
struct SocketFile {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

impl SocketFile {
    fn is_ours(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok_and(|meta| meta.dev() == self.dev && meta.ino() == self.ino)
    }
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        if !self.is_ours() {
            return;
        }
        if let Err(error) = fs::remove_file(&self.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            warn!(%error, path = %self.path.display(), "could not remove the status socket");
        }
    }
}

/// A bound listener, with the uid that owns it. Dropping it removes the socket file.
pub(crate) struct BoundSocket {
    listener: UnixListener,
    file: SocketFile,
    owner: u32,
}

fn io_error(path: &Path) -> impl Fn(io::Error) -> OpsError + '_ {
    move |source| OpsError::Io {
        path: path.to_owned(),
        source,
    }
}

fn check_length(path: &Path) -> Result<(), OpsError> {
    let len = path.as_os_str().as_bytes().len();
    if len > MAX_SOCKET_PATH {
        return Err(OpsError::PathTooLong {
            path: path.to_owned(),
            len,
            limit: MAX_SOCKET_PATH,
        });
    }
    Ok(())
}

/// The directory must be a real directory (not a symlink), owned by `owner`, and closed to group
/// and others.
pub(crate) fn check_directory(dir: &Path, owner: u32) -> Result<(), OpsError> {
    let meta = fs::symlink_metadata(dir).map_err(io_error(dir))?;
    let unsafe_dir = |reason| OpsError::UnsafeDirectory {
        path: dir.to_owned(),
        reason,
    };
    if meta.file_type().is_symlink() {
        return Err(unsafe_dir("it is a symbolic link"));
    }
    if !meta.is_dir() {
        return Err(unsafe_dir("it is not a directory"));
    }
    if meta.uid() != owner {
        return Err(unsafe_dir("it belongs to another user"));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(unsafe_dir("it is open to group or others"));
    }
    Ok(())
}

/// The directory a socket path lives in (`.` for a bare file name).
pub(crate) fn directory_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Checks the directory (creating it `0700` if missing), removes a stale socket left by a
/// crash, binds under a temporary name, sets `0600`, and renames the socket into place.
pub(crate) fn bind(path: &Path) -> Result<BoundSocket, OpsError> {
    let owner = rustix::process::geteuid().as_raw();
    let dir = directory_of(path);
    let temp = dir.join(format!(".cs-server-{}.sock", std::process::id()));
    check_length(path)?;
    check_length(&temp)?;
    if !fs::exists(dir).map_err(io_error(dir))? {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(io_error(dir))?;
    }
    check_directory(dir, owner)?;
    remove_stale(path)?;
    // A leftover of an earlier process with the same pid; nobody else can write here.
    if let Err(error) = fs::remove_file(&temp)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(io_error(&temp)(error));
    }

    let listener = UnixListener::bind(&temp).map_err(io_error(&temp))?;
    let meta = fs::symlink_metadata(&temp).map_err(io_error(&temp))?;
    // From here on the guard removes the file on any failure, under whichever name it has.
    let mut file = SocketFile {
        path: temp.clone(),
        dev: meta.dev(),
        ino: meta.ino(),
    };
    fs::set_permissions(&temp, Permissions::from_mode(0o600)).map_err(io_error(&temp))?;
    fs::rename(&temp, path).map_err(io_error(path))?;
    file.path = path.to_owned();
    Ok(BoundSocket {
        listener,
        file,
        owner,
    })
}

fn remove_stale(path: &Path) -> Result<(), OpsError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(path)(error)),
    };
    if !meta.file_type().is_socket() {
        return Err(OpsError::NotASocket(path.to_owned()));
    }
    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => Err(OpsError::InUse(path.to_owned())),
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            info!(path = %path.display(), "removing a stale status socket");
            fs::remove_file(path).map_err(io_error(path))
        }
        Err(error) => Err(io_error(path)(error)),
    }
}

/// Admits a peer of the server's own uid or root, then answers its request.
async fn serve(handler: &Handler, stream: UnixStream, owner: u32, permit: OwnedSemaphorePermit) {
    // Fail closed: a peer whose credentials cannot be read is not served.
    let credentials = match stream.peer_cred() {
        Ok(credentials) => credentials,
        Err(error) => {
            warn!(event = "ops_command", ok = false, %error,
                "refused a status socket peer whose credentials could not be read");
            return;
        }
    };
    let uid = credentials.uid();
    let pid = credentials.pid();
    // The socket is 0600 in a 0700 directory; this also keeps out a peer that kept a
    // descriptor across a permission change. Root is allowed (see the module docs).
    if uid != owner && uid != 0 {
        warn!(
            event = "ops_command",
            uid,
            ?pid,
            ok = false,
            "refused a status socket peer of another user"
        );
        return;
    }
    handler
        .respond(stream, Caller { uid: Some(uid), pid }, permit)
        .await;
}

/// The running socket server. The accept task owns the socket file's guard, so the file is
/// removed when the task ends, whether it stopped or was aborted.
pub(crate) struct SocketServer {
    task: Option<JoinHandle<()>>,
}

impl SocketServer {
    pub(crate) fn spawn(bound: BoundSocket, handler: Arc<Handler>, stop: watch::Receiver<bool>) -> Self {
        let task = tokio::spawn(accept(bound, handler, stop).with_current_subscriber());
        Self { task: Some(task) }
    }

    /// Waits for the accept loop to end (after the stop signal); the socket file goes with it.
    pub(crate) async fn stop(mut self) {
        if let Some(task) = self.task.take()
            && let Err(error) = task.await
            && !error.is_cancelled()
        {
            warn!(%error, "status socket task failed");
        }
    }
}

impl Drop for SocketServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn accept(bound: BoundSocket, handler: Arc<Handler>, mut stop: watch::Receiver<bool>) {
    let BoundSocket {
        listener,
        file,
        owner,
    } = bound;
    let permits = Arc::new(Semaphore::new(MAX_CLIENTS));
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            () = async { let _ = stop.wait_for(|stopping| *stopping).await; } => break,
            Some(_) = clients.join_next() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let Ok(permit) = permits.clone().try_acquire_owned() else {
                        warn!("status socket busy; closing a connection");
                        continue;
                    };
                    let handler = handler.clone();
                    // A client's panic ends that client only (ARCH-121), handled (ENG-049).
                    clients.spawn(crate::panics::handled(async move {
                        serve(&handler, stream, owner, permit).await;
                    }.with_current_subscriber()));
                }
                Err(error) => {
                    warn!(%error, "status socket accept failed");
                    sleep(Duration::from_millis(100)).await;
                }
            },
        }
    }
    drop(listener);
    drop(file);
    drain(clients, handler.io_timeout).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    #[tokio::test]
    async fn bind_creates_an_owner_only_socket_and_removes_it_on_drop() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("run").join("cs.sock");
        let bound = bind(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, ["cs.sock"], "no temporary name is left behind");
        // A second server is refused while the first answers.
        assert!(matches!(bind(&path), Err(OpsError::InUse(_))));
        drop(bound);
        assert!(!path.exists(), "dropping the bound socket removes the file");

        // A file that replaced ours is not removed by our guard.
        let bound = bind(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, "someone else's").unwrap();
        drop(bound);
        assert!(path.exists());
    }

    #[tokio::test]
    async fn bind_refuses_unsafe_directories_without_touching_them() {
        let work = tempfile::tempdir().unwrap();
        let open = work.path().join("open");
        fs::create_dir(&open).unwrap();
        fs::set_permissions(&open, Permissions::from_mode(0o755)).unwrap();
        let error = bind(&open.join("cs.sock")).err().unwrap();
        assert!(
            matches!(error, OpsError::UnsafeDirectory { reason, .. } if reason.contains("group or others"))
        );
        assert_eq!(fs::read_dir(&open).unwrap().count(), 0, "nothing was created");

        let real = work.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::set_permissions(&real, Permissions::from_mode(0o700)).unwrap();
        let link = work.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let error = bind(&link.join("cs.sock")).err().unwrap();
        assert!(error.to_string().contains("symbolic link"), "{error}");
        assert!(error.to_string().contains("[server] status_socket"), "{error}");
        assert_eq!(fs::read_dir(&real).unwrap().count(), 0, "nothing was created");

        let file = work.path().join("file");
        fs::write(&file, "").unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            bind(&file.join("cs.sock")),
            Err(OpsError::UnsafeDirectory { .. } | OpsError::Io { .. })
        ));

        // A directory of another user cannot be made here without root; the check is direct.
        let own = rustix::process::geteuid().as_raw();
        let error = check_directory(&real, own.wrapping_add(1)).err().unwrap();
        assert!(error.to_string().contains("belongs to another user"), "{error}");
    }

    #[tokio::test]
    async fn bind_names_the_limit_and_the_key_for_a_long_path() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("d".repeat(60)).join("s".repeat(60));
        let error = bind(&path).err().unwrap().to_string();
        assert!(
            error.contains(&format!("limit of {MAX_SOCKET_PATH} bytes")),
            "{error}"
        );
        assert!(error.contains("[server] status_socket"), "{error}");
        assert!(
            !path.parent().unwrap().exists(),
            "checked before anything is created"
        );
    }
}
