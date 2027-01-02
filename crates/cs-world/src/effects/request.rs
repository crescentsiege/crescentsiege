//! Gameplay requests, hit and sound events, and line trails (FXR-090 to FXR-102).

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use cs_formats::effect::Effect;
use glam::Vec3;

use super::hit::{EffectWorld, Probe, ProjectileSettings, ShotAim};
use super::instance::{CreateError, EffectRuntime, Instance, InstanceLife, Placement};
use super::math::forward_axis;
use super::motion::{Motion, MotionContext, MotionSettings, MotionState, StartPlacement, ballistic_speed};
use super::part::EffectFrame;
use super::table::{EffectLibrary, EffectRow, EffectTableError};
use super::{EffectCamera, Primitive, PrimitiveSink, TrailVertex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityJoint {
    pub entity: u32,
    /// Joint −1 is the character box's bottom centre.
    pub joint: i16,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Destination {
    Entity(EntityJoint),
    HighestJoint(u32),
    Point(Vec3),
}

impl Destination {
    pub fn entity(self) -> Option<u32> {
        match self {
            Self::Entity(joint) => Some(joint.entity),
            Self::HighestJoint(entity) => Some(entity),
            Self::Point(_) => None,
        }
    }
}

/// Create one tag per cast and clone it into all of that cast's projectiles ([`Self::projectile`] gives each its
/// index). Only the first hit of a tagged cast emits a report (FXR-095), with the index of the projectile that hit.
/// Under `skills.straight_shots` each projectile takes a tag of its own ([`Self::own_report`]) and reports its own
/// first hit (SKC-053, Q-2650).
#[derive(Debug, Clone)]
pub struct CastTag {
    cast: u32,
    projectile: u8,
    reported: Arc<AtomicBool>,
}

impl CastTag {
    pub fn new(cast: u32) -> Self {
        Self {
            cast,
            projectile: 0,
            reported: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cast(&self) -> u32 {
        self.cast
    }

    /// The projectile's index in its cast, 0 first.
    pub fn index(&self) -> u8 {
        self.projectile
    }

    /// Projectile `index` of the same cast, sharing the cast's one report (FXR-095).
    pub fn projectile(&self, index: u8) -> Self {
        Self {
            projectile: index,
            ..self.clone()
        }
    }

    /// SKC-053 (Q-2650): projectile `index` of the same cast with a report of its own, for a straight shot.
    pub fn own_report(&self, index: u8) -> Self {
        Self {
            cast: self.cast,
            projectile: index,
            reported: Arc::new(AtomicBool::new(false)),
        }
    }

    fn report(&self, target: Option<u32>, point: Vec3) -> Option<ProjectileHit> {
        (!self.reported.swap(true, Ordering::Relaxed)).then_some(ProjectileHit {
            cast: self.cast,
            target,
            point,
            projectile: self.projectile,
        })
    }
}

#[derive(Debug, Clone)]
pub struct EffectRequest {
    pub effect_id: u32,
    pub source: Option<EntityJoint>,
    pub destination: Destination,
    pub motion: Motion,
    pub tag: Option<CastTag>,
}

/// What an entity's pose says about its highest joint (FXR-098, Q-1558).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighestJoint {
    /// The entity's model or pose is not loaded yet.
    Pending,
    /// The entity's model has no joints.
    NoJoints,
    Joint(i16),
}

impl HighestJoint {
    /// Picks the joint highest above the feet from character-space joint matrices placed by `world`.
    pub fn of(world: glam::Mat4, joints: &[glam::Mat4]) -> Self {
        joints
            .iter()
            .enumerate()
            .map(|(index, matrix)| (index, (world * *matrix).transform_point3(Vec3::ZERO).y))
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .and_then(|(index, _)| i16::try_from(index).ok())
            .map_or(Self::NoJoints, Self::Joint)
    }
}

/// Whether a request may start now (FXR-098).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// At `highest` on an entity whose pose isn't loaded yet: try again later.
    Waiting,
    /// At `highest` on an entity whose model has no joints: start nothing.
    Never,
}

impl EffectRequest {
    /// Replaces a `highest` destination by the entity's highest joint. It never falls back to joint −1:
    /// while the pose is missing the request stays unresolved and reports `Waiting` (FXR-098).
    pub fn resolve_highest_joint(&mut self, highest: impl FnOnce(u32) -> HighestJoint) -> Readiness {
        let Destination::HighestJoint(entity) = self.destination else {
            return Readiness::Ready;
        };
        match highest(entity) {
            HighestJoint::Pending => Readiness::Waiting,
            HighestJoint::NoJoints => Readiness::Never,
            HighestJoint::Joint(joint) => {
                let joint = EntityJoint { entity, joint };
                self.destination = Destination::Entity(joint);
                self.source = self.source.or(Some(joint));
                Readiness::Ready
            }
        }
    }
}

/// Report data for FXR-095. The gameplay caller owns network emission.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectileHit {
    pub cast: u32,
    pub target: Option<u32>,
    pub point: Vec3,
    /// The index in its cast of the projectile that hit, 0 first (SKS-038, Q-2650).
    pub projectile: u8,
}

/// Positional effect-sound request (AUD-040). The audio layer applies its camera-distance test.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectSound {
    pub sound_id: u32,
    pub position: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectHandle(u64);

impl EffectHandle {
    pub fn serial(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StartedEffect {
    /// Sound-only rows have no instance handle.
    pub handle: Option<EffectHandle>,
    pub sound: Option<EffectSound>,
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Table(#[from] EffectTableError),
    #[error(transparent)]
    Create(#[from] CreateError),
    #[error("effect target entity {0} is unavailable")]
    MissingTarget(u32),
    #[error("invalid effect motion parameters or placement")]
    InvalidPlacement,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RequestTuning {
    pub yaw: f32,
    pub landing: Option<f32>,
    pub predicted_speed: Option<f32>,
    pub collide: Option<bool>,
    /// SKC-053 (Q-2650): a straight shot under `skills.straight_shots` keeps the direction it started with past its
    /// landing time, at the same speed, until it meets something or is stopped; it does not end at the landing.
    pub fly_on: bool,
    /// FXR-105 (Q-2698): the skill's `projectile_aim` for a projectile at an entity.
    pub aim: ProjectileAim,
}

/// FXR-105, FXR-106 (Q-2698): what a projectile (`straight`, `homing` or `arc`) at an entity flies to, the skills
/// column `projectile_aim`. A `straight` or `arc` instance takes its aim point once, when it starts; a `homing` one
/// again each frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ProjectileAim {
    /// FXR-106's choice: the destination's joint, which the caller picked (`effects.homing_joint` for `homing` when
    /// that key is set, else the skill's `target_joint`).
    #[default]
    Default,
    /// The middle of the target's box (CHR-004) placed by its position, heading and scale, as the hit test places it
    /// (FXR-094); an object's bounds centre.
    Middle,
    /// The skill's `target_joint`, also for `homing`; the destination's joint, which the caller picked.
    Joint,
}

impl ProjectileAim {
    /// The column's value name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Middle => "middle",
            Self::Joint => "joint",
        }
    }

    /// The column's value, or `Default` for none or a name it does not know.
    pub fn from_name(name: Option<&str>) -> Self {
        match name {
            Some("middle") => Self::Middle,
            Some("joint") => Self::Joint,
            _ => Self::Default,
        }
    }
}

#[derive(Debug)]
pub struct RequestState {
    request: EffectRequest,
    motion: MotionState,
    trail: Option<LineTrail>,
    tuning: RequestTuning,
    distance: f32,
    age: f32,
    /// The destination point taken when the instance started (Q-2698): where a `straight` instance aims.
    aim_point: Vec3,
}

impl RequestState {
    pub fn request(&self) -> &EffectRequest {
        &self.request
    }

    /// The point the instance aimed at when it started, and the `projectile_aim` value that chose it (Q-2698).
    pub fn aim(&self) -> ShotAim {
        ShotAim {
            point: self.aim_point,
            aim: self.tuning.aim,
        }
    }

    fn prepare(
        mut request: EffectRequest,
        forward: Vec3,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        settings: MotionSettings,
        trail: Option<LineTrail>,
        tuning: RequestTuning,
    ) -> Result<(Self, StartPlacement), StartError> {
        // An unresolved `highest` destination is refused by the motion start (FXR-098).
        request.resolve_highest_joint(|entity| world.highest_joint(entity));
        if request.motion == Motion::Unspecified {
            request.motion = Motion::Fixed;
        }
        if !request.motion.parameters_are_valid()
            || !tuning.yaw.is_finite()
            || tuning.landing.is_some_and(|time| !time.is_finite() || time < 0.0)
            || tuning
                .predicted_speed
                .is_some_and(|speed| !speed.is_finite() || speed < 0.0)
        {
            return Err(StartError::InvalidPlacement);
        }
        let (motion, mut placement) =
            MotionState::start(&request, forward, world, camera, settings, tuning.aim)?;
        let aim_point = motion.destination();
        let delta = aim_point - placement.position;
        let distance = delta.length();
        if let Motion::Arc { speed } = request.motion {
            request.motion = Motion::Arc {
                speed: ballistic_speed(delta, settings).unwrap_or(speed),
            };
        }
        let trail = trail.filter(|trail| distance > trail.length);
        placement.direction = glam::Mat3::from_rotation_y(tuning.yaw) * placement.direction;
        Ok((
            Self {
                request,
                motion,
                trail,
                tuning,
                distance,
                age: 0.0,
                aim_point,
            },
            placement,
        ))
    }
}

#[derive(Debug)]
struct LineTrail {
    length: f32,
    head: [u8; 4],
    tail: [u8; 4],
    travelled: f64,
}

impl LineTrail {
    fn for_request(row: EffectRow<'_>, motion: Motion) -> Option<Self> {
        (motion == Motion::Straight && row.line_length > 0.0).then(|| Self {
            length: row.line_length,
            head: std::array::from_fn(|i| row.line_head.get(i).unwrap_or(255)),
            tail: std::array::from_fn(|i| row.line_tail.get(i).unwrap_or(255)),
            travelled: 0.0,
        })
    }

    fn primitive(&self, position: Vec3, direction: Vec3, total: f32) -> Option<Primitive> {
        let max = f64::from(self.length);
        let total = f64::from(total);
        let length = if self.travelled < max {
            self.travelled
        } else {
            max * (total - self.travelled) / (total - max)
        };
        (length > 0.0).then_some(Primitive::LineTrail {
            vertices: [
                TrailVertex {
                    position,
                    colour: self.head,
                },
                TrailVertex {
                    position: position - direction * length as f32,
                    colour: self.tail,
                },
            ],
        })
    }
}

impl EffectRuntime<RequestState> {
    /// Starts an effect table row. A sound request is returned only when the start succeeds.
    pub fn start_effect(
        &mut self,
        library: &mut EffectLibrary<'_>,
        request: EffectRequest,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        settings: MotionSettings,
    ) -> Result<StartedEffect, StartError> {
        self.start_tuned_effect(
            library,
            request,
            world,
            camera,
            settings,
            RequestTuning::default(),
        )
    }

    pub fn start_tuned_effect(
        &mut self,
        library: &mut EffectLibrary<'_>,
        request: EffectRequest,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        settings: MotionSettings,
        tuning: RequestTuning,
    ) -> Result<StartedEffect, StartError> {
        self.start_row(None, library, request, world, camera, settings, tuning)
    }

    /// Takes the handle of a request whose start waits for its bundle (ENG-067). Its serial is taken now, so it
    /// seeds the same random stream as an immediate start would (FXR-004); [`Self::start_reserved_effect`] starts
    /// it later.
    pub fn reserve_effect(&mut self) -> Result<EffectHandle, CreateError> {
        self.reserve_serial().map(EffectHandle)
    }

    /// As [`Self::start_tuned_effect`], for a handle from [`Self::reserve_effect`]: the instance takes its serial.
    /// A row without a visual still gives its sound, and no instance.
    #[allow(
        clippy::too_many_arguments,
        reason = "the reserved handle and the arguments of a start"
    )]
    pub fn start_reserved_effect(
        &mut self,
        handle: EffectHandle,
        library: &mut EffectLibrary<'_>,
        request: EffectRequest,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        settings: MotionSettings,
        tuning: RequestTuning,
    ) -> Result<StartedEffect, StartError> {
        self.start_row(Some(handle), library, request, world, camera, settings, tuning)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the reserved handle and the arguments of a start"
    )]
    fn start_row(
        &mut self,
        reserved: Option<EffectHandle>,
        library: &mut EffectLibrary<'_>,
        request: EffectRequest,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        settings: MotionSettings,
        tuning: RequestTuning,
    ) -> Result<StartedEffect, StartError> {
        let row = library
            .table()
            .get(request.effect_id)
            .ok_or(EffectTableError::UnknownId(request.effect_id))?;
        let sound_id = row.sound.filter(|&id| id > 0);
        let trail = LineTrail::for_request(row, request.motion);
        let asset = library.request_bundle(request.effect_id)?;
        let forward = asset
            .as_ref()
            .map_or(Vec3::Z, |asset| forward_axis(asset.forward));
        let (state, placement) =
            RequestState::prepare(request, forward, world, camera, settings, trail, tuning)?;
        let handle = asset
            .map(|asset| self.spawn_placed(reserved, asset, state, placement))
            .transpose()?;
        let sound = sound_id.map(|sound_id| EffectSound {
            sound_id,
            position: placement.position,
        });
        Ok(StartedEffect { handle, sound })
    }

    /// Starts a request with an already loaded bundle, for numeric verification.
    pub fn start_bundle(
        &mut self,
        asset: Arc<Effect>,
        request: EffectRequest,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        settings: MotionSettings,
    ) -> Result<EffectHandle, StartError> {
        self.start_tuned_bundle(asset, request, world, camera, settings, RequestTuning::default())
    }

    pub fn start_tuned_bundle(
        &mut self,
        asset: Arc<Effect>,
        request: EffectRequest,
        world: &dyn EffectWorld,
        camera: &EffectCamera,
        settings: MotionSettings,
        tuning: RequestTuning,
    ) -> Result<EffectHandle, StartError> {
        let (state, placement) = RequestState::prepare(
            request,
            forward_axis(asset.forward),
            world,
            camera,
            settings,
            None,
            tuning,
        )?;
        Ok(self.spawn_placed(None, asset, state, placement)?)
    }

    fn spawn_placed(
        &mut self,
        reserved: Option<EffectHandle>,
        asset: Arc<Effect>,
        state: RequestState,
        start: StartPlacement,
    ) -> Result<EffectHandle, CreateError> {
        let place = |placement: &mut Placement| {
            placement.position = start.position;
            placement.set_direction(start.direction);
            placement.target_scale = start.target_scale;
        };
        let instance = match reserved {
            Some(handle) => self.spawn_request_as(handle.0, asset, state, place)?,
            None => self.spawn_request(asset, state, place)?,
        };
        Ok(EffectHandle(instance.serial()))
    }

    /// Ends a live request by handle with its normal fade (FXR-097).
    pub fn stop_effect(&mut self, handle: EffectHandle) -> bool {
        if let Some(instance) = self.request_mut(handle.0)
            && instance.life() == InstanceLife::Live
        {
            instance.stop(false);
            return true;
        }
        false
    }

    /// Reconciles the provisional flight with the server's landing time without recreating it.
    pub fn retime_effect(&mut self, handle: EffectHandle, landing: f32) {
        if landing.is_finite()
            && landing >= 0.0
            && let Some(state) = self.request_mut(handle.0).and_then(Instance::request_mut)
        {
            state.tuning.landing = Some(landing);
            state.tuning.predicted_speed = None;
        }
    }

    pub fn effect_is_live(&mut self, handle: EffectHandle) -> bool {
        self.request_mut(handle.0)
            .is_some_and(|instance| instance.life() == InstanceLife::Live)
    }

    /// Refreshes destinations and handles hits before advancing the instances in creation order.
    pub fn update_effects(
        &mut self,
        dt: f32,
        frame: EffectFrame<'_>,
        world: &dyn EffectWorld,
        motion: MotionSettings,
        projectile: ProjectileSettings,
        mut emit_hit: impl FnMut(ProjectileHit),
    ) {
        let context = MotionContext {
            world,
            camera: frame.camera,
            settings: motion,
        };
        self.update_requests(dt, frame, |instance| {
            if let Some(hit) = step_request(instance, &context, projectile, dt) {
                emit_hit(hit);
            }
        });
    }

    /// Submits the request parts followed by all live request trails.
    pub fn draw_effects(&self, frame: EffectFrame<'_>, sink: &mut dyn PrimitiveSink) {
        self.draw_requests(frame, sink);
        self.draw_request_trails(sink);
    }

    /// Submits only the trails, for a caller that collects other effect parts first (FXR-074).
    pub fn draw_request_trails(&self, sink: &mut dyn PrimitiveSink) {
        for instance in self
            .requests()
            .iter()
            .filter(|instance| instance.life() == InstanceLife::Live)
        {
            let placement = instance.placement;
            if let Some(state) = instance.request()
                && let Some(trail) = &state.trail
                && let Some(primitive) =
                    trail.primitive(placement.position, placement.direction(), state.distance)
            {
                sink.submit(primitive);
            }
        }
    }
}

