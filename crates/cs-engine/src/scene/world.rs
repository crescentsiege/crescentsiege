//! Zone loading, simulation and draw preparation for interactive and off-screen worlds.

mod audio;
mod controls;
mod effects;
mod resources;

use std::{collections::BTreeMap, num::NonZeroU8, time::Duration};

use cs_audio::{SoundLog, game::music::ZoneMusicInput, listener::Listener};
use cs_platform::window::PixelSize;
use cs_render::RenderOptions;
use cs_render::character::CharacterDrawer;
use cs_render::character::shadow::{ShadowGround, ShadowSettings};
use cs_render::mesh::MeshVertexLayout;
use cs_render::passes::{ClassicRenderer, ClassicTarget, PreparedScene, ScenePass};
use cs_render::shading::{Camera as RenderCamera, CameraSettings};
use cs_render::world::{
    birds::ZoneBirds,
    flags::{FlagSettings, ZoneFlags},
    objects::{
        CachedLightSlots, CellRange, DebugViews, SceneLighting, ShapeRenderSettings, ZoneDebugGeometry,
        ZoneDebugRenderer, ZoneObjects,
    },
    sky::{EnvironmentRenderer, SkySettings},
    terrain::{TerrainDraw, TerrainRenderSettings, WorldView},
    water::{MissingCaustics, WaterDraw},
};
use cs_world::assembly::{self, Areas, WorldEnvironment, ZoneAssets};
use cs_world::collision::{CollisionSettings, ZoneCollision};
use cs_world::effects::{
    EffectCamera,
    ground::TerrainGround,
    part::EffectFrame,
    random::{Pcg32, streams},
    request::EffectSound,
};
use cs_world::environment::{
    Camera as EnvironmentCamera, Date, FogCurve, Frame as EnvironmentFrame, PresentationRandom, ServerTime,
    WeatherState,
};
use cs_world::terrain::Terrain;
use cs_world::water::WaterSettings;
use cs_world::zone::{AreaSettings, BirdRates, ObjectLink, ZoneRow, Zones};
use glam::{Mat3, Vec2, Vec3, Vec3Swizzles};

use super::entities::character_culling;
use crate::assets::{Assets, Result};
use crate::capture::model::{CaptureDate, Omit, Settle, Weather};
use crate::front_scene::SelectZone;
use crate::scene::benchmark::{BenchFrame, CpuStage};
use crate::scene::camera::{Camera, CameraMode};
use crate::scene::debug_draw::{DebugViews as PreviewDebug, LineDrawer, Lines};
use crate::scene::draw::{Object, ObjectDraws, Preview, SceneShadows, View};
use audio::{AudioFrame, WorldAudio, player_listener};
pub use controls::{WorldControlEdits, WorldControlState, WorldControls};
pub use effects::{EffectPreload, EffectState, PreloadProgress, PreparedEffects, WorldEffects};
use resources::{EnvironmentTextures, Preloads, ZoneResources, read};

pub use resources::load_zones as zones_for_release;

/// Inputs for staging a zone entry.
#[derive(Debug)]
pub struct WorldEntry<'a> {
    pub options: RenderOptions,
    pub size: PixelSize,
    pub preserve_camera: bool,
    pub capture: Option<CaptureWorld>,
    pub objects: &'a [Object],
}

/// Recorded camera and environment state for a world capture.
#[derive(Debug, Clone, Copy)]
pub struct CaptureWorld {
    pub view: RenderCamera,
    pub environment_camera: EnvironmentCamera,
    pub lens: CameraSettings,
    pub view_distance: Option<u16>,
    pub date: CaptureDate,
    pub time: u32,
    pub weather: Weather,
    pub settle: Settle,
    pub fog_start: f64,
}

/// Which characters in a scene may cast shadows this frame.
#[derive(Debug, Default, Clone, Copy)]
pub enum CharacterShadows {
    /// World characters use their profile settings and the world ground query.
    #[default]
    World,
    Disabled,
    /// Only the character in view casts a shadow. The floor is the slot's terrain.
    Select {
        object_index: usize,
        settings: ShadowSettings,
    },
}

/// Live entity draw settings. Controllers are already advanced by the world screen.
#[derive(Debug, Default, Clone, Copy)]
pub struct WorldCharacterDraw {
    pub nearby: usize,
    pub limit: Option<usize>,
    pub own: Option<usize>,
    pub selected: Option<usize>,
}

/// Per-frame objects and overrides for a live or recorded world.
#[derive(Debug, Default)]
pub struct WorldFrame<'a> {
    pub objects: &'a mut [Object],
    /// Complete snapshot of the current flag-slot overrides.
    pub flag_emblems: &'a [(NonZeroU8, cs_world::zone::Emblem)],
    pub bench: Option<BenchFrame<'a>>,
    pub fixed: bool,
    pub reduced_detail: bool,
    pub character_draw: Option<WorldCharacterDraw>,
    pub character_ui: Option<super::draw::CharacterUi<'a>>,
    pub hide_effects: bool,
    pub world_categories: bool,
    pub target_marker: Option<&'a cs_render::hud::marker::PreparedMarker<'a>>,
    pub character_shadows: CharacterShadows,
    pub elapsed: Option<Duration>,
    /// Exact fixed step for REF-014 captures. Zero redraws the current effect state.
    pub effect_step: Option<f32>,
    /// ENG-012 (Q-1642): the frame loop's draw pass (F9), whose steps have already advanced the effects this frame
    /// (`settle_effects`). The effects only rebuild their draw data from the final camera: no time passes and
    /// nothing emits, grows or starts.
    pub draw_only: bool,
    pub omit: &'a [Omit],
    pub listener: Option<Listener>,
    /// Sounds and music for a world on its private mixer, such as a capture. A world on its host's
    /// mixer takes them from `WorldScene::queue_gameplay_audio`.
    pub effect_sounds: &'a [EffectSound],
    pub music: ZoneMusicInput,
    /// GST-040A: screen images drawn after the clear and before the sky and any other 3D.
    pub images: Option<&'a crate::front_scene::PreparedImages>,
}

/// The assembled state and render resources for an entered zone.
#[derive(Debug)]
pub struct WorldScene {
    id: u32,
    view_factor: f32,
    weather_lock: Option<u8>,
    preloads: Preloads,
    elapsed: f64,
    environment: WorldEnvironment,
    environment_textures: EnvironmentTextures,
    zone: DrawZone,
    sky: EnvironmentRenderer,
    classic: ClassicRenderer,
    target: Option<ClassicTarget>,
    debug_renderer: ZoneDebugRenderer,
    wire_renderer: LineDrawer,
    controls: WorldControls,
    lens: CameraSettings,
    capture: Option<CaptureWorld>,
    characters: Option<CharacterDrawer>,
    entity_links: BTreeMap<u32, ObjectLink>,
    audio: Option<WorldAudio>,
    gameplay_audio: Option<(Vec<EffectSound>, ZoneMusicInput)>,
    audio_step: AudioStep,
    /// The own character's feet height, the reference of a ground board's step limit (FXR-061A).
    own_feet: Option<f32>,
    pub(crate) select: Option<SelectZone>,
}

/// What a hosted world's next audio update takes from the frames prepared since the last one.
#[derive(Debug, Default, Clone, Copy)]
struct AudioStep {
    elapsed: Duration,
    listener: Listener,
    eye: [f32; 3],
}

#[derive(Debug)]
struct DrawZone {
    resources: ZoneRuntime,
    effects: WorldEffects,
    terrain: TerrainDraw,
    water: WaterDraw,
    collision: ZoneCollision,
    collision_settings: CollisionSettings,
    areas: Areas,
    debug: Option<(DebugViews, ZoneDebugGeometry)>,
    /// ENG-100's bird stream (ZON-080), which the next zone's birds carry on drawing from.
    bird_random: Pcg32,
    /// ENG-100's sway stream: the placed objects' and birds' sway draws (MESH-042), carried on by the next zone.
    sway_random: Pcg32,
}

#[derive(Debug)]
struct ZoneStages<'a> {
    objects: ZoneObjects<'a>,
    birds: ZoneBirds<'a>,
    flags: ZoneFlags<'a>,
    lights: CachedLightSlots<'a>,
}

self_cell::self_cell! {
    struct ZoneRuntime {
        owner: ZoneResources,
        #[covariant]
        dependent: ZoneStages,
    }
    impl {Debug}
}

impl WorldScene {
    /// The authored zone used by this scene's world and HUD.
    pub fn zone_asset(&self) -> &cs_formats::zone::Zone {
        &self.zone.resources.borrow_owner().zone
    }

    /// Stage all mandatory loads before committing a selection (ZON-091).
    pub fn enter(
        current: &mut Option<Self>,
        zones: &Zones,
        id: u32,
        assets: &mut Assets,
        camera: &mut Camera,
        entry: WorldEntry<'_>,
    ) -> Result<()> {
        Self::enter_with(current, zones, id, assets, camera, entry, None)
    }

    pub(crate) fn enter_with(
        current: &mut Option<Self>,
        zones: &Zones,
        id: u32,
        assets: &mut Assets,
        camera: &mut Camera,
        entry: WorldEntry<'_>,
        select: Option<SelectZone>,
    ) -> Result<()> {
        if current.as_ref().is_some_and(|scene| scene.id == id) {
            return Ok(());
        }
        let row = zones.get(id).ok_or_else(|| format!("unknown zone ID {id}"))?;
        let previous_row = current.as_ref().and_then(|old| zones.get(old.id));
        let same_environment = previous_row
            .as_ref()
            .is_some_and(|old| old.environment == row.environment);
        let preloads = if select.is_some() {
            Preloads::default()
        } else {
            Preloads::load(assets, &row)?
        };
        if let Some(scene) = current.as_mut()
            && previous_row
                .as_ref()
                .is_some_and(|old| old.shares_world_with(&row))
        {
            scene.environment.change_row(&row)?;
            if let Some(audio) = &mut scene.audio {
                audio.enter_zone(&row, &scene.zone.resources.borrow_owner().zone, false);
            }
            scene.id = id;
            scene.view_factor = row.view_factor;
            scene.weather_lock = row.weather_lock;
            scene.preloads = preloads;
            assets.prune();
            return Ok(());
        }

        let zone = ZoneAssets::load(&row, &assets.profile.profile, |id, kind| read(assets, id, kind))?;
        let mut next_camera = if entry.preserve_camera || select.is_some() {
            camera.clone()
        } else {
            camera_at(&zone.terrain, 0.0, false)?
        };
        if next_camera.mode == CameraMode::Orbit {
            next_camera.toggle_mode();
        }
        let mut capture = entry.capture;
        let lens = if let Some(select) = &select {
            select.lens
        } else {
            capture.as_ref().map_or_else(
                || CameraSettings::from_profile(&assets.profile.profile),
                |capture| capture.lens,
            )
        };
        let mut controls = current.as_ref().map_or_else(
            || WorldControls::from_profile(&assets.profile.profile),
            |old| old.controls,
        );

        if let Some(select) = &select {
            controls.set_distance(select.view_distance);
        } else if let Some(capture) = &capture {
            controls.set_distance(capture.view_distance);
        }
        let new_environment = if same_environment {
            None
        } else {
            let input = assembly::EnvironmentAsset::load(&row, &assets.profile.profile, |id, kind| {
                read(assets, id, kind)
            })?;
            if let Some(capture) = &mut capture {
                capture.fog_start = f64::from(input.data.fog.start);
            }
            let textures = EnvironmentTextures::load(assets, &input.data)?;
            // Leave capture weather at base until the server-style time setup has run.
            let mut initial_row = row;
            if capture.is_some() {
                initial_row.weather_lock = None;
            }
            let mut state = WorldEnvironment::load(
                input,
                &initial_row,
                capture.as_ref().map_or_else(
                    || {
                        select.as_ref().map_or_else(
                            || environment_camera(&next_camera),
                            SelectZone::environment_camera,
                        )
                    },
                    |capture| capture.environment_camera,
                ),
                current.as_ref().map(|old| &old.environment),
                assets.presentation_seed,
            )?;
            if current.is_none() {
                state.runtime.carry_visibility(assets.visibility.get());
            }
            if let Some(capture) = &mut capture {
                capture.start(&mut state, &row)?;
            } else {
                state.runtime.set_clock_scale(controls.clock_scale)?;
            }
            if let Some(hour) = select.as_ref().and_then(|scene| scene.time_of_day) {
                let mut holds = row.environment_holds();
                holds.clock_lock = Some(hour.rem_euclid(24.0) * f64::from(state.day_length) / 24.0);
                holds.clock_lock_date = Some(
                    holds
                        .clock_lock_date
                        .unwrap_or_else(|| state.runtime.clock().date()),
                );
                state.runtime.change_zone(holds)?;
            }
            Some((state, textures))
        };
        let environment = new_environment
            .as_ref()
            .map(|(env, _)| env)
            .or_else(|| current.as_ref().map(|old| &old.environment))
            .ok_or("no world environment")?;
        let unscaled = controls.unscaled_far(row.view_factor);
        let visibility = capture.as_ref().map_or_else(
            || environment.runtime.visibility_after(0.0),
            |_| capture_visibility(environment),
        );
        let far = (unscaled * visibility) as f32;
        next_camera.fov_y_deg = lens.fov_y.to_degrees();
        next_camera.near = lens.near;
        next_camera.far = far;
        // Water warm-up needs a culling view before the first rendered frame. Use the viewer's
        // current aspect so its visibility-dependent mode sees the same horizontal frustum.
        let pixels = cs_render::settings::pixel_center_offset(&assets.profile.profile);
        let initial = if let Some(select) = &select {
            select.camera(entry.size, pixels, far)?
        } else if let Some(capture) = &capture {
            capture.camera(entry.size, pixels, far)?
        } else {
            render_camera(&next_camera, lens, entry.size, pixels)?
        };
        // ENG-100: every generator is seeded with the resolved `effects.seed`; the bird and sway streams carry on
        // from the zone before.
        let seed = assets.presentation_seed;
        let carried = current.as_ref().map_or_else(
            || (Pcg32::new(seed, streams::BIRDS), Pcg32::new(seed, streams::SWAY)),
            |old| (old.zone.bird_random.clone(), old.zone.sway_random.clone()),
        );
        let zone = DrawZone::load(
            zone,
            assets,
            WorldView::new(initial),
            seed,
            carried,
            entry.objects,
            select.is_none(),
        )?;

        if let Some((environment, environment_textures)) = new_environment {
            let gpu = &assets.gpu;
            let profile = &assets.profile.profile;
            let options = entry.options;
            let sky = EnvironmentRenderer::new(gpu, options, SkySettings::from_profile(profile))?;
            let classic = ClassicRenderer::with_vertex_layout(gpu, options, MeshVertexLayout::LAYOUT)?;
            let debug_renderer = ZoneDebugRenderer::new(gpu, options)?;
            let mut audio = if capture.is_some() {
                None
            } else if let Some(mut audio) = current.as_mut().and_then(|scene| scene.audio.take()) {
                audio.change_environment();
                Some(audio)
            } else {
                Some(WorldAudio::load(assets, seed)?)
            };
            if let Some(audio) = &mut audio {
                // The character-selection scene plays on the front end's mixer (AUD-001, AUD-063).
                if select.is_some() {
                    audio.host();
                }
                audio.enter_zone_with_tracks(
                    &row,
                    &zone.resources.borrow_owner().zone,
                    true,
                    select.is_none(),
                );
            }
            *current = Some(Self {
                id,
                view_factor: row.view_factor,
                weather_lock: row.weather_lock,
                preloads,
                elapsed: 0.0,
                environment,
                environment_textures,
                zone,
                sky,
                classic,
                target: None,
                debug_renderer,
                wire_renderer: LineDrawer::new(gpu, options),
                controls,
                lens,
                capture,
                characters: None,
                entity_links: BTreeMap::new(),
                audio,
                gameplay_audio: None,
                audio_step: AudioStep::default(),
                own_feet: None,
                select,
            });
        } else if let Some(scene) = current.as_mut() {
            scene.environment.change_row(&row)?;
            if let Some(audio) = &mut scene.audio {
                audio.enter_zone(&row, &zone.resources.borrow_owner().zone, true);
            }
            let mut old = std::mem::replace(&mut scene.zone, zone);
            scene.zone.effects.carry_from(&mut old.effects);
            scene.id = id;
            scene.view_factor = row.view_factor;
            scene.weather_lock = row.weather_lock;
            scene.preloads = preloads;
        }
        *camera = next_camera;
        assets.prune();
        Ok(())
    }

    /// Apply a recorded camera without changing the zone or the placed objects.
    pub fn set_capture_camera(
        &mut self,
        (view, lens, environment_camera): (RenderCamera, CameraSettings, EnvironmentCamera),
    ) {
        if let Some(capture) = &mut self.capture {
            capture.view = view;
            capture.lens = lens;
            capture.environment_camera = environment_camera;
            self.lens = lens;
        }
    }

    pub fn enable_capture_audio(
        &mut self,
        assets: &Assets,
        row: &ZoneRow<'_>,
        effects: Option<bool>,
    ) -> Result<()> {
        let mut audio = WorldAudio::load(assets, assets.presentation_seed)?;
        if let Some(enabled) = effects {
            audio.set_effects_enabled(enabled);
        }
        audio.enter_zone(row, self.zone_asset(), true);
        self.audio = Some(audio);
        Ok(())
    }

    pub fn effect_counts(&self) -> (usize, u64) {
        self.zone.effects.counts()
    }

    pub fn voice_counts(&self) -> Option<(usize, u64)> {
        self.audio.as_ref().and_then(WorldAudio::voice_counts)
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn terrain(&self) -> &Terrain {
        self.zone.terrain.terrain()
    }

    /// Applies the store's current event ownership to the live zone objects (ZON-032).
    pub fn sync_entity_links(&mut self, links: BTreeMap<u32, ObjectLink>) -> Result<()> {
        self.sync_entity_object_motions(links, |_, _| None)
    }

    pub fn sync_entity_object_motions<'m>(
        &mut self,
        links: BTreeMap<u32, ObjectLink>,
        mut motion: impl FnMut(u16, u32) -> Option<cs_world::zone::ObjectMotion<'m>>,
    ) -> Result<()> {
        self.zone.resources.with_dependent_mut(|_, stages| {
            for (&event, previous) in &self.entity_links {
                if !links.contains_key(&event) {
                    stages.objects.unlink(event, previous.entity);
                }
            }
            for (&event, link) in &links {
                if self.entity_links.get(&event) != Some(link) {
                    stages.objects.link(event, link.entity, link.state, &mut motion)?;
                }
            }
            Ok::<_, cs_world::zone::ObjectError>(())
        })?;
        self.entity_links = links;
        Ok(())
    }

