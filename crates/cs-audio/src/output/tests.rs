use super::*;
use crate::mixer::{Config, Group, Play, Settings, VoiceTarget, tests::Pcm};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[derive(Default)]
struct FakeBackend {
    default: Option<u8>,
    fail_open: bool,
    opens: usize,
}

struct FakeStream {
    callback: OutputCallback,
    failure: OutputFailure,
}

impl OutputBackend for FakeBackend {
    type Device = u8;
    type Stream = FakeStream;

    fn default_device(&mut self) -> io::Result<Option<Self::Device>> {
        Ok(self.default)
    }

    fn open(
        &mut self,
        _: &Self::Device,
        callback: OutputCallback,
        failure: OutputFailure,
    ) -> io::Result<Self::Stream> {
        self.opens += 1;
        if self.fail_open {
            return Err(io::Error::other("fake open failed"));
        }
        Ok(FakeStream { callback, failure })
    }
}

fn callback(output: &mut RealtimeOutput<FakeBackend>, samples: &mut [f32]) {
    let stream = &mut output.connection.as_mut().unwrap()._stream;
    assert_no_alloc::assert_no_alloc(|| stream.callback.write(samples, |sample| sample));
}

#[test]
fn t_aud_06_device_loss_retries_and_preserves_playback_with_allocation_free_callback() {
    let mut output = RealtimeOutput::new(FakeBackend {
        default: Some(1),
        ..FakeBackend::default()
    });
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    let make_sample = |frame: usize| (frame % 1021 + 1) as f32 / 2048.0;
    let pcm = Pcm::new((0..48_000).map(make_sample).collect::<Vec<_>>());
    let play = Play::new(1, VoiceTarget::Stream { slot: 1 }, Group::Music);
    let id = mixer.play_stream(play, Box::new(pcm)).unwrap().unwrap();
    output.service(&mut mixer, Duration::ZERO);
    assert_eq!(mixer.frame(), QUEUE_FRAMES as u64);
    let mut samples = [0.0; 5];
    callback(&mut output, &mut samples);
    assert_eq!(
        samples,
        [
            make_sample(0),
            make_sample(0),
            make_sample(1),
            make_sample(1),
            0.0
        ]
    );

    // The first recovery attempt fails while the old device is still being reported.
    output.backend.fail_open = true;
    let failure = &output.connection.as_ref().unwrap()._stream.failure;
    assert_no_alloc::assert_no_alloc(|| failure.report());
    output.service(&mut mixer, Duration::from_millis(5));
    assert!(!output.is_connected());
    assert_eq!(output.backend.opens, 2);
    assert_eq!(
        output.take_device_error().unwrap().to_string(),
        "fake open failed"
    );
    let after_loss = QUEUE_FRAMES as u64 + 240;
    assert_eq!(mixer.frame(), after_loss);

    // The OS eventually returns a different default. The clock ticks while silent.
    output.backend.default = Some(2);
    output.backend.fail_open = false;
    output.service(&mut mixer, Duration::from_millis(100));
    assert!(!output.is_connected());
    assert_eq!(mixer.frame(), after_loss + 4_800);
    output.service(&mut mixer, Duration::from_millis(150));
    assert!(output.is_connected());
    assert_eq!(output.backend.opens, 3);
    assert!(mixer.is_playing(id));
    callback(&mut output, &mut samples);
    let resumed = (after_loss + 12_000) as usize;
    assert_eq!(
        samples,
        [
            make_sample(resumed),
            make_sample(resumed),
            make_sample(resumed + 1),
            make_sample(resumed + 1),
            0.0
        ]
    );

    // A changed default replaces a still-healthy stream, without rebuilding the mixer.
    output.backend.default = Some(3);
    let expected = mixer.frame() as usize;
    output.service(&mut mixer, PROBE_INTERVAL);
    assert_eq!(output.backend.opens, 4);
    callback(&mut output, &mut samples);
    assert_eq!(samples[0], make_sample(expected));

    // Underflow and conversion to the device's integer format are guarded too.
    let mut drain = [0i16; QUEUE_FRAMES * 2 + 1];
    let callback = &mut output.connection.as_mut().unwrap()._stream.callback;
    assert_no_alloc::assert_no_alloc(|| callback.write(&mut drain, |x| (x * 32767.0) as i16));
    assert_eq!(&drain[QUEUE_FRAMES * 2 - 4..], &[0; 5]);
}

