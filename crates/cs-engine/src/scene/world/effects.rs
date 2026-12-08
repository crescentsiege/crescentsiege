//! Zone-owned effects and GPU resources shared by the world's persistent instances.

#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use cs_formats::{
    effect::{self, Effect, EffectPlug, EffectPlugEntry, Glow, PartKind, PlugShow},
    mesh::TextureSource,
    shape::ShapeAsset,
    table::{Nullable, Str},
};
use cs_pack_core::AssetKind;
use cs_render::{
    GpuDevice, RenderError,
    effects::{
        EffectDraw,
        mesh::{EffectMeshAsset, EffectMeshInstance, PreparedEffectMesh},
    },
    mesh::{MeshHandle, MeshProfileSettings},
    passes::ClassicFrame,
    world::objects::{ShapeResources, ZoneObjects},
};
use cs_world::effects::{
    EffectCamera, EffectSettings, Primitive,
    attach::EffectPlugInstance,
    billboard::BillboardTuning,
    glow::{GlowInstance, GlowMesh, WeaponVisuals},
    hit::{EffectWorld, ProjectileSettings},
    instance::{EffectRuntime, Instance, InstanceLife, Placement},
    mesh_part::{MeshShape, MeshTuning},
    motion::MotionSettings,
    part::{EffectFrame, PartFactories},
    particle::{self, EmitterShape, ParticleTuning},
    request::{EffectHandle, EffectRequest, ProjectileHit, RequestState, RequestTuning, StartedEffect},
    table::{EffectAsset, EffectLibrary},
};
use cs_world::{
    items::outfit::OutfitEffectPlug,
    zone::{ObjectEffectStart, PlacedObjects},
};

use super::resources::Images;
use crate::capture::model::Omit;
use crate::{
    assets::{Assets, ReleaseProfile, Result, SharedRelease},
    scene::draw::{Object, Preview},
};

/// Resources and live effect instances for a world or a standalone scene.
#[derive(Debug)]
pub struct WorldEffects {
    runtime: EffectRuntime<()>,
    gameplay: EffectRuntime<RequestState>,
    gameplay_motion: MotionSettings,
    gameplay_projectiles: ProjectileSettings,
    pub(in crate::scene) pending_gameplay_effects: Vec<EffectRequest>,
    bundles: BTreeMap<String, Arc<Effect>>,
    objects: BTreeMap<usize, ObjectEffect>,
    drawable: Vec<bool>,
    look_plugs: BTreeMap<String, Arc<EffectPlug>>,
    outfit_plugs: BTreeMap<String, Arc<EffectPlug>>,
    plug_effect_bundles: BTreeMap<NonZeroU32, Option<String>>,
    glows: BTreeMap<NonZeroU32, Arc<Glow>>,
    glow_meshes: BTreeMap<String, MeshHandle>,
    mesh_parts: ShapeMap<MeshShape>,
    emitters: ShapeMap<EmitterShape>,
    images: Images,
    shapes: BTreeMap<String, ShapeResources>,
    pub settings: EffectSettings,
    mesh_settings: MeshProfileSettings,
    pub(in crate::scene) owner: Arc<()>,
    character_batch: EffectBatch,
    status_effects: BTreeMap<(u32, u64, Option<u32>), StatusAttachment>,
    status_assets: BTreeMap<u32, Option<String>>,
    status_frame: u64,
    library: LibraryCache,
}

/// The effect table and the assets it has parsed (FXR-100), read on first use and kept for the scene's life. The
/// scene's release ([`Assets::resolver`]) is fixed while it lives: the client's developer folder reload drops the
/// scenes and their [`Assets`] and builds new ones, which drops this cache with them.
#[derive(Debug, Default)]
struct LibraryCache {
    library: Option<EffectLibrary<'static>>,
    /// Every asset the library read, in order, for the tests of FXR-100.
    #[cfg(test)]
    reads: Arc<Mutex<Vec<String>>>,
}

