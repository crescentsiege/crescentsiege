use super::{
    ColorSpace, Error, Etc1sChannels, Payload, PixelFormat, Result, Supercompression, TextureInfo,
    UastcChannels,
};
use crate::texture::ktx2::{Reader, take};

const RGBSDA: u8 = 1;
const ETC1S: u8 = 163;
const UASTC: u8 = 166;

pub(super) fn vk_format(payload: Payload, space: ColorSpace) -> u32 {
    use PixelFormat::*;
    let Payload::Native(format) = payload else {
        return 0;
    };
    let (linear, srgb) = match format {
        Bc1Rgb => (131, 132),
        Bc1Rgba => (133, 134),
        Bc2 => (135, 136),
        Bc3 => (137, 138),
        Bc4Unorm => (139, 139),
        Bc4Snorm => (140, 140),
        Bc5Unorm => (141, 141),
        Bc5Snorm => (142, 142),
        Bc7 => (145, 146),
        Rgba8 => (37, 43),
        Bgra8 => (44, 50),
        R8 => (9, 15),
        Packed16(super::Packed16::R5G6B5) => (4, 4),
        Packed16(super::Packed16::A1R5G5B5) => (8, 8),
        Packed16(super::Packed16::A4R4G4B4) => (1_000_340_000, 1_000_340_000),
    };
    match space {
        ColorSpace::Linear => linear,
        ColorSpace::Srgb => srgb,
    }
}

fn native_format(vk: u32) -> Result<PixelFormat> {
    use PixelFormat::*;
    Ok(match vk {
        131 | 132 => Bc1Rgb,
        133 | 134 => Bc1Rgba,
        135 | 136 => Bc2,
        137 | 138 => Bc3,
        139 => Bc4Unorm,
        140 => Bc4Snorm,
        141 => Bc5Unorm,
        142 => Bc5Snorm,
        145 | 146 => Bc7,
        37 | 43 => Rgba8,
        44 | 50 => Bgra8,
        9 | 15 => R8,
        4 => Packed16(super::Packed16::R5G6B5),
        8 => Packed16(super::Packed16::A1R5G5B5),
        1_000_340_000 => Packed16(super::Packed16::A4R4G4B4),
        _ => return Err(Error::VulkanFormat(vk)),
    })
}

pub(super) fn type_size(payload: Payload) -> u32 {
    if matches!(payload, Payload::Native(PixelFormat::Packed16(_))) {
        2
    } else {
        1
    }
}

#[derive(Clone, Copy)]
struct Sample {
    offset: u16,
    bits: u8,
    channel: u8,
    lower: u32,
    upper: u32,
}

const fn sample(offset: u16, bits: u8, channel: u8) -> Sample {
    let (lower, upper) = if channel & 64 != 0 {
        (0x8000_0000, 0x7fff_ffff)
    } else if bits >= 32 {
        (0, u32::MAX)
    } else {
        (0, (1 << bits) - 1)
    };
    Sample {
        offset,
        bits,
        channel,
        lower,
        upper,
    }
}

const fn block(offset: u16, channel: u8) -> Sample {
    sample(offset, 64, channel)
}

