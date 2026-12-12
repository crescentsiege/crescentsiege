//! Server content release loading, profile verification and `check-content`
//! (ARCH-020, ARCH-043, PKG-040, PKG-072, SRV-004).

mod playability;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cs_formats::admitted::ADMITTED;
use cs_formats::character::{clips, descriptor, part, plug, skeleton, timeline};
use cs_formats::strings::player::{NameFilter, NameRule};
use cs_formats::table::{KeyRef, ReadOptions, RowRef, Table, TableError, Value};
use cs_formats::walk::{SUFFIX as WALK_SUFFIX, WalkGrid};
use cs_formats::zone_server::{SUFFIX as ZONE_SERVER_SUFFIX, ZoneServer};
use cs_formats::{audio, environment, font, layout, mesh, strings, terrain, texture, zone};
use cs_pack_core::{
    AssetId, AssetKind, BlobHash, BlobStore, Channel, Limits, MAX_REALM_FILE_BYTES, MAX_SIGNATURE_FILE_BYTES,
    PackageManifest, Realm, RealmId, ReleaseHistory, ReleaseIdentity, ReleaseManifest, Resolver, Role,
    SignatureFile, SupportedFormats, VerifyReleaseError, verify_release,
};
use cs_profile::engine::fonts::{self, CHAT_FILTER, NAME_FILTER};
use cs_profile::engine::zone::ZONES;
use cs_profile::engine::{
    engine_tables, item_server,
    items::{ITEM_VARIANTS, ITEMS, ItemProfile},
    profile_schema,
};
use cs_profile::{PROFILE_API, PROFILE_PREFIX, Profile, ProfileSource, SourceError, compiled_table_id};
use cs_script::{
    CompiledTables, HostOptions, LoadError, LoadProblem, ScriptConfig, ScriptHost, Side,
    profile::{RuleLoader, engine_signatures, open_tables},
};
use cs_storage::{CharacterRetentionConfig, ZoneId};
use cs_world::items::{ItemAudience, ItemCatalog};

use crate::inventory::InventoryProfile;
use thiserror::Error;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::config::ContentConfig;
use crate::data::{self, ServerData, ZoneAssets};

/// Returns the asset kinds and format versions admitted by `cs-server`,
/// sourced from the shared table [`cs_formats::admitted::ADMITTED`].
pub fn supported_formats() -> Result<SupportedFormats, cs_pack_core::package::UnknownValue> {
    SupportedFormats::from_admitted(
        ADMITTED
            .iter()
            .map(|entry| (entry.kind, entry.oldest, entry.current)),
    )
}

/// Errors encountered while opening or validating server content at start-up.
#[derive(Debug, Error)]
pub enum ContentError {
    #[error("could not read {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("file {} exceeds maximum size of {max_bytes} bytes", path.display())]
    FileTooLarge { path: PathBuf, max_bytes: u64 },
    #[error("no release manifest found at {}", .0.display())]
    MissingRelease(PathBuf),
    #[error("could not load realm file {}: {source}", path.display())]
    RealmFile {
        path: PathBuf,
        #[source]
        source: Box<cs_pack_core::RealmError>,
    },
    #[error("could not open release history {}: {source}", path.display())]
    History {
        path: PathBuf,
        #[source]
        source: Box<cs_pack_core::HistoryError>,
    },
    #[error("could not decode release manifest {}: {source}", path.display())]
    ReleaseDecode {
        path: PathBuf,
        #[source]
        source: Box<cs_pack_core::ReleaseError>,
    },
    #[error("release realm {actual} does not match configured realm {expected} (PKG-040, SRV-004)")]
    RealmMismatch { expected: RealmId, actual: RealmId },
    #[error("release verification or resolution failed: {0}")]
    Verify(#[from] Box<cs_pack_core::VerifyReleaseError>),
    #[error("invalid supported asset format registry: {0}")]
    SupportedFormats(#[from] cs_pack_core::package::UnknownValue),
    #[error("release does not declare a profile (package profile_api is missing, SRV-004)")]
    MissingProfile,
    #[error("profile load failed (ARCH-043): {0}")]
    Profile(String),
    #[error("missing or unreadable server asset {asset}: {reason}")]
    MissingServerAsset { asset: String, reason: String },
    #[error("server content validation failed:\n{0}")]
    Validation(String),
}

pub(crate) use cs_server_data::ContentDiagnostics;
pub use cs_server_data::ContentProblem;

/// Summary produced by [`check_content`] (SRV-004).
#[derive(Debug, Clone)]
pub struct ContentCheckReport {
    pub release: ReleaseIdentity,
    pub assets_checked: usize,
    pub zones_checked: usize,
    pub problems: Vec<ContentProblem>,
    pub warnings: Vec<ContentProblem>,
}

impl ContentCheckReport {
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }
}

/// One hosted zone loaded from `tables/zones.cstbl` and its `.cszsrv` file.
#[derive(Debug, Clone)]
pub struct HostedZone {
    pub id: ZoneId,
    pub asset_id: AssetId,
    pub data: Arc<ZoneServer>,
}

/// Verified server-side content loaded at server start-up (SRV-004, PKG-072).
#[derive(Debug)]
pub struct ContentBundle {
    pub release: ReleaseManifest,
    pub(crate) release_hash: BlobHash,
    pub resolver: Arc<Resolver>,
    pub profile: Profile,
    pub tables: BTreeMap<String, Arc<Table>>,
    pub server_data: Arc<ServerData>,
    pub hosted_zones: BTreeMap<ZoneId, HostedZone>,
    pub(crate) inventory: Arc<InventoryProfile>,
    pub(crate) rules: Option<Arc<Mutex<ScriptHost>>>,
    pub(crate) zone_rules: Option<Arc<RuleSource>>,
}

/// Immutable inputs used to initialise each zone's independent rule host.
#[derive(Debug)]
pub(crate) struct RuleSource {
    script: ScriptConfig,
    tables: Arc<CompiledTables>,
    chunks: Vec<(String, String)>,
    capacity: u32,
    storage_open_fee: i64,
    trade_cross_nation: bool,
    party_share_range: f64,
    pub(crate) drops: Arc<crate::zone::ground::DropTables>,
    equip_requirements: BTreeMap<String, String>,
    prices: crate::inventory::prices::Prices,
    event_rules: data::events::RuleNames,
}

impl RuleSource {
    pub(crate) fn new(
        script: ScriptConfig,
        tables: Arc<CompiledTables>,
        chunks: Vec<(String, String)>,
    ) -> Self {
        Self {
            script,
            drops: Arc::new(crate::zone::ground::DropTables::load(tables.as_ref())),
            tables,
            chunks,
            capacity: u32::MAX,
            storage_open_fee: 0,
            trade_cross_nation: true,
            party_share_range: 50.0,
            equip_requirements: BTreeMap::new(),
            prices: crate::inventory::prices::Prices::default(),
            event_rules: BTreeMap::new(),
        }
    }

    pub(crate) fn rule_failure_limit(&self) -> u32 {
        self.script.disable_after
    }

