//! Resolve sound rows and dispatch profile-bound one-shots and UI sounds (AUF-010, AUD-043).

use std::{
    collections::{BTreeMap, HashMap},
    io,
    sync::Arc,
};

use cs_formats::{
    table::{BindError, Nullable, Str, Table},
    typed_table,
};

use crate::{
    PcmSource,
    decode::{SoundCache, StreamDecoder},
    listener::{Attenuation, Listener},
    mixer::{Clip, ClipLoad, Group, Mixer, Play, StreamLoad, VoiceId, VoiceTarget},
};

use super::log::SoundProbe;

typed_table! {
    struct SoundRows => SoundRow {
        id: u32 = "id",
        asset: Nullable<Str> = "asset",
        max_instances: u8 = "max_instances",
    }
}

/// The AUF-010 table, opened against the profile's effective schema.
#[derive(Debug)]
pub struct SoundTable {
    rows: SoundRows,
    asset_ids: HashMap<String, u64>,
}

impl SoundTable {
    pub fn bind(table: Table) -> Result<Self, BindError> {
        let rows = SoundRows::bind(table)?;
        let mut asset_ids = HashMap::new();
        for row in rows.iter() {
            // Use a canonical row ID for the asset so aliased rows share an effect voice.
            if let Some(asset) = row.asset
                && !asset_ids.contains_key(asset)
            {
                asset_ids.insert(asset.to_owned(), u64::from(row.id));
            }
        }
        Ok(Self { rows, asset_ids })
    }

    fn get(&self, sound_id: u32) -> Option<SoundRow<'_>> {
        self.rows.get(sound_id).filter(|row| row.id != 0)
    }

    /// Whether this ID names an existing, nonzero row with no asset.
    pub fn is_silent(&self, sound_id: u32) -> bool {
        self.get(sound_id).is_some_and(|row| row.asset.is_none())
    }

    fn playable(&self, sound_id: u32) -> Option<(&str, u8)> {
        let row = self.get(sound_id)?;
        Some((row.asset?, row.max_instances))
    }
}

/// Assets prepared for the mixer, resolved by the sound row's asset name.
pub trait SoundAssets {
    /// The short sound's clip, or the load that gives it when the provider reads and decodes off the frame thread
    /// (ENG-068); [`Mixer::play_load`] plays either.
    fn clip(&mut self, asset: &str) -> io::Result<ClipLoad>;

    /// A stream for one play: a decoder, or a feed opened and decoded ahead off the frame thread when the provider
    /// has a worker pool (AUD-003); [`Mixer::play_stream_load`] plays either. `looping` is the play's
    /// ([`Play::loops`]), which a feed's decoder follows.
    fn stream(&mut self, asset: &str, looping: bool) -> io::Result<StreamLoad>;
}

/// Decode short sounds once per asset and open an independent decoder for each stream.
/// The reader returns encoded package bytes. Use one cache per mounted asset set.
///
/// It reads and decodes when asked, on the caller's thread, so its clips are always ready: for hosts without a
/// worker pool, such as tools and reference captures, whose sound starts must not depend on load times.
#[derive(Debug)]
pub struct DecodedAssets<R> {
    read: R,
    cache: SoundCache<String>,
}

impl<R> DecodedAssets<R> {
    pub fn new(read: R) -> Self {
        Self {
            read,
            cache: SoundCache::default(),
        }
    }
}

impl<R: FnMut(&str) -> io::Result<Arc<[u8]>>> SoundAssets for DecodedAssets<R> {
    fn clip(&mut self, asset: &str) -> io::Result<ClipLoad> {
        let buffer = self
            .cache
            .get_or_decode(asset.to_owned(), || (self.read)(asset))?;
        Clip::new(buffer).map(ClipLoad::Ready)
    }

    fn stream(&mut self, asset: &str, _looping: bool) -> io::Result<StreamLoad> {
        let source: Box<dyn PcmSource> = Box::new(StreamDecoder::new((self.read)(asset)?)?);
        Ok(source.into())
    }
}

/// How the gameplay event should sound. The profile maps the name to a row ID.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EventVoice {
    Ui,
    CenteredOneShot,
    PositionalOneShot([f32; 3]),
}

/// An audio-worker scope for dispatching game requests to the mixer. One scope can serve a whole
/// update. The asset provider and mixer retain the cache and playback state between updates.
pub struct SoundPlayback<'a> {
    pub(super) mixer: &'a mut Mixer,
    pub(super) sounds: &'a SoundTable,
    assets: &'a mut dyn SoundAssets,
    probe: Option<(&'a mut SoundProbe, Listener, Attenuation)>,
}

