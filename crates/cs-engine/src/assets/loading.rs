use std::sync::{Arc, Mutex};
use std::time::Duration;

use cs_audio::{
    listener::{Attenuation, Pan},
    mixer::{Config as AudioConfig, Reverb},
};
use cs_formats::character::descriptor::LodThresholds;
use cs_formats::mesh::{Material, MaterialDefaults, TextureSource};
use cs_pack_core::{AssetId, AssetKind, ResolvedAsset, Resolver, Role};
use cs_profile::engine::items::ItemProfile;
use cs_profile::engine::looks::{PART_SLOTS, PLUG_SLOTS};
use cs_profile::engine::{audio, engine_tables, profile_schema};
use cs_profile::{EngineTables, Profile, ProfileSchema, ProfileSource, ProfileValue, SourceError};
use cs_render::GpuDevice;
use cs_render::material::{MaterialClock, MaterialTextures, MaterialViews};
use cs_render::mesh::{MeshCache, MeshCacheConfig, MeshHandle, MeshProfileSettings};
use cs_render::passes::PassSettings;
use cs_render::resources::UploadBudget;
use cs_render::settings::{ProfileSettings, Quality, RenderSettings};
use cs_render::shading::{LightingSettings, VisibilitySettings};
use cs_render::texture::{LoadState, TextureAsset, TextureCache, TextureCacheConfig, TextureQualities};
pub use cs_render::texture::{TextureGroup, TextureGroups};
use cs_script::profile::RuleLoader;
use cs_script::{ScriptHost, Side};
use cs_world::animation::SpeedLimits;
use cs_world::items::{ItemAudience, ItemCatalog, ItemLoadError};

use super::profile_overrides;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Loads a client profile, validating the rule exports and retaining a sandbox when scripts are present.
pub fn load_item_profile(
    source: &dyn ProfileSource,
    schema: &ProfileSchema,
    tables: &EngineTables,
) -> Result<(ItemProfile, Option<ScriptHost>)> {
    // Profile API 1.0 predated rule binding: its scripts were not bound or checked, as before ARCH-055. Since
    // profile API 2.0 a 1.0 manifest does not parse, so this path is not taken; the full load reports it.
    let api_1_0 = source
        .read(cs_profile::MANIFEST_ID, cs_profile::MAX_FILE_BYTES)
        .ok()
        .and_then(|bytes| cs_profile::Manifest::parse(&bytes).ok())
        .is_some_and(|manifest| manifest.profile_api == (cs_profile::ApiVersion { major: 1, minor: 0 }));
    if api_1_0 {
        return Ok((ItemProfile::load(source, schema, tables)?, None));
    }
    let mut loader = RuleLoader::new(Side::Client).with_table_source(source);
    let items = ItemProfile::load_with_rule_exports(source, schema, tables, |profile, file, bytes| {
        let mut names = loader.exports(profile, file, bytes)?;
        // Keep unknown names so the profile loader reports them with the asset ID.
        names.retain(|name| cs_profile::rules::engine_rule(name).is_none_or(|rule| rule.client_side));
        Ok(names)
    })?;
    let chunks = loader.take_chunks();
    let rules = if chunks.is_empty() {
        None
    } else {
        Some(loader.load(items.profile(), &chunks)?)
    };
    Ok((items, rules))
}

/// Resolved release profile and the settings derived from it.
#[derive(Debug, Clone)]
pub struct RuntimeProfile {
    pub profile: Profile,
    pub items: Arc<ItemProfile>,
    /// Client-side rule sandbox for this profile, when it ships scripts.
    pub rules: Option<Arc<Mutex<ScriptHost>>>,
    pub render: ProfileSettings,
    pub material: MaterialDefaults,
    pub lighting: LightingSettings,
    pub(crate) visibility: VisibilitySettings,
    pub(crate) passes: PassSettings,
    pub(crate) mesh: MeshProfileSettings,
    pub(crate) speed: SpeedLimits,
    pub(crate) lod: LodThresholds,
    pub(crate) part_slots: Vec<String>,
    pub(crate) plug_slots: Vec<String>,
}

impl RuntimeProfile {
    /// Loads the release profile or engine defaults with optional development overrides.
    pub fn load(resolver: &Resolver, overrides: &[String]) -> Result<Self> {
        let schema = profile_schema()?;
        let tables = engine_tables()?;
        let source = ReleaseProfile(resolver);
        let (mut items, mut rules) = if resolver.get(&cs_profile::MANIFEST_ID.parse()?).is_some() {
            load_item_profile(&source, &schema, &tables)?
        } else {
            (
                ItemProfile::from_profile(Profile::defaults(&schema, &tables), &tables)?,
                None,
            )
        };
        if !overrides.is_empty() {
            (items, rules) = profile_overrides::apply(items, &source, &schema, &tables, overrides)?;
        }
        let profile = items.profile().clone();
        let slots = |key| -> Result<Vec<String>> {
            let mut names = Vec::new();
            for value in profile.list(key).unwrap_or_default() {
                if let ProfileValue::Str(name) = value {
                    if name.is_empty()
                        || name.chars().any(char::is_control)
                        || (key == PART_SLOTS
                            && !name
                                .bytes()
                                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
                    {
                        return Err(format!("{key} has an invalid slot name {name:?}").into());
                    }
                    if names.contains(name) {
                        return Err(format!("{key} repeats slot {name:?}").into());
                    }
                    names.push(name.clone());
                }
            }
            Ok(names)
        };
        Ok(Self {
            render: ProfileSettings::from_profile(&profile)?,
            material: cs_render::material::defaults_from_profile(&profile)?,
            lighting: LightingSettings::from_profile(&profile),
            visibility: VisibilitySettings::from_profile(&profile),
            passes: PassSettings::from_profile(&profile)?,
            mesh: MeshProfileSettings::from_profile(&profile),
            speed: SpeedLimits::from_profile(&profile)?,
            // A descriptor without thresholds stays at full detail in the asset editor.
            lod: LodThresholds::new(vec![vec![f32::MAX]])?,
            part_slots: slots(PART_SLOTS)?,
            plug_slots: slots(PLUG_SLOTS)?,
            profile,
            items: Arc::new(items),
            rules: rules.map(|host| Arc::new(Mutex::new(host))),
        })
    }

    /// The client's item catalog (ITM-020 to ITM-030) read from `source`, dressing each worn hand item with this
    /// profile's scripted `weapon_visuals` rule when it binds one, else with the built-in rule (FXR-086, ITM-080).
    ///
    /// # Errors
    /// When the item tables do not open or do not fit the profile.
    pub fn client_items(
        &self,
        source: &dyn ProfileSource,
    ) -> std::result::Result<ItemCatalog, ItemLoadError> {
        Ok(
            ItemCatalog::open((*self.items).clone(), source, ItemAudience::Client)?
                .with_weapon_visuals(super::ScriptedWeaponVisuals::bind(self.rules.as_ref())),
        )
    }
}

/// Builds the shared sound mixer configuration from a loaded profile.
pub fn audio_config(profile: &Profile) -> AudioConfig {
    let defaults = AudioConfig::default();
    let number = |key, default| profile.float(key).map_or(default, |value| value as f32);
    AudioConfig {
        max_voices: profile
            .int(audio::MAX_VOICES)
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(defaults.max_voices),
        attenuation: Attenuation {
            min_distance: number(audio::MIN_DISTANCE, defaults.attenuation.min_distance),
            rolloff: number(audio::ROLLOFF, defaults.attenuation.rolloff),
            max_distance: number(audio::MAX_DISTANCE, defaults.attenuation.max_distance),
            pan: if profile.str(audio::PAN) == Some("linear") {
                Pan::Linear
            } else {
                Pan::EqualPower
            },
            rear_gain: number(audio::REAR_GAIN, defaults.attenuation.rear_gain),
        },
        reverb: if profile.str(audio::REVERB) == Some("hall") {
            Reverb::Hall
        } else {
            Reverb::Off
        },
    }
}

/// Exposes client-visible release assets through the profile and table reader interface.
#[derive(Debug)]
pub struct ReleaseProfile<'a>(pub &'a Resolver);

