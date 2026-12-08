use std::borrow::Cow;

use super::{
    DeviceCaps, Error, Packed16, Payload, PixelFormat, Quality, Result, SourceLevel, Supercompression,
    Texture, UploadLevel, basis, image_layout, level_bytes, reserve_zeroed,
};

/// Choose the upload format for the declared payload and capabilities.
pub fn target_format(payload: Payload, caps: DeviceCaps) -> Result<PixelFormat> {
    if !caps.bc {
        return Err(Error::DeviceWithoutBc);
    }
    let format = match payload {
        Payload::Native(PixelFormat::Packed16(packed)) => {
            let supported = match packed {
                Packed16::R5G6B5 => caps.r5g6b5,
                Packed16::A1R5G5B5 => caps.a1r5g5b5,
                Packed16::A4R4G4B4 => caps.a4r4g4b4,
            };
            if supported {
                PixelFormat::Packed16(packed)
            } else {
                PixelFormat::Rgba8
            }
        }
        Payload::Native(format) => format,
        Payload::Uastc(_) => PixelFormat::Bc7,
        Payload::Etc1s(channels) => {
            if channels.has_second_slice() {
                PixelFormat::Bc3
            } else {
                PixelFormat::Bc1Rgb
            }
        }
    };
    Ok(format)
}

/// First mip to use, leaving at least one level for a nonempty chain.
pub fn first_mip(level_count: u32, quality: Quality, lowq_skip: Option<u32>) -> u32 {
    let skip = match quality {
        Quality::High => 0,
        Quality::Medium => 1,
        Quality::Low => lowq_skip.unwrap_or(1).max(1),
    };
    skip.min(level_count.saturating_sub(1))
}

/// Convert the selected mip chain into tight CPU upload data, largest mip first.
pub fn prepare<'a>(
    texture: &Texture<'a>,
    device_caps: DeviceCaps,
    quality: Quality,
) -> Result<Vec<UploadLevel<'a>>> {
    prepare_with_min_side(texture, device_caps, quality, 1)
}

/// Prepare the selected chain without reducing either side of the uploaded top level below the floor.
pub fn prepare_with_min_side<'a>(
    texture: &Texture<'a>,
    device_caps: DeviceCaps,
    quality: Quality,
    reduce_min_side: u16,
) -> Result<Vec<UploadLevel<'a>>> {
    let info = texture.info;
    let target = target_format(info.payload, device_caps)?;
    let requested = first_mip(texture.levels.len() as u32, quality, info.metadata.lowq_skip) as usize;
    let min_side = u32::from(reduce_min_side);
    let first = texture
        .levels
        .iter()
        .take(requested + 1)
        .rposition(|level| level.width.min(level.height) >= min_side)
        .unwrap_or(0);
    let decoder = LevelDecoder::new(texture)?;
    let mut levels = Vec::with_capacity(texture.levels.len() - first);
    for (index, level) in texture.levels.iter().enumerate().skip(first) {
        let index = index as u32;
        let (row_bytes, image_bytes) = image_layout(target.block_layout(), level.width, level.height);
        levels.push(UploadLevel {
            source_level: index,
            width: level.width,
            height: level.height,
            shape: info.shape,
            format: target,
            color_space: info.color_space,
            row_bytes,
            image_bytes,
            bytes: decoder.level(level, index, target)?,
        });
    }
    Ok(levels)
}

/// Prepare only the largest mip level, regardless of the texture's quality metadata.
pub fn prepare_top<'a>(texture: &Texture<'a>, caps: DeviceCaps) -> Result<Cow<'a, [u8]>> {
    let target = target_format(texture.info.payload, caps)?;
    let level = texture
        .levels
        .first()
        .ok_or(Error::Container("missing top level"))?;
    LevelDecoder::new(texture)?.level(level, 0, target)
}

pub(super) fn validate_levels(texture: &Texture<'_>) -> Result<()> {
    // Native bytes need only the size and layout checks already performed by read().
    if matches!(texture.info.payload, Payload::Native(_))
        && texture.supercompression == Supercompression::None
    {
        return Ok(());
    }
    let decoder = LevelDecoder::new(texture)?;
    let target = match texture.info.payload {
        Payload::Native(format) => format,
        payload => target_format(payload, DeviceCaps::default())?,
    };
    for (index, level) in texture.levels.iter().enumerate() {
        if let Payload::Uastc(_) = texture.info.payload
            && texture.supercompression == Supercompression::None
        {
            for block in level.stored_bytes.as_chunks::<16>().0 {
                basis::uastc_block(block, index as u32)?;
            }
        } else {
            decoder.level(level, index as u32, target)?;
        }
    }
    Ok(())
}

struct LevelDecoder<'a, 'tex> {
    texture: &'tex Texture<'a>,
    etc1s: Option<(basis::Global<'a>, basisu::basislz::etc1s::Etc1sTranscoder)>,
}

impl<'a, 'tex> LevelDecoder<'a, 'tex> {
    fn new(texture: &'tex Texture<'a>) -> Result<Self> {
        let etc1s = if matches!(texture.info.payload, Payload::Etc1s(_)) {
            let global = basis::Global::parse(texture)?;
            let decoder = global.decoder()?;
            Some((global, decoder))
        } else {
            None
        };
        Ok(Self { texture, etc1s })
    }

