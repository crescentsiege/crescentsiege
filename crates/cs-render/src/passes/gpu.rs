use cs_formats::mesh::{Address, AlphaTest, Blend, BlendFactor, ColourOp, Filter, MipFilter, Sampling};
use wgpu::util::DeviceExt as _;

use std::sync::Arc;

use super::{ClassicRenderer, DEPTH_FORMAT, DrawData, DrawMode, DrawOptions, WorldDraw};
use super::{categories, effect_queue::EffectLayout};
use crate::ColourPipeline;
use crate::effects::EFFECT_VERTEX_LAYOUT;
use crate::mesh::MeshVertexLayout;
use crate::shading::{FogMeasure, FogMode, Light, LightKind, MAX_LIGHTS, Scene, Vertex, normal_matrix};
use crate::{GpuDevice, wgpu};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct DrawState {
    blend: Blend,
    depth_test: bool,
    depth_write: bool,
    two_sided: bool,
    world: bool,
    effect: Option<EffectLayout>,
    categories: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct SamplerKey(Filter, MipFilter, Address);

#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) struct MaterialKey {
    state: DrawState,
    categories: bool,
    sampler: SamplerKey,
    first: wgpu::TextureView,
    second: wgpu::TextureView,
}

#[derive(Debug)]
pub(super) struct MaterialBindings {
    pub pipeline: wgpu::RenderPipeline,
    pub categories: Option<wgpu::RenderPipeline>,
    pub textures: wgpu::BindGroup,
}

#[derive(Debug)]
pub(super) struct CachedMaterial {
    pub bindings: Arc<MaterialBindings>,
    pub last_used: u64,
}

pub(super) const UNIFORM_SIZE: usize = (30 + MAX_LIGHTS * 7) * 16;

fn binding(
    binding: u32,
    ty: wgpu::BindingType,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    }
}

pub(super) fn draw_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("classic draw layout"),
        entries: &[binding(
            0,
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(UNIFORM_SIZE as u64),
            },
            wgpu::ShaderStages::VERTEX_FRAGMENT,
        )],
    })
}

pub(super) fn texture_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let texture = wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: true },
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    };
    let fragment = wgpu::ShaderStages::FRAGMENT;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("classic texture layout"),
        entries: &[
            binding(1, texture, fragment),
            binding(2, texture, fragment),
            binding(
                3,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                fragment,
            ),
        ],
    })
}

