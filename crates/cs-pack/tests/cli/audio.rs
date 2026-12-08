use std::{
    fs,
    io::{Cursor, Read},
    path::Path,
};

use cs_audio::{SoundBuffer, decode::decode};
use cs_formats::{
    audio::{self, AudioCodec, MAX_FILE_BYTES},
    table::{Table, Value},
};
use cs_pack_core::{AssetKind, BlobStore, Limits, Role};
use ogg::reading::PacketReader;
use serde_json::{Value as Json, json};

use super::{build, descriptor, failed, inspect, put, snapshot, success};

// Synthetic 500 Hz tones generated from FFmpeg's sine source.
const VORBIS: &[u8] = include_bytes!("../../fuzz/corpus/audio_source/tone.ogg");
const FLAC: &[u8] = include_bytes!("../../fuzz/corpus/audio_source/tone.flac");

fn wav(rate: u32, channels: u16, frames: u32, declared_frames: u32) -> Vec<u8> {
    let align = channels * 2;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + frames * u32::from(align)).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16_u32.to_le_bytes());
    bytes.extend(1_u16.to_le_bytes()); // signed PCM
    bytes.extend(channels.to_le_bytes());
    bytes.extend(rate.to_le_bytes());
    bytes.extend((rate * u32::from(align)).to_le_bytes());
    bytes.extend(align.to_le_bytes());
    bytes.extend(16_u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((declared_frames * u32::from(align)).to_le_bytes());
    for frame in 0..frames {
        for channel in 0..channels {
            let phase = f64::from(frame * (500 + 50 * u32::from(channel))) / f64::from(rate);
            let amplitude = if channel == 0 { 12_000.0 } else { 9000.0 };
            let sample = (amplitude * (std::f64::consts::TAU * phase).sin()).round() as i16;
            bytes.extend(sample.to_le_bytes());
        }
    }
    bytes
}

fn add_sampler_chunk(mut wave: Vec<u8>, loops: &[(u32, u32, u32)]) -> Vec<u8> {
    wave.extend(b"smpl");
    wave.extend((36 + 24 * loops.len() as u32).to_le_bytes());
    wave.extend([0; 28]);
    wave.extend((loops.len() as u32).to_le_bytes());
    wave.extend(0_u32.to_le_bytes()); // No sampler-specific data.
    for &(kind, start, end) in loops {
        for field in [0_u32, kind, start, end, 0, 0] {
            wave.extend(field.to_le_bytes());
        }
    }
    let size = wave.len() as u32 - 8;
    wave[4..8].copy_from_slice(&size.to_le_bytes());
    wave
}

fn read_asset(root: &Path, id: &str, kind: AssetKind, role: Role) -> Vec<u8> {
    let entries = inspect(root, ["--package", super::BASE]);
    let entry = entries.iter().find(|entry| entry.id.as_str() == id).unwrap();
    assert_eq!((entry.kind, entry.format, entry.role), (kind, 1, role));
    BlobStore::new(root, Limits::default()).read_asset(entry).unwrap()
}

fn check_pcm(bytes: &[u8], channels: u16, frames: u64) {
    let pcm = decode(bytes.into()).unwrap();
    assert_eq!(pcm.sample_rate(), 48_000);
    assert_eq!(pcm.channels(), channels);
    assert_eq!(pcm.samples().len() as u64, frames * u64::from(channels));
    assert!(pcm.samples().iter().any(|sample| sample.abs() > 0.01));
}

fn read_le(cursor: &mut Cursor<&[u8]>) -> usize {
    let mut length = [0; 4];
    cursor.read_exact(&mut length).unwrap();
    u32::from_le_bytes(length) as usize
}

fn check_source(bytes: &[u8], path: &str, bitrate: u16, channels: u16) {
    let mut packets = PacketReader::new(Cursor::new(bytes));
    assert!(
        packets
            .read_packet_expected()
            .unwrap()
            .data
            .starts_with(b"OpusHead")
    );
    let packet = packets.read_packet_expected().unwrap();
    let mut tags = Cursor::new(packet.data.strip_prefix(b"OpusTags").unwrap());
    let vendor_len = read_le(&mut tags);
    tags.set_position(tags.position() + vendor_len as u64);
    let count = read_le(&mut tags);
    let mut source = None;
    for _ in 0..count {
        let len = read_le(&mut tags);
        let mut value = vec![0; len];
        tags.read_exact(&mut value).unwrap();
        let value = std::str::from_utf8(&value).unwrap();
        if let Some(value) = value.strip_prefix("cs.source=") {
            source = Some(serde_json::from_str::<Json>(value).unwrap());
        }
    }
    let bps = u32::from(bitrate) * u32::from(channels) * 1000;
    assert_eq!(
        source.unwrap(),
        json!({
            "tool": "cs-pack", "source": path, "encode": "opus",
            "bitrate_kbps_per_channel": bitrate, "bitrate_bps": bps,
        })
    );
    while let Some(packet) = packets.read_packet().unwrap() {
        assert_eq!(packet.data.len() as u32, bps / 8 / 50);
    }
}

