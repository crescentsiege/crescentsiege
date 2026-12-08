//! Shared classic scene preparation for windowed and off-screen rendering.

use std::time::Duration;

use cs_pack_core::{AssetId, AssetKind};
use cs_platform::window::PixelSize;
use cs_render::character::CharacterDrawer;
use cs_render::character::shadow::{ShadowGround, ShadowSettings};
use cs_render::passes::{ClassicFrame, ClassicRenderer, ClassicTarget, DrawKind, PreparedScene, ScenePass};
use cs_render::shading::{Camera as RenderCamera, Fog, Light, LightKind, Scene};
use cs_render::{GpuDevice, RenderOptions};
use glam::{Mat4, Quat, Vec3};

use crate::assets::{Assets, LOAD_TIMEOUT, Result, TextureGroup};
use crate::scene::benchmark::{BenchCharacter, BenchFrame, CpuStage};
use crate::scene::camera::{Aabb, Camera};
use crate::scene::character::{Character, CharacterDrawContext, CharacterFrameDraw, PoseRequest};
use crate::scene::debug_draw::{DebugViews, LineDrawer, Lines};
use crate::scene::geometry::{Geometry, MeshFrame};

pub const CLEAR: wgpu::Color = wgpu::Color {
    r: 0.08,
    g: 0.10,
    b: 0.13,
    a: 1.0,
};

#[derive(Debug, Clone, Copy)]
pub struct Placement {
    pub position: Vec3,
    pub heading: f32,
    pub scale: Vec3,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            heading: 0.0,
            scale: Vec3::ONE,
        }
    }
}

impl Placement {
    pub fn rotation(self) -> Quat {
        Quat::from_rotation_y(self.heading)
    }

    pub fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation(), self.position)
    }
}

#[derive(Debug, Clone)]
pub struct View {
    pub camera: RenderCamera,
    pub fov: f32,
    pub elapsed: Duration,
    pub fixed: bool,
    pub full_detail: bool,
    pub reduced_detail: bool,
    pub crowding: Vec<usize>,
    pub nearby_characters: usize,
    pub skipped_characters: Vec<bool>,
    pub debug: DebugViews,
    pub normal_length: f32,
    pub clear: wgpu::Color,
    pub ambient: [f32; 3],
    pub lights: Vec<Light>,
    pub fog: Option<Fog>,
}

impl View {
    pub fn preview(camera: &Camera, size: PixelSize, elapsed: Duration, debug: DebugViews) -> Self {
        let aspect = size.width as f32 / size.height.max(1) as f32;
        Self {
            camera: RenderCamera {
                eye: camera.eye(),
                view: camera.view_matrix(),
                projection: camera.projection_matrix(aspect),
                far: camera.far,
            },
            fov: camera.fov_y_deg.to_radians(),
            elapsed,
            fixed: false,
            full_detail: false,
            reduced_detail: false,
            crowding: Vec::new(),
            nearby_characters: 0,
            skipped_characters: Vec::new(),
            debug,
            normal_length: 0.08,
            clear: CLEAR,
            ambient: [0.42; 3],
            fog: None,
            lights: vec![Light {
                kind: LightKind::Directional {
                    direction: Vec3::new(0.3, -1.0, -1.0),
                },
                diffuse: [0.7; 3],
                ambient: [0.0; 3],
                specular: [0.45; 3],
            }],
        }
    }

    pub fn clip(&self) -> Mat4 {
        self.camera.projection * self.camera.view
    }
}

/// A resolver-backed mesh, shape or character ready for scene preparation.
#[derive(Debug)]
pub enum Preview {
    Geometry(Box<Geometry>),
    Character(Box<Character>),
}

impl Preview {
    pub fn load(assets: &mut Assets, id: &AssetId, kind: AssetKind) -> Result<Self> {
        let group = match kind {
            AssetKind::Mesh => Some(TextureGroup::Objects),
            AssetKind::Character => Some(TextureGroup::Characters),
            _ => None,
        };
        assets.with_texture_group(group, |assets| Self::load_current_quality(assets, id, kind))
    }

    fn load_current_quality(assets: &mut Assets, id: &AssetId, kind: AssetKind) -> Result<Self> {
        let preview = match kind {
            AssetKind::Mesh => Self::Geometry(Box::new(Geometry::load(assets, id)?)),
            AssetKind::Character => Self::Character(Box::new(Character::load(assets, id)?)),
            _ => return Err(format!("{id} is a {kind} and cannot be previewed").into()),
        };
        assets.textures.finish_pending(LOAD_TIMEOUT)?;
        match &preview {
            Self::Geometry(mesh) => mesh.check()?,
            Self::Character(character) => character.check()?,
        }
        Ok(preview)
    }

    pub fn bounds(&self) -> Aabb {
        match self {
            Self::Geometry(mesh) => mesh.bounds(),
            Self::Character(character) => character.bounds(),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Geometry(mesh) if mesh.is_shape() => "shape",
            Self::Geometry(_) => "mesh",
            Self::Character(_) => "character",
        }
    }
}

