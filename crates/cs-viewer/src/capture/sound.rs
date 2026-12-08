use std::{collections::BTreeMap, io, path::Path, sync::Arc};

use cs_audio::game::characters::{
    CharacterSound, CharacterSounds, EquipmentSounds, LooksSounds, SlotRanges, SoundAction, SoundSlots,
};
use cs_audio::game::events::{DecodedAssets, SoundAssets, SoundPlayback, SoundTable};
use cs_audio::game::log::SoundProbe;
use cs_audio::listener::{Attenuation, Listener};
use cs_audio::mixer::{Mixer, SAMPLE_RATE, Settings as MixerSettings};
use cs_audio::output::NullOutput;
use cs_audio::{SoundLog, VoiceKind};
use cs_engine::assets::{
    PrerequisiteMissing, ReleaseProfile, Result, RuntimeProfile, audio_config, read_kind,
};
use cs_engine::capture::model::{Capture, ClipRef, Play, TICKS_PER_SECOND, Timing, TimingKind, tick_at};
use cs_engine::scene::character::{AnimationSource, step_capture};
use cs_formats::character::{EventKind, clips, descriptor};
use cs_formats::table::Value;
use cs_pack_core::{AssetKind, Resolver};
use cs_profile::{Profile, engine::audio};
use cs_render::shading::Camera;
use cs_world::effects::hit::{EffectEntity, EffectWorld, ProjectileSettings};
use cs_world::effects::instance::EffectRuntime;
use cs_world::effects::motion::{Motion, MotionSettings};
use cs_world::effects::part::EffectFrame;
use cs_world::effects::request::{Destination, EffectRequest, RequestState};
use cs_world::effects::table::EffectLibrary;
use cs_world::effects::{EffectCamera, EffectDetail};
use cs_world::looks::LooksTable;
use glam::{Mat3, Vec3};
use serde::{Deserialize, Serialize};

use super::References;
use super::effects::{CAPTURE_GROUND, SEED, camera};
use super::scene::{Dressing, LOOKS_TABLE, looks, object_asset};
use super::settings::Settings;
use super::timing::{Comparison, Rows, read_rows, time_rounding};

const EFFECTS_TABLE: &str = "tables/effects.cstbl";
const SOUND_TABLE: &str = "tables/sound.cstbl";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
enum Mark {
    #[serde(rename = "sound_mark_0", alias = "0", alias = "sound0")]
    First,
    #[serde(rename = "sound_mark_1", alias = "1", alias = "sound1")]
    Second,
}

