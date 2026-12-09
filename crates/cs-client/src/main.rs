//! The Crescent Siege game client.
//!
//! Uses `cs-platform` for configuration (`config dump`/`config schema`, ARCH-060/061),
//! OS/portable paths (PLAT-030), structured rotating logging (ARCH-120, PLAT-060),
//! crash reporting (ARCH-122, PLAT-061), diagnostics (`--diagnostics`, PLAT-062),
//! monotonic frame pacing (PLAT-041), and windowing (T-PLAT-01).
//! `--headless` runs without a window or GPU (ARCH-002).

mod app;
mod args;
mod config;

use std::ffi::{OsStr, OsString};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use cs_audio::output::{DeviceDetail, OutputDevices};
use cs_platform::config::{self as platform_config, LoadOptions, Registry};
use cs_platform::crash::{self, CrashSettings};
use cs_platform::diagnostics::{DiagnosticSection, DiagnosticsConfig, DiagnosticsReport, GpuAdapterSummary};
use cs_platform::paths::Paths;
use cs_platform::window::{self, MonitorInfo, WindowConfig};

use crate::config::ClientSettings;
use cs_client::front::stub::StubConfig;
use cs_client::settings::diagnostics::{audio_devices_section, display_modes_section};
use cs_client::settings::flags::{self, CliError, SettingsOptions};
use cs_client::startup::{StartupStep, StartupTrace};