impl ReleaseProfile<'_> {
    fn get(&self, id: &AssetId) -> Option<&ResolvedAsset> {
        // Server-only entries remain in the manifest even when their blobs were never downloaded.
        self.0.get(id).filter(|asset| asset.entry().role != Role::Server)
    }
}

impl ProfileSource for ReleaseProfile<'_> {
    fn is_excluded(&self, id: &str) -> bool {
        id.parse()
            .ok()
            .and_then(|id| self.0.get(&id))
            .is_some_and(|asset| asset.entry().role == Role::Server)
    }

    fn asset_kind(&self, id: &str) -> Option<AssetKind> {
        self.get(&id.parse().ok()?).map(|asset| asset.entry().kind)
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<String>, SourceError> {
        Ok(self
            .0
            .assets_for(Role::Client)
            .map(|asset| asset.entry().id.as_str())
            .filter(|id| id.starts_with(prefix))
            .map(str::to_owned)
            .collect())
    }

    fn read(&self, id: &str, max_bytes: usize) -> std::result::Result<Vec<u8>, SourceError> {
        let key = id.parse().map_err(|_| SourceError::InvalidAssetId(id.into()))?;
        let asset = self.get(&key).ok_or_else(|| SourceError::NotFound(id.into()))?;
        let len = asset.entry().size;
        if len > max_bytes as u64 {
            return Err(SourceError::TooLarge {
                id: id.into(),
                len,
                max: max_bytes,
            });
        }
        read_log::note(&key);
        self.0.read(&key).map_err(|error| SourceError::Io {
            id: id.into(),
            message: error.to_string(),
        })
    }
}

/// [`ReleaseProfile`] that holds its release, for readers kept beyond one call (the effect library a scene keeps).
#[derive(Debug, Clone)]
pub(crate) struct SharedRelease(pub Arc<Resolver>);

impl ProfileSource for SharedRelease {
    fn is_excluded(&self, id: &str) -> bool {
        ReleaseProfile(&self.0).is_excluded(id)
    }

    fn asset_kind(&self, id: &str) -> Option<AssetKind> {
        ReleaseProfile(&self.0).asset_kind(id)
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<String>, SourceError> {
        ReleaseProfile(&self.0).list(prefix)
    }

    fn read(&self, id: &str, max_bytes: usize) -> std::result::Result<Vec<u8>, SourceError> {
        ReleaseProfile(&self.0).read(id, max_bytes)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("prerequisite missing: {0}")]
pub struct PrerequisiteMissing(pub String);

/// Reads a mounted asset after checking its declared kind.
pub fn read_kind(resolver: &Resolver, id: &AssetId, kind: AssetKind) -> Result<Vec<u8>> {
    check_kind(resolver, id, kind)?;
    read_log::note(id);
    Ok(resolver.read(id)?)
}

/// [`read_kind`]'s check alone, for a load that reads the bytes through another reader: the asset must be mounted
/// (else ENG-055 `missing`) and declared as `kind` (else `kind`).
pub(crate) fn check_kind(resolver: &Resolver, id: &AssetId, kind: AssetKind) -> Result<()> {
    let asset = resolver
        .get(id)
        .ok_or_else(|| PrerequisiteMissing(id.to_string()))?;
    if asset.entry().kind != kind {
        return Err(format!("{id} is {}, expected {kind}", asset.entry().kind).into());
    }
    Ok(())
}

/// The release the scene caches read through, which a hot reload replaces (ENG-085).
#[derive(Debug, Clone)]
struct LiveRelease(Arc<std::sync::RwLock<Arc<Resolver>>>);

impl LiveRelease {
    fn new(resolver: Arc<Resolver>) -> Self {
        Self(Arc::new(std::sync::RwLock::new(resolver)))
    }

    fn current(&self) -> Arc<Resolver> {
        Arc::clone(&self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn replace(&self, resolver: Arc<Resolver>) {
        *self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner) = resolver;
    }
}

impl super::manager::AssetSource for LiveRelease {
    fn resolve(
        &self,
        id: &AssetId,
    ) -> std::result::Result<super::manager::Resolved, super::manager::Failure> {
        super::manager::ReleaseSource(self.current()).resolve(id)
    }

    fn read_asset(
        &self,
        id: &AssetId,
        max_bytes: u64,
    ) -> std::result::Result<Vec<u8>, super::manager::Failure> {
        super::manager::ReleaseSource(self.current()).read_asset(id, max_bytes)
    }
}

/// The parts whose `part` entries are alive, by asset ID (ENG-062), which a load off the frame thread checks before
/// reading a part (Q-1657): weak, so the entries' keepers and the scenes' caches decide how long a part lives.
#[derive(Clone, Default)]
pub(crate) struct KeptParts(Arc<Mutex<std::collections::HashMap<AssetId, KeptPart>>>);

type KeptPart = std::sync::Weak<dyn std::any::Any + Send + Sync>;

impl std::fmt::Debug for KeptParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("KeptParts").field(&self.lock().len()).finish()
    }
}

impl KeptParts {
    fn lock(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<AssetId, KeptPart>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The part `id`, while something holds it.
    fn get<T: std::any::Any + Send + Sync>(&self, id: &AssetId) -> Option<Arc<T>> {
        let part = self.lock().get(id).and_then(std::sync::Weak::upgrade)?;
        part.downcast::<T>().ok()
    }

    fn insert<T: std::any::Any + Send + Sync>(&self, id: &AssetId, part: &Arc<T>) {
        let kept: Arc<dyn std::any::Any + Send + Sync> = part.clone();
        let mut parts = self.lock();
        parts.retain(|_, kept| kept.strong_count() > 0);
        parts.insert(id.clone(), Arc::downgrade(&kept));
    }
}

/// A part as a load read it (Q-1657, ENG-062): one still alive, shared as it is, or its read and parsed data `D`, or
/// why it could not be read or parsed.
#[derive(Debug)]
pub(crate) enum PartRead<T, D> {
    Alive(Arc<T>),
    Read(std::result::Result<D, super::manager::Failure>),
}

impl<T, D: Clone> Clone for PartRead<T, D> {
    fn clone(&self) -> Self {
        match self {
            Self::Alive(part) => Self::Alive(Arc::clone(part)),
            Self::Read(data) => Self::Read(data.clone()),
        }
    }
}

/// The release reads of a load (ENG-041, ENG-042), which run on a worker for a load off the frame thread and in place
/// for a synchronous one: an [`Assets`]' release, its largest asset (PKG-073, Q-1657) and its parts still alive
/// (ENG-062), as they were when [`Assets::reader`] made it.
#[derive(Debug, Clone)]
pub(crate) struct ReleaseReader {
    resolver: Arc<Resolver>,
    limit: super::manager::ReadLimit,
    kept: KeptParts,
}

impl ReleaseReader {
    pub(crate) fn resolver(&self) -> &Arc<Resolver> {
        &self.resolver
    }

    /// Reads `id` as `kind`, refusing an asset over PKG-073's largest asset before reading it (Q-1657).
    pub(crate) fn read(&self, id: &str, kind: AssetKind) -> Result<Vec<u8>> {
        let id = id.parse()?;
        check_kind(&self.resolver, &id, kind)?;
        let max_bytes = self.limit.get();
        if let Some(size) = self.resolver.get(&id).map(|asset| asset.entry().size)
            && size > max_bytes
        {
            return Err(super::manager::too_large(&id, size, max_bytes).into());
        }
        read_log::note(&id);
        Ok(self.resolver.read(&id)?)
    }

    /// The part `id` for [`Assets::part`]: the part itself while it is alive (not read again, ENG-062), otherwise its
    /// bytes read as `part` within PKG-073's largest asset and `parse`d; a parse error fails `invalid`.
    pub(crate) fn part<T: std::any::Any + Send + Sync, D>(
        &self,
        id: &AssetId,
        parse: impl FnOnce(Vec<u8>) -> Result<D>,
    ) -> PartRead<T, D> {
        use super::manager::{Failure, Reason};

        if let Some(part) = self.kept.get::<T>(id) {
            return PartRead::Alive(part);
        }
        let source = super::manager::ReleaseSource(Arc::clone(&self.resolver));
        PartRead::Read(
            super::textures::read_of_kind(&source, id, AssetKind::Part, self.limit.get()).and_then(|bytes| {
                parse(bytes).map_err(|error| Failure::new(Reason::Invalid, format!("{id}: {error}")))
            }),
        )
    }
}

/// The release reads made on the calling thread, for the tests of ENG-041 (the frame thread never reads files).
#[cfg(test)]
pub(crate) mod read_log {
    use std::cell::RefCell;

