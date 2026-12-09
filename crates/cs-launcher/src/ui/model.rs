//! Launcher state and actions. The GUI reads snapshots and dispatches actions;
//! the same session can be driven headlessly with the library's service traits.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cs_pack_core::{RealmId, ReleaseIdentity};
use semver::Version;
use url::Url;

use crate::TimeSource;
use crate::crash::{CrashDecision, CrashSendError, CrashTransport};
use crate::instance::OpenRequest;
use crate::news::{self, NewsItem};
use crate::play::{ClientEvent, ClientSpawner};
use crate::realms::{
    DefaultRealm, DefaultRealmFetch, DefaultRealmStart, HttpClient, Launcher, RealmChange, RealmInput,
    RealmOperationError, RealmRefresh, RealmRemoval, Refresh, TrustDetails,
};
use crate::settings::{OnPlay, Settings};
use crate::strings;
use crate::update::launcher::{BuildHost, Installation, SelfUpdate};
use crate::update::{
    CheckResult, DownloadOffer, Progress, ReadyToPlay, UpdateAction, UpdateControl, UpdateError, UpdatePhase,
    UpdateStep, Worker,
};

/// The launcher window's fixed size in logical pixels: it can't be resized or maximized (LCH-044, Q-1660).
pub const WINDOW_SIZE: (u32, u32) = (960, 600);

pub trait Transport: HttpClient + CrashTransport {}
impl<T: HttpClient + CrashTransport> Transport for T {}

pub trait PlatformActions {
    fn open_news(&mut self, url: &str) -> io::Result<()>;
    fn open_logs(&mut self, path: &Path) -> io::Result<()>;
}

pub struct Services<'a> {
    pub transport: &'a mut dyn Transport,
    pub spawner: &'a dyn ClientSpawner,
    pub platform: &'a mut dyn PlatformActions,
    pub clock: Arc<dyn TimeSource>,
}

