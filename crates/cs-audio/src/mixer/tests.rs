use std::{ops::Range, sync::Arc};

use crate::{
    SoundBuffer,
    output::{NullOutput, OfflineOutput},
};

use super::*;

const L: [f32; 3] = [1.0, 0.0, 0.0];
const R: [f32; 3] = [-1.0, 0.0, 0.0];
const ZERO: StereoFrame = [0.0; 2];

#[derive(Clone)]
pub(crate) struct Pcm {
    samples: Vec<f32>,
    points: Option<Range<u64>>,
    cursor: usize,
}

impl Pcm {
    pub(crate) fn new(samples: impl Into<Vec<f32>>) -> Self {
        Self {
            samples: samples.into(),
            points: None,
            cursor: 0,
        }
    }

    pub(crate) fn clip(self) -> Clip {
        Clip::new(Arc::new(self)).unwrap()
    }
}

impl SoundBuffer for Pcm {
    fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }
    fn channels(&self) -> u16 {
        1
    }
    fn samples(&self) -> &[f32] {
        &self.samples
    }
    fn loop_points(&self) -> Option<Range<u64>> {
        self.points.clone()
    }
}

impl PcmSource for Pcm {
    fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }
    fn channels(&self) -> u16 {
        1
    }
    fn loop_points(&self) -> Option<Range<u64>> {
        self.points.clone()
    }

    fn read_frames(&mut self, dest: &mut [f32]) -> io::Result<usize> {
        let count = dest.len().min(self.samples.len() - self.cursor);
        dest[..count].copy_from_slice(&self.samples[self.cursor..self.cursor + count]);
        self.cursor += count;
        Ok(count)
    }

    fn seek_frame(&mut self, frame: u64) -> io::Result<()> {
        let frame = usize::try_from(frame).map_err(io::Error::other)?;
        if frame > self.samples.len() {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        self.cursor = frame;
        Ok(())
    }
}

fn mixer() -> Mixer {
    Mixer::new(Config::default(), Settings::default()).unwrap()
}

fn render<const N: usize>(mixer: &mut Mixer) -> [StereoFrame; N] {
    let mut frames = [ZERO; N];
    OfflineOutput.render(mixer, &mut frames);
    frames
}

fn fade(frames: u32) -> Duration {
    Duration::from_nanos(u64::from(frames) * 1_000_000_000 / u64::from(SAMPLE_RATE))
}

fn positional(sound: u32, target: VoiceTarget, position: [f32; 3]) -> Play {
    let mut play = Play::new(sound, target, Group::Effects);
    play.position = Some(position);
    play
}

#[test]
fn t_aud_01_ui_queues_exactly_one_replay_and_never_loops() {
    let mut mixer = mixer();
    let clip = Pcm::new([0.25, 0.5, 0.75]).clip();
    let mut play = Play::new(1, VoiceTarget::Ui, Group::Effects);
    play.looping = Some(true);
    let id = mixer.play_clip(play, clip.clone()).unwrap().unwrap();
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    for _ in 0..3 {
        assert_eq!(mixer.play_clip(play, clip.clone()).unwrap(), Some(id));
    }
    assert_eq!(
        render::<6>(&mut mixer),
        [[0.5; 2], [0.75; 2], [0.25; 2], [0.5; 2], [0.75; 2], ZERO]
    );
    assert!(!mixer.is_playing(id));
    let id = mixer.play_clip(play, clip.clone()).unwrap().unwrap();
    mixer.play_clip(play, clip).unwrap();
    mixer.stop(id, Duration::ZERO);
    assert_eq!(render::<2>(&mut mixer), [ZERO; 2]);
    assert_eq!(mixer.frame(), 9);
}

#[test]
fn t_aud_01_positional_restarts_moves_loops_and_keeps_last_position() {
    let mut mixer = mixer();
    let mut pcm = Pcm::new([0.125, 0.25, 0.5, 0.75]);
    pcm.points = Some(1..3);
    let clip = pcm.clip();
    let mut play = positional(1, VoiceTarget::Effect { asset: 1 }, L);
    let id = mixer.play_clip(play, clip.clone()).unwrap().unwrap();
    assert_eq!(render::<2>(&mut mixer), [[0.125, 0.0], [0.25, 0.0]]);
    play.position = Some(R);
    play.looping = Some(true);
    assert_eq!(mixer.play_clip(play, clip.clone()).unwrap(), Some(id));
    assert_eq!(
        render::<6>(&mut mixer),
        [
            [0.0, 0.125],
            [0.0, 0.25],
            [0.0, 0.5],
            [0.0, 0.25],
            [0.0, 0.5],
            [0.0, 0.25]
        ]
    );
    mixer.stop(id, Duration::ZERO);
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    play.position = None;
    play.looping = None;
    mixer.play_clip(play, clip).unwrap();
    assert_eq!(
        render::<5>(&mut mixer),
        [[0.0, 0.125], [0.0, 0.25], [0.0, 0.5], [0.0, 0.75], ZERO]
    );
}

