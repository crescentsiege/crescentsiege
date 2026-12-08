use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cs_engine::assets::{
    Assets, LOAD_TIMEOUT, PrerequisiteMissing, ReleaseProfile, Result, RuntimeProfile, read_kind,
};
use cs_engine::capture::model::{self as model, Capture, Equipment, Kind, Omit, TICKS_PER_SECOND, tick_at};
use cs_engine::scene::camera::Camera;
use cs_engine::scene::character::{AnimationSource, Character, CharacterAction, PoseRequest};
use cs_engine::scene::{
    BenchFrame, CLEAR, CpuStage, CpuTimings, Object, Placement, Preview, View, WorldCharacterDraw,
    WorldEntry, WorldFrame, WorldScene, zones_for_release,
};
use cs_pack_core::{AssetId, AssetKind, Resolver};
use cs_platform::window::PixelSize;
use cs_render::passes::PreparedScene;
use cs_render::shading::{Camera as RenderCamera, Fog, FogMeasure, FogMode, Light, LightKind};
use cs_render::timing::FrameTimer;
use cs_render::{ColourPipeline, GpuDevice, OffscreenTarget, RgbaImage};
use glam::Vec3;

use crate::headless::HeadlessRenderer;
use cs_formats::character::descriptor;
use cs_profile::Profile;
use cs_world::{
    items::{ItemAudience, ItemCatalog, outfit::Outfit},
    looks::{Appearance, LookSource, LooksTable},
};

