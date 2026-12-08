//! Headless client and content updates for a selected, accepted realm.

mod build;
mod control;
mod download;
mod frame;
pub mod launcher;
mod release;

use std::fs;
use std::io;
use std::marker::PhantomData;
use std::num::NonZeroU64;
use std::path::Path;
use std::thread::{self, JoinHandle};

use cs_pack_core::realm::BuildHost;
use cs_pack_core::{AssetKind, Limits, PackageName, Realm, RealmId, ReleaseIdentity, SupportedFormats};
use cs_profile::ApiVersionError;
use semver::Version;
use url::Url;

use crate::cache::RealmCache;
use crate::realms::{Launcher, RealmOperationError};

pub use build::InstalledClient;
pub(crate) use control::UpdateStep;
pub use control::{Progress, UpdateClock, UpdateControl, UpdatePhase};

use build::{BuildCache, CheckedBuild, below};
use download::Downloads;
use release::{Packages, SignedRelease};

#[derive(Debug)]
pub struct ReadyToPlay {
    pub client: InstalledClient,
    pub content: ReleaseIdentity,
    pub recommended: Option<Version>,
    pub offline: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Realm(#[from] RealmOperationError),
    #[error(transparent)]
    Release(#[from] cs_pack_core::ReleaseError),
    #[error(transparent)]
    Signature(#[from] cs_pack_core::SigningError),
    #[error(transparent)]
    Package(#[from] cs_pack_core::Error),
    #[error(transparent)]
    Stack(#[from] cs_pack_core::VerifyReleaseError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("release fetch failed: {reason}")]
    ReleaseFetch { reason: String, unreachable: bool },
    #[error("cannot play offline: {reason}")]
    Offline { reason: Box<UpdateError> },
    #[error("network access is needed to download {0}")]
    NeedsNetwork(&'static str),
    #[error("rollback refused: release {requested} is lower than accepted release {accepted}")]
    Rollback {
        requested: NonZeroU64,
        accepted: NonZeroU64,
    },
    #[error("release {release} was already seen with different bytes")]
    ChangedRelease { release: NonZeroU64 },
    #[error("could not download or verify {asset}: {reason}")]
    Blob { asset: String, reason: String },
    #[error("client {offered} is too old; this realm requires {required}")]
    ClientTooOld {
        offered: Box<Version>,
        required: Box<Version>,
    },
    #[error("client does not support {kind} version {version} for {asset}")]
    UnsupportedFormat {
        asset: String,
        kind: AssetKind,
        version: u32,
    },
    #[error("{package}: {source}")]
    IncompatibleProfileApi {
        package: PackageName,
        source: ApiVersionError,
    },
    #[error("update cancelled")]
    Cancelled,
    #[error("update worker terminated")]
    Worker,
}

impl UpdateError {
    fn unreachable(&self) -> bool {
        matches!(
            self,
            Self::ReleaseFetch {
                unreachable: true,
                ..
            }
        )
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub enum UpdateAction {
    #[default]
    Start,
    /// Call after the player confirms resetting the selected realm/channel.
    ResetReleaseHistory,
}

/// The selected realm and the instance lock remain borrowed until the worker
/// has finished. Dropping the handle cancels and joins the worker.
#[derive(Debug)]
pub struct UpdateTask<'a, T = ReadyToPlay> {
    worker: Worker<T>,
    launcher: PhantomData<&'a mut ()>,
}

#[derive(Debug)]
pub(crate) struct Worker<T> {
    worker: Option<JoinHandle<Result<T, UpdateError>>>,
    control: UpdateControl,
}

impl<T> UpdateTask<'_, T> {
    pub fn control(&self) -> UpdateControl {
        self.worker.control()
    }

    pub fn is_finished(&self) -> bool {
        self.worker.is_finished()
    }

    pub fn wait(self) -> Result<T, UpdateError> {
        self.worker.wait()
    }
}

impl<T> Worker<T> {
    pub fn control(&self) -> UpdateControl {
        self.control.clone()
    }

    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn wait(mut self) -> Result<T, UpdateError> {
        self.worker
            .take()
            .ok_or(UpdateError::Worker)?
            .join()
            .map_err(|_| UpdateError::Worker)?
    }
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.control.cancel();
            let _ = worker.join();
        }
    }
}

#[derive(Debug)]
pub(crate) struct DownloadOffer {
    pub installed: bool,
    pub bytes: u64,
}

#[derive(Debug)]
pub(crate) enum CheckResult {
    Ready(ReadyToPlay),
    Download(DownloadOffer),
}

impl Launcher<'_> {
    pub(crate) fn current_for_play(
        &self,
        id: &RealmId,
    ) -> Result<(InstalledClient, Option<Url>), UpdateError> {
        self.ensure_idle(id)?;
        let accepted = self.accepted_realm_config(id)?;
        let cache = self.files().realm_cache(id)?;
        let builds = BuildCache::new(&self.files().builds(), &accepted.build_host)?;
        let ready = offline(&accepted.realm, &cache, &builds, self.settings().limits)?;
        Ok((ready.client, accepted.realm.crash_url().cloned()))
    }

    pub fn start_update(
        &mut self,
        id: &RealmId,
        action: UpdateAction,
        limits: Limits,
    ) -> Result<UpdateTask<'_>, UpdateError> {
        Ok(UpdateTask {
            worker: self.update_worker(id, action, limits)?,
            launcher: PhantomData,
        })
    }

    pub fn verify_files(
        &mut self,
        id: &RealmId,
        limits: Limits,
    ) -> Result<UpdateTask<'_, ReleaseIdentity>, UpdateError> {
        Ok(UpdateTask {
            worker: self.verify_worker(id, limits)?,
            launcher: PhantomData,
        })
    }

    // UI workers are owned by the model. It cancels and joins the previous
    // worker before switching realms, changing trust, deleting caches or playing.
    pub(crate) fn check_worker(
        &self,
        id: &RealmId,
        limits: Limits,
    ) -> Result<Worker<CheckResult>, UpdateError> {
        let builds = self.files().builds();
        let keep_old = self.has_running_clients();
        self.start_task(id, limits, move |realm, build_host, cache, downloads| {
            let builds = BuildCache::new(&builds, build_host)?;
            run(
                realm,
                cache,
                &builds,
                UpdateAction::Start,
                downloads,
                keep_old,
                true,
            )
        })
    }

    pub(crate) fn update_worker(
        &self,
        id: &RealmId,
        action: UpdateAction,
        limits: Limits,
    ) -> Result<Worker<ReadyToPlay>, UpdateError> {
        let builds = self.files().builds();
        let keep_old = self.has_running_clients();
        self.start_task(id, limits, move |realm, build_host, cache, downloads| {
            let builds = BuildCache::new(&builds, build_host)?;
            match run(realm, cache, &builds, action, downloads, keep_old, false)? {
                CheckResult::Ready(ready) => Ok(ready),
                CheckResult::Download(_) => Err(UpdateError::Worker),
            }
        })
    }

    pub(crate) fn verify_worker(
        &self,
        id: &RealmId,
        limits: Limits,
    ) -> Result<Worker<ReleaseIdentity>, UpdateError> {
        self.start_task(id, limits, move |realm, _, cache, downloads| {
            let release = require_current(cache, realm, limits)?;
            let packages = Packages::load(
                release.manifest.packages(),
                cache,
                limits,
                Some((downloads, realm.content_url(), true)),
            )?;
            downloads.parallel(packages.jobs(cache, realm.content_url(), true, limits)?)?;
            Ok(release.manifest.identity())
        })
    }

    fn start_task<T: Send + 'static>(
        &self,
        id: &RealmId,
        limits: Limits,
        run: impl FnOnce(&Realm, &BuildHost, &RealmCache, &Downloads) -> Result<T, UpdateError> + Send + 'static,
    ) -> Result<Worker<T>, UpdateError> {
        self.ensure_idle(id)?;
        let accepted = self.accepted_realm_config(id)?;
        let cache = self.files().realm_cache(id)?;
        let downloads = Downloads {
            control: UpdateControl::new(self.update_io.clock.clone()),
            settings: self.settings().clone(),
            limits,
            allow_insecure: self.allow_insecure_hosts(),
            http: self.update_io.transport.clone(),
        };
        let control = downloads.control.clone();
        let worker = thread::Builder::new()
            .name("launcher-update".into())
            .spawn(move || {
                let result = run(&accepted.realm, &accepted.build_host, &cache, &downloads);
                downloads.control.phase(UpdatePhase::Finished);
                result
            })?;
        Ok(Worker {
            worker: Some(worker),
            control,
        })
    }
}

