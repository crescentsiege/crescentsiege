use std::{
    collections::HashMap,
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

use cs_audio::{
    mixer::{
        Config, Group, Mixer, Play, SAMPLE_RATE, STREAM_AHEAD, Settings, StereoFrame, VoiceId, VoiceTarget,
    },
    output::NullOutput,
};

use super::*;
use crate::tasks::{CompletionSource, PoolConfig, TaskPool};
use cs_pack_core::AssetKind;

/// A synthetic tone, the fixture of cs-audio's decoder.
const TONE: &[u8] = include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac");
/// How long a gated read waits for its release before it gives up. A read on the frame thread would hold the
/// test this long and then fail it.
const GATE: Duration = Duration::from_secs(2);
const PATIENCE: Duration = Duration::from_secs(30);

/// A reader whose reads each wait until the test releases their asset, recording the thread they ran on.
struct GatedReader {
    gates: Mutex<HashMap<String, mpsc::Receiver<()>>>,
    threads: Mutex<Vec<String>>,
}

impl GatedReader {
    /// The reader, and a release for each of `assets`.
    fn new(assets: &[&str]) -> (Arc<Self>, HashMap<String, mpsc::Sender<()>>) {
        let mut gates = HashMap::new();
        let mut releases = HashMap::new();
        for asset in assets {
            let (release, gate) = mpsc::channel();
            gates.insert((*asset).to_owned(), gate);
            releases.insert((*asset).to_owned(), release);
        }
        let reader = Arc::new(Self {
            gates: Mutex::new(gates),
            threads: Mutex::new(Vec::new()),
        });
        (reader, releases)
    }

    fn read(self: &Arc<Self>) -> ReadSound {
        let reader = Arc::clone(self);
        Arc::new(move |asset: &str| {
            reader
                .threads
                .lock()
                .unwrap()
                .push(std::thread::current().name().unwrap_or_default().to_owned());
            let gate = reader.gates.lock().unwrap().remove(asset);
            match gate.map(|gate| gate.recv_timeout(GATE)) {
                Some(Ok(())) => Ok(Arc::from(TONE)),
                _ => Err(io::Error::other(format!("{asset} was read before its release"))),
            }
        })
    }
}

fn pool() -> TaskPool {
    TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap()
}

fn loading(load: &ClipLoad) -> LoadingClip {
    match load {
        ClipLoad::Loading(loading) => loading.clone(),
        ClipLoad::Ready(_) => panic!("the clip was decoded before its read was released"),
    }
}

fn wait_for(load: &LoadingClip) {
    let start = Instant::now();
    while !load.is_finished() {
        assert!(start.elapsed() < PATIENCE, "the sound load never finished");
        std::thread::yield_now();
    }
}

fn audible(mixer: &mut Mixer) -> bool {
    let mut frames: [StereoFrame; 1024] = [[0.0; 2]; 1024];
    mixer.render(&mut frames);
    frames.iter().any(|frame| *frame != [0.0; 2])
}

fn ui(sound_id: u32) -> Play {
    Play::new(sound_id, VoiceTarget::UiOneShot, Group::Effects)
}

/// ENG-041, ENG-042, ENG-068: a sound's first play returns to the frame while its read and decode wait on a
/// `cs-worker` thread; it plays once they finish, and the decoded clip stays cached.
#[test]
fn eng_068_a_first_play_returns_while_the_sound_loads_on_a_cs_worker() {
    let pool = pool();
    let (reader, mut releases) = GatedReader::new(&["sound/tone"]);
    let mut sounds = PooledSounds::new(pool.sender(), reader.read());
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();

    // The frame: the request returns while the read is held.
    let load = sounds.clip("sound/tone").unwrap();
    let pending = loading(&load);
    let voice = mixer.play_load(ui(1), load).unwrap().unwrap();
    assert!(!pending.is_finished());
    assert!(matches!(sounds.clip("sound/tone").unwrap(), ClipLoad::Loading(_)));
    assert!(mixer.is_playing(voice));
    assert!(!audible(&mut mixer), "nothing plays before the sound is decoded");

    releases.remove("sound/tone").unwrap().send(()).unwrap();
    wait_for(&pending);
    assert!(audible(&mut mixer), "the sound plays once it is decoded");
    let threads = reader.threads.lock().unwrap().clone();
    assert_eq!(threads.len(), 1, "one read: the second request shares the load");
    assert!(threads[0].starts_with("cs-worker-"), "read on {threads:?}");
    assert!(matches!(sounds.clip("sound/tone").unwrap(), ClipLoad::Ready(_)));
    assert!(matches!(sounds.clip("sound/tone").unwrap(), ClipLoad::Ready(_)));
    assert_eq!(
        reader.threads.lock().unwrap().len(),
        1,
        "the decoded clip is cached"
    );
    while pool.try_next().is_some() {}
}

/// ENG-068, T-ENG-10: through the pool, a sound whose load takes 0.3 s of mixer time plays late; one whose load
/// takes 1 s is dropped and counted. A failed load is reported to the next request and tried again after it.
#[test]
fn t_eng_10_a_pooled_sound_loaded_within_sound_late_max_plays_and_one_beyond_is_dropped() {
    let pool = pool();
    let (reader, mut releases) = GatedReader::new(&["sound/fast", "sound/slow"]);
    let mut sounds = PooledSounds::new(pool.sender(), reader.read());
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    let fast = sounds.clip("sound/fast").unwrap();
    let slow = sounds.clip("sound/slow").unwrap();
    let (fast_load, slow_load) = (loading(&fast), loading(&slow));
    mixer.play_load(ui(1), fast).unwrap();
    mixer.play_load(ui(2), slow).unwrap();

    NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) * 3 / 10);
    releases.remove("sound/fast").unwrap().send(()).unwrap();
    wait_for(&fast_load);
    assert!(audible(&mut mixer), "0.3 s late: plays");
    assert_eq!(mixer.late_dropped(), 0);

    NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) * 7 / 10);
    releases.remove("sound/slow").unwrap().send(()).unwrap();
    wait_for(&slow_load);
    assert_eq!(mixer.waiting(), 0);
    assert_eq!(mixer.late_dropped(), 1, "1 s late: dropped and counted");
    NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE));
    assert!(!audible(&mut mixer));

    // No release: the read fails, the next request reports it, and the one after loads again.
    let failing = loading(&sounds.clip("sound/missing").unwrap());
    wait_for(&failing);
    assert!(sounds.clip("sound/missing").is_err());
    assert!(matches!(
        sounds.clip("sound/missing").unwrap(),
        ClipLoad::Loading(_)
    ));
    while pool.try_next().is_some() {}
}

