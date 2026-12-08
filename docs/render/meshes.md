# GPU meshes

`cs_render::mesh` streams the decoded geometry of a mesh glb and shares it by asset ID
(MESH-005, MESH-007, REN-003). The format and collapse rules are in
[Mesh format](../formats/mesh.md).

## Loading and drawing

Create a `MeshCache` on the render device with an asset byte loader
(`Fn(&AssetId) -> Result<Vec<u8>, E> + Send + Sync + 'static`). A client can wrap its
package resolver. `MeshCacheConfig::from_settings` inherits the renderer's upload
budget. Call `load(id)` for each user of the asset and keep its `MeshHandle` while
drawing it. Call `upload_frame()` before recording draws and submit on the cache's
queue. The call returns the number of uploaded bytes, including index padding.
It can stream a single buffer across multiple frames.

One worker loads, validates and packs mesh data. The render thread uploads it in
4-byte-aligned chunks. `MeshHandle::asset()` becomes available when all chunks
have been queued. An unavailable asset can be skipped for the frame. A failed
load exposes its error through `MeshHandle::error()`. The cache holds weak
references, so dropping the last handle cancels pending uploads and releases
its buffers. `prune()` removes expired keys.

`GpuMeshAsset` has the glTF document, classic material records and GPU primitives
in document order. Each mesh and primitive exposes its full-detail, mesh-local
bounds (MESH-016). The caller supplies the node and world transforms using glTF's
right-handed, Y-up conventions (ARCH-111).

`GpuPrimitive::draw()` gives the vertex buffer, active vertex range and optional
index buffer, index format and draw range. The index format preserves the
glTF accessor's width. For a non-indexed primitive, use the vertex range with
`draw`. `MeshDraw::encode` binds vertex slot 0 and records a single draw with
the caller's pipeline and bindings. A shared progressive primitive gives the
lowest-detail draw. Each progressive object can instead draw its own instance
as below.

## Vertex layout

Use `MeshVertexLayout::LAYOUT` for an interleaved buffer with an 84-byte stride.
The values are the decoded accessors, including the output of meshopt and glTF
quantisation decoding. Integer joint IDs remain integers. The document's
primitive attributes identify which fields were present in the glb.

| Location | Byte offset | Attribute | GPU format | Default when absent |
| --- | --- | --- | --- | --- |
| 0 | 0 | `POSITION` | `Float32x3` | Required |
| 1 | 12 | `NORMAL` | `Float32x3` | (0, 0, 1) |
| 2 | 24 | `_CS_NORMAL_SCALE` | `Float32` | 1 |
| 3 | 28 | `TEXCOORD_0` | `Float32x2` | (0, 0) |
| 4 | 36 | `TEXCOORD_1` | `Float32x2` | (0, 0) |
| 5 | 44 | `COLOR_0` | `Float32x4` | (1, 1, 1, 1) |
| 6 | 60 | `JOINTS_0` | `Uint16x4` | (0, 0, 0, 0) |
| 7 | 68 | `WEIGHTS_0` | `Float32x4` | (0, 0, 0, 0) |

## Progressive detail

Create a `ProgressiveInstance` from a ready handle and the document's mesh and
primitive indices. Instances retain a handle to the shared asset and share its
vertex buffer. Each instance starts with its own GPU copy of the lowest-detail
indices and its own active counts and step cursor.

Each frame, pass the camera distance or the scene's scaled detail value to
`set_distance`. It uses the format's MESH-014 function directly. `set_target`
queues an explicit vertex count. `update(queue)` applies the collapse or
refinement steps and writes only changed aligned index ranges on the render
device's queue. For 16-bit indices a write can contain an adjacent unchanged
index because GPU queue writes are 4-byte aligned.

To include LOD patches in the streaming budget, subtract `upload_frame()`'s
return value and pass the remaining bytes to `update_budgeted(queue, bytes)`
for each instance, subtracting its returned byte count before the next one.
A partial transition has no draw bindings until its last write is queued. The
latest target received during a partial transition is applied after it completes.

Add `cs_render::mesh::register_profile` alongside
`cs_render::settings::register_profile` in the profile schema registrars. Read
`MeshProfileSettings::from_profile` and use `opaque_draw(settings)` for the
opaque pass. A progressive draw needs an active index count strictly above
`render.min_opaque_indices` (default 0, MESH-015). `draw()` exposes the active
ranges for other passes.

For off-screen tests, `MeshDebugDraw` is a flat-colour, counter-clockwise
triangle pipeline. Supply a column-major clip-from-mesh matrix, a flat colour
in the target's working colour space, and the desired primitive or instance's
draw bindings.

Run the mesh GPU acceptance tests on Vulkan with
`WGPU_BACKEND=vulkan cargo test -p cs-render --test mesh_gpu -- --nocapture`.
For software Vulkan, set `VK_ICD_FILENAMES` to the installed lavapipe ICD
manifest before running the command.
