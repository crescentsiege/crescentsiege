//! Independent FXR-004 PCG32 streams for environment presentation (ENG-100).

pub(super) use crate::effects::random::Pcg32;
use crate::effects::random::streams;

pub const STAR_STREAM: u64 = streams::STARS;
pub const WEATHER_STREAM: u64 = streams::WEATHER;

#[derive(Clone, Debug)]
pub struct PresentationRandom {
    seed: u64,
    pub(super) weather: Pcg32,
}

impl PresentationRandom {
    /// Uses the seed resolved by the caller for this presentation session.
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            weather: Pcg32::new(seed, WEATHER_STREAM),
        }
    }

    /// How many words the weather stream has given (ENG-012: only the update step draws them).
    pub fn draws(&self) -> u64 {
        self.weather.draws()
    }

    pub(super) fn stars(&self) -> Pcg32 {
        Pcg32::new(self.seed, STAR_STREAM)
    }
}
