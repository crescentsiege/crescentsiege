//! World music player and zone music transitions (AUD-051, AUD-052).

use std::{collections::BTreeMap, io, time::Duration};

use crate::{
    listener::{Attenuation, Listener},
    mixer::{Group, Mixer, Play, VoiceId, VoiceTarget},
};

use super::{
    areas::SoundAreas,
    events::{SoundAssets, SoundPlayback, SoundTable},
    log::SoundProbe,
};

const ZONE_FADE: Duration = Duration::from_secs(3);
pub(super) const AREA_CROSSFADE: Duration = Duration::from_secs(2);
const AREA_SLOT_OFFSET: u64 = 1 << 32;

/// Tracks a mixer voice through its fade-out. Repeating a fade request keeps its endpoint.
#[derive(Debug)]
pub(super) struct PlayingVoice {
    id: VoiceId,
    fade: Option<Duration>,
}

impl PlayingVoice {
    pub(super) fn new(id: VoiceId) -> Self {
        Self { id, fade: None }
    }

    pub(super) fn is_playing(&self, mixer: &Mixer) -> bool {
        mixer.is_playing(self.id)
    }

    pub(super) fn fade_out(&mut self, mixer: &mut Mixer, fade: Duration) -> bool {
        if self.is_playing(mixer) && self.fade != Some(fade) {
            mixer.stop(self.id, fade);
            self.fade = Some(fade);
            return true;
        }
        false
    }
}

/// The session's world music player. It remembers which IDs have played even after their mixer
/// voices end, so the first-use volume switch applies only once per ID.
#[derive(Debug)]
pub struct MusicPlayer {
    voices: BTreeMap<u32, PlayingVoice>,
    slot_base: u64,
    first_use_full_volume: bool,
}

impl MusicPlayer {
    /// Reserve stream slots with this upper 16-bit namespace for this player's lifetime.
    /// Choose a namespace distinct from any other stream slots on the same mixer.
    pub fn new(first_use_full_volume: bool, stream_namespace: u16) -> Self {
        Self {
            voices: BTreeMap::new(),
            slot_base: u64::from(stream_namespace) << 48,
            first_use_full_volume,
        }
    }

    /// Return whether the track is playing, including an audible fade-out.
    pub fn is_playing(&self, mixer: &Mixer, id: u32) -> bool {
        self.voices.get(&id).is_some_and(|voice| voice.is_playing(mixer))
    }

    /// Fade out the other tracks and start this track if it is idle. Returns whether it plays.
    /// A zero sound ID or a row with no asset leaves the current tracks alone.
    pub fn play(
        &mut self,
        playback: &mut SoundPlayback<'_>,
        id: u32,
        volume: f32,
        fade: Duration,
        looping: bool,
    ) -> io::Result<bool> {
        if id == 0 || !playback.mixer.settings().music || playback.sounds.is_silent(id) {
            return Ok(false);
        }

        let mut playing = self.is_playing(playback.mixer, id);
        if !playing {
            let target = VoiceTarget::Stream {
                slot: self.slot_base + u64::from(id),
            };
            let mut play = Play::new(id, target, Group::Music);
            play.gain = if self.first_use_full_volume && !self.voices.contains_key(&id) {
                1.0
            } else {
                volume
            };
            play.fade_in = fade;
            play.looping = Some(looping);
            if let Some(voice) = playback.stream(play)? {
                self.voices.insert(id, PlayingVoice::new(voice));
                playing = true;
            }
        }
        for (&other, voice) in &mut self.voices {
            if other != id {
                voice.fade_out(playback.mixer, fade);
            }
        }
        Ok(playing)
    }

    /// Fade all tracks out, or stop them immediately with a zero duration.
    pub fn stop_all(&mut self, mixer: &mut Mixer, fade: Duration) {
        for voice in self.voices.values_mut() {
            voice.fade_out(mixer, fade);
        }
    }

