//! Drive the ordinary front-end frame loop on the capture clock.

use std::{collections::BTreeMap, ops::RangeInclusive, time::Duration};

use cs_engine::{
    assets::{PrerequisiteMissing, Result},
    capture::{
        front::{Event, Front, State},
        model::{self, Capture, FilePattern, Kind, Rect},
    },
    clock::{FrameClock, FrameTime},
    frame::{FrameHost, FrameLoop, FrameStep},
};
use cs_platform::input::{ButtonState, InputEvent};

use crate::front::{FrontRuntime, Screen};

use super::replay::{self, Entry, Named};

pub(super) struct Sample {
    pub file: String,
    pub mask: Vec<Rect>,
    pub state: Option<State>,
    pub event: Event,
    pub offset: f64,
    pub within: f64,
    pub skip_reason: Option<String>,
}

pub(super) const CURRENT_MILESTONE: model::Milestone = model::Milestone(12);

/// The furthest milestone the plain front-end runner can stand in for. It has no server and only a stub world, so a
/// capture or frame of a later milestone needs a live world session (a REF-020A `start.toml` and `steps.toml`).
pub(super) const FRONT_END_MILESTONE: model::Milestone = model::Milestone(4);

pub(super) fn needs_session(milestone: model::Milestone) -> String {
    format!("{milestone} needs a live world session (REF-020A start.toml and steps.toml)")
}

pub(super) fn create_slide_end(kind: Kind, state: Option<State>) -> Option<u32> {
    match (kind, state) {
        (Kind::Screenshot, Some(State::CreateSlide { counter, .. })) => counter,
        _ => None,
    }
}

pub(super) fn samples(capture: &Capture, front: &Front, comparing: bool) -> Result<Vec<Sample>> {
    let mut samples = Vec::new();
    let kind = capture.kind();
    let sample = |file, time, frame: Option<&model::Frame>| {
        let mut mask: Vec<_> = capture.mask.iter().map(|entry| entry.rect.rect()).collect();
        mask.extend(
            frame
                .into_iter()
                .flat_map(|frame| frame.masks())
                .map(model::FrameMask::rect),
        );
        let state = frame.and_then(|frame| frame.state).or(front.state);
        // The live slide has already applied the screenshot's final counter by the sample time.
        let state = state.filter(|&state| create_slide_end(kind, Some(state)).is_none());
        let at = frame.and_then(|frame| frame.align.as_ref()).or(front.at.as_ref());
        let state_event = match state {
            Some(State::Splash { .. }) => Some(Event::Screen("splash".into())),
            Some(State::CreateSlide { .. }) if kind == Kind::Sequence => {
                Some(Event::Window("character_create".into()))
            }
            Some(State::Loading(_)) => Some(Event::Screen("loading".into())),
            Some(State::CreateSlide { .. } | State::Intro { .. }) | None => None,
        };
        let skip_reason = frame
            .and_then(|frame| frame.milestone)
            .filter(|&milestone| comparing && milestone > FRONT_END_MILESTONE)
            .map(|milestone| {
                if milestone > CURRENT_MILESTONE {
                    milestone.to_string()
                } else {
                    needs_session(milestone)
                }
            })
            .or_else(|| matches!(state, Some(State::Intro { .. })).then(|| "state not supported".into()));
        let (event, offset, within) = if let Some(event) = state_event {
            (event, 0.0, 0.0)
        } else if let Some(at) = at {
            (at.event.clone(), at.dt, at.within)
        } else if let Some(align) = &capture.align {
            (align.event.clone(), time - align.t, 0.0)
        } else if kind == Kind::Sequence {
            (Event::Launch, time, 0.0)
        } else {
            let event = if front.actions.is_empty() {
                Event::Screen("login".into())
            } else {
                Event::Action
            };
            (event, 0.0, 0.0)
        };
        Sample {
            file,
            mask,
            state,
            event,
            offset,
            within,
            skip_reason,
        }
    };
    match kind {
        Kind::Screenshot => samples.push(sample("image.png".into(), 0.0, None)),
        Kind::Sequence => {
            if let Some(sequence) = &capture.sequence {
                let pattern = FilePattern::parse(&sequence.files)?;
                let extra: BTreeMap<_, _> = capture
                    .frames
                    .iter()
                    .flatten()
                    .map(|frame| (frame.file.as_str(), frame))
                    .collect();
                for index in 0..sequence.count {
                    let file = pattern.file(index);
                    let frame = extra.get(file.as_str()).copied();
                    samples.push(sample(file, sequence.time(index), frame));
                }
            } else {
                for frame in capture.frames.iter().flatten() {
                    samples.push(sample(
                        frame.file.clone(),
                        frame.t.unwrap_or_default(),
                        Some(frame),
                    ));
                }
            }
        }
        _ => return Err(PrerequisiteMissing("front image recording".into()).into()),
    }
    Ok(samples)
}

