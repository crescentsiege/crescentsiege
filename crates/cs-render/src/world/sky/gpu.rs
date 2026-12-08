use std::ops::Range;

use cs_formats::environment::FogMeasure;
use cs_formats::mesh::{Blend, BlendFactor, Filter, MipFilter};
use cs_world::environment::{FogCurve, Frame};
use glam::{Vec2, Vec4};
use wgpu::util::DeviceExt as _;

use crate::material::{MaterialDefaults, MaterialTexture};
use crate::passes::{
    DEPTH_FORMAT,
    categories::{self, WorldCategory},
};
use crate::shading::Camera;
use crate::{GpuDevice, RenderError, RenderOptions, wgpu};

const TEXTURES: usize = 8;
const TILES: u32 = 9;

#[derive(Debug, Clone, Copy, Default)]
pub(in crate::world) enum Address {
    #[default]
    Clamp = 0,
    Wrap = 1,
    Border = 2,
}

impl Address {
    fn sampler(self, device: &wgpu::Device, defaults: &MaterialDefaults) -> wgpu::Sampler {
        let address = match self {
            Self::Clamp | Self::Border => wgpu::AddressMode::ClampToEdge,
            Self::Wrap => wgpu::AddressMode::Repeat,
        };
        let filter = match defaults.filter {
            Filter::Point => wgpu::FilterMode::Nearest,
            Filter::Linear => wgpu::FilterMode::Linear,
        };
        device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("environment sampler"),
            address_mode_u: address,
            address_mode_v: address,
            mag_filter: filter,
            min_filter: filter,
            mipmap_filter: if defaults.mip_filter == MipFilter::Linear {
                wgpu::MipmapFilterMode::Linear
            } else {
                wgpu::MipmapFilterMode::Nearest
            },
            ..Default::default()
        })
    }
}

#[derive(Default)]
pub(in crate::world) struct TextureSet {
    pub textures: [Option<MaterialTexture>; TEXTURES],
    pub address: Address,
    pub border: Vec4,
}