    /// Fade one track out, or stop it immediately with a zero duration.
    pub fn stop(&mut self, mixer: &mut Mixer, id: u32, fade: Duration) {
        if let Some(voice) = self.voices.get_mut(&id) {
            voice.fade_out(mixer, fade);
        }
    }

    /// The number of tracks playing, fading ones included.
    pub fn playing(&self, mixer: &Mixer) -> usize {
        self.voices
            .values()
            .filter(|voice| voice.is_playing(mixer))
            .count()
    }
}

/// Profile inputs for world zone music.
#[derive(Debug, Clone)]
pub struct ZoneMusicConfig {
    pub first_use_full_volume: bool,
    pub town_volume: f32,
    pub battle_volume: f32,
    pub battle_radius: f32,
    /// Use the nation map returned by `cs_profile::engine::audio::town_suppressors`.
    pub town_suppressors: BTreeMap<u8, Vec<u32>>,
    pub story_tracks: Vec<u32>,
}

impl Default for ZoneMusicConfig {
    fn default() -> Self {
        Self {
            first_use_full_volume: false,
            town_volume: 0.6,
            battle_volume: 0.8,
            battle_radius: 12.0,
            town_suppressors: BTreeMap::new(),
            story_tracks: Vec::new(),
        }
    }
}

/// Zone table music columns resolved for the player's nation.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZoneTracks {
    nation: u8,
    town: u32,
    battle: u32,
}

impl ZoneTracks {
    /// Feed `music_town` and `music_battle.iter()` from the zone row. Nations beyond the list
    /// use entry zero. An empty list or unbound row supplies silence.
    pub fn new(nation: u8, town: Option<u32>, battle: impl IntoIterator<Item = u32>) -> Self {
        let mut battle = battle.into_iter();
        let first = battle.next().unwrap_or_default();
        let battle = usize::from(nation)
            .checked_sub(1)
            .and_then(|index| battle.nth(index))
            .unwrap_or(first);
        Self {
            nation,
            town: town.unwrap_or_default(),
            battle,
        }
    }
}

/// Events from the own player's combat presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattleTrigger {
    /// Auto-attack was turned on against a target.
    AutoAttackStarted,
    /// The own player fired a skill (SKC-059).
    SkillFired {
        affects_enemies: bool,
        no_battle_music: bool,
    },
}

impl BattleTrigger {
    fn starts_battle(self) -> bool {
        matches!(
            self,
            Self::AutoAttackStarted
                | Self::SkillFired {
                    affects_enemies: true,
                    no_battle_music: false,
                }
        )
    }
}

/// A world track that a caller outside the zone's rules starts or stops on the music player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MusicRequest {
    /// A story scene's track (AUD-053, BLC-042): all music stops at once, then the track plays,
    /// not looping. While it plays, the zone's rules change nothing only if it is one of
    /// `audio.story_tracks`, and town music waits only if it is one of the nation's
    /// `audio.town_suppressors` (AUD-052).
    Story { id: u32, volume: f32, fade: Duration },
    /// The arena lobby's track (WKC-075), looping; the other music fades out over `fade`
    /// (AUD-051). The lobby is a screen of its own, so the zone's music rules change nothing
    /// until the track is stopped.
    Lobby { id: u32, volume: f32, fade: Duration },
    /// Fades a requested track out over `fade`, or stops it at once with zero: a story scene's
    /// when the scene ends or is skipped (BLC-043), the lobby's when the lobby ends.
    Stop { id: u32, fade: Duration },
}

/// Scripted inputs for one zone audio update. The caller supplies combat events and distance.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZoneMusicInput {
    pub battle_trigger: Option<BattleTrigger>,
    /// Distance in metres to the nearest hostile, or `None` if there are no hostiles.
    pub nearest_hostile: Option<f32>,
}

