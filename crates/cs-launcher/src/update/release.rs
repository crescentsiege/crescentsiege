use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::num::NonZeroU64;
use std::path::Path;
use std::time::Duration;

use cs_pack_core::{
    AssetEntry, BlobHash, Channel, KeyId, Limits, PackageManifest, RealmId, ReleaseIdentity, ReleaseManifest,
    ReleasePackage, Resolver, Role, SignatureFile, SupportedFormats, TrustedKey,
};
use cs_platform::fs::atomic_write;
use cs_profile::ApiVersion;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::cache::{RealmCache, validate_channel};
use crate::read_bounded;

use super::download::{Blob, Downloads, Job, blob_url, object_url};
use super::{UpdateError, UpdateStep, remove_file_if_exists};

pub(super) struct SignedRelease {
    pub manifest: ReleaseManifest,
    release: Vec<u8>,
    signatures: Vec<u8>,
    pub signers: BTreeSet<KeyId>,
}

impl SignedRelease {
    pub fn fetch(
        downloads: &Downloads,
        base: &Url,
        realm: &RealmId,
        channel: &Channel,
        keys: &[TrustedKey],
    ) -> Result<Self, UpdateError> {
        validate_channel(channel)?;
        let release_url = object_url(base, &["channels", &format!("{channel}.release")])?;
        let signature_url = object_url(base, &["channels", &format!("{channel}.release.sig")])?;
        let max = downloads.limits.max_manifest_size;
        let fetch = || {
            Ok((
                downloads.file(&release_url, max)?,
                downloads.file(&signature_url, max)?,
            ))
        };
        let (release, signatures) = fetch()?;
        match Self::verify(release, signatures, realm, channel, keys, downloads.limits) {
            Err(UpdateError::Signature(first)) => {
                downloads.control.delay(Duration::from_secs(5))?;
                let (release, signatures) = fetch().map_err(|error| {
                    if matches!(error, UpdateError::Cancelled) {
                        error
                    } else {
                        UpdateError::Signature(first)
                    }
                })?;
                Self::verify(release, signatures, realm, channel, keys, downloads.limits)
            }
            result => result,
        }
    }

    pub fn current(
        cache: &RealmCache,
        realm: &RealmId,
        channel: &Channel,
        keys: &[TrustedKey],
        limits: Limits,
    ) -> Result<Option<Self>, UpdateError> {
        let Some((current_channel, number)) = current(cache)? else {
            return Ok(None);
        };
        if &current_channel != channel {
            return Ok(None);
        }
        let files = cache.release(channel, number)?;
        let limit = usize::try_from(limits.max_manifest_size).unwrap_or(usize::MAX);
        let release = read_bounded(&files.manifest, limit)?;
        let signatures = read_bounded(&files.signature, limit)?;
        let verified = Self::verify(release, signatures, realm, channel, keys, limits)?;
        if verified.manifest.identity().release != number {
            return Err(UpdateError::Invalid(
                "signed release number differs from the current marker",
            ));
        }
        Ok(Some(verified))
    }

    fn verify(
        release: Vec<u8>,
        signatures: Vec<u8>,
        realm: &RealmId,
        channel: &Channel,
        keys: &[TrustedKey],
        limits: Limits,
    ) -> Result<Self, UpdateError> {
        if release.len() as u64 > limits.max_manifest_size
            || signatures.len() as u64 > limits.max_manifest_size
        {
            return Err(UpdateError::Invalid(
                "signed release files exceed the manifest byte limit",
            ));
        }
        let signers = SignatureFile::parse(&signatures)?
            .verify(&release, keys)?
            .verified_key_ids;
        let manifest = ReleaseManifest::decode_zstd(&release, &limits)?;
        let identity = manifest.identity();
        if &identity.realm != realm || &identity.channel != channel {
            return Err(UpdateError::Invalid(
                "signed release names a different realm or channel",
            ));
        }
        Ok(Self {
            manifest,
            release,
            signatures,
            signers,
        })
    }

    pub fn check_history(&self, cache: &RealmCache, reset: bool) -> Result<(), UpdateError> {
        History::load(cache)?.check(cache, &self.record(), reset)?;
        let identity = self.manifest.identity();
        // A reset authorizes a lower number, not a different release at a number
        // whose bytes are already accepted in this cache.
        let files = cache.release(&identity.channel, identity.release)?;
        if files.manifest.try_exists()? && digest_file(&files.manifest)? != self.record().digest {
            return Err(UpdateError::ChangedRelease {
                release: identity.release,
            });
        }
        Ok(())
    }

    pub fn write(&self, cache: &RealmCache) -> Result<(), UpdateError> {
        let identity = self.manifest.identity();
        let files = cache.release(&identity.channel, identity.release)?;
        fs::create_dir_all(cache.releases())?;
        if !files.manifest.try_exists()? {
            atomic_write(&files.manifest, &self.release)?;
        } else if digest_file(&files.manifest)? != self.record().digest {
            return Err(UpdateError::ChangedRelease {
                release: identity.release,
            });
        }
        atomic_write(&files.signature, &self.signatures)?;
        Ok(())
    }