impl std::fmt::Debug for SoundPlayback<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoundPlayback")
            .field("frame", &self.mixer.frame())
            .field("capturing", &self.probe.is_some())
            .finish_non_exhaustive()
    }
}

impl<'a> SoundPlayback<'a> {
    pub fn new(mixer: &'a mut Mixer, sounds: &'a SoundTable, assets: &'a mut dyn SoundAssets) -> Self {
        Self {
            mixer,
            sounds,
            assets,
            probe: None,
        }
    }

    /// Attach a headless trigger probe. Pass the active mixer's listener and distance curve.
    pub fn with_probe(mut self, probe: &'a mut SoundProbe, listener: Listener, curve: Attenuation) -> Self {
        self.probe = Some((probe, listener, curve));
        self
    }

    /// Use the validated map from `cs_profile::engine::audio::events`. An unmapped name, a zero ID,
    /// a missing row or a row with no asset is silent. I/O errors for a bound asset are returned.
    pub fn event(
        &mut self,
        events: &BTreeMap<&str, u32>,
        name: &str,
        voice: EventVoice,
    ) -> io::Result<Option<VoiceId>> {
        let Some(&id) = events.get(name) else {
            return Ok(None);
        };
        let (target, position) = match voice {
            EventVoice::Ui => (VoiceTarget::Ui, None),
            EventVoice::CenteredOneShot => (VoiceTarget::UiOneShot, None),
            EventVoice::PositionalOneShot(position) => (VoiceTarget::OneShot, Some(position)),
        };
        let mut play = Play::new(id, target, Group::Effects);
        play.position = position;
        self.clip(play)
    }

    pub(super) fn effect_clip(&mut self, sound_id: u32, position: [f32; 3]) -> io::Result<Option<VoiceId>> {
        let Some((name, max_instances)) = self.sounds.playable(sound_id) else {
            return Ok(None);
        };
        let Some(&asset) = self.sounds.asset_ids.get(name) else {
            return Ok(None);
        };
        let mut play = Play::new(sound_id, VoiceTarget::Effect { asset }, Group::Effects);
        play.position = Some(position);
        self.start_clip(play, name, max_instances)
    }

    /// Play a table-bound clip, applying the row's instance limit. Supply a position for a
    /// positional trigger so that the probe can report its spatial gain.
    pub fn clip(&mut self, play: Play) -> io::Result<Option<VoiceId>> {
        let Some((asset, max_instances)) = self.sounds.playable(play.sound_id) else {
            return Ok(None);
        };
        self.start_clip(play, asset, max_instances)
    }

    fn start_clip(&mut self, mut play: Play, asset: &str, max_instances: u8) -> io::Result<Option<VoiceId>> {
        if !self.enabled(play.group) {
            return Ok(None);
        }
        play.max_instances = max_instances;
        let voice = self.mixer.play_load(play, self.assets.clip(asset)?)?;
        self.record(play, voice);
        Ok(voice)
    }

    /// Open a stream from the sound table and apply its instance limit.
    pub fn stream(&mut self, mut play: Play) -> io::Result<Option<VoiceId>> {
        let Some((asset, max_instances)) = self.sounds.playable(play.sound_id) else {
            return Ok(None);
        };
        if !self.enabled(play.group) {
            return Ok(None);
        }
        play.max_instances = max_instances;
        let stream = self.assets.stream(asset, play.loops())?;
        let voice = self.mixer.play_stream_load(play, stream)?;
        self.record(play, voice);
        Ok(voice)
    }

    fn enabled(&self, group: Group) -> bool {
        let settings = self.mixer.settings();
        match group {
            Group::Music => settings.music,
            Group::Effects | Group::Ambience => settings.effects,
        }
    }

