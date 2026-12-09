//! Profile-driven splash playback and capture state (GST-030 to GST-034, REF-014).

use std::{io, sync::Arc, time::Duration};

use cs_audio::game::events::{DecodedAssets, SoundAssets};
use cs_engine::{
    assets::manager::AssetManager,
    sounds::{PooledSounds, ReadSound},
    tasks::TaskSender,
};
use cs_profile::{
    ProfileSource, SourceError,
    engine::{audio, front::SPLASH_FILE},
};
use cs_ui::{
    NodeId, UiBehaviour,
    draw::UiDrawList,
    input::{ButtonState, InputEvent},
    windows::WindowId,
};

use crate::front::{FrontRuntime, Screen, roles::FrontContent};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplashDisplay {
    /// Splash groups in capture metadata are numbered starting at one (REF-014).
    pub group: usize,
    pub opacity: f64,
}

#[derive(Default)]
pub(in crate::front) struct Splash {
    window: Option<WindowId>,
    groups: Vec<Group>,
    display: Option<SplashDisplay>,
    override_display: Option<SplashDisplay>,
    backdrop: u32,
    first_tick: Option<f64>,
    pub(in crate::front) logo: Option<String>,
    logo_delay: f64,
    logo_fade: Option<(f64, Duration)>,
    logo_started: bool,
    logo_faded: bool,
}

struct Group {
    node: Option<NodeId>,
    start: f64,
    fade_in: f64,
    hold: f64,
    fade_out: f64,
}

pub(in crate::front) fn mouse_pressed(events: &[InputEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            InputEvent::MouseButton {
                state: ButtonState::Pressed,
                synthetic: false,
                ..
            }
        )
    })
}

fn seconds(value: &toml::Value) -> Option<f64> {
    value.as_float().or_else(|| value.as_integer().map(|n| n as f64))
}

fn number(row: &toml::Value, key: &str) -> f64 {
    row.get(key).and_then(seconds).unwrap_or_default()
}

