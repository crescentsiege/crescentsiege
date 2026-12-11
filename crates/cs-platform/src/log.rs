//! Structured logging through `tracing` with size/count-rotated files,
//! an in-memory ring buffer for crash reports, and [`Secret`] redaction
//! (ARCH-120, ARCH-123, PLAT-033, PLAT-060).
//!
//! With [`LogSettings::queue_lines`] set, every thread hands its formatted lines to a bounded queue and the
//! `cs-log` thread writes them to the file and the console (ENG-040, ENG-041): no thread waits for a log file.

use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use thiserror::Error;
use time::macros::format_description;
use time::{OffsetDateTime, PlainDateTime, UtcOffset};
use tracing::{Event, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;

/// Redacted placeholder printed by [`Secret`]'s `Debug` and `Display` implementations (ARCH-123).
pub const REDACTED: &str = "[redacted]";

/// Default maximum size of a single log file before rotation: 10 MiB (PLAT-060).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// Default total number of log files retained, including the active file (PLAT-060).
pub const DEFAULT_MAX_FILES: usize = 5;

/// Default number of formatted log lines kept in the in-memory crash ring buffer.
pub const DEFAULT_RING_BUFFER_LINES: usize = 200;

/// Default log file prefix (lowercase `[a-z0-9._-]` per PLAT-033).
pub const DEFAULT_FILE_PREFIX: &str = "crescentsiege";

/// The client's default `engine.log_queue`: lines the `cs-log` queue holds (ENG-041, ENG-140).
pub const DEFAULT_LOG_QUEUE_LINES: usize = 8_192;

/// How long dropping a [`LogGuard`] waits for the `cs-log` thread to write what is queued (ENG-131).
pub const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

static GLOBAL_RING: OnceLock<Mutex<Option<LogRingBuffer>>> = OnceLock::new();
static GLOBAL_QUEUE: OnceLock<LogQueue> = OnceLock::new();
static GLOBAL_COUNTERS: OnceLock<LogCounters> = OnceLock::new();

fn global_ring_slot() -> &'static Mutex<Option<LogRingBuffer>> {
    GLOBAL_RING.get_or_init(|| Mutex::new(None))
}

/// Wrapper for sensitive values such as passwords, login tickets, session tokens,
/// and private keys (ARCH-123).
///
/// **Security policy (ARCH-123):** Values wrapped in `Secret<T>` — and any passwords,
/// tickets, or session tokens in general — MUST never be written to logs or crash reports.
/// Both [`fmt::Debug`] and [`fmt::Display`] unconditionally emit `[redacted]` so
/// accidental formatting via `tracing` macros or `{:?}` / `{}` cannot leak the inner value.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    /// Wraps a sensitive value so it cannot be accidentally formatted into logs or reports.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Borrows the inner sensitive value explicitly.
    ///
    /// Never pass the returned reference to any logging macro, `Debug`/`Display`
    /// formatter, or crash report.
    #[must_use]
    pub const fn expose(&self) -> &T {
        &self.0
    }

    /// Consumes the wrapper and returns the inner value.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.0
    }

    /// Transforms the inner value while keeping the result wrapped in [`Secret`].
    #[must_use]
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Secret<U> {
        Secret(f(self.0))
    }
}

impl<T> From<T> for Secret<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Errors returned while configuring or initializing logging.
#[derive(Debug, Error)]
pub enum LogError {
    /// The configured level or per-module `EnvFilter` directive string is invalid.
    #[error("invalid log filter directive: {0}")]
    InvalidFilter(String),

    /// The configured log file prefix violates PLAT-033 (`[a-z0-9._-]`, non-empty).
    #[error("invalid log file prefix '{0}': must be non-empty and contain only [a-z0-9._-]")]
    InvalidFilePrefix(String),

    /// `max_file_bytes` was zero when file logging was enabled.
    #[error("max_file_bytes must be greater than zero")]
    InvalidMaxFileBytes,

    /// `max_files` was zero when file logging was enabled.
    #[error("max_files must be greater than zero")]
    InvalidMaxFiles,

    /// Filesystem I/O error creating or opening the log directory or file.
    #[error("log file I/O error: {0}")]
    Io(#[from] io::Error),

    /// A global `tracing` subscriber was already installed in this process.
    #[error("global tracing subscriber is already initialized")]
    AlreadyInitialized,
}

/// Plain configuration struct for [`init`] (ARCH-120, PLAT-060).
///
/// Intentionally decoupled from the `config` module so logging can be initialized
/// independently of configuration file loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSettings {
    /// Base log level (e.g. `"info"`, `"debug"`, `"warn"`, `"error"`, `"trace"`).
    pub level: String,
    /// Optional per-module filter directives using `tracing-subscriber` `EnvFilter` syntax
    /// (e.g. `"cs_net=debug,wgpu=warn"`).
    pub filter: Option<String>,
    /// Whether to write formatted logs to stderr.
    pub console: bool,
    /// Optional directory for size- and count-rotated log files. When `None`, file logging is disabled.
    pub file_dir: Option<PathBuf>,
    /// File name prefix for rotated logs (must match `[a-z0-9._-]`, PLAT-033).
    pub file_prefix: String,
    /// Maximum size of a single log file in bytes before rotation (default 10 MiB).
    pub max_file_bytes: u64,
    /// Maximum number of log files to keep on disk, including the active file (default 5).
    pub max_files: usize,
    /// Number of recent formatted log lines retained in memory for crash reports (default 200).
    pub ring_buffer_lines: usize,
    /// Lines the `cs-log` thread's queue holds (`engine.log_queue`, ENG-041). 0 writes the file and the console on
    /// the logging thread instead, for programs that have not moved to the queue.
    pub queue_lines: usize,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
            filter: None,
            console: true,
            file_dir: None,
            file_prefix: DEFAULT_FILE_PREFIX.to_owned(),
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_files: DEFAULT_MAX_FILES,
            ring_buffer_lines: DEFAULT_RING_BUFFER_LINES,
            queue_lines: 0,
        }
    }
}

