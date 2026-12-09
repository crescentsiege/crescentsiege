//! Local crash report generation, fatal OS handlers, and pending-report tracking
//! (ARCH-122, ARCH-123, PLAT-032, PLAT-033, PLAT-061).
//!
//! Crash reports are written strictly to the local logs folder and are never
//! transmitted over the network (ARCH-122). Reports omit environment variables
//! and rely on [`crate::log::Secret`] so passwords, tickets, and tokens are
//! never recorded (ARCH-123).
//!
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod fatal;
mod modules;

pub use modules::{MODULE_NAMES_SECTION, module_names_section};

use std::backtrace::Backtrace;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use thiserror::Error;
use time::OffsetDateTime;
use time::macros::format_description;

use crate::log::{LogRingBuffer, recent_log_lines};

/// Ledger file inside the logs directory recording crash report filenames already shown
/// to the user. Strictly `[a-z0-9._-]` (PLAT-033) and does not start with `crash-`.
const SHOWN_LEDGER_FILENAME: &str = "shown-reports.txt";
const REPORT_HEADER: &str = "=== Crescent Siege Crash Report ===\n";

/// The value of a report field the program did not know when it crashed (SET-075).
pub const ABSENT: &str = "(absent)";

/// At most this many recent log lines go into a report (SET-075)...
pub const LOG_EXCERPT_LINES: usize = 200;

/// ...and at most this many bytes of them, line breaks included (SET-075).
pub const LOG_EXCERPT_BYTES: usize = 64 * 1024;

/// A report is cut at 1 MiB (SET-075).
const REPORT_MAX_BYTES: usize = 1024 * 1024;

/// How long the panic hook waits for the `cs-log` queue to reach the log file (PLAT-061, ENG-041).
const CRASH_LOG_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

static CONTEXT: CrashContext = CrashContext::new();
static SYSTEM: OnceLock<SystemFacts> = OnceLock::new();
/// When the crash handler was installed, early in start-up (ENG-130): the report's time since start.
static STARTED: OnceLock<Instant> = OnceLock::new();

thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
    /// How many [`PanicsHandled`] scopes are open on this thread.
    static HANDLED: Cell<u32> = const { Cell::new(0) };
}

/// The exit code after a panic's report (PLAT-061, SET-075).
pub const PANIC_EXIT_CODE: i32 = 101;

/// While it lives, a panic on this thread is handled by the code that opened it, not a crash (ENG-049): the panic
/// hook writes no report and does not end the process.
///
/// The panic hook runs before any `catch_unwind` above the panic gets the payload, and nothing tells it whether one
/// will. Code that deliberately catches panics (a pool task, a thread whose panics close a connection) says so by
/// holding one of these around the catching code; scopes nest. It is not `Send`: it marks the thread that opened it.
#[derive(Debug)]
#[must_use = "the scope ends when this is dropped"]
pub struct PanicsHandled {
    _thread: std::marker::PhantomData<*const ()>,
}

impl PanicsHandled {
    /// Opens a scope on the calling thread.
    pub fn enter() -> Self {
        HANDLED.with(|depth| depth.set(depth.get().saturating_add(1)));
        Self {
            _thread: std::marker::PhantomData,
        }
    }
}

impl Drop for PanicsHandled {
    fn drop(&mut self) {
        HANDLED.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// Whether a panic on this thread now would be handled by the code running (a [`PanicsHandled`] scope is open).
#[must_use]
pub fn panics_handled() -> bool {
    HANDLED.with(Cell::get) > 0
}

/// [`std::panic::catch_unwind`] inside a [`PanicsHandled`] scope: a panic in `run` is the caller's to handle, so the
/// panic hook writes no report and does not end the process (ENG-049).
///
/// # Errors
///
/// The panic's payload, when `run` panicked.
pub fn catch_panic<R>(run: impl FnOnce() -> R + std::panic::UnwindSafe) -> std::thread::Result<R> {
    let _handled = PanicsHandled::enter();
    std::panic::catch_unwind(run)
}

/// What only the running program knows, for the crash report (SET-075).
///
/// The program sets each value when it learns or changes it, and the panic hook reads them. The per-frame
/// setters ([`CrashContext::set_frame`], [`CrashContext::set_zone`] and [`CrashContext::set_screen`] when the screen
/// is unchanged) are lock-free stores; the rest take a short lock and are meant for values that change rarely.
/// The per-frame setters expect a single writer, the frame thread.
#[derive(Debug)]
pub struct CrashContext {
    frame: AtomicU64,
    zone: AtomicU32,
    screen_ptr: AtomicUsize,
    screen_len: AtomicUsize,
    fields: Mutex<ContextFields>,
}

/// The values of a [`CrashContext`] that change rarely. `None` is a value not known (yet).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextFields {
    /// Developer mode (ENG-081).
    pub developer: Option<bool>,
    /// The GPU adapter's name.
    pub gpu_adapter: Option<String>,
    /// The graphics backend in use (Vulkan, Metal, DX12, ...).
    pub gpu_backend: Option<String>,
    /// The GPU driver's name and version.
    pub gpu_driver: Option<String>,
    /// The display settings in effect.
    pub display: Option<String>,
    /// The realm ID.
    pub realm: Option<String>,
    /// The content release ID.
    pub release: Option<String>,
    /// The screen (GST-001).
    pub screen: Option<&'static str>,
}

/// A copy of a [`CrashContext`] taken by the panic hook.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrashContextSnapshot {
    /// The rarely changing values.
    pub fields: ContextFields,
    /// The frame number.
    pub frame: Option<u64>,
    /// The zone ID.
    pub zone: Option<u32>,
}

