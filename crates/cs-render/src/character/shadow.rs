//! ENT-114 projected character masks and their fogged ground quads.

use cs_formats::mesh::{Address, AlphaSource, AlphaTest, Blend, BlendFactor, Filter, MipFilter};
pub use cs_profile::engine::entities::ShadowSettings;
use cs_profile::engine::entities::{ShadowAngleRule, ShadowMaskFill, ShadowMaskFrame, ShadowPass};

use crate::material::{Material, MaterialTexture, MaterialViews};
use crate::passes::{ClassicFrame, Draw, DrawKind, DrawRange, IndexDraw};
use crate::shading::{Mat4, Vec3, Vertex};
use crate::{GpuDevice, RenderError, wgpu};

use super::geometry::{Geometry, character_encoder, upload};
use super::{CharacterDraw, CharacterDrawer, CharacterError};

/// The ground point below the caster and its upward, possibly unnormalised normal.
#[derive(Debug, Clone, Copy)]
pub struct ShadowGround {
    pub height: f32,
    /// Use +Y for object floors, and the terrain normal for terrain.
    pub normal: Vec3,
}

#[derive(Debug, Clone, Copy)]
pub struct ShadowCaster {
    pub drawn_lod: Option<usize>,
    pub position: Vec3,
    pub ground: ShadowGround,
    pub height: f32,
    pub radius: f32,
    pub opacity: f32,
    pub sun_angle: f64,
}

/// One frame's coarser LOD, silhouette projection and receiver geometry.
#[derive(Debug)]
pub struct ShadowProjection {
    lod: usize,
    position: Vec3,
    mask_from_relative_world: Mat4,
    corners: [Vec3; 4],
    size: u32,
    mask_alpha: f32,
    opacity: f32,
    fill: ShadowMaskFill,
    pass: ShadowPass,
}

impl ShadowProjection {
    pub fn new(settings: ShadowSettings, caster: ShadowCaster) -> Option<Self> {
        let lod = caster.drawn_lod?.checked_add(usize::from(settings.lod_offset))?;
        if lod > usize::from(settings.lod_max)
            || !(8..=256).contains(&settings.texture_size)
            || !(settings.quad_size > 0.0 && settings.quad_size.is_finite())
        {
            return None;
        }

        let [min, max] = settings.elevation.map(f64::from);
        if !min.is_finite() || !max.is_finite() || min > max || !caster.sun_angle.is_finite() {
            return None;
        }
        let (sin, cos) = shadow_elevation(settings, caster.sun_angle).sin_cos();
        let direction = Vec3::new(-cos as f32, -sin as f32, 0.0);
        let normal = caster.ground.normal.try_normalize()?;
        if normal.y <= 0.0 {
            return None;
        }

        let large = caster.height * caster.radius > settings.large_size;
        let scale = if large {
            settings.large_scale
        } else {
            settings.scale
        };
        // Rotate the world XZ square onto the slope, retaining its dimensions and orthogonal edges.
        let tilt = glam::Quat::from_rotation_arc(Vec3::Y, normal);
        let x = tilt * Vec3::X;
        let z = tilt * Vec3::Z;
        let centre =
            Vec3::new(caster.position.x, caster.ground.height, caster.position.z) + settings.lift * normal;
        let (quad_scale, mask_scale, mask_normal, mask_x, mask_z, mask_lift) = match settings.mask_frame {
            ShadowMaskFrame::Quad => (1.0, scale, normal, x, z, 0.0),
            ShadowMaskFrame::Split => {
                let raster = if large { settings.large_raster } else { 1.0 };
                (scale, raster.recip(), Vec3::Y, Vec3::X, Vec3::Z, settings.lift)
            }
        };
        let half = settings.quad_size * quad_scale;
        let corners = WEIGHTS.map(|[u, v]| centre + ((2.0 * u - 1.0) * x + (2.0 * v - 1.0) * z) * half);
        let dot = mask_normal.dot(direction);
        // A parallel ray has no finite projection onto this plane.
        if dot.abs() <= f32::EPSILON {
            return None;
        }
        let axis_row = |axis: Vec3| {
            let row = (axis - mask_normal * (axis.dot(direction) / dot)) * (mask_scale / settings.quad_size);
            row.extend(-row.dot(mask_normal * mask_lift))
        };
        let mask_from_relative_world = Mat4::from_cols(
            axis_row(mask_x),
            axis_row(-mask_z),
            mask_normal.extend(-mask_lift),
            glam::Vec4::W,
        )
        .transpose();
        if !mask_from_relative_world.is_finite()
            || !corners.iter().all(|p| p.is_finite())
            || !settings.alpha.is_finite()
            || !caster.opacity.is_finite()
        {
            return None;
        }
        Some(Self {
            lod,
            position: caster.position,
            mask_from_relative_world,
            corners,
            size: u32::from(settings.texture_size),
            mask_alpha: (settings.alpha.clamp(0.0, 1.0) * 15.0).round() / 15.0,
            opacity: caster.opacity.clamp(0.0, 1.0),
            fill: settings.mask_fill,
            pass: settings.pass,
        })
    }