use super::effects::{self, EffectScene};
use super::settings::Settings;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct Unavailable(pub &'static str);

pub(super) fn object_asset(resolver: &Resolver, name: &str) -> Result<(AssetId, AssetKind)> {
    let id: AssetId = name.parse()?;
    let kind = resolver
        .get(&id)
        .ok_or_else(|| PrerequisiteMissing(name.to_owned()))?
        .entry()
        .kind;
    Ok((id, kind))
}

pub(super) const LOOKS_TABLE: &str = "tables/looks.cstbl";
type PartOverrides = Vec<(String, Option<AssetId>)>;

/// ITM-071 and ITM-073: the parts the looks row's face and hair patterns put on the descriptor.
fn looks_part_overrides(
    asset: &AssetId,
    face: Option<u16>,
    hair: Option<u16>,
    resolver: &Resolver,
    profile: &Profile,
) -> Result<PartOverrides> {
    if resolver.get(&LOOKS_TABLE.parse()?).is_none() {
        return Err(PrerequisiteMissing(LOOKS_TABLE.to_owned()).into());
    }
    let table = LooksTable::open_from(profile.tables(), &ReleaseProfile(resolver))?;
    let row = table
        .for_character(asset.as_str())
        .ok_or_else(|| format!("no looks row names {asset}"))?;
    let descriptor = descriptor::parse(&read_kind(resolver, asset, AssetKind::Character)?)?;
    let dressed = row.dress_parts(&descriptor, profile, face.map(u32::from), hair.map(u32::from));
    let mut overrides: PartOverrides = descriptor
        .parts
        .keys()
        .filter(|slot| !dressed.contains_key(*slot))
        .map(|slot| (slot.clone(), None))
        .collect();
    for (slot, part) in dressed {
        if descriptor.parts.get(&slot) != Some(&part) {
            // A dressed part that is not in the release is a missing prerequisite, not a failure.
            let id: AssetId = part.parse()?;
            if resolver.get(&id).is_none() {
                return Err(PrerequisiteMissing(part).into());
            }
            overrides.push((slot, Some(id)));
        }
    }
    Ok(overrides)
}

pub(super) fn looks(object: &model::Object, resolver: &Resolver, profile: &Profile) -> Result<PartOverrides> {
    if object.equipped() {
        object_asset(resolver, LOOKS_TABLE)?;
        Ok(Vec::new())
    } else if object.dressed() {
        let (id, _) = object_asset(resolver, &object.asset)?;
        looks_part_overrides(&id, object.face, object.hair, resolver, profile)
    } else {
        Ok(Vec::new())
    }
}

pub(super) struct Dressing {
    looks: LooksTable,
    items: ItemCatalog,
}

impl Dressing {
    pub fn load(resolver: &Resolver, profile: &RuntimeProfile) -> Result<Self> {
        let source = ReleaseProfile(resolver);
        Ok(Self {
            looks: LooksTable::open_from(profile.profile.tables(), &source)?,
            items: ItemCatalog::open((*profile.items).clone(), &source, ItemAudience::Client)?,
        })
    }

    pub fn outfit(
        &self,
        object: &model::Object,
        descriptor: &descriptor::Character,
        animation: &AnimationSource,
    ) -> Result<Outfit> {
        let row = self
            .looks
            .for_character(&object.asset)
            .ok_or_else(|| PrerequisiteMissing(format!("looks row for {}", object.asset)))?;
        let appearance = Appearance {
            face: object.face.map(u32::from),
            hair: object.hair.map(u32::from),
        };
        self.looks
            .dress(
                &self.items,
                LookSource::Player {
                    race_class_look: Some(row.id),
                    appearance,
                    form: None,
                },
                &object.worn_items(),
                descriptor,
                animation.skeleton(),
            )
            .ok_or_else(|| format!("could not dress {}", object.asset).into())
    }
}

pub(super) fn check_prerequisites(capture: &Capture, resolver: &Resolver) -> Result<()> {
    if let Some(zone) = &capture.zone {
        object_asset(resolver, zone)?;
    }
    for object in &capture.scene.objects {
        object_asset(resolver, &object.asset)?;
        if let Equipment::Overrides(equipment) = &object.equipment {
            for asset in equipment.parts.values() {
                object_asset(resolver, asset)?;
            }
        }
    }
    if capture.zone.is_some()
        && capture
            .scene
            .objects
            .iter()
            .any(|object| object.trigger.is_some())
    {
        return Err(Unavailable("explicit effect objects require a standalone capture scene").into());
    }
    if capture.zone.is_none() && (capture.time_of_day.is_some() || capture.weather.is_some()) {
        return Err(Unavailable("environment capture requires a zone").into());
    }
    if capture.zone.is_some() && capture.kind() == Kind::Timing {
        return Err(Unavailable("world timing capture runtime not available").into());
    }
    if capture.kind() == Kind::Measurement {
        return Err(Unavailable("measurement capture runtime not available").into());
    }
    if matches!(capture.kind(), Kind::Screenshot | Kind::Sequence) && capture.camera_at(0.0).is_none() {
        return Err(Unavailable("UI capture runtime not available in the viewer").into());
    }
    Ok(())
}

pub(super) enum Scene<'a> {
    Preview(Box<PreviewScene>),
    World(Box<WorldCapture<'a>>),
}

impl<'a> Scene<'a> {
    pub fn new(
        capture: &'a Capture,
        resolver: Arc<Resolver>,
        profile: RuntimeProfile,
        settings: &Settings,
    ) -> Result<Self> {
        if let Some(zone) = &capture.zone {
            Ok(Self::World(Box::new(WorldCapture::new(
                capture, zone, resolver, profile, settings, false,
            )?)))
        } else {
            Ok(Self::Preview(Box::new(PreviewScene::new(
                capture, resolver, profile, settings,
            )?)))
        }
    }

    pub fn render(&mut self, seconds: f64) -> Result<RgbaImage> {
        match self {
            Self::Preview(scene) => scene.render(seconds),
            Self::World(scene) => scene.render(seconds),
        }
    }
}

pub(super) struct PreviewScene {
    assets: Assets,
    objects: Objects,
    view: View,
    renderer: PreviewRenderer,
}

enum PreviewRenderer {
    Standard(Box<HeadlessRenderer>),
    Effects(Box<EffectScene>),
}

impl PreviewScene {
    fn new(
        capture: &Capture,
        resolver: Arc<Resolver>,
        profile: RuntimeProfile,
        settings: &Settings,
    ) -> Result<Self> {
        let viewport = capture.viewport.ok_or("capture needs a viewport")?;
        let size = PixelSize::new(viewport.width, viewport.height);
        let camera = capture.camera.as_ref().ok_or("capture needs a camera")?;
        let mut view = View::preview(&Camera::default(), size, Duration::ZERO, settings.debug);
        view.fixed = true;
        view.full_detail = true;
        view.reduced_detail = settings.reduced_detail;
        view.fov = camera.vertical_fov_deg.to_radians();
        view.camera = RenderCamera::perspective(
            camera.position.into(),
            camera.look_at.into(),
            camera.up.into(),
            view.fov,
            size.width as f32 / size.height as f32,
            camera.near,
            camera.far,
        )?;
        if let Some(colour) = &capture.scene.clear_colour {
            view.clear = clear_colour(colour, profile.render.color_pipeline)?;
        }
        if let Some(ambient) = capture.scene.global_ambient {
            view.ambient = ambient;
        }
        if let Some(lights) = &capture.scene.lights {
            view.lights = lights.iter().map(light).collect::<Result<_>>()?;
        }
        if capture.scene.fog == Some(true) {
            view.fog = Some(Fog {
                mode: FogMode::Linear {
                    start: camera.near,
                    end: camera.far,
                },
                measure: FogMeasure::Depth,
                colour: [view.clear.r as f32, view.clear.g as f32, view.clear.b as f32],
            });
        }
        let (mut assets, mut objects) = Objects::load(capture, resolver, profile, settings, false)?;
        let equipped_effects = objects.items.iter().any(|object| match &object.preview {
            Preview::Character(character) => character.has_equipped_effects(),
            Preview::Geometry(_) => false,
        });
        let effect_camera = effects::camera(
            camera,
            view.camera.with_pixel_center_offset(
                size,
                cs_render::settings::pixel_center_offset(&assets.profile.profile),
            ),
        );
        let renderer = if equipped_effects
            || capture
                .scene
                .objects
                .iter()
                .any(|object| object.trigger.is_some())
        {
            PreviewRenderer::Effects(Box::new(EffectScene::new(
                capture,
                &mut assets,
                &mut objects.items,
                equipped_effects,
                settings,
                size,
                effect_camera,
            )?))
        } else {
            PreviewRenderer::Standard(Box::new(HeadlessRenderer::new(
                &assets.gpu,
                &assets,
                &settings.render,
                size,
            )?))
        };
        Ok(Self {
            assets,
            objects,
            view,
            renderer,
        })
    }

    fn render(&mut self, seconds: f64) -> Result<RgbaImage> {
        if let PreviewRenderer::Effects(renderer) = &mut self.renderer
            && renderer.has_attachments()
        {
            let target = self.objects.tick_at(seconds)?;
            for tick in self.objects.tick + 1..=target {
                self.objects.seek_tick(tick)?;
                renderer.step_attachments(&mut self.objects.items)?;
            }
        }
        let elapsed = self.objects.seek(seconds)?;
        self.view.elapsed = Duration::try_from_secs_f64(elapsed)?;
        match &mut self.renderer {
            PreviewRenderer::Standard(renderer) => {
                renderer.render(&self.assets, &mut self.objects.items, &self.view)
            }
            PreviewRenderer::Effects(renderer) => {
                renderer.effects.seek(seconds)?;
                renderer.render(&self.assets, &mut self.objects.items, &self.view)
            }
        }
    }
}

pub(super) struct WorldCapture<'a> {
    capture: &'a Capture,
    benchmark_characters: Option<WorldCharacterDraw>,
    assets: Assets,
    objects: Objects,
    world: WorldScene,
    camera: Camera,
    output: OffscreenTarget,
    size: PixelSize,
    step: Duration,
    elapsed: Duration,
    first_frame: bool,
    sequence_tick: u32,
    reduced_detail: bool,
    omit: Vec<Omit>,
}

