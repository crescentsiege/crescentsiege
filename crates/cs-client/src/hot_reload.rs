//! Hot reload of folder packages in a developer build in developer mode (ENG-085, ENG-086).
//!
//! [`HotReload::start`] watches every folder package recursively (cs-pack's [`FileWatch`], whose backend hands raw
//! events to the `cs-watch` thread) and debounces them per file by `dev.reload_debounce_ms`
//! ([`cs_engine::hot_reload`]). Outside developer mode, or without folder packages, nothing starts.
//!
//! Each frame, [`HotReload::poll`] takes the settled files without waiting and has each read, compiled and validated
//! alone by a `high` pool task ([`compile_preview`]: the build's own steps for that file, except that a texture source
//! is encoded as a developer preview, `rgba8` with mips, ENG-087). At F3, [`HotReload::apply`] applies the results
//! that have come back, in the order they came:
//! - an invalid file keeps the old data and logs one error line naming the file and the key or field at fault;
//! - a valid file replaces its asset in the packed view of the folder package that the 3D scenes and the asset
//!   manager read (when one has been loaded), and the asset manager reloads its entries of the ID, which read the new
//!   view: those it prepared (sounds and streams) are
//!   prepared again by a `high` task and replaced at an F3 with their handles kept, so the next play has the new data;
//!   textures are left to their caches, which the host asks to reload ([`Applied::textures`]);
//! - a deleted file's ID is removed: its entries stay for their holders, and a later request fails with `missing`;
//!   an added file's ID is added (its kind by PKG-082), and a request finds it.
//!
//! A texture source's applied preview is then encoded again with the package's own texture settings
//! ([`compile_file`]) by a `low` pool task (ENG-044: work nothing waits for, as the preview is already shown; at most
//! `engine.workers` − 1 workers run it, so it never delays the next change's `high` check). Its result is applied at
//! an F3 as any checked change is, the preview replaced with handles kept; a failed encode keeps the preview and logs
//! the invalid-change line. Each change of a file has a new number: a full encode whose change is no longer the file's
//! latest is skipped if it has not started, and its result is dropped if it has, so it never replaces a newer preview
//! or version.
//!
//! A developer client's start-up builds the folder package with every texture source as its developer preview
//! ([`Content::build_packed`], Q-1699) when hot reload runs. [`HotReload::apply`] takes those sources and encodes each
//! in full by the same `low` task, numbered as a change of its file, so a save before its encode is applied supersedes
//! it as it supersedes a saved file's. They are submitted [`STARTUP_ENCODES`] at a time, the next when one is applied
//! or superseded, so a large package never fills the pool's queue nor takes every `low` worker.
//!
//! What the rest of a change does is the host's ([`Applied`]), by ENG-086's table ([`takes_effect`]).

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::JoinHandle,
    time::Duration,
};

use cs_engine::{
    assets::{manager::AssetManager, supported_formats},
    hot_reload::{Settled, TakesEffect, WatchEvent, spawn_watch, takes_effect},
    tasks::{Next, Owner, Stage, Task, TaskClass, TaskSender},
};
use cs_pack::dev::{CompiledFile, FileWatch, RawChange, compile_file, compile_preview, file_kind};
use cs_pack_core::{AssetId, AssetKind, Limits, Resolver};

use crate::capture::Content;

/// The owner of the validation tasks (ENG-043).
pub const OWNER: Owner = Owner("hot-reload");

/// How many of the start-up build's previews are encoded in full at once, at most (ENG-087, Q-1699): submitted as
/// `low` tasks this many at a time, the next when one is applied or superseded.
pub const STARTUP_ENCODES: usize = 2;

/// A changed file, read, compiled and validated by its task.
#[derive(Debug)]
enum Checked {
    Valid(Box<CompiledFile>),
    Invalid(String),
    /// The file is gone: the asset it was, with its kind by PKG-082 when a rule gives one.
    Removed(Option<(AssetId, AssetKind)>),
}

/// Which of a change's tasks a report is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// The change's `high` check, with a texture source's developer preview.
    Check,
    /// A texture source's `low` encode with the package's settings, after its preview was applied.
    Full,
}

/// A task's result, for the frame thread.
#[derive(Debug)]
struct Report {
    root: PathBuf,
    file: PathBuf,
    source: AssetId,
    /// The change's number for its file: only the latest change of a file is applied.
    serial: u64,
    pass: Pass,
    checked: Checked,
}

/// What the host does at F3 for the changes [`HotReload::apply`] applied, beyond the asset manager and the packed
/// view (ENG-086).
#[derive(Debug, Default)]
pub struct Applied {
    /// The new packed view of the folder package, for the loaded scene's assets ([`cs_engine::assets::Assets`]).
    pub packed: Option<Arc<Resolver>>,
    /// Textures whose files changed: the texture caches read and prepare them again, the next frame showing them
    /// once uploaded.
    pub textures: BTreeSet<AssetId>,
    /// Textures whose files were deleted: the texture caches stop sharing them.
    pub forgotten: BTreeSet<AssetId>,
    /// A strings file changed: the next draw uses the new catalogue.
    pub strings: bool,
    /// A font changed: the next draw uses it, with the glyph caches cleared.
    pub fonts: bool,
    /// A layout changed: the front end's layouts are read again.
    pub layouts: bool,
    /// The loaded scene is let go, to be built again from the packed view: meshes, and characters and their pieces.
    pub rebuild_scene: bool,
    /// The watch lost events: the whole folder package is read again, as before per-file reload.
    pub rescan: bool,
}

impl Applied {
    pub fn is_empty(&self) -> bool {
        self.packed.is_none()
            && self.textures.is_empty()
            && self.forgotten.is_empty()
            && !(self.strings || self.fonts || self.layouts || self.rebuild_scene || self.rescan)
    }
}

/// The client's hot reload (ENG-085). Dropping it stops the watch and the `cs-watch` thread.
#[derive(Debug)]
pub struct HotReload {
    roots: Vec<PathBuf>,
    settled: Receiver<Settled>,
    /// Dropped before the thread, which then ends.
    watch: Option<FileWatch>,
    thread: Option<JoinHandle<()>>,
    tasks: TaskSender,
    reports: (Sender<Report>, Receiver<Report>),
    /// The changes whose checks are out, by file.
    serials: HashMap<AssetId, u64>,
    /// The changes whose full encodes are out, by file.
    encodes: HashMap<AssetId, u64>,
    /// Each changed file's latest change, which a queued full encode reads before it starts.
    latest: HashMap<AssetId, Arc<AtomicU64>>,
    /// The full encodes that ran, superseded or not.
    encoded: Arc<AtomicU64>,
    /// The start-up build's previews whose full encodes are not submitted yet, with their folder package's root.
    upgrades: VecDeque<(PathBuf, AssetId)>,
    /// The start-up build's previews whose full encodes are out: at most [`STARTUP_ENCODES`].
    upgrading: HashSet<AssetId>,
    next_serial: u64,
    limits: Limits,
}

