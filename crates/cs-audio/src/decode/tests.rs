use std::{f32::consts::TAU, io::ErrorKind, sync::Arc};

use cs_formats::audio::{MAX_DURATION_SECONDS, MAX_FILE_BYTES};
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use opus::{Application, Channels, Encoder};

use super::*;

fn pcm(rate: u32, frame: usize, channel: usize) -> i16 {
    // At 48 kHz this signal repeats every 96 frames, exactly.
    let phase = (frame as u64 * 500 % u64::from(rate)) as f32 / rate as f32;
    ((phase * TAU).sin() * if channel == 0 { 16_384.0 } else { -8192.0 }).round() as i16
}

fn comments(fields: &[&str]) -> Vec<u8> {
    let mut block = Vec::new();
    block.extend(0_u32.to_le_bytes());
    block.extend((fields.len() as u32).to_le_bytes());
    for field in fields {
        block.extend((field.len() as u32).to_le_bytes());
        block.extend(field.as_bytes());
    }
    block
}

fn opus_file(rate: u32, channels: u16, fields: &[&str]) -> (Vec<u8>, u64) {
    let layout = if channels == 1 {
        Channels::Mono
    } else {
        Channels::Stereo
    };
    let channels = usize::from(channels);
    let mut encoder = Encoder::new(rate, layout, Application::Audio).unwrap();
    let ratio = MIX_RATE / rate;
    let skip = encoder.get_lookahead().unwrap() as u32 * ratio;
    let packet_frames = rate as usize / 50;
    let packet_granules = MIX_RATE as u64 / 50;
    let mut head = b"OpusHead".to_vec();
    head.extend([1, channels as u8]);
    head.extend((skip as u16).to_le_bytes());
    head.extend(rate.to_le_bytes());
    head.extend(0_i16.to_le_bytes());
    head.push(0);
    let mut tags = b"OpusTags".to_vec();
    tags.extend(comments(fields));

    let mut writer = PacketWriter::new(Vec::new());
    writer
        .write_packet(head, 1, PacketWriteEndInfo::EndPage, 0)
        .unwrap();
    writer
        .write_packet(tags, 1, PacketWriteEndInfo::EndPage, 0)
        .unwrap();
    let packets = 4;
    let trim = 100;
    for index in 0..packets {
        let samples: Vec<_> = (0..packet_frames)
            .flat_map(|frame| (0..channels).map(move |ch| pcm(rate, index * packet_frames + frame, ch)))
            .collect();
        let payload = encoder.encode_vec(&samples, 4000).unwrap();
        let granule = packet_granules * (index + 1) as u64;
        if index + 1 == packets {
            writer
                .write_packet(payload, 1, PacketWriteEndInfo::EndStream, granule - trim)
                .unwrap();
        } else {
            writer
                .write_packet(payload, 1, PacketWriteEndInfo::EndPage, granule)
                .unwrap();
        }
    }
    (
        writer.into_inner(),
        packet_granules * packets as u64 - trim - u64::from(skip),
    )
}

fn flac_file(rate: u32, channels: u16, frames: usize, declared: u64, fields: &[&str]) -> Vec<u8> {
    // One FLAC block with 16-bit verbatim subframes. The frame gets its rate
    // from STREAMINFO, so the generator also covers rates outside the subset.
    let mut file = b"fLaC".to_vec();
    file.extend([if fields.is_empty() { 128 } else { 0 }, 0, 0, 34]);
    let block_size = (frames as u16).max(16).to_be_bytes();
    file.extend(block_size);
    file.extend(block_size);
    file.extend([0; 6]);
    let packed = (u64::from(rate) << 44) | (u64::from(channels - 1) << 41) | (15 << 36) | declared;
    file.extend(packed.to_be_bytes());
    file.extend([0; 16]);
    if !fields.is_empty() {
        let block = comments(fields);
        file.push(128 | 4);
        file.extend(&((block.len() as u32).to_be_bytes())[1..]);
        file.extend(block);
    }

    let offset = file.len();
    file.extend([0xff, 0xf8, 0x70, ((channels - 1) as u8) << 4 | 8, 0]);
    file.extend((frames as u16 - 1).to_be_bytes());
    file.push(crc(&file[offset..], 8, 0x07) as u8);
    for channel in 0..channels {
        file.push(2); // Verbatim subframe, no wasted bits.
        for frame in 0..frames {
            file.extend(pcm(rate, frame, usize::from(channel)).to_be_bytes());
        }
    }
    file.extend(crc(&file[offset..], 16, 0x8005).to_be_bytes());
    file
}

