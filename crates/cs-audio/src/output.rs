//! Offline and device playback at 48 kHz stereo (AUD-001, AUD-003).

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::mixer::{GroupFrame, Mixer, SAMPLE_RATE, StereoFrame, sum_groups};

#[cfg(feature = "device")]
mod device;
#[cfg(test)]
mod tests;

#[cfg(feature = "device")]
pub use device::{CpalBackend, output_devices};

const SILENCE: StereoFrame = [0.0; 2];
const BLOCK_FRAMES: usize = 256;
const QUEUE_FRAMES: usize = 2048;
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// What [`output_devices`] reads of each device (PLAT-062).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceDetail {
    /// Names, the default mark and each device's default configuration. Reading a configuration opens the device,
    /// so this is for `--diagnostics`, where the client plays nothing.
    Configs,
    /// Names and the default mark only. Opens no device, so it is safe while the client's own output is open.
    NamesOnly,
}

/// The platform's audio output devices, for PLAT-062's diagnostics report ([`output_devices`] with the `device`
/// feature).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevices {
    /// The audio host (API) the devices belong to, such as `ALSA` or `WASAPI`.
    pub host: String,
    /// The host's output devices, in its order.
    pub devices: Vec<OutputDeviceInfo>,
}

/// One audio output device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDeviceInfo {
    /// The device's name.
    pub name: String,
    /// Whether it is the host's default output device, which playback opens.
    pub default: bool,
    /// Its default output configuration, or why it could not be read; `None` when it was not read
    /// ([`DeviceDetail::NamesOnly`]).
    pub config: Option<Result<OutputConfigInfo, String>>,
}

/// An output device's default configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputConfigInfo {
    /// Frames per second.
    pub sample_rate: u32,
    /// Channels per frame.
    pub channels: u16,
    /// The sample format, such as `f32` or `i16`.
    pub format: String,
}

/// Describes each of `devices` in order: its `name`, whether it `is_default`, and, only with
/// [`DeviceDetail::Configs`], its default `config`. With [`DeviceDetail::NamesOnly`] `config` is never called.
#[cfg_attr(not(feature = "device"), allow(dead_code))]
fn describe_devices<D>(
    devices: impl IntoIterator<Item = D>,
    detail: DeviceDetail,
    name: impl Fn(&D) -> String,
    is_default: impl Fn(&D) -> bool,
    config: impl Fn(&D) -> Result<OutputConfigInfo, String>,
) -> Vec<OutputDeviceInfo> {
    devices
        .into_iter()
        .map(|device| OutputDeviceInfo {
            name: name(&device),
            default: is_default(&device),
            config: match detail {
                DeviceDetail::Configs => Some(config(&device)),
                DeviceDetail::NamesOnly => None,
            },
        })
        .collect()
}

/// Renders exact output frames into a caller-owned buffer. Mixer time is independent of wall time.
#[derive(Debug, Default)]
pub struct OfflineOutput;

impl OfflineOutput {
    pub fn render(&mut self, mixer: &mut Mixer, frames: &mut [StereoFrame]) {
        mixer.render(frames);
    }
}

/// Advances the same mixer clock and playback state without retaining the samples.
#[derive(Debug, Default)]
pub struct NullOutput;

impl NullOutput {
    pub fn advance(&mut self, mixer: &mut Mixer, mut frames: u64) {
        let mut scratch = [SILENCE; BLOCK_FRAMES];
        while frames > 0 {
            let count = frames.min(BLOCK_FRAMES as u64) as usize;
            if let Some(block) = scratch.get_mut(..count) {
                mixer.render(block);
            }
            frames -= count as u64;
        }
    }
}

/// The device callback consumes pre-mixed stereo frames. Underruns output silence.
#[derive(Debug)]
pub struct OutputCallback {
    receiver: Consumer<QueuedFrame>,
    epochs: Arc<[AtomicU64; 3]>,
}

#[derive(Debug)]
struct QueuedFrame {
    groups: GroupFrame,
    epochs: [u64; 3],
}

impl QueuedFrame {
    fn stereo(mut self, epochs: [u64; 3]) -> StereoFrame {
        // Cancel only groups switched off since these samples were rendered.
        for (group, (rendered, current)) in self.groups.iter_mut().zip(self.epochs.into_iter().zip(epochs)) {
            if rendered != current {
                *group = [0.0; 2];
            }
        }
        sum_groups(self.groups)
    }
}

impl OutputCallback {
    /// Convert both channels into the device's sample type and write interleaved frames.
    /// The `convert` function supplied by a backend must be allocation-, lock- and I/O-free.
    pub fn write<T>(&mut self, interleaved: &mut [T], convert: impl Fn(f32) -> T) {
        let (frames, remainder) = interleaved.as_chunks_mut::<2>();
        for [left, right] in frames {
            let [l, r] = self.receiver.pop().map_or(SILENCE, |frame| {
                let epochs = self.epochs.each_ref().map(|epoch| epoch.load(Ordering::Acquire));
                frame.stereo(epochs)
            });
            *left = convert(l);
            *right = convert(r);
        }
        if let [last] = remainder {
            *last = convert(0.0);
        }
    }
}

