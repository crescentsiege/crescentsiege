//! Sound playback for the world frame.
//!
//! Every world sound plays on one mixer (AUD-001). A host with an output device (the client) calls
//! [`WorldAudio::host`] and passes its output mixer to each update. A host without one (the
//! viewer's sound log, statistics and captures) keeps the private mixer, drained into a null
//! output at the frame rate.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
    time::Duration,
};

use cs_audio::{
    SoundLog,
    game::{
        areas::SoundAreas,
        characters::{CharacterSound, CharacterSounds, SlotRanges, SoundAction, SoundSlots, Strike},
        events::{DecodedAssets, SoundAssets, SoundPlayback, SoundTable},
        log::SoundProbe,
        music::{MusicRequest, ZoneAudio, ZoneMusicConfig, ZoneMusicInput, ZonePlayback, ZoneTracks},
        world::{self, BirdSounds, WeatherKind, WeatherSounds},
    },
    listener::{Attenuation, Listener},
    mixer::{Config, Group, Mixer, Play, SAMPLE_RATE, Settings, VoiceId, VoiceTarget},
    output::NullOutput,
};
use cs_formats::{
    table::{NoResolver, Nullable, Str, TableBuilder},
    zone::Zone,
};
use cs_pack_core::AssetKind;
use cs_profile::{Profile, ProfileValue, engine::audio};
use cs_world::{
    effects::{random::Pcg32, request::EffectSound},
    entities::{
        EntityStore,
        sound::{Action, Actor, Event, StrikeReaction},
    },
    environment::{ParticleKind, WeatherSound},
    zone::ZoneRow,
};

use crate::{
    assets::{Assets, ReleaseProfile, Result, audio_config, manager::AssetManager, read_kind},
    scene::draw::{Object, Preview},
    sounds::{PooledSounds, ReadSound},
    tasks::TaskSender,
};

const BIRD_STREAM: u64 = cs_world::effects::random::streams::BIRDS;
const NANOS_PER_SECOND: u128 = 1_000_000_000;
/// The upper 16 bits of the world's stream slots. On the client's one mixer, the front-end music
/// uses a top slot, so the world's music, areas and weather stay clear of it. Story scene and arena
/// lobby tracks play on the world's music player (AUD-053, WKC-075).
const WORLD_STREAMS: u16 = 1;
/// The rain and snow loops, inside the world's namespace and clear of its music and area slots.
const WEATHER_STREAMS: [u64; 2] = {
    let base = ((WORLD_STREAMS as u64) << 48) | (1 << 40);
    [base, base + 1]
};
const WEATHER_FADE: Duration = Duration::from_secs(5);

/// A provider that reads and decodes on the caller's thread, for a world on its private mixer.
fn decoded(read: &ReadSound) -> Box<dyn SoundAssets + Send> {
    let read = Arc::clone(read);
    Box::new(DecodedAssets::new(move |asset: &str| read(asset)))
}

/// The profile values world audio reads once, when it loads.
#[derive(Debug, Clone)]
struct AudioProfile {
    mixer: Config,
    settings: Settings,
    music: ZoneMusicConfig,
    blow_offset: f32,
    slot_ranges: SlotRanges,
    rain_sound: u32,
    wind_sound: u32,
    bird_sound: u32,
    weather_at_origin: bool,
}

impl AudioProfile {
    fn read(profile: &Profile) -> Result<Self> {
        let number = |key, fallback| profile.float(key).map_or(fallback, |value| value as f32);
        let sound = |key| {
            profile
                .int(key)
                .and_then(|id| u32::try_from(id).ok())
                .unwrap_or_default()
        };
        let music_defaults = ZoneMusicConfig::default();
        Ok(Self {
            mixer: audio_config(profile),
            settings: mixer_settings(profile),
            music: ZoneMusicConfig {
                first_use_full_volume: profile
                    .bool(audio::MUSIC_FIRST_USE_FULL_VOLUME)
                    .unwrap_or_default(),
                town_volume: number(audio::TOWN_VOLUME, music_defaults.town_volume),
                battle_volume: number(audio::BATTLE_VOLUME, music_defaults.battle_volume),
                battle_radius: number(audio::BATTLE_RADIUS, music_defaults.battle_radius),
                town_suppressors: audio::town_suppressors(profile)?,
                story_tracks: profile
                    .list(audio::STORY_TRACKS)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|value| match value {
                        ProfileValue::Int(id) => u32::try_from(*id).ok(),
                        _ => None,
                    })
                    .collect(),
            },
            blow_offset: number(audio::BLOW_OFFSET, 6.0),
            slot_ranges: SlotRanges {
                fill: number(audio::SLOT_FILL_RANGE, 16.0),
                empty: number(audio::SLOT_EMPTY_RANGE, 32.0),
            },
            rain_sound: sound(audio::RAIN_SOUND),
            wind_sound: sound(audio::WIND_SOUND),
            bird_sound: sound(audio::BIRD_SOUND),
            weather_at_origin: profile.bool(audio::WEATHER_AT_ORIGIN).unwrap_or_default(),
        })
    }
}

/// The private mixer of a host without an output device.
#[derive(Debug)]
struct OwnMixer {
    mixer: Mixer,
    fractional_frames: u128,
}

/// The entered zone's music columns. The tracks are resolved for the player's nation (AUD-052).
#[derive(Debug, Clone, Default)]
struct ZoneMusic {
    town: Option<u32>,
    battle: Vec<u32>,
}

/// The inputs of one world audio update.
#[derive(Clone, Copy)]
pub(super) struct AudioFrame<'a> {
    /// Time since the previous update, for bird timers and the private mixer's clock.
    pub dt: Duration,
    /// The player character's feet and heading (AUD-020).
    pub listener: Listener,
    pub music: ZoneMusicInput,
    /// The camera position for the effect-sound start test (AUD-040).
    pub camera_eye: [f32; 3],
    pub effects: &'a [EffectSound],
}

