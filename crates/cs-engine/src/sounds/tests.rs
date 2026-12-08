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

/// ENG-050, ENG-051, ENG-060, ENG-068: with the asset manager, a clip is an entry of kind `sound` loaded on the pool:
/// its play waits until the F3 that makes the entry ready, then plays; later requests share the entry, which is
/// charged its decoded samples against the sound budget. A sound declared as another kind fails with `kind`, is
/// reported to the next request and loads again after it.
#[test]
fn eng_050_a_managed_clip_is_a_sound_entry_that_plays_from_the_f3_that_readies_it() {
    use crate::assets::manager::{AssetManager, AssetSource, Budget, Reason, tests::Synthetic};

    let pool = TaskPool::stepped(2);
    let assets = AssetManager::new(pool.sender());
    let source = Arc::new(
        Synthetic::default()
            .with("sound/tone.flac", AssetKind::Sound, TONE)
            .with("music/tone.flac", AssetKind::Music, TONE),
    );
    assets.set_source(Arc::clone(&source) as Arc<dyn AssetSource>);
    let unused: ReadSound =
        Arc::new(|asset: &str| Err(io::Error::other(format!("{asset} read outside the manager"))));
    let mut sounds = PooledSounds::new(pool.sender(), unused).managed(assets.clone());
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    // F3 at `seconds` of frame time.
    let f3 = |seconds: u64| {
        while let Some(completion) = pool.try_next() {
            assert!(assets.accept(completion).is_none());
        }
        assets.apply(Duration::from_secs(seconds), Duration::from_secs(60));
    };

    let load = sounds.clip("sound/tone.flac").unwrap();
    let pending = loading(&load);
    mixer.play_load(ui(1), load).unwrap().unwrap();
    while pool.step() {}
    assert!(
        !pending.is_finished(),
        "the clip is ready at F3, not when its stages end"
    );
    assert!(!audible(&mut mixer));
    f3(0);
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
    assert_eq!(charge.referenced, charge.charge, "the provider holds it");

    // A music asset played as a clip: `kind`, reported to the next request, then tried again.
    assert!(sounds.clip("music/tone.flac").is_err());
    f3(0);
    assert!(sounds.clip("music/tone.flac").is_err());
    assert_eq!(assets.stats().failures(Reason::Kind), 2);
    assert_eq!(source.reads(), 1);
    drop(sounds);
    f3(1);
    assert_eq!(
        assets.stats().charge(Budget::Sound).referenced,
        0,
        "unreferenced with its provider"
    );
    f3(11);
    assert_eq!(
        assets.stats().charge(Budget::Sound),
        Default::default(),
        "released when the keep time ends (ENG-062)"
    );
}