impl TextureSet {
    pub fn single(texture: Option<MaterialTexture>, address: Address) -> Self {
        let mut textures = Self::default().textures;
        let [slot, ..] = &mut textures;
        *slot = texture;
        Self {
            textures,
            address,
            border: Vec4::ZERO,
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::world) struct Vertex {
    position: Vec4,
    colour: Vec4,
    uv: Vec2,
    texture: u32,
}

impl Vertex {
    const ATTRIBUTES: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x2, 3 => Uint32];
    const STRIDE: u64 = 44;

    pub fn new(position: Vec4, colour: Vec4, uv: Vec2) -> Self {
        Self {
            position,
            colour,
            uv,
            texture: 0,
        }
    }

    pub fn with_texture(mut self, texture: u8) -> Self {
        self.texture = u32::from(texture);
        self
    }

    fn write(self, bytes: &mut Vec<u8>) {
        bytes.extend(
            self.position
                .to_array()
                .into_iter()
                .chain(self.colour.to_array())
                .chain(self.uv.to_array())
                .flat_map(f32::to_ne_bytes),
        );
        bytes.extend(self.texture.to_ne_bytes());
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::world) enum DrawKind {
    Sky,
    Sun,
    Stars,
    Rain,
    Weather,
}

impl DrawKind {
    fn weather(self) -> bool {
        matches!(self, Self::Rain | Self::Weather)
    }

    fn category(self) -> WorldCategory {
        match self {
            Self::Sky | Self::Sun | Self::Stars => WorldCategory::Sky,
            Self::Rain | Self::Weather => WorldCategory::Effect,
        }
    }
}

#[derive(Default)]
pub(in crate::world) struct Geometry {
    bytes: Vec<u8>,
    batches: Vec<Batch>,
}

struct Batch {
    kind: DrawKind,
    range: Range<u32>,
    textures: TextureSet,
}

impl Geometry {
    pub fn push(&mut self, vertices: impl IntoIterator<Item = Vertex>, kind: DrawKind, textures: TextureSet) {
        // The environment asset caps the geometry at three systems of 65,536 particles
        // and 4,096 stars, plus the fixed sky meshes.
        let start = (self.bytes.len() as u64 / Vertex::STRIDE) as u32;
        for vertex in vertices {
            vertex.write(&mut self.bytes);
        }
        let end = (self.bytes.len() as u64 / Vertex::STRIDE) as u32;
        if start != end {
            self.batches.push(Batch {
                kind,
                range: start..end,
                textures,
            });
        }
    }
}

#[derive(Debug)]
pub(super) struct Renderer {
    gpu: GpuDevice,
    texture_layout: wgpu::BindGroupLayout,
    weather_layout: wgpu::BindGroupLayout,
    options: RenderOptions,
    colour: Pipelines,
    categories: Option<Pipelines>,
    white: wgpu::TextureView,
}

#[derive(Debug)]
struct Pipelines {
    sky: wgpu::RenderPipeline,
    sun: wgpu::RenderPipeline,
    stars: wgpu::RenderPipeline,
    rain: wgpu::RenderPipeline,
    weather: wgpu::RenderPipeline,
}

impl Pipelines {
    fn new(
        device: &wgpu::Device,
        options: RenderOptions,
        texture_layout: &wgpu::BindGroupLayout,
        weather_layout: &wgpu::BindGroupLayout,
        categories: bool,
    ) -> Self {
        let source = if categories {
            concat!(
                include_str!("../../../shaders/world_environment.wgsl"),
                include_str!("../../../shaders/category_coverage.wgsl"),
                include_str!("../../../shaders/environment_categories.wgsl"),
            )
        } else {
            include_str!("../../../shaders/world_environment.wgsl")
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sky and weather"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let sky_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky pipeline layout"),
            bind_group_layouts: &[Some(texture_layout)],
            immediate_size: 0,
        });
        let weather_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weather pipeline layout"),
            bind_group_layouts: &[Some(texture_layout), Some(weather_layout)],
            immediate_size: 0,
        });
        let pipeline = |kind: DrawKind| {
            use wgpu::{CompareFunction, PrimitiveTopology, VertexStepMode};
            let (vertex, fragment, category_fragment) = match kind {
                DrawKind::Sky | DrawKind::Sun => ("sky_vertex", "sky_fragment", "sky_category"),
                DrawKind::Stars => ("star_vertex", "sky_fragment", "sky_category"),
                DrawKind::Rain => ("weather_vertex", "rain_fragment", "rain_category"),
                DrawKind::Weather => ("weather_vertex", "weather_fragment", "weather_category"),
            };
            let (src, dst, src_factor, dst_factor) = if matches!(kind, DrawKind::Sun) {
                (
                    BlendFactor::One,
                    BlendFactor::One,
                    wgpu::BlendFactor::One,
                    wgpu::BlendFactor::One,
                )
            } else {
                (
                    BlendFactor::SrcAlpha,
                    BlendFactor::InvSrcAlpha,
                    wgpu::BlendFactor::SrcAlpha,
                    wgpu::BlendFactor::OneMinusSrcAlpha,
                )
            };
            let blend = wgpu::BlendComponent {
                src_factor,
                dst_factor,
                operation: wgpu::BlendOperation::Add,
            };
            let constants = [
                (
                    "coverage_mode",
                    categories::coverage_mode(Blend::Factors { src, dst }),
                ),
                ("world_category", f64::from(kind.category() as u8)),
            ];
            let target = if categories {
                categories::color_target()
            } else {
                wgpu::ColorTargetState {
                    format: options.color_pipeline.scene_format(),
                    blend: Some(wgpu::BlendState {
                        color: blend,
                        alpha: blend,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                }
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vertex),
                layout: Some(if kind.weather() {
                    &weather_pipeline_layout
                } else {
                    &sky_pipeline_layout
                }),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: Vertex::STRIDE,
                        step_mode: if matches!(kind, DrawKind::Stars) {
                            VertexStepMode::Instance
                        } else {
                            VertexStepMode::Vertex
                        },
                        attributes: &Vertex::ATTRIBUTES,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: if matches!(kind, DrawKind::Rain) {
                        PrimitiveTopology::LineList
                    } else {
                        PrimitiveTopology::TriangleList
                    },
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(if kind.weather() {
                        CompareFunction::LessEqual
                    } else {
                        CompareFunction::Always
                    }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: options.multisampling.sample_count(),
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(if categories { category_fragment } else { fragment }),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: if categories { &constants } else { &[] },
                        ..Default::default()
                    },
                    targets: &[Some(target)],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            sky: pipeline(DrawKind::Sky),
            sun: pipeline(DrawKind::Sun),
            stars: pipeline(DrawKind::Stars),
            rain: pipeline(DrawKind::Rain),
            weather: pipeline(DrawKind::Weather),
        }
    }

    fn get(&self, kind: DrawKind) -> &wgpu::RenderPipeline {
        match kind {
            DrawKind::Sky => &self.sky,
            DrawKind::Sun => &self.sun,
            DrawKind::Stars => &self.stars,
            DrawKind::Rain => &self.rain,
            DrawKind::Weather => &self.weather,
        }
    }
}

