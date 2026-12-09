use std::time::{Duration, Instant};

use cs_engine::assets::Result;
use cs_formats::table::{KeyPart, Value};
use cs_platform::input::{ButtonState, CursorPosition, MouseButton};
use cs_server::server::DropOutcome;
use cs_world::{
    entities::{Entity, EntityId, Kind, Life, anim::Bindings},
    movement::{MovementSettings, Vec3},
};
use serde::Serialize;
use serde_json::json;
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

use super::{
    Embedded, Live, RATE, Reading, SELECT, binding, click, click_role, id, paced_frame, prepare,
    press_action, queue_chord, string, uint,
};
use crate::{front::FrontRuntime, session::messages::ServerMessage, world::pick::Selection};

const MAX_KILLS: usize = 5;
const KILL_TIMEOUT: Duration = Duration::from_secs(60);
const LOOT_TIMEOUT: Duration = Duration::from_secs(5);
const MONSTER_RADIUS_METRES: f32 = 40.0;
const MODEL_TIMEOUT: Duration = Duration::from_secs(20);
/// Measurement windows per action, when the server corrects the movement during a window.
const MEASURE_ATTEMPTS: usize = 3;

#[derive(Default)]
pub(super) struct Measurements {
    run_mps: Option<f32>,
    stat: Option<i32>,
}

#[derive(Serialize)]
struct Travel {
    action: &'static str,
    seconds: f32,
    expected_metres: f32,
    measured_metres: f32,
    frames: usize,
    mismatched_frames: usize,
    expected_clips: Vec<String>,
    measured_clips: std::collections::BTreeSet<String>,
    move_corrections: usize,
    /// Earlier windows the server's `MoveCorrection` cut short; the window above replaced them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    corrected_attempts: Vec<CorrectedAttempt>,
}

#[derive(Serialize)]
struct CorrectedAttempt {
    measured_metres: f32,
    mismatched_frames: usize,
    move_corrections: usize,
}

impl Travel {
    fn passed(&self) -> bool {
        self.mismatched_frames == 0 && within(self.measured_metres, self.expected_metres)
    }
}

pub(super) fn walk_and_run(live: &mut Live<'_>, measurements: &mut Measurements) -> Result<Reading> {
    live.link.borrow_mut().sample_world();
    click_role(live, SELECT, "start")?;
    live.until("world entry", super::super::live::world_ready)?;
    // Entry may display a profile-authored overlay before the player can move.
    for _ in 0..6 {
        live.skip_entry_scene(live.front.front_time().now);
        live.step()?;
    }
    // NQP-051 (Q-1230): while story windows show, they take every key press, so a player clicks through
    // the intro before moving. It may start after the first frames, once the quest list arrives.
    let mut story_frames = 0;
    while live.front.story_windows_shown() {
        if live.front.story_dialogue_shown() {
            return Err(
                "a story dialogue is showing on entry; only one of its choices ends it (NQP-051)".into(),
            );
        }
        if story_frames >= (RATE * 30.0) as usize {
            return Err("story windows still showing 30 s after entry (NQP-051)".into());
        }
        live.skip_entry_scene(live.front.front_time().now);
        paced_frame(live)?;
        story_frames += 1;
    }
    await_own_model(live)?;
    let stat = move_speed_stat(&live.front);
    let initial = live.front.world_player().and_then(|player| {
        player
            .character
            .stats
            .iter()
            .find(|(id, _)| Some(u32::from(*id)) == stat)
            .map(|(_, value)| *value)
    });
    measurements.stat = received_stat(live, stat).or(initial);
    let factor = measurements.stat.map_or(1.0, |value| value as f32 / 100.0);
    let settings = MovementSettings::from_profile(&live.front.content.profile);
    let walk = travel(live, false, 5, settings.walk_speed * factor)?;
    let run = travel(live, true, 5, settings.run_speed * factor)?;
    measurements.run_mps = Some(run.measured_metres / run.seconds);
    Ok(Reading::new(
        walk.passed() && run.passed(),
        json!({"move_speed": measurements.stat, "walk": walk, "run": run}),
    ))
}

