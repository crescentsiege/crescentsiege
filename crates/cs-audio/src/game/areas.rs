//! SOND sound sets and area playback (AUD-060 to AUD-062).

use std::{io, time::Duration};

use cs_formats::zone::{Rect, SoundArea, SoundSet, SoundSlot, Zone};

use crate::{
    VoiceKind,
    listener::{Attenuation, Listener},
    mixer::{Group, Mixer, Play, SAMPLE_RATE, VoiceId, VoiceTarget},
};

use super::music::{PlayingVoice, ZonePlayback};

const FADE_IN: Duration = Duration::from_secs(3);
const AREA_MUSIC_GAIN: f32 = 0.6;
const LOOP_SLOTS: u64 = 4;

#[derive(Debug)]
struct AreaAsset {
    name: String,
    sound_id: u32,
}

impl AreaAsset {
    fn new(name: &str, sound_id: &mut impl FnMut(&str) -> Option<u32>) -> Self {
        Self {
            name: name.to_owned(),
            sound_id: sound_id(name).unwrap_or_default(),
        }
    }

    fn play(
        &self,
        playback: &mut ZonePlayback<'_>,
        target: VoiceTarget,
        group: Group,
        gain: f32,
        fade_in: Duration,
    ) -> io::Result<Option<VoiceId>> {
        let settings = playback.mixer.settings();
        let enabled = match group {
            Group::Music => settings.music,
            Group::Effects | Group::Ambience => settings.effects,
        };
        if !enabled {
            return Ok(None);
        }
        let mut play = Play::new(self.sound_id, target, group);
        play.gain = gain;
        play.fade_in = fade_in;
        play.looping = Some(group == Group::Music);
        let voice = match target.kind() {
            VoiceKind::Stream => {
                let stream = playback.assets.stream(&self.name, play.loops())?;
                playback.mixer.play_stream_load(play, stream)?
            }
            // A loading clip waits under its voice ID, which the slot keeps like a playing one (ENG-068).
            _ => playback
                .mixer
                .play_load(play, playback.assets.clip(&self.name)?)?,
        };
        if voice.is_some()
            && let Some(probe) = &mut playback.probe
        {
            probe.record(
                playback.mixer.frame(),
                play,
                Listener::default(),
                Attenuation::default(),
            );
        }
        Ok(voice)
    }
}

#[derive(Debug)]
struct Slot {
    asset: AreaAsset,
    interval_frames: u64,
}

impl Slot {
    fn new(slot: &SoundSlot, sound_id: &mut impl FnMut(&str) -> Option<u32>) -> Option<Self> {
        Some(Self {
            asset: AreaAsset::new(slot.sound.as_deref()?, sound_id),
            interval_frames: (f64::from(slot.interval) * f64::from(SAMPLE_RATE)).ceil() as u64,
        })
    }
}

#[derive(Debug)]
struct Set {
    loops: [Option<Slot>; 4],
    points: [Option<Slot>; 4],
    music: Option<AreaAsset>,
}