#[test]
fn t_auf_01_build_mono_stereo_at_8_to_48_khz_and_rebuild_identically() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    descriptor(
        &input,
        "base",
        r#"
[kinds]
sound = ["music/signal.ogg"]
music = ["sounds/2-48000.wav"]
[roles]
client = ["sounds/*.wav"]
"#,
    );
    for (count, channel_count) in [(1, 1), (2, 2)] {
        for rate in [8_000_u32, 16_000, 24_000, 44_100, 48_000] {
            let frames = rate / 20 + 1;
            let source = format!("sounds/{count}-{rate}.wav");
            put(&input, &source, wav(rate, channel_count, frames, frames));
        }
    }
    put(&input, "music/signal.ogg", VORBIS);
    put(&input, "music/lossless.flac", FLAC);
    assert_eq!(
        success(&mut build(&input, &first)),
        success(&mut build(&input, &second))
    );
    assert_eq!(snapshot(&first), snapshot(&second));
    assert_eq!(inspect(&first, ["--package", super::BASE]).len(), 12);
    for channels in [1, 2] {
        for rate in [8_000_u32, 16_000, 24_000, 44_100, 48_000] {
            let frames = rate / 20 + 1;
            let source = format!("sounds/{channels}-{rate}.wav");
            let id = format!("sounds/{channels}-{rate}.opus");
            let kind = if channels == 2 && rate == 48_000 {
                AssetKind::Music
            } else {
                AssetKind::Sound
            };
            let bitrate = if kind == AssetKind::Music { 64 } else { 32 };
            let bytes = read_asset(&first, &id, kind, Role::Client);
            let header = audio::validate(&bytes).unwrap();
            assert!(matches!(header.codec, AudioCodec::Opus(_)));
            let expected = (u64::from(frames) * 48_000).div_ceil(u64::from(rate));
            assert_eq!(header.frames, Some(expected));
            check_pcm(&bytes, channels, expected);
            check_source(&bytes, &source, bitrate, channels);
        }
    }

    let opus = read_asset(&first, "music/signal.opus", AssetKind::Sound, Role::Both);
    let header = audio::validate(&opus).unwrap();
    assert_eq!(header.loop_points, Some(50..3840));
    assert_eq!(header.gain_db, -3.0);
    check_pcm(&opus, 2, 4800);
    check_source(&opus, "music/signal.ogg", 32, 2);

    let flac = read_asset(&first, "music/lossless.flac", AssetKind::Music, Role::Both);
    assert_eq!(flac, FLAC);
    check_pcm(&flac, 1, 4800);

    let passthrough = temp.path().join("preencoded");
    let out = temp.path().join("preencoded-out");
    descriptor(&passthrough, "base", "");
    put(&passthrough, "encoded.opus", &opus);
    success(&mut build(&passthrough, &out));
    assert_eq!(
        read_asset(&out, "encoded.opus", AssetKind::Sound, Role::Both),
        opus
    );
}

#[test]
fn t_auf_01_flac_transcode_and_resolved_configured_bitrates() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let out = temp.path().join("out");
    descriptor(
        &input,
        "base",
        "[audio]\nencode_flac = true\nsound_bitrate = 40\nmusic_bitrate = 96\n",
    );
    put(&input, "sound/lossless.flac", FLAC);
    put(&input, "music/tone.wav", wav(48_000, 2, 960, 960));
    let rebuilt = temp.path().join("rebuilt");
    assert_eq!(
        success(&mut build(&input, &out)),
        success(&mut build(&input, &rebuilt))
    );
    assert_eq!(snapshot(&out), snapshot(&rebuilt));

    let bytes = read_asset(&out, "sound/lossless.opus", AssetKind::Sound, Role::Both);
    let header = audio::validate(&bytes).unwrap();
    assert_eq!(header.loop_points, Some(39..4275));
    assert_eq!(header.gain_db, -1.0);
    check_pcm(&bytes, 1, 4800);
    check_source(&bytes, "sound/lossless.flac", 40, 1);

    let mut unity_gain = FLAC.to_vec();
    let gain = b"CS_GAIN=-1";
    let offset = unity_gain
        .windows(gain.len())
        .position(|bytes| bytes == gain)
        .unwrap();
    unity_gain[offset..offset + gain.len()].copy_from_slice(b"CS_GAIN=+0");
    put(&input, "sound/lossless.flac", unity_gain);
    success(&mut build(&input, &out));
    let bytes = read_asset(&out, "sound/lossless.opus", AssetKind::Sound, Role::Both);
    assert!(
        bytes
            .windows(b"CS_GAIN=0".len())
            .any(|bytes| bytes == b"CS_GAIN=0")
    );

    let bytes = read_asset(&out, "music/tone.opus", AssetKind::Music, Role::Both);
    check_pcm(&bytes, 2, 960);
    check_source(&bytes, "music/tone.wav", 96, 2);
}

