//! Character GPU skinning and submission through the classic scene passes.

mod cloak;
mod geometry;
pub mod shadow;
mod skin;

use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, OnceLock},
};

use cs_formats::character::plug::{MAX_TRAIL_STEPS, Plug};
use cs_formats::mesh::{
    AlphaSource, AlphaTest, Blend, BlendFactor, ColourOp, Pass, SecondStage, Texture2Mode, Texture2Uv,
};
use cs_profile::engine::entities::ShadowMaskFill;
use cs_world::animation::Pose;
use cs_world::character_runtime::lod::LodSelection;
use cs_world::character_runtime::plug::{TrailVertex, world_matrix_at};

use crate::ColourPipeline;
use crate::material::{Material, MaterialTexture, MaterialViews};
use crate::mesh::{MeshHandle, MeshProfileSettings, MeshVertexLayout, ProgressiveInstance};
use crate::passes::{ClassicFrame, Draw, DrawKind, DrawRange, IndexDraw};
use crate::shading::{Light, Mat4, Vec3, Vertex};
use crate::timing::FrameTimer;
use crate::{GpuDevice, RenderError, wgpu};

use geometry::Geometry;
use skin::{SkinWork, Skinner};

pub use cloak::{CloakDraw, CloakDressing};
pub use skin::GpuCharacterPart;

/// A failure while preparing or submitting character geometry.
#[derive(Debug, thiserror::Error)]
pub enum CharacterError {
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error("character geometry is invalid: {0}")]
    Geometry(&'static str),
    #[error("character geometry or joint palette exceeds GPU buffer or dispatch limits")]
    BufferSize,
    #[error("part requires {expected} joints but the pose supplies {actual}")]
    Palette { expected: usize, actual: usize },
    #[error("character part was uploaded to a different device")]
    Device,
    #[error("plug mesh index {0} is absent from the asset")]
    PlugMesh(usize),
    #[error("part material index {0} has no entry in the instance's texture views")]
    TextureViews(usize),
}

/// One part in the profile's slot order.
#[derive(Debug, Clone, Copy)]
pub struct PartDraw<'a> {
    pub part: &'a GpuCharacterPart,
    /// One set of views per authored material, in material index order.
    pub textures: &'a [MaterialViews],
    /// Replaces the second stage with a same-UV modulate overlay.
    pub overlay: Option<CharacterTexture<'a>>,
    /// The worn item's emissive this frame (ITM-087).
    pub emissive: Option<ItemEmissive>,
}

/// An emissive item's material change for one frame (ITM-087).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemEmissive {
    /// The emissive red, green and blue.
    pub factor: f32,
    /// Use `modulate2x` in place of `modulate` for the texture stage.
    pub brighten: bool,
}

impl ItemEmissive {
    /// Sets the emissive red, green and blue to the factor and its alpha to the diffuse alpha.
    pub fn apply(self, material: &mut Material) {
        let e = self.factor;
        material.emissive = [e, e, e, material.diffuse[3]];
        if self.brighten && material.colour_op == ColourOp::Modulate {
            material.colour_op = ColourOp::Modulate2x;
        }
    }
}

/// A runtime texture with its asset reference and selected GPU view.
#[derive(Debug, Clone, Copy)]
pub struct CharacterTexture<'a> {
    pub asset: &'a str,
    pub view: &'a MaterialTexture,
}

impl CharacterTexture<'_> {
    fn stage(self, mode: Texture2Mode) -> SecondStage {
        SecondStage {
            texture: self.asset.into(),
            mode,
            uv: Texture2Uv::Uv0,
        }
    }
}

/// Shared mesh handle and progressive detail state for one plug instance.
#[derive(Debug)]
pub struct PlugMesh {
    handle: MeshHandle,
    mesh: usize,
    progressive: Vec<Option<ProgressivePlug>>,
    shadow_progressive: Vec<Option<ProgressivePlug>>,
    /// The mesh's node transforms from the scene root, dequantisation included (MESH-004). CHR-031 applies the
    /// plug, joint and placement matrices to the positions after it.
    node: Mat4,
}

