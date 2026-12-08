//! PKG-070 per-realm cache layout. Package manifests are blobs (PKG-032).
//! An updater stages blobs and release files before replacing the current marker.

use std::fs;
use std::io;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use cs_pack_core::{BlobHash, BlobStore, Channel, Limits};
use cs_platform::fs::atomic_write;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RealmCache {
    root: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseFiles {
    pub manifest: PathBuf,
    pub signature: PathBuf,
}

impl RealmCache {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn blobs(&self) -> PathBuf {
        self.root.join("blobs")
    }

    pub fn blob_store(&self, limits: Limits) -> BlobStore {
        BlobStore::new(&self.root, limits)
    }

    pub fn blob(&self, hash: BlobHash) -> PathBuf {
        self.blob_store(Limits::default()).blob_path(hash)
    }

    pub fn blob_part(&self, hash: BlobHash) -> PathBuf {
        self.blob(hash).with_extension("part")
    }

    pub fn package_manifest(&self, hash: BlobHash) -> PathBuf {
        self.blob(hash)
    }

    pub fn releases(&self) -> PathBuf {
        self.root.join("releases")
    }

    pub fn release(&self, channel: &Channel, number: NonZeroU64) -> io::Result<ReleaseFiles> {
        validate_channel(channel)?;
        let filename = format!("{channel}-{number}.release");
        Ok(ReleaseFiles {
            manifest: self.releases().join(&filename),
            signature: self.releases().join(format!("{filename}.sig")),
        })
    }

    pub fn current(&self) -> PathBuf {
        self.root.join("current")
    }

    /// Call after the accepted release, manifests and blobs are durable.
    pub fn write_current(&self, channel: &Channel, number: NonZeroU64) -> io::Result<()> {
        validate_channel(channel)?;
        fs::create_dir_all(&self.root)?;
        atomic_write(self.current(), format!("{channel} {number}\n").as_bytes())
    }

    pub fn history(&self) -> PathBuf {
        self.root.join("history.json")
    }

    pub fn launch_token(&self) -> PathBuf {
        self.root.join("launch-token")
    }
}

pub(crate) fn validate_channel(channel: &Channel) -> io::Result<()> {
    let name = channel.as_str();
    if name.len() <= 32 && !name.starts_with('-') {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid release channel",
    ))
}