    thread_local! {
        static READS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }

    /// Notes a read of `id` on this thread, while [`record`] runs on it.
    pub(crate) fn note(id: &impl std::fmt::Display) {
        READS.with(|reads| {
            if let Some(reads) = reads.borrow_mut().as_mut() {
                reads.push(id.to_string());
            }
        });
    }

    /// Runs `run`, and returns with its value the asset IDs it read on this thread, in read order.
    pub(crate) fn record<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
        let outer = READS.with(|reads| reads.replace(Some(Vec::new())));
        let value = run();
        let reads = READS.with(|reads| reads.replace(outer)).unwrap_or_default();
        note_all(&reads);
        (value, reads)
    }

    fn note_all(ids: &[String]) {
        for id in ids {
            note(id);
        }
    }
}

#[cfg(not(test))]
pub(crate) mod read_log {
    #[inline]
    pub(crate) fn note(_: &impl std::fmt::Display) {}
}

/// A mounted release and its scene mesh and texture caches.
#[derive(Debug)]
pub struct Assets {
    pub resolver: Arc<Resolver>,
    /// The release the texture and mesh caches read through: [`Self::resolver`], replaced with it by
    /// [`Self::replace_resolver`].
    live: LiveRelease,
    pub gpu: GpuDevice,
    pub meshes: MeshCache,
    pub textures: TextureCache,
    /// Transient views keyed by a host-supplied runtime identifier outside the package namespace.
    pub runtime_textures: std::collections::BTreeMap<String, wgpu::TextureView>,
    /// The group qualities of SET-021. Loads apply a change; [`Self::set_texture_quality`]
    /// applies it at once.
    pub texture_groups: TextureGroups,
    pub profile: RuntimeProfile,
    pub part_ids: Vec<AssetId>,
    /// The presentation random source's seed (ENG-100): `effects.seed` as the host resolved it once at start-up
    /// (FXR-120; 0 replaced by a clock seed), which every scene made from these assets seeds its generators with.
    /// 0 until the host sets it.
    pub presentation_seed: u64,
    /// The client run's one effect-instance serial counter (FXR-004): every scene made from these assets gives it to
    /// its effect runtimes, so zone and gameplay effects, and later zones, never repeat a serial.
    pub effect_serials: cs_world::effects::instance::EffectSerials,
    /// The host's shared worker pool (ENG-042), which the scenes made from these assets run their loads on. A host
    /// without one leaves it `None`, and each scene then starts a small pool of its own when it first needs one.
    pub tasks: Option<crate::tasks::TaskSender>,
    /// The host's asset manager (ENG-050), which a hosted world's short sounds load through and whose entries its
    /// textures and meshes are ([`Self::attach_manager`]). A host without one leaves it `None`: those sounds then
    /// load as pool tasks of their own, and textures and meshes go when their last handle does.
    pub manager: Option<crate::assets::manager::AssetManager>,
    /// The reasons of texture reads that failed, which the texture cache's loader notes for the manager's entries.
    texture_reads: super::textures::ReadFailures,
    /// The reasons of mesh reads that failed, which the mesh cache's loader notes for the manager's entries.
    mesh_reads: super::textures::ReadFailures,
    /// The class the textures' and meshes' entries are requested with now, once a manager is attached (ENG-067).
    request_classes: Option<super::classes::RequestClasses>,
    /// PKG-073's largest asset, which the texture and mesh caches' loaders and the parts' reads share: the default
    /// until a manager is attached, then the manager's (Q-1657).
    read_limit: super::manager::ReadLimit,
    /// The material textures of ready meshes, which their entries are to hold (ENG-053).
    mesh_materials: super::meshes::MeshMaterials,
    /// The parts whose entries are alive, by asset ID, so that a part taken back within its keep time is not read
    /// again (ENG-062); the entry's keeper holds the part. Shared with the [`ReleaseReader`]s of loads off the frame.
    kept_parts: KeptParts,
    pub(crate) visibility: std::cell::Cell<f64>,
    /// Set by [`Self::with_streamed_loads`]: loaders return without waiting for their textures and meshes.
    stream_loads: bool,
    /// Meshes requested since [`Self::start_mesh_recording`], in request order (ENG-077).
    mesh_recording: Option<Vec<MeshHandle>>,
    /// REN-003's per-frame upload budget (`render.upload_budget_mib`), which a frame's mesh and texture uploads
    /// share.
    pub(crate) upload_budget: usize,
    /// The frame's upload budget since [`Self::begin_upload_frame`] or [`Self::begin_upload_frame_with`], which every
    /// upload call of these assets draws from; `None` for a host that does not count frames, where each upload call
    /// has REN-003's whole budget.
    frame_upload: Option<UploadBudget>,
}

impl Assets {
    pub fn new(
        gpu: GpuDevice,
        resolver: Arc<Resolver>,
        profile: RuntimeProfile,
        settings: &RenderSettings,
    ) -> Result<Self> {
        let live = LiveRelease::new(Arc::clone(&resolver));
        let texture_source: Arc<dyn super::manager::AssetSource> = Arc::new(live.clone());
        let mesh_source = Arc::clone(&texture_source);
        let texture_reads = super::textures::ReadFailures::default();
        let mesh_reads = super::textures::ReadFailures::default();
        let read_limit = super::manager::ReadLimit::default();
        let meshes = MeshCache::with_colour_pipeline(
            gpu.clone(),
            MeshCacheConfig::from_settings(settings),
            profile.render.color_pipeline,
            super::meshes::mesh_reader(mesh_source, mesh_reads.clone(), read_limit.clone()),
        )?;
        let mut texture_config = TextureCacheConfig::from_settings(settings, profile.render.color_pipeline);
        texture_config.reduce_min_side = profile
            .profile
            .int(cs_profile::engine::render::REDUCE_MIN_SIDE)
            .and_then(|side| u16::try_from(side).ok())
            .unwrap_or(texture_config.reduce_min_side);
        let textures = TextureCache::new(
            gpu.clone(),
            texture_config,
            super::textures::texture_reader(texture_source, texture_reads.clone(), read_limit.clone()),
        )?;
        let part_ids = resolver
            .assets_for(Role::Both)
            .filter(|asset| asset.entry().kind == AssetKind::Part)
            .map(|asset| asset.entry().id.clone())
            .collect();
        Ok(Self {
            resolver,
            live,
            gpu,
            meshes,
            textures,
            runtime_textures: Default::default(),
            texture_groups: TextureGroups::default(),
            profile,
            part_ids,
            presentation_seed: 0,
            effect_serials: cs_world::effects::instance::EffectSerials::new(),
            tasks: None,
            manager: None,
            texture_reads,
            mesh_reads,
            request_classes: None,
            read_limit,
            mesh_materials: super::meshes::MeshMaterials::default(),
            kept_parts: KeptParts::default(),
            visibility: std::cell::Cell::new(1.0),
            stream_loads: false,
            mesh_recording: None,
            upload_budget: settings.upload_budget,
            frame_upload: None,
        })
    }

    /// ENG-085: a compiled folder view with a changed file's asset replaced, added or removed: every load from now on
    /// resolves and reads through it, the texture and mesh caches' included; what is loaded stays until its holder
    /// reloads it.
    pub fn replace_resolver(&mut self, resolver: Arc<Resolver>) {
        self.live.replace(Arc::clone(&resolver));
        self.resolver = resolver;
    }