    pub(crate) fn load(&self) -> Result<ScriptHost, LoadError> {
        self.load_with_clans(None)
    }

    pub(crate) fn load_with_clans(
        &self,
        clans: Option<crate::clans::api::ClanService>,
    ) -> Result<ScriptHost, LoadError> {
        // Profile loading already validated each release chunk and its rule bindings.
        let mut signatures = engine_signatures()?;
        crate::clans::api::install_rules(&mut signatures, clans);
        crate::zone::helper::install_rules(&mut signatures);
        crate::zone::rules::install_world_defaults(&mut signatures, self.party_share_range);
        crate::zone::skills::install_defaults(&mut signatures);
        crate::zone::skills::script::install(&mut signatures, self.tables.as_ref());
        crate::zone::rules::install_item_defaults(
            &mut signatures,
            self.tables.as_ref(),
            self.capacity,
            &self.equip_requirements,
        );
        self.prices.install(&mut signatures);
        crate::zone::rules::install_transfer_defaults(
            &mut signatures,
            self.tables.as_ref(),
            self.storage_open_fee,
            self.trade_cross_nation,
        );
        self.drops.install_defaults(&mut signatures);
        data::events::install_rules(&mut signatures, &self.event_rules);
        let options = HostOptions::default()
            .with_config(self.script)
            .with_tables(self.tables.clone());
        ScriptHost::load(&self.chunks, signatures, options)
    }
}

struct ValidatedRules {
    session: ScriptHost,
    zone: Arc<RuleSource>,
    event_rule_exports: BTreeSet<String>,
}

impl ContentBundle {
    /// Creates an independent zone rule host for the headless acceptance tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn test_rule_host(&self) -> Option<Result<ScriptHost, LoadError>> {
        self.zone_rules.as_ref().map(|source| source.load())
    }

    /// Returns the release identity announced to clients at login (ARCH-020).
    #[must_use]
    pub fn release_identity(&self) -> ReleaseIdentity {
        self.release.identity()
    }

    /// Extracts `characters.name_hold_days` and `characters.purge_days` from the loaded profile.
    #[must_use]
    pub fn retention_config(&self) -> CharacterRetentionConfig {
        retention_config(&self.profile)
    }

    /// Builds the profile's character name rule (STR-031, CHA-008).
    #[must_use]
    pub fn name_rule(&self) -> NameRule {
        fonts::name_rule(&self.profile)
    }

    /// Builds the profile's blocked-word name filter (STR-032, CHA-008).
    #[must_use]
    pub fn name_filter(&self) -> NameFilter {
        fonts::name_filter(
            &self.profile,
            self.tables.get(NAME_FILTER).map(Arc::as_ref),
            self.tables.get(CHAT_FILTER).map(Arc::as_ref),
        )
    }

    /// REF-020A's `experience_percent` (Q-1726, Q-1728): the experience to store for a character of `level` so
    /// that HUD-032's experience bar shows `percent` (0 to 100, to the hundredth): the least experience whose
    /// ⌊experience × 10,000 ÷ experience_next⌋ reaches it, with experience_next the level's `levels` row (SVD-040)
    /// as `SelfStats` sends it. In per-level mode (WLD-094) that is the share of the level's need; in cumulative
    /// mode, of the total at which the level is complete, raised to the level's start when below it (Q-1730).
    /// `None` for a level without a `levels` row, a percent outside 0 to 100, or experience storage cannot hold.
    #[must_use]
    pub fn experience_at_percent(&self, level: u16, percent: f64) -> Option<u64> {
        crate::world::experience_at_percent(
            &crate::world::level_rows(self),
            crate::world::per_level(self),
            level,
            percent,
        )
    }

    /// REF-020A's `storage` and `storage_gold` (Q-1726): the inn storage a character opens (ISV-070), for
    /// [`cs_storage::Storage::seed_item_storage`]. `None` when the profile has no `storage` area, or the scope
    /// is the account's and the character has none.
    #[must_use]
    pub fn item_storage(
        &self,
        world: cs_storage::WorldId,
        account: Option<cs_storage::AccountId>,
        character: cs_storage::CharId,
    ) -> Option<ItemStorage> {
        let area = self.inventory.storage_area()?;
        Some(ItemStorage {
            owner: self.inventory.storage_owner(world, account, character)?,
            area,
            size: self.inventory.areas.get(&area)?.size,
        })
    }

    /// REF-020A's familiar (Q-1735): the record (FMS-010) a setup creates for a familiar item it wears, for
    /// [`cs_storage::Storage::write_familiar`]. It is the record hatching and `familiarmake` create (FMS-100,
    /// FMS-130), from the same function: kind `kind`, name `name` (its fold as `name_key`), experience 0, satiety
    /// `familiars.satiety_start`, no stance, held by `holder`, `unique_name` as `familiars.unique_names`, no
    /// places, but at `level`, with hp and mp the maxima the zone gives the kind at that level (its
    /// `companion_kinds` row, then the `companion_stats` rule). At level 1 it is that record exactly, but for
    /// `created_at` (the time of the call). The name is not checked against FMS-101's rules. A setup's
    /// `familiar = { name, level, satiety }` overrides the arguments and `record.satiety`.
    ///
    /// **The item link.** A record's `serial` is its item's: the serial of the item instance it describes, not
    /// one storage assigns. The helper leaves it 0; the caller sets it, so there is nothing to read back:
    /// 1. take the item's serial as for any seeded item ([`cs_storage::Storage::reserve_item_serials`]);
    /// 2. store the character with the familiar item (the `companion_kinds` row's `item`, whose `familiar_kind` is
    ///    `kind`, count 1) at that serial in a carried area: worn, it is the place `familiars.slot` (a profile
    ///    int) of the area of kind `worn`, where FMS-020 looks for it;
    /// 3. set `record.serial` to that serial and call `write_familiar`. The write refuses a serial with no
    ///    inventory row of `holder` (`familiar item holder changed`), and a folded name another record holds
    ///    when `unique_name` is set ([`cs_storage::StorageError::FamiliarNameExists`]).
    ///
    /// At entry the server reads the records `holder` holds and sends them as FMS-012's full list before the
    /// inventory; a summon (FMS-021) spawns the companion with the record's hp and mp.
    ///
    /// `None` for a kind that `companion_kinds` does not hold or whose role is not `familiar`, a level outside 1
    /// to the kind's `level_max`, a kind whose template has no NPC row, or zone rules that do not load.
    #[must_use]
    pub fn familiar_record(
        &self,
        holder: cs_storage::CharId,
        kind: u16,
        name: &str,
        level: u16,
    ) -> Option<cs_storage::FamiliarWrite> {
        crate::zone::familiars::seed_record(self, holder, kind, name, level)
    }
}

/// Where a character's inn storage is kept and shown (ISV-070), from [`ContentBundle::item_storage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemStorage {
    /// The owner storage rows are keyed by: the account in its world, or the character (`storage.scope`).
    pub owner: cs_storage::StorageOwner,
    /// The inventory area a storage NPC opens; its places are 0 to `size` − 1.
    pub area: u8,
    pub size: u16,
}

