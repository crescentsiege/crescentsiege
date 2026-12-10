//! Zone-owned effects and GPU resources shared by the world's persistent instances.

mod loader;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use cs_formats::{
    effect::{self, Effect, EffectPlug, EffectPlugEntry, GLOW_SUFFIX, Glow, PartKind, PlugShow},
    mesh::TextureSource,
    shape::ShapeAsset,
    table::{Nullable, Str},
};
use cs_pack_core::{AssetKind, Resolver};
use cs_render::{
    GpuDevice, RenderError,
    effects::{
        EffectDraw,
        mesh::{EffectMeshAsset, EffectMeshInstance, PreparedEffectMesh},
    },
    mesh::{MeshHandle, MeshLoadState, MeshProfileSettings},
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
    part::{EffectFrame, PartFactories, PartLife},
    particle::{self, EmitterShape, ParticleTuning},
    request::{
        EffectHandle, EffectRequest, EffectSound, ProjectileHit, RequestState, RequestTuning, StartedEffect,
    },
    table::{EffectAsset, EffectLibrary, EffectTableError},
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
    tasks::TaskSender,
};
use loader::{EffectTasks, Kind, KnownShapes, Loaded, LoadedBundle, PreloadedSet};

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
    /// The host's worker pool and release until [`Self::host`] takes them.
    host_pool: Option<(TaskSender, Arc<Resolver>)>,
    /// Set by [`Self::host`] when the host has a worker pool: bundles of rows without `preload` then load as its
    /// tasks (ENG-042, ENG-067), and a start waits for them in the queues below. Without it (the viewer, captures,
    /// scenes built directly) bundles load when asked.
    loader: Option<EffectTasks>,
    /// The mesh of each effect mesh part's shape that was requested.
    shape_meshes: BTreeMap<String, MeshHandle>,
    /// The meshes of each loaded bundle's mesh parts: a waiting start goes ahead once none is loading.
    bundle_meshes: BTreeMap<String, Vec<MeshHandle>>,
    /// Effect assets whose load on the pool failed: rows naming them have no visual (ENG-056), and their sounds
    /// still play.
    failed_assets: BTreeSet<String>,
    /// The weapon glows asked for in a hosted scene, by effect ID: the glow asset, or `None` for a row that names
    /// none.
    glow_assets: BTreeMap<NonZeroU32, Option<String>>,
    /// Gameplay requests waiting for their bundle and its meshes (ENG-067), in call order.
    waiting_gameplay: Vec<WaitingGameplay>,
    /// Point effects waiting for their bundle and its meshes, in call order.
    waiting_points: Vec<WaitingPoint>,
    /// Status attachments waiting for their bundle and its meshes.
    waiting_status: BTreeMap<(u32, u64, Option<u32>), WaitingStatus>,
    /// The world set's preloaded effects ([`Self::use_preload`]) and the release they came from: their assets
    /// install from it, reading nothing.
    preloaded: Option<(Arc<PreloadedSet>, Arc<Resolver>)>,
    /// Preloaded assets asked for since the last [`Self::poll_loads`], which installs them.
    from_preload: BTreeSet<String>,
}

/// FXR-100's preloaded effects, held by the world set (ENG-063) from the first loading screen after entering the
/// world until the world is left (ENG-067: `blocking`, phase `effects`, GST-153).
///
/// [`Self::start`] queues one `blocking` task on the host's worker pool that opens the effect table and reads and
/// parses each `preload` row's bundle or glow once, with the shapes of the bundles' parts. [`Self::poll`] takes its
/// result without waiting, requests the bundles' meshes, which this holds, and reports the load ready once none of
/// them is loading. A zone scene given it ([`super::WorldScene::use_effect_preload`]) then starts a `preload` row
/// at once and reads nothing. An asset that fails is logged once and its rows have no visual (ENG-056); only an
/// effect table that cannot open fails the preload, which does not fail zone entry either.
#[derive(Debug)]
pub struct EffectPreload {
    resolver: Arc<Resolver>,
    /// Each asset ID the preload read and the thread that read it.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    reads: Arc<Mutex<Vec<(String, String)>>>,
    load: Option<std::sync::mpsc::Receiver<Result<PreloadedSet>>>,
    set: Option<Arc<PreloadedSet>>,
    meshes: Vec<MeshHandle>,
    progress: PreloadProgress,
}

/// The state of an [`EffectPreload`], which a loading screen's tracker reads (ENG-072, ENG-077): loading (0) until
/// it is ready or failed.
#[derive(Debug, Clone, Default)]
pub struct PreloadProgress(Arc<std::sync::atomic::AtomicU8>);

impl PreloadProgress {
    const READY: u8 = 1;
    const FAILED: u8 = 2;

    pub fn state(&self) -> crate::loading::LoadState {
        match self.0.load(std::sync::atomic::Ordering::Acquire) {
            Self::READY => crate::loading::LoadState::Ready,
            Self::FAILED => crate::loading::LoadState::Failed,
            _ => crate::loading::LoadState::Loading,
        }
    }

    fn set(&self, state: u8) {
        self.0.store(state, std::sync::atomic::Ordering::Release);
    }
}

