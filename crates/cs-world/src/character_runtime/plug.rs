//! Joint attachments and weapon trail strips (CHR-031, CHR-032).

use cs_formats::character::clips::{Clip, EventKind};
use cs_formats::character::plug::{
    DEFAULT_TRAIL_INNER_DIVISOR, DEFAULT_TRAIL_STEP_FRAMES, MAX_TRAIL_STEPS, Plug,
};
use cs_formats::character::skeleton::{Mat4, mat4_mul, transform_point};

/// The world matrix for a plug at a resolved joint index. A missing joint suppresses the plug.
///
/// With column vectors, the plug-local transform acts first, then the current joint in character
/// space, then the placement. Pass pose matrices before applying the inverse bind matrices.
#[must_use]
pub fn world_matrix(plug: &Plug, joint: usize, joints: &[Mat4], placement: &Mat4) -> Option<Mat4> {
    Some(world_matrix_at(plug, joints.get(joint)?, placement))
}

/// Composes a plug transform with its resolved joint and character placement.
#[must_use]
pub fn world_matrix_at(plug: &Plug, joint: &Mat4, placement: &Mat4) -> Mat4 {
    mat4_mul(placement, &mat4_mul(joint, &plug.matrix()))
}

/// Profile parameters shared by weapon trails.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailSettings {
    /// Spacing between samples, in timeline frames.
    pub step_frames: f32,
    /// RGB divisor at the inner edge. Zero is treated as one by the format colour helper.
    pub inner_divisor: u32,
}

impl Default for TrailSettings {
    fn default() -> Self {
        Self {
            step_frames: DEFAULT_TRAIL_STEP_FRAMES,
            inner_divisor: DEFAULT_TRAIL_INNER_DIVISOR,
        }
    }
}

/// One weapon trail vertex in character space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailVertex {
    /// The point after the plug and sampled joint transforms.
    pub position: [f32; 3],
    /// RGBA8, with fade and edge darkening applied.
    pub colour: [u8; 4],
}

/// Builds a strip in A, B order from newest to oldest, or returns `None` if there is no drawable trail.
///
/// Pass the main controller's frame and the active clip (the upper clip when one is active).
/// The callback takes a timeline frame and the resolved joint index. It samples the whole skeleton
/// at that frame without blending and returns the requested character-space pose matrix.
/// A missing sample suppresses the entire strip. Apply the placement when drawing the strip.
#[must_use]
pub fn trail_vertices(
    plug: &Plug,
    joint: usize,
    active_clip: &Clip,
    frame: f32,
    settings: TrailSettings,
    mut sample_joint: impl FnMut(f32, usize) -> Option<Mat4>,
) -> Option<Vec<TrailVertex>> {
    let trail = plug.trail?;
    if !(2..=MAX_TRAIL_STEPS).contains(&trail.steps)
        || !settings.step_frames.is_finite()
        || settings.step_frames <= 0.0
        || !trail_active(active_clip, frame)
    {
        return None;
    }

    let local = plug.matrix();
    let mut vertices = Vec::with_capacity(2 * trail.steps as usize);
    for j in 0..trail.steps {
        let frame = (frame - j as f32 * settings.step_frames).max(active_clip.start);
        let matrix = mat4_mul(&sample_joint(frame, joint)?, &local);
        let (a, b) = trail.edge_colours(j, settings.inner_divisor);
        for (height, colour) in [(trail.point_a, a), (trail.point_b, b)] {
            vertices.push(TrailVertex {
                position: transform_point(&matrix, [0.0, height, 0.0]),
                colour,
            });
        }
    }
    Some(vertices)
}

fn trail_active(clip: &Clip, frame: f32) -> bool {
    if !clip.contains(frame) {
        return false;
    }
    let events = clip.events.iter().filter(|event| clip.contains(event.frame));
    let start = events
        .clone()
        .filter(|event| event.kind == EventKind::TrailStart && event.frame <= frame)
        .map(|event| event.frame)
        .max_by(f32::total_cmp);
    let Some(start) = start else {
        return false;
    };
    // A complete window is half-open. A closing marker takes precedence at the same frame.
    events
        .filter(|event| event.kind == EventKind::TrailEnd && event.frame >= start)
        .map(|event| event.frame)
        .min_by(f32::total_cmp)
        .is_some_and(|end| frame < end)
}