impl LibraryCache {
    fn get(&mut self, assets: &Assets) -> Result<&mut EffectLibrary<'static>> {
        if self.library.is_none() {
            let source = SharedRelease(Arc::clone(&assets.resolver));
            #[cfg(test)]
            let source = tests::CountingSource {
                source,
                reads: Arc::clone(&self.reads),
            };
            self.library = Some(EffectLibrary::load_owned(
                assets.profile.profile.tables(),
                source,
            )?);
        }
        Ok(self.library.as_mut().ok_or("effect library is unavailable")?)
    }
}

#[derive(Debug)]
struct StatusAttachment {
    effect: u32,
    instance: Instance,
    seen: u64,
    visible: bool,
}

#[derive(Debug)]
struct ObjectEffect {
    instance: Instance,
    batch: EffectBatch,
}

/// Shapes the part factories resolve by asset ID. Shared with the factories so that effects loaded after the
/// scene (a character added later) can register their shapes.
type ShapeMap<T> = Arc<Mutex<BTreeMap<String, Arc<T>>>>;

impl WorldEffects {
    pub fn counts(&self) -> (usize, u64) {
        let live = self
            .runtime
            .requests()
            .iter()
            .chain(self.objects.values().map(|object| &object.instance))
            .chain(self.status_effects.values().map(|effect| &effect.instance))
            .filter(|instance| instance.life() != InstanceLife::Dead)
            .count();
        (live, self.runtime.refused_requests())
    }

    pub fn load(
        assets: &mut Assets,
        bundles: BTreeMap<String, Arc<Effect>>,
        seed: u64,
        objects: &[Object],
        world_looks: bool,
    ) -> Result<Self> {
        let look_plugs = if world_looks {
            load_look_plugs(assets)?
        } else {
            BTreeMap::new()
        };
        let mesh_parts = ShapeMap::<MeshShape>::default();
        let emitters = ShapeMap::<EmitterShape>::default();
        let profile = &assets.profile.profile;
        let factories = || -> Result<PartFactories> {
            let (mesh_parts, emitters) = (Arc::clone(&mesh_parts), Arc::clone(&emitters));
            Ok(PartFactories {
                particle: particle::factory(ParticleTuning::from_profile(profile)?, move |id| {
                    lock(&emitters).get(id).cloned()
                }),
                billboard: BillboardTuning::from_profile(profile).factory(),
                mesh_part: MeshTuning::from_profile(profile)
                    .factory(move |id| lock(&mesh_parts).get(id).cloned()),
            })
        };
        let mut effects = Self {
            runtime: EffectRuntime::from_profile(seed, profile)?.with_factories(factories()?),
            gameplay: EffectRuntime::from_profile(seed, profile)?.with_factories(factories()?),
            gameplay_motion: MotionSettings::from_profile(profile),
            pending_gameplay_effects: Vec::new(),
            gameplay_projectiles: ProjectileSettings::from_profile(profile),
            bundles: BTreeMap::new(),
            look_plugs,
            outfit_plugs: BTreeMap::new(),
            plug_effect_bundles: BTreeMap::new(),
            glows: BTreeMap::new(),
            glow_meshes: BTreeMap::new(),
            mesh_parts,
            emitters,
            images: Images::default(),
            shapes: BTreeMap::new(),
            settings: EffectSettings::for_profile(profile),
            mesh_settings: MeshProfileSettings::from_profile(profile),
            objects: BTreeMap::new(),
            drawable: Vec::new(),
            owner: Arc::new(()),
            character_batch: EffectBatch::default(),
            status_effects: BTreeMap::new(),
            status_assets: BTreeMap::new(),
            status_frame: 0,
            library: LibraryCache::default(),
        };
        effects.add(assets, bundles, objects)?;
        Ok(effects)
    }

    /// Loads the effect plugs, weapon glows and bundles of characters placed after the scene was loaded (for
    /// example the GST-120 create preview), so that [crate::scene::Character::attach_world_effect] finds them.
    /// Resources already loaded are kept; running instances are not restarted.
    pub fn add_characters(&mut self, assets: &mut Assets, objects: &[Object]) -> Result<()> {
        self.add(assets, BTreeMap::new(), objects)
    }