/// Thread-safe in-memory ring buffer holding the last `N` formatted log lines for crash reports.
#[derive(Clone)]
pub struct LogRingBuffer {
    capacity: usize,
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl fmt::Debug for LogRingBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogRingBuffer")
            .field("capacity", &self.capacity)
            .field("len", &self.len())
            .finish()
    }
}

impl LogRingBuffer {
    /// Creates an empty ring buffer that retains up to `capacity` lines.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            lines: Arc::new(Mutex::new(VecDeque::with_capacity(capacity.min(1024)))),
        }
    }

    /// Appends a single formatted line, evicting the oldest line if at capacity.
    pub fn push_line(&self, line: impl Into<String>) {
        if self.capacity == 0 {
            return;
        }
        let mut guard = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(line.into());
    }

    /// Splits a UTF-8 byte chunk on newline boundaries and appends each line.
    pub fn push_chunk(&self, bytes: &[u8]) {
        if self.capacity == 0 || bytes.is_empty() {
            return;
        }
        let text = String::from_utf8_lossy(bytes);
        let trimmed = text.strip_suffix('\n').unwrap_or(&text);
        let mut guard = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for raw_line in trimmed.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            while guard.len() >= self.capacity {
                guard.pop_front();
            }
            guard.push_back(line.to_owned());
        }
    }

    /// Returns a snapshot of the buffered lines from oldest to newest.
    #[must_use]
    pub fn snapshot(&self) -> Vec<String> {
        let guard = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.iter().cloned().collect()
    }

    /// Returns the number of lines currently stored in the ring buffer.
    #[must_use]
    pub fn len(&self) -> usize {
        let guard = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.len()
    }

    /// Returns `true` when the ring buffer holds no lines.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the maximum number of lines retained by this ring buffer.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Removes all buffered lines.
    pub fn clear(&self) {
        let mut guard = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clear();
    }
}

/// Returns the recent formatted log lines from the global ring buffer installed by [`init`].
///
/// Returns an empty vector if logging has not yet been initialized.
#[must_use]
pub fn recent_log_lines() -> Vec<String> {
    let slot = global_ring_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    slot.as_ref().map_or_else(Vec::new, LogRingBuffer::snapshot)
}

/// Returns a cloned handle to the global [`LogRingBuffer`], if [`init`] has installed one.
#[must_use]
pub fn global_ring_buffer() -> Option<LogRingBuffer> {
    let slot = global_ring_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    slot.clone()
}

/// Validates that a file prefix uses only lowercase ASCII `[a-z0-9._-]` (PLAT-033)
/// and cannot escape its directory or start with a dot.
fn validate_file_prefix(prefix: &str) -> Result<(), LogError> {
    if prefix.is_empty() || prefix.starts_with('.') || prefix.contains("..") {
        return Err(LogError::InvalidFilePrefix(prefix.to_owned()));
    }
    let valid = prefix
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'));
    if !valid {
        return Err(LogError::InvalidFilePrefix(prefix.to_owned()));
    }
    Ok(())
}

/// Parses the base level and optional per-module `EnvFilter` directives.
fn build_env_filter(level: &str, filter: Option<&str>) -> Result<EnvFilter, LogError> {
    let base = level.trim();
    if base.is_empty() {
        return Err(LogError::InvalidFilter("log level must not be empty".to_owned()));
    }
    let directive = match filter.map(str::trim).filter(|s| !s.is_empty()) {
        Some(extra) => format!("{base},{extra}"),
        None => base.to_owned(),
    };
    EnvFilter::try_new(&directive).map_err(|err| LogError::InvalidFilter(err.to_string()))
}

const FILE_STAMP: &[time::format_description::BorrowedFormatItem<'_>] =
    format_description!("[year][month][day]-[hour][minute][second]");

fn local_start_time() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.to_offset(UtcOffset::local_offset_at(now).unwrap_or(UtcOffset::UTC))
}

fn log_stem(prefix: &str, started: OffsetDateTime) -> String {
    let stamp = started
        .format(FILE_STAMP)
        .unwrap_or_else(|_| started.unix_timestamp().to_string());
    format!("{prefix}-{stamp}")
}

fn part_file_name(stem: &str, part: usize) -> String {
    if part == 1 {
        format!("{stem}.log")
    } else {
        format!("{stem}-{part}.log")
    }
}

/// Computes the SET-073 name for a given prefix, local start time and one-based part number.
#[must_use]
pub fn log_file_name(prefix: &str, started: OffsetDateTime, part: NonZeroUsize) -> String {
    part_file_name(&log_stem(prefix, started), part.get())
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct LogFile {
    started: PlainDateTime,
    part: usize,
    path: PathBuf,
}

/// Recognizes a SET-073 log file with this exact prefix and returns its local
/// timestamp and one-based part number.
#[must_use]
pub fn parse_log_file_name(prefix: &str, name: &str) -> Option<(PlainDateTime, NonZeroUsize)> {
    let stem = name
        .strip_prefix(prefix)?
        .strip_prefix('-')?
        .strip_suffix(".log")?;
    let (stamp, suffix) = stem.split_at_checked(15)?;
    let (date, time) = stamp.split_once('-')?;
    if date.len() != 8 || !date.bytes().chain(time.bytes()).all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let started = PlainDateTime::parse(stamp, FILE_STAMP).ok()?;
    if suffix.is_empty() {
        return Some((started, NonZeroUsize::MIN));
    }

    let digits = suffix.strip_prefix('-')?;
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let part = digits.parse::<NonZeroUsize>().ok().filter(|n| n.get() >= 2)?;
    Some((started, part))
}

fn existing_logs(dir: &Path, prefix: &str) -> io::Result<Vec<LogFile>> {
    let mut logs = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((started, part)) = name.to_str().and_then(|name| parse_log_file_name(prefix, name)) else {
            continue;
        };
        if entry.file_type()?.is_file() {
            logs.push(LogFile {
                started,
                part: part.get(),
                path: entry.path(),
            });
        }
    }
    Ok(logs)
}