/// The expected clips come from the own model, which loads off the frame and first shows a placeholder that binds
/// none. The step waits for the loaded model rather than for a number of frames.
fn await_own_model(live: &mut Live<'_>) -> Result<()> {
    let own_id = own(&live.front)?.id;
    let deadline = Instant::now() + MODEL_TIMEOUT;
    while live.renderer.scene.entity_clips(own_id).is_none() {
        if Instant::now() >= deadline {
            return Err(format!(
                "the own character's model did not load within {} s of entry",
                MODEL_TIMEOUT.as_secs()
            )
            .into());
        }
        paced_frame(live)?;
    }
    Ok(())
}

/// A server tick that runs late drops the move reports above its per-tick cap (ARCH-082) and corrects the next one
/// as too far (WLD-010). The correction places the character back and stops it for a frame, so that window no longer
/// measures the client's walk or run; it is measured again.
fn travel(live: &mut Live<'_>, run: bool, seconds: u16, expected_mps: f32) -> Result<Travel> {
    let mut corrected = Vec::new();
    loop {
        let mut sample = travel_window(live, run, seconds, expected_mps)?;
        if sample.move_corrections == 0 || corrected.len() + 1 >= MEASURE_ATTEMPTS {
            sample.corrected_attempts = corrected;
            return Ok(sample);
        }
        corrected.push(CorrectedAttempt {
            measured_metres: sample.measured_metres,
            mismatched_frames: sample.mismatched_frames,
            move_corrections: sample.move_corrections,
        });
    }
}

fn travel_window(live: &mut Live<'_>, run: bool, seconds: u16, expected_mps: f32) -> Result<Travel> {
    set_run(live, run)?;
    let action = if run { "run" } else { "walk" };
    let mut bindings = Bindings::new(Some(&live.front.content.profile), 0);
    let own_before = own(&live.front)?;
    let own_id = own_before.id;
    let idle = bindings.authored_clips(own_before, "idle");
    let expected: Vec<_> = bindings
        .authored_clips(own_before, action)
        .into_iter()
        .filter(|clip| !idle.contains(clip) && Bindings::loaded_clip_name(own_before, *clip) != Some("idle"))
        .collect();
    let expected_clips = expected
        .iter()
        .filter_map(|&clip| Bindings::loaded_clip_name(own_before, clip).map(str::to_owned))
        .collect();
    let frames = (RATE * f64::from(seconds)) as usize;
    let mut sample = Travel {
        action,
        seconds: f32::from(seconds),
        expected_metres: expected_mps * f32::from(seconds),
        measured_metres: 0.0,
        frames,
        mismatched_frames: 0,
        expected_clips,
        measured_clips: Default::default(),
        move_corrections: 0,
        corrected_attempts: Vec::new(),
    };
    let chord = binding(&live.front.content.profile, "move_forward")?;
    take_corrections(live);
    queue_chord(live, &chord, ButtonState::Pressed)?;
    let mut previous = own(&live.front)?.motion.displayed.position;
    for _ in 0..frames {
        paced_frame(live)?;
        let own = own(&live.front)?;
        let current = own.motion.displayed.position;
        let delta = current - previous;
        sample.measured_metres += delta.x.hypot(delta.z);
        previous = current;
        sample.move_corrections += take_corrections(live);
        let main = live.renderer.scene.entity_clips(own_id).map(|(main, _)| main);
        sample.mismatched_frames += usize::from(main.is_none_or(|clip| !expected.contains(&clip)));
        let name = main
            .and_then(|clip| Bindings::loaded_clip_name(own, clip))
            .unwrap_or("(no model)");
        sample.measured_clips.insert(name.into());
    }
    queue_chord(live, &chord, ButtonState::Released)?;
    paced_frame(live)?;
    Ok(sample)
}

fn set_run(live: &mut Live<'_>, run: bool) -> Result<()> {
    let running = |live: &Live<'_>| -> Result<bool> {
        Ok(live
            .front
            .world_controls()
            .ok_or("world controls unavailable")?
            .mover
            .running)
    };
    if running(live)? != run {
        press_action(live, "toggle_run")?;
    }
    if running(live)? != run {
        return Err(format!("run mode stayed {} after toggle_run", !run).into());
    }
    Ok(())
}

/// The `MoveCorrection`s received since the last world sample was taken.
fn take_corrections(live: &Live<'_>) -> usize {
    live.link
        .borrow_mut()
        .take_world_sample()
        .iter()
        .filter(|message| matches!(message, ServerMessage::MoveCorrection { .. }))
        .count()
}

