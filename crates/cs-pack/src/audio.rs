//! Deterministic Opus encoding of package audio sources (AUF-002, ARCH-031).

use std::{
    io::{self, Cursor},
    ops::{Range, RangeInclusive},
    panic::AssertUnwindSafe,
};

use cs_formats::audio::{self, AudioCodec, AudioError, MAX_DURATION_SECONDS, MAX_FILE_BYTES, MIX_RATE};
use cs_pack_core::AssetId;
pub use cs_pack_core::folder::AudioSource;
use ogg::{
    reading::{OggReadError, PacketReader},
    writing::{PacketWriteEndInfo, PacketWriter},
};
use opus::{Application, Bitrate, Channels, Encoder};
use rubato::{
    Resampler, SincFixedOut, SincInterpolationType, WindowFunction, sinc_interpolator::ScalarInterpolator,
};
use symphonia::{
    core::{
        codecs::audio::{AudioDecoder, AudioDecoderOptions, well_known::CODEC_ID_VORBIS},
        formats::{FormatOptions, FormatReader, probe::Hint},
        io::MediaSourceStream,
        meta::{MetadataRevision, RawValue},
    },
    default::{get_codecs, get_probe},
};

use super::Result;

mod vorbis;
mod wav;

/// Allowed per-channel Opus bitrate in kbit/s.
pub const OPUS_BITRATE_PER_CHANNEL: RangeInclusive<u16> = 6..=256;

const FRAME_SIZE: usize = 960; // 20 ms at 48 kHz
const SERIAL: u32 = 1; // One logical stream per file.
const VENDOR: &[u8] = b"cs-pack";

/// Encode a WAV, Vorbis or native FLAC source as Opus. Uses bounded PCM buffers,
/// records the resolved settings and preserves CS loop and gain tags.
pub fn encode_opus(
    bytes: &[u8],
    source: &AssetId,
    format: AudioSource,
    bitrate_per_channel: u16,
) -> Result<Vec<u8>> {
    if !OPUS_BITRATE_PER_CHANNEL.contains(&bitrate_per_channel) {
        return Err("Opus bitrate out of range".into());
    }

    let (mut pcm, metadata) = Source::open(bytes, format)?;
    let channels = pcm.channels;
    let mut resampler = Resampling::new(pcm.rate, channels)?;
    let bitrate_bps = i32::from(bitrate_per_channel) * 1000 * channels as i32;
    let mut encoder = Encoder::new(
        MIX_RATE,
        if channels == 1 {
            Channels::Mono
        } else {
            Channels::Stereo
        },
        Application::Audio,
    )?;
    encoder.set_bitrate(Bitrate::Bits(bitrate_bps))?;
    encoder.set_vbr(false)?;
    encoder.set_complexity(10)?;
    encoder.set_lsb_depth(16)?;
    let pre_skip = u16::try_from(encoder.get_lookahead()?)?;

    let mut writer = PacketWriter::new(Vec::new());
    writer.write_packet(
        opus_head(channels, pcm.rate, pre_skip),
        SERIAL,
        PacketWriteEndInfo::EndPage,
        0,
    )?;
    writer.write_packet(
        metadata.opus_tags(source, pcm.rate, bitrate_per_channel, bitrate_bps)?,
        SERIAL,
        PacketWriteEndInfo::EndPage,
        0,
    )?;

    let mut frame = vec![0.0; FRAME_SIZE * channels];
    let mut encoded_frames = 0;
    loop {
        frame.fill(0.0);
        if let Some(resampler) = &mut resampler {
            resampler.fill(&mut pcm, &mut frame, encoded_frames)?;
        } else {
            pcm.fill(&mut frame)?;
        }
        if pcm.eof && pcm.decoded_frames == 0 {
            return Err("audio source contains no samples".into());
        }
        encoded_frames += FRAME_SIZE as u64;
        let last_granule = scale_end(pcm.decoded_frames, pcm.rate) + u64::from(pre_skip);
        let (end, granule) = if pcm.eof && encoded_frames >= last_granule {
            (PacketWriteEndInfo::EndStream, last_granule)
        } else {
            (PacketWriteEndInfo::NormalPacket, encoded_frames)
        };

        // Quantize explicitly before passing samples to the fixed-point encoder.
        let mut samples = [0; 2 * FRAME_SIZE];
        for (sample, &value) in samples.iter_mut().zip(&frame) {
            *sample = (value * 32_768.0).round() as i16;
        }
        let samples = samples.get(..frame.len()).ok_or("invalid Opus input size")?;
        let packet = encoder.encode_vec(samples, 4000)?;
        writer.write_packet(packet, SERIAL, end, granule)?;
        if writer.inner().len() > MAX_FILE_BYTES {
            return Err(AudioError::FileSize.into());
        }
        if matches!(end, PacketWriteEndInfo::EndStream) {
            break;
        }
    }

    metadata.check_loop(pcm.decoded_frames)?;
    let encoded = writer.into_inner();
    audio::validate(&encoded)?;
    Ok(encoded)
}

