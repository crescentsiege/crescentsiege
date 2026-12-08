//! Effect queues, frame geometry uploads and the sorted-pass admission budget.

use cs_formats::mesh::Pass;
use wgpu::util::DeviceExt as _;

use super::{
    ClassicFrame, Draw, DrawData, DrawMode, DrawOptions, DrawRange, Geometry, IndexDraw, PassSettings,
    PreparedDraw, ScenePass,
};
use crate::effects::{EffectVertices, EmptyFrame, MeshStyle};
use crate::material::{Material, MaterialViews};

use super::categories::WorldCategory;
use crate::{ColourPipeline, MeshDraw, RenderError, wgpu};
use glam::Mat4;

// Keep individual buffers well within the device limits even at the maximum profile budget.
const VERTEX_PAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FrameStats {
    pub draw_calls: usize,
    pub triangles: usize,
    pub characters_by_lod: [usize; 4],
    /// Total primitives refused by this frame's sorted passes (ENG-121, FXR-073).
    pub sorted_primitives_dropped: usize,
}

#[derive(Debug, Default)]
pub(super) struct EffectQueue<'a> {
    pub object_pass: bool,
    pub sorted: Vec<PreparedDraw<'a>>,
    pub trails: Vec<PreparedDraw<'a>>,
    full_pages: Vec<Vec<u8>>,
    vertex_page: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum EffectLayout {
    Triangles,
    Lines,
    Mesh,
}

#[derive(Clone, Copy)]
pub(super) struct EffectGeometry {
    pub layout: EffectLayout,
    pub mesh_style: Option<MeshStyle>,
}

#[derive(Clone, Copy)]
enum EffectStage {
    Object,
    Opaque,
    Separate,
    Shared,
    Trails,
}

impl EffectQueue<'_> {
    fn append<'a>(&mut self, vertices: EffectVertices<'_>, colour_pipeline: ColourPipeline) -> Geometry<'a> {
        if self.vertex_page.len() + vertices.byte_len() > VERTEX_PAGE_BYTES {
            self.full_pages.push(std::mem::take(&mut self.vertex_page));
        }
        let count = vertices.count();
        let page = self.full_pages.len();
        let start = self.vertex_page.len() as u64;
        vertices.encode(&mut self.vertex_page, colour_pipeline);
        let bytes = start..self.vertex_page.len() as u64;
        Geometry::Effect { page, bytes, count }
    }

    pub(super) fn upload_vertices(&self, device: &wgpu::Device) -> Vec<wgpu::Buffer> {
        self.full_pages
            .iter()
            .chain(std::iter::once(&self.vertex_page).filter(|page| !page.is_empty()))
            .map(|contents| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("classic effect vertices"),
                    contents,
                    usage: wgpu::BufferUsages::VERTEX,
                })
            })
            .collect()
    }

    pub(super) fn trail_stage(settings: PassSettings) -> ScenePass {
        if settings.shared_transparent_effects {
            settings
                .order()
                .filter(|stage| matches!(stage, ScenePass::Effects | ScenePass::Transparent))
                .last()
                .unwrap_or(ScenePass::Effects)
        } else {
            ScenePass::Effects
        }
    }
}

impl FrameStats {
    pub(super) fn record_character(&mut self, lod: usize, before: usize) {
        if self.triangles > before
            && let Some(count) = self.characters_by_lod.get_mut(lod)
        {
            *count += 1;
        }
    }
}

impl<'a> ClassicFrame<'a> {
    pub(crate) fn empty_effect_frame(&self) -> EmptyFrame {
        self.settings.empty_frame
    }

    pub(super) fn accept_sorted(&mut self, count: usize) -> bool {
        if count < self.settings.primitive_budget {
            return true;
        }
        let dropped = &mut self.stats.sorted_primitives_dropped;
        *dropped = dropped.saturating_add(1);
        false
    }

    fn accept_effect(&mut self, material: &Material) -> Option<EffectStage> {
        if material.pass() == Pass::Opaque {
            return Some(if self.effects.object_pass {
                EffectStage::Object
            } else {
                EffectStage::Opaque
            });
        }
        let (stage, count) = if self.settings.shared_transparent_effects {
            (
                EffectStage::Shared,
                self.stage_draws(ScenePass::Transparent).len(),
            )
        } else {
            (EffectStage::Separate, self.effects.sorted.len())
        };
        self.accept_sorted(count).then_some(stage)
    }

