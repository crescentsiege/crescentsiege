//! Connect front-end screens to the engine's staged select and world scenes.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[cfg(feature = "dev")]
use cs_engine::capture::{model::Capture, world};
use cs_engine::{
    assets::{
        Assets, PrerequisiteMissing, Result, RuntimeProfile, TextureGroup, TextureGroups,
        manager::AssetManager,
    },
    capture::model::Omit,
    clock::FrameTime,
    frame::{FrameHost, FrameStep},
    front_scene::{SelectCamera, SelectDescriptor, SelectScene, SelectVideo, SlotSummary},
    loading::{LoadingContext, LoadingPhase},
    scene::{
        CaptureWorld, Character, EffectPreload, Object, Preview, WorldEntry, WorldFrame, WorldScene,
        camera::Camera, zones_for_release,
    },
    sets::{WorldSet, ZoneSets},
    tasks::{TaskClass, TaskSender},
};
use cs_platform::{
    config::{LoadOptions, Program, Registry},
    window::PixelSize,
};
use cs_render::{
    GpuDevice, RenderOptions, RenderSettings, passes::PreparedScene, resources::UploadBudget,
    ui::UiTextureView,
};
use toml::Value;

use crate::front::{
    FrontRuntime, Screen,
    messages::CharacterSummary,
    screens::{
        create::{CreatePreview, PREVIEW_TEXTURE as CREATE_TEXTURE},
        select::slots::SlotModels,
        world::PlaceholderWorld,
    },
};

use super::content::Content;
use crate::front::clan_runtime::symbols::{self, preview::GpuTextures};
use crate::items::preview::{CLOAK_TEXTURE, FAMILIAR_TEXTURE, ITEM_TEXTURE};
use crate::settings::video::SceneVideo;

#[derive(Debug)]
pub struct Scene {
    source: Arc<Content>,
    gpu: GpuDevice,
    options: RenderOptions,
    size: PixelSize,
    video: SelectVideo,
    render: RenderSettings,
    groups: TextureGroups,
    /// The front store's video settings at the previous tick; changes since apply (SET-003).
    front_video: Option<SceneVideo>,
    /// Resident textures are being prepared again after a quality change (ENG-066).
    textures_reloading: bool,
    assets: Option<Assets>,
    /// The frame's one upload budget as [`Self::tick`] received it, for assets made during the tick (ENG-048).
    frame_upload: UploadBudget,
    /// The client's worker pool, which the scenes' outfit loads run on (ENG-042).
    tasks: Option<TaskSender>,
    /// The client's asset manager, which the hosted scenes' short sounds load through (ENG-050).
    manager: Option<AssetManager>,
    select: Option<SelectScene>,
    /// GST-040A: the login scene drawn behind the login screen's windows, while it shows one.
    login: Option<SelectScene>,
    /// The login scene could not be staged on this showing of the login screen; it was logged once.
    login_failed: bool,
    /// The time the login scene's updates have advanced it by since its last draw (ENG-012).
    login_undrawn: Duration,
    /// The select scene's slot models loading on the worker pool (ENG-041); a host without one loads them with the
    /// scene.
    slot_models: SlotModels,
    create_preview: CreatePreview,
    world: Option<WorldScene>,
    /// The zone sets (ENG-063, ENG-075): each is the world scene of its zone, which owns the handles zone entry
    /// requested. The entered zone's is drawn; on a zone change the old zone's is kept aside, not drawn, until the new
    /// one is requested, so that what both zones use stays referenced (ENG-075 step 3).
    zones: ZoneSets<PlaceholderWorld>,
    /// Whether the front had an entity store at the previous tick: it is cleared when the world is left or its
    /// connection lost (ENG-076).
    world_store: bool,
    /// The world set (ENG-063): FXR-100's preloaded effects, loaded on the first loading screen after entering the
    /// world, and ENT-023's entity placeholder, loaded at the first zone entry; held until the world is left.
    world_set: WorldSet,
    inventory_preview: crate::items::preview::Renderer,
    symbol_preview: crate::items::preview::Renderer,
    cloak_preview: crate::items::preview::Renderer,
    cloak_character: Option<cs_render::wgpu::TextureView>,
    item_preview: crate::items::preview::Renderer,
    item_character: Option<cs_render::wgpu::TextureView>,
    /// FAM-032A (Q-2416): the own familiar's model on a familiar page, this frame.
    familiar_preview: crate::items::preview::Renderer,
    familiar_character: Option<cs_render::wgpu::TextureView>,
    symbol_textures: GpuTextures,
    symbol_character: Option<cs_render::wgpu::TextureView>,
    /// GST-114A: the create screen's model in `preview_area`, this frame.
    create_character: Option<cs_render::wgpu::TextureView>,
    screen: Screen,
    view: Camera,
    world_input: Option<CaptureWorld>,
    zone: Option<String>,
    zone_row: Option<u32>,
    omit: Vec<Omit>,
    slots: Vec<Option<CharacterSummary>>,
    /// The list whose slot models the select scene shows: with the worker pool, a newer list's show once all are built
    /// (ENG-067).
    shown_slots: Vec<Option<CharacterSummary>>,
    nation: Option<u8>,
    /// The presentation random source's seed (ENG-100), which the scenes' assets carry.
    presentation_seed: u64,
    expect_scene: bool,
    /// GST-114A (Q-2272): the camera of the empty scene that carries the create screen's model for a nation with no
    /// `select_scene`; that scene is never drawn.
    stand_in: Option<SelectCamera>,
    options_player: Option<String>,
    options_objects: Vec<Object>,
    /// The time the selection scene's updates have advanced it by since its last draw, which drives only the draw's
    /// texture animation clocks (ENG-012).
    select_undrawn: Duration,
    /// Q-2023 (REF-030): a replay on its virtual clock settles the world's loads at each step boundary
    /// ([`Self::settle_loads_by_step`]); `None` everywhere else.
    #[cfg(feature = "dev")]
    settle: Option<super::settle::LoadSettle>,
}

