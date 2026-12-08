//! Decode packaged audio off the mixer callback thread (AUF-001, AUF-003, AUD-003).

mod codec;
mod resample;

use std::{collections::HashMap, hash::Hash, io, ops::Range, sync::Arc};

use cs_formats::audio::{self, AudioHeader, MIX_RATE};

use crate::{PcmSource, SoundBuffer};
use codec::Codec;
use resample::Resampling;

/// Decodes all PCM for a short sound. Use [`SoundCache`] to share it by asset identity.
pub fn decode(bytes: Arc<[u8]>) -> io::Result<DecodedSound> {
    let mut stream = StreamDecoder::new(bytes)?;
    let channels = usize::from(stream.channels());
    let mut samples = Vec::new();

    // Grow from actual decoded output. A forged duration cannot drive an allocation.
    while stream.prepare_chunk()? {
        let chunk = stream.chunk_remaining()?;
        samples.try_reserve(chunk.len()).map_err(io::Error::other)?;
        samples.extend_from_slice(chunk);
        stream.consume(chunk.len() / channels);
    }
    Ok(DecodedSound {
        channels: stream.channels(),
        samples,
        loop_points: stream.loop_points(),
    })
}

/// Immutable, interleaved 48 kHz PCM. All clones of an `Arc<DecodedSound>` share its storage.
#[derive(Debug)]
pub struct DecodedSound {
    channels: u16,
    samples: Vec<f32>,
    loop_points: Option<Range<u64>>,
}