#[test]
fn t_auf_03_wave_sampler_loop_scales_to_playable_opus_frames() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let out = temp.path().join("out");
    descriptor(&input, "base", "");
    let wave = wav(44_100, 1, 88_200, 88_200);
    let source = "music/loop.wav";
    put(
        &input,
        source,
        add_sampler_chunk(wave.clone(), &[(0, 4410, 88_199), (1, 0, u32::MAX)]),
    );
    put(
        &input,
        "sound/no-loop.wav",
        add_sampler_chunk(wav(8000, 1, 400, 400), &[]),
    );
    success(&mut build(&input, &out));

    let encoded = read_asset(&out, "music/loop.opus", AssetKind::Music, Role::Both);
    let header = audio::validate(&encoded).unwrap();
    assert_eq!(header.loop_points, Some(4800..96_000));
    assert_eq!(header.frames, Some(96_000));
    assert!(!encoded.windows(b"CS_GAIN=".len()).any(|w| w == b"CS_GAIN="));
    let unlooped = read_asset(&out, "sound/no-loop.opus", AssetKind::Sound, Role::Both);
    assert_eq!(audio::validate(&unlooped).unwrap().loop_points, None);

    put(
        &input,
        source,
        add_sampler_chunk(wave.clone(), &[(1, 4410, 88_199), (0, 4410, 88_199)]),
    );
    failed(
        &mut build(&input, &out),
        &[source, "smpl first loop must be forward"],
    );

    for (start, end) in [(4410, 88_200), (4410, 4409)] {
        put(
            &input,
            source,
            add_sampler_chunk(wave.clone(), &[(0, start, end)]),
        );
        failed(
            &mut build(&input, &out),
            &[source, "CS_LOOP_START/CS_LOOP_END range"],
        );
    }
}

#[test]
fn t_auf_03_audio_settings_reject_unknown_keys_and_out_of_range_bitrates() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let out = temp.path().join("out");
    for (settings, message) in [
        ("per_file = {}", "unknown field `per_file`"),
        ("sound_bitrate = 5", "audio.sound_bitrate"),
        ("sound_bitrate = 257", "audio.sound_bitrate"),
        ("music_bitrate = 5", "audio.music_bitrate"),
        ("music_bitrate = 257", "audio.music_bitrate"),
    ] {
        descriptor(&input, "base", &format!("[audio]\n{settings}\n"));
        failed(&mut build(&input, &out), &["package.toml", message]);
    }
    descriptor(
        &input,
        "base",
        "[audio]\nsound_bitrate = 6\nmusic_bitrate = 256\nencode_flac = false\n",
    );
    success(&mut build(&input, &out));
}

#[test]
fn t_auf_01_build_refuses_invalid_audio() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let out = temp.path().join("out");
    descriptor(&input, "base", "");
    let mut flac_length = FLAC.to_vec();
    let stream_info = u64::from_be_bytes(flac_length[18..26].try_into().unwrap());
    let limit = 1_800 * 16_000 + 1;
    flac_length[18..26].copy_from_slice(&((stream_info & !((1 << 36) - 1)) | limit).to_be_bytes());
    for (path, bytes, expected) in [
        ("sound/invalid.opus", b"garbage".to_vec(), "expected Ogg Opus"),
        ("music/invalid.flac", flac_length, "exceeds 30 minutes"),
        ("music/mismatch.opus", FLAC.to_vec(), "codec for its extension"),
        ("sound/invalid.wav", wav(8_000, 3, 80, 80), "one or two channels"),
        (
            "sound/short.wav",
            wav(8_000, 1, 80, 800),
            "truncated RIFF/WAVE chunk",
        ),
        (
            "music/long.wav",
            wav(100, 1, 180_001, 180_001),
            "exceeds 30 minutes",
        ),
        (
            "music/invalid.ogg",
            VORBIS[..VORBIS.len() - 1].to_vec(),
            "truncated Ogg Vorbis",
        ),
    ] {
        put(&input, path, bytes);
        failed(&mut build(&input, &out), &[path, expected]);
        fs::remove_file(input.join(path)).unwrap();
    }

    put(&input, "large.opus", []);
    fs::OpenOptions::new()
        .write(true)
        .open(input.join("large.opus"))
        .unwrap()
        .set_len(MAX_FILE_BYTES as u64 + 1)
        .unwrap();
    failed(
        &mut build(&input, &out),
        &["large.opus", "exceeding the configured limit"],
    );
    fs::remove_file(input.join("large.opus")).unwrap();

    put(&input, "sound/collision.wav", wav(8_000, 1, 80, 80));
    put(&input, "sound/collision.opus", []);
    failed(
        &mut build(&input, &out),
        &["collision.wav", "collision.opus", "both produce asset"],
    );
    assert!(!out.join("packages/base/1.0.0.manifest").exists());
}