#[derive(Debug)]
struct ProgressivePlug {
    instance: ProgressiveInstance,
    snapshot: Option<Geometry>,
}

impl PlugMesh {
    /// Selects the plug's mesh in the glTF document. The handle may still be streaming.
    pub fn new(handle: MeshHandle, mesh: usize) -> Self {
        Self {
            handle,
            mesh,
            progressive: Vec::new(),
            shadow_progressive: Vec::new(),
            node: Mat4::IDENTITY,
        }
    }

    /// Sets the mesh's node matrix (MESH-004).
    pub fn with_node(mut self, node: Mat4) -> Self {
        self.node = node;
        self
    }

    /// CHR-031: the matrix that carries the mesh's accessor positions to world space, plug matrix × joint matrix ×
    /// placement applied after the mesh's node transforms (MESH-004). The drawer uses it for every plug draw.
    pub fn model(&self, plug: &Plug, joint: &Mat4, placement: &Mat4) -> Mat4 {
        Mat4::from_cols_array(&world_matrix_at(
            plug,
            &joint.to_cols_array(),
            &placement.to_cols_array(),
        )) * self.node
    }
}

/// One attachment in slot order. A cloak plug supplies its surface separately in [CloakDraw].
#[derive(Debug)]
pub struct PlugDraw<'a> {
    pub plug: &'a Plug,
    pub joint: usize,
    pub mesh: Option<&'a mut PlugMesh>,
    pub textures: &'a MaterialViews,
    /// Active strip from `cs_world::character_runtime::plug::trail_vertices`, or an empty slice.
    pub trail: &'a [TrailVertex],
    /// The hand item's emissive this frame (ITM-087).
    pub emissive: Option<ItemEmissive>,
}

/// One instance's draw state, after animation posing and draw LOD/visibility selection.
#[derive(Debug)]
pub struct CharacterState<'a, 'assets> {
    pub pose: &'a Pose,
    /// `None` for a culled character or when no draw LOD matches.
    pub lod: Option<LodSelection>,
    pub placement: Mat4,
    pub parts: &'a [PartDraw<'assets>],
    pub plugs: &'a mut [PlugDraw<'assets>],
    pub cloak: Option<CloakDraw<'assets>>,
    pub lights: &'a [Light],
    pub mesh_settings: MeshProfileSettings,
}

/// Shared skinning pipeline. Create one per device and reuse it across instances and frames.
#[derive(Debug)]
pub struct CharacterDrawer {
    colour_pipeline: ColourPipeline,
    gpu: GpuDevice,
    skinner: Skinner,
    shadow_pipeline: OnceLock<shadow::MaskPipeline>,
}

impl CharacterDrawer {
    /// Vertex layout for the [crate::passes::ClassicRenderer] receiving these draws.
    pub const VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = MeshVertexLayout::LAYOUT;

    pub fn new(gpu: &GpuDevice) -> Result<Self, CharacterError> {
        Self::with_colour_pipeline(gpu, ColourPipeline::Gamma)
    }

    pub fn with_colour_pipeline(
        gpu: &GpuDevice,
        colour_pipeline: ColourPipeline,
    ) -> Result<Self, CharacterError> {
        gpu.check_health()?;
        Ok(Self {
            colour_pipeline,
            gpu: gpu.clone(),
            skinner: Skinner::new(gpu)?,
            shadow_pipeline: OnceLock::new(),
        })
    }

    /// Uploads one joint palette, dispatches skinning for the selected part LOD, and prepares the
    /// runtime attachment geometry. The resulting snapshot owns its GPU buffers and can be
    /// submitted with other scene draws on the same device, in any instance order.
    pub fn prepare(&self, state: CharacterState<'_, '_>) -> Result<CharacterDraw, CharacterError> {
        self.prepare_timed(state, None)
    }