fn last_part(logs: &[LogFile], started: PlainDateTime) -> usize {
    logs.iter()
        .filter(|log| log.started == started)
        .map(|log| log.part)
        .max()
        .unwrap_or(0)
}

/// Size- and count-rotating file writer (SET-073, ARCH-120, PLAT-060).
///
/// A session uses `prefix-yyyymmdd-hhmmss.log` and subsequent numbered parts
/// with the same local start time. Retention counts all timestamped files with
/// this prefix, including the currently active part.
#[derive(Debug)]
pub struct RotatingFileWriter {
    dir: PathBuf,
    prefix: String,
    started: PlainDateTime,
    stem: String,
    part: usize,
    max_file_bytes: u64,
    max_files: usize,
    current_size: u64,
    file: File,
    active_lock: File,
    retention_lock: File,
    /// Parts this writer created and has not pruned yet. Nothing else writes them: another holder of one's lock is a
    /// child process started while it was active, which keeps a copy of the lock until it execs.
    owned: Vec<PathBuf>,
}

impl RotatingFileWriter {
    /// Opens a new session using the current local time.
    pub fn new(
        dir: impl Into<PathBuf>,
        prefix: impl Into<String>,
        max_file_bytes: u64,
        max_files: usize,
    ) -> Result<Self, LogError> {
        Self::new_at(dir, prefix, max_file_bytes, max_files, local_start_time())
    }

    /// Opens a new session with an injected start time. Uses the supplied UTC offset
    /// when generating the file names and the supplied byte limit for rotation.
    pub fn new_at(
        dir: impl Into<PathBuf>,
        prefix: impl Into<String>,
        max_file_bytes: u64,
        max_files: usize,
        started: OffsetDateTime,
    ) -> Result<Self, LogError> {
        let dir = dir.into();
        let prefix = prefix.into();
        validate_file_prefix(&prefix)?;
        if max_file_bytes == 0 {
            return Err(LogError::InvalidMaxFileBytes);
        }
        if max_files == 0 {
            return Err(LogError::InvalidMaxFiles);
        }

        let stem = log_stem(&prefix, started);
        let started = PlainDateTime::new(started.date(), started.time())
            .replace_nanosecond(0)
            .map_err(io::Error::other)?;
        fs::create_dir_all(&dir)?;
        let retention_lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(format!(".{prefix}.log-retention.lock")))?;
        retention_lock.lock()?;
        let logs = existing_logs(&dir, &prefix)?;
        let (file, active_lock, part) = Self::open_next(&dir, &stem, last_part(&logs, started))?;
        let owned = vec![dir.join(part_file_name(&stem, part))];
        let mut writer = Self {
            dir,
            prefix,
            started,
            stem,
            part,
            max_file_bytes,
            max_files,
            current_size: 0,
            file,
            active_lock,
            retention_lock,
            owned,
        };
        writer.prune(logs)?;
        writer.retention_lock.unlock()?;
        Ok(writer)
    }

    /// Path to the currently active log file.
    #[must_use]
    pub fn active_path(&self) -> PathBuf {
        self.rotated_path(self.part)
    }

    /// Path to a part with the same start timestamp (1 names the unnumbered file).
    #[must_use]
    pub fn rotated_path(&self, part: usize) -> PathBuf {
        self.dir.join(part_file_name(&self.stem, part))
    }

    /// Returns the tracked byte length of the active log file.
    #[must_use]
    pub const fn current_size(&self) -> u64 {
        self.current_size
    }

    fn open_next(dir: &Path, stem: &str, mut part: usize) -> io::Result<(File, File, usize)> {
        loop {
            part = part
                .checked_add(1)
                .ok_or_else(|| io::Error::other("log part number overflow"))?;
            let name = part_file_name(stem, part);
            let path = dir.join(&name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    let active_lock = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create(true)
                        .truncate(false)
                        .open(dir.join(format!(".{name}.lock")))
                        .and_then(|lock| {
                            lock.lock()?;
                            Ok(lock)
                        });
                    return match active_lock {
                        Ok(lock) => Ok((file, lock, part)),
                        Err(err) => {
                            drop(file);
                            let _ = fs::remove_file(path);
                            Err(err)
                        }
                    };
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err),
            }
        }
    }

    /// Removes the oldest files beyond `max_files`. A part whose lock another holder keeps is skipped, as another
    /// process may still be writing it, unless this writer created it (see `owned`).
    fn prune(&mut self, mut logs: Vec<LogFile>) -> io::Result<()> {
        // The directory was read before creating the part, which always gets a slot.
        logs.sort_unstable();
        for old in logs.into_iter().rev().skip(self.max_files - 1) {
            let Some(name) = old.path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let lock_path = self.dir.join(format!(".{name}.lock"));
            let owned = self.owned.iter().position(|path| *path == old.path);
            let lock = match owned {
                Some(_) => Err(io::Error::from(io::ErrorKind::NotFound)),
                None => OpenOptions::new().read(true).write(true).open(&lock_path),
            };
            match lock {
                Ok(lock) => match lock.try_lock() {
                    // Another process may still be writing an earlier session.
                    Err(std::fs::TryLockError::WouldBlock) => continue,
                    Err(std::fs::TryLockError::Error(err)) => return Err(err),
                    Ok(()) => drop(lock),
                },
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
            for path in [old.path, lock_path] {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err),
                }
            }
            if let Some(index) = owned {
                self.owned.swap_remove(index);
            }
        }
        Ok(())
    }

    /// Opens the next part and applies retention across sessions.
    pub fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.retention_lock.lock()?;
        let rotation = (|| {
            let logs = existing_logs(&self.dir, &self.prefix)?;
            let previous = last_part(&logs, self.started).max(self.part);
            let (file, active_lock, part) = Self::open_next(&self.dir, &self.stem, previous)?;
            self.file = file;
            self.active_lock = active_lock;
            self.part = part;
            self.owned.push(self.active_path());
            self.current_size = 0;
            self.prune(logs)
        })();
        let unlock = self.retention_lock.unlock();
        rotation.and(unlock)
    }

    /// Writes an entire record, rotating first if it would exceed the size limit.
    /// A record longer than a file can continue in later parts at line boundaries.
    pub fn write_record(&mut self, buf: &[u8]) -> io::Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let limit = usize::try_from(self.max_file_bytes).unwrap_or(usize::MAX);
        if buf.len() <= limit {
            return self.write_part(buf);
        }

        let lines = buf.split_inclusive(|&byte| byte == b'\n');
        if lines.clone().any(|line| line.len() > limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "log line exceeds the file size limit",
            ));
        }
        for line in lines {
            self.write_part(line)?;
        }
        Ok(())
    }

    fn write_part(&mut self, buf: &[u8]) -> io::Result<()> {
        let incoming = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        if self.current_size > 0 && self.current_size.saturating_add(incoming) > self.max_file_bytes {
            self.rotate()?;
        }

        if let Err(err) = self.file.write_all(buf) {
            if let Ok(metadata) = self.file.metadata() {
                self.current_size = metadata.len();
            }
            return Err(err);
        }
        self.current_size = self.current_size.saturating_add(incoming);
        Ok(())
    }
}