const NO_FRAME: u64 = u64::MAX;
const NO_ZONE: u32 = u32::MAX;

impl CrashContext {
    /// A context with nothing known.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            frame: AtomicU64::new(NO_FRAME),
            zone: AtomicU32::new(NO_ZONE),
            screen_ptr: AtomicUsize::new(0),
            screen_len: AtomicUsize::new(0),
            fields: Mutex::new(ContextFields {
                developer: None,
                gpu_adapter: None,
                gpu_backend: None,
                gpu_driver: None,
                display: None,
                realm: None,
                release: None,
                screen: None,
            }),
        }
    }

    /// Records the number of the frame being run; one relaxed store.
    pub fn set_frame(&self, frame: u64) {
        self.frame.store(frame, Ordering::Relaxed);
    }

    /// Records the zone the player is in, or none; one relaxed store.
    pub fn set_zone(&self, zone: Option<u32>) {
        self.zone.store(zone.unwrap_or(NO_ZONE), Ordering::Relaxed);
    }

    /// Records the current screen's name. Unchanged, it costs two relaxed loads; a change takes the lock.
    pub fn set_screen(&self, screen: &'static str) {
        let ptr = screen.as_ptr() as usize;
        if self.screen_ptr.load(Ordering::Relaxed) == ptr
            && self.screen_len.load(Ordering::Relaxed) == screen.len()
        {
            return;
        }
        self.update(|fields| fields.screen = Some(screen));
        self.screen_ptr.store(ptr, Ordering::Relaxed);
        self.screen_len.store(screen.len(), Ordering::Relaxed);
    }

    /// Records developer mode (ENG-081).
    pub fn set_developer(&self, developer: bool) {
        self.update(|fields| fields.developer = Some(developer));
    }

    /// Records the realm ID, or none.
    pub fn set_realm(&self, realm: Option<String>) {
        self.update(|fields| fields.realm = realm);
    }

    /// Records the content release ID, or none.
    pub fn set_release(&self, release: Option<String>) {
        self.update(|fields| fields.release = release);
    }

    /// Records the display settings in effect.
    pub fn set_display(&self, display: String) {
        self.update(|fields| fields.display = Some(display));
    }

    /// Records the GPU adapter, its backend and its driver; an empty driver string is not known.
    pub fn set_gpu(&self, adapter: String, backend: String, driver: String) {
        self.update(|fields| {
            fields.gpu_adapter = Some(adapter);
            fields.gpu_backend = Some(backend);
            fields.gpu_driver = (!driver.trim().is_empty()).then_some(driver);
        });
    }

    fn update(&self, change: impl FnOnce(&mut ContextFields)) {
        change(
            &mut self
                .fields
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    /// Copies the context. Called from the panic hook, it never waits: when the lock is held (by the panicking
    /// thread itself, perhaps) the rarely changing values read as not known.
    #[must_use]
    pub fn snapshot(&self) -> CrashContextSnapshot {
        let fields = match self.fields.try_lock() {
            Ok(fields) => fields.clone(),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().clone(),
            Err(std::sync::TryLockError::WouldBlock) => ContextFields::default(),
        };
        let frame = self.frame.load(Ordering::Relaxed);
        let zone = self.zone.load(Ordering::Relaxed);
        CrashContextSnapshot {
            fields,
            frame: (frame != NO_FRAME).then_some(frame),
            zone: (zone != NO_ZONE).then_some(zone),
        }
    }
}

impl Default for CrashContext {
    fn default() -> Self {
        Self::new()
    }
}

/// The process-wide context the panic hook reads (SET-075).
#[must_use]
pub fn context() -> &'static CrashContext {
    &CONTEXT
}

/// Sets or updates the GPU adapter description included in future crash reports (ARCH-122).
///
/// Callers typically install the panic hook early at startup and call this once
/// the renderer selects a GPU adapter; [`CrashContext::set_gpu`] also records the backend and driver.
pub fn set_gpu_description(description: impl Into<String>) {
    let description = description.into();
    CONTEXT.update(|fields| fields.gpu_adapter = Some(description));
}

/// Returns the currently stored GPU adapter description, if any.
#[must_use]
pub fn gpu_description() -> Option<String> {
    CONTEXT
        .fields
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .gpu_adapter
        .clone()
}

/// Clears the stored GPU adapter description.
pub fn clear_gpu_description() {
    CONTEXT.update(|fields| fields.gpu_adapter = None);
}

/// The machine, read once when the crash handler is installed (SET-075).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemFacts {
    /// OS name and version.
    pub os: String,
    /// CPU model.
    pub cpu_model: Option<String>,
    /// Logical processors.
    pub logical_processors: Option<usize>,
    /// Physical memory in bytes.
    pub memory_bytes: Option<u64>,
}

impl SystemFacts {
    fn collect() -> Self {
        use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
        let refresh = RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing())
            .with_memory(MemoryRefreshKind::nothing().with_ram());
        let system = System::new_with_specifics(refresh).ok();
        let cpus = system.as_ref().map(System::cpus).unwrap_or_default();
        Self {
            os: describe_os(),
            cpu_model: cpus
                .first()
                .map(|cpu| cpu.brand().trim().to_owned())
                .filter(|brand| !brand.is_empty()),
            logical_processors: std::thread::available_parallelism()
                .ok()
                .map(std::num::NonZeroUsize::get)
                .or_else(|| (!cpus.is_empty()).then_some(cpus.len())),
            memory_bytes: system
                .as_ref()
                .map(System::total_memory)
                .filter(|&bytes| bytes > 0),
        }
    }
}