pub(super) struct WorldAudio {
    /// `None` once [`Self::host`] hands every sound to the host's output mixer.
    own: Option<OwnMixer>,
    characters: CharacterSounds,
    character_ids: BTreeSet<u32>,
    sounds: SoundTable,
    /// Reads and decodes on the frame thread until [`Self::host`] moves short sounds to the host's pool
    /// (ENG-068).
    assets: Box<dyn SoundAssets + Send>,
    read: ReadSound,
    /// The host's worker pool, which a hosted world's short sounds load on (ENG-042, ENG-068).
    tasks: Option<TaskSender>,
    /// The host's asset manager, which a hosted world's short sounds load through (ENG-050).
    manager: Option<AssetManager>,
    sound_ids: BTreeMap<String, u32>,
    zone: ZoneAudio,
    /// `None` where the zone plays no music: the character-selection scene.
    zone_music: Option<ZoneMusic>,
    /// The player's nation, which picks the battle track and the town suppressors (AUD-052).
    nation: u8,
    /// The sound areas of a zone entered since the last update. The update installs them on the
    /// mixer that plays them, stopping the outgoing zone's music and sounds at once.
    entering: Option<SoundAreas>,
    /// A zone was entered since the last update. Its first update starts the bird timers rather
    /// than advancing them by the time spent loading (AUD-042).
    fresh_zone: bool,
    weather: WeatherSounds,
    origin_weather: Option<OriginWeather>,
    weather_events: Vec<WeatherSound>,
    birds: BirdSounds,
    bird_sound: u32,
    random: Pcg32,
    bird_positions: Vec<[f32; 3]>,
    curve: Attenuation,
    probe: Option<SoundProbe>,
}

impl std::fmt::Debug for WorldAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldAudio")
            .field("hosted", &self.own.is_none())
            .field("frame", &self.own.as_ref().map(|own| own.mixer.frame()))
            .field("nation", &self.nation)
            .finish_non_exhaustive()
    }
}

impl WorldAudio {
    /// Switches effects on the private mixer. A host's mixer follows the player's settings.
    pub(super) fn set_effects_enabled(&mut self, effects: bool) {
        if let Some(own) = &mut self.own {
            own.mixer.set_settings(Settings {
                effects,
                ..own.mixer.settings()
            });
        }
    }

    /// The private mixer's voice counts, or `None` once the host's mixer plays the world.
    pub(super) fn voice_counts(&self) -> Option<(usize, u64)> {
        self.own.as_ref().map(|own| own.mixer.voice_counts())
    }

    pub fn load(assets: &Assets, seed: u64) -> Result<Self> {
        let profile = &assets.profile.profile;
        let tables = profile.tables();
        let table = if assets
            .resolver
            .get(&cs_profile::compiled_table_id("sound").parse()?)
            .is_some()
        {
            tables.open_from(&ReleaseProfile(&assets.resolver), "sound")?
        } else {
            // Sound areas can name audio assets directly, without any sound rows.
            let schema = tables.schema("sound").ok_or("missing engine sound schema")?;
            let empty = TableBuilder::<()>::new(schema).finish(&NoResolver)?;
            tables.open("sound", empty.bytes())?
        };
        let mut sound_ids = BTreeMap::new();
        for (asset, id) in table
            .column::<Nullable<Str>>("asset")?
            .iter()
            .zip(table.column::<u32>("id")?.iter())
        {
            if let Some(asset) = asset.filter(|_| id != 0) {
                sound_ids.entry(asset.to_owned()).or_insert(id);
            }
        }
        let sounds = SoundTable::bind(table)?;
        let resolver = Arc::clone(&assets.resolver);
        let read: ReadSound = Arc::new(move |asset| {
            let bytes = (|| -> Result<_> {
                let id = asset.parse()?;
                let kind = resolver.get(&id).ok_or("missing sound asset")?.entry().kind;
                if !matches!(kind, AssetKind::Sound | AssetKind::Music) {
                    return Err(format!("{id} is {kind}, expected sound or music").into());
                }
                read_kind(&resolver, &id, kind)
            })();
            bytes.map(Arc::from).map_err(io::Error::other)
        });
        let mut audio = Self::new(&AudioProfile::read(profile)?, sounds, sound_ids, read, seed)?;
        audio.tasks.clone_from(&assets.tasks);
        audio.manager.clone_from(&assets.manager);
        Ok(audio)
    }

    fn new(
        profile: &AudioProfile,
        sounds: SoundTable,
        sound_ids: BTreeMap<String, u32>,
        read: ReadSound,
        seed: u64,
    ) -> Result<Self> {
        Ok(Self {
            own: Some(OwnMixer {
                mixer: Mixer::new(profile.mixer, profile.settings)?,
                fractional_frames: 0,
            }),
            characters: CharacterSounds::new(seed, profile.blow_offset, profile.slot_ranges)?,
            character_ids: BTreeSet::new(),
            sounds,
            assets: decoded(&read),
            read,
            tasks: None,
            manager: None,
            sound_ids,
            zone: ZoneAudio::new(profile.music.clone(), WORLD_STREAMS),
            zone_music: None,
            nation: 0,
            entering: None,
            fresh_zone: false,
            weather: WeatherSounds::new(profile.rain_sound, profile.wind_sound, WEATHER_STREAMS),
            origin_weather: profile.weather_at_origin.then_some(OriginWeather {
                sounds: [profile.rain_sound, profile.wind_sound],
                voices: [None; 2],
            }),
            weather_events: Vec::new(),
            birds: BirdSounds::new(profile.bird_sound, 0),
            bird_sound: profile.bird_sound,
            random: Pcg32::new(seed, BIRD_STREAM),
            bird_positions: Vec::new(),
            curve: profile.mixer.attenuation,
            probe: None,
        })
    }

    /// Plays every world sound on the mixer the host passes to each update from now on, and drops
    /// the private mixer and its null output (AUD-001). Call it before the first update.
    ///
    /// With the host's worker pool, short sounds then load as its tasks and play late or are dropped by the host
    /// mixer's `engine.sound_late_max` (ENG-068); with the host's asset manager too, they load through it as `high`
    /// entries of kind `sound`, charged to the `sound` budget and held by the voices that play them (ENG-050,
    /// ENG-060, ENG-067), so that a finished sound's entry keeps for its keep time and can be evicted (ENG-062,
    /// ENG-064); its streams (music, ambience and weather loops) load through it as `high` streamed entries, charged
    /// to the `stream` budget and held by their voices until they end or their fade-outs do, and open and refill on
    /// the pool. A world on its private mixer (the viewer, sound logs and captures) keeps decoding when asked, so its
    /// sound starts never depend on load times.
    pub(super) fn host(&mut self) {
        self.own = None;
        if let Some(tasks) = self.tasks.take() {
            let sounds = PooledSounds::new(tasks, Arc::clone(&self.read));
            self.assets = Box::new(match self.manager.take() {
                Some(manager) => sounds.managed(manager),
                None => sounds,
            });
        }
    }

    pub(super) fn is_hosted(&self) -> bool {
        self.own.is_none()
    }