    /// Prepare character geometry and optionally timestamp its skinning compute pass.
    pub fn prepare_timed(
        &self,
        state: CharacterState<'_, '_>,
        timer: Option<&mut FrameTimer>,
    ) -> Result<CharacterDraw, CharacterError> {
        if state.lod.is_none() {
            return Ok(CharacterDraw::default());
        }
        let mut batch = CharacterBatch {
            drawer: self,
            cache: None,
            work: SkinWork::default(),
            pose_index: 0,
        };
        let draw = batch.prepare(state, None)?;
        batch.work.submit(&self.gpu, &self.skinner, timer)?;
        self.gpu.check_health()?;
        Ok(draw)
    }

    /// Records multiple characters' skinning in a single submission. Characters with the same
    /// bitwise palette can reuse the skinned geometry of shared parts, independently of placement
    /// and materials. Submit the batch before submitting any graphics that use its draws.
    pub fn batch(&self) -> CharacterBatch<'_> {
        CharacterBatch {
            drawer: self,
            cache: Some(SkinCache::default()),
            work: SkinWork::default(),
            pose_index: 0,
        }
    }

    fn prepare_attachments(
        &self,
        state: CharacterState<'_, '_>,
        lod: LodSelection,
        draws: &mut Vec<PrimitiveDraw>,
        lights: &Arc<[Light]>,
        shadow: Option<ShadowMaskFill>,
    ) -> Result<(), CharacterError> {
        let gpu = &self.gpu;
        let joints = state.pose.joint_matrices();
        for input in state.plugs {
            let Some(joint) = joints.get(input.joint) else {
                continue;
            };
            if input.plug.cloak.is_none()
                && let Some(mesh) = input.mesh.as_deref_mut()
            {
                let model = mesh.model(input.plug, joint, &state.placement);
                let opaque = (shadow.is_none() && input.plug.material.pass() == Pass::Opaque)
                    .then_some(state.mesh_settings);
                let mut material = input.plug.material.clone();
                if let Some(emissive) = input.emissive {
                    emissive.apply(&mut material);
                }
                mesh.prepare(gpu, lod.value, opaque, shadow, |geometry, centre| {
                    draws.push(PrimitiveDraw {
                        geometry,
                        shadow_corners: None,
                        material: material.clone(),
                        base_op: None,
                        textures: input.textures.clone(),
                        model,
                        sort_position: model.transform_point3(centre),
                        lights: lights.clone(),
                        kind: DrawKind::Character,
                    });
                })?;
            }
            if shadow.is_none()
                && let Some(trail) = trail(gpu, input.trail, state.placement, self.colour_pipeline)?
            {
                draws.push(trail);
            }
        }
        if let Some(cloak) = state.cloak
            && let Some(joint) = joints.get(cloak.joint)
        {
            let model = world_matrix_at(
                cloak.plug,
                &joint.to_cols_array(),
                &state.placement.to_cols_array(),
            );
            cloak.prepare(gpu, lod.index, Mat4::from_cols_array(&model), draws, shadow)?;
        }
        Ok(())
    }
}

/// Frame-local skinning work and snapshots recorded by a [CharacterDrawer].
#[derive(Debug)]
#[must_use = "submit the batch before using its prepared draws"]
pub struct CharacterBatch<'a> {
    drawer: &'a CharacterDrawer,
    cache: Option<SkinCache>,
    work: SkinWork,
    pose_index: usize,
}

#[derive(Debug, Default)]
struct SkinCache {
    matrices: Vec<Mat4>,
    geometry: HashMap<wgpu::Buffer, Geometry>,
}

impl SkinCache {
    fn select_palette(&mut self, matrices: &[Mat4]) -> bool {
        if self.matrices.len() != matrices.len()
            || !self
                .matrices
                .iter()
                .zip(matrices)
                .all(|(a, b)| a.to_cols_array().map(f32::to_bits) == b.to_cols_array().map(f32::to_bits))
        {
            self.matrices.clear();
            self.matrices.extend_from_slice(matrices);
            self.geometry.clear();
            return true;
        }
        false
    }
}

