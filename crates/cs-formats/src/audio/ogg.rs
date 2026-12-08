use std::io::{self, Read};

use super::comments::Comments;
use super::{
    AudioCodec, AudioError, AudioHeader, MIX_RATE, OpusHeader, check_channels, check_duration, take,
};

const NO_GRANULE: u64 = u64::MAX;
const CONTINUED: u8 = 1;
const BOS: u8 = 2;
const EOS: u8 = 4;
const MAX_AUDIO_PACKET: usize = 61_440;
const MAX_PACKET_FRAMES: u64 = 5_760;

pub(super) fn validate(bytes: &[u8]) -> Result<AudioHeader, AudioError> {
    let mut remaining = bytes;
    let first = Page::read(&mut remaining, true)?;
    if first.flags != BOS || first.sequence != 0 || first.granule != 0 || !matches!(first.laces, [0..=254]) {
        return Err(AudioError::Invalid("Ogg Opus identification page"));
    }
    let (channels, mut opus) = read_head(first.body)?;
    let mut pages = Pages {
        remaining,
        serial: first.serial,
        sequence: 1,
        continued: false,
    };

    let mut tag_bytes = pages.remaining;
    loop {
        let page = pages.next()?;
        if page.flags & EOS != 0 {
            return Err(AudioError::Invalid("OpusTags end of stream"));
        }
        let valid = if pages.continued {
            page.granule == NO_GRANULE && page.laces.iter().all(|&lace| lace == 255)
        } else {
            page.granule == 0
                && page
                    .laces
                    .split_last()
                    .is_some_and(|(_, prefix)| prefix.iter().all(|&lace| lace == 255))
        };
        if !valid {
            return Err(AudioError::Invalid("Ogg Opus comment page"));
        }
        if !pages.continued {
            break;
        }
    }
    let tags_len = tag_bytes.len() - pages.remaining.len();
    let mut tags = TagReader {
        pages: take(&mut tag_bytes, tags_len, "OpusTags")?,
        body: &[],
    };
    let mut magic = [0; 8];
    tags.read_exact(&mut magic)
        .map_err(|_| AudioError::Truncated("OpusTags"))?;
    if &magic != b"OpusTags" {
        return Err(AudioError::Invalid("OpusTags signature"));
    }
    let comments = Comments::read(tags)?;

    opus.first_audio_page = bytes.len() - pages.remaining.len();
    let frames = audio_length(pages, u64::from(opus.pre_skip))?;
    let (loop_points, gain_db) = comments.finish(frames)?;
    Ok(AudioHeader {
        codec: AudioCodec::Opus(opus),
        channels,
        sample_rate: MIX_RATE,
        frames: Some(frames),
        loop_points,
        gain_db,
    })
}

fn read_head(bytes: &[u8]) -> Result<(u16, OpusHeader), AudioError> {
    let [
        b'O',
        b'p',
        b'u',
        b's',
        b'H',
        b'e',
        b'a',
        b'd',
        version,
        channels,
        skip_lo,
        skip_hi,
        _,
        _,
        _,
        _,
        gain_lo,
        gain_hi,
        family,
        extra @ ..,
    ] = bytes
    else {
        return Err(AudioError::Invalid("OpusHead"));
    };
    if !(1..=15).contains(version) {
        return Err(AudioError::Invalid("OpusHead version"));
    }
    let channels = u16::from(*channels);
    check_channels(channels)?;
    let (streams, coupled_streams, mapping, extension) = match (*family, channels, extra) {
        (0, 1, extension) => (1, 0, [0, 255], extension),
        (0, 2, extension) => (1, 1, [0, 1], extension),
        (1, 1, [streams, coupled, mono, extension @ ..]) => (*streams, *coupled, [*mono, 255], extension),
        (1, 2, [streams, coupled, left, right, extension @ ..]) => {
            (*streams, *coupled, [*left, *right], extension)
        }
        _ => return Err(AudioError::Invalid("OpusHead channel mapping")),
    };
    if *version == 1 && !extension.is_empty() {
        return Err(AudioError::Invalid("OpusHead size"));
    }
    let decoded_channels = u16::from(streams) + u16::from(coupled_streams);
    if streams == 0
        || coupled_streams > streams
        || mapping
            .iter()
            .any(|&index| index != 255 && u16::from(index) >= decoded_channels)
    {
        return Err(AudioError::Invalid("OpusHead channel mapping"));
    }
    check_channels(decoded_channels)?;
    Ok((
        channels,
        OpusHeader {
            first_audio_page: 0,
            pre_skip: u16::from_le_bytes([*skip_lo, *skip_hi]),
            output_gain: i16::from_le_bytes([*gain_lo, *gain_hi]),
            streams,
            coupled_streams,
            mapping,
        },
    ))
}

