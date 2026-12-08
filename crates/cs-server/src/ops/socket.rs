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

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, timeout};
use tracing::instrument::WithSubscriber as _;
use tracing::{debug, info, warn};
use zeroize::Zeroizing;

use super::OpsError;
use super::live::LiveAdmin;
use super::protocol::{MAX_REQUEST_BYTES, Request, Response};
use super::status::StatusSource;

/// Commands served at once. A client's slot is held until its command has finished, including
/// blocking admin work that outlives a timed-out client; further connections are closed.
const MAX_CLIENTS: usize = 8;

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

/// Answers requests: status reports and live admin commands.
pub(crate) struct Handler {
    pub(crate) status: Arc<StatusSource>,
    pub(crate) live: Arc<LiveAdmin>,
    pub(crate) command_timeout: Duration,
    pub(crate) io_timeout: Duration,
}

/// How reading one request line ended.
enum ReadLine {
    /// A full line (without its newline), or the bytes before end of input.
    Line,
    /// The client closed without sending anything.
    Empty,
    /// More than [`MAX_REQUEST_BYTES`] arrived without a newline.
    TooLong,
}

/// Reads one request line into `buf`, which was allocated with room for the whole bound, so it
/// never reallocates and leaves no unzeroized copy of a password behind.
async fn read_line(stream: &mut UnixStream, buf: &mut Zeroizing<Vec<u8>>) -> io::Result<ReadLine> {
    let mut scanned = 0;
    loop {
        if let Some(end) = buf
            .get(scanned..)
            .and_then(|new| new.iter().position(|&byte| byte == b'\n'))
        {
            buf.truncate(scanned + end);
            return Ok(ReadLine::Line);
        }
        scanned = buf.len();
        if buf.len() > MAX_REQUEST_BYTES {
            return Ok(ReadLine::TooLong);
        }
        let room = MAX_REQUEST_BYTES + 1 - buf.len();
        let read = (&mut *stream).take(room as u64).read_buf(&mut **buf).await?;
        if read == 0 {
            return Ok(if buf.is_empty() {
                ReadLine::Empty
            } else {
                ReadLine::Line
            });
        }
    }
}

impl Handler {
    async fn answer(
        &self,
        line: &[u8],
        uid: u32,
        pid: Option<i32>,
        permit: OwnedSemaphorePermit,
    ) -> Response {
        let request = match Request::parse(line) {
            Ok(request) => request,
            Err(error) => {
                warn!(event = "ops_command", uid, ?pid, command = error.command(), ok = false,
                    reason = %error, "refused a status socket request");
                return Response::error(error);
            }
        };
        let command = request.describe();
        let war_command = matches!(
            request,
            Request::WarOpen { .. } | Request::WarClose { .. } | Request::WarList { .. }
        );
        let response = match request {
            Request::Status {} => Response::status(self.status.report()),
            // The permit moves into the blocking work, so a command that outlives its time-out
            // still counts against MAX_CLIENTS until it has finished.
            admin => match timeout(self.command_timeout, self.live.run(admin, permit)).await {
                Ok(response) => response,
                Err(_) => Response::error(format!(
                    "the command did not finish within {:?}; it may still complete",
                    self.command_timeout
                )),
            },
        };
        if response.ok {
            let result = war_command.then(|| {
                // A list can span many GM pages. Log its heading and row count.
                let mut lines = response.output.lines();
                let first = lines.next().unwrap_or_default();
                if command.starts_with("war list") {
                    format!("{first} ({} rows)", lines.count())
                } else {
                    first.to_owned()
                }
            });
            info!(event = "ops_command", uid, ?pid, %command, ok = true, result = result.as_deref(), "status socket command");
        } else {
            warn!(event = "ops_command", uid, ?pid, %command, ok = false,
                error = response.error.as_deref().unwrap_or(""), "status socket command failed");
        }
        response
    }

    async fn serve(&self, mut stream: UnixStream, owner: u32, permit: OwnedSemaphorePermit) {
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
        let mut line = Zeroizing::new(Vec::with_capacity(MAX_REQUEST_BYTES + 1));
        let response = match timeout(self.io_timeout, read_line(&mut stream, &mut line)).await {
            Err(_) => Response::error("timed out waiting for the request line"),
            Ok(Err(error)) => {
                debug!(%error, "status socket read failed");
                return;
            }
            Ok(Ok(ReadLine::TooLong)) => {
                warn!(
                    event = "ops_command",
                    uid,
                    ?pid,
                    ok = false,
                    "refused an oversized status socket request"
                );
                Response::error(format!("request exceeds {MAX_REQUEST_BYTES} bytes"))
            }
            Ok(Ok(ReadLine::Empty)) => return,
            Ok(Ok(ReadLine::Line)) => self.answer(&line, uid, pid, permit).await,
        };
        drop(line);
        let written = timeout(self.io_timeout, async {
            stream.write_all(&response.encode()).await?;
            stream.shutdown().await
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            debug!("status socket client left before its response was written");
        }
    }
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
                        handler.serve(stream, owner, permit).await;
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
    // Give requests in flight a short while to answer. A live command whose client is dropped
    // here still completes its storage work before storage drains.
    let drained = timeout(handler.io_timeout, async {
        while clients.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        clients.shutdown().await;
    }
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

    #[tokio::test]
    async fn requests_are_read_into_one_buffer_up_to_the_bound() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        client
            .write_all(b"{\"command\":\"status\"}\nignored")
            .await
            .unwrap();
        let mut buf = Zeroizing::new(Vec::with_capacity(MAX_REQUEST_BYTES + 1));
        assert!(matches!(
            read_line(&mut server, &mut buf).await.unwrap(),
            ReadLine::Line
        ));
        assert_eq!(buf.as_slice(), b"{\"command\":\"status\"}");

        let (mut client, mut server) = UnixStream::pair().unwrap();
        let writer = tokio::spawn(async move {
            let _ = client.write_all(&vec![b'x'; MAX_REQUEST_BYTES + 10]).await;
        });
        let mut buf = Zeroizing::new(Vec::with_capacity(MAX_REQUEST_BYTES + 1));
        assert!(matches!(
            read_line(&mut server, &mut buf).await.unwrap(),
            ReadLine::TooLong
        ));
        assert_eq!(buf.capacity(), MAX_REQUEST_BYTES + 1, "never reallocated");
        drop(server);
        writer.await.unwrap();

        let (client, mut server) = UnixStream::pair().unwrap();
        drop(client);
        let mut buf = Zeroizing::new(Vec::with_capacity(MAX_REQUEST_BYTES + 1));
        assert!(matches!(
            read_line(&mut server, &mut buf).await.unwrap(),
            ReadLine::Empty
        ));
    }
}
