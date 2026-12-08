//! PKG-060/062 build selection, installation and on-disk proof.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use cs_pack_core::realm::BuildHost;
use cs_pack_core::{
    AssetEntry, AssetKind, BlobHash, Channel, KeyId, Limits, PackageManifest, RealmId, ReleasePackage, Role,
    SupportedFormats,
};
use cs_platform::fs::{atomic_write, validate_file_name};
use cs_profile::ApiVersion;
use semver::Version;
use serde::{Deserialize, Deserializer};
use url::Url;

use crate::cache::RealmCache;
use crate::read_bounded;

use super::download::{Downloads, Job};
use super::frame::verify_frame;
use super::release::{Packages, SignedRelease};
use super::{UpdateError, UpdateStep, remove_dir_if_exists};

const FORMATS: &str = "formats.json";
const MAX_VERSION_BYTES: usize = 1024;

#[derive(Debug)]
pub struct InstalledClient {
    pub version: Version,
    pub executable: PathBuf,
}

pub(super) struct CheckedBuild {
    pub client: InstalledClient,
    pub formats: BuildFormats,
}

pub(super) struct BuildFormats {
    pub kinds: SupportedFormats,
    pub profile_api: Option<ApiVersion>,
}

pub(super) struct BuildCache<'host> {
    package: PathBuf,
    host: &'host BuildHost,
    name: String,
    executable: &'static str,
    realm: RealmId,
    channel: Channel,
}

pub(super) struct BuildPlan {
    release: SignedRelease,
    packages: Packages,
    version: Version,
    installed: Option<CheckedBuild>,
    staging: Option<tempfile::TempDir>,
    pub jobs: Vec<Job>,
}

impl<'host> BuildCache<'host> {
    pub fn new(builds: &Path, build_host: &'host BuildHost) -> Result<Self, UpdateError> {
        let (platform, executable) =
            platform().ok_or(UpdateError::Invalid("unsupported client build platform"))?;
        let name = format!("client.{platform}");
        Ok(Self {
            package: host_cache(builds, build_host.url())?.join(&name),
            host: build_host,
            name,
            executable,
            realm: "builds"
                .parse()
                .map_err(|_| UpdateError::Invalid("invalid build realm ID"))?,
            channel: Channel::default(),
        })
    }

    fn store(&self) -> RealmCache {
        RealmCache::new(self.package.join("_store"))
    }

    fn proof(&self, version: &Version, signer: &KeyId) -> RealmCache {
        RealmCache::new(
            self.package
                .join("_proof")
                .join(version.to_string())
                .join(signer.as_str()),
        )
    }

    pub fn cached(&self, limits: Limits) -> Result<Option<CheckedBuild>, UpdateError> {
        let Some(version) = self.current_version()? else {
            return Ok(None);
        };
        let mut proof = Err(UpdateError::Invalid(
            "installed client has no proof signed by a trusted build key",
        ));
        for key in self.host.keys() {
            match SignedRelease::current(
                &self.proof(&version, key.id()),
                &self.realm,
                &self.channel,
                self.host.keys(),
                limits,
            ) {
                Ok(Some(release)) => {
                    proof = Ok(release);
                    break;
                }
                Ok(None) => {}
                Err(error) => proof = Err(error),
            }
        }
        let release = proof?;
        let package = self.select(&release)?;
        if package.version != version {
            return Err(UpdateError::Invalid(
                "installed version differs from its signed build package",
            ));
        }
        let packages = Packages::load(std::slice::from_ref(package), &self.store(), limits, None)?;
        let manifest = self.manifest(&packages, limits)?;
        self.check_installed(manifest, limits).map(Some)
    }

    pub fn plan(&self, downloads: &Downloads) -> Result<BuildPlan, UpdateError> {
        let release = SignedRelease::fetch(
            downloads,
            self.host.url(),
            &self.realm,
            &self.channel,
            self.host.keys(),
        )?;
        let store = self.store();
        release.check_history(&store, false)?;
        let package = self.select(&release)?;
        let version = package.version.clone();
        let packages = Packages::load(
            std::slice::from_ref(package),
            &store,
            downloads.limits,
            Some((downloads, self.host.url(), true)),
        )?;
        let manifest = self.manifest(&packages, downloads.limits)?;
        // A version directory is shared by every signed release of that version.
        // An online check authenticates the manifest with the effective host's keys.
        let installed = self.check_installed(manifest, downloads.limits).ok();
        let mut jobs = if installed.is_none() {
            packages.jobs(&store, self.host.url(), true, downloads.limits)?
        } else {
            Vec::new()
        };
        for job in &mut jobs {
            job.step = UpdateStep::Client;
        }
        Ok(BuildPlan {
            release,
            packages,
            version,
            installed,
            staging: None,
            jobs,
        })
    }

