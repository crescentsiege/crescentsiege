use std::{
    collections::BTreeMap,
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
};

use cs_formats::{
    audio::MAX_FILE_BYTES as MAX_AUDIO_BYTES,
    character::{self, AnimationInfo, descriptor, plug},
    events,
    table::{self, RefTarget, SourceFormat, Table, UncheckedSourceRef, Value},
    texture, walk,
    zone_server::{self, ZoneServer},
};
use cs_pack_core::{
    AssetId, AssetKind, BlobHash, BlobStore, FolderRuleTable, FolderRules, Limit, Limits, PackageAsset,
    PackageBuilder, PackageDependency, PackageName, Resolver, Role, SupportedFormats,
    folder::{AudioSource, TextureSource, walk},
    package::Licence,
    shown,
};
use cs_profile::{
    MAX_FILE_BYTES, MemorySource, Origin, PROFILE_PREFIX, Profile,
    engine::{
        c6,
        environment::{WORLD_WEATHER_FILE, WORLD_WEATHER_ROLE},
        front, npcs,
        ui::CURSORS_FILE,
    },
};
use cs_server_data::events::EventAssets;
use semver::{Version, VersionReq};
use serde::Deserialize;

use crate::{
    api::BuildReport,
    audio,
    cache::Cache,
    config::AudioSettings,
    files::{self, Context, Result},
    kinds::{self, Kind, Validator},
    layout::PackageSpec,
    meshes, parallel,
    progress::{Phase, Progress, ProgressSink},
    tables, textures,
    validate::{font, required_strings, server_data, zone_server as server_validation},
};

mod characters;
#[cfg(feature = "dev")]
pub(crate) mod dev_file;
mod effect;
#[cfg(test)]
mod sink_tests;
mod strings;
mod terrain;
mod walk_grid;
mod zone;

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Dependencies {
    List(Vec<PackageDependency>),
    Map(BTreeMap<PackageName, VersionReq>),
    #[default]
    Empty,
}

impl Dependencies {
    fn into_list(self) -> Vec<PackageDependency> {
        match self {
            Self::List(dependencies) => dependencies,
            Self::Map(dependencies) => dependencies
                .into_iter()
                .map(|(name, requirement)| PackageDependency { name, requirement })
                .collect(),
            Self::Empty => Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageToml {
    name: PackageName,
    version: Version,
    #[serde(default)]
    depends: Dependencies,
    #[serde(default)]
    overlays: Vec<PackageName>,
    #[serde(default)]
    remove: Vec<AssetId>,
    #[serde(default)]
    kinds: FolderRuleTable,
    #[serde(default)]
    roles: FolderRuleTable,
    #[serde(default)]
    textures: textures::RuleTable,
    #[serde(default)]
    meshes: meshes::RuleTable,
    #[serde(default)]
    audio: AudioSettings,
    #[serde(default)]
    licences: font::RuleTable,
}

impl PackageToml {
    fn read(path: &Path, limits: &Limits) -> Result<Self> {
        files::check_file(&fs::symlink_metadata(path).at(path)?, limits.max_manifest_size).at(path)?;
        let bytes = files::read(path, limits.max_manifest_size)?;
        toml::from_slice(&bytes).at(path)
    }
}

struct Input {
    source: AssetId,
    path: PathBuf,
    kind: Kind,
    role: Role,
    table_source: Option<SourceFormat>,
    texture_source: Option<TextureSource>,
    audio_source: Option<AudioSource>,
}

struct CompiledAsset {
    path: PathBuf,
    kind: AssetKind,
    format: u32,
    role: Role,
    bytes: Vec<u8>,
    already_compressed: bool,
    licence: Option<Licence>,
}

struct CompiledPackage {
    spec: PackageSpec,
    profile_api: Option<u32>,
    depends: Vec<PackageDependency>,
    overlays: Vec<PackageName>,
    remove: Vec<AssetId>,
    assets: BTreeMap<AssetId, CompiledAsset>,
}

impl CompiledPackage {
    fn add_to<'a, S>(&'a self, builder: &mut PackageBuilder<'a, S>) -> Result<()> {
        builder.set_profile_api(self.profile_api);
        for dependency in &self.depends {
            builder.add_dependency(dependency.clone());
        }
        for overlay in &self.overlays {
            builder.add_overlay(overlay.clone());
        }
        for id in &self.remove {
            builder.add_removal(id.clone());
        }
        for (id, asset) in &self.assets {
            builder
                .add_asset_with_licence(
                    PackageAsset {
                        id: id.clone(),
                        kind: asset.kind,
                        format: asset.format,
                        role: asset.role,
                        bytes: &asset.bytes,
                        already_compressed: asset.already_compressed,
                    },
                    asset.licence.clone(),
                )
                .at(&asset.path)?;
        }
        Ok(())
    }
}

/// How `cs-pack build` runs: its thread count and its optional encoder cache. The output is the same whatever these are
/// (ARCH-031).
#[derive(Clone, Copy)]
pub(crate) struct Options<'a> {
    pub(crate) jobs: NonZeroUsize,
    pub(crate) cache: Option<&'a Cache>,
}

impl Default for Options<'_> {
    /// One thread and no cache.
    fn default() -> Self {
        Self {
            jobs: NonZeroUsize::MIN,
            cache: None,
        }
    }
}

pub(crate) fn package(
    folder: &Path,
    out: &Path,
    external_profile: Option<&Path>,
    store: &BlobStore,
    progress: &Progress,
) -> Result<BlobHash> {
    package_with(folder, out, external_profile, store, progress, Options::default())
        .map(|built| built.manifest_hash)
}

/// [`package`], with `options`.
pub(crate) fn package_with(
    folder: &Path,
    out: &Path,
    external_profile: Option<&Path>,
    store: &BlobStore,
    progress: &Progress,
    options: Options<'_>,
) -> Result<BuildReport> {
    let compiled = compile_with(
        folder,
        external_profile,
        store.limits(),
        progress,
        &package_settings,
        options,
    )?;
    progress.phase(Phase::Writing);
    let descriptor = folder.join("package.toml");
    let index = compiled.spec.index_path(out).at(&descriptor)?;
    let mut builder = PackageBuilder::new(store, compiled.spec.name.clone(), compiled.spec.version.clone());
    compiled.add_to(&mut builder)?;
    let (_, hash) = builder.build().at(&descriptor)?;
    fs::create_dir_all(files::parent(&index)).at(&index)?;
    files::write(&index, format!("{hash}\n").as_bytes())?;
    Ok(BuildReport {
        package: compiled.spec,
        manifest_hash: hash,
        index,
    })
}

/// Compile and validate a development folder with the package builder and keep its assets in memory.
///
/// Warnings found on the way are printed to standard error; [`load_folder_with`] sends them to a sink instead.
pub fn load_folder(
    folder: &Path,
    external_profile: Option<&Path>,
    limits: &Limits,
    supported: &SupportedFormats,
) -> Result<Resolver> {
    load_folder_with(folder, external_profile, limits, supported, None)
}

/// [`load_folder`], reporting to `sink` (ENG-164): a tool that embeds the loader has no standard error its user sees,
/// and a host may hold the standard error lock while it loads.
///
/// With `Some(sink)`, every warning the load finds (a missing string, a string template or placeholder problem, a
/// spawn area that leaves its terrain, and the like) goes to [`ProgressSink::diagnostic`], and the load writes nothing
/// to standard error. The sink also receives [`ProgressSink::start`] once, then the phases, the asset total and the
/// assets done as the folder compiles, as for [`build_package`](crate::build_package). With `None`, warnings are
/// printed to standard error, as [`load_folder`] prints them.
pub fn load_folder_with(
    folder: &Path,
    external_profile: Option<&Path>,
    limits: &Limits,
    supported: &SupportedFormats,
    sink: Option<Arc<dyn ProgressSink>>,
) -> Result<Resolver> {
    let progress = match sink {
        Some(sink) => Progress::reporting(Some(sink)),
        None => Progress::default(),
    };
    load(
        folder,
        external_profile,
        limits,
        supported,
        &package_settings,
        &progress,
    )
}