impl<'a> WorldCapture<'a> {
    pub(super) fn new(
        capture: &'a Capture,
        zone: &str,
        resolver: Arc<Resolver>,
        profile: RuntimeProfile,
        settings: &Settings,
        benchmark: bool,
    ) -> Result<Self> {
        let zones = zones_for_release(&resolver, &profile)?
            .ok_or_else(|| PrerequisiteMissing("tables/zones.cstbl".to_owned()))?;
        let row = if let Some(id) = capture.zone_row {
            let row = zones.get(id).ok_or_else(|| format!("unknown zone row {id}"))?;
            if row.zone != zone {
                return Err(format!("zone row {id} names {}, expected {zone}", row.zone).into());
            }
            row
        } else {
            zones
                .iter()
                .filter(|row| row.zone == zone)
                .min_by_key(|row| row.id)
                .ok_or_else(|| format!("no zones row names {zone}"))?
        };
        let viewport = capture.viewport.ok_or("capture needs a viewport")?;
        let size = PixelSize::new(viewport.width, viewport.height);
        let input = capture.camera_at(0.0).ok_or("capture needs a camera")?;
        let (view, lens, environment_camera) = cs_engine::capture::world::camera(&input, viewport)?;
        let fixed = cs_engine::scene::CaptureWorld {
            fog_start: 0.0,
            view,
            lens,
            environment_camera,
            view_distance: settings.view_distance,
            date: capture.date,
            time: capture.time_of_day.ok_or("world capture needs time_of_day")?,
            weather: capture.weather.ok_or("world capture needs weather")?,
            settle: capture.settle,
        };
        let step = Duration::try_from_secs_f64(fixed.settle.step)?;
        let options = settings.render.render_options(profile.render);
        let (mut assets, objects) = Objects::load(capture, resolver, profile, settings, benchmark)?;
        let output = OffscreenTarget::with_device(&assets.gpu, size, options)?;
        let mut world = None;
        let mut camera = Camera::default();
        WorldScene::enter(
            &mut world,
            &zones,
            row.id,
            &mut assets,
            &mut camera,
            WorldEntry {
                options,
                size,
                preserve_camera: true,
                capture: Some(fixed),
                objects: &objects.items,
            },
        )?;
        let mut world = world.ok_or("no prepared zone")?;
        world.set_capture_debug(settings.debug.wireframe, settings.debug.collision);
        world.set_weapon_effects(settings.weapon_effects);
        if let Some(enabled) = settings.shadows {
            world.set_shadows(enabled);
        }
        let benchmark_characters = if benchmark {
            world.enable_capture_audio(&assets, &row, settings.audio_effects)?;
            let limit = assets
                .profile
                .profile
                .int("entities.draw_max")
                .unwrap_or_default();
            let limit = usize::try_from(limit).ok().filter(|&limit| limit > 0);
            Some(WorldCharacterDraw {
                nearby: objects.character_count(),
                limit: limit.into_iter().chain(settings.character_limit).min(),
                ..WorldCharacterDraw::default()
            })
        } else {
            None
        };
        for _ in 0..capture.settle.frames {
            world.settle_frame(size, &assets, &mut camera, step)?;
        }
        Ok(Self {
            capture,
            benchmark_characters,
            assets,
            objects,
            world,
            camera,
            output,
            size,
            step,
            elapsed: Duration::ZERO,
            first_frame: true,
            sequence_tick: 0,
            reduced_detail: settings.reduced_detail,
            omit: capture.omit.clone(),
        })
    }

