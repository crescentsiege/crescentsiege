//! Working colour formats and the final display pass (REN-010/011).

use cs_platform::window::PixelSize;
use std::time::Instant;

use crate::timing::{FrameQueries, FrameTimer, PhysicalPass};

/// A pass's timing: a benchmark's frame timer, else REN-051's statistics timestamps.
pub(crate) type Timing<'t, 'q> = (
    Option<&'t mut FrameTimer>,
    Option<wgpu::RenderPassTimestampWrites<'q>>,
);
use crate::{GpuDevice, RenderError, RenderOptions};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColourPipeline {
    #[default]
    Gamma,
    Linear,
}

impl ColourPipeline {
    pub fn decode_rgb(self, rgb: [f32; 3]) -> [f32; 3] {
        match self {
            Self::Gamma => rgb,
            Self::Linear => rgb.map(srgb_to_linear),
        }
    }

    pub fn decode_rgba(self, [r, g, b, a]: [f32; 4]) -> [f32; 4] {
        let [r, g, b] = self.decode_rgb([r, g, b]);
        [r, g, b, a]
    }

    pub(crate) fn decode_rgba8(self, rgba: [u8; 4]) -> [f32; 4] {
        self.decode_rgba(rgba.map(|channel| f32::from(channel) / 255.0))
    }

    /// Convert an authored clear colour to the scene format.
    pub fn decode_clear(self, colour: wgpu::Color) -> wgpu::Color {
        if self == Self::Gamma {
            return colour;
        }
        let [r, g, b, _] = self.decode_rgba([colour.r as f32, colour.g as f32, colour.b as f32, 1.0]);
        wgpu::Color {
            r: f64::from(r),
            g: f64::from(g),
            b: f64::from(b),
            a: colour.a,
        }
    }

    /// Selects the sampling format for artwork stored in sRGB. Use the unorm format directly
    /// for data textures such as normal maps in either pipeline.
    pub fn color_texture_format(self, format: wgpu::TextureFormat) -> wgpu::TextureFormat {
        match self {
            Self::Gamma => format.remove_srgb_suffix(),
            Self::Linear => format.add_srgb_suffix(),
        }
    }

    /// Working format for scene draws and blending.
    pub fn scene_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Gamma => wgpu::TextureFormat::Rgba8Unorm,
            Self::Linear => wgpu::TextureFormat::Rgba16Float,
        }
    }

    pub(crate) fn output_format(self) -> wgpu::TextureFormat {
        self.color_texture_format(wgpu::TextureFormat::Rgba8Unorm)
    }

    pub(crate) fn surface_format(self, formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
        let sdr_formats = formats.iter().copied().filter(|format| {
            matches!(
                format.remove_srgb_suffix(),
                wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
            )
        });
        sdr_formats
            .clone()
            .find(|format| *format == self.color_texture_format(*format))
            .or_else(|| sdr_formats.into_iter().next())
    }
}

fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

#[derive(Debug)]
pub(crate) struct DisplayPass {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    scene_format: wgpu::TextureFormat,
    sample_count: u32,
}

impl DisplayPass {
    pub(crate) fn new(
        gpu: &GpuDevice,
        options: RenderOptions,
        output_format: wgpu::TextureFormat,
    ) -> Result<Self, RenderError> {
        let scene_format = options.color_pipeline.scene_format();
        let sample_count = options.multisampling.sample_count();
        let flags = if gpu
            .device()
            .features()
            .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
        {
            gpu.adapter().get_texture_format_features(scene_format).flags
        } else {
            scene_format
                .guaranteed_format_features(gpu.device().features())
                .flags
        };
        if sample_count > 1
            && (!flags.sample_count_supported(sample_count)
                || !flags.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE))
        {
            return Err(RenderError::Multisampling {
                samples: sample_count,
                format: scene_format,
            });
        }
        let device = gpu.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("final display shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("display.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene image layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("final display layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("final display pass"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("display"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[
                        (
                            "linear_scene",
                            f64::from(options.color_pipeline == ColourPipeline::Linear),
                        ),
                        ("srgb_output", f64::from(output_format.is_srgb())),
                        ("brightness", f64::from(options.brightness.exponent())),
                    ],
                    ..Default::default()
                },
                targets: &[Some(output_format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        gpu.check_health()?;
        Ok(Self {
            pipeline,
            layout,
            scene_format,
            sample_count,
        })
    }

    pub(crate) fn target(&self, device: &wgpu::Device, size: PixelSize) -> SceneTarget {
        let image = texture(
            device,
            "scene image",
            size,
            self.scene_format,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let multisampled = (self.sample_count > 1).then(|| {
            texture(
                device,
                "multisampled scene image",
                size,
                self.scene_format,
                self.sample_count,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            )
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene image"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&image),
            }],
        });
        SceneTarget {
            image,
            multisampled,
            bind_group,
        }
    }