    pub fn zone_objects(&self) -> &cs_render::world::objects::ZoneObjects<'_> {
        &self.zone.resources.borrow_dependent().objects
    }

    pub fn movement_geometry<'a>(
        &'a self,
        camera: Vec3,
        characters: &'a [cs_world::movement::CharacterContact<'a>],
        npc_other_nation_only: bool,
    ) -> cs_world::movement::ZoneGeometry<'a> {
        cs_world::movement::ZoneGeometry {
            terrain: self.terrain(),
            collision: &self.zone.collision,
            settings: &self.zone.collision_settings,
            objects: self.zone.resources.borrow_dependent().objects.placements(),
            camera,
            characters,
            npc_other_nation_only,
        }
    }

    /// The live world's 3D camera as drawn: its lens with REN-028's pixel-centre shift (`render.pixel_center_offset`).
    /// What must agree with the drawn geometry, such as a point a press lands on through the pick, uses it.
    pub fn render_camera(
        &self,
        camera: &Camera,
        size: PixelSize,
        profile: &cs_profile::Profile,
    ) -> Result<RenderCamera> {
        render_camera(
            camera,
            self.lens,
            size,
            cs_render::settings::pixel_center_offset(profile),
        )
    }

    /// HUD-014 (Q-2034): the view world-space text (plates, balloons, floating numbers) projects its anchors through,
    /// the live world's view and projection without REN-028's pixel-centre shift: the UI is not shifted.
    pub fn world_text_view(
        &self,
        camera: &Camera,
        size: PixelSize,
    ) -> Result<cs_render::hud::world_text::View> {
        let camera = render_camera(camera, self.lens, size, 0.0)?;
        Ok(cs_render::hud::world_text::View::new(camera, size))
    }

    /// The live world's character view (camera and field of view) for culling outside a draw,
    /// such as ENT-110's crowding sum.
    pub fn character_view(
        &self,
        camera: &Camera,
        size: PixelSize,
        profile: &cs_profile::Profile,
    ) -> Result<View> {
        let mut view = View::preview(camera, size, Duration::ZERO, PreviewDebug::default());
        view.camera = self.render_camera(camera, size, profile)?;
        view.fov = self.lens.fov_y;
        Ok(view)
    }

    /// ENG-012 (Q-1655), ANI-050: the character view of a scene's update step (F6) for the characters it places
    /// itself (the character-selection scene's, the options preview's): this frame's render camera (the selection
    /// scene's, a capture's or the live one, as the zone's update sees it) and field of view, with the far plane at
    /// the zone's current visibility. The characters' update LODs and culling come from it.
    ///
    /// # Errors
    /// Returns an error when the frame's camera cannot be built.
    pub fn update_view(&mut self, size: PixelSize, assets: &Assets, camera: &Camera) -> Result<View> {
        if let Some(select) = &self.select {
            self.controls.set_distance(select.view_distance);
        }
        let visibility = self.capture.as_ref().map_or_else(
            || self.environment.runtime.visibility(),
            |_| capture_visibility(&self.environment),
        );
        let mut camera = camera.clone();
        camera.fov_y_deg = self.lens.fov_y.to_degrees();
        camera.near = self.lens.near;
        camera.far = (self.controls.unscaled_far(self.view_factor) * visibility) as f32;
        let profile = &assets.profile.profile;
        let (render, _) = self.frame_cameras(&camera, size, profile, false)?;
        let mut view = View::preview(&camera, size, Duration::ZERO, PreviewDebug::default());
        view.camera = render;
        view.fov = self.lens.fov_y;
        Ok(view)
    }

    /// ENG-011 step 4's progress, which a draw that only prepares draw data (ENG-012) leaves as it is: the zone's
    /// clock (the time its updates have advanced it by) and how many random words its environment has drawn.
    #[must_use]
    pub fn zone_progress(&self) -> (f64, u64) {
        (self.elapsed, self.environment.random_draws())
    }

    pub fn reset_camera(&self, camera: &mut Camera) -> Result<()> {
        let mut reset = camera_at(self.terrain(), 0.0, false)?;
        reset.fov_y_deg = self.lens.fov_y.to_degrees();
        reset.near = self.lens.near;
        reset.far = camera.far;
        *camera = reset;
        Ok(())
    }

    fn constrain_camera(&self, camera: &mut Camera) {
        let eye = self.zone.collision.camera_eye(
            camera.look_target(),
            camera.eye(),
            self.lens.near,
            &self.zone.collision_settings,
            |point| self.terrain().height_at(point),
        );
        camera.position = eye;
    }

    pub fn choose_fly_through_weather(&mut self) -> Result<()> {
        let presets = &self.environment.presets;
        let preset = self
            .weather_lock
            .and_then(|id| presets.iter().find(|preset| preset.id == id))
            .or_else(|| {
                presets
                    .iter()
                    .find(|p| p.rain.is_some() || p.snow.is_some() || p.petals.is_some())
            })
            .or_else(|| presets.iter().find(|p| p.id != self.environment.base.preset));
        if let Some(preset) = preset {
            self.environment.set_weather(WeatherState {
                preset: preset.id,
                intensity: preset.intensity[1],
            })?;
        }
        Ok(())
    }

    pub fn global_ambient(&self) -> [f32; 3] {
        let [r, g, b, _] = self.environment.runtime.global_ambient().0;
        [r, g, b].map(|channel| f32::from(channel) / 255.0)
    }

    /// ENV-051: the world's support light as it is now (FAM-032A, Q-2567: it lights the familiar pages' model too).
    pub fn support_light(&self) -> cs_world::environment::Light {
        self.environment.runtime.support_light()
    }

    pub fn view_far_after(&self, dt: Duration) -> f32 {
        (self.controls.unscaled_far(self.view_factor)
            * self.environment.runtime.visibility_after(dt.as_secs_f64())) as f32
    }

    pub fn prepare(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        camera: &mut Camera,
        dt: Duration,
    ) -> Result<PreparedScene> {
        self.prepare_with(size, assets, camera, dt, WorldFrame::default())
    }

    pub fn prepare_with(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        camera: &mut Camera,
        dt: Duration,
        draws: WorldFrame<'_>,
    ) -> Result<PreparedScene> {
        self.prepare_frame(size, assets, camera, (dt, draws.effect_step), Some(draws), None)?
            .ok_or_else(|| "world frame was not prepared".into())
    }

    pub fn settle_frame(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        camera: &mut Camera,
        dt: Duration,
    ) -> Result<()> {
        self.settle_with(size, assets, camera, (dt, None), &mut [])
    }

    pub fn settle_with(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        camera: &mut Camera,
        step: (Duration, Option<f32>),
        objects: &mut [Object],
    ) -> Result<()> {
        self.prepare_frame(size, assets, camera, step, None, Some(objects))?;
        // Flush uploads produced by the simulation before the following frame.
        assets.gpu.queue().submit([]);
        Ok(())
    }

    /// ENG-011 step 4: advances the zone by `dt` in ZON-092's order (terrain, placed objects, environment and the game
    /// clock, birds, flags, zone lights, event areas, sound areas), without its effects. [`Self::settle_effects`]
    /// advances them next (step 5); the two together do what [`Self::settle_with`] does.
    pub fn settle_zone(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        camera: &mut Camera,
        dt: Duration,
    ) -> Result<()> {
        self.prepare_frame(size, assets, camera, (dt, None), None, None)?;
        Ok(())
    }

    /// ENG-011 step 5 (FXR-072): advances the zone's effects and the effects of `objects` by one step, seen from
    /// `camera` as [`Self::settle_zone`] left it, then flushes the frame's uploads. In a hosted scene
    /// ([`Self::use_host_pool`]) it first takes the effect bundles the pool has loaded and requests their meshes and
    /// textures (ENG-067).
    pub fn settle_effects(
        &mut self,
        size: PixelSize,
        assets: &mut Assets,
        camera: &Camera,
        (dt, fixed_step): (Duration, Option<f32>),
        objects: &mut [Object],
    ) -> Result<()> {
        self.zone.effects.poll_loads(assets);
        let profile = &assets.profile.profile;
        let step = fixed_step.unwrap_or(dt.as_secs_f32());
        self.with_effect_frame(size, profile, camera, fixed_step.is_some(), |effects, frame| {
            update_effects(effects, step, frame, objects)
        })??;
        // Flush uploads produced by the simulation before the following frame.
        assets.gpu.queue().submit([]);
        Ok(())
    }

    /// Runs `run` on the zone's effects with the effect frame of `camera` (its recorded view when `fixed`), as
    /// [`Self::settle_effects`] advances them.
    fn with_effect_frame<T>(
        &mut self,
        size: PixelSize,
        profile: &cs_profile::Profile,
        camera: &Camera,
        fixed: bool,
        run: impl FnOnce(&mut WorldEffects, EffectFrame<'_>) -> T,
    ) -> Result<T> {
        let (render, env_camera) = self.frame_cameras(camera, size, profile, fixed)?;
        let effect_camera = effect_camera(&render, &env_camera, self.lens, size);
        let ground = effect_ground(
            self.zone.terrain.terrain(),
            &self.zone.collision,
            profile,
            self.own_feet,
        );
        let effects = &mut self.zone.effects;
        let frame = EffectFrame {
            camera: &effect_camera,
            ground: &ground,
            detail: effects.settings.detail,
        };
        Ok(run(effects, frame))
    }

    /// Q-2071 (WRN-052): each placed object's live effect by object index, with the seconds it has run.
    pub fn object_effect_clocks(&self) -> Vec<(usize, f32)> {
        self.zone.effects.object_clocks()
    }

    /// REF-030 `[session.start] object_effect_time` (Q-2071): builds each placed object's effect for which `time`
    /// gives a time (by object index) again from its start, with its own serial and placement, and runs it that many
    /// seconds in updates of at most `step`, seen from `camera` as [`Self::settle_effects`] sees it, whatever
    /// `objects.effect_clock` says: it stands as if it had run that time since the zone loaded. The game never does.
    pub fn restart_object_effects(
        &mut self,
        size: PixelSize,
        profile: &cs_profile::Profile,
        camera: &Camera,
        time: impl FnMut(usize) -> Option<f32>,
        step: f32,
    ) -> Result<()> {
        self.with_effect_frame(size, profile, camera, false, |effects, frame| {
            effects.restart_objects(time, step, frame)
        })?
    }

    /// Q-2071: runs each placed object's effect that `advance` picks (by object index) `seconds` more in updates of at
    /// most `step`, as [`Self::restart_object_effects`] runs them; the others are left as they are.
    pub fn advance_object_effects(
        &mut self,
        size: PixelSize,
        profile: &cs_profile::Profile,
        camera: &Camera,
        advance: impl FnMut(usize) -> bool,
        seconds: f32,
        step: f32,
    ) -> Result<()> {
        self.with_effect_frame(size, profile, camera, false, |effects, frame| {
            effects.advance_objects(advance, seconds, step, frame)
        })?
    }

    /// The frame's render and environment cameras: the selection scene's, a capture's (its recorded view when
    /// `fixed`), or the live camera's.
    fn frame_cameras(
        &self,
        camera: &Camera,
        size: PixelSize,
        profile: &cs_profile::Profile,
        fixed: bool,
    ) -> Result<(RenderCamera, EnvironmentCamera)> {
        let pixels = cs_render::settings::pixel_center_offset(profile);
        Ok(if let Some(select) = &self.select {
            (
                select.camera(size, pixels, camera.far)?,
                select.environment_camera(),
            )
        } else if let Some(capture) = &self.capture {
            let render = if fixed {
                capture.view.with_pixel_center_offset(size, pixels)
            } else {
                capture.camera(size, pixels, camera.far)?
            };
            (render, capture.environment_camera)
        } else {
            (
                self.render_camera(camera, size, profile)?,
                environment_camera(camera),
            )
        })
    }

    fn prepare_frame(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        camera: &mut Camera,
        (dt, fixed_step): (Duration, Option<f32>),
        draws: Option<WorldFrame<'_>>,
        // Without draws: the characters whose effects settle with the zone's, or `None` to leave the effects to
        // `settle_effects`.
        settling: Option<&mut [Object]>,
    ) -> Result<Option<PreparedScene>> {
        // ENG-012 (Q-1642): a draw that only prepares draw data (F9) runs the zone's stages at no elapsed time and
        // leaves their per-frame work to the update (F6.4): it starts no object effects, draws no environment random
        // numbers and updates no lights, areas or listener.
        let draw_only = draws.as_ref().is_some_and(|draws| draws.draw_only);
        let dt = if draw_only { Duration::ZERO } else { dt };
        let effect_step = fixed_step.unwrap_or(dt.as_secs_f32());
        let cpu = draws
            .as_ref()
            .and_then(|draws| draws.bench.as_ref())
            .map(|bench| bench.cpu);
        let span = CpuStage::WorldPrepare.start(cpu);
        let gpu = &assets.gpu;
        let profile = &assets.profile.profile;
        let select = self.select.as_ref();
        if let Some(select) = select {
            self.controls.set_distance(select.view_distance);
        }
        let unscaled = self.controls.unscaled_far(self.view_factor);
        let now = self.elapsed + dt.as_secs_f64();
        let visibility = self.capture.as_ref().map_or_else(
            || self.environment.runtime.visibility_after(now - self.elapsed),
            |_| capture_visibility(&self.environment),
        );
        camera.fov_y_deg = self.lens.fov_y.to_degrees();
        camera.near = self.lens.near;
        camera.far = (unscaled * visibility) as f32;
        if self.controls.collision {
            self.constrain_camera(camera);
        }
        let (render, env_camera) =
            self.frame_cameras(camera, size, profile, draws.is_some() || fixed_step.is_some())?;
        let view = WorldView::new(render);
        let effect_camera = effect_camera(&render, &env_camera, self.lens, size);
        let terrain = &mut self.zone.terrain;
        let water = &mut self.zone.water;
        let effects = &mut self.zone.effects;
        effects.settings.weapon_effects = self.controls.weapon_effects;

        // ZON-092. Preview the visibility scalar so all stages use this frame's WRN-001 far plane.
        let mut terrain_settings = TerrainRenderSettings::from_profile(profile);
        if let Some(select) = select {
            select.terrain(&mut terrain_settings);
        }
        terrain.prepare(gpu, view, terrain_settings)?;
        water.prepare(
            gpu,
            view,
            dt.as_secs_f64(),
            MissingCaustics::from_profile(profile),
        )?;
        let shapes = ShapeRenderSettings {
            vertical_fov: self.lens.fov_y,
            ..ShapeRenderSettings::from_profile(profile)
        };
        let environment = &mut self.environment;
        let audio = &mut self.audio;
        let sway_random = &mut self.zone.sway_random;
        let mut sway = || sway_random.word64();
        self.zone
            .resources
            .with_dependent_mut(|resources, stages| -> Result<()> {
                stages.objects.prepare(
                    gpu,
                    render,
                    dt,
                    CellRange::from_profile(profile),
                    shapes,
                    &mut sway,
                )?;
                if !draw_only {
                    effects.start_objects(stages.objects.drain_effect_starts())?;
                    effects.sync_object_positions(stages.objects.placements());
                    // WRN-052: the objects' own culling this frame times their effects in the update below.
                    effects.note_object_culling(
                        stages.objects.placements(),
                        stages.objects.shape_passed_indices().iter().copied(),
                    );
                    environment.advance_with_weather_sounds(now, env_camera, |event| {
                        if let Some(audio) = audio {
                            audio.queue_weather(event);
                        }
                    })?;
                }
                stages.birds.prepare(gpu, render, dt, shapes, &mut sway)?;
                if let Some(draws) = &draws {
                    let mut emblems = cs_world::zone::EmblemSlots::default();
                    for (slot, emblem) in draws.flag_emblems {
                        emblems.set(*slot, emblem.clone());
                    }
                    *stages.flags.emblems_mut() = emblems;
                }
                stages
                    .flags
                    .prepare(gpu, render, dt, FlagSettings::from_profile(profile), |id| {
                        assets.runtime_texture(id).or_else(|| resources.flag_view(id))
                    })?;
                if select.is_none() && !draw_only {
                    stages.lights.update(render.eye);
                }
                Ok(())
            })?;
        self.elapsed = now;
        assets.visibility.set(environment.runtime.visibility());
        let resources = self.zone.resources.borrow_owner();
        if !draw_only {
            self.zone.areas.update(&resources.zone, render.eye, |_| {});
        }
        let base = terrain.terrain();
        let collision = &self.zone.collision;
        let ground = effect_ground(base, collision, profile, self.own_feet);
        let effect_frame = EffectFrame {
            camera: &effect_camera,
            ground: &ground,
            detail: effects.settings.detail,
        };

        if let Some(audio) = audio.as_mut().filter(|_| !draw_only) {
            // AUD-020: the player character's feet. The selection scene listens at its camera.
            let listener = draws
                .as_ref()
                .filter(|_| select.is_none())
                .and_then(|draws| {
                    draws.listener.or_else(|| {
                        if let Some(live) = draws.character_draw {
                            let object = draws.objects.get(live.own?)?;
                            player_listener(std::slice::from_ref(object))
                        } else {
                            player_listener(draws.objects)
                        }
                    })
                })
                .unwrap_or_else(|| Listener {
                    feet: render.eye.to_array(),
                    heading: if self.capture.is_some() || select.is_some() {
                        let [x, _, z] = env_camera.look_at;
                        (x as f32 - render.eye.x).atan2(z as f32 - render.eye.z)
                    } else {
                        camera.yaw
                    },
                });
            if audio.is_hosted() {
                // The host plays the world on its output mixer in `advance_audio` (AUD-001).
                self.audio_step.elapsed += dt;
                self.audio_step.listener = listener;
                self.audio_step.eye = render.eye.to_array();
            } else {
                let gameplay_audio = self.gameplay_audio.take();
                let (effects, music) = gameplay_audio.as_ref().map_or_else(
                    || {
                        draws
                            .as_ref()
                            .map_or((&[][..], ZoneMusicInput::default()), |draw| {
                                (draw.effect_sounds, draw.music)
                            })
                    },
                    |(sounds, music)| (sounds.as_slice(), *music),
                );
                if let Err(error) = audio.advance(
                    None,
                    AudioFrame {
                        dt,
                        listener,
                        music,
                        camera_eye: render.eye.to_array(),
                        effects,
                    },
                    bird_positions(&self.zone.resources.borrow_dependent().birds),
                ) {
                    if audio.is_probing() {
                        return Err(error.into());
                    }
                    tracing::warn!(target: "cs_viewer::world", %error, "world audio update failed");
                }
            }
        }
        let Some(mut draws) = draws else {
            if let Some(settling) = settling {
                update_effects(effects, effect_step, effect_frame, settling)?;
            }
            return Ok(None);
        };
        let mut env_frame = environment_frame(environment, unscaled, self.capture.as_ref());
        if let Some(select) = select {
            select.fog(&mut env_frame.fog);
        }
        env_frame.draw_weather_particles = !draws.omit.contains(&Omit::WeatherParticles);
        let stages = self.zone.resources.borrow_dependent();
        let mut light = SceneLighting::from_slots(&env_frame, stages.lights.slots());
        if let Some(select) = select {
            select.lights(&mut light.lights, env_frame.lights.len());
        }
        // REN-030. The normal classic renderer owns pass order, including profile overrides.
        if self.target.as_ref().is_none_or(|target| target.size() != size) {
            self.target = Some(self.classic.create_target(size)?);
        }
        let target = self.target.as_ref().ok_or("world target is unavailable")?;
        let debug = self.controls.debug;
        if self
            .zone
            .debug
            .as_ref()
            .is_none_or(|(previous, _)| debug_key(*previous) != debug_key(debug))
        {
            self.zone.debug = Some((
                debug,
                ZoneDebugGeometry::new(gpu, &resources.zone, debug, |x, z| {
                    terrain.terrain().height_at(Vec2::new(x, z)).unwrap_or_default()
                }),
            ));
        }
        let mut lines = Lines::new(
            render.projection * render.view,
            gpu.device().limits().max_buffer_size,
        );
        if self.controls.wireframe {
            terrain.for_each_triangle(|triangle| lines.triangle(triangle));
            water.for_each_triangle(|triangle| lines.triangle(triangle));
            stages
                .objects
                .for_each_triangle(|triangle| lines.triangle(triangle));
            stages
                .birds
                .for_each_triangle(|triangle| lines.triangle(triangle));
            stages
                .flags
                .for_each_triangle(|triangle| lines.triangle(triangle));
        }
        drop(span);
        let prepared = if draws.objects.is_empty()
            && draws
                .character_ui
                .is_none_or(|ui| ui.plates_without_models.is_empty())
        {
            None
        } else {
            for object in &mut *draws.objects {
                if let Preview::Character(character) = &mut object.preview {
                    // ENG-012 (Q-1642, Q-1655): a draw that only prepares draw data leaves the cloak to the update,
                    // and the attached effects to the update's effect step, which attaches them first.
                    if draws.draw_only {
                        character.hold_cloak();
                    } else if !character.is_live_entity() {
                        character.attach_world_effect(effects)?;
                    }
                }
            }
            let mut view = View::preview(camera, size, draws.elapsed.unwrap_or(dt), PreviewDebug::default());
            view.camera = render;
            view.fov = self.lens.fov_y;
            view.ambient = light.ambient;
            view.fog = Some(light.fog);
            view.lights.clone_from(&light.lights);
            view.fixed = draws.fixed;
            view.full_detail = draws.fixed && draws.character_draw.is_none();
            view.reduced_detail = draws.reduced_detail;
            if let Some(limits) = draws.character_draw {
                view.crowding = cs_profile::engine::entities::lod_crowding(profile);
                view.nearby_characters = limits.nearby;
                view.skipped_characters = character_culling(assets, &view, draws.objects, limits);
            }
            if self.characters.is_none() {
                self.characters = Some(CharacterDrawer::with_colour_pipeline(
                    gpu,
                    assets.profile.render.color_pipeline,
                )?);
            }
            let drawer = self
                .characters
                .as_ref()
                .ok_or("world character drawer is unavailable")?;
            let ground = |position: Vec3| {
                if matches!(draws.character_shadows, CharacterShadows::Select { .. }) {
                    return select_shadow_ground(base, position);
                }
                let xz = position.xz();
                let found = collision.ground_height(xz, position.y, &self.zone.collision_settings, |xz| {
                    base.height_at(xz)
                })?;
                let normal = if found.on_object {
                    Vec3::Y
                } else {
                    base.normal_at(xz)?.normalize_or_zero().as_vec3()
                };
                Some(ShadowGround {
                    height: found.height,
                    normal,
                })
            };
            let [x, y, _] = env_frame.sun_direction;
            let sun_angle = f64::from(y).atan2(f64::from(x));
            let shadows = match draws.character_shadows {
                CharacterShadows::World if self.controls.shadows => Some(SceneShadows {
                    settings: ShadowSettings::from_profile(profile),
                    sun_angle,
                    ground: &ground,
                    only: None,
                }),
                CharacterShadows::Select {
                    object_index,
                    settings,
                } => Some(SceneShadows {
                    settings,
                    sun_angle,
                    ground: &ground,
                    only: Some(object_index),
                }),
                _ => None,
            };
            Some((
                ObjectDraws::prepare_with_shadows(
                    assets,
                    drawer,
                    draws.objects,
                    &view,
                    &mut lines,
                    draws.bench.as_mut(),
                    shadows,
                )?,
                view,
            ))
        };
        // FXR-072 uses the final camera and current joint poses for this frame.
        let span = CpuStage::WorldPrepare.start(cpu);
        let advance_effects = fixed_step != Some(0.0) && !draws.draw_only;
        if advance_effects {
            effects.update(effect_step, effect_frame);
        } else if draws.draw_only {
            effects.refresh(effect_frame);
        }
        let settings = effects.settings;
        let primitives = effects.character_primitives();
        primitives.clear();
        for (index, object) in draws.objects.iter_mut().enumerate() {
            if let Preview::Character(character) = &mut object.preview {
                if prepared
                    .as_ref()
                    .is_some_and(|(_, view)| view.skipped_characters.get(index) == Some(&true))
                {
                    character.gate_entity_effects(false);
                }
                if advance_effects {
                    character.advance_effects(effect_step, effect_frame);
                } else if draws.draw_only {
                    character.refresh_effects(effect_frame);
                }
                character.draw_effects(effect_frame, settings, primitives);
            }
        }
        let mut effects = effects.prepare(gpu, effect_frame, &stages.objects, draws.omit);
        let mut frame = light.begin_frame(
            &mut self.classic,
            render,
            assets.profile.lighting,
            assets.profile.material,
            assets
                .profile
                .passes
                .with_world_categories(draws.world_categories),
        );
        if let Some(select) = select {
            select.filter(&mut frame);
        }
        terrain.submit(&mut frame, &light.lights)?;
        stages.objects.submit_with_effects(&mut frame, |index, frame| {
            if draws.hide_effects {
                Ok(())
            } else {
                effects.submit_object(index, frame)
            }
        })?;
        stages.birds.submit(&mut frame)?;
        stages.flags.submit(&mut frame)?;
        water.submit(&mut frame, &light.lights)?;
        drop(span);
        let span = CpuStage::DrawSubmit.start(cpu);
        if let Some((prepared, view)) = &prepared {
            prepared.submit_with_character_ui(&mut frame, view, draws.character_ui)?;
        }
        if let Some(marker) = draws.target_marker {
            marker.submit_ordered(&mut frame, draws.character_ui.is_some())?;
        }
        if !draws.hide_effects {
            effects.submit_other(&mut frame)?;
        }
        drop(span);
        let _span = CpuStage::ScenePrepare.start(cpu);
        let wire = lines.upload(gpu);
        let images = draws.images;
        Ok(Some(target.prepare_environment_over(
            frame,
            &mut self.sky,
            &env_frame,
            |id| self.environment_textures.view(id),
            |pass| {
                if let Some(images) = images {
                    images.draw(pass);
                }
            },
            |stage, pass| {
                if stage == ScenePass::WorldUi {
                    self.wire_renderer.draw(pass, &wire);
                    if let Some((_, geometry)) = &self.zone.debug {
                        self.debug_renderer.record(gpu, pass, render, geometry);
                    }
                }
            },
            draws.bench.map(|bench| bench.timer),
        )?))
    }

    pub fn start_sound_log(&mut self) -> Result<()> {
        self.audio
            .as_mut()
            .ok_or("world audio is unavailable")?
            .start_probe();
        Ok(())
    }

    pub fn sound_log(&self) -> &[SoundLog] {
        self.audio.as_ref().map_or(&[], WorldAudio::records)
    }

    /// Plays this world's sounds only on the mixer the host passes to [`Self::advance_audio`],
    /// [`Self::update_entity_sounds`] and [`Self::release_sounds`], and drops the private mixer
    /// and its null output (AUD-001). Call it before the first frame. A world that is never
    /// handed to a host keeps the private mixer, for sound logs and captures.
    pub fn use_host_mixer(&mut self) {
        if let Some(audio) = &mut self.audio {
            audio.host();
        }
    }

    /// Loads the bundles of effect rows without `preload` as tasks of the host's worker pool from now on (ENG-042,
    /// ENG-067), when the assets the scene was made from have one ([`Assets::tasks`]): a start then waits, without
    /// the frame thread waiting, until its bundle is loaded and its meshes are resident. Call it before the first
    /// frame; the host's [`Self::settle_effects`] then takes the finished loads each frame. A world that is never
    /// hosted (the viewer, captures) keeps loading effects when asked, so its effect starts never depend on load
    /// times. A zone change that keeps this scene keeps it hosted.
    pub fn use_host_pool(&mut self) {
        self.zone.effects.host();
    }

    /// Takes the effect table and its `preload` rows from the world set's preload, loaded on the first loading
    /// screen after entering the world (FXR-100, ENG-063, ENG-067), instead of reading them on first use. Call it
    /// with [`Self::use_host_pool`], before the first effect starts.
    pub fn use_effect_preload(&mut self, preload: &EffectPreload) {
        self.zone.effects.use_preload(preload);
    }

    /// The player's nation picks the zone's battle music and the seasonal tracks that hold back
    /// town music (AUD-052). A change applies from the next audio update.
    pub fn set_audio_nation(&mut self, nation: u8) {
        if let Some(audio) = &mut self.audio {
            audio.set_nation(nation);
        }
    }

    /// Plays zone music, sound areas, weather, birds and this frame's effect sounds on the host's
    /// output mixer (AUD-001), for the frames prepared since the last call. `listener` is the
    /// player character's feet and heading (AUD-020); `None` listens at the camera. A world on its
    /// private mixer (no [`Self::use_host_mixer`]) updates in its frames instead.
    pub fn advance_audio(
        &mut self,
        mixer: &mut cs_audio::mixer::Mixer,
        listener: Option<Listener>,
    ) -> std::io::Result<()> {
        let Some(audio) = self.audio.as_mut().filter(|audio| audio.is_hosted()) else {
            return Ok(());
        };
        let step = std::mem::take(&mut self.audio_step);
        self.audio_step.listener = step.listener;
        self.audio_step.eye = step.eye;
        let (effects, music) = self.gameplay_audio.take().unwrap_or_default();
        audio.advance(
            Some(mixer),
            AudioFrame {
                dt: step.elapsed,
                listener: listener.unwrap_or(step.listener),
                music,
                camera_eye: step.eye,
                effects: &effects,
            },
            bird_positions(&self.zone.resources.borrow_dependent().birds),
        )
    }

    /// Starts or stops a story scene's or the arena lobby's track on the zone's music player, on
    /// the host's output mixer (AUD-053, WKC-075), so that it replaces the zone's music.
    pub fn request_music(
        &mut self,
        mixer: &mut cs_audio::mixer::Mixer,
        request: cs_audio::game::music::MusicRequest,
    ) -> std::io::Result<()> {
        match self.audio.as_mut().filter(|audio| audio.is_hosted()) {
            Some(audio) => audio.request_music(Some(mixer), request),
            None => Ok(()),
        }
    }

    /// Runs the selection scene's sounds on the front end's mixer at the camera (AUD-063).
    pub(crate) fn update_select_sound_areas(
        &mut self,
        mixer: &mut cs_audio::mixer::Mixer,
        position: Vec3,
    ) -> std::io::Result<()> {
        let listener = Listener {
            feet: position.to_array(),
            ..self.audio_step.listener
        };
        self.advance_audio(mixer, Some(listener))
    }

    pub(crate) fn stop_select_sound_areas(&mut self, mixer: &mut cs_audio::mixer::Mixer) {
        self.release_sounds(mixer);
    }

    /// Applies the player's video settings from the next world frame (SET-003, SET-022).
    pub fn apply_video(&mut self, video: crate::front_scene::SelectVideo) {
        self.controls.apply_video(video);
    }

    /// Applies the effective SET-023 shadow setting from the next world frame.
    pub fn set_shadows(&mut self, enabled: bool) {
        self.controls.shadows = enabled;
    }

    /// Releases this world's voices from the host's mixer when the host leaves the scene or drops
    /// it: entity sound slots, zone music, sound areas and weather loops stop at once.
    pub fn release_sounds(&mut self, mixer: &mut cs_audio::mixer::Mixer) {
        if let Some(audio) = &mut self.audio {
            audio.release(mixer, &self.zone.resources.borrow_owner().zone);
        }
    }

    pub(super) fn update_entity_sounds(
        &mut self,
        store: &mut cs_world::entities::EntityStore,
        mixer: Option<&mut cs_audio::mixer::Mixer>,
    ) {
        if let Some(audio) = &mut self.audio {
            audio.update_entities(store, mixer);
        } else {
            store.drain_sounds().for_each(drop);
        }
    }

    /// The zone's effects, to load the effects of characters placed after the zone was entered.
    /// Supplies this frame's game-triggered sounds and music to the world audio update.
    pub fn queue_gameplay_audio(&mut self, sounds: Vec<EffectSound>, music: ZoneMusicInput) {
        self.gameplay_audio = Some((sounds, music));
    }

    /// Borrows gameplay effects and the zone geometry used to place and test them.
    pub fn with_gameplay_effects<T>(
        &mut self,
        eye: Vec3,
        update: impl FnOnce(&mut WorldEffects, cs_world::movement::ZoneGeometry<'_>) -> T,
    ) -> T {
        let geometry = cs_world::movement::ZoneGeometry {
            terrain: self.zone.terrain.terrain(),
            collision: &self.zone.collision,
            settings: &self.zone.collision_settings,
            objects: self.zone.resources.borrow_dependent().objects.placements(),
            camera: eye,
            characters: &[],
            npc_other_nation_only: false,
        };
        update(&mut self.zone.effects, geometry)
    }

    /// FXR-061A: the own character's feet height for the ground boards of the following frames; `None` without an
    /// own character, where a board's limit is taken from the effect's origin.
    pub fn set_own_feet(&mut self, feet: Option<f32>) {
        self.own_feet = feet;
    }

    pub fn effects_mut(&mut self) -> &mut WorldEffects {
        &mut self.zone.effects
    }

    pub(crate) fn effects(&self) -> &WorldEffects {
        &self.zone.effects
    }

    pub fn set_weapon_effects(&mut self, enabled: bool) {
        self.controls.weapon_effects = enabled;
    }

    pub fn set_capture_debug(&mut self, wireframe: bool, collision: bool) {
        self.controls.wireframe = wireframe;
        self.controls.debug.collision = collision;
    }

    /// Applies the server's time at the most recent frame boundary (ENV-003): its date and time,
    /// and its weather when it was sent for this zone. Without weather it is a time received
    /// before this zone loaded, so only the clock is set (ENV-004).
    pub fn receive_server_time(
        &mut self,
        game_time: f64,
        date: Date,
        weather: Option<WeatherState>,
    ) -> Result<()> {
        match weather {
            Some(weather) => self.environment.receive_server_time(ServerTime {
                game_time,
                date,
                weather,
            })?,
            None => self.environment.set_server_clock(game_time, date)?,
        }
        Ok(())
    }

    /// ENV-043: both cloud UV sets' offsets as they stand.
    pub fn cloud_offsets(&self) -> [[f64; 2]; 2] {
        self.environment.runtime.cloud_offsets()
    }

    /// ENV-043: sets both cloud UV sets' offsets at the most recent frame boundary and restarts the scroll
    /// accumulator; the scroll continues from them at the next update. For a capture replay's t = 0 (REF-030,
    /// Q-1880).
    pub fn set_cloud_offsets(&mut self, offsets: [[f64; 2]; 2]) {
        self.environment.runtime.set_cloud_offsets(offsets);
    }

    /// ENV-043: the zone sky's `cloud_scroll` rates (UV sets 0 and 1) and its `cloud_scroll_step` in seconds.
    pub fn cloud_scroll(&self) -> ([[f32; 2]; 2], f32) {
        self.environment.runtime.cloud_scroll()
    }

    /// Q-2037 (ENV-043): sets both cloud UV sets' offsets to those of `seconds` of scroll from (0, 0), whatever the
    /// scroll accumulator held, and restarts it; returns the offsets set. For a capture replay's `[[cloud_phase]]`
    /// (REF-033).
    pub fn set_cloud_phase(&mut self, seconds: f64) -> [[f64; 2]; 2] {
        self.environment.runtime.set_cloud_phase(seconds)
    }

    /// Edit the live controls, then apply clock and weather updates in frame order.
    pub fn edit_controls(
        &mut self,
        edit: impl FnOnce(&mut WorldControls, WorldControlState<'_>) -> WorldControlEdits,
    ) -> Result<()> {
        let clock = self.environment.runtime.clock();
        let day = f64::from(self.environment.day_length);
        let weather_locked = self.weather_lock.is_some();
        let edits = edit(
            &mut self.controls,
            WorldControlState {
                clock_locked: clock.is_locked(),
                hour: 24.0 * clock.time() / day,
                weather_locked,
                weather: self.environment.runtime.weather(),
                presets: &self.environment.presets,
            },
        );
        if let Some(hour) = edits.hour {
            self.environment.runtime.set_time(hour * day / 24.0)?;
        }
        if edits.clock_scale_changed {
            self.environment
                .runtime
                .set_clock_scale(self.controls.clock_scale)?;
        }
        if let Some(weather) = edits.weather {
            if weather_locked {
                self.environment.set_weather_intensity(weather.intensity)?;
            } else {
                self.environment.set_weather(weather)?;
            }
        }
        Ok(())
    }
}

impl CaptureWorld {
    fn start(&self, environment: &mut WorldEnvironment, row: &ZoneRow<'_>) -> Result<()> {
        let day = f64::from(environment.day_length);
        if f64::from(self.time) >= day {
            return Err(format!("time_of_day must be below the game day length {day}").into());
        }
        if self.settle.step * self.settle.time_scale > day {
            return Err("one settle step cannot advance more than a game day".into());
        }
        environment.runtime.set_clock_scale(self.settle.time_scale)?;
        let CaptureDate {
            year,
            month,
            day: date_day,
        } = self.date;
        let game_time = (f64::from(self.time) - self.settle.lead).rem_euclid(day);
        // The base-weather sample sets the clock without consuming the world's weather stream.
        // Apply the requested weather once, with the effective weather lock and intensity.
        environment.runtime.receive_server_time(
            ServerTime {
                game_time,
                date: Date {
                    year,
                    month,
                    day: date_day,
                },
                weather: environment.base,
            },
            // A throwaway generator: the world's weather stream is not drawn from.
            &mut PresentationRandom::new(0),
        )?;
        if row.weather_lock.is_some() {
            environment.runtime.change_zone(row.environment_holds())?;
            // Changing holds reapplies the sun-hour seek. Restore the requested time,
            // with clock locks handled as they are for a server time update.
            environment.runtime.set_time(game_time)?;
        }
        environment.runtime.sync_moon_phase_to_date();
        let preset = u8::try_from(self.weather.preset).unwrap_or_else(|_| {
            tracing::warn!(
                target: "cs_viewer::world",
                preset = self.weather.preset,
                "unknown capture weather preset, using base"
            );
            environment.base.preset
        });
        environment.set_weather(WeatherState {
            preset,
            intensity: f32::from(self.weather.percent),
        })?;
        Ok(())
    }

    fn camera(&self, size: PixelSize, pixels: f32, far: f32) -> Result<RenderCamera> {
        // Preserve the authored view matrix, including roll, when using the settling frustum.
        let aspect = size.width as f32 / size.height as f32;
        let mut camera = self.view;
        camera.projection = self
            .lens
            .camera(Vec3::ZERO, Vec3::Z, Vec3::Y, aspect, Some(far))?
            .projection;
        camera.far = far;
        Ok(camera.with_pixel_center_offset(size, pixels))
    }
}

/// The zone's bird positions, in the zone's bird order (AUD-042).
fn bird_positions<'a>(
    birds: &'a cs_render::world::birds::ZoneBirds<'_>,
) -> impl Iterator<Item = [f32; 3]> + 'a {
    birds
        .world_matrices()
        .map(|matrix| matrix.w_axis.truncate().as_vec3().to_array())
}