    fn render(&mut self, seconds: f64) -> Result<RgbaImage> {
        if let Some(step) = self.objects.sequence_step {
            let target = model::sequence_tick_at(seconds, step)?;
            let effect_step = step as f32;
            let dt = Duration::try_from_secs_f32(effect_step)?;
            while self.sequence_tick.saturating_add(1) < target {
                self.sequence_tick += 1;
                let time = f64::from(self.sequence_tick) * step;
                self.update_camera(time)?;
                self.objects.seek(time)?;
                self.world.settle_with(
                    self.size,
                    &self.assets,
                    &mut self.camera,
                    (dt, Some(effect_step)),
                    &mut self.objects.items,
                )?;
            }
            self.objects.seek(seconds)?;
            let advancing = target > self.sequence_tick;
            self.sequence_tick = target;
            let elapsed = Duration::try_from_secs_f64(f64::from(target) * f64::from(effect_step))?;
            let (dt, effect_step) = if advancing {
                (dt, effect_step)
            } else {
                (Duration::ZERO, 0.0)
            };
            return self.render_frame(elapsed, dt, Some(effect_step));
        }
        let target = Duration::try_from_secs_f64(seconds)?;
        if target.div_duration_f64(self.step).ceil() > f64::from(model::MAX_TICKS) {
            return Err("world sequence exceeds the update limit at this settle.step".into());
        }
        // The first image follows settling by one step. Sequence timestamps then advance
        // from that frame using the same step and a possible final fractional step.
        if self.first_frame && target > Duration::ZERO {
            self.world.settle_with(
                self.size,
                &self.assets,
                &mut self.camera,
                (self.step, None),
                &mut self.objects.items,
            )?;
            self.first_frame = false;
        }
        while target.saturating_sub(self.elapsed) > self.step {
            let time = (self.elapsed + self.step).as_secs_f64();
            self.update_camera(time)?;
            self.objects.seek(time)?;
            self.world.settle_with(
                self.size,
                &self.assets,
                &mut self.camera,
                (self.step, None),
                &mut self.objects.items,
            )?;
            self.elapsed += self.step;
        }
        self.objects.seek(seconds)?;
        let dt = if self.first_frame {
            self.step
        } else {
            target.saturating_sub(self.elapsed)
        };
        self.first_frame = false;
        self.elapsed = target;
        self.render_frame(target, dt, None)
    }

