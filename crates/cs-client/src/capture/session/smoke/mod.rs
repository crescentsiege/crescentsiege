//! TST-042 player input and measurements on the capture session's live runtime.

mod bottom_bar;
mod entry;
mod front_end;
mod heading;
mod hud_checks;
mod motion;
mod points;
mod prepare;
mod two_players;
mod walk;
// Also the raw placeholder watch of capture, sequence, session and two-player runs (TST-057).
pub(in crate::capture) mod warnings;
mod windows;

pub(crate) use windows::observe_item_icon;

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use cs_engine::assets::Result;
use cs_formats::table::{KeyRef, RowRef, Value};
use cs_platform::{
    input::{ButtonState, CursorPosition, InputEvent, MouseButton, TextEvent},
    window::WindowEvent,
};
use cs_profile::{
    Profile,
    engine::controls::{self, Chord, Modifier},
};
use cs_render::GpuDevice;
use serde::Serialize;
use serde_json::{Value as Json, json};

use super::{Content, input, live::Live, server::Embedded};
use crate::front::{FrontRuntime, Screen};
use warnings::Warnings;

pub use two_players::{Feature, TwoPlayerContent, TwoPlayerReport, TwoPlayerStep, run_two_players};

pub(super) const RATE: f64 = 30.0;

const CREATE: &str = "character_create";
const SELECT: &str = "character_select";
const STEPS: [(&str, &str); 14] = [
    (
        "create",
        "One character per offered race, the creation row's stat points spent with the stat buttons first: the creation model within 10° of the slot's create_heading (the preview's turn on the create screen) and the select model within 10° of facing the camera",
    ),
    (
        "walk and run",
        "The authored walk and run clips each frame and distance within 5% of speed × 5 s",
    ),
    (
        "attack",
        "Positive strike damage, falling health and death within 60 s per kill. A rolled bundle appears within 5 s. Five kills with no drop pass with a warning",
    ),
    (
        "movement-speed skill",
        "The first movement-speed skill plays its bound clip and raises run speed within 5% of its effect after movement is released",
    ),
    (
        "windows",
        "Window actions open their windows and player input closes them before the next attempt. Oversized axes start at 0. Other axes fit the viewport, item icons fill their cells, previews fit their areas, and all required controls resolve",
    ),
    ("quit", "The platform close request completes with exit code 0"),
    (
        "first window",
        "The package has profile/ui/settings.toml, and with no settings file the first start opens at the profile's video.resolution in its video.window_mode",
    ),
    (
        "login to world",
        "Typed login on the login screen; each used world-list row shows its group's name (each open entry its world's; a list control's rows the worlds' names), no name is empty, unused rows show none, and the first row and connect reach the character screens",
    ),
    (
        "bottom bar",
        "At 1024 × 768 and at the default window size a bottom-anchored task_bar root is centred within 1 px and no visible task-bar control lies outside the viewport by more than 1 px (1 px past an edge warns; a wider centred root by its own overhang)",
    ),
    (
        "walk",
        "A fresh level-1 non-GM character walks the family's route from the profile's start point: each leg ends within 2 m of its end within 1.5 × leg length ÷ speed, not held before it; a family without a route, or a run without --walk-routes, skips",
    ),
    (
        "experience bar",
        "After entering the world progress_exp resolves in at least one window (a task-bar variant or the status bar)",
    ),
    (
        "inventory prompts",
        "With the inventory open and no confirmation pending no destroy or bag confirm prompt is shown",
    ),
    (
        "names",
        "At least one monster or NPC the client holds has a display name; each nameless template is a warning",
    ),
    (
        "world entry per nation",
        "Each nation with a creatable race starts a character step 1 created and enters the world, by the select bar's start (its start control, else Enter) and by a click at the centre of the select scene's start_region, returning to character select through the exit menu between them; a nation without a start region skips the click with the reason, and a release without a way back runs one start per nation, the usual start first on even nation positions and the click first on odd ones",
    ),
];
/// The order the steps run in, by index: the front end and the walk before creation, the world entry per nation on
/// creation's sessions, the world checks after entering, the bottom bar and the names before quitting (the names step
/// may bring a monster in, which must not change the attack step's preparation).
const ORDER: [usize; 14] = [6, 7, 9, 0, entry::STEP, 1, 10, 2, 3, 4, 11, 8, 12, 5];

#[derive(Debug, Default, Serialize)]
pub struct SmokeReport {
    pub steps: Vec<SmokeStep>,
    pub elapsed_seconds: f64,
    pub session_error: Option<String>,
}

impl SmokeReport {
    fn recorded(&self, index: usize) -> bool {
        self.steps.iter().any(|step| step.step == index + 1)
    }

    /// The step running now: the first in [`ORDER`] not yet recorded.
    fn next_step(&self) -> Option<usize> {
        ORDER.into_iter().find(|&index| !self.recorded(index))
    }

    pub fn passed(&self) -> bool {
        self.session_error.is_none()
            && self.steps.len() == STEPS.len()
            && self.steps.iter().all(|step| step.passed)
    }

    fn record(&mut self, index: usize, start: Instant, reading: Reading, frame: Option<String>) {
        let Some(&(name, expected)) = STEPS.get(index) else {
            return;
        };
        if self.recorded(index) {
            return;
        }
        if !reading.passed {
            eprintln!(
                "step {} ({name}) failed. Expected {expected}. Measured {}",
                index + 1,
                reading.measured
            );
        }
        self.steps.push(SmokeStep {
            step: index + 1,
            name,
            passed: reading.passed,
            expected,
            measured: reading.measured,
            elapsed_seconds: start.elapsed().as_secs_f64(),
            frame,
        });
    }
}

#[derive(Debug, Serialize)]
pub struct SmokeStep {
    pub step: usize,
    pub name: &'static str,
    pub passed: bool,
    pub expected: &'static str,
    pub measured: Json,
    pub elapsed_seconds: f64,
    pub frame: Option<String>,
}