/// Exposes the whole release to the profile loader, so the server loads and validates the profile exactly as
/// `cs-pack` did: a profile names all its parts, and a package may mark the client-only ones (`ui.toml`, entity
/// bindings, client tables and layouts) with role `client` (ARCH-021). The operator's store holds every blob. The
/// server's own table and asset checks keep their role filter (`load_table`, `validate_assets`).
#[derive(Debug)]
pub struct ServerProfileSource<'a>(pub &'a Resolver);

impl ProfileSource for ServerProfileSource<'_> {
    fn asset_kind(&self, id: &str) -> Option<AssetKind> {
        let key: AssetId = id.parse().ok()?;
        let asset = self.0.get(&key)?;
        Some(asset.entry().kind)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, SourceError> {
        Ok(self
            .0
            .assets_for(Role::Both)
            .map(|asset| asset.entry().id.as_str())
            .filter(|id| id.starts_with(prefix))
            .map(str::to_owned)
            .collect())
    }

    fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, SourceError> {
        let key: AssetId = id.parse().map_err(|_| SourceError::InvalidAssetId(id.into()))?;
        let asset = self.0.get(&key).ok_or_else(|| SourceError::NotFound(id.into()))?;
        if asset.entry().size > max_bytes as u64 {
            return Err(SourceError::TooLarge {
                id: id.into(),
                len: asset.entry().size,
                max: max_bytes,
            });
        }
        self.0.read(&key).map_err(|error| SourceError::Io {
            id: id.into(),
            message: error.to_string(),
        })
    }
}

struct DeferredReferenceSource<'a>(&'a dyn ProfileSource);

impl ProfileSource for DeferredReferenceSource<'_> {
    fn is_complete(&self) -> bool {
        false
    }

    fn asset_kind(&self, id: &str) -> Option<AssetKind> {
        self.0.asset_kind(id)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, SourceError> {
        self.0.list(prefix)
    }

    fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, SourceError> {
        self.0.read(id, max_bytes)
    }
}

pub(crate) struct OpenedRelease {
    manifest: ReleaseManifest,
    hash: BlobHash,
    expected_realm: RealmId,
    pub(crate) resolver: Resolver,
    store: BlobStore,
}

pub(crate) fn open_release(config: &ContentConfig) -> Result<OpenedRelease, ContentError> {
    open_release_with_history(config, true)
}

fn open_release_with_history(
    config: &ContentConfig,
    record_acceptance: bool,
) -> Result<OpenedRelease, ContentError> {
    if let Some(root) = &config.release_dir {
        return open_signed_directory(root, config);
    }
    let (release_path, store_root) = locate_release(&config.path, &config.channel)?;
    let frame_limit = release_frame_limit(&config.limits);
    let release_bytes = read_bounded(&release_path, frame_limit)?;
    let store = BlobStore::new(&store_root, config.limits);
    let supported = supported_formats()?;

    let (manifest, resolver) = if let Some(realm_path) = &config.realm_file {
        let realm = read_realm(realm_path)?.with_channel(config.channel.clone());
        let sig_path = signature_path(&release_path);
        let sig_bytes = read_bounded(&sig_path, MAX_SIGNATURE_FILE_BYTES as u64)?;
        let history_path = store_root.join("history.json");
        let history = ReleaseHistory::open(&history_path).map_err(|source| ContentError::History {
            path: history_path,
            source: Box::new(source),
        })?;
        let manifest = if record_acceptance {
            verify_release(&release_bytes, &sig_bytes, &realm, &history, &store, &supported)
                .map_err(|err| ContentError::Verify(Box::new(err)))?
                .manifest()
                .clone()
        } else {
            let manifest =
                read_signed_manifest(&release_path, &release_bytes, &sig_bytes, &realm, &config.limits)?;
            history
                .check(&manifest.identity())
                .map_err(|error| Box::new(VerifyReleaseError::from(error)))?;
            manifest
        };
        let resolver = Resolver::resolve(&manifest, &store, &supported)
            .map_err(|err| ContentError::Verify(Box::new(err)))?;
        (manifest, resolver)
    } else {
        let manifest = ReleaseManifest::decode_zstd(&release_bytes, &config.limits).map_err(|source| {
            ContentError::ReleaseDecode {
                path: release_path.clone(),
                source: Box::new(source),
            }
        })?;
        let resolver = Resolver::resolve(&manifest, &store, &supported)
            .map_err(|err| ContentError::Verify(Box::new(err)))?;
        warn!(
            realm = %manifest.identity().realm,
            channel = %manifest.identity().channel,
            release = manifest.identity().release.get(),
            "loaded release without signature verification because content.realm_file is unset"
        );
        (manifest, resolver)
    };

    Ok(OpenedRelease {
        manifest,
        hash: BlobHash::digest(&release_bytes),
        expected_realm: config.realm.clone(),
        resolver,
        store,
    })
}

fn open_signed_directory(root: &Path, config: &ContentConfig) -> Result<OpenedRelease, ContentError> {
    let realm_path = config.realm_file.as_deref().ok_or_else(|| {
        ContentError::Validation("content.release_dir requires content.realm_file (OPS-012)".to_owned())
    })?;
    let realm = read_realm(realm_path)?;
    let release_path = root.join("channels").join(format!("{}.release", realm.channel()));
    let release_bytes = read_bounded(&release_path, release_frame_limit(&config.limits))?;
    let sig_bytes = read_bounded(&signature_path(&release_path), MAX_SIGNATURE_FILE_BYTES as u64)?;
    let manifest = read_signed_manifest(&release_path, &release_bytes, &sig_bytes, &realm, &config.limits)?;
    // The operator selects an exact release directory. Keep the input store read-only.
    let store = BlobStore::new(root, config.limits);
    let resolver = Resolver::resolve(&manifest, &store, &supported_formats()?)
        .map_err(|err| ContentError::Verify(Box::new(err)))?;
    Ok(OpenedRelease {
        manifest,
        hash: BlobHash::digest(&release_bytes),
        expected_realm: realm.id().clone(),
        resolver,
        store,
    })
}

fn read_signed_manifest(
    path: &Path,
    release_bytes: &[u8],
    sig_bytes: &[u8],
    realm: &Realm,
    limits: &Limits,
) -> Result<ReleaseManifest, ContentError> {
    SignatureFile::parse(sig_bytes)
        .and_then(|sig| sig.verify(release_bytes, realm.content_keys()))
        .map_err(|err| Box::new(VerifyReleaseError::from(err)))?;
    let manifest = ReleaseManifest::decode_zstd(release_bytes, limits).map_err(|source| {
        ContentError::ReleaseDecode {
            path: path.to_owned(),
            source: Box::new(source),
        }
    })?;
    let identity = manifest.identity();
    if &identity.realm != realm.id() {
        return Err(ContentError::RealmMismatch {
            expected: realm.id().clone(),
            actual: identity.realm,
        });
    }
    if &identity.channel != realm.channel() {
        return Err(Box::new(VerifyReleaseError::Channel {
            expected: realm.channel().clone(),
            actual: identity.channel,
        })
        .into());
    }
    Ok(manifest)
}