#[test]
fn t_aud_01_stream_loops_by_default_seeks_on_play_and_stops_consuming() {
    let mut mixer = mixer();
    let mut pcm = Pcm::new([0.125, 0.25, 0.5, 0.75]);
    pcm.points = Some(1..3);
    let mut play = Play::new(1, VoiceTarget::Stream { slot: 10 }, Group::Music);
    let id = mixer.play_stream(play, Box::new(pcm.clone())).unwrap().unwrap();
    assert_eq!(
        render::<5>(&mut mixer),
        [[0.125; 2], [0.25; 2], [0.5; 2], [0.25; 2], [0.5; 2]]
    );
    assert_eq!(mixer.play_stream(play, Box::new(pcm.clone())).unwrap(), Some(id));
    assert_eq!(render::<1>(&mut mixer), [[0.125; 2]]);
    mixer.stop(id, Duration::ZERO);
    assert!(!mixer.is_playing(id));
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    play.looping = Some(false);
    pcm.seek_frame(3).unwrap();
    let id = mixer.play_stream(play, Box::new(pcm)).unwrap().unwrap();
    assert_eq!(
        render::<5>(&mut mixer),
        [[0.125; 2], [0.25; 2], [0.5; 2], [0.75; 2], ZERO]
    );
    assert!(!mixer.is_playing(id));
    play.looping = None;
    mixer.play_stream(play, Box::new(Pcm::new([0.25, 0.5]))).unwrap();
    assert_eq!(
        render::<4>(&mut mixer),
        [[0.25; 2], [0.5; 2], [0.25; 2], [0.5; 2]]
    );
}

#[test]
fn t_aud_01_all_voice_kinds_fade_linearly_from_current_gain() {
    for target in [
        VoiceTarget::Ui,
        VoiceTarget::OneShot,
        VoiceTarget::Stream { slot: 4 },
    ] {
        let mut mixer = mixer();
        let pcm = Pcm::new([1.0; 12]);
        let mut play = positional(1, target, L);
        play.gain = 0.5;
        play.fade_in = fade(4);
        let id = match target.kind() {
            VoiceKind::Stream => mixer.play_stream(play, Box::new(pcm)),
            _ => mixer.play_clip(play, pcm.clip()),
        }
        .unwrap()
        .unwrap();
        let right = |value| {
            if target.kind() == VoiceKind::Positional {
                0.0
            } else {
                value
            }
        };
        assert_eq!(
            render::<3>(&mut mixer),
            [0.0, 0.125, 0.25].map(|gain| [gain, right(gain)])
        );
        mixer.stop(id, fade(3));
        assert_eq!(
            render::<4>(&mut mixer),
            [0.375, 0.375 * (1.0 - 1.0 / 3.0), 0.375 * (1.0 - 2.0 / 3.0), 0.0]
                .map(|gain| [gain, right(gain)])
        );
        assert!(!mixer.is_playing(id));
    }
}

#[test]
fn t_aud_02_character_slots_effect_assets_and_one_shots() {
    let mut mixer = mixer();
    let clip = Pcm::new([0.0625, 0.125]).clip();
    let play = |sound, target, position| positional(sound, target, position);
    let slot = |character, slot| VoiceTarget::Character { character, slot };
    let effect = VoiceTarget::Effect { asset: 99 };
    let one_shot = VoiceTarget::OneShot;

    let mut start = |sound, target, position| {
        mixer
            .play_clip(play(sound, target, position), clip.clone())
            .unwrap()
            .unwrap()
    };
    let a = start(1, slot(7, 0), L);
    assert_eq!(a, start(2, slot(7, 0), R));
    let b = start(1, slot(7, 1), L);
    let c = start(1, slot(8, 0), L);
    let d = start(1, effect, L);
    assert_eq!(d, start(3, effect, R));
    let e = start(1, one_shot, L);
    let f = start(1, one_shot, L);
    assert_ne!(e, f);
    assert_eq!(render::<3>(&mut mixer), [[0.25, 0.125], [0.5, 0.25], ZERO]);
    assert!([a, b, c, d, e, f].into_iter().all(|id| !mixer.is_playing(id)));
}

#[test]
fn t_aud_02_sound_row_override_reuses_oldest_at_the_row_limit() {
    let mut mixer = mixer();
    let clip = Pcm::new([0.125, 0.25]).clip();
    let mut play = positional(4, VoiceTarget::Effect { asset: 7 }, L);
    play.max_instances = 2;
    let a = mixer.play_clip(play, clip.clone()).unwrap().unwrap();
    assert_eq!(render::<1>(&mut mixer), [[0.125, 0.0]]);
    let b = mixer.play_clip(play, clip.clone()).unwrap().unwrap();
    assert_ne!(a, b);
    play.target = VoiceTarget::OneShot;
    play.position = Some(R);
    assert_eq!(mixer.play_clip(play, clip).unwrap(), Some(a));
    assert_eq!(render::<3>(&mut mixer), [[0.125, 0.125], [0.25, 0.25], ZERO]);
}