    /// Resolves the zone's tracks for the player's nation (AUD-052). A change applies from the
    /// next update, which fades to the nation's tracks as their rules say.
    pub(super) fn set_nation(&mut self, nation: u8) {
        if self.nation != nation {
            self.nation = nation;
            self.zone.set_tracks(self.tracks());
        }
    }

    fn tracks(&self) -> ZoneTracks {
        self.zone_music
            .as_ref()
            .map_or_else(ZoneTracks::default, |music| {
                ZoneTracks::new(self.nation, music.town, music.battle.iter().copied())
            })
    }

    pub fn enter_zone(&mut self, row: &ZoneRow<'_>, zone: &Zone, reset_birds: bool) {
        self.enter_zone_with_tracks(row, zone, reset_birds, true);
    }

    pub fn enter_zone_with_tracks(
        &mut self,
        row: &ZoneRow<'_>,
        zone: &Zone,
        reset_birds: bool,
        world_music: bool,
    ) {
        let music = world_music.then(|| ZoneMusic {
            town: row.music_town,
            battle: row.music_battle.iter().collect(),
        });
        let areas = SoundAreas::from_zone(zone, |asset| self.sound_ids.get(asset).copied());
        self.enter(music, areas, reset_birds.then_some(zone.birds.len()));
    }

    /// Installs a zone's tracks and sound areas at the next update, on the mixer that plays them.
    fn enter(&mut self, music: Option<ZoneMusic>, areas: SoundAreas, birds: Option<usize>) {
        self.zone_music = music;
        self.entering = Some(areas);
        self.fresh_zone = true;
        if let Some(count) = birds {
            self.birds = BirdSounds::new(self.bird_sound, count);
        }
    }

    /// Stops the outgoing environment's weather loops. The bird stream carries on: ENG-100 seeds only the stars
    /// again at an environment load.
    pub fn change_environment(&mut self) {
        self.weather_events.clear();
        // The next update stops the outgoing weather loops before any new environment's start.
        self.weather_events.extend(
            [ParticleKind::Rain, ParticleKind::Snow].map(|kind| WeatherSound::Stop {
                kind,
                fade_seconds: WEATHER_FADE.as_secs_f32(),
            }),
        );
    }

    /// Releases the world's voices from `mixer` when its host leaves the scene: the entity sound
    /// slots, the zone's music and sound areas and the weather loops, all at once. A later update
    /// enters the zone's sound areas again.
    pub(super) fn release(&mut self, mixer: &mut Mixer, zone: &Zone) {
        let areas = SoundAreas::from_zone(zone, |asset| self.sound_ids.get(asset).copied());
        self.release_with(mixer, areas);
    }

    fn release_with(&mut self, mixer: &mut Mixer, areas: SoundAreas) {
        for id in std::mem::take(&mut self.character_ids) {
            self.characters.remove_character(mixer, u64::from(id));
        }
        self.zone.enter_zone(mixer, self.tracks(), SoundAreas::default());
        self.entering = Some(areas);
        self.fresh_zone = true;
        self.weather.stop_all(mixer);
        if let Some(origin) = &mut self.origin_weather {
            for voice in origin.voices.iter_mut().filter_map(Option::take) {
                mixer.stop(voice, Duration::ZERO);
            }
        }
    }

    pub fn queue_weather(&mut self, event: WeatherSound) {
        self.weather_events.push(event);
    }

    fn stop_weather(&mut self, mixer: &mut Mixer, kind: WeatherKind) {
        if let Some(origin) = &mut self.origin_weather {
            if let Some(voice) = origin.slot(kind).1.take() {
                mixer.stop(voice, WEATHER_FADE);
            }
        } else {
            let mut playback = SoundPlayback::new(mixer, &self.sounds, self.assets.as_mut());
            self.weather.stop(&mut playback, kind);
        }
    }

    fn start_weather(
        &mut self,
        mixer: &mut Mixer,
        listener: Listener,
        kind: WeatherKind,
        volume: f64,
    ) -> io::Result<()> {
        let playback = SoundPlayback::new(mixer, &self.sounds, self.assets.as_mut());
        let mut playback = match &mut self.probe {
            Some(probe) => playback.with_probe(probe, listener, self.curve),
            None => playback,
        };
        if let Some(origin) = &mut self.origin_weather {
            let (sound, voice) = origin.slot(kind);
            *voice = playback.clip(origin_weather_play(sound, volume))?;
        } else {
            self.weather.start(&mut playback, kind, volume)?;
        }
        Ok(())
    }

    pub fn start_probe(&mut self) {
        self.probe = Some(SoundProbe::new(
            self.own.as_ref().map_or(0, |own| own.mixer.frame()),
        ));
    }

    pub fn records(&self) -> &[SoundLog] {
        self.probe.as_ref().map_or(&[], SoundProbe::records)
    }

    pub fn is_probing(&self) -> bool {
        self.probe.is_some()
    }

    /// Runs `f` on the host's mixer, or on the private one when the host passes none. `None` when
    /// a hosted world gets no mixer.
    fn with_output<R>(
        &mut self,
        host: Option<&mut Mixer>,
        f: impl FnOnce(&mut Self, &mut Mixer) -> R,
    ) -> Option<R> {
        let mut own = self.own.take();
        let result = host
            .or(own.as_mut().map(|own| &mut own.mixer))
            .map(|mixer| f(self, mixer));
        self.own = own;
        result
    }

    pub fn update_entities(&mut self, store: &mut EntityStore, host: Option<&mut Mixer>) {
        if self
            .with_output(host, |audio, mixer| audio.play_entities(store, mixer))
            .is_none()
        {
            store.drain_sounds().for_each(drop);
        }
    }

