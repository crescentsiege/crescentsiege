use super::EvaluationError;

/// Default maximum interval between sway targets, in seconds.
pub const DEFAULT_RETARGET_MAX: f32 = 3.0;

/// Wind sway settings for a part (MESH-042).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sway {
    /// Maximum angle in radians about X, then Y, then Z.
    pub angles: [f32; 3],
    /// Maximum time between changes of target, in seconds.
    pub retarget_max: f32,
}

impl Sway {
    /// Advances one part's state for a frame, splitting elapsed time at retarget boundaries.
    ///
    /// With a zero maximum interval, one target is drawn per positive-elapsed update.
    /// The original state can be reused to reproduce a frame with the same elapsed time.
    ///
    /// # Errors
    /// Invalid elapsed time or sway settings, or more than 65,536 retargets in one update.
    pub fn advance(self, mut state: SwayState, mut elapsed: f64) -> Result<SwayState, EvaluationError> {
        if !elapsed.is_finite()
            || elapsed < 0.0
            || !self.retarget_max.is_finite()
            || self.retarget_max < 0.0
            || !self.angles.into_iter().all(f32::is_finite)
        {
            return Err(EvaluationError::Sway);
        }
        if elapsed == 0.0 {
            return Ok(state);
        }
        let max = f64::from(self.retarget_max);
        if max == 0.0 {
            state.target = state.draw();
            state.move_towards_target(elapsed);
            state.remaining = None;
            return Ok(state);
        }

        let mut remaining = state.remaining.unwrap_or_else(|| state.draw() * max);
        for _ in 0..65_536 {
            if elapsed == 0.0 || elapsed < remaining {
                break;
            }
            state.move_towards_target(remaining);
            elapsed -= remaining;
            state.target = state.draw();
            remaining = state.draw() * max;
        }
        if elapsed != 0.0 && elapsed >= remaining {
            return Err(EvaluationError::SwayIntervals);
        }
        state.move_towards_target(elapsed);
        state.remaining = Some(remaining - elapsed);
        Ok(state)
    }
}

/// Per-instance state for one swaying part. Advance it with the elapsed time of each frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwayState {
    factor: f64,
    target: f64,
    remaining: Option<f64>,
    seed: u64,
}

impl SwayState {
    /// Starts at rest with a deterministic random stream. Supply a seed per instance and part.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            factor: 0.0,
            target: 0.0,
            remaining: None,
            seed,
        }
    }

    /// The current fraction of the configured angles.
    #[must_use]
    pub fn factor(self) -> f64 {
        self.factor
    }

    /// The current target fraction.
    #[must_use]
    pub fn target(self) -> f64 {
        self.target
    }

    fn move_towards_target(&mut self, elapsed: f64) {
        if elapsed >= 1.0 {
            self.factor = self.target;
        } else {
            self.factor += elapsed * (self.target - self.factor);
        }
    }

    fn draw(&mut self) -> f64 {
        // SplitMix64 produces a repeatable, independent stream for each seed.
        self.seed = self.seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
}