fn capture_visibility(environment: &WorldEnvironment) -> f64 {
    // Apply the ENV-061 target immediately in capture mode. The simulation still handles
    // the shared weather transitions and particle updates.
    let frame = environment.runtime.frame(1.0);
    let weather = frame.weather_asset;
    let preset = weather
        .presets
        .iter()
        .find(|preset| preset.id == frame.weather.preset);
    preset.map_or(1.0, |preset| {
        let [v0, v1] = preset.visibility.map(f64::from);
        let q = f64::from(frame.weather.intensity) / 100.0;
        (v0 + (1.0 - q) * v1).clamp(f64::from(weather.visibility_min), 1.0)
    })
}

fn environment_frame<'a>(
    environment: &'a WorldEnvironment,
    unscaled: f64,
    capture: Option<&CaptureWorld>,
) -> EnvironmentFrame<'a> {
    let Some(capture) = capture else {
        return environment.runtime.frame(unscaled);
    };
    let mut frame = environment.runtime.frame(unscaled);
    frame.visibility = capture_visibility(environment);
    frame.far_plane = f64::from(capture.view.far);
    if matches!(frame.fog.curve, FogCurve::Linear { .. }) {
        frame.fog.curve = FogCurve::Linear {
            start: capture.fog_start * frame.far_plane,
            end: frame.far_plane,
        };
    }
    frame
}

fn debug_key(views: DebugViews) -> [bool; 3] {
    [views.collision, views.cells, views.areas]
}

impl DrawZone {
    fn load(
        input: ZoneAssets,
        assets: &mut Assets,
        view: WorldView,
        seed: u64,
        (mut bird_random, sway_random): (Pcg32, Pcg32),
        scene_objects: &[Object],
        world_looks: bool,
    ) -> Result<Self> {
        let ZoneAssets {
            zone,
            terrain,
            shapes,
            object_effects,
            collision,
            collision_settings,
        } = input;
        let bodies = terrain.asset().water.clone().unwrap_or_default();
        let (dependencies, terrain, water_textures) = ZoneResources::load(assets, zone, terrain, shapes)?;
        let mut effects = WorldEffects::load(assets, object_effects, seed, scene_objects, world_looks)?;
        let water = WaterDraw::new(
            &assets.gpu,
            &mut assets.textures,
            bodies,
            WaterSettings::from_profile(&assets.profile.profile),
            view,
        )?;
        drop(water_textures);
        let gpu = &assets.gpu;
        let profile = &assets.profile.profile;
        let resources = ZoneRuntime::try_new(dependencies, |resources| -> Result<_> {
            let zone = &resources.zone;
            let resolve = |id: &str| resources.shapes.get(id);
            let mut objects = ZoneObjects::new(zone, resolve)?;
            effects.start_objects(objects.drain_effect_starts())?;
            Ok(ZoneStages {
                objects,
                birds: ZoneBirds::new(
                    zone,
                    BirdRates::from_profile(profile)?,
                    || bird_word(&mut bird_random),
                    resolve,
                )?,
                flags: ZoneFlags::new(gpu, zone),
                lights: CachedLightSlots::from_profile(&zone.lights, profile),
            })
        })?;
        Ok(Self {
            resources,
            effects,
            terrain,
            water,
            collision,
            collision_settings,
            areas: Areas::new(AreaSettings::from_profile(profile, 0xffff_ffff)),
            debug: None,
            bird_random,
            sway_random,
        })
    }
}

/// ZON-080's rate draws take 64-bit words: two words of ENG-100's bird stream, high first.
fn bird_word(random: &mut Pcg32) -> u64 {
    let high = u64::from(random.next());
    (high << 32) | u64::from(random.next())
}

/// FXR-072: advances the zone's effects and the attached effects of the settling characters by one step: effect
/// plugs (an outfit's or a look's), plug effects and weapon glows. A character with none attaches nothing.
fn update_effects(
    effects: &mut WorldEffects,
    step: f32,
    frame: EffectFrame<'_>,
    settling: &mut [Object],
) -> Result<()> {
    effects.update(step, frame);
    for object in settling {
        if let Preview::Character(character) = &mut object.preview {
            if !character.is_live_entity() {
                character.attach_world_effect(effects)?;
                character.sample_capture_effect_pose(object.pose, object.placement)?;
            } else if effects.is_hosted()
                && let Err(error) = character.attach_world_effect(effects)
            {
                // ENG-067: an entity whose effect assets were still loading when it was built attaches them now;
                // a failure is reported once.
                tracing::warn!(%error, "entity attachments could not load");
            }
            character.advance_effects(step, frame);
        }
    }
    Ok(())
}

/// The effects' view of the frame's render camera.
fn effect_camera(
    render: &RenderCamera,
    env_camera: &EnvironmentCamera,
    lens: CameraSettings,
    size: PixelSize,
) -> EffectCamera {
    let rotation = Mat3::from_mat4(render.view).transpose();
    EffectCamera {
        eye: render.eye,
        look_at: Vec3::from_array(env_camera.look_at.map(|v| v as f32)),
        direction: -rotation.z_axis,
        rotation,
        near: lens.near,
        vertical_fov: lens.fov_y,
        far: render.far,
        aspect: Some(size.width as f32 / size.height as f32),
    }
}

fn environment_camera(camera: &Camera) -> EnvironmentCamera {
    EnvironmentCamera {
        eye: camera.eye().as_dvec3().to_array(),
        look_at: camera.look_target().as_dvec3().to_array(),
        player: camera.player_anchor.map(|anchor| anchor.as_dvec3().to_array()),
    }
}

fn render_camera(
    camera: &Camera,
    lens: CameraSettings,
    size: PixelSize,
    pixels: f32,
) -> Result<RenderCamera> {
    let aspect = size.width as f32 / size.height as f32;
    let eye = camera.eye();
    let target = camera.look_target();
    if !(target.is_finite() && camera.forward().is_finite()) {
        return Err("non-finite world camera".into());
    }
    Ok(lens
        .camera(eye, target, Vec3::Y, aspect, Some(camera.far))?
        .with_pixel_center_offset(size, pixels))
}

/// Each lap stays within sample bounds and uses the interpolated terrain surface.
pub fn camera_at(terrain: &Terrain, lap: f64, low: bool) -> Result<Camera> {
    let header = terrain.asset().header;
    let span = f64::from(header.cell_size) * f64::from(header.samples_per_side - 1);
    let [ox, oz] = header.origin.map(f64::from);
    let mid = glam::DVec2::new(ox, oz) + span * 0.5;
    let (sin, cos) = (lap * std::f64::consts::TAU).sin_cos();
    let radius = if low { 0.25 } else { 0.38 } * span;
    let point = (mid + glam::DVec2::new(cos, sin) * radius).as_vec2();
    let ground = terrain
        .height_at(point)
        .ok_or("fly-through camera missed the terrain")?;
    let height = if low {
        1.5
    } else {
        (span * 0.09).clamp(10.0, 80.0) as f32
    };
    let position = Vec3::new(point.x, ground + height, point.y);
    let yaw = if low {
        (-sin).atan2(cos)
    } else {
        (-cos).atan2(-sin)
    };
    Ok(Camera {
        mode: CameraMode::FreeFly,
        position,
        yaw: yaw as f32,
        pitch: if low { -0.06 } else { -0.27 },
        distance: header.cell_size.clamp(1.0, 64.0),
        ..Camera::default()
    })
}

/// The effects' ground (FXR-006): the terrain lifted by `effects.ground_lift`, and for ground boards the zone's walkable
/// surface within a step of the own feet, `feet`, or of the effect's origin without them (FXR-061A).
fn effect_ground<'a>(
    terrain: &'a Terrain,
    collision: &'a ZoneCollision,
    profile: &cs_profile::Profile,
    feet: Option<f32>,
) -> TerrainGround<'a> {
    TerrainGround {
        terrain,
        collision,
        lift: profile.float("effects.ground_lift").unwrap_or(0.1) as f32,
        feet,
    }
}

/// GST-088 (Q-1560): the select shadow's quad lies at the character's own height, tilted to the terrain normal
/// below it, so a slot standing above its ground keeps the shadow at its feet. `None` off the terrain.
fn select_shadow_ground(terrain: &Terrain, position: Vec3) -> Option<ShadowGround> {
    let normal = terrain.normal_at(position.xz())?.normalize_or_zero().as_vec3();
    Some(ShadowGround {
        height: position.y,
        normal,
    })
}

#[cfg(test)]
mod tests {
    use cs_formats::table::{NoResolver, SourceOptions, compile_with_schema};
    use cs_profile::{Profile, engine};

    use super::*;

