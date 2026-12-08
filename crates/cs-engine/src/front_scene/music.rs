//! The session-owned front music stream (GST-082, AUD-050).

use std::{sync::Arc, time::Duration};

use cs_audio::{
    decode::StreamDecoder,
    mixer::{Group, Mixer, Play, VoiceId, VoiceTarget},
};
use cs_pack_core::{AssetId, AssetKind, Resolver};
use cs_profile::{Profile, engine::audio};

use crate::assets::{PrerequisiteMissing, Result};

/// Keep one instance across front-screen changes, on the same mixer.
#[derive(Debug)]
pub struct FrontMusic {
    stream_slot: u64,
    playing: Option<(AssetId, VoiceId)>,
}

impl FrontMusic {
    /// The host supplies a stream slot reserved for the front music.
    pub fn new(stream_slot: u64) -> Self {
        Self {
            stream_slot,
            playing: None,
        }
    }

    /// Enter the front end or character select. A return from the world always seeks to zero.
    pub fn enter(
        &mut self,
        mixer: &mut Mixer,
        resolver: &Resolver,
        profile: &Profile,
        from_world: bool,
    ) -> Result<()> {
        let Some(asset) = audio::front_music(profile).filter(|_| mixer.settings().music) else {
            self.stop(mixer);
            return Ok(());
        };
        if !from_world
            && self
                .playing
                .as_ref()
                .is_some_and(|(playing, voice)| playing.as_str() == asset && mixer.is_playing(*voice))
        {
            return Ok(());
        }
        let id = asset.parse()?;
        let kind = resolver
            .get(&id)
            .ok_or_else(|| PrerequisiteMissing(id.to_string()))?
            .entry()
            .kind;
        if !matches!(kind, AssetKind::Sound | AssetKind::Music) {
            return Err(format!("{id} is {kind}, expected sound or music").into());
        }
        let source = StreamDecoder::new(Arc::from(resolver.read(&id)?))?;
        self.stop(mixer);
        let mut play = Play::new(
            0,
            VoiceTarget::Stream {
                slot: self.stream_slot,
            },
            Group::Music,
        );
        play.looping = Some(true);
        self.playing = mixer
            .play_stream(play, Box::new(source))?
            .map(|voice| (id, voice));
        Ok(())
    }

    pub fn stop(&mut self, mixer: &mut Mixer) {
        if let Some((_, voice)) = self.playing.take() {
            mixer.stop(voice, Duration::ZERO);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_audio::mixer::{Config, Settings};
    use cs_pack_core::Limits;
    use cs_profile::engine::front::FRONT_FILE;
    use std::fs;

    #[test]
    fn t_gst_040_front_music_streams_both_audio_asset_kinds() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        fs::create_dir_all(root.join("profile/front")).unwrap();
        fs::write(
            root.join("package.toml"),
            "name='fixture'\nversion='1.0.0'\n[kinds]\nraw=['misc/**']\n",
        )
        .unwrap();
        fs::write(
            root.join("profile/profile.toml"),
            "name='fixture'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['front']\n",
        )
        .unwrap();
        let audio = include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac");
        for (prefix, kind) in [("music", AssetKind::Music), ("sound", AssetKind::Sound)] {
            let id = format!("{prefix}/tone.flac");
            fs::create_dir_all(root.join(prefix)).unwrap();
            fs::write(root.join(&id), audio).unwrap();
            fs::write(root.join(FRONT_FILE), format!("music = {id:?}\n")).unwrap();
            let resolver = cs_pack::load_folder(
                root,
                None,
                &Limits::default(),
                &crate::assets::supported_formats(),
            )
            .unwrap();
            assert_eq!(resolver.get(&id.parse().unwrap()).unwrap().entry().kind, kind);
            let profile = crate::assets::RuntimeProfile::load(&resolver, &[]).unwrap();
            let mut music = FrontMusic::new(1);
            let mut mixer = Mixer::new(
                Config::default(),
                Settings {
                    effects: false,
                    ..Settings::default()
                },
            )
            .unwrap();
            music
                .enter(&mut mixer, &resolver, &profile.profile, false)
                .unwrap();
            assert_eq!(mixer.voice_counts(), (1, 0));
            let initial_voice = music.playing.as_ref().unwrap().1;
            let mut intro = [[0.0; 2]; 256];
            mixer.render(&mut intro);
            assert!(intro.iter().flatten().any(|sample| *sample != 0.0));
            music
                .enter(&mut mixer, &resolver, &profile.profile, false)
                .unwrap();
            assert_eq!(music.playing.as_ref().unwrap().1, initial_voice);
            music
                .enter(&mut mixer, &resolver, &profile.profile, true)
                .unwrap();
            assert!(!mixer.is_playing(initial_voice));
            assert_eq!(mixer.voice_counts(), (1, 0));
            let mut restarted = [[0.0; 2]; 256];
            mixer.render(&mut restarted);
            assert_eq!(restarted, intro);
            music.stop(&mut mixer);
            assert_eq!(mixer.voice_counts(), (0, 0));
        }

        fs::create_dir_all(root.join("misc")).unwrap();
        fs::write(root.join("misc/raw"), [0]).unwrap();
        fs::write(root.join(FRONT_FILE), "music='misc/raw'\n").unwrap();
        let resolver = cs_pack::load_folder(
            root,
            None,
            &Limits::default(),
            &crate::assets::supported_formats(),
        )
        .unwrap();
        let error = crate::assets::RuntimeProfile::load(&resolver, &[])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(FRONT_FILE) && error.contains("expected sound or music asset, found raw"),
            "{error}"
        );
    }
}