fn read_realm(path: &Path) -> Result<Realm, ContentError> {
    let bytes = read_bounded(path, MAX_REALM_FILE_BYTES as u64)?;
    Realm::parse(&bytes, false).map_err(|source| ContentError::RealmFile {
        path: path.to_path_buf(),
        source: Box::new(source),
    })
}

const ZONES_ID: &str = "tables/zones.cstbl";

pub(crate) fn retention_config(profile: &Profile) -> CharacterRetentionConfig {
    let defaults = CharacterRetentionConfig::default();
    let name_hold_days = profile
        .int("characters.name_hold_days")
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(defaults.name_hold_days);
    let purge_days = profile
        .int("characters.purge_days")
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(defaults.purge_days);
    CharacterRetentionConfig {
        name_hold_days,
        purge_days,
    }
}

impl OpenedRelease {
    fn realm_problem(&self) -> Option<ContentError> {
        let actual = self.manifest.identity().realm;
        (actual != self.expected_realm).then(|| ContentError::RealmMismatch {
            expected: self.expected_realm.clone(),
            actual,
        })
    }

    pub(crate) fn load_profile(&self, config: &ContentConfig) -> Result<Profile, ContentError> {
        if let Some(problem) = self.realm_problem() {
            return Err(problem);
        }
        let mut problems = Vec::new();
        let sets = self.read_event_sets(&mut problems);
        let names = data::events::rule_names(&sets, &mut problems);
        let profile = self.profile_for_validation(config.script, names, &mut problems);
        reject_problems(profile, &problems).map(|(items, _)| items.profile().clone())
    }

    pub(crate) fn load_table(
        &self,
        name: &str,
        profile: &Profile,
        limits: &Limits,
    ) -> Result<Option<Table>, ContentError> {
        let id: AssetId = compiled_table_id(name)
            .parse()
            .map_err(|err| ContentError::Validation(format!("invalid table ID: {err}")))?;
        let Some(asset) = self.resolver.get(&id) else {
            return Ok(None);
        };
        if asset.entry().kind != AssetKind::Table || asset.entry().role == Role::Client {
            return Err(ContentError::Validation(format!(
                "{id}: expected a server-accessible table"
            )));
        }
        let bytes = self.read_asset(&id)?;
        open_table(name, &id, bytes, profile, limits)
            .map(Some)
            .map_err(ContentError::Validation)
    }

    pub(crate) fn read_asset(&self, id: &AssetId) -> Result<Vec<u8>, ContentError> {
        self.resolver
            .read(id)
            .map_err(|err| ContentError::MissingServerAsset {
                asset: id.to_string(),
                reason: err.to_string(),
            })
    }

    fn read_event_sets(&self, problems: &mut Vec<ContentProblem>) -> data::events::EventAssets {
        let mut sets = BTreeMap::new();
        for asset in self.resolver.assets_for(Role::Both) {
            let entry = asset.entry();
            if entry.kind == AssetKind::Events && entry.role == Role::Server {
                match self
                    .resolver
                    .read(&entry.id)
                    .map_err(|error| error.to_string())
                    .and_then(|bytes| {
                        cs_formats::events::EventSet::from_slice(&bytes).map_err(|error| error.to_string())
                    }) {
                    Ok(set) => {
                        sets.insert(entry.id.clone(), set);
                    }
                    Err(error) => problems.push(ContentProblem::asset(entry.id.to_string(), error)),
                }
            }
        }
        sets
    }

    fn profile_for_validation(
        &self,
        script: ScriptConfig,
        event_rules: data::events::RuleNames,
        problems: &mut Vec<ContentProblem>,
    ) -> Option<(ItemProfile, Option<ValidatedRules>)> {
        let mut declared = false;
        for pkg in self.manifest.packages() {
            match PackageManifest::read(&self.store, pkg.manifest_hash) {
                Ok(manifest) => {
                    if let Some(major) = manifest.profile_api() {
                        declared = true;
                        if let Err(err) = PROFILE_API.check_package_major(major) {
                            problems.push(ContentProblem::release(format!(
                                "package {}@{}: {err}",
                                pkg.name, pkg.version
                            )));
                        }
                    }
                }
                Err(err) => problems.push(ContentProblem::release(format!(
                    "package {}@{}: could not read manifest: {err}",
                    pkg.name, pkg.version
                ))),
            }
        }
        if !declared {
            problems.push(ContentProblem::release(ContentError::MissingProfile.to_string()));
        }

        let schema = record_problem(
            profile_schema().map_err(|err| ContentError::Profile(err.to_string())),
            problems,
        )?;
        let engine_tbls = record_problem(
            engine_tables().map_err(|err| ContentError::Profile(err.to_string())),
            problems,
        )?;
        let has_profile_assets = self
            .resolver
            .assets_for(Role::Both)
            .any(|asset| asset.entry().id.as_str().starts_with(PROFILE_PREFIX));
        let source = ServerProfileSource(&self.resolver);
        let profile_source: &dyn ProfileSource = &source;
        let mut loader = RuleLoader::new(Side::Server)
            .with_config(script)
            .with_table_source(&source);
        let mut effect_rules = None;
        let mut event_rule_exports = BTreeSet::new();
        let items = if has_profile_assets {
            // The item loader also takes the structured `items` and `looks` entries (`combine`, `requirements`,
            // `upgrade_glows`, `wear_overlays`) that `Profile` alone reports as unknown keys, as `cs-pack` does.
            let mut load_items = |profile_source: &dyn ProfileSource| {
                ItemProfile::load_with_rule_exports(
                    profile_source,
                    &schema,
                    &engine_tbls,
                    |profile, file, bytes| {
                        let mut names = loader.exports(profile, file, bytes)?;
                        event_rule_exports.extend(
                            names
                                .iter()
                                .filter(|name| event_rules.contains_key(*name))
                                .cloned(),
                        );
                        names.retain(|name| {
                            !event_rules.contains_key(name) || cs_profile::rules::engine_rule(name).is_some()
                        });
                        // The server host binds the HLS-030 rules and validates duplicate exports.
                        names.retain(|name| !crate::zone::helper::RULES.contains(&name.as_str()));
                        if names
                            .iter()
                            .any(|name| cs_profile::rules::engine_rule(name).is_none())
                        {
                            if effect_rules.is_none() {
                                let tables =
                                    open_tables(profile, &source).map_err(|error| error.to_string())?;
                                effect_rules = Some(crate::zone::skills::script::effect_rule_names(&tables));
                            }
                            // The zone host binds these table-declared names with the SKS-067 signature.
                            names.retain(|name| {
                                !effect_rules.as_ref().is_some_and(|rules| rules.contains(name))
                                    || cs_profile::rules::engine_rule(name).is_some()
                            });
                        }
                        Ok(names)
                    },
                )
                .map_err(|err| {
                    let only_compiled_tables = err
                        .problems
                        .iter()
                        .all(|problem| table_name(&problem.file).is_some());
                    problems.extend(
                        err.problems
                            .into_iter()
                            .map(|problem| ContentProblem::release(problem.to_string())),
                    );
                    only_compiled_tables
                })
            };
            match load_items(profile_source) {
                Ok(items) => items,
                // Full validation already recorded the compiled-table errors. Recover the release's
                // profile with reference checks deferred so the server can collect more asset problems.
                Err(only_compiled_tables) if only_compiled_tables => {
                    load_items(&DeferredReferenceSource(profile_source)).ok()?
                }
                Err(_) => return None,
            }
        } else {
            if !declared {
                return None;
            }
            record_problem(
                ItemProfile::from_profile(Profile::defaults(&schema, &engine_tbls), &engine_tbls)
                    .map_err(|error| ContentError::Profile(error.to_string())),
                problems,
            )?
        };
        let chunks = loader.take_chunks();
        drop(loader);
        let rules = (|| {
            let tables = open_tables(items.profile(), &source).map_err(|error| LoadError {
                problems: vec![LoadProblem::Table(error.to_string())],
            })?;
            let mut source = RuleSource::new(script, Arc::new(tables), chunks);
            source.capacity = items
                .profile()
                .int("inventory.capacity")
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(u32::MAX);
            source.event_rules = event_rules;
            source.equip_requirements = items.requirements().clone();
            source.prices = crate::inventory::prices::Prices::load(items.profile());
            source.storage_open_fee = items.profile().int("storage.open_fee").unwrap_or_default();
            source.trade_cross_nation = items.profile().bool("trade.cross_nation").unwrap_or(true);
            source.party_share_range = items.profile().float("party.share_range").unwrap_or(50.0);
            let zone = Arc::new(source);
            let session = zone.load()?;
            Ok::<_, LoadError>(ValidatedRules {
                session,
                zone,
                event_rule_exports,
            })
        })()
        .inspect_err(|error| problems.push(ContentProblem::release(error.to_string())))
        .ok();
        Some((items, rules))
    }
}

