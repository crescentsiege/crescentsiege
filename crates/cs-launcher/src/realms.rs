//! LCH-010 through LCH-012. Only accepted files supply live content and build
//! trust. A confirmation owns a proposed change and carries the accepted state
//! it was based on, so a stale dialog cannot overwrite a newer decision.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cs_pack_core::realm::BuildHost;
use cs_pack_core::{
    KeyId, MAX_REALM_FILE_BYTES, Realm, RealmError as PackRealmError, RealmId, SignatureFile,
    SignatureReport, SigningError, TrustedKey,
};
use cs_platform::fs::atomic_write;
use url::Url;

use crate::SystemClock;
use crate::cache::validate_channel;
use crate::http::{HttpsClient, ObjectTransport};
use crate::instance::PrimaryInstance;
use crate::realm_record::RealmRecordFile;
use crate::settings::{RealmRecord, Settings, SettingsDocument, SettingsReset, SettingsWarning};
use crate::update::UpdateClock;
use crate::{files::LauncherFiles, instance::OpenRequest, read_bounded};

pub(crate) const MAX_REDIRECTS: usize = 5;
const REMOVED_CACHE_PREFIX: &str = "_removed-";

#[derive(Clone, Copy, Debug)]
pub struct FetchRequest<'a> {
    pub url: &'a Url,
    pub max_bytes: usize,
    pub connect_timeout: Duration,
    pub idle_timeout: Duration,
}

#[derive(Debug)]
pub enum FetchResponse {
    Body(Vec<u8>),
    Redirect(String),
}