/// How a build encodes each texture source: given its asset ID and its package settings, the settings it is encoded
/// with. A package's own settings ([`package_settings`]) everywhere but a developer client's start-up, whose build
/// encodes developer previews (`dev_file::load_preview`, ENG-087).
type TextureSettings<'a> = &'a (dyn Fn(&AssetId, textures::Settings) -> textures::Settings + Sync);

/// A texture source's package settings, as `cs-pack build` and a release encode it.
fn package_settings(_: &AssetId, settings: textures::Settings) -> textures::Settings {
    settings
}

/// [`load_folder`], with each texture source encoded with `texture_settings`, reporting to `progress`.
fn load(
    folder: &Path,
    external_profile: Option<&Path>,
    limits: &Limits,
    supported: &SupportedFormats,
    texture_settings: TextureSettings<'_>,
    progress: &Progress,
) -> Result<Resolver> {
    progress.start();
    let compiled = compile_with(
        folder,
        external_profile,
        limits,
        progress,
        texture_settings,
        Options::default(),
    )?;
    let mut builder =
        PackageBuilder::in_memory(limits, compiled.spec.name.clone(), compiled.spec.version.clone());
    compiled.add_to(&mut builder)?;
    let (manifest, hash) = builder.build_manifest().at(&folder.join("package.toml"))?;
    let bytes = compiled
        .assets
        .into_iter()
        .map(|(id, asset)| (id, asset.bytes))
        .collect();
    Resolver::from_memory(manifest, hash, bytes, supported).at(folder)
}

#[cfg(test)]
fn compile(
    folder: &Path,
    external_profile: Option<&Path>,
    limits: &Limits,
    progress: &Progress,
) -> Result<CompiledPackage> {
    compile_with(
        folder,
        external_profile,
        limits,
        progress,
        &package_settings,
        Options::default(),
    )
}

/// Compile and validate a development folder, with each texture source encoded with `texture_settings`, on the threads
/// and with the cache of `options`.
fn compile_with(
    folder: &Path,
    external_profile: Option<&Path>,
    limits: &Limits,
    progress: &Progress,
    texture_settings: TextureSettings<'_>,
    options: Options<'_>,
) -> Result<CompiledPackage> {
    let descriptor = folder.join("package.toml");
    let PackageToml {
        name,
        version,
        depends,
        overlays,
        remove,
        kinds: kind_rules,
        roles,
        textures: texture_rules,
        meshes: mesh_rules,
        audio: audio_settings,
        licences,
    } = PackageToml::read(&descriptor, limits)?;
    let spec = PackageSpec { name, version };
    spec.check_name().at(&descriptor)?;
    let depends = depends.into_list();
    audio_settings.validate().at(&descriptor)?;
    // The `both` globs alone, marked client: a match tells an explicit `both` from the default (PKG-034).
    let declared_both = FolderRules::new(
        FolderRuleTable::default(),
        roles
            .get("both")
            .map(|globs| FolderRuleTable::from([("client".to_owned(), globs.clone())]))
            .unwrap_or_default(),
    )
    .at(&descriptor)?;
    let rules = FolderRules::new(kind_rules, roles).at(&descriptor)?;
    let texture_rules = textures::Rules::new(texture_rules).at(&descriptor)?;
    let mesh_rules = meshes::Rules::new(mesh_rules).at(&descriptor)?;
    let licences = font::Rules::new(licences).at(&descriptor)?;
    let terrain_sources = terrain::Sources::discover(folder, limits)?;
    let walk_sources = walk_grid::Sources::discover(folder, limits)?;
    let inputs = inputs(
        folder,
        limits,
        (&rules, &declared_both),
        &terrain_sources,
        &walk_sources,
        &audio_settings,
    )?;
    progress.total(inputs.len());
    let has_profile = inputs.keys().any(|id| id.as_str().starts_with(PROFILE_PREFIX));
    let first_table = inputs
        .values()
        .find(|input| matches!(input.kind.validator, Validator::Table));
    let mut profile_source = MemorySource::new().with_deferred_references();
    for (id, input) in inputs
        .iter()
        .filter(|(id, _)| id.as_str().starts_with(PROFILE_PREFIX))
    {
        profile_source.insert(id.as_str(), files::read(&input.path, source_size(id, limits))?);
    }
    let mut bytes = BTreeMap::new();
    let mut event_sets = EventAssets::new();
    for (id, input) in inputs
        .iter()
        .filter(|(_, input)| input.kind.asset_kind == AssetKind::Events)
    {
        let data = files::read(&input.path, limits.max_asset_size.min(events::MAX_BYTES as u64))?;
        let set = server_validation::read_events(id, input.role, &data).at(&input.path)?;
        event_sets.insert(id.clone(), set);
        bytes.insert(id.clone(), data);
    }
    let (profile, event_exports) = if has_profile {
        tables::load_profile(Some(&profile_source), &event_sets, progress).at(folder)?
    } else if let Some(input) = first_table {
        let profile_folder = external_profile.ok_or_else(|| {
            format!(
                "{}: a package with tables without a profile requires --profile <folder>",
                shown(&input.path)
            )
        })?;
        load_external_profile(profile_folder, &depends, limits, &event_sets, progress)?
    } else if let Some(profile_folder) =
        external_profile.filter(|_| walk_sources.has_generated() || !event_sets.is_empty())
    {
        load_external_profile(profile_folder, &depends, limits, &event_sets, progress)?
    } else {
        tables::load_profile(None, &event_sets, progress)?
    };

    // Profile sources are taken out first, so that compiling an output changes no shared state.
    let mut preloaded = BTreeMap::new();
    for (id, input) in &inputs {
        if matches!(
            input.kind.validator,
            Validator::Script | Validator::Profile | Validator::Raw
        ) && let Some(data) = profile_source.remove(id.as_str())
        {
            preloaded.insert(id.clone(), data);
        }
    }
    let compiler = Compiler {
        folder,
        limits,
        inputs: &inputs,
        profile: &profile,
        rules: (&texture_rules, &mesh_rules, &audio_settings),
        sources: (&terrain_sources, &walk_sources),
        texture_settings,
        cache: options.cache,
        preloaded: &preloaded,
    };
    let mut side = SideOutputs::default();
    progress.advance(event_sets.len());
    // Stage 0 outputs need no other output and compile in parallel, taken back in input order. Zone recipes need the
    // final terrain and GLBs, and walk recipes also the final zones: those stages follow, one output at a time.
    let first: Vec<_> = inputs.iter().filter(|(_, input)| stage(input) == 0).collect();
    let mut first_bytes = Vec::new();
    parallel::ordered(
        &first,
        options.jobs,
        |&(id, input)| {
            let held = Progress::holding();
            let result = compiler
                .compile(id, input, &bytes, &held)
                .map_err(|error| error.to_string());
            (result, held)
        },
        |&(id, input), (result, held)| {
            progress.phase(phase(input));
            progress.replay(held);
            if let Some((data, extra)) = result? {
                side.add(id, input, extra, (&inputs, limits, progress))?;
                first_bytes.push((id.clone(), data));
                progress.advance(1);
            }
            Ok(())
        },
    )?;
    bytes.extend(first_bytes);
    for pass in 1..=2 {
        for (id, input) in inputs.iter().filter(|(_, input)| stage(input) == pass) {
            progress.phase(phase(input));
            if let Some((data, extra)) = compiler.compile(id, input, &bytes, progress)? {
                side.add(id, input, extra, (&inputs, limits, progress))?;
                bytes.insert(id.clone(), data);
                progress.advance(1);
            }
        }
    }
    let SideOutputs {
        unchecked,
        generated,
        effect_locations,
        server_zones,
    } = side;
    progress.phase(Phase::Tables);
    let external_assets = !depends.is_empty() || !overlays.is_empty();
    check_local_refs(
        &inputs,
        &bytes,
        (
            &unchecked,
            &server_data::Assets {
                zones: &server_zones,
                events: &event_sets,
                event_exports: &event_exports,
                // FXR-098: with the profile in another package, its events are checked at release composition.
                profile_events: has_profile || !external_assets,
            },
        ),
        &profile,
        limits,
        |id| {
            inputs
                .get(id)
                .map(|input| (input.kind.asset_kind, input.role))
                .or_else(|| {
                    generated
                        .get(id)
                        .map(|(input, _)| (AssetKind::Texture, input.role))
                })
        },
        (external_assets, progress),
    )?;
    if !external_assets {
        required_strings::warn_missing(
            &profile,
            inputs
                .iter()
                .filter(|(_, input)| input.kind.asset_kind == AssetKind::Strings)
                .filter_map(|(id, _)| Some((id, bytes.get(id)?.as_slice()))),
            progress,
        )?;
    }
    // STR-005A (Q-1723), for source tables and compiled ones alike: a translation only repeats the default
    // language's declarations.
    crate::validate::strings::check_declarations(
        &cs_formats::strings::language_key(cs_profile::engine::fonts::default_language(&profile))?,
        inputs
            .iter()
            .filter(|(_, input)| input.kind.asset_kind == AssetKind::Strings)
            .filter_map(|(id, input)| Some((&input.source, id, bytes.get(id)?.as_slice()))),
        !external_assets,
    )?;
    // FXF-013 and PKG-091: effect bundles, plugs and glows, with local targets checked and absent ones deferred
    // to release composition.
    for (id, input) in inputs
        .iter()
        .filter(|(_, input)| matches!(input.kind.validator, Validator::Effect))
    {
        let data = bytes.get(id).ok_or_else(|| format!("{id}: missing asset data"))?;
        let resolve = |target: &str| {
            let target_id = target.parse::<AssetId>().ok()?;
            if let Some(input) = inputs.get(&target_id) {
                let data = bytes.get(&target_id)?;
                Some(kinds::effect_target(target, input.kind.asset_kind, data))
            } else {
                generated
                    .contains_key(&target_id)
                    .then_some(cs_formats::effect::Asset::Texture)
            }
        };
        if let Some(locations) = effect_locations.get(id) {
            locations.validate(&input.path, data, resolve)?;
        } else {
            kinds::validate_effect(
                id.as_str(),
                &input.path,
                data,
                cs_formats::effect::ReferenceScope::Package,
                resolve,
            )?;
        }
    }
    characters::check_local_refs(&inputs, &bytes)?;

    let mut assets = BTreeMap::new();
    for (id, (input, bytes)) in generated {
        assets.insert(
            id,
            CompiledAsset {
                path: input.path.clone(),
                kind: AssetKind::Texture,
                format: texture::FORMAT_VERSION as u32,
                role: input.role,
                bytes,
                already_compressed: true,
                licence: None,
            },
        );
    }
    let input_ids: std::collections::BTreeSet<AssetId> = inputs.keys().cloned().collect();
    for (id, input) in inputs {
        // PKG-084: every matching asset carries its licence, whatever its kind; STR-024 adds checks for fonts.
        let licence = if input.kind.asset_kind == AssetKind::Font {
            let licence = licences.require(&input.source).at(&input.path)?;
            if licence.as_str() == "OFL-1.1" {
                let text = font::ofl_text_for(&id);
                if !text
                    .parse::<AssetId>()
                    .is_ok_and(|text| input_ids.contains(&text) || assets.contains_key(&text))
                {
                    return Err(format!(
                        "{}: an OFL-1.1 font needs its licence text {text} in the same folder (STR-024)",
                        shown(&input.path)
                    )
                    .into());
                }
            }
            Some(licence)
        } else {
            licences.find(&input.source)
        };
        let data = bytes
            .remove(&id)
            .ok_or_else(|| format!("{id}: missing asset data"))?;
        let already_compressed = matches!(input.kind.validator, Validator::Audio)
            || (matches!(input.kind.validator, Validator::Texture) && !id.as_str().ends_with(".cstexseq"));
        let format = kinds::asset_format(&input.kind, &data).at(&input.path)?;
        assets.insert(
            id,
            CompiledAsset {
                path: input.path,
                kind: input.kind.asset_kind,
                format,
                role: input.role,
                bytes: data,
                already_compressed,
                licence,
            },
        );
    }
    if has_profile && profile.structured_file(CURSORS_FILE).is_some() {
        let cursor_map = &profile.front_data().cursors;
        if let Some(nations) = assets.get(&"tables/nations.cstbl".parse::<AssetId>()?) {
            let schema = tables::schema(profile.tables(), "nations")?;
            let table = Table::from_bytes_with(&nations.bytes, &tables::options(limits, schema))?;
            let ids: Vec<_> = table
                .rows()
                .filter_map(|row| match row.key() {
                    table::KeyRef::U32(id) => Some(id),
                    _ => None,
                })
                .collect();
            cursor_map.validate_nations(&ids)?;
        } else if !external_assets {
            cursor_map.validate_nations(&[front::DEFAULT_NATION])?;
        }
        cursor_map.validate_images(|image| match assets.get(&image.asset) {
            Some(asset) if asset.kind == AssetKind::Texture && asset.role != Role::Server => {
                image.decode(&asset.bytes).map(|_| ())
            }
            Some(_) => Err(format!("image {} must be a client texture asset", image.asset)),
            None if external_assets => Ok(()),
            None => Err(format!("missing texture asset {}", image.asset)),
        })?;
    }
    kinds::record_highest_versions(assets.values_mut().map(|asset| (asset.kind, &mut asset.format)));
    Ok(CompiledPackage {
        spec,
        profile_api: profile.manifest().map(|manifest| manifest.profile_api.major),
        depends,
        overlays,
        remove,
        assets,
    })
}