impl Write for RotatingFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_record(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Shared handle to a [`RotatingFileWriter`] usable as a `tracing-subscriber` `MakeWriter`.
#[derive(Debug, Clone)]
struct SharedRotatingWriter {
    inner: Arc<Mutex<RotatingFileWriter>>,
}

impl SharedRotatingWriter {
    fn new(writer: RotatingFileWriter) -> Self {
        Self {
            inner: Arc::new(Mutex::new(writer)),
        }
    }

    fn flush(&self) -> io::Result<()> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.flush()
    }
}

/// The formatting layer sends one complete event in a single `write_all` call.
struct FileEventWriter<'a>(std::sync::MutexGuard<'a, RotatingFileWriter>);

impl Write for FileEventWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<'a> MakeWriter<'a> for SharedRotatingWriter {
    type Writer = FileEventWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        FileEventWriter(
            self.inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

/// Per-event buffer guard that pushes one formatted log event into [`LogRingBuffer`].
struct RingEventGuard {
    ring: LogRingBuffer,
    buffer: Vec<u8>,
}

impl Write for RingEventGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buffer.is_empty() {
            self.ring.push_chunk(&self.buffer);
            self.buffer.clear();
        }
        Ok(())
    }
}

impl Drop for RingEventGuard {
    fn drop(&mut self) {
        if !self.buffer.is_empty() {
            self.ring.push_chunk(&self.buffer);
            self.buffer.clear();
        }
    }
}

#[derive(Debug, Clone)]
struct RingMakeWriter {
    ring: LogRingBuffer,
}

impl<'a> MakeWriter<'a> for RingMakeWriter {
    type Writer = RingEventGuard;

    fn make_writer(&'a self) -> Self::Writer {
        RingEventGuard {
            ring: self.ring.clone(),
            buffer: Vec::with_capacity(256),
        }
    }
}

/// Where the `cs-log` thread writes its lines.
trait LogOutput: Send + 'static {
    fn write_line(&mut self, line: &[u8]);
    fn flush(&mut self) -> io::Result<()>;
}

/// The session's log file and the console, owned by the `cs-log` thread.
struct SessionOutput {
    file: Option<RotatingFileWriter>,
    console: bool,
}

impl LogOutput for SessionOutput {
    fn write_line(&mut self, line: &[u8]) {
        // A failed write loses this line only; the writer keeps going (ARCH-120).
        if let Some(file) = &mut self.file {
            let _ = file.write_record(line);
        }
        if self.console {
            let _ = io::stderr().write_all(line);
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = &mut self.file {
            file.flush()?;
        }
        if self.console {
            io::stderr().flush()?;
        }
        Ok(())
    }
}

enum Job {
    Line(Vec<u8>),
    /// Lines dropped while the queue was full, reported where they went missing.
    Dropped(u64),
    Flush(SyncSender<io::Result<()>>),
}

#[derive(Debug, Default)]
struct DropCounts {
    /// Dropped and not yet reported in the log.
    pending: AtomicU64,
    /// Dropped since start, for the statistics (ENG-121).
    total: AtomicU64,
}

/// The bounded queue in front of the `cs-log` thread (ENG-040, ENG-041).
///
/// Sending never waits: when the queue is full the line is dropped and counted, and the next line that finds
/// space is preceded by a warning with the number dropped. Lines keep the order in which they were queued.
#[derive(Debug, Clone)]
pub struct LogQueue {
    sender: SyncSender<Job>,
    drops: Arc<DropCounts>,
    writer: ThreadId,
}

impl LogQueue {
    fn spawn(capacity: usize, mut output: impl LogOutput) -> io::Result<Self> {
        let (sender, receiver): (SyncSender<Job>, Receiver<Job>) = mpsc::sync_channel(capacity.max(1));
        let writer = thread::Builder::new().name("cs-log".to_owned()).spawn(move || {
            for job in receiver {
                match job {
                    Job::Line(line) => output.write_line(&line),
                    Job::Dropped(count) => output.write_line(dropped_line(count).as_bytes()),
                    Job::Flush(done) => {
                        let _ = done.send(output.flush());
                    }
                }
            }
            let _ = output.flush();
        })?;
        Ok(Self {
            sender,
            drops: Arc::default(),
            writer: writer.thread().id(),
        })
    }

