//! Billboard growth, placement and quad submission (FXR-040 to FXR-044).

use cs_formats::effect::{BillboardMode, BillboardPart};
use cs_profile::Profile;
use glam::{Mat3, Vec2, Vec3, Vec3Swizzles};

use super::instance::EffectRandom;
use super::math::{QUAD_CORNERS, TurnDegenerate, euler, turn, unit_or_zero};
use super::part::{BillboardFactory, PartBehavior, PartContext, PartState, board_frame};
use super::{EffectCamera, EffectVertex, Primitive, PrimitiveSink};

/// Billboard placement settings (FXR-121).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BillboardTuning {
    pub turn_quantum: f32,
    pub upright_double_roll: bool,
    pub pull_forward_look_at: bool,
    pub screen_depth_factor: f32,
    pub pull_margin: f32,
}

impl Default for BillboardTuning {
    fn default() -> Self {
        Self {
            turn_quantum: 0.0,
            upright_double_roll: false,
            pull_forward_look_at: false,
            screen_depth_factor: 1.005,
            pull_margin: 0.1,
        }
    }
}

impl BillboardTuning {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            turn_quantum: profile
                .float("effects.turn_quantum")
                .map_or(defaults.turn_quantum, |v| v as f32),
            upright_double_roll: profile.bool("effects.upright_double_roll").unwrap_or_default(),
            pull_forward_look_at: profile.str("effects.pull_forward") == Some("look_at"),
            screen_depth_factor: profile
                .float("effects.screen_depth_factor")
                .map_or(defaults.screen_depth_factor, |v| v as f32),
            pull_margin: profile
                .float("effects.pull_margin")
                .map_or(defaults.pull_margin, |v| v as f32),
        }
    }

    /// Registers billboards through [`super::part::PartFactories::billboard`].
    pub fn factory(self) -> BillboardFactory {
        Box::new(move |_, asset| Box::new(Billboard::new(*asset, self)))
    }

    /// FXR-042: a negative `camera_pull` never meets the near-camera case (a length is never negative), and the
    /// second case moves the quad that far away from the camera (Q-2314).
    fn pull(self, delta: Vec3, camera_pull: f32, camera: EffectCamera) -> Vec3 {
        if delta.length() <= camera_pull {
            let forward = if self.pull_forward_look_at {
                camera.look_at - camera.eye
            } else {
                camera.direction
            };
            delta + forward * (camera.near + self.pull_margin)
        } else {
            unit_or_zero(delta) * camera_pull
        }
    }
}

#[derive(Debug)]
struct Billboard {
    asset: BillboardPart,
    tuning: BillboardTuning,
    size: Vec2,
    growth: Vec2,
    angle: f32,
}

impl Billboard {
    fn new(asset: BillboardPart, tuning: BillboardTuning) -> Self {
        Self {
            asset,
            tuning,
            size: Vec2::new(asset.width, asset.height),
            growth: Vec2::from(asset.grow),
            angle: 0.0,
        }
    }