#[test]
fn t_aud_02_steals_quietest_positional_voice_and_preserves_ui() {
    let mut mixer = Mixer::new(
        Config {
            max_voices: 3,
            ..Config::default()
        },
        Settings::default(),
    )
    .unwrap();
    let clip = Pcm::new([0.25; 4]).clip();
    let ui = Play::new(1, VoiceTarget::Ui, Group::Effects);
    let mut start = |play| mixer.play_clip(play, clip.clone()).unwrap().unwrap();
    let ui = start(ui);
    let near = start(positional(2, VoiceTarget::OneShot, L));
    let far = start(positional(3, VoiceTarget::OneShot, [4.0, 0.0, 0.0]));
    let right = start(positional(4, VoiceTarget::OneShot, R));
    assert!(!mixer.is_playing(far));
    assert!([ui, near, right].into_iter().all(|id| mixer.is_playing(id)));
    assert_eq!(render::<1>(&mut mixer), [[0.5, 0.5]]);

    let mut mixer = Mixer::new(
        Config {
            max_voices: 1,
            ..Config::default()
        },
        Settings::default(),
    )
    .unwrap();
    mixer
        .play_clip(Play::new(1, VoiceTarget::Ui, Group::Effects), clip.clone())
        .unwrap();
    assert_eq!(
        mixer
            .play_clip(positional(2, VoiceTarget::OneShot, R), clip)
            .unwrap(),
        None
    );
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
}

#[test]
fn t_aud_03_sine_gain_and_pan_at_character_feet_and_headings() {
    use crate::listener::Pan;
    use std::f32::consts::{FRAC_PI_2, PI, SQRT_2, TAU};

    let samples: [f32; 48] = std::array::from_fn(|i| (i as f32 * TAU / 48.0).sin());
    let clip = Pcm::new(samples).clip();
    let listener = Listener {
        feet: [10.0, 3.0, -10.0],
        heading: 0.0,
    };
    for pan in [Pan::EqualPower, Pan::Linear] {
        let curve = Attenuation {
            max_distance: 200.0,
            pan,
            rear_gain: 0.75,
            ..Default::default()
        };
        let mut mixer = Mixer::new(
            Config {
                attenuation: curve,
                ..Config::default()
            },
            Settings::default(),
        )
        .unwrap();
        for (heading, position, level, angle_fraction) in [
            (0.0, listener.feet, 1.0, 0.5),
            (0.0, [10.0, 3.0, -9.5], 1.0, 0.5),
            (0.0, [10.0, 3.0, -8.0], 0.5, 0.5),
            (0.0, [10.0, 7.0, -10.0], 0.25, 0.5),
            (0.0, [6.0, 3.0, -10.0], 0.25, 0.0),
            (0.0, [14.0, 3.0, -10.0], 0.25, 1.0),
            (0.0, [8.0, 5.0, -10.0], 1.0 / (2.0 * SQRT_2), 0.25),
            (FRAC_PI_2, [12.0, 3.0, -8.0], 1.0 / (2.0 * SQRT_2), 0.25),
            (0.0, [10.0, 3.0, -14.0], 0.75 / 4.0, 0.5),
            (0.0, [10.0, 3.0, 190.0], 1.0 / 200.0, 0.5),
            (0.0, [10.0, 3.0, 191.0], 0.0, 0.5),
        ] {
            let listener = Listener { heading, ..listener };
            mixer.set_listener(listener);
            let mut play = positional(1, VoiceTarget::OneShot, position);
            play.gain = 0.5;
            mixer.play_clip(play, clip.clone()).unwrap();
            let expected = match pan {
                Pan::EqualPower => {
                    let (left, right) = (angle_fraction * PI / 2.0).sin_cos();
                    [left, right]
                }
                Pan::Linear => [angle_fraction, 1.0 - angle_fraction],
            };
            for (actual, sample) in render::<48>(&mut mixer).into_iter().zip(samples) {
                for (channel, gain) in actual.into_iter().zip(expected) {
                    assert!(
                        (channel - 0.5 * level * gain * sample).abs() < 1e-6,
                        "{pan:?} at {position:?} with heading {heading}"
                    );
                }
            }
        }

        mixer.set_listener(listener);
        let play = positional(1, VoiceTarget::OneShot, listener.feet);
        mixer.play_clip(play, Pcm::new([1.0; 2]).clip()).unwrap();
        let center = match pan {
            Pan::EqualPower => 1.0 / SQRT_2,
            Pan::Linear => 0.5,
        };
        let [first] = render::<1>(&mut mixer);
        assert_eq!(first, [center; 2]);
        mixer.set_listener(Listener {
            feet: [10.0, 3.0, -8.0],
            ..listener
        });
        let [second] = render::<1>(&mut mixer);
        assert_eq!(second, [0.5 * 0.75 * center; 2]);
    }

    let curve = Attenuation {
        min_distance: 2.0,
        rolloff: 0.5,
        max_distance: 8.0,
        ..Attenuation::default()
    };
    assert_eq!(
        listener.spatial_gain([10.0, 7.0, -10.0], curve).distance,
        2.0 / 3.0
    );
}

