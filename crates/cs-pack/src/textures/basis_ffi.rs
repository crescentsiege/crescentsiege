#![allow(unsafe_code)]

use basis_universal::{
    BasisTextureFormat,
    encoding::{ColorSpace, Compressor, CompressorParams},
};
use cs_formats::texture::{MAX_ASSET_BYTES, MAX_DIMENSION};
use image::RgbaImage;

use super::basis::Mode;
use crate::files::Result;

pub(super) fn encode_basis(
    image: &RgbaImage,
    mipmaps: &[RgbaImage],
    mode: Mode,
    color_space: ColorSpace,
) -> Result<Vec<u8>> {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    // Basis Universal 0.3.1 supports dimensions up to 16384, matching the texture format.
    if width == 0 || height == 0 || longest > MAX_DIMENSION || mipmaps.len() > longest.ilog2() as usize {
        return Err("invalid Basis source dimensions or mip count".into());
    }

    let mut params = CompressorParams::new();
    params.set_color_space(color_space);
    params.set_generate_mipmaps(false);
    match mode {
        Mode::Etc1s => {
            params.set_basis_format(BasisTextureFormat::ETC1S);
            params.set_etc1s_quality_level(255);
            // The binding uses the bundled encoder's fixed ETC1S effort of 2.
        }
        Mode::Uastc => {
            params.set_basis_format(BasisTextureFormat::UASTC4x4);
            params.set_uastc_quality_level(2);
            params.set_rdo_uastc(None);
        }
    }
    for (level, source) in std::iter::once(image).chain(mipmaps).enumerate() {
        let (w, h) = ((width >> level).max(1), (height >> level).max(1));
        let bytes = 4 * u64::from(w) * u64::from(h);
        if source.dimensions() != (w, h)
            || bytes > MAX_ASSET_BYTES as u64
            || source.as_raw().len() as u64 != bytes
        {
            return Err(format!("invalid RGBA8 source for Basis mip level {level}").into());
        }
        let mut dest = if level == 0 {
            params.source_image_mut(0)
        } else {
            params.source_mipmap_image_mut(0, (level - 1) as u32)
        };
        dest.init(source.as_raw(), w, h, 4);
    }

    let mut compressor = Compressor::new(1);
    // SAFETY: The params contain one valid, nonempty RGBA8 image and consecutive,
    // size-checked mips. Image initialization copies the pixels into the params.
    if !unsafe { compressor.init(&params) } {
        return Err("initializing the Basis compressor failed".into());
    }
    // SAFETY: Initialization succeeded with valid parameters. The compressor
    // owns its single-thread job pool and the source parameters remain in scope.
    unsafe { compressor.process() }.map_err(|error| format!("Basis encoding failed: {error:?}"))?;
    let size = compressor.basis_file_size() as usize;
    if size == 0 || size > MAX_ASSET_BYTES {
        return Err("Basis encoder output is empty or exceeds the texture size limit".into());
    }
    Ok(compressor.basis_file().to_vec())
}