    fn render_frame(
        &mut self,
        target: Duration,
        dt: Duration,
        effect_step: Option<f32>,
    ) -> Result<RgbaImage> {
        self.update_camera(target.as_secs_f64())?;
        let prepared = self.prepare_frame(target, dt, effect_step, None)?;
        self.output.render(CLEAR, |pass| prepared.present(pass))?;
        Ok(self.output.read_back()?)
    }

    fn update_camera(&mut self, seconds: f64) -> Result<()> {
        if !self.capture.camera_path.is_empty() {
            let viewport = self.capture.viewport.ok_or("capture needs a viewport")?;
            let input = self.capture.camera_at(seconds).ok_or("capture needs a camera")?;
            self.world
                .set_capture_camera(cs_engine::capture::world::camera(&input, viewport)?);
        }
        Ok(())
    }

    pub(super) fn gpu(&self) -> &GpuDevice {
        &self.assets.gpu
    }

    pub(super) fn benchmark_frame(
        &mut self,
        elapsed: Duration,
        path_time: Duration,
        timer: &mut FrameTimer,
    ) -> Result<crate::stats::Sample> {
        timer.begin();
        let cpu = CpuTimings::default();
        let span = CpuStage::CameraCrowd.start(Some(&cpu));
        self.update_camera(path_time.as_secs_f64())?;
        drop(span);
        let span = CpuStage::Animation.start(Some(&cpu));
        self.objects.seek(elapsed.as_secs_f64())?;
        let dt = elapsed.saturating_sub(self.elapsed);
        self.elapsed = elapsed;
        drop(span);
        let prepared = self.prepare_frame(
            elapsed,
            dt,
            None,
            Some(BenchFrame {
                timer,
                cpu: &cpu,
                pose: None,
            }),
        )?;
        let render = prepared.stats();
        let span = CpuStage::FrameSubmit.start(Some(&cpu));
        let submission = self
            .output
            .render_timed(CLEAR, |pass| prepared.present(pass), Some(timer))?;
        drop(span);
        let mut timing = timer.finish(submission)?;
        timing.passes.extend(cpu.passes());
        Ok(crate::stats::Sample::timed(&timing, render))
    }

    pub(super) fn gauges(&self) -> crate::stats::Gauges {
        let mut gauges =
            crate::stats::Gauges::read(&self.assets, Some(&self.world), self.objects.character_count());
        gauges.add_character_effects(
            self.objects
                .items
                .iter()
                .map(|object| match &object.preview {
                    Preview::Character(character) => character.live_effect_instances(),
                    Preview::Geometry(_) => 0,
                })
                .sum(),
        );
        gauges
    }

    fn prepare_frame(
        &mut self,
        target: Duration,
        dt: Duration,
        effect_step: Option<f32>,
        bench: Option<BenchFrame<'_>>,
    ) -> Result<PreparedScene> {
        self.world.prepare_with(
            self.size,
            &self.assets,
            &mut self.camera,
            dt,
            WorldFrame {
                objects: &mut self.objects.items,
                fixed: true,
                bench,
                character_draw: self.benchmark_characters,
                reduced_detail: self.reduced_detail,
                elapsed: Some(target),
                effect_step,
                omit: &self.omit,
                ..WorldFrame::default()
            },
        )
    }
}