    #[test]
    fn t_gst_088_select_shadow_hangs_at_the_feet_above_the_ground() {
        use cs_formats::terrain::{Cell, Header, LayerBlend, NO_TILE, Terrain as TerrainAsset};
        use cs_render::character::shadow::{ShadowCaster, ShadowProjection};
        use cs_world::terrain::TerrainSettings;

        // A synthetic slope rising 0.25 m per metre along x.
        const SIDE: usize = 33;
        const CELL: f32 = 4.0;
        let heights = (0..SIDE)
            .flat_map(|_| (0..SIDE).map(|i| i as f32 * CELL * 0.25))
            .collect();
        let asset = TerrainAsset {
            header: Header {
                samples_per_side: SIDE as u32,
                cell_size: CELL,
                origin: [0.0; 2],
                layer_blend: LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights,
            normals: None,
            cells: vec![
                Cell {
                    tiles: [NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                (SIDE - 1) * (SIDE - 1)
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        };
        let terrain = Terrain::new(asset, TerrainSettings::default()).unwrap();
        let xz = Vec2::new(61.0, 63.0);
        let floor = terrain.height_at(xz).unwrap();
        // The slot stands 0.3 m above its ground.
        let position = Vec3::new(xz.x, floor + 0.3, xz.y);
        let ground = select_shadow_ground(&terrain, position).unwrap();
        assert!(
            (ground.height - position.y).abs() < 1e-5,
            "{} != {}",
            ground.height,
            position.y
        );
        let slope = Vec3::new(-0.25, 1.0, 0.0).normalize();
        assert!(
            ground.normal.normalize().abs_diff_eq(slope, 1e-4),
            "{}",
            ground.normal
        );

        let settings = ShadowSettings {
            lift: 0.05,
            ..ShadowSettings::default()
        };
        let projection = ShadowProjection::new(
            settings,
            ShadowCaster {
                drawn_lod: Some(0),
                position,
                ground,
                height: 2.0,
                radius: 0.5,
                opacity: 1.0,
                sun_angle: std::f64::consts::FRAC_PI_2,
            },
        )
        .unwrap();
        let corners = projection.corners();
        let centre = corners.iter().copied().sum::<Vec3>() / 4.0;
        let expected = position + settings.lift * slope;
        assert!(centre.abs_diff_eq(expected, 1e-4), "{centre} != {expected}");
        for corner in corners {
            assert!(
                (corner - centre).dot(slope).abs() < 1e-4,
                "quad is not tilted to the terrain"
            );
        }
    }

    /// Flat terrain at height 0 over 0 … 128 m, and one collision cell over −4 … 12 m holding `floors`: upward
    /// faces at the given heights over the board's point (1, 1).
    fn board_scene(floors: &[f32]) -> (Terrain, ZoneCollision) {
        use cs_formats::terrain::{Cell, Header, LayerBlend, NO_TILE, Terrain as TerrainAsset};
        use cs_world::collision::{CellKind, Face, Grid, MainCell};
        use cs_world::terrain::TerrainSettings;

        const SIDE: usize = 33;
        let asset = TerrainAsset {
            header: Header {
                samples_per_side: SIDE as u32,
                cell_size: 4.0,
                origin: [0.0; 2],
                layer_blend: LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: vec![0.0; SIDE * SIDE],
            normals: None,
            cells: vec![
                Cell {
                    tiles: [NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                (SIDE - 1) * (SIDE - 1)
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        };
        let terrain = Terrain::new(asset, TerrainSettings::default()).unwrap();
        let faces: Vec<Face> = floors
            .iter()
            .map(|&y| Face {
                vertices: [
                    Vec3::new(-2.0, y, -2.0),
                    Vec3::new(-2.0, y, 6.0),
                    Vec3::new(6.0, y, -2.0),
                ],
                flags: 0,
            })
            .collect();
        let collision = ZoneCollision {
            grid: Grid {
                origin: Vec2::splat(-4.0),
                sub_cell_size: 16.0,
                sub_cells_per_cell: 1,
                cells_x: 1,
                cells_z: 1,
            },
            ray_top: 16.0,
            cells: vec![MainCell {
                kind: CellKind::Normal,
                face_lists: vec![(0..faces.len() as u32).collect()],
                arrival_face_lists: Vec::new(),
            }],
            faces,
            arrival_faces: None,
        };
        (terrain, collision)
    }

    /// Checks a ground board's standing height at (1, 1) over `floors`, with the own feet `feet` and the effect's
    /// origin at `origin`, as the world scene's effects query it.
    #[track_caller]
    fn assert_board(floors: &[f32], feet: Option<f32>, origin: f32, expected: f32) {
        use cs_world::effects::GroundQuery;
        let profile = Profile::defaults(
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        );
        let (terrain, collision) = board_scene(floors);
        let height = effect_ground(&terrain, &collision, &profile, feet)
            .standing_height(Vec2::ONE, origin)
            .unwrap();
        assert!(
            (height - expected).abs() < 1e-4,
            "floors {floors:?}, feet {feet:?}, origin {origin}: {height} != {expected}"
        );
    }

    /// FXR-061A: a raised floor 0.3 m up, which the character stands on or can step onto, takes the board.
    #[test]
    fn fxr_061a_a_board_lies_on_a_raised_floor_within_a_step() {
        assert_board(&[0.3], Some(0.0), 0.0, 0.3);
        assert_board(&[0.3], Some(0.3), 0.3, 0.3);
    }

    /// FXR-061A: a roof 3 m up is never the board's surface: the board lies on the terrain.
    #[test]
    fn fxr_061a_a_board_under_a_roof_lies_on_the_terrain() {
        assert_board(&[3.0], Some(0.0), 0.0, 0.0);
    }

    /// FXR-061A: under an arch 3 m up over a raised floor 0.3 m up, the board lies on the raised floor, the surface
    /// nearest the terrain, in either face order.
    #[test]
    fn fxr_061a_a_board_under_an_arch_lies_on_the_raised_floor_below_it() {
        assert_board(&[3.0, 0.3], Some(0.0), 0.0, 0.3);
        assert_board(&[0.3, 3.0], Some(0.3), 0.3, 0.3);
    }

    /// FXR-061A: a floor 0.8 m up is more than 0.5 m above feet on the terrain, so the board lies on the terrain;
    /// from feet 0.4 m up it is within the step.
    #[test]
    fn fxr_061a_a_board_below_a_floor_too_high_to_step_onto_lies_on_the_terrain() {
        assert_board(&[0.8], Some(0.0), 0.0, 0.0);
        assert_board(&[0.8], Some(0.4), 0.0, 0.8);
    }

    /// FXR-061A: without an own character (a preview, a front-end scene) the limit is 0.5 m above the effect's
    /// origin; with one, the own feet decide.
    #[test]
    fn fxr_061a_without_an_own_character_the_limit_is_half_a_metre_above_the_origin() {
        assert_board(&[0.8], None, 0.0, 0.0);
        assert_board(&[0.8], None, 0.4, 0.8);
        assert_board(&[0.8], Some(0.0), 0.4, 0.0);
    }

    /// FXR-061A: a character on an upper floor 3 m up, over a raised floor 0.3 m up, has its board on the raised
    /// floor, the surface nearest the terrain, not the highest one within the step. Settled on crescentsiege#159
    /// (15865): the reference client chooses from the terrain too, so this is intended; keep it.
    #[test]
    fn fxr_061a_on_an_upper_floor_the_board_takes_the_surface_nearest_the_terrain() {
        assert_board(&[0.3, 3.0], Some(3.0), 3.0, 0.3);
    }

    #[test]
    fn t_ref_01_capture_uses_clock_and_weather_holds_and_recorded_far() {
        let tables = engine::engine_tables().unwrap();
        let profile = Profile::defaults(&engine::profile_schema().unwrap(), &tables);
        let authored = include_str!("../../../cs-testdata/fixtures/world/zones.toml");
        let text = format!("{authored}\nclock_lock = 50000\nclock_lock_date = [0, 0, 12]\nweather_lock = 3");
        let bytes = compile_with_schema(
            profile.tables().schema(engine::zone::ZONES).unwrap(),
            "tables/zones.toml",
            text.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap()
        .bytes;
        let zones = Zones::open(profile.tables(), &bytes, 86_400).unwrap();
        let make_environment = |row: ZoneRow<'_>| {
            let text = include_str!("../../../cs-testdata/fixtures/world/synthetic.csenv").replace(
                "visibility = [0.7, 0.2]",
                "visibility = [0.7, 0.2]\nintensity = [20, 80]",
            );
            let asset = assembly::EnvironmentAsset::load(&row, &profile, |_, _| Ok(text.as_bytes().to_vec()))
                .unwrap();
            let initial_row = ZoneRow {
                weather_lock: None,
                ..row
            };
            WorldEnvironment::load(asset, &initial_row, EnvironmentCamera::default(), None, 0).unwrap()
        };
        let lens = CameraSettings::default();
        let view = lens
            .camera(Vec3::ZERO, Vec3::Z, Vec3::Y, 1.0, Some(35.0))
            .unwrap();
        let mut capture = CaptureWorld {
            view,
            lens,
            fog_start: 0.1,
            environment_camera: EnvironmentCamera::default(),
            view_distance: Some(240),
            date: CaptureDate {
                day: 30,
                ..CaptureDate::default()
            },
            time: 15,
            weather: Weather {
                preset: 2,
                percent: 100,
            },
            settle: Settle {
                lead: 20.0,
                step: 0.5,
                frames: 1,
                time_scale: 10.0,
            },
        };
        let row = zones.get(1u32).unwrap();
        let mut environment = make_environment(row);
        capture.start(&mut environment, &row).unwrap();
        assert_eq!(environment.runtime.clock().time(), 86_395.0);
        environment
            .advance(capture.settle.step, capture.environment_camera)
            .unwrap();
        let frame = environment_frame(&environment, 240.0, Some(&capture));
        assert_eq!(environment.runtime.clock().time(), 0.0);
        assert_eq!(environment.runtime.clock().date().month, 2);
        assert_eq!(environment.runtime.clock().date().day, 0);
        assert_eq!(frame.moon.phase, u64::from(frame.sky.moon_phase_per_month) + 31);

        let row = zones.get(2u32).unwrap();
        let mut environment = make_environment(row);
        capture.date = CaptureDate {
            year: 2030,
            month: 4,
            day: 26,
        };
        capture.start(&mut environment, &row).unwrap();
        let frame = environment_frame(&environment, 240.0, Some(&capture));
        assert_eq!(environment.runtime.clock().time(), 50_000.0);
        assert_eq!(
            frame.weather,
            WeatherState {
                preset: 3,
                intensity: 80.0
            }
        );
        assert!((frame.visibility - 0.74).abs() < 1e-6);
        assert_eq!(frame.moon.phase, 12);
        assert_eq!(frame.far_plane, 35.0);
        assert_eq!(
            frame.fog.curve,
            FogCurve::Linear {
                start: 3.5,
                end: 35.0
            }
        );
    }

    // T-SET-06 (SET-022, WRN-001): a view-distance change in the current zone sets the far plane
    // of the next prepared frame to the new value × the zone's view factor, truncated to whole
    // metres, × the weather visibility; the frame prepared before the change keeps the old one.
    #[cfg(feature = "gpu")]
    #[test]
    fn t_set_06_view_distance_change_sets_the_far_plane_of_the_next_frame() {
        use std::sync::Arc;

        use cs_pack_core::Limits;
        use cs_platform::config::{Player, Registry};
        use cs_render::{
            GpuDevice,
            settings::{RenderSettings, config_keys},
        };

        use crate::assets::{RuntimeProfile, supported_formats};
        use crate::front_scene::SelectVideo;

        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        cs_testdata::generate(root).unwrap();
        // The second zone row gets a view factor of 1.5.
        let zones_path = root.join("tables/zones.toml");
        let zones = std::fs::read_to_string(&zones_path).unwrap();
        std::fs::write(&zones_path, format!("{zones}\nview_factor = 1.5\n")).unwrap();
        let resolver =
            Arc::new(cs_pack::load_folder(root, None, &Limits::default(), &supported_formats()).unwrap());
        let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
        let config = Registry::<Player>::new(config_keys())
            .unwrap()
            .load_with_env(Default::default(), &Default::default(), &[])
            .unwrap();
        let render = RenderSettings::from_config(&config).unwrap();
        let options = render.render_options(profile.render);
        let size = PixelSize::new(64, 48);
        let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();
        let zones = zones_for_release(&assets.resolver, &assets.profile)
            .unwrap()
            .unwrap();
        let mut scene = None;
        let mut camera = Camera::default();
        WorldScene::enter(
            &mut scene,
            &zones,
            2,
            &mut assets,
            &mut camera,
            WorldEntry {
                options,
                size,
                preserve_camera: false,
                capture: None,
                objects: &[],
            },
        )
        .unwrap();
        let mut scene = scene.unwrap();
        assert_eq!(scene.view_factor, 1.5);
        let max = scene.controls.range.max;
        let frame = |scene: &mut WorldScene, camera: &mut Camera| {
            let visibility = scene.environment.runtime.visibility_after(0.0);
            drop(scene.prepare(size, &assets, camera, Duration::ZERO).unwrap());
            (camera.far, visibility)
        };

        let (far, visibility) = frame(&mut scene, &mut camera);
        assert_eq!(far, (f64::from((max * 1.5).trunc()) * visibility) as f32);
        scene.apply_video(SelectVideo {
            view_distance: Some(201),
            ..SelectVideo::default()
        });
        assert_eq!(camera.far, far, "the prepared frame keeps its far plane");
        let (far, visibility) = frame(&mut scene, &mut camera);
        assert_eq!(far, (301.0 * visibility) as f32);
        assert_eq!(scene.view_far_after(Duration::ZERO), far);
    }

    /// ENG-056, ENG-075: zone textures that cannot load do not stop the zone entry, which fails only for its
    /// zone, terrain and environment assets (ZON-091). Each draws its stand-in: REN-024's pass-through, as
    /// cs-render's materials draw a failed texture.
    #[cfg(feature = "gpu")]
    const ENTRY_SIZE: PixelSize = PixelSize::new(64, 48);

    /// The synthetic release `generate` writes, mounted with headless caches. The folder lives as long as the
    /// returned guard.
    #[cfg(feature = "gpu")]
    fn fixture_assets(
        generate: impl FnOnce(&std::path::Path),
    ) -> (tempfile::TempDir, Assets, cs_render::RenderOptions) {
        use std::sync::Arc;

        use cs_pack_core::Limits;
        use cs_platform::config::{Player, Registry};
        use cs_render::{
            GpuDevice,
            settings::{RenderSettings, config_keys},
        };

        use crate::assets::{RuntimeProfile, supported_formats};

        let folder = tempfile::tempdir().unwrap();
        generate(folder.path());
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

    /// Enters the release's zone row 1 as the world does.
    #[cfg(feature = "gpu")]
    fn enter_zone_one(assets: &mut Assets, options: cs_render::RenderOptions) -> (WorldScene, Camera) {
        let zones = zones_for_release(&assets.resolver, &assets.profile)
            .unwrap()
            .unwrap();
        let mut scene = None;
        let mut camera = Camera::default();
        WorldScene::enter(
            &mut scene,
            &zones,
            1,
            assets,
            &mut camera,
            WorldEntry {
                options,
                size: ENTRY_SIZE,
                preserve_camera: false,
                capture: None,
                objects: &[],
            },
        )
        .unwrap();
        (scene.unwrap(), camera)
    }

    /// A draw of `scene` that only prepares draw data, as the world's F9 does (ENG-012), from `camera`.
    #[cfg(feature = "gpu")]
    fn draw_only(scene: &mut WorldScene, assets: &Assets, camera: &mut Camera) {
        let frame = WorldFrame {
            draw_only: true,
            ..Default::default()
        };
        drop(
            scene
                .prepare_with(ENTRY_SIZE, assets, camera, Duration::ZERO, frame)
                .unwrap(),
        );
    }

    /// ENG-012 (Q-1642): the environment draws its random numbers in the zone's update (F6.4) only. The draw (F9)
    /// draws none, even from a camera the update did not see, where the weather's particles would respawn.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_012_the_draw_draws_no_environment_random_numbers() {
        let (_folder, mut assets, options) = fixture_assets(|root| {
            cs_testdata::generate(root).unwrap();
        });
        let (mut scene, mut camera) = enter_zone_one(&mut assets, options);
        scene.choose_fly_through_weather().unwrap();
        let step = Duration::from_millis(50);
        let mut updated = 0;
        for frame in 0..4 {
            let before = scene.environment.random_draws();
            scene.settle_zone(ENTRY_SIZE, &assets, &mut camera, step).unwrap();
            updated += scene.environment.random_draws() - before;
            let mut elsewhere = camera.clone();
            elsewhere.position.y += 500.0;
            elsewhere.target.y += 500.0;
            let before = scene.environment.random_draws();
            draw_only(&mut scene, &assets, &mut elsewhere);
            assert_eq!(
                scene.environment.random_draws(),
                before,
                "frame {frame}: the draw drew environment random numbers"
            );
        }
        assert!(updated > 0, "the update drew no environment random numbers");
    }

    /// What `read` gives of zone row 1's state after its update (F6.4) with the camera at `updated`, and after a
    /// draw that only prepares draw data (F9) from a camera at `drawn`, handed `elapsed` (ENG-012).
    #[cfg(feature = "gpu")]
    fn update_then_draw<T>(
        updated: Vec3,
        drawn: Vec3,
        elapsed: Duration,
        read: impl Fn(&WorldScene) -> T,
    ) -> (T, T) {
        let (_folder, mut assets, options) = fixture_assets(|root| {
            cs_testdata::generate(root).unwrap();
        });
        let (mut scene, camera) = enter_zone_one(&mut assets, options);
        let at = |eye| Camera {
            mode: crate::scene::camera::CameraMode::FreeFly,
            position: eye,
            ..camera.clone()
        };
        let step = Duration::from_millis(50);
        scene
            .settle_zone(ENTRY_SIZE, &assets, &mut at(updated), step)
            .unwrap();
        let before = read(&scene);
        let frame = WorldFrame {
            draw_only: true,
            ..Default::default()
        };
        drop(
            scene
                .prepare_with(ENTRY_SIZE, &assets, &mut at(drawn), elapsed, frame)
                .unwrap(),
        );
        (before, read(&scene))
    }

    // Away from the synthetic zone's lights and areas; and inside area 1 and light 1's range.
    #[cfg(feature = "gpu")]
    const OUTSIDE: Vec3 = Vec3::new(28.0, 5.0, 4.0);
    #[cfg(feature = "gpu")]
    const INSIDE: Vec3 = Vec3::new(5.9, 3.0, 5.9);

    /// ENG-012 (Q-1642), WRN-060: the zone's light slots follow the update's camera (F6.4); the draw (F9) leaves them,
    /// even from a camera in the lights' range.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_012_the_draw_updates_no_light_slots() {
        let slots = |scene: &WorldScene| {
            scene
                .zone
                .resources
                .borrow_dependent()
                .lights
                .slots()
                .indices()
                .to_vec()
        };
        // Farther than the default 100 m light range from both of the zone's lights.
        let away = Vec3::new(300.0, 5.0, 300.0);
        let (updated, drawn) = update_then_draw(away, INSIDE, Duration::ZERO, slots);
        assert!(
            updated.iter().all(Option::is_none),
            "no light is in range of the update's camera"
        );
        assert_eq!(drawn, updated, "the draw chose the light slots");
    }

    /// ENG-012 (Q-1642): area membership follows the update's camera (F6.4); the draw (F9) leaves it, even from a
    /// camera inside an area.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_012_the_draw_updates_no_areas() {
        let areas = |scene: &WorldScene| format!("{:?}", scene.zone.areas);
        let (updated, drawn) = update_then_draw(OUTSIDE, INSIDE, Duration::ZERO, areas);
        assert_eq!(drawn, updated, "the draw updated the areas");
    }

    /// ENG-012 (Q-1642): the birds fly in the update (F6.4); a draw (F9) advances them by no time, even when handed
    /// an elapsed time.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_012_the_draw_advances_no_birds() {
        let birds = |scene: &WorldScene| {
            bird_positions(&scene.zone.resources.borrow_dependent().birds).collect::<Vec<_>>()
        };
        let (updated, drawn) = update_then_draw(OUTSIDE, OUTSIDE, Duration::from_millis(500), birds);
        assert!(!updated.is_empty(), "the zone has birds");
        assert_eq!(drawn, updated, "the draw moved the birds");
    }

    /// T-ENG-03 (ENG-100): the world scene seeds every generator with the assets' presentation seed: the
    /// environment's stars and weather particles, the zone's effect runtimes (FXR-004's client generator, stream 0),
    /// the birds (stream 2⁶³ + 5, two words for each of a bird's four rates) and the placed objects' sway (stream
    /// 2⁶³ + 8). The same seed draws the same; another seed draws otherwise.
    #[cfg(feature = "gpu")]
    #[test]
    fn t_eng_03_the_world_scene_draws_from_the_presentation_seed() {
        let draws = |seed| {
            let (_folder, mut assets, options) = fixture_assets(|root| {
                cs_testdata::generate(root).unwrap();
            });
            assets.presentation_seed = seed;
            let (mut scene, mut camera) = enter_zone_one(&mut assets, options);
            let birds = bird_positions(&scene.zone.resources.borrow_dependent().birds).count();
            assert!(birds > 0, "the zone has birds");
            let mut stream = Pcg32::new(seed, (1 << 63) + 5);
            for _ in 0..birds * 8 {
                stream.next();
            }
            assert_eq!(scene.zone.bird_random.draws(), stream.draws());
            assert_eq!(
                scene.zone.bird_random.clone().next(),
                stream.next(),
                "the bird stream"
            );
            let client = Pcg32::new(seed, 0).next();
            assert_eq!(
                scene.zone.effects.client_words(),
                [client; 2],
                "the client generator"
            );
            scene.choose_fly_through_weather().unwrap();
            for _ in 0..10 {
                scene
                    .settle_zone(ENTRY_SIZE, &assets, &mut camera, Duration::from_millis(100))
                    .unwrap();
            }
            let sway = scene.zone.sway_random.clone();
            assert!(sway.draws() > 0, "the placed objects swayed");
            let mut stream = Pcg32::new(seed, (1 << 63) + 8);
            for _ in 0..sway.draws() {
                stream.next();
            }
            assert_eq!(sway.clone().next(), stream.next(), "the sway stream");
            let frame = scene.environment.runtime.frame(1.0);
            let particles: Vec<_> = frame.particle_origins().collect();
            assert!(!particles.is_empty(), "the weather drew particles");
            let birds: Vec<_> = bird_positions(&scene.zone.resources.borrow_dependent().birds).collect();
            (frame.stars.to_vec(), particles, birds)
        };
        let (stars, particles, birds) = draws(41);
        assert_eq!(draws(41), (stars.clone(), particles.clone(), birds.clone()));
        let (other_stars, other_particles, other_birds) = draws(42);
        assert_ne!(other_stars, stars, "the stars follow the seed");
        assert_ne!(other_particles, particles, "the weather follows the seed");
        assert_ne!(other_birds, birds, "the birds follow the seed");
    }

    /// ENG-100 (Q-1688): a shape shown outside a zone's placed objects (an entity object or a preview) sways on
    /// the sway stream (2⁶³ + 8) seeded with the assets' presentation seed; a fixed view draws every frame from the
    /// stream's start and leaves it unadvanced.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_100_shape_sway_draws_from_the_sway_stream() {
        use crate::scene::{
            debug_draw::Lines,
            draw::{Placement, View},
            geometry::Geometry,
        };

        let sway = |seed, fixed| {
            let (_folder, mut assets, _options) = fixture_assets(|root| {
                cs_testdata::generate(root).unwrap();
            });
            assets.presentation_seed = seed;
            let id = "meshes/shape_banner.glb".parse().unwrap();
            let mut geometry = Geometry::load(&mut assets, &id).unwrap();
            let mut view = View::preview(
                &Camera::default(),
                ENTRY_SIZE,
                Duration::from_secs(7),
                Default::default(),
            );
            view.fixed = fixed;
            let mut lines = Lines::new(view.clip(), 1 << 20);
            for _ in 0..3 {
                geometry
                    .prepare(&assets, &view, Placement::default(), None, &mut lines)
                    .unwrap();
            }
            geometry.sway_random().clone()
        };
        let random = sway(77, false);
        assert!(random.draws() > 0, "the shape swayed");
        let mut stream = Pcg32::new(77, (1 << 63) + 8);
        for _ in 0..random.draws() {
            stream.next();
        }
        assert_eq!(random.clone().next(), stream.next(), "the sway stream");
        assert_eq!(
            sway(77, true).draws(),
            0,
            "a fixed view leaves the stream as it was"
        );
    }

    /// FXR-004 (Q-1688): the zone and gameplay effect runtimes count instance serials on the run's one counter,
    /// which a zone load never resets: across both runtimes, a change of zone that loads a new zone and a return
    /// to the first zone, no serial repeats.
    #[cfg(feature = "gpu")]
    #[test]
    fn fxr_004_effect_serials_never_repeat_across_runtimes_and_zones() {
        let (_folder, mut assets, options) = fixture_assets(|root| {
            cs_testdata::generate(root).unwrap();
            // Zone 2 gets an environment of its own, so that it does not share zone 1's world and entering it
            // loads a new zone with new effect runtimes.
            std::fs::copy(
                root.join("environment/synthetic.csenv"),
                root.join("environment/second.csenv"),
            )
            .unwrap();
            let path = root.join("tables/zones.toml");
            let zones = std::fs::read_to_string(&path).unwrap();
            let at = zones.rfind("environment/synthetic.csenv").unwrap();
            let zones = format!(
                "{}environment/second.csenv{}",
                &zones[..at],
                &zones[at + "environment/synthetic.csenv".len()..]
            );
            std::fs::write(&path, zones).unwrap();
        });
        let zones = zones_for_release(&assets.resolver, &assets.profile)
            .unwrap()
            .unwrap();
        let (scene, mut camera) = enter_zone_one(&mut assets, options);
        let mut scene = Some(scene);
        let mut serials = Vec::new();
        for id in [1, 2, 1] {
            WorldScene::enter(
                &mut scene,
                &zones,
                id,
                &mut assets,
                &mut camera,
                WorldEntry {
                    options,
                    size: ENTRY_SIZE,
                    preserve_camera: false,
                    capture: None,
                    objects: &[],
                },
            )
            .unwrap();
            let scene = scene.as_mut().unwrap();
            assert_eq!(scene.id, id);
            for _ in 0..2 {
                serials.extend(scene.zone.effects.reserve_serials());
            }
        }
        let distinct = serials.iter().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(distinct.len(), serials.len(), "a serial repeated: {serials:?}");
    }

    /// A mesh cache with the release's colour pipeline that reads through `loader`.
    #[cfg(feature = "gpu")]
    fn mesh_cache(
        assets: &Assets,
        loader: impl Fn(&cs_pack_core::AssetId) -> std::result::Result<Vec<u8>, String> + Send + Sync + 'static,
    ) -> cs_render::MeshCache {
        cs_render::MeshCache::with_colour_pipeline(
            assets.gpu.clone(),
            assets.meshes.config(),
            assets.profile.render.color_pipeline,
            loader,
        )
        .unwrap()
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn eng_056_zone_entry_with_textures_that_cannot_load_draws_their_stand_ins() {
        use cs_render::{LoadState, TextureAsset, TextureCache, material::MaterialTexture};

        let (_folder, mut assets, options) = fixture_assets(|path| {
            cs_testdata::generate(path).unwrap();
        });
        let size = ENTRY_SIZE;
        // Every texture fails to read.
        assets.textures = TextureCache::new(
            assets.gpu.clone(),
            assets.textures.config(),
            |id: &cs_pack_core::AssetId| Err(format!("{id} is unreadable")),
        )
        .unwrap();
        assets.textures.start_recording();
        let (mut scene, mut camera) = enter_zone_one(&mut assets, options);
        let recorded = assets.textures.finish_recording();
        assert!(!recorded.is_empty());
        for texture in &recorded {
            assert_eq!(texture.state(), LoadState::Failed, "{}", texture.id());
            if let TextureAsset::Static(handle) = texture {
                assert!(MaterialTexture::from_handle(handle).is_none(), "{}", texture.id());
            }
        }
        for texture in &recorded {
            assert!(scene.environment_textures.view(texture.id().as_str()).is_none());
            assert!(
                scene
                    .zone
                    .resources
                    .borrow_owner()
                    .flag_view(texture.id().as_str())
                    .is_none()
            );
        }
        drop(scene.prepare(size, &assets, &mut camera, Duration::ZERO).unwrap());
    }

    /// ENG-056, ENG-075: zone meshes that cannot load (the objects' shapes, the row's preloads, the object
    /// effects' parts) do not stop the zone entry, which fails only for its zone, terrain and environment assets
    /// (ZON-091). Each draws nothing, the mesh stand-in.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_056_zone_entry_with_meshes_that_cannot_load_draws_nothing_for_them() {
        use cs_render::MeshLoadState;

        let (_folder, mut assets, options) = fixture_assets(|path| {
            cs_testdata::generate(path).unwrap();
        });
        // Every mesh fails to read.
        assets.meshes = mesh_cache(&assets, |id| Err(format!("{id} is unreadable")));
        assets.start_mesh_recording();
        let (mut scene, mut camera) = enter_zone_one(&mut assets, options);
        let recorded = assets.finish_mesh_recording();
        assert!(!recorded.is_empty());
        for mesh in &recorded {
            assert_eq!(mesh.state(), MeshLoadState::Failed, "{}", mesh.id());
            assert!(mesh.asset().is_none(), "{}", mesh.id());
        }
        assert!(!scene.zone.resources.borrow_owner().shapes.is_empty());
        drop(
            scene
                .prepare(ENTRY_SIZE, &assets, &mut camera, Duration::ZERO)
                .unwrap(),
        );
    }

    /// ENG-071 with FXR-100 and ENG-053's default readiness: in play (loads streamed), an effect first used whose
    /// mesh and frame texture are still queued starts without the frame thread waiting for them; the old path
    /// waited for each, up to `LOAD_TIMEOUT` (30 s). Meanwhile its mesh part draws nothing and its frames show
    /// TEX-014's placeholder; the per-frame uploads (REN-003) make them resident once read.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_071_an_effect_first_used_in_play_does_not_wait_for_its_queued_assets() {
        use std::sync::{Arc, RwLock};
        use std::time::Instant;

        use cs_pack_core::{AssetId, AssetKind};
        use cs_render::{LoadState, MeshLoadState, TextureCache};
        use cs_world::effects::{
            EffectCamera,
            hit::{EffectEntity, EffectWorld},
            motion::Motion,
            request::{Destination, EffectRequest, RequestTuning},
        };

        use crate::assets::read_kind;

        /// Rows 1 and 2 of the capture assets' effect table: their parts' mesh and first frame.
        const MESH: &str = "meshes/shape_banner.glb";
        const FRAME: &str = "textures/seq_frame_0.ktx2";

        struct NoEntities;
        impl EffectWorld for NoEntities {
            fn entity(&self, _id: u32) -> Option<EffectEntity> {
                None
            }
        }

        let (_folder, mut assets, options) = fixture_assets(|path| {
            cs_testdata::generate_with_capture_assets(path).unwrap();
        });
        let (mut scene, mut camera) = enter_zone_one(&mut assets, options);
        // From here on the effect's mesh and first frame are read only once the gate opens.
        let gate = Arc::new(RwLock::new(()));
        let held = gate.write().unwrap();
        let (source, mesh_gate) = (Arc::clone(&assets.resolver), Arc::clone(&gate));
        assets.meshes = mesh_cache(&assets, move |id| {
            if id.as_str() == MESH {
                drop(mesh_gate.read());
            }
            read_kind(&source, id, AssetKind::Mesh).map_err(|error| error.to_string())
        });
        let (source, texture_gate) = (Arc::clone(&assets.resolver), Arc::clone(&gate));
        assets.textures = TextureCache::new(
            assets.gpu.clone(),
            assets.textures.config(),
            move |id: &AssetId| {
                if id.as_str() == FRAME {
                    drop(texture_gate.read());
                }
                read_kind(&source, id, AssetKind::Texture).map_err(|error| error.to_string())
            },
        )
        .unwrap();

        let started = Instant::now();
        let effect_camera = EffectCamera {
            eye: glam::Vec3::new(0.0, 2.0, 6.0),
            look_at: glam::Vec3::ZERO,
            direction: glam::Vec3::NEG_Z,
            rotation: glam::Mat3::IDENTITY,
            near: 0.1,
            vertical_fov: 1.0,
            far: 100.0,
            aspect: None,
        };
        let request = EffectRequest {
            effect_id: 1,
            source: None,
            destination: Destination::Point(glam::Vec3::ZERO),
            motion: Motion::Fixed,
            tag: None,
        };
        let gameplay = assets
            .with_streamed_loads(|assets| {
                scene.effects_mut().start_gameplay_effect(
                    assets,
                    &NoEntities,
                    &effect_camera,
                    request,
                    RequestTuning::default(),
                )
            })
            .unwrap();
        assert!(gameplay.handle.is_some());
        let point = assets
            .with_streamed_loads(|assets| scene.effects_mut().load_point_effect(assets, 2))
            .unwrap()
            .unwrap();
        scene
            .effects_mut()
            .place_point_effect(&point, glam::Vec3::ZERO)
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "starting took {:?}",
            started.elapsed()
        );

        let mesh = assets.request_mesh(MESH.parse().unwrap()).unwrap();
        let frame = assets.textures.load_asset(FRAME.parse().unwrap());
        for _ in 0..3 {
            assets.upload_pending().unwrap();
            drop(
                scene
                    .prepare(ENTRY_SIZE, &assets, &mut camera, Duration::from_millis(16))
                    .unwrap(),
            );
        }
        assert_eq!(mesh.state(), MeshLoadState::Loading);
        assert_eq!(frame.state(), LoadState::Loading);

        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while mesh.state() == MeshLoadState::Loading || frame.state() == LoadState::Loading {
            assert!(Instant::now() < deadline, "the effect's assets never arrived");
            assets.upload_pending().unwrap();
            assets.meshes.wait_for_worker(Duration::from_millis(50)).ok();
            assets.textures.wait_for_worker(Duration::from_millis(50)).ok();
        }
        assert!(mesh.asset().is_some());
        assert_eq!(frame.state(), LoadState::Ready);
        drop(
            scene
                .prepare(ENTRY_SIZE, &assets, &mut camera, Duration::from_millis(16))
                .unwrap(),
        );
    }
    /// REN-003: a frame spends the upload budget once across its upload paths. With a texture-quality reload
    /// (ENG-066: `apply_video_settings`' `upload_textures`), the scene's streamed meshes and textures
    /// (`upload_pending`) and the entities' uploads all pending, one frame writes no more than the budget; before,
    /// each path and each cache had the whole budget. Every load still finishes over later frames.
    #[cfg(feature = "gpu")]
    #[test]
    fn ren_003_one_frame_with_a_quality_reload_and_streamed_loads_uploads_at_most_the_budget() {
        use std::sync::Arc;
        use std::time::Instant;

        use cs_pack_core::{AssetId, AssetKind, Role};
        use cs_render::{MeshLoadState, TextureCache, settings::Quality};

        use crate::assets::read_kind;

        const BUDGET: usize = 4096;

        let (_folder, mut assets, _options) = fixture_assets(|path| {
            cs_testdata::generate(path).unwrap();
        });
        let ids = |kind| -> Vec<AssetId> {
            assets
                .resolver
                .assets_for(Role::Client)
                .filter(|asset| asset.entry().kind == kind)
                .map(|asset| asset.entry().id.clone())
                .collect()
        };
        let (texture_ids, mesh_ids) = (ids(AssetKind::Texture), ids(AssetKind::Mesh));
        assert!(!texture_ids.is_empty() && !mesh_ids.is_empty());
        let mut config = assets.textures.config();
        config.upload_budget = BUDGET;
        let source = Arc::clone(&assets.resolver);
        assets.textures = TextureCache::new(assets.gpu.clone(), config, move |id: &AssetId| {
            read_kind(&source, id, AssetKind::Texture).map_err(|error| error.to_string())
        })
        .unwrap();
        let mut config = assets.meshes.config();
        config.upload_budget = BUDGET;
        let source = Arc::clone(&assets.resolver);
        assets.meshes = cs_render::MeshCache::with_colour_pipeline(
            assets.gpu.clone(),
            config,
            assets.profile.render.color_pipeline,
            move |id| read_kind(&source, id, AssetKind::Mesh).map_err(|error| error.to_string()),
        )
        .unwrap();
        assets.upload_budget = BUDGET;

        // Resident textures, then a quality change that prepares them again.
        let textures: Vec<_> = texture_ids
            .iter()
            .map(|id| assets.textures.load_asset(id.clone()))
            .collect();
        assets.textures.finish_pending(Duration::from_secs(30)).unwrap();
        let groups = assets.texture_groups;
        assert!(assets.set_texture_quality(Quality::Low, groups) > 0);
        // Meshes the scene streams.
        let meshes: Vec<_> = mesh_ids
            .iter()
            .map(|id| assets.request_mesh(id.clone()).unwrap())
            .collect();
        // Wait, as frames would, until both have more than a frame's budget ready to write.
        let deadline = Instant::now() + Duration::from_secs(30);
        while assets.textures.upload_pending_bytes() <= BUDGET {
            assert!(Instant::now() < deadline, "the reload never queued its uploads");
            assets.textures.wait_for_worker(Duration::from_millis(50)).ok();
        }
        while !assets
            .meshes
            .wait_for_worker(Duration::from_millis(50))
            .unwrap_or(false)
        {
            assert!(Instant::now() < deadline, "no mesh was decoded");
        }

        // One frame, in Scene::tick's order: the reload, the scene's uploads, the entities' uploads.
        let frame = |assets: &mut Assets| {
            assets.begin_upload_frame();
            let reload = assets.upload_textures().unwrap();
            let scene = assets.upload_pending().unwrap();
            let characters = assets.texture_groups.characters;
            let entities = assets
                .with_texture_quality(characters, Assets::upload_pending)
                .unwrap();
            reload + scene + entities
        };
        let first = frame(&mut assets);
        assert!(first > 0, "the frame uploaded nothing");
        assert!(
            first <= BUDGET,
            "one frame uploaded {first} bytes, budget {BUDGET}"
        );

        while assets.textures.has_pending_work() || assets.meshes.has_pending_work() {
            assert!(Instant::now() < deadline, "the uploads never finished");
            let spent = frame(&mut assets);
            assert!(spent <= BUDGET, "a frame uploaded {spent} bytes, budget {BUDGET}");
            if spent == 0 {
                assets.textures.wait_for_worker(Duration::from_millis(10)).ok();
                assets.meshes.wait_for_worker(Duration::from_millis(10)).ok();
            }
        }
        for mesh in &meshes {
            assert_ne!(mesh.state(), MeshLoadState::Loading, "{}", mesh.id());
        }
        drop(textures);
    }

    /// ENG-048: a frame in a loading context uploads within `engine.upload_loading_mib` instead of REN-003's
    /// budget, so it may write more than REN-003's budget and never more than its own; and its first job is written
    /// even when it alone exceeds that budget. A frame in play keeps REN-003's budget. The front end's UI cache and
    /// the world's caches uploading in one frame draw from that one budget together (Q-1650).
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_048_a_loading_frame_uploads_within_its_own_budget_and_always_its_first_job() {
        use std::sync::Arc;
        use std::time::Instant;

        use cs_pack_core::{AssetKind, Role};
        use cs_render::{TextureCache, resources::UploadBudget, settings::Quality};

        use crate::assets::read_kind;

        // REN-003's budget for the test; textures split their uploads into jobs of at most this.
        const BUDGET: usize = 4096;
        const LOADING: usize = 3 * BUDGET;

        let (_folder, mut assets, _options) = fixture_assets(|path| {
            cs_testdata::generate(path).unwrap();
        });
        let texture_ids: Vec<_> = assets
            .resolver
            .assets_for(Role::Client)
            .filter(|asset| asset.entry().kind == AssetKind::Texture)
            .map(|asset| asset.entry().id.clone())
            .collect();
        let mut config = assets.textures.config();
        config.upload_budget = BUDGET;
        let source = Arc::clone(&assets.resolver);
        assets.textures = TextureCache::new(assets.gpu.clone(), config, move |id: &cs_pack_core::AssetId| {
            read_kind(&source, id, AssetKind::Texture).map_err(|error| error.to_string())
        })
        .unwrap();
        assets.upload_budget = BUDGET;
        let textures: Vec<_> = texture_ids
            .iter()
            .map(|id| assets.textures.load_asset(id.clone()))
            .collect();
        assets.textures.finish_pending(Duration::from_secs(30)).unwrap();
        // Prepares every texture again, which queues more than a loading frame's budget of uploads.
        let groups = assets.texture_groups;
        assert!(assets.set_texture_quality(Quality::Low, groups) > 0);
        let deadline = Instant::now() + Duration::from_secs(30);
        let wait_for_uploads = |assets: &mut Assets, bytes: usize| {
            while assets.textures.upload_pending_bytes() <= bytes {
                assert!(
                    Instant::now() < deadline,
                    "the reload never queued {bytes} bytes of uploads"
                );
                assets.textures.wait_for_worker(Duration::from_millis(50)).ok();
            }
        };

        wait_for_uploads(&mut assets, LOADING);
        assets.begin_upload_frame();
        let play = assets.upload_textures().unwrap() + assets.upload_textures().unwrap();
        assert!(
            play > 0 && play <= BUDGET,
            "a frame in play uploaded {play} bytes"
        );

        wait_for_uploads(&mut assets, LOADING);
        assets.begin_upload_frame_with(UploadBudget::new(LOADING));
        let loading = assets.upload_textures().unwrap() + assets.upload_textures().unwrap();
        assert!(
            loading > BUDGET && loading <= LOADING,
            "a loading frame uploaded {loading} bytes, REN-003's budget {BUDGET}, its own {LOADING}"
        );

        // The front end's UI cache and the world's caches in one frame share one budget (Q-1650): the UI cache
        // draws first, at F3, and its first job takes the frame over a budget of 1 byte; the world's caches then get
        // what it left, nothing, and their jobs wait, as the frame's first job has gone.
        let source = Arc::clone(&assets.resolver);
        let mut ui = TextureCache::new(
            assets.gpu.clone(),
            assets.textures.config(),
            move |id: &cs_pack_core::AssetId| {
                read_kind(&source, id, AssetKind::Texture).map_err(|error| error.to_string())
            },
        )
        .unwrap();
        let ui_texture = ui.load_asset(texture_ids[0].clone());
        while ui.upload_pending_bytes() == 0 {
            assert!(Instant::now() < deadline, "the UI texture queued no uploads");
            ui.wait_for_worker(Duration::from_millis(50)).ok();
        }
        wait_for_uploads(&mut assets, BUDGET);
        let mut frame = UploadBudget::new(1);
        let ui_bytes = ui.upload_frame_within(&mut frame).unwrap();
        assets.begin_upload_frame_with(frame);
        let world = assets.upload_textures().unwrap() + assets.upload_pending().unwrap();
        let frame = assets.frame_upload().unwrap();
        assert!(
            ui_bytes > 1 && world == 0 && frame.spent() >= ui_bytes,
            "one frame: the UI cache {ui_bytes} bytes, the world's caches {world}, {} taken",
            frame.spent()
        );
        drop((ui_texture, ui));

        // A loading budget below one job: the frame's first job goes alone, and later calls of the frame wait.
        wait_for_uploads(&mut assets, BUDGET);
        assets.begin_upload_frame_with(UploadBudget::new(1));
        let first = assets.upload_textures().unwrap();
        assert!(first > 1 && first <= BUDGET, "the first job wrote {first} bytes");
        assert_eq!(assets.upload_textures().unwrap(), 0);

        while assets.textures.has_pending_work() {
            assert!(Instant::now() < deadline, "the uploads never finished");
            assets.begin_upload_frame_with(UploadBudget::new(LOADING));
            if assets.upload_textures().unwrap() == 0 {
                assets.textures.wait_for_worker(Duration::from_millis(10)).ok();
            }
        }
        drop(textures);

        // Meshes upload in aligned parts: with REN-003's budget below a decoded mesh, a loading frame writes past it.
        const MESH_BUDGET: usize = 64;
        let mut config = assets.meshes.config();
        config.upload_budget = MESH_BUDGET;
        let source = Arc::clone(&assets.resolver);
        assets.meshes = cs_render::MeshCache::with_colour_pipeline(
            assets.gpu.clone(),
            config,
            assets.profile.render.color_pipeline,
            move |id| read_kind(&source, id, AssetKind::Mesh).map_err(|error| error.to_string()),
        )
        .unwrap();
        assets.upload_budget = MESH_BUDGET;
        let mesh = assets
            .resolver
            .assets_for(Role::Client)
            .filter(|asset| asset.entry().kind == AssetKind::Mesh)
            .max_by_key(|asset| asset.entry().size)
            .map(|asset| asset.entry().id.clone())
            .unwrap();
        let mesh = assets.request_mesh(mesh).unwrap();
        while !assets
            .meshes
            .wait_for_worker(Duration::from_millis(50))
            .unwrap_or(false)
        {
            assert!(Instant::now() < deadline, "the mesh was not decoded");
        }
        assets.begin_upload_frame_with(UploadBudget::new(LOADING));
        let written = assets.upload_pending().unwrap();
        assert!(
            written > MESH_BUDGET && written <= LOADING,
            "a loading frame wrote {written} mesh bytes, REN-003's budget {MESH_BUDGET}, its own {LOADING}"
        );
        drop(mesh);
    }

    /// A front end's UI texture cache and a world's assets, each with work waiting to upload: a UI texture, a world
    /// texture and a decoded world mesh (ENG-121, Q-1653). Returns the fixture folder, the assets, the UI cache, the
    /// handles that keep the loads alive, and a second mesh, not yet requested.
    #[cfg(feature = "gpu")]
    #[allow(clippy::type_complexity)]
    fn caches_with_pending_uploads() -> (
        tempfile::TempDir,
        Assets,
        cs_render::TextureCache,
        (
            cs_render::TextureAsset,
            cs_render::TextureAsset,
            cs_render::MeshHandle,
        ),
        cs_pack_core::AssetId,
    ) {
        use std::sync::Arc;
        use std::time::Instant;

        use cs_pack_core::{AssetId, AssetKind, Role};
        use cs_render::TextureCache;

        use crate::assets::read_kind;

        let (folder, mut assets, _options) = fixture_assets(|path| {
            cs_testdata::generate(path).unwrap();
        });
        let ids = |kind| -> Vec<AssetId> {
            assets
                .resolver
                .assets_for(Role::Client)
                .filter(|asset| asset.entry().kind == kind)
                .map(|asset| asset.entry().id.clone())
                .collect()
        };
        let (texture_ids, mesh_ids) = (ids(AssetKind::Texture), ids(AssetKind::Mesh));
        assert!(!texture_ids.is_empty() && mesh_ids.len() >= 2);
        let source = Arc::clone(&assets.resolver);
        let mut ui = TextureCache::new(
            assets.gpu.clone(),
            assets.textures.config(),
            move |id: &AssetId| read_kind(&source, id, AssetKind::Texture).map_err(|error| error.to_string()),
        )
        .unwrap();
        let ui_texture = ui.load_asset(texture_ids[0].clone());
        let world_texture = assets.textures.load_asset(texture_ids[0].clone());
        let mesh = assets.request_mesh(mesh_ids[0].clone()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while ui.upload_pending_bytes() == 0 {
            assert!(Instant::now() < deadline, "the UI texture queued no uploads");
            ui.wait_for_worker(Duration::from_millis(50)).ok();
        }
        while assets.textures.upload_pending_bytes() == 0 {
            assert!(Instant::now() < deadline, "the world texture queued no uploads");
            assets.textures.wait_for_worker(Duration::from_millis(50)).ok();
        }
        while !assets
            .meshes
            .wait_for_worker(Duration::from_millis(50))
            .unwrap_or(false)
        {
            assert!(Instant::now() < deadline, "the mesh was not decoded");
        }
        (
            folder,
            assets,
            ui,
            (ui_texture, world_texture, mesh),
            mesh_ids[1].clone(),
        )
    }

    /// ENG-121, Q-1653: the world's pending upload bytes are one total across its caches, a decoded mesh's bytes
    /// included, and the window host's figure adds the UI texture cache's to it.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_121_pending_upload_bytes_are_the_sum_across_the_caches() {
        let (_folder, assets, ui, held, _) = caches_with_pending_uploads();
        let textures = assets.textures.upload_pending_bytes();
        let meshes = assets.meshes.upload_pending_bytes();
        assert!(textures > 0 && meshes > 0, "textures {textures}, meshes {meshes}");
        assert_eq!(assets.upload_pending_bytes(), textures + meshes);
        assert!(ui.upload_pending_bytes() > 0);
        drop(held);
    }

    /// ENG-121, ENG-048, Q-1653: the budget a frame's uploads hand back (Assets::frame_upload) counts every byte the
    /// frame uploaded, one total: the UI texture cache's uploads, the world's texture and mesh uploads within the
    /// frame's budget, and a blocking mesh load's uploads outside it. Only the budgeted part is spent of the budget.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_121_the_frames_upload_total_counts_both_caches_and_the_meshes() {
        use cs_render::resources::UploadBudget;

        let (_folder, mut assets, mut ui, held, blocking_mesh) = caches_with_pending_uploads();
        let mesh_pending = assets.meshes.upload_pending_bytes();
        assert!(mesh_pending > 0);

        let mut frame = UploadBudget::new(64 << 20);
        let ui_bytes = ui.upload_frame_within(&mut frame).unwrap();
        assets.begin_upload_frame_with(frame);
        let streamed = assets.upload_pending().unwrap();
        // A loader that waits for its mesh: the mesh cache writes it with its own budget, outside the frame's.
        let handle = assets.request_mesh(blocking_mesh).unwrap();
        let blocking = assets.meshes.finish(&handle, Duration::from_secs(30)).unwrap();
        let frame = assets.frame_upload().unwrap();

        assert!(ui_bytes > 0, "the UI cache uploaded nothing");
        assert!(
            streamed > mesh_pending,
            "the world's {streamed} bytes hold the mesh's {mesh_pending} and the texture's"
        );
        assert_eq!(
            assets.meshes.upload_pending_bytes(),
            0,
            "the streamed mesh went whole"
        );
        assert!(blocking > 0, "the blocking mesh uploaded nothing");
        assert_eq!(frame.spent(), ui_bytes + streamed);
        assert_eq!(frame.uploaded(), ui_bytes + streamed + blocking);
        // Counted once: the next frame starts from nothing.
        assets.begin_upload_frame_with(UploadBudget::new(64 << 20));
        assert_eq!(assets.frame_upload().unwrap().uploaded(), 0);
        drop((held, handle));
    }

    /// ENG-041 with FXR-100 (each asset once): the scene keeps the effect library it read on first use. Starting the
    /// same effect again, a point effect and the shake's asset lookup read neither the effect table nor a bundle
    /// again; before, each start read the table and every `preload` row's asset once more on the frame thread.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_041_starting_an_effect_again_reads_the_effect_library_once() {
        use cs_world::effects::{
            EffectCamera,
            hit::{EffectEntity, EffectWorld},
            motion::Motion,
            request::{Destination, EffectRequest, RequestTuning},
        };

        struct NoEntities;
        impl EffectWorld for NoEntities {
            fn entity(&self, _id: u32) -> Option<EffectEntity> {
                None
            }
        }

        let (_folder, mut assets, options) = fixture_assets(|path| {
            cs_testdata::generate_with_capture_assets(path).unwrap();
        });
        let (mut scene, _camera) = enter_zone_one(&mut assets, options);
        let camera = EffectCamera {
            eye: glam::Vec3::new(0.0, 2.0, 6.0),
            look_at: glam::Vec3::ZERO,
            direction: glam::Vec3::NEG_Z,
            rotation: glam::Mat3::IDENTITY,
            near: 0.1,
            vertical_fov: 1.0,
            far: 100.0,
            aspect: None,
        };
        let request = EffectRequest {
            effect_id: 1,
            source: None,
            destination: Destination::Point(glam::Vec3::ZERO),
            motion: Motion::Fixed,
            tag: None,
        };
        for _ in 0..2 {
            let started = assets
                .with_streamed_loads(|assets| {
                    scene.effects_mut().start_gameplay_effect(
                        assets,
                        &NoEntities,
                        &camera,
                        request.clone(),
                        RequestTuning::default(),
                    )
                })
                .unwrap();
            assert!(started.handle.is_some());
            let point = assets
                .with_streamed_loads(|assets| scene.effects_mut().load_point_effect(assets, 2))
                .unwrap();
            assert!(point.is_some());
            assert!(scene.effects_mut().gameplay_effect_asset(&assets, 1).is_some());
        }
        let reads = scene.effects_mut().library_reads();
        let table = cs_profile::compiled_table_id("effects");
        assert_eq!(reads.iter().filter(|id| **id == table).count(), 1, "{reads:?}");
        let mut once = reads.clone();
        once.sort();
        once.dedup();
        assert_eq!(once.len(), reads.len(), "an asset was read twice: {reads:?}");
    }