fn own(front: &FrontRuntime) -> Result<&Entity> {
    front
        .world_entities()
        .and_then(|store| store.own_entity())
        .ok_or_else(|| "own entity unavailable".into())
}

fn within(actual: f32, expected: f32) -> bool {
    expected > 0.0 && (actual - expected).abs() <= 0.05 * expected
}

pub(super) fn nearest_monster(
    front: &FrontRuntime,
    qualifies: impl Fn(u32) -> bool,
) -> Result<Option<(EntityId, f32)>> {
    let origin = own(front)?.motion.displayed.position;
    Ok(front
        .world_entities()
        .into_iter()
        .flat_map(|store| store.remote())
        .filter(|entity| entity.kind == Kind::Monster && entity.life == Life::Alive)
        .map(|entity| (entity, origin.distance(entity.motion.displayed.position)))
        .filter(|(entity, distance)| *distance <= MONSTER_RADIUS_METRES && qualifies(entity.template))
        .map(|(entity, distance)| (entity.id, distance))
        .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0))))
}

pub(super) fn attack(live: &mut Live<'_>, server: &Embedded) -> Result<Reading> {
    let mut outcomes = server
        .subscribe_drop_outcomes()
        .ok_or("embedded server has no drop outcome feed")?;
    let mut prepared = Vec::new();
    let mut spawn_area = None;
    let mut kills = Vec::new();
    let mut no_drops = Vec::new();
    let mut result = Reading::new(false, json!({}));
    for attempt in 0..MAX_KILLS {
        let mut commands = Vec::new();
        let mut area = None;
        let (mut reading, died, outcome) =
            prepare::monster(live, server, attempt > 0, &mut area, &mut commands)
                .and_then(|(target, distance)| fight(live, target, distance, &mut outcomes))
                .unwrap_or_else(|error| (Reading::error(error), false, None));
        if (died || outcome.is_some())
            && let Some(fields) = reading.measured.as_object_mut()
        {
            fields.insert("prepared".into(), json!(commands));
            fields.insert("spawn_area".into(), json!(area));
            kills.push(reading.measured.clone());
        }
        prepared.append(&mut commands);
        if area.is_some() {
            spawn_area = area;
        }
        result = reading;
        let Some(no_drop) = outcome.filter(|outcome| result.passed && outcome.bundle.is_none()) else {
            break;
        };
        no_drops.push(json!({"target": no_drop.victim, "template": no_drop.template}));
    }
    let warnings = if no_drops.len() == MAX_KILLS {
        json!([{"warning": "no loot dropped in five kills", "kills": no_drops}])
    } else {
        json!([])
    };
    if let Some(fields) = result.measured.as_object_mut() {
        fields.insert("prepared".into(), json!(prepared));
        fields.insert("spawn_area".into(), json!(spawn_area));
        fields.insert("kills".into(), json!(kills));
        fields.insert("warnings".into(), warnings);
    }
    Ok(result)
}

#[derive(Default)]
struct LootObservation {
    outcome: Option<(DropOutcome, Instant)>,
    notices: Vec<LootNotice>,
    seconds_to_show: Option<f64>,
}

#[derive(Serialize)]
struct LootNotice {
    bundle: EntityId,
    corpse: Option<EntityId>,
}

impl LootObservation {
    fn bundle(&self) -> Option<EntityId> {
        self.outcome.and_then(|(outcome, _)| outcome.bundle)
    }

    fn notice(&self, target: EntityId) -> Option<&LootNotice> {
        self.notices
            .iter()
            .find(|notice| Some(notice.bundle) == self.bundle() || notice.corpse == Some(target))
    }