/// Errors returned when inspecting or updating crash reports on disk.
#[derive(Debug, Error)]
pub enum CrashError {
    /// Filesystem I/O error reading or writing crash report files or the shown ledger.
    #[error("crash report I/O error: {0}")]
    Io(#[from] io::Error),

    /// The supplied report path did not contain a valid parent directory and UTF-8 filename.
    #[error("invalid crash report path: {0}")]
    InvalidReportPath(PathBuf),

    /// The shown-reports ledger file contained invalid UTF-8 (ARCH-110, ARCH-121).
    #[error("shown-reports ledger is not valid UTF-8: {0}")]
    InvalidLedgerUtf8(#[from] std::string::FromUtf8Error),

    /// Could not allocate a unique crash report filename after repeated collisions.
    #[error("failed to allocate unique crash report file in {0}")]
    FilenameCollision(PathBuf),
}

/// Settings for [`install_panic_hook`] (ARCH-122, PLAT-061).
#[derive(Debug, Clone)]
pub struct CrashSettings {
    /// Program name recorded in the crash report (e.g. `"cs-client"`).
    pub program_name: String,
    /// Program version recorded in the crash report (e.g. `env!("CARGO_PKG_VERSION")`).
    pub program_version: String,
    /// Directory where `crash-<local date and time>.txt` files are written.
    pub logs_dir: PathBuf,
    /// Number of recent reports to retain when installing the crash hooks (SET-075).
    pub keep: usize,
    /// Optional initial GPU description; can also be updated later via [`set_gpu_description`].
    pub gpu_description: Option<String>,
    /// Optional explicit log ring buffer; when `None`, uses the global buffer from `log::init`.
    pub ring_buffer: Option<LogRingBuffer>,
    /// Whether to invoke the previously installed panic hook after writing the report.
    pub chain_previous_hook: bool,
}

impl CrashSettings {
    /// Creates crash settings for `program_name` and `program_version` writing into `logs_dir`.
    #[must_use]
    pub fn new(
        program_name: impl Into<String>,
        program_version: impl Into<String>,
        logs_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            program_name: program_name.into(),
            program_version: program_version.into(),
            logs_dir: logs_dir.into(),
            keep: 10,
            gpu_description: None,
            ring_buffer: None,
            chain_previous_hook: true,
        }
    }
}

/// Structured input used to format a crash report (SET-075).
#[derive(Debug, Clone)]
pub struct CrashReportData {
    /// Program name.
    pub program_name: String,
    /// Program version.
    pub program_version: String,
    /// The build ID, when the build recorded one.
    pub build_id: Option<String>,
    /// The target triple the program was built for.
    pub target: String,
    /// UTC timestamp formatted as RFC 3339.
    pub timestamp_utc: String,
    /// CPU architecture string (e.g. `x86_64`, `aarch64`).
    pub cpu_arch: String,
    /// The machine: OS, CPU, processors and memory.
    pub system: SystemFacts,
    /// What the running program knew: developer mode, GPU, display, realm, release, screen, zone, frame.
    pub context: CrashContextSnapshot,
    /// Time since start.
    pub uptime: Option<Duration>,
    /// Name of the panicking thread.
    pub thread_name: String,
    /// Panic message payload.
    pub panic_message: String,
    /// Panic source location (`file:line:column`), if available.
    pub panic_location: String,
    /// Captured stack backtrace text.
    pub backtrace: String,
    /// Recent formatted log lines from the in-memory ring buffer, oldest first; the report keeps the newest
    /// [`LOG_EXCERPT_LINES`] that fit in [`LOG_EXCERPT_BYTES`].
    pub recent_logs: Vec<String>,
}

/// The newest lines, at most [`LOG_EXCERPT_LINES`] and [`LOG_EXCERPT_BYTES`] with their line breaks (SET-075).
#[must_use]
pub fn log_excerpt(lines: &[String]) -> &[String] {
    let mut bytes = 0;
    let mut start = lines.len();
    for line in lines.iter().rev().take(LOG_EXCERPT_LINES) {
        bytes += line.len() + 1;
        if bytes > LOG_EXCERPT_BYTES {
            break;
        }
        start -= 1;
    }
    lines.get(start..).unwrap_or_default()
}

/// Formats a [`CrashReportData`] into the SET-075 report: `key: value` lines, then the backtrace and the log
/// excerpt. A value not known is [`ABSENT`]; a value's further lines are indented by 4 spaces.
#[must_use]
pub fn format_crash_report(data: &CrashReportData) -> String {
    fn field(out: &mut String, key: &str, value: Option<&str>) {
        let value = value.filter(|value| !value.trim().is_empty()).unwrap_or(ABSENT);
        let _ = writeln!(out, "{key}: {}", value.trim_end().replace('\n', "\n    "));
    }
    let context = &data.context.fields;
    let number = |value: Option<u64>| value.map(|value| value.to_string());
    let excerpt = log_excerpt(&data.recent_logs);

    let mut out = String::with_capacity(8192);
    out.push_str(REPORT_HEADER);
    field(&mut out, "program", Some(&data.program_name));
    field(&mut out, "version", Some(&data.program_version));
    field(&mut out, "build", data.build_id.as_deref());
    field(&mut out, "target", Some(&data.target));
    field(
        &mut out,
        "developer",
        context.developer.map(|on| if on { "on" } else { "off" }),
    );
    field(&mut out, "os", Some(&data.system.os));
    field(&mut out, "arch", Some(&data.cpu_arch));
    field(&mut out, "cpu", data.system.cpu_model.as_deref());
    field(
        &mut out,
        "logical_processors",
        number(data.system.logical_processors.map(|count| count as u64)).as_deref(),
    );
    field(
        &mut out,
        "memory",
        data.system
            .memory_bytes
            .map(|bytes| format!("{} MiB", bytes / (1024 * 1024)))
            .as_deref(),
    );
    field(&mut out, "gpu_adapter", context.gpu_adapter.as_deref());
    field(&mut out, "gpu_backend", context.gpu_backend.as_deref());
    field(&mut out, "gpu_driver", context.gpu_driver.as_deref());
    field(&mut out, "display", context.display.as_deref());
    field(&mut out, "realm", context.realm.as_deref());
    field(&mut out, "release", context.release.as_deref());
    field(&mut out, "screen", context.screen);
    field(
        &mut out,
        "zone",
        number(data.context.zone.map(u64::from)).as_deref(),
    );
    field(&mut out, "frame", number(data.context.frame).as_deref());
    field(
        &mut out,
        "uptime",
        data.uptime
            .map(|uptime| format!("{:.3} s", uptime.as_secs_f64()))
            .as_deref(),
    );
    field(&mut out, "time_utc", Some(&data.timestamp_utc));
    field(&mut out, "thread", Some(&data.thread_name));
    field(&mut out, "location", Some(&data.panic_location));
    field(&mut out, "panic", Some(&data.panic_message));
    let _ = writeln!(out);
    let _ = writeln!(out, "--- Backtrace ---");
    let _ = writeln!(out, "{}", data.backtrace.trim_end());
    let _ = writeln!(out);
    let _ = writeln!(out, "--- Recent Log Lines ({}) ---", excerpt.len());
    if excerpt.is_empty() {
        let _ = writeln!(out, "(no recent log lines)");
    } else {
        for line in excerpt {
            let _ = writeln!(out, "{line}");
        }
    }
    out
}

/// Gathers a panic report's data from the settings, the machine and the process-wide [`context`] (SET-075).
fn panic_report_data(
    settings: &CrashSettings,
    now: OffsetDateTime,
    thread_name: String,
    panic_message: String,
    panic_location: String,
    backtrace: String,
) -> CrashReportData {
    let system = SYSTEM.get().cloned().unwrap_or_else(SystemFacts::collect);
    let recent_logs = match &settings.ring_buffer {
        Some(ring) => ring.snapshot(),
        None => recent_log_lines(),
    };
    CrashReportData {
        program_name: settings.program_name.clone(),
        program_version: settings.program_version.clone(),
        build_id: option_env!("CS_BUILD_ID").map(str::to_owned),
        target: env!("CS_PLATFORM_BUILD_TARGET").to_owned(),
        timestamp_utc: format_utc_rfc3339(now),
        cpu_arch: std::env::consts::ARCH.to_owned(),
        uptime: STARTED.get().map(Instant::elapsed),
        system,
        context: CONTEXT.snapshot(),
        thread_name,
        panic_message,
        panic_location,
        backtrace,
        recent_logs,
    }
}

pub(crate) fn describe_os() -> String {
    let base = sysinfo::System::long_os_version().unwrap_or_else(|_| {
        let name = sysinfo::System::name().unwrap_or_else(|_| std::env::consts::OS.to_owned());
        match sysinfo::System::os_version() {
            Ok(ver) if !ver.is_empty() => format!("{name} {ver}"),
            _ => name,
        }
    });
    match sysinfo::System::kernel_version() {
        Ok(kernel) if !kernel.is_empty() => format!("{base} (kernel {kernel})"),
        _ => base,
    }
}

fn format_filename_stamp(now: OffsetDateTime) -> String {
    let local = time::UtcOffset::local_offset_at(now)
        .ok()
        .and_then(|offset| now.checked_to_offset(offset))
        .unwrap_or(now);
    let desc = format_description!("[year][month][day]-[hour][minute][second]");
    local
        .format(desc)
        .unwrap_or_else(|_| format!("{}", now.unix_timestamp()))
}

fn format_utc_rfc3339(now: OffsetDateTime) -> String {
    let desc = format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");
    now.format(desc)
        .unwrap_or_else(|_| format!("{}", now.unix_timestamp()))
}

fn extract_panic_message(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_owned()
    }
}