pub(crate) fn record_problem<T>(
    result: Result<T, impl fmt::Display>,
    problems: &mut Vec<ContentProblem>,
) -> Option<T> {
    result
        .inspect_err(|error| problems.push(ContentProblem::release(error.to_string())))
        .ok()
}

fn reject_problems<T>(value: Option<T>, problems: &[ContentProblem]) -> Result<T, ContentError> {
    if problems.is_empty() {
        return value
            .ok_or_else(|| ContentError::Validation("content validation did not complete".to_owned()));
    }
    Err(ContentError::Validation(
        problems
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    ))
}

/// Loads and validates a content release for server start-up (SRV-001, SRV-004, ARCH-043, PKG-072).
pub fn load_content(config: &ContentConfig) -> Result<ContentBundle, ContentError> {
    let (report, bundle) = validate_opened_release(config, open_release(config)?, None);
    for warning in &report.warnings {
        warn!("{warning}");
    }
    let bundle = reject_problems(bundle, &report.problems)?;
    info!(
        realm = %report.release.realm,
        channel = %report.release.channel,
        release = report.release.release.get(),
        tables = bundle.tables.len(),
        hosted_zones = bundle.hosted_zones.len(),
        "loaded server content release"
    );
    Ok(bundle)
}

/// Validates server-side content and the client assets covered by TST-041, reporting all problems.
pub fn check_content(config: &ContentConfig) -> Result<ContentCheckReport, ContentError> {
    check_content_with_war(config, &crate::war::Settings::default())
}

pub(crate) fn check_content_with_war(
    config: &ContentConfig,
    war: &crate::war::Settings,
) -> Result<ContentCheckReport, ContentError> {
    let (report, _) = validate_opened_release(config, open_release(config)?, Some(war));
    Ok(report)
}

/// SRV-032 revalidates the running release using the startup content checks.
pub(crate) fn load_reload_content(
    config: &ContentConfig,
    running: &ReleaseIdentity,
) -> Result<ContentBundle, ContentError> {
    // An unsuccessful reload must leave the running release's rollback history intact.
    let opened = open_release_with_history(config, false)?;
    let candidate = opened.manifest.identity();
    if &candidate != running {
        return Err(ContentError::Validation(format!(
            "release {} on {}/{} requires a restart (running release {} on {}/{})",
            candidate.release,
            candidate.realm,
            candidate.channel,
            running.release,
            running.realm,
            running.channel,
        )));
    }
    let (report, bundle) = validate_opened_release(config, opened, None);
    for warning in &report.warnings {
        warn!("{warning}");
    }
    reject_problems(bundle, &report.problems)
}

