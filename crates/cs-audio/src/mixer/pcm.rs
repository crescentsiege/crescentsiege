use std::{
    any::Any,
    io,
    ops::Range,
    sync::{Arc, OnceLock},
};

use crate::{PcmSource, SoundBuffer};

use super::{SAMPLE_RATE, StereoFrame};

const BLOCK_FRAMES: usize = 512;

pub(super) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(super) fn channels(rate: u32, channels: u16) -> io::Result<usize> {
    if rate == SAMPLE_RATE && matches!(channels, 1 | 2) {
        Ok(usize::from(channels))
    } else {
        Err(invalid("mixer PCM must be mono or stereo at 48 kHz"))
    }
}

pub(super) fn loop_points(points: Option<Range<u64>>) -> io::Result<Option<Range<u64>>> {
    if points.as_ref().is_some_and(|range| range.start >= range.end) {
        return Err(invalid("empty or reversed PCM loop range"));
    }
    Ok(points)
}

pub(super) fn stereo(samples: &[f32]) -> StereoFrame {
    match samples {
        [mono] => [*mono, *mono],
        [left, right] => [*left, *right],
        _ => [0.0; 2],
    }
    .map(|value| if value.is_finite() { value } else { 0.0 })
}

/// What a voice keeps while it plays or waits for its clip or its stream's open, dropped when the voice ends (a
/// fade-out's end included) or its play is dropped: an asset provider's hold on the clip's or stream's entry, so
/// that the entry stays referenced while a voice has it (ENG-050, ENG-067: sounds asked to play, and music and
/// ambience streams, are held by their voices).
pub type Hold = Arc<dyn Any + Send + Sync>;

/// Prepared PCM for a short sound. Prepare it once per asset and give its clones to voices.
#[derive(Clone)]
pub struct Clip {
    buffer: Arc<dyn SoundBuffer>,
    channels: usize,
    frames: usize,
    points: Range<usize>,
    hold: Option<Hold>,
}

impl std::fmt::Debug for Clip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clip")
            .field("channels", &self.channels)
            .field("frames", &self.frames)
            .field("loop_points", &self.points)
            .field("held", &self.hold.is_some())
            .finish_non_exhaustive()
    }
}

impl Clip {
    pub fn new(buffer: Arc<dyn SoundBuffer>) -> io::Result<Self> {
        let channels = channels(buffer.sample_rate(), buffer.channels())?;
        let length = buffer.samples().len();
        if length == 0 || !length.is_multiple_of(channels) {
            return Err(invalid("empty or incomplete PCM frames"));
        }
        let frames = length / channels;
        let points = loop_points(buffer.loop_points())?.unwrap_or(0..frames as u64);
        if points.end > frames as u64 {
            return Err(invalid("PCM loop range extends past the clip"));
        }
        Ok(Self {
            buffer,
            channels,
            frames,
            points: points.start as usize..points.end as usize,
            hold: None,
        })
    }

    /// The clip with `hold`, which the voice that plays it keeps until it ends ([`Hold`]).
    #[must_use]
    pub fn held(mut self, hold: Hold) -> Self {
        self.hold = Some(hold);
        self
    }

    pub(super) fn frame(&self, cursor: &mut usize, looping: bool) -> Option<(StereoFrame, bool)> {
        let end = if looping { self.points.end } else { self.frames };
        if *cursor >= end {
            if !looping {
                return None;
            }
            *cursor = self.points.start;
        }
        let offset = *cursor * self.channels;
        let samples = self.buffer.samples().get(offset..offset + self.channels)?;
        *cursor += 1;
        Some((stereo(samples), !looping && *cursor == end))
    }
}

/// A short sound that is being read and decoded off the frame thread (ENG-042, ENG-068). Clones share one
/// result: the loader gives it once with [`Self::finish`], and the mixer starts the plays that wait for it.
#[derive(Clone, Default)]
pub struct LoadingClip {
    result: Arc<OnceLock<Result<Clip, String>>>,
    hold: Option<Hold>,
}

