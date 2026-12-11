use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    env, fs,
    io::{self, Write},
    path::Path,
    sync::Arc,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use cs_formats::{strings, table::Table};
use cs_pack_core::{
    AssetEntry, AssetId, AssetKind, BlobHash, BlobStore, Channel, ClientVersions, Limits,
    MAX_REALM_FILE_BYTES, MAX_SIGNATURE_FILE_BYTES, PackageManifest, Realm, ReleaseHistory, ReleaseIdentity,
    ReleaseManifest, Resolver, Role, SecretKey, SignatureFile, VerifiedRelease, shown, sign_release,
    verify_release,
};
use cs_profile::{
    PROFILE_PREFIX, Profile, ProfileSource, SourceError,
    engine::{
        environment::{WORLD_WEATHER_FILE, WORLD_WEATHER_ROLE},
        fonts,
    },
};
use cs_server_data::events::EventAssets;
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use crate::{
    files::{self, Context, Result},
    kinds,
    layout::{PackageSpec, release_path, signature_path},
    progress::{Phase, Progress},
    tables,
    validate::{required_strings, server_data, strings as strings_validation, zone_server},
};

fn frame_limit(limits: &Limits) -> u64 {
    // The release writer produces one standard zstd frame. Allow header/block overhead.
    let maximum = usize::try_from(limits.max_manifest_size).unwrap_or(isize::MAX as usize);
    zstd::compress_bound(maximum).min(isize::MAX as usize) as u64
}

fn created(explicit: Option<&str>) -> Result<OffsetDateTime> {
    match explicit {
        Some(timestamp) => Ok(OffsetDateTime::parse(timestamp, &Rfc3339)
            .context("--created")?
            .checked_to_offset(UtcOffset::UTC)
            .ok_or("--created is outside the representable UTC range")?),
        None => {
            let epoch = env::var("SOURCE_DATE_EPOCH")
                .context("--created is required unless SOURCE_DATE_EPOCH is set")?;
            let seconds = epoch.parse::<i64>().context("SOURCE_DATE_EPOCH")?;
            OffsetDateTime::from_unix_timestamp(seconds).context("SOURCE_DATE_EPOCH")
        }
    }
}

pub(crate) fn compose(
    store: &BlobStore,
    out: &Path,
    identity: ReleaseIdentity,
    timestamp: Option<&str>,
    packages: &[PackageSpec],
    client: ClientVersions,
    progress: &Progress,
) -> Result<()> {
    let path = release_path(out, &identity.channel);
    let limits = store.limits();
    if packages.len() > limits.max_packages_per_release {
        return Err(cs_pack_core::Error::LimitExceeded {
            limit: cs_pack_core::Limit::PackagesPerRelease,
            actual: packages.len() as u64,
            maximum: limits.max_packages_per_release as u64,
        })
        .at(&path);
    }
    let created = created(timestamp)?;
    let packages = packages
        .iter()
        .map(|package| package.pin(out))
        .collect::<Result<_>>()?;
    let manifest = ReleaseManifest::new(identity, created, packages, client).at(&path)?;
    let frame = manifest.encode_zstd(limits).at(&path)?;
    let resolver = Resolver::resolve(&manifest, store, &kinds::supported()).at(&path)?;
    // Some entries are complete once the resolver has selected them. The validators below count the rest.
    let mut total = 0;
    let mut resolved = 0;
    for asset in resolver.assets_for(Role::Both) {
        total += 1;
        let entry = asset.entry();
        if !matches!(
            entry.kind,
            AssetKind::Strings | AssetKind::Table | AssetKind::Effect | AssetKind::Events
        ) && !entry.id.as_str().ends_with(cs_formats::zone_server::SUFFIX)
            && !entry.id.as_str().ends_with(cs_formats::walk::SUFFIX)
        {
            resolved += 1;
        }
    }
    progress.total(total);
    progress.advance(resolved);
    let event_sets = read_events(&resolver, progress).at(&path)?;
    let (profile, event_exports) = load_profile(&resolver, &event_sets).at(&path)?;
    for warning in validate_strings(&resolver, &profile, progress).at(&path)? {
        progress.diagnostic(format_args!("warning: {warning}"));
    }
    progress.phase(Phase::Tables);
    validate_tables(
        &resolver,
        &profile,
        (&event_sets, &event_exports),
        limits,
        progress,
    )
    .at(&path)?;
    progress.phase(Phase::Reading);
    validate_effects(&resolver, progress).at(&path)?;
    progress.phase(Phase::Writing);
    let mut server_only = Vec::new();
    for (hash, blob) in release_blobs(&manifest, store)? {
        if !blob.public {
            writeln!(server_only, "{}", BlobHash::from_bytes(hash))?;
        }
    }
    fs::create_dir_all(files::parent(&path)).at(&path)?;
    let exclusions = out.join("server-only.txt");
    let staged_release = files::stage(&path, &frame)?;
    let staged_exclusions = files::stage(&exclusions, &server_only)?;
    let signature = signature_path(&path);
    // A release composed here is unsigned. Do not retain signatures over an earlier file.
    match fs::remove_file(&signature) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).at(&signature),
    }
    staged_exclusions
        .persist(&exclusions)
        .map_err(|error| error.error)
        .at(&exclusions)?;
    staged_release
        .persist(&path)
        .map_err(|error| error.error)
        .at(&path)?;
    Ok(())
}

