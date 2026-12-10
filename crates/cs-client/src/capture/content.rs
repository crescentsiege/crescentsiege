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
        packed: Mutex<Packed>,
        /// The texture sources the last start-up build encoded as developer previews ([`Content::build_packed`]),
        /// until hot reload takes them to encode in full ([`Content::take_previewed`]).
        #[cfg(feature = "dev")]
        previewed: Mutex<Vec<AssetId>>,
    },
    Release {
        resolver: Arc<Resolver>,
        number: u64,
        hash: BlobHash,
        realm: String,
    },
}

/// The packed view of a folder package (PKG-080): the package as cs-pack compiles it, under its compiled asset IDs, as
/// the hosted scenes and the asset manager read it in a developer build.
#[derive(Debug, Default)]
pub enum Packed {
    /// Loose folders that have no packed view (several overlaid, no `package.toml`, or a build without developer
    /// content): the asset manager reads their files by name.
    #[default]
    Loose,
    /// A folder package whose view is not built: built in ENG-130's loading context ([`Content::build_packed`]).
    #[cfg(feature = "dev")]
    Unbuilt,
    #[cfg(feature = "dev")]
    Built(Arc<Resolver>),
    /// The last build failed with this error: the asset manager's loads fail with it until a saved change or a whole
    /// reload has the view built again.
    #[cfg(feature = "dev")]
    Refused(String),
    /// Being built again on a worker, after a change to a refused package ([`Content::start_packed_rebuild`]).
    #[cfg(feature = "dev")]
    Building,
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
        let sources: Vec<_> = paths.iter().map(FolderSource::new).collect();
        #[cfg(feature = "dev")]
        let packed = if Self::folder_package(&sources).is_ok() {
            Packed::Unbuilt
        } else {
            Packed::Loose
        };
        #[cfg(not(feature = "dev"))]
        let packed = Packed::Loose;
        Arc::new(Self::Folder {
            sources,
            packed: Mutex::new(packed),
            #[cfg(feature = "dev")]
            previewed: Mutex::default(),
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
            Self::Folder { sources, packed, .. } => {
                let path = Self::folder_package(sources)?;
                let mut packed = packed.lock().map_err(|_| "could not lock folder resolver")?;
                if let Packed::Built(resolver) = &*packed {
                    return Ok(Arc::clone(resolver));
                }
                // Not the start-up build: the hosts that read the view without one (captures, tests) have no hot
                // reload to encode previews in full, so it is built with the package's own texture settings.
                let resolver = Self::compile_folder(path)?;
                *packed = Packed::Built(Arc::clone(&resolver));
                Ok(resolver)
            }
            #[cfg(not(feature = "dev"))]
            Self::Folder { .. } => {
                Err(PrerequisiteMissing("loose 3D content requires a developer build".into()).into())
            }
        }
    }

    /// The one folder package of a loose mount, which has a packed view.
    #[cfg(feature = "dev")]
    fn folder_package(sources: &[FolderSource]) -> Result<&Path> {
        let [source] = sources else {
            return Err(PrerequisiteMissing("3D scenes need one folder package or a release".into()).into());
        };
        let path = source.root();
        if !path.join("package.toml").is_file() {
            return Err(PrerequisiteMissing("3D scenes need package.toml".into()).into());
        }
        Ok(path)
    }

    /// ENG-130's loading context (ENG-081, PKG-081): builds the packed view of a developer folder package now, from
    /// its files as they are, so that the asset manager's loads only look it up. A failed build is logged once, and
    /// the loads fail with it (`invalid`) until a saved change or a whole reload has it built again. Nothing for a
    /// release or loose folders. Run it before the first frame, or on a worker ([`Self::start_packed_rebuild`]).
    ///
    /// With `preview`, when hot reload runs to encode them in full afterwards (ENG-087, Q-1699), every texture source
    /// is encoded as its developer preview, `rgba8` with mips, and the sources previewed are kept for hot reload to
    /// take ([`Self::take_previewed`]); without, the build uses the package's own texture settings.
    #[cfg(feature = "dev")]
    pub fn build_packed(&self, preview: bool) {
        let Self::Folder {
            sources,
            packed,
            previewed,
        } = self
        else {
            return;
        };
        if matches!(packed.lock().as_deref(), Ok(Packed::Loose) | Err(_)) {
            return;
        }
        let Ok(path) = Self::folder_package(sources) else {
            return;
        };
        let compiled = if preview {
            Self::compile_preview(path)
        } else {
            Self::compile_folder(path).map(|resolver| (resolver, Vec::new()))
        };
        let (built, sources) = match compiled {
            Ok((resolver, sources)) => (Packed::Built(resolver), sources),
            Err(error) => {
                tracing::error!(
                    folder = %path.display(),
                    %error,
                    "the folder package does not build; its assets fail to load until a change to it is saved"
                );
                (Packed::Refused(error.to_string()), Vec::new())
            }
        };
        if let Ok(mut packed) = packed.lock() {
            *packed = built;
        }
        // Only once the view is built, so that a full encode hot reload applies replaces the preview in it.
        if let Ok(mut previewed) = previewed.lock() {
            *previewed = sources;
        }
    }

