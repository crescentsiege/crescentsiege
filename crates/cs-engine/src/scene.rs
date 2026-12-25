//! Shared world, character and preview scene assembly (ARCH §2, ENG-013).
//!
//! Use [`WorldScene::enter`] to stage and enter a zone, [`Character::load_outfit`]
//! to assemble a dressed character, and [`SceneRenderer`] to prepare standalone
//! object draws. The caller drives input, simulation steps and presentation.

mod benchmark;
pub mod camera;
pub mod character;
mod debug_draw;
mod draw;
pub mod entities;
mod geometry;
mod world;

pub use benchmark::{BenchFrame, CpuStage, CpuTimings};
pub use character::Character;
pub use debug_draw::{DebugViews, LineDrawer, Lines};
pub(crate) use draw::CharacterEffects;
pub use draw::{CLEAR, CharacterUi, Object, ObjectDraws, Placement, Preview, SceneRenderer, View};
pub use geometry::mesh_node_matrix;
pub use world::{
    CaptureWorld, CharacterShadows, EffectPreload, EffectState, PreloadProgress, PreparedEffects,
    WorldCharacterDraw, WorldControlEdits, WorldControlState, WorldControls, WorldEffects, WorldEntry,
    WorldFrame, WorldScene, camera_at, zones_for_release,
};