    fn play_entities(&mut self, store: &mut EntityStore, mixer: &mut Mixer) {
        let listener = store.own_entity().map_or_else(Listener::default, |own| {
            let pose = own.motion.displayed;
            Listener {
                feet: pose.position.to_array(),
                heading: pose.heading,
            }
        });
        mixer.set_listener(listener);
        self.character_ids.retain(|id| {
            if store.get(*id).is_none() {
                self.characters.remove_character(mixer, u64::from(*id));
                false
            } else {
                true
            }
        });
        let own = store.own();
        for entity in store.entities().filter(|entity| entity.kind.is_character()) {
            let actor = entity.sound_actor();
            self.character_ids.insert(actor.id);
            self.characters.update_slots(
                mixer,
                character(&actor, &slots(actor)),
                Some(actor.id) == own,
                entity.can_sound(),
            );
        }
        let playback = SoundPlayback::new(mixer, &self.sounds, self.assets.as_mut());
        let mut playback = match &mut self.probe {
            Some(probe) => playback.with_probe(probe, listener, self.curve),
            None => playback,
        };
        for event in store.drain_sounds() {
            let result = match event {
                Event::Clip { actor, action, event } => self
                    .characters
                    .animation_event(
                        &mut playback,
                        character(&actor, &slots(actor)),
                        match action {
                            Action::Idle => SoundAction::Idle,
                            Action::Moving => SoundAction::Moving,
                            Action::Attack => SoundAction::Attack,
                            Action::Dying => SoundAction::Dying,
                            Action::Other => SoundAction::Other,
                        },
                        event,
                    )
                    .map(|_| ()),
                Event::Strike {
                    attacker,
                    target,
                    player,
                    reaction,
                } => {
                    let attacker = attacker.unwrap_or(target);
                    let attacker_slots = slots(attacker);
                    let target_slots = slots(target);
                    let attacker = character(&attacker, &attacker_slots);
                    let target = character(&target, &target_slots);
                    if let Some(reaction) = reaction {
                        self.characters.strike(
                            &mut playback,
                            attacker,
                            target,
                            Strike {
                                attacker_is_player: player,
                                target_alive: true,
                                guarded: reaction == StrikeReaction::Armour,
                            },
                        )
                    } else {
                        self.characters
                            .strike_blow(&mut playback, attacker, target, player)
                    }
                }
            };
            if let Err(error) = result {
                tracing::warn!(%error, "character sound could not play");
            }
        }
    }

    /// Starts or stops a story scene's or the arena lobby's track on the zone's music player
    /// (AUD-053, WKC-075), on the host's mixer or the private one.
    pub fn request_music(&mut self, host: Option<&mut Mixer>, request: MusicRequest) -> io::Result<()> {
        self.with_output(host, |audio, mixer| {
            // A zone entered since the last update stops its music first, so install it now.
            if let Some(areas) = audio.entering.take() {
                audio.zone.enter_zone(mixer, audio.tracks(), areas);
            }
            let playback = ZonePlayback::new(mixer, &audio.sounds, audio.assets.as_mut());
            let mut playback = match &mut audio.probe {
                Some(probe) => playback.with_probe(probe),
                None => playback,
            };
            audio.zone.request(&mut playback, request)
        })
        .unwrap_or(Ok(()))
    }

    /// Updates zone music, sound areas, weather, birds and effect sounds on the host's mixer, or
    /// on the private mixer, which then advances by `frame.dt` into the null output.
    pub fn advance(
        &mut self,
        host: Option<&mut Mixer>,
        frame: AudioFrame<'_>,
        birds: impl Iterator<Item = [f32; 3]>,
    ) -> io::Result<()> {
        let result = self
            .with_output(host, |audio, mixer| audio.update(mixer, frame, birds))
            .unwrap_or(Ok(()));
        let Some(own) = &mut self.own else {
            // The host drains its mixer and reports its stream errors.
            return result;
        };
        let units = frame.dt.as_nanos() * u128::from(SAMPLE_RATE) + own.fractional_frames;
        own.fractional_frames = units % NANOS_PER_SECOND;
        NullOutput.advance(&mut own.mixer, (units / NANOS_PER_SECOND) as u64);
        if let Some((id, error)) = own.mixer.take_stream_error() {
            return result.and(Err(io::Error::other(format!("sound {id}: {error}"))));
        }
        result
    }

    fn update(
        &mut self,
        mixer: &mut Mixer,
        frame: AudioFrame<'_>,
        birds: impl Iterator<Item = [f32; 3]>,
    ) -> io::Result<()> {
        let AudioFrame {
            dt,
            listener,
            music,
            camera_eye,
            effects,
        } = frame;
        mixer.set_listener(listener);
        if let Some(areas) = self.entering.take() {
            self.zone.enter_zone(mixer, self.tracks(), areas);
        }
        // The time before a zone's first update is the loading screen's, not the world's: a long
        // load would otherwise make every bird call at once on arrival (AUD-042).
        let bird_time = if std::mem::take(&mut self.fresh_zone) {
            0.0
        } else {
            dt.as_secs_f64()
        };
        let mut result = Ok(());
        let mut weather_events = std::mem::take(&mut self.weather_events);
        for event in weather_events.drain(..) {
            match event {
                WeatherSound::Start { kind, volume, .. } => {
                    if let Some(kind) = weather_kind(kind) {
                        result = result.and(self.start_weather(mixer, listener, kind, volume));
                    }
                }
                WeatherSound::Stop { kind, .. } => {
                    if let Some(kind) = weather_kind(kind) {
                        self.stop_weather(mixer, kind);
                    }
                }
            }
        }
        self.weather_events = weather_events;
        let playback = SoundPlayback::new(mixer, &self.sounds, self.assets.as_mut());
        let mut playback = match &mut self.probe {
            Some(probe) => playback.with_probe(probe, listener, self.curve),
            None => playback,
        };
        if self.bird_sound != 0 {
            self.bird_positions.clear();
            self.bird_positions.extend(birds);
            result = result.and(self.birds.advance(
                &mut playback,
                bird_time,
                &self.bird_positions,
                &mut || self.random.next(),
            ));
        }
        for effect in effects {
            result = result.and(
                world::effect(
                    &mut playback,
                    effect.sound_id,
                    effect.position.to_array(),
                    camera_eye,
                )
                .map(|_| ()),
            );
        }
        let playback = ZonePlayback::new(mixer, &self.sounds, self.assets.as_mut());
        let mut playback = match &mut self.probe {
            Some(probe) => playback.with_probe(probe),
            None => playback,
        };
        result.and(self.zone.update(&mut playback, listener.feet, music))
    }
}

fn slots(actor: Actor) -> SoundSlots {
    let sounds = actor.slots;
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
}

fn character<'a>(actor: &Actor, slots: &'a SoundSlots) -> CharacterSound<'a> {
    CharacterSound {
        id: u64::from(actor.id),
        position: actor.position,
        slots,
    }
}