impl std::fmt::Debug for LoadingClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadingClip")
            .field("result", &self.result)
            .field("held", &self.hold.is_some())
            .finish()
    }
}

impl LoadingClip {
    pub fn new() -> Self {
        Self::default()
    }

    /// This load with `hold`, which a play waiting for it keeps, and then the voice it starts ([`Hold`]). Clones
    /// made before share the result without the hold.
    #[must_use]
    pub fn held(mut self, hold: Hold) -> Self {
        self.hold = Some(hold);
        self
    }

    /// Gives the load's result. Only the first call counts.
    pub fn finish(&self, result: io::Result<Clip>) {
        let _ = self.result.set(result.map_err(|error| error.to_string()));
    }

    /// The load's result, or `None` while it runs. A clip read through a held load carries its hold.
    pub fn result(&self) -> Option<io::Result<Clip>> {
        self.result.get().map(|result| {
            result
                .clone()
                .map(|clip| match &self.hold {
                    Some(hold) => clip.held(Arc::clone(hold)),
                    None => clip,
                })
                .map_err(io::Error::other)
        })
    }

    pub fn is_finished(&self) -> bool {
        self.result.get().is_some()
    }
}

/// What an asset provider has for a short sound: its clip, or the load that will give it (ENG-068).
#[derive(Debug, Clone)]
pub enum ClipLoad {
    Ready(Clip),
    Loading(LoadingClip),
}

impl From<Clip> for ClipLoad {
    fn from(clip: Clip) -> Self {
        Self::Ready(clip)
    }
}

pub(super) struct Stream {
    source: Box<dyn PcmSource>,
    block: Vec<f32>,
    channels: usize,
    points: Option<Range<u64>>,
    /// Absolute cursor of the decoder, which is ahead of the playback cursor.
    decoded: u64,
    offset: usize,
    length: usize,
}

impl Stream {
    pub(super) fn new(mut source: Box<dyn PcmSource>) -> io::Result<Self> {
        let channels = channels(source.sample_rate(), source.channels())?;
        let points = loop_points(source.loop_points())?;
        source.seek_frame(0)?;
        Ok(Self {
            source,
            block: vec![0.0; BLOCK_FRAMES * channels],
            channels,
            points,
            decoded: 0,
            offset: 0,
            length: 0,
        })
    }

    fn fill(&mut self, end: Option<u64>) -> io::Result<()> {
        let capacity = end.map_or(BLOCK_FRAMES, |end| {
            end.saturating_sub(self.decoded).min(BLOCK_FRAMES as u64) as usize
        });
        self.offset = 0;
        self.length = 0;
        if capacity == 0 {
            return Ok(());
        }
        let Some(buffer) = self.block.get_mut(..capacity * self.channels) else {
            return Err(invalid("invalid PCM stream block size"));
        };
        let count = self.source.read_frames(buffer)?;
        if count > capacity {
            return Err(invalid("PCM source exceeded the requested frame count"));
        }
        self.decoded = self
            .decoded
            .checked_add(count as u64)
            .ok_or_else(|| invalid("PCM stream cursor overflow"))?;
        self.length = count * self.channels;
        Ok(())
    }

    pub(super) fn frame(&mut self, looping: bool) -> io::Result<Option<StereoFrame>> {
        if self.offset == self.length {
            let points = self.points.clone().filter(|_| looping);
            let end = points.as_ref().map(|range| range.end);
            self.fill(end)?;
            if self.length == 0 && looping {
                if end.is_some_and(|end| self.decoded < end) {
                    return Err(invalid("PCM stream ended before its loop end"));
                }
                let start = points.map_or(0, |range| range.start);
                self.source.seek_frame(start)?;
                self.decoded = start;
                self.fill(end)?;
            }
        }
        if self.offset == self.length {
            return Ok(None);
        }
        let next = self.offset + self.channels;
        let frame = self.block.get(self.offset..next).map(stereo);
        self.offset = next;
        Ok(frame)
    }
}