impl SoundBuffer for DecodedSound {
    fn sample_rate(&self) -> u32 {
        MIX_RATE
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn samples(&self) -> &[f32] {
        &self.samples
    }

    fn loop_points(&self) -> Option<Range<u64>> {
        self.loop_points.clone()
    }
}

/// Holds one fully decoded buffer per asset identity for the lifetime of a package.
/// Own this on the loading side. Pass the returned arcs to voices.
#[derive(Debug)]
pub struct SoundCache<K> {
    buffers: HashMap<K, Arc<DecodedSound>>,
}

impl<K> Default for SoundCache<K> {
    fn default() -> Self {
        Self {
            buffers: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash> SoundCache<K> {
    /// Calls `read` and decodes only on a cache miss. Failed loads can be retried.
    pub fn get_or_decode(
        &mut self,
        key: K,
        read: impl FnOnce() -> io::Result<Arc<[u8]>>,
    ) -> io::Result<Arc<DecodedSound>> {
        use std::collections::hash_map::Entry;

        match self.buffers.entry(key) {
            Entry::Occupied(entry) => Ok(Arc::clone(entry.get())),
            Entry::Vacant(entry) => {
                let buffer = Arc::new(decode(read()?)?);
                entry.insert(Arc::clone(&buffer));
                Ok(buffer)
            }
        }
    }
}

/// Pulls interleaved 48 kHz PCM from shared compressed bytes using bounded decoder state.
///
/// Each stream has an independent cursor. For sample-exact backward seeks, the decoder
/// replays from the beginning, rebuilding the codec and resampler history on the caller's
/// thread. The caller controls loop wrapping using [`PcmSource::loop_points`].
#[derive(Debug)]
pub struct StreamDecoder {
    bytes: Arc<[u8]>,
    header: AudioHeader,
    codec: Codec,
    resampling: Option<Resampling>,
    gain: f64,
    position: u64,
    chunk: Vec<f32>,
    offset: usize,
    ended: bool,
    failed: bool,
}

impl StreamDecoder {
    pub fn new(bytes: Arc<[u8]>) -> io::Result<Self> {
        let header = audio::validate(&bytes).map_err(invalid_data)?;
        let codec = Codec::new(Arc::clone(&bytes), &header)?;
        let resampling = Resampling::for_header(&header)?;
        let codec_gain = match header.codec {
            audio::AudioCodec::Opus(opus) => f64::from(opus.output_gain) / 256.0,
            audio::AudioCodec::Flac(_) => 0.0,
        };
        let gain = 10_f64.powf((f64::from(header.gain_db) + codec_gain) / 20.0);
        Ok(Self {
            bytes,
            header,
            codec,
            resampling,
            gain,
            position: 0,
            chunk: Vec::new(),
            offset: 0,
            ended: false,
            failed: false,
        })
    }

    /// Declared length in 48 kHz frames, when available.
    pub fn frame_count(&self) -> Option<u64> {
        self.header
            .frames
            .map(|frames| resample::scale_end(frames, self.header.sample_rate))
    }

    fn prepare_chunk(&mut self) -> io::Result<bool> {
        if self.failed {
            return Err(invalid_data("decoder stopped after an error; seek to restart"));
        }
        if self.offset < self.chunk.len() {
            return Ok(true);
        }
        if self.ended {
            return Ok(false);
        }

        let result = match &mut self.resampling {
            Some(resampling) => resampling.next_chunk(&mut self.codec, &mut self.chunk),
            None => self.codec.next_chunk(&mut self.chunk),
        };
        if let Err(error) = result {
            self.failed = true;
            return Err(error);
        }

        self.offset = 0;
        self.ended = self.chunk.is_empty();
        if self.gain != 1.0 {
            let limit = f64::from(f32::MAX);
            for sample in &mut self.chunk {
                *sample = (f64::from(*sample) * self.gain).clamp(-limit, limit) as f32;
            }
        }
        Ok(!self.ended)
    }

    fn chunk_remaining(&self) -> io::Result<&[f32]> {
        self.chunk
            .get(self.offset..)
            .ok_or_else(|| invalid_data("PCM chunk cursor"))
    }

    fn consume(&mut self, frames: usize) {
        self.offset += frames * usize::from(self.header.channels);
        self.position += frames as u64;
    }

    fn rewind(&mut self) -> io::Result<()> {
        self.codec = Codec::new(Arc::clone(&self.bytes), &self.header)?;
        if let Some(resampling) = &mut self.resampling {
            resampling.reset();
        }
        self.position = 0;
        self.chunk.clear();
        self.offset = 0;
        self.ended = false;
        self.failed = false;
        Ok(())
    }
}

impl PcmSource for StreamDecoder {
    fn sample_rate(&self) -> u32 {
        MIX_RATE
    }

    fn channels(&self) -> u16 {
        self.header.channels
    }

    fn loop_points(&self) -> Option<Range<u64>> {
        let rate = self.header.sample_rate;
        self.header.loop_points.as_ref().map(|range| {
            let start = range.start * u64::from(MIX_RATE) / u64::from(rate);
            start..resample::scale_end(range.end, rate)
        })
    }

    fn read_frames(&mut self, destination: &mut [f32]) -> io::Result<usize> {
        let channels = usize::from(self.channels());
        if !destination.len().is_multiple_of(channels) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected whole PCM frames",
            ));
        }
        if destination.is_empty() || !self.prepare_chunk()? {
            return Ok(0);
        }

        let chunk = self.chunk_remaining()?;
        let count = chunk.len().min(destination.len());
        let source = chunk
            .get(..count)
            .ok_or_else(|| invalid_data("PCM source range"))?;
        let output = destination
            .get_mut(..count)
            .ok_or_else(|| invalid_data("PCM destination range"))?;
        output.copy_from_slice(source);
        let frames = count / channels;
        self.consume(frames);
        Ok(frames)
    }

    fn seek_frame(&mut self, frame: u64) -> io::Result<()> {
        let past_end = || io::Error::new(io::ErrorKind::InvalidInput, "seek beyond end of audio");
        if self.frame_count().is_some_and(|end| frame > end) {
            return Err(past_end());
        }
        if frame < self.position || self.failed {
            self.rewind()?;
        }
        while self.position < frame {
            if !self.prepare_chunk()? {
                return Err(past_end());
            }
            let buffered = self.chunk_remaining()?.len() / usize::from(self.channels());
            let skip = (frame - self.position).min(buffered as u64);
            self.consume(skip as usize);
        }
        Ok(())
    }
}

fn invalid_data(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests;