fn mixer_settings(profile: &Profile) -> Settings {
    let defaults = Settings::default();
    let number = |key, fallback| profile.float(key).map_or(fallback, |value| value as f32);
    Settings {
        master_volume: number(audio::MASTER_VOLUME, defaults.master_volume),
        music: profile.bool(audio::MUSIC).unwrap_or(defaults.music),
        music_volume: number(audio::MUSIC_VOLUME, defaults.music_volume),
        effects: profile.bool(audio::EFFECTS).unwrap_or(defaults.effects),
        effects_volume: number(audio::EFFECTS_VOLUME, defaults.effects_volume),
        ambience_volume: number(audio::AMBIENCE_VOLUME, defaults.ambience_volume),
        effect_distance: profile
            .int(audio::EFFECT_DISTANCE)
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(defaults.effect_distance),
        mute_in_background: profile
            .bool(audio::MUTE_IN_BACKGROUND)
            .unwrap_or(defaults.mute_in_background),
        ..defaults
    }
}

fn weather_kind(kind: ParticleKind) -> Option<WeatherKind> {
    match kind {
        ParticleKind::Rain => Some(WeatherKind::Rain),
        ParticleKind::Snow => Some(WeatherKind::Snow),
        ParticleKind::Petals => None,
    }
}

struct OriginWeather {
    sounds: [u32; 2],
    voices: [Option<VoiceId>; 2],
}

impl OriginWeather {
    fn slot(&mut self, kind: WeatherKind) -> (u32, &mut Option<VoiceId>) {
        match kind {
            WeatherKind::Rain => (self.sounds[0], &mut self.voices[0]),
            WeatherKind::Snow => (self.sounds[1], &mut self.voices[1]),
        }
    }
}

fn origin_weather_play(sound: u32, volume: f64) -> Play {
    let mut play = Play::new(sound, VoiceTarget::OneShot, Group::Ambience);
    play.position = Some([0.0; 3]);
    play.looping = Some(true);
    play.gain = volume as f32;
    play.fade_in = Duration::from_secs(2);
    play
}