    fn record(&mut self, play: Play, voice: Option<VoiceId>) {
        if let (Some(_), Some((probe, listener, curve))) = (voice, &mut self.probe) {
            probe.record(self.mixer.frame(), play, *listener, *curve);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use cs_formats::table::{NoResolver, SourceOptions, compile};

    use crate::{
        game::world,
        mixer::{Config, Settings, tests::Pcm},
        output::OfflineOutput,
    };

    const SOUND_SCHEMA: &str = r#"
        [[column]]
        name = "id"
        type = "u32"
        key = true
        [[column]]
        name = "asset"
        type = "asset"
        nullable = true
        kinds = ["sound", "music"]
        [[column]]
        name = "kind"
        type = "enum"
        values = ["ui", "positional", "music"]
        [[column]]
        name = "max_instances"
        type = "u8"
    "#;

    pub(in crate::game) fn sound_table(rows: &[(u32, &str, u8)]) -> SoundTable {
        use std::fmt::Write as _;
        let mut source = String::from("id,asset,kind,max_instances\n");
        for (id, asset, max_instances) in rows {
            writeln!(source, "{id},{asset},positional,{max_instances}").unwrap();
        }
        let table = compile(
            "sound.schema.toml",
            SOUND_SCHEMA.as_bytes(),
            "sounds.csv",
            source.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap();
        SoundTable::bind(Table::from_bytes(&table.bytes).unwrap()).unwrap()
    }

    pub(in crate::game) struct Assets;

    impl SoundAssets for Assets {
        fn clip(&mut self, _asset: &str) -> io::Result<ClipLoad> {
            Ok(Pcm::new([0.25, 0.5, 0.75]).clip().into())
        }

        fn stream(&mut self, _asset: &str, _looping: bool) -> io::Result<StreamLoad> {
            let source: Box<dyn PcmSource> = Box::new(Pcm::new([0.25; 3]));
            Ok(source.into())
        }
    }

    pub(in crate::game) fn mixer() -> Mixer {
        Mixer::new(Config::default(), Settings::default()).unwrap()
    }

    pub(in crate::game) fn render<const N: usize>(mixer: &mut Mixer) -> [[f32; 2]; N] {
        let mut frames = [[0.0; 2]; N];
        OfflineOutput.render(mixer, &mut frames);
        frames
    }

    #[test]
    fn t_auf_04_silent_rows_leave_the_mixer_and_sound_log_untouched() {
        let table = sound_table(&[(1, "", 1), (2, "tone", 0), (3, "tone", 0)]);
        assert!(table.get(1).is_some());
        assert!(table.is_silent(1));
        assert!(!table.is_silent(4));
        assert_eq!(table.asset_ids, HashMap::from([("tone".to_owned(), 2)]));

        let mut mixer = mixer();
        let mut assets = Assets;
        let mut probe = SoundProbe::new(mixer.frame());
        let mut playback = SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(
            &mut probe,
            Listener::default(),
            Attenuation::default(),
        );
        let map = BTreeMap::from([("confirm", 1)]);
        assert_eq!(playback.event(&map, "confirm", EventVoice::Ui).unwrap(), None);
        assert_eq!(world::effect(&mut playback, 1, [0.0; 3], [0.0; 3]).unwrap(), None);
        let stream = Play::new(1, VoiceTarget::Stream { slot: 1 }, Group::Music);
        assert_eq!(playback.stream(stream).unwrap(), None);
        let tone = Play::new(2, VoiceTarget::Ui, Group::Effects);
        assert!(playback.clip(tone).unwrap().is_some());

        let [record] = probe.records() else {
            panic!("expected only the audible trigger");
        };
        assert_eq!(record.sound_id, 2);
        assert_eq!(mixer.frame(), 0);
        assert_eq!(
            render::<4>(&mut mixer),
            [[0.25; 2], [0.5; 2], [0.75; 2], [0.0; 2]]
        );
    }

    #[test]
    fn aud_043_event_map_preserves_ui_policy_and_positional_one_shots() {
        let mut mixer = mixer();
        let table = sound_table(&[(1, "bags", 0), (2, "arrows", 0)]);
        let map = BTreeMap::from([("bag.place", 1), ("arrow", 2), ("unbound", 0)]);
        let mut assets = Assets;
        let mut probe = SoundProbe::new(mixer.frame());
        let mut playback = SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(
            &mut probe,
            Listener::default(),
            Attenuation::default(),
        );
        assert_eq!(playback.event(&map, "missing", EventVoice::Ui).unwrap(), None);
        assert_eq!(playback.event(&map, "unbound", EventVoice::Ui).unwrap(), None);
        let bag = playback
            .event(&map, "bag.place", EventVoice::Ui)
            .unwrap()
            .unwrap();
        assert_eq!(
            playback.event(&map, "bag.place", EventVoice::Ui).unwrap(),
            Some(bag)
        );
        let arrow = EventVoice::PositionalOneShot([1.0, 0.0, 0.0]);
        let first = playback.event(&map, "arrow", arrow).unwrap().unwrap();
        assert_ne!(playback.event(&map, "arrow", arrow).unwrap(), Some(first));
        assert_eq!(
            render::<4>(&mut mixer),
            [[0.75, 0.25], [1.0, 0.5], [1.0, 0.75], [0.25; 2]]
        );
        assert_eq!(
            probe
                .records()
                .iter()
                .map(|entry| entry.sound_id)
                .collect::<Vec<_>>(),
            [1, 1, 2, 2]
        );
        assert_eq!(probe.records()[2].pan, -1.0);
        assert_eq!(mixer.frame(), 4);
        assert_eq!(probe.records()[0].time, 0.0);
    }
}
