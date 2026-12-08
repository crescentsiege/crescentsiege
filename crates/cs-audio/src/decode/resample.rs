use std::io;

use cs_formats::audio::{AudioHeader, MIX_RATE};
use rubato::{Resampler, SincFixedOut, SincInterpolationParameters, SincInterpolationType, WindowFunction};

use super::{Codec, invalid_data};

const OUTPUT_CHUNK: usize = 512;

pub(super) fn scale_end(frames: u64, rate: u32) -> u64 {
    (frames * u64::from(MIX_RATE)).div_ceil(u64::from(rate))
}

pub(super) struct Resampling {
    sinc: SincFixedOut<f32>,
    channels: usize,
    rate: u32,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    native: Vec<f32>,
    native_offset: usize,
    native_frames: u64,
    emitted: u64,
    eof: bool,
}

impl std::fmt::Debug for Resampling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resampling")
            .field("rate", &self.rate)
            .field("emitted", &self.emitted)
            .finish_non_exhaustive()
    }
}

impl Resampling {
    pub fn for_header(header: &AudioHeader) -> io::Result<Option<Self>> {
        let rate = header.sample_rate;
        if rate == MIX_RATE {
            return Ok(None);
        }
        let channels = usize::from(header.channels);
        let ratio = f64::from(MIX_RATE) / f64::from(rate);
        let parameters = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: 0.95,
            oversampling_factor: 128,
            interpolation: SincInterpolationType::Linear,
            window: WindowFunction::BlackmanHarris2,
        };
        let sinc = SincFixedOut::new(ratio, 1.0, parameters, OUTPUT_CHUNK, channels).map_err(invalid_data)?;
        let input = sinc.input_buffer_allocate(true);
        let output = sinc.output_buffer_allocate(true);
        Ok(Some(Self {
            sinc,
            channels,
            rate,
            input,
            output,
            native: Vec::new(),
            native_offset: 0,
            native_frames: 0,
            emitted: 0,
            eof: false,
        }))
    }

    pub fn reset(&mut self) {
        self.sinc.reset();
        self.native.clear();
        self.native_offset = 0;
        self.native_frames = 0;
        self.emitted = 0;
        self.eof = false;
    }

    pub fn next_chunk(&mut self, codec: &mut Codec, output: &mut Vec<f32>) -> io::Result<()> {
        output.clear();
        // Fixed-output sinc requests lookahead up front. Its first output chunk
        // already starts at the input origin and needs no latency trim.
        self.fill_input(codec)?;
        let remaining = if self.eof {
            scale_end(self.native_frames, self.rate).saturating_sub(self.emitted)
        } else {
            u64::MAX
        };
        if remaining == 0 {
            return Ok(());
        }

        // Very low FLAC rates can need zero new input frames for a chunk.
        // The already-buffered samples still need to be interpolated.
        let active_channels = [true; 2]
            .get(..self.channels)
            .ok_or_else(|| invalid_data("resampler channel count"))?;
        let (_, produced) = self
            .sinc
            .process_into_buffer(&self.input, &mut self.output, Some(active_channels))
            .map_err(invalid_data)?;
        let keep = (produced as u64).min(remaining) as usize;
        self.emitted += keep as u64;
        let mut channels = self.output.iter().map(|data| {
            data.get(..keep)
                .ok_or_else(|| invalid_data("resampler output range"))
        });
        let first = channels
            .next()
            .transpose()?
            .ok_or_else(|| invalid_data("resampler channels"))?;
        if let Some(second) = channels.next().transpose()? {
            output.reserve(keep * 2);
            for (&left, &right) in first.iter().zip(second) {
                output.extend([left, right]);
            }
        } else {
            output.extend_from_slice(first);
        }
        Ok(())
    }

    fn fill_input(&mut self, codec: &mut Codec) -> io::Result<()> {
        let needed = self.sinc.input_frames_next();
        for channel in &mut self.input {
            channel.resize(needed, 0.0);
            channel.fill(0.0);
        }
        let mut filled = 0;
        while filled < needed && !self.eof {
            if self.native_offset == self.native.len() {
                codec.next_chunk(&mut self.native)?;
                self.native_offset = 0;
                if self.native.is_empty() {
                    self.eof = true;
                    break;
                }
            }
            let available = (self.native.len() - self.native_offset) / self.channels;
            let count = available.min(needed - filled);
            let end = self.native_offset + count * self.channels;
            let source = self
                .native
                .get(self.native_offset..end)
                .ok_or_else(|| invalid_data("resampler input range"))?;
            for (index, planar) in self.input.iter_mut().enumerate() {
                let output = planar
                    .get_mut(filled..filled + count)
                    .ok_or_else(|| invalid_data("resampler planar input range"))?;
                for (out, &sample) in output
                    .iter_mut()
                    .zip(source.iter().skip(index).step_by(self.channels))
                {
                    *out = sample;
                }
            }
            self.native_offset = end;
            self.native_frames += count as u64;
            filled += count;
        }
        Ok(())
    }
}