    pub fn prepare(
        &self,
        plan: &mut BuildPlan,
        limits: Limits,
        keep_running: bool,
    ) -> Result<CheckedBuild, UpdateError> {
        if let Some(installed) = plan.installed.take() {
            return Ok(installed);
        }
        let manifest = self.manifest(&plan.packages, limits)?;
        let target = self.package.join(plan.version.to_string());
        if keep_running && target.try_exists()? {
            return Err(UpdateError::Invalid(
                "stop running clients before repairing this build",
            ));
        }
        let (client, staging) = self.stage(manifest, &self.store(), limits)?;
        plan.staging = Some(staging);
        Ok(client)
    }

    pub fn accept(&self, plan: &BuildPlan) -> Result<(), UpdateError> {
        let store = self.store();
        if let Some(staging) = &plan.staging {
            self.install(staging, &plan.version)?;
        }
        for signer in &plan.release.signers {
            let proof = self.proof(&plan.version, signer);
            plan.release.write(&proof)?;
            proof.write_current(&self.channel, plan.release.manifest.identity().release)?;
        }
        plan.release.write(&store)?;
        plan.release.accept(&store)?;
        atomic_write(
            self.package.join("current"),
            format!("{}\n", plan.version).as_bytes(),
        )?;

        Ok(())
    }

