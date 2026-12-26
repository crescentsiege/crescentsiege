//! The window (PLAT-010 to PLAT-013), cursor control (PLAT-023) and the single-instance policy
//! (PLAT-053).
//!
//! The rest of the engine sees no OS types: it implements [`App`] and calls [`run`], and gets
//! [`PlatformEvent`]s plus a [`WindowContext`] to act on the window. The renderer gets a
//! [`RenderTarget`] to create its surface from.
//!
//! The window layer is optional (ARCH-002): nothing else in `cs-platform` needs it, and a headless
//! client never calls [`run`].

mod cursor;
mod hold;
mod mode;
mod position_reports;
mod relative_cursor;
mod runner;
mod single_instance;
mod work_area;

use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;

use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};

use crate::input::{InputEvent, InputSettings};

pub use cursor::{
    CursorGrab, CursorHandle, CursorImage, CursorMode, CursorShape, DragMotion, MAX_CURSOR_SIZE,
    MAX_ICON_SIZE, RgbaImage, grab_fallbacks, raw_drag_motion,
};
pub use mode::{
    DisplayCapabilities, ModePlan, ModeWarning, MonitorChoice, MonitorInfo, PixelRect, PixelSize,
    PlannedMode, VideoModeInfo, VideoModeRequest, WindowMode, pick_video_mode, plan_mode, rendering_allowed,
    resolve_monitor,
};
pub use runner::{WindowContext, probe_monitors, run};
pub use single_instance::{
    InstanceError, InstanceLock, InstancePolicy, LOCK_FILE_NAME, acquire_instance_lock,
};

/// Errors of the window layer.
#[derive(Debug, thiserror::Error)]
pub enum WindowError {
    /// The OS event loop could not start (for example no display server).
    #[error("cannot start the window event loop: {0}")]
    EventLoop(String),
    /// The OS refused to create the window.
    #[error("cannot create the window: {0}")]
    CreateWindow(String),
    /// An icon or cursor image is malformed.
    #[error("bad image: {0}")]
    BadImage(String),
}

/// What the window looks like when it opens.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowConfig {
    /// The window title (from the realm configuration, PLAT-013).
    pub title: String,
    /// The window icon (from content, PLAT-013). Ignored where the OS takes the icon from the
    /// application bundle (macOS).
    pub icon: Option<RgbaImage>,
    /// The initial mode, unless [`App::initial_mode`] picks one.
    pub mode: WindowMode,
    /// A stable application id: the Wayland `app_id` and the X11 `WM_CLASS`, which window-manager rules match
    /// (for example a tiling compositor's rule that floats the fixed-size window). Ignored on other platforms.
    pub app_id: Option<String>,
    /// Use the requested windowed size as both the minimum and maximum client area.
    pub fixed_windowed_size: bool,
    /// Input translation settings.
    pub input: InputSettings,
    /// How often [`App::update`] runs while the window is not rendering (minimised or hidden),
    /// so networking and simulation keep going with little CPU (PLAT-012).
    pub background_tick: Duration,
}

impl WindowConfig {
    /// The default background tick.
    pub const DEFAULT_BACKGROUND_TICK: Duration = Duration::from_millis(50);

    /// A windowed configuration with this title and no icon.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            icon: None,
            mode: WindowMode::default(),
            app_id: None,
            fixed_windowed_size: false,
            input: InputSettings::default(),
            background_tick: Self::DEFAULT_BACKGROUND_TICK,
        }
    }
}

/// Something a GPU surface can be created from: a window with its display. Implemented by the
/// window handle [`WindowContext::render_target`] returns.
pub trait RenderTarget: HasWindowHandle + HasDisplayHandle + Debug + Send + Sync + 'static {}

impl<T: HasWindowHandle + HasDisplayHandle + Debug + Send + Sync + 'static> RenderTarget for T {}

/// A window event that is not input.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowEvent {
    /// The inner size changed (PLAT-011). Reconfigure the surface.
    Resized {
        /// New inner size in physical pixels (may be zero while minimised).
        size: PixelSize,
        /// The scale factor at that time.
        scale_factor: f64,
    },
    /// The scale factor changed (moved to another monitor, or the OS setting changed).
    ScaleFactorChanged {
        /// The new scale factor.
        scale_factor: f64,
    },
    /// Rendering started or stopped (PLAT-012). While `false` the window is minimised or hidden:
    /// [`App::render`] is not called and [`App::update`] runs at the background tick.
    RenderingChanged {
        /// Whether rendering is on.
        rendering: bool,
    },
    /// The window gained or lost focus. On loss the platform layer has already released the
    /// mouse grab and sent releases for held keys and buttons (PLAT-012).
    FocusChanged {
        /// Whether the window has focus now.
        focused: bool,
    },
    /// The player asked to close the window. The app decides; call [`WindowContext::exit`] to
    /// close.
    CloseRequested,
}

/// One event for the app.
#[derive(Debug, Clone, PartialEq)]
pub enum PlatformEvent {
    /// A window event.
    Window(WindowEvent),
    /// An input event.
    Input(InputEvent),
}

/// The application the window layer drives. All callbacks run on the main thread.
pub trait App {
    /// The mode the window opens in, chosen before it exists from the monitors the OS reports then (with their work
    /// areas where the window system publishes them; none is `current` yet). `None`, the default, opens it in
    /// [`WindowConfig::mode`]. A windowed size chosen here is in physical pixels, as everywhere else.
    fn initial_mode(
        &mut self,
        monitors: &[MonitorInfo],
        capabilities: DisplayCapabilities,
    ) -> Option<WindowMode> {
        let _ = (monitors, capabilities);
        None
    }

    /// The window exists. Create GPU resources here.
    fn started(&mut self, ctx: &mut WindowContext<'_>);

    /// An event arrived.
    fn event(&mut self, ctx: &mut WindowContext<'_>, event: PlatformEvent);

    /// Once per loop turn, after the events of that turn; also at the background tick while not
    /// rendering. Run networking and simulation here.
    fn update(&mut self, ctx: &mut WindowContext<'_>) {
        let _ = ctx;
    }

    /// Draw a frame. Called only while rendering is on.
    fn render(&mut self, ctx: &mut WindowContext<'_>);

    /// The window is about to close. Drop GPU surfaces here.
    fn stopping(&mut self) {}
}

/// A shared handle to a [`RenderTarget`].
pub type SharedRenderTarget = Arc<dyn RenderTarget>;
