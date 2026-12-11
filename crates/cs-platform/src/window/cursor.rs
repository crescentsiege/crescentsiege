//! Cursors and window icons (PLAT-013, PLAT-023).

use super::WindowError;

/// An OS cursor shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[allow(missing_docs)]
pub enum CursorShape {
    #[default]
    Default,
    Pointer,
    Text,
    Crosshair,
    Move,
    Wait,
    Progress,
    Help,
    NotAllowed,
    Grab,
    Grabbing,
    ResizeHorizontal,
    ResizeVertical,
    ResizeDiagonalNeSw,
    ResizeDiagonalNwSe,
    ZoomIn,
    ZoomOut,
}

impl CursorShape {
    pub(crate) fn to_winit(self) -> winit::window::CursorIcon {
        use winit::window::CursorIcon as C;
        match self {
            Self::Default => C::Default,
            Self::Pointer => C::Pointer,
            Self::Text => C::Text,
            Self::Crosshair => C::Crosshair,
            Self::Move => C::Move,
            Self::Wait => C::Wait,
            Self::Progress => C::Progress,
            Self::Help => C::Help,
            Self::NotAllowed => C::NotAllowed,
            Self::Grab => C::Grab,
            Self::Grabbing => C::Grabbing,
            Self::ResizeHorizontal => C::EwResize,
            Self::ResizeVertical => C::NsResize,
            Self::ResizeDiagonalNeSw => C::NeswResize,
            Self::ResizeDiagonalNwSe => C::NwseResize,
            Self::ZoomIn => C::ZoomIn,
            Self::ZoomOut => C::ZoomOut,
        }
    }
}

/// An RGBA8 image (straight alpha, rows top to bottom) used as a window icon or a cursor.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RgbaImage {
    /// Pixel data, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl RgbaImage {
    /// Checks the image has `1..=max` pixels on each side and the right number of bytes. The data
    /// comes from content, so a bad image is an error, never a panic (ARCH-121).
    pub fn validate(&self, max: u32) -> Result<(), WindowError> {
        if self.width == 0 || self.height == 0 || self.width > max || self.height > max {
            return Err(WindowError::BadImage(format!(
                "size {}x{} is outside 1..={max}",
                self.width, self.height
            )));
        }
        let expected = u64::from(self.width) * u64::from(self.height) * 4;
        if u64::try_from(self.rgba.len()).ok() != Some(expected) {
            return Err(WindowError::BadImage(format!(
                "{} bytes of pixel data for {}x{}, expected {expected}",
                self.rgba.len(),
                self.width,
                self.height
            )));
        }
        Ok(())
    }
}

/// The largest window icon side accepted.
pub const MAX_ICON_SIZE: u32 = 1024;
/// The largest cursor image side accepted.
pub const MAX_CURSOR_SIZE: u32 = 256;

/// A custom cursor image from content with its hot spot (PLAT-023).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CursorImage {
    /// The image.
    pub image: RgbaImage,
    /// Hot spot column, `0..width`.
    pub hotspot_x: u32,
    /// Hot spot row, `0..height`.
    pub hotspot_y: u32,
}

impl CursorImage {
    /// Checks size, data length and that the hot spot lies inside the image.
    pub fn validate(&self) -> Result<(), WindowError> {
        self.image.validate(MAX_CURSOR_SIZE)?;
        if self.hotspot_x >= self.image.width || self.hotspot_y >= self.image.height {
            return Err(WindowError::BadImage(format!(
                "hot spot ({}, {}) is outside the {}x{} image",
                self.hotspot_x, self.hotspot_y, self.image.width, self.image.height
            )));
        }
        Ok(())
    }
}

/// A custom cursor created for the window; cheap to clone.
#[derive(Debug, Clone)]
pub struct CursorHandle(pub(crate) winit::window::CustomCursor);

/// What the cursor looks like over the window (PLAT-023).
#[derive(Debug, Clone)]
pub enum CursorMode {
    /// An OS cursor.
    Os(CursorShape),
    /// No cursor.
    Hidden,
    /// A custom image made with `WindowContext::create_cursor`.
    Custom(CursorHandle),
}

impl Default for CursorMode {
    fn default() -> Self {
        Self::Os(CursorShape::Default)
    }
}

/// How the cursor is held by the window (PLAT-023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CursorGrab {
    /// The cursor moves freely.
    #[default]
    None,
    /// The cursor cannot leave the window (the "confine to window" setting).
    Confined,
    /// The cursor stays where it is. The backend may stop sending cursor positions.
    Locked,
}

/// The motion a temporary cursor hold is intended to support (PLAT-022).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragMotion {
    /// Unaccelerated device counts, delivered through the input event stream.
    Raw,
    /// Accelerated motion in physical cursor pixels, sampled from the window context.
    Cursor,
}

/// One frame of [`DragMotion::Raw`] drag motion (PLAT-022): the frame's raw device counts when it has any
/// (`Some`, even if they sum to zero), else the cursor's own movement. Some devices, such as touchpads, send no
/// raw motion, and some backends stop it while the cursor is held; the cursor still turns the camera then. A frame
/// never adds both, so the same movement is not counted twice.
pub fn raw_drag_motion(raw: Option<[f64; 2]>, cursor: [f64; 2]) -> [f64; 2] {
    raw.unwrap_or(cursor)
}

/// The grab modes to try, in order, for a request. Not every OS has every mode: macOS cannot
/// confine, X11 cannot lock. Locking falls back to confining; confining has no fallback (locking
/// instead would freeze the pointer the player expects to move).
pub fn grab_fallbacks(grab: CursorGrab) -> &'static [CursorGrab] {
    match grab {
        CursorGrab::None => &[CursorGrab::None],
        CursorGrab::Confined => &[CursorGrab::Confined],
        CursorGrab::Locked => &[CursorGrab::Locked, CursorGrab::Confined],
    }
}

impl CursorGrab {
    pub(crate) fn to_winit(self) -> winit::window::CursorGrabMode {
        match self {
            Self::None => winit::window::CursorGrabMode::None,
            Self::Confined => winit::window::CursorGrabMode::Confined,
            Self::Locked => winit::window::CursorGrabMode::Locked,
        }
    }
}
