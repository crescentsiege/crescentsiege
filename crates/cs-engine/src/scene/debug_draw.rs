//! Depth-tested line overlays. Line lists work without optional polygon-mode device features.

use cs_formats::mesh::Indices;
use cs_render::passes::DEPTH_FORMAT;
use cs_render::{GpuDevice, RenderOptions};
use glam::{Mat4, Vec3};
use serde::Deserialize;
use wgpu::util::DeviceExt;

use crate::scene::camera::Aabb;

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DebugViews {
    pub grid: bool,
    pub wireframe: bool,
    pub bounds: bool,
    pub collision: bool,
    pub normals: bool,
}

const WIRE: [f32; 3] = [0.95, 0.86, 0.35];
pub const SOLID: [f32; 3] = [1.0, 0.35, 0.16];
pub const CLIMB: [f32; 3] = [0.85, 0.33, 0.95];
const NORMAL: [f32; 3] = [0.3, 0.95, 0.85];

#[derive(Debug)]
pub struct Lines {
    clip: Mat4,
    bytes: Vec<u8>,
    limit: usize,
}

impl Lines {
    const STRIDE: u64 = 28;

    pub fn new(clip: Mat4, limit: u64) -> Self {
        Self {
            clip,
            bytes: Vec::new(),
            limit: usize::try_from(limit.min(16 * 1024 * 1024)).unwrap_or_default(),
        }
    }

    fn line(&mut self, a: Vec3, b: Vec3, colour: [f32; 3], bias: f32) {
        if self.bytes.len() + 2 * Self::STRIDE as usize > self.limit {
            return;
        }
        for point in [a, b] {
            let mut clip = self.clip * point.extend(1.0);
            clip.z -= bias * clip.w;
            self.bytes.extend(
                clip.to_array()
                    .into_iter()
                    .chain(colour)
                    .flat_map(f32::to_le_bytes),
            );
        }
    }

    pub fn grid(&mut self, extent: i32) {
        let edge = extent as f32;
        for i in -extent..=extent {
            let t = i as f32;
            let grey = [0.23, 0.25, 0.29];
            let x = if i == 0 { [0.75, 0.22, 0.22] } else { grey };
            let z = if i == 0 { [0.22, 0.40, 0.78] } else { grey };
            self.line(Vec3::new(-edge, 0.0, t), Vec3::new(edge, 0.0, t), x, 0.0);
            self.line(Vec3::new(t, 0.0, -edge), Vec3::new(t, 0.0, edge), z, 0.0);
        }
    }

    pub fn bounds(&mut self, bounds: Aabb) {
        let Aabb { min, max } = bounds;
        for x in [min.x, max.x] {
            for y in [min.y, max.y] {
                self.line(Vec3::new(x, y, min.z), Vec3::new(x, y, max.z), WIRE, 0.0001);
            }
        }
        for z in [min.z, max.z] {
            for x in [min.x, max.x] {
                self.line(Vec3::new(x, min.y, z), Vec3::new(x, max.y, z), WIRE, 0.0001);
            }
            for y in [min.y, max.y] {
                self.line(Vec3::new(min.x, y, z), Vec3::new(max.x, y, z), WIRE, 0.0001);
            }
        }
    }

    pub fn triangle(&mut self, [a, b, c]: [Vec3; 3]) {
        self.line(a, b, WIRE, 0.0001);
        self.line(b, c, WIRE, 0.0001);
        self.line(c, a, WIRE, 0.0001);
    }

    pub fn wire(
        &mut self,
        positions: &[[f32; 3]],
        indices: &Indices,
        active: Option<&[u32]>,
        model: Mat4,
        colour: Option<[f32; 3]>,
    ) {
        let colour = colour.unwrap_or(WIRE);
        let mut triangle = |[a, b, c]: [usize; 3]| {
            if let (Some(a), Some(b), Some(c)) = (positions.get(a), positions.get(b), positions.get(c)) {
                let [a, b, c] = [a, b, c].map(|p| model.transform_point3((*p).into()));
                self.line(a, b, colour, 0.0001);
                self.line(b, c, colour, 0.0001);
                self.line(c, a, colour, 0.0001);
            }
        };
        if let Some(indices) = active {
            for &t in indices.as_chunks::<3>().0 {
                triangle(t.map(|i| i as usize));
            }
            return;
        }
        match indices {
            Indices::None => {
                for i in (0..positions.len().saturating_sub(2)).step_by(3) {
                    triangle([i, i + 1, i + 2]);
                }
            }
            Indices::U16(indices) => {
                for &t in indices.as_chunks::<3>().0 {
                    triangle(t.map(usize::from));
                }
            }
            Indices::U32(indices) => {
                for &t in indices.as_chunks::<3>().0 {
                    triangle(t.map(|i| i as usize));
                }
            }
        }
    }

    pub fn normals(
        &mut self,
        positions: &[[f32; 3]],
        normals: &[[f32; 3]],
        model: Mat4,
        active: usize,
        length: f32,
    ) {
        let transform = model.inverse().transpose();
        for (&position, &normal) in positions.iter().zip(normals).take(active) {
            let start = model.transform_point3(position.into());
            let end = start + transform.transform_vector3(normal.into()).normalize_or_zero() * length;
            self.line(start, end, NORMAL, 0.0001);
        }
    }

    pub fn upload(&self, gpu: &GpuDevice) -> Option<(wgpu::Buffer, u32)> {
        if self.bytes.is_empty() {
            return None;
        }
        let vertices = (self.bytes.len() as u64 / Self::STRIDE) as u32;
        let buffer = gpu
            .device()
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("viewer debug lines"),
                contents: &self.bytes,
                usage: wgpu::BufferUsages::VERTEX,
            });
        Some((buffer, vertices))
    }
}

#[derive(Debug)]
pub struct LineDrawer(wgpu::RenderPipeline);

impl LineDrawer {
    pub fn new(gpu: &GpuDevice, options: RenderOptions) -> Self {
        let device = gpu.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewer line shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("lines.wgsl").into()),
        });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewer line list"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: Lines::STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x3],
                })],
                compilation_options: Default::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: options.multisampling.sample_count(),
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(options.color_pipeline.scene_format().into())],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        Self(pipe)
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, lines: &Option<(wgpu::Buffer, u32)>) {
        if let Some((buffer, count)) = lines {
            pass.set_pipeline(&self.0);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..*count, 0..1);
        }
    }
}
