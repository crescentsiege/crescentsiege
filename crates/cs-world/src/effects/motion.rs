//! Request placement and movement (FXR-091 to FXR-093).

use std::f32::consts::FRAC_PI_4;

use cs_profile::Profile;
use glam::Vec3;

use super::EffectCamera;
use super::hit::{EffectEntity, EffectWorld};
use super::instance::Placement;
use super::math::unit_or_zero;
use super::request::{Destination, EffectRequest, EntityJoint, ProjectileAim, RequestTuning, StartError};

/// The motion and any parameters supplied by a gameplay request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Motion {
    /// Let the profile choose, falling back to fixed motion.
    Unspecified,
    Straight,
    Homing,
    Arc {
        speed: f32,
    },
    Fixed,
    Float {
        column: f32,
    },
    Sweep,
}

impl Motion {
    pub fn resolve(self, profile: &Profile, effect_id: u32) -> Self {
        use cs_profile::{ProfileValue, engine::effects::MOTION};

        if self != Self::Unspecified {
            return self;
        }
        let binding = match profile.get(MOTION) {
            Some(ProfileValue::Record(bindings)) => bindings.get(&effect_id.to_string()),
            _ => None,
        };
        match binding {
            Some(ProfileValue::Str(name)) => match name.as_str() {
                "straight" => Self::Straight,
                "homing" => Self::Homing,
                "sweep" => Self::Sweep,
                _ => Self::Fixed,
            },
            _ => Self::Fixed,
        }
    }

    pub(super) fn is_projectile(self) -> bool {
        matches!(self, Self::Straight | Self::Homing | Self::Arc { .. })
    }

    pub(super) fn parameters_are_valid(self) -> bool {
        match self {
            Self::Arc { speed } => speed.is_finite() && speed >= 0.0,
            Self::Float { column } => column.is_finite(),
            _ => true,
        }
    }
}

/// Profile tuning for request placement and motion (FXR-121).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionSettings {
    pub target_scale_max: f32,
    pub arc_angle: f32,
    pub arc_gravity: f32,
    pub float_spacing: f32,
    pub sweep_ahead: f32,
    pub sweep_side: f32,
}

impl Default for MotionSettings {
    fn default() -> Self {
        Self {
            target_scale_max: 16.0,
            arc_angle: FRAC_PI_4,
            arc_gravity: 9.8,
            float_spacing: 0.52,
            sweep_ahead: 10.0,
            sweep_side: 25.0,
        }
    }
}

