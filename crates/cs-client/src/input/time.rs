//! Frame-rate conversions for the quantities marked FR (INP-001, INP-010, INP-011).

use cs_engine::clock::FrameTime;
use cs_profile::Profile;

/// A single frame's time model. Profile quantities already use the configured reference rate.
#[derive(Debug, Clone, Copy)]
pub struct InputStep {
    dt: f32,
    reference_fps: f32,
    stock_frame_scaling: bool,
}

impl InputStep {
    pub fn new(profile: &Profile, frame: FrameTime) -> Self {
        Self {
            dt: frame.dt,
            reference_fps: profile.float("controls.reference_fps").unwrap_or(60.0) as f32,
            stock_frame_scaling: profile.bool("controls.stock_frame_scaling").unwrap_or(false),
        }
    }

    pub fn per_second(self, rate: f32) -> f32 {
        rate * self.dt
    }

    pub fn mouse(self, gain: f32, pixels: f32) -> f32 {
        self.frame_scaled(gain * pixels)
    }

    pub fn wheel(self, step: f32, notches: f32) -> f32 {
        self.frame_scaled(step * notches)
    }

    pub fn free_camera_key(self, rate: f32) -> f32 {
        if self.stock_frame_scaling {
            rate / self.reference_fps
        } else {
            self.per_second(rate)
        }
    }

    /// Updates downward velocity and returns the distance to subtract from height this frame.
    /// Keep velocity in this mode's units for the duration of the fall.
    pub fn fall(self, velocity: &mut f32, gravity: f32) -> f32 {
        if self.stock_frame_scaling {
            *velocity += self.per_second(gravity / self.reference_fps);
            *velocity
        } else {
            *velocity += self.per_second(gravity);
            self.per_second(*velocity)
        }
    }

    /// For the step-up limit and surface search distance.
    pub fn surface_limit(self, value: f32) -> f32 {
        self.frame_scaled(value)
    }

    pub fn object_probe_lead(self, speed: f32, lead: f32) -> f32 {
        self.frame_scaled(speed.abs() * lead)
    }

    fn frame_scaled(self, value: f32) -> f32 {
        if self.stock_frame_scaling {
            value * self.dt * self.reference_fps
        } else {
            value
        }
    }
}