struct Reading {
    passed: bool,
    measured: Json,
    frame: Option<String>,
}

impl Reading {
    fn new(passed: bool, measured: Json) -> Self {
        Self {
            passed,
            measured,
            frame: None,
        }
    }

    fn error(error: impl std::fmt::Display) -> Self {
        Self::new(false, json!({"error": error.to_string()}))
    }
}

fn capture_frame(live: &mut Live<'_>, dir: &Path, step: usize, reading: &mut Reading) -> Option<String> {
    if let Some(frame) = reading.frame.take() {
        return Some(frame);
    }
    let frame = format!("step-{}.png", step + 1);
    match live.save_frame(&dir.join(&frame)) {
        Ok(()) => Some(frame),
        Err(error) => {
            reading.measured = json!({"result": reading.measured, "frame_error": error.to_string()});
            None
        }
    }
}

pub fn run_smoke(release: &Path, dir: &Path, gpu: &GpuDevice) -> Result<SmokeReport> {
    run_smoke_session(release, dir, gpu, false, None)
}

/// The smoke session with the walk routes folder the integration runner passes as `--walk-routes` (Q-1959).
pub fn run_smoke_with_routes(
    release: &Path,
    dir: &Path,
    gpu: &GpuDevice,
    walk_routes: Option<&Path>,
) -> Result<SmokeReport> {
    run_smoke_session(release, dir, gpu, false, walk_routes)
}

/// Exercises the smoke session with ground item spawns withheld from the client.
#[doc(hidden)]
pub fn run_smoke_without_item_spawns(release: &Path, dir: &Path, gpu: &GpuDevice) -> Result<SmokeReport> {
    run_smoke_session(release, dir, gpu, true, None)
}

