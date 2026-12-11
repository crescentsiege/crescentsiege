//! The server's log: two bounded queues in front of one writer thread (SRV-010, ARCH-120,
//! ARCH-123, Q-1682).
//!
//! Every thread formats its own lines (the SET-073 format of `cs_platform::log`) and hands them
//! to the `cs-log` thread, which writes the rotating log file and standard error in the order
//! the lines were queued. No zone, connection or storage task writes a log file itself.
//!
//! - **Ordinary lines** take a place in a queue of `[log] queue_lines`. When it is full the line
//!   is dropped and counted, and the next line that finds a place is preceded by a warning with
//!   the number dropped.
//! - **Audit lines** take a place in a queue of their own, `[log] audit_queue_lines`. When it is
//!   full the thread that logs waits for a place, so an audit line is never dropped. An audit
//!   line is an event whose `event` field names a GM, account, character or operator command
//!   ([`is_audit_event`]).
//! - **Audit files** (OPS-033). Audit lines are also written to files of their own,
//!   `<file_prefix>-audit-<start>.log`, shared by the server and the administrative commands.
//!   Each part ends at the same `max_file_mib` as the ordinary log's, but no count bounds them:
//!   a file goes only when it has had no line for `[log] audit_days` ([`prune_audit_files`], at
//!   start-up and in the daily maintenance). Ordinary rotation never reaches them, since their
//!   prefix is not the ordinary log's (`parse_log_file_name`), so however much ordinary logging
//!   there is, an audit line stays for at least `audit_days`.
//!
//! `cs_platform::log` has one queue that only drops, so the server builds its own subscriber on
//! the platform's [`RotatingFileWriter`].

use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant, SystemTime};

use cs_platform::log::{LogError, LogSettings, RotatingFileWriter, SHUTDOWN_FLUSH_TIMEOUT};
use time::OffsetDateTime;
use time::macros::format_description;
use tracing::field::{Field, Visit};
use tracing::{Event, Metadata, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

/// The `event` values of GM commands (GM-003) and of the summary line of an offline clan or
/// mail command; account and character commands use `account_…` and `character_…`, and status
/// socket commands `ops_command`.
pub const GM_COMMAND_EVENT: &str = "gm_command";
/// See [`GM_COMMAND_EVENT`].
pub const ADMIN_COMMAND_EVENT: &str = "admin_command";

/// Whether an event whose `event` field is `event` is an audit line: a GM command
/// (`gm_command`, GM-003), an account change (`account_…`, ACC-006 to ACC-008), an
/// administrative character change (`character_…`, SRV-002), a status socket command
/// (`ops_command`, SRV-031), an offline clan or mail command (`admin_command`) or a report's
/// filing, vote, cancel or close (`report_…`, GM-011).
#[must_use]
pub fn is_audit_event(event: &str) -> bool {
    matches!(event, GM_COMMAND_EVENT | ADMIN_COMMAND_EVENT | "ops_command")
        || event.starts_with("account_")
        || event.starts_with("character_")
        || event.starts_with("report_")
}

/// The process's log, as [`init`] installed it; for the status line.
static GLOBAL: OnceLock<Arc<Shared>> = OnceLock::new();

/// Ordinary lines the process's log has dropped since start because their queue was full; 0
/// before [`init`] (SRV-030).
#[must_use]
pub fn dropped_log_lines() -> u64 {
    GLOBAL
        .get()
        .map_or(0, |shared| shared.dropped.load(Ordering::Relaxed))
}

/// The audit log of a process (OPS-033, Q-1682): its queue and, with a log directory, its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditSettings {
    /// Audit lines waiting for the writer (`[log] audit_queue_lines`); a full queue makes the
    /// logging thread wait.
    pub queue_lines: usize,
    /// Where audit lines are also written; `None` without `[log] dir`.
    pub files: Option<AuditFiles>,
}

impl AuditSettings {
    /// An audit queue of `queue_lines` lines and no audit files.
    #[must_use]
    pub const fn queue_only(queue_lines: usize) -> Self {
        Self {
            queue_lines,
            files: None,
        }
    }
}

/// The audit files of OPS-033: `<prefix>-<start>.log` parts in `dir`, each at most
/// `max_file_bytes`, kept until they have had no line for `days` days, whatever their number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFiles {
    pub dir: PathBuf,
    /// `[log] file_prefix` and `-audit`.
    pub prefix: String,
    /// `[log] max_file_mib` in bytes: where a part ends.
    pub max_file_bytes: u64,
    /// `[log] audit_days`.
    pub days: u32,
}

