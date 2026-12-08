//! TST-042 player input and measurements on the capture session's live runtime.

mod motion;
mod prepare;
mod warnings;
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

pub(super) const RATE: f64 = 30.0;

const CREATE: &str = "character_create";
const SELECT: &str = "character_select";
const STEPS: [(&str, &str); 6] = [
    (
        "create",
        "One character per offered race: the creation model within 10° of the slot's create_heading and the select model within 10° of facing the camera",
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
];

#[derive(Debug, Default, Serialize)]
pub struct SmokeReport {
    pub steps: Vec<SmokeStep>,
    pub elapsed_seconds: f64,
    pub session_error: Option<String>,
}

impl SmokeReport {
    pub fn passed(&self) -> bool {
        self.session_error.is_none()
            && self.steps.len() == STEPS.len()
            && self.steps.iter().all(|step| step.passed)
    }

    fn record(&mut self, index: usize, start: Instant, reading: Reading, frame: Option<String>) {
        let Some(&(name, expected)) = STEPS.get(index) else {
            return;
        };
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
    run_smoke_session(release, dir, gpu, false)
}

/// Exercises the smoke session with ground item spawns withheld from the client.
#[doc(hidden)]
pub fn run_smoke_without_item_spawns(release: &Path, dir: &Path, gpu: &GpuDevice) -> Result<SmokeReport> {
    run_smoke_session(release, dir, gpu, true)
}

fn run_smoke_session(
    release: &Path,
    dir: &Path,
    gpu: &GpuDevice,
    suppress_item_spawns: bool,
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
        suppress_item_spawns,
        &warnings,
    );
    if let Err(error) = run {
        let index = report.steps.len();
        report.session_error = Some(error.to_string());
        if index < STEPS.len() {
            let mut reading = Reading::error(error);
            warnings.finish_step(|| {}).apply(&mut reading);
            report.record(index, start, reading, None);
        } else {
            eprintln!("smoke session shutdown failed: {error}");
        }
    }
    while report.steps.len() < STEPS.len() {
        report.record(
            report.steps.len(),
            Instant::now(),
            Reading::error("session could not start this step"),
            None,
        );
    }
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

fn run_release(
    release: &Path,
    dir: &Path,
    gpu: &GpuDevice,
    start: Instant,
    report: &mut SmokeReport,
    suppress_item_spawns: bool,
    warnings: &Warnings,
) -> Result<()> {
    let source = Content::open(release)?;
    let profile = source.profile()?;
    let races = profile.front_data().creation.race_ids();
    if races.is_empty() {
        return Err("the profile has no races".into());
    }
    // Fresh accounts let every race use its own nation and make no assumption about slot capacity.
    let accounts: Vec<_> = (0..races.len()).map(|index| format!("Smoke{index}")).collect();
    let server = Embedded::start_smoke(&source, release, &accounts)?;
    let endpoint = server.endpoint.clone();
    let mut player = None;
    let mut creations = Vec::new();
    let mut frame = None;
    let mut passed = true;
    for (index, (race, account)) in races.into_iter().zip(accounts).enumerate() {
        let mut live = Live::open_smoke(source.clone(), &endpoint, gpu)?;
        let mut reading =
            create(&mut live, &account, index, race, player.is_none()).unwrap_or_else(Reading::error);
        if frame.is_none() && (!reading.passed || warnings.pending()) {
            frame = capture_frame(&mut live, dir, 0, &mut reading);
        }
        creations.push(json!({"race": race, "passed": reading.passed, "result": reading.measured}));
        passed &= reading.passed;
        if player.is_none()
            && live
                .front
                .state()
                .slots
                .iter()
                .flatten()
                .any(|slot| u32::from(slot.race) == race)
        {
            player = Some(live);
        }
    }
    let mut reading = Reading::new(passed, json!(creations));
    let Some(mut live) = player else {
        let stopped = server.shutdown();
        warnings.finish_step(|| {}).apply(&mut reading);
        report.record(0, start, reading, frame);
        return stopped;
    };
    warnings
        .finish_step(|| {
            if frame.is_none() {
                frame = capture_frame(&mut live, dir, 0, &mut reading);
            }
        })
        .apply(&mut reading);
    report.record(0, start, reading, frame);
    live.link.borrow_mut().suppress_item_spawns = suppress_item_spawns;
    let mut state = motion::Measurements::default();
    run_step(&mut live, dir, report, warnings, |live| {
        motion::walk_and_run(live, &mut state)
    });
    run_step(&mut live, dir, report, warnings, |live| {
        motion::attack(live, &server)
    });
    run_step(&mut live, dir, report, warnings, |live| {
        motion::speed_skill(live, &server, &state)
    });
    run_step(&mut live, dir, report, warnings, |live| {
        windows::open(live, &source, dir)
    });
    let mut stopped = Ok(());
    run_step(&mut live, dir, report, warnings, |live| {
        let reading = quit(live);
        stopped = server.shutdown();
        reading
    });
    stopped
}

fn run_step(
    live: &mut Live<'_>,
    dir: &Path,
    report: &mut SmokeReport,
    warnings: &Warnings,
    step: impl FnOnce(&mut Live<'_>) -> Result<Reading>,
) {
    let index = report.steps.len();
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
    report.record(index, start, reading, frame);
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
    let classes = if will_enter_world {
        motion::speed_skill_classes(&live.front)
    } else {
        Vec::new()
    };
    let (nation, class_slot, points, stat) = creation_choices(&live.front.content.profile, race, &classes)?;
    live.until("nation or character select", |front| {
        matches!(front.screen(), Screen::NationSelect | Screen::CharacterSelect)
    })?;
    if live.front.screen() == Screen::NationSelect {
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
    if live.front.select_camera().is_some_and(|camera| camera.playing()) {
        tap(live, "Escape")?;
    }
    click_role(live, SELECT, "create")?;
    live.until("creation window", |front| {
        front.state().visible_windows.iter().any(|name| name == CREATE)
    })?;
    click_role(live, CREATE, &format!("race_button.{race}"))?;
    click_role(live, CREATE, &format!("class_button.{class_slot}"))?;
    let slot = live.front.active_slot();
    let creation = headings(live, slot, true);
    for _ in 0..points {
        click_role(live, CREATE, &format!("stat_up.{stat}"))?;
    }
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
    live.until("created character in its slot", |front| {
        front
            .state()
            .slots
            .get(usize::from(slot))
            .and_then(Option::as_ref)
            .is_some_and(|row| u32::from(row.race) == race)
    })?;
    let selected = headings(live, slot, false);
    Ok(Reading::new(
        creation.is_some_and(|(_, _, delta)| delta <= 10.0)
            && selected.is_some_and(|(_, _, delta)| delta <= 10.0),
        json!({"slot": slot, "creation": heading_json(creation), "select": heading_json(selected)}),
    ))
}

fn headings(live: &Live<'_>, slot: u8, creating: bool) -> Option<(f32, f32, f32)> {
    let (expected, actual) = live.renderer.scene.select_headings(slot, creating)?;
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

fn creation_choices(profile: &Profile, race: u32, classes: &[u32]) -> Result<(u32, u32, u16, String)> {
    let tables = &profile.front_data().creation;
    let nation = tables
        .table("races")
        .and_then(|table| uint(table.get(race)?, "nation"))
        .or_else(|| tables.default_nation(profile))
        .ok_or("race has no nation")?;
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
    let stat = tables
        .table("creation_stats")
        .and_then(|table| {
            table
                .rows()
                .find_map(|row| Some(string(row, "ui_key")?.to_owned()))
        })
        .unwrap_or_default();
    Ok((nation, slot, points, stat))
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

fn click(live: &mut Live<'_>, position: CursorPosition, button: MouseButton) -> Result<()> {
    live.front.queue_input(InputEvent::CursorMoved(position));
    // UIS-020 lets the window under the previous cursor position consume this frame's mouse input.
    live.step()?;
    live.front
        .queue_input(input::button(button, ButtonState::Pressed, position));
    live.step()?;
    live.front
        .queue_input(input::button(button, ButtonState::Released, position));
    live.step()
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
}
