use cs_formats::zone::{AreaShape, CellType, Face, Zone};
use wgpu::util::DeviceExt as _;

use crate::passes::DEPTH_FORMAT;
use crate::shading::Camera;
use crate::{GpuDevice, RenderError, RenderOptions};

#[derive(Debug, Default, Clone, Copy)]
pub struct DebugViews {
    pub collision: bool,
    pub cells: bool,
    pub areas: bool,
}

/// Collision faces and outlines prepared from static zone geometry (WRN-052).
#[derive(Debug)]
pub struct ZoneDebugGeometry {
    faces: Vec<VertexBuffer>,
    outlines: Vec<VertexBuffer>,
}

impl ZoneDebugGeometry {
    /// The height sampler places grid and area outlines on the receiving terrain.
    pub fn new(
        gpu: &GpuDevice,
        zone: &Zone,
        views: DebugViews,
        mut height: impl FnMut(f32, f32) -> f32,
    ) -> Self {
        let mut faces = Vertices::new(gpu.device());
        if views.collision {
            for face in &zone.faces {
                faces.push(face.vertices, face_colour(face, false));
            }
            if let Some(arrival) = &zone.arrival {
                for face in &arrival.faces {
                    faces.push(face.vertices, face_colour(face, true));
                }
            }
        }
        let mut lines = Vertices::new(gpu.device());
        let mut ground = |[x, z]: [f32; 2]| [x, height(x, z) + 0.02, z];
        if views.cells {
            let head = &zone.header;
            let [gx, gz] = head.grid_origin;
            let side = head.sub_cell_size * f32::from(head.sub_cells_per_cell);
            // Inset per-cell outlines keep both colours visible at cell-type boundaries.
            let inset = side * 0.04;
            for z in 0..head.cells_z {
                for x in 0..head.cells_x {
                    let Some(kind) = head
                        .cell_index([x, z])
                        .and_then(|index| zone.grid.cell_types.get(index))
                    else {
                        continue;
                    };
                    let colour = match kind {
                        CellType::Absent => [0.6, 0.6, 0.6],
                        CellType::Normal => [0.1, 0.9, 0.4],
                        CellType::NoCamera => [0.2, 0.6, 1.0],
                    };
                    let x = gx + f32::from(x) * side;
                    let z = gz + f32::from(z) * side;
                    lines.outline(
                        rectangle([x + inset, z + inset], [x + side - inset, z + side - inset])
                            .map(&mut ground),
                        colour,
                    );
                }
            }
        }
        if views.areas {
            const AREA: [f32; 3] = [1.0, 0.85, 0.1];
            for area in &zone.areas {
                match area.shape {
                    AreaShape::Rectangle(rect) => {
                        lines.outline(rectangle(rect.min, rect.max).map(&mut ground), AREA)
                    }
                    AreaShape::Circle {
                        center: [x, z],
                        radius,
                    } => {
                        let ring = std::array::from_fn::<_, 48, _>(|i| {
                            let angle = i as f32 * std::f32::consts::TAU / 48.0;
                            ground([x + radius * angle.cos(), z + radius * angle.sin()])
                        });
                        lines.outline(ring, AREA);
                    }
                }
            }
        }
        Self {
            faces: faces.finish(),
            outlines: lines.finish(),
        }
    }
}

fn face_colour(face: &Face, arrival_set: bool) -> [f32; 3] {
    let [r, g, b] = match (face.wall, face.arrival) {
        (false, false) => [0.15, 0.85, 0.65],
        (false, true) => [0.25, 0.35, 1.0],
        (true, false) => [1.0, 0.35, 0.2],
        (true, true) => [0.95, 0.15, 0.75],
    };
    [r, g, b].map(|channel| if arrival_set { channel * 0.55 } else { channel })
}

fn rectangle([x, z]: [f32; 2], [right, end]: [f32; 2]) -> [[f32; 2]; 4] {
    [[x, z], [right, z], [right, end], [x, end]]
}

