//! LCH-032 and SET-076 report offering, local saving and explicit upload.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use cs_platform::crash::{is_crash_report_filename, mark_shown};
use cs_platform::fs::{atomic_write, validate_file_name};
use url::Url;

use crate::http::{CONNECT_TIMEOUT, IDLE_TIMEOUT};
use crate::read_bounded;

const MAX_REPORT_BYTES: usize = 1024 * 1024;
const SEND_TRIES: u32 = 3;
pub const CONTENT_TYPE: &str = "text/plain; charset=utf-8";

#[derive(Debug)]
pub(crate) struct CrashReports {
    logs: PathBuf,
    existing: Option<HashSet<OsString>>,
    shared: bool,
}

impl CrashReports {
    pub(crate) fn snapshot(logs: &Path) -> Self {
        let existing = match reports(logs) {
            Ok(paths) => Some(paths.into_iter().map(|(name, _)| name).collect()),
            Err(error) => {
                tracing::warn!(%error, "could not list crash reports before play");
                None
            }
        };
        Self {
            logs: logs.into(),
            existing,
            shared: false,
        }
    }

    pub(crate) fn shared(&mut self) {
        self.shared = true;
    }

    pub(crate) fn offer(
        &self,
        url: Option<Url>,
        allow_insecure_hosts: bool,
    ) -> io::Result<Option<CrashDecision>> {
        let Some(existing) = &self.existing else {
            return Ok(None);
        };
        let mut candidates = reports(&self.logs)?;
        candidates.sort_unstable_by(|left, right| right.1.cmp(&left.1).then_with(|| right.0.cmp(&left.0)));
        for (name, _) in candidates {
            if existing.contains(&name) {
                continue;
            }
            let path = self.logs.join(name);
            let marker = path.with_extension("txt.seen");
            if marker.try_exists()? {
                continue;
            }
            let bytes = read_bounded(&path, MAX_REPORT_BYTES)?;
            if bytes.len() > MAX_REPORT_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "crash report exceeds 1 MiB",
                ));
            }
            let contents = String::from_utf8(bytes).map_err(io::Error::other)?;
            atomic_write(marker, b"")?;
            // Keep the existing platform pending-report reader in sync until
            // it uses the SET-076 sidecar directly.
            if let Err(error) = mark_shown(&path) {
                tracing::warn!(%error, "could not update the platform crash report ledger");
            }
            return Ok(Some(CrashDecision {
                path,
                contents,
                url: url.filter(|_| !self.shared),
                allow_insecure_hosts,
            }));
        }
        Ok(None)
    }
}