#[test]
fn aud_002_groups_switches_and_linear_background_gain() {
    let settings = Settings {
        master_volume: 0.5,
        music_volume: 0.5,
        effects_volume: 0.25,
        ambience_volume: 0.125,
        mute_in_background: true,
        ..Settings::default()
    };
    let mut mixer = Mixer::new(Config::default(), settings).unwrap();
    let pcm = Pcm::new([1.0]);
    let mut ambience = positional(2, VoiceTarget::Effect { asset: 2 }, L);
    ambience.group = Group::Ambience;
    ambience.looping = Some(true);
    let effects = Play {
        looping: Some(true),
        ..positional(3, VoiceTarget::Effect { asset: 3 }, L)
    };
    let music = Play::new(1, VoiceTarget::Stream { slot: 1 }, Group::Music);
    mixer.play_stream(music, Box::new(pcm.clone())).unwrap();
    mixer.play_clip(effects, pcm.clone().clip()).unwrap();
    mixer.play_clip(ambience, pcm.clone().clip()).unwrap();
    assert_eq!(render::<1>(&mut mixer), [[0.4375, 0.25]]);
    mixer.set_settings(Settings {
        effects: false,
        ..settings
    });
    assert_eq!(mixer.play_clip(effects, pcm.clone().clip()).unwrap(), None);
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    mixer.set_settings(settings);
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    mixer.set_settings(Settings {
        background: true,
        ..settings
    });
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    NullOutput.advance(&mut mixer, 4_799);
    assert_eq!(render::<1>(&mut mixer), [[0.125; 2]]);
    NullOutput.advance(&mut mixer, 4_799);
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    mixer.set_settings(settings);
    NullOutput.advance(&mut mixer, 4_800);
    assert_eq!(render::<1>(&mut mixer), [[0.125; 2]]);
    mixer.set_settings(Settings {
        music: false,
        ..settings
    });
    assert_eq!(mixer.play_stream(music, Box::new(pcm.clone())).unwrap(), None);
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    mixer.set_settings(settings);
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    mixer.play_clip(effects, pcm.clip()).unwrap();
    assert_eq!(render::<1>(&mut mixer)[0][1], 0.0);
}

#[test]
fn aud_002_slider_moves_limit_gain_change_to_one_percent_per_ten_ms() {
    let mut mixer = mixer();
    let play = Play::new(1, VoiceTarget::Stream { slot: 1 }, Group::Music);
    mixer.play_stream(play, Box::new(Pcm::new([1.0; 1024]))).unwrap();
    mixer.set_settings(Settings {
        music_volume: 0.0,
        effect_distance: 0,
        ..Settings::default()
    });
    let block = render::<960>(&mut mixer);
    assert!((block[479][0] - 0.99).abs() < 1e-6);
    assert!((block[959][0] - 0.98).abs() < 1e-6);
    assert_eq!(mixer.settings().effect_distance, 20);
}

#[test]
fn aud_021_hall_tail_is_optional_and_switch_resets_it() {
    for reverb in [Reverb::Off, Reverb::Hall] {
        let mut mixer = Mixer::new(
            Config {
                reverb,
                ..Config::default()
            },
            Settings::default(),
        )
        .unwrap();
        let play = Play::new(1, VoiceTarget::Ui, Group::Effects);
        let pcm = Pcm::new([1.0]).clip();
        mixer.play_clip(play, pcm.clone()).unwrap();
        assert_eq!(render::<1>(&mut mixer), [[1.0; 2]]);
        NullOutput.advance(&mut mixer, 1_422);
        assert_eq!(
            render::<1>(&mut mixer),
            [[if reverb == Reverb::Hall { 0.04 } else { 0.0 }; 2]]
        );
        mixer.set_settings(Settings {
            effects: false,
            ..Settings::default()
        });
        mixer.set_settings(Settings::default());
        assert!(render::<3_000>(&mut mixer).into_iter().all(|frame| frame == ZERO));
    }
}

#[test]
fn aud_003_stream_decodes_in_bounded_blocks_and_reports_source_errors() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FailingSource(Arc<AtomicUsize>);

    impl PcmSource for FailingSource {
        fn sample_rate(&self) -> u32 {
            SAMPLE_RATE
        }
        fn channels(&self) -> u16 {
            1
        }
        fn loop_points(&self) -> Option<Range<u64>> {
            None
        }
        fn seek_frame(&mut self, frame: u64) -> io::Result<()> {
            assert_eq!(frame, 0);
            Ok(())
        }
        fn read_frames(&mut self, destination: &mut [f32]) -> io::Result<usize> {
            assert!(destination.len() <= 512);
            if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                destination.fill(0.125);
                Ok(destination.len())
            } else {
                Err(io::Error::from(io::ErrorKind::InvalidData))
            }
        }
    }

    let mut mixer = mixer();
    let reads = Arc::new(AtomicUsize::new(0));
    let stream = Play::new(1, VoiceTarget::Stream { slot: 1 }, Group::Music);
    let id = mixer
        .play_stream(stream, Box::new(FailingSource(reads.clone())))
        .unwrap()
        .unwrap();
    let ui = Play::new(2, VoiceTarget::Ui, Group::Effects);
    mixer.play_clip(ui, Pcm::new([0.25; 514]).clip()).unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert_eq!(render::<512>(&mut mixer), [[0.375; 2]; 512]);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert_eq!(render::<2>(&mut mixer), [[0.25; 2]; 2]);
    assert_eq!(reads.load(Ordering::Relaxed), 2);
    assert!(!mixer.is_playing(id));
    let (sound, error) = mixer.take_stream_error().unwrap();
    assert_eq!((sound, error.kind()), (1, io::ErrorKind::InvalidData));
}

