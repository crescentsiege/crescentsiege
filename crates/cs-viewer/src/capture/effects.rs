use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use cs_engine::assets::{Assets, LOAD_TIMEOUT, Result, Textures};
use cs_engine::capture::model::{
    self as model, Capture, DEFAULT_SEQUENCE_STEP, MAX_TICKS, Omit, sequence_tick_at,
};
use cs_engine::scene::{LineDrawer, Lines, Object, ObjectDraws, Preview, View, WorldEffects};
use cs_formats::effect::{self, Effect, PartKind};
use cs_formats::mesh::TextureSource;
use cs_formats::shape::ShapeAsset;
use cs_pack_core::AssetKind;
use cs_platform::window::PixelSize;
use cs_render::character::CharacterDrawer;
use cs_render::effects::EffectDraw;
use cs_render::effects::mesh::{EffectMeshAsset, EffectMeshInstance};
use cs_render::material::{Material, MaterialTexture};
use cs_render::mesh::MeshProfileSettings;
use cs_render::passes::{ClassicRenderer, ClassicTarget, PassSettings, ScenePass};
use cs_render::shading::{Camera, Scene};
use cs_render::world::objects::ShapeResources;
use cs_render::{OffscreenTarget, RgbaImage};
use cs_world::effects::billboard::BillboardTuning;
use cs_world::effects::instance::{EffectRuntime, Instance};
use cs_world::effects::mesh_part::{MeshShape, MeshTuning};
use cs_world::effects::part::{EffectFrame, PartFactories};
use cs_world::effects::particle::{self, EmitterShape, ParticleTuning};
use cs_world::effects::{EffectCamera, EffectDetail, EffectSettings, FlatGround, Primitive};
use glam::{Mat3, Vec3};

use super::settings::Settings;

// Each capture starts its own instance serials and random streams.
pub(super) const SEED: u64 = 1;

pub(super) const CAPTURE_GROUND: FlatGround = FlatGround {
    height: 0.0,
    lift: 0.0,
};

pub(super) fn camera(input: &model::Camera, render: Camera) -> EffectCamera {
    let look_at = Vec3::from(input.look_at);
    EffectCamera {
        eye: render.eye,
        look_at,
        direction: (look_at - render.eye).normalize_or_zero(),
        rotation: Mat3::from_mat4(render.view).transpose(),
        near: input.near,
        vertical_fov: input.vertical_fov_deg.to_radians(),
        far: render.far,
        aspect: Some(render.projection.y_axis.y / render.projection.x_axis.x),
    }
}

pub(super) struct Effects {
    instances: Vec<Scheduled>,
    tick: Option<u32>,
    step: f64,
    camera: EffectCamera,
    detail: EffectDetail,
    textures: BTreeMap<String, Textures>,
    shapes: BTreeMap<String, ShapeResources>,
}

struct Scheduled {
    start_tick: u32,
    instance: Instance,
}

