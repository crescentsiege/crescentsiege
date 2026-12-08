//! Drawing GPU-free effect submissions into the classic scene (FXR-070 to FXR-074).

pub mod mesh;

use cs_formats::mesh::{Address, AlphaSource, Blend, BlendFactor, ColourOp, SortGroup};
use cs_profile::Profile;
use cs_world::effects::{EffectSurface, EffectVertex, Primitive, TrailVertex};
use glam::{Mat4, Vec2, Vec3};

use crate::ColourPipeline;
use crate::material::{Material, MaterialTexture, MaterialViews};
use crate::passes::ClassicFrame;
use crate::{MeshDraw, RenderError, wgpu};

/// Profile policy for a frame with no texture ID (FXR-071).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum EmptyFrame {
    #[default]
    Skip,
    Untextured,
}

impl EmptyFrame {
    pub fn from_profile(profile: &Profile) -> Self {
        match profile.str("effects.empty_frame") {
            Some("untextured") => Self::Untextured,
            _ => Self::Skip,
        }
    }
}

/// Submits effect primitives to the classic frame in simulation order.
#[derive(Debug, Default)]
pub struct EffectDraw;

impl EffectDraw {
    /// Resolve frame textures and effect mesh geometry from the caller's caches. The mesh callback
    /// receives only mesh parts and glow layers and selects their geometry at the supplied LOD.
    /// Unavailable resources are skipped. Use `begin_frame_with_lights` to supply scene lights.
    pub fn draw<'a>(
        &mut self,
        frame: &mut ClassicFrame<'a>,
        primitives: &[Primitive],
        mut texture: impl FnMut(&str) -> Option<MaterialTexture>,
        mut mesh: impl FnMut(&Primitive) -> Option<MeshDraw<'a>>,
    ) -> Result<(), RenderError> {
        for primitive in primitives {
            let (surface, is_particle, source) = match primitive {
                Primitive::Quad {
                    vertices,
                    surface,
                    is_particle,
                } => (
                    surface,
                    *is_particle,
                    Source::Vertices(EffectVertices::Quad(vertices)),
                ),
                Primitive::GroundFan { vertices, surface } => {
                    (surface, false, Source::Vertices(EffectVertices::Ground(vertices)))
                }
                Primitive::MeshPart {
                    world_from_mesh,
                    uv_offset,
                    alpha,
                    surface,
                    ..
                } => (
                    surface,
                    false,
                    Source::Mesh(
                        *world_from_mesh,
                        Some(MeshStyle {
                            uv_offset: *uv_offset,
                            alpha: *alpha,
                        }),
                    ),
                ),
                Primitive::GlowLayer {
                    world_from_mesh,
                    surface,
                    ..
                } => (surface, false, Source::Mesh(*world_from_mesh, None)),
                Primitive::LineTrail { vertices } => {
                    frame.submit_effect_vertices(
                        EffectVertices::Trail(vertices),
                        &line_material(),
                        &MaterialViews::default(),
                        0.0,
                    )?;
                    continue;
                }
            };
            let material = effect_material(surface);
            let first = match surface.texture.as_deref() {
                Some(id) => {
                    let Some(view) = texture(id) else {
                        continue;
                    };
                    Some(view)
                }
                None if frame.empty_effect_frame() == EmptyFrame::Untextured
                    && !(is_particle && material.blend == Blend::Opaque) =>
                {
                    None
                }
                None => continue,
            };
            let textures = MaterialViews { first, second: None };
            match source {
                Source::Vertices(vertices) => {
                    frame.submit_effect_vertices(vertices, &material, &textures, surface.sort_distance)?;
                }
                Source::Mesh(model, style) => {
                    if let Some(mesh) = mesh(primitive) {
                        frame.submit_effect_mesh(
                            mesh,
                            model,
                            style,
                            &material,
                            &textures,
                            surface.sort_distance,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}

enum Source<'a> {
    Vertices(EffectVertices<'a>),
    Mesh(Mat4, Option<MeshStyle>),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct MeshStyle {
    pub uv_offset: Vec2,
    pub alpha: u8,
}

fn effect_material(surface: &EffectSurface) -> Material {
    // FXF-011 state bits in wire order.
    let set = |bit| surface.state & (1u8 << bit) != 0u8;
    let mut material = Material::default();
    material.blend = if set(0) {
        Blend::Factors {
            src: surface.src_factor,
            dst: surface.dst_factor,
        }
    } else {
        Blend::Opaque
    };
    material.two_sided = set(1);
    material.lit = set(2);
    material.depth_test = !set(3);
    material.depth_write = !set(4);
    material.fog = set(5);
    material.address = Some(if set(6) { Address::Clamp } else { Address::Wrap });
    material.sort_group = if set(7) {
        SortGroup::First
    } else {
        SortGroup::Normal
    };
    material.ambient = [0.5, 0.5, 0.5, 1.0];
    material.colour_op = if surface.texture.is_some() {
        ColourOp::Modulate
    } else {
        ColourOp::Diffuse
    };
    material.alpha_source = AlphaSource::VertexTimesTexture;
    material
}

fn line_material() -> Material {
    let mut material = Material::default();
    material.lit = false;
    material.fog = false;
    material.two_sided = true;
    material.depth_write = false;
    material.colour_op = ColourOp::Diffuse;
    material.alpha_source = AlphaSource::Vertex;
    material.blend = Blend::Factors {
        src: BlendFactor::SrcAlpha,
        dst: BlendFactor::InvSrcAlpha,
    };
    material
}

const ATTRIBUTES: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x3, 3 => Float32x2, 5 => Float32x4];
const STRIDE: usize = 36;
pub(crate) const EFFECT_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: STRIDE as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &ATTRIBUTES,
};

pub(crate) enum EffectVertices<'a> {
    Quad(&'a [EffectVertex; 4]),
    Ground(&'a [EffectVertex; 10]),
    Trail(&'a [TrailVertex; 2]),
}

impl EffectVertices<'_> {
    pub(crate) fn count(&self) -> u32 {
        match self {
            Self::Quad(_) => 6,
            Self::Ground(_) => 24,
            Self::Trail(_) => 2,
        }
    }

    pub(crate) fn byte_len(&self) -> usize {
        self.count() as usize * STRIDE
    }

    pub(crate) fn encode(self, bytes: &mut Vec<u8>, colour_pipeline: ColourPipeline) {
        let mut push = |position: Vec3, uv: Vec2, colour: [u8; 4]| {
            bytes.extend(
                position
                    .to_array()
                    .into_iter()
                    .chain(uv.to_array())
                    .chain(colour_pipeline.decode_rgba8(colour))
                    .flat_map(f32::to_le_bytes),
            );
        };
        let mut push_vertex = |v: &EffectVertex| push(v.position, v.uv, v.colour);
        match self {
            Self::Quad([a, b, c, d]) => [a, c, b, a, d, c].into_iter().for_each(push_vertex),
            Self::Ground([centre, ring @ ..]) => {
                for (a, b) in ring.iter().zip(ring.iter().skip(1)) {
                    [centre, a, b].into_iter().for_each(&mut push_vertex);
                }
            }
            Self::Trail(vertices) => {
                for v in vertices {
                    push(v.position, Vec2::ZERO, v.colour);
                }
            }
        }
    }
}