fn opus_head(channels: usize, rate: u32, pre_skip: u16) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.extend([1, channels as u8]);
    head.extend(pre_skip.to_le_bytes());
    head.extend(rate.to_le_bytes());
    head.extend([0, 0, 0]); // Q7.8 output gain and mapping family 0.
    head
}

#[derive(Default)]
struct Comments {
    start: Option<u64>,
    end: Option<u64>,
    gain: Option<f32>,
}

impl Comments {
    fn from_wave(loop_points: Option<Range<u64>>) -> Self {
        Self {
            start: loop_points.as_ref().map(|range| range.start),
            end: loop_points.map(|range| range.end),
            gain: None,
        }
    }

    fn from_vorbis(metadata: Option<&MetadataRevision>) -> Result<Self> {
        let mut comments = Self::default();
        for tag in metadata.into_iter().flat_map(|revision| &revision.media.tags) {
            let name = tag.raw.key.as_str();
            let Some(key) = ["CS_LOOP_START", "CS_LOOP_END", "CS_GAIN"]
                .into_iter()
                .find(|key| key.eq_ignore_ascii_case(name))
            else {
                continue;
            };
            let RawValue::String(value) = &tag.raw.value else {
                return Err(AudioError::Invalid(key).into());
            };
            let invalid = || AudioError::Invalid(key);
            if name.len() + 1 + value.len() > 128 {
                return Err(invalid().into());
            }
            match key {
                "CS_LOOP_START" | "CS_LOOP_END" => {
                    let slot = if key == "CS_LOOP_START" {
                        &mut comments.start
                    } else {
                        &mut comments.end
                    };
                    if slot.is_some() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                        return Err(invalid().into());
                    }
                    *slot = Some(value.parse().map_err(|_| invalid())?);
                }
                _ => {
                    if comments.gain.is_some() {
                        return Err(invalid().into());
                    }
                    comments.gain = Some(value.parse().map_err(|_| invalid())?);
                }
            }
        }
        Ok(comments)
    }

    fn check_loop(&self, frames: u64) -> Result<()> {
        match (self.start, self.end) {
            (None, None) => Ok(()),
            (Some(start), Some(end)) if start < end && end <= frames => Ok(()),
            _ => Err(AudioError::Invalid("CS_LOOP_START/CS_LOOP_END range").into()),
        }
    }

    fn opus_tags(&self, source: &AssetId, rate: u32, bitrate: u16, bitrate_bps: i32) -> Result<Vec<u8>> {
        let settings = serde_json::json!({
            "tool": "cs-pack",
            "source": source.as_str(),
            "encode": "opus",
            "bitrate_kbps_per_channel": bitrate,
            "bitrate_bps": bitrate_bps,
        });
        let mut comments = vec![format!("cs.source={settings}")];
        if let (Some(start), Some(end)) = (self.start, self.end) {
            // Match the runtime's start-down and end-up conversion for FLAC playback.
            let start = start
                .checked_mul(u64::from(MIX_RATE))
                .ok_or(AudioError::Invalid("CS_LOOP_START"))?;
            let end = end
                .checked_mul(u64::from(MIX_RATE))
                .ok_or(AudioError::Invalid("CS_LOOP_END"))?;
            comments.push(format!("CS_LOOP_START={}", start / u64::from(rate)));
            comments.push(format!("CS_LOOP_END={}", end.div_ceil(u64::from(rate))));
        }
        if let Some(gain) = self.gain {
            comments.push(format!("CS_GAIN={gain}"));
        }

        let mut packet = b"OpusTags".to_vec();
        packet.extend((VENDOR.len() as u32).to_le_bytes());
        packet.extend(VENDOR);
        packet.extend(u32::try_from(comments.len())?.to_le_bytes());
        for comment in comments {
            packet.extend(u32::try_from(comment.len())?.to_le_bytes());
            packet.extend(comment.as_bytes());
        }
        Ok(packet)
    }
}

