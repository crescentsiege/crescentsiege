//! Effect-frame math (FXR-001 to FXR-005, FXR-007 and FXR-008).

use glam::{DVec3, Mat3, Vec2, Vec3};

use super::EffectCamera;

/// Quad-space corners and their UVs in FXR-008 order.
pub const QUAD_CORNERS: [(Vec2, Vec2); 4] = [
    (Vec2::new(-0.5, 0.5), Vec2::ZERO),
    (Vec2::new(0.5, 0.5), Vec2::X),
    (Vec2::new(0.5, -0.5), Vec2::ONE),
    (Vec2::new(-0.5, -0.5), Vec2::Y),
];

/// Counter-clockwise triangles seen from +z.
pub const QUAD_TRIANGLES: [[u16; 3]; 2] = [[0, 2, 1], [0, 3, 2]];

/// FXR-002 fallback for a degenerate turn.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TurnDegenerate {
    #[default]
    HalfTurn,
    Negate,
}

/// The effect frame's forward axis (FXR-001).
pub fn forward_axis(sign: i8) -> Vec3 {
    Vec3::Z * f32::from(sign)
}

/// Takes the inverse axis length in f64 to handle very small or large vectors.
pub fn unit_or_zero(vector: Vec3) -> Vec3 {
    vector.as_dvec3().normalize_or_zero().as_vec3()
}

/// Rotation about an arbitrary axis. A zero axis gives the identity (FXR-003).
pub fn rotation(axis: Vec3, radians: f32) -> Mat3 {
    let axis = unit_or_zero(axis);
    if axis == Vec3::ZERO {
        Mat3::IDENTITY
    } else {
        Mat3::from_axis_angle(axis, radians)
    }
}

/// Applies x, then y, then z rotations (FXR-003).
pub fn euler(radians: Vec3) -> Mat3 {
    Mat3::from_rotation_z(radians.z) * Mat3::from_rotation_y(radians.y) * Mat3::from_rotation_x(radians.x)
}

/// Turns a unit axis towards a direction. Pass zero quantum for an unquantised turn (FXR-002).
pub fn turn(from: Vec3, towards: Vec3, quantum: f32, degenerate: TurnDegenerate, y_fallback: bool) -> Mat3 {
    let from = from.as_dvec3();
    let to = towards.as_dvec3().normalize_or_zero();
    let mut axis = from.cross(to);
    let angle = from.dot(to).clamp(-1.0, 1.0).acos() as f32;
    if quantum > 0.0 {
        let quantum = f64::from(quantum);
        axis = (axis / quantum).trunc() * quantum;
    }
    if axis != DVec3::ZERO {
        Mat3::from_axis_angle(axis.normalize().as_vec3(), angle)
    } else if angle == 0.0 || (!y_fallback && degenerate == TurnDegenerate::HalfTurn && to == DVec3::ZERO) {
        Mat3::IDENTITY
    } else if y_fallback || degenerate == TurnDegenerate::HalfTurn {
        Mat3::from_rotation_y(angle)
    } else {
        Mat3::from_diagonal(Vec3::NEG_ONE)
    }
}

/// Truncates straight alpha into a vertex byte (FXR-005).
pub fn alpha_byte(fraction: f32) -> u8 {
    (fraction.clamp(0.0, 1.0) * 255.0) as u8
}

impl EffectCamera {
    /// Unit horizontal back vector, or zero for a vertical view (FXR-007).
    pub fn horizontal_back(self) -> Vec3 {
        let back = self.eye - self.look_at;
        unit_or_zero(Vec3::new(back.x, 0.0, back.z))
    }

    /// Unit horizontal screen right, or zero for a vertical view (FXR-007).
    pub fn screen_right(self) -> Vec3 {
        let back = self.horizontal_back();
        Vec3::new(back.z, 0.0, -back.x)
    }
}