    fn sample(
        &mut self,
        outcomes: &mut Receiver<DropOutcome>,
        front: &FrontRuntime,
        zone: u16,
        target: EntityId,
        now: Instant,
    ) -> Result<()> {
        while self.outcome.is_none() {
            match outcomes.try_recv() {
                Ok(outcome) if outcome.zone == zone && outcome.victim == target => {
                    self.outcome = Some((outcome, now));
                }
                Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Closed) => return Err("embedded server drop outcome feed closed".into()),
            }
        }
        if self.seconds_to_show.is_none()
            && let Some((outcome, observed)) = self.outcome
            && now.duration_since(observed) <= LOOT_TIMEOUT
            && let Some(bundle) = outcome.bundle
            && front
                .world_entities()
                .and_then(|store| store.get(bundle))
                .is_some_and(|entity| entity.kind == Kind::Item)
        {
            self.seconds_to_show = Some(now.duration_since(observed).as_secs_f64());
        }
        Ok(())
    }

    fn waiting_after_death(&self, now: Instant, deadline: Instant, target: EntityId) -> bool {
        match self.outcome {
            None => now < deadline,
            Some((outcome, observed)) => {
                outcome.bundle.is_some()
                    && now < observed + LOOT_TIMEOUT
                    && (self.seconds_to_show.is_none() || self.notice(target).is_none())
            }
        }
    }
}

fn fight(
    live: &mut Live<'_>,
    target: EntityId,
    distance: f32,
    outcomes: &mut Receiver<DropOutcome>,
) -> Result<(Reading, bool, Option<DropOutcome>)> {
    let own_id = own(&live.front)?.id;
    let monster = live
        .front
        .world_entities()
        .and_then(|store| store.get(target))
        .ok_or("the client sees no live monster")?;
    let (template, initial_hp) = (monster.template, monster.hp_pct);
    let reach_radius = monster.traits.reach_radius;
    let zone = live
        .front
        .world_player()
        .ok_or("no world character for combat")?
        .zone;
    live.link.borrow_mut().take_world_sample();
    let sent_before = live.link.borrow().sent_attacks();
    if !live
        .front
        .world_target()
        .is_some_and(|selection| matches!(selection, Selection::Entity(id) if id == target))
    {
        if binding(&live.front.content.profile, "target_nearest_enemy").is_ok() {
            press_action(live, "target_nearest_enemy")?;
        }
        if !matches!(live.front.world_target(), Some(Selection::Entity(id)) if id == target) {
            let point = live
                .front
                .world_entities()
                .and_then(|store| store.get(target))
                .and_then(|entity| live.renderer.scene.session_entity_point(entity))
                .ok_or(
                    "nearest monster could not be selected by key and was outside the selectable viewport",
                )?;
            let [x, y] = point.map(f64::from);
            click(live, CursorPosition { x, y }, MouseButton::Left)?;
        }
    }
    if !matches!(live.front.world_target(), Some(Selection::Entity(id)) if id == target) {
        return Err(format!(
            "nearest monster {target}, selected {:?}",
            live.front.world_target()
        )
        .into());
    }
    if live
        .front
        .world_controls
        .as_ref()
        .is_some_and(|controls| controls.mover.running)
    {
        press_action(live, "toggle_run")?;
    }
    // Click-to-move views can chase a selected monster during auto-attack.
    let mut chase = can_chase(&live.front);
    if !chase && binding(&live.front.content.profile, "next_view").is_ok() {
        for _ in 0..4 {
            press_action(live, "next_view")?;
            chase = can_chase(&live.front);
            if chase {
                break;
            }
        }
    }
    let forward = (!chase)
        .then(|| binding(&live.front.content.profile, "move_forward"))
        .transpose()?;
    let start = Instant::now();
    let deadline = start + KILL_TIMEOUT;
    press_action(live, "auto_attack")?;
    let mut walking = false;
    let mut struck = false;
    let mut closest = distance;
    let mut max_damage = 0;
    let mut lowest_hp = initial_hp;
    let mut death_at = None;
    let mut loot = LootObservation::default();
    let mut correction_count = 0;
    let mut last_correction = None;
    let mut moving_after_strike = false;
    let mut frames = 0;
    let mut error = None;
    let mut now = Instant::now();
    while if death_at.is_some() {
        loot.waiting_after_death(now, deadline, target)
    } else {
        now < deadline
    } {
        if let Some(chord) = &forward {
            if !walking && frames == (RATE / 2.0) as usize {
                queue_chord(live, chord, ButtonState::Pressed)?;
                walking = true;
            } else if walking && struck {
                queue_chord(live, chord, ButtonState::Released)?;
                walking = false;
            }
        }
        let frame = paced_frame(live);
        now = Instant::now();
        frames += 1;
        if chase && struck && death_at.is_none() {
            moving_after_strike |= live
                .front
                .world_controls()
                .is_some_and(|controls| controls.mover.mode != cs_world::movement::Mode::Stopped);
        }
        if let Some(store) = live.front.world_entities()
            && let (Some(player), Some(monster)) = (store.own_entity(), store.get(target))
        {
            let delta = player.motion.displayed.position - monster.motion.displayed.position;
            closest = closest.min(delta.x.hypot(delta.z));
        }
        for message in live.link.borrow_mut().take_world_sample() {
            match message {
                ServerMessage::AttackResult {
                    attacker,
                    target: victim,
                    damage,
                    target_hp_pct,
                    ..
                } if attacker == own_id && victim == target => {
                    struck = true;
                    max_damage = max_damage.max(damage);
                    lowest_hp = lowest_hp.min(target_hp_pct);
                }
                ServerMessage::Death { id, .. } if id == target => {
                    death_at.get_or_insert(now);
                }
                ServerMessage::LootAvailable { bundle, corpse } => {
                    loot.notices.push(LootNotice { bundle, corpse });
                }
                ServerMessage::MoveCorrection {
                    seq,
                    position,
                    heading,
                } => {
                    correction_count += 1;
                    last_correction = Some(json!({"seq": seq, "position": position, "heading": heading}));
                }
                _ => {}
            }
        }
        let sampled = loot.sample(outcomes, &live.front, zone, target, now);
        if let Err(failure) = frame.and(sampled) {
            error = Some(failure.to_string());
            break;
        }
    }
    let cleanup = stop_fight(live, forward.as_ref().filter(|_| walking));
    let error = error.or_else(|| cleanup.err().map(|failure| failure.to_string()));
    let (outcome, template) = match loot.outcome {
        Some((outcome, _)) if outcome.bundle.is_some() => ("bundle", outcome.template),
        Some((outcome, _)) => ("no_drop", outcome.template),
        None => ("unobserved", template),
    };
    let server_outcome = loot.outcome.map(|(outcome, _)| outcome);
    let no_drop = server_outcome.is_some_and(|outcome| outcome.bundle.is_none());
    let died = death_at.is_some();
    let reading = Reading::new(
        error.is_none()
            && max_damage > 0
            && lowest_hp < initial_hp
            && died
            && (no_drop || loot.seconds_to_show.is_some()),
        json!({"zone": zone, "target": target, "template": template, "initial_distance_metres": distance, "max_damage": max_damage,
        "attack_requests": live.link.borrow().sent_attacks().saturating_sub(sent_before),
        "player_state": own(&live.front).ok().map(|player| player.state),
        "initial_hp_percent": initial_hp, "lowest_hp_percent": lowest_hp, "died": died,
        "outcome": outcome, "bundle": loot.bundle(), "bundle_shown": loot.seconds_to_show.is_some(),
        "seconds_to_show": loot.seconds_to_show, "loot_available": loot.notice(target),
        "loot_bundle": loot.notice(target).map(|notice| notice.bundle),
        "closest_distance_metres": closest, "chase_enabled": chase, "target_reach_radius": reach_radius,
        "move_corrections": correction_count, "last_move_correction": last_correction,
        "moving_after_strike": moving_after_strike,
        "seconds": death_at.unwrap_or(now).duration_since(start).as_secs_f64(), "error": error}),
    );
    Ok((reading, died, server_outcome))
}

