//! Meshes as asset manager entries (ENG-050, ENG-053, ENG-060, ENG-062, ENG-064).
//!
//! cs-render's [`MeshCache`](cs_render::MeshCache) uploads meshes within the frame's upload budget; [`ManagedMeshes`]
//! is the ledger through which each of its meshes is an external entry of the
//! client's [`AssetManager`]: kind `mesh`, charged to the `mesh` budget the GPU bytes its vertex and index buffers
//! were allocated with plus the CPU data it keeps once ready (its document, materials and progressive records;
//! Q-1657), held by the mesh's handles, kept for its keep time once unreferenced, and released (its GPU buffers
//! freed) when that ends, when the budget evicts it, or at once on a zone change or on leaving the world. Its load,
//! read and decoded, is a task of the manager's pool of the entry's class, which marks it `loading`, is held back over
//! budget and is raised by a more urgent request (ENG-040, ENG-042, ENG-051, ENG-065); a request the manager refuses
//! with `limit` has no entry, and its mesh fails unread. Once ready,
//! the entry holds the textures its materials name for its lifetime ([`MeshMaterials`], ENG-053). [`mesh_reader`] is
//! the cache's byte loader over the manager's release: it resolves and reads through the same [`AssetSource`],
//! within PKG-073's largest asset, so a failed read carries ENG-055's reason to the entry.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use cs_formats::mesh::{Material, TextureSource};
use cs_pack_core::{AssetId, AssetKind};
use cs_render::mesh::{GpuMeshAsset, MeshEntry, MeshHold, MeshKeeper, MeshLedger, MeshLoadError};
use cs_render::resources::{LoadJob, Scheduled};
use cs_render::texture::{TextureAsset, TextureCache, TextureGroup};

use super::classes::RequestClasses;
use super::manager::{AssetManager, AssetSource, Failure, ReadLimit, Reason, Request};
use super::textures::{ReadFailures, read_of_kind};

/// The mesh cache's byte loader over `source` (ENG-052): an ID the release lacks fails `missing`, one the manifest
/// declares as another kind `kind` (ENG-050), one over `limit`, PKG-073's largest asset, `limit` (Q-1657), and a read
/// the stored blob's checks refuse its reason. Each failure is noted in `failures` for the ledger.
pub fn mesh_reader(
    source: Arc<dyn AssetSource>,
    failures: ReadFailures,
    limit: ReadLimit,
) -> impl Fn(&AssetId) -> Result<Vec<u8>, Failure> + Send + Sync + 'static {
    move |id| {
        let result = read_of_kind(source.as_ref(), id, AssetKind::Mesh, limit.get());
        failures.note(id, result.as_ref().err());
        result
    }
}

/// The texture asset IDs `material` names, in its stages' order: the first stage's texture or frames, then the
/// second stage's (ENG-053). An ID that does not parse is left out; the scene's own request reports it.
pub(crate) fn material_textures(material: &Material) -> impl Iterator<Item = AssetId> + '_ {
    let first: Vec<&str> = match &material.texture {
        TextureSource::None => Vec::new(),
        TextureSource::Single(id) => vec![id],
        TextureSource::Frames { frames, .. } => frames.iter().filter_map(Option::as_deref).collect(),
    };
    first
        .into_iter()
        .chain(material.texture2.iter().map(|stage| stage.texture.as_str()))
        .filter_map(|id| id.parse().ok())
}

/// The material textures of ready mesh entries, waiting to be requested (ENG-053). The mesh cache tells its ledger a
/// mesh is ready while it uploads, where the texture cache cannot be reached; the host that owns both caches then
/// calls [`Self::hold`], which requests the textures and makes the mesh's entry hold them.
#[derive(Debug, Clone, Default)]
pub struct MeshMaterials(Arc<Mutex<MaterialQueue>>);

#[derive(Debug, Default)]
struct MaterialQueue {
    /// The meshes that became ready, in the order they did, with the textures their materials name.
    ready: Vec<(AssetId, BTreeSet<AssetId>)>,
    /// The texture group (SET-021) each mesh was last requested from, so that its textures are requested from it as
    /// the scene's own requests of them are, and a mesh's hold never raises a texture's quality.
    groups: HashMap<AssetId, Option<TextureGroup>>,
}

impl MeshMaterials {
    fn queue(&self) -> std::sync::MutexGuard<'_, MaterialQueue> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that mesh `id` is requested from texture group `group` (SET-021).
    pub fn requested(&self, id: &AssetId, group: Option<TextureGroup>) {
        self.queue().groups.insert(id.clone(), group);
    }

    fn ready(&self, id: &AssetId, asset: &GpuMeshAsset) {
        let textures: BTreeSet<AssetId> = asset.materials.iter().flat_map(material_textures).collect();
        self.queue().ready.push((id.clone(), textures));
    }

    fn failed(&self, id: &AssetId) {
        self.queue().groups.remove(id);
    }

