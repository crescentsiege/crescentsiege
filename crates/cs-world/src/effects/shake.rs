//! Pending camera shakes and their phase curve (FXR-110 to FXR-112).

use cs_formats::effect::Effect;
use cs_profile::{Profile, ProfileValue, engine::effects as keys};
use glam::{Mat3, Vec2, Vec3, Vec3Swizzles};

use super::EffectCamera;
use super::instance::valid_delta;
use super::math::unit_or_zero;

pub const MAX_PENDING_SHAKES: usize = 8;

/// The profile's shake curve, with one advance rate per phase band.
#[derive(Debug, Clone, PartialEq)]
pub struct ShakeCurve {
    amplitude: f32,
    frequency: f32,
    offset: f32,
    rates: Vec<f32>,
    bands: Vec<f32>,
    end: f32,
    look_factor: f32,
}

impl Default for ShakeCurve {
    fn default() -> Self {
        Self {
            amplitude: keys::DEFAULT_SHAKE_AMPLITUDE as f32,
            frequency: keys::DEFAULT_SHAKE_FREQUENCY as f32,
            offset: keys::DEFAULT_SHAKE_OFFSET as f32,
            rates: keys::DEFAULT_SHAKE_RATES.map(|n| n as f32).into(),
            bands: keys::DEFAULT_SHAKE_BANDS.map(|n| n as f32).into(),
            end: keys::DEFAULT_SHAKE_END as f32,
            look_factor: keys::DEFAULT_SHAKE_LOOK_FACTOR as f32,
        }
    }
}

impl ShakeCurve {
    pub fn from_profile(profile: &Profile) -> Result<Self, String> {
        keys::validate_profile(profile)?;
        let defaults = Self::default();
        let scalar = |key, default| profile.float(key).map_or(default, |n| n as f32);
        let list = |key, default| {
            profile.list(key).map_or(default, |items| {
                items
                    .iter()
                    .filter_map(|item| match item {
                        ProfileValue::Float(n) => Some(*n as f32),
                        _ => None,
                    })
                    .collect()
            })
        };
        Ok(Self {
            amplitude: scalar(keys::SHAKE_AMPLITUDE, defaults.amplitude),
            frequency: scalar(keys::SHAKE_FREQUENCY, defaults.frequency),
            offset: scalar(keys::SHAKE_OFFSET, defaults.offset),
            rates: list(keys::SHAKE_RATES, defaults.rates),
            bands: list(keys::SHAKE_BANDS, defaults.bands),
            end: scalar(keys::SHAKE_END, defaults.end),
            look_factor: scalar(keys::SHAKE_LOOK_FACTOR, defaults.look_factor),
        })
    }

    fn advance(&self, phase: f32, dt: f32) -> Option<f32> {
        let band = self.bands.partition_point(|boundary| *boundary <= phase);
        Some(phase + dt * self.rates.get(band)?)
    }

    fn displacement(&self, phase: f32) -> f32 {
        let phase = f64::from(phase);
        let offset = f64::from(self.offset);
        (-f64::from(self.amplitude) * (f64::from(self.frequency) * phase).sin() / (offset + phase).powi(2))
            as f32
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShakeImpact {
    LocalPlayer,
    GroundArea {
        enemy_player: bool,
        area_effect_filter: bool,
        local_distance: f32,
        radius: f32,
    },
    Other,
}

#[derive(Debug, Clone, Default)]
pub struct ShakeQueue {
    pending: [Option<f32>; MAX_PENDING_SHAKES],
    phase: Option<f32>,
    previous: f32,
}

impl ShakeQueue {
    pub fn phase(&self) -> Option<f32> {
        self.phase
    }

    pub fn pending_count(&self) -> usize {
        self.pending.iter().flatten().count()
    }

    /// Schedules an already qualified shake. Returns whether it fit in the pending queue.
    pub fn schedule(&mut self, delay: f32) -> bool {
        if !valid_delta(delay) {
            return false;
        }
        let Some(slot) = self.pending.iter_mut().find(|entry| entry.is_none()) else {
            return false;
        };
        *slot = Some(delay);
        true
    }

    /// Qualifies a hit or landing and queues the effect header's delay (FXR-110).
    pub fn schedule_impact(
        &mut self,
        effect: &Effect,
        skill_shakes: bool,
        impact: ShakeImpact,
        area_repeat_margin: f32,
    ) -> bool {
        let qualifies = match impact {
            ShakeImpact::LocalPlayer => true,
            ShakeImpact::GroundArea {
                enemy_player,
                area_effect_filter,
                local_distance,
                radius,
            } => enemy_player && area_effect_filter && local_distance <= radius + area_repeat_margin,
            ShakeImpact::Other => false,
        };
        skill_shakes && effect.flags & 2 != 0 && qualifies && self.schedule(effect.shake_delay)
    }

    /// Applies the frame's shake to a fresh camera after its regular movement.
    /// The terrain query supplies the unlifted terrain height for TER-035.
    pub fn update(
        &mut self,
        dt: f32,
        fixed: bool,
        curve: &ShakeCurve,
        camera: &mut EffectCamera,
        terrain_height: impl FnOnce(Vec2) -> Option<f32>,
    ) {
        if !valid_delta(dt) {
            return;
        }
        let mut triggered = false;
        for slot in &mut self.pending {
            if let Some(remaining) = slot {
                *remaining -= dt;
                if *remaining <= 0.0 {
                    *slot = None;
                    triggered = true;
                }
            }
        }
        if fixed {
            self.phase = None;
            return;
        }
        if triggered && self.phase.is_none() {
            self.phase = Some(0.0);
        }
        let Some(phase) = self.phase else { return };
        if phase > 0.0 {
            let y = curve.displacement(phase);
            let delta = y - self.previous;
            self.previous = y;
            camera.eye.y += delta;
            camera.look_at.y += curve.look_factor * delta;
            if let Some(ground) = terrain_height(camera.eye.xz()) {
                camera.eye.y = camera.eye.y.max(ground + camera.near);
            }
            let direction = unit_or_zero(camera.look_at - camera.eye);
            if direction != Vec3::ZERO {
                let back = -direction;
                let right = unit_or_zero(camera.rotation.y_axis.cross(back));
                let right = if right == Vec3::ZERO {
                    camera.rotation.x_axis
                } else {
                    right
                };
                camera.rotation = Mat3::from_cols(right, back.cross(right), back);
                camera.direction = direction;
            }
        }
        self.phase = if phase >= curve.end {
            None
        } else {
            curve.advance(phase, dt)
        };
    }
}
