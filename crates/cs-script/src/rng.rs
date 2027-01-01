//! The engine's random source for rules (ARCH-053): seedable and deterministic, never OS randomness.
//!
//! The generator is xoshiro256** (Blackman and Vigna, public domain), its state filled from the seed with
//! SplitMix64. Ranges use Lemire's multiply-and-reject method, so every value in a range is equally likely
//! and the sequence for a seed is the same on every platform.
//!
//! In a rule, the `rng` input has these methods (WLD-110 names `rand` and `real` as the contract; Q-2075):
//!
//! - `rng:rand(a, b)`: an integer drawn uniformly from `a` to `b` inclusive, the ends swapped when `a > b`
//!   (both integers within ±2^53);
//! - `rng:real()`: a real in `[0, 1)`;
//! - `rng:int(min, max)`: an integer in `min..=max` (both integers within ±2^53, `min <= max`);
//! - `rng:chance(p)`: `true` with probability `p` (clamped to `[0, 1]`).

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

/// A handle to a seeded generator. Clones share the generator, so a rule drawing from the `rng` input
/// advances the caller's sequence.
#[derive(Clone)]
pub struct Rng(Arc<Mutex<Xoshiro256>>);

#[derive(Clone)]
struct Xoshiro256 {
    s: [u64; 4],
    /// The seed the state was filled from and the draws taken since: what [`RNG_TRACE`] names a draw by.
    seed: u64,
    draws: u64,
}

/// The `tracing` target of the line each draw logs at trace level: the generator's seed, the draw's index and the
/// drawn bits. A diagnostic for comparing two runs that should repeat (a capture replay's server, #255); off unless a
/// log filter enables the target, and then one line per draw.
pub const RNG_TRACE: &str = "cs_script::rng_trace";

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Xoshiro256 {
    fn seeded(seed: u64) -> Self {
        let mut sm = seed;
        let s = [
            splitmix64(&mut sm),
            splitmix64(&mut sm),
            splitmix64(&mut sm),
            splitmix64(&mut sm),
        ];
        Xoshiro256 { s, seed, draws: 0 }
    }

    fn next(&mut self) -> u64 {
        let [s0, s1, s2, s3] = &mut self.s;
        let result = s1.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = *s1 << 17;
        *s2 ^= *s0;
        *s3 ^= *s1;
        *s1 ^= *s2;
        *s0 ^= *s3;
        *s2 ^= t;
        *s3 = s3.rotate_left(45);
        self.draws = self.draws.wrapping_add(1);
        tracing::trace!(target: RNG_TRACE, seed = self.seed, draw = self.draws, value = result);
        result
    }
}

impl Rng {
    /// A generator whose sequence is fixed by `seed`.
    #[must_use]
    pub fn seeded(seed: u64) -> Self {
        Rng(Arc::new(Mutex::new(Xoshiro256::seeded(seed))))
    }

    fn with<R>(&self, f: impl FnOnce(&mut Xoshiro256) -> R) -> R {
        let mut g = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut g)
    }

    /// The next 64 random bits.
    #[must_use]
    pub fn next_u64(&self) -> u64 {
        self.with(Xoshiro256::next)
    }

    /// A uniformly distributed integer in `min..=max`, or `None` if `min > max`.
    #[must_use]
    pub fn int_in(&self, min: i64, max: i64) -> Option<i64> {
        if min > max {
            return None;
        }
        // The span is at most 2^64; it fits u64 except for the whole i64 range.
        let span = i128::from(max) - i128::from(min) + 1;
        let Ok(span) = u64::try_from(span) else {
            return Some(self.next_u64().cast_signed());
        };
        self.with(|g| {
            loop {
                let m = u128::from(g.next()) * u128::from(span);
                #[allow(clippy::cast_possible_truncation)] // The low 64 bits, on purpose.
                let low = m as u64;
                if low < span && low < span.wrapping_neg() % span {
                    continue;
                }
                #[allow(clippy::cast_possible_truncation)] // m >> 64 < span <= 2^64.
                let offset = (m >> 64) as u64;
                // min + offset <= max, so it fits i64.
                return Some(i64::try_from(i128::from(min) + i128::from(offset)).unwrap_or(max));
            }
        })
    }

    /// A uniformly distributed integer from `a` to `b` inclusive, the ends swapped when `a > b` (WLD-110,
    /// Q-2075). It draws exactly as [`Rng::int_in`] over the ordered range.
    #[must_use]
    pub fn rand(&self, a: i64, b: i64) -> i64 {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        self.int_in(lo, hi).unwrap_or(lo)
    }

    /// A uniformly distributed real in `[0, 1)` with 53 random bits.
    #[must_use]
    pub fn real(&self) -> f64 {
        #[allow(clippy::cast_precision_loss)] // 53 bits are exact in f64.
        let v = (self.next_u64() >> 11) as f64;
        v * (1.0 / (1u64 << 53) as f64)
    }

    /// `true` with probability `p` (clamped to `[0, 1]`; NaN counts as 0).
    #[must_use]
    pub fn chance(&self, p: f64) -> bool {
        if p.is_nan() || p <= 0.0 {
            return false;
        }
        if p >= 1.0 {
            return true;
        }
        self.real() < p
    }

    /// Whether two handles share one generator.
    #[must_use]
    pub fn same_source(&self, other: &Rng) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// A digest of the generator's state, without drawing: two generators with equal digests give the same next
    /// draws (barring a collision). A diagnostic for comparing two runs that should repeat (#255).
    #[must_use]
    pub fn digest(&self) -> u64 {
        self.with(|g| {
            let [s0, s1, s2, s3] = g.s;
            [s1, s2, s3].into_iter().fold(s0, |mix, word| {
                let mut state = mix ^ word;
                splitmix64(&mut state)
            })
        })
    }

    /// How many 64-bit draws the generator has given since it was seeded, over all its handles.
    #[must_use]
    pub fn draws(&self) -> u64 {
        self.with(|g| g.draws)
    }
}

