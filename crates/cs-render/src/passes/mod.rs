//! Submission and ordered recording of a classic scene (REN-030–032).

pub mod categories;
mod effect_queue;
mod gpu;
#[path = "../world/objects/effect_pass.rs"]
mod object_effect_pass;
mod target;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use cs_formats::mesh::{Filter, Pass, SortGroup, Texture2Mode};
use cs_profile::engine::effects::TRANSPARENT_MAX;
use cs_profile::engine::render::{MIDDLE_NAMES, PASS_ORDER, SHARED_TRANSPARENT};
use cs_profile::{Profile, ProfileValue};
use cs_world::effects::EffectSettings;

use crate::effects::EmptyFrame;
use crate::material::{Material, MaterialDefaults, MaterialViews};
use crate::shading::{Light, Mat4, Scene, Vec3, Vertex};
use crate::timing::{ClassicQueries, FrameTimer};
use crate::{GpuDevice, RenderError, RenderOptions, wgpu};

use gpu::{CachedMaterial, DrawState, MaterialBindings, MaterialKey, PackedLights, SamplerKey, UNIFORM_SIZE};

use categories::WorldCategory;
use effect_queue::EffectQueue;
pub use effect_queue::FrameStats;
pub use target::{ClassicTarget, PreparedScene};

/// Depth format for classic draws, including caller-owned render passes.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth24Plus;

/// Stages that callers can populate when recording a scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenePass {
    Sky,
    Terrain,
    Shapes,
    Characters,
    Water,
    Transparent,
    Effects,
    Weather,
    WorldUi,
    ScreenUi,
}

impl ScenePass {
    pub(crate) const COUNT: usize = ScenePass::ScreenUi as usize + 1;

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sky => "Sky",
            Self::Terrain => "Terrain",
            Self::Shapes => "Shapes",
            Self::Characters => "Characters",
            Self::Water => "Water",
            Self::Transparent => "Transparent",
            Self::Effects => "Effects",
            Self::Weather => "Weather",
            Self::WorldUi => "WorldUi",
            Self::ScreenUi => "ScreenUi",
        }
    }
}

/// World-specific texture and vertex-colour operations on the classic pipeline.
#[derive(Clone, Copy)]
pub(crate) enum WorldDraw {
    Terrain { blend: Texture2Mode, cell_mask: bool },
    Shadow { darkness: f32 },
    River,
    Pond,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MiddlePass {
    Opaque,
    Water,
    Transparent,
    Effects,
    Weather,
}

const DEFAULT_ORDER: [MiddlePass; 5] = [
    MiddlePass::Opaque,
    MiddlePass::Water,
    MiddlePass::Transparent,
    MiddlePass::Effects,
    MiddlePass::Weather,
];

#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum PassOrderError {
    #[error("render.pass_order must list opaque, water, transparent, effects and weather once each")]
    Stages,
    #[error("render.pass_order must place effects before transparent for effects.shared_transparent_pass")]
    SharedEffects,
}

#[derive(Debug, Clone, Copy)]
pub struct PassSettings {
    order: [MiddlePass; 5],
    pub shared_transparent_effects: bool,
    primitive_budget: usize,
    empty_frame: EmptyFrame,
    world_categories: bool,
}

impl Default for PassSettings {
    fn default() -> Self {
        Self {
            order: DEFAULT_ORDER,
            shared_transparent_effects: false,
            primitive_budget: EffectSettings::default().primitive_limit as usize,
            empty_frame: EmptyFrame::Skip,
            world_categories: false,
        }
    }
}

impl PassSettings {
    /// Request the diagnostic world category attachment when preparing a [`ClassicTarget`] frame.
    pub fn with_world_categories(mut self, enabled: bool) -> Self {
        self.world_categories = enabled;
        self
    }

    pub fn from_profile(profile: &Profile) -> Result<Self, PassOrderError> {
        Self::from_profile_with_effects(profile, EffectSettings::for_profile(profile))
    }