fn crc(bytes: &[u8], bits: u32, polynomial: u16) -> u16 {
    let mut crc = 0;
    let top_bit = 1 << (bits - 1);
    let mask = u16::MAX >> (16 - bits);
    for &byte in bytes {
        crc ^= u16::from(byte) << (bits - 8);
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & top_bit != 0 { polynomial } else { 0 };
        }
        crc &= mask;
    }
    crc
}

fn read_all(stream: &mut impl PcmSource, chunk_frames: usize) -> Vec<f32> {
    let channels = usize::from(stream.channels());
    let mut all = Vec::new();
    let mut chunk = vec![0.0; chunk_frames * channels];
    loop {
        let frames = stream.read_frames(&mut chunk).unwrap();
        if frames == 0 {
            return all;
        }
        all.extend_from_slice(&chunk[..frames * channels]);
    }
}

#[test]
fn t_auf_01_mono_and_stereo_rates() {
    for channels in [1, 2] {
        for rate in [8_000, 12_000, 16_000, 24_000, 48_000] {
            let (bytes, frames) = opus_file(rate, channels, &[]);
            check_decode(bytes, channels, frames);
        }
        for rate in [
            8_000, 16_000, 22_050, 32_000, 44_100, 48_000, 96_000, 192_000, 1_048_575,
        ] {
            let frames = 1536;
            check_decode(
                flac_file(rate, channels, frames, frames as u64, &[]),
                channels,
                resample::scale_end(frames as u64, rate),
            );
        }
    }
}