    pub fn accept(&self, cache: &RealmCache) -> Result<(), UpdateError> {
        let mut history = History::load(cache)?;
        history.pending = Some(self.record());
        history.save(cache)?;
        let identity = self.manifest.identity();
        cache.write_current(&identity.channel, identity.release)?;
        // The marker already committed the pending history entry. A restart can
        // finish this write if the process stops on either side of the rename.
        history.recover(cache)?;
        if let Err(error) = history.save(cache) {
            tracing::warn!(%error, "could not finalize release history");
        }
        Ok(())
    }

    fn record(&self) -> HistoryEntry {
        HistoryEntry {
            identity: self.manifest.identity(),
            digest: BlobHash::digest(&self.release),
        }
    }
}

fn digest_file(path: &Path) -> io::Result<BlobHash> {
    let mut hash = blake3::Hasher::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(BlobHash::from_bytes(*hash.finalize().as_bytes()))
}

pub(super) fn current(cache: &RealmCache) -> io::Result<Option<(Channel, NonZeroU64)>> {
    let bytes = match read_bounded(&cache.current(), 54) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    parse_current(&bytes).map(Some)
}

pub(crate) fn parse_current(bytes: &[u8]) -> io::Result<(Channel, NonZeroU64)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid current release marker");
    if bytes.len() > 54 {
        return Err(invalid());
    }
    let (channel, number) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|line| line.strip_suffix('\n'))
        .and_then(|line| line.split_once(' '))
        .ok_or_else(invalid)?;
    let channel = channel.parse().map_err(|_| invalid())?;
    validate_channel(&channel)?;
    if !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    Ok((channel, number.parse().map_err(|_| invalid())?))
}

const MAX_HISTORY: usize = 4 * 1024 * 1024;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct History {
    entries: Vec<HistoryEntry>,
    pending: Option<HistoryEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryEntry {
    identity: ReleaseIdentity,
    digest: BlobHash,
}

impl History {
    fn load(cache: &RealmCache) -> Result<Self, UpdateError> {
        let mut history = match read_bounded(&cache.history(), MAX_HISTORY) {
            Ok(bytes) => parse_history(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error.into()),
        };
        history.recover(cache)?;
        Ok(history)
    }

    fn recover(&mut self, cache: &RealmCache) -> Result<(), UpdateError> {
        if let Some(entry) = self.pending.take()
            && current(cache)?.is_some_and(|(channel, release)| {
                channel == entry.identity.channel && release == entry.identity.release
            })
        {
            self.entries.retain(|old| {
                old.identity.realm != entry.identity.realm || old.identity.channel != entry.identity.channel
            });
            self.entries.push(entry);
        }
        Ok(())
    }

    fn check(&self, cache: &RealmCache, candidate: &HistoryEntry, reset: bool) -> Result<(), UpdateError> {
        let identity = &candidate.identity;
        if let Some(old) = self
            .entries
            .iter()
            .find(|old| old.identity.realm == identity.realm && old.identity.channel == identity.channel)
        {
            if identity.release < old.identity.release && !reset {
                return Err(UpdateError::Rollback {
                    requested: identity.release,
                    accepted: old.identity.release,
                });
            }
            if identity.release == old.identity.release && candidate.digest != old.digest {
                return Err(UpdateError::ChangedRelease {
                    release: identity.release,
                });
            }
        } else if let Some((channel, accepted)) = current(cache)?
            && identity.channel == channel
            && identity.release < accepted
            && !reset
        {
            return Err(UpdateError::Rollback {
                requested: identity.release,
                accepted,
            });
        }
        Ok(())
    }

    fn save(&self, cache: &RealmCache) -> Result<(), UpdateError> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_HISTORY {
            return Err(UpdateError::Invalid("release history exceeds its byte limit"));
        }
        atomic_write(cache.history(), &bytes)?;
        Ok(())
    }
}

pub(crate) fn parse_history(bytes: &[u8]) -> Result<History, UpdateError> {
    if bytes.len() > MAX_HISTORY {
        return Err(UpdateError::Invalid("release history exceeds its byte limit"));
    }
    let history: History = serde_json::from_slice(bytes)?;
    let mut keys = BTreeSet::new();
    for entry in &history.entries {
        validate_channel(&entry.identity.channel)?;
        if !keys.insert((&entry.identity.realm, &entry.identity.channel)) {
            return Err(UpdateError::Invalid("duplicate release history entry"));
        }
    }
    if let Some(pending) = &history.pending {
        validate_channel(&pending.identity.channel)?;
    }
    Ok(history)
}

pub(super) struct Packages {
    pub manifests: Vec<PackageManifest>,
    pub blobs: BTreeMap<[u8; 32], Blob>,
    pub keep: HashSet<BlobHash>,
}