    fn push_effect(&mut self, stage: EffectStage, draw: PreparedDraw<'a>) {
        match stage {
            EffectStage::Object => self.stage_draws(ScenePass::Shapes).push(draw),
            EffectStage::Opaque => self.stage_draws(ScenePass::Effects).push(draw),
            EffectStage::Shared => self.stage_draws(ScenePass::Transparent).push(draw),
            EffectStage::Separate => self.effects.sorted.push(draw),
            EffectStage::Trails => self.effects.trails.push(draw),
        }
    }

    pub(super) fn submit_effect_draw(
        &mut self,
        draw: Draw<'a, '_>,
        distance: f32,
        options: DrawOptions,
    ) -> Result<(), RenderError> {
        if let Some(stage) = self.accept_effect(draw.material) {
            let prepared = self.prepare_external(draw, distance, options)?;
            self.push_effect(stage, prepared);
        }
        Ok(())
    }

    pub(crate) fn submit_effect_vertices(
        &mut self,
        vertices: EffectVertices<'_>,
        material: &Material,
        textures: &MaterialViews,
        distance: f32,
    ) -> Result<(), RenderError> {
        let line = matches!(vertices, EffectVertices::Trail(_));
        let stage = if line {
            Some(EffectStage::Trails)
        } else {
            self.accept_effect(material)
        };
        if let Some(stage) = stage {
            let geometry = self
                .effects
                .append(vertices, self.renderer.options.color_pipeline);
            let data = DrawData {
                material,
                textures,
                model: Mat4::IDENTITY,
                lights: &[],
            };
            let mode = DrawMode::Effect(EffectGeometry {
                layout: if line {
                    EffectLayout::Lines
                } else {
                    EffectLayout::Triangles
                },
                mesh_style: None,
            });
            let prepared = self.prepare_draw(
                geometry,
                data,
                distance,
                DrawOptions {
                    mode,
                    category: WorldCategory::Effect,
                    ..Default::default()
                },
            )?;
            self.push_effect(stage, prepared);
        }
        Ok(())
    }

    pub(crate) fn submit_effect_mesh(
        &mut self,
        mesh: MeshDraw<'a>,
        model: Mat4,
        mesh_style: Option<MeshStyle>,
        material: &Material,
        textures: &MaterialViews,
        distance: f32,
    ) -> Result<(), RenderError> {
        let Some(stage) = self.accept_effect(material) else {
            return Ok(());
        };
        let range = mesh
            .indices
            .map_or(DrawRange::Vertices(mesh.vertices), |indices| {
                DrawRange::Indices(IndexDraw {
                    buffer: indices.buffer.slice(..),
                    format: indices.format,
                    range: indices.range,
                    base_vertex: 0,
                })
            });
        let geometry = Geometry::External(mesh.vertex_buffer.slice(..), range);
        let data = DrawData {
            material,
            textures,
            model,
            lights: &[],
        };
        let mode = DrawMode::Effect(EffectGeometry {
            layout: EffectLayout::Mesh,
            mesh_style,
        });
        let prepared = self.prepare_draw(
            geometry,
            data,
            distance,
            DrawOptions {
                mode,
                category: WorldCategory::Effect,
                ..Default::default()
            },
        )?;
        self.push_effect(stage, prepared);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::FrameStats;

    #[test]
    fn t_eng_16_counts_one_character_per_lod_with_admitted_geometry() {
        let mut stats = FrameStats {
            triangles: 3,
            ..FrameStats::default()
        };
        stats.record_character(0, 0); // Three draws from one outfit.
        stats.record_character(1, 3); // All geometry refused.
        stats.triangles += 1;
        stats.record_character(2, 3);
        stats.triangles += 2;
        stats.record_character(2, 4);
        stats.triangles += 1;
        stats.record_character(3, 6);
        stats.record_character(4, 6); // Outside the four character LODs.
        assert_eq!(stats.characters_by_lod, [1, 0, 2, 1]);
    }
}
