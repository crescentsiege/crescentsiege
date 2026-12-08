use std::{
    io::{self, Cursor, SeekFrom},
    sync::Arc,
};

use claxon::frame::FrameReader;
use cs_formats::audio::{AudioCodec, AudioHeader, FlacHeader, MAX_DURATION_SECONDS, MIX_RATE, OpusHeader};
use ogg::reading::PacketReader;
use opus::MSDecoder;

use super::invalid_data;

#[derive(Debug)]
pub(super) enum Codec {
    Opus(Opus),
    Flac(Flac),
}

impl Codec {
    pub fn new(bytes: Arc<[u8]>, header: &AudioHeader) -> io::Result<Self> {
        match header.codec {
            AudioCodec::Opus(opus) => Ok(Self::Opus(Opus::new(bytes, header, opus)?)),
            AudioCodec::Flac(flac) => Ok(Self::Flac(Flac::new(bytes, header, flac))),
        }
    }

    /// Produces the next nonempty chunk of native-rate PCM, or an empty chunk at EOF.
    pub fn next_chunk(&mut self, output: &mut Vec<f32>) -> io::Result<()> {
        output.clear();
        match self {
            Self::Opus(source) => source.next_chunk(output),
            Self::Flac(source) => source.next_chunk(output),
        }
    }
}

pub(super) struct Opus {
    packets: PacketReader<Cursor<Arc<[u8]>>>,
    decoder: MSDecoder,
    channels: usize,
    pre_skip: usize,
    remaining: u64,
}

impl std::fmt::Debug for Opus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opus")
            .field("channels", &self.channels)
            .field("pre_skip", &self.pre_skip)
            .field("remaining", &self.remaining)
            .finish_non_exhaustive()
    }
}

impl Opus {
    fn new(bytes: Arc<[u8]>, header: &AudioHeader, opus: OpusHeader) -> io::Result<Self> {
        let channels = usize::from(header.channels);
        let mapping = opus
            .mapping
            .get(..channels)
            .ok_or_else(|| invalid_data("Opus channel mapping"))?;
        let decoder =
            MSDecoder::new(MIX_RATE, opus.streams, opus.coupled_streams, mapping).map_err(invalid_data)?;
        let mut packets = PacketReader::new(Cursor::new(bytes));
        packets.seek_bytes(SeekFrom::Start(opus.first_audio_page as u64))?;
        Ok(Self {
            packets,
            decoder,
            channels,
            pre_skip: usize::from(opus.pre_skip),
            remaining: header.frames.ok_or_else(|| invalid_data("Opus duration"))?,
        })
    }

