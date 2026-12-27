//! Terrain and standing height queries, and ground parts (FXR-006, FXR-060 to FXR-062).

use cs_formats::effect::GroundPart;
use glam::{Mat3, Vec2, Vec3, Vec3Swizzles};

use crate::collision::ZoneCollision;
use crate::terrain::Terrain;

use super::instance::EffectRandom;
use super::part::{PartBehavior, PartContext, PartState, board_frame};
use super::{EffectVertex, GroundQuery, Primitive, PrimitiveSink};

/// Centre followed by the closed ring. Consecutive ring vertices form upward-facing triangles
/// with the centre, in the order given (FXR-060).
pub const FAN_POINTS: [Vec2; 10] = [
    Vec2::ZERO,
    Vec2::new(-0.5, -0.5),
    Vec2::new(-0.5, 0.0),
    Vec2::new(-0.5, 0.5),
    Vec2::new(0.0, 0.5),
    Vec2::new(0.5, 0.5),
    Vec2::new(0.5, 0.0),
    Vec2::new(0.5, -0.5),
    Vec2::new(0.0, -0.5),
    Vec2::new(-0.5, -0.5),
];

/// How far above the own character's feet, or the effect's origin without one, a ground board still lies on a
/// walkable surface (FXR-061A).
pub const BOARD_STEP_UP: f32 = 0.5;

/// Uses TER-031 terrain sampling and the zone's walkable surfaces (ZON-043) for ground boards (FXR-061A).
#[derive(Debug, Clone, Copy)]
pub struct TerrainGround<'a> {
    pub terrain: &'a Terrain,
    pub collision: &'a ZoneCollision,
    pub lift: f32,
    /// The own character's feet height; `None` without an own character (a preview, a front-end scene).
    pub feet: Option<f32>,
}

impl GroundQuery for TerrainGround<'_> {
    fn ground_height(&self, xz: Vec2) -> Option<f32> {
        self.terrain.height_at(xz).map(|y| y + self.lift)
    }

    /// FXR-061A (Q-2348): of the walkable surfaces above the terrain, the one nearest it, if it is at most
    /// [`BOARD_STEP_UP`] above the own character's feet (the effect's origin without one); otherwise the terrain. A
    /// board lies on the raised floor the character stands on or can step onto, never on a roof, an arch or a
    /// floor overhead.
    fn standing_height(&self, xz: Vec2, origin: f32) -> Option<f32> {
        let terrain = self.terrain.height_at(xz)?;
        let limit = self.feet.unwrap_or(origin) + BOARD_STEP_UP;
        Some(
            self.collision
                .board_surface(xz, terrain, limit)
                .unwrap_or(terrain),
        )
    }
}

#[derive(Debug)]
pub(super) struct Ground {
    asset: GroundPart,
    size: Vec2,
}

impl Ground {
    pub(super) fn new(asset: GroundPart) -> Self {
        Self {
            asset,
            size: Vec2::from(asset.size),
        }
    }
}

impl PartBehavior for Ground {
    fn reset(&mut self, _random: &mut EffectRandom) {
        self.size = Vec2::from(self.asset.size);
    }

    fn step(&mut self, state: &mut PartState, context: PartContext<'_>, dt: f32, _random: &mut EffectRandom) {
        state.move_by(context.common, dt);
        self.size = (self.size + Vec2::from(self.asset.grow) * dt).max(Vec2::ZERO);
    }

    fn draw(&self, state: PartState, context: PartContext<'_>, sink: &mut dyn PrimitiveSink) {
        let Some(frame) = board_frame(context.common, state.clock) else {
            return;
        };
        let origin = context.placement.position + state.position;
        let size = self.size * context.placement.scale();
        let [_, yaw, _] = context.common.spin;
        let rotation = Mat3::from_rotation_y(state.clock * yaw);
        let colour = [255, 255, 255, state.alpha(context.common)];
        let ground = context.frame.ground;
        let vertices = FAN_POINTS.map(|point| {
            let offset = point * size;
            let mut position = origin + rotation * Vec3::new(offset.x, 0.0, offset.y);
            let height = if self.asset.flags & 1 != 0 {
                ground.standing_height(position.xz(), context.placement.position.y)
            } else {
                ground.ground_height(position.xz())
            };
            position.y = height.unwrap_or(position.y) + self.asset.lift;
            EffectVertex {
                position,
                uv: point + Vec2::splat(0.5),
                colour,
            }
        });
        let [v0, v1, v2, v3, ..] = vertices;
        let centre = (v0.position + v1.position + v2.position + v3.position) * 0.25;
        let distance = context.frame.camera.eye.distance(centre) + self.size.length();
        sink.submit(Primitive::GroundFan {
            vertices,
            surface: context.surface(frame, distance),
        });
    }
}