impl Renderer {
    pub fn new(gpu: &GpuDevice, options: RenderOptions) -> Result<Self, RenderError> {
        let device = gpu.device();
        let uniform = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let binding = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let mut entries = vec![
            binding(0, fragment, uniform),
            binding(
                1,
                fragment,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ),
        ];
        entries.extend((0..TEXTURES as u32).map(|i| {
            binding(
                i + 2,
                fragment,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
            )
        }));
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("environment textures"),
            entries: &entries,
        });
        let weather_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weather view and fog"),
            entries: &[binding(0, wgpu::ShaderStages::VERTEX_FRAGMENT, uniform)],
        });
        let white = device
            .create_texture_with_data(
                gpu.queue(),
                &wgpu::TextureDescriptor {
                    label: Some("environment white texel"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[255; 4],
            )
            .create_view(&wgpu::TextureViewDescriptor::default());
        let colour = Pipelines::new(device, options, &texture_layout, &weather_layout, false);
        gpu.check_health()?;
        Ok(Self {
            gpu: gpu.clone(),
            texture_layout,
            weather_layout,
            options,
            colour,
            categories: None,
            white,
        })
    }

    pub fn prepare(
        &mut self,
        geometry: Geometry,
        defaults: &MaterialDefaults,
        camera: Camera,
        frame: &Frame<'_>,
        categories: bool,
    ) -> Result<Prepared, RenderError> {
        let device = self.gpu.device();
        if categories {
            self.categories.get_or_insert_with(|| {
                Pipelines::new(
                    device,
                    self.options,
                    &self.texture_layout,
                    &self.weather_layout,
                    true,
                )
            });
        }
        let categories = self.categories.as_ref().filter(|_| categories);
        let samplers =
            [Address::Clamp, Address::Wrap, Address::Border].map(|address| address.sampler(device, defaults));
        let vertex = (!geometry.bytes.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("environment vertices"),
                contents: &geometry.bytes,
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        let weather = geometry
            .batches
            .iter()
            .any(|batch| batch.kind.weather())
            .then(|| self.weather_group(camera, frame));
        let batches = geometry
            .batches
            .into_iter()
            .filter_map(|batch| {
                let sampler = samplers.get(batch.textures.address as usize)?;
                Some(GpuBatch {
                    pipeline: self.colour.get(batch.kind).clone(),
                    category_pipeline: categories.map(|pipelines| pipelines.get(batch.kind).clone()),
                    bind_group: self.texture_group(&batch.textures, defaults, sampler),
                    range: batch.range,
                    kind: batch.kind,
                })
            })
            .collect();
        self.gpu.check_health()?;
        Ok(Prepared {
            vertex,
            weather,
            batches,
        })
    }

    fn texture_group(
        &self,
        textures: &TextureSet,
        defaults: &MaterialDefaults,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        let sampler_mode = [
            textures.address as u32 as f32,
            f32::from(defaults.filter == Filter::Linear),
            match defaults.mip_filter {
                MipFilter::None => 0.0,
                MipFilter::Point => 1.0,
                MipFilter::Linear => 2.0,
            },
            defaults.lod_bias,
        ];
        let scales = textures.textures.iter().flat_map(|texture| {
            let [x, y] = texture.as_ref().map_or([1.0; 2], |t| t.uv_scale);
            [x, y, 0.0, 0.0]
        });
        let data = sampler_mode
            .into_iter()
            .chain(textures.border.to_array())
            .chain(scales);
        let device = self.gpu.device();
        let uniform = uniform_buffer(device, "environment sampling", data);
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ];
        entries.extend(textures.textures.iter().zip(2u32..).map(|(texture, binding)| {
            let view = texture.as_ref().map_or(&self.white, |t| &t.view);
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            }
        }));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("environment texture bindings"),
            layout: &self.texture_layout,
            entries: &entries,
        })
    }

    fn weather_group(&self, camera: Camera, frame: &Frame<'_>) -> wgpu::BindGroup {
        let [x, z] = super::super::weather::first_tile(camera.eye, frame.weather_asset.box_size);
        let tiling = [
            x,
            z,
            frame.weather_asset.box_size,
            f32::from(frame.fog.measure == FogMeasure::Range),
        ];
        let fog = if frame.weather_fog {
            match frame.fog.curve {
                FogCurve::Linear { start, end } => [start as f32, end as f32, 0.0, 1.0],
                FogCurve::Exp { density } => [0.0, 0.0, density, 2.0],
                FogCurve::Exp2 { density } => [0.0, 0.0, density, 3.0],
            }
        } else {
            [0.0; 4]
        };
        let [r, g, b] = self
            .options
            .color_pipeline
            .decode_rgb(frame.fog.colour.map(|c| f32::from(c) / 255.0));
        let data = camera
            .view
            .to_cols_array()
            .into_iter()
            .chain(camera.projection.to_cols_array())
            .chain([r, g, b, 0.0])
            .chain(fog)
            .chain(tiling);
        let device = self.gpu.device();
        let uniform = uniform_buffer(device, "weather uniforms", data);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weather view bindings"),
            layout: &self.weather_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        })
    }
}

