//! Stages select assets and draws the authored backdrop or zone.

use std::time::Duration;

use cs_audio::{listener::Listener, mixer::Mixer};
use cs_platform::window::PixelSize;
use cs_render::{
    RenderOptions,
    character::CharacterDrawer,
    passes::{ClassicRenderer, ClassicTarget, PreparedScene},
    shading::Scene,
};
use cs_world::effects::{EffectCamera, EffectSettings, FlatGround, part::EffectFrame};
use glam::Mat3;

use super::{
    SelectCamera, SelectShadow, SelectZone, SlotSummary, prepare_select,
    slots::{self, SlotActor},
};
use crate::{
    assets::{Assets, Result},
    scene::{
        Lines, Object, ObjectDraws, Preview, View, WorldEffects, WorldEntry, WorldFrame, WorldScene,
        camera::Camera, zones_for_release,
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
            background,
        })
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

    pub fn chosen_clip_ended(&self) -> bool {
        let Some(slot) = self.camera.chosen() else {
            return false;
        };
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

    /// Placement used to draw a select actor or the current creation preview.
    pub fn model_heading(&self, slot: u8, creating: bool) -> Option<f32> {
        let index = if creating {
            self.actors.len()
        } else {
            self.actors.iter().position(|actor| actor.slot == slot)?
        };
        let object = self.objects.get(index)?;
        matches!(object.preview, Preview::Character(_)).then_some(object.placement.heading)
    }

    /// Set the GST-120 actor without reloading the camera, backdrop or slot actors. The actor's effect plugs
    /// and weapon glows are loaded into the scene's effects.
    pub fn set_create_preview(&mut self, assets: &mut Assets, preview: Option<Object>) -> Result<()> {
        self.objects.truncate(self.actors.len());
        if let Some(object) = &preview {
            let effects = match &mut self.background {
                Background::Zone(world) => world.effects_mut(),
                Background::Backdrop(backdrop) => &mut backdrop.effects,
            };
            effects.add_characters(assets, std::slice::from_ref(object))?;
        }
        self.objects.extend(preview);
        Ok(())
    }

    /// The preview at the create slot, if the current draft has a drawable race.
    pub fn create_preview_mut(&mut self) -> Option<&mut Object> {
        self.objects.get_mut(self.actors.len())
    }

    /// Update paths, spot and poses once per shown frame before preparing a draw.
    pub fn advance(&mut self, dt: Duration) -> Result<()> {
        self.camera.advance(dt);
        self.advance_slot_clips(dt, 0.0)
    }

    /// Use the screen controller's F6 camera state and advance the slot animation clocks.
    pub fn advance_with_camera(&mut self, camera: &SelectCamera, dt: Duration) -> Result<()> {
        self.advance_capture_with_camera(camera, dt, 0.0)
    }

    pub fn advance_capture_with_camera(
        &mut self,
        camera: &SelectCamera,
        dt: Duration,
        loop_phase: f64,
    ) -> Result<()> {
        self.camera.clone_from(camera);
        self.advance_slot_clips(dt, loop_phase)
    }

    fn advance_slot_clips(&mut self, dt: Duration, loop_phase: f64) -> Result<()> {
        for (actor, object) in self.actors.iter_mut().zip(&mut self.objects) {
            actor.update(object, &self.camera, dt, loop_phase)?;
        }
        Ok(())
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
        match &mut self.background {
            Background::Zone(world) => {
                if let Some(zone) = &mut world.select {
                    zone.update(&self.camera, video.view_distance);
                }
                world.set_weapon_effects(video.weapon_effects);
                let in_view = self
                    .camera
                    .in_view()
                    .and_then(|slot| self.actors.iter().position(|actor| actor.slot == slot));
                let pose = self.camera.pose();
                let direction = pose.look_at - pose.eye;
                prepare_select(
                    world,
                    size,
                    assets,
                    &mut Camera::default(),
                    Duration::ZERO,
                    WorldFrame {
                        objects: &mut self.objects,
                        reduced_detail: video.reduced_character_detail,
                        listener: Some(Listener {
                            feet: pose.eye.to_array(),
                            heading: direction.x.atan2(direction.z),
                        }),
                        elapsed: Some(elapsed),
                        draw_only: true,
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
                    &mut self.objects,
                    elapsed,
                    self.camera.descriptor.backdrop(),
                    video,
                )
            }
        }
    }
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
            assets.capture_effect_seed.unwrap_or(0),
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
    fn prepare(
        &mut self,
        assets: &Assets,
        size: PixelSize,
        objects: &mut [Object],
        elapsed: Duration,
        clear: cs_render::Color,
        video: SelectVideo,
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
                fog: None,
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
        Ok(target.prepare(frame, clear, |_, _| {})?)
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