impl CharacterBatch<'_> {
    /// Prepares one instance and records any needed skinning in the batch. Discard the
    /// batch and its draws if preparation fails.
    pub fn prepare(
        &mut self,
        state: CharacterState<'_, '_>,
        timer: Option<&mut FrameTimer>,
    ) -> Result<CharacterDraw, CharacterError> {
        self.prepare_geometry(state, timer, None)
    }

    /// Records posed parts and plugs for the mask, using the supplied shadow LOD.
    pub fn prepare_silhouette(
        &mut self,
        state: CharacterState<'_, '_>,
        fill: ShadowMaskFill,
    ) -> Result<CharacterDraw, CharacterError> {
        self.prepare_geometry(state, None, Some(fill))
    }

    fn prepare_geometry(
        &mut self,
        state: CharacterState<'_, '_>,
        timer: Option<&mut FrameTimer>,
        shadow: Option<ShadowMaskFill>,
    ) -> Result<CharacterDraw, CharacterError> {
        let Some(lod) = state.lod else {
            return Ok(CharacterDraw::default());
        };
        let gpu = &self.drawer.gpu;
        gpu.check_health()?;
        let lights = Arc::from(state.lights);
        let mut draws = self.skin_parts(&state, lod.index, timer, &lights)?;
        let skinned_count = draws.len();
        self.drawer
            .prepare_attachments(state, lod, &mut draws, &lights, shadow)?;
        Ok(CharacterDraw {
            draws,
            skinned_count,
            opacity: None,
        })
    }

    /// Enqueues all recorded skinning before the prepared draws can be rendered.
    pub fn submit(self) -> Result<(), CharacterError> {
        let gpu = &self.drawer.gpu;
        self.work.submit(gpu, &self.drawer.skinner, None)?;
        Ok(gpu.check_health()?)
    }

    fn skin_parts(
        &mut self,
        state: &CharacterState<'_, '_>,
        lod: usize,
        mut timer: Option<&mut FrameTimer>,
        lights: &Arc<[Light]>,
    ) -> Result<Vec<PrimitiveDraw>, CharacterError> {
        let mut draws = Vec::with_capacity(state.parts.len());
        if state.parts.is_empty() {
            return Ok(draws);
        }
        let gpu = &self.drawer.gpu;
        let matrices = state.pose.skin_matrices();
        if self
            .cache
            .as_mut()
            .is_none_or(|cache| cache.select_palette(matrices))
        {
            self.pose_index += 1;
        }
        let mut geometry_cache = self.cache.as_mut().map(|cache| &mut cache.geometry);
        for input in state.parts {
            if input.part.device != *gpu.device() {
                return Err(CharacterError::Device);
            }
            for primitive in input.part.primitives(lod, matrices)? {
                let Some(material) = input.part.materials().get(primitive.material) else {
                    return Err(CharacterError::Geometry("part material index out of range"));
                };
                let mut material = material.clone();
                let mut textures = input
                    .textures
                    .get(primitive.material)
                    .ok_or(CharacterError::TextureViews(primitive.material))?
                    .clone();
                if let Some(overlay) = input.overlay {
                    material.texture2 = Some(overlay.stage(Texture2Mode::Modulate));
                    textures.second = Some(overlay.view.clone());
                }
                if let Some(emissive) = input.emissive {
                    emissive.apply(&mut material);
                }
                let geometry = if let Some(geometry) = geometry_cache
                    .as_ref()
                    .and_then(|cache| cache.get(&primitive.source))
                {
                    geometry.clone()
                } else {
                    let geometry = self
                        .work
                        .queue(gpu, primitive, self.pose_index, matrices, &mut timer)?;
                    if let Some(cache) = &mut geometry_cache {
                        cache.insert(primitive.source.clone(), geometry.clone());
                    }
                    geometry
                };
                draws.push(PrimitiveDraw {
                    geometry,
                    shadow_corners: Some(primitive.shadow_corners),
                    material,
                    base_op: None,
                    textures,
                    model: state.placement,
                    sort_position: state.placement.transform_point3(primitive.centre),
                    lights: lights.clone(),
                    kind: DrawKind::Character,
                });
            }
        }
        Ok(draws)
    }
}

