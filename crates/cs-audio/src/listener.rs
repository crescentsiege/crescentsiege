//! Character-relative stereophonic sound (AUD-020, AUD-021).

use std::io;

/// The player's feet in metres and heading in radians about +Y (ARCH-111).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Listener {
    pub feet: [f32; 3],
    pub heading: f32,
}

/// Channel gain law for positional sound.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Pan {
    #[default]
    EqualPower,
    Linear,
}

/// The positional sound model from the profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attenuation {
    pub min_distance: f32,
    pub rolloff: f32,
    pub max_distance: f32,
    pub pan: Pan,
    pub rear_gain: f32,
}

impl Default for Attenuation {
    fn default() -> Self {
        Self {
            min_distance: 1.0,
            rolloff: 1.0,
            max_distance: 64.0,
            pan: Pan::EqualPower,
            rear_gain: 1.0,
        }
    }
}

impl Attenuation {
    pub(crate) fn validate(self) -> io::Result<()> {
        if self.min_distance.is_finite()
            && self.min_distance >= f32::MIN_POSITIVE
            && self.rolloff.is_finite()
            && self.rolloff >= 0.0
            && self.max_distance.is_finite()
            && self.max_distance >= self.min_distance
            && (0.0..=1.0).contains(&self.rear_gain)
        {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid positional audio attenuation",
            ))
        }
    }
}

/// A distance and rear gain multiplier, and the cosine of the angle from the listener's right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialGain {
    pub distance: f32,
    pub pan: f32,
}

impl SpatialGain {
    /// Stereo channel gains, including attenuation.
    #[must_use]
    pub fn stereo(self, mode: Pan) -> [f32; 2] {
        let pan = self.pan.clamp(-1.0, 1.0);
        let channels = match mode {
            // Half-angle identities for sin(theta / 2) and cos(theta / 2).
            Pan::EqualPower => [((1.0 - pan) * 0.5).sqrt(), ((1.0 + pan) * 0.5).sqrt()],
            Pan::Linear => {
                let left = pan.acos() / std::f32::consts::PI;
                [left, 1.0 - left]
            }
        };
        channels.map(|gain| gain * self.distance)
    }
}

impl Listener {
    /// Distance and the direction from the listener to the source are both 3D.
    #[must_use]
    pub fn spatial_gain(self, source: [f32; 3], curve: Attenuation) -> SpatialGain {
        let [sx, sy, sz] = source.map(f64::from);
        let [lx, ly, lz] = self.feet.map(f64::from);
        let (x, y, z) = (sx - lx, sy - ly, sz - lz);
        let horizontal = x.hypot(z);
        let d = horizontal.hypot(y);
        let min = f64::from(curve.min_distance);
        let distance = if !d.is_finite() || d > f64::from(curve.max_distance) {
            0.0
        } else if d <= min {
            1.0
        } else {
            (min / (min + f64::from(curve.rolloff) * (d - min))) as f32
        };
        let (pan, rear) = if d > 0.0 && d.is_finite() && self.heading.is_finite() {
            let (sin, cos) = f64::from(self.heading).sin_cos();
            // Forward is (sin, 0, cos). Its cross product with +Y points right.
            let pan = ((-cos * x + sin * z) / d).clamp(-1.0, 1.0) as f32;
            let rear = if sin * x + cos * z < 0.0 {
                curve.rear_gain
            } else {
                1.0
            };
            (pan, rear)
        } else {
            (0.0, 1.0)
        };
        SpatialGain {
            distance: distance * rear,
            pan,
        }
    }
}
