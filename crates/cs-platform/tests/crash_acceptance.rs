//! Acceptance test T-PLAT-06 (ARCH-122, ARCH-123, PLAT-061, PLAT-062).
//!
//! Spawns child processes to verify:
//! 1. A forced panic writes a local `crash-<yyyymmdd>-<hhmmss>.txt` report containing a backtrace,
//!    system/GPU metadata, and the last log lines, and containing NO secret value.
//! 2. `pending_reports` discovers the report and `mark_shown` marks it as offered.
//! 3. `--diagnostics` prints a diagnostics report and exits with code 0.
//! 4. A fatal signal writes a report and preserves the native exit status.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use cs_platform::crash::{MODULE_NAMES_SECTION, add_module_names};
use cs_platform::crash::{is_crash_report_filename, mark_shown, pending_reports};
use cs_platform::log::{REDACTED, parse_log_file_name};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cs-platform-t-plat-06-{}-{}-{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_crash_demo(args: &[&str]) -> io::Result<Output> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let cargo = env!("CARGO");
    let mut cmd = Command::new(cargo);
    cmd.arg("run")
        .arg("--quiet")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--example")
        .arg("crash_demo")
        .arg("--");
    cmd.args(args);
    // Ensure Backtrace::force_capture works even when RUST_BACKTRACE is not set.
    cmd.env_remove("RUST_BACKTRACE");
    cmd.env_remove("RUST_LIB_BACKTRACE");
    cmd.output()
}