impl EffectPreload {
    /// Queues the preload on the host's worker pool ([`Assets::tasks`]); `None` for a host without one, whose
    /// scenes read the table and its `preload` rows on first use instead.
    pub fn start(assets: &Assets) -> Result<Option<Self>> {
        let Some(tasks) = &assets.tasks else {
            return Ok(None);
        };
        let source = SharedRelease(Arc::clone(&assets.resolver));
        #[cfg(test)]
        let reads = Arc::new(Mutex::new(Vec::new()));
        #[cfg(test)]
        let source = tests::CountingSource {
            source,
            reads: Arc::clone(&reads),
        };
        let source: loader::Source = Arc::new(source);
        let load = loader::submit_preload(
            tasks,
            assets.profile.profile.tables().clone(),
            source,
            Arc::clone(&assets.resolver),
        )?;
        Ok(Some(Self {
            resolver: Arc::clone(&assets.resolver),
            #[cfg(test)]
            #[cfg(feature = "gpu")]
            reads,
            load: Some(load),
            set: None,
            meshes: Vec::new(),
            progress: PreloadProgress::default(),
        }))
    }

    /// The preload's weight among the loading screen's requests (ENG-072): the effect table's manifest size.
    pub fn size(assets: &Assets) -> u64 {
        cs_profile::compiled_table_id(cs_world::effects::table::EFFECTS)
            .parse()
            .ok()
            .and_then(|id| assets.resolver.get(&id))
            .map_or(1, |asset| asset.entry().size.max(1))
    }

    /// The handle a loading screen's tracker reads.
    pub fn progress(&self) -> PreloadProgress {
        self.progress.clone()
    }

    /// Takes the task's result when it has arrived and requests the preloaded bundles' meshes; ready once none of
    /// them is loading. Never waits; the host's per-frame uploads make the meshes resident (REN-003).
    pub fn poll(&mut self, assets: &mut Assets) -> crate::loading::LoadState {
        if let Some(load) = &self.load {
            let result = match load.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(
                    "internal: the effect preload task ended without a result".into(),
                )),
            };
            match result {
                None => {}
                Some(Ok(set)) => {
                    self.load = None;
                    for (asset, error) in set.effects.failed() {
                        tracing::warn!(%asset, %error, "preloaded effect asset could not load");
                    }
                    for (asset, error) in &set.failed {
                        tracing::warn!(%asset, %error, "preloaded effect bundle could not load");
                    }
                    for id in set.meshes.keys() {
                        // ENG-067: the preloaded effects' meshes are the world set's, `blocking` on the loading screen.
                        match id.parse().map_err(Into::into).and_then(|id| {
                            assets.with_request_class(crate::tasks::TaskClass::Blocking, |assets| {
                                assets.request_mesh(id)
                            })
                        }) {
                            Ok(mesh) => self.meshes.push(mesh),
                            Err(error) => {
                                tracing::warn!(mesh = %id, %error, "preloaded effect mesh could not load")
                            }
                        }
                    }
                    self.set = Some(Arc::new(set));
                }
                Some(Err(error)) => {
                    self.load = None;
                    tracing::warn!(%error, "preloaded effects could not load");
                    self.progress.set(PreloadProgress::FAILED);
                }
            }
        }
        if self.set.is_some()
            && self
                .meshes
                .iter()
                .all(|mesh| mesh.state() != MeshLoadState::Loading)
        {
            self.progress.set(PreloadProgress::READY);
        }
        self.progress.state()
    }

    /// The preloaded effects, once loaded.
    pub fn is_loaded(&self) -> bool {
        self.set.is_some()
    }

    /// Each asset ID the preload read, with the name of the thread that read it.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn read_threads(&self) -> Vec<(String, String)> {
        lock(&self.reads).clone()
    }
}

/// Whether a bundle's start can go ahead (ENG-067).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readiness {
    /// The bundle, or one of its parts' meshes, is still loading.
    Loading,
    /// The bundle is loaded and its meshes are resident or failed (ENG-056: a failed mesh draws nothing).
    Ready,
    /// The bundle failed to load: its rows have no visual.
    Failed,
}

/// A gameplay request whose handle was returned and whose start waits (ENG-067).
#[derive(Debug)]
struct WaitingGameplay {
    handle: EffectHandle,
    asset: String,
    request: EffectRequest,
    tuning: RequestTuning,
}

/// A point effect whose serial was returned and whose start waits (ENG-067). Moves change its placement.
#[derive(Debug)]
struct WaitingPoint {
    serial: u64,
    asset: String,
    placement: Placement,
}

/// A status attachment whose start waits (ENG-067). Its serial is taken on the first frame its status asks.
#[derive(Debug)]
struct WaitingStatus {
    effect: u32,
    serial: u64,
    seen: u64,
}

/// The effect table and the assets it has parsed (FXR-100), read on first use and kept for the scene's life. The
/// scene's release ([`Assets::resolver`]) is fixed while it lives: the client's developer folder reload drops the
/// scenes and their [`Assets`] and builds new ones, which drops this cache with them.
#[derive(Debug, Default)]
struct LibraryCache {
    library: Option<EffectLibrary<'static>>,
    /// Every asset the library and the pooled loads read, in order, with the name of the reading thread, for the
    /// tests of FXR-100 and ENG-041.
    #[cfg(test)]
    reads: Arc<Mutex<Vec<(String, String)>>>,
    /// Each pooled load that failed, with its error, in the order [`WorldEffects::poll_loads`] took them, for the
    /// tests of ENG-056.
    #[cfg(test)]
    load_errors: Vec<(String, String)>,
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

