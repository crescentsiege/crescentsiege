//! The settings window's folder services (SET-074): `open_logs` and `open_screenshots` open that folder in the OS's
//! file manager, creating it when missing; `write_diagnostics` writes `diagnostics-<yyyymmdd>-<hhmmss>.txt` in the
//! logs folder with PLAT-062's report, the effective settings and their sources (SET-038 `dump`) and the current
//! statistics snapshot, then opens the folder.
//!
//! The frame thread only captures what the report needs: the settings and statistics text, the time and the
//! folder. Collecting PLAT-062's report (it probes the system and the GPU), creating the folder, writing the file and
//! starting the file manager run as jobs on the shared worker pool, one at a time and in order (ENG-041, ENG-042).
//! At most one report is pending; a request while one is pending is refused and logged. A report is at most 1 MiB,
//! cut at a line end with a marker line when longer. Every failure is logged; none reaches the player.
//!
//! [`display_modes_section`] and [`audio_devices_section`] format PLAT-062's `Display Modes` and `Audio Devices`
//! sections for both `--diagnostics` and `write_diagnostics`.
//!
//! No secrets (T-SET-15): the settings section is SET-038's dump, so it holds only the schema's realm-scope keys;
//! the schema has no text-valued keys that could hold a credential (custom settings are `bool`, `int`, `f32` or
//! `enum`, SET-006), keys found in a file but not in the schema are never printed, and the kept credentials
//! (GST-045) live only in the session's memory, which nothing here reads.

