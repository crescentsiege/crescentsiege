//! The viewer's egui overlay and composition pass.

use cs_platform::window::PixelSize;
use cs_render::{GpuDevice, RenderOptions};

pub struct Overlay {
    renderer: egui_wgpu::Renderer,
    pipeline: wgpu::RenderPipeline,
    target: Option<OverlayTarget>,
}

impl std::fmt::Debug for Overlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Overlay")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct OverlayTarget {
    size: PixelSize,
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

impl Overlay {
    pub fn new(gpu: &GpuDevice, options: RenderOptions) -> Self {
        let device = gpu.device();
        let renderer = egui_wgpu::Renderer::new(device, wgpu::TextureFormat::Rgba8Unorm, Default::default());
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewer UI composition"),
            source: wgpu::ShaderSource::Wgsl(include_str!("overlay.wgsl").into()),
        });
        let fragment = match options.color_pipeline {
            cs_render::ColourPipeline::Gamma => "gamma",
            cs_render::ColourPipeline::Linear => "linear",
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewer UI composition"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: options.multisampling.sample_count(),
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: options.color_pipeline.scene_format(),
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            renderer,
            pipeline,
            target: None,
        }
    }

    pub fn prepare(
        &mut self,
        gpu: &GpuDevice,
        size: PixelSize,
        mut output: egui::FullOutput,
        ctx: &egui::Context,
    ) -> OverlayFrame {
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [size.width, size.height],
            pixels_per_point: output.pixels_per_point,
        };
        let device = gpu.device();
        let queue = gpu.queue();
        if self.target.as_ref().is_none_or(|target| target.size != size) {
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("viewer UI colour"),
                    size: wgpu::Extent3d {
                        width: size.width,
                        height: size.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("viewer UI colour"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            self.target = Some(OverlayTarget { size, view, group });
        }
        let Some(target) = &self.target else {
            output.textures_delta.clear();
            return OverlayFrame(None);
        };
        for (id, images) in output.textures_delta.set.drain() {
            for image in &images {
                self.renderer.update_texture(device, queue, id, image);
            }
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewer UI"),
        });
        let commands = self
            .renderer
            .update_buffers(device, queue, &mut encoder, &jobs, &screen);
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("viewer UI"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target.view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.renderer.render(&mut pass, &jobs, &screen);
        }
        queue.submit(commands.into_iter().chain([encoder.finish()]));
        for id in output.textures_delta.free.drain() {
            self.renderer.free_texture(&id);
        }
        OverlayFrame(Some((self.pipeline.clone(), target.group.clone())))
    }
}

pub struct OverlayFrame(Option<(wgpu::RenderPipeline, wgpu::BindGroup)>);

impl OverlayFrame {
    pub fn draw(self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some((pipeline, group)) = self.0 {
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
