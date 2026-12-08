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
        let sent_y = self.position.y;
        if let Some(terrain) = world.terrain_height(point) {
            let surface = if settings.indoor(zone) {
                world.surface(point, sent_y)
            } else {
                world.surface_between(point, sent_y, terrain, sent_y + 1.0)
            };
            self.position.y = surface.map_or(terrain, |hit| terrain.max(hit.point.y));
            self.target_height = self.position.y;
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
        if start && self.next_ground(world, settings, step).is_none() {
            self.mode = Mode::Stopped;
            if command == Command::AutoRun {
                self.auto_run = false;
            }
            outcome.blocked = true;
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
                if let Some(ground) = self.next_ground(world, settings, step) {
                    self.position.x = ground.x;
                    self.position.z = ground.z;
                    self.target_height = ground.y;
                } else {
                    // INP-093: the blocked stop ends a click move, as any stop does (Q-1593).
                    self.mode = Mode::Stopped;
                    self.destination = None;
                    self.auto_run &= settings.auto_run_stays_after_block;
                    outcome.stop = true;
                    outcome.blocked = true;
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
    ) -> Option<Vec3> {
        let speed = self.speed(settings, step);
        let distance = step
            .travel_limit
            .unwrap_or(f32::INFINITY)
            .min(speed.abs() * step.dt);
        if distance == 0.0 {
            return Some(Vec3::new(self.position.x, self.target_height, self.position.z));
        }
        let direction = facing(self.heading) * speed.signum();
        let probe = GroundStep {
            settings,
            step,
            speed,
        };
        match self.try_step(world, probe, direction, distance) {
            Ok(ground) => Some(ground),
            Err(Blocked::Object(hit)) if settings.slide => {
                let normal = Vec3::new(hit.normal.x, 0.0, hit.normal.z).try_normalize()?;
                let slide = direction - direction.dot(normal) * normal;
                let length = slide.length();
                if length == 0.0 || length < settings.slide_min {
                    return None;
                }
                self.try_step(world, probe, slide / length, distance * length)
                    .ok()
            }
            Err(_) => None,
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
            return Err(Blocked::Other);
        }
        let terrain = world.terrain_height(point).ok_or(Blocked::Other)?;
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
        let mut character_height = None;
        if !step.gm {
            if !self.form.ignore_characters {
                character_height = geometry::check_characters(world, settings, step, pos, next, along)?;
            }
            if character_height.is_some() {
                if world
                    .probe(pos, along, distance, Some(0.6))
                    .is_some_and(|hit| hit.t < f64::from(distance))
                {
                    return Err(Blocked::Other);
                }
            } else {
                let probe_distance = distance + speed.abs() * settings.probe_lead * scale;
                if let Some(hit) = world.probe(pos, along, probe_distance, height)
                    && hit.t < f64::from(probe_distance)
                {
                    return Err(Blocked::Object(hit));
                }
                if self.radial_hit(world, step, self.heading, distance, height) {
                    return Err(Blocked::Other);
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
                return Err(Blocked::Other);
            }
        } else if character_height.is_none_or(|height| height < surface_height) {
            let allowed = if let Some(hit) = surface {
                !steep(hit.normal, direction, settings.max_slope)
            } else {
                world.terrain_allows(xz(pos), point)
            };
            if !allowed {
                return Err(Blocked::Other);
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
    Other,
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