fn audio_length(mut pages: Pages<'_>, pre_skip: u64) -> Result<u64, AudioError> {
    let mut initial_position = 0;
    let mut previous_granule = None;
    let mut packet = PacketPrefix::default();
    loop {
        let page = pages.next()?;
        let eos = page.flags & EOS != 0;
        let duration = packet.page_duration(&page)?;
        if duration == 0 {
            if eos || page.granule != NO_GRANULE {
                return Err(AudioError::Invalid("Ogg Opus granule without audio packet"));
            }
            continue;
        }

        if page.granule > i64::MAX as u64 {
            return Err(AudioError::Invalid("Ogg Opus granule position"));
        }
        let granule = page.granule;
        if let Some(previous) = previous_granule {
            let added = granule.checked_sub(previous);
            if (!eos && added != Some(duration)) || (eos && !added.is_some_and(|n| n <= duration)) {
                return Err(AudioError::Invalid("Ogg Opus granule progression"));
            }
        } else if !eos && granule < duration {
            return Err(AudioError::Invalid("first Ogg Opus audio granule"));
        } else {
            initial_position = granule.saturating_sub(duration);
        }
        // A cropped stream may start at a nonzero granule. Its duration starts at that origin.
        let kept = granule - initial_position;
        check_duration(kept.saturating_sub(pre_skip), MIX_RATE)?;
        if eos {
            if pages.continued || !pages.remaining.is_empty() {
                return Err(AudioError::Invalid("Ogg Opus end of stream"));
            }
            return kept
                .checked_sub(pre_skip)
                .ok_or(AudioError::Invalid("Opus pre-skip"));
        }
        previous_granule = Some(granule);
    }
}

#[derive(Default)]
struct PacketPrefix {
    len: usize,
    toc: [u8; 2],
}

impl PacketPrefix {
    fn page_duration(&mut self, page: &Page<'_>) -> Result<u64, AudioError> {
        let mut body = page.body;
        let mut duration = 0;
        for &lace in page.laces {
            let chunk = take(&mut body, usize::from(lace), "Ogg packet")?;
            for (slot, &byte) in self.toc.iter_mut().skip(self.len).zip(chunk) {
                *slot = byte;
            }
            self.len += chunk.len();
            if self.len > MAX_AUDIO_PACKET {
                return Err(AudioError::Invalid("Opus audio packet size"));
            }
            if lace != 255 {
                duration += self.frames()?;
                self.len = 0;
            }
        }
        Ok(duration)
    }

    // RFC 6716 §3.1. The first Opus stream in a multistream packet has the same duration
    // as the others. The codec checks their actual framing and payloads at decode time.
    fn frames(&self) -> Result<u64, AudioError> {
        let [toc, second] = self.toc;
        if self.len == 0 {
            return Err(AudioError::Invalid("empty Opus audio packet"));
        }
        let count = match toc & 3 {
            0 => 1,
            1 | 2 => 2,
            _ if self.len >= 2 => u64::from(second & 0x3f),
            _ => return Err(AudioError::Invalid("truncated Opus TOC")),
        };
        let config = toc >> 3;
        let frame_size = match config {
            0..=11 if config & 3 == 3 => 2880,
            0..=11 => 480 << (config & 3),
            12..=15 => 480 << (config & 1),
            _ => 120 << (config & 3),
        };
        let total = count * frame_size;
        if !(1..=MAX_PACKET_FRAMES).contains(&total) {
            return Err(AudioError::Invalid("Opus TOC duration"));
        }
        Ok(total)
    }
}

