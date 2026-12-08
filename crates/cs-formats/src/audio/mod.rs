//! Headless validation for packaged Ogg Opus and native FLAC (AUF-001, AUF-003, AUF-004).

mod comments;
mod flac;
mod ogg;

use std::ops::Range;

/// Maximum size of a compressed sound or music asset.
pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum declared or decoded playback duration.
pub const MAX_DURATION_SECONDS: u64 = 30 * 60;
/// Opus granule and engine mixer rate.
pub const MIX_RATE: u32 = 48_000;

/// Validated metadata. Sample counts and loop points are measured in frames per channel.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioHeader {
    pub codec: AudioCodec,
    pub channels: u16,
    pub sample_rate: u32,
    /// FLAC can leave its total sample count unspecified.
    pub frames: Option<u64>,
    pub loop_points: Option<Range<u64>>,
    pub gain_db: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioCodec {
    Opus(OpusHeader),
    Flac(FlacHeader),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusHeader {
    pub first_audio_page: usize,
    pub pre_skip: u16,
    /// Mandatory Opus header gain, in signed Q7.8 dB.
    pub output_gain: i16,
    pub streams: u8,
    pub coupled_streams: u8,
    /// The first `AudioHeader::channels` entries are used.
    pub mapping: [u8; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlacHeader {
    pub first_frame: usize,
    pub bits_per_sample: u8,
    pub max_block_size: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AudioError {
    #[error("audio asset exceeds 64 MiB")]
    FileSize,
    #[error("audio asset exceeds 30 minutes")]
    Duration,
    #[error("audio asset must have one or two channels, found {0}")]
    Channels(u16),
    #[error("expected Ogg Opus or native FLAC")]
    Format,
    #[error("truncated {0}")]
    Truncated(&'static str),
    #[error("invalid {0}")]
    Invalid(&'static str),
}

/// Validates an encoded asset's framing and metadata without decoding PCM.
/// Opus packet bodies and FLAC audio frames are checked by the runtime decoder.
pub fn validate(bytes: &[u8]) -> Result<AudioHeader, AudioError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(AudioError::FileSize);
    }
    if bytes.starts_with(b"OggS") {
        ogg::validate(bytes)
    } else if let Some(flac) = bytes.strip_prefix(b"fLaC") {
        flac::validate(flac)
    } else {
        Err(AudioError::Format)
    }
}

fn check_channels(channels: u16) -> Result<(), AudioError> {
    if (1..=2).contains(&channels) {
        Ok(())
    } else {
        Err(AudioError::Channels(channels))
    }
}

fn check_duration(frames: u64, rate: u32) -> Result<(), AudioError> {
    if frames > MAX_DURATION_SECONDS * u64::from(rate) {
        Err(AudioError::Duration)
    } else {
        Ok(())
    }
}

fn take<'a>(bytes: &mut &'a [u8], len: usize, field: &'static str) -> Result<&'a [u8], AudioError> {
    let (head, tail) = bytes.split_at_checked(len).ok_or(AudioError::Truncated(field))?;
    *bytes = tail;
    Ok(head)
}
