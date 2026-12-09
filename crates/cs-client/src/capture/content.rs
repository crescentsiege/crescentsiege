//! Mount loose content or a packaged release for the front-end hosts.

use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[cfg(feature = "dev")]
use cs_engine::assets::load_item_profile;
use cs_engine::assets::{
    PrerequisiteMissing, ReleaseProfile, Result,
    manager::{AssetSource, Failure, Reason, ReleaseSource, Resolved, too_large},
    supported_formats,
};
use cs_pack_core::{AssetId, BlobHash, BlobStore, Limits, ReleaseManifest, Resolver};
use cs_profile::{FolderSource, ProfileSource, SourceError};
#[cfg(feature = "dev")]
use cs_profile::{
    Profile,
    engine::{engine_tables, profile_schema},
};

#[derive(Debug)]
pub enum Content {
    Folder {
        sources: Vec<FolderSource>,
        packed: Mutex<Option<Arc<Resolver>>>,
    },
    Release {
        resolver: Arc<Resolver>,
        number: u64,
        hash: BlobHash,
        realm: String,
    },
}

impl Content {
    pub fn mount(paths: &[PathBuf]) -> Result<Arc<Self>> {
        if let [path] = paths {
            return Self::open(path);
        }
        if let Some(path) = paths.iter().find(|path| !path.is_dir()) {
            return Err(format!("cannot overlay content path {}", path.display()).into());
        }
        Ok(Self::folders(paths))
    }

    fn folders(paths: &[PathBuf]) -> Arc<Self> {
        Arc::new(Self::Folder {
            sources: paths.iter().map(FolderSource::new).collect(),
            packed: Mutex::new(None),
        })
    }

    pub fn open(path: &Path) -> Result<Arc<Self>> {
        if path.is_dir() {
            return Ok(Self::folders(&[path.to_owned()]));
        }
        let limits = Limits::default();
        let mut bytes = Vec::new();
        File::open(path)?
            .take(limits.max_manifest_size + 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limits.max_manifest_size + 1024 * 1024 {
            return Err("release manifest exceeds its compressed size limit".into());
        }
        let manifest = ReleaseManifest::decode_zstd(&bytes, &limits)?;
        let directory = path.parent().ok_or("release manifest has no parent directory")?;
        let store = if directory.ends_with("channels") {
            directory
                .parent()
                .ok_or("release manifest has no store directory")?
        } else {
            directory
        };
        let resolver = Resolver::resolve(&manifest, &BlobStore::new(store, limits), &supported_formats())?;
        Ok(Arc::new(Self::Release {
            resolver: Arc::new(resolver),
            number: manifest.identity().release.get(),
            hash: BlobHash::digest(&bytes),
            realm: manifest.identity().realm.to_string(),
        }))
    }

    pub fn resolver(&self) -> Result<Arc<Resolver>> {
        match self {
            Self::Release { resolver, .. } => Ok(Arc::clone(resolver)),
            #[cfg(feature = "dev")]
            Self::Folder { sources, packed } => {
                let [source] = sources.as_slice() else {
                    return Err(
                        PrerequisiteMissing("3D scenes need one folder package or a release".into()).into(),
                    );
                };
                let path = source.root();
                if !path.join("package.toml").is_file() {
                    return Err(PrerequisiteMissing("3D scenes need package.toml".into()).into());
                }
                let mut packed = packed.lock().map_err(|_| "could not lock folder resolver")?;
                if let Some(resolver) = packed.as_ref() {
                    return Ok(Arc::clone(resolver));
                }
                let resolver = Self::compile_folder(path)?;
                *packed = Some(Arc::clone(&resolver));
                Ok(resolver)
            }
            #[cfg(not(feature = "dev"))]
            Self::Folder { .. } => {
                Err(PrerequisiteMissing("loose 3D content requires a developer build".into()).into())
            }
        }
    }

    /// The explicit roots of a loose developer mount, in overlay order.
    #[cfg(feature = "dev")]
    pub fn folder_roots(&self) -> Vec<PathBuf> {
        match self {
            Self::Folder { sources, .. } => sources.iter().map(|source| source.root().to_owned()).collect(),
            Self::Release { .. } => Vec::new(),
        }
    }

    /// Recompile the packed view when a live scene has loaded it. A failed edit
    /// leaves the last validated snapshot available to both existing and new scenes.
    #[cfg(feature = "dev")]
    pub fn reload_packed_folder(&self) -> Result<()> {
        if let Self::Folder { sources, packed } = self
            && let [source] = sources.as_slice()
        {
            let mut active = packed.lock().map_err(|_| "could not lock folder resolver")?;
            if active.is_some() {
                let resolver = Self::compile_folder(source.root())?;
                *active = Some(resolver);
            }
        }
        Ok(())
    }

    /// ENG-085: replaces the packed view of a single folder package, when a scene has loaded it, with `change`'s view
    /// of it (one file's asset replaced, added or removed). Returns the new view; `None` when no scene has loaded the
    /// packed view, which then compiles from the files as they are when one does, or when `change` keeps it.
    #[cfg(feature = "dev")]
    pub fn update_packed(&self, change: impl FnOnce(&Resolver) -> Option<Resolver>) -> Option<Arc<Resolver>> {
        let Self::Folder { packed, .. } = self else {
            return None;
        };
        let mut packed = packed.lock().ok()?;
        let updated = Arc::new(change(packed.as_deref()?)?);
        *packed = Some(Arc::clone(&updated));
        Some(updated)
    }

    /// Whether a scene has loaded the packed view of the folder package ([`Self::resolver`]).
    #[cfg(feature = "dev")]
    pub fn packed(&self) -> Option<Arc<Resolver>> {
        match self {
            Self::Folder { packed, .. } => packed.lock().ok()?.clone(),
            Self::Release { .. } => None,
        }
    }

    #[cfg(feature = "dev")]
    fn compile_folder(path: &Path) -> Result<Arc<Resolver>> {
        cs_pack::load_folder(path, None, &Limits::default(), &supported_formats())
            .map(Arc::new)
            .map_err(|error| error.to_string().into())
    }

    pub fn release_number(&self) -> u64 {
        match self {
            Self::Folder { .. } => 0,
            Self::Release { number, .. } => *number,
        }
    }

    /// PKG-042 digest of the stored release. Loose content has no release file.
    pub fn release_hash(&self) -> [u8; 32] {
        match self {
            Self::Folder { .. } => [0; 32],
            Self::Release { hash, .. } => *hash.as_bytes(),
        }
    }

    #[cfg(feature = "dev")]
    pub(super) fn profile(&self) -> Result<Profile> {
        let schema = profile_schema()?;
        let tables = engine_tables()?;
        match self.read(cs_profile::MANIFEST_ID, cs_profile::MAX_FILE_BYTES) {
            Ok(_) => {
                let (items, _) = load_item_profile(self, &schema, &tables)?;
                Ok(items.profile().clone())
            }
            Err(SourceError::NotFound(id)) => Err(PrerequisiteMissing(id).into()),
            Err(error) => Err(error.into()),
        }
    }
}

impl ProfileSource for Content {
    fn is_excluded(&self, id: &str) -> bool {
        matches!(self, Self::Release { resolver, .. } if ReleaseProfile(resolver).is_excluded(id))
    }