fn music(slot: u64) -> Play {
    Play::new(1, VoiceTarget::Stream { slot }, Group::Music)
}

/// Renders until the stream's open has started its voice.
fn wait_for_start(mixer: &mut Mixer) {
    let start = Instant::now();
    while !audible(mixer) || mixer.opening() > 0 {
        assert!(start.elapsed() < PATIENCE, "the stream never opened");
        std::thread::yield_now();
    }
}

/// ENG-041, ENG-042, ENG-067, AUD-003: opening a stream returns its voice ID to the frame at once while the
/// stream's read waits on a `cs-worker` thread; the voice is silent until the open has decoded its first chunk,
/// then plays with at least `STREAM_AHEAD` decoded.
#[test]
fn eng_041_a_stream_opens_on_a_cs_worker_and_its_voice_waits_for_it() {
    let pool = pool();
    let (reader, mut releases) = GatedReader::new(&["music/tone"]);
    let mut sounds = PooledSounds::new(pool.sender(), reader.read());
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();

    // The frame: the request returns while the read is held.
    let play = music(1);
    let stream = sounds.stream("music/tone", play.loops()).unwrap();
    let voice = mixer.play_stream_load(play, stream).unwrap().unwrap();
    assert!(mixer.is_playing(voice));
    assert_eq!((mixer.opening(), mixer.voice_counts().0), (1, 0));
    assert!(!audible(&mut mixer), "nothing plays before the stream opens");
    assert!(mixer.is_playing(voice));

    releases.remove("music/tone").unwrap().send(()).unwrap();
    wait_for_start(&mut mixer);
    assert!(mixer.is_playing(voice));
    assert!(mixer.stream_ahead(voice).unwrap() >= STREAM_AHEAD);
    let threads = reader.threads.lock().unwrap().clone();
    assert_eq!(threads.len(), 1);
    assert!(threads[0].starts_with("cs-worker-"), "read on {threads:?}");
    while pool.try_next().is_some() {}
}

