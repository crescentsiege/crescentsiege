//! Textures as asset manager entries (ENG-050, ENG-060, ENG-062, ENG-064).
//!
//! cs-render's [`TextureCache`](cs_render::TextureCache) uploads textures within the frame's upload budget;
//! [`ManagedTextures`] is the ledger through which each of its textures is an external entry of the client's
//! [`AssetManager`]: kind `texture`, charged to the `texture` budget the GPU bytes it was allocated with, held by the
//! texture's handles, kept for its keep time once unreferenced, and released (its GPU texture freed) when that ends or
//! when the budget evicts it. A texture sequence (TEX-020) is a `texture` entry too, whose load is its descriptor's
//! read and whose frames are requested with the sequence's class (ENG-053). The cache's jobs run on the manager's pool
//! (ENG-040, ENG-042): each entry's load, read and transcoded (or, for a sequence, read and parsed), as a task of the
//! entry's class that marks it `loading`, and a texture prepared again at another quality as a `normal` task
//! (ENG-066); each is held back over budget and raised by a more urgent request for its entry (ENG-051, ENG-065,
//! Q-1648, Q-1652). A request the manager refuses with `limit` has no entry, and its texture fails unread.
//! [`texture_reader`] is the cache's byte loader over the manager's release: it resolves and reads through the same
//! [`AssetSource`], so a failed read carries ENG-055's reason to the entry. [`HeldTextures`] is a host's set of
//! textures held by ID, each requested once and requested again when a later hold is more urgent, so its entry records
//! the most urgent class (ENG-067).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use cs_pack_core::{AssetId, AssetIdError, AssetKind};
use cs_render::resources::{LoadJob, Scheduled};
use cs_render::texture::{LOAD_DROPPED, TextureEntry, TextureHold, TextureKeeper, TextureLedger};
use cs_render::{TextureAsset, TextureCache};

use super::classes::RequestClasses;
use super::manager::{AssetManager, AssetSource, Failure, ReadLimit, Reason, Request};
use crate::tasks::TaskClass;

/// The reasons of texture reads that failed and whose failures the cache has not reported yet, by asset ID: the
/// loader runs on a worker and the ledger, which reports the failure, on the frame thread.
#[derive(Debug, Clone, Default)]
pub struct ReadFailures(Arc<Mutex<HashMap<AssetId, Failure>>>);

impl ReadFailures {
    pub(super) fn note(&self, id: &AssetId, result: Option<&Failure>) {
        let mut failures = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match result {
            Some(failure) => {
                failures.insert(id.clone(), failure.clone());
            }
            None => {
                failures.remove(id);
            }
        }
    }

    pub(super) fn take(&self, id: &AssetId) -> Option<Failure> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(id)
    }
}

/// The texture cache's byte loader over `source` (ENG-052): an ID the release lacks fails `missing`, one the manifest
/// declares as another kind `kind` (ENG-050), one over `limit`, PKG-073's largest asset, `limit` (Q-1657), and a read
/// the stored blob's checks refuse its reason. Each failure is noted in `failures` for the ledger.
pub fn texture_reader(
    source: Arc<dyn AssetSource>,
    failures: ReadFailures,
    limit: ReadLimit,
) -> impl Fn(&AssetId) -> Result<Vec<u8>, Failure> + Send + Sync + 'static {
    move |id| {
        let result = read_of_kind(source.as_ref(), id, AssetKind::Texture, limit.get());
        failures.note(id, result.as_ref().err());
        result
    }
}

/// Reads `id` through `source` as `kind` (ENG-052): an ID the release lacks fails `missing`, one the manifest declares
/// as another kind `kind`, one over `max_bytes` `limit` before it is read (Q-1657), and a read the stored blob's
/// checks refuse its reason.
pub(crate) fn read_of_kind(
    source: &dyn AssetSource,
    id: &AssetId,
    expected: AssetKind,
    max_bytes: u64,
) -> Result<Vec<u8>, Failure> {
    let resolved = source.resolve(id)?;
    if let Some(kind) = resolved.kind
        && kind != expected
    {
        return Err(Failure::new(
            Reason::Kind,
            format!("{id} is {kind}, expected {expected}"),
        ));
    }
    if let Some(size) = resolved.size
        && size > max_bytes
    {
        return Err(super::manager::too_large(id, size, max_bytes));
    }
    source.read_asset(id, max_bytes)
}

/// The client's asset manager as a texture cache's ledger (ENG-050): every texture the cache is asked for is an
/// external `texture` entry, requested with the class its [`RequestClasses`] has at the time (ENG-067).
#[derive(Debug)]
pub struct ManagedTextures {
    manager: AssetManager,
    classes: RequestClasses,
    failures: ReadFailures,
}

impl ManagedTextures {
    /// A ledger over `manager` whose requests have `class` until [`Self::classes`] changes it, reading the reasons of
    /// failed reads from `failures`, which the cache's [`texture_reader`] notes. The cache's jobs run on `manager`'s
    /// pool.
    pub fn new(manager: AssetManager, class: TaskClass, failures: ReadFailures) -> Self {
        Self {
            manager,
            classes: RequestClasses::new(class),
            failures,
        }
    }

    /// The class the ledger's requests have, for the code that knows the need it requests for.
    pub fn classes(&self) -> RequestClasses {
        self.classes.clone()
    }
}

