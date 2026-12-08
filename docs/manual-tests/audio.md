# Audio manual checks

T-AUD-06 physical output recovery (AUD-001, AUD-003, TST-026). Run on a Linux
machine with PipeWire and two output sinks, including a removable USB
audio device. Start with low volume. The probe plays a generated 440 Hz tone.

## Build a probe

From the engine worktree root, create a temporary Cargo project.

```sh
probe=$(mktemp -d)
mkdir "$probe/src"
cat > "$probe/Cargo.toml" <<EOF_MANIFEST
[package]
name = "audio-probe"
version = "0.1.0"
edition = "2024"

[features]
device = ["cs-audio/device"]

[dependencies]
cs-audio = { path = "$(pwd)/crates/cs-audio" }
EOF_MANIFEST
```

Save the following as `$probe/src/main.rs`.

```rust
use std::{io, ops::Range, sync::Arc};

use cs_audio::{
    SoundBuffer,
    mixer::{Clip, Config, Group, Mixer, Play, SAMPLE_RATE, Settings, VoiceTarget},
    output::OfflineOutput,
};

struct Tone(Vec<f32>);

impl SoundBuffer for Tone {
    fn sample_rate(&self) -> u32 { SAMPLE_RATE }
    fn channels(&self) -> u16 { 1 }
    fn samples(&self) -> &[f32] { &self.0 }
    fn loop_points(&self) -> Option<Range<u64>> { None }
}

fn main() -> io::Result<()> {
    let path = std::env::args_os().nth(1).ok_or_else(|| {
        io::Error::other("pass an output path or --device")
    })?;
    let tone = (0..1_200)
        .map(|i| 0.12 * (i as f32 * std::f32::consts::TAU * 440.0 / SAMPLE_RATE as f32).sin())
        .collect();
    let clip = Clip::new(Arc::new(Tone(tone)))?;
    let mut mixer = Mixer::new(Config::default(), Settings::default())?;
    let mut play = Play::new(1, VoiceTarget::Effect { asset: 1 }, Group::Effects);
    play.looping = Some(true);
    play.position = Some([1.0, 0.0, 0.0]);
    mixer.play_clip(play, clip.clone())?;
    if path == "--device" {
        #[cfg(feature = "device")]
        return device(mixer);
        #[cfg(not(feature = "device"))]
        return Err(io::Error::other("rebuild with --features device"));
    }

    use std::io::Write;
    let mut out = io::BufWriter::new(std::fs::File::create(path)?);
    let mut frames = vec![[0.0; 2]; SAMPLE_RATE as usize];
    for x in [1.0, -1.0] {
        play.position = Some([x, 0.0, 0.0]);
        mixer.play_clip(play, clip.clone())?;
        OfflineOutput.render(&mut mixer, &mut frames);
        for frame in &frames {
            for sample in frame {
                out.write_all(&sample.to_le_bytes())?;
            }
        }
    }
    out.flush()
}

#[cfg(feature = "device")]
fn device(mut mixer: Mixer) -> io::Result<()> {
    use std::time::{Duration, Instant};
    use cs_audio::output::{CpalBackend, RealtimeOutput};

    let mut output = RealtimeOutput::new(CpalBackend::default());
    let mut last = Instant::now();
    let mut next_status = last;
    loop {
        let now = Instant::now();
        output.service(&mut mixer, now.duration_since(last));
        last = now;
        if let Some(error) = output.take_device_error() {
            eprintln!("{error}");
        }
        if now >= next_status {
            eprintln!("frame {} connected {}", mixer.frame(), output.is_connected());
            next_status = now + Duration::from_secs(1);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
```

## Offline render

```sh
cargo +1.100.1 run --manifest-path "$probe/Cargo.toml" -- "$probe/pan.f32"
ffmpeg -f f32le -ar 48000 -ac 2 -i "$probe/pan.f32" -c:a pcm_s16le "$probe/pan.wav"
```

The file has two seconds of 48 kHz stereo. The tone is on the left for the
first second and on the right for the second. Each inactive channel is digital
silence.

## PipeWire unplug and default change

1. Use `wpctl status` to find both sinks and set the USB sink as default with
   `wpctl set-default <sink-id>`. Confirm the USB sink receives audio.
2. Run `cargo +1.100.1 run --manifest-path "$probe/Cargo.toml" --features device -- --device`.
   Expect a continuous tone and an increasing frame counter.
3. Unplug the USB device mid-tone. With an available fallback sink, confirm the
   tone resumes there. PipeWire may move the stream directly. If the native stream
   fails, the probe reports the loss and reopens the default. The process keeps
   running and the clock continues.
4. Reconnect the USB device and change the default back to it. Confirm the tone
   follows the device without restarting the probe.
5. Repeat with no playback sink available. Expect silence while no sink is
   available. Restore a sink and confirm audible recovery. Record a routing
   failure or severity of any dropout with the result. Stop the probe with
   Ctrl-C.

| Check | Date and PipeWire version | Result |
|---|---|---|
| Unplug, fallback, reconnect and change default | | Unverified, needs a person |
| Start or run with no output, then restore a sink | | Unverified, needs a person |