/// Zone recipes need the final terrain and GLBs (stage 1); walk recipes also need the final zones (stage 2).
fn stage(input: &Input) -> u8 {
    match input.source.as_str() {
        path if path.ends_with(walk_grid::SOURCE_SUFFIX) => 2,
        path if path.ends_with(zone::SOURCE_SUFFIX) => 1,
        _ => 0,
    }
}

fn phase(input: &Input) -> Phase {
    match input.kind.validator {
        Validator::Glb | Validator::Animation => Phase::Meshes,
        Validator::Texture | Validator::Terrain => Phase::Textures,
        Validator::Table => Phase::Tables,
        _ => Phase::Reading,
    }
}

/// What compiling one input yields besides its bytes, added to the package in input order.
enum Extra {
    None,
    Unchecked(Vec<UncheckedSourceRef>),
    Textures(Vec<(AssetId, Vec<u8>)>),
    ServerZone(Box<ZoneServer>),
    EffectLocations(effect::ReferenceLocations),
}

/// The side outputs of compiled inputs, gathered in input order.
#[derive(Default)]
struct SideOutputs<'a> {
    unchecked: Vec<UncheckedSourceRef>,
    generated: BTreeMap<AssetId, (&'a Input, Vec<u8>)>,
    effect_locations: BTreeMap<AssetId, effect::ReferenceLocations>,
    server_zones: BTreeMap<AssetId, Arc<ZoneServer>>,
}

impl<'a> SideOutputs<'a> {
    fn add(
        &mut self,
        id: &AssetId,
        input: &'a Input,
        extra: Extra,
        (inputs, limits, progress): (&BTreeMap<AssetId, Input>, &Limits, &Progress),
    ) -> Result<()> {
        match extra {
            Extra::None => {}
            Extra::Unchecked(references) => self.unchecked.extend(references),
            Extra::Textures(textures) => {
                let texture_count = textures.len();
                for (id, texture) in textures {
                    if let Some(previous) = inputs.get(&id) {
                        return Err(format!(
                            "{} and {} both produce asset {id}",
                            shown(&input.path),
                            shown(&previous.path)
                        )
                        .into());
                    }
                    check_count(inputs.len() + self.generated.len() + 1, limits, &input.path)?;
                    if self.generated.insert(id.clone(), (input, texture)).is_some() {
                        return Err(
                            format!("{}: duplicate generated texture {id}", shown(&input.path)).into(),
                        );
                    }
                }
                progress.total(inputs.len() + self.generated.len());
                progress.advance(texture_count);
            }
            Extra::ServerZone(server) => {
                self.server_zones.insert(id.clone(), Arc::from(server));
            }
            Extra::EffectLocations(locations) => {
                self.effect_locations.insert(id.clone(), locations);
            }
        }
        Ok(())
    }
}

