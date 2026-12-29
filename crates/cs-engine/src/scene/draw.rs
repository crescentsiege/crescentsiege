//! Shared classic scene preparation for windowed and off-screen rendering.

use std::time::Duration;

use cs_formats::mesh::{Filter, MipFilter};
use cs_pack_core::{AssetId, AssetKind};
use cs_platform::window::PixelSize;
use cs_profile::engine::{items_ui::PreviewFilter, merchant_profile::PreviewLight};
use cs_render::character::CharacterDrawer;
use cs_render::character::shadow::{ShadowGround, ShadowSettings};
use cs_render::passes::{ClassicFrame, ClassicRenderer, ClassicTarget, DrawKind, PreparedScene, ScenePass};
use cs_render::shading::{Camera as RenderCamera, Fog, Light, LightKind, Scene};
use cs_render::{GpuDevice, RenderOptions};
use cs_world::effects::{EffectCamera, EffectSettings, GroundQuery, part::EffectFrame};
use glam::{Mat4, Quat, Vec3};

use crate::assets::{Assets, LOAD_TIMEOUT, Result, TextureGroup};
use crate::scene::benchmark::{BenchCharacter, BenchFrame, CpuStage};
use crate::scene::camera::{Aabb, Camera};
use crate::scene::character::{Character, CharacterDrawContext, CharacterFrameDraw, PoseRequest};
use crate::scene::debug_draw::{DebugViews, LineDrawer, Lines};
use crate::scene::geometry::{Geometry, MeshFrame};
use crate::scene::world::WorldEffects;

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
    /// The filter and mip filter every draw samples with in place of its material's and the profile's.
    pub fixed_sampling: Option<(Filter, MipFilter)>,
    /// The target keeps premultiplied colour and coverage alpha, for compositing ONE/INVSRCALPHA.
    pub premultiplied_alpha: bool,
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
            fixed_sampling: None,
            premultiplied_alpha: false,
        }
    }

    /// IWN-023: a model drawn in a window's area, over a transparent clear at full detail with the world's global
    /// `ambient` and the one point light `light`, sampling its textures by `filter` (Q-2030). Its target holds
    /// premultiplied colour, so that composited ONE/INVSRCALPHA it shows as the model drawn straight over the
    /// window, its blended parts included (Q-2033).
    pub fn area_model(
        camera: &Camera,
        size: PixelSize,
        elapsed: Duration,
        ambient: [f32; 3],
        light: PreviewLight,
        filter: PreviewFilter,
    ) -> Self {
        Self {
            clear: wgpu::Color::TRANSPARENT,
            full_detail: true,
            ambient,
            lights: vec![area_model_light(camera, light)],
            fixed_sampling: match filter {
                // As the windows around it: the nearest texel of each texture's top level as loaded.
                PreviewFilter::Point => Some((Filter::Point, MipFilter::None)),
                // As the world: the profile's `render.filter`, `render.mip_filter` and `render.lod_bias`.
                PreviewFilter::Linear => None,
            },
            premultiplied_alpha: true,
            ..Self::preview(camera, size, elapsed, DebugViews::default())
        }
    }

    /// FAM-032A (Q-2567): this area model lit by the world's directional `light` too (the familiar pages' support
    /// light, ENV-051), with its colours as they are and its direction read with the camera looking along the world's
    /// −z: placed in the camera's horizontal frame as the area model's own light is. A point light adds nothing.
    #[must_use]
    pub fn with_world_light(mut self, camera: &Camera, light: &cs_world::environment::Light) -> Self {
        if let cs_world::environment::LightSource::Directional { direction } = light.source {
            self.lights.push(Light {
                kind: LightKind::Directional {
                    direction: in_camera_frame(camera, direction),
                },
                diffuse: light.diffuse,
                ambient: light.ambient,
                specular: light.specular,
            });
        }
        self
    }

    pub fn clip(&self) -> Mat4 {
        self.camera.projection * self.camera.view
    }
}

/// `[x, y, z]` in the camera's horizontal frame (IWN-023): x right, y the world's up, z towards the camera along the
/// ground. Only the view is pitched; the frame is not (Q-2017). For a camera looking along the world's −z it is the
/// world's own.
fn in_camera_frame(camera: &Camera, [x, y, z]: [f32; 3]) -> Vec3 {
    let forward = camera.forward();
    let ground = Vec3::new(forward.x, 0.0, forward.z).normalize_or_zero();
    let right = Vec3::new(-ground.z, 0.0, ground.x);
    right * x + Vec3::Y * y - ground * z
}