fn layout(payload: Payload) -> (u8, &'static [Sample]) {
    use Payload::*;
    use PixelFormat::*;
    match payload {
        Native(Bc1Rgb) => (128, const { &[block(0, 0)] }),
        Native(Bc1Rgba) => (128, const { &[block(0, 1)] }),
        Native(Bc2) => (129, const { &[block(0, 15), block(64, 0)] }),
        Native(Bc3) => (130, const { &[block(0, 15), block(64, 0)] }),
        Native(Bc4Unorm) => (131, const { &[block(0, 0)] }),
        Native(Bc4Snorm) => (131, const { &[block(0, 64)] }),
        Native(Bc5Unorm) => (132, const { &[block(0, 0), block(64, 1)] }),
        Native(Bc5Snorm) => (132, const { &[block(0, 64), block(64, 65)] }),
        Native(Bc7) => (134, const { &[sample(0, 128, 0)] }),
        Native(R8) => (RGBSDA, const { &[sample(0, 8, 0)] }),
        Native(Rgba8) => (
            RGBSDA,
            const {
                &[
                    sample(0, 8, 0),
                    sample(8, 8, 1),
                    sample(16, 8, 2),
                    sample(24, 8, 15),
                ]
            },
        ),
        Native(Bgra8) => (
            RGBSDA,
            const {
                &[
                    sample(0, 8, 2),
                    sample(8, 8, 1),
                    sample(16, 8, 0),
                    sample(24, 8, 15),
                ]
            },
        ),
        Native(Packed16(super::Packed16::R5G6B5)) => (
            RGBSDA,
            const { &[sample(0, 5, 2), sample(5, 6, 1), sample(11, 5, 0)] },
        ),
        Native(Packed16(super::Packed16::A1R5G5B5)) => (
            RGBSDA,
            const {
                &[
                    sample(0, 5, 2),
                    sample(5, 5, 1),
                    sample(10, 5, 0),
                    sample(15, 1, 15),
                ]
            },
        ),
        Native(Packed16(super::Packed16::A4R4G4B4)) => (
            RGBSDA,
            const {
                &[
                    sample(0, 4, 2),
                    sample(4, 4, 1),
                    sample(8, 4, 0),
                    sample(12, 4, 15),
                ]
            },
        ),
        Etc1s(Etc1sChannels::Rgb) => (ETC1S, const { &[block(0, 0)] }),
        Etc1s(Etc1sChannels::Rgba) => (ETC1S, const { &[block(0, 0), block(64, 15)] }),
        Etc1s(Etc1sChannels::Rrr) => (ETC1S, const { &[block(0, 3)] }),
        Etc1s(Etc1sChannels::RrrGgg) => (ETC1S, const { &[block(0, 3), block(64, 4)] }),
        Uastc(UastcChannels::Rgb) => (UASTC, const { &[sample(0, 128, 0)] }),
        Uastc(UastcChannels::Rgba) => (UASTC, const { &[sample(0, 128, 3)] }),
        Uastc(UastcChannels::Rrr) => (UASTC, const { &[sample(0, 128, 4)] }),
        Uastc(UastcChannels::Rrrg) => (UASTC, const { &[sample(0, 128, 5)] }),
        Uastc(UastcChannels::Rg) => (UASTC, const { &[sample(0, 128, 6)] }),
    }
}

fn dimensions_and_planes(payload: Payload) -> ([u8; 4], [u8; 8]) {
    let (w, h, bytes) = payload.block_layout();
    let planes = match payload {
        Payload::Etc1s(channels) => [
            8,
            if channels.has_second_slice() { 8 } else { 0 },
            0,
            0,
            0,
            0,
            0,
            0,
        ],
        _ => [bytes as u8, 0, 0, 0, 0, 0, 0, 0],
    };
    ([(w - 1) as u8, (h - 1) as u8, 0, 0], planes)
}

fn basis_payload(model: u8, samples: &[u8]) -> Result<Payload> {
    let channel = |offset| samples.get(offset).map(|byte| byte & 15);
    let payload = match (model, samples.len(), channel(3), channel(19)) {
        (ETC1S, 16, Some(0), None) => Payload::Etc1s(Etc1sChannels::Rgb),
        (ETC1S, 32, Some(0), Some(15)) => Payload::Etc1s(Etc1sChannels::Rgba),
        (ETC1S, 16, Some(3), None) => Payload::Etc1s(Etc1sChannels::Rrr),
        (ETC1S, 32, Some(3), Some(4)) => Payload::Etc1s(Etc1sChannels::RrrGgg),
        (UASTC, 16, Some(0), None) => Payload::Uastc(UastcChannels::Rgb),
        (UASTC, 16, Some(3), None) => Payload::Uastc(UastcChannels::Rgba),
        (UASTC, 16, Some(4), None) => Payload::Uastc(UastcChannels::Rrr),
        (UASTC, 16, Some(5), None) => Payload::Uastc(UastcChannels::Rrrg),
        (UASTC, 16, Some(6), None) => Payload::Uastc(UastcChannels::Rg),
        _ => return Err(Error::Container("unsupported Basis DFD color model or channels")),
    };
    Ok(payload)
}

pub(super) struct Descriptor {
    pub payload: Payload,
    pub color_space: ColorSpace,
    pub color_primaries: u8,
    pub premultiplied_alpha: bool,
}

