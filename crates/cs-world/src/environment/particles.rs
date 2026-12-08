use std::f64::consts::{PI, TAU};

use cs_formats::environment::{PetalDrift, PetalGust, Preset, Weather};
use glam::DVec3;

use super::random::Pcg32;

const SQRT_3: f64 = 1.732_050_807_568_877_2;

pub const SNOW_UVS: [[f32; 2]; 3] = [[0.5, 0.0], [1.0, 1.0], [0.0, 1.0]];
pub const PETAL_UVS: [[f32; 2]; 3] = [[0.5, 0.05], [0.95, 0.95], [0.05, 0.95]];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParticleKind {
    Rain,
    Snow,
    Petals,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParticleGeometry {
    Rain { tail: [f64; 3], head: [f64; 3] },
    Snow { vertices: [[f64; 3]; 3] },
    Petal { vertices: [[f64; 3]; 3], texture: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WeatherSound {
    Start {
        kind: ParticleKind,
        volume: f64,
        fade_seconds: f32,
    },
    Stop {
        kind: ParticleKind,
        fade_seconds: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParticleFade {
    In { elapsed: f64, duration: f64 },
    Steady,
    Out { elapsed: f64, duration: f64 },
}

impl ParticleFade {
    fn count(self, count: usize) -> usize {
        let fraction = match self {
            Self::In { elapsed, duration } => elapsed / duration,
            Self::Steady => 1.0,
            Self::Out { elapsed, duration } => 1.0 - elapsed / duration,
        };
        (count as f64 * fraction.clamp(0.0, 1.0)) as usize
    }

    fn update(&mut self, delta: f64) -> bool {
        match self {
            Self::In { elapsed, duration } => {
                *elapsed += delta;
                if *elapsed >= *duration {
                    *self = Self::Steady;
                }
                true
            }
            Self::Steady => true,
            Self::Out { elapsed, duration } => {
                *elapsed += delta;
                *elapsed < *duration
            }
        }
    }
}

#[derive(Clone, Debug)]
struct Snowflake {
    position: DVec3,
    angle: f64,
    offsets: [DVec3; 3],
}

#[derive(Clone, Debug)]
struct Petal {
    position: DVec3,
    texture: u8,
    angle: f64,
    offsets: [DVec3; 3],
    reshape_in: f64,
    drift_in: f64,
    drift: DVec3,
}

#[derive(Clone, Copy, Debug)]
struct PetalShape {
    fall: f64,
    size: f64,
}

#[derive(Clone, Debug)]
enum Particles {
    Rain {
        drops: Vec<DVec3>,
        velocity: DVec3,
        line: DVec3,
    },
    Snow {
        flakes: Vec<Snowflake>,
        velocity: DVec3,
        size: f64,
    },
    Petals {
        petals: Vec<Petal>,
        shape: PetalShape,
        gust: Gust,
    },
}

/// One particle system, including its current fade and renderer-facing primitives.
#[derive(Clone, Debug)]
pub struct ParticleSystem {
    particles: Particles,
    fade: ParticleFade,
}

impl ParticleSystem {
    pub fn kind(&self) -> ParticleKind {
        match self.particles {
            Particles::Rain { .. } => ParticleKind::Rain,
            Particles::Snow { .. } => ParticleKind::Snow,
            Particles::Petals { .. } => ParticleKind::Petals,
        }
    }

    pub fn fade(&self) -> ParticleFade {
        self.fade
    }

    pub fn count(&self) -> usize {
        match &self.particles {
            Particles::Rain { drops, .. } => drops.len(),
            Particles::Snow { flakes, .. } => flakes.len(),
            Particles::Petals { petals, .. } => petals.len(),
        }
    }

    pub fn visible_count(&self) -> usize {
        self.fade.count(self.count())
    }

    pub(super) fn geometry(&self, weather: &Weather) -> impl Iterator<Item = ParticleGeometry> {
        let [radius, _] = weather.snow_circle;
        (0..self.visible_count()).filter_map(move |index| {
            Some(match &self.particles {
                Particles::Rain { drops, line, .. } => {
                    let tail = *drops.get(index)?;
                    ParticleGeometry::Rain {
                        tail: tail.to_array(),
                        head: (tail + *line).to_array(),
                    }
                }
                Particles::Snow { flakes, .. } => {
                    let flake = flakes.get(index)?;
                    let (sin, cos) = flake.angle.sin_cos();
                    let centre = flake.position + DVec3::new(cos, 0.0, sin) * f64::from(radius);
                    ParticleGeometry::Snow {
                        vertices: triangle_at(centre, flake.offsets),
                    }
                }
                Particles::Petals { petals, .. } => {
                    let petal = petals.get(index)?;
                    let (sin, cos) = petal.angle.sin_cos();
                    let offsets = petal
                        .offsets
                        .map(|p| DVec3::new(p.x * cos + p.z * sin, p.y, p.z * cos - p.x * sin));
                    ParticleGeometry::Petal {
                        vertices: triangle_at(petal.position, offsets),
                        texture: petal.texture,
                    }
                }
            })
        })
    }

    pub(super) fn origins(&self) -> impl Iterator<Item = [f64; 3]> {
        (0..self.count()).filter_map(move |index| {
            let position = match &self.particles {
                Particles::Rain { drops, .. } => *drops.get(index)?,
                Particles::Snow { flakes, .. } => flakes.get(index)?.position,
                Particles::Petals { petals, .. } => petals.get(index)?.position,
            };
            Some(position.to_array())
        })
    }

    fn new(particles: Particles, fade_in: f32) -> Self {
        let fade = if fade_in > 0.0 {
            ParticleFade::In {
                elapsed: 0.0,
                duration: f64::from(fade_in),
            }
        } else {
            ParticleFade::Steady
        };
        Self { particles, fade }
    }

    fn update(&mut self, delta: f64, eye: DVec3, weather: &Weather, rng: &mut Pcg32) -> bool {
        if !self.fade.update(delta) {
            return false;
        }
        let box_size = f64::from(weather.box_size);
        match &mut self.particles {
            Particles::Rain { drops, velocity, .. } => {
                for drop in drops {
                    *drop += *velocity * delta;
                    if wrap_position(drop, eye.y, box_size) {
                        respawn_horizontal(drop, box_size, false, rng);
                    }
                }
            }
            Particles::Snow {
                flakes,
                velocity,
                size,
            } => {
                let [_, rate] = weather.snow_circle;
                for flake in flakes {
                    flake.position += *velocity * delta;
                    if wrap_position(&mut flake.position, eye.y, box_size) {
                        respawn_horizontal(&mut flake.position, box_size, true, rng);
                        flake.offsets = triangle(*size, true, rng);
                    }
                    flake.angle = (flake.angle + f64::from(rate) * delta) % TAU;
                }
            }
            Particles::Petals { petals, shape, gust } => {
                let wind = gust.update(delta, weather.petal_gust, rng);
                for petal in petals {
                    petal.update(delta, eye.y, wind, *shape, weather, rng);
                }
            }
        }
        true
    }
}

fn triangle_at(centre: DVec3, offsets: [DVec3; 3]) -> [[f64; 3]; 3] {
    offsets.map(|p| (centre + p).to_array())
}

impl Petal {
    fn new(eye_y: f64, fall: f64, size: f64, weather: &Weather, rng: &mut Pcg32) -> Self {
        Self {
            position: spawn(eye_y, weather.box_size, rng),
            texture: rng.integer(weather.petal_textures.len() as u32) as u8,
            angle: 0.0,
            offsets: triangle(size, true, rng),
            reshape_in: f64::from(weather.petal_reshape),
            drift_in: rng.interval(weather.petal_drift.interval),
            drift: petal_drift(weather.petal_drift, fall, rng),
        }
    }

    fn update(
        &mut self,
        delta: f64,
        eye_y: f64,
        gust: DVec3,
        PetalShape { fall, size }: PetalShape,
        weather: &Weather,
        rng: &mut Pcg32,
    ) {
        self.drift_in -= delta;
        if self.drift_in <= 0.0 {
            self.drift = petal_drift(weather.petal_drift, fall, rng);
            self.drift_in = rng.interval(weather.petal_drift.interval);
        }
        self.reshape_in -= delta;
        if self.reshape_in <= 0.0 {
            self.offsets = triangle(size, true, rng);
            let period = f64::from(weather.petal_reshape);
            self.reshape_in = period + self.reshape_in % period;
        }

        self.angle = (self.angle + f64::from(weather.petal_spin) * delta) % TAU;
        self.position += (DVec3::new(0.0, -fall, 0.0) + self.drift + gust) * delta;
        let box_size = f64::from(weather.box_size);
        if wrap_position(&mut self.position, eye_y, box_size) {
            respawn_horizontal(&mut self.position, box_size, false, rng);
            self.texture = rng.integer(weather.petal_textures.len() as u32) as u8;
        }
    }
}

fn petal_drift(settings: PetalDrift, fall: f64, rng: &mut Pcg32) -> DVec3 {
    let horizontal = |rng: &mut Pcg32| {
        (f64::from(rng.integer(3)) - 1.0) * f64::from(rng.integer(settings.steps)) * f64::from(settings.step)
    };
    let x = horizontal(rng);
    let z = horizontal(rng);
    let y = f64::from(rng.integer(settings.rise_steps)) * -fall * f64::from(settings.rise);
    DVec3::new(x, y, z)
}

#[derive(Clone, Debug)]
struct Gust {
    starts_in: f64,
    remaining: f64,
    velocity: DVec3,
}

impl Gust {
    fn update(&mut self, delta: f64, settings: PetalGust, rng: &mut Pcg32) -> DVec3 {
        self.starts_in -= delta;
        self.remaining = (self.remaining - delta).max(0.0);
        if self.starts_in <= 0.0 {
            let [min, max] = settings.strength;
            let steps = (((max - min) / settings.strength_step).floor() as u32).saturating_add(1);
            let step = f64::from(settings.strength_step);
            let min = f64::from(min);
            let max = f64::from(max);
            let mut axis = || {
                let strength = (min + f64::from(rng.integer(steps)) * step).min(max);
                strength * (f64::from(rng.integer(3)) - 1.0)
            };
            self.velocity = DVec3::new(axis(), axis(), axis());
            self.remaining = (f64::from(settings.duration) + self.starts_in).max(0.0);
            self.starts_in = rng.interval(settings.interval);
        }
        self.velocity * (self.remaining / f64::from(settings.duration))
    }
}

fn spawn(eye_y: f64, box_size: f32, rng: &mut Pcg32) -> DVec3 {
    let half = f64::from(box_size) / 2.0;
    let x = rng.between(-half, half);
    let z = rng.between(-half, half);
    let y = eye_y + rng.between(-half, half);
    DVec3::new(x, y, z)
}

fn respawn_horizontal(position: &mut DVec3, box_size: f64, quantized: bool, rng: &mut Pcg32) {
    let mut coordinate = || {
        if quantized {
            box_size * (f64::from(rng.integer(10_000)) - 5000.0) / 10_000.0
        } else {
            rng.between(-box_size / 2.0, box_size / 2.0)
        }
    };
    position.x = coordinate();
    position.z = coordinate();
}

fn wrap_position(position: &mut DVec3, eye_y: f64, side: f64) -> bool {
    let half = side / 2.0;
    let wrap = |x: f64| {
        let offset = (x + half).rem_euclid(side);
        if offset >= side { -half } else { offset - half }
    };
    for coordinate in [&mut position.x, &mut position.z] {
        if !(-half..half).contains(coordinate) {
            *coordinate = wrap(*coordinate);
        }
    }
    let local_y = position.y - eye_y;
    if local_y < -half || local_y > half {
        position.y = eye_y + wrap(local_y);
        true
    } else {
        false
    }
}

fn triangle(size: f64, equilateral: bool, rng: &mut Pcg32) -> [DVec3; 3] {
    let r = PI * f64::from(rng.integer(10_000)) / 10_000.0;
    let (sin, cos) = r.sin_cos();
    let half = size / 2.0;
    let (top, base) = if equilateral {
        (SQRT_3 * size / 3.0, -SQRT_3 * size / 6.0)
    } else {
        (half, -half)
    };
    [
        DVec3::new(0.0, top, 0.0),
        DVec3::new(cos * half, base, sin * half),
        DVec3::new(-cos * half, base, -sin * half),
    ]
}

fn velocity(fall: f64, drift: f64, drift_random: f64, rng: &mut Pcg32) -> DVec3 {
    let r = (50.0 - f64::from(rng.integer(100))) / 50.0;
    DVec3::new(drift + r * drift_random, -fall, 0.0)
}

#[derive(Clone, Debug, Default)]
pub(super) struct Systems {
    rain: Option<ParticleSystem>,
    snow: Option<ParticleSystem>,
    petals: Option<ParticleSystem>,
}

impl Systems {
    pub fn iter(&self) -> impl Iterator<Item = &ParticleSystem> {
        [&self.rain, &self.snow, &self.petals].into_iter().flatten()
    }

    pub fn fade_out(&mut self, fade: f32, sounds: &mut Vec<WeatherSound>) {
        for slot in [&mut self.rain, &mut self.snow, &mut self.petals] {
            let Some(system) = slot else { continue };
            if matches!(system.fade, ParticleFade::Out { .. }) {
                continue;
            }
            Self::stop_sound(system.kind(), sounds);
            if fade > 0.0 {
                system.fade = ParticleFade::Out {
                    elapsed: 0.0,
                    duration: f64::from(fade),
                };
            } else {
                *slot = None;
            }
        }
    }

    fn stop_sound(kind: ParticleKind, sounds: &mut Vec<WeatherSound>) {
        if kind != ParticleKind::Petals {
            sounds.push(WeatherSound::Stop {
                kind,
                fade_seconds: 5.0,
            });
        }
    }

    pub fn start(
        &mut self,
        preset: &Preset,
        percent: f32,
        weather: &Weather,
        eye: DVec3,
        rng: &mut Pcg32,
        sounds: &mut Vec<WeatherSound>,
    ) {
        let p = f64::from(percent) * f64::from(preset.scale);
        let scale = |[a, b]: [f32; 2]| f64::from(a) + f64::from(b) * p;
        let count = |density| {
            (f64::from(weather.box_size).powi(3) * scale(density)).min(f64::from(weather.max_particles))
                as usize
        };
        if let Some(rain) = preset.rain {
            let velocity = velocity(scale(rain.fall), scale(rain.drift), scale(rain.drift_random), rng);
            let drops = (0..count(rain.density))
                .map(|_| spawn(eye.y, weather.box_size, rng))
                .collect();
            let line = velocity.normalize_or_zero() * scale(rain.length);
            Self::replace(
                &mut self.rain,
                Particles::Rain {
                    drops,
                    velocity,
                    line,
                },
                weather.fade_in,
                p,
                sounds,
            );
        }
        if let Some(snow) = preset.snow {
            let velocity = velocity(scale(snow.fall), scale(snow.drift), scale(snow.drift_random), rng);
            let size = scale(snow.size);
            let flakes = (0..count(snow.density))
                .map(|_| Snowflake {
                    position: spawn(eye.y, weather.box_size, rng),
                    angle: rng.between(0.0, TAU),
                    offsets: triangle(size, false, rng),
                })
                .collect();
            Self::replace(
                &mut self.snow,
                Particles::Snow {
                    flakes,
                    velocity,
                    size,
                },
                weather.fade_in,
                p,
                sounds,
            );
        }
        if let Some(petals) = preset.petals {
            let fall = scale(petals.fall);
            let size = scale(petals.size);
            let petals = (0..count(petals.density))
                .map(|_| Petal::new(eye.y, fall, size, weather, rng))
                .collect();
            let gust = Gust {
                starts_in: rng.interval(weather.petal_gust.interval),
                remaining: 0.0,
                velocity: DVec3::ZERO,
            };
            Self::replace(
                &mut self.petals,
                Particles::Petals {
                    petals,
                    shape: PetalShape { fall, size },
                    gust,
                },
                weather.fade_in,
                p,
                sounds,
            );
        }
    }

    fn replace(
        slot: &mut Option<ParticleSystem>,
        particles: Particles,
        fade: f32,
        p: f64,
        sounds: &mut Vec<WeatherSound>,
    ) {
        let system = ParticleSystem::new(particles, fade);
        let kind = system.kind();
        if kind != ParticleKind::Petals {
            if slot
                .as_ref()
                .is_some_and(|old| !matches!(old.fade, ParticleFade::Out { .. }))
            {
                Self::stop_sound(kind, sounds);
            }
            sounds.push(WeatherSound::Start {
                kind,
                volume: 0.7 * p,
                fade_seconds: 2.0,
            });
        }
        *slot = Some(system);
    }

    pub fn update(&mut self, delta: f64, eye: DVec3, weather: &Weather, rng: &mut Pcg32) {
        for slot in [&mut self.rain, &mut self.snow, &mut self.petals] {
            if let Some(system) = slot
                && !system.update(delta, eye, weather, rng)
            {
                *slot = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cs_formats::environment::{PetalDrift, PetalGust};
    use glam::DVec3;

    use super::{Gust, Pcg32, petal_drift};

    // ENV-078: a petal's drift is x and z each (U₃ − 1) × U₁₀ × step and y = U₅ × (−fall) × rise,
    // so every value lies on those lattices and each lattice value occurs.
    #[test]
    fn env_078_petal_drift_draws_lattice_steps_on_each_axis() {
        let settings = PetalDrift {
            interval: [4.0, 4.0],
            step: 0.25,
            steps: 4,
            rise: -0.125,
            rise_steps: 3,
        };
        let mut rng = Pcg32::new(78, 5);
        let mut seen = [BTreeSet::new(), BTreeSet::new(), BTreeSet::new()];
        for _ in 0..400 {
            let drift = petal_drift(settings, 2.0, &mut rng);
            for (seen, value) in seen.iter_mut().zip(drift.to_array()) {
                seen.insert((value * 8.0) as i32);
            }
        }
        // Horizontal: −3 … 3 steps of 0.25; vertical: 0, 1 or 2 times 2 × 0.125.
        let horizontal: BTreeSet<_> = (-6..=6).step_by(2).collect();
        assert_eq!(seen[0], horizontal);
        assert_eq!(seen[2], horizontal);
        assert_eq!(seen[1], BTreeSet::from([0, 2, 4]));
    }

    // ENV-078: the shared gust starts after its interval, takes per axis a strength in its range
    // and steps and a direction of −1, 0 or +1, and adds strength × direction × (1 − elapsed /
    // duration) while it lasts.
    #[test]
    fn env_078_gust_starts_after_its_interval_and_fades_over_its_duration() {
        let settings = PetalGust {
            interval: [2.0, 2.0],
            duration: 1.0,
            strength: [1.0, 2.0],
            strength_step: 0.5,
        };
        let mut rng = Pcg32::new(78, 6);
        let mut gust = Gust {
            starts_in: 2.0,
            remaining: 0.0,
            velocity: DVec3::ZERO,
        };
        assert_eq!(gust.update(1.5, settings, &mut rng), DVec3::ZERO);
        let mut seen = BTreeSet::new();
        for _ in 0..40 {
            // The gust starts exactly when its interval ends, at full strength.
            let start = gust.update(0.5, settings, &mut rng);
            for value in start.to_array() {
                let strength = value.abs();
                assert!(strength == 0.0 || [1.0, 1.5, 2.0].contains(&strength), "{value}");
                seen.insert((value * 2.0) as i32);
            }
            assert_eq!(gust.update(0.25, settings, &mut rng), start * 0.75);
            assert_eq!(gust.update(0.5, settings, &mut rng), start * 0.25);
            assert_eq!(gust.update(0.25, settings, &mut rng), DVec3::ZERO);
            assert_eq!(gust.update(0.5, settings, &mut rng), DVec3::ZERO);
        }
        assert_eq!(seen, BTreeSet::from([-4, -3, -2, 0, 2, 3, 4]));
    }
}