/// An area model's point light (IWN-023), placed from the model's origin in the camera's horizontal frame: x right,
/// y the world's up, z towards the camera along the ground. Only the view is pitched; the light is not (Q-2017). Its
/// colour is its diffuse only, with no specular or ambient term of its own (Q-2030).
fn area_model_light(camera: &Camera, settings: PreviewLight) -> Light {
    let [_, r, g, b] = settings.colour.to_be_bytes();
    Light {
        kind: LightKind::Point {
            position: in_camera_frame(camera, settings.position),
            attenuation: [settings.attenuation, 0.0, 0.0],
            range: settings.range,
        },
        diffuse: [r, g, b].map(|channel| f32::from(channel) / 255.0),
        ambient: [0.0; 3],
        specular: [0.0; 3],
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
        self.prepare_scene(size, assets, objects, view, grid, None, None)
    }

    /// Prepare an object preview with the view's lights shared across the rendered parts.
    pub fn prepare_lit(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        objects: &mut [Object],
        view: &View,
    ) -> Result<PreparedScene> {
        self.prepare_scene(size, assets, objects, view, 0, Some(&view.lights), None)
    }

    /// [`Self::prepare_lit`], with the characters' weapon glows and attached effects drawn from `effects`, which holds
    /// them, as the world draws them (GST-114A, Q-2278): seen from `camera`, the view's own, after its draws.
    pub(crate) fn prepare_lit_with_effects(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        objects: &mut [Object],
        view: &View,
        effects: CharacterEffects<'_>,
    ) -> Result<PreparedScene> {
        self.prepare_scene(size, assets, objects, view, 0, Some(&view.lights), Some(effects))
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_scene(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        objects: &mut [Object],
        view: &View,
        grid: i32,
        lights: Option<&[Light]>,
        effects: Option<CharacterEffects<'_>>,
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
        // The characters' attached effects and glows from where their host's update left them, as the world draws
        // them: rebuilt for this camera, nothing advancing.
        let effects = effects.map(|effects| {
            let CharacterEffects {
                effects,
                camera,
                settings,
                ground,
            } = effects;
            let frame = EffectFrame {
                camera: &camera,
                ground,
                detail: settings.detail,
            };
            let primitives = effects.character_primitives();
            primitives.clear();
            for object in objects.iter_mut() {
                if let Preview::Character(character) = &mut object.preview {
                    character.refresh_effects(frame);
                    character.draw_effects(frame, settings, primitives);
                }
            }
            effects.prepare_characters(&assets.gpu, false)
        });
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
        if let Some((filter, mip_filter)) = view.fixed_sampling {
            frame.use_fixed_sampling(filter, mip_filter);
        }
        if view.premultiplied_alpha {
            frame.use_premultiplied_alpha();
        }
        draws.submit(&mut frame, &view)?;
        if let Some(effects) = effects {
            effects.submit_other(&mut frame)?;
        }
        let grid = grid_lines.upload(&assets.gpu);
        let lines = lines.upload(&assets.gpu);
        Ok(target.prepare(frame, view.clear, |stage, pass| match stage {
            ScenePass::Shapes => self.lines.draw(pass, &grid),
            ScenePass::WorldUi => self.lines.draw(pass, &lines),
            _ => {}
        })?)
    }
}

/// The effects a [`SceneRenderer`] draws with its characters ([`SceneRenderer::prepare_lit_with_effects`]): the
/// effects holding the characters' glows and attached effects, the camera and settings they are drawn with, and the
/// ground under them.
pub(crate) struct CharacterEffects<'a> {
    pub effects: &'a mut WorldEffects,
    pub camera: EffectCamera,
    pub settings: EffectSettings,
    pub ground: &'a dyn GroundQuery,
}