fn stop_fight(live: &mut Live<'_>, forward: Option<&cs_profile::engine::controls::Chord>) -> Result<()> {
    if let Some(chord) = forward {
        queue_chord(live, chord, ButtonState::Released)?;
        paced_frame(live)?;
    }
    if live.front.world_auto_attack() {
        press_action(live, "auto_attack")?;
    }
    Ok(())
}

fn can_chase(front: &FrontRuntime) -> bool {
    front
        .world_controls()
        .is_some_and(|controls| controls.camera.click_to_move(&front.content.profile))
}

fn move_speed_stat(front: &FrontRuntime) -> Option<u32> {
    front.content.tables.get("stats")?.rows().find_map(|row| {
        (string(row, "key") == Some("move_speed"))
            .then(|| id(row))
            .flatten()
    })
}

fn received_stat(live: &Live<'_>, stat: Option<u32>) -> Option<i32> {
    live.link
        .borrow_mut()
        .take_world_sample()
        .into_iter()
        .filter_map(|message| {
            let ServerMessage::SelfStats { stats, .. } = message else {
                return None;
            };
            stats
                .into_iter()
                .find(|value| Some(u32::from(value.id)) == stat)
                .map(|value| value.value)
        })
        .next_back()
}

#[derive(Debug)]
struct SpeedSkill {
    id: u32,
    cast: Option<String>,
    release: Option<String>,
    percent: f32,
    add: f32,
}