    /// The reader of the loads on the pool.
    fn source(&self, resolver: &Arc<Resolver>) -> loader::Source {
        let source = SharedRelease(Arc::clone(resolver));
        #[cfg(test)]
        let source = tests::CountingSource {
            source,
            reads: Arc::clone(&self.reads),
        };
        Arc::new(source)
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
    /// ENG-121's effects figures: the live instances (point and gameplay requests, placed objects' effects and
    /// status attachments) and the requests refused by FXR-122's instance limit since the scene began.
    pub fn counts(&self) -> (usize, u64) {
        let live = self
            .runtime
            .requests()
            .iter()
            .chain(self.objects.values().map(|object| &object.instance))
            .chain(self.status_effects.values().map(|effect| &effect.instance))
            .filter(|instance| instance.life() != InstanceLife::Dead)
            .count();
        let gameplay = self
            .gameplay
            .requests()
            .iter()
            .filter(|instance| instance.life() != InstanceLife::Dead)
            .count();
        (
            live + gameplay,
            self.runtime
                .refused_requests()
                .saturating_add(self.gameplay.refused_requests()),
        )
    }

    /// The serial and elapsed time of each started gameplay effect that has not ended, in start order.
    pub fn gameplay_clocks(&self) -> Vec<(u64, f32)> {
        self.gameplay
            .requests()
            .iter()
            .filter(|instance| instance.life() != InstanceLife::Dead)
            .map(|instance| (instance.serial(), instance.clock()))
            .collect()
    }

    /// Each point effect that has not ended, in start order, as its update left it.
    pub fn point_effect_states(&self) -> Vec<EffectState> {
        self.runtime
            .requests()
            .iter()
            .filter(|instance| instance.life() != InstanceLife::Dead)
            .map(EffectState::of)
            .collect()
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
            // FXR-004: both runtimes, and those of every later zone, count serials on the run's one counter.
            runtime: EffectRuntime::from_profile(seed, profile)?
                .with_factories(factories()?)
                .with_serials(assets.effect_serials.clone()),
            gameplay: EffectRuntime::from_profile(seed, profile)?
                .with_factories(factories()?)
                .with_serials(assets.effect_serials.clone()),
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
            host_pool: assets
                .tasks
                .clone()
                .map(|tasks| (tasks, Arc::clone(&assets.resolver))),
            loader: None,
            shape_meshes: BTreeMap::new(),
            bundle_meshes: BTreeMap::new(),
            failed_assets: BTreeSet::new(),
            glow_assets: BTreeMap::new(),
            waiting_gameplay: Vec::new(),
            waiting_points: Vec::new(),
            waiting_status: BTreeMap::new(),
            preloaded: None,
            from_preload: BTreeSet::new(),
        };
        effects.add(assets, bundles, objects)?;
        Ok(effects)
    }

    /// Loads the bundles of effect rows without `preload` as tasks of the host's worker pool from now on (ENG-042,
    /// ENG-067), when the assets the scene was made from have one; a start then waits, without the frame thread
    /// waiting, until its bundle is loaded and its meshes are resident, while its textures show TEX-014's
    /// placeholder until uploaded (Q-1641). A scene that is never hosted (the viewer, captures, tests) keeps
    /// loading when asked, so its starts never depend on load times. Call it before the first frame.
    pub(in crate::scene) fn host(&mut self) {
        if let Some((tasks, resolver)) = self.host_pool.take() {
            let source = self.library.source(&resolver);
            self.loader = Some(EffectTasks::new(tasks, source, resolver));
        }
    }

    pub(in crate::scene) fn is_hosted(&self) -> bool {
        self.loader.is_some()
    }

    /// Takes the effect table and its `preload` rows from the world set's preload (ENG-063, ENG-067) instead of
    /// reading them on first use: a `preload` row then installs from it, reading nothing, and its meshes are those
    /// the preload holds. Does nothing until the preload has loaded.
    pub(in crate::scene) fn use_preload(&mut self, preload: &EffectPreload) {
        if let Some(set) = &preload.set {
            self.keep_preload(Some((Arc::clone(set), Arc::clone(&preload.resolver))));
        }
    }

    /// Keeps what the effects of the scene this one replaces on a zone change had: hosting and the world set's
    /// preload.
    pub(in crate::scene) fn carry_from(&mut self, old: &mut Self) {
        if old.is_hosted() {
            self.host();
        }
        self.keep_preload(old.preloaded.take());
    }

    fn keep_preload(&mut self, preload: Option<(Arc<PreloadedSet>, Arc<Resolver>)>) {
        let Some((set, resolver)) = preload else {
            return;
        };
        let source = SharedRelease(Arc::clone(&resolver));
        #[cfg(test)]
        let source = tests::CountingSource {
            source,
            reads: Arc::clone(&self.library.reads),
        };
        let mut library = EffectLibrary::from_preloaded(&set.effects, source);
        for asset in set.failed.keys() {
            library.insert_failed(asset);
        }
        self.library.library = Some(library);
        self.failed_assets.extend(
            set.effects
                .failed()
                .map(|(asset, _)| asset.to_owned())
                .chain(set.failed.keys().cloned()),
        );
        self.preloaded = Some((set, resolver));
    }