/// Reads the splash sound and front-end music at start-up, for a host without the asset manager. A host that
/// installs the manager and the pool drops these copies: its streams are the manager's entries (Q-1656).
pub(in crate::front) fn load_front_audio(
    content: &mut FrontContent,
    source: &dyn ProfileSource,
) -> Result<(), SourceError> {
    let logo = content
        .profile
        .structured_file(SPLASH_FILE)
        .and_then(|doc| doc.get("sound")?.as_str());
    for id in [logo, audio::front_music(&content.profile)].into_iter().flatten() {
        match source.read(id, cs_formats::audio::MAX_FILE_BYTES) {
            Ok(bytes) => {
                content.front_audio.insert(id.to_owned(), Arc::from(bytes));
            }
            Err(SourceError::NotFound(_)) => tracing::warn!(asset = id, "front-end audio unavailable"),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The provider for a front-end stream, `id`. With the client's pool and asset manager the stream is a `high`
/// streamed entry of the manager, charged to `stream` and held by its voice, whose open runs from the F3 that readies
/// it (ENG-050, ENG-060, ENG-067, Q-1656). Otherwise its bytes were read at start-up: with the pool alone its decoder
/// is set up and decodes ahead there (ENG-041, ENG-042, AUD-003); without one the mixer decodes it as it renders.
fn front_streams(
    content: &FrontContent,
    managed: Option<(&TaskSender, &AssetManager)>,
    tasks: Option<&TaskSender>,
    id: &str,
) -> Box<dyn SoundAssets> {
    if let Some((tasks, assets)) = managed {
        let elsewhere: ReadSound = Arc::new(|asset: &str| {
            Err(io::Error::other(format!(
                "{asset}: a managed stream reads through the asset manager"
            )))
        });
        return Box::new(PooledSounds::new(tasks.clone(), elsewhere).managed(assets.clone()));
    }
    let bytes = content.front_audio.get(id).cloned();
    let id = id.to_owned();
    let read = move |asset: &str| {
        bytes
            .clone()
            .filter(|_| asset == id)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    };
    match tasks {
        Some(tasks) => Box::new(PooledSounds::new(tasks.clone(), Arc::new(read))),
        None => Box::new(DecodedAssets::new(read)),
    }
}

impl FrontRuntime {
    pub fn splash_display(&self) -> Option<SplashDisplay> {
        (self.screen == Screen::Splash)
            .then_some(self.splash.display)
            .flatten()
    }

    /// Hold the visual state for a reference capture. The capture group index is one-based.
    pub fn set_splash_override(&mut self, display: Option<SplashDisplay>) {
        self.splash.override_display = display;
    }

    /// Screen clear colour in ARGB, for the host's render pass.
    pub fn backdrop(&self) -> u32 {
        if self.screen == Screen::Splash {
            self.splash.backdrop
        } else {
            0xff00_0000
        }
    }

    pub(in crate::front) fn enter_splash(&mut self) {
        let Some(doc) = self.content.profile.structured_file(SPLASH_FILE) else {
            self.request_screen(Screen::Login);
            return;
        };
        let name = doc
            .get("window")
            .and_then(toml::Value::as_str)
            .unwrap_or("splash")
            .to_owned();
        let mut start = 0.0;
        let mut paths = Vec::new();
        let groups: Vec<_> = doc
            .get("groups")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .map(|row| {
                paths.push(
                    row.get("id")
                        .and_then(toml::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                );
                let group = Group {
                    node: None,
                    start,
                    fade_in: number(row, "fade_in"),
                    hold: number(row, "hold"),
                    fade_out: number(row, "fade_out"),
                };
                start = group.end();
                group
            })
            .collect();
        let logo_fade = doc
            .get("sound_fade_group")
            .and_then(|index| groups.get(usize::try_from(index.as_integer()?).ok()?))
            .map(|group| {
                let seconds = doc.get("sound_fade").and_then(seconds).unwrap_or(4.0);
                (
                    group.start,
                    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX),
                )
            });
        self.splash = Splash {
            groups,
            override_display: self.splash.override_display,
            backdrop: doc
                .get("backdrop")
                .and_then(toml::Value::as_integer)
                .map_or(0xff00_0000, |n| n as u32),
            logo: doc.get("sound").and_then(toml::Value::as_str).map(str::to_owned),
            logo_delay: doc.get("sound_delay").and_then(seconds).unwrap_or(1.0),
            logo_fade,
            ..Splash::default()
        };
        if let Some(id) = self.open_window(&name, false, false) {
            self.ui.windows.focus(id);
            self.splash.window = Some(id);
            if let Some(window) = self.ui.windows.window(id) {
                for (group, path) in self.splash.groups.iter_mut().zip(paths) {
                    group.node = window.tree.find(path.split('/'));
                }
            }
        }
        self.show_splash(None);
    }

    pub(in crate::front) fn tick_splash(&mut self) {
        let elapsed = self.time.now - *self.splash.first_tick.get_or_insert(self.time.now);
        self.tick_logo(elapsed);
        if let Some(display) = self.splash.override_display {
            self.show_splash(Some(display));
            return;
        }
        let display = self.splash.groups.iter().enumerate().find_map(|(i, group)| {
            (elapsed < group.end()).then(|| SplashDisplay {
                group: i + 1,
                opacity: group.opacity(elapsed),
            })
        });
        self.show_splash(display);
        // In a fixed run the next F1 can enter login as soon as the splash ends.
        let end = self.splash.groups.last().map_or(0.0, Group::end);
        if display.is_none() || (self.time.fixed && elapsed + f64::from(self.time.dt) >= end) {
            self.request_screen(Screen::Login);
        }
    }

    fn show_splash(&mut self, display: Option<SplashDisplay>) {
        self.splash.display = display;
        let Some(tree) = self
            .splash
            .window
            .and_then(|id| self.ui.windows.window_mut(id))
            .map(|window| &mut window.tree)
        else {
            return;
        };
        let active = display
            .and_then(|display| self.splash.groups.get(display.group.checked_sub(1)?))
            .and_then(|group| group.node);
        let ancestry = std::iter::successors(active, |&id| tree.node(id)?.parent()).collect::<Vec<_>>();
        let children = tree
            .root()
            .and_then(|root| tree.node(root))
            .map_or_else(Vec::new, |node| node.children().to_vec());
        for id in children
            .into_iter()
            .chain(self.splash.groups.iter().filter_map(|group| group.node))
        {
            tree.set_hidden(id, !ancestry.contains(&id));
        }
    }

    fn tick_logo(&mut self, elapsed: f64) {
        if !self.splash.logo_started && elapsed >= self.splash.logo_delay {
            self.splash.logo_started = true;
            if let Some(id) = self.splash.logo.as_deref() {
                let mut assets = front_streams(
                    &self.content,
                    self.managed_sounds(),
                    self.sound_tasks.as_ref(),
                    id,
                );
                if let Err(error) = self
                    .front_audio
                    .start_logo(&mut self.audio.mixer, assets.as_mut(), id)
                {
                    tracing::warn!(asset = id, %error, "could not play splash sound");
                }
            }
        }
        if self.splash.logo_started
            && !self.splash.logo_faded
            && let Some((at, duration)) = self.splash.logo_fade
            && elapsed >= at
        {
            self.splash.logo_faded = true;
            self.front_audio.stop_logo(&mut self.audio.mixer, duration);
        }
    }

    pub(in crate::front) fn apply_profile_audio(&mut self) {
        let profile = &self.content.profile;
        let mut settings = self.audio.mixer.settings();
        settings.music = profile.bool(audio::MUSIC).unwrap_or(settings.music);
        settings.effects = profile.bool(audio::EFFECTS).unwrap_or(settings.effects);
        for (key, volume) in [
            (audio::MASTER_VOLUME, &mut settings.master_volume),
            (audio::MUSIC_VOLUME, &mut settings.music_volume),
            (audio::EFFECTS_VOLUME, &mut settings.effects_volume),
        ] {
            if let Some(value) = profile.float(key) {
                *volume = value as f32;
            }
        }
        self.audio.mixer.set_settings(settings);
    }

    /// Starts the front-end music unless it plays. With the asset manager the front-end set holds its entry from
    /// now until the front end is left, whether or not its voice plays (ENG-063, ENG-067, Q-1656).
    pub(in crate::front) fn start_front_music(&mut self) {
        if let Some(id) = audio::front_music(&self.content.profile) {
            if let Some(assets) = self.managed_sounds().map(|(_, assets)| assets.clone())
                && self
                    .front_music_hold
                    .as_ref()
                    .is_none_or(|held| held.id().as_str() != id)
            {
                match cs_engine::sounds::hold_stream(&assets, id) {
                    Ok(handle) => self.front_music_hold = Some(handle),
                    Err(error) => tracing::warn!(asset = id, %error, "front-end music not held"),
                }
            }
            let mut assets = front_streams(
                &self.content,
                self.managed_sounds(),
                self.sound_tasks.as_ref(),
                id,
            );
            if let Err(error) = self
                .front_audio
                .start_music(&mut self.audio.mixer, assets.as_mut(), id)
            {
                tracing::warn!(asset = id, %error, "could not play front-end music");
            }
        }
    }

    pub(in crate::front) fn draw_splash(&mut self, list: &mut UiDrawList) {
        self.controls.begin_draw();
        if let Some(window) = self.splash.window.and_then(|id| self.ui.windows.window(id)) {
            let before = list.quads.len();
            self.controls.draw_tree(&window.tree, list);
            let opacity = self
                .splash
                .display
                .map_or(0.0, |display| display.opacity.clamp(0.0, 1.0));
            for quad in list.quads.iter_mut().skip(before) {
                let alpha = (f64::from(quad.colour >> 24) * opacity).round() as u32;
                quad.colour = (alpha << 24) | (quad.colour & 0x00ff_ffff);
            }
        }
        for message in self.ui.messages.visible() {
            self.controls.draw_tree(&message.tree, list);
        }
        self.ui.cursor.draw(list);
    }

    pub(in crate::front) fn skip_splash(&mut self, click: bool) -> bool {
        let skip = self
            .content
            .profile
            .structured_file(SPLASH_FILE)
            .and_then(|doc| doc.get("skip")?.as_str())
            .unwrap_or("key");
        if skip == "none" || (click && skip != "key_or_click") {
            return false;
        }
        self.request_screen(Screen::Login);
        true
    }
}

impl Group {
    fn end(&self) -> f64 {
        self.start + self.fade_in + self.hold + self.fade_out
    }

    fn opacity(&self, elapsed: f64) -> f64 {
        let t = (elapsed - self.start).max(0.0);
        if t < self.fade_in {
            t / self.fade_in
        } else if t < self.fade_in + self.hold {
            1.0
        } else if self.fade_out > 0.0 {
            (self.end() - elapsed) / self.fade_out
        } else {
            1.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front::{FrontOptions, stub::StubConfig};
    use cs_engine::{clock::FrameClock, frame::FrameLoop};
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };
    use cs_testdata::front::login;

    #[test]
    fn t_gst_04_logo_starts_at_one_second_and_fades_at_the_third_group() {
        let source = login::source(false, false)
            .unwrap()
            .with(SPLASH_FILE, login::SPLASH);
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let mut options = FrontOptions::default();
        options.startup.developer = true;
        let mut runtime = FrontRuntime::new(
            options,
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, &source),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        let mut frames = FrameLoop::new(
            FrameClock::new(Duration::from_millis(100), Some("0.033333333".parse().unwrap())),
            true,
        );
        frames.run(&mut runtime);
        frames.run(&mut runtime);
        assert_eq!(runtime.screen(), Screen::Splash);
        assert!(!runtime.splash.logo_started);
        let start = runtime.front_time().now;
        while !runtime.splash.logo_started {
            frames.run(&mut runtime);
            assert!(runtime.front_time().now - start <= 1.034);
        }
        assert!(runtime.front_time().now - start >= 1.0);
        while !runtime.splash.logo_faded {
            frames.run(&mut runtime);
            assert!(runtime.front_time().now - start <= 7.834);
        }
        assert_eq!(runtime.splash_display().unwrap().group, 3);
        assert_eq!(runtime.splash.logo_fade.unwrap().1, Duration::from_secs(4));
    }

    /// ENG-050, ENG-060, ENG-063, ENG-067, Q-1656: with the client's pool and asset manager installed, the splash
    /// sound and the front-end music are `high` streamed entries charged to `stream`, each opened from the F3 that
    /// readies it, and the copies read at start-up are dropped. The splash sound is held by its voice only; the
    /// front-end set also holds the music, which stays referenced after its voice stops until the front end is left
    /// for the loading screen.
    #[test]
    fn q1656_front_end_streams_are_high_entries_and_the_front_end_set_holds_the_music() {
        use cs_engine::{
            assets::manager::{AssetManager, AssetSource, AssetState, Budget, Failure, Reason, Resolved},
            tasks::{CompletionSource, PoolConfig, TaskClass, TaskPool},
        };
        use cs_pack_core::{AssetId, AssetKind};

        const LOGO: &str = "audio/logo.flac";
        const MUSIC: &str = "audio/music.flac";
        const TONE: &[u8] = include_bytes!("../../../../cs-audio/fuzz/corpus/decode/sine.flac");
        /// A release with the splash sound as a `sound` and the front-end music as `music`.
        struct Release;
        impl AssetSource for Release {
            fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
                let kind = match id.as_str() {
                    LOGO => AssetKind::Sound,
                    MUSIC => AssetKind::Music,
                    _ => return Err(Failure::new(Reason::Missing, id.as_str())),
                };
                Ok(Resolved {
                    kind: Some(kind),
                    size: Some(TONE.len() as u64),
                })
            }
            fn read_asset(&self, _: &AssetId, _: u64) -> Result<Vec<u8>, Failure> {
                Ok(TONE.to_vec())
            }
        }

        let source = login::source(false, false)
            .unwrap()
            .with(SPLASH_FILE, login::SPLASH);
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let mut options = FrontOptions::default();
        options.startup.developer = true;
        let mut runtime = FrontRuntime::new(
            options,
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, &source),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        assert_eq!(runtime.content.front_audio.len(), 2, "read at start-up");
        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        assets.set_source(Arc::new(Release) as Arc<dyn AssetSource>);
        runtime.install_sound_tasks(pool.sender());
        runtime.install_assets(assets.clone());
        assert!(
            runtime.content.front_audio.is_empty(),
            "the start-up copies are dropped"
        );
        let (logo, music): (AssetId, AssetId) = (LOGO.parse().unwrap(), MUSIC.parse().unwrap());
        // What the host does between frames: waits for the task described as `description`, handing the manager
        // its loads (refills and other tasks finishing meanwhile are passed over), and returns its class.
        let finish = |description: String| {
            loop {
                let completion = pool
                    .next_timeout(Duration::from_secs(30))
                    .unwrap_or_else(|| panic!("{description} never finished"));
                let found = (completion.description() == description).then(|| completion.class());
                assets.accept(completion);
                if let Some(class) = found {
                    break class;
                }
            }
        };
        let mut frames = FrameLoop::new(
            FrameClock::new(Duration::from_millis(100), Some("0.033333333".parse().unwrap())),
            true,
        );

        // The splash sound: a `high` streamed `sound` entry, opened from the F3 that readies it.
        while !runtime.splash.logo_started {
            frames.run(&mut runtime);
            assert!(runtime.front_time().now < 5.0, "the splash sound never started");
        }
        assert!(assets.contains_stream(&logo, AssetKind::Sound));
        assert_eq!(
            finish(format!("sound stream {LOGO}")),
            TaskClass::High,
            "ENG-067: `high`"
        );
        assert_eq!(
            runtime.mixer().opening(),
            1,
            "the splash sound waits for its open"
        );
        frames.run(&mut runtime);
        assert_eq!(finish(format!("stream {LOGO}")), TaskClass::High);
        let stats = assets.stats();
        assert_eq!(stats.entries(AssetKind::Sound, AssetState::Ready), 1);
        assert_eq!(stats.charge(Budget::Stream).charge, TONE.len() as u64);
        assert_eq!(
            stats.charge(Budget::Sound).charge,
            0,
            "ENG-060: a stream is charged to `stream`"
        );

        // The front-end music: a `high` streamed `music` entry, held by the front-end set as well as its voice.
        runtime.start_front_music();
        assert!(assets.contains_stream(&music, AssetKind::Music));
        assert_eq!(finish(format!("music stream {MUSIC}")), TaskClass::High);
        frames.run(&mut runtime);
        assert_eq!(finish(format!("stream {MUSIC}")), TaskClass::High);
        assert!(runtime.front_audio.music_playing(&runtime.audio.mixer));
        assert_eq!(
            assets.stats().charge(Budget::Stream).charge,
            2 * TONE.len() as u64
        );

        // Both voices stop: the splash sound's entry is let go; the music's stays with the front-end set.
        runtime
            .front_audio
            .stop_logo(&mut runtime.audio.mixer, Duration::ZERO);
        runtime.front_audio.stop_music(&mut runtime.audio.mixer);
        frames.run(&mut runtime);
        assert!(assets.is_stream_unreferenced(&logo, AssetKind::Sound));
        assert!(
            !assets.is_stream_unreferenced(&music, AssetKind::Music),
            "held by the front-end set with no voice playing it"
        );
        runtime.start_front_music();
        assert_eq!(
            finish(format!("stream {MUSIC}")),
            TaskClass::High,
            "opened at once from the held entry"
        );
        assert!(runtime.front_audio.music_playing(&runtime.audio.mixer));
        assert_eq!(
            assets.stats().entries(AssetKind::Music, AssetState::Ready),
            1,
            "played again from the held entry"
        );

        // Leaving the front end releases the set's hold, and the loading screen stops the music.
        runtime.request_screen(Screen::Loading);
        frames.run(&mut runtime);
        assert!(!runtime.front_audio.music_playing(&runtime.audio.mixer));
        assert!(
            assets.is_stream_unreferenced(&music, AssetKind::Music),
            "the front-end set let it go"
        );
    }
}