/// One GET with standard HTTPS certificate validation. Implementations
/// enforce the request's byte limit and timeouts while reading the response.
/// Return redirects to the launcher and report unsuccessful status codes as
/// errors. The launcher validates each redirect before making the next request.
pub trait HttpClient {
    fn get(&mut self, request: FetchRequest<'_>) -> io::Result<FetchResponse>;
}

#[derive(Clone, Copy, Debug)]
pub enum RealmInput<'a> {
    File(&'a Path),
    Link(&'a str),
    Url(&'a str),
}

impl<'a> From<&'a OpenRequest> for Option<RealmInput<'a>> {
    fn from(request: &'a OpenRequest) -> Self {
        match request {
            OpenRequest::Focus => None,
            OpenRequest::File(path) => Some(RealmInput::File(path)),
            OpenRequest::Link(link) => Some(RealmInput::Link(link)),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RealmOperationError {
    #[error("invalid csrealm link")]
    InvalidLink,
    #[error("expected an absolute HTTPS realm file URL without credentials")]
    InvalidUrl,
    #[error("realm file fetch failed")]
    Fetch(#[source] io::Error),
    #[error("realm file redirect limit exceeded")]
    RedirectLimit,
    #[error(transparent)]
    File(#[from] io::Error),
    #[error(transparent)]
    InvalidRealm(#[from] PackRealmError),
    #[error("invalid realm name, signing-key list or channel")]
    InvalidRealmFields,
    #[error(
        "this launcher has no compiled-in build host; the realm file must provide build_url and build_keys"
    )]
    MissingBuildHost,
    #[error("refresh returned realm {actual}, expected {expected}")]
    DifferentId { expected: RealmId, actual: RealmId },
    #[error("unknown realm {0}")]
    UnknownRealm(RealmId),
    #[error("realm {0} changed while confirmation was pending")]
    Stale(RealmId),
    #[error("realm {0} has a running client")]
    Running(RealmId),
    #[error("realm label must not be empty")]
    InvalidLabel,
    #[error("cached build came from a different host")]
    BuildHostChanged,
    #[error("cached client build signature verification failed")]
    BuildSignature(#[source] SigningError),
}

impl RealmOperationError {
    pub fn string_id(&self) -> &'static str {
        match self {
            Self::InvalidLink => "launcher.realm.invalid_link",
            Self::InvalidUrl => "launcher.realm.invalid_url",
            Self::Fetch(_) | Self::RedirectLimit => "launcher.realm.fetch_failed",
            Self::File(_) => "launcher.files.io",
            Self::InvalidRealm(
                PackRealmError::PublicKey { .. }
                | PackRealmError::KeyIdMismatch { .. }
                | PackRealmError::DuplicateKey { .. },
            ) => "launcher.realm.invalid_key",
            Self::InvalidRealm(
                PackRealmError::UrlParse {
                    field: "crash_url", ..
                }
                | PackRealmError::InvalidUrl {
                    field: "crash_url", ..
                },
            ) => "launcher.realm.invalid_crash_url",
            Self::InvalidRealm(_) | Self::InvalidRealmFields => "launcher.realm.invalid_file",
            Self::MissingBuildHost => "launcher.realm.missing_build_host",
            Self::DifferentId { .. } => "launcher.realm.refresh_id",
            Self::UnknownRealm(_) => "launcher.realm.unknown",
            Self::Stale(_) => "launcher.realm.stale",
            Self::Running(_) => "launcher.realm.running",
            Self::InvalidLabel => "launcher.realm.invalid_label",
            Self::BuildHostChanged | Self::BuildSignature(_) => "launcher.realm.build_untrusted",
        }
    }
}

/// Confirmation details. Fingerprints are the key IDs defined by PKG-041.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrustDetails {
    pub name: String,
    pub content_host: Url,
    pub content_fingerprints: Vec<KeyId>,
    pub build_host: Url,
    pub build_fingerprints: Vec<KeyId>,
}

impl From<&Accepted> for TrustDetails {
    fn from(accepted: &Accepted) -> Self {
        let realm = &accepted.realm;
        Self {
            name: realm.name().to_owned(),
            content_host: realm.content_url().clone(),
            content_fingerprints: realm.content_keys().iter().map(|key| key.id().clone()).collect(),
            build_host: accepted.build_host.url().clone(),
            build_fingerprints: accepted
                .build_host
                .keys()
                .iter()
                .map(|key| key.id().clone())
                .collect(),
        }
    }
}

#[derive(Debug)]
pub struct RealmChange {
    candidate: Accepted,
    previous: Option<Accepted>,
}

impl RealmChange {
    pub fn id(&self) -> &RealmId {
        self.candidate.realm.id()
    }

    pub fn string_id(&self) -> &'static str {
        if self.previous.is_some() {
            "launcher.realm.replace"
        } else {
            "launcher.realm.add"
        }
    }

    pub fn proposed(&self) -> TrustDetails {
        TrustDetails::from(&self.candidate)
    }

    pub fn previous(&self) -> Option<TrustDetails> {
        self.previous.as_ref().map(TrustDetails::from)
    }

    pub fn replaces_content_keys(&self) -> bool {
        self.previous.as_ref().is_some_and(|old| {
            let candidate = public_keys(self.candidate.realm.content_keys());
            public_keys(old.realm.content_keys()).is_disjoint(&candidate)
        })
    }

    pub fn changes_build_trust(&self) -> bool {
        self.previous.as_ref().is_some_and(|old| {
            old.build_host.url() != self.candidate.build_host.url()
                || public_keys(old.build_host.keys()) != public_keys(self.candidate.build_host.keys())
        })
    }
}

fn public_keys(keys: &[TrustedKey]) -> BTreeSet<&[u8; 32]> {
    keys.iter().map(TrustedKey::as_bytes).collect()
}

#[derive(Debug)]
pub(crate) struct Accepted {
    pub(crate) realm: Realm,
    pub(crate) build_host: BuildHost,
    bytes: Vec<u8>,
    source: Option<Url>,
}

#[derive(Debug)]
pub enum Refresh {
    Unchanged,
    Updated,
    Confirm(Box<RealmChange>),
}

/// One realm's start-up refresh (LCH-011). Its fetch needs no launcher
/// state, so it can run on another thread while the launcher carries on
/// (Q-1665); [`Launcher::finish_refresh`] applies the result.
#[derive(Clone, Debug)]
pub struct RealmRefresh {
    id: RealmId,
    source: Url,
}

impl RealmRefresh {
    /// The realm this refresh is for.
    pub fn id(&self) -> &RealmId {
        &self.id
    }

    /// One LCH-010 fetch of the realm's source URL, with its byte limit,
    /// timeouts and redirect checks.
    pub fn fetch(&self, http: &mut dyn HttpClient) -> Result<Vec<u8>, RealmOperationError> {
        fetch(http, &self.source)
    }
}

fn log_refresh_error(id: &RealmId, error: RealmOperationError) -> RealmOperationError {
    // URL strings and response/parser diagnostics may contain private input.
    tracing::warn!(realm = %id, reason = error.string_id(), "realm refresh kept the accepted file");
    error
}

/// What one start did with the built-in realm (LCH-002A).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DefaultRealm {
    /// The build names no built-in realm.
    NotConfigured,
    /// An earlier start added this URL; the realm list stays as the player left it.
    AlreadyAdded,
    /// Added on this start, or found already listed under its ID. Select it.
    Added(RealmId),
}

/// What a start does next for the built-in realm (LCH-002A).
#[derive(Clone, Debug)]
pub enum DefaultRealmStart {
    /// Nothing to fetch on this start.
    Done(DefaultRealm),
    /// Fetch the realm file, then pass the result to [`Launcher::finish_default_realm`].
    Fetch(DefaultRealmFetch),
}

/// The built-in realm's fetch. It needs no launcher state, so it can run on
/// another thread while the launcher carries on (Q-1664).
#[derive(Clone, Debug)]
pub struct DefaultRealmFetch {
    source: Url,
}

impl DefaultRealmFetch {
    /// One LCH-010 fetch of the realm file, with its byte limit, timeouts
    /// and redirect checks.
    pub fn fetch(&self, http: &mut dyn HttpClient) -> Result<Vec<u8>, RealmOperationError> {
        fetch(http, &self.source)
    }
}

/// The build-time `CS_DEFAULT_REALM` (LCH-002A). Pass it to
/// [`Launcher::add_default_realm`].
pub fn compiled_default_realm() -> Option<&'static str> {
    option_env!("CS_DEFAULT_REALM")
}

#[derive(Debug)]
pub struct RealmRemoval {
    record: RealmRecord,
}

impl RealmRemoval {
    pub fn realm(&self) -> &RealmRecord {
        &self.record
    }

    pub fn string_id(&self) -> &'static str {
        "launcher.realm.remove"
    }
}

/// A primary session. Hold the instance lock through the lifetime of the UI
/// and any client it supervises, even when the window is closed.
#[derive(Debug)]
pub struct Launcher<'a> {
    instance: &'a mut PrimaryInstance,
    document: SettingsDocument,
    settings_warnings: Vec<SettingsWarning>,
    settings_reset: Option<SettingsReset>,
    allow_insecure_hosts: bool,
    default_build_host: Option<BuildHost>,
    running: HashSet<RealmId>,
    pub(crate) playing: HashMap<RealmId, crate::play::RunningClient>,
    pub(crate) update_io: UpdateIo,
}

