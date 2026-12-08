//! Format conversion, GPU limit checks, and per-frame upload chunking (TEX-010..013).

use cs_formats::texture::{
    AlphaHint, ColorSpace, DeviceCaps, PixelFormat, Quality as FormatQuality, Texture, TextureShape,
    UploadLevel,
};

use crate::settings::Quality as RenderQuality;
use crate::{ColourPipeline, GpuDevice, RenderError};

/// Errors produced while configuring the texture cache or decoding/uploading a texture asset.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TextureError {
    #[error("invalid texture cache configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("asset loader failed: {0}")]
    Loader(String),
    #[error(transparent)]
    Ktx2(#[from] cs_formats::texture::Error),
    #[error(transparent)]
    Sequence(#[from] cs_formats::texture::sequence::Error),
    #[error("texture sequence frame {index} ({id:?}) is not a valid asset ID: {source}")]
    SequenceFrameId {
        index: usize,
        id: String,
        #[source]
        source: cs_pack_core::AssetIdError,
    },
    #[error("unsupported GPU pixel format {0:?}")]
    UnsupportedFormat(PixelFormat),
    #[error("texture produced no uploadable mip levels")]
    EmptyMipChain,
    #[error("texture physical size {width}×{height} exceeds device limit {max}")]
    DimensionLimit { width: u32, height: u32, max: u32 },
    #[error("texture array layer count {layers} exceeds device limit {max}")]
    LayerLimit { layers: u32, max: u32 },
    #[error("texture row stride {row_bytes} bytes exceeds frame upload budget {budget} bytes")]
    RowExceedsBudget { row_bytes: usize, budget: usize },
    #[error("texture upload chunk of {bytes} bytes is outside the frame upload budget 1..={budget}")]
    ChunkOutsideBudget { bytes: usize, budget: usize },
    #[error("{operation} did not finish within {timeout:?}")]
    Timeout {
        operation: &'static str,
        timeout: std::time::Duration,
    },
    #[error("the texture worker threads have stopped")]
    WorkersDisconnected,
    #[error("mip level {level} byte length mismatch: expected {expected}, got {actual}")]
    InvalidLevelSize {
        level: u32,
        expected: usize,
        actual: usize,
    },
    #[error("cannot spawn texture worker thread: {0}")]
    WorkerThread(#[source] std::io::Error),
    #[error(transparent)]
    Render(#[from] RenderError),
}

/// View dimension kind supported by CS texture assets (TEX-001).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TextureViewKind {
    #[default]
    D2,
    Cube,
    D2Array,
}

impl TextureViewKind {
    pub fn from_shape(shape: TextureShape) -> Self {
        match shape {
            TextureShape::D2 => Self::D2,
            TextureShape::Cube => Self::Cube,
            TextureShape::D2Array { .. } => Self::D2Array,
        }
    }

    pub fn as_wgpu(self) -> wgpu::TextureViewDimension {
        match self {
            Self::D2 => wgpu::TextureViewDimension::D2,
            Self::Cube => wgpu::TextureViewDimension::Cube,
            Self::D2Array => wgpu::TextureViewDimension::D2Array,
        }
    }
}

/// Metadata describing a texture once decoded and created on the GPU.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadedTextureInfo {
    /// Logical width of GPU mip 0 (after quality mip dropping).
    pub width: u32,
    /// Logical height of GPU mip 0 (after quality mip dropping).
    pub height: u32,
    /// Physical width of GPU mip 0 (rounded up to block width for BC formats).
    pub physical_width: u32,
    /// Physical height of GPU mip 0 (rounded up to block height for BC formats).
    pub physical_height: u32,
    /// Source asset base width before quality dropping.
    pub source_width: u32,
    /// Source asset base height before quality dropping.
    pub source_height: u32,
    /// Original KTX2 mip index promoted to GPU mip 0.
    pub first_mip: u32,
    /// Number of mip levels created on the GPU texture.
    pub mip_level_count: u32,
    /// Number of array layers on the GPU texture (1 for 2D, 6 for cube, `layers` for 2D array).
    pub array_layers: u32,
    /// Texture shape from the KTX2 header.
    pub shape: TextureShape,
    /// Default view dimension (`D2`, `Cube`, or `D2Array`).
    pub view_dimension: wgpu::TextureViewDimension,
    /// Format chosen by `cs_formats::texture::prepare`.
    pub pixel_format: PixelFormat,
    /// Concrete `wgpu::TextureFormat` used on the GPU.
    pub gpu_format: wgpu::TextureFormat,
    /// Source colour space from the KTX2 DFD.
    pub color_space: ColorSpace,
    /// Optional `cs.alpha` tool hint.
    pub alpha_hint: Option<AlphaHint>,
    /// Premultiplied alpha flag from the KTX2 DFD.
    pub premultiplied_alpha: bool,
    /// UV scale `[width / physical_width, height / physical_height]` for non-block-aligned BC textures.
    pub uv_scale: [f32; 2],
}

/// Prepared mip level owned on the CPU, ready to be chunked into GPU upload jobs.
#[derive(Debug)]
pub(crate) struct PreparedLevel {
    pub mip_level: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub block_height: u32,
    pub row_bytes: usize,
    pub image_bytes: usize,
    pub block_rows: u32,
    pub array_layers: u32,
    pub bytes: Vec<u8>,
}

/// Complete CPU-prepared texture sent from a worker thread to the upload queue.
#[derive(Debug)]
pub(crate) struct PreparedTexture {
    pub info: LoadedTextureInfo,
    pub average_rgba: Option<[u8; 4]>,
    pub levels: Vec<PreparedLevel>,
    pub total_bytes: usize,
}

/// A single budget-bounded upload slice for `wgpu::Queue::write_texture`.
#[derive(Debug)]
pub(crate) struct MipChunkData {
    pub mip_level: u32,
    pub origin: wgpu::Origin3d,
    pub copy_size: wgpu::Extent3d,
    pub bytes_per_row: u32,
    pub rows_per_image: u32,
    pub bytes: Vec<u8>,
}

/// Device capabilities exposed to `cs_formats::texture::prepare`.
///
/// wgpu 30 does not expose Vulkan's packed 16-bit color formats, so those always expand to RGBA8
/// on the worker thread (TEX-010).
pub(crate) fn device_caps(gpu: &GpuDevice) -> DeviceCaps {
    DeviceCaps {
        bc: gpu
            .device()
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
        r5g6b5: false,
        a1r5g5b5: false,
        a4r4g4b4: false,
    }
}

pub(crate) fn to_format_quality(quality: RenderQuality) -> FormatQuality {
    match quality {
        RenderQuality::High => FormatQuality::High,
        RenderQuality::Medium => FormatQuality::Medium,
        RenderQuality::Low => FormatQuality::Low,
    }
}

/// Maps the format selected by `cs_formats::texture::prepare` and its colour space to a
/// `wgpu::TextureFormat` according to the active colour pipeline (TEX-004, TEX-010, REN-010).
pub fn map_gpu_format(
    pixel_format: PixelFormat,
    color_space: ColorSpace,
    color_pipeline: ColourPipeline,
) -> Result<wgpu::TextureFormat, TextureError> {
    let base = match pixel_format {
        PixelFormat::Bc1Rgb | PixelFormat::Bc1Rgba => wgpu::TextureFormat::Bc1RgbaUnorm,
        PixelFormat::Bc2 => wgpu::TextureFormat::Bc2RgbaUnorm,
        PixelFormat::Bc3 => wgpu::TextureFormat::Bc3RgbaUnorm,
        PixelFormat::Bc4Unorm => wgpu::TextureFormat::Bc4RUnorm,
        PixelFormat::Bc4Snorm => wgpu::TextureFormat::Bc4RSnorm,
        PixelFormat::Bc5Unorm => wgpu::TextureFormat::Bc5RgUnorm,
        PixelFormat::Bc5Snorm => wgpu::TextureFormat::Bc5RgSnorm,
        PixelFormat::Bc7 => wgpu::TextureFormat::Bc7RgbaUnorm,
        PixelFormat::Rgba8 => wgpu::TextureFormat::Rgba8Unorm,
        PixelFormat::Bgra8 => wgpu::TextureFormat::Bgra8Unorm,
        PixelFormat::R8 => wgpu::TextureFormat::R8Unorm,
        PixelFormat::Packed16(_) => return Err(TextureError::UnsupportedFormat(pixel_format)),
    };
    Ok(match color_space {
        ColorSpace::Srgb => color_pipeline.color_texture_format(base),
        ColorSpace::Linear => base,
    })
}

/// Converts prepared KTX2 levels into an owned [`PreparedTexture`] validated against device limits.
pub(crate) fn build_prepared_texture(
    texture: &Texture<'_>,
    uploads: Vec<UploadLevel<'_>>,
    color_pipeline: ColourPipeline,
    max_dimension_2d: u32,
    max_array_layers: u32,
) -> Result<PreparedTexture, TextureError> {
    let top = uploads.first().ok_or(TextureError::EmptyMipChain)?;
    let tex_info = texture.info();
    let gpu_format = map_gpu_format(top.format, top.color_space, color_pipeline)?;
    let (block_w, block_h, _) = top.format.block_layout();
    let physical_width = top.width.div_ceil(block_w) * block_w;
    let physical_height = top.height.div_ceil(block_h) * block_h;
    if physical_width > max_dimension_2d || physical_height > max_dimension_2d {
        return Err(TextureError::DimensionLimit {
            width: physical_width,
            height: physical_height,
            max: max_dimension_2d,
        });
    }
    let array_layers = tex_info.shape.layers() * tex_info.shape.faces();
    if array_layers > max_array_layers {
        return Err(TextureError::LayerLimit {
            layers: array_layers,
            max: max_array_layers,
        });
    }

    let mip_level_count = u32::try_from(uploads.len()).map_err(|_| TextureError::EmptyMipChain)?;
    let view_dimension = TextureViewKind::from_shape(tex_info.shape).as_wgpu();
    let info = LoadedTextureInfo {
        width: top.width,
        height: top.height,
        physical_width,
        physical_height,
        source_width: tex_info.width,
        source_height: tex_info.height,
        first_mip: top.source_level,
        mip_level_count,
        array_layers,
        shape: tex_info.shape,
        view_dimension,
        pixel_format: top.format,
        gpu_format,
        color_space: top.color_space,
        alpha_hint: tex_info.metadata.alpha,
        premultiplied_alpha: tex_info.premultiplied_alpha,
        uv_scale: [
            top.width as f32 / physical_width as f32,
            top.height as f32 / physical_height as f32,
        ],
    };

    let mut levels = Vec::with_capacity(uploads.len());
    let mut total_bytes = 0usize;
    for (mip_index, level) in uploads.into_iter().enumerate() {
        let (bw, bh, _) = level.format.block_layout();
        let blocks_x = level.width.div_ceil(bw);
        let blocks_y = level.height.div_ceil(bh);
        let expected_len =
            level
                .image_bytes
                .checked_mul(array_layers as usize)
                .ok_or(TextureError::InvalidLevelSize {
                    level: mip_index as u32,
                    expected: usize::MAX,
                    actual: level.bytes.len(),
                })?;
        if level.bytes.len() != expected_len || level.bytes.is_empty() {
            return Err(TextureError::InvalidLevelSize {
                level: mip_index as u32,
                expected: expected_len,
                actual: level.bytes.len(),
            });
        }
        total_bytes = total_bytes.saturating_add(level.bytes.len());
        levels.push(PreparedLevel {
            mip_level: mip_index as u32,
            physical_width: blocks_x * bw,
            physical_height: blocks_y * bh,
            block_height: bh,
            row_bytes: level.row_bytes,
            image_bytes: level.image_bytes,
            block_rows: blocks_y,
            array_layers,
            bytes: level.bytes.into_owned(),
        });
    }

    Ok(PreparedTexture {
        info,
        average_rgba: tex_info.metadata.average_rgba,
        levels,
        total_bytes,
    })
}

/// Splits one prepared mip level into one or more upload chunks, each fitting within `budget`.
pub(crate) fn split_level_chunks(
    level: PreparedLevel,
    budget: usize,
) -> Result<Vec<MipChunkData>, TextureError> {
    if budget == 0 || level.row_bytes > budget {
        return Err(TextureError::RowExceedsBudget {
            row_bytes: level.row_bytes,
            budget,
        });
    }
    let bytes_per_row = u32::try_from(level.row_bytes).map_err(|_| TextureError::RowExceedsBudget {
        row_bytes: level.row_bytes,
        budget,
    })?;

    // Fast path: the entire mip level (all layers/faces) fits in a single budget slice.
    if level.bytes.len() <= budget {
        return Ok(vec![MipChunkData {
            mip_level: level.mip_level,
            origin: wgpu::Origin3d::ZERO,
            copy_size: wgpu::Extent3d {
                width: level.physical_width,
                height: level.physical_height,
                depth_or_array_layers: level.array_layers,
            },
            bytes_per_row,
            rows_per_image: level.block_rows,
            bytes: level.bytes,
        }]);
    }

    let mut chunks = Vec::new();
    // Layer/face slicing: each chunk uploads one or more complete array slices.
    if level.image_bytes <= budget {
        let layers_per_chunk = (budget / level.image_bytes).max(1) as u32;
        let mut z = 0u32;
        while z < level.array_layers {
            let count = (level.array_layers - z).min(layers_per_chunk);
            let start = z as usize * level.image_bytes;
            let end = (z + count) as usize * level.image_bytes;
            let slice = level
                .bytes
                .get(start..end)
                .ok_or(TextureError::InvalidLevelSize {
                    level: level.mip_level,
                    expected: end,
                    actual: level.bytes.len(),
                })?;
            chunks.push(MipChunkData {
                mip_level: level.mip_level,
                origin: wgpu::Origin3d { x: 0, y: 0, z },
                copy_size: wgpu::Extent3d {
                    width: level.physical_width,
                    height: level.physical_height,
                    depth_or_array_layers: count,
                },
                bytes_per_row,
                rows_per_image: level.block_rows,
                bytes: slice.to_vec(),
            });
            z += count;
        }
        return Ok(chunks);
    }

    // Horizontal strip slicing: split each layer into block-row strips fitting within `budget`.
    let rows_per_chunk = (budget / level.row_bytes).max(1) as u32;
    for z in 0..level.array_layers {
        let layer_base = z as usize * level.image_bytes;
        let mut row = 0u32;
        while row < level.block_rows {
            let count = (level.block_rows - row).min(rows_per_chunk);
            let start = layer_base + row as usize * level.row_bytes;
            let end = start + count as usize * level.row_bytes;
            let slice = level
                .bytes
                .get(start..end)
                .ok_or(TextureError::InvalidLevelSize {
                    level: level.mip_level,
                    expected: end,
                    actual: level.bytes.len(),
                })?;
            chunks.push(MipChunkData {
                mip_level: level.mip_level,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: row * level.block_height,
                    z,
                },
                copy_size: wgpu::Extent3d {
                    width: level.physical_width,
                    height: count * level.block_height,
                    depth_or_array_layers: 1,
                },
                bytes_per_row,
                rows_per_image: count,
                bytes: slice.to_vec(),
            });
            row += count;
        }
    }
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use cs_formats::texture::Packed16;

    use super::*;

    #[test]
    fn tex_004_010_format_mapping_respects_colour_pipeline_and_colour_space() {
        assert_eq!(
            map_gpu_format(PixelFormat::Bc1Rgb, ColorSpace::Srgb, ColourPipeline::Gamma).unwrap(),
            wgpu::TextureFormat::Bc1RgbaUnorm
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc1Rgb, ColorSpace::Srgb, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc1RgbaUnormSrgb
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc1Rgba, ColorSpace::Linear, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc1RgbaUnorm
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc2, ColorSpace::Srgb, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc2RgbaUnormSrgb
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc3, ColorSpace::Srgb, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc3RgbaUnormSrgb
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc4Unorm, ColorSpace::Linear, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc4RUnorm
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc4Snorm, ColorSpace::Linear, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc4RSnorm
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc5Unorm, ColorSpace::Linear, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc5RgUnorm
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc5Snorm, ColorSpace::Linear, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc5RgSnorm
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bc7, ColorSpace::Srgb, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bc7RgbaUnormSrgb
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Rgba8, ColorSpace::Srgb, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(
            map_gpu_format(PixelFormat::Bgra8, ColorSpace::Srgb, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::Bgra8UnormSrgb
        );
        assert_eq!(
            map_gpu_format(PixelFormat::R8, ColorSpace::Srgb, ColourPipeline::Linear).unwrap(),
            wgpu::TextureFormat::R8Unorm
        );
        assert!(matches!(
            map_gpu_format(
                PixelFormat::Packed16(Packed16::R5G6B5),
                ColorSpace::Linear,
                ColourPipeline::Gamma,
            ),
            Err(TextureError::UnsupportedFormat(_))
        ));
    }

    #[test]
    fn tex_014_level_splitting_stays_within_budget_across_layers_and_strips() {
        let make_level = |width: u32, height: u32, layers: u32, block_h: u32, row_bytes: usize| {
            let block_rows = height.div_ceil(block_h);
            let image_bytes = row_bytes * block_rows as usize;
            let bytes = vec![0xAB; image_bytes * layers as usize];
            PreparedLevel {
                mip_level: 0,
                physical_width: width,
                physical_height: block_rows * block_h,
                block_height: block_h,
                row_bytes,
                image_bytes,
                block_rows,
                array_layers: layers,
                bytes,
            }
        };

        // Whole level fits.
        let chunks = split_level_chunks(make_level(8, 8, 2, 4, 16), 64).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].bytes.len(), 64);

        // Layer splitting: 6 cube faces of 32 bytes each, budget 64 -> 3 chunks of 2 faces.
        let chunks = split_level_chunks(make_level(8, 8, 6, 4, 16), 64).unwrap();
        assert_eq!(chunks.len(), 3);
        for (i, chunk) in chunks.iter().enumerate() {
            assert!(chunk.bytes.len() <= 64);
            assert_eq!(
                chunk.origin,
                wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: i as u32 * 2
                }
            );
            assert_eq!(chunk.copy_size.depth_or_array_layers, 2);
        }

        // Strip splitting: 2 layers, 4 block rows each, row_bytes = 32, budget = 64 -> 2 rows/chunk.
        let chunks = split_level_chunks(make_level(16, 16, 2, 4, 32), 64).unwrap();
        assert_eq!(chunks.len(), 4);
        assert_eq!(chunks[0].origin, wgpu::Origin3d { x: 0, y: 0, z: 0 });
        assert_eq!(chunks[0].copy_size.height, 8);
        assert_eq!(chunks[1].origin, wgpu::Origin3d { x: 0, y: 8, z: 0 });
        assert_eq!(chunks[2].origin, wgpu::Origin3d { x: 0, y: 0, z: 1 });
        assert_eq!(chunks[3].origin, wgpu::Origin3d { x: 0, y: 8, z: 1 });
        for chunk in &chunks {
            assert!(chunk.bytes.len() <= 64);
        }

        // Row larger than budget is rejected cleanly.
        assert!(matches!(
            split_level_chunks(make_level(16, 4, 1, 4, 64), 32),
            Err(TextureError::RowExceedsBudget {
                row_bytes: 64,
                budget: 32
            })
        ));
    }
}