    fn vertices(&self, state: PartState, context: PartContext<'_>) -> [EffectVertex; 4] {
        let placement = context.placement;
        let camera = *context.frame.camera;
        let mode = self.asset.mode;
        let screen = mode == BillboardMode::Screen;
        let (reference, direction, scale) = if screen {
            (
                camera.eye + camera.direction * camera.near * self.tuning.screen_depth_factor,
                camera.direction,
                1.0,
            )
        } else {
            (placement.position, placement.direction(), placement.scale())
        };
        let origin = reference
            + turn(
                placement.forward(),
                direction,
                self.tuning.turn_quantum,
                TurnDegenerate::HalfTurn,
                true,
            ) * state.position;
        let delta = camera.eye - origin;
        let roll = Mat3::from_rotation_z(state.clock * context.common.spin[0]);
        let (centre, rotation) = match mode {
            BillboardMode::Screen => (origin, camera.rotation * roll),
            BillboardMode::Facing => (
                origin + self.tuning.pull(delta, self.asset.camera_pull, camera),
                camera.rotation * roll,
            ),
            BillboardMode::Upright => {
                let yaw = if delta.xz() == Vec2::ZERO {
                    0.0
                } else {
                    delta.x.atan2(delta.z)
                };
                let pull = self.tuning.pull(delta, self.asset.camera_pull, camera);
                let mut rotation = Mat3::from_rotation_y(yaw) * roll;
                if placement.scale_applies() && self.tuning.upright_double_roll {
                    rotation *= roll;
                }
                (origin + Vec3::new(pull.x, 0.0, pull.z), rotation)
            }
        };

        let orientation = Mat3::from_cols_array(&self.asset.orientation);
        let orientation = if self.asset.turn_rate != 0.0 {
            euler(Vec3::from(self.asset.turn_axis) * self.angle) * orientation
        } else {
            orientation
        };
        let corners = QUAD_CORNERS.map(|(corner, uv)| {
            (
                orientation * (corner * self.size).extend(0.0) * Vec3::new(scale, scale, 1.0),
                uv,
            )
        });
        let colour = [255, 255, 255, state.alpha(context.common)];
        let mut vertices = corners.map(|(corner, uv)| EffectVertex {
            position: centre + rotation * corner,
            uv,
            colour,
        });
        if self.asset.flags & 1 != 0 {
            let ground = context.frame.ground;
            match mode {
                BillboardMode::Facing => {
                    if let Some(height) = ground.ground_height(centre.xz()) {
                        let [(top_left, _), ..] = corners;
                        for vertex in &mut vertices {
                            vertex.position.y += height - origin.y + top_left.y;
                        }
                    }
                }
                BillboardMode::Upright => {
                    let [top_left, top_right, bottom_right, bottom_left] = &mut vertices;
                    for (top, bottom) in [(top_left, bottom_left), (top_right, bottom_right)] {
                        if let Some(height) = ground.ground_height(bottom.position.xz()) {
                            top.position.y += height - bottom.position.y;
                            bottom.position.y = height;
                        }
                    }
                }
                BillboardMode::Screen => {}
            }
        }

        vertices
    }
}

impl PartBehavior for Billboard {
    fn reset(&mut self, _random: &mut EffectRandom) {
        *self = Self::new(self.asset, self.tuning);
    }

    fn step(&mut self, state: &mut PartState, context: PartContext<'_>, dt: f32, _random: &mut EffectRandom) {
        state.move_by(context.common, dt);
        self.growth += Vec2::from(self.asset.grow_acceleration) * dt;
        self.size += self.growth * dt;
        self.angle += self.asset.turn_rate * dt;
    }

