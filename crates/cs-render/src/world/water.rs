//! River and pond drawing from the animated TER-040 grids (WRN-040–043).

use cs_formats::mesh::{Address, AlphaTest, Blend, BlendFactor, Filter, MipFilter};
use cs_formats::terrain::{WaterBody, WaterKind};
pub use cs_profile::engine::terrain_render::MissingCaustics;
use cs_world::water::{Water, WaterSettings};
use wgpu::util::DeviceExt as _;

use super::terrain::{WorldView, texture_view};
use crate::material::{Material, MaterialViews};
use crate::passes::{ClassicFrame, Draw, DrawKind, DrawRange, IndexDraw, WorldDraw};
use crate::shading::{Light, Mat4, Vec3, Vertex};
use crate::{
    ColourPipeline, GpuDevice, RenderError, TextureCache, TextureHandle, TextureSequenceHandle, wgpu,
};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WaterDrawError {
    #[error(transparent)]
    Water(#[from] cs_world::water::Error),
    #[error(transparent)]
    AssetId(#[from] cs_pack_core::AssetIdError),
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error("water mesh exceeds the GPU buffer size limit")]
    BufferSize,
}

#[derive(Debug)]
pub struct WaterDraw {
    water: Water,
    bodies: Vec<GpuBody>,
    caustic_seconds: f64,
    river_material: Material,
    pond_material: Material,
}

#[derive(Debug)]
struct GpuBody {
    surface: TextureHandle,
    caustics: Option<TextureSequenceHandle>,
    indices: wgpu::Buffer,
    index_count: u32,
    colours: Vec<[f32; 4]>,
    frame: Option<BodyFrame>,
}

#[derive(Debug)]
struct BodyFrame {
    vertices: wgpu::Buffer,
    textures: MaterialViews,
}

impl WaterDraw {
    /// Create a zone's water state and static index buffers. The initial view supplies
    /// the visibility predicate for the optional visibility-dependent pond warm-up.
    pub fn new(
        gpu: &GpuDevice,
        textures: &mut TextureCache,
        bodies: Vec<WaterBody>,
        settings: WaterSettings,
        view: WorldView,
    ) -> Result<Self, WaterDrawError> {
        let max_buffer = gpu.device().limits().max_buffer_size;
        for body in &bodies {
            let triangles =
                2 * u64::from(body.columns.saturating_sub(1)) * u64::from(body.rows.saturating_sub(1));
            let index_count = triangles * 3;
            if body.vertices.len() as u64 * Vertex::LAYOUT.array_stride > max_buffer
                || index_count > u64::from(u32::MAX)
                || index_count * 4 > max_buffer
            {
                return Err(WaterDrawError::BufferSize);
            }
        }
        let water = Water::new(bodies, settings, |_, bounds| view.visible(bounds))?;
        let colour_pipeline = textures.config().color_pipeline;
        let bodies = water
            .bodies()
            .map(|body| -> Result<_, WaterDrawError> {
                let surface = textures.load(body.texture.parse()?);
                let caustics = if body.kind == WaterKind::River {
                    Some(textures.load_sequence(body.caustics.parse()?))
                } else {
                    None
                };
                let bytes: Vec<u8> = body.triangles().flatten().flat_map(u32::to_le_bytes).collect();
                let indices = gpu
                    .device()
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("water body indices"),
                        contents: &bytes,
                        usage: wgpu::BufferUsages::INDEX,
                    });
                Ok(GpuBody {
                    surface,
                    caustics,
                    indices,
                    index_count: (bytes.len() / 4) as u32,
                    colours: body
                        .vertices
                        .iter()
                        .map(|vertex| water_colour(vertex.colour, colour_pipeline))
                        .collect(),
                    frame: None,
                })
            })
            .collect::<Result<_, _>>()?;
        gpu.check_health()?;

        let river_material = water_material(WaterKind::River);
        let pond_material = water_material(WaterKind::Pond);
        Ok(Self {
            water,
            bodies,
            caustic_seconds: 0.0,
            river_material,
            pond_material,
        })
    }

    pub fn water(&self) -> &Water {
        &self.water
    }

    /// Advance and upload only visible bodies. A river whose selected caustic frame
    /// is loading follows the same policy as one whose frame failed to load.
    pub fn prepare(
        &mut self,
        gpu: &GpuDevice,
        view: WorldView,
        elapsed_seconds: f64,
        missing: MissingCaustics,
    ) -> Result<(), WaterDrawError> {
        let visible: Vec<_> = self
            .water
            .bodies()
            .map(|body| view.visible(&body.bounds))
            .collect();
        self.water.advance(elapsed_seconds, |index, _| {
            visible.get(index).copied().unwrap_or(false)
        })?;
        // The texture cache owns the parsed sequence. Keep its playback clock in step
        // with the simulation's shared clock, including when every river is hidden.
        self.caustic_seconds += elapsed_seconds;
        for ((body, gpu_body), visible) in self.water.bodies().zip(&mut self.bodies).zip(visible) {
            gpu_body.frame = None;
            if !visible {
                continue;
            }
            let surface = texture_view(&gpu_body.surface);
            let caustic = gpu_body
                .caustics
                .as_ref()
                .and_then(|sequence| sequence.frame_at(self.caustic_seconds))
                .filter(TextureHandle::is_ready)
                .and_then(|frame| texture_view(&frame));
            if body.kind == WaterKind::River && caustic.is_none() && missing == MissingCaustics::Skip {
                continue;
            }
            let textures = if body.kind == WaterKind::River {
                MaterialViews {
                    first: caustic,
                    second: surface,
                }
            } else {
                MaterialViews {
                    first: surface,
                    second: None,
                }
            };
            let bytes: Vec<u8> = body
                .vertices
                .iter()
                .zip(&gpu_body.colours)
                .flat_map(|(vertex, &colour)| {
                    Vertex {
                        position: vertex.position,
                        normal: [0.0, 1.0, 0.0],
                        uv0: vertex.uv,
                        colour,
                        ..Vertex::default()
                    }
                    .to_bytes()
                })
                .collect();
            let vertices = gpu
                .device()
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("animated water vertices"),
                    contents: &bytes,
                    usage: wgpu::BufferUsages::VERTEX,
                });
            gpu_body.frame = Some(BodyFrame { vertices, textures });
        }
        gpu.check_health()?;
        Ok(())
    }

    /// Visits the prepared water surface using its current simulated heights.
    pub fn for_each_triangle(&self, mut emit: impl FnMut([Vec3; 3])) {
        for (body, gpu_body) in self.water.bodies().zip(&self.bodies) {
            if gpu_body.frame.is_some() {
                for triangle in body.triangles() {
                    super::debug::indexed_triangle(
                        triangle.map(|i| i as usize),
                        |i| body.vertices.get(i).map(|vertex| vertex.position.into()),
                        &mut emit,
                    );
                }
            }
        }
    }

    pub fn submit<'a>(&'a self, frame: &mut ClassicFrame<'a>, lights: &[Light]) -> Result<(), RenderError> {
        for (body, gpu_body) in self.water.bodies().zip(&self.bodies) {
            let Some(prepared) = &gpu_body.frame else { continue };
            let (material, mode) = match body.kind {
                WaterKind::River => (&self.river_material, WorldDraw::River),
                WaterKind::Pond => (&self.pond_material, WorldDraw::Pond),
            };
            frame.submit_world(
                Draw {
                    vertices: prepared.vertices.slice(..),
                    range: DrawRange::Indices(IndexDraw {
                        buffer: gpu_body.indices.slice(..),
                        format: wgpu::IndexFormat::Uint32,
                        range: 0..gpu_body.index_count,
                        base_vertex: 0,
                    }),
                    material,
                    textures: &prepared.textures,
                    model: Mat4::IDENTITY,
                    sort_position: Vec3::from_array(body.bounds.centre),
                    lights,
                    kind: DrawKind::Shape,
                },
                mode,
            )?;
        }
        Ok(())
    }
}