    /// Attaches the host's asset manager (ENG-050): the hosted world's short sounds load through it, and every
    /// texture, mesh and part requested from now on is an entry of it (ENG-060: a texture charged to `texture` the
    /// GPU bytes it was allocated with, a mesh to `mesh` its vertex and index buffers' GPU bytes and the CPU data it
    /// keeps, a part to `mesh` likewise; Q-1657), held by its handles, kept for its keep time once unreferenced and
    /// freed when released (ENG-062, ENG-064); a ready mesh's entry holds its material textures (ENG-053). Textures
    /// and meshes are requested `normal` (ENG-067: other entities' outfits, the bulk of play's requests) except within
    /// [`Self::with_request_class`], which the loads that know their need use. From now on the caches' and the parts'
    /// reads are bounded by the manager's largest asset (PKG-073, Q-1657).
    pub fn attach_manager(&mut self, manager: crate::assets::manager::AssetManager) {
        self.read_limit.set(manager.config().max_asset_bytes());
        let ledger = super::textures::ManagedTextures::new(
            manager.clone(),
            crate::tasks::TaskClass::Normal,
            self.texture_reads.clone(),
        );
        let classes = ledger.classes();
        self.textures.set_ledger(Box::new(ledger));
        self.meshes.set_ledger(Box::new(
            super::meshes::ManagedMeshes::new(manager.clone(), classes.clone(), self.mesh_reads.clone())
                .holding_materials(self.mesh_materials.clone()),
        ));
        self.request_classes = Some(classes);
        self.manager = Some(manager);
    }

    /// Runs `load` with its texture and mesh requests made as `class` (ENG-067): `blocking` for zone entry, the
    /// character-selection scene and the preloaded effects' meshes, which a loading context waits for; `high` for an
    /// effect's first use and the own and selected entities' outfits. The class it had is restored afterwards.
    /// Without a manager it changes nothing.
    pub fn with_request_class<T>(
        &mut self,
        class: crate::tasks::TaskClass,
        load: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = self.request_classes.as_ref().map(|classes| classes.set(class));
        let result = load(self);
        if let (Some(classes), Some(previous)) = (&self.request_classes, previous) {
            classes.set(previous);
        }
        result
    }

    /// The class texture and mesh requests are made with now; `None` without a manager (ENG-067).
    pub fn request_class(&self) -> Option<crate::tasks::TaskClass> {
        self.request_classes
            .as_ref()
            .map(super::classes::RequestClasses::get)
    }

    pub(crate) fn runtime_texture(&self, id: &str) -> Option<cs_render::material::MaterialTexture> {
        Some(cs_render::material::MaterialTexture {
            view: self.runtime_textures.get(id)?.clone(),
            uv_scale: [1.0; 2],
        })
    }

    /// Applies the texture quality settings while playing (SET-003 `reload`): new loads use them
    /// from now on, and every resident texture whose effective quality changed is prepared again
    /// (ENG-066). Returns how many textures were queued.
    pub fn set_texture_quality(&mut self, overall: Quality, groups: TextureGroups) -> usize {
        self.texture_groups = groups;
        self.textures.set_qualities(TextureQualities { overall, groups })
    }

    /// Runs `load` with its texture requests counted for `group` (SET-021): each texture uses
    /// the highest quality among the groups that requested it.
    pub fn with_texture_group<T>(
        &mut self,
        group: Option<TextureGroup>,
        load: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let overall = self.textures.quality();
        self.set_texture_quality(overall, self.texture_groups);
        let previous = self.textures.set_request_group(group);
        let result = load(self);
        self.textures.set_request_group(previous);
        result
    }

    /// Runs `load` for the group whose setting is `quality`, a field of [`Self::texture_groups`].
    /// When groups share a setting the first of characters, objects and terrain is used, so
    /// callers for objects and terrain use [`Self::with_texture_group`].
    pub fn with_texture_quality<T>(
        &mut self,
        quality: Option<Quality>,
        load: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let group = TextureGroup::ALL
            .into_iter()
            .find(|&group| self.texture_groups.get(group) == quality);
        self.with_texture_group(group, load)
    }

    /// Runs `load` with its texture and mesh requests streamed: the loaders it calls request them and return
    /// without waiting, so a loading screen keeps animating while they load (ENG-070) and play never waits for
    /// an asset first used there (ENG-071). Behind the loading screen the caller waits for them elsewhere, as zone
    /// entry does through the loading tracker (ENG-077); either way the host uploads them each frame within
    /// budget ([`Self::upload_pending`]). A texture that fails draws its stand-in, a mesh nothing (ENG-056).
    pub fn with_streamed_loads<T>(&mut self, load: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let previous = std::mem::replace(&mut self.stream_loads, true);
        let result = load(self);
        self.stream_loads = previous;
        result
    }

    /// Waits until no texture load or upload is pending, unless loads are streamed
    /// ([`Self::with_streamed_loads`]).
    pub(crate) fn finish_textures(&mut self) -> Result<()> {
        if !self.stream_loads {
            self.textures.finish_pending(LOAD_TIMEOUT)?;
        }
        Ok(())
    }