pub(crate) fn keygen(path: &Path, out: &mut impl Write) -> Result<()> {
    let secret = SecretKey::generate().at(path)?;
    let temporary = tempfile::tempdir_in(files::parent(path)).at(path)?;
    let staged = temporary.path().join("secret.pem");
    secret.save(&staged).at(path)?;
    // Publish the complete mode-0600 file atomically and refuse to replace a key.
    fs::hard_link(&staged, path).at(path)?;
    let public = secret.public_key();
    writeln!(out, "{}", public.id())?;
    writeln!(
        out,
        "{{ id = \"{}\", key = \"{}\" }}",
        public.id(),
        STANDARD.encode(public.as_bytes())
    )?;
    Ok(())
}

pub(crate) fn sign(release: &Path, key_paths: &[std::path::PathBuf], limits: &Limits) -> Result<()> {
    let signature = signature_path(release);
    let keys = key_paths
        .iter()
        .map(|path| {
            files::check_file(&fs::metadata(path).at(path)?, u64::MAX).at(path)?;
            SecretKey::load(path).at(path)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut seen = HashSet::new();
    let keys = keys
        .iter()
        .filter(|key| seen.insert(key.public_key().id().clone()))
        .collect::<Vec<_>>();

    files::check_file(&fs::metadata(release).at(release)?, frame_limit(limits)).at(release)?;
    let file = fs::File::open(release).at(release)?;
    // Serialize extensions by processes signing the same release file.
    file.lock().at(release)?;
    let frame = files::read_open(&file, release, frame_limit(limits))?;
    ReleaseManifest::decode_zstd(&frame, limits).at(release)?;
    let updated = match files::read_optional(&signature, MAX_SIGNATURE_FILE_BYTES as u64)? {
        Some(bytes) => SignatureFile::parse(&bytes)
            .at(&signature)?
            .extend_signatures(&frame, &keys),
        None => sign_release(&frame, &keys),
    }
    .at(&signature)?;
    files::write(&signature, &updated)
}

pub(crate) fn verify(
    root: &Path,
    store: &BlobStore,
    realm_file: &Path,
    channel: Option<Channel>,
    history_dir: Option<&Path>,
) -> Result<usize> {
    let release = authenticated(root, store, realm_file, channel)?;
    let history = history_dir
        .map(|dir| {
            let path = dir.join("history.json");
            fs::create_dir_all(dir).at(dir)?;
            let history = ReleaseHistory::open(&path).at(&path)?;
            history.check(&release.identity()).at(&path)?;
            Ok::<_, Box<dyn std::error::Error>>((path, history))
        })
        .transpose()?;

    let resolver = release.resolver();
    let mut count = 0;
    for asset in resolver.assets_for(Role::Both) {
        resolver.read(&asset.entry().id)?;
        count += 1;
    }
    if let Some((path, history)) = history {
        history.accept(&release.identity()).at(&path)?;
    }
    Ok(count)
}

pub(crate) fn extract(
    root: &Path,
    store: &BlobStore,
    realm_file: &Path,
    channel: Channel,
    asset: &AssetId,
    out: &Path,
) -> Result<()> {
    let release = authenticated(root, store, realm_file, Some(channel))?;
    files::write(out, &release.resolver().read(asset)?)
}

fn authenticated(
    root: &Path,
    store: &BlobStore,
    realm_file: &Path,
    channel: Option<Channel>,
) -> Result<VerifiedRelease> {
    let bytes = files::read(realm_file, MAX_REALM_FILE_BYTES as u64)?;
    let realm = Realm::parse(&bytes, false).at(realm_file)?;
    let realm = match channel {
        Some(channel) => realm.with_channel(channel),
        None => realm,
    };
    let path = release_path(root, realm.channel());
    let signature = signature_path(&path);
    let frame = files::read(&path, frame_limit(store.limits()))?;
    let signatures = files::read(&signature, MAX_SIGNATURE_FILE_BYTES as u64)?;
    // Keep core's manifest acceptance temporary. Persist a verify command's number
    // only after all resolved assets have passed their hash checks.
    let temp = tempfile::tempdir().context("could not create temporary release history")?;
    let history_file = temp.path().join("history.json");
    let history = ReleaseHistory::open(&history_file).at(&history_file)?;
    verify_release(&frame, &signatures, &realm, &history, store, &kinds::supported()).context(format_args!(
        "{} with signatures {}",
        shown(&path),
        shown(&signature)
    ))
}

pub(crate) fn local_resolver(root: &Path, store: &BlobStore, channel: &Channel) -> Result<Resolver> {
    local_release(root, store, channel).map(|(_, resolver)| resolver)
}

fn local_release(root: &Path, store: &BlobStore, channel: &Channel) -> Result<(ReleaseManifest, Resolver)> {
    let path = release_path(root, channel);
    let limits = store.limits();
    let bytes = files::read(&path, frame_limit(limits))?;
    let manifest = ReleaseManifest::decode_zstd(&bytes, limits).at(&path)?;
    let identity = manifest.identity();
    if &identity.channel != channel {
        return Err(format!(
            "{}: manifest declares channel {}, expected {channel}",
            shown(&path),
            identity.channel
        )
        .into());
    }
    let resolver = Resolver::resolve(&manifest, store, &kinds::supported()).at(&path)?;
    Ok((manifest, resolver))
}

struct ResolvedProfile<'a>(&'a Resolver);

impl ProfileSource for ResolvedProfile<'_> {
    fn asset_kind(&self, id: &str) -> Option<AssetKind> {
        self.0.get(&id.parse().ok()?).map(|asset| asset.entry().kind)
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<String>, SourceError> {
        Ok(self
            .0
            .assets_for(Role::Both)
            .map(|asset| asset.entry().id.as_str())
            .filter(|id| id.starts_with(prefix))
            .map(str::to_owned)
            .collect())
    }

    fn read(&self, id: &str, max_bytes: usize) -> std::result::Result<Vec<u8>, SourceError> {
        let asset_id = id.parse().map_err(|_| SourceError::InvalidAssetId(id.into()))?;
        let asset = self
            .0
            .get(&asset_id)
            .ok_or_else(|| SourceError::NotFound(id.into()))?;
        if asset.entry().size > max_bytes as u64 {
            return Err(SourceError::TooLarge {
                id: id.into(),
                len: asset.entry().size,
                max: max_bytes,
            });
        }
        self.0.read(&asset_id).map_err(|err| SourceError::Io {
            id: id.into(),
            message: err.to_string(),
        })
    }
}

fn read_events(resolver: &Resolver, progress: &Progress) -> Result<EventAssets> {
    let mut events = EventAssets::new();
    for asset in resolver
        .assets_for(Role::Both)
        .filter(|asset| asset.entry().kind == AssetKind::Events)
    {
        let entry = asset.entry();
        let data = resolver.read(&entry.id)?;
        let set = zone_server::read_events(&entry.id, entry.role, &data)?;
        events.insert(entry.id.clone(), set);
        progress.advance(1);
    }
    Ok(events)
}

fn load_profile(resolver: &Resolver, events: &EventAssets) -> Result<(Profile, BTreeSet<String>)> {
    let source = ResolvedProfile(resolver);
    let has_profile = resolver
        .assets_for(Role::Both)
        .any(|asset| asset.entry().id.as_str().starts_with(PROFILE_PREFIX));
    let (profile, event_exports) =
        tables::load_profile(has_profile.then_some(&source as &dyn ProfileSource), events)?;
    if let Some(icon) = profile.str("fam.skills.locked_icon")
        && resolver
            .get(&icon.parse()?)
            .is_some_and(|asset| asset.entry().role == Role::Server)
    {
        return Err(format!(
            "{}: fam.skills.locked_icon: texture {icon} is server-only",
            cs_profile::engine::familiar_profile::FILE
        )
        .into());
    }
    Ok((profile, event_exports))
}

/// STR-004 and OPS-030A: checks every strings asset and returns a warning for each string a published package set
/// must define that the default language lacks. A release without strings assets is not checked for them.
/// STR-005A (Q-1723): a translation's declarations, across packages, only repeat the default language's.
fn validate_strings(resolver: &Resolver, profile: &Profile, progress: &Progress) -> Result<Vec<String>> {
    let default = strings::language_key(fonts::default_language(profile))?;
    let mut has_default = false;
    let mut defined = BTreeSet::new();
    let mut assets = Vec::new();
    for asset in resolver.assets_for(Role::Both) {
        let entry = asset.entry();
        if entry.kind == AssetKind::Strings {
            let bytes = resolver.read(&entry.id)?;
            let language = strings::validate(&bytes, entry.id.as_str()).context(&entry.id)?;
            if language == default {
                has_default = true;
                let table = strings::read(bytes.as_slice(), entry.id.as_str()).context(&entry.id)?;
                defined.extend(table.entries().map(|(id, _)| id.to_owned()));
            }
            assets.push((entry.id.clone(), bytes));
            progress.advance(1);
        }
    }
    if !assets.is_empty() && !has_default {
        return Err(
            format!("no strings assets for default language {default:?} (strings.default_language)").into(),
        );
    }
    strings_validation::check_declarations(
        &default,
        assets.iter().map(|(id, bytes)| (id, id, bytes.as_slice())),
        true,
    )?;
    Ok(if has_default {
        required_strings::release_warnings(&default, &defined)
    } else {
        Vec::new()
    })
}

fn validate_tables(
    resolver: &Resolver,
    profile: &Profile,
    (events, event_exports): (&EventAssets, &BTreeSet<String>),
    limits: &Limits,
    progress: &Progress,
) -> Result<()> {
    let mut tables = BTreeMap::new();
    for asset in resolver
        .assets_for(Role::Both)
        .filter(|asset| asset.entry().kind == AssetKind::Table)
    {
        let id = &asset.entry().id;
        let name = kinds::table_name(id.as_str()).ok_or_else(|| format!("{id}: invalid table asset ID"))?;
        let schema = tables::schema(profile.tables(), name).context(id)?;
        let table = Table::from_vec(resolver.read(id)?, &tables::options(limits, schema)).context(id)?;
        if asset.entry().format != u32::from(table.format_version()) {
            return Err(format!(
                "{id}: manifest format {} differs from table format {}",
                asset.entry().format,
                table.format_version()
            )
            .into());
        }
        tables.insert(name, (id, table));
        progress.advance(1);
    }
    // CSTBL records each ref's target and key in its schema and cells, including defaults and list items.
    // Resolve them against the winning tables after removals and replacements.
    for (name, (id, table)) in &tables {
        cs_profile::engine::companion_tables::validate_kind_references(
            id.as_str(),
            name,
            table,
            |target, id| Some(tables.get(target).and_then(|(_, table)| table.get(id))),
        )?;
        cs_profile::engine::merchant_tables::validate_references(id.as_str(), name, table, |target, key| {
            Some(tables.get(target).and_then(|(_, table)| table.get(key)))
        })?;
        tables::check_item_numbers(
            profile,
            id.as_str(),
            name,
            table,
            |target| tables.get(target).map(|(_, table)| table),
            progress,
        )?;
        // MAP-547: a release without `items` resolves no item number, so the check needs the items table.
        if *name == "quest_steps"
            && let Some((_, items)) = tables.get(cs_profile::engine::items::ITEMS)
        {
            cs_profile::engine::c6::validate_quest_item_references(
                profile,
                id.as_str(),
                table,
                Some(items),
                tables
                    .get(cs_profile::engine::items::ITEM_VARIANTS)
                    .map(|(_, table)| table),
            )?;
        }
        tables::check_refs(profile, id.as_str(), name, table, |target, key| {
            Some(tables.get(target).map_or_else(
                || {
                    cs_profile::engine::front::is_default_table_key(target, key)
                        || (*name == cs_profile::engine::companion_tables::INVENTORY_AREAS
                            && target == cs_profile::engine::items::EQUIPMENT_SLOTS
                            && matches!(key, cs_formats::table::KeyRef::U32(0 | 1)))
                },
                |(_, table)| table.find(key).is_some(),
            ))
        })?;
    }
    for (name, (id, table)) in &tables {
        tables::check_reference_schemas(id.as_str(), name, table.schema(), |target| {
            tables.get(target).map(|(_, table)| table.schema())
        })?;
    }
    let mut server_zones = BTreeMap::new();
    for asset in resolver.assets_for(Role::Both) {
        let entry = asset.entry();
        if entry.id.as_str() == WORLD_WEATHER_FILE {
            if entry.kind != AssetKind::Profile || entry.role != WORLD_WEATHER_ROLE {
                return Err(format!(
                    "{WORLD_WEATHER_FILE}: expected kind profile and role {WORLD_WEATHER_ROLE} (found {} and {})",
                    entry.kind, entry.role
                ).into());
            }
        } else if cs_server_data::profiles::is_world_file(entry.id.as_str()) {
            // PKG-034 (Q-1532): also for packages that another tool built.
            cs_server_data::profiles::world_file_role(entry.id.as_str(), Some(entry.role))
                .map_err(|error| format!("{}: {error}", entry.id))?;
        } else if entry.id.as_str().ends_with(cs_formats::zone_server::SUFFIX) {
            if entry.kind != AssetKind::Zone {
                return Err(format!("{}: expected kind zone, got {}", entry.id, entry.kind).into());
            }
            let data = resolver.read(&entry.id)?;
            let server = zone_server::read(&entry.id, entry.role, &data)?;
            server_zones.insert(entry.id.clone(), Arc::new(server));
            progress.advance(1);
        } else if entry.id.as_str().ends_with(cs_formats::walk::SUFFIX) {
            if entry.kind != AssetKind::Zone {
                return Err(format!("{}: expected kind zone, got {}", entry.id, entry.kind).into());
            }
            if entry.role != Role::Server {
                return Err(format!(
                    "{}: {} requires role server (found {})",
                    entry.id,
                    cs_formats::walk::SUFFIX,
                    entry.role
                )
                .into());
            }
            let data = resolver.read(&entry.id)?;
            cs_formats::walk::validate(&data).context(&entry.id)?;
            progress.advance(1);
        }
    }
    zone_server::References {
        zones: tables
            .get(cs_profile::engine::zone::ZONES)
            .map(|(_, table)| table),
        npc_templates: tables
            .get(cs_profile::engine::npcs::NPC_TEMPLATES)
            .map(|(_, table)| table),
        external_assets: false,
        edge_margin: cs_profile::engine::terrain::TerrainSettings::from_profile(profile).edge_margin,
        asset: &|id| {
            resolver
                .get(id)
                .map(|asset| (asset.entry().kind, asset.entry().role))
        },
    }
    .check_files(&server_zones, |id| {
        resolver.read(id).map(|bytes| Some(bytes.into())).context(id)
    })?;
    server_data::Assets {
        zones: &server_zones,
        events,
        event_exports,
        profile_events: true,
    }
    .check(
        profile,
        |name| tables.get(name).map(|(_, table)| table),
        resolver
            .assets_for(Role::Both)
            .map(|asset| asset.entry())
            .filter(|entry| entry.kind == AssetKind::Strings)
            .map(|entry| &entry.id),
        |id| resolver.read(id).map(Into::into).context(id),
        false,
        progress,
    )
}

/// FXF-013 and TBL-002: every effect reference must resolve in the composed release.
fn validate_effects(resolver: &Resolver, progress: &Progress) -> Result<()> {
    use cs_formats::effect::ReferenceScope;
    let effects: Vec<(AssetId, Vec<u8>)> = resolver
        .assets_for(Role::Both)
        .filter(|asset| asset.entry().kind == AssetKind::Effect)
        .map(|asset| {
            let id = asset.entry().id.clone();
            resolver.read(&id).map(|bytes| (id, bytes))
        })
        .collect::<std::result::Result<_, _>>()?;
    // Read only the targets the effects name: record them with a pass that defers every absent target.
    let mut wanted = HashSet::new();
    for (id, bytes) in &effects {
        let path = Path::new(id.as_str());
        let _ = kinds::validate_effect(id.as_str(), path, bytes, ReferenceScope::Package, |target| {
            wanted.insert(target.to_owned());
            None
        });
    }
    let mut targets: BTreeMap<String, (AssetKind, Vec<u8>)> = BTreeMap::new();
    for target in wanted {
        let Ok(target_id) = target.parse::<AssetId>() else {
            continue;
        };
        let Some(asset) = resolver.get(&target_id) else {
            continue;
        };
        let kind = asset.entry().kind;
        let bytes = if matches!(kind, AssetKind::Mesh | AssetKind::Effect) {
            resolver.read(&target_id)?
        } else {
            Vec::new()
        };
        targets.insert(target, (kind, bytes));
    }
    for (id, bytes) in &effects {
        kinds::validate_effect(
            id.as_str(),
            Path::new(id.as_str()),
            bytes,
            ReferenceScope::Release,
            |target| {
                targets
                    .get(target)
                    .map(|(kind, bytes)| kinds::effect_target(target, *kind, bytes))
            },
        )?;
        progress.advance(1);
    }
    Ok(())
}

pub(crate) fn inspect<'a>(
    assets: impl IntoIterator<Item = &'a AssetEntry>,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    if json {
        serde_json::to_writer(&mut *out, &assets.into_iter().collect::<Vec<_>>())?;
        writeln!(out)?;
    } else {
        writeln!(out, "id\tkind\tformat\trole\tsize\tstored_size\thash")?;
        for asset in assets {
            writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                asset.id, asset.kind, asset.format, asset.role, asset.size, asset.stored_size, asset.hash
            )?;
        }
    }
    Ok(())
}