/// Deletes the audit files of `files` that have had no line for more than `files.days` days
/// at `now`, judged by their modification time (OPS-033), and returns how many it deleted. A
/// file still open in a process (its lock held) is never deleted, and neither is any other
/// file in the directory: only names of the form `<prefix>-<yyyymmdd>-<hhmmss>[-<part>].log`.
/// It holds the prefix's retention lock meanwhile, as the writers do while they rotate.
pub fn prune_audit_files(files: &AuditFiles, now: SystemTime) -> io::Result<usize> {
    let keep = Duration::from_secs(u64::from(files.days).saturating_mul(86_400));
    let Some(cutoff) = now.checked_sub(keep) else {
        return Ok(0);
    };
    let retention = match lock_file(
        &files.dir.join(format!(".{}.log-retention.lock", files.prefix)),
        true,
    ) {
        Ok(lock) => lock,
        // No directory yet: nothing to prune.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    };
    retention.lock()?;
    let mut deleted = 0;
    for entry in fs::read_dir(&files.dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if cs_platform::log::parse_log_file_name(&files.prefix, name).is_none() {
            continue;
        }
        let meta = entry.metadata()?;
        if !meta.is_file() || meta.modified()? >= cutoff {
            continue;
        }
        let lock_path = files.dir.join(format!(".{name}.lock"));
        match lock_file(&lock_path, false) {
            Ok(lock) => match lock.try_lock() {
                // A process still writes it.
                Err(fs::TryLockError::WouldBlock) => continue,
                Err(fs::TryLockError::Error(err)) => return Err(err),
                Ok(()) => drop(lock),
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        for path in [entry.path(), lock_path] {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        deleted += 1;
    }
    retention.unlock()?;
    Ok(deleted)
}

fn lock_file(path: &Path, create: bool) -> io::Result<fs::File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(path)
}

/// Where the `cs-log` thread writes.
trait Output: Send + 'static {
    fn write_line(&mut self, line: &[u8], audit: bool);
    fn flush(&mut self) -> io::Result<()>;
}

/// The audit files of a session, opened at its first audit line, so a process that logs none
/// (most administrative commands) leaves no empty file behind.
struct AuditOutput {
    files: AuditFiles,
    writer: Option<RotatingFileWriter>,
    /// The error of the last failed open, reported once in the ordinary log.
    failed: bool,
}

impl AuditOutput {
    /// Writes an audit line to the audit files; an error to report in the ordinary log, once.
    fn write(&mut self, line: &[u8]) -> Option<String> {
        if self.writer.is_none() {
            // The count bound never applies: only `prune_audit_files` deletes audit files.
            match RotatingFileWriter::new(
                &self.files.dir,
                &self.files.prefix,
                self.files.max_file_bytes,
                usize::MAX,
            ) {
                Ok(writer) => {
                    self.writer = Some(writer);
                    self.failed = false;
                }
                Err(error) => {
                    let first = !self.failed;
                    self.failed = true;
                    return first.then(|| format!("the audit file could not be opened: {error}"));
                }
            }
        }
        let writer = self.writer.as_mut()?;
        writer
            .write_record(line)
            .err()
            .map(|error| format!("an audit line could not be written to its file: {error}"))
    }
}

/// The session's log file, its audit files and standard error.
struct SessionOutput {
    file: Option<RotatingFileWriter>,
    audit: Option<AuditOutput>,
    console: bool,
}

impl SessionOutput {
    fn write_ordinary(&mut self, line: &[u8]) {
        // A failed write loses this line only; the writer keeps going (ARCH-120).
        if let Some(file) = &mut self.file {
            let _ = file.write_record(line);
        }
        if self.console {
            let _ = io::stderr().write_all(line);
        }
    }
}

impl Output for SessionOutput {
    fn write_line(&mut self, line: &[u8], audit: bool) {
        self.write_ordinary(line);
        if audit && let Some(problem) = self.audit.as_mut().and_then(|files| files.write(line)) {
            self.write_ordinary(warning_line(&problem).as_bytes());
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = &mut self.file {
            file.flush()?;
        }
        if let Some(writer) = self.audit.as_mut().and_then(|audit| audit.writer.as_mut()) {
            writer.flush()?;
        }
        if self.console {
            io::stderr().flush()?;
        }
        Ok(())
    }
}

enum Job {
    Line {
        line: Vec<u8>,
        audit: bool,
    },
    /// Ordinary lines dropped while their queue was full, reported where they went missing.
    Dropped(u64),
    Flush(SyncSender<io::Result<()>>),
}

#[derive(Default)]
struct State {
    /// Both queues' lines, in the order they were queued.
    jobs: VecDeque<Job>,
    /// Ordinary and audit lines in `jobs`.
    ordinary: usize,
    audit: usize,
    /// Dropped and not yet reported in the log.
    pending_dropped: u64,
    /// Threads waiting for a place in the audit queue.
    audit_waiting: usize,
    /// The writer has stopped (its guard was dropped): nothing waits for it any more.
    stopped: bool,
}

struct Shared {
    state: Mutex<State>,
    /// A job was queued, or the writer should stop.
    ready: Condvar,
    /// An audit line was written, or the writer stopped.
    space: Condvar,
    ordinary_lines: usize,
    audit_lines: usize,
    /// Ordinary lines dropped since start (SRV-030).
    dropped: AtomicU64,
    writer: OnceLock<ThreadId>,
    /// GM-003 (Q-1700): the fields naming the OS user that every audit line of an
    /// administrative command process ends with.
    operator: OnceLock<String>,
}

impl Shared {
    fn new(ordinary_lines: usize, audit_lines: usize) -> Self {
        Self {
            state: Mutex::default(),
            ready: Condvar::new(),
            space: Condvar::new(),
            ordinary_lines: ordinary_lines.max(1),
            audit_lines: audit_lines.max(1),
            dropped: AtomicU64::new(0),
            writer: OnceLock::new(),
            operator: OnceLock::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn on_writer(&self) -> bool {
        self.writer.get() == Some(&thread::current().id())
    }

    fn report_dropped(state: &mut State) {
        let count = std::mem::take(&mut state.pending_dropped);
        if count > 0 {
            state.jobs.push_back(Job::Dropped(count));
        }
    }

    /// Queues an ordinary line without waiting; a full queue drops and counts it.
    fn push_ordinary(&self, line: Vec<u8>) {
        let mut state = self.lock();
        if state.ordinary >= self.ordinary_lines {
            state.pending_dropped = state.pending_dropped.saturating_add(1);
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        Self::report_dropped(&mut state);
        state.jobs.push_back(Job::Line { line, audit: false });
        state.ordinary += 1;
        drop(state);
        self.ready.notify_one();
    }

    /// Queues an audit line, waiting while the audit queue is full (Q-1682).
    fn push_audit(&self, line: Vec<u8>) {
        // The writer cannot wait for itself.
        let on_writer = self.on_writer();
        let mut state = self.lock();
        while state.audit >= self.audit_lines && !state.stopped && !on_writer {
            state.audit_waiting += 1;
            state = self.space.wait(state).unwrap_or_else(PoisonError::into_inner);
            state.audit_waiting -= 1;
        }
        if state.stopped {
            return;
        }
        Self::report_dropped(&mut state);
        state.jobs.push_back(Job::Line { line, audit: true });
        state.audit += 1;
        drop(state);
        self.ready.notify_one();
    }

    /// The `cs-log` thread: writes each job in order until stopped with nothing left.
    fn write_all(&self, mut output: impl Output) {
        loop {
            let mut state = self.lock();
            let job = loop {
                if let Some(job) = state.jobs.pop_front() {
                    break job;
                }
                if state.stopped {
                    drop(state);
                    let _ = output.flush();
                    return;
                }
                state = self.ready.wait(state).unwrap_or_else(PoisonError::into_inner);
            };
            match &job {
                Job::Line { audit: false, .. } => state.ordinary -= 1,
                Job::Line { audit: true, .. } => state.audit -= 1,
                Job::Dropped(_) | Job::Flush(_) => {}
            }
            drop(state);
            match job {
                Job::Line { line, audit } => {
                    output.write_line(&line, audit);
                    if audit {
                        self.space.notify_all();
                    }
                }
                Job::Dropped(count) => output.write_line(dropped_line(count).as_bytes(), false),
                Job::Flush(done) => {
                    let _ = done.send(output.flush());
                }
            }
        }
    }

    /// Waits up to `timeout` until every line queued before the call is written and the
    /// outputs flushed, reporting dropped lines first. On the writer it returns at once.
    fn flush(&self, timeout: Duration) -> io::Result<()> {
        if self.on_writer() {
            return Ok(());
        }
        let (done, wait) = mpsc::sync_channel(1);
        {
            let mut state = self.lock();
            if state.stopped {
                return Err(io::Error::other("the log writer has stopped"));
            }
            Self::report_dropped(&mut state);
            state.jobs.push_back(Job::Flush(done));
        }
        self.ready.notify_one();
        wait.recv_timeout(timeout)
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the log writer did not flush in time"))?
    }

    fn stop(&self) {
        self.lock().stopped = true;
        self.ready.notify_all();
        self.space.notify_all();
    }
}

fn utc_stamp() -> String {
    OffsetDateTime::now_utc()
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .unwrap_or_default()
}

/// The warning that takes the place of dropped lines, in the SET-073 line format.
fn dropped_line(count: u64) -> String {
    warning_line(&format!("the log queue was full: {count} lines dropped"))
}

/// A warning of the writer itself, in the SET-073 line format.
fn warning_line(text: &str) -> String {
    format!("{} WARN {} {text}\n", utc_stamp(), module_path!())
}

/// An event's fields as `tracing-subscriber`'s default formatter writes them: the message, then
/// `name=value` for each other field, space-separated, in the order they were recorded; and the
/// `event` field's value.
#[derive(Default)]
struct Fields {
    text: String,
    event: Option<String>,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "event" {
            self.event = Some(value.to_owned());
        }
        if field.name() == "message" {
            self.record_debug(field, &format_args!("{value}"));
        } else {
            self.record_debug(field, &value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let name = field.name();
        if name.starts_with("log.") {
            return;
        }
        if !self.text.is_empty() {
            self.text.push(' ');
        }
        let _ = match name {
            "message" => write!(self.text, "{value:?}"),
            name => write!(self.text, "{}={value:?}", name.strip_prefix("r#").unwrap_or(name)),
        };
    }
}

/// One event in the SET-073 format: `<UTC time> <LEVEL> <module> <fields>`, each further line
/// of a multi-line event indented by four spaces, every line cut at 4,096 bytes.
fn format_event(meta: &Metadata<'_>, fields: &str) -> Vec<u8> {
    let module = meta.module_path().unwrap_or_else(|| meta.target());
    let record = format!("{} {} {module} {fields}", utc_stamp(), meta.level());
    let mut out = String::with_capacity(record.len() + 1);
    for (index, line) in record.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut limit = 4096;
        if index != 0 {
            out.push_str("    ");
            limit -= 4;
        }
        out.push_str(
            line.get(..line.floor_char_boundary(limit.min(line.len())))
                .unwrap_or_default(),
        );
        out.push('\n');
    }
    out.into_bytes()
}

/// Formats each event on its own thread and queues it as an ordinary or an audit line.
struct QueueLayer(Arc<Shared>);

impl<S: Subscriber> Layer<S> for QueueLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let audit = fields.event.as_deref().is_some_and(is_audit_event);
        if audit && let Some(operator) = self.0.operator.get() {
            fields.text.push(' ');
            fields.text.push_str(operator);
        }
        let line = format_event(event.metadata(), &fields.text);
        if audit {
            self.0.push_audit(line);
        } else {
            self.0.push_ordinary(line);
        }
    }
}

/// The handle of a log built by [`build`] or [`init`]. Dropping it writes out what is queued
/// and stops the writer, which closes the log file and releases its lock (waiting at most
/// [`SHUTDOWN_FLUSH_TIMEOUT`] for both).
pub struct ServerLog {
    shared: Arc<Shared>,
    /// Disconnects once the writer has returned and so closed its output.
    closed: mpsc::Receiver<()>,
}

impl fmt::Debug for ServerLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerLog")
            .field("queue_lines", &self.shared.ordinary_lines)
            .field("audit_queue_lines", &self.shared.audit_lines)
            .field("dropped", &self.dropped_lines())
            .finish()
    }
}

impl ServerLog {
    /// Waits (at most [`SHUTDOWN_FLUSH_TIMEOUT`]) until every line logged so far is written.
    pub fn flush(&self) -> io::Result<()> {
        self.shared.flush(SHUTDOWN_FLUSH_TIMEOUT)
    }

    /// GM-003 (Q-1700): every audit line logged from now on ends with `fields`, which name the
    /// OS user an administrative command runs as (`uid=… user="…"`). Set once; later calls
    /// change nothing.
    pub fn name_operator(&self, fields: String) {
        if !fields.is_empty() {
            let _ = self.shared.operator.set(fields);
        }
    }

    /// Ordinary lines dropped since start because their queue was full.
    #[must_use]
    pub fn dropped_lines(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }
}

impl Drop for ServerLog {
    fn drop(&mut self) {
        let deadline = Instant::now() + SHUTDOWN_FLUSH_TIMEOUT;
        let _ = self.flush();
        self.shared.stop();
        // The writer owns the log file and its lock. A session that starts next in this process
        // finds the file still locked until the writer has closed it, and keeps it past
        // `max_files` as another process's live log (ARCH-120).
        if !self.shared.on_writer() {
            let _ = self
                .closed
                .recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }
}

fn env_filter(level: &str, filter: Option<&str>) -> Result<EnvFilter, LogError> {
    let base = level.trim();
    if base.is_empty() {
        return Err(LogError::InvalidFilter("log level must not be empty".to_owned()));
    }
    let directive = match filter.map(str::trim).filter(|extra| !extra.is_empty()) {
        Some(extra) => format!("{base},{extra}"),
        None => base.to_owned(),
    };
    EnvFilter::try_new(&directive).map_err(|err| LogError::InvalidFilter(err.to_string()))
}

fn start(shared: Arc<Shared>, output: impl Output) -> Result<ServerLog, LogError> {
    let writer = Arc::clone(&shared);
    let (close, closed) = mpsc::channel::<()>();
    let handle = thread::Builder::new().name("cs-log".to_owned()).spawn(move || {
        // `write_all` owns the output, and closes it when it returns.
        writer.write_all(output);
        drop(close);
    })?;
    let _ = shared.writer.set(handle.thread().id());
    Ok(ServerLog { shared, closed })
}

/// Builds the server's subscriber from `settings` (`queue_lines` for ordinary lines) and
/// `audit`, without installing it, and starts its writer. With audit files, those older than
/// `audit_days` are deleted first (OPS-033).
pub fn build(
    settings: &LogSettings,
    audit: &AuditSettings,
) -> Result<(impl Subscriber + Send + Sync + use<>, ServerLog), LogError> {
    let filter = env_filter(&settings.level, settings.filter.as_deref())?;
    let file = settings
        .file_dir
        .as_ref()
        .map(|dir| {
            RotatingFileWriter::new(
                dir,
                &settings.file_prefix,
                settings.max_file_bytes,
                settings.max_files,
            )
        })
        .transpose()?;
    let pruned = audit
        .files
        .as_ref()
        .map(|files| prune_audit_files(files, SystemTime::now()));
    let shared = Arc::new(Shared::new(settings.queue_lines, audit.queue_lines));
    if let Some(Err(error)) = pruned {
        shared.push_ordinary(
            warning_line(&format!("old audit files could not be pruned: {error}")).into_bytes(),
        );
    }
    let log = start(
        Arc::clone(&shared),
        SessionOutput {
            file,
            audit: audit.files.clone().map(|files| AuditOutput {
                files,
                writer: None,
                failed: false,
            }),
            console: settings.console,
        },
    )?;
    let subscriber = tracing_subscriber::registry()
        .with(filter)
        .with(QueueLayer(shared));
    Ok((subscriber, log))
}

/// Builds the server's log ([`build`]) and installs it for the whole process, before anything
/// else starts: the server's tasks keep the subscriber that was current when they were spawned.
pub fn init(settings: &LogSettings, audit: &AuditSettings) -> Result<ServerLog, LogError> {
    let (subscriber, log) = build(settings, audit)?;
    tracing::subscriber::set_global_default(subscriber).map_err(|_| LogError::AlreadyInitialized)?;
    let _ = GLOBAL.set(Arc::clone(&log.shared));
    Ok(log)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{Receiver, Sender};

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// Records what the writer writes; while `gate` is set, each line first waits for a token,
    /// as a log disk that stalls does.
    struct Recorder {
        lines: Arc<Mutex<Vec<String>>>,
        gate: Option<Receiver<()>>,
    }

    impl Output for Recorder {
        fn write_line(&mut self, line: &[u8], _: bool) {
            if let Some(gate) = &self.gate {
                let _ = gate.recv();
            }
            self.lines
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(line).trim_end().to_owned());
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A log whose writer waits for a token before each line.
    fn stalled(ordinary: usize, audit: usize) -> (ServerLog, Arc<Mutex<Vec<String>>>, Sender<()>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let (tokens, gate) = mpsc::channel();
        let shared = Arc::new(Shared::new(ordinary, audit));
        let log = start(
            shared,
            Recorder {
                lines: Arc::clone(&lines),
                gate: Some(gate),
            },
        )
        .unwrap();
        (log, lines, tokens)
    }

    /// Spins (without a clock) until `done` holds for the log's state.
    fn until(log: &ServerLog, done: impl Fn(&State) -> bool) {
        while !done(&log.shared.lock()) {
            thread::yield_now();
        }
    }

    /// ARCH-120: dropping the log returns once the writer has closed its output, the log file
    /// and its lock, so the next session in the process can apply retention to that file.
    #[test]
    fn arch_120_dropping_the_log_closes_its_file_first() {
        struct Closing(Arc<AtomicBool>);
        impl Output for Closing {
            fn write_line(&mut self, _: &[u8], _: bool) {}

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl Drop for Closing {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let closed = Arc::new(AtomicBool::new(false));
        let log = start(Arc::new(Shared::new(4, 4)), Closing(Arc::clone(&closed))).unwrap();
        log.shared.push_ordinary(b"line\n".to_vec());
        drop(log);
        assert!(closed.load(Ordering::SeqCst), "the writer still held its output");
    }

    /// Q-1682, ARCH-123: GM, account, character and operator commands are audit lines; other
    /// events, logins among them, are ordinary.
    #[test]
    fn q_1682_audit_lines_are_the_command_events() {
        for event in [
            "gm_command",
            "admin_command",
            "ops_command",
            "account_create",
            "account_set_password",
            "account_ban",
            "account_unban",
            "account_set_gm",
            "account_created",
            "character_rename",
            "character_move",
            "character_restore",
            "character_mute",
            "character_release",
            "report_file",
            "report_vote",
            "report_cancel",
            "report_close",
        ] {
            assert!(is_audit_event(event), "{event}");
        }
        for event in [
            "login",
            "logout",
            "login_failure",
            "login_ban",
            "status",
            "shutdown",
            "shutdown_notice",
        ] {
            assert!(!is_audit_event(event), "{event}");
        }
    }

    /// Q-1682: the subscriber queues an event whose `event` field names a command as an audit
    /// line, and every other event as an ordinary one.
    #[test]
    fn q_1682_command_events_go_to_the_audit_queue() {
        let (log, _lines, tokens) = stalled(16, 16);
        let subscriber = tracing_subscriber::registry().with(QueueLayer(Arc::clone(&log.shared)));
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("the writer takes this line and waits");
            until(&log, |state| state.jobs.is_empty());
            tracing::info!(event = "account_ban", account = "Alice", "account banned");
            tracing::info!(
                event = GM_COMMAND_EVENT,
                command = "give",
                ok = true,
                "GM command"
            );
            tracing::info!(event = "ops_command", command = "notice", "status socket command");
            tracing::info!(event = "login", account = "Alice", "login");
            tracing::warn!("an ordinary warning");
        });
        let state = log.shared.lock();
        assert_eq!((state.audit, state.ordinary), (3, 2));
        drop(state);
        for _ in 0..8 {
            tokens.send(()).unwrap();
        }
    }

    /// GM-003 (Q-1700): once an administrative command's log names its operator, each audit
    /// line ends with the OS user's fields, and ordinary lines do not.
    #[test]
    fn gm_003_q_1700_admin_audit_lines_name_the_os_user() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log = start(
            Arc::new(Shared::new(16, 16)),
            Recorder {
                lines: Arc::clone(&lines),
                gate: None,
            },
        )
        .unwrap();
        log.name_operator("uid=1001 user=\"ops\"".into());
        log.name_operator("uid=0 user=\"root\"".into());
        let subscriber = tracing_subscriber::registry().with(QueueLayer(Arc::clone(&log.shared)));
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(event = "account_ban", account = "Alice", "banned account");
            tracing::info!(event = "login", account = "Alice", "login");
        });
        log.flush().unwrap();
        let lines = lines.lock().unwrap().clone();
        let [ban, login] = lines.as_slice() else {
            panic!("two lines expected: {lines:?}");
        };
        assert!(
            ban.ends_with(" banned account event=\"account_ban\" account=\"Alice\" uid=1001 user=\"ops\""),
            "{ban}"
        );
        assert!(
            login.ends_with(" login event=\"login\" account=\"Alice\""),
            "{login}"
        );
    }

    /// Q-1682, SRV-010: while the writer is stalled, a full ordinary queue drops new lines
    /// without waiting and counts them, and a full audit queue makes the logging thread wait;
    /// once the writer goes on, every audit line is written, in order, and the warning says how
    /// many ordinary lines were dropped.
    #[test]
    fn q_1682_a_full_audit_queue_waits_and_drops_nothing_while_ordinary_lines_drop() {
        let (log, lines, tokens) = stalled(4, 2);
        let shared = Arc::clone(&log.shared);
        // The writer takes the first line and waits for its token.
        shared.push_ordinary(b"ordinary 0\n".to_vec());
        until(&log, |state| state.jobs.is_empty());
        for index in 1..=10 {
            shared.push_ordinary(format!("ordinary {index}\n").into_bytes());
        }
        assert_eq!(log.dropped_lines(), 6, "ordinary 5 to 10 are dropped");
        shared.push_audit(b"audit 1\n".to_vec());
        shared.push_audit(b"audit 2\n".to_vec());

        // The third audit line finds its queue full: the logging thread waits.
        let returned = Arc::new(AtomicBool::new(false));
        let logger = {
            let (shared, returned) = (Arc::clone(&shared), Arc::clone(&returned));
            thread::spawn(move || {
                shared.push_audit(b"audit 3\n".to_vec());
                returned.store(true, Ordering::SeqCst);
            })
        };
        until(&log, |state| state.audit_waiting == 1);
        assert!(!returned.load(Ordering::SeqCst), "the audit line did not wait");
        // Ordinary lines still drop meanwhile, and are counted.
        shared.push_ordinary(b"ordinary 11\n".to_vec());
        assert_eq!(log.dropped_lines(), 7);
        assert_eq!(dropped_log_lines(), 0, "this log is not the process's");

        // The writer goes on.
        for _ in 0..32 {
            tokens.send(()).unwrap();
        }
        logger.join().unwrap();
        assert!(returned.load(Ordering::SeqCst));
        shared.push_ordinary(b"ordinary 12\n".to_vec());
        log.shared.flush(WAIT).unwrap();
        let lines = lines.lock().unwrap().clone();
        let audit: Vec<_> = lines
            .iter()
            .filter(|line| line.starts_with("audit"))
            .cloned()
            .collect();
        assert_eq!(audit, ["audit 1", "audit 2", "audit 3"]);
        let ordinary: Vec<_> = lines
            .iter()
            .filter(|line| line.starts_with("ordinary"))
            .cloned()
            .collect();
        assert_eq!(
            ordinary,
            [
                "ordinary 0",
                "ordinary 1",
                "ordinary 2",
                "ordinary 3",
                "ordinary 4",
                "ordinary 12"
            ]
        );
        let reported: u64 = lines
            .iter()
            .filter_map(|line| line.split_once(" WARN cs_server::logging the log queue was full: "))
            .map(|(_, count)| {
                count
                    .strip_suffix(" lines dropped")
                    .unwrap()
                    .parse::<u64>()
                    .unwrap()
            })
            .sum();
        assert_eq!(reported, 7);
        assert_eq!(log.dropped_lines(), 7, "no audit line was dropped");
        drop(log);
    }

    /// ARCH-120, SET-073: the server's lines are the platform logger's, character for character
    /// after the time, ordinary and audit alike; the audit line goes to the audit queue.
    #[test]
    fn arch_120_lines_keep_the_platform_format() {
        let dir = tempfile::tempdir().unwrap();
        let settings = |prefix: &str| LogSettings {
            console: false,
            file_dir: Some(dir.path().to_path_buf()),
            file_prefix: prefix.to_owned(),
            queue_lines: 64,
            ..LogSettings::default()
        };
        let events = || {
            let error = io::Error::other("disk full");
            tracing::info!(
                event = "account_ban",
                account = "Alice",
                ?error,
                r#type = 2,
                "account banned"
            );
            tracing::warn!(%error, ok = false, "status socket task failed");
            tracing::info!("two\nlines");
            tracing::error!(field = "only");
            tracing::info!("{}", "é".repeat(3_000));
        };
        let (subscriber, platform) = cs_platform::log::build_subscriber(&settings("platform")).unwrap();
        tracing::subscriber::with_default(subscriber, events);
        drop(platform);
        let (subscriber, server) = build(&settings("server"), &AuditSettings::queue_only(8)).unwrap();
        tracing::subscriber::with_default(subscriber, events);
        drop(server);

        let read = |prefix: &str| -> Vec<String> {
            let mut text = String::new();
            for entry in fs::read_dir(dir.path()).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_str().unwrap().to_owned();
                if cs_platform::log::parse_log_file_name(prefix, &name).is_some() {
                    text.push_str(&fs::read_to_string(&path).unwrap());
                }
            }
            // Without the time, and with the module of the test that logged them.
            text.lines()
                .map(|line| line.split_once(' ').map_or(line, |(_, rest)| rest).to_owned())
                .collect()
        };
        let platform = read("platform");
        assert_eq!(platform.len(), 6, "{platform:?}");
        assert_eq!(read("server"), platform);
    }

    const DAY: Duration = Duration::from_secs(86_400);

    /// The names in `dir` that are log files of `prefix`, sorted.
    fn logs(dir: &std::path::Path, prefix: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| cs_platform::log::parse_log_file_name(prefix, name).is_some())
            .collect();
        names.sort();
        names
    }

    /// The text of every `prefix` log file in `dir`.
    fn text(dir: &std::path::Path, prefix: &str) -> String {
        logs(dir, prefix)
            .iter()
            .map(|name| fs::read_to_string(dir.join(name)).unwrap())
            .collect()
    }

    fn audit_files(dir: &std::path::Path, days: u32) -> AuditFiles {
        AuditFiles {
            dir: dir.to_path_buf(),
            prefix: "srv-audit".to_owned(),
            max_file_bytes: 200,
            days,
        }
    }

    /// OPS-033 (Q-1698): audit lines go to the ordinary log and also to the `<prefix>-audit`
    /// files, whose parts end at the same size but are never counted: while ordinary logging
    /// rotates through 2 files many times over, every audit line is still in the audit files,
    /// over more parts than `max_files`. An administrative command's process (its ordinary log
    /// under `-admin`) writes its audit lines to the same audit files. A process that logs no
    /// audit line leaves no audit file.
    #[test]
    fn ops_033_audit_lines_get_files_that_ordinary_rotation_never_deletes() {
        // Counts what retention deletes, so it runs alone (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::ops_033_audit_lines_get_files_that_ordinary_rotation_never_deletes"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let settings = |prefix: &str| LogSettings {
            console: false,
            file_dir: Some(dir.path().to_path_buf()),
            file_prefix: prefix.to_owned(),
            max_file_bytes: 300,
            max_files: 2,
            queue_lines: 4_096,
            ..LogSettings::default()
        };
        let audit = AuditSettings {
            queue_lines: 256,
            files: Some(audit_files(dir.path(), 365)),
        };

        // A process with no audit line: no audit file.
        let (_, quiet) = build(&settings("srv"), &audit).unwrap();
        quiet.shared.push_ordinary(b"nothing to audit\n".to_vec());
        drop(quiet);
        assert!(logs(dir.path(), "srv-audit").is_empty());

        let (_, server) = build(&settings("srv"), &audit).unwrap();
        for round in 0..20 {
            server
                .shared
                .push_audit(format!("event=\"gm_command\" round={round}\n").into_bytes());
            for line in 0..10 {
                server.shared.push_ordinary(
                    format!("ordinary round={round} line={line} {}\n", "x".repeat(40)).into_bytes(),
                );
            }
        }
        server.flush().unwrap();
        let (_, admin) = build(&settings("srv-admin"), &audit).unwrap();
        admin
            .shared
            .push_audit(b"event=\"account_ban\" by the admin command\n".to_vec());
        drop(admin);
        drop(server);

        // Ordinary rotation kept its two files; the audit files are all there.
        assert!(
            logs(dir.path(), "srv").len() <= 2,
            "{:?}",
            logs(dir.path(), "srv")
        );
        let parts = logs(dir.path(), "srv-audit");
        assert!(parts.len() > 2, "{parts:?}");
        let audit_text = text(dir.path(), "srv-audit");
        for round in 0..20 {
            assert!(
                audit_text.contains(&format!("event=\"gm_command\" round={round}\n")),
                "{round}"
            );
        }
        assert!(audit_text.contains("event=\"account_ban\" by the admin command"));
        assert!(!audit_text.contains("ordinary"), "{audit_text}");
        // Each part stays within the size bound.
        for part in &parts {
            assert!(
                fs::metadata(dir.path().join(part)).unwrap().len() <= 200,
                "{part}"
            );
        }
        // The ordinary log still has the latest audit line among its own.
        assert!(text(dir.path(), "srv").contains("round=19"));
    }

    /// OPS-033 (Q-1698): at start-up (as the log is built) and in the daily pass, audit files
    /// whose last line is older than `audit_days` are deleted with their lock files. Younger
    /// ones stay, and so do a file another process still has open, the ordinary and admin logs
    /// however old, and anything else in the directory.
    #[test]
    fn ops_033_audit_files_older_than_audit_days_are_pruned() {
        // Counts what retention deletes, so it runs alone (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::ops_033_audit_files_older_than_audit_days_are_pruned"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let aged = |name: &str, days: u64| {
            let path = dir.path().join(name);
            let file = fs::File::create(&path).unwrap();
            file.set_modified(now - DAY * u32::try_from(days).unwrap())
                .unwrap();
            fs::write(dir.path().join(format!(".{name}.lock")), b"").unwrap();
        };
        aged("srv-audit-20250101-000000.log", 400);
        aged("srv-audit-20250101-000000-2.log", 366);
        aged("srv-audit-20250601-000000.log", 364);
        aged("srv-audit-20250701-000000.log", 30);
        aged("srv-audit-20240101-000000.log", 700);
        aged("srv-20240101-000000.log", 700);
        aged("srv-admin-20240101-000000.log", 700);
        aged("notes.txt", 700);
        // A process still writes the 700-day-old file's session.
        let open = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.path().join(".srv-audit-20240101-000000.log.lock"))
            .unwrap();
        open.lock().unwrap();

        let files = audit_files(dir.path(), 365);
        assert_eq!(prune_audit_files(&files, now).unwrap(), 2);
        assert_eq!(
            logs(dir.path(), "srv-audit"),
            [
                "srv-audit-20240101-000000.log",
                "srv-audit-20250601-000000.log",
                "srv-audit-20250701-000000.log",
            ]
        );
        for kept in [
            "srv-20240101-000000.log",
            "srv-admin-20240101-000000.log",
            "notes.txt",
        ] {
            assert!(dir.path().join(kept).exists(), "{kept}");
        }
        assert!(!dir.path().join(".srv-audit-20250101-000000.log.lock").exists());

        // Thirty days on the 364-day-old file goes too; the open one stays while it is open.
        assert_eq!(prune_audit_files(&files, now + DAY * 30).unwrap(), 1);
        drop(open);
        // Building a log prunes at start-up: with `audit_days` 10 the 30-day-old file goes, and
        // the 700-day-old one, now closed, with it.
        let settings = LogSettings {
            console: false,
            file_dir: None,
            ..LogSettings::default()
        };
        let audit = AuditSettings {
            queue_lines: 16,
            files: Some(audit_files(dir.path(), 10)),
        };
        drop(build(&settings, &audit).unwrap().1);
        assert!(logs(dir.path(), "srv-audit").is_empty());
        // A missing directory has nothing to prune.
        assert_eq!(
            prune_audit_files(&audit_files(&dir.path().join("none"), 1), now).unwrap(),
            0
        );
    }
}
