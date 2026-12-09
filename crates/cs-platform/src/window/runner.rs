//! The `winit` event loop behind [`run`].

use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{DeviceEvent, DeviceId, WindowEvent as WinitWindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::monitor::{MonitorHandle, VideoModeHandle};
use winit::window::{Fullscreen, Icon, Window, WindowAttributes, WindowId};

use super::cursor::{
    CursorGrab, CursorHandle, CursorImage, CursorMode, CursorShape, DragMotion, MAX_ICON_SIZE, RgbaImage,
};
use super::mode::{
    DisplayCapabilities, ModePlan, ModeWarning, MonitorInfo, PixelRect, PixelSize, PlannedMode,
    VideoModeInfo, WindowMode, plan_mode, rendering_allowed,
};
use super::relative_cursor::RelativeCursor;
use super::{App, PlatformEvent, SharedRenderTarget, WindowConfig, WindowError, WindowEvent};
use crate::input::translate::CursorMotionSource;
use crate::input::{CursorPosition, InputEvent, InputSettings, InputTranslator};

/// The monitors the OS reports, without opening a window (PLAT-062 `--diagnostics`): starts the event loop, lists
/// the monitors as [`WindowContext::monitors`] does (no work areas, none `current`) and stops it.
///
/// Call it from the main thread, at most once per process and never together with [`run`]: an OS event loop can
/// be created only once. Fails where no display server is reachable.
pub fn probe_monitors() -> Result<Vec<MonitorInfo>, WindowError> {
    let error =
        |e: winit::error::EventLoopError| WindowError::EventLoop(without_source_location(&e.to_string()));
    let event_loop = EventLoop::new().map_err(error)?;
    let mut probe = MonitorProbe(None);
    event_loop.run_app(&mut probe).map_err(error)?;
    Ok(probe.0.unwrap_or_default())
}

/// `winit`'s OS errors read `os error at <source file>:<line>: <message>`; the report keeps only the message, so
/// it holds no build paths (PLAT-062 prints no user names).
fn without_source_location(message: &str) -> String {
    message
        .strip_prefix("os error at ")
        .and_then(|rest| rest.split_once(": "))
        .map_or(message, |(_, message)| message)
        .to_owned()
}

/// [`probe_monitors`]'s event handler: lists the monitors on the first callback that can, then exits.
struct MonitorProbe(Option<Vec<MonitorInfo>>);

impl MonitorProbe {
    fn collect(&mut self, event_loop: &ActiveEventLoop) {
        if self.0.is_none() {
            self.0 = Some(monitor_infos(event_loop, None, &monitor_handles(event_loop)));
        }
        event_loop.exit();
    }
}

impl ApplicationHandler for MonitorProbe {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.collect(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, _: WinitWindowEvent) {
        self.collect(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.collect(event_loop);
    }
}

/// Opens the window described by `config` and drives `app` until it calls
/// [`WindowContext::exit`]. Returns when the window has closed.
pub fn run<A: App>(config: WindowConfig, app: &mut A) -> Result<(), WindowError> {
    let event_loop = EventLoop::new().map_err(|e| WindowError::EventLoop(e.to_string()))?;
    let mut runner = Runner {
        config,
        app,
        state: None,
        error: None,
        started: false,
    };
    event_loop
        .run_app(&mut runner)
        .map_err(|e| WindowError::EventLoop(e.to_string()))?;
    match runner.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct Runner<'a, A: App> {
    config: WindowConfig,
    app: &'a mut A,
    state: Option<WindowState>,
    error: Option<WindowError>,
    started: bool,
}

struct WindowState {
    relative_cursor: Option<RelativeCursor>,
    window: Arc<Window>,
    translator: InputTranslator,
    size: PixelSize,
    scale_factor: f64,
    outer_position: Option<[i32; 2]>,
    fixed_windowed_size: bool,
    warned_size_mismatch: bool,
    occluded: bool,
    minimised: Option<bool>,
    rendering: bool,
    focused: bool,
    wanted_grab: CursorGrab,
    cursor_hold: Option<CursorHold>,
    cursor_visible: bool,
    mode: ModePlan,
    background_tick: Duration,
    exit_requested: bool,
    pending: Vec<PlatformEvent>,
}

#[derive(Clone, Copy)]
struct CursorHold {
    anchor: CursorPosition,
    grab: CursorGrab,
    source: Option<CursorMotionSource>,
}

impl WindowState {
    /// Recomputes whether to render; queues a `RenderingChanged` event when it flips.
    fn refresh_rendering(&mut self) {
        let rendering = rendering_allowed(self.size, self.minimised, self.occluded);
        if rendering != self.rendering {
            self.rendering = rendering;
            tracing::debug!(rendering, "window rendering state changed");
            self.pending
                .push(PlatformEvent::Window(WindowEvent::RenderingChanged { rendering }));
        }
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        self.size = PixelSize::new(size.width, size.height);
        self.minimised = self.window.is_minimized();
        self.pending.push(PlatformEvent::Window(WindowEvent::Resized {
            size: self.size,
            scale_factor: self.scale_factor,
        }));
        self.refresh_rendering();
    }

    fn report_windowed_size(&mut self) {
        if self.fixed_windowed_size
            && !self.warned_size_mismatch
            && let ModePlan::Windowed {
                size: Some(requested),
            } = self.mode
            && self.size != requested
        {
            self.warned_size_mismatch = true;
            tracing::warn!(
                "window mode: {}",
                ModeWarning::ResizeRefused {
                    requested,
                    used: self.size
                }
            );
        }
    }

    fn apply_grab(&self, grab: CursorGrab) -> CursorGrab {
        for candidate in super::cursor::grab_fallbacks(grab) {
            match self.window.set_cursor_grab(candidate.to_winit()) {
                Ok(()) => {
                    if *candidate != grab {
                        tracing::warn!(?grab, used = ?candidate, "cursor grab mode not supported; using a fallback");
                    }
                    return *candidate;
                }
                Err(e) => tracing::debug!(?candidate, error = %e, "cursor grab mode refused"),
            }
        }
        if grab != CursorGrab::None {
            tracing::warn!(?grab, "cursor grab not supported here; cursor stays free");
        }
        let _ = self.window.set_cursor_grab(winit::window::CursorGrabMode::None);
        CursorGrab::None
    }

    fn warp_cursor(&mut self, position: CursorPosition) -> bool {
        let position = PhysicalPosition::new(position.x, position.y);
        match self.window.set_cursor_position(position) {
            Ok(()) => {
                let mut inputs = Vec::new();
                self.translator.cursor_warped(position, &mut inputs);
                self.pending.extend(inputs.into_iter().map(PlatformEvent::Input));
                true
            }
            Err(error) => {
                tracing::debug!(%error, "cursor position refused");
                false
            }
        }
    }

    fn recenter_cursor(&mut self) {
        // Leave room in every direction, even if the drag began at the window edge. The
        // translator keeps the app-facing cursor at the press position.
        let center = CursorPosition {
            x: f64::from(self.size.width / 2),
            y: f64::from(self.size.height / 2),
        };
        if self.translator.native_cursor_position() != center {
            self.warp_cursor(center);
        }
    }

    fn poll_relative_cursor(&mut self) {
        if let Some(relative) = &mut self.relative_cursor {
            let [dx, dy] = relative.poll();
            self.translator.relative_cursor_motion(dx, dy);
        }
    }

    fn refresh_cursor_visibility(&self) {
        self.window
            .set_cursor_visible(self.cursor_visible && self.cursor_hold.is_none());
    }
}

/// The app's handle to the window during a callback.
#[derive(Debug)]
pub struct WindowContext<'a> {
    event_loop: &'a ActiveEventLoop,
    state: &'a mut WindowState,
}

impl std::fmt::Debug for WindowState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowState")
            .field("size", &self.size)
            .field("scale_factor", &self.scale_factor)
            .field("rendering", &self.rendering)
            .field("focused", &self.focused)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl WindowContext<'_> {
    /// The inner size in physical pixels (PLAT-011).
    pub fn size(&self) -> PixelSize {
        self.state.size
    }

    /// The scale factor (PLAT-011).
    pub fn scale_factor(&self) -> f64 {
        self.state.scale_factor
    }

    /// Requests the platform's normal taskbar or dock attention indication.
    pub fn request_attention(&self) {
        self.state
            .window
            .request_user_attention(Some(winit::window::UserAttentionType::Informational));
    }

    /// Whether the app should render now (PLAT-012).
    pub fn is_rendering(&self) -> bool {
        self.state.rendering
    }

    /// Whether the window has keyboard focus.
    pub fn has_focus(&self) -> bool {
        self.state.focused
    }

    /// The window, for creating a GPU surface. Keep it no longer than the surface.
    pub fn render_target(&self) -> SharedRenderTarget {
        self.state.window.clone()
    }

    /// The monitors the OS reports, in the order [`MonitorChoice::Index`] uses.
    ///
    /// [`MonitorChoice::Index`]: super::MonitorChoice::Index
    pub fn monitors(&self) -> Vec<MonitorInfo> {
        let handles = monitor_handles(self.event_loop);
        let mut monitors = monitor_infos(self.event_loop, Some(&self.state.window), &handles);
        super::work_area::enrich(self.event_loop, &handles, &mut monitors);
        monitors
    }

    /// What this OS and windowing system can do.
    pub fn display_capabilities(&self) -> DisplayCapabilities {
        display_capabilities(self.event_loop)
    }

    /// The mode applied last.
    pub fn mode(&self) -> ModePlan {
        self.state.mode
    }

    /// Changes the window mode, monitor and resolution now, without restarting (PLAT-010).
    /// Deviations from the request are logged as warnings and returned.
    pub fn set_mode(&mut self, mode: &WindowMode) -> PlannedMode {
        let (planned, immediate_size) = apply_mode(
            self.event_loop,
            &self.state.window,
            mode,
            self.state.fixed_windowed_size,
        );
        if self.state.mode != planned.plan {
            self.state.warned_size_mismatch = false;
        }
        self.state.mode = planned.plan;
        // X11 can apply a request immediately even when winit returns None. In particular,
        // the first frame must have the server's geometry even without a ConfigureNotify.
        let size = immediate_size.or_else(|| is_x11(self.event_loop).then(|| self.state.window.inner_size()));
        if let Some(size) = size
            && self.state.size != PixelSize::new(size.width, size.height)
        {
            self.state.resize(size);
        }
        planned
    }

    /// True when the windowing system reports the requested fullscreen state and client size.
    pub fn display_matches(&self, mode: &WindowMode, size: PixelSize) -> bool {
        let actual = self.state.window.fullscreen();
        let matches = matches!(
            (mode, actual),
            (WindowMode::Windowed { .. }, None)
                | (WindowMode::Borderless { .. }, Some(Fullscreen::Borderless(_)))
                | (WindowMode::Exclusive { .. }, Some(Fullscreen::Exclusive(_)))
        );
        matches && self.size() == size
    }

    /// A compositor with global placement reports the monitor hosting the window.
    pub fn windowed_monitor_matches(&self, monitor: &MonitorInfo) -> bool {
        self.state.outer_position.is_none()
            || self.state.window.current_monitor().is_some_and(|current| {
                let position = current.position();
                (position.x, position.y) == monitor.position && current.name() == monitor.name
            })
    }

    /// The top-left of the decorated window, where the OS exposes global placement.
    pub fn outer_position(&self) -> Option<[i32; 2]> {
        self.state.outer_position
    }

    /// Positions the decorated window on the chosen monitor. Compositors such as Wayland own
    /// placement and ignore explicit position requests.
    pub fn place_window(&self, monitor: &MonitorInfo, size: PixelSize, saved: Option<[i32; 2]>) {
        let area = monitor.usable_area();
        let inner = self.state.window.inner_size();
        let outer = self.state.window.outer_size();
        let width = size.width.saturating_add(outer.width.saturating_sub(inner.width));
        let height = size
            .height
            .saturating_add(outer.height.saturating_sub(inner.height));
        let add = |a: i32, b: u32| a.saturating_add(i32::try_from(b).unwrap_or(i32::MAX));
        let right = add(area.x, area.width);
        let bottom = add(area.y, area.height);
        let (x, y) = saved
            .map(|[x, y]| {
                (
                    x.saturating_add(monitor.position.0),
                    y.saturating_add(monitor.position.1),
                )
            })
            .filter(|&(x, y)| {
                x >= area.x && y >= area.y && add(x, width) <= right && add(y, height) <= bottom
            })
            .unwrap_or_else(|| {
                (
                    add(area.x, area.width.saturating_sub(width) / 2),
                    add(area.y, area.height.saturating_sub(height) / 2),
                )
            });
        self.state.window.set_outer_position(PhysicalPosition::new(x, y));
    }

    /// Sets the window title (PLAT-013).
    pub fn set_title(&mut self, title: &str) {
        self.state.window.set_title(title);
    }

    /// Sets or clears the window icon (PLAT-013). A malformed image is an error.
    pub fn set_icon(&mut self, icon: Option<&RgbaImage>) -> Result<(), WindowError> {
        let icon = icon.map(make_icon).transpose()?;
        self.state.window.set_window_icon(icon);
        Ok(())
    }

    /// Creates a custom cursor from a content image (PLAT-023). A malformed image is an error.
    pub fn create_cursor(&mut self, image: &CursorImage) -> Result<CursorHandle, WindowError> {
        image.validate()?;
        let narrow = |v: u32| u16::try_from(v).map_err(|e| WindowError::BadImage(e.to_string()));
        let source = winit::window::CustomCursor::from_rgba(
            image.image.rgba.clone(),
            narrow(image.image.width)?,
            narrow(image.image.height)?,
            narrow(image.hotspot_x)?,
            narrow(image.hotspot_y)?,
        )
        .map_err(|e| WindowError::BadImage(e.to_string()))?;
        Ok(CursorHandle(self.event_loop.create_custom_cursor(source)))
    }

    /// Shows an OS cursor, hides the cursor, or shows a custom cursor (PLAT-023).
    pub fn set_cursor(&mut self, cursor: &CursorMode) {
        let window = &self.state.window;
        match cursor {
            CursorMode::Os(shape) => window.set_cursor(shape.to_winit()),
            CursorMode::Hidden => {}
            CursorMode::Custom(handle) => window.set_cursor(handle.0.clone()),
        }
        self.state.cursor_visible = !matches!(cursor, CursorMode::Hidden);
        self.state.refresh_cursor_visibility();
    }

    /// Shows a custom cursor with a standard shape to retain if the backend ignores the handle.
    pub fn set_custom_cursor(&mut self, handle: &CursorHandle, fallback: CursorShape) {
        let window = &self.state.window;
        window.set_cursor(fallback.to_winit());
        window.set_cursor(handle.0.clone());
        self.state.cursor_visible = true;
        self.state.refresh_cursor_visibility();
    }

    /// Confines or locks the cursor to the window, or frees it (PLAT-023). The grab is released
    /// while the window has no focus and restored when focus returns. Returns the mode in effect
    /// (a fallback where the OS lacks the requested one).
    pub fn set_cursor_grab(&mut self, grab: CursorGrab) -> CursorGrab {
        self.state.wanted_grab = grab;
        if let Some(held) = self.state.cursor_hold {
            held.grab
        } else if self.state.focused {
            self.state.apply_grab(grab)
        } else {
            CursorGrab::None
        }
    }

    /// Temporarily holds the hidden cursor at a window position until passed `None`.
    /// Uses the raw motion stream. Call each frame so platforms without a locked grab can
    /// recenter the cursor.
    pub fn hold_cursor(&mut self, position: Option<CursorPosition>) {
        self.hold_cursor_with_motion(position, DragMotion::Raw);
    }

    /// Holds the hidden cursor at the press position and enables the chosen motion (PLAT-022).
    /// Call each frame after sampling input to keep the hold active or release it with `None`.
    pub fn hold_cursor_with_motion(&mut self, position: Option<CursorPosition>, motion: DragMotion) {
        let state = &mut self.state;
        if !state.focused {
            return;
        }
        let source = (position.is_some() && motion == DragMotion::Cursor).then(|| {
            state.poll_relative_cursor();
            if state
                .relative_cursor
                .as_ref()
                .is_some_and(RelativeCursor::available)
            {
                CursorMotionSource::Relative
            } else {
                CursorMotionSource::Position
            }
        });
        let recenter = source == Some(CursorMotionSource::Position) && state.relative_cursor.is_none();
        if let Some(held) = state.cursor_hold {
            if position == Some(held.anchor) && held.source == source {
                if recenter {
                    state.recenter_cursor();
                } else if motion == DragMotion::Raw
                    && held.grab != CursorGrab::Locked
                    && state.translator.cursor_position() != held.anchor
                {
                    state.warp_cursor(held.anchor);
                }
                return;
            }
            // Wayland accepts a restoration hint while the pointer is still locked.
            state.translator.release_cursor_motion();
            let restored = held.grab == CursorGrab::Locked && state.warp_cursor(held.anchor);
            state.apply_grab(state.wanted_grab);
            if !restored {
                state.warp_cursor(held.anchor);
            }
            state.cursor_hold = None;
            state.refresh_cursor_visibility();
        }
        if let Some(position) = position {
            state.window.set_cursor_visible(false);
            let grab = match source {
                None => {
                    let at_press =
                        state.translator.cursor_position() == position || state.warp_cursor(position);
                    let grab = state.apply_grab(CursorGrab::Locked);
                    if !at_press && grab == CursorGrab::Locked {
                        state.warp_cursor(position);
                    }
                    grab
                }
                Some(source) => {
                    let wanted = if source == CursorMotionSource::Relative {
                        CursorGrab::Locked
                    } else {
                        CursorGrab::Confined
                    };
                    let grab = state.apply_grab(wanted);
                    let mut inputs = Vec::new();
                    state.translator.hold_cursor_motion(position, source, &mut inputs);
                    state.pending.extend(inputs.into_iter().map(PlatformEvent::Input));
                    if recenter {
                        state.recenter_cursor();
                    }
                    grab
                }
            };
            state.cursor_hold = Some(CursorHold {
                anchor: position,
                grab,
                source,
            });
        }
    }

    /// Consumes accelerated motion accumulated during a cursor-mode hold, in physical pixels.
    /// Returns `None` while the cursor is free or using raw motion. A hold with no movement
    /// returns `Some([0.0, 0.0])`. Free-cursor motion remains in the input event stream.
    pub fn take_held_cursor_motion(&mut self) -> Option<[f64; 2]> {
        self.state.poll_relative_cursor();
        self.state.translator.take_held_cursor_motion()
    }

    /// Turns text input (IME) on while a text field has focus, off otherwise (PLAT-021).
    pub fn set_text_input(&mut self, enabled: bool) {
        self.state.window.set_ime_allowed(enabled);
    }

    /// Declares whether the focused field is a password (PLAT-021).
    pub fn set_ime_password(&mut self, password: bool) {
        use winit::window::ImePurpose;
        self.state.window.set_ime_purpose(if password {
            ImePurpose::Password
        } else {
            ImePurpose::Normal
        });
    }

    /// Tells the OS where the text cursor is, in physical pixels, so it places the IME candidate
    /// window next to it (PLAT-021).
    pub fn set_ime_cursor_area(&mut self, area: PixelRect) {
        self.state.window.set_ime_cursor_area(
            PhysicalPosition::new(area.x, area.y),
            PhysicalSize::new(area.width, area.height),
        );
    }

    /// The input translation settings.
    pub fn input_settings(&self) -> InputSettings {
        self.state.translator.settings()
    }

    /// Changes the input translation settings (for example the wheel pixels-per-step factor).
    pub fn set_input_settings(&mut self, settings: InputSettings) {
        self.state.translator.set_settings(settings);
    }

    /// Changes how often [`App::update`] runs while not rendering.
    pub fn set_background_tick(&mut self, tick: Duration) {
        self.state.background_tick = tick.max(Duration::from_millis(1));
    }

    /// Closes the window and ends [`run`] after the current callback.
    pub fn exit(&mut self) {
        self.state.exit_requested = true;
    }
}

