use super::comments::Comments;
use super::{
    AudioCodec, AudioError, AudioHeader, FlacHeader, MAX_DURATION_SECONDS, check_channels, check_duration,
    take,
};

pub(super) fn validate(mut input: &[u8]) -> Result<AudioHeader, AudioError> {
    let len = 4 + input.len();
    let (kind, mut last, block) = metadata_block(&mut input)?;
    if kind != 0 {
        return Err(AudioError::Invalid(
            "first FLAC metadata block (expected STREAMINFO)",
        ));
    }
    let [min_hi, min_lo, max_hi, max_lo, a, b, c, d, e, f, fields @ ..] = block else {
        return Err(AudioError::Invalid("FLAC STREAMINFO size"));
    };
    let Some((packed, md5)) = fields.split_first_chunk::<8>() else {
        return Err(AudioError::Invalid("FLAC STREAMINFO size"));
    };
    if md5.len() != 16 {
        return Err(AudioError::Invalid("FLAC STREAMINFO size"));
    }

    let min_block_size = u16::from_be_bytes([*min_hi, *min_lo]);
    let max_block_size = u16::from_be_bytes([*max_hi, *max_lo]);
    if min_block_size < 16 || min_block_size > max_block_size {
        return Err(AudioError::Invalid("FLAC STREAMINFO block sizes"));
    }
    let min_frame_size = u32::from_be_bytes([0, *a, *b, *c]);
    let max_frame_size = u32::from_be_bytes([0, *d, *e, *f]);
    if max_frame_size != 0 && min_frame_size > max_frame_size {
        return Err(AudioError::Invalid("FLAC STREAMINFO frame sizes"));
    }
    let packed = u64::from_be_bytes(*packed);
    let sample_rate = (packed >> 44) as u32;
    let channels = ((packed >> 41) & 7) as u16 + 1;
    let bits_per_sample = ((packed >> 36) & 31) as u8 + 1;
    let total = packed & ((1 << 36) - 1);
    if sample_rate == 0 || bits_per_sample < 4 {
        return Err(AudioError::Invalid("FLAC STREAMINFO sample rate or bit depth"));
    }
    check_channels(channels)?;
    check_duration(total, sample_rate)?;
    let frames = (total != 0).then_some(total);

    let mut comments = None;
    while !last {
        let (kind, is_last, block) = metadata_block(&mut input)?;
        match kind {
            0 => return Err(AudioError::Invalid("duplicate FLAC STREAMINFO")),
            4 => {
                if comments.is_some() {
                    return Err(AudioError::Invalid("duplicate FLAC Vorbis comment block"));
                }
                let mut block = block;
                comments = Some(Comments::read(&mut block)?);
                if !block.is_empty() {
                    return Err(AudioError::Invalid("FLAC Vorbis comment block length"));
                }
            }
            127 => return Err(AudioError::Invalid("FLAC metadata block type")),
            _ => {}
        }
        last = is_last;
    }
    if !matches!(input, [0xff, 0xf8 | 0xf9, ..]) {
        return Err(AudioError::Invalid("first FLAC audio frame sync"));
    }
    let (loop_points, gain_db) = comments
        .unwrap_or_default()
        .finish(frames.unwrap_or(MAX_DURATION_SECONDS * u64::from(sample_rate)))?;
    Ok(AudioHeader {
        codec: AudioCodec::Flac(FlacHeader {
            first_frame: len - input.len(),
            bits_per_sample,
            max_block_size,
        }),
        channels,
        sample_rate,
        frames,
        loop_points,
        gain_db,
    })
}

fn metadata_block<'a>(input: &mut &'a [u8]) -> Result<(u8, bool, &'a [u8]), AudioError> {
    let [flags, hi, mid, lo] = take(input, 4, "FLAC metadata header")? else {
        return Err(AudioError::Truncated("FLAC metadata header"));
    };
    let len = u32::from_be_bytes([0, *hi, *mid, *lo]) as usize;
    let block = take(input, len, "FLAC metadata block")?;
    Ok((flags & 0x7f, flags & 0x80 != 0, block))
}