    fn draw(&self, state: PartState, context: PartContext<'_>, sink: &mut dyn PrimitiveSink) {
        let Some(frame) = board_frame(context.common, state.clock) else {
            return;
        };
        let vertices = self.vertices(state, context);
        let [a, b, _, d] = vertices.map(|v| v.position);
        let normal = unit_or_zero((b - a).cross(d - a));
        let surface = context.surface(frame, (a - context.frame.camera.eye).dot(normal));
        for _ in 0..self.asset.board_count {
            sink.submit(Primitive::Quad {
                vertices,
                surface: surface.clone(),
                is_particle: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::{FRAC_PI_2, PI};
    use std::sync::Arc;

    use cs_formats::effect::{Effect, EffectPart, PartCommon, PartKind};
    use cs_formats::mesh::BlendFactor;
    use cs_profile::{MemorySource, engine};

    use super::*;
    use crate::effects::instance::{EffectRuntime, Instance};
    use crate::effects::part::{EffectFrame, PartFactories, PartLife};
    use crate::effects::{EffectDetail, GroundQuery};

    struct Slope;

    impl GroundQuery for Slope {
        fn ground_height(&self, xz: Vec2) -> Option<f32> {
            Some(xz.x + xz.y)
        }

        fn standing_height(&self, _xz: Vec2, _origin: f32) -> Option<f32> {
            None
        }
    }

    fn camera(eye: Vec3) -> EffectCamera {
        EffectCamera {
            eye,
            look_at: eye - 10.0 * Vec3::Z,
            direction: Vec3::NEG_Z,
            rotation: Mat3::IDENTITY,
            near: 0.25,
            vertical_fov: 1.0,
            far: f32::INFINITY,
            aspect: None,
        }
    }

    fn frame(camera: &EffectCamera) -> EffectFrame<'_> {
        EffectFrame {
            camera,
            ground: &Slope,
            detail: EffectDetail::Full,
        }
    }

    fn asset(mode: BillboardMode) -> (PartCommon, BillboardPart) {
        let common = PartCommon {
            state: 3,
            src_factor: BlendFactor::SrcAlpha,
            dst_factor: BlendFactor::InvSrcAlpha,
            start_time: 0.0,
            life: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            hide_time: 0.0,
            show_time: 0.0,
            offset: [0.0; 3],
            velocity: [0.0; 3],
            acceleration: [0.0; 3],
            spin: [0.0; 3],
            frame_rate: 0.0,
            frame_flags: 0,
            frames: vec![Some("textures/board".into())],
        };
        let board = BillboardPart {
            board_count: 1,
            mode,
            flags: 0,
            width: 2.0,
            height: 4.0,
            camera_pull: 0.0,
            grow: [0.0; 2],
            grow_acceleration: [0.0; 2],
            orientation: Mat3::IDENTITY.to_cols_array(),
            turn_rate: 0.0,
            turn_axis: [0.0; 3],
        };
        (common, board)
    }

    fn instance(common: PartCommon, board: BillboardPart, tuning: BillboardTuning) -> Instance {
        let factories = PartFactories {
            billboard: tuning.factory(),
            ..PartFactories::default()
        };
        let mut instance = EffectRuntime::<()>::new(1)
            .with_factories(factories)
            .create_persistent(Arc::new(Effect {
                life: 0.0,
                speed: 0.0,
                shake_delay: 0.0,
                forward: 1,
                flags: 0,
                parts: vec![EffectPart {
                    common,
                    kind: PartKind::Billboard(board),
                }],
            }))
            .unwrap();
        instance.start();
        instance
    }

    fn quad(primitive: &Primitive, expected: [[f32; 3]; 4], alpha: u8) {
        let Primitive::Quad {
            vertices,
            is_particle: false,
            ..
        } = primitive
        else {
            panic!("expected a billboard quad");
        };
        for ((vertex, expected), uv) in
            vertices
                .iter()
                .zip(expected)
                .zip([Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y])
        {
            assert!(
                vertex.position.abs_diff_eq(Vec3::from(expected), 1e-5),
                "{vertex:?} != {expected:?}"
            );
            assert_eq!(vertex.uv, uv);
            assert_eq!(vertex.colour, [255, 255, 255, alpha]);
        }
    }

    #[test]
    fn t_fxr_05_facing_motion_growth_and_turn() {
        let (mut common, mut board) = asset(BillboardMode::Facing);
        common.show_time = 0.25;
        common.fade_in = 1.0;
        common.fade_out = 1.0;
        common.offset = [0.0, 0.0, 1.0];
        common.velocity = [0.0, 0.0, 1.0];
        common.acceleration = [0.0, 0.0, 2.0];
        // Off frame boundaries: an exact boundary shows the previous frame (trailing clock).
        common.frame_rate = 2.5;
        common.frames.push(None);
        board.board_count = 2;
        board.grow = [2.0, -12.0];
        board.grow_acceleration = [4.0; 2];
        board.orientation = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0];
        board.turn_axis = [0.0, 0.0, 1.0];
        board.turn_rate = PI;
        board.camera_pull = 2.0;

        let mut instance = instance(common, board, BillboardTuning::default());
        instance.placement.plug_scale = 2.0;
        let camera = camera(Vec3::new(0.0, 0.0, 10.0));
        let frame = frame(&camera);
        instance.update(0.5, frame, 60.0);
        assert!(!instance.parts()[0].state().shown);
        assert_eq!(instance.parts()[0].state().position, Vec3::new(0.0, 0.0, 2.0));
        let mut draws = Vec::new();
        instance.draw(frame, &mut draws);
        let first_pair = std::mem::take(&mut draws);
        let [first, second] = first_pair.as_slice() else {
            panic!("expected two boards");
        };
        assert_eq!(first, second);
        quad(
            first,
            [
                [0.0, -4.0, 3.5],
                [0.0, 4.0, 3.5],
                [0.0, 4.0, 4.5],
                [0.0, -4.0, 4.5],
            ],
            127,
        );
        assert!(matches!(first, Primitive::Quad { surface, .. } if surface.texture.is_none()));

        instance.update(0.5, frame, 60.0);
        instance.draw(frame, &mut draws);
        assert!(draws.is_empty());
        instance.stop(false);
        instance.update(0.5, frame, 60.0);
        assert_eq!(instance.parts()[0].state().life, PartLife::Dying);
        instance.update(0.5, frame, 60.0);
        assert_eq!(instance.parts()[0].state().life, PartLife::Dead);
        instance.start();
        instance.update(0.5, frame, 60.0);
        instance.draw(frame, &mut draws);
        assert_eq!(draws, first_pair);
    }

    #[test]
    fn t_fxr_03_board_flipbook_and_lifecycle_use_rounded_clock() {
        let (mut common, board) = asset(BillboardMode::Facing);
        common.life = 0.3;
        common.fade_in = 0.0;
        common.fade_out = 0.5;
        common.frame_rate = 18.0;
        common.frame_flags = 1;
        common.frames = (0..8).map(|i| Some(format!("textures/f{i}"))).collect();
        let mut instance = instance(common, board, BillboardTuning::default());
        let camera = camera(Vec3::new(0.0, 0.0, 10.0));
        let frame = frame(&camera);
        for step in 1..=12 {
            instance.update(0.033_333_333_f64 as f32, frame, 60.0);
            let state = instance.parts()[0].state();
            assert_eq!(
                state.life,
                if step < 10 {
                    PartLife::Live
                } else {
                    PartLife::Dying
                }
            );
            if step == 10 {
                assert_eq!(state.clock, 0.3);
            }
        }
        let mut draws = Vec::new();
        instance.draw(frame, &mut draws);
        assert!(matches!(&draws[0], Primitive::Quad { surface, .. }
            if surface.texture.as_deref() == Some("textures/f6")));
    }

    // FXR-042 (Q-2314): a negative `camera_pull` moves a facing quad away from the camera, on the line from the camera
    // through its origin: -0.4 draws it 0.4 m farther than 0.
    #[test]
    fn fxr_042_q2314_a_negative_camera_pull_moves_the_quad_away_from_the_camera() {
        let eye = Vec3::new(3.0, 4.0, 12.0);
        let view = camera(eye);
        let corners = |pull: f32| {
            let (common, mut board) = asset(BillboardMode::Facing);
            board.camera_pull = pull;
            let mut facing = instance(common, board, BillboardTuning::default());
            let mut draws = Vec::new();
            facing.update(1.0 / 30.0, frame(&view), 60.0);
            facing.draw(frame(&view), &mut draws);
            let Primitive::Quad { vertices, .. } = &draws[0] else {
                panic!("expected a billboard quad");
            };
            vertices.map(|vertex| vertex.position)
        };
        let (still, away) = (corners(0.0), corners(-0.4));
        let line = -eye.normalize();
        for (still, away) in still.iter().zip(&away) {
            assert!((*away - *still).abs_diff_eq(line * 0.4, 1e-5), "{away} - {still}");
        }
        let centre = |corners: [Vec3; 4]| corners.iter().copied().sum::<Vec3>() / 4.0;
        let (near, far) = (centre(still).distance(eye), centre(away).distance(eye));
        assert!((far - near - 0.4).abs() < 1e-4, "{near} {far}");
    }

    #[test]
    fn t_fxr_05_ground_pull_and_upright_profile_switches() {
        let (common, mut board) = asset(BillboardMode::Facing);
        board.flags = 1;
        board.camera_pull = 1.0;
        let mut facing = instance(common, board, BillboardTuning::default());
        facing.placement.position = 2.0 * Vec3::Y;
        let view = camera(Vec3::new(0.0, 2.0, 10.0));
        let mut draws = Vec::new();
        facing.update(1.0 / 30.0, frame(&view), 60.0);
        facing.draw(frame(&view), &mut draws);
        quad(
            &draws[0],
            [
                [-1.0, 5.0, 1.0],
                [1.0, 5.0, 1.0],
                [1.0, 1.0, 1.0],
                [-1.0, 1.0, 1.0],
            ],
            255,
        );
        assert!(matches!(&draws[0], Primitive::Quad { surface, .. } if surface.sort_distance == 9.0));

        let (common, mut board) = asset(BillboardMode::Upright);
        board.flags = 1;
        board.camera_pull = 1.0;
        let mut upright = instance(common, board, BillboardTuning::default());
        upright.placement.position = 2.0 * Vec3::Y;
        let view = camera(Vec3::new(10.0, 2.0, 0.0));
        draws.clear();
        upright.update(1.0 / 30.0, frame(&view), 60.0);
        upright.draw(frame(&view), &mut draws);
        quad(
            &draws[0],
            [
                [1.0, 6.0, 1.0],
                [1.0, 4.0, -1.0],
                [1.0, 0.0, -1.0],
                [1.0, 2.0, 1.0],
            ],
            255,
        );

        let source = MemorySource::new()
            .with("profile/profile.toml", "name = 'effects'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['effects']")
            .with("profile/effects.toml", "turn_quantum = 0.0001\nupright_double_roll = true\npull_forward = 'look_at'\nscreen_depth_factor = 1.5\npull_margin = 0.25");
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let switched = BillboardTuning::from_profile(&profile);
        assert_eq!(switched.turn_quantum, 0.0001);
        assert_eq!(switched.screen_depth_factor, 1.5);

        let (mut common, mut board) = asset(BillboardMode::Upright);
        common.spin = [FRAC_PI_2, 10.0, 20.0];
        board.flags = 1;
        board.camera_pull = 2.0;
        let view = camera(Vec3::new(0.0, 4.0, 4.0));
        for (tuning, expected) in [
            (
                BillboardTuning {
                    pull_margin: 0.25,
                    ..BillboardTuning::default()
                },
                [
                    [-4.0, 7.5, 3.5],
                    [-4.0, 7.5, 3.5],
                    [4.0, 7.5, 3.5],
                    [4.0, 7.5, 3.5],
                ],
            ),
            (
                switched,
                [
                    [2.0, -7.0, -1.0],
                    [-2.0, -11.0, -1.0],
                    [-2.0, -3.0, -1.0],
                    [2.0, 1.0, -1.0],
                ],
            ),
        ] {
            let mut instance = instance(common.clone(), board, tuning);
            instance.placement.position = Vec3::new(0.0, 2.0, 4.0);
            instance.placement.plug_scale = 2.0;
            instance.update(1.0, frame(&view), 60.0);
            draws.clear();
            instance.draw(frame(&view), &mut draws);
            quad(&draws[0], expected, 255);
        }
    }

    #[test]
    fn t_fxr_05_screen_uses_camera_rotation_depth_and_wrapped_frame() {
        let (mut common, mut board) = asset(BillboardMode::Screen);
        common.offset = [1.0, 2.0, 3.0];
        common.frame_rate = 1.0;
        common.frame_flags = 1;
        board.flags = 1;
        board.camera_pull = 10.0;
        let tuning = BillboardTuning {
            screen_depth_factor: 2.0,
            ..BillboardTuning::default()
        };
        let mut instance = instance(common, board, tuning);
        instance.placement.position = Vec3::splat(100.0);
        instance.placement.plug_scale = 7.0;
        let mut view = camera(Vec3::new(10.0, 20.0, 30.0));
        view.rotation = Mat3::from_rotation_z(FRAC_PI_2);
        instance.update(2.0, frame(&view), 60.0);
        let mut draws = Vec::new();
        instance.draw(frame(&view), &mut draws);
        quad(
            &draws[0],
            [
                [7.0, 21.0, 26.5],
                [7.0, 23.0, 26.5],
                [11.0, 23.0, 26.5],
                [11.0, 21.0, 26.5],
            ],
            255,
        );
        assert!(
            matches!(&draws[0], Primitive::Quad { surface, .. } if surface.texture.as_deref() == Some("textures/board"))
        );
    }
}