/// AUD-003, ENG-042, ENG-067: driven by the mixer clock in 0.1 s steps over 6 s, a looping stream on the pool never
/// has less than `STREAM_AHEAD` decoded ahead of playback; the voice asks for refills, which run as `high` tasks.
/// Stopping a stream still opening cancels it, fade or not.
#[test]
fn aud_003_a_pooled_stream_stays_1_s_ahead_of_playback() {
    let pool = pool();
    let (reader, mut releases) = GatedReader::new(&["music/tone"]);
    releases.remove("music/tone").unwrap().send(()).unwrap();
    let mut sounds = PooledSounds::new(pool.sender(), reader.read());
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    let play = music(1);
    let stream = sounds.stream("music/tone", play.loops()).unwrap();
    let voice: VoiceId = mixer.play_stream_load(play, stream).unwrap().unwrap();
    wait_for_start(&mut mixer);

    let mut refills = 0;
    for _ in 0..60 {
        NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) / 10);
        let ahead = mixer.stream_ahead(voice).unwrap();
        assert!(ahead >= STREAM_AHEAD, "{ahead:?} ahead");
        // The refill the voice asked for, if any, finishes on a worker while the mixer clock stands still.
        let start = Instant::now();
        while {
            let stats = pool.stats();
            stats.queued != [0; 4] || stats.busy > 0
        } {
            assert!(start.elapsed() < PATIENCE, "the refill never finished");
            std::thread::yield_now();
        }
        while let Some(completion) = pool.try_next() {
            assert!(completion.failure().is_none(), "{completion:?}");
            if completion.description().starts_with("stream refill ") {
                assert_eq!(completion.class(), TaskClass::High);
                refills += 1;
            }
        }
    }
    assert!(refills >= 6, "{refills} refills");
    assert!(mixer.is_playing(voice));
    assert!(mixer.take_stream_error().is_none());

    // A stream still opening stops at once, faded or not, and never sounds.
    for fade in [Duration::ZERO, Duration::from_secs(2)] {
        mixer.stop(voice, Duration::ZERO);
        let (reader, _held) = GatedReader::new(&["music/held"]);
        let mut sounds = PooledSounds::new(pool.sender(), reader.read());
        let stream = sounds.stream("music/held", true).unwrap();
        let pending = mixer.play_stream_load(music(2), stream).unwrap().unwrap();
        mixer.stop(pending, fade);
        assert!(!mixer.is_playing(pending));
        assert_eq!(mixer.opening(), 0);
        assert!(!audible(&mut mixer));
    }
    while pool.try_next().is_some() {}
}

/// The client's asset manager with one synthetic release holding `sound/tone.flac` as a sound and `music/tone.flac`
/// as music, on a pool the test steps.
struct ManagedFixture {
    pool: TaskPool,
    assets: crate::assets::manager::AssetManager,
    source: Arc<crate::assets::manager::tests::Synthetic>,
}

impl ManagedFixture {
    fn new(config: crate::assets::manager::AssetConfig) -> Self {
        use crate::assets::manager::{AssetManager, AssetSource, tests::Synthetic};

        let pool = TaskPool::stepped(2);
        let assets = AssetManager::with_config(pool.sender(), config);
        let source = Arc::new(
            Synthetic::default()
                .with("sound/tone.flac", AssetKind::Sound, TONE)
                .with("music/tone.flac", AssetKind::Music, TONE),
        );
        assets.set_source(Arc::clone(&source) as Arc<dyn AssetSource>);
        Self { pool, assets, source }
    }

    /// A provider that reads nothing itself: every clip comes from the manager.
    fn sounds(&self) -> PooledSounds {
        let unused: ReadSound =
            Arc::new(|asset: &str| Err(io::Error::other(format!("{asset} read outside the manager"))));
        PooledSounds::new(self.pool.sender(), unused).managed(self.assets.clone())
    }

    /// Runs the queued stages, then F3 at `seconds` of frame time. The provider's own tasks (stream opens and
    /// refills) may finish alongside the manager's loads.
    fn f3(&self, seconds: u64) {
        self.run();
        self.assets
            .apply(Duration::from_secs(seconds), Duration::from_secs(60));
    }

    /// Runs the queued stages and hands the manager its loads; returns the class and description of the provider's
    /// own tasks that finished.
    fn run(&self) -> Vec<(TaskClass, String)> {
        while self.pool.step() {}
        let mut own = Vec::new();
        while let Some(completion) = self.pool.try_next() {
            if let Some(other) = self.assets.accept(completion) {
                assert!(other.failure().is_none(), "{other:?}");
                assert!(other.description().starts_with("stream "), "{other:?}");
                own.push((other.class(), other.description().to_owned()));
            }
        }
        own
    }

