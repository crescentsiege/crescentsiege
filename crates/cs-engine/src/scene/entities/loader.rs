//! Outfit loading decisions, apart from the GPU work (ENT-022, ENT-025, ENT-026, ENT-092).
//!
//! The entity scene and the character builder call these; tests drive them with synthetic
//! requests, channels and asset IDs and no device.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    hash::Hash,
    sync::{Arc, Mutex, mpsc},
};

use cs_world::entities::EntityId;
use glam::Vec3;

use super::Revision;
use crate::{
    assets::Result,
    tasks::{
        CompletionSource, Next, Owner, PoolConfig, Stage, Task, TaskClass, TaskId, TaskPool, TaskSender,
    },
};

/// The owner of outfit loads in the pool (ENG-043).
pub(in crate::scene) const OWNER: Owner = Owner("entity outfits");
/// The group of ENT-022's outfit loads, which `entities.load_concurrency` caps (ENG-045, ENG-067).
pub(in crate::scene) const OUTFITS: u32 = 0;
/// The workers of a scene's own pool, for hosts that have no shared one.
const OWN_WORKERS: u8 = 2;

/// Runs the outfit loads as tasks of the host's worker pool (ENG-040, ENG-042), in one group capped at
/// `entities.load_concurrency` (ENG-045). A host with no pool (tests, tools) gets a small pool of the scene's own,
/// started on the first load. Each load answers through its own channel, which [`Loads`] polls.
#[derive(Debug, Default)]
pub(in crate::scene) struct OutfitTasks {
    shared: Option<TaskSender>,
    own: Option<TaskPool>,
    cap: Option<u8>,
    /// The thread each load ran on, for the tests of ENG-040.
    #[cfg(test)]
    pub(in crate::scene) ran_on: Arc<Mutex<Vec<String>>>,
}

impl OutfitTasks {
    pub(in crate::scene) fn new(shared: Option<TaskSender>) -> Self {
        Self {
            shared,
            ..Self::default()
        }
    }

    /// Queues `load` in the outfit group with the class and sort key of ENG-067, after capping the group at
    /// `concurrency`. The result comes back through the returned channel; a load that panics closes it (ENG-049).
    /// A refused submission (ENG-047) is the load's failure. The task's ID cancels it (ENG-046).
    pub(in crate::scene) fn submit<T: Send + 'static>(
        &mut self,
        description: String,
        class: TaskClass,
        key: u64,
        concurrency: u8,
        load: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<(TaskId, mpsc::Receiver<Result<T>>)> {
        let sender = self.sender()?;
        if self.cap != Some(concurrency) {
            sender.set_group_cap(OWNER, OUTFITS, Some(usize::from(concurrency)));
            self.cap = Some(concurrency);
        }
        let (send, task) = mpsc::sync_channel(1);
        #[cfg(test)]
        let ran_on = Arc::clone(&self.ran_on);
        let stage = Stage::new(move || {
            #[cfg(test)]
            ran_on
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(std::thread::current().name().unwrap_or_default().to_owned());
            let _ = send.send(load());
            Next::done(())
        });
        let id = sender.submit(
            Task::new(OWNER, class, description, stage)
                .key(key)
                .group(OUTFITS),
        )?;
        Ok((id, task))
    }

    /// Cancels a load (ENG-046): a queued one never runs, and a running one's result is dropped with its channel.
    pub(in crate::scene) fn cancel(&self, id: TaskId) -> bool {
        match (&self.shared, &self.own) {
            (Some(shared), _) => shared.cancel(id),
            (None, Some(own)) => own.cancel(id),
            (None, None) => false,
        }
    }

    fn sender(&mut self) -> Result<TaskSender> {
        if let Some(shared) = &self.shared {
            return Ok(shared.clone());
        }
        if let Some(own) = &self.own {
            return Ok(own.sender());
        }
        let config = PoolConfig::new(
            OWN_WORKERS,
            PoolConfig::default().task_queue_max(),
            PoolConfig::default().inflight_mib(),
        )
        .map_err(|error| error.to_string())?;
        let own = self.own.insert(TaskPool::start(&config)?);
        Ok(own.sender())
    }

    /// Empties the own pool's completion queue so that it never fills (ENG-047). The loads answer through their
    /// channels, and the pool has already logged a panic (ENG-049), so the completions carry nothing more. A shared
    /// pool's owner drains it.
    pub(in crate::scene) fn drain(&self) {
        if let Some(own) = &self.own {
            while own.try_next().is_some() {}
        }
    }
}

/// The outfit loads of the entity store: what was requested at which revision, and the loads that
/// run off the frame (ENT-022). `T` is what a load produces.
#[derive(Debug)]
pub(in crate::scene) struct Loads<T> {
    requested: BTreeMap<EntityId, Revision>,
    jobs: BTreeMap<EntityId, Job<T>>,
}