/// Playback context for a zone update. Tracks use the sound table; SOND plays named assets.
pub struct ZonePlayback<'a> {
    pub(super) mixer: &'a mut Mixer,
    table: &'a SoundTable,
    pub(super) assets: &'a mut dyn SoundAssets,
    pub(super) probe: Option<&'a mut SoundProbe>,
}

impl std::fmt::Debug for ZonePlayback<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZonePlayback")
            .field("frame", &self.mixer.frame())
            .field("capturing", &self.probe.is_some())
            .finish_non_exhaustive()
    }
}

impl<'a> ZonePlayback<'a> {
    pub fn new(mixer: &'a mut Mixer, table: &'a SoundTable, assets: &'a mut dyn SoundAssets) -> Self {
        Self {
            mixer,
            table,
            assets,
            probe: None,
        }
    }

    pub fn with_probe(mut self, probe: &'a mut SoundProbe) -> Self {
        self.probe = Some(probe);
        self
    }

    fn table_playback(&mut self) -> SoundPlayback<'_> {
        let playback = SoundPlayback::new(self.mixer, self.table, self.assets);
        match &mut self.probe {
            Some(probe) => playback.with_probe(probe, Listener::default(), Attenuation::default()),
            None => playback,
        }
    }
}

/// Coordinates the session's music player, zone tracks and SOND sound areas on the audio worker.
#[derive(Debug)]
pub struct ZoneAudio {
    config: ZoneMusicConfig,
    player: MusicPlayer,
    tracks: ZoneTracks,
    areas: SoundAreas,
    /// The lobby track that holds the zone's music rules while it plays.
    held: Option<u32>,
}

impl ZoneAudio {
    /// Reserve the namespace described by [MusicPlayer::new] for music and sound-area streams.
    pub fn new(config: ZoneMusicConfig, stream_namespace: u16) -> Self {
        let player = MusicPlayer::new(config.first_use_full_volume, stream_namespace);
        Self {
            config,
            player,
            tracks: ZoneTracks::default(),
            areas: SoundAreas::default(),
            held: None,
        }
    }

    /// Stop the outgoing music and sound set immediately and install the new zone.
    pub fn enter_zone(&mut self, mixer: &mut Mixer, tracks: ZoneTracks, areas: SoundAreas) {
        self.player.stop_all(mixer, Duration::ZERO);
        self.areas.stop_all(mixer);
        self.tracks = tracks;
        self.areas = areas;
        self.held = None;
    }

    /// Replace the zone's tracks without stopping anything, for example when the player's nation
    /// changes. The next update applies the new tracks' rules.
    pub fn set_tracks(&mut self, tracks: ZoneTracks) {
        self.tracks = tracks;
    }

    /// Use the same player for externally requested world tracks, including profile suppressors
    /// and story tracks. Scene-specific settings and timing belong to the caller.
    pub fn player(&mut self) -> &mut MusicPlayer {
        &mut self.player
    }

    /// The number of music voices playing, fading ones included: the music player's and the
    /// sound area's.
    pub fn music_voices(&self, mixer: &Mixer) -> usize {
        self.player.playing(mixer) + usize::from(self.areas.music_is_playing(mixer))
    }

    /// Starts or stops a story scene's or the arena lobby's track on the music player, so that
    /// it replaces the zone's music rather than playing over it.
    pub fn request(&mut self, playback: &mut ZonePlayback<'_>, request: MusicRequest) -> io::Result<()> {
        match request {
            MusicRequest::Story { id, volume, fade } => {
                // AUD-053: stop all music, area music included (AUD-002's music group).
                self.player.stop_all(playback.mixer, Duration::ZERO);
                self.areas.fade_music(playback.mixer, Duration::ZERO);
                self.player
                    .play(&mut playback.table_playback(), id, volume, fade, false)?;
            }
            MusicRequest::Lobby { id, volume, fade } => {
                self.areas.fade_music(playback.mixer, fade);
                if self
                    .player
                    .play(&mut playback.table_playback(), id, volume, fade, true)?
                {
                    self.held = Some(id);
                }
            }
            MusicRequest::Stop { id, fade } => {
                if self.held == Some(id) {
                    self.held = None;
                }
                self.player.stop(playback.mixer, id, fade);
            }
        }
        Ok(())
    }