    /// Loads the bundles' parts' textures and meshes. While loads stream ([`Assets::with_streamed_loads`]: the
    /// loading screen and play) it waits for none of them (ENG-070, ENG-071): an effect first used in play
    /// starts at once, its textures show TEX-014's placeholder and its meshes draw nothing until the host's
    /// per-frame uploads make them resident (ENG-053's default readiness); one that fails keeps its stand-in.
    fn add(
        &mut self,
        assets: &mut Assets,
        mut bundles: BTreeMap<String, Arc<Effect>>,
        objects: &[Object],
    ) -> Result<()> {
        let characters = objects.iter().filter_map(|object| match &object.preview {
            Preview::Character(character) => Some(character.as_ref()),
            Preview::Geometry(_) => None,
        });
        let mut plug_effect_bundles = BTreeMap::new();
        for character in characters {
            for plug in character.outfit_effects().into_iter().flatten() {
                if !self.outfit_plugs.contains_key(&plug.asset) {
                    let bytes = assets.read(&plug.asset, AssetKind::Effect)?;
                    self.outfit_plugs.insert(
                        plug.asset.clone(),
                        Arc::new(effect::plug::parse(&plug.asset, &bytes)?),
                    );
                }
            }
            for (id, _, _) in character.plug_effects() {
                if !self.plug_effect_bundles.contains_key(&id)
                    && let std::collections::btree_map::Entry::Vacant(entry) = plug_effect_bundles.entry(id)
                {
                    let library = self.library.get(assets)?;
                    let name = library
                        .table()
                        .get(id.get())
                        .and_then(|row| row.effect)
                        .map(str::to_owned);
                    let bundle = match (name, library.row_asset(id.get())?) {
                        (Some(name), Some(EffectAsset::Bundle(bundle))) => {
                            bundles.insert(name.clone(), bundle);
                            Some(name)
                        }
                        _ => None,
                    };
                    entry.insert(bundle);
                }
            }
            for (visuals, mesh) in character.glow_specs() {
                if let Some(mesh) = mesh
                    && !self.glow_meshes.contains_key(mesh.asset.as_ref())
                {
                    self.glow_meshes
                        .insert(mesh.asset.to_string(), assets.load_mesh(mesh.asset.parse()?)?);
                }
                if let Some(id) = visuals.glow_effect
                    && let std::collections::btree_map::Entry::Vacant(entry) = self.glows.entry(id)
                {
                    let library = self.library.get(assets)?;
                    if let Some(glow) = visuals.load_glow(library)? {
                        entry.insert(glow);
                    }
                }
            }
        }
        let ids = self
            .look_plugs
            .values()
            .chain(self.outfit_plugs.values())
            .flat_map(|plug| plug.entry.iter().map(|entry| entry.effect.as_str()))
            .chain(self.glows.values().flat_map(|glow| {
                std::iter::once(glow.effect.as_str())
                    .chain(glow.tail.effect.as_deref().filter(|_| glow.tail.count > 0))
            }));
        for id in ids {
            if !self.bundles.contains_key(id) && !bundles.contains_key(id) {
                let bytes = assets.read(id, AssetKind::Effect)?;
                bundles.insert(id.to_owned(), Arc::new(effect::read(&bytes)?));
            }
        }
        bundles.retain(|id, _| !self.bundles.contains_key(id));
        let mut mesh_parts = lock(&self.mesh_parts);
        let mut emitters = lock(&self.emitters);
        for part in bundles.values().flat_map(|bundle| &bundle.parts) {
            for id in part.common.frames.iter().flatten() {
                self.images.request_effect_frame(assets, id)?;
            }
            match &part.kind {
                PartKind::Mesh(mesh) if !mesh_parts.contains_key(&mesh.shape) => {
                    let id = &mesh.shape;
                    let shape = ShapeAsset::from_slice(&assets.read(id, AssetKind::Mesh)?)?;
                    for material in shape.mesh_asset().materials() {
                        match &material.texture {
                            TextureSource::None => {}
                            TextureSource::Single(id) => self.images.request_effect_frame(assets, id)?,
                            TextureSource::Frames { frames, .. } => {
                                for id in frames.iter().flatten() {
                                    self.images.request_effect_frame(assets, id)?;
                                }
                            }
                        }
                    }
                    mesh_parts.insert(id.clone(), Arc::new(MeshShape::new(&shape)));
                    // ENG-071: in play the part draws nothing until its mesh is resident (ENG-056 once failed).
                    let mesh = assets.load_mesh(id.parse()?)?;
                    self.shapes.insert(
                        id.clone(),
                        ShapeResources::new(shape, mesh, &mut assets.textures)?,
                    );
                }
                PartKind::Particle(particle) => {
                    if let Some(id) = &particle.emitter_shape
                        && !emitters.contains_key(id)
                    {
                        let shape = Arc::new(ShapeAsset::from_slice(&assets.read(id, AssetKind::Mesh)?)?);
                        emitters.insert(id.clone(), Arc::new(EmitterShape::new(shape)));
                    }
                }
                _ => {}
            }
        }
        drop((mesh_parts, emitters));
        if !bundles.is_empty() {
            assets.finish_textures()?;
            self.images.report_stand_ins();
        }
        self.bundles.extend(bundles);
        self.plug_effect_bundles.extend(plug_effect_bundles);
        Ok(())
    }

