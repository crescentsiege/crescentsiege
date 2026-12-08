use cs_formats::environment::Colour;

pub trait Mix: Copy + PartialEq {
    fn mix(self, goal: Self, progress: f64) -> Self;
}

impl Mix for Colour {
    fn mix(self, goal: Self, progress: f64) -> Self {
        let mut output = self.0;
        for (from, to) in output.iter_mut().zip(goal.0) {
            let delta = (f64::from(to) - f64::from(*from)) * progress;
            *from = (f64::from(*from) + delta.trunc()) as u8;
        }
        Self(output)
    }
}

impl Mix for f32 {
    fn mix(self, goal: Self, progress: f64) -> Self {
        (f64::from(self) + (f64::from(goal) - f64::from(self)) * progress) as f32
    }
}

#[derive(Clone, Copy, Debug)]
struct Ramp<T> {
    previous: T,
    goal: T,
    duration: f64,
    /// ENV-020's ρ = 1 / s, computed once when the ramp starts.
    rate: f64,
    progress: f64,
    accumulator: f64,
}

/// ENV-020's real-time interpolator with a strict 0.1-second update threshold.
#[derive(Clone, Copy, Debug)]
pub struct Interpolator<T> {
    value: T,
    ramp: Option<Ramp<T>>,
}

impl<T: Mix> Interpolator<T> {
    pub fn new(value: T) -> Self {
        Self { value, ramp: None }
    }

    pub fn value(&self) -> T {
        self.value
    }

    pub fn is_running(&self) -> bool {
        self.ramp.is_some()
    }

    pub fn start(&mut self, goal: T, seconds: f64) {
        if goal == self.value || !seconds.is_finite() || seconds <= 0.0 {
            self.value = goal;
            self.ramp = None;
        } else {
            self.ramp = Some(Ramp {
                previous: self.value,
                goal,
                duration: seconds,
                rate: 1.0 / seconds,
                progress: 0.0,
                accumulator: 0.0,
            });
        }
    }

    pub fn update(&mut self, delta: f64) {
        let Some(ramp) = &mut self.ramp else { return };
        if !delta.is_finite() || delta <= 0.0 {
            return;
        }
        ramp.accumulator += delta;
        if ramp.accumulator <= 0.1 {
            return;
        }
        ramp.progress += ramp.rate * ramp.accumulator;
        ramp.accumulator = 0.0;
        if ramp.progress > 1.0 {
            self.value = ramp.goal;
            self.ramp = None;
        } else {
            self.value = ramp.previous.mix(ramp.goal, ramp.progress);
        }
    }

    pub fn set_progress(&mut self, progress: f64) {
        if !(0.0..=1.0).contains(&progress) {
            return;
        }
        let Some(ramp) = &mut self.ramp else { return };
        if progress == 1.0 {
            self.value = ramp.goal;
            self.ramp = None;
        } else {
            ramp.progress = progress;
            ramp.accumulator = 0.0;
            self.value = ramp.previous.mix(ramp.goal, progress);
        }
    }

    pub(super) fn remaining(&self) -> f64 {
        self.ramp
            .map_or(0.0, |r| (1.0 - r.progress) * r.duration - r.accumulator)
    }
}

#[cfg(test)]
mod tests {
    use super::Interpolator;

    // ENV-020 (engine#58): each step adds ρ·α with ρ = 1 / s, not α / s; the two differ in the last bit, which can move a
    // truncated colour channel by one.
    #[test]
    fn env_020_progress_steps_by_rate_times_accumulator() {
        let mut ramp = Interpolator::new(0.0_f32);
        ramp.start(1.0, 3.0);
        let mut accumulator = 0.0_f64;
        for _ in 0..4 {
            ramp.update(1.0 / 30.0);
            accumulator += 1.0 / 30.0;
        }
        let progress = ramp.ramp.expect("ramp still running").progress;
        assert_eq!(progress.to_bits(), ((1.0 / 3.0) * accumulator).to_bits());
        assert_ne!(progress.to_bits(), (accumulator / 3.0).to_bits());
    }
}
