//! Progress indicators (UIS-036).

use cs_formats::layout::{FillDirection, Rect};

use crate::draw::UiQuad;

#[derive(Debug)]
pub struct Progress {
    min: i32,
    max: i32,
    value: f64,
    motion: Option<Motion>,
    /// UIS-036 (Q-2514): the trail's own value while it lags behind the value; `None` while it is the value.
    trail: Option<Trail>,
}

/// UIS-036 (Q-2514): a trail moving toward the value at `rate` per second.
#[derive(Debug, Clone, Copy)]
struct Trail {
    value: f64,
    rate: f64,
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
            trail: None,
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
        if let Some(trail) = &mut self.trail {
            trail.value = clamp(trail.value);
        }
        if value != self.target() {
            self.value = value;
            self.motion = None;
        }
        // UIS-036 (Q-2514): a set that names no trail rate sets the trail with the value.
        if self.motion.is_none() {
            self.trail = None;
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
        // UIS-036 (Q-2514): smoothing that names no trail rate moves the trail with the value.
        self.trail = None;
    }

    /// UIS-036 (Q-2514): set the value to `target` at once and move the trail toward it, up or down, at `rate` per
    /// second from where it is. A target equal to the current one changes nothing (HUD-010); a rate that is not
    /// above 0 sets both at once.
    pub fn trail_to(&mut self, target: i32, rate: f64) {
        if !rate.is_finite() || rate <= 0.0 {
            self.set_value(target);
            return;
        }
        let target = f64::from(target.clamp(self.min, self.max));
        if target == self.target() && self.motion.is_none() {
            return;
        }
        let from = self.trail();
        self.value = target;
        self.motion = None;
        self.trail = (from != target).then_some(Trail { value: from, rate });
    }

    fn target(&self) -> f64 {
        self.motion.as_ref().map_or(self.value, |motion| motion.target)
    }

    #[must_use]
    pub fn value(&self) -> f64 {
        self.value
    }

    /// UIS-036 (Q-2514): the trail's value, the value itself unless a trail rate left it behind.
    #[must_use]
    pub fn trail(&self) -> f64 {
        self.trail.map_or(self.value, |trail| trail.value)
    }

    pub(super) fn tick(&mut self, dt: f64) {
        if let Some(motion) = &mut self.motion {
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
        // UIS-036 (Q-2514): the trail moves toward the value at its own rate and stops on it.
        if let Some(trail) = &mut self.trail {
            let distance = self.value - trail.value;
            let step = trail.rate * dt.max(0.0);
            if step >= distance.abs() {
                self.trail = None;
            } else {
                trail.value += step.copysign(distance);
            }
        }
    }

    fn fraction(&self, value: f64) -> f32 {
        let range = f64::from(self.max) - f64::from(self.min);
        if range > 0.0 {
            ((value - f64::from(self.min)) / range) as f32
        } else {
            0.0
        }
    }

    pub(super) fn apply(&self, direction: FillDirection, quad: &mut UiQuad) {
        let crop = cropper(direction, self.fraction(self.value));
        quad.rect = crop(quad.rect);
        quad.uv = crop(quad.uv);
    }

    /// UIS-036 (Q-2514): the trail image is shortened by the trail's value from the control's whole rectangle
    /// `control` and the image's own UV rectangle, whatever part of the control the image covers.
    pub(super) fn apply_trail(&self, direction: FillDirection, control: Rect, quad: &mut UiQuad) {
        let crop = cropper(direction, self.fraction(self.trail()));
        quad.rect = crop(control.map(|value| value as f32));
        quad.uv = crop(quad.uv);
    }
}

fn cropper(direction: FillDirection, fraction: f32) -> impl Fn([f32; 4]) -> [f32; 4] {
    move |[l, t, r, b]: [f32; 4]| match direction {
        FillDirection::Right => [l, t, l + (r - l) * fraction, b],
        FillDirection::Left => [r - (r - l) * fraction, t, r, b],
        FillDirection::Down => [l, t, r, t + (b - t) * fraction],
        FillDirection::Up => [l, b - (b - t) * fraction, r, b],
    }
}

#[cfg(test)]
mod tests {
    use super::Progress;

    fn bar(value: i32) -> Progress {
        let mut bar = Progress::default();
        bar.set(0, 100, value);
        bar
    }

    #[test] // UIS-036 (Q-2514): a trail rate sets the value at once and moves the trail toward it, down or up.
    fn uis_036_q2514_a_trail_rate_sets_the_value_and_moves_the_trail_at_its_rate() {
        let mut down = bar(100);
        down.trail_to(60, 40.0);
        assert_eq!((down.value(), down.trail()), (60.0, 100.0));
        down.tick(0.5);
        assert_eq!((down.value(), down.trail()), (60.0, 80.0));
        down.tick(0.5);
        assert_eq!((down.value(), down.trail()), (60.0, 60.0));
        down.tick(0.5);
        assert_eq!(down.trail(), 60.0);

        let mut up = bar(20);
        up.trail_to(70, 40.0);
        assert_eq!((up.value(), up.trail()), (70.0, 20.0));
        up.tick(1.0);
        assert_eq!(up.trail(), 60.0);
        up.tick(1.0);
        assert_eq!(up.trail(), 70.0);
    }

    #[test] // UIS-036 (Q-2514): a second value while the trail moves changes where it goes, not its place or speed.
    fn uis_036_q2514_a_new_value_moves_the_trail_s_target_not_its_speed() {
        let mut bar = bar(100);
        bar.trail_to(60, 40.0);
        bar.tick(0.25);
        assert_eq!(bar.trail(), 90.0);
        bar.trail_to(40, 40.0);
        assert_eq!((bar.value(), bar.trail()), (40.0, 90.0));
        bar.tick(0.25);
        assert_eq!(bar.trail(), 80.0);
        bar.trail_to(40, 40.0);
        assert_eq!(bar.trail(), 80.0);
        bar.trail_to(85, 40.0);
        bar.tick(0.125);
        assert_eq!((bar.value(), bar.trail()), (85.0, 85.0));
    }

    #[test] // UIS-036 (Q-2514): behaviour that names no trail rate sets the trail with the value.
    fn uis_036_q2514_sets_and_smoothing_without_a_trail_rate_move_both_alike() {
        let mut set = bar(100);
        set.trail_to(60, 40.0);
        set.set(0, 100, 30);
        assert_eq!((set.value(), set.trail()), (30.0, 30.0));
        // A set to the value the bar already shows still brings the trail to it.
        set.trail_to(10, 40.0);
        set.set(0, 100, 10);
        assert_eq!((set.value(), set.trail()), (10.0, 10.0));

        let mut smooth = bar(100);
        smooth.trail_to(60, 40.0);
        smooth.move_to(20, 80.0, 0.0);
        assert_eq!(smooth.trail(), 60.0);
        smooth.tick(0.25);
        assert_eq!((smooth.value(), smooth.trail()), (40.0, 40.0));

        let mut zero = bar(100);
        zero.trail_to(60, 0.0);
        assert_eq!((zero.value(), zero.trail()), (60.0, 60.0));
    }
}