    /// Advance sound-area and music state at the current mixer frame.
    pub fn update(
        &mut self,
        playback: &mut ZonePlayback<'_>,
        position: [f32; 3],
        input: ZoneMusicInput,
    ) -> io::Result<()> {
        if self
            .held
            .is_some_and(|id| !self.player.is_playing(playback.mixer, id))
        {
            self.held = None;
        }
        let story = self.held.is_some()
            || self
                .config
                .story_tracks
                .iter()
                .any(|&id| self.player.is_playing(playback.mixer, id));
        let battle = if !story && input.battle_trigger.is_some_and(BattleTrigger::starts_battle) {
            self.player.play(
                &mut playback.table_playback(),
                self.tracks.battle,
                self.config.battle_volume,
                ZONE_FADE,
                true,
            )
        } else {
            Ok(false)
        };
        let battle_started = matches!(battle, Ok(true));
        if battle_started {
            self.areas.fade_music(playback.mixer, AREA_CROSSFADE);
        }
        let area_exit = !story
            && !battle_started
            && self.areas.was_outside()
            && self.areas.fade_music(playback.mixer, AREA_CROSSFADE);

        let slots = self.player.slot_base + AREA_SLOT_OFFSET;
        let (processed, ambience) = self.areas.update(playback, position, slots);
        let music = if story || battle_started {
            Ok(())
        } else if area_exit {
            self.start_town(playback)
        } else {
            self.maintain_music(playback, input, processed, slots)
        };
        battle.map(|_| ()).and(ambience).and(music)
    }

    fn maintain_music(
        &mut self,
        playback: &mut ZonePlayback<'_>,
        input: ZoneMusicInput,
        area_processed: bool,
        slots: u64,
    ) -> io::Result<()> {
        let area_playing = self.areas.music_is_playing(playback.mixer);
        let battle_playing = self.player.is_playing(playback.mixer, self.tracks.battle);
        let hostile_nearby = input.nearest_hostile.is_some_and(|distance| {
            distance.is_finite() && distance >= 0.0 && distance <= self.config.battle_radius
        });

        if self.areas.contains_music() {
            if !area_playing
                && ((!battle_playing && area_processed) || !hostile_nearby)
                && playback.mixer.settings().music
            {
                self.areas.start_music(playback, slots)?;
                // A saturated mixer can admit the area track once an outgoing voice ends.
                self.player.stop_all(playback.mixer, AREA_CROSSFADE);
            }
        } else if !area_playing && (!battle_playing || !hostile_nearby) {
            self.start_town(playback)?;
        }
        Ok(())
    }