/// What compiling any one input of a package needs, shared by the threads of a build.
struct Compiler<'a> {
    folder: &'a Path,
    limits: &'a Limits,
    inputs: &'a BTreeMap<AssetId, Input>,
    profile: &'a Profile,
    rules: (&'a textures::Rules, &'a meshes::Rules, &'a AudioSettings),
    sources: (&'a terrain::Sources, &'a walk_grid::Sources),
    texture_settings: TextureSettings<'a>,
    cache: Option<&'a Cache>,
    /// The bytes of profile sources, which the profile loader validated.
    preloaded: &'a BTreeMap<AssetId, Vec<u8>>,
}

impl Compiler<'_> {
    /// Compile and validate one input, given the outputs of the earlier stages in `compiled`. `None` for an event set,
    /// read before the profile was loaded.
    fn compile(
        &self,
        id: &AssetId,
        input: &Input,
        compiled: &BTreeMap<AssetId, Vec<u8>>,
        progress: &Progress,
    ) -> Result<Option<(Vec<u8>, Extra)>> {
        let Self {
            folder,
            limits,
            inputs,
            profile,
            rules: (texture_rules, mesh_rules, audio_settings),
            sources: (terrain_sources, walk_sources),
            ..
        } = *self;
        let mut extra = Extra::None;
        let data = match input.kind.validator {
            Validator::Table => {
                let name = kinds::table_name(id.as_str()).ok_or_else(|| {
                    format!(
                        "{}: a table must use the asset ID tables/<name>.cstbl",
                        shown(&input.path)
                    )
                })?;
                let schema = tables::schema(profile.tables(), name).at(&input.path)?;
                let mut data = files::read(&input.path, limits.max_asset_size)?;
                if let Some(format) = input.table_source {
                    let compiled =
                        tables::compile(schema, input.source.as_str(), &data, name, format, limits)?;
                    extra = Extra::Unchecked(
                        compiled
                            .unchecked
                            .into_iter()
                            .filter(|reference| {
                                !matches!(&reference.target, RefTarget::Key { table, .. }
                                    if table == cs_profile::engine::items::ITEMS
                                        && cs_profile::engine::item_server::is_item_number_reference(name, &reference.column_name))
                            })
                            .collect(),
                    );
                    data = compiled.bytes;
                }
                table::validate_with(&data, &tables::options(limits, schema)).at(&input.path)?;
                data
            }
            Validator::Texture => {
                let data = files::read(&input.path, limits.max_asset_size)?;
                if let Some(format) = input.texture_source {
                    let settings =
                        (self.texture_settings)(&input.source, texture_rules.for_source(&input.source));
                    // The KTX2 writer runs the full texture validator before returning; a cached output runs it too.
                    let encode = || textures::encode(&data, &input.source, format, settings);
                    match self.cache {
                        Some(cache) => cache.get_or_encode(
                            &Cache::key(
                                "texture",
                                &(format!("{format:?}"), settings),
                                &input.source,
                                &data,
                            )?,
                            progress,
                            |output| Ok(texture::validate(output)?),
                            encode,
                        ),
                        None => encode(),
                    }
                    .at(&input.path)?
                } else {
                    if id.as_str().ends_with(".cstexseq") {
                        texture::sequence::validate(&data).at(&input.path)?;
                    } else {
                        texture::validate(&data).at(&input.path)?;
                    }
                    data
                }
            }
            Validator::Glb => meshes::build(
                files::read(&input.path, limits.max_asset_size)?,
                &input.source,
                input.kind.asset_kind,
                mesh_rules.for_source(&input.source),
                limits.max_asset_size,
                progress,
            )
            .at(&input.path)?,
            Validator::Animation => {
                let data = files::read(&input.path, limits.max_asset_size)?;
                let source = input.source.as_str();
                if source.ends_with(".timeline.glb")
                    || (data.starts_with(b"glTF") && !source.ends_with(".csclips"))
                {
                    meshes::build(
                        data,
                        &input.source,
                        input.kind.asset_kind,
                        mesh_rules.for_source(&input.source),
                        limits.max_asset_size,
                        progress,
                    )
                    .at(&input.path)?
                } else {
                    if matches!(
                        character::validate_animation(&data).at(&input.path)?,
                        AnimationInfo::Timeline(_)
                    ) {
                        return Err(
                            format!("{}: expected a clip table in .csclips", shown(&input.path)).into(),
                        );
                    }
                    data
                }
            }
            Validator::Plug => {
                let data = files::read(&input.path, limits.max_asset_size)?;
                plug::validate(&data).at(&input.path)?;
                data
            }
            Validator::Character => {
                let data = files::read(&input.path, limits.max_asset_size)?;
                descriptor::validate(&data).at(&input.path)?;
                data
            }
            Validator::Terrain if input.source.as_str().ends_with(terrain::SOURCE_SUFFIX) => {
                let (data, textures) = terrain_sources
                    .build(folder, &input.source, limits.max_asset_size)
                    .at(&input.path)?;
                extra = Extra::Textures(textures);
                data
            }
            Validator::Terrain => {
                let data = files::read(&input.path, limits.max_asset_size)?;
                cs_formats::terrain::validate(&data).at(&input.path)?;
                data
            }
            Validator::Zone if stage(input) == 1 => zone::build(
                &files::read(&input.path, limits.max_asset_size)?,
                inputs,
                compiled,
                limits.max_asset_size,
            )
            .at(&input.path)?,
            Validator::Zone if stage(input) == 2 => {
                check_walk_role(id, input)?;
                walk_sources
                    .build(
                        folder,
                        &input.source,
                        &zone::Assets { inputs, compiled },
                        profile,
                        limits.max_asset_size,
                    )
                    .at(&input.path)?
            }
            Validator::Zone => {
                let data = files::read(&input.path, limits.max_asset_size)?;
                if id.as_str().ends_with(zone_server::SUFFIX) {
                    let server = server_validation::read(id, input.role, &data).at(&input.path)?;
                    server_validation::check_switch_states(id, &server).at(&input.path)?;
                    extra = Extra::ServerZone(Box::new(server));
                } else if id.as_str().ends_with(walk::SUFFIX) {
                    check_walk_role(id, input)?;
                    walk::validate(&data).at(&input.path)?;
                } else if id.as_str().ends_with(".cszone") {
                    cs_formats::zone::validate(&data).at(&input.path)?;
                } else {
                    return Err(format!("{}: unsupported zone asset extension", shown(&input.path)).into());
                }
                data
            }
            Validator::Events => return Ok(None), // Read before loading the profile to find event rule names.
            Validator::Environment => {
                let data = files::read(&input.path, limits.max_asset_size)?;
                // ENV-010 times of day are checked against the profile's day length (ENV-001).
                let day_length = profile
                    .int(cs_profile::engine::environment::DAY_LENGTH)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(cs_profile::engine::environment::DEFAULT_DAY_LENGTH);
                cs_formats::environment::validate(id.as_str(), &data, day_length).at(&input.path)?;
                data
            }
            Validator::Audio => {
                let max = audio_input_size(input.audio_source, limits.max_asset_size);
                let data = files::read(&input.path, max)?;
                if let Some(format) = input.audio_source {
                    let bitrate = audio_settings.bitrate(input.kind.asset_kind);
                    // The Opus encoder validates its output before returning; a cached output is validated too.
                    let encode = || audio::encode_opus(&data, &input.source, format, bitrate);
                    match self.cache {
                        Some(cache) => cache.get_or_encode(
                            &Cache::key("opus", &(format!("{format:?}"), bitrate), &input.source, &data)?,
                            progress,
                            |output| Ok(cs_formats::audio::validate(output).map(drop)?),
                            encode,
                        ),
                        None => encode(),
                    }
                    .at(&input.path)?
                } else {
                    kinds::validate_audio(id, &data).at(&input.path)?;
                    data
                }
            }
            Validator::Standalone { .. } if strings::is_source(input) => strings::compile(
                input,
                &files::read(&input.path, limits.max_asset_size)?,
                limits.max_asset_size,
                progress,
            )
            .at(&input.path)?,
            Validator::Standalone { build, .. } => {
                build(id, files::read(&input.path, limits.max_asset_size)?, progress).at(&input.path)?
            }
            Validator::Script => {
                let data = match self.preloaded.get(id) {
                    Some(data) => data.clone(),
                    None => files::read(&input.path, limits.max_asset_size)?,
                };
                std::str::from_utf8(&data).at(&input.path)?;
                data
            }
            Validator::Effect if input.source.as_str().ends_with(cs_formats::effect::SOURCE_SUFFIX) => {
                let (data, locations) =
                    effect::compile(&input.path, &files::read(&input.path, limits.max_asset_size)?)?;
                extra = Extra::EffectLocations(locations);
                data
            }
            // FXF-013: effect references are checked once every asset's bytes are known.
            Validator::Effect => files::read(&input.path, limits.max_asset_size)?,
            Validator::Profile | Validator::Raw => {
                if id.as_str().starts_with(PROFILE_PREFIX) {
                    // These exact bytes were validated together by the profile loader.
                    self.preloaded
                        .get(id)
                        .cloned()
                        .ok_or_else(|| format!("{id}: missing profile data"))?
                } else {
                    files::read(&input.path, limits.max_asset_size)?
                }
            }
        };
        Ok(Some((data, extra)))
    }
}