    /// The folder package's root and the texture sources its last start-up build encoded as developer previews
    /// ([`Self::build_packed`]), taken: hot reload encodes each in full in the background (ENG-087). `None` when there
    /// are none, for a release, and for loose folders.
    #[cfg(feature = "dev")]
    pub fn take_previewed(&self) -> Option<(PathBuf, Vec<AssetId>)> {
        let Self::Folder {
            sources, previewed, ..
        } = self
        else {
            return None;
        };
        let previewed = std::mem::take(&mut *previewed.lock().ok()?);
        if previewed.is_empty() {
            return None;
        }
        Some((Self::folder_package(sources).ok()?.to_owned(), previewed))
    }

    /// Whether the host is to build the packed view again on a worker ([`Self::build_packed`]): once after a change
    /// or a whole reload let a refused build go ([`Self::update_packed`], [`Self::reload_packed_folder`]). The view is
    /// marked as being built until then.
    #[cfg(feature = "dev")]
    pub fn start_packed_rebuild(&self) -> bool {
        let Self::Folder { packed, .. } = self else {
            return false;
        };
        let Ok(mut packed) = packed.lock() else {
            return false;
        };
        if !matches!(*packed, Packed::Unbuilt) {
            return false;
        }
        *packed = Packed::Building;
        true
    }

    /// The packed view the asset manager reads a developer folder package through (ENG-052, PKG-081), as a release's
    /// resolver: a look-up, never a build. `None` for a release and for loose folders, which are read by file name.
    /// A view not built (by [`Self::build_packed`]) fails as no release mounted does, with `missing`; a refused build
    /// fails with `invalid` and its error.
    fn asset_view(&self, id: &AssetId) -> Option<std::result::Result<ReleaseSource, Failure>> {
        let Self::Folder { packed, .. } = self else {
            return None;
        };
        let Ok(packed) = packed.lock() else {
            return Some(Err(Failure::new(
                Reason::Internal,
                format!("{id}: could not lock the folder package's view"),
            )));
        };
        match &*packed {
            Packed::Loose => None,
            #[cfg(feature = "dev")]
            Packed::Built(resolver) => Some(Ok(ReleaseSource(Arc::clone(resolver)))),
            #[cfg(feature = "dev")]
            Packed::Refused(error) => Some(Err(Failure::new(
                Reason::Invalid,
                format!("{id}: the folder package does not build: {error}"),
            ))),
            #[cfg(feature = "dev")]
            Packed::Unbuilt => Some(Err(Failure::new(
                Reason::Missing,
                format!("{id}: the folder package's view is not built (it is built at start-up)"),
            ))),
            #[cfg(feature = "dev")]
            Packed::Building => Some(Err(Failure::new(
                Reason::Missing,
                format!("{id}: the folder package's view is being built"),
            ))),
        }
    }