impl CharacterEffects<'_> {
    /// The effect camera of `view`'s camera, with `near` its near plane, for a target of `size`.
    pub(crate) fn camera(view: &View, size: PixelSize, near: f32) -> EffectCamera {
        let rotation = glam::Mat3::from_mat4(view.camera.view).transpose();
        let direction = -rotation.z_axis;
        EffectCamera {
            eye: view.camera.eye,
            look_at: view.camera.eye + direction,
            direction,
            rotation,
            near,
            far: view.camera.far,
            vertical_fov: view.fov,
            aspect: Some(size.width as f32 / size.height.max(1) as f32),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn lamp() -> PreviewLight {
        PreviewLight {
            position: [0.0, 2.0, 10.0],
            colour: 0xFFDC_FFDC,
            attenuation: 0.5,
            range: 100.0,
        }
    }

    /// A camera in front of the origin looking back along z, with an orthographic view `height` metres high.
    fn front_camera(height: f32) -> Camera {
        Camera {
            target: Vec3::ZERO,
            distance: 3.0,
            far: 6.0,
            yaw: std::f32::consts::PI,
            pitch: 0.0,
            orthographic_height: Some(height),
            ..Camera::default()
        }
    }

    /// IWN-023, Q-2030: `point` samples the nearest texel of the top level with no mipmaps; `linear` leaves the
    /// world's sampling. The one light's colour is its diffuse only.
    #[test]
    fn iwn_023_area_model_samples_by_its_filter_and_lights_with_diffuse_only() {
        let camera = front_camera(2.0);
        let size = PixelSize::new(16, 16);
        let view = |filter| View::area_model(&camera, size, Duration::ZERO, [0.1; 3], lamp(), filter);
        assert_eq!(
            view(PreviewFilter::Point).fixed_sampling,
            Some((Filter::Point, MipFilter::None))
        );
        assert_eq!(view(PreviewFilter::Linear).fixed_sampling, None);
        let view = view(PreviewFilter::Point);
        // Q-2033: the target holds premultiplied colour over a transparent black clear.
        assert!(view.premultiplied_alpha);
        assert!(!View::preview(&camera, size, Duration::ZERO, DebugViews::default()).premultiplied_alpha);
        assert_eq!(view.clear, wgpu::Color::TRANSPARENT);
        assert!(view.full_detail);
        assert_eq!(view.ambient, [0.1; 3]);
        assert!(view.fog.is_none());
        let [light] = view.lights.as_slice() else {
            panic!("one light");
        };
        assert_eq!(light.diffuse, [220.0 / 255.0, 1.0, 220.0 / 255.0]);
        assert_eq!(light.specular, [0.0; 3]);
        assert_eq!(light.ambient, [0.0; 3]);
    }

    /// FAM-032A (Q-2567): a world directional light added to an area model keeps its colours, and its direction is
    /// read in the camera's horizontal frame: as it is for a camera looking along the world's −z, turned with a camera
    /// looking along +x, and not pitched with the view. A point light adds nothing.
    #[test]
    fn fam_032a_a_world_light_lights_an_area_model_in_the_camera_s_frame() {
        use cs_world::environment::{Light as WorldLight, LightSource};

        let support = WorldLight {
            source: LightSource::Directional {
                direction: [0.0, -0.6, 0.8],
            },
            diffuse: [0.25, 0.5, 0.75],
            ambient: [0.1, 0.2, 0.3],
            specular: [0.0; 3],
        };
        let size = PixelSize::new(16, 16);
        let lit = |camera: &Camera| {
            View::area_model(
                camera,
                size,
                Duration::ZERO,
                [0.0; 3],
                lamp(),
                PreviewFilter::Point,
            )
            .with_world_light(camera, &support)
        };
        let direction = |view: &View| {
            let [_, light] = view.lights.as_slice() else {
                panic!("the area model's light and the world's");
            };
            assert_eq!(
                (light.diffuse, light.ambient, light.specular),
                (support.diffuse, support.ambient, support.specular)
            );
            let LightKind::Directional { direction } = light.kind else {
                panic!("a directional light");
            };
            direction
        };
        let along_minus_z = direction(&lit(&front_camera(2.0)));
        assert!(
            (along_minus_z - Vec3::new(0.0, -0.6, 0.8)).length() < 1e-5,
            "{along_minus_z:?}"
        );
        let pitched = direction(&lit(&Camera {
            pitch: -0.4,
            ..front_camera(2.0)
        }));
        assert!((pitched - along_minus_z).length() < 1e-5, "{pitched:?}");
        let along_x = direction(&lit(&Camera {
            yaw: std::f32::consts::FRAC_PI_2,
            ..front_camera(2.0)
        }));
        assert!(
            (along_x - Vec3::new(-0.8, -0.6, 0.0)).length() < 1e-5,
            "{along_x:?}"
        );
        let point = WorldLight {
            source: LightSource::Point {
                position: [0.0; 3],
                range: 10.0,
                attenuation: [1.0, 0.0, 0.0],
            },
            ..support
        };
        let camera = front_camera(2.0);
        let view = View::area_model(
            &camera,
            size,
            Duration::ZERO,
            [0.0; 3],
            lamp(),
            PreviewFilter::Point,
        )
        .with_world_light(&camera, &point);
        assert_eq!(view.lights.len(), 1);
    }

    #[cfg(feature = "gpu")]
    mod gpu {
        use std::sync::Arc;

        use cs_formats::gltf::{
            AccessorData, AccessorSpec, CS_MATERIAL, ElementType, GlbBuilder, Mesh, Node, Primitive, Scene,
        };
        use cs_formats::mesh::{Material, TextureSource};
        use cs_formats::texture::{
            ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
            WriteTexture, write,
        };
        use cs_pack_core::Limits;
        use cs_platform::config::{Player, Registry};
        use cs_platform::window::RgbaImage;
        use cs_render::settings::{RenderSettings, config_keys};
        use cs_render::{GpuDevice, OffscreenTarget};

        use super::*;
        use crate::assets::{RuntimeProfile, supported_formats};

        const TEXTURE: &str = "textures/preview_mips.ktx2";
        const SIZE: PixelSize = PixelSize::new(16, 16);

        /// A 64 × 64 texture whose top level is a black and white checker of 4-texel squares and whose every
        /// lower level is flat grey, so that any mip below the top shows as grey.
        fn mipped_checker() -> Vec<u8> {
            let levels: Vec<Vec<u8>> = (0..7)
                .map(|level| {
                    let side = 64_usize >> level;
                    (0..side * side)
                        .flat_map(|at| {
                            let (x, y) = (at % side / 4, at / side / 4);
                            let value = match level {
                                0 if (x + y) % 2 == 0 => 255,
                                0 => 0,
                                _ => 128,
                            };
                            [value, value, value, 255]
                        })
                        .collect()
                })
                .collect();
            let levels: Vec<&[u8]> = levels.iter().map(Vec::as_slice).collect();
            write(&WriteTexture {
                info: TextureInfo {
                    width: 64,
                    height: 64,
                    shape: TextureShape::D2,
                    payload: Payload::Native(PixelFormat::Rgba8),
                    color_space: ColorSpace::Srgb,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: Metadata::default(),
                },
                supercompression: Supercompression::None,
                levels: &levels,
                global_data: &[],
            })
            .unwrap()
        }

        /// A two-sided 1 m quad on the origin facing +z, with normals and UVs across the whole texture, drawn with
        /// `material`.
        fn quad(material: &Material) -> Vec<u8> {
            let mut builder = GlbBuilder::new();
            let corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
            let positions = corners.iter().flat_map(|&[x, y]| [x, y, 0.0]).collect();
            let position = builder
                .add_accessor(
                    AccessorSpec::new(AccessorData::F32(positions), ElementType::Vec3)
                        .vertex()
                        .bounds(),
                )
                .unwrap();
            let normal = builder
                .add_accessor(
                    AccessorSpec::new(AccessorData::F32([0.0, 0.0, 1.0].repeat(4)), ElementType::Vec3)
                        .vertex(),
                )
                .unwrap();
            let uvs = corners.iter().flat_map(|&[x, y]| [x + 0.5, 0.5 - y]).collect();
            let uv = builder
                .add_accessor(AccessorSpec::new(AccessorData::F32(uvs), ElementType::Vec2).vertex())
                .unwrap();
            let indices = builder
                .add_accessor(
                    AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
                )
                .unwrap();
            let mut primitive = Primitive::default();
            primitive.attributes.insert("POSITION".into(), position);
            primitive.attributes.insert("NORMAL".into(), normal);
            primitive.attributes.insert("TEXCOORD_0".into(), uv);
            primitive.indices = Some(indices);
            let mut gltf_material = cs_formats::gltf::Material::default();
            gltf_material
                .extensions
                .insert(CS_MATERIAL.into(), material.to_json());
            builder.document_mut().materials.push(gltf_material);
            builder.require_extension(CS_MATERIAL);
            primitive.material = Some(0);
            let document = builder.document_mut();
            let mut mesh = Mesh::default();
            mesh.primitives.push(primitive);
            document.meshes.push(mesh);
            let mut node = Node::default();
            node.mesh = Some(0);
            document.nodes.push(node);
            let mut scene = Scene::default();
            scene.nodes.push(0);
            document.scenes.push(scene);
            builder.finish().unwrap()
        }

        /// The synthetic package with `meshes` added, opened on a headless device.
        fn assets_with(meshes: &[(&str, &Material)]) -> (tempfile::TempDir, Assets, RenderOptions) {
            let folder = tempfile::tempdir().unwrap();
            cs_testdata::generate(folder.path()).unwrap();
            std::fs::write(folder.path().join(TEXTURE), mipped_checker()).unwrap();
            for (id, material) in meshes {
                std::fs::write(folder.path().join(id), quad(material)).unwrap();
            }
            let resolver = Arc::new(
                cs_pack::load_folder(folder.path(), None, &Limits::default(), &supported_formats()).unwrap(),
            );
            let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
            let config = Registry::<Player>::new(config_keys())
                .unwrap()
                .load_with_env(Default::default(), &Default::default(), &[])
                .unwrap();
            let render = RenderSettings::from_config(&config).unwrap();
            let options = render.render_options(profile.render);
            let assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();
            (folder, assets, options)
        }

        /// Draws the mesh `id` as an area model of `filter` into a [SIZE] target and reads it back.
        fn draw(assets: &mut Assets, options: RenderOptions, id: &str, filter: PreviewFilter) -> RgbaImage {
            let preview = Preview::load(assets, &id.parse().unwrap(), AssetKind::Mesh).unwrap();
            let mut objects = [Object::from(preview)];
            let view = View::area_model(&front_camera(1.0), SIZE, Duration::ZERO, [0.0; 3], lamp(), filter);
            let mut renderer = SceneRenderer::new(&assets.gpu, options).unwrap();
            let mut output = OffscreenTarget::with_device(&assets.gpu, SIZE, options).unwrap();
            let prepared = renderer.prepare_lit(SIZE, assets, &mut objects, &view).unwrap();
            output.render(view.clear, |pass| prepared.present(pass)).unwrap();
            output.read_back().unwrap()
        }

        fn pixels(image: &RgbaImage) -> Vec<[u8; 4]> {
            image.rgba.as_chunks::<4>().0.to_vec()
        }

        /// IWN-023, Q-2030: drawn four texels to a pixel, where the world's filter takes a lower mip, `point` shows
        /// the top level's black and white texels unblended, one square to a pixel; `linear` shows the filtered
        /// grey of the lower mips.
        #[test]
        fn iwn_023_point_preview_samples_the_top_level_unblended_and_linear_as_the_world() {
            let mut material = Material::default();
            material.lit = false;
            material.two_sided = true;
            material.texture = TextureSource::Single(TEXTURE.into());
            let (_folder, mut assets, options) = assets_with(&[("meshes/preview_checker.glb", &material)]);
            assert_eq!(
                assets.profile.material.mip_filter,
                MipFilter::Linear,
                "the world takes mips"
            );

            let point = pixels(&draw(
                &mut assets,
                options,
                "meshes/preview_checker.glb",
                PreviewFilter::Point,
            ));
            for (at, pixel) in point.iter().enumerate() {
                let (x, y) = (at % SIZE.width as usize, at / SIZE.width as usize);
                let expected = if (x + y) % 2 == 0 { 255 } else { 0 };
                assert_eq!(
                    *pixel,
                    [expected, expected, expected, 255],
                    "point ({x}, {y}): {point:?}"
                );
            }

            let linear = pixels(&draw(
                &mut assets,
                options,
                "meshes/preview_checker.glb",
                PreviewFilter::Linear,
            ));
            let grey = linear[0];
            assert!((40..=215).contains(&grey[0]) && grey[3] == 255, "{grey:?}");
            assert!(
                linear
                    .iter()
                    .all(|pixel| pixel.iter().zip(grey).all(|(a, b)| a.abs_diff(b) <= 2)),
                "linear: {linear:?}"
            );
        }

        /// IWN-023, Q-2030: the preview's light has no specular term, so a shiny material shows no highlight and
        /// draws as the same material without its shine.
        #[test]
        fn iwn_023_a_shiny_preview_model_shows_no_highlight() {
            let mut matte = Material::default();
            matte.diffuse = [0.2, 0.2, 0.2, 1.0];
            matte.ambient = [0.0, 0.0, 0.0, 1.0];
            matte.two_sided = true;
            let mut shiny = matte.clone();
            shiny.specular = [1.0; 4];
            shiny.specular_power = 8.0;
            let (_folder, mut assets, options) = assets_with(&[
                ("meshes/preview_matte.glb", &matte),
                ("meshes/preview_shiny.glb", &shiny),
            ]);
            let matte = pixels(&draw(
                &mut assets,
                options,
                "meshes/preview_matte.glb",
                PreviewFilter::Point,
            ));
            let shiny = pixels(&draw(
                &mut assets,
                options,
                "meshes/preview_shiny.glb",
                PreviewFilter::Point,
            ));
            let centre = (SIZE.height / 2 * SIZE.width + SIZE.width / 2) as usize;
            // The diffuse light reaches the model...
            assert!(matte[centre][1] > 40, "{:?}", matte[centre]);
            // ...and the shine adds nothing to it.
            for (at, (shiny, matte)) in shiny.iter().zip(&matte).enumerate() {
                assert!(
                    shiny.iter().zip(matte).all(|(a, b)| a.abs_diff(*b) <= 1),
                    "pixel {at}: shiny {shiny:?}, matte {matte:?}"
                );
            }
        }
    }
}