    /// Installs the bundles the pool has loaded since the last call: requests their meshes and textures, which
    /// become resident through the host's per-frame uploads (REN-003). A failed load is logged once and its rows
    /// have no visual (ENG-056). Never waits.
    pub fn poll_loads(&mut self, assets: &mut Assets) {
        let mut finished = match &mut self.loader {
            Some(loader) => loader.finished(),
            None => return,
        };
        if let Some((set, _)) = &self.preloaded {
            let known = self.known_shapes();
            for asset in std::mem::take(&mut self.from_preload) {
                let loaded = match set.effects.assets().find(|(id, _)| *id == asset) {
                    Some((_, EffectAsset::Glow(glow))) => Ok(Loaded::Glow(Arc::clone(glow))),
                    _ => set
                        .bundle(&asset, &known)
                        .map(Loaded::Bundle)
                        .ok_or_else(|| "the preloaded bundle failed".into()),
                };
                finished.push((asset, loaded));
            }
        }
        for (asset, result) in finished {
            let installed = result.and_then(|loaded| match loaded {
                // ENG-067: an effect's textures and meshes are requested on its first use, `high`; a preloaded
                // bundle's textures too, since the preload reads its bundles and meshes only (its meshes, requested
                // `blocking` by the preload, keep that class).
                Loaded::Bundle(bundle) => assets
                    .with_request_class(crate::tasks::TaskClass::High, |assets| {
                        self.install(assets, &asset, bundle)
                    }),
                Loaded::Plug(plug) => {
                    self.outfit_plugs.insert(asset.clone(), plug);
                    Ok(())
                }
                Loaded::Glow(glow) => {
                    if let Some(library) = &mut self.library.library {
                        library.insert_asset(&asset, EffectAsset::Glow(Arc::clone(&glow)));
                    }
                    for (&id, glow_asset) in &self.glow_assets {
                        if glow_asset.as_deref() == Some(asset.as_str()) {
                            self.glows.insert(id, Arc::clone(&glow));
                        }
                    }
                    Ok(())
                }
            });
            if let Err(error) = installed {
                tracing::warn!(%asset, %error, "effect asset could not load");
                #[cfg(test)]
                self.library.load_errors.push((asset.clone(), error.to_string()));
                self.fail_bundle(&asset);
            }
        }
        // A plug or glow that arrived names the bundles it shows, which load next.
        let named: Vec<String> = self
            .outfit_plugs
            .values()
            .flat_map(|plug| plug.entry.iter().map(|entry| entry.effect.clone()))
            .chain(self.glows.values().flat_map(|glow| {
                std::iter::once(glow.effect.clone())
                    .chain(glow.tail.effect.clone().filter(|_| glow.tail.count > 0))
            }))
            .collect();
        for bundle in named {
            self.request_bundle(&bundle);
        }
        self.images.report_stand_ins();
    }

    fn fail_bundle(&mut self, asset: &str) {
        self.failed_assets.insert(asset.to_owned());
        if let Some(library) = &mut self.library.library {
            library.insert_failed(asset);
        }
    }

    /// Requests the meshes and textures of a bundle loaded on the pool and registers its shapes.
    fn install(&mut self, assets: &mut Assets, asset: &str, loaded: LoadedBundle) -> Result<()> {
        let LoadedBundle {
            effect,
            meshes,
            emitters,
        } = loaded;
        {
            let mut mesh_parts = lock(&self.mesh_parts);
            let mut emitter_shapes = lock(&self.emitters);
            for (id, shape) in emitters {
                emitter_shapes
                    .entry(id)
                    .or_insert_with(|| Arc::new(EmitterShape::new(shape)));
            }
            for (id, shape) in meshes {
                if mesh_parts.contains_key(&id) {
                    continue;
                }
                request_shape_textures(&mut self.images, assets, &shape)?;
                mesh_parts.insert(id.clone(), Arc::new(MeshShape::new(&shape)));
                let mesh = assets.request_mesh(id.parse()?)?;
                self.shape_meshes.insert(id.clone(), mesh.clone());
                self.shapes
                    .insert(id, ShapeResources::new(shape, mesh, &mut assets.textures)?);
            }
        }
        for id in effect
            .parts
            .iter()
            .flat_map(|part| part.common.frames.iter().flatten())
        {
            self.images.request_effect_frame(assets, id)?;
        }
        let meshes = self.part_meshes(&effect);
        self.bundle_meshes.insert(asset.to_owned(), meshes);
        if let Some(library) = &mut self.library.library {
            library.insert_asset(asset, EffectAsset::Bundle(Arc::clone(&effect)));
        }
        self.failed_assets.remove(asset);
        self.bundles.insert(asset.to_owned(), effect);
        Ok(())
    }

    /// The meshes of the bundle's mesh parts.
    fn part_meshes(&self, effect: &Effect) -> Vec<MeshHandle> {
        effect
            .parts
            .iter()
            .filter_map(|part| match &part.kind {
                PartKind::Mesh(mesh) => self.shape_meshes.get(&mesh.shape).cloned(),
                _ => None,
            })
            .collect()
    }

    fn known_shapes(&self) -> KnownShapes {
        KnownShapes {
            meshes: lock(&self.mesh_parts).keys().cloned().collect(),
            emitters: lock(&self.emitters).keys().cloned().collect(),
        }
    }

    /// Queues the load of bundle `asset` on the pool when it is neither loaded, loading nor failed.
    fn request_bundle(&mut self, asset: &str) {
        if !self.bundles.contains_key(asset) {
            self.request(asset, Kind::Bundle);
        }
    }

    /// Queues the load of `asset` on the pool unless it is loading or failed. A refused submission (ENG-047) is the
    /// load's failure.
    fn request(&mut self, asset: &str, kind: Kind) {
        let Some(loader) = &self.loader else {
            return;
        };
        if self.failed_assets.contains(asset) || loader.is_loading(asset) {
            return;
        }
        if self
            .preloaded
            .as_ref()
            .is_some_and(|(set, _)| set.effects.assets().any(|(id, _)| id == asset))
        {
            self.from_preload.insert(asset.to_owned());
            return;
        }
        let known = if kind == Kind::Bundle {
            self.known_shapes()
        } else {
            KnownShapes::default()
        };
        let Some(loader) = &mut self.loader else {
            return;
        };
        if let Err(error) = loader.submit(asset, kind, known) {
            tracing::warn!(%asset, %error, "effect asset could not be queued");
            self.fail_bundle(asset);
        }
    }

