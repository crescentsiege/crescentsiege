//! Unit tests for `cs_platform::crash` (ARCH-122, ARCH-123, PLAT-032, PLAT-033, PLAT-061).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cs_platform::crash::{
    CrashContext, CrashError, CrashReportData, SystemFacts, clear_gpu_description, format_crash_report,
    gpu_description, is_crash_report_filename, mark_shown, pending_reports, set_gpu_description,
    write_crash_report_file,
};
use time::OffsetDateTime;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cs-platform-crash-test-{}-{}-{}",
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

#[test]
fn pending_reports_returns_empty_for_missing_directory() {
    let tmp = TempDir::new("missing").unwrap();
    let nonexistent = tmp.path().join("does-not-exist");
    let reports = pending_reports(&nonexistent).unwrap();
    assert!(reports.is_empty());
}

#[test]
fn write_list_and_mark_shown_lifecycle() {
    let tmp = TempDir::new("lifecycle").unwrap();
    let now = OffsetDateTime::now_utc();

    // Non-crash files in the same logs folder must be ignored.
    fs::write(tmp.path().join("crescentsiege.log"), b"normal log\n").unwrap();
    fs::write(tmp.path().join("notes.txt"), b"unrelated\n").unwrap();

    let first = write_crash_report_file(tmp.path(), now, "report one\n").unwrap();
    let second = write_crash_report_file(tmp.path(), now, "report two\n").unwrap();

    assert_ne!(
        first, second,
        "same-timestamp collisions must produce unique filenames"
    );

    // Filenames obey PLAT-033 ([a-z0-9._-]) and crash-*.txt convention.
    for path in [&first, &second] {
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(is_crash_report_filename(name), "unexpected filename: {name}");
        assert!(
            name.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-')),
            "non-PLAT-033 filename: {name}"
        );
    }

    let pending = pending_reports(tmp.path()).unwrap();
    assert_eq!(pending.len(), 2);
    assert!(pending.contains(&first));
    assert!(pending.contains(&second));

    // Marking the first shown removes it from pending while keeping the file on disk.
    mark_shown(&first).unwrap();
    assert!(first.exists());
    assert_eq!(pending_reports(tmp.path()).unwrap(), vec![second.clone()]);

    // Marking shown is idempotent.
    mark_shown(&first).unwrap();
    mark_shown(&second).unwrap();
    assert!(pending_reports(tmp.path()).unwrap().is_empty());
    assert!(second.exists());
}

#[test]
fn invalid_utf8_shown_ledger_returns_error_without_panicking() {
    let tmp = TempDir::new("corrupt-ledger").unwrap();
    fs::write(tmp.path().join("shown-reports.txt"), [0xFF, 0xFE, 0x00]).unwrap();
    let res = pending_reports(tmp.path());
    assert!(matches!(res, Err(CrashError::InvalidLedgerUtf8(_))));
}

#[test]
fn format_crash_report_contains_all_required_sections() {
    let context = CrashContext::new();
    context.set_gpu("Test Adapter".to_owned(), "Vulkan".to_owned(), String::new());
    let data = CrashReportData {
        program_name: "cs-client".to_owned(),
        program_version: "0.1.0".to_owned(),
        build_id: None,
        target: "x86_64-unknown-linux-gnu".to_owned(),
        timestamp_utc: "2026-11-30T15:00:00.000Z".to_owned(),
        cpu_arch: "x86_64".to_owned(),
        system: SystemFacts {
            os: "Linux 6.1".to_owned(),
            ..SystemFacts::default()
        },
        context: context.snapshot(),
        uptime: None,
        thread_name: "main".to_owned(),
        panic_message: "simulated crash".to_owned(),
        panic_location: "src/main.rs:42:5".to_owned(),
        backtrace: "0: demo::crash\n1: main".to_owned(),
        recent_logs: vec![
            "INFO startup complete".to_owned(),
            "INFO token=[redacted]".to_owned(),
        ],
    };

    let text = format_crash_report(&data);
    assert!(text.contains("program: cs-client\nversion: 0.1.0\n"));
    assert!(text.contains("Linux 6.1"));
    assert!(text.contains("x86_64"));
    assert!(text.contains("gpu_adapter: Test Adapter\ngpu_backend: Vulkan\n"));
    assert!(text.contains("simulated crash"));
    assert!(text.contains("src/main.rs:42:5"));
    assert!(text.contains("0: demo::crash"));
    assert!(text.contains("INFO startup complete"));
    assert!(text.contains("INFO token=[redacted]"));
}

#[test]
fn gpu_description_can_be_updated_later() {
    clear_gpu_description();
    assert_eq!(gpu_description(), None);
    set_gpu_description("Mock GPU 9000 (Vulkan)");
    assert_eq!(gpu_description().as_deref(), Some("Mock GPU 9000 (Vulkan)"));
    clear_gpu_description();
}