/// Signal stream failure from a backend callback without touching the mixer or device.
#[derive(Debug, Clone, Default)]
pub struct OutputFailure(Arc<AtomicBool>);

impl OutputFailure {
    pub fn report(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn failed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Native stream creation, or a fake backend for headless recovery tests.
pub trait OutputBackend {
    type Device: PartialEq;
    type Stream;

    /// Identity of the current default output. Called on the worker.
    fn default_device(&mut self) -> io::Result<Option<Self::Device>>;

    /// Starts a 48 kHz stereo stream. Dropping the returned guard must close the stream.
    fn open(
        &mut self,
        device: &Self::Device,
        callback: OutputCallback,
        failure: OutputFailure,
    ) -> io::Result<Self::Stream>;
}

struct Connection<B: OutputBackend> {
    device: B::Device,
    _stream: B::Stream,
    producer: Producer<QueuedFrame>,
    epochs: Arc<[AtomicU64; 3]>,
    failure: OutputFailure,
}

/// Produces frames for a native or fake callback, with fallback to the null backend.
///
/// Call `service` on the mixer owner thread every few milliseconds. Device discovery, stream
/// creation and decoding run there, outside the device callback and the game update loop.
pub struct RealtimeOutput<B: OutputBackend> {
    backend: B,
    connection: Option<Connection<B>>,
    until_probe: Duration,
    null: NullOutput,
    fractional_frames: u128,
    device_error: Option<io::Error>,
}

impl<B: OutputBackend> std::fmt::Debug for RealtimeOutput<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealtimeOutput")
            .field("connected", &self.is_connected())
            .field("until_probe", &self.until_probe)
            .field("device_error", &self.device_error)
            .finish_non_exhaustive()
    }
}

impl<B: OutputBackend> RealtimeOutput<B> {
    #[must_use]
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            connection: None,
            until_probe: Duration::ZERO,
            null: NullOutput,
            fractional_frames: 0,
            device_error: None,
        }
    }

    /// Opens the default device now, as the client's start-up does (ENG-130), rather than at the first
    /// [`Self::service`]. With no device, or when opening fails, the output stays silent, the error waits in
    /// [`Self::take_device_error`], and `service` tries again as it always does.
    pub fn open(&mut self) {
        self.until_probe = PROBE_INTERVAL;
        if let Err(error) = self.probe() {
            self.device_error = Some(error);
        }
    }

    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connection.is_some()
    }

    pub fn take_device_error(&mut self) -> Option<io::Error> {
        self.device_error.take()
    }

    /// Service the queue. `elapsed` is the time since the previous call, or zero at startup.
    pub fn service(&mut self, mixer: &mut Mixer, elapsed: Duration) {
        self.until_probe = self.until_probe.saturating_sub(elapsed);
        if self
            .connection
            .as_ref()
            .is_some_and(|c| c.failure.failed() || c.producer.is_abandoned())
        {
            self.connection = None;
            self.until_probe = Duration::ZERO;
            self.device_error = Some(io::Error::other("audio output stream lost"));
        }
        if self.connection.is_none() {
            let nanos = elapsed.as_nanos() * u128::from(SAMPLE_RATE) + self.fractional_frames;
            let frames = u64::try_from(nanos / NANOS_PER_SECOND).unwrap_or(u64::MAX);
            self.fractional_frames = nanos % NANOS_PER_SECOND;
            self.null.advance(mixer, frames);
        }
        if self.until_probe.is_zero() {
            self.until_probe = PROBE_INTERVAL;
            if let Err(error) = self.probe() {
                self.device_error = Some(error);
            }
        }
        if let Some(connection) = &mut self.connection {
            self.fractional_frames = 0;
            let epochs = mixer.group_epochs();
            for (shared, epoch) in connection.epochs.iter().zip(epochs) {
                shared.store(epoch, Ordering::Release);
            }
            fill_queue(&mut connection.producer, mixer, epochs);
        }
    }

    fn probe(&mut self) -> io::Result<()> {
        let device = match self.backend.default_device() {
            Ok(device) => device,
            Err(error) => {
                self.connection = None;
                return Err(error);
            }
        };
        if self.connection.as_ref().map(|c| &c.device) == device.as_ref() {
            return Ok(());
        }
        self.connection = None;
        if let Some(device) = device {
            let (producer, receiver) = RingBuffer::new(QUEUE_FRAMES);
            let failure = OutputFailure::default();
            let epochs = Arc::new(std::array::from_fn(|_| AtomicU64::new(0)));
            let callback = OutputCallback {
                receiver,
                epochs: epochs.clone(),
            };
            let stream = self.backend.open(&device, callback, failure.clone())?;
            self.connection = Some(Connection {
                device,
                _stream: stream,
                producer,
                epochs,
                failure,
            });
        }
        Ok(())
    }
}

fn fill_queue(producer: &mut Producer<QueuedFrame>, mixer: &mut Mixer, epochs: [u64; 3]) {
    // Snapshot the free space so work per service remains bounded if the device is catching up.
    for _ in 0..producer.slots() {
        let groups = mixer.render_groups();
        // The consumer can only free slots, so the snapshotted space is still available.
        let _ = producer.push(QueuedFrame { groups, epochs });
    }
}
