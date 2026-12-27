//! Stages select and login scene assets and draws the authored backdrop or zone.

use std::time::Duration;

use cs_audio::{listener::Listener, mixer::Mixer};
use cs_platform::window::PixelSize;
use cs_profile::Profile;
use cs_render::{
    RenderOptions,
    character::CharacterDrawer,
    passes::{ClassicRenderer, ClassicTarget, PreparedScene},
    shading::Scene,
};
use cs_world::effects::{EffectCamera, EffectSettings, FlatGround, part::EffectFrame};
use glam::Mat3;

use super::{
    SelectCamera, SelectShadow, SelectZone, SlotSummary,
    images::{PreparedImages, SceneImages},
    login, prepare_select,
    slots::{self, SlotActor, SlotModel, SlotReads, StagedSlot},
};
use crate::{
    assets::{Assets, Result},
    scene::{
        CharacterEffects, Lines, Object, ObjectDraws, Preview, SceneRenderer, View, WorldEffects, WorldEntry,
        WorldFrame, WorldScene, camera::Camera, zones_for_release,
    },
};

#[derive(Debug, Clone, Copy)]
pub struct SelectVideo {
    pub view_distance: Option<u16>,
    pub shadows: bool,
    pub reduced_character_detail: bool,
    pub weapon_effects: bool,
}

impl Default for SelectVideo {
    fn default() -> Self {
        Self {
            view_distance: None,
            shadows: true,
            reduced_character_detail: false,
            weapon_effects: true,
        }
    }
}

/// A fully staged select scene. The screen can show black and defer UI while its blocking load
/// is pending. The opening does not advance until the first call to [Self::advance].
#[derive(Debug)]
pub struct SelectScene {
    pub(crate) camera: SelectCamera,
    pub(crate) actors: Vec<SlotActor>,
    pub(crate) objects: Vec<Object>,
    /// GST-080A: the scene's static models, drawn before the slot characters; kept apart from `objects`, whose order
    /// follows the slot actors.
    statics: Vec<Object>,
    /// GST-040A: the login scene's figures, in `objects` after the slot models (none at character select).
    pub(crate) figures: usize,
    /// GST-040A: the login scene's images, drawn after the clear and before any 3D (none at character select).
    images: SceneImages,
    pub(crate) background: Background,
}

#[derive(Debug)]
pub(crate) enum Background {
    Zone(Box<WorldScene>),
    Backdrop(Box<Backdrop>),
}