    fn music_stream_kept(&self) -> bool {
        self.assets
            .contains_stream(&"music/tone.flac".parse().unwrap(), AssetKind::Music)
    }

    fn tone_unreferenced(&self) -> bool {
        self.assets
            .is_unreferenced(&"sound/tone.flac".parse().unwrap(), AssetKind::Sound)
    }

    fn tone_kept(&self) -> bool {
        self.assets
            .contains(&"sound/tone.flac".parse().unwrap(), AssetKind::Sound)
    }
}

/// Renders until `voice` has ended.
fn play_out(mixer: &mut Mixer, voice: VoiceId) {
    let start = Instant::now();
    while mixer.is_playing(voice) {
        assert!(start.elapsed() < PATIENCE, "the sound never ended");
        audible(mixer);
    }
}

/// ENG-050, ENG-051, ENG-060, ENG-068: with the asset manager, a clip is an entry of kind `sound` loaded on the pool:
/// its play waits until the F3 that makes the entry ready, then plays; later requests share the entry, which is
/// charged its decoded samples against the sound budget. A sound declared as another kind fails with `kind`; the
/// failed entry is kept for `assets.keep_s`, so a request in that time fails at once without trying again, and the
/// first request after it tries again (ENG-057, Q-1654). The voice holds the entry, not the provider: it stays
/// referenced after its provider is gone until the voice ends.
#[test]
fn eng_050_a_managed_clip_is_a_sound_entry_that_plays_from_the_f3_that_readies_it() {
    use crate::assets::manager::{AssetConfig, Budget, Reason};

    let fixture = ManagedFixture::new(AssetConfig::default());
    let (assets, source) = (&fixture.assets, &fixture.source);
    let mut sounds = fixture.sounds();
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();

    let load = sounds.clip("sound/tone.flac").unwrap();
    let pending = loading(&load);
    let voice = mixer.play_load(ui(1), load).unwrap().unwrap();
    while fixture.pool.step() {}
    assert!(
        !pending.is_finished(),
        "the clip is ready at F3, not when its stages end"
    );
    assert!(!audible(&mut mixer));
    fixture.f3(0);
    assert!(pending.is_finished());
    assert!(audible(&mut mixer), "the sound plays from the F3 that readies it");
    assert!(matches!(
        sounds.clip("sound/tone.flac").unwrap(),
        ClipLoad::Ready(_)
    ));
    assert_eq!(source.reads(), 1, "one entry, one load");
    let stats = assets.stats();
    assert_eq!(stats.entries(AssetKind::Sound, AssetState::Ready), 1);
    let charge = stats.charge(Budget::Sound);
    assert!(
        charge.charge > 0 && charge.charge.is_multiple_of(4),
        "decoded f32 samples: {charge:?}"
    );
    assert_eq!(charge.referenced, charge.charge, "the playing voice holds it");

    // A music asset played as a clip: `kind`; within the keep time the kept failure answers at once.
    assert!(sounds.clip("music/tone.flac").is_err());
    fixture.f3(0);
    assert!(sounds.clip("music/tone.flac").is_err());
    assert_eq!(
        assets.stats().failures(Reason::Kind),
        1,
        "not tried again within its keep time"
    );
    assert_eq!(source.reads(), 1);
    drop((sounds, pending));
    fixture.f3(1);
    assert!(mixer.is_playing(voice));
    assert_eq!(
        assets.stats().charge(Budget::Sound).referenced,
        charge.charge,
        "still held by the voice after its provider is gone"
    );
    play_out(&mut mixer, voice);
    fixture.f3(1);
    assert_eq!(
        assets.stats().charge(Budget::Sound).referenced,
        0,
        "unreferenced once its voice ends"
    );
    fixture.f3(12);
    assert_eq!(
        assets.stats().charge(Budget::Sound),
        Default::default(),
        "released when the keep time ends (ENG-062)"
    );
    assert!(fixture.sounds().clip("music/tone.flac").is_err());
    assert_eq!(
        assets.stats().failures(Reason::Kind),
        2,
        "the failed sound is tried again after its keep time"
    );
}