    pub(crate) fn encode_timed(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        scene: &SceneTarget,
        output: &wgpu::TextureView,
        clear: wgpu::Color,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>),
        (mut timer, live): (Option<&mut FrameTimer>, Option<&FrameQueries>),
    ) {
        self.encode_scene(
            encoder,
            scene,
            wgpu::LoadOp::Clear(clear),
            false,
            draw,
            (timer.as_deref_mut(), live.and_then(FrameQueries::scene_writes)),
        );
        self.encode_output(
            encoder,
            scene,
            output,
            (timer, live.and_then(FrameQueries::display_writes)),
        );
    }

    pub(crate) fn encode_scene(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        scene: &SceneTarget,
        load: wgpu::LoadOp<wgpu::Color>,
        keep_samples: bool,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>),
        (timer, live): Timing<'_, '_>,
    ) {
        let start = timer.as_ref().map(|_| Instant::now());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: scene.multisampled.as_ref().unwrap_or(&scene.image),
                    depth_slice: None,
                    resolve_target: scene.multisampled.as_ref().map(|_| &scene.image),
                    ops: wgpu::Operations {
                        load,
                        store: if scene.multisampled.is_some() && !keep_samples {
                            wgpu::StoreOp::Discard
                        } else {
                            wgpu::StoreOp::Store
                        },
                    },
                })],
                timestamp_writes: timer
                    .as_deref()
                    .and_then(|timer| timer.writes(PhysicalPass::SceneCopy))
                    .or(live),
                ..Default::default()
            });
            draw(&mut pass);
        }
        if let (Some(timer), Some(start)) = (timer, start) {
            timer.physical(PhysicalPass::SceneCopy, start);
        }
    }

    pub(crate) fn encode_output(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        scene: &SceneTarget,
        output: &wgpu::TextureView,
        (timer, live): Timing<'_, '_>,
    ) {
        let start = timer.as_ref().map(|_| Instant::now());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("final display pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: output,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            timestamp_writes: timer
                .as_deref()
                .and_then(|timer| timer.writes(PhysicalPass::Display))
                .or(live),
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &scene.bind_group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        if let (Some(timer), Some(start)) = (timer, start) {
            timer.physical(PhysicalPass::Display, start);
        }
    }
}

#[derive(Debug)]
pub(crate) struct SceneTarget {
    image: wgpu::TextureView,
    multisampled: Option<wgpu::TextureView>,
    bind_group: wgpu::BindGroup,
}

fn texture(
    device: &wgpu::Device,
    label: &'static str,
    size: PixelSize,
    format: wgpu::TextureFormat,
    sample_count: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent(size),
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

pub(crate) fn extent(size: PixelSize) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size.width,
        height: size.height,
        depth_or_array_layers: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_colours_decode_once_and_keep_alpha() {
        let authored = [0.5, 0.04, 0.75, 0.6];
        assert_eq!(ColourPipeline::Gamma.decode_rgba(authored), authored);
        let [r, g, b, a] = ColourPipeline::Linear.decode_rgba(authored);
        assert!((r - 0.214_041_14).abs() < 1e-7);
        assert!((g - 0.003_095_975).abs() < 1e-7);
        assert!((b - 0.522_521_56).abs() < 1e-7);
        assert_eq!(a, 0.6);
    }
}