impl fmt::Debug for Services<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Services")
            .field("clock", &self.clock)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RealmRow {
    pub id: RealmId,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonState {
    Checking,
    Install,
    Update,
    Pause,
    Resume,
    Play,
    PlayOffline,
    Running,
    Unavailable,
}

impl ButtonState {
    pub const fn string_id(self) -> &'static str {
        match self {
            Self::Checking => "launcher.button.checking",
            Self::Install => "launcher.button.install",
            Self::Update => "launcher.button.update",
            Self::Pause => "launcher.button.pause",
            Self::Resume => "launcher.button.resume",
            Self::Play => "launcher.button.play",
            Self::PlayOffline => "launcher.button.offline",
            Self::Running => "launcher.button.running",
            Self::Unavailable => "launcher.button.unavailable",
        }
    }

    pub const fn enabled(self) -> bool {
        !matches!(self, Self::Checking | Self::Running | Self::Unavailable)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ButtonView {
    pub state: ButtonState,
    pub label: &'static str,
    pub detail: Option<String>,
    pub error: Option<String>,
    pub retry: bool,
    pub fraction: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    Add {
        url: String,
        path: String,
    },
    Rename {
        label: String,
    },
    Trust {
        title: &'static str,
        previous: Option<Box<TrustDetails>>,
        proposed: Box<TrustDetails>,
        warnings: Vec<&'static str>,
    },
    Remove {
        prompt: &'static str,
        label: String,
    },
    ResetHistory {
        prompt: String,
    },
    Crash {
        contents: Arc<str>,
        can_send: bool,
        error: Option<String>,
        destination: String,
    },
    Settings {
        draft: Settings,
        version: String,
        build_host: Option<String>,
        realm_idle: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub language: String,
    pub realms: Vec<RealmRow>,
    pub selected: Option<RealmId>,
    pub name: Option<String>,
    pub news: Arc<[NewsItem]>,
    pub button: Option<ButtonView>,
    pub dialog: Option<Dialog>,
    pub notice: Option<String>,
    pub launcher_notice: Option<String>,
    pub launcher_retry: bool,
}

impl View {
    pub fn text(&self, id: &'static str) -> &'static str {
        localized(&self.language, id)
    }
}

#[derive(Debug)]
pub enum Action {
    Select(RealmId),
    AddRealm,
    Open(OpenRequest),
    AddUrl(String),
    AddFile(PathBuf),
    Rename,
    SaveName(String),
    MoveUp,
    MoveDown,
    Remove,
    Confirm,
    Dismiss,
    OpenNews(usize),
    PressButton,
    Retry,
    RetryLauncher,
    Settings,
    SaveSettings(Settings),
    VerifyFiles,
    ResetHistory,
    OpenLogs,
    SendCrash,
    SaveCrash(PathBuf),
    CloseWindow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    Show,
    Minimise,
    Close,
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Check,
    Update(UpdateAction),
    Verify,
    Play,
}

enum Job {
    Check(Worker<CheckResult>),
    Update(Worker<ReadyToPlay>, UpdateAction),
    Verify(Worker<ReleaseIdentity>),
}

impl Job {
    fn control(&self) -> UpdateControl {
        match self {
            Self::Check(worker) => worker.control(),
            Self::Update(worker, _) => worker.control(),
            Self::Verify(worker) => worker.control(),
        }
    }

    fn finished(&self) -> bool {
        match self {
            Self::Check(worker) => worker.is_finished(),
            Self::Update(worker, _) => worker.is_finished(),
            Self::Verify(worker) => worker.is_finished(),
        }
    }
}

enum Status {
    Checking,
    Download(DownloadOffer),
    Ready(ReadyToPlay),
    Running(ReadyToPlay),
    Failed {
        reason: Option<String>,
        error: Option<String>,
        retry: Option<Operation>,
    },
}

enum Pending {
    Add,
    Rename(RealmId),
    Trust(Box<RealmChange>),
    Remove(RealmRemoval),
    ResetHistory(RealmId),
    Crash {
        decision: CrashDecision,
        contents: Arc<str>,
        error: Option<String>,
    },
    Settings,
}

/// The built-in realm's fetch on its own thread (Q-1664). The thread only
/// reads the network; [`Model::poll`] applies its result on the model's
/// thread, as it does for an update's [`Job`].
struct DefaultFetch {
    fetch: DefaultRealmFetch,
    // Dropping the handle detaches the thread: it touches no launcher state,
    // so closing the window never waits for the fetch's timeouts.
    worker: JoinHandle<Result<Vec<u8>, RealmOperationError>>,
}

/// The built-in realm this start adds once (LCH-002A) and the client that fetches it.
struct DefaultRealmSource {
    url: String,
    http: Box<dyn HttpClient + Send>,
}

/// One realm's start-up refresh on its own thread (LCH-011, Q-1665). As with
/// [`DefaultFetch`], the thread only reads the network and [`Model::poll`]
/// applies its result. Until then the realm's Play and Update wait.
struct RefreshFetch {
    refresh: RealmRefresh,
    // Dropping the handle detaches the thread (see `DefaultFetch`).
    worker: JoinHandle<Result<Vec<u8>, RealmOperationError>>,
}

/// Makes the client for each refresh thread.
type RefreshClients = Box<dyn Fn() -> Box<dyn HttpClient + Send> + Send>;

pub struct Model<'a> {
    // Drop the update and join its worker before releasing the launcher lock.
    job: Option<Job>,
    launcher: Launcher<'a>,
    system_language: Option<String>,
    build_host: Option<Url>,
    default_realm: Option<DefaultRealmSource>,
    default_fetch: Option<DefaultFetch>,
    refresh_clients: Option<RefreshClients>,
    // In list order; one thread per realm, so one slow host holds back only its own realm.
    refreshes: Vec<RefreshFetch>,
    player_acted: bool,
    selected: Option<RealmId>,
    news: Arc<[NewsItem]>,
    status: Option<Status>,
    pending: VecDeque<Pending>,
    notice: Option<String>,
    launcher_notice: Option<String>,
    launcher_retry: bool,
    window_open: bool,
    window_action: Option<WindowAction>,
}

impl fmt::Debug for Model<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Model")
            .field("selected", &self.selected)
            .field("window_open", &self.window_open)
            .finish_non_exhaustive()
    }
}

impl<'a> Model<'a> {
    pub fn new(launcher: Launcher<'a>, system_language: Option<String>, build_host: Option<Url>) -> Self {
        Self {
            launcher,
            system_language,
            build_host,
            default_realm: None,
            default_fetch: None,
            refresh_clients: None,
            refreshes: Vec::new(),
            player_acted: false,
            selected: None,
            news: Arc::from([]),
            status: None,
            job: None,
            pending: VecDeque::new(),
            notice: None,
            launcher_notice: None,
            launcher_retry: false,
            window_open: true,
            window_action: None,
        }
    }

    /// The built-in realm URL this start adds once (LCH-002A) and the client
    /// that fetches it off the model's thread (Q-1664); the binary passes
    /// [`crate::realms::compiled_default_realm`] and an [`crate::http::HttpsClient`].
    pub fn with_default_realm(mut self, url: Option<&str>, http: impl HttpClient + Send + 'static) -> Self {
        self.default_realm = url.map(|url| DefaultRealmSource {
            url: url.to_owned(),
            http: Box::new(http),
        });
        self
    }

    /// The client for LCH-011's start-up refreshes, which run off the model's
    /// thread (Q-1665); each realm's refresh gets its own clone. The binary
    /// passes an [`crate::http::HttpsClient`]. Without one, this start
    /// refreshes no realm.
    pub fn with_realm_refresh(mut self, http: impl HttpClient + Clone + Send + 'static) -> Self {
        self.refresh_clients = Some(Box::new(move || Box::new(http.clone())));
        self
    }

    /// The realm refreshes and the built-in realm's fetch start here and
    /// finish in [`Self::poll`], so the window never waits for them (Q-1664,
    /// Q-1665). Per realm the order stays: its refresh, then its news and
    /// update check.
    pub fn initialize(&mut self, initial: Option<OpenRequest>, services: &mut Services<'_>) {
        self.start_refreshes(services);
        self.start_default_realm();
        if let Some(request) = initial {
            self.handle_open(request, services);
        }
        self.select(
            self.launcher.realms().first().map(|realm| realm.id.clone()),
            services,
        );
    }

    /// LCH-011: start each URL realm's refresh on its own thread. The
    /// realms listed now are the ones refreshed, so a built-in realm that
    /// this start adds is not refreshed on it (LCH-002A).
    fn start_refreshes(&mut self, services: &mut Services<'_>) {
        let Some(clients) = self.refresh_clients.take() else {
            return;
        };
        for (_, refresh) in self.launcher.start_refreshes() {
            // A realm whose client runs is not refreshed; the launcher logged it.
            let Ok(refresh) = refresh else { continue };
            let request = refresh.clone();
            let mut http = clients();
            match thread::Builder::new()
                .name("launcher-realm-refresh".into())
                .spawn(move || request.fetch(http.as_mut()))
            {
                Ok(worker) => self.refreshes.push(RefreshFetch { refresh, worker }),
                Err(error) => self.apply_refresh(&refresh, Err(RealmOperationError::Fetch(error)), services),
            }
        }
    }

    /// Wait for every realm's refresh and apply them in list order, for a
    /// caller without a window; [`Self::poll`] applies each once it has finished.
    pub fn wait_for_refreshes(&mut self, services: &mut Services<'_>) {
        for fetch in std::mem::take(&mut self.refreshes) {
            self.finish_refresh(fetch, services);
        }
    }

    /// Wait for realm `id`'s refresh, if it has one outstanding, and apply it.
    pub fn wait_for_refresh(&mut self, id: &RealmId, services: &mut Services<'_>) {
        if let Some(index) = self.refreshes.iter().position(|fetch| fetch.refresh.id() == id) {
            let fetch = self.refreshes.remove(index);
            self.finish_refresh(fetch, services);
        }
    }

    fn finish_refresh(&mut self, fetch: RefreshFetch, services: &mut Services<'_>) {
        let bytes = fetch
            .worker
            .join()
            .unwrap_or_else(|_| Err(RealmOperationError::Fetch(io::Error::other("the fetch stopped"))));
        self.apply_refresh(&fetch.refresh, bytes, services);
    }

    /// LCH-011, Q-1665: a refresh's result arrives while the window is in
    /// use, and the launcher applies it to the file accepted now: changed
    /// content is accepted, a change that needs confirmation asks (after any
    /// dialog already open), and a failure keeps the accepted file and shows
    /// LCH-044's error line now. The realm's Play and Update then stop
    /// waiting: if it is selected, its news and update check run, unless its
    /// confirmation is open.
    fn apply_refresh(
        &mut self,
        refresh: &RealmRefresh,
        bytes: Result<Vec<u8>, RealmOperationError>,
        services: &mut Services<'_>,
    ) {
        let id = refresh.id();
        match self.launcher.finish_refresh(refresh, bytes) {
            Ok(Refresh::Confirm(change)) => self.pending.push_back(Pending::Trust(change)),
            Ok(Refresh::Updated | Refresh::Unchanged) => {}
            Err(error) => {
                let label = self
                    .launcher
                    .realms()
                    .iter()
                    .find(|record| &record.id == id)
                    .map_or_else(|| id.to_string(), |record| record.label.clone());
                let reason = self.realm_error_reason(&error);
                self.notice = Some(strings::message(
                    self.language(),
                    "launcher.realm.refresh_error",
                    &[("realm", &label), ("reason", &reason)],
                ));
            }
        }
        if self.selected.as_ref() == Some(id) {
            self.selected_ready(services);
        }
    }

    fn refreshing(&self, id: &RealmId) -> bool {
        self.refreshes.iter().any(|fetch| fetch.refresh.id() == id)
    }

    /// LCH-002A: start the built-in realm's fetch on its own thread.
    fn start_default_realm(&mut self) {
        let Some(DefaultRealmSource { url, mut http }) = self.default_realm.take() else {
            return;
        };
        let fetch = match self.launcher.start_default_realm(Some(&url)) {
            Ok(DefaultRealmStart::Fetch(fetch)) => fetch,
            Ok(DefaultRealmStart::Done(_)) => return,
            Err(error) => {
                self.default_realm_failed(&error);
                return;
            }
        };
        let request = fetch.clone();
        match thread::Builder::new()
            .name("launcher-default-realm".into())
            .spawn(move || request.fetch(http.as_mut()))
        {
            Ok(worker) => self.default_fetch = Some(DefaultFetch { fetch, worker }),
            Err(error) => self.default_realm_failed(&RealmOperationError::Fetch(error)),
        }
    }

    /// Wait for the built-in realm's fetch and apply it, for a caller without
    /// a window; [`Self::poll`] applies it once the fetch has finished.
    pub fn wait_for_default_realm(&mut self, services: &mut Services<'_>) {
        if let Some(fetch) = self.default_fetch.take() {
            self.finish_default_realm(fetch, services);
        }
    }

    /// LCH-002A, Q-1664: the fetch's result arrives while the window is in
    /// use. Success adds the realm through [`Launcher::accept_realm`] and
    /// records it, or records an ID the player already listed, by its link
    /// or otherwise. The realm is then selected only if nothing is selected
    /// or the player has not acted in the window yet on this start. Once they
    /// have (chosen a realm, started an update or play, opened a dialog), the
    /// selection is theirs and stays: the realm joins the end of the list,
    /// and the selection never moves away from a realm that is updating or
    /// running. A failure shows LCH-044's error line now, for this start
    /// only; the other realms and the UI carry on.
    fn finish_default_realm(&mut self, fetch: DefaultFetch, services: &mut Services<'_>) {
        let bytes = fetch
            .worker
            .join()
            .unwrap_or_else(|_| Err(RealmOperationError::Fetch(io::Error::other("the fetch stopped"))));
        match self.launcher.finish_default_realm(&fetch.fetch, bytes) {
            Ok(DefaultRealm::Added(id)) => {
                if self.selected.is_none() || !self.player_acted {
                    self.select(Some(id), services);
                }
            }
            Ok(DefaultRealm::NotConfigured | DefaultRealm::AlreadyAdded) => {}
            Err(error) => self.default_realm_failed(&error),
        }
    }

    fn realm_error_reason(&self, error: &RealmOperationError) -> String {
        match error {
            RealmOperationError::Fetch(error) => error.to_string(),
            RealmOperationError::File(error) => error.to_string(),
            _ => self.text(error.string_id()).to_owned(),
        }
    }

    fn default_realm_failed(&mut self, error: &RealmOperationError) {
        let reason = self.realm_error_reason(error);
        self.notice = Some(strings::message(
            self.language(),
            "launcher.realm.default_error",
            &[("reason", &reason)],
        ));
    }

    pub fn record_launcher_update(&mut self, result: &Result<SelfUpdate, UpdateError>) {
        self.launcher_retry = result.is_err();
        self.launcher_notice = match result {
            Ok(SelfUpdate::InstallManually { version, error }) => Some(strings::message(
                self.language(),
                "launcher.update.manual",
                &[("version", &version.to_string()), ("reason", &error.to_string())],
            )),
            Err(error) => Some(strings::message(
                self.language(),
                "launcher.update.error",
                &[
                    ("step", self.text("launcher.update.step.launcher")),
                    ("reason", &error.to_string()),
                ],
            )),
            _ => None,
        };
    }

    fn language(&self) -> &str {
        self.launcher
            .settings()
            .effective_language(self.system_language.as_deref())
    }

    fn text(&self, id: &'static str) -> &'static str {
        localized(self.language(), id)
    }

    pub fn view(&self) -> View {
        let realms: Vec<_> = self
            .launcher
            .realms()
            .iter()
            .map(|record| RealmRow {
                id: record.id.clone(),
                name: record.label.clone(),
            })
            .collect();
        View {
            language: self.language().into(),
            name: realms
                .iter()
                .find(|realm| Some(&realm.id) == self.selected.as_ref())
                .map(|realm| realm.name.clone()),
            realms,
            selected: self.selected.clone(),
            news: self.news.clone(),
            button: self.button(),
            dialog: self.dialog(),
            notice: self.notice.clone(),
            launcher_notice: self.launcher_notice.clone(),
            launcher_retry: self.launcher_retry && !self.launcher.has_running_clients(),
        }
    }

    pub fn take_window_action(&mut self) -> Option<WindowAction> {
        self.window_action.take()
    }

    pub fn should_exit(&self) -> bool {
        !self.window_open && !self.launcher.has_running_clients()
    }

    /// Finish pending checks, updates and verification for a headless caller.
    /// A paused update must be resumed before calling this method.
    pub fn wait_for_update(&mut self) {
        while let Some(job) = self.job.take() {
            self.finish_update(job);
        }
    }

    pub fn poll(&mut self, services: &mut Services<'_>) {
        if self.job.as_ref().is_some_and(Job::finished)
            && let Some(job) = self.job.take()
        {
            self.finish_update(job);
        }
        if self
            .default_fetch
            .as_ref()
            .is_some_and(|fetch| fetch.worker.is_finished())
            && let Some(fetch) = self.default_fetch.take()
        {
            self.finish_default_realm(fetch, services);
        }
        while let Some(index) = self.refreshes.iter().position(|fetch| fetch.worker.is_finished()) {
            let fetch = self.refreshes.remove(index);
            self.finish_refresh(fetch, services);
        }
        for event in self.launcher.poll_clients() {
            match event {
                ClientEvent::Exited { realm, crash, .. } => {
                    if self.selected.as_ref() == Some(&realm) {
                        if let Some(Status::Running(ready)) = self.status.take() {
                            self.status = Some(Status::Ready(ready));
                        } else if self.window_open {
                            self.begin(Operation::Check);
                        }
                    }
                    match crash {
                        Ok(Some(decision)) => {
                            let contents = Arc::from(decision.contents());
                            let offer = Pending::Crash {
                                decision,
                                contents,
                                error: None,
                            };
                            if self.window_open {
                                self.pending.push_back(offer);
                            } else {
                                self.pending.push_front(offer);
                            }
                            self.show();
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!(%realm, %error, "could not offer crash report");
                            self.notice = Some(self.text("launcher.crash.offer_error").into());
                        }
                    }
                }
                ClientEvent::MonitorError { realm, error } => {
                    tracing::warn!(%realm, %error, "could not monitor client");
                    self.notice_io(&error);
                }
            }
        }
        let mut requests = Vec::new();
        if let Err(error) = self
            .launcher
            .poll_open(services.clock.as_ref(), |_, request| requests.push(request))
        {
            tracing::warn!(%error, "could not poll launcher requests");
            self.notice = Some(self.text("launcher.error.open").into());
        }
        for request in requests {
            self.show();
            match request {
                Ok(request) => self.handle_open(request, services),
                Err(error) => self.notice_io(&error),
            }
        }
    }

    pub fn dispatch(&mut self, action: Action, services: &mut Services<'_>) {
        self.player_acted = true;
        match action {
            Action::Open(request) => {
                self.show();
                self.handle_open(request, services);
                return;
            }
            Action::CloseWindow => {
                self.cancel_update();
                self.close_window();
                return;
            }
            _ => {}
        }
        if self.pending.is_empty() {
            self.dispatch_main(action, services);
        } else {
            self.dispatch_dialog(action, services);
        }
    }

    fn dispatch_main(&mut self, action: Action, services: &mut Services<'_>) {
        match action {
            Action::Select(id) if self.launcher.realms().iter().any(|r| r.id == id) => {
                self.select(Some(id), services);
            }
            Action::AddRealm => self.pending.push_back(Pending::Add),
            Action::Rename => {
                if let Some(id) = &self.selected {
                    self.pending.push_back(Pending::Rename(id.clone()));
                }
            }
            Action::MoveUp => self.move_selected(false),
            Action::MoveDown => self.move_selected(true),
            Action::Remove => {
                if let Some(id) = &self.selected {
                    match self.launcher.propose_removal(id) {
                        Ok(removal) => self.pending.push_back(Pending::Remove(removal)),
                        Err(error) => self.notice_realm(&error),
                    }
                }
            }
            Action::OpenNews(index) => {
                if let Some(url) = self.news.get(index).and_then(|item| item.url.as_deref())
                    && let Err(error) = services.platform.open_news(url)
                {
                    self.notice_io(&error);
                }
            }
            Action::PressButton => self.press_button(services),
            Action::Retry => {
                if let Some(Status::Failed {
                    retry: Some(retry), ..
                }) = self.status
                {
                    self.run_operation(retry, services);
                }
            }
            Action::RetryLauncher if self.launcher_retry && !self.launcher.has_running_clients() => {
                self.retry_launcher();
            }
            Action::Settings => self.pending.push_back(Pending::Settings),
            _ => {}
        }
    }

    fn dispatch_dialog(&mut self, action: Action, services: &mut Services<'_>) {
        match (self.pending.front(), action) {
            (_, Action::Dismiss) => self.finish_dialog(services),
            (Some(Pending::Add), Action::AddUrl(value)) => {
                let value = value.trim();
                let input = if value
                    .get(.."csrealm://".len())
                    .is_some_and(|s| s.eq_ignore_ascii_case("csrealm://"))
                {
                    RealmInput::Link(value)
                } else {
                    RealmInput::Url(value)
                };
                self.submit_add(input, services);
            }
            (Some(Pending::Add), Action::AddFile(path)) => self.submit_add(RealmInput::File(&path), services),
            (Some(Pending::Rename(id)), Action::SaveName(label)) => match self.launcher.rename(id, label) {
                Ok(()) => self.finish_dialog(services),
                Err(error) => self.notice_realm(&error),
            },
            (Some(Pending::Trust(_) | Pending::Remove(_) | Pending::ResetHistory(_)), Action::Confirm) => {
                self.confirm(services);
            }
            (Some(Pending::Settings), Action::SaveSettings(settings)) => {
                match self.launcher.save_settings(settings) {
                    Ok(()) => self.finish_dialog(services),
                    Err(error) => self.notice_io(&error),
                }
            }
            (Some(Pending::Settings), Action::VerifyFiles) if self.realm_idle() && self.job.is_none() => {
                self.finish_dialog(services);
                self.begin(Operation::Verify);
            }
            (Some(Pending::Settings), Action::ResetHistory) if self.realm_idle() && self.job.is_none() => {
                if let Some(id) = &self.selected {
                    self.pending.pop_front();
                    self.pending.push_front(Pending::ResetHistory(id.clone()));
                }
            }
            (Some(Pending::Settings), Action::OpenLogs) => {
                let logs = self.launcher.files().platform().logs();
                if let Err(error) = services.platform.open_logs(logs) {
                    self.notice_io(&error);
                }
            }
            (Some(Pending::Crash { .. }), Action::SendCrash) => self.send_crash(services),
            (Some(Pending::Crash { decision, .. }), Action::SaveCrash(path)) => match decision.save(&path) {
                Ok(()) => {
                    self.finish_dialog(services);
                    self.notice = Some(self.text("launcher.crash.saved").into());
                }
                Err(error) => self.crash_error(strings::message(
                    self.language(),
                    "launcher.crash.save_error",
                    &[("reason", &error.to_string())],
                )),
            },
            _ => {}
        }
    }

    fn confirm(&mut self, services: &mut Services<'_>) {
        self.notice = None;
        match self.pending.pop_front() {
            Some(Pending::Trust(change)) => {
                let id = change.id().clone();
                // A check for another realm may use the same build cache.
                self.cancel_update();
                match self.launcher.accept_realm(*change) {
                    Ok(()) => self.select(Some(id), services),
                    Err(error) => {
                        self.notice_realm(&error);
                        self.ensure_check();
                    }
                }
            }
            Some(Pending::Remove(removal)) => {
                self.cancel_update();
                let position = self
                    .launcher
                    .realms()
                    .iter()
                    .position(|r| r.id == removal.realm().id);
                match self.launcher.accept_removal(removal) {
                    Ok(()) => {
                        let realms = self.launcher.realms();
                        let index = position.unwrap_or_default().min(realms.len().saturating_sub(1));
                        self.select(realms.get(index).map(|record| record.id.clone()), services);
                    }
                    Err(error) => {
                        self.notice_realm(&error);
                        self.ensure_check();
                    }
                }
            }
            Some(Pending::ResetHistory(id)) if self.selected.as_ref() == Some(&id) => {
                self.begin(Operation::Update(UpdateAction::ResetReleaseHistory));
            }
            _ => self.ensure_check(),
        }
    }

    fn finish_dialog(&mut self, services: &mut Services<'_>) {
        self.notice = None;
        if let Some(Pending::Trust(change)) = self.pending.pop_front()
            && self.selected.as_ref() == Some(change.id())
            && !self.trust_pending()
            && !self.refreshing(change.id())
            && self.status.is_none()
        {
            self.refresh_news(services);
        }
        self.ensure_check();
    }

    fn handle_open(&mut self, request: OpenRequest, services: &mut Services<'_>) {
        if let Some(input) = (&request).into() {
            match self.launcher.propose_realm(input, services.transport) {
                Ok(change) => self.pending.push_back(Pending::Trust(Box::new(change))),
                Err(error) => self.notice_realm(&error),
            }
        }
    }

    fn submit_add(&mut self, input: RealmInput<'_>, services: &mut Services<'_>) {
        match self.launcher.propose_realm(input, services.transport) {
            Ok(change) => {
                self.pending.pop_front();
                self.pending.push_front(Pending::Trust(Box::new(change)));
                self.notice = None;
            }
            Err(error) => self.notice_realm(&error),
        }
    }

    fn move_selected(&mut self, down: bool) {
        let Some(id) = &self.selected else { return };
        let realms = self.launcher.realms();
        let Some(index) = realms.iter().position(|r| &r.id == id) else {
            return;
        };
        let target = if down {
            (index + 1).min(realms.len() - 1)
        } else {
            index.saturating_sub(1)
        };
        if index != target
            && let Err(error) = self.launcher.reorder(id, target)
        {
            self.notice_realm(&error);
        }
    }

    fn cancel_update(&mut self) {
        if self.job.take().is_some() {
            self.status = None;
        }
    }

    fn select(&mut self, id: Option<RealmId>, services: &mut Services<'_>) {
        self.job = None;
        self.status = None;
        self.news = Arc::from([]);
        self.selected = id;
        self.selected_ready(services);
    }

    /// The selected realm's news and update check, once nothing it waits for
    /// is left: its confirmation or its start-up refresh (Q-1665).
    fn selected_ready(&mut self, services: &mut Services<'_>) {
        if !self.trust_pending() && self.selected.as_ref().is_none_or(|id| !self.refreshing(id)) {
            self.refresh_news(services);
            self.ensure_check();
        }
    }

    fn refresh_news(&mut self, services: &mut Services<'_>) {
        if let Some(id) = &self.selected
            && let (Ok(realm), Ok(cache)) = (
                self.launcher.accepted_realm(id),
                self.launcher.files().realm_cache(id),
            )
        {
            self.news = Arc::from(news::load(&cache, realm.content_url(), services.transport));
        }
    }

    fn trust_pending(&self) -> bool {
        self.pending
            .iter()
            .any(|p| matches!(p, Pending::Trust(change) if Some(change.id()) == self.selected.as_ref()))
    }

    fn ensure_check(&mut self) {
        if self.status.is_none() && self.realm_idle() && !self.trust_pending() {
            self.begin(Operation::Check);
        }
    }

    /// Neither running nor waiting for its start-up refresh (Q-1665).
    fn realm_idle(&self) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|id| !self.launcher.is_running(id) && !self.refreshing(id))
    }

    fn begin(&mut self, operation: Operation) {
        let Some(id) = &self.selected else { return };
        self.job = None;
        let limits = self.launcher.settings().limits;
        let started = match operation {
            Operation::Check => self.launcher.check_worker(id, limits).map(Job::Check),
            Operation::Update(action) => self
                .launcher
                .update_worker(id, action, limits)
                .map(|worker| Job::Update(worker, action)),
            Operation::Verify => self.launcher.verify_worker(id, limits).map(Job::Verify),
            Operation::Play => return,
        };
        match started {
            Ok(job) => {
                self.job = Some(job);
                self.status = Some(Status::Checking);
            }
            Err(error) => self.failed(error, operation, UpdateStep::Content),
        }
    }

    fn finish_update(&mut self, job: Job) {
        let control = job.control();
        match job {
            Job::Check(worker) => match worker.wait() {
                Ok(CheckResult::Ready(ready)) => self.status = Some(Status::Ready(ready)),
                Ok(CheckResult::Download(offer)) => self.status = Some(Status::Download(offer)),
                Err(error) => self.failed(error, Operation::Check, control.current_step()),
            },
            Job::Update(worker, action) => match worker.wait() {
                Ok(ready) => self.status = Some(Status::Ready(ready)),
                Err(error) => self.failed(error, Operation::Update(action), control.current_step()),
            },
            Job::Verify(worker) => match worker.wait() {
                Ok(_) => {
                    self.notice = Some(self.text("launcher.update.verified").into());
                    self.begin(Operation::Check);
                }
                Err(error) => self.failed(error, Operation::Verify, control.current_step()),
            },
        }
    }

    fn press_button(&mut self, services: &mut Services<'_>) {
        match self.button().map(|button| button.state) {
            Some(ButtonState::Install | ButtonState::Update) => {
                self.begin(Operation::Update(UpdateAction::Start))
            }
            Some(ButtonState::Pause | ButtonState::Resume) => {
                if let Some(job) = &self.job {
                    let control = job.control();
                    if control.progress().paused {
                        control.resume();
                    } else {
                        control.pause();
                    }
                }
            }
            Some(ButtonState::Play | ButtonState::PlayOffline) => {
                self.run_operation(Operation::Play, services)
            }
            _ => {}
        }
    }

    fn run_operation(&mut self, operation: Operation, services: &mut Services<'_>) {
        if !matches!(operation, Operation::Play) {
            self.begin(operation);
            return;
        }
        let Some(id) = &self.selected else { return };
        let result = self.launcher.play(
            id,
            self.system_language.as_deref(),
            services.spawner,
            services.clock.clone(),
        );
        match result {
            Ok(window) => {
                if let Some(Status::Ready(ready)) = self.status.take() {
                    self.status = Some(Status::Running(ready));
                }
                match window {
                    OnPlay::Minimise => self.window_action = Some(WindowAction::Minimise),
                    OnPlay::Close => self.close_window(),
                }
            }
            Err(error) => self.failed(error, Operation::Check, UpdateStep::Client),
        }
    }

    fn send_crash(&mut self, services: &mut Services<'_>) {
        let Some(Pending::Crash { decision, .. }) = self.pending.front_mut() else {
            return;
        };
        if !decision.can_send() {
            return;
        }
        match decision.send(services.transport) {
            Ok(()) => {
                self.finish_dialog(services);
                self.notice = Some(self.text("launcher.crash.sent").into());
            }
            Err(error) => {
                let reason = match error {
                    CrashSendError::Status(status) => strings::message(
                        self.language(),
                        "launcher.crash.http_error",
                        &[("status", &status.to_string())],
                    ),
                    _ => error.to_string(),
                };
                self.crash_error(strings::message(
                    self.language(),
                    "launcher.crash.send_error",
                    &[("reason", &reason)],
                ));
            }
        }
    }

    fn retry_launcher(&mut self) {
        self.cancel_update();
        let result = (|| {
            let Some(host) = BuildHost::compiled()? else {
                return Ok(SelfUpdate::Current);
            };
            let installation = Installation::discover()?;
            let version = Version::parse(env!("CARGO_PKG_VERSION")).map_err(io::Error::other)?;
            // The initial request has already been handled in this session.
            self.launcher
                .check_self_update(Some(&host), &installation, &version, &[])
        })();
        self.record_launcher_update(&result);
        match result {
            Ok(SelfUpdate::Restarted(_)) => self.close_window(),
            Err(error) => tracing::warn!(%error, "launcher update retry failed"),
            _ => {}
        }
        if self.window_open {
            self.ensure_check();
        }
    }

    fn crash_error(&mut self, message: String) {
        tracing::warn!(%message, "launcher crash report action failed");
        if let Some(Pending::Crash { error, .. }) = self.pending.front_mut() {
            *error = Some(message);
        }
    }

    /// Closing the window ends this start's built-in realm fetch and realm
    /// refreshes: their results are dropped unread, so nothing is written
    /// after shutdown begins, and with no record written the next start
    /// fetches the built-in realm again (LCH-002A). The realms keep their
    /// accepted files and stop waiting (Q-1665).
    fn close_window(&mut self) {
        self.default_fetch = None;
        self.refreshes.clear();
        self.window_open = false;
        self.window_action = Some(WindowAction::Close);
    }

    fn show(&mut self) {
        self.window_open = true;
        self.window_action = Some(WindowAction::Show);
        self.ensure_check();
    }

    fn notice_realm(&mut self, error: &RealmOperationError) {
        tracing::warn!(reason = error.string_id(), "launcher realm action failed");
        self.notice = Some(self.text(error.string_id()).into());
    }

    fn notice_io(&mut self, error: &io::Error) {
        tracing::warn!(%error, "launcher action failed");
        self.notice = Some(strings::message(
            self.language(),
            "launcher.error.io",
            &[("reason", &error.to_string())],
        ));
    }
}