fn make_icon(image: &RgbaImage) -> Result<Icon, WindowError> {
    image.validate(MAX_ICON_SIZE)?;
    Icon::from_rgba(image.rgba.clone(), image.width, image.height)
        .map_err(|e| WindowError::BadImage(e.to_string()))
}

fn monitor_handles(event_loop: &ActiveEventLoop) -> Vec<MonitorHandle> {
    event_loop.available_monitors().collect()
}

fn video_mode_info(mode: &VideoModeHandle) -> VideoModeInfo {
    let size = mode.size();
    VideoModeInfo {
        size: PixelSize::new(size.width, size.height),
        bit_depth: mode.bit_depth(),
        refresh_millihertz: mode.refresh_rate_millihertz(),
    }
}

fn monitor_infos(
    event_loop: &ActiveEventLoop,
    window: Option<&Window>,
    handles: &[MonitorHandle],
) -> Vec<MonitorInfo> {
    let primary = event_loop.primary_monitor();
    let current = window.and_then(Window::current_monitor);
    handles
        .iter()
        .map(|m| {
            let size = m.size();
            let position = m.position();
            MonitorInfo {
                name: m.name(),
                position: (position.x, position.y),
                size: PixelSize::new(size.width, size.height),
                work_area: None,
                scale_factor: m.scale_factor(),
                refresh_millihertz: m.refresh_rate_millihertz(),
                video_modes: m.video_modes().map(|v| video_mode_info(&v)).collect(),
                primary: primary.as_ref() == Some(m),
                current: current.as_ref() == Some(m),
            }
        })
        .collect()
}