#[test]
fn t_gst_181_front_music_accepts_either_audio_asset_kind() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let out = temp.path().join("out");
    descriptor(&input, "base", "");
    put(
        &input,
        "profile/profile.toml",
        r#"
name = "synthetic"
version = "1.0.0"
profile_api = "1.0"
[parts]
values = ["front"]
"#,
    );
    put(&input, "sound/tone.flac", FLAC);
    put(&input, "music/tone.flac", FLAC);
    for (id, kind) in [
        ("sound/tone.flac", AssetKind::Sound),
        ("music/tone.flac", AssetKind::Music),
    ] {
        put(&input, "profile/front/front.toml", format!("music = {id:?}\n"));
        success(&mut build(&input, &out));
        assert_eq!(read_asset(&out, id, kind, Role::Both), FLAC);
    }
}

#[test]
fn t_auf_010_sound_table_checks_final_ids_and_kinds() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let out = temp.path().join("out");
    descriptor(&input, "base", "[kinds]\nraw = ['misc/**']\n");
    put(
        &input,
        "profile/profile.toml",
        r#"
name = "synthetic"
version = "1.0.0"
profile_api = "1.0"
"#,
    );
    put(&input, "sound/tone.wav", wav(8000, 1, 80, 80));
    put(&input, "music/tone.flac", FLAC);
    put(&input, "misc/raw", [0]);
    let put_row = |asset: &str, kind: &str, max_instances: u16| {
        put(
            &input,
            "tables/sound.toml",
            format!(
                "[[row]]\nid = 42\nasset = {asset:?}\nkind = {kind:?}\nmax_instances = {max_instances}\n"
            ),
        );
    };
    for (asset, kind, max_instances, error) in [
        ("sound/tone.wav", "ui", 0, "missing sound or music asset"),
        ("misc/raw", "ui", 0, "found raw"),
        ("sound/tone.opus", "splash", 0, "kind"),
        ("sound/tone.opus", "ui", 256, "max_instances"),
    ] {
        put_row(asset, kind, max_instances);
        failed(&mut build(&input, &out), &["tables/sound.toml", error]);
    }
    for (asset, kind, max_instances) in [("sound/tone.opus", "ui", 0), ("music/tone.flac", "music", 255)] {
        put_row(asset, kind, max_instances);
        success(&mut build(&input, &out));
        let bytes = read_asset(&out, "tables/sound.cstbl", AssetKind::Table, Role::Both);
        let table = Table::from_bytes(&bytes).unwrap();
        assert_eq!(table.get(42_u32).unwrap().get("asset"), Some(Value::Asset(asset)));
    }

    put(
        &input,
        "tables/sound.toml",
        "[[row]]\nid = 42\nkind = 'positional'\nmax_instances = 0\n",
    );
    put(&input, "tables/effects.toml", "[[row]]\nid = 1\nsound = 42\n");
    success(&mut build(&input, &out));
    let bytes = read_asset(&out, "tables/sound.cstbl", AssetKind::Table, Role::Both);
    let table = Table::from_bytes(&bytes).unwrap();
    assert_eq!(table.get(42_u32).unwrap().get("asset"), Some(Value::Null));

    descriptor(
        &input,
        "base",
        "depends = { tones = '^1.0' }\n[kinds]\nraw = ['misc/**']\n",
    );
    put_row("other/tone.opus", "positional", 1);
    success(&mut build(&input, &out));
    put_row("misc/raw", "positional", 1);
    failed(&mut build(&input, &out), &["row 42", "asset", "found raw"]);

    let compiled = read_asset(&out, "tables/sound.cstbl", AssetKind::Table, Role::Both);
    fs::remove_file(input.join("tables/sound.toml")).unwrap();
    put(&input, "tables/sound.cstbl", compiled);
    descriptor(
        &input,
        "base",
        "[kinds]\nraw = ['misc/**']\ntable = ['tables/*.cstbl']\n",
    );
    failed(
        &mut build(&input, &out),
        &[
            "tables/sound.cstbl",
            "row 42",
            "missing sound or music asset other/tone.opus",
        ],
    );
}
