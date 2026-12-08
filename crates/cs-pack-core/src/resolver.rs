//! Release verification, overlay resolution and verified reads through the resulting view.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::RangeInclusive,
    sync::Arc,
};

use semver::VersionReq;

use crate::{
    AssetEntry, AssetId, AssetKind, BlobHash, BlobInfo, BlobStore, Error, PackageManifest, PackageName, Role,
    history::{HistoryError, ReleaseHistory},
    realm::{Channel, Realm, RealmId},
    release::{ReleaseError, ReleaseIdentity, ReleaseManifest, ReleasePackage},
    signing::{SignatureFile, SignatureReport, SigningError},
};

/// The inclusive range of versions the running build understands for each asset kind.
#[derive(Clone, Debug, Default)]
pub struct SupportedFormats(HashMap<AssetKind, RangeInclusive<u32>>);

impl SupportedFormats {
    /// Start with no supported formats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the supported versions of a kind, replacing its previous range.
    pub fn support(&mut self, kind: AssetKind, versions: RangeInclusive<u32>) {
        self.0.insert(kind, versions);
    }

    /// Builds the admitted ranges from the shared table (`cs_formats::admitted::ADMITTED`, as
    /// `(kind, oldest, current)` with the manifest kind spelling), so the packer and every reader admit the same
    /// versions (spec#60). A name that is not an asset kind is an error.
    pub fn from_admitted<'a>(
        entries: impl IntoIterator<Item = (&'a str, u32, u32)>,
    ) -> Result<Self, crate::package::UnknownValue> {
        let mut formats = Self::new();
        for (kind, oldest, current) in entries {
            formats.support(kind.parse()?, oldest..=current);
        }
        Ok(formats)
    }

    pub fn supports(&self, kind: AssetKind, version: u32) -> bool {
        self.0
            .get(&kind)
            .is_some_and(|versions| versions.contains(&version))
    }
}

/// A winning entry and the package that provided it.
#[derive(Clone, Debug)]
pub struct ResolvedAsset {
    package: Arc<ReleasePackage>,
    entry: AssetEntry,
}

impl ResolvedAsset {
    pub fn package(&self) -> &ReleasePackage {
        &self.package
    }

    pub fn entry(&self) -> &AssetEntry {
        &self.entry
    }
}

/// A resolved asset view backed by a verifying blob store or compiled folder assets.
#[derive(Debug)]
pub struct Resolver {
    storage: AssetBytes,
    assets: BTreeMap<AssetId, ResolvedAsset>,
}

#[derive(Debug)]
enum AssetBytes {
    Store(BlobStore),
    Memory(BTreeMap<AssetId, Vec<u8>>),
}

impl Resolver {
    pub fn get(&self, id: &AssetId) -> Option<&ResolvedAsset> {
        self.assets.get(id)
    }

    /// Read a compiled asset, or read and verify the winning blob for a release.
    pub fn read(&self, id: &AssetId) -> Result<Vec<u8>, ReadAssetError> {
        let asset = self.get(id).ok_or_else(|| ReadAssetError::NotFound(id.clone()))?;
        match &self.storage {
            AssetBytes::Store(store) => {
                store
                    .read_asset(asset.entry())
                    .map_err(|source| ReadAssetError::Blob {
                        asset: id.clone(),
                        package: asset.package.name.clone(),
                        source,
                    })
            }
            AssetBytes::Memory(bytes) => bytes
                .get(id)
                .cloned()
                .ok_or_else(|| ReadAssetError::NotFound(id.clone())),
        }
    }

    /// List winning assets in asset-ID order for the given consumer role.
    /// `Role::Both` selects the union of client and server assets.
    pub fn assets_for(&self, role: Role) -> impl Iterator<Item = &ResolvedAsset> {
        self.assets.values().filter(move |asset| {
            role == Role::Both || asset.entry.role == Role::Both || role == asset.entry.role
        })
    }

    /// List each winning asset blob needed by the given role once, in first asset-ID order.
    /// Package manifest hashes are available separately via `ReleaseManifest::packages`.
    pub fn asset_blobs_for(&self, role: Role) -> impl Iterator<Item = BlobInfo> {
        let mut seen = HashSet::new();
        self.assets_for(role).filter_map(move |asset| {
            let entry = asset.entry();
            seen.insert(entry.hash).then_some(BlobInfo {
                hash: entry.hash,
                size: entry.size,
                stored_size: entry.stored_size,
            })
        })
    }