    /// Every asset the effect library has read, in order.
    #[cfg(test)]
    pub(in crate::scene) fn library_reads(&self) -> Vec<String> {
        lock(&self.library.reads).clone()
    }

    /// Returns motion-bound requests collected while presenting entity impacts.
    pub fn take_pending_gameplay_effects(&mut self) -> Vec<EffectRequest> {
        std::mem::take(&mut self.pending_gameplay_effects)
    }

    /// Resolves the same table row and factories used by the other world effects.
    pub fn start_gameplay_effect(
        &mut self,
        assets: &mut Assets,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        mut request: EffectRequest,
        tuning: RequestTuning,
    ) -> Result<StartedEffect> {
        request.motion = request.motion.resolve(&assets.profile.profile, request.effect_id);
        let library = self.library.get(assets)?;
        if let Some(name) = library
            .table()
            .get(request.effect_id)
            .and_then(|row| row.effect)
            .map(str::to_owned)
            && !self.bundles.contains_key(&name)
            && let Some(EffectAsset::Bundle(bundle)) = library.row_asset(request.effect_id)?
        {
            self.add(assets, BTreeMap::from([(name.to_owned(), bundle)]), &[])?;
        }
        Ok(self.gameplay.start_tuned_effect(
            self.library.get(assets)?,
            request,
            world,
            camera,
            self.gameplay_motion,
            tuning,
        )?)
    }

    pub fn gameplay_effect_asset(&mut self, assets: &Assets, id: u32) -> Option<&Effect> {
        let library = self.library.get(assets).ok()?;
        self.bundles
            .get(library.table().get(id)?.effect?)
            .map(Arc::as_ref)
    }

    pub fn stop_gameplay_effect(&mut self, handle: EffectHandle) {
        self.gameplay.stop_effect(handle);
    }

    pub fn retime_gameplay_effect(&mut self, handle: EffectHandle, landing: f32) {
        self.gameplay.retime_effect(handle, landing);
    }

    pub fn gameplay_effect_is_live(&mut self, handle: EffectHandle) -> bool {
        self.gameplay.effect_is_live(handle)
    }

    pub fn advance_gameplay_effects(
        &mut self,
        dt: f32,
        world: &dyn EffectWorld,
        frame: EffectFrame<'_>,
        emit_hit: impl FnMut(ProjectileHit),
    ) {
        self.gameplay.update_effects(
            dt,
            frame,
            world,
            self.gameplay_motion,
            self.gameplay_projectiles,
            emit_hit,
        );
    }

    /// Stages the profile effect used for a ground marker, when a bundle is configured.
    pub fn load_ground_marker(&mut self, assets: &mut Assets, id: u32) -> Result<Option<String>> {
        self.load_point_effect(assets, id)
    }