fn step_request(
    instance: &mut Instance<RequestState>,
    context: &MotionContext<'_>,
    projectile: ProjectileSettings,
    dt: f32,
) -> Option<ProjectileHit> {
    if instance.life() != InstanceLife::Live {
        return None;
    }
    let placement = instance.placement;
    let speed = instance.asset().speed;
    let state = instance.request_mut()?;
    let landing = state.tuning.landing.filter(|&time| time > 0.0);
    // SKC-053 (Q-2650): a shot that flies on is neither held nor stopped at its landing time.
    let fly_on = state.tuning.fly_on;
    let dt = match landing {
        Some(time) if !fly_on => dt.min((time - state.age).max(0.0)),
        _ => dt,
    };
    state.age += dt;
    let landed = !fly_on && landing.is_some_and(|time| state.age >= time);
    let speed = if matches!(state.request.motion, Motion::Arc { .. }) {
        speed
    } else {
        landing
            .map(|time| state.distance / time)
            .or(state.tuning.predicted_speed)
            .unwrap_or(speed)
    };
    let step = state
        .motion
        .step(&state.request, context, placement, speed, dt, state.tuning);
    if !step.end.is_finite() {
        instance.stop(true);
        return None;
    }
    let probe = if state.request.motion.is_projectile() && state.tuning.collide != Some(false) {
        projectile.probe(
            &state.request,
            ShotAim {
                point: state.aim_point,
                aim: state.tuning.aim,
            },
            context.world,
            placement.position,
            step.end,
        )
    } else {
        Probe::Continue
    };
    match probe {
        Probe::Stop => instance.stop(true),
        Probe::Hit { target, point } => {
            let report = state
                .request
                .tag
                .as_ref()
                .and_then(|tag| tag.report(target, point));
            instance.placement.position = point;
            instance.placement.set_direction(step.direction);
            instance.stop(false);
            return report;
        }
        Probe::Continue => {
            if let Some(trail) = &mut state.trail {
                trail.travelled += placement.position.as_dvec3().distance(step.end.as_dvec3());
            }
            instance.placement.position = step.end;
            instance.placement.set_direction(step.direction);
        }
    }
    if landed {
        instance.stop(false);
    }
    None
}

