//! Native egui widgets on the launcher's winit / wgpu surface.

mod display;
mod fonts;
mod gpu;
mod widgets;

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use egui::{Context, ViewportId};
use egui_wgpu::ScreenDescriptor;
use winit::application::ApplicationHandler;
#[cfg(test)]
use winit::dpi::Size;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Theme, Window, WindowAttributes, WindowButtons, WindowId};

use self::gpu::{Frame, GpuSurface};
use crate::SystemClock;
use crate::http::HttpsClient;
use crate::instance::OpenRequest;
use crate::play::SystemClientSpawner;
use crate::ui::model::{Action, Model, PlatformActions, Services, View, WINDOW_SIZE, WindowAction};

const ROOT: ViewportId = ViewportId::ROOT;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const SURFACE_RETRY: Duration = Duration::from_millis(100);

enum Event {
    State { view: Box<View>, acknowledged: bool },
    Visibility(WindowAction),
    Repaint(WindowId, Instant),
    Exit,
}

pub fn run(model: Model<'_>, initial: Option<OpenRequest>) -> io::Result<()> {
    tracing::info!("connecting launcher event loop to the display");
    let event_loop = EventLoop::<Event>::with_user_event()
        .build()
        .map_err(io::Error::other)?;
    display::log_backend(&event_loop);
    let proxy = event_loop.create_proxy();
    let (send, receive) = mpsc::channel();
    let mut app = App {
        proxy: proxy.clone(),
        send,
        view: model.view(),
        window: None,
        resumed: false,
        window_closed: false,
        action_pending: false,
        repaint: RepaintSchedule::default(),
        error: None,
    };
    thread::scope(|scope| {
        let service = thread::Builder::new()
            .name("launcher-model".into())
            .spawn_scoped(scope, move || {
                service_model(model, initial, proxy, receive);
            })?;
        let result = event_loop
            .run_app(&mut app)
            .map_err(io::Error::other)
            .inspect_err(|error| tracing::error!(%error, "launcher event loop failed"));
        drop(app.send);
        service
            .join()
            .map_err(|_| io::Error::other("launcher model worker stopped"))?;
        result?;
        app.error.map_or(Ok(()), Err)
    })
}