#[test]
fn aud_003_mixing_retains_headroom_until_the_final_output() {
    let mut mixer = mixer();
    let mut play = Play::new(1, VoiceTarget::Ui, Group::Effects);
    play.gain = 0.25;
    mixer.play_clip(play, Pcm::new([2.0, f32::NAN]).clip()).unwrap();
    assert_eq!(render::<2>(&mut mixer), [[0.5; 2], ZERO]);

    for sound_id in 1..=4 {
        let play = Play::new(sound_id, VoiceTarget::Ui, Group::Effects);
        mixer.play_clip(play, Pcm::new([f32::MAX]).clip()).unwrap();
    }
    assert_eq!(render::<1>(&mut mixer), [[1.0; 2]]);
}

#[test]
fn t_aud_02_centred_one_shots_overlap_and_release() {
    let mut mixer = mixer();
    let play = Play::new(1, VoiceTarget::UiOneShot, Group::Effects);
    let clip = Pcm::new([0.125, 0.25]).clip();
    let first = mixer.play_clip(play, clip.clone()).unwrap().unwrap();
    assert_eq!(render::<1>(&mut mixer), [[0.125; 2]]);
    let second = mixer.play_clip(play, clip).unwrap().unwrap();
    assert_ne!(first, second);
    assert_eq!(render::<3>(&mut mixer), [[0.375; 2], [0.25; 2], ZERO]);
    assert!(!mixer.is_playing(first));
    assert!(!mixer.is_playing(second));
}

/// ENG-068, T-ENG-10: a sound whose clip is ready 0.3 s after its request starts then, from its beginning; one
/// that is not ready 1 s after its request is dropped and counted, even once its clip arrives. Both are playing
/// to the caller while they wait.
#[test]
fn t_eng_10_a_late_sound_plays_within_sound_late_max_and_is_dropped_and_counted_beyond_it() {
    let mut mixer = mixer();
    assert_eq!(mixer.late_max(), DEFAULT_LATE_MAX);
    assert_eq!(DEFAULT_LATE_MAX, Duration::from_millis(500));
    let soon = LoadingClip::new();
    let slow = LoadingClip::new();
    let early = mixer
        .play_load(
            Play::new(1, VoiceTarget::UiOneShot, Group::Effects),
            ClipLoad::Loading(soon.clone()),
        )
        .unwrap()
        .unwrap();
    let late = mixer
        .play_load(
            Play::new(2, VoiceTarget::UiOneShot, Group::Effects),
            ClipLoad::Loading(slow.clone()),
        )
        .unwrap()
        .unwrap();
    assert_ne!(early, late);
    assert!(mixer.is_playing(early) && mixer.is_playing(late));
    assert_eq!(mixer.waiting(), 2);
    assert_eq!(render::<1>(&mut mixer), [ZERO]);

    NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) * 3 / 10 - 1);
    soon.finish(Ok(Pcm::new([0.25, 0.5]).clip()));
    assert_eq!(render::<3>(&mut mixer), [[0.25; 2], [0.5; 2], ZERO]);
    assert!(!mixer.is_playing(early), "a late sound plays once, then ends");
    assert_eq!(mixer.late_dropped(), 0);
    assert!(mixer.is_playing(late));

    NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) * 7 / 10);
    slow.finish(Ok(Pcm::new([0.25, 0.5]).clip()));
    assert_eq!(render::<2>(&mut mixer), [ZERO; 2]);
    assert!(!mixer.is_playing(late));
    assert_eq!(mixer.waiting(), 0);
    assert_eq!(mixer.late_dropped(), 1);

    // engine.sound_late_max 0: a clip that is not ready at the request's own frame is dropped.
    mixer.set_late_max(Duration::ZERO);
    let never = LoadingClip::new();
    mixer
        .play_load(
            Play::new(3, VoiceTarget::Ui, Group::Effects),
            ClipLoad::Loading(never.clone()),
        )
        .unwrap();
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    never.finish(Ok(Pcm::new([0.25]).clip()));
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    assert_eq!(mixer.late_dropped(), 2);
}

/// ENG-068 with AUD-002 and AUD-011: a waiting play is stopped by its voice ID and dropped when its group is
/// switched off; a failed load drops its play without counting it late; a clip already loaded plays at once.
#[test]
fn eng_068_waiting_plays_stop_follow_the_switches_and_drop_failed_loads() {
    let mut mixer = mixer();
    let switched = LoadingClip::new();
    mixer
        .play_load(
            Play::new(2, VoiceTarget::Ui, Group::Effects),
            ClipLoad::Loading(switched.clone()),
        )
        .unwrap();
    let settings = mixer.settings();
    mixer.set_settings(Settings {
        effects: false,
        ..settings
    });
    mixer.set_settings(settings);
    let stopped = LoadingClip::new();
    let id = mixer
        .play_load(
            positional(1, VoiceTarget::OneShot, L),
            ClipLoad::Loading(stopped.clone()),
        )
        .unwrap()
        .unwrap();
    mixer.stop(id, Duration::ZERO);
    assert!(!mixer.is_playing(id));
    let failed = LoadingClip::new();
    mixer
        .play_load(
            Play::new(3, VoiceTarget::Ui, Group::Effects),
            ClipLoad::Loading(failed.clone()),
        )
        .unwrap();
    for clip in [&stopped, &switched] {
        clip.finish(Ok(Pcm::new([0.25]).clip()));
    }
    failed.finish(Err(io::Error::other("synthetic failure")));
    assert_eq!(render::<2>(&mut mixer), [ZERO; 2]);
    assert_eq!((mixer.waiting(), mixer.late_dropped()), (0, 0));

    let ready = LoadingClip::new();
    ready.finish(Ok(Pcm::new([0.5]).clip()));
    mixer
        .play_load(
            Play::new(4, VoiceTarget::Ui, Group::Effects),
            ClipLoad::Loading(ready),
        )
        .unwrap()
        .unwrap();
    assert_eq!(mixer.waiting(), 0);
    assert_eq!(render::<1>(&mut mixer), [[0.5; 2]]);
    let stream = Play::new(5, VoiceTarget::Stream { slot: 1 }, Group::Music);
    assert!(
        mixer
            .play_load(stream, ClipLoad::Loading(LoadingClip::new()))
            .is_err()
    );
}