    /// Loads the scene order and the FXR-073 budget for the current player settings.
    pub fn from_profile_with_effects(
        profile: &Profile,
        effects: EffectSettings,
    ) -> Result<Self, PassOrderError> {
        let mut result = Self::default();
        if let Some(order) = profile.list(PASS_ORDER) {
            if order.len() != result.order.len() {
                return Err(PassOrderError::Stages);
            }
            for (value, pass) in order.iter().zip(&mut result.order) {
                let ProfileValue::Str(name) = value else {
                    return Err(PassOrderError::Stages);
                };
                *pass = MIDDLE_NAMES
                    .iter()
                    .zip(DEFAULT_ORDER)
                    .find_map(|(expected, pass)| (*expected == name).then_some(pass))
                    .ok_or(PassOrderError::Stages)?;
            }
            if !DEFAULT_ORDER.iter().all(|pass| result.order.contains(pass)) {
                return Err(PassOrderError::Stages);
            }
        }
        result.shared_transparent_effects = profile.bool(SHARED_TRANSPARENT).unwrap_or(false);
        // Renderer-only schemas predate FXR-121 and can still reorder the legacy stages.
        if profile.int(TRANSPARENT_MAX).is_some()
            && result.shared_transparent_effects
            && !result
                .order
                .iter()
                .find(|pass| matches!(pass, MiddlePass::Effects | MiddlePass::Transparent))
                .is_some_and(|pass| *pass == MiddlePass::Effects)
        {
            return Err(PassOrderError::SharedEffects);
        }
        result.primitive_budget = effects.primitive_budget(profile) as usize;
        result.empty_frame = EmptyFrame::from_profile(profile);
        Ok(result)
    }

    pub fn order(self) -> impl Iterator<Item = ScenePass> {
        [ScenePass::Sky, ScenePass::Terrain]
            .into_iter()
            .chain(self.order.into_iter().flat_map(|pass| {
                use ScenePass::*;
                match pass {
                    MiddlePass::Opaque => [Some(Shapes), Some(Characters)],
                    MiddlePass::Water => [Some(Water), None],
                    MiddlePass::Transparent => [Some(Transparent), None],
                    MiddlePass::Effects => [Some(Effects), None],
                    MiddlePass::Weather => [Some(Weather), None],
                }
                .into_iter()
                .flatten()
            }))
            .chain([ScenePass::WorldUi, ScenePass::ScreenUi])
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub enum DrawKind {
    #[default]
    Shape,
    Character,
    /// Weapon trails sort alongside blended objects.
    Trail,
    /// An in-world UI overlay, such as a target marker.
    WorldUi,
    Effect,
}

#[derive(Debug, Clone)]
pub struct IndexDraw<'a> {
    pub buffer: wgpu::BufferSlice<'a>,
    pub format: wgpu::IndexFormat,
    pub range: Range<u32>,
    pub base_vertex: i32,
}

#[derive(Debug, Clone)]
pub enum DrawRange<'a> {
    Vertices(Range<u32>),
    Indices(IndexDraw<'a>),
}

/// One primitive in a triangle list, from any mesh uploader.
#[derive(Debug, Clone)]
pub struct Draw<'mesh, 'state> {
    pub vertices: wgpu::BufferSlice<'mesh>,
    pub range: DrawRange<'mesh>,
    pub material: &'state Material,
    pub textures: &'state MaterialViews,
    pub model: Mat4,
    /// World-space primitive position (for example its transformed bounds centre).
    pub sort_position: Vec3,
    pub lights: &'state [crate::shading::Light],
    pub kind: DrawKind,
}

#[derive(Clone, Copy)]
struct DrawData<'a> {
    material: &'a Material,
    textures: &'a MaterialViews,
    model: Mat4,
    lights: &'a [Light],
}

impl<'a> From<&Draw<'_, 'a>> for DrawData<'a> {
    fn from(draw: &Draw<'_, 'a>) -> Self {
        Self {
            material: draw.material,
            textures: draw.textures,
            model: draw.model,
            lights: draw.lights,
        }
    }
}

#[derive(Clone, Copy, Default)]
enum DrawMode {
    #[default]
    Classic,
    World(WorldDraw),
    Effect(effect_queue::EffectGeometry),
}