    /// Row 1 of the capture assets' effect table: its bundle and its mesh part's mesh, and its sound.
    #[cfg(feature = "gpu")]
    const FIRST_USE: u32 = 1;
    #[cfg(feature = "gpu")]
    const FIRST_USE_BUNDLE: &str = "fx/boards.cseffect";
    #[cfg(feature = "gpu")]
    const FIRST_USE_MESH: &str = "meshes/shape_banner.glb";
    #[cfg(feature = "gpu")]
    const FIRST_USE_FRAME: &str = "textures/seq_frame_0.ktx2";
    #[cfg(feature = "gpu")]
    const FIRST_USE_SOUND: u32 = 11;

    #[cfg(feature = "gpu")]
    struct NoEntities;
    #[cfg(feature = "gpu")]
    impl cs_world::effects::hit::EffectWorld for NoEntities {
        fn entity(&self, _id: u32) -> Option<cs_world::effects::hit::EffectEntity> {
            None
        }
    }

    #[cfg(feature = "gpu")]
    fn hosted_camera() -> EffectCamera {
        EffectCamera {
            eye: glam::Vec3::new(0.0, 2.0, 6.0),
            look_at: glam::Vec3::ZERO,
            direction: glam::Vec3::NEG_Z,
            rotation: glam::Mat3::IDENTITY,
            near: 0.1,
            vertical_fov: 1.0,
            far: 100.0,
            aspect: None,
        }
    }

