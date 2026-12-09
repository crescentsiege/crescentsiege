//! Starting a program the launcher may have just written.

use std::io;
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

/// How long a busy executable is waited for, in total, before the error is returned.
const BUSY_WAIT: Duration = Duration::from_secs(2);

/// Spawns `command`, waiting out `ETXTBSY`.
///
/// The launcher writes the programs it starts (an updated launcher, a newly installed client).
/// A child that another thread forks while one of those files is still open for writing inherits
/// the descriptor until it execs, and while it holds it, Unix refuses to execute the file with
/// `ETXTBSY`. That only lasts until the other child execs, so the spawn is retried with a short
/// backoff for up to [`BUSY_WAIT`]. Every other error is returned at once.
pub(crate) fn spawn(command: &mut Command) -> io::Result<Child> {
    spawn_with(command, BUSY_WAIT, |command| command.spawn())
}

fn spawn_with(
    command: &mut Command,
    budget: Duration,
    mut start: impl FnMut(&mut Command) -> io::Result<Child>,
) -> io::Result<Child> {
    let mut waited = Duration::ZERO;
    let mut pause = Duration::from_millis(2);
    loop {
        match start(command) {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && waited < budget => {
                thread::sleep(pause);
                waited += pause;
                pause = (pause * 2).min(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::{BUSY_WAIT, spawn, spawn_with};

    /// A file still open for writing can't be executed; once it's closed, the retry starts it.
    #[test]
    fn lch_a_program_still_open_for_writing_starts_once_it_is_closed() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("program");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&program)
            .unwrap();
        file.write_all(b"#!/bin/sh\nexit 7\n").unwrap();
        file.sync_all().unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();

        let busy = Command::new(&program).stdin(Stdio::null()).spawn();
        match busy {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {}
            Ok(mut child) => {
                // This kernel lets a file open for writing run; nothing to wait out here.
                child.wait().unwrap();
                return;
            }
            Err(error) => panic!("unexpected spawn error: {error}"),
        }

        let (closed, close) = mpsc::channel::<()>();
        let holder = thread::spawn(move || {
            close.recv().unwrap();
            drop(file);
        });
        let mut attempts = 0;
        let child = spawn_with(&mut Command::new(&program), BUSY_WAIT, |command| {
            attempts += 1;
            if attempts == 3 {
                closed.send(()).unwrap();
                thread::sleep(Duration::from_millis(20));
            }
            command.stdin(Stdio::null()).spawn()
        });
        holder.join().unwrap();
        let status = child.unwrap().wait().unwrap();
        assert_eq!(status.code(), Some(7));
        assert!(attempts >= 3, "{attempts}");
    }

    #[test]
    fn lch_a_program_that_stays_busy_fails_after_the_wait_and_other_errors_fail_at_once() {
        let mut calls = 0;
        let error = spawn_with(&mut Command::new("unused"), Duration::from_millis(30), |_| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::ExecutableFileBusy))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ExecutableFileBusy);
        assert!(calls > 1, "{calls}");

        let folder = tempfile::tempdir().unwrap();
        let error = spawn(&mut Command::new(folder.path().join("missing"))).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