impl Mark {
    fn from_event(event: EventKind) -> Option<Self> {
        match event {
            EventKind::Sound0 => Some(Self::First),
            EventKind::Sound1 => Some(Self::Second),
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct SoundRow {
    t: f64,
    mark: Mark,
    sound_column: String,
    #[serde(deserialize_with = "sound_ids")]
    sound_id: Vec<u32>,
}

fn sound_ids<'de, D: serde::Deserializer<'de>>(value: D) -> std::result::Result<Vec<u32>, D::Error> {
    String::deserialize(value)?
        .split('|')
        .map(|id| id.trim().parse().map_err(serde::de::Error::custom))
        .collect()
}

#[derive(Debug, Serialize)]
pub(super) struct SoundEvent {
    mark: Mark,
    #[serde(flatten)]
    sound: LoggedSound,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct EffectRow {
    t: f64,
    effect_capture: String,
    effect_row: u32,
    sound_id: u32,
    sound_file: String,
}

#[derive(Debug, Serialize)]
pub(super) struct EffectEvent {
    t: f64,
    effect_capture: String,
    effect_row: u32,
    sound_file: Option<String>,
    sound: Option<LoggedSound>,
}

#[derive(Debug, Serialize)]
struct LoggedSound {
    t: f64,
    sound_id: u32,
    voice_kind: &'static str,
    position: Option<[f32; 3]>,
    gain: f32,
    pan: f32,
}

impl From<SoundLog> for LoggedSound {
    fn from(sound: SoundLog) -> Self {
        Self {
            t: sound.time,
            sound_id: sound.sound_id,
            voice_kind: match sound.voice_kind {
                VoiceKind::Ui => "ui",
                VoiceKind::Positional => "positional",
                VoiceKind::Stream => "stream",
            },
            position: sound.position,
            gain: sound.gain,
            pan: sound.pan,
        }
    }
}

struct Audio<A> {
    mixer: Mixer,
    sounds: SoundTable,
    files: BTreeMap<u32, String>,
    assets: A,
    probe: SoundProbe,
    listener: Listener,
    curve: Attenuation,
}

fn open_audio<'a>(
    resolver: &'a Resolver,
    profile: &Profile,
    settings: &Settings,
    listener: Listener,
) -> Result<Audio<impl SoundAssets + 'a>> {
    let source = ReleaseProfile(resolver);
    object_asset(resolver, SOUND_TABLE)?;
    let table = profile.tables().open_from(&source, "sound")?;
    let files = table
        .rows()
        .filter_map(|row| match (row.get("id"), row.get("asset")) {
            (Some(Value::UInt(id)), Some(Value::Asset(file))) => {
                Some((u32::try_from(id).ok()?, file.to_owned()))
            }
            _ => None,
        })
        .collect();
    let sounds = SoundTable::bind(table)?;
    let config = audio_config(profile);
    let mut mixer_settings = MixerSettings::default();
    mixer_settings.effect_distance = settings
        .effect_distance
        .or_else(|| {
            profile
                .int(audio::EFFECT_DISTANCE)
                .and_then(|n| u8::try_from(n).ok())
        })
        .unwrap_or(mixer_settings.effect_distance);
    mixer_settings.effects = settings
        .audio_effects
        .or_else(|| profile.bool(audio::EFFECTS))
        .unwrap_or(mixer_settings.effects);
    let mut mixer = Mixer::new(config, mixer_settings)?;
    mixer.set_listener(listener);
    let read = move |file: &str| -> io::Result<Arc<[u8]>> {
        let bytes = (|| -> Result<_> {
            let (id, kind) = object_asset(resolver, file)?;
            if !matches!(kind, AssetKind::Sound | AssetKind::Music) {
                return Err(format!("{id} is {kind}, expected sound or music").into());
            }
            Ok(resolver.read(&id)?)
        })();
        bytes.map(Arc::from).map_err(io::Error::other)
    };
    Ok(Audio {
        mixer,
        sounds,
        files,
        assets: DecodedAssets::new(read),
        probe: SoundProbe::new(0),
        listener,
        curve: config.attenuation,
    })
}

impl<A: SoundAssets> Audio<A> {
    fn advance_to(&mut self, sample: u64) {
        let current = self.mixer.frame();
        NullOutput.advance(&mut self.mixer, sample.saturating_sub(current));
    }

    fn playback(&mut self) -> SoundPlayback<'_> {
        SoundPlayback::new(&mut self.mixer, &self.sounds, &mut self.assets).with_probe(
            &mut self.probe,
            self.listener,
            self.curve,
        )
    }
}

pub(super) fn character(
    capture: &Capture,
    folder: &Path,
    timing: &Timing,
    resolver: &Resolver,
    viewer: &RuntimeProfile,
    settings: &Settings,
) -> Result<Comparison> {
    let expected = read_rows(folder, timing, TimingKind::Sound, |row: &SoundRow| Ok(row.t))?;
    let mut actors = Vec::new();
    for object in &capture.scene.objects {
        if object.trigger.is_some()
            || object.pose.is_some()
            || object.clip.is_none() && object.frame.is_none()
        {
            continue;
        }
        let (id, kind) = object_asset(resolver, &object.asset)?;
        if kind == AssetKind::Character {
            actors.push((object, id));
        }
    }
    let [(object, id)] = actors.as_slice() else {
        return Err("sound timing capture needs exactly one animated character".into());
    };
    looks(object, resolver, &viewer.profile)?;
    object_asset(resolver, LOOKS_TABLE)?;
    let profile = &viewer.profile;
    let looks = LooksTable::open_from(profile.tables(), &ReleaseProfile(resolver))?;
    let row = looks
        .for_character(id.as_str())
        .ok_or_else(|| PrerequisiteMissing(format!("looks row for {id}")))?;
    let mut looks_sounds = LooksSounds {
        movement: row.sound_move.unwrap_or(0),
        struck: row.sound_struck.unwrap_or(0),
        breathe: row.sound_breathe.unwrap_or(0),
        attack: row.sound_attack.unwrap_or(0),
        death: [row.sound_death_a.unwrap_or(0), row.sound_death_b.unwrap_or(0)],
    };
    let blow = profile
        .int(audio::BLOW_SOUND)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let descriptor = descriptor::parse(&read_kind(resolver, id, AssetKind::Character)?)?;
    let source = AnimationSource::load(resolver, viewer, &descriptor)?;
    let slots = if object.equipped() {
        let sounds = Dressing::load(resolver, viewer)?
            .outfit(object, &descriptor, &source)?
            .sounds;
        looks_sounds.attack = sounds.attack;
        SoundSlots {
            movement: sounds.movement,
            struck: sounds.struck,
            breathe: sounds.breathe,
            blow: sounds.blow,
            attack: sounds.attack,
            upper_armour: sounds.upper_armour,
            lower_armour: sounds.lower_armour,
            shield: sounds.shield,
            death: sounds.death,
        }
    } else {
        SoundSlots::resolve(looks_sounds, EquipmentSounds::default(), blow)
    };
    let mut animation = source.capture_playback(object.clip.as_ref(), object.frame, object.play)?;
    let action = if let Some(action) = &object.action {
        SoundAction::from_action(action)
    } else {
        let mut hint = None;
        if object.play == Play::Once || expected.is_empty() {
            let clip_table = clips::parse(&read_kind(
                resolver,
                &descriptor.clips.parse()?,
                AssetKind::Animation,
            )?)?;
            let clip = match &object.clip {
                Some(ClipRef::Name(name)) => clip_table.by_name(name),
                Some(ClipRef::Index(index)) => clip_table.get(*index),
                None => clip_table.get(animation.as_ref().map_or(0, |runtime| runtime.main().clip)),
            };
            hint = clip.and_then(|clip| {
                named_action(&clip.name).or_else(|| clip.label.as_deref().and_then(named_action))
            });
        }
        legacy_sound_action(looks_sounds, object.play, hint, &expected)?
    };
    let defaults = SlotRanges::default();
    let mut character_sounds = CharacterSounds::new(
        SEED,
        profile.float(audio::BLOW_OFFSET).unwrap_or(6.0) as f32,
        SlotRanges {
            fill: profile
                .float(audio::SLOT_FILL_RANGE)
                .map_or(defaults.fill, |value| value as f32),
            empty: profile
                .float(audio::SLOT_EMPTY_RANGE)
                .map_or(defaults.empty, |value| value as f32),
        },
    )?;
    let character = CharacterSound {
        id: 1,
        position: object.position,
        slots: &slots,
    };
    let listener = Listener {
        feet: object.position,
        heading: object.heading,
    };
    let mut audio = open_audio(resolver, profile, settings, listener)?;
    character_sounds.update_slots(&mut audio.mixer, character, true, action != SoundAction::Dying);
    let span = expected.last().map_or(0.0, |row| row.t) + timing.tolerance;
    let ticks = tick_at(span)?;
    let mut observed = Vec::new();
    if let Some(runtime) = animation.as_mut() {
        for tick in 1..=ticks {
            step_capture(runtime, 1.0 / TICKS_PER_SECOND as f32)?;
            audio.advance_to(u64::from(tick) * u64::from(SAMPLE_RATE / TICKS_PER_SECOND));
            for event in runtime.drain_events() {
                if let Some(mark) = Mark::from_event(event.event.kind) {
                    character_sounds.animation_event(
                        &mut audio.playback(),
                        character,
                        action,
                        event.event.kind,
                    )?;
                    observed.extend(audio.probe.drain().map(|sound| SoundEvent {
                        mark,
                        sound: sound.into(),
                    }));
                }
            }
        }
    }

    let mut reason = None;
    let mut max_time_error: f64 = 0.0;
    let mut expected_sounds = expected.len();
    let mut events = observed.iter().peekable();
    for (index, row) in expected.iter().enumerate() {
        let matches = events.peek().is_some_and(|event| {
            row.mark == event.mark
                && row.sound_id.contains(&event.sound.sound_id)
                && (event.sound.t - row.t).abs() <= timing.tolerance + time_rounding(row.t, event.sound.t)
        });
        // A list of alternative IDs can include both audible and silent outcomes. ID 0 plays nothing (spec#33 item 3),
        // like a row without an asset (spec#38).
        if !matches
            && row
                .sound_id
                .iter()
                .any(|&id| id == 0 || audio.sounds.is_silent(id))
        {
            expected_sounds -= 1;
            continue;
        }
        let Some(event) = events.next() else {
            continue;
        };
        let error = (event.sound.t - row.t).abs();
        max_time_error = max_time_error.max(error);
        if reason.is_none() && !matches {
            reason = Some(format!(
                "sound {} expected {:?} with ID in {:?} at {:.6}s, observed {:?} with ID {} at {:.6}s",
                index + 1,
                row.mark,
                row.sound_id,
                row.t,
                event.mark,
                event.sound.sound_id,
                event.sound.t
            ));
        }
    }
    if reason.is_none() && expected_sounds != observed.len() {
        reason = Some(format!(
            "expected {expected_sounds} sounds, observed {} through {span:.6}s",
            observed.len()
        ));
    }
    Ok(Comparison {
        expected_markers: expected_sounds,
        actual_markers: observed.len(),
        max_time_error,
        tolerance: timing.tolerance,
        reason,
        rows: Rows::Sound { expected, observed },
    })
}

fn named_action(label: &str) -> Option<SoundAction> {
    label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find_map(|word| match word.to_ascii_lowercase().as_str() {
            "death" | "die" | "dying" => Some(SoundAction::Dying),
            "walk" | "run" => Some(SoundAction::Moving),
            "attack" => Some(SoundAction::Attack),
            "idle" | "breathe" => Some(SoundAction::Idle),
            _ => None,
        })
}

fn legacy_sound_action(
    looks: LooksSounds,
    play: Play,
    hint: Option<SoundAction>,
    expected: &[SoundRow],
) -> Result<SoundAction> {
    let slots = [
        (SoundAction::Moving, looks.movement, "sound_move"),
        (SoundAction::Attack, looks.attack, "sound_attack"),
        (SoundAction::Idle, looks.breathe, "sound_breathe"),
    ];
    let matching_id = |id: u32| id != 0 && expected.iter().all(|row| row.sound_id.contains(&id));
    let mut matching = slots.iter().filter(|(_, id, _)| matching_id(*id));
    let first = matching.next();
    if play == Play::Once
        && (hint == Some(SoundAction::Dying)
            || hint.is_none()
                && (expected.iter().any(|row| row.sound_column.contains("death"))
                    || first.is_none() && !expected.is_empty() && looks.death.into_iter().any(matching_id)))
    {
        return Ok(SoundAction::Dying);
    }
    if expected.is_empty() {
        return Ok(hint
            .filter(|action| *action != SoundAction::Dying)
            .unwrap_or(SoundAction::Idle));
    }
    if let Some((action, _, _)) = first
        && matching.next().is_none()
    {
        return Ok(*action);
    }
    // The recorded slot can disambiguate aliases, and lets mismatched IDs reach the comparator.
    slots
        .iter()
        .find(|(_, _, column)| expected.iter().all(|row| row.sound_column == *column))
        .map(|(action, _, _)| *action)
        .ok_or_else(|| "sound timing cannot determine the character action from the looks row and CSV".into())
}

struct EmptyWorld;

impl EffectWorld for EmptyWorld {
    fn entity(&self, _id: u32) -> Option<EffectEntity> {
        None
    }
}

pub(super) fn effect(
    capture: &Capture,
    folder: &Path,
    timing: &Timing,
    resolver: &Resolver,
    viewer: &RuntimeProfile,
    settings: &Settings,
    references: &References<'_>,
) -> Result<Comparison> {
    let expected = read_rows(folder, timing, TimingKind::EffectTrigger, |row: &EffectRow| {
        Ok(row.t)
    })?;
    let profile = &viewer.profile;
    let source = ReleaseProfile(resolver);
    object_asset(resolver, EFFECTS_TABLE)?;
    let mut library = EffectLibrary::load(profile.tables(), &source)?;
    let mut runtime = EffectRuntime::<RequestState>::from_profile(SEED, profile)?;
    let motion = MotionSettings::from_profile(profile);
    let projectile = ProjectileSettings::from_profile(profile);
    let mut audio = open_audio(resolver, profile, settings, Listener::default())?;
    let mut observed = Vec::new();
    let mut reason = None;
    let mut max_time_error: f64 = 0.0;
    let mut tick = 0;
    for row in &expected {
        let effect = library
            .table()
            .get(row.effect_row)
            .ok_or_else(|| format!("unknown effect row {}", row.effect_row))?;
        let (position, camera) = trigger_placement(capture, references, row, effect.effect)?;
        let frame = EffectFrame {
            camera: &camera,
            ground: &CAPTURE_GROUND,
            detail: EffectDetail::Full,
        };
        let target = tick_at(row.t)?;
        for _ in tick..target {
            runtime.update_effects(
                1.0 / TICKS_PER_SECOND as f32,
                frame,
                &EmptyWorld,
                motion,
                projectile,
                |_| {},
            );
        }
        tick = target;
        let request = EffectRequest {
            effect_id: row.effect_row,
            source: None,
            destination: Destination::Point(position),
            motion: Motion::Fixed,
            tag: None,
        };
        let started = runtime.start_effect(&mut library, request, &EmptyWorld, &camera, motion)?;
        audio.advance_to((row.t * f64::from(SAMPLE_RATE)).round() as u64);
        if let Some(sound) = started.sound {
            cs_audio::game::world::effect(
                &mut audio.playback(),
                sound.sound_id,
                sound.position.to_array(),
                camera.eye.to_array(),
            )?;
        }
        let sound = audio.probe.drain().next().map(LoggedSound::from);
        let sound_file = sound
            .as_ref()
            .and_then(|sound| audio.files.get(&sound.sound_id))
            .cloned();
        let t = sound.as_ref().map_or(row.t, |sound| sound.t);
        let error = (t - row.t).abs();
        max_time_error = max_time_error.max(error);
        let silent = row.sound_id == 0 || row.sound_file.is_empty() || audio.sounds.is_silent(row.sound_id);
        let matches = if silent {
            sound.is_none()
        } else {
            sound.as_ref().is_some_and(|sound| sound.sound_id == row.sound_id)
                && sound_file
                    .as_deref()
                    .is_some_and(|file| same_sound_file(&row.sound_file, file))
                && error <= timing.tolerance + time_rounding(t, row.t)
        };
        if !matches && reason.is_none() {
            let wanted = if silent {
                "silence".to_owned()
            } else {
                format!("sound {} ({})", row.sound_id, row.sound_file)
            };
            reason = Some(format!(
                "effect row {} at {:.6}s expected {wanted}, observed {:?} ({sound_file:?}) at {t:.6}s",
                row.effect_row,
                row.t,
                sound.as_ref().map(|sound| sound.sound_id)
            ));
        }
        observed.push(EffectEvent {
            t,
            effect_capture: row.effect_capture.clone(),
            effect_row: row.effect_row,
            sound_file,
            sound,
        });
    }
    Ok(Comparison {
        expected_markers: expected.len(),
        actual_markers: observed.len(),
        max_time_error,
        tolerance: timing.tolerance,
        reason,
        rows: Rows::Effect { expected, observed },
    })
}

fn trigger_placement(
    capture: &Capture,
    references: &References<'_>,
    row: &EffectRow,
    bundle: Option<&str>,
) -> Result<(Vec3, EffectCamera)> {
    let find_objects = |capture: &Capture| -> Result<Option<[f32; 3]>> {
        let mut objects = capture
            .scene
            .objects
            .iter()
            .filter(|object| object.trigger.is_some() && bundle == Some(object.asset.as_str()));
        let Some(first) = objects.next() else {
            return Ok(None);
        };
        let Some(second) = objects.next() else {
            return Ok(Some(first.position));
        };
        let mut at_time = [first, second].into_iter().chain(objects).filter(|object| {
            object
                .trigger
                .is_some_and(|time| (time - row.t).abs() <= time_rounding(time, row.t))
        });
        match (at_time.next(), at_time.next()) {
            (Some(object), None) => Ok(Some(object.position)),
            _ => Err(format!("effect row {} has ambiguous scene placement", row.effect_row).into()),
        }
    };
    if let Some(position) = find_objects(capture)? {
        return Ok((position.into(), trigger_camera(capture.camera.as_ref())?));
    }
    if !row.effect_capture.is_empty() {
        let reference = references.get(&row.effect_capture)?;
        let position = match bundle {
            Some(bundle) => find_objects(&reference)?
                .ok_or_else(|| format!("capture {:?} has no trigger for {bundle}", row.effect_capture))?,
            None => reference
                .scene
                .objects
                .iter()
                .find(|object| object.trigger.is_some())
                .map_or([0.0; 3], |object| object.position),
        };
        return Ok((
            position.into(),
            trigger_camera(capture.camera.as_ref().or(reference.camera.as_ref()))?,
        ));
    }
    Ok((Vec3::ZERO, trigger_camera(capture.camera.as_ref())?))
}

fn trigger_camera(input: Option<&cs_engine::capture::model::Camera>) -> Result<EffectCamera> {
    if let Some(input) = input {
        let render = Camera::perspective(
            input.position.into(),
            input.look_at.into(),
            input.up.into(),
            input.vertical_fov_deg.to_radians(),
            1.0,
            input.near,
            input.far,
        )?;
        Ok(camera(input, render))
    } else {
        Ok(EffectCamera {
            eye: Vec3::ZERO,
            look_at: -Vec3::Z,
            direction: -Vec3::Z,
            rotation: Mat3::IDENTITY,
            near: 0.1,
            vertical_fov: std::f32::consts::FRAC_PI_3,
            far: f32::INFINITY,
            aspect: None,
        })
    }
}

fn same_sound_file(expected: &str, asset: &str) -> bool {
    let expected = expected.replace('\\', "/").to_ascii_lowercase();
    let actual = if expected.contains('/') {
        asset
    } else {
        asset.rsplit('/').next().unwrap_or(asset)
    };
    if expected == actual {
        return true;
    }
    matches!((expected.rsplit_once('.'), actual.rsplit_once('.')),
        (Some((a, "wav" | "mp3" | "ogg")), Some((b, "opus" | "flac"))) if a == b)
}