    /// ENG-053: requests the textures the materials of each mesh that became ready since the last call name, through
    /// `textures` (so they are the same `texture` entries the scenes' requests share), with the class of the mesh's
    /// entry (ENG-067, set on `classes`) and from the group the mesh was requested from, and makes the mesh's entry
    /// hold their handles for its lifetime ([`AssetManager::hold_dependencies`]): they are referenced, and never
    /// evicted, while it exists, and unreferenced when it is released. A mesh whose entry is gone requests nothing.
    /// Returns how many meshes' textures were requested.
    pub fn hold(
        &self,
        manager: &AssetManager,
        textures: &mut TextureCache,
        classes: &RequestClasses,
    ) -> usize {
        let ready = std::mem::take(&mut self.queue().ready);
        let mut held = 0;
        for (mesh, ids) in ready {
            let group = self.queue().groups.remove(&mesh).flatten();
            let Some(class) = manager.entry_class(&mesh, AssetKind::Mesh) else {
                continue;
            };
            if ids.is_empty() {
                continue;
            }
            let previous = textures.set_request_group(group);
            let handles: Vec<TextureAsset> = classes.with(class, || {
                ids.into_iter().map(|id| textures.load_asset(id)).collect()
            });
            textures.set_request_group(previous);
            if manager.hold_dependencies(&mesh, AssetKind::Mesh, Box::new(handles)) {
                held += 1;
            }
        }
        self.queue()
            .groups
            .retain(|id, _| manager.contains(id, AssetKind::Mesh));
        held
    }
}

/// The client's asset manager as a mesh cache's ledger (ENG-050): every mesh the cache is asked for is an external
/// `mesh` entry, requested with the class its [`RequestClasses`] has at the time (ENG-067). A scene's mesh and texture
/// ledgers share one, so a request site's class covers both.
#[derive(Debug)]
pub struct ManagedMeshes {
    manager: AssetManager,
    classes: RequestClasses,
    failures: ReadFailures,
    /// Where a ready mesh's material textures wait for its host to request them (ENG-053); `None` for a ledger
    /// whose meshes hold none.
    materials: Option<MeshMaterials>,
}

impl ManagedMeshes {
    /// A ledger over `manager` whose requests have the class `classes` has at the time, reading the reasons of failed
    /// reads from `failures`, which the cache's [`mesh_reader`] notes.
    pub fn new(manager: AssetManager, classes: RequestClasses, failures: ReadFailures) -> Self {
        Self {
            manager,
            classes,
            failures,
            materials: None,
        }
    }

    /// Makes each mesh that becomes ready queue its material textures on `materials`, for its host to request and
    /// its entry to hold ([`MeshMaterials::hold`], ENG-053).
    pub fn holding_materials(mut self, materials: MeshMaterials) -> Self {
        self.materials = Some(materials);
        self
    }
}

impl MeshLedger for ManagedMeshes {
    fn request(&mut self, id: &AssetId, keeper: MeshKeeper) -> MeshEntry {
        let request = Request::new(id.clone(), AssetKind::Mesh, self.classes.get());
        let (handle, new) = self.manager.request_external(request, Box::new(keeper));
        MeshEntry {
            hold: MeshHold::new(handle),
            new,
        }
    }

    /// ENG-060, Q-1657: the entry is charged the mesh's GPU buffers and the CPU data it keeps; its material textures
    /// are queued for its entry to hold (ENG-053).
    fn resident(&mut self, id: &AssetId, asset: &GpuMeshAsset) {
        self.manager
            .finish_external(id, AssetKind::Mesh, Ok(asset.charge()));
        if let Some(materials) = &self.materials {
            materials.ready(id, asset);
        }
    }

    /// A read's failure keeps the reason its read noted (ENG-055); any other has [`failure_reason`]'s.
    fn failed(&mut self, id: &AssetId, error: &MeshLoadError) {
        let failure = self
            .failures
            .take(id)
            .unwrap_or_else(|| Failure::new(failure_reason(error), format!("{id}: {error}")));
        self.manager.finish_external(id, AssetKind::Mesh, Err(failure));
        if let Some(materials) = &self.materials {
            materials.failed(id);
        }
    }

    /// ENG-042, ENG-065: the entry's load is a task of the manager's pool, held back and raised as any other load
    /// ([`AssetManager::load_external`]); a request refused with `limit` has no entry and is never read.
    fn load(&mut self, id: &AssetId, job: LoadJob) -> Scheduled {
        if !self.manager.contains(id, AssetKind::Mesh) {
            return Scheduled::Refused(job);
        }
        self.manager
            .load_external(id, AssetKind::Mesh, Box::new(move || job.run()));
        Scheduled::Taken
    }
}

/// The reason of a mesh failure its read did not note (ENG-055): a mesh the format refuses, whose buffers exceed the
/// device's limit, or whose buffer write the upload refuses is `invalid`; a worker that panicked or stopped, and a job
/// dropped unrun, are `internal` (ENG-049); a request the manager refused is `limit` (ENG-065).
fn failure_reason(error: &MeshLoadError) -> Reason {
    match error {
        MeshLoadError::Format(_) | MeshLoadError::BufferSize { .. } | MeshLoadError::Upload(_) => {
            Reason::Invalid
        }
        // A loader error the reader did not note is a panic caught on the worker.
        MeshLoadError::Loader(_)
        | MeshLoadError::Disconnected
        | MeshLoadError::Dropped
        | MeshLoadError::Worker(_)
        | MeshLoadError::Budget
        | MeshLoadError::Stalled(_)
        | MeshLoadError::Timeout { .. }
        | MeshLoadError::Render(_) => Reason::Internal,
        MeshLoadError::Refused => Reason::Limit,
    }
}

#[cfg(test)]
mod tests;