pub(super) fn white(gpu: &GpuDevice) -> wgpu::TextureView {
    gpu.device()
        .create_texture_with_data(
            gpu.queue(),
            &wgpu::TextureDescriptor {
                label: Some("classic white texel"),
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
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn create_sampler(device: &wgpu::Device, SamplerKey(filter, mip, address): SamplerKey) -> wgpu::Sampler {
    let filter = match filter {
        Filter::Point => wgpu::FilterMode::Nearest,
        Filter::Linear => wgpu::FilterMode::Linear,
    };
    let address = match address {
        Address::Wrap => wgpu::AddressMode::Repeat,
        Address::Clamp => wgpu::AddressMode::ClampToEdge,
        Address::Mirror => wgpu::AddressMode::MirrorRepeat,
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("classic material sampler"),
        address_mode_u: address,
        address_mode_v: address,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter: if mip == MipFilter::Linear {
            wgpu::MipmapFilterMode::Linear
        } else {
            wgpu::MipmapFilterMode::Nearest
        },
        lod_max_clamp: if mip == MipFilter::None { 0.0 } else { 32.0 },
        ..Default::default()
    })
}

fn blend_factor(factor: BlendFactor, alpha: bool) -> wgpu::BlendFactor {
    use wgpu::BlendFactor as W;
    match factor {
        BlendFactor::Zero => W::Zero,
        BlendFactor::One => W::One,
        BlendFactor::SrcColour if !alpha => W::Src,
        BlendFactor::InvSrcColour if !alpha => W::OneMinusSrc,
        BlendFactor::DstColour if !alpha => W::Dst,
        BlendFactor::InvDstColour if !alpha => W::OneMinusDst,
        BlendFactor::SrcColour | BlendFactor::SrcAlpha => W::SrcAlpha,
        BlendFactor::InvSrcColour | BlendFactor::InvSrcAlpha => W::OneMinusSrcAlpha,
        BlendFactor::DstColour | BlendFactor::DstAlpha => W::DstAlpha,
        BlendFactor::InvDstColour | BlendFactor::InvDstAlpha => W::OneMinusDstAlpha,
    }
}

fn blend_state(blend: Blend) -> Option<wgpu::BlendState> {
    let Blend::Factors { src, dst } = blend else {
        return None;
    };
    let factors = |alpha| wgpu::BlendComponent {
        src_factor: blend_factor(src, alpha),
        dst_factor: blend_factor(dst, alpha),
        operation: wgpu::BlendOperation::Add,
    };
    Some(wgpu::BlendState {
        color: factors(false),
        alpha: factors(true),
    })
}

#[derive(Debug, Default)]
pub(super) struct CategoryShaders {
    classic: Option<wgpu::ShaderModule>,
    world: Option<wgpu::ShaderModule>,
    effect: Option<wgpu::ShaderModule>,
}

impl CategoryShaders {
    fn shader(&mut self, device: &wgpu::Device, state: DrawState) -> &wgpu::ShaderModule {
        const CLASSIC: &str = include_str!("../../shaders/classic.wgsl");
        const COVERAGE: &str = include_str!("../../shaders/category_coverage.wgsl");
        let (cache, shading, category) = if state.world {
            (
                &mut self.world,
                include_str!("../../shaders/world_terrain_water.wgsl"),
                include_str!("../../shaders/world_categories.wgsl"),
            )
        } else {
            let (cache, shading) = if state.effect.is_some() {
                (&mut self.effect, include_str!("../../shaders/effects.wgsl"))
            } else {
                (&mut self.classic, "")
            };
            (
                cache,
                shading,
                include_str!("../../shaders/classic_categories.wgsl"),
            )
        };
        cache.get_or_insert_with(|| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("classic world category shading"),
                source: wgpu::ShaderSource::Wgsl([CLASSIC, shading, COVERAGE, category].concat().into()),
            })
        })
    }
}

impl ClassicRenderer {
    pub(super) fn material_bindings(
        &mut self,
        draw: DrawData<'_>,
        sampling: Sampling,
        options: &DrawOptions,
        categories: bool,
    ) -> Arc<MaterialBindings> {
        let world = matches!(options.mode, DrawMode::World(_));
        let state = DrawState {
            blend: draw.material.blend,
            depth_test: draw.material.depth_test,
            depth_write: draw.material.depth_write,
            two_sided: draw.material.two_sided,
            world,
            categories: false,
            effect: match options.mode {
                DrawMode::Effect(geometry) => Some(geometry.layout),
                _ => None,
            },
        };
        let view = |texture: Option<&crate::material::MaterialTexture>| {
            texture.map_or_else(|| self.white.clone(), |texture| texture.view.clone())
        };
        let key = MaterialKey {
            state,
            categories,
            sampler: SamplerKey(sampling.filter, sampling.mip_filter, sampling.address),
            first: view(draw.textures.first.as_ref()),
            second: view(
                draw.textures
                    .second
                    .as_ref()
                    .filter(|_| world || draw.material.texture2.is_some()),
            ),
        };
        if !options.transient_textures
            && let Some(cached) = self.materials.get_mut(&key)
        {
            cached.last_used = self.generation;
            return cached.bindings.clone();
        }
        let bindings = Arc::new(MaterialBindings {
            pipeline: self.pipeline(state),
            categories: categories.then(|| self.pipeline(DrawState { categories, ..state })),
            textures: self.bind_textures(&key),
        });
        if !options.transient_textures {
            self.materials.insert(
                key,
                CachedMaterial {
                    bindings: bindings.clone(),
                    last_used: self.generation,
                },
            );
        }
        bindings
    }