#[derive(Debug)]
struct Job<T> {
    revision: Revision,
    task: mpsc::Receiver<Result<T>>,
    /// The pool task, cancelled when its entity leaves the store (ENG-046).
    pool: Option<TaskId>,
}

impl<T> Default for Loads<T> {
    fn default() -> Self {
        Self {
            requested: BTreeMap::new(),
            jobs: BTreeMap::new(),
        }
    }
}

impl<T> Loads<T> {
    /// How many loads may start this frame: `entities.load_concurrency` less the loads still running
    /// and the built characters still uploading (ENT-022).
    pub(in crate::scene) fn slots(&self, concurrency: u8, staged: usize) -> usize {
        usize::from(concurrency).saturating_sub(self.jobs.len() + staged)
    }

    /// Whether the entity needs a load at this revision. A request, finished or failed, is not repeated
    /// until the entity is dressed again or respawned (ENT-025).
    pub(in crate::scene) fn wants(&self, id: EntityId, revision: Revision) -> bool {
        self.requested.get(&id) != Some(&revision) && !self.jobs.contains_key(&id)
    }

    /// Records a request at this revision, whether or not a load starts for it.
    pub(in crate::scene) fn mark(&mut self, id: EntityId, revision: Revision) {
        self.requested.insert(id, revision);
    }

    /// Tracks a load that the pool task `pool` completes through `task`.
    pub(in crate::scene) fn start(
        &mut self,
        id: EntityId,
        revision: Revision,
        task: mpsc::Receiver<Result<T>>,
        pool: Option<TaskId>,
    ) {
        self.jobs.insert(id, Job { revision, task, pool });
    }

    /// Takes the finished loads without waiting for running ones (ENT-022). A task that ended without an
    /// answer, because it panicked or the pool dropped it at quit, gives an `internal` error (ENG-049).
    pub(in crate::scene) fn finished(&mut self) -> Vec<(EntityId, Revision, Result<T>)> {
        let mut done = Vec::new();
        for (id, job) in std::mem::take(&mut self.jobs) {
            let value = match job.task.try_recv() {
                Ok(value) => value,
                Err(mpsc::TryRecvError::Empty) => {
                    self.jobs.insert(id, job);
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err("internal: the outfit load task ended without a result".into())
                }
            };
            done.push((id, job.revision, value));
        }
        done
    }

    /// The loads still running.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(in crate::scene) fn running(&self) -> usize {
        self.jobs.len()
    }

    /// Forgets the requests of entities that left the store, and gives `cancel` the pool tasks of their loads
    /// (ENG-046: the load's last holder is gone). Their loads no longer count against the concurrency.
    pub(in crate::scene) fn retain_requests(
        &mut self,
        mut present: impl FnMut(EntityId) -> bool,
        mut cancel: impl FnMut(TaskId),
    ) {
        self.requested.retain(|&id, _| present(id));
        self.jobs.retain(|&id, job| {
            let stays = present(id);
            if !stays && let Some(task) = job.pool {
                cancel(task);
            }
            stays
        });
    }
}

/// Sorts load candidates by ENT-022's priority: the own entity, then the selection, then by distance from
/// the camera, nearest first. The scene calls it every frame, so the order follows the camera.
pub(in crate::scene) fn load_order<T>(
    candidates: &mut [T],
    key: impl Fn(&T) -> (EntityId, Vec3),
    own: Option<EntityId>,
    selected: Option<EntityId>,
    eye: Vec3,
) {
    let priority = |id| {
        if Some(id) == own {
            0
        } else if Some(id) == selected {
            1
        } else {
            2
        }
    };
    candidates.sort_by(|a, b| {
        let (a, a_position) = key(a);
        let (b, b_position) = key(b);
        priority(a).cmp(&priority(b)).then_with(|| {
            a_position
                .distance_squared(eye)
                .total_cmp(&b_position.distance_squared(eye))
        })
    });
}

/// One asset per asset ID, shared by every character that uses it (ENT-022, REN-003).
pub(in crate::scene) fn shared<K: Eq + Hash + Clone, T, L: Into<Arc<T>>>(
    cache: &mut HashMap<K, Arc<T>>,
    id: &K,
    load: impl FnOnce(&K) -> Result<L>,
) -> Result<Arc<T>> {
    Ok(match cache.entry(id.clone()) {
        std::collections::hash_map::Entry::Occupied(entry) => Arc::clone(entry.get()),
        std::collections::hash_map::Entry::Vacant(entry) => Arc::clone(entry.insert(load(id)?.into())),
    })
}

