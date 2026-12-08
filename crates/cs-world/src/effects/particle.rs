//! Particle simulation and quad submissions (FXR-030 to FXR-037).

use std::collections::VecDeque;
use std::f32::consts::PI;
use std::num::NonZeroU32;
use std::sync::Arc;

use cs_formats::effect::{EmitKind, PartCommon, ParticlePart};
use cs_formats::shape::ShapeAsset;
use cs_profile::{Profile, engine::effects as keys};
use glam::{Mat3, Vec2, Vec3};

use super::instance::EffectRandom;
use super::math::{QUAD_CORNERS, TurnDegenerate, alpha_byte, euler, rotation, turn, unit_or_zero};
use super::part::{PartBehavior, PartContext, PartLife, PartState, ParticleFactory};
use super::{EffectCamera, EffectDetail, EffectVertex, Primitive, PrimitiveSink};

/// The FXR-121 settings used by a particle factory.
#[derive(Debug, Clone, Copy)]
pub struct ParticleTuning {
    thin_near: f32,
    thin_far: f32,
    spread_roll_unit: f32,
    turn_degenerate: TurnDegenerate,
}

impl Default for ParticleTuning {
    fn default() -> Self {
        Self {
            thin_near: 10.0,
            thin_far: 30.0,
            spread_roll_unit: PI / 180.0,
            turn_degenerate: TurnDegenerate::HalfTurn,
        }
    }
}

impl ParticleTuning {
    pub fn from_profile(profile: &Profile) -> Result<Self, String> {
        let defaults = Self::default();
        let scalar = |key, default| profile.float(key).map_or(default, |value| value as f32);
        let tuning = Self {
            thin_near: scalar(keys::THIN_NEAR, defaults.thin_near),
            thin_far: scalar(keys::THIN_FAR, defaults.thin_far),
            spread_roll_unit: scalar("effects.spread_roll_unit", defaults.spread_roll_unit),
            turn_degenerate: match profile.str("effects.turn_degenerate") {
                Some("negate") => TurnDegenerate::Negate,
                _ => TurnDegenerate::HalfTurn,
            },
        };
        if tuning.thin_near >= tuning.thin_far {
            return Err(format!(
                "{} must be less than {}",
                keys::THIN_NEAR,
                keys::THIN_FAR
            ));
        }
        Ok(tuning)
    }

    pub(super) fn point_factory(self) -> ParticleFactory {
        factory(self, |_| None)
    }

    fn limit(self, asset: &ParticlePart, detail: EffectDetail, distance: f32) -> i32 {
        let capacity = i32::from(asset.max_particles);
        let limit = if asset.flags & 1 != 0 || distance < self.thin_near {
            capacity
        } else {
            (capacity as f32 * (self.thin_far - distance) / self.thin_far) as i32
        };
        match detail {
            EffectDetail::Full => limit,
            EffectDetail::Reduced => limit / 2,
        }
    }

    fn turn(self, forward: Vec3, direction: Vec3) -> Mat3 {
        turn(forward, direction, 0.0, self.turn_degenerate, false)
    }
}

/// Builds the particle handler for use in `PartFactories`. Resolve IDs to shared, prepared shapes.
/// A missing referenced shape suppresses new emissions from that part.
pub fn factory(
    tuning: ParticleTuning,
    resolve_shape: impl Fn(&str) -> Option<Arc<EmitterShape>> + 'static,
) -> ParticleFactory {
    Box::new(move |_, asset| {
        let shape = asset.emitter_shape.as_deref().and_then(&resolve_shape);
        let capacity = usize::from(asset.max_particles);
        Box::new(Particles {
            asset: asset.clone(),
            shape,
            tuning,
            slots: (0..capacity).map(|_| Slot::default()).collect(),
            free: (0..capacity).collect(),
            alive: Vec::with_capacity(capacity),
            emission_timer: 0.0,
            previous_center: None,
        })
    })
}

/// An error preparing a validated shape for the effect frame clock.
/// A validated shape prepared for FXR-051 sampling. Share it by asset ID across particles and instances.
#[derive(Debug)]
pub struct EmitterShape {
    shape: Arc<ShapeAsset>,
    bounds_center: [f64; 3],
    frame_count: f32,
}

impl EmitterShape {
    pub fn new(shape: Arc<ShapeAsset>) -> Self {
        let bounds = shape.bounds();
        let [min_x, min_y, min_z] = bounds.min.map(f64::from);
        let [max_x, max_y, max_z] = bounds.max.map(f64::from);
        let frame_count = shape
            .animation()
            .map_or(0.0, |animation| animation.effect_frame_count());
        Self {
            bounds_center: [
                (min_x + max_x) * 0.5,
                (min_y + max_y) * 0.5,
                (min_z + max_z) * 0.5,
            ],
            frame_count,
            shape,
        }
    }

