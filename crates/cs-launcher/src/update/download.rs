use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use cs_pack_core::{AssetEntry, BlobHash, Limits};
use ureq::http::{Response, header};
use url::Url;

use crate::cache::RealmCache;
use crate::http::{HttpError, ObjectRequest, ObjectTransport, connection_error};
use crate::settings::Settings;

use super::control::{UpdateControl, UpdateStep};
use super::frame::verify_frame;
use super::{UpdateError, remove_file_if_exists};

pub(super) struct Downloads {
    pub control: UpdateControl,
    pub settings: Settings,
    pub limits: Limits,
    pub allow_insecure: bool,
    pub http: Arc<dyn ObjectTransport>,
}

#[derive(Clone, Debug)]
pub(super) struct Blob {
    pub hash: BlobHash,
    pub name: String,
    pub exact: Option<(u64, u64)>,
}

impl Blob {
    pub fn asset(entry: &AssetEntry) -> Self {
        Self {
            hash: entry.hash,
            name: entry.id.to_string(),
            exact: Some((entry.size, entry.stored_size)),
        }
    }

    fn limits(&self, limits: Limits) -> (u64, u64) {
        self.exact.map_or(
            (limits.max_manifest_size, limits.max_manifest_size),
            |(_, stored)| (stored, limits.max_asset_size),
        )
    }

    pub fn verify(&self, path: &std::path::Path, limits: Limits) -> io::Result<()> {
        verify_frame(path, self.hash, self.exact, self.limits(limits).1, io::sink())
    }
}

pub(super) struct Job {
    pub cache: RealmCache,
    pub url: Url,
    pub blob: Blob,
    pub step: UpdateStep,
}

impl Downloads {
    pub fn file(&self, url: &Url, max: u64) -> Result<Vec<u8>, UpdateError> {
        let mut tries = Retry::new(&self.settings);
        let mut offline = true;
        loop {
            self.control.wait()?;
            let generation = self.control.generation();
            let attempt = (|| {
                let response = self
                    .http
                    .fetch(ObjectRequest {
                        url,
                        offset: 0,
                        no_cache: true,
                        allow_insecure: self.allow_insecure,
                    })
                    .map_err(Attempt::http)?;
                check_status(&response)?;
                if response.status().as_u16() != 200 {
                    return Err(Attempt::status(&response));
                }
                if response.body().content_length().is_some_and(|size| size > max) {
                    return Err(Attempt::Invalid("release file exceeds the manifest byte limit"));
                }
                let mut bytes = Vec::new();
                self.transfer(response, &mut bytes, max, None, false, generation)?;
                Ok(bytes)
            })();

            match attempt {
                Ok(bytes) => return Ok(bytes),
                Err(Attempt::Interrupted) => continue,
                Err(error) => {
                    offline &= error.unreachable();
                    if !tries.again(&self.control, &error)? {
                        return Err(UpdateError::ReleaseFetch {
                            reason: error.to_string(),
                            unreachable: offline,
                        });
                    }
                }
            }
        }
    }

    pub fn manifest(&self, cache: &RealmCache, base: &Url, blob: Blob) -> Result<(), UpdateError> {
        self.blob(
            &Job {
                cache: cache.clone(),
                url: blob_url(base, blob.hash)?,
                blob,
                step: self.control.current_step(),
            },
            false,
            &|| false,
        )
    }

    pub fn asset(&self, cache: &RealmCache, base: &Url, entry: &AssetEntry) -> Result<(), UpdateError> {
        let blob = Blob::asset(entry);
        let path = cache.blob(blob.hash);
        if path.try_exists()? {
            if blob.verify(&path, self.limits).is_ok() {
                return Ok(());
            }
            remove_file_if_exists(&path)?;
        }
        self.parallel(vec![Job {
            cache: cache.clone(),
            url: blob_url(base, blob.hash)?,
            blob,
            step: self.control.current_step(),
        }])
    }

