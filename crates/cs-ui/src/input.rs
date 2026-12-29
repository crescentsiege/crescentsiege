//! Frame input and input-method interfaces (UIS-010, UIS-050, UIS-061).

pub use cs_platform::input::{CursorPosition, KeyEvent, Modifiers, PhysicalKey, TextEvent};

/// The sampled transitions and current state of one mouse button (UIS-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseButtonState {
    pub press: bool,
    pub release: bool,
    pub held: bool,
    pub double: bool,
}

/// One event in the ordered keyboard and text input stream (UIS-050, UIS-061, PLAT-020).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyboardEvent {
    Key(KeyEvent),
    Modifiers(Modifiers),
    Text(TextEvent),
}

impl KeyboardEvent {
    pub(crate) fn is_escape_press(&self) -> bool {
        matches!(self, Self::Key(key)
            if key.state == ButtonState::Pressed && key.logical == LogicalKey::Named(NamedKey::Escape))
    }

    /// UIS-050A (Q-2532): text, a character or dead key, or an editing key (the caret's Left and Right, Backspace,
    /// Delete, Home, End), pressed or released: what reaches the entry with the text focus while a box is shown.
    /// Enter and Escape are not among them; the box answers them (UIS-050).
    pub(crate) fn types_into_entry(&self) -> bool {
        match self {
            Self::Text(_) => true,
            Self::Key(key) => matches!(
                key.logical,
                LogicalKey::Character(_)
                    | LogicalKey::Dead(_)
                    | LogicalKey::Named(
                        NamedKey::Space
                            | NamedKey::Backspace
                            | NamedKey::Delete
                            | NamedKey::ArrowLeft
                            | NamedKey::ArrowRight
                            | NamedKey::Home
                            | NamedKey::End
                    )
            ),
            Self::Modifiers(_) => false,
        }
    }
}

/// Input sampled once for a UI frame (UIS-001, UIS-010, UIS-050, UIS-061).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UiInput {
    /// Cursor position in physical window pixels, if present.
    pub cursor: Option<CursorPosition>,
    pub left: MouseButtonState,
    pub middle: MouseButtonState,
    pub right: MouseButtonState,
    /// Horizontal and vertical wheel deltas in notches.
    pub wheel: [f32; 2],
    pub modifiers: Modifiers,
    pub keyboard: Vec<KeyboardEvent>,
}

/// Input-method purpose supplied to the host (UIS-034, UIS-061, PLAT-021).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImePurpose {
    #[default]
    Normal,
    Password,
}

use std::time::Duration;

pub use cs_platform::input::{ButtonState, InputEvent, LogicalKey, MouseButton, NamedKey};

/// Uses the platform's double-click interval and the profile's distance in physical pixels.
#[derive(Debug)]
pub struct InputSampler {
    double_click_time: Duration,
    double_click_px: u32,
    cursor: Option<CursorPosition>,
    modifiers: Modifiers,
    left: SampledButton,
    middle: SampledButton,
    right: SampledButton,
}

#[derive(Debug, Default)]
struct SampledButton {
    held: bool,
    last_release: Option<(Duration, CursorPosition)>,
    /// A change that came after the frame's own edge, shown on the next frame: a press already released when the
    /// frame samples is a press on that frame and a release on the next (UIS-010).
    pending: Option<ButtonChange>,
    /// This frame's edge, and the last change after it.
    edge: Option<ButtonChange>,
    later: Option<ButtonChange>,
}

#[derive(Debug, Clone, Copy)]
struct ButtonChange {
    down: bool,
    synthetic: bool,
    position: CursorPosition,
}

impl SampledButton {
    /// Starts a frame with the change carried over from the last one.
    fn begin(&mut self) {
        self.edge = None;
        self.later = None;
        if let Some(change) = self.pending.take() {
            self.change(change);
        }
    }

    /// One edge per frame: the first change of the held state; any later one waits for the next frame.
    fn change(&mut self, change: ButtonChange) {
        if self.edge.is_some() {
            self.later = Some(change);
        } else if change.down != self.held {
            self.held = change.down;
            self.edge = Some(change);
        } else if !change.down && change.synthetic {
            self.last_release = None;
        }
    }