    fn asset_kind(&self, id: &str) -> Option<cs_pack_core::AssetKind> {
        match self {
            Self::Folder { sources, .. } => sources.iter().rev().find_map(|source| source.asset_kind(id)),
            Self::Release { resolver, .. } => ReleaseProfile(resolver).asset_kind(id),
        }
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<String>, SourceError> {
        match self {
            Self::Folder { sources, .. } => {
                let mut ids = BTreeSet::new();
                for source in sources {
                    ids.extend(source.list(prefix)?);
                }
                Ok(ids.into_iter().collect())
            }
            Self::Release { resolver, .. } => ReleaseProfile(resolver).list(prefix),
        }
    }

    fn read(&self, id: &str, max_bytes: usize) -> std::result::Result<Vec<u8>, SourceError> {
        match self {
            Self::Folder { sources, .. } => {
                for source in sources.iter().rev() {
                    match source.read(id, max_bytes) {
                        Err(SourceError::NotFound(_)) => {}
                        result => return result,
                    }
                }
                Err(SourceError::NotFound(id.into()))
            }
            Self::Release { resolver, .. } => ReleaseProfile(resolver).read(id, max_bytes),
        }
    }
}

/// The content as the asset manager's current release (ENG-052): a release through its resolver; loose developer
/// folders, which have no manifest, by their files, unchecked for kind and missing only when the read finds no file.
impl AssetSource for Content {
    fn resolve(&self, id: &AssetId) -> std::result::Result<Resolved, Failure> {
        match self {
            Self::Release { resolver, .. } => ReleaseSource(Arc::clone(resolver)).resolve(id),
            Self::Folder { .. } => Ok(Resolved {
                kind: None,
                size: None,
            }),
        }
    }

    fn read_asset(&self, id: &AssetId, max_bytes: u64) -> std::result::Result<Vec<u8>, Failure> {
        if let Self::Release { resolver, .. } = self {
            return ReleaseSource(Arc::clone(resolver)).read_asset(id, max_bytes);
        }
        let limit = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        ProfileSource::read(self, id.as_str(), limit).map_err(|error| match error {
            SourceError::NotFound(_) | SourceError::InvalidAssetId(_) => {
                Failure::new(Reason::Missing, error.to_string())
            }
            SourceError::TooLarge { len, .. } => too_large(id, len, max_bytes),
            _ => Failure::new(Reason::Read, error.to_string()),
        })
    }
}

#[cfg(all(test, feature = "dev"))]
mod tests {
    use super::*;

    #[test]
    fn t_pkg_06_client_replaces_cached_folder_resolver() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n",
        )
        .unwrap();
        std::fs::create_dir(folder.path().join("textures")).unwrap();
        let path = folder.path().join("textures/sample.ktx2");
        let fixtures = cs_testdata::build_files().unwrap();
        let first = &fixtures["textures/rgba8_nomips.ktx2"];
        let updated = &fixtures["textures/rgba8_mips.ktx2"];
        std::fs::write(&path, first).unwrap();
        let content = Content::mount(&[folder.path().to_owned()]).unwrap();
        let initial = content.resolver().unwrap();
        let id = "textures/sample.ktx2".parse().unwrap();
        assert_eq!(&initial.read(&id).unwrap(), first);

        std::fs::write(&path, updated).unwrap();
        content.reload_packed_folder().unwrap();
        assert_eq!(&content.resolver().unwrap().read(&id).unwrap(), updated);
        assert_eq!(&initial.read(&id).unwrap(), first);
    }
}
