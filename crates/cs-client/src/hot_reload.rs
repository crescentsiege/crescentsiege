//! Hot reload of folder packages in a developer build in developer mode (ENG-085, ENG-086).
//!
//! [`HotReload::start`] watches every folder package recursively (cs-pack's [`FileWatch`], whose backend hands raw
//! events to the `cs-watch` thread) and debounces them per file by `dev.reload_debounce_ms`
//! ([`cs_engine::hot_reload`]). Outside developer mode, or without folder packages, nothing starts.
//!
//! Each frame, [`HotReload::poll`] takes the settled files without waiting and has each read, compiled and validated
//! alone by a `high` pool task ([`compile_file`]: the build's own steps for that file). At F3, [`HotReload::apply`]
//! applies the results that have come back, in the order they came:
//! - an invalid file keeps the old data and logs one error line naming the file and the key or field at fault;
//! - a valid file replaces its asset in the packed view of the folder package that the 3D scenes read (when one has
//!   been loaded), and the asset manager reloads its entries of the ID: those it prepared (sounds and streams) are
//!   prepared again by a `high` task and replaced at an F3 with their handles kept, so the next play has the new data;
//!   textures are left to their caches, which the host asks to reload ([`Applied::textures`]);
//! - a deleted file's ID is removed: its entries stay for their holders, and a later request fails with `missing`;
//!   an added file's ID is added (its kind by PKG-082), and a request finds it.
//!
//! What the rest of a change does is the host's ([`Applied`]), by ENG-086's table ([`takes_effect`]).

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc,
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
use cs_pack::dev::{CompiledFile, FileWatch, RawChange, compile_file, file_kind};
use cs_pack_core::{AssetId, AssetKind, Limits, Resolver};

use crate::capture::Content;

/// The owner of the validation tasks (ENG-043).
pub const OWNER: Owner = Owner("hot-reload");

/// A changed file, read, compiled and validated by its task.
#[derive(Debug)]
enum Checked {
    Valid(Box<CompiledFile>),
    Invalid(String),
    /// The file is gone: the asset it was, with its kind by PKG-082 when a rule gives one.
    Removed(Option<(AssetId, AssetKind)>),
}

/// A task's result, for the frame thread.
#[derive(Debug)]
struct Report {
    file: PathBuf,
    source: AssetId,
    /// The change's number for its file: only the latest change of a file is applied.
    serial: u64,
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
    serials: HashMap<AssetId, u64>,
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
    /// validates it alone (ENG-085). Returns whether the watch lost events, for a whole reload.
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
        let reports = self.reports.0.clone();
        let limits = self.limits;
        let description = format!("hot reload {source}");
        let task_file = file.clone();
        let task_source = source.clone();
        let stage = Stage::read(0, move || {
            let checked = if task_file.is_file() {
                match compile_file(&root, &task_source, &limits) {
                    Ok(compiled) => Checked::Valid(Box::new(compiled)),
                    Err(error) => Checked::Invalid(error.to_string()),
                }
            } else {
                Checked::Removed(file_kind(&root, &task_source, &limits))
            };
            let _ = reports.send(Report {
                file: task_file,
                source: task_source,
                serial,
                checked,
            });
            Next::done(())
        });
        let task = Task::new(OWNER, TaskClass::High, description, stage).detached();
        if let Err(error) = self.tasks.submit(task) {
            tracing::warn!(file = %file.display(), %error, "could not check a changed developer file");
        }
    }

    /// Changed files whose checks have not been applied yet.
    pub fn pending(&self) -> usize {
        self.serials.len()
    }

    /// F3 (ENG-048, ENG-085): applies the checked files that have come back, in the order they came, through the
    /// asset manager and `content`'s packed view, and says what the host does for the rest (ENG-086).
    pub fn apply(&mut self, assets: &AssetManager, content: &Content) -> Applied {
        let mut applied = Applied::default();
        while let Ok(report) = self.reports.1.try_recv() {
            if self.serials.get(&report.source) != Some(&report.serial) {
                continue;
            }
            self.serials.remove(&report.source);
            match report.checked {
                Checked::Invalid(error) => tracing::error!(
                    file = %report.file.display(),
                    %error,
                    "hot reload refused an invalid file; the old data stays"
                ),
                Checked::Valid(compiled) => Self::apply_valid(*compiled, assets, content, &mut applied),
                Checked::Removed(asset) => {
                    Self::apply_removed(&report.source, asset, assets, content, &mut applied)
                }
            }
        }
        applied
    }

    fn apply_valid(compiled: CompiledFile, assets: &AssetManager, content: &Content, applied: &mut Applied) {
        let CompiledFile { source, entry, bytes } = compiled;
        let (id, kind) = (entry.id.clone(), entry.kind);
        let added = content.packed().is_some_and(|packed| packed.get(&id).is_none());
        let has_bytes = bytes.is_some();
        if let Some(bytes) = bytes
            && let Some(packed) = content.update_packed(|packed| {
                match packed.with_asset(entry, bytes, &supported_formats())? {
                    Ok(view) => Some(view),
                    Err(error) => {
                        tracing::error!(asset = %id, %error, "hot reload could not add the asset to the packed view");
                        None
                    }
                }
            })
        {
            applied.packed = Some(packed);
        }
        for asset in [&source, &id].into_iter().collect::<BTreeSet<_>>() {
            assets.reload(asset);
        }
        if added {
            tracing::info!(asset = %id, %kind, "added developer asset");
        } else {
            tracing::info!(asset = %id, %kind, "reloaded developer asset");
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
}