    pub fn transfer_size(&self, jobs: &[Job]) -> Result<(u64, u64), UpdateError> {
        let mut total = 0u64;
        let mut resumed = 0u64;
        for job in jobs {
            let max = job.blob.limits(self.limits).0;
            total = total
                .checked_add(max)
                .ok_or(UpdateError::Invalid("total download size overflow"))?;
            resumed += part_len(job)
                .map_err(|error| {
                    self.control.step(job.step);
                    blob_error(job, error)
                })?
                .min(max);
        }
        Ok((total, resumed))
    }

    pub fn parallel(&self, jobs: Vec<Job>) -> Result<(), UpdateError> {
        let (total, resumed) = self.transfer_size(&jobs)?;
        self.control.plan(total, resumed);
        let workers = (self.settings.connections as usize).min(jobs.len());
        let jobs = Mutex::new(VecDeque::from(jobs));
        let failure = Mutex::new(None);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let failed = || lock(&failure).is_some();
                    while !failed() {
                        let Some(job) = lock(&jobs).pop_front() else { break };
                        if let Err(error) = self.blob(&job, true, &failed) {
                            lock(&failure).get_or_insert_with(|| {
                                self.control.step(job.step);
                                error
                            });
                            break;
                        }
                    }
                });
            }
        });
        match failure
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Some(error) => Err(error),
            None => self.control.wait(),
        }
    }

    fn blob(&self, job: &Job, tracked: bool, failed: &impl Fn() -> bool) -> Result<(), UpdateError> {
        match self.download_blob(job, tracked, failed) {
            Err(UpdateError::Io(error)) => Err(blob_error(job, error)),
            result => result,
        }
    }

    fn download_blob(&self, job: &Job, tracked: bool, failed: &impl Fn() -> bool) -> Result<(), UpdateError> {
        let part = job.cache.blob_part(job.blob.hash);
        let (max, _) = job.blob.limits(self.limits);
        let mut tries = Retry::new(&self.settings);
        let mut bad = 0;
        if let Some(parent) = part.parent() {
            fs::create_dir_all(parent)?;
        }
        if job.blob.exact.is_none() && part.is_file() && self.promote(job).is_ok() {
            return Ok(());
        }
        loop {
            self.control.wait()?;
            if failed() {
                return Ok(());
            }
            let offset = part_len(job)?;
            let complete = job.blob.exact.is_some() && offset == max;
            if complete || offset > max {
                if let Err(error) = self.promote(job) {
                    bad += 1;
                    self.discard(job, tracked)?;
                    if bad == 2 {
                        return Err(blob_error(job, error));
                    }
                } else {
                    return Ok(());
                }
                continue;
            }

            match self.fetch_part(job, offset, tracked) {
                Ok(Completion::Received) => match self.promote(job) {
                    Ok(()) => return Ok(()),
                    Err(error) => {
                        bad += 1;
                        self.discard(job, tracked)?;
                        if bad == 2 {
                            return Err(blob_error(job, error));
                        }
                    }
                },
                Ok(Completion::Continue) => {}
                Err(Attempt::Interrupted) => {}
                Err(error @ Attempt::Oversized) => {
                    bad += 1;
                    self.discard(job, tracked)?;
                    if bad == 2 {
                        return Err(blob_error(job, error));
                    }
                }
                Err(error @ Attempt::Range) => {
                    if offset != 0 && self.promote(job).is_ok() {
                        return Ok(());
                    }
                    self.discard(job, tracked)?;
                    if !tries.again(&self.control, &error)? {
                        return Err(blob_error(job, error));
                    }
                }
                Err(error) => {
                    if !tries.again(&self.control, &error)? {
                        return Err(blob_error(job, error));
                    }
                }
            }
        }
    }

    fn promote(&self, job: &Job) -> io::Result<()> {
        let part = job.cache.blob_part(job.blob.hash);
        job.blob.verify(&part, self.limits)?;
        flush_to_disk(&part)?;
        fs::rename(part, job.cache.blob(job.blob.hash))
    }

    fn discard(&self, job: &Job, tracked: bool) -> io::Result<()> {
        let old = part_len(job)?.min(job.blob.limits(self.limits).0);
        remove_file_if_exists(&job.cache.blob_part(job.blob.hash))?;
        if tracked {
            self.control.record(0, old);
        }
        Ok(())
    }

    fn fetch_part(&self, job: &Job, offset: u64, tracked: bool) -> Result<Completion, Attempt> {
        let generation = self.control.generation();
        let response = self
            .http
            .fetch(ObjectRequest {
                url: &job.url,
                offset,
                no_cache: false,
                allow_insecure: self.allow_insecure,
            })
            .map_err(Attempt::http)?;
        check_status(&response)?;
        let (max, _) = job.blob.limits(self.limits);
        let (append, count, complete) = match response.status().as_u16() {
            200 => {
                if response.body().content_length().is_some_and(|size| size > max) {
                    return Err(Attempt::Oversized);
                }
                (false, max, true)
            }
            206 => {
                let range = response
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_content_range)
                    .filter(|range| {
                        offset != 0
                            && range.start == offset
                            && range.total <= max
                            && (job.blob.exact.is_none() || range.total == max)
                    })
                    .ok_or(Attempt::Range)?;
                let count = range.end - range.start + 1;
                if response
                    .body()
                    .content_length()
                    .is_some_and(|length| length != count)
                {
                    return Err(Attempt::Range);
                }
                (true, count, range.end + 1 == range.total)
            }
            416 => return Err(Attempt::Range),
            _ => return Err(Attempt::status(&response)),
        };
        let expected = append.then_some(count);
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(job.cache.blob_part(job.blob.hash))
            .map_err(Attempt::File)?;
        if !append && tracked {
            self.control.record(0, offset);
        }
        self.transfer(response, &mut file, count, expected, tracked, generation)?;
        Ok(if complete {
            Completion::Received
        } else {
            Completion::Continue
        })
    }

    fn transfer(
        &self,
        response: Response<ureq::Body>,
        mut output: impl Write,
        maximum: u64,
        expected: Option<u64>,
        tracked: bool,
        generation: u64,
    ) -> Result<(), Attempt> {
        let mut input = response.into_body().into_reader();
        let mut buffer = [0; 8192];
        let mut received = 0;
        loop {
            if self.control.interrupted(generation) {
                return Err(Attempt::Interrupted);
            }
            let want = maximum
                .saturating_sub(received)
                .saturating_add(1)
                .min(buffer.len() as u64) as usize;
            let read = buffer.get_mut(..want).ok_or(Attempt::Oversized)?;
            let n = input
                .read(read)
                .map_err(|error| Attempt::Read(connection_error(&error)))?;
            if n == 0 {
                if expected.is_some_and(|length| received != length) {
                    return Err(Attempt::Read(true));
                }
                return Ok(());
            }
            if !self.control.pace(n, self.settings.bandwidth_kib, generation) {
                return Err(Attempt::Interrupted);
            }
            received += n as u64;
            if received > maximum {
                return Err(Attempt::Oversized);
            }
            output
                .write_all(read.get(..n).ok_or(Attempt::Oversized)?)
                .map_err(Attempt::File)?;
            if tracked {
                self.control.record(n as u64, 0);
            }
        }
    }
}