/// ENG-062, ENG-067: a sound asked to play is held by its voice. Its entry stays referenced while the play waits for
/// it and while the voice plays, though the provider keeps no hold; once the voice ends the entry is unreferenced,
/// stays for `assets.keep_s` and is released at the first F3 after it.
#[test]
fn eng_062_a_finished_sound_releases_its_entry_after_its_keep_time() {
    use crate::assets::manager::AssetConfig;

    let fixture = ManagedFixture::new(AssetConfig::default().with_keep(Duration::from_secs(10)));
    let mut sounds = fixture.sounds();
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();

    let voice = mixer
        .play_load(ui(1), sounds.clip("sound/tone.flac").unwrap())
        .unwrap()
        .unwrap();
    assert!(!fixture.tone_unreferenced(), "the waiting play holds its entry");
    fixture.f3(0);
    assert!(audible(&mut mixer));
    assert!(mixer.is_playing(voice));
    fixture.f3(1);
    assert!(!fixture.tone_unreferenced(), "the playing voice holds its entry");

    // Found unreferenced as of the last F3, at 1 s.
    play_out(&mut mixer, voice);
    assert!(fixture.tone_unreferenced(), "the ended voice let it go");
    fixture.f3(2);
    fixture.f3(10);
    assert!(fixture.tone_kept(), "kept for its keep time");
    fixture.f3(11);
    assert!(!fixture.tone_kept(), "released when its keep time ends");
    assert_eq!(fixture.source.reads(), 1);
    drop(sounds);
}

/// ENG-064, ENG-067: eviction never takes a playing sound's entry. With the `sound` budget smaller than one clip, the
/// entry is over budget from the F3 that readies it, yet stays while its voice plays; the F3 after the voice ends
/// evicts it at once, whatever its keep time.
#[test]
fn eng_064_a_playing_sounds_entry_is_not_evicted() {
    use crate::assets::manager::{AssetConfig, Budget};

    let fixture = ManagedFixture::new(
        AssetConfig::default()
            .with_keep(Duration::from_secs(10))
            .with_budget(Budget::Sound, 1),
    );
    let mut sounds = fixture.sounds();
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    let voice = mixer
        .play_load(ui(1), sounds.clip("sound/tone.flac").unwrap())
        .unwrap()
        .unwrap();
    fixture.f3(0);
    assert!(audible(&mut mixer), "the voice starts");
    fixture.f3(0);
    assert!(fixture.tone_kept(), "the playing voice keeps its entry");
    let stats = fixture.assets.stats();
    assert_eq!(stats.evictions(), 0);
    assert!(stats.charge(Budget::Sound).charge > 1, "over its budget");
    assert!(audible(&mut mixer), "and still plays it");

    play_out(&mut mixer, voice);
    fixture.f3(1);
    assert_eq!(fixture.assets.stats().evictions(), 1);
    assert!(!fixture.tone_kept(), "evicted once its voice ended");
    drop(sounds);
}