    /// Waits for one texture only, until it is ready or failed, also while textures are streamed: for a
    /// loader that must read the texture on the CPU. Other textures make progress meanwhile.
    pub(crate) fn finish_texture(&mut self, texture: &cs_render::TextureHandle) -> Result<()> {
        let deadline = std::time::Instant::now() + LOAD_TIMEOUT;
        loop {
            self.textures.upload_frame()?;
            if texture.state() != LoadState::Loading {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() || !self.textures.has_pending_work() {
                return Err(format!("texture {} did not finish loading", texture.id()).into());
            }
            self.textures.wait_for_worker(remaining)?;
        }
    }

    /// Starts a frame's uploads with REN-003's budget, for a host whose frame has no other uploads: from here until
    /// the next call, every upload call of these assets ([`Self::upload_textures`], [`Self::upload_pending`]) draws
    /// from one budget, so a frame that uploads on several paths (the texture-quality reload, the scene's streamed
    /// loads, the entities' outfits) spends it at most once. A host calls it once per frame, before any of them.
    pub fn begin_upload_frame(&mut self) {
        self.begin_upload_frame_with(UploadBudget::new(self.upload_budget));
    }

    /// As [`Self::begin_upload_frame`], continuing `frame`: the frame's one upload budget, REN-003's in play and
    /// `engine.upload_loading_mib` in a loading context, of which the frame's earlier uploads (F3, the UI texture
    /// cache) may have spent part (ENG-048, Q-1650). [`Self::frame_upload`] returns what is left of it.
    pub fn begin_upload_frame_with(&mut self, frame: UploadBudget) {
        self.frame_upload = Some(frame);
    }

    /// The frame's upload budget as these assets' uploads left it, to hand back to the host; `None` before the
    /// first [`Self::begin_upload_frame`]. What blocking loads wrote since the last call, outside the budget
    /// ([`Self::mesh`], `finish_pending`), is counted in it as written outside (UploadBudget::count_outside), so
    /// that its [`UploadBudget::uploaded`] is every byte these assets uploaded in the frame, textures and meshes
    /// (ENG-121, Q-1653).
    pub fn frame_upload(&mut self) -> Option<UploadBudget> {
        let outside = self
            .textures
            .take_unbudgeted_bytes()
            .saturating_add(self.meshes.take_unbudgeted_bytes());
        let frame = self.frame_upload.as_mut()?;
        frame.count_outside(outside);
        Some(*frame)
    }

    /// Uploads pending texture work, including textures being prepared again, within what the frame has left of
    /// its budget; never blocks (TEX-014, REN-003, ENG-048).
    pub fn upload_textures(&mut self) -> Result<usize> {
        let mut call = UploadBudget::new(self.upload_budget);
        let frame = self.frame_upload.as_mut().unwrap_or(&mut call);
        Ok(self.textures.upload_frame_within(frame)?)
    }

    /// Uploads pending mesh work and then pending texture work, where there is any, together within what the
    /// frame has left of its budget; never blocks (REN-003, ENG-048). What streamed loads
    /// ([`Self::with_streamed_loads`]) requested becomes resident this way.
    pub fn upload_pending(&mut self) -> Result<usize> {
        let mut call = UploadBudget::new(self.upload_budget);
        let frame = self.frame_upload.as_mut().unwrap_or(&mut call);
        let mut uploaded = 0;
        if self.meshes.has_pending_work() {
            uploaded += self.meshes.upload_frame_within(frame)?;
        }
        self.hold_mesh_materials();
        let frame = self.frame_upload.as_mut().unwrap_or(&mut call);
        if self.textures.has_pending_work() {
            uploaded += self.textures.upload_frame_within(frame)?;
        }
        Ok(uploaded)
    }

    /// Starts recording every mesh requested from now on, including requests that share a cached entry, so a
    /// caller can learn which meshes a load asked for (ENG-077's zone entry). Restarting discards what was
    /// recorded.
    pub fn start_mesh_recording(&mut self) {
        self.mesh_recording = Some(Vec::new());
    }

    /// Stops recording and returns a handle for each mesh request made since [`Self::start_mesh_recording`], in
    /// request order and with repeats; empty when not recording.
    pub fn finish_mesh_recording(&mut self) -> Vec<MeshHandle> {
        self.mesh_recording.take().unwrap_or_default()
    }

    /// Reads `id` as `kind`, refusing an asset over PKG-073's largest asset before reading it (Q-1657).
    pub fn read(&self, id: &str, kind: AssetKind) -> Result<Vec<u8>> {
        self.reader().read(id, kind)
    }

    /// What a load reads the release through, off the frame thread or in place (ENG-041, ENG-042): this release,
    /// PKG-073's largest asset as these assets' reads see it (Q-1657), and the parts still alive (ENG-062).
    pub(crate) fn reader(&self) -> ReleaseReader {
        ReleaseReader {
            resolver: Arc::clone(&self.resolver),
            limit: self.read_limit.clone(),
            kept: self.kept_parts.clone(),
        }
    }

    pub(crate) fn request_mesh(&mut self, id: AssetId) -> Result<MeshHandle> {
        if self.resolver.get(&id).is_none() {
            return Err(PrerequisiteMissing(id.to_string()).into());
        }
        if self.manager.is_some() {
            self.mesh_materials.requested(&id, self.textures.request_group());
        }
        let handle = self.meshes.load(id);
        if let Some(recording) = &mut self.mesh_recording {
            recording.push(handle.clone());
        }
        self.hold_mesh_materials();
        Ok(handle)
    }

    /// ENG-053: requests the material textures of the meshes that became ready since the last call, each with its
    /// mesh entry's class, and makes the mesh entries hold them ([`super::meshes::MeshMaterials::hold`]). Called
    /// after every mesh request and upload of these assets; without a manager it does nothing.
    fn hold_mesh_materials(&mut self) {
        if let (Some(manager), Some(classes)) = (&self.manager, &self.request_classes) {
            self.mesh_materials.hold(manager, &mut self.textures, classes);
        }
    }

    /// The part `id` as an entry of the host's asset manager (Q-1657, ENG-050, ENG-060): kind `part`, charged to the
    /// `mesh` budget `charge` of the prepared part (its GPU buffers and the CPU data it keeps), held by the returned
    /// handle, kept for its keep time once unreferenced and released as any entry ([`Self::hold_part`]). `read` is
    /// what a load read of it ([`ReleaseReader::part`]): no read happens here. A part that is still alive (its entry's
    /// keeper, or a scene's cache, holds it) is shared (ENG-062); otherwise the read data is `prepare`d. A failed read
    /// fails the entry with its reason (ENG-055) and a part `prepare` refuses with `invalid`; both are returned as
    /// errors, an ID the release lacks as [`PrerequisiteMissing`]. Without a manager the part is prepared with no
    /// entry.
    pub(crate) fn part<T: std::any::Any + Send + Sync, D>(
        &mut self,
        id: &AssetId,
        read: PartRead<T, D>,
        prepare: impl FnOnce(&Self, D) -> Result<T>,
        charge: impl Fn(&T) -> u64,
    ) -> Result<(Arc<T>, Option<super::manager::Handle<()>>)> {
        use super::manager::{Failure, Reason};

        // A part another load prepared since this one was read is shared, not prepared again.
        let loaded = match self.kept_parts.get::<T>(id).map_or(read, PartRead::Alive) {
            PartRead::Alive(part) => Ok(part),
            PartRead::Read(data) => data.and_then(|data| {
                prepare(self, data)
                    .map(Arc::new)
                    .map_err(|error| Failure::new(Reason::Invalid, format!("{id}: {error}")))
            }),
        };
        let failure = match loaded {
            Ok(part) => {
                let handle = self.hold_part(id, &part, charge);
                return Ok((part, handle));
            }
            Err(failure) => failure,
        };
        if let Some(manager) = &self.manager {
            let class = self.request_class().unwrap_or(crate::tasks::TaskClass::Normal);
            let request = super::manager::Request::new(id.clone(), AssetKind::Part, class);
            let (_failed, new) = manager.request_external(request, Box::new(()));
            if new {
                manager.finish_external(id, AssetKind::Part, Err(failure.clone()));
            }
        }
        if failure.reason == Reason::Missing {
            return Err(PrerequisiteMissing(id.to_string()).into());
        }
        Err(failure.into())
    }

    /// The entry of `part`, a prepared part `id` (Q-1657): requested as `part` with the class requests have now
    /// (ENG-067) and the part as its keeper, so the part stays while the entry does; a new entry is charged
    /// `charge` of it at once. `None` without a manager.
    pub(crate) fn hold_part<T: std::any::Any + Send + Sync>(
        &mut self,
        id: &AssetId,
        part: &Arc<T>,
        charge: impl Fn(&T) -> u64,
    ) -> Option<super::manager::Handle<()>> {
        self.kept_parts.insert(id, part);
        let manager = self.manager.as_ref()?;
        let class = self.request_class().unwrap_or(crate::tasks::TaskClass::Normal);
        let request = super::manager::Request::new(id.clone(), AssetKind::Part, class);
        let (handle, new) = manager.request_external(request, Box::new(Arc::clone(part)));
        if new {
            manager.finish_external(id, AssetKind::Part, Ok(charge(part)));
        }
        Some(handle)
    }

    pub fn load_mesh(&mut self, id: AssetId) -> Result<MeshHandle> {
        let handle = self.request_mesh(id)?;
        if !self.stream_loads {
            self.meshes.finish(&handle, LOAD_TIMEOUT)?;
            self.hold_mesh_materials();
        }
        Ok(handle)
    }

    pub fn mesh(&mut self, id: AssetId) -> Result<MeshHandle> {
        let handle = self.request_mesh(id)?;
        self.meshes.finish(&handle, LOAD_TIMEOUT)?;
        self.hold_mesh_materials();
        if let Some(error) = handle.error() {
            return Err(format!("{}: {error}", handle.id()).into());
        }
        Ok(handle)
    }

    pub fn mesh_counts(&self) -> cs_render::resources::CacheCounts {
        self.meshes.counts()
    }

    pub fn texture_counts(&self) -> cs_render::resources::CacheCounts {
        self.textures.counts()
    }

    /// Bytes waiting to be written to the GPU, textures and meshes together (ENG-121's pending upload bytes).
    pub fn upload_pending_bytes(&self) -> usize {
        self.textures
            .upload_pending_bytes()
            .saturating_add(self.meshes.upload_pending_bytes())
    }

    pub fn prune(&mut self) {
        self.meshes.prune();
        self.textures.prune();
    }
}

#[derive(Debug, Default)]
pub struct Textures {
    textures: MaterialTextures,
    required: Vec<TextureAsset>,
    clock: MaterialClock,
}

impl Textures {
    pub fn load(material: &Material, assets: &mut Assets) -> Result<Self> {
        let ids: Vec<&str> = match &material.texture {
            TextureSource::None => Vec::new(),
            TextureSource::Single(id) => vec![id],
            TextureSource::Frames { frames, .. } => frames.iter().filter_map(Option::as_deref).collect(),
        };
        let required = ids
            .into_iter()
            .chain(material.texture2.iter().map(|stage| stage.texture.as_str()))
            .map(|id| {
                let key = id.parse()?;
                if assets.resolver.get(&key).is_none() {
                    return Err(PrerequisiteMissing(id.to_owned()).into());
                }
                Ok(assets.textures.load_asset(key))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            textures: MaterialTextures::load(material, &mut assets.textures)?,
            required,
            clock: MaterialClock::default(),
        })
    }

    pub(crate) fn loading(&self) -> bool {
        self.required
            .iter()
            .any(|asset| asset.state() == LoadState::Loading)
    }