#[allow(unused_variables)]
fn display_capabilities(event_loop: &ActiveEventLoop) -> DisplayCapabilities {
    #[cfg(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    {
        use winit::platform::wayland::ActiveEventLoopExtWayland;
        DisplayCapabilities {
            exclusive_fullscreen: !event_loop.is_wayland(),
        }
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    {
        DisplayCapabilities {
            exclusive_fullscreen: true,
        }
    }
}

#[allow(unused_variables)]
fn is_x11(event_loop: &ActiveEventLoop) -> bool {
    #[cfg(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    {
        use winit::platform::x11::ActiveEventLoopExtX11;
        event_loop.is_x11()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    {
        false
    }
}

/// Sets the Wayland `app_id` and the X11 `WM_CLASS` (both class and instance) to `app_id`.
#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd"
))]
fn with_app_id(attributes: WindowAttributes, app_id: &str) -> WindowAttributes {
    let attributes =
        winit::platform::wayland::WindowAttributesExtWayland::with_name(attributes, app_id, app_id);
    winit::platform::x11::WindowAttributesExtX11::with_name(attributes, app_id, app_id)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd"
)))]
fn with_app_id(attributes: WindowAttributes, _app_id: &str) -> WindowAttributes {
    attributes
}

fn set_fixed_size_hints(window: &Window, size: Option<PhysicalSize<u32>>) {
    // Clear the old maximum first so a larger minimum can be installed.
    window.set_max_inner_size(None::<PhysicalSize<u32>>);
    window.set_min_inner_size(size);
    window.set_max_inner_size(size);
}

