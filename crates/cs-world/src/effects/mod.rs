//! GPU-free world effect simulation and draw submissions (specs/24, MAP-166).

use std::sync::Arc;

use cs_formats::mesh::BlendFactor;
use glam::{Mat3, Mat4, Vec2, Vec3};

pub mod attach;
pub mod billboard;
pub mod events;
pub mod glow;
pub mod ground;
pub mod hit;
pub mod instance;
pub mod math;
pub mod mesh_part;
pub mod motion;
pub mod part;
pub mod particle;
#[path = "../random.rs"]
pub mod random;
pub mod request;
pub mod shake;
pub mod table;

/// Camera after this frame's camera update (FXR-007).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectCamera {
    pub eye: Vec3,
    pub look_at: Vec3,
    /// Unit view direction from the eye towards the look-at point.
    pub direction: Vec3,
    /// Camera-space to world-space rotation, with camera +z opposite the view direction.
    pub rotation: Mat3,
    /// Near-plane distance in metres.
    pub near: f32,
    /// Far-plane distance in metres.
    pub far: f32,
    /// Vertical field of view in radians.
    pub vertical_fov: f32,
    /// Viewport width divided by height. Numeric callers may use an unbounded view.
    pub aspect: Option<f32>,
}

impl EffectCamera {
    fn mesh_distance(&self, centre: Vec3, radius: f32) -> Option<f32> {
        let delta = centre - self.eye;
        let distance = delta.length();
        if !distance.is_finite() || !radius.is_finite() {
            return None;
        }
        let Some(aspect) = self.aspect else {
            return Some(distance);
        };

        let depth = self.direction.dot(delta);
        let near = self.near * self.far / (2.0 * self.far - self.near);
        if distance > self.far + radius || self.far - depth <= -radius || depth - near <= -radius {
            return None;
        }

        // For each pair of opposing side planes, test the smaller signed distance.
        let vertical = (self.vertical_fov * 0.5).tan();
        let horizontal = vertical * aspect;
        let x = self.rotation.x_axis.dot(delta).abs();
        let y = self.rotation.y_axis.dot(delta).abs();
        let side_x = (depth * horizontal - x) / (1.0 + horizontal * horizontal).sqrt();
        let side_y = (depth * vertical - y) / (1.0 + vertical * vertical).sqrt();
        (side_x > -radius && side_y > -radius).then_some(distance)
    }
}

/// The two effect ground surfaces (FXR-006).
pub trait GroundQuery {
    /// Terrain height plus `effects.ground_lift`, or `None` to keep the point's own height.
    fn ground_height(&self, xz: Vec2) -> Option<f32>;

    /// A ground board's standing height on terrain or a walkable object, without the ground lift (FXR-061A).
    /// `origin` is the height of the effect's own origin, the limit's reference without an own character.
    fn standing_height(&self, xz: Vec2, origin: f32) -> Option<f32>;
}

/// A constant terrain surface with a configurable lift for synthetic scenes (FXR-006).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlatGround {
    pub height: f32,
    pub lift: f32,
}

impl GroundQuery for FlatGround {
    fn ground_height(&self, _xz: Vec2) -> Option<f32> {
        Some(self.height + self.lift)
    }

    fn standing_height(&self, _xz: Vec2, _origin: f32) -> Option<f32> {
        Some(self.height)
    }
}

/// A world-space quad or ground fan vertex (FXR-008, FXR-060, FXR-070).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectVertex {
    pub position: Vec3,
    pub uv: Vec2,
    /// Straight-alpha RGBA8.
    pub colour: [u8; 4],
}

/// The active frame, material state and transparent sort distance (FXR-070 to FXR-072).
#[derive(Debug, Clone, PartialEq)]
pub struct EffectSurface {
    /// The resolved frame texture asset ID. `None` is an empty frame (FXR-071).
    pub texture: Option<Arc<str>>,
    /// Effective FXF-011 state bits, including any per-draw overrides.
    pub state: u8,
    pub src_factor: BlendFactor,
    pub dst_factor: BlendFactor,
    pub sort_distance: f32,
}