fn extract_panic_location(info: &PanicHookInfo<'_>) -> String {
    match info.location() {
        Some(loc) => format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
        None => "unknown".to_owned(),
    }
}

/// Writes `report_text` to a new uniquely named `crash-<local date and time>.txt` file inside `logs_dir`.
///
/// The generated filename strictly uses lowercase `[a-z0-9._-]` (PLAT-033).
pub fn write_crash_report_file(
    logs_dir: &Path,
    now: OffsetDateTime,
    report_text: &str,
) -> Result<PathBuf, CrashError> {
    fs::create_dir_all(logs_dir)?;
    let stamp = format_filename_stamp(now);

    for attempt in 0u32..1000 {
        let filename = if attempt == 0 {
            format!("crash-{stamp}.txt")
        } else {
            format!("crash-{stamp}-{attempt:03}.txt")
        };
        let path = logs_dir.join(filename);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let limit = report_text.floor_char_boundary(REPORT_MAX_BYTES);
                file.write_all(report_text.get(..limit).unwrap_or_default().as_bytes())?;
                file.flush()?;
                return Ok(path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(CrashError::Io(err)),
        }
    }

    Err(CrashError::FilenameCollision(logs_dir.to_path_buf()))
}

struct PanicHookGuard;

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        IN_PANIC_HOOK.with(|flag| flag.set(false));
    }
}

