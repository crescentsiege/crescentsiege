//! File-change detection for developer folder mounts (PKG-081).

use std::{
    collections::BTreeSet,
    fmt,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use notify::{Config, Event, EventKind, PollWatcher, RecommendedWatcher, RecursiveMode, Watcher};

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
        let config = Config::default().with_follow_symlinks(false);
        let watcher = match watch::<RecommendedWatcher>(roots, &pending, config.clone()) {
            Ok(watcher) => watcher,
            Err(error) => {
                tracing::warn!(%error, "using one-second polling for developer content");
                watch::<PollWatcher>(roots, &pending, config.with_poll_interval(Duration::from_secs(1)))?
            }
        };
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

fn watch<W: Watcher + 'static>(
    roots: &[PathBuf],
    pending: &Arc<Mutex<Pending>>,
    config: Config,
) -> notify::Result<Box<dyn Watcher>> {
    let pending = Arc::clone(pending);
    let mut watcher = W::new(move |event| receive(&pending, event), config)?;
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