    fn pipeline(&mut self, state: DrawState) -> wgpu::RenderPipeline {
        let device = self.gpu.device();
        let shader = if state.categories {
            self.category_shaders.shader(device, state)
        } else if state.world {
            self.world_shader.get_or_insert_with(|| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("terrain and water shading"),
                    source: wgpu::ShaderSource::Wgsl(
                        concat!(
                            include_str!("../../shaders/classic.wgsl"),
                            include_str!("../../shaders/world_terrain_water.wgsl"),
                        )
                        .into(),
                    ),
                })
            })
        } else if state.effect.is_some() {
            self.effect_shader.get_or_insert_with(|| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("classic effect shading"),
                    source: wgpu::ShaderSource::Wgsl(
                        concat!(
                            include_str!("../../shaders/classic.wgsl"),
                            include_str!("../../shaders/effects.wgsl"),
                        )
                        .into(),
                    ),
                })
            })
        } else {
            &self.shader
        };
        self.pipelines
            .entry(state)
            .or_insert_with(|| {
                let (vertex, fragment, layout) = if state.world {
                    ("world_vertex", "world_fragment", Vertex::LAYOUT)
                } else if let Some(layout) = state.effect {
                    let layout = match layout {
                        EffectLayout::Triangles | EffectLayout::Lines => EFFECT_VERTEX_LAYOUT,
                        EffectLayout::Mesh => MeshVertexLayout::LAYOUT,
                    };
                    ("effect_vertex", "fragment_main", layout)
                } else {
                    (
                        "vertex_main",
                        "fragment_main",
                        wgpu::VertexBufferLayout {
                            array_stride: self.stride,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &self.attributes,
                        },
                    )
                };
                let mut compilation_options = wgpu::PipelineCompilationOptions::default();
                let coverage = [("coverage_mode", categories::coverage_mode(state.blend))];
                let (fragment, target) = if state.categories {
                    compilation_options.constants = &coverage;
                    (
                        if state.world {
                            "world_category"
                        } else {
                            "classic_category"
                        },
                        categories::color_target(),
                    )
                } else {
                    (
                        fragment,
                        wgpu::ColorTargetState {
                            format: self.options.color_pipeline.scene_format(),
                            blend: blend_state(state.blend),
                            write_mask: wgpu::ColorWrites::ALL,
                        },
                    )
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("classic draw pipeline"),
                    layout: Some(&self.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: shader,
                        entry_point: Some(vertex),
                        compilation_options: Default::default(),
                        buffers: &[Some(layout)],
                    },
                    primitive: wgpu::PrimitiveState {
                        cull_mode: (!state.two_sided).then_some(wgpu::Face::Back),
                        topology: if state.effect == Some(EffectLayout::Lines) {
                            wgpu::PrimitiveTopology::LineList
                        } else {
                            wgpu::PrimitiveTopology::TriangleList
                        },
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(state.depth_write),
                        depth_compare: Some(if state.depth_test {
                            wgpu::CompareFunction::LessEqual
                        } else {
                            wgpu::CompareFunction::Always
                        }),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState {
                        count: self.options.multisampling.sample_count(),
                        ..Default::default()
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: shader,
                        entry_point: Some(fragment),
                        compilation_options,
                        targets: &[Some(target)],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .clone()
    }

    fn bind_textures(&mut self, key: &MaterialKey) -> wgpu::BindGroup {
        let device = self.gpu.device();
        let sampler = self
            .samplers
            .entry(key.sampler)
            .or_insert_with(|| create_sampler(device, key.sampler));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("classic material textures"),
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&key.first),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&key.second),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    pub(super) fn upload_uniforms(&self, bytes: &[u8]) -> wgpu::BindGroup {
        let device = self.gpu.device();
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("classic frame draw uniforms"),
            contents: bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("classic frame draw uniforms"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(UNIFORM_SIZE as u64),
                }),
            }],
        })
    }
}

#[derive(Debug)]
pub(super) struct PackedLights {
    count: usize,
    bytes: Vec<u8>,
}

impl PackedLights {
    pub fn new(lights: &[Light], colour_pipeline: ColourPipeline) -> Self {
        let mut bytes = Vec::with_capacity(MAX_LIGHTS * 7 * 16);
        pack_lights(&mut bytes, lights, colour_pipeline);
        Self {
            count: lights.len(),
            bytes,
        }
    }
}

