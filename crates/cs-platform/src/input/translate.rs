//! Translation from `winit` events to CS input events.
//!
//! Everything here is a pure function or a plain state machine over `winit`'s public value types,
//! so the tests drive it without opening a window. The window runner feeds it events in the order
//! the OS delivers them.

use std::collections::BTreeMap;

use winit::dpi::PhysicalPosition;
use winit::event as we;
use winit::keyboard as wk;

use super::keys::{map_key_location, map_logical_key, map_physical_key};
use super::{
    ButtonState, CursorPosition, DevicePosition, InputEvent, InputSettings, KeyEvent, KeyLocation,
    LogicalKey, Modifiers, MouseButton, PhysicalKey, PositionMotion, TextEvent, WheelSource, WheelSteps,
};

/// One keyboard event as `winit` reports it, taken apart so tests can build it
/// (`winit::event::KeyEvent` has private fields).
#[derive(Debug, Clone, Copy)]
pub struct RawKey<'a> {
    /// The key position.
    pub physical: wk::PhysicalKey,
    /// The key meaning under the current layout.
    pub logical: &'a wk::Key,
    /// Left, right, numpad or standard.
    pub location: wk::KeyLocation,
    /// The text the key would type, if any.
    pub text: Option<&'a str>,
    /// Pressed or released.
    pub state: we::ElementState,
    /// Auto-repeat.
    pub repeat: bool,
    /// The OS layer made the event up (focus changes on some OSes).
    pub synthetic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImeState {
    /// No composition.
    Idle,
    /// A composition is shown.
    Composing,
    /// The composition text was cleared; a commit may follow. Anything else means cancel.
    PendingEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CursorMotionSource {
    Position,
    Relative,
}

#[derive(Debug, Clone, Copy)]
struct HeldCursorMotion {
    source: CursorMotionSource,
    native_position: CursorPosition,
    delta: [f64; 2],
}

/// Turns `winit` events into [`InputEvent`]s and keeps the state the translation needs: held keys
/// and buttons (to release them on focus loss, PLAT-012), the cursor position (for button events),
/// the positions of devices that report them during a drag (PLAT-022) and the IME composition
/// state (PLAT-021).
#[derive(Debug, Clone)]
pub struct InputTranslator {
    settings: InputSettings,
    scale_factor: f64,
    cursor: CursorPosition,
    held_cursor_motion: Option<HeldCursorMotion>,
    /// The drag's devices that report positions, and their motion since it was last taken.
    positions: PositionMotion,
    position_motion: [f64; 2],
    focused: bool,
    modifiers: Modifiers,
    held_keys: BTreeMap<PhysicalKey, (LogicalKey, KeyLocation)>,
    held_buttons: Vec<MouseButton>,
    ime: ImeState,
}

impl Default for InputTranslator {
    fn default() -> Self {
        Self::new(InputSettings::default())
    }
}

impl InputTranslator {
    /// A translator for a window that has focus and a scale factor of 1.
    pub fn new(settings: InputSettings) -> Self {
        Self {
            settings,
            scale_factor: 1.0,
            cursor: CursorPosition::default(),
            held_cursor_motion: None,
            positions: PositionMotion::default(),
            position_motion: [0.0; 2],
            focused: true,
            modifiers: Modifiers::default(),
            held_keys: BTreeMap::new(),
            held_buttons: Vec::new(),
            ime: ImeState::Idle,
        }
    }

    /// The current settings.
    pub fn settings(&self) -> InputSettings {
        self.settings
    }

    /// Changes the settings (for example the pixels-per-step factor).
    pub fn set_settings(&mut self, settings: InputSettings) {
        self.settings = settings;
    }

    /// Tells the translator the window's scale factor (used to normalise pixel wheel deltas).
    pub fn set_scale_factor(&mut self, scale_factor: f64) {
        self.scale_factor = scale_factor;
    }

    /// The keys currently held, in a stable order.
    pub fn held_keys(&self) -> Vec<PhysicalKey> {
        self.held_keys.keys().copied().collect()
    }

    /// The mouse buttons currently held, in press order.
    pub fn held_buttons(&self) -> &[MouseButton] {
        &self.held_buttons
    }

    /// The last known cursor position.
    pub fn cursor_position(&self) -> CursorPosition {
        self.cursor
    }

    pub(crate) fn native_cursor_position(&self) -> CursorPosition {
        self.held_cursor_motion
            .map_or(self.cursor, |held| held.native_position)
    }

    pub(crate) fn hold_cursor_motion(
        &mut self,
        anchor: CursorPosition,
        source: CursorMotionSource,
        out: &mut Vec<InputEvent>,
    ) {
        self.held_cursor_motion = Some(HeldCursorMotion {
            source,
            native_position: self.native_cursor_position(),
            delta: [0.0; 2],
        });
        if self.cursor != anchor {
            self.cursor = anchor;
            out.push(InputEvent::CursorMoved(anchor));
        }
    }

    pub(crate) fn release_cursor_motion(&mut self) {
        self.held_cursor_motion = None;
    }

    /// The drag motion measured since the last call: during a drag by a device that reports positions, the
    /// difference between its positions, held or not, and never the cursor's movement (PLAT-022, Q-2296); else,
    /// during a hold, the cursor's movement; else `None`.
    pub(crate) fn take_held_cursor_motion(&mut self) -> Option<[f64; 2]> {
        if self.positions.reports_positions() {
            return Some(std::mem::take(&mut self.position_motion));
        }
        self.held_cursor_motion
            .as_mut()
            .map(|held| std::mem::take(&mut held.delta))
    }

    /// A position a device reported (PLAT-022, Q-2296); `device` is any number that stays the same for the
    /// device. A position is never motion by itself. During a drag (while a button is held) the difference from
    /// the device's previous position in screen pixels is the drag's motion: it goes out as
    /// [`InputEvent::RawMotion`] and into what [`Self::take_held_cursor_motion`] returns. The device's first
    /// position of the drag only sets the start. From the drag's first position on, the cursor's own movement no
    /// longer counts for the drag: putting the cursor back to its anchor would count the same distance again.
    /// Dropped outside a drag and while the window has no focus.
    pub fn device_position(&mut self, device: u64, position: DevicePosition, out: &mut Vec<InputEvent>) {
        if !self.focused || !self.positions.is_dragging() || position.to_pixels().is_none() {
            return;
        }
        let Some([dx, dy]) = self.positions.position(device, position) else {
            return;
        };
        self.position_motion[0] += dx;
        self.position_motion[1] += dy;
        if dx != 0.0 || dy != 0.0 {
            out.push(InputEvent::RawMotion { dx, dy });
        }
    }

    fn start_drag(&mut self) {
        self.positions.start_drag();
        self.position_motion = [0.0; 2];
    }

    fn end_drag(&mut self) {
        self.positions.end_drag();
        self.position_motion = [0.0; 2];
    }

    /// A successful programmatic warp resets the position baseline without generating motion.
    pub(crate) fn cursor_warped(&mut self, position: PhysicalPosition<f64>, out: &mut Vec<InputEvent>) {
        if let Some(held) = &mut self.held_cursor_motion {
            held.native_position = CursorPosition {
                x: position.x,
                y: position.y,
            };
        } else {
            self.cursor_moved(position, out);
        }
    }

    /// Accelerated relative motion in logical surface pixels, as sent by Wayland.
    pub(crate) fn relative_cursor_motion(&mut self, dx: f64, dy: f64) {
        if self.focused
            && !self.positions.reports_positions()
            && let Some(held) = &mut self.held_cursor_motion
            && held.source == CursorMotionSource::Relative
        {
            held.delta[0] += dx * self.scale_factor;
            held.delta[1] += dy * self.scale_factor;
        }
    }

    /// Whether an IME composition is open.
    pub fn is_composing(&self) -> bool {
        self.ime != ImeState::Idle
    }

    /// Whether the window has focus, as far as the translator has been told.
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// Finishes anything left pending: a composition that was cleared but not committed becomes a
    /// cancel. The runner calls this after each batch of OS events.
    pub fn flush(&mut self, out: &mut Vec<InputEvent>) {
        if self.ime == ImeState::PendingEnd {
            self.ime = ImeState::Idle;
            out.push(InputEvent::Text(TextEvent::CompositionCancel));
        }
    }

    /// A keyboard event.
    pub fn key(&mut self, raw: RawKey<'_>, out: &mut Vec<InputEvent>) {
        self.flush(out);
        let physical = map_physical_key(raw.physical);
        let logical = map_logical_key(raw.logical);
        let location = map_key_location(raw.location);
        match raw.state {
            we::ElementState::Pressed => {
                // A second press of a held key is a repeat, whatever the OS says (X11 sends a
                // synthetic press for held keys when focus returns, then the real ones).
                let already_held = self
                    .held_keys
                    .insert(physical, (logical.clone(), location))
                    .is_some();
                out.push(InputEvent::Key(KeyEvent {
                    physical,
                    logical,
                    location,
                    state: ButtonState::Pressed,
                    repeat: raw.repeat || already_held,
                    synthetic: raw.synthetic,
                }));
                // Synthetic presses (keys already down when focus returns) type nothing.
                if self.ime == ImeState::Idle
                    && !raw.synthetic
                    && let Some(text) = raw.text.map(typed_text)
                    && !text.is_empty()
                {
                    out.push(InputEvent::Text(TextEvent::Chars(text)));
                }
            }
            we::ElementState::Released => {
                // A release for a key that is not held was already released by the focus-loss
                // handling (or was pressed before the window had focus): drop it, so the app never
                // sees two releases.
                if self.held_keys.remove(&physical).is_some() {
                    out.push(InputEvent::Key(KeyEvent {
                        physical,
                        logical,
                        location,
                        state: ButtonState::Released,
                        repeat: false,
                        synthetic: raw.synthetic,
                    }));
                }
            }
        }
    }

    /// An IME event (PLAT-021).
    pub fn ime(&mut self, ime: &we::Ime, out: &mut Vec<InputEvent>) {
        match ime {
            we::Ime::Enabled => {}
            we::Ime::Preedit(text, _) if text.is_empty() => {
                if self.ime == ImeState::Composing {
                    self.ime = ImeState::PendingEnd;
                    out.push(InputEvent::Text(TextEvent::CompositionUpdate {
                        text: String::new(),
                        cursor: None,
                    }));
                }
            }
            we::Ime::Preedit(text, cursor) => {
                if self.ime == ImeState::Idle {
                    out.push(InputEvent::Text(TextEvent::CompositionStart));
                }
                self.ime = ImeState::Composing;
                out.push(InputEvent::Text(TextEvent::CompositionUpdate {
                    text: text.clone(),
                    cursor: checked_cursor(text, *cursor),
                }));
            }
            we::Ime::Commit(text) => {
                let was_composing = self.ime != ImeState::Idle;
                self.ime = ImeState::Idle;
                let text = typed_text(text);
                if !text.is_empty() {
                    out.push(InputEvent::Text(TextEvent::CompositionCommit(text)));
                } else if was_composing {
                    out.push(InputEvent::Text(TextEvent::CompositionCancel));
                }
            }
            we::Ime::Disabled => {
                if self.ime != ImeState::Idle {
                    self.ime = ImeState::Idle;
                    out.push(InputEvent::Text(TextEvent::CompositionCancel));
                }
            }
        }
    }

    /// The modifier keys changed.
    pub fn modifiers(&mut self, state: wk::ModifiersState, out: &mut Vec<InputEvent>) {
        self.flush(out);
        let modifiers = Modifiers {
            shift: state.shift_key(),
            control: state.control_key(),
            alt: state.alt_key(),
            logo: state.super_key(),
        };
        if modifiers != self.modifiers {
            self.modifiers = modifiers;
            out.push(InputEvent::Modifiers(modifiers));
        }
    }

    /// The cursor moved to `position` (physical pixels).
    pub fn cursor_moved(&mut self, position: PhysicalPosition<f64>, out: &mut Vec<InputEvent>) {
        self.flush(out);
        if !position.x.is_finite() || !position.y.is_finite() {
            return;
        }
        let position = CursorPosition {
            x: position.x,
            y: position.y,
        };
        if let Some(held) = &mut self.held_cursor_motion {
            if held.source == CursorMotionSource::Position && !self.positions.reports_positions() {
                held.delta[0] += position.x - held.native_position.x;
                held.delta[1] += position.y - held.native_position.y;
            }
            held.native_position = position;
        } else {
            self.cursor = position;
            out.push(InputEvent::CursorMoved(position));
        }
    }

    /// The cursor entered (`true`) or left (`false`) the window.
    pub fn cursor_entered(&mut self, entered: bool, out: &mut Vec<InputEvent>) {
        self.flush(out);
        out.push(if entered {
            InputEvent::CursorEntered
        } else {
            InputEvent::CursorLeft
        });
    }

    /// A mouse button changed state.
    pub fn mouse_button(
        &mut self,
        button: we::MouseButton,
        state: we::ElementState,
        out: &mut Vec<InputEvent>,
    ) {
        self.flush(out);
        let button = map_mouse_button(button);
        let state = match state {
            we::ElementState::Pressed => {
                if !self.held_buttons.contains(&button) {
                    self.held_buttons.push(button);
                }
                // Each press starts a drag from the press: positions before it set no start.
                self.start_drag();
                ButtonState::Pressed
            }
            we::ElementState::Released => {
                let Some(index) = self.held_buttons.iter().position(|b| *b == button) else {
                    return;
                };
                self.held_buttons.remove(index);
                if self.held_buttons.is_empty() {
                    self.end_drag();
                }
                ButtonState::Released
            }
        };
        out.push(InputEvent::MouseButton {
            button,
            state,
            position: self.cursor,
            synthetic: false,
        });
    }

    /// Wheel movement.
    pub fn wheel(&mut self, delta: we::MouseScrollDelta, out: &mut Vec<InputEvent>) {
        self.flush(out);
        let steps = normalise_wheel(delta, self.settings.pixels_per_step, self.scale_factor);
        if steps.x != 0.0 || steps.y != 0.0 {
            out.push(InputEvent::Wheel(steps));
        }
    }

    /// Raw relative mouse motion. Dropped while the window has no focus.
    pub fn raw_motion(&mut self, dx: f64, dy: f64, out: &mut Vec<InputEvent>) {
        if !self.focused || !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return;
        }
        out.push(InputEvent::RawMotion { dx, dy });
    }

    /// The window gained or lost focus. On loss, ends any composition and sends a synthetic
    /// release for every held key and button, so nothing stays "down" (PLAT-012).
    pub fn focus(&mut self, focused: bool, out: &mut Vec<InputEvent>) {
        self.flush(out);
        self.focused = focused;
        if focused {
            return;
        }
        self.release_cursor_motion();
        self.end_drag();
        if self.ime != ImeState::Idle {
            self.ime = ImeState::Idle;
            out.push(InputEvent::Text(TextEvent::CompositionCancel));
        }
        for (physical, (logical, location)) in std::mem::take(&mut self.held_keys) {
            out.push(InputEvent::Key(KeyEvent {
                physical,
                logical,
                location,
                state: ButtonState::Released,
                repeat: false,
                synthetic: true,
            }));
        }
        for button in std::mem::take(&mut self.held_buttons) {
            out.push(InputEvent::MouseButton {
                button,
                state: ButtonState::Released,
                position: self.cursor,
                synthetic: true,
            });
        }
        if self.modifiers != Modifiers::default() {
            self.modifiers = Modifiers::default();
            out.push(InputEvent::Modifiers(self.modifiers));
        }
    }

    /// Dispatches a `winit` window event. Events that are not input are ignored here (the window
    /// runner handles them). Returns whether the event was an input event.
    pub fn window_event(&mut self, event: &we::WindowEvent, out: &mut Vec<InputEvent>) -> bool {
        match event {
            we::WindowEvent::KeyboardInput {
                event, is_synthetic, ..
            } => self.key(
                RawKey {
                    physical: event.physical_key,
                    logical: &event.logical_key,
                    location: event.location,
                    text: event.text.as_deref(),
                    state: event.state,
                    repeat: event.repeat,
                    synthetic: *is_synthetic,
                },
                out,
            ),
            we::WindowEvent::ModifiersChanged(modifiers) => self.modifiers(modifiers.state(), out),
            we::WindowEvent::Ime(ime) => self.ime(ime, out),
            we::WindowEvent::CursorMoved { position, .. } => self.cursor_moved(*position, out),
            we::WindowEvent::CursorEntered { .. } => self.cursor_entered(true, out),
            we::WindowEvent::CursorLeft { .. } => self.cursor_entered(false, out),
            we::WindowEvent::MouseWheel { delta, .. } => self.wheel(*delta, out),
            we::WindowEvent::MouseInput { state, button, .. } => {
                self.mouse_button(*button, *state, out);
            }
            we::WindowEvent::Focused(focused) => self.focus(*focused, out),
            we::WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.set_scale_factor(*scale_factor);
                return false;
            }
            _ => return false,
        }
        true
    }

    /// Dispatches a `winit` device event (raw motion only). Where `winit` passes a position on as motion
    /// (Windows), the runner drops that motion before it gets here and calls [`Self::device_position`].
    pub fn device_event(&mut self, event: &we::DeviceEvent, out: &mut Vec<InputEvent>) {
        if let we::DeviceEvent::MouseMotion { delta } = event {
            self.raw_motion(delta.0, delta.1, out);
        }
    }
}