#[cfg(test)]
pub(super) mod tests {
    use std::f32::consts::{FRAC_PI_2, SQRT_2};

    use cs_formats::{
        effect::{EffectPart, GroundPart, PartCommon, PartKind},
        mesh::{BlendFactor, Bounds},
    };
    use cs_profile::{MemorySource, Profile, engine};
    use glam::{Mat3, Mat4};

    use super::*;
    use crate::effects::{
        EffectDetail, FlatGround,
        hit::{EffectEntity, EntityKind},
        motion::strike_point,
    };

    #[derive(Default)]
    pub(in crate::effects) struct World {
        pub(in crate::effects) entities: Vec<EffectEntity>,
        pub(in crate::effects) local: Option<u32>,
    }

    impl EffectWorld for World {
        fn entity(&self, id: u32) -> Option<EffectEntity> {
            self.entities.iter().copied().find(|e| e.id == id)
        }

        fn characters(&self) -> &[EffectEntity] {
            &self.entities
        }

        fn joint_position(&self, id: u32, joint: i16) -> Option<Vec3> {
            (joint == 1)
                .then(|| self.entity(id).map(|e| e.position + Vec3::Y))
                .flatten()
        }

        fn highest_joint(&self, id: u32) -> HighestJoint {
            self.entity(id)
                .map_or(HighestJoint::Pending, |_| HighestJoint::Joint(1))
        }

