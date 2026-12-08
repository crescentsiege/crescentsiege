use std::f64::consts::TAU;

use cs_formats::zone::Bird;
use cs_profile::{
    Profile, ProfileValue,
    engine::zone::{BIRD_RATE_KEYS, DEFAULT_BIRD_RATES},
};
use glam::{DMat4, DVec3};

use super::{FrameError, check_elapsed};

/// The inclusive, discretized ranges for the four flight phase rates.
#[derive(Debug, Clone, Copy)]
pub struct BirdRates([RateRange; 4]);

#[derive(Debug, Clone, Copy)]
struct RateRange {
    min: f64,
    step: f64,
    count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{key}: expected an ordered, nonnegative range with a positive step and at most 2^53 samples")]
pub struct BirdRateError {
    pub key: &'static str,
}

impl BirdRates {
    pub fn from_profile(profile: &Profile) -> Result<Self, BirdRateError> {
        let mut ranges = DEFAULT_BIRD_RATES;
        for (values, key) in ranges.iter_mut().zip(BIRD_RATE_KEYS) {
            if let Some(items) = profile.list(key) {
                let [
                    ProfileValue::Float(min),
                    ProfileValue::Float(max),
                    ProfileValue::Float(step),
                ] = items
                else {
                    return Err(BirdRateError { key });
                };
                *values = [*min, *max, *step];
            }
        }
        Self::new(ranges)
    }

    /// Each range is [minimum, maximum, step] in radians per second.
    pub fn new(ranges: [[f64; 3]; 4]) -> Result<Self, BirdRateError> {
        let mut rates = [RateRange {
            min: 0.0,
            step: 1.0,
            count: 1,
        }; 4];
        for ((rate, [min, max, step]), key) in rates.iter_mut().zip(ranges).zip(BIRD_RATE_KEYS) {
            let steps = (max - min) / step;
            if ![min, max, step]
                .into_iter()
                .all(|v| (0.0..=f64::from(f32::MAX)).contains(&v))
                || min > max
                || step <= 0.0
                || !(0.0..(1u64 << 53) as f64).contains(&steps)
            {
                return Err(BirdRateError { key });
            }
            // Decimal endpoints on the lattice can round by a few ulps when divided.
            let nearest = steps.round();
            let steps = if (steps - nearest).abs() <= steps.abs().max(1.0) * (4.0 * f64::EPSILON) {
                nearest
            } else {
                steps.floor()
            };
            *rate = RateRange {
                min,
                step,
                count: steps as u64 + 1,
            };
        }
        Ok(Self(rates))
    }

    fn sample(self, random: &mut impl FnMut() -> u64) -> [f64; 4] {
        self.0.map(|range| {
            // Reject the excess at the end of the u64 range so every index has equal probability.
            let limit = u64::MAX - range.count.wrapping_neg() % range.count;
            loop {
                let bits = random();
                if bits <= limit {
                    break range.min + (bits % range.count) as f64 * range.step;
                }
            }
        })
    }
}

/// Flight state for a bird from a validated zone. Random rates are drawn once in x, z, y1, y2 order.
#[derive(Debug)]
pub struct BirdFlight<'a> {
    bird: &'a Bird,
    omega: f64,
    rates: [f64; 4],
    theta: f64,
    phases: [f64; 4],
    heading: f64,
}

impl<'a> BirdFlight<'a> {
    /// The random source must provide uniformly distributed u64 values and may be seeded by the caller.
    pub fn new(bird: &'a Bird, rates: BirdRates, random: &mut impl FnMut() -> u64) -> Self {
        let rates = rates.sample(random);
        let mut flight = Self {
            bird,
            omega: f64::from(bird.speed) / f64::from(bird.radius),
            rates,
            theta: 0.0,
            phases: [0.0; 4],
            heading: f64::from(bird.heading_offset),
        };
        flight.update_heading();
        flight
    }

    pub fn rates(&self) -> [f64; 4] {
        self.rates
    }

    pub fn advance(&mut self, elapsed: f64) -> Result<(), FrameError> {
        check_elapsed(elapsed)?;
        self.theta = wrap(self.theta + self.omega * elapsed);
        for (phase, rate) in self.phases.iter_mut().zip(self.rates) {
            *phase = wrap(*phase + rate * elapsed);
        }
        self.update_heading();
        Ok(())
    }

    pub fn position(&self) -> DVec3 {
        let [x, z, y1, y2] = self.phases;
        let radius = f64::from(self.bird.radius);
        let radius_y = f64::from(self.bird.radius_y);
        DVec3::from_array(self.bird.pivot.map(f64::from))
            + DVec3::new(
                x.sin() * radius * self.theta.cos(),
                radius_y * (y1.sin() + y2.cos()) / 2.0,
                z.sin() * radius * self.theta.sin(),
            )
    }

    pub fn heading(&self) -> f64 {
        self.heading
    }

    pub fn world_matrix(&self) -> DMat4 {
        DMat4::from_translation(self.position()) * DMat4::from_rotation_y(self.heading)
    }

    fn update_heading(&mut self) {
        let [x, z, ..] = self.phases;
        let [s1, s2, ..] = self.rates;
        let (sin, cos) = self.theta.sin_cos();
        let dx = s1 * x.cos() * cos - self.omega * x.sin() * sin;
        let dz = s2 * z.cos() * sin + self.omega * z.sin() * cos;
        if dx != 0.0 || dz != 0.0 {
            self.heading = dx.atan2(dz) + f64::from(self.bird.heading_offset);
        }
    }
}

fn wrap(angle: f64) -> f64 {
    if angle > TAU || angle <= -TAU {
        angle % TAU
    } else {
        angle
    }
}