/// Installs process-wide crash reporting for Rust panics and, on Linux, macOS
/// and Windows, fatal OS errors (ARCH-122, PLAT-061).
///
/// Reports are written locally and never sent over the network.
pub fn install_panic_hook(settings: CrashSettings) {
    if let Err(error) = prune_reports(&settings.logs_dir, settings.keep) {
        tracing::warn!(%error, "could not prune old crash reports");
    }
    if let Err(error) = add_module_names(&settings.logs_dir) {
        tracing::warn!(%error, "could not add module names to crash reports");
    }
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if let Err(error) = fatal::install(&settings) {
        tracing::warn!(%error, "could not install fatal crash handlers");
    }
    if let Some(ref gpu) = settings.gpu_description {
        set_gpu_description(gpu.clone());
    }
    // SET-075: the machine is read now, before the first frame, not in the panic hook.
    let _ = STARTED.get_or_init(Instant::now);
    let _ = SYSTEM.get_or_init(SystemFacts::collect);

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // ENG-049: a panic the running code catches and handles is not a crash.
        let crash = !panics_handled();
        if crash && !IN_PANIC_HOOK.with(|flag| flag.replace(true)) {
            let _guard = PanicHookGuard;
            let now = OffsetDateTime::now_utc();
            let backtrace = Backtrace::force_capture();
            let thread_name = std::thread::current().name().unwrap_or("unnamed").to_owned();
            let data = panic_report_data(
                &settings,
                now,
                thread_name,
                extract_panic_message(info),
                extract_panic_location(info),
                format!("{backtrace}"),
            );

            let report = format_crash_report(&data);
            match write_crash_report_file(&settings.logs_dir, now, &report) {
                Ok(path) => {
                    let _ = writeln!(io::stderr(), "Crash report written to {}", path.display());
                }
                Err(err) => {
                    let _ = writeln!(io::stderr(), "Failed to write crash report: {err}");
                }
            }
            // ENG-041: what the threads queued reaches the log file before the process ends.
            let _ = crate::log::flush_global_log(CRASH_LOG_FLUSH_TIMEOUT);
        }

        if settings.chain_previous_hook {
            previous(info);
        }
        // PLAT-061, SET-075: after a panic's report the program exits with 101, whichever thread panicked.
        if crash {
            std::process::exit(PANIC_EXIT_CODE);
        }
    }));
}

/// Returns `true` if `filename` matches the crash report naming convention (`crash-*.txt`).
#[must_use]
pub fn is_crash_report_filename(filename: &str) -> bool {
    filename.starts_with("crash-") && filename.ends_with(".txt") && filename.len() > "crash-.txt".len()
}

fn load_shown_ledger(dir: &Path) -> Result<BTreeSet<String>, CrashError> {
    let ledger_path = dir.join(SHOWN_LEDGER_FILENAME);
    let bytes = match fs::read(&ledger_path) {
        Ok(b) => b,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(err) => return Err(CrashError::Io(err)),
    };
    let text = String::from_utf8(bytes)?;
    let set = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    Ok(set)
}

// Recognize names written here, including the older UTC format. Retention
// must leave other files in the logs directory alone (SET-077).
fn generated_report_name(filename: &str) -> bool {
    let Some(stamp) = filename
        .strip_prefix("crash-")
        .and_then(|name| name.strip_suffix(".txt"))
    else {
        return false;
    };
    let valid_suffix = |suffix: &str| {
        suffix.is_empty()
            || suffix.strip_prefix('-').is_some_and(|digits| {
                (1..=3).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
            })
    };
    let local = format_description!("[year][month][day]-[hour][minute][second]");
    let legacy = format_description!("[year]-[month]-[day]t[hour]-[minute]-[second].[subsecond digits:3]z");
    [(15, local), (24, legacy)].into_iter().any(|(width, format)| {
        stamp.split_at_checked(width).is_some_and(|(date, suffix)| {
            valid_suffix(suffix) && time::PrimitiveDateTime::parse(date, format).is_ok()
        })
    })
}

fn prune_reports(dir: &Path, keep: usize) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut reports = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry.file_name().to_str().is_some_and(generated_report_name)
            && has_report_header(&entry.path())?
        {
            reports.push((entry.metadata()?.modified()?, entry.path()));
        }
    }
    reports.sort_unstable();
    let remove = reports.len().saturating_sub(keep);
    for (_, path) in reports.into_iter().take(remove) {
        remove_if_present(&path)?;
        let marker = path.with_extension("txt.seen");
        // These markers are empty files created by the client or launcher.
        if fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_file() && meta.len() == 0) {
            remove_if_present(&marker)?;
        }
    }
    Ok(())
}

/// At start-up, adds module names to the reports of fatal signals and exceptions that have none yet (SET-075): see
/// [`module_names_section`]. Only reports this program wrote are read and changed (SET-077), each at most once.
///
/// # Errors
///
/// The logs folder or a report could not be read, or a report could not be changed.
pub fn add_module_names(dir: &Path) -> Result<(), CrashError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry.file_name().to_str().is_some_and(generated_report_name)
            && has_report_header(&entry.path())?
        {
            modules::add_module_names(&entry.path(), REPORT_MAX_BYTES)?;
        }
    }
    Ok(())
}

