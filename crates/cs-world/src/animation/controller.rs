//! Clip clocks and transitions (ANI-001 to ANI-005, ANI-020, ANI-022).

use cs_formats::character::{Clip, LoopMode};

/// Options for starting a main clip.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StartOptions {
    /// Restart even if this is the main controller's current clip.
    pub force: bool,
    /// Seconds to blend in. `None` uses the clip's setting.
    pub blend_time: Option<f32>,
    /// Stay at the end after the clip has played once.
    pub once_and_hold: bool,
    /// Seconds to hold the end before applying the loop mode.
    pub hold_time: f32,
}

/// Progress of a blend from a frozen timeline frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blend {
    pub source_frame: f32,
    pub time: f32,
    pub elapsed: f32,
}

impl Blend {
    /// Weight of the destination pose.
    pub fn weight(self) -> f32 {
        self.elapsed / self.time
    }

    fn new(source_frame: f32, time: f32) -> Option<Self> {
        (time > 0.0).then_some(Self {
            source_frame,
            time,
            elapsed: 0.0,
        })
    }
}

/// Read-only playback state exposed by the animation runtime.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Controller {
    /// The active clip index, or [`Self::NO_CLIP`] when the table is empty.
    pub clip: usize,
    pub frame: f32,
    pub previous_frame: f32,
    pub loop_count: u64,
    pub once_and_hold: bool,
    pub hold_time: f32,
    pub blend: Option<Blend>,
    pub pausing: bool,
}

impl Controller {
    /// The clip index for an idle controller.
    pub const NO_CLIP: usize = usize::MAX;

    pub(super) const IDLE: Self = Self {
        clip: Self::NO_CLIP,
        frame: 0.0,
        previous_frame: 0.0,
        loop_count: 0,
        once_and_hold: false,
        hold_time: 0.0,
        blend: None,
        pausing: false,
    };

    pub(super) fn new(index: usize, clip: &Clip, source_frame: f32, options: StartOptions) -> Self {
        Self {
            clip: index,
            frame: clip.start,
            previous_frame: clip.end,
            loop_count: 0,
            once_and_hold: options.once_and_hold,
            hold_time: options.hold_time,
            blend: Blend::new(source_frame, options.blend_time.unwrap_or(clip.blend_time)),
            pausing: false,
        }
    }

    /// Whether the clip has ended (ANI-005).
    pub fn has_ended(&self) -> bool {
        self.loop_count > 0
    }

    /// Whether the frame went backwards while the loop counter was positive (ANI-031).
    pub fn looped_again(&self) -> bool {
        self.has_ended() && self.frame < self.previous_frame
    }

    pub(super) fn hold_last_frame(&mut self, clip: &Clip) {
        self.frame = clip.end;
        self.blend = None;
        self.hold_time = 1_000.0;
        self.once_and_hold = true;
        self.pausing = false;
    }

    /// ANI-004 for the main controller. `rate_scale` multiplies the clip's rate (SKC-051, Q-2390): the frame advances by
    /// rate × `rate_scale` × dt, while a blend and a hold at the end count dt itself.
    pub(super) fn advance_main(&mut self, clip: &Clip, dt: f64, rate_scale: f64) {
        if clip.loop_mode == LoopMode::PauseBlend && self.has_ended() && self.pausing && self.blend.is_none()
        {
            self.blend = Blend::new(clip.end, clip.blend_time);
            self.frame = clip.start;
            self.loop_count = 0;
            self.pausing = self.blend.is_some();
        }

        if self.advance_blend(dt) || !self.advance_frame(clip, dt, rate_scale) {
            return;
        }
        if self.hold_time > 0.0 {
            self.frame = clip.end;
            if self.count_down_hold(dt) {
                self.count_loop();
            }
            return;
        }

        self.count_loop();
        match clip.loop_mode {
            _ if self.once_and_hold => self.frame = clip.end,
            LoopMode::PauseBlend => {
                self.frame = clip.end;
                self.pausing = true;
            }
            LoopMode::Wrap if clip.end > clip.start => {
                self.frame = (self.frame - (clip.end - clip.start)).max(clip.start);
            }
            LoopMode::Wrap => self.frame = clip.start,
        }
    }

    /// Returns true when control should return to the main clip. `rate_scale` as for [`Self::advance_main`].
    pub(super) fn advance_upper(&mut self, clip: &Clip, dt: f64, rate_scale: f64) -> bool {
        if self.advance_blend(dt) {
            return self.has_ended() && self.blend.is_none();
        }
        if !self.advance_frame(clip, dt, rate_scale) {
            return false;
        }
        self.frame = clip.end;
        if self.hold_time > 0.0 && !self.count_down_hold(dt) {
            return false;
        }
        self.count_loop();
        self.blend = Blend::new(clip.end, clip.blend_time);
        self.blend.is_none()
    }

    /// A tick that begins with a blend never advances the clip clock.
    fn advance_blend(&mut self, dt: f64) -> bool {
        let Some(blend) = &mut self.blend else {
            return false;
        };
        let elapsed = (f64::from(blend.elapsed) + dt) as f32;
        if elapsed > blend.time {
            self.blend = None;
            self.pausing = false;
        } else {
            blend.elapsed = elapsed;
        }
        true
    }

    fn advance_frame(&mut self, clip: &Clip, dt: f64, rate_scale: f64) -> bool {
        let frame = f64::from(self.frame) + f64::from(clip.rate) * rate_scale * dt;
        self.frame = frame.clamp(f64::from(clip.start), f64::from(f32::MAX)) as f32;
        self.frame > clip.end
    }

    fn count_down_hold(&mut self, dt: f64) -> bool {
        let remaining = (f64::from(self.hold_time) - dt) as f32;
        self.hold_time = remaining.max(0.0);
        remaining < 0.0
    }

    fn count_loop(&mut self) {
        self.loop_count = self.loop_count.saturating_add(1);
    }
}
