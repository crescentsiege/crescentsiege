//! Splash and front-end music streams (AUD-050, GST-033).

use std::{io, time::Duration};

use crate::{
    game::events::SoundAssets,
    mixer::{Group, Mixer, Play, VoiceId, VoiceTarget},
};

/// The logo and front-end music have independent stream slots.
#[derive(Debug, Default)]
pub struct FrontAudio {
    logo: Option<VoiceId>,
    music: Option<VoiceId>,
}

impl FrontAudio {
    pub fn start_logo(
        &mut self,
        mixer: &mut Mixer,
        assets: &mut (impl SoundAssets + ?Sized),
        asset: &str,
    ) -> io::Result<()> {
        self.stop_logo(mixer, Duration::ZERO);
        self.logo = play(mixer, assets, asset, u64::MAX, Group::Effects, false)?;
        Ok(())
    }

    pub fn stop_logo(&mut self, mixer: &mut Mixer, fade: Duration) {
        if fade.is_zero() {
            if let Some(id) = self.logo.take() {
                mixer.stop(id, fade);
            }
        } else if let Some(id) = self.logo {
            mixer.stop(id, fade);
        }
    }

    /// Re-entering login leaves the playing track at its current sample.
    pub fn start_music(
        &mut self,
        mixer: &mut Mixer,
        assets: &mut (impl SoundAssets + ?Sized),
        asset: &str,
    ) -> io::Result<()> {
        if !self.music_playing(mixer) {
            self.music = play(mixer, assets, asset, u64::MAX - 1, Group::Music, true)?;
        }
        Ok(())
    }

    pub fn music_playing(&self, mixer: &Mixer) -> bool {
        self.music.is_some_and(|id| mixer.is_playing(id))
    }

    pub fn stop_music(&mut self, mixer: &mut Mixer) {
        if let Some(id) = self.music.take() {
            mixer.stop(id, Duration::ZERO);
        }
    }
}

fn play(
    mixer: &mut Mixer,
    assets: &mut (impl SoundAssets + ?Sized),
    asset: &str,
    slot: u64,
    group: Group,
    looping: bool,
) -> io::Result<Option<VoiceId>> {
    let mut play = Play::new(0, VoiceTarget::Stream { slot }, group);
    play.looping = Some(looping);
    let stream = assets.stream(asset, play.loops())?;
    mixer.play_stream_load(play, stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PcmSource,
        game::events::tests::{mixer, render},
        mixer::{ClipLoad, SAMPLE_RATE, StreamLoad, tests::Pcm},
        output::NullOutput,
    };

    struct FixtureAssets;

    impl SoundAssets for FixtureAssets {
        fn clip(&mut self, _asset: &str) -> io::Result<ClipLoad> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        fn stream(&mut self, asset: &str, _looping: bool) -> io::Result<StreamLoad> {
            let samples = if asset == "logo" {
                vec![0.25; SAMPLE_RATE as usize * 6]
            } else {
                vec![0.125, 0.25, 0.375]
            };
            let source: Box<dyn PcmSource> = Box::new(Pcm::new(samples));
            Ok(source.into())
        }
    }

    #[test]
    fn t_gst_04_logo_fades_and_front_music_loops_without_a_restart() {
        let mut mixer = mixer();
        let mut audio = FrontAudio::default();
        let mut assets = FixtureAssets;
        audio.start_logo(&mut mixer, &mut assets, "logo").unwrap();
        assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
        audio.stop_logo(&mut mixer, Duration::from_secs(4));
        NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) * 2);
        assert_eq!(render::<1>(&mut mixer), [[0.125; 2]]);
        NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) * 2);
        assert_eq!(render::<1>(&mut mixer), [[0.0; 2]]);

        audio.start_logo(&mut mixer, &mut assets, "logo").unwrap();
        audio.stop_logo(&mut mixer, Duration::ZERO);
        audio.start_music(&mut mixer, &mut assets, "music").unwrap();
        assert_eq!(render::<2>(&mut mixer), [[0.125; 2], [0.25; 2]]);
        audio.start_music(&mut mixer, &mut assets, "music").unwrap();
        assert_eq!(render::<3>(&mut mixer), [[0.375; 2], [0.125; 2], [0.25; 2]]);
        audio.stop_music(&mut mixer);
        assert_eq!(render::<1>(&mut mixer), [[0.0; 2]]);
    }
}