/// Runs only TST-042A's first window and login to world against an embedded server, for tests; the steps it does
/// not run are left out of the report.
#[doc(hidden)]
pub fn run_smoke_front_end(release: &Path, dir: &Path, gpu: &GpuDevice) -> Result<SmokeReport> {
    fs::create_dir_all(dir)?;
    let warnings = Warnings::default();
    let dispatch = warnings.dispatch(dir)?;
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut report = SmokeReport::default();
    let start = Instant::now();
    let source = Content::open(release)?;
    let profile = source.profile()?;
    first_window_step(source.as_ref(), &profile, dir, start, &mut report, &warnings)?;
    let account = "Smoke0".to_owned();
    let server = Embedded::start_smoke(&source, release, std::slice::from_ref(&account))?;
    let mut live = Live::open_smoke(source.clone(), &server.endpoint, gpu)?;
    let password = server
        .endpoint
        .password
        .clone()
        .ok_or("missing smoke account password")?;
    run_step(&mut live, dir, &mut report, &warnings, 7, |live| {
        front_end::login_to_world(live, &account, &password)
    });
    drop(live);
    server.shutdown()?;
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    report.steps.sort_by_key(|step| step.step);
    fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

/// Runs only TST-042's create step for the profile's first race against an embedded server, for tests; the steps it
/// does not run are left out of the report.
#[doc(hidden)]
pub fn run_smoke_create(release: &Path, dir: &Path, gpu: &GpuDevice) -> Result<SmokeReport> {
    fs::create_dir_all(dir)?;
    let warnings = Warnings::default();
    let dispatch = warnings.dispatch(dir)?;
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut report = SmokeReport::default();
    let start = Instant::now();
    let source = Content::open(release)?;
    let profile = source.profile()?;
    let race = *profile
        .front_data()
        .creation
        .race_ids()
        .first()
        .ok_or("the profile has no races")?;
    let account = "Smoke0".to_owned();
    let server = Embedded::start_smoke(&source, release, std::slice::from_ref(&account))?;
    let mut live = Live::open_smoke(source.clone(), &server.endpoint, gpu)?;
    run_step(&mut live, dir, &mut report, &warnings, 0, |live| {
        create(live, &account, 0, race, false)
    });
    drop(live);
    server.shutdown()?;
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

/// Runs only TST-042's create step and its world entry per nation against an embedded server, for tests; the steps
/// they do not run are left out of the report.
#[doc(hidden)]
pub fn run_smoke_world_entry(release: &Path, dir: &Path, gpu: &GpuDevice) -> Result<SmokeReport> {
    fs::create_dir_all(dir)?;
    let warnings = Warnings::default();
    let dispatch = warnings.dispatch(dir)?;
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut report = SmokeReport::default();
    let start = Instant::now();
    let source = Content::open(release)?;
    let races = source.profile()?.front_data().creation.race_ids();
    let accounts: Vec<_> = (0..races.len()).map(|index| format!("Smoke{index}")).collect();
    let server = Embedded::start_smoke(&source, release, &accounts)?;
    let creation = Creation {
        source: &source,
        endpoint: &server.endpoint,
        gpu,
        dir,
        start,
    };
    let player = creation.run(&mut report, &warnings, &accounts)?;
    drop(player);
    server.shutdown()?;
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    report.steps.sort_by_key(|step| step.step);
    fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

fn run_smoke_session(
    release: &Path,
    dir: &Path,
    gpu: &GpuDevice,
    suppress_item_spawns: bool,
    walk_routes: Option<&Path>,
) -> Result<SmokeReport> {
    fs::create_dir_all(dir)?;
    let warnings = Warnings::default();
    let dispatch = warnings.dispatch(dir)?;
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut report = SmokeReport::default();
    let start = Instant::now();
    let run = run_release(
        release,
        dir,
        gpu,
        start,
        &mut report,
        Choices {
            suppress_item_spawns,
            walk_routes,
        },
        &warnings,
    );
    if let Err(error) = run {
        report.session_error = Some(error.to_string());
        if let Some(index) = report.next_step() {
            let mut reading = Reading::error(error);
            warnings.finish_step(|| {}).apply(&mut reading);
            report.record(index, start, reading, None);
        } else {
            eprintln!("smoke session shutdown failed: {error}");
        }
    }
    while let Some(index) = report.next_step() {
        report.record(
            index,
            Instant::now(),
            Reading::error("session could not start this step"),
            None,
        );
    }
    report.steps.sort_by_key(|step| step.step);
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

/// The session's choices beside the release: whether item spawns are suppressed, and the walk routes folder.
#[derive(Clone, Copy)]
struct Choices<'a> {
    suppress_item_spawns: bool,
    walk_routes: Option<&'a Path>,
}

fn run_release(
    release: &Path,
    dir: &Path,
    gpu: &GpuDevice,
    start: Instant,
    report: &mut SmokeReport,
    choices: Choices<'_>,
    warnings: &Warnings,
) -> Result<()> {
    let Choices {
        suppress_item_spawns,
        walk_routes,
    } = choices;
    let source = Content::open(release)?;
    let profile = source.profile()?;
    let default_size = first_window_step(source.as_ref(), &profile, dir, start, report, warnings)?;
    let races = profile.front_data().creation.race_ids();
    let Some(&first_race) = races.first() else {
        return Err("the profile has no races".into());
    };
    // Fresh accounts let every race use its own nation and make no assumption about slot capacity. The last one
    // is the walker's (TST-042A): it logs in through the login screen and, for a family with a route, walks.
    let accounts: Vec<_> = (0..=races.len()).map(|index| format!("Smoke{index}")).collect();
    let server = Embedded::start_smoke(&source, release, &accounts)?;
    let endpoint = server.endpoint.clone();
    let walker_account = accounts.get(races.len()).ok_or("the walker has no account")?;
    let walker = WalkerPass {
        source: &source,
        endpoint: &endpoint,
        gpu,
        account: walker_account,
        race: first_race,
        name_index: races.len(),
        walk_routes,
    };
    walker.run(dir, report, warnings)?;
    let creation = Creation {
        source: &source,
        endpoint: &endpoint,
        gpu,
        dir,
        start,
    };
    let Some(mut live) = creation.run(report, warnings, &accounts)? else {
        return server.shutdown();
    };
    live.link.borrow_mut().suppress_item_spawns = suppress_item_spawns;
    let mut state = motion::Measurements::default();
    run_step(&mut live, dir, report, warnings, 1, |live| {
        motion::walk_and_run(live, &mut state)
    });
    run_step(&mut live, dir, report, warnings, 10, |live| {
        hud_checks::experience(live)
    });
    run_step(&mut live, dir, report, warnings, 2, |live| {
        motion::attack(live, &server)
    });
    run_step(&mut live, dir, report, warnings, 3, |live| {
        motion::speed_skill(live, &server, &state)
    });
    run_step(&mut live, dir, report, warnings, 4, |live| {
        windows::open(live, &source, dir)
    });
    run_step(
        &mut live,
        dir,
        report,
        warnings,
        11,
        hud_checks::open_inventory_and_check,
    );
    run_step(&mut live, dir, report, warnings, 8, |live| {
        let mut sizes = vec![bottom_bar::DESIGN];
        sizes.extend(default_size);
        bottom_bar::check(live, &sizes)
    });
    run_step(&mut live, dir, report, warnings, 12, |live| {
        hud_checks::names(live)
    });
    let mut stopped = Ok(());
    run_step(&mut live, dir, report, warnings, 5, |live| {
        let reading = quit(live);
        stopped = server.shutdown();
        reading
    });
    stopped
}

/// TST-042's step 1, one character per offered race on its own fresh account, and the world entry per nation on
/// those sessions: the first created character of each nation is started right after its creation, while its
/// session is still logged in.
struct Creation<'a> {
    source: &'a std::sync::Arc<Content>,
    endpoint: &'a super::Endpoint,
    gpu: &'a GpuDevice,
    dir: &'a Path,
    start: Instant,
}

impl<'a> Creation<'a> {
    /// Records step 1 and the world entry per nation, and returns the session of the player's character, the first
    /// created, at character select (in the world where the release gives no way back to it); none when no
    /// character was created.
    fn run(
        &self,
        report: &mut SmokeReport,
        warnings: &Warnings,
        accounts: &[String],
    ) -> Result<Option<Live<'a>>> {
        let profile = self.source.profile()?;
        let races = profile.front_data().creation.race_ids();
        let mut nations: Vec<u32> = races
            .iter()
            .filter_map(|&race| race_nation(&profile, race))
            .collect();
        nations.sort_unstable();
        nations.dedup();
        let mut player = None;
        let mut creations = Vec::new();
        let mut frame = None;
        let mut passed = true;
        let mut entries = std::collections::BTreeMap::new();
        let mut entry_frame = None;
        let mut entry_time = Duration::ZERO;
        for (index, (&race, account)) in races.iter().zip(accounts).enumerate() {
            let mut live = Live::open_smoke(self.source.clone(), self.endpoint, self.gpu)?;
            let mut reading =
                create(&mut live, account, index, race, player.is_none()).unwrap_or_else(Reading::error);
            if frame.is_none() && (!reading.passed || warnings.pending()) {
                frame = capture_frame(&mut live, self.dir, 0, &mut reading);
            }
            creations.push(json!({"race": race, "passed": reading.passed, "result": reading.measured}));
            passed &= reading.passed;
            let created = live
                .front
                .state()
                .slots
                .iter()
                .flatten()
                .any(|slot| u32::from(slot.race) == race);
            let is_player = player.is_none() && created;
            if created
                && let Some(nation) = race_nation(&profile, race)
                && !entries.contains_key(&nation)
            {
                let nation = entry::Nation {
                    id: nation,
                    race,
                    position: nations.iter().position(|&id| id == nation).unwrap_or_default(),
                };
                // The entry's warnings are its own step's; creation's so far wait for step 1.
                let creation_warnings = warnings.finish_step(|| {});
                let began = Instant::now();
                let mut reading = entry::enter_nation(&mut live, &nation, is_player);
                if !reading.passed && entry_frame.is_none() {
                    entry_frame = capture_frame(&mut live, self.dir, entry::STEP, &mut reading);
                }
                warnings
                    .finish_step(|| {
                        if entry_frame.is_none() {
                            entry_frame = capture_frame(&mut live, self.dir, entry::STEP, &mut reading);
                        }
                    })
                    .apply(&mut reading);
                warnings.restore(creation_warnings);
                entry_time += began.elapsed();
                entries.insert(nation.id, reading);
            }
            if is_player {
                player = Some(live);
            }
        }
        let mut reading = Reading::new(passed, json!(creations));
        match player.as_mut() {
            Some(live) => warnings
                .finish_step(|| {
                    if frame.is_none() {
                        frame = capture_frame(live, self.dir, 0, &mut reading);
                    }
                })
                .apply(&mut reading),
            None => warnings.finish_step(|| {}).apply(&mut reading),
        }
        report.record(0, self.start, reading, frame);
        for &nation in &nations {
            entries.entry(nation).or_insert_with(|| {
                Reading::new(
                    false,
                    json!({"nation": nation, "passed": false, "error": "step 1 created no character of this nation"}),
                )
            });
        }
        let entered = !entries.is_empty() && entries.values().all(|reading| reading.passed);
        let reading = Reading::new(
            entered,
            json!({
                "nations": entries.into_values().map(|reading| reading.measured).collect::<Vec<_>>(),
                "seconds": entry_time.as_secs_f64(),
            }),
        );
        let began = Instant::now()
            .checked_sub(entry_time)
            .unwrap_or_else(Instant::now);
        report.record(entry::STEP, began, reading, entry_frame);
        Ok(player)
    }
}

/// TST-042A's first window, which needs no client: recorded as step 7. Returns the size the window opened at.
fn first_window_step(
    source: &Content,
    profile: &Profile,
    dir: &Path,
    start: Instant,
    report: &mut SmokeReport,
    warnings: &Warnings,
) -> Result<Option<[u32; 2]>> {
    let (mut reading, size) =
        front_end::first_window(source, profile, dir).unwrap_or_else(|error| (Reading::error(error), None));
    warnings.finish_step(|| {}).apply(&mut reading);
    report.record(6, start, reading, None);
    Ok(size)
}

/// TST-042A's walker: a fresh account that logs in through the login screen (step 8) and, for a release family
/// with a walk route, creates a level-1 character, enters the world and walks the route (step 10).
struct WalkerPass<'a> {
    source: &'a std::sync::Arc<Content>,
    endpoint: &'a super::Endpoint,
    gpu: &'a GpuDevice,
    account: &'a str,
    race: u32,
    name_index: usize,
    walk_routes: Option<&'a Path>,
}