pub(super) fn read(bytes: &[u8], vk: u32, scheme: Supercompression) -> Result<Descriptor> {
    let mut sections = Reader::new(bytes, "DFD");
    if sections.u32()? as usize != bytes.len() || sections.u32()? != 0 {
        return Err(Error::Container("invalid DFD size or basic block vendor/type"));
    }
    let version = sections.u16()?;
    let block_size = sections.u16()? as usize;
    if version != 2 || block_size < 24 || !(block_size - 24).is_multiple_of(16) {
        return Err(Error::Container("invalid DFD basic block version or size"));
    }
    let mut basic = Reader::new(
        take(&mut sections.bytes, block_size - 8, "DFD basic block")?,
        "DFD basic block",
    );
    let [model, primaries, transfer, flags] = basic.array()?;
    let color_space = match transfer {
        1 => ColorSpace::Linear,
        2 => ColorSpace::Srgb,
        _ => return Err(Error::Container("unsupported DFD transfer function")),
    };
    if flags > 1 {
        return Err(Error::Container("unsupported DFD flags"));
    }
    let dimensions: [u8; 4] = basic.array()?;
    let planes: [u8; 8] = basic.array()?;
    let payload = if vk == 0 {
        basis_payload(model, basic.bytes)?
    } else {
        let format = native_format(vk)?;
        if color_space == ColorSpace::Linear && vk != vk_format(Payload::Native(format), color_space) {
            return Err(Error::Container("sRGB Vulkan format requires an sRGB DFD"));
        }
        Payload::Native(format)
    };

    let (expected_model, samples) = layout(payload);
    let (expected_dimensions, expected_planes) = dimensions_and_planes(payload);
    // Earlier KTX revisions specified zero plane sizes for supercompressed data.
    let allowed_planes = planes == expected_planes || (scheme != Supercompression::None && planes == [0; 8]);
    if model != expected_model
        || dimensions != expected_dimensions
        || !allowed_planes
        || basic.bytes.len() != 16 * samples.len()
    {
        return Err(Error::Container("DFD layout does not match the payload format"));
    }
    for sample in samples {
        let offset = basic.u16()?;
        let [length, channel] = basic.array()?;
        let position = basic.u32()?;
        let lower = basic.u32()?;
        let upper = basic.u32()?;
        // The data format allows a sample to be marked linear independent of the transfer.
        if offset != sample.offset
            || length != sample.bits - 1
            || channel & !16 != sample.channel
            || position != 0
            || lower != sample.lower
            || upper != sample.upper
        {
            return Err(Error::Container("DFD sample does not match the payload format"));
        }
    }
    while !sections.bytes.is_empty() {
        let vendor_and_type = sections.u32()?;
        let _version = sections.u16()?;
        let size = sections.u16()? as usize;
        if vendor_and_type == 0 || size < 8 || !size.is_multiple_of(4) {
            return Err(Error::Container("invalid DFD extension block"));
        }
        take(&mut sections.bytes, size - 8, "DFD extension block")?;
    }
    Ok(Descriptor {
        payload,
        color_space,
        color_primaries: primaries,
        premultiplied_alpha: flags != 0,
    })
}

pub(super) fn write(info: TextureInfo<'_>) -> Vec<u8> {
    let (model, samples) = layout(info.payload);
    let (dimensions, planes) = dimensions_and_planes(info.payload);
    let block_size = 24 + 16 * samples.len() as u16;
    let mut bytes = Vec::with_capacity(4 + usize::from(block_size));
    bytes.extend_from_slice(&(4 + u32::from(block_size)).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes()); // Khronos vendor, basic descriptor type.
    bytes.extend_from_slice(&2u16.to_le_bytes()); // Basic descriptor version.
    bytes.extend_from_slice(&block_size.to_le_bytes());
    let transfer = match info.color_space {
        ColorSpace::Linear => 1,
        ColorSpace::Srgb => 2,
    };
    bytes.extend_from_slice(&[
        model,
        info.color_primaries,
        transfer,
        u8::from(info.premultiplied_alpha),
    ]);
    bytes.extend_from_slice(&dimensions);
    bytes.extend_from_slice(&planes);
    for sample in samples {
        let mut channel = sample.channel;
        if transfer == 2 && channel == 15 {
            channel |= 16; // Alpha is linear in sRGB textures.
        }
        bytes.extend_from_slice(&sample.offset.to_le_bytes());
        bytes.extend_from_slice(&[sample.bits - 1, channel]);
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&sample.lower.to_le_bytes());
        bytes.extend_from_slice(&sample.upper.to_le_bytes());
    }
    bytes
}