fn run(
    realm: &Realm,
    cache: &RealmCache,
    builds: &BuildCache<'_>,
    action: UpdateAction,
    downloads: &Downloads,
    keep_old: bool,
    check_only: bool,
) -> Result<CheckResult, UpdateError> {
    let limits = downloads.limits;
    let release = match SignedRelease::fetch(
        downloads,
        realm.content_url(),
        realm.id(),
        realm.channel(),
        realm.content_keys(),
    ) {
        Ok(release) => release,
        Err(error) if error.unreachable() && matches!(action, UpdateAction::Start) => {
            return offline(realm, cache, builds, limits)
                .map(CheckResult::Ready)
                .map_err(|reason| UpdateError::Offline {
                    reason: Box::new(reason),
                });
        }
        Err(error) => return Err(error),
    };
    release.check_history(cache, matches!(action, UpdateAction::ResetReleaseHistory))?;
    let packages = Packages::load(
        release.manifest.packages(),
        cache,
        limits,
        Some((downloads, realm.content_url(), false)),
    )?;
    let mut jobs = packages.jobs(cache, realm.content_url(), false, limits)?;
    downloads.control.step(UpdateStep::Client);
    let plan = builds.plan(downloads);
    let (mut plan, cached) = match plan {
        Ok(mut plan) => {
            require_version(&release, plan.version())?;
            jobs.append(&mut plan.jobs);
            (Some(plan), None)
        }
        Err(error) if error.unreachable() => {
            let cached = builds
                .cached(limits)?
                .ok_or(UpdateError::NeedsNetwork("a client build"))?;
            require_version(&release, &cached.client.version)?;
            (None, Some(cached))
        }
        Err(error) => return Err(error),
    };
    downloads.control.step(UpdateStep::Content);
    if check_only {
        let current = release::current(cache)?;
        let identity = release.manifest.identity();
        let same_release = current
            .as_ref()
            .is_some_and(|(channel, number)| channel == &identity.channel && number == &identity.release);
        if !same_release || !jobs.is_empty() || plan.as_ref().is_some_and(|plan| plan.requires_install()) {
            let (total, resumed) = downloads.transfer_size(&jobs)?;
            return Ok(CheckResult::Download(DownloadOffer {
                installed: current.is_some(),
                bytes: total.saturating_sub(resumed),
            }));
        }
    }
    downloads.parallel(jobs)?;
    downloads.control.phase(UpdatePhase::Installing);
    downloads.control.step(UpdateStep::Client);
    let client = match (plan.as_mut(), cached) {
        (Some(plan), _) => builds.prepare(plan, limits, keep_old)?,
        (_, Some(client)) => client,
        _ => return Err(UpdateError::Invalid("no client build selected")),
    };
    downloads.control.step(UpdateStep::Content);
    packages.validate(
        &release.manifest,
        cache,
        &client.formats.kinds,
        client.formats.profile_api,
        limits,
    )?;
    packages.require_blobs(cache)?;
    downloads.control.wait()?;
    release.write(cache)?;
    if let Some(plan) = &plan {
        downloads.control.step(UpdateStep::Client);
        builds.accept(plan)?;
        downloads.control.step(UpdateStep::Content);
    }
    release.accept(cache)?;
    if let Some(plan) = &plan {
        builds.cleanup_after(plan, keep_old);
    }
    if let Err(error) = packages.cleanup(cache)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "could not clean up old content blobs");
    }
    Ok(CheckResult::Ready(ready(release, client, false)))
}