#[test]
fn t_aud_06_startup_without_a_device_uses_the_null_sample_clock() {
    let mut output = RealtimeOutput::new(FakeBackend::default());
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    output.service(&mut mixer, Duration::from_nanos(10_000));
    assert!(!output.is_connected());
    assert_eq!(mixer.frame(), 0);
    output.service(&mut mixer, Duration::from_nanos(11_000));
    assert_eq!(mixer.frame(), 1);
    assert_eq!(output.backend.opens, 0);
}

#[test]
fn aud_002_device_switch_cancels_just_the_muted_groups_already_queued() {
    let mut output = RealtimeOutput::new(FakeBackend {
        default: Some(1),
        ..FakeBackend::default()
    });
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    let music = Play::new(1, VoiceTarget::Stream { slot: 1 }, Group::Music);
    let effect = Play::new(2, VoiceTarget::Stream { slot: 2 }, Group::Effects);
    mixer.play_stream(music, Box::new(Pcm::new([0.25]))).unwrap();
    mixer.play_stream(effect, Box::new(Pcm::new([0.5]))).unwrap();
    output.service(&mut mixer, Duration::ZERO);
    let mut samples = [0.0; 2];
    callback(&mut output, &mut samples);
    assert_eq!(samples, [0.75; 2]);

    mixer.set_settings(Settings {
        effects: false,
        ..Settings::default()
    });
    output.service(&mut mixer, Duration::ZERO);
    callback(&mut output, &mut samples);
    assert_eq!(samples, [0.25; 2]);
    mixer.set_settings(Settings::default());
    output.service(&mut mixer, Duration::ZERO);
    callback(&mut output, &mut samples);
    assert_eq!(samples, [0.25; 2]);
}

/// PLAT-062: listing devices for the running client's report reads names and the default mark only and never
/// asks for a default configuration, which would open the device; `--diagnostics` reads each configuration.
#[test]
fn plat_062_names_only_listing_never_reads_a_device_configuration() {
    let config_reads = std::cell::Cell::new(0);
    let list = |detail| {
        describe_devices(
            ["Speakers", "Headset"],
            detail,
            |name| (*name).to_owned(),
            |name| *name == "Headset",
            |_| {
                config_reads.set(config_reads.get() + 1);
                Ok(OutputConfigInfo {
                    sample_rate: 48_000,
                    channels: 2,
                    format: "f32".into(),
                })
            },
        )
    };
    let names = list(DeviceDetail::NamesOnly);
    assert_eq!(config_reads.get(), 0);
    assert_eq!(
        names,
        [
            OutputDeviceInfo {
                name: "Speakers".into(),
                default: false,
                config: None,
            },
            OutputDeviceInfo {
                name: "Headset".into(),
                default: true,
                config: None,
            },
        ]
    );
    let configs = list(DeviceDetail::Configs);
    assert_eq!(config_reads.get(), 2);
    assert!(
        configs
            .iter()
            .all(|device| device.config.as_ref().is_some_and(Result::is_ok))
    );
}

/// ENG-130, AUD-001: start-up opens the default device before the mixer exists; the first `service` keeps that
/// stream. A failed open leaves the output silent with the error to report, and `service` retries it later.
#[test]
fn eng_130_aud_001_open_connects_the_device_before_the_first_service() {
    let mut output = RealtimeOutput::new(FakeBackend {
        default: Some(1),
        ..FakeBackend::default()
    });
    output.open();
    assert!(output.is_connected());
    assert_eq!(output.backend.opens, 1);
    assert!(output.take_device_error().is_none());
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    output.service(&mut mixer, Duration::from_millis(5));
    assert_eq!(output.backend.opens, 1);
    assert_eq!(mixer.frame(), QUEUE_FRAMES as u64);

    let mut output = RealtimeOutput::new(FakeBackend {
        default: Some(1),
        fail_open: true,
        ..FakeBackend::default()
    });
    output.open();
    assert!(!output.is_connected());
    assert_eq!(
        output.take_device_error().unwrap().to_string(),
        "fake open failed"
    );
    output.backend.fail_open = false;
    output.service(&mut mixer, PROBE_INTERVAL);
    assert!(output.is_connected());
    assert_eq!(output.backend.opens, 2);
}
