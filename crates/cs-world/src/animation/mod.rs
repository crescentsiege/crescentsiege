//! Deterministic character animation and the per-frame animation pipeline (spec 23).

mod bindings;
mod controller;
mod frame;
mod pose;

use cs_formats::character::descriptor::{JointIssue, Layers};
use cs_formats::character::{
    Clip, ClipEvent, ClipTable, ClipsError, EventKind, Skeleton, Timeline, TimelineError,
};
use thiserror::Error;

pub use bindings::{
    Action, ActionBindings, ActionOutcome, ActionTarget, CharacterKind, SpeedLimits, layers_for_skeleton,
    layers_from_profile,
};
pub use controller::{Blend, Controller, StartOptions};
pub use cs_profile::engine::animation::{UpperClosing, register_profile};
pub use frame::{DrawFrame, DrawStages, Opacity, UpdateStages};
pub use pose::Pose;

/// A rejected animation asset, profile setting or request.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AnimationError {
    #[error(transparent)]
    Timeline(#[from] TimelineError),
    #[error(transparent)]
    Clips(#[from] ClipsError),
    #[error("animation clip index {0} is out of range")]
    ClipIndex(usize),
    #[error("animation clip {0:?} is missing")]
    ClipName(String),
    #[error("{0} must be finite and nonnegative")]
    Nonnegative(&'static str),
    #[error("opacity must be finite and between 0 and 1")]
    Opacity,
    #[error("profile/anim.toml: speed limits must be positive, finite and in ascending order")]
    SpeedLimits,
    #[error("profile/anim.toml: key `{key}` must be empty or an ascending pair of joint indices")]
    ProfileRange { key: &'static str },
    #[error("profile/anim.toml: key `bindings[{index}]`: {reason}")]
    ProfileBinding { index: usize, reason: &'static str },
    #[error("profile/anim.toml: key `fallback_action` must be a single action token")]
    FallbackAction,
    #[error("{0}")]
    LayerJoint(JointIssue),
    #[error("animation {layer} range is reversed ({first}..={last})")]
    ReversedLayer {
        layer: &'static str,
        first: usize,
        last: usize,
    },
    #[error("animation lower and upper ranges overlap")]
    OverlappingLayers,
    #[error("an upper-body clip requires an upper joint range")]
    MissingUpperRange,
}

/// How to update the animation for a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Playback {
    Step {
        seconds: f32,
        speed: f32,
    },
    /// Use this timeline frame for the whole body on the current tick when the table has clips.
    PoseAt(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerId {
    Main,
    Upper,
}

/// One event from the active clip, queued in clip-table order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationEvent {
    pub controller: ControllerId,
    pub clip: usize,
    pub event: ClipEvent,
}

/// Data for trail sampling when the main frame is inside the active clip's window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailWindow {
    pub clip: usize,
    pub clip_start: f32,
    pub frame: f32,
    pub start: f32,
    pub end: f32,
}

/// Per-character playback state. Validated animation assets can be shared across characters.
#[derive(Debug)]
pub struct Animation<'a> {
    skeleton: &'a Skeleton,
    timeline: &'a Timeline,
    clips: &'a ClipTable,
    layers: pose::LayerRanges,
    speed: SpeedLimits,
    main: Controller,
    upper: Option<Controller>,
    /// SKC-051, ANI-004 (Q-2390): what the main clip's rate is multiplied by; 1 when a clip starts on it.
    main_rate: f32,
    /// As `main_rate`, for the upper-body clip.
    upper_rate: f32,
    closing: UpperClosing,
    explicit_frame: Option<f32>,
    pose: Pose,
    events: Vec<AnimationEvent>,
}

impl<'a> Animation<'a> {
    /// Start on the initial clip immediately, with missing channels initialized to the rest pose.
    /// An empty table leaves the main controller idle and the skeleton in its rest pose.
    pub fn new(
        skeleton: &'a Skeleton,
        timeline: &'a Timeline,
        clips: &'a ClipTable,
        initial_clip: usize,
        layers: &Layers,
        speed: SpeedLimits,
    ) -> Result<Self, AnimationError> {
        timeline.check_skeleton(skeleton)?;
        let layers = pose::LayerRanges::resolve(layers, skeleton)?;
        let options = StartOptions {
            blend_time: Some(0.0),
            ..Default::default()
        };
        let main = if clips.clips().is_empty() {
            Controller::IDLE
        } else {
            let clip = clips
                .get(initial_clip)
                .ok_or(AnimationError::ClipIndex(initial_clip))?;
            Controller::new(initial_clip, clip, clip.start, options)
        };
        Ok(Self {
            skeleton,
            timeline,
            clips,
            layers,
            speed,
            main,
            upper: None,
            main_rate: 1.0,
            upper_rate: 1.0,
            closing: UpperClosing::default(),
            explicit_frame: None,
            pose: Pose::new(skeleton),
            events: Vec::new(),
        })
    }

    pub fn main(&self) -> &Controller {
        &self.main
    }

    pub fn upper(&self) -> Option<&Controller> {
        self.upper.as_ref()
    }

    /// SKC-051, ANI-004 (Q-2390): multiplies the rate of the clip playing on `controller` by `scale`, as a skill action
    /// stretched to its cast time is. Only the frame's advance is scaled: the clip's opening blend, during which its
    /// frame stands still, and a hold at its end keep their own times. Starting a clip on that controller, or its
    /// upper-body clip ending, sets the scale back to 1.
    pub fn set_rate_scale(&mut self, controller: ControllerId, scale: f32) -> Result<(), AnimationError> {
        nonnegative(scale, "rate scale")?;
        match controller {
            ControllerId::Main => self.main_rate = scale,
            ControllerId::Upper => self.upper_rate = scale,
        }
        Ok(())
    }

    /// The scale [`Self::set_rate_scale`] set on `controller`.
    pub fn rate_scale(&self, controller: ControllerId) -> f32 {
        match controller {
            ControllerId::Main => self.main_rate,
            ControllerId::Upper => self.upper_rate,
        }
    }

    /// ANI-022 (Q-2293): how an upper-body clip's closing looks (`anim.upper_closing`); `blend` until set.
    pub fn upper_closing(&self) -> UpperClosing {
        self.closing
    }

    pub fn set_upper_closing(&mut self, closing: UpperClosing) {
        self.closing = closing;
    }

    /// Returns whether the request started a new clip.
    pub fn start_main(&mut self, index: usize, options: StartOptions) -> Result<bool, AnimationError> {
        let clip = self.clip(index)?;
        if !options.force && self.main.clip == index {
            // Q-2390: a stretch belongs to the clip start that set it; the clip going on unstretched plays at its rate.
            self.main_rate = 1.0;
            return Ok(false);
        }
        nonnegative(options.hold_time, "hold time")?;
        if let Some(time) = options.blend_time {
            nonnegative(time, "blend time")?;
        }
        let source_frame = self.explicit_frame.unwrap_or(self.main.frame);
        self.main = Controller::new(index, clip, source_frame, options);
        self.upper = None;
        self.main_rate = 1.0;
        self.upper_rate = 1.0;
        self.explicit_frame = None;
        Ok(true)
    }

    /// Locomotion replaces the main clip while the upper-body action continues (INP-070).
    pub fn start_locomotion(&mut self, index: usize, once_and_hold: bool) -> Result<(), AnimationError> {
        let (upper, upper_rate) = (self.upper, self.upper_rate);
        self.start_main(
            index,
            StartOptions {
                force: true,
                once_and_hold,
                ..StartOptions::default()
            },
        )?;
        self.upper = upper;
        self.upper_rate = upper_rate;
        Ok(())
    }

    /// Change the base clip without interrupting an upper-body action.
    pub fn start_base(&mut self, index: usize, options: StartOptions) -> Result<(), AnimationError> {
        let (upper, upper_rate) = (self.upper, self.upper_rate);
        self.start_main(index, options)?;
        self.upper = upper;
        self.upper_rate = upper_rate;
        Ok(())
    }

    pub fn clear_upper(&mut self) {
        self.upper = None;
        self.upper_rate = 1.0;
    }

    /// Q-2029 (REF-033): replaces the main controller's playback state, as a capture replay's idle pose pin and its
    /// pose fit set it; the upper controller is kept. Its clip must be in the table (or [`Controller::NO_CLIP`]) and
    /// its frame finite and nonnegative.
    pub fn set_main(&mut self, main: Controller) -> Result<(), AnimationError> {
        if main.clip != Controller::NO_CLIP {
            self.clip(main.clip)?;
        }
        nonnegative(main.frame, "main frame")?;
        self.main = main;
        self.main_rate = 1.0;
        self.explicit_frame = None;
        Ok(())
    }

    pub fn advance_layers(
        &mut self,
        seconds: f32,
        speed: f32,
        upper_speed: f32,
    ) -> Result<(), AnimationError> {
        self.advance_with_upper(
            Playback::Step { seconds, speed },
            Some(self.speed.time_step(seconds, upper_speed)?),
        )
    }

    pub fn hold_last_frame(&mut self) -> Result<(), AnimationError> {
        if self.main.clip == Controller::NO_CLIP {
            return Ok(());
        }
        let clip = self.clip(self.main.clip)?;
        self.main.hold_last_frame(clip);
        self.explicit_frame = None;
        Ok(())
    }

    pub fn start_upper(&mut self, index: usize, hold_time: f32) -> Result<(), AnimationError> {
        self.start_upper_with_blend(index, hold_time, None)
    }

    /// ANI-020, ANI-023 (Q-2293): the clip blends in from the main controller's current frame, also when it replaces
    /// another upper-body clip, whose pose it does not blend from.
    pub fn start_upper_with_blend(
        &mut self,
        index: usize,
        hold_time: f32,
        blend_time: Option<f32>,
    ) -> Result<(), AnimationError> {
        let clip = self.clip(index)?;
        nonnegative(hold_time, "hold time")?;
        if self.layers.upper.is_none() {
            return Err(AnimationError::MissingUpperRange);
        }
        if let Some(time) = blend_time {
            nonnegative(time, "blend time")?;
        }
        let options = StartOptions {
            blend_time,
            hold_time,
            ..Default::default()
        };
        self.upper = Some(Controller::new(index, clip, self.main.frame, options));
        self.upper_rate = 1.0;
        Ok(())
    }

    /// Resolve a game action through the profile and play it on the requested controller.
    pub fn play_action(
        &mut self,
        bindings: &mut ActionBindings,
        action: Action<'_>,
        target: ActionTarget,
    ) -> Result<ActionOutcome, AnimationError> {
        let index = bindings.lookup(self.clips, action, matches!(target, ActionTarget::Upper { .. }))?;
        let started = match (index, target) {
            (Some(index), ActionTarget::Main(options)) => self.start_main(index, options)?,
            (Some(index), ActionTarget::Upper { hold_time }) => {
                self.start_upper(index, hold_time)?;
                true
            }
            (None, _) => false,
        };
        Ok(ActionOutcome {
            started,
            report_unknown: bindings.report_unknown(action.name),
        })
    }

    /// Remember previous frames, advance playback and fill this update's event queue.
    pub fn advance(&mut self, playback: Playback) -> Result<(), AnimationError> {
        self.advance_with_upper(playback, None)
    }

    fn advance_with_upper(
        &mut self,
        playback: Playback,
        upper_dt: Option<f64>,
    ) -> Result<(), AnimationError> {
        let clips = self.clips;
        let dt = match playback {
            Playback::Step { seconds, speed } => Some(self.speed.time_step(seconds, speed)?),
            Playback::PoseAt(frame) => {
                nonnegative(frame, "explicit frame")?;
                None
            }
        };
        self.events.clear();
        if self.main.clip == Controller::NO_CLIP {
            return Ok(());
        }
        self.main.previous_frame = self.main.frame;
        if let Some(upper) = &mut self.upper {
            upper.previous_frame = upper.frame;
        }
        let Some(dt) = dt else {
            if let Playback::PoseAt(frame) = playback {
                self.explicit_frame = Some(frame);
            }
            return Ok(());
        };

        self.explicit_frame = None;
        if let Some(clip) = clips.get(self.main.clip) {
            self.main.advance_main(clip, dt, f64::from(self.main_rate));
        }
        let (id, controller) = if let Some(upper) = &mut self.upper
            && let Some(clip) = clips.get(upper.clip)
        {
            let finished = upper.advance_upper(clip, upper_dt.unwrap_or(dt), f64::from(self.upper_rate));
            let controller = *upper;
            if finished {
                self.upper = None;
                self.upper_rate = 1.0;
            }
            (ControllerId::Upper, controller)
        } else {
            (ControllerId::Main, self.main)
        };
        if let Some(clip) = clips.get(controller.clip) {
            let index = controller.clip;
            self.events.extend(
                clip.fired_events(controller.previous_frame, controller.frame)
                    .copied()
                    .map(|event| AnimationEvent {
                        controller: id,
                        clip: index,
                        event,
                    }),
            );
        }
        Ok(())
    }

    /// Events for the latest update, available even when the character was culled.
    pub fn events(&self) -> &[AnimationEvent] {
        &self.events
    }

    /// Consume the current update's event queue.
    pub fn drain_events(&mut self) -> impl Iterator<Item = AnimationEvent> + '_ {
        self.events.drain(..)
    }

    /// Returns the active clip's trail window when the main frame lies inside it (ANI-030).
    pub fn trail_window(&self) -> Option<TrailWindow> {
        let (_, controller) = self.active();
        let clip = self.clips.get(controller.clip)?;
        let marker = |kind| {
            clip.events
                .iter()
                .find(|event| event.kind == kind && clip.contains(event.frame))
                .map(|event| event.frame)
        };
        let (start, end) = (marker(EventKind::TrailStart)?, marker(EventKind::TrailEnd)?);
        let frame = self.main.frame;
        (start..=end).contains(&frame).then_some(TrailWindow {
            clip: controller.clip,
            clip_start: clip.start,
            frame,
            start,
            end,
        })
    }

    /// Sample the current poses and build character-space joint and skinning matrices.
    pub fn pose(&mut self) -> &Pose {
        if self.main.clip != Controller::NO_CLIP {
            self.pose.update(
                self.skeleton,
                self.timeline,
                &self.layers,
                &self.main,
                self.upper.as_ref().map(|upper| (upper, self.closing)),
                self.explicit_frame,
            );
        }
        &self.pose
    }

    fn active(&self) -> (ControllerId, Controller) {
        self.upper.map_or((ControllerId::Main, self.main), |upper| {
            (ControllerId::Upper, upper)
        })
    }

    fn clip(&self, index: usize) -> Result<&'a Clip, AnimationError> {
        self.clips.get(index).ok_or(AnimationError::ClipIndex(index))
    }
}

fn nonnegative(value: f32, field: &'static str) -> Result<(), AnimationError> {
    if !value.is_finite() || value < 0.0 {
        return Err(AnimationError::Nonnegative(field));
    }
    Ok(())
}