/// An endpoint of a world-space line trail (FXR-074, FXR-102).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailVertex {
    pub position: Vec3,
    /// Straight-alpha RGBA8.
    pub colour: [u8; 4],
}

/// One draw submission, in simulation submission order (FXR-070 to FXR-074).
#[derive(Debug, Clone, PartialEq)]
pub enum Primitive {
    /// Particle or billboard quad, in FXR-008 corner order.
    Quad {
        vertices: [EffectVertex; 4],
        surface: EffectSurface,
        /// Needed by the empty-frame rule for opaque particles (FXR-071).
        is_particle: bool,
    },
    /// Centre followed by the closed ring in FXR-060 order.
    GroundFan {
        vertices: [EffectVertex; 10],
        surface: EffectSurface,
    },
    /// One drawable part of a shape, with placement, UV scroll and alpha resolved (FXR-051 to FXR-053).
    MeshPart {
        shape: Arc<str>,
        /// Index in the shape's ordered parts.
        part: usize,
        world_from_mesh: Mat4,
        uv_offset: Vec2,
        /// Progressive mesh detail input L (MESH-014).
        lod: f32,
        /// Alpha of the white vertices.
        alpha: u8,
        surface: EffectSurface,
    },
    /// One copy of a weapon's effect mesh (FXR-085).
    GlowLayer {
        mesh: Arc<str>,
        world_from_mesh: Mat4,
        /// Progressive mesh detail input L (MESH-014).
        lod: f32,
        surface: EffectSurface,
    },
    /// Head and tail endpoints in that order, with the fixed state of FXR-074.
    LineTrail { vertices: [TrailVertex; 2] },
}

impl Primitive {
    pub fn is_particle(&self) -> bool {
        matches!(
            self,
            Self::Quad {
                is_particle: true,
                ..
            }
        )
    }
}

/// Receives primitives in submission order for drawing or capture (FXR-072 to FXR-074, MAP-166).
pub trait PrimitiveSink {
    fn submit(&mut self, primitive: Primitive);
}

impl PrimitiveSink for Vec<Primitive> {
    fn submit(&mut self, primitive: Primitive) {
        self.push(primitive);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // T-FXR-07: compile-level ground query fixture with exact heights.
    #[test]
    fn flat_ground_exposes_lifted_and_standing_heights() {
        let flat = FlatGround {
            height: 2.0,
            lift: 0.25,
        };
        let ground: &dyn GroundQuery = &flat;
        assert_eq!(ground.ground_height(Vec2::ZERO), Some(2.25));
        assert_eq!(ground.standing_height(Vec2::ZERO, 0.0), Some(2.0));
    }
}

/// The FXR-120 player setting used for particle thinning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EffectDetail {
    #[default]
    Full,
    Reduced,
}

/// Runtime values of the FXR-120 player settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectSettings {
    pub weapon_effects: bool,
    pub detail: EffectDetail,
    pub primitive_limit: u32,
    pub effect_distance: u8,
}

impl Default for EffectSettings {
    fn default() -> Self {
        Self {
            weapon_effects: true,
            detail: EffectDetail::Full,
            primitive_limit: cs_profile::engine::effects::DEFAULT_TRANSPARENT_MAX,
            effect_distance: 48,
        }
    }
}

impl EffectSettings {
    /// Defaults for a realm, including its transparent queue limit (SET-023).
    pub fn for_profile(profile: &cs_profile::Profile) -> Self {
        Self {
            primitive_limit: transparent_max(profile),
            ..Self::default()
        }
    }

    pub fn primitive_budget(self, profile: &cs_profile::Profile) -> u32 {
        self.primitive_limit.min(transparent_max(profile))
    }
}

fn transparent_max(profile: &cs_profile::Profile) -> u32 {
    use cs_profile::engine::effects::{DEFAULT_TRANSPARENT_MAX, TRANSPARENT_MAX};
    profile
        .int(TRANSPARENT_MAX)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(DEFAULT_TRANSPARENT_MAX)
}