/// ENG-050, ENG-060, ENG-067: with the asset manager, a music stream is a `high` streamed entry of kind `music`,
/// charged to the `stream` budget its encoded bytes and nothing to `sound`; its open runs from the F3 that readies
/// the entry, as a `high` task. A second play shares the entry. Streamed ambience, a `sound` asset played as a
/// stream, is a streamed entry of kind `sound`, also charged to `stream`, apart from that asset's clip entry.
#[test]
fn eng_060_a_managed_music_stream_is_a_streamed_entry_charged_to_stream() {
    use crate::assets::manager::{AssetConfig, AssetState, Budget, Charge};

    let fixture = ManagedFixture::new(AssetConfig::default());
    let (assets, source) = (&fixture.assets, &fixture.source);
    let mut sounds = fixture.sounds();
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    let music_id = "music/tone.flac".parse().unwrap();

    let play = music(1);
    let stream = sounds.stream("music/tone.flac", play.loops()).unwrap();
    let voice = mixer.play_stream_load(play, stream).unwrap().unwrap();
    assert_eq!(assets.stats().entries(AssetKind::Music, AssetState::Queued), 1);
    assert!(fixture.music_stream_kept());
    assert!(
        !assets.contains(&music_id, AssetKind::Music),
        "not a whole-asset entry"
    );
    while fixture.pool.step() {}
    let loads: Vec<_> = std::iter::from_fn(|| fixture.pool.try_next())
        .map(|completion| {
            let load = (completion.class(), completion.description().to_owned());
            assert!(assets.accept(completion).is_none(), "{load:?}");
            load
        })
        .collect();
    assert_eq!(
        loads,
        [(TaskClass::High, "music stream music/tone.flac".to_owned())],
        "ENG-067: a stream's opening is `high`"
    );
    assert!(
        !audible(&mut mixer),
        "the open waits for the F3 that readies the entry"
    );
    assert_eq!(mixer.opening(), 1);

    fixture.f3(0);
    let stats = assets.stats();
    assert_eq!(stats.entries(AssetKind::Music, AssetState::Ready), 1);
    let encoded = TONE.len() as u64;
    assert_eq!(
        stats.charge(Budget::Stream),
        Charge {
            charge: encoded,
            referenced: encoded
        },
        "its encoded bytes, held by its play"
    );
    assert_eq!(stats.charge(Budget::Sound), Charge::default());
    assert_eq!(
        fixture.run(),
        [(TaskClass::High, "stream music/tone.flac".to_owned())],
        "the play's open, queued by that F3"
    );
    assert!(audible(&mut mixer), "the stream plays once opened");
    assert!(mixer.is_playing(voice));

    // A second play of the music shares the entry.
    let again = sounds.stream("music/tone.flac", true).unwrap();
    mixer.play_stream_load(music(2), again).unwrap().unwrap();
    assert_eq!(
        fixture.run().len(),
        1,
        "its open is queued at once: the entry is ready"
    );
    assert_eq!(source.reads(), 1);

    // Streamed ambience: a `sound` asset played as a stream, apart from its clip.
    let ambience = sounds.stream("sound/tone.flac", true).unwrap();
    mixer
        .play_stream_load(
            Play::new(3, VoiceTarget::Stream { slot: 3 }, Group::Ambience),
            ambience,
        )
        .unwrap()
        .unwrap();
    mixer
        .play_load(ui(4), sounds.clip("sound/tone.flac").unwrap())
        .unwrap();
    fixture.f3(0);
    let sound_id = "sound/tone.flac".parse().unwrap();
    assert!(assets.contains_stream(&sound_id, AssetKind::Sound));
    assert!(assets.contains(&sound_id, AssetKind::Sound));
    let stats = assets.stats();
    assert_eq!(stats.entries(AssetKind::Sound, AssetState::Ready), 2);
    assert_eq!(
        stats.charge(Budget::Stream).charge,
        2 * encoded,
        "the ambience's bytes too"
    );
    assert!(
        stats.charge(Budget::Sound).charge > 0,
        "the clip's decoded samples"
    );
    assert_eq!(source.reads(), 3);
}

/// ENG-062, ENG-067: a stream is held by its voice. A stream that does not loop holds its entry while it opens and
/// plays; once it has ended the entry is unreferenced, stays for `assets.keep_s` and is released at the first F3
/// after it.
#[test]
fn eng_062_an_ended_streams_entry_is_released_after_its_keep_time() {
    use crate::assets::manager::AssetConfig;

    let fixture = ManagedFixture::new(AssetConfig::default().with_keep(Duration::from_secs(10)));
    let mut sounds = fixture.sounds();
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    let music_id = "music/tone.flac".parse().unwrap();
    let unreferenced = |assets: &crate::assets::manager::AssetManager| {
        assets.is_stream_unreferenced(&music_id, AssetKind::Music)
    };

    let mut once = music(1);
    once.looping = Some(false);
    let stream = sounds.stream("music/tone.flac", once.loops()).unwrap();
    let voice = mixer.play_stream_load(once, stream).unwrap().unwrap();
    fixture.f3(0);
    assert!(
        !unreferenced(&fixture.assets),
        "the play waiting for its open holds it"
    );
    fixture.run();
    assert!(audible(&mut mixer), "the stream plays");
    fixture.f3(1);
    assert!(!unreferenced(&fixture.assets), "the playing voice holds it");

    // Found unreferenced as of the last F3, at 1 s.
    play_out(&mut mixer, voice);
    assert!(unreferenced(&fixture.assets), "the ended voice let it go");
    fixture.f3(2);
    fixture.f3(10);
    assert!(fixture.music_stream_kept(), "kept for its keep time");
    fixture.f3(11);
    assert!(!fixture.music_stream_kept(), "released when its keep time ends");
    assert_eq!(fixture.source.reads(), 1);
    drop(sounds);
}

