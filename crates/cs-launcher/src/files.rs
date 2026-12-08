//! LCH-003 and LCH-004 paths. The installation directory is read-only during
//! normal operation. In portable mode the platform places the user folders
//! beside the executable. Self-update is the only installation writer.

use std::io;
use std::path::{Path, PathBuf};

use cs_pack_core::RealmId;
use cs_platform::log::log_file_name;
use cs_platform::paths::{Paths, RealmPaths};
use time::OffsetDateTime;

use crate::cache::RealmCache;

/// The launcher’s log file prefix (LCH-004).
pub const LOG_PREFIX: &str = "launcher";

#[derive(Clone, Debug)]
pub struct LauncherFiles(Paths);

impl LauncherFiles {
    pub fn discover() -> io::Result<Self> {
        // An AppImage mount and a macOS app bundle are swapped as units.
        // An adjacent marker keeps the portable data beside that unit.
        if let Some((install, platform)) = crate::update::launcher::portable_outer_path() {
            let install = std::path::absolute(install)?;
            if install.with_file_name("portable.toml").is_file() {
                return Paths::resolve(&install, platform, || {
                    Err(io::Error::other("portable marker disappeared during discovery"))
                })
                .map(Self);
            }
        }
        Paths::discover().map(Self)
    }

    pub fn new(paths: Paths) -> Self {
        Self(paths)
    }

    pub fn platform(&self) -> &Paths {
        &self.0
    }

    pub fn settings(&self) -> PathBuf {
        self.0.settings().join("launcher.toml")
    }

    pub fn lock(&self) -> PathBuf {
        self.0.settings().join("launcher.lock")
    }

    pub fn handoffs(&self) -> PathBuf {
        self.0.settings().join("launcher-open")
    }

    pub fn accepted_realm(&self, id: &RealmId) -> io::Result<PathBuf> {
        Ok(self.realm_paths(id)?.settings().join("realm.csrealm"))
    }

    pub fn realm_cache(&self, id: &RealmId) -> io::Result<RealmCache> {
        Ok(RealmCache::new(self.realm_paths(id)?.cache().to_owned()))
    }

    pub fn builds(&self) -> PathBuf {
        self.0.cache().join("_builds")
    }

    /// The caller supplies the local start time and the part number (1 for the first file).
    pub fn log(&self, started: OffsetDateTime, part: std::num::NonZeroUsize) -> PathBuf {
        self.0.logs().join(log_file_name(LOG_PREFIX, started, part))
    }

    pub(crate) fn settings_dir(&self) -> &Path {
        self.0.settings()
    }

    fn realm_paths(&self, id: &RealmId) -> io::Result<RealmPaths> {
        let platform_id = cs_platform::paths::RealmId::new(id.as_str()).map_err(io::Error::other)?;
        self.0.for_realm(&platform_id)
    }
}