fn uniform_buffer(device: &wgpu::Device, label: &str, data: impl IntoIterator<Item = f32>) -> wgpu::Buffer {
    let bytes: Vec<_> = data.into_iter().flat_map(f32::to_ne_bytes).collect();
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: &bytes,
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

#[derive(Debug)]
struct GpuBatch {
    pipeline: wgpu::RenderPipeline,
    category_pipeline: Option<wgpu::RenderPipeline>,
    bind_group: wgpu::BindGroup,
    range: Range<u32>,
    kind: DrawKind,
}

#[derive(Debug)]
pub(super) struct Prepared {
    vertex: Option<wgpu::Buffer>,
    weather: Option<wgpu::BindGroup>,
    batches: Vec<GpuBatch>,
}

impl Prepared {
    pub(super) fn geometry_counts(&self) -> (usize, usize) {
        let mut triangles = 0;
        for batch in &self.batches {
            let vertices = batch.range.len();
            triangles += match batch.kind {
                DrawKind::Rain => 0,
                DrawKind::Stars => 2 * vertices,
                DrawKind::Weather => vertices / 3 * TILES as usize,
                _ => vertices / 3,
            };
        }
        (self.batches.len(), triangles)
    }

    pub fn record<const CATEGORIES: bool>(&self, weather: bool, pass: &mut wgpu::RenderPass<'_>) {
        let Some(vertex) = &self.vertex else { return };
        for batch in self
            .batches
            .iter()
            .filter(|batch| batch.kind.weather() == weather)
        {
            let pipeline = if CATEGORIES {
                let Some(pipeline) = &batch.category_pipeline else {
                    continue;
                };
                pipeline
            } else {
                &batch.pipeline
            };
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &batch.bind_group, &[]);
            if weather && let Some(bindings) = &self.weather {
                pass.set_bind_group(1, bindings, &[]);
            }
            if matches!(batch.kind, DrawKind::Stars) {
                let offset = |index: u32| u64::from(index) * Vertex::STRIDE;
                pass.set_vertex_buffer(
                    0,
                    vertex.slice(offset(batch.range.start)..offset(batch.range.end)),
                );
                pass.draw(0..6, 0..batch.range.len() as u32);
            } else {
                pass.set_vertex_buffer(0, vertex.slice(..));
                pass.draw(batch.range.clone(), 0..if weather { TILES } else { 1 });
            }
        }
    }
}