fn service_model(
    mut model: Model<'_>,
    initial: Option<OpenRequest>,
    proxy: EventLoopProxy<Event>,
    receive: mpsc::Receiver<Action>,
) {
    let mut services = Services {
        transport: &mut HttpsClient::default(),
        spawner: &SystemClientSpawner,
        platform: &mut SystemActions,
        clock: Arc::new(SystemClock::new()),
    };
    let mut previous = model.view();
    model.initialize(initial, &mut services);
    loop {
        model.poll(&mut services);
        if let Some(action) = model.take_window_action()
            && proxy.send_event(Event::Visibility(action)).is_err()
        {
            break;
        }
        let view = model.view();
        if view != previous {
            previous = view.clone();
            if proxy
                .send_event(Event::State {
                    view: Box::new(view),
                    acknowledged: false,
                })
                .is_err()
            {
                break;
            }
        }
        if model.should_exit() {
            let _ = proxy.send_event(Event::Exit);
            break;
        }
        match receive.recv_timeout(POLL_INTERVAL) {
            Ok(action) => {
                model.dispatch(action, &mut services);
                let view = model.view();
                previous = view.clone();
                if proxy
                    .send_event(Event::State {
                        view: Box::new(view),
                        acknowledged: true,
                    })
                    .is_err()
                {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

struct SystemActions;

impl PlatformActions for SystemActions {
    fn open_news(&mut self, url: &str) -> io::Result<()> {
        use cs_platform::url::{UrlSource, open_url};
        open_url(url, UrlSource::RealmConfig, |_| true)
            .map(drop)
            .map_err(io::Error::other)
    }

    fn open_logs(&mut self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)?;
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer.exe"
        } else {
            "xdg-open"
        };
        let status = Command::new(opener).arg(path).stdin(Stdio::null()).status()?;
        // Explorer returns 1 after opening folders through its desktop process.
        if status.success() || (cfg!(windows) && status.code() == Some(1)) {
            Ok(())
        } else {
            Err(io::Error::other(status.to_string()))
        }
    }
}

struct App {
    proxy: EventLoopProxy<Event>,
    send: mpsc::Sender<Action>,
    view: View,
    window: Option<Surface>,
    resumed: bool,
    window_closed: bool,
    action_pending: bool,
    repaint: RepaintSchedule,
    error: Option<io::Error>,
}

impl App {
    fn open_window(&mut self, event_loop: &ActiveEventLoop) {
        if self.resumed && self.window.is_none() {
            match Surface::open(event_loop, &self.view, self.proxy.clone()) {
                Ok(surface) => {
                    tracing::info!("requesting first launcher redraw");
                    surface.window.request_redraw();
                    self.window = Some(surface);
                }
                Err(error) => self.fail(event_loop, error),
            }
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: io::Error) {
        tracing::error!(%error, "launcher window failed");
        self.error = Some(error);
        event_loop.exit();
    }

    fn repaint(&self) {
        if let Some(surface) = &self.window {
            surface.window.request_redraw();
        }
    }
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.resumed = true;
        if !self.window_closed {
            self.open_window(event_loop);
        }
    }

    fn suspended(&mut self, _: &ActiveEventLoop) {
        self.resumed = false;
        self.window = None;
        self.repaint = RepaintSchedule::default();
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Event) {
        match event {
            Event::State {
                mut view,
                acknowledged,
            } => {
                widgets::preserve_edits(&mut view, &self.view);
                self.view = *view;
                if acknowledged {
                    self.action_pending = false;
                }
                self.repaint();
            }
            Event::Visibility(WindowAction::Show) => {
                self.window_closed = false;
                self.open_window(event_loop);
                if let Some(surface) = &self.window {
                    surface.window.set_minimized(false);
                    surface.window.focus_window();
                    surface.window.request_redraw();
                }
            }
            Event::Visibility(WindowAction::Minimise) => {
                if let Some(surface) = &self.window {
                    surface.window.set_minimized(true);
                }
            }
            Event::Visibility(WindowAction::Close) => {
                self.window_closed = true;
                self.window = None;
                self.repaint = RepaintSchedule::default();
            }
            Event::Repaint(id, at) => {
                if self
                    .window
                    .as_ref()
                    .is_some_and(|surface| surface.window.id() == id)
                {
                    self.repaint.request(at);
                }
            }
            Event::Exit => event_loop.exit(),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let (redraw, flow) = self.repaint.next(Instant::now());
        if redraw {
            self.repaint();
        }
        event_loop.set_control_flow(flow);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(surface) = self.window.as_mut().filter(|surface| surface.window.id() == id) else {
            return;
        };
        let response = surface.state.on_window_event(&surface.window, &event);
        if repaint_for_window_event(&event, response.repaint) {
            surface.window.request_redraw();
        }
        let outcome = match event {
            WindowEvent::CloseRequested => Ok(Some(Action::CloseWindow)),
            WindowEvent::DroppedFile(path) => Ok(Some(Action::Open(OpenRequest::File(path)))),
            WindowEvent::Resized(size) => surface.resize(size).map(|()| None),
            WindowEvent::RedrawRequested => {
                surface.draw(&mut self.view, self.action_pending, &mut self.repaint)
            }
            _ => Ok(None),
        };
        match outcome {
            Ok(Some(action)) => self.action_pending = self.send.send(action).is_ok(),
            Ok(None) => {}
            Err(error) => self.fail(event_loop, error),
        }
    }
}

fn repaint_for_window_event(event: &WindowEvent, requested: bool) -> bool {
    // egui-winit flags RedrawRequested itself as repaint-worthy. The current
    // draw fulfils that request. Resize and recovery schedule their own redraws.
    requested
        && !matches!(
            event,
            WindowEvent::RedrawRequested | WindowEvent::Resized(_) | WindowEvent::Occluded(true)
        )
}

#[derive(Default)]
struct RepaintSchedule(Option<Instant>);

impl RepaintSchedule {
    fn request(&mut self, at: Instant) {
        self.0 = Some(self.0.map_or(at, |previous| at.min(previous)));
    }

    fn next(&mut self, now: Instant) -> (bool, ControlFlow) {
        match self.0 {
            Some(at) if at <= now => {
                self.0 = None;
                (true, ControlFlow::Wait)
            }
            Some(at) => (false, ControlFlow::WaitUntil(at)),
            None => (false, ControlFlow::Wait),
        }
    }
}

/// The launcher window: a fixed [`WINDOW_SIZE`] in logical pixels, not resizable or maximizable,
/// only minimizable (LCH-044, Q-1660). The minimum and maximum sizes are pinned to it too, for
/// window systems that don't honour the resizable flag alone. The title bar is dark, like the
/// launcher, whatever the system theme.
fn window_attributes(title: impl Into<String>) -> WindowAttributes {
    let size = LogicalSize::new(WINDOW_SIZE.0, WINDOW_SIZE.1);
    Window::default_attributes()
        .with_title(title)
        .with_inner_size(size)
        .with_min_inner_size(size)
        .with_max_inner_size(size)
        .with_resizable(false)
        .with_enabled_buttons(WindowButtons::MINIMIZE | WindowButtons::CLOSE)
        .with_theme(Some(Theme::Dark))
}

struct Surface {
    window: Arc<Window>,
    ctx: Context,
    state: egui_winit::State,
    gpu: GpuSurface,
}

impl Surface {
    fn open(event_loop: &ActiveEventLoop, view: &View, repaint: EventLoopProxy<Event>) -> io::Result<Self> {
        let attrs = window_attributes(view.text("launcher.title"));
        tracing::info!("creating launcher window");
        let window = Arc::new(event_loop.create_window(attrs).map_err(io::Error::other)?);
        let size = window.inner_size();
        tracing::info!(
            width = size.width,
            height = size.height,
            "launcher window created"
        );
        let mut gpu = GpuSurface::open(event_loop.owned_display_handle(), &window)?;
        if !gpu.configure(&window, size)? {
            tracing::info!(
                width = size.width,
                height = size.height,
                "launcher surface configure deferred at zero size"
            );
        }
        let ctx = Context::default();
        fonts::install(&ctx);
        widgets::style(&ctx);
        let id = window.id();
        ctx.set_request_repaint_callback(move |info| {
            if info.viewport_id == ROOT
                && let Some(at) = Instant::now().checked_add(info.delay)
            {
                let _ = repaint.send_event(Event::Repaint(id, at));
            }
        });
        let state = egui_winit::State::new(
            ctx.clone(),
            ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            Some(Theme::Dark),
            Some(gpu.max_texture_side()),
        );
        Ok(Self {
            window,
            ctx,
            state,
            gpu,
        })
    }

    fn resize(&mut self, size: PhysicalSize<u32>) -> io::Result<()> {
        tracing::info!(
            width = size.width,
            height = size.height,
            "launcher window resized"
        );
        if self.gpu.configure(&self.window, size)? {
            self.window.request_redraw();
        } else {
            tracing::info!(
                width = size.width,
                height = size.height,
                "launcher surface configure deferred at zero size"
            );
        }
        Ok(())
    }

    fn draw(
        &mut self,
        view: &mut View,
        pending: bool,
        repaint: &mut RepaintSchedule,
    ) -> io::Result<Option<Action>> {
        let size = self.window.inner_size();
        if !self.gpu.configure(&self.window, size)? {
            return Ok(None);
        }
        // Keep egui input and texture deltas intact when no frame is available.
        let frame = match self.gpu.acquire()? {
            Frame::Ready(frame) => frame,
            Frame::Retry => {
                repaint.request(Instant::now() + SURFACE_RETRY);
                return Ok(None);
            }
            Frame::Skip => return Ok(None),
        };
        let input = self.state.take_egui_input(&self.window);
        let mut action = None;
        let output = self.ctx.run_ui(input, |ui| {
            let request = widgets::draw(ui, view, pending);
            if action.is_none() {
                action = request;
            }
        });
        self.state
            .handle_platform_output(&self.window, output.platform_output);
        let shapes = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        self.gpu.present(
            &self.window,
            frame,
            &ScreenDescriptor {
                size_in_pixels: [size.width, size.height],
                pixels_per_point: output.pixels_per_point,
            },
            &shapes,
            output.textures_delta,
        )?;
        Ok(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LCH-044, Q-1660: the window is 960 x 600 logical pixels, its minimum and maximum are the
    /// same size, it can't be resized, and only minimize and close are offered.
    #[test]
    fn lch_044_the_window_is_a_fixed_960_by_600_and_only_minimizable() {
        let attrs = window_attributes("Crescent Siege");
        let fixed = Some(Size::Logical(LogicalSize::new(960.0, 600.0)));
        assert_eq!(
            (attrs.inner_size, attrs.min_inner_size, attrs.max_inner_size),
            (fixed, fixed, fixed)
        );
        assert!(!attrs.resizable);
        assert_eq!(
            attrs.enabled_buttons,
            WindowButtons::MINIMIZE | WindowButtons::CLOSE
        );
        assert!(!attrs.enabled_buttons.contains(WindowButtons::MAXIMIZE));
        assert_eq!(attrs.title, "Crescent Siege");
    }

    /// The native title bar is dark on every platform, whatever the system theme.
    #[test]
    fn lch_launcher_window_asks_for_a_dark_title_bar() {
        assert_eq!(
            window_attributes("Crescent Siege").preferred_theme,
            Some(winit::window::Theme::Dark)
        );
    }

    #[test]
    fn lch_044_redraw_event_does_not_rearm_itself() {
        assert!(!repaint_for_window_event(&WindowEvent::RedrawRequested, true));
        assert!(!repaint_for_window_event(
            &WindowEvent::Resized(PhysicalSize::new(0, 0)),
            true
        ));
        assert!(!repaint_for_window_event(&WindowEvent::Occluded(true), true));
        assert!(repaint_for_window_event(&WindowEvent::Occluded(false), true));
        assert!(!repaint_for_window_event(&WindowEvent::Occluded(false), false));
    }

    #[test]
    fn lch_044_repaint_deadlines_wake_without_input_and_keep_earliest_request() {
        let now = Instant::now();
        let soon = now + Duration::from_millis(100);
        let later = soon + Duration::from_millis(100);
        let mut repaint = RepaintSchedule::default();
        assert_eq!(repaint.next(now), (false, ControlFlow::Wait));
        repaint.request(later);
        repaint.request(soon);
        repaint.request(later);
        assert_eq!(repaint.next(now), (false, ControlFlow::WaitUntil(soon)));
        assert_eq!(repaint.next(soon), (true, ControlFlow::Wait));
        assert_eq!(repaint.next(later), (false, ControlFlow::Wait));

        repaint.request(now);
        assert_eq!(repaint.next(now), (true, ControlFlow::Wait));
    }
}