    fn sample(&self, clock: f32, emitter_rate: f32) -> Option<(Vec3, Vec3)> {
        let frame = if self.frame_count <= 1.0 {
            0.0
        } else {
            (clock * emitter_rate).rem_euclid(self.frame_count)
        };
        let bind = self.shape.bind_transform();
        let root = self
            .shape
            .animation()
            .map_or(bind, |animation| animation.sample_effect_frame(bind, frame));
        let center = root.matrix().ok()?.transform_point(self.bounds_center);
        Some((Vec3::from_array(center.map(|v| v as f32)), Vec3::from(root.scale)))
    }
}

#[derive(Debug, Default)]
struct ParticleDimensions {
    life: f32,
    size: f32,
}

impl ParticleDimensions {
    fn draw(asset: &ParticlePart, random: &mut EffectRandom) -> Self {
        Self {
            life: random.pick(asset.life_min, asset.life_max),
            size: random.pick(asset.size_min, asset.size_max),
        }
    }
}

#[derive(Debug, Default)]
struct Slot {
    dimensions: ParticleDimensions,
    live: Option<Particle>,
    /// The spin angle ψ the slot's previous particle ended with; a re-emitted particle starts from it, and a part or
    /// instance reset keeps it (FXR-030, FXR-034, Q-292). 0 only at instance creation.
    carried_spin: f32,
}

impl Slot {
    fn release(&mut self, asset: &ParticlePart, random: &mut EffectRandom) {
        self.live = None;
        self.dimensions = ParticleDimensions::draw(asset, random);
    }

    /// Starts a particle in this slot; it inherits the spin the slot's previous particle ended with.
    fn occupy(&mut self, mut particle: Particle) {
        particle.spin = self.carried_spin;
        self.live = Some(particle);
    }

    /// Records the ending particle's spin for the slot's next particle, then releases the slot.
    fn end(&mut self, asset: &ParticlePart, random: &mut EffectRandom) {
        if let Some(particle) = &self.live {
            self.carried_spin = particle.spin;
        }
        self.release(asset, random);
    }
}

#[derive(Debug)]
struct Particles {
    asset: ParticlePart,
    shape: Option<Arc<EmitterShape>>,
    tuning: ParticleTuning,
    slots: Vec<Slot>,
    free: VecDeque<usize>,
    alive: Vec<usize>,
    emission_timer: f32,
    previous_center: Option<Vec3>,
}

struct Emitter {
    forward: Vec3,
    anchor: Vec3,
    axis: Vec3,
    axis_turn: Mat3,
    spawn_scale: Vec3,
    effect_scale: f32,
}

impl Particles {
    fn limit(&self, context: PartContext<'_>) -> i32 {
        let distance = context.frame.camera.eye.distance(context.placement.position);
        self.tuning.limit(&self.asset, context.frame.detail, distance)
    }

    fn emitter(&mut self, state: &PartState, context: PartContext<'_>) -> Option<Emitter> {
        let placement = context.placement;
        let forward = placement.forward();
        let placement_turn = self.tuning.turn(forward, placement.direction());
        let effect_scale = placement.scale();
        let (offset, direction, spawn_scale) = if self.asset.emitter_shape.is_some() {
            let (center, root_scale) = self
                .shape
                .as_ref()?
                .sample(state.clock, self.asset.emitter_rate)?;
            let center = (euler(Vec3::from(context.common.spin) * state.clock) * center) * effect_scale
                + state.position;
            let direction = self
                .previous_center
                .replace(center)
                .map_or(Vec3::ZERO, |previous| unit_or_zero(center - previous));
            (center, direction, root_scale)
        } else {
            (
                placement_turn * state.position,
                unit_or_zero(state.velocity),
                Vec3::splat(effect_scale),
            )
        };
        let direction = if direction == Vec3::ZERO {
            forward
        } else {
            direction
        };
        let direction = placement_turn * direction;
        let axis = Vec3::from(self.asset.emit_direction);
        let axis = if direction == Vec3::ZERO {
            axis
        } else {
            self.tuning.turn(forward, direction) * axis
        };
        Some(Emitter {
            forward,
            anchor: placement.position + offset,
            axis,
            axis_turn: self.tuning.turn(forward, axis),
            spawn_scale,
            effect_scale,
        })
    }