fn pack_lights(bytes: &mut Vec<u8>, lights: &[Light], colour_pipeline: ColourPipeline) {
    for light in lights {
        push_light(bytes, light, colour_pipeline);
    }
    bytes.resize(bytes.len() + (MAX_LIGHTS - lights.len()) * 7 * 16, 0);
}

pub(super) struct UniformMaterial {
    pub colour_pipeline: ColourPipeline,
    pub sampling: Sampling,
    pub test: AlphaTest,
    pub options: DrawOptions,
}

/// Pack WGSL's 16-byte-aligned vectors in the order declared in classic.wgsl.
pub(super) fn uniforms(
    bytes: &mut Vec<u8>,
    scene: &Scene,
    shared_lights: Option<&PackedLights>,
    draw: DrawData<'_>,
    UniformMaterial {
        colour_pipeline,
        sampling,
        test,
        options:
            DrawOptions {
                base_op,
                normal,
                mode,
                opacity,
                category,
                ..
            },
    }: UniformMaterial,
) {
    let material = draw.material;
    let world = match mode {
        DrawMode::World(world) => Some(world),
        _ => None,
    };
    let lights = scene.lighting.active_lights(draw.lights);
    let light_count = shared_lights.map_or(lights.len(), |packed| packed.count);
    let fog = scene.fog.filter(|_| material.fog);
    let (fog_mode, fog_start, fog_end, fog_density) = match fog.map(|fog| fog.mode) {
        None => (0, 0.0, 0.0, 0.0),
        Some(FogMode::Linear { start, end }) => (1, start, end, 0.0),
        Some(FogMode::Exp { density }) => (2, 0.0, 0.0, density),
        Some(FogMode::Exp2 { density }) => (3, 0.0, 0.0, density),
    };
    let (test_mode, reference) = match test {
        AlphaTest::Disabled => (0, 0.0),
        AlphaTest::Compare(op, reference) => (1 + op as u32, reference),
    };
    let [u0, v0] = draw.textures.first.as_ref().map_or([1.0; 2], |tex| tex.uv_scale);
    let [u1, v1] = draw.textures.second.as_ref().map_or([1.0; 2], |tex| tex.uv_scale);
    let stage2 = material
        .texture2
        .as_ref()
        .filter(|_| draw.textures.second.is_some());
    let classic_stage = (
        stage2.map_or(0, |stage| 1 + stage.mode as u32),
        stage2.map_or(0, |stage| stage.uv as u32),
    );
    let has_second = draw.textures.second.is_some();
    let (world_mode, stage_mode, stage_uv, darkness) = match world {
        None => (0, classic_stage.0, classic_stage.1, 0.0),
        Some(WorldDraw::Terrain { blend, cell_mask }) => (
            if cell_mask { 2 } else { 1 },
            if has_second { 1 + blend as u32 } else { 0 },
            1,
            0.0,
        ),
        Some(WorldDraw::Shadow { darkness }) => (3, 0, 0, darkness),
        Some(WorldDraw::River) => (4, u32::from(has_second), 0, 0.0),
        Some(WorldDraw::Pond) => (5, 0, 0, 0.0),
    };
    // Mode numbers shared with combine_texture in classic.wgsl.
    let base_mode = match base_op {
        Some(op) => 1 + op as u32,
        None => match material.colour_op {
            ColourOp::Diffuse => 0,
            ColourOp::Modulate => 1,
            ColourOp::Modulate2x => 2,
            ColourOp::Add => 3,
            ColourOp::Texture => 5,
            ColourOp::AddSigned => 6,
            ColourOp::ModulateAdd => 7,
            ColourOp::TextureSquared => 8,
        },
    };
    let mesh_style = match mode {
        DrawMode::Effect(geometry) => geometry.mesh_style,
        _ => None,
    };
    let mut diffuse = material.diffuse;
    // The world and effect shaders share the uniform layout. World draws use z for shadow
    // darkness, and effect mesh parts use zw for their UV scroll.
    let [param_z, param_w] = if let Some(style) = mesh_style {
        let [r, g, b, _] = diffuse;
        diffuse = [r, g, b, f32::from(style.alpha) / 255.0];
        style.uv_offset.to_array()
    } else {
        [darkness, opacity.unwrap_or(1.0)]
    };
    for matrix in [
        draw.model,
        normal.unwrap_or_else(|| world.map_or_else(|| normal_matrix(draw.model), |_| draw.model)),
        scene.camera.view,
        scene.camera.projection,
    ] {
        for column in matrix.to_cols_array_2d() {
            push_floats(bytes, column);
        }
    }
    for vector in [
        scene.camera.eye.extend(f32::from(category as u8)).to_array(),
        vec4(colour_pipeline.decode_rgb(scene.ambient), 0.0),
        colour_pipeline.decode_rgba(diffuse),
        colour_pipeline.decode_rgba(material.ambient),
        colour_pipeline.decode_rgba(material.specular),
        colour_pipeline.decode_rgba(material.emissive),
        vec4(
            colour_pipeline.decode_rgb(fog.map_or([0.0; 3], |fog| fog.colour)),
            0.0,
        ),
        [fog_start, fog_end, fog_density, material.specular_power],
        [reference, sampling.lod_bias, param_z, param_w],
        [u0, v0, u1, v1],
    ] {
        push_floats(bytes, vector);
    }
    for flags in [
        [
            light_count as u32,
            u32::from(scene.lighting.normalize_normals),
            u32::from(material.lit),
            fog_mode,
        ],
        [
            u32::from(fog.is_some_and(|fog| fog.measure == FogMeasure::Range)),
            base_mode,
            material.alpha_source as u32,
            test_mode,
        ],
        [
            stage_mode,
            stage_uv,
            sampling.address as u32,
            sampling.filter as u32,
        ],
        [
            sampling.mip_filter as u32,
            world_mode,
            u32::from(mesh_style.is_some()),
            if draw.textures.first.is_none() {
                0
            } else if base_op.is_some() {
                2
            } else {
                1
            },
        ],
    ] {
        bytes.extend(flags.into_iter().flat_map(u32::to_le_bytes));
    }
    if let Some(shared_lights) = shared_lights {
        bytes.extend_from_slice(&shared_lights.bytes);
    } else {
        pack_lights(bytes, lights, colour_pipeline);
    }
}

