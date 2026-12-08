//! Effect bundles, effect plugs and glows (specs/19 §2 to §4).
//!
//! Record lengths, reserved bytes and counts (`part_count`, `frame_count`, `key_count`) belong
//! to the wire format. The model uses the corresponding collections and typed part variants.

use crate::mesh::BlendFactor;

mod descriptor;
pub mod glow;
pub mod plug;
mod read;
mod validate;
mod write;

pub use descriptor::{DescriptorError, MAX_DESCRIPTOR_BYTES};
pub use read::read;
pub use validate::{Asset, Error, ReferenceError, ReferenceScope, validate, validate_with_refs};
pub use write::write;

/// The manifest and CSB format version.
pub const FORMAT_VERSION: u16 = 1;
pub const BUNDLE_SUFFIX: &str = ".cseffect";
pub const PLUG_SUFFIX: &str = ".csfxplug";
pub const GLOW_SUFFIX: &str = ".csglow";
pub const SOURCE_SUFFIX: &str = ".effect.toml";

const MAGIC: u8 = b'E';
const HEAD: crate::csb::Tag = *b"HEAD";
const PART: crate::csb::Tag = *b"PART";
const MAX_PARTS: usize = 32;
const MAX_FRAMES: usize = 256;
const MAX_KEYS: usize = 256;
const MIN_RECORD_BYTES: usize = 8;
const MAX_RECORD_BYTES: usize = 65_536;

/// An ordered effect bundle (`.cseffect`, FXF-010).
#[derive(Debug, Clone, PartialEq)]
pub struct Effect {
    pub life: f32,
    pub speed: f32,
    pub shake_delay: f32,
    /// The effect frame's forward sign, −1 or +1.
    pub forward: i8,
    /// Bit 0 `scale_by_target`, bit 1 `shake`.
    pub flags: u8,
    pub parts: Vec<EffectPart>,
}

/// One part record (FXF-010, specs/19 §2.2).
#[derive(Debug, Clone, PartialEq)]
pub struct EffectPart {
    pub common: PartCommon,
    pub kind: PartKind,
}

/// Fields shared by all part kinds (FXF-010 to FXF-012).
#[derive(Debug, Clone, PartialEq)]
pub struct PartCommon {
    /// In bit order: blend, two-sided, lit, no depth test, no depth write, fog, clamp, sort first.
    pub state: u8,
    pub src_factor: BlendFactor,
    pub dst_factor: BlendFactor,
    pub start_time: f32,
    pub life: f32,
    pub fade_in: f32,
    pub fade_out: f32,
    pub hide_time: f32,
    pub show_time: f32,
    pub offset: [f32; 3],
    pub velocity: [f32; 3],
    pub acceleration: [f32; 3],
    pub spin: [f32; 3],
    pub frame_rate: f32,
    /// Bit 0 `loop_frames`.
    pub frame_flags: u8,
    /// Frame texture asset IDs, with `None` for a textureless frame.
    pub frames: Vec<Option<String>>,
}

/// The kind and its corresponding part block (FXF-010, specs/19 §2.4 to §2.7).
#[derive(Debug, Clone, PartialEq)]
pub enum PartKind {
    Particle(ParticlePart),
    Billboard(BillboardPart),
    Mesh(MeshPart),
    Ground(GroundPart),
}

/// The particle block (specs/19 §2.4).
#[derive(Debug, Clone, PartialEq)]
pub struct ParticlePart {
    pub max_particles: u16,
    pub burst: u16,
    pub emit_kind: EmitKind,
    /// Bit 0 `no_thinning`, bit 1 `upright`.
    pub flags: u8,
    pub size_min: f32,
    pub size_max: f32,
    pub life_min: f32,
    pub life_max: f32,
    pub box_min: [f32; 3],
    pub box_max: [f32; 3],
    pub emit_interval: f32,
    /// Cone angle in degrees.
    pub spread: f32,
    pub gather_point: [f32; 3],
    pub emit_direction: [f32; 3],
    pub speed: f32,
    pub particle_spin: f32,
    pub gravity: f32,
    pub texture_spin: f32,
    pub grow: [f32; 2],
    /// Straight-alpha RGBA8 colour keys in order.
    pub keys: Vec<[u8; 4]>,
    pub emitter_shape: Option<String>,
    pub emitter_rate: f32,
}

/// Particle emission mode (specs/19 §2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitKind {
    None,
    Spread,
    Gather,
}

/// The billboard block (specs/19 §2.5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BillboardPart {
    pub board_count: u8,
    pub mode: BillboardMode,
    /// Bit 0 `on_ground`.
    pub flags: u8,
    pub width: f32,
    pub height: f32,
    pub camera_pull: f32,
    pub grow: [f32; 2],
    pub grow_acceleration: [f32; 2],
    /// The column-major quad-space 3 × 3 matrix.
    pub orientation: [f32; 9],
    pub turn_rate: f32,
    pub turn_axis: [f32; 3],
}

/// Billboard facing mode (specs/19 §2.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillboardMode {
    Facing,
    Upright,
    Screen,
}

/// The mesh block (specs/19 §2.6).
#[derive(Debug, Clone, PartialEq)]
pub struct MeshPart {
    pub shape: String,
    pub shape_rate: f32,
    /// Bit 0 `loop_shape`, bit 1 `blink_fade`.
    pub flags: u8,
    pub face_camera: FaceCamera,
    pub uv_scroll: [f32; 2],
    pub base_scale: [f32; 3],
    pub grow: [f32; 3],
    pub grow_acceleration: [f32; 3],
}

/// Mesh facing mode (specs/19 §2.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaceCamera {
    None,
    Front,
    Back,
}

/// The ground block (specs/19 §2.7).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundPart {
    pub size: [f32; 2],
    pub grow: [f32; 2],
    pub lift: f32,
    /// Bit 0 `on_objects`.
    pub flags: u8,
}

/// A joint attachment descriptor (`.csfxplug`, FXF-020 to FXF-021).
#[derive(Debug, Clone, PartialEq)]
pub struct EffectPlug {
    pub entry: Vec<EffectPlugEntry>,
}

/// One joint attachment (FXF-020).
#[derive(Debug, Clone, PartialEq)]
pub struct EffectPlugEntry {
    pub effect: String,
    pub joint: u16,
    pub offset: [f32; 3],
    pub direction: [f32; 3],
    pub scale: f32,
    pub show: PlugShow,
    pub period: f32,
}

/// When a joint attachment shows (FXF-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlugShow {
    Always,
    Moving,
    Periodic,
}

/// A weapon glow descriptor (`.csglow`, FXF-030 to FXF-031).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Glow {
    pub effect: String,
    pub skin_part: u8,
    pub jitter_steps: u32,
    pub jitter_step: f32,
    pub pulse: GlowPulse,
    pub layer: Vec<GlowLayer>,
    pub tail: GlowTail,
    pub trail_colour: Option<[u8; 4]>,
}

/// The push applied to glow layers (FXF-030).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct GlowPulse {
    pub amplitude: f32,
    pub offset: f32,
    pub rate: f32,
}

/// One copy of the glow mesh (FXF-030).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct GlowLayer {
    pub yaw: f32,
    pub push: i8,
    pub frame_offset: u8,
}

/// Optional effect and parameters for the glow's tails (FXF-030).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GlowTail {
    pub effect: Option<String>,
    pub count: u8,
    pub scale: f32,
    pub region_start: [f32; 3],
    pub region_steps: u32,
    pub region_step: [f32; 3],
}