struct Objects {
    items: Vec<Object>,
    shape_start: Vec<Option<f64>>,
    tick: u32,
    sequence_step: Option<f64>,
}

impl Objects {
    fn load(
        capture: &Capture,
        resolver: Arc<Resolver>,
        profile: RuntimeProfile,
        settings: &Settings,
        benchmark: bool,
    ) -> Result<(Assets, Self)> {
        // Resolve dressing before opening a device so unavailable looks can be reported on any host.
        let objects = capture
            .scene
            .objects
            .iter()
            .filter(|object| object.trigger.is_none())
            .map(|object| Ok((object, looks(object, &resolver, &profile.profile)?)))
            .collect::<Result<Vec<_>>>()?;
        let dressing = objects
            .iter()
            .any(|(object, _)| object.equipped())
            .then(|| Dressing::load(&resolver, &profile))
            .transpose()?;
        let gpu = GpuDevice::headless()?;
        let mut assets = Assets::new(gpu, resolver, profile, &settings.render)?;
        assets.texture_groups = settings.texture_groups;
        let mut items = Vec::new();
        let mut shape_start = Vec::new();
        for (object, parts) in objects {
            let loaded = load_object(
                object,
                &mut assets,
                parts,
                dressing.as_ref(),
                settings.weapon_effects,
                benchmark || capture.kind() == Kind::Sequence,
                benchmark,
            )?;
            shape_start.push(loaded.shape_time);
            items.push(loaded);
        }
        Ok((
            assets,
            Self {
                items,
                shape_start,
                tick: 0,
                sequence_step: capture.sequence.as_ref().map(|sequence| sequence.step),
            },
        ))
    }

    fn character_count(&self) -> usize {
        self.items
            .iter()
            .filter(|object| matches!(object.preview, Preview::Character(_)))
            .count()
    }

    fn tick_at(&self, seconds: f64) -> std::result::Result<u32, String> {
        self.sequence_step
            .map_or_else(|| tick_at(seconds), |step| model::sequence_tick_at(seconds, step))
    }

    fn seek(&mut self, seconds: f64) -> Result<f64> {
        let target = self.tick_at(seconds)?;
        let seconds = self
            .sequence_step
            .map_or(seconds, |step| f64::from(target) * f64::from(step as f32));
        self.seek_tick(target)?;
        for (object, start) in self.items.iter_mut().zip(&self.shape_start) {
            object.shape_time = start.map(|t| t + seconds);
        }
        Ok(seconds)
    }
    fn seek_tick(&mut self, target: u32) -> Result<()> {
        let step = self
            .sequence_step
            .map_or(1.0 / TICKS_PER_SECOND as f32, |step| step as f32);
        for object in &mut self.items {
            if matches!(object.pose, Some(PoseRequest::CapturePlayback))
                && let Preview::Character(character) = &mut object.preview
            {
                for _ in self.tick..target {
                    character.step_capture(step)?;
                }
            }
        }
        self.tick = target;
        Ok(())
    }
}

