//! RIFF/WAVE source checks, run before the decoder sees a source.
//!
//! The decoder's format chunk parsing overflows on large channel counts, so `cs-pack build` walks the
//! chunks the decoder reads and checks the format chunk first. Accepted: PCM (8, 16, 24 or 32 bits) and IEEE float (32 or 64 bits),
//! plain or `WAVE_FORMAT_EXTENSIBLE`, mono or stereo.

use std::ops::Range;

use cs_formats::audio::AudioError;

type Result<T> = std::result::Result<T, AudioError>;

const FORMAT_PCM: u16 = 0x0001;
const FORMAT_IEEE_FLOAT: u16 = 0x0003;
const FORMAT_EXTENSIBLE: u16 = 0xfffe;
/// `KSDATAFORMAT_SUBTYPE_PCM` and `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` without their first byte.
const SUBTYPE_GUID_TAIL: [u8; 15] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// Check the RIFF chunk layout and format, and read the first sampler loop (AUF-005).
pub(super) fn check(bytes: &[u8]) -> Result<Option<Range<u64>>> {
    let [
        b'R',
        b'I',
        b'F',
        b'F',
        l0,
        l1,
        l2,
        l3,
        b'W',
        b'A',
        b'V',
        b'E',
        rest @ ..,
    ] = bytes
    else {
        return Err(AudioError::Invalid("RIFF/WAVE header"));
    };
    let length = u32::from_le_bytes([*l0, *l1, *l2, *l3]);
    // u32::MAX marks a stream of unknown length, which a file does not need.
    if !(4..u32::MAX).contains(&length) {
        return Err(AudioError::Invalid("RIFF/WAVE length"));
    }
    let mut chunks = usize::try_from(length - 4)
        .ok()
        .and_then(|length| rest.get(..length))
        .ok_or(AudioError::Truncated("RIFF/WAVE file"))?;

    let mut format = false;
    let mut data = false;
    let mut sampler = None;
    while !chunks.is_empty() {
        let (header, tail) = chunks
            .split_first_chunk::<8>()
            .ok_or(AudioError::Truncated("RIFF/WAVE chunk"))?;
        let [t0, t1, t2, t3, l0, l1, l2, l3] = *header;
        let length = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3]))
            .map_err(|_| AudioError::Truncated("RIFF/WAVE chunk"))?;
        let body = tail
            .get(..length)
            .ok_or(AudioError::Truncated("RIFF/WAVE chunk"))?;
        match &[t0, t1, t2, t3] {
            b"fmt " if format => return Err(AudioError::Invalid("RIFF/WAVE: more than one fmt chunk")),
            b"fmt " => {
                check_format(body)?;
                format = true;
            }
            b"fact" if length != 4 => return Err(AudioError::Invalid("RIFF/WAVE fact chunk")),
            b"LIST" if length < 4 => return Err(AudioError::Invalid("RIFF/WAVE LIST chunk")),
            b"data" if format => {
                data = true;
                // Also accept a final odd-length data chunk without a padding byte.
                if tail.len() == length {
                    break;
                }
            }
            b"data" => return Err(AudioError::Invalid("RIFF/WAVE: data chunk before the fmt chunk")),
            b"smpl" if sampler.is_some() => {
                return Err(AudioError::Invalid("RIFF/WAVE: more than one smpl chunk"));
            }
            b"smpl" => sampler = Some(sampler_loop(body)?),
            _ => {}
        }
        // Chunks are word-aligned; the decoder skips a pad byte after an odd-length chunk.
        let next = length + length % 2;
        chunks = tail
            .get(next..)
            .ok_or(AudioError::Truncated("RIFF/WAVE chunk padding"))?;
    }
    if !data {
        return Err(AudioError::Invalid("RIFF/WAVE file without a data chunk"));
    }
    Ok(sampler.flatten())
}

fn sampler_loop(chunk: &[u8]) -> Result<Option<Range<u64>>> {
    let truncated = AudioError::Truncated("RIFF/WAVE smpl chunk");
    let (header, loops) = chunk.split_first_chunk::<36>().ok_or(truncated)?;
    let count = u32::from_le_bytes(dword_at(header, 28).ok_or(truncated)?);
    if u64::from(count) > (loops.len() / 24) as u64 {
        return Err(truncated);
    }
    if count == 0 {
        return Ok(None);
    }
    let kind = u32::from_le_bytes(dword_at(loops, 4).ok_or(truncated)?);
    if kind != 0 {
        return Err(AudioError::Invalid(
            "RIFF/WAVE smpl first loop must be forward (type 0)",
        ));
    }
    let start = u64::from(u32::from_le_bytes(dword_at(loops, 8).ok_or(truncated)?));
    let end = u64::from(u32::from_le_bytes(dword_at(loops, 12).ok_or(truncated)?));
    Ok(Some(start..end + 1))
}