#[derive(Debug)]
pub struct Object {
    pub preview: Preview,
    pub placement: Placement,
    pub pose: Option<PoseRequest>,
    pub time: Option<Duration>,
    pub shape_time: Option<f64>,
}

impl From<Preview> for Object {
    fn from(preview: Preview) -> Self {
        Self {
            preview,
            placement: Placement::default(),
            pose: None,
            time: None,
            shape_time: None,
        }
    }
}

/// Prepares a standalone collection of scene objects for the classic render passes.
#[derive(Debug)]
pub struct SceneRenderer {
    classic: ClassicRenderer,
    characters: CharacterDrawer,
    lines: LineDrawer,
    target: Option<ClassicTarget>,
}

impl SceneRenderer {
    pub fn new(gpu: &GpuDevice, options: RenderOptions) -> Result<Self> {
        Ok(Self {
            classic: ClassicRenderer::with_vertex_layout(gpu, options, CharacterDrawer::VERTEX_LAYOUT)?,
            characters: CharacterDrawer::with_colour_pipeline(gpu, options.color_pipeline)?,
            lines: LineDrawer::new(gpu, options),
            target: None,
        })
    }

    pub fn prepare(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        objects: &mut [Object],
        view: &View,
        grid: i32,
    ) -> Result<PreparedScene> {
        self.prepare_scene(size, assets, objects, view, grid, None)
    }

    /// Prepare an object preview with the view's lights shared across the rendered parts.
    pub fn prepare_lit(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        objects: &mut [Object],
        view: &View,
    ) -> Result<PreparedScene> {
        self.prepare_scene(size, assets, objects, view, 0, Some(&view.lights))
    }

    fn prepare_scene(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        objects: &mut [Object],
        view: &View,
        grid: i32,
        lights: Option<&[Light]>,
    ) -> Result<PreparedScene> {
        if self.target.as_ref().is_none_or(|target| target.size() != size) {
            self.target = Some(self.classic.create_target(size)?);
        }
        let target = self.target.as_ref().ok_or("scene target is unavailable")?;
        let mut view = view.clone();
        view.camera = view.camera.with_pixel_center_offset(
            size,
            cs_render::settings::pixel_center_offset(&assets.profile.profile),
        );
        let limit = assets.gpu.device().limits().max_buffer_size;
        let mut lines = Lines::new(view.clip(), limit);
        let mut grid_lines = Lines::new(view.clip(), limit);
        if view.debug.grid {
            grid_lines.grid(grid);
        }
        let draws = ObjectDraws::prepare(assets, &self.characters, objects, &view, &mut lines, None)?;
        let scene = Scene {
            camera: view.camera,
            ambient: view.ambient,
            fog: view.fog,
            lighting: assets.profile.lighting,
        };
        let mut frame = match lights {
            Some(lights) => self.classic.begin_frame_with_lights(
                scene,
                assets.profile.material,
                assets.profile.passes,
                lights,
            ),
            None => self
                .classic
                .begin_frame(scene, assets.profile.material, assets.profile.passes),
        };
        draws.submit(&mut frame, &view)?;
        let grid = grid_lines.upload(&assets.gpu);
        let lines = lines.upload(&assets.gpu);
        Ok(target.prepare(frame, view.clear, |stage, pass| match stage {
            ScenePass::Shapes => self.lines.draw(pass, &grid),
            ScenePass::WorldUi => self.lines.draw(pass, &lines),
            _ => {}
        })?)
    }
}

/// Per-frame ground and light inputs for the objects eligible to cast a shadow.
pub(super) struct SceneShadows<'a> {
    pub settings: ShadowSettings,
    pub sun_angle: f64,
    pub ground: &'a dyn Fn(Vec3) -> Option<ShadowGround>,
    pub only: Option<usize>,
}

/// HUD-014 per-character UI and the entity ID and render group of each object.
#[derive(Debug, Clone, Copy)]
pub struct CharacterUi<'a> {
    pub ui: &'a cs_render::ui::PreparedUi,
    pub entities: &'a [Option<(u32, u8)>],
    /// Entity ID, render group and position for plates whose models have faded out.
    pub plates_without_models: &'a [(u32, u8, Vec3)],
}

#[derive(Debug)]
struct CharacterDraws {
    index: usize,
    distance: f32,
    lod: Option<usize>,
    draws: Vec<CharacterFrameDraw>,
}

/// Frame-local draws for a collection of scene objects.
#[derive(Debug)]
pub struct ObjectDraws {
    meshes: Vec<MeshFrame>,
    characters: Vec<CharacterDraws>,
}

impl ObjectDraws {
    pub fn prepare(
        assets: &Assets,
        drawer: &CharacterDrawer,
        objects: &mut [Object],
        view: &View,
        lines: &mut Lines,
        bench: Option<&mut BenchFrame<'_>>,
    ) -> Result<Self> {
        Self::prepare_with_shadows(assets, drawer, objects, view, lines, bench, None)
    }

