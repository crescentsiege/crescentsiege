//! Answering one status socket connection (SRV-031), whatever carries it: a Unix domain socket
//! ([`super::socket`]) or a Windows named pipe ([`super::pipe`]).
//!
//! Each connection sends one request line of at most [`MAX_REQUEST_BYTES`] within the I/O
//! time-out and reads one response line. The request is read into one buffer that is zeroed
//! when dropped, so a password never lingers. Every command is logged with its caller (uid and
//! pid where the transport reports them), never with a password.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::OwnedSemaphorePermit;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::{debug, info, warn};
use zeroize::Zeroizing;

pub(crate) use super::live::Caller;
use super::live::{LiveAdmin, WorldStatusChange};
use super::protocol::{MAX_REQUEST_BYTES, Request, Response};
use super::status::StatusSource;
use crate::config::WorldStatus;

/// Commands served at once. A client's slot is held until its command has finished, including
/// blocking admin work that outlives a timed-out client; further connections are closed.
pub(crate) const MAX_CLIENTS: usize = 8;

/// Answers requests: status reports and live admin commands.
pub(crate) struct Handler {
    pub(crate) status: Arc<StatusSource>,
    pub(crate) live: Arc<LiveAdmin>,
    pub(crate) command_timeout: Duration,
    pub(crate) io_timeout: Duration,
}

/// How reading one request line ended.
pub(crate) enum ReadLine {
    /// A full line (without its newline), or the bytes before end of input.
    Line,
    /// The client closed without sending anything.
    Empty,
    /// More than [`MAX_REQUEST_BYTES`] arrived without a newline.
    TooLong,
}

/// Reads one request line into `buf`, which was allocated with room for the whole bound, so it
/// never reallocates and leaves no unzeroized copy of a password behind.
pub(crate) async fn read_line<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Zeroizing<Vec<u8>>,
) -> io::Result<ReadLine> {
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
    async fn answer(&self, line: &[u8], caller: Caller, permit: OwnedSemaphorePermit) -> Response {
        let Caller { uid, pid } = caller;
        let request = match Request::parse(line) {
            Ok(request) => request,
            Err(error) => {
                warn!(event = "ops_command", uid, ?pid, command = error.command(), ok = false,
                    reason = %error, "refused a status socket request");
                return Response::error(error);
            }
        };
        let command = request.describe();
        if let Request::WorldStatus { world, status } = request {
            drop(permit);
            let result = self.live.world_status(world, status);
            return world_status_answer(caller, &command, world, status, result);
        }
        // Their first output line goes in the audit line too.
        let war_command = matches!(
            request,
            Request::WarOpen { .. }
                | Request::WarClose { .. }
                | Request::WarList { .. }
                | Request::Shutdown { .. }
        );
        let response = match request {
            Request::Status {} => Response::status(self.status.report()),
            // The permit moves into the blocking work, so a command that outlives its time-out
            // still counts against MAX_CLIENTS until it has finished.
            admin => match timeout(self.command_timeout, self.live.run(admin, caller, permit)).await {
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

    /// Reads one request from an admitted caller, answers it and writes the response.
    pub(crate) async fn respond<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut stream: S,
        caller: Caller,
        permit: OwnedSemaphorePermit,
    ) {
        let Caller { uid, pid } = caller;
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
            Ok(Ok(ReadLine::Line)) => self.answer(&line, caller, permit).await,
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

/// The answer to `world status` and its audit line (ARCH-123, SRV-031, Q-1695): who sent it
/// (uid and pid where the transport reports them), the command, the world, and the status
/// before and after as fields of their own.
fn world_status_answer(
    caller: Caller,
    command: &str,
    world: u16,
    status: WorldStatus,
    result: Result<WorldStatusChange, String>,
) -> Response {
    let Caller { uid, pid } = caller;
    match result {
        Ok(change) => {
            info!(event = "ops_command", uid, ?pid, %command, ok = true, world,
                old_status = change.old.as_str(), new_status = change.new.as_str(),
                "status socket command");
            Response::output(format!("{change}\n"))
        }
        Err(error) => {
            warn!(event = "ops_command", uid, ?pid, %command, ok = false, world,
                new_status = status.as_str(), error = error.as_str(), "status socket command failed");
            Response::error(error)
        }
    }
}

/// After the listener has closed, gives requests in flight a short while to answer. A live
/// command whose client is dropped here still completes its storage work before storage drains.
pub(crate) async fn drain(mut clients: JoinSet<()>, io_timeout: Duration) {
    let drained = timeout(io_timeout, async { while clients.join_next().await.is_some() {} }).await;
    if drained.is_err() {
        clients.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, PoisonError};

    use tokio::io::duplex;

    use super::*;

    /// What a test subscriber wrote.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Captured {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// ARCH-123, SRV-031 (Q-1695): `world status` answers with the change, and its audit line
    /// names the caller, the command, the world and the old and new status; a refusal is logged
    /// with its error and changes nothing.
    #[test]
    fn srv_031_world_status_is_audited_with_the_caller_world_and_both_statuses() {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .with_writer(move || writer.clone())
            .finish();
        let caller = Caller {
            uid: Some(1000),
            pid: Some(4242),
        };
        let (ok, refused) = tracing::subscriber::with_default(subscriber, || {
            let change = WorldStatusChange {
                world: 1,
                old: WorldStatus::Open,
                new: WorldStatus::Maintenance,
            };
            (
                world_status_answer(
                    caller,
                    "world status 1 maintenance",
                    1,
                    WorldStatus::Maintenance,
                    Ok(change),
                ),
                world_status_answer(
                    Caller { uid: None, pid: None },
                    "world status 9 locked",
                    9,
                    WorldStatus::Locked,
                    Err("unknown world 9; this server hosts world 1".to_owned()),
                ),
            )
        });
        assert_eq!(
            (ok.ok, ok.output.as_str()),
            (true, "world 1 status maintenance (was open)\n")
        );
        assert_eq!(
            (refused.ok, refused.error.as_deref()),
            (false, Some("unknown world 9; this server hosts world 1"))
        );
        let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                " INFO status socket command event=\"ops_command\" uid=1000 pid=Some(4242) \
                 command=world status 1 maintenance ok=true world=1 old_status=\"open\" \
                 new_status=\"maintenance\"",
                " WARN status socket command failed event=\"ops_command\" pid=None \
                 command=world status 9 locked ok=false world=9 new_status=\"locked\" \
                 error=\"unknown world 9; this server hosts world 1\"",
            ]
        );
    }

    #[tokio::test]
    async fn requests_are_read_into_one_buffer_up_to_the_bound() {
        let (mut client, mut server) = duplex(64);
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

        let (mut client, mut server) = duplex(4096);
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

        let (client, mut server) = duplex(64);
        drop(client);
        let mut buf = Zeroizing::new(Vec::with_capacity(MAX_REQUEST_BYTES + 1));
        assert!(matches!(
            read_line(&mut server, &mut buf).await.unwrap(),
            ReadLine::Empty
        ));
    }
}