/// ENG-050, ENG-067: a sound asked to play is held by its voice. A clip's or a load's hold stays with the play while
/// it waits and with its voice while it plays, and goes when the voice ends, is stopped, or its play is dropped
/// late.
#[test]
fn eng_067_a_voice_keeps_its_clips_hold_until_it_ends() {
    let mut mixer = mixer();
    let holders = |hold: &Arc<()>| Arc::strong_count(hold) - 1;

    // A ready clip: held while its voice plays, released when it ends.
    let ready = Arc::new(());
    let clip = Pcm::new([0.25, 0.5]).clip().held(ready.clone());
    mixer
        .play_load(
            Play::new(1, VoiceTarget::UiOneShot, Group::Effects),
            ClipLoad::Ready(clip),
        )
        .unwrap()
        .unwrap();
    assert_eq!(holders(&ready), 1, "the playing voice holds it");
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    assert_eq!(holders(&ready), 1);
    render::<2>(&mut mixer);
    assert_eq!(holders(&ready), 0, "released when the voice ends");

    // A load: held while its play waits and by the voice it starts, until that ends.
    let waiting = Arc::new(());
    let loading = LoadingClip::new();
    mixer
        .play_load(
            Play::new(2, VoiceTarget::UiOneShot, Group::Effects),
            ClipLoad::Loading(loading.clone().held(waiting.clone())),
        )
        .unwrap()
        .unwrap();
    assert_eq!(holders(&waiting), 1, "the waiting play holds it");
    render::<1>(&mut mixer);
    assert_eq!(holders(&waiting), 1);
    loading.finish(Ok(Pcm::new([0.25, 0.5]).clip()));
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    assert_eq!(holders(&waiting), 1, "the started voice holds it");
    render::<2>(&mut mixer);
    assert_eq!(holders(&waiting), 0, "released when the voice ends");

    // A stopped voice and a play dropped late release theirs at once.
    let stopped = Arc::new(());
    let looping = Pcm::new([0.25, 0.5]).clip().held(stopped.clone());
    let mut play = positional(3, VoiceTarget::OneShot, L);
    play.looping = Some(true);
    let id = mixer.play_clip(play, looping).unwrap().unwrap();
    render::<4>(&mut mixer);
    assert_eq!(holders(&stopped), 1, "a looping voice holds it while it plays");
    mixer.stop(id, Duration::ZERO);
    assert_eq!(holders(&stopped), 0);
    let dropped = Arc::new(());
    mixer.set_late_max(Duration::ZERO);
    mixer
        .play_load(
            Play::new(4, VoiceTarget::UiOneShot, Group::Effects),
            ClipLoad::Loading(LoadingClip::new().held(dropped.clone())),
        )
        .unwrap();
    render::<2>(&mut mixer);
    assert_eq!(mixer.late_dropped(), 1);
    assert_eq!(holders(&dropped), 0);
}

/// ENG-050, ENG-067: music and ambience streams are held by their voices. A feed's hold stays with the play while
/// the feed opens and with its voice while it plays and while it fades out, and goes when the fade-out ends, when a
/// stream that does not loop ends, or when a play still opening is replaced.
#[test]
fn eng_067_a_stream_voice_keeps_its_feeds_hold_until_its_fade_out_ends() {
    let mut mixer = mixer();
    let worker = Worker::new();
    let holders = |hold: &Arc<()>| Arc::strong_count(hold) - 1;
    let play = Play::new(1, VoiceTarget::Stream { slot: 6 }, Group::Music);

    // Opening, playing, fading: held throughout; released when the fade-out ends.
    let faded = Arc::new(());
    let (feed, fill) = worker.feed(true);
    let id = mixer.play_feed(play, feed.held(faded.clone())).unwrap().unwrap();
    assert_eq!(holders(&faded), 1, "the play waiting for its open holds it");
    render::<2>(&mut mixer);
    fill.open(Ok(Box::new(Pcm::new([0.25; 8])))).unwrap();
    render::<4>(&mut mixer);
    assert_eq!(holders(&faded), 1, "the playing voice holds it");
    mixer.stop(id, fade(4));
    render::<2>(&mut mixer);
    assert!(mixer.is_playing(id));
    assert_eq!(holders(&faded), 1, "the fading voice holds it");
    render::<4>(&mut mixer);
    assert!(!mixer.is_playing(id));
    assert_eq!(holders(&faded), 0, "released when the fade-out ends");

    // A stream that does not loop: released at its end.
    let ended = Arc::new(());
    let mut once = play;
    once.looping = Some(false);
    let (feed, fill) = worker.feed(once.loops());
    fill.open(Ok(Box::new(Pcm::new([0.25; 3])))).unwrap();
    let id = mixer.play_feed(once, feed.held(ended.clone())).unwrap().unwrap();
    render::<2>(&mut mixer);
    assert_eq!(holders(&ended), 1);
    render::<2>(&mut mixer);
    assert!(!mixer.is_playing(id));
    assert_eq!(holders(&ended), 0, "released when the stream ends");

    // A play still opening, replaced by a newer one on its slot: released at once.
    let replaced = Arc::new(());
    let (feed, _fill) = worker.feed(true);
    mixer.play_feed(play, feed.held(replaced.clone())).unwrap();
    let (feed, _newer) = worker.feed(true);
    mixer.play_feed(play, feed).unwrap();
    assert_eq!(holders(&replaced), 0);
}