    fn emit(
        &mut self,
        state: &PartState,
        context: PartContext<'_>,
        emitter: Option<Emitter>,
        random: &mut EffectRandom,
    ) {
        if state.life != PartLife::Live || self.emission_timer < self.asset.emit_interval {
            return;
        }
        self.emission_timer = 0.0;
        let Some(emitter) = emitter.filter(|_| state.shown && self.asset.emit_kind != EmitKind::None) else {
            return;
        };
        if self.alive.len() as i32 > self.limit(context) {
            return;
        }
        for _ in 0..self.asset.burst {
            let Some(index) = self.free.pop_front() else {
                break;
            };
            if let Some(slot) = self.slots.get_mut(index) {
                slot.occupy(Particle::spawn(
                    &self.asset,
                    self.tuning,
                    &emitter,
                    slot.dimensions.size,
                    random,
                ));
                self.alive.push(index);
            }
        }
    }
}

impl PartBehavior for Particles {
    fn reset(&mut self, random: &mut EffectRandom) {
        self.free.extend(self.alive.drain(..));
        for &index in &self.free {
            if let Some(slot) = self.slots.get_mut(index) {
                // FXR-030 (Q-292): a reset keeps each particle's spin angle, a live one's included.
                slot.end(&self.asset, random);
            }
        }
        self.emission_timer = self.asset.emit_interval;
        self.previous_center = None;
    }

    fn step(&mut self, state: &mut PartState, context: PartContext<'_>, dt: f32, random: &mut EffectRandom) {
        state.move_by(context.common, dt);
        let emitter = self.emitter(state, context);
        self.emission_timer += dt;
        self.emit(state, context, emitter, random);

        self.alive.retain(|&index| {
            let Some(slot) = self.slots.get_mut(index) else {
                return false;
            };
            let Some(particle) = &mut slot.live else {
                return false;
            };
            let life = slot.dimensions.life;
            let end = particle_end(&self.asset, context.common, life);
            if particle.age >= end {
                slot.end(&self.asset, random);
                self.free.push_back(index);
                false
            } else {
                particle.step(&self.asset, context, life, dt);
                true
            }
        });
    }

    fn ended(&self, _state: PartState, _common: &PartCommon) -> bool {
        self.alive.is_empty()
    }

    /// Each live particle's quad again, from its current state and the frame's camera; one past its end age is hidden
    /// until the next step ends it (ENG-012, Q-1642).
    fn refresh(&mut self, _state: PartState, context: PartContext<'_>) {
        for &index in &self.alive {
            let Some(slot) = self.slots.get_mut(index) else {
                continue;
            };
            let life = slot.dimensions.life;
            let end = particle_end(&self.asset, context.common, life);
            if let Some(particle) = &mut slot.live {
                if particle.age >= end {
                    particle.hidden = true;
                } else {
                    particle.build(&self.asset, context, life);
                }
            }
        }
    }

    fn draw(&self, _state: PartState, context: PartContext<'_>, sink: &mut dyn PrimitiveSink) {
        if self.limit(context) == 0 {
            return;
        }
        for particle in self
            .slots
            .iter()
            .filter_map(|slot| slot.live.as_ref())
            .filter(|particle| !particle.hidden)
        {
            let [a, b, c, _] = particle.vertices;
            let distance = context
                .frame
                .camera
                .eye
                .distance((a.position + b.position + c.position) / 3.0);
            let surface = context.surface(particle.frame, distance);
            if surface.texture.is_some() || surface.state & 1 != 0 {
                sink.submit(Primitive::Quad {
                    vertices: particle.vertices,
                    surface,
                    is_particle: true,
                });
            }
        }
    }
}

#[derive(Debug)]
struct Particle {
    anchor: Vec3,
    axis: Vec3,
    offset: Vec3,
    velocity: Vec3,
    size: f32,
    age: f32,
    spin: f32,
    drop_speed: f32,
    drop: f32,
    vertices: [EffectVertex; 4],
    frame: usize,
    /// Past its end age at the draw pass's rebuild; the next step ends it.
    hidden: bool,
}