fn inputs(
    folder: &Path,
    limits: &Limits,
    (rules, declared_both): (&FolderRules, &FolderRules),
    terrain_sources: &terrain::Sources,
    walk_sources: &walk_grid::Sources,
    audio_settings: &AudioSettings,
) -> Result<BTreeMap<AssetId, Input>> {
    let mut inputs: BTreeMap<AssetId, Input> = BTreeMap::new();
    walk(folder, "", &mut |path, source| -> Result<()> {
        if terrain_sources.is_image(&source) || walk_sources.is_image(&source) {
            return Ok(());
        }
        check_count(inputs.len() + 1, limits, &path)?;
        let world = if let Some(stem) = source.as_str().strip_suffix(terrain::SOURCE_SUFFIX) {
            Some(format!("{stem}.csterrain").parse::<AssetId>().at(&path)?)
        } else if let Some(stem) = source.as_str().strip_suffix(zone::SOURCE_SUFFIX) {
            Some(format!("{stem}.cszone").parse::<AssetId>().at(&path)?)
        } else if let Some(stem) = source.as_str().strip_suffix(walk_grid::SOURCE_SUFFIX) {
            Some(format!("{stem}{}", walk::SUFFIX).parse::<AssetId>().at(&path)?)
        } else {
            None
        };
        let asset_kind = rules.kind_for(world.as_ref().unwrap_or(&source)).ok_or_else(|| {
            format!(
                "{}: unknown asset kind, add a matching [kinds] rule in package.toml",
                shown(&path)
            )
        })?;
        let kind = kinds::get(asset_kind).ok_or_else(|| no_validator(&path, asset_kind))?;
        if asset_kind == AssetKind::Mesh && !source.as_str().ends_with(".glb") {
            return Err(no_validator(&path, asset_kind).into());
        }
        if matches!(kind.validator, Validator::Profile) && !source.as_str().starts_with(PROFILE_PREFIX) {
            return Err(format!("{}: a profile asset must be under profile/", shown(&path)).into());
        }
        let compiled = world
            .or(effect::compiled_id(&source).at(&path)?)
            .or(strings::compiled_id(asset_kind, &source).at(&path)?);
        let (mut id, table_source) = match (compiled, kinds::table_source(source.as_str())) {
            (Some(id), _) => (id, None),
            (None, Some((name, format))) => (
                cs_profile::compiled_table_id(name).parse().at(&path)?,
                Some(format),
            ),
            (None, None) => (source.clone(), None),
        };
        let role = if source.as_str() == CURSORS_FILE {
            if asset_kind != AssetKind::Profile {
                return Err(format!("{CURSORS_FILE}: expected a profile asset").into());
            }
            Role::Client
        } else if cs_server_data::profiles::is_world_file(source.as_str()) {
            // PKG-034 (Q-1532): server whatever the package declares; an explicit both or client is refused.
            let declared = match rules.role_for(&source) {
                Role::Both if declared_both.role_for(&source) != Role::Client => None,
                role => Some(role),
            };
            cs_server_data::profiles::world_file_role(source.as_str(), declared)
                .at(&path)?
                .unwrap_or(Role::Server)
        } else if source.as_str() == WORLD_WEATHER_FILE {
            WORLD_WEATHER_ROLE
        } else if matches!(kind.validator, Validator::Table)
            && let Some(required) = kinds::table_name(id.as_str()).and_then(npcs::table_role)
        {
            required
        } else if source.as_str().ends_with(walk_grid::SOURCE_SUFFIX) {
            rules.role_for(&id)
        } else {
            rules.role_for(&source)
        };
        let mut texture_source = None;
        if let Some((format, encoded)) = TextureSource::resolve(&source).at(&path)? {
            id = encoded;
            texture_source = Some(format);
        }
        let mut audio_source = None;
        if matches!(kind.validator, Validator::Audio)
            && let Some((format, encoded)) =
                AudioSource::resolve(&source, audio_settings.encode_flac).at(&path)?
        {
            id = encoded;
            audio_source = Some(format);
        }
        if let Some(previous) = inputs.get(&id) {
            return Err(format!(
                "{} and {} both produce asset {id}",
                shown(&path),
                shown(&previous.path)
            )
            .into());
        }
        let mut max = source_size(&source, limits);
        if matches!(kind.validator, Validator::Audio) {
            max = audio_input_size(audio_source, max);
        }
        files::check_file(&fs::symlink_metadata(&path).at(&path)?, max).at(&path)?;
        inputs.insert(
            id,
            Input {
                source,
                path,
                kind,
                role,
                table_source,
                texture_source,
                audio_source,
            },
        );
        Ok(())
    })?;
    Ok(inputs)
}

fn check_walk_role(id: &AssetId, input: &Input) -> Result<()> {
    if input.role != Role::Server {
        return Err(format!(
            "{id}: {} requires role server (found {})",
            walk::SUFFIX,
            input.role
        ))
        .at(&input.path);
    }
    Ok(())
}

fn source_size(id: &AssetId, limits: &Limits) -> u64 {
    if id.as_str().starts_with(PROFILE_PREFIX) {
        limits.max_asset_size.min(MAX_FILE_BYTES as u64)
    } else {
        limits.max_asset_size
    }
}

fn audio_input_size(source: Option<AudioSource>, max: u64) -> u64 {
    if source == Some(AudioSource::Wav) {
        max
    } else {
        max.min(MAX_AUDIO_BYTES as u64)
    }
}

fn load_external_profile(
    folder: &Path,
    dependencies: &[PackageDependency],
    limits: &Limits,
    events: &EventAssets,
    progress: &Progress,
) -> Result<(Profile, std::collections::BTreeSet<String>)> {
    let path = folder.join("package.toml");
    let package = PackageToml::read(&path, limits)?;
    if !dependencies
        .iter()
        .any(|dependency| dependency.name == package.name && dependency.requirement.matches(&package.version))
    {
        return Err(format!(
            "{}: --profile package {}@{} must match a dependency in package.toml",
            shown(&path),
            package.name,
            package.version
        )
        .into());
    }

    let dir = folder.join("profile");
    if !fs::symlink_metadata(&dir).at(&dir)?.is_dir() {
        return Err(format!("{}: expected a profile directory", shown(&dir)).into());
    }
    let mut files = BTreeMap::new();
    walk(&dir, PROFILE_PREFIX, &mut |path, id| -> Result<()> {
        check_count(files.len() + 1, limits, &path)?;
        files::check_file(&fs::symlink_metadata(&path).at(&path)?, source_size(&id, limits)).at(&path)?;
        files.insert(id, path);
        Ok(())
    })?;
    let mut source = MemorySource::new().with_deferred_references();
    for (id, path) in files {
        source.insert(id.as_str(), files::read(&path, source_size(&id, limits))?);
    }
    tables::load_profile(Some(&source), events, progress).at(folder)
}

