//! CS texture format version 1. See `docs/formats/texture.md`.

use std::borrow::Cow;

mod basis;
mod dfd;
mod etc1s;
mod ktx2;
mod metadata;
mod prepare;
pub mod sequence;
mod writer;

pub use ktx2::{read, validate};
pub use prepare::{
    expand_packed_pixel, first_mip, prepare, prepare_top, prepare_with_min_side, target_format,
};
pub use writer::{WriteTexture, write};

pub const ASSET_KIND: &str = "texture";
pub const FORMAT_VERSION: u16 = 1;
pub const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_DIMENSION: u32 = 16_384;
pub const MAX_LEVELS: u32 = 15;
pub const MAX_LAYERS: u32 = 2_048;
pub const MAX_FACES: u32 = 6;
pub const MAX_METADATA_BYTES: usize = 1024 * 1024;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("KTX2 {0}")]
    Container(&'static str),
    #[error("KTX2 {0} exceeds the format limit")]
    Limit(&'static str),
    #[error("KTX2 unsupported Vulkan format {0}")]
    VulkanFormat(u32),
    #[error("KTX2 unsupported supercompression scheme {0}")]
    Compression(u32),
    #[error("KTX2 invalid metadata key {0:?}")]
    Metadata(String),
    #[error("KTX2 level {index}: {reason}")]
    Level { index: u32, reason: &'static str },
    #[error("KTX2 level {index}: zstd error: {source}")]
    Zstd { index: u32, source: std::io::Error },
    #[error("the texture device must support BC formats")]
    DeviceWithoutBc,
    #[error("KTX2 could not allocate texture storage")]
    Allocation(#[from] std::collections::TryReserveError),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ColorSpace {
    #[default]
    Linear,
    Srgb,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureShape {
    D2,
    Cube,
    D2Array { layers: u32 },
}

impl TextureShape {
    /// Number of images per face, counting plain 2D and cubes as one layer.
    pub fn layers(self) -> u32 {
        self.array_layers().max(1)
    }

    pub fn faces(self) -> u32 {
        if self == Self::Cube { 6 } else { 1 }
    }

    fn array_layers(self) -> u32 {
        match self {
            Self::D2 | Self::Cube => 0,
            Self::D2Array { layers } => layers,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PixelFormat {
    Bc1Rgb,
    Bc1Rgba,
    Bc2,
    Bc3,
    Bc4Unorm,
    Bc4Snorm,
    Bc5Unorm,
    Bc5Snorm,
    Bc7,
    Rgba8,
    Bgra8,
    R8,
    Packed16(Packed16),
}

impl PixelFormat {
    /// Width and height of one data block in texels, followed by its size in bytes.
    pub fn block_layout(self) -> (u32, u32, u32) {
        match self {
            Self::Bc1Rgb | Self::Bc1Rgba | Self::Bc4Unorm | Self::Bc4Snorm => (4, 4, 8),
            Self::Bc2 | Self::Bc3 | Self::Bc5Unorm | Self::Bc5Snorm | Self::Bc7 => (4, 4, 16),
            Self::Rgba8 | Self::Bgra8 => (1, 1, 4),
            Self::R8 => (1, 1, 1),
            Self::Packed16(_) => (1, 1, 2),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Packed16 {
    R5G6B5,
    A1R5G5B5,
    A4R4G4B4,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Payload {
    Native(PixelFormat),
    Etc1s(Etc1sChannels),
    Uastc(UastcChannels),
}

impl Payload {
    fn block_layout(self) -> (u32, u32, u32) {
        match self {
            Self::Native(format) => format.block_layout(),
            Self::Etc1s(channels) => (4, 4, if channels.has_second_slice() { 16 } else { 8 }),
            Self::Uastc(_) => (4, 4, 16),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Etc1sChannels {
    Rgb,
    Rgba,
    Rrr,
    RrrGgg,
}

impl Etc1sChannels {
    fn has_second_slice(self) -> bool {
        matches!(self, Self::Rgba | Self::RrrGgg)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UastcChannels {
    Rgb,
    Rgba,
    Rrr,
    Rrrg,
    Rg,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Supercompression {
    #[default]
    None,
    BasisLz,
    Zstd,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AlphaHint {
    Opaque,
    Mask,
    Blend,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Metadata<'a> {
    pub alpha: Option<AlphaHint>,
    pub lowq_skip: Option<u32>,
    pub source: Option<&'a str>,
    pub average_rgba: Option<[u8; 4]>,
    /// Standard optional KTX orientation (for example, `rd`).
    pub orientation: Option<&'a str>,
    /// Standard optional KTX channel swizzle (for example, `rrr1`).
    pub swizzle: Option<&'a str>,
}

impl Metadata<'_> {
    /// RGBA8 texel for the 1×1 placeholder, in the texture's color space.
    pub fn placeholder_rgba(self) -> [u8; 4] {
        self.average_rgba.unwrap_or([128, 128, 128, 255])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextureInfo<'a> {
    pub width: u32,
    pub height: u32,
    pub shape: TextureShape,
    pub payload: Payload,
    pub color_space: ColorSpace,
    /// KTX2 DFD primaries enum value. 0 means unspecified, 1 means BT.709.
    pub color_primaries: u8,
    pub premultiplied_alpha: bool,
    pub metadata: Metadata<'a>,
}

#[derive(Debug)]
pub struct Texture<'a> {
    info: TextureInfo<'a>,
    supercompression: Supercompression,
    levels: Vec<SourceLevel<'a>>,
    global_data: &'a [u8],
}

impl<'a> Texture<'a> {
    pub fn info(&self) -> TextureInfo<'a> {
        self.info
    }

    pub fn supercompression(&self) -> Supercompression {
        self.supercompression
    }

    /// Source levels, from largest to smallest.
    pub fn levels(&self) -> &[SourceLevel<'a>] {
        &self.levels
    }

    /// BasisLZ global data, including per-image slice descriptors, if present.
    pub fn global_data(&self) -> &'a [u8] {
        self.global_data
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SourceLevel<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes as stored, including any supercompression.
    pub stored_bytes: &'a [u8],
    /// The KTX2 uncompressed length, zero for BasisLZ.
    pub uncompressed_byte_length: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceCaps {
    pub bc: bool,
    pub r5g6b5: bool,
    pub a1r5g5b5: bool,
    pub a4r4g4b4: bool,
}

impl Default for DeviceCaps {
    fn default() -> Self {
        Self {
            bc: true,
            r5g6b5: false,
            a1r5g5b5: false,
            a4r4g4b4: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Quality {
    High,
    Medium,
    Low,
}

#[derive(Debug, Eq, PartialEq)]
pub struct UploadLevel<'a> {
    /// Mip index in the original texture. The first selected level becomes GPU mip 0.
    pub source_level: u32,
    pub width: u32,
    pub height: u32,
    pub shape: TextureShape,
    pub format: PixelFormat,
    pub color_space: ColorSpace,
    /// Tight row stride in bytes, or block-row stride for BC.
    pub row_bytes: usize,
    /// Tight bytes per image, for each layer and face.
    pub image_bytes: usize,
    /// Layer-major, then face-major bytes. Raw native payloads borrow the KTX2 input.
    pub bytes: Cow<'a, [u8]>,
}

fn image_layout(block: (u32, u32, u32), width: u32, height: u32) -> (usize, usize) {
    let (block_width, block_height, block_bytes) = block;
    // At the dimension limit, even a 4-byte pixel image fits in a u32.
    let row = width.div_ceil(block_width) * block_bytes;
    (row as usize, (row * height.div_ceil(block_height)) as usize)
}

fn level_bytes(block: (u32, u32, u32), width: u32, height: u32, shape: TextureShape) -> Result<usize> {
    let (_, image_bytes) = image_layout(block, width, height);
    let total = image_bytes as u64 * u64::from(shape.layers()) * u64::from(shape.faces());
    asset_size(total)
}

fn asset_size(bytes: u64) -> Result<usize> {
    if bytes > MAX_ASSET_BYTES as u64 {
        return Err(Error::Limit("asset bytes"));
    }
    Ok(bytes as usize)
}

fn reserve_zeroed(len: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len)?;
    bytes.resize(len, 0);
    Ok(bytes)
}