#[derive(Debug)]
struct VertexBuffer {
    buffer: wgpu::Buffer,
    vertices: u32,
}

const VERTEX_BYTES: usize = 6 * size_of::<f32>();
const BATCH_BYTES: usize = 32_768 * 2 * VERTEX_BYTES;

struct Vertices<'a> {
    device: &'a wgpu::Device,
    bytes: Vec<u8>,
    buffers: Vec<VertexBuffer>,
}

impl<'a> Vertices<'a> {
    fn new(device: &'a wgpu::Device) -> Self {
        Self {
            device,
            bytes: Vec::new(),
            buffers: Vec::new(),
        }
    }

    fn outline<const N: usize>(&mut self, points: [[f32; 3]; N], colour: [f32; 3]) {
        for (a, b) in points.into_iter().zip(points.into_iter().cycle().skip(1)) {
            self.push([a, b], colour);
        }
    }

    fn push<const N: usize>(&mut self, points: [[f32; 3]; N], colour: [f32; 3]) {
        if self.bytes.len() + N * VERTEX_BYTES > BATCH_BYTES {
            self.flush();
        }
        self.bytes.extend(
            points
                .into_iter()
                .flat_map(|point| point.into_iter().chain(colour).flat_map(f32::to_le_bytes)),
        );
    }

    fn flush(&mut self) {
        if !self.bytes.is_empty() {
            self.buffers.push(VertexBuffer {
                buffer: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("zone debug geometry"),
                    contents: &self.bytes,
                    usage: wgpu::BufferUsages::VERTEX,
                }),
                vertices: (self.bytes.len() / VERTEX_BYTES) as u32,
            });
            self.bytes.clear();
        }
    }

    fn finish(mut self) -> Vec<VertexBuffer> {
        self.flush();
        self.buffers
    }
}

/// Depth-tested debug overlay for the classic scene's WorldUi stage.
#[derive(Debug)]
pub struct ZoneDebugRenderer {
    faces: wgpu::RenderPipeline,
    outlines: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

impl ZoneDebugRenderer {
    pub fn new(gpu: &GpuDevice, options: RenderOptions) -> Result<Self, RenderError> {
        let device = gpu.device();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("zone debug shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../../shaders/zone_objects_debug.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zone debug camera layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("zone debug pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |topology, bias| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("zone debug pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: VERTEX_BYTES as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias,
                }),
                multisample: wgpu::MultisampleState {
                    count: options.multisampling.sample_count(),
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fragment"),
                    compilation_options: Default::default(),
                    targets: &[Some(options.color_pipeline.scene_format().into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let faces = pipeline(
            wgpu::PrimitiveTopology::TriangleList,
            wgpu::DepthBiasState {
                constant: -1,
                ..Default::default()
            },
        );
        let outlines = pipeline(wgpu::PrimitiveTopology::LineList, Default::default());
        gpu.check_health()?;
        Ok(Self {
            faces,
            outlines,
            layout,
        })
    }

    pub fn record(
        &self,
        gpu: &GpuDevice,
        pass: &mut wgpu::RenderPass<'_>,
        camera: Camera,
        geometry: &ZoneDebugGeometry,
    ) {
        if geometry.faces.is_empty() && geometry.outlines.is_empty() {
            return;
        }
        let device = gpu.device();
        let contents = (camera.projection * camera.view)
            .to_cols_array()
            .map(f32::to_le_bytes);
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("zone debug camera"),
            contents: contents.as_flattened(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("zone debug camera"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        pass.set_bind_group(0, &bind, &[]);
        for (pipeline, buffers) in [
            (&self.faces, &geometry.faces),
            (&self.outlines, &geometry.outlines),
        ] {
            pass.set_pipeline(pipeline);
            for buffer in buffers {
                pass.set_vertex_buffer(0, buffer.buffer.slice(..));
                pass.draw(0..buffer.vertices, 0..1);
            }
        }
    }
}