const PROGRAM_NAME: &str = "cs-client";
const PROGRAM_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let mut raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let token = args::extract_launch_token(&mut raw_args);
    // Smoke installs its own session subscriber. Other captures use console logging on request.
    let _capture_log = if !raw_args.iter().any(|arg| arg == "--smoke")
        && let Ok(filter) = std::env::var("CS_CAPTURE_LOG")
    {
        cs_platform::log::init(cs_platform::log::LogSettings {
            filter: Some(filter),
            ..cs_platform::log::LogSettings::default()
        })
        .ok()
    } else {
        None
    };
    if let Some(code) = cs_client::capture::command(&raw_args) {
        return code;
    }

    if let Some((command, rest)) = raw_args.split_first()
        && command == "settings"
    {
        let _log = cs_platform::log::init(cs_platform::log::LogSettings::default());
        return match flags::run_command(rest, io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => settings_error(error, true),
        };
    }

    let registry = match config::registry() {
        Ok(registry) => registry,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: invalid configuration schema: {e}");
            return ExitCode::FAILURE;
        }
    };

    // ARCH-061: `config schema` and `config dump` print and exit before logging or windowing.
    if raw_args.first().is_some_and(|arg| arg == "config") {
        return run_config_command(&registry, &raw_args);
    }

    // ENG-130 step 1: the flags. Developer-only flags are refused at step 4, once a log can record why (ENG-081).
    let mut trace = StartupTrace::default();
    let (mut setting_options, remaining) = match SettingsOptions::extract_unchecked(&raw_args) {
        Ok(options) => options,
        Err(error) => return settings_error(error, raw_args.iter().any(|arg| arg == "--headless")),
    };
    let options = match args::parse(&remaining) {
        Ok(options) => options,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: {e}\n\n{}", args::USAGE);
            return ExitCode::from(2);
        }
    };
    if options.help {
        print!("{}", args::USAGE);
        return ExitCode::SUCCESS;
    }
    if options.formats {
        return match cs_client::startup::write_formats(io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{PROGRAM_NAME}: failed to write formats: {error}");
                ExitCode::FAILURE
            }
        };
    }

    // ENG-081: developer-only flags imply developer mode. Without one a developer build acts as a release
    // build (ENG-080). A release build refuses them at the developer-mode check.
    if options.front_stub.is_some()
        || options.fixed_dt.is_some()
        || options.stats_file.is_some()
        || options.ui_test
    {
        let flag = if options.front_stub.is_some() {
            "--front-stub"
        } else if options.fixed_dt.is_some() {
            "--fixed-dt"
        } else if options.stats_file.is_some() {
            "--stats-file"
        } else {
            "--ui-test"
        };
        setting_options.request_developer_mode(flag);
    }

    // PLAT-062: `--diagnostics` prints system, GPU and effective config, then exits 0. It starts no client, so it
    // refuses developer-only flags before it runs.
    if options.diagnostics {
        if let Err(error) = setting_options.check_developer_mode() {
            return settings_error(error, options.headless);
        }
        return run_diagnostics(&registry, &options.overrides);
    }

    // PLAT-030: resolve OS or portable folders before logging or crash setup.
    let paths = match options.paths() {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: failed to resolve paths: {e}");
            return ExitCode::FAILURE;
        }
    };

    // ARCH-060 / ARCH-062: load `client.toml` + env + `--set` overrides; reject unknown/invalid keys.
    let config_file = config::existing_config_file(&paths);
    let load_options = LoadOptions {
        file: config_file.as_deref(),
        ..LoadOptions::default()
    };
    let override_refs: Vec<&OsStr> = options.overrides.iter().map(OsString::as_os_str).collect();
    // PLAT-063: a bad configuration stops start-up here, at step 1, with the native box and exit code 3; a release
    // build given a developer-only flag as well never reaches the developer-mode check (Q-1628).
    let loaded = match registry.load(load_options, &override_refs) {
        Ok(loaded) => loaded,
        Err(e) => return configuration_error(&e, options.headless),
    };
    let settings = match ClientSettings::from_config(&loaded) {
        Ok(settings) => settings,
        Err(e) => return configuration_error(&e, options.headless),
    };
    trace.record(StartupStep::Configuration);

    let Some((_log_guard, crash_report)) =
        start_log_and_crash_handler(&paths, &settings, &setting_options, &mut trace)
    else {
        return ExitCode::FAILURE;
    };

    // ENG-081: a release build given a developer-only flag says so on standard error and in the log, and exits with
    // code 2 before opening a window.
    if let Err(error) = setting_options.check_developer_mode() {
        return settings_error(error, options.headless);
    }
    trace.record(StartupStep::DeveloperMode);
    // ENG-100: the presentation random source's one seed, resolved once; 0 takes it from the clock. Outside developer
    // mode a configured `effects.seed` is ignored with one warning (Q-1688); ENG-081's exit is for flags only.
    let (presentation_seed, seed_ignored) = settings.presentation_seed(
        setting_options.is_developer(),
        cs_world::effects::random::clock_seed,
    );
    if seed_ignored {
        tracing::warn!(
            configured = settings.effects_seed,
            "effects.seed needs developer mode; ignored, the presentation random source is seeded from the clock"
        );
    }

    tracing::info!(
        portable = paths.is_portable(),
        settings_dir = %paths.settings().display(),
        logs_dir = %paths.logs().display(),
        "cs-client initialized"
    );

    // ENG-130 step 5: the realm's settings file and realm file. The release and the profile wait for the loading
    // context, after the window (Q-1627).
    let player_settings = match setting_options.prepare_for_launch(&paths, token.as_ref(), SystemTime::now) {
        Ok(settings) => settings,
        Err(error) => return settings_error(error, options.headless),
    };
    trace.record(StartupStep::Settings);
    if options.headless {
        return match cs_client::run_headless(
            player_settings,
            options.front_stub.as_deref(),
            options.fixed_dt,
            options.stats_file.clone(),
            settings.max_step(),
            settings.pacing(),
            &settings.tasks,
            settings.assets,
            settings.frame_limits,
            settings.loading_wait,
            presentation_seed,
            trace,
        ) {
            Ok(code) => ExitCode::from(code),
            Err(error) => settings_error(error, true),
        };
    }
    // PLAT-013: the realm file's name, read with the settings file (LCH-030), else a neutral title.
    let mut window_config = WindowConfig::new(player_settings.window_title());
    // ENG-030, ENG-031: the frame loop's F10 holds every rate, `engine.hidden_hz` while minimised or hidden
    // included, so the window wakes the loop at once.
    window_config.background_tick = Duration::from_millis(1);
    // SET-039: the stored display values or the schema defaults; the profile's defaults follow once it loads. With
    // the monitors known before the window opens, `ClientApp::initial_mode` sizes a schema default for them (Q-1659).
    window_config.mode = cs_client::settings::display::initial_window(&player_settings.store);
    window_config.app_id = Some("cs-client".into());
    window_config.fixed_windowed_size = true;

    #[cfg(feature = "dev")]
    if options.ui_test {
        // The UI test opens its own window over the profile.
        let mut player_settings = player_settings;
        if let Err(error) = player_settings.load_content() {
            return settings_error(error, false);
        }
        return match cs_client::ui_test::run(
            &settings.render,
            player_settings.profile.as_ref(),
            options.ui_report,
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{PROGRAM_NAME}: {error}");
                ExitCode::FAILURE
            }
        };
    }

    let stub = match options.front_stub.as_deref().map(StubConfig::read).transpose() {
        Ok(stub) => stub,
        Err(error) => return settings_error(CliError::Startup(error.to_string()), false),
    };
    let mut app = app::ClientApp::new(
        options.smoke_test,
        options.input_log,
        cs_engine::frame::FrameLoop::new(
            cs_engine::clock::FrameClock::new(settings.max_step(), options.fixed_dt),
            false,
        )
        .with_pacing(settings.pacing()),
        settings.render,
        app::Startup {
            settings: player_settings,
            developer: setting_options.is_developer(),
            stub,
            paths,
            crash_report,
            net: settings.net,
            tasks: settings.tasks,
            assets: settings.assets,
            frame_limits: settings.frame_limits,
            loading_wait: settings.loading_wait,
            reload_debounce: settings.reload_debounce,
            stats_file: options.stats_file.clone(),
            presentation_seed,
            effective_config: configuration_dump(&loaded),
            trace,
        },
    );
    if let Err(e) = window::run(window_config, &mut app) {
        eprintln!("{PROGRAM_NAME}: {e}");
        return ExitCode::FAILURE;
    }
    if let Some(e) = app.error() {
        eprintln!("{PROGRAM_NAME}: {e}");
        return ExitCode::from(app.error_code());
    }
    if let Some(target) = options.smoke_test
        && app.frames() < target
    {
        eprintln!(
            "{PROGRAM_NAME}: smoke test ended after {} of {target} frames",
            app.frames()
        );
        return ExitCode::FAILURE;
    }
    if let Some(target) = options.smoke_test {
        println!("smoke test passed: {target} frames rendered, window closed");
    }
    ExitCode::from(app.exit_code())
}