/// The transport and clock that update, verify and self-update work uses.
#[derive(Clone, Debug)]
pub(crate) struct UpdateIo {
    pub transport: Arc<dyn ObjectTransport>,
    pub clock: Arc<dyn UpdateClock>,
}

impl Default for UpdateIo {
    fn default() -> Self {
        Self {
            transport: Arc::new(HttpsClient::default()),
            clock: Arc::new(SystemClock),
        }
    }
}

impl<'a> Launcher<'a> {
    pub fn open(instance: &'a mut PrimaryInstance, allow_insecure_hosts: bool) -> io::Result<Self> {
        Self::open_with_build_host(
            instance,
            allow_insecure_hosts,
            compiled_build_host(allow_insecure_hosts),
        )
    }

    /// Open a session with a supplied default client-build host.
    pub fn open_with_build_host(
        instance: &'a mut PrimaryInstance,
        allow_insecure_hosts: bool,
        default_build_host: Option<BuildHost>,
    ) -> io::Result<Self> {
        let mut read = SettingsDocument::load(&instance.files().settings())?;
        for entry in &mut read.document.realms {
            let file = instance.files().accepted_realm(&entry.id)?;
            match RealmRecordFile::read(&file.with_extension("record")) {
                Ok(Some(accepted)) => {
                    entry.source = accepted.source()?;
                    if accepted.export(&file).is_err() {
                        tracing::warn!(realm = %entry.id, "could not restore the client's accepted realm file");
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    entry.source = None;
                    tracing::warn!(realm = %entry.id, "could not read the accepted realm record");
                }
            }
        }
        for warning in &read.warnings {
            tracing::warn!(key = ?warning.key, kind = ?warning.kind, "launcher setting ignored or adjusted");
        }
        if let Some(reset) = read.reset {
            tracing::warn!(%reset, "launcher settings reset");
        } else {
            recover_removed_caches(instance.files(), read.document.realms())?;
        }
        Ok(Self {
            instance,
            document: read.document,
            settings_warnings: read.warnings,
            settings_reset: read.reset,
            allow_insecure_hosts,
            default_build_host,
            running: HashSet::new(),
            playing: HashMap::new(),
            update_io: UpdateIo::default(),
        })
    }

    /// Replace the transport and clock of later update, verify-files and
    /// self-update work. A session uses [`HttpsClient`] and the system clock
    /// unless a test supplies doubles (TST-007).
    pub fn set_update_io(&mut self, transport: Arc<dyn ObjectTransport>, clock: Arc<dyn UpdateClock>) {
        self.update_io = UpdateIo { transport, clock };
    }

    pub fn files(&self) -> &LauncherFiles {
        self.instance.files()
    }

    /// Consume each published handoff only after the caller has handled it.
    pub fn poll_open(
        &mut self,
        clock: &dyn crate::TimeSource,
        mut handle: impl FnMut(&mut Self, io::Result<OpenRequest>),
    ) -> io::Result<()> {
        let Some(entries) = self.instance.handoffs_due(clock)? else {
            return Ok(());
        };
        for entry in entries {
            if let Some((path, request)) = crate::instance::read_handoff(entry?)? {
                handle(self, request);
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    pub(crate) fn allow_insecure_hosts(&self) -> bool {
        self.allow_insecure_hosts
    }

    pub(crate) fn has_running_clients(&self) -> bool {
        !self.running.is_empty() || !self.playing.is_empty()
    }

    pub fn is_running(&self, id: &RealmId) -> bool {
        self.running.contains(id) || self.playing.contains_key(id)
    }

    pub fn settings(&self) -> &Settings {
        &self.document.settings
    }

    pub fn take_settings_notices(&mut self) -> (Vec<SettingsWarning>, Option<SettingsReset>) {
        (
            std::mem::take(&mut self.settings_warnings),
            self.settings_reset.take(),
        )
    }

    pub fn save_settings(&mut self, settings: Settings) -> io::Result<()> {
        if !settings.is_valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid launcher settings",
            ));
        }
        let mut next = self.document.clone();
        next.settings = settings;
        self.save_document(next)
    }

    pub fn realms(&self) -> &[RealmRecord] {
        self.document.realms()
    }

    pub fn accepted_realm(&self, id: &RealmId) -> Result<Realm, RealmOperationError> {
        self.accepted_realm_config(id).map(|accepted| accepted.realm)
    }

    pub(crate) fn accepted_realm_config(&self, id: &RealmId) -> Result<Accepted, RealmOperationError> {
        self.accepted(self.record(id)?)
    }

    fn effective_build_host<'b>(&'b self, realm: &'b Realm) -> Result<&'b BuildHost, RealmOperationError> {
        effective_build_host(realm, self.default_build_host.as_ref())
    }

    fn parse_candidate(&self, bytes: Vec<u8>, source: Option<Url>) -> Result<Accepted, RealmOperationError> {
        let realm = parse_realm_fields(&bytes, self.allow_insecure_hosts)?;
        let build_host = self.effective_build_host(&realm)?.clone();
        Ok(Accepted {
            realm,
            build_host,
            bytes,
            source,
        })
    }

    /// Explicitly adding either a new or a previously known ID always asks.
    /// Drop the returned decision to decline.
    pub fn propose_realm(
        &self,
        input: RealmInput<'_>,
        http: &mut dyn HttpClient,
    ) -> Result<RealmChange, RealmOperationError> {
        let (bytes, source) = match input {
            RealmInput::File(path) => (read_bounded(path, MAX_REALM_FILE_BYTES)?, None),
            RealmInput::Link(link) => {
                let url = realm_link_url(link)?;
                (fetch(http, &url)?, Some(url))
            }
            RealmInput::Url(url) => {
                let url = https_url(url)?;
                (fetch(http, &url)?, Some(url))
            }
        };
        let candidate = self.parse_candidate(bytes, source)?;
        let previous = self
            .find(candidate.realm.id())
            .map(|record| self.accepted(record))
            .transpose()?;
        Ok(RealmChange { candidate, previous })
    }

    /// Read each URL-sourced realm once at start, even if another refresh fails.
    /// A failed refresh leaves the accepted file in use and logs one diagnostic.
    ///
    /// This runs the three steps in order on the calling thread, one realm
    /// after another; a window runs each fetch in the background instead
    /// (Q-1665), with [`Self::start_refreshes`], [`RealmRefresh::fetch`] and
    /// [`Self::finish_refresh`].
    pub fn refresh_at_start(
        &mut self,
        http: &mut dyn HttpClient,
    ) -> Vec<(RealmId, Result<Refresh, RealmOperationError>)> {
        self.start_refreshes()
            .into_iter()
            .map(|(id, refresh)| {
                let outcome = refresh.and_then(|refresh| {
                    let bytes = refresh.fetch(http);
                    self.finish_refresh(&refresh, bytes)
                });
                (id, outcome)
            })
            .collect()
    }

    /// The first step of [`Self::refresh_at_start`]: the realms this start
    /// refreshes, in list order, each with what to fetch, or why it is not
    /// refreshed (its client runs), which it logs. It touches no file or
    /// network.
    pub fn start_refreshes(&self) -> Vec<(RealmId, Result<RealmRefresh, RealmOperationError>)> {
        self.realms()
            .iter()
            .filter_map(|record| {
                let source = record.source.clone()?;
                let id = record.id.clone();
                let refresh = match self.ensure_idle(&id) {
                    Ok(()) => Ok(RealmRefresh {
                        id: id.clone(),
                        source,
                    }),
                    Err(error) => Err(log_refresh_error(&id, error)),
                };
                Some((id, refresh))
            })
            .collect()
    }

    /// The last step of [`Self::refresh_at_start`]: apply LCH-011's rules to
    /// the fetched `bytes` against the file accepted now, which may have
    /// changed since the fetch began. The same ID with changed content and
    /// unchanged trust is accepted; a different ID is an invalid refresh; a
    /// changed build trust or a replaced content key set asks
    /// ([`Refresh::Confirm`]); the label stays. A realm removed meanwhile, or
    /// accepted again from another source, has nothing left to refresh
    /// ([`Refresh::Unchanged`]). An error keeps the accepted file and logs one
    /// line.
    pub fn finish_refresh(
        &mut self,
        refresh: &RealmRefresh,
        bytes: Result<Vec<u8>, RealmOperationError>,
    ) -> Result<Refresh, RealmOperationError> {
        self.apply_refresh(refresh, bytes)
            .map_err(|error| log_refresh_error(&refresh.id, error))
    }

    fn apply_refresh(
        &mut self,
        refresh: &RealmRefresh,
        bytes: Result<Vec<u8>, RealmOperationError>,
    ) -> Result<Refresh, RealmOperationError> {
        let RealmRefresh { id, source } = refresh;
        let Some(record) = self.find(id) else {
            return Ok(Refresh::Unchanged);
        };
        if record.source.as_ref() != Some(source) {
            return Ok(Refresh::Unchanged);
        }
        self.ensure_idle(id)?;
        let previous = self.accepted(record)?;
        let candidate = self.parse_candidate(bytes?, Some(source.clone()))?;
        check_id(id, candidate.realm.id())?;
        if candidate.bytes == previous.bytes {
            return Ok(Refresh::Unchanged);
        }
        let change = RealmChange {
            candidate,
            previous: Some(previous),
        };
        if change.replaces_content_keys() || change.changes_build_trust() {
            return Ok(Refresh::Confirm(Box::new(change)));
        }
        self.accept_realm(change)?;
        Ok(Refresh::Updated)
    }

    /// LCH-002A: until this launcher has added the built-in realm `url`, fetch
    /// it as LCH-010 does, with the same verification and refusals, and add it
    /// without a confirmation. `None` or an empty value means the build names
    /// none. The URL is recorded in `launcher.toml` only once the realm is in
    /// the list, so a failed start leaves nothing and the next start tries
    /// again; once recorded, later starts never add it again, even after the
    /// player removed it. A realm whose ID is already listed is not replaced
    /// (that would skip LCH-010's confirmation); it is recorded and selected.
    ///
    /// This runs the three steps in order on the calling thread; a window runs
    /// the fetch in the background instead (Q-1664), with
    /// [`Self::start_default_realm`], [`DefaultRealmFetch::fetch`] and
    /// [`Self::finish_default_realm`].
    pub fn add_default_realm(
        &mut self,
        url: Option<&str>,
        http: &mut dyn HttpClient,
    ) -> Result<DefaultRealm, RealmOperationError> {
        match self.start_default_realm(url)? {
            DefaultRealmStart::Done(outcome) => Ok(outcome),
            DefaultRealmStart::Fetch(fetch) => {
                let bytes = fetch.fetch(http);
                self.finish_default_realm(&fetch, bytes)
            }
        }
    }

    /// The first step of [`Self::add_default_realm`]: whether this start
    /// fetches the built-in realm `url`. It reads only `launcher.toml`'s
    /// record and touches no file or network.
    pub fn start_default_realm(&self, url: Option<&str>) -> Result<DefaultRealmStart, RealmOperationError> {
        let Some(value) = url.filter(|value| !value.is_empty()) else {
            return Ok(DefaultRealmStart::Done(DefaultRealm::NotConfigured));
        };
        let source = https_url(value).inspect_err(|_| {
            tracing::error!(
                value,
                "CS_DEFAULT_REALM is not an HTTPS realm file URL; the built-in realm is not added"
            );
        })?;
        if self.document.default_realms_added.contains(&source) {
            return Ok(DefaultRealmStart::Done(DefaultRealm::AlreadyAdded));
        }
        Ok(DefaultRealmStart::Fetch(DefaultRealmFetch { source }))
    }

    /// The last step of [`Self::add_default_realm`]: verify the fetched
    /// `bytes` and add the realm, or keep it if its ID is already listed by
    /// then, and record the URL. An error adds and records nothing.
    pub fn finish_default_realm(
        &mut self,
        fetch: &DefaultRealmFetch,
        bytes: Result<Vec<u8>, RealmOperationError>,
    ) -> Result<DefaultRealm, RealmOperationError> {
        self.add_default_source(&fetch.source, bytes)
            .inspect_err(|error| {
                tracing::warn!(
                    reason = error.string_id(),
                    "could not add the built-in realm; the next start tries again"
                );
            })
    }

    fn add_default_source(
        &mut self,
        source: &Url,
        bytes: Result<Vec<u8>, RealmOperationError>,
    ) -> Result<DefaultRealm, RealmOperationError> {
        if self.document.default_realms_added.contains(source) {
            return Ok(DefaultRealm::AlreadyAdded);
        }
        let candidate = self.parse_candidate(bytes?, Some(source.clone()))?;
        let id = candidate.realm.id().clone();
        if self.find(&id).is_none() {
            self.accept_realm(RealmChange {
                candidate,
                previous: None,
            })?;
        }
        let mut next = self.document.clone();
        next.default_realms_added.push(source.clone());
        self.save_document(next)?;
        tracing::info!(realm = %id, "added the built-in realm");
        Ok(DefaultRealm::Added(id))
    }

    pub fn accept_realm(&mut self, change: RealmChange) -> Result<(), RealmOperationError> {
        let candidate = change.candidate;
        let id = candidate.realm.id();
        self.ensure_idle(id)?;
        if self.effective_build_host(&candidate.realm)? != &candidate.build_host {
            return Err(RealmOperationError::Stale(id.clone()));
        }
        let current = self.find(id).map(|record| self.accepted(record)).transpose()?;
        let still_current = match (&current, &change.previous) {
            (Some(current), Some(previous)) => {
                current.bytes == previous.bytes && current.source == previous.source
            }
            (None, None) => true,
            _ => false,
        };
        if !still_current {
            return Err(RealmOperationError::Stale(id.clone()));
        }

        let file = self.files().accepted_realm(id)?;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        RealmRecordFile::save(
            &file.with_extension("record"),
            &candidate.bytes,
            candidate.source.as_ref(),
        )?;
        if let Some(record) = self.document.realms.iter_mut().find(|record| &record.id == id) {
            record.source = candidate.source;
            atomic_write(&file, &candidate.bytes)?;
            self.document.write(&self.files().settings())?;
        } else {
            atomic_write(&file, &candidate.bytes)?;
            let mut next = self.document.clone();
            next.realms.push(RealmRecord {
                id: id.clone(),
                label: candidate.realm.name().to_owned(),
                source: candidate.source,
                unknown: Default::default(),
            });
            self.save_document(next)?;
        }
        Ok(())
    }

    /// Verify the cached release's exact bytes with the realm's current accepted
    /// build keys. Build installation also checks the release identity, the
    /// manifest digest and the installed files before playing.
    pub fn verify_cached_build_signatures(
        &self,
        id: &RealmId,
        host: &Url,
        release: &[u8],
        signatures: &[u8],
    ) -> Result<SignatureReport, RealmOperationError> {
        let accepted = self.accepted_realm_config(id)?;
        if accepted.build_host.url() != host {
            return Err(RealmOperationError::BuildHostChanged);
        }
        SignatureFile::parse(signatures)
            .and_then(|file| file.verify(release, accepted.build_host.keys()))
            .map_err(RealmOperationError::BuildSignature)
    }

    pub fn set_client_running(&mut self, id: &RealmId, running: bool) -> Result<(), RealmOperationError> {
        self.record(id)?;
        if running {
            self.running.insert(id.clone());
        } else {
            self.running.remove(id);
        }
        Ok(())
    }

    pub fn rename(&mut self, id: &RealmId, label: String) -> Result<(), RealmOperationError> {
        if label.trim().is_empty() {
            return Err(RealmOperationError::InvalidLabel);
        }
        let index = self.index(id)?;
        let mut next = self.document.clone();
        if let Some(record) = next.realms.get_mut(index) {
            record.label = label;
        }
        Ok(self.save_document(next)?)
    }

    /// Move a realm to the given zero-based index (out-of-range moves to the end).
    pub fn reorder(&mut self, id: &RealmId, index: usize) -> Result<(), RealmOperationError> {
        let from = self.index(id)?;
        let mut next = self.document.clone();
        let record = next.realms.remove(from);
        next.realms.insert(index.min(next.realms.len()), record);
        Ok(self.save_document(next)?)
    }

    /// Drop the returned decision to keep the realm and its content.
    pub fn propose_removal(&self, id: &RealmId) -> Result<RealmRemoval, RealmOperationError> {
        self.ensure_idle(id)?;
        Ok(RealmRemoval {
            record: self.record(id)?.clone(),
        })
    }

    pub fn accept_removal(&mut self, removal: RealmRemoval) -> Result<(), RealmOperationError> {
        let id = &removal.record.id;
        self.ensure_idle(id)?;
        if self.record(id)? != &removal.record {
            return Err(RealmOperationError::Stale(id.clone()));
        }
        let mut next = self.document.clone();
        next.realms.remove(self.index(id)?);
        let cache = self.files().realm_cache(id)?;
        let detached = detached_cache(self.files(), id);
        // An interrupted removal is restored if the saved list still contains
        // the realm, or deleted if the saved list has already dropped it.
        remove_dir_if_exists(&detached)?;
        let moved = match fs::rename(cache.root(), &detached) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        if let Err(error) = self.save_document(next) {
            if moved {
                fs::rename(&detached, cache.root())?;
            }
            return Err(error.into());
        }
        remove_dir_if_exists(&detached)?;
        Ok(())
    }

    fn save_document(&mut self, next: SettingsDocument) -> io::Result<()> {
        next.write(&self.files().settings())?;
        self.document = next;
        Ok(())
    }

    fn accepted(&self, record: &RealmRecord) -> Result<Accepted, RealmOperationError> {
        let file = self.files().accepted_realm(&record.id)?;
        let (bytes, source) = match RealmRecordFile::read(&file.with_extension("record"))? {
            Some(accepted) => {
                let source = accepted.source()?;
                accepted.export(&file)?;
                (accepted.bytes.into_bytes(), source)
            }
            None => (read_bounded(&file, MAX_REALM_FILE_BYTES)?, record.source.clone()),
        };
        let accepted = self.parse_candidate(bytes, source)?;
        check_id(&record.id, accepted.realm.id())?;
        Ok(accepted)
    }

    fn find(&self, id: &RealmId) -> Option<&RealmRecord> {
        self.realms().iter().find(|record| &record.id == id)
    }

    fn record(&self, id: &RealmId) -> Result<&RealmRecord, RealmOperationError> {
        self.find(id)
            .ok_or_else(|| RealmOperationError::UnknownRealm(id.clone()))
    }

    fn index(&self, id: &RealmId) -> Result<usize, RealmOperationError> {
        self.realms()
            .iter()
            .position(|record| &record.id == id)
            .ok_or_else(|| RealmOperationError::UnknownRealm(id.clone()))
    }

    pub(crate) fn ensure_idle(&self, id: &RealmId) -> Result<(), RealmOperationError> {
        if self.is_running(id) {
            return Err(RealmOperationError::Running(id.clone()));
        }
        Ok(())
    }
}

fn detached_cache(files: &LauncherFiles, id: &RealmId) -> PathBuf {
    files
        .platform()
        .cache()
        .join(format!("{REMOVED_CACHE_PREFIX}{id}"))
}

fn recover_removed_caches(files: &LauncherFiles, realms: &[RealmRecord]) -> io::Result<()> {
    let entries = match fs::read_dir(files.platform().cache()) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let id = name
            .to_str()
            .and_then(|name| name.strip_prefix(REMOVED_CACHE_PREFIX))
            .and_then(|name| name.parse::<RealmId>().ok());
        let Some(id) = id else { continue };
        if realms.iter().any(|realm| realm.id == id) {
            let cache = files.realm_cache(&id)?;
            if !cache.root().try_exists()? {
                fs::rename(entry.path(), cache.root())?;
                continue;
            }
        }
        remove_dir_if_exists(&entry.path())?;
    }
    Ok(())
}

