//! Service frame, cover, and roulette clocks.

use std::time::Duration;

use cs_profile::Profile;
use cs_world::effects::random::Pcg32;

use cs_ui::NodeId;

use super::rows::Animation;

#[derive(Debug, Clone, Copy)]
pub(super) struct Timings {
    frame: u64,
    cover: u64,
    steps: u8,
    roulette: u64,
}

impl Timings {
    pub fn new(profile: &Profile) -> Self {
        let period = |key, default| nanos(profile.float(key).unwrap_or(default)).max(1);
        Self {
            frame: period("iwn.service_frame", 0.1),
            cover: period("iwn.cover_step", 0.05),
            steps: profile.int("iwn.cover_steps").unwrap_or(9).clamp(1, 60) as u8,
            roulette: period("iwn.roulette_step", 0.05),
        }
    }
}

fn nanos(seconds: f64) -> u64 {
    Duration::try_from_secs_f64(seconds.max(0.0))
        .map_or(u64::MAX, |time| time.as_nanos().min(u128::from(u64::MAX)) as u64)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cover {
    #[default]
    Hidden,
    Closed,
    Frame(Animation, u8),
    Open(u8),
}

#[derive(Debug)]
pub(super) struct Playback {
    pub start: f64,
    pub animation: Animation,
    pub frames: Vec<u8>,
    /// IWN-089: the covers open over `iwn.cover_steps` after the frames; IWN-089A (Q-2414): a run has no such steps,
    /// so it, and the lock with it, ends with its last frame.
    pub opens: bool,
}

impl Playback {
    pub fn cover(&self, timings: Timings, now: f64) -> Cover {
        let elapsed = nanos(now - self.start);
        let frame = elapsed / timings.frame;
        if let Some(&index) = usize::try_from(frame)
            .ok()
            .and_then(|frame| self.frames.get(frame))
        {
            return Cover::Frame(self.animation, index);
        }
        let elapsed = elapsed.saturating_sub(timings.frame.saturating_mul(self.frames.len() as u64));
        let step = elapsed / timings.cover;
        if self.opens && step < u64::from(timings.steps) {
            Cover::Open(step as u8)
        } else {
            Cover::Hidden
        }
    }
}

#[derive(Debug)]
pub(super) struct Roulette {
    pub start: f64,
    pub step: Option<u64>,
    pub items: Vec<u32>,
    pub shown: Option<(NodeId, u32)>,
}

impl Roulette {
    /// Steps the spin, drawing from the HUD presentation stream (ENG-100).
    pub fn advance(&mut self, timings: Timings, now: f64, cells: &[NodeId], random: &mut Pcg32) {
        let step = nanos(now - self.start) / timings.roulette;
        if self.step == Some(step) || cells.is_empty() || self.items.is_empty() {
            return;
        }
        self.step = Some(step);
        self.shown = cells
            .get(random.integer(cells.len() as u32) as usize)
            .copied()
            .zip(
                self.items
                    .get(random.integer(self.items.len() as u32) as usize)
                    .copied(),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMINGS: Timings = Timings {
        frame: 100_000_000,
        cover: 50_000_000,
        steps: 9,
        roulette: 50_000_000,
    };

    fn at(playback: &Playback, seconds: f64) -> Cover {
        playback.cover(TIMINGS, playback.start + seconds)
    }

    // IWN-089A (Q-2414): a run shows its frames one at a time for one `iwn.service_frame` each, for a failure as for a
    // success, and ends with the last: no cover steps follow.
    #[test]
    fn iwn_089a_q2414_a_run_ends_with_its_last_frame() {
        for animation in [Animation::Success, Animation::Failure] {
            let run = Playback {
                start: 0.0,
                animation,
                frames: vec![0, 2, 3],
                opens: false,
            };
            assert_eq!(at(&run, 0.0), Cover::Frame(animation, 0));
            assert_eq!(at(&run, 0.09), Cover::Frame(animation, 0));
            assert_eq!(at(&run, 0.15), Cover::Frame(animation, 2));
            assert_eq!(at(&run, 0.25), Cover::Frame(animation, 3));
            assert_eq!(at(&run, 0.31), Cover::Hidden);
            assert_eq!(at(&run, 0.5), Cover::Hidden);
        }
        // IWN-089 unchanged: the covers open over their steps after the frames.
        let covers = Playback {
            start: 0.0,
            animation: Animation::Success,
            frames: vec![0],
            opens: true,
        };
        assert_eq!(at(&covers, 0.125), Cover::Open(0));
        assert_eq!(at(&covers, 0.525), Cover::Open(8));
        assert_eq!(at(&covers, 0.6), Cover::Hidden);
        let empty = Playback {
            start: 0.0,
            animation: Animation::Failure,
            frames: Vec::new(),
            opens: false,
        };
        assert_eq!(at(&empty, 0.0), Cover::Hidden);
    }
}