fn part_len(job: &Job) -> io::Result<u64> {
    match fs::metadata(job.cache.blob_part(job.blob.hash)) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn blob_error(job: &Job, error: impl std::fmt::Display) -> UpdateError {
    UpdateError::Blob {
        asset: job.blob.name.clone(),
        reason: error.to_string(),
    }
}

pub(super) fn object_url(base: &Url, segments: &[&str]) -> Result<Url, UpdateError> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| UpdateError::Invalid("invalid object base URL"))?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

pub(super) fn blob_url(base: &Url, hash: BlobHash) -> Result<Url, UpdateError> {
    let name = hash.to_string();
    let prefix = name.get(..2).ok_or(UpdateError::Invalid("invalid blob hash"))?;
    object_url(base, &["blobs", prefix, &name])
}

enum Completion {
    Received,
    Continue,
}

#[derive(Debug, thiserror::Error)]
enum Attempt {
    #[error("HTTP {0}")]
    Status(u16, Option<Duration>),
    #[error("{0}")]
    Http(HttpError),
    #[error("response body dropped or could not be read")]
    Read(bool),
    #[error("{0}")]
    File(io::Error),
    #[error("response exceeds its byte limit")]
    Oversized,
    #[error("invalid or unsatisfiable response range")]
    Range,
    #[error("{0}")]
    Invalid(&'static str),
    #[error("download interrupted")]
    Interrupted,
}

impl Attempt {
    fn http(error: HttpError) -> Self {
        Self::Http(error)
    }

