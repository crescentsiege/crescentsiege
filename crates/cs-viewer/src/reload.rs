//! Recompile and validate a developer package off the draw thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use cs_engine::assets::{RuntimeProfile, supported_formats};
use cs_pack::dev::FolderWatch;
use cs_pack_core::{Limits, Resolver, Role};

type Snapshot = (Arc<Resolver>, RuntimeProfile);

#[derive(Debug)]
pub struct FolderReload {
    watch: FolderWatch,
    folder: PathBuf,
    limits: Limits,
    overrides: Vec<String>,
    worker: Option<JoinHandle<Result<Snapshot, String>>>,
}

impl FolderReload {
    pub fn new(folder: &Path, limits: Limits, overrides: Vec<String>) -> Option<Self> {
        let folder = folder.to_owned();
        match FolderWatch::new(std::slice::from_ref(&folder)) {
            Ok(watch) => Some(Self {
                watch,
                folder,
                limits,
                overrides,
                worker: None,
            }),
            Err(error) => {
                tracing::warn!(path = %folder.display(), %error, "could not watch developer content");
                None
            }
        }
    }

    pub fn poll(&mut self) -> Option<Result<Snapshot, String>> {
        if let Some(worker) = &self.worker {
            if !worker.is_finished() {
                return None;
            }
            return self.worker.take().map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|_| Err("developer package rebuild panicked".into()))
            });
        }
        self.watch.changes()?;
        let folder = self.folder.clone();
        let limits = self.limits;
        let overrides = self.overrides.clone();
        match thread::Builder::new()
            .name("folder-reload".into())
            .spawn(move || {
                let resolver = cs_pack::load_folder(&folder, None, &limits, &supported_formats())
                    .map_err(|error| error.to_string())?;
                let profile =
                    RuntimeProfile::load(&resolver, &overrides).map_err(|error| error.to_string())?;
                Ok((Arc::new(resolver), profile))
            }) {
            Ok(worker) => {
                self.worker = Some(worker);
                None
            }
            Err(error) => Some(Err(error.to_string())),
        }
    }
}

pub fn log_changes(before: &Resolver, after: &Resolver) {
    for entry in after.assets_for(Role::Both).map(|asset| asset.entry()) {
        if before.get(&entry.id).is_none_or(|asset| asset.entry() != entry) {
            tracing::info!(asset = %entry.id, kind = %entry.kind, "reloaded developer asset");
        }
    }
    for entry in before.assets_for(Role::Both).map(|asset| asset.entry()) {
        if after.get(&entry.id).is_none() {
            tracing::info!(asset = %entry.id, kind = %entry.kind, "removed developer asset");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{Duration, Instant},
    };

    use super::*;

    fn next_snapshot(reload: &mut FolderReload) -> Result<Snapshot, String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(snapshot) = reload.poll() {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "folder edit did not produce a reload");
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn t_pkg_06_reloads_a_changed_folder_texture() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n",
        )
        .unwrap();
        fs::create_dir(folder.path().join("textures")).unwrap();
        let path = folder.path().join("textures/sample.ktx2");
        let fixtures = cs_testdata::build_files().unwrap();
        let first = &fixtures["textures/rgba8_nomips.ktx2"];
        let updated = &fixtures["textures/rgba8_mips.ktx2"];
        fs::write(&path, first).unwrap();
        let mut reload = FolderReload::new(folder.path(), Limits::default(), Vec::new()).unwrap();
        let initial = crate::package::open_folder(folder.path(), Limits::default()).unwrap();
        let id = "textures/sample.ktx2".parse().unwrap();
        assert_eq!(&initial.resolver.read(&id).unwrap(), first);

        fs::write(&path, b"incomplete edit").unwrap();
        assert!(next_snapshot(&mut reload).is_err());
        assert_eq!(&initial.resolver.read(&id).unwrap(), first);

        fs::write(&path, updated).unwrap();
        let (reloaded, _) = next_snapshot(&mut reload).unwrap();
        assert_eq!(&reloaded.read(&id).unwrap(), updated);
        assert_eq!(&initial.resolver.read(&id).unwrap(), first);
    }
}
