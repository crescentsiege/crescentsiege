//! Small helper binary exercising logging, `Secret<T>` redaction, crash reports on
//! panic, and `--diagnostics` (T-PLAT-06, ARCH-122, ARCH-123, PLAT-061, PLAT-062).

use std::path::PathBuf;
use std::process::ExitCode;

use cs_platform::crash::{CrashSettings, install_panic_hook, set_gpu_description};
use cs_platform::diagnostics::{DiagnosticSection, DiagnosticsConfig, maybe_run_diagnostics};
use cs_platform::log::{LogSettings, Secret};

fn main() -> ExitCode {
    if let Some(code) = maybe_run_diagnostics(|| {
        DiagnosticsConfig::for_program("crash-demo", env!("CARGO_PKG_VERSION"))
            .with_section(DiagnosticSection::text(
                "Display Modes",
                "1920x1080 @ 60 Hz (demo)",
            ))
            .with_section(DiagnosticSection::text("Audio Devices", "Default Output (demo)"))
            .with_section(DiagnosticSection::key_values(
                "Effective Configuration",
                [("log.level", "info"), ("diagnostics.demo", "true")],
            ))
    }) {
        return code;
    }

    let mut logs_dir = std::env::temp_dir().join("cs-platform-crash-demo");
    let mut secret_raw = "demo-secret-session-token-9f8e7d".to_owned();
    let mut gpu_desc = "Demo GPU Adapter (Vulkan)".to_owned();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--logs-dir" => {
                if let Some(val) = args.next() {
                    logs_dir = PathBuf::from(val);
                }
            }
            "--secret" => {
                if let Some(val) = args.next() {
                    secret_raw = val;
                }
            }
            "--gpu" => {
                if let Some(val) = args.next() {
                    gpu_desc = val;
                }
            }
            _ => {}
        }
    }

    let log_settings = LogSettings {
        level: "info".to_owned(),
        filter: Some("crash_demo=debug".to_owned()),
        console: false,
        file_dir: Some(logs_dir.clone()),
        file_prefix: "crash-demo".to_owned(),
        ring_buffer_lines: 50,
        // ENG-041: lines go through the `cs-log` queue, which the crash handler flushes.
        queue_lines: cs_platform::log::DEFAULT_LOG_QUEUE_LINES,
        ..LogSettings::default()
    };

    let _log_guard = match cs_platform::log::init(log_settings) {
        Ok(guard) => guard,
        Err(err) => {
            eprintln!("failed to initialize logging: {err}");
            return ExitCode::FAILURE;
        }
    };

    let crash_settings = CrashSettings::new("crash-demo", env!("CARGO_PKG_VERSION"), logs_dir);
    install_panic_hook(crash_settings);

    // Caller sets the GPU description after renderer/adapter selection.
    set_gpu_description(gpu_desc);
    // SET-075: the running program's context, as the client's frame loop records it.
    cs_platform::crash::context().set_frame(7);

    let session_secret = Secret::new(secret_raw);
    tracing::info!("crash-demo startup complete");
    tracing::debug!(
        session = %session_secret,
        session_debug = ?session_secret,
        "authenticated session established"
    );
    tracing::warn!("about to trigger forced panic for T-PLAT-06");

    trigger_forced_panic(&session_secret)
}

#[inline(never)]
#[allow(clippy::panic)]
fn trigger_forced_panic(session_secret: &Secret<String>) -> ! {
    panic!("forced panic for T-PLAT-06 (session={session_secret})");
}