fn load_object(
    input: &model::Object,
    assets: &mut Assets,
    parts: PartOverrides,
    dressing: Option<&Dressing>,
    trails: bool,
    playback: bool,
    benchmark: bool,
) -> Result<Object> {
    let (id, asset_kind) = object_asset(&assets.resolver, &input.asset)?;
    let preview = if input.equipped() {
        if asset_kind != AssetKind::Character {
            return Err(format!("{id}: equipment requires a character").into());
        }
        let descriptor = Character::read_descriptor(assets, &id)?;
        let animation = AnimationSource::load(&assets.resolver, &assets.profile, &descriptor)?;
        let outfit = dressing
            .ok_or("missing dressing tables")?
            .outfit(input, &descriptor, &animation)?;
        let character = assets.with_texture_quality(assets.texture_groups.characters, |assets| {
            Character::load_outfit(assets, &id, descriptor, animation, outfit)
        })?;
        Preview::Character(Box::new(character))
    } else {
        Preview::load(assets, &id, asset_kind)?
    };
    let mut object: Object = preview.into();
    object.placement = Placement {
        position: input.position.into(),
        heading: input.heading,
        scale: input.scale.map_or(Vec3::ONE, |scale| scale.axes().into()),
    };
    object.time = input.time.map(Duration::try_from_secs_f64).transpose()?;
    if let Preview::Character(character) = &mut object.preview {
        character.trails = trails;
        assets.with_texture_quality(assets.texture_groups.characters, |assets| {
            for (slot, id) in parts {
                character.apply(assets, CharacterAction::Part { slot, id })?;
            }
            if let Equipment::Overrides(equipment) = &input.equipment {
                for (slot, id) in &equipment.parts {
                    character.apply(
                        assets,
                        CharacterAction::Part {
                            slot: slot.clone(),
                            id: Some(id.parse()?),
                        },
                    )?;
                }
                for (slot, &enabled) in &equipment.plugs {
                    character.apply(
                        assets,
                        CharacterAction::Plug {
                            slot: slot.clone(),
                            enabled,
                        },
                    )?;
                }
            }
            assets.textures.finish_pending(LOAD_TIMEOUT)?;
            character.check()?;
            Ok(())
        })?;
        object.pose = Some(
            if input.pose.is_some() || input.clip.is_none() && input.frame.is_none() && input.time.is_none() {
                PoseRequest::Bind
            } else {
                let play = playback.then_some(input.play);
                let seconds = if play.is_some() && !benchmark {
                    0.0
                } else {
                    object.time.unwrap_or_default().as_secs_f32()
                };
                character.capture_pose(input.clip.as_ref(), input.frame, seconds, play)?
            },
        );
    } else {
        if input.clip.is_some()
            || input.pose.is_some()
            || matches!(&input.equipment, Equipment::Overrides(e) if !e.parts.is_empty() || !e.plugs.is_empty())
        {
            return Err(format!("{id}: clip, bind pose and equipment require a character").into());
        }
        if let Some(frame) = input.frame {
            if !matches!(&object.preview, Preview::Geometry(mesh) if mesh.is_shape()) {
                return Err(format!("{id}: frame requires a shape or a character").into());
            }
            object.shape_time = Some(f64::from(frame) / f64::from(TICKS_PER_SECOND));
        }
    }
    Ok(object)
}

fn light(input: &model::Light) -> Result<Light> {
    let kind = match input.kind {
        model::LightKind::Directional => LightKind::Directional {
            direction: input
                .direction
                .ok_or("missing directional light direction")?
                .into(),
        },
        model::LightKind::Point => LightKind::Point {
            position: input.position.ok_or("missing point light position")?.into(),
            range: input.range.ok_or("missing point light range")?,
            attenuation: input.attenuation.ok_or("missing point light attenuation")?,
        },
        model::LightKind::Spot => LightKind::Spot {
            position: input.position.ok_or("missing spot light position")?.into(),
            direction: input.direction.ok_or("missing spot light direction")?.into(),
            range: input.range.ok_or("missing spot light range")?,
            attenuation: input.attenuation.ok_or("missing spot light attenuation")?,
            inner: input.inner.ok_or("missing spot light inner angle")?,
            outer: input.outer.ok_or("missing spot light outer angle")?,
            falloff: input.falloff.ok_or("missing spot light falloff")?,
        },
    };
    Ok(Light {
        kind,
        diffuse: input.diffuse,
        specular: input.specular,
        ambient: input.ambient,
    })
}

fn clear_colour(hex: &str, pipeline: ColourPipeline) -> Result<wgpu::Color> {
    let Some(hex) = hex.strip_prefix('#') else {
        return Err("clear_colour must be #rrggbb".into());
    };
    let colour = u32::from_str_radix(hex, 16)?;
    let channel = |shift: u32| {
        let encoded = f64::from((colour >> shift) & 255) / 255.0;
        match pipeline {
            ColourPipeline::Gamma => encoded,
            ColourPipeline::Linear if encoded <= 0.04045 => encoded / 12.92,
            ColourPipeline::Linear => ((encoded + 0.055) / 1.055).powf(2.4),
        }
    };
    Ok(wgpu::Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    })
}

pub(super) fn side_file(root: &Path, file: &str) -> Result<std::path::PathBuf> {
    let path = root.join(file);
    if !path.canonicalize()?.starts_with(root.canonicalize()?) {
        return Err(format!("recording {file:?} is outside its capture folder").into());
    }
    Ok(path)
}
