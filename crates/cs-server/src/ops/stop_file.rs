//! `cs-server run --stop-file <path>`: a shutdown request that any program on any platform can
//! make by creating a file (TST-046's `--stop`, which has no portable way to signal a process
//! on Windows).
//!
//! - At start-up a file already at the path, left by an earlier run, is removed; if it cannot
//!   be removed the server refuses to start ([`StopFileError`]).
//! - While the server runs, the path is checked every [`POLL`]. When something appears there
//!   it is removed and counts as one shutdown signal, exactly as `SIGTERM` or Ctrl-C does
//!   (SRV-003): the first starts the graceful shutdown, a second skips the countdown, a third
//!   exits at once. The file's contents are ignored.
//! - If a file that appeared cannot be removed, it still counts once; later requests then
//!   need a signal, and a warning says so.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use thiserror::Error;
use tokio::time::sleep;
use tracing::{info, warn};

/// How often a running server looks for its stop file.
pub const POLL: Duration = Duration::from_millis(250);

/// A stop file that was there at start-up and could not be removed.
#[derive(Debug, Error)]
#[error(
    "cannot remove the stop file {} left by an earlier run: {source}; remove it or pass another --stop-file",
    path.display()
)]
pub struct StopFileError {
    pub path: PathBuf,
    #[source]
    pub source: io::Error,
}

/// The stop file of a running server.
#[derive(Debug)]
pub struct StopFile {
    path: PathBuf,
    period: Duration,
    armed: bool,
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

impl StopFile {
    /// Removes a stop file left at `path` and watches the path every [`POLL`].
    ///
    /// # Errors
    ///
    /// When something is at `path` and cannot be removed.
    pub fn prepare(path: &Path) -> Result<Self, StopFileError> {
        Self::with_period(path, POLL)
    }

    /// [`Self::prepare`] with another polling period.
    ///
    /// # Errors
    ///
    /// When something is at `path` and cannot be removed.
    pub fn with_period(path: &Path, period: Duration) -> Result<Self, StopFileError> {
        if exists(path) {
            std::fs::remove_file(path).map_err(|source| StopFileError {
                path: path.to_owned(),
                source,
            })?;
            info!(path = %path.display(), "removed a stop file left by an earlier run");
        }
        Ok(Self {
            path: path.to_owned(),
            period,
            armed: true,
        })
    }

    /// The watched path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Waits until the stop file appears, then removes it, so that creating it again counts as
    /// another request. Never returns once a stop file could not be removed.
    pub async fn next(&mut self) {
        if !self.armed {
            return std::future::pending().await;
        }
        while !exists(&self.path) {
            sleep(self.period).await;
        }
        info!(path = %self.path.display(), "stop file found");
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            warn!(%error, path = %self.path.display(),
                "could not remove the stop file; further shutdown requests need a signal");
            self.armed = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn tst_046_a_stop_file_left_at_start_up_is_removed() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("cs-server.stop");
        fs::write(&path, "stop").unwrap();
        let stop = StopFile::prepare(&path).unwrap();
        assert!(!path.exists(), "the stale stop file is gone");
        assert_eq!(stop.path(), path);

        // Nothing there is fine too.
        StopFile::prepare(&path).unwrap();
    }

    #[test]
    fn tst_046_a_stop_file_that_cannot_be_removed_refuses_start_up() {
        let work = tempfile::tempdir().unwrap();
        // A directory is not removed by `remove_file` on any platform.
        let path = work.path().join("cs-server.stop");
        fs::create_dir(&path).unwrap();
        let error = StopFile::prepare(&path).unwrap_err().to_string();
        assert!(error.contains("cannot remove the stop file"), "{error}");
        assert!(error.contains("--stop-file"), "{error}");
        assert!(path.exists());
    }

    #[tokio::test(start_paused = true)]
    async fn tst_046_each_new_stop_file_is_one_request() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("cs-server.stop");
        let mut stop = StopFile::prepare(&path).unwrap();

        // Nothing there: still waiting after many polls (paused time, no wall-clock wait).
        let waited = tokio::time::timeout(POLL * 40, stop.next()).await;
        assert!(waited.is_err(), "no request without a file");

        // Any content counts; the file is removed when seen.
        fs::write(&path, "").unwrap();
        tokio::time::timeout(POLL * 2, stop.next()).await.unwrap();
        assert!(!path.exists(), "the request is consumed");

        // Creating it again is a second request.
        fs::write(&path, "again").unwrap();
        tokio::time::timeout(POLL * 2, stop.next()).await.unwrap();
        assert!(!path.exists());
    }

    #[tokio::test(start_paused = true)]
    async fn tst_046_a_stop_file_that_cannot_be_removed_counts_once() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("cs-server.stop");
        let mut stop = StopFile::prepare(&path).unwrap();
        fs::create_dir(&path).unwrap();
        tokio::time::timeout(POLL * 2, stop.next()).await.unwrap();
        // It could not be removed: no endless stream of requests from the same entry.
        assert!(tokio::time::timeout(POLL * 40, stop.next()).await.is_err());
    }
}
