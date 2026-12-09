//! The asset entries a [`MeshCache`](super::MeshCache)'s meshes are, when its host has an asset manager (ENG-050,
//! ENG-060, ENG-062, ENG-064).
//!
//! A [`MeshLedger`] makes each mesh an entry of the host's manager, and may take each new entry's load, reading and
//! decoding the mesh ([`MeshLedger::load`]): a [`LoadJob`] the host runs on its worker pool (ENG-040, ENG-042), so
//! the manager marks the entry `loading` when it starts and holds it back as any other load (ENG-051, ENG-065). A
//! ledger that takes none leaves it to the cache's own worker. Either way the cache uploads within the frame's
//! budget. Every request asks the ledger for a [`MeshHold`], which each [`MeshHandle`](super::MeshHandle) of the
//! request carries, so the entry is referenced while any handle lives. The cache gives the entry a [`MeshKeeper`],
//! which keeps the mesh's slot, and with it its GPU vertex and index buffers, alive while the entry exists: after the
//! last handle goes the mesh stays resident for the entry's keep time, and a new request in that time takes it back.
//! When the manager releases the entry, at the end of its keep time or evicted over budget, it drops the keeper, and
//! the GPU buffers are freed. The cache reports each mesh's end: resident with the asset, whose charge is the GPU
//! bytes its buffers were allocated with plus the CPU data it keeps (Q-1657), or failed with its error.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use super::cache::MeshSlot;
use super::{GpuMeshAsset, MeshLoadError};
use crate::resources::{AssetId, LoadJob, Scheduled};

/// The counted reference to a mesh's entry that every handle of one request carries (ENG-050): the entry is
/// referenced while any of them lives.
#[derive(Clone)]
pub struct MeshHold {
    /// Kept, never read: dropping the last clone drops the host's handle.
    _reference: Arc<dyn Any + Send + Sync>,
}

impl MeshHold {
    /// A hold that keeps `reference` (the host's handle to the entry) until the last handle carrying it is dropped.
    pub fn new(reference: impl Any + Send + Sync) -> Self {
        Self {
            _reference: Arc::new(reference),
        }
    }
}

impl fmt::Debug for MeshHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MeshHold")
    }
}

/// What keeps a mesh resident while its entry exists, referenced or not (ENG-062): the cache's slot, with its GPU
/// buffers, or the decoded mesh still waiting for its upload. Dropping the last keeper and the last handle frees them.
pub struct MeshKeeper(Arc<MeshSlot>);

impl MeshKeeper {
    pub(super) fn new(slot: &Arc<MeshSlot>) -> Self {
        Self(Arc::clone(slot))
    }
}

impl fmt::Debug for MeshKeeper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("MeshKeeper").field(&self.0.id).finish()
    }
}

/// A mesh request's entry.
#[derive(Debug)]
pub struct MeshEntry {
    pub hold: MeshHold,
    /// Whether the request made a new entry, whose end the cache must report even when its slot already finished.
    pub new: bool,
}

/// The host's asset manager as the mesh cache sees it (ENG-050). Called on the frame thread only.
pub trait MeshLedger: Send {
    /// A request for mesh `id`, sharing its entry if there is one; `keeper` is kept with the entry until the entry is
    /// released.
    fn request(&mut self, id: &AssetId, keeper: MeshKeeper) -> MeshEntry;

    /// The mesh is resident: its last buffer was written. Its entry is charged [`GpuMeshAsset::charge`], its GPU
    /// buffers and the CPU data it keeps (ENG-060, Q-1657), and holds the textures its materials name (ENG-053).
    fn resident(&mut self, id: &AssetId, asset: &GpuMeshAsset);

    /// The mesh's load failed with `error`; its holders draw nothing (ENG-056).
    fn failed(&mut self, id: &AssetId, error: &MeshLoadError);

    /// The load of mesh `id`'s new entry, just requested: read and decode it (ENG-052, ENG-060). By default the
    /// cache's own worker runs it.
    fn load(&mut self, id: &AssetId, job: LoadJob) -> Scheduled {
        let _ = id;
        Scheduled::Own(job)
    }
}