#[derive(Default)]
struct DrawOptions {
    base_op: Option<Texture2Mode>,
    normal: Option<Mat4>,
    mode: DrawMode,
    transient_textures: bool,
    opacity: Option<f32>,
    category: WorldCategory,
}

/// Classic pipelines and immutable GPU resources shared across frames.
#[derive(Debug)]
pub struct ClassicRenderer {
    gpu: GpuDevice,
    options: RenderOptions,
    layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    world_shader: Option<wgpu::ShaderModule>,
    effect_shader: Option<wgpu::ShaderModule>,
    category_shaders: gpu::CategoryShaders,
    category_resolve: Option<wgpu::RenderPipeline>,
    white: wgpu::TextureView,
    attributes: Vec<wgpu::VertexAttribute>,
    stride: wgpu::BufferAddress,
    pipelines: HashMap<DrawState, wgpu::RenderPipeline>,
    samplers: HashMap<SamplerKey, wgpu::Sampler>,
    materials: HashMap<MaterialKey, CachedMaterial>,
    generation: u64,
    uniform_bytes: Vec<u8>,
    uniform_stride: usize,
    uniform_page_size: usize,
}

impl ClassicRenderer {
    pub fn new(gpu: &GpuDevice, options: RenderOptions) -> Result<Self, RenderError> {
        Self::with_vertex_layout(gpu, options, Vertex::LAYOUT)
    }

    /// Configure a per-vertex buffer with shader locations and formats matching
    /// [`Vertex::LAYOUT`]. The stride and offsets can match the uploader's layout.
    pub fn with_vertex_layout(
        gpu: &GpuDevice,
        options: RenderOptions,
        vertices: wgpu::VertexBufferLayout<'_>,
    ) -> Result<Self, RenderError> {
        let device = gpu.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("classic shading"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../shaders/classic.wgsl").into()),
        });
        let layout = gpu::draw_layout(device);
        let texture_layout = gpu::texture_layout(device);
        let limits = device.limits();
        let uniform_stride =
            UNIFORM_SIZE.next_multiple_of(limits.min_uniform_buffer_offset_alignment as usize);
        // Dynamic offsets are u32. Every page contains a whole number of draw records.
        let page_limit = limits.max_buffer_size.min(u64::from(u32::MAX)) as usize;
        let uniform_page_size = page_limit / uniform_stride * uniform_stride;
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("classic pipeline layout"),
            bind_group_layouts: &[Some(&layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let white = gpu::white(gpu);
        gpu.check_health()?;
        Ok(Self {
            gpu: gpu.clone(),
            options,
            layout,
            texture_layout,
            pipeline_layout,
            shader,
            world_shader: None,
            effect_shader: None,
            category_shaders: gpu::CategoryShaders::default(),
            category_resolve: None,
            white,
            attributes: vertices.attributes.to_vec(),
            stride: vertices.array_stride,
            pipelines: HashMap::new(),
            samplers: HashMap::new(),
            materials: HashMap::new(),
            generation: 0,
            uniform_bytes: Vec::new(),
            uniform_stride,
            uniform_page_size,
        })
    }

    pub fn begin_frame<'a>(
        &'a mut self,
        scene: Scene,
        defaults: MaterialDefaults,
        settings: PassSettings,
    ) -> ClassicFrame<'a> {
        self.uniform_bytes.clear();
        self.generation = self.generation.wrapping_add(1);
        if self.generation.is_multiple_of(16) {
            // Retire views that fell out of use after streaming, animation or a zone change.
            self.materials
                .retain(|_, entry| self.generation.wrapping_sub(entry.last_used) <= 16);
        }
        ClassicFrame {
            renderer: self,
            scene,
            defaults,
            scene_filter: None,
            settings,
            draws: std::array::from_fn(|_| Vec::new()),
            object_flags: Vec::new(),
            character_pass: false,
            character_ui: Vec::new(),
            shared_lights: None,
            effects: EffectQueue::default(),
            stats: FrameStats::default(),
        }
    }

    /// Begin a scene whose lights are shared by every classic draw, including characters.
    pub fn begin_frame_with_lights<'a>(
        &'a mut self,
        scene: Scene,
        defaults: MaterialDefaults,
        settings: PassSettings,
        lights: &[Light],
    ) -> ClassicFrame<'a> {
        let mut frame = self.begin_frame(scene, defaults, settings);
        frame.shared_lights = Some(PackedLights::new(
            frame.scene.lighting.active_lights(lights),
            frame.renderer.options.color_pipeline,
        ));
        frame
    }
}

