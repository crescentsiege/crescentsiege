//! Renderer device, frame targets, settings, and shared GPU resources.

pub mod character;
mod colour;
mod device;
pub mod effects;
pub mod hud;
pub mod material;
pub mod mesh;
mod offscreen;
pub mod passes;
pub mod resources;
pub mod settings;
pub mod shading;
pub mod testing;
pub mod texture;
pub mod timing;
pub mod ui;
mod window;
pub mod world;

pub use character::{CharacterDrawer, CharacterError, GpuCharacterPart};
pub use colour::ColourPipeline;
pub use cs_platform::window::RgbaImage;
pub use device::{GpuDevice, RenderError, diagnostic_adapter};
pub use mesh::{
    GpuMesh, GpuMeshAsset, GpuPrimitive, IndexDraw, MeshCache, MeshCacheConfig, MeshDebugDraw, MeshDraw,
    MeshHandle, MeshLoadError, MeshLoadState, MeshProfileSettings, MeshVertexLayout, ProgressiveInstance,
};
pub use offscreen::OffscreenTarget;
pub use settings::{Brightness, Multisampling, ProfileSettings, RenderOptions, RenderSettings};
pub use texture::{
    LoadState, LoadedTextureInfo, TextureAsset, TextureCache, TextureCacheConfig, TextureError, TextureGroup,
    TextureGroups, TextureHandle, TextureQualities, TextureSequenceHandle, TextureViewKind,
};
pub use wgpu::{self, Color};
pub use window::{FrameInfo, FrameResult, FrameScreenshot, WindowRenderer};