fn remove_dir_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn check_id(expected: &RealmId, actual: &RealmId) -> Result<(), RealmOperationError> {
    if actual == expected {
        return Ok(());
    }
    Err(RealmOperationError::DifferentId {
        expected: expected.clone(),
        actual: actual.clone(),
    })
}

/// Parse the exact bytes that will be stored as the accepted realm file.
pub fn parse_realm(bytes: &[u8], allow_insecure_hosts: bool) -> Result<Realm, RealmOperationError> {
    let realm = parse_realm_fields(bytes, allow_insecure_hosts)?;
    if realm.build_host().is_none() {
        effective_build_host(&realm, compiled_build_host(allow_insecure_hosts).as_ref())?;
    }
    Ok(realm)
}

fn parse_realm_fields(bytes: &[u8], allow_insecure_hosts: bool) -> Result<Realm, RealmOperationError> {
    let realm = Realm::parse(bytes, allow_insecure_hosts)?;
    if realm.name().len() > 64
        || realm.content_keys().is_empty()
        || realm.build_keys().is_some_and(<[TrustedKey]>::is_empty)
        || validate_channel(realm.channel()).is_err()
    {
        return Err(RealmOperationError::InvalidRealmFields);
    }
    Ok(realm)
}

fn compiled_build_host(allow_insecure_hosts: bool) -> Option<BuildHost> {
    match (option_env!("CS_BUILD_URL"), option_env!("CS_BUILD_KEYS")) {
        (Some(url), Some(keys)) => match BuildHost::from_toml(url, keys, allow_insecure_hosts) {
            Ok(host) if !host.keys().is_empty() => Some(host),
            _ => {
                tracing::warn!("invalid compiled-in launcher build host");
                None
            }
        },
        (None, None) => None,
        _ => {
            tracing::warn!(
                "the compiled-in launcher build host requires both CS_BUILD_URL and CS_BUILD_KEYS"
            );
            None
        }
    }
}