    /// Stages an effect bundle used by a world-space presentation event.
    pub fn load_point_effect(&mut self, assets: &mut Assets, id: u32) -> Result<Option<String>> {
        let library = self.library.get(assets)?;
        let Some(name) = library
            .table()
            .get(id)
            .and_then(|row| row.effect)
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        let Some(EffectAsset::Bundle(bundle)) = library.row_asset(id)? else {
            return Ok(None);
        };
        self.add(assets, BTreeMap::from([(name.clone(), bundle)]), &[])?;
        Ok(Some(name))
    }

    pub fn place_ground_marker(&mut self, asset: &str, position: glam::Vec3) -> Result<u64> {
        self.place_point_effect(asset, position)
    }

    pub fn place_point_effect(&mut self, asset: &str, position: glam::Vec3) -> Result<u64> {
        self.place_scaled_point_effect(asset, position, 1.0)
    }

    pub fn place_scaled_point_effect(
        &mut self,
        asset: &str,
        position: glam::Vec3,
        scale: f32,
    ) -> Result<u64> {
        self.place_point_effect_with(asset, |placement| {
            placement.position = position;
            placement.target_scale = scale;
            placement.plug_scale = scale;
        })
    }

    pub fn place_point_effect_with(
        &mut self,
        asset: &str,
        place: impl FnOnce(&mut Placement),
    ) -> Result<u64> {
        let bundle = self.bundles.get(asset).ok_or("missing point effect bundle")?;
        let instance = self.runtime.spawn_request(Arc::clone(bundle), (), place)?;
        Ok(instance.serial())
    }

    /// Moves a live presentation effect with its subject. Expired requests return false.
    pub fn move_point_effect(&mut self, serial: u64, position: Option<glam::Vec3>) -> bool {
        self.move_point_effect_with(serial, |placement| {
            if let Some(position) = position {
                placement.position = position;
            }
        })
    }

    /// Updates a live presentation effect without resetting its elapsed time.
    pub fn move_point_effect_with(&mut self, serial: u64, place: impl FnOnce(&mut Placement)) -> bool {
        let Some(instance) = self
            .runtime
            .request_mut(serial)
            .filter(|instance| instance.life() != InstanceLife::Dead)
        else {
            return false;
        };
        place(&mut instance.placement);
        true
    }

    /// Stops emission and lets the remaining parts finish.
    pub fn stop_point_effect(&mut self, serial: u64) {
        if let Some(instance) = self.runtime.request_mut(serial)
            && instance.life() == InstanceLife::Live
        {
            instance.stop(false);
        }
    }

    pub fn clear_ground_marker(&mut self, serial: u64) {
        if let Some(instance) = self.runtime.request_mut(serial) {
            instance.stop(true);
        }
    }

