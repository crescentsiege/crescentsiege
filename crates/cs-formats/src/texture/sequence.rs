//! Strict format version 1 TOML texture sequences.

use serde::Deserialize;

pub use super::{ASSET_KIND, FORMAT_VERSION};

pub const MAX_SEQUENCE_BYTES: usize = 1024 * 1024;
pub const MAX_FRAMES: usize = 16_384;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum LoopMode {
    Loop,
    Once,
    PingPong,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sequence(Descriptor);

impl Sequence {
    pub fn frames(&self) -> &[String] {
        &self.0.frames
    }

    pub fn frame_rate(&self) -> f64 {
        self.0.frame_rate
    }

    pub fn loop_mode(&self) -> LoopMode {
        self.0.loop_mode
    }
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("texture sequence exceeds the {MAX_SEQUENCE_BYTES}-byte limit")]
    TooLarge,
    #[error("texture sequence is not UTF-8: {0}")]
    Utf8(#[from] std::str::Utf8Error),
    #[error("texture sequence TOML: {0}")]
    Toml(#[from] Box<toml::de::Error>),
    #[error("texture sequence frames must have between 1 and {MAX_FRAMES} entries")]
    FrameCount,
    #[error("texture sequence frames[{0}] is not a valid asset ID")]
    AssetId(usize),
    #[error("texture sequence frame_rate must be finite and positive")]
    Rate,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    frames: Vec<String>,
    frame_rate: f64,
    loop_mode: LoopMode,
}

pub fn parse(bytes: &[u8]) -> Result<Sequence, Error> {
    if bytes.len() > MAX_SEQUENCE_BYTES {
        return Err(Error::TooLarge);
    }
    let seq: Descriptor = toml::from_str(std::str::from_utf8(bytes)?).map_err(Box::new)?;
    if seq.frames.is_empty() || seq.frames.len() > MAX_FRAMES {
        return Err(Error::FrameCount);
    }
    if !seq.frame_rate.is_finite() || seq.frame_rate <= 0.0 {
        return Err(Error::Rate);
    }
    for (index, id) in seq.frames.iter().enumerate() {
        if !valid_asset_id(id) {
            return Err(Error::AssetId(index));
        }
    }
    Ok(Sequence(seq))
}

pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    parse(bytes).map(|_| ())
}

// The packaging crate depends on cs-formats, so apply the PKG-010 grammar here.
fn valid_asset_id(id: &str) -> bool {
    id.len() <= 255
        && id.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
        })
}

/// Frame index at the supplied elapsed time in seconds. Invalid clock values select frame 0.
pub fn frame_at(seq: &Sequence, time_seconds: f64) -> usize {
    let count = seq.frames().len();
    if count <= 1 || !time_seconds.is_finite() || time_seconds <= 0.0 {
        return 0;
    }
    let elapsed_frames = time_seconds * seq.frame_rate();
    if seq.loop_mode() == LoopMode::Once {
        return (elapsed_frames as usize).min(count - 1);
    }
    let period = match seq.loop_mode() {
        LoopMode::PingPong => 2 * (count - 1),
        _ => count,
    };
    let phase = if elapsed_frames.is_finite() {
        elapsed_frames.floor() % period as f64
    } else {
        // Reduce the clock before multiplying if the original product overflowed.
        let period_seconds = period as f64 / seq.frame_rate();
        ((time_seconds % period_seconds) * seq.frame_rate()).floor() % period as f64
    };
    let frame = phase as usize;
    if seq.loop_mode() == LoopMode::PingPong {
        frame.min(period - frame)
    } else {
        frame
    }
}