fn apply_mode(
    event_loop: &ActiveEventLoop,
    window: &Window,
    mode: &WindowMode,
    fixed_windowed_size: bool,
) -> (PlannedMode, Option<PhysicalSize<u32>>) {
    let handles = monitor_handles(event_loop);
    let video_modes: Vec<Vec<VideoModeHandle>> = handles.iter().map(|m| m.video_modes().collect()).collect();
    let infos = monitor_infos(event_loop, Some(window), &handles);
    let mut planned = plan_mode(mode, &infos, display_capabilities(event_loop));
    if fixed_windowed_size {
        let size = match planned.plan {
            ModePlan::Windowed { size } => size.map(|size| PhysicalSize::new(size.width, size.height)),
            _ => None,
        };
        set_fixed_size_hints(window, size);
    }
    if let ModePlan::Exclusive { monitor, video_mode } = planned.plan {
        match video_modes.get(monitor).and_then(|v| v.get(video_mode)) {
            Some(handle) => window.set_fullscreen(Some(Fullscreen::Exclusive(handle.clone()))),
            None => {
                // The monitor list changed under us; borderless always works.
                planned.plan = ModePlan::Borderless {
                    monitor: Some(monitor),
                };
            }
        }
    }
    let mut immediate_size = None;
    match planned.plan {
        ModePlan::Windowed { size } => {
            window.set_fullscreen(None);
            if let Some(size) = size {
                immediate_size = window.request_inner_size(PhysicalSize::new(size.width, size.height));
                if let Some(actual) = immediate_size
                    && (actual.width, actual.height) != (size.width, size.height)
                {
                    planned.warnings.push(ModeWarning::ResizeRefused {
                        requested: size,
                        used: PixelSize::new(actual.width, actual.height),
                    });
                }
            }
        }
        ModePlan::Borderless { monitor } => {
            let handle = monitor.and_then(|i| handles.get(i).cloned());
            window.set_fullscreen(Some(Fullscreen::Borderless(handle)));
        }
        ModePlan::Exclusive { .. } => {}
    }
    for warning in &planned.warnings {
        if !fixed_windowed_size || !matches!(warning, ModeWarning::ResizeRefused { .. }) {
            tracing::warn!("window mode: {warning}");
        }
    }
    tracing::info!(plan = ?planned.plan, "window mode applied");
    (planned, immediate_size)
}