    pub(super) fn start_objects<'a>(
        &mut self,
        starts: impl Iterator<Item = ObjectEffectStart<'a>>,
    ) -> Result<()> {
        for start in starts {
            let bundle = self
                .bundles
                .get(start.effect)
                .ok_or("missing loaded object effect")?;
            let mut instance = self.runtime.create_persistent(Arc::clone(bundle))?;
            instance.placement.position = start.position;
            instance.placement.plug_scale = start.scale;
            instance.placement.target_scale = start.scale;
            instance
                .placement
                .set_direction(start.direction(instance.placement.forward()));
            instance.start();
            if self.drawable.len() <= start.object {
                self.drawable.resize(start.object + 1, false);
            }
            self.objects.insert(
                start.object,
                ObjectEffect {
                    instance,
                    batch: EffectBatch::default(),
                },
            );
        }
        Ok(())
    }

    pub(in crate::scene) fn attach_character(
        &mut self,
        id: &str,
        outfit: Option<&[OutfitEffectPlug]>,
    ) -> Result<Vec<EffectPlugInstance>> {
        let mut attach = |plug: &EffectPlug, gated| {
            Ok(EffectPlugInstance::new(&mut self.runtime, plug, gated, |id| {
                self.bundles.get(id).cloned()
            })?)
        };
        match outfit {
            Some(plugs) => plugs
                .iter()
                .map(|plug| {
                    let asset = self
                        .outfit_plugs
                        .get(&plug.asset)
                        .ok_or("missing loaded outfit effect plug")?;
                    attach(asset, plug.gated)
                })
                .collect(),
            None => self
                .look_plugs
                .get(id)
                .map(|plug| attach(plug, false))
                .into_iter()
                .collect(),
        }
    }

    pub(in crate::scene) fn attach_plug_effect(
        &mut self,
        id: NonZeroU32,
        joint: u16,
        offset: [f32; 3],
    ) -> Result<Option<EffectPlugInstance>> {
        let Some(effect) = self.plug_effect_bundles.get(&id).and_then(Option::as_ref) else {
            return Ok(None);
        };
        let plug = EffectPlug {
            entry: vec![EffectPlugEntry {
                effect: effect.clone(),
                joint,
                offset,
                direction: [0.0, 0.0, 1.0],
                scale: 1.0,
                show: PlugShow::Always,
                period: 6.0,
            }],
        };
        Ok(Some(EffectPlugInstance::new(
            &mut self.runtime,
            &plug,
            false,
            |id| self.bundles.get(id).cloned(),
        )?))
    }

    pub(in crate::scene) fn attach_glow(
        &mut self,
        visuals: WeaponVisuals,
        mesh: Option<&GlowMesh>,
    ) -> Result<(Option<GlowInstance>, Option<[u8; 4]>)> {
        let glow = visuals
            .glow_effect
            .and_then(|id| self.glows.get(&id))
            .ok_or("missing loaded weapon glow")?;
        let colour = visuals.trail_colour(Some(glow), None);
        let instance = mesh
            .map(|mesh| {
                GlowInstance::new(&mut self.runtime, glow.clone(), mesh.clone(), |id| {
                    self.bundles.get(id).cloned()
                })
            })
            .transpose()?;
        Ok((instance, colour))
    }

    pub(in crate::scene) fn begin_status_frame(&mut self) {
        self.status_frame = self.status_frame.wrapping_add(1);
    }

    pub(in crate::scene) fn status_attachment(
        &mut self,
        assets: &mut Assets,
        key: (u32, u64, Option<u32>),
        effect: u32,
        position: glam::Vec3,
        heading: f32,
        visible: bool,
    ) -> Result<()> {
        if !self
            .status_effects
            .get(&key)
            .is_some_and(|attached| attached.effect == effect)
        {
            let asset = if let Some(cached) = self.status_assets.get(&effect) {
                cached.clone()
            } else {
                let asset = self.load_point_effect(assets, effect)?;
                self.status_assets.insert(effect, asset.clone());
                asset
            };
            let Some(asset) = asset.and_then(|asset| self.bundles.get(&asset)) else {
                return Ok(());
            };
            let mut instance = self.runtime.create_persistent(Arc::clone(asset))?;
            instance.start();
            self.status_effects.insert(
                key,
                StatusAttachment {
                    effect,
                    instance,
                    seen: self.status_frame,
                    visible,
                },
            );
        }
        if let Some(attached) = self.status_effects.get_mut(&key) {
            attached.seen = self.status_frame;
            attached.visible = visible;
            attached.instance.placement.position = position;
            attached
                .instance
                .placement
                .set_direction(glam::Vec3::new(heading.sin(), 0.0, heading.cos()));
        }
        Ok(())
    }

    pub(in crate::scene) fn finish_status_frame(&mut self) {
        self.status_effects
            .retain(|_, attached| attached.seen == self.status_frame);
    }

    pub(super) fn sync_object_positions(&mut self, placements: &PlacedObjects<'_>) {
        for (&index, effect) in &mut self.objects {
            if let Some(position) = placements
                .objects()
                .get(index)
                .and_then(|owner| owner.effect_position())
            {
                effect.instance.placement.position = position;
            }
        }
    }

    pub(super) fn update(&mut self, dt: f32, frame: EffectFrame<'_>) {
        self.runtime.update_requests(dt, frame, |_| {});
        for attached in self.status_effects.values_mut() {
            if attached.instance.life() == InstanceLife::Dead {
                attached.instance.start();
            }
            attached.instance.update(dt, frame, f32::INFINITY);
        }
        self.objects.retain(|_, object| {
            object.instance.update(dt, frame, f32::INFINITY);
            object.instance.life() != InstanceLife::Dead
        });
    }

    pub fn character_primitives(&mut self) -> &mut Vec<Primitive> {
        &mut self.character_batch.primitives
    }

    pub fn prepare_characters(&mut self, gpu: &GpuDevice, omit_particles: bool) -> PreparedEffects<'_> {
        PreparedEffects {
            placements: BTreeMap::new(),
            other: self.character_batch.prepare(
                gpu,
                self.mesh_settings,
                &self.shapes,
                &self.glow_meshes,
                omit_particles,
            ),
            images: &self.images,
        }
    }

    pub(super) fn prepare(
        &mut self,
        gpu: &GpuDevice,
        frame: EffectFrame<'_>,
        objects: &ZoneObjects<'_>,
        omit: &[Omit],
    ) -> PreparedEffects<'_> {
        let mut placements = BTreeMap::new();
        let omit_particles = omit.contains(&Omit::EffectParticles);
        if !omit.contains(&Omit::ObjectEffects) && !self.objects.is_empty() {
            self.drawable.fill(false);
            for index in objects.effect_owner_indices() {
                if let Some(visible) = self.drawable.get_mut(index) {
                    *visible = true;
                }
            }
            for (&index, effect) in &mut self.objects {
                if self.drawable.get(index) == Some(&true) {
                    effect.batch.primitives.clear();
                    effect.instance.draw(frame, &mut effect.batch.primitives);
                    let draws = effect.batch.prepare(
                        gpu,
                        self.mesh_settings,
                        &self.shapes,
                        &self.glow_meshes,
                        omit_particles,
                    );
                    if !draws.is_empty() {
                        placements.insert(index, draws);
                    }
                }
            }
        }
        self.runtime
            .draw_requests(frame, &mut self.character_batch.primitives);
        self.gameplay
            .draw_effects(frame, &mut self.character_batch.primitives);
        for attached in self.status_effects.values().filter(|attached| attached.visible) {
            attached
                .instance
                .draw(frame, &mut self.character_batch.primitives);
        }
        PreparedEffects {
            placements,
            other: self.character_batch.prepare(
                gpu,
                self.mesh_settings,
                &self.shapes,
                &self.glow_meshes,
                omit_particles,
            ),
            images: &self.images,
        }
    }
}