    /// Validate and resolve the package stack of an already decoded release, without
    /// authenticating the release itself. Use `verify_release` for trusted reads.
    pub fn resolve(
        release: &ReleaseManifest,
        store: &BlobStore,
        supported: &SupportedFormats,
    ) -> Result<Self, VerifyReleaseError> {
        let mut positions = HashMap::new();
        for (index, package) in release.packages().iter().enumerate() {
            if positions
                .insert(&package.name, (index, &package.version))
                .is_some()
            {
                return Err(VerifyReleaseError::DuplicatePackage(package.name.clone()));
            }
        }

        let mut assets = BTreeMap::new();
        let mut profile: Option<&PackageName> = None;
        for (index, package) in release.packages().iter().enumerate() {
            let manifest = PackageManifest::read(store, package.manifest_hash).map_err(|source| {
                VerifyReleaseError::PackageManifest {
                    package: package.name.clone(),
                    hash: package.manifest_hash,
                    source: Box::new(source),
                }
            })?;
            check_package_identity(package, &manifest)?;

            let mut next_position = 0;
            for name in manifest.overlays() {
                let Some(&(position, _)) = positions.get(name) else {
                    return Err(VerifyReleaseError::MissingOverlay {
                        package: package.name.clone(),
                        expected: name.clone(),
                    });
                };
                if position < next_position || position >= index {
                    return Err(VerifyReleaseError::OverlayOrder {
                        package: package.name.clone(),
                        expected: name.clone(),
                    });
                }
                next_position = position + 1;
            }

            for dependency in manifest.depends() {
                let present = positions.get(&dependency.name).map(|(_, version)| *version);
                if !present.is_some_and(|version| dependency.requirement.matches(version)) {
                    return Err(VerifyReleaseError::Dependency {
                        package: package.name.clone(),
                        dependency: dependency.name.clone(),
                        required: dependency.requirement.clone(),
                        found: present.map(ToString::to_string),
                    });
                }
            }

            if manifest.carries_profile()
                && let Some(first) = profile.replace(&package.name)
            {
                return Err(VerifyReleaseError::MultipleProfiles {
                    first: first.clone(),
                    second: package.name.clone(),
                });
            }

            for id in manifest.remove() {
                assets.remove(id);
            }
            insert_assets(&mut assets, package.clone(), manifest, supported)?;
        }

        Ok(Self {
            storage: AssetBytes::Store(store.clone()),
            assets,
        })
    }

    /// Open a compiled folder package directly in memory, with the same format checks as a release.
    pub fn from_memory(
        manifest: PackageManifest,
        manifest_hash: BlobHash,
        mut bytes: BTreeMap<AssetId, Vec<u8>>,
        supported: &SupportedFormats,
    ) -> Result<Self, VerifyReleaseError> {
        let package = ReleasePackage {
            name: manifest.name().clone(),
            version: manifest.version().clone(),
            manifest_hash,
        };
        for entry in manifest.assets() {
            let valid = bytes
                .get(&entry.id)
                .is_some_and(|data| data.len() as u64 == entry.size && BlobHash::digest(data) == entry.hash);
            if !valid {
                return Err(VerifyReleaseError::FolderAssetBytes(entry.id.clone()));
            }
        }
        let mut assets = BTreeMap::new();
        insert_assets(&mut assets, package, manifest, supported)?;
        bytes.retain(|id, _| assets.contains_key(id));
        Ok(Self {
            storage: AssetBytes::Memory(bytes),
            assets,
        })
    }
}

fn insert_assets(
    assets: &mut BTreeMap<AssetId, ResolvedAsset>,
    package: ReleasePackage,
    manifest: PackageManifest,
    supported: &SupportedFormats,
) -> Result<(), VerifyReleaseError> {
    let package = Arc::new(package);
    for entry in manifest.into_assets() {
        if !supported.supports(entry.kind, entry.format) {
            return Err(VerifyReleaseError::UnsupportedAssetFormat {
                package: package.name.clone(),
                asset: entry.id,
                kind: entry.kind,
                format: entry.format,
            });
        }
        assets.insert(
            entry.id.clone(),
            ResolvedAsset {
                package: Arc::clone(&package),
                entry,
            },
        );
    }
    Ok(())
}