pub(super) fn schedule(
    samples: &[Sample],
    events: &BTreeMap<Event, u64>,
    step: f64,
) -> Result<BTreeMap<u64, Vec<usize>>> {
    let mut schedule = BTreeMap::<_, Vec<_>>::new();
    for (index, sample) in samples.iter().enumerate() {
        if sample.skip_reason.is_some() {
            continue;
        }
        let origin = events
            .get(&sample.event)
            .ok_or_else(|| format!("event {:?} was not reached", sample.event))?;
        let start = *origin as f64 + sample.offset / step;
        let (first, last) = if sample.within == 0.0 {
            let nearest = start.round();
            (nearest, nearest)
        } else {
            let end = start + sample.within / step;
            ((start - 1e-6).ceil(), (end + 1e-6).floor())
        };
        if first < 0.0 || last < first || last > f64::from(model::MAX_TICKS) {
            return Err(format!(
                "{} has no valid fixed frame in its alignment interval",
                sample.file
            )
            .into());
        }
        for frame in first as u64..=last as u64 {
            schedule.entry(frame).or_default().push(index);
        }
    }
    Ok(schedule)
}

pub(super) struct Run<'a> {
    // Boxed for the same reason as the capture renderer's scene: keep each run small on debug-build stacks.
    pub front: Box<FrontRuntime>,
    clock: FrameLoop,
    script: &'a [Entry],
    entry: usize,
    action_frame: usize,
    next_action: Option<u64>,
    input: bool,
    pub events: BTreeMap<Event, u64>,
    pub loading_window: Option<String>,
    pub now: u64,
    step: f64,
}

impl<'a> Run<'a> {
    pub fn new(
        mut front: FrontRuntime,
        script: &'a [Entry],
        input: bool,
        step: f64,
        phase: f64,
    ) -> Result<Self> {
        front.controls.set_loop_phase(phase);
        let fixed = step.to_string().parse()?;
        let clock = FrameLoop::new(FrameClock::new(Duration::from_millis(100), Some(fixed)), true);
        Ok(Self {
            front: Box::new(front),
            clock,
            script,
            input,
            step: f64::from(step as f32),
            entry: 0,
            action_frame: 0,
            next_action: None,
            events: BTreeMap::from([(Event::Launch, 0)]),
            loading_window: None,
            now: 0,
        })
    }

    fn wait(&self, wait: f64) -> u64 {
        (wait / self.step).round() as u64
    }

    pub fn finished(&self) -> bool {
        self.entry == self.script.len()
    }