fn has_report_header(path: &Path) -> io::Result<bool> {
    let mut header = [0; REPORT_HEADER.len()];
    match fs::File::open(path).and_then(|mut file| file.read_exact(&mut header)) {
        Ok(()) => Ok(header == REPORT_HEADER.as_bytes()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::NotFound
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Lists crash report files in `dir` that have not yet been marked shown via [`mark_shown`]
/// (PLAT-061).
///
/// Returns an empty list if `dir` does not yet exist. Results are sorted chronologically
/// by file modification time.
pub fn pending_reports(dir: &Path) -> Result<Vec<PathBuf>, CrashError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(CrashError::Io(err)),
    };

    let shown = load_shown_ledger(dir)?;
    let mut pending = Vec::new();

    for entry_res in entries {
        let entry = entry_res?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let path = entry.path();
        if is_crash_report_filename(name_str)
            && !shown.contains(name_str)
            && !path.with_extension("txt.seen").is_file()
        {
            pending.push((entry.metadata()?.modified()?, path));
        }
    }

    pending.sort_unstable();
    Ok(pending.into_iter().map(|(_, path)| path).collect())
}

/// The report the next start offers (SET-076): the newest report this program wrote in `dir`, when it has not been
/// offered yet (no `<report>.seen` file and not recorded by [`mark_shown`]). `None` when there is no report or the
/// newest one was offered; an older report is never offered in its place, and a file the program did not write,
/// whatever its name, is never offered (SET-077).
pub fn newest_unoffered_report(dir: &Path) -> Result<Option<PathBuf>, CrashError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(CrashError::Io(err)),
    };
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file()
            && entry.file_name().to_str().is_some_and(generated_report_name)
            && has_report_header(&path)?
        {
            let modified = entry.metadata()?.modified()?;
            if newest
                .as_ref()
                .is_none_or(|(time, other)| (modified, &path) > (*time, other))
            {
                newest = Some((modified, path));
            }
        }
    }
    let Some((_, path)) = newest else {
        return Ok(None);
    };
    let shown = load_shown_ledger(dir)?;
    let offered = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| shown.contains(name))
        || path.with_extension("txt.seen").is_file();
    Ok((!offered).then_some(path))
}