struct ReleaseBlob {
    stored_size: u64,
    manifest: bool,
    public: bool,
}

fn release_blobs(release: &ReleaseManifest, store: &BlobStore) -> Result<BTreeMap<[u8; 32], ReleaseBlob>> {
    let mut blobs = BTreeMap::new();
    // The launcher fetches public assets named by every pinned manifest, including assets hidden by overlays.
    for package in release.packages() {
        let path = store.blob_path(package.manifest_hash);
        let manifest = PackageManifest::read(store, package.manifest_hash).at(&path)?;
        for asset in manifest.assets() {
            let blob = blobs.entry(*asset.hash.as_bytes()).or_insert(ReleaseBlob {
                stored_size: asset.stored_size,
                manifest: false,
                public: false,
            });
            blob.public |= asset.role != Role::Server;
        }
        blobs.insert(
            *package.manifest_hash.as_bytes(),
            ReleaseBlob {
                stored_size: fs::metadata(&path).at(&path)?.len(),
                manifest: true,
                public: true,
            },
        );
    }
    Ok(blobs)
}

pub(crate) fn diff(
    old_root: &Path,
    old_store: &BlobStore,
    new_root: &Path,
    new_store: &BlobStore,
    channel: &Channel,
    out: &mut impl Write,
) -> Result<()> {
    let (old_manifest, old) = local_release(old_root, old_store, channel)?;
    let (new_manifest, new) = local_release(new_root, new_store, channel)?;
    let old_blobs = release_blobs(&old_manifest, old_store)?;
    let new_blobs = release_blobs(&new_manifest, new_store)?;
    diff_resolved_assets(&old, &new, out)?;

    writeln!(out, "\nupdate_objects")?;
    writeln!(out, "release_file\tchannels/{channel}.release")?;
    writeln!(out, "release_file\tchannels/{channel}.release.sig")?;
    for (kind, manifest) in [("package_manifest", true), ("asset_blob", false)] {
        for (hash, blob) in &new_blobs {
            if blob.manifest == manifest && blob.public && !old_blobs.get(hash).is_some_and(|old| old.public)
            {
                writeln!(
                    out,
                    "{kind}\t{}\t{}",
                    BlobHash::from_bytes(*hash),
                    blob.stored_size
                )?;
            }
        }
    }

    writeln!(out, "\nunreferenced_blobs")?;
    for hash in old_blobs.keys().filter(|hash| !new_blobs.contains_key(*hash)) {
        writeln!(out, "{}", BlobHash::from_bytes(*hash))?;
    }
    Ok(())
}

