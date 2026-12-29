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
    /// IWN-089A (Q-2547): with a fade, the full cover alone for one `iwn.service_frame` after the last frame.
    Alone,
    /// IWN-089A (Q-2544, Q-2547): a run's cover clearing after that, at this step of its `fade`.
    Clearing(u8),
}

/// IWN-089A (Q-2544): the opacity of a run's cover, `step` of `of`; full is `of` of `of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Alpha {
    pub step: u8,
    pub of: u8,
}

impl Alpha {
    pub const FULL: Self = Self { step: 1, of: 1 };

    /// Scales a packed ARGB colour's alpha.
    pub fn apply(self, colour: u32) -> u32 {
        let [alpha, red, green, blue] = colour.to_be_bytes();
        let alpha = u32::from(alpha) * u32::from(self.step) / u32::from(self.of.max(1));
        u32::from_be_bytes([u8::try_from(alpha).unwrap_or(u8::MAX), red, green, blue])
    }
}

#[derive(Debug)]
pub(super) struct Playback {
    /// When the run's clock starts: the reply's arrival, or with a run's fade the sending (IWN-089A, Q-2547).
    pub start: f64,
    pub animation: Animation,
    pub frames: Vec<u8>,
    /// IWN-089: the covers open over `iwn.cover_steps` after the frames; IWN-089A (Q-2414): a run has no such steps,
    /// so it, and the lock with it, ends with its last frame, or with its cover's fade after it.
    pub opens: bool,
    /// IWN-089A (Q-2544): a run's `fade` (0 for IWN-089's covers and for a run without one).
    pub fade: u8,
    /// When the reply with an animation arrived; none while a fading run waits for it.
    pub reply: Option<f64>,
}

impl Playback {
    pub fn cover(&self, timings: Timings, now: f64) -> Cover {
        let elapsed = nanos(now - self.start);
        if self.fade > 0 {
            return self.fading(timings, elapsed);
        }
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

    /// IWN-089A (Q-2547): a run with a fade of N, its clock started on sending. The first frame shows at once and
    /// stands N + 1 frame times, or until the reply when that comes later, the second showing with it; the others
    /// follow one every frame time. After the last the full cover stands alone for one frame time, then clears over N
    /// steps, the last of them clear, and the run is over one frame time after it.
    fn fading(&self, timings: Timings, elapsed: u64) -> Cover {
        let Some(&first) = self.frames.first() else {
            return Cover::Hidden;
        };
        let fade = u64::from(self.fade);
        let Some(reply) = self.reply else {
            return Cover::Frame(self.animation, first);
        };
        let second = timings
            .frame
            .saturating_mul(fade + 1)
            .max(nanos(reply - self.start));
        let Some(after) = elapsed.checked_sub(second) else {
            return Cover::Frame(self.animation, first);
        };
        let index = (after / timings.frame).saturating_add(1);
        if let Some(&frame) = usize::try_from(index)
            .ok()
            .and_then(|index| self.frames.get(index))
        {
            return Cover::Frame(self.animation, frame);
        }
        match index.saturating_sub(self.frames.len() as u64) {
            0 => Cover::Alone,
            past if past <= fade => Cover::Clearing((past - 1) as u8),
            _ => Cover::Hidden,
        }
    }

    /// IWN-089A (Q-2547): the run's cover's opacity: clear on sending, 1/N fuller after each of the next N frame times,
    /// full through the frames and alone after them, then 1/N clearer each step back to clear. Full without a fade.
    pub fn alpha(&self, timings: Timings, now: f64) -> Alpha {
        let of = self.fade;
        if of == 0 {
            return Alpha::FULL;
        }
        let step = match self.cover(timings, now) {
            Cover::Clearing(step) => of.saturating_sub(step.saturating_add(1)),
            Cover::Hidden => 0,
            _ => {
                let slot = nanos(now - self.start) / timings.frame;
                u8::try_from(slot.min(u64::from(of))).unwrap_or(of)
            }
        };
        Alpha { step, of }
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
                fade: 0,
                reply: Some(0.0),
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
            fade: 0,
            reply: Some(0.0),
        };
        assert_eq!(at(&covers, 0.125), Cover::Open(0));
        assert_eq!(at(&covers, 0.525), Cover::Open(8));
        assert_eq!(at(&covers, 0.6), Cover::Hidden);
        let empty = Playback {
            start: 0.0,
            animation: Animation::Failure,
            frames: Vec::new(),
            opens: false,
            fade: 0,
            reply: Some(0.0),
        };
        assert_eq!(at(&empty, 0.0), Cover::Hidden);
    }

    // IWN-089A (Q-2547): with a fade of 5 and 31 frames, the clock started on sending and the reply in before 0.6 s:
    // frame 1 at 0.0 with the cover clear, the cover 1/5 fuller at each of 0.1 to 0.5, frame 2 at 0.6, frame 31 at
    // 3.5, the cover alone at 3.6, 4/5 at 3.7 down to clear at 4.1, and over at 4.2. Waiting, the first frame stays;
    // a late reply brings the second with it.
    #[test]
    fn iwn_089a_q2547_a_fade_starts_on_sending_and_holds_the_first_frame() {
        let run = |reply: Option<f64>| Playback {
            start: 0.0,
            animation: Animation::Success,
            frames: (0..31).collect(),
            opens: false,
            fade: 5,
            reply,
        };
        let early = run(Some(0.25));
        let state = |playback: &Playback, slot: u32| {
            let seconds = f64::from(slot) * 0.1 + 0.05;
            let alpha = playback.alpha(TIMINGS, seconds);
            (at(playback, seconds), alpha.step, alpha.of)
        };
        for slot in 0..=5 {
            let step = u8::try_from(slot).unwrap();
            assert_eq!(
                state(&early, slot),
                (Cover::Frame(Animation::Success, 0), step, 5),
                "slot {slot}"
            );
        }
        for slot in 6..=35 {
            let frame = u8::try_from(slot - 5).unwrap();
            assert_eq!(
                state(&early, slot),
                (Cover::Frame(Animation::Success, frame), 5, 5),
                "slot {slot}"
            );
        }
        assert_eq!(state(&early, 36), (Cover::Alone, 5, 5));
        for slot in 37..=41 {
            let step = u8::try_from(slot - 37).unwrap();
            assert_eq!(
                state(&early, slot),
                (Cover::Clearing(step), 4 - step, 5),
                "slot {slot}"
            );
        }
        assert_eq!(at(&early, 4.25), Cover::Hidden);

        let waiting = run(None);
        for slot in [0, 5, 6, 20, 60] {
            assert_eq!(
                state(&waiting, slot).0,
                Cover::Frame(Animation::Success, 0),
                "slot {slot}"
            );
        }
        assert_eq!(state(&waiting, 60).1, 5);
        let late = run(Some(0.83));
        assert_eq!(at(&late, 0.82), Cover::Frame(Animation::Success, 0));
        assert_eq!(at(&late, 0.83), Cover::Frame(Animation::Success, 1));
        assert_eq!(at(&late, 0.92), Cover::Frame(Animation::Success, 1));
        assert_eq!(at(&late, 0.94), Cover::Frame(Animation::Success, 2));

        let plain = Playback {
            fade: 0,
            ..run(Some(0.0))
        };
        assert_eq!(at(&plain, 0.05), Cover::Frame(Animation::Success, 0));
        assert_eq!(at(&plain, 3.05), Cover::Frame(Animation::Success, 30));
        assert_eq!(at(&plain, 3.15), Cover::Hidden);
        assert_eq!(plain.alpha(TIMINGS, 0.05), Alpha::FULL);
    }
}