impl PlugMesh {
    fn prepare(
        &mut self,
        gpu: &GpuDevice,
        lod_value: f32,
        opaque: Option<MeshProfileSettings>,
        shadow: Option<ShadowMaskFill>,
        mut emit: impl FnMut(Geometry, Vec3),
    ) -> Result<(), CharacterError> {
        let Some(asset) = self.handle.asset() else {
            return Ok(());
        };
        let mesh = asset
            .meshes
            .get(self.mesh)
            .ok_or(CharacterError::PlugMesh(self.mesh))?;
        let point_shadow = shadow == Some(ShadowMaskFill::Vertices);
        let use_current = point_shadow && !self.progressive.is_empty();
        let progressive = if shadow == Some(ShadowMaskFill::Triangles) {
            &mut self.shadow_progressive
        } else {
            &mut self.progressive
        };
        if progressive.is_empty() {
            progressive.extend(mesh.primitives.iter().enumerate().map(|(index, _)| {
                ProgressiveInstance::new(&self.handle, self.mesh, index).map(|instance| ProgressivePlug {
                    instance,
                    snapshot: None,
                })
            }));
        }
        let mut encoder = None;
        for (primitive, progressive) in mesh.primitives.iter().zip(progressive) {
            let geometry = if let Some(progressive) = progressive {
                let instance = &mut progressive.instance;
                if point_shadow {
                    if !use_current {
                        instance.set_distance(lod_value);
                        instance.update(gpu.queue());
                    }
                    if let Some(draw) = instance.draw() {
                        emit(Geometry::from_mesh(&draw), primitive.bounds.center().into());
                    }
                    continue;
                }
                let cursor = instance.state().cursor();
                instance.set_distance(lod_value);
                if instance.update(gpu.queue()) != 0 || instance.state().cursor() != cursor {
                    progressive.snapshot = None;
                }
                let draw = if let Some(settings) = opaque {
                    instance.opaque_draw(settings)
                } else {
                    instance.draw()
                };
                let Some(draw) = draw else { continue };
                progressive
                    .snapshot
                    .get_or_insert_with(|| Geometry::snapshot(gpu, &mut encoder, &draw))
                    .clone()
            } else {
                Geometry::from_mesh(&primitive.draw())
            };
            emit(geometry, primitive.bounds.center().into());
        }
        // Finish every new snapshot before a later update can write to its source indices.
        if let Some(encoder) = encoder {
            gpu.queue().submit([encoder.finish()]);
        }
        Ok(())
    }
}

/// Prepared geometry for one instance and one pose. Keep it alive while submitting a classic frame.
#[derive(Debug, Default)]
pub struct CharacterDraw {
    draws: Vec<PrimitiveDraw>,
    skinned_count: usize,
    opacity: Option<f32>,
}

impl CharacterDraw {
    /// Use ANI-051 blending for this instance's parts and attachments.
    ///
    /// Only the blend and the alpha factor change (Q-1572): depth test and depth writes stay as
    /// authored, and the draws keep ANI-050's slot order, so a surface behind a part drawn earlier
    /// in the same character stays hidden at any opacity (a body part inside a long robe). Draws
    /// that never write depth (trails, effect attachments) keep their own depth states.
    pub fn set_opacity(&mut self, opacity: f32) {
        if opacity < 1.0 {
            self.opacity = Some(opacity);
            for draw in &mut self.draws {
                fade_material(draw.kind, &mut draw.material);
            }
        }
    }