/// PLAT-063: a configuration error (ARCH-062) stops the client at ENG-130's step 1 with exit code 3, in the native
/// message box as well as on standard error (Q-1628).
fn configuration_error(error: &dyn std::fmt::Display, headless: bool) -> ExitCode {
    settings_error(
        CliError::Startup(format!("invalid configuration: {error}")),
        headless,
    )
}

fn settings_error(error: CliError, headless: bool) -> ExitCode {
    eprintln!("{PROGRAM_NAME}: {error}");
    tracing::error!(%error, "settings startup failed");
    if error.code() == 3 && !headless {
        flags::show_startup_error(&error.to_string());
    }
    ExitCode::from(error.code())
}

fn run_config_command(registry: &Registry, raw_args: &[OsString]) -> ExitCode {
    let mut stdout = io::stdout().lock();

    // `config schema` needs no filesystem paths or config file.
    if raw_args.len() == 2 && raw_args.get(1).is_some_and(|arg| arg == "schema") {
        return match registry.write_schema(&mut stdout) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{PROGRAM_NAME}: {e}");
                ExitCode::FAILURE
            }
        };
    }

    let paths = match Paths::discover() {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: failed to resolve paths: {e}");
            return ExitCode::FAILURE;
        }
    };
    let config_file = config::existing_config_file(&paths);
    let load_options = LoadOptions {
        file: config_file.as_deref(),
        ..LoadOptions::default()
    };
    let normalized = args::normalize_config_command(raw_args);
    match registry.handle_command(&normalized, load_options, &mut stdout) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("{PROGRAM_NAME}: invalid config command\n\n{}", args::USAGE);
            ExitCode::from(2)
        }
        Err(platform_config::Error::Usage(msg)) => {
            eprintln!("{PROGRAM_NAME}: {msg}\n\n{}", args::USAGE);
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_diagnostics(registry: &Registry, overrides: &[OsString]) -> ExitCode {
    let effective_config = match Paths::discover() {
        Ok(paths) => {
            let config_file = config::existing_config_file(&paths);
            let load_options = LoadOptions {
                file: config_file.as_deref(),
                ..LoadOptions::default()
            };
            let override_refs: Vec<&OsStr> = overrides.iter().map(OsString::as_os_str).collect();
            match registry.load(load_options, &override_refs) {
                Ok(cfg) => configuration_dump(&cfg),
                Err(e) => format!("failed to load configuration: {e}"),
            }
        }
        Err(e) => format!("failed to resolve paths: {e}"),
    };

    let report = diagnostics_report(&effective_config, None);
    let mut stdout = io::stdout().lock();
    if let Err(e) = stdout.write_all(report.as_bytes()).and_then(|()| stdout.flush()) {
        eprintln!("{PROGRAM_NAME}: failed to write diagnostics report: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// The effective configuration and each key's source (ARCH-061 `config dump`); secrets show as their references.
fn configuration_dump<S>(cfg: &platform_config::Config<S>) -> String {
    let mut buf = Vec::new();
    match cfg.write_dump(&mut buf) {
        Ok(()) => String::from_utf8_lossy(&buf).into_owned(),
        Err(e) => format!("failed to format configuration: {e}"),
    }
}

/// PLAT-062's display modes and GPU adapter as the running client captures them on the frame thread for the
/// settings window's `write_diagnostics` (SET-074): from the open window and the device the renderer runs on.
#[derive(Debug)]
pub(crate) struct Captured {
    /// The window's monitors, or why they are unknown.
    pub monitors: Result<Vec<MonitorInfo>, String>,
    /// The adapter the renderer runs on, or why there is none.
    pub gpu: Result<GpuAdapterSummary, String>,
}

/// PLAT-062's report: the system, the GPU adapter, the display modes, the audio output devices and
/// `effective_config`. `--diagnostics` and `write_diagnostics` (SET-074) share it; the client runs it on a worker
/// because it probes the system and the audio devices.
///
/// The running client passes what it `captured`. `--diagnostics` (`None`) has no window and no device, so it lists
/// the monitors through a short-lived event loop and probes the adapter the renderer would choose; that needs the
/// main thread. Only `--diagnostics` reads the audio devices' default configurations, which opens them; the
/// running client's own output is open, so it lists names and the default mark only.
fn diagnostics_report(effective_config: &str, captured: Option<Captured>) -> String {
    diagnostics_report_with(effective_config, captured, audio_output_devices)
}

/// [`diagnostics_report`] with the audio device listing as a seam for tests.
fn diagnostics_report_with(
    effective_config: &str,
    captured: Option<Captured>,
    list_audio: impl FnOnce(DeviceDetail) -> Result<OutputDevices, String>,
) -> String {
    let audio_detail = if captured.is_some() {
        DeviceDetail::NamesOnly
    } else {
        DeviceDetail::Configs
    };
    let Captured { monitors, gpu } = captured.unwrap_or_else(|| Captured {
        monitors: window::probe_monitors().map_err(|error| format!("cannot list the monitors: {error}")),
        gpu: cs_render::diagnostic_adapter().map_err(|error| error.to_string()),
    });
    let mut config = DiagnosticsConfig::for_program(PROGRAM_NAME, PROGRAM_VERSION)
        .with_section(DiagnosticSection::text(
            "Display Modes",
            display_modes_section(&monitors),
        ))
        .with_section(DiagnosticSection::text(
            "Audio Devices",
            audio_devices_section(&list_audio(audio_detail)),
        ))
        .with_section(DiagnosticSection::text(
            "Effective Configuration",
            effective_config,
        ));
    config.enumerate_gpu = false;
    let mut report = DiagnosticsReport::collect(&config);
    match gpu {
        Ok(adapter) => {
            report.gpu_adapters.push(adapter);
            report.gpu_note = None;
        }
        Err(error) => report.gpu_note = Some(error),
    }
    report.format_text()
}

#[cfg(feature = "audio-device")]
fn audio_output_devices(detail: DeviceDetail) -> Result<OutputDevices, String> {
    cs_audio::output::output_devices(detail)
}

#[cfg(not(feature = "audio-device"))]
fn audio_output_devices(_: DeviceDetail) -> Result<OutputDevices, String> {
    Err("this build has no audio device support".to_owned())
}

/// ENG-130 steps 2 and 3. ARCH-120, PLAT-060, SET-073: platform logging into the logs folder, opened by the start-up
/// record. ARCH-122, PLAT-061, SET-075: the crash handlers, installed before content loads, keeping `crash.keep`
/// reports. Returns the log's guard and the newest report a previous run has not offered yet (SET-076); `None` when
/// logging cannot start, which it has said on standard error.
fn start_log_and_crash_handler(
    paths: &Paths,
    settings: &ClientSettings,
    setting_options: &SettingsOptions,
    trace: &mut StartupTrace,
) -> Option<(cs_platform::log::LogGuard, Option<PathBuf>)> {
    let log_guard = match cs_platform::log::init(settings.log_settings(paths.logs().to_path_buf())) {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: failed to initialize logging: {e}");
            return None;
        }
    };

    log_guard.log_startup(
        PROGRAM_NAME,
        PROGRAM_VERSION,
        setting_options.is_developer(),
        setting_options.realm().map(|id| id.as_str()),
    );
    trace.record(StartupStep::Logging);

    let mut crash_settings = CrashSettings::new(PROGRAM_NAME, PROGRAM_VERSION, paths.logs());
    crash_settings.keep = settings.crash_keep;
    crash::install_panic_hook(crash_settings);
    // SET-075: what the crash report gives for this session; the frame loop and renderer add the rest.
    crash::context().set_developer(setting_options.is_developer());
    crash::context().set_realm(setting_options.realm().map(|id| id.as_str().to_owned()));
    let crash_report = log_pending_crash_reports(paths);
    trace.record(StartupStep::CrashHandler);
    Some((log_guard, crash_report))
}

/// SET-076: the newest report a previous run wrote, unless it was offered already; older reports and files the
/// client did not write are never offered (SET-077).
fn log_pending_crash_reports(paths: &Paths) -> Option<PathBuf> {
    let logs_dir = paths.logs();
    match crash::newest_unoffered_report(logs_dir) {
        Ok(Some(report)) => {
            tracing::warn!(
                folder = %logs_dir.display(),
                "found a pending crash report; inspect it in {}",
                logs_dir.display(),
            );
            Some(report)
        }
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(
                error = %e,
                folder = %logs_dir.display(),
                "could not inspect pending crash reports"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use cs_audio::output::{OutputConfigInfo, OutputDeviceInfo};
    use cs_client::settings::diagnostics::CONFIG_NOT_READ;
    use cs_platform::window::{PixelSize, VideoModeInfo};

    use super::*;

    fn running_adapter() -> GpuAdapterSummary {
        GpuAdapterSummary {
            name: "Synthetic Running GPU".into(),
            vendor: 0x1234,
            device: 0x5678,
            device_type: "DiscreteGpu".into(),
            backend: "SyntheticBackend".into(),
            driver: "synthetic-driver".into(),
            driver_info: "1.2.3".into(),
            features: "SYNTHETIC_FEATURE_A | SYNTHETIC_FEATURE_B".into(),
            limits_summary: "max_texture_2d=1, max_bind_groups=2, max_buffer_size=3".into(),
        }
    }

    fn window_monitor() -> MonitorInfo {
        MonitorInfo {
            name: Some("Synthetic Window Monitor".into()),
            position: (0, 0),
            size: PixelSize::new(1600, 900),
            work_area: None,
            scale_factor: 2.0,
            refresh_millihertz: Some(75_000),
            video_modes: vec![VideoModeInfo {
                size: PixelSize::new(1600, 900),
                bit_depth: 32,
                refresh_millihertz: 75_000,
            }],
            primary: true,
            current: true,
        }
    }

    /// PLAT-062, SET-074: the running client's report describes the adapter and monitors captured from the device
    /// and window on the frame thread, not a fresh probe on the worker; without a device it says so.
    #[test]
    fn plat_062_set_074_the_in_game_report_uses_the_captured_adapter_and_monitors() {
        let report = diagnostics_report(
            "log.level = \"info\" # default",
            Some(Captured {
                monitors: Ok(vec![window_monitor()]),
                gpu: Ok(running_adapter()),
            }),
        );
        assert!(
            report.contains(
                "[GPU Adapters]\n\
                 Adapter 0: Synthetic Running GPU (DiscreteGpu, SyntheticBackend)\n\
                 \x20 PCI ID: vendor=0x1234 device=0x5678\n\
                 \x20 Driver: synthetic-driver 1.2.3\n\
                 \x20 Features: SYNTHETIC_FEATURE_A | SYNTHETIC_FEATURE_B\n\
                 \x20 Limits: max_texture_2d=1, max_bind_groups=2, max_buffer_size=3\n"
            ),
            "{report}"
        );
        assert!(!report.contains("Adapter 1:"), "{report}");
        assert!(
            report.contains(
                "[Display Modes]\n\
                 Monitor 0: Synthetic Window Monitor (primary, current)\n\
                 \x20 Current: 1600x900 @ 75.000 Hz, scale factor 2\n"
            ),
            "{report}"
        );
        assert!(report.contains("\n[Audio Devices]\n"), "{report}");
        assert!(
            report.contains("[Effective Configuration]\nlog.level = \"info\" # default\n"),
            "{report}"
        );

        let report = diagnostics_report(
            "",
            Some(Captured {
                monitors: Err("synthetic monitor failure".into()),
                gpu: Err("the renderer has no GPU device open".into()),
            }),
        );
        assert!(
            report.contains("[GPU Adapters]\nthe renderer has no GPU device open\n"),
            "{report}"
        );
        assert!(!report.contains("Adapter 0:"), "{report}");
        assert!(
            report.contains("[Display Modes]\nunavailable (synthetic monitor failure)\n"),
            "{report}"
        );
    }

    /// PLAT-062, SET-074: the running client's report lists the audio output devices without reading their
    /// default configurations, which would open them next to the client's own output; each says it was not read.
    #[test]
    fn plat_062_set_074_the_in_game_report_opens_no_audio_device() {
        let mut asked = Vec::new();
        let report = diagnostics_report_with(
            "",
            Some(Captured {
                monitors: Ok(vec![window_monitor()]),
                gpu: Ok(running_adapter()),
            }),
            |detail| {
                asked.push(detail);
                let config = (detail == DeviceDetail::Configs).then(|| {
                    Ok(OutputConfigInfo {
                        sample_rate: 48_000,
                        channels: 2,
                        format: "f32".into(),
                    })
                });
                Ok(OutputDevices {
                    host: "Synthetic Host".into(),
                    devices: vec![
                        OutputDeviceInfo {
                            name: "Synthetic Speakers".into(),
                            default: true,
                            config: config.clone(),
                        },
                        OutputDeviceInfo {
                            name: "Synthetic Headset".into(),
                            default: false,
                            config,
                        },
                    ],
                })
            },
        );
        assert_eq!(asked, [DeviceDetail::NamesOnly]);
        assert!(
            report.contains(&format!(
                "[Audio Devices]\n\
                 Host: Synthetic Host\n\
                 Device 0: Synthetic Speakers (default)\n\
                 \x20 Default config: {CONFIG_NOT_READ}\n\
                 Device 1: Synthetic Headset\n\
                 \x20 Default config: {CONFIG_NOT_READ}\n"
            )),
            "{report}"
        );
        assert!(!report.contains("48000 Hz"), "{report}");
    }

    /// The portable folder of the T-SET-13 child; unset in the parent run.
    const CRASH_ROOT: &str = "CS_TEST_CLIENT_CRASH_ROOT";
    /// Set when the T-SET-13 child is to panic after start-up.
    const CRASH_PANIC: &str = "CS_TEST_CLIENT_CRASH_PANIC";
    /// A launch token (64 lowercase hex digits) that must not reach a report.
    const LAUNCH_SECRET: &str = "5e7a13c05e7a13c05e7a13c05e7a13c05e7a13c05e7a13c05e7a13c05e7a13c0";
    /// A file named like a report that the client did not write.
    const FOREIGN: &str = "crash-20190101-000000.txt";

    /// Runs the T-SET-13 child once over `root`; returns its exit code and what it printed.
    fn crash_child(root: &std::path::Path, panic: bool) -> (Option<i32>, String) {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "tests::crash_start_child", "--ignored", "--nocapture"])
            .env(CRASH_ROOT, root)
            .env_remove(CRASH_PANIC)
            .env_remove("RUST_LOG");
        if panic {
            command.env(CRASH_PANIC, "1");
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        (
            output.status.code(),
            format!("{stdout}\n--- stderr ---\n{stderr}"),
        )
    }

    /// The report the child said start-up found unoffered.
    fn offered(stdout: &str) -> Option<String> {
        let line = stdout
            .lines()
            .find_map(|line| line.strip_prefix("pending report: "))
            .unwrap_or_else(|| panic!("no start-up line: {stdout}"));
        (line != "none").then(|| line.to_owned())
    }

    fn reports(logs: &std::path::Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(logs)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("crash-") && name.ends_with(".txt") && name != FOREIGN)
            .collect();
        names.sort();
        names
    }

    /// T-SET-13 (SET-075 to SET-077): a forced panic after the client's own start-up writes a report with every
    /// listed part, under 1 MiB and free of the launch token, and exits with 101; the next start offers it once; a
    /// `.seen` file the launcher created suppresses the offer; `crash.keep` reports are kept; foreign files (a
    /// `test.dmp` in every folder, a report-named file the client did not write) survive.
    #[test]
    fn t_set_13_forced_panic_report_offer_once_seen_keep_and_foreign_files() {
        use std::time::{Duration, SystemTime};

        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        std::fs::write(root.join("portable.toml"), "").unwrap();
        let folders = ["settings", "cache", "logs", "screenshots"].map(|name| root.join(name));
        for folder in [root.to_path_buf()].iter().chain(&folders) {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("test.dmp"), "foreign dump").unwrap();
        }
        let logs = root.join("logs");
        // Three reports an earlier run wrote, oldest first, and a report-named file the client did not write.
        let old = [
            "crash-20200101-000001.txt",
            "crash-20200101-000002.txt",
            "crash-20200101-000003.txt",
        ];
        for (index, name) in old.iter().enumerate() {
            let path = logs.join(name);
            std::fs::write(&path, "=== Crescent Siege Crash Report ===\nprogram: cs-client\n").unwrap();
            let age = Duration::from_secs(86_400 * (10 - index as u64));
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::now() - age)
                .unwrap();
        }
        std::fs::write(logs.join(FOREIGN), "notes the player keeps here").unwrap();

        // A forced panic: the report, exit code 101; start-up kept `crash.keep` = 2 of the old reports.
        let (code, stdout) = crash_child(root, true);
        assert_eq!(code, Some(101), "{stdout}");
        assert_eq!(offered(&stdout).as_deref(), Some(old[2]), "{stdout}");
        let found = reports(&logs);
        let [_, kept, first] = found.as_slice() else {
            panic!("{found:?}")
        };
        assert_eq!(kept, old[2]);
        let stamp = first
            .strip_prefix("crash-")
            .unwrap()
            .strip_suffix(".txt")
            .unwrap();
        assert!(
            stamp.len() == 15
                && stamp.bytes().enumerate().all(|(index, byte)| if index == 8 {
                    byte == b'-'
                } else {
                    byte.is_ascii_digit()
                }),
            "{first}"
        );
        let bytes = std::fs::read(logs.join(first)).unwrap();
        assert!(bytes.len() < 1024 * 1024);
        let report = String::from_utf8(bytes).unwrap();
        for part in [
            "program: cs-client\n",
            "\nversion: ",
            "\nbuild: ",
            "\ntarget: ",
            "\ndeveloper: off\n",
            "\nos: ",
            "\ncpu: ",
            "\nlogical_processors: ",
            "\nmemory: ",
            "\ngpu_adapter: ",
            "\ngpu_backend: ",
            "\ngpu_driver: ",
            "\ndisplay: ",
            "\nrealm: synthetic-realm\n",
            "\nrelease: ",
            "\nscreen: ",
            "\nzone: ",
            "\nframe: ",
            "\nuptime: ",
            "\nthread: ",
            "\nlocation: ",
            "main.rs",
            "\npanic: forced panic for T-SET-13\n",
            "--- Backtrace ---",
            "--- Recent Log Lines (",
            "session started",
        ] {
            assert!(report.contains(part), "{part:?} missing:\n{report}");
        }
        assert!(!report.contains(LAUNCH_SECRET), "{report}");

        // The next start offers it, once: either answer creates its `.seen` file.
        let (code, stdout) = crash_child(root, false);
        assert_eq!(code, Some(0), "{stdout}");
        assert_eq!(offered(&stdout).as_deref(), Some(first.as_str()));
        crash::mark_shown(&logs.join(first)).unwrap();
        let (_, stdout) = crash_child(root, false);
        assert_eq!(offered(&stdout), None);

        // A report the launcher offered (its `.seen` file) is not offered again.
        let (code, _) = crash_child(root, true);
        assert_eq!(code, Some(101));
        let second = reports(&logs)
            .into_iter()
            .find(|name| name != first && name != old[2])
            .unwrap();
        std::fs::write(logs.join(format!("{second}.seen")), "").unwrap();
        let (_, stdout) = crash_child(root, false);
        assert_eq!(offered(&stdout), None);

        // `crash.keep` = 2 holds; nothing the client did not write was deleted or changed.
        assert_eq!(reports(&logs), {
            let mut kept = vec![first.clone(), second];
            kept.sort();
            kept
        });
        assert_eq!(
            std::fs::read_to_string(logs.join(FOREIGN)).unwrap(),
            "notes the player keeps here"
        );
        for folder in [root.to_path_buf()].iter().chain(&folders) {
            assert_eq!(
                std::fs::read_to_string(folder.join("test.dmp")).unwrap(),
                "foreign dump",
                "{}",
                folder.display()
            );
        }
    }

    #[test]
    #[ignore = "runs as a subprocess of t_set_13_forced_panic_report_offer_once_seen_keep_and_foreign_files"]
    fn crash_start_child() {
        let Some(root) = std::env::var_os(CRASH_ROOT) else {
            return;
        };
        // The client's own start-up: flags, folders, configuration, then the log and the crash handler.
        let mut raw: Vec<OsString> = vec![
            format!("--launch-token={LAUNCH_SECRET}").into(),
            "--realm".into(),
            "synthetic-realm".into(),
            "--portable".into(),
            root,
            "--set".into(),
            "crash.keep=2".into(),
        ];
        let token = args::extract_launch_token(&mut raw);
        assert!(token.is_some());
        let (setting_options, remaining) = SettingsOptions::extract_unchecked(&raw).unwrap();
        let options = args::parse(&remaining).unwrap();
        let paths = options.paths().unwrap();
        assert!(paths.is_portable());
        let overrides: Vec<&OsStr> = options.overrides.iter().map(OsString::as_os_str).collect();
        let loaded = config::registry()
            .unwrap()
            .load_with_env(LoadOptions::default(), &Default::default(), &overrides)
            .unwrap();
        let settings = ClientSettings::from_config(&loaded).unwrap();
        let mut trace = StartupTrace::default();
        let (guard, pending) =
            start_log_and_crash_handler(&paths, &settings, &setting_options, &mut trace).unwrap();
        let pending = pending.map_or_else(
            || "none".to_owned(),
            |path| path.file_name().unwrap().to_string_lossy().into_owned(),
        );
        println!("pending report: {pending}");
        tracing::info!("synthetic start-up done");
        if std::env::var_os(CRASH_PANIC).is_some() {
            panic!("forced panic for T-SET-13");
        }
        drop((guard, token));
    }

    /// Where the child test process writes its reports; unset in the parent run.
    const CHILD_LOGS: &str = "CS_TEST_CLIENT_HANDLED_PANIC_LOGS";

    /// ENG-049, PLAT-061: with the client's crash handler installed, a panic in a pool task (and in a queued job run
    /// on the calling thread before the pool starts) is caught and logged and fails only its task: no crash report,
    /// and the client goes on.
    #[test]
    fn eng_049_a_pool_task_panic_is_not_a_crash() {
        let logs = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::pool_task_panic_child",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD_LOGS, logs.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{output:?}");
        assert!(stdout.contains("task failed: internal"), "{output:?}");
        assert!(stdout.contains("next task ran"), "{output:?}");
        assert!(stdout.contains("queued job caught"), "{output:?}");
        let reports: Vec<_> = std::fs::read_dir(logs.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_str().is_some_and(crash::is_crash_report_filename))
            .collect();
        assert!(reports.is_empty(), "{reports:?}");
    }

    #[test]
    #[ignore = "runs as a subprocess of eng_049_a_pool_task_panic_is_not_a_crash"]
    fn pool_task_panic_child() {
        use cs_engine::tasks::{
            CompletionSource as _, Next, Owner, PoolConfig, Serial, Stage, Task, TaskClass, TaskPool,
        };

        const OWNER: Owner = Owner("synthetic-owner");
        let Some(logs) = std::env::var_os(CHILD_LOGS) else {
            return;
        };
        crash::install_panic_hook(CrashSettings::new(PROGRAM_NAME, PROGRAM_VERSION, logs));

        let jobs = Serial::new(OWNER, TaskClass::Normal, "synthetic jobs", 0_u32);
        jobs.push(|_| panic!("synthetic queued job panic"));
        jobs.push(|count| *count += 1);
        assert!(jobs.run_unattached());
        println!("queued job caught");

        let pool = TaskPool::start(&PoolConfig::default()).unwrap();
        let broken = Stage::new(|| -> Next { panic!("synthetic task panic") });
        pool.submit(Task::new(OWNER, TaskClass::Normal, "synthetic broken", broken))
            .unwrap();
        let failed = pool.next_timeout(Duration::from_secs(10)).unwrap();
        println!("task failed: {}", failed.failure().unwrap().reason());
        let after = Task::new(
            OWNER,
            TaskClass::Normal,
            "synthetic after",
            Stage::new(|| Next::done(7_u32)),
        );
        pool.submit(after).unwrap();
        let after = pool.next_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(after.into_result::<u32>(), Ok(7));
        println!("next task ran");
    }
}