fn diff_resolved_assets(old: &Resolver, new: &Resolver, out: &mut impl Write) -> Result<()> {
    for asset in old.assets_for(Role::Both) {
        let id = &asset.entry().id;
        if new.get(id).is_none() {
            writeln!(out, "removed\t{id}")?;
        }
    }

    for asset in new.assets_for(Role::Both) {
        let entry = asset.entry();
        match old.get(&entry.id).map(|asset| asset.entry()) {
            None => writeln!(out, "added\t{}", entry.id)?,
            Some(previous) if asset_changed(previous, entry) => writeln!(out, "changed\t{}", entry.id)?,
            Some(_) => {}
        }
    }

    let old_blobs = old
        .asset_blobs_for(Role::Both)
        .map(|blob| blob.hash)
        .collect::<HashSet<_>>();
    let mut count = 0;
    let mut size = 0u64;
    for blob in new
        .asset_blobs_for(Role::Both)
        .filter(|blob| !old_blobs.contains(&blob.hash))
    {
        count += 1;
        size = size
            .checked_add(blob.stored_size)
            .ok_or("download size exceeds 64-bit range")?;
    }
    writeln!(out, "download_blobs\t{count}")?;
    writeln!(out, "download_size\t{size}")?;
    Ok(())
}

fn asset_changed(old: &AssetEntry, new: &AssetEntry) -> bool {
    (old.hash, old.kind, old.format, old.role) != (new.hash, new.kind, new.format, new.role)
}

#[cfg(test)]
mod tests;