/// Normalises a wheel delta to steps (PLAT-022): one line is one step; smooth deltas are divided
/// by the scale factor (to logical pixels) and by `pixels_per_step`. Invalid factors fall back to
/// the defaults; the result is always finite.
pub fn normalise_wheel(delta: we::MouseScrollDelta, pixels_per_step: f64, scale_factor: f64) -> WheelSteps {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    match delta {
        we::MouseScrollDelta::LineDelta(x, y) => WheelSteps {
            x: finite(x),
            y: finite(y),
            source: WheelSource::Lines,
        },
        we::MouseScrollDelta::PixelDelta(p) => {
            let pps = if pixels_per_step.is_finite() && pixels_per_step > 0.0 {
                pixels_per_step
            } else {
                InputSettings::DEFAULT_PIXELS_PER_STEP
            };
            let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
                scale_factor
            } else {
                1.0
            };
            #[allow(clippy::cast_possible_truncation)]
            let to_steps = |v: f64| finite((v / scale / pps) as f32);
            WheelSteps {
                x: to_steps(p.x),
                y: to_steps(p.y),
                source: WheelSource::Pixels,
            }
        }
    }
}

/// Translates a `winit` mouse button (pure function).
pub fn map_mouse_button(button: we::MouseButton) -> MouseButton {
    match button {
        we::MouseButton::Left => MouseButton::Left,
        we::MouseButton::Right => MouseButton::Right,
        we::MouseButton::Middle => MouseButton::Middle,
        we::MouseButton::Back => MouseButton::Back,
        we::MouseButton::Forward => MouseButton::Forward,
        we::MouseButton::Other(n) => MouseButton::Other(n),
    }
}

