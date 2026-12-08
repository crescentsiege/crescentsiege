//! Building content packages and decoding source assets.

use std::{error::Error, io::Cursor};

use cs_formats::texture::{MAX_ASSET_BYTES, MAX_DIMENSION};
use image::{
    DynamicImage, ImageDecoder, Limits, RgbaImage, codecs::png::PngDecoder, codecs::tga::TgaDecoder,
};

pub mod audio;
mod build;
mod cli;
mod config;
#[cfg(feature = "dev")]
pub mod dev;
mod files;
mod kinds;
mod layout;
mod meshes;
mod progress;
mod releases;
mod tables;
mod textures;
mod validate;

pub use build::load_folder;
pub use cli::run_cli;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Compile a folder package and write its blobs and package index to a release store.
pub fn build_folder(
    folder: &std::path::Path,
    out: &std::path::Path,
    limits: cs_pack_core::Limits,
) -> Result<cs_pack_core::BlobHash> {
    let store = cs_pack_core::BlobStore::new(out, limits);
    build::package(folder, out, None, &store, &progress::Progress::default())
}

/// Decode the PNG's default image to RGBA8, within the texture format's size limits.
pub fn read_png(bytes: &[u8]) -> Result<RgbaImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_ASSET_BYTES as u64);
    decode(PngDecoder::with_limits(Cursor::new(bytes), limits)?)
}

/// Decode an uncompressed or run-length-encoded TGA to top-left RGBA8.
pub fn read_tga(bytes: &[u8]) -> Result<RgbaImage> {
    let image_type = bytes.get(2).ok_or("truncated TGA header")?;
    if !matches!(image_type, 1..=3 | 9..=11) {
        return Err("unsupported TGA image type".into());
    }
    let decoder = TgaDecoder::new(bytes)?;
    let (width, height) = decoder.dimensions();
    // Each uncompressed pixel takes at least a byte. An RLE packet takes at
    // least two bytes and emits at most 128 pixels.
    let max_pixels_per_byte = if *image_type >= 9 { 64 } else { 1 };
    if u64::from(width) * u64::from(height) > (bytes.len() as u64).saturating_mul(max_pixels_per_byte) {
        return Err("truncated TGA pixels".into());
    }
    decode(decoder)
}

fn decode(decoder: impl ImageDecoder) -> Result<RgbaImage> {
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || width.max(height) > MAX_DIMENSION {
        return Err(format!("texture dimensions must be between 1 and {MAX_DIMENSION}").into());
    }
    let rgba_bytes = 4 * u64::from(width) * u64::from(height);
    if decoder.total_bytes().max(rgba_bytes) > MAX_ASSET_BYTES as u64 {
        return Err(format!("decoded image exceeds the {MAX_ASSET_BYTES}-byte texture limit").into());
    }
    Ok(DynamicImage::from_decoder(decoder)?.into_rgba8())
}