    pub fn cleanup_after(&self, plan: &BuildPlan, keep_old: bool) {
        if !keep_old && let Err(error) = self.cleanup(&plan.version) {
            tracing::warn!(%error, "could not clean up old client builds");
        }
        if let Err(error) = plan.packages.cleanup(&self.store())
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "could not clean up old build blobs");
        }
    }

    fn select<'a>(&self, release: &'a SignedRelease) -> Result<&'a ReleasePackage, UpdateError> {
        let mut matching = release
            .manifest
            .packages()
            .iter()
            .filter(|package| package.name.as_str() == self.name);
        let Some(package) = matching.next() else {
            return Err(UpdateError::Invalid(
                "build release has no client package for this platform",
            ));
        };
        if matching.next().is_some()
            || package.version != release.manifest.client().minimum
            || package.version != release.manifest.client().recommended
            || package.version.to_string().len() > MAX_VERSION_BYTES
        {
            return Err(UpdateError::Invalid(
                "build release has inconsistent client versions",
            ));
        }
        Ok(package)
    }

    fn manifest<'a>(
        &self,
        packages: &'a Packages,
        limits: Limits,
    ) -> Result<&'a PackageManifest, UpdateError> {
        let manifest = packages
            .manifests
            .first()
            .ok_or(UpdateError::Invalid("missing build package manifest"))?;
        let mut paths = BTreeSet::new();
        let mut executable = false;
        let mut formats = false;
        for entry in manifest.assets() {
            let id = entry.id.as_str();
            let valid_path = (id == FORMATS || id.starts_with("bin/"))
                && id.split('/').all(|part| validate_file_name(part).is_ok());
            if entry.kind != AssetKind::Raw || entry.role != Role::Client || !valid_path {
                return Err(UpdateError::Invalid("client build contains an invalid asset"));
            }
            for (prefix, _) in id.match_indices('/') {
                if id.get(..prefix).is_some_and(|parent| paths.contains(parent)) {
                    return Err(UpdateError::Invalid("client build assets have conflicting paths"));
                }
            }
            paths.insert(id);
            if id == FORMATS && entry.size > limits.max_manifest_size {
                return Err(UpdateError::Invalid(
                    "formats.json exceeds the manifest byte limit",
                ));
            }
            executable |= id == self.executable;
            formats |= id == FORMATS;
        }
        if !executable || !formats {
            return Err(UpdateError::Invalid(
                "client build is missing its executable or formats.json",
            ));
        }
        Ok(manifest)
    }

    fn current_version(&self) -> Result<Option<Version>, UpdateError> {
        let bytes = match read_bounded(&self.package.join("current"), MAX_VERSION_BYTES + 1) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        parse_build_current(&bytes).map(Some)
    }

    fn check_installed(
        &self,
        manifest: &PackageManifest,
        limits: Limits,
    ) -> Result<CheckedBuild, UpdateError> {
        let root = self.package.join(manifest.version().to_string());
        check_tree(&root, manifest.assets().len())?;
        for entry in manifest.assets() {
            check_installed_file(&root.join(entry.id.as_str()), entry)?;
        }
        self.checked(root, manifest.version(), limits)
    }

    fn checked(&self, root: PathBuf, version: &Version, limits: Limits) -> Result<CheckedBuild, UpdateError> {
        let max = usize::try_from(limits.max_manifest_size).unwrap_or(usize::MAX);
        let formats = parse_formats(&read_bounded(&root.join(FORMATS), max)?, max)?;
        Ok(CheckedBuild {
            formats,
            client: InstalledClient {
                version: version.clone(),
                executable: root.join(self.executable),
            },
        })
    }

    fn stage(
        &self,
        manifest: &PackageManifest,
        cache: &RealmCache,
        limits: Limits,
    ) -> Result<(CheckedBuild, tempfile::TempDir), UpdateError> {
        fs::create_dir_all(&self.package)?;
        let root = self.package.join(manifest.version().to_string());
        let staging = tempfile::tempdir_in(&self.package)?;
        for entry in manifest.assets() {
            let path = staging.path().join(entry.id.as_str());
            let parent = path
                .parent()
                .ok_or(UpdateError::Invalid("invalid build asset path"))?;
            fs::create_dir_all(parent)?;
            let mut file = File::create_new(&path)?;
            verify_frame(
                &cache.blob(entry.hash),
                entry.hash,
                Some((entry.size, entry.stored_size)),
                limits.max_asset_size,
                &mut file,
            )?;
            #[cfg(unix)]
            if entry.id.as_str().starts_with("bin/") {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
            file.sync_all()?;
        }
        let checked = self.checked(staging.path().to_owned(), manifest.version(), limits)?;
        Ok((
            CheckedBuild {
                formats: checked.formats,
                client: InstalledClient {
                    version: manifest.version().clone(),
                    executable: root.join(self.executable),
                },
            },
            staging,
        ))
    }

    fn install(&self, staging: &tempfile::TempDir, version: &Version) -> Result<(), UpdateError> {
        let root = self.package.join(version.to_string());
        if root.try_exists()? {
            // Only a build that failed verification is replaced in place.
            // Park it while switching the fully verified staging directory.
            let backup = tempfile::tempdir_in(&self.package)?;
            let backup_path = backup.path().join("old");
            fs::rename(&root, &backup_path)?;
            if let Err(error) = fs::rename(staging.path(), &root) {
                fs::rename(backup_path, &root)?;
                return Err(error.into());
            }
        } else {
            fs::rename(staging.path(), &root)?;
        }
        Ok(())
    }

    fn cleanup(&self, current: &Version) -> io::Result<()> {
        let current = current.to_string();
        for entry in fs::read_dir(&self.package)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(name) = name.to_str()
                && name != current
                && Version::parse(name).is_ok()
                && entry.file_type()?.is_dir()
            {
                remove_dir_if_exists(&entry.path())?;
                remove_dir_if_exists(&self.package.join("_proof").join(name))?;
            }
        }
        Ok(())
    }
}

pub(crate) fn parse_build_current(bytes: &[u8]) -> Result<Version, UpdateError> {
    if bytes.len() > MAX_VERSION_BYTES + 1 {
        return Err(UpdateError::Invalid(
            "installed build version marker exceeds its byte limit",
        ));
    }
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|line| line.strip_suffix('\n'))
        .and_then(|version| Version::parse(version).ok())
        .ok_or(UpdateError::Invalid("invalid installed build version marker"))
}