    fn level(&self, level: &SourceLevel<'a>, index: u32, target: PixelFormat) -> Result<Cow<'a, [u8]>> {
        let info = self.texture.info;
        let zstd = self.texture.supercompression == Supercompression::Zstd;
        let len = level_bytes(target.block_layout(), level.width, level.height, info.shape)?;
        match info.payload {
            Payload::Native(format) if format == target => {
                if zstd {
                    let mut out = reserve_zeroed(len)?;
                    inflate(level.stored_bytes, &mut out, index)?;
                    Ok(Cow::Owned(out))
                } else {
                    Ok(Cow::Borrowed(level.stored_bytes))
                }
            }
            Payload::Native(PixelFormat::Packed16(packed)) => {
                let mut out = reserve_zeroed(len)?;
                if zstd {
                    expand_compressed(level.stored_bytes, &mut out, index, packed)?;
                } else {
                    for (src, dst) in level
                        .stored_bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .zip(out.as_chunks_mut::<4>().0)
                    {
                        *dst = expand_packed_pixel(packed, u16::from_le_bytes(*src));
                    }
                }
                Ok(Cow::Owned(out))
            }
            Payload::Uastc(_) => {
                let mut out = reserve_zeroed(len)?;
                if zstd {
                    inflate(level.stored_bytes, &mut out, index)?;
                    for block in out.as_chunks_mut::<16>().0 {
                        *block = basis::uastc_block(block, index)?;
                    }
                } else {
                    for (src, dst) in level
                        .stored_bytes
                        .as_chunks::<16>()
                        .0
                        .iter()
                        .zip(out.as_chunks_mut::<16>().0)
                    {
                        *dst = basis::uastc_block(src, index)?;
                    }
                }
                Ok(Cow::Owned(out))
            }
            Payload::Etc1s(channels) => {
                let (global, decoder) = self
                    .etc1s
                    .as_ref()
                    .ok_or(Error::Container("missing ETC1S decoder"))?;
                let mut out = reserve_zeroed(len)?;
                global.transcode_level(self.texture, index, decoder, channels, target, &mut out)?;
                Ok(Cow::Owned(out))
            }
            Payload::Native(_) => Err(Error::Container("unavailable native texture format")),
        }
    }
}

pub(super) fn check_zstd(data: &[u8], expected: u64, index: u32) -> Result<()> {
    let err = |reason| Error::Level { index, reason };
    // A KTX2 level contains exactly one RFC 8878 frame, with no dictionary or skippable frame.
    if !data.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        || zstd::zstd_safe::find_frame_compressed_size(data) != Ok(data.len())
        || zstd::zstd_safe::get_dict_id_from_frame(data).is_some()
    {
        return Err(err("expected a single complete zstd frame without a dictionary"));
    }
    let content_size =
        zstd::zstd_safe::get_frame_content_size(data).map_err(|_| err("invalid zstd frame header"))?;
    if content_size.is_some_and(|size| size != expected) {
        return Err(err("zstd frame content size does not match the level"));
    }
    Ok(())
}

fn inflate(data: &[u8], output: &mut [u8], index: u32) -> Result<()> {
    // One-shot decoding uses the caller's output as history. The exact checked
    // output size bounds inflation, independently of any size in the frame.
    let written =
        zstd::bulk::decompress_to_buffer(data, output).map_err(|source| Error::Zstd { index, source })?;
    if written != output.len() {
        return Err(Error::Level {
            index,
            reason: "zstd decoded byte count does not match the level",
        });
    }
    Ok(())
}

fn expand_compressed(data: &[u8], output: &mut [u8], index: u32, format: Packed16) -> Result<()> {
    // Inflate the packed pixels into the tail of the upload buffer. Expanding
    // forward only overwrites source words that have already been read.
    let half = output.len() / 2;
    let tail = output
        .get_mut(half..)
        .ok_or(Error::Container("invalid packed upload length"))?;
    inflate(data, tail, index)?;
    let words = output.as_chunks_mut::<2>().0;
    for pixel in 0..half / 2 {
        let word = words
            .get(half / 2 + pixel)
            .ok_or(Error::Container("missing packed pixel"))?;
        let rgba = expand_packed_pixel(format, u16::from_le_bytes(*word));
        let [low, high] = words
            .get_mut(2 * pixel..2 * pixel + 2)
            .ok_or(Error::Container("missing expanded pixel storage"))?
        else {
            return Err(Error::Container("invalid expanded pixel storage"));
        };
        let [r, g, b, a] = rgba;
        *low = [r, g];
        *high = [b, a];
    }
    Ok(())
}

/// Convert one Vulkan packed word to RGBA8 by replicating the channel high bits.
pub fn expand_packed_pixel(format: Packed16, word: u16) -> [u8; 4] {
    let expand4 = |word: u16| {
        let n = word as u8 & 0x0f;
        (n << 4) | n
    };
    let expand5 = |word: u16| {
        let n = word as u8 & 0x1f;
        (n << 3) | (n >> 2)
    };
    match format {
        Packed16::R5G6B5 => {
            let g = (word >> 5) as u8 & 0x3f;
            [expand5(word >> 11), (g << 2) | (g >> 4), expand5(word), 255]
        }
        Packed16::A1R5G5B5 => [
            expand5(word >> 10),
            expand5(word >> 5),
            expand5(word),
            (word >> 15) as u8 * 255,
        ],
        Packed16::A4R4G4B4 => [
            expand4(word >> 8),
            expand4(word >> 4),
            expand4(word),
            expand4(word >> 12),
        ],
    }
}