impl Drop for HotReload {
    fn drop(&mut self) {
        self.watch = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl HotReload {
    /// Starts watching `roots`, the folder packages in overlay order, when `developer` (ENG-081): the recursive watch
    /// and the `cs-watch` thread, which debounces each file by `debounce` (`dev.reload_debounce_ms`). `None` outside
    /// developer mode, without folder packages, or when the watch cannot start (logged).
    pub fn start(
        developer: bool,
        roots: Vec<PathBuf>,
        debounce: Duration,
        tasks: TaskSender,
    ) -> Option<Self> {
        if !developer || roots.is_empty() {
            return None;
        }
        let (events, receiver) = mpsc::channel();
        let watch = FileWatch::new(&roots, move |change| {
            let _ = events.send(match change {
                RawChange::Path(path) => WatchEvent::Path(path),
                RawChange::Rescan => WatchEvent::Rescan,
            });
        });
        let watch = match watch {
            Ok(watch) => watch,
            Err(error) => {
                tracing::warn!(%error, "could not watch developer content");
                return None;
            }
        };
        let (sender, settled) = mpsc::channel();
        let thread = match spawn_watch(receiver, debounce, sender) {
            Ok(thread) => thread,
            Err(error) => {
                tracing::warn!(%error, "could not start the cs-watch thread");
                return None;
            }
        };
        let mut reload = Self::with_reports(roots, settled, tasks);
        reload.watch = Some(watch);
        reload.thread = Some(thread);
        Some(reload)
    }

    /// A hot reload fed settled reports by `settled` instead of a watch: the seam for tests.
    pub fn with_reports(roots: Vec<PathBuf>, settled: Receiver<Settled>, tasks: TaskSender) -> Self {
        Self {
            roots,
            settled,
            watch: None,
            thread: None,
            tasks,
            reports: mpsc::channel(),
            serials: HashMap::new(),
            encodes: HashMap::new(),
            latest: HashMap::new(),
            encoded: Arc::new(AtomicU64::new(0)),
            upgrades: VecDeque::new(),
            upgrading: HashSet::new(),
            next_serial: 0,
            limits: Limits::default(),
        }
    }

    /// The folder package `file` is in, and its asset ID there (PKG-080: its path in the folder); `None` for a file
    /// outside them, package metadata, or a file a later overlay has too, which wins (PKG-043).
    fn locate(&self, file: &Path) -> Option<(PathBuf, AssetId)> {
        let (index, root) = self
            .roots
            .iter()
            .enumerate()
            .rev()
            .find(|(_, root)| file.starts_with(root))?;
        let relative = file.strip_prefix(root).ok()?;
        let mut parts = Vec::new();
        for part in relative.components() {
            parts.push(part.as_os_str().to_str()?);
        }
        let name = relative.file_name()?;
        let prefix = match parts.split_last() {
            Some((_, [])) | None => String::new(),
            Some((_, folders)) => format!("{}/", folders.join("/")),
        };
        if cs_pack_core::folder::is_metadata(&prefix, name) {
            return None;
        }
        let id: AssetId = parts.join("/").parse().ok()?;
        if self
            .roots
            .iter()
            .skip(index + 1)
            .any(|later| later.join(relative).is_file())
        {
            return None;
        }
        Some((root.clone(), id))
    }

    /// Takes the settled files without waiting and submits a `high` task for each, which reads, compiles and
    /// validates it alone (ENG-085), a texture source as a developer preview (ENG-087). A file's full encode still out
    /// is superseded. Returns whether the watch lost events, for a whole reload.
    pub fn poll(&mut self) -> bool {
        let mut rescan = false;
        loop {
            match self.settled.try_recv() {
                Ok(Settled::File(file)) => self.check(file),
                Ok(Settled::Rescan) => rescan = true,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return rescan,
            }
        }
    }

    fn check(&mut self, file: PathBuf) {
        let Some((root, source)) = self.locate(&file) else {
            return;
        };
        if file.is_dir() {
            return;
        }
        self.next_serial += 1;
        let serial = self.next_serial;
        self.serials.insert(source.clone(), serial);
        self.encodes.remove(&source);
        // A start-up preview's full encode, waiting or out, is superseded too: this change has its own.
        self.upgrading.remove(&source);
        self.upgrades.retain(|(_, waiting)| *waiting != source);
        self.latest
            .entry(source.clone())
            .or_default()
            .store(serial, Ordering::Release);
        let reports = self.reports.0.clone();
        let limits = self.limits;
        let description = format!("hot reload {source}");
        let task_file = file.clone();
        let task_source = source.clone();
        let stage = Stage::read(0, move || {
            let checked = if task_file.is_file() {
                match compile_preview(&root, &task_source, &limits) {
                    Ok(compiled) => Checked::Valid(Box::new(compiled)),
                    Err(error) => Checked::Invalid(error.to_string()),
                }
            } else {
                Checked::Removed(file_kind(&root, &task_source, &limits))
            };
            let _ = reports.send(Report {
                root,
                file: task_file,
                source: task_source,
                serial,
                pass: Pass::Check,
                checked,
            });
            Next::done(())
        });
        let task = Task::new(OWNER, TaskClass::High, description, stage).detached();
        if let Err(error) = self.tasks.submit(task) {
            tracing::warn!(file = %file.display(), %error, "could not check a changed developer file");
        }
    }

    /// Submits the `low` task that encodes the texture source of change `serial` with its package's settings, after
    /// its preview was applied (ENG-087). The task skips the encode when a later change of the file came first. One the
    /// pool refuses is logged and not counted as out: the preview stays.
    fn encode(&mut self, root: PathBuf, file: PathBuf, source: AssetId, serial: u64) {
        let Some(latest) = self.latest.get(&source).map(Arc::clone) else {
            return;
        };
        self.encodes.insert(source.clone(), serial);
        let reports = self.reports.0.clone();
        let encoded = Arc::clone(&self.encoded);
        let limits = self.limits;
        let description = format!("hot reload full encode {source}");
        let task_file = file.clone();
        let task_source = source.clone();
        let stage = Stage::read(0, move || {
            if latest.load(Ordering::Acquire) != serial {
                return Next::done(());
            }
            encoded.fetch_add(1, Ordering::Relaxed);
            let checked = match compile_file(&root, &task_source, &limits) {
                Ok(compiled) => Checked::Valid(Box::new(compiled)),
                Err(error) => Checked::Invalid(error.to_string()),
            };
            let _ = reports.send(Report {
                root,
                file: task_file,
                source: task_source,
                serial,
                pass: Pass::Full,
                checked,
            });
            Next::done(())
        });
        let task = Task::new(OWNER, TaskClass::Low, description, stage).detached();
        if let Err(error) = self.tasks.submit(task) {
            tracing::warn!(file = %file.display(), %error, "could not encode a developer texture in full");
            self.encodes.remove(&source);
            self.upgrading.remove(&source);
        }
    }

    /// Changed files whose checks have not been applied yet.
    pub fn pending(&self) -> usize {
        self.serials.len()
    }

    /// Texture sources whose previews are applied and whose full encodes have not been applied yet (ENG-087): those of
    /// saved files and of the start-up build, out or waiting to be submitted.
    pub fn encoding(&self) -> usize {
        self.encodes.len() + self.upgrades.len()
    }

    /// The start-up build's previews whose full encodes are out (submitted, not yet applied or superseded): at most
    /// [`STARTUP_ENCODES`].
    pub fn upgrading(&self) -> usize {
        self.upgrading.len()
    }

    /// Takes the texture sources `content`'s start-up build encoded as developer previews (Q-1699), to be encoded in
    /// full. A source whose own change is being checked or encoded is left to that change.
    fn take_previewed(&mut self, content: &Content) {
        let Some((root, sources)) = content.take_previewed() else {
            return;
        };
        for source in sources {
            if !self.serials.contains_key(&source) && !self.encodes.contains_key(&source) {
                self.upgrades.push_back((root.clone(), source));
            }
        }
    }

    /// Submits the start-up previews' full encodes, numbered as changes of their files, while fewer than
    /// [`STARTUP_ENCODES`] are out.
    fn submit_upgrades(&mut self) {
        while self.upgrading.len() < STARTUP_ENCODES {
            let Some((root, source)) = self.upgrades.pop_front() else {
                return;
            };
            if self.serials.contains_key(&source) || self.encodes.contains_key(&source) {
                continue;
            }
            self.next_serial += 1;
            let serial = self.next_serial;
            self.latest
                .entry(source.clone())
                .or_default()
                .store(serial, Ordering::Release);
            self.upgrading.insert(source.clone());
            let file = root.join(source.as_str());
            self.encode(root, file, source.clone(), serial);
            if !self.upgrading.contains(&source) {
                // The pool refused it (logged): the rest wait for the next F3.
                return;
            }
        }
    }

    /// F3 (ENG-048, ENG-085): applies the checked files that have come back, in the order they came, through the
    /// asset manager and `content`'s packed view, and says what the host does for the rest (ENG-086).
    ///
    /// It first takes the texture sources the start-up build previewed, and last submits their full encodes as
    /// [`STARTUP_ENCODES`] allows.
    pub fn apply(&mut self, assets: &AssetManager, content: &Content) -> Applied {
        let mut applied = Applied::default();
        self.take_previewed(content);
        while let Ok(report) = self.reports.1.try_recv() {
            // A report of a change that is no longer the file's latest is dropped: a full encode never replaces a
            // newer preview or version.
            let out = match report.pass {
                Pass::Check => &mut self.serials,
                Pass::Full => &mut self.encodes,
            };
            if out.get(&report.source) != Some(&report.serial) {
                continue;
            }
            out.remove(&report.source);
            if report.pass == Pass::Full {
                self.upgrading.remove(&report.source);
            }
            match report.checked {
                Checked::Invalid(error) => tracing::error!(
                    file = %report.file.display(),
                    %error,
                    "hot reload refused an invalid file; the old data stays"
                ),
                Checked::Valid(compiled) => {
                    let preview = compiled.preview;
                    Self::apply_valid(*compiled, assets, content, &mut applied);
                    if preview {
                        self.encode(report.root, report.file, report.source, report.serial);
                    }
                }
                Checked::Removed(asset) => {
                    Self::apply_removed(&report.source, asset, assets, content, &mut applied)
                }
            }
        }
        self.submit_upgrades();
        applied
    }

    fn apply_valid(compiled: CompiledFile, assets: &AssetManager, content: &Content, applied: &mut Applied) {
        let CompiledFile {
            source,
            entry,
            bytes,
            preview,
        } = compiled;
        let (id, kind) = (entry.id.clone(), entry.kind);
        let added = content.packed().is_some_and(|packed| packed.get(&id).is_none());
        let has_bytes = bytes.is_some();
        // A kind without bytes changes nothing in the view, but after a refused compile lets the next use try again.
        if let Some(packed) = content.update_packed(|packed| {
            match packed.with_asset(entry, bytes?, &supported_formats())? {
                Ok(view) => Some(view),
                Err(error) => {
                    tracing::error!(asset = %id, %error, "hot reload could not add the asset to the packed view");
                    None
                }
            }
        }) {
            applied.packed = Some(packed);
        }
        for asset in [&source, &id].into_iter().collect::<BTreeSet<_>>() {
            assets.reload(asset);
        }
        match (added, preview) {
            (true, true) => tracing::info!(asset = %id, %kind, "added developer asset as a preview"),
            (true, false) => tracing::info!(asset = %id, %kind, "added developer asset"),
            (false, true) => tracing::info!(asset = %id, %kind, "reloaded developer asset as a preview"),
            (false, false) => tracing::info!(asset = %id, %kind, "reloaded developer asset"),
        }
        match takes_effect(kind) {
            TakesEffect::NextFrame if kind == AssetKind::Texture => {
                applied.textures.insert(id.clone());
                if source != id {
                    applied.textures.insert(source);
                }
            }
            TakesEffect::NextFrame => applied.rebuild_scene = true,
            TakesEffect::NextPlay => {}
            TakesEffect::NextDraw if kind == AssetKind::Font => applied.fonts = true,
            TakesEffect::NextDraw => applied.strings = true,
            TakesEffect::NextZoneLoad if has_bytes => {}
            TakesEffect::Redress if has_bytes => applied.rebuild_scene = true,
            TakesEffect::RebuildWindows => applied.layouts = true,
            TakesEffect::NextStart => {
                tracing::warn!(asset = %id, %kind, "a restart is needed for this change to take effect");
            }
            TakesEffect::NextZoneLoad
            | TakesEffect::Redress
            | TakesEffect::NewInstances
            | TakesEffect::Reapply => {
                tracing::warn!(
                    asset = %id,
                    %kind,
                    "this change needs the whole folder package built; a restart is needed for it to take effect"
                );
            }
            TakesEffect::Never => {}
        }
    }

    fn apply_removed(
        source: &AssetId,
        asset: Option<(AssetId, AssetKind)>,
        assets: &AssetManager,
        content: &Content,
        applied: &mut Applied,
    ) {
        let (id, kind) = asset.map_or((source.clone(), None), |(id, kind)| (id, Some(kind)));
        for asset in [source, &id].into_iter().collect::<BTreeSet<_>>() {
            assets.remove(asset);
            if kind.is_none_or(|kind| kind == AssetKind::Texture) {
                applied.forgotten.insert(asset.clone());
            }
        }
        if let Some(packed) = content.update_packed(|packed| {
            packed.get(&id)?;
            packed.without_asset(&id)
        }) {
            applied.packed = Some(packed);
        }
        match kind {
            Some(kind) => tracing::info!(asset = %id, %kind, "removed developer asset"),
            None => tracing::info!(asset = %id, "removed developer asset"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use cs_engine::{
        assets::manager::{AssetConfig, AssetState, Reason, Request},
        tasks::{CompletionSource, PoolConfig, TaskPool},
    };
    use cs_pack_core::BlobHash;
    use cs_platform::log::{LogGuard, LogSettings, build_subscriber};

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(30);

    fn id(text: &str) -> AssetId {
        text.parse().unwrap()
    }

    /// A folder package of synthetic textures, its content mounted as the client mounts it, a pool of two workers and
    /// the asset manager over the content, and a hot reload fed by the returned sender.
    struct Fixture {
        folder: tempfile::TempDir,
        content: Arc<Content>,
        _pool: TaskPool,
        assets: AssetManager,
        reload: HotReload,
        settle: Sender<Settled>,
    }

    impl Fixture {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            fs::write(
                folder.path().join("package.toml"),
                "name = 'test.folder'\nversion = '1.0.0'\n",
            )
            .unwrap();
            fs::create_dir(folder.path().join("textures")).unwrap();
            fs::write(folder.path().join("textures/a.ktx2"), texture(false)).unwrap();
            let content = Content::open(folder.path()).unwrap();
            let pool = TaskPool::start(&PoolConfig::new(2, 1_024, 64).unwrap()).unwrap();
            let assets = AssetManager::with_config(pool.sender(), AssetConfig::default());
            assets.set_source(Arc::clone(&content) as Arc<dyn cs_engine::assets::manager::AssetSource>);
            let (settle, settled) = mpsc::channel();
            let reload = HotReload::with_reports(vec![folder.path().to_owned()], settled, pool.sender());
            Self {
                folder,
                content,
                _pool: pool,
                assets,
                reload,
                settle,
            }
        }

        fn path(&self, asset: &str) -> PathBuf {
            self.folder.path().join(asset)
        }

        /// Reports `asset`'s file as settled, as the `cs-watch` thread would, and applies its check once it is back.
        fn change(&mut self, asset: &str) -> Applied {
            self.settle.send(Settled::File(self.path(asset))).unwrap();
            assert!(!self.reload.poll());
            assert_eq!(self.reload.pending(), 1);
            let deadline = Instant::now() + PATIENCE;
            let mut applied = Applied::default();
            while self.reload.pending() > 0 {
                assert!(Instant::now() < deadline, "{asset} was never checked");
                std::thread::sleep(Duration::from_millis(5));
                let next = self.reload.apply(&self.assets, &self.content);
                applied.packed = next.packed.or(applied.packed);
                applied.textures.extend(next.textures);
                applied.forgotten.extend(next.forgotten);
                applied.strings |= next.strings;
                applied.fonts |= next.fonts;
                applied.layouts |= next.layouts;
                applied.rebuild_scene |= next.rebuild_scene;
            }
            applied
        }

        /// Applies the hot reload's reports until `done`, and adds the hash `asset` has in the packed view after each
        /// apply that replaced the view to `seen`.
        fn apply_until(
            &mut self,
            asset: &AssetId,
            seen: &mut Vec<BlobHash>,
            done: impl Fn(&HotReload) -> bool,
        ) {
            let deadline = Instant::now() + PATIENCE;
            while !done(&self.reload) {
                assert!(Instant::now() < deadline, "{asset}: hot reload never finished");
                std::thread::sleep(Duration::from_millis(5));
                if let Some(packed) = self.reload.apply(&self.assets, &self.content).packed {
                    seen.push(packed.get(asset).expect("in the packed view").entry().hash);
                }
            }
        }

        /// Writes `bytes` over `asset`'s file and reports it settled, as the `cs-watch` thread would, polled.
        fn save(&mut self, asset: &str, bytes: &[u8]) {
            fs::write(self.path(asset), bytes).unwrap();
            self.settle.send(Settled::File(self.path(asset))).unwrap();
            assert!(!self.reload.poll());
        }

        /// What a texture source in the folder compiles to now: its developer preview and its full encode.
        fn compiled(&self, asset: &str) -> (Vec<u8>, Vec<u8>) {
            let limits = Limits::default();
            let preview = cs_pack::dev::compile_preview(self.folder.path(), &id(asset), &limits).unwrap();
            assert!(preview.preview);
            let full = compile_file(self.folder.path(), &id(asset), &limits).unwrap();
            (preview.bytes.unwrap(), full.bytes.unwrap())
        }

        /// Runs the pool's finished tasks through the asset manager until `held` has `bytes`.
        fn served(&self, held: &cs_engine::assets::manager::Handle<Vec<u8>>, bytes: &[u8]) {
            let deadline = Instant::now() + PATIENCE;
            while held.get().as_deref().map(Vec::as_slice) != Some(bytes) {
                assert!(Instant::now() < deadline, "the entry was never replaced");
                std::thread::sleep(Duration::from_millis(5));
                while let Some(completion) = self._pool.try_next() {
                    let _ = self.assets.accept(completion);
                }
                self.assets.apply(Duration::ZERO, Duration::from_secs(60));
            }
            assert_eq!(held.state(), AssetState::Ready);
        }

        /// Has the asset manager read the packed view, as the scenes' texture cache does: the folder's content serves
        /// its files as they are, and a texture source's compiled ID is not one of them.
        fn read_packed(&self) {
            self.assets
                .set_source(Arc::new(PackedView(Arc::clone(&self.content))));
        }

        /// The manager's entry for `asset` as raw bytes, loaded and applied.
        fn load(&self, asset: &str) -> cs_engine::assets::manager::Handle<Vec<u8>> {
            let reader = cs_engine::assets::manager::Reader::new(|_, bytes: Vec<u8>| {
                let charge = bytes.len() as u64;
                Ok(cs_engine::assets::manager::Prepared { value: bytes, charge })
            });
            let handle = self.assets.request(
                Request::new(id(asset), AssetKind::Texture, TaskClass::High),
                &reader,
            );
            let deadline = Instant::now() + PATIENCE;
            while matches!(handle.state(), AssetState::Queued | AssetState::Loading) {
                assert!(Instant::now() < deadline, "{asset} never loaded");
                std::thread::sleep(Duration::from_millis(5));
                while let Some(completion) = self._pool.try_next() {
                    let _ = self.assets.accept(completion);
                }
                self.assets.apply(Duration::ZERO, Duration::from_secs(60));
            }
            handle
        }
    }

    /// A synthetic texture: without mips, or with them.
    fn texture(mips: bool) -> Vec<u8> {
        let fixtures = cs_testdata::build_files().unwrap();
        let name = if mips {
            "textures/rgba8_mips.ktx2"
        } else {
            "textures/rgba8_nomips.ktx2"
        };
        fixtures[name].clone()
    }

    /// A small synthetic PNG source: 24 × 20 texels of noise from `seed`, which the build's default settings (Basis
    /// ETC1S with mips) encode in a moment.
    fn png(seed: u64) -> Vec<u8> {
        let image = image::RgbaImage::from_raw(24, 20, noise(24, 20, seed)).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }

    /// A task that holds a worker from its start until released or dropped. At `low` it holds the pool's one worker for
    /// `normal` and `low` work (two workers, ENG-044), so the full encodes queued behind it wait while `high` checks run
    /// on the other worker; a `high` one then holds that other worker too.
    struct Blocker {
        started: Receiver<()>,
        release: Sender<()>,
    }

    impl Blocker {
        fn submit(tasks: &TaskSender, class: TaskClass) -> Self {
            let (started_tx, started) = mpsc::channel();
            let (release, gate) = mpsc::channel::<()>();
            let stage = Stage::new(move || {
                let _ = started_tx.send(());
                let _ = gate.recv();
                Next::done(())
            });
            tasks
                .submit(Task::new(Owner("test-blocker"), class, "blocker", stage).detached())
                .unwrap();
            Self { started, release }
        }

        /// Waits until the blocker runs: what was queued before it in its class has run.
        fn started(&self) {
            self.started.recv_timeout(PATIENCE).expect("the blocker started");
        }

        fn release(self) {
            let _ = self.release.send(());
        }
    }

    /// Runs `test` with the log lines it writes captured, and returns the lines that contain `filter`.
    fn logged(filter: &str, test: impl FnOnce()) -> Vec<String> {
        let settings = LogSettings {
            console: false,
            ..LogSettings::default()
        };
        let (subscriber, guard): (_, LogGuard) = build_subscriber(&settings).unwrap();
        tracing::subscriber::with_default(subscriber, test);
        guard
            .recent_lines()
            .into_iter()
            .filter(|line| line.contains(filter))
            .collect()
    }

    /// ENG-085, ENG-086: a valid change of a texture is checked by a `high` task and, at the F3 that applies it,
    /// replaces the asset in the packed view the scenes read, leaving the view the scenes had unchanged, and names the
    /// texture for the texture caches to prepare again. The asset manager's entry of it, held, has the new data.
    #[test]
    fn eng_085_a_valid_texture_change_replaces_its_asset_and_entry() {
        let mut fixture = Fixture::new();
        let before = fixture.content.resolver().unwrap();
        let held = fixture.load("textures/a.ktx2");
        assert_eq!(held.get().as_deref(), Some(&texture(false)));

        fs::write(fixture.path("textures/a.ktx2"), texture(true)).unwrap();
        let applied = fixture.change("textures/a.ktx2");
        let packed = applied.packed.expect("a new packed view");
        assert_eq!(packed.read(&id("textures/a.ktx2")).unwrap(), texture(true));
        assert!(Arc::ptr_eq(&packed, &fixture.content.packed().unwrap()));
        assert_eq!(before.read(&id("textures/a.ktx2")).unwrap(), texture(false));
        assert_eq!(applied.textures, BTreeSet::from([id("textures/a.ktx2")]));
        assert!(!applied.rebuild_scene);
        // The manager's own entry is prepared again by a `high` task and replaced at an F3, its handle kept.
        let deadline = Instant::now() + PATIENCE;
        while held.get().as_deref() != Some(&texture(true)) {
            assert!(Instant::now() < deadline, "the entry was never replaced");
            std::thread::sleep(Duration::from_millis(5));
            while let Some(completion) = fixture._pool.try_next() {
                assert_eq!(
                    completion.class(),
                    TaskClass::High,
                    "{}",
                    completion.description()
                );
                let _ = fixture.assets.accept(completion);
            }
            fixture.assets.apply(Duration::ZERO, Duration::from_secs(60));
        }
        assert_eq!(held.state(), AssetState::Ready);
    }

    /// ENG-085: an invalid change keeps the old data, in the packed view and the manager's entry, and logs exactly one
    /// error line naming the file and what is wrong in it.
    #[test]
    fn eng_085_an_invalid_change_keeps_the_old_data_and_logs_one_line_naming_the_file() {
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::eng_085_an_invalid_change_keeps_the_old_data_and_logs_one_line_naming_the_file"
        )) {
            return;
        }
        let mut fixture = Fixture::new();
        let before = fixture.content.resolver().unwrap();
        let held = fixture.load("textures/a.ktx2");
        let lines = logged("hot reload", || {
            fs::write(fixture.path("textures/a.ktx2"), b"incomplete edit").unwrap();
            let applied = fixture.change("textures/a.ktx2");
            assert!(applied.is_empty(), "{applied:?}");
        });
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("ERROR"), "{}", lines[0]);
        assert!(lines[0].contains("textures/a.ktx2"), "{}", lines[0]);
        assert!(lines[0].contains("refused an invalid file"), "{}", lines[0]);
        let packed = fixture.content.packed().unwrap();
        assert!(Arc::ptr_eq(&packed, &before), "the packed view is the one before");
        assert_eq!(packed.read(&id("textures/a.ktx2")).unwrap(), texture(false));
        assert_eq!(held.get().as_deref(), Some(&texture(false)));
    }

    /// ENG-085: an added file adds its asset ID, with its kind by PKG-082, to the packed view and to what the manager
    /// finds; a deleted file removes its ID: the entry loaded before stays with its holder, and later requests fail
    /// with `missing`.
    #[test]
    fn eng_085_an_added_file_adds_its_id_and_a_deleted_one_fails_later_requests_with_missing() {
        let mut fixture = Fixture::new();
        fixture.content.resolver().unwrap();
        fs::write(fixture.path("textures/b.ktx2"), texture(true)).unwrap();
        let applied = fixture.change("textures/b.ktx2");
        let packed = applied.packed.expect("a new packed view");
        let added = packed.get(&id("textures/b.ktx2")).expect("added");
        assert_eq!(added.entry().kind, AssetKind::Texture);
        assert_eq!(
            fixture.load("textures/b.ktx2").get().as_deref(),
            Some(&texture(true))
        );

        let held = fixture.load("textures/a.ktx2");
        fs::remove_file(fixture.path("textures/a.ktx2")).unwrap();
        let applied = fixture.change("textures/a.ktx2");
        let packed = applied.packed.expect("a new packed view");
        assert!(packed.get(&id("textures/a.ktx2")).is_none());
        assert!(applied.forgotten.contains(&id("textures/a.ktx2")));
        assert_eq!(
            held.get().as_deref(),
            Some(&texture(false)),
            "kept until released"
        );
        let later = fixture.load("textures/a.ktx2");
        assert_eq!(
            later.failure().map(|failure| failure.reason),
            Some(Reason::Missing)
        );
    }

    /// An 8 × 8 RGBA PNG of noise from `seed`.
    fn small_png(seed: u64) -> Vec<u8> {
        let image = image::RgbaImage::from_raw(8, 8, noise(8, 8, seed)).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }

    /// ENG-052, ENG-085: the asset manager reads a folder package's PNG source as its compiled `.ktx2` texture from the
    /// packed view built at start-up; a saved change of the PNG replaces the texture in the view, and the entry held
    /// from before, reloaded, has the new view's texture.
    #[test]
    fn eng_085_a_changed_png_source_is_served_under_its_compiled_id() {
        let mut fixture = Fixture::new();
        fs::write(fixture.path("textures/b.png"), small_png(1)).unwrap();
        fixture.content.build_packed(true);
        let held = fixture.load("textures/b.ktx2");
        assert!(held.failure().is_none(), "{:?}", held.failure());
        let packed = fixture.content.packed().expect("built at start-up");
        let first = packed.read(&id("textures/b.ktx2")).unwrap();
        assert_eq!(held.get().as_deref(), Some(&first));

        fs::write(fixture.path("textures/b.png"), small_png(2)).unwrap();
        let applied = fixture.change("textures/b.png");
        assert!(applied.textures.contains(&id("textures/b.ktx2")), "{applied:?}");
        let second = applied
            .packed
            .expect("a new packed view")
            .read(&id("textures/b.ktx2"))
            .unwrap();
        assert_ne!(first, second);
        let deadline = Instant::now() + PATIENCE;
        while held.get().as_deref() != Some(&second) {
            assert!(Instant::now() < deadline, "the entry was never replaced");
            std::thread::sleep(Duration::from_millis(5));
            while let Some(completion) = fixture._pool.try_next() {
                let _ = fixture.assets.accept(completion);
            }
            fixture.assets.apply(Duration::ZERO, Duration::from_secs(60));
        }
        assert_eq!(held.state(), AssetState::Ready);
    }

    /// ENG-087: a saved texture source is applied first as its developer preview, `rgba8` with mips, by the change's
    /// `high` check; its full encode with the package's settings then runs as a `low` task and, at the F3 that applies
    /// it, replaces the preview in the packed view and in the asset manager's entry, whose handle, held before the
    /// save, has each version in turn.
    #[test]
    fn eng_087_a_texture_source_shows_its_preview_then_its_full_encode_with_the_handle_kept() {
        let mut fixture = Fixture::new();
        fixture.content.resolver().unwrap();
        fixture.read_packed();
        let asset = id("textures/b.ktx2");
        let mut seen = Vec::new();
        fixture.save("textures/b.png", &png(1));
        fixture.apply_until(&asset, &mut seen, |reload| {
            reload.pending() == 0 && reload.encoding() == 0
        });
        let (_, full) = fixture.compiled("textures/b.png");
        let held = fixture.load("textures/b.ktx2");
        assert_eq!(held.get().as_deref(), Some(&full));

        // The full encode waits behind a blocker, so the preview can be seen alone.
        let blocker = Blocker::submit(&fixture._pool.sender(), TaskClass::Low);
        blocker.started();
        let mut seen = Vec::new();
        fixture.save("textures/b.png", &png(2));
        let (preview, full) = fixture.compiled("textures/b.png");
        fixture.apply_until(&asset, &mut seen, |reload| reload.pending() == 0);
        assert_eq!(fixture.reload.encoding(), 1, "the full encode is out");
        assert_eq!(seen, [BlobHash::digest(&preview)]);
        let texture = cs_formats::texture::read(&preview).unwrap();
        assert_eq!(
            texture.info().payload,
            cs_formats::texture::Payload::Native(cs_formats::texture::PixelFormat::Rgba8)
        );
        assert_eq!(texture.levels().len(), 5, "24 × 20 down to 1 × 1");
        fixture.served(&held, &preview);

        blocker.release();
        fixture.apply_until(&asset, &mut seen, |reload| reload.encoding() == 0);
        assert_eq!(seen, [BlobHash::digest(&preview), BlobHash::digest(&full)]);
        assert_ne!(preview, full);
        let packed = fixture.content.packed().unwrap();
        assert_eq!(packed.read(&asset).unwrap(), full);
        fixture.served(&held, &full);
    }

    /// ENG-087: a texture source saved again before its full encode is applied supersedes it. An encode that ran is
    /// dropped at the F3 after the new save, and one still queued is skipped; neither replaces the newer preview, and
    /// only the latest save's full encode is applied.
    #[test]
    fn eng_087_a_superseded_full_encode_never_replaces_a_newer_preview() {
        let mut fixture = Fixture::new();
        fixture.content.resolver().unwrap();
        let asset = id("textures/b.ktx2");
        let tasks = fixture._pool.sender();
        let mut seen = Vec::new();

        // Save 1: its preview applied, its full encode queued behind blocker A.
        let first = Blocker::submit(&tasks, TaskClass::Low);
        first.started();
        fixture.save("textures/b.png", &png(1));
        let (preview_1, full_1) = fixture.compiled("textures/b.png");
        fixture.apply_until(&asset, &mut seen, |reload| reload.pending() == 0);
        assert_eq!(fixture.reload.encoding(), 1);

        // Save 1's full encode runs and reports before save 2 is polled, but is not applied yet; save 2's check waits
        // behind blocker C, so the first F3 after it has only that report.
        let second = Blocker::submit(&tasks, TaskClass::Low);
        first.release();
        second.started();
        assert_eq!(fixture.reload.encoded.load(Ordering::Relaxed), 1);
        let third = Blocker::submit(&tasks, TaskClass::High);
        third.started();
        fixture.save("textures/b.png", &png(2));
        let (preview_2, _) = fixture.compiled("textures/b.png");
        assert_eq!(fixture.reload.encoding(), 0, "save 1's full encode is superseded");
        let applied = fixture.reload.apply(&fixture.assets, &fixture.content);
        assert!(
            applied.is_empty(),
            "save 1's full encode was applied: {applied:?}"
        );
        assert_eq!(fixture.content.packed().unwrap().read(&asset).unwrap(), preview_1);
        third.release();
        fixture.apply_until(&asset, &mut seen, |reload| reload.pending() == 0);
        assert_eq!(seen, [BlobHash::digest(&preview_1), BlobHash::digest(&preview_2)]);

        // Save 2's full encode is queued behind blocker B when save 3 comes: it is skipped.
        fixture.save("textures/b.png", &png(3));
        let (preview_3, full_3) = fixture.compiled("textures/b.png");
        fixture.apply_until(&asset, &mut seen, |reload| reload.pending() == 0);
        second.release();
        fixture.apply_until(&asset, &mut seen, |reload| reload.encoding() == 0);
        assert_eq!(
            seen,
            [preview_1, preview_2, preview_3, full_3.clone()].map(|bytes| BlobHash::digest(&bytes))
        );
        assert_ne!(full_1, full_3);
        assert_eq!(
            fixture.reload.encoded.load(Ordering::Relaxed),
            2,
            "save 1's and save 3's full encodes ran; save 2's was skipped"
        );
        assert_eq!(fixture.content.packed().unwrap().read(&asset).unwrap(), full_3);
    }

    /// ENG-087, ENG-085: a full encode that fails keeps the preview, in the packed view and the manager's entry, and
    /// logs exactly the invalid-change line naming the file.
    #[test]
    fn eng_087_a_failed_full_encode_keeps_the_preview_and_logs_one_line_naming_the_file() {
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::eng_087_a_failed_full_encode_keeps_the_preview_and_logs_one_line_naming_the_file"
        )) {
            return;
        }
        let mut fixture = Fixture::new();
        fixture.content.resolver().unwrap();
        fixture.read_packed();
        let asset = id("textures/b.ktx2");
        let blocker = Blocker::submit(&fixture._pool.sender(), TaskClass::Low);
        blocker.started();
        let mut seen = Vec::new();
        fixture.save("textures/b.png", &png(1));
        let (preview, _) = fixture.compiled("textures/b.png");
        fixture.apply_until(&asset, &mut seen, |reload| reload.pending() == 0);
        let held = fixture.load("textures/b.ktx2");
        assert_eq!(held.get().as_deref(), Some(&preview));
        // The package's texture settings now name an encoding there is none of: the full encode fails.
        fs::write(
            fixture.path("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n[textures]\n\"textures/*.png\" = { encode = \"none\" }\n",
        )
        .unwrap();
        let lines = logged("hot reload", || {
            blocker.release();
            fixture.apply_until(&asset, &mut seen, |reload| reload.encoding() == 0);
        });
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("ERROR"), "{}", lines[0]);
        assert!(lines[0].contains("textures/b.png"), "{}", lines[0]);
        assert!(lines[0].contains("refused an invalid file"), "{}", lines[0]);
        assert_eq!(seen, [BlobHash::digest(&preview)]);
        assert_eq!(fixture.content.packed().unwrap().read(&asset).unwrap(), preview);
        assert_eq!(held.get().as_deref(), Some(&preview));
    }

    /// ENG-087, Q-1699: with hot reload running, a developer client's start-up builds each texture source of the
    /// folder package as its developer preview, `rgba8` with mips, which the asset manager serves; hot reload then
    /// encodes each in full with the package's settings by `low` tasks, at most [`STARTUP_ENCODES`] out at once, and
    /// the F3 that applies one replaces the preview in the packed view and in the entry held since start-up.
    #[test]
    fn eng_087_a_start_up_preview_is_encoded_in_full_in_the_background_with_the_handle_kept() {
        let mut fixture = Fixture::new();
        let sources = ["textures/b.png", "textures/c.png", "textures/d.png"];
        for (seed, source) in (1..).zip(sources) {
            fs::write(fixture.path(source), png(seed)).unwrap();
        }
        let compiled = sources.map(|source| fixture.compiled(source));
        fixture.content.build_packed(true);
        let packed = fixture.content.packed().expect("built at start-up");
        for (source, (preview, _)) in sources.iter().zip(&compiled) {
            let asset = id(&source.replace(".png", ".ktx2"));
            assert_eq!(&packed.read(&asset).unwrap(), preview, "{source}");
            let texture = cs_formats::texture::read(preview).unwrap();
            assert_eq!(
                texture.info().payload,
                cs_formats::texture::Payload::Native(cs_formats::texture::PixelFormat::Rgba8)
            );
            assert_eq!(texture.levels().len(), 5, "24 × 20 down to 1 × 1");
        }
        let held = fixture.load("textures/b.ktx2");
        assert_eq!(held.get().as_deref(), Some(&compiled[0].0));

        // The full encodes wait behind a blocker: two are out, the third waits to be submitted.
        let blocker = Blocker::submit(&fixture._pool.sender(), TaskClass::Low);
        blocker.started();
        let applied = fixture.reload.apply(&fixture.assets, &fixture.content);
        assert!(applied.is_empty(), "{applied:?}");
        assert_eq!(fixture.reload.upgrading(), STARTUP_ENCODES);
        assert_eq!(fixture.reload.encoding(), 3);
        assert_eq!(fixture.content.take_previewed(), None, "taken once");

        blocker.release();
        let asset = id("textures/b.ktx2");
        let mut seen = Vec::new();
        fixture.apply_until(&asset, &mut seen, |reload| reload.encoding() == 0);
        assert_eq!(fixture.reload.upgrading(), 0);
        assert_eq!(fixture.reload.encoded.load(Ordering::Relaxed), 3);
        let packed = fixture.content.packed().unwrap();
        for (source, (preview, full)) in sources.iter().zip(&compiled) {
            assert_ne!(preview, full, "{source}");
            let asset = id(&source.replace(".png", ".ktx2"));
            assert_eq!(&packed.read(&asset).unwrap(), full, "{source}");
        }
        fixture.served(&held, &compiled[0].1);
    }

    /// ENG-087, Q-1699: a texture source saved before its start-up preview's full encode is applied supersedes that
    /// encode, as a save supersedes a saved file's: one submitted but not started is skipped, and one still waiting to
    /// be submitted is dropped. The file shows the save's preview, then the save's full encode; the start-up encodes
    /// of the files not saved still replace their previews.
    #[test]
    fn eng_087_a_save_supersedes_a_start_up_previews_pending_full_encode() {
        let mut fixture = Fixture::new();
        let sources = ["textures/b.png", "textures/c.png", "textures/d.png"];
        for (seed, source) in (1..).zip(sources) {
            fs::write(fixture.path(source), png(seed)).unwrap();
        }
        fixture.content.build_packed(true);
        let blocker = Blocker::submit(&fixture._pool.sender(), TaskClass::Low);
        blocker.started();
        assert!(fixture.reload.apply(&fixture.assets, &fixture.content).is_empty());
        assert_eq!(fixture.reload.upgrading(), 2, "b and c are out, d waits");

        // b's start-up encode is queued behind the blocker, d's not yet submitted: saves of both supersede them.
        fixture.save("textures/b.png", &png(4));
        fixture.save("textures/d.png", &png(5));
        assert_eq!(fixture.reload.upgrading(), 1, "only c's start-up encode is out");
        let (preview_b, full_b) = fixture.compiled("textures/b.png");
        let (_, full_c) = fixture.compiled("textures/c.png");
        let (_, full_d) = fixture.compiled("textures/d.png");
        let asset = id("textures/b.ktx2");
        let mut seen = Vec::new();
        fixture.apply_until(&asset, &mut seen, |reload| reload.pending() == 0);
        assert!(!seen.is_empty());
        assert!(
            seen.iter().all(|hash| *hash == BlobHash::digest(&preview_b)),
            "{seen:?}"
        );

        blocker.release();
        fixture.apply_until(&asset, &mut seen, |reload| reload.encoding() == 0);
        assert_eq!(seen.first(), Some(&BlobHash::digest(&preview_b)));
        assert_eq!(seen.last(), Some(&BlobHash::digest(&full_b)));
        assert!(
            seen.iter()
                .all(|hash| *hash == BlobHash::digest(&preview_b) || *hash == BlobHash::digest(&full_b)),
            "only the save's preview and full encode were applied: {seen:?}"
        );
        assert_eq!(
            fixture.reload.encoded.load(Ordering::Relaxed),
            3,
            "c's start-up encode and the saves' encodes ran; b's start-up encode was skipped and d's never submitted"
        );
        let packed = fixture.content.packed().unwrap();
        for (asset, full) in [("b", &full_b), ("c", &full_c), ("d", &full_d)] {
            let asset = id(&format!("textures/{asset}.ktx2"));
            assert_eq!(&packed.read(&asset).unwrap(), full, "{asset}");
        }
    }

    /// ENG-086: a strings file's change is for the next draw; a profile or table change logs one line saying that a
    /// restart is needed, and changes nothing now.
    #[test]
    fn eng_086_a_profile_or_table_change_logs_that_a_restart_is_needed() {
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::eng_086_a_profile_or_table_change_logs_that_a_restart_is_needed"
        )) {
            return;
        }
        let mut fixture = Fixture::new();
        for folder in ["profile", "tables", "strings/en"] {
            fs::create_dir_all(fixture.path(folder)).unwrap();
        }
        fs::write(fixture.path("strings/en/ui.toml"), "[ui]\nok = \"OK\"\n").unwrap();
        assert!(fixture.change("strings/en/ui.toml").strings);
        let lines = logged("restart", || {
            fs::write(fixture.path("profile/game.toml"), "[game]\nname = \"x\"\n").unwrap();
            assert!(fixture.change("profile/game.toml").is_empty());
            fs::write(fixture.path("tables/things.toml"), "[[row]]\nid = 1\n").unwrap();
            assert!(fixture.change("tables/things.toml").is_empty());
        });
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(lines[0].contains("profile/game.toml"), "{}", lines[0]);
        assert!(lines[1].contains("things"), "{}", lines[1]);
        for line in &lines {
            assert!(line.contains("a restart is needed"), "{line}");
        }
    }

    /// ENG-086, STR-004: a strings change is for the next draw: once applied, the front end reads its strings again
    /// and a control showing a changed string draws the new text.
    #[test]
    fn eng_086_a_strings_change_shows_at_the_next_draw() {
        use crate::front::social_test::{Fixture as Front, source};

        let mut front = Front::new("", &[], |_| {}).front;
        let id = "hud.chat.line".parse().unwrap();
        assert_eq!(front.controls.string(&id).as_deref(), Some("{name}: {text}"));
        let mut changed = source("");
        changed.insert(cs_formats::layout::registry::ASSET_ID, "");
        changed.insert("strings/en/hud.toml", "\"hud.chat.line\"='{name} says {text}'");
        front.reload_folder_ui(&changed).unwrap();
        assert_eq!(front.controls.string(&id).as_deref(), Some("{name} says {text}"));
        assert_eq!(
            front
                .content
                .strings
                .layout_text("en", "hud.chat.line")
                .as_deref(),
            Some("{name} says {text}")
        );
    }

    /// Waits until a `cs-watch` thread is listed, or none is: a thread names itself once it runs, and the system may
    /// list an ended thread for a moment after its join returns.
    fn watching(listed: bool) {
        let deadline = Instant::now() + PATIENCE;
        while crate::tasks::thread_names().iter().any(|name| name == "cs-watch") != listed {
            assert!(Instant::now() < deadline, "cs-watch listed: {}", !listed);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// ENG-081, ENG-085: outside developer mode, or without folder packages, hot reload does not start: no watch and
    /// no `cs-watch` thread.
    #[test]
    fn eng_085_hot_reload_does_not_start_outside_developer_mode() {
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::eng_085_hot_reload_does_not_start_outside_developer_mode"
        )) {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let pool = TaskPool::start(&PoolConfig::new(2, 1_024, 64).unwrap()).unwrap();
        let roots = vec![folder.path().to_owned()];
        let debounce = Duration::from_millis(250);
        assert!(HotReload::start(false, roots.clone(), debounce, pool.sender()).is_none());
        assert!(HotReload::start(true, Vec::new(), debounce, pool.sender()).is_none());
        assert!(!crate::tasks::thread_names().iter().any(|name| name == "cs-watch"));
        let started = HotReload::start(true, roots, debounce, pool.sender()).expect("developer mode");
        watching(true);
        drop(started);
        watching(false);
    }

    /// ENG-087's frame period: the frames that poll and apply a change come at 60 Hz.
    const FRAME: Duration = Duration::from_micros(16_667);

    /// How long a PNG source's full encode with the default settings (Basis ETC1S, over 20 s for ENG-087's texture on
    /// a development machine) may take in the timing tests.
    const FULL_PATIENCE: Duration = Duration::from_secs(180);

    /// ENG-087's texture: `width` × `height` RGBA8 texels of noise from `seed`, so that two versions differ and a PNG
    /// encoder saves almost nothing, and the saved file is close to its pixels' size.
    fn noise(width: u32, height: u32, seed: u64) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        (0..width * height * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_le_bytes()[3]
            })
            .collect()
    }

    /// How an author saves ENG-087's texture into the folder package.
    #[derive(Debug, Clone, Copy)]
    enum Saved {
        /// The texture format itself: KTX2, RGBA8, one level of 1024 × 1023 texels (4,190,208 bytes of texels, the
        /// file just under 4 MiB). The build validates it and keeps its bytes.
        Ktx2,
        /// A PNG source of 1000 × 1000 texels of noise (about 3.8 MiB), which the build encodes with the package's
        /// default texture settings (Basis ETC1S with mips). Hot reload shows its developer preview (`rgba8` with
        /// mips) first, then that encode.
        Png,
    }

    impl Saved {
        fn file(self) -> &'static str {
            match self {
                Self::Ktx2 => "textures/large.ktx2",
                Self::Png => "textures/large.png",
            }
        }

        /// The size of the texels of the saved texture.
        fn size(self) -> (u32, u32) {
            match self {
                Self::Ktx2 => (1024, 1023),
                Self::Png => (1000, 1000),
            }
        }

        /// The file's bytes for version `seed`.
        fn bytes(self, seed: u64) -> Vec<u8> {
            use cs_formats::texture::{
                ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
                WriteTexture, write,
            };

            let (width, height) = self.size();
            let texels = noise(width, height, seed);
            match self {
                Self::Ktx2 => write(&WriteTexture {
                    info: TextureInfo {
                        width,
                        height,
                        shape: TextureShape::D2,
                        payload: Payload::Native(PixelFormat::Rgba8),
                        color_space: ColorSpace::Srgb,
                        color_primaries: 1,
                        premultiplied_alpha: false,
                        metadata: Metadata::default(),
                    },
                    supercompression: Supercompression::None,
                    levels: &[&texels],
                    global_data: &[],
                })
                .unwrap(),
                Self::Png => {
                    let image = image::RgbaImage::from_raw(width, height, texels).unwrap();
                    let mut png = std::io::Cursor::new(Vec::new());
                    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
                    png.into_inner()
                }
            }
        }

        /// The texture asset the saved file is in the packed view and the asset manager.
        fn asset(self) -> AssetId {
            id("textures/large.ktx2")
        }
    }

    /// The packed view of the folder package as the scenes' texture cache reads it: the client hands the view a hot
    /// reload applied to the scenes' assets (`replace_resolver`) before it asks their cache to reload the texture, so
    /// the reload reads the view current at that F3.
    #[derive(Debug)]
    struct PackedView(Arc<Content>);

    impl cs_engine::assets::manager::AssetSource for PackedView {
        fn resolve(
            &self,
            id: &AssetId,
        ) -> Result<cs_engine::assets::manager::Resolved, cs_engine::assets::manager::Failure> {
            cs_engine::assets::manager::ReleaseSource(self.0.packed().unwrap()).resolve(id)
        }

        fn read_asset(
            &self,
            id: &AssetId,
            max_bytes: u64,
        ) -> Result<Vec<u8>, cs_engine::assets::manager::Failure> {
            cs_engine::assets::manager::ReleaseSource(self.0.packed().unwrap()).read_asset(id, max_bytes)
        }
    }

    /// A texture as ENG-087 serves it: the hash of the bytes its prepare stage read from the packed view, and its top
    /// level's texels ready to upload.
    #[derive(Debug)]
    struct Served {
        read: cs_pack_core::BlobHash,
        top: Vec<u8>,
    }

    /// The CPU half of the texture cache's job for a reloaded texture (cs-render's `process_texture`): the KTX2 read
    /// and its levels prepared for upload at high quality, as a `texture` entry of the asset manager.
    fn served_reader() -> cs_engine::assets::manager::Reader<Served> {
        cs_engine::assets::manager::Reader::new(|_, bytes: Vec<u8>| {
            use cs_formats::texture::{DeviceCaps, Quality, prepare_with_min_side, read};

            let texture = read(&bytes).map_err(|error| error.to_string())?;
            let levels = prepare_with_min_side(&texture, DeviceCaps::default(), Quality::High, 1)
                .map_err(|error| error.to_string())?;
            let charge = levels.iter().map(|level| level.bytes.len() as u64).sum();
            let top = levels.first().ok_or("no level")?.bytes.to_vec();
            Ok(cs_engine::assets::manager::Prepared {
                value: Served {
                    read: cs_pack_core::BlobHash::digest(&bytes),
                    top,
                },
                charge,
            })
        })
    }

    /// The times from the end of a save to each frame that took its change a step further.
    #[derive(Debug)]
    struct Timing {
        /// The frame whose poll had the file settled, debounced on `cs-watch`, and submitted its check.
        settled: Duration,
        /// The frame whose F3 applied the check: the packed view replaced and the texture named for the caches.
        checked: Duration,
        /// The frame whose F3 had the asset manager's entry serve the new texture, read and prepared: for a texture
        /// source, its developer preview.
        served: Duration,
        /// For a texture source, the frame whose F3 had the entry serve its full encode, which replaced the preview.
        full: Option<Duration>,
    }

    impl std::fmt::Display for Timing {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(
                f,
                "served {:?} after the write: settled {:?} (watch and {} ms debounce), checked {:?} later (compile and \
                 validate), served {:?} later (read, prepare and apply)",
                self.served,
                self.settled,
                cs_engine::hot_reload::DEFAULT_DEBOUNCE.as_millis(),
                self.checked - self.settled,
                self.served - self.checked,
            )?;
            if let Some(full) = self.full {
                write!(f, "; the full encode served {full:?} after the write")?;
            }
            Ok(())
        }
    }

    /// ENG-087: a running developer client's hot reload of a saved texture, timed. A folder package holds `saved`'s
    /// first version; the client's hot reload watches it with the real file watch and the default debounce. The
    /// texture is held as an asset manager entry that stands in for the scenes' texture cache, which needs a GPU: it
    /// reads through the packed view as that cache does, is reloaded by a `high` task of the same pool at the F3 that
    /// applies the change, and is prepared for upload by cs-formats as the cache's job prepares it. The second version
    /// is written over the file, and frames run at 60 Hz as the client's do: F3 applies the pool's finished tasks in
    /// the asset manager, then polls the hot reload and applies its checks. The time runs from the end of the write to
    /// the F3 at which the entry, through the handle held before the save, has the new version's texels ready for
    /// upload: what is left is that upload, within the next frame's upload budget, from which the texture is drawn.
    /// For a PNG source that is its developer preview; the frames then run on until the entry has the full encode.
    fn time_a_saved_texture(saved: Saved) -> Timing {
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n",
        )
        .unwrap();
        fs::create_dir(folder.path().join("textures")).unwrap();
        let file = folder.path().join(saved.file());
        let first = saved.bytes(1);
        let second = saved.bytes(2);
        if let Saved::Ktx2 = saved {
            assert!(
                second.len() <= 4 << 20 && second.len() > (4 << 20) - 8_192,
                "{}",
                second.len()
            );
        }
        fs::write(&file, &first).unwrap();
        let content = Content::open(folder.path()).unwrap();
        content.resolver().unwrap();
        let pool = TaskPool::start(&PoolConfig::new(2, 1_024, 64).unwrap()).unwrap();
        let assets = AssetManager::with_config(pool.sender(), AssetConfig::default());
        assets.set_source(Arc::new(PackedView(Arc::clone(&content))));
        let mut reload = HotReload::start(
            true,
            vec![folder.path().to_owned()],
            cs_engine::hot_reload::DEFAULT_DEBOUNCE,
            pool.sender(),
        )
        .expect("developer mode");

        let asset = saved.asset();
        let held = assets.request(
            Request::new(asset.clone(), AssetKind::Texture, TaskClass::High),
            &served_reader(),
        );
        let deadline = Instant::now() + PATIENCE;
        while matches!(held.state(), AssetState::Queued | AssetState::Loading) {
            assert!(Instant::now() < deadline, "the first version never loaded");
            std::thread::sleep(Duration::from_millis(5));
            while let Some(completion) = pool.try_next() {
                let _ = assets.accept(completion);
            }
            assets.apply(Duration::ZERO, Duration::from_secs(60));
        }
        let before = held.get().expect("the first version").read;

        fs::write(&file, &second).unwrap();
        let written = Instant::now();
        let deadline = written + PATIENCE;
        let (mut settled, mut checked) = (None, None);
        let mut frame = written;
        let served = loop {
            // F3: the pool's finished tasks, then the asset manager's apply (the front end's F3), then hot reload's
            // poll and apply (the app's).
            while let Some(completion) = pool.try_next() {
                let _ = assets.accept(completion);
            }
            assets.apply(Duration::ZERO, Duration::from_secs(60));
            if held.get().is_some_and(|value| value.read != before) {
                break written.elapsed();
            }
            assert!(!reload.poll(), "no events were lost");
            if settled.is_none() && reload.pending() > 0 {
                settled = Some(written.elapsed());
            }
            let applied = reload.apply(&assets, &content);
            if applied.textures.contains(&asset) {
                checked = Some(written.elapsed());
            }
            assert!(
                Instant::now() < deadline,
                "{} was not served within {PATIENCE:?}: settled {settled:?}, checked {checked:?}",
                saved.file()
            );
            frame += FRAME;
            std::thread::sleep(frame.saturating_duration_since(Instant::now()));
        };

        // The new data arrived: the entry, through the handle held before the save, has what the packed view holds
        // now; for a KTX2 save, the saved file, and for a PNG source, its preview: either way the new texels.
        let value = held.get().unwrap();
        let packed = content.packed().unwrap();
        assert_eq!(value.read, packed.get(&asset).unwrap().entry().hash);
        let (width, height) = saved.size();
        assert_eq!(value.top, noise(width, height, 2));
        let full = match saved {
            Saved::Ktx2 => {
                assert_eq!(packed.read(&asset).unwrap(), second);
                assert_eq!(reload.encoding(), 0);
                None
            }
            Saved::Png => {
                assert_eq!(reload.encoding(), 1, "the full encode is out");
                let preview = value.read;
                let deadline = written + FULL_PATIENCE;
                let full = loop {
                    while let Some(completion) = pool.try_next() {
                        let _ = assets.accept(completion);
                    }
                    assets.apply(Duration::ZERO, Duration::from_secs(60));
                    if held.get().is_some_and(|value| value.read != preview) {
                        break written.elapsed();
                    }
                    assert!(!reload.poll(), "no events were lost");
                    reload.apply(&assets, &content);
                    assert!(
                        Instant::now() < deadline,
                        "the full encode was not served within {FULL_PATIENCE:?}"
                    );
                    frame += FRAME;
                    std::thread::sleep(frame.saturating_duration_since(Instant::now()));
                };
                let packed = content.packed().unwrap();
                assert_eq!(held.get().unwrap().read, packed.get(&asset).unwrap().entry().hash);
                assert_eq!(reload.encoding(), 0);
                let texture = packed.read(&asset).unwrap();
                assert_ne!(
                    cs_formats::texture::read(&texture).unwrap().info().payload,
                    cs_formats::texture::Payload::Native(cs_formats::texture::PixelFormat::Rgba8),
                    "the package's encode replaced the preview"
                );
                Some(full)
            }
        };
        Timing {
            settled: settled.expect("settled"),
            checked: checked.expect("checked"),
            served,
            full,
        }
    }

    /// ENG-087 under any load: a texture saved as KTX2, just under 4 MiB, over the one a running developer client
    /// holds is served by the asset manager, read and prepared from the new file, through the handle held before.
    /// The time is logged; the bound asserted here is 10 s, for a machine under heavy load. The spec's 1 s on the
    /// reference hardware is [`t_eng_13_a_saved_4_mib_ktx2_texture_appears_within_1_s`].
    #[test]
    fn eng_087_a_saved_4_mib_texture_is_served_and_timed() {
        let timing = time_a_saved_texture(Saved::Ktx2);
        println!("ENG-087 (provisional: this machine, not the reference hardware): Ktx2 {timing}");
        assert!(timing.served < Duration::from_secs(10), "{timing}");
    }

    /// ENG-087, Q-1699, timed: a developer client's start-up with hot reload running builds a folder package holding
    /// one 1024 × 1024 PNG source of noise (about 4 MiB) with the texture as its developer preview, `rgba8` with all
    /// 11 mips, instead of the package's default encode (Basis ETC1S, the slow part of the start-up build before).
    /// The build's time is logged; the bound asserted here is 10 s, for a debug build on a machine under heavy load.
    #[test]
    fn eng_087_start_up_with_a_1024_png_source_builds_its_preview_and_is_timed() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n",
        )
        .unwrap();
        fs::create_dir(folder.path().join("textures")).unwrap();
        let image = image::RgbaImage::from_raw(1024, 1024, noise(1024, 1024, 1)).unwrap();
        image.save(folder.path().join("textures/large.png")).unwrap();
        let content = Content::open(folder.path()).unwrap();

        let started = Instant::now();
        content.build_packed(true);
        let built = started.elapsed();
        println!("Q-1699 (provisional: this machine, not the reference hardware): start-up build {built:?}");

        let packed = content.packed().expect("built at start-up");
        let texture = packed.read(&id("textures/large.ktx2")).unwrap();
        let texture = cs_formats::texture::read(&texture).unwrap();
        assert_eq!(
            texture.info().payload,
            cs_formats::texture::Payload::Native(cs_formats::texture::PixelFormat::Rgba8)
        );
        assert_eq!(texture.levels().len(), 11, "1024 × 1024 down to 1 × 1");
        let (_, previewed) = content.take_previewed().expect("previewed");
        assert_eq!(previewed, [id("textures/large.png")]);
        assert!(built < Duration::from_secs(10), "start-up build took {built:?}");
    }

    /// T-ENG-13's budget for `saved` on the reference hardware (TST-020): it appears within 1 s.
    fn within_one_second(saved: Saved) {
        let timing = time_a_saved_texture(saved);
        println!("T-ENG-13: {saved:?} {timing}, budget 1 s");
        assert!(
            timing.served < Duration::from_secs(1),
            "reference-hardware budget exceeded: {saved:?} {timing}"
        );
    }

    /// T-ENG-13, ENG-087 on the reference hardware (TST-020): a texture saved as KTX2, just under 4 MiB, appears
    /// within 1 s. Run in a release build:
    ///
    /// ```text
    /// cargo test --release -p cs-client --features dev --lib \
    ///     hot_reload::tests::t_eng_13_a_saved_4_mib_ktx2_texture_appears_within_1_s -- --ignored --exact --nocapture
    /// ```
    #[test]
    #[ignore = "T-ENG-13 budget: reference hardware"]
    fn t_eng_13_a_saved_4_mib_ktx2_texture_appears_within_1_s() {
        within_one_second(Saved::Ktx2);
    }

    /// T-ENG-13, ENG-087 on the reference hardware (TST-020): a PNG source of about 3.8 MiB appears within 1 s as its
    /// developer preview (`rgba8` with mips); the build's encode with the default texture settings (Basis ETC1S) then
    /// replaces it, its time logged. Run as the KTX2 test is, with this test's name.
    #[test]
    #[ignore = "T-ENG-13 budget: reference hardware"]
    fn t_eng_13_a_saved_4_mib_png_source_appears_within_1_s() {
        within_one_second(Saved::Png);
    }
}