impl Scene {
    pub fn new<'a>(
        source: Arc<Content>,
        gpu: &GpuDevice,
        options: RenderOptions,
        size: PixelSize,
        setting: impl Fn(&str) -> Option<&'a Value>,
    ) -> Result<Self> {
        let config = Registry::<Program>::new(cs_render::settings::config_keys())?.load_with_env(
            LoadOptions::default(),
            &std::collections::BTreeMap::new(),
            &[],
        )?;
        let mut render = RenderSettings::from_config(&config)?;
        let SceneVideo {
            video,
            texture_quality,
            groups,
        } = SceneVideo::read(setting);
        if let Some(quality) = texture_quality {
            render.texture_quality = quality;
        }
        Ok(Self {
            source,
            gpu: gpu.clone(),
            options,
            size,
            groups,
            video,
            front_video: None,
            textures_reloading: false,
            frame_upload: UploadBudget::new(render.upload_budget),
            render,
            assets: None,
            tasks: None,
            manager: None,
            select: None,
            login: None,
            login_failed: false,
            login_undrawn: Duration::ZERO,
            slot_models: SlotModels::default(),
            create_preview: CreatePreview::default(),
            world: None,
            zones: ZoneSets::default(),
            world_store: false,
            world_set: WorldSet::default(),
            inventory_preview: crate::items::preview::Renderer::inventory(),
            symbol_preview: Default::default(),
            cloak_preview: Default::default(),
            cloak_character: None,
            item_preview: Default::default(),
            item_character: None,
            familiar_preview: crate::items::preview::Renderer::companion(),
            familiar_character: None,
            symbol_textures: Default::default(),
            symbol_character: None,
            create_character: None,
            screen: Screen::Startup,
            view: Camera::default(),
            world_input: None,
            zone: None,
            zone_row: None,
            omit: Vec::new(),
            slots: Vec::new(),
            shown_slots: Vec::new(),
            nation: None,
            presentation_seed: 0,
            expect_scene: false,
            stand_in: None,
            options_player: None,
            options_objects: vec![],
            select_undrawn: Duration::ZERO,
            #[cfg(feature = "dev")]
            settle: None,
        })
    }

    /// Q-2023 (REF-030): a capture replay on its virtual clock draws what its steps and the server's traffic give, not
    /// what its loads finished in time for. From now on the world's entity outfit loads run on a pool the replay waits
    /// for at each step boundary, before the world's update, and every texture and mesh the world asked for is
    /// resident, or failed, before the world's update looks at it and before the frame is drawn: a load asked for in
    /// one step is ready at the next, however long it took. Applies to the zones loaded from now on.
    #[cfg(feature = "dev")]
    pub(super) fn settle_loads_by_step(&mut self) -> Result<()> {
        if self.settle.is_none() {
            self.settle = Some(super::settle::LoadSettle::start()?);
        }
        Ok(())
    }

    /// [`Self::settle_loads_by_step`], its load threads held `hold` before the loads of each step (Q-2023).
    #[cfg(all(test, feature = "dev", feature = "gpu"))]
    fn settle_loads_held(&mut self, hold: Duration) -> Result<()> {
        self.settle = Some(super::settle::LoadSettle::with_hold(Some(hold))?);
        Ok(())
    }

    /// Runs the scenes' loads on the client's worker pool from now on (ENG-042). A host that never attaches one
    /// (captures) leaves each scene to start a small pool of its own.
    pub fn attach_tasks(&mut self, tasks: TaskSender) {
        if let Some(assets) = &mut self.assets {
            assets.tasks = Some(tasks.clone());
        }
        self.tasks = Some(tasks);
    }

    /// Loads the hosted scenes' short sounds through the client's asset manager from now on (ENG-050): the world's
    /// and the character-selection scene's effect, character and ambient one-shot sounds, as UI sounds do; and makes
    /// the scenes' textures its entries (Assets::attach_manager). A host that never attaches one (captures) leaves
    /// the sounds to the scene's own loads and the textures to the texture cache alone.
    pub fn attach_assets(&mut self, manager: AssetManager) {
        if let Some(assets) = &mut self.assets {
            assets.attach_manager(manager.clone());
        }
        self.manager = Some(manager);
    }

    /// Seeds the presentation random source of the scenes made from now on with `seed`, `effects.seed` as the host
    /// resolved it at start-up (ENG-100, FXR-120).
    pub fn set_presentation_seed(&mut self, seed: u64) {
        self.presentation_seed = seed;
        if let Some(assets) = &mut self.assets {
            assets.presentation_seed = seed;
        }
    }

    #[cfg(feature = "dev")]
    pub(super) fn configure(&mut self, seed: u64, capture: &Capture) -> Result<()> {
        self.set_presentation_seed(seed);
        self.expect_scene = capture.zone.is_some();
        self.world_input = world::setup(capture, self.video.view_distance)?;
        self.zone.clone_from(&capture.zone);
        self.zone_row = capture.zone_row;
        self.omit.clone_from(&capture.omit);
        Ok(())
    }

    #[cfg(feature = "dev")]
    pub(super) fn set_options_player(&mut self, asset: Option<String>) {
        self.options_player = asset;
    }

    #[cfg(feature = "dev")]
    pub(super) fn select_headings(&self, slot: u8, creating: bool) -> Option<(f32, f32)> {
        let scene = self.select.as_ref()?;
        let camera = scene.camera();
        let descriptor = camera.descriptor().slot(slot)?;
        // TST-042 step 1 (Q-1236): a select model faces the camera; the creation model stands at the
        // profile's `create_heading` (GST-090), which may be a deliberate three-quarter pose.
        let expected = if creating {
            descriptor.create_heading
        } else {
            let [x, _, z] = descriptor.position;
            let eye = camera.pose().eye;
            (eye.x - x).atan2(eye.z - z)
        };
        Some((expected, scene.model_heading(slot, creating)?))
    }

    #[cfg(feature = "dev")]
    pub(super) fn entity_clips(&self, id: u32) -> Option<(usize, Option<usize>)> {
        self.zones.entered()?.entity_clips(id)
    }

    #[cfg(feature = "dev")]
    pub(super) fn session_entity_point(&self, entity: &cs_world::entities::Entity) -> Option<[f32; 2]> {
        self.zones.entered()?.session_entity_point(entity)
    }

    /// Q-2210 (REF-020A): where the entered zone draws the zone object `event` nearest `near`; see
    /// [`PlaceholderWorld::session_object_point`].
    #[cfg(feature = "dev")]
    pub(super) fn session_object_point(&self, event: u32, near: [f32; 3]) -> Option<[f32; 2]> {
        self.zones.entered()?.session_object_point(event, near)
    }

    /// REF-035 (Q-1993): draws the character `id` of the entered zone at `heading` from the next draw on; see
    /// [`PlaceholderWorld::session_draw_heading`].
    #[cfg(feature = "dev")]
    pub(super) fn session_draw_heading(&mut self, id: u32, heading: f32) -> Option<f32> {
        self.zones.entered_mut()?.session_draw_heading(id, heading)
    }

    /// Q-2029 (REF-035): the main controller of the entered zone's character `id`; see
    /// [`PlaceholderWorld::session_main`].
    #[cfg(feature = "dev")]
    pub(super) fn session_main(&self, id: u32) -> Option<cs_world::animation::Controller> {
        self.zones.entered()?.session_main(id)
    }

    /// Q-2029 (REF-035): draws the entered zone's character `id` with `main` as its main controller from the next
    /// draw on; see [`PlaceholderWorld::session_draw_main`].
    #[cfg(feature = "dev")]
    pub(super) fn session_draw_main(
        &mut self,
        id: u32,
        main: cs_world::animation::Controller,
    ) -> Option<Result<cs_world::animation::Controller>> {
        self.zones.entered_mut()?.session_draw_main(id, main)
    }

    /// TST-042: a window point where a left press selects the character `id` in the entered zone's pick, as last
    /// drawn, skipping points `window_at` names a UI window for; see [`PlaceholderWorld::session_entity_press_point`].
    #[cfg(feature = "dev")]
    pub(super) fn session_entity_press_point(
        &mut self,
        front: &FrontRuntime,
        id: u32,
        window_at: impl FnMut(cs_platform::input::CursorPosition) -> Option<String>,
    ) -> Option<crate::front::pick::press_point::PressPointSearch> {
        let size = self.size;
        self.zones
            .entered_mut()?
            .session_entity_press_point(front, id, size, window_at)
    }

    /// REF-020A (Q-1802): the entered zone's weather presets and its weather lock; `None` before a zone is entered.
    #[cfg(feature = "dev")]
    pub(super) fn session_weather_presets(
        &mut self,
    ) -> Result<Option<(Vec<cs_formats::environment::Preset>, bool)>> {
        self.zones
            .entered_mut()
            .map(|world| world.session_weather_presets())
            .transpose()
    }

    #[cfg(feature = "dev")]
    pub(super) fn session_environment(
        &mut self,
        hour: Option<f64>,
        weather: Option<cs_world::environment::WeatherState>,
    ) -> Result<bool> {
        if let Some(world) = self.zones.entered_mut() {
            world.session_environment(hour, weather)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// REF-030 `[session.start]` (Q-1880): sets the entered zone's two cloud UV offsets and restarts their scroll
    /// accumulator (ENV-043); `false`, changing nothing, before a zone is entered.
    #[cfg(feature = "dev")]
    pub(super) fn session_cloud_offsets(&mut self, offsets: [[f64; 2]; 2]) -> bool {
        self.zones
            .entered_mut()
            .map(|world| world.session_cloud_offsets(offsets))
            .is_some()
    }

    /// REF-030 `[session.start]` (Q-2071): builds each of the entered zone's object effects for which `time` gives a
    /// time (by its object's index) again from its start and runs it that many seconds in updates of at most `step`,
    /// whatever `objects.effect_clock` says; `false`, changing nothing, before a zone is entered.
    #[cfg(feature = "dev")]
    pub(super) fn session_object_effect_times(
        &mut self,
        time: impl FnMut(usize) -> Option<f32>,
        step: f32,
    ) -> Result<bool> {
        let (Some(world), Some(assets)) = (self.zones.entered_mut(), self.assets.as_ref()) else {
            return Ok(false);
        };
        world.session_object_effect_times(&assets.profile.profile, self.size, time, step)?;
        Ok(true)
    }

    /// Q-2071 (REF-035): runs each of the entered zone's object effects that `advance` picks (by its object's index)
    /// `seconds` more in updates of at most `step`, for the object effect time fit; `false`, changing nothing, before
    /// a zone is entered.
    #[cfg(feature = "dev")]
    pub(super) fn session_advance_object_effects(
        &mut self,
        advance: impl FnMut(usize) -> bool,
        seconds: f32,
        step: f32,
    ) -> Result<bool> {
        let (Some(world), Some(assets)) = (self.zones.entered_mut(), self.assets.as_ref()) else {
            return Ok(false);
        };
        world.session_advance_object_effects(&assets.profile.profile, self.size, advance, seconds, step)?;
        Ok(true)
    }

    /// Q-2071: the entered zone's object effects, by their object's index, with the seconds each has run; `None`
    /// before a zone is entered.
    #[cfg(feature = "dev")]
    pub(super) fn session_object_effect_clocks(&self) -> Option<Vec<(usize, f32)>> {
        self.zones
            .entered()
            .map(PlaceholderWorld::session_object_effect_clocks)
    }

    /// Q-2037 (REF-033): the world scene whose sky the frame draws: on the character-selection screen (select and
    /// create) the select scene's zone, elsewhere the entered zone; `None` when the frame draws no sky (no zone
    /// entered, or a select scene on a backdrop).
    #[cfg(feature = "dev")]
    pub(super) fn session_sky(&self) -> Option<&WorldScene> {
        if self.screen == Screen::CharacterSelect {
            return self.select.as_ref().and_then(SelectScene::zone);
        }
        self.zones.entered().map(PlaceholderWorld::session_sky)
    }

    /// [`Self::session_sky`], to change.
    #[cfg(feature = "dev")]
    fn session_sky_mut(&mut self) -> Option<&mut WorldScene> {
        if self.screen == Screen::CharacterSelect {
            return self.select.as_mut().and_then(SelectScene::zone_mut);
        }
        self.zones.entered_mut().map(PlaceholderWorld::session_sky_mut)
    }

    /// Q-2037 (REF-033): the drawn sky's clouds set to `seconds` of scroll from (0, 0) (ENV-043, wrapped), whatever
    /// its scroll accumulator held; the offsets set, or `None`, changing nothing, when the frame draws no sky.
    #[cfg(feature = "dev")]
    pub(super) fn session_cloud_phase(&mut self, seconds: f64) -> Option<[[f64; 2]; 2]> {
        self.session_sky_mut().map(|sky| sky.set_cloud_phase(seconds))
    }

    /// Q-2037: sets the drawn sky's two cloud UV offsets and restarts their scroll accumulator (ENV-043); `false`,
    /// changing nothing, when the frame draws no sky.
    #[cfg(feature = "dev")]
    pub(super) fn session_sky_cloud_offsets(&mut self, offsets: [[f64; 2]; 2]) -> bool {
        self.session_sky_mut()
            .map(|sky| sky.set_cloud_offsets(offsets))
            .is_some()
    }

    /// Q-2040 (REF-033): the inventory preview's `idle` clock set to `seconds` (IWN-023), whatever it had added up, so
    /// that the next draw shows the clip there; `None`, changing nothing, when the frame draws no inventory preview
    /// (not in the world, or the inventory window or its `area_char` not shown).
    #[cfg(feature = "dev")]
    pub(super) fn session_preview_phase(&mut self, front: &FrontRuntime, seconds: f64) -> Option<()> {
        if self.screen != Screen::World || front.inventory_preview().is_none() {
            return None;
        }
        self.session_pin_preview(seconds).then_some(())
    }

    /// Q-2040: [`Self::session_preview_phase`] without the check that the frame draws the preview, for the fit,
    /// which has made it; `false` for a preview with no clock.
    #[cfg(feature = "dev")]
    pub(super) fn session_pin_preview(&mut self, seconds: f64) -> bool {
        self.inventory_preview.pin_idle_clock(seconds)
    }

    /// Q-2040: the inventory preview's clock time.
    #[cfg(feature = "dev")]
    pub(super) fn session_preview_seconds(&self) -> Option<f64> {
        self.inventory_preview.idle_seconds()
    }

    /// Q-2040: the loaded inventory preview model's `idle` clip.
    #[cfg(feature = "dev")]
    pub(super) fn session_preview_clip(&self) -> Option<crate::items::preview::IdleClip> {
        self.inventory_preview.idle_clip()
    }

    #[cfg(feature = "dev")]
    pub fn release_folder_scene(&mut self, front: &mut FrontRuntime) {
        if let Some(world) = self.zones.entered_mut() {
            world.release_sounds(front.mixer());
        }
    }

    /// TST-042: runs `probe` on the entered zone's movement geometry, the static world the local player's
    /// movement steps against each frame (terrain, zone collision and placed objects; characters are added by
    /// the frame step itself). `None` with no zone entered.
    #[cfg(feature = "dev")]
    pub(super) fn with_movement_geometry<T>(
        &self,
        probe: impl FnOnce(&cs_world::movement::ZoneGeometry<'_>) -> T,
    ) -> Option<T> {
        let world = self.zones.entered()?;
        Some(probe(&world.movement_geometry()))
    }

    /// ENG-085: the scenes read the folder package's packed view `resolver` from now on: the next zone load, and every
    /// asset loaded after this, has the changed files.
    #[cfg(feature = "dev")]
    pub fn replace_resolver(&mut self, resolver: Arc<cs_pack_core::Resolver>) {
        if let Some(assets) = &mut self.assets {
            assets.replace_resolver(resolver);
        }
    }

    /// ENG-085, ENG-086: a changed texture (or sequence) the scenes hold is prepared again behind its handles, and
    /// drawn from the frame its new version is uploaded.
    #[cfg(feature = "dev")]
    pub fn reload_texture(&mut self, id: &cs_pack_core::AssetId) {
        if let Some(assets) = &mut self.assets {
            self.textures_reloading |= assets.textures.reload(id);
        }
    }

    /// ENG-085: a deleted texture's slot is forgotten, so a later load of its ID fails with `missing`; holders keep
    /// what they have.
    #[cfg(feature = "dev")]
    pub fn forget_texture(&mut self, id: &cs_pack_core::AssetId) {
        if let Some(assets) = &mut self.assets {
            assets.textures.forget(id);
        }
    }

    pub fn resize(&mut self, size: PixelSize) {
        self.size = size;
    }

    /// Runs a front-end frame step with access to the loaded zone during message receipt.
    pub fn step_front(&self, front: &mut FrontRuntime, step: FrameStep, time: FrameTime) {
        if matches!(step, FrameStep::Begin | FrameStep::Network)
            && let Some(world) = self.zones.entered()
        {
            let geometry = world.movement_geometry();
            front.step_with_placement_world(step, time, Some((world.zone(), &geometry)));
        } else {
            front.step(step, time);
        }
    }

    /// Applies the video settings committed since the previous tick, from this frame on
    /// (SET-003): view distance (SET-022), shadows, character detail and weapon effects at once;
    /// texture qualities for new loads and by preparing resident textures again (ENG-066).
    fn apply_video_settings(&mut self, front: &FrontRuntime) -> Result<()> {
        let reading = SceneVideo::read(|key| front.current_setting(key));
        if let Some(previous) = self.front_video.replace(reading) {
            let mut current = SceneVideo {
                video: self.video,
                texture_quality: Some(self.render.texture_quality),
                groups: self.groups,
            };
            reading.apply_changes(&previous, &mut current);
            self.video = current.video;
            if let Some((overall, groups)) = current.texture_change(self.render.texture_quality, self.groups)
            {
                self.render.texture_quality = overall;
                self.groups = groups;
                if let Some(assets) = &mut self.assets {
                    let queued = assets.set_texture_quality(overall, groups);
                    tracing::debug!(
                        queued,
                        "texture quality changed; preparing resident textures again"
                    );
                    self.textures_reloading |= queued > 0;
                }
            }
        }
        if self.textures_reloading
            && let Some(assets) = &mut self.assets
        {
            assets.upload_textures()?;
            self.textures_reloading = assets.textures.has_pending_work();
        }
        Ok(())
    }

    /// Bytes the world's texture and mesh caches have waiting to upload; 0 before the world's assets exist (ENG-121's
    /// pending upload bytes, which the window host adds to its UI texture cache's, Q-1653).
    pub fn upload_pending_bytes(&self) -> usize {
        self.assets.as_ref().map_or(0, Assets::upload_pending_bytes)
    }

    /// The world's part of the frame (F6). Its uploads draw from the frame's one upload budget, what F3 and the
    /// UI texture cache left of it (ENG-048, REN-003, Q-1650), which is handed back afterwards.
    pub fn tick(&mut self, front: &mut FrontRuntime) -> Result<()> {
        // The texture-quality reload, the world's streamed loads and the entities' outfits draw from it in turn,
        // including assets made during this tick (load_assets).
        self.frame_upload = *front.frame_upload();
        if let Some(assets) = &mut self.assets {
            assets.begin_upload_frame_with(self.frame_upload);
        }
        let result = self.tick_frame(front);
        if let Some(frame) = self.assets.as_mut().and_then(Assets::frame_upload) {
            *front.frame_upload() = frame;
        }
        result
    }

    fn tick_frame(&mut self, front: &mut FrontRuntime) -> Result<()> {
        self.apply_video_settings(front)?;
        front.set_select_scene_host(self.tasks.is_some());
        self.screen = front.screen();
        // IWN-023 (Q-2040): the inventory preview's `idle` clock runs in the frame's update, whether or not it is drawn.
        self.inventory_preview.tick_idle_clock(front);
        if self.screen != Screen::CharacterSelect {
            self.release_select(front);
        }
        if self.screen != Screen::Login {
            self.release_login(front);
        }
        // ENG-076: returning to character select, logging out or losing the connection clears the entity store.
        let world_store = front.world_entities().is_some();
        let store_cleared = std::mem::replace(&mut self.world_store, world_store) && !world_store;
        let in_world = matches!(self.screen, Screen::Loading | Screen::World);
        if !in_world {
            // ENG-076: leaving the world drops the zone sets.
            if let Some(mut world) = self.zones.take_entered() {
                world.release_sounds(front.mixer());
            }
            self.zones.leave();
        } else if self.screen == Screen::Loading
            && self.zones.entered().is_some_and(|world| {
                front
                    .world_player()
                    .is_some_and(|player| u32::from(player.zone) != world.zone())
            })
            && let Some(world) = self.zones.set_aside()
        {
            // ENG-075 step 3: a zone change keeps the old zone set until the new one is requested.
            world.release_sounds(front.mixer());
        }
        self.tick_world_set(front)?;
        if store_cleared {
            // ENG-076: leaving the world dropped the world scene with its zone set and the world set above; a lost
            // connection cleared the entity store, the scene staying drawn behind the quit box (GST-170). What no one
            // holds now is released at once, ignoring keep times.
            release_unreferenced(self.manager.as_ref());
        }
        let active = self.screen == Screen::World;
        let phase = front.loading_phase();
        if active && front.changing_world_zone() {
            return Ok(());
        }
        let loading_zone = matches!(phase, Some(LoadingPhase::Zone | LoadingPhase::Characters));
        if self.world_input.is_none()
            && (active || loading_zone)
            && !front.zone_load_failed()
            && let Some(player) = front.world_player().filter(|player| player.zone != 0)
        {
            self.load_assets()?;
            let assets = self.assets.as_mut().ok_or("missing world assets")?;
            if self.zones.entered().is_none() {
                let (options, size, video) = (self.options, self.size, self.video);
                let world_set = &mut self.world_set;
                #[cfg(feature = "dev")]
                let settled = self.settle.as_ref().map(super::settle::LoadSettle::sender);
                #[cfg(not(feature = "dev"))]
                let settled = None;
                let mut load = |assets: &mut Assets| {
                    PlaceholderWorld::load_zone_with(
                        player,
                        assets,
                        options,
                        size,
                        video,
                        Some(world_set),
                        settled.clone(),
                    )
                };
                let loaded = if loading_zone {
                    // ENG-070: behind the loading screen the zone's loaders do not wait for their textures and
                    // meshes, so it keeps animating; it holds `ZoneReady` until they are ready or failed (ENG-077).
                    assets.with_streamed_loads(load)
                } else {
                    load(assets)
                };
                let loaded = match loaded {
                    Ok(world) => world,
                    // ZON-091: a zone, terrain or environment that fails to load (the other assets draw their
                    // stand-ins, ENG-056) is never entered. The loading screen shows the error box and stops; closing
                    // it returns to character selection, which drops the old zone set the scene still holds.
                    Err(error) if loading_zone => {
                        front.fail_zone_load(&error);
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                // ENG-075 step 3: the new zone set is requested, so what both zones use is held by it; then the old
                // zone set's handles are dropped and every entry no one holds is released at once, ignoring keep times.
                if let Some(world) = self.zones.enter(loaded) {
                    front.wait_for_zone_assets(world.take_zone_textures());
                    front.wait_for_zone_assets(world.take_zone_meshes());
                }
                release_unreferenced(self.manager.as_ref());
            }
            // Q-2023: a replay on its virtual clock finishes the world's loads at the step boundary.
            #[cfg(feature = "dev")]
            if let Some(settle) = &self.settle {
                settle.settle()?;
                super::settle::finish_loads(assets)?;
                settle.hold();
            }
            // The frame's budgeted uploads (REN-003): of the zone textures and meshes the loading screen waits for
            // (ENG-077), and in play of what effects first used there requested without waiting (ENG-071).
            assets.upload_pending()?;
            if let Some(world) = self.zones.entered_mut() {
                world.tick(front, assets, self.size)?;
                if active {
                    return Ok(());
                }
            }
        }
        if front.screen() == Screen::World {
            return self.tick_world(Duration::from_secs_f32(front.front_time().dt));
        }
        self.world = None;
        if front.screen() == Screen::Login {
            return self.tick_login(front);
        }
        if front.screen() != Screen::CharacterSelect {
            return Ok(());
        }
        // ENG-067 (Q-2154): the character-selection scene and its slot characters are `blocking` in the
        // character-select context. With the worker pool the scene loads there once the list has arrived, its slot
        // models read on the pool while frames keep running, and the context ends once they are all built, so the
        // scene shows with every slot built (FrontRuntime::set_select_scene_ready). A host without a pool loads it in
        // place once the context ends.
        let loading = front.loading_context() == LoadingContext::SelectBlack;
        if loading && (self.tasks.is_none() || !front.select_list_arrived()) {
            return Ok(());
        }
        let settled = self.tick_select(front, loading)?;
        if loading {
            front.set_select_scene_ready(settled);
        }
        Ok(())
    }

    /// The character-selection scene's frame: loads it for the current list and nation, or, with the pool, starts a
    /// newer list's slot models for the scene shown; then [`Self::tick_shown_select`]. Whether the scene shows every
    /// slot model of its list, or has none to show.
    fn tick_select(&mut self, front: &mut FrontRuntime, loading: bool) -> Result<bool> {
        let state = front.state();
        let Some(nation) = state.nation else {
            return Ok(true);
        };
        if self.select.is_none() && self.nation == Some(nation) {
            return Ok(true);
        }
        // GST-114A (Q-2272): the create screen draws its model also when the nation has no `select_scene`; the model
        // lives in an empty stand-in scene, which has no slots and is never drawn.
        let stand_in = front.select_camera().is_none();
        if stand_in {
            if !cs_profile::engine::front::create_screen(&front.content.profile) {
                self.nation = Some(nation);
                if self.expect_scene {
                    return Err(PrerequisiteMissing(format!("select scene for nation {nation}")).into());
                }
                return Ok(true);
            }
            if self.stand_in.is_none() {
                let empty = SelectDescriptor::empty("create_preview");
                self.stand_in = Some(SelectCamera::new(empty, &front.content.profile)?);
            }
        }
        if self.nation != Some(nation) || self.slots != state.slots {
            self.load_assets()?;
            let assets = self.assets.as_mut().ok_or("missing select assets")?;
            let equipped: Vec<Vec<_>> = state
                .slots
                .iter()
                .flatten()
                .map(|slot| slot.equipment.iter().map(|item| (item.slot, item.item)).collect())
                .collect();
            let summaries: Vec<_> = state
                .slots
                .iter()
                .enumerate()
                .filter_map(|(index, slot)| Some((index as u8, slot.as_ref()?)))
                .zip(&equipped)
                .map(|((slot, character), equipment)| SlotSummary {
                    slot,
                    race: u32::from(character.race),
                    class: u32::from(character.class),
                    appearance: &character.appearance,
                    equipment,
                    created: self.nation == Some(nation)
                        && self
                            .shown_slots
                            .get(usize::from(slot))
                            .is_some_and(Option::is_none),
                })
                .collect();
            if self.nation == Some(nation)
                && !stand_in
                && let Some(scene) = &mut self.select
                && assets.tasks.is_some()
            {
                // ENG-067 (Q-2161): a newer list while the scene shows builds in place, with no loading screen: the
                // shown slots stay until every new slot model is built, then all swap in one frame. A still newer
                // list drops this one's loads and staged models (ENG-046), the shown slots staying.
                let models = scene.slot_models(&assets.profile.profile, &summaries)?;
                self.slot_models = SlotModels::start(assets, models);
                self.slots = state.slots;
                return self.tick_shown_select(front, loading);
            }
            // ENG-067: the character-selection scene, its textures and meshes, is `blocking` in its loading context.
            // With the worker pool the slot models and the scene's effect table are read there instead (ENG-041): the
            // scene loads without them and each slot shows its model once built; a newer list drops the older one's
            // loads, which cancels them (ENG-046).
            let (options, size, video) = (self.options, self.size, self.video);
            let pooled = assets.tasks.is_some();
            let camera = front
                .select_camera()
                .or(self.stand_in.as_ref())
                .ok_or("missing select camera")?;
            let mut scene = assets.with_request_class(TaskClass::Blocking, |assets| {
                let slots = if pooled || stand_in {
                    &[][..]
                } else {
                    &summaries[..]
                };
                SelectScene::load(assets, camera.clone(), slots, options, size, video)
            })?;
            self.slot_models = if pooled && stand_in {
                scene.use_host_pool(assets);
                SlotModels::default()
            } else if pooled {
                scene.use_host_pool(assets);
                let models = scene.slot_models(&assets.profile.profile, &summaries)?;
                SlotModels::start(assets, models)
            } else {
                SlotModels::default()
            };
            self.shown_slots.clone_from(&state.slots);
            self.slots = state.slots;
            self.nation = Some(nation);
            self.select_undrawn = Duration::ZERO;
            self.create_preview = CreatePreview::default();
            if let Some(mut old) = self.select.replace(scene) {
                old.stop_sound_areas(front.mixer());
            }
        }
        self.tick_shown_select(front, loading)
    }

    /// The loaded select scene's frame: builds the slot models the pool has read and, out of its loading context,
    /// advances and updates the scene. Whether its slot models are all shown.
    fn tick_shown_select(&mut self, front: &mut FrontRuntime, loading: bool) -> Result<bool> {
        let step = Duration::from_secs_f32(front.front_time().dt);
        let (Some(scene), Some(assets), Some(camera)) = (
            &mut self.select,
            &mut self.assets,
            front.select_camera().or(self.stand_in.as_ref()),
        ) else {
            return Ok(true);
        };
        if assets.tasks.is_some() {
            // ENG-041, ENG-071: the effects and slot models the pool has loaded, built without waiting, their textures
            // and meshes `blocking` with them (ENG-067); what they and the create preview requested uploads within the
            // frame's budget (REN-003, ENG-048).
            scene.poll_effect_loads(assets);
            let slot_models = &mut self.slot_models;
            assets.with_request_class(TaskClass::Blocking, |assets| slot_models.update(scene, assets));
            assets.upload_pending()?;
            if slot_models.settled() && self.shown_slots != self.slots {
                self.shown_slots.clone_from(&self.slots);
            }
        }
        if loading {
            // The context's loading screen draws until then; the scene is neither advanced nor heard.
            return Ok(self.slot_models.settled() && !scene.effect_table_loading());
        }
        let chosen_started = scene.camera().chosen().is_none() && camera.chosen().is_some();
        scene.advance_with_camera(camera, if chosen_started { Duration::ZERO } else { step })?;
        let clip_ended = scene.chosen_clip_ended();
        if let Err(error) = scene.update_sound_areas(front.mixer()) {
            tracing::warn!(%error, "select sound area update failed");
        }
        self.create_preview.update(front, scene, assets, step)?;
        // ENG-012 (Q-1655): the scene's update (F6); the draw only draws.
        scene.update(self.size, assets, step, self.video)?;
        self.select_undrawn += step;
        // GST-141: this host steps the chosen clip and reports it every frame the scene shows, so a hand-over started
        // from here on waits for the clip to end (ANI-005) instead of taking it as ended. Every host of this scene, the
        // app and a replay as well as a capture, follows it.
        front.follow_chosen_clip(true);
        front.report_chosen_clip(clip_ended);
        Ok(true)
    }

    /// GST-040A: the login scene's frame. It is staged on the login screen's first frame with `front.login.scene`, its
    /// figures and images loaded with it; then it follows the front's login camera, and its figures play their clips.
    /// A scene that cannot be staged is logged once and the screen draws none, as without the setting.
    fn tick_login(&mut self, front: &mut FrontRuntime) -> Result<()> {
        let Some(camera) = front.login_camera().cloned() else {
            self.release_login(front);
            return Ok(());
        };
        let step = Duration::from_secs_f32(front.front_time().dt);
        if self.login.is_none() {
            if self.login_failed {
                return Ok(());
            }
            self.load_assets()?;
            let assets = self.assets.as_mut().ok_or("missing login assets")?;
            let (options, size, video) = (self.options, self.size, self.video);
            let staged = assets.with_request_class(TaskClass::Blocking, |assets| {
                SelectScene::load_login(assets, camera.clone(), options, size, video)
            });
            match staged {
                Ok(scene) => {
                    self.login = Some(scene);
                    self.login_undrawn = Duration::ZERO;
                }
                Err(error) => {
                    tracing::warn!(scene = camera.descriptor().id(), %error, "login scene not drawn");
                    self.login_failed = true;
                    return Ok(());
                }
            }
        }
        let (Some(scene), Some(assets)) = (&mut self.login, &mut self.assets) else {
            return Ok(());
        };
        if assets.tasks.is_some() {
            // The figures' and images' textures stream in within the frame's upload budget (REN-003, ENG-048).
            assets.upload_pending()?;
        }
        scene.advance_with_camera(&camera, step)?;
        if let Err(error) = scene.update_sound_areas(front.mixer()) {
            tracing::warn!(%error, "login sound area update failed");
        }
        scene.update(self.size, assets, step, self.video)?;
        self.login_undrawn += step;
        Ok(())
    }

    /// Drops the login scene and releases its voices from the front-end mixer.
    fn release_login(&mut self, front: &mut FrontRuntime) {
        if let Some(mut login) = self.login.take() {
            login.stop_sound_areas(front.mixer());
        }
        self.login_failed = false;
    }

    /// Drop the staged select scene and release its voices from the front-end mixer.
    pub fn release_select(&mut self, front: &mut FrontRuntime) {
        if let Some(mut select) = self.select.take() {
            select.stop_sound_areas(front.mixer());
        }
        // ENG-046: the slot models' loads still pending are cancelled.
        self.slot_models = SlotModels::default();
        self.nation = None;
    }

    /// Holds the world set from entering the world until leaving it (ENG-063): starts its effect preload on the first
    /// loading screen after entering the world, which waits for it at phase `effects` (FXR-100, ENG-067, GST-153), and
    /// polls it until it is ready or failed; drops the set, its preload and entity placeholder, once the world is left
    /// (ENG-076). A host without a worker pool loads `preload` rows on first use instead.
    fn tick_world_set(&mut self, front: &mut FrontRuntime) -> Result<()> {
        let in_world = matches!(self.screen, Screen::Loading | Screen::World)
            && front.world_player().is_some_and(|player| player.zone != 0);
        if !in_world {
            self.world_set = WorldSet::default();
            return Ok(());
        }
        if self.world_set.effects().is_none()
            && self.screen == Screen::Loading
            && self.world_input.is_none()
            && self.tasks.is_some()
        {
            self.load_assets()?;
            let assets = self.assets.as_mut().ok_or("missing world assets")?;
            if let Some(preload) = EffectPreload::start(assets)? {
                front.wait_for_effect_preload(preload.progress(), EffectPreload::size(assets));
                self.world_set.hold_effects(preload);
            }
        }
        if let (Some(preload), Some(assets)) = (self.world_set.effects_mut(), &mut self.assets)
            && preload.progress().state() == cs_engine::loading::LoadState::Loading
        {
            preload.poll(assets);
            // The preloaded meshes upload within the frame's budget (REN-003).
            assets.upload_pending()?;
        }
        Ok(())
    }

    fn load_assets(&mut self) -> Result<()> {
        if self.assets.is_none() {
            let resolver = self.source.resolver()?;
            let profile = RuntimeProfile::load(&resolver, &[])?;
            let mut assets = Assets::new(self.gpu.clone(), resolver, profile, &self.render)?;
            assets.set_texture_quality(self.render.texture_quality, self.groups);
            assets.presentation_seed = self.presentation_seed;
            assets.tasks.clone_from(&self.tasks);
            if let Some(manager) = &self.manager {
                assets.attach_manager(manager.clone());
            }
            assets.begin_upload_frame_with(self.frame_upload);
            self.assets = Some(assets);
        }
        Ok(())
    }

    fn tick_world(&mut self, step: Duration) -> Result<()> {
        // Where the capture did not record a camera, its world background is masked.
        // Keep the client's normal world entry camera when a zone is available.
        if self.zone.is_none() {
            return Ok(());
        }
        self.load_assets()?;
        let assets = self.assets.as_mut().ok_or("missing world assets")?;
        if self.world.is_none() {
            let zone = self.zone.as_deref().ok_or("missing world zone")?;
            let zones = zones_for_release(&assets.resolver, &assets.profile)?
                .ok_or_else(|| PrerequisiteMissing("zones table".into()))?;
            let row = if let Some(id) = self.zone_row {
                zones.get(id).filter(|row| row.zone == zone)
            } else {
                zones
                    .iter()
                    .filter(|row| row.zone == zone)
                    .min_by_key(|row| row.id)
            }
            .ok_or_else(|| PrerequisiteMissing(format!("zone row for {zone}")))?;
            WorldScene::enter(
                &mut self.world,
                &zones,
                row.id,
                assets,
                &mut self.view,
                WorldEntry {
                    options: self.options,
                    size: self.size,
                    preserve_camera: false,
                    capture: self.world_input,
                    objects: &self.options_objects,
                },
            )?;
            if let Some(world) = &mut self.world {
                if let Some(asset) = &self.options_player {
                    let character = assets.with_texture_group(Some(TextureGroup::Characters), |assets| {
                        Character::load(assets, &asset.parse()?)
                    })?;
                    if let Some(distance) = self.video.view_distance {
                        world.edit_controls(|controls, _| {
                            controls.distance = f32::from(distance);
                            Default::default()
                        })?;
                    }
                    let mut object = Object::from(Preview::Character(Box::new(character)));
                    object.placement.position =
                        self.world_input.as_ref().map_or(self.view.target, |capture| {
                            capture
                                .environment_camera
                                .look_at
                                .map(|value| value as f32)
                                .into()
                        });
                    let target = &mut object.placement.position;
                    if let Some(y) = world.terrain().height_at([target.x, target.z].into()) {
                        target.y = y;
                    }
                    self.options_objects.push(object);
                }
                world.apply_video(self.video);
                let objects = &mut self.options_objects;
                if let Some(input) = self.world_input {
                    let settle = Duration::try_from_secs_f64(input.settle.step)?;
                    for _ in 0..input.settle.frames {
                        update_options_preview(world, self.size, assets, &mut self.view, objects, settle)?;
                    }
                }
            }
            return Ok(());
        }
        if let Some(world) = &mut self.world {
            world.apply_video(self.video);
            update_options_preview(
                world,
                self.size,
                assets,
                &mut self.view,
                &mut self.options_objects,
                step,
            )?;
        }
        Ok(())
    }

    pub fn draw_world_text(
        &mut self,
        front: &mut FrontRuntime,
        draw: &mut cs_ui::draw::UiDrawList,
    ) -> BTreeMap<u32, std::ops::Range<u32>> {
        self.zones
            .entered_mut()
            .filter(|_| !front.arena_lobby_active())
            .map_or_else(BTreeMap::new, |world| world.draw_hud_text(front, draw))
    }

    pub fn inventory_preview(
        &mut self,
        front: &FrontRuntime,
    ) -> Result<Option<cs_render::wgpu::TextureView>> {
        let ambient = self.preview_ambient();
        match &mut self.assets {
            Some(assets) if self.screen == Screen::World => self.inventory_preview.prepare_preview(
                front,
                assets,
                self.options,
                front.inventory_character_preview(),
                (ambient, None),
            ),
            _ => Ok(None),
        }
    }

    fn preview_ambient(&self) -> [f32; 3] {
        self.zones
            .entered()
            .map(PlaceholderWorld::global_ambient)
            .or_else(|| self.world.as_ref().map(WorldScene::global_ambient))
            .unwrap_or_default()
    }

    /// ENV-051: the shown world's support light as it is now, which lights the familiar pages' model too where
    /// `fam.preview.light.support` says so (FAM-032A, Q-2567); none without a world.
    fn preview_support(&self) -> Option<cs_world::environment::Light> {
        self.zones
            .entered()
            .map(PlaceholderWorld::support_light)
            .or_else(|| self.world.as_ref().map(WorldScene::support_light))
    }

    pub fn is_dynamic_ui_texture(id: &str) -> bool {
        symbols::preview::dynamic(id)
            || matches!(
                id,
                CLOAK_TEXTURE | ITEM_TEXTURE | FAMILIAR_TEXTURE | CREATE_TEXTURE
            )
    }

    pub fn prepare_dynamic_ui(
        &mut self,
        front: &FrontRuntime,
        draw: &mut cs_ui::draw::UiDrawList,
    ) -> Result<()> {
        self.symbol_textures
            .sync(&self.gpu, self.options.color_pipeline, front);
        let ambient = self.preview_ambient();
        self.symbol_character = if let Some(assets) = &mut self.assets {
            self.symbol_preview.prepare_preview(
                front,
                assets,
                self.options,
                front.symbol_character_preview(),
                (ambient, None),
            )?
        } else {
            None
        };
        self.cloak_character = if let Some(assets) = &mut self.assets {
            self.cloak_preview.prepare_preview(
                front,
                assets,
                self.options,
                front.cloak_character_preview(),
                (ambient, None),
            )?
        } else {
            None
        };
        self.item_character = if let Some(assets) = &mut self.assets {
            self.item_preview.prepare_preview(
                front,
                assets,
                self.options,
                front.item_preview(),
                (ambient, None),
            )?
        } else {
            None
        };
        // FAM-032A (Q-2416): the own familiar's model, framed and drawn as the other area models (IWN-023), by
        // `fam.preview` where it is set (Q-2567).
        let support = self.preview_support();
        self.familiar_character = if let Some(assets) = &mut self.assets {
            self.familiar_preview.prepare_preview(
                front,
                assets,
                self.options,
                front.familiar_character_preview(),
                (ambient, support),
            )?
        } else {
            None
        };
        // GST-114A: the create screen's model, drawn from the select scene's actor into its area.
        self.create_character = match (&mut self.select, &self.assets) {
            (Some(scene), Some(assets)) if self.screen == Screen::CharacterSelect => {
                self.create_preview.prepare_area(
                    front,
                    scene,
                    assets,
                    self.options,
                    ambient,
                    self.video.weapon_effects,
                )?
            }
            _ => None,
        };
        draw.quads.retain(|quad| self.keeps_ui_quad(quad));
        Ok(())
    }

    /// Whether the frame draws `quad`, after [`Self::prepare_dynamic_ui`]: a dynamic model texture with nothing to
    /// show this frame draws nothing.
    pub fn keeps_ui_quad(&self, quad: &cs_ui::draw::UiQuad) -> bool {
        match quad.texture.asset_id() {
            Some(symbols::CHARACTER_TEXTURE) => self.symbol_character.is_some(),
            Some(CLOAK_TEXTURE) => self.cloak_character.is_some(),
            Some(ITEM_TEXTURE) => self.item_character.is_some(),
            Some(FAMILIAR_TEXTURE) => self.familiar_character.is_some(),
            Some(CREATE_TEXTURE) => self.create_character.is_some(),
            _ => true,
        }
    }

    /// The view a dynamic UI texture shows. The area models' own targets hold premultiplied colour and composite
    /// as such (IWN-023, Q-2033); the symbol images are straight.
    pub fn dynamic_ui_view(&self, id: &str) -> Option<UiTextureView> {
        let model = if id == ITEM_TEXTURE {
            &self.item_character
        } else if id == FAMILIAR_TEXTURE {
            &self.familiar_character
        } else if id == CREATE_TEXTURE {
            &self.create_character
        } else if id == CLOAK_TEXTURE {
            &self.cloak_character
        } else if id == symbols::CHARACTER_TEXTURE {
            &self.symbol_character
        } else {
            return self.symbol_textures.view(id).map(UiTextureView::View);
        };
        crate::items::preview::area_model_ui_view(model.clone())
    }

    pub fn prepare_with_categories(
        &mut self,
        front: &FrontRuntime,
        world_categories: bool,
        ui: &cs_render::ui::PreparedUi,
    ) -> Result<Option<PreparedScene>> {
        if front.arena_lobby_active() {
            return Ok(None);
        }
        let emblems = if self.screen == Screen::World {
            if let Some(world) = self.zones.entered() {
                world.hold_cloak_symbols(front);
            }
            let emblems = front.world_flag_emblems();
            self.symbol_textures
                .sync(&self.gpu, self.options.color_pipeline, front);
            if let Some(assets) = &mut self.assets {
                assets.runtime_textures = self.symbol_textures.views();
            }
            emblems
        } else {
            if let Some(assets) = &mut self.assets {
                assets.runtime_textures.clear();
            }
            Vec::new()
        };
        if self.screen == Screen::Loading {
            return Ok(None);
        }
        if let (Some(world), Some(assets)) = (self.zones.entered_mut(), &mut self.assets) {
            return Ok(Some(
                world.prepare(
                    self.size,
                    assets,
                    self.video,
                    &self.omit,
                    &emblems,
                    (
                        world_categories,
                        front
                            .world_entities()
                            .filter(|_| {
                                front.content.profile.str("hud.world_text.pass") == Some("with_characters")
                            })
                            .map(|store| (store, ui)),
                    ),
                )?,
            ));
        }
        if let (Some(world), Some(assets)) = (&mut self.world, &self.assets) {
            return Ok(Some(draw_options_preview(
                world,
                self.size,
                assets,
                &mut self.view,
                WorldFrame {
                    objects: &mut self.options_objects,
                    flag_emblems: &emblems,
                    reduced_detail: self.video.reduced_character_detail,
                    omit: &self.omit,
                    world_categories,
                    ..WorldFrame::default()
                },
            )?));
        }
        if self.screen == Screen::Login {
            // GST-040A: the login scene, behind the login screen's windows.
            return match (&mut self.login, &self.assets) {
                (Some(scene), Some(assets)) => Ok(Some(scene.prepare(
                    self.size,
                    assets,
                    std::mem::take(&mut self.login_undrawn),
                    self.video,
                )?)),
                _ => Ok(None),
            };
        }
        // GST-114A (Q-2272): the stand-in scene of a nation with no `select_scene` only carries the create model.
        if front.loading_context() == LoadingContext::SelectBlack
            || front.create_screen_open()
            || front.select_camera().is_none()
        {
            // ENG-067 (Q-2154): the select scene loading behind the character-select context is not drawn; nor is it
            // behind the create screen (GST-114A), whose frame clears to black.
            return Ok(None);
        }
        match (&mut self.select, &self.assets) {
            (Some(scene), Some(assets)) => Ok(Some(scene.prepare(
                self.size,
                assets,
                std::mem::take(&mut self.select_undrawn),
                self.video,
            )?)),
            _ => Ok(None),
        }
    }
}

/// ENG-012 (Q-1655): the options-screen world preview's update (F6), once per frame by the frame's `step` (in a
/// capture, the capture's fixed step or its settle step). As the world's ENG-011 steps 3 to 5: the previewed
/// character's controllers, pulse clock and cloak (ANI-050, at the update LOD from this frame's camera), then the zone
/// in ZON-092's order, then the zone's effects and the character's attached effects, at this frame's pose.
fn update_options_preview(
    world: &mut WorldScene,
    size: PixelSize,
    assets: &Assets,
    camera: &mut Camera,
    objects: &mut [Object],
    step: Duration,
) -> Result<()> {
    let view = world.update_view(size, assets, camera)?;
    for object in &mut *objects {
        if let Preview::Character(character) = &mut object.preview {
            character.update_preview(assets, &view, object.placement, step)?;
        }
    }
    world.settle_with(size, assets, camera, (step, None), objects)
}

/// The options-screen world preview's draw (F9, ENG-012, Q-1655): it only prepares draw data from the state the update
/// left, so no time passes and nothing emits, starts or simulates, also before the first update reaches a character.
/// A capture's still keeps its recorded view, its texture animations at their start and full character detail
/// (`fixed`).
fn draw_options_preview(
    world: &mut WorldScene,
    size: PixelSize,
    assets: &Assets,
    camera: &mut Camera,
    frame: WorldFrame<'_>,
) -> Result<PreparedScene> {
    for object in &mut *frame.objects {
        if let Preview::Character(character) = &mut object.preview {
            character.hold_preview();
        }
    }
    world.prepare_with(
        size,
        assets,
        camera,
        Duration::ZERO,
        WorldFrame {
            fixed: true,
            draw_only: true,
            ..frame
        },
    )
}

#[cfg(all(test, feature = "dev"))]
#[cfg(feature = "gpu")]
mod tests;

/// Releases every unreferenced asset manager entry at once, ignoring keep times (ENG-075 step 3, ENG-076); a host
/// without a manager has nothing to release.
fn release_unreferenced(manager: Option<&AssetManager>) {
    if let Some(manager) = manager {
        let released = manager.release_unreferenced();
        tracing::debug!(released, "unreferenced assets released");
    }
}
