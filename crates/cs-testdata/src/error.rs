//! Errors returned while generating the synthetic test package.

use std::io;
use std::path::PathBuf;

/// Failure while generating or writing the synthetic package.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Filesystem error while creating directories or writing a file.
    #[error("I/O error at {path:?}: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: io::Error,
    },
    /// A texture could not be encoded or validated.
    #[error("texture {asset_id}: {source}")]
    Texture {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying format error.
        #[source]
        source: cs_formats::texture::Error,
    },
    /// A texture sequence failed validation.
    #[error("texture sequence {asset_id}: {source}")]
    TextureSequence {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying sequence error.
        #[source]
        source: cs_formats::texture::sequence::Error,
    },
    /// A glTF container failed to build or validate.
    #[error("glTF {asset_id}: {source}")]
    Gltf {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying glTF error.
        #[source]
        source: cs_formats::gltf::GltfError,
    },
    /// A mesh or collision mesh failed validation.
    #[error("mesh {asset_id}: {source}")]
    Mesh {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying mesh error.
        #[source]
        source: cs_formats::mesh::MeshError,
    },
    /// A shape failed to build or validate.
    #[error("shape {asset_id}: {source}")]
    Shape {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying shape error.
        #[source]
        source: cs_formats::shape::ShapeError,
    },
    /// A skeleton failed to build or validate.
    #[error("skeleton {asset_id}: {source}")]
    Skeleton {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying skeleton error.
        #[source]
        source: cs_formats::character::SkeletonError,
    },
    /// An animation timeline failed to build or validate.
    #[error("timeline {asset_id}: {source}")]
    Timeline {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying timeline error.
        #[source]
        source: cs_formats::character::TimelineError,
    },
    /// A clip table failed to build or validate.
    #[error("clips {asset_id}: {source}")]
    Clips {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying clip error.
        #[source]
        source: cs_formats::character::ClipsError,
    },
    /// A skinned character part failed to build or validate.
    #[error("part {asset_id}: {source}")]
    Part {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying part error.
        #[source]
        source: cs_formats::character::part::PartError,
    },
    /// A plug or character descriptor failed validation.
    #[error("descriptor {asset_id}: {source}")]
    Descriptor {
        /// Asset ID being generated.
        asset_id: String,
        /// Underlying descriptor error.
        #[source]
        source: cs_formats::character::plug::DescError,
    },
    /// A profile file or table schema failed validation.
    #[error("profile/table {asset_id}: {message}")]
    ProfileOrTable {
        /// Asset ID being generated.
        asset_id: String,
        /// Diagnostic message.
        message: String,
    },
}
