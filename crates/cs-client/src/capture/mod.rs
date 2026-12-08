//! Developer UI capture and fidelity runner (REF-020, REF-021).

mod content;
#[cfg(feature = "dev")]
mod fonts;
#[cfg(feature = "dev")]
mod options;
#[cfg(feature = "dev")]
mod render;
#[cfg(feature = "dev")]
mod replay;
#[cfg(feature = "dev")]
mod runner;
mod scene;
#[cfg(feature = "dev")]
mod session;
#[cfg(feature = "dev")]
mod timeline;

#[cfg(feature = "dev")]
pub use runner::{run, validate_manifest};
#[cfg(feature = "dev")]
pub(crate) use session::smoke::observe_item_icon;
#[cfg(feature = "dev")]
pub use session::smoke::{SmokeReport, run_smoke, run_smoke_without_item_spawns};

pub use {content::Content, scene::Scene};

/// Dispatch the developer modes before the ordinary client opens its user settings or window.
pub fn command(args: &[std::ffi::OsString]) -> Option<std::process::ExitCode> {
    use std::{ffi::OsStr, process::ExitCode};
    let is_capture = |arg: &OsStr| {
        arg == "--run-captures" || arg == "--capture" || arg == "--run-session" || arg == "--smoke"
    };
    if !args.iter().any(|arg| is_capture(arg)) {
        return None;
    }
    #[cfg(feature = "dev")]
    {
        match runner::Command::parse(args) {
            Ok(command) => match command.execute() {
                Ok(true) => Some(ExitCode::SUCCESS),
                Ok(false) => Some(ExitCode::FAILURE),
                Err(error) => {
                    eprintln!("cs-client: {error}");
                    Some(ExitCode::FAILURE)
                }
            },
            Err(error) => {
                eprintln!("cs-client: {error}");
                Some(ExitCode::from(2))
            }
        }
    }
    #[cfg(not(feature = "dev"))]
    {
        eprintln!("cs-client: capture mode requires a developer build");
        Some(ExitCode::from(2))
    }
}