fn check_count(count: usize, limits: &Limits, path: &Path) -> Result<()> {
    if count > limits.max_assets_per_package {
        return Err(cs_pack_core::Error::LimitExceeded {
            limit: Limit::AssetsPerPackage,
            actual: count as u64,
            maximum: limits.max_assets_per_package as u64,
        })
        .at(path);
    }
    Ok(())
}

fn no_validator(path: &Path, kind: AssetKind) -> String {
    format!("{}: no validator for kind {kind} in this build", shown(path))
}

fn check_local_refs(
    inputs: &BTreeMap<AssetId, Input>,
    bytes: &BTreeMap<AssetId, Vec<u8>>,
    (refs, server_data): (&[UncheckedSourceRef], &server_data::Assets<'_>),
    profile: &Profile,
    limits: &Limits,
    asset: impl Fn(&AssetId) -> Option<(AssetKind, Role)>,
    (external_assets, progress): (bool, &Progress),
) -> Result<()> {
    let mut local_tables = BTreeMap::new();
    let mut tables_to_check = Vec::new();
    for (id, input) in inputs
        .iter()
        .filter(|(_, input)| input.kind.asset_kind == AssetKind::Table)
    {
        let name = kinds::table_name(id.as_str()).ok_or_else(|| format!("{id}: invalid table asset ID"))?;
        let schema = tables::schema(profile.tables(), name).at(&input.path)?;
        let data = bytes.get(id).ok_or_else(|| format!("{id}: missing table data"))?;
        let table = Table::from_bytes_with(data, &tables::options(limits, schema)).at(&input.path)?;
        if name == "sound" {
            check_sound_assets(&table, |id| asset(id).map(|(kind, _)| kind), external_assets)
                .at(&input.path)?;
        }
        local_tables.insert(name, table);
        if input.table_source.is_none() || npcs::table_role(name).is_some() {
            tables_to_check.push((input, name));
        }
    }
    use cs_profile::engine::familiar_profile;
    let skills = local_tables.get(cs_profile::engine::skill_server::SKILLS);
    if skills.is_some() || !external_assets {
        familiar_profile::validate_aim_skills(profile, |id| {
            skills.is_some_and(|table| table.get(id).is_some())
        })
        .at(Path::new(familiar_profile::FILE))?;
    }
    if let Some(icon) = profile.str("fam.skills.locked_icon") {
        let id: AssetId = icon.parse().at(Path::new(familiar_profile::FILE))?;
        match asset(&id) {
            Some((AssetKind::Texture, role)) if role != Role::Server => {}
            None if external_assets => {}
            _ => {
                return Err(format!(
                    "{}: fam.skills.locked_icon: expected a client-visible texture at {id}",
                    familiar_profile::FILE
                )
                .into());
            }
        }
    }
    for reference in refs {
        if let RefTarget::Key { table, key } = &reference.target
            && let Some(target) = local_tables.get(table.as_str())
            && target.find(key).is_none()
        {
            return Err(format!(
                "{}:{}: column {:?}: missing key {key} in table {table}",
                reference.file, reference.location, reference.column_name
            )
            .into());
        }
    }
    // ROM-042: the zones and NPC templates the package's own event rooms name, checked against the package's tables;
    // a package without the table leaves it to the release.
    {
        use cs_formats::table::KeyRef;
        use cs_profile::engine::{npcs::NPC_TEMPLATES, room_events, zone::ZONES};
        let known = |table: &str, id: u32| {
            local_tables
                .get(table)
                .is_none_or(|rows| rows.find(KeyRef::U32(id)).is_some())
        };
        room_events::validate_references(profile, |id| known(ZONES, id), |id| known(NPC_TEMPLATES, id))?;
    }
    // Check visible war definitions from the package or its --profile dependency.
    let check_war_refs =
        !external_assets || matches!(profile.origin("war.definitions"), Some(Origin::File(_)));
    for (input, name) in tables_to_check {
        if let Some(table) = local_tables.get(name) {
            cs_profile::engine::companion_tables::validate_kind_references(
                input.source.as_str(),
                name,
                table,
                |target, id| {
                    local_tables
                        .get(target)
                        .map(|table| table.get(id))
                        .or_else(|| (!external_assets).then_some(None))
                },
            )?;
            cs_profile::engine::merchant_tables::validate_references(
                input.source.as_str(),
                name,
                table,
                |target, id| {
                    local_tables
                        .get(target)
                        .map(|table| table.get(id))
                        .or_else(|| (!external_assets).then_some(None))
                },
            )?;
            tables::check_refs(profile, input.source.as_str(), name, table, |target, key| {
                local_tables
                    .get(target)
                    .map(|table| table.find(key).is_some())
                    .or_else(|| {
                        (!external_assets
                            && npcs::table_role(name).is_some()
                            && !cs_profile::engine::companion_tables::contains(name)
                            && !cs_profile::engine::companion_tables::contains(target))
                        .then(|| front::is_default_table_key(target, key))
                    })
            })?;
            tables::check_item_numbers(
                profile,
                input.source.as_str(),
                name,
                table,
                |target| local_tables.get(target),
                progress,
            )?;
            if name == "quest_steps" && !external_assets {
                use cs_profile::engine::items::{ITEM_VARIANTS, ITEMS};
                c6::validate_quest_item_references(
                    profile,
                    input.source.as_str(),
                    table,
                    local_tables.get(ITEMS),
                    local_tables.get(ITEM_VARIANTS),
                )?;
            }
            if check_war_refs && matches!(name, "war_waves" | "war_objectives") {
                c6::validate_war_references(profile, input.source.as_str(), table)?;
            }
        }
    }
    for (name, table) in &local_tables {
        tables::check_reference_schemas(
            &cs_profile::compiled_table_id(name),
            name,
            table.schema(),
            |target| local_tables.get(target).map(Table::schema),
        )?;
    }
    server_validation::References {
        zones: local_tables.get(cs_profile::engine::zone::ZONES),
        npc_templates: local_tables.get(npcs::NPC_TEMPLATES),
        external_assets,
        edge_margin: cs_profile::engine::terrain::TerrainSettings::from_profile(profile).edge_margin,
        asset: &asset,
    }
    .check_files(
        server_data.zones,
        |id| Ok(bytes.get(id).map(|data| data.as_slice().into())),
        progress,
    )?;
    server_data.check(
        profile,
        |name| local_tables.get(name),
        inputs
            .iter()
            .filter(|(_, input)| input.kind.asset_kind == AssetKind::Strings)
            .map(|(id, _)| id),
        |id| {
            bytes
                .get(id)
                .map(|data| data.as_slice().into())
                .ok_or_else(|| format!("{id}: missing string data").into())
        },
        external_assets,
        progress,
    )
}

fn check_sound_assets(
    table: &Table,
    asset_kind: impl Fn(&AssetId) -> Option<AssetKind>,
    external_assets: bool,
) -> Result<()> {
    for row in table.rows() {
        let asset = match row.get("asset") {
            Some(Value::Asset(asset)) => asset,
            Some(Value::Null) => continue,
            _ => return Err(format!("row {} column \"asset\": expected an asset ID", row.key()).into()),
        };
        let id = asset.parse()?;
        let issue = match asset_kind(&id) {
            Some(AssetKind::Sound | AssetKind::Music) => continue,
            Some(kind) => format!("expected sound or music at {id}, found {kind}"),
            None if external_assets => continue,
            None => format!("missing sound or music asset {id}"),
        };
        return Err(format!("row {} column \"asset\": {issue}", row.key()).into());
    }
    Ok(())
}

#[cfg(test)]
mod cursor_tests {
    use cs_formats::texture::{
        ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    };

    use super::*;

    fn cursor_texture(width: u32, format: PixelFormat) -> Vec<u8> {
        let (bw, bh, block_bytes) = format.block_layout();
        texture::write(&WriteTexture {
            info: TextureInfo {
                width,
                height: 32,
                shape: TextureShape::D2,
                payload: Payload::Native(format),
                color_space: ColorSpace::Srgb,
                color_primaries: 1,
                premultiplied_alpha: false,
                metadata: Default::default(),
            },
            supercompression: Supercompression::None,
            levels: &[&vec![
                0;
                (width.div_ceil(bw) * 32u32.div_ceil(bh) * block_bytes)
                    as usize
            ]],
            global_data: &[],
        })
        .unwrap()
    }

    #[test]
    fn t_uis_06_build_checks_cursor_map_against_compiled_assets() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for folder in ["profile/ui", "tables", "cursors"] {
            fs::create_dir_all(dir.join(folder)).unwrap();
        }
        fs::write(dir.join("package.toml"), "name='demo'\nversion='1.0.0'").unwrap();
        fs::write(
            dir.join("profile/profile.toml"),
            "name='demo'\nversion='1.0.0'\nprofile_api='3.0'",
        )
        .unwrap();
        fs::write(dir.join("tables/nations.toml"), "[[row]]\nid=2\nname='ui.nation'").unwrap();
        for (file, side, format) in [
            ("small", 32, PixelFormat::Rgba8),
            ("wide", 129, PixelFormat::Rgba8),
            ("bc", 32, PixelFormat::Bc1Rgba),
        ] {
            fs::write(
                dir.join(format!("cursors/{file}.ktx2")),
                cursor_texture(side, format),
            )
            .unwrap();
        }
        let path = dir.join(CURSORS_FILE);
        fs::write(&path, "[shared]\nnormal='default'\nclick={image='cursors/small.ktx2',hotspot=[3,6]}\n[nations.2]\nnormal={shape='pointer'}").unwrap();
        let built = compile(dir, None, &Limits::default(), &Progress::default()).unwrap();
        assert_eq!(
            built.assets[&CURSORS_FILE.parse::<AssetId>().unwrap()].role,
            Role::Client
        );

        let frame = "{image='cursors/small.ktx2', time=0.05}";
        let too_many = format!(
            "[shared]\nskill_picked={{frames=[{}]}}",
            vec![frame; 17].join(",")
        );
        for (map, key) in [
            ("[extra]", "extra"),
            ("[shared]\nunknown='default'", "shared.unknown"),
            ("[shared]\nclick='hand'", "shared.click"),
            ("[nations.9]\nnormal='default'", "nations.9"),
            ("[shared]\nattack={image='cursors/bc.ktx2'}", "shared.attack"),
            ("[shared]\nclick={image='cursors/wide.ktx2'}", "shared.click"),
            (
                "[shared]\nclick={image='cursors/small.ktx2',hotspot=[32,0]}",
                "shared.click",
            ),
            ("[shared]\nclick={image='cursors/missing.ktx2'}", "shared.click"),
            ("[shared]\nclick={image='tables/nations.cstbl'}", "shared.click"),
            (
                "[shared]\nskill_picked={frames=[{image='cursors/small.ktx2',time=0}]}",
                "shared.skill_picked.frames.0.time",
            ),
            (&too_many, "shared.skill_picked.frames"),
        ] {
            fs::write(&path, map).unwrap();
            let error = compile(dir, None, &Limits::default(), &Progress::default())
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains(CURSORS_FILE) && error.contains(key), "{error}");
        }
    }

    #[test]
    fn inp_072_skc_074_forms_accept_null_and_check_present_look_refs() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::create_dir_all(dir.join("profile")).unwrap();
        fs::create_dir_all(dir.join("tables")).unwrap();
        fs::write(dir.join("package.toml"), "name='demo'\nversion='1.0.0'").unwrap();
        fs::write(
            dir.join("profile/profile.toml"),
            "name='demo'\nversion='1.0.0'\nprofile_api='3.0'",
        )
        .unwrap();
        fs::write(
            dir.join("tables/looks.toml"),
            "[[row]]\nid=7\ncharacter='looks/example.cschr'",
        )
        .unwrap();
        let forms = dir.join("tables/forms.toml");
        fs::write(&forms, "[[row]]\nid=1\n[[row]]\nid=2\nlook=7").unwrap();
        let compiled = compile(dir, None, &Limits::default(), &Progress::default()).unwrap();
        let mut source = MemorySource::new();
        for (id, asset) in compiled.assets {
            source.insert(id.as_str(), asset.bytes);
        }
        let (profile, _) =
            tables::load_profile(Some(&source), &EventAssets::new(), &Progress::default()).unwrap();
        let table = profile.front_data().creation.table("forms").unwrap();
        assert!(matches!(table.get(1_u32).unwrap().get("look"), Some(Value::Null)));
        assert!(matches!(
            table.get(2_u32).unwrap().get("look"),
            Some(Value::UInt(7))
        ));
        fs::write(&forms, "[[row]]\nid=1\nlook=8").unwrap();
        let error = compile(dir, None, &Limits::default(), &Progress::default())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("forms") && error.contains("look"), "{error}");
    }
    #[test]
    fn map_413_accepts_combined_shop_numbers_in_source_and_compiled_tables() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::create_dir_all(dir.join("profile")).unwrap();
        fs::create_dir_all(dir.join("tables")).unwrap();
        for (file, contents) in [
            (
                "package.toml",
                "name='demo'\nversion='1.0.0'\n[kinds]\ntable=['tables/shop_items.cstbl']\n[roles]\nserver=['tables/shop_items.cstbl']",
            ),
            (
                "profile/profile.toml",
                "name='demo'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['items']",
            ),
            ("profile/items.toml", "variant_divisor=10"),
            ("tables/items.csv", "id,name,variant_set\n20,test.tool,3\n"),
            ("tables/item_variants.csv", "id\n31\n"),
            ("tables/shops.csv", "id\n1\n"),
            ("tables/shop_items.csv", "shop,item,page,place\n1,21,0,0\n"),
        ] {
            fs::write(dir.join(file), contents).unwrap();
        }

        let compiled = compile(dir, None, &Limits::default(), &Progress::default()).unwrap();
        let source = dir.join("tables/shop_items.csv");
        fs::remove_file(&source).unwrap();
        let listing = compiled
            .assets
            .iter()
            .find(|(id, _)| id.as_str() == "tables/shop_items.cstbl")
            .unwrap();
        fs::write(dir.join("tables/shop_items.cstbl"), &listing.1.bytes).unwrap();
        compile(dir, None, &Limits::default(), &Progress::default()).unwrap();

        fs::write(dir.join("tables/item_variants.csv"), "id\n32\n").unwrap();
        let error = compile(dir, None, &Limits::default(), &Progress::default())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("column item: unknown item number 21"), "{error}");
    }

    #[test] // ITM-002A (Q-2198): production, form choice costs and preview entries name full item numbers.
    fn itm_002a_item_columns_accept_variant_numbers_and_refuse_unknown_ones() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let tables = ["production", "form_choices", "preview_items"];
        let assets = tables.map(|name| format!("'tables/{name}.cstbl'")).join(",");
        write_files(
            dir,
            &[
                (
                    "package.toml",
                    &format!(
                        "name='demo'\nversion='1.0.0'\n[kinds]\ntable=[{assets}]\n[roles]\n\
                         server=['tables/production.cstbl']\nboth=['tables/form_choices.cstbl']\n\
                         client=['tables/preview_items.cstbl']"
                    ),
                ),
                (
                    "profile/profile.toml",
                    "name='demo'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['items']",
                ),
                ("profile/items.toml", "variant_divisor=10"),
                (
                    "tables/items.csv",
                    "id,name,variant_set\n20,test.tool,3\n30,test.plain,\n",
                ),
                ("tables/item_variants.csv", "id\n31\n"),
                ("tables/skills.toml", "[[row]]\nid=1\nname='test.skill'"),
            ],
        );
        let rows = |production: u32, cast: u32, preview: [u32; 3]| {
            let [item, with, icon] = preview;
            write_files(
                dir,
                &[
                    (
                        "tables/production.csv",
                        &format!("code,index,item,weight\n1,0,{production},1\n"),
                    ),
                    (
                        "tables/form_choices.toml",
                        &format!("[[row]]\nid=1\nlist=1\nname='test.form'\nskill=1\ncast_item={cast}"),
                    ),
                    (
                        "tables/preview_items.toml",
                        &format!(
                            "[[row]]\nid=1\ntab=0\nsub_tab=0\nitem={item}\nwith=[30,{with}]\nicon={icon}\n\
                             name='test.entry'\norder=0"
                        ),
                    ),
                ],
            );
        };
        // Variant 1 of base 20 has its row (set 3 × 10 + 1); 30 is a base with no variant set.
        rows(21, 21, [21, 21, 21]);
        compile(dir, None, &Limits::default(), &Progress::default()).unwrap();
        for (production, cast, preview, expected) in [
            (
                22,
                21,
                [21, 21, 21],
                "production.csv: row key (1, 0), column item: unknown item number 22",
            ),
            (21, 31, [21, 21, 21], "column cast_item: unknown item number 31"),
            (21, 21, [22, 21, 21], "column item: unknown item number 22"),
            (21, 21, [21, 32, 21], "column with[1]: unknown item number 32"),
            (21, 21, [21, 21, 40], "column icon: unknown item number 40"),
        ] {
            rows(production, cast, preview);
            assert_refused(dir, None, expected);
        }
    }

    fn write_files(dir: &Path, files: &[(&str, &str)]) {
        for (file, contents) in files {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
    }

    fn compile_error(dir: &Path, profile: Option<&Path>) -> String {
        compile(dir, profile, &Limits::default(), &Progress::default())
            .err()
            .unwrap()
            .to_string()
    }

    fn assert_refused(dir: &Path, profile: Option<&Path>, expected: &str) {
        let error = compile_error(dir, profile);
        assert!(error.contains(expected), "{expected:?} not in {error}");
    }

    const DEMO_PROFILE: &str = "name='demo'\nversion='1.0.0'\nprofile_api='3.0'";

    // PKG-082, PKG-091: every source maps to one asset of a kind with a validator, under the right folder and role.
    #[test]
    fn pkg_082_build_refuses_sources_without_one_valid_asset() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let descriptor = |rules: &str| {
            fs::write(
                dir.join("package.toml"),
                format!("name='demo'\nversion='1.0.0'\n{rules}"),
            )
            .unwrap();
        };
        descriptor("");
        write_files(dir, &[("notes.unknown", "text")]);
        assert_refused(
            dir,
            None,
            "notes.unknown\": unknown asset kind, add a matching [kinds] rule",
        );
        fs::remove_file(dir.join("notes.unknown")).unwrap();

        write_files(dir, &[("misc/model.bin", "bytes")]);
        descriptor("[kinds]\nmesh=['misc/*.bin']");
        assert_refused(
            dir,
            None,
            "misc/model.bin\": no validator for kind mesh in this build",
        );
        descriptor("[kinds]\nprofile=['misc/*.bin']");
        assert_refused(
            dir,
            None,
            "misc/model.bin\": a profile asset must be under profile/",
        );
        descriptor("[kinds]\nzone=['misc/*.bin']\n[roles]\nserver=['misc/**']");
        assert_refused(dir, None, "misc/model.bin\": unsupported zone asset extension");
        fs::remove_file(dir.join("misc/model.bin")).unwrap();

        descriptor("");
        write_files(
            dir,
            &[
                ("profile/profile.toml", DEMO_PROFILE),
                ("tables/nations.toml", "[[row]]\nid=2\nname='ui.nation'"),
                ("tables/nations.csv", "id,name\n2,ui.nation\n"),
            ],
        );
        let error = compile_error(dir, None);
        assert!(
            error.contains("tables/nations.toml")
                && error.contains("both produce asset tables/nations.cstbl"),
            "{error}"
        );
        fs::remove_file(dir.join("tables/nations.csv")).unwrap();
        compile(dir, None, &Limits::default(), &Progress::default()).unwrap();
    }

    // AUF-010: a sound table row names a sound or music asset of the package, or none.
    #[test]
    fn auf_010_sound_table_rows_name_sound_assets() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        write_files(
            dir,
            &[
                (
                    "package.toml",
                    "name='demo'\nversion='1.0.0'\n[kinds]\nraw=['tools/**']",
                ),
                ("profile/profile.toml", DEMO_PROFILE),
                ("tools/click.bin", "raw"),
            ],
        );
        let sound = dir.join("tables/sound.toml");
        fs::create_dir_all(dir.join("tables")).unwrap();
        let row = |asset: &str| format!("[[row]]\nid=1\nkind='ui'\nmax_instances=1\n{asset}");
        fs::write(&sound, row("")).unwrap();
        compile(dir, None, &Limits::default(), &Progress::default()).unwrap();
        for (asset, expected) in [
            (
                "asset='sound/click.ogg'",
                "row 1 column \"asset\": missing sound or music asset sound/click.ogg",
            ),
            (
                "asset='tools/click.bin'",
                "row 1 column \"asset\": expected sound or music at tools/click.bin, found raw",
            ),
        ] {
            fs::write(&sound, row(asset)).unwrap();
            let error = compile_error(dir, None);
            assert!(error.contains(expected), "{expected:?} not in {error}");
        }
    }

    // PKG-033: a package with tables and no profile of its own builds against `--profile <folder>`, which must be
    // one of its dependencies and hold a profile directory.
    #[test]
    fn pkg_033_tables_without_a_profile_use_a_dependency_profile() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("base");
        let patch = root.path().join("patch");
        write_files(
            &base,
            &[
                ("package.toml", "name='base'\nversion='1.2.0'"),
                ("profile/profile.toml", DEMO_PROFILE),
            ],
        );
        write_files(
            &patch,
            &[
                (
                    "package.toml",
                    "name='patch'\nversion='1.0.0'\n[depends]\nbase='^1.0'",
                ),
                ("tables/nations.toml", "[[row]]\nid=2\nname='ui.nation'"),
            ],
        );
        assert_refused(
            &patch,
            None,
            "a package with tables without a profile requires --profile <folder>",
        );
        let built = compile(&patch, Some(&base), &Limits::default(), &Progress::default()).unwrap();
        assert_eq!(built.depends.len(), 1);
        assert_eq!(built.depends[0].name.as_str(), "base");
        assert!(
            built
                .assets
                .contains_key(&"tables/nations.cstbl".parse::<AssetId>().unwrap())
        );
        // The built manifest records the dependency.
        let store_dir = root.path().join("store");
        let store = cs_pack_core::BlobStore::new(&store_dir, Limits::default());
        let hash = package(&patch, &store_dir, Some(&base), &store, &Progress::default()).unwrap();
        let manifest = cs_pack_core::PackageManifest::read(&store, hash).unwrap();
        assert_eq!(manifest.depends().len(), 1);

        fs::write(base.join("package.toml"), "name='base'\nversion='2.0.0'").unwrap();
        assert_refused(
            &patch,
            Some(&base),
            "--profile package base@2.0.0 must match a dependency",
        );
        fs::write(base.join("package.toml"), "name='base'\nversion='1.2.0'").unwrap();
        fs::remove_dir_all(base.join("profile")).unwrap();
        fs::write(base.join("profile"), "not a folder").unwrap();
        assert_refused(&patch, Some(&base), "expected a profile directory");
    }

    // PKG-080: `load_folder` compiles a folder into an in-memory resolver with the build's own validation.
    #[test]
    fn pkg_080_load_folder_resolves_compiled_assets_in_memory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        write_files(
            dir,
            &[
                (
                    "package.toml",
                    "name='demo'\nversion='1.0.0'\n[kinds]\nraw=['tools/**']\n[roles]\nserver=['tools/secret.bin']",
                ),
                ("profile/profile.toml", DEMO_PROFILE),
                ("tables/nations.toml", "[[row]]\nid=2\nname='ui.nation'"),
                ("tools/secret.bin", "secret"),
            ],
        );
        let supported = kinds::supported();
        let resolver = load_folder(dir, None, &Limits::default(), &supported).unwrap();
        let secret = "tools/secret.bin".parse().unwrap();
        assert_eq!(resolver.read(&secret).unwrap(), b"secret");
        assert_eq!(resolver.get(&secret).unwrap().entry().role, Role::Server);
        let nations = resolver.read(&"tables/nations.cstbl".parse().unwrap()).unwrap();
        assert_eq!(Table::from_bytes(&nations).unwrap().len(), 1);
        fs::write(dir.join("tables/nations.toml"), "[[row]]\nid='x'").unwrap();
        assert!(load_folder(dir, None, &Limits::default(), &supported).is_err());
    }
}