fn effective_build_host<'a>(
    realm: &'a Realm,
    default: Option<&'a BuildHost>,
) -> Result<&'a BuildHost, RealmOperationError> {
    realm
        .build_host()
        .or(default)
        .filter(|host| !host.keys().is_empty())
        .ok_or(RealmOperationError::MissingBuildHost)
}

pub fn realm_link_url(link: &str) -> Result<Url, RealmOperationError> {
    let (scheme, rest) = link.split_once("://").ok_or(RealmOperationError::InvalidLink)?;
    if !scheme.eq_ignore_ascii_case("csrealm") {
        return Err(RealmOperationError::InvalidLink);
    }
    let authority_path = rest
        .split(['?', '#'])
        .next()
        .ok_or(RealmOperationError::InvalidLink)?;
    let (authority, path) = authority_path
        .split_once('/')
        .ok_or(RealmOperationError::InvalidLink)?;
    if authority.is_empty()
        || path.split('/').any(str::is_empty)
        || authority_path
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(RealmOperationError::InvalidLink);
    }
    https_url(&format!("https://{authority_path}.csrealm")).map_err(|_| RealmOperationError::InvalidLink)
}

pub(crate) fn https_url(value: &str) -> Result<Url, RealmOperationError> {
    let mut url = Url::parse(value).map_err(|_| RealmOperationError::InvalidUrl)?;
    validate_https(&url)?;
    url.set_fragment(None);
    Ok(url)
}

fn validate_https(url: &Url) -> Result<(), RealmOperationError> {
    if url.scheme() == "https" && url.has_host() && url.username().is_empty() && url.password().is_none() {
        return Ok(());
    }
    Err(RealmOperationError::InvalidUrl)
}

fn fetch(http: &mut dyn HttpClient, source: &Url) -> Result<Vec<u8>, RealmOperationError> {
    let mut url = source.clone();
    for redirects in 0..=MAX_REDIRECTS {
        let response = http
            .get(FetchRequest {
                url: &url,
                max_bytes: MAX_REALM_FILE_BYTES,
                connect_timeout: Duration::from_secs(10),
                idle_timeout: Duration::from_secs(30),
            })
            .map_err(RealmOperationError::Fetch)?;
        match response {
            FetchResponse::Body(bytes) => return Ok(bytes),
            FetchResponse::Redirect(target) => {
                if redirects == MAX_REDIRECTS {
                    break;
                }
                url = url.join(&target).map_err(|_| RealmOperationError::InvalidUrl)?;
                validate_https(&url)?;
                url.set_fragment(None);
            }
        }
    }
    Err(RealmOperationError::RedirectLimit)
}
