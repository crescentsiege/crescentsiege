//! Documented maxima of the shared glTF layer. Every count and size is checked against these before
//! anything sized by it is allocated (PKG-073, ARCH-121). The array maxima are fixed; the byte limits are
//! configurable through [`Limits`].

/// Largest glb file (PKG-073 default for the largest asset): 256 MiB.
pub const DEFAULT_MAX_GLB_BYTES: u64 = 256 * 1024 * 1024;
/// Largest total of decoded data: meshopt-decoded buffer views together, and the output of any single
/// accessor read: 256 MiB.
pub const DEFAULT_MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;
/// Largest JSON chunk: 16 MiB.
pub const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
/// Most JSON values in the JSON chunk (counted as `{`, `[`, `,` and `:` outside strings): 500,000.
pub const MAX_JSON_VALUES: usize = 500_000;
/// Most nodes.
pub const MAX_NODES: usize = 65_536;
/// Most meshes.
pub const MAX_MESHES: usize = 65_536;
/// Most primitives, over all meshes together.
pub const MAX_PRIMITIVES: usize = 65_536;
/// Most attributes on one primitive.
pub const MAX_ATTRIBUTES: usize = 64;
/// Most accessors.
pub const MAX_ACCESSORS: usize = 262_144;
/// Most elements in one accessor, so most vertices in one primitive and most indices in one primitive:
/// 2^24.
pub const MAX_ACCESSOR_COUNT: u32 = 1 << 24;
/// Most vertices in one primitive (the accessor maximum).
pub const MAX_VERTICES: u32 = MAX_ACCESSOR_COUNT;
/// Most buffer views.
pub const MAX_BUFFER_VIEWS: usize = 262_144;
/// Most buffers (the BIN chunk plus `EXT_meshopt_compression` fallback buffers).
pub const MAX_BUFFERS: usize = 16;
/// Most materials.
pub const MAX_MATERIALS: usize = 65_536;
/// Most skins.
pub const MAX_SKINS: usize = 65_536;
/// Most joints in one skin.
pub const MAX_JOINTS: usize = 65_536;
/// Most animations.
pub const MAX_ANIMATIONS: usize = 65_536;
/// Most channels, and most samplers, in one animation.
pub const MAX_CHANNELS: usize = 65_536;
/// Most scenes.
pub const MAX_SCENES: usize = 65_536;
/// Most entries in `images` (which are otherwise ignored, MESH-002).
pub const MAX_IMAGES: usize = 65_536;
/// Most names in `extensionsUsed` and in `extensionsRequired`.
pub const MAX_EXTENSION_NAMES: usize = 64;

/// Configurable byte limits of the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest glb file accepted, in bytes.
    pub max_glb_bytes: u64,
    /// Largest total of meshopt-decoded buffer views, and largest output of one accessor read, in bytes.
    pub max_decoded_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_glb_bytes: DEFAULT_MAX_GLB_BYTES,
            max_decoded_bytes: DEFAULT_MAX_DECODED_BYTES,
        }
    }
}