fn dword_at(bytes: &[u8], offset: usize) -> Option<[u8; 4]> {
    bytes.get(offset..)?.first_chunk::<4>().copied()
}

fn check_format(chunk: &[u8]) -> Result<()> {
    let invalid = || AudioError::Invalid("RIFF/WAVE fmt chunk");
    let (fields, extension) = chunk.split_first_chunk::<16>().ok_or_else(invalid)?;
    let [f0, f1, c0, c1, r0, r1, r2, r3, _, _, _, _, a0, a1, b0, b1] = *fields;
    let tag = u16::from_le_bytes([f0, f1]);
    let channels = u16::from_le_bytes([c0, c1]);
    let rate = u32::from_le_bytes([r0, r1, r2, r3]);
    let block_align = u16::from_le_bytes([a0, a1]);
    let bits = u16::from_le_bytes([b0, b1]);

    let float = match (tag, extension) {
        // The decoder accepts fmt chunks of 16, 18 and 40 bytes for these tags.
        (FORMAT_PCM, extension) if matches!(extension.len(), 0 | 2 | 24) => false,
        (FORMAT_IEEE_FLOAT, extension) if matches!(extension, [] | [0, 0]) || extension.len() == 24 => true,
        (FORMAT_EXTENSIBLE, [22, 0, v0, v1, _, _, _, _, subtype, guid @ ..]) => {
            let valid_bits = u16::from_le_bytes([*v0, *v1]);
            if guid != SUBTYPE_GUID_TAIL {
                return Err(AudioError::Invalid(
                    "RIFF/WAVE format (expected PCM or IEEE float)",
                ));
            }
            match *subtype {
                1 if valid_bits <= bits => false,
                3 if valid_bits == bits => true,
                _ => {
                    return Err(AudioError::Invalid(
                        "RIFF/WAVE format (expected PCM or IEEE float)",
                    ));
                }
            }
        }
        (FORMAT_PCM | FORMAT_IEEE_FLOAT | FORMAT_EXTENSIBLE, _) => return Err(invalid()),
        _ => {
            return Err(AudioError::Invalid(
                "RIFF/WAVE format (expected PCM or IEEE float)",
            ));
        }
    };
    let bits_ok = if float {
        matches!(bits, 32 | 64)
    } else {
        matches!(bits, 8 | 16 | 24 | 32)
    };
    if !bits_ok {
        return Err(AudioError::Invalid("RIFF/WAVE bits per sample"));
    }
    if !(1..=2).contains(&channels) {
        return Err(AudioError::Channels(channels));
    }
    if rate == 0 || block_align != channels * (bits / 8) {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn fmt(tag: u16, channels: u16, bits: u16, extension: &[u8]) -> Vec<u8> {
        let mut chunk = Vec::new();
        for value in [tag, channels] {
            chunk.extend(value.to_le_bytes());
        }
        chunk.extend(8000_u32.to_le_bytes());
        chunk.extend((8000 * u32::from(channels) * u32::from(bits / 8)).to_le_bytes());
        chunk.extend(channels.wrapping_mul(bits / 8).to_le_bytes());
        chunk.extend(bits.to_le_bytes());
        chunk.extend(extension);
        chunk
    }

    fn file(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut body = b"WAVE".to_vec();
        for (tag, data) in chunks {
            body.extend(*tag);
            body.extend((data.len() as u32).to_le_bytes());
            body.extend(*data);
            if data.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((body.len() as u32).to_le_bytes());
        bytes.extend(body);
        bytes
    }

    fn extensible(subtype: u8, valid_bits: u16) -> Vec<u8> {
        let mut extension = vec![22, 0];
        extension.extend(valid_bits.to_le_bytes());
        extension.extend([3, 0, 0, 0, subtype]);
        extension.extend(SUBTYPE_GUID_TAIL);
        extension
    }

    /// A `smpl` chunk with the given loops of (type, start, inclusive end).
    pub(in crate::audio) fn smpl(loops: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut chunk = vec![0; 28];
        chunk.extend((loops.len() as u32).to_le_bytes());
        chunk.extend([0; 4]);
        for (index, &(kind, start, end)) in loops.iter().enumerate() {
            for value in [index as u32, kind, start, end, 0, 0] {
                chunk.extend(value.to_le_bytes());
            }
        }
        chunk
    }

    #[test]
    fn auf_005_first_forward_smpl_loop_gives_the_loop_points() {
        let pcm = fmt(FORMAT_PCM, 1, 16, &[]);
        let wave = |sampler: Option<Vec<u8>>| {
            let mut chunks: Vec<(&[u8; 4], &[u8])> = vec![(b"fmt ", &pcm)];
            if let Some(sampler) = &sampler {
                chunks.push((b"smpl", sampler));
            }
            chunks.push((b"data", &[0; 8]));
            check(&file(&chunks))
        };
        // The chunk's end is inclusive; CS_LOOP_END is exclusive.
        assert_eq!(wave(Some(smpl(&[(0, 4410, 88199)]))), Ok(Some(4410..88200)));
        // Further loops are ignored, whatever their type.
        assert_eq!(
            wave(Some(smpl(&[(0, 10, 19), (1, 2, 3), (2, 5, 6)]))),
            Ok(Some(10..20))
        );
        // No loops, or no smpl chunk, means no loop points.
        assert_eq!(wave(Some(smpl(&[]))), Ok(None));
        assert_eq!(wave(None), Ok(None));
        for kind in [1, 2] {
            assert_eq!(
                wave(Some(smpl(&[(kind, 10, 19), (0, 10, 19)]))),
                Err(AudioError::Invalid(
                    "RIFF/WAVE smpl first loop must be forward (type 0)"
                ))
            );
        }
        let mut short = smpl(&[(0, 10, 19)]);
        short.truncate(short.len() - 1);
        assert_eq!(
            wave(Some(short)),
            Err(AudioError::Truncated("RIFF/WAVE smpl chunk"))
        );
    }

    #[test]
    fn t_auf_01_wave_formats_the_encoder_accepts() {
        for format in [
            fmt(FORMAT_PCM, 1, 16, &[]),
            fmt(FORMAT_PCM, 2, 24, &[0, 0]),
            fmt(FORMAT_IEEE_FLOAT, 2, 32, &[]),
            fmt(FORMAT_EXTENSIBLE, 2, 32, &extensible(1, 24)),
            fmt(FORMAT_EXTENSIBLE, 1, 64, &extensible(3, 64)),
        ] {
            let bytes = file(&[
                (b"LIST", b"INFO"),
                (b"odd!", &[1]),
                (b"fmt ", &format),
                (b"data", &[0; 8]),
            ]);
            assert_eq!(check(&bytes), Ok(None));
        }
    }

    /// Fuzz regression (crash-033ac024): 47,872 channels overflowed the decoder's block
    /// alignment computation.
    #[test]
    fn t_auf_01_fuzz_channel_overflow_is_an_error() {
        let bytes = file(&[(b"fmt ", &fmt(FORMAT_PCM, 0xbb00, 16, &[])), (b"data", &[0; 4])]);
        assert_eq!(check(&bytes), Err(AudioError::Channels(0xbb00)));
        let error = crate::audio::encode_opus(
            &bytes,
            &"x.wav".parse().unwrap(),
            crate::audio::AudioSource::Wav,
            32,
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "audio asset must have one or two channels, found 47872"
        );
    }

    #[test]
    fn t_auf_01_malformed_wave_files_are_errors() {
        let pcm = fmt(FORMAT_PCM, 1, 16, &[]);
        let cases: [(Vec<u8>, AudioError); 9] = [
            (
                file(&[(b"data", &[0; 4])]),
                AudioError::Invalid("RIFF/WAVE: data chunk before the fmt chunk"),
            ),
            (
                file(&[(b"fmt ", &pcm)]),
                AudioError::Invalid("RIFF/WAVE file without a data chunk"),
            ),
            (
                file(&[(b"fmt ", &pcm), (b"fmt ", &pcm)]),
                AudioError::Invalid("RIFF/WAVE: more than one fmt chunk"),
            ),
            (
                file(&[(b"fmt ", &fmt(7, 1, 8, &[])), (b"data", &[])]),
                AudioError::Invalid("RIFF/WAVE format (expected PCM or IEEE float)"),
            ),
            (
                file(&[(b"fmt ", &fmt(FORMAT_PCM, 1, 12, &[])), (b"data", &[])]),
                AudioError::Invalid("RIFF/WAVE bits per sample"),
            ),
            (
                file(&[(b"fmt ", &fmt(FORMAT_PCM, 1, 16, &[0; 4])), (b"data", &[])]),
                AudioError::Invalid("RIFF/WAVE fmt chunk"),
            ),
            (
                file(&[
                    (b"fmt ", &fmt(FORMAT_EXTENSIBLE, 1, 32, &extensible(3, 24))),
                    (b"data", &[]),
                ]),
                AudioError::Invalid("RIFF/WAVE format (expected PCM or IEEE float)"),
            ),
            (
                file(&[(b"fact", &[0; 8]), (b"fmt ", &pcm), (b"data", &[])]),
                AudioError::Invalid("RIFF/WAVE fact chunk"),
            ),
            (
                b"RIFF\xff\xff\xff\xffWAVE".to_vec(),
                AudioError::Invalid("RIFF/WAVE length"),
            ),
        ];
        for (bytes, error) in cases {
            assert_eq!(check(&bytes), Err(error));
        }
        let mut long = file(&[(b"fmt ", &pcm), (b"data", &[0; 4])]);
        // The data chunk claims one byte more than the file holds.
        let at = long.len() - 8;
        long[at..at + 4].copy_from_slice(&5_u32.to_le_bytes());
        assert_eq!(check(&long), Err(AudioError::Truncated("RIFF/WAVE chunk")));
    }
}
