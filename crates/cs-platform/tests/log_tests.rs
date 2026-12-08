//! Unit and acceptance tests for `cs_platform::log` (ARCH-120, ARCH-123, PLAT-033, PLAT-060, SET-073).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use time::macros::datetime;

use cs_platform::log::{
    DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_FILES, DEFAULT_RING_BUFFER_LINES, LogError, LogRingBuffer,
    LogSettings, REDACTED, RotatingFileWriter, Secret, build_subscriber, parse_log_file_name,
};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cs-platform-log-test-{}-{}-{}",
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

fn list_log_files(dir: &Path, prefix: &str) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with(prefix) && name.ends_with(".log") {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

#[test]
fn defaults_match_spec() {
    let settings = LogSettings::default();
    assert_eq!(settings.max_files, 5);
    assert_eq!(settings.max_files, DEFAULT_MAX_FILES);
    assert_eq!(settings.max_file_bytes, 10 * 1024 * 1024);
    assert_eq!(settings.max_file_bytes, DEFAULT_MAX_FILE_BYTES);
    assert_eq!(settings.ring_buffer_lines, 200);
    assert_eq!(settings.ring_buffer_lines, DEFAULT_RING_BUFFER_LINES);
}

#[test]
fn secret_redacts_debug_and_display() {
    let password = Secret::new("hunter2-super-secret".to_owned());
    let ticket = Secret::new(987_654_321u64);

    assert_eq!(format!("{password}"), REDACTED);
    assert_eq!(format!("{password:?}"), REDACTED);
    assert_eq!(format!("{ticket}"), REDACTED);
    assert_eq!(format!("{ticket:?}"), REDACTED);
    assert!(!format!("{password:?}").contains("hunter2"));
    assert_eq!(password.expose(), "hunter2-super-secret");
    assert_eq!(ticket.into_inner(), 987_654_321u64);
}

/// Acceptance test: writing past the size limit rotates, and never more than the configured
/// count of files remain (ARCH-120, PLAT-060, PLAT-033).
#[test]
fn log_rotation_respects_size_and_file_count() {
    let tmp = TempDir::new("rotation").unwrap();
    let max_bytes = 1024 * 1024;
    let max_files = 3usize;

    let started = datetime!(2026-12-03 12:34:56.789 -05:00);
    let mut writer = RotatingFileWriter::new_at(tmp.path(), "client", max_bytes, max_files, started).unwrap();
    let record = vec![b'x'; max_bytes as usize];
    assert_eq!(
        writer.active_path(),
        tmp.path().join("client-20261203-123456.log")
    );
    writer.write_all(&record).unwrap();
    assert_eq!(writer.current_size(), max_bytes);
    assert_eq!(list_log_files(tmp.path(), "client").unwrap().len(), 1);

    for part in 2..=5 {
        writer.write_all(&record).unwrap();
        writer.flush().unwrap();
        assert_eq!(
            writer.active_path(),
            tmp.path().join(format!("client-20261203-123456-{part}.log"))
        );
        assert_eq!(writer.current_size(), max_bytes);
        assert!(list_log_files(tmp.path(), "client").unwrap().len() <= max_files);
    }

    let final_files = list_log_files(tmp.path(), "client").unwrap();
    assert_eq!(
        final_files,
        [
            "client-20261203-123456-3.log",
            "client-20261203-123456-4.log",
            "client-20261203-123456-5.log",
        ]
    );
    for name in &final_files {
        assert_eq!(fs::metadata(tmp.path().join(name)).unwrap().len(), max_bytes);
    }
}

#[test]
fn log_rotation_with_single_file_keeps_latest_part() {
    let tmp = TempDir::new("single-file").unwrap();
    let started = datetime!(2026-12-03 12:34:56 UTC);
    let mut writer = RotatingFileWriter::new_at(tmp.path(), "single", 5, 1, started).unwrap();

    writer.write_all(b"old!\n").unwrap();
    writer.write_all(b"new!\n").unwrap();
    writer.flush().unwrap();

    let files = list_log_files(tmp.path(), "single").unwrap();
    assert_eq!(files, ["single-20261203-123456-2.log"]);
    assert_eq!(fs::read_to_string(writer.active_path()).unwrap(), "new!\n");
}

#[test]
fn oversized_event_continues_in_later_parts_without_exceeding_size() {
    let tmp = TempDir::new("large-event").unwrap();
    let started = datetime!(2026-12-03 12:34:56 UTC);
    let mut writer = RotatingFileWriter::new_at(tmp.path(), "client", 8, 3, started).unwrap();
    writer.write_all(b"heading\n    one\n    two\n").unwrap();
    assert_eq!(fs::read(writer.rotated_path(1)).unwrap(), b"heading\n");
    assert_eq!(fs::read(writer.rotated_path(2)).unwrap(), b"    one\n");
    assert_eq!(fs::read(writer.rotated_path(3)).unwrap(), b"    two\n");
    assert_eq!(
        writer.write_all(b"too long\n").unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(fs::read(writer.active_path()).unwrap(), b"    two\n");
}

#[test]
fn log_rotation_via_tracing_subscriber_and_ring_buffer() {
    let tmp = TempDir::new("tracing-rotation").unwrap();
    let settings = LogSettings {
        level: "warn".to_owned(),
        filter: Some("log_tests=debug".to_owned()),
        console: false,
        file_dir: Some(tmp.path().to_path_buf()),
        file_prefix: "app".to_owned(),
        max_file_bytes: 256,
        max_files: 4,
        ring_buffer_lines: 5,
        queue_lines: 0,
    };

    let (subscriber, guard) = build_subscriber(&settings).unwrap();
    let secret = Secret::new("top-secret-session-token-xyz".to_owned());

    tracing::subscriber::with_default(subscriber, || {
        // Filtered out (target is `other_mod`, base level is `warn`).
        tracing::info!(target: "other_mod", "should_not_appear");

        // Included because `log_tests=debug` overrides base level `warn`.
        for i in 0..20 {
            tracing::debug!(index = i, token = %secret, debug_token = ?secret, "event line");
        }
    });
    guard.flush().unwrap();

    // Ring buffer retains exactly the last 5 lines and never leaks the secret.
    let recent = guard.recent_lines();
    assert_eq!(recent.len(), 5);
    assert!(recent.iter().all(|l| !l.contains("top-secret-session-token-xyz")));
    assert!(recent.iter().all(|l| l.contains(REDACTED)));
    assert!(recent.iter().all(|l| !l.contains("should_not_appear")));
    assert!(recent.last().unwrap().contains("index=19"));

    // File output rotated and never exceeds max_files.
    let files = list_log_files(tmp.path(), "app").unwrap();
    assert!(
        files.len() >= 2,
        "expected rotation to create at least 2 files, got {files:?}"
    );
    assert!(files.len() <= 4, "expected at most 4 files, got {files:?}");
    for name in &files {
        let text = fs::read_to_string(tmp.path().join(name)).unwrap();
        assert!(!text.contains("top-secret-session-token-xyz"));
        assert!(!text.contains("should_not_appear"));
    }
}

#[test]
fn ring_buffer_evicts_oldest_lines() {
    let ring = LogRingBuffer::new(3);
    ring.push_line("one");
    ring.push_line("two");
    ring.push_line("three");
    ring.push_line("four");
    assert_eq!(ring.snapshot(), vec!["two", "three", "four"]);

    ring.push_chunk(b"five\nsix\r\n");
    assert_eq!(ring.snapshot(), vec!["four", "five", "six"]);
}

#[test]
fn invalid_settings_return_errors_without_panicking() {
    let tmp = TempDir::new("invalid").unwrap();

    // Invalid EnvFilter directive.
    let bad_filter = LogSettings {
        level: "info".to_owned(),
        filter: Some("invalid[[[filter".to_owned()),
        ..LogSettings::default()
    };
    assert!(matches!(
        build_subscriber(&bad_filter),
        Err(LogError::InvalidFilter(_))
    ));

    // Uppercase or path-traversal file prefix rejected (PLAT-033 / ARCH-121).
    for bad_prefix in ["", "UpperCase", "../escape", ".hidden", "has space"] {
        let res = RotatingFileWriter::new(tmp.path(), bad_prefix, 1024, 3);
        assert!(
            matches!(res, Err(LogError::InvalidFilePrefix(_))),
            "expected InvalidFilePrefix for {bad_prefix:?}"
        );
    }

    assert!(matches!(
        RotatingFileWriter::new(tmp.path(), "ok", 0, 3),
        Err(LogError::InvalidMaxFileBytes)
    ));
    assert!(matches!(
        RotatingFileWriter::new(tmp.path(), "ok", 1024, 0),
        Err(LogError::InvalidMaxFiles)
    ));
}

#[test]
fn two_sessions_prune_at_start_and_rotation_by_timestamp_and_numeric_part() {
    let tmp = TempDir::new("two-sessions").unwrap();
    let first = datetime!(2026-12-03 12:34:56 -05:00);
    let second = datetime!(2026-12-04 09:10:11 -05:00);
    let unrelated = [
        "srv.log",
        "srv.1.log",
        "srv-extra-20261201-000000.log",
        "srv-20261203-123456-01.log",
        "srv-20261203-12345.log",
        "srv-20261203-123456-123456789012345678901234567890.log",
        "srv-20261303-123456.log",
        "client-20261201-000000.log",
    ];
    for name in unrelated {
        fs::write(tmp.path().join(name), b"unrelated\n").unwrap();
    }
    let directory = tmp.path().join("srv-20261201-000000.log");
    fs::create_dir(&directory).unwrap();

    {
        let mut writer = RotatingFileWriter::new_at(tmp.path(), "srv", 3, 11, first).unwrap();
        for _ in 0..11 {
            writer.write_all(b"hi\n").unwrap();
        }
        assert_eq!(
            writer.active_path(),
            tmp.path().join("srv-20261203-123456-11.log")
        );
    }
    let files = || {
        list_log_files(tmp.path(), "srv")
            .unwrap()
            .into_iter()
            .filter(|name| parse_log_file_name("srv", name).is_some() && tmp.path().join(name).is_file())
            .collect::<Vec<_>>()
    };
    assert_eq!(files().len(), 11);

    let mut writer = RotatingFileWriter::new_at(tmp.path(), "srv", 3, 3, second).unwrap();
    assert_eq!(
        files(),
        [
            "srv-20261203-123456-10.log",
            "srv-20261203-123456-11.log",
            "srv-20261204-091011.log",
        ]
    );
    writer.write_all(b"a!\n").unwrap();
    writer.write_all(b"b!\n").unwrap();
    assert_eq!(
        files(),
        [
            "srv-20261203-123456-11.log",
            "srv-20261204-091011-2.log",
            "srv-20261204-091011.log",
        ]
    );
    writer.write_all(b"c!\n").unwrap();
    assert_eq!(
        files(),
        [
            "srv-20261204-091011-2.log",
            "srv-20261204-091011-3.log",
            "srv-20261204-091011.log",
        ]
    );
    assert_eq!(fs::read_to_string(writer.active_path()).unwrap(), "c!\n");
    for name in unrelated {
        assert_eq!(fs::read(tmp.path().join(name)).unwrap(), b"unrelated\n");
    }
    assert!(directory.is_dir());
}

#[test]
fn same_second_writers_preserve_active_files_and_never_overwrite_parts() {
    let tmp = TempDir::new("same-second").unwrap();
    let started = datetime!(2026-12-03 12:34:56 UTC);
    let mut first = RotatingFileWriter::new_at(tmp.path(), "srv", 2, 1, started).unwrap();
    first.write_all(b"a\n").unwrap();
    let mut second = RotatingFileWriter::new_at(tmp.path(), "srv", 2, 1, started).unwrap();
    assert_eq!(fs::read(first.active_path()).unwrap(), b"a\n");
    assert_eq!(second.active_path(), tmp.path().join("srv-20261203-123456-2.log"));
    second.write_all(b"b\n").unwrap();
    drop(first);
    second.write_all(b"c\n").unwrap();
    assert_eq!(
        list_log_files(tmp.path(), "srv").unwrap(),
        ["srv-20261203-123456-3.log"]
    );
    assert_eq!(fs::read(second.active_path()).unwrap(), b"c\n");
}

#[test]
fn tracing_files_use_utc_milliseconds_and_cap_utf8_continuations() {
    use time::OffsetDateTime;
    use time::format_description::well_known::Rfc3339;

    let tmp = TempDir::new("format").unwrap();
    let settings = LogSettings {
        console: false,
        file_dir: Some(tmp.path().to_owned()),
        file_prefix: "client".to_owned(),
        ..LogSettings::default()
    };
    let (subscriber, guard) = build_subscriber(&settings).unwrap();
    let before = OffsetDateTime::now_utc();
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!(target: "custom-target", "first
second
{}
last", "€".repeat(1400));
        tracing::info!("{}", "a".repeat(5000));
    });
    let after = OffsetDateTime::now_utc();
    guard.flush().unwrap();

    let files = list_log_files(tmp.path(), "client").unwrap();
    let text = fs::read_to_string(tmp.path().join(&files[0])).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 5);
    let (stamp, event) = lines[0].split_once(' ').unwrap();
    let parsed = OffsetDateTime::parse(stamp, &Rfc3339).unwrap();
    assert_eq!(stamp.len(), 24);
    assert!(stamp.ends_with('Z'));
    assert!(
        (before.unix_timestamp_nanos() / 1_000_000..=after.unix_timestamp_nanos() / 1_000_000)
            .contains(&(parsed.unix_timestamp_nanos() / 1_000_000))
    );
    assert_eq!(event, "WARN log_tests first");
    assert_eq!(lines[1], "    second");
    assert_eq!(lines[2], format!("    {}", "€".repeat(1364)));
    assert_eq!(lines[3], "    last");
    assert_eq!(lines[4].len(), 4096);
    assert_eq!(lines[4].get(24..40), Some(" INFO log_tests "));
}

