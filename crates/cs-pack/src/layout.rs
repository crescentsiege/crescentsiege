use std::{
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
};

use cs_pack_core::{BlobHash, BlobStore, Channel, PackageManifest, PackageName, ReleasePackage, shown};
use semver::Version;

use crate::files::{self, Context, Result};

#[derive(Clone, Debug)]
pub(crate) struct PackageSpec {
    pub(crate) name: PackageName,
    pub(crate) version: Version,
}

impl PackageSpec {
    pub(crate) fn check_name(&self) -> Result<()> {
        // All other characters in PackageName are safe as one path component.
        if matches!(self.name.as_str(), "." | "..") {
            return Err(format!(
                "package name {:?} cannot name a package directory",
                self.name.as_str()
            )
            .into());
        }
        Ok(())
    }

    pub(crate) fn index_path(&self, root: &Path) -> Result<PathBuf> {
        self.check_name()?;
        Ok(root
            .join("packages")
            .join(self.name.as_str())
            .join(format!("{}.manifest", self.version)))
    }

    pub(crate) fn pin(&self, root: &Path) -> Result<ReleasePackage> {
        let path = self.index_path(root)?;
        let bytes = files::read(&path, 66)?;
        let text = std::str::from_utf8(&bytes).at(&path)?;
        let hash: BlobHash = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(text)
            .parse()
            .at(&path)?;
        Ok(ReleasePackage {
            name: self.name.clone(),
            version: self.version.clone(),
            manifest_hash: hash,
        })
    }

    pub(crate) fn load(&self, root: &Path, store: &BlobStore) -> Result<PackageManifest> {
        let hash = self.pin(root)?.manifest_hash;
        let path = store.blob_path(hash);
        let manifest = PackageManifest::read(store, hash).at(&path)?;
        if manifest.name() != &self.name || manifest.version() != &self.version {
            return Err(format!(
                "{}: manifest {hash} declares {}@{}, expected {self}",
                shown(&path),
                manifest.name(),
                manifest.version()
            )
            .into());
        }
        Ok(manifest)
    }
}

impl fmt::Display for PackageSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.name, self.version)
    }
}

impl FromStr for PackageSpec {
    type Err = Box<dyn std::error::Error + Send + Sync>;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        let (name, version) = text.split_once('@').ok_or("expected <name>@<version>")?;
        Ok(Self {
            name: name.parse()?,
            version: version.parse()?,
        })
    }
}

pub(crate) fn release_path(root: &Path, channel: &Channel) -> PathBuf {
    root.join("channels").join(format!("{channel}.release"))
}

pub(crate) fn signature_path(release: &Path) -> PathBuf {
    let mut path = release.as_os_str().to_owned();
    path.push(".sig");
    path.into()
}
