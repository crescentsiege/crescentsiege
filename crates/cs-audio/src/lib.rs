//! Shared PCM interfaces and playback modules (specs/1B and 25).

use std::{io, ops::Range};

// Compile the codec and mixer dependencies while their modules are being implemented.
#[cfg(feature = "device")]
use cpal as _;
use {claxon as _, ogg as _, opus as _, rtrb as _, rubato as _};

pub mod decode;
pub mod game;
pub mod listener;
pub mod mixer;
pub mod output;

pub use game::log::{SoundLog, VoiceKind};

/// A seekable source of interleaved `f32` PCM (AUF-001, AUF-003, AUD-003).
/// Decoders are read and sought off the audio callback thread.
pub trait PcmSource: Send {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;

    /// Loop points as a start-inclusive, end-exclusive range of source frames.
    fn loop_points(&self) -> Option<Range<u64>>;

    /// Reads whole frames, returning their count. Each frame contains one sample per channel.
    /// The destination length must be a multiple of the channel count. Zero frames from a
    /// nonempty destination indicates end of stream.
    fn read_frames(&mut self, destination: &mut [f32]) -> io::Result<usize>;

    /// Moves the source cursor to an absolute frame index.
    fn seek_frame(&mut self, frame: u64) -> io::Result<()>;
}

/// Immutable interleaved PCM that voices can share for a fully decoded sound (AUD-003).
pub trait SoundBuffer: Send + Sync {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    fn samples(&self) -> &[f32];

    /// Loop points as a start-inclusive, end-exclusive range of buffer frames (AUF-003).
    fn loop_points(&self) -> Option<Range<u64>>;
}
