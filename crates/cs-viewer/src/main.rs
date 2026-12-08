//! Asset and zone viewer for Crescent Siege developers and artists.
//!
//! Opens a verified or development (`--unsigned`) content release through `cs-pack-core`,
//! provides an `egui` asset browser with kind grouping and search, orbit and free-fly cameras
//! in ARCH-111 coordinates with TOML save/load, and renders meshes, shapes and characters.

mod app;
mod args;
mod bench;
mod browser;
mod capture;
mod config;
mod controller;
mod fly_through;
mod headless;
mod layouts;
mod package;
#[cfg(feature = "dev")]
mod reload;
mod renderer;
mod stats;
mod ui;

use std::ffi::{OsStr, OsString};
use std::io;
use std::process::ExitCode;

use cs_engine::assets::RuntimeProfile;
use cs_engine::scene::camera::Camera;
use cs_platform::config::{self as platform_config, LoadOptions, Registry};
use cs_platform::crash::{self, CrashSettings};
use cs_platform::paths::Paths;
use cs_platform::window::{self, WindowConfig};

use crate::app::{ViewerApp, ViewerAppConfig};
use crate::config::ViewerSettings;

const PROGRAM_NAME: &str = "cs-viewer";
const PROGRAM_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();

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

    let options = match args::parse(&raw_args) {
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

    // PLAT-030: resolve OS or portable folders before logging or crash setup.
    let paths = match Paths::discover() {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: failed to resolve paths: {e}");
            return ExitCode::FAILURE;
        }
    };

    // ARCH-060 / ARCH-062: load defaults -> viewer.toml (or --config) -> env -> --set.
    let config_file = options
        .config
        .clone()
        .or_else(|| config::existing_config_file(&paths));
    let load_options = LoadOptions {
        file: config_file.as_deref(),
        ..LoadOptions::default()
    };
    let override_refs: Vec<&OsStr> = options.overrides.iter().map(OsString::as_os_str).collect();
    let loaded = match registry.load(load_options, &override_refs) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let settings = match ViewerSettings::from_config(&loaded) {
        Ok(settings) => settings,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: {e}");
            return ExitCode::FAILURE;
        }
    };

    // ARCH-120 / PLAT-060: initialize platform logging into the logs folder.
    let _log_guard = match cs_platform::log::init(settings.log_settings(paths.logs().to_path_buf())) {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: failed to initialize logging: {e}");
            return ExitCode::FAILURE;
        }
    };

    // ARCH-122 / PLAT-061: install panic crash hook and report any pending crash files.
    crash::install_panic_hook(CrashSettings::new(PROGRAM_NAME, PROGRAM_VERSION, paths.logs()));
    log_pending_crash_reports(&paths);

    tracing::info!(
        portable = paths.is_portable(),
        settings_dir = %paths.settings().display(),
        logs_dir = %paths.logs().display(),
        "cs-viewer initialized"
    );

    #[cfg(feature = "dev")]
    let folder_reload = options
        .content
        .as_deref()
        .filter(|_| options.headless.is_none())
        .and_then(|folder| {
            reload::FolderReload::new(folder, settings.pack_limits, options.profile_overrides.clone())
        });
    let opened = if let Some(folder) = options.content.as_deref() {
        package::open_folder(folder, settings.pack_limits)
    } else if let Some(store_dir) = options.store_dir.as_deref().filter(|_| options.unsigned) {
        let channel = options.channel.unwrap_or_default();
        package::open_unsigned(store_dir, channel, settings.pack_limits)
    } else if let (Some(store_dir), Some(realm_file)) =
        (options.store_dir.as_deref(), options.realm_file.as_deref())
    {
        let history_path = paths.cache().join("viewer-release-history.json");
        package::open_verified(
            store_dir,
            realm_file,
            options.channel,
            &history_path,
            settings.pack_limits,
        )
    } else {
        eprintln!("{PROGRAM_NAME}: missing content source");
        return ExitCode::from(2);
    };

    let opened = match opened {
        Ok(pkg) => pkg,
        Err(e) => {
            tracing::error!(error = %e, "failed to open content");
            eprintln!("{PROGRAM_NAME}: {e}");
            return ExitCode::FAILURE;
        }
    };

    let profile = match RuntimeProfile::load(&opened.resolver, &options.profile_overrides) {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("{PROGRAM_NAME}: {error}");
            return ExitCode::FAILURE;
        }
    };

    if let Some(mode) = options.headless {
        return match headless::run(
            mode,
            options.stats_file.as_deref(),
            opened.resolver,
            profile,
            settings.render_settings(),
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{PROGRAM_NAME}: {error}");
                ExitCode::FAILURE
            }
        };
    }

    let camera = match options.camera.as_deref() {
        Some(path) => match Camera::load_file(path) {
            Ok(cam) => {
                tracing::info!(path = %path.display(), mode = ?cam.mode, "loaded camera state");
                cam
            }
            Err(e) => {
                tracing::error!(error = %e, path = %path.display(), "failed to load camera file");
                eprintln!("{PROGRAM_NAME}: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => Camera::default(),
    };

    let title = format!("Crescent Siege Viewer — {}", opened.origin);
    let mut window_config = WindowConfig::new(title);
    window_config.mode = settings.window_mode();

    let stats_file = match options.stats_file.as_deref().map(stats::Csv::open).transpose() {
        Ok(file) => file,
        Err(error) => {
            eprintln!("{PROGRAM_NAME}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut viewer_app = ViewerApp::new(ViewerAppConfig {
        package: opened,
        #[cfg(feature = "dev")]
        folder_reload,
        stats_file,
        developer: options.unsigned || options.content.is_some(),
        camera,
        camera_path: options.camera,
        smoke_test: options.smoke_test,
        initial_zone: options.zone,
        max_step: settings.max_step(),
        render_settings: settings.render_settings(),
        profile,
        grid_half_extent: settings.grid_half_extent,
        fly_speed: settings.fly_speed,
    });

    if let Err(e) = window::run(window_config, &mut viewer_app) {
        eprintln!("{PROGRAM_NAME}: {e}");
        return ExitCode::FAILURE;
    }
    if let Some(e) = viewer_app.error() {
        eprintln!("{PROGRAM_NAME}: {e}");
        return ExitCode::FAILURE;
    }
    if let Some(target) = options.smoke_test
        && viewer_app.frames() < target
    {
        eprintln!(
            "{PROGRAM_NAME}: smoke test ended after {} of {target} frames",
            viewer_app.frames()
        );
        return ExitCode::FAILURE;
    }
    if let Some(target) = options.smoke_test {
        println!("smoke test passed: {target} frames rendered, window closed");
    }
    ExitCode::SUCCESS
}

fn run_config_command(registry: &Registry, raw_args: &[OsString]) -> ExitCode {
    let mut stdout = io::stdout().lock();

    if raw_args.len() == 2 && raw_args.get(1).is_some_and(|arg| arg == "schema") {
        return match registry.write_schema(&mut stdout) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{PROGRAM_NAME}: {e}");
                ExitCode::FAILURE
            }
        };
    }

    let parsed = match args::parse_config_command(raw_args) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("{PROGRAM_NAME}: {e}\n\n{}", args::USAGE);
            return ExitCode::from(2);
        }
    };

    let config_file = match parsed.config {
        Some(path) => Some(path),
        None => match Paths::discover() {
            Ok(paths) => config::existing_config_file(&paths),
            Err(e) => {
                eprintln!("{PROGRAM_NAME}: failed to resolve paths: {e}");
                return ExitCode::FAILURE;
            }
        },
    };
    let load_options = LoadOptions {
        file: config_file.as_deref(),
        ..LoadOptions::default()
    };
    match registry.handle_command(&parsed.normalized, load_options, &mut stdout) {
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

fn log_pending_crash_reports(paths: &Paths) {
    let logs_dir = paths.logs();
    match crash::pending_reports(logs_dir) {
        Ok(reports) if !reports.is_empty() => {
            tracing::warn!(
                count = reports.len(),
                folder = %logs_dir.display(),
                "found {} pending crash report(s); inspect them in {}",
                reports.len(),
                logs_dir.display(),
            );
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(
                error = %e,
                folder = %logs_dir.display(),
                "could not inspect pending crash reports"
            );
        }
    }
}