impl Particle {
    fn spawn(
        asset: &ParticlePart,
        tuning: ParticleTuning,
        emitter: &Emitter,
        size: f32,
        random: &mut EffectRandom,
    ) -> Self {
        let base = if asset.emit_kind == EmitKind::Spread {
            let angle = NonZeroU32::new(asset.spread.floor() as u32).map_or(0.0, |count| {
                (random.rand_int(count) as f32 - asset.spread * 0.5).to_radians()
            });
            let roll = random.rand_int(NonZeroU32::new(360).unwrap_or(NonZeroU32::MIN)) as f32
                * tuning.spread_roll_unit;
            let base = Vec3::new(angle.sin(), 0.0, emitter.forward.z * angle.cos());
            unit_or_zero(Mat3::from_rotation_z(roll) * base)
        } else {
            Vec3::from(asset.gather_point)
        };

        let mut velocity = emitter.axis_turn * base * asset.speed * emitter.effect_scale;
        let lo = Vec3::from(asset.box_min) * emitter.spawn_scale;
        let hi = Vec3::from(asset.box_max) * emitter.spawn_scale;
        let z = random.pick(lo.z, hi.z);
        let y = random.pick(lo.y, hi.y);
        let x = random.pick(lo.x, hi.x);
        let offset = emitter.axis_turn * Vec3::new(x, y, z);
        if asset.emit_kind == EmitKind::Gather {
            velocity = unit_or_zero(Vec3::from(asset.gather_point) - offset) * asset.speed;
        }
        Self {
            anchor: emitter.anchor,
            axis: emitter.axis,
            offset,
            velocity,
            size: size * emitter.effect_scale,
            age: 0.0,
            spin: 0.0,
            drop_speed: 0.0,
            drop: 0.0,
            vertices: [EffectVertex {
                position: Vec3::ZERO,
                uv: Vec2::ZERO,
                colour: [0; 4],
            }; 4],
            frame: 0,
            hidden: false,
        }
    }

    /// The quad for the particle's current state, seen from the frame's camera.
    fn build(&mut self, asset: &ParticlePart, context: PartContext<'_>, life: f32) {
        let center = self.anchor + rotation(self.axis, self.spin) * self.offset - Vec3::Y * self.drop;
        let camera = context.frame.camera;
        let orientation = orientation(asset, camera, center);
        let size = (Vec2::splat(self.size) + Vec2::from(asset.grow) * self.age).max(Vec2::ZERO);
        let turn = orientation * Mat3::from_rotation_z(asset.texture_spin * self.age);
        let colour = colour(asset, context.common, self.age, life);
        self.vertices = QUAD_CORNERS.map(|(corner, uv)| EffectVertex {
            position: center + turn * (corner * size).extend(0.0),
            uv,
            colour,
        });
    }

    /// Draws the quad from the state before the step, then advances by `dt`.
    fn step(&mut self, asset: &ParticlePart, context: PartContext<'_>, life: f32, dt: f32) {
        self.build(asset, context, life);
        self.offset += self.velocity * dt;
        self.spin += asset.particle_spin * dt;
        self.drop_speed += asset.gravity * dt;
        self.drop += self.drop_speed * dt;
        self.age += dt;
        self.frame = texture_frame(context.common, context.textures.len(), self.age);
    }
}

fn orientation(asset: &ParticlePart, camera: &EffectCamera, center: Vec3) -> Mat3 {
    if asset.flags & 2 == 0 {
        return camera.rotation;
    }
    let back = camera.eye - center;
    if back.x == 0.0 && back.z == 0.0 {
        Mat3::IDENTITY
    } else {
        Mat3::from_rotation_y(back.x.atan2(back.z))
    }
}

/// The age at which a particle of lifetime `life` ends.
fn particle_end(asset: &ParticlePart, common: &PartCommon, life: f32) -> f32 {
    if asset.keys.is_empty() {
        common.fade_in + life + common.fade_out
    } else {
        life
    }
}

fn colour(asset: &ParticlePart, common: &PartCommon, age: f32, life: f32) -> [u8; 4] {
    if let Some(last) = asset.keys.len().checked_sub(1) {
        let key = (age * asset.keys.len() as f32 / life).floor() as usize;
        return asset.keys.get(key.min(last)).copied().unwrap_or([255; 4]);
    }
    let hold_end = common.fade_in + life;
    let alpha = if age <= common.fade_in && common.fade_in > 0.0 {
        age / common.fade_in
    } else if age <= hold_end {
        1.0
    } else {
        (hold_end + common.fade_out - age) / common.fade_out
    };
    [255, 255, 255, alpha_byte(alpha)]
}

fn texture_frame(common: &PartCommon, count: usize, age: f32) -> usize {
    let frame = (age * common.frame_rate).floor();
    if count > 0 && common.frame_flags & 1 != 0 {
        frame.rem_euclid(count as f32) as usize
    } else {
        (frame as usize).min(count.saturating_sub(1))
    }
}

#[cfg(test)]
mod tests;