impl Model<'_> {
    fn failed(&mut self, error: UpdateError, operation: Operation, step: UpdateStep) {
        tracing::warn!(?step, ?operation, %error, "launcher update or play failed");
        let step = self.text(match step {
            UpdateStep::Content => "launcher.update.step.content",
            UpdateStep::Client => "launcher.update.step.client",
        });
        let lang = self.language();
        let reason = unavailable_reason(lang, &error);
        let line = if reason.is_none() || matches!(operation, Operation::Update(_) | Operation::Verify) {
            Some(match &error {
                UpdateError::Blob { asset, reason } => strings::message(
                    lang,
                    "launcher.update.asset_error",
                    &[("step", step), ("asset", asset), ("reason", reason)],
                ),
                _ => strings::message(
                    lang,
                    "launcher.update.error",
                    &[
                        ("step", step),
                        (
                            "reason",
                            &reason.clone().unwrap_or_else(|| match &error {
                                UpdateError::ReleaseFetch { reason, .. } => reason.clone(),
                                _ => error.to_string(),
                            }),
                        ),
                    ],
                ),
            })
        } else {
            None
        };
        let retry = (line.is_some()
            || matches!(error, UpdateError::Offline { .. } | UpdateError::NeedsNetwork(_)))
        .then_some(operation);
        self.status = Some(Status::Failed {
            reason: if line.is_some() { None } else { reason },
            error: line,
            retry,
        });
    }

    fn button(&self) -> Option<ButtonView> {
        let id = self.selected.as_ref()?;
        let lang = self.language();
        let mut detail = None;
        let mut error = None;
        let mut retry = false;
        let mut fraction = None;
        let state = if self.launcher.is_running(id) {
            ButtonState::Running
        } else if let Some(job) = &self.job {
            let progress = job.control().progress();
            if matches!(job, Job::Check(_)) {
                detail = Some(self.text("launcher.update.checking").into());
                ButtonState::Checking
            } else {
                detail = Some(format_progress(lang, progress));
                fraction = progress
                    .total_bytes
                    .filter(|&bytes| bytes > 0)
                    .map(|bytes| (progress.completed_bytes as f64 / bytes as f64).clamp(0.0, 1.0) as f32);
                if progress.paused {
                    ButtonState::Resume
                } else {
                    ButtonState::Pause
                }
            }
        } else {
            match &self.status {
                Some(Status::Download(offer)) => {
                    detail = Some(strings::message(
                        lang,
                        "launcher.update.size",
                        &[("size", &bytes(lang, offer.bytes as f64))],
                    ));
                    if offer.installed {
                        ButtonState::Update
                    } else {
                        ButtonState::Install
                    }
                }
                Some(Status::Ready(ready)) => {
                    let recommended = ready.recommended.as_ref().map(|version| {
                        strings::message(
                            lang,
                            "launcher.update.recommended",
                            &[("version", &version.to_string())],
                        )
                    });
                    if ready.offline {
                        let offline = self.text("launcher.update.offline");
                        detail = Some(
                            recommended
                                .map_or_else(|| offline.into(), |version| format!("{offline}\n{version}")),
                        );
                        ButtonState::PlayOffline
                    } else {
                        detail = recommended;
                        ButtonState::Play
                    }
                }
                Some(Status::Failed {
                    reason,
                    error: line,
                    retry: operation,
                }) => {
                    detail.clone_from(reason);
                    error.clone_from(line);
                    retry = operation.is_some();
                    ButtonState::Unavailable
                }
                _ => {
                    if self.refreshing(id) {
                        detail = Some(self.text("launcher.realm.refreshing").into());
                    }
                    ButtonState::Checking
                }
            }
        };
        Some(ButtonView {
            state,
            label: self.text(state.string_id()),
            detail,
            error,
            retry,
            fraction,
        })
    }

    fn dialog(&self) -> Option<Dialog> {
        Some(match self.pending.front()? {
            Pending::Add => Dialog::Add {
                url: String::new(),
                path: String::new(),
            },
            Pending::Rename(id) => Dialog::Rename {
                label: self.launcher.realms().iter().find(|r| &r.id == id)?.label.clone(),
            },
            Pending::Trust(change) => {
                let previous = change.previous().map(Box::new);
                let title = if previous.is_some() {
                    change.string_id()
                } else {
                    "launcher.realm.confirm_add"
                };
                let mut warnings = Vec::new();
                if change.replaces_content_keys() {
                    warnings.push(self.text("launcher.realm.content_keys_changed"));
                }
                if change.changes_build_trust() {
                    warnings.push(self.text("launcher.realm.build_trust_changed"));
                }
                Dialog::Trust {
                    title: self.text(title),
                    previous,
                    proposed: Box::new(change.proposed()),
                    warnings,
                }
            }
            Pending::Remove(removal) => Dialog::Remove {
                prompt: self.text(removal.string_id()),
                label: removal.realm().label.clone(),
            },
            Pending::ResetHistory(id) => Dialog::ResetHistory {
                prompt: strings::message(
                    self.language(),
                    "launcher.settings.confirm_reset",
                    &[(
                        "realm",
                        &self.launcher.realms().iter().find(|r| &r.id == id)?.label,
                    )],
                ),
            },
            Pending::Crash {
                decision,
                contents,
                error,
            } => Dialog::Crash {
                contents: contents.clone(),
                can_send: decision.can_send(),
                error: error.clone(),
                destination: String::new(),
            },
            Pending::Settings => Dialog::Settings {
                draft: self.launcher.settings().clone(),
                version: strings::message(
                    self.language(),
                    "launcher.settings.version",
                    &[("version", env!("CARGO_PKG_VERSION"))],
                ),
                build_host: self.build_host.as_ref().map(ToString::to_string),
                realm_idle: self.realm_idle() && self.job.is_none(),
            },
        })
    }
}

