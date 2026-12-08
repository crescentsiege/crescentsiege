//! The `cs-server` side of the status socket (SRV-031): send one request, read one response.
//!
//! Before it sends anything (a request may carry a password), the client checks that it talks
//! to a server of its own user: the socket's directory and the socket itself must belong to
//! the client's effective uid or to root, the directory must not be writable by group or
//! others, and the path must name a socket, not a symlink. After connecting, where the OS
//! reports the peer's credentials (Linux, `SO_PEERCRED`), the server process must run as the
//! client's uid or as root. Anything else is refused with an error that says why.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use thiserror::Error;

use super::protocol::{Request, Response};

/// Errors talking to a running server's status socket.
#[derive(Debug, Error)]
pub enum ClientError {
    #[error("no server answers on the status socket {}: {source}", path.display())]
    Connect {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("status socket {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("status socket {}: the server's response is malformed or too large", .0.display())]
    Malformed(PathBuf),
    #[error("status socket {}: the request could not be encoded (too large?)", .0.display())]
    Encode(PathBuf),
    #[error("refusing to use the status socket {}: {reason}", path.display())]
    Untrusted { path: PathBuf, reason: String },
    #[error("the status socket is implemented for Unix domain sockets only; this platform has none")]
    Unsupported,
}

/// Sends `request` to the server listening on `path` and returns its response. Each read and
/// write waits at most `timeout`; a live admin command may take longer to answer, so the read
/// waits `timeout + command_timeout`.
pub fn send(
    path: &Path,
    request: &Request,
    timeout: Duration,
    command_timeout: Duration,
) -> Result<Response, ClientError> {
    #[cfg(unix)]
    {
        unix::send(path, request, timeout, command_timeout)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, request, timeout, command_timeout);
        Err(ClientError::Unsupported)
    }
}

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::os::unix::net::UnixStream;

    use super::*;
    use crate::ops::protocol::MAX_RESPONSE_BYTES;
    use crate::ops::socket::directory_of;

    /// A uid the client trusts: its own or root's.
    fn trusted(uid: u32, own: u32) -> bool {
        uid == own || uid == 0
    }

    /// Checks the socket's directory and the socket before anything is sent.
    pub(super) fn check_path(path: &Path, own: u32) -> Result<(), ClientError> {
        let untrusted = |reason: String| ClientError::Untrusted {
            path: path.to_owned(),
            reason,
        };
        let connect_error = |source| ClientError::Connect {
            path: path.to_owned(),
            source,
        };
        let dir = directory_of(path);
        let dir_meta = fs::metadata(dir).map_err(connect_error)?;
        if !trusted(dir_meta.uid(), own) {
            return Err(untrusted(format!(
                "its directory {} belongs to uid {}, not to this user ({own}) or root",
                dir.display(),
                dir_meta.uid()
            )));
        }
        if dir_meta.mode() & 0o022 != 0 {
            return Err(untrusted(format!(
                "its directory {} is writable by group or others",
                dir.display()
            )));
        }
        let meta = fs::symlink_metadata(path).map_err(connect_error)?;
        if !meta.file_type().is_socket() {
            return Err(untrusted("the path is not a socket".to_owned()));
        }
        if !trusted(meta.uid(), own) {
            return Err(untrusted(format!(
                "the socket belongs to uid {}, not to this user ({own}) or root",
                meta.uid()
            )));
        }
        Ok(())
    }

    /// Checks the server process's uid where the OS reports it.
    fn check_peer(path: &Path, stream: &UnixStream, own: u32) -> Result<(), ClientError> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let credentials =
                rustix::net::sockopt::socket_peercred(stream).map_err(|error| ClientError::Untrusted {
                    path: path.to_owned(),
                    reason: format!("the server's credentials could not be read: {error}"),
                })?;
            let uid = credentials.uid.as_raw();
            if !trusted(uid, own) {
                return Err(ClientError::Untrusted {
                    path: path.to_owned(),
                    reason: format!("the server runs as uid {uid}, not as this user ({own}) or root"),
                });
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let _ = (path, stream, own);
        Ok(())
    }

    pub(super) fn send(
        path: &Path,
        request: &Request,
        timeout: Duration,
        command_timeout: Duration,
    ) -> Result<Response, ClientError> {
        let io = |source| ClientError::Io {
            path: path.to_owned(),
            source,
        };
        let own = rustix::process::geteuid().as_raw();
        check_path(path, own)?;
        let mut stream = UnixStream::connect(path).map_err(|source| ClientError::Connect {
            path: path.to_owned(),
            source,
        })?;
        check_peer(path, &stream, own)?;
        stream.set_write_timeout(Some(timeout)).map_err(io)?;
        stream
            .set_read_timeout(Some(timeout.saturating_add(command_timeout)))
            .map_err(io)?;
        let line = request
            .encode()
            .map_err(|_| ClientError::Encode(path.to_owned()))?;
        stream.write_all(&line).map_err(io)?;
        stream.flush().map_err(io)?;

        let mut reply = Vec::new();
        BufReader::new(stream)
            .take(MAX_RESPONSE_BYTES as u64 + 1)
            .read_until(b'\n', &mut reply)
            .map_err(io)?;
        if reply.len() > MAX_RESPONSE_BYTES || reply.last() != Some(&b'\n') {
            return Err(ClientError::Malformed(path.to_owned()));
        }
        serde_json::from_slice(&reply).map_err(|_| ClientError::Malformed(path.to_owned()))
    }

    #[cfg(test)]
    mod tests {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;

        use super::*;

        fn refused(path: &Path, own: u32) -> String {
            match check_path(path, own) {
                Err(error @ ClientError::Untrusted { .. }) => error.to_string(),
                other => panic!("expected a refusal, got {other:?}"),
            }
        }

        #[test]
        #[allow(clippy::panic)]
        fn the_client_refuses_sockets_it_cannot_trust() {
            let own = rustix::process::geteuid().as_raw();
            let work = tempfile::tempdir().unwrap();
            let dir = work.path().join("run");
            fs::create_dir(&dir).unwrap();
            fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
            let socket = dir.join("s.sock");
            let _listener = UnixListener::bind(&socket).unwrap();
            check_path(&socket, own).unwrap();

            // Owned by someone else (as seen by a client of another uid; root is always trusted).
            if own != 0 {
                let other = own + 1;
                assert!(refused(&socket, other).contains("belongs to uid"));
            }

            // A directory others may write to.
            fs::set_permissions(&dir, Permissions::from_mode(0o777)).unwrap();
            assert!(refused(&socket, own).contains("writable by group or others"));
            fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();

            // Not a socket: a plain file, or a symlink to the socket.
            let file = dir.join("file");
            fs::write(&file, "").unwrap();
            assert!(refused(&file, own).contains("not a socket"));
            let link = dir.join("link");
            std::os::unix::fs::symlink(&socket, &link).unwrap();
            assert!(refused(&link, own).contains("not a socket"));
        }
    }
}