impl MotionSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        let get = |key, default| profile.float(key).map_or(default, |value| value as f32);
        Self {
            target_scale_max: get("effects.target_scale_max", defaults.target_scale_max),
            arc_angle: get("effects.arc_angle", defaults.arc_angle),
            arc_gravity: get("effects.arc_gravity", defaults.arc_gravity),
            float_spacing: get("effects.float_spacing", defaults.float_spacing),
            sweep_ahead: get("effects.sweep_ahead", defaults.sweep_ahead),
            sweep_side: get("effects.sweep_side", defaults.sweep_side),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MotionState {
    last_destination: Vec3,
    flight_time: f64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct StartPlacement {
    pub position: Vec3,
    pub direction: Vec3,
    pub target_scale: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MotionStep {
    pub end: Vec3,
    pub direction: Vec3,
}

impl MotionState {
    pub(super) fn destination(&self) -> Vec3 {
        self.last_destination
    }

    pub(super) fn start(
        request: &EffectRequest,
        forward: Vec3,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        settings: MotionSettings,
        projectile_aim: ProjectileAim,
    ) -> Result<(Self, StartPlacement), StartError> {
        let source = request.source.and_then(|joint| world.entity(joint.entity));
        let target = request.destination.entity().and_then(|id| world.entity(id));
        let destination = match request.destination {
            Destination::Point(point) => point,
            Destination::Entity(joint) => destination_point(
                world,
                target.ok_or(StartError::MissingTarget(joint.entity))?,
                joint,
                request.motion,
                false,
                projectile_aim,
            ),
            Destination::HighestJoint(entity) => return Err(StartError::MissingTarget(entity)),
        };
        let mut position = request
            .source
            .zip(source)
            .map_or(destination, |(joint, entity)| source_point(world, entity, joint));
        let facing = source.map_or(forward, EffectEntity::facing);
        let mut direction = aim(destination - position, facing);
        let same_entity = source.is_some_and(|source| target.is_some_and(|target| source.id == target.id));

        match request.motion {
            Motion::Arc { .. } => direction = aim(horizontal(destination - position), facing),
            Motion::Unspecified | Motion::Fixed => {
                position = destination;
                direction = aim(horizontal(if same_entity { facing } else { direction }), forward);
            }
            Motion::Float { column } => {
                let right = camera.screen_right();
                position = destination + right * settings.float_spacing * column;
                direction = aim(right, forward);
            }
            Motion::Sweep => {
                let right = camera.screen_right();
                direction = if settings.sweep_side >= 0.0 { right } else { -right };
                position -= camera.horizontal_back() * settings.sweep_ahead;
                position -= direction * settings.sweep_side.abs();
                direction = aim(direction, forward);
            }
            Motion::Straight | Motion::Homing => {}
        }

        let target_scale = target.filter(|_| !same_entity).map_or(1.0, |target| {
            (2.0 * target.radius)
                .max(target.height)
                .min(settings.target_scale_max)
        });
        if !destination.is_finite()
            || !position.is_finite()
            || !direction.is_finite()
            || !target_scale.is_finite()
        {
            return Err(StartError::InvalidPlacement);
        }
        Ok((
            Self {
                last_destination: destination,
                flight_time: 0.0,
            },
            StartPlacement {
                position,
                direction,
                target_scale,
            },
        ))
    }

    pub(super) fn step(
        &mut self,
        request: &EffectRequest,
        context: &MotionContext<'_>,
        current: Placement,
        speed: f32,
        dt: f32,
        tuning: RequestTuning,
    ) -> MotionStep {
        let MotionContext {
            world,
            camera,
            settings,
        } = *context;
        let forward = current.forward();
        let target = if let Destination::Entity(joint) = request.destination {
            world.entity(joint.entity).inspect(|&entity| {
                self.last_destination =
                    destination_point(world, entity, joint, request.motion, true, tuning.aim);
            })
        } else {
            None
        };
        let mut direction = current.direction();
        let end = match request.motion {
            Motion::Straight | Motion::Sweep => current.position + direction * speed * dt,
            Motion::Homing => {
                if target.is_some() {
                    direction = glam::Mat3::from_rotation_y(tuning.yaw)
                        * aim(self.last_destination - current.position, forward);
                }
                current.position + direction * speed * dt
            }
            Motion::Arc { speed: arc_speed } => {
                let (sin, cos) = f64::from(settings.arc_angle).sin_cos();
                let speed = f64::from(if arc_speed > 0.0 { arc_speed } else { speed });
                let dt = f64::from(dt);
                let mid_time = self.flight_time + dt * 0.5;
                self.flight_time += dt;
                // The difference between the parabola's offsets at the two flight times.
                let horizontal_step = speed * cos * dt;
                let vertical_step = (speed * sin - f64::from(settings.arc_gravity) * mid_time) * dt;
                (current.position.as_dvec3()
                    + direction.as_dvec3() * horizontal_step
                    + Vec3::Y.as_dvec3() * vertical_step)
                    .as_vec3()
            }
            Motion::Unspecified | Motion::Fixed => {
                if let Some(target) = target
                    && request.source.is_some_and(|source| source.entity == target.id)
                {
                    direction = aim(horizontal(target.facing()), forward);
                }
                self.last_destination
            }
            Motion::Float { column } => {
                let right = camera.screen_right();
                direction = aim(right, forward);
                self.last_destination + right * settings.float_spacing * column
            }
        };
        MotionStep { end, direction }
    }
}

pub(super) fn ballistic_speed(delta: Vec3, settings: MotionSettings) -> Option<f32> {
    let d = f64::from(delta.x).hypot(f64::from(delta.z));
    let (sin, cos) = f64::from(settings.arc_angle).sin_cos();
    let denominator = 2.0 * cos * (d * sin - f64::from(delta.y) * cos);
    let speed = (f64::from(settings.arc_gravity) * d * d / denominator).sqrt() as f32;
    (d > 0.0 && cos > 0.0 && denominator > 0.0 && speed.is_finite() && speed > 0.0).then_some(speed)
}

pub(super) struct MotionContext<'a> {
    pub world: &'a dyn EffectWorld,
    pub camera: &'a EffectCamera,
    pub settings: MotionSettings,
}

fn source_point(world: &dyn EffectWorld, entity: EffectEntity, joint: EntityJoint) -> Vec3 {
    if entity.is_object() {
        entity.bounds_centre()
    } else if joint.joint == -1 {
        entity.bottom_centre()
    } else {
        world
            .joint_position(entity.id, joint.joint)
            .unwrap_or(entity.position)
    }
}

/// Where an instance at `entity` aims. With `projectile_aim` `middle` (Q-2698) a projectile flies to the middle of a
/// character's box as the hit test places it (FXR-094); otherwise to `joint`.
fn destination_point(
    world: &dyn EffectWorld,
    entity: EffectEntity,
    joint: EntityJoint,
    motion: Motion,
    refreshing: bool,
    projectile_aim: ProjectileAim,
) -> Vec3 {
    let point = if entity.is_object() {
        entity.bounds_centre()
    } else if projectile_aim == ProjectileAim::Middle && motion.is_projectile() {
        entity.box_centre()
    } else if joint.joint == -1 {
        entity.bottom_centre()
    } else {
        world.joint_position(entity.id, joint.joint).unwrap_or_else(|| {
            if refreshing && motion == Motion::Homing {
                entity.position
            } else {
                entity.position + Vec3::Y * (entity.height * 0.5)
            }
        })
    };
    if joint.joint == -1 && matches!(motion, Motion::Float { .. }) {
        point + Vec3::Y * entity.height
    } else {
        point
    }
}

/// Destination with joint −1 raised by half the struck entity's height (FXR-092).
pub fn strike_point(world: &dyn EffectWorld, id: u32) -> Option<Vec3> {
    let entity = world.entity(id)?;
    Some(centre_strike_point(entity))
}

pub fn centre_strike_point(entity: EffectEntity) -> Vec3 {
    let anchor = if entity.is_object() {
        entity.bounds_centre()
    } else {
        entity.bottom_centre()
    };
    anchor + Vec3::Y * (entity.height * 0.5)
}

/// Weapon trail segments in world space, ordered right hand then left hand (FXR-092).
#[derive(Debug, Default, Clone, Copy)]
pub struct StrikePose {
    pub trails: [Option<[Vec3; 2]>; 2],
    pub right_tip: Option<Vec3>,
    pub attacker_root: Option<Vec3>,
    pub target_root_offset: Option<Vec3>,
}

pub fn weapon_strike_point(
    attacker: EffectEntity,
    target: EffectEntity,
    pose: StrikePose,
    object_hit: impl FnOnce(Vec3, Vec3) -> Option<Vec3>,
) -> Vec3 {
    let start = pose
        .right_tip
        .or(pose.trails[0].map(|[_, tip]| tip))
        .or(pose.attacker_root)
        .unwrap_or(attacker.position + Vec3::Y * (attacker.height * 0.5));
    if target.is_object() {
        return object_hit(start, attacker.facing()).unwrap_or_else(|| {
            let middle = target.position + Vec3::Y * (target.height * 0.5);
            start + attacker.radius * (middle - start).normalize_or_zero()
        });
    }
    for [base, tip] in pose.trails.into_iter().flatten() {
        if let Some(hit) = target.strike_box_hit(base, 2.0 * tip - base) {
            return hit;
        }
    }
    let joint = target.position + pose.target_root_offset.unwrap_or(Vec3::Y * (target.height * 0.5));
    target
        .strike_box_hit(start, joint)
        .unwrap_or_else(|| joint + (target.height / 3.0) * (start - joint).normalize_or_zero())
}

fn horizontal(vector: Vec3) -> Vec3 {
    vector.with_y(0.0)
}

fn aim(direction: Vec3, fallback: Vec3) -> Vec3 {
    let direction = unit_or_zero(direction);
    if direction == Vec3::ZERO {
        fallback
    } else {
        direction
    }
}