    pub fn frame(&mut self, pointer: Option<InputEvent>) -> Result<()> {
        let mut named = None;
        let mut raw_pointer = false;
        let mut action_frame = None;
        if let Some(entry) = self.script.get(self.entry)
            && self.next_action.is_some_and(|tick| self.now >= tick)
        {
            let raw = (self.input || entry.action.is_none()) && !entry.input.is_empty();
            let events = raw.then(|| entry.input.get(self.action_frame)).flatten();
            let finished = events.is_none() || self.action_frame + 1 == entry.input.len();
            if self.entry + 1 == self.script.len() {
                if raw {
                    let gesture = last_gesture(&entry.input);
                    if gesture.contains(&self.action_frame) {
                        action_frame = Some(self.action_frame == *gesture.end());
                    }
                } else {
                    action_frame = Some(true);
                }
            }
            if let Some(events) = events {
                for event in events {
                    raw_pointer |=
                        matches!(event, InputEvent::CursorMoved(_) | InputEvent::MouseButton { .. });
                    self.front.queue_input(event.clone());
                }
            } else {
                named = entry.action.clone();
            }
            self.action_frame += 1;
            if finished {
                self.entry += 1;
                self.action_frame = 0;
                self.next_action = self
                    .script
                    .get(self.entry)
                    .map(|entry| self.now + self.wait(entry.wait).max(1));
            }
        }
        let mut pointer = pointer;
        if !raw_pointer && let Some(pointer) = pointer.take() {
            self.front.queue_input(pointer);
        }
        let mut host = Host {
            front: &mut self.front,
            named,
            rejected: false,
        };
        let time = self.clock.run(&mut host);
        if host.rejected {
            return Err(format!(
                "front action {} was rejected on {}",
                self.entry,
                self.front.screen().name()
            )
            .into());
        }
        if let Some(last_frame) = action_frame {
            // Some inputs act on mouse-down, while UI buttons click on release.
            // For input without a screen action, sample after the whole gesture.
            if self.front.capture_action_tick == Some(time.number) {
                self.events.insert(Event::Action, time.number);
            } else if last_frame {
                self.events.entry(Event::Action).or_insert(time.number);
            }
        }
        if let Some(pointer) = pointer {
            self.front.sample_capture_pointer(pointer);
        }
        let screen = self.front.screen();
        if screen != Screen::Startup && self.entry == 0 && self.next_action.is_none() {
            self.next_action = self
                .script
                .first()
                .map(|entry| time.number + self.wait(entry.wait).max(1));
        }
        self.events
            .entry(Event::Screen(screen.name().into()))
            .or_insert(time.number);
        for (_, window) in self.front.ui.windows.visible() {
            self.events
                .entry(Event::Window(window.name().into()))
                .or_insert(time.number);
        }
        if self.loading_window.is_none() && screen == Screen::Loading {
            self.loading_window = self.front.state().loading.map(|display| display.window.name);
        }
        self.now += 1;
        Ok(())
    }
}

fn last_gesture(frames: &[Vec<InputEvent>]) -> RangeInclusive<usize> {
    let press = frames
        .iter()
        .rposition(|events| {
            events.iter().any(|event| match event {
                InputEvent::MouseButton { state, .. } => *state == ButtonState::Pressed,
                InputEvent::Key(key) => key.state == ButtonState::Pressed,
                InputEvent::Text(_) => true,
                _ => false,
            })
        })
        .unwrap_or(frames.len().saturating_sub(1));
    let release = press + 1;
    if frames.get(release).is_some_and(|events| {
        events.iter().any(|event| {
            matches!(
                event,
                InputEvent::MouseButton {
                    state: ButtonState::Released,
                    ..
                }
            )
        })
    }) {
        press..=release
    } else {
        press..=press
    }
}

struct Host<'a> {
    front: &'a mut FrontRuntime,
    named: Option<Named>,
    rejected: bool,
}

impl FrameHost for Host<'_> {
    fn step(&mut self, step: FrameStep, time: FrameTime) {
        self.front.step(step, time);
        if step == FrameStep::Ui
            && let Some(action) = self.named.take()
        {
            self.rejected = !action.dispatch(self.front);
        }
    }
}

pub(super) fn pointer(front: &Front) -> InputEvent {
    front.cursor.map_or(InputEvent::CursorLeft, |position| {
        InputEvent::CursorMoved(replay::cursor(position))
    })
}

