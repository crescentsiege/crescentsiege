//! Shared default mid-grey and per-texture 1×1 average-colour placeholders (TEX-014).

use cs_formats::texture::{ColorSpace, TextureShape};

use crate::texture::format::TextureViewKind;
use crate::{ColourPipeline, GpuDevice};

/// Default mid-grey placeholder RGBA8 texel when a texture has no `cs.average_rgba` metadata.
pub const DEFAULT_PLACEHOLDER_RGBA: [u8; 4] = [128, 128, 128, 255];

/// Shared 1×1 mid-grey placeholder views for each supported view dimension.
#[derive(Debug)]
pub(crate) struct DefaultPlaceholders {
    d2: wgpu::TextureView,
    cube: wgpu::TextureView,
    d2_array: wgpu::TextureView,
}

impl DefaultPlaceholders {
    pub(crate) fn new(gpu: &GpuDevice, color_pipeline: ColourPipeline) -> Self {
        Self {
            d2: create_solid_placeholder(
                gpu,
                DEFAULT_PLACEHOLDER_RGBA,
                ColorSpace::Srgb,
                color_pipeline,
                TextureShape::D2,
                "default 2D placeholder",
            ),
            cube: create_solid_placeholder(
                gpu,
                DEFAULT_PLACEHOLDER_RGBA,
                ColorSpace::Srgb,
                color_pipeline,
                TextureShape::Cube,
                "default cube placeholder",
            ),
            d2_array: create_solid_placeholder(
                gpu,
                DEFAULT_PLACEHOLDER_RGBA,
                ColorSpace::Srgb,
                color_pipeline,
                TextureShape::D2Array { layers: 1 },
                "default 2D array placeholder",
            ),
        }
    }

    pub(crate) fn view(&self, kind: TextureViewKind) -> wgpu::TextureView {
        match kind {
            TextureViewKind::D2 => self.d2.clone(),
            TextureViewKind::Cube => self.cube.clone(),
            TextureViewKind::D2Array => self.d2_array.clone(),
        }
    }
}

/// Number of GPU upload bytes needed for a 1×1 solid placeholder of the given shape.
pub(crate) fn placeholder_upload_bytes(shape: TextureShape) -> usize {
    match shape {
        TextureShape::D2 | TextureShape::D2Array { .. } => 4,
        TextureShape::Cube => 24,
    }
}

/// Creates a 1×1 solid RGBA8 GPU texture and view with the dimension matching `shape`.
pub(crate) fn create_solid_placeholder(
    gpu: &GpuDevice,
    rgba: [u8; 4],
    color_space: ColorSpace,
    color_pipeline: ColourPipeline,
    shape: TextureShape,
    label: &str,
) -> wgpu::TextureView {
    let format = match color_space {
        ColorSpace::Srgb => color_pipeline.color_texture_format(wgpu::TextureFormat::Rgba8Unorm),
        ColorSpace::Linear => wgpu::TextureFormat::Rgba8Unorm,
    };
    let layers = match shape {
        TextureShape::D2 | TextureShape::D2Array { .. } => 1,
        TextureShape::Cube => 6,
    };
    let size = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: layers,
    };
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut data = [0u8; 24];
    for face in 0..layers as usize {
        if let Some(dst) = data.get_mut(face * 4..face * 4 + 4) {
            dst.copy_from_slice(&rgba);
        }
    }
    let byte_len = layers as usize * 4;
    if let Some(bytes) = data.get(..byte_len) {
        gpu.queue().write_texture(
            texture.as_image_copy(),
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            size,
        );
    }
    let kind = TextureViewKind::from_shape(shape);
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(kind.as_wgpu()),
        base_array_layer: 0,
        array_layer_count: Some(layers),
        ..Default::default()
    })
}