    pub fn lod(&self) -> usize {
        self.lod
    }

    pub fn mask_fill(&self) -> ShadowMaskFill {
        self.fill
    }

    /// The receiver quad's world corners.
    pub fn corners(&self) -> [Vec3; 4] {
        self.corners
    }
}

fn shadow_elevation(settings: ShadowSettings, sun_angle: f64) -> f64 {
    use std::f64::consts::{PI, TAU};
    let mut angle = sun_angle.rem_euclid(TAU);
    if settings.angle_rule == ShadowAngleRule::Fold {
        let [keep_min, keep_max] = settings.fold_keep.map(f64::from);
        if angle > PI && !(keep_min..=keep_max).contains(&angle) {
            angle = TAU - angle;
        }
        angle = (angle.to_degrees().trunc() % 180.0).to_radians();
    }
    let [min, max] = settings.elevation.map(f64::from);
    angle.clamp(min, max)
}

const WEIGHTS: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
// WebGPU has no renderable RGBA4444 format. The shader writes the exact expanded 4-bit
// codes into RGBA8, which can then use the classic pipeline's ordinary bilinear sampling.
const MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[derive(Debug)]
pub(super) struct MaskPipeline {
    layout: wgpu::BindGroupLayout,
    triangles: wgpu::RenderPipeline,
    vertices: wgpu::RenderPipeline,
}

impl MaskPipeline {
    fn new(gpu: &GpuDevice) -> Self {
        let device = gpu.device();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("character shadow projection"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(80),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("character shadow mask layout"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("character shadow mask shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../shaders/character_shadow.wgsl").into()),
        });
        let make_pipeline = |entry_point, topology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("character shadow mask pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(entry_point),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                        ..CharacterDrawer::VERTEX_LAYOUT
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("silhouette"),
                    compilation_options: Default::default(),
                    targets: &[Some(MASK_FORMAT.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            layout,
            triangles: make_pipeline("project", wgpu::PrimitiveTopology::TriangleList),
            vertices: make_pipeline("splat", wgpu::PrimitiveTopology::PointList),
        }
    }

    fn bind(&self, gpu: &GpuDevice, projection: Mat4, alpha: f32, size: u32) -> wgpu::BindGroup {
        let mut bytes = [0; 80];
        for (out, value) in
            bytes
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(
                    projection
                        .to_cols_array()
                        .into_iter()
                        .chain([alpha, size as f32, 0.0, 0.0]),
                )
        {
            *out = value.to_le_bytes();
        }
        let uniform = upload(
            gpu,
            "character shadow projection",
            &bytes,
            wgpu::BufferUsages::UNIFORM,
        );
        gpu.device().create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("character shadow projection"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        })
    }
}

/// Frame-local mask and ground quad, with the posed parts and plugs used to populate the mask.
#[derive(Debug)]
pub struct ShadowDraw {
    projection: ShadowProjection,
    casters: Vec<CharacterDraw>,
    quad: Geometry,
    material: Material,
    textures: MaterialViews,
}