#[test]
fn concurrent_logging_rotates_without_exceeding_file_count() {
    let tmp = TempDir::new("concurrent").unwrap();
    let settings = LogSettings {
        level: "info".to_owned(),
        filter: None,
        console: false,
        file_dir: Some(tmp.path().to_path_buf()),
        file_prefix: "mt".to_owned(),
        max_file_bytes: 512,
        max_files: 3,
        ring_buffer_lines: 30,
        queue_lines: 0,
    };
    let (subscriber, guard) = build_subscriber(&settings).unwrap();
    let dispatch = tracing::Dispatch::new(subscriber);

    std::thread::scope(|scope| {
        for thread_idx in 0..4 {
            let d = dispatch.clone();
            scope.spawn(move || {
                tracing::dispatcher::with_default(&d, || {
                    for msg_idx in 0..25 {
                        tracing::info!(thread = thread_idx, msg = msg_idx, "concurrent log event");
                    }
                });
            });
        }
    });
    guard.flush().unwrap();

    assert_eq!(guard.recent_lines().len(), 30);
    let files = list_log_files(tmp.path(), "mt").unwrap();
    assert!(!files.is_empty());
    assert!(files.len() <= 3, "expected at most 3 files, got {files:?}");
    for name in &files {
        // Every file must remain valid UTF-8.
        let content = fs::read_to_string(tmp.path().join(name)).unwrap();
        assert!(!content.is_empty());
    }
}