impl SelectScene {
    /// Stage a zone without world entities and the supplied slot models. The camera may already
    /// hold its last pose, for example when restoring the select scene after character creation.
    pub fn load(
        assets: &mut Assets,
        camera: SelectCamera,
        summaries: &[SlotSummary<'_>],
        options: RenderOptions,
        size: PixelSize,
        video: SelectVideo,
    ) -> Result<Self> {
        let (actors, objects) = slots::load(assets, &camera, summaries)?;
        let statics = load_statics(assets, &camera);
        let mut scene = Self::stage(
            assets,
            camera,
            actors,
            objects,
            0,
            options,
            size,
            video,
            SceneImages::none(),
        )?;
        scene.statics = statics;
        Ok(scene)
    }

    /// GST-080A: the scene's static models that loaded, in descriptor order.
    pub fn static_count(&self) -> usize {
        self.statics.len()
    }

    /// GST-040A: stages the login scene `camera`'s descriptor names, its zone or backdrop, camera, fog and lights as
    /// at character select, with its figures and images and no slot models. A figure or image whose assets are
    /// missing is logged and left out; a figure whose textures stream in on the host's worker pool is kept while they
    /// load, and logged and left out at the first [`Self::advance`] after they fail. The images draw after the clear,
    /// under the sky and all other 3D.
    pub fn load_login(
        assets: &mut Assets,
        camera: SelectCamera,
        options: RenderOptions,
        size: PixelSize,
        video: SelectVideo,
    ) -> Result<Self> {
        let objects = login::load(assets, &camera)?;
        let images = SceneImages::load(
            assets,
            &camera.descriptor.id,
            &camera.descriptor.data.images,
            options,
        )?;
        let figures = objects.len();
        Self::stage(
            assets,
            camera,
            Vec::new(),
            objects,
            figures,
            options,
            size,
            video,
            images,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn stage(
        assets: &mut Assets,
        camera: SelectCamera,
        actors: Vec<SlotActor>,
        objects: Vec<Object>,
        figures: usize,
        options: RenderOptions,
        size: PixelSize,
        video: SelectVideo,
        images: SceneImages,
    ) -> Result<Self> {
        let presentation = SelectZone::new(&camera, video.view_distance);
        let background = if let Some(zone) = &camera.descriptor.data.zone {
            let zones = zones_for_release(&assets.resolver, &assets.profile)?
                .ok_or_else(|| format!("{}: zone {zone} needs a zones table", camera.descriptor.id))?;
            let row = zones
                .iter()
                .find(|row| row.zone == zone)
                .ok_or_else(|| format!("{}: no zone row for {zone}", camera.descriptor.id))?;
            let mut world = None;
            WorldScene::enter_with(
                &mut world,
                &zones,
                row.id,
                assets,
                &mut Camera::default(),
                WorldEntry {
                    options,
                    size,
                    preserve_camera: false,
                    capture: None,
                    objects: &objects,
                },
                Some(presentation),
            )?;
            Background::Zone(Box::new(world.ok_or("select world was not staged")?))
        } else {
            Background::Backdrop(Box::new(Backdrop::load(assets, options, &objects, presentation)?))
        };
        Ok(Self {
            camera,
            actors,
            objects,
            statics: Vec::new(),
            figures,
            images,
            background,
        })
    }

    /// GST-040A: the login scene's figures that loaded, in descriptor order.
    pub fn figure(&self, index: usize) -> Option<&crate::scene::Character> {
        if index >= self.figures {
            return None;
        }
        match &self.objects.get(self.actors.len() + index)?.preview {
            Preview::Character(character) => Some(character),
            Preview::Geometry(_) => None,
        }
    }

    /// The index in `objects` of the create preview: after the slot models and figures.
    fn preview_index(&self) -> usize {
        self.actors.len() + self.figures
    }

    /// The zone the scene stands in, whose sky it draws; `None` for a scene on a backdrop, which draws no sky.
    pub fn zone(&self) -> Option<&WorldScene> {
        match &self.background {
            Background::Zone(world) => Some(world),
            Background::Backdrop(_) => None,
        }
    }

    /// [`Self::zone`], to change: a capture replay sets its sky's cloud phase (Q-2037).
    pub fn zone_mut(&mut self) -> Option<&mut WorldScene> {
        match &mut self.background {
            Background::Zone(world) => Some(world),
            Background::Backdrop(_) => None,
        }
    }

    pub fn camera(&self) -> &SelectCamera {
        &self.camera
    }

    pub fn move_to(&mut self, slot: u8) -> bool {
        self.camera.move_to(slot)
    }

    pub fn finish_path(&mut self) -> bool {
        self.camera.finish_path()
    }

    /// The screen has checked that the current slot is occupied. A race with no drawable model
    /// can still be selected and has no clip to wait for.
    pub fn choose(&mut self) -> bool {
        self.camera.choose()
    }

    pub fn clear_choice(&mut self) {
        self.camera.clear_choice();
    }

    /// Whether the chosen character's `chosen` clip has ended (GST-140). A character whose clip table lacks the clip
    /// has none to wait for (GST-093, Q-2250).
    pub fn chosen_clip_ended(&self) -> bool {
        let Some(slot) = self.camera.chosen() else {
            return false;
        };
        if self
            .actors
            .iter()
            .any(|actor| actor.slot == slot && !actor.has_chosen_clip())
        {
            return true;
        }
        self.character(slot)
            .is_none_or(|character| character.scene_clip_ended())
    }

    pub fn character(&self, slot: u8) -> Option<&crate::scene::Character> {
        let index = self.actors.iter().position(|actor| actor.slot == slot)?;
        match &self.objects.get(index)?.preview {
            Preview::Character(character) => Some(character),
            Preview::Geometry(_) => None,
        }
    }

    /// Heading used to draw a select actor or the current creation preview.
    pub fn model_heading(&self, slot: u8, creating: bool) -> Option<f32> {
        self.model_placement(slot, creating)
            .map(|placement| placement.heading)
    }

    /// Placement used to draw a select actor or the current creation preview (GST-091, GST-090A, GST-120).
    pub fn model_placement(&self, slot: u8, creating: bool) -> Option<crate::scene::Placement> {
        let index = if creating {
            self.preview_index()
        } else {
            self.actors.iter().position(|actor| actor.slot == slot)?
        };
        let object = self.objects.get(index)?;
        matches!(object.preview, Preview::Character(_)).then_some(object.placement)
    }

    /// Set the GST-120 actor without reloading the camera, backdrop or slot actors. The actor's effect plugs
    /// and weapon glows are loaded into the scene's effects: in a hosted scene ([`Self::use_host_pool`]) on the pool,
    /// attached once loaded; otherwise at once.
    pub fn set_create_preview(&mut self, assets: &mut Assets, preview: Option<Object>) -> Result<()> {
        self.objects.truncate(self.preview_index());
        if let Some(object) = &preview {
            self.add_effects(assets, object)?;
        }
        self.objects.extend(preview);
        Ok(())
    }

    pub(super) fn effects_mut(&mut self) -> &mut WorldEffects {
        match &mut self.background {
            Background::Zone(world) => world.effects_mut(),
            Background::Backdrop(backdrop) => &mut backdrop.effects,
        }
    }

    /// Loads the effect plugs, plug effects and weapon glows of `object`, a character placed after the scene was
    /// loaded, into the scene's effects. A hosted scene queues them on the pool and requests their meshes without
    /// waiting (ENG-041, ENG-067, ENG-071); the character attaches them once they are ready. A scene that is not
    /// hosted reads them at once, as it always has.
    fn add_effects(&mut self, assets: &mut Assets, object: &Object) -> Result<()> {
        let effects = self.effects_mut();
        if effects.is_hosted() {
            assets.with_streamed_loads(|assets| effects.add_characters(assets, std::slice::from_ref(object)))
        } else {
            effects.add_characters(assets, std::slice::from_ref(object))
        }
    }

    /// Loads the scene's effects as tasks of the host's worker pool from now on (ENG-041, ENG-042, ENG-067), when the
    /// assets the scene was made from have one, as a hosted world's are ([`WorldScene::use_host_pool`]): the effect
    /// plugs, plug effects and weapon glows of characters placed from now on (the slot models a host builds from pool
    /// reads, [`Self::show_slot`], and the create preview) are read and parsed on the pool, and attach once loaded.
    /// The effect table those name rows of, unless the scene's zone has read it, loads on the pool too. The host
    /// takes the finished loads each frame ([`Self::poll_effect_loads`]). Call it before the first frame. A scene that
    /// is never hosted (captures, tools) loads them when asked.
    pub fn use_host_pool(&mut self, assets: &Assets) {
        match &mut self.background {
            Background::Zone(world) => world.use_host_pool(),
            Background::Backdrop(backdrop) => backdrop.effects.host(),
        }
        self.effects_mut().load_library_on_pool(assets);
    }

    /// Takes the effect loads the pool has finished in a hosted scene ([`Self::use_host_pool`]) and requests their
    /// meshes and textures, which the host's per-frame uploads make resident. Never waits.
    pub fn poll_effect_loads(&mut self, assets: &mut Assets) {
        self.effects_mut().poll_loads(assets);
    }

    /// Whether the scene's effect table, queued on the pool by [`Self::use_host_pool`], is still loading: it is
    /// `blocking` in the character-select context with the slot characters (ENG-067, Q-2154).
    pub fn effect_table_loading(&self) -> bool {
        match &self.background {
            Background::Zone(world) => world.effects().library_loading(),
            Background::Backdrop(backdrop) => backdrop.effects.library_loading(),
        }
    }

    /// The slot models `summaries` ask for (GST-091), for a host that reads them on its worker pool
    /// ([`SlotModel::read`]) and shows each once read ([`Self::show_slot`]). Reads nothing. Fails as [`Self::load`]
    /// does for a summary of a slot the scene lacks, or two summaries of one slot.
    pub fn slot_models(&self, profile: &Profile, summaries: &[SlotSummary<'_>]) -> Result<Vec<SlotModel>> {
        slots::models(profile, &self.camera, summaries)
    }

    /// Shows the slot model `reads` read on a pool task (ENG-041, ENG-071), built from memory: it reads nothing and
    /// waits for nothing, its textures and plug meshes streaming in with stand-ins until uploaded. A piece listed in
    /// `failed` falls back to its slot's default; a failing default fails the build. It takes the place of the
    /// slot's model, keeping its clip state, or stands in the empty slot; its effects load as the create preview's
    /// do ([`Self::set_create_preview`]).
    pub fn show_slot(
        &mut self,
        assets: &mut Assets,
        reads: &SlotReads,
        failed: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        let slot = reads.model().slot();
        let shown = self.actors.iter().position(|actor| actor.slot == slot);
        let state = shown
            .and_then(|index| self.actors.get(index))
            .map(SlotActor::state);
        let (actor, object) = slots::build(assets, &self.camera, reads, failed, state)?;
        self.add_effects(assets, &object)?;
        if let Some(index) = shown
            && let (Some(shown_actor), Some(shown_object)) =
                (self.actors.get_mut(index), self.objects.get_mut(index))
        {
            *shown_actor = actor;
            *shown_object = object;
        } else {
            // Slot models stand before the create preview, in slot order.
            let index = self.actors.partition_point(|actor| actor.slot < slot);
            self.actors.insert(index, actor);
            self.objects.insert(index, object);
        }
        Ok(())
    }

    /// Builds the slot model `reads` read on a pool task from memory, as [`Self::show_slot`] does, without showing it:
    /// the scene keeps the slots it shows while the model's textures and plug meshes stream (ENG-067). Its effects
    /// load as a shown model's do. [`Self::swap_slots`] shows it with the rest of its list.
    pub fn stage_slot(
        &mut self,
        assets: &mut Assets,
        reads: &SlotReads,
        failed: &std::collections::BTreeSet<String>,
    ) -> Result<StagedSlot> {
        let (actor, object) = slots::build(assets, &self.camera, reads, failed, None)?;
        self.add_effects(assets, &object)?;
        Ok(StagedSlot::new(actor, object, reads))
    }

    /// Shows `staged`, the slot models of a character list, in place of every slot model shown, in one frame (ENG-067):
    /// a slot with no staged model is left empty. A model in a slot that was shown keeps that slot's clip state.
    pub fn swap_slots(&mut self, staged: Vec<StagedSlot>) -> Result<()> {
        slots::swap(&self.camera, &mut self.actors, &mut self.objects, staged)
    }

    /// After [`Self::show_slot`]: `None` while the slot's model has textures or plug meshes loading, or the slot has
    /// none; then the pieces whose textures or mesh failed ([`crate::scene::Character::failed_pieces`]).
    pub fn slot_failed_pieces(&self, slot: u8) -> Option<std::collections::BTreeSet<String>> {
        self.character(slot)?.failed_pieces()
    }

    /// GST-114A (Q-2278): the create preview drawn alone by `renderer` with `view` (IWN-023's area model, whose camera
    /// is `camera`) into a target of `size`, its hand items' glows and attached effects drawn as in the world (none
    /// with `weapon_effects` off, as [`SelectVideo::weapon_effects`]), from where the scene's update left them: the
    /// update places them at the preview's placement, which the draw keeps. `None` without a preview.
    pub fn prepare_create_area(
        &mut self,
        renderer: &mut SceneRenderer,
        size: PixelSize,
        assets: &Assets,
        camera: &Camera,
        view: &View,
        weapon_effects: bool,
    ) -> Result<Option<PreparedScene>> {
        let index = self.preview_index();
        let effects = match &mut self.background {
            Background::Zone(world) => world.effects_mut(),
            Background::Backdrop(backdrop) => &mut backdrop.effects,
        };
        let Some(object) = self.objects.get_mut(index) else {
            return Ok(None);
        };
        let effects = CharacterEffects {
            effects,
            camera: CharacterEffects::camera(view, size, camera.near),
            settings: EffectSettings {
                weapon_effects,
                ..EffectSettings::for_profile(&assets.profile.profile)
            },
            ground: &FLAT_GROUND,
        };
        renderer
            .prepare_lit_with_effects(size, assets, std::slice::from_mut(object), view, effects)
            .map(Some)
    }

    /// The preview at the create slot, if the current draft has a drawable race.
    pub fn create_preview_mut(&mut self) -> Option<&mut Object> {
        let index = self.preview_index();
        self.objects.get_mut(index)
    }

    /// Update paths, spot and poses once per shown frame before preparing a draw.
    pub fn advance(&mut self, dt: Duration) -> Result<()> {
        self.camera.advance(dt);
        self.advance_slot_clips(dt)
    }

    /// Use the screen controller's F6 camera state and advance the slot animation clocks.
    pub fn advance_with_camera(&mut self, camera: &SelectCamera, dt: Duration) -> Result<()> {
        self.camera.clone_from(camera);
        self.advance_slot_clips(dt)
    }

    fn advance_slot_clips(&mut self, dt: Duration) -> Result<()> {
        for (actor, object) in self.actors.iter_mut().zip(&mut self.objects) {
            actor.update(object, &self.camera, dt)?;
        }
        let figures = self.actors.len()..self.preview_index();
        self.figures -= login::drop_failed(&self.camera.descriptor.id, &mut self.objects, figures);
        let figures = self.actors.len()..self.preview_index();
        login::advance(self.objects.get_mut(figures).unwrap_or_default(), dt)
    }

    /// Route the zone's sound areas to the host mixer at the current select camera position.
    pub fn update_sound_areas(&mut self, mixer: &mut Mixer) -> std::io::Result<()> {
        if let Background::Zone(world) = &mut self.background {
            world.update_select_sound_areas(mixer, self.camera.pose().eye)?;
        }
        Ok(())
    }

    /// Release the host mixer's area voices before dropping or replacing this scene.
    pub fn stop_sound_areas(&mut self, mixer: &mut Mixer) {
        if let Background::Zone(world) = &mut self.background {
            world.stop_select_sound_areas(mixer);
        }
    }

    /// ENG-012 (Q-1655): the scene's update at F6, once per frame by the frame's `step`, after the screen has stepped
    /// the slot and creation clips (`advance_with_camera`). As the world's ENG-011 steps 3 to 5: each character's
    /// pulse clock and cloak (ANI-050: once, at the update LOD from this frame's camera, with its facing), then the
    /// zone in ZON-092's order, then the effects, the characters' attached effects included, at this frame's pose.
    /// The flat backdrop has no zone; its characters and their attached effects advance the same way. The draw
    /// ([`Self::prepare`]) advances none of them.
    ///
    /// # Errors
    /// Returns an error when the frame's camera cannot be built or a step fails.
    pub fn update(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        step: Duration,
        video: SelectVideo,
    ) -> Result<()> {
        match &mut self.background {
            Background::Zone(world) => {
                if let Some(zone) = &mut world.select {
                    zone.update(&self.camera, video.view_distance);
                }
                world.set_weapon_effects(video.weapon_effects);
                let mut camera = Camera::default();
                let view = world.update_view(size, assets, &camera)?;
                update_characters(assets, &view, &mut self.objects, step)?;
                world.settle_with(
                    size,
                    assets,
                    &mut camera,
                    (step, Some(step.as_secs_f32())),
                    &mut self.objects,
                )
            }
            Background::Backdrop(backdrop) => {
                backdrop.presentation.update(&self.camera, video.view_distance);
                backdrop.update(assets, size, &mut self.objects, step, video)
            }
        }
    }

    /// The scene's draw (F9, ENG-012, Q-1655): it only prepares draw data from the state [`Self::update`] left. No
    /// time passes for the zone, its effects or the characters' controllers, pulse clocks, cloaks and attached
    /// effects; nothing emits or starts, also before the first update. `elapsed`, the time since the previous draw,
    /// only drives the texture animation clocks.
    pub fn prepare(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        elapsed: Duration,
        video: SelectVideo,
    ) -> Result<PreparedScene> {
        for object in &mut self.objects {
            if let Preview::Character(character) = &mut object.preview {
                character.hold_preview();
            }
        }
        let images = self.images.prepare(&assets.gpu, size);
        // GST-080A: the static models draw before the slot characters, in one list with them for this draw.
        let statics = self.statics.len();
        let mut objects = std::mem::take(&mut self.statics);
        objects.append(&mut self.objects);
        let prepared = match &mut self.background {
            Background::Zone(world) => {
                if let Some(zone) = &mut world.select {
                    zone.update(&self.camera, video.view_distance);
                }
                world.set_weapon_effects(video.weapon_effects);
                let in_view = self
                    .camera
                    .in_view()
                    .and_then(|slot| self.actors.iter().position(|actor| actor.slot == slot))
                    .map(|index| index + statics);
                let pose = self.camera.pose();
                let direction = pose.look_at - pose.eye;
                prepare_select(
                    world,
                    size,
                    assets,
                    &mut Camera::default(),
                    Duration::ZERO,
                    WorldFrame {
                        objects: &mut objects,
                        reduced_detail: video.reduced_character_detail,
                        listener: Some(Listener {
                            feet: pose.eye.to_array(),
                            heading: direction.x.atan2(direction.z),
                        }),
                        elapsed: Some(elapsed),
                        draw_only: true,
                        images: Some(&images),
                        ..WorldFrame::default()
                    },
                    SelectShadow {
                        scene: &self.camera.descriptor.id,
                        in_view,
                        enabled: video.shadows,
                    },
                )
            }
            Background::Backdrop(backdrop) => {
                backdrop.presentation.update(&self.camera, video.view_distance);
                backdrop.prepare(
                    assets,
                    size,
                    &mut objects,
                    elapsed,
                    self.camera.descriptor.backdrop(),
                    video,
                    &images,
                )
            }
        };
        self.objects = objects.split_off(statics);
        self.statics = objects;
        prepared
    }
}

/// GST-080A: loads the scene's `objects`, each placed at its position and heading under its own stored transform. A
/// model that is missing or does not load is logged once and skipped.
fn load_statics(assets: &mut Assets, camera: &SelectCamera) -> Vec<Object> {
    let scene = camera.descriptor.id.as_str();
    let mut objects = Vec::new();
    for entry in &camera.descriptor.data.objects {
        let loaded = (|| -> Result<Preview> {
            let id: cs_pack_core::AssetId = entry.model.parse()?;
            if assets.resolver.get(&id).is_none() {
                return Err(format!("missing model {id}").into());
            }
            Preview::load(assets, &id, cs_pack_core::AssetKind::Mesh)
        })();
        match loaded {
            Ok(preview) => objects.push(Object {
                placement: crate::scene::Placement {
                    position: glam::Vec3::from_array(entry.position),
                    heading: entry.heading,
                    ..crate::scene::Placement::default()
                },
                ..Object::from(preview)
            }),
            Err(error) => {
                if warned_objects().insert((scene.to_owned(), entry.model.clone())) {
                    tracing::warn!(scene, model = %entry.model, %error, "select scene object skipped");
                }
            }
        }
    }
    objects
}

fn warned_objects() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<(String, String)>> {
    static WARNED: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeSet<(String, String)>>> =
        std::sync::OnceLock::new();
    WARNED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// ANI-050 for the scene's characters at its update: each one's pulse clock and cloak advance by `step`, from `view`.
fn update_characters(assets: &Assets, view: &View, objects: &mut [Object], step: Duration) -> Result<()> {
    for object in objects {
        if let Preview::Character(character) = &mut object.preview {
            character.update_staged(assets, view, object.placement, step)?;
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Backdrop {
    renderer: ClassicRenderer,
    drawer: CharacterDrawer,
    target: Option<ClassicTarget>,
    effects: WorldEffects,
    presentation: SelectZone,
}

impl Backdrop {
    fn load(
        assets: &mut Assets,
        options: RenderOptions,
        objects: &[Object],
        presentation: SelectZone,
    ) -> Result<Self> {
        let effects = WorldEffects::load(
            assets,
            Default::default(),
            assets.presentation_seed,
            objects,
            false,
        )?;
        Ok(Self {
            renderer: ClassicRenderer::with_vertex_layout(
                &assets.gpu,
                options,
                CharacterDrawer::VERTEX_LAYOUT,
            )?,
            drawer: CharacterDrawer::with_colour_pipeline(&assets.gpu, options.color_pipeline)?,
            target: None,
            effects,
            presentation,
        })
    }

    /// The backdrop's view of the frame: the character view from the presentation camera, and the effects' camera
    /// and settings.
    fn frame(
        &self,
        assets: &Assets,
        size: PixelSize,
        elapsed: Duration,
        video: SelectVideo,
    ) -> Result<BackdropFrame> {
        let render = self.presentation.camera(
            size,
            cs_render::settings::pixel_center_offset(&assets.profile.profile),
            self.presentation.lens.far,
        )?;
        let mut lights = Vec::new();
        self.presentation.lights(&mut lights, 0);
        let view = View {
            camera: render,
            fov: self.presentation.lens.fov_y,
            ambient: [0.0; 3],
            lights,
            reduced_detail: video.reduced_character_detail,
            ..View::preview(&Camera::default(), size, elapsed, Default::default())
        };
        let rotation = Mat3::from_mat4(render.view).transpose();
        let camera = EffectCamera {
            eye: render.eye,
            look_at: self.presentation.pose.look_at,
            direction: -rotation.z_axis,
            rotation,
            near: self.presentation.lens.near,
            far: render.far,
            vertical_fov: view.fov,
            aspect: Some(size.width as f32 / size.height as f32),
        };
        let settings = EffectSettings {
            weapon_effects: video.weapon_effects,
            ..EffectSettings::for_profile(&assets.profile.profile)
        };
        Ok(BackdropFrame {
            view,
            camera,
            settings,
        })
    }

    /// The backdrop scene's update (F6, ENG-012, Q-1655): its characters' pulse clocks and cloaks advance by `step`
    /// from the presentation camera (ANI-050), then their attached effects take this frame's pose and advance by
    /// `step`.
    fn update(
        &mut self,
        assets: &Assets,
        size: PixelSize,
        objects: &mut [Object],
        step: Duration,
        video: SelectVideo,
    ) -> Result<()> {
        let frame = self.frame(assets, size, Duration::ZERO, video)?;
        update_characters(assets, &frame.view, objects, step)?;
        let effect_frame = EffectFrame {
            camera: &frame.camera,
            ground: &FLAT_GROUND,
            detail: frame.settings.detail,
        };
        for object in objects {
            if let Preview::Character(character) = &mut object.preview {
                character.attach_world_effect(&mut self.effects)?;
                character.sample_capture_effect_pose(object.pose, object.placement)?;
                character.advance_effects(step.as_secs_f32(), effect_frame);
            }
        }
        // Flush uploads produced by the simulation before the following frame.
        assets.gpu.queue().submit([]);
        Ok(())
    }

    /// The backdrop scene's draw (F9, ENG-012): it only prepares draw data. The characters' attached effects, which
    /// the update attaches, rebuild theirs from where the update left them; `elapsed` only drives the texture
    /// animation clocks.
    #[allow(clippy::too_many_arguments)]
    fn prepare(
        &mut self,
        assets: &Assets,
        size: PixelSize,
        objects: &mut [Object],
        elapsed: Duration,
        clear: cs_render::Color,
        video: SelectVideo,
        images: &PreparedImages,
    ) -> Result<PreparedScene> {
        let gpu = &assets.gpu;
        if self.target.as_ref().is_none_or(|target| target.size() != size) {
            self.target = Some(self.renderer.create_target(size)?);
        }
        let target = self.target.as_ref().ok_or("select target is unavailable")?;
        let BackdropFrame {
            view,
            camera,
            settings,
        } = self.frame(assets, size, elapsed, video)?;
        let view = View { clear, ..view };
        let mut lines = Lines::new(view.clip(), gpu.device().limits().max_buffer_size);
        let draws = ObjectDraws::prepare(assets, &self.drawer, objects, &view, &mut lines, None)?;
        let effect_frame = EffectFrame {
            camera: &camera,
            ground: &FLAT_GROUND,
            detail: settings.detail,
        };
        let primitives = self.effects.character_primitives();
        primitives.clear();
        for object in objects {
            if let Preview::Character(character) = &mut object.preview {
                character.refresh_effects(effect_frame);
                character.draw_effects(effect_frame, settings, primitives);
            }
        }
        let mut frame = self.renderer.begin_frame_with_lights(
            Scene {
                camera: view.camera,
                ambient: view.ambient,
                fog: self.presentation.backdrop_fog(),
                lighting: assets.profile.lighting,
            },
            assets.profile.material,
            assets.profile.passes,
            &view.lights,
        );
        self.presentation.filter(&mut frame);
        draws.submit(&mut frame, &view)?;
        self.effects
            .prepare_characters(gpu, false)
            .submit_other(&mut frame)?;
        // GST-040A: the first stage's hook runs after the clear and before any of the scene's draws.
        let first = cs_render::passes::ScenePass::Sky;
        Ok(target.prepare(frame, clear, |stage, pass| {
            if stage == first {
                images.draw(pass);
            }
        })?)
    }
}

/// The flat backdrop's ground for its characters' effects.
const FLAT_GROUND: FlatGround = FlatGround {
    height: 0.0,
    lift: 0.0,
};

/// [`Backdrop::frame`]'s views of a frame.
struct BackdropFrame {
    view: View,
    camera: EffectCamera,
    settings: EffectSettings,
}
