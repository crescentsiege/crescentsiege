//! Shared PCG32 random generator (FXR-004) and the streams of the presentation random source (ENG-100).

use std::num::NonZeroU32;

/// ENG-100's streams: every generator of the presentation random source is seeded with the one resolved
/// `effects.seed` ([`resolve_seed`]) and its own stream, so that one user's draws never shift another's. FXR-004's
/// effect instances use streams 1, 2, … by serial number.
pub mod streams {
    const HIGH: u64 = 1 << 63;
    /// FXR-004's client generator: presentation choices that are not part of one instance (FXR-098).
    pub const CLIENT: u64 = 0;
    /// Audio choices (AUD-031, AUD-032).
    pub const AUDIO: u64 = HIGH + 1;
    /// HUD choices (specs/29).
    pub const HUD: u64 = HIGH + 2;
    /// Stars (ENV-042), seeded again at every environment load.
    pub const STARS: u64 = HIGH + 3;
    /// Weather particles (specs/18).
    pub const WEATHER: u64 = HIGH + 4;
    /// Birds (ZON-080).
    pub const BIRDS: u64 = HIGH + 5;
    /// Entity presentation choices (specs/2A).
    pub const ENTITIES: u64 = HIGH + 6;
    /// Cloak simulation draws (CHR-040 to CHR-043).
    pub const CLOAK: u64 = HIGH + 7;
    /// Placed-object sway phases and draws (MESH-042, WRN-051).
    pub const SWAY: u64 = HIGH + 8;
    /// Front-end choices: the login screen's nation layout (GST-040) and the end-screen set (BLC-020).
    pub const FRONT: u64 = HIGH + 9;
}

/// FXR-120's `effects.seed` as the presentation random source uses it (ENG-100): a configured seed as it is, and 0
/// replaced by a seed taken from `clock`. Call it once at start-up and hand the result to every generator.
pub fn resolve_seed(configured: u64, clock: impl FnOnce() -> u64) -> u64 {
    if configured == 0 { clock() } else { configured }
}

/// A seed from the system clock, for [`resolve_seed`]: the nanoseconds since the Unix epoch.
pub fn clock_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64)
}

/// A PCG-XSH-RR generator with a 64-bit state and stream selector.
#[derive(Clone, Debug)]
pub struct Pcg32 {
    state: u64,
    increment: u64,
    draws: u64,
}

impl Pcg32 {
    /// Seeds the generator with two initialization draws.
    pub fn new(seed: u64, stream: u64) -> Self {
        let mut rng = Self {
            state: 0,
            increment: (stream << 1) | 1,
            draws: 0,
        };
        rng.next();
        rng.state = rng.state.wrapping_add(seed);
        rng.next();
        rng.draws = 0;
        rng
    }

    /// How many words the generator has given since it was seeded.
    pub fn draws(&self) -> u64 {
        self.draws
    }

    /// Returns the next full 32-bit word.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u32 {
        self.draws = self.draws.wrapping_add(1);
        let old = self.state;
        self.state = old
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(self.increment);
        let x = (((old >> 18) ^ old) >> 27) as u32;
        x.rotate_right((old >> 59) as u32)
    }

    /// A 64-bit word made of the next two words, the first the high half.
    pub fn word64(&mut self) -> u64 {
        let high = u64::from(self.next());
        (high << 32) | u64::from(self.next())
    }

    /// Maps one word into the integer range 0..count.
    pub fn integer(&mut self, count: u32) -> u32 {
        ((u64::from(self.next()) * u64::from(count)) >> 32) as u32
    }

    /// Maps one full word onto a continuous interval, for environment presentation.
    pub fn between(&mut self, low: f64, high: f64) -> f64 {
        let unit = f64::from(self.next()) / 4_294_967_296.0;
        low + (high - low) * unit
    }

    /// Samples a pair of f32 endpoints using the same f64 arithmetic as environment presentation.
    pub fn interval(&mut self, [min, max]: [f32; 2]) -> f64 {
        self.between(f64::from(min), f64::from(max))
    }
}

/// Maps a discrete effect draw into the interval from `low` towards `high` (FXR-004).
pub fn stepped_pick(low: f32, high: f32, draw: u32, steps: NonZeroU32) -> f32 {
    // Use exact integer conversions even when the grid is larger than f32's mantissa.
    let low = f64::from(low);
    (low + (f64::from(high) - low) * f64::from(draw) / f64::from(steps.get())) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_fxr_02_pcg_words_integer_mapping_and_pick() {
        let expected = [
            0xa15c02b7, 0x7b47f409, 0xba1d3330, 0x83d2f293, 0xbfa4784b, 0xcbed606e, 0xbfc6a3ad, 0x812fff6d,
            0xe61f305a, 0xf9384b90,
        ];
        let mut words = Pcg32::new(42, 54);
        assert_eq!(expected.map(|_: u32| words.next()), expected);

        let mut draws = Pcg32::new(42, 54);
        let steps = NonZeroU32::new(100).unwrap();
        let ints = expected.map(|_| draws.integer(steps.get()));
        assert_eq!(ints, [63, 48, 72, 51, 74, 79, 74, 50, 89, 97]);
        let picks = ints.map(|i| stepped_pick(-50.0, 50.0, i, steps));
        assert_eq!(picks, [13.0, -2.0, 22.0, 1.0, 24.0, 29.0, 24.0, 0.0, 39.0, 47.0]);
    }

    /// ENG-100: the streams are the table's, each user's distinct.
    #[test]
    fn eng_100_streams_are_the_tables() {
        let high = 2u64.pow(63);
        let table = [
            (streams::CLIENT, 0),
            (streams::AUDIO, high + 1),
            (streams::HUD, high + 2),
            (streams::STARS, high + 3),
            (streams::WEATHER, high + 4),
            (streams::BIRDS, high + 5),
            (streams::ENTITIES, high + 6),
            (streams::CLOAK, high + 7),
            (streams::SWAY, high + 8),
            (streams::FRONT, high + 9),
        ];
        for (stream, expected) in table {
            assert_eq!(stream, expected);
        }
        let mut words: Vec<_> = table
            .iter()
            .map(|&(stream, _)| Pcg32::new(5, stream).next())
            .collect();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), table.len(), "the streams give different words");
    }

    /// ENG-100, FXR-120: a configured `effects.seed` is used as it is and the clock is not read; 0 reads the clock
    /// exactly once.
    #[test]
    fn eng_100_seed_zero_takes_the_clock_once() {
        let mut reads = 0;
        assert_eq!(
            resolve_seed(17, || {
                reads += 1;
                99
            }),
            17
        );
        assert_eq!(reads, 0);
        assert_eq!(
            resolve_seed(0, || {
                reads += 1;
                99
            }),
            99
        );
        assert_eq!(reads, 1);
    }
}