    /// Queues the effect plugs, plug effects and weapon glows of characters added to a hosted scene, and the
    /// bundles they name, on the pool (ENG-067). Their attachment waits until each is loaded and its meshes are
    /// resident ([`Self::character_ready`]). Glow meshes are requested as the synchronous path does.
    fn request_characters(&mut self, assets: &mut Assets, objects: &[Object]) -> Result<()> {
        self.poll_loads(assets);
        let characters = objects.iter().filter_map(|object| match &object.preview {
            Preview::Character(character) => Some(character.as_ref()),
            Preview::Geometry(_) => None,
        });
        for character in characters {
            for plug in character.outfit_effects().into_iter().flatten() {
                if !self.outfit_plugs.contains_key(&plug.asset) {
                    self.request(&plug.asset, Kind::Plug);
                }
            }
            for (id, _, _) in character.plug_effects() {
                if !self.plug_effect_bundles.contains_key(&id) {
                    let bundle = self
                        .library
                        .get(assets)?
                        .table()
                        .get(id.get())
                        .and_then(|row| row.effect)
                        .filter(|asset| !asset.ends_with(GLOW_SUFFIX))
                        .map(str::to_owned);
                    if let Some(bundle) = &bundle {
                        self.request_bundle(bundle);
                    }
                    self.plug_effect_bundles.insert(id, bundle);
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
                    && !self.glow_assets.contains_key(&id)
                {
                    let glow = self
                        .library
                        .get(assets)?
                        .table()
                        .get(id.get())
                        .and_then(|row| row.effect)
                        .filter(|asset| asset.ends_with(GLOW_SUFFIX))
                        .map(str::to_owned);
                    if let Some(glow) = &glow {
                        self.request(glow, Kind::Glow);
                    }
                    self.glow_assets.insert(id, glow);
                }
            }
        }
        self.poll_loads(assets);
        Ok(())
    }

    /// Whether a character's effect plugs, plug effects and weapon glows can attach now: in a scene that is not
    /// hosted always; in a hosted one once every asset they need is loaded, with its meshes resident, or failed (a
    /// failure then fails the attachment, which is logged).
    pub(in crate::scene) fn character_ready(&self, character: &crate::scene::Character) -> bool {
        let Some(loader) = &self.loader else {
            return true;
        };
        let settled = |asset: &str| self.failed_assets.contains(asset) || !loader.is_loading(asset);
        let bundle_settled = |asset: &str| self.readiness(asset) != Readiness::Loading;
        let plugs = character.outfit_effects().into_iter().flatten().all(|plug| {
            settled(&plug.asset)
                && self
                    .outfit_plugs
                    .get(&plug.asset)
                    .is_none_or(|loaded| loaded.entry.iter().all(|entry| bundle_settled(&entry.effect)))
        });
        let plug_effects = character.plug_effects().all(|(id, _, _)| {
            self.plug_effect_bundles
                .get(&id)
                .is_some_and(|bundle| bundle.as_deref().is_none_or(bundle_settled))
        });
        let glows = character.glow_specs().all(|(visuals, _)| {
            visuals
                .glow_effect
                .is_none_or(|id| match self.glow_assets.get(&id) {
                    None => false,
                    Some(None) => true,
                    Some(Some(asset)) => {
                        settled(asset)
                            && self.glows.get(&id).is_none_or(|glow| {
                                bundle_settled(&glow.effect)
                                    && glow
                                        .tail
                                        .effect
                                        .as_deref()
                                        .filter(|_| glow.tail.count > 0)
                                        .is_none_or(bundle_settled)
                            })
                    }
                })
        });
        plugs && plug_effects && glows
    }

    /// Whether a start of `asset` can go ahead now (ENG-067). Textures are not looked at: they show TEX-014's
    /// placeholder until uploaded.
    fn readiness(&self, asset: &str) -> Readiness {
        if self.failed_assets.contains(asset) {
            Readiness::Failed
        } else if self.bundles.contains_key(asset)
            && self
                .bundle_meshes
                .get(asset)
                .is_none_or(|meshes| meshes.iter().all(|mesh| mesh.state() != MeshLoadState::Loading))
        {
            Readiness::Ready
        } else {
            Readiness::Loading
        }
    }

    /// Loads the effect plugs, weapon glows and bundles of characters placed after the scene was loaded (for
    /// example the GST-120 create preview), so that [crate::scene::Character::attach_world_effect] finds them.
    /// Resources already loaded are kept; running instances are not restarted.
    ///
    /// In a hosted scene ([`Self::host`]) they load on the pool instead (ENG-067), and a character attaches its
    /// effects once they are ready ([`Self::character_ready`]).
    pub fn add_characters(&mut self, assets: &mut Assets, objects: &[Object]) -> Result<()> {
        if self.loader.is_some() {
            return self.request_characters(assets, objects);
        }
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
                    request_shape_textures(&mut self.images, assets, &shape)?;
                    mesh_parts.insert(id.clone(), Arc::new(MeshShape::new(&shape)));
                    // ENG-071: in play the part draws nothing until its mesh is resident (ENG-056 once failed).
                    let mesh = assets.load_mesh(id.parse()?)?;
                    self.shape_meshes.insert(id.clone(), mesh.clone());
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
        for (id, bundle) in &bundles {
            let meshes = self.part_meshes(bundle);
            self.bundle_meshes.insert(id.clone(), meshes);
        }
        self.bundles.extend(bundles);
        self.plug_effect_bundles.extend(plug_effect_bundles);
        Ok(())
    }

    /// The next words of the zone runtime's and the gameplay runtime's client generators (FXR-004's stream 0),
    /// drawn from copies so that the runtimes are left as they were.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn client_words(&mut self) -> [u32; 2] {
        [
            self.runtime.presentation_random().clone().next(),
            self.gameplay.presentation_random().clone().next(),
        ]
    }