/// The part of a key's text a text field should insert: everything but control characters
/// (Enter, Backspace, Tab, Escape and Ctrl+letter arrive as control characters; text fields handle
/// those keys through the key stream).
pub fn typed_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Keeps an IME cursor range only when it is a valid byte range on character boundaries of
/// `text`; the OS is not trusted to get this right (ARCH-121).
fn checked_cursor(text: &str, cursor: Option<(usize, usize)>) -> Option<(usize, usize)> {
    let (start, end) = cursor?;
    (start <= end && text.is_char_boundary(start) && text.is_char_boundary(end)).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANCHOR: CursorPosition = CursorPosition { x: 31.0, y: 40.0 };

    fn cursor_moved(translator: &mut InputTranslator, x: f64, y: f64, out: &mut Vec<InputEvent>) {
        assert!(translator.window_event(
            &we::WindowEvent::CursorMoved {
                device_id: we::DeviceId::dummy(),
                position: PhysicalPosition::new(x, y),
            },
            out,
        ));
    }

    fn press_right(translator: &mut InputTranslator, out: &mut Vec<InputEvent>) {
        assert!(translator.window_event(
            &we::WindowEvent::MouseInput {
                device_id: we::DeviceId::dummy(),
                state: we::ElementState::Pressed,
                button: we::MouseButton::Right,
            },
            out,
        ));
    }

    #[test]
    fn held_cursor_motion_from_positions_excludes_warps() {
        let mut translator = InputTranslator::default();
        let mut out = Vec::new();
        cursor_moved(&mut translator, ANCHOR.x, ANCHOR.y, &mut out);
        press_right(&mut translator, &mut out);
        translator.hold_cursor_motion(ANCHOR, CursorMotionSource::Position, &mut out);
        out.clear();

        // Even if a locked backend reports positions, only the change in its native position
        // goes into the delta. The UI continues to see the press position.
        cursor_moved(&mut translator, 40.0, 36.0, &mut out);
        assert_eq!(translator.take_held_cursor_motion(), Some([9.0, -4.0]));
        assert_eq!(translator.cursor_position(), ANCHOR);
        assert!(out.is_empty());

        // A backend using confinement and recentering can echo the programmatic move.
        translator.cursor_warped(PhysicalPosition::new(200.0, 100.0), &mut out);
        cursor_moved(&mut translator, 200.0, 100.0, &mut out);
        assert_eq!(translator.take_held_cursor_motion(), Some([0.0, 0.0]));
        cursor_moved(&mut translator, 201.0, 102.0, &mut out);
        cursor_moved(&mut translator, 204.0, 98.0, &mut out);
        assert_eq!(translator.take_held_cursor_motion(), Some([4.0, -2.0]));
        assert!(out.is_empty());

        translator.release_cursor_motion();
        assert_eq!(translator.take_held_cursor_motion(), None);
        translator.cursor_warped(PhysicalPosition::new(ANCHOR.x, ANCHOR.y), &mut out);
        assert_eq!(out, [InputEvent::CursorMoved(ANCHOR)]);
    }

    #[test]
    fn held_cursor_motion_from_relative_events_without_positions() {
        let mut translator = InputTranslator::default();
        let mut out = Vec::new();
        translator.set_scale_factor(2.0);
        cursor_moved(&mut translator, ANCHOR.x, ANCHOR.y, &mut out);
        press_right(&mut translator, &mut out);
        translator.hold_cursor_motion(ANCHOR, CursorMotionSource::Relative, &mut out);
        out.clear();

        translator.device_event(&we::DeviceEvent::MouseMotion { delta: (1.0, -2.0) }, &mut out);
        translator.relative_cursor_motion(3.5, -4.0);
        translator.relative_cursor_motion(1.5, 1.0);
        assert_eq!(translator.take_held_cursor_motion(), Some([10.0, -6.0]));
        assert_eq!(out, [InputEvent::RawMotion { dx: 1.0, dy: -2.0 }]);
        assert_eq!(translator.cursor_position(), ANCHOR);

        // Some backends can send a position as well. Counting both would double the drag.
        out.clear();
        cursor_moved(&mut translator, 41.0, 38.0, &mut out);
        translator.relative_cursor_motion(5.0, -1.0);
        assert_eq!(translator.take_held_cursor_motion(), Some([10.0, -2.0]));
        assert!(out.is_empty());

        translator.relative_cursor_motion(3.0, 2.0);
        translator.focus(false, &mut out);
        translator.relative_cursor_motion(8.0, 9.0);
        assert_eq!(translator.take_held_cursor_motion(), None);
        assert_eq!(
            out,
            [InputEvent::MouseButton {
                button: MouseButton::Right,
                state: ButtonState::Released,
                position: ANCHOR,
                synthetic: true,
            }]
        );
    }

    /// Q-2296: from a drag's first position on, the cursor's own movement during the hold never counts, not even
    /// once another button's press starts the drag again; after that press the cursor counts as before until a
    /// position comes.
    #[test]
    fn plat_022_q2296_held_cursor_movement_does_not_count_for_a_drag_by_positions() {
        let at = |x, y| DevicePosition::Pixels { x, y };
        for source in [CursorMotionSource::Position, CursorMotionSource::Relative] {
            let mut translator = InputTranslator::default();
            let mut out = Vec::new();
            cursor_moved(&mut translator, ANCHOR.x, ANCHOR.y, &mut out);
            press_right(&mut translator, &mut out);
            translator.hold_cursor_motion(ANCHOR, source, &mut out);
            out.clear();

            translator.device_position(1, at(500.0, 400.0), &mut out);
            // The device puts the cursor where it says, far from where the hold keeps it.
            cursor_moved(&mut translator, 500.0, 400.0, &mut out);
            translator.relative_cursor_motion(380.0, -50.0);
            translator.device_position(1, at(503.0, 401.0), &mut out);
            cursor_moved(&mut translator, 503.0, 401.0, &mut out);
            translator.relative_cursor_motion(3.0, 1.0);
            assert_eq!(
                translator.take_held_cursor_motion(),
                Some([3.0, 1.0]),
                "{source:?}"
            );
            assert_eq!(out, [InputEvent::RawMotion { dx: 3.0, dy: 1.0 }], "{source:?}");

            translator.mouse_button(we::MouseButton::Left, we::ElementState::Pressed, &mut out);
            assert_eq!(
                translator.take_held_cursor_motion(),
                Some([0.0, 0.0]),
                "{source:?}"
            );
            cursor_moved(&mut translator, 505.0, 401.0, &mut out);
            translator.relative_cursor_motion(2.0, 0.0);
            assert_eq!(
                translator.take_held_cursor_motion(),
                Some([2.0, 0.0]),
                "{source:?}"
            );
        }
    }
}
