//! Fixed-step local movement (INP-070 to INP-094).

mod geometry;
mod settings;

pub use geometry::{Body, CharacterContact, MovementWorld, ZoneGeometry};
pub use glam::{Vec2, Vec3};
pub use settings::{Form, MovementSettings};

use std::f32::consts::{FRAC_PI_4, PI, TAU};

use crate::collision::Hit;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Stopped,
    Walk,
    Run,
    Back,
}

impl Mode {
    pub fn action(self) -> &'static str {
        match self {
            Self::Stopped => "idle",
            Self::Walk => "walk",
            Self::Run => "run",
            Self::Back => "walk_back",
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Locks {
    pub dead: bool,
    pub awaiting_placement: bool,
    pub stunned: bool,
    pub rooted: bool,
    pub merchant: bool,
    pub casting: bool,
    pub changing_posture: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Step {
    pub dt: f32,
    /// Optional horizontal travel cap for the final step of an approach.
    pub travel_limit: Option<f32>,
    pub zone: u16,
    pub gm: bool,
    pub speed_factor: f32,
    pub gm_turbo: bool,
    pub free_move_factor: f32,
    pub body: Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Forward,
    Back,
    AutoRun,
    Stop,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Outcome {
    pub start: bool,
    pub stop: bool,
    pub posture: Option<bool>,
    pub movement_command: bool,
    pub merchant_question: bool,
    pub blocked: bool,
    /// INP-093 (Q-2330): the moving state a command set before its blocked start took it back to `stopped`.
    pub blocked_mode: Option<Mode>,
    /// The check that refused the step when `blocked` (TST-042A names it); movement does not read it.
    pub refusal: Option<Refusal>,
}

/// Which of the mover's checks refused a step. Reported only: no movement decision depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A probe met an object face: the forward probe, the radial turn probe, or the low probe over a character.
    ObjectFace,
    /// TER-034's slope test (INP-092), or an object surface too steep to climb.
    TerrainSlope,
    /// An indoor rise or drop beyond the step limits.
    GroundStep,
    /// A character that blocks the player (INP-090), or the steep surface of one it walks on.
    Character,
    /// The zone's edge, or a point without terrain.
    ZoneEdge,
}

impl Refusal {
    pub fn name(self) -> &'static str {
        match self {
            Self::ObjectFace => "object face",
            Self::TerrainSlope => "terrain slope",
            Self::GroundStep => "ground step",
            Self::Character => "character",
            Self::ZoneEdge => "zone edge",
        }
    }
}

#[derive(Debug)]
pub struct Mover {
    pub position: Vec3,
    pub heading: f32,
    pub mode: Mode,
    pub running: bool,
    pub auto_run: bool,
    pub sitting: bool,
    pub locks: Locks,
    pub form: Form,
    pub destination: Option<Vec3>,
    /// The check that refused the last step the mover tried, `None` when it moved (TST-042A reads it).
    pub refusal: Option<Refusal>,
    target_height: f32,
    fall_speed: f32,
    placement_pending: bool,
}

impl Mover {
    pub fn new(position: Vec3, heading: f32, settings: &MovementSettings) -> Self {
        Self {
            position,
            heading,
            mode: Mode::Stopped,
            running: settings.run_on_enter,
            auto_run: false,
            sitting: false,
            locks: Locks::default(),
            form: Form::default(),
            destination: None,
            refusal: None,
            target_height: position.y,
            fall_speed: 0.0,
            placement_pending: false,
        }
    }

    pub fn place(&mut self, position: Vec3, heading: f32, zone_change: bool) {
        if zone_change && self.auto_run {
            self.stop();
        }
        self.destination = None;
        self.position = position;
        self.heading = heading;
        self.target_height = position.y;
        self.fall_speed = 0.0;
        self.sitting = false;
        self.locks.awaiting_placement = false;
        self.placement_pending = true;
    }

    pub fn placement_pending(&self) -> bool {
        self.placement_pending
    }

    /// Resolves a placement once terrain is available. A loaded map can also confirm that
    /// the point has no terrain height, in which case the sent height is retained.
    pub fn ground_placement(
        &mut self,
        world: &(impl MovementWorld + ?Sized),
        settings: &MovementSettings,
        zone: u16,
        terrain_loaded: bool,
    ) -> bool {
        if !self.placement_pending {
            return false;
        }
        let point = xz(self.position);
        if let Some(height) = placement_height(world, settings, zone, point, self.position.y) {
            self.position.y = height;
            self.target_height = height;
        } else if !terrain_loaded && world.inside(point) {
            return false;
        }
        self.placement_pending = false;
        true
    }

    pub fn correct(&mut self, position: Vec3, heading: f32) {
        self.stop();
        self.position = position;
        self.heading = heading;
        self.target_height = position.y;
        self.fall_speed = 0.0;
        self.placement_pending = false;
    }

    pub fn speed(&self, settings: &MovementSettings, step: Step) -> f32 {
        let base = match self.mode {
            Mode::Stopped => return 0.0,
            Mode::Walk => settings.walk_speed,
            Mode::Run => settings.run_speed,
            Mode::Back => settings.back_speed,
        };
        let base = if self.form.speed > 0.0 {
            self.form.speed
        } else {
            base
        };
        let sign = if self.mode == Mode::Back { -1.0 } else { 1.0 };
        let turbo = if step.gm && step.gm_turbo {
            settings.gm_turbo
        } else {
            1.0
        };
        let free = if step.gm && step.free_move_factor > 0.0 {
            step.free_move_factor
        } else {
            1.0
        };
        sign * base * step.speed_factor.max(0.0) * turbo * free
    }

    pub fn toggle_run(&mut self) {
        if self.locks.dead || self.form.disables("toggle_run") {
            return;
        }
        self.running = !self.running;
        if matches!(self.mode, Mode::Walk | Mode::Run) {
            self.mode = self.forward_mode();
        }
    }

    pub fn toggle_sit(&mut self) -> Option<bool> {
        if self.locks.dead || self.locks.changing_posture || self.form.disables("sit") {
            return None;
        }
        if !self.sitting && (self.mode != Mode::Stopped || self.locks.casting) {
            return None;
        }
        self.sitting = !self.sitting;
        Some(self.sitting)
    }

    pub fn turn(
        &mut self,
        heading: f32,
        world: &impl MovementWorld,
        settings: &MovementSettings,
        step: Step,
    ) -> bool {
        !self.locks.dead && self.turn_from_camera(heading, world, settings, step)
    }

    /// Applies a heading already gated by camera input, including an edge turn of a dead player.
    pub fn turn_from_camera(
        &mut self,
        heading: f32,
        world: &impl MovementWorld,
        settings: &MovementSettings,
        step: Step,
    ) -> bool {
        if !heading.is_finite()
            || self.form.turn_locked
            || self.radial_hit(world, step, heading, 1.0, settings.probe_height(step.zone))
        {
            return false;
        }
        self.heading = heading;
        true
    }

    pub fn turn_toward(
        &mut self,
        heading: f32,
        world: &impl MovementWorld,
        settings: &MovementSettings,
        step: Step,
    ) -> bool {
        if !step.body.turns {
            return false;
        }
        let limit = settings.smooth_turn_rate * step.dt;
        let difference = angle_delta(heading, self.heading);
        let next = if difference.abs() <= limit {
            heading
        } else {
            self.heading + difference.signum() * limit
        };
        self.turn(next, world, settings, step)
    }

    pub fn stop(&mut self) {
        self.auto_run = false;
        self.destination = None;
        self.mode = Mode::Stopped;
    }

    /// Applies a movement command, probing before movement when it is a start.
    pub fn command(
        &mut self,
        command: Command,
        world: &impl MovementWorld,
        settings: &MovementSettings,
        step: Step,
        start: bool,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        if command == Command::Stop {
            self.stop();
            outcome.stop = true;
            return outcome;
        }
        if self.locks.dead || self.locks.awaiting_placement || self.form.move_locked {
            return outcome;
        }
        if self.placement_pending && !self.ground_placement(world, settings, step.zone, false) {
            return outcome;
        }
        if command == Command::AutoRun
            && (self.form.disables("auto_run") || self.locks.stunned || self.locks.rooted)
        {
            return outcome;
        }
        if self.locks.merchant {
            outcome.merchant_question = true;
            return outcome;
        }
        if command == Command::AutoRun && self.auto_run {
            self.stop();
            outcome.stop = true;
            return outcome;
        }
        // INP-087, INP-078: only forward, backward and click-to-move commands close the
        // `hide_on_move` windows; starting auto-run keeps them open (Q-1599). It still stands up.
        outcome.movement_command = command != Command::AutoRun;
        if self.sitting {
            self.sitting = false;
            outcome.posture = Some(false);
        }
        if self.locks.stunned || self.locks.rooted {
            return outcome;
        }
        self.mode = match command {
            Command::Forward | Command::AutoRun => self.forward_mode(),
            Command::Back => Mode::Back,
            Command::Stop => Mode::Stopped,
        };
        let start = start || command == Command::AutoRun;
        if start && let Err(refusal) = self.next_ground(world, settings, step) {
            outcome.blocked_mode = Some(self.mode);
            self.mode = Mode::Stopped;
            if command == Command::AutoRun {
                self.auto_run = false;
            }
            outcome.blocked = true;
            outcome.refusal = Some(refusal);
            self.refusal = Some(refusal);
            return outcome;
        }
        if command == Command::AutoRun {
            self.auto_run = true;
        }
        outcome.start = start;
        outcome
    }

    /// Steps the current mode and checks arrival after moving. A stopped mover still falls.
    pub fn advance(
        &mut self,
        world: &impl MovementWorld,
        settings: &MovementSettings,
        step: Step,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        if self.placement_pending && !self.ground_placement(world, settings, step.zone, false) {
            return outcome;
        }
        let before = self
            .destination
            .map(|destination| xz(destination - self.position));
        if self.mode != Mode::Stopped {
            if self.locks.dead || self.locks.stunned || self.locks.rooted {
                self.stop();
                outcome.stop = true;
            } else if !self.locks.awaiting_placement && !self.locks.merchant && !self.form.move_locked {
                match self.next_ground(world, settings, step) {
                    Ok(ground) => {
                        self.position.x = ground.x;
                        self.position.z = ground.z;
                        self.target_height = ground.y;
                        self.refusal = None;
                    }
                    Err(refusal) => {
                        // INP-093: the blocked stop ends a click move, as any stop does (Q-1593).
                        self.mode = Mode::Stopped;
                        self.destination = None;
                        self.auto_run &= settings.auto_run_stays_after_block;
                        outcome.stop = true;
                        outcome.blocked = true;
                        outcome.refusal = Some(refusal);
                        self.refusal = Some(refusal);
                    }
                }
            }
        }
        if self.position.y > self.target_height {
            let fall = if settings.stock_frame_scaling {
                self.fall_speed += (settings.gravity / settings.reference_fps) * step.dt;
                self.fall_speed
            } else {
                self.fall_speed += settings.gravity * step.dt;
                self.fall_speed * step.dt
            };
            self.position.y -= fall;
        }
        if self.position.y <= self.target_height {
            self.position.y = self.target_height;
            self.fall_speed = 0.0;
        }

        if self.mode != Mode::Stopped
            && let (Some(destination), Some(before)) = (self.destination, before)
        {
            let delta = xz(destination - self.position);
            let remaining = delta.length();
            if remaining <= settings.arrive || remaining > before.length() || before.dot(delta) <= 0.0 {
                self.stop();
                outcome.stop = true;
            } else {
                self.turn(delta.x.atan2(delta.y), world, settings, step);
            }
        }
        outcome
    }

    fn next_ground(
        &self,
        world: &impl MovementWorld,
        settings: &MovementSettings,
        step: Step,
    ) -> Result<Vec3, Refusal> {
        let speed = self.speed(settings, step);
        let distance = step
            .travel_limit
            .unwrap_or(f32::INFINITY)
            .min(speed.abs() * step.dt);
        if distance == 0.0 {
            return Ok(Vec3::new(self.position.x, self.target_height, self.position.z));
        }
        let direction = facing(self.heading) * speed.signum();
        let probe = GroundStep {
            settings,
            step,
            speed,
        };
        // A refused slide names the check that refused the slide.
        match self.try_step(world, probe, direction, distance) {
            Ok(ground) => Ok(ground),
            Err(Blocked::Object(hit)) if settings.slide => {
                let normal = Vec3::new(hit.normal.x, 0.0, hit.normal.z)
                    .try_normalize()
                    .ok_or(Refusal::ObjectFace)?;
                let slide = direction - direction.dot(normal) * normal;
                let length = slide.length();
                if length == 0.0 || length < settings.slide_min {
                    return Err(Refusal::ObjectFace);
                }
                self.try_step(world, probe, slide / length, distance * length)
                    .map_err(Blocked::refusal)
            }
            Err(blocked) => Err(blocked.refusal()),
        }
    }

    fn try_step(
        &self,
        world: &impl MovementWorld,
        probe: GroundStep<'_>,
        direction: Vec3,
        distance: f32,
    ) -> Result<Vec3, Blocked> {
        let GroundStep {
            settings,
            step,
            speed,
        } = probe;
        let pos = self.position;
        let mut next = pos + direction * distance;
        let point = xz(next);
        if !world.inside(point) {
            return Err(Blocked::Other(Refusal::ZoneEdge));
        }
        let terrain = world
            .terrain_height(point)
            .ok_or(Blocked::Other(Refusal::ZoneEdge))?;
        let along = if world
            .terrain_height(xz(pos))
            .is_some_and(|height| pos.y <= height)
        {
            (next.with_y(terrain) - pos).normalize_or(direction)
        } else {
            direction
        };
        let height = settings.probe_height(step.zone);
        let scale = settings.frame_scale(step.dt);
        // INP-091 (Q-1947): the probe's reach is horizontal; along a `u` tilted to the ground (INP-089 step 2) it is
        // m ÷ h, h being u's horizontal part, so a slope never shortens it.
        let level = along.with_y(0.0).length().max(f32::EPSILON);
        let mut character_height = None;
        if !step.gm {
            if !self.form.ignore_characters {
                character_height = geometry::check_characters(world, settings, step, pos, next, along)?;
            }
            if character_height.is_some() {
                let reach = distance / level;
                if world
                    .probe(pos, along, reach, Some(0.6))
                    .is_some_and(|hit| hit.t < f64::from(reach))
                {
                    return Err(Blocked::Other(Refusal::ObjectFace));
                }
            } else {
                let probe_distance = (distance + speed.abs() * settings.probe_lead * scale) / level;
                if let Some(hit) = world.probe(pos, along, probe_distance, height)
                    && hit.t < f64::from(probe_distance)
                {
                    return Err(Blocked::Object(hit));
                }
                if self.radial_hit(world, step, self.heading, distance, height) {
                    return Err(Blocked::Other(Refusal::ObjectFace));
                }
            }
        }

        let indoor = settings.indoor(step.zone);
        let step_up = if indoor {
            settings.indoor_step_up
        } else {
            settings.step_up * scale
        };
        let surface = world
            .surface(point, pos.y + settings.surface_search * scale)
            .filter(|hit| hit.point.y > terrain && (step.gm || hit.point.y < pos.y + step_up));
        let surface_height = surface.map_or(terrain, |hit| hit.point.y);
        next.y = character_height.map_or(surface_height, |height| height.max(surface_height));
        if step.gm {
            return Ok(next);
        }
        if indoor {
            if next.y - pos.y > step_up || pos.y - next.y > settings.indoor_step_down {
                return Err(Blocked::Other(Refusal::GroundStep));
            }
        } else if character_height.is_none_or(|height| height < surface_height) {
            let allowed = if let Some(hit) = surface {
                !steep(hit.normal, direction, settings.max_slope)
            } else {
                // INP-092: TER-034's slope test is at N in the step's direction, not at P, whose terrain may lie
                // far below the object surface the player stands on (a bridge deck over a bank).
                world.terrain_allows(point, point + xz(direction) * 0.001)
            };
            if !allowed {
                return Err(Blocked::Other(Refusal::TerrainSlope));
            }
        }
        Ok(next)
    }

    fn radial_hit(
        &self,
        world: &impl MovementWorld,
        step: Step,
        heading: f32,
        distance: f32,
        height: Option<f32>,
    ) -> bool {
        !step.gm
            && self.form.turn_probe > 0.0
            && (0..8).any(|index| {
                let direction = facing(heading + index as f32 * FRAC_PI_4);
                let origin = self.position + direction * self.form.turn_probe * step.body.radius;
                world
                    .probe(origin, direction, distance, height)
                    .is_some_and(|hit| hit.t <= f64::from(distance))
            })
    }

    fn forward_mode(&self) -> Mode {
        if self.running { Mode::Run } else { Mode::Walk }
    }
}

#[derive(Clone, Copy)]
struct GroundStep<'a> {
    settings: &'a MovementSettings,
    step: Step,
    speed: f32,
}

enum Blocked {
    Object(Hit),
    Other(Refusal),
}

impl Blocked {
    fn refusal(self) -> Refusal {
        match self {
            Self::Object(_) => Refusal::ObjectFace,
            Self::Other(refusal) => refusal,
        }
    }
}

/// INP-097: the height a placement at `point` in zone `zone`, sent at height `sent_y`, stands at, picked once (Q-2239).
/// T is the terrain's height and S the collision surface at `point` nearest to `sent_y + 1`, above or below the
/// terrain. Outdoors it is S when S is nearer to `sent_y` than T is, or when S lies above T and below `sent_y + 1`;
/// otherwise T. Indoors it is the higher of the two. Without a surface it is T. None where `world` has no terrain at
/// `point`, where the sent height is kept.
pub fn placement_height(
    world: &(impl MovementWorld + ?Sized),
    settings: &MovementSettings,
    zone: u16,
    point: Vec2,
    sent_y: f32,
) -> Option<f32> {
    let terrain = world.terrain_height(point)?;
    let Some(surface) = world.surface(point, sent_y + 1.0).map(|hit| hit.point.y) else {
        return Some(terrain);
    };
    let height = if settings.indoor(zone) {
        terrain.max(surface)
    } else if (surface - sent_y).abs() < (terrain - sent_y).abs()
        || (surface > terrain && surface < sent_y + 1.0)
    {
        surface
    } else {
        terrain
    };
    Some(height)
}

pub fn facing(heading: f32) -> Vec3 {
    let (sin, cos) = heading.sin_cos();
    Vec3::new(sin, 0.0, cos)
}

pub fn angle_delta(to: f32, from: f32) -> f32 {
    (to - from + PI).rem_euclid(TAU) - PI
}

pub fn xz(vector: Vec3) -> Vec2 {
    Vec2::new(vector.x, vector.z)
}

fn steep(normal: Vec3, direction: Vec3, limit: f32) -> bool {
    let horizontal = xz(normal);
    horizontal.length() > limit && horizontal.dot(xz(direction)) <= 0.0
}

#[cfg(test)]
mod tests;