    fn next_chunk(&mut self, output: &mut Vec<f32>) -> io::Result<()> {
        while let Some(packet) = self.packets.read_packet().map_err(invalid_data)? {
            // An Opus packet has at most 120 ms of audio at 48 kHz.
            output.resize(5760 * self.channels, 0.0);
            let decoded = self
                .decoder
                .decode_float(&packet.data, output, false)
                .map_err(invalid_data)?;
            let skip = self.pre_skip.min(decoded);
            self.pre_skip -= skip;
            let keep = ((decoded - skip) as u64).min(self.remaining) as usize;
            self.remaining -= keep as u64;
            if skip != 0 {
                output.copy_within(skip * self.channels..(skip + keep) * self.channels, 0);
            }
            output.truncate(keep * self.channels);
            if keep != 0 {
                return Ok(());
            }
        }
        if self.remaining != 0 || self.pre_skip != 0 {
            return Err(invalid_data("Opus PCM does not match its granule positions"));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct Flac {
    input: Cursor<Arc<[u8]>>,
    buffer: Vec<i32>,
    channels: u32,
    rate: u32,
    bits_per_sample: u8,
    max_block_size: u32,
    frame_limit: u64,
    declared_frames: Option<u64>,
    loop_end: u64,
    position: u64,
}

impl Flac {
    fn new(bytes: Arc<[u8]>, header: &AudioHeader, flac: FlacHeader) -> Self {
        let mut input = Cursor::new(bytes);
        input.set_position(flac.first_frame as u64);
        Self {
            input,
            buffer: Vec::new(),
            channels: u32::from(header.channels),
            rate: header.sample_rate,
            bits_per_sample: flac.bits_per_sample,
            max_block_size: u32::from(flac.max_block_size),
            frame_limit: MAX_DURATION_SECONDS * u64::from(header.sample_rate),
            declared_frames: header.frames,
            loop_end: header.loop_points.as_ref().map_or(0, |range| range.end),
            position: 0,
        }
    }

    fn next_chunk(&mut self, output: &mut Vec<f32>) -> io::Result<()> {
        self.check_frame_header()?;
        let block = FrameReader::new(&mut self.input)
            .read_next_or_eof(std::mem::take(&mut self.buffer))
            .map_err(invalid_data)?;
        let Some(block) = block else {
            if self.position < self.loop_end || self.declared_frames.is_some_and(|n| self.position != n) {
                return Err(invalid_data(
                    "FLAC ended before its declared sample count or loop end",
                ));
            }
            return Ok(());
        };

        let frames = block.duration();
        self.position += u64::from(frames);
        if self.position > self.declared_frames.unwrap_or(self.frame_limit) {
            return Err(invalid_data(
                "FLAC exceeds its declared sample count or the duration limit",
            ));
        }
        if block.channels() != self.channels || frames > self.max_block_size {
            return Err(invalid_data("FLAC frame does not match STREAMINFO"));
        }
        let scale = 1.0 / (1_u32 << (self.bits_per_sample - 1)) as f32;
        output.reserve(block.len() as usize);
        for frame in 0..frames {
            for channel in 0..self.channels {
                output.push(block.sample(channel, frame) as f32 * scale);
            }
        }
        self.buffer = block.into_buffer();
        Ok(())
    }

    fn check_frame_header(&self) -> io::Result<()> {
        let bytes = self
            .input
            .get_ref()
            .get(self.input.position() as usize..)
            .ok_or_else(|| invalid_data("FLAC frame position"))?;
        let (rate, layout, rest) = match bytes {
            [] => return Ok(()),
            [0xff, 0xf8 | 0xf9, rate, layout, rest @ ..] => (*rate, *layout, rest),
            _ => return Err(invalid_data("FLAC audio frame header")),
        };
        let channels = match layout >> 4 {
            0 => 1,
            1 | 8..=10 => 2,
            _ => return Err(invalid_data("FLAC audio frame channel assignment")),
        };
        let depth = match (layout >> 1) & 7 {
            0 => self.bits_per_sample,
            1 => 8,
            2 => 12,
            4 => 16,
            5 => 20,
            6 => 24,
            7 => 32,
            _ => return Err(invalid_data("FLAC audio frame bit depth")),
        };
        if channels != self.channels
            || depth != self.bits_per_sample
            || frame_rate(rate, rest, self.rate)? != self.rate
        {
            return Err(invalid_data("FLAC audio frame settings differ from STREAMINFO"));
        }
        Ok(())
    }
}

fn frame_rate(code: u8, rest: &[u8], default: u32) -> io::Result<u32> {
    match code & 15 {
        0 => Ok(default),
        1 => Ok(88_200),
        2 => Ok(176_400),
        3 => Ok(192_000),
        4 => Ok(8_000),
        5 => Ok(16_000),
        6 => Ok(22_050),
        7 => Ok(24_000),
        8 => Ok(32_000),
        9 => Ok(44_100),
        10 => Ok(48_000),
        11 => Ok(96_000),
        12..=14 => {
            let first = rest.first().ok_or_else(|| invalid_data("FLAC frame number"))?;
            let number_len = first.leading_ones().max(1);
            let block_size_len = match code >> 4 {
                6 => 1,
                7 => 2,
                _ => 0,
            };
            let extra = rest
                .get((number_len + block_size_len) as usize..)
                .ok_or_else(|| invalid_data("FLAC frame rate offset"))?;
            match (code & 15, extra) {
                (12, [khz, ..]) => Ok(u32::from(*khz) * 1000),
                (13, [hi, lo, ..]) => Ok(u32::from(u16::from_be_bytes([*hi, *lo]))),
                (14, [hi, lo, ..]) => Ok(u32::from(u16::from_be_bytes([*hi, *lo])) * 10),
                _ => Err(invalid_data("FLAC frame rate")),
            }
        }
        _ => Err(invalid_data("FLAC frame rate")),
    }
}