#[cfg(test)]
mod tests {
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };
    use cs_testdata::front::{captures, login};
    use cs_ui::tree::ButtonVisual;

    use crate::front::{FrontOptions, StartupChecks, roles::FrontContent, stub::StubConfig};

    use super::*;

    #[test]
    fn t_ref_01_t_gst_16_action_alignment_includes_the_wait_box() {
        let (capture, _) = model::parse(captures::connect_sequence().as_bytes()).unwrap();
        let front = capture.front.as_ref().unwrap();
        let script = replay::script(&front.actions).unwrap();
        let source = login::source(true, false)
            .unwrap()
            .with("profile/front/splash.toml", login::SPLASH);
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let runtime = || {
            let stub: StubConfig =
                toml::from_str(&login::stub("", "[answers.select_server]\ndelay = 2")).unwrap();
            FrontRuntime::new(
                FrontOptions {
                    viewport: [1024, 768],
                    startup: StartupChecks {
                        developer: true,
                        manifests_match: true,
                        launch_token_valid: false,
                    },
                    ..Default::default()
                },
                Profile::defaults(&schema, &tables),
                FrontContent::load(profile.clone(), &source),
                Box::new(stub.into_port(4, "|").unwrap()),
            )
            .unwrap()
        };
        let step = model::DEFAULT_SEQUENCE_STEP;
        let mut probe = Run::new(runtime(), &script, true, step, 0.0).unwrap();
        while !probe.finished() && probe.now < 100 {
            probe.frame(None).unwrap();
        }
        assert!(probe.finished());
        let samples = samples(&capture, front, true).unwrap();
        let schedule = schedule(&samples, &probe.events, f64::from(step as f32)).unwrap();
        let login = probe.events[&Event::Screen("login".into())];
        let action = probe.events[&Event::Action];
        assert_eq!(schedule[&0], [0]);
        assert_eq!(schedule[&login], [1, 2]);
        assert_eq!(schedule[&(action - 1)], [3]);
        assert_eq!(schedule[&action], [4, 5]);
        assert_eq!(schedule[&(action + 1)], [5]);
        assert_eq!(schedule[&(action + 2)], [5]);
        assert_eq!(schedule.last_key_value().unwrap().0, &(action + 2));
        assert_eq!(
            probe.now,
            action + 2,
            "the trailing pointer move must not shift alignment"
        );

        let mut replay = Run::new(runtime(), &script, true, step, 0.0).unwrap();
        for (tick, disabled) in [(action - 1, false), (action, true)] {
            while replay.now <= tick {
                replay.frame(None).unwrap();
            }
            let wait_box = replay
                .front
                .state()
                .boxes
                .iter()
                .any(|box_| box_.role == "world.connecting");
            assert_eq!(wait_box, disabled, "wait box at tick {tick}");
            assert_eq!(replay.front.ui.messages.visible().count(), usize::from(disabled));
            let window = replay.front.ui.windows.named_window("login").unwrap();
            let connect = replay.front.control(window, "connect").unwrap();
            let tree = &replay.front.ui.windows.window(window).unwrap().tree;
            assert_eq!(
                tree.node(connect).unwrap().button_visual == ButtonVisual::Disabled,
                disabled,
                "Connect at tick {tick}"
            );
        }
    }
}

#[cfg(test)]
#[test]
fn t_ref_01_front_end_compares_to_m4_and_sends_later_frames_to_a_session() {
    let (capture, _) = model::parse(
        br#"
kind = "sequence"
viewport = { width = 1024, height = 768 }
[[frames]]
file = "first.png"
t = 0
milestone = "M4"
[[frames]]
file = "second.png"
t = 0.1
milestone = "M12"
[[frames]]
file = "third.png"
t = 0.2
milestone = "M13"
"#,
    )
    .unwrap();
    let front = Front {
        stub: Default::default(),
        actions: vec![],
        cursor: None,
        at: None,
        loading_window: None,
        state: None,
    };
    let frames = samples(&capture, &front, true).unwrap();
    let reasons: Vec<_> = frames.iter().map(|frame| frame.skip_reason.as_deref()).collect();
    assert_eq!(
        reasons,
        [
            None,
            Some("M12 needs a live world session (REF-020A start.toml and steps.toml)"),
            Some("M13"),
        ]
    );
}