fn validate_opened_release(
    config: &ContentConfig,
    opened: OpenedRelease,
    check_startup: Option<&crate::war::Settings>,
) -> (ContentCheckReport, Option<ContentBundle>) {
    let release = opened.manifest.identity();
    let finish = |diagnostics: ContentDiagnostics, assets_checked, zones_checked, bundle| {
        (
            ContentCheckReport {
                release,
                assets_checked,
                zones_checked,
                problems: diagnostics.problems,
                warnings: diagnostics.warnings,
            },
            bundle,
        )
    };
    let mut diagnostics = ContentDiagnostics::default();
    let problems = &mut diagnostics.problems;
    if let Some(problem) = opened.realm_problem() {
        problems.push(ContentProblem::release(problem.to_string()));
    }
    if check_startup.is_some() {
        record_problem(
            crate::net::release_hello(config, &opened.manifest, opened.hash),
            problems,
        );
    }
    let mut zone_assets = ZoneAssets {
        events: opened.read_event_sets(problems),
        ..ZoneAssets::default()
    };
    let event_rules = data::events::rule_names(&zone_assets.events, problems);
    let validated_profile = opened.profile_for_validation(config.script, event_rules, problems);
    let profile = validated_profile.as_ref().map(|(items, _)| items.profile());
    let collect_string_ids = !zone_assets.events.is_empty()
        || validated_profile
            .as_ref()
            .and_then(|(_, rules)| rules.as_ref())
            .is_some_and(|rules| rules.session.is_scripted("recommend"));
    let mut assets_checked = 0usize;
    let mut tables = BTreeMap::new();
    // Check roles and blobs across the release. Decoding tables and environments requires a loaded profile.
    for asset in opened.resolver.assets_for(Role::Both) {
        let entry = asset.entry();
        check_server_data_asset(&entry.id, entry.kind, entry.role, problems);
        if entry.kind == AssetKind::Events {
            assets_checked += usize::from(entry.role != Role::Client);
            continue;
        }
        if entry.role == Role::Client {
            if entry.kind == AssetKind::Strings
                && collect_string_ids
                && let Ok(bytes) = opened.resolver.read(&entry.id)
                && let Ok(table) = strings::read(bytes, entry.id.as_str())
            {
                Arc::make_mut(&mut zone_assets.strings).extend(table.entries().map(|(id, _)| id.to_owned()));
            }
            continue;
        }
        assets_checked += 1;
        let bytes = match opened.resolver.read(&entry.id) {
            Ok(bytes) => bytes,
            Err(err) => {
                problems.push(ContentProblem::asset(entry.id.to_string(), err.to_string()));
                continue;
            }
        };

        validate_server_asset(
            &entry.id,
            entry.kind,
            bytes,
            profile,
            &config.limits,
            collect_string_ids,
            &mut tables,
            &mut zone_assets,
            problems,
        );
    }

    let Some((items, rules)) = validated_profile else {
        return finish(diagnostics, assets_checked, 0, None);
    };
    let profile = items.profile().clone();
    let (rules, zone_rules) = match rules {
        Some(rules) => {
            data::events::warn_missing_rules(
                &zone_assets.events,
                &rules.event_rule_exports,
                &mut diagnostics.warnings,
            );
            (Some(Arc::new(Mutex::new(rules.session))), Some(rules.zone))
        }
        None => (None, None),
    };
    let mut hosted_zones = BTreeMap::new();
    let mut geometry = BTreeMap::new();
    let mut zones_checked = 0;
    match tables.get(ZONES) {
        None => problems.push(ContentProblem::asset(ZONES_ID, "missing zones table")),
        Some(zones_table) => {
            for row in zones_table.rows() {
                let mut record = |message| problems.push(ContentProblem::asset(ZONES_ID, message));
                let id = zone_id(&row).inspect_err(|err| record(err.clone())).ok();
                let visual = zone_asset(&opened.resolver, &row)
                    .inspect_err(|err| record(err.clone()))
                    .ok();
                if matches!(row.get("server"), Some(Value::Asset(_))) {
                    zones_checked += 1;
                }
                let server = server_zone_asset(&opened.resolver, &row)
                    .inspect_err(|err| record(err.clone()))
                    .ok()
                    .flatten();
                if let (Some(id), Some(asset_id)) = (id, server)
                    && let Some(data) = zone_assets.server.get(&asset_id)
                {
                    if let Some(visual) = visual {
                        if opened
                            .resolver
                            .get(&visual)
                            .is_some_and(|asset| asset.entry().role == Role::Client)
                        {
                            record(format!(
                                "row {id} column zone: {visual} must be server-accessible for a hosted zone"
                            ));
                        } else {
                            geometry.insert(id, visual);
                        }
                    }
                    hosted_zones.insert(
                        id,
                        HostedZone {
                            id,
                            asset_id,
                            data: Arc::clone(data),
                        },
                    );
                }
            }
            // Cross-check warp targets for all parsed `.cszsrv` files.
            for (id, server_zone) in &zone_assets.server {
                for (i, warp) in server_zone.warps.iter().enumerate() {
                    if zones_table.find(KeyRef::U32(u32::from(warp.to_zone))).is_none() {
                        problems.push(ContentProblem::asset(
                            id.to_string(),
                            format!(
                                "warp[{i}].to_zone: zone {} not found in tables/zones.cstbl",
                                warp.to_zone
                            ),
                        ));
                    }
                }
            }
        }
    }

    if hosted_zones.is_empty() {
        problems.push(ContentProblem::release(
            "release contains no hosted zones (SRV-004)",
        ));
    }

    let client_targets =
        read_client_reference_tables(&opened.resolver, &tables, &profile, &config.limits, problems);
    if let Some(war) = check_startup {
        crate::war::validate_content(&profile, &tables, config, war, problems);
    } else {
        crate::war::validate_ruler_profile(&profile, &tables, problems);
    }
    data::check_table_references(&tables, &client_targets, &mut diagnostics);
    for name in [
        item_server::SHOP_ITEMS,
        item_server::DROP_ENTRIES,
        item_server::SERVICE_RECIPES,
    ] {
        if let Some(table) = tables.get(name) {
            item_server::validate_item_numbers(
                &profile,
                name,
                table,
                tables.get(ITEMS).map(Arc::as_ref),
                tables.get(ITEM_VARIANTS).map(Arc::as_ref),
                |warning, message| {
                    let problem = ContentProblem::asset(compiled_table_id(name), message);
                    if warning {
                        diagnostics.warnings.push(problem);
                    } else {
                        diagnostics.problems.push(problem);
                    }
                },
            );
        }
    }
    let inventory = ItemCatalog::open(
        items,
        &ServerProfileSource(&opened.resolver),
        ItemAudience::Server,
    )
    .map_err(|error| error.to_string())
    .and_then(|catalog| InventoryProfile::load(catalog, &tables));
    let Some(inventory) = record_problem(inventory, &mut diagnostics.problems).map(Arc::new) else {
        return finish(diagnostics, assets_checked, zones_checked, None);
    };

    let server_data = Arc::new(ServerData::load(
        &tables,
        &hosted_zones,
        &geometry,
        &zone_assets,
        &client_targets,
        &opened.resolver,
        &profile,
        &mut diagnostics,
        &inventory,
    ));

    let bundle = ContentBundle {
        release: opened.manifest,
        release_hash: opened.hash,
        resolver: Arc::new(opened.resolver),
        profile,
        tables,
        hosted_zones,
        server_data,
        inventory,
        rules,
        zone_rules,
    };
    // Startup and reload still run these loaders when constructing their live services.
    if check_startup.is_some() {
        let problems = &mut diagnostics.problems;
        record_problem(crate::clock::Settings::load(&bundle), problems);
        crate::zone::validate_content(&bundle, &geometry, problems);
        record_problem(
            crate::social::Settings::load(&bundle, &bundle.inventory),
            problems,
        );
        crate::clans::Settings::validate_content(&bundle, problems);
        let window_tables = release_tables(&bundle, &config.limits, problems);
        playability::check(&bundle, &window_tables, &mut diagnostics);
    }
    finish(diagnostics, assets_checked, zones_checked, Some(bundle))
}

fn zone_id(row: &RowRef<'_>) -> Result<ZoneId, String> {
    match row.key() {
        KeyRef::U32(id) => ZoneId::try_from(id)
            .ok()
            .filter(|&id| id != 0)
            .ok_or_else(|| format!("zone id {id} out of u16 range 1..=65535")),
        key => Err(format!("unexpected non-u32 zone key {key}")),
    }
}

pub(crate) fn zone_asset(resolver: &Resolver, row: &RowRef<'_>) -> Result<AssetId, String> {
    resolve_zone_asset(resolver, row, "zone", ".cszone", None)
}

pub(crate) fn server_zone_asset(resolver: &Resolver, row: &RowRef<'_>) -> Result<Option<AssetId>, String> {
    if matches!(row.get("server"), Some(Value::Null)) {
        return Ok(None);
    }
    resolve_zone_asset(resolver, row, "server", ZONE_SERVER_SUFFIX, Some(Role::Server)).map(Some)
}