struct Source<'a> {
    reader: Box<dyn FormatReader + 'a>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    rate: u32,
    channels: usize,
    declared_frames: Option<u64>,
    decoded_frames: u64,
    samples: Vec<f32>,
    offset: usize,
    eof: bool,
}

impl<'a> Source<'a> {
    fn open(bytes: &'a [u8], format: AudioSource) -> Result<(Self, Comments)> {
        let comments = match format {
            AudioSource::Wav => {
                // Check the chunks before the decoder parses them: it overflows on large channel counts.
                Some(Comments::from_wave(wav::check(bytes)?))
            }
            AudioSource::Vorbis => {
                check_vorbis_stream(bytes)?;
                None
            }
            AudioSource::Flac => {
                let header = audio::validate(bytes)?;
                if !matches!(header.codec, AudioCodec::Flac(_)) {
                    return Err(AudioError::Invalid("native FLAC source").into());
                }
                // Use the original comment values to preserve an explicit CS_GAIN=0.
                None
            }
        };
        contained(|| Self::open_checked(bytes, format, comments))
    }

    /// Open a source that passed the format's preflight checks.
    fn open_checked(
        bytes: &'a [u8],
        format: AudioSource,
        comments: Option<Comments>,
    ) -> Result<(Self, Comments)> {
        let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let mut reader =
            get_probe().probe(&Hint::new(), stream, FormatOptions::default(), Default::default())?;
        let [track] = reader.tracks() else {
            return Err("expected exactly one audio track".into());
        };
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or("expected an audio track")?;
        if format == AudioSource::Vorbis && params.codec != CODEC_ID_VORBIS {
            return Err(AudioError::Invalid("Ogg Vorbis source").into());
        }

        let rate = params
            .sample_rate
            .filter(|r| (1..=1_048_575).contains(r))
            .ok_or(AudioError::Invalid("source sample rate"))?;
        let channels = params
            .channels
            .as_ref()
            .ok_or("missing audio channel count")?
            .count();
        if !(1..=2).contains(&channels) {
            return Err(AudioError::Channels(u16::try_from(channels)?).into());
        }
        let declared_frames = track.num_frames.filter(|&frames| frames != 0);
        if declared_frames.is_some_and(|frames| frames > MAX_DURATION_SECONDS * u64::from(rate)) {
            return Err(AudioError::Duration.into());
        }
        let track = track.id;
        let decoder =
            get_codecs().make_audio_decoder(params, &AudioDecoderOptions::default().verify(true))?;
        let metadata = match comments {
            Some(comments) => comments,
            None => Comments::from_vorbis(reader.metadata().current())?,
        };

        Ok((
            Self {
                reader,
                decoder,
                track,
                rate,
                channels,
                declared_frames,
                decoded_frames: 0,
                samples: Vec::new(),
                offset: 0,
                eof: false,
            },
            metadata,
        ))
    }

    fn next_chunk(&mut self) -> Result<bool> {
        contained(|| self.decode_chunk())
    }