fn lock<T>(map: &Mutex<T>) -> MutexGuard<'_, T> {
    map.lock().unwrap_or_else(PoisonError::into_inner)
}

fn load_look_plugs(assets: &Assets) -> Result<BTreeMap<String, Arc<EffectPlug>>> {
    use cs_profile::engine::looks::LOOKS;
    if assets
        .resolver
        .get(&cs_profile::compiled_table_id(LOOKS).parse()?)
        .is_none()
    {
        return Ok(BTreeMap::new());
    }
    let table = assets
        .profile
        .profile
        .tables()
        .open_from(&ReleaseProfile(&assets.resolver), LOOKS)?;
    let characters = table.column::<Str>("character")?;
    let plugs = table.column::<Nullable<Str>>("effect_plug")?;
    let mut resolved = BTreeMap::new();
    let mut by_character = BTreeMap::new();
    for (character, plug) in characters.iter().zip(plugs.iter()) {
        if let std::collections::btree_map::Entry::Vacant(entry) = by_character.entry(character) {
            entry.insert(plug);
        }
    }
    by_character
        .into_iter()
        .filter_map(|(character, plug)| Some((character, plug?)))
        .map(|(character, id)| {
            let plug = match resolved.entry(id) {
                std::collections::btree_map::Entry::Occupied(entry) => Arc::clone(entry.get()),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let bytes = assets.read(id, AssetKind::Effect)?;
                    Arc::clone(entry.insert(Arc::new(effect::plug::parse(id, &bytes)?)))
                }
            };
            Ok((character.to_owned(), plug))
        })
        .collect()
}

