//! Renderer-independent zone state (ZON-030 to ZON-035 and ZON-060 to ZON-081).

mod areas;
mod birds;
mod flags;
mod lights;
mod objects;
mod table;

pub use areas::*;
pub use birds::*;
pub use flags::*;
pub use lights::*;
pub use objects::*;
pub use table::*;

use glam::{Mat4, Quat, Vec3};

fn world_matrix(position: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        Vec3::from_array(scale),
        Quat::from_array(rotation).normalize(),
        Vec3::from_array(position),
    )
}

fn check_elapsed(elapsed: f64) -> Result<(), FrameError> {
    if elapsed.is_finite() && (0.0..=f64::from(f32::MAX)).contains(&elapsed) {
        Ok(())
    } else {
        Err(FrameError)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("zone frame elapsed seconds must be finite, nonnegative and representable as f32")]
pub struct FrameError;