    /// The content as the readers of single compiled assets outside the asset manager read it: the system cursors'
    /// and the window icon's textures (PLAT-013). A developer folder package through its packed view, under compiled
    /// IDs as a release has them; anything else as itself.
    pub fn compiled_assets(&self) -> CompiledAssets<'_> {
        CompiledAssets(self)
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
        if let Self::Folder { sources, packed, .. } = self
            && let [source] = sources.as_slice()
        {
            let mut active = packed.lock().map_err(|_| "could not lock folder resolver")?;
            match &*active {
                Packed::Built(_) => *active = Packed::Built(Self::compile_folder(source.root())?),
                Packed::Refused(_) => *active = Packed::Unbuilt,
                Packed::Loose | Packed::Unbuilt | Packed::Building => {}
            }
        }
        Ok(())
    }

    /// ENG-085: replaces the packed view of a single folder package, when it is built, with `change`'s view of it (one
    /// file's asset replaced, added or removed). Returns the new view; `None` when the view is not built, or when
    /// `change` keeps it. After a refused build, a change has it built again ([`Self::start_packed_rebuild`]).
    #[cfg(feature = "dev")]
    pub fn update_packed(&self, change: impl FnOnce(&Resolver) -> Option<Resolver>) -> Option<Arc<Resolver>> {
        let Self::Folder { packed, .. } = self else {
            return None;
        };
        let mut packed = packed.lock().ok()?;
        let updated = match &*packed {
            Packed::Built(resolver) => Arc::new(change(resolver)?),
            Packed::Refused(_) => {
                *packed = Packed::Unbuilt;
                return None;
            }
            Packed::Loose | Packed::Unbuilt | Packed::Building => return None,
        };
        *packed = Packed::Built(Arc::clone(&updated));
        Some(updated)
    }

    /// The packed view of the folder package, when it is built ([`Self::build_packed`], [`Self::resolver`]).
    #[cfg(feature = "dev")]
    pub fn packed(&self) -> Option<Arc<Resolver>> {
        match self {
            Self::Folder { packed, .. } => match &*packed.lock().ok()? {
                Packed::Built(resolver) => Some(Arc::clone(resolver)),
                Packed::Loose | Packed::Unbuilt | Packed::Refused(_) | Packed::Building => None,
            },
            Self::Release { .. } => None,
        }
    }

    #[cfg(feature = "dev")]
    fn compile_folder(path: &Path) -> Result<Arc<Resolver>> {
        let started = std::time::Instant::now();
        let resolver = cs_pack::load_folder(path, None, &Limits::default(), &supported_formats())
            .map(Arc::new)
            .map_err(|error| error.to_string())?;
        tracing::info!(
            folder = %path.display(),
            ms = started.elapsed().as_millis(),
            "compiled the folder package's packed view"
        );
        Ok(resolver)
    }

    /// [`Self::compile_folder`] for a developer client's start-up: every texture source encoded as its developer
    /// preview (ENG-087), and the sources previewed.
    #[cfg(feature = "dev")]
    fn compile_preview(path: &Path) -> Result<(Arc<Resolver>, Vec<AssetId>)> {
        let started = std::time::Instant::now();
        let (resolver, previewed) =
            cs_pack::dev::load_preview(path, None, &Limits::default(), &supported_formats())
                .map_err(|error| error.to_string())?;
        tracing::info!(
            folder = %path.display(),
            ms = started.elapsed().as_millis(),
            previews = previewed.len(),
            "compiled the folder package's packed view, its texture sources as developer previews"
        );
        Ok((Arc::new(resolver), previewed))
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

/// [`Content::compiled_assets`].
#[derive(Debug, Clone, Copy)]
pub struct CompiledAssets<'a>(&'a Content);

impl CompiledAssets<'_> {
    #[cfg(feature = "dev")]
    fn view(&self) -> Option<Arc<Resolver>> {
        self.0.packed()
    }

    #[cfg(not(feature = "dev"))]
    fn view(&self) -> Option<Arc<Resolver>> {
        None
    }
}

impl ProfileSource for CompiledAssets<'_> {
    fn is_excluded(&self, id: &str) -> bool {
        match self.view() {
            Some(view) => ReleaseProfile(&view).is_excluded(id),
            None => self.0.is_excluded(id),
        }
    }

    fn asset_kind(&self, id: &str) -> Option<cs_pack_core::AssetKind> {
        match self.view() {
            Some(view) => ReleaseProfile(&view).asset_kind(id),
            None => self.0.asset_kind(id),
        }
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<String>, SourceError> {
        match self.view() {
            Some(view) => ReleaseProfile(&view).list(prefix),
            None => self.0.list(prefix),
        }
    }

    fn read(&self, id: &str, max_bytes: usize) -> std::result::Result<Vec<u8>, SourceError> {
        match self.view() {
            Some(view) => ReleaseProfile(&view).read(id, max_bytes),
            None => self.0.read(id, max_bytes),
        }
    }
}

/// The content as the asset manager's current release (ENG-052): a release through its resolver; a folder package
/// in a developer build through its packed view, the one the scenes read, built at start-up
/// ([`Content::build_packed`]): its assets under their compiled IDs (a PNG source as its `.ktx2` texture, a WAV as its
/// `.opus` sound), with their kinds and sizes. Resolving only looks the view up: one not built fails with `missing`,
/// and a package that does not build fails every load with `invalid`. Other loose folders, which have no manifest, by
/// their files, unchecked for kind and missing only when the read finds no file.
impl AssetSource for Content {
    fn resolve(&self, id: &AssetId) -> std::result::Result<Resolved, Failure> {
        match self {
            Self::Release { resolver, .. } => ReleaseSource(Arc::clone(resolver)).resolve(id),
            Self::Folder { .. } => match self.asset_view(id) {
                Some(view) => view?.resolve(id),
                None => Ok(Resolved {
                    kind: None,
                    size: None,
                }),
            },
        }
    }