struct Pages<'a> {
    remaining: &'a [u8],
    serial: u32,
    sequence: u32,
    continued: bool,
}

impl<'a> Pages<'a> {
    fn next(&mut self) -> Result<Page<'a>, AudioError> {
        let page = Page::read(&mut self.remaining, true)?;
        if page.serial != self.serial
            || page.sequence != self.sequence
            || page.flags & BOS != 0
            || (page.flags & CONTINUED != 0) != self.continued
        {
            return Err(AudioError::Invalid("Ogg page sequence, stream or continuation"));
        }
        self.sequence = self.sequence.wrapping_add(1);
        self.continued = page.laces.last() == Some(&255);
        Ok(page)
    }
}

struct Page<'a> {
    flags: u8,
    granule: u64,
    serial: u32,
    sequence: u32,
    laces: &'a [u8],
    body: &'a [u8],
}

impl<'a> Page<'a> {
    fn read(remaining: &mut &'a [u8], check_crc: bool) -> Result<Self, AudioError> {
        let header = take(remaining, 27, "Ogg page header")?;
        let [
            b'O',
            b'g',
            b'g',
            b'S',
            0,
            flags,
            g0,
            g1,
            g2,
            g3,
            g4,
            g5,
            g6,
            g7,
            s0,
            s1,
            s2,
            s3,
            p0,
            p1,
            p2,
            p3,
            c0,
            c1,
            c2,
            c3,
            count,
        ] = header
        else {
            return Err(AudioError::Invalid("Ogg page signature or version"));
        };
        if flags & !7 != 0 || *count == 0 {
            return Err(AudioError::Invalid("Ogg page flags or lacing count"));
        }
        let laces = take(remaining, usize::from(*count), "Ogg lacing table")?;
        let body = take(
            remaining,
            laces.iter().map(|&n| usize::from(n)).sum(),
            "Ogg page body",
        )?;
        if check_crc {
            let crc = ogg_crc(
                header
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(index, byte)| if (22..26).contains(&index) { 0 } else { byte })
                    .chain(laces.iter().copied())
                    .chain(body.iter().copied()),
            );
            if crc != u32::from_le_bytes([*c0, *c1, *c2, *c3]) {
                return Err(AudioError::Invalid("Ogg page checksum"));
            }
        }
        Ok(Self {
            flags: *flags,
            granule: u64::from_le_bytes([*g0, *g1, *g2, *g3, *g4, *g5, *g6, *g7]),
            serial: u32::from_le_bytes([*s0, *s1, *s2, *s3]),
            sequence: u32::from_le_bytes([*p0, *p1, *p2, *p3]),
            laces,
            body,
        })
    }
}

// A comment packet can span many pages. Its framing is validated above, so the reader
// can expose one borrowed page body at a time with no packet-sized allocation.
struct TagReader<'a> {
    pages: &'a [u8],
    body: &'a [u8],
}

impl Read for TagReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.body.is_empty() && !self.pages.is_empty() {
            self.body = Page::read(&mut self.pages, false).map_err(io::Error::other)?.body;
        }
        self.body.read(out)
    }
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut slots = table.as_mut_slice();
    let mut value = 0;
    while let Some((slot, rest)) = slots.split_first_mut() {
        let mut crc = value << 24;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc << 1) ^ if crc & 0x8000_0000 != 0 { 0x04c1_1db7 } else { 0 };
            bit += 1;
        }
        *slot = crc;
        value += 1;
        slots = rest;
    }
    table
};

