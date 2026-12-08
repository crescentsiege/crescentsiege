//! Effect, weather and bird sounds (AUD-040 to AUD-042).

use std::{io, time::Duration};

use crate::mixer::{Group, Mixer, Play, VoiceId, VoiceTarget};

use super::events::SoundPlayback;

/// Dispatch the sound ID and world position from an FXR-099 request. Camera distance is a strict
/// start test. Once started, the voice uses the normal listener-relative attenuation and pan.
pub fn effect(
    playback: &mut SoundPlayback<'_>,
    sound_id: u32,
    position: [f32; 3],
    camera_eye: [f32; 3],
) -> io::Result<Option<VoiceId>> {
    let [x, y, z] = position.map(f64::from);
    let [cx, cy, cz] = camera_eye.map(f64::from);
    let distance = (x - cx).hypot(y - cy).hypot(z - cz);
    if distance < f64::from(playback.mixer.settings().effect_distance) {
        playback.effect_clip(sound_id, position)
    } else {
        Ok(None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherKind {
    Rain,
    Snow,
}

#[derive(Debug)]
struct WeatherLoop {
    sound_id: u32,
    slot: u64,
    voice: Option<VoiceId>,
}

/// The rain and snow streams. Feed the environment's weather sound events in order. On a weather
/// change it emits stops for the outgoing loops. Clear weather emits stops for both active loops.
#[derive(Debug)]
pub struct WeatherSounds {
    rain: WeatherLoop,
    snow: WeatherLoop,
}

impl WeatherSounds {
    /// Use `audio.rain_sound` and `audio.wind_sound`. Reserve two distinct mixer stream slots for
    /// the lifetime of this world's weather audio, separate from music and sound-area slots.
    pub fn new(rain_sound: u32, wind_sound: u32, [rain_slot, snow_slot]: [u64; 2]) -> Self {
        Self {
            rain: WeatherLoop {
                sound_id: rain_sound,
                slot: rain_slot,
                voice: None,
            },
            snow: WeatherLoop {
                sound_id: wind_sound,
                slot: snow_slot,
                voice: None,
            },
        }
    }

    /// Start the stream at the environment event's volume (0.7 × intensity) with a two-second fade.
    pub fn start(
        &mut self,
        playback: &mut SoundPlayback<'_>,
        kind: WeatherKind,
        volume: f64,
    ) -> io::Result<Option<VoiceId>> {
        let weather = self.weather_loop(kind);
        let mut play = Play::new(
            weather.sound_id,
            VoiceTarget::Stream { slot: weather.slot },
            Group::Ambience,
        );
        play.gain = volume as f32;
        play.fade_in = Duration::from_secs(2);
        let voice = playback.stream(play)?;
        if let Some(voice) = voice {
            weather.voice = Some(voice);
        }
        Ok(voice)
    }

    /// Fade an outgoing loop over five seconds. Repeated stops leave the existing fade alone.
    pub fn stop(&mut self, playback: &mut SoundPlayback<'_>, kind: WeatherKind) {
        if let Some(voice) = self.weather_loop(kind).voice.take() {
            playback.mixer.stop(voice, Duration::from_secs(5));
        }
    }

    /// Stop both loops at once, for example when the player leaves the world.
    pub fn stop_all(&mut self, mixer: &mut Mixer) {
        for weather in [&mut self.rain, &mut self.snow] {
            if let Some(voice) = weather.voice.take() {
                mixer.stop(voice, Duration::ZERO);
            }
        }
    }

    fn weather_loop(&mut self, kind: WeatherKind) -> &mut WeatherLoop {
        match kind {
            WeatherKind::Rain => &mut self.rain,
            WeatherKind::Snow => &mut self.snow,
        }
    }
}

/// Per-bird sound timers in zone bird order. Recreate them whenever a new bird list is loaded.
#[derive(Debug)]
pub struct BirdSounds {
    sound_id: u32,
    timers: Vec<f64>,
}

impl BirdSounds {
    /// Use `audio.bird_sound` and the length of the zone's bird list.
    pub fn new(sound_id: u32, count: usize) -> Self {
        Self {
            sound_id,
            timers: vec![0.0; count],
        }
    }

    /// Advance by one update, with current positions in the original zone bird order. Feed a raw
    /// PCG32 word from ENG-100's bird stream (2⁶³ + 5) on each draw, as used for bird presentation.
    pub fn advance(
        &mut self,
        playback: &mut SoundPlayback<'_>,
        elapsed: f64,
        positions: &[[f32; 3]],
        next_bird_word: &mut impl FnMut() -> u32,
    ) -> io::Result<()> {
        if !elapsed.is_finite() || elapsed < 0.0 || positions.len() != self.timers.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid bird sound update",
            ));
        }
        let mut result = Ok(());
        for (timer, &position) in self.timers.iter_mut().zip(positions) {
            *timer += elapsed;
            if *timer > 30.0 {
                let delay = ((u64::from(next_bird_word()) * 20) >> 32) as u32;
                *timer = -f64::from(delay);
                let mut play = Play::new(self.sound_id, VoiceTarget::OneShot, Group::Effects);
                play.position = Some(position);
                result = result.and(playback.clip(play).map(|_| ()));
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        VoiceKind,
        game::{
            events::tests::{Assets, mixer, render, sound_table},
            log::SoundProbe,
        },
        listener::{Attenuation, Listener},
        mixer::{Config, Mixer, SAMPLE_RATE, Settings},
        output::NullOutput,
    };

    #[test]
    fn aud_040_uses_camera_for_admission_and_restarts_aliased_effect_assets() {
        let table = sound_table(&[(1, "effect", 0), (2, "effect", 0)]);
        let mut mixer = mixer();
        mixer.set_settings(Settings {
            effect_distance: 20,
            ..Settings::default()
        });
        let mut assets = Assets;
        let mut probe = SoundProbe::new(mixer.frame());
        let listener = Listener::default();
        let curve = Attenuation::default();
        let left = [1.0, 0.0, 0.0];
        let right = [-2.0, 0.0, 0.0];
        let mut playback =
            SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
        assert_eq!(effect(&mut playback, 1, left, [1.0, 20.0, 0.0]).unwrap(), None);
        assert_eq!(
            effect(&mut playback, 1, left, [f32::NAN, 0.0, 0.0]).unwrap(),
            None
        );
        assert_eq!(effect(&mut playback, 0, left, left).unwrap(), None);
        let voice = effect(&mut playback, 1, left, [1.0, 19.0, 0.0]).unwrap().unwrap();
        assert_eq!(render::<1>(&mut mixer), [[0.25, 0.0]]);
        let mut playback =
            SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
        assert_eq!(effect(&mut playback, 2, right, right).unwrap(), Some(voice));
        assert_eq!(render::<1>(&mut mixer), [[0.0, 0.125]]);
        let mut playback =
            SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
        let distant = [80.0, 0.0, 0.0];
        assert_eq!(effect(&mut playback, 1, distant, distant).unwrap(), Some(voice));
        assert_eq!(render::<1>(&mut mixer), [[0.0; 2]]);
        assert_eq!(
            probe
                .records()
                .iter()
                .map(|record| (record.sound_id, record.gain, record.pan))
                .collect::<Vec<_>>(),
            [(1, 1.0, -1.0), (2, 0.5, 1.0), (1, 0.0, -1.0)]
        );
    }

    #[test]
    fn aud_041_weather_streams_loop_and_crossfade_on_environment_events() {
        let table = sound_table(&[(1, "rain", 0), (2, "snow", 0)]);
        let mut mixer = Mixer::new(
            Config::default(),
            Settings {
                ambience_volume: 0.5,
                ..Settings::default()
            },
        )
        .unwrap();
        let mut assets = Assets;
        let mut weather = WeatherSounds::new(1, 2, [1, 2]);
        let mut probe = SoundProbe::new(mixer.frame());
        let listener = Listener::default();
        let curve = Attenuation::default();
        let second = u64::from(SAMPLE_RATE);
        let mut playback =
            SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
        let rain = weather
            .start(&mut playback, WeatherKind::Rain, 0.7 * 0.5)
            .unwrap()
            .unwrap();
        assert_eq!(render::<1>(&mut mixer), [[0.0; 2]]);
        NullOutput.advance(&mut mixer, second - 1);
        close(render::<1>(&mut mixer)[0], 0.125 * 0.35 * 0.5);
        NullOutput.advance(&mut mixer, second - 1);

        let mut playback =
            SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(&mut probe, listener, curve);
        weather.stop(&mut playback, WeatherKind::Rain);
        let snow = weather
            .start(&mut playback, WeatherKind::Snow, 0.7)
            .unwrap()
            .unwrap();
        close(render::<1>(&mut mixer)[0], 0.125 * 0.35);
        NullOutput.advance(&mut mixer, second - 1);
        close(render::<1>(&mut mixer)[0], 0.125 * (0.35 * 0.8 + 0.7 * 0.5));
        NullOutput.advance(&mut mixer, second - 1);

        let mut playback = SoundPlayback::new(&mut mixer, &table, &mut assets);
        weather.stop(&mut playback, WeatherKind::Rain);
        weather.stop(&mut playback, WeatherKind::Snow);
        close(render::<1>(&mut mixer)[0], 0.125 * (0.35 * 0.6 + 0.7));
        NullOutput.advance(&mut mixer, second * 3 - 1);
        assert!(!mixer.is_playing(rain));
        assert!(mixer.is_playing(snow));
        close(render::<1>(&mut mixer)[0], 0.125 * 0.7 * 0.4);
        NullOutput.advance(&mut mixer, second * 2 - 1);
        assert!(!mixer.is_playing(snow));
        assert_eq!(render::<1>(&mut mixer), [[0.0; 2]]);
        assert_eq!(
            probe
                .records()
                .iter()
                .map(|entry| (entry.time, entry.sound_id, entry.gain))
                .collect::<Vec<_>>(),
            [(0.0, 1, 0.35), (2.0, 2, 0.7)]
        );
        for entry in probe.records() {
            assert_eq!(
                (entry.voice_kind, entry.position, entry.pan),
                (VoiceKind::Stream, None, 0.0)
            );
        }
    }

    #[test]
    fn aud_042_birds_reset_individual_timers_after_strict_threshold() {
        let table = sound_table(&[(1, "bird", 0)]);
        let mut mixer = mixer();
        let mut assets = Assets;
        let mut birds = BirdSounds::new(1, 2);
        let mut probe = SoundProbe::new(mixer.frame());
        let mut words = [0, u32::MAX, 0, u32::MAX].into_iter();
        let mut next = || words.next().unwrap();
        let initial = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]];
        let moved = [[2.0, 0.0, 0.0], [-2.0, 0.0, 0.0]];
        for (elapsed, positions, expected) in [
            (30.0, initial, [0.0; 2]),
            (1.0, initial, [0.25; 2]),
            (30.0, moved, [0.0; 2]),
            (1.0, moved, [0.125, 0.0]),
            (18.0, moved, [0.0; 2]),
            (1.0, moved, [0.0, 0.125]),
        ] {
            let mut playback = SoundPlayback::new(&mut mixer, &table, &mut assets).with_probe(
                &mut probe,
                Listener::default(),
                Attenuation::default(),
            );
            birds
                .advance(&mut playback, elapsed, &positions, &mut next)
                .unwrap();
            assert_eq!(render::<3>(&mut mixer)[0], expected);
        }
        assert_eq!(words.next(), None);
        assert_eq!(
            probe
                .records()
                .iter()
                .map(|entry| entry.position)
                .collect::<Vec<_>>(),
            initial.into_iter().chain(moved).map(Some).collect::<Vec<_>>()
        );
    }

    fn close(actual: [f32; 2], expected: f32) {
        for sample in actual {
            assert!((sample - expected).abs() < 1e-6, "{sample} != {expected}");
        }
    }
}