    fn read_asset(&self, id: &AssetId, max_bytes: u64) -> std::result::Result<Vec<u8>, Failure> {
        if let Self::Release { resolver, .. } = self {
            return ReleaseSource(Arc::clone(resolver)).read_asset(id, max_bytes);
        }
        if let Some(view) = self.asset_view(id) {
            return view?.read_asset(id, max_bytes);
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

#[cfg(test)]
#[cfg(feature = "dev")]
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

    /// An 8 × 8 RGBA PNG of a gradient.
    fn png() -> Vec<u8> {
        let texels = (0..8 * 8 * 4).map(|index| (index * 3 % 251) as u8).collect();
        let image = image::RgbaImage::from_raw(8, 8, texels).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }

    /// A 44.1 kHz mono 16-bit WAV of a tenth of a second of a quiet ramp.
    fn wave() -> Vec<u8> {
        let mut format = Vec::new();
        for field in [1_u16, 1] {
            format.extend(field.to_le_bytes());
        }
        format.extend(44_100_u32.to_le_bytes());
        format.extend((44_100_u32 * 2).to_le_bytes());
        for field in [2_u16, 16] {
            format.extend(field.to_le_bytes());
        }
        let samples: Vec<u8> = (0..4_410)
            .flat_map(|frame: i16| ((frame % 200) * 40 - 4_000).to_le_bytes())
            .collect();
        let mut body = b"WAVE".to_vec();
        for (tag, data) in [(b"fmt ", format), (b"data", samples)] {
            body.extend(tag);
            body.extend((data.len() as u32).to_le_bytes());
            body.extend(data);
        }
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((body.len() as u32).to_le_bytes());
        bytes.extend(body);
        bytes
    }

    /// ENG-052, PKG-081: through the asset manager's source, a folder package built at start-up serves what its packed
    /// view holds, under the same IDs, kinds and sizes as a release of it: a PNG source as its compiled `.ktx2` texture
    /// and a WAV source as its encoded `.opus` sound. The sources' own IDs are not assets, as in a release.
    #[test]
    fn pkg_081_a_folder_package_serves_its_assets_under_their_compiled_ids() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n",
        )
        .unwrap();
        for directory in ["ui", "sounds"] {
            std::fs::create_dir(folder.path().join(directory)).unwrap();
        }
        std::fs::write(folder.path().join("ui/panel.png"), png()).unwrap();
        std::fs::write(folder.path().join("sounds/click.wav"), wave()).unwrap();
        let content = Content::mount(&[folder.path().to_owned()]).unwrap();
        content.build_packed(false);
        let source: &dyn AssetSource = content.as_ref();

        for (asset, kind) in [
            ("ui/panel.ktx2", cs_pack_core::AssetKind::Texture),
            ("sounds/click.opus", cs_pack_core::AssetKind::Sound),
        ] {
            let id: AssetId = asset.parse().unwrap();
            let read = source
                .read_asset(&id, u64::MAX)
                .unwrap_or_else(|failure| panic!("{asset}: {failure:?}"));
            let resolved = source
                .resolve(&id)
                .unwrap_or_else(|failure| panic!("{asset}: {failure:?}"));
            let packed = content.packed().expect("built at start-up");
            let expected = packed.read(&id).unwrap();
            assert_eq!(read, expected, "{asset}");
            assert_eq!(resolved.kind, Some(kind), "{asset}");
            assert_eq!(resolved.size, Some(expected.len() as u64), "{asset}");
        }
        for asset in ["ui/panel.png", "sounds/click.wav"] {
            let id: AssetId = asset.parse().unwrap();
            let failure = source.resolve(&id).expect_err(asset);
            assert_eq!(failure.reason, Reason::Missing, "{asset}");
        }
    }

