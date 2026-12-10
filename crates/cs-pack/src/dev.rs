//! File-change detection for developer folder mounts (PKG-081).
//!
//! [`FolderWatch`] settles a burst of changes anywhere in the mount into one batch. [`FileWatch`] passes each raw event
//! on, for a consumer that debounces per file (ENG-085). [`compile_file`] compiles and validates one changed file
//! alone, as the build would; [`compile_preview`] does the same with a developer preview of a texture source (ENG-087),
//! and [`load_preview`] builds the whole package with every texture source previewed, for a client's start-up.

use std::{
    collections::BTreeSet,
    fmt,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use notify::{Config, Event, EventKind, PollWatcher, RecommendedWatcher, RecursiveMode, Watcher};

pub use crate::build::dev_file::{CompiledFile, compile_file, compile_preview, file_kind, load_preview};

const SETTLE: Duration = Duration::from_millis(150);
const MAX_CHANGED_PATHS: usize = 4096;

/// A settled batch of changes in the mounted folder or overlay folders.
#[derive(Debug, Default)]
pub struct Changes {
    pub paths: BTreeSet<PathBuf>,
    /// The backend could not account for every path. Recheck the full mount.
    pub rescan: bool,
}

#[derive(Default)]
struct Pending {
    changes: Changes,
    last_change: Option<Instant>,
}

/// Native recursive watcher, with one-second polling for folders the native backend cannot watch.
pub struct FolderWatch {
    _watcher: Box<dyn Watcher>,
    pending: Arc<Mutex<Pending>>,
}

impl fmt::Debug for FolderWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FolderWatch").finish_non_exhaustive()
    }
}

impl FolderWatch {
    /// Watch explicitly mounted folders. Start before reading the assets to catch edits during loading.
    pub fn new(roots: &[PathBuf]) -> notify::Result<Self> {
        let pending = Arc::new(Mutex::new(Pending::default()));
        let receiver = Arc::clone(&pending);
        let watcher = watch_roots(roots, move |event| receive(&receiver, event))?;
        Ok(Self {
            _watcher: watcher,
            pending,
        })
    }

    /// Return a batch once editors have finished a burst of writes and renames.
    pub fn changes(&self) -> Option<Changes> {
        let mut pending = self.pending.try_lock().ok()?;
        if pending.last_change?.elapsed() < SETTLE {
            return None;
        }
        pending.last_change = None;
        Some(std::mem::take(&mut pending.changes))
    }
}

/// A raw change in a watched folder: a file's path, or a rescan when the backend lost events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawChange {
    Path(PathBuf),
    Rescan,
}

/// A native recursive watch of the mounted folders, with one-second polling for folders the native backend cannot
/// watch, that hands every change to a callback as it comes, on the backend's thread (ENG-085). Package metadata
/// (`provenance.toml`) and reads are left out. Dropping it stops the watch, and drops the callback.
pub struct FileWatch {
    _watcher: Box<dyn Watcher>,
}

impl fmt::Debug for FileWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileWatch").finish_non_exhaustive()
    }
}

impl FileWatch {
    pub fn new(
        roots: &[PathBuf],
        on_change: impl Fn(RawChange) + Send + Sync + 'static,
    ) -> notify::Result<Self> {
        let watcher = watch_roots(roots, move |event: notify::Result<Event>| match event {
            Ok(event) if event.need_rescan() => on_change(RawChange::Rescan),
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => {}
            Ok(event) => {
                for path in event.paths {
                    if path.file_name().is_some_and(|name| name == "provenance.toml") {
                        continue;
                    }
                    on_change(RawChange::Path(path));
                }
            }
            Err(error) => {
                tracing::warn!(%error, "developer content watcher lost events");
                on_change(RawChange::Rescan);
            }
        })?;
        Ok(Self { _watcher: watcher })
    }
}

/// Watches `roots` recursively with the native backend, or with one-second polling where it cannot.
fn watch_roots(
    roots: &[PathBuf],
    handler: impl Fn(notify::Result<Event>) + Send + Sync + 'static,
) -> notify::Result<Box<dyn Watcher>> {
    let handler = Arc::new(handler);
    let config = Config::default().with_follow_symlinks(false);
    let native = Arc::clone(&handler);
    match watch::<RecommendedWatcher>(roots, move |event| native(event), config.clone()) {
        Ok(watcher) => Ok(watcher),
        Err(error) => {
            tracing::warn!(%error, "using one-second polling for developer content");
            watch::<PollWatcher>(
                roots,
                move |event| handler(event),
                config.with_poll_interval(Duration::from_secs(1)),
            )
        }
    }
}

fn watch<W: Watcher + 'static>(
    roots: &[PathBuf],
    handler: impl Fn(notify::Result<Event>) + Send + 'static,
    config: Config,
) -> notify::Result<Box<dyn Watcher>> {
    let mut watcher = W::new(handler, config)?;
    for root in roots {
        watcher.watch(root, RecursiveMode::Recursive)?;
    }
    Ok(Box::new(watcher))
}

fn receive(pending: &Mutex<Pending>, event: notify::Result<Event>) {
    let Ok(mut pending) = pending.lock() else { return };
    let changes = &mut pending.changes;
    match event {
        Ok(event) if event.need_rescan() => changes.rescan = true,
        Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
        Ok(event) => {
            let mut changed = false;
            for path in event.paths {
                if path.file_name().is_some_and(|name| name == "provenance.toml") {
                    continue;
                }
                if changes.paths.len() == MAX_CHANGED_PATHS {
                    changes.rescan = true;
                    break;
                }
                changes.paths.insert(path);
                changed = true;
            }
            if !changed && !changes.rescan {
                return;
            }
        }
        Err(error) => {
            tracing::warn!(%error, "developer content watcher lost events");
            changes.rescan = true;
        }
    }
    pending.last_change = Some(Instant::now());
}