pub(super) fn player_listener(objects: &[Object]) -> Option<Listener> {
    objects.iter().find_map(|object| {
        matches!(&object.preview, Preview::Character(_)).then_some(Listener {
            feet: object.placement.position.to_array(),
            heading: object.placement.heading,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_audio::{
        game::{events::EventVoice, log::VoiceKind},
        mixer::Config,
    };
    use cs_formats::{
        character::clips::EventKind,
        table::{RowInput, Table},
    };

    fn fixture() -> (SoundTable, impl FnMut(&str) -> io::Result<Arc<[u8]>>) {
        let tables = cs_profile::engine::engine_tables().unwrap();
        let mut table = TableBuilder::new(tables.get("sound").unwrap());
        assert!(
            table.push_row(
                RowInput::new(())
                    .with("id", 7u32)
                    .with("asset", "sound/tone.flac")
                    .with("kind", "music")
                    .with("max_instances", 0u8)
            )
        );
        let table = table.finish(&NoResolver).unwrap();
        let sounds = SoundTable::bind(Table::from_bytes(table.bytes()).unwrap()).unwrap();
        let read = |asset: &str| {
            assert_eq!(asset, "sound/tone.flac");
            Ok(Arc::from(
                &include_bytes!("../../../../cs-audio/fuzz/corpus/decode/sine.flac")[..],
            ))
        };
        (sounds, read)
    }

    #[test]
    fn t_aud_031_death_slots_have_equal_odds_and_never_fall_back() {
        let (sounds, read) = fixture();
        let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
        let mut assets = DecodedAssets::new(read);
        let actor = |death| Actor {
            id: 1,
            position: [0.0, 0.0, 1.0],
            slots: cs_world::items::outfit::OutfitSounds {
                death,
                ..Default::default()
            },
        };
        let a = actor([7, 0]);
        let b = actor([0, 7]);
        let mut only_a = CharacterSounds::new(42, 6.0, SlotRanges::default()).unwrap();
        let mut only_b = CharacterSounds::new(42, 6.0, SlotRanges::default()).unwrap();
        let mut heard_a = 0;
        for _ in 0..512 {
            let mut playback = SoundPlayback::new(&mut mixer, &sounds, &mut assets);
            let a = only_a
                .animation_event(
                    &mut playback,
                    character(&a, &slots(a)),
                    SoundAction::Dying,
                    EventKind::Sound0,
                )
                .unwrap();
            let b = only_b
                .animation_event(
                    &mut playback,
                    character(&b, &slots(b)),
                    SoundAction::Dying,
                    EventKind::Sound0,
                )
                .unwrap();
            assert_ne!(a.is_some(), b.is_some());
            heard_a += usize::from(a.is_some());
            mixer.stop(a.or(b).unwrap(), Duration::ZERO);
        }
        assert!((220..292).contains(&heard_a), "slot A played {heard_a} times");
    }

    #[test]
    fn t_auf_010_sound_kind_does_not_override_the_call_site() {
        let (sounds, read) = fixture();
        let mut mixer = Mixer::new(
            Config::default(),
            Settings {
                music: false,
                ..Settings::default()
            },
        )
        .unwrap();
        let mut assets = DecodedAssets::new(read);
        let mut probe = SoundProbe::new(0);
        let mut playback = SoundPlayback::new(&mut mixer, &sounds, &mut assets).with_probe(
            &mut probe,
            Listener::default(),
            Attenuation::default(),
        );
        let events = BTreeMap::from([("confirm", 7)]);
        assert!(
            playback
                .event(&events, "confirm", EventVoice::Ui)
                .unwrap()
                .is_some()
        );
        assert_eq!(probe.records()[0].voice_kind, VoiceKind::Ui);
    }

    use cs_audio::listener::Pan;

    #[test]
    fn t_aud_03_listener_right_at_heading_zero() {
        let listener = Listener::default();
        let attenuation = Attenuation {
            pan: Pan::Linear,
            ..Attenuation::default()
        };
        assert_eq!(
            listener
                .spatial_gain([-5.0, 0.0, 0.0], attenuation)
                .stereo(attenuation.pan),
            [0.0, 0.2]
        );
        assert_eq!(
            listener
                .spatial_gain([5.0, 0.0, 0.0], attenuation)
                .stereo(attenuation.pan),
            [0.2, 0.0]
        );
    }

    #[test]
    fn aud_041_origin_weather_uses_a_looping_positional_ambience_voice() {
        let play = origin_weather_play(5, 0.35);
        assert_eq!(play.target.kind(), cs_audio::VoiceKind::Positional);
        assert_eq!(play.group, Group::Ambience);
        assert_eq!(play.position, Some([0.0; 3]));
        assert_eq!(play.looping, Some(true));
        assert_eq!(play.gain, 0.35);
        assert_eq!(play.fade_in, Duration::from_secs(2));
        let far = Listener {
            feet: [65.0, 0.0, 0.0],
            heading: 0.0,
        };
        assert_eq!(
            far.spatial_gain(play.position.unwrap(), Attenuation::default())
                .distance,
            0.0
        );
    }

    // Host-mixer fixture: 5 rain, 7 town, 10 the fallback battle track and 8 and 9 the battle
    // tracks of nations 1 and 2 (entry n of `music_battle`, specs/17), 12 a seasonal track, 13 a
    // story track, 14 the arena lobby's track, 20 an effect sound and 21 the bird call, all one
    // synthetic tone.
    const TOWN: u32 = 7;
    const BATTLE: [u32; 2] = [8, 9];
    const FALLBACK_BATTLE: u32 = 10;
    const SEASONAL: u32 = 12;
    const STORY: u32 = 13;
    const LOBBY: u32 = 14;
    const BIRD: u32 = 21;

    fn hosted_world(town_suppressors: BTreeMap<u8, Vec<u32>>) -> WorldAudio {
        world_with(
            ZoneMusicConfig {
                town_suppressors,
                ..ZoneMusicConfig::default()
            },
            0,
        )
    }

    /// A hosted world with `birds` birds that call with sound 21.
    fn world_with(music: ZoneMusicConfig, birds: usize) -> WorldAudio {
        let tables = cs_profile::engine::engine_tables().unwrap();
        let mut table = TableBuilder::new(tables.get("sound").unwrap());
        for (id, kind) in [
            (5_u32, "music"),
            (TOWN, "music"),
            (BATTLE[0], "music"),
            (BATTLE[1], "music"),
            (FALLBACK_BATTLE, "music"),
            (SEASONAL, "music"),
            (STORY, "music"),
            (LOBBY, "music"),
            (20, "positional"),
            (BIRD, "positional"),
        ] {
            assert!(
                table.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("asset", "sound/tone.flac")
                        .with("kind", kind)
                        .with("max_instances", 0u8)
                )
            );
        }
        let table = table.finish(&NoResolver).unwrap();
        let sounds = SoundTable::bind(Table::from_bytes(table.bytes()).unwrap()).unwrap();
        let read: ReadSound = Arc::new(|asset: &str| {
            assert_eq!(asset, "sound/tone.flac");
            Ok(Arc::from(
                &include_bytes!("../../../../cs-audio/fuzz/corpus/decode/sine.flac")[..],
            ))
        });
        let profile = AudioProfile {
            mixer: Config::default(),
            settings: Settings::default(),
            music,
            blow_offset: 6.0,
            slot_ranges: SlotRanges::default(),
            rain_sound: 5,
            wind_sound: 0,
            bird_sound: if birds > 0 { BIRD } else { 0 },
            weather_at_origin: false,
        };
        let mut audio = WorldAudio::new(&profile, sounds, BTreeMap::new(), read, 42).unwrap();
        audio.host();
        audio.enter(
            Some(ZoneMusic {
                town: Some(TOWN),
                battle: vec![FALLBACK_BATTLE, BATTLE[0], BATTLE[1]],
            }),
            SoundAreas::default(),
            Some(birds),
        );
        audio
    }

    /// Stands in for the client's output mixer, which the device drains.
    fn client_mixer() -> Mixer {
        Mixer::new(Config::default(), Settings::default()).unwrap()
    }

    fn update(audio: &mut WorldAudio, mixer: &mut Mixer, music: ZoneMusicInput, effects: &[EffectSound]) {
        let frame = AudioFrame {
            dt: Duration::from_millis(16),
            listener: Listener::default(),
            music,
            camera_eye: [0.0; 3],
            effects,
        };
        audio.advance(Some(mixer), frame, std::iter::empty()).unwrap();
    }

    fn battle() -> ZoneMusicInput {
        ZoneMusicInput {
            battle_trigger: Some(cs_audio::game::music::BattleTrigger::AutoAttackStarted),
            nearest_hostile: Some(1.0),
        }
    }

    #[test]
    fn t_aud_001_world_music_weather_and_effects_play_on_the_client_mixer() {
        let mut audio = hosted_world(BTreeMap::new());
        assert_eq!(audio.voice_counts(), None, "a hosted world has no private mixer");
        let mut mixer = client_mixer();
        audio.queue_weather(WeatherSound::Start {
            kind: ParticleKind::Rain,
            volume: 0.7,
            fade_seconds: 2.0,
        });
        let effects = [EffectSound {
            sound_id: 20,
            position: glam::Vec3::new(1.0, 0.0, 1.0),
        }];
        update(&mut audio, &mut mixer, ZoneMusicInput::default(), &effects);
        assert!(audio.zone.player().is_playing(&mixer, TOWN), "town music");
        assert_eq!(
            mixer.voice_counts().0,
            3,
            "town music, the rain loop and the effect sound"
        );
        let mut heard = vec![[0.0_f32; 2]; 480];
        mixer.render(&mut heard);
        assert!(
            heard.iter().flatten().any(|sample| sample.abs() > 1e-3),
            "the device hears the world"
        );
        assert_eq!(mixer.voice_counts().0, 3);

        // Leaving the world stops its music and weather on the client mixer at once.
        audio.release_with(&mut mixer, SoundAreas::default());
        assert!(!audio.zone.player().is_playing(&mixer, TOWN));
        assert_eq!(mixer.voice_counts().0, 1, "only the one-shot effect plays out");
    }

    /// ENG-041, ENG-042, ENG-068, AUD-003: a world hosted with the host's worker pool loads its short sounds and
    /// opens its streams there. The update that asks for an effect sound and town music returns with the sound
    /// waiting on the host's mixer and the music opening, while both reads wait on `cs-worker` threads; each starts
    /// once it is decoded.
    #[test]
    fn eng_068_a_hosted_world_loads_its_short_sounds_on_the_hosts_pool() {
        use crate::tasks::{CompletionSource, PoolConfig, TaskPool};
        use std::sync::{Mutex, mpsc};

        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let (seen, workers) = mpsc::channel();
        let seen = Mutex::new(seen);
        let mut audio = hosted_world(BTreeMap::new());
        // Reads on a worker each wait for a release; a read on the frame thread does not.
        audio.read = Arc::new(move |_: &str| {
            let thread = std::thread::current().name().unwrap_or_default().to_owned();
            if thread.starts_with("cs-worker-") {
                let _ = seen.lock().unwrap().send(thread);
                gate.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(io::Error::other)?;
            }
            Ok(Arc::from(
                &include_bytes!("../../../../cs-audio/fuzz/corpus/decode/sine.flac")[..],
            ))
        });
        audio.tasks = Some(pool.sender());
        audio.host();
        let mut mixer = client_mixer();
        let effects = [EffectSound {
            sound_id: 20,
            position: glam::Vec3::new(1.0, 0.0, 1.0),
        }];
        update(&mut audio, &mut mixer, ZoneMusicInput::default(), &effects);
        assert_eq!(mixer.waiting(), 1, "the effect sound waits for its load");
        assert_eq!(mixer.opening(), 1, "town music waits for its open");
        assert_eq!(mixer.voice_counts().0, 0);
        for _ in 0..2 {
            let worker = workers.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(worker.starts_with("cs-worker-"), "read on {worker}");
        }

        release.send(()).unwrap();
        release.send(()).unwrap();
        let start = std::time::Instant::now();
        while !matches!(
            audio.assets.clip("sound/tone.flac").unwrap(),
            cs_audio::mixer::ClipLoad::Ready(_)
        ) {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the load never finished"
            );
            std::thread::yield_now();
        }
        let mut heard = [[0.0_f32; 2]; 1];
        mixer.render(&mut heard);
        assert_eq!((mixer.waiting(), mixer.late_dropped()), (0, 0));
        while mixer.opening() > 0 {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the music never opened"
            );
            std::thread::yield_now();
            mixer.render(&mut heard);
        }
        // The effect sound may have played out while the music opened.
        assert!(audio.zone.player().is_playing(&mixer, TOWN), "town music plays");
        assert!(mixer.voice_counts().0 >= 1);
        while pool.try_next().is_some() {}
    }

    /// ENG-050, ENG-060, ENG-067: a world hosted with the host's asset manager requests its sounds there. An effect
    /// sound asked to play is a `high` load of a `sound` entry, and the town music a `high` load of a streamed entry,
    /// both read from the manager's release and not by the world's own reader, which reads nothing. The effect's
    /// play waits for the F3 that readies its entry, which is charged to the `sound` budget; the music's open runs
    /// from that F3, and its entry is charged to the `stream` budget. Both are held by their plays.
    #[test]
    fn eng_050_a_hosted_worlds_effect_sound_is_a_high_sound_entry_of_the_asset_manager() {
        use crate::{
            assets::manager::{AssetManager, AssetSource, AssetState, Budget, tests::Synthetic},
            tasks::{CompletionSource, TaskClass, TaskPool},
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        const TONE: &[u8] = include_bytes!("../../../../cs-audio/fuzz/corpus/decode/sine.flac");
        let pool = TaskPool::stepped(2);
        let assets = AssetManager::new(pool.sender());
        let source = Arc::new(Synthetic::default().with("sound/tone.flac", AssetKind::Sound, TONE));
        assets.set_source(Arc::clone(&source) as Arc<dyn AssetSource>);
        let own_reads = Arc::new(AtomicUsize::new(0));
        let mut audio = hosted_world(BTreeMap::new());
        let counted = Arc::clone(&own_reads);
        audio.read = Arc::new(move |_: &str| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::from(TONE))
        });
        audio.tasks = Some(pool.sender());
        audio.manager = Some(assets.clone());
        audio.host();
        let mut mixer = client_mixer();
        let effects = [EffectSound {
            sound_id: 20,
            position: glam::Vec3::new(1.0, 0.0, 1.0),
        }];
        update(&mut audio, &mut mixer, ZoneMusicInput::default(), &effects);
        assert_eq!(mixer.waiting(), 1, "the effect sound waits for its entry");
        assert_eq!(
            assets.stats().entries(AssetKind::Sound, AssetState::Queued),
            2,
            "the effect's clip entry and the town music's streamed entry"
        );

        while pool.step() {}
        let mut loads = Vec::new();
        while let Some(completion) = pool.try_next() {
            let load = (completion.class(), completion.description().to_owned());
            assert!(
                assets.accept(completion).is_none(),
                "only the manager's loads: {load:?}"
            );
            loads.push(load);
        }
        loads.sort();
        assert_eq!(
            loads,
            [
                (TaskClass::High, "sound sound/tone.flac".to_owned()),
                (TaskClass::High, "sound stream sound/tone.flac".to_owned())
            ],
            "a `high` load of a `sound` entry and one of a streamed entry (ENG-067)"
        );
        assets.apply(Duration::ZERO, Duration::from_secs(60));
        let stats = assets.stats();
        assert_eq!(stats.entries(AssetKind::Sound, AssetState::Ready), 2);
        let charge = stats.charge(Budget::Sound);
        assert!(charge.charge > 0, "charged to the sound budget");
        assert_eq!(charge.referenced, charge.charge, "held by its play");
        let stream = stats.charge(Budget::Stream);
        assert_eq!(
            stream.charge,
            TONE.len() as u64,
            "its encoded bytes, charged to the stream budget"
        );
        assert_eq!(stream.referenced, stream.charge, "held by the music's play");
        assert_eq!(
            source.reads(),
            2,
            "the clip and the stream are read through the manager"
        );
        assert_eq!(
            own_reads.load(Ordering::SeqCst),
            0,
            "the world's own reader reads nothing"
        );
        // The music's open, queued by the F3 that readied its entry.
        while pool.step() {}
        let opens: Vec<_> = std::iter::from_fn(|| pool.try_next())
            .map(|completion| (completion.class(), completion.description().to_owned()))
            .collect();
        assert_eq!(opens, [(TaskClass::High, "stream sound/tone.flac".to_owned())]);
        let mut heard = [[0.0_f32; 2]; 64];
        mixer.render(&mut heard);
        assert_eq!((mixer.waiting(), mixer.late_dropped()), (0, 0));
        assert!(mixer.voice_counts().0 >= 1, "the effect sound plays");
    }

    #[test]
    fn t_aud_052_each_nation_gets_its_own_battle_music() {
        for (nation, own, other) in [(1, BATTLE[0], BATTLE[1]), (2, BATTLE[1], BATTLE[0])] {
            let mut audio = hosted_world(BTreeMap::new());
            audio.set_nation(nation);
            let mut mixer = client_mixer();
            update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
            update(&mut audio, &mut mixer, battle(), &[]);
            let player = audio.zone.player();
            assert!(player.is_playing(&mixer, own), "nation {nation}'s battle music");
            for other in [other, FALLBACK_BATTLE] {
                assert!(!player.is_playing(&mixer, other), "nation {nation} hears {other}");
            }
        }

        // A nation that changes in the world switches the tracks from the next update.
        let mut audio = hosted_world(BTreeMap::new());
        audio.set_nation(1);
        let mut mixer = client_mixer();
        update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
        audio.set_nation(2);
        update(&mut audio, &mut mixer, battle(), &[]);
        assert!(audio.zone.player().is_playing(&mixer, BATTLE[1]));
        assert!(!audio.zone.player().is_playing(&mixer, BATTLE[0]));
    }

    fn story(id: u32) -> MusicRequest {
        MusicRequest::Story {
            id,
            volume: 0.8,
            fade: Duration::from_secs(3),
        }
    }

    /// Renders `seconds` of output, as the device drains the client mixer.
    fn drain(mixer: &mut Mixer, seconds: f64) {
        let mut heard = vec![[0.0_f32; 2]; (seconds * f64::from(SAMPLE_RATE)) as usize];
        mixer.render(&mut heard);
    }

    #[test]
    fn t_aud_052_a_seasonal_track_holds_back_only_its_nations_town_music() {
        for (nation, held_back) in [(2, true), (1, false)] {
            let mut audio = hosted_world(BTreeMap::from([(2, vec![SEASONAL])]));
            audio.set_nation(nation);
            let mut mixer = client_mixer();
            update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
            // A story scene whose track is nation 2's seasonal one, as the client asks for it.
            audio.request_music(Some(&mut mixer), story(SEASONAL)).unwrap();
            update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
            let player = audio.zone.player();
            assert_eq!(
                player.is_playing(&mixer, TOWN),
                !held_back,
                "nation {nation}'s town music"
            );
            assert!(player.is_playing(&mixer, SEASONAL));
            if held_back {
                assert_eq!(audio.zone.music_voices(&mixer), 1);
            }
        }
    }

    #[test]
    fn t_aud_053_story_music_stops_all_music_and_replaces_it_on_the_one_player() {
        let mut audio = world_with(
            ZoneMusicConfig {
                story_tracks: vec![STORY],
                ..ZoneMusicConfig::default()
            },
            0,
        );
        audio.set_nation(1);
        let mut mixer = client_mixer();
        update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
        update(&mut audio, &mut mixer, battle(), &[]);
        assert_eq!(
            audio.zone.music_voices(&mixer),
            2,
            "battle music over fading town music"
        );

        // Stop all music at once, then the scene's track (AUD-053).
        audio.request_music(Some(&mut mixer), story(STORY)).unwrap();
        assert_eq!(audio.zone.music_voices(&mixer), 1);
        assert_eq!(mixer.voice_counts().0, 1, "the story track is the only voice");
        assert!(audio.zone.player().is_playing(&mixer, STORY));

        // A story track holds the zone's rules: no battle or town music joins it (AUD-052). The
        // fixture's tone is short, so the drains stay within it.
        for _ in 0..3 {
            update(&mut audio, &mut mixer, battle(), &[]);
            update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
            drain(&mut mixer, 0.005);
            assert_eq!(mixer.voice_counts().0, 1);
            assert!(audio.zone.player().is_playing(&mixer, STORY));
        }

        // Skipping the scene stops its music at once; the zone's music returns.
        let stop = MusicRequest::Stop {
            id: STORY,
            fade: Duration::ZERO,
        };
        audio.request_music(Some(&mut mixer), stop).unwrap();
        assert_eq!(mixer.voice_counts().0, 0);
        update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
        assert!(audio.zone.player().is_playing(&mixer, TOWN));
        assert_eq!(audio.zone.music_voices(&mixer), 1);
    }

    #[test]
    fn t_wkc_075_arena_music_replaces_the_zones_until_the_lobby_ends() {
        let mut audio = hosted_world(BTreeMap::new());
        audio.set_nation(1);
        let mut mixer = client_mixer();
        update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
        let fade = Duration::from_millis(100);
        let lobby = MusicRequest::Lobby {
            id: LOBBY,
            volume: 1.0,
            fade,
        };
        audio.request_music(Some(&mut mixer), lobby).unwrap();
        let player = audio.zone.player();
        assert!(player.is_playing(&mixer, LOBBY));
        assert!(
            player.is_playing(&mixer, TOWN),
            "town music fades out over the lobby's fade"
        );

        // While the lobby shows, the zone's rules start neither town nor battle music.
        for _ in 0..4 {
            update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
            update(&mut audio, &mut mixer, battle(), &[]);
            drain(&mut mixer, 0.05);
        }
        assert!(!audio.zone.player().is_playing(&mixer, TOWN));
        assert!(!audio.zone.player().is_playing(&mixer, BATTLE[0]));
        assert!(audio.zone.player().is_playing(&mixer, LOBBY));
        assert_eq!(mixer.voice_counts().0, 1);

        // Leaving the lobby fades its track out and the zone's music returns, which fades the
        // other music out over its own 3 s (AUD-051).
        let stop = MusicRequest::Stop { id: LOBBY, fade };
        audio.request_music(Some(&mut mixer), stop).unwrap();
        update(&mut audio, &mut mixer, ZoneMusicInput::default(), &[]);
        assert!(audio.zone.player().is_playing(&mixer, TOWN));
        drain(&mut mixer, 3.01);
        assert!(!audio.zone.player().is_playing(&mixer, LOBBY));
        assert_eq!(mixer.voice_counts().0, 1);
    }

    #[test]
    fn t_aud_042_no_bird_burst_after_a_long_load() {
        let mut audio = world_with(ZoneMusicConfig::default(), 2);
        audio.start_probe();
        let mut mixer = client_mixer();
        let birds = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]];
        let advance = |audio: &mut WorldAudio, mixer: &mut Mixer, seconds| {
            let frame = AudioFrame {
                dt: Duration::from_secs(seconds),
                listener: Listener::default(),
                music: ZoneMusicInput::default(),
                camera_eye: [0.0; 3],
                effects: &[],
            };
            audio.advance(Some(mixer), frame, birds.into_iter()).unwrap();
            audio
                .records()
                .iter()
                .filter(|record| record.sound_id == BIRD)
                .count()
        };
        // The first update after entering carries 45 s of loading screen: no bird calls.
        assert_eq!(advance(&mut audio, &mut mixer, 45), 0);
        assert_eq!(advance(&mut audio, &mut mixer, 29), 0);
        // World time does count: each bird calls once its timer passes 30 s.
        assert_eq!(advance(&mut audio, &mut mixer, 2), 2);

        // Nor after a zone change's load.
        audio.enter(None, SoundAreas::default(), Some(2));
        assert_eq!(advance(&mut audio, &mut mixer, 45), 2);
    }
}