    pub fn check(&self) -> Result<()> {
        for asset in &self.required {
            let is_2d = |handle: &cs_render::TextureHandle| {
                handle
                    .info()
                    .is_some_and(|info| info.view_dimension == wgpu::TextureViewDimension::D2)
            };
            let valid_shape = match asset {
                TextureAsset::Static(handle) => is_2d(handle),
                TextureAsset::Sequence(sequence) => {
                    sequence.frames().is_some_and(|frames| frames.iter().all(is_2d))
                }
            };
            if asset.state() != LoadState::Ready || !valid_shape {
                return Err(format!("texture {} failed to load as a 2D material texture", asset.id()).into());
            }
        }
        Ok(())
    }

    pub fn views(&mut self, elapsed: Duration, fixed: bool) -> MaterialViews {
        if fixed {
            self.clock = MaterialClock::default();
        }
        self.clock.advance(elapsed, &self.textures);
        self.textures.views(&self.clock)
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU64, path::Path};

    use cs_formats::mesh::{Address, AlphaTest, Comparison, Filter, MipFilter};
    use cs_formats::table::{NoResolver, RowInput, TableBuilder};
    use cs_pack_core::{
        BlobStore, Channel, ClientVersions, Limits, PackageAsset, PackageBuilder, ReleaseIdentity,
        ReleaseManifest, ReleasePackage,
    };
    use cs_profile::{FolderSource, Origin};
    use cs_render::settings::Multisampling;
    use cs_script::{CallError, Value, View};
    use semver::Version;
    use time::OffsetDateTime;

    use super::*;

    const CLIENT_RULE: &str = "profile/rules/visuals.luau";
    const SERVER_RULE: &str = "profile/rules/server.luau";
    const SERVER_TABLE: &str = "tables/respawn_points.cstbl";
    const VISUALS: &str = "
        assert(rules.derive_stats == nil)
        assert(tables.respawn_points == nil)
        return { weapon_visuals = function(item)
            return { hit_effect = item.id + tables.levels:count() }
        end }
    ";

    fn resolve_package(store: &BlobStore, builder: PackageBuilder<'_>) -> Resolver {
        let (manifest, manifest_hash) = builder.build().unwrap();
        let release = ReleaseManifest::new(
            ReleaseIdentity {
                realm: "synthetic".parse().unwrap(),
                channel: Channel::default(),
                release: NonZeroU64::MIN,
            },
            OffsetDateTime::UNIX_EPOCH,
            vec![ReleasePackage {
                name: manifest.name().clone(),
                version: manifest.version().clone(),
                manifest_hash,
            }],
            ClientVersions {
                minimum: Version::new(0, 0, 0),
                recommended: Version::new(0, 0, 0),
            },
        )
        .unwrap();
        Resolver::resolve(&release, store, &super::super::supported_formats()).unwrap()
    }

    #[test]
    fn eng_050_054_cache_keys_keep_asset_ids_distinct_when_blobs_match() {
        use cs_formats::strings;
        use cs_render::resources::ResourceCache;

        let directory = tempfile::tempdir().unwrap();
        let store = BlobStore::new(directory.path(), Limits::default());
        let mut builder =
            PackageBuilder::new(&store, "test.shared-blob".parse().unwrap(), Version::new(1, 0, 0));
        let source = strings::parse_source("en", "fixture", b"'fixture.label' = 'Sample'").unwrap();
        let bytes = strings::write(&source).unwrap();
        let first: AssetId = "strings/en/fixture.csstr".parse().unwrap();
        let alias: AssetId = "strings/en/fixture-copy.csstr".parse().unwrap();
        for id in [&first, &alias] {
            builder
                .add_asset(PackageAsset {
                    id: id.clone(),
                    kind: AssetKind::Strings,
                    role: Role::Client,
                    bytes: &bytes,
                    format: strings::FORMAT_VERSION,
                    already_compressed: false,
                })
                .unwrap();
        }
        let resolver = resolve_package(&store, builder);
        assert_eq!(
            resolver.get(&first).unwrap().entry().hash,
            resolver.get(&alias).unwrap().entry().hash
        );
        let wrong_kind = read_kind(&resolver, &first, AssetKind::Mesh).unwrap_err();
        assert!(wrong_kind.to_string().contains("is strings, expected mesh"));
        let load = |id: &AssetId| -> Result<Vec<u8>> { read_kind(&resolver, id, AssetKind::Strings) };
        let mut cache = ResourceCache::default();
        let first_handle = cache
            .get_or_try_insert_with(first.clone(), || load(&first))
            .unwrap();
        let shared = cache
            .get_or_try_insert_with(first.clone(), || load(&first))
            .unwrap();
        let alias_handle = cache
            .get_or_try_insert_with(alias.clone(), || load(&alias))
            .unwrap();

        assert!(Arc::ptr_eq(&first_handle, &shared));
        assert!(!Arc::ptr_eq(&first_handle, &alias_handle));
        assert_eq!(first_handle.as_slice(), alias_handle.as_slice());
        assert_eq!(first_handle.as_slice(), bytes);
        let compiled = strings::read(first_handle.as_slice(), first.as_str()).unwrap();
        assert_eq!(compiled.get("fixture.label"), Some("Sample"));
        drop((first_handle, shared));
        assert!(cache.get(&first).is_none());
        assert!(Arc::ptr_eq(&cache.get(&alias).unwrap(), &alias_handle));
    }

    fn rule_release(store: &BlobStore, scripts: &[(&str, Role, &str)]) -> Resolver {
        rule_release_api(store, &cs_profile::PROFILE_API.to_string(), scripts)
    }

    fn rule_release_api(store: &BlobStore, api: &str, scripts: &[(&str, Role, &str)]) -> Resolver {
        let manifest = format!(
            "name = \"synthetic\"\nversion = \"1.0.0\"\nprofile_api = \"{api}\"\n[parts]\nrules = [\"weapon_visuals\", \"derive_stats\"]\n"
        );
        let tables = engine_tables().unwrap();
        let mut levels = TableBuilder::new(tables.get("levels").unwrap());
        assert!(levels.push_row(RowInput::new(()).with("level", 1u32).with("experience", 0u64)));
        let levels = levels.finish(&NoResolver).unwrap().into_bytes();
        let respawns = TableBuilder::<()>::new(tables.get("respawn_points").unwrap())
            .finish(&NoResolver)
            .unwrap()
            .into_bytes();
        let mut builder =
            PackageBuilder::new(store, "test.client-rules".parse().unwrap(), Version::new(1, 0, 0));
        builder.set_profile_api(Some(cs_profile::PROFILE_API.major));
        builder
            .add_asset(PackageAsset {
                id: cs_profile::MANIFEST_ID.parse().unwrap(),
                kind: AssetKind::Profile,
                role: Role::Both,
                bytes: manifest.as_bytes(),
                format: 1,
                already_compressed: false,
            })
            .unwrap();
        for (id, role, bytes) in [
            ("tables/levels.cstbl", Role::Both, levels.as_slice()),
            (SERVER_TABLE, Role::Server, respawns.as_slice()),
        ] {
            builder
                .add_asset(PackageAsset {
                    id: id.parse().unwrap(),
                    kind: AssetKind::Table,
                    role,
                    bytes,
                    format: u32::from(cs_formats::table::FORMAT_VERSION),
                    already_compressed: false,
                })
                .unwrap();
        }
        for (id, role, source) in scripts {
            builder
                .add_asset(PackageAsset {
                    id: id.parse().unwrap(),
                    kind: AssetKind::Script,
                    role: *role,
                    bytes: source.as_bytes(),
                    format: 1,
                    already_compressed: false,
                })
                .unwrap();
        }
        resolve_package(store, builder)
    }

    fn assert_client_rule(profile: &RuntimeProfile) {
        assert_eq!(profile.profile.rule_bindings().len(), 1);
        assert_eq!(
            profile
                .profile
                .rule_bindings()
                .get("weapon_visuals")
                .map(String::as_str),
            Some(CLIENT_RULE)
        );
        let mut host = profile.rules.as_ref().unwrap().lock().unwrap();
        assert!(host.is_scripted("weapon_visuals"));
        let item = Value::View(View::new([("id", Value::Int(4))]));
        assert_eq!(
            host.call("weapon_visuals", &[item]).unwrap(),
            Value::record([("hit_effect", Value::Int(5))])
        );
        assert!(!host.is_scripted("derive_stats"));
        assert_eq!(
            host.call("derive_stats", &[]),
            Err(CallError::NotOnThisSide("derive_stats".into()))
        );
    }