fn check_decode(bytes: Vec<u8>, channels: u16, frames: u64) {
    let bytes: Arc<[u8]> = bytes.into();
    let full = decode(Arc::clone(&bytes)).unwrap();
    let mut stream = StreamDecoder::new(bytes).unwrap();
    assert_eq!(full.sample_rate(), MIX_RATE);
    assert_eq!(stream.sample_rate(), MIX_RATE);
    assert_eq!(full.channels(), channels);
    assert_eq!(stream.channels(), channels);
    assert_eq!(stream.frame_count(), Some(frames));
    let channels = usize::from(channels);
    assert_eq!(full.samples().len(), frames as usize * channels);
    assert!(full.samples().iter().all(|sample| sample.is_finite()));
    assert!(full.samples().iter().any(|sample| sample.abs() > 0.01));
    assert_eq!(read_all(&mut stream, 137), full.samples());

    let middle = frames / 2;
    stream.seek_frame(middle).unwrap();
    assert_eq!(
        read_all(&mut stream, 37),
        full.samples()[middle as usize * channels..]
    );
    assert_eq!(
        stream.seek_frame(frames + 1).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
}

#[test]
fn t_auf_01_refuses_limits_and_malformed_audio() {
    assert_eq!(
        audio::validate(&vec![0; MAX_FILE_BYTES + 1]),
        Err(audio::AudioError::FileSize)
    );
    let too_long = MAX_DURATION_SECONDS * 8000 + 1;
    assert_eq!(
        audio::validate(&flac_file(8000, 1, 16, too_long, &[])),
        Err(audio::AudioError::Duration)
    );
    assert_eq!(
        audio::validate(&flac_file(48000, 3, 16, 16, &[])),
        Err(audio::AudioError::Channels(3))
    );

    let cases = [
        flac_file(48_000, 1, 32, 31, &[]),
        flac_file(48_000, 1, 32, 33, &[]),
        flac_file(1, 1, 1801, 0, &[]),
        flac_file(48_000, 1, 32, 0, &["CS_LOOP_START=8", "CS_LOOP_END=33"]),
        flac_file(48_000, 1, 32, 32, &["CS_GAIN=inf"]),
        flac_file(48_000, 1, 32, 32, &["CS_LOOP_START=8"]),
        flac_file(48_000, 1, 32, 32, &["CS_LOOP_START=8", "CS_LOOP_END=8"]),
        flac_file(48_000, 1, 32, 32, &["CS_GAIN=0", "cs_gain=0"]),
    ];
    for bytes in cases {
        assert_eq!(decode(bytes.into()).unwrap_err().kind(), ErrorKind::InvalidData);
    }

    let mut broken_flac = flac_file(48_000, 2, 32, 32, &[]);
    broken_flac.pop();
    assert!(decode(broken_flac.into()).is_err());
    let mut broken_opus = opus_file(8000, 1, &[]).0;
    broken_opus.pop();
    assert!(decode(broken_opus.into()).is_err());
    let mut wrong_checksum = opus_file(48_000, 2, &[]).0;
    *wrong_checksum.last_mut().unwrap() ^= 1;
    assert!(decode(wrong_checksum.into()).is_err());
}

#[test]
fn t_auf_01_unknown_run_length_and_resampling_alignment() {
    let frames: usize = 2205;
    let rate = 44_100;
    let bytes = flac_file(rate, 1, frames, 0, &[]);
    let mut stream = StreamDecoder::new(bytes.into()).unwrap();
    assert_eq!(stream.frame_count(), None);
    let actual = read_all(&mut stream, 43);
    assert_eq!(actual.len(), 2400);
    for (frame, &value) in actual.iter().enumerate().take(2300).skip(100) {
        let expected = f32::from(pcm(MIX_RATE, frame, 0)) / 32768.0;
        assert!(
            (value - expected).abs() < 0.04,
            "frame {frame}: {value} vs {expected}"
        );
    }
}

#[test]
fn t_auf_02_sample_exact_loop_join() {
    let fields = [
        "cs_loop_start=96",
        "CS_LOOP_END=192",
        "CS_GAIN=-6.0206",
        "ARTIST=generated",
    ];
    for (bytes, perfect_period) in [
        (flac_file(48_000, 2, 320, 320, &fields), true),
        (flac_file(44_100, 2, 320, 320, &fields), false),
        (opus_file(48_000, 2, &fields).0, false),
    ] {
        let bytes: Arc<[u8]> = bytes.into();
        let full = decode(Arc::clone(&bytes)).unwrap();
        let mut stream = StreamDecoder::new(bytes).unwrap();
        let range = full.loop_points().unwrap();
        assert_eq!(stream.loop_points(), Some(range.clone()));
        let loop_frames = (range.end - range.start) as usize;
        let expected = &full.samples()[range.start as usize * 2..range.end as usize * 2];
        let mut output = vec![0.0; loop_frames * 2];
        for _ in 0..100 {
            stream.seek_frame(range.start).unwrap();
            let mut read = 0;
            while read < loop_frames {
                let chunk = stream.read_frames(&mut output[read * 2..]).unwrap();
                assert_ne!(chunk, 0);
                read += chunk;
            }
            assert_eq!(output, expected);
        }
        if perfect_period {
            assert_eq!(
                output,
                full.samples()[range.end as usize * 2..(range.end as usize + loop_frames) * 2]
            );
            let peak = output.iter().copied().fold(0.0, f32::max);
            assert!((peak - 0.25).abs() < 1e-6);
        }
    }
}

#[test]
fn aud_003_sound_cache_decodes_once_and_retries_failed_loads() {
    let source = flac_file(48_000, 1, 96, 96, &[]);
    let mut cache = SoundCache::default();
    assert!(
        cache
            .get_or_decode("asset", || Ok(b"bad data".as_slice().into()))
            .is_err()
    );
    let pcm = cache.get_or_decode("asset", || Ok(source.into())).unwrap();
    let again = cache
        .get_or_decode("asset", || panic!("cache hit must skip loading"))
        .unwrap();
    assert!(Arc::ptr_eq(&pcm, &again));
    assert_eq!(pcm.samples().len(), 96);
}

#[test]
fn t_auf_01_resamples_when_a_chunk_needs_no_new_input_frames() {
    let frames = 16;
    let mut bytes = flac_file(48_000, 1, frames, frames as u64, &[]);
    // Reinterpret the generated PCM at 37 Hz. The frame uses the STREAMINFO rate.
    let field = 18..26;
    let packed = u64::from_be_bytes(bytes[field.clone()].try_into().unwrap());
    bytes[field].copy_from_slice(&((packed & ((1 << 44) - 1)) | (37 << 44)).to_be_bytes());
    let full = decode(bytes.into()).unwrap();
    let output = full.samples();
    assert_eq!(output.len(), resample::scale_end(frames as u64, 37) as usize);
    assert!((output[7500] - output[7499]).abs() < 0.001);
    assert!((output[7500] - output[7000]).abs() > 0.001);
}