    fn status(response: &Response<ureq::Body>) -> Self {
        let delay = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value
                    .parse::<u64>()
                    .ok()
                    .map(Duration::from_secs)
                    .or_else(|| {
                        httpdate::parse_http_date(value)
                            .ok()
                            .map(|time| time.duration_since(SystemTime::now()).unwrap_or_default())
                    })
                    .filter(|duration| *duration <= Duration::from_secs(60))
            });
        Self::Status(response.status().as_u16(), delay)
    }

    fn unreachable(&self) -> bool {
        matches!(
            self,
            Self::Status(500..=599, _) | Self::Http(HttpError::Connection) | Self::Read(true)
        )
    }

    fn retriable(&self) -> bool {
        matches!(self, Self::Status(404 | 408 | 410 | 429 | 201..=299 | 500..=599, _)
            | Self::Http(HttpError::Connection) | Self::Read(_) | Self::Range)
    }
}

fn check_status(response: &Response<ureq::Body>) -> Result<(), Attempt> {
    let status = response.status().as_u16();
    if !(200..300).contains(&status) && status != 416 {
        return Err(Attempt::status(response));
    }
    Ok(())
}

struct Retry {
    remaining: u32,
    delay: Duration,
}

impl Retry {
    fn new(settings: &Settings) -> Self {
        Self {
            remaining: settings.download_tries,
            delay: Duration::from_secs_f64(settings.download_retry_s),
        }
    }

    fn again(&mut self, control: &UpdateControl, error: &Attempt) -> Result<bool, UpdateError> {
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining == 0 || !error.retriable() {
            return Ok(false);
        }
        let delay = match error {
            Attempt::Status(_, Some(delay)) => *delay,
            _ => self.delay,
        };
        self.delay *= 2;
        control.delay(delay)?;
        Ok(true)
    }
}

#[derive(Debug)]
pub(crate) struct ContentRange {
    start: u64,
    end: u64,
    total: u64,
}

pub(crate) fn parse_content_range(value: &str) -> Option<ContentRange> {
    fn decimal(value: &str) -> Option<u64> {
        (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| value.parse().ok())
            .flatten()
    }
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let range = ContentRange {
        start: decimal(start)?,
        end: decimal(end)?,
        total: decimal(total)?,
    };
    (range.start <= range.end && range.end < range.total).then_some(range)
}

/// Flushes a finished file to disk before it is renamed into place.
///
/// The handle is opened for writing: Windows' `FlushFileBuffers` refuses a
/// read-only handle with `ERROR_ACCESS_DENIED` (os error 5), while Linux allows
/// `fsync` on one, so a read-only open works on one platform only.
fn flush_to_disk(path: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(path)?.sync_all()
}

#[cfg(test)]
mod flush_tests {
    use super::flush_to_disk;

    #[test]
    fn lch_flush_before_promote_keeps_the_file_and_succeeds() {
        let folder = tempfile::tempdir().unwrap();
        let part = folder.path().join("blob.part");
        std::fs::write(&part, b"verified bytes").unwrap();
        flush_to_disk(&part).unwrap();
        assert_eq!(std::fs::read(&part).unwrap(), b"verified bytes");
    }

    /// The flush asks for write access, as Windows requires. A read-only
    /// handle would flush this file on Linux without complaint.
    #[cfg(unix)]
    #[test]
    fn lch_flush_before_promote_opens_the_file_for_writing() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let part = folder.path().join("blob.part");
        std::fs::write(&part, b"verified bytes").unwrap();
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().write(true).open(&part).is_ok() {
            return; // running with privileges that ignore file modes
        }
        assert!(std::fs::File::open(&part).unwrap().sync_all().is_ok());
        let error = flush_to_disk(&part).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }
}