fn resolve_zone_asset(
    resolver: &Resolver,
    row: &RowRef<'_>,
    column: &str,
    suffix: &str,
    role: Option<Role>,
) -> Result<AssetId, String> {
    let field = || format!("row {} column {column}", row.key());
    let Some(Value::Asset(asset)) = row.get(column) else {
        return Err(format!("{}: expected a {suffix} asset ID", field()));
    };
    if !asset.ends_with(suffix) {
        return Err(format!(
            "{}: expected a {suffix} asset ID, got {asset:?}",
            field()
        ));
    }
    let id = asset
        .parse::<AssetId>()
        .map_err(|err| format!("{}: invalid asset ID {asset:?}: {err}", field()))?;
    let entry = resolver
        .get(&id)
        .ok_or_else(|| format!("{}: missing asset {id}", field()))?
        .entry();
    if entry.kind != AssetKind::Zone || role.is_some_and(|role| role != entry.role) {
        let qualifier = role.map_or_else(String::new, |role| format!(" and role {role}"));
        return Err(format!(
            "{}: {id} must have kind zone{qualifier} (found {} / {})",
            field(),
            entry.kind,
            entry.role
        ));
    }
    Ok(id)
}

fn check_server_data_asset(id: &AssetId, kind: AssetKind, role: Role, problems: &mut Vec<ContentProblem>) {
    let name = id.as_str();
    let required = if name == cs_profile::engine::environment::WORLD_WEATHER_FILE {
        if kind != AssetKind::Profile {
            problems.push(ContentProblem::asset(
                id.to_string(),
                format!("expected kind profile, found {kind}"),
            ));
        }
        Some(cs_profile::engine::environment::WORLD_WEATHER_ROLE)
    } else if cs_server_data::profiles::is_world_file(name) {
        // PKG-034 (Q-1532): the packer's rule, applied to whatever composed the release.
        if kind != AssetKind::Profile {
            problems.push(ContentProblem::asset(
                id.to_string(),
                format!("expected kind profile, found {kind}"),
            ));
        }
        if let Err(error) = cs_server_data::profiles::world_file_role(name, Some(role)) {
            problems.push(ContentProblem::asset(id.to_string(), error));
        }
        None
    } else if name.ends_with(WALK_SUFFIX) || name.ends_with(ZONE_SERVER_SUFFIX) {
        if kind != AssetKind::Zone {
            problems.push(ContentProblem::asset(
                id.to_string(),
                format!("expected kind zone, found {kind}"),
            ));
        }
        Some(Role::Server)
    } else if name.ends_with(".csevt") {
        if kind != AssetKind::Events {
            problems.push(ContentProblem::asset(
                id.to_string(),
                format!("expected kind events, found {kind}"),
            ));
        }
        Some(Role::Server)
    } else if let Some(role) = table_name(name).and_then(data::required_table_role) {
        if kind != AssetKind::Table {
            problems.push(ContentProblem::asset(
                id.to_string(),
                format!("expected kind table, found {kind}"),
            ));
        }
        Some(role)
    } else {
        None
    };
    if let Some(required) = required
        && required != role
    {
        problems.push(ContentProblem::asset(
            id.to_string(),
            format!("requires role {required} (found {role})"),
        ));
    }
}

fn client_reference_names(tables: &BTreeMap<String, Arc<Table>>) -> BTreeSet<&str> {
    data::reference_targets(tables)
        .into_iter()
        .chain(["portraits", "quests", "items"])
        .collect()
}

fn read_client_reference_tables(
    resolver: &Resolver,
    tables: &BTreeMap<String, Arc<Table>>,
    profile: &Profile,
    limits: &Limits,
    problems: &mut Vec<ContentProblem>,
) -> BTreeMap<String, Table> {
    client_reference_names(tables)
        .into_iter()
        .filter_map(|name| {
            let id: AssetId = compiled_table_id(name).parse().ok()?;
            let asset = resolver.get(&id)?.entry();
            if asset.kind != AssetKind::Table || asset.role != Role::Client {
                return None;
            }
            let table = resolver
                .read(&id)
                .map_err(|error| error.to_string())
                .and_then(|bytes| open_table(name, &id, bytes, profile, limits))
                .inspect_err(|error| problems.push(ContentProblem::asset(id.to_string(), error.clone())))
                .ok()?;
            Some((name.to_owned(), table))
        })
        .collect()
}

/// Every table of the release, client-role ones included, for TST-041's window binding check: the client binds
/// controls from client tables (skill trees, item services and the like), and the operator's store holds every
/// blob. The loop in [validate_opened_release] skips client-role assets, so their open errors are reported here,
/// except for the reference tables [read_client_reference_tables] already opened and reported.
fn release_tables(
    bundle: &ContentBundle,
    limits: &Limits,
    problems: &mut Vec<ContentProblem>,
) -> BTreeMap<String, Table> {
    let reported = client_reference_names(&bundle.tables);
    let mut tables = BTreeMap::new();
    for asset in bundle.resolver.assets_for(Role::Both) {
        let entry = asset.entry();
        let Some(name) = table_name(entry.id.as_str()).filter(|_| entry.kind == AssetKind::Table) else {
            continue;
        };
        let opened = bundle
            .resolver
            .read(&entry.id)
            .map_err(|error| format!("{}: {error}", entry.id))
            .and_then(|bytes| open_table(name, &entry.id, bytes, &bundle.profile, limits));
        match opened {
            Ok(table) => {
                tables.insert(name.to_owned(), table);
            }
            // Server-role and shared tables were opened and reported by the release loop.
            Err(error) if entry.role == Role::Client && !reported.contains(name) => {
                problems.push(ContentProblem::asset(entry.id.to_string(), error));
            }
            Err(_) => {}
        }
    }
    tables
}