/// A cached value by key, stamped with its last use. The load runs outside the lock, so loads on different
/// workers do not wait for each other's reads.
pub(in crate::scene) fn cached<K: Ord, V: Clone>(
    cache: &Mutex<BTreeMap<K, (f64, V)>>,
    key: K,
    now: f64,
    load: impl FnOnce(&K) -> Result<V>,
) -> Result<V> {
    let lock = || cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let hit = lock().get_mut(&key).map(|(used, value)| {
        *used = now;
        value.clone()
    });
    if let Some(value) = hit {
        return Ok(value);
    }
    let value = load(&key)?;
    lock().insert(key, (now, value.clone()));
    Ok(value)
}

/// Whether something besides its cache holds the asset.
pub(in crate::scene) fn in_use<T>(asset: &Arc<T>) -> bool {
    Arc::strong_count(asset) > 1
}

/// ENT-026: whether a cached asset stays. One in use is stamped `now` and stays; one whose last user went
/// stays for `keep` seconds after its last use, then is released.
pub(in crate::scene) fn keep_cached(last_used: &mut f64, in_use: bool, now: f64, keep: f64) -> bool {
    if in_use {
        *last_used = now;
        return true;
    }
    now - *last_used < keep
}

/// Whether a swap is due because `entities.swap_timeout` passed while the new outfit still loads and an old
/// model is drawn (ENT-091). It happens once per staged outfit.
pub(in crate::scene) fn timed_swap_due(
    now: f64,
    looks_changed: f64,
    timeout: f64,
    fallen_back: bool,
    old_model: bool,
) -> bool {
    now >= looks_changed + timeout && !fallen_back && old_model
}

/// The state of one built part or plug.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::scene) enum Piece {
    Ready,
    Loading,
    Failed,
}

/// ENT-092: every piece that is not ready becomes its slot's default piece, or is dropped when the slot
/// has none or the default is that piece itself. A failed piece is logged once per asset ID (ENT-025),
/// one still loading is not. Returns whether the outfit changed.
pub(in crate::scene) fn fall_back<'a, V: Clone>(
    pieces: &mut BTreeMap<String, V>,
    defaults: &BTreeMap<String, V>,
    built: impl IntoIterator<Item = (&'a str, &'a str, Piece)>,
    asset_of: impl Fn(&V) -> &str,
    failures: &mut BTreeSet<String>,
    mut log: impl FnMut(&str),
) -> bool {
    let mut changed = false;
    for (slot, asset, piece) in built {
        if piece == Piece::Ready {
            continue;
        }
        if piece == Piece::Failed && failures.insert(asset.to_owned()) {
            log(asset);
        }
        if let Some(default) = defaults.get(slot).filter(|default| asset_of(default) != asset) {
            pieces.insert(slot.to_owned(), default.clone());
        } else {
            pieces.remove(slot);
        }
        changed = true;
    }
    changed
}

/// ITM-077: the wear overlay to load on the part built in `slot`. Only the worn item's part takes the
/// outfit's overlay; a slot default loaded in its place (ENT-092) takes none.
pub(in crate::scene) fn part_overlay<'a>(
    overlays: &'a BTreeMap<String, String>,
    parts: &BTreeMap<String, String>,
    slot: &str,
    built: &str,
) -> Option<&'a str> {
    let overlay = overlays.get(slot)?;
    (parts.get(slot).map(String::as_str) == Some(built)).then_some(overlay.as_str())
}

/// ITM-077 at a timed swap: every part that is not ready falls back to its slot's default (ENT-092), which
/// has no wear overlay, so its slot's overlay goes. Call before [fall_back] changes the parts.
pub(in crate::scene) fn drop_fallen_overlays<'a>(
    overlays: &mut BTreeMap<String, String>,
    built: impl IntoIterator<Item = (&'a str, Piece)>,
) {
    for (slot, piece) in built {
        if piece != Piece::Ready {
            overlays.remove(slot);
        }
    }
}

/// Loads a worn piece, or the slot's default piece when it fails (ENT-092). Each failure is logged once
/// per asset ID (ENT-025); the attempt itself is made for every character, so one entity's failure never
/// keeps another from loading the asset.
pub(in crate::scene) fn load_live_piece<T>(
    id: &str,
    default: Option<&str>,
    failures: &mut BTreeSet<String>,
    mut load: impl FnMut(&str) -> Result<T>,
) -> Option<T> {
    for asset in [Some(id), default.filter(|&asset| asset != id)]
        .into_iter()
        .flatten()
    {
        match load(asset) {
            Ok(value) => return Some(value),
            Err(error) if failures.insert(asset.to_owned()) => {
                tracing::warn!(%asset, %error, "entity outfit piece failed")
            }
            Err(_) => {}
        }
    }
    None
}

#[cfg(test)]
mod tests;