impl WalkerPass<'_> {
    fn run(&self, dir: &Path, report: &mut SmokeReport, warnings: &Warnings) -> Result<()> {
        let family = walk::family(self.source.as_ref(), &self.source.profile()?);
        // A run without a routes folder, or a family the folder has no route for, skips; a broken folder fails.
        let plan = match self.walk_routes.map(|folder| walk::route(folder, &family.name)) {
            None => Err(Ok(format!(
                "no --walk-routes folder was given; release family {:?} ({})",
                family.name, family.from
            ))),
            Some(Ok(None)) => Err(Ok(format!(
                "the walk routes folder names no route for release family {:?} ({})",
                family.name, family.from
            ))),
            Some(Ok(Some(route))) => Ok(route),
            Some(Err(error)) => Err(Err(format!("walk routes: {error}"))),
        };
        let mut live = Live::open_smoke(self.source.clone(), self.endpoint, self.gpu)?;
        let password = self
            .endpoint
            .password
            .clone()
            .ok_or("missing smoke account password")?;
        run_step(&mut live, dir, report, warnings, 7, |live| {
            front_end::login_to_world(live, self.account, &password)
        });
        let (file, route) = match plan {
            Ok(route) => route,
            Err(Ok(reason)) => {
                let mut reading = walk::skipped(Some(&family), reason);
                warnings.finish_step(|| {}).apply(&mut reading);
                report.record(9, Instant::now(), reading, None);
                return Ok(());
            }
            Err(Err(error)) => {
                let mut reading = Reading::new(false, json!({"family": family, "error": error}));
                warnings.finish_step(|| {}).apply(&mut reading);
                report.record(9, Instant::now(), reading, None);
                return Ok(());
            }
        };
        run_step(&mut live, dir, report, warnings, 9, |live| {
            if !matches!(
                live.front.screen(),
                Screen::NationSelect | Screen::CharacterSelect
            ) {
                return Err("the login pass did not reach the character screens".into());
            }
            create_character(live, self.name_index, self.race, false)?;
            motion::enter_world(live)?;
            let mut reading = walk::walk(live, &family, &route)?;
            if let Some(fields) = reading.measured.as_object_mut() {
                fields.insert("route_file".into(), json!(file));
            }
            Ok(reading)
        });
        Ok(())
    }
}

