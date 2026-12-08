//! Progress indicators (UIS-036).

use cs_formats::layout::FillDirection;

use crate::draw::UiQuad;

#[derive(Debug)]
pub struct Progress {
    min: i32,
    max: i32,
    value: f64,
    motion: Option<Motion>,
}

#[derive(Debug)]
struct Motion {
    remaining_delay: f64,
    target: f64,
    rate: f64,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            min: 0,
            max: 100,
            value: 0.0,
            motion: None,
        }
    }
}

impl Progress {
    pub fn set(&mut self, min: i32, max: i32, value: i32) {
        self.set_exact(min, max, f64::from(value));
    }

    /// Set a bar from an interpolated value, preserving subpixel fill positions.
    pub fn set_exact(&mut self, min: i32, max: i32, value: f64) {
        let max = max.max(min);
        let clamp = |value: f64| value.clamp(f64::from(min), f64::from(max));
        let value = if value.is_nan() {
            f64::from(min)
        } else {
            clamp(value)
        };
        self.min = min;
        self.max = max;
        self.value = clamp(self.value);
        if let Some(motion) = &mut self.motion {
            motion.target = clamp(motion.target);
        }
        if value != self.target() {
            self.value = value;
            self.motion = None;
        }
    }

    pub fn set_value(&mut self, value: i32) {
        self.set(self.min, self.max, value);
    }

    pub fn move_to(&mut self, target: i32, rate: f64, delay: f64) {
        if !rate.is_finite() || rate <= 0.0 {
            self.set_value(target);
            return;
        }
        let target = f64::from(target.clamp(self.min, self.max));
        if target == self.target() {
            return;
        }
        self.motion = Some(Motion {
            remaining_delay: if delay.is_finite() { delay.max(0.0) } else { 0.0 },
            target,
            rate,
        });
    }

    fn target(&self) -> f64 {
        self.motion.as_ref().map_or(self.value, |motion| motion.target)
    }

    #[must_use]
    pub fn value(&self) -> f64 {
        self.value
    }

    pub(super) fn tick(&mut self, dt: f64) {
        let Some(motion) = &mut self.motion else { return };
        let delay = dt.min(motion.remaining_delay);
        motion.remaining_delay -= delay;
        let distance = motion.target - self.value;
        let step = motion.rate * (dt - delay);
        if step >= distance.abs() {
            self.value = motion.target;
            self.motion = None;
        } else {
            self.value += step.copysign(distance);
        }
    }

    pub(super) fn apply(&self, direction: FillDirection, quad: &mut UiQuad) {
        let range = f64::from(self.max) - f64::from(self.min);
        let fraction = if range > 0.0 {
            ((self.value - f64::from(self.min)) / range) as f32
        } else {
            0.0
        };
        let crop = |[l, t, r, b]: [f32; 4]| match direction {
            FillDirection::Right => [l, t, l + (r - l) * fraction, b],
            FillDirection::Left => [r - (r - l) * fraction, t, r, b],
            FillDirection::Down => [l, t, r, t + (b - t) * fraction],
            FillDirection::Up => [l, b - (b - t) * fraction, r, b],
        };
        quad.rect = crop(quad.rect);
        quad.uv = crop(quad.uv);
    }
}