impl fmt::Debug for Rng {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Rng")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        let a = Rng::seeded(42);
        let b = Rng::seeded(42);
        let xa: Vec<u64> = (0..16).map(|_| a.next_u64()).collect();
        let xb: Vec<u64> = (0..16).map(|_| b.next_u64()).collect();
        assert_eq!(xa, xb);
        assert_ne!(
            xa,
            (0..16).map(|_| Rng::seeded(43).next_u64()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn known_first_values() {
        // Pins the algorithm: a change here changes every seeded rule result.
        let r = Rng::seeded(0);
        assert_eq!(r.next_u64(), 0x99EC_5F36_CB75_F2B4);
    }

    #[test]
    fn ranges_hold() {
        let r = Rng::seeded(7);
        for _ in 0..10_000 {
            let v = r.int_in(-3, 5).unwrap();
            assert!((-3..=5).contains(&v));
            let x = r.real();
            assert!((0.0..1.0).contains(&x));
        }
        assert_eq!(r.int_in(4, 4), Some(4));
        assert_eq!(r.int_in(5, 4), None);
        let _ = r.int_in(i64::MIN, i64::MAX).unwrap();
        assert!(!r.chance(0.0));
        assert!(r.chance(1.0));
        assert!(!r.chance(f64::NAN));
    }

    #[test]
    fn wld_110_q2075_rand_is_inclusive_and_swaps_reversed_ends() {
        let r = Rng::seeded(11);
        let mut seen = [false; 4];
        for _ in 0..2_000 {
            let v = r.rand(-1, 2);
            assert!((-1..=2).contains(&v));
            seen[usize::try_from(v + 1).unwrap()] = true;
        }
        assert!(
            seen.iter().all(|&s| s),
            "both ends and the middle appear: {seen:?}"
        );
        let mut seen = [false; 4];
        for _ in 0..2_000 {
            let v = r.rand(2, -1);
            assert!((-1..=2).contains(&v), "reversed ends draw from the swapped range");
            seen[usize::try_from(v + 1).unwrap()] = true;
        }
        assert!(seen.iter().all(|&s| s), "{seen:?}");
        assert_eq!(r.rand(7, 7), 7);
        assert_eq!(r.rand(-3, -3), -3);
        let _ = r.rand(i64::MAX, i64::MIN);
    }

    #[test]
    fn wld_110_q2075_rand_draws_as_int_over_the_ordered_range() {
        let (a, b, c) = (Rng::seeded(5), Rng::seeded(5), Rng::seeded(5));
        for _ in 0..64 {
            let x = a.int_in(-4, 9).unwrap();
            assert_eq!(b.rand(-4, 9), x);
            assert_eq!(c.rand(9, -4), x);
        }
    }

    #[test]
    fn int_sequence_for_a_seed_is_unchanged() {
        // Pins `int`'s draws (Q-2075 leaves it as it was): the first values for seed 3 over 1..=100.
        let r = Rng::seeded(3);
        let got: Vec<i64> = (0..8).map(|_| r.int_in(1, 100).unwrap()).collect();
        assert_eq!(got, [70, 65, 22, 54, 43, 40, 22, 72]);
    }

    /// #255: the digest follows the state alone: equal for one seed's generators until one draws, equal again once
    /// both have drawn the same, shared by clones, and unchanged by reading it; `draws` counts every 64-bit draw.
    #[test]
    fn digest_and_draws_follow_the_state_without_drawing() {
        let (a, b) = (Rng::seeded(9), Rng::seeded(9));
        assert_eq!(a.digest(), b.digest());
        assert_eq!(a.digest(), a.digest(), "reading the digest draws nothing");
        assert_ne!(a.digest(), Rng::seeded(10).digest());
        let first = a.next_u64();
        assert_ne!(a.digest(), b.digest(), "one draw apart");
        assert_eq!((a.draws(), b.draws()), (1, 0));
        assert_eq!(b.next_u64(), first, "the digest left b's sequence as it was");
        assert_eq!(a.digest(), b.digest());
        let shared = a.clone();
        let _ = shared.int_in(1, 6);
        assert_eq!(shared.digest(), a.digest());
        assert!(a.draws() >= 2);
        assert_eq!(shared.draws(), a.draws());
    }

    #[test]
    fn every_value_appears() {
        let r = Rng::seeded(1);
        let mut seen = [0u32; 6];
        for _ in 0..6_000 {
            let i = usize::try_from(r.int_in(0, 5).unwrap()).unwrap();
            seen[i] += 1;
        }
        assert!(seen.iter().all(|&n| n > 800), "{seen:?}");
    }
}