fn run_step(
    live: &mut Live<'_>,
    dir: &Path,
    report: &mut SmokeReport,
    warnings: &Warnings,
    index: usize,
    step: impl FnOnce(&mut Live<'_>) -> Result<Reading>,
) {
    let start = Instant::now();
    let mut reading = step(live).unwrap_or_else(Reading::error);
    if index == 4 {
        let missing = live
            .front
            .hud
            .as_ref()
            .into_iter()
            .flat_map(|hud| hud.windows.missing_required());
        check_window_controls(&mut reading, missing);
    }
    let capture_needed = reading.passed;
    let mut frame = if reading.passed {
        None
    } else {
        capture_frame(live, dir, index, &mut reading)
    };
    warnings
        .finish_step(|| {
            if capture_needed {
                frame = capture_frame(live, dir, index, &mut reading);
            }
        })
        .apply(&mut reading);
    list_failures(&mut reading.measured);
    report.record(index, start, reading, frame);
}

/// A step that lists its own `failures` (step 5) also lists there every other condition that failed it, so it never
/// fails with an empty list: each required control that did not resolve (Q-1242), and each rule fallback and
/// unresolved control path the step's warnings named (Q-1534). The fields themselves stay as they are.
fn list_failures(measured: &mut Json) {
    let Some(fields) = measured.as_object_mut() else {
        return;
    };
    let entries = |name: &str| {
        fields
            .get(name)
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let field = |entry: &Json, name: &str| entry.get(name).cloned().unwrap_or(Json::Null);
    let mut lines = Vec::new();
    for control in entries("unresolved_required_controls") {
        lines.push(json!({
            "error": "required control did not resolve",
            "window": field(&control, "window"), "path": field(&control, "path"),
        }));
    }
    for rule in entries("rule_fallbacks") {
        lines.push(json!({
            "error": "rule script fell back to its default rule",
            "rule": field(&rule, "rule"), "reason": field(&rule, "reason"), "count": field(&rule, "count"),
        }));
    }
    for path in entries("unresolved_paths") {
        let mut line = json!({"error": "control path did not resolve"});
        if let (Some(line), Some(path)) = (line.as_object_mut(), path.as_object()) {
            line.extend(path.clone());
        }
        lines.push(line);
    }
    if let Some(failures) = fields.get_mut("failures").and_then(Json::as_array_mut) {
        failures.extend(lines);
    }
}

fn check_window_controls<'a>(reading: &mut Reading, missing: impl Iterator<Item = (&'a str, &'a str)>) {
    let unresolved: Vec<_> = missing
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|(window, path)| json!({"window": window, "path": path}))
        .collect();
    reading.passed &= unresolved.is_empty();
    if let Some(fields) = reading.measured.as_object_mut() {
        fields.insert("unresolved_required_controls".into(), json!(unresolved));
    }
}

fn create(
    live: &mut Live<'_>,
    account: &str,
    index: usize,
    race: u32,
    will_enter_world: bool,
) -> Result<Reading> {
    live.connect_smoke(account)?;
    create_character(live, index, race, will_enter_world)
}

/// Creates a character of `race` from the nation or character screens after login (TST-042 step 1).
fn create_character(live: &mut Live<'_>, index: usize, race: u32, will_enter_world: bool) -> Result<Reading> {
    let classes = if will_enter_world {
        motion::speed_skill_classes(&live.front)
    } else {
        Vec::new()
    };
    let (nation, class_slot, points) = creation_choices(&live.front.content.profile, race, &classes)?;
    let stats = points::stats(&live.front.content.profile, points);
    live.until("nation or character select", |front| {
        matches!(front.screen(), Screen::NationSelect | Screen::CharacterSelect)
    })?;
    if live.front.screen() == Screen::NationSelect {
        show_nation_page(live, nation)?;
        click_role(live, "nation_select", &format!("nation_button.{nation}"))?;
        if live.front.ui.windows.named_window("nation_confirm").is_some() {
            click_role(live, "nation_confirm", "ok")?;
        } else {
            tap(live, "Enter")?;
        }
    }
    live.until("character select", |front| {
        front.screen() == Screen::CharacterSelect && front.state().ui_input_enabled
    })?;
    // GST-070, GST-072: the race's nation is the player's, chosen at nation select or by the only nation.
    let player_nation = live.front.state().nation.map(u32::from);
    if player_nation != Some(nation) {
        return Err(format!(
            "race {race} belongs to nation {nation}, but character select opened for nation {player_nation:?}"
        )
        .into());
    }
    if live.front.select_camera().is_some_and(|camera| camera.playing()) {
        tap(live, "Escape")?;
    }
    // GST-080 (Q-2111): whether the nation has a select scene, whose models the heading checks measure.
    let scene = live.front.select_camera().is_some();
    let opened_by = open_create(live)?;
    live.until("creation window", |front| {
        front.state().visible_windows.iter().any(|name| name == CREATE)
    })?;
    race_button_resolves(live, race, nation)?;
    click_role(live, CREATE, &format!("race_button.{race}"))?;
    click_role(live, CREATE, &format!("class_button.{class_slot}"))?;
    let slot = live.front.active_slot();
    rest_create_screen_model(live)?;
    let creation = headings(live, slot, true);
    // GST-117, GST-121 (#252): the row's stat points first, or `points_left` refuses create.
    let stat_points = points::spend(live, &stats, points)?;
    click_role(live, CREATE, "name")?;
    // Use letters so names also fit profiles which disallow digits.
    let suffix = format!("{index:x}")
        .chars()
        .map(|digit| char::from(b'A' + digit.to_digit(16).unwrap_or_default() as u8))
        .collect::<String>();
    live.front
        .queue_input(InputEvent::Text(TextEvent::Chars(format!("Playtest{suffix}"))));
    live.step()?;
    click_role(live, CREATE, "create")?;
    // GST-121, GST-123: a refusal posts a box and leaves create open; the step names it rather than waiting out the
    // slot.
    let mut refused = None;
    live.until("created character in its slot", |front| {
        let state = front.state();
        let created = state
            .slots
            .get(usize::from(slot))
            .and_then(Option::as_ref)
            .is_some_and(|row| u32::from(row.race) == race);
        refused = if created {
            None
        } else {
            state
                .boxes
                .first()
                .map(|posted| (posted.role.clone(), posted.text.clone()))
        };
        created || refused.is_some()
    })?;
    if let Some((role, text)) = refused {
        return Err(format!(
            "create was refused with the {role:?} box instead of filling slot {slot}: {text:?}"
        )
        .into());
    }
    let selected = headings(live, slot, false);
    // GST-080 (Q-2111): a nation without a select scene draws no slot or preview models, so the heading checks
    // cannot run; TST-042 logs a check a release cannot run with its reason (Q-1958) and the creation still counts.
    let headings_checked = scene;
    let mut measured = json!({"slot": slot, "opened_by": opened_by, "stat_points": stat_points, "creation": heading_json(creation), "select": heading_json(selected)});
    if !headings_checked && let Some(fields) = measured.as_object_mut() {
        fields.insert(
            "headings_skipped".into(),
            json!(format!(
                "nation {nation} has no select scene (GST-080): no slot or creation model to measure"
            )),
        );
    }
    Ok(Reading::new(
        !headings_checked
            || (creation.is_some_and(|(_, _, delta)| delta <= 10.0)
                && selected.is_some_and(|(_, _, delta)| delta <= 10.0)),
        measured,
    ))
}