fn ogg_crc(bytes: impl Iterator<Item = u8>) -> u32 {
    let mut crc = 0_u32;
    for byte in bytes {
        let index = usize::from((crc >> 24) as u8 ^ byte);
        crc = (crc << 8) ^ CRC_TABLE.get(index).copied().unwrap_or_default();
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{MAX_DURATION_SECONDS, validate as validate_asset};

    fn page(flags: u8, sequence: u32, granule: u64, laces: &[u8], body: &[u8]) -> Vec<u8> {
        let mut page = b"OggS\0".to_vec();
        page.push(flags);
        page.extend(granule.to_le_bytes());
        page.extend(32_u32.to_le_bytes());
        page.extend(sequence.to_le_bytes());
        page.extend([0; 4]);
        page.push(laces.len() as u8);
        page.extend(laces);
        page.extend(body);
        let crc = ogg_crc(page.iter().copied());
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        page
    }

    fn head() -> Vec<u8> {
        let mut head = b"OpusHead".to_vec();
        head.extend([1, 1]);
        head.extend(312_u16.to_le_bytes());
        head.extend(8_000_u32.to_le_bytes()); // Informational encoder rate.
        head.extend([0, 0, 0]);
        page(BOS, 0, 0, &[19], &head)
    }

    #[test]
    fn t_auf_01_validates_split_headers_and_packets() {
        let mut asset = head();
        let mut tags = b"OpusTags".to_vec();
        // The first comment's length crosses the page boundary.
        tags.extend(237_u32.to_le_bytes());
        tags.extend([b' '; 237]);
        tags.extend(2_u32.to_le_bytes());
        for text in ["CS_LOOP_START=0", "cs_loop_end=500"] {
            tags.extend((text.len() as u32).to_le_bytes());
            tags.extend(text.bytes());
        }
        let (first, second) = tags.split_at(255);
        asset.extend(page(0, 1, NO_GRANULE, &[255], first));
        asset.extend(page(CONTINUED, 2, 0, &[second.len() as u8], second));
        let mut first_packet = [0; 255];
        first_packet[0] = 0x98; // A 20 ms packet. Payload validation happens at decode.
        asset.extend(page(0, 3, NO_GRANULE, &[255], &first_packet));
        asset.extend(page(CONTINUED | EOS, 4, 900, &[1], &[0]));

        let header = validate_asset(&asset).unwrap();
        assert_eq!(header.frames, Some(588));
        assert_eq!(header.loop_points, Some(0..500));
        assert_eq!(header.sample_rate, MIX_RATE);

        let mut reversed_granule = asset.clone();
        reversed_granule.extend(page(EOS, 5, 0, &[1], &[0x98]));
        assert!(validate_asset(&reversed_granule).is_err());
        asset.truncate(asset.len() - 1);
        assert!(matches!(validate_asset(&asset), Err(AudioError::Truncated(_))));
    }

    #[test]
    fn t_auf_01_opus_duration_limit_uses_actual_granule_origin() {
        let mut asset = head();
        asset.extend(page(0, 1, 0, &[16], b"OpusTags\0\0\0\0\0\0\0\0"));
        let origin = 700_000;
        let packet_frames = 5_760;
        let count = (MAX_DURATION_SECONDS * u64::from(MIX_RATE) / packet_frames) as u32;
        for index in 0..count {
            // TOC encodes two 60 ms frames.
            let granule = origin + u64::from(index + 1) * packet_frames;
            asset.extend(page(0, index + 2, granule, &[1], &[0x19]));
        }
        let end = origin + u64::from(count) * packet_frames;
        // Include exactly 30 minutes of playable PCM after pre-skip.
        let mut at_limit = asset.clone();
        at_limit.extend(page(EOS, count + 2, end + 312, &[1], &[0x19]));
        assert_eq!(
            validate_asset(&at_limit).unwrap().frames,
            Some(MAX_DURATION_SECONDS * u64::from(MIX_RATE))
        );
        asset.extend(page(EOS, count + 2, end + 313, &[1], &[0x19]));
        assert_eq!(validate_asset(&asset), Err(AudioError::Duration));
    }

    #[test]
    fn t_auf_01_opus_channel_and_comment_length_bounds() {
        let mut bad = b"OpusHead".to_vec();
        bad.extend([1, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            validate_asset(&page(BOS, 0, 0, &[19], &bad)),
            Err(AudioError::Channels(3))
        );

        let mut invalid = head();
        let mut tags = b"OpusTags".to_vec();
        tags.extend(u32::MAX.to_le_bytes());
        invalid.extend(page(0, 1, 0, &[12], &tags));
        assert_eq!(
            validate_asset(&invalid),
            Err(AudioError::Truncated("comment data"))
        );
    }
}