    fn start_town(&mut self, playback: &mut ZonePlayback<'_>) -> io::Result<()> {
        let suppressed = self
            .config
            .town_suppressors
            .get(&self.tracks.nation)
            .is_some_and(|ids| ids.iter().any(|&id| self.player.is_playing(playback.mixer, id)));
        if !suppressed {
            self.player.play(
                &mut playback.table_playback(),
                self.tracks.town,
                self.config.town_volume,
                ZONE_FADE,
                true,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_formats::zone::{Rect, SoundArea, SoundSet, SoundSlot, Zone};

    use crate::{
        PcmSource, VoiceKind,
        game::events::tests::{Assets, mixer, render, sound_table},
        mixer::{ClipLoad, Config, SAMPLE_RATE, Settings, StreamLoad, tests::Pcm},
        output::NullOutput,
    };

    const SECOND: u64 = SAMPLE_RATE as u64;
    const INSIDE: [f32; 3] = [-2.8, 200.0, 0.0];
    const OUTSIDE: [f32; 3] = [-0.9, 0.0, 0.0];

    #[test]
    fn auf_010_silent_music_leaves_the_current_track_playing() {
        let table = sound_table(&[(1, "tone", 0), (2, "", 0)]);
        let mut mixer = mixer();
        let mut assets = Assets;
        let mut playback = SoundPlayback::new(&mut mixer, &table, &mut assets);
        let mut player = MusicPlayer::new(false, 0);
        assert!(player.play(&mut playback, 1, 1.0, Duration::ZERO, true).unwrap());
        assert!(!player.play(&mut playback, 2, 1.0, Duration::ZERO, true).unwrap());
        assert!(player.is_playing(&mixer, 1));
        assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    }
    struct TestAssets;

    impl SoundAssets for TestAssets {
        fn clip(&mut self, asset: &str) -> io::Result<ClipLoad> {
            let samples = match asset {
                "point" => [0.125; 3],
                "other_point" => [0.5; 3],
                _ => return Err(io::Error::from(io::ErrorKind::NotFound)),
            };
            Ok(Pcm::new(samples).clip().into())
        }

        fn stream(&mut self, asset: &str, _looping: bool) -> io::Result<StreamLoad> {
            let samples = match asset {
                "town" => vec![0.2; 3],
                "battle" => vec![0.5; 3],
                "area" => vec![0.4; 3],
                "ambience" => vec![0.25; (6 * SECOND) as usize],
                _ => return Err(io::Error::from(io::ErrorKind::NotFound)),
            };
            let source: Box<dyn PcmSource> = Box::new(Pcm::new(samples));
            Ok(source.into())
        }
    }

    fn set() -> SoundSet {
        let empty = || SoundSlot {
            sound: None,
            interval: 0.0,
        };
        SoundSet {
            loops: std::array::from_fn(|_| empty()),
            points: std::array::from_fn(|_| empty()),
            music: None,
        }
    }

    fn slot(asset: &str, interval: f32) -> SoundSlot {
        SoundSlot {
            sound: Some(asset.into()),
            interval,
        }
    }

    fn area(set: u16, min_x: f32, max_x: f32) -> SoundArea {
        SoundArea {
            rect: Rect {
                min: [min_x, 0.0],
                max: [max_x, 4.0],
            },
            set,
        }
    }

    fn parsed_areas(sets: Vec<SoundSet>, areas: Vec<SoundArea>) -> SoundAreas {
        let fixture = include_bytes!("../../../cs-formats/fuzz/corpus/zone_parse/required_only.cszone");
        let mut zone = Zone::from_slice(fixture).unwrap();
        zone.sound_sets = sets;
        zone.sound_areas = areas;
        let zone = Zone::from_slice(&zone.to_bytes().unwrap()).unwrap();
        SoundAreas::from_zone(&zone, |asset| match asset {
            "area" => Some(20),
            "ambience" => Some(21),
            "point" => Some(22),
            _ => None,
        })
    }

    struct Walk {
        audio: ZoneAudio,
        tracks: ZoneTracks,
        mixer: Mixer,
        probe: SoundProbe,
        table: SoundTable,
    }

    impl Walk {
        fn new(tracks: ZoneTracks) -> Self {
            Self {
                audio: ZoneAudio::new(ZoneMusicConfig::default(), 1),
                tracks,
                mixer: mixer(),
                probe: SoundProbe::new(0),
                table: sound_table(&[(10, "town", 0), (12, "battle", 0)]),
            }
        }

        fn enter(&mut self, areas: SoundAreas) {
            self.audio.enter_zone(&mut self.mixer, self.tracks, areas);
        }

        fn step(&mut self, frame: u64, position: [f32; 3], input: ZoneMusicInput, sample: f32) {
            let elapsed = frame.checked_sub(self.mixer.frame()).unwrap();
            NullOutput.advance(&mut self.mixer, elapsed);
            let mut assets = TestAssets;
            let mut playback =
                ZonePlayback::new(&mut self.mixer, &self.table, &mut assets).with_probe(&mut self.probe);
            self.audio.update(&mut playback, position, input).unwrap();
            close(render::<1>(&mut self.mixer)[0], sample);
        }
    }

    fn close(actual: [f32; 2], expected: f32) {
        for sample in actual {
            assert!((sample - expected).abs() < 1e-6, "{sample} != {expected}");
        }
    }

    #[test]
    fn t_aud_05_walk_town_area_battle_and_back() {
        let mut walk = Walk::new(ZoneTracks::new(2, Some(10), [11, 13, 12]));
        let mut sounds = set();
        sounds.music = Some("area".into());
        sounds.loops[0] = slot("ambience", 1.0);
        sounds.points[0] = slot("point", 6.0);
        walk.enter(parsed_areas(vec![sounds], vec![area(0, -2.0, 0.0)]));

        let quiet = ZoneMusicInput::default();
        let nearby = ZoneMusicInput {
            nearest_hostile: Some(12.0),
            ..quiet
        };
        let combat = ZoneMusicInput {
            battle_trigger: Some(BattleTrigger::AutoAttackStarted),
            ..nearby
        };
        let town = 0.2 * 0.6;
        let area = 0.4 * 0.6;
        let battle = 0.5 * 0.8;

        walk.step(0, OUTSIDE, quiet, 0.0);
        walk.step(3 * SECOND, INSIDE, quiet, town);
        walk.step(
            4 * SECOND - 1,
            INSIDE,
            quiet,
            town * (0.5 + 0.5 / SECOND as f32) + area * (1.0 - 1.0 / SECOND as f32) / 3.0,
        );
        assert_eq!(walk.probe.records().len(), 2);
        walk.step(4 * SECOND, INSIDE, quiet, town / 2.0 + area / 3.0);
        walk.step(5 * SECOND, INSIDE, quiet, area * 2.0 / 3.0 + 0.25 / 3.0);
        walk.step(6 * SECOND, INSIDE, combat, area + 0.25 * 2.0 / 3.0);
        walk.step(7 * SECOND, INSIDE, nearby, area / 2.0 + battle / 3.0 + 0.25);
        walk.step(8 * SECOND, INSIDE, nearby, battle * 2.0 / 3.0 + 0.25);
        walk.step(
            9 * SECOND,
            INSIDE,
            ZoneMusicInput {
                nearest_hostile: Some(12.01),
                ..quiet
            },
            battle + 0.25 + 0.125,
        );
        walk.step(10 * SECOND, OUTSIDE, quiet, battle / 2.0 + area / 3.0);
        walk.step(
            10 * SECOND + 1,
            OUTSIDE,
            quiet,
            battle * (0.5 - 0.5 / SECOND as f32) + area * (1.0 + 1.0 / SECOND as f32) / 3.0,
        );
        walk.step(
            12 * SECOND + 1,
            OUTSIDE,
            quiet,
            town * 2.0 / 3.0 + battle * (0.5 - 0.5 / SECOND as f32) / 3.0,
        );
        walk.step(13 * SECOND + 1, OUTSIDE, quiet, town);
        walk.step(14 * SECOND, OUTSIDE, quiet, town);

        use VoiceKind::{Stream, Ui};
        let expected = [
            (0, 10, Stream, 0.6),
            (3 * SECOND, 20, Stream, 0.6),
            (4 * SECOND, 21, Stream, 1.0),
            (6 * SECOND, 12, Stream, 0.8),
            (9 * SECOND, 22, Ui, 1.0),
            (9 * SECOND, 20, Stream, 0.6),
            (10 * SECOND + 1, 10, Stream, 0.6),
        ];
        assert_eq!(walk.probe.records().len(), expected.len());
        for (entry, (frame, id, kind, gain)) in walk.probe.records().iter().zip(expected) {
            let actual = entry.time * f64::from(SAMPLE_RATE);
            assert!((actual - frame as f64).abs() <= 1.0, "{actual} != {frame}");
            assert_eq!((entry.sound_id, entry.voice_kind, entry.gain), (id, kind, gain));
            assert_eq!((entry.position, entry.pan), (None, 0.0));
        }

        walk.enter(SoundAreas::default());
        assert_eq!(render::<2>(&mut walk.mixer), [[0.0; 2]; 2]);
    }

    #[test]
    fn t_aud_05_music_first_use_settings_and_replay() {
        let table = sound_table(&[(1, "one", 0), (2, "two", 0)]);
        let mut mixer = mixer();
        let mut assets = Assets;
        let mut probe = SoundProbe::new(0);
        let mut music = MusicPlayer::new(true, 1);
        let mut request = |music: &mut MusicPlayer, mixer: &mut Mixer, id, volume, fade, looping| {
            let mut playback = SoundPlayback::new(mixer, &table, &mut assets).with_probe(
                &mut probe,
                Listener::default(),
                Attenuation::default(),
            );
            music.play(&mut playback, id, volume, fade, looping).unwrap()
        };

        mixer.set_settings(Settings {
            music: false,
            ..Settings::default()
        });
        assert!(!request(&mut music, &mut mixer, 1, 0.2, Duration::ZERO, false));
        mixer.set_settings(Settings::default());

        assert!(request(&mut music, &mut mixer, 1, 0.2, Duration::ZERO, false));
        assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
        assert!(request(&mut music, &mut mixer, 1, 0.4, Duration::ZERO, true));
        assert_eq!(render::<3>(&mut mixer), [[0.25; 2], [0.25; 2], [0.0; 2]]);
        assert!(request(&mut music, &mut mixer, 1, 0.4, Duration::ZERO, true));
        assert_eq!(render::<4>(&mut mixer), [[0.1; 2]; 4]);

        let fade = Duration::from_micros(40);
        assert!(request(&mut music, &mut mixer, 2, 0.8, fade, true));
        close(render::<1>(&mut mixer)[0], 0.1);
        assert!(request(&mut music, &mut mixer, 2, 0.5, fade, true));
        close(render::<1>(&mut mixer)[0], 0.05 + 0.125);
        close(render::<1>(&mut mixer)[0], 0.25);
        music.stop_all(&mut mixer, Duration::ZERO);
        assert_eq!(render::<1>(&mut mixer), [[0.0; 2]]);
        assert!(request(&mut music, &mut mixer, 2, 0.8, Duration::ZERO, true));
        close(render::<1>(&mut mixer)[0], 0.2);
        assert_eq!(
            probe
                .records()
                .iter()
                .map(|entry| (entry.sound_id, entry.gain))
                .collect::<Vec<_>>(),
            [(1, 1.0), (1, 0.4), (2, 1.0), (2, 0.8)]
        );
    }

    #[test]
    fn t_aud_05_story_priority_nation_suppressors_and_skill_filter() {
        let table = sound_table(&[
            (10, "town", 0),
            (11, "fallback", 0),
            (14, "season", 0),
            (15, "story", 0),
        ]);
        let settings = ZoneMusicConfig {
            town_suppressors: BTreeMap::from([(2, vec![14])]),
            story_tracks: vec![15],
            ..ZoneMusicConfig::default()
        };
        let mut audio = ZoneAudio::new(settings, 1);
        let mut mixer = mixer();
        let mut assets = Assets;
        let mut probe = SoundProbe::new(0);
        audio.enter_zone(
            &mut mixer,
            ZoneTracks::new(2, Some(10), [11]),
            SoundAreas::default(),
        );

        for (track, input) in [
            (14, ZoneMusicInput::default()),
            (
                15,
                ZoneMusicInput {
                    battle_trigger: Some(BattleTrigger::AutoAttackStarted),
                    nearest_hostile: Some(0.0),
                },
            ),
        ] {
            let mut playback = ZonePlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe);
            audio
                .player()
                .play(&mut playback.table_playback(), track, 0.5, Duration::ZERO, false)
                .unwrap();
            audio.update(&mut playback, OUTSIDE, input).unwrap();
            assert_eq!(
                render::<4>(&mut mixer),
                [[0.125; 2], [0.125; 2], [0.125; 2], [0.0; 2]]
            );
        }

        for (affects_enemies, no_battle_music) in [(false, false), (true, true), (true, false)] {
            let mut playback = ZonePlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe);
            audio
                .update(
                    &mut playback,
                    OUTSIDE,
                    ZoneMusicInput {
                        battle_trigger: Some(BattleTrigger::SkillFired {
                            affects_enemies,
                            no_battle_music,
                        }),
                        nearest_hostile: Some(0.0),
                    },
                )
                .unwrap();
        }
        assert_eq!(
            probe
                .records()
                .iter()
                .map(|entry| entry.sound_id)
                .collect::<Vec<_>>(),
            [14, 15, 10, 11]
        );
    }

    #[test]
    fn t_aud_05_area_overlap_set_switch_and_unbound_assets() {
        let mut walk = Walk::new(ZoneTracks::default());
        let mut first = set();
        first.points[0] = slot("point", 0.0);
        let mut second = set();
        second.points[0] = slot("other_point", 0.0);
        walk.enter(parsed_areas(
            vec![first, second],
            vec![area(0, -2.0, 0.0), area(0, -4.0, -2.0), area(1, -1.0, 2.0)],
        ));
        let quiet = ZoneMusicInput::default();
        walk.step(0, INSIDE, quiet, 0.0);
        walk.step(1, INSIDE, quiet, 0.125);
        walk.step(2, [-1.9, 0.0, 0.0], quiet, 0.125);
        walk.step(3, [-3.9, 0.0, 0.0], quiet, 0.125);
        walk.step(4, [-3.9, 0.0, 0.0], quiet, 0.125);
        walk.step(5, OUTSIDE, quiet, 0.0);
        walk.step(6, OUTSIDE, quiet, 0.5);
        walk.step(7, [0.0, 0.0, 4.0], quiet, 0.5);
        walk.step(8, [0.0, 0.0, 4.0], quiet, 0.5);
        walk.step(9, [0.0, 0.0, 4.0], quiet, 0.0);
        walk.step(10, [-1.9, 0.0, 0.0], quiet, 0.0);
        walk.step(11, [-1.9, 0.0, 0.0], quiet, 0.5);
        assert_eq!(
            walk.probe
                .records()
                .iter()
                .map(|entry| entry.sound_id)
                .collect::<Vec<_>>(),
            [22, 22, 0, 0]
        );
        walk.enter(SoundAreas::default());
        assert_eq!(render::<1>(&mut walk.mixer), [[0.0; 2]]);
    }

    #[test]
    fn t_aud_05_area_waits_for_a_free_voice_at_the_mixer_limit() {
        let mut walk = Walk::new(ZoneTracks::new(0, Some(10), []));
        walk.mixer = Mixer::new(
            Config {
                max_voices: 1,
                ..Config::default()
            },
            Settings::default(),
        )
        .unwrap();
        let mut sounds = set();
        sounds.music = Some("area".into());
        walk.enter(parsed_areas(vec![sounds], vec![area(0, -2.0, 0.0)]));
        let quiet = ZoneMusicInput::default();
        walk.step(0, OUTSIDE, quiet, 0.0);
        walk.step(3 * SECOND, INSIDE, quiet, 0.12);
        walk.step(4 * SECOND, INSIDE, quiet, 0.06);
        assert_eq!(walk.probe.records().len(), 1);
        walk.step(5 * SECOND, INSIDE, quiet, 0.0);
        walk.step(8 * SECOND, INSIDE, quiet, 0.24);
        assert_eq!(
            walk.probe
                .records()
                .iter()
                .map(|entry| (entry.time, entry.sound_id))
                .collect::<Vec<_>>(),
            [(0.0, 10), (5.0, 20)]
        );
    }
}