/// T-PLAT-06 (ARCH-122, ARCH-123, PLAT-061, PLAT-062):
/// forced panic writes a crash report with backtrace + last log lines and no secrets;
/// `pending_reports` finds it and `mark_shown` clears it;
/// `--diagnostics` prints the report and exits with code 0.
#[test]
fn t_plat_06_forced_panic_crash_report_and_diagnostics() {
    // Part 1: forced panic in child process writes a crash report.
    let tmp = TempDir::new("panic").unwrap();
    let secret_value = "SUPER-SECRET-PASSWORD-TICKET-987654321";
    let gpu_label = "T-PLAT-06 Test GPU (Vulkan)";

    let panic_output = run_crash_demo(&[
        "--logs-dir",
        tmp.path().to_str().unwrap(),
        "--secret",
        secret_value,
        "--gpu",
        gpu_label,
    ])
    .unwrap();
    assert!(
        !panic_output.status.success(),
        "crash_demo should exit non-zero on forced panic"
    );

    // `pending_reports` finds the newly written crash report.
    let pending = pending_reports(tmp.path()).unwrap();
    assert_eq!(
        pending.len(),
        1,
        "expected exactly one pending crash report in {}, found {pending:?}",
        tmp.path().display()
    );

    let report_path = &pending[0];
    let filename = report_path.file_name().unwrap().to_str().unwrap();
    assert!(
        is_crash_report_filename(filename),
        "unexpected filename: {filename}"
    );
    assert!(
        filename
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-')),
        "filename violates PLAT-033: {filename}"
    );

    let report_text = fs::read_to_string(report_path).unwrap();

    // Verify required metadata, panic details, backtrace, and recent log lines.
    assert!(
        report_text.contains("crash-demo"),
        "missing program name:\n{report_text}"
    );
    assert!(
        report_text.contains(std::env::consts::ARCH),
        "missing CPU arch:\n{report_text}"
    );
    assert!(
        report_text.contains(gpu_label),
        "missing updated GPU string:\n{report_text}"
    );
    assert!(
        report_text.contains("forced panic for T-PLAT-06"),
        "missing panic message:\n{report_text}"
    );
    assert!(
        report_text.contains("crash_demo.rs"),
        "missing panic location:\n{report_text}"
    );
    assert!(
        report_text.contains("--- Backtrace ---")
            && (report_text.contains("trigger_forced_panic") || report_text.contains("0:")),
        "missing captured backtrace frames:\n{report_text}"
    );
    assert!(
        report_text.contains("crash-demo startup complete"),
        "missing ring-buffer log line:\n{report_text}"
    );
    assert!(
        report_text.contains("about to trigger forced panic for T-PLAT-06"),
        "missing final ring-buffer log line:\n{report_text}"
    );
    assert!(
        report_text.contains(REDACTED),
        "expected [redacted] marker in report:\n{report_text}"
    );
    // SET-075: the frame the demo recorded; the zone it never set is absent.
    assert!(report_text.contains("\nframe: 7\n"), "{report_text}");
    assert!(report_text.contains("\nzone: (absent)\n"), "{report_text}");

    // ARCH-123: neither the crash report nor the log file may contain the secret.
    assert!(
        !report_text.contains(secret_value),
        "SECRET LEAKED into crash report:\n{report_text}"
    );
    let log_path = fs::read_dir(tmp.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| parse_log_file_name("crash-demo", name))
                .is_some_and(|(_, part)| part.get() == 1)
        })
        .expect("expected a timestamped crash-demo log");
    let log_file_text = fs::read_to_string(log_path).unwrap();
    assert!(
        !log_file_text.contains(secret_value),
        "SECRET LEAKED into log file:\n{log_file_text}"
    );
    assert!(log_file_text.contains(REDACTED));
    // ENG-041: the last line queued before the panic reached the log file through `cs-log`.
    assert!(
        log_file_text.contains("about to trigger forced panic for T-PLAT-06"),
        "{log_file_text}"
    );

    // PLAT-061: mark_shown records that the player was offered the report.
    mark_shown(report_path).unwrap();
    assert!(
        pending_reports(tmp.path()).unwrap().is_empty(),
        "report should no longer be pending after mark_shown"
    );
    assert!(report_path.exists(), "report file must remain on disk");

    // Part 2: `--diagnostics` prints the report and exits with code 0.
    let diag_output = run_crash_demo(&["--diagnostics"]).unwrap();
    assert_eq!(
        diag_output.status.code(),
        Some(0),
        "--diagnostics must exit with code 0; stderr: {}",
        String::from_utf8_lossy(&diag_output.stderr)
    );

    let stdout = String::from_utf8(diag_output.stdout).unwrap();
    assert!(
        stdout.contains("Crescent Siege Diagnostics Report"),
        "stdout:\n{stdout}"
    );
    assert!(stdout.contains("[OS]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[CPU]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[Memory]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[GPU Adapters]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[Display Modes]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[Audio Devices]"), "stdout:\n{stdout}");
    assert!(stdout.contains("[Effective Configuration]"), "stdout:\n{stdout}");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn t_plat_06_fatal_signal_writes_report_and_keeps_signal_exit_status() {
    use std::os::unix::process::ExitStatusExt as _;

    let tmp = TempDir::new("signal").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "fatal_signal_child", "--ignored"])
        .env("CS_TEST_CRASH_DIR", tmp.path())
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{output:?}");

    let reports = pending_reports(tmp.path()).unwrap();
    let [report] = reports.as_slice() else {
        panic!("expected one fatal signal report: {reports:?}");
    };
    let filename = report.file_name().unwrap().to_str().unwrap();
    assert_eq!(filename.len(), "crash-yyyymmdd-hhmmss.txt".len());
    assert!(is_crash_report_filename(filename));
    let contents = fs::read_to_string(report).unwrap();
    assert!(contents.contains(concat!("fatal-signal-test ", env!("CARGO_PKG_VERSION"))));
    assert!(contents.contains("SIGABRT"));
    assert!(contents.contains(&format!("Signal number: {}", libc::SIGABRT)));
    if cfg!(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )) {
        assert!(contents.contains("Instruction pointer: 0x"));
    }
    // SET-075: on Linux the handler keeps the crashed process's executable mappings, and the next start names the
    // module that held the instruction pointer (raise, in the C library).
    if cfg!(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )) {
        assert!(
            contents.contains("--- Modules (executable mappings"),
            "{contents}"
        );
        assert!(!contents.contains(MODULE_NAMES_SECTION), "{contents}");
        add_module_names(tmp.path()).unwrap();
        let named = fs::read_to_string(report).unwrap();
        assert!(named.starts_with(&contents), "{named}");
        let section = named.split_once(MODULE_NAMES_SECTION).unwrap().1;
        let line = section
            .lines()
            .find(|line| line.starts_with("Instruction pointer: 0x"))
            .unwrap_or_else(|| panic!("{named}"));
        assert!(!line.contains("(not in a listed module)"), "{named}");
        assert!(line.contains("+0x"), "{named}");
        add_module_names(tmp.path()).unwrap();
        assert_eq!(fs::read_to_string(report).unwrap(), named);
    }
    mark_shown(report).unwrap();
    assert!(report.with_extension("txt.seen").is_file());
    assert!(pending_reports(tmp.path()).unwrap().is_empty());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
#[ignore = "runs as a subprocess of the fatal signal acceptance test"]
#[allow(unsafe_code)]
fn fatal_signal_child() {
    let Some(logs) = std::env::var_os("CS_TEST_CRASH_DIR") else {
        return;
    };
    // SAFETY: this subprocess disables core files and raises a signal on itself.
    unsafe {
        let limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(libc::setrlimit(libc::RLIMIT_CORE, &limit), 0);
    }
    cs_platform::crash::install_panic_hook(cs_platform::crash::CrashSettings::new(
        "fatal-signal-test",
        env!("CARGO_PKG_VERSION"),
        logs,
    ));
    unsafe { libc::raise(libc::SIGABRT) };
    panic!("fatal signal handler returned");
}