    fn sample(&mut self, now: Duration, time: Duration, distance: u32) -> MouseButtonState {
        self.pending = self.later.take().filter(|change| change.down != self.held);
        let edge = self.edge.take();
        let mut double = false;
        if let Some(change) = edge.filter(|change| !change.down) {
            let cursor = change.position;
            if change.synthetic {
                self.last_release = None;
            } else {
                double = self.last_release.is_some_and(|(previous, point)| {
                    now.checked_sub(previous).is_some_and(|elapsed| elapsed <= time)
                        && (cursor.x - point.x).abs() <= f64::from(distance)
                        && (cursor.y - point.y).abs() <= f64::from(distance)
                });
                self.last_release = Some((now, cursor));
            }
        }
        MouseButtonState {
            press: edge.is_some_and(|change| change.down),
            release: edge.is_some_and(|change| !change.down),
            held: self.held,
            double,
        }
    }
}

impl InputSampler {
    pub const DEFAULT_DOUBLE_CLICK_PX: u32 = 5;

    #[must_use]
    pub fn new(double_click_time: Duration, double_click_px: u32) -> Self {
        Self {
            double_click_time,
            double_click_px,
            cursor: None,
            modifiers: Modifiers::default(),
            left: SampledButton::default(),
            middle: SampledButton::default(),
            right: SampledButton::default(),
        }
    }

    /// Samples a frame's buffered platform input once. `now` is from the frame clock (ENG-024).
    /// Each button shows at most one edge a frame and a later change on the next frame, so a click shorter than a
    /// frame is a press with the button held on that frame and a release on the next (UIS-010).
    #[must_use]
    pub fn sample(&mut self, now: Duration, events: impl IntoIterator<Item = InputEvent>) -> UiInput {
        self.left.begin();
        self.middle.begin();
        self.right.begin();
        let mut input = UiInput::default();
        for event in events {
            match event {
                InputEvent::Key(key) => input.keyboard.push(KeyboardEvent::Key(key)),
                InputEvent::Text(text) => input.keyboard.push(KeyboardEvent::Text(text)),
                InputEvent::Modifiers(modifiers) => {
                    self.modifiers = modifiers;
                    input.keyboard.push(KeyboardEvent::Modifiers(modifiers));
                }
                InputEvent::MouseButton {
                    button,
                    state,
                    position,
                    synthetic,
                } => {
                    if !synthetic {
                        self.cursor = Some(position);
                    }
                    let sampled = match button {
                        MouseButton::Left => &mut self.left,
                        MouseButton::Middle => &mut self.middle,
                        MouseButton::Right => &mut self.right,
                        _ => continue,
                    };
                    sampled.change(ButtonChange {
                        down: state == ButtonState::Pressed,
                        synthetic,
                        position,
                    });
                }
                InputEvent::Wheel(steps) => {
                    let [x, y] = input.wheel;
                    input.wheel = [x + steps.x, y + steps.y];
                }
                InputEvent::CursorMoved(position) => self.cursor = Some(position),
                InputEvent::CursorLeft => self.cursor = None,
                InputEvent::CursorEntered | InputEvent::RawMotion { .. } => {}
            }
        }
        let time = self.double_click_time;
        let distance = self.double_click_px;
        input.left = self.left.sample(now, time, distance);
        input.middle = self.middle.sample(now, time, distance);
        input.right = self.right.sample(now, time, distance);
        input.cursor = self.cursor;
        input.modifiers = self.modifiers;
        input
    }
}

impl UiInput {
    pub(crate) fn has_button_activity(&self) -> bool {
        [self.left, self.middle, self.right]
            .into_iter()
            .any(|button| button.press || button.release || button.held || button.double)
    }

    /// A view of the frame for pointer routing, with wheel and keyboard handled separately.
    pub(crate) fn pointer_only(&self) -> Self {
        Self {
            cursor: self.cursor,
            left: self.left,
            middle: self.middle,
            right: self.right,
            modifiers: self.modifiers,
            ..Self::default()
        }
    }
}