impl<A: App> Runner<'_, A> {
    /// Hands queued events to the app, then closes the window if the app asked to exit.
    fn deliver(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        while !state.pending.is_empty() && !state.exit_requested {
            let events = std::mem::take(&mut state.pending);
            for event in events {
                let mut ctx = WindowContext { event_loop, state };
                self.app.event(&mut ctx, event);
                if state.exit_requested {
                    break;
                }
            }
        }
        self.finish_if_exiting(event_loop);
    }

    fn finish_if_exiting(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.as_ref().is_some_and(|s| s.exit_requested) {
            self.close(event_loop);
        }
    }

    /// Lets the app drop its surfaces, closes the window and stops the loop.
    fn close(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(state) = self.state.take() {
            self.app.stopping();
            drop(state);
            tracing::info!("window closed");
        }
        event_loop.exit();
    }

    /// The mode the window opens in: [`App::initial_mode`] over the monitors the OS reports now, else the config's.
    fn first_mode(&mut self, event_loop: &ActiveEventLoop) -> WindowMode {
        let handles = monitor_handles(event_loop);
        let mut monitors = monitor_infos(event_loop, None, &handles);
        super::work_area::enrich(event_loop, &handles, &mut monitors);
        self.app
            .initial_mode(&monitors, display_capabilities(event_loop))
            .unwrap_or_else(|| self.config.mode.clone())
    }

    fn create_window(&mut self, event_loop: &ActiveEventLoop) -> Result<(), WindowError> {
        let first_mode = self.first_mode(event_loop);
        let mut attributes = Window::default_attributes()
            .with_title(self.config.title.clone())
            .with_visible(true);
        if let Some(icon) = &self.config.icon {
            match make_icon(icon) {
                Ok(icon) => attributes = attributes.with_window_icon(Some(icon)),
                Err(e) => tracing::warn!(error = %e, "window icon ignored"),
            }
        }
        if let Some(app_id) = &self.config.app_id {
            attributes = with_app_id(attributes, app_id);
        }
        if let WindowMode::Windowed { size: Some(size) } = first_mode
            && size.is_valid_request()
        {
            let size = PhysicalSize::new(size.width, size.height);
            attributes = attributes.with_inner_size(size);
            if self.config.fixed_windowed_size {
                attributes = attributes.with_min_inner_size(size).with_max_inner_size(size);
            }
        }
        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .map_err(|e| WindowError::CreateWindow(e.to_string()))?,
        );
        let mode = match first_mode {
            WindowMode::Windowed { size } => ModePlan::Windowed {
                size: size.filter(|size| size.is_valid_request()),
            },
            _ => {
                apply_mode(event_loop, &window, &first_mode, self.config.fixed_windowed_size)
                    .0
                    .plan
            }
        };
        let inner = window.inner_size();
        let scale_factor = window.scale_factor();
        let outer_position = window.outer_position().ok().map(|pos| [pos.x, pos.y]);
        let mut translator = InputTranslator::new(self.config.input);
        translator.set_scale_factor(scale_factor);
        let mut state = WindowState {
            relative_cursor: RelativeCursor::new(event_loop, &window),
            window,
            translator,
            size: PixelSize::new(inner.width, inner.height),
            scale_factor,
            outer_position,
            fixed_windowed_size: self.config.fixed_windowed_size,
            warned_size_mismatch: false,
            occluded: false,
            minimised: None,
            rendering: false,
            focused: true,
            wanted_grab: CursorGrab::None,
            cursor_hold: None,
            cursor_visible: true,
            mode,
            background_tick: self.config.background_tick.max(Duration::from_millis(1)),
            exit_requested: false,
            pending: Vec::new(),
        };
        state.minimised = state.window.is_minimized();
        state.rendering = rendering_allowed(state.size, state.minimised, state.occluded);
        tracing::info!(
            width = state.size.width,
            height = state.size.height,
            scale_factor,
            "window opened"
        );
        self.state = Some(state);
        Ok(())
    }

    fn push_input(state: &mut WindowState, inputs: Vec<InputEvent>) {
        state.pending.extend(inputs.into_iter().map(PlatformEvent::Input));
    }
}

