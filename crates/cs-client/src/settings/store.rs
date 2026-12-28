//! Effective settings and scope management (SET-002 to SET-004, SET-027, SET-033 to SET-039).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use cs_engine::tasks::{CompletionSource, Owner, PoolConfig, Serial, TaskClass, TaskPool, TaskSender};
use cs_formats::strings::language_key;
use cs_platform::clock::{ManualClock, TimeSource, monotonic_now};
use cs_profile::engine::controls::Chord;
use cs_profile::settings_schema::{self, Applies, Availability, Schema, Scope, Setting};
use cs_profile::{Origin, Profile};
use toml::{Table, Value};

use super::files::{self, SettingsFile};
use super::flags::SettingFlags;

#[path = "display.rs"]
pub mod display;

const DEBOUNCE: Duration = Duration::from_secs(1);
const QUIT_WAIT: Duration = Duration::from_secs(2);
/// The owner of settings I/O tasks (ENG-043); saves are `normal` work (ENG-044).
const OWNER: Owner = Owner("settings");
/// Workers of the pool a store starts for itself when its host has none (tests and tools; the client attaches its
/// own pool, ENG-130).
const OWN_WORKERS: u8 = 2;
const BINDINGS: &str = "input.bindings";
const DISPLAY: &[&str] = &[
    "video.window_mode",
    "video.resolution",
    "video.monitor",
    "video.refresh_rate",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Schema,
    Profile,
    File,
    Flag,
    Locked,
    Session,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Schema => "schema",
            Self::Profile => "profile",
            Self::File => "file",
            Self::Flag => "flag",
            Self::Locked => "profile (locked)",
            Self::Session => "session",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Effective {
    pub value: Value,
    pub source: Source,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    FileReset(PathBuf),
    SaveFailed,
}

impl Notice {
    pub fn role(&self) -> &'static str {
        match self {
            Self::FileReset(_) => "settings.file_reset",
            Self::SaveFailed => "settings.save_failed",
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ChangeError {
    #[error("unknown setting {0}")]
    Unknown(String),
    #[error("{0} is unavailable until its scope is loaded")]
    Unavailable(String),
    #[error("{0} is locked by the profile")]
    Locked(String),
    #[error("invalid value for {0}")]
    Invalid(String),
    #[error("the settings worker has stopped")]
    Stopped,
}

/// Optional restrictions supplied when the release, window or GPU becomes known.
/// A missing list leaves the statically validated value alone.
#[derive(Debug, Clone, Default)]
pub struct RuntimeLimits {
    pub exclusive_fullscreen: Option<bool>,
    pub resolutions: Option<Vec<[u16; 2]>>,
    pub monitors: Option<Vec<String>>,
    pub refresh_rates: Option<Vec<u16>>,
    pub msaa: Option<Vec<String>>,
    pub languages: Option<Vec<String>>,
    pub cursor_layout: Option<bool>,
    pub developer: bool,
}

impl RuntimeLimits {
    fn adjust(&self, availability: Availability, value: &Value) -> Option<Value> {
        let text = value.as_str().unwrap_or_default();
        let replacement = |text: &str| Some(Value::String(text.to_owned()));
        match availability {
            Availability::Language => self.languages.as_ref().and_then(|languages| {
                (!text.is_empty() && !languages.iter().any(|tag| tag.eq_ignore_ascii_case(text)))
                    .then(|| Value::String(String::new()))
            }),
            Availability::WindowMode if text == "fullscreen" && self.exclusive_fullscreen == Some(false) => {
                replacement("borderless")
            }
            Availability::Monitor
                if !text.is_empty()
                    && self
                        .monitors
                        .as_ref()
                        .is_some_and(|list| !list.iter().any(|name| name == text)) =>
            {
                replacement("")
            }
            Availability::Msaa
                if text != "off"
                    && self
                        .msaa
                        .as_ref()
                        .is_some_and(|list| !list.iter().any(|mode| mode == text)) =>
            {
                replacement("off")
            }
            Availability::CursorLayout if text == "image" && self.cursor_layout == Some(false) => {
                replacement("system")
            }
            Availability::DeveloperFull if text == "full" && !self.developer => replacement("basic"),
            Availability::RefreshRate => {
                let rate = u16::try_from(value.as_integer()?).ok()?;
                (rate != 0
                    && self
                        .refresh_rates
                        .as_ref()
                        .is_some_and(|list| !list.contains(&rate)))
                .then_some(Value::Integer(0))
            }
            Availability::Resolution => {
                let [w, h] = value.as_array()?.as_slice() else {
                    return None;
                };
                let size = [
                    u16::try_from(w.as_integer()?).ok()?,
                    u16::try_from(h.as_integer()?).ok()?,
                ];
                let area = |[w, h]: [u16; 2]| u32::from(w) * u32::from(h);
                let list = self.resolutions.as_ref()?;
                if list.contains(&size) {
                    return None;
                }
                let [w, h] = *list
                    .iter()
                    .min_by_key(|&&mode| (area(mode).abs_diff(area(size)), area(mode), mode))?;
                Some(Value::Array(vec![
                    Value::Integer(w.into()),
                    Value::Integer(h.into()),
                ]))
            }
            _ => None,
        }
    }
}

#[derive(Debug)]
struct ScopeFile {
    path: PathBuf,
    request: u64,
    data: Option<SettingsFile>,
}

/// Owns active scope data on the client thread. File I/O after startup runs as queued jobs on the shared worker
/// pool, one at a time and in order (ENG-041, ENG-042).
#[derive(Debug)]
pub struct SettingsStore {
    root: PathBuf,
    memory: bool,
    realm: ScopeFile,
    account: Option<(u64, ScopeFile)>,
    character: Option<((u16, u64), ScopeFile)>,
    sequence: u64,
    schema: Arc<Schema>,
    profile_defaults: BTreeSet<String>,
    locked: BTreeMap<String, Value>,
    flags: BTreeMap<String, Value>,
    session: BTreeMap<String, Value>,
    values: BTreeMap<String, Effective>,
    frame_values: BTreeMap<String, Effective>,
    frame_dirty: bool,
    revision: u64,
    restart_values: BTreeMap<String, Value>,
    limits: RuntimeLimits,
    display_override: Option<display::DisplayValues>,
    display_catalog: Option<display::Catalog>,
    notices: Vec<Notice>,
    resets_reported: BTreeSet<PathBuf>,
    warnings: BTreeSet<(String, &'static str)>,
    save_failed: bool,
    profile_installed: bool,
    rebinding: bool,
    clock: Option<ManualClock>,
    /// Debounce deadlines of queued saves, earliest first; [`Self::poll`] runs the saves that are due.
    dues: VecDeque<Duration>,
    jobs: Option<Serial<Worker>>,
    results: mpsc::Receiver<WorkerEvent>,
    /// The pool a store started for itself because its host has none; dropped last.
    own_pool: Option<TaskPool>,
}

impl SettingsStore {
    /// Reads the realm's file synchronously, before creating the window (SET-033). Later I/O runs on a small pool
    /// of the store's own, for hosts that start none; [`Self::attach_tasks`] moves it to the host's pool.
    pub fn open(root: impl Into<PathBuf>, defaults: &Profile, developer: bool) -> io::Result<Self> {
        Self::open_worker(root.into(), defaults, developer, WorkerOptions::default())
    }

    /// As [`Self::open`], for the client: its I/O waits until [`Self::attach_tasks`] names the pool that the client
    /// starts after the window (ENG-130). A store whose pool never starts does its remaining I/O when it quits.
    pub(crate) fn open_for_pool(root: impl Into<PathBuf>, defaults: &Profile, developer: bool) -> Self {
        Self::open_jobs(root.into(), defaults, developer, WorkerOptions::default())
    }

    /// Opens a store whose debounce timer runs when a test advances the clock
    /// and calls `wait_for_worker`.
    #[doc(hidden)]
    pub fn open_with_clock(
        root: impl Into<PathBuf>,
        defaults: &Profile,
        developer: bool,
        clock: ManualClock,
    ) -> io::Result<Self> {
        Self::open_worker(
            root.into(),
            defaults,
            developer,
            WorkerOptions {
                clock: Some(clock),
                ..WorkerOptions::default()
            },
        )
    }

    /// Opens a store that can pause a save before replacing the settings file.
    #[doc(hidden)]
    pub fn open_with_staged_hook(
        root: impl Into<PathBuf>,
        defaults: &Profile,
        developer: bool,
        staged: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Self::open_worker(
            root.into(),
            defaults,
            developer,
            WorkerOptions {
                staged: Some(Box::new(staged)),
                ..WorkerOptions::default()
            },
        )
    }

    fn open_worker(
        root: PathBuf,
        defaults: &Profile,
        developer: bool,
        options: WorkerOptions,
    ) -> io::Result<Self> {
        let config = PoolConfig::new(
            OWN_WORKERS,
            PoolConfig::default().task_queue_max(),
            PoolConfig::default().inflight_mib(),
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        let pool = TaskPool::start(&config)?;
        let mut store = Self::open_jobs(root, defaults, developer, options);
        store.attach_tasks(&pool.sender());
        store.own_pool = Some(pool);
        Ok(store)
    }

    fn open_jobs(root: PathBuf, defaults: &Profile, developer: bool, options: WorkerOptions) -> Self {
        let path = root.join("settings.toml");
        let (file, reset) = files::read(&path);
        let (events, results) = mpsc::channel();
        let clock = options.clock.clone();
        let jobs = Serial::new(
            OWNER,
            TaskClass::Normal,
            "settings I/O",
            Worker {
                events,
                pending: BTreeMap::new(),
                options,
            },
        );
        let mut store = Self::new(root, defaults, developer, file, Some(jobs), results);
        store.clock = clock;
        store.file_reset(reset, path);
        store
    }

    /// Runs the store's file I/O on `tasks`' pool from now on (ENG-042, ENG-130), including I/O queued before.
    pub fn attach_tasks(&mut self, tasks: &TaskSender) {
        if let Some(jobs) = &self.jobs {
            jobs.attach(tasks.clone());
        }
    }

    /// The pool the store's I/O runs on, once it has one; the display recovery marker shares it.
    pub(crate) fn task_sender(&self) -> Option<TaskSender> {
        self.jobs.as_ref().and_then(Serial::sender)
    }

    /// An isolated store for hosts that do not read or write player files.
    pub fn in_memory(profile: &Profile, developer: bool) -> Self {
        let mut store = Self::new(
            PathBuf::new(),
            profile,
            developer,
            SettingsFile::default(),
            None,
            mpsc::channel().1,
        );
        store.install_profile(profile);
        store.poll();
        store
    }

    fn new(
        root: PathBuf,
        defaults: &Profile,
        developer: bool,
        file: SettingsFile,
        jobs: Option<Serial<Worker>>,
        results: mpsc::Receiver<WorkerEvent>,
    ) -> Self {
        let mut store = Self {
            realm: ScopeFile {
                path: root.join("settings.toml"),
                request: 0,
                data: Some(file),
            },
            root,
            memory: jobs.is_none(),
            account: None,
            character: None,
            sequence: 0,
            schema: Arc::new(settings_schema::schema(defaults)),
            profile_defaults: BTreeSet::new(),
            locked: BTreeMap::new(),
            flags: BTreeMap::new(),
            session: BTreeMap::new(),
            values: BTreeMap::new(),
            frame_values: BTreeMap::new(),
            frame_dirty: false,
            revision: 0,
            restart_values: BTreeMap::new(),
            limits: RuntimeLimits {
                developer,
                ..RuntimeLimits::default()
            },
            display_override: None,
            display_catalog: None,
            notices: Vec::new(),
            resets_reported: BTreeSet::new(),
            warnings: BTreeSet::new(),
            save_failed: false,
            profile_installed: false,
            rebinding: defaults.bool("controls.rebinding").unwrap_or(true),
            clock: None,
            dues: VecDeque::new(),
            jobs,
            results,
            own_pool: None,
        };
        // Validation happens with the selected profile and flags. At window creation, the
        // engine schema is the only authority available for the initial display values.
        store.refresh(false);
        store.capture_startup_values();
        store
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Effective committed values, including their origins. Restart settings show the pending choice.
    pub fn effective(&self, key: &str) -> Option<&Effective> {
        self.values.get(key)
    }

    /// Values in use by the client after the last frame boundary. Restart settings retain the
    /// value selected at startup.
    pub fn applied(&self, key: &str) -> Option<&Value> {
        if self.schema.get(key)?.applies == Applies::Restart {
            self.restart_values.get(key)
        } else {
            self.frame_values.get(key).map(|entry| &entry.value)
        }
    }

    /// Installs the validated release profile. Return display changes to apply once without
    /// confirmation or save on arrival of the first profile (SET-039).
    pub fn install_profile(&mut self, profile: &Profile) -> BTreeMap<String, Value> {
        let old_display = self.display_values();
        self.limits.cursor_layout = Some(cs_profile::engine::ui::has_cursor_layout(profile));
        let settings = profile.settings();
        let schema = settings.map_or_else(
            || settings_schema::schema(profile),
            |settings| settings.schema.clone(),
        );
        self.profile_defaults = schema
            .iter()
            .filter_map(|(key, row)| {
                let explicit = settings
                    .and_then(|settings| settings.document.get("defaults"))
                    .and_then(Value::as_table)
                    .is_some_and(|table| table.contains_key(key) || nested_value(table, key).is_some());
                let inherited = row
                    .default_from
                    .is_some_and(|entry| !matches!(profile.origin(entry), None | Some(Origin::Default)));
                (explicit
                    || inherited
                    || key.starts_with("custom.")
                    || (key == BINDINGS && profile.front_data().bindings.is_some()))
                .then(|| key.clone())
            })
            .collect();
        self.locked = settings.map_or_else(BTreeMap::new, |settings| settings.locked.clone());
        self.schema = Arc::new(schema);
        self.rebinding = profile.bool("controls.rebinding").unwrap_or(true);
        self.refresh(true);

        if std::mem::replace(&mut self.profile_installed, true) {
            return BTreeMap::new();
        }
        self.capture_startup_values();
        self.display_values()
            .into_iter()
            .filter(|(key, value)| {
                self.realm.data.as_ref().and_then(|file| file.get(key)).is_none()
                    && old_display.get(key) != Some(value)
            })
            .collect()
    }

    /// Flags are validated against the effective schema, which may include custom settings.
    pub fn set_flags(&mut self, flags: &SettingFlags) -> Result<(), super::flags::FlagError> {
        self.flags = flags.validate(&self.schema)?;
        self.refresh(true);
        self.capture_startup_values();
        Ok(())
    }

    pub(crate) fn stage_flags(
        &mut self,
        flags: &SettingFlags,
        profile: &Profile,
    ) -> Result<(), super::flags::FlagError> {
        self.flags = if let Some(settings) = profile.settings() {
            flags.validate(&settings.schema)?
        } else {
            flags.validate(&settings_schema::schema(profile))?
        };
        self.refresh(false);
        self.capture_startup_values();
        Ok(())
    }

    pub fn set_runtime_limits(&mut self, limits: RuntimeLimits) {
        self.limits = limits;
        self.refresh(self.profile_installed);
        if !self.profile_installed {
            self.capture_startup_values();
        }
    }

    /// Where display confirmation keeps its recovery marker (SET-030, SET-060).
    pub fn display_pending_path(&self) -> PathBuf {
        self.root.join("display.pending")
    }

    pub fn display_values(&self) -> BTreeMap<String, Value> {
        DISPLAY
            .iter()
            .filter_map(|&key| {
                self.effective(key)
                    .map(|entry| (key.to_owned(), entry.value.clone()))
            })
            .collect()
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn is_locked(&self, key: &str) -> bool {
        self.locked.contains_key(key)
    }

    pub(super) fn runtime_limits(&self) -> &RuntimeLimits {
        &self.limits
    }

    pub(super) fn offered(&self, key: &str, value: &Value) -> bool {
        self.schema.get(key).is_some_and(|setting| {
            setting.ty.accepts(value) && self.limits.adjust(setting.availability, value).is_none()
        })
    }

    pub fn can_change(&self, key: &str) -> bool {
        self.change_definition(key).is_ok()
    }

    fn change_definition(&self, key: &str) -> Result<&Setting, ChangeError> {
        let definition = self
            .schema
            .get(key)
            .ok_or_else(|| ChangeError::Unknown(key.into()))?;
        if self.locked.contains_key(key) || (key == BINDINGS && !self.rebinding) {
            return Err(ChangeError::Locked(key.into()));
        }
        if definition.scope != Scope::Session && self.file(definition.scope).is_none() {
            return Err(ChangeError::Unavailable(key.into()));
        }
        Ok(definition)
    }

    /// Commits a player or remembered-state change. Callers commit display values after
    /// confirmation, and apply the returned effect at their next frame boundary.
    pub fn commit(&mut self, key: &str, value: Value) -> Result<Applies, ChangeError> {
        self.change(key, Some(value))
    }

    /// Removes the player's committed value so future profile defaults can reach it (SET-035).
    pub fn reset(&mut self, key: &str) -> Result<Applies, ChangeError> {
        self.change(key, None)
    }

    fn change(&mut self, key: &str, value: Option<Value>) -> Result<Applies, ChangeError> {
        let definition = self.change_definition(key)?;
        let (scope, applies, availability) = (definition.scope, definition.applies, definition.availability);
        let value = value
            .map(|value| {
                let (value, _) = files::normalize(&definition.ty, &value)
                    .ok_or_else(|| ChangeError::Invalid(key.into()))?;
                let adjustment = self.limits.adjust(availability, &value);
                Ok(adjustment.unwrap_or(value))
            })
            .transpose()?;

        if scope == Scope::Session {
            if let Some(value) = value {
                self.session.insert(key.into(), value);
            } else {
                self.session.remove(key);
            }
        } else {
            let active = self
                .scope_file(scope)
                .ok_or_else(|| ChangeError::Unavailable(key.into()))?;
            let mut file = active
                .data
                .clone()
                .ok_or_else(|| ChangeError::Unavailable(key.into()))?;
            let value = if key == BINDINGS {
                self.binding_delta(&file, value.as_ref())
            } else {
                value
            };
            file.set(key, value);
            let due = settings_now(self.clock.as_ref()).saturating_add(DEBOUNCE);
            self.send(Command::Save {
                path: active.path.clone(),
                file: file.clone(),
                schema: Arc::clone(&self.schema),
                due,
            })?;
            if self.clock.is_none() && !self.memory {
                self.dues.push_back(due);
            }
            if let Some(active) = self.scope_file_mut(scope) {
                active.data = Some(file);
            }
        }

        self.flags.remove(key);
        self.refresh(true);
        Ok(applies)
    }

    /// Pass the ID from the stub's `LoginOk` here (SET-002, SET-033).
    pub fn login_ok(&mut self, account_id: u64) -> Result<(), ChangeError> {
        if self.account.as_ref().is_some_and(|(id, _)| *id == account_id) {
            return Ok(());
        }
        if self.account.is_some() {
            self.flush()?;
        }
        let path = self
            .root
            .join("accounts")
            .join(account_id.to_string())
            .join("account.toml");
        let file = self.enqueue_read(path)?;
        self.account = Some((account_id, file));
        self.character = None;
        self.refresh(true);
        Ok(())
    }

    /// Pass the selected stub world and character ID before world entry. While loading, the
    /// settings have their defaults and cannot be edited. `poll` receives the completed read.
    pub fn select_character(&mut self, world: u16, id: u64) -> Result<(), ChangeError> {
        if self
            .character
            .as_ref()
            .is_some_and(|(ids, _)| *ids == (world, id))
        {
            return Ok(());
        }
        let dir = self.account_dir()?;
        if self.character.is_some() {
            self.flush()?;
        }
        let file = self.enqueue_read(dir.join(files::character_filename(world, id)))?;
        self.character = Some(((world, id), file));
        self.refresh(true);
        Ok(())
    }

    pub fn account_ready(&self) -> bool {
        self.file(Scope::Account).is_some()
    }

    pub fn character_ready(&self) -> bool {
        self.file(Scope::Character).is_some()
    }

    /// Pass IDs from the stub's authoritative `CharacterList` for its current world.
    pub fn character_list(
        &mut self,
        world: u16,
        ids: impl IntoIterator<Item = u64>,
    ) -> Result<(), ChangeError> {
        let dir = self.account_dir()?;
        let ids: BTreeSet<_> = ids.into_iter().collect();
        let selected_removed = self
            .character
            .as_ref()
            .is_some_and(|((w, id), _)| *w == world && !ids.contains(id));
        self.send(Command::Prune { dir, world, ids })?;
        if selected_removed {
            self.character = None;
            self.refresh(true);
        }
        Ok(())
    }

    pub fn return_to_character_select(&mut self) -> Result<(), ChangeError> {
        self.flush()?;
        self.character = None;
        self.refresh(true);
        Ok(())
    }

    pub fn world_disconnected(&mut self) -> Result<(), ChangeError> {
        self.return_to_character_select()
    }

    pub fn logout(&mut self) -> Result<(), ChangeError> {
        self.return_to_character_select()?;
        self.account = None;
        self.refresh(true);
        Ok(())
    }

    /// Queues an immediate write of all dirty files. Does not wait on the caller's thread.
    pub fn flush(&self) -> Result<(), ChangeError> {
        self.send(Command::Flush)
    }

    /// Requests a final save and waits for at most two seconds (ENG-131).
    pub fn quit(&mut self) -> bool {
        self.quit_with(|ack| ack.recv_timeout(QUIT_WAIT) == Ok(true))
    }

    /// Runs the final save and waits for its result in tests that verify persistence.
    #[doc(hidden)]
    pub fn quit_and_wait(&mut self) -> bool {
        self.quit_with(|ack| ack.recv() == Ok(true))
    }

    fn quit_with(&mut self, wait: impl FnOnce(mpsc::Receiver<bool>) -> bool) -> bool {
        let Some(jobs) = self.jobs.take() else {
            return self.memory;
        };
        let (done, ack) = mpsc::channel();
        jobs.push(|worker: &mut Worker| worker.handle(Command::Quit(Some(done))));
        // A store whose pool never started saves here, on the quitting thread.
        let saved = if jobs.run_unattached() {
            ack.try_recv() == Ok(true)
        } else {
            wait(ack)
        };
        self.dues.clear();
        self.poll();
        saved
    }

    /// Waits for queued commands and applies their results. A manual clock also
    /// runs any debounce deadline reached by the time of this call.
    #[doc(hidden)]
    pub fn wait_for_worker(&mut self) -> Result<(), ChangeError> {
        if let Some(jobs) = &self.jobs {
            let (done, ack) = mpsc::channel();
            let now = self.clock.as_ref().map(TimeSource::elapsed);
            self.send(Command::Synchronize { now, done })?;
            jobs.run_unattached();
            ack.recv().map_err(|_| ChangeError::Stopped)?;
        }
        self.poll();
        Ok(())
    }

    /// Consumes worker completions without blocking, and queues the saves whose debounce has run out. Call before
    /// each frame.
    pub fn poll(&mut self) {
        // A store with a pool of its own (no host pool) empties that pool's completion queue here, as a host's F3
        // would; a full queue would hold its workers (ENG-047). Results come back through `results`; a completion
        // only carries a failure.
        if let Some(pool) = &self.own_pool {
            while let Some(completion) = pool.try_next() {
                if let Some(failure) = completion.failure() {
                    tracing::warn!(task = completion.description(), %failure, "settings task failed");
                }
            }
        }
        if self.dues.front().is_some() {
            let now = monotonic_now();
            if self.dues.front().is_some_and(|due| *due <= now) {
                while self.dues.front().is_some_and(|due| *due <= now) {
                    self.dues.pop_front();
                }
                let _ = self.send(Command::Due(now));
            }
        }
        let mut refresh = false;
        while let Ok(event) = self.results.try_recv() {
            match event {
                WorkerEvent::Read { scope, reset } => {
                    self.file_reset(reset, scope.path.clone());
                    let active = self
                        .account
                        .iter_mut()
                        .map(|(_, file)| file)
                        .chain(self.character.iter_mut().map(|(_, file)| file))
                        .find(|file| file.request == scope.request);
                    if let Some(active) = active {
                        active.data = scope.data;
                        refresh = true;
                    }
                }
                WorkerEvent::SaveFailed if !self.save_failed => {
                    self.save_failed = true;
                    self.notices.push(Notice::SaveFailed);
                }
                WorkerEvent::SaveFailed => {}
            }
        }
        if refresh {
            self.refresh(true);
        }
        if self.frame_dirty {
            self.frame_values.clone_from(&self.values);
            self.frame_dirty = false;
        }
    }

    /// Drains notices once a screen or information line can show them.
    pub fn take_notices(&mut self) -> Vec<Notice> {
        self.poll();
        std::mem::take(&mut self.notices)
    }

    /// Resolves the startup language including the launcher, OS and release fallbacks (SET-027).
    pub fn language(&self, launcher: Option<&str>, os: &[String], release_default: &str) -> String {
        let stored = self
            .applied("interface.language")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match &self.limits.languages {
            Some(languages) => choose_language(stored, launcher, os, languages, release_default),
            None if !stored.is_empty() => stored.to_owned(),
            // The release's languages are not known, so there is nothing to match the launcher's tag against.
            None => launcher
                .and_then(|tag| language_key(tag).ok())
                .unwrap_or_else(|| choose_language(stored, None, os, &[], release_default)),
        }
    }

    fn capture_startup_values(&mut self) {
        self.frame_values.clone_from(&self.values);
        self.frame_dirty = false;
        self.restart_values = self
            .schema
            .iter()
            .filter_map(|(key, definition)| {
                (definition.applies == Applies::Restart)
                    .then(|| {
                        self.values
                            .get(key)
                            .map(|entry| (key.clone(), entry.value.clone()))
                    })
                    .flatten()
            })
            .collect();
    }

    fn account_dir(&self) -> Result<PathBuf, ChangeError> {
        self.account
            .as_ref()
            .and_then(|(_, file)| file.path.parent())
            .map(Path::to_owned)
            .ok_or_else(|| ChangeError::Unavailable("account".into()))
    }

    fn enqueue_read(&mut self, path: PathBuf) -> Result<ScopeFile, ChangeError> {
        self.sequence = self.sequence.wrapping_add(1);
        let request = self.sequence;
        self.send(Command::Read {
            path: path.clone(),
            request,
        })?;
        Ok(ScopeFile {
            path,
            request,
            data: self.memory.then(SettingsFile::default),
        })
    }

    fn send(&self, command: Command) -> Result<(), ChangeError> {
        if self.memory {
            return Ok(());
        }
        self.jobs
            .as_ref()
            .ok_or(ChangeError::Stopped)?
            .push(move |worker: &mut Worker| worker.handle(command));
        Ok(())
    }

    fn scope_file(&self, scope: Scope) -> Option<&ScopeFile> {
        match scope {
            Scope::Realm => Some(&self.realm),
            Scope::Account => self.account.as_ref().map(|(_, file)| file),
            Scope::Character => self.character.as_ref().map(|(_, file)| file),
            Scope::Session => None,
        }
    }

    fn scope_file_mut(&mut self, scope: Scope) -> Option<&mut ScopeFile> {
        match scope {
            Scope::Realm => Some(&mut self.realm),
            Scope::Account => self.account.as_mut().map(|(_, file)| file),
            Scope::Character => self.character.as_mut().map(|(_, file)| file),
            Scope::Session => None,
        }
    }

    fn file(&self, scope: Scope) -> Option<&SettingsFile> {
        self.scope_file(scope)?.data.as_ref()
    }

    fn file_reset(&mut self, reset: bool, path: PathBuf) {
        if reset && self.resets_reported.insert(path.clone()) {
            self.notices.push(Notice::FileReset(path));
        }
    }

    fn refresh(&mut self, log: bool) {
        let mut warnings = Vec::new();
        if log {
            for scope in [Scope::Realm, Scope::Account, Scope::Character] {
                if let Some(file) = self.file(scope) {
                    warnings.extend(
                        file.unknown_keys(&self.schema)
                            .into_iter()
                            .map(|key| (key, "unknown settings key preserved")),
                    );
                }
            }
        }
        self.values = self
            .schema
            .iter()
            .filter_map(|(key, row)| {
                self.resolve(key, row, &mut warnings)
                    .map(|value| (key.clone(), value))
            })
            .collect();
        self.frame_dirty = true;
        self.revision = self.revision.wrapping_add(1);
        if log {
            for (key, message) in warnings {
                if self.warnings.insert((key.clone(), message)) {
                    tracing::warn!(%key, "{message}");
                }
            }
        }
    }

    fn resolve(
        &self,
        key: &str,
        row: &Setting,
        warnings: &mut Vec<(String, &'static str)>,
    ) -> Option<Effective> {
        let mut effective = self.resolve_unrestricted(key, row, warnings);
        let mut warn = |message| warnings.push((key.to_owned(), message));
        if let Some(value) = self
            .display_override
            .as_ref()
            .and_then(|display| display.setting(key))
        {
            let source = effective.as_ref().map_or(Source::Schema, |entry| entry.source);
            return Some(Effective { value, source });
        }
        if let Some(entry) = effective.as_mut()
            && let Some(replacement) = self.limits.adjust(row.availability, &entry.value)
        {
            warn("setting unavailable; using a supported value");
            entry.value = replacement;
        }
        effective
    }

    fn resolve_unrestricted(
        &self,
        key: &str,
        row: &Setting,
        warnings: &mut Vec<(String, &'static str)>,
    ) -> Option<Effective> {
        let mut warn = |message| warnings.push((key.to_owned(), message));
        let mut effective = row.default.clone().map(|value| Effective {
            source: if self.profile_defaults.contains(key) {
                Source::Profile
            } else {
                Source::Schema
            },
            value,
        });

        let available = row.scope == Scope::Session || self.file(row.scope).is_some();
        let saved = self.file(row.scope).and_then(|file| file.get(key));
        if let Some(saved) = saved {
            if row.ty == settings_schema::SettingType::Bindings {
                if self.rebinding {
                    if let Some(table) = saved.as_table().filter(|table| table.len() <= 256) {
                        let value = merge_bindings(row.default.as_ref(), table, &mut warn);
                        if row.default.as_ref() != Some(&value) {
                            effective = Some(Effective {
                                value,
                                source: Source::File,
                            });
                        }
                    } else {
                        warn("invalid stored setting; using the default");
                    }
                }
            } else {
                match files::normalize(&row.ty, saved) {
                    Some((value, clamped)) => {
                        if clamped {
                            warn("setting clamped to the allowed range");
                        }
                        effective = Some(Effective {
                            value,
                            source: Source::File,
                        });
                    }
                    None => warn("invalid stored setting; using the default"),
                }
            }
        }

        for (value, source) in [
            (
                self.session.get(key).filter(|_| row.scope == Scope::Session),
                Source::Session,
            ),
            (self.flags.get(key), Source::Flag),
            (self.locked.get(key), Source::Locked),
        ] {
            if let Some(value) = value.filter(|_| available) {
                effective = Some(Effective {
                    value: value.clone(),
                    source,
                });
            }
        }
        effective
    }

    fn binding_delta(&self, file: &SettingsFile, value: Option<&Value>) -> Option<Value> {
        let defaults = self.schema.get(BINDINGS)?.default.as_ref()?.as_table()?;
        let mut delta = file
            .get(BINDINGS)
            .and_then(Value::as_table)
            .cloned()
            .unwrap_or_default();
        let previous = merge_bindings(self.schema.get(BINDINGS)?.default.as_ref(), &delta, &mut |_| {});
        let previous = previous.as_table()?;
        let rebound: BTreeSet<_> = delta
            .keys()
            .filter(|action| defaults.contains_key(*action))
            .cloned()
            .collect();
        delta.retain(|action, _| !defaults.contains_key(action));
        if let Some(requested) = value.and_then(Value::as_table) {
            for (action, keys) in defaults {
                let new = requested
                    .get(action)
                    .cloned()
                    .unwrap_or_else(|| Value::Array(Vec::new()));
                let chords = binding_chords(&new);
                if !rebound.contains(action) && previous.get(action).and_then(binding_chords) == chords {
                    continue;
                }
                if binding_chords(keys) != chords {
                    delta.insert(action.clone(), new);
                }
            }
        }
        (!delta.is_empty()).then_some(Value::Table(delta))
    }
}

impl Drop for SettingsStore {
    /// A store dropped without [`Self::quit`] still saves, waiting at most two seconds (ENG-131), before its own
    /// pool, if any, stops.
    fn drop(&mut self) {
        if self.jobs.is_some() && !self.quit() {
            tracing::warn!("settings were not saved when the store closed");
        }
    }
}

fn nested_value<'a>(table: &'a Table, key: &str) -> Option<&'a Value> {
    if let Some((head, tail)) = key.split_once('.') {
        nested_value(table.get(head)?.as_table()?, tail)
    } else {
        table.get(key)
    }
}

fn binding_chords(value: &Value) -> Option<Vec<Chord>> {
    let keys = value.as_array()?.as_slice();
    if keys.len() > 4 {
        return None;
    }
    keys.iter().map(|key| Chord::parse(key.as_str()?).ok()).collect()
}

fn merge_bindings(defaults: Option<&Value>, saved: &Table, warn: &mut impl FnMut(&'static str)) -> Value {
    let mut merged = defaults.and_then(Value::as_table).cloned().unwrap_or_default();
    let mut rebound = BTreeSet::new();
    let mut claimed = BTreeSet::new();
    for (action, value) in saved {
        if !merged.contains_key(action) {
            warn("unavailable stored binding preserved");
        } else if let Some(chords) = binding_chords(value) {
            rebound.insert(action.clone());
            claimed.extend(chords);
            merged.insert(action.clone(), value.clone());
        } else {
            warn("invalid stored binding; using the default");
        }
    }
    for (action, value) in &mut merged {
        if !rebound.contains(action)
            && let Some(keys) = value.as_array_mut()
        {
            let before = keys.len();
            keys.retain(|key| {
                !key.as_str()
                    .and_then(|key| Chord::parse(key).ok())
                    .is_some_and(|chord| claimed.iter().any(|other| super::rebind::matches(&chord, other)))
            });
            if keys.len() != before {
                warn("profile chord shadowed by a stored binding");
            }
        }
    }
    Value::Table(merged)
}

pub fn choose_language(
    stored: &str,
    launcher: Option<&str>,
    os: &[String],
    available: &[String],
    default: &str,
) -> String {
    let supported = |tag: &str| available.iter().any(|release| release.eq_ignore_ascii_case(tag));
    if let Ok(tag) = language_key(stored)
        && supported(&tag)
    {
        return tag;
    }
    // Q-2517: the launcher's tag is matched as each of the OS's languages is, the exact tag, then the primary subtag.
    let candidates = launcher.into_iter().chain(os.iter().map(String::as_str));
    for tag in candidates.filter_map(|tag| language_key(tag).ok()) {
        if supported(&tag) {
            return tag;
        }
        if let Some((primary, _)) = tag.split_once('-')
            && supported(primary)
        {
            return primary.to_owned();
        }
    }
    default.to_owned()
}

#[derive(Debug)]
enum Command {
    Read {
        path: PathBuf,
        request: u64,
    },
    Save {
        path: PathBuf,
        file: SettingsFile,
        schema: Arc<Schema>,
        due: Duration,
    },
    Prune {
        dir: PathBuf,
        world: u16,
        ids: BTreeSet<u64>,
    },
    Flush,
    /// Saves whose debounce ended by this time (SET-034).
    Due(Duration),
    Synchronize {
        now: Option<Duration>,
        done: mpsc::Sender<()>,
    },
    SaveDisplay {
        path: PathBuf,
        file: SettingsFile,
        schema: Arc<Schema>,
        retry: bool,
        done: mpsc::Sender<io::Result<()>>,
    },
    Quit(Option<mpsc::Sender<bool>>),
}

#[derive(Debug)]
enum WorkerEvent {
    Read { scope: ScopeFile, reset: bool },
    SaveFailed,
}

struct Pending {
    file: SettingsFile,
    schema: Arc<Schema>,
    due: Option<Duration>,
}

#[derive(Default)]
struct WorkerOptions {
    clock: Option<ManualClock>,
    staged: Option<Box<dyn Fn() + Send>>,
    #[cfg(test)]
    before_io: Option<Box<dyn Fn() + Send>>,
}

fn settings_now(clock: Option<&ManualClock>) -> Duration {
    clock.map_or_else(monotonic_now, TimeSource::elapsed)
}

struct Worker {
    events: mpsc::Sender<WorkerEvent>,
    pending: BTreeMap<PathBuf, Pending>,
    options: WorkerOptions,
}

impl Worker {
    /// Runs one queued command; each is a job on the shared pool (ENG-042), in the order queued.
    fn handle(&mut self, command: Command) {
        match command {
            Command::Read { path, request } => {
                let (file, reset) = if let Some(pending) = self.pending.get(&path) {
                    (pending.file.clone(), false)
                } else {
                    self.before_io();
                    files::read(&path)
                };
                let _ = self.events.send(WorkerEvent::Read {
                    scope: ScopeFile {
                        path,
                        request,
                        data: Some(file),
                    },
                    reset,
                });
            }
            Command::Save {
                path,
                file,
                schema,
                due,
            } => {
                self.pending.insert(
                    path,
                    Pending {
                        file,
                        schema,
                        due: Some(due),
                    },
                );
            }
            Command::Prune { dir, world, ids } => {
                self.pending.retain(|path, _| {
                    path.parent() != Some(&dir)
                        || !files::character_ids(path).is_some_and(|(w, id)| w == world && !ids.contains(&id))
                });
                self.prune(&dir, Some((world, &ids)));
            }
            Command::SaveDisplay {
                path,
                file,
                schema,
                retry,
                done,
            } => {
                self.before_io();
                let result = files::write(&path, &file, &schema, || self.staged());
                if result.is_ok() {
                    self.pending.remove(&path);
                } else if retry {
                    self.pending.insert(
                        path,
                        Pending {
                            file,
                            schema,
                            due: None,
                        },
                    );
                }
                let _ = done.send(result);
            }
            Command::Flush => {
                self.save(None);
            }
            Command::Due(now) => {
                if self.options.clock.is_none() {
                    self.save(Some(now));
                }
            }
            Command::Synchronize { now, done } => {
                if let Some(now) = now {
                    self.save(Some(now));
                }
                let _ = done.send(());
            }
            Command::Quit(done) => {
                let saved = self.save(None);
                if let Some(done) = done {
                    let _ = done.send(saved);
                }
            }
        }
    }

    fn save(&mut self, now: Option<Duration>) -> bool {
        let paths: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, pending)| now.is_none_or(|now| pending.due.is_some_and(|due| due <= now)))
            .map(|(path, _)| path.clone())
            .collect();
        let mut success = true;
        for path in paths {
            let Some(mut pending) = self.pending.remove(&path) else {
                continue;
            };
            self.before_io();
            if let Err(error) = files::write(&path, &pending.file, &pending.schema, || self.staged()) {
                tracing::warn!(file = %path.display(), %error, "could not save settings");
                pending.due = None;
                self.pending.insert(path, pending);
                let _ = self.events.send(WorkerEvent::SaveFailed);
                success = false;
            } else if files::character_ids(&path).is_some()
                && let Some(dir) = path.parent()
            {
                self.prune(dir, None);
            }
        }
        success
    }

    fn prune(&self, dir: &Path, list: Option<(u16, &BTreeSet<u64>)>) {
        self.before_io();
        if let Err(error) = files::prune_characters(dir, list) {
            tracing::warn!(folder = %dir.display(), %error, "could not clean up character settings");
        }
    }

    fn before_io(&self) {
        #[cfg(test)]
        if let Some(before_io) = &self.options.before_io {
            before_io();
        }
    }

    fn staged(&self) {
        if let Some(staged) = &self.options.staged {
            staged();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_profile::engine::{engine_tables, profile_schema};
    use std::fs;

    #[test]
    fn t_set_19_slow_scope_io_does_not_block_frames() {
        // Only a deadlock or a lost handshake should hit this guard.
        const HANG_GUARD: Duration = Duration::from_secs(30);
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("accounts/1")).unwrap();
        fs::write(
            root.path().join("accounts/1/account.toml"),
            "format = 1\nsocial.refuse_trade = true",
        )
        .unwrap();
        fs::write(
            root.path().join("accounts/1/2-3.toml"),
            "format = 1\ninterface.names = false",
        )
        .unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let (started, io) = mpsc::channel();
        let mut store = SettingsStore::open_worker(
            root.path().to_owned(),
            &profile,
            false,
            WorkerOptions {
                clock: Some(ManualClock::new()),
                before_io: Some(Box::new(move || {
                    let (release, resume) = mpsc::channel();
                    started.send(release).unwrap();
                    resume.recv_timeout(HANG_GUARD).unwrap();
                })),
                ..WorkerOptions::default()
            },
        )
        .unwrap();

        store.login_ok(1).unwrap();
        let account_read = io.recv_timeout(HANG_GUARD).unwrap();
        store.select_character(2, 3).unwrap();
        store.poll();
        assert!(!store.account_ready());
        assert!(!store.can_change("interface.names"));
        account_read.send(()).unwrap();

        let character_read = io.recv_timeout(HANG_GUARD).unwrap();
        store.poll();
        assert_eq!(store.applied("social.refuse_trade"), Some(&Value::Boolean(true)));
        assert_eq!(store.applied("interface.names"), Some(&Value::Boolean(true)));
        assert!(!store.character_ready());
        character_read.send(()).unwrap();
        store.wait_for_worker().unwrap();
        assert_eq!(store.applied("interface.names"), Some(&Value::Boolean(false)));

        store.commit("interface.names", Value::Boolean(true)).unwrap();
        store.flush().unwrap();
        let character_write = io.recv_timeout(HANG_GUARD).unwrap();
        let character_path = root.path().join("accounts/1/2-3.toml");
        for _ in 0..3 {
            store.poll();
            assert_eq!(store.applied("interface.names"), Some(&Value::Boolean(true)));
        }
        assert_eq!(
            files::read(&character_path).0.get("interface.names"),
            Some(&Value::Boolean(false))
        );
        character_write.send(()).unwrap();
        let prune = io.recv_timeout(HANG_GUARD).unwrap();
        prune.send(()).unwrap();
        assert!(store.quit_and_wait());
        assert_eq!(
            files::read(&character_path).0.get("interface.names"),
            Some(&Value::Boolean(true))
        );
    }

    /// ENG-040, ENG-042, ENG-131: settings saves are jobs on the pool's `cs-worker-<n>` threads, not on a thread of
    /// their own, and of two quick saves of one file the later one is written.
    #[test]
    fn eng_042_settings_saves_run_on_cs_worker_threads_and_the_latest_wins() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let (io_thread, io_threads) = mpsc::channel();
        let mut store = SettingsStore::open_worker(
            root.path().to_owned(),
            &profile,
            false,
            WorkerOptions {
                before_io: Some(Box::new(move || {
                    let _ = io_thread.send(std::thread::current().name().map(str::to_owned));
                })),
                ..WorkerOptions::default()
            },
        )
        .unwrap();
        store.commit("video.vsync", Value::Boolean(true)).unwrap();
        store.commit("video.vsync", Value::Boolean(false)).unwrap();
        assert!(store.quit_and_wait());
        assert_eq!(
            files::read(&root.path().join("settings.toml"))
                .0
                .get("video.vsync"),
            Some(&Value::Boolean(false))
        );
        let names: Vec<String> = io_threads.try_iter().map(Option::unwrap_or_default).collect();
        assert!(!names.is_empty());
        for name in names {
            assert!(name.starts_with("cs-worker-"), "{name}");
        }
        assert!(!crate::tasks::thread_names().contains(&"settings-writer".to_owned()));
    }

    /// ENG-047: a store with its own pool empties that pool's completion queue as it polls, so the queue never
    /// fills and holds the workers.
    #[test]
    fn eng_047_a_store_with_its_own_pool_drains_its_completions() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let mut store =
            SettingsStore::open_worker(root.path().to_owned(), &profile, false, WorkerOptions::default())
                .unwrap();
        store.commit("video.vsync", Value::Boolean(false)).unwrap();
        let results = |store: &SettingsStore| store.own_pool.as_ref().unwrap().stats().results;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while results(&store) == 0 {
            assert!(std::time::Instant::now() < deadline, "no settings task completed");
            std::thread::yield_now();
        }
        store.poll();
        assert_eq!(results(&store), 0);
        assert!(store.quit_and_wait());
    }

    /// ENG-130: the client's store queues its I/O until the pool starts, then saves on it.
    #[test]
    fn eng_130_a_client_store_saves_once_its_pool_is_attached() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let mut store = SettingsStore::open_for_pool(root.path(), &profile, false);
        assert!(store.task_sender().is_none());
        store.commit("video.vsync", Value::Boolean(false)).unwrap();
        store.flush().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let path = root.path().join("settings.toml");
        assert!(!path.exists());
        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        store.attach_tasks(&pool.sender());
        // The save itself is under test, not QUIT_WAIT's bound on a loaded machine.
        assert!(store.quit_and_wait());
        assert_eq!(
            files::read(&path).0.get("video.vsync"),
            Some(&Value::Boolean(false))
        );
    }

    fn release(languages: &[&str]) -> Vec<String> {
        languages.iter().map(|&language| language.to_owned()).collect()
    }

    #[test]
    fn set_027_q2517_a_regional_launcher_tag_gives_its_primary_subtag_the_release_has() {
        let os = release(&["fr"]);
        for tag in ["en-GB", "EN-gb", "en-gb"] {
            assert_eq!(
                choose_language("", Some(tag), &[], &release(&["en", "fr"]), "fr"),
                "en",
                "{tag}"
            );
            // The launcher's match comes before an exact match in the OS's languages.
            assert_eq!(
                choose_language("", Some(tag), &os, &release(&["en", "fr"]), "fr"),
                "en",
                "{tag}"
            );
        }
    }

    #[test]
    fn set_027_q2517_an_exact_launcher_tag_wins_over_its_primary_subtag() {
        assert_eq!(
            choose_language("", Some("en-GB"), &[], &release(&["en", "en-gb"]), "en"),
            "en-gb"
        );
        assert_eq!(
            choose_language("", Some("pt-BR"), &[], &release(&["pt", "pt-br", "en"]), "en"),
            "pt-br"
        );
    }

    #[test]
    fn set_027_q2517_an_unmatched_launcher_tag_falls_through_to_the_os_then_the_default() {
        let languages = release(&["en", "fr"]);
        for tag in ["de-AT", "xx", "not a tag"] {
            assert_eq!(
                choose_language("", Some(tag), &release(&["de", "fr-CA"]), &languages, "en"),
                "fr",
                "{tag}"
            );
            assert_eq!(
                choose_language("", Some(tag), &release(&["de"]), &languages, "en"),
                "en",
                "{tag}"
            );
            assert_eq!(
                choose_language("", Some(tag), &[], &languages, "en"),
                "en",
                "{tag}"
            );
        }
    }

    #[test]
    fn set_027_q2517_the_os_languages_match_as_before() {
        let languages = release(&["en", "pt-br", "fr"]);
        let os = release(&["xx", "FR-ca", "pt-BR"]);
        assert_eq!(choose_language("", None, &os, &languages, "en"), "fr");
        assert_eq!(
            choose_language("", None, &release(&["PT-br"]), &languages, "en"),
            "pt-br"
        );
        assert_eq!(
            choose_language("", None, &release(&["pt-PT"]), &languages, "en"),
            "en"
        );
        assert_eq!(choose_language("", None, &[], &languages, "en"), "en");
        // A stored tag the release has comes first; one it lacks reads as `""`.
        assert_eq!(
            choose_language("PT-br", Some("fr"), &os, &languages, "en"),
            "pt-br"
        );
        assert_eq!(choose_language("zz", None, &os, &languages, "en"), "fr");
    }
}
