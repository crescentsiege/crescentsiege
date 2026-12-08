//! Readers, writers and validators for every Crescent Siege content format (normative crate).
//!
//! - [`csb`]: the CSB container shared by binary formats (PKG-100 to PKG-102).
//! - [`table`]: data tables (spec 11), format version [`table::FORMAT_VERSION`], layout in
//!   `docs/formats/table.md`.
//! - [`gltf`]: the shared glTF 2.0 binary layer of every glb-based kind (spec 14 §1), documented in
//!   `docs/formats/gltf.md`.
//! - [`mesh`]: `mesh` assets (spec 14 §2 to §4), format version [`mesh::FORMAT_VERSION`], documented in
//!   `docs/formats/mesh.md`.
//!
//! Must build without GPU, windowing or audio dependencies (ARCH-010). Any change to the public interface
//! or file output is a format change (ARCH-012): bump the format version and record it in `CHANGELOG.md`.

pub mod admitted;
pub mod audio;
pub mod character;
pub mod csb;
pub mod cursor;
pub mod effect;
pub mod environment;
pub mod events;
pub mod font;
pub mod gltf;
pub mod layout;
pub mod mesh;
pub mod shape;
pub mod strings;
pub mod table;
pub mod terrain;
pub mod texture;
pub mod walk;
pub mod zone;
pub mod zone_server;