/// GST-010, GST-117: the open create window must hold the race's button; else the step names the layout it opened
/// with (its nation) and the player's nation, rather than waiting for a control that cannot appear.
fn race_button_resolves(live: &mut Live<'_>, race: u32, nation: u32) -> Result<()> {
    let window = live
        .front
        .ui
        .windows
        .named_window(CREATE)
        .ok_or("no character_create window")?;
    if live
        .front
        .control(window, &format!("race_button.{race}"))
        .is_some()
    {
        return Ok(());
    }
    let opened = live.front.ui.windows.window(window);
    let layout = opened.and_then(|window| window.layout_asset()).unwrap_or("none");
    let layout_nation = opened.and_then(|window| window.tree.nation());
    Err(format!(
        "character_create has no race_button.{race} for race {race} of nation {nation}: the window opened with layout \
         {layout:?} of nation {layout_nation:?}"
    )
    .into())
}

/// Opens create from character select and names the input used. A `create` control opens it (GST-104). A select
/// window without one, as `front.select.select_or_create` allows, opens it with a start on the empty slot in view
/// (GST-101, GST-104A): a click on `start` where that resolves, else Enter.
fn open_create(live: &mut Live<'_>) -> Result<&'static str> {
    let window = live
        .front
        .ui
        .windows
        .named_window(SELECT)
        .ok_or("no character_select window")?;
    if live.front.control(window, "create").is_some() {
        click_role(live, SELECT, "create")?;
        return Ok("create");
    }
    let slot = usize::from(live.front.active_slot());
    if live.front.state().slots.get(slot).is_some_and(Option::is_some) {
        return Err(format!(
            "character_select has no create control and slot {slot} in view holds a character, so a start would not open create"
        )
        .into());
    }
    press_start(live)
}

/// GST-101, GST-104A: a start on character select: a click on `start` where that resolves, else Enter (with
/// `front.select.select_or_create` the select bar may have no `start` control). Names the input used.
pub(super) fn press_start(live: &mut Live<'_>) -> Result<&'static str> {
    let window = live
        .front
        .ui
        .windows
        .named_window(SELECT)
        .ok_or("no character_select window")?;
    if live.front.control(window, "start").is_some() {
        click_role(live, SELECT, "start")?;
        Ok("start")
    } else {
        tap(live, "Enter")?;
        Ok("enter")
    }
}

/// TST-042 step 1 (Q-2286), GST-071A: with `front.nation.pages` the session reaches `nation` as a player does,
/// pressing the shown page's `next.{nation}` until that nation's page shows and waiting out each turn. A nation whose
/// page never shows, after one press per nation, fails. Without pages it does nothing.
fn show_nation_page(live: &mut Live<'_>, nation: u32) -> Result<()> {
    if live.front.nation_page().is_none() {
        return Ok(());
    }
    let pages = live
        .front
        .content
        .profile
        .front_data()
        .creation
        .nation_ids()
        .len();
    for _ in 0..=pages {
        live.until("a nation page at rest", |front| {
            front.nation_page().is_some_and(|(_, turning)| !turning)
        })?;
        let (page, _) = live.front.nation_page().ok_or("no nation page shows")?;
        if page == nation {
            return Ok(());
        }
        click_role(live, "nation_select", &format!("next.{page}"))?;
    }
    Err(format!("nation {nation}'s page never shows after {pages} turns").into())
}

/// TST-042 step 1 (Q-2286), GST-114A: on the create screen the creation model is measured at rest, with the cursor
/// outside `preview_area` (inside it the model turns). Without the screen form it does nothing.
fn rest_create_screen_model(live: &mut Live<'_>) -> Result<()> {
    let Some(area) = live.front.create_screen_preview() else {
        return Ok(());
    };
    let [left, top, right, bottom] = area.rect.map(f64::from);
    let point = if left > 1.0 {
        CursorPosition {
            x: 1.0,
            y: top.max(1.0),
        }
    } else {
        CursorPosition {
            x: right + 1.0,
            y: bottom + 1.0,
        }
    };
    live.front.queue_input(InputEvent::CursorMoved(point));
    live.step()?;
    let rest = preview_turn(&live.front.content.profile);
    live.until("the create screen's model at rest", |front| {
        front
            .create_screen_preview()
            .is_some_and(|area| (area.angle - rest).abs() < 0.01)
    })
}

/// GST-114A: `front.create.preview`'s `turn`, the angle the create screen's model rests at.
fn preview_turn(profile: &Profile) -> f32 {
    cs_profile::engine::front::CreatePreviewSettings::from_profile(profile)
        .map_or(-18.0, |settings| settings.turn)
}

fn headings(live: &Live<'_>, slot: u8, creating: bool) -> Option<(f32, f32, f32)> {
    let (expected, actual) = live.renderer.scene.select_headings(slot, creating)?;
    // TST-042 step 1 (Q-2286): on the create screen the creation model is checked against the preview's `turn`;
    // `create_heading` does not apply there.
    let expected = if creating && live.front.create_screen_open() {
        preview_turn(&live.front.content.profile).to_radians()
    } else {
        expected
    };
    Some((
        expected.to_degrees(),
        actual.to_degrees(),
        cs_world::movement::angle_delta(expected, actual)
            .to_degrees()
            .abs(),
    ))
}

fn heading_json(value: Option<(f32, f32, f32)>) -> Json {
    value.map_or(Json::Null, |(expected, actual, delta)| json!({"expected_degrees": expected, "model_degrees": actual, "delta_degrees": delta}))
}

/// The race's nation, as character creation takes it (GST-070, GST-072).
fn race_nation(profile: &Profile, race: u32) -> Option<u32> {
    let tables = &profile.front_data().creation;
    tables
        .table("races")
        .and_then(|table| uint(table.get(race)?, "nation"))
        .or_else(|| tables.default_nation(profile))
}

fn creation_choices(profile: &Profile, race: u32, classes: &[u32]) -> Result<(u32, u32, u16)> {
    let tables = &profile.front_data().creation;
    let nation = race_nation(profile, race).ok_or("race has no nation")?;
    let class_slot = |class| {
        tables.table("classes").map_or(Some(1), |table| {
            let slot = uint(table.get(class)?, "create_slot")?;
            (tables.class_for_slot(nation, slot) == Some(class)).then_some(slot)
        })
    };
    let default = tables.default_class(race).ok_or("race has no default class")?;
    let class = classes
        .iter()
        .copied()
        .chain(std::iter::once(default))
        .find(|&class| class_slot(class).is_some() && tables.creation(race, class).is_some())
        .ok_or("race has no usable creation class")?;
    let slot = class_slot(class).ok_or("class has no creation button slot")?;
    let points = tables
        .creation(race, class)
        .ok_or("missing race/class creation row")?
        .points;
    Ok((nation, slot, points))
}

fn quit(live: &mut Live<'_>) -> Result<Reading> {
    live.front.window_event(&WindowEvent::CloseRequested, false);
    live.step()?;
    if live
        .front
        .state()
        .visible_windows
        .iter()
        .any(|name| name == "exit_menu")
    {
        live.front.window_event(&WindowEvent::CloseRequested, false);
    }
    live.until("exit code", |front| front.state().exit_code.is_some())?;
    let code = live.front.state().exit_code;
    Ok(Reading::new(code == Some(0), json!({"exit_code": code})))
}

fn click_role(live: &mut Live<'_>, window: &str, role: &str) -> Result<()> {
    let label = format!("{window}.{role}");
    // The creation UI can slide in before the named control reaches the viewport.
    let mut position = None;
    live.until(&label, |front| {
        position = role_rect(front, window, role).and_then(|rect| input::centre(&label, rect).ok());
        position.is_some()
    })?;
    click(
        live,
        position.ok_or("control centre unavailable")?,
        MouseButton::Left,
    )
}

fn role_rect(front: &mut FrontRuntime, window: &str, role: &str) -> Option<[i32; 4]> {
    let id = front.ui.windows.named_window(window)?;
    let node = front.control(id, role)?;
    let tree = &front.ui.windows.window(id)?.tree;
    tree.is_visible(node)
        .then(|| tree.node(node).map(|node| node.rect))
        .flatten()
}

/// What a click drives: the live session in a run, a recording host in tests.
trait ClickHost {
    fn queue_event(&mut self, event: InputEvent);
    /// Runs one front frame.
    fn advance(&mut self) -> Result<()>;
    /// REF-033: draws the world as the client displays it, for a press to pick a character against.
    fn draw_world(&mut self) -> Result<()>;
    /// Whether the last frame's routed input gave the world's handlers a `button` press: false when a UI window took
    /// the press or the world's handlers were closed.
    fn world_pressed(&self, button: MouseButton) -> bool;
}

impl ClickHost for Live<'_> {
    fn queue_event(&mut self, event: InputEvent) {
        self.front.queue_input(event);
    }

    fn advance(&mut self) -> Result<()> {
        self.step()
    }

    fn draw_world(&mut self) -> Result<()> {
        let now = self.front.front_time().now;
        self.draw_for_press(now)
    }

    fn world_pressed(&self, button: MouseButton) -> bool {
        let routed = &self.front.input.frame;
        let mouse = &routed.mouse;
        routed.world_handlers
            && match button {
                MouseButton::Left => mouse.left.press || mouse.left.double,
                MouseButton::Right => mouse.right.press,
                MouseButton::Middle => mouse.middle.press,
                _ => false,
            }
    }
}

/// Clicks `button` at `position` and reports whether the press reached the world's handlers. On a `world` click,
/// one aimed at a world character, the world is drawn, and the image discarded, right before the press, as the
/// replay does (REF-033): picking a character tests the detail and place it was last drawn at, and this driver
/// otherwise draws only the frames it saves.
fn click_at(
    host: &mut impl ClickHost,
    position: CursorPosition,
    button: MouseButton,
    world: bool,
) -> Result<bool> {
    host.queue_event(InputEvent::CursorMoved(position));
    // UIS-020 lets the window under the previous cursor position consume this frame's mouse input.
    host.advance()?;
    if world {
        host.draw_world()?;
    }
    host.queue_event(input::button(button, ButtonState::Pressed, position));
    host.advance()?;
    let reached = host.world_pressed(button);
    host.queue_event(input::button(button, ButtonState::Released, position));
    host.advance()?;
    Ok(reached)
}

/// Clicks a UI control.
fn click(live: &mut Live<'_>, position: CursorPosition, button: MouseButton) -> Result<()> {
    click_at(live, position, button, false).map(drop)
}

/// Clicks a world character at its projected `position` and reports whether the press reached the world.
fn click_world(live: &mut Live<'_>, position: CursorPosition, button: MouseButton) -> Result<bool> {
    click_at(live, position, button, true)
}

fn tap(live: &mut Live<'_>, key: &str) -> Result<()> {
    live.front.queue_input(InputEvent::Key(input::key(key)?));
    live.step()?;
    let mut released = input::key(key)?;
    released.state = ButtonState::Released;
    live.front.queue_input(InputEvent::Key(released));
    live.step()
}

fn binding(profile: &Profile, action: &str) -> Result<Chord> {
    profile
        .front_data()
        .bindings
        .clone()
        .unwrap_or_else(controls::default_bindings)
        .into_iter()
        .find(|binding| binding.action == action)
        .and_then(|binding| binding.keys.into_iter().next())
        .ok_or_else(|| format!("no input chord for {action}").into())
}

fn queue_chord(live: &mut Live<'_>, chord: &Chord, state: ButtonState) -> Result<()> {
    let modifier = |key: &Modifier| match key {
        Modifier::Shift => "ShiftLeft",
        Modifier::Ctrl => "ControlLeft",
        Modifier::Alt => "AltLeft",
        Modifier::Meta => "MetaLeft",
        key => key.name(),
    };
    for key in chord
        .modifiers
        .iter()
        .map(modifier)
        .chain(std::iter::once(chord.key.as_str()))
    {
        let mut event = input::key(key)?;
        event.state = state;
        live.front.queue_input(InputEvent::Key(event));
    }
    Ok(())
}

fn press_action(live: &mut Live<'_>, action: &str) -> Result<()> {
    let chord = binding(&live.front.content.profile, action)?;
    press_chord(live, &chord)
}

fn press_chord(live: &mut Live<'_>, chord: &Chord) -> Result<()> {
    queue_chord(live, chord, ButtonState::Pressed)?;
    live.step()?;
    queue_chord(live, chord, ButtonState::Released)?;
    live.step()
}

fn paced_frame(live: &mut Live<'_>) -> Result<()> {
    let next = Instant::now() + Duration::from_secs_f64(1.0 / RATE);
    live.step()?;
    std::thread::sleep(next.saturating_duration_since(Instant::now()));
    Ok(())
}

fn uint(row: RowRef<'_>, name: &str) -> Option<u32> {
    match row.get(name)? {
        Value::UInt(value) => value.try_into().ok(),
        _ => None,
    }
}

fn string<'a>(row: RowRef<'a>, name: &str) -> Option<&'a str> {
    match row.get(name)? {
        Value::Str(value) => Some(value),
        _ => None,
    }
}