impl Set {
    fn new(set: &SoundSet, sound_id: &mut impl FnMut(&str) -> Option<u32>) -> Self {
        let resolve = |slot: &SoundSlot| Slot::new(slot, sound_id);
        Self {
            loops: set.loops.each_ref().map(resolve),
            points: set.points.each_ref().map(|slot| Slot::new(slot, sound_id)),
            music: set.music.as_deref().map(|asset| AreaAsset::new(asset, sound_id)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SlotState {
    last_playing: u64,
    voice: Option<VoiceId>,
}

impl SlotState {
    fn new(now: u64) -> Self {
        Self {
            last_playing: now,
            voice: None,
        }
    }

    fn observe(&mut self, mixer: &Mixer) {
        if self.voice.is_some_and(|voice| mixer.is_playing(voice)) {
            self.last_playing = mixer.frame();
        } else {
            self.voice = None;
        }
    }

    fn play_if_due(
        &mut self,
        slot: Option<&Slot>,
        playback: &mut ZonePlayback<'_>,
        target: VoiceTarget,
        fade: Duration,
    ) -> io::Result<()> {
        let now = playback.mixer.frame();
        if let Some(slot) = slot
            && self.voice.is_none()
            && now.saturating_sub(self.last_playing) >= slot.interval_frames
        {
            self.voice = slot.asset.play(playback, target, Group::Ambience, 1.0, fade)?;
            if self.voice.is_some() {
                self.last_playing = now;
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
struct LoadedSet {
    index: u16,
    loops: [SlotState; 4],
    points: [SlotState; 4],
    music: Option<PlayingVoice>,
}

impl LoadedSet {
    fn new(index: u16, now: u64) -> Self {
        Self {
            index,
            loops: [SlotState::new(now); 4],
            points: [SlotState::new(now); 4],
            music: None,
        }
    }

    fn stop(mut self, mixer: &mut Mixer) {
        for slot in self.loops.iter().chain(&self.points) {
            if let Some(voice) = slot.voice {
                mixer.stop(voice, Duration::ZERO);
            }
        }
        if let Some(voice) = &mut self.music {
            voice.fade_out(mixer, Duration::ZERO);
        }
    }

    fn observe(&mut self, mixer: &Mixer) {
        for slot in self.loops.iter_mut().chain(&mut self.points) {
            slot.observe(mixer);
        }
    }

    fn process(&mut self, set: &Set, playback: &mut ZonePlayback<'_>, slots: u64) -> io::Result<()> {
        let mut result = Ok(());
        for ((state, slot), id) in self.loops.iter_mut().zip(&set.loops).zip(slots..) {
            let target = VoiceTarget::Stream { slot: id };
            result = result.and(state.play_if_due(slot.as_ref(), playback, target, FADE_IN));
        }
        for (state, slot) in self.points.iter_mut().zip(&set.points) {
            result = result.and(state.play_if_due(
                slot.as_ref(),
                playback,
                VoiceTarget::UiOneShot,
                Duration::ZERO,
            ));
        }
        result
    }
}

/// Sound areas prepared from a parsed zone. Transfer this state to
/// [`ZoneAudio::enter_zone`](super::music::ZoneAudio::enter_zone) before playback.
#[derive(Debug, Default)]
pub struct SoundAreas {
    areas: Vec<SoundArea>,
    sets: Vec<Set>,
    current: Option<usize>,
    loaded: Option<LoadedSet>,
}

impl SoundAreas {
    /// The resolver supplies sound-table IDs for capture. Asset-only sounds use ID zero in the
    /// probe. Playback always resolves SOND's asset names through the asset provider.
    pub fn from_zone(zone: &Zone, mut sound_id: impl FnMut(&str) -> Option<u32>) -> Self {
        Self {
            areas: zone.sound_areas.clone(),
            sets: zone
                .sound_sets
                .iter()
                .map(|set| Set::new(set, &mut sound_id))
                .collect(),
            ..Self::default()
        }
    }

    pub(super) fn was_outside(&self) -> bool {
        self.current.is_none()
    }

    pub(super) fn contains_music(&self) -> bool {
        self.current
            .and_then(|index| self.areas.get(index))
            .and_then(|area| self.sets.get(usize::from(area.set)))
            .is_some_and(|set| set.music.is_some())
    }

    pub(super) fn music_is_playing(&self, mixer: &Mixer) -> bool {
        self.loaded
            .as_ref()
            .and_then(|set| set.music.as_ref())
            .is_some_and(|music| music.is_playing(mixer))
    }

    pub(super) fn fade_music(&mut self, mixer: &mut Mixer, fade: Duration) -> bool {
        self.loaded
            .as_mut()
            .and_then(|set| set.music.as_mut())
            .is_some_and(|music| music.fade_out(mixer, fade))
    }

    pub(super) fn start_music(&mut self, playback: &mut ZonePlayback<'_>, slots: u64) -> io::Result<()> {
        let Some(loaded) = &mut self.loaded else {
            return Ok(());
        };
        let Some(music) = self
            .sets
            .get(usize::from(loaded.index))
            .and_then(|set| set.music.as_ref())
        else {
            return Ok(());
        };
        let target = VoiceTarget::Stream {
            slot: slots + LOOP_SLOTS,
        };
        loaded.music = music
            .play(playback, target, Group::Music, AREA_MUSIC_GAIN, FADE_IN)?
            .map(PlayingVoice::new);
        Ok(())
    }

    pub(super) fn stop_all(&mut self, mixer: &mut Mixer) {
        if let Some(loaded) = self.loaded.take() {
            loaded.stop(mixer);
        }
        self.current = None;
    }

    /// Observe running sounds even during an exit. Once outside, they finish without retriggering.
    /// The bool reports whether this frame processed the currently selected area's slots.
    pub(super) fn update(
        &mut self,
        playback: &mut ZonePlayback<'_>,
        [x, _, z]: [f32; 3],
        slots: u64,
    ) -> (bool, io::Result<()>) {
        let position = [x.trunc(), z.trunc()];
        if let Some(loaded) = &mut self.loaded {
            loaded.observe(playback.mixer);
            if self
                .current
                .and_then(|index| self.areas.get(index))
                .is_some_and(|area| contains(area.rect, position))
                && let Some(set) = self.sets.get(usize::from(loaded.index))
            {
                return (true, loaded.process(set, playback, slots));
            }
        }

        let next = self
            .areas
            .iter()
            .enumerate()
            .rev()
            .find(|(_, area)| contains(area.rect, position));
        self.current = next.map(|(index, _)| index);
        if let Some((_, area)) = next
            && self.loaded.as_ref().is_none_or(|loaded| loaded.index != area.set)
        {
            let set = area.set;
            if let Some(old) = self.loaded.take() {
                old.stop(playback.mixer);
            }
            self.loaded = Some(LoadedSet::new(set, playback.mixer.frame()));
        }
        (false, Ok(()))
    }
}

fn contains(rect: Rect, [x, z]: [f32; 2]) -> bool {
    let [min_x, min_z] = rect.min;
    let [max_x, max_z] = rect.max;
    x >= min_x && x < max_x && z >= min_z && z < max_z
}