    /// Queues one formatted line (or event of several lines) without waiting (ENG-041).
    pub fn send(&self, line: Vec<u8>) {
        if self.drops.pending.load(Ordering::Relaxed) > 0 {
            let count = self.drops.pending.swap(0, Ordering::AcqRel);
            if count > 0 {
                match self.sender.try_send(Job::Dropped(count)) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        self.drops.pending.fetch_add(count, Ordering::AcqRel);
                        return self.drop_line();
                    }
                    Err(TrySendError::Disconnected(_)) => return,
                }
            }
        }
        match self.sender.try_send(Job::Line(line)) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            Err(TrySendError::Full(_)) => self.drop_line(),
        }
    }

    fn drop_line(&self) {
        self.drops.pending.fetch_add(1, Ordering::AcqRel);
        self.drops.total.fetch_add(1, Ordering::Relaxed);
    }

    /// Lines dropped since start because the queue was full (ENG-041, ENG-121).
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.drops.total.load(Ordering::Relaxed)
    }

    /// Waits up to `timeout` until every line queued before the call is written and the outputs are flushed,
    /// reporting lines still counted as dropped first. Only shutdown (ENG-131) and the crash handler (PLAT-061)
    /// wait; on the `cs-log` thread itself this returns at once.
    pub fn flush(&self, timeout: Duration) -> io::Result<()> {
        if thread::current().id() == self.writer {
            return Ok(());
        }
        let deadline = Instant::now() + timeout;
        let count = self.drops.pending.swap(0, Ordering::AcqRel);
        if count > 0
            && let Err(error) = self.push_until(Job::Dropped(count), deadline)
        {
            self.drops.pending.fetch_add(count, Ordering::AcqRel);
            return Err(error);
        }
        let (done, wait) = mpsc::sync_channel(1);
        self.push_until(Job::Flush(done), deadline)?;
        wait.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the log writer did not flush in time"))?
    }

    fn push_until(&self, mut job: Job, deadline: Instant) -> io::Result<()> {
        loop {
            match self.sender.try_send(job) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(back)) if Instant::now() < deadline => {
                    job = back;
                    thread::sleep(Duration::from_millis(1));
                }
                Err(TrySendError::Full(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the log queue stayed full",
                    ));
                }
                Err(TrySendError::Disconnected(_)) => {
                    return Err(io::Error::other("the log writer has stopped"));
                }
            }
        }
    }
}

/// The warning that takes the place of dropped lines (ENG-041), in the SET-073 line format.
fn dropped_line(count: u64) -> String {
    let stamp = utc_stamp().unwrap_or_default();
    format!("{stamp} WARN cs_platform::log the log queue was full: {count} lines dropped\n")
}

/// Formats each event once, keeps it in the crash ring and queues it for `cs-log`.
#[derive(Debug, Clone)]
struct QueueMakeWriter {
    queue: LogQueue,
    ring: Option<LogRingBuffer>,
}

struct QueueEventWriter<'a> {
    target: &'a QueueMakeWriter,
    buffer: Vec<u8>,
}

impl Write for QueueEventWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for QueueEventWriter<'_> {
    fn drop(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        if let Some(ring) = &self.target.ring {
            ring.push_chunk(&self.buffer);
        }
        self.target.queue.send(std::mem::take(&mut self.buffer));
    }
}

impl<'a> MakeWriter<'a> for QueueMakeWriter {
    type Writer = QueueEventWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        QueueEventWriter {
            target: self,
            buffer: Vec::with_capacity(256),
        }
    }
}

/// Warning and error events logged since start, counted as they pass the level filter (ENG-121).
#[derive(Debug, Default)]
struct EventCounts {
    warnings: AtomicU64,
    errors: AtomicU64,
}

/// Counts each warning and error event the subscriber logs.
struct CountLayer(Arc<EventCounts>);

impl<S: Subscriber> Layer<S> for CountLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let counter = match *event.metadata().level() {
            tracing::Level::WARN => &self.0.warnings,
            tracing::Level::ERROR => &self.0.errors,
            _ => return,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// A logger's counts for the statistics (ENG-121's log group).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogCounts {
    /// Warning events logged since start.
    pub warnings: u64,
    /// Error events logged since start.
    pub errors: u64,
    /// Lines the `cs-log` queue dropped because it was full (ENG-041); always 0 without a queue.
    pub dropped: u64,
}

/// Reads a logger's [`LogCounts`] from any thread: a few atomic loads, no lock.
#[derive(Debug, Clone)]
pub struct LogCounters {
    events: Arc<EventCounts>,
    drops: Option<Arc<DropCounts>>,
}

impl LogCounters {
    #[must_use]
    pub fn read(&self) -> LogCounts {
        LogCounts {
            warnings: self.events.warnings.load(Ordering::Relaxed),
            errors: self.events.errors.load(Ordering::Relaxed),
            dropped: self
                .drops
                .as_ref()
                .map_or(0, |drops| drops.total.load(Ordering::Relaxed)),
        }
    }
}

/// The counts of the process-wide logger installed by [`init`] (ENG-121); `None` without one.
#[must_use]
pub fn log_counters() -> Option<LogCounters> {
    GLOBAL_COUNTERS.get().cloned()
}

/// Lines dropped by the process-wide log queue installed by [`init`] (ENG-041); 0 without one.
#[must_use]
pub fn dropped_log_lines() -> u64 {
    GLOBAL_QUEUE.get().map_or(0, LogQueue::dropped)
}

/// Waits up to `timeout` for the process-wide log queue installed by [`init`] to be written, as the crash
/// handler does before the process ends (PLAT-061). Without a queue there is nothing to wait for.
pub fn flush_global_log(timeout: Duration) -> io::Result<()> {
    GLOBAL_QUEUE.get().map_or(Ok(()), |queue| queue.flush(timeout))
}

fn utc_stamp() -> Option<String> {
    OffsetDateTime::now_utc()
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .ok()
}