fn check_tree(root: &Path, expected: usize) -> Result<(), UpdateError> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(UpdateError::Invalid("installed client build is not a directory"));
    }
    let mut directories = vec![fs::read_dir(root)?];
    let mut remaining = expected;
    while let Some(directory) = directories.last_mut() {
        let Some(entry) = directory.next() else {
            directories.pop();
            continue;
        };
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() && directories.len() <= 128 {
            directories.push(fs::read_dir(entry.path())?);
        } else if kind.is_file() && remaining > 0 {
            remaining -= 1;
        } else {
            return Err(UpdateError::Invalid("installed client contains unexpected files"));
        }
    }
    if remaining != 0 {
        return Err(UpdateError::Invalid("installed client is missing files"));
    }
    Ok(())
}

fn check_installed_file(path: &Path, entry: &AssetEntry) -> Result<(), UpdateError> {
    let invalid = || UpdateError::Blob {
        asset: entry.id.to_string(),
        reason: "installed file failed verification".into(),
    };
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid());
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if metadata.len() != entry.size {
        return Err(invalid());
    }
    #[cfg(unix)]
    if entry.id.as_str().starts_with("bin/") {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o755 {
            return Err(invalid());
        }
    }
    let mut digest = blake3::Hasher::new();
    let size = io::copy(&mut file.take(entry.size.saturating_add(1)), &mut digest)?;
    if size != entry.size || BlobHash::from_bytes(*digest.finalize().as_bytes()) != entry.hash {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn host_cache(builds: &Path, url: &Url) -> Result<PathBuf, UpdateError> {
    let digest = BlobHash::digest(url.as_str().as_bytes()).to_string();
    let host = digest
        .get(..16)
        .ok_or(UpdateError::Invalid("invalid build host hash"))?;
    Ok(builds.join(host))
}

pub(super) fn platform() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some(("windows-x86-64", "bin/cs-client.exe")),
        ("linux", "x86_64") => Some(("linux-x86-64", "bin/cs-client")),
        ("macos", "aarch64") => Some(("macos-aarch64", "bin/cs-client")),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FormatsFile {
    format: u32,
    kinds: BTreeMap<String, [u32; 2]>,
    #[serde(default, deserialize_with = "deserialize_profile_api")]
    profile_api: Option<ApiVersion>,
}

fn deserialize_profile_api<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ApiVersion>, D::Error> {
    let version = String::deserialize(deserializer)?;
    ApiVersion::parse(&version)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

pub(super) fn parse_formats(bytes: &[u8], max: usize) -> Result<BuildFormats, UpdateError> {
    if bytes.len() > max {
        return Err(UpdateError::Invalid(
            "formats.json exceeds the manifest byte limit",
        ));
    }
    let file: FormatsFile = serde_json::from_slice(bytes)?;
    if file.format != 1 {
        return Err(UpdateError::Invalid("unsupported formats.json version"));
    }
    let mut formats = SupportedFormats::new();
    for (name, [oldest, newest]) in file.kinds {
        if oldest > newest {
            return Err(UpdateError::Invalid("invalid formats.json version range"));
        }
        if let Ok(kind) = name.parse() {
            formats.support(kind, oldest..=newest);
        }
    }
    Ok(BuildFormats {
        kinds: formats,
        profile_api: file.profile_api,
    })
}

// Client precedence ignores semver's build metadata.
pub(super) fn below(version: &Version, required: &Version) -> bool {
    version.cmp_precedence(required).is_lt()
}

impl BuildPlan {
    pub fn requires_install(&self) -> bool {
        self.installed.is_none()
    }

    pub fn version(&self) -> &Version {
        &self.version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkg_062_refuses_unknown_fields_and_invalid_formats_documents() {
        for bytes in [
            br#"{"format":1,"kinds":{},"profile_api":"1.11","unexpected":true}"#.as_slice(),
            br#"{"format":1,"kinds":{},"profile_api":"1"}"#,
            br#"{"format":1,"kinds":{},"profile_api":null}"#,
            br#"{"format":1,"kinds":{},"profile_api":1}"#,
            br#"{"format":1,"kinds":{},"profile_api":"1.11""#,
        ] {
            assert!(matches!(
                parse_formats(bytes, bytes.len()),
                Err(UpdateError::Json(_))
            ));
        }
        let valid = br#"{"format":1,"kinds":{},"profile_api":"1.11"}"#;
        assert!(matches!(
            parse_formats(valid, valid.len() - 1),
            Err(UpdateError::Invalid(
                "formats.json exceeds the manifest byte limit"
            ))
        ));
    }
}