    fn decode_chunk(&mut self) -> Result<bool> {
        while let Some(packet) = self.reader.next_packet()? {
            if packet.track_id != self.track {
                return Err(AudioError::Invalid("audio track changed").into());
            }
            let chunk = self.decoder.decode(&packet)?;
            if chunk.spec().rate() != self.rate || chunk.spec().channels().count() != self.channels {
                return Err(AudioError::Invalid("audio stream settings changed").into());
            }
            let frames = chunk.frames() as u64;
            self.decoded_frames += frames;
            if self.decoded_frames > MAX_DURATION_SECONDS * u64::from(self.rate) {
                return Err(AudioError::Duration.into());
            }
            if frames != 0 {
                chunk.copy_to_vec_interleaved(&mut self.samples);
                self.offset = 0;
                return Ok(true);
            }
        }
        if self
            .declared_frames
            .is_some_and(|length| length != self.decoded_frames)
        {
            return Err(AudioError::Invalid("decoded sample count differs from declared length").into());
        }
        if self.decoder.finalize().verify_ok == Some(false) {
            return Err(AudioError::Invalid("audio verification checksum").into());
        }
        self.eof = true;
        Ok(false)
    }

    fn fill(&mut self, output: &mut [f32]) -> Result<usize> {
        let mut written = 0;
        while written < output.len() && !self.eof {
            if self.offset == self.samples.len() && !self.next_chunk()? {
                break;
            }
            let count = (self.samples.len() - self.offset).min(output.len() - written);
            let decoded = self
                .samples
                .get(self.offset..self.offset + count)
                .ok_or("invalid PCM cursor")?;
            let dest = output
                .get_mut(written..written + count)
                .ok_or("invalid PCM buffer size")?;
            if decoded.iter().any(|sample| !sample.is_finite()) {
                return Err(AudioError::Invalid("non-finite PCM sample").into());
            }
            dest.copy_from_slice(decoded);
            self.offset += count;
            written += count;
        }
        Ok(written)
    }
}

/// Run decoder library code, turning a panic into an ordinary error (ARCH-121).
///
/// The preflight checks keep known decoder panics (malformed Vorbis codebooks, WAV channel counts) out
/// of reach; this is the backstop for audio packets they cannot check without decoding.
fn contained<T>(call: impl FnOnce() -> Result<T>) -> Result<T> {
    // A handled panic (PLAT-061): the crash hook neither reports it nor ends the process.
    cs_platform::crash::catch_panic(AssertUnwindSafe(call))
        .unwrap_or_else(|_| Err(AudioError::Invalid("audio source (the decoder failed)").into()))
}

/// Preflight the complete stream, including its checksums and EOS, before decoding Vorbis.
fn check_vorbis_stream(bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(AudioError::FileSize.into());
    }
    if !bytes.starts_with(b"OggS") {
        return Err(AudioError::Invalid("Ogg Vorbis source").into());
    }
    let mut reader = PacketReader::new(Cursor::new(bytes));
    let head = reader.read_packet_expected().map_err(vorbis_container_error)?;
    if !head.first_in_stream() || !head.data.starts_with(b"\x01vorbis") {
        return Err(AudioError::Invalid("Vorbis identification packet").into());
    }
    let serial = head.stream_serial();
    let mut headers = Vec::new();
    for signature in [b"\x03vorbis", b"\x05vorbis"] {
        let packet = reader.read_packet_expected().map_err(vorbis_container_error)?;
        if packet.stream_serial() != serial || !packet.data.starts_with(signature) || packet.last_in_stream()
        {
            return Err(AudioError::Invalid("Vorbis header packets").into());
        }
        headers.push(packet.data);
    }
    let [comment, setup] = headers.as_slice() else {
        return Err(AudioError::Invalid("Vorbis header packets").into());
    };
    // Check the headers before the decoder parses them: malformed setup headers can make it panic.
    vorbis::check_headers(&head.data, comment, setup)?;
    while let Some(packet) = reader.read_packet().map_err(vorbis_container_error)? {
        if packet.stream_serial() != serial
            || packet.first_in_stream()
            || !packet.data.first().is_some_and(|byte| byte & 1 == 0)
        {
            return Err(AudioError::Invalid("Vorbis audio packet").into());
        }
        if packet.last_in_stream() {
            return if reader.into_inner().position() == bytes.len() as u64 {
                Ok(())
            } else {
                Err(AudioError::Invalid("trailing data after Vorbis end of stream").into())
            };
        }
    }
    Err(AudioError::Truncated("Ogg Vorbis end of stream").into())
}