fn vec4([x, y, z]: [f32; 3], w: f32) -> [f32; 4] {
    [x, y, z, w]
}

fn push_floats(bytes: &mut Vec<u8>, values: [f32; 4]) {
    bytes.extend(values.into_iter().flat_map(f32::to_le_bytes));
}

fn push_light(bytes: &mut Vec<u8>, light: &Light, colour_pipeline: ColourPipeline) {
    let (position, direction, range, attenuation, cone) = match light.kind {
        LightKind::Directional { direction } => (
            [0.0; 4],
            direction.normalize_or_zero().to_array(),
            0.0,
            [0.0; 3],
            [0.0; 4],
        ),
        LightKind::Point {
            position,
            range,
            attenuation,
        } => (
            position.extend(1.0).to_array(),
            [0.0; 3],
            range,
            attenuation,
            [0.0; 4],
        ),
        LightKind::Spot {
            position,
            direction,
            range,
            attenuation,
            inner,
            outer,
            falloff,
        } => (
            position.extend(2.0).to_array(),
            direction.normalize_or_zero().to_array(),
            range,
            attenuation,
            [(inner * 0.5).cos(), (outer * 0.5).cos(), falloff, 0.0],
        ),
    };
    for vector in [
        position,
        vec4(direction, range),
        vec4(attenuation, 0.0),
        cone,
        vec4(colour_pipeline.decode_rgb(light.diffuse), 0.0),
        vec4(colour_pipeline.decode_rgb(light.specular), 0.0),
        vec4(colour_pipeline.decode_rgb(light.ambient), 0.0),
    ] {
        push_floats(bytes, vector);
    }
}