impl Packages {
    pub fn load(
        packages: &[ReleasePackage],
        cache: &RealmCache,
        limits: Limits,
        fetch: Option<(&Downloads, &Url, bool)>,
    ) -> Result<Self, UpdateError> {
        let store = cache.blob_store(limits);
        let mut manifests = Vec::new();
        let mut keep = HashSet::new();
        let mut blobs: BTreeMap<[u8; 32], Blob> = BTreeMap::new();
        for package in packages {
            let hash = package.manifest_hash;
            let blob = Blob {
                hash,
                name: package.name.to_string(),
                exact: None,
            };
            let path = cache.package_manifest(hash);
            if let Some((downloads, base, repair)) = fetch {
                if repair && path.try_exists()? && blob.verify(&path, limits).is_err() {
                    remove_file_if_exists(&path)?;
                }
                if !path.try_exists()? {
                    downloads.manifest(cache, base, blob)?;
                }
            }
            // cs-pack-core currently bounds the decoded manifest, but its
            // stored size limit also applies when reusing a local copy.
            if fs::metadata(&path)?.len() > limits.max_manifest_size {
                return Err(UpdateError::Invalid(
                    "stored package manifest exceeds its byte limit",
                ));
            }
            let manifest = PackageManifest::read(&store, hash)?;
            if manifest.name() != &package.name || manifest.version() != &package.version {
                return Err(UpdateError::Invalid(
                    "package identity differs from the signed release",
                ));
            }
            keep.insert(hash);
            for entry in visible(&manifest) {
                if entry.stored_size == 0 {
                    return Err(UpdateError::Invalid("asset declares an empty zstd frame"));
                }
                let blob = Blob::asset(entry);
                if let Some(old) = blobs.insert(*entry.hash.as_bytes(), blob.clone())
                    && old.exact != blob.exact
                {
                    return Err(UpdateError::Invalid(
                        "shared asset blob declares inconsistent sizes",
                    ));
                }
                keep.insert(entry.hash);
            }
            manifests.push(manifest);
        }
        Ok(Self {
            manifests,
            blobs,
            keep,
        })
    }

    pub fn validate(
        &self,
        release: &ReleaseManifest,
        cache: &RealmCache,
        formats: &SupportedFormats,
        profile_api: Option<ApiVersion>,
        limits: Limits,
    ) -> Result<(), UpdateError> {
        // The pack-core resolver currently checks server formats too. Check the
        // client-facing subset here and let it validate stack structure.
        let mut structural_formats = SupportedFormats::new();
        for manifest in &self.manifests {
            if let Some(client_api) = profile_api
                && let Some(package_api) = manifest.profile_api()
                && manifest.carries_profile()
            {
                client_api.check_package_major(package_api).map_err(|source| {
                    UpdateError::IncompatibleProfileApi {
                        package: manifest.name().clone(),
                        source,
                    }
                })?;
            }
            for entry in visible(manifest) {
                if !formats.supports(entry.kind, entry.format) {
                    return Err(UpdateError::UnsupportedFormat {
                        asset: entry.id.to_string(),
                        kind: entry.kind,
                        version: entry.format,
                    });
                }
            }
            for entry in manifest.assets() {
                structural_formats.support(entry.kind, 0..=u32::MAX);
            }
        }
        Resolver::resolve(release, &cache.blob_store(limits), &structural_formats)?;
        Ok(())
    }

    pub fn jobs(
        &self,
        cache: &RealmCache,
        base: &Url,
        repair: bool,
        limits: Limits,
    ) -> Result<Vec<Job>, UpdateError> {
        let mut jobs = Vec::new();
        for blob in self.blobs.values() {
            let path = cache.blob(blob.hash);
            if path.try_exists()? {
                if !repair || blob.verify(&path, limits).is_ok() {
                    continue;
                }
                remove_file_if_exists(&path)?;
            }
            jobs.push(Job {
                cache: cache.clone(),
                url: blob_url(base, blob.hash)?,
                blob: blob.clone(),
                step: UpdateStep::Content,
            });
        }
        Ok(jobs)
    }

    pub fn require_blobs(&self, cache: &RealmCache) -> Result<(), UpdateError> {
        for blob in self.blobs.values() {
            if !cache.blob(blob.hash).is_file() {
                return Err(UpdateError::Blob {
                    asset: blob.name.clone(),
                    reason: "missing from the cache".into(),
                });
            }
        }
        Ok(())
    }

    pub fn cleanup(&self, cache: &RealmCache) -> io::Result<()> {
        for prefix in fs::read_dir(cache.blobs())? {
            let prefix = prefix?;
            if !prefix.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(prefix.path())? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let hash = name.strip_suffix(".part").unwrap_or(name).parse::<BlobHash>();
                if let Ok(hash) = hash
                    && !self.keep.contains(&hash)
                {
                    remove_file_if_exists(&entry.path())?;
                }
            }
        }
        Ok(())
    }
}

fn visible(manifest: &PackageManifest) -> impl Iterator<Item = &AssetEntry> {
    manifest
        .assets()
        .iter()
        .filter(|entry| entry.role != Role::Server)
}
