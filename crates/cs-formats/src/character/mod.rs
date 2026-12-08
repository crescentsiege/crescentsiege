//! Character data (spec/specs/15-characters.md): skeletons, animation timelines and clip tables, on top of
//! the shared glTF layer ([`crate::gltf`]).
//!
//! - [`skeleton`]: `skeleton` assets (`*.skel.glb`, CHR-001 to CHR-004): joints in depth-first pre-order,
//!   rest pose, authoritative inverse bind matrices, the `CS_joint` scale rule, bounds; joint and skinning
//!   matrices.
//! - [`timeline`]: `animation` timelines (`*.timeline.glb`, CHR-010, CHR-011) and the pure sampling
//!   functions [`timeline::sample`] and [`timeline::sample_pose`] that the animation runtime (specs/23)
//!   poses characters with.
//! - [`clips`]: `animation` clip tables (`*.csclips`, CHR-012) and event firing (CHR-013).
//! - [`part`], [`plug`], [`cloak`], [`descriptor`]: skinned parts (CHR-020 to CHR-023), plug descriptors
//!   (CHR-030 to CHR-032), cloak parameters (CHR-040, CHR-043) and character descriptors (CHR-050 to CHR-052).
//!
//! Each format is version 1 ([`skeleton::FORMAT_VERSION`], [`timeline::FORMAT_VERSION`],
//! [`clips::FORMAT_VERSION`]), documented in `docs/formats/character.md`. A change to this API or to the
//! data it accepts is a format change (ARCH-012).

pub mod clips;
pub mod cloak;
pub mod descriptor;
pub mod part;
pub mod plug;
pub mod skeleton;
pub mod timeline;

pub use clips::{Clip, ClipEvent, ClipTable, ClipsError, EventKind, LoopMode};
pub use skeleton::{Joint, JointTransform, Mat4, Skeleton, SkeletonError};
pub use timeline::{
    Channel, ChannelKeys, ChannelPath, JointSample, Timeline, TimelineError, TimelineNode, sample,
    sample_pose, sample_pose_into,
};

use std::fmt;

/// What an `animation` asset turned out to be, from [`validate_animation`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum AnimationInfo {
    /// A timeline glb.
    Timeline(timeline::TimelineInfo),
    /// A clip table.
    Clips(clips::ClipsInfo),
}

/// Why an `animation` asset was refused.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AnimationError {
    /// The timeline was refused.
    Timeline(TimelineError),
    /// The clip table was refused.
    Clips(ClipsError),
}

impl fmt::Display for AnimationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AnimationError::Timeline(e) => write!(f, "{e}"),
            AnimationError::Clips(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for AnimationError {}

/// Validates an `animation` asset for `cs-pack build` (PKG-091): a glb (starting with `glTF`) as a
/// timeline, anything else as a clip table.
///
/// # Errors
/// The first problem found.
pub fn validate_animation(bytes: &[u8]) -> Result<AnimationInfo, AnimationError> {
    if bytes.starts_with(b"glTF") {
        timeline::validate(bytes)
            .map(AnimationInfo::Timeline)
            .map_err(AnimationError::Timeline)
    } else {
        clips::validate(bytes)
            .map(AnimationInfo::Clips)
            .map_err(AnimationError::Clips)
    }
}