    // Issue #12 acceptance, ARCH-054 and ARCH-055: load and call a packaged client-side rule.
    #[test]
    fn t_issue_12_client_loads_and_calls_release_rules_after_overrides() {
        let temp = tempfile::tempdir().unwrap();
        let store = BlobStore::new(temp.path(), Limits::default());
        let resolver = rule_release(&store, &[(CLIENT_RULE, Role::Both, VISUALS)]);
        assert_client_rule(&RuntimeProfile::load(&resolver, &[]).unwrap());
        let profile = RuntimeProfile::load(&resolver, &["render.pixel_center_offset=0.5".into()]).unwrap();
        assert_eq!(profile.profile.float("render.pixel_center_offset"), Some(0.5));
        assert_client_rule(&profile);
    }

    // Issue #12 acceptance, ARCH-054 and ARCH-055: mixed chunks bind only client-side names.
    #[test]
    fn t_issue_12_client_ignores_server_rules_in_a_shared_script() {
        let temp = tempfile::tempdir().unwrap();
        let store = BlobStore::new(temp.path(), Limits::default());
        let mixed = "
            return {
                derive_stats = function() error('server rule called') end,
                weapon_visuals = function(item) return { hit_effect = item.id + 1 } end,
            }
        ";
        let resolver = rule_release(&store, &[(CLIENT_RULE, Role::Client, mixed)]);
        assert_client_rule(&RuntimeProfile::load(&resolver, &[]).unwrap());
    }

    // Profile API 2.0 added an engine column (TBL-011): a 1.0 release no longer loads, rules or not.
    #[test]
    fn t_issue_12_client_refuses_api_1_0_releases() {
        let temp = tempfile::tempdir().unwrap();
        let store = BlobStore::new(temp.path(), Limits::default());
        let resolver = rule_release_api(&store, "1.0", &[(CLIENT_RULE, Role::Both, "local x = 1")]);
        let error = RuntimeProfile::load(&resolver, &[]).unwrap_err().to_string();
        assert!(
            error.contains("profile API 1.0")
                && error.contains(&format!(
                    "loads only {}.x profiles",
                    cs_profile::PROFILE_API.major
                )),
            "{error}"
        );
    }