impl TextureLedger for ManagedTextures {
    fn request(&mut self, id: &AssetId, keeper: TextureKeeper) -> TextureEntry {
        let request = Request::new(id.clone(), AssetKind::Texture, self.classes.get());
        let (handle, new) = self.manager.request_external(request, Box::new(keeper));
        TextureEntry {
            hold: TextureHold::new(handle),
            new,
        }
    }

    /// ENG-053: a sequence's frame is requested as the sequence's dependency, with the sequence entry's class, its
    /// most urgent asked for (ENG-067), so a frame requested again when the sequence is raised is raised with it
    /// (Q-1648). A sequence that names itself as a frame, or that a frame's sequence names back, closes a dependency
    /// cycle: the frame's request is refused with `dependency` and the sequence, unless already ready, fails with it.
    fn request_frame(&mut self, sequence: &AssetId, id: &AssetId, keeper: TextureKeeper) -> TextureEntry {
        let request = Request::new(id.clone(), AssetKind::Texture, self.classes.get())
            .dependency_of(sequence.clone(), AssetKind::Texture);
        let (handle, new) = self.manager.request_external(request, Box::new(keeper));
        TextureEntry {
            hold: TextureHold::new(handle),
            new,
        }
    }

    fn resident(&mut self, id: &AssetId, bytes: u64) {
        self.manager.finish_external(id, AssetKind::Texture, Ok(bytes));
    }

    /// A read's failure keeps the reason its read noted; anything else the cache refused is `invalid` (the format's
    /// or the device's refusal), or `internal` for a job that panicked or was dropped unrun (ENG-049, ENG-055).
    fn failed(&mut self, id: &AssetId, error: &str) {
        let failure = self.failures.take(id).unwrap_or_else(|| {
            let reason = if error.starts_with("worker panicked") || error == LOAD_DROPPED {
                Reason::Internal
            } else {
                Reason::Invalid
            };
            Failure::new(reason, format!("{id}: {error}"))
        });
        self.manager.finish_external(id, AssetKind::Texture, Err(failure));
    }

    /// ENG-042, ENG-065: the entry's load is a task of the manager's pool, held back and raised as any other load
    /// ([`AssetManager::load_external`]); a request refused with `limit` has no entry and is never read.
    fn load(&mut self, id: &AssetId, job: LoadJob) -> Scheduled {
        if !self.manager.contains(id, AssetKind::Texture) {
            return Scheduled::Refused(job);
        }
        self.manager
            .load_external(id, AssetKind::Texture, Box::new(move || job.run()));
        Scheduled::Taken
    }

    /// ENG-066, ENG-065: a preparation at another quality is a `normal` task of the manager's pool for the texture's
    /// entry, held back over budget and raised by a more urgent request for the entry as its load would be
    /// ([`AssetManager::run_external`]). Without an entry, or refused by the pool, the job is dropped, and the texture
    /// keeps its current version.
    fn prepare_again(&mut self, id: &AssetId, job: LoadJob) -> Option<LoadJob> {
        self.manager.run_external(
            id,
            AssetKind::Texture,
            TaskClass::Normal,
            "quality change",
            Box::new(move || job.run()),
        );
        None
    }

    /// ENG-085: a texture whose file changed is read and prepared again as a `high` task for its entry
    /// ([`AssetManager::run_external`]); without an entry the job is dropped and the texture keeps what it has.
    fn reload(&mut self, id: &AssetId, job: LoadJob) -> Option<LoadJob> {
        self.manager.run_external(
            id,
            AssetKind::Texture,
            TaskClass::High,
            "reload",
            Box::new(move || job.run()),
        );
        None
    }
}

/// Textures a host holds by ID, such as the UI's: each is requested once, with the class of its first hold, and
/// requested again when a later hold is more urgent, so its entry records the most urgent class asked for (ENG-067).
/// The texture is the same: the new request shares the cache's slot and the manager's entry.
#[derive(Debug, Default)]
pub struct HeldTextures(BTreeMap<String, Held>);

#[derive(Debug)]
struct Held {
    texture: TextureAsset,
    /// The most urgent class the texture was requested with.
    class: TaskClass,
}

impl HeldTextures {
    /// Holds texture `id` from `cache`, whose ledger's requests take their class from `classes`: requested as `class`
    /// when it is not held yet or was held with a less urgent class, so its entry is raised to `class`; held as it is
    /// otherwise. [`Self::get`] then has it.
    pub fn hold(
        &mut self,
        cache: &mut TextureCache,
        classes: &RequestClasses,
        id: &str,
        class: TaskClass,
    ) -> Result<(), AssetIdError> {
        if self.0.get(id).is_none_or(|held| class < held.class) {
            let asset = id.parse()?;
            let texture = classes.with(class, || cache.load_asset(asset));
            self.0.insert(id.to_owned(), Held { texture, class });
        }
        Ok(())
    }

    /// The texture held as `id`, if it is.
    pub fn get(&self, id: &str) -> Option<&TextureAsset> {
        self.0.get(id).map(|held| &held.texture)
    }

    /// Stops holding texture `id`.
    pub fn remove(&mut self, id: &str) -> Option<TextureAsset> {
        self.0.remove(id).map(|held| held.texture)
    }
}

#[cfg(test)]
#[cfg(feature = "gpu")]
mod tests;