fn vorbis_container_error(error: OggReadError) -> Box<dyn std::error::Error> {
    match error {
        OggReadError::ReadError(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            AudioError::Truncated("Ogg Vorbis stream").into()
        }
        _ => format!("Ogg Vorbis container: {error}").into(),
    }
}

struct Resampling {
    sinc: SincFixedOut<f32>,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    interleaved: Vec<f32>,
}

impl Resampling {
    fn new(rate: u32, channels: usize) -> Result<Option<Self>> {
        if rate == MIX_RATE {
            return Ok(None);
        }
        let ratio = f64::from(MIX_RATE) / f64::from(rate);
        let interpolator = ScalarInterpolator::new(
            128,
            128,
            0.95 * ratio.min(1.0) as f32,
            WindowFunction::BlackmanHarris2,
        );
        let sinc = SincFixedOut::new_with_interpolator(
            ratio,
            1.0,
            SincInterpolationType::Linear,
            Box::new(interpolator),
            FRAME_SIZE,
            channels,
        )?;
        let input = sinc.input_buffer_allocate(true);
        let output = sinc.output_buffer_allocate(true);
        Ok(Some(Self {
            sinc,
            input,
            output,
            interleaved: Vec::new(),
        }))
    }

    fn fill(&mut self, source: &mut Source<'_>, frame: &mut [f32], encoded: u64) -> Result<()> {
        if source.eof && encoded >= scale_end(source.decoded_frames, source.rate) {
            return Ok(());
        }
        let needed = self.sinc.input_frames_next();
        let channels = source.channels;
        self.interleaved.resize(needed * channels, 0.0);
        let read = source.fill(&mut self.interleaved)?;
        self.interleaved
            .get_mut(read..)
            .ok_or("invalid resampler input length")?
            .fill(0.0);
        for (index, channel) in self.input.iter_mut().enumerate() {
            for (dst, &sample) in channel
                .iter_mut()
                .zip(self.interleaved.iter().skip(index).step_by(channels))
            {
                *dst = sample;
            }
        }
        let (_, produced) = self
            .sinc
            .process_into_buffer(&self.input, &mut self.output, None)?;
        let keep = if source.eof {
            (scale_end(source.decoded_frames, source.rate).saturating_sub(encoded) as usize).min(produced)
        } else {
            produced
        };
        for (index, channel) in self.output.iter().enumerate() {
            for (dst, &sample) in frame
                .iter_mut()
                .skip(index)
                .step_by(channels)
                .zip(channel)
                .take(keep)
            {
                *dst = sample;
            }
        }
        Ok(())
    }
}

fn scale_end(frames: u64, rate: u32) -> u64 {
    (frames * u64::from(MIX_RATE)).div_ceil(u64::from(rate))
}

#[cfg(test)]
mod tests {
    use cs_formats::audio::AudioCodec;
    use cs_pack_core::AssetKind;

    use super::{AudioSource, MIX_RATE, encode_opus};
    use crate::config::AudioSettings;

    /// A 44.1 kHz mono 16-bit WAV of `frames` frames of a quiet ramp, with optional chunks
    /// between `fmt ` and `data`.
    fn wave(frames: u32, extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut format = Vec::new();
        format.extend(1_u16.to_le_bytes());
        format.extend(1_u16.to_le_bytes());
        format.extend(44_100_u32.to_le_bytes());
        format.extend((44_100_u32 * 2).to_le_bytes());
        format.extend(2_u16.to_le_bytes());
        format.extend(16_u16.to_le_bytes());
        let samples: Vec<u8> = (0..frames)
            .flat_map(|frame| ((frame % 200) as i16 * 40 - 4000).to_le_bytes())
            .collect();
        let mut body = b"WAVE".to_vec();
        let chunks = [(b"fmt ", format)].into_iter().chain(extra.iter().cloned());
        for (tag, data) in chunks.chain([(b"data", samples)]) {
            body.extend(tag);
            body.extend((data.len() as u32).to_le_bytes());
            body.extend(data);
        }
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((body.len() as u32).to_le_bytes());
        bytes.extend(body);
        bytes
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }

    #[test]
    fn auf_002_005_wave_encodes_to_reproducible_opus_with_scaled_loop_points() {
        let source = "sfx/loop.wav".parse().unwrap();
        let looped = wave(
            88_200,
            &[(b"smpl", super::wav::tests::smpl(&[(0, 4410, 88_199)]))],
        );
        let encode = |bytes: &[u8], bitrate| encode_opus(bytes, &source, AudioSource::Wav, bitrate);
        let opus = encode(&looped, 32).unwrap();
        assert_eq!(
            encode(&looped, 32).unwrap(),
            opus,
            "the pinned encoder is deterministic"
        );

        let header = cs_formats::audio::validate(&opus).unwrap();
        assert!(matches!(header.codec, AudioCodec::Opus(_)));
        assert_eq!(header.channels, 1);
        assert_eq!(header.sample_rate, MIX_RATE);
        // 4410 and 88200 at 44.1 kHz scale to 48 kHz, start rounded down and end up.
        assert_eq!(header.loop_points, Some(4800..96_000));
        assert!(contains(&opus, "CS_LOOP_START=4800") && contains(&opus, "CS_LOOP_END=96000"));
        // A WAV source carries no gain comment.
        assert_eq!(header.gain_db, 0.0);
        assert!(!contains(&opus, "CS_GAIN"));
        // The resolved settings are recorded so that a rebuild reproduces the file.
        for recorded in [
            r#""source":"sfx/loop.wav""#,
            r#""bitrate_kbps_per_channel":32"#,
            r#""bitrate_bps":32000"#,
        ] {
            assert!(contains(&opus, recorded), "{recorded}");
        }

        // Odd loop points round outwards: 1 -> 1.088 rounds down, 2 + 1 -> 3.265 rounds up.
        let odd = wave(4410, &[(b"smpl", super::wav::tests::smpl(&[(0, 1, 2)]))]);
        let header = cs_formats::audio::validate(&encode(&odd, 32).unwrap()).unwrap();
        assert_eq!(header.loop_points, Some(1..4));
        assert_eq!(
            cs_formats::audio::validate(&encode(&wave(4410, &[]), 32).unwrap())
                .unwrap()
                .loop_points,
            None
        );

        let faster = encode(&looped, 64).unwrap();
        assert_ne!(faster, opus);
        assert!(contains(&faster, r#""bitrate_kbps_per_channel":64"#));
        for bitrate in [5, 257] {
            assert_eq!(
                encode(&looped, bitrate).unwrap_err().to_string(),
                "Opus bitrate out of range"
            );
        }
        // A loop that ends past the samples is refused.
        let past = wave(4410, &[(b"smpl", super::wav::tests::smpl(&[(0, 0, 4410)]))]);
        assert!(
            encode(&past, 32)
                .unwrap_err()
                .to_string()
                .contains("CS_LOOP_START/CS_LOOP_END range")
        );
    }

    #[test]
    fn auf_002_audio_settings_have_exactly_three_keys_with_defaults_and_ranges() {
        let settings = |text: &str| toml::from_str::<AudioSettings>(text);
        let defaults = settings("").unwrap();
        defaults.validate().unwrap();
        assert_eq!(defaults.bitrate(AssetKind::Sound), 32);
        assert_eq!(defaults.bitrate(AssetKind::Music), 64);
        assert!(!defaults.encode_flac);
        let chosen = settings("sound_bitrate = 6\nmusic_bitrate = 256\nencode_flac = true").unwrap();
        chosen.validate().unwrap();
        assert_eq!(chosen.bitrate(AssetKind::Sound), 6);
        assert_eq!(chosen.bitrate(AssetKind::Music), 256);
        assert!(chosen.encode_flac);
        for text in ["sound_bitrate = 5", "music_bitrate = 257"] {
            assert!(settings(text).unwrap().validate().is_err(), "{text}");
        }
        assert!(settings("ambient_bitrate = 32").is_err());
    }

    #[test]
    fn t_auf_01_decoder_panics_become_errors() {
        let result: super::Result<()> = super::contained(|| panic!("decoder bug"));
        assert_eq!(
            result.unwrap_err().to_string(),
            "invalid audio source (the decoder failed)"
        );
    }
}