    // Issue #12 acceptance, ARCH-055: invalid chunks identify their asset.
    #[test]
    fn t_issue_12_client_refuses_invalid_rule_assets() {
        let extra = "profile/rules/z.luau";
        for (script, expected) in [
            ("return { unknown_rule = function() end }", "unknown_rule"),
            (VISUALS, "already exported"),
            ("return { weapon_visuals = function( }", "Expected identifier"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let store = BlobStore::new(temp.path(), Limits::default());
            let resolver = rule_release(
                &store,
                &[(CLIENT_RULE, Role::Both, VISUALS), (extra, Role::Both, script)],
            );
            let error = RuntimeProfile::load(&resolver, &[]).unwrap_err().to_string();
            assert!(error.contains(extra) && error.contains(expected), "{error}");
        }
    }

    // Issue #12 acceptance, ARCH-021 and ARCH-054: the client store contains only client-visible blobs.
    #[test]
    fn t_issue_12_client_requires_only_client_visible_rule_blobs() {
        let temp = tempfile::tempdir().unwrap();
        let store = BlobStore::new(temp.path(), Limits::default());
        let resolver = rule_release(
            &store,
            &[
                (CLIENT_RULE, Role::Both, VISUALS),
                (
                    SERVER_RULE,
                    Role::Server,
                    "return { derive_stats = function() end }",
                ),
            ],
        );
        let remove_blob = |id: &str| {
            let entry = resolver.get(&id.parse().unwrap()).unwrap().entry();
            std::fs::remove_file(store.blob_path(entry.hash)).unwrap();
        };
        remove_blob(SERVER_RULE);
        remove_blob(SERVER_TABLE);
        assert_client_rule(&RuntimeProfile::load(&resolver, &[]).unwrap());
        remove_blob(CLIENT_RULE);
        let error = RuntimeProfile::load(&resolver, &[]).unwrap_err().to_string();
        assert!(
            error.contains(CLIENT_RULE) && !error.contains(SERVER_RULE),
            "{error}"
        );
    }

    // T-ARCH-04 / Q-981: the client can omit server blobs, including the world half of a split group.
    #[test]
    fn t_arch_04_client_requires_only_client_visible_value_files() {
        let temp = tempfile::tempdir().unwrap();
        let store = BlobStore::new(temp.path(), Limits::default());
        let mut builder = PackageBuilder::new(
            &store,
            "test.client-values".parse().unwrap(),
            Version::new(1, 0, 0),
        );
        builder.set_profile_api(Some(cs_profile::PROFILE_API.major));
        let manifest = b"name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['logout', 'quests_party', 'render']\n";
        let shared = "profile/quests_party.toml";
        let world = "profile/world/quests_party.toml";
        for (id, role, bytes) in [
            (cs_profile::MANIFEST_ID, Role::Both, manifest.as_slice()),
            ("profile/logout.toml", Role::Server, b"combat_delay = 45\n"),
            (
                shared,
                Role::Both,
                b"[board]\nclass_lines = [[1]]\nlevel_bands = [[1, 10]]\npage_size = 9\n",
            ),
            (world, Role::Server, b"[quests]\nmax_active = 25\n"),
            (
                "profile/render.toml",
                Role::Client,
                b"pixel_center_offset = 0.5\n",
            ),
        ] {
            builder
                .add_asset(PackageAsset {
                    id: id.parse().unwrap(),
                    kind: AssetKind::Profile,
                    role,
                    bytes,
                    format: 1,
                    already_compressed: false,
                })
                .unwrap();
        }
        let resolver = resolve_package(&store, builder);
        let remove_blob = |id: &str| {
            let entry = resolver.get(&id.parse().unwrap()).unwrap().entry();
            std::fs::remove_file(store.blob_path(entry.hash)).unwrap();
        };
        remove_blob("profile/logout.toml");
        remove_blob(world);
        let profile = RuntimeProfile::load(&resolver, &[]).unwrap().profile;
        assert_eq!(profile.int("logout.combat_delay"), Some(0));
        assert_eq!(profile.int("quests.max_active"), Some(50));
        assert_eq!(profile.origin("quests.max_active"), Some(&Origin::Default));
        for key in ["board.class_lines", "board.level_bands", "board.page_size"] {
            assert_eq!(profile.origin(key), Some(&Origin::File(shared.into())), "{key}");
        }
        assert_eq!(profile.int("board.page_size"), Some(9));
        assert_eq!(profile.float("render.pixel_center_offset"), Some(0.5));
        let profile = RuntimeProfile::load(
            &resolver,
            &[
                "render.pixel_center_offset=0.25".into(),
                "board.page_size=7".into(),
            ],
        )
        .unwrap()
        .profile;
        assert_eq!(profile.float("render.pixel_center_offset"), Some(0.25));
        assert_eq!(profile.int("board.page_size"), Some(7));
        assert_eq!(
            profile.origin("board.page_size"),
            Some(&Origin::File(shared.into()))
        );
        assert_eq!(profile.origin("quests.max_active"), Some(&Origin::Default));

        remove_blob(shared);
        let error = RuntimeProfile::load(&resolver, &[]).unwrap_err().to_string();
        assert!(error.contains(shared), "{error}");
        assert!(!error.contains(world), "{error}");
        remove_blob("profile/render.toml");
        let error = RuntimeProfile::load(&resolver, &[]).unwrap_err().to_string();
        assert!(error.contains("profile/render.toml"), "{error}");
        assert!(!error.contains("profile/logout.toml"), "{error}");
    }

    // ARCH-040 and TBL-011: the complete registries contain the declarations exposed by the runtimes.
    #[test]
    fn t_arch_04_complete_schema_matches_every_runtime_registrar() {
        // Combining the registrars fails if two of them declare the same profile key.
        let registered = ProfileSchema::from_registrars(&[
            cs_world::looks::register_profile,
            cs_world::animation::register_profile,
            cs_profile::engine::controls::register_profile,
            cs_profile::engine::environment::register_profile,
            cs_profile::engine::front::register_profile,
            cs_profile::engine::helper_server::register_profile,
            cs_profile::engine::hud::register_profile,
            cs_profile::engine::settings::register_profile,
            cs_profile::engine::effects::register_profile,
            cs_profile::engine::entities::register_profile,
            cs_profile::engine::fonts::register_profile,
            cs_profile::engine::audio::register_profile,
            cs_profile::engine::c6::register_profile,
            cs_profile::engine::companion_profile::register_profile,
            cs_profile::engine::c6_client::register_profile,
            cs_profile::engine::items::register_profile,
            cs_profile::engine::items_ui::register_profile,
            cs_profile::engine::merchant_profile::register_profile,
            cs_profile::engine::familiar_profile::register_profile,
            cs_profile::engine::skills_ui::register_profile,
            cs_profile::engine::server::register_profile,
            cs_profile::engine::room_events::register_profile,
            cs_render::settings::register_profile,
            cs_render::shading::register_profile,
            cs_render::mesh::register_profile,
            cs_profile::engine::sky::register_profile,
            cs_profile::engine::zone::register_profile,
            cs_profile::engine::collision::register_profile,
            cs_profile::engine::terrain::register_profile,
            cs_profile::engine::terrain_render::register_profile,
            cs_profile::engine::ui::register_profile,
            cs_profile::engine::window::register_profile,
        ])
        .unwrap();
        let complete = profile_schema().unwrap();
        assert_eq!(complete.dump(), registered.dump());

        let registered = EngineTables::from_registrars(&[
            cs_world::looks::register_tables,
            cs_profile::engine::controls::register_tables,
            cs_profile::engine::front::register_tables,
            cs_profile::engine::helper::register_tables,
            cs_profile::engine::hud::register_tables,
            cs_profile::engine::audio::register_tables,
            cs_profile::engine::c6::register_tables,
            cs_profile::engine::c6_client::register_tables,
            cs_profile::engine::effects::register_tables,
            cs_profile::engine::fonts::register_tables,
            cs_profile::engine::items::register_tables,
            cs_profile::engine::npcs::register_tables,
            cs_profile::engine::merchant_tables::register_tables,
            cs_profile::engine::server::register_tables,
            cs_profile::engine::zone::register_tables,
        ])
        .unwrap();
        let complete = engine_tables().unwrap();
        assert!(
            complete
                .iter()
                .map(|(name, schema)| (name, schema.hash()))
                .eq(registered.iter().map(|(name, schema)| (name, schema.hash())))
        );
    }

    // PKG-033 and PKG-034: the viewer resolves the client-visible values from the complete profile.
    #[test]
    fn t_pkg_033_viewer_loads_every_client_visible_profile_value_from_package() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../cs-profile/tests/fixtures/complete-profile");
        let source = FolderSource::new(fixture);
        let temp = tempfile::tempdir().unwrap();
        let store = BlobStore::new(temp.path(), Limits::default());
        let mut builder = PackageBuilder::new(
            &store,
            "test.complete-profile".parse().unwrap(),
            Version::new(1, 0, 0),
        );
        builder.set_profile_api(Some(cs_profile::PROFILE_API.major));
        let server_profile_files = [
            cs_profile::engine::helper_server::FILE,
            "profile/world/item_extras.toml",
            "profile/world/quests_party.toml",
        ];
        let files = source
            .list(cs_profile::PROFILE_PREFIX)
            .unwrap()
            .into_iter()
            .map(|id| {
                let bytes = source.read(&id, cs_profile::MAX_FILE_BYTES).unwrap();
                (id, bytes)
            })
            .collect::<Vec<_>>();
        for (id, bytes) in &files {
            builder
                .add_asset(PackageAsset {
                    id: id.parse().unwrap(),
                    kind: AssetKind::Profile,
                    role: if server_profile_files.contains(&id.as_str()) {
                        Role::Server
                    } else if matches!(
                        id.as_str(),
                        cs_profile::engine::items_ui::FILE
                            | "profile/ui/quests_party.toml"
                            | "profile/ui/helper.toml"
                            | "profile/ui/boards.toml"
                            | cs_profile::engine::familiar_profile::FILE
                            | "profile/ui/stalls.toml"
                            | "profile/ui/item_extras.toml"
                    ) {
                        Role::Client
                    } else {
                        Role::Both
                    },
                    bytes,
                    format: 1,
                    already_compressed: false,
                })
                .unwrap();
        }
        let icon = "textures/familiar-lock.ktx2";
        let bytes = source.read(icon, cs_profile::MAX_FILE_BYTES).unwrap();
        builder
            .add_asset(PackageAsset {
                id: icon.parse().unwrap(),
                kind: AssetKind::Texture,
                role: Role::Client,
                bytes: &bytes,
                format: 1,
                already_compressed: false,
            })
            .unwrap();
        use cs_formats::strings;
        let localized =
            [("en", "items"), ("fr-ca", "items"), ("fr-ca", "skills")].map(|(language, namespace)| {
                let text = source
                    .read(
                        &format!("strings/{language}/{namespace}.toml"),
                        strings::MAX_FILE_BYTES,
                    )
                    .unwrap();
                let table = strings::parse_source(language, namespace, &text).unwrap();
                let asset = strings::asset_path(language, namespace).unwrap();
                (asset, strings::write(&table).unwrap())
            });
        for (asset, bytes) in &localized {
            builder
                .add_asset(PackageAsset {
                    id: asset.parse().unwrap(),
                    kind: AssetKind::Strings,
                    role: Role::Client,
                    bytes,
                    format: strings::FORMAT_VERSION,
                    already_compressed: false,
                })
                .unwrap();
        }
        let resolver = resolve_package(&store, builder);
        let loaded = RuntimeProfile::load(&resolver, &[]).unwrap();
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let expected = Profile::load(&source, &schema, &tables).unwrap();

        for key in schema.entries() {
            let file = key.file();
            assert_eq!(
                expected.origin(&key.name),
                Some(&Origin::File(file.clone())),
                "{}",
                key.name
            );
            let (value, origin) = if server_profile_files.contains(&file.as_str()) {
                (Some(&key.default), Origin::Default)
            } else {
                (expected.get(&key.name), Origin::File(file))
            };
            assert_eq!(loaded.profile.get(&key.name), value, "{}", key.name);
            assert_eq!(loaded.profile.origin(&key.name), Some(&origin), "{}", key.name);
        }
        use cs_world::environment::{CloudChanges, ScheduleLookup, Settings};
        let environment = Settings::from_profile(&loaded.profile);
        assert_eq!(environment.cloud_changes, CloudChanges::BySet);
        assert!(!environment.time_set_skips);
        assert_eq!(
            environment.schedule_lookup,
            ScheduleLookup::Ahead { lookahead: 37.5 }
        );
        assert_eq!(loaded.render.color_pipeline, cs_render::ColourPipeline::Linear);
        assert!(!loaded.render.normalize_normals);
        assert_eq!(loaded.render.multisampling, Multisampling::X2);
        assert_eq!(cs_render::settings::pixel_center_offset(&loaded.profile), 0.5);
        assert_eq!(
            loaded.material,
            MaterialDefaults {
                alpha_test: AlphaTest::Compare(Comparison::Greater, 0.0),
                filter: Filter::Point,
                mip_filter: MipFilter::None,
                lod_bias: -1.0,
                address: Address::Clamp,
            }
        );
        assert_eq!(loaded.mesh.min_opaque_indices, 3);
        assert_eq!(
            cs_render::world::sky::SkySettings::from_profile(&loaded.profile),
            cs_render::world::sky::SkySettings {
                panel_axis_quirk: true,
                sun_cull_square: true,
                star_size: 2.0,
            }
        );
        assert_eq!(loaded.part_slots, ["body", "head", "hair_alt"]);
        assert_eq!(loaded.plug_slots, ["right_hand"]);
        let attenuation = audio_config(&loaded.profile).attenuation;
        assert_eq!(attenuation.pan, Pan::Linear);
        assert_eq!(attenuation.rear_gain, 0.8);
        assert_eq!(loaded.profile.float(audio::SLOT_FILL_RANGE), Some(12.0));
        assert_eq!(loaded.profile.float(audio::SLOT_EMPTY_RANGE), Some(24.0));
    }
}