/// Records that `report` has been offered to the player so future [`pending_reports`]
/// calls will not return it again (PLAT-061).
///
/// The report file itself stays in the logs folder so the player can open or inspect it.
/// Creates the same marker the launcher uses (SET-076).
pub fn mark_shown(report: &Path) -> Result<(), CrashError> {
    if !report
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_crash_report_filename)
    {
        return Err(CrashError::InvalidReportPath(report.to_path_buf()));
    }
    let marker = report.with_extension("txt.seen");
    match OpenOptions::new().write(true).create_new(true).open(marker) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_retention_keeps_newest_crash_reports() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("crash-20261201-000000.txt");
        let new = dir.path().join("crash-20261201-000001.txt");
        let other = dir.path().join("crash-20261201-000002.txt");
        let legacy = dir.path().join("crash-2026-12-01t00-00-00.000z-1.txt");
        let now = SystemTime::now();
        for (age, path) in [(3, &legacy), (2, &old), (1, &new)] {
            let mut file = fs::File::create(path).unwrap();
            file.write_all(REPORT_HEADER.as_bytes()).unwrap();
            file.set_modified(now - Duration::from_secs(age)).unwrap();
        }
        mark_shown(&old).unwrap();
        fs::write(&other, "ordinary notes").unwrap();

        prune_reports(dir.path(), 1).unwrap();
        assert!(new.is_file());
        assert!(other.is_file());
        assert!(!old.exists());
        assert!(!old.with_extension("txt.seen").exists());
        assert!(!legacy.exists());
    }

    /// SET-076, SET-077: only the newest report the program wrote is offered, and only until it is marked; an older
    /// unoffered report and a report-named file the program did not write are never offered.
    #[test]
    fn set_076_only_the_newest_written_report_is_offered() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            newest_unoffered_report(&dir.path().join("missing")).unwrap(),
            None
        );
        let older = dir.path().join("crash-20261201-000000.txt");
        let newer = dir.path().join("crash-20261201-000001.txt");
        let foreign = dir.path().join("crash-20261201-000002.txt");
        let now = SystemTime::now();
        for (age, path) in [(2, &older), (1, &newer)] {
            let mut file = fs::File::create(path).unwrap();
            file.write_all(REPORT_HEADER.as_bytes()).unwrap();
            file.set_modified(now - Duration::from_secs(age)).unwrap();
        }
        fs::write(&foreign, "ordinary notes").unwrap();
        assert_eq!(newest_unoffered_report(dir.path()).unwrap(), Some(newer.clone()));
        mark_shown(&newer).unwrap();
        assert_eq!(newest_unoffered_report(dir.path()).unwrap(), None);
        assert!(older.is_file() && foreign.is_file());
    }

    fn report_data(context: CrashContextSnapshot, recent_logs: Vec<String>) -> CrashReportData {
        CrashReportData {
            program_name: "cs-client".into(),
            program_version: "0.1.0".into(),
            build_id: None,
            target: "x86_64-unknown-linux-gnu".into(),
            timestamp_utc: "2026-12-07T10:00:00.000Z".into(),
            cpu_arch: "x86_64".into(),
            system: SystemFacts {
                os: "Linux 6.1".into(),
                ..SystemFacts::default()
            },
            context,
            uptime: None,
            thread_name: "main".into(),
            panic_message: "simulated crash\nsecond line".into(),
            panic_location: "src/main.rs:42:5".into(),
            backtrace: "   0: demo::crash".into(),
            recent_logs,
        }
    }

    fn known_context() -> CrashContextSnapshot {
        let context = CrashContext::new();
        context.set_developer(true);
        context.set_gpu("Test Adapter".into(), "Vulkan".into(), "testdriver 1.2.3".into());
        context.set_display("video.window_mode=windowed video.resolution=[1280, 720]".into());
        context.set_realm(Some("test-realm".into()));
        context.set_release(Some("42".into()));
        context.set_screen("world");
        context.set_zone(Some(21));
        context.set_frame(12_345);
        context.snapshot()
    }

    fn line<'a>(report: &'a str, key: &str) -> Option<&'a str> {
        report
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(": "))
    }

    /// SET-075: every listed field is a `key: value` line, the client's values from its crash context.
    #[test]
    fn set_075_the_report_has_every_field_the_client_set() {
        let mut data = report_data(known_context(), vec!["INFO started".into()]);
        data.build_id = Some("b1234".into());
        data.system.cpu_model = Some("Test CPU 9000".into());
        data.system.logical_processors = Some(16);
        data.system.memory_bytes = Some(32 * 1024 * 1024 * 1024);
        data.uptime = Some(Duration::from_millis(83_250));
        let report = format_crash_report(&data);

        for (key, value) in [
            ("program", "cs-client"),
            ("version", "0.1.0"),
            ("build", "b1234"),
            ("target", "x86_64-unknown-linux-gnu"),
            ("developer", "on"),
            ("os", "Linux 6.1"),
            ("cpu", "Test CPU 9000"),
            ("logical_processors", "16"),
            ("memory", "32768 MiB"),
            ("gpu_adapter", "Test Adapter"),
            ("gpu_backend", "Vulkan"),
            ("gpu_driver", "testdriver 1.2.3"),
            (
                "display",
                "video.window_mode=windowed video.resolution=[1280, 720]",
            ),
            ("realm", "test-realm"),
            ("release", "42"),
            ("screen", "world"),
            ("zone", "21"),
            ("frame", "12345"),
            ("uptime", "83.250 s"),
            ("thread", "main"),
            ("location", "src/main.rs:42:5"),
            ("panic", "simulated crash"),
        ] {
            assert_eq!(line(&report, key), Some(value), "{key}:\n{report}");
        }
        assert!(
            report.contains("panic: simulated crash\n    second line\n"),
            "{report}"
        );
        assert!(
            report.contains("--- Backtrace ---\n   0: demo::crash\n"),
            "{report}"
        );
        assert!(
            report.contains("--- Recent Log Lines (1) ---\nINFO started\n"),
            "{report}"
        );
        assert!(!report.contains(ABSENT), "{report}");
    }

    /// SET-075: a field not known when the program crashed is written as absent, never guessed.
    #[test]
    fn set_075_fields_not_known_yet_are_written_as_absent() {
        let report = format_crash_report(&report_data(CrashContextSnapshot::default(), Vec::new()));
        for key in [
            "build",
            "developer",
            "cpu",
            "logical_processors",
            "memory",
            "gpu_adapter",
            "gpu_backend",
            "gpu_driver",
            "display",
            "realm",
            "release",
            "screen",
            "zone",
            "frame",
            "uptime",
        ] {
            assert_eq!(line(&report, key), Some(ABSENT), "{key}:\n{report}");
        }
        assert_eq!(line(&report, "program"), Some("cs-client"));
        // Developer mode off is known, and is not absent.
        let context = CrashContext::new();
        context.set_developer(false);
        let report = format_crash_report(&report_data(context.snapshot(), Vec::new()));
        assert_eq!(line(&report, "developer"), Some("off"));
    }

    /// SET-075: the report keeps the newest 200 log lines, and no more than 64 KiB of them.
    #[test]
    fn set_075_the_log_excerpt_is_capped_at_200_lines_and_64_kib() {
        let short: Vec<String> = (0..300).map(|index| format!("line {index:03}")).collect();
        let report = format_crash_report(&report_data(CrashContextSnapshot::default(), short));
        let (_, excerpt) = report.split_once("--- Recent Log Lines (200) ---\n").unwrap();
        let lines: Vec<&str> = excerpt.lines().collect();
        assert_eq!(lines.len(), 200);
        assert_eq!(lines.first(), Some(&"line 100"));
        assert_eq!(lines.last(), Some(&"line 299"));

        // 1,000-byte lines: 65 of them, with their line breaks, fit in 64 KiB; 66 do not.
        let long: Vec<String> = (0..150)
            .map(|index| format!("{index:03}{}", "x".repeat(997)))
            .collect();
        let report = format_crash_report(&report_data(CrashContextSnapshot::default(), long));
        let (_, excerpt) = report.split_once("--- Recent Log Lines (65) ---\n").unwrap();
        assert_eq!(excerpt.len(), 65 * 1_001);
        assert!(excerpt.len() <= LOG_EXCERPT_BYTES);
        assert!(excerpt.starts_with("085x") && excerpt.ends_with(&format!("149{}\n", "x".repeat(997))));
    }

    /// SET-075: the client's context is read back as set, the screen changes while unchanged sets skip the
    /// lock, and the panic hook's data takes the process-wide context.
    #[test]
    fn set_075_the_crash_context_records_what_the_client_sets() {
        let context = CrashContext::new();
        assert_eq!(context.snapshot(), CrashContextSnapshot::default());
        context.set_screen("login");
        context.set_screen("world");
        context.set_screen("world");
        context.set_zone(Some(7));
        context.set_frame(99);
        let snapshot = context.snapshot();
        assert_eq!(snapshot.fields.screen, Some("world"));
        assert_eq!((snapshot.zone, snapshot.frame), (Some(7), Some(99)));
        context.set_zone(None);
        assert_eq!(context.snapshot().zone, None);

        // A lock held by the panicking thread never blocks the hook.
        let held = context.fields.lock().unwrap();
        assert_eq!(context.snapshot().fields, ContextFields::default());
        drop(held);

        CONTEXT.set_release(Some("777".into()));
        CONTEXT.set_frame(5);
        let settings = CrashSettings::new("cs-client", "0.1.0", std::env::temp_dir());
        let data = panic_report_data(
            &settings,
            OffsetDateTime::now_utc(),
            "main".into(),
            "boom".into(),
            "here".into(),
            String::new(),
        );
        assert_eq!(data.context.fields.release.as_deref(), Some("777"));
        assert_eq!(data.context.frame, Some(5));
        let _ = STARTED.get_or_init(Instant::now);
        assert!(
            panic_report_data(
                &settings,
                OffsetDateTime::now_utc(),
                String::new(),
                String::new(),
                String::new(),
                String::new()
            )
            .uptime
            .is_some()
        );
        assert!(data.system.logical_processors.is_some());
    }

    /// Where a child test process writes its reports; unset in the parent run.
    const CHILD_LOGS: &str = "CS_TEST_PANIC_HOOK_LOGS";

    /// Runs the ignored test `name` of this binary as a child process writing reports to `logs`.
    fn run_child(name: &str, logs: &Path) -> std::process::Output {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--ignored", "--nocapture", "--test-threads", "1"])
            .env(CHILD_LOGS, logs)
            .env_remove("RUST_BACKTRACE")
            .output()
            .unwrap()
    }

    fn reports(logs: &Path) -> Vec<PathBuf> {
        fs::read_dir(logs)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(is_crash_report_filename)
            })
            .collect()
    }

    /// PLAT-061, SET-075: a panic on a thread the program spawned (not the frame thread, not a pool worker) writes a
    /// report naming that thread, then ends the process with code 101.
    #[test]
    fn plat_061_a_panic_on_a_spawned_thread_writes_a_report_and_exits_101() {
        let logs = tempfile::tempdir().unwrap();
        let output = run_child("crash::tests::spawned_thread_panic_child", logs.path());
        assert_eq!(output.status.code(), Some(PANIC_EXIT_CODE), "{output:?}");
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("main thread went on"),
            "{output:?}"
        );
        let [report] = reports(logs.path()).try_into().unwrap();
        let text = fs::read_to_string(report).unwrap();
        assert!(text.contains("\nthread: synthetic-worker\n"), "{text}");
        assert!(text.contains("\npanic: synthetic worker panic\n"), "{text}");
    }

    #[test]
    #[ignore = "runs as a subprocess of plat_061_a_panic_on_a_spawned_thread_writes_a_report_and_exits_101"]
    fn spawned_thread_panic_child() {
        let Some(logs) = std::env::var_os(CHILD_LOGS) else {
            return;
        };
        install_panic_hook(CrashSettings::new("panic-thread-test", "0.0.0", logs));
        let worker = std::thread::Builder::new()
            .name("synthetic-worker".into())
            .spawn(|| panic!("synthetic worker panic"))
            .unwrap();
        let _ = worker.join();
        // Reached only when the panic ended no more than its own thread.
        println!("main thread went on");
    }

    /// ENG-049: a panic that the running code catches (with [`catch_panic`], or on a thread holding
    /// [`PanicsHandled`]) writes no report and does not end the process; once the scope ends, a panic is a crash.
    #[test]
    fn eng_049_a_handled_panic_writes_no_report_and_the_process_goes_on() {
        let logs = tempfile::tempdir().unwrap();
        let output = run_child("crash::tests::handled_panic_child", logs.path());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("caught and went on"), "{output:?}");
        assert!(stdout.contains("scoped thread went on"), "{output:?}");
        assert!(!stdout.contains("unscoped thread went on"), "{output:?}");
        assert_eq!(output.status.code(), Some(PANIC_EXIT_CODE), "{output:?}");
        // Only the last panic, after its scope ended, is a crash.
        let [report] = reports(logs.path()).try_into().unwrap();
        let text = fs::read_to_string(report).unwrap();
        assert!(text.contains("\npanic: after the scope\n"), "{text}");
    }

    #[test]
    #[ignore = "runs as a subprocess of eng_049_a_handled_panic_writes_no_report_and_the_process_goes_on"]
    fn handled_panic_child() {
        let Some(logs) = std::env::var_os(CHILD_LOGS) else {
            return;
        };
        install_panic_hook(CrashSettings::new("handled-panic-test", "0.0.0", logs));
        assert!(catch_panic(|| panic!("caught here")).is_err());
        assert!(!panics_handled());
        println!("caught and went on");
        let scoped = std::thread::spawn(|| {
            let _handled = PanicsHandled::enter();
            {
                let _nested = PanicsHandled::enter();
            }
            assert!(panics_handled());
            panic!("on a thread whose panics are handled");
        });
        assert!(scoped.join().is_err());
        println!("scoped thread went on");
        let unscoped = std::thread::spawn(|| {
            drop(PanicsHandled::enter());
            panic!("after the scope");
        });
        let _ = unscoped.join();
        println!("unscoped thread went on");
    }
}
