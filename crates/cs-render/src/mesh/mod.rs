//! Shared GPU mesh assets and per-instance progressive detail.

mod cache;
mod debug;
mod layout;
mod ledger;
pub(crate) use layout::pack_vertices;
mod memory;
mod profile;
mod progressive;

use std::ops::Range;
use std::sync::Arc;

use cs_formats::gltf::Document;
use cs_formats::mesh::{Bounds, Material, ProgressiveMesh};

pub use cache::{MeshCache, MeshCacheConfig, MeshHandle, MeshLoadError, MeshLoadState};
pub use debug::MeshDebugDraw;
pub use layout::MeshVertexLayout;
pub use ledger::{MeshEntry, MeshHold, MeshKeeper, MeshLedger};
pub use memory::{document_bytes, material_bytes, materials_bytes, progressive_bytes};
pub use profile::{MeshProfileSettings, register_profile};
pub use progressive::ProgressiveInstance;

/// A glb's shared GPU geometry and its scene and material metadata, in document order.
#[derive(Debug)]
pub struct GpuMeshAsset {
    pub document: Document,
    pub meshes: Vec<GpuMesh>,
    pub materials: Vec<Material>,
    /// [`Self::cpu_bytes`], counted on the worker that prepared it.
    cpu_bytes: u64,
}

impl GpuMeshAsset {
    /// The CPU memory it keeps once ready (ENG-060, Q-1657): its own value, its document, its materials, its meshes'
    /// and primitives' records and their progressive records. The staging data its upload wrote and freed is not
    /// counted, and it keeps no other CPU copy of its geometry.
    pub fn cpu_bytes(&self) -> u64 {
        self.cpu_bytes
    }

    /// What its asset entry is charged (ENG-060, Q-1657): the GPU memory its buffers were allocated with and the CPU
    /// memory it keeps.
    pub fn charge(&self) -> u64 {
        self.gpu_bytes().saturating_add(self.cpu_bytes)
    }

    /// The GPU memory its vertex and index buffers were allocated with, padding included (ENG-060).
    pub fn gpu_bytes(&self) -> u64 {
        self.meshes
            .iter()
            .flat_map(|mesh| &mesh.primitives)
            .map(|primitive| {
                primitive.vertex_buffer.size()
                    + primitive
                        .indices
                        .as_ref()
                        .map_or(0, |indices| indices.buffer.size())
            })
            .sum()
    }
}

/// One glTF mesh, with full-detail bounds in mesh-local coordinates (MESH-016).
#[derive(Debug)]
pub struct GpuMesh {
    pub bounds: Bounds,
    pub primitives: Vec<GpuPrimitive>,
}

/// Shared geometry of a triangle-list primitive (MESH-005, MESH-007).
#[derive(Debug)]
pub struct GpuPrimitive {
    pub bounds: Bounds,
    pub material: Option<usize>,
    vertex_buffer: wgpu::Buffer,
    vertex_count: u32,
    indices: Option<GpuIndices>,
    progressive: Option<Arc<ProgressiveMesh>>,
}

#[derive(Debug)]
struct GpuIndices {
    buffer: wgpu::Buffer,
    format: wgpu::IndexFormat,
    count: u32,
}

impl GpuPrimitive {
    pub fn progressive_mesh(&self) -> Option<&ProgressiveMesh> {
        self.progressive.as_deref()
    }

    /// The shared draw, at lowest detail for a progressive primitive.
    pub fn draw(&self) -> MeshDraw<'_> {
        let vertices = self
            .progressive_mesh()
            .map_or(self.vertex_count, ProgressiveMesh::min_vertices);
        MeshDraw {
            vertex_buffer: &self.vertex_buffer,
            vertices: 0..vertices,
            indices: self.indices.as_ref().map(|indices| IndexDraw {
                buffer: &indices.buffer,
                format: indices.format,
                range: 0..self
                    .progressive_mesh()
                    .map_or(indices.count, ProgressiveMesh::min_indices),
            }),
        }
    }
}

/// Geometry bindings and active ranges for a single primitive.
#[derive(Debug, Clone)]
pub struct MeshDraw<'a> {
    pub vertex_buffer: &'a wgpu::Buffer,
    pub vertices: Range<u32>,
    pub indices: Option<IndexDraw<'a>>,
}

/// Index binding and active draw range. The allocated buffer can also contain inactive indices.
#[derive(Debug, Clone)]
pub struct IndexDraw<'a> {
    pub buffer: &'a wgpu::Buffer,
    pub format: wgpu::IndexFormat,
    pub range: Range<u32>,
}

impl MeshDraw<'_> {
    /// Binds vertex slot 0 and draws one instance with the caller's bound pipeline and resources.
    pub fn encode(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        if let Some(indices) = &self.indices {
            pass.set_index_buffer(indices.buffer.slice(..), indices.format);
            pass.draw_indexed(indices.range.clone(), 0, 0..1);
        } else {
            pass.draw(self.vertices.clone(), 0..1);
        }
    }
}
