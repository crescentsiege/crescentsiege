//! Errors of the shared glTF layer.

use super::meshopt::MeshoptError;

/// Why a glb file was refused, or could not be written.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum GltfError {
    /// The binary container (header and chunks) is malformed.
    #[error("not a valid glb container: {0}")]
    Container(String),
    /// A count or size above a documented maximum.
    #[error("{what} is {value}; at most {max} allowed")]
    Limit {
        /// What was counted.
        what: &'static str,
        /// The value found.
        value: u64,
        /// The maximum.
        max: u64,
    },
    /// The JSON chunk is not valid JSON or does not follow the glTF schema.
    #[error("glTF JSON: {0}")]
    Json(String),
    /// `extensionsRequired` names an extension the engine does not support (MESH-001).
    #[error("required extension `{0}` is not supported (MESH-001)")]
    UnsupportedExtension(String),
    /// An image embeds its data (MESH-002).
    #[error("images[{0}] embeds image data; CS assets name textures by asset ID instead (MESH-002)")]
    EmbeddedImage(usize),
    /// A glTF rule or a CS rule is broken at a JSON location.
    #[error("{at}: {reason}")]
    Invalid {
        /// JSON path, for example `accessors[3]`.
        at: String,
        /// What is wrong.
        reason: String,
    },
    /// A meshopt-compressed buffer view could not be decoded.
    #[error("bufferViews[{view}]: EXT_meshopt_compression: {error}")]
    Meshopt {
        /// The buffer view.
        view: usize,
        /// The decoder's reason.
        error: MeshoptError,
    },
    /// The writer was given inconsistent input.
    #[error("glb writer: {0}")]
    Write(String),
}

impl GltfError {
    pub(crate) fn invalid(at: impl Into<String>, reason: impl Into<String>) -> Self {
        GltfError::Invalid {
            at: at.into(),
            reason: reason.into(),
        }
    }
}