#[derive(Debug, Default)]
struct EffectBatch {
    primitives: Vec<Primitive>,
    meshes: Vec<EffectMeshInstance>,
}

#[derive(Debug)]
enum PreparedEffect<'a> {
    Primitives(&'a [Primitive]),
    Mesh(PreparedEffectMesh<'a, 'a>),
}

impl EffectBatch {
    fn prepare(
        &mut self,
        gpu: &GpuDevice,
        settings: MeshProfileSettings,
        shapes: &BTreeMap<String, ShapeResources>,
        glows: &BTreeMap<String, MeshHandle>,
        omit_particles: bool,
    ) -> Vec<PreparedEffect<'_>> {
        if omit_particles {
            self.primitives.retain(|primitive| !primitive.is_particle());
        }
        let mesh_count = self.primitives.iter().filter(|p| is_mesh(p)).count();
        if self.meshes.len() < mesh_count {
            self.meshes.resize_with(mesh_count, EffectMeshInstance::default);
        }
        let mut meshes = self.meshes.iter_mut();
        let mut draws = Vec::new();
        let mut remaining = self.primitives.as_slice();
        while !remaining.is_empty() {
            let Some(index) = remaining.iter().position(is_mesh) else {
                draws.push(PreparedEffect::Primitives(remaining));
                break;
            };
            let (quads, tail) = remaining.split_at(index);
            if !quads.is_empty() {
                draws.push(PreparedEffect::Primitives(quads));
            }
            let Some((primitive, tail)) = tail.split_first() else {
                break;
            };
            remaining = tail;
            let asset = match primitive {
                Primitive::MeshPart { shape, .. } => shapes.get(shape.as_ref()).map(EffectMeshAsset::Shape),
                Primitive::GlowLayer { mesh, .. } => glows
                    .get(mesh.as_ref())
                    .map(|asset| EffectMeshAsset::Glow { asset, mesh: 0 }),
                _ => None,
            };
            if let Some((slot, asset)) = meshes.next().zip(asset)
                && let Some(mesh) = slot.prepare(gpu, settings, primitive, asset)
            {
                draws.push(PreparedEffect::Mesh(mesh));
            }
        }
        draws
    }
}

fn is_mesh(primitive: &Primitive) -> bool {
    matches!(
        primitive,
        Primitive::MeshPart { .. } | Primitive::GlowLayer { .. }
    )
}

/// Effect draws ready for submission to the classic render passes.
#[derive(Debug)]
pub struct PreparedEffects<'a> {
    placements: BTreeMap<usize, Vec<PreparedEffect<'a>>>,
    other: Vec<PreparedEffect<'a>>,
    images: &'a Images,
}

impl<'a> PreparedEffects<'a> {
    pub(super) fn submit_object(
        &mut self,
        index: usize,
        frame: &mut ClassicFrame<'a>,
    ) -> std::result::Result<(), RenderError> {
        if let Some(draws) = self.placements.remove(&index) {
            frame.submit_object_effects(|frame| submit(draws, frame, self.images))?;
        }
        Ok(())
    }

    pub fn submit_other(self, frame: &mut ClassicFrame<'a>) -> std::result::Result<(), RenderError> {
        submit(self.other, frame, self.images)
    }
}

fn submit<'a>(
    draws: Vec<PreparedEffect<'a>>,
    frame: &mut ClassicFrame<'a>,
    images: &Images,
) -> std::result::Result<(), RenderError> {
    let texture = |id: &str| images.view(id);
    let mut effect = EffectDraw;
    for draw in draws {
        match draw {
            PreparedEffect::Primitives(primitives) => effect.draw(frame, primitives, texture, |_| None)?,
            PreparedEffect::Mesh(mesh) => effect.draw_mesh(frame, mesh, texture)?,
        }
    }
    Ok(())
}