#[derive(Debug)]
struct PreparedDraw<'a> {
    geometry: Geometry<'a>,
    bindings: Arc<MaterialBindings>,
    uniform: usize,
    first: bool,
    distance: f32,
}

#[derive(Debug)]
enum Geometry<'a> {
    External(wgpu::BufferSlice<'a>, DrawRange<'a>),
    Effect {
        page: usize,
        bytes: Range<u64>,
        count: u32,
    },
}

impl PreparedDraw<'_> {
    fn sort_order(a: &Self, b: &Self) -> std::cmp::Ordering {
        b.first
            .cmp(&a.first)
            .then_with(|| b.distance.total_cmp(&a.distance))
            .then_with(|| a.uniform.cmp(&b.uniform))
    }
}

#[derive(Debug)]
pub struct ClassicFrame<'a> {
    renderer: &'a mut ClassicRenderer,
    scene: Scene,
    defaults: MaterialDefaults,
    scene_filter: Option<bool>,
    settings: PassSettings,
    draws: [Vec<PreparedDraw<'a>>; ScenePass::COUNT],
    object_flags: Vec<PreparedDraw<'a>>,
    character_pass: bool,
    character_ui: Vec<(usize, u32, &'a crate::ui::PreparedUi)>,
    shared_lights: Option<PackedLights>,
    effects: EffectQueue<'a>,
    stats: FrameStats,
}

impl<'a> ClassicFrame<'a> {
    /// Counts for the draws admitted so far, including sorted-pass refusals.
    pub fn stats(&self) -> FrameStats {
        self.stats
    }

    /// Route blended body and plug geometry for the current character to step 4.
    pub fn character_pass(&mut self, active: bool) {
        self.character_pass = active;
    }

    /// Draw this character's plate immediately after the geometry submitted so far.
    pub fn finish_character(&mut self, entity: u32, ui: &'a crate::ui::PreparedUi) {
        if ui.has_character(entity) {
            let boundary = self.stage_draws(ScenePass::Characters).len();
            self.character_ui.push((boundary, entity, ui));
        }
    }

    /// Count one character when its body, plugs or cloak admitted at least one draw.
    pub fn count_character(&mut self, lod: usize, previous_triangles: usize) {
        self.stats.record_character(lod, previous_triangles);
    }

    /// GST-089. Use the view's texture filter for terrain, and for all draws when forced.
    pub fn use_scene_texture_filter(&mut self, forced: Option<Filter>) {
        self.scene_filter = Some(forced.is_some());
        if let Some(filter) = forced {
            self.defaults.filter = filter;
        }
    }

    pub fn submit(&mut self, draw: Draw<'a, '_>) -> Result<(), RenderError> {
        self.submit_with_base_op(draw, None)
    }

    /// Override the base RGB operation with one of the classic texture combine modes.
    /// `None` uses the material's `colour_op`. With no base texture, the stage passes
    /// the interpolated colour and alpha through regardless of the operation (REN-024).
    pub fn submit_with_base_op(
        &mut self,
        draw: Draw<'a, '_>,
        base_op: Option<Texture2Mode>,
    ) -> Result<(), RenderError> {
        self.submit_classic(draw, base_op, None, None)
    }

    pub fn submit_with_opacity(&mut self, draw: Draw<'a, '_>, opacity: f32) -> Result<(), RenderError> {
        self.submit_classic(draw, None, None, (opacity < 1.0).then_some(opacity))
    }

    pub(crate) fn submit_with_normal(&mut self, draw: Draw<'a, '_>, normal: Mat4) -> Result<(), RenderError> {
        self.submit_classic(draw, None, Some(normal), None)
    }

    pub(crate) fn submit_character_opacity(
        &mut self,
        draw: Draw<'a, '_>,
        base_op: Option<Texture2Mode>,
        opacity: Option<f32>,
    ) -> Result<(), RenderError> {
        self.submit_classic(draw, base_op, None, opacity)
    }

    fn submit_classic(
        &mut self,
        draw: Draw<'a, '_>,
        base_op: Option<Texture2Mode>,
        normal: Option<Mat4>,
        opacity: Option<f32>,
    ) -> Result<(), RenderError> {
        let options = DrawOptions {
            base_op,
            normal,
            opacity,
            category: match draw.kind {
                DrawKind::Shape => WorldCategory::Object,
                DrawKind::Character => WorldCategory::Character,
                DrawKind::Trail | DrawKind::Effect => WorldCategory::Effect,
                DrawKind::WorldUi => WorldCategory::Unclassified,
            },
            ..Default::default()
        };
        let pass = match draw.kind {
            DrawKind::Trail => ScenePass::Transparent,
            DrawKind::Effect => {
                let distance = self.scene.camera.eye.distance(draw.sort_position);
                return self.submit_effect_draw(draw, distance, options);
            }
            DrawKind::Character if self.character_pass => ScenePass::Characters,
            _ if draw.material.pass() == Pass::Transparent => ScenePass::Transparent,
            DrawKind::Shape | DrawKind::WorldUi => ScenePass::Shapes,
            DrawKind::Character => ScenePass::Characters,
        };
        self.submit_to_stage(draw, pass, options)
    }

    /// ENT-114 masks are built for this frame, so their bindings are frame-local too.
    pub(crate) fn submit_character_shadow(
        &mut self,
        draw: Draw<'a, '_>,
        pass: cs_profile::engine::entities::ShadowPass,
    ) -> Result<(), RenderError> {
        use cs_profile::engine::entities::ShadowPass;
        self.submit_to_stage(
            draw,
            match pass {
                ShadowPass::Sorted => ScenePass::Transparent,
                ShadowPass::AfterCharacter => ScenePass::Characters,
            },
            DrawOptions {
                transient_textures: true,
                category: WorldCategory::Character,
                ..Default::default()
            },
        )
    }

    pub(crate) fn submit_target_marker(
        &mut self,
        draw: Draw<'a, '_>,
        after_characters: bool,
    ) -> Result<(), RenderError> {
        if after_characters {
            self.submit_to_stage(draw, ScenePass::Transparent, DrawOptions::default())
        } else {
            self.submit(draw)
        }
    }

    /// WRN-056 places these blended draws after all opaque shapes, in submission order.
    pub(crate) fn submit_object_flag(&mut self, draw: Draw<'a, '_>) -> Result<(), RenderError> {
        let prepared = self.prepare_external(
            draw,
            0.0,
            DrawOptions {
                category: WorldCategory::Object,
                ..Default::default()
            },
        )?;
        self.object_flags.push(prepared);
        Ok(())
    }

    pub(crate) fn submit_world(&mut self, draw: Draw<'a, '_>, world: WorldDraw) -> Result<(), RenderError> {
        let pass = match world {
            WorldDraw::Terrain { .. } | WorldDraw::Shadow { .. } => ScenePass::Terrain,
            WorldDraw::River => ScenePass::Water,
            WorldDraw::Pond => ScenePass::Transparent,
        };
        self.submit_to_stage(
            draw,
            pass,
            DrawOptions {
                mode: DrawMode::World(world),
                category: WorldCategory::Terrain,
                ..Default::default()
            },
        )
    }

    fn submit_to_stage(
        &mut self,
        draw: Draw<'a, '_>,
        pass: ScenePass,
        options: DrawOptions,
    ) -> Result<(), RenderError> {
        let mut distance = 0.0;
        if pass == ScenePass::Transparent {
            let count = self.stage_draws(pass).len();
            if !self.accept_sorted(count) {
                return Ok(());
            }
            distance = self.scene.camera.eye.distance(draw.sort_position);
        }
        let prepared = self.prepare_external(draw, distance, options)?;
        self.stage_draws(pass).push(prepared);
        Ok(())
    }

    fn prepare_external(
        &mut self,
        draw: Draw<'a, '_>,
        distance: f32,
        options: DrawOptions,
    ) -> Result<PreparedDraw<'a>, RenderError> {
        let data = DrawData::from(&draw);
        self.prepare_draw(
            Geometry::External(draw.vertices, draw.range),
            data,
            distance,
            options,
        )
    }

    fn prepare_draw(
        &mut self,
        geometry: Geometry<'a>,
        draw: DrawData<'_>,
        distance: f32,
        mut options: DrawOptions,
    ) -> Result<PreparedDraw<'a>, RenderError> {
        let categories = self.settings.world_categories;
        if !categories {
            options.category = WorldCategory::Unclassified;
        }
        let mut sampling = draw.material.sampling(&self.defaults);
        if let Some(forced) = self.scene_filter
            && (forced
                || matches!(
                    options.mode,
                    DrawMode::World(WorldDraw::Terrain { .. } | WorldDraw::Shadow { .. })
                ))
        {
            sampling.filter = self.defaults.filter;
        }
        let lines = matches!(
            options.mode,
            DrawMode::Effect(effect_queue::EffectGeometry {
                layout: effect_queue::EffectLayout::Lines,
                ..
            })
        );
        let bindings = self
            .renderer
            .material_bindings(draw, sampling, &options, categories);
        let bytes = &mut self.renderer.uniform_bytes;
        let uniform = bytes.len();
        gpu::uniforms(
            bytes,
            &self.scene,
            self.shared_lights.as_ref(),
            draw,
            gpu::UniformMaterial {
                colour_pipeline: self.renderer.options.color_pipeline,
                sampling,
                test: draw.material.alpha_test_or(&self.defaults),
                options,
            },
        );
        bytes.resize(uniform + self.renderer.uniform_stride, 0);
        self.renderer.gpu.check_health()?;
        self.stats.draw_calls += 1;
        if !lines {
            let count = match &geometry {
                Geometry::External(_, DrawRange::Vertices(range)) => range.len(),
                Geometry::External(_, DrawRange::Indices(indices)) => indices.range.len(),
                Geometry::Effect { count, .. } => *count as usize,
            };
            self.stats.triangles += count / 3;
        }
        Ok(PreparedDraw {
            geometry,
            bindings,
            uniform,
            first: draw.material.sort_group == SortGroup::First,
            distance: if distance.is_nan() || distance == 0.0 {
                0.0
            } else {
                distance
            },
        })
    }

    #[allow(
        clippy::indexing_slicing,
        reason = "the array has an entry for every ScenePass"
    )]
    fn stage_draws(&mut self, stage: ScenePass) -> &mut Vec<PreparedDraw<'a>> {
        &mut self.draws[stage as usize]
    }

    /// Record into a caller-owned pass with the classic colour format, sample count and
    /// writable `DEPTH_FORMAT` attachment. Clear depth to 1 before recording. The callback
    /// records any external work for each stage before that stage's submitted geometry.
    pub fn record(
        self,
        pass: &mut wgpu::RenderPass<'_>,
        extra: impl FnMut(ScenePass, &mut wgpu::RenderPass<'_>),
    ) {
        let mut frame = self;
        let uploads = frame.upload_draws();
        frame.record_stages::<false>(pass, &uploads, extra, None, None);
    }

    fn upload_draws(&mut self) -> FrameUploads {
        let page_size = self.renderer.uniform_page_size;
        let pages = self
            .renderer
            .uniform_bytes
            .chunks(page_size)
            .map(|bytes| self.renderer.upload_uniforms(bytes))
            .collect();
        let effect_vertices = self.effects.upload_vertices(self.renderer.gpu.device());
        // The uniform offset preserves submission order of equal distances.
        self.stage_draws(ScenePass::Transparent)
            .sort_unstable_by(PreparedDraw::sort_order);
        self.effects.sorted.sort_unstable_by(PreparedDraw::sort_order);
        FrameUploads {
            page_size,
            pages,
            effect_vertices,
        }
    }

    #[allow(
        clippy::indexing_slicing,
        reason = "scene stages and draw offsets index arrays created for this frame"
    )]
    fn record_stages<const CATEGORIES: bool>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        uploads: &FrameUploads,
        mut extra: impl FnMut(ScenePass, &mut wgpu::RenderPass<'_>),
        mut timer: Option<&mut FrameTimer>,
        mut live: Option<&mut ClassicQueries>,
    ) {
        let page_size = uploads.page_size;
        let trail_stage = EffectQueue::trail_stage(self.settings);
        for stage in self.settings.order() {
            if let Some(live) = live.as_deref_mut() {
                live.boundary(pass, Some(stage));
            }
            let start = timer.as_deref().map(|timer| {
                timer.stage_boundary(pass);
                Instant::now()
            });
            extra(stage, pass);
            let mut previous_pipeline = None;
            let mut previous_textures = None;
            let appended = match stage {
                ScenePass::Shapes => &self.object_flags[..],
                ScenePass::Effects => &self.effects.sorted,
                _ => &[],
            };
            let trails = if stage == trail_stage {
                self.effects.trails.as_slice()
            } else {
                &[]
            };
            let mut character_ui = self.character_ui.iter().peekable();
            for (index, draw) in self.draws[stage as usize]
                .iter()
                .chain(appended)
                .chain(trails)
                .enumerate()
            {
                if stage == ScenePass::Characters && !CATEGORIES {
                    while let Some((_, entity, ui)) =
                        character_ui.next_if(|(boundary, _, _)| *boundary == index)
                    {
                        ui.draw_character(pass, *entity);
                        previous_pipeline = None;
                        previous_textures = None;
                    }
                }
                let bindings = &draw.bindings;
                let pipeline = if CATEGORIES {
                    let Some(pipeline) = &bindings.categories else {
                        continue;
                    };
                    pipeline
                } else {
                    &bindings.pipeline
                };
                if previous_pipeline != Some(pipeline) {
                    pass.set_pipeline(pipeline);
                    previous_pipeline = Some(pipeline);
                }
                if previous_textures != Some(&bindings.textures) {
                    pass.set_bind_group(1, &bindings.textures, &[]);
                    previous_textures = Some(&bindings.textures);
                }
                pass.set_bind_group(
                    0,
                    &uploads.pages[draw.uniform / page_size],
                    &[(draw.uniform % page_size) as u32],
                );
                draw.record(pass, &uploads.effect_vertices);
            }
            if stage == ScenePass::Characters && !CATEGORIES {
                for (_, entity, ui) in character_ui {
                    ui.draw_character(pass, *entity);
                }
            }
            if let (Some(timer), Some(start)) = (timer.as_deref_mut(), start) {
                timer.stage(stage, start);
            }
        }
        if let Some(timer) = timer {
            timer.stage_boundary(pass);
        }
        if let Some(live) = live {
            live.boundary(pass, None);
        }
    }
}

struct FrameUploads {
    page_size: usize,
    pages: Vec<wgpu::BindGroup>,
    effect_vertices: Vec<wgpu::Buffer>,
}

impl PreparedDraw<'_> {
    fn record(&self, pass: &mut wgpu::RenderPass<'_>, effect_vertices: &[wgpu::Buffer]) {
        let range = match &self.geometry {
            Geometry::External(vertices, range) => {
                pass.set_vertex_buffer(0, *vertices);
                range
            }
            Geometry::Effect { page, bytes, count } => {
                if let Some(buffer) = effect_vertices.get(*page) {
                    pass.set_vertex_buffer(0, buffer.slice(bytes.clone()));
                    pass.draw(0..*count, 0..1);
                }
                return;
            }
        };
        match range {
            DrawRange::Vertices(range) => pass.draw(range.clone(), 0..1),
            DrawRange::Indices(indices) => {
                pass.set_index_buffer(indices.buffer, indices.format);
                pass.draw_indexed(indices.range.clone(), indices.base_vertex, 0..1);
            }
        }
    }
}