fn id(row: RowRef<'_>) -> Option<u32> {
    match row.key() {
        KeyRef::U32(value) => Some(value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TST-042 step 5: a step that fails on a required control, a rule fallback or an unresolved path names each in
    // its `failures`, after its own; a step without a `failures` list is left as it is.
    #[test]
    fn tst_042_step_five_lists_every_failing_condition_in_its_failures() {
        let mut measured = json!({
            "failures": [{"window": "bag", "error": "no visible window opened"}],
            "unresolved_required_controls": [{"window": "status", "path": "tab_clan"}],
            "rule_fallbacks": [{"rule": "skill_timing", "reason": "boom", "count": 2}],
            "unresolved_paths": [
                {"window": "options", "role": null, "layout": "ui/options.cslayout", "path": "video/apply"},
            ],
        });
        list_failures(&mut measured);
        assert_eq!(
            measured["failures"],
            json!([
                {"window": "bag", "error": "no visible window opened"},
                {"error": "required control did not resolve", "window": "status", "path": "tab_clan"},
                {"error": "rule script fell back to its default rule", "rule": "skill_timing", "reason": "boom",
                 "count": 2},
                {"error": "control path did not resolve", "window": "options", "role": null,
                 "layout": "ui/options.cslayout", "path": "video/apply"},
            ])
        );
        assert_eq!(measured["unresolved_paths"].as_array().unwrap().len(), 1);

        let mut clean = json!({"failures": [], "unresolved_required_controls": []});
        list_failures(&mut clean);
        assert_eq!(clean, json!({"failures": [], "unresolved_required_controls": []}));
        let mut other = json!({"unresolved_paths": [{"window": "login", "role": "quit", "path": "quit"}]});
        list_failures(&mut other);
        assert!(other.get("failures").is_none());
    }

    #[test]
    fn step_five_fails_when_the_first_run_cell_is_missing() {
        let windows = crate::hud::windows::tests::familiar_bar(false, false);
        let mut reading = Reading::new(true, json!({}));
        check_window_controls(&mut reading, windows.missing_required());
        assert!(!reading.passed);
        assert_eq!(
            reading.measured["unresolved_required_controls"],
            json!([
                {"window": "familiar_bar", "path": "group_layout_0/area_slot_0"}
            ])
        );
    }

    /// What a click did, in order: each queued event (`move`, `press`, `release`), each front `frame` and each
    /// `draw`.
    #[derive(Default)]
    struct Clicks {
        log: Vec<&'static str>,
    }

    impl ClickHost for Clicks {
        fn queue_event(&mut self, event: InputEvent) {
            self.log.push(match event {
                InputEvent::CursorMoved(_) => "move",
                InputEvent::MouseButton {
                    state: ButtonState::Pressed,
                    ..
                } => "press",
                InputEvent::MouseButton {
                    state: ButtonState::Released,
                    ..
                } => "release",
                _ => "other",
            });
        }

        fn advance(&mut self) -> Result<()> {
            self.log.push("frame");
            Ok(())
        }

        fn draw_world(&mut self) -> Result<()> {
            self.log.push("draw");
            Ok(())
        }

        /// The press reaches the world on its own frame only.
        fn world_pressed(&self, _: MouseButton) -> bool {
            self.log.ends_with(&["press", "frame"])
        }
    }

    /// REF-033 in the smoke run (TST-042): a click on a world character draws the world once, after the frame that
    /// moved the cursor and right before the frame that takes the press, so that the press picks against the world
    /// as drawn; a click on a UI control draws nothing. Where the press went is read on the press's own frame.
    #[test]
    fn tst_042_a_world_click_draws_the_world_right_before_its_press() -> Result<()> {
        let at = CursorPosition { x: 40.0, y: 30.0 };
        let mut world = Clicks::default();
        assert!(click_at(&mut world, at, MouseButton::Left, true)?);
        assert_eq!(
            world.log,
            ["move", "frame", "draw", "press", "frame", "release", "frame"]
        );
        let mut control = Clicks::default();
        assert!(click_at(&mut control, at, MouseButton::Left, false)?);
        assert_eq!(
            control.log,
            ["move", "frame", "press", "frame", "release", "frame"]
        );
        Ok(())
    }
}