fn offline(
    realm: &Realm,
    cache: &RealmCache,
    builds: &BuildCache<'_>,
    limits: Limits,
) -> Result<ReadyToPlay, UpdateError> {
    let release = require_current(cache, realm, limits)?;
    let client = builds
        .cached(limits)?
        .ok_or(UpdateError::NeedsNetwork("a client build"))?;
    require_version(&release, &client.client.version)?;
    let packages = Packages::load(release.manifest.packages(), cache, limits, None)?;
    packages.validate(
        &release.manifest,
        cache,
        &client.formats.kinds,
        client.formats.profile_api,
        limits,
    )?;
    packages.require_blobs(cache)?;
    Ok(ready(release, client, true))
}

fn ready(release: SignedRelease, build: CheckedBuild, offline: bool) -> ReadyToPlay {
    let recommended = &release.manifest.client().recommended;
    ReadyToPlay {
        content: release.manifest.identity(),
        recommended: below(&build.client.version, recommended).then(|| recommended.clone()),
        client: build.client,
        offline,
    }
}

fn require_current(cache: &RealmCache, realm: &Realm, limits: Limits) -> Result<SignedRelease, UpdateError> {
    let release = SignedRelease::current(cache, realm.id(), realm.channel(), realm.content_keys(), limits)?
        .ok_or(UpdateError::NeedsNetwork("a content release"))?;
    release.check_history(cache, false)?;
    Ok(release)
}

fn require_version(release: &SignedRelease, version: &Version) -> Result<(), UpdateError> {
    let minimum = &release.manifest.client().minimum;
    if below(version, minimum) {
        return Err(UpdateError::ClientTooOld {
            offered: Box::new(version.clone()),
            required: Box::new(minimum.clone()),
        });
    }
    Ok(())
}

/// LCH-033 client-side startup check. Uses only the accepted realm and its local
/// cache. The caller supplies the running client's own version and formats.
pub fn check_client_start(
    cache: &RealmCache,
    realm: &Realm,
    version: &Version,
    formats: &SupportedFormats,
    limits: Limits,
) -> Result<ReleaseIdentity, UpdateError> {
    let release = require_current(cache, realm, limits)?;
    require_version(&release, version)?;
    let packages = Packages::load(release.manifest.packages(), cache, limits, None)?;
    packages.validate(&release.manifest, cache, formats, None, limits)?;
    Ok(release.manifest.identity())
}

pub(super) fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) fn remove_dir_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Parser entry points for the launcher's external formats.
#[doc(hidden)]
pub fn fuzz_update_parsers(bytes: &[u8]) {
    let _ = std::str::from_utf8(bytes)
        .ok()
        .and_then(download::parse_content_range);
    let _ = build::parse_formats(bytes, 64 * 1024);
    let _ = crate::realm_record::parse_record(bytes);
    let _ = release::parse_history(bytes);
    let _ = frame::verify_reader(
        bytes,
        bytes.len() as u64,
        cs_pack_core::BlobHash::digest(&[]),
        None,
        1024 * 1024,
        io::sink(),
    );
    let _ = release::parse_current(bytes);
    let _ = build::parse_build_current(bytes);
    let _ = launcher::parse_build_keys(bytes);
}
