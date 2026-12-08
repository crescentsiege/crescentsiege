use wgpu::util::DeviceExt;

use super::{MeshDraw, MeshVertexLayout};

/// Flat-colour triangle drawing with a caller-supplied clip transform (ARCH-111).
#[derive(Debug)]
pub struct MeshDebugDraw {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

impl MeshDebugDraw {
    /// Builds a debug pipeline for a render pass's colour format and sample count.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, sample_count: u32) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh debug shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../shaders/mesh_debug.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh debug pipeline"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    attributes: MeshVertexLayout::ATTRIBUTES.get(..1).unwrap_or_default(),
                    ..MeshVertexLayout::LAYOUT
                })],
            },
            primitive: wgpu::PrimitiveState {
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: sample_count,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let layout = pipeline.get_bind_group_layout(0);
        Self { pipeline, layout }
    }

    /// Creates reusable per-draw uniforms. The matrix is in column-major order.
    pub fn uniforms(
        &self,
        device: &wgpu::Device,
        clip_from_mesh: [[f32; 4]; 4],
        color: [f32; 4],
    ) -> wgpu::BindGroup {
        let contents: Vec<_> = clip_from_mesh
            .into_iter()
            .flatten()
            .chain(color)
            .flat_map(f32::to_le_bytes)
            .collect();
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh debug uniforms"),
            contents: &contents,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh debug uniforms"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        })
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, uniforms: &wgpu::BindGroup, mesh: &MeshDraw<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, uniforms, &[]);
        mesh.encode(pass);
    }
}