    #[cfg(feature = "gpu")]
    fn hosted_frame(camera: &EffectCamera) -> EffectFrame<'_> {
        EffectFrame {
            camera,
            ground: &cs_world::effects::FlatGround {
                height: 0.0,
                lift: 0.1,
            },
            detail: cs_world::effects::EffectSettings::default().detail,
        }
    }

    /// The capture assets with effect rows 1 and 2 loaded on first use (`preload = false`, FXR-100), mounted for a
    /// host with a worker pool, and zone 1 entered and hosted (ENG-067). The pool lives as long as the returned one.
    #[cfg(feature = "gpu")]
    fn hosted_effects() -> (
        tempfile::TempDir,
        Assets,
        WorldScene,
        Camera,
        crate::tasks::TaskPool,
    ) {
        hosted_effects_without_preload(&[1, 2])
    }

    /// [`hosted_effects`] where only the effect rows `first_use` lack `preload`.
    #[cfg(feature = "gpu")]
    fn hosted_effects_without_preload(
        first_use: &[u32],
    ) -> (
        tempfile::TempDir,
        Assets,
        WorldScene,
        Camera,
        crate::tasks::TaskPool,
    ) {
        use crate::tasks::{PoolConfig, TaskPool};

        let (folder, mut assets, options) = fixture_assets(|path| {
            cs_testdata::generate_with_capture_assets(path).unwrap();
            let table = path.join("tables/effects.toml");
            let mut rows = std::fs::read_to_string(&table).unwrap();
            for id in first_use {
                rows = rows.replace(&format!("id = {id}\n"), &format!("id = {id}\npreload = false\n"));
            }
            std::fs::write(&table, rows).unwrap();
        });
        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        assets.tasks = Some(pool.sender());
        let (mut scene, camera) = enter_zone_one(&mut assets, options);
        scene.use_host_pool();
        (folder, assets, scene, camera, pool)
    }

    /// Replaces the mesh cache with one whose reads of `mesh` wait until the returned gate's guard is dropped.
    #[cfg(feature = "gpu")]
    fn gate_mesh(assets: &mut Assets, mesh: &'static str) -> std::sync::Arc<std::sync::RwLock<()>> {
        use std::sync::{Arc, RwLock};

        use cs_pack_core::AssetKind;

        use crate::assets::read_kind;

        let gate = Arc::new(RwLock::new(()));
        let (source, mesh_gate) = (Arc::clone(&assets.resolver), Arc::clone(&gate));
        assets.meshes = mesh_cache(assets, move |id| {
            if id.as_str() == mesh {
                drop(mesh_gate.read());
            }
            read_kind(&source, id, AssetKind::Mesh).map_err(|error| error.to_string())
        });
        gate
    }

    /// One world frame of a host, in its order (ENG-011): the frame's uploads, the gameplay effects (F6.5) and then
    /// the zone's effects. Returns the sounds of the gameplay effects that started.
    #[cfg(feature = "gpu")]
    fn hosted_step(
        scene: &mut WorldScene,
        assets: &mut Assets,
        camera: &Camera,
        dt: f32,
    ) -> Vec<cs_world::effects::request::EffectSound> {
        assets.begin_upload_frame();
        assets.upload_pending().unwrap();
        let effect_camera = hosted_camera();
        let sounds = scene.with_gameplay_effects(effect_camera.eye, |effects, _| {
            effects.advance_gameplay_effects(dt, &NoEntities, hosted_frame(&effect_camera), |_| {})
        });
        scene
            .settle_effects(
                ENTRY_SIZE,
                assets,
                camera,
                (Duration::from_secs_f32(dt), None),
                &mut [],
            )
            .unwrap();
        sounds
    }

    /// Waits until the mesh cache has decoded what it was reading, so that the next frame's uploads make it resident.
    #[cfg(feature = "gpu")]
    fn wait_for_decode(assets: &mut Assets) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !assets
            .meshes
            .wait_for_worker(Duration::from_millis(50))
            .unwrap_or(false)
        {
            assert!(std::time::Instant::now() < deadline, "the mesh was never decoded");
        }
    }

    #[cfg(feature = "gpu")]
    fn first_use_request() -> cs_world::effects::request::EffectRequest {
        use cs_world::effects::{
            motion::Motion,
            request::{Destination, EffectRequest},
        };

        EffectRequest {
            effect_id: FIRST_USE,
            source: None,
            destination: Destination::Point(glam::Vec3::ZERO),
            motion: Motion::Fixed,
            tag: None,
        }
    }

    /// T-ENG-10's effect case (ENG-067, FXR-100, Q-1641): in play, an effect row without `preload` first used waits
    /// for its mesh. With the mesh resident 3 frames after the call, the call returns its handle at once and with no
    /// sound; frames 1 and 2 neither start nor draw it; on frame 3 it starts, its sound plays (FXR-099), it draws
    /// its mesh part, and its elapsed time is frame 3's step alone.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_067_an_effect_first_used_in_play_starts_on_the_frame_its_mesh_is_resident() {
        use cs_render::MeshLoadState;
        use cs_world::effects::request::{EffectSound, RequestTuning};

        let (_folder, mut assets, mut scene, mut camera, _pool) = hosted_effects();
        let gate = gate_mesh(&mut assets, FIRST_USE_MESH);
        let held = gate.write().unwrap();

        let effect_camera = hosted_camera();
        let started = scene
            .effects_mut()
            .start_gameplay_effect(
                &mut assets,
                &NoEntities,
                &effect_camera,
                first_use_request(),
                RequestTuning::default(),
            )
            .unwrap();
        let handle = started.handle.expect("a waiting start returns its handle");
        assert_eq!(started.sound, None, "the sound waits for the start");
        assert!(scene.effects_mut().gameplay_effect_is_live(handle));
        // The bundle arrives from the pool; its mesh is requested and stays loading behind the gate.
        scene.effects_mut().wait_for_loads(&mut assets);
        let mesh = assets.request_mesh(FIRST_USE_MESH.parse().unwrap()).unwrap();

        for frame in 1..=2 {
            let sounds = hosted_step(&mut scene, &mut assets, &camera, 0.1);
            assert_eq!(mesh.state(), MeshLoadState::Loading);
            assert!(
                sounds.is_empty(),
                "frame {frame} played the waiting effect's sound"
            );
            assert_eq!(
                scene.effects_mut().gameplay_clock(handle),
                None,
                "frame {frame} started it"
            );
            assert_eq!(
                scene
                    .effects_mut()
                    .gameplay_mesh_draws(&assets.gpu, hosted_frame(&effect_camera)),
                0
            );
            assert!(scene.effects_mut().gameplay_effect_is_live(handle));
        }

        drop(held);
        wait_for_decode(&mut assets);
        let sounds = hosted_step(&mut scene, &mut assets, &camera, 0.05);
        assert_eq!(mesh.state(), MeshLoadState::Ready);
        assert_eq!(
            sounds,
            [EffectSound {
                sound_id: FIRST_USE_SOUND,
                position: glam::Vec3::ZERO,
            }]
        );
        assert_eq!(
            scene.effects_mut().gameplay_clock(handle),
            Some(0.05),
            "the elapsed time counts from the frame the mesh is resident"
        );
        assert!(
            scene
                .effects_mut()
                .gameplay_mesh_draws(&assets.gpu, hosted_frame(&effect_camera))
                > 0,
            "the mesh part draws from the effect's first frame"
        );
        drop(
            scene
                .prepare(ENTRY_SIZE, &assets, &mut camera, Duration::ZERO)
                .unwrap(),
        );
    }

    /// ENG-041, ENG-042 with ENG-067: in a hosted scene the first use of an effect row without `preload` reads its
    /// bundle on a pool worker (`cs-worker-<n>`), never on the calling thread, and the call does not wait for it.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_041_a_first_used_effect_bundle_is_read_on_the_pool() {
        use cs_world::effects::request::RequestTuning;

        let (_folder, mut assets, mut scene, _camera, _pool) = hosted_effects();
        let effect_camera = hosted_camera();
        let started = scene
            .effects_mut()
            .start_gameplay_effect(
                &mut assets,
                &NoEntities,
                &effect_camera,
                first_use_request(),
                RequestTuning::default(),
            )
            .unwrap();
        assert!(started.handle.is_some());
        let point = scene.effects_mut().load_point_effect(&mut assets, 2).unwrap();
        assert_eq!(point.as_deref(), Some("fx/particles.cseffect"));
        scene.effects_mut().wait_for_loads(&mut assets);
        let reads = scene.effects_mut().library_read_threads();
        let caller = std::thread::current().name().unwrap_or_default().to_owned();
        for bundle in [FIRST_USE_BUNDLE, "fx/particles.cseffect"] {
            let readers: Vec<_> = reads
                .iter()
                .filter(|(id, _)| id == bundle)
                .map(|(_, thread)| thread.as_str())
                .collect();
            assert_eq!(readers.len(), 1, "{bundle}: {reads:?}");
            assert!(
                readers
                    .iter()
                    .all(|thread| thread.starts_with("cs-worker-") && *thread != caller),
                "{bundle} was read on {readers:?}, the caller is {caller:?}"
            );
        }
    }

    /// ENG-067, FXR-100: rows with `preload` are loaded by the end of the zone-entry loading screen. The preload is
    /// one pool task: it reads the effect table and the bundle on a worker thread, and is ready only once the
    /// bundle's mesh is resident. A scene given it then starts a `preload` row on the call, clock 0 and sound
    /// playing, with no read at all, while a row without `preload` still loads on first use.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_067_preload_rows_are_loaded_by_the_end_of_the_zone_entry_loading_screen() {
        use cs_world::effects::request::RequestTuning;

        use crate::{loading::LoadState, scene::EffectPreload};

        // Row 1 (the board bundle, with a mesh part) keeps `preload`; row 2 loads on first use.
        let (_folder, mut assets, mut scene, _camera, _pool) = hosted_effects_without_preload(&[2]);
        let gate = gate_mesh(&mut assets, FIRST_USE_MESH);
        let held = gate.write().unwrap();
        let mut preload = EffectPreload::start(&assets).unwrap().unwrap();
        let progress = preload.progress();
        assert_eq!(progress.state(), LoadState::Loading);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !preload.is_loaded() {
            assert!(std::time::Instant::now() < deadline, "the preload did not load");
            assets.begin_upload_frame();
            assets.upload_pending().unwrap();
            preload.poll(&mut assets);
            std::thread::sleep(Duration::from_millis(1));
        }
        // Loaded, but the bundle's mesh is not resident: the loading screen still waits.
        for _ in 0..3 {
            assets.begin_upload_frame();
            assets.upload_pending().unwrap();
            assert_eq!(preload.poll(&mut assets), LoadState::Loading);
        }
        drop(held);
        while preload.poll(&mut assets) != LoadState::Ready {
            assert!(
                std::time::Instant::now() < deadline,
                "the preloaded mesh did not load"
            );
            assets.begin_upload_frame();
            assets.upload_pending().unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(progress.state(), LoadState::Ready);
        let reads = preload.read_threads();
        let caller = std::thread::current().name().unwrap_or_default().to_owned();
        assert!(reads.iter().any(|(id, _)| id == FIRST_USE_BUNDLE), "{reads:?}");
        assert!(
            !reads.iter().any(|(id, _)| id == "fx/particles.cseffect"),
            "{reads:?}"
        );
        assert!(
            reads
                .iter()
                .all(|(_, thread)| thread.starts_with("cs-worker-") && *thread != caller),
            "{reads:?}"
        );

        scene.use_effect_preload(&preload);
        let effect_camera = hosted_camera();
        let started = scene
            .effects_mut()
            .start_gameplay_effect(
                &mut assets,
                &NoEntities,
                &effect_camera,
                first_use_request(),
                RequestTuning::default(),
            )
            .unwrap();
        let handle = started.handle.unwrap();
        assert_eq!(started.sound.map(|sound| sound.sound_id), Some(FIRST_USE_SOUND));
        assert_eq!(scene.effects_mut().gameplay_clock(handle), Some(0.0));
        assert_eq!(scene.effects_mut().library_reads(), Vec::<String>::new());
        // A row without `preload` still loads on first use, on the pool.
        let point = scene.effects_mut().load_point_effect(&mut assets, 2).unwrap();
        assert_eq!(point.as_deref(), Some("fx/particles.cseffect"));
        scene.effects_mut().wait_for_loads(&mut assets);
        assert_eq!(scene.effects_mut().library_reads(), ["fx/particles.cseffect"]);
    }

    /// FXR-100, ENG-053, TEX-014 (#94): a `preload` row's textures load with the preload, as its meshes do. Once the
    /// preload is ready and its textures are uploaded, reads of the bundle's frame textures are held back; the row
    /// then starts on the call and its first frame draws every part with its own texture, none with TEX-014's
    /// placeholder (a flat 1 × 1 grey in the part's blending, which a texture first requested at the start shows).
    #[cfg(feature = "gpu")]
    #[test]
    fn fxr_100_a_preloaded_effect_draws_its_own_textures_from_its_first_frame() {
        use std::sync::{Arc, RwLock};

        use cs_pack_core::{AssetId, AssetKind};
        use cs_render::{LoadState, TextureCache};
        use cs_world::effects::request::RequestTuning;

        use crate::{assets::read_kind, loading::LoadState as PreloadState, scene::EffectPreload};

        // Row 1 (the board bundle: a billboard, a ground part and a mesh part) keeps `preload`.
        let (_folder, mut assets, mut scene, camera, _pool) = hosted_effects_without_preload(&[2]);
        let gate = Arc::new(RwLock::new(()));
        let (source, texture_gate) = (Arc::clone(&assets.resolver), Arc::clone(&gate));
        assets.textures = TextureCache::new(
            assets.gpu.clone(),
            assets.textures.config(),
            move |id: &AssetId| {
                if id.as_str().starts_with("textures/seq_frame_") {
                    drop(texture_gate.read());
                }
                read_kind(&source, id, AssetKind::Texture).map_err(|error| error.to_string())
            },
        )
        .unwrap();
        let mut preload = EffectPreload::start(&assets).unwrap().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while preload.poll(&mut assets) != PreloadState::Ready || preload.loading_textures() > 0 {
            assert!(std::time::Instant::now() < deadline, "the preload did not load");
            assets.begin_upload_frame();
            assets.upload_pending().unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        let held = gate.write().unwrap();

        scene.use_effect_preload(&preload);
        let effect_camera = hosted_camera();
        let handle = scene
            .effects_mut()
            .start_gameplay_effect(
                &mut assets,
                &NoEntities,
                &effect_camera,
                first_use_request(),
                RequestTuning::default(),
            )
            .unwrap()
            .handle
            .unwrap();
        hosted_step(&mut scene, &mut assets, &camera, 0.05);
        assert_eq!(scene.effects_mut().gameplay_clock(handle), Some(0.05));
        let textures = scene
            .effects_mut()
            .gameplay_frame_textures(hosted_frame(&effect_camera));
        assert!(
            textures.len() >= 2,
            "the billboard and the ground part draw on the first frame: {textures:?}"
        );
        for (id, state) in &textures {
            assert_eq!(
                *state,
                Some(LoadState::Ready),
                "{id} draws TEX-014's placeholder on the effect's first frame"
            );
        }
        drop(held);
    }

    /// ENG-067: a waiting gameplay effect that is stopped never starts, even once its mesh is resident; nor does a
    /// waiting point effect that is stopped, and neither plays a sound.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_067_a_waiting_effect_that_is_stopped_never_starts() {
        use cs_render::MeshLoadState;
        use cs_world::effects::request::RequestTuning;

        let (_folder, mut assets, mut scene, camera, _pool) = hosted_effects();
        let gate = gate_mesh(&mut assets, FIRST_USE_MESH);
        let held = gate.write().unwrap();
        let effect_camera = hosted_camera();
        let handle = scene
            .effects_mut()
            .start_gameplay_effect(
                &mut assets,
                &NoEntities,
                &effect_camera,
                first_use_request(),
                RequestTuning::default(),
            )
            .unwrap()
            .handle
            .unwrap();
        let asset = scene
            .effects_mut()
            .load_point_effect(&mut assets, FIRST_USE)
            .unwrap()
            .unwrap();
        let serial = scene
            .effects_mut()
            .place_point_effect(&asset, glam::Vec3::ZERO)
            .unwrap();
        scene.effects_mut().wait_for_loads(&mut assets);
        hosted_step(&mut scene, &mut assets, &camera, 0.1);
        scene.effects_mut().stop_gameplay_effect(handle);
        scene.effects_mut().stop_point_effect(serial);
        assert!(!scene.effects_mut().gameplay_effect_is_live(handle));
        assert!(!scene.effects_mut().move_point_effect(serial, None));

        drop(held);
        wait_for_decode(&mut assets);
        let mesh = assets.request_mesh(FIRST_USE_MESH.parse().unwrap()).unwrap();
        for _ in 0..3 {
            let sounds = hosted_step(&mut scene, &mut assets, &camera, 0.1);
            assert!(sounds.is_empty(), "a stopped effect played its sound");
        }
        assert_eq!(mesh.state(), MeshLoadState::Ready);
        assert_eq!(scene.effects_mut().gameplay_clock(handle), None);
        assert!(!scene.effects_mut().gameplay_effect_is_live(handle));
        assert_eq!(scene.effects_mut().point_state(serial), None);
    }

    /// ENG-067 (Q-1641), TEX-014: textures that are not uploaded do not hold an effect's start. With its frame
    /// texture still loading, an effect first used starts on the first frame its mesh is resident, and so do a point
    /// effect, at the position it was moved to while waiting, and a status attachment, each with the serial taken at
    /// its call.
    #[cfg(feature = "gpu")]
    #[test]
    fn eng_067_textures_not_ready_do_not_delay_the_start() {
        use std::sync::{Arc, RwLock};

        use cs_pack_core::{AssetId, AssetKind};
        use cs_render::{LoadState, MeshLoadState, TextureCache};
        use cs_world::effects::request::RequestTuning;

        use crate::assets::read_kind;

        let (_folder, mut assets, mut scene, camera, _pool) = hosted_effects();
        let gate = Arc::new(RwLock::new(()));
        let held = gate.write().unwrap();
        let (source, texture_gate) = (Arc::clone(&assets.resolver), Arc::clone(&gate));
        assets.textures = TextureCache::new(
            assets.gpu.clone(),
            assets.textures.config(),
            move |id: &AssetId| {
                if id.as_str() == FIRST_USE_FRAME {
                    drop(texture_gate.read());
                }
                read_kind(&source, id, AssetKind::Texture).map_err(|error| error.to_string())
            },
        )
        .unwrap();
        let mesh_gate = gate_mesh(&mut assets, FIRST_USE_MESH);
        let mesh_held = mesh_gate.write().unwrap();

        let effect_camera = hosted_camera();
        let handle = scene
            .effects_mut()
            .start_gameplay_effect(
                &mut assets,
                &NoEntities,
                &effect_camera,
                first_use_request(),
                RequestTuning::default(),
            )
            .unwrap()
            .handle
            .unwrap();
        let asset = scene
            .effects_mut()
            .load_point_effect(&mut assets, FIRST_USE)
            .unwrap()
            .unwrap();
        let serial = scene
            .effects_mut()
            .place_point_effect(&asset, glam::Vec3::ZERO)
            .unwrap();
        let status = (7, 9, None);
        scene.effects_mut().begin_status_frame();
        scene
            .effects_mut()
            .status_attachment(&mut assets, status, FIRST_USE, glam::Vec3::X, 0.0, true)
            .unwrap();
        scene.effects_mut().finish_status_frame();
        scene.effects_mut().wait_for_loads(&mut assets);
        let moved = glam::Vec3::new(1.0, 0.0, -2.0);
        assert!(scene.effects_mut().move_point_effect(serial, Some(moved)));
        let mesh = assets.request_mesh(FIRST_USE_MESH.parse().unwrap()).unwrap();
        let frame = assets.textures.load_asset(FIRST_USE_FRAME.parse().unwrap());
        hosted_step(&mut scene, &mut assets, &camera, 0.1);
        assert_eq!(scene.effects_mut().gameplay_clock(handle), None);

        drop(mesh_held);
        wait_for_decode(&mut assets);
        let sounds = hosted_step(&mut scene, &mut assets, &camera, 0.05);
        scene.effects_mut().begin_status_frame();
        scene
            .effects_mut()
            .status_attachment(&mut assets, status, FIRST_USE, glam::Vec3::X, 0.0, true)
            .unwrap();
        scene.effects_mut().finish_status_frame();
        assert_eq!(mesh.state(), MeshLoadState::Ready);
        assert_eq!(
            frame.state(),
            LoadState::Loading,
            "the frame texture is still loading"
        );
        assert_eq!(sounds.len(), 1);
        assert_eq!(scene.effects_mut().gameplay_clock(handle), Some(0.05));
        assert_eq!(scene.effects_mut().point_state(serial), Some((0.05, moved)));
        let (status_serial, status_clock) = scene.effects_mut().status_state(status).unwrap();
        assert_eq!(
            status_serial,
            serial + 1,
            "the status keeps the serial of its first frame"
        );
        assert_eq!(status_clock, 0.0);
        drop(held);
    }

    /// The vertex count of the lines `lines` would upload: two per segment.
    #[cfg(feature = "gpu")]
    fn line_vertices(lines: &Lines, gpu: &cs_render::GpuDevice) -> Option<u32> {
        lines.upload(gpu).map(|(_, vertices)| vertices)
    }

    /// REN-060: the viewer's debug lines are two vertices per segment: twelve edges for a box, a line each way per
    /// grid step, three edges for each whole triangle of a wire (indexed or not, or only the active indices) and
    /// one segment for each normal up to the active count. Segments past the byte limit are dropped whole.
    #[cfg(feature = "gpu")]
    #[test]
    fn ren_060_debug_lines_draw_two_vertices_per_segment_within_their_limit() {
        use cs_formats::mesh::Indices;
        use glam::Mat4;

        use crate::scene::camera::Aabb;

        let gpu = cs_render::GpuDevice::headless().unwrap();
        let fresh = || Lines::new(Mat4::IDENTITY, 1 << 20);
        let drawn = |draw: &dyn Fn(&mut Lines)| {
            let mut lines = fresh();
            draw(&mut lines);
            line_vertices(&lines, &gpu)
        };
        assert_eq!(line_vertices(&fresh(), &gpu), None, "no lines, nothing to upload");
        let unit = Aabb::new(Vec3::ZERO, Vec3::ONE);
        assert_eq!(
            drawn(&|lines| lines.bounds(unit)),
            Some(24),
            "a box has twelve edges"
        );
        assert_eq!(
            drawn(&|lines| lines.grid(3)),
            Some(2 * 2 * 7),
            "a line each way for -3..=3"
        );
        assert_eq!(drawn(&|lines| lines.grid(0)), Some(4), "the two axes");
        assert_eq!(
            drawn(&|lines| lines.triangle([Vec3::ZERO, Vec3::X, Vec3::Y])),
            Some(6)
        );

        let positions: Vec<[f32; 3]> = (0..7).map(|i| [i as f32, (i * i) as f32, 1.0]).collect();
        let wire = |indices: Indices, active: Option<&[u32]>| {
            let mut lines = fresh();
            lines.wire(&positions, &indices, active, Mat4::IDENTITY, None);
            line_vertices(&lines, &gpu)
        };
        assert_eq!(
            wire(Indices::None, None),
            Some(12),
            "seven unindexed vertices are two triangles"
        );
        assert_eq!(
            wire(Indices::U16(vec![0, 1, 2, 3, 4, 9, 4, 5]), None),
            Some(6),
            "a triangle with an index out of range and a trailing pair draw nothing"
        );
        assert_eq!(wire(Indices::U32(vec![0, 1, 2, 2, 3, 4]), None), Some(12));
        assert_eq!(
            wire(Indices::U32(vec![0, 1, 2, 2, 3, 4]), Some(&[4, 5, 6])),
            Some(6),
            "the active indices replace the primitive's"
        );
        assert_eq!(wire(Indices::U16(Vec::new()), None), None);

        let normals = vec![[0.0, 1.0, 0.0]; 3];
        let normal_lines = |active| {
            let mut lines = fresh();
            lines.normals(&positions[..3], &normals, Mat4::IDENTITY, active, 0.1);
            line_vertices(&lines, &gpu)
        };
        assert_eq!(normal_lines(2), Some(4), "the active vertices only");
        assert_eq!(normal_lines(10), Some(6), "at most one per vertex");
        assert_eq!(normal_lines(0), None);

        // 28 bytes a vertex: room for exactly five segments, then one byte short of five.
        let mut lines = Lines::new(Mat4::IDENTITY, 28 * 2 * 5);
        lines.bounds(unit);
        assert_eq!(line_vertices(&lines, &gpu), Some(10));
        let mut lines = Lines::new(Mat4::IDENTITY, 28 * 2 * 5 - 1);
        lines.bounds(unit);
        assert_eq!(line_vertices(&lines, &gpu), Some(8));
    }

    /// The triangle and vertex counts of every primitive of a mesh asset, as its single-node scene draws them.
    #[cfg(feature = "gpu")]
    fn mesh_counts(assets: &Assets, id: &str) -> (usize, usize) {
        let bytes = assets.read(id, cs_pack_core::AssetKind::Mesh).unwrap();
        let mesh = cs_formats::mesh::MeshAsset::from_slice(&bytes).unwrap();
        mesh.meshes().iter().flat_map(|mesh| &mesh.primitives).fold(
            (0, 0),
            |(triangles, vertices), primitive| {
                let indices = match &primitive.indices {
                    cs_formats::mesh::Indices::None => primitive.positions.len(),
                    indices => indices.to_u32().len(),
                };
                (triangles + indices / 3, vertices + primitive.positions.len())
            },
        )
    }

    /// REN-060: a previewed mesh's debug views each add their own lines: the wireframe three edges per triangle,
    /// the normals one segment per vertex where the mesh has normals, the bounds one box, and the collision view
    /// the wire of the collision meshes only, in place of (not as well as) their wireframe.
    #[cfg(feature = "gpu")]
    #[test]
    fn ren_060_mesh_debug_views_draw_their_own_lines() {
        use crate::scene::{draw::Placement, geometry::Geometry};

        let (_folder, mut assets, _options) = fixture_assets(|root| {
            cs_testdata::generate(root).unwrap();
        });
        let gpu = assets.gpu.clone();
        let lines = |assets: &Assets, geometry: &mut Geometry, debug: PreviewDebug| {
            let mut view = View::preview(&Camera::default(), ENTRY_SIZE, Duration::ZERO, debug);
            view.fixed = true;
            view.full_detail = true;
            let mut lines = Lines::new(view.clip(), 1 << 24);
            geometry
                .prepare(assets, &view, Placement::default(), None, &mut lines)
                .unwrap();
            line_vertices(&lines, &gpu)
        };
        let wireframe = PreviewDebug {
            wireframe: true,
            ..PreviewDebug::default()
        };
        let normals = PreviewDebug {
            normals: true,
            ..PreviewDebug::default()
        };
        let bounds = PreviewDebug {
            bounds: true,
            ..PreviewDebug::default()
        };
        let collision = PreviewDebug {
            collision: true,
            ..PreviewDebug::default()
        };
        let all = PreviewDebug {
            grid: true,
            wireframe: true,
            bounds: true,
            collision: true,
            normals: true,
        };

        let id = "meshes/attrs_pos_norm_uv0.glb";
        let (triangles, vertices) = mesh_counts(&assets, id);
        assert!(triangles > 0 && vertices > 0);
        let mut mesh = Geometry::load(&mut assets, &id.parse().unwrap()).unwrap();
        assert!(!mesh.is_shape());
        assert_eq!(lines(&assets, &mut mesh, PreviewDebug::default()), None);
        let wire = 6 * triangles as u32;
        assert_eq!(lines(&assets, &mut mesh, wireframe), Some(wire));
        assert_eq!(lines(&assets, &mut mesh, normals), Some(2 * vertices as u32));
        assert_eq!(lines(&assets, &mut mesh, bounds), Some(24));
        assert_eq!(lines(&assets, &mut mesh, collision), None, "no collision meshes");
        assert_eq!(
            lines(&assets, &mut mesh, all),
            Some(wire + 2 * vertices as u32 + 24)
        );

        let id = "meshes/attrs_pos_only.glb";
        let (triangles, _) = mesh_counts(&assets, id);
        let mut unindexed = Geometry::load(&mut assets, &id.parse().unwrap()).unwrap();
        assert_eq!(lines(&assets, &mut unindexed, normals), None, "no normals");
        assert_eq!(
            lines(&assets, &mut unindexed, wireframe),
            Some(6 * triangles as u32)
        );

        let id = "meshes/collision_standalone.glb";
        let (triangles, _) = mesh_counts(&assets, id);
        let mut solid = Geometry::load(&mut assets, &id.parse().unwrap()).unwrap();
        let collision_wire = Some(6 * triangles as u32);
        assert_eq!(lines(&assets, &mut solid, collision), collision_wire);
        assert_eq!(
            lines(
                &assets,
                &mut solid,
                PreviewDebug {
                    wireframe: true,
                    collision: true,
                    ..PreviewDebug::default()
                }
            ),
            collision_wire,
            "drawn once"
        );
    }

    /// REN-060: a previewed character's debug views each add their own lines: its parts' wireframe and normals,
    /// its collision part's wire, and one box around it all, whatever the pose request.
    #[cfg(feature = "gpu")]
    #[test]
    fn ren_060_character_debug_views_draw_their_own_lines() {
        use crate::scene::{Character, character::PoseRequest};

        let (_folder, mut assets, options) = fixture_assets(|root| {
            cs_testdata::generate(root).unwrap();
        });
        let drawer = CharacterDrawer::with_colour_pipeline(&assets.gpu, options.color_pipeline).unwrap();
        let id = "characters/hero/hero.cschr".parse().unwrap();
        let character = Character::load(&mut assets, &id).unwrap();
        let mut camera = Camera::default();
        camera.frame_bounds(character.bounds());
        let mut objects = vec![Object::from(Preview::Character(Box::new(character)))];
        let lines = |objects: &mut [Object], debug| {
            let mut view = View::preview(&camera, ENTRY_SIZE, Duration::ZERO, debug);
            view.fixed = true;
            view.full_detail = true;
            let mut lines = Lines::new(view.clip(), 1 << 24);
            ObjectDraws::prepare(&assets, &drawer, objects, &view, &mut lines, None).unwrap();
            line_vertices(&lines, &assets.gpu).unwrap_or(0)
        };
        let view = |wireframe, normals, bounds, collision| PreviewDebug {
            grid: false,
            wireframe,
            normals,
            bounds,
            collision,
        };
        assert_eq!(lines(&mut objects, view(false, false, false, false)), 0);
        assert_eq!(
            lines(&mut objects, view(false, false, true, false)),
            24,
            "one box"
        );
        let wire = lines(&mut objects, view(true, false, false, false));
        let normals = lines(&mut objects, view(false, true, false, false));
        let collision = lines(&mut objects, view(false, false, false, true));
        assert!(wire > 0 && wire % 6 == 0, "{wire}");
        assert!(normals > 0 && normals % 2 == 0, "{normals}");
        assert!(collision > 0 && collision % 6 == 0, "{collision}");
        assert_eq!(
            lines(&mut objects, view(true, true, true, true)),
            wire + normals + collision + 24
        );
        for pose in [PoseRequest::Bind, PoseRequest::Frame { clip: 2, frame: 70.0 }] {
            objects[0].pose = Some(pose);
            assert_eq!(
                lines(&mut objects, view(true, false, true, false)),
                wire + 24,
                "{pose:?}"
            );
        }
    }

    /// The viewer's previews: a mesh, a shape or a character, each labelled as such with the bounds of the asset
    /// it shows; other kinds are refused. The scene renderer draws them over the clear colour, and the debug grid
    /// with its red x and blue z axes.
    #[cfg(feature = "gpu")]
    #[test]
    fn scene_renderer_draws_previews_and_the_debug_grid() {
        use cs_pack_core::AssetKind;
        use cs_render::OffscreenTarget;

        use crate::scene::{Character, SceneRenderer, geometry::Geometry};

        let (_folder, mut assets, options) = fixture_assets(|root| {
            cs_testdata::generate(root).unwrap();
        });
        let mesh = "meshes/indices_u16.glb".parse().unwrap();
        let shape = "meshes/shape_banner.glb".parse().unwrap();
        let hero = "characters/hero/hero.cschr".parse().unwrap();
        let mesh_preview = Preview::load(&mut assets, &mesh, AssetKind::Mesh).unwrap();
        let shape_preview = Preview::load(&mut assets, &shape, AssetKind::Mesh).unwrap();
        let hero_preview = Preview::load(&mut assets, &hero, AssetKind::Character).unwrap();
        assert_eq!(mesh_preview.label(), "mesh");
        assert_eq!(shape_preview.label(), "shape");
        assert_eq!(hero_preview.label(), "character");
        assert_eq!(
            mesh_preview.bounds(),
            Geometry::load(&mut assets, &mesh).unwrap().bounds()
        );
        assert_eq!(
            shape_preview.bounds(),
            Geometry::load(&mut assets, &shape).unwrap().bounds()
        );
        assert_eq!(
            hero_preview.bounds(),
            Character::load(&mut assets, &hero).unwrap().bounds()
        );
        let error = Preview::load(&mut assets, &mesh, AssetKind::Texture).unwrap_err();
        assert!(error.to_string().contains("cannot be previewed"), "{error}");

        let size = ENTRY_SIZE;
        let mut renderer = SceneRenderer::new(&assets.gpu, options).unwrap();
        let mut output = OffscreenTarget::with_device(&assets.gpu, size, options).unwrap();
        let mut render = |objects: &mut [Object], view: &View, grid: Option<i32>| {
            let prepared = match grid {
                Some(grid) => renderer.prepare(size, &assets, objects, view, grid),
                None => renderer.prepare_lit(size, &assets, objects, view),
            }
            .unwrap();
            output.render(view.clear, |pass| prepared.present(pass)).unwrap();
            output.read_back().unwrap()
        };
        let pixels = |image: &cs_platform::window::RgbaImage| -> Vec<[u8; 4]> {
            image.rgba.as_chunks::<4>().0.to_vec()
        };
        let centre = |image: &cs_platform::window::RgbaImage| {
            let at = (image.height / 2 * image.width + image.width / 2) as usize;
            pixels(image)[at]
        };

        let mut view = View::preview(&Camera::default(), size, Duration::ZERO, PreviewDebug::default());
        view.fixed = true;
        view.full_detail = true;
        let empty = render(&mut [], &view, Some(20));
        let background = centre(&empty);
        assert!(
            pixels(&empty).iter().all(|&pixel| pixel == background),
            "the clear colour only"
        );
        view.debug.grid = true;
        let grid = pixels(&render(&mut [], &view, Some(20)));
        let tinted = |pixel: &[u8; 4], channel: usize| {
            (0..3)
                .filter(|&other| other != channel)
                .all(|other| i32::from(pixel[channel]) > i32::from(pixel[other]) + 40)
        };
        assert!(grid.iter().any(|pixel| tinted(pixel, 0)), "the red x axis");
        assert!(grid.iter().any(|pixel| tinted(pixel, 2)), "the blue z axis");
        assert!(
            !pixels(&empty)
                .iter()
                .any(|pixel| tinted(pixel, 0) || tinted(pixel, 2))
        );
        view.debug.grid = false;

        for preview in [mesh_preview, shape_preview, hero_preview] {
            let label = preview.label();
            let mut camera = Camera::default();
            camera.frame_bounds(preview.bounds());
            let view = View {
                fixed: true,
                full_detail: true,
                ..View::preview(&camera, size, Duration::ZERO, PreviewDebug::default())
            };
            let mut objects = [Object::from(preview)];
            for grid in [Some(0), None] {
                let image = render(&mut objects, &view, grid);
                assert_ne!(centre(&image), background, "{label} {grid:?}");
            }
        }
    }

    /// The synthetic hero as a viewer previews it, with its own fixture assets.
    #[cfg(feature = "gpu")]
    fn hero_preview() -> (tempfile::TempDir, Assets, crate::scene::Character) {
        let (folder, mut assets, _options) = fixture_assets(|root| {
            cs_testdata::generate(root).unwrap();
        });
        let id = "characters/hero/hero.cschr".parse().unwrap();
        let character = crate::scene::Character::load(&mut assets, &id).unwrap();
        (folder, assets, character)
    }

    /// The viewer's character controls: play and pause, speed, the main and upper-body clips, scrubbing (held
    /// inside the clip, and kept when the loop mode changes), parts and plugs by slot and an explicit LOD. A
    /// scrubbed frame is where playback resumes.
    #[cfg(feature = "gpu")]
    #[test]
    fn character_preview_controls_change_the_playback_and_the_outfit() {
        use crate::scene::{
            character::{CharacterAction, LoopMode},
            draw::Placement,
        };

        let (_folder, mut assets, mut character) = hero_preview();
        assert!(character.playing());
        assert_eq!(character.speed(), 1.0);
        assert_eq!(character.loop_mode(), LoopMode::Authored);
        assert_eq!(character.lod_override(), None);
        assert_eq!((character.main(), character.upper()), (0, None));
        assert!(character.has_upper());
        assert!((character.seconds_per_frame() - 1.0 / 30.0).abs() < 1e-6);

        character.apply(&mut assets, CharacterAction::PlayPause).unwrap();
        assert!(!character.playing());
        character.apply(&mut assets, CharacterAction::Speed(2.5)).unwrap();
        assert_eq!(character.speed(), 2.5);
        character.apply(&mut assets, CharacterAction::Clip(1)).unwrap();
        assert_eq!(character.main(), 1);
        assert_eq!(
            character.main_frame(),
            (30.0, 0),
            "the walk starts at its first frame"
        );

        character
            .apply(&mut assets, CharacterAction::Scrub(45.0))
            .unwrap();
        assert_eq!(character.frame(), 45.0);
        character
            .apply(&mut assets, CharacterAction::Scrub(f32::NAN))
            .unwrap();
        assert_eq!(character.frame(), 45.0, "a non-finite frame is ignored");
        character
            .apply(&mut assets, CharacterAction::Scrub(1_000.0))
            .unwrap();
        assert_eq!(character.frame(), 60.0, "held at the clip's end");
        character
            .apply(&mut assets, CharacterAction::Scrub(44.0))
            .unwrap();
        character
            .apply(&mut assets, CharacterAction::Loop(LoopMode::Once))
            .unwrap();
        assert_eq!(character.loop_mode(), LoopMode::Once);
        assert_eq!(character.frame(), 44.0, "the loop mode keeps the frame");

        // Resuming plays on from the scrubbed frame.
        character.apply(&mut assets, CharacterAction::PlayPause).unwrap();
        let view = View::preview(
            &Camera::default(),
            ENTRY_SIZE,
            Duration::ZERO,
            PreviewDebug::default(),
        );
        character
            .update_preview(&assets, &view, Placement::default(), Duration::ZERO)
            .unwrap();
        let (frame, loops) = character.main_frame();
        assert!((frame - 44.0).abs() < 0.01 && loops == 0, "{frame} {loops}");

        character.apply(&mut assets, CharacterAction::Upper(3)).unwrap();
        assert_eq!(character.upper(), Some(3));
        assert_eq!(character.main(), 1, "the main clip plays on below");

        character
            .apply(&mut assets, CharacterAction::Lod(Some(3)))
            .unwrap();
        assert_eq!(character.lod_override(), Some(3));
        assert!(
            character
                .apply(&mut assets, CharacterAction::Lod(Some(4)))
                .is_err()
        );
        assert_eq!(character.lod_override(), Some(3), "a refused LOD changes nothing");
        character.apply(&mut assets, CharacterAction::Lod(None)).unwrap();
        assert_eq!(character.lod_override(), None);

        let plug = |character: &crate::scene::Character| {
            character
                .plug_slots()
                .find(|(slot, _)| *slot == "right_hand")
                .and_then(|(_, plug)| plug)
                .map(|(_, enabled)| enabled)
        };
        assert_eq!(plug(&character), Some(true));
        let disable = CharacterAction::Plug {
            slot: "right_hand".into(),
            enabled: false,
        };
        character.apply(&mut assets, disable).unwrap();
        assert_eq!(plug(&character), Some(false));
        let error = character
            .apply(
                &mut assets,
                CharacterAction::Plug {
                    slot: "nowhere".into(),
                    enabled: true,
                },
            )
            .unwrap_err();
        assert!(error.to_string().contains("no plug in nowhere"), "{error}");

        let head: cs_pack_core::AssetId = "characters/hero/head.part.glb".parse().unwrap();
        let part = |character: &crate::scene::Character| {
            character
                .part_slots()
                .find(|(slot, _)| *slot == "head")
                .and_then(|(_, id)| id.cloned())
        };
        assert_eq!(part(&character), Some(head.clone()));
        let dressed = character.bounds();
        character
            .apply(
                &mut assets,
                CharacterAction::Part {
                    slot: "head".into(),
                    id: None,
                },
            )
            .unwrap();
        assert_eq!(part(&character), None);
        assert_ne!(character.bounds(), dressed, "the bounds follow the parts worn");
        character
            .apply(
                &mut assets,
                CharacterAction::Part {
                    slot: "head".into(),
                    id: Some(head.clone()),
                },
            )
            .unwrap();
        assert_eq!(part(&character), Some(head.clone()));
        assert_eq!(character.bounds(), dressed);
        let error = character
            .apply(
                &mut assets,
                CharacterAction::Part {
                    slot: "tail".into(),
                    id: Some(head),
                },
            )
            .unwrap_err();
        assert!(error.to_string().contains("unknown part slot tail"), "{error}");
    }

    /// CHR-035: a plug naming `character` carries a whole animated character on the wearer's joint. It loads that
    /// character's parts only (no collision part or plugs of its own), starts on its clip 0 looped and follows its
    /// clip map from the wearer's playing clip on its own clock at rate 1, as cs-world's animation does with the same
    /// map and times: the wearer's speed does not stretch it, a pause stops it, a `once` clip holds and an unmapped
    /// wearer clip keeps it. It draws one more skinned character draw than the wearer without it.
    #[cfg(feature = "gpu")]
    #[test]
    fn chr_035_a_skeletal_plug_plays_its_own_clips_on_the_wearer_joint() {
        use cs_formats::character::plug::{ClipMapRow, JointRef, Plug, PlugClip};
        use cs_formats::character::{ClipTable, Skeleton, Timeline, clips, descriptor};
        use cs_pack_core::{AssetId, AssetKind};
        use cs_world::animation::Animation;
        use cs_world::character_runtime::skeletal::ClipMap;

        use crate::assets::read_kind;
        use crate::scene::character::{CharacterAction, CharacterDrawContext, CharacterFrameDraw};
        use crate::scene::draw::Placement;

        let rows = vec![
            ClipMapRow {
                from: 0,
                to: 0,
                slot: PlugClip::Name("idle".into()),
                once: false,
            },
            ClipMapRow {
                from: 1,
                to: 1,
                slot: PlugClip::Index(1),
                once: false,
            },
            ClipMapRow {
                from: 2,
                to: 2,
                slot: PlugClip::Name("attack".into()),
                once: true,
            },
        ];
        let map_rows = rows.clone();
        let (_folder, mut assets, _options) = fixture_assets(move |root| {
            cs_testdata::generate(root).unwrap();
            let hero = root.join("characters/hero");
            let mut bow = Plug::skeletal(
                "characters/hero/hero.cschr",
                JointRef::Name("hand_r".into()),
                map_rows,
            );
            bow.offset = [0.0, 0.1, 0.0];
            bow.scale = [0.5; 3];
            std::fs::write(hero.join("bow.csplug"), bow.to_toml()).unwrap();
            let mut archer = descriptor::parse(&std::fs::read(hero.join("hero.cschr")).unwrap()).unwrap();
            archer.plugs.get_mut("right_hand").unwrap().plug = "characters/hero/bow.csplug".into();
            std::fs::write(hero.join("archer.cschr"), archer.to_toml()).unwrap();
        });
        let archer: AssetId = "characters/hero/archer.cschr".parse().unwrap();
        let hero: AssetId = "characters/hero/hero.cschr".parse().unwrap();
        let mut character = crate::scene::Character::load(&mut assets, &archer).unwrap();

        // The plug character's parts, in slot order; never its collision part, plugs or cloaks.
        let loaded = character.skeletal_plugs();
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            (loaded[0].slot.as_str(), &loaded[0].character),
            ("right_hand", &hero)
        );
        let part = |name: &str| -> AssetId { format!("characters/hero/{name}.part.glb").parse().unwrap() };
        assert_eq!(loaded[0].parts, [part("head"), part("lower"), part("upper")]);
        assert_eq!((loaded[0].clip, loaded[0].frame, loaded[0].once), (0, 0.0, false));

        // The reference: cs-world's animation of the plug character, driven by the same map.
        let inner =
            descriptor::parse(&read_kind(&assets.resolver, &hero, AssetKind::Character).unwrap()).unwrap();
        let read = |id: &str, kind| read_kind(&assets.resolver, &id.parse().unwrap(), kind).unwrap();
        let skeleton = Skeleton::from_slice(&read(&inner.skeleton, AssetKind::Skeleton)).unwrap();
        let timeline = Timeline::from_slice(&read(&inner.timeline, AssetKind::Animation)).unwrap();
        let table: ClipTable = clips::parse(&read(&inner.clips, AssetKind::Animation)).unwrap();
        let map = ClipMap::resolve(&rows, &table).unwrap();
        let mut reference = Animation::new(
            &skeleton,
            &timeline,
            &table,
            0,
            &inner.layers,
            assets.profile.speed,
        )
        .unwrap();
        let mut check = |character: &mut crate::scene::Character, wearer, seconds: f32, label: &str| {
            map.tick(&mut reference, Some(wearer), seconds).unwrap();
            let main = *reference.main();
            let status = character.skeletal_plugs().remove(0);
            assert_eq!(
                (status.clip, status.frame, status.once),
                (main.clip, main.frame, main.once_and_hold),
                "{label}"
            );
            let joints: Vec<_> = reference.pose().joint_matrices().to_vec();
            assert_eq!(character.skeletal_plug_joints(), [joints], "{label}");
            main
        };

        let view = View::preview(
            &Camera::default(),
            ENTRY_SIZE,
            Duration::ZERO,
            PreviewDebug::default(),
        );
        let step = |character: &mut crate::scene::Character, assets: &Assets, seconds: f32| {
            character
                .update_preview(
                    assets,
                    &view,
                    Placement::default(),
                    Duration::from_secs_f32(seconds),
                )
                .unwrap();
        };
        step(&mut character, &assets, 0.25);
        let idle = check(&mut character, 0, 0.25, "clip 0 looped at rate 1");
        assert!((idle.frame - 7.5).abs() < 1e-3, "{idle:?}");
        character.apply(&mut assets, CharacterAction::Speed(3.0)).unwrap();
        step(&mut character, &assets, 0.25);
        let idle = check(
            &mut character,
            0,
            0.25,
            "the wearer's speed does not stretch the plug",
        );
        assert!((idle.frame - 15.0).abs() < 1e-3, "{idle:?}");
        character.apply(&mut assets, CharacterAction::Speed(1.0)).unwrap();
        character.apply(&mut assets, CharacterAction::Clip(2)).unwrap();
        step(&mut character, &assets, 0.5);
        let attack = check(&mut character, 2, 0.5, "wearer clip 2 maps to attack, once");
        assert_eq!((attack.clip, attack.once_and_hold), (2, true));
        step(&mut character, &assets, 3.0);
        let held = check(&mut character, 2, 3.0, "a once clip holds its end");
        assert_eq!(held.frame, 90.0);
        character.apply(&mut assets, CharacterAction::Clip(3)).unwrap();
        step(&mut character, &assets, 0.5);
        let kept = check(
            &mut character,
            3,
            0.5,
            "an unmapped wearer clip keeps the plug's clip",
        );
        assert_eq!((kept.clip, kept.frame), (2, 90.0));
        character.apply(&mut assets, CharacterAction::Clip(1)).unwrap();
        step(&mut character, &assets, 0.5);
        let walk = check(&mut character, 1, 0.5, "wearer clip 1 maps to walk, looped");
        character.apply(&mut assets, CharacterAction::PlayPause).unwrap();
        step(&mut character, &assets, 0.5);
        let paused = check(&mut character, 1, 0.0, "a paused wearer pauses the plug");
        assert_eq!((paused.clip, paused.frame), (walk.clip, walk.frame));

        // The plug character draws as one more skinned draw on the wearer's joint.
        let drawer = cs_render::character::CharacterDrawer::with_colour_pipeline(
            &assets.gpu,
            assets.profile.render.color_pipeline,
        )
        .unwrap();
        let count = |character: &mut crate::scene::Character, assets: &Assets| {
            let mut lines = Lines::new(view.clip(), assets.gpu.device().limits().max_buffer_size);
            character
                .prepare(
                    assets,
                    &drawer,
                    &view,
                    Placement::default(),
                    None,
                    CharacterDrawContext {
                        lines: &mut lines,
                        bench: None,
                        shadow: None,
                        force_visible: true,
                    },
                )
                .unwrap()
                .iter()
                .filter(|draw| matches!(draw, CharacterFrameDraw::Character(draw) if draw.has_geometry()))
                .count()
        };
        let with_bow = count(&mut character, &assets);
        character
            .apply(
                &mut assets,
                CharacterAction::Plug {
                    slot: "right_hand".into(),
                    enabled: false,
                },
            )
            .unwrap();
        assert_eq!(count(&mut character, &assets), with_bow - 1);
    }

    /// A clip started for locomotion once holds at its end, where it is finished; the same clip looping never is. The
    /// motion height is the look's height scaled with the descriptor, or the skeleton's own.
    #[cfg(feature = "gpu")]
    #[test]
    fn character_locomotion_and_motion_dimensions() {
        let (_folder, assets, mut character) = hero_preview();
        // Ticks of a 30 Hz update; the first one of a clip blends in.
        let tick = |character: &mut crate::scene::Character, ticks, speed| {
            for _ in 0..ticks {
                character.advance_locomotion(1.0 / 30.0, speed).unwrap();
            }
        };
        character.locomotion(1, true).unwrap();
        assert_eq!(character.main(), 1);
        assert!(!character.locomotion_finished());
        tick(&mut character, 15, 1.0);
        assert!(!character.locomotion_finished(), "half way through the walk");
        tick(&mut character, 60, 1.0);
        assert!(character.locomotion_finished());
        assert_eq!(character.main_frame().0, 60.0, "held at the walk's end");
        assert_eq!(character.speed(), 1.0);

        character.locomotion(1, false).unwrap();
        tick(&mut character, 90, 2.0);
        assert_eq!(character.speed(), 2.0);
        assert!(
            !character.locomotion_finished(),
            "the same walk looping never finishes"
        );
        let (frame, loops) = character.main_frame();
        assert!((30.0..60.0).contains(&frame) && loops > 0, "{frame} {loops}");

        // The synthetic hero's descriptor scales y by 1.1.
        let (height, radius) = character.motion_dimensions();
        assert!(height > 0.0 && radius > 0.0);
        assert_eq!(character.motion_height(None), height);
        assert!((character.motion_height(Some(2.0)) - 2.2).abs() < 1e-6);
        let model = character.model_root_height().unwrap();
        assert!((character.root_height().unwrap() - model * 1.1).abs() < 1e-6);

        // CHR-051: the benchmark draws to the farthest LOD threshold of row 0 that any worn part has geometry
        // for (all four, through the lower part), at the hero's widest horizontal scale.
        let fov = 0.8;
        let expected = 16.0 * 1.05 * (radius / 1.1) / fov;
        let distance = character.benchmark_draw_distance(&assets, fov);
        assert!(
            (distance - expected).abs() < 1e-4 * expected,
            "{distance} {expected}"
        );
    }

    /// A capture pose names its clip by index or name (the first clip by default) and its frame, or the frame
    /// `seconds` into the clip held at its end; a clip or frame outside the table is refused. With playback it
    /// starts the clip at exactly that frame, except a clip with no rate, which holds the frame as a still pose.
    #[cfg(feature = "gpu")]
    #[test]
    fn character_capture_poses_select_and_start_their_frames() {
        use crate::capture::model::{ClipRef, Play};
        use crate::scene::character::{AnimationSource, PoseRequest};

        let (_folder, assets, mut character) = hero_preview();
        let pose = |character: &mut crate::scene::Character, clip: Option<ClipRef>, frame, seconds, play| {
            character
                .capture_pose(clip.as_ref(), frame, seconds, play)
                .map_err(|error| error.to_string())
        };
        let frame = |request| match request {
            Ok(PoseRequest::Frame { clip, frame }) => (clip, frame),
            other => panic!("not a frame pose: {other:?}"),
        };
        assert_eq!(frame(pose(&mut character, None, None, 0.0, None)), (0, 0.0));
        assert_eq!(
            frame(pose(
                &mut character,
                Some(ClipRef::Name("walk".into())),
                None,
                0.5,
                None
            )),
            (1, 45.0)
        );
        assert_eq!(
            frame(pose(&mut character, Some(ClipRef::Index(1)), None, 100.0, None)),
            (1, 60.0),
            "held at the clip's end"
        );
        assert_eq!(
            frame(pose(
                &mut character,
                Some(ClipRef::Index(2)),
                Some(70.0),
                9.0,
                None
            )),
            (2, 70.0),
            "an explicit frame wins"
        );
        for (clip, at, message) in [
            (Some(ClipRef::Name("swim".into())), None, "unknown clip swim"),
            (Some(ClipRef::Index(6)), None, "clip index 6 is out of range"),
            (Some(ClipRef::Index(1)), Some(61.0), "frame 61 is outside clip 1"),
            (Some(ClipRef::Index(1)), Some(f32::NAN), "is outside clip 1"),
        ] {
            let error = pose(&mut character, clip, at, 0.0, None).unwrap_err();
            assert!(error.contains(message), "{error}");
        }

        let started = pose(
            &mut character,
            Some(ClipRef::Index(2)),
            Some(70.0),
            0.0,
            Some(Play::Once),
        );
        assert!(matches!(started, Ok(PoseRequest::CapturePlayback)), "{started:?}");
        assert_eq!((character.main(), character.main_frame()), (2, (70.0, 0)));
        // A clip with no rate stays a still frame pose.
        let still = pose(
            &mut character,
            Some(ClipRef::Name("pose_rest".into())),
            None,
            0.0,
            Some(Play::Loop),
        );
        assert!(
            matches!(still, Ok(PoseRequest::Frame { clip: 5, frame: 0.0 })),
            "{still:?}"
        );

        let id = "characters/hero/hero.cschr".parse().unwrap();
        let descriptor = crate::scene::Character::read_descriptor(&assets, &id).unwrap();
        let source = AnimationSource::load(&assets.resolver, &assets.profile, &descriptor).unwrap();
        let runtime = source
            .capture_playback(Some(&ClipRef::Name("walk".into())), Some(52.5), Play::Loop)
            .unwrap()
            .unwrap();
        assert_eq!((runtime.main().clip, runtime.main().frame), (1, 52.5));
        assert!(
            source
                .capture_playback(Some(&ClipRef::Index(5)), None, Play::Once)
                .unwrap()
                .is_none()
        );
        assert!(
            source
                .capture_playback(Some(&ClipRef::Index(9)), None, Play::Once)
                .is_err()
        );
    }

    /// T-MESH-06 (CHR-031): a capture's plug positions are every enabled mesh plug's vertices posed at the
    /// requested clip and frame, through the character's placement.
    #[cfg(feature = "gpu")]
    #[test]
    fn t_mesh_06_plug_positions_follow_the_pose_and_the_placement() {
        use crate::capture::model::ClipRef;
        use crate::scene::{character::CharacterAction, draw::Placement};

        let (_folder, mut assets, mut character) = hero_preview();
        let attack = ClipRef::Name("attack".into());
        let blade = |character: &crate::scene::Character, placement, clip: &ClipRef, frame| {
            character
                .plug_positions(placement, Some(clip), Some(frame))
                .unwrap()
                .into_iter()
                .find(|(slot, _)| slot == "right_hand")
                .map(|(_, positions)| positions)
        };
        let at_rest = blade(&character, Placement::default(), &attack, 60.0).unwrap();
        assert!(!at_rest.is_empty());
        let struck = blade(&character, Placement::default(), &attack, 74.0).unwrap();
        assert_ne!(struck, at_rest, "the blade follows the pose");

        let offset = Vec3::new(10.0, -2.0, 4.0);
        let moved = blade(
            &character,
            Placement {
                position: offset,
                ..Placement::default()
            },
            &attack,
            74.0,
        )
        .unwrap();
        for (moved, struck) in moved.iter().zip(&struck) {
            assert!((*moved - (*struck + offset)).length() < 1e-4);
        }
        let turned = blade(
            &character,
            Placement {
                heading: std::f32::consts::FRAC_PI_2,
                ..Placement::default()
            },
            &attack,
            74.0,
        )
        .unwrap();
        let rotation = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        for (turned, struck) in turned.iter().zip(&struck) {
            assert!((*turned - rotation * *struck).length() < 1e-4);
        }

        assert!(
            character
                .plug_positions(Placement::default(), Some(&attack), Some(91.0))
                .is_err()
        );
        character
            .apply(
                &mut assets,
                CharacterAction::Plug {
                    slot: "right_hand".into(),
                    enabled: false,
                },
            )
            .unwrap();
        assert_eq!(
            blade(&character, Placement::default(), &attack, 74.0),
            None,
            "disabled"
        );
    }

    /// An identical benchmark crowd shares one animation source and draws from one shared pose; the benchmark's
    /// CPU timings count each skinned character and report every stage by name, without GPU times.
    #[cfg(feature = "gpu")]
    #[test]
    fn benchmark_crowds_share_one_animation_source() {
        use cs_render::timing::FrameTimer;

        use crate::scene::{Character, CpuTimings};

        let (_folder, mut assets, options) = fixture_assets(|root| {
            cs_testdata::generate(root).unwrap();
        });
        let id = "characters/hero/hero.cschr".parse().unwrap();
        let (one, source) = Character::load_benchmark_crowd(&mut assets, &id, 1).unwrap();
        assert_eq!(one.len(), 1);
        let each = std::sync::Arc::strong_count(&source) - 1;
        assert!(each >= 1, "each character holds the source");
        drop(one);
        assert_eq!(std::sync::Arc::strong_count(&source), 1);
        let (mut crowd, source) = Character::load_benchmark_crowd(&mut assets, &id, 3).unwrap();
        assert_eq!(crowd.len(), 3);
        assert_eq!(
            std::sync::Arc::strong_count(&source),
            1 + 3 * each,
            "one source for all"
        );
        assert!(crowd.iter().all(|object| object.preview.label() == "character"));

        let drawer = CharacterDrawer::with_colour_pipeline(&assets.gpu, options.color_pipeline).unwrap();
        let mut camera = Camera::default();
        camera.frame_bounds(crowd[0].preview.bounds());
        let view = View {
            fixed: true,
            full_detail: true,
            ..View::preview(&camera, ENTRY_SIZE, Duration::ZERO, PreviewDebug::default())
        };
        let mut playback = source.benchmark_playback().unwrap();
        let mut timer = FrameTimer::new(&assets.gpu);
        let cpu = CpuTimings::new(true);
        let mut lines = Lines::new(view.clip(), 1 << 20);
        ObjectDraws::prepare(
            &assets,
            &drawer,
            &mut crowd,
            &view,
            &mut lines,
            Some(&mut BenchFrame {
                timer: &mut timer,
                cpu: &cpu,
                pose: Some(playback.advance(Duration::from_millis(100)).unwrap()),
            }),
        )
        .unwrap();
        assert_eq!(cpu.skinned(), 3, "one skinned body each");
        let passes: Vec<_> = cpu.passes().collect();
        let names: Vec<_> = passes.iter().map(|pass| pass.name).collect();
        assert_eq!(
            names,
            [
                "CameraCrowd",
                "WorldPrepare",
                "CharacterLod",
                "Animation",
                "CloakUpdate",
                "SkinPrepare",
                "SkinSubmit",
                "AttachmentPrep",
                "PlugPrep",
                "TrailSample",
                "CloakGeometry",
                "DrawSubmit",
                "ScenePrepare",
                "FrameSubmit",
            ]
        );
        assert!(
            passes
                .iter()
                .all(|pass| pass.gpu_ms.is_none() && pass.cpu_ms >= 0.0)
        );
    }
}