    /// Reserves the next instance serial of the zone runtime, then of the gameplay runtime (FXR-004).
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn reserve_serials(&mut self) -> [u64; 2] {
        [
            self.runtime.reserve_serial().unwrap(),
            self.gameplay.reserve_serial().unwrap(),
        ]
    }

    /// Every asset the effect library and the pooled loads have read, in order.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn library_reads(&self) -> Vec<String> {
        lock(&self.library.reads)
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The name of the thread that read each asset, in read order.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn library_read_threads(&self) -> Vec<(String, String)> {
        lock(&self.library.reads).clone()
    }

    /// Each pooled load that failed and its error, in the order they were taken.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn load_errors(&self) -> &[(String, String)] {
        &self.library.load_errors
    }

    /// Takes the pool's loads as they finish until none is left, for tests: a host never waits for them.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn wait_for_loads(&mut self, assets: &mut Assets) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while self.loader.as_ref().is_some_and(|loader| loader.is_loading_any()) {
            assert!(
                std::time::Instant::now() < deadline,
                "the effect loads never finished"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.poll_loads(assets);
        }
    }

    /// The elapsed time of a started gameplay effect; `None` while it waits, or once it ended.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(in crate::scene) fn gameplay_clock(&mut self, handle: EffectHandle) -> Option<f32> {
        self.gameplay
            .request_mut(handle.serial())
            .filter(|instance| instance.life() != InstanceLife::Dead)
            .map(|instance| instance.clock())
    }

    /// The elapsed time and position of a started point effect; `None` while it waits, or once it ended.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(in crate::scene) fn point_state(&mut self, serial: u64) -> Option<(f32, glam::Vec3)> {
        self.runtime
            .request_mut(serial)
            .filter(|instance| instance.life() != InstanceLife::Dead)
            .map(|instance| (instance.clock(), instance.placement.position))
    }

    /// The serial and elapsed time of a started status attachment.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(in crate::scene) fn status_state(&self, key: (u32, u64, Option<u32>)) -> Option<(u64, f32)> {
        self.status_effects
            .get(&key)
            .map(|attached| (attached.instance.serial(), attached.instance.clock()))
    }

    /// How many mesh draws the gameplay effects prepare this frame: a mesh part draws only once its mesh is
    /// resident.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(in crate::scene) fn gameplay_mesh_draws(&mut self, gpu: &GpuDevice, frame: EffectFrame<'_>) -> usize {
        self.character_batch.primitives.clear();
        self.gameplay
            .draw_effects(frame, &mut self.character_batch.primitives);
        self.character_batch
            .prepare(gpu, self.mesh_settings, &self.shapes, &self.glow_meshes, false)
            .iter()
            .filter(|draw| matches!(draw, PreparedEffect::Mesh(_)))
            .count()
    }

    /// Returns motion-bound requests collected while presenting entity impacts.
    pub fn take_pending_gameplay_effects(&mut self) -> Vec<EffectRequest> {
        std::mem::take(&mut self.pending_gameplay_effects)
    }

    /// Resolves the same table row and factories used by the other world effects.
    ///
    /// In a hosted scene ([`Self::host`]) a row whose bundle is not loaded, or whose meshes are not resident, waits
    /// (ENG-067): the handle comes back at once, with no sound, and the start (its clock at 0, its sound) happens in
    /// [`Self::advance_gameplay_effects`] on the first frame its meshes are resident. Meanwhile the handle can be
    /// stopped or retimed, and counts as live.
    pub fn start_gameplay_effect(
        &mut self,
        assets: &mut Assets,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        mut request: EffectRequest,
        tuning: RequestTuning,
    ) -> Result<StartedEffect> {
        request.motion = request.motion.resolve(&assets.profile.profile, request.effect_id);
        if self.loader.is_some() {
            return self.start_hosted_gameplay_effect(assets, world, camera, request, tuning);
        }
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

    fn start_hosted_gameplay_effect(
        &mut self,
        assets: &mut Assets,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        request: EffectRequest,
        tuning: RequestTuning,
    ) -> Result<StartedEffect> {
        let library = self.library.get(assets)?;
        let row = library
            .table()
            .get(request.effect_id)
            .ok_or(EffectTableError::UnknownId(request.effect_id))?;
        // A glow is refused by the start itself, which reads nothing for it.
        if let Some(asset) = row
            .effect
            .filter(|asset| !asset.ends_with(GLOW_SUFFIX))
            .map(str::to_owned)
        {
            self.request_bundle(&asset);
            self.poll_loads(assets);
            if self.readiness(&asset) == Readiness::Loading {
                let handle = self.gameplay.reserve_effect()?;
                self.waiting_gameplay.push(WaitingGameplay {
                    handle,
                    asset,
                    request,
                    tuning,
                });
                return Ok(StartedEffect {
                    handle: Some(handle),
                    sound: None,
                });
            }
            self.share_bundle(&asset);
        }
        let library = self
            .library
            .library
            .as_mut()
            .ok_or("effect library is unavailable")?;
        Ok(self
            .gameplay
            .start_tuned_effect(library, request, world, camera, self.gameplay_motion, tuning)?)
    }

    /// Gives the effect library a bundle this scene loaded elsewhere (a zone object's effect), so that a start of
    /// its row reads nothing.
    fn share_bundle(&mut self, asset: &str) {
        if let Some(library) = &mut self.library.library
            && library.cached_asset(asset).is_none()
            && let Some(bundle) = self.bundles.get(asset)
        {
            library.insert_asset(asset, EffectAsset::Bundle(Arc::clone(bundle)));
        }
    }

    /// Starts the waiting gameplay requests whose bundle is loaded and whose meshes are resident, or whose bundle
    /// failed (no visual), with the world and camera of this frame. Returns the sounds of those that started
    /// (FXR-099). One that cannot start now (its entity left, the request limit) is dropped.
    fn start_waiting_gameplay(&mut self, world: &dyn EffectWorld, camera: &EffectCamera) -> Vec<EffectSound> {
        let mut sounds = Vec::new();
        for waiting in std::mem::take(&mut self.waiting_gameplay) {
            if self.readiness(&waiting.asset) == Readiness::Loading {
                self.waiting_gameplay.push(waiting);
                continue;
            }
            self.share_bundle(&waiting.asset);
            let Some(library) = &mut self.library.library else {
                continue;
            };
            let effect = waiting.request.effect_id;
            match self.gameplay.start_reserved_effect(
                waiting.handle,
                library,
                waiting.request,
                world,
                camera,
                self.gameplay_motion,
                waiting.tuning,
            ) {
                Ok(started) => sounds.extend(started.sound),
                Err(error) => tracing::debug!(effect, %error, "a waiting gameplay effect did not start"),
            }
        }
        sounds
    }

    pub fn gameplay_effect_asset(&mut self, assets: &Assets, id: u32) -> Option<&Effect> {
        let library = self.library.get(assets).ok()?;
        self.bundles
            .get(library.table().get(id)?.effect?)
            .map(Arc::as_ref)
    }

    /// Ends a gameplay effect with its normal fade. One still waiting for its bundle never starts.
    pub fn stop_gameplay_effect(&mut self, handle: EffectHandle) {
        let waiting = self.waiting_gameplay.len();
        self.waiting_gameplay.retain(|entry| entry.handle != handle);
        if self.waiting_gameplay.len() == waiting {
            self.gameplay.stop_effect(handle);
        }
    }

    /// Reconciles a flight with the server's landing time; one still waiting starts with it.
    pub fn retime_gameplay_effect(&mut self, handle: EffectHandle, landing: f32) {
        if let Some(waiting) = self
            .waiting_gameplay
            .iter_mut()
            .find(|entry| entry.handle == handle)
        {
            if landing.is_finite() && landing >= 0.0 {
                waiting.tuning.landing = Some(landing);
                waiting.tuning.predicted_speed = None;
            }
            return;
        }
        self.gameplay.retime_effect(handle, landing);
    }

    /// Whether the effect is live, or still waiting to start.
    pub fn gameplay_effect_is_live(&mut self, handle: EffectHandle) -> bool {
        self.waiting_gameplay.iter().any(|entry| entry.handle == handle)
            || self.gameplay.effect_is_live(handle)
    }

    /// Starts the waiting requests that can start (ENG-067), then advances every gameplay effect by `dt`. Returns
    /// the sounds of the requests that started now (FXR-099), for the caller to play with this frame's.
    #[must_use]
    pub fn advance_gameplay_effects(
        &mut self,
        dt: f32,
        world: &dyn EffectWorld,
        frame: EffectFrame<'_>,
        emit_hit: impl FnMut(ProjectileHit),
    ) -> Vec<EffectSound> {
        let sounds = self.start_waiting_gameplay(world, frame.camera);
        self.gameplay.update_effects(
            dt,
            frame,
            world,
            self.gameplay_motion,
            self.gameplay_projectiles,
            emit_hit,
        );
        sounds
    }

    /// Stages the profile effect used for a ground marker, when a bundle is configured.
    pub fn load_ground_marker(&mut self, assets: &mut Assets, id: u32) -> Result<Option<String>> {
        self.load_point_effect(assets, id)
    }

    /// Stages an effect bundle used by a world-space presentation event. In a hosted scene ([`Self::host`]) it
    /// queues the bundle's load on the pool and returns its asset ID at once; a failed load gives `None`.
    pub fn load_point_effect(&mut self, assets: &mut Assets, id: u32) -> Result<Option<String>> {
        if self.loader.is_some() {
            let library = self.library.get(assets)?;
            let Some(asset) = library
                .table()
                .get(id)
                .and_then(|row| row.effect)
                .filter(|asset| !asset.ends_with(GLOW_SUFFIX))
                .map(str::to_owned)
            else {
                return Ok(None);
            };
            self.request_bundle(&asset);
            self.poll_loads(assets);
            return Ok((self.readiness(&asset) != Readiness::Failed).then_some(asset));
        }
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

    /// Starts a point effect placed by `place`. In a hosted scene ([`Self::host`]) one whose bundle is not loaded,
    /// or whose meshes are not resident, waits (ENG-067): its serial comes back at once, moves and stops apply to
    /// it, and it starts in the first update after its meshes are resident. One whose bundle failed never starts,
    /// and moves report it gone.
    pub fn place_point_effect_with(
        &mut self,
        asset: &str,
        place: impl FnOnce(&mut Placement),
    ) -> Result<u64> {
        if self.loader.is_some() {
            self.request_bundle(asset);
            let readiness = self.readiness(asset);
            if readiness != Readiness::Ready {
                let serial = self.runtime.reserve_serial()?;
                if readiness == Readiness::Loading {
                    let mut placement = Placement::deferred();
                    place(&mut placement);
                    self.waiting_points.push(WaitingPoint {
                        serial,
                        asset: asset.to_owned(),
                        placement,
                    });
                }
                return Ok(serial);
            }
        }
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
        if let Some(waiting) = self
            .waiting_points
            .iter_mut()
            .find(|waiting| waiting.serial == serial)
        {
            place(&mut waiting.placement);
            return true;
        }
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

    /// Stops emission and lets the remaining parts finish. One still waiting never starts.
    pub fn stop_point_effect(&mut self, serial: u64) {
        self.waiting_points.retain(|waiting| waiting.serial != serial);
        if let Some(instance) = self.runtime.request_mut(serial)
            && instance.life() == InstanceLife::Live
        {
            instance.stop(false);
        }
    }

    pub fn clear_ground_marker(&mut self, serial: u64) {
        self.waiting_points.retain(|waiting| waiting.serial != serial);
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
            // ENG-067: in a hosted scene the attachment waits, frame by frame while its status lasts, until its
            // bundle is loaded and its meshes are resident. Its serial is taken on the first frame it is asked for.
            if let Some(name) = &asset
                && self.loader.is_some()
            {
                self.request_bundle(name);
                self.poll_loads(assets);
                match self.readiness(name) {
                    Readiness::Ready => {}
                    Readiness::Loading => {
                        self.status_effects.remove(&key);
                        let seen = self.status_frame;
                        match self.waiting_status.get_mut(&key) {
                            Some(waiting) if waiting.effect == effect => waiting.seen = seen,
                            _ => {
                                let serial = self.runtime.reserve_serial()?;
                                self.waiting_status
                                    .insert(key, WaitingStatus { effect, serial, seen });
                            }
                        }
                        return Ok(());
                    }
                    Readiness::Failed => {
                        self.status_effects.remove(&key);
                        self.waiting_status.remove(&key);
                        return Ok(());
                    }
                }
            }
            let Some(asset) = asset.and_then(|asset| self.bundles.get(&asset)) else {
                return Ok(());
            };
            let mut instance = match self
                .waiting_status
                .remove(&key)
                .filter(|waiting| waiting.effect == effect)
            {
                Some(waiting) => self
                    .runtime
                    .create_persistent_as(waiting.serial, Arc::clone(asset))?,
                None => self.runtime.create_persistent(Arc::clone(asset))?,
            };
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
        self.waiting_status
            .retain(|_, waiting| waiting.seen == self.status_frame);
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

    /// Starts the waiting point effects that can start, then advances the scene's effects by `dt`.
    pub(super) fn update(&mut self, dt: f32, frame: EffectFrame<'_>) {
        self.start_waiting_points();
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

    /// The draw pass's rebuild of the draw data of the effects [`Self::update`] advances, from their current state and
    /// the frame's camera (ENG-012, Q-1642): no time passes, no random number is drawn, nothing emits, grows or
    /// starts. A waiting point effect stays waiting, and one placed since the last update stays unstarted.
    pub(super) fn refresh(&mut self, frame: EffectFrame<'_>) {
        self.runtime.refresh_requests(frame);
        for attached in self.status_effects.values_mut() {
            attached.instance.refresh(frame);
        }
        for object in self.objects.values_mut() {
            object.instance.refresh(frame);
        }
    }

    /// Starts the waiting point effects whose bundle is loaded and whose meshes are resident (ENG-067), with the
    /// serials taken when they were placed; those whose bundle failed are dropped.
    fn start_waiting_points(&mut self) {
        for waiting in std::mem::take(&mut self.waiting_points) {
            match self.readiness(&waiting.asset) {
                Readiness::Loading => self.waiting_points.push(waiting),
                Readiness::Failed => {}
                Readiness::Ready => {
                    let Some(bundle) = self.bundles.get(&waiting.asset).cloned() else {
                        continue;
                    };
                    let placement = waiting.placement.resolve(&bundle);
                    if let Err(error) = self
                        .runtime
                        .spawn_request_as(waiting.serial, bundle, (), |start| *start = placement)
                    {
                        tracing::debug!(asset = %waiting.asset, %error, "a waiting point effect did not start");
                    }
                }
            }
        }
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

/// Requests the textures of a mesh part's shape materials, which show TEX-014's placeholder until uploaded.
fn request_shape_textures(images: &mut Images, assets: &mut Assets, shape: &ShapeAsset) -> Result<()> {
    for material in shape.mesh_asset().materials() {
        match &material.texture {
            TextureSource::None => {}
            TextureSource::Single(id) => images.request_effect_frame(assets, id)?,
            TextureSource::Frames { frames, .. } => {
                for id in frames.iter().flatten() {
                    images.request_effect_frame(assets, id)?;
                }
            }
        }
    }
    Ok(())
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

/// An effect instance's state as its last update left it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectState {
    pub serial: u64,
    /// Its elapsed time.
    pub clock: f32,
    /// How many of its parts are showing (live or dying).
    pub active_parts: usize,
    /// How many random numbers it has drawn.
    pub random_draws: u64,
}

impl EffectState {
    fn of<R>(instance: &Instance<R>) -> Self {
        Self {
            serial: instance.serial(),
            clock: instance.clock(),
            active_parts: instance
                .parts()
                .iter()
                .filter(|part| matches!(part.state().life, PartLife::Live | PartLife::Dying))
                .count(),
            random_draws: instance.random_draws(),
        }
    }
}