/// Plain file and crash-ring format (SET-073).
struct SessionEventFormat;

impl<S, N> FormatEvent<S, N> for SessionEventFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        let module = meta.module_path().unwrap_or_else(|| meta.target());
        let stamp = utc_stamp().ok_or(fmt::Error)?;
        let mut record = format!("{stamp} {} {module} ", meta.level());
        ctx.format_fields(Writer::new(&mut record), event)?;

        for (index, line) in record.split('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let mut limit = 4096;
            if index != 0 {
                writer.write_str("    ")?;
                limit -= 4;
            }
            let end = line.floor_char_boundary(limit.min(line.len()));
            writeln!(writer, "{}", line.get(..end).ok_or(fmt::Error)?)?;
        }
        Ok(())
    }
}

/// Handle returned by [`init`] and [`build_subscriber`].
///
/// Flushes the log file when dropped (with the `cs-log` queue, waiting at most [`SHUTDOWN_FLUSH_TIMEOUT`],
/// ENG-131) and provides access to the in-memory ring buffer.
#[derive(Debug)]
pub struct LogGuard {
    started: OffsetDateTime,
    ring_buffer: LogRingBuffer,
    file_writer: Option<SharedRotatingWriter>,
    queue: Option<LogQueue>,
    events: Arc<EventCounts>,
}

impl LogGuard {
    /// Records the program's startup metadata (SET-073).
    pub fn log_startup(&self, program: &str, version: &str, developer: bool, realm: Option<&str>) {
        tracing::info!(
            program,
            version,
            build_id = option_env!("CS_BUILD_ID").unwrap_or("unknown"),
            target = env!("CS_PLATFORM_BUILD_TARGET"),
            developer,
            os = %crate::crash::describe_os(),
            local_offset = %self.started.offset(),
            realm = realm.unwrap_or("none"),
            "session started"
        );
    }

    /// Returns a cloned handle to the in-memory log ring buffer.
    #[must_use]
    pub fn ring_buffer(&self) -> LogRingBuffer {
        self.ring_buffer.clone()
    }

    /// Returns a snapshot of recent formatted log lines from this guard's ring buffer.
    #[must_use]
    pub fn recent_lines(&self) -> Vec<String> {
        self.ring_buffer.snapshot()
    }

    /// Lines the `cs-log` queue dropped because it was full (ENG-041); 0 without a queue.
    #[must_use]
    pub fn dropped_lines(&self) -> u64 {
        self.queue.as_ref().map_or(0, LogQueue::dropped)
    }

    /// The warnings and errors this guard's subscriber has logged and the lines its queue dropped (ENG-121).
    #[must_use]
    pub fn counters(&self) -> LogCounters {
        LogCounters {
            events: Arc::clone(&self.events),
            drops: self.queue.as_ref().map(|queue| Arc::clone(&queue.drops)),
        }
    }