impl<A: App> ApplicationHandler for Runner<'_, A> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.started {
            return;
        }
        self.started = true;
        if let Err(e) = self.create_window(event_loop) {
            tracing::error!(error = %e, "window creation failed");
            self.error = Some(e);
            event_loop.exit();
            return;
        }
        if let Some(state) = self.state.as_mut() {
            let mut ctx = WindowContext { event_loop, state };
            self.app.started(&mut ctx);
        }
        self.finish_if_exiting(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, event: WinitWindowEvent) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if state.window.id() != window_id {
            return;
        }
        match &event {
            WinitWindowEvent::CloseRequested => {
                state
                    .pending
                    .push(PlatformEvent::Window(WindowEvent::CloseRequested));
            }
            WinitWindowEvent::Resized(size) => state.resize(*size),
            WinitWindowEvent::Moved(pos) => state.outer_position = Some([pos.x, pos.y]),
            WinitWindowEvent::ScaleFactorChanged {
                scale_factor,
                inner_size_writer,
            } => {
                if state.fixed_windowed_size
                    && let ModePlan::Windowed { size: Some(size) } = state.mode
                {
                    let size = PhysicalSize::new(size.width, size.height);
                    set_fixed_size_hints(&state.window, Some(size));
                    let _ = inner_size_writer.clone().request_inner_size(size);
                }
                state.scale_factor = *scale_factor;
                state.translator.set_scale_factor(*scale_factor);
                state
                    .pending
                    .push(PlatformEvent::Window(WindowEvent::ScaleFactorChanged {
                        scale_factor: *scale_factor,
                    }));
            }
            WinitWindowEvent::Occluded(occluded) => {
                state.occluded = *occluded;
                state.minimised = state.window.is_minimized();
                state.refresh_rendering();
            }
            WinitWindowEvent::Focused(focused) => {
                let mut inputs = Vec::new();
                state.translator.focus(*focused, &mut inputs);
                state.focused = *focused;
                if *focused {
                    state.apply_grab(state.wanted_grab);
                } else {
                    // PLAT-012: release the mouse while the window is in the background.
                    let _ = state.window.set_cursor_grab(winit::window::CursorGrabMode::None);
                    if state.cursor_hold.take().is_some() {
                        state.refresh_cursor_visibility();
                    }
                }
                Self::push_input(state, inputs);
                state
                    .pending
                    .push(PlatformEvent::Window(WindowEvent::FocusChanged {
                        focused: *focused,
                    }));
                state.minimised = state.window.is_minimized();
                state.refresh_rendering();
            }
            WinitWindowEvent::RedrawRequested => {
                self.deliver(event_loop);
                if let Some(state) = self.state.as_mut()
                    && state.rendering
                {
                    let mut ctx = WindowContext { event_loop, state };
                    ctx.state.report_windowed_size();
                    self.app.render(&mut ctx);
                }
                self.finish_if_exiting(event_loop);
                return;
            }
            WinitWindowEvent::Destroyed => {}
            other => {
                let mut inputs = Vec::new();
                state.translator.window_event(other, &mut inputs);
                Self::push_input(state, inputs);
            }
        }
        self.deliver(event_loop);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, _device_id: DeviceId, event: DeviceEvent) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let mut inputs = Vec::new();
        state.translator.device_event(&event, &mut inputs);
        Self::push_input(state, inputs);
        self.deliver(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let mut inputs = Vec::new();
        state.poll_relative_cursor();
        state.translator.flush(&mut inputs);
        Self::push_input(state, inputs);
        self.deliver(event_loop);
        if let Some(state) = self.state.as_mut() {
            let mut ctx = WindowContext { event_loop, state };
            self.app.update(&mut ctx);
        }
        self.finish_if_exiting(event_loop);
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if state.rendering {
            // Continuous rendering; the swap chain's vsync paces the loop.
            state.window.request_redraw();
            event_loop.set_control_flow(ControlFlow::Wait);
        } else {
            // PLAT-012: no rendering, no spinning; wake only for events and the background tick.
            event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + state.background_tick));
        }
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.close(event_loop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PLAT-062: a failed monitor probe keeps `winit`'s message but not the source path it was raised at, so the
    /// report holds no build or home directory.
    #[test]
    fn plat_062_probe_errors_drop_winit_source_locations() {
        assert_eq!(
            without_source_location(
                "os error at /synthetic/registry/winit/src/platform_impl/linux/mod.rs:765: neither WAYLAND_DISPLAY \
                 nor WAYLAND_SOCKET nor DISPLAY is set."
            ),
            "neither WAYLAND_DISPLAY nor WAYLAND_SOCKET nor DISPLAY is set."
        );
        assert_eq!(
            without_source_location("EventLoop can't be recreated"),
            "EventLoop can't be recreated"
        );
    }
}