fn localized(tag: &str, id: &'static str) -> &'static str {
    strings::get(tag, id).unwrap_or(id)
}

fn unavailable_reason(lang: &str, error: &UpdateError) -> Option<String> {
    let message = |id, args: &[(&str, &str)]| strings::message(lang, id, args);
    Some(match error {
        UpdateError::Offline { reason } => {
            return unavailable_reason(lang, reason)
                .or_else(|| Some(message("launcher.update.network_needed", &[])));
        }
        UpdateError::NeedsNetwork(_) => message("launcher.update.network_needed", &[]),
        UpdateError::ClientTooOld { offered, required } => message(
            "launcher.update.minimum",
            &[
                ("offered", &offered.to_string()),
                ("required", &required.to_string()),
            ],
        ),
        UpdateError::Signature(_) => message("launcher.update.signature", &[]),
        UpdateError::Rollback { requested, accepted } => message(
            "launcher.update.rollback",
            &[
                ("requested", &requested.to_string()),
                ("accepted", &accepted.to_string()),
            ],
        ),
        UpdateError::ChangedRelease { release } => message(
            "launcher.update.changed_release",
            &[("release", &release.to_string())],
        ),
        UpdateError::ReleaseFetch {
            unreachable: true, ..
        } => message("launcher.update.network_needed", &[]),
        UpdateError::Release(_)
        | UpdateError::Stack(_)
        | UpdateError::Package(_)
        | UpdateError::UnsupportedFormat { .. }
        | UpdateError::IncompatibleProfileApi { .. }
        | UpdateError::Invalid(_) => message("launcher.update.refused", &[("reason", &error.to_string())]),
        UpdateError::Realm(error) => message(error.string_id(), &[]),
        _ => return None,
    })
}

fn bytes(lang: &str, size: f64) -> String {
    let mut value = size;
    for unit in [
        "launcher.update.bytes",
        "launcher.update.kib",
        "launcher.update.mib",
        "launcher.update.gib",
    ] {
        if value < 1024.0 {
            let formatted = if unit == "launcher.update.bytes" {
                format!("{value:.0}")
            } else {
                format!("{value:.1}")
            };
            return strings::message(lang, unit, &[("value", &formatted)]);
        }
        value /= 1024.0;
    }
    strings::message(lang, "launcher.update.tib", &[("value", &format!("{value:.1}"))])
}

fn time_left(lang: &str, duration: Duration) -> String {
    let seconds = duration
        .as_secs()
        .saturating_add(u64::from(duration.subsec_nanos() > 0));
    let message = |id, args: &[(&str, &str)]| strings::message(lang, id, args);
    if seconds >= 3600 {
        message(
            "launcher.update.hours",
            &[
                ("hours", &(seconds / 3600).to_string()),
                ("minutes", &(seconds / 60 % 60).to_string()),
            ],
        )
    } else if seconds >= 60 {
        message(
            "launcher.update.minutes",
            &[
                ("minutes", &(seconds / 60).to_string()),
                ("seconds", &(seconds % 60).to_string()),
            ],
        )
    } else {
        message("launcher.update.seconds", &[("seconds", &seconds.to_string())])
    }
}

pub fn format_progress(lang: &str, progress: Progress) -> String {
    let unknown = localized(lang, "launcher.update.unknown");
    let total = progress
        .total_bytes
        .map_or_else(|| unknown.into(), |total| bytes(lang, total as f64));
    let speed = strings::message(
        lang,
        "launcher.update.speed",
        &[("size", &bytes(lang, progress.bytes_per_second))],
    );
    let left = progress
        .time_left
        .map_or_else(|| unknown.into(), |duration| time_left(lang, duration));
    let line = strings::message(
        lang,
        "launcher.update.progress",
        &[
            ("done", &bytes(lang, progress.completed_bytes as f64)),
            ("total", &total),
            ("speed", &speed),
            ("left", &left),
        ],
    );
    if progress.phase == UpdatePhase::Installing {
        format!("{}\n{line}", localized(lang, "launcher.update.installing"))
    } else {
        line
    }
}