impl ShadowDraw {
    /// Submit after the caster's draws so the character stage keeps their order.
    pub fn submit<'a>(&'a self, frame: &mut ClassicFrame<'a>) -> Result<(), RenderError> {
        if let (Some((vertices, bytes)), Some(indices)) = (self.quad.vertex_buffer(), self.quad.indices()) {
            frame.submit_character_shadow(
                Draw {
                    vertices: vertices.slice(bytes),
                    range: DrawRange::Indices(IndexDraw {
                        buffer: indices.buffer.slice(..),
                        format: indices.format,
                        range: indices.range,
                        base_vertex: 0,
                    }),
                    material: &self.material,
                    textures: &self.textures,
                    model: Mat4::IDENTITY,
                    sort_position: self.projection.position,
                    lights: &[],
                    kind: DrawKind::Character,
                },
                self.projection.pass,
            )?;
        }
        Ok(())
    }

    fn encode(
        &self,
        gpu: &GpuDevice,
        pipeline: &MaskPipeline,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), CharacterError> {
        let Some(mask) = &self.textures.first else {
            return Err(CharacterError::Geometry("missing shadow mask"));
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("character shadow mask"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &mask.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(match self.projection.fill {
            ShadowMaskFill::Triangles => &pipeline.triangles,
            ShadowMaskFill::Vertices => &pipeline.vertices,
        });
        for draw in self.casters.iter().flat_map(|caster| &caster.draws) {
            let (vertices, bytes) = draw.geometry.vertex_buffer().ok_or(CharacterError::Geometry(
                "submit character skinning before rendering its shadow mask",
            ))?;
            if !matches!(draw.kind, DrawKind::Character) || bytes.is_empty() {
                continue;
            }
            let relative_model = Mat4::from_translation(-self.projection.position) * draw.model;
            let bind = pipeline.bind(
                gpu,
                self.projection.mask_from_relative_world * relative_model,
                self.projection.mask_alpha,
                self.projection.size,
            );
            pass.set_bind_group(0, &bind, &[]);
            pass.set_vertex_buffer(0, vertices.slice(bytes));
            let corners = match self.projection.fill {
                ShadowMaskFill::Triangles => Some(u32::MAX),
                ShadowMaskFill::Vertices => draw.shadow_corners,
            };
            if let Some(corners) = corners
                && let Some(indices) = draw.geometry.indices()
            {
                pass.set_index_buffer(indices.buffer.slice(..), indices.format);
                pass.draw_indexed(0..indices.range.end.min(corners), 0, 0..1);
            } else {
                pass.draw(
                    0..draw.geometry.vertex_count.min(corners.unwrap_or(u32::MAX)),
                    0..1,
                );
            }
        }
        Ok(())
    }
}

impl CharacterDrawer {
    /// Prepare a shadow from the caster's current pose, using its selected shadow LOD for both
    /// parts and attachments. Pass empty trails when preparing the attachment geometry.
    pub fn prepare_shadow(
        &self,
        projection: ShadowProjection,
        casters: Vec<CharacterDraw>,
    ) -> Result<Option<ShadowDraw>, CharacterError> {
        let has_coverage = match projection.fill {
            ShadowMaskFill::Triangles => casters.iter().any(CharacterDraw::has_geometry),
            ShadowMaskFill::Vertices => casters.iter().flat_map(|caster| &caster.draws).any(|draw| {
                matches!(draw.kind, DrawKind::Character)
                    && draw.geometry.vertex_count != 0
                    && draw.shadow_corners != Some(0)
            }),
        };
        if !has_coverage {
            return Ok(None);
        }
        let gpu = &self.gpu;
        gpu.check_health()?;
        let size = projection.size;
        let mask = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("character shadow mask"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: MASK_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let textures = MaterialViews {
            first: Some(MaterialTexture {
                view: mask.create_view(&wgpu::TextureViewDescriptor::default()),
                uv_scale: [1.0; 2],
            }),
            second: None,
        };
        let vertices = projection
            .corners
            .into_iter()
            .zip(WEIGHTS)
            .map(|(position, [u, v])| Vertex {
                position: position.to_array(),
                uv0: [
                    u,
                    if projection.fill == ShadowMaskFill::Vertices {
                        1.0 - v
                    } else {
                        v
                    },
                ],
                colour: [1.0, 1.0, 1.0, projection.opacity],
                ..Vertex::default()
            });
        let quad = Geometry::upload(gpu, vertices, &[0, 2, 1, 1, 2, 3])?;
        let mut material = Material::default();
        material.lit = false;
        material.alpha_source = AlphaSource::VertexTimesTexture;
        material.alpha_test = Some(AlphaTest::Disabled);
        material.blend = Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha,
        };
        material.depth_write = false;
        material.two_sided = true;
        material.filter = Some(Filter::Linear);
        material.mip_filter = Some(MipFilter::None);
        material.address = Some(Address::Clamp);
        material.lod_bias = Some(0.0);
        Ok(Some(ShadowDraw {
            projection,
            casters,
            quad,
            material,
            textures,
        }))
    }

    /// Rasterise all masks after submitting the frame's skinning, before drawing its quads.
    pub fn render_shadow_masks<'a>(
        &self,
        shadows: impl IntoIterator<Item = &'a ShadowDraw>,
    ) -> Result<(), CharacterError> {
        let mut shadows = shadows.into_iter().peekable();
        if shadows.peek().is_none() {
            return Ok(());
        }
        let pipeline = self.shadow_pipeline.get_or_init(|| MaskPipeline::new(&self.gpu));
        let mut encoder = character_encoder(&self.gpu, "character shadow masks");
        for shadow in shadows {
            shadow.encode(&self.gpu, pipeline, &mut encoder)?;
        }
        self.gpu.queue().submit([encoder.finish()]);
        Ok(self.gpu.check_health()?)
    }
}

#[cfg(test)]
mod tests;