fn check_package_identity(
    expected: &ReleasePackage,
    manifest: &PackageManifest,
) -> Result<(), VerifyReleaseError> {
    if manifest.name() != &expected.name {
        return Err(VerifyReleaseError::PackageName {
            hash: expected.manifest_hash,
            expected: expected.name.clone(),
            actual: manifest.name().clone(),
        });
    }
    if manifest.version() != &expected.version {
        return Err(VerifyReleaseError::PackageVersion {
            package: expected.name.clone(),
            expected: expected.version.to_string(),
            actual: manifest.version().to_string(),
        });
    }
    Ok(())
}

/// The authenticated release, resolved assets and signature verification report.
#[derive(Debug)]
pub struct VerifiedRelease {
    manifest: ReleaseManifest,
    resolver: Resolver,
    signatures: SignatureReport,
}

impl VerifiedRelease {
    pub fn identity(&self) -> ReleaseIdentity {
        self.manifest.identity()
    }

    pub fn manifest(&self) -> &ReleaseManifest {
        &self.manifest
    }

    pub fn resolver(&self) -> &Resolver {
        &self.resolver
    }

    pub fn signatures(&self) -> &SignatureReport {
        &self.signatures
    }
}

/// Verify a content release with the realm's content keys, validate and resolve its package stack,
/// and persist the accepted number. Asset bytes stay lazy and are verified on every read.
pub fn verify_release(
    release: &[u8],
    signature_file: &[u8],
    realm: &Realm,
    history: &ReleaseHistory,
    store: &BlobStore,
    supported: &SupportedFormats,
) -> Result<VerifiedRelease, VerifyReleaseError> {
    let signatures = SignatureFile::parse(signature_file)?.verify(release, realm.content_keys())?;
    let manifest = ReleaseManifest::decode_zstd(release, store.limits())?;
    let identity = manifest.identity();
    if &identity.realm != realm.id() {
        return Err(VerifyReleaseError::Realm {
            expected: realm.id().clone(),
            actual: identity.realm,
        });
    }
    if &identity.channel != realm.channel() {
        return Err(VerifyReleaseError::Channel {
            expected: realm.channel().clone(),
            actual: identity.channel,
        });
    }
    history.check(&identity)?;
    let resolver = Resolver::resolve(&manifest, store, supported)?;
    history.accept(&identity)?;
    Ok(VerifiedRelease {
        manifest,
        resolver,
        signatures,
    })
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReadAssetError {
    #[error("asset {0} is absent from the resolved release")]
    NotFound(AssetId),
    #[error("could not read asset {asset} from package {package}: {source}")]
    Blob {
        asset: AssetId,
        package: PackageName,
        source: Error,
    },
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyReleaseError {
    #[error("compiled folder asset {0} is missing or its bytes disagree with its entry")]
    FolderAssetBytes(AssetId),
    #[error(transparent)]
    Signature(#[from] SigningError),
    #[error(transparent)]
    Manifest(#[from] ReleaseError),
    #[error(transparent)]
    History(#[from] HistoryError),
    #[error("release realm {actual} does not match configured realm {expected}")]
    Realm { expected: RealmId, actual: RealmId },
    #[error("release channel {actual} does not match configured channel {expected}")]
    Channel { expected: Channel, actual: Channel },
    #[error("package {0} appears more than once in the release")]
    DuplicatePackage(PackageName),
    #[error("could not load package {package} manifest {hash}: {source}")]
    PackageManifest {
        package: PackageName,
        hash: BlobHash,
        source: Box<Error>,
    },
    #[error("manifest {hash} names package {actual}, expected {expected}")]
    PackageName {
        hash: BlobHash,
        expected: PackageName,
        actual: PackageName,
    },
    #[error("package {package} manifest declares version {actual}, expected {expected}")]
    PackageVersion {
        package: PackageName,
        expected: String,
        actual: String,
    },
    #[error("package {package} expects absent underlying package {expected}")]
    MissingOverlay {
        package: PackageName,
        expected: PackageName,
    },
    #[error("package {package} expects {expected} below it in a different overlay order")]
    OverlayOrder {
        package: PackageName,
        expected: PackageName,
    },
    #[error("package {package} requires {dependency} {required}, found {found}", found = .found.as_deref().unwrap_or("no matching package"))]
    Dependency {
        package: PackageName,
        dependency: PackageName,
        required: VersionReq,
        found: Option<String>,
    },
    #[error("packages {first} and {second} both carry profiles")]
    MultipleProfiles { first: PackageName, second: PackageName },
    #[error("package {package} asset {asset} has unsupported {kind} format version {format}")]
    UnsupportedAssetFormat {
        package: PackageName,
        asset: AssetId,
        kind: AssetKind,
        format: u32,
    },
}