use std::{
    cmp::Reverse,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use cs_audio::output::OutputDevices;
use cs_engine::tasks::{Owner, Serial, TaskClass, TaskSender};
use cs_platform::window::MonitorInfo;
use time::{OffsetDateTime, UtcOffset, macros::format_description};

use super::store::SettingsStore;
use crate::stats::{StatsSnapshot, file as stats_file};

/// A report's size limit (SET-074), the marker line included.
pub const REPORT_LIMIT: usize = 1 << 20;
/// The last line of a report cut at [`REPORT_LIMIT`].
pub const TRUNCATED: &str = "[report truncated: diagnostics reports are limited to 1 MiB]\n";
/// The settings section's heading.
pub const SETTINGS_HEADING: &str = "[Effective Settings]";
/// The statistics section's heading.
pub const STATISTICS_HEADING: &str = "[Statistics]";
/// Reports written in the same second get `-2`, `-3`, … up to this suffix.
const MAX_SUFFIX: u32 = 99;

/// The owner of folder and report jobs (ENG-043); they are `normal` work like settings saves and screenshots
/// (ENG-044).
const OWNER: Owner = Owner("diagnostics");

/// Opens a folder in the OS's file manager. Tests replace it so that no file manager starts.
pub type Opener = Arc<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;

/// Collects PLAT-062's report text, on a worker.
pub type CollectReport = Box<dyn FnOnce() -> String + Send>;

/// The OS's file manager: `explorer` on Windows, `open` on macOS, `xdg-open` elsewhere (SET-074, §7 item 14).
pub fn file_manager() -> Opener {
    Arc::new(open_in_file_manager)
}

fn open_in_file_manager(folder: &Path) -> io::Result<()> {
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = std::process::Command::new(program).arg(folder).spawn()?;
    // The openers hand the folder to the desktop and exit at once. This runs on a pool worker, so reap the child
    // rather than leave a zombie until the client exits; one that is still running after the wait is left to run.
    let deadline = std::time::Instant::now() + OPENER_WAIT;
    while child.try_wait()?.is_none() {
        if std::time::Instant::now() >= deadline {
            tracing::debug!(
                program,
                "the file manager opener is still running; not waiting for it"
            );
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

/// How long a pool job waits for the opener to exit (well inside ENG-131's quit limit).
const OPENER_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// The current time in the local time zone, or UTC where the offset is unknown, as other file names use it
/// (SET-073, SET-075, SET-078).
pub fn local_now() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.to_offset(UtcOffset::local_offset_at(now).unwrap_or(UtcOffset::UTC))
}

/// What the frame thread captures for one report.
pub struct Request {
    /// The logs folder; created when missing.
    pub logs: PathBuf,
    /// When the player asked, in local time; it names the file.
    pub requested: OffsetDateTime,
    /// PLAT-062's report, collected on the worker.
    pub report: CollectReport,
    /// [`settings_section`]'s text.
    pub settings: String,
    /// [`statistics_section`]'s text.
    pub statistics: String,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("logs", &self.logs)
            .field("requested", &self.requested)
            .finish_non_exhaustive()
    }
}

/// The effective settings and their sources, as `cs-client settings dump` prints them (SET-038).
pub fn settings_section(store: &SettingsStore) -> String {
    let mut dump = Vec::new();
    match super::flags::write_dump(store, &mut dump) {
        Ok(()) => String::from_utf8_lossy(&dump).into_owned(),
        Err(error) => format!("the settings could not be listed: {error}"),
    }
}

/// The statistics snapshot (ENG-121), one `column: value` line per `--stats-file` column (ENG-122) other than the
/// second; a figure not measured this session reads `n/a`, as on the overlay.
pub fn statistics_section(snapshot: &StatsSnapshot) -> String {
    let line = stats_file::line(0, snapshot);
    let mut out = String::with_capacity(2048);
    for (column, cell) in stats_file::COLUMNS.iter().zip(line.split(',')).skip(1) {
        let value = if cell.is_empty() { "n/a" } else { cell };
        let _ = writeln!(out, "{column}: {value}");
    }
    out
}

/// PLAT-062's `Display Modes`: each monitor in the OS's order (the order `MonitorChoice::Index` counts in) with its
/// name, current size, refresh rate and scale factor, then its video modes without duplicates, largest first
/// (width, height, refresh rate, bit depth). Without monitors it says why: `monitors`' error, or that the OS
/// reports none.
pub fn display_modes_section(monitors: &Result<Vec<MonitorInfo>, String>) -> String {
    let monitors = match monitors {
        Ok(monitors) if monitors.is_empty() => return "unavailable (the OS reports no monitors)".to_owned(),
        Ok(monitors) => monitors,
        Err(reason) => return format!("unavailable ({reason})"),
    };
    let mut out = String::with_capacity(256 * monitors.len());
    for (index, monitor) in monitors.iter().enumerate() {
        let name = monitor.name.as_deref().unwrap_or("(unnamed)");
        let marks: Vec<&str> = [(monitor.primary, "primary"), (monitor.current, "current")]
            .into_iter()
            .filter_map(|(set, mark)| set.then_some(mark))
            .collect();
        let _ = write!(out, "Monitor {index}: {name}");
        if !marks.is_empty() {
            let _ = write!(out, " ({})", marks.join(", "));
        }
        let refresh = monitor
            .refresh_millihertz
            .map_or_else(|| "unknown refresh rate".to_owned(), hertz);
        let _ = writeln!(
            out,
            "\n  Current: {}x{} @ {refresh}, scale factor {}",
            monitor.size.width, monitor.size.height, monitor.scale_factor
        );
        let mut modes = monitor.video_modes.clone();
        modes.sort_unstable_by_key(|mode| {
            Reverse((
                mode.size.width,
                mode.size.height,
                mode.refresh_millihertz,
                mode.bit_depth,
            ))
        });
        modes.dedup();
        if modes.is_empty() {
            let _ = writeln!(out, "  Video modes: none reported");
        } else {
            let _ = writeln!(out, "  Video modes ({}):", modes.len());
            for mode in modes {
                let _ = writeln!(
                    out,
                    "    {}x{}, {}-bit, {}",
                    mode.size.width,
                    mode.size.height,
                    mode.bit_depth,
                    hertz(mode.refresh_millihertz)
                );
            }
        }
    }
    out
}

fn hertz(millihertz: u32) -> String {
    format!("{}.{:03} Hz", millihertz / 1000, millihertz % 1000)
}

/// What `Audio Devices` says of a device whose configuration was not read: the running client lists devices
/// without opening them ([`cs_audio::output::DeviceDetail::NamesOnly`]).
pub const CONFIG_NOT_READ: &str = "not read while the client's audio output is open";

/// PLAT-062's `Audio Devices`: the audio host, then each output device in the host's order, the default one
/// marked, with its default configuration (sample rate, channels, sample format), why that is unknown, or
/// [`CONFIG_NOT_READ`]. When the devices cannot be listed, a line with the reason.
pub fn audio_devices_section(devices: &Result<OutputDevices, String>) -> String {
    let devices = match devices {
        Ok(devices) => devices,
        Err(reason) => return format!("unavailable ({reason})"),
    };
    let mut out = format!("Host: {}\n", devices.host);
    if devices.devices.is_empty() {
        out.push_str("No output devices.\n");
    }
    for (index, device) in devices.devices.iter().enumerate() {
        let default = if device.default { " (default)" } else { "" };
        let _ = writeln!(out, "Device {index}: {}{default}", device.name);
        let _ = match &device.config {
            Some(Ok(config)) => writeln!(
                out,
                "  Default config: {} Hz, {} channels, {}",
                config.sample_rate, config.channels, config.format
            ),
            Some(Err(reason)) => writeln!(out, "  Default config: unavailable ({reason})"),
            None => writeln!(out, "  Default config: {CONFIG_NOT_READ}"),
        };
    }
    out
}

/// The report's text: PLAT-062's report, then the settings, then the statistics, cut to [`REPORT_LIMIT`].
pub fn compose(report: &str, settings: &str, statistics: &str) -> String {
    let mut text = String::with_capacity(report.len() + settings.len() + statistics.len() + 64);
    text.push_str(report.trim_end());
    for (heading, body) in [(SETTINGS_HEADING, settings), (STATISTICS_HEADING, statistics)] {
        let _ = write!(text, "\n\n{heading}\n");
        let body = body.trim_end();
        text.push_str(if body.is_empty() { "(none)" } else { body });
    }
    text.push('\n');
    if text.len() > REPORT_LIMIT {
        let mut cut = REPORT_LIMIT - TRUNCATED.len();
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        // End on a whole line where there is one, so the marker starts its own.
        if let Some(line_end) = text[..cut].rfind('\n') {
            cut = line_end + 1;
        }
        text.truncate(cut);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(TRUNCATED);
    }
    text
}

/// Creates the folder and a new report file in it, named by `requested`; the first free of `<name>.txt`,
/// `<name>-2.txt`, … so no file it did not create is touched (SET-077). A file left half-written is removed.
fn write_report(logs: &Path, requested: OffsetDateTime, text: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(logs)?;
    let stamp = requested
        .format(format_description!("[year][month][day]-[hour][minute][second]"))
        .map_err(io::Error::other)?;
    for suffix in 1..=MAX_SUFFIX {
        let name = if suffix == 1 {
            format!("diagnostics-{stamp}.txt")
        } else {
            format!("diagnostics-{stamp}-{suffix}.txt")
        };
        let path = logs.join(name);
        let mut file = match fs::File::create_new(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        return match io::Write::write_all(&mut file, text.as_bytes()) {
            Ok(()) => Ok(path),
            Err(error) => {
                drop(file);
                let _ = fs::remove_file(&path);
                Err(error)
            }
        };
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many diagnostics reports in one second",
    ))
}

fn open_folder(opener: &Opener, folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    opener(folder)
}

/// What the jobs share.
struct Worker {
    opener: Opener,
}

impl Worker {
    fn open(&self, folder: &Path) {
        if let Err(error) = open_folder(&self.opener, folder) {
            tracing::warn!(folder = %folder.display(), %error, "could not open the folder");
        }
    }

    fn write(&self, request: Request) {
        let text = compose(&(request.report)(), &request.settings, &request.statistics);
        match write_report(&request.logs, request.requested, &text) {
            Ok(path) => {
                tracing::info!(file = %path.display(), bytes = text.len(), "diagnostics report written");
                self.open(&request.logs);
            }
            Err(error) => tracing::warn!(%error, "could not write the diagnostics report"),
        }
    }
}

/// Clears the pending flag when the report's job ends, or is dropped without running.
struct Pending(Arc<AtomicBool>);

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The folder services' jobs on the shared pool.
#[derive(Debug)]
pub struct Folders {
    jobs: Serial<Worker>,
    writing: Arc<AtomicBool>,
}

impl Folders {
    pub fn new(tasks: &TaskSender, opener: Opener) -> Self {
        let jobs = Serial::new(OWNER, TaskClass::Normal, "folder services", Worker { opener });
        jobs.attach(tasks.clone());
        Self {
            jobs,
            writing: Arc::new(AtomicBool::new(false)),
        }
    }

    /// `open_logs`, `open_screenshots`: creates `folder` when missing, then opens it.
    pub fn open(&self, folder: PathBuf) {
        self.jobs.push(move |worker: &mut Worker| worker.open(&folder));
    }

    /// `write_diagnostics`: captures the request on the calling (frame) thread with `capture`, queues the report and
    /// returns true; or, while one is pending, refuses it with a log line and returns false without calling
    /// `capture`, so a refused request costs no capture.
    pub fn write_diagnostics(&self, capture: impl FnOnce() -> Request) -> bool {
        if self.writing.swap(true, Ordering::AcqRel) {
            tracing::info!("a diagnostics report is already being written; request ignored");
            return false;
        }
        let request = capture();
        let pending = Pending(Arc::clone(&self.writing));
        self.jobs.push(move |worker: &mut Worker| {
            let _pending = pending;
            worker.write(request);
        });
        true
    }

    /// A report is queued or being written.
    pub fn is_writing(&self) -> bool {
        self.writing.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Mutex, mpsc},
        time::{Duration, Instant},
    };

    use cs_audio::output::{OutputConfigInfo, OutputDeviceInfo};
    use cs_engine::tasks::{PoolConfig, TaskPool};
    use cs_platform::window::{PixelSize, VideoModeInfo};
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };
    use time::macros::datetime;

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(30);
    const REQUESTED: OffsetDateTime = datetime!(2026-12-08 14:03:09 UTC);
    const NAME: &str = "diagnostics-20261208-140309.txt";

    fn pool() -> TaskPool {
        TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap()
    }

    fn profile() -> Profile {
        Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap())
    }

    /// An opener that records each folder it is asked to open, the thread it ran on and the reports the folder
    /// held at that moment.
    fn recording_opener() -> (Opener, mpsc::Receiver<(PathBuf, String, Vec<String>)>) {
        let (opened, calls) = mpsc::channel();
        let opened = Mutex::new(opened);
        let opener: Opener = Arc::new(move |folder: &Path| {
            let mut files: Vec<String> = fs::read_dir(folder)?
                .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
                .collect::<io::Result<_>>()?;
            files.sort();
            let thread = std::thread::current().name().unwrap_or_default().to_owned();
            let _ = opened.lock().unwrap().send((folder.to_owned(), thread, files));
            Ok(())
        });
        (opener, calls)
    }

    fn request(logs: &Path, report: impl FnOnce() -> String + Send + 'static) -> Request {
        Request {
            logs: logs.to_owned(),
            requested: REQUESTED,
            report: Box::new(report),
            settings: "video.vsync = false # file".into(),
            statistics: statistics_section(&StatsSnapshot::default()),
        }
    }

    fn wait_idle(folders: &Folders) {
        let deadline = Instant::now() + PATIENCE;
        while folders.is_writing() {
            assert!(Instant::now() < deadline, "the report never finished");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// SET-074: the file holds PLAT-062's report, then the effective settings with their sources (SET-038), then
    /// the statistics snapshot (ENG-121), in that order, under the stated name in the logs folder.
    #[test]
    fn set_074_the_report_has_plat_062_then_settings_then_statistics() {
        let folder = tempfile::tempdir().unwrap();
        let logs = folder.path().join("logs");
        let pool = pool();
        let (opener, opened) = recording_opener();
        let folders = Folders::new(&pool.sender(), opener);
        let store = SettingsStore::in_memory(&profile(), false);
        let settings = settings_section(&store);
        assert!(settings.contains("video.vsync = "), "{settings}");
        assert!(settings.contains("# schema"), "{settings}");
        assert!(folders.write_diagnostics(|| Request {
            settings,
            ..request(&logs, || {
                "=== Crescent Siege Diagnostics Report ===\n[OS]\nOS: fixture".into()
            })
        }));
        opened.recv_timeout(PATIENCE).unwrap();
        let text = fs::read_to_string(logs.join(NAME)).unwrap();
        let positions: Vec<usize> = [
            "=== Crescent Siege Diagnostics Report ===",
            "[OS]",
            SETTINGS_HEADING,
            "video.vsync = ",
            STATISTICS_HEADING,
            "frame_fps: ",
            "network_connection: offline",
        ]
        .iter()
        .map(|part| {
            text.find(part)
                .unwrap_or_else(|| panic!("{part:?} missing from\n{text}"))
        })
        .collect();
        assert!(positions.is_sorted(), "{positions:?}\n{text}");
        assert!(text.contains("frame_last_ms: n/a"), "{text}");
        assert!(!text.contains("second: "), "{text}");
    }

    /// SET-074, ENG-041, ENG-042: the report is collected and written on the pool's `cs-worker-<n>` threads, not
    /// on the thread that asked; the folder is opened there too.
    #[test]
    fn set_074_the_report_is_written_on_a_cs_worker_thread() {
        let folder = tempfile::tempdir().unwrap();
        let pool = pool();
        let (opener, opened) = recording_opener();
        let folders = Folders::new(&pool.sender(), opener);
        let (collected_on, collected) = mpsc::channel();
        assert!(folders.write_diagnostics(|| request(folder.path(), move || {
            let _ = collected_on.send(std::thread::current().name().unwrap_or_default().to_owned());
            "report".into()
        })));
        let thread = collected.recv_timeout(PATIENCE).unwrap();
        assert!(thread.starts_with("cs-worker-"), "{thread}");
        let (_, thread, files) = opened.recv_timeout(PATIENCE).unwrap();
        assert!(thread.starts_with("cs-worker-"), "{thread}");
        assert_eq!(files, [NAME]);
        assert!(!crate::tasks::thread_names().contains(&"diagnostics".to_owned()));
    }

    /// SET-074: a report over 1 MiB is cut at a line end, with the marker line last, and is at most 1 MiB.
    #[test]
    fn set_074_a_report_is_at_most_1_mib_with_a_marker_when_cut() {
        let folder = tempfile::tempdir().unwrap();
        let pool = pool();
        let (opener, opened) = recording_opener();
        let folders = Folders::new(&pool.sender(), opener);
        // Two-byte characters, so a cut at the byte limit would split one.
        let line = format!("{}\n", "é".repeat(99));
        assert!(folders.write_diagnostics(|| request(folder.path(), move || line.repeat(12_000))));
        opened.recv_timeout(PATIENCE).unwrap();
        let bytes = fs::read(folder.path().join(NAME)).unwrap();
        assert!(bytes.len() <= REPORT_LIMIT, "{}", bytes.len());
        assert!(bytes.len() > REPORT_LIMIT - 1_024, "{}", bytes.len());
        let text = String::from_utf8(bytes).unwrap();
        assert!(
            text.ends_with(&format!("é\n{TRUNCATED}")),
            "{}",
            &text[text.len() - 300..]
        );
        // A short report is not cut.
        let short = compose("report", "settings", "statistics");
        assert!(!short.contains(TRUNCATED));
    }

    /// SET-074: at most one report at a time; a request while one is pending is refused before anything is
    /// captured for it, and the next request after it finishes is accepted.
    #[test]
    fn set_074_a_second_request_while_one_is_pending_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let pool = pool();
        let (opener, opened) = recording_opener();
        let folders = Folders::new(&pool.sender(), opener);
        let (started, running) = mpsc::channel();
        let (release, hold) = mpsc::channel::<()>();
        assert!(folders.write_diagnostics(|| request(folder.path(), move || {
            let _ = started.send(());
            let _ = hold.recv_timeout(PATIENCE);
            "first".into()
        })));
        running.recv_timeout(PATIENCE).unwrap();
        let (second_ran, second) = mpsc::channel();
        let mut second_captured = false;
        assert!(!folders.write_diagnostics(|| {
            second_captured = true;
            request(folder.path(), move || {
                let _ = second_ran.send(());
                "second".into()
            })
        }));
        assert!(!second_captured, "the refused request was captured");
        assert!(folders.is_writing());
        release.send(()).unwrap();
        let (_, _, files) = opened.recv_timeout(PATIENCE).unwrap();
        assert_eq!(files, [NAME]);
        wait_idle(&folders);
        assert!(second.try_recv().is_err(), "the refused request ran");
        // Once the first is done another is accepted; the same second gets `-2` (SET-077: nothing is replaced).
        assert!(folders.write_diagnostics(|| request(folder.path(), || "third".into())));
        let (_, _, files) = opened.recv_timeout(PATIENCE).unwrap();
        assert_eq!(files, ["diagnostics-20261208-140309-2.txt", NAME]);
        assert_eq!(
            fs::read_to_string(folder.path().join(NAME))
                .unwrap()
                .lines()
                .next(),
            Some("first")
        );
    }

    /// SET-074: a missing logs folder is created for the report, and `open_logs` / `open_screenshots` create a
    /// missing folder before opening it.
    #[test]
    fn set_074_a_missing_folder_is_created() {
        let folder = tempfile::tempdir().unwrap();
        let logs = folder.path().join("missing").join("logs");
        let pool = pool();
        let (opener, opened) = recording_opener();
        let folders = Folders::new(&pool.sender(), opener);
        assert!(folders.write_diagnostics(|| request(&logs, || "report".into())));
        let (path, _, files) = opened.recv_timeout(PATIENCE).unwrap();
        assert_eq!((path, files), (logs.clone(), vec![NAME.to_owned()]));
        let screenshots = folder.path().join("screenshots");
        folders.open(screenshots.clone());
        let (path, thread, files) = opened.recv_timeout(PATIENCE).unwrap();
        assert_eq!((path, files), (screenshots.clone(), Vec::<String>::new()));
        assert!(thread.starts_with("cs-worker-"), "{thread}");
        assert!(screenshots.is_dir());
    }

    /// T-SET-15: the report holds the effective settings and no secrets. The schema has no key that can hold a
    /// credential, so the test plants one the only way a file can: a key the schema does not know, which the store
    /// keeps in the file (SET-034) but the dump never prints.
    #[test]
    fn t_set_15_the_report_has_the_effective_settings_and_no_secrets() {
        const SECRET: &str = "t-set-15-test-password";
        let realm = tempfile::tempdir().unwrap();
        fs::write(
            realm.path().join("settings.toml"),
            format!("format = 1\nvideo.vsync = false\naccount.password = \"{SECRET}\"\nlogin.token = \"{SECRET}\"\n"),
        )
        .unwrap();
        let mut store = SettingsStore::open(realm.path(), &profile(), false).unwrap();
        let settings = settings_section(&store);
        assert!(store.quit_and_wait());
        let logs = tempfile::tempdir().unwrap();
        let pool = pool();
        let (opener, opened) = recording_opener();
        let folders = Folders::new(&pool.sender(), opener);
        assert!(folders.write_diagnostics(|| Request {
            settings,
            ..request(logs.path(), || "report".into())
        }));
        opened.recv_timeout(PATIENCE).unwrap();
        let text = fs::read_to_string(logs.path().join(NAME)).unwrap();
        assert!(text.contains("video.vsync = false # file"), "{text}");
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("password"), "{text}");
        assert!(!text.contains("token"), "{text}");
    }

    fn mode(width: u32, height: u32, bit_depth: u16, refresh_millihertz: u32) -> VideoModeInfo {
        VideoModeInfo {
            size: PixelSize::new(width, height),
            bit_depth,
            refresh_millihertz,
        }
    }

    fn monitor(name: Option<&str>, video_modes: Vec<VideoModeInfo>) -> MonitorInfo {
        MonitorInfo {
            name: name.map(str::to_owned),
            position: (0, 0),
            size: PixelSize::new(1920, 1080),
            work_area: None,
            scale_factor: 1.0,
            refresh_millihertz: Some(60_000),
            video_modes,
            primary: false,
            current: false,
        }
    }

    /// PLAT-062: `Display Modes` lists each monitor in the OS's order with its name, current size, refresh rate
    /// and scale factor, then its video modes without duplicates, largest first.
    #[test]
    fn plat_062_display_modes_list_each_monitor_with_sorted_unique_modes() {
        let first = MonitorInfo {
            size: PixelSize::new(2560, 1440),
            scale_factor: 1.25,
            refresh_millihertz: Some(143_998),
            primary: true,
            current: true,
            ..monitor(
                Some("Synthetic A"),
                vec![
                    mode(1280, 720, 32, 60_000),
                    mode(2560, 1440, 32, 59_951),
                    mode(2560, 1440, 32, 143_998),
                    mode(1280, 720, 32, 60_000),
                    mode(2560, 1440, 24, 143_998),
                    mode(1920, 1080, 32, 60_000),
                    mode(2560, 1440, 32, 143_998),
                ],
            )
        };
        let second = MonitorInfo {
            refresh_millihertz: None,
            ..monitor(None, Vec::new())
        };
        let text = display_modes_section(&Ok(vec![first, second]));
        assert_eq!(
            text,
            "Monitor 0: Synthetic A (primary, current)\n\
             \x20 Current: 2560x1440 @ 143.998 Hz, scale factor 1.25\n\
             \x20 Video modes (5):\n\
             \x20   2560x1440, 32-bit, 143.998 Hz\n\
             \x20   2560x1440, 24-bit, 143.998 Hz\n\
             \x20   2560x1440, 32-bit, 59.951 Hz\n\
             \x20   1920x1080, 32-bit, 60.000 Hz\n\
             \x20   1280x720, 32-bit, 60.000 Hz\n\
             Monitor 1: (unnamed)\n\
             \x20 Current: 1920x1080 @ unknown refresh rate, scale factor 1\n\
             \x20 Video modes: none reported\n"
        );
    }

    /// PLAT-062: without monitors the section says why instead of failing the report.
    #[test]
    fn plat_062_display_modes_say_why_there_are_none() {
        assert_eq!(
            display_modes_section(&Err("no display server reachable: synthetic".into())),
            "unavailable (no display server reachable: synthetic)"
        );
        assert_eq!(
            display_modes_section(&Ok(Vec::new())),
            "unavailable (the OS reports no monitors)"
        );
    }

    /// PLAT-062: `Audio Devices` names the host, lists each output device with the default one marked and its
    /// default configuration, and turns failures into lines of the section.
    #[test]
    fn plat_062_audio_devices_mark_the_default_and_print_errors() {
        let devices = OutputDevices {
            host: "Synthetic Host".into(),
            devices: vec![
                OutputDeviceInfo {
                    name: "Speakers".into(),
                    default: false,
                    config: Some(Ok(OutputConfigInfo {
                        sample_rate: 44_100,
                        channels: 2,
                        format: "i16".into(),
                    })),
                },
                OutputDeviceInfo {
                    name: "Headset".into(),
                    default: true,
                    config: Some(Ok(OutputConfigInfo {
                        sample_rate: 48_000,
                        channels: 6,
                        format: "f32".into(),
                    })),
                },
                OutputDeviceInfo {
                    name: "Busy".into(),
                    default: false,
                    config: Some(Err("device busy".into())),
                },
                OutputDeviceInfo {
                    name: "Not opened".into(),
                    default: false,
                    config: None,
                },
            ],
        };
        assert_eq!(
            audio_devices_section(&Ok(devices)),
            "Host: Synthetic Host\n\
             Device 0: Speakers\n\
             \x20 Default config: 44100 Hz, 2 channels, i16\n\
             Device 1: Headset (default)\n\
             \x20 Default config: 48000 Hz, 6 channels, f32\n\
             Device 2: Busy\n\
             \x20 Default config: unavailable (device busy)\n\
             Device 3: Not opened\n\
             \x20 Default config: not read while the client's audio output is open\n"
        );
        assert_eq!(
            audio_devices_section(&Ok(OutputDevices {
                host: "Synthetic Host".into(),
                devices: Vec::new(),
            })),
            "Host: Synthetic Host\nNo output devices.\n"
        );
        assert_eq!(
            audio_devices_section(&Err("cannot list the Synthetic Host output devices: gone".into())),
            "unavailable (cannot list the Synthetic Host output devices: gone)"
        );
    }

    /// SET-074: after the write the opener is called with the logs folder, which by then holds the report; a
    /// failing opener is logged and leaves the report in place.
    #[test]
    fn set_074_the_logs_folder_is_opened_after_the_write() {
        let folder = tempfile::tempdir().unwrap();
        let pool = pool();
        let (opener, opened) = recording_opener();
        let folders = Folders::new(&pool.sender(), opener);
        assert!(folders.write_diagnostics(|| request(folder.path(), || "report".into())));
        let (path, _, files) = opened.recv_timeout(PATIENCE).unwrap();
        assert_eq!(path, folder.path());
        assert_eq!(files, [NAME]);

        let failing: Opener = Arc::new(|_: &Path| Err(io::Error::other("synthetic opener failure")));
        let other = tempfile::tempdir().unwrap();
        let folders = Folders::new(&pool.sender(), failing);
        assert!(folders.write_diagnostics(|| request(other.path(), || "report".into())));
        wait_idle(&folders);
        assert!(other.path().join(NAME).is_file());
    }
}
