//! Client front end, settings, input and UI capture interfaces.

pub mod capture;
mod crash_context;
pub mod front;
#[cfg(feature = "dev")]
pub mod hot_reload;
pub mod hud;
pub mod input;
pub mod items;
mod m10;
mod m11;
mod m12;
mod m13;
pub mod net;
pub mod screenshot;
pub mod session;
pub mod settings;
pub mod skills;
pub mod startup;
pub mod stats;
pub mod tasks;
#[cfg(test)]
mod test_process;
pub mod ui_test;
pub mod world;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use cs_engine::{
    clock::{FixedStep, FrameClock},
    frame::FrameLoop,
};
use cs_profile::{
    Profile,
    engine::{engine_tables, profile_schema},
};

use front::{FrontCommand, FrontOptions, FrontRuntime, Screen, ScreenAction, stub::StubConfig};
use settings::flags::{CliError, PreparedSettings};

/// Waits, while the pool still runs, for the statistics file's queued lines (ENG-122), at most ENG-131's two
/// seconds; lines left after that are logged.
fn finish_stats_file(front: &mut FrontRuntime) {
    if let Some(file) = front.take_stats_file() {
        file.finish();
    }
}

/// GST-006 (Q-1709): the exit code of a headless boot that the start-up check stops with GST-020's box, so scripts
/// can tell it from a boot that reaches Login (code 0). It is PLAT-063's start-up error code as well.
pub const HEADLESS_STARTUP_STOPPED: u8 = 3;

/// GST-020's start-up check boxes: a build or content the launcher did not verify, no launch token, content that does
/// not load.
const STARTUP_CHECK_ROLES: [&str; 3] = ["startup.outdated", "startup.use_launcher", "startup.invalid_data"];

/// Runs the startup and splash flow with no platform, GPU or output device. This boot
/// smoke path stops at Login, where an interactive host or a script would take over. It returns 0 at Login and
/// [`HEADLESS_STARTUP_STOPPED`] when the start-up check stops the boot (GST-006).
///
/// `trace` holds ENG-130's steps up to the settings file; this adds the threads and the loading context.
#[allow(
    clippy::too_many_arguments,
    reason = "the headless client's start-up inputs from `main`"
)]
pub fn run_headless(
    mut prepared: PreparedSettings,
    stub: Option<&Path>,
    fixed: Option<FixedStep>,
    stats_file: Option<PathBuf>,
    max_step: Duration,
    pacing: cs_engine::pacing::PacingConfig,
    workers: &cs_engine::tasks::PoolConfig,
    assets: cs_engine::assets::manager::AssetConfig,
    limits: front::FrameLimits,
    loading_wait: Duration,
    presentation_seed: u64,
    mut trace: startup::StartupTrace,
) -> Result<u8, CliError> {
    let error = |error: &dyn std::fmt::Display| CliError::Startup(error.to_string());
    // ENG-130: with no window, GPU or output device, the threads start once the settings are read. Quit (ENG-131)
    // stops the pool when this returns, after the settings store has saved.
    let tasks = tasks::ClientTasks::start(workers, assets).map_err(|e| error(&e))?;
    prepared.store.attach_tasks(&tasks.sender());
    trace.record(startup::StartupStep::Threads);
    // ENG-130's loading context: the release and the profile open only now (GST-020, Q-1627).
    prepared.load_content()?;
    let schema = profile_schema().map_err(|e| error(&e))?;
    let tables = engine_tables().map_err(|e| error(&e))?;
    let fallback = Profile::defaults(&schema, &tables);
    prepared.install_profile(None, None);
    let options = FrontOptions {
        startup: prepared.startup.clone(),
        language: prepared.language(),
        content_release: prepared.source.release_number(),
        release_hash: prepared.source.release_hash(),
        loading_wait,
        limits,
        ..FrontOptions::default()
    };
    let content = prepared.front_content(&fallback);
    let profile = content.as_ref().map_or(&fallback, |content| &content.profile);
    let mut stub = stub
        .map(StubConfig::read)
        .transpose()
        .map_err(|e| error(&e))?
        .unwrap_or_default();
    stub.default_content_release(options.content_release, options.release_hash);
    let port = stub
        .into_port_with_assets(
            cs_profile::engine::front::character_slots(profile),
            profile.str("front.world_list.separator").unwrap_or_default(),
            |item| {
                content
                    .as_ref()
                    .map_or_else(|_| Vec::new(), |content| content.item_slots(item))
            },
            |asset| front::stub::find_zone(content.as_ref().ok()?, asset),
        )
        .map_err(|e| error(&e))?;
    let mut front = FrontRuntime::new(options, fallback, content, Box::new(port)).map_err(|e| error(&e))?;
    let developer = prepared.startup.developer;
    front.set_presentation_seed(presentation_seed);
    front.install_settings_store(prepared.store);
    // ENG-121: the statistics read the pool's figures.
    front.install_task_stats(tasks.sender());
    // ENG-050, ENG-121: the asset manager's loads are applied at F3 and its figures shown. The headless client
    // plays no UI sounds, so nothing requests through it yet.
    front.install_assets(tasks.assets());
    // ENG-122: `main` passes the path only in developer mode.
    if developer && let Some(path) = stats_file {
        front.install_stats_file(stats::file::StatsFile::create(path, &tasks.sender()));
    }
    trace.record(startup::StartupStep::LoadingContext);
    // ENG-030: `engine.headless_hz`, unless the virtual clock runs.
    let mut frames = FrameLoop::new(FrameClock::new(max_step, fixed), true).with_pacing(pacing);
    let mut stopped_by_check = false;
    loop {
        frames.run(&mut front);
        tasks.drain();
        front.record_frame_loop(&frames.measure());
        let state = front.state();
        for command in front.take_commands() {
            match command {
                FrontCommand::SaveWorldGroup(group) => {
                    if let Err(error) = front
                        .settings_store()
                        .commit("state.last_world_group", toml::Value::Integer(i64::from(group)))
                    {
                        tracing::warn!(%error, "world group setting was not saved");
                    }
                }
                FrontCommand::SaveSettings if !front.settings_store().quit() => {
                    tracing::warn!("settings were not saved before exit");
                }
                _ => {}
            }
        }
        if let Some(code) = state.exit_code {
            finish_stats_file(&mut front);
            return Ok(if stopped_by_check {
                HEADLESS_STARTUP_STOPPED
            } else {
                code
            });
        }
        match state.screen {
            Screen::Startup => {
                if let Some(posted) = state.boxes.last() {
                    tracing::info!(role = %posted.role, message = %posted.text, "headless startup box");
                    stopped_by_check |= STARTUP_CHECK_ROLES.contains(&posted.role.as_str());
                    front.queue_action(ScreenAction::BoxAnswer {
                        role: posted.role.clone(),
                        answer: cs_ui::BoxAnswer::Ok,
                        text: None,
                    });
                }
            }
            Screen::Splash => front.request_screen(Screen::Login),
            Screen::Login => {
                tracing::info!(screen = state.screen.name(), "headless startup reached login");
                if !front.settings_store().quit() {
                    tracing::warn!("settings were not saved before exit");
                }
                finish_stats_file(&mut front);
                return Ok(0);
            }
            screen => {
                return Err(CliError::Startup(format!(
                    "unexpected headless boot screen {}",
                    screen.name()
                )));
            }
        }
    }
}