fn reports(dir: &Path) -> io::Result<Vec<(OsString, SystemTime)>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| is_crash_report_filename(name) && validate_file_name(name).is_ok())
            && entry.file_type()?.is_file()
        {
            match entry.metadata().and_then(|metadata| metadata.modified()) {
                Ok(modified) => paths.push((name, modified)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(paths)
}

#[derive(Debug)]
pub struct CrashPost<'a> {
    pub url: &'a Url,
    pub allow_insecure_hosts: bool,
    pub body: &'a [u8],
    pub content_type: &'static str,
    pub connect_timeout: Duration,
    pub idle_timeout: Duration,
}

pub trait CrashTransport {
    fn post(&mut self, request: CrashPost<'_>) -> io::Result<u16>;

    /// Wait before the next try. The production transport sleeps; a test
    /// double records the delay instead (TST-007).
    fn wait_before_retry(&mut self, delay: Duration) {
        std::thread::sleep(delay);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CrashSendError {
    #[error("only saving is available")]
    SaveOnly,
    #[error("crash upload returned HTTP {0}")]
    Status(u16),
    #[error("crash upload failed: {0}")]
    Transport(#[source] io::Error),
}

/// The displayed snapshot is also the data saved or submitted. The report is
/// marked seen before this decision is returned, including when it is dismissed.
#[derive(Debug)]
pub struct CrashDecision {
    path: PathBuf,
    contents: String,
    url: Option<Url>,
    allow_insecure_hosts: bool,
}

impl CrashDecision {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn contents(&self) -> &str {
        &self.contents
    }

    pub fn can_send(&self) -> bool {
        self.url.is_some()
    }

    pub fn save(&self, destination: &Path) -> io::Result<()> {
        let destination = std::path::absolute(destination)?;
        let parent = destination
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a file path"))?;
        let mut copy = tempfile::NamedTempFile::new_in(parent)?;
        copy.write_all(self.contents.as_bytes())?;
        copy.as_file().sync_all()?;
        copy.persist(destination).map(drop).map_err(|error| error.error)
    }

    /// Return the last error to display. After an attempt, only saving is
    /// available on this decision, including when all three tries fail.
    pub fn send(&mut self, transport: &mut dyn CrashTransport) -> Result<(), CrashSendError> {
        let url = self.url.take().ok_or(CrashSendError::SaveOnly)?;
        let post = |transport: &mut dyn CrashTransport| match transport.post(CrashPost {
            url: &url,
            allow_insecure_hosts: self.allow_insecure_hosts,
            body: self.contents.as_bytes(),
            content_type: CONTENT_TYPE,
            connect_timeout: CONNECT_TIMEOUT,
            idle_timeout: IDLE_TIMEOUT,
        }) {
            Ok(200..=299) => Ok(()),
            Ok(status) => Err(CrashSendError::Status(status)),
            Err(error) => Err(CrashSendError::Transport(error)),
        };
        for retry in 0..SEND_TRIES - 1 {
            if post(transport).is_ok() {
                return Ok(());
            }
            transport.wait_before_retry(Duration::from_secs(1 << retry));
        }
        post(transport)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// SET-076: a report is offered when it has no `<report>.seen` beside it, and offering it
    /// creates that file, so neither the launcher nor the client asks again.
    #[test]
    fn set_076_offering_a_report_creates_its_seen_file_so_the_player_is_asked_once() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir(&logs).unwrap();
        // A report from an earlier run is there before play starts.
        fs::write(logs.join("crash-20260101-000000.txt"), "old report").unwrap();
        let reports = CrashReports::snapshot(&logs);
        assert!(reports.offer(None, false).unwrap().is_none());

        // The client run leaves two reports: one it already offered itself (it wrote the
        // `.seen` file), and one nobody has shown.
        fs::write(logs.join("crash-20260102-000000.txt"), "offered by the client").unwrap();
        fs::write(logs.join("crash-20260102-000000.txt.seen"), "").unwrap();
        let report = logs.join("crash-20260103-000000.txt");
        fs::write(&report, "thread main panicked").unwrap();
        // Files that are not reports are never offered.
        fs::write(logs.join("client.log"), "log").unwrap();
        let marker = logs.join("crash-20260103-000000.txt.seen");
        assert!(!marker.exists());

        let decision = reports.offer(None, false).unwrap().unwrap();
        assert_eq!(decision.path(), report);
        assert_eq!(decision.contents(), "thread main panicked");
        // No report address was given, so nothing can be sent anywhere: only saving is offered.
        assert!(!decision.can_send());
        // The marker exists as soon as the report is offered, whatever the player answers.
        assert!(marker.is_file());
        assert_eq!(fs::read(&report).unwrap(), b"thread main panicked");
        drop(decision);

        // Asked once: the same launcher run, and the next one, offer nothing.
        assert!(reports.offer(None, false).unwrap().is_none());
        assert!(
            CrashReports::snapshot(&dir.path().join("empty"))
                .offer(None, false)
                .unwrap()
                .is_none()
        );
        let seen: Vec<_> = fs::read_dir(&logs)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".seen"))
            .collect();
        assert_eq!(seen.len(), 2, "{seen:?}");
    }
}