    /// A folder package with an 8 × 8 PNG and, when `broken`, a file no kind rule matches, so that it does not build.
    fn package(broken: bool) -> (tempfile::TempDir, Arc<Content>) {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n",
        )
        .unwrap();
        std::fs::create_dir(folder.path().join("ui")).unwrap();
        std::fs::write(folder.path().join("ui/panel.png"), png()).unwrap();
        if broken {
            std::fs::write(folder.path().join("ui/notes.unknown"), "no kind").unwrap();
        }
        let content = Content::mount(&[folder.path().to_owned()]).unwrap();
        (folder, content)
    }

    /// ENG-052: resolving and reading through the asset manager's source never builds a folder package: one whose
    /// build would fail, mounted without the start-up build, fails with `missing`, saying the view is not built, and
    /// is still not built after.
    #[test]
    fn eng_052_resolving_a_folder_package_does_not_build_it() {
        let (_folder, content) = package(true);
        let source: &dyn AssetSource = content.as_ref();
        let id: AssetId = "ui/panel.ktx2".parse().unwrap();
        for failure in [
            source.resolve(&id).expect_err("not built"),
            source.read_asset(&id, u64::MAX).expect_err("not built"),
        ] {
            assert_eq!(failure.reason, Reason::Missing, "{}", failure.detail);
            assert!(failure.detail.contains("not built"), "{}", failure.detail);
        }
        assert!(matches!(*content_packed(&content), Packed::Unbuilt));
        // The build the resolves did not run would have failed.
        content.build_packed(false);
        assert!(matches!(*content_packed(&content), Packed::Refused(_)));
    }

    fn content_packed(content: &Content) -> std::sync::MutexGuard<'_, Packed> {
        let Content::Folder { packed, .. } = content else {
            panic!("a folder");
        };
        packed.lock().unwrap()
    }

    /// ENG-052, ENG-081: a folder package that does not build at start-up fails the asset manager's loads with
    /// `invalid`, naming the error, and is not built again for each load; a saved change has it built again once, on
    /// a worker, its loads failing with `missing` meanwhile.
    #[test]
    fn eng_081_a_folder_package_that_does_not_build_fails_loads_until_a_change() {
        let (folder, content) = package(true);
        content.build_packed(false);
        let source: &dyn AssetSource = content.as_ref();
        let id: AssetId = "ui/panel.ktx2".parse().unwrap();

        let failure = source.resolve(&id).expect_err("the package does not build");
        assert_eq!(failure.reason, Reason::Invalid);
        assert!(
            failure.detail.contains("unknown asset kind"),
            "{}",
            failure.detail
        );
        std::fs::remove_file(folder.path().join("ui/notes.unknown")).unwrap();
        let failure = source.read_asset(&id, u64::MAX).expect_err("kept until a change");
        assert_eq!(failure.reason, Reason::Invalid);
        assert!(
            !content.start_packed_rebuild(),
            "nothing to build before a change"
        );

        assert!(content.update_packed(|_| None).is_none());
        assert!(content.start_packed_rebuild());
        assert!(!content.start_packed_rebuild(), "built once");
        let failure = source.resolve(&id).expect_err("being built");
        assert_eq!(failure.reason, Reason::Missing, "{}", failure.detail);
        content.build_packed(false);
        let resolved = source.resolve(&id).unwrap();
        assert_eq!(resolved.kind, Some(cs_pack_core::AssetKind::Texture));
        assert!(content.packed().is_some());
    }

    /// PLAT-013: the window icon (and the system cursors, read the same way) of a folder package built at start-up
    /// is read under its compiled ID from the packed view: a PNG source as its `.ktx2` texture.
    #[test]
    fn plat_013_a_folder_packages_window_icon_is_read_under_its_compiled_id() {
        use cs_profile::{
            MemorySource, PROFILE_API,
            engine::{engine_tables, profile_schema},
        };

        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n[textures]\n\"ui/**\" = { encode = \"rgba8\", mips = false }\n",
        )
        .unwrap();
        std::fs::create_dir(folder.path().join("ui")).unwrap();
        let texels: Vec<u8> = (0..16 * 16 * 4).map(|index| (index % 251) as u8).collect();
        let image = image::RgbaImage::from_raw(16, 16, texels.clone()).unwrap();
        image.save(folder.path().join("ui/icon.png")).unwrap();
        let content = Content::mount(&[folder.path().to_owned()]).unwrap();
        content.build_packed(false);
        let profile_source = MemorySource::new()
            .with(
                "profile/profile.toml",
                format!(
                    "name = \"icon\"\nversion = \"1.0.0\"\nprofile_api = \"{PROFILE_API}\"\n[parts]\nvalues = [\"client\"]\n"
                ),
            )
            .with("profile/client.toml", "window_icon = \"ui/icon.ktx2\"\n");
        let profile = Profile::load(
            &profile_source,
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();

        let mut icons = Vec::new();
        let set =
            crate::front::window_icon::apply_window_icon(&profile, &content.compiled_assets(), |image| {
                icons.push(image.clone());
                Ok::<_, String>(())
            });
        assert!(set, "the icon was set");
        let [icon] = icons.as_slice() else {
            panic!("one icon, got {}", icons.len());
        };
        assert_eq!((icon.width, icon.height), (16, 16));
        assert_eq!(icon.rgba, texels);
    }
}
