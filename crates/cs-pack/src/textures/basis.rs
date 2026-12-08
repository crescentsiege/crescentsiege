use std::borrow::Cow;

use basis_universal::{encoding, transcoding::Transcoder};
use cs_formats::texture::{
    self, ColorSpace, Etc1sChannels, Payload, Supercompression, TextureInfo, UastcChannels, WriteTexture,
};
use image::RgbaImage;

use super::basis_ffi;
use crate::files::Result;

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Etc1s,
    Uastc,
}

pub(super) fn write(
    info: TextureInfo<'_>,
    image: &RgbaImage,
    mipmaps: &[RgbaImage],
    mode: Mode,
) -> Result<Vec<u8>> {
    let color_space = match info.color_space {
        ColorSpace::Srgb => encoding::ColorSpace::Srgb,
        ColorSpace::Linear => encoding::ColorSpace::Linear,
    };
    let bytes = basis_ffi::encode_basis(image, mipmaps, mode, color_space)?;

    // The binding emits .basis. Its metadata API locates the packed slices and
    // codebooks so the CS writer can wrap them in KTX2 without decoding them.
    let reader = Transcoder::new();
    let file = reader.file_info(&bytes).ok_or("invalid Basis encoder output")?;
    let (payload, supercompression) = match (mode, file.m_has_alpha_slices) {
        (Mode::Etc1s, false) => (Payload::Etc1s(Etc1sChannels::Rgb), Supercompression::BasisLz),
        (Mode::Etc1s, true) => (Payload::Etc1s(Etc1sChannels::Rgba), Supercompression::BasisLz),
        (Mode::Uastc, false) => (Payload::Uastc(UastcChannels::Rgb), Supercompression::Zstd),
        (Mode::Uastc, true) => (Payload::Uastc(UastcChannels::Rgba), Supercompression::Zstd),
    };
    let count = mipmaps.len() + 1;
    if file.m_total_images != 1
        || file.m_etc1s != matches!(mode, Mode::Etc1s)
        || reader.image_level_count(&bytes, 0) as usize != count
    {
        return Err("unexpected Basis encoder output format or image count".into());
    }

    let mut global = Vec::new();
    if file.m_etc1s {
        for count in [file.m_total_endpoints, file.m_total_selectors] {
            global.extend_from_slice(&u16::try_from(count)?.to_le_bytes());
        }
        for size in [
            file.m_endpoint_codebook_size,
            file.m_selector_codebook_size,
            file.m_tables_size,
            0,
        ] {
            global.extend_from_slice(&size.to_le_bytes());
        }
    }
    let mut levels = Vec::with_capacity(count);
    for (level_index, source) in std::iter::once(image).chain(mipmaps).enumerate() {
        let level = reader
            .image_level_info(&bytes, 0, level_index as u32)
            .ok_or("missing Basis encoder output level")?;
        if (level.m_orig_width, level.m_orig_height) != source.dimensions() {
            return Err("unexpected Basis encoder output dimensions".into());
        }
        let rgb = section(&bytes, level.m_rgb_file_ofs, level.m_rgb_file_len)?;
        if file.m_etc1s {
            // KTX2 image descriptors use offsets relative to this mip level.
            let alpha_offset = if file.m_has_alpha_slices {
                level.m_rgb_file_len
            } else {
                0
            };
            for field in [0, 0, level.m_rgb_file_len, alpha_offset, level.m_alpha_file_len] {
                global.extend_from_slice(&field.to_le_bytes());
            }
        }
        if file.m_etc1s && file.m_has_alpha_slices {
            let alpha = section(&bytes, level.m_alpha_file_ofs, level.m_alpha_file_len)?;
            let mut packed = Vec::new();
            packed.try_reserve_exact(rgb.len() + alpha.len())?;
            packed.extend_from_slice(rgb);
            packed.extend_from_slice(alpha);
            levels.push(Cow::Owned(packed));
        } else {
            levels.push(Cow::Borrowed(rgb));
        }
    }
    if file.m_etc1s {
        for (offset, size) in [
            (file.m_endpoint_codebook_ofs, file.m_endpoint_codebook_size),
            (file.m_selector_codebook_ofs, file.m_selector_codebook_size),
            (file.m_tables_ofs, file.m_tables_size),
        ] {
            global.extend_from_slice(section(&bytes, offset, size)?);
        }
    }
    let levels: Vec<_> = levels.iter().map(Cow::as_ref).collect();
    Ok(texture::write(&WriteTexture {
        info: TextureInfo { payload, ..info },
        supercompression,
        levels: &levels,
        global_data: &global,
    })?)
}

fn section(bytes: &[u8], offset: u32, size: u32) -> Result<&[u8]> {
    offset
        .checked_add(size)
        .filter(|_| size != 0)
        .and_then(|end| bytes.get(offset as usize..end as usize))
        .ok_or_else(|| "invalid Basis encoder output section".into())
}