    /// Writes out everything logged so far: flushes the rotating log file, or waits (at most
    /// [`SHUTDOWN_FLUSH_TIMEOUT`]) for the `cs-log` thread to write its queue.
    pub fn flush(&self) -> io::Result<()> {
        if let Some(ref writer) = self.file_writer {
            writer.flush()?;
        }
        if let Some(queue) = &self.queue {
            queue.flush(SHUTDOWN_FLUSH_TIMEOUT)?;
        }
        Ok(())
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

/// Builds a configured `tracing` subscriber and its [`LogGuard`] without installing it globally.
///
/// Useful for tests that run multiple isolated logging configurations via
/// [`tracing::subscriber::with_default`].
pub fn build_subscriber(
    settings: &LogSettings,
) -> Result<(impl tracing::Subscriber + Send + Sync, LogGuard), LogError> {
    let env_filter = build_env_filter(&settings.level, settings.filter.as_deref())?;

    let started = local_start_time();
    let file = match &settings.file_dir {
        Some(dir) => Some(RotatingFileWriter::new_at(
            dir,
            &settings.file_prefix,
            settings.max_file_bytes,
            settings.max_files,
            started,
        )?),
        None => None,
    };

    let ring_buffer = LogRingBuffer::new(settings.ring_buffer_lines);
    let keep_ring = settings.ring_buffer_lines > 0;

    // ENG-041: with a queue, each event is formatted once on its thread; `cs-log` writes the file and console.
    let (queue, file_writer) = if settings.queue_lines > 0 && (file.is_some() || settings.console) {
        let output = SessionOutput {
            file,
            console: settings.console,
        };
        (Some(LogQueue::spawn(settings.queue_lines, output)?), None)
    } else {
        (None, file.map(SharedRotatingWriter::new))
    };
    let direct = queue.is_none();

    let console_layer = (direct && settings.console).then(|| {
        tracing_subscriber::fmt::layer()
            .with_writer(io::stderr)
            .with_ansi(false)
    });

    let file_layer = file_writer.clone().map(|writer| {
        tracing_subscriber::fmt::layer()
            .event_format(SessionEventFormat)
            .with_writer(writer)
            .with_ansi(false)
    });

    let ring_layer = (direct && keep_ring).then(|| {
        tracing_subscriber::fmt::layer()
            .event_format(SessionEventFormat)
            .with_writer(RingMakeWriter {
                ring: ring_buffer.clone(),
            })
            .with_ansi(false)
    });

    let queue_layer = queue.clone().map(|queue| {
        tracing_subscriber::fmt::layer()
            .event_format(SessionEventFormat)
            .with_writer(QueueMakeWriter {
                queue,
                ring: keep_ring.then(|| ring_buffer.clone()),
            })
            .with_ansi(false)
    });

    // ENG-121: after the filter, so only events that are logged count.
    let events = Arc::<EventCounts>::default();
    let subscriber = tracing_subscriber::registry()
        .with(env_filter)
        .with(CountLayer(Arc::clone(&events)))
        .with(console_layer)
        .with(file_layer)
        .with(ring_layer)
        .with(queue_layer);

    let guard = LogGuard {
        started,
        ring_buffer,
        file_writer,
        queue,
        events,
    };

    Ok((subscriber, guard))
}

/// Initializes the process-wide `tracing` subscriber according to `settings`
/// (ARCH-120, PLAT-060).
///
/// Also registers the in-memory ring buffer globally so [`recent_log_lines`] and
/// `cs_platform::crash` automatically include recent formatted log lines in crash reports, the `cs-log`
/// queue, if any, so the crash handler can flush it ([`flush_global_log`]), and the counts the statistics read
/// ([`log_counters`]).
pub fn init(settings: LogSettings) -> Result<LogGuard, LogError> {
    let (subscriber, guard) = build_subscriber(&settings)?;
    tracing::subscriber::set_global_default(subscriber).map_err(|_| LogError::AlreadyInitialized)?;

    let mut slot = global_ring_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *slot = Some(guard.ring_buffer());
    if let Some(queue) = &guard.queue {
        let _ = GLOBAL_QUEUE.set(queue.clone());
    }
    let _ = GLOBAL_COUNTERS.set(guard.counters());

    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// Records what `cs-log` writes; optionally holds the first line until released, or writes slowly.
    #[derive(Default)]
    struct Recorder {
        lines: Arc<Mutex<Vec<String>>>,
        hold: Option<(mpsc::Sender<()>, Receiver<()>)>,
        delay: Duration,
    }

    impl LogOutput for Recorder {
        fn write_line(&mut self, line: &[u8]) {
            if let Some((entered, release)) = self.hold.take() {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            thread::sleep(self.delay);
            let text = String::from_utf8_lossy(line);
            self.lines.lock().unwrap().push(text.trim_end().to_owned());
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn written(lines: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
        lines.lock().unwrap().clone()
    }

    /// ENG-041: lines reach the `cs-log` thread in the order they were queued, each thread's in its own order.
    #[test]
    fn eng_041_queued_lines_are_written_in_order() {
        let recorder = Recorder::default();
        let lines = Arc::clone(&recorder.lines);
        let queue = LogQueue::spawn(1_024, recorder).unwrap();
        for index in 0..300 {
            queue.send(format!("main {index}\n").into_bytes());
        }
        thread::scope(|scope| {
            for writer in 0..3 {
                let queue = queue.clone();
                scope.spawn(move || {
                    for index in 0..200 {
                        queue.send(format!("thread{writer} {index}\n").into_bytes());
                    }
                });
            }
        });
        queue.flush(WAIT).unwrap();

        let lines = written(&lines);
        assert_eq!(lines.len(), 900);
        let expected: Vec<String> = (0..300).map(|index| format!("main {index}")).collect();
        assert_eq!(lines.get(..300), Some(expected.as_slice()));
        for writer in 0..3 {
            let prefix = format!("thread{writer} ");
            let order: Vec<usize> = lines
                .iter()
                .filter_map(|line| line.strip_prefix(&prefix)?.parse().ok())
                .collect();
            assert_eq!(order, (0..200).collect::<Vec<_>>(), "thread {writer}");
        }
        assert_eq!(queue.dropped(), 0);
    }

    /// ENG-041, T-ENG-06: a full queue drops new lines without making the sender wait, and the number dropped is
    /// logged, in place, once space returns.
    #[test]
    fn eng_041_a_full_queue_drops_new_lines_and_reports_how_many() {
        let (entered, held) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let recorder = Recorder {
            hold: Some((entered, released)),
            ..Recorder::default()
        };
        let lines = Arc::clone(&recorder.lines);
        let queue = LogQueue::spawn(4, recorder).unwrap();
        queue.send(b"line 0\n".to_vec());
        held.recv_timeout(WAIT).unwrap();

        // The writer is stuck on line 0: four lines fill the queue and five more are dropped, without waiting.
        let (done, sent) = mpsc::channel();
        let sender = queue.clone();
        thread::spawn(move || {
            for index in 1..10 {
                sender.send(format!("line {index}\n").into_bytes());
            }
            done.send(()).unwrap();
        });
        sent.recv_timeout(WAIT)
            .expect("a full log queue made its sender wait");
        assert_eq!(queue.dropped(), 5);

        release.send(()).unwrap();
        let deadline = Instant::now() + WAIT;
        while written(&lines).len() < 5 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        queue.send(b"line 10\n".to_vec());
        queue.flush(WAIT).unwrap();

        let lines = written(&lines);
        assert_eq!(lines.len(), 7, "{lines:?}");
        assert_eq!(
            lines.get(..5),
            Some(
                ["line 0", "line 1", "line 2", "line 3", "line 4"]
                    .map(str::to_owned)
                    .as_slice()
            )
        );
        let warning = lines.get(5).unwrap();
        assert!(
            warning.contains(" WARN cs_platform::log ") && warning.ends_with("5 lines dropped"),
            "{warning}"
        );
        assert_eq!(lines.get(6).map(String::as_str), Some("line 10"));
        assert_eq!(queue.dropped(), 5);
    }

    /// ENG-041: drops still counted when the program ends are reported by the shutdown flush.
    #[test]
    fn eng_041_the_shutdown_flush_reports_drops_not_yet_logged() {
        let (entered, held) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let recorder = Recorder {
            hold: Some((entered, released)),
            ..Recorder::default()
        };
        let lines = Arc::clone(&recorder.lines);
        let queue = LogQueue::spawn(1, recorder).unwrap();
        queue.send(b"line 0\n".to_vec());
        held.recv_timeout(WAIT).unwrap();
        for index in 1..4 {
            queue.send(format!("line {index}\n").into_bytes());
        }
        release.send(()).unwrap();
        queue.flush(WAIT).unwrap();

        let lines = written(&lines);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines.get(2).unwrap().ends_with("2 lines dropped"), "{lines:?}");
        assert_eq!(queue.dropped(), 2);
    }

    /// ENG-121: the counters read the warning and error events logged, after the level filter, and the lines the
    /// queue dropped.
    #[test]
    fn eng_121_warnings_errors_and_dropped_lines_are_counted() {
        const QUIET: &str = "cs_platform::log::tests::quiet";
        let settings = LogSettings {
            console: false,
            filter: Some(format!("{QUIET}=error")),
            ..LogSettings::default()
        };
        let (subscriber, guard) = build_subscriber(&settings).unwrap();
        let counters = guard.counters();
        assert_eq!(counters.read(), LogCounts::default());
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("not counted");
            tracing::warn!("first warning");
            tracing::warn!("second warning");
            tracing::error!("first error");
            tracing::warn!(target: QUIET, "filtered out, not counted");
            tracing::error!(target: QUIET, "second error");
        });
        assert_eq!(
            counters.read(),
            LogCounts {
                warnings: 2,
                errors: 2,
                dropped: 0
            }
        );

        // A queue that is full drops lines; the counters read them as the queue counts them.
        let (entered, held) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let recorder = Recorder {
            hold: Some((entered, wait)),
            ..Recorder::default()
        };
        let queue = LogQueue::spawn(1, recorder).unwrap();
        let guard = LogGuard {
            started: OffsetDateTime::now_utc(),
            ring_buffer: LogRingBuffer::new(0),
            file_writer: None,
            queue: Some(queue.clone()),
            events: Arc::default(),
        };
        queue.send(b"line 0\n".to_vec());
        held.recv_timeout(WAIT).unwrap();
        for index in 1..5 {
            queue.send(format!("line {index}\n").into_bytes());
        }
        assert_eq!(guard.counters().read().dropped, 3);
        release.send(()).unwrap();
    }

    /// ENG-131: dropping the guard at quit waits until `cs-log` has written every queued line.
    #[test]
    fn eng_131_dropping_the_log_guard_writes_every_queued_line() {
        let recorder = Recorder {
            delay: Duration::from_millis(2),
            ..Recorder::default()
        };
        let lines = Arc::clone(&recorder.lines);
        let queue = LogQueue::spawn(256, recorder).unwrap();
        let guard = LogGuard {
            started: OffsetDateTime::now_utc(),
            ring_buffer: LogRingBuffer::new(0),
            file_writer: None,
            queue: Some(queue.clone()),
            events: Arc::default(),
        };
        for index in 0..100 {
            queue.send(format!("line {index}\n").into_bytes());
        }
        drop(guard);
        let lines = written(&lines);
        assert_eq!(lines.len(), 100);
        assert_eq!(lines.last().map(String::as_str), Some("line 99"));
    }

    /// ENG-040, ENG-041, SET-073: with a queue, events reach the log file through `cs-log` in order, in the
    /// SET-073 line format, and stay in the crash ring.
    #[test]
    fn eng_041_events_reach_the_log_file_through_cs_log() {
        let dir = tempfile::tempdir().unwrap();
        let settings = LogSettings {
            console: false,
            file_dir: Some(dir.path().to_path_buf()),
            file_prefix: "client".to_owned(),
            queue_lines: 256,
            ..LogSettings::default()
        };
        let (subscriber, guard) = build_subscriber(&settings).unwrap();
        assert!(guard.queue.is_some() && guard.file_writer.is_none());
        tracing::subscriber::with_default(subscriber, || {
            for index in 0..50 {
                tracing::info!(index, "queued event");
            }
            tracing::error!("last event");
        });
        guard.flush().unwrap();

        let path = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "log"))
            .unwrap();
        let text = fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 51, "{text}");
        for (index, line) in lines.iter().take(50).enumerate() {
            assert!(
                line.ends_with(&format!(
                    " INFO cs_platform::log::tests queued event index={index}"
                )),
                "{line}"
            );
        }
        assert!(
            lines
                .last()
                .unwrap()
                .ends_with(" ERROR cs_platform::log::tests last event")
        );
        assert_eq!(guard.recent_lines().len(), 51);
        assert_eq!(guard.dropped_lines(), 0);
    }

    /// PLAT-060: a child process started while a part is active keeps a copy of the part's lock until it execs.
    /// Rotation still prunes the parts this writer created, so retention never keeps an extra file; a part locked
    /// by another writer is still kept.
    #[test]
    fn plat_060_rotation_prunes_its_own_parts_while_copies_of_their_locks_are_held() {
        let dir = tempfile::tempdir().unwrap();
        let names = || -> Vec<String> {
            let mut names: Vec<String> = existing_logs(dir.path(), "child")
                .unwrap()
                .into_iter()
                .map(|log| log.path.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let started = OffsetDateTime::from_unix_timestamp(1_796_000_000).unwrap();
        let mut writer = RotatingFileWriter::new_at(dir.path(), "child", 4, 2, started).unwrap();
        let stem = writer.stem.clone();
        writer.write_record(b"abcd").unwrap();
        // Copies of every part's lock, as children started while each part was active and not yet exec'd hold.
        let mut inherited = Vec::new();
        for part in 2..=5 {
            inherited.push(writer.active_lock.try_clone().unwrap());
            // The part is full: the next record rotates.
            writer.write_record(b"efgh").unwrap();
            assert_eq!(writer.part, part);
            assert!(names().len() <= 2, "part {part}: {:?}", names());
        }
        assert_eq!(names(), [format!("{stem}-4.log"), format!("{stem}-5.log")]);
        assert_eq!(writer.owned.len(), 2);

        // An earlier writer's live part, its lock held by that writer, is still kept.
        let earlier = OffsetDateTime::from_unix_timestamp(1_795_000_000).unwrap();
        let other = RotatingFileWriter::new_at(dir.path(), "child", 4, 2, earlier).unwrap();
        writer.write_record(b"ijkl").unwrap();
        assert!(other.active_path().exists(), "{:?}", names());
        drop((other, inherited));
    }
}