/// A source that counts its reads, to show which side of a feed decodes.
struct CountedSource {
    pcm: Pcm,
    reads: Arc<std::sync::atomic::AtomicUsize>,
}

impl PcmSource for CountedSource {
    fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }
    fn channels(&self) -> u16 {
        1
    }
    fn loop_points(&self) -> Option<Range<u64>> {
        self.pcm.points.clone()
    }
    fn read_frames(&mut self, destination: &mut [f32]) -> io::Result<usize> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.pcm.read_frames(destination)
    }
    fn seek_frame(&mut self, frame: u64) -> io::Result<()> {
        self.pcm.seek_frame(frame)
    }
}

/// A feed whose refills wait in a queue until the test, standing in for a worker, runs them.
struct Worker {
    refills: Arc<std::sync::Mutex<Vec<StreamRefill>>>,
}

impl Worker {
    fn new() -> Self {
        Self {
            refills: Arc::default(),
        }
    }

    fn feed(&self, looping: bool) -> (StreamFeed, StreamFill) {
        let refills = Arc::clone(&self.refills);
        StreamFeed::new(
            looping,
            Arc::new(move |refill| refills.lock().unwrap().push(refill)),
        )
    }

    /// Runs the queued refills; returns how many there were.
    fn run(&self) -> usize {
        let refills = std::mem::take(&mut *self.refills.lock().unwrap());
        let count = refills.len();
        refills.into_iter().for_each(StreamRefill::run);
        count
    }
}

fn counted(pcm: Pcm) -> (Box<dyn PcmSource>, Arc<std::sync::atomic::AtomicUsize>) {
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let source = CountedSource {
        pcm,
        reads: Arc::clone(&reads),
    };
    (Box::new(source), reads)
}

/// AUD-003, ENG-042: a fed stream's voice ID is returned at once and the voice waits, silent, until a worker has
/// opened it; from then on rendering only copies what workers decoded, which stays at least `STREAM_AHEAD` ahead
/// of playback while refills run as the voice asks for them. Loop points and the end of a stream that does not
/// loop play as on a decoder the mixer pulls from.
#[test]
fn aud_003_a_fed_stream_plays_only_what_workers_decoded_and_stays_1_s_ahead() {
    use std::sync::atomic::Ordering;

    let mut mixer = mixer();
    let worker = Worker::new();
    let play = Play::new(1, VoiceTarget::Stream { slot: 10 }, Group::Music);
    let (feed, fill) = worker.feed(play.loops());
    let mut pcm = Pcm::new([0.125, 0.25, 0.5, 0.75]);
    pcm.points = Some(1..3);
    let (source, reads) = counted(pcm);
    let id = mixer.play_feed(play, feed).unwrap().unwrap();
    assert!(mixer.is_playing(id));
    assert_eq!((mixer.opening(), mixer.voice_counts().0), (1, 0));
    assert_eq!(
        render::<2>(&mut mixer),
        [ZERO; 2],
        "nothing plays before the open"
    );

    fill.open(Ok(source)).unwrap();
    let opened = reads.load(Ordering::Relaxed);
    assert!(opened > 0);
    assert!(mixer.stream_ahead(id).unwrap() >= STREAM_AHEAD);
    assert_eq!(
        render::<6>(&mut mixer),
        [[0.125; 2], [0.25; 2], [0.5; 2], [0.25; 2], [0.5; 2], [0.25; 2]],
        "starts from the beginning and wraps at the loop end"
    );
    assert_eq!(mixer.opening(), 0);

    // Ten seconds of playback in 0.1 s steps: the voice asks for refills, and never has less than STREAM_AHEAD.
    let mut refills = 0;
    for _ in 0..100 {
        let before = reads.load(Ordering::Relaxed);
        NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) / 10);
        assert_eq!(reads.load(Ordering::Relaxed), before, "rendering never decodes");
        assert!(mixer.stream_ahead(id).unwrap() >= STREAM_AHEAD);
        refills += worker.run();
    }
    assert!(refills >= 10, "{refills} refills");
    assert!(mixer.is_playing(id));

    // Without refills the feed runs dry and plays silence rather than ending.
    NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) * 3);
    assert_eq!(mixer.stream_ahead(id), Some(Duration::ZERO));
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    assert!(mixer.is_playing(id));
    worker.run();
    assert_ne!(render::<1>(&mut mixer), [ZERO]);

    // A play that does not loop plays the whole stream once, then ends.
    let mut once = play;
    once.looping = Some(false);
    let (feed, fill) = worker.feed(once.loops());
    let mut pcm = Pcm::new([0.125, 0.25, 0.5, 0.75]);
    pcm.points = Some(1..3);
    fill.open(Ok(counted(pcm).0)).unwrap();
    let id = mixer.play_feed(once, feed).unwrap().unwrap();
    assert_eq!(
        render::<5>(&mut mixer),
        [[0.125; 2], [0.25; 2], [0.5; 2], [0.75; 2], ZERO]
    );
    assert!(!mixer.is_playing(id));
    assert_eq!(worker.run(), 0, "an ended stream asks for no refills");
    assert!(mixer.take_stream_error().is_none());
}

