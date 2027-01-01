//! Developer UI capture and fidelity runner (REF-020, REF-021).

#[cfg(feature = "dev")]
mod client_version;
mod content;
#[cfg(feature = "dev")]
mod fonts;
#[cfg(feature = "dev")]
pub(crate) mod load_log;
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
mod settle;
#[cfg(feature = "dev")]
mod sight_check;
#[cfg(feature = "dev")]
mod timeline;

#[cfg(feature = "dev")]
pub use runner::{run, validate_manifest};
#[cfg(feature = "dev")]
#[doc(hidden)]
pub use session::input::{play_step, step_input};
#[cfg(feature = "dev")]
#[doc(hidden)]
pub use session::sequence::{events::Event as SequenceEvent, record::EventRecorder};
#[cfg(feature = "dev")]
pub(crate) use session::smoke::observe_item_icon;
#[cfg(feature = "dev")]
pub use session::smoke::{
    Feature as TwoPlayerFeature, TwoPlayerContent, TwoPlayerReport, TwoPlayerStep, run_two_players,
};
#[cfg(feature = "dev")]
pub use session::smoke::{
    SmokeReport, run_smoke, run_smoke_create, run_smoke_front_end, run_smoke_with_routes,
    run_smoke_without_item_spawns, run_smoke_world_entry,
};

#[cfg(feature = "dev")]
pub(crate) use settle::finish_loads as settle_finish_loads;
pub use {content::Content, scene::Scene};

/// Dispatch the developer modes before the ordinary client opens its user settings or window.
pub fn command(args: &[std::ffi::OsString]) -> Option<std::process::ExitCode> {
    use std::{ffi::OsStr, process::ExitCode};
    let is_capture = |arg: &OsStr| {
        arg == "--run-captures"
            || arg == "--capture"
            || arg == "--run-session"
            || arg == "--run-sequences"
            || arg == "--smoke"
            || arg == "--sight-check"
    };
    if !args.iter().any(|arg| is_capture(arg)) {
        return None;
    }
    #[cfg(feature = "dev")]
    {
        // The developer sight check (SKC-043 on a release's zone, without a session).
        if args.iter().any(|arg| arg == sight_check::FLAG) {
            return Some(match sight_check::run(args) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("cs-client: {error}");
                    ExitCode::from(2)
                }
            });
        }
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
