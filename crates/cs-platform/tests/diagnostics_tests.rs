//! Unit tests for `cs_platform::diagnostics` (PLAT-062).

use std::process::ExitCode;

use cs_platform::diagnostics::{
    DiagnosticSection, DiagnosticsConfig, DiagnosticsReport, handle_diagnostics_flag_to, has_diagnostics_flag,
};

/// GPU enumeration creates a graphics instance. Some drivers crash when two tests do that at once,
/// so the tests that enumerate adapters take this lock.
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn gpu_lock() -> std::sync::MutexGuard<'static, ()> {
    GPU.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn has_diagnostics_flag_detection() {
    assert!(has_diagnostics_flag(["--diagnostics"]));
    assert!(has_diagnostics_flag(["--verbose", "--diagnostics", "--other"]));
    assert!(!has_diagnostics_flag(["--verbose", "--other"]));
    assert!(!has_diagnostics_flag(["--", "--diagnostics"]));
    assert!(!has_diagnostics_flag::<[&str; 0], _>([]));
}

#[test]
fn diagnostics_report_includes_system_gpu_and_extra_sections() {
    let _gpu = gpu_lock();
    let config = DiagnosticsConfig::for_program("cs-client", "0.1.0")
        .with_section(DiagnosticSection::text(
            "Display Modes",
            "1920x1080 @ 60 Hz\n2560x1440 @ 144 Hz",
        ))
        .with_section(DiagnosticSection::text(
            "Audio Devices",
            "Default Output (48000 Hz, stereo)",
        ))
        .with_section(DiagnosticSection::key_values(
            "Effective Configuration",
            [("log.level", "info"), ("video.vsync", "true")],
        ));

    let report = DiagnosticsReport::collect(&config);
    let text = report.format_text();

    assert!(text.contains("Program: cs-client 0.1.0"));
    assert!(text.contains("[OS]"));
    assert!(text.contains("Architecture:"));
    assert!(text.contains("[CPU]"));
    assert!(text.contains("Cores:"));
    assert!(text.contains("[Memory]"));
    assert!(text.contains("Total:"));
    assert!(text.contains("[GPU Adapters]"));
    if report.gpu_adapters.is_empty() {
        assert!(text.contains("No GPU adapters available"));
    } else {
        assert!(text.contains("Adapter 0:"));
        assert!(text.contains("Features:"));
    }
    assert!(text.contains("[Display Modes]"));
    assert!(text.contains("1920x1080 @ 60 Hz"));
    assert!(text.contains("[Audio Devices]"));
    assert!(text.contains("Default Output (48000 Hz, stereo)"));
    assert!(text.contains("[Effective Configuration]"));
    assert!(text.contains("log.level: info"));
    assert!(text.contains("video.vsync: true"));
}

#[test]
fn handle_diagnostics_flag_prints_and_returns_success() {
    let _gpu = gpu_lock();
    let mut buf = Vec::new();
    let code = handle_diagnostics_flag_to(["--diagnostics"], &mut buf, || {
        DiagnosticsConfig::for_program("cs-test", "0.1.0")
            .with_section(DiagnosticSection::text("Display Modes", "headless"))
    });
    assert_eq!(code, Some(ExitCode::SUCCESS));
    let output = String::from_utf8(buf).unwrap();
    assert!(output.contains("Crescent Siege Diagnostics Report"));
    assert!(output.contains("[Display Modes]"));
    assert!(output.contains("headless"));

    let mut skipped_buf = Vec::new();
    let skipped = handle_diagnostics_flag_to(["--normal"], &mut skipped_buf, || {
        panic!("config builder must not be called when --diagnostics is absent");
    });
    assert_eq!(skipped, None);
    assert!(skipped_buf.is_empty());
}

#[test]
fn empty_gpu_list_reports_no_adapters_available() {
    let mut report = DiagnosticsReport::collect(&DiagnosticsConfig {
        enumerate_gpu: false,
        ..DiagnosticsConfig::default()
    });
    report.gpu_adapters.clear();
    report.gpu_note = None;

    let text = report.format_text();
    assert!(text.contains("[GPU Adapters]"));
    assert!(text.contains("No GPU adapters available."));
}