/// AUD-003 with AUD-011 and AUD-012: a stream play waiting for its open is stopped by its ID, with or without a
/// fade, and its decoder is told to stop; one that opens later starts with its fade-in; a new play on the slot
/// keeps the slot's ID and the playing voice until it starts; a failed open drops the play.
#[test]
fn aud_003_a_stream_waiting_for_its_open_stops_fades_in_and_restarts_under_its_id() {
    let mut mixer = mixer();
    let worker = Worker::new();
    let play = Play::new(1, VoiceTarget::Stream { slot: 4 }, Group::Music);

    for fade_out in [Duration::ZERO, Duration::from_secs(1)] {
        let (feed, fill) = worker.feed(true);
        let id = mixer.play_feed(play, feed).unwrap().unwrap();
        mixer.stop(id, fade_out);
        assert!(!mixer.is_playing(id));
        assert_eq!(mixer.opening(), 0);
        assert!(fill.is_abandoned(), "the opener can stop");
        fill.open(Ok(Box::new(Pcm::new([1.0; 8])))).unwrap();
        assert_eq!(render::<2>(&mut mixer), [ZERO; 2]);
        assert!(!mixer.is_playing(id));
    }

    let mut fading = play;
    fading.gain = 0.5;
    fading.fade_in = fade(4);
    let (feed, fill) = worker.feed(true);
    let id = mixer.play_feed(fading, feed).unwrap().unwrap();
    NullOutput.advance(&mut mixer, 100);
    fill.open(Ok(Box::new(Pcm::new([1.0; 8])))).unwrap();
    assert_eq!(
        render::<3>(&mut mixer),
        [0.0, 0.125, 0.25].map(|gain| [gain; 2]),
        "the fade-in starts with the voice"
    );
    mixer.stop(id, fade(3));
    assert_eq!(
        render::<4>(&mut mixer),
        [0.375, 0.375 * (1.0 - 1.0 / 3.0), 0.375 * (1.0 - 2.0 / 3.0), 0.0].map(|gain| [gain; 2])
    );
    assert!(!mixer.is_playing(id));

    // Restart on a playing slot: the old voice plays until the new one opens, under the same ID.
    let (feed, fill) = worker.feed(true);
    fill.open(Ok(Box::new(Pcm::new([0.25; 8])))).unwrap();
    let id = mixer.play_feed(play, feed).unwrap().unwrap();
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    let (feed, fill) = worker.feed(true);
    assert_eq!(mixer.play_feed(play, feed).unwrap(), Some(id));
    let (feed, replaced) = worker.feed(true);
    assert_eq!(mixer.play_feed(play, feed).unwrap(), Some(id));
    assert!(
        fill.is_abandoned(),
        "the newer play replaced the one still opening"
    );
    assert_eq!(render::<1>(&mut mixer), [[0.25; 2]]);
    replaced.open(Ok(Box::new(Pcm::new([0.5; 8])))).unwrap();
    assert_eq!(render::<1>(&mut mixer), [[0.5; 2]]);
    assert_eq!(mixer.voice_counts().0, 1);
    mixer.stop(id, Duration::ZERO);
    assert!(!mixer.is_playing(id));

    // A failed open, or an opener that ends without opening, drops the play; the opener reports it.
    let (feed, fill) = worker.feed(true);
    let failed = mixer.play_feed(play, feed).unwrap().unwrap();
    assert!(fill.open(Err(io::Error::other("synthetic failure"))).is_err());
    let (feed, fill) = worker.feed(true);
    let other = Play::new(2, VoiceTarget::Stream { slot: 5 }, Group::Music);
    let dropped = mixer.play_feed(other, feed).unwrap().unwrap();
    drop(fill);
    assert_eq!(render::<1>(&mut mixer), [ZERO]);
    assert!(!mixer.is_playing(failed) && !mixer.is_playing(dropped));
    assert!(mixer.take_stream_error().is_none());

    // A stream waiting for its open follows its group's switch.
    let (feed, _fill) = worker.feed(true);
    let switched = mixer.play_feed(play, feed).unwrap().unwrap();
    let settings = mixer.settings();
    mixer.set_settings(Settings {
        music: false,
        ..settings
    });
    assert!(!mixer.is_playing(switched));
    assert_eq!(mixer.opening(), 0);
}