fn first_speed_skill(front: &FrontRuntime, baseline: f32) -> Option<SpeedSkill> {
    let effects = front.content.tables.get("skill_effects")?;
    let mut neutral = None;
    for skill in front.content.tables.get("skills")?.rows() {
        let skill_id = id(skill)?;
        let mut percent = 1.0;
        let mut add = 0.0;
        let mut found = false;
        for effect in effects
            .find_prefix(&[KeyPart::U32(skill_id)])
            .filter_map(|index| effects.row(index))
        {
            if let Some(Value::List(modifiers)) = effect.get("mods") {
                for row in modifiers {
                    let Some(fields) = row.record_fields() else {
                        continue;
                    };
                    let fields: std::collections::BTreeMap<_, _> = fields.collect();
                    if !matches!(fields.get("value"), Some(Value::Str("move_speed"))) {
                        continue;
                    }
                    found = true;
                    if let Some(Value::UInt(amount)) = fields.get("percent") {
                        percent *= *amount as f32 / 100.0;
                    }
                    if let Some(Value::Int(amount)) = fields.get("add") {
                        add += *amount as f32;
                    }
                }
            }
        }
        if found {
            let skill = SpeedSkill {
                id: skill_id,
                cast: string(skill, "cast_action").map(str::to_owned),
                release: string(skill, "release_action").map(str::to_owned),
                percent,
                add,
            };
            if baseline * percent + add > baseline {
                return Some(skill);
            }
            if percent == 1.0 && add == 0.0 {
                neutral.get_or_insert(skill);
            }
        }
    }
    neutral
}