#[allow(clippy::too_many_arguments)]
fn validate_server_asset(
    id: &AssetId,
    kind: AssetKind,
    bytes: Vec<u8>,
    profile: Option<&Profile>,
    limits: &Limits,
    collect_string_ids: bool,
    tables: &mut BTreeMap<String, Arc<Table>>,
    zone_assets: &mut ZoneAssets,
    problems: &mut Vec<ContentProblem>,
) {
    let mut record = |msg: String| problems.push(ContentProblem::asset(id.to_string(), msg));

    match kind {
        AssetKind::Zone => {
            if id.as_str().ends_with(ZONE_SERVER_SUFFIX) {
                if let Some(parsed) = data::read_server_zone(id, &bytes, problems) {
                    zone_assets.server.insert(id.clone(), Arc::new(parsed));
                }
            } else if id.as_str().ends_with(WALK_SUFFIX) {
                match WalkGrid::from_slice(&bytes) {
                    Ok(grid) => {
                        zone_assets.walk.insert(id.clone(), Arc::new(grid));
                    }
                    Err(err) => record(err.to_string()),
                }
            } else if id.as_str().ends_with(".cszone") {
                match zone::Zone::from_slice(&bytes) {
                    Ok(zone) => {
                        zone_assets.geometry.insert(id.clone(), zone.header.terrain);
                    }
                    Err(err) => record(err.to_string()),
                }
            } else {
                record("expected a .cszone, .cszsrv or .cswalk asset ID".to_owned());
            }
        }
        AssetKind::Table => {
            let Some(name) = table_name(id.as_str()) else {
                record("invalid compiled table asset ID".to_owned());
                return;
            };
            let Some(profile) = profile else { return };
            match open_table(name, id, bytes, profile, limits) {
                Ok(table) => {
                    tables.insert(name.to_owned(), Arc::new(table));
                }
                Err(msg) => record(msg),
            }
        }
        AssetKind::Terrain => match terrain::read(&bytes) {
            Ok(terrain) => {
                zone_assets.terrain.insert(id.clone(), terrain.header);
            }
            Err(err) => record(err.to_string()),
        },
        AssetKind::Environment => {
            let Some(profile) = profile else { return };
            let day_length = profile
                .int(cs_profile::engine::environment::DAY_LENGTH)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(environment::DEFAULT_DAY_LENGTH);
            if let Err(err) = environment::validate(id.as_str(), &bytes, day_length) {
                record(err.to_string());
            }
        }
        AssetKind::Strings => match strings::read(bytes, id.as_str()) {
            Ok(table) if collect_string_ids => {
                Arc::make_mut(&mut zone_assets.strings).extend(table.entries().map(|(id, _)| id.to_owned()));
            }
            Ok(_) => {}
            Err(err) => record(err.to_string()),
        },
        AssetKind::Mesh => {
            if let Err(err) = mesh::validate(&bytes) {
                record(err.to_string());
            }
        }
        AssetKind::Skeleton => {
            if let Err(err) = skeleton::validate(&bytes) {
                record(err.to_string());
            }
        }
        AssetKind::Animation => {
            let result = if id.as_str().ends_with(".csclips") {
                clips::validate(&bytes).map(|_| ()).map_err(|e| e.to_string())
            } else {
                timeline::validate(&bytes).map(|_| ()).map_err(|e| e.to_string())
            };
            if let Err(err) = result {
                record(err);
            }
        }
        AssetKind::Part => {
            if let Err(err) = part::validate(&bytes) {
                record(err.to_string());
            }
        }
        AssetKind::Plug => {
            if let Err(err) = plug::validate(&bytes) {
                record(err.to_string());
            }
        }
        AssetKind::Character => {
            if let Err(err) = descriptor::validate(&bytes) {
                record(err.to_string());
            }
        }
        AssetKind::Texture => {
            let result = if id.as_str().ends_with(".cstexseq") {
                texture::sequence::validate(&bytes).map_err(|err| err.to_string())
            } else {
                texture::validate(&bytes).map_err(|err| err.to_string())
            };
            if let Err(err) = result {
                record(err.to_string());
            }
        }
        AssetKind::Font => {
            if let Err(err) = font::validate(&bytes) {
                record(err.to_string());
            }
        }
        AssetKind::Layout => {
            if let Err(err) = layout::validate(&bytes) {
                record(err.to_string());
            }
        }
        AssetKind::Sound | AssetKind::Music => {
            if let Err(err) = audio::validate(&bytes) {
                record(err.to_string());
            }
        }
        AssetKind::Script => {
            if let Err(err) = std::str::from_utf8(&bytes) {
                record(format!("script is not valid UTF-8: {err}"));
            }
        }
        AssetKind::Events => {}
        AssetKind::Profile | AssetKind::Effect | AssetKind::Raw => {
            // Profile assets are validated collectively by the profile and rule loader.
            // Effects and raw assets have already passed blob hash verification.
        }
    }
}

fn open_table(
    name: &str,
    id: &AssetId,
    bytes: Vec<u8>,
    profile: &Profile,
    limits: &Limits,
) -> Result<Table, String> {
    let schema = profile
        .tables()
        .schema(name)
        .ok_or_else(|| format!("{id}: table {name:?} has no schema in the profile"))?;
    let max_bytes = usize::try_from(limits.max_asset_size).unwrap_or(usize::MAX);
    let expected = schema.hash();
    let options = ReadOptions {
        max_bytes,
        expected_schema: (name != "quests").then_some(expected),
    };
    let table = Table::from_vec(bytes, &options).map_err(|err| format!("{id}: {err}"))?;
    let found = table.schema().hash();
    if found != expected
        && !(name == "quests"
            && data::quests::legacy_schema(schema).is_ok_and(|legacy| found == legacy.hash()))
    {
        return Err(format!(
            "{id}: {}",
            TableError::SchemaMismatch { expected, found }
        ));
    }
    if matches!(name, item_server::SERVICE_RECIPES | item_server::PRODUCTION) {
        cs_profile::engine::npcs::validate_table(id.as_str(), name, &table, |_, _| None)?;
    }
    Ok(table)
}

fn table_name(asset_id: &str) -> Option<&str> {
    let rest = asset_id.strip_prefix("tables/")?;
    let name = rest.strip_suffix(".cstbl")?;
    cs_formats::table::ids::is_valid_table_name(name).then_some(name)
}

pub(crate) fn locate_release(path: &Path, channel: &Channel) -> Result<(PathBuf, PathBuf), ContentError> {
    let meta = fs::metadata(path).map_err(|source| ContentError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if meta.is_file() {
        let parent = path
            .parent()
            .ok_or_else(|| ContentError::MissingRelease(path.to_path_buf()))?;
        let store_root = if parent.file_name().is_some_and(|n| n == "channels") {
            parent.parent().unwrap_or(parent)
        } else {
            parent
        };
        return Ok((path.to_path_buf(), store_root.to_path_buf()));
    }
    if meta.is_dir() {
        let channel_release = path.join("channels").join(format!("{channel}.release"));
        if channel_release.is_file() {
            return Ok((channel_release, path.to_path_buf()));
        }
        let current_marker = path.join("current");
        if current_marker.is_file() {
            let raw = read_bounded(&current_marker, 4096)?;
            let text = std::str::from_utf8(&raw)
                .map_err(|_| ContentError::Validation(format!("{current_marker:?}: expected UTF-8")))?;
            let rel = text.trim();
            if !rel.is_empty() {
                let candidate = path.join(rel);
                if candidate.is_file() {
                    return Ok((candidate, path.to_path_buf()));
                }
            }
        }
        return Err(ContentError::MissingRelease(channel_release));
    }
    Err(ContentError::MissingRelease(path.to_path_buf()))
}

fn signature_path(release: &Path) -> PathBuf {
    let mut path = release.as_os_str().to_owned();
    path.push(".sig");
    PathBuf::from(path)
}

fn release_frame_limit(limits: &Limits) -> u64 {
    let maximum = usize::try_from(limits.max_manifest_size).unwrap_or(isize::MAX as usize);
    zstd::compress_bound(maximum).min(isize::MAX as usize) as u64
}

fn read_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, ContentError> {
    let meta = fs::metadata(path).map_err(|source| ContentError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if meta.len() > max_bytes {
        return Err(ContentError::FileTooLarge {
            path: path.to_path_buf(),
            max_bytes,
        });
    }
    let file = File::open(path).map_err(|source| ContentError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|source| ContentError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(ContentError::FileTooLarge {
            path: path.to_path_buf(),
            max_bytes,
        });
    }
    Ok(bytes)
}