fn water_colour(argb: u32, colour_pipeline: ColourPipeline) -> [f32; 4] {
    let [a, r, g, b] = argb.to_be_bytes();
    colour_pipeline.decode_rgba8([r, g, b, a])
}

fn water_material(kind: WaterKind) -> Material {
    let mut material = Material::default();
    material.ambient = [0.5, 0.5, 0.5, 1.0];
    material.specular = [0.0, 0.0, 0.0, 1.0];
    material.emissive = [0.0, 0.0, 0.0, 1.0];
    // WRN-040 culls back-facing TER-041 triangles, including folds in the grid.
    material.two_sided = false;
    material.filter = Some(Filter::Linear);
    material.mip_filter = Some(MipFilter::None);
    material.address = Some(Address::Wrap);
    material.alpha_test = Some(AlphaTest::Disabled);
    material.blend = Blend::Factors {
        src: BlendFactor::SrcAlpha,
        dst: BlendFactor::InvSrcAlpha,
    };
    material.depth_write = kind == WaterKind::River;
    material
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_uses_authored_half_ambient_and_decodes_vertex_rgb_only() {
        for kind in [WaterKind::River, WaterKind::Pond] {
            let material = water_material(kind);
            assert!(material.lit && material.fog);
            assert!(!material.two_sided);
            assert_eq!(material.depth_write, kind == WaterKind::River);
            assert_eq!(material.ambient, [0.5, 0.5, 0.5, 1.0]);
            let ambient = ColourPipeline::Linear.decode_rgba(material.ambient);
            assert!(
                ambient[..3]
                    .iter()
                    .all(|value| (value - 0.214_041_14).abs() < 1e-7)
            );
        }
        let argb = u32::from_be_bytes([64, 128, 0, 255]);
        let alpha = 64.0 / 255.0;
        assert_eq!(
            water_colour(argb, ColourPipeline::Gamma),
            [128.0 / 255.0, 0.0, 1.0, alpha]
        );
        let linear = water_colour(argb, ColourPipeline::Linear);
        assert!((linear[0] - 0.215_860_53).abs() < 1e-7);
        assert_eq!(linear[1..], [0.0, 1.0, alpha]);
    }
}