pub(super) fn speed_skill_classes(front: &FrontRuntime) -> Vec<u32> {
    let Some(skill) = first_speed_skill(front, 100.0) else {
        return Vec::new();
    };
    match front
        .content
        .tables
        .get("skills")
        .and_then(|table| table.get(skill.id)?.get("classes"))
    {
        Some(Value::List(classes)) => classes
            .iter()
            .filter_map(|class| match class {
                Value::UInt(class) => u32::try_from(*class).ok(),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub(super) fn speed_skill(
    live: &mut Live<'_>,
    server: &Embedded,
    measured: &Measurements,
) -> Result<Reading> {
    let baseline = measured.stat.unwrap_or(100) as f32;
    let Some(skill) = first_speed_skill(&live.front, baseline) else {
        return Ok(Reading::new(
            true,
            json!({"applicable": false, "reason": "profile has no movement-speed skill"}),
        ));
    };
    let row = live
        .front
        .content
        .tables
        .get("skills")
        .and_then(|table| table.get(skill.id));
    let requirements = json!({
        "tree": row.and_then(|row| uint(row, "tree")),
        "page": row.and_then(|row| uint(row, "page")),
        "required": row.and_then(|row| uint(row, "required")),
        "character_class": live.front.hud.as_ref().map(|hud| hud.items.player.class),
        "character_level": live.front.hud.as_ref().map(|hud| hud.items.player.level),
    });
    let mut prepared = Vec::new();
    let skill_id = skill.id;
    let preparation = prepare::skill(live, server, skill_id, &mut prepared);
    let learned = matches!(preparation, Ok(true));
    let mut assignment = super::windows::SkillAssignment::default();
    let mut result = preparation
        .and_then(|_| measure_speed_skill(live, measured, skill, &mut assignment))
        .unwrap_or_else(Reading::error);
    if let Some(fields) = result.measured.as_object_mut() {
        fields.insert("skill".into(), json!(skill_id));
        fields.insert("requirements".into(), requirements);
        fields.insert("prepared".into(), json!(prepared));
        fields.insert("hotkey_assignment".into(), json!(assignment));
        if learned {
            fields.insert("learned".into(), json!(skill_id));
        }
    }
    Ok(result)
}

fn measure_speed_skill(
    live: &mut Live<'_>,
    measured: &Measurements,
    skill: SpeedSkill,
    assignment: &mut super::windows::SkillAssignment,
) -> Result<Reading> {
    let stats_id = move_speed_stat(&live.front);
    let baseline_stat = live
        .front
        .hud
        .as_ref()
        .and_then(|hud| {
            let stat = u16::try_from(stats_id?).ok()?;
            hud.items.player.stats.get(&stat).copied()
        })
        .or(measured.stat);
    let baseline = baseline_stat.unwrap_or(100) as f32;
    let expected_stat = baseline * skill.percent + skill.add;
    let nominal_run_mps = MovementSettings::from_profile(&live.front.content.profile).run_speed;
    let mut baseline_mps = measured.run_mps.ok_or("no baseline run speed")?;
    if baseline != measured.stat.unwrap_or(100) as f32 {
        let run = travel(live, true, 2, nominal_run_mps * baseline / 100.0)?;
        baseline_mps = run.measured_metres / run.seconds;
    }
    let own_id = own(&live.front)?.id;
    let mut bindings = Bindings::new(Some(&live.front.content.profile), 0);
    let model = own(&live.front)?;
    let idle = bindings.authored_clips(model, "idle");
    let expected_clips: Vec<_> = skill
        .cast
        .iter()
        .chain(skill.release.iter())
        .flat_map(|action| bindings.authored_clips(model, action))
        .filter(|clip| !idle.contains(clip))
        .collect();
    let expected_mps = nominal_run_mps * expected_stat / 100.0;
    let expected_increase = nominal_run_mps * (expected_stat - baseline) / 100.0;
    live.link.borrow_mut().take_world_sample();
    let chord = super::windows::cast_skill(live, skill.id, assignment);
    let mut cast_clip = None;
    // A skill that binds no cast or release clip (an instant non-melee cast, Q-1105) has none to play.
    let clip_free = expected_clips.is_empty();
    let mut received = None;
    let mut skill_reply = None;
    let mut cast_seen = false;
    let mut cast_frames = Vec::new();
    let mut previous = own(&live.front)?.motion.displayed.position;
    let mut confirmed_cooldown = None;
    for frame in 0..(RATE * 8.0) as usize {
        let Ok(chord) = &chord else { break };
        paced_frame(live)?;
        if frame == 0 {
            queue_chord(live, chord, ButtonState::Released)?;
        }
        for message in live.link.borrow_mut().take_world_sample() {
            match message {
                ServerMessage::SkillCastStart {
                    caster, skill: id, ..
                } if caster == own_id && id == skill.id => cast_seen = true,
                ServerMessage::SkillFire {
                    caster,
                    skill: id,
                    cooldown,
                    ..
                } if caster == own_id && id == skill.id => {
                    cast_seen = true;
                    confirmed_cooldown = cooldown;
                }
                ServerMessage::SelfStats { stats, .. } => {
                    received = stats
                        .into_iter()
                        .find(|value| Some(u32::from(value.id)) == stats_id)
                        .map(|value| value.value)
                        .or(received);
                }
                ServerMessage::SkillFailed { skill: id, code, .. } if id == skill.id => {
                    skill_reply = Some(format!("{code:?}"))
                }
                _ => {}
            }
        }
        if let Some((main, upper)) = live.renderer.scene.entity_clips(own_id)
            && let Some(clip) = std::iter::once(main)
                .chain(upper)
                .find(|clip| expected_clips.contains(clip))
        {
            cast_clip = Bindings::loaded_clip_name(own(&live.front)?, clip).map(str::to_owned);
        }
        let sample = speed_frame(&live.front, &mut previous)?;
        cast_frames.push(sample);
        if received.is_some_and(|value| value as f32 > baseline) && (clip_free || cast_clip.is_some()) {
            break;
        }
    }
    let mut held_after_buff = Vec::new();
    let mut run_frames = Vec::new();
    let mut run_corrections = 0;
    let mut corrected_runs = Vec::new();
    let buff_seen =
        received.is_some_and(|value| value as f32 > baseline) && (clip_free || cast_clip.is_some());
    if buff_seen {
        // A main cast stops movement at prepare (SKC-051). The stat can arrive while
        // the cast or a movement lock from its effects is still active (INP-088).
        for _ in 0..(RATE * 8.0) as usize {
            if !movement_held(&live.front)? {
                break;
            }
            paced_frame(live)?;
            held_after_buff.push(speed_frame(&live.front, &mut previous)?);
        }
        if !movement_held(&live.front)? {
            set_run(live, true)?;
            let forward = binding(&live.front.content.profile, "move_forward")?;
            // As in step 2, a window the server corrected is measured again.
            for attempt in 1..=MEASURE_ATTEMPTS {
                run_frames.clear();
                run_corrections = 0;
                take_corrections(live);
                queue_chord(live, &forward, ButtonState::Pressed)?;
                previous = own(&live.front)?.motion.displayed.position;
                for _ in 0..(RATE * 2.0) as usize {
                    paced_frame(live)?;
                    run_frames.push(speed_frame(&live.front, &mut previous)?);
                    run_corrections += take_corrections(live);
                }
                queue_chord(live, &forward, ButtonState::Released)?;
                paced_frame(live)?;
                if run_corrections == 0 || attempt == MEASURE_ATTEMPTS {
                    break;
                }
                let (metres, seconds) = distance_and_time(run_frames.iter());
                corrected_runs
                    .push(json!({"metres": metres, "seconds": seconds, "move_corrections": run_corrections}));
            }
        }
    }
    let (metres, seconds) = distance_and_time(run_frames.iter());
    let (moving_metres, moving_seconds) = distance_and_time(run_frames.iter().filter(|frame| frame.moving()));
    let speed = (seconds > 0.0).then(|| metres / seconds);
    let steady_speed = (moving_seconds > 0.0).then(|| moving_metres / moving_seconds);
    let still = run_frames.iter().filter(|frame| !frame.moving()).count();
    Ok(Reading::new(
        expected_stat > baseline
            && cast_seen
            && buff_seen
            && speed.is_some_and(|speed| {
                within(speed, expected_mps) && within(speed - baseline_mps, expected_increase)
            }),
        json!({"cast_action": skill.cast, "release_action": skill.release, "played_clip": cast_clip,
        "skill_confirmed": cast_seen, "confirmed_cooldown_seconds": confirmed_cooldown,
        "input_error": chord.err().map(|error| error.to_string()),
        "skill_reply": skill_reply, "baseline_move_speed": baseline_stat, "self_stats_move_speed": received,
        "expected_move_speed": expected_stat, "baseline_mps": baseline_mps, "expected_mps": expected_mps,
        "measured_mps": speed, "steady_mps": steady_speed, "still_frames": still,
        "held_after_buff_frames": held_after_buff.len(), "cast_frames": cast_frames,
        "held_after_buff": held_after_buff, "run_frames": run_frames, "run_move_corrections": run_corrections,
        "corrected_runs": corrected_runs}),
    ))
}

#[derive(Serialize)]
struct SpeedFrame {
    dt: f32,
    metres: f32,
    speed_factor: f32,
    casting: bool,
    rooted: bool,
    movement_held: bool,
}

impl SpeedFrame {
    fn moving(&self) -> bool {
        self.metres > 0.0001
    }
}

fn movement_held(front: &FrontRuntime) -> Result<bool> {
    let mover = &front.world_controls().ok_or("world controls unavailable")?.mover;
    let locks = mover.locks;
    Ok(locks.casting
        || locks.rooted
        || locks.stunned
        || locks.dead
        || locks.awaiting_placement
        || locks.merchant
        || mover.form.move_locked)
}

fn speed_frame(front: &FrontRuntime, previous: &mut Vec3) -> Result<SpeedFrame> {
    let controls = front.world_controls().ok_or("world controls unavailable")?;
    let position = own(front)?.motion.displayed.position;
    let delta = position - *previous;
    *previous = position;
    Ok(SpeedFrame {
        dt: front.front_time().dt,
        metres: delta.x.hypot(delta.z),
        speed_factor: controls.speed_factor(),
        casting: controls.mover.locks.casting,
        rooted: controls.mover.locks.rooted,
        movement_held: movement_held(front)?,
    })
}

fn distance_and_time<'a>(frames: impl Iterator<Item = &'a SpeedFrame>) -> (f32, f32) {
    frames.fold((0.0, 0.0), |(metres, seconds), frame| {
        (metres + frame.metres, seconds + frame.dt)
    })
}