impl Effects {
    fn load(
        capture: &Capture,
        assets: &mut Assets,
        camera: EffectCamera,
        detail: EffectDetail,
    ) -> Result<Self> {
        let mut bundles = BTreeMap::<&str, Arc<Effect>>::new();
        let mut frames = BTreeSet::new();
        let mut shapes = BTreeMap::new();
        let mut mesh_parts = BTreeMap::new();
        let mut emitters = BTreeMap::new();
        for object in capture
            .scene
            .objects
            .iter()
            .filter(|object| object.trigger.is_some())
        {
            if bundles.contains_key(object.asset.as_str()) {
                continue;
            }
            let bundle = effect::read(&assets.read(&object.asset, AssetKind::Effect)?)?;
            for part in &bundle.parts {
                frames.extend(part.common.frames.iter().flatten().cloned());
                match &part.kind {
                    PartKind::Mesh(mesh) if !shapes.contains_key(&mesh.shape) => {
                        let id = &mesh.shape;
                        let shape = ShapeAsset::from_slice(&assets.read(id, AssetKind::Mesh)?)?;
                        for material in shape.mesh_asset().materials() {
                            match &material.texture {
                                TextureSource::None => {}
                                TextureSource::Single(id) => {
                                    frames.insert(id.clone());
                                }
                                TextureSource::Frames { frames: ids, .. } => {
                                    frames.extend(ids.iter().flatten().cloned());
                                }
                            }
                        }
                        mesh_parts.insert(id.clone(), Arc::new(MeshShape::new(&shape)));
                        let mesh = assets.mesh(id.parse()?)?;
                        shapes.insert(
                            id.clone(),
                            ShapeResources::new(shape, mesh, &mut assets.textures)?,
                        );
                    }
                    PartKind::Particle(particle) => {
                        if let Some(id) = &particle.emitter_shape
                            && !emitters.contains_key(id)
                        {
                            let shape = ShapeAsset::from_slice(&assets.read(id, AssetKind::Mesh)?)?;
                            emitters.insert(id.clone(), Arc::new(EmitterShape::new(Arc::new(shape))));
                        }
                    }
                    _ => {}
                }
            }
            bundles.insert(&object.asset, Arc::new(bundle));
        }
        let textures = frames
            .into_iter()
            .map(|id| {
                let mut material = Material::default();
                material.texture = TextureSource::Single(id.clone());
                Ok((id, Textures::load(&material, assets)?))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        assets.textures.finish_pending(LOAD_TIMEOUT)?;
        for texture in textures.values() {
            texture.check()?;
        }
        let profile = &assets.profile.profile;
        let factories = PartFactories {
            particle: particle::factory(ParticleTuning::from_profile(profile)?, move |id| {
                emitters.get(id).cloned()
            }),
            billboard: BillboardTuning::from_profile(profile).factory(),
            mesh_part: MeshTuning::from_profile(profile).factory(move |id| mesh_parts.get(id).cloned()),
        };
        let mut runtime = EffectRuntime::<()>::from_profile(SEED, profile)?.with_factories(factories);
        let step = capture
            .sequence
            .as_ref()
            .map_or(DEFAULT_SEQUENCE_STEP, |sequence| sequence.step);
        let mut instances = Vec::new();
        for object in &capture.scene.objects {
            let Some(trigger) = object.trigger else { continue };
            let bundle = bundles
                .get(object.asset.as_str())
                .ok_or("missing loaded effect bundle")?;
            let mut instance = runtime.create_persistent(Arc::clone(bundle))?;
            instance.placement.position = object.position.into();
            instance
                .placement
                .set_direction(Mat3::from_rotation_y(object.heading) * instance.placement.forward());
            if let Some(scale) = object.scale {
                let [x, y, z] = scale.axes();
                if x != y || x != z {
                    return Err("effect scale must be uniform".into());
                }
                instance.placement.plug_scale = x;
                instance.placement.target_scale = x;
            }
            instances.push(Scheduled {
                start_tick: trigger_tick(trigger, step)?,
                instance,
            });
        }
        Ok(Self {
            instances,
            tick: None,
            step,
            camera,
            detail,
            textures,
            shapes,
        })
    }

    pub(super) fn seek(&mut self, seconds: f64) -> Result<()> {
        let target = sequence_tick_at(seconds, self.step)?;
        let frame = EffectFrame {
            camera: &self.camera,
            ground: &CAPTURE_GROUND,
            detail: self.detail,
        };
        for tick in self.tick.map_or(0, |tick| tick + 1)..=target {
            for Scheduled { start_tick, instance } in &mut self.instances {
                match tick.cmp(start_tick) {
                    std::cmp::Ordering::Less => {}
                    std::cmp::Ordering::Equal => instance.start(),
                    std::cmp::Ordering::Greater => instance.update(self.step as f32, frame, 0.0),
                }
            }
        }
        self.tick = Some(target);
        Ok(())
    }

    fn primitives(&self) -> Vec<Primitive> {
        let frame = EffectFrame {
            camera: &self.camera,
            ground: &CAPTURE_GROUND,
            detail: self.detail,
        };
        let mut primitives = Vec::new();
        for scheduled in &self.instances {
            scheduled.instance.draw(frame, &mut primitives);
        }
        primitives
    }
}

fn trigger_tick(trigger: f64, step: f64) -> Result<u32> {
    let nearest = sequence_tick_at(trigger, step)?;
    let boundary = f64::from(nearest) * step;
    let tick = nearest + u32::from(trigger > boundary + super::timing::time_rounding(boundary, trigger));
    if tick > MAX_TICKS {
        return Err("effect trigger exceeds the sequence update limit".into());
    }
    Ok(tick)
}

/// Compose explicit effect objects with the normal preview object draws in the classic passes.
pub(super) struct EffectScene {
    pub effects: Effects,
    target: ClassicTarget,
    output: OffscreenTarget,
    classic: ClassicRenderer,
    characters: CharacterDrawer,
    lines: LineDrawer,
    size: PixelSize,
    meshes: Vec<EffectMeshInstance>,
    passes: PassSettings,
    attached: Option<WorldEffects>,
    omit_particles: bool,
}

impl EffectScene {
    pub(super) fn new(
        capture: &Capture,
        assets: &mut Assets,
        objects: &mut [Object],
        equipped_effects: bool,
        settings: &Settings,
        size: PixelSize,
        camera: EffectCamera,
    ) -> Result<Self> {
        let effects = Effects::load(capture, assets, camera, settings.effect_detail)?;
        let attached = if equipped_effects {
            let mut effects = WorldEffects::load(assets, BTreeMap::new(), SEED, objects, false)?;
            effects.settings.weapon_effects = settings.weapon_effects;
            effects.settings.detail = settings.effect_detail;
            for object in objects {
                if let Preview::Character(character) = &mut object.preview
                    && character.outfit_effects().is_some()
                {
                    character.attach_world_effect(&mut effects)?;
                }
            }
            Some(effects)
        } else {
            None
        };
        let profile = &assets.profile.profile;
        let mut effect_settings = EffectSettings::for_profile(profile);
        if let Some(limit) = settings.effect_primitive_limit {
            effect_settings.primitive_limit = limit;
        }
        let options = settings.render.render_options(assets.profile.render);
        let gpu = &assets.gpu;
        let classic = ClassicRenderer::with_vertex_layout(gpu, options, CharacterDrawer::VERTEX_LAYOUT)?;
        Ok(Self {
            effects,
            target: classic.create_target(size)?,
            classic,
            output: OffscreenTarget::with_device(gpu, size, options)?,
            characters: CharacterDrawer::new(gpu)?,
            lines: LineDrawer::new(gpu, options),
            size,
            meshes: Vec::new(),
            passes: PassSettings::from_profile_with_effects(profile, effect_settings)?,
            attached,
            omit_particles: capture.omit.contains(&Omit::EffectParticles),
        })
    }

    pub(super) fn step_attachments(&mut self, objects: &mut [Object]) -> Result<()> {
        let Some(effects) = &mut self.attached else {
            return Ok(());
        };
        let settings = effects.settings;
        let frame = EffectFrame {
            camera: &self.effects.camera,
            ground: &CAPTURE_GROUND,
            detail: settings.detail,
        };
        for object in objects {
            if let Preview::Character(character) = &mut object.preview {
                character.sample_capture_effect_pose(object.pose, object.placement)?;
                character.advance_effects(self.effects.step as f32, frame);
            }
        }
        Ok(())
    }

    pub(super) fn has_attachments(&self) -> bool {
        self.attached.is_some()
    }

    pub(super) fn render(
        &mut self,
        assets: &Assets,
        objects: &mut [Object],
        view: &View,
    ) -> Result<RgbaImage> {
        let profile = &assets.profile.profile;
        let mut view = view.clone();
        view.camera = view
            .camera
            .with_pixel_center_offset(self.size, cs_render::settings::pixel_center_offset(profile));
        let gpu = &assets.gpu;
        let limit = gpu.device().limits().max_buffer_size;
        let mut lines = Lines::new(view.clip(), limit);
        let mut grid = Lines::new(view.clip(), limit);
        if view.debug.grid {
            grid.grid(20);
        }
        let draws = ObjectDraws::prepare(assets, &self.characters, objects, &view, &mut lines, None)?;
        let scene = Scene {
            camera: view.camera,
            ambient: view.ambient,
            fog: view.fog,
            lighting: assets.profile.lighting,
        };
        let mut frame =
            self.classic
                .begin_frame_with_lights(scene, assets.profile.material, self.passes, &view.lights);
        draws.submit(&mut frame, &view)?;

        let mut primitives = self.effects.primitives();
        if self.omit_particles {
            primitives.retain(|primitive| !primitive.is_particle());
        }
        let mesh_count = primitives
            .iter()
            .filter(|primitive| matches!(primitive, Primitive::MeshPart { .. }))
            .count();
        if self.meshes.len() < mesh_count {
            self.meshes.resize_with(mesh_count, EffectMeshInstance::default);
        }
        let mut meshes = self.meshes.iter_mut();
        let mesh_settings = MeshProfileSettings::from_profile(profile);
        let mut resolve_texture = |id: &str| -> Option<MaterialTexture> {
            self.effects
                .textures
                .get_mut(id)?
                .views(Duration::ZERO, true)
                .first
        };
        let mut effects = EffectDraw;
        for primitive in &primitives {
            if let Primitive::MeshPart { shape, .. } = primitive {
                let slot = meshes.next().ok_or("missing effect mesh slot")?;
                let shape = self
                    .effects
                    .shapes
                    .get(shape.as_ref())
                    .ok_or("missing effect mesh shape")?;
                if let Some(mesh) = slot.prepare(gpu, mesh_settings, primitive, EffectMeshAsset::Shape(shape))
                {
                    effects.draw_mesh(&mut frame, mesh, &mut resolve_texture)?;
                }
            } else {
                effects.draw(
                    &mut frame,
                    std::slice::from_ref(primitive),
                    &mut resolve_texture,
                    |_| None,
                )?;
            }
        }

        if let Some(effects) = &mut self.attached {
            let settings = effects.settings;
            let effect_frame = EffectFrame {
                camera: &self.effects.camera,
                ground: &CAPTURE_GROUND,
                detail: settings.detail,
            };
            let primitives = effects.character_primitives();
            primitives.clear();
            for object in objects {
                if let Preview::Character(character) = &object.preview {
                    character.draw_effects(effect_frame, settings, primitives);
                }
            }
            effects
                .prepare_characters(gpu, self.omit_particles)
                .submit_other(&mut frame)?;
        }

        let grid = grid.upload(gpu);
        let lines = lines.upload(gpu);
        let prepared = self
            .target
            .prepare(frame, view.clear, |stage, pass| match stage {
                ScenePass::Shapes => self.lines.draw(pass, &grid),
                ScenePass::WorldUi => self.lines.draw(pass, &lines),
                _ => {}
            })?;
        self.output.render(view.clear, |pass| prepared.present(pass))?;
        Ok(self.output.read_back()?)
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::effect::{EffectPart, GroundPart, PartCommon};
    use cs_formats::mesh::BlendFactor;

    use super::*;

    #[test]
    fn t_fxr_13_effect_capture_rounds_frames_and_uses_only_part_ground_lift() {
        let step = 0.05;
        let mut runtime = EffectRuntime::<()>::new(SEED);
        let instance = runtime
            .create_persistent(Arc::new(Effect {
                life: 0.2,
                speed: 0.0,
                shake_delay: 0.0,
                forward: 1,
                flags: 0,
                parts: vec![EffectPart {
                    common: PartCommon {
                        state: 0,
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::Zero,
                        start_time: 0.1,
                        life: 0.0,
                        fade_in: 0.0,
                        fade_out: 0.0,
                        show_time: 0.0,
                        hide_time: 0.0,
                        offset: [0.0, 2.0, 0.0],
                        velocity: [30.0, 0.0, 0.0],
                        acceleration: [0.0; 3],
                        spin: [0.0; 3],
                        frame_rate: 0.0,
                        frame_flags: 0,
                        frames: vec![None],
                    },
                    kind: PartKind::Ground(GroundPart {
                        size: [1.0; 2],
                        grow: [0.0; 2],
                        lift: 0.25,
                        flags: 0,
                    }),
                }],
            }))
            .unwrap();
        let mut effects = Effects {
            instances: vec![Scheduled {
                start_tick: trigger_tick(0.06, step).unwrap(),
                instance,
            }],
            tick: None,
            step,
            camera: EffectCamera {
                eye: Vec3::Y,
                look_at: Vec3::ZERO,
                direction: Vec3::NEG_Y,
                rotation: Mat3::IDENTITY,
                near: 0.25,
                vertical_fov: 1.0,
                far: f32::INFINITY,
                aspect: None,
            },
            detail: EffectDetail::Full,
            textures: BTreeMap::new(),
            shapes: BTreeMap::new(),
        };

        effects.seek(0.11).unwrap(); // Tick 2 is the first tick at or after the trigger.
        assert_eq!(effects.instances[0].instance.clock(), 0.0);
        effects.seek(0.14).unwrap(); // Tick 3, still below part start_time.
        assert_eq!(effects.instances[0].instance.clock(), 0.05);
        assert!(effects.primitives().is_empty());
        effects.seek(0.19).unwrap(); // Tick 4, exactly at part start_time.
        let primitives = effects.primitives();
        let [Primitive::GroundFan { vertices, .. }] = primitives.as_slice() else {
            panic!("expected a ground fan");
        };
        assert_eq!(vertices[0].position, Vec3::new(1.5, 0.25, 0.0));
        effects.seek(0.19).unwrap();
        assert_eq!(effects.instances[0].instance.clock(), 0.1);
        effects.seek(0.30).unwrap(); // Tick 6, exactly at the bundle lifetime.
        assert_eq!(effects.primitives().len(), 1);
        effects.seek(0.35).unwrap(); // Tick 7, past the bundle lifetime.
        assert!(effects.primitives().is_empty());
    }
}