        fn local_player(&self) -> Option<EffectEntity> {
            self.entity(self.local?)
        }

        fn hostile(&self, shooter: u32, candidate: u32) -> bool {
            shooter != candidate
        }
    }

    pub(in crate::effects) fn camera() -> EffectCamera {
        EffectCamera {
            eye: Vec3::Z * 20.0,
            look_at: Vec3::ZERO,
            direction: Vec3::NEG_Z,
            rotation: Mat3::IDENTITY,
            near: 0.1,
            vertical_fov: 1.0,
            far: f32::INFINITY,
            aspect: None,
        }
    }

    pub(in crate::effects) fn frame(camera: &EffectCamera) -> EffectFrame<'_> {
        EffectFrame {
            camera,
            ground: &FlatGround {
                height: 0.0,
                lift: 0.1,
            },
            detail: EffectDetail::Full,
        }
    }

    pub(in crate::effects) fn bundle() -> Effect {
        Effect {
            life: 0.0,
            speed: 2.0,
            shake_delay: 0.0,
            forward: -1,
            flags: 1,
            parts: vec![EffectPart {
                common: PartCommon {
                    state: 0,
                    src_factor: BlendFactor::One,
                    dst_factor: BlendFactor::Zero,
                    start_time: 0.0,
                    life: 0.0,
                    fade_in: 0.0,
                    fade_out: 1.0,
                    hide_time: 0.0,
                    show_time: 0.0,
                    offset: [0.0; 3],
                    velocity: [0.0; 3],
                    acceleration: [0.0; 3],
                    spin: [0.0; 3],
                    frame_rate: 0.0,
                    frame_flags: 0,
                    frames: vec![None],
                },
                kind: PartKind::Ground(GroundPart {
                    size: [1.0, 1.0],
                    grow: [0.0; 2],
                    lift: 0.0,
                    flags: 0,
                }),
            }],
        }
    }

    pub(in crate::effects) fn character(id: u32, position: Vec3) -> EffectEntity {
        EffectEntity {
            id,
            position,
            heading: 0.0,
            scale: Vec3::ONE,
            kind: EntityKind::Player,
            radius: 1.5,
            height: 2.0,
            bounds: Bounds {
                min: [-0.5, 0.0, -0.5],
                max: [0.5, 2.0, 0.5],
            },
        }
    }

    fn entity_joint(entity: u32, joint: i16) -> EntityJoint {
        EntityJoint { entity, joint }
    }

    pub(in crate::effects) fn request(motion: Motion) -> EffectRequest {
        EffectRequest {
            effect_id: 1,
            source: Some(entity_joint(1, 1)),
            destination: Destination::Entity(entity_joint(2, 1)),
            motion,
            tag: None,
        }
    }

    fn close(actual: Vec3, expected: Vec3) {
        assert!(actual.abs_diff_eq(expected, 1e-5), "{actual} != {expected}");
    }

    #[test]
    fn t_fxr_10_highest_event_sets_its_source_at_the_start_pose() {
        use super::super::events::EventTable;
        let profile = Profile::load(
            &MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['effects']",
                )
                .with(
                    "profile/effects.toml",
                    "[events.quest_ready]\nids=[1]\njoint='highest'",
                ),
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let camera = camera();
        let mut runtime = EffectRuntime::new(1);
        let mut world = World {
            entities: vec![character(1, Vec3::Z)],
            local: None,
        };
        let request = EventTable::from_profile(&profile)
            .request(
                "quest_ready",
                Destination::Entity(entity_joint(1, -1)),
                None,
                runtime.presentation_random(),
            )
            .unwrap();
        assert_eq!(request.motion.resolve(&profile, 1), Motion::Fixed);
        let settings = MotionSettings::default();
        runtime
            .start_bundle(Arc::new(bundle()), request, &world, &camera, settings)
            .unwrap();
        close(runtime.requests()[0].placement.position, Vec3::Z + Vec3::Y);
        world.entities[0].heading = FRAC_PI_2;
        world.entities[0].position = Vec3::Z * 3.0;
        runtime.update_effects(
            0.25,
            frame(&camera),
            &world,
            settings,
            ProjectileSettings::default(),
            |_| unreachable!(),
        );
        close(runtime.requests()[0].placement.position, Vec3::Z * 3.0 + Vec3::Y);
        close(runtime.requests()[0].placement.direction(), Vec3::X);
    }

    fn highest_request(entity: u32) -> EffectRequest {
        EffectRequest {
            effect_id: 1,
            source: None,
            destination: Destination::HighestJoint(entity),
            motion: Motion::Fixed,
            tag: None,
        }
    }

    #[test]
    fn t_fxr_10_highest_waits_for_the_pose_and_never_falls_back_to_the_feet() {
        // Q-1558: before the pose loads the request stays at `highest`, never at joint −1.
        let mut marker = highest_request(7);
        assert_eq!(
            marker.resolve_highest_joint(|_| HighestJoint::Pending),
            Readiness::Waiting
        );
        assert_eq!(marker.destination, Destination::HighestJoint(7));
        assert_eq!(marker.source, None);
        // Once it loads, the same request lands on the highest joint.
        assert_eq!(
            marker.resolve_highest_joint(|entity| {
                assert_eq!(entity, 7);
                HighestJoint::Joint(4)
            }),
            Readiness::Ready
        );
        assert_eq!(marker.destination, Destination::Entity(entity_joint(7, 4)));
        assert_eq!(marker.source, Some(entity_joint(7, 4)));
        // A model without joints starts nothing.
        let mut jointless = highest_request(7);
        assert_eq!(
            jointless.resolve_highest_joint(|_| HighestJoint::NoJoints),
            Readiness::Never
        );
        assert_eq!(jointless.destination, Destination::HighestJoint(7));
        // Requests at a numbered joint are untouched.
        let mut numbered = request(Motion::Fixed);
        assert_eq!(
            numbered.resolve_highest_joint(|_| unreachable!()),
            Readiness::Ready
        );
        assert_eq!(numbered.destination, Destination::Entity(entity_joint(2, 1)));
    }

    #[test]
    fn t_fxr_10_highest_joint_of_a_pose() {
        let joints = [
            Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0)),
            Mat4::from_translation(Vec3::new(0.0, 0.2, 1.8)),
            Mat4::from_translation(Vec3::new(0.0, 1.7, 0.0)),
        ];
        assert_eq!(HighestJoint::of(Mat4::IDENTITY, &joints), HighestJoint::Joint(2));
        // Placement counts: lying along +z, joint 1 is the highest.
        let lying = Mat4::from_rotation_x(-FRAC_PI_2);
        assert_eq!(HighestJoint::of(lying, &joints), HighestJoint::Joint(1));
        assert_eq!(HighestJoint::of(Mat4::IDENTITY, &[]), HighestJoint::NoJoints);
    }

    #[test]
    fn t_fxr_10_unresolved_highest_starts_nothing() {
        struct Unloaded(World);
        impl EffectWorld for Unloaded {
            fn entity(&self, id: u32) -> Option<EffectEntity> {
                self.0.entity(id)
            }
            fn joint_position(&self, id: u32, joint: i16) -> Option<Vec3> {
                self.0.joint_position(id, joint)
            }
        }
        let world = Unloaded(World {
            entities: vec![character(1, Vec3::Z)],
            local: None,
        });
        let camera = camera();
        let mut runtime = EffectRuntime::new(1);
        let started = runtime.start_bundle(
            Arc::new(bundle()),
            highest_request(1),
            &world,
            &camera,
            MotionSettings::default(),
        );
        assert!(matches!(started, Err(StartError::MissingTarget(1))));
        assert!(runtime.requests().is_empty());
    }

    #[test]
    fn t_fxr_10_scripted_motion_updates() {
        let camera = camera();
        let other_camera = EffectCamera {
            eye: Vec3::X * 20.0,
            ..camera
        };
        let asset = Arc::new(bundle());
        let settings = MotionSettings {
            arc_gravity: 8.0,
            sweep_side: -3.0,
            ..MotionSettings::default()
        };
        for (motion, start, frame_one, frame_two) in [
            (
                Motion::Straight,
                Vec3::Y,
                Vec3::new(0.0, 1.0, 1.0),
                Vec3::new(0.0, 1.0, 2.0),
            ),
            (
                Motion::Homing,
                Vec3::Y,
                Vec3::new(0.6, 1.0, 0.8),
                Vec3::new(1.2, 1.0, 1.6),
            ),
            (
                Motion::Arc { speed: 4.0 * SQRT_2 },
                Vec3::Y,
                Vec3::new(0.0, 10.0_f32.sqrt(), 10.0_f32.sqrt()),
                Vec3::new(0.0, 40.0_f32.sqrt() - 3.0, 40.0_f32.sqrt()),
            ),
            (
                Motion::Fixed,
                Vec3::new(0.0, 1.0, 10.0),
                Vec3::new(3.0, 1.0, 4.0),
                Vec3::new(3.0, 1.0, 4.0),
            ),
            (
                Motion::Float { column: 0.5 },
                Vec3::new(0.26, 2.0, 10.0),
                Vec3::new(3.26, 2.0, 4.0),
                Vec3::new(3.0, 2.0, 3.74),
            ),
            (
                Motion::Sweep,
                Vec3::new(3.0, 1.0, -10.0),
                Vec3::new(2.0, 1.0, -10.0),
                Vec3::new(1.0, 1.0, -10.0),
            ),
        ] {
            let mut world = World {
                entities: vec![character(1, Vec3::ZERO), character(2, Vec3::Z * 10.0)],
                local: None,
            };
            let mut runtime = EffectRuntime::new(4);
            let mut request = request(motion);
            if matches!(motion, Motion::Float { .. }) {
                request.source = None;
                request.destination = Destination::Entity(entity_joint(2, -1));
            }
            runtime
                .start_bundle(asset.clone(), request, &world, &camera, settings)
                .unwrap();
            close(runtime.requests()[0].placement.position, start);

            world.entities[1].position = Vec3::new(3.0, 0.0, 4.0);
            world.entities[0].heading = FRAC_PI_2;
            runtime.update_effects(
                0.5,
                frame(&camera),
                &world,
                settings,
                ProjectileSettings::default(),
                |_| unreachable!(),
            );
            close(runtime.requests()[0].placement.position, frame_one);
            world.entities.pop();
            runtime.update_effects(
                0.5,
                frame(&other_camera),
                &world,
                settings,
                ProjectileSettings::default(),
                |_| unreachable!(),
            );
            close(runtime.requests()[0].placement.position, frame_two);
        }
    }

    #[test]
    fn t_fxr_10_placement_uses_bounds_joints_facing_and_scale() {
        let camera = camera();
        let asset = Arc::new(bundle());
        let settings = MotionSettings {
            target_scale_max: 2.5,
            ..MotionSettings::default()
        };
        let source = EffectEntity {
            heading: FRAC_PI_2,
            scale: Vec3::new(2.0, 1.0, 1.0),
            bounds: Bounds {
                min: [1.0, 0.5, -0.5],
                max: [3.0, 2.0, 0.5],
            },
            ..character(1, Vec3::ZERO)
        };
        let target = character(2, Vec3::Z * 10.0);
        let object = EffectEntity {
            kind: EntityKind::Object,
            bounds: Bounds {
                min: [10.0, 1.0, 0.0],
                max: [12.0, 3.0, 2.0],
            },
            ..character(3, Vec3::ZERO)
        };
        let world = World {
            entities: vec![source, target, object],
            local: None,
        };
        let mut runtime = EffectRuntime::new(4);
        let mut request = request(Motion::Straight);
        request.source = Some(entity_joint(1, -1));
        request.destination = Destination::Entity(entity_joint(2, 99));
        runtime
            .start_bundle(asset.clone(), request.clone(), &world, &camera, settings)
            .unwrap();
        let placement = runtime.requests()[0].placement;
        close(placement.position, Vec3::new(0.0, 0.5, -4.0));
        close(placement.direction(), Vec3::new(0.0, 0.5, 14.0).normalize());
        assert_eq!(placement.scale(), 2.5);
        close(strike_point(&world, 2).unwrap(), Vec3::new(0.0, 1.0, 10.0));

        request.motion = Motion::Fixed;
        request.destination = Destination::Entity(entity_joint(1, -1));
        runtime
            .start_bundle(asset.clone(), request.clone(), &world, &camera, settings)
            .unwrap();
        let placement = runtime.requests()[1].placement;
        close(placement.position, Vec3::new(0.0, 0.5, -4.0));
        close(placement.direction(), Vec3::X);
        assert_eq!(placement.scale(), 1.0);

        request.motion = Motion::Straight;
        request.source = Some(entity_joint(3, 8));
        request.destination = Destination::Point(object.bounds_centre());
        runtime
            .start_bundle(asset, request, &world, &camera, settings)
            .unwrap();
        let placement = runtime.requests()[2].placement;
        close(placement.position, object.bounds_centre());
        close(placement.direction(), Vec3::Z);
    }

    #[test]
    fn t_fxr_10_hit_event_once_per_cast_and_stop_by_handle() {
        let camera = camera();
        let world = World {
            entities: vec![character(1, Vec3::ZERO), character(2, Vec3::Z)],
            local: Some(1),
        };
        let asset = Arc::new(bundle());
        let settings = MotionSettings::default();
        let mut runtime = EffectRuntime::new(4);
        let mut request = request(Motion::Straight);
        request.tag = Some(CastTag::new(42));
        for _ in 0..2 {
            runtime
                .start_bundle(asset.clone(), request.clone(), &world, &camera, settings)
                .unwrap();
        }

        let mut reports = Vec::new();
        runtime.update_effects(
            0.5,
            frame(&camera),
            &world,
            settings,
            ProjectileSettings::default(),
            |event| reports.push(event),
        );
        let point = Vec3::new(0.0, 1.0, 0.5);
        assert_eq!(
            reports,
            [ProjectileHit {
                cast: 42,
                target: Some(2),
                point,
                projectile: 0,
            }]
        );
        for instance in runtime.requests() {
            assert_eq!(instance.life(), InstanceLife::Dying);
            close(instance.placement.position, point);
        }
        runtime.update_effects(
            0.25,
            frame(&camera),
            &world,
            settings,
            ProjectileSettings::default(),
            |_| unreachable!(),
        );
        close(runtime.requests()[0].placement.position, point);

        let handle = runtime
            .start_bundle(asset, request, &world, &camera, settings)
            .unwrap();
        assert!(runtime.stop_effect(handle));
        assert!(!runtime.stop_effect(handle));
        assert_eq!(
            runtime.request_mut(handle.serial()).unwrap().life(),
            InstanceLife::Dying
        );
    }

    /// SKC-053, FXR-095 (Q-2650): projectiles of one cast that share its tag report only the cast's first hit, with the
    /// index of the projectile that hit; under `skills.straight_shots` each projectile's own tag reports its own first
    /// hit with its index.
    #[test]
    fn skc_053_q_2650_straight_shots_report_each_projectile_with_its_index() {
        let camera = camera();
        let world = World {
            entities: vec![character(1, Vec3::ZERO), character(2, Vec3::Z)],
            local: Some(1),
        };
        let asset = Arc::new(bundle());
        let settings = MotionSettings::default();
        let cast = CastTag::new(42);
        let run = |tags: [CastTag; 3]| {
            let mut runtime = EffectRuntime::new(4);
            for tag in tags {
                let request = EffectRequest {
                    tag: Some(tag),
                    ..request(Motion::Straight)
                };
                runtime
                    .start_bundle(asset.clone(), request, &world, &camera, settings)
                    .unwrap();
            }
            let mut reports = Vec::new();
            runtime.update_effects(
                0.5,
                frame(&camera),
                &world,
                settings,
                ProjectileSettings::default(),
                |event| reports.push(event),
            );
            reports
                .into_iter()
                .map(|hit| (hit.cast, hit.target, hit.projectile))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            run([cast.own_report(0), cast.own_report(1), cast.own_report(2)]),
            [(42, Some(2), 0), (42, Some(2), 1), (42, Some(2), 2)]
        );
        assert_eq!(
            run([cast.projectile(2), cast.projectile(0), cast.projectile(1)]),
            [(42, Some(2), 2)]
        );
        assert_eq!(cast.own_report(5).index(), 5);
        assert_eq!(cast.own_report(5).cast(), 42);
    }

    /// SKC-053 (Q-2650): a straight shot that flies on keeps its start direction past its landing time and the place
    /// where its target stood (the target has stepped aside), and hits an enemy farther on the line; one that does not
    /// fly on stops at its landing time and reports nothing.
    #[test]
    fn skc_053_q_2650_a_straight_shot_flies_on_past_its_landing_to_what_it_meets() {
        let camera = camera();
        let asset = Arc::new(bundle());
        let settings = MotionSettings::default();
        let run = |fly_on: bool| {
            let mut world = World {
                entities: vec![
                    character(1, Vec3::ZERO),
                    character(2, Vec3::Z * 10.0),
                    character(3, Vec3::Z * 14.0),
                ],
                local: Some(1),
            };
            let mut runtime = EffectRuntime::new(4);
            let request = EffectRequest {
                tag: Some(CastTag::new(7).own_report(1)),
                ..request(Motion::Straight)
            };
            let tuning = RequestTuning {
                landing: Some(1.0),
                collide: Some(true),
                fly_on,
                ..Default::default()
            };
            let handle = runtime
                .start_tuned_bundle(asset.clone(), request, &world, &camera, settings, tuning)
                .unwrap();
            // The target steps 10 m aside before the shot moves.
            world.entities[1].position = Vec3::X * 10.0;
            let mut reports = Vec::new();
            for _ in 0..6 {
                runtime.update_effects(
                    0.25,
                    frame(&camera),
                    &world,
                    settings,
                    ProjectileSettings::default(),
                    |event| reports.push(event),
                );
            }
            let instance = runtime.request_mut(handle.serial()).unwrap();
            (reports, instance.life(), instance.placement.position)
        };
        let (reports, life, position) = run(true);
        let point = Vec3::new(0.0, 1.0, 13.5);
        assert_eq!(
            reports,
            [ProjectileHit {
                cast: 7,
                target: Some(3),
                point,
                projectile: 1,
            }]
        );
        assert_eq!(life, InstanceLife::Dying);
        close(position, point);
        let (reports, life, position) = run(false);
        assert!(reports.is_empty(), "{reports:?}");
        assert_eq!(life, InstanceLife::Dying);
        close(position, Vec3::new(0.0, 1.0, 10.0));
    }

    #[test]
    fn t_fxr_10_request_cap_refuses_and_counts() {
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['effects']",
            )
            .with("profile/effects.toml", "max_instances = 16");
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let mut runtime = EffectRuntime::from_profile(9, &profile).unwrap();
        let camera = camera();
        let world = World::default();
        let asset = Arc::new(bundle());
        let request = EffectRequest {
            source: None,
            destination: Destination::Point(Vec3::ZERO),
            ..request(Motion::Fixed)
        };
        let spawn = |runtime: &mut EffectRuntime<RequestState>| {
            runtime.start_bundle(
                asset.clone(),
                request.clone(),
                &world,
                &camera,
                MotionSettings::default(),
            )
        };
        for serial in 1..=16 {
            assert_eq!(spawn(&mut runtime).unwrap().serial(), serial);
        }
        assert!(runtime.stop_effect(EffectHandle(1)));
        assert!(matches!(
            spawn(&mut runtime),
            Err(StartError::Create(CreateError::RequestLimit))
        ));
        assert_eq!(runtime.refused_requests(), 1);
        runtime.request_mut(1).unwrap().stop(true);
        assert_eq!(spawn(&mut runtime).unwrap().serial(), 17);
    }

    #[test]
    fn t_fxr_10_trail_grows_then_shrinks_and_skips_short_flights() {
        let make = |distance| {
            RequestState::prepare(
                EffectRequest {
                    destination: Destination::Point(Vec3::Z * distance),
                    source: Some(entity_joint(1, -1)),
                    ..request(Motion::Straight)
                },
                Vec3::Z,
                &World {
                    entities: vec![character(1, Vec3::ZERO)],
                    local: None,
                },
                &camera(),
                MotionSettings::default(),
                Some(LineTrail {
                    length: 6.0,
                    head: [1; 4],
                    tail: [2; 4],
                    travelled: 0.0,
                }),
                RequestTuning::default(),
            )
            .unwrap()
            .0
        };
        assert!(make(5.0).trail.is_none());
        assert!(make(6.0).trail.is_none());
        let state = make(16.0);
        let mut trail = state.trail.unwrap();
        for (travelled, tail) in [(2.0, 0.0), (6.0, 0.0), (11.0, 8.0)] {
            trail.travelled = f64::from(travelled);
            let head = Vec3::Z * travelled;
            let Some(Primitive::LineTrail { vertices }) = trail.primitive(head, Vec3::Z, state.distance)
            else {
                panic!("expected a live trail");
            };
            assert_eq!(
                vertices[0],
                TrailVertex {
                    position: head,
                    colour: [1; 4]
                }
            );
            assert_eq!(
                vertices[1],
                TrailVertex {
                    position: Vec3::Z * tail,
                    colour: [2; 4]
                }
            );
        }
        trail.travelled = 16.0;
        assert!(trail.primitive(Vec3::Z * 16.0, Vec3::Z, state.distance).is_none());
    }

    #[test]
    fn t_fxr_10_arc_aims_at_the_destination_at_ballistic_speed() {
        let camera = camera();
        let mut runtime = EffectRuntime::new(1);
        let world = World {
            entities: vec![character(1, Vec3::ZERO)],
            local: None,
        };
        let settings = MotionSettings {
            arc_gravity: 8.0,
            ..MotionSettings::default()
        };
        let request = |point, speed| EffectRequest {
            source: Some(entity_joint(1, -1)),
            destination: Destination::Point(point),
            ..request(Motion::Arc { speed })
        };
        let asset = Arc::new(bundle());
        let first = runtime
            .start_tuned_bundle(
                asset.clone(),
                request(Vec3::X * 4.0, 99.0),
                &world,
                &camera,
                settings,
                RequestTuning {
                    landing: Some(2.0),
                    predicted_speed: Some(50.0),
                    collide: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
        let fallback = runtime
            .start_bundle(
                asset.clone(),
                request(Vec3::new(4.0, 20.0, 0.0), 4.0),
                &world,
                &camera,
                settings,
            )
            .unwrap();
        let asset_speed = runtime
            .start_bundle(
                asset,
                request(Vec3::new(4.0, 20.0, 0.0), 0.0),
                &world,
                &camera,
                settings,
            )
            .unwrap();
        runtime.update_effects(
            1.0,
            frame(&camera),
            &world,
            settings,
            ProjectileSettings::default(),
            |_| unreachable!(),
        );
        close(
            runtime.request_mut(first.serial()).unwrap().placement.position,
            Vec3::X * 4.0,
        );
        for (handle, speed) in [(fallback, 4.0), (asset_speed, 2.0)] {
            let horizontal = speed / SQRT_2;
            close(
                runtime.request_mut(handle.serial()).unwrap().placement.position,
                Vec3::new(horizontal, horizontal - 4.0, 0.0),
            );
        }
    }

    #[test]
    fn t_fxr_10_weapon_strike_point_uses_trail_and_joint_fallbacks() {
        use super::super::motion::{StrikePose, weapon_strike_point};
        let attacker = character(1, Vec3::ZERO);
        let target = character(2, Vec3::Z * 4.0);
        let pose = StrikePose {
            trails: [Some([Vec3::Y, Vec3::new(0.0, 1.0, 2.0)]), None],
            ..Default::default()
        };
        close(
            weapon_strike_point(attacker, target, pose, |_, _| None),
            Vec3::new(0.0, 1.0, 3.5),
        );
        let pose = StrikePose {
            trails: [Some([Vec3::new(3.0, 1.0, 0.0), Vec3::new(3.0, 1.0, 2.0)]), None],
            attacker_root: Some(Vec3::Y),
            target_root_offset: Some(Vec3::Y),
            ..Default::default()
        };
        close(
            weapon_strike_point(attacker, target, pose, |_, _| None),
            Vec3::new(0.5, 1.0, 11.0 / 3.0),
        );
        let pose = StrikePose {
            right_tip: Some(Vec3::new(0.0, 1.0, 3.75)),
            ..pose
        };
        close(
            weapon_strike_point(attacker, target, pose, |_, _| None),
            Vec3::new(0.0, 1.0, 4.0 - 2.0 / 3.0),
        );
    }
}
