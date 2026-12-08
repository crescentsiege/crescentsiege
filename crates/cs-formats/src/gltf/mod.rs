//! The shared glTF 2.0 binary (`.glb`) layer every glb-based CS format builds on: meshes, shapes,
//! skeletons, animations and parts (spec/specs/14-meshes.md §1, MESH-001 to MESH-004; specs/15).
//!
//! - [`Gltf`] reads a glb strictly: container and chunk checks, documented maxima on every count and size
//!   before allocating ([`limits`], PKG-073), the JSON schema of the subset the engine supports, refusal of
//!   any required extension outside [`SUPPORTED_EXTENSIONS`] (MESH-001) and of embedded images (MESH-002),
//!   every index and byte range, triangle-list primitives with `u16`/`u32` indices (MESH-007), and the
//!   node hierarchy. `KHR_mesh_quantization` and `EXT_meshopt_compression` are decoded transparently:
//!   [`Gltf::accessor_data`], [`Gltf::read_f32`], [`Gltf::read_vec`] and [`Gltf::read_u32`] return plain
//!   typed values.
//! - [`Document`] and its parts are the typed model of nodes, meshes, primitives, accessors, skins,
//!   animations and materials. Extension objects stay raw JSON ([`Extensions`], [`json::Value`]) for each
//!   format to read.
//! - [`write_glb`] and [`GlbBuilder`] write deterministic glb files, optionally meshopt-compressed
//!   ([`meshopt`] holds the pure-Rust codec).
//!
//! Documented in `docs/formats/gltf.md`. A change to this API or to the files it writes is a format change
//! (ARCH-012).

mod accessor;
mod container;
mod error;
pub mod json;
pub mod limits;
pub mod meshopt;
mod model;
mod read;
mod validate;
mod write;

pub use accessor::AccessorData;
pub use error::GltfError;
pub use limits::{Limits, MAX_ACCESSOR_COUNT, MAX_VERTICES};
pub use model::{
    Accessor, Animation, AnimationSampler, Asset, Buffer, BufferView, Channel, ChannelTarget, ComponentType,
    Document, ElementType, Extensions, Interpolation, MODE_TRIANGLES, Material, Mesh, Node, Primitive, Scene,
    Skin, Sparse, SparseIndices, SparseValues, TARGET_ARRAY_BUFFER, TARGET_ELEMENT_ARRAY_BUFFER, TargetPath,
};
pub use read::Gltf;
pub use write::{AccessorSpec, Compression, GENERATOR, GlbBuilder, ViewKind, write_glb};

/// `KHR_mesh_quantization`.
pub const KHR_MESH_QUANTIZATION: &str = "KHR_mesh_quantization";
/// `EXT_meshopt_compression`.
pub const EXT_MESHOPT_COMPRESSION: &str = "EXT_meshopt_compression";
/// `KHR_lights_punctual`.
pub const KHR_LIGHTS_PUNCTUAL: &str = "KHR_lights_punctual";
/// `CS_progressive_mesh` (MESH-010), on a primitive.
pub const CS_PROGRESSIVE_MESH: &str = "CS_progressive_mesh";
/// `CS_material` (MESH-020), on a material.
pub const CS_MATERIAL: &str = "CS_material";
/// `CS_collision` (MESH-030), on a primitive.
pub const CS_COLLISION: &str = "CS_collision";
/// `CS_shape` (MESH-040), on a shape's root node.
pub const CS_SHAPE: &str = "CS_shape";
/// `CS_part` (MESH-042), on a shape part's node.
pub const CS_PART: &str = "CS_part";
/// `CS_joint` (CHR-003), on a joint node.
pub const CS_JOINT: &str = "CS_joint";
/// `CS_timeline` (CHR-010), on an animation.
pub const CS_TIMELINE: &str = "CS_timeline";
/// `CS_part_skin` (CHR-021), on a character part.
pub const CS_PART_SKIN: &str = "CS_part_skin";

/// The extensions a file may require (MESH-001): the two compression extensions, punctual lights and the
/// CS extensions of specs/14 and specs/15. A file requiring anything else is refused. Extensions that are
/// only used (not required) are allowed and ignored by the engine.
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    KHR_MESH_QUANTIZATION,
    EXT_MESHOPT_COMPRESSION,
    KHR_LIGHTS_PUNCTUAL,
    CS_PROGRESSIVE_MESH,
    CS_MATERIAL,
    CS_COLLISION,
    CS_SHAPE,
    CS_PART,
    CS_JOINT,
    CS_TIMELINE,
    CS_PART_SKIN,
];