    pub(super) fn prepare_with_shadows(
        assets: &Assets,
        drawer: &CharacterDrawer,
        objects: &mut [Object],
        view: &View,
        lines: &mut Lines,
        mut bench: Option<&mut BenchFrame<'_>>,
        shadows: Option<SceneShadows<'_>>,
    ) -> Result<Self> {
        let mut view = view.clone();
        let mut meshes = Vec::new();
        let mut characters = Vec::new();
        let mut batch = bench.as_ref().map(|_| drawer.batch());
        let mut shadow_batch = shadows.as_ref().map(|_| drawer.batch());
        let elapsed = view.elapsed;
        for (index, object) in objects.iter_mut().enumerate() {
            view.elapsed = object.time.unwrap_or(elapsed);
            view.normal_length = (object.preview.bounds().radius() * 0.1).clamp(0.005, 2.0);
            match &mut object.preview {
                Preview::Geometry(mesh) => {
                    meshes.push(mesh.prepare(assets, &view, object.placement, object.shape_time, lines)?)
                }
                Preview::Character(character) if view.skipped_characters.get(index) == Some(&true) => {
                    character.clear_pick_lod();
                }
                Preview::Character(character) => {
                    let draws = character.prepare(
                        assets,
                        drawer,
                        &view,
                        object.placement,
                        object.pose,
                        CharacterDrawContext {
                            force_visible: view.skipped_characters.get(index) == Some(&false),
                            lines,
                            shadow: shadows
                                .as_ref()
                                .zip(shadow_batch.as_mut())
                                .filter(|(scene, _)| scene.only.is_none_or(|only| only == index)),
                            bench: bench.as_deref_mut().zip(batch.as_mut()).map(|(bench, batch)| {
                                BenchCharacter {
                                    timer: bench.timer,
                                    cpu: bench.cpu,
                                    pose: bench.pose,
                                    batch,
                                }
                            }),
                        },
                    )?;
                    if !draws.is_empty() {
                        characters.push(CharacterDraws {
                            index,
                            distance: view.camera.eye.distance(object.placement.position),
                            lod: character.drawn_lod(),
                            draws,
                        });
                    }
                }
            }
        }
        if let Some(batch) = batch {
            let _span = CpuStage::SkinSubmit.start(bench.map(|bench| bench.cpu));
            batch.submit()?;
        }
        if let Some(batch) = shadow_batch {
            batch.submit()?;
            drawer.render_shadow_masks(
                characters
                    .iter()
                    .flat_map(|character| &character.draws)
                    .filter_map(|draw| match draw {
                        CharacterFrameDraw::Shadow(shadow) => Some(shadow.as_ref()),
                        _ => None,
                    }),
            )?;
        }
        Ok(Self { meshes, characters })
    }

    pub fn submit<'a>(&'a self, frame: &mut ClassicFrame<'a>, view: &View) -> Result<()> {
        self.submit_with_character_ui(frame, view, None)
    }

    pub(super) fn submit_with_character_ui<'a>(
        &'a self,
        frame: &mut ClassicFrame<'a>,
        view: &View,
        character_ui: Option<CharacterUi<'a>>,
    ) -> Result<()> {
        for mesh in &self.meshes {
            mesh.submit(frame, view, DrawKind::Shape)?;
        }
        let entity = |index| character_ui.and_then(|ui| ui.entities.get(index).copied().flatten());
        let mut characters: Vec<_> = self
            .characters
            .iter()
            .map(|draw| (entity(draw.index), draw.distance, Some(draw)))
            .collect();
        if let Some(ui) = character_ui {
            characters.extend(
                ui.plates_without_models.iter().map(|&(id, group, position)| {
                    (Some((id, group)), view.camera.eye.distance(position), None)
                }),
            );
            characters.sort_by(|(a, distance_a, _), (b, distance_b, _)| {
                let (id_a, group_a) = a.unwrap_or_default();
                let (id_b, group_b) = b.unwrap_or_default();
                group_a
                    .cmp(&group_b)
                    .then_with(|| distance_b.total_cmp(distance_a))
                    .then_with(|| id_a.cmp(&id_b))
            });
        }
        for (current, _, draw) in characters {
            frame.character_pass(current.is_some());
            if let Some(CharacterDraws { lod, draws, .. }) = draw {
                let before = frame.stats().triangles;
                // A shadow follows its caster and does not count as character geometry.
                let (geometry, shadow) = match draws.split_last() {
                    Some((last @ CharacterFrameDraw::Shadow(_), geometry)) => (geometry, Some(last)),
                    _ => (draws.as_slice(), None),
                };
                for draw in geometry {
                    draw.submit(frame, view)?;
                }
                if let Some(lod) = lod {
                    frame.count_character(*lod, before);
                }
                if let Some(shadow) = shadow {
                    shadow.submit(frame, view)?;
                }
            }
            if let (Some(ui), Some((id, _))) = (character_ui, current) {
                frame.finish_character(id, ui.ui);
            }
        }
        frame.character_pass(false);
        Ok(())
    }
}