/// ENG-064, ENG-067: eviction never takes a playing or fading stream's entry. With the `stream` budget smaller than
/// one stream, the entry is over budget from the F3 that readies it, yet stays while its voice plays and while it
/// fades out; the F3 after the fade-out ends evicts it at once, whatever its keep time.
#[test]
fn eng_064_a_playing_or_fading_streams_entry_is_not_evicted() {
    use crate::assets::manager::{AssetConfig, Budget};

    let fixture = ManagedFixture::new(
        AssetConfig::default()
            .with_keep(Duration::from_secs(10))
            .with_budget(Budget::Stream, 1),
    );
    let mut sounds = fixture.sounds();
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    let play = music(1);
    let stream = sounds.stream("music/tone.flac", play.loops()).unwrap();
    let voice = mixer.play_stream_load(play, stream).unwrap().unwrap();
    fixture.f3(0);
    fixture.run();
    assert!(audible(&mut mixer), "the stream plays");
    fixture.f3(0);
    let stats = fixture.assets.stats();
    assert!(fixture.music_stream_kept(), "the playing voice keeps its entry");
    assert_eq!(stats.evictions(), 0);
    assert!(stats.charge(Budget::Stream).charge > 1, "over its budget");
    assert!(stats.over_budget(Budget::Stream));

    mixer.stop(voice, Duration::from_millis(500));
    assert!(audible(&mut mixer), "fading out");
    fixture.f3(1);
    assert!(mixer.is_playing(voice));
    assert!(fixture.music_stream_kept(), "the fading voice keeps its entry");
    assert_eq!(fixture.assets.stats().evictions(), 0);

    play_out(&mut mixer, voice);
    fixture.f3(1);
    assert_eq!(fixture.assets.stats().evictions(), 1);
    assert!(!fixture.music_stream_kept(), "evicted once its fade-out ended");
    drop(sounds);
}

/// The frames a ready clip has, from its debug form (the mixer keeps them private).
fn frames(load: &ClipLoad) -> String {
    let ClipLoad::Ready(clip) = load else {
        panic!("the clip is not ready");
    };
    let text = format!("{clip:?}");
    let start = text.find("frames: ").expect("frames");
    text[start..].split([',', ' ', '}']).nth(1).unwrap().to_owned()
}

/// ENG-085, ENG-086: a sound whose file changed takes effect at its next play. The clip a voice already has stays as
/// it is; once the manager's reload is applied at F3, the next play of the sound gets the new clip from the same
/// entry, without a load of its own.
#[test]
fn eng_085_086_a_changed_sound_plays_the_new_data_at_its_next_play() {
    use crate::assets::manager::{AssetConfig, AssetManager, AssetSource, Budget, tests::Folder};
    const OTHER: &[u8] = include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.opus");

    let pool = TaskPool::stepped(2);
    let assets = AssetManager::with_config(pool.sender(), AssetConfig::default());
    let folder = Arc::new(Folder::default());
    folder.write("sound/tone.flac", TONE);
    assets.set_source(Arc::clone(&folder) as Arc<dyn AssetSource>);
    let f3 = || {
        while pool.step() {}
        while let Some(completion) = pool.try_next() {
            assert!(assets.accept(completion).is_none());
        }
        assets.apply(Duration::ZERO, Duration::from_secs(60));
    };
    let unused: ReadSound = Arc::new(|asset: &str| Err(io::Error::other(format!("{asset} read outside"))));
    let mut sounds = PooledSounds::new(pool.sender(), unused).managed(assets.clone());

    let first = sounds.clip("sound/tone.flac").unwrap();
    f3();
    let playing = sounds.clip("sound/tone.flac").unwrap();
    let old = frames(&playing);
    let old_charge = assets.stats().charge(Budget::Sound).charge;

    folder.write("sound/tone.flac", OTHER);
    assets.reload(&"sound/tone.flac".parse().unwrap());
    f3();
    assert_eq!(frames(&playing), old, "the clip a voice has stays");
    let next = sounds.clip("sound/tone.flac").unwrap();
    assert_ne!(frames(&next), old, "the next play has the new data");
    assert_ne!(assets.stats().charge(Budget::Sound).charge, old_charge);
    assert_eq!(assets.stats().entries(AssetKind::Sound, AssetState::Ready), 1);
    drop((first, playing, next));
}
