//! Platform-neutral input events (PLAT-020 to PLAT-023).
//!
//! Keyboard input comes in two separate streams: [`InputEvent::Key`] by physical key position (for
//! bindings) with the logical key alongside, and [`InputEvent::Text`] for text fields (typed
//! characters and IME composition). The UI routes them (specs/26).
//!
//! With the `window` feature, `translate` adapts `winit` events using plain functions and a small
//! state machine. The event types are also available in headless builds.

mod keys;
mod positions;
#[cfg(feature = "window")]
pub mod translate;

pub use keys::{KeyCode, KeyLocation, LogicalKey, NamedKey, PhysicalKey};
#[cfg(feature = "window")]
pub use keys::{map_key_location, map_logical_key, map_physical_key};
pub use positions::{DevicePosition, NORMALISED_MAX, PositionMotion, ScreenSize};
#[cfg(feature = "window")]
pub use translate::{InputTranslator, normalise_wheel};

/// Pressed or released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonState {
    /// The key or button went down.
    Pressed,
    /// The key or button went up.
    Released,
}

/// A position in physical pixels, relative to the top-left corner of the window's client area.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CursorPosition {
    /// Pixels from the left edge.
    pub x: f64,
    /// Pixels from the top edge.
    pub y: f64,
}

/// The modifier keys held at the time of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers {
    /// Either Shift key.
    pub shift: bool,
    /// Either Control key.
    pub control: bool,
    /// Either Alt (Option on macOS) key.
    pub alt: bool,
    /// Either Super key (Windows key, Command on macOS).
    pub logo: bool,
}

/// One key press, repeat or release (the key stream of PLAT-020).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyEvent {
    /// The key position, independent of the layout. Bind actions to this.
    pub physical: PhysicalKey,
    /// What the key means under the current layout (for display, and for shortcuts such as
    /// Ctrl+C that should follow the layout).
    pub logical: LogicalKey,
    /// Left, right or numpad copy of the key.
    pub location: KeyLocation,
    /// Pressed or released.
    pub state: ButtonState,
    /// True for auto-repeat presses while the key is held.
    pub repeat: bool,
    /// True when the platform layer made the event up rather than the OS reporting it: the
    /// releases sent for held keys when the window loses focus (PLAT-012).
    pub synthetic: bool,
}

/// The text stream (PLAT-020, PLAT-021): what a text field should insert or show.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TextEvent {
    /// Characters typed directly (no composition). Never contains control characters.
    Chars(String),
    /// An IME composition has started.
    CompositionStart,
    /// The composition text changed. `cursor` is a byte range into `text` (start, end), or `None`
    /// when the IME wants the cursor hidden.
    CompositionUpdate {
        /// The text being composed (not yet part of the field's content).
        text: String,
        /// Byte range of the IME cursor or selection within `text`.
        cursor: Option<(usize, usize)>,
    },
    /// Insert this text into the field. Ends the composition, if there was one; some IMEs commit
    /// text without a composition first.
    CompositionCommit(String),
    /// The composition ended without inserting anything; clear the shown composition.
    CompositionCancel,
}

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    /// Primary button.
    Left,
    /// Secondary button.
    Right,
    /// Wheel button.
    Middle,
    /// "Back" side button.
    Back,
    /// "Forward" side button.
    Forward,
    /// Any other button, by OS number.
    Other(u16),
}

/// Whether a wheel event came from a notched wheel (lines) or a smooth device (pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WheelSource {
    /// The OS reported whole lines (notched wheels).
    Lines,
    /// The OS reported pixels (touchpads, smooth wheels), converted with the pixels-per-step
    /// factor.
    Pixels,
}

/// Wheel movement normalised to steps (PLAT-022). One notch of an ordinary wheel is one step.
/// Positive `y` scrolls up (away from the user), positive `x` scrolls right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelSteps {
    /// Horizontal steps.
    pub x: f32,
    /// Vertical steps.
    pub y: f32,
    /// What the OS reported.
    pub source: WheelSource,
}

/// One platform-neutral input event.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    /// A key event (the key stream).
    Key(KeyEvent),
    /// A text event (the text stream).
    Text(TextEvent),
    /// The modifier keys changed.
    Modifiers(Modifiers),
    /// A mouse button changed state at `position`.
    MouseButton {
        /// Which button.
        button: MouseButton,
        /// Pressed or released.
        state: ButtonState,
        /// The cursor position at the time, in physical pixels.
        position: CursorPosition,
        /// True for the releases the platform layer sends on focus loss (PLAT-012).
        synthetic: bool,
    },
    /// Wheel movement.
    Wheel(WheelSteps),
    /// The cursor moved inside the window (physical pixels).
    CursorMoved(CursorPosition),
    /// The cursor entered the window.
    CursorEntered,
    /// The cursor left the window.
    CursorLeft,
    /// Raw relative mouse motion, not affected by cursor acceleration or the window edge, for
    /// camera control (PLAT-022). Units are device counts. Sent only while the window has focus.
    /// During a drag, a device that reports positions sends the difference between its successive
    /// positions here instead, in screen pixels (Q-2296).
    RawMotion {
        /// Horizontal motion.
        dx: f64,
        /// Vertical motion.
        dy: f64,
    },
}

/// Settings for the input translation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputSettings {
    /// How many logical pixels of smooth scrolling make one wheel step (PLAT-022). Must be
    /// positive; other values fall back to [`InputSettings::DEFAULT_PIXELS_PER_STEP`].
    pub pixels_per_step: f64,
}

impl InputSettings {
    /// The default pixels-per-step factor.
    pub const DEFAULT_PIXELS_PER_STEP: f64 = 40.0;
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            pixels_per_step: Self::DEFAULT_PIXELS_PER_STEP,
        }
    }
}