    /// Whether the selected LOD contains any drawable surfaces.
    pub fn has_geometry(&self) -> bool {
        self.draws.iter().any(|draw| {
            matches!(draw.kind, DrawKind::Character)
                && draw.geometry.vertex_count >= 3
                && draw
                    .geometry
                    .indices()
                    .is_none_or(|indices| indices.range.len() >= 3)
        })
    }

    /// Selected part vertex buffer ranges in draw order, using [CharacterDrawer::VERTEX_LAYOUT].
    /// Each entry becomes available after submitting the skinning batch. Multiple parts can share
    /// a buffer. The ranges can be copied independently for off-screen verification.
    pub fn skinned_vertices(&self) -> impl ExactSizeIterator<Item = Option<(&wgpu::Buffer, Range<u64>)>> {
        self.draws
            .iter()
            .take(self.skinned_count)
            .map(|draw| draw.geometry.vertex_buffer())
    }

    /// Queues each primitive in the classic frame using its authored pass and draw order.
    pub fn submit<'a>(&'a self, frame: &mut ClassicFrame<'a>) -> Result<(), CharacterError> {
        for draw in &self.draws {
            let (vertices, bytes) = draw.geometry.vertex_buffer().ok_or(CharacterError::Geometry(
                "submit character skinning before drawing",
            ))?;
            if bytes.is_empty() {
                continue;
            }
            let range = draw.geometry.indices().map_or(
                DrawRange::Vertices(0..draw.geometry.vertex_count),
                |indices| {
                    DrawRange::Indices(IndexDraw {
                        buffer: indices.buffer.slice(..),
                        format: indices.format,
                        range: indices.range,
                        base_vertex: 0,
                    })
                },
            );
            frame.submit_character_opacity(
                Draw {
                    vertices: vertices.slice(bytes),
                    range,
                    material: &draw.material,
                    textures: &draw.textures,
                    model: draw.model,
                    sort_position: draw.sort_position,
                    lights: &draw.lights,
                    kind: draw.kind,
                },
                draw.base_op,
                self.opacity,
            )?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct PrimitiveDraw {
    geometry: Geometry,
    // Parts splat leading triangle corners. Plugs splat their active vertices.
    shadow_corners: Option<u32>,
    material: Material,
    base_op: Option<Texture2Mode>,
    textures: MaterialViews,
    model: Mat4,
    sort_position: Vec3,
    lights: Arc<[Light]>,
    kind: DrawKind,
}

fn trail(
    gpu: &GpuDevice,
    strip: &[TrailVertex],
    model: Mat4,
    colour_pipeline: ColourPipeline,
) -> Result<Option<PrimitiveDraw>, CharacterError> {
    if strip.len() < 4 {
        return Ok(None);
    }
    if !strip.len().is_multiple_of(2) || strip.len() > 2 * MAX_TRAIL_STEPS as usize {
        return Err(CharacterError::Geometry("invalid weapon trail strip length"));
    }
    let centre = strip.first().zip(strip.get(1)).map_or(Vec3::ZERO, |(a, b)| {
        (Vec3::from(a.position) + Vec3::from(b.position)) * 0.5
    });
    let indices: Vec<_> = (0..(strip.len() as u32 / 2 - 1))
        .flat_map(|step| {
            let a = 2 * step;
            [a, a + 1, a + 2, a + 1, a + 3, a + 2]
        })
        .collect();
    let vertices = strip.iter().map(|vertex| trail_vertex(vertex, colour_pipeline));
    Ok(Some(PrimitiveDraw {
        geometry: Geometry::upload(gpu, vertices, &indices)?,
        shadow_corners: None,
        material: trail_material(),
        base_op: None,
        textures: MaterialViews::default(),
        model,
        sort_position: model.transform_point3(centre),
        lights: Arc::default(),
        kind: DrawKind::Trail,
    }))
}

fn trail_material() -> Material {
    let mut material = Material::default();
    material.lit = false;
    material.fog = false;
    material.colour_op = ColourOp::Diffuse;
    material.alpha_source = AlphaSource::Vertex;
    material.alpha_test = Some(AlphaTest::Disabled);
    material.blend = Blend::Factors {
        src: BlendFactor::SrcColour,
        dst: BlendFactor::One,
    };
    material.depth_write = false;
    material.two_sided = true;
    material
}

/// ANI-051 (Q-1572): a semi-transparent part or plug changes only its blend (the alpha factor
/// comes from the instance opacity); depth test, depth writes and slot order stay as authored.
/// Draws that never write depth (trails, effect attachments) keep their own states.
fn fade_material(kind: DrawKind, material: &mut Material) {
    if matches!(kind, DrawKind::Character) {
        material.blend = Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha,
        };
    }
}

fn trail_vertex(vertex: &TrailVertex, colour_pipeline: ColourPipeline) -> Vertex {
    Vertex {
        position: vertex.position,
        colour: colour_pipeline.decode_rgba8(vertex.colour),
        ..Vertex::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ANI-051 (Q-1572): fading changes only a part's blend; a trail keeps its own states.
    #[test]
    fn ani_051_a_fading_part_keeps_its_depth_states_and_a_trail_keeps_its_own() {
        let mut part = Material::default();
        assert!(part.depth_write && part.depth_test);
        fade_material(DrawKind::Character, &mut part);
        assert!(part.depth_write, "a part keeps depth writes");
        assert!(part.depth_test, "a part keeps its depth test");
        assert_eq!(
            part.blend,
            Blend::Factors {
                src: BlendFactor::SrcAlpha,
                dst: BlendFactor::InvSrcAlpha,
            }
        );
        let mut trail = trail_material();
        fade_material(DrawKind::Trail, &mut trail);
        assert_eq!(trail, trail_material(), "a trail keeps its own states");
        assert!(!trail.depth_write);
    }

    // ITM-087: an emissive item sets emissive r, g, b to the factor and alpha to the diffuse alpha;
    // brighten turns a modulate stage into modulate2x and leaves other operations.
    #[test]
    fn itm_087_item_emissive_sets_emissive_and_brightens_modulate_only() {
        let mut material = Material::default();
        material.diffuse = [0.2, 0.3, 0.4, 0.6];
        let mut lit = material.clone();
        ItemEmissive {
            factor: 0.25,
            brighten: false,
        }
        .apply(&mut lit);
        assert_eq!(lit.emissive, [0.25, 0.25, 0.25, 0.6]);
        assert_eq!(lit.colour_op, ColourOp::Modulate);
        let mut bright = material.clone();
        ItemEmissive {
            factor: 1.0,
            brighten: true,
        }
        .apply(&mut bright);
        assert_eq!(bright.emissive, [1.0, 1.0, 1.0, 0.6]);
        assert_eq!(bright.colour_op, ColourOp::Modulate2x);
        let mut added = material;
        added.colour_op = ColourOp::Add;
        ItemEmissive {
            factor: 1.0,
            brighten: true,
        }
        .apply(&mut added);
        assert_eq!(added.colour_op, ColourOp::Add);
    }

    #[test]
    fn trail_vertices_decode_rgb_and_keep_authored_alpha() {
        let vertex = TrailVertex {
            position: [1.0, 2.0, 3.0],
            colour: [128, 0, 255, 64],
        };
        let gamma = trail_vertex(&vertex, ColourPipeline::Gamma);
        let linear = trail_vertex(&vertex, ColourPipeline::Linear);
        let alpha = 64.0 / 255.0;
        assert_eq!(gamma.colour, [128.0 / 255.0, 0.0, 1.0, alpha]);
        assert!((linear.colour[0] - 0.215_860_53).abs() < 1e-7);
        assert_eq!(linear.colour[1..], [0.0, 1.0, alpha]);
        assert_eq!(linear.position, vertex.position);
    }
}
